//! Sony PS-ADPCM (PlayStation / PlayStation 2 SPU), as found in .vag files and stream data.
//!
//! 16-byte frames: byte 0 = filter (high nibble) | shift (low nibble), byte 1 = flags,
//! 14 bytes = 28 4-bit samples, low nibble first. Filters (x/64):
//! (0, 0), (60, 0), (115, -52), (98, -55), (122, -60).
//! `s = clamp16(((n << 12) >> shift) + ((h1 * f0 + h2 * f1 + 32) >> 6))` with `n << 12` as i16.
//! Flags: bit 0 = loop end / end, bit 1 = repeat (loop), bit 2 = loop start. A frame with
//! flags 7 is an end marker and is not played.
//! .vag header ("VAGp", big-endian, 0x30 bytes): version @4, data size @0xC, rate @0x10, name @0x20.

use super::{BlockDecoder, BlockResult, clamp16};
use crate::engine::AudioError;

pub const FRAME_BYTES: usize = 16;
pub const SAMPLES_PER_FRAME: usize = 28;
pub const HEADER_BYTES: usize = 0x30;

pub const FILTERS: [[i32; 2]; 5] = [[0, 0], [60, 0], [115, -52], [98, -55], [122, -60]];

pub const FLAG_END: u8 = 1;
pub const FLAG_REPEAT: u8 = 2;
pub const FLAG_LOOP_START: u8 = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VagChannel {
    pub hist1: i32,
    pub hist2: i32,
}

/// Parsed .vag header.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VagHeader {
    pub version: u32,
    pub data_size: u32,
    pub sample_rate: u32,
    pub name: [u8; 16],
}

impl VagHeader {
    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < HEADER_BYTES || &b[0..4] != b"VAGp" {
            return None;
        }
        let u32_ = |o: usize| u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let mut name = [0u8; 16];
        name.copy_from_slice(&b[0x20..0x30]);
        Some(VagHeader { version: u32_(4), data_size: u32_(0x0C), sample_rate: u32_(0x10), name })
    }
    pub fn write(&self) -> [u8; HEADER_BYTES] {
        let mut b = [0u8; HEADER_BYTES];
        b[0..4].copy_from_slice(b"VAGp");
        b[4..8].copy_from_slice(&self.version.to_be_bytes());
        b[0x0C..0x10].copy_from_slice(&self.data_size.to_be_bytes());
        b[0x10..0x14].copy_from_slice(&self.sample_rate.to_be_bytes());
        b[0x20..0x30].copy_from_slice(&self.name);
        b
    }
}

/// Decodes one frame; returns its flags byte.
pub fn decode_frame(ch: &mut VagChannel, frame: &[u8], out: &mut [i16]) -> u8 {
    let filter = ((frame[0] >> 4) as usize).min(4);
    let shift = (frame[0] & 15) as i32;
    let [f0, f1] = FILTERS[filter];
    for i in 0..SAMPLES_PER_FRAME {
        let byte = frame[2 + i / 2];
        let nib = if i % 2 == 0 { byte & 15 } else { byte >> 4 };
        let base = ((((nib as u16) << 12) as i16) as i32) >> shift.min(12);
        let s = clamp16(base + ((ch.hist1 * f0 + ch.hist2 * f1 + 32) >> 6));
        ch.hist2 = ch.hist1;
        ch.hist1 = s as i32;
        out[i] = s;
    }
    frame[1]
}

/// Block decoder; `interleave` bytes per channel per block (multiple of 16).
pub struct VagDecoder {
    chans: Vec<VagChannel>,
    interleave: usize,
    /// Stop at end flags (mono / single-stream data). Interleaved streams usually ignore them.
    honor_end_flags: bool,
    /// Frame index (per channel) of the last loop-start flag seen, for callers that loop.
    pub loop_start_frame: Option<u64>,
    frame_index: u64,
}

impl VagDecoder {
    /// Errors when `channels` is 0, or `interleave` is 0 or not a multiple of 16.
    pub fn new(channels: usize, interleave: usize, honor_end_flags: bool) -> Result<Self, AudioError> {
        if channels == 0 {
            return Err(AudioError::Invalid("channels must be > 0".into()));
        }
        if interleave == 0 || interleave % FRAME_BYTES != 0 {
            return Err(AudioError::Invalid(format!("interleave must be a positive multiple of {}, got {}", FRAME_BYTES, interleave)));
        }
        Ok(VagDecoder {
            chans: vec![VagChannel::default(); channels],
            interleave,
            honor_end_flags,
            loop_start_frame: None,
            frame_index: 0,
        })
    }
}

