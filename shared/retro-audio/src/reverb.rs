//! Environment reverb with EAX 2.0-compatible parameters, implemented as an 8-line feedback
//! delay network (FDN). Written for this crate.
//!
//! Signal flow (mono send in, stereo out):
//! ```text
//! send ─ Room gain ─ RoomHF low-pass ─ pre-delay line ─┬─ early taps (ReflectionsDelay + pattern) ─ Reflections gain ─┐
//!                                                      └─ late tap (ReflectionsDelay + ReverbDelay) ─ 4 allpass       │
//!                                                            diffusers (Diffusion) ─ 8-line FDN (Hadamard feedback,   │
//!                                                            per-line gain/low-pass for DecayTime/DecayHFRatio) ─ Reverb gain ─ +─ out L/R
//! ```
//! * Each line `i` of length `L_i` samples gets gain `10^(-3 L_i / (T60 fs))`, so every
//!   recirculation loses exactly the amount that gives a 60 dB decay in `decay_time`
//!   (the Hadamard matrix is orthogonal, i.e. lossless).
//! * A one-pole low-pass in each line gives the high-frequency (5 kHz) decay time
//!   `decay_time * decay_hf_ratio`. Ratios above 1 are clamped to 1 (no HF boost), and with
//!   `decay_hf_limit` the HF decay is also limited by air absorption, like EAX's
//!   DECAYHFLIMIT flag.
//! * `environment_size` scales the delay lengths (room dimensions; 7.5 m = nominal);
//!   `density` scales the FDN line lengths (modal density); `diffusion` sets the allpass
//!   coefficients (echo density of the onset).
//!
//! The second parameter path (open EFX reverb / I3DL2) allows `decay_hf_ratio` up to 2.0,
//! applies a second-order high shelf (dB midpoint at the HF reference) to each FDN line to shape the HF decay independently of
//! the LF decay, and includes energy normalisation to keep late reverberation level constant
//! regardless of `decay_time`. LF controls (`gain_lf`, `decay_lf_ratio`, `lf_reference`),
//! echo, and modulation parameters are stored and returned by `efx_params` but not yet
//! rendered.
//!
//! All memory is allocated in [`Reverb::new`] for the largest settings; [`Reverb::set_params`]
//! and [`Reverb::process`] don't allocate (they run on the audio thread).

use crate::filter::{HF_REFERENCE_HZ, OnePole, HighShelf, lowpass_pole};
use crate::format::{db_to_linear, millibels_to_linear};

/// EAX 2.0 listener ("environment") parameters in EAX units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReverbParams {
    /// Master level of the room effect, mB (-10000..0).
    pub room_mb: i32,
    /// Room effect level at 5 kHz relative to low frequencies, mB (-10000..0).
    pub room_hf_mb: i32,
    /// Rolloff of the reflected sound with distance, added to each source's factor (0..10).
    pub room_rolloff_factor: f32,
    /// Late reverb RT60 at low frequencies, seconds (0.1..20).
    pub decay_time: f32,
    /// HF decay time / LF decay time (0.1..2).
    pub decay_hf_ratio: f32,
    /// Early reflections level relative to room, mB (-10000..1000).
    pub reflections_mb: i32,
    /// Delay of the first reflection, seconds (0..0.3).
    pub reflections_delay: f32,
    /// Late reverb level relative to room, mB (-10000..2000).
    pub reverb_mb: i32,
    /// Late reverb delay relative to the first reflection, seconds (0..0.1).
    pub reverb_delay: f32,
    /// Apparent room size in metres (1..100).
    pub environment_size: f32,
    /// Echo density of the onset (0..1).
    pub diffusion: f32,
    /// Modal density (0..1). Not an EAX 2.0 property (EAX 3 / I3DL2); 1 = EAX 2 behaviour.
    pub density: f32,
    /// Air absorption at 5 kHz, mB per metre (-100..0). Applied to 3D sources' direct path.
    pub air_absorption_hf_mb: f32,
    /// Limit the HF decay time by air absorption (EAXLISTENERFLAGS_DECAYHFLIMIT).
    pub decay_hf_limit: bool,
}

