//! Variable-ratio resampler: windowed-sinc (Kaiser) polyphase interpolation.
//!
//! Each voice owns a [`Resampler`] holding the last [`TAPS`] source frames. The kernel is
//! tabulated at [`PHASES`] fractional positions and linearly interpolated between neighbouring
//! phases. For downsampling (step > 1, e.g. pitch-up) the cutoff is lowered to the output
//! Nyquist using one of several precomputed bandwidth tables, so pitch changes don't alias.
//! Tables are built once ([`KernelBank::new`]) and shared read-only with the audio thread.
//! Written for this crate from textbook windowed-sinc design.

/// Kernel length in source frames.
pub const TAPS: usize = 32;
const HALF: usize = TAPS / 2;
/// Tabulated fractional positions.
pub const PHASES: usize = 256;
/// Kaiser window shape (about 75 dB stopband for this length).
const KAISER_BETA: f64 = 7.5;
/// Passband edge relative to the (output-limited) Nyquist frequency.
const ROLLOFF: f64 = 0.92;
/// Largest step (source frames per output frame) each bandwidth table is designed for.
const BAND_STEPS: [f64; 9] = [1.0, 1.25, 1.5, 2.0, 2.5, 3.0, 4.0, 6.0, 8.0];
/// Largest supported step; faster playback is clamped.
pub const MAX_STEP: f64 = 8.0;

/// Interpolation quality of a voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Quality {
    /// Linear interpolation (cheap; for voices where quality doesn't matter).
    Linear,
    /// 32-tap windowed sinc.
    #[default]
    Sinc,
}

