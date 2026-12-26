//! The control half of the engine: [`Engine`] lives on the game/control thread, owns voice
//! allocation (priorities, stealing), stream refills, and talks to the [`Mixer`] only through
//! lock-free queues.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::buffer::{Channels, SoundBuffer, StreamRing, StreamSource};
use crate::format::Volume;
use crate::mixer::{BusId, BusParams, Command, Event, Mixer, MixerConfig, Param, Shared, Source, VoiceParams};
use crate::pan::PanLaw;
use crate::resample::{KernelBank, Quality};
use crate::reverb::{EfxReverbParams, ReverbParams};
use crate::spatial::{Listener, Source3D};
use crate::spsc;

/// Errors reported by the engine and backends.
#[derive(Debug, Clone, PartialEq)]
pub enum AudioError {
    /// The command queue is full (the mixer isn't running or is far behind).
    QueueFull,
    /// All voices are busy with sounds of higher priority.
    NoFreeVoice,
    /// The voice handle no longer refers to a playing voice.
    InvalidVoice,
    /// Invalid argument (format, channel count, bus id ...).
    Invalid(String),
    /// Output device / backend failure.
    Backend(String),
}

impl std::fmt::Display for AudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AudioError::QueueFull => write!(f, "audio command queue full"),
            AudioError::NoFreeVoice => write!(f, "no free voice"),
            AudioError::InvalidVoice => write!(f, "invalid voice"),
            AudioError::Invalid(s) => write!(f, "invalid argument: {s}"),
            AudioError::Backend(s) => write!(f, "audio backend: {s}"),
        }
    }
}
impl std::error::Error for AudioError {}

/// Engine configuration.
#[derive(Clone, Copy, Debug)]
pub struct EngineConfig {
    /// Output sample rate (use the device's rate; see the backends).
    pub sample_rate: u32,
    /// Simultaneous voices (hardware-voice budget).
    pub max_voices: usize,
    /// Mix buses including the master bus 0.
    pub max_buses: usize,
    pub pan_law: PanLaw,
    /// Pan law for 3D sources.
    pub pan_law_3d: PanLaw,
    /// Steal lower-priority voices when all are busy.
    pub voice_stealing: bool,
    /// Command queue capacity.
    pub command_capacity: usize,
    /// Allocate the environment reverb (about 2 MB at 48 kHz).
    pub reverb: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            sample_rate: 48000,
            max_voices: 64,
            max_buses: 8,
            pan_law: PanLaw::ConstantPower,
            pan_law_3d: PanLaw::ConstantPower,
            voice_stealing: true,
            command_capacity: 4096,
            reverb: true,
        }
    }
}

/// Handle of a playing voice (slot + generation; stale handles are ignored).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VoiceId {
    slot: u16,
    serial: u32,
}

impl VoiceId {
    pub fn slot(self) -> usize {
        self.slot as usize
    }
}

#[derive(Clone, Copy)]
struct SlotInfo {
    serial: u32,
    active: bool,
    priority: i32,
    seq: u64,
}

struct Feeder {
    voice: VoiceId,
    ring: Arc<StreamRing>,
    source: Box<dyn StreamSource>,
    scratch: Vec<f32>,
    done: bool,
}

impl Feeder {
    fn fill(&mut self) {
        let ch = self.ring.channels().count();
        while !self.done && self.ring.free() > 0 {
            let want = self.ring.free().min(self.scratch.len() / ch);
            let got = self.source.read(&mut self.scratch[..want * ch]).min(want);
            if got == 0 {
                self.ring.set_eof();
                self.done = true;
                break;
            }
            self.ring.push(&self.scratch[..got * ch]);
        }
    }
}

/// Control-side handle of the audio engine.
pub struct Engine {
    cfg: EngineConfig,
    commands: spsc::Producer<Command>,
    events: spsc::Consumer<Event>,
    shared: Arc<Shared>,
    slots: Vec<SlotInfo>,
    feeders: Vec<Feeder>,
    seq: u64,
}

/// Options for starting a voice.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlayOptions {
    pub params: VoiceParams,
    /// First source frame (static buffers).
    pub start_frame: usize,
    /// Start paused (allocate the voice without making sound yet).
    pub paused: bool,
    /// Position the voice in 3D (None = 2D voice using `params.pan`).
    pub spatial: Option<Source3D>,
}

