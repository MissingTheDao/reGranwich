//! Stereo pan laws. A pan position runs from -1 (full left) through 0 (centre) to +1 (full right).

use crate::format::db_to_linear;

/// How a pan position maps to left/right gains.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum PanLaw {
    /// sin/cos law: constant total power, -3 dB per channel at centre.
    #[default]
    ConstantPower,
    /// Linear crossfade: L + R = 1, -6 dB per channel at centre.
    Linear,
    /// Geometric mean of the two above: -4.5 dB at centre.
    Compromise,
    /// DirectSound `SetPan`: the channel away from the pan side is attenuated by
    /// `|pan| * 100 dB` (pan +-1 = DSBPAN_RIGHT/LEFT = -100 dB); the near channel and both
    /// channels at centre stay at 0 dB. Use [`ds_pan_from_millibels`] to convert a DS pan value.
    DirectSound,
    /// Balance for stereo sources: the far channel fades linearly to 0, near channel unity.
    Balance,
}

/// Pan position for a DirectSound pan value in millibels (-10000 .. 10000).
pub fn ds_pan_from_millibels(mb: i32) -> f32 {
    mb.clamp(-10000, 10000) as f32 / 10000.0
}

impl PanLaw {
    /// Left and right gains for `pan` in [-1, 1].
    pub fn gains(self, pan: f32) -> (f32, f32) {
        let p = pan.clamp(-1.0, 1.0);
        match self {
            PanLaw::ConstantPower => {
                let a = (p + 1.0) * std::f32::consts::FRAC_PI_4;
                (a.cos(), a.sin())
            }
            PanLaw::Linear => ((1.0 - p) * 0.5, (1.0 + p) * 0.5),
            PanLaw::Compromise => {
                let a = (p + 1.0) * std::f32::consts::FRAC_PI_4;
                (((1.0 - p) * 0.5 * a.cos()).sqrt(), ((1.0 + p) * 0.5 * a.sin()).sqrt())
            }
            PanLaw::DirectSound => {
                let att = |x: f32| if x >= 1.0 { 0.0 } else { db_to_linear(-100.0 * x) };
                if p >= 0.0 { (att(p), 1.0) } else { (1.0, att(-p)) }
            }
            PanLaw::Balance => {
                if p >= 0.0 { (1.0 - p, 1.0) } else { (1.0, 1.0 + p) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centre_levels() {
        let db = |g: f32| 20.0 * g.log10();
        let (l, r) = PanLaw::ConstantPower.gains(0.0);
        assert!((db(l) + 3.01).abs() < 0.01 && (l - r).abs() < 1e-6);
        assert!((db(PanLaw::Linear.gains(0.0).0) + 6.02).abs() < 0.01);
        assert!((db(PanLaw::Compromise.gains(0.0).0) + 4.52).abs() < 0.02);
        assert_eq!(PanLaw::DirectSound.gains(0.0), (1.0, 1.0));
        assert_eq!(PanLaw::ConstantPower.gains(1.0).1, 1.0);
        assert!(PanLaw::ConstantPower.gains(1.0).0 < 1e-6);
        for i in -10..=10 {
            let (l, r) = PanLaw::ConstantPower.gains(i as f32 / 10.0);
            assert!((l * l + r * r - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn directsound_pan() {
        // DS pan -1000 mB: right channel at -10 dB, left full.
        let (l, r) = PanLaw::DirectSound.gains(ds_pan_from_millibels(-1000));
        assert_eq!(l, 1.0);
        assert!((r - 0.316_23).abs() < 1e-4);
        assert_eq!(PanLaw::DirectSound.gains(1.0), (0.0, 1.0));
    }
}
