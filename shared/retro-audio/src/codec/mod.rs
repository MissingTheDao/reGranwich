//! Decoders for the ADPCM formats of the PC/console versions of early-2000s games, plus
//! streaming decode into the mixer.
//!
//! All decoders implement [`BlockDecoder`]: they turn fixed-size blocks of encoded bytes (all
//! channels of one block/interleave unit) into interleaved i16 frames. [`BlockStream`] wraps any
//! `Read` + decoder into a [`crate::StreamSource`] for streaming voices; [`decode_all`] decodes
//! a whole in-memory buffer for static sounds.
//!
//! Each module also has a small reference encoder (greedy / exhaustive search), written for the
//! round-trip tests and for tools. They favour clarity over speed or optimal quality.
//!
//! The format descriptions used are the publicly documented layouts (IMA/DVI ADPCM step and
//! index tables, Microsoft IMA ADPCM WAV blocks, Nintendo DSP-ADPCM frames and header, Sony
//! PS-ADPCM/VAG frames); no third-party decoder code was consulted or copied.

pub mod dsp;
pub mod ima;
pub mod pcm;
pub mod vag;
pub mod xbox;

use std::io::Read;

use crate::buffer::StreamSource;
use crate::format::i16_to_f32;

/// Result of decoding one block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockResult {
    /// `n` frames were decoded.
    Frames(usize),
    /// `n` frames were decoded and the data signalled its end (e.g. a PS-ADPCM end flag).
    End(usize),
}

/// A decoder working on fixed-size blocks.
pub trait BlockDecoder: Send {
    fn channels(&self) -> usize;
    /// Bytes per block (all channels).
    fn block_bytes(&self) -> usize;
    /// Most frames one block can produce.
    fn frames_per_block(&self) -> usize;
    /// Decodes a block (`block.len() == block_bytes()`, or shorter for a final partial block)
    /// into `out` (interleaved, room for `frames_per_block() * channels()`).
    fn decode_block(&mut self, block: &[u8], out: &mut [i16]) -> BlockResult;
    /// Resets the inter-block state (for codecs that carry history across blocks).
    fn reset(&mut self) {}
}

/// Decodes all complete (and a trailing partial) blocks of `data`.
pub fn decode_all<D: BlockDecoder + ?Sized>(dec: &mut D, data: &[u8]) -> Vec<i16> {
    let bb = dec.block_bytes();
    let mut tmp = vec![0i16; dec.frames_per_block() * dec.channels()];
    let mut out = Vec::new();
    for block in data.chunks(bb) {
        let (n, end) = match dec.decode_block(block, &mut tmp) {
            BlockResult::Frames(n) => (n, false),
            BlockResult::End(n) => (n, true),
        };
        out.extend_from_slice(&tmp[..n * dec.channels()]);
        if end {
            break;
        }
    }
    out
}

/// Streaming decoder: reads blocks from `reader` on demand (control thread) and yields f32
/// frames to a stream voice. Optionally loops back to a block index at the end of the data.
pub struct BlockStream<R: Read + Send, D: BlockDecoder> {
    reader: R,
    dec: D,
    block: Vec<u8>,
    decoded: Vec<i16>,
    pos: usize,
    len: usize,
    ended: bool,
    /// Frames delivered so far.
    pub frames_out: u64,
}

impl<R: Read + Send, D: BlockDecoder> BlockStream<R, D> {
    pub fn new(reader: R, dec: D) -> Self {
        let bb = dec.block_bytes();
        let fpb = dec.frames_per_block() * dec.channels();
        BlockStream { reader, dec, block: vec![0; bb], decoded: vec![0; fpb], pos: 0, len: 0, ended: false, frames_out: 0 }
    }
    pub fn channels(&self) -> usize {
        self.dec.channels()
    }
    pub fn into_inner(self) -> (R, D) {
        (self.reader, self.dec)
    }

    fn refill(&mut self) -> bool {
        if self.ended {
            return false;
        }
        let mut got = 0;
        while got < self.block.len() {
            match self.reader.read(&mut self.block[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        if got == 0 {
            self.ended = true;
            return false;
        }
        let r = self.dec.decode_block(&self.block[..got], &mut self.decoded);
        let n = match r {
            BlockResult::Frames(n) => n,
            BlockResult::End(n) => {
                self.ended = true;
                n
            }
        };
        if got < self.block.len() {
            self.ended = true;
        }
        self.pos = 0;
        self.len = n * self.dec.channels();
        n > 0
    }
}

impl<R: Read + Send, D: BlockDecoder> StreamSource for BlockStream<R, D> {
    fn read(&mut self, out: &mut [f32]) -> usize {
        let ch = self.dec.channels();
        let want = out.len() / ch * ch;
        let mut w = 0;
        while w < want {
            if self.pos >= self.len && !self.refill() {
                break;
            }
            let n = (self.len - self.pos).min(want - w);
            for (o, &s) in out[w..w + n].iter_mut().zip(&self.decoded[self.pos..self.pos + n]) {
                *o = i16_to_f32(s);
            }
            self.pos += n;
            w += n;
        }
        self.frames_out += (w / ch) as u64;
        w / ch
    }
}

#[inline]
pub(crate) fn clamp16(x: i32) -> i16 {
    x.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}