impl From<VoiceParams> for PlayOptions {
    fn from(params: VoiceParams) -> Self {
        PlayOptions { params, ..Default::default() }
    }
}

impl Engine {
    /// Creates the engine and its real-time [`Mixer`]; hand the mixer to a backend
    /// (or render it yourself).
    pub fn new(cfg: EngineConfig) -> (Engine, Mixer) {
        let max_voices = cfg.max_voices.clamp(1, u16::MAX as usize);
        let (ctx, crx) = spsc::channel(cfg.command_capacity.max(16));
        // Every Ended event comes from one Play; the engine drains events before each play, so
        // at most max_voices + queued plays can be pending.
        let (etx, erx) = spsc::channel(cfg.command_capacity.max(16) + max_voices);
        let shared = Arc::new(Shared::new(max_voices));
        let kernels = Arc::new(KernelBank::new());
        let mixer = Mixer::new(
            MixerConfig { sample_rate: cfg.sample_rate, pan_law: cfg.pan_law, pan_law_3d: cfg.pan_law_3d },
            max_voices,
            cfg.max_buses,
            crx,
            etx,
            shared.clone(),
            kernels,
            cfg.reverb,
        );
        let engine = Engine {
            cfg: EngineConfig { max_voices, ..cfg },
            commands: ctx,
            events: erx,
            shared,
            slots: vec![SlotInfo { serial: 0, active: false, priority: 0, seq: 0 }; max_voices],
            feeders: Vec::new(),
            seq: 0,
        };
        (engine, mixer)
    }

    pub fn config(&self) -> &EngineConfig {
        &self.cfg
    }
    pub fn sample_rate(&self) -> u32 {
        self.cfg.sample_rate
    }

    fn send(&mut self, cmd: Command) -> Result<(), AudioError> {
        self.commands.push(cmd).map_err(|_| AudioError::QueueFull)
    }

    /// Processes mixer events (finished voices) and refills streams. Call regularly (e.g. once
    /// per game frame); stream rings must hold more audio than the interval between calls.
    pub fn update(&mut self) {
        self.drain_events();
        for f in &mut self.feeders {
            f.fill();
        }
    }

    fn drain_events(&mut self) {
        while let Some(ev) = self.events.pop() {
            match ev {
                Event::Ended { slot, serial, source } => {
                    let s = &mut self.slots[slot as usize];
                    if s.serial == serial {
                        s.active = false;
                    }
                    self.feeders.retain(|f| f.voice != VoiceId { slot, serial });
                    drop(source); // freed here, on the control thread
                }
            }
        }
    }

    fn alloc_slot(&mut self, priority: i32) -> Result<VoiceId, AudioError> {
        self.drain_events();
        let slot = match self.slots.iter().position(|s| !s.active) {
            Some(i) => i,
            None => {
                if !self.cfg.voice_stealing {
                    return Err(AudioError::NoFreeVoice);
                }
                // Victim: lowest priority, then quietest, then oldest.
                let level = |i: usize| f32::from_bits(self.shared.slots[i].level.load(Ordering::Relaxed));
                let victim = (0..self.slots.len())
                    .min_by(|&a, &b| {
                        let (sa, sb) = (&self.slots[a], &self.slots[b]);
                        sa.priority
                            .cmp(&sb.priority)
                            .then(level(a).partial_cmp(&level(b)).unwrap_or(std::cmp::Ordering::Equal))
                            .then(sa.seq.cmp(&sb.seq))
                    })
                    .unwrap();
                if self.slots[victim].priority > priority {
                    return Err(AudioError::NoFreeVoice);
                }
                let old = VoiceId { slot: victim as u16, serial: self.slots[victim].serial };
                self.feeders.retain(|f| f.voice != old);
                victim
            }
        };
        self.seq += 1;
        let s = &mut self.slots[slot];
        s.serial = s.serial.wrapping_add(1);
        s.active = true;
        s.priority = priority;
        s.seq = self.seq;
        self.shared.slots[slot].position.store(0, Ordering::Relaxed);
        Ok(VoiceId { slot: slot as u16, serial: s.serial })
    }