impl Default for ReverbParams {
    /// The EAX 2.0 listener defaults (generic environment).
    fn default() -> Self {
        ReverbParams {
            room_mb: -1000,
            room_hf_mb: -100,
            room_rolloff_factor: 0.0,
            decay_time: 1.49,
            decay_hf_ratio: 0.83,
            reflections_mb: -2602,
            reflections_delay: 0.007,
            reverb_mb: 200,
            reverb_delay: 0.011,
            environment_size: 7.5,
            diffusion: 1.0,
            density: 1.0,
            air_absorption_hf_mb: -5.0,
            decay_hf_limit: true,
        }
    }
}

impl ReverbParams {
    /// Room effect switched off (no output, processing skipped once the tail has died).
    pub fn off() -> Self {
        ReverbParams { room_mb: -10000, ..Default::default() }
    }
    /// Clamps every field to its EAX 2.0 range.
    pub fn clamped(mut self) -> Self {
        self.room_mb = self.room_mb.clamp(-10000, 0);
        self.room_hf_mb = self.room_hf_mb.clamp(-10000, 0);
        self.room_rolloff_factor = self.room_rolloff_factor.clamp(0.0, 10.0);
        self.decay_time = self.decay_time.clamp(0.1, 20.0);
        self.decay_hf_ratio = self.decay_hf_ratio.clamp(0.1, 2.0);
        self.reflections_mb = self.reflections_mb.clamp(-10000, 1000);
        self.reflections_delay = self.reflections_delay.clamp(0.0, 0.3);
        self.reverb_mb = self.reverb_mb.clamp(-10000, 2000);
        self.reverb_delay = self.reverb_delay.clamp(0.0, 0.1);
        self.environment_size = self.environment_size.clamp(1.0, 100.0);
        self.diffusion = self.diffusion.clamp(0.0, 1.0);
        self.density = self.density.clamp(0.0, 1.0);
        self.air_absorption_hf_mb = self.air_absorption_hf_mb.clamp(-100.0, 0.0);
        self
    }
}

/// Reverb parameters of the open EFX reverb / I3DL2 model: linear gains, seconds, ratios, Hz.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EfxReverbParams {
    /// Modal density (0..1).
    pub density: f32,
    /// Echo density of the onset (0..1).
    pub diffusion: f32,
    /// Master level of the room effect (0..1).
    pub gain: f32,
    /// Room effect level at HF reference relative to LF (0..1).
    pub gain_hf: f32,
    /// Room effect level at LF reference relative to LF (0..1).
    pub gain_lf: f32,
    /// Late reverb RT60 at LF (0.1..20).
    pub decay_time: f32,
    /// HF decay time / LF decay time (0.1..2).
    pub decay_hf_ratio: f32,
    /// LF decay time / HF decay time (0.1..2).
    pub decay_lf_ratio: f32,
    /// Early reflections gain (0..3.16).
    pub reflections_gain: f32,
    /// Early reflections delay (0..0.3).
    pub reflections_delay: f32,
    /// Late reverb gain (0..10).
    pub late_reverb_gain: f32,
    /// Late reverb delay (0..0.1).
    pub late_reverb_delay: f32,
    /// Echo delay (0.075..0.25).
    pub echo_time: f32,
    /// Echo depth (0..1).
    pub echo_depth: f32,
    /// Modulation time (0.04..4).
    pub modulation_time: f32,
    /// Modulation depth (0..1).
    pub modulation_depth: f32,
    /// Air absorption gain at HF reference (0.892..1).
    pub air_absorption_gain_hf: f32,
    /// HF reference frequency (1000..20000).
    pub hf_reference: f32,
    /// LF reference frequency (20..1000).
    pub lf_reference: f32,
    /// Room rolloff factor (0..10).
    pub room_rolloff_factor: f32,
    /// Limit the HF decay time by air absorption.
    pub decay_hf_limit: bool,
}

