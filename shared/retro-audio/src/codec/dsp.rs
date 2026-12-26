//! Nintendo GameCube/Wii DSP-ADPCM.
//!
//! 8-byte frames: one header byte (predictor index in the high nibble, scale exponent in the low
//! nibble) and 14 4-bit samples, high nibble first. Prediction uses one of 8 coefficient pairs
//! (signed 5.11 fixed point) from the sound's header:
//! `s = clamp16((((n << scale) << 11) + c1 * h1 + c2 * h2 + 1024) >> 11)`.
//! The standard 0x60-byte big-endian header ([`DspHeader`]) precedes the data in .dsp files.

use super::{BlockDecoder, BlockResult, clamp16};
use crate::engine::AudioError;

pub const FRAME_BYTES: usize = 8;
pub const SAMPLES_PER_FRAME: usize = 14;
pub const HEADER_BYTES: usize = 0x60;

/// Channel state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DspChannel {
    pub coefs: [[i16; 2]; 8],
    pub hist1: i16,
    pub hist2: i16,
}

/// The standard DSP-ADPCM header (all fields big-endian).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DspHeader {
    pub num_samples: u32,
    pub num_nibbles: u32,
    pub sample_rate: u32,
    pub loop_flag: u16,
    pub format: u16,
    /// Loop start/end as nibble addresses (frame headers count as 2 nibbles).
    pub loop_start_nibble: u32,
    pub loop_end_nibble: u32,
    pub initial_nibble: u32,
    pub coefs: [[i16; 2]; 8],
    pub gain: u16,
    pub initial_ps: u16,
    pub hist1: i16,
    pub hist2: i16,
    pub loop_ps: u16,
    pub loop_hist1: i16,
    pub loop_hist2: i16,
}

/// Sample index for a nibble address.
pub fn nibble_to_sample(nibble: u32) -> u32 {
    let frame = nibble / 16;
    let rem = nibble % 16;
    frame * 14 + rem.saturating_sub(2)
}

/// Nibble address for a sample index.
pub fn sample_to_nibble(sample: u32) -> u32 {
    sample / 14 * 16 + sample % 14 + 2
}

impl DspHeader {
    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < HEADER_BYTES {
            return None;
        }
        let u32_ = |o: usize| u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let u16_ = |o: usize| u16::from_be_bytes([b[o], b[o + 1]]);
        let i16_ = |o: usize| u16_(o) as i16;
        let mut coefs = [[0i16; 2]; 8];
        for (i, c) in coefs.iter_mut().enumerate() {
            *c = [i16_(0x1C + i * 4), i16_(0x1E + i * 4)];
        }
        Some(DspHeader {
            num_samples: u32_(0x00),
            num_nibbles: u32_(0x04),
            sample_rate: u32_(0x08),
            loop_flag: u16_(0x0C),
            format: u16_(0x0E),
            loop_start_nibble: u32_(0x10),
            loop_end_nibble: u32_(0x14),
            initial_nibble: u32_(0x18),
            coefs,
            gain: u16_(0x3C),
            initial_ps: u16_(0x3E),
            hist1: i16_(0x40),
            hist2: i16_(0x42),
            loop_ps: u16_(0x44),
            loop_hist1: i16_(0x46),
            loop_hist2: i16_(0x48),
        })
    }

    pub fn write(&self) -> [u8; HEADER_BYTES] {
        let mut b = [0u8; HEADER_BYTES];
        let mut put = |o: usize, v: &[u8]| b[o..o + v.len()].copy_from_slice(v);
        put(0x00, &self.num_samples.to_be_bytes());
        put(0x04, &self.num_nibbles.to_be_bytes());
        put(0x08, &self.sample_rate.to_be_bytes());
        put(0x0C, &self.loop_flag.to_be_bytes());
        put(0x0E, &self.format.to_be_bytes());
        put(0x10, &self.loop_start_nibble.to_be_bytes());
        put(0x14, &self.loop_end_nibble.to_be_bytes());
        put(0x18, &self.initial_nibble.to_be_bytes());
        for (i, c) in self.coefs.iter().enumerate() {
            put(0x1C + i * 4, &c[0].to_be_bytes());
            put(0x1E + i * 4, &c[1].to_be_bytes());
        }
        put(0x3C, &self.gain.to_be_bytes());
        put(0x3E, &self.initial_ps.to_be_bytes());
        put(0x40, &self.hist1.to_be_bytes());
        put(0x42, &self.hist2.to_be_bytes());
        put(0x44, &self.loop_ps.to_be_bytes());
        put(0x46, &self.loop_hist1.to_be_bytes());
        put(0x48, &self.loop_hist2.to_be_bytes());
        b
    }

    pub fn channel(&self) -> DspChannel {
        DspChannel { coefs: self.coefs, hist1: self.hist1, hist2: self.hist2 }
    }
}

