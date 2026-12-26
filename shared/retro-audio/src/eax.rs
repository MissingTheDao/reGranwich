//! EAX 2.0 property sets expressed in this crate's terms, for an IKsPropertySet front end.
//!
//! [`Eax2Listener`] holds the DSPROPERTY_EAXLISTENER_* values in EAX units and converts them to
//! [`ReverbParams`]; [`Eax2Buffer`] holds the DSPROPERTY_EAXBUFFER_* values and converts them to
//! per-voice gains and HF gains ([`SourceFx`]). The property IDs, GUIDs, struct layouts and the
//! environment preset table belong to the COM front end (from the interface spec); this module
//! only defines the arithmetic, so the front end can map each property 1:1.
//!
//! Approximations (documented in RETRO_AUDIO.md): EAX's "Environment" index only selects a
//! preset (front end); the AUTO flags and OutsideVolumeHF are not modelled yet.

use crate::format::millibels_to_linear;
use crate::reverb::ReverbParams;

/// EAXLISTENERFLAGS_* bits relevant to environment-size scaling.
pub mod listener_flags {
    pub const DECAYTIMESCALE: u32 = 0x01;
    pub const REFLECTIONSSCALE: u32 = 0x02;
    pub const REFLECTIONSDELAYSCALE: u32 = 0x04;
    pub const REVERBSCALE: u32 = 0x08;
    pub const REVERBDELAYSCALE: u32 = 0x10;
    pub const DECAYHFLIMIT: u32 = 0x20;
    pub const DEFAULT: u32 = DECAYTIMESCALE | REFLECTIONSSCALE | REFLECTIONSDELAYSCALE | REVERBSCALE | REVERBDELAYSCALE | DECAYHFLIMIT;
}

/// EAX 2.0 listener properties, in EAX units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Eax2Listener {
    pub room: i32,
    pub room_hf: i32,
    pub room_rolloff_factor: f32,
    pub decay_time: f32,
    pub decay_hf_ratio: f32,
    pub reflections: i32,
    pub reflections_delay: f32,
    pub reverb: i32,
    pub reverb_delay: f32,
    pub environment: u32,
    pub environment_size: f32,
    pub environment_diffusion: f32,
    pub air_absorption_hf: f32,
    pub flags: u32,
}

impl Default for Eax2Listener {
    fn default() -> Self {
        let r = ReverbParams::default();
        Eax2Listener {
            room: r.room_mb,
            room_hf: r.room_hf_mb,
            room_rolloff_factor: r.room_rolloff_factor,
            decay_time: r.decay_time,
            decay_hf_ratio: r.decay_hf_ratio,
            reflections: r.reflections_mb,
            reflections_delay: r.reflections_delay,
            reverb: r.reverb_mb,
            reverb_delay: r.reverb_delay,
            environment: 0,
            environment_size: r.environment_size,
            environment_diffusion: r.diffusion,
            air_absorption_hf: r.air_absorption_hf_mb,
            flags: listener_flags::DEFAULT,
        }
    }
}

impl Eax2Listener {
    /// Converts to reverb parameters. An out-of-range environment size (EAX range 1..100) is
    /// treated as the nominal 7.5 m (some games never set it and send 0.0), and with no scale
    /// flags set the size only affects the room model, not other values.
    pub fn to_reverb_params(&self) -> ReverbParams {
        let size = if (1.0..=100.0).contains(&self.environment_size) { self.environment_size } else { 7.5 };
        ReverbParams {
            room_mb: self.room,
            room_hf_mb: self.room_hf,
            room_rolloff_factor: self.room_rolloff_factor,
            decay_time: self.decay_time,
            decay_hf_ratio: self.decay_hf_ratio,
            reflections_mb: self.reflections,
            reflections_delay: self.reflections_delay,
            reverb_mb: self.reverb,
            reverb_delay: self.reverb_delay,
            environment_size: size,
            diffusion: self.environment_diffusion,
            density: 1.0,
            air_absorption_hf_mb: self.air_absorption_hf,
            decay_hf_limit: self.flags & listener_flags::DECAYHFLIMIT != 0,
        }
        .clamped()
    }

    /// Changes the environment size, scaling the dependent properties whose flags are set.
    ///
    /// Scaling rules used (a model of a room growing by `ratio`; to be checked against the
    /// interface spec / reference captures before relying on exact values):
    /// * decay time, reflections delay, reverb delay: multiplied by `ratio`;
    /// * reflections level: -2000 * log10(ratio) mB (reflections are further away);
    /// * reverb level: -1000 * log10(ratio) mB (energy spread over a larger volume, half slope).
    ///
    /// Values are clamped to the EAX ranges.
    pub fn set_environment_size(&mut self, new_size: f32) {
        use listener_flags::*;
        let new_size = new_size.clamp(1.0, 100.0);
        let ratio = new_size / self.environment_size.max(1e-3);
        if self.flags & DECAYTIMESCALE != 0 {
            self.decay_time = (self.decay_time * ratio).clamp(0.1, 20.0);
        }
        if self.flags & REFLECTIONSDELAYSCALE != 0 {
            self.reflections_delay = (self.reflections_delay * ratio).clamp(0.0, 0.3);
        }
        if self.flags & REVERBDELAYSCALE != 0 {
            self.reverb_delay = (self.reverb_delay * ratio).clamp(0.0, 0.1);
        }
        if self.flags & REFLECTIONSSCALE != 0 {
            self.reflections = (self.reflections as f32 - 2000.0 * ratio.log10()).round().clamp(-10000.0, 1000.0) as i32;
        }
        if self.flags & REVERBSCALE != 0 {
            self.reverb = (self.reverb as f32 - 1000.0 * ratio.log10()).round().clamp(-10000.0, 2000.0) as i32;
        }
        self.environment_size = new_size;
    }
}