impl Default for EfxReverbParams {
    fn default() -> Self {
        EfxReverbParams {
            density: 1.0,
            diffusion: 1.0,
            gain: 0.32,
            gain_hf: 0.89,
            gain_lf: 1.0,
            decay_time: 1.49,
            decay_hf_ratio: 0.83,
            decay_lf_ratio: 1.0,
            reflections_gain: 0.05,
            reflections_delay: 0.007,
            late_reverb_gain: 1.26,
            late_reverb_delay: 0.011,
            echo_time: 0.25,
            echo_depth: 0.0,
            modulation_time: 0.25,
            modulation_depth: 0.0,
            air_absorption_gain_hf: 0.994,
            hf_reference: 5000.0,
            lf_reference: 250.0,
            room_rolloff_factor: 0.0,
            decay_hf_limit: true,
        }
    }
}

impl EfxReverbParams {
    /// Clamps every field to its EFX / I3DL2 range.
    pub fn clamped(mut self) -> Self {
        self.density = self.density.clamp(0.0, 1.0);
        self.diffusion = self.diffusion.clamp(0.0, 1.0);
        self.gain = self.gain.clamp(0.0, 1.0);
        self.gain_hf = self.gain_hf.clamp(0.0, 1.0);
        self.gain_lf = self.gain_lf.clamp(0.0, 1.0);
        self.decay_time = self.decay_time.clamp(0.1, 20.0);
        self.decay_hf_ratio = self.decay_hf_ratio.clamp(0.1, 2.0);
        self.decay_lf_ratio = self.decay_lf_ratio.clamp(0.1, 2.0);
        self.reflections_gain = self.reflections_gain.clamp(0.0, 3.16);
        self.reflections_delay = self.reflections_delay.clamp(0.0, 0.3);
        self.late_reverb_gain = self.late_reverb_gain.clamp(0.0, 10.0);
        self.late_reverb_delay = self.late_reverb_delay.clamp(0.0, 0.1);
        self.echo_time = self.echo_time.clamp(0.075, 0.25);
        self.echo_depth = self.echo_depth.clamp(0.0, 1.0);
        self.modulation_time = self.modulation_time.clamp(0.04, 4.0);
        self.modulation_depth = self.modulation_depth.clamp(0.0, 1.0);
        self.air_absorption_gain_hf = self.air_absorption_gain_hf.clamp(0.892, 1.0);
        self.hf_reference = self.hf_reference.clamp(1000.0, 20000.0);
        self.lf_reference = self.lf_reference.clamp(20.0, 1000.0);
        self.room_rolloff_factor = self.room_rolloff_factor.clamp(0.0, 10.0);
        self
    }
}

/// Listener values in millibels, the convention of older environmental audio interfaces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MillibelListener {
    /// Environment size (0..100).
    pub environment_size: f32,
    /// Diffusion (0..1).
    pub diffusion: f32,
    /// Room gain (mB).
    pub room: i32,
    /// Room HF gain (mB).
    pub room_hf: i32,
    /// Room LF gain (mB).
    pub room_lf: i32,
    /// Decay time (s).
    pub decay_time: f32,
    /// Decay HF ratio.
    pub decay_hf_ratio: f32,
    /// Decay LF ratio.
    pub decay_lf_ratio: f32,
    /// Reflections gain (mB).
    pub reflections: i32,
    /// Reflections delay (s).
    pub reflections_delay: f32,
    /// Reverb gain (mB).
    pub reverb: i32,
    /// Reverb delay (s).
    pub reverb_delay: f32,
    /// Echo time (s).
    pub echo_time: f32,
    /// Echo depth.
    pub echo_depth: f32,
    /// Modulation time (s).
    pub modulation_time: f32,
    /// Modulation depth.
    pub modulation_depth: f32,
    /// Air absorption HF (mB/m).
    pub air_absorption_hf: f32,
    /// HF reference (Hz).
    pub hf_reference: f32,
    /// LF reference (Hz).
    pub lf_reference: f32,
    /// Room rolloff factor.
    pub room_rolloff_factor: f32,
    /// Decay HF limit.
    pub decay_hf_limit: bool,
}

