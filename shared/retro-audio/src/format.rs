//! PCM sample formats, conversion to the mixer's internal f32, and level helpers (dB, millibels).

/// Encoding of PCM input data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SampleFormat {
    /// Signed 8-bit.
    S8,
    /// Unsigned 8-bit (offset 128, as in WAV / DirectSound 8-bit buffers).
    U8,
    S16Le,
    S16Be,
    /// IEEE float, little-endian.
    F32Le,
    /// IEEE float, big-endian.
    F32Be,
}

impl SampleFormat {
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            SampleFormat::S8 | SampleFormat::U8 => 1,
            SampleFormat::S16Le | SampleFormat::S16Be => 2,
            SampleFormat::F32Le | SampleFormat::F32Be => 4,
        }
    }

    /// Decodes one sample starting at `b` (must hold `bytes_per_sample` bytes) to [-1, 1).
    #[inline]
    pub fn decode(self, b: &[u8]) -> f32 {
        match self {
            SampleFormat::S8 => b[0] as i8 as f32 / 128.0,
            SampleFormat::U8 => (b[0] as i32 - 128) as f32 / 128.0,
            SampleFormat::S16Le => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
            SampleFormat::S16Be => i16::from_be_bytes([b[0], b[1]]) as f32 / 32768.0,
            SampleFormat::F32Le => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            SampleFormat::F32Be => f32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        }
    }

    /// Converts interleaved raw bytes to f32 (`out.len()` samples; extra input ignored).
    pub fn decode_slice(self, bytes: &[u8], out: &mut [f32]) -> usize {
        let bps = self.bytes_per_sample();
        let n = (bytes.len() / bps).min(out.len());
        for (i, o) in out[..n].iter_mut().enumerate() {
            *o = self.decode(&bytes[i * bps..]);
        }
        n
    }
}

/// Converts i16 PCM to f32.
#[inline]
pub fn i16_to_f32(s: i16) -> f32 {
    s as f32 / 32768.0
}

/// Converts f32 to i16 with clamping and rounding.
#[inline]
pub fn f32_to_i16(s: f32) -> i16 {
    (s * 32768.0).round().clamp(-32768.0, 32767.0) as i16
}

/// Linear amplitude from decibels.
#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Decibels from linear amplitude (`-inf` for 0).
#[inline]
pub fn linear_to_db(g: f32) -> f32 {
    20.0 * g.log10()
}

/// Linear amplitude from millibels (hundredths of a dB, the DirectSound / EAX unit).
/// -10000 mB and below is treated as silence, as DirectSound does (DSBVOLUME_MIN).
#[inline]
pub fn millibels_to_linear(mb: i32) -> f32 {
    if mb <= -10000 { 0.0 } else { db_to_linear(mb as f32 / 100.0) }
}

/// Millibels from linear amplitude, clamped to [-10000, 0+].
#[inline]
pub fn linear_to_millibels(g: f32) -> i32 {
    if g <= 1e-5 { -10000 } else { (2000.0 * g.log10()).round().max(-10000.0) as i32 }
}

/// A gain given either way; stored linear.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Volume(pub f32);

impl Volume {
    pub const UNITY: Volume = Volume(1.0);
    pub const SILENT: Volume = Volume(0.0);
    pub fn linear(g: f32) -> Self {
        Volume(g.max(0.0))
    }
    pub fn db(db: f32) -> Self {
        Volume(db_to_linear(db))
    }
    pub fn millibels(mb: i32) -> Self {
        Volume(millibels_to_linear(mb))
    }
    pub fn as_linear(self) -> f32 {
        self.0
    }
    pub fn as_db(self) -> f32 {
        linear_to_db(self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(SampleFormat::S8.decode(&[0x80]), -1.0);
        assert_eq!(SampleFormat::U8.decode(&[0x80]), 0.0);
        assert_eq!(SampleFormat::U8.decode(&[0]), -1.0);
        assert_eq!(SampleFormat::S16Le.decode(&[0x00, 0x40]), 0.5);
        assert_eq!(SampleFormat::S16Be.decode(&[0x40, 0x00]), 0.5);
        assert_eq!(SampleFormat::F32Le.decode(&0.25f32.to_le_bytes()), 0.25);
        assert_eq!(SampleFormat::F32Be.decode(&(-0.25f32).to_be_bytes()), -0.25);
        let mut out = [0.0; 2];
        assert_eq!(SampleFormat::S16Le.decode_slice(&[0, 0x80, 0xff, 0x7f, 1], &mut out), 2);
        assert_eq!(out[0], -1.0);
        assert_eq!(f32_to_i16(2.0), 32767);
        assert_eq!(f32_to_i16(-0.5), -16384);
    }

    #[test]
    fn levels() {
        assert!((db_to_linear(-6.0206) - 0.5).abs() < 1e-4);
        assert!((linear_to_db(0.1) + 20.0).abs() < 1e-4);
        assert_eq!(millibels_to_linear(-10000), 0.0);
        assert!((millibels_to_linear(-600) - 0.501).abs() < 1e-3);
        assert_eq!(linear_to_millibels(1.0), 0);
        assert_eq!(linear_to_millibels(0.0), -10000);
        assert!((Volume::db(-20.0).as_linear() - 0.1).abs() < 1e-6);
    }
}