    fn launch(&mut self, source: Source, opts: PlayOptions) -> Result<VoiceId, AudioError> {
        finite_param(&Param::All(opts.params))?;
        finite_param(&Param::Spatial(opts.spatial))?;
        if self.commands.free() == 0 {
            return Err(AudioError::QueueFull);
        }
        let id = self.alloc_slot(opts.params.priority)?;
        self.shared.slots[id.slot()].position.store(opts.start_frame as u64, Ordering::Relaxed);
        let cmd = Command::Play { slot: id.slot, serial: id.serial, source, params: opts.params, spatial: opts.spatial, start_frame: opts.start_frame, paused: opts.paused };
        if self.send(cmd).is_err() {
            self.slots[id.slot()].active = false;
            return Err(AudioError::QueueFull);
        }
        Ok(id)
    }

    /// Plays a static buffer.
    pub fn play(&mut self, buffer: &Arc<SoundBuffer>, opts: impl Into<PlayOptions>) -> Result<VoiceId, AudioError> {
        self.launch(Source::Static(buffer.clone()), opts.into())
    }

    /// Plays a stream: `source` is pulled on this thread (in `update`) into a ring of
    /// `ring_frames` frames, which is filled before the voice starts.
    pub fn play_stream(
        &mut self,
        source: impl StreamSource + 'static,
        channels: Channels,
        sample_rate: u32,
        ring_frames: usize,
        opts: impl Into<PlayOptions>,
    ) -> Result<VoiceId, AudioError> {
        let ring = StreamRing::new(ring_frames, channels, sample_rate);
        let mut feeder = Feeder {
            voice: VoiceId { slot: 0, serial: 0 },
            ring: ring.clone(),
            source: Box::new(source),
            scratch: vec![0.0; 1024 * channels.count()],
            done: false,
        };
        feeder.fill();
        let mut opts = opts.into();
        opts.start_frame = 0;
        let id = self.launch(Source::Stream(ring), opts)?;
        feeder.voice = id;
        self.feeders.push(feeder);
        Ok(id)
    }

    /// Ring of a playing stream voice (fill level, underruns, eof).
    pub fn stream_ring(&self, id: VoiceId) -> Option<&Arc<StreamRing>> {
        self.feeders.iter().find(|f| f.voice == id).map(|f| &f.ring)
    }

    fn check(&self, id: VoiceId) -> Result<(), AudioError> {
        match self.slots.get(id.slot()) {
            Some(s) if s.serial == id.serial && s.active => Ok(()),
            _ => Err(AudioError::InvalidVoice),
        }
    }

    fn set(&mut self, id: VoiceId, param: Param) -> Result<(), AudioError> {
        self.check(id)?;
        finite_param(&param)?;
        self.send(Command::Set { slot: id.slot, serial: id.serial, param })
    }

    pub fn stop(&mut self, id: VoiceId) -> Result<(), AudioError> {
        self.check(id)?;
        self.feeders.retain(|f| f.voice != id);
        self.send(Command::Stop { slot: id.slot, serial: id.serial })
    }
    pub fn set_paused(&mut self, id: VoiceId, paused: bool) -> Result<(), AudioError> {
        self.check(id)?;
        self.send(Command::Pause { slot: id.slot, serial: id.serial, paused })
    }
    /// Restarts a static voice at `frame`.
    pub fn seek(&mut self, id: VoiceId, frame: usize) -> Result<(), AudioError> {
        self.check(id)?;
        self.shared.slots[id.slot()].position.store(frame as u64, Ordering::Relaxed);
        self.send(Command::Seek { slot: id.slot, serial: id.serial, frame })
    }
    pub fn set_volume(&mut self, id: VoiceId, v: Volume) -> Result<(), AudioError> {
        self.set(id, Param::Volume(v.as_linear()))
    }
    pub fn set_pan(&mut self, id: VoiceId, pan: f32) -> Result<(), AudioError> {
        self.set(id, Param::Pan(pan))
    }
    pub fn set_pitch(&mut self, id: VoiceId, pitch: f32) -> Result<(), AudioError> {
        self.set(id, Param::Pitch(pitch))
    }
    /// Source sample-rate override in Hz (0 = the buffer's own rate).
    pub fn set_frequency(&mut self, id: VoiceId, hz: u32) -> Result<(), AudioError> {
        self.set(id, Param::Frequency(hz))
    }
    pub fn set_bus(&mut self, id: VoiceId, bus: BusId) -> Result<(), AudioError> {
        self.set(id, Param::Bus(bus))
    }
    pub fn set_looping(&mut self, id: VoiceId, on: bool, start: usize, end: usize) -> Result<(), AudioError> {
        self.set(id, Param::Looping { on, start, end })
    }
    pub fn set_direct_hf(&mut self, id: VoiceId, gain: f32) -> Result<(), AudioError> {
        self.set(id, Param::DirectHf(gain))
    }
    pub fn set_send(&mut self, id: VoiceId, level: f32, hf: f32) -> Result<(), AudioError> {
        self.set(id, Param::Send(level))?;
        self.set(id, Param::SendHf(hf))
    }
    pub fn set_quality(&mut self, id: VoiceId, q: Quality) -> Result<(), AudioError> {
        self.set(id, Param::Quality(q))
    }
    /// Replaces all parameters at once.
    pub fn set_params(&mut self, id: VoiceId, p: VoiceParams) -> Result<(), AudioError> {
        // validate the handle (and the values) before touching the slot: a stale handle must not
        // change the priority of whatever voice now owns it
        self.check(id)?;
        finite_param(&Param::All(p))?;
        let priority = p.priority;
        self.set(id, Param::All(p))?;
        self.slots[id.slot()].priority = priority;
        Ok(())
    }
    pub fn set_priority(&mut self, id: VoiceId, priority: i32) -> Result<(), AudioError> {
        self.check(id)?;
        self.slots[id.slot()].priority = priority;
        Ok(())
    }