impl EfxReverbParams {
    /// Converts millibel listener values to the open EFX reverb parameter set.
    pub fn from_millibels(m: &MillibelListener) -> Self {
        let g = |mb: i32| {
            if mb <= -10000 {
                0.0
            } else {
                10f32.powf(mb as f32 / 2000.0)
            }
        };
        let air = if m.air_absorption_hf <= -10000.0 {
            0.0
        } else {
            10f32.powf(m.air_absorption_hf / 2000.0)
        };
        let density = (m.environment_size.powi(3) / 16.0).min(1.0);
        EfxReverbParams {
            density,
            diffusion: m.diffusion,
            gain: g(m.room),
            gain_hf: g(m.room_hf),
            gain_lf: g(m.room_lf),
            decay_time: m.decay_time,
            decay_hf_ratio: m.decay_hf_ratio,
            decay_lf_ratio: m.decay_lf_ratio,
            reflections_gain: g(m.reflections),
            reflections_delay: m.reflections_delay,
            late_reverb_gain: g(m.reverb),
            late_reverb_delay: m.reverb_delay,
            echo_time: m.echo_time,
            echo_depth: m.echo_depth,
            modulation_time: m.modulation_time,
            modulation_depth: m.modulation_depth,
            air_absorption_gain_hf: air,
            hf_reference: m.hf_reference,
            lf_reference: m.lf_reference,
            room_rolloff_factor: m.room_rolloff_factor,
            decay_hf_limit: m.decay_hf_limit,
        }
        .clamped()
    }
}

const LINES: usize = 8;
/// FDN line lengths in ms at the nominal 7.5 m size (mutually incommensurate).
const LINE_MS: [f32; LINES] = [29.7, 37.1, 41.1, 43.7, 47.9, 53.3, 59.9, 67.1];
/// Output signs per line for left and right (orthogonal patterns).
const OUT_L: [f32; LINES] = [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0];
const OUT_R: [f32; LINES] = [1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0];
const IN_SIGN: [f32; LINES] = [1.0, 1.0, 1.0, -1.0, 1.0, -1.0, -1.0, 1.0];
/// Input diffuser allpass lengths (ms at nominal size).
const AP_MS: [f32; 4] = [4.7, 6.1, 8.9, 12.7];
/// Early reflection pattern: (offset ms at nominal size, gain, left, right).
const ER: [(f32, f32, f32, f32); 7] = [
    (0.0, 1.0, 1.0, 1.0),
    (3.1, 0.8, 1.0, 0.0),
    (5.3, 0.75, 0.0, 1.0),
    (7.9, 0.6, 1.0, 0.0),
    (11.3, 0.55, 0.0, 1.0),
    (14.9, 0.45, 1.0, 0.0),
    (19.1, 0.4, 0.0, 1.0),
];
const NOMINAL_SIZE: f32 = 7.5;
const MAX_SCALE: f32 = 100.0 / NOMINAL_SIZE;
/// Absolute level of the second path's early reflections (-2.1 dB). The parameter set defines
/// only relative levels; this constant matches the mean energy of a widely used open
/// implementation of the set over four rooms, small to very large. Level steps between rooms
/// follow the parameters.
const EFX_REFLECTIONS_TRIM: f32 = 0.785;
/// Absolute level of the second path's late reverb (-0.35 dB), set the same way as
/// [`EFX_REFLECTIONS_TRIM`].
const EFX_LATE_TRIM: f32 = 0.961;

struct Delay {
    buf: Box<[f32]>,
    w: usize,
}

impl Delay {
    fn new(cap: usize) -> Self {
        Delay { buf: vec![0.0; cap.max(2)].into_boxed_slice(), w: 0 }
    }
    #[inline]
    fn write(&mut self, x: f32) {
        self.buf[self.w] = x;
        self.w += 1;
        if self.w == self.buf.len() {
            self.w = 0;
        }
    }
    /// Sample written `d` writes ago (d >= 1).
    #[inline]
    fn tap(&self, d: usize) -> f32 {
        let n = self.buf.len();
        self.buf[(self.w + n - d.min(n)) % n]
    }
    fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}

