//! DirectSound mixer core.
//!
//! The game thread sends [`Event`]s once per step; the audio thread applies them to a [`Mirror`] and pulls samples with
//! [`Mirror::mix`]. The mirror owns copies of every buffer, so a stalled game thread does not silence a looping ring.
//!
//! **Clock.** Each voice event carries the sound law's buffer state ([`a2m_clocklaw::sound::Buffer`]): the mirror
//! computes the cursor the game sees for any time itself (`Buffer::pos_at`). The audio thread passes the time the block
//! will be heard; it never calls the port's clock. The device's own clock drifts from it: per voice the mirror compares
//! the position it plays with the law cursor and trims the resampling step by at most [`MAX_TRIM`]; beyond
//! [`RESYNC_US`] it jumps to the law cursor and counts a resync.
use a2m_clocklaw::sound::Buffer;
use retro_audio::resample::{KernelBank, Quality, Resampler, LOOKAHEAD_FRAMES};
use std::collections::HashMap;

/// The largest output sample: i16::MAX as a fraction of 32768, as DirectSound's 16-bit mix saturates.
pub const FULL_SCALE: f32 = 32767.0 / 32768.0;
/// Largest step trim against the device clock's drift (+-0.5 %).
pub const MAX_TRIM: f64 = 0.005;
/// A drift above this jumps to the law cursor (a resync).
pub const RESYNC_US: u64 = 40_000;
/// The drift is corrected over this time (the trim is drift / this, clamped to MAX_TRIM).
const CORRECT_US: f64 = 500_000.0;

/// What a port's DirectSound host sends (game thread -> audio thread).
#[derive(Clone, Debug)]
pub enum Event {
    /// A buffer's whole contents (`id`: the port's key of the data; duplicates share it).
    Store { id: u32, data: Vec<u8> },
    /// Bytes written between Lock and Unlock.
    Write { id: u32, offset: u32, data: Vec<u8> },
    /// A voice's state whenever it changed: its data, format, the law's buffer state, volume (hundredths of dB,
    /// -10000..0) and pan (-10000..10000), DirectSound units.
    Voice { voice: u32, data_id: u32, channels: u16, bits: u16, law: Buffer, volume: i32, pan: i32 },
    Release { voice: u32 },
    Free { id: u32 },
}

/// Per pull: resyncs and the largest drift seen (law cursor vs played position).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MixStats { pub resyncs: u32, pub max_drift_us: u64 }

struct Voice {
    data_id: u32,
    channels: u16,
    bits: u16,
    law: Buffer,
    gain: [f32; 2],
    res: Resampler,
    /// next frame to pull into the resampler (frame index in the buffer, may exceed the length for a one-shot's end)
    pull: u64,
    primed: bool,
}

/// DirectSound gains: volume in hundredths of a dB, -10000 (DSBVOLUME_MIN) = silence; pan attenuates the other side only.
pub fn gains(volume: i32, pan: i32) -> [f32; 2] {
    let db = |mb: i32| if mb <= -10_000 { 0.0 } else { 10f32.powf(mb.min(0) as f32 / 2000.0) };
    let v = db(volume);
    let pan = pan.clamp(-10_000, 10_000);
    [v * if pan > 0 { db(-pan) } else { 1.0 }, v * if pan < 0 { db(pan) } else { 1.0 }]
}

/// The audio thread's copy of every buffer and voice.
pub struct Mirror {
    rate: u32,
    bank: KernelBank,
    stores: HashMap<u32, Vec<u8>>,
    voices: HashMap<u32, Voice>,
}

impl Mirror {
    /// A mirror mixing at the device rate `rate` (Hz).
    pub fn new(rate: u32) -> Mirror { Mirror { rate: rate.max(1), bank: KernelBank::new(), stores: HashMap::new(), voices: HashMap::new() } }

