//! First-order low-pass filter specified by its gain at a reference frequency.
//!
//! Used for per-voice HF attenuation (EAX "DirectHF"/"RoomHF", obstruction, occlusion, air
//! absorption) and for the reverb's frequency-dependent decay. Unity gain at DC; the gain at
//! `ref_hz` is exactly the requested value. Design: y = (1 - a) x + a y[-1], with `a` solved
//! from |H(e^jw0)| = g.

/// EAX's high-frequency reference (Hz) for all "HF" parameters.
pub const HF_REFERENCE_HZ: f32 = 5000.0;

/// Pole for a one-pole low-pass with gain `g` (0..=1) at `w0` radians/sample.
pub fn lowpass_pole(g: f32, w0: f32) -> f32 {
    let g = g.clamp(0.0, 1.0) as f64;
    if g >= 0.9999 {
        return 0.0;
    }
    let g2 = (g * g).max(1e-8);
    let c = (w0 as f64).cos();
    let b = (1.0 - g2 * c) / (1.0 - g2);
    (b - (b * b - 1.0).max(0.0).sqrt()) as f32
}

/// Stereo one-pole low-pass state.
#[derive(Clone, Copy, Debug, Default)]
pub struct OnePole {
    a: f32,
    z: [f32; 2],
}

impl OnePole {
    /// Sets the gain at [`HF_REFERENCE_HZ`] for `sample_rate`.
    pub fn set_hf_gain(&mut self, g: f32, sample_rate: f32) {
        let w0 = 2.0 * std::f32::consts::PI * (HF_REFERENCE_HZ / sample_rate).min(0.49);
        self.a = lowpass_pole(g, w0);
    }
    pub fn set_pole(&mut self, a: f32) {
        self.a = a;
    }
    pub fn is_bypass(&self) -> bool {
        self.a == 0.0
    }
    pub fn reset(&mut self) {
        self.z = [0.0; 2];
    }
    /// Clears the state if it is not finite (called once per block, not per sample).
    #[inline]
    pub fn sanitize(&mut self) {
        if !(self.z[0].is_finite() && self.z[1].is_finite()) {
            self.z = [0.0; 2];
        }
    }
    #[inline]
    pub fn process(&mut self, x: [f32; 2]) -> [f32; 2] {
        let b = 1.0 - self.a;
        self.z[0] = b * x[0] + self.a * self.z[0];
        self.z[1] = b * x[1] + self.a * self.z[1];
        self.z
    }
    #[inline]
    pub fn process_mono(&mut self, x: f32) -> f32 {
        self.z[0] = (1.0 - self.a) * x + self.a * self.z[0];
        self.z[0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(g: f32, fs: f32, f: f32) -> f32 {
        let mut lp = OnePole::default();
        lp.set_hf_gain(g, fs);
        let w = 2.0 * std::f32::consts::PI * f / fs;
        let mut peak = 0.0f32;
        for n in 0..20000 {
            let y = lp.process_mono((w * n as f32).sin());
            if n > 10000 {
                peak = peak.max(y.abs());
            }
        }
        peak
    }

    #[test]
    fn gain_at_reference() {
        for &g in &[0.9f32, 0.5, 0.1] {
            let m = measure(g, 48000.0, 5000.0);
            assert!((m - g).abs() < 0.01, "{g}: {m}");
        }
        assert!((measure(0.5, 48000.0, 20.0) - 1.0).abs() < 0.01);
        assert!((measure(1.0, 48000.0, 5000.0) - 1.0).abs() < 1e-3);
    }
}

/// Second-order high shelf (RBJ cookbook, slope 1), mono, transposed direct form II.
///
/// Gain 1 at DC and `v` (linear) towards Nyquist; the dB midpoint of the transition is at
/// `w_mid` rad/sample, where the gain is `sqrt(v)`. The default is an exact pass-through.
#[derive(Clone, Copy, Debug)]
pub struct HighShelf {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Default for HighShelf {
    fn default() -> Self {
        HighShelf { b: [1.0, 0.0, 0.0], a: [0.0, 0.0], z: [0.0; 2] }
    }
}

impl HighShelf {
    /// Sets the plateau gain `v` (clamped to 1e-6..1e3) and the midpoint `w_mid` (rad/sample).
    pub fn set(&mut self, v: f32, w_mid: f32) {
        let v = v.clamp(1e-6, 1e3) as f64;
        if (v - 1.0).abs() < 1e-7 {
            self.b = [1.0, 0.0, 0.0];
            self.a = [0.0, 0.0];
            return;
        }
        let w = (w_mid as f64).clamp(1e-4, 3.1);
        let amp = v.sqrt();
        let (c, sq) = (w.cos(), amp.sqrt());
        let alpha = w.sin() / 2.0 * std::f64::consts::SQRT_2;
        let a0 = (amp + 1.0) - (amp - 1.0) * c + 2.0 * sq * alpha;
        let b0 = amp * ((amp + 1.0) + (amp - 1.0) * c + 2.0 * sq * alpha);
        let b1 = -2.0 * amp * ((amp - 1.0) + (amp + 1.0) * c);
        let b2 = amp * ((amp + 1.0) + (amp - 1.0) * c - 2.0 * sq * alpha);
        let a1 = 2.0 * ((amp - 1.0) - (amp + 1.0) * c);
        let a2 = (amp + 1.0) - (amp - 1.0) * c - 2.0 * sq * alpha;
        self.b = [(b0 / a0) as f32, (b1 / a0) as f32, (b2 / a0) as f32];
        self.a = [(a1 / a0) as f32, (a2 / a0) as f32];
    }

    /// Magnitude response at `w` rad/sample.
    pub fn gain_at(&self, w: f32) -> f32 {
        let w = w as f64;
        let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let [b0, b1, b2] = self.b.map(|x| x as f64);
        let [a1, a2] = self.a.map(|x| x as f64);
        let num = (b0 + b1 * c1 + b2 * c2).powi(2) + (b1 * s1 + b2 * s2).powi(2);
        let den = (1.0 + a1 * c1 + a2 * c2).powi(2) + (a1 * s1 + a2 * s2).powi(2);
        (num / den).sqrt() as f32
    }

    pub fn reset(&mut self) {
        self.z = [0.0; 2];
    }

    /// Clears the state if it is not finite (called once per block, not per sample).
    #[inline]
    pub fn sanitize(&mut self) {
        if !(self.z[0].is_finite() && self.z[1].is_finite()) {
            self.z = [0.0; 2];
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

#[cfg(test)]
mod shelf_tests {
    use super::*;

    /// Steady-state sine gain (RMS over the last 4800 of 24000 samples).
    fn measured(f: &HighShelf, hz: f32) -> f32 {
        let mut f = *f;
        let w = 2.0 * std::f32::consts::PI * hz / 48000.0;
        let (mut yy, mut xx) = (0.0f64, 0.0f64);
        for n in 0..24000 {
            let x = (w * n as f32).sin();
            let y = f.process(x);
            if n >= 19200 {
                yy += (y as f64).powi(2);
                xx += (x as f64).powi(2);
            }
        }
        (yy / xx).sqrt() as f32
    }

    #[test]
    fn magnitude_around_the_reference() {
        let w = |hz: f32| 2.0 * std::f32::consts::PI * hz / 48000.0;
        for &v in &[0.25f32, 0.5, 2.0] {
            let mut f = HighShelf::default();
            f.set(v, w(3000.0));
            let db = |g: f32| 20.0 * g.log10();
            // exactly sqrt(v) at the reference
            assert!((f.gain_at(w(3000.0)) - v.sqrt()).abs() < 1e-4, "v {v}");
            // measured sine gain matches the analytic response at 0.5x, 1x, 2x, 4x
            for &hz in &[1500.0f32, 3000.0, 6000.0, 12000.0] {
                let (m, a) = (measured(&f, hz), f.gain_at(w(hz)));
                assert!((db(m) - db(a)).abs() < 0.05, "v {v} at {hz} Hz: measured {m}, analytic {a}");
            }
            // second-order steepness: within 0.5x..2x most of the transition happens, and the
            // response is nearly symmetric in dB around the midpoint
            let (lo, hi) = (db(f.gain_at(w(1500.0))), db(f.gain_at(w(6000.0))));
            assert!((lo + hi - db(v)).abs() < 0.6, "v {v}: {lo} + {hi} vs {}", db(v));
            assert!((hi - lo).abs() > 0.6 * db(v).abs(), "v {v}: transition too gentle");
            // plateau: 4x is within 15 % (in dB) of the full shelf, DC is 1
            assert!((db(f.gain_at(w(12000.0))) - db(v)).abs() < 0.15 * db(v).abs(), "v {v} at 4x");
            assert!((f.gain_at(w(20.0)) - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn default_is_exact_pass_through() {
        let mut f = HighShelf::default();
        f.set(1.0, 0.5);
        for &x in &[0.5f32, -0.25, 1e-20, 3.0] {
            assert_eq!(f.process(x).to_bits(), x.to_bits());
        }
    }
}