pub struct Reverb {
    fs: f32,
    params: ReverbParams,
    /// EFX parameters if using the second parameter path.
    efx: Option<EfxReverbParams>,
    pre: Delay,
    lines: [Delay; LINES],
    line_len: [usize; LINES],
    line_gain: [f32; LINES],
    line_lp: [OnePole; LINES],
    /// Second-order high shelf per line for the second path's HF decay.
    shelf: [HighShelf; LINES],
    aps: [Delay; 4],
    ap_len: [usize; 4],
    ap_g: f32,
    input_lp: OnePole,
    room_gain: f32,
    er_taps: [(usize, f32, f32); 7],
    late_tap: usize,
    late_gain: f32,
    /// HF reference frequency in Hz.
    hf_ref: f32,
    /// LF reference (rad/sample) at which the second path holds the decay time exactly.
    w_lf: f32,
    /// Samples processed with zero input (to skip processing once the tail is gone).
    idle: usize,
    idle_limit: usize,
}

impl Reverb {
    pub fn new(sample_rate: u32) -> Self {
        let fs = sample_rate as f32;
        let ms = |m: f32| (m * 0.001 * fs).ceil() as usize + 2;
        let pre_cap = ms(300.0 + 100.0 + 19.1 * MAX_SCALE + 10.0);
        let mut r = Reverb {
            fs,
            params: ReverbParams::default(),
            efx: None,
            pre: Delay::new(pre_cap),
            lines: std::array::from_fn(|i| Delay::new(ms(LINE_MS[i] * MAX_SCALE))),
            line_len: [1; LINES],
            line_gain: [0.0; LINES],
            line_lp: [OnePole::default(); LINES],
            shelf: [HighShelf::default(); LINES],
            aps: std::array::from_fn(|i| Delay::new(ms(AP_MS[i] * MAX_SCALE))),
            ap_len: [1; 4],
            ap_g: 0.0,
            input_lp: OnePole::default(),
            room_gain: 0.0,
            er_taps: [(1, 0.0, 0.0); 7],
            late_tap: 1,
            late_gain: 0.0,
            hf_ref: HF_REFERENCE_HZ,
            w_lf: 0.0,
            idle: usize::MAX / 2,
            idle_limit: 0,
        };
        r.set_params(ReverbParams::default());
        r
    }

    pub fn params(&self) -> &ReverbParams {
        &self.params
    }

    /// Returns the EFX parameters if the second parameter path is active, else None.
    pub fn efx_params(&self) -> Option<EfxReverbParams> {
        self.efx
    }

    /// Applies new parameters (no allocation; safe on the audio thread).
    pub fn set_params(&mut self, p: ReverbParams) {
        self.efx = None;
        self.hf_ref = HF_REFERENCE_HZ;
        self.apply(p);
    }

    /// Applies open EFX reverb / I3DL2 parameters.
    pub fn set_efx_params(&mut self, e: &EfxReverbParams) {
        let e = e.clamped();
        self.efx = Some(e);
        self.hf_ref = e.hf_reference;
        self.w_lf = 2.0 * std::f32::consts::PI * (e.lf_reference / self.fs).min(0.49);
        let p = Self::efx_to_internal_params(&e);
        self.apply(p);
    }

    fn efx_to_internal_params(e: &EfxReverbParams) -> ReverbParams {
        let mb = |g: f32| {
            if g <= 1e-5 {
                -10000
            } else {
                (2000.0 * g.log10()).round() as i32
            }
        };
        let air_mb = 2000.0 * e.air_absorption_gain_hf.log10();
        ReverbParams {
            room_mb: mb(e.gain),
            room_hf_mb: mb(e.gain_hf),
            room_rolloff_factor: e.room_rolloff_factor,
            decay_time: e.decay_time,
            decay_hf_ratio: e.decay_hf_ratio,
            reflections_mb: mb(e.reflections_gain),
            reflections_delay: e.reflections_delay,
            reverb_mb: mb(e.late_reverb_gain),
            reverb_delay: e.late_reverb_delay,
            environment_size: NOMINAL_SIZE,
            diffusion: e.diffusion,
            density: e.density,
            air_absorption_hf_mb: air_mb,
            decay_hf_limit: e.decay_hf_limit,
        }
    }

