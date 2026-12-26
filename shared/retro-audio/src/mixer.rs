//! The real-time half of the engine: [`Mixer`] renders audio on the device thread.
//!
//! Real-time rules, enforced by construction: everything the mixer needs (voices, bus buffers,
//! scratch, kernels, delay lines) is allocated in [`crate::Engine::new`]; the render path only
//! reads a lock-free command queue, does arithmetic, and pushes events. Buffers and stream rings
//! leave the mixer through the event queue so their memory is freed on the control thread, never
//! on the audio thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::buffer::{SoundBuffer, StreamRing};
use crate::filter::{HighShelf, OnePole};
use crate::pan::PanLaw;
use crate::resample::{KernelBank, MAX_STEP, Quality, Resampler, TAIL_FRAMES};
use crate::reverb::{EfxReverbParams, Reverb, ReverbParams, air_absorption_gain};
use crate::spatial::{DistanceModel, Listener, Source3D, distance_gain, spatialize};
use crate::spsc::{Consumer, Producer};

/// Index of a mix bus. Bus 0 is the master bus.
pub type BusId = u8;
pub const MASTER_BUS: BusId = 0;

/// Frames rendered per internal block; parameter changes are ramped over one block.
pub const BLOCK: usize = 128;

/// Playback parameters of a voice. Every field can be changed while the voice plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceParams {
    /// Linear gain (see [`crate::Volume`] for dB / millibel conversion).
    pub volume: f32,
    /// -1 left .. +1 right, through the engine's [`PanLaw`] (ignored while 3D is on).
    pub pan: f32,
    /// Playback-rate multiplier (1 = original pitch; 2 = one octave up). Clamped to (0, 8].
    pub pitch: f32,
    /// Source sample rate override in Hz (0 = the buffer's own rate). DirectSound
    /// `SetFrequency` maps here.
    pub frequency: u32,
    pub bus: BusId,
    pub looping: bool,
    /// Loop region in source frames; `loop_end` 0 means the end of the buffer.
    pub loop_start: usize,
    pub loop_end: usize,
    /// Higher wins when voices must be stolen. Control-side only.
    pub priority: i32,
    pub quality: Quality,
    /// Gain at 5 kHz relative to DC of the direct (dry) path, 0..1.
    pub direct_hf: f32,
    /// Send level into the environment reverb (linear, 0 = dry only).
    pub send: f32,
    /// Gain at 5 kHz of the reverb send path, 0..1.
    pub send_hf: f32,
}

impl Default for VoiceParams {
    fn default() -> Self {
        VoiceParams {
            volume: 1.0,
            pan: 0.0,
            pitch: 1.0,
            frequency: 0,
            bus: MASTER_BUS,
            looping: false,
            loop_start: 0,
            loop_end: 0,
            priority: 0,
            quality: Quality::Sinc,
            direct_hf: 1.0,
            send: 0.0,
            send_hf: 1.0,
        }
    }
}

/// Mix-bus settings. A bus feeds its `parent`, which must have a lower id (bus 0 = master
/// feeds the output).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BusParams {
    pub gain: f32,
    pub parent: BusId,
    pub muted: bool,
}

impl Default for BusParams {
    fn default() -> Self {
        BusParams { gain: 1.0, parent: MASTER_BUS, muted: false }
    }
}

/// What a voice plays.
#[derive(Clone)]
pub(crate) enum Source {
    Static(Arc<SoundBuffer>),
    Stream(Arc<StreamRing>),
}

impl Source {
    fn rate(&self) -> u32 {
        match self {
            Source::Static(b) => b.sample_rate(),
            Source::Stream(r) => r.sample_rate(),
        }
    }
    fn is_mono(&self) -> bool {
        match self {
            Source::Static(b) => b.channels() == crate::Channels::Mono,
            Source::Stream(r) => r.channels() == crate::Channels::Mono,
        }
    }
}

/// A single parameter change.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Param {
    Volume(f32),
    Pan(f32),
    Pitch(f32),
    Frequency(u32),
    Bus(BusId),
    Looping { on: bool, start: usize, end: usize },
    DirectHf(f32),
    Send(f32),
    SendHf(f32),
    Quality(Quality),
    All(VoiceParams),
    Spatial(Option<Source3D>),
}