impl BlockDecoder for VagDecoder {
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
        // Whole frames present for every channel: channel c starts at c * interleave, and a short
        // final block may hold less than a full interleave (or nothing) for the later channels.
        let frames = (0..nch)
            .map(|c| block.len().saturating_sub(c * self.interleave).min(self.interleave) / FRAME_BYTES)
            .min()
            .unwrap_or(0);
        let mut tmp = [0i16; SAMPLES_PER_FRAME];
        let mut end_at: Option<usize> = None;
        for c in 0..nch {
            let data = block.get(c * self.interleave..).unwrap_or(&[]);
            for f in 0..frames {
                let fr = &data[f * FRAME_BYTES..(f + 1) * FRAME_BYTES];
                if self.honor_end_flags && fr[1] == 7 {
                    end_at = Some(end_at.map_or(f, |e| e.min(f)));
                    break;
                }
                let flags = decode_frame(&mut self.chans[c], fr, &mut tmp);
                for (i, &s) in tmp.iter().enumerate() {
                    out[(f * SAMPLES_PER_FRAME + i) * nch + c] = s;
                }
                if c == 0 && flags & FLAG_LOOP_START != 0 {
                    self.loop_start_frame = Some(self.frame_index + f as u64);
                }
                if self.honor_end_flags && flags & FLAG_END != 0 && flags & FLAG_REPEAT == 0 {
                    end_at = Some(end_at.map_or(f + 1, |e| e.min(f + 1)));
                    break;
                }
            }
        }
        self.frame_index += frames as u64;
        match end_at {
            Some(f) => BlockResult::End(f * SAMPLES_PER_FRAME),
            None => BlockResult::Frames(frames * SAMPLES_PER_FRAME),
        }
    }
    fn reset(&mut self) {
        for c in &mut self.chans {
            *c = VagChannel::default();
        }
        self.frame_index = 0;
    }
}

/// Reference encoder (exhaustive per frame over 5 filters x 13 shifts). Returns the frames
/// (with an end flag on the last data frame, no header) and the exact decoder output.
pub fn encode(samples: &[i16]) -> (Vec<u8>, Vec<i16>) {
    let mut ch = VagChannel::default();
    let mut bytes = Vec::new();
    let mut recon = Vec::new();
    let nframes = samples.len().div_ceil(SAMPLES_PER_FRAME);
    for (fi, chunk) in samples.chunks(SAMPLES_PER_FRAME).enumerate() {
        let mut target = [0i16; SAMPLES_PER_FRAME];
        target[..chunk.len()].copy_from_slice(chunk);
        let mut best: Option<(i64, [u8; 16], VagChannel, [i16; 28])> = None;
        for filter in 0..5u8 {
            for shift in 0..=12u8 {
                let [f0, f1] = FILTERS[filter as usize];
                let mut st = ch;
                let mut fr = [0u8; 16];
                let mut outs = [0i16; 28];
                let mut err = 0i64;
                for i in 0..SAMPLES_PER_FRAME {
                    let pred = (st.hist1 * f0 + st.hist2 * f1 + 32) >> 6;
                    let mut bn = (i64::MAX, 0u8, 0i16);
                    for nib in 0..16u8 {
                        let base = ((((nib as u16) << 12) as i16) as i32) >> shift;
                        let s = clamp16(base + pred);
                        let e = (s as i64 - target[i] as i64).pow(2);
                        if e < bn.0 {
                            bn = (e, nib, s);
                        }
                    }
                    err += bn.0;
                    fr[2 + i / 2] |= if i % 2 == 0 { bn.1 } else { bn.1 << 4 };
                    outs[i] = bn.2;
                    st.hist2 = st.hist1;
                    st.hist1 = bn.2 as i32;
                }
                if best.as_ref().is_none_or(|b| err < b.0) {
                    fr[0] = (filter << 4) | shift;
                    best = Some((err, fr, st, outs));
                }
            }
        }
        let (_, mut fr, st, outs) = best.unwrap();
        if fi + 1 == nframes {
            fr[1] = FLAG_END;
        }
        ch = st;
        bytes.extend_from_slice(&fr);
        recon.extend_from_slice(&outs[..chunk.len()]);
    }
    (bytes, recon)
}