/// EAX 2.0 buffer (source) properties, in EAX units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Eax2Buffer {
    pub direct: i32,
    pub direct_hf: i32,
    pub room: i32,
    pub room_hf: i32,
    pub room_rolloff_factor: f32,
    pub obstruction: i32,
    pub obstruction_lf_ratio: f32,
    pub occlusion: i32,
    pub occlusion_lf_ratio: f32,
    pub occlusion_room_ratio: f32,
    pub outside_volume_hf: i32,
    pub air_absorption_factor: f32,
    pub flags: u32,
}

impl Default for Eax2Buffer {
    fn default() -> Self {
        Eax2Buffer {
            direct: 0,
            direct_hf: 0,
            room: 0,
            room_hf: 0,
            room_rolloff_factor: 0.0,
            obstruction: 0,
            obstruction_lf_ratio: 0.0,
            occlusion: 0,
            occlusion_lf_ratio: 0.25,
            occlusion_room_ratio: 0.5,
            outside_volume_hf: 0,
            air_absorption_factor: 1.0,
            flags: 0x7, // DIRECTHFAUTO | ROOMAUTO | ROOMHFAUTO
        }
    }
}

/// Per-voice gains derived from [`Eax2Buffer`]: multiply the voice volume by `direct_gain`
/// and set `VoiceParams::direct_hf`, `send`, `send_hf`, and the Source3D room rolloff / air
/// absorption factor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceFx {
    pub direct_gain: f32,
    pub direct_hf: f32,
    pub send: f32,
    pub send_hf: f32,
    pub room_rolloff_factor: f32,
    pub air_absorption_factor: f32,
}

impl Eax2Buffer {
    /// Converts to linear gains. Obstruction attenuates the direct path at HF by `obstruction`
    /// and at LF by `obstruction * obstruction_lf_ratio`; occlusion does the same to the
    /// direct path and, scaled by `occlusion_room_ratio`, to the reverb send.
    pub fn to_source_fx(&self) -> SourceFx {
        let obs = self.obstruction.clamp(-10000, 0) as f32;
        let occ = self.occlusion.clamp(-10000, 0) as f32;
        let olf = self.obstruction_lf_ratio.clamp(0.0, 1.0);
        let clf = self.occlusion_lf_ratio.clamp(0.0, 1.0);
        let crr = self.occlusion_room_ratio.clamp(0.0, 10.0);
        let mb = |x: f32| millibels_to_linear(x.round() as i32);
        let direct_lf = self.direct as f32 + obs * olf + occ * clf;
        let direct_hf_rel = self.direct_hf as f32 + obs * (1.0 - olf) + occ * (1.0 - clf);
        let room_lf = self.room as f32 + occ * clf * crr;
        let room_hf_rel = self.room_hf as f32 + occ * (1.0 - clf) * crr;
        SourceFx {
            direct_gain: mb(direct_lf.max(-10000.0)),
            direct_hf: mb(direct_hf_rel.max(-10000.0)).min(1.0),
            send: mb(room_lf.max(-10000.0)),
            send_hf: mb(room_hf_rel.max(-10000.0)).min(1.0),
            room_rolloff_factor: self.room_rolloff_factor.clamp(0.0, 10.0),
            air_absorption_factor: self.air_absorption_factor.clamp(0.0, 10.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listener_defaults_round_trip() {
        assert_eq!(Eax2Listener::default().to_reverb_params(), ReverbParams::default());
    }

    #[test]
    fn invalid_size_is_nominal() {
        let l = Eax2Listener { environment_size: 0.0, flags: 0, ..Default::default() };
        let p = l.to_reverb_params();
        assert_eq!(p.environment_size, 7.5);
        assert!(!p.decay_hf_limit);
    }

    #[test]
    fn size_scaling() {
        let mut l = Eax2Listener::default();
        l.set_environment_size(15.0);
        assert!((l.decay_time - 2.98).abs() < 1e-4);
        assert!((l.reflections_delay - 0.014).abs() < 1e-6);
        assert_eq!(l.reflections, -2602 - 602);
        l.flags = 0;
        l.set_environment_size(30.0);
        assert!((l.decay_time - 2.98).abs() < 1e-4);
        assert_eq!(l.environment_size, 30.0);
    }

    #[test]
    fn buffer_fx() {
        let b = Eax2Buffer { obstruction: -1000, obstruction_lf_ratio: 0.5, ..Default::default() };
        let fx = b.to_source_fx();
        assert!((fx.direct_gain - millibels_to_linear(-500)).abs() < 1e-6);
        assert!((fx.direct_hf - millibels_to_linear(-500)).abs() < 1e-6);
        assert_eq!(fx.send, 1.0);
        let b = Eax2Buffer { occlusion: -2000, occlusion_lf_ratio: 0.25, occlusion_room_ratio: 0.5, ..Default::default() };
        let fx = b.to_source_fx();
        assert!((fx.direct_gain - millibels_to_linear(-500)).abs() < 1e-6);
        assert!((fx.send - millibels_to_linear(-250)).abs() < 1e-6);
        assert!((fx.send_hf - millibels_to_linear(-750)).abs() < 1e-6);
    }
}
