//! Raw PCM as a [`BlockDecoder`], so PCM files stream through the same path as ADPCM.

use super::{BlockDecoder, BlockResult};
use crate::engine::AudioError;
use crate::format::{SampleFormat, f32_to_i16};

pub struct PcmDecoder {
    format: SampleFormat,
    channels: usize,
    frames: usize,
}

impl PcmDecoder {
    /// `frames_per_block`: read granularity.
    ///
    /// Errors when `channels` is 0 or `frames_per_block` is 0.
    pub fn new(format: SampleFormat, channels: usize, frames_per_block: usize) -> Result<Self, AudioError> {
        if channels == 0 {
            return Err(AudioError::Invalid("channels must be > 0".into()));
        }
        if frames_per_block == 0 {
            return Err(AudioError::Invalid("frames_per_block must be > 0".into()));
        }
        Ok(PcmDecoder { format, channels, frames: frames_per_block })
    }
}

impl BlockDecoder for PcmDecoder {
    fn channels(&self) -> usize {
        self.channels
    }
    fn block_bytes(&self) -> usize {
        self.frames * self.channels * self.format.bytes_per_sample()
    }
    fn frames_per_block(&self) -> usize {
        self.frames
    }
    fn decode_block(&mut self, block: &[u8], out: &mut [i16]) -> BlockResult {
        let bps = self.format.bytes_per_sample();
        let frames = (block.len() / bps / self.channels).min(self.frames);
        for (i, o) in out[..frames * self.channels].iter_mut().enumerate() {
            *o = f32_to_i16(self.format.decode(&block[i * bps..]));
        }
        BlockResult::Frames(frames)
    }
}