    fn apply(&mut self, p: ReverbParams) {
        let p = p.clamped();
        self.params = p;
        let fs = self.fs;
        let size = p.environment_size / NOMINAL_SIZE;
        let density_scale = 0.25 + 0.75 * p.density;
        let w0 = 2.0 * std::f32::consts::PI * (self.hf_ref / fs).min(0.49);
        // HF decay time, limited by air absorption if requested
        let mut t_hf = p.decay_time * p.decay_hf_ratio.min(1.0);
        if p.decay_hf_limit && p.air_absorption_hf_mb < 0.0 {
            let db_per_s = -p.air_absorption_hf_mb / 100.0 * crate::spatial::SPEED_OF_SOUND;
            t_hf = t_hf.min(60.0 / db_per_s);
        }

        let is_efx = self.efx.is_some();
        let mut min_len = usize::MAX;

        for i in 0..LINES {
            let cap = self.lines[i].buf.len() - 1;
            let len = ((LINE_MS[i] * size * density_scale * 0.001 * fs) as usize).clamp(16, cap);
            self.line_len[i] = len;
            min_len = min_len.min(len);

            if is_efx {
                // EFX path: HF decay is shaped by shelf, line LP is bypassed
                let mut t_hf_efx = p.decay_time * p.decay_hf_ratio;
                if p.decay_hf_limit && p.air_absorption_hf_mb < 0.0 {
                    let db_per_s = -p.air_absorption_hf_mb / 100.0 * crate::spatial::SPEED_OF_SOUND;
                    t_hf_efx = t_hf_efx.min(60.0 / db_per_s);
                }
                let g = 10f32.powf(-3.0 * len as f32 / (p.decay_time * fs));
                let g_hf = 10f32.powf(-3.0 * len as f32 / (t_hf_efx * fs));
                let k = g_hf / g; // may be > 1
                self.line_lp[i].set_pole(0.0); // bypass
                self.shelf[i].set(k * k, w0);
                // the shelf still attenuates a little below its midpoint: hold the
                // decay time exactly at the LF reference
                self.line_gain[i] = g / self.shelf[i].gain_at(self.w_lf);
            } else {
                // Old path
                let g = 10f32.powf(-3.0 * len as f32 / (p.decay_time * fs));
                let g_hf = 10f32.powf(-3.0 * len as f32 / (t_hf * fs));
                self.line_gain[i] = g;
                self.line_lp[i].set_pole(lowpass_pole((g_hf / g).min(1.0), w0));
                self.shelf[i] = HighShelf::default();
            }
        }

        for i in 0..4 {
            let cap = self.aps[i].buf.len() - 1;
            self.ap_len[i] = ((AP_MS[i] * size.min(4.0) * 0.001 * fs) as usize).clamp(2, cap);
        }
        self.ap_g = 0.7 * p.diffusion;
        self.room_gain = millibels_to_linear(p.room_mb);
        if is_efx {
            self.input_lp.set_pole(lowpass_pole(millibels_to_linear(p.room_hf_mb), w0));
        } else {
            self.input_lp.set_hf_gain(millibels_to_linear(p.room_hf_mb), fs);
        }
        // early reflections: each channel's energy equals the Reflections level squared
        let refl = millibels_to_linear(p.reflections_mb);
        let norm_l = ER.iter().map(|t| t.1 * t.1 * t.2).sum::<f32>().sqrt();
        let norm_r = ER.iter().map(|t| t.1 * t.1 * t.3).sum::<f32>().sqrt();
        let pre_cap = self.pre.buf.len() - 1;
        let d0 = p.reflections_delay * fs;
        for (k, &(off, g, l, r)) in ER.iter().enumerate() {
            let d = ((d0 + off * size * 0.001 * fs) as usize + 1).clamp(1, pre_cap);
            let trim = if is_efx { EFX_REFLECTIONS_TRIM } else { 1.0 };
            self.er_taps[k] = (d, refl * g / norm_l * l * trim, refl * g / norm_r * r * trim);
        }
        // late reverb: the FDN adds at least the shortest line length before its first output
        let late = (p.reflections_delay + p.reverb_delay) * fs - min_len as f32;
        self.late_tap = (late.max(0.0) as usize + 1).clamp(1, pre_cap);

        // Output scaling
        let mean_line_len = self.line_len.iter().map(|&l| l as f32).sum::<f32>() / LINES as f32;
        let gm = if is_efx {
            10f32.powf(-3.0 * mean_line_len / (p.decay_time * fs))
        } else {
            0.0
        };
        let late_gain_base = millibels_to_linear(p.reverb_mb) / (LINES as f32).sqrt();
        let late_gain_efx = late_gain_base * EFX_LATE_TRIM * (1.0 - gm * gm).sqrt();
        self.late_gain = if is_efx { late_gain_efx } else { late_gain_base };

        // tail length for idling: decay to -90 dB plus the longest delays
        self.idle_limit = (p.decay_time * 1.5 * fs) as usize + pre_cap + self.line_len.iter().max().unwrap();
    }

