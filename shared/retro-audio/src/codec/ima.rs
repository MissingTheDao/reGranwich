//! IMA/DVI ADPCM (4 bits per sample), with a pluggable variant hook.
//!
//! The step and index tables are those of the IMA Digital Audio Focus and Technical Working
//! Group recommendation (1992). Layouts supported:
//! * [`ImaRawDecoder`]: a continuous nibble stream (state carried across blocks), channel
//!   nibbles interleaved sample by sample.
//! * [`ImaBlockDecoder`]: Microsoft IMA ADPCM WAV blocks (WAVE_FORMAT_IMA_ADPCM, 0x0011): per
//!   channel a 4-byte header (i16 LE predictor, u8 step index, u8 reserved), then 4-byte
//!   groups per channel holding 8 samples each, low nibble first. Also used for Xbox ADPCM.
//!
//! Game engines sometimes ship their own IMA variant (different nibble order, tables, or
//! rounding). Implement [`ImaVariant`] for it; every decoder and the reference encoder
//! accept a variant.

use super::{BlockDecoder, BlockResult};
use crate::engine::AudioError;

pub const STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107,
    118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963,
    1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894,
    6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794,
    32767,
];

pub const INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

/// Decoder state of one channel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImaState {
    pub predictor: i32,
    pub index: i32,
}

/// Hook for engine-specific IMA variants.
pub trait ImaVariant: Send + Sync {
    /// Decodes one 4-bit code, updating `st`; returns the output sample.
    fn decode_nibble(&self, st: &mut ImaState, nibble: u8) -> i16 {
        standard_decode(st, nibble)
    }
    /// Whether the first sample of a byte is in the low nibble.
    fn low_nibble_first(&self) -> bool {
        true
    }
}

/// The standard IMA algorithm.
#[derive(Clone, Copy, Debug, Default)]
pub struct StandardIma;
impl ImaVariant for StandardIma {}

/// Standard IMA nibble decode.
#[inline]
pub fn standard_decode(st: &mut ImaState, nibble: u8) -> i16 {
    let step = STEP_TABLE[st.index.clamp(0, 88) as usize];
    let n = (nibble & 15) as i32;
    let mut diff = step >> 3;
    if n & 4 != 0 {
        diff += step;
    }
    if n & 2 != 0 {
        diff += step >> 1;
    }
    if n & 1 != 0 {
        diff += step >> 2;
    }
    st.predictor = if n & 8 != 0 { st.predictor - diff } else { st.predictor + diff };
    st.predictor = st.predictor.clamp(-32768, 32767);
    st.index = (st.index + INDEX_TABLE[n as usize]).clamp(0, 88);
    st.predictor as i16
}

/// Reference encoder for any variant: picks the code whose decode lands closest to `sample`.
/// For the standard variant this equals the classic greedy encoder.
pub fn encode_nibble<V: ImaVariant + ?Sized>(v: &V, st: &mut ImaState, sample: i16) -> u8 {
    let mut best = (i32::MAX, 0u8, *st);
    for n in 0..16u8 {
        let mut t = *st;
        let y = v.decode_nibble(&mut t, n) as i32;
        let e = (y - sample as i32).abs();
        if e < best.0 {
            best = (e, n, t);
        }
    }
    *st = best.2;
    best.1
}

/// Continuous nibble stream. Sample `i` of channel `c` is nibble `i * channels + c`.
pub struct ImaRawDecoder<V: ImaVariant = StandardIma> {
    variant: V,
    channels: usize,
    block: usize,
    state: [ImaState; 2],
}

impl<V: ImaVariant> ImaRawDecoder<V> {
    /// `block_bytes`: read granularity (even number of bytes for stereo).
    ///
    /// Errors when `channels` is not in 1..=2 or `block_bytes` is 0.
    pub fn new(variant: V, channels: usize, block_bytes: usize, initial: [ImaState; 2]) -> Result<Self, AudioError> {
        if !(1..=2).contains(&channels) {
            return Err(AudioError::Invalid(format!("channels must be 1..=2, got {}", channels)));
        }
        if block_bytes == 0 {
            return Err(AudioError::Invalid("block_bytes must be > 0".into()));
        }
        Ok(ImaRawDecoder { variant, channels, block: block_bytes, state: initial })
    }
}