    /// True until the mixer reports the voice finished (after [`Engine::update`]).
    pub fn is_playing(&mut self, id: VoiceId) -> bool {
        self.drain_events();
        self.check(id).is_ok()
    }
    /// Play position in source frames (updated by the mixer once per block).
    pub fn position(&self, id: VoiceId) -> Option<u64> {
        self.check(id).ok()?;
        Some(self.shared.slots[id.slot()].position.load(Ordering::Relaxed))
    }
    pub fn active_voices(&mut self) -> usize {
        self.drain_events();
        self.slots.iter().filter(|s| s.active).count()
    }
    /// Output frames the mixer has rendered.
    pub fn frames_rendered(&self) -> u64 {
        self.shared.frames_rendered.load(Ordering::Relaxed)
    }

    pub fn set_bus_params(&mut self, bus: BusId, params: BusParams) -> Result<(), AudioError> {
        if bus as usize >= self.cfg.max_buses.max(1) || (bus != 0 && params.parent >= bus) {
            return Err(AudioError::Invalid(format!("bus {bus} / parent {}", params.parent)));
        }
        self.send(Command::Bus { bus, params })
    }
    pub fn set_master_volume(&mut self, v: Volume) -> Result<(), AudioError> {
        if !v.as_linear().is_finite() {
            return Err(AudioError::Invalid("non-finite master volume".into()));
        }
        self.send(Command::MasterGain(v.as_linear()))
    }
    /// Turns 3D positioning on (Some) or off (None) for a voice, or updates its 3D parameters.
    pub fn set_3d(&mut self, id: VoiceId, source: Option<Source3D>) -> Result<(), AudioError> {
        self.set(id, Param::Spatial(source))
    }
    pub fn set_listener(&mut self, l: Listener) -> Result<(), AudioError> {
        let v = [l.position, l.velocity, l.front, l.top].concat();
        if !v.iter().chain([l.distance_factor, l.rolloff_factor, l.doppler_factor].iter()).all(|x| x.is_finite()) {
            return Err(AudioError::Invalid("non-finite listener parameter".into()));
        }
        self.send(Command::Listener(l))
    }
    /// Sets the environment reverb (EAX 2.0 listener parameters).
    pub fn set_environment(&mut self, p: ReverbParams) -> Result<(), AudioError> {
        let floats = [p.room_rolloff_factor, p.decay_time, p.decay_hf_ratio, p.reflections_delay, p.reverb_delay, p.environment_size, p.diffusion, p.density, p.air_absorption_hf_mb];
        if !floats.iter().all(|x| x.is_finite()) {
            return Err(AudioError::Invalid("non-finite reverb parameter".into()));
        }
        self.send(Command::Reverb(p))
    }
    /// Sets the environment reverb from the open EFX reverb / I3DL2 parameter set (the reverb's
    /// second parameter path; see [`crate::reverb::EfxReverbParams`]).
    pub fn set_environment_efx(&mut self, p: &EfxReverbParams) -> Result<(), AudioError> {
        let floats = [
            p.density, p.diffusion, p.gain, p.gain_hf, p.gain_lf, p.decay_time, p.decay_hf_ratio, p.decay_lf_ratio,
            p.reflections_gain, p.reflections_delay, p.late_reverb_gain, p.late_reverb_delay, p.echo_time, p.echo_depth,
            p.modulation_time, p.modulation_depth, p.air_absorption_gain_hf, p.hf_reference, p.lf_reference,
            p.room_rolloff_factor,
        ];
        if !floats.iter().all(|x| x.is_finite()) {
            return Err(AudioError::Invalid("non-finite reverb parameter".into()));
        }
        self.send(Command::ReverbEfx(*p))
    }
    /// Bus the reverb output is mixed into (default master).
    /// Switches the environment reverb on or off at run time. Off is the "faithful" mode for
    /// games whose original PC release only had reverb with hardware 3D (EAX) drivers: sends
    /// are ignored and no reverb is computed. Switching off clears the tail.
    pub fn set_reverb_enabled(&mut self, on: bool) -> Result<(), AudioError> {
        self.send(Command::ReverbEnabled(on))
    }
    /// Play and write cursors in source frames, like DirectSound `GetCurrentPosition`: the
    /// write cursor is where data may still be changed without affecting what is already
    /// committed to the mixer (play + [`crate::resample::LOOKAHEAD_FRAMES`]), wrapped for
    /// looping static buffers of `buffer_frames` frames.
    pub fn cursors(&self, id: VoiceId, buffer_frames: usize) -> Option<(u64, u64)> {
        let play = self.position(id)?;
        let mut write = play + crate::resample::LOOKAHEAD_FRAMES as u64;
        if buffer_frames > 0 {
            write %= buffer_frames as u64;
        }
        Some((play, write))
    }
    pub fn set_reverb_bus(&mut self, bus: BusId) -> Result<(), AudioError> {
        self.send(Command::ReverbBus(bus))
    }
    pub fn set_pan_law_3d(&mut self, law: PanLaw) -> Result<(), AudioError> {
        self.cfg.pan_law_3d = law;
        self.send(Command::PanLaw3D(law))
    }
    pub fn set_pan_law(&mut self, law: PanLaw) -> Result<(), AudioError> {
        self.cfg.pan_law = law;
        self.send(Command::PanLaw(law))
    }
}