    /// Clears all state (silence).
    pub fn reset(&mut self) {
        self.pre.clear();
        for l in &mut self.lines {
            l.clear();
        }
        for a in &mut self.aps {
            a.clear();
        }
        for f in &mut self.line_lp {
            f.reset();
        }
        for s in &mut self.shelf {
            s.reset();
        }
        self.input_lp.reset();
        self.idle = usize::MAX / 2;
    }

    /// Processes `input` (mono send) and adds the stereo result into `out`.
    pub fn process(&mut self, input: &[f32], out: &mut [[f32; 2]]) {
        let n = input.len().min(out.len());
        // one pass per block: silence and non-finite input; a block with a bad value is processed
        // from a sanitised copy (NaN/inf -> 0), so one bad sample costs that sample only
        let (mut silent, mut finite) = (true, true);
        for &x in &input[..n] {
            silent &= x == 0.0;
            finite &= x.is_finite();
        }
        if !finite {
            let mut clean = [0.0f32; 256];
            let mut done = 0;
            while done < n {
                let m = (n - done).min(clean.len());
                for (c, &x) in clean[..m].iter_mut().zip(&input[done..done + m]) {
                    *c = if x.is_finite() { x } else { 0.0 };
                }
                self.process(&clean[..m], &mut out[done..done + m]);
                done += m;
            }
            return;
        }
        if silent {
            if self.idle > self.idle_limit {
                return;
            }
            self.idle += n;
        } else {
            self.idle = 0;
        }
        // the input low-pass is the one state a bad value could enter: keep it finite per block
        self.input_lp.sanitize();
        for sh in &mut self.shelf {
            sh.sanitize();
        }
        let scale = 1.0 / (LINES as f32).sqrt();
        for i in 0..n {
            let x = self.input_lp.process_mono(input[i] * self.room_gain);
            self.pre.write(x);
            // early reflections
            let (mut l, mut r) = (0.0f32, 0.0f32);
            for &(d, gl, gr) in &self.er_taps {
                let s = self.pre.tap(d);
                l += s * gl;
                r += s * gr;
            }
            // diffusion
            let mut v = self.pre.tap(self.late_tap);
            for k in 0..4 {
                let d = self.ap_len[k];
                let buf = &mut self.aps[k];
                let delayed = buf.tap(d);
                let w = v + self.ap_g * delayed;
                v = delayed - self.ap_g * w;
                buf.write(w);
            }
            // FDN
            let mut y = [0.0f32; LINES];
            for j in 0..LINES {
                let tap = self.line_lp[j].process_mono(self.lines[j].tap(self.line_len[j]));
                y[j] = self.shelf[j].process(tap) * self.line_gain[j];
            }
            let (mut ll, mut lr) = (0.0f32, 0.0f32);
            for j in 0..LINES {
                ll += y[j] * OUT_L[j];
                lr += y[j] * OUT_R[j];
            }
            // Hadamard feedback (fast Walsh-Hadamard transform, normalised)
            let mut h = y;
            let mut len = 1;
            while len < LINES {
                for b in (0..LINES).step_by(2 * len) {
                    for k in b..b + len {
                        let (a, c) = (h[k], h[k + len]);
                        h[k] = a + c;
                        h[k + len] = a - c;
                    }
                }
                len *= 2;
            }
            for j in 0..LINES {
                // guard the feedback state: a non-finite value would circulate forever
                let w = h[j] * scale + v * IN_SIGN[j];
                self.lines[j].write(if w.is_finite() { w } else { 0.0 });
            }
            out[i][0] += l + ll * self.late_gain;
            out[i][1] += r + lr * self.late_gain;
        }
    }
}