pub(crate) enum Command {
    Play { slot: u16, serial: u32, source: Source, params: VoiceParams, spatial: Option<Source3D>, start_frame: usize, paused: bool },
    Stop { slot: u16, serial: u32 },
    Pause { slot: u16, serial: u32, paused: bool },
    Seek { slot: u16, serial: u32, frame: usize },
    Set { slot: u16, serial: u32, param: Param },
    Bus { bus: BusId, params: BusParams },
    PanLaw(PanLaw),
    PanLaw3D(PanLaw),
    Listener(Listener),
    Reverb(ReverbParams),
    ReverbEfx(EfxReverbParams),
    ReverbBus(BusId),
    ReverbEnabled(bool),
    MasterGain(f32),
}

pub(crate) enum Event {
    /// The voice stopped (finished, stopped, or replaced); `source` is handed back so it is
    /// dropped on the control thread.
    Ended { slot: u16, serial: u32, #[allow(dead_code)] source: Source },
}

/// Per-voice values the mixer publishes for the control thread.
pub(crate) struct SlotShared {
    /// Current play position in source frames.
    pub position: AtomicU64,
    /// Last applied max(left, right) gain, as f32 bits (for voice stealing).
    pub level: AtomicU32,
}

pub(crate) struct Shared {
    pub slots: Box<[SlotShared]>,
    /// Output frames rendered so far.
    pub frames_rendered: AtomicU64,
}

impl Shared {
    pub fn new(voices: usize) -> Self {
        Shared {
            slots: (0..voices).map(|_| SlotShared { position: AtomicU64::new(0), level: AtomicU32::new(0) }).collect(),
            frames_rendered: AtomicU64::new(0),
        }
    }
}

struct Reader {
    source: Option<Source>,
    params: VoiceParams,
    /// Next source frame to pull into the resampler.
    cursor: usize,
    /// Source frame at the current output point.
    play_pos: usize,
    /// Source exhausted; counts down the kernel tail.
    tail: Option<usize>,
}

struct Voice {
    serial: u32,
    paused: bool,
    rs: Resampler,
    rd: Reader,
    /// Gains reached at the end of the last block (None: first block, no ramp).
    applied: Option<[f32; 3]>,
    direct_lp: OnePole,
    send_lp: OnePole,
    spatial: Option<Source3D>,
    /// Direct-path HF gain the filter is currently set to (direct_hf x air absorption).
    direct_hf_applied: f32,
    /// Air-absorption high shelves of the second reverb path (left, right) and the gain they are set to (1.0: off).
    air_shelf: [HighShelf; 2],
    air_applied: f32,
}

impl Reader {
    fn loop_region(&self, frames: usize) -> Option<(usize, usize)> {
        if !self.params.looping {
            return None;
        }
        let end = if self.params.loop_end == 0 || self.params.loop_end > frames { frames } else { self.params.loop_end };
        let start = if self.params.loop_start < end { self.params.loop_start } else { 0 };
        if end > start { Some((start, end)) } else { None }
    }

    /// Pulls the next source frame (silence after the end), advancing `cursor`.
    #[inline]
    fn pull(&mut self) -> [f32; 2] {
        match &self.source {
            Some(Source::Static(b)) => {
                let frames = b.frames();
                if let Some((ls, le)) = self.loop_region(frames) {
                    if self.cursor >= le {
                        self.cursor = ls + (self.cursor - le) % (le - ls);
                    }
                }
                if self.cursor < frames {
                    let f = b.frame(self.cursor);
                    self.cursor += 1;
                    f
                } else {
                    if self.tail.is_none() {
                        self.tail = Some(TAIL_FRAMES + 1);
                    }
                    [0.0; 2]
                }
            }
            Some(Source::Stream(r)) => match r.pop_frame() {
                Some(f) => {
                    self.cursor += 1;
                    f
                }
                None => {
                    if r.is_eof() {
                        if self.tail.is_none() {
                            self.tail = Some(TAIL_FRAMES + 1);
                        }
                    } else {
                        r.note_underrun();
                    }
                    [0.0; 2]
                }
            },
            None => [0.0; 2],
        }
    }