impl<V: ImaVariant> BlockDecoder for ImaRawDecoder<V> {
    fn channels(&self) -> usize {
        self.channels
    }
    fn block_bytes(&self) -> usize {
        self.block
    }
    fn frames_per_block(&self) -> usize {
        self.block * 2 / self.channels
    }
    fn decode_block(&mut self, block: &[u8], out: &mut [i16]) -> BlockResult {
        let lo_first = self.variant.low_nibble_first();
        let mut k = 0;
        for &b in block {
            let (a, c) = if lo_first { (b & 15, b >> 4) } else { (b >> 4, b & 15) };
            for n in [a, c] {
                let ch = k % self.channels;
                out[k] = self.variant.decode_nibble(&mut self.state[ch], n);
                k += 1;
            }
        }
        BlockResult::Frames(k / self.channels)
    }
    fn reset(&mut self) {
        self.state = [ImaState::default(); 2];
    }
}

/// Microsoft-style IMA ADPCM blocks (also Xbox ADPCM, see [`super::xbox`]).
pub struct ImaBlockDecoder<V: ImaVariant = StandardIma> {
    variant: V,
    channels: usize,
    block_align: usize,
    /// Output the header's predictor as the block's first sample (MS IMA: yes, Xbox: no).
    emit_header_sample: bool,
}

impl<V: ImaVariant> ImaBlockDecoder<V> {
    /// Errors when `channels` is not in 1..=8, `block_align` < 4*channels, or
    /// `(block_align - 4*channels)` is not a multiple of 4*channels.
    pub fn new(variant: V, channels: usize, block_align: usize, emit_header_sample: bool) -> Result<Self, AudioError> {
        if !(1..=8).contains(&channels) {
            return Err(AudioError::Invalid(format!("channels must be 1..=8, got {}", channels)));
        }
        if block_align < 4 * channels {
            return Err(AudioError::Invalid(format!("block_align {} < 4*channels {}", block_align, 4 * channels)));
        }
        if (block_align - 4 * channels) % (4 * channels) != 0 {
            return Err(AudioError::Invalid(format!(
                "(block_align - 4*channels) must be a multiple of 4*channels, got block_align={} channels={}",
                block_align, channels
            )));
        }
        Ok(ImaBlockDecoder { variant, channels, block_align, emit_header_sample })
    }
    /// Frames in a full block (0 for an invalid `block_align` or `channels == 0`).
    pub fn samples_per_block(channels: usize, block_align: usize, emit_header_sample: bool) -> usize {
        if channels == 0 || block_align < 4 * channels {
            return 0;
        }
        (block_align - 4 * channels) * 2 / channels + emit_header_sample as usize
    }
}

impl<V: ImaVariant> BlockDecoder for ImaBlockDecoder<V> {
    fn channels(&self) -> usize {
        self.channels
    }
    fn block_bytes(&self) -> usize {
        self.block_align
    }
    fn frames_per_block(&self) -> usize {
        Self::samples_per_block(self.channels, self.block_align, self.emit_header_sample)
    }
    fn decode_block(&mut self, block: &[u8], out: &mut [i16]) -> BlockResult {
        let ch = self.channels;
        if block.len() < 4 * ch || self.block_align < 4 * ch {
            return BlockResult::End(0);
        }
        let mut st = [ImaState::default(); 8];
        for c in 0..ch.min(8) {
            let h = &block[4 * c..4 * c + 4];
            st[c] = ImaState { predictor: i16::from_le_bytes([h[0], h[1]]) as i32, index: (h[2] as i32).clamp(0, 88) };
        }
        let base = self.emit_header_sample as usize;
        if self.emit_header_sample {
            for c in 0..ch {
                out[c] = st[c].predictor as i16;
            }
        }
        let lo_first = self.variant.low_nibble_first();
        let data = &block[4 * ch..];
        let groups = data.len() / (4 * ch);
        for g in 0..groups {
            for c in 0..ch {
                let word = &data[(g * ch + c) * 4..(g * ch + c) * 4 + 4];
                for (j, &b) in word.iter().enumerate() {
                    let (a, d) = if lo_first { (b & 15, b >> 4) } else { (b >> 4, b & 15) };
                    let i0 = base + g * 8 + j * 2;
                    out[i0 * ch + c] = self.variant.decode_nibble(&mut st[c], a);
                    out[(i0 + 1) * ch + c] = self.variant.decode_nibble(&mut st[c], d);
                }
            }
        }
        BlockResult::Frames(base + groups * 8)
    }
}