/// EAX air absorption: linear HF gain for a distance (m) and a source's absorption factor.
pub fn air_absorption_gain(air_absorption_hf_mb: f32, distance_m: f32, factor: f32) -> f32 {
    db_to_linear(air_absorption_hf_mb * distance_m * factor / 100.0).min(1.0)
}

#[cfg(test)]
mod efx_tests {
    use super::*;

    #[test]
    fn test_from_millibels() {
        let m = MillibelListener {
            environment_size: 1.7,
            diffusion: 1.0,
            room: -1000,
            room_hf: -100,
            room_lf: 0,
            decay_time: 1.5,
            decay_hf_ratio: 0.8,
            decay_lf_ratio: 1.0,
            reflections: -20,
            reflections_delay: 0.01,
            reverb: 1023,
            reverb_delay: 0.02,
            echo_time: 0.1,
            echo_depth: 0.5,
            modulation_time: 0.5,
            modulation_depth: 0.5,
            air_absorption_hf: -5.0,
            hf_reference: 5000.0,
            lf_reference: 250.0,
            room_rolloff_factor: 0.0,
            decay_hf_limit: true,
        };
        let e = EfxReverbParams::from_millibels(&m);

        // room -1000 -> gain 0.31623
        assert!((e.gain - 0.31623).abs() < 1e-4, "gain: {} vs 0.31623", e.gain);

        // reverb 1023 -> 3.2471
        assert!((e.late_reverb_gain - 3.2471).abs() < 1e-3, "late_reverb_gain: {} vs 3.2471", e.late_reverb_gain);

        // air -5 -> 0.99426
        assert!((e.air_absorption_gain_hf - 0.99426).abs() < 1e-4, "air: {} vs 0.99426", e.air_absorption_gain_hf);

        // environment_size 1.7 -> density 0.30706
        assert!((e.density - 0.30706).abs() < 1e-4, "density: {} vs 0.30706", e.density);
    }

    #[test]
    fn test_set_params_restores_old_path() {
        let fs = 48000;
        let mut rev = Reverb::new(fs);

        // Set EFX params
        let efx = EfxReverbParams::default();
        rev.set_efx_params(&efx);

        // Render impulse
        let mut out = [[0.0f32; 2]; 9600];
        let mut inp = [0.0f32; 9600];
        inp[0] = 1.0;
        rev.process(&inp, &mut out);
        let _ = out;
        let mut fresh = Reverb::new(fs);
        let mut out_fresh = [[0.0f32; 2]; 9600];
        fresh.process(&inp, &mut out_fresh);
        let efx_tail = out_fresh;

        // Reset and set old params
        rev.reset();
        rev.set_params(ReverbParams::default());

        // Render impulse again
        let mut out2 = [[0.0f32; 2]; 9600];
        let mut inp2 = [0.0f32; 9600];
        inp2[0] = 1.0;
        rev.process(&inp2, &mut out2);

        // Compare
        for i in 0..9600 {
            for ch in 0..2 {
                assert!(efx_tail[i][ch].to_bits() == out2[i][ch].to_bits(),
                    "Mismatch at sample {}: ch {} efx {} old {}", i, ch, efx_tail[i][ch], out2[i][ch]);
            }
        }
    }

    #[test]
    fn test_efx_params_returns_clamped() {
        let mut rev = Reverb::new(48000);
        let mut efx = EfxReverbParams::default();
        efx.gain = 2.0; // Out of range
        rev.set_efx_params(&efx);

        let returned = rev.efx_params().unwrap();
        assert_eq!(returned.gain, 1.0); // Clamped
    }
}