    fn advance_pos(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        self.play_pos += n;
        if let Some(Source::Static(b)) = &self.source {
            let frames = b.frames();
            if let Some((ls, le)) = self.loop_region(frames) {
                if self.play_pos >= le {
                    self.play_pos = ls + (self.play_pos - le) % (le - ls);
                }
            } else {
                self.play_pos = self.play_pos.min(frames);
            }
        }
    }
}

impl Voice {
    fn new() -> Self {
        Voice {
            serial: 0,
            paused: false,
            rs: Resampler::default(),
            rd: Reader { source: None, params: VoiceParams::default(), cursor: 0, play_pos: 0, tail: None },
            applied: None,
            direct_lp: OnePole::default(),
            send_lp: OnePole::default(),
            spatial: None,
            direct_hf_applied: 1.0,
            air_shelf: [HighShelf::default(); 2],
            air_applied: 1.0,
        }
    }

    fn start(&mut self, frame: usize) {
        self.rs.reset();
        self.rd.cursor = frame;
        self.rd.play_pos = frame;
        self.rd.tail = None;
        self.applied = None;
        self.direct_lp.reset();
        self.send_lp.reset();
        self.rs.prime(|| self.rd.pull());
    }
}

struct Bus {
    params: BusParams,
    applied: f32,
    buf: Box<[[f32; 2]]>,
}

/// Configuration fixed at creation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MixerConfig {
    pub sample_rate: u32,
    pub pan_law: PanLaw,
    pub pan_law_3d: PanLaw,
}

/// The real-time renderer. Move it to the audio thread (a backend does this) and call
/// [`Mixer::render`]; or call it directly for deterministic offline rendering.
pub struct Mixer {
    cfg: MixerConfig,
    commands: Consumer<Command>,
    events: Producer<Event>,
    shared: Arc<Shared>,
    kernels: Arc<KernelBank>,
    voices: Box<[Voice]>,
    buses: Box<[Bus]>,
    master_gain: f32,
    master_applied: f32,
    listener: Listener,
    reverb: Option<Box<Reverb>>,
    reverb_bus: BusId,
    reverb_enabled: bool,
    send: Box<[f32]>,
    /// Overflowed events (should never happen; counted for diagnostics).
    lost_events: u64,
}