/// Precomputed kernels for all bandwidths.
pub struct KernelBank {
    /// One table per entry of BAND_STEPS: (PHASES + 1) rows of TAPS coefficients.
    tables: Vec<Box<[f32]>>,
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let q = x * x / 4.0;
    for k in 1..50 {
        term *= q / (k * k) as f64;
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

impl KernelBank {
    pub fn new() -> Self {
        let i0b = bessel_i0(KAISER_BETA);
        let tables = BAND_STEPS
            .iter()
            .map(|&step| {
                let fc = 0.5 * ROLLOFF / step.max(1.0); // cycles per source sample
                let mut t = vec![0.0f32; (PHASES + 1) * TAPS];
                for p in 0..=PHASES {
                    let f = p as f64 / PHASES as f64;
                    let mut row = [0.0f64; TAPS];
                    let mut sum = 0.0;
                    for (j, r) in row.iter_mut().enumerate() {
                        // tap j holds source frame n + k, k = j - (HALF - 1); distance to the
                        // output point n + f is k - f.
                        let x = j as f64 - (HALF as f64 - 1.0) - f;
                        let u = x / HALF as f64;
                        let w = if u.abs() >= 1.0 { 0.0 } else { bessel_i0(KAISER_BETA * (1.0 - u * u).sqrt()) / i0b };
                        let a = 2.0 * fc * x;
                        let sinc = if a.abs() < 1e-12 { 1.0 } else { (std::f64::consts::PI * a).sin() / (std::f64::consts::PI * a) };
                        *r = 2.0 * fc * sinc * w;
                        sum += *r;
                    }
                    for j in 0..TAPS {
                        t[p * TAPS + j] = (row[j] / sum) as f32; // unity DC gain at every phase
                    }
                }
                t.into_boxed_slice()
            })
            .collect();
        KernelBank { tables }
    }

    #[inline]
    fn table_for(&self, step: f64) -> &[f32] {
        let i = BAND_STEPS.iter().position(|&s| step <= s + 1e-9).unwrap_or(BAND_STEPS.len() - 1);
        &self.tables[i]
    }
}

impl Default for KernelBank {
    fn default() -> Self {
        Self::new()
    }
}

/// Per-voice resampler state (no heap memory).
#[derive(Clone)]
pub struct Resampler {
    hist: [[f32; 2]; 2 * TAPS],
    w: usize,
    frac: f64,
}

impl Default for Resampler {
    fn default() -> Self {
        Resampler { hist: [[0.0; 2]; 2 * TAPS], w: 0, frac: 0.0 }
    }
}

impl Resampler {
    /// Clears history; the next [`Resampler::prime`] starts a new sound at position 0.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    #[inline]
    fn push(&mut self, fr: [f32; 2]) {
        self.hist[self.w] = fr;
        self.hist[self.w + TAPS] = fr;
        self.w = (self.w + 1) % TAPS;
    }

    /// Loads the first HALF + 1 frames after a reset (the window then ends at frame HALF).
    pub fn prime(&mut self, mut next: impl FnMut() -> [f32; 2]) {
        for _ in 0..=HALF {
            let f = next();
            self.push(f);
        }
    }

    /// Fractional position between the current frame and the next.
    pub fn frac(&self) -> f64 {
        self.frac
    }

    /// Computes the output frame at the current position.
    #[inline]
    pub fn sample(&self, bank: &KernelBank, step: f64, quality: Quality) -> [f32; 2] {
        let win = &self.hist[self.w..self.w + TAPS];
        // The unfiltered shortcut only at exactly 1:1 (pure pass-through, every sample raw). At other
        // ratios phase 0 must go through the same low-pass kernel as all other phases, or raw and
        // filtered samples alternate at rational ratios (2:1, 3:1 ...) and create images.
        if quality == Quality::Linear || (self.frac == 0.0 && step == 1.0) {
            let a = win[HALF - 1];
            let b = win[HALF];
            let t = self.frac as f32;
            return [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
        }
        let table = bank.table_for(step);
        let pos = self.frac * PHASES as f64;
        let p = (pos as usize).min(PHASES - 1);
        let t = (pos - p as f64) as f32;
        let r0 = &table[p * TAPS..(p + 1) * TAPS];
        let r1 = &table[(p + 1) * TAPS..(p + 2) * TAPS];
        let (mut l, mut r) = (0.0f32, 0.0f32);
        for j in 0..TAPS {
            let c = r0[j] + t * (r1[j] - r0[j]);
            l += c * win[j][0];
            r += c * win[j][1];
        }
        [l, r]
    }

    /// Moves the position forward by `step` source frames, pulling new frames from `next`.
    /// Returns the number of frames pulled.
    #[inline]
    pub fn advance(&mut self, step: f64, mut next: impl FnMut() -> [f32; 2]) -> usize {
        self.frac += step;
        let mut n = 0;
        while self.frac >= 1.0 {
            self.frac -= 1.0;
            let f = next();
            self.push(f);
            n += 1;
        }
        n
    }
}

/// Source frames that are still inside the kernel window after the last real frame was
/// pulled: the voice keeps rendering this many frames of tail before it stops.
pub const TAIL_FRAMES: usize = HALF;

/// Source frames a voice has already read beyond its reported play position (the kernel's
/// look-ahead). A DirectSound front end reports `play + LOOKAHEAD_FRAMES` as the write cursor.
pub const LOOKAHEAD_FRAMES: usize = HALF + 1;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_at_unit_step() {
        let bank = KernelBank::new();
        let src: Vec<f32> = (0..100).map(|i| (i as f32 * 0.37).sin()).collect();
        let mut it = src.iter().copied().chain(std::iter::repeat(0.0));
        let mut r = Resampler::default();
        r.prime(|| { let s = it.next().unwrap(); [s, s] });
        for (i, &want) in src.iter().enumerate().take(60) {
            let got = r.sample(&bank, 1.0, Quality::Sinc);
            assert!((got[0] - want).abs() < 1e-6, "frame {i}");
            r.advance(1.0, || { let s = it.next().unwrap(); [s, s] });
        }
    }

    #[test]
    fn half_sample_interpolation_is_accurate() {
        // A low-frequency sine sampled at half-sample offsets must match the analytic value.
        let bank = KernelBank::new();
        let w = 0.05f64;
        let mut k = 0usize;
        let mut next = || { let s = (w * k as f64).sin() as f32; k += 1; [s, -s] };
        let mut r = Resampler::default();
        r.prime(&mut next);
        let mut pos = 0.0f64;
        for i in 0..400 {
            let y = r.sample(&bank, 0.5, Quality::Sinc);
            if i > 40 {
                let want = (w * pos).sin() as f32;
                assert!((y[0] - want).abs() < 2e-4, "{i}: {} vs {want}", y[0]);
                assert!((y[1] + want).abs() < 2e-4);
            }
            r.advance(0.5, &mut next);
            pos += 0.5;
        }
    }
}