    pub fn apply(&mut self, e: Event) {
        match e {
            Event::Store { id, data } => { self.stores.insert(id, data); }
            Event::Write { id, offset, data } => {
                let s = self.stores.entry(id).or_default();
                let end = offset as usize + data.len();
                if s.len() < end { s.resize(end, 0); }
                s[offset as usize..end].copy_from_slice(&data);
            }
            Event::Voice { voice, data_id, channels, bits, law, volume, pan } => {
                let v = self.voices.entry(voice).or_insert_with(|| Voice {
                    data_id, channels, bits, law, gain: [1.0; 2], res: Resampler::default(), pull: 0, primed: false });
                // other data or another format re-primes; a position jump (SetCurrentPosition) shows as drift and resyncs
                // in mix, a play from a stopped state re-primes there; volume / pan / frequency keep the stream continuous
                if v.data_id != data_id || v.channels != channels || v.bits != bits { v.primed = false; }
                v.data_id = data_id; v.channels = channels; v.bits = bits; v.law = law; v.gain = gains(volume, pan);
            }
            Event::Release { voice } => { self.voices.remove(&voice); }
            Event::Free { id } => { self.stores.remove(&id); }
        }
    }

    /// Mixes into `out` (interleaved stereo f32, zeroed here first) the block heard from `now_us` on.
    pub fn mix(&mut self, now_us: u64, out: &mut [f32]) -> MixStats {
        out.iter_mut().for_each(|x| *x = 0.0);
        let frames = out.len() / 2;
        let rate = self.rate as f64;
        let mut st = MixStats::default();
        for v in self.voices.values_mut() {
            let (law_pos, playing) = v.law.pos_at(now_us);
            // a silent voice (-10000 on both sides) adds nothing: skipped; audible again, it starts at the law's position
            if !playing || v.law.freq == 0 || v.gain == [0.0; 2] { v.primed = false; continue; }
            let Some(data) = self.stores.get(&v.data_id) else { continue };
            let align = v.law.align.max(1) as u64;
            let len_frames = (v.law.len as u64 / align).max(1);
            let law_frame = law_pos as u64 / align;
            let looping = v.law.looping;
            // the played position: frames pulled minus the resampler's lookahead, plus its fraction
            let played = |v: &Voice| v.pull as f64 - LOOKAHEAD_FRAMES as f64 + v.res.frac();
            let us_per_frame = 1e6 / v.law.freq as f64;
            let resync_frames = RESYNC_US as f64 / us_per_frame;
            let mut drift = 0.0;
            if v.primed {
                let mut d = law_frame as f64 - played(v);
                if looping { let l = len_frames as f64; d = (d + l / 2.0).rem_euclid(l) - l / 2.0; }
                drift = d;
                st.max_drift_us = st.max_drift_us.max((d.abs() * us_per_frame) as u64);
                if d.abs() > resync_frames { v.primed = false; st.resyncs += 1; }
            }
            let (ch, bits) = (v.channels, v.bits);
            let frame = |data: &[u8], i: u64| -> [f32; 2] {
                if !looping && i >= len_frames { return [0.0; 2]; }
                let i = (i % len_frames) as usize * align as usize;
                let s = |k: usize| -> f32 {
                    if bits == 8 { data.get(i + k).map_or(0.0, |&b| (b as f32 - 128.0) / 128.0) }
                    else { data.get(i + 2 * k..i + 2 * k + 2).map_or(0.0, |b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0) }
                };
                if ch >= 2 { [s(0), s(1)] } else { let m = s(0); [m, m] }
            };
            if !v.primed {
                v.res.reset();
                v.pull = law_frame;
                let (res, pull) = (&mut v.res, &mut v.pull);
                res.prime(|| { let f = frame(data, *pull); *pull += 1; f });
                v.primed = true;
                drift = 0.0;
            }
            let trim = (drift * us_per_frame / CORRECT_US).clamp(-MAX_TRIM, MAX_TRIM);
            let step = v.law.freq as f64 / rate * (1.0 + trim);
            for k in 0..frames {
                let s = v.res.sample(&self.bank, step, Quality::Sinc);
                out[2 * k] += s[0] * v.gain[0];
                out[2 * k + 1] += s[1] * v.gain[1];
                let (res, pull) = (&mut v.res, &mut v.pull);
                res.advance(step, || { let f = frame(data, *pull); *pull += 1; f });
            }
            if looping && v.pull > len_frames * 4 { v.pull -= len_frames * 2; }   // keep the counter small (same phase)
        }
        // DirectSound's mixer saturates its sum to the 16-bit output (a live peak of 1.0375 reached the
        // sound server, which hard-clipped it): the same range here, [-1, 32767/32768], whatever the device format is
        for x in out.iter_mut() { *x = x.clamp(-1.0, FULL_SCALE); }
        st
    }
}

#[cfg(test)]
mod tests;