impl Mixer {
    pub(crate) fn new(
        cfg: MixerConfig,
        max_voices: usize,
        max_buses: usize,
        commands: Consumer<Command>,
        events: Producer<Event>,
        shared: Arc<Shared>,
        kernels: Arc<KernelBank>,
        with_reverb: bool,
    ) -> Self {
        Mixer {
            cfg,
            commands,
            events,
            shared,
            kernels,
            voices: (0..max_voices).map(|_| Voice::new()).collect(),
            buses: (0..max_buses.max(1))
                .map(|_| Bus { params: BusParams::default(), applied: 1.0, buf: vec![[0.0; 2]; BLOCK].into_boxed_slice() })
                .collect(),
            master_gain: 1.0,
            master_applied: 1.0,
            listener: Listener::default(),
            reverb: if with_reverb { Some(Box::new(Reverb::new(cfg.sample_rate))) } else { None },
            reverb_bus: MASTER_BUS,
            reverb_enabled: true,
            send: vec![0.0; BLOCK].into_boxed_slice(),
            lost_events: 0,
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.cfg.sample_rate
    }

    fn end_voice(&mut self, slot: usize) {
        let v = &mut self.voices[slot];
        if let Some(source) = v.rd.source.take() {
            let ev = Event::Ended { slot: slot as u16, serial: v.serial, source };
            if self.events.push(ev).is_err() {
                // Cannot happen with the engine's sizing; leaking is RT-safe, freeing isn't.
                self.lost_events += 1;
            }
        }
    }

    fn voice_mut(&mut self, slot: u16, serial: u32) -> Option<&mut Voice> {
        let v = self.voices.get_mut(slot as usize)?;
        if v.serial == serial && v.rd.source.is_some() { Some(v) } else { None }
    }

    fn process_commands(&mut self) {
        while let Some(cmd) = self.commands.pop() {
            match cmd {
                Command::Play { slot, serial, source, params, spatial, start_frame, paused } => {
                    let s = slot as usize;
                    if s >= self.voices.len() {
                        // ignore; source returns via drop? No: give it back as an event.
                        let _ = self.events.push(Event::Ended { slot, serial, source });
                        continue;
                    }
                    self.end_voice(s);
                    let sr = self.cfg.sample_rate as f32;
                    let v = &mut self.voices[s];
                    v.serial = serial;
                    v.rd.source = Some(source);
                    v.rd.params = params;
                    v.spatial = spatial;
                    v.paused = paused;
                    v.direct_lp.set_hf_gain(params.direct_hf, sr);
                    v.direct_hf_applied = params.direct_hf;
                    v.send_lp.set_hf_gain(params.send_hf, sr);
                    v.start(start_frame);
                }
                Command::Stop { slot, serial } => {
                    if self.voice_mut(slot, serial).is_some() {
                        self.end_voice(slot as usize);
                    }
                }
                Command::Pause { slot, serial, paused } => {
                    if let Some(v) = self.voice_mut(slot, serial) {
                        v.paused = paused;
                    }
                }
                Command::Seek { slot, serial, frame } => {
                    if let Some(v) = self.voice_mut(slot, serial) {
                        if let Some(Source::Static(_)) = v.rd.source {
                            v.start(frame);
                        }
                    }
                }
                Command::Set { slot, serial, param } => {
                    let sr = self.cfg.sample_rate as f32;
                    if let Some(v) = self.voice_mut(slot, serial) {
                        let p = &mut v.rd.params;
                        match param {
                            Param::Volume(x) => p.volume = x,
                            Param::Pan(x) => p.pan = x,
                            Param::Pitch(x) => p.pitch = x,
                            Param::Frequency(x) => p.frequency = x,
                            Param::Bus(b) => p.bus = b,
                            Param::Looping { on, start, end } => {
                                p.looping = on;
                                p.loop_start = start;
                                p.loop_end = end;
                            }
                            Param::DirectHf(x) => {
                                p.direct_hf = x;
                                v.direct_lp.set_hf_gain(x, sr);
                            }
                            Param::Send(x) => p.send = x,
                            Param::SendHf(x) => {
                                p.send_hf = x;
                                v.send_lp.set_hf_gain(x, sr);
                            }
                            Param::Quality(q) => p.quality = q,
                            Param::Spatial(sp) => v.spatial = sp,
                            Param::All(np) => {
                                *p = np;
                                v.direct_lp.set_hf_gain(np.direct_hf, sr);
                                v.send_lp.set_hf_gain(np.send_hf, sr);
                            }
                        }
                    }
                }
                Command::Bus { bus, params } => {
                    if let Some(b) = self.buses.get_mut(bus as usize) {
                        b.params = params;
                    }
                }
                Command::PanLaw(law) => self.cfg.pan_law = law,
                Command::PanLaw3D(law) => self.cfg.pan_law_3d = law,
                Command::Listener(l) => self.listener = l,
                Command::Reverb(p) => {
                    if let Some(r) = self.reverb.as_mut() {
                        r.set_params(p);
                    }
                }
                Command::ReverbEfx(p) => {
                    if let Some(r) = self.reverb.as_mut() {
                        r.set_efx_params(&p);
                    }
                }
                Command::ReverbBus(b) => self.reverb_bus = b,
                Command::ReverbEnabled(on) => {
                    if self.reverb_enabled && !on {
                        if let Some(r) = self.reverb.as_mut() {
                            r.reset();
                        }
                    }
                    self.reverb_enabled = on;
                }
                Command::MasterGain(g) => self.master_gain = g,
            }
        }
    }

    /// Target (left, right, send) gains, resampling step and stereo-downmix flag of a voice
    /// for the coming block.
    fn block_params(&self, v: &Voice) -> ([f32; 3], f64, bool, f32, f32, f32) {
        let p = &v.rd.params;
        let Some(src) = v.rd.source.as_ref() else { return ([0.0; 3], 1.0, false, 1.0, 1.0, 5000.0) };
        let mut direct_hf = p.direct_hf;
        let mut air = 1.0;
        let mut air_ref = 5000.0;
        let mono = src.is_mono();
        let vol = p.volume.max(0.0);
        let mut pitch = p.pitch.max(0.0) as f64;
        let efx = self.reverb.as_ref().and_then(|rv| rv.efx_params());
        let (gains, downmix) = match &v.spatial {
            Some(sp) => {
                let r = spatialize(&self.listener, sp);
                pitch *= r.doppler as f64;
                let (l, rr) = self.cfg.pan_law_3d.gains(r.pan);
                let mut send_gain = r.send_gain;
                if let Some(env) = self.reverb.as_ref().map(|rv| rv.params()) {
                    if sp.mode != crate::spatial::Mode3D::Disabled {
                        let rolloff = sp.room_rolloff_factor + env.room_rolloff_factor;
                        send_gain = distance_gain(DistanceModel::InverseClamped, r.distance, sp.min_distance, sp.max_distance, rolloff);
                        if efx.is_some() {
                            air = air_absorption_gain(env.air_absorption_hf_mb, r.distance_m, sp.air_absorption_factor);
                            air_ref = efx.unwrap().hf_reference;
                        } else {
                            direct_hf *= air_absorption_gain(env.air_absorption_hf_mb, r.distance_m, sp.air_absorption_factor);
                        }
                    }
                }
                ([l * vol * r.gain, rr * vol * r.gain, p.send.max(0.0) * vol * send_gain], !mono)
            }
            None => {
                let (l, r) = if mono {
                    self.cfg.pan_law.gains(p.pan)
                } else {
                    // Stereo sources keep both channels at unity in the centre.
                    match self.cfg.pan_law {
                        PanLaw::DirectSound => PanLaw::DirectSound.gains(p.pan),
                        _ => PanLaw::Balance.gains(p.pan),
                    }
                };
                ([l * vol, r * vol, p.send.max(0.0) * vol], false)
            }
        };
        let rate = if p.frequency > 0 { p.frequency } else { src.rate() };
        let step = (rate as f64 / self.cfg.sample_rate as f64 * pitch).clamp(1e-6, MAX_STEP);
        (gains, step, downmix, direct_hf, air, air_ref)
    }

    /// Renders one block (n <= BLOCK frames): voices into their buses and the reverb send,
    /// the reverb into its bus, then sub-mix buses into their parents.
    fn render_block(&mut self, n: usize) {
        for b in self.buses.iter_mut() {
            b.buf[..n].fill([0.0; 2]);
        }
        self.send[..n].fill(0.0);
        let nb = self.buses.len();
        for slot in 0..self.voices.len() {
            if self.voices[slot].rd.source.is_none() || self.voices[slot].paused {
                continue;
            }
            let (target, step, downmix, direct_hf, air, air_ref) = self.block_params(&self.voices[slot]);
            let sr = self.cfg.sample_rate as f32;
            let has_reverb = self.reverb.is_some() && self.reverb_enabled;
            let send_buf = &mut self.send;
            let kernels: &KernelBank = &self.kernels;
            let v = &mut self.voices[slot];
            let from = v.applied.unwrap_or(target);
            let bus = (v.rd.params.bus as usize).min(nb - 1);
            let buf = &mut self.buses[bus].buf;
            let inv = 1.0 / n as f32;
            if (direct_hf - v.direct_hf_applied).abs() > 1e-4 {
                v.direct_lp.set_hf_gain(direct_hf, sr);
                v.direct_hf_applied = direct_hf;
            }
            // The second reverb path: air absorption as a high shelf at the parameter set's HF reference (low and mid
            // frequencies untouched; loss `air` at the reference, `air`^2 above it).
            if (air - v.air_applied).abs() > 1e-4 {
                if air >= 0.9999 {
                    v.air_shelf = [HighShelf::default(); 2];
                } else {
                    let w = 2.0 * std::f32::consts::PI * (air_ref / sr).min(0.49);
                    for f in &mut v.air_shelf {
                        f.set(air * air, w);
                    }
                }
                v.air_applied = air;
            }
            let lp = !v.direct_lp.is_bypass();
            let send_on = has_reverb && (target[2] > 0.0 || from[2] > 0.0);
            let send_lp = !v.send_lp.is_bypass();
            let air_on = v.air_applied < 0.9999;
            let mut ended = false;
            for (i, out) in buf[..n].iter_mut().enumerate() {
                let t = (i + 1) as f32 * inv;
                let gl = from[0] + (target[0] - from[0]) * t;
                let gr = from[1] + (target[1] - from[1]) * t;
                let mut s = v.rs.sample(kernels, step, v.rd.params.quality);
                if downmix {
                    let m = 0.5 * (s[0] + s[1]);
                    s = [m, m];
                }
                if send_on {
                    let gs = from[2] + (target[2] - from[2]) * t;
                    let mut m = 0.5 * (s[0] + s[1]);
                    if send_lp {
                        m = v.send_lp.process_mono(m);
                    }
                    send_buf[i] += m * gs;
                }
                if lp {
                    s = v.direct_lp.process(s);
                }
                if air_on {
                    s = [v.air_shelf[0].process(s[0]), v.air_shelf[1].process(s[1])];
                }
                out[0] += s[0] * gl;
                out[1] += s[1] * gr;
                let pulled = v.rs.advance(step, || v.rd.pull());
                v.rd.advance_pos(pulled);
                if let Some(t) = v.rd.tail.as_mut() {
                    *t = t.saturating_sub(pulled);
                    if *t == 0 {
                        ended = true;
                        break;
                    }
                }
            }
            // once per voice and block: filter state stays finite
            v.direct_lp.sanitize();
            v.send_lp.sanitize();
            for f in &mut v.air_shelf {
                f.sanitize();
            }
            v.applied = Some(target);
            let level = target[0].max(target[1]);
            let sh = &self.shared.slots[slot];
            sh.level.store(level.to_bits(), Ordering::Relaxed);
            sh.position.store(v.rd.play_pos as u64, Ordering::Relaxed);
            if ended {
                self.end_voice(slot);
            }
        }
        if let Some(r) = self.reverb.as_mut().filter(|_| self.reverb_enabled) {
            let bus = (self.reverb_bus as usize).min(nb - 1);
            r.process(&self.send[..n], &mut self.buses[bus].buf[..n]);
        }
        // Sub-mix buses into their parents (children have higher ids).
        for b in (1..nb).rev() {
            let (lo, hi) = self.buses.split_at_mut(b);
            let child = &mut hi[0];
            let target = if child.params.muted { 0.0 } else { child.params.gain };
            let from = child.applied;
            let parent = (child.params.parent as usize).min(b - 1);
            let pbuf = &mut lo[parent].buf;
            for i in 0..n {
                let g = from + (target - from) * (i + 1) as f32 / n as f32;
                pbuf[i][0] += child.buf[i][0] * g;
                pbuf[i][1] += child.buf[i][1] * g;
            }
            child.applied = target;
        }
    }

    /// Renders interleaved f32 audio with `channels` channels (1 = mono downmix; >2: stereo in
    /// the first two channels, others silent). Output is clamped to [-1, 1].
    pub fn render(&mut self, out: &mut [f32], channels: usize) {
        let channels = channels.max(1);
        self.process_commands();
        let frames = out.len() / channels;
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(BLOCK);
            self.render_block(n);
            let target = {
                let m = &self.buses[0].params;
                if m.muted { 0.0 } else { m.gain * self.master_gain }
            };
            let from = self.master_applied;
            let master = &self.buses[0].buf;
            for i in 0..n {
                let g = from + (target - from) * (i + 1) as f32 / n as f32;
                // last guard: a non-finite sample never reaches the device
                let l = finite_or_zero(master[i][0] * g).clamp(-1.0, 1.0);
                let r = finite_or_zero(master[i][1] * g).clamp(-1.0, 1.0);
                let o = &mut out[(done + i) * channels..(done + i + 1) * channels];
                if channels == 1 {
                    o[0] = 0.5 * (l + r);
                } else {
                    o[0] = l;
                    o[1] = r;
                    o[2..].fill(0.0);
                }
            }
            self.master_applied = target;
            done += n;
        }
        self.shared.frames_rendered.fetch_add(frames as u64, Ordering::Relaxed);
    }

    /// Events dropped because the event queue was full (diagnostic; expected 0).
    pub fn lost_events(&self) -> u64 {
        self.lost_events
    }
}

#[inline]
fn finite_or_zero(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}