/// Renders `frames` stereo frames offline, calling [`Engine::update`] before every
/// `block` frames (deterministic: same commands, same output).
pub fn render_offline(engine: &mut Engine, mixer: &mut Mixer, frames: usize, block: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; frames * 2];
    let block = block.max(1);
    let mut done = 0;
    while done < frames {
        let n = block.min(frames - done);
        engine.update();
        mixer.render(&mut out[done * 2..(done + n) * 2], 2);
        done += n;
    }
    engine.update();
    out
}

/// Rejects non-finite (NaN, infinite) floating-point parameters before they reach the mixer: a
/// single NaN would otherwise reach the device and stay in the reverb's feedback loop.
fn finite_param(p: &Param) -> Result<(), AudioError> {
    let ok = match p {
        Param::Volume(x) | Param::Pan(x) | Param::Pitch(x) | Param::DirectHf(x) | Param::Send(x) | Param::SendHf(x) => x.is_finite(),
        Param::All(v) => [v.volume, v.pan, v.pitch, v.direct_hf, v.send, v.send_hf].iter().all(|x| x.is_finite()),
        Param::Spatial(Some(s)) => {
            let model = match s.distance_model {
                crate::spatial::DistanceModel::LinearDbClamped(r) => r.is_finite(),
                _ => true,
            };
            model
                && [s.position, s.velocity, s.cone_orientation].concat().iter().all(|x| x.is_finite())
                && [s.min_distance, s.max_distance, s.cone_inside_angle, s.cone_outside_angle, s.room_rolloff_factor].iter().all(|x| x.is_finite())
        }
        _ => true,
    };
    if ok { Ok(()) } else { Err(AudioError::Invalid("non-finite parameter".into())) }
}