/// Decodes one 8-byte frame into 14 samples.
pub fn decode_frame(ch: &mut DspChannel, frame: &[u8], out: &mut [i16]) {
    let ps = frame[0];
    let [c1, c2] = ch.coefs[((ps >> 4) & 7) as usize];
    let scale = (ps & 15) as i32;
    for i in 0..SAMPLES_PER_FRAME {
        let byte = frame[1 + i / 2];
        let nib = if i % 2 == 0 { byte >> 4 } else { byte & 15 };
        let n = ((nib as i8) << 4 >> 4) as i32;
        let p = ((n << scale) << 11) + c1 as i32 * ch.hist1 as i32 + c2 as i32 * ch.hist2 as i32 + 1024;
        let s = clamp16(p >> 11);
        ch.hist2 = ch.hist1;
        ch.hist1 = s;
        out[i] = s;
    }
}

/// Block decoder: `interleave` bytes per channel per block (a multiple of 8; mono: any multiple).
pub struct DspDecoder {
    chans: Vec<DspChannel>,
    initial: Vec<DspChannel>,
    interleave: usize,
    /// Samples still to output (from the header); None = unlimited.
    remaining: Option<u64>,
}

impl DspDecoder {
    /// Errors when `chans` is empty, or `interleave` is 0 or not a multiple of 8.
    pub fn new(chans: Vec<DspChannel>, interleave: usize, num_samples: Option<u64>) -> Result<Self, AudioError> {
        if chans.is_empty() {
            return Err(AudioError::Invalid("chans must not be empty".into()));
        }
        if interleave == 0 || interleave % FRAME_BYTES != 0 {
            return Err(AudioError::Invalid(format!("interleave must be a positive multiple of {}, got {}", FRAME_BYTES, interleave)));
        }
        Ok(DspDecoder { initial: chans.clone(), chans, interleave, remaining: num_samples })
    }
    /// Mono .dsp file: parses the header; data starts at `HEADER_BYTES`.
    pub fn from_header(h: &DspHeader) -> Self {
        Self::new(vec![h.channel()], FRAME_BYTES * 32, Some(h.num_samples as u64)).unwrap()
    }
}

impl BlockDecoder for DspDecoder {
    fn channels(&self) -> usize {
        self.chans.len()
    }
    fn block_bytes(&self) -> usize {
        self.interleave * self.chans.len()
    }
    fn frames_per_block(&self) -> usize {
        self.interleave / FRAME_BYTES * SAMPLES_PER_FRAME
    }
    fn decode_block(&mut self, block: &[u8], out: &mut [i16]) -> BlockResult {
        let nch = self.chans.len();
        let per_ch = (block.len() / nch).min(self.interleave);
        let frames = per_ch / FRAME_BYTES;
        let mut tmp = [0i16; SAMPLES_PER_FRAME];
        for c in 0..nch {
            let data = &block[c * self.interleave..];
            for f in 0..frames {
                decode_frame(&mut self.chans[c], &data[f * FRAME_BYTES..(f + 1) * FRAME_BYTES], &mut tmp);
                for (i, &s) in tmp.iter().enumerate() {
                    out[(f * SAMPLES_PER_FRAME + i) * nch + c] = s;
                }
            }
        }
        let mut n = frames * SAMPLES_PER_FRAME;
        if let Some(rem) = self.remaining.as_mut() {
            n = n.min(*rem as usize);
            *rem -= n as u64;
            if *rem == 0 {
                return BlockResult::End(n);
            }
        }
        BlockResult::Frames(n)
    }
    fn reset(&mut self) {
        self.chans = self.initial.clone();
    }
}