/// Reference encoder for [`ImaBlockDecoder`] blocks. `samples` is interleaved; returns the
/// encoded bytes and the exact decoder output. The header of each block takes the first
/// sample of the block (MS layout) or, without header-sample emission, the previous
/// reconstructed sample and current step index (Xbox layout: continuous state).
pub fn encode_blocks<V: ImaVariant + ?Sized>(
    v: &V,
    samples: &[i16],
    channels: usize,
    block_align: usize,
    emit_header_sample: bool,
) -> (Vec<u8>, Vec<i16>) {
    if channels == 0 || block_align < 4 * channels {
        return (Vec::new(), Vec::new());
    }
    let spb = (block_align - 4 * channels) * 2 / channels + emit_header_sample as usize;
    let frames = samples.len() / channels;
    let mut bytes = Vec::new();
    let mut recon = Vec::new();
    let mut st = vec![ImaState::default(); channels];
    let mut f = 0;
    while f < frames {
        let get = |i: usize, c: usize| if i < frames { samples[i * channels + c] } else { 0 };
        let start = bytes.len();
        bytes.resize(start + block_align, 0);
        for c in 0..channels {
            if emit_header_sample {
                st[c].predictor = get(f, c) as i32;
            }
            let h = (st[c].predictor as i16).to_le_bytes();
            bytes[start + 4 * c..start + 4 * c + 4].copy_from_slice(&[h[0], h[1], st[c].index as u8, 0]);
        }
        let mut block_out = vec![0i16; spb * channels];
        let base = emit_header_sample as usize;
        if emit_header_sample {
            for c in 0..channels {
                block_out[c] = st[c].predictor as i16;
            }
        }
        let groups = (block_align - 4 * channels) / (4 * channels);
        for g in 0..groups {
            for c in 0..channels {
                for j in 0..4 {
                    let i0 = base + g * 8 + j * 2;
                    let a = encode_nibble(v, &mut st[c], get(f + i0, c));
                    block_out[i0 * channels + c] = st[c].predictor as i16;
                    let d = encode_nibble(v, &mut st[c], get(f + i0 + 1, c));
                    block_out[(i0 + 1) * channels + c] = st[c].predictor as i16;
                    let byte = if v.low_nibble_first() { a | (d << 4) } else { (a << 4) | d };
                    bytes[start + 4 * channels + (g * channels + c) * 4 + j] = byte;
                }
            }
        }
        recon.extend_from_slice(&block_out);
        f += spb;
    }
    (bytes, recon)
}

/// Reference encoder for the raw nibble stream; returns bytes and the exact decoder output.
pub fn encode_raw<V: ImaVariant + ?Sized>(v: &V, samples: &[i16], channels: usize) -> (Vec<u8>, Vec<i16>) {
    let mut st = [ImaState::default(); 2];
    let mut bytes = Vec::with_capacity(samples.len().div_ceil(2));
    let mut recon = Vec::with_capacity(samples.len());
    for pair in samples.chunks(2) {
        let mut codes = [0u8; 2];
        for (k, &s) in pair.iter().enumerate() {
            let ch = (recon.len()) % channels;
            codes[k] = encode_nibble(v, &mut st[ch], s);
            recon.push(st[ch].predictor as i16);
        }
        bytes.push(if v.low_nibble_first() { codes[0] | (codes[1] << 4) } else { (codes[0] << 4) | codes[1] });
    }
    (bytes, recon)
}
