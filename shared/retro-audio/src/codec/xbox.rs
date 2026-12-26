//! Xbox ADPCM (WAVE_FORMAT_XBOX_ADPCM, 0x0069): IMA ADPCM in Microsoft-style blocks of a fixed
//! 36 bytes per channel (4-byte header + 32 data bytes = 64 nibbles per channel).
//!
//! The header predictor seeds the decoder; this crate does NOT output it as an extra sample by
//! default, giving 64 samples per block (the documented samples-per-block value of the
//! format). Use [`XboxAdpcmDecoder::with_header_sample`] if a file's sample count says 65.
//! (To verify against real data / the interface spec.)

use super::ima::{ImaBlockDecoder, ImaVariant, StandardIma};
use super::{BlockDecoder, BlockResult};
use crate::engine::AudioError;

pub const BLOCK_BYTES_PER_CHANNEL: usize = 36;
pub const SAMPLES_PER_BLOCK: usize = 64;

pub struct XboxAdpcmDecoder<V: ImaVariant = StandardIma>(ImaBlockDecoder<V>);

impl XboxAdpcmDecoder<StandardIma> {
    /// Errors when `channels` is not in 1..=8.
    pub fn new(channels: usize) -> Result<Self, AudioError> {
        Ok(XboxAdpcmDecoder(ImaBlockDecoder::new(StandardIma, channels, BLOCK_BYTES_PER_CHANNEL * channels, false)?))
    }
    /// Errors when `channels` is not in 1..=8.
    pub fn with_header_sample(channels: usize) -> Result<Self, AudioError> {
        Ok(XboxAdpcmDecoder(ImaBlockDecoder::new(StandardIma, channels, BLOCK_BYTES_PER_CHANNEL * channels, true)?))
    }
}

impl<V: ImaVariant> BlockDecoder for XboxAdpcmDecoder<V> {
    fn channels(&self) -> usize {
        self.0.channels()
    }
    fn block_bytes(&self) -> usize {
        self.0.block_bytes()
    }
    fn frames_per_block(&self) -> usize {
        self.0.frames_per_block()
    }
    fn decode_block(&mut self, block: &[u8], out: &mut [i16]) -> BlockResult {
        self.0.decode_block(block, out)
    }
}

/// Reference encoder (continuous state across blocks); returns bytes and exact decoder output.
pub fn encode(samples: &[i16], channels: usize) -> (Vec<u8>, Vec<i16>) {
    super::ima::encode_blocks(&StandardIma, samples, channels, BLOCK_BYTES_PER_CHANNEL * channels, false)
}