/// Coefficient pairs used by the reference encoder (fixed set, 5.11): silence, first order,
/// and second-order predictors of increasing resonance.
pub const ENCODER_COEFS: [[i16; 2]; 8] =
    [[0, 0], [2048, 0], [1024, 0], [4096, -2048], [3584, -1536], [3968, -1984], [3200, -1600], [3900, -2000]];

/// Reference encoder (exhaustive per frame over the 8 predictors and 13 scales). Returns the
/// encoded frames (no header) and the exact decoder output.
pub fn encode(samples: &[i16], coefs: [[i16; 2]; 8]) -> (Vec<u8>, Vec<i16>) {
    let mut ch = DspChannel { coefs, hist1: 0, hist2: 0 };
    let mut bytes = Vec::new();
    let mut recon = Vec::new();
    for chunk in samples.chunks(SAMPLES_PER_FRAME) {
        let mut target = [0i16; SAMPLES_PER_FRAME];
        target[..chunk.len()].copy_from_slice(chunk);
        let mut best: Option<(i64, [u8; 8], DspChannel, [i16; 14])> = None;
        for pi in 0..8u8 {
            for scale in 0..=12u8 {
                let mut st = ch;
                let mut codes = [0u8; 14];
                let mut outs = [0i16; 14];
                let mut err = 0i64;
                let [c1, c2] = coefs[pi as usize];
                for i in 0..SAMPLES_PER_FRAME {
                    let pred = c1 as i32 * st.hist1 as i32 + c2 as i32 * st.hist2 as i32 + 1024;
                    // choose nibble minimising the error of the decoded sample
                    let mut bn = (i64::MAX, 0i32, 0i16);
                    let ideal = (((target[i] as i32) << 11) - pred) as f64 / (2048.0 * (1i64 << scale) as f64);
                    let base = ideal.round().clamp(-8.0, 7.0) as i32;
                    for n in (base - 1).max(-8)..=(base + 1).min(7) {
                        let s = clamp16((((n << scale) << 11) + pred) >> 11);
                        let e = (s as i64 - target[i] as i64).pow(2);
                        if e < bn.0 {
                            bn = (e, n, s);
                        }
                    }
                    err += bn.0;
                    codes[i] = (bn.1 & 15) as u8;
                    outs[i] = bn.2;
                    st.hist2 = st.hist1;
                    st.hist1 = bn.2;
                }
                if best.as_ref().is_none_or(|b| err < b.0) {
                    let mut fr = [0u8; 8];
                    fr[0] = (pi << 4) | scale;
                    for i in 0..14 {
                        fr[1 + i / 2] |= if i % 2 == 0 { codes[i] << 4 } else { codes[i] };
                    }
                    best = Some((err, fr, st, outs));
                }
            }
        }
        let (_, fr, st, outs) = best.unwrap();
        ch = st;
        bytes.extend_from_slice(&fr);
        recon.extend_from_slice(&outs[..chunk.len()]);
    }
    (bytes, recon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nibble_addresses() {
        assert_eq!(sample_to_nibble(0), 2);
        assert_eq!(sample_to_nibble(13), 15);
        assert_eq!(sample_to_nibble(14), 18);
        for s in [0u32, 5, 13, 14, 100, 12345] {
            assert_eq!(nibble_to_sample(sample_to_nibble(s)), s);
        }
    }

    #[test]
    fn known_frame() {
        // predictor 1 (c1 = 2048: s = n<<scale + h1), scale 0, nibbles 1, -1, 7, -8, ...
        let mut ch = DspChannel { coefs: ENCODER_COEFS, hist1: 100, hist2: 0 };
        let frame = [0x10, 0x1F, 0x78, 0, 0, 0, 0, 0];
        let mut out = [0i16; 14];
        decode_frame(&mut ch, &frame, &mut out);
        assert_eq!(&out[..5], &[101, 100, 107, 99, 99]);
    }
}
