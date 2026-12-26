//! Sample data the mixer plays: static buffers and streaming ring buffers.
//!
//! * [`SoundBuffer`]: decoded once to f32 (mono or stereo, any sample rate). The samples are
//!   stored as relaxed atomics so the owner may rewrite regions while the buffer plays — exactly
//!   what a DirectSound `Lock`/`Unlock` on a looping buffer does — without data races and without
//!   locks on the audio thread.
//! * Streams: a fixed-size SPSC f32 ring ([`StreamRing`]) the mixer reads from, refilled on the
//!   control thread ([`crate::Engine::update`]) by a user [`StreamSource`] (a decoder, a file
//!   reader or a closure). The refill never runs on the audio thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::format::SampleFormat;

/// Channel count of a buffer or stream (the mixer handles mono and stereo sources).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channels {
    Mono = 1,
    Stereo = 2,
}

impl Channels {
    pub const fn count(self) -> usize {
        self as usize
    }
    pub fn from_count(n: usize) -> Option<Self> {
        match n {
            1 => Some(Channels::Mono),
            2 => Some(Channels::Stereo),
            _ => None,
        }
    }
}

/// A static sound: f32 frames in memory, playable by any number of voices at once.
pub struct SoundBuffer {
    data: Box<[AtomicU32]>,
    channels: Channels,
    sample_rate: u32,
}

impl std::fmt::Debug for SoundBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SoundBuffer")
            .field("frames", &self.frames())
            .field("channels", &self.channels)
            .field("sample_rate", &self.sample_rate)
            .finish()
    }
}

impl SoundBuffer {
    /// Silent buffer of `frames` frames.
    pub fn silent(frames: usize, channels: Channels, sample_rate: u32) -> Self {
        let data = (0..frames * channels.count()).map(|_| AtomicU32::new(0)).collect();
        SoundBuffer { data, channels, sample_rate: sample_rate.max(1) }
    }

    /// From interleaved f32 samples.
    /// Non-finite samples (NaN, infinity) are stored as 0.
    pub fn from_f32(samples: &[f32], channels: Channels, sample_rate: u32) -> Self {
        let data = samples.iter().map(|&s| AtomicU32::new(finite_bits(s))).collect();
        SoundBuffer { data, channels, sample_rate: sample_rate.max(1) }
    }

    /// From interleaved i16 samples.
    pub fn from_i16(samples: &[i16], channels: Channels, sample_rate: u32) -> Self {
        let data = samples.iter().map(|&s| AtomicU32::new(crate::format::i16_to_f32(s).to_bits())).collect();
        SoundBuffer { data, channels, sample_rate: sample_rate.max(1) }
    }

    /// From raw interleaved PCM bytes in `format`.
    pub fn from_pcm(bytes: &[u8], format: SampleFormat, channels: Channels, sample_rate: u32) -> Self {
        let n = bytes.len() / format.bytes_per_sample() / channels.count() * channels.count();
        let mut tmp = vec![0.0f32; n];
        format.decode_slice(bytes, &mut tmp);
        Self::from_f32(&tmp, channels, sample_rate)
    }

    pub fn frames(&self) -> usize {
        self.data.len() / self.channels.count()
    }
    pub fn channels(&self) -> Channels {
        self.channels
    }
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Reads one frame (mono: both entries equal the sample).
    #[inline]
    pub fn frame(&self, i: usize) -> [f32; 2] {
        match self.channels {
            Channels::Mono => {
                let s = f32::from_bits(self.data[i].load(Ordering::Relaxed));
                [s, s]
            }
            Channels::Stereo => [
                f32::from_bits(self.data[2 * i].load(Ordering::Relaxed)),
                f32::from_bits(self.data[2 * i + 1].load(Ordering::Relaxed)),
            ],
        }
    }

    /// Overwrites interleaved samples starting at `frame` (clipped to the buffer); returns
    /// samples written. Safe while the buffer is playing (the mixer sees old or new values).
    pub fn write_f32(&self, frame: usize, samples: &[f32]) -> usize {
        let start = frame * self.channels.count();
        if start >= self.data.len() {
            return 0;
        }
        let n = samples.len().min(self.data.len() - start);
        for (d, s) in self.data[start..start + n].iter().zip(samples) {
            d.store(finite_bits(*s), Ordering::Relaxed);
        }
        n
    }

    /// Overwrites from raw PCM bytes; returns samples written.
    pub fn write_pcm(&self, frame: usize, bytes: &[u8], format: SampleFormat) -> usize {
        let start = frame * self.channels.count();
        let bps = format.bytes_per_sample();
        let n = (bytes.len() / bps).min(self.data.len().saturating_sub(start));
        for i in 0..n {
            self.data[start + i].store(finite_bits(format.decode(&bytes[i * bps..])), Ordering::Relaxed);
        }
        n
    }

    /// Copies all samples out (tests, tools).
    pub fn to_vec(&self) -> Vec<f32> {
        self.data.iter().map(|a| f32::from_bits(a.load(Ordering::Relaxed))).collect()
    }
}

/// Producer of streamed audio, called on the control thread to refill a stream's ring.
pub trait StreamSource: Send {
    /// Writes up to `out.len() / channels` interleaved frames into `out` and returns the
    /// number of frames written. Returning 0 means end of stream.
    fn read(&mut self, out: &mut [f32]) -> usize;
}

/// Any `FnMut(&mut [f32]) -> usize` is a stream source (the "refill callback").
impl<F: FnMut(&mut [f32]) -> usize + Send> StreamSource for F {
    fn read(&mut self, out: &mut [f32]) -> usize {
        self(out)
    }
}

/// SPSC ring of interleaved f32 frames shared by a stream's producer and its voice.
pub struct StreamRing {
    data: Box<[AtomicU32]>,
    channels: Channels,
    sample_rate: u32,
    /// Capacity in frames (power of two).
    cap: usize,
    /// Frames read (consumer counter) and written (producer counter).
    read: AtomicUsize,
    write: AtomicUsize,
    /// Producer has reached end of stream.
    eof: AtomicBool,
    /// Frames the voice had to fill with silence because the ring ran dry before eof.
    underruns: AtomicU64,
}

impl StreamRing {
    pub fn new(frames: usize, channels: Channels, sample_rate: u32) -> Arc<Self> {
        let cap = frames.max(64).next_power_of_two();
        Arc::new(StreamRing {
            data: (0..cap * channels.count()).map(|_| AtomicU32::new(0)).collect(),
            channels,
            sample_rate: sample_rate.max(1),
            cap,
            read: AtomicUsize::new(0),
            write: AtomicUsize::new(0),
            eof: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
        })
    }
    pub fn channels(&self) -> Channels {
        self.channels
    }
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    pub fn capacity(&self) -> usize {
        self.cap
    }
    /// Frames queued and not yet played.
    pub fn available(&self) -> usize {
        self.write.load(Ordering::Acquire).wrapping_sub(self.read.load(Ordering::Acquire))
    }
    pub fn free(&self) -> usize {
        self.cap - self.available()
    }
    pub fn is_eof(&self) -> bool {
        self.eof.load(Ordering::Acquire)
    }
    pub fn underrun_frames(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }
    /// Total frames consumed by the voice so far.
    pub fn frames_read(&self) -> usize {
        self.read.load(Ordering::Acquire)
    }

    /// Producer: appends interleaved frames; returns frames accepted.
    pub fn push(&self, samples: &[f32]) -> usize {
        let ch = self.channels.count();
        let frames = (samples.len() / ch).min(self.free());
        let w = self.write.load(Ordering::Relaxed);
        for f in 0..frames {
            let base = ((w + f) & (self.cap - 1)) * ch;
            for c in 0..ch {
                self.data[base + c].store(finite_bits(samples[f * ch + c]), Ordering::Relaxed);
            }
        }
        self.write.store(w.wrapping_add(frames), Ordering::Release);
        frames
    }

    /// Producer: marks the end of the stream.
    pub fn set_eof(&self) {
        self.eof.store(true, Ordering::Release);
    }

    /// Consumer (audio thread): next frame, or `None` if empty.
    #[inline]
    pub(crate) fn pop_frame(&self) -> Option<[f32; 2]> {
        let r = self.read.load(Ordering::Relaxed);
        if r == self.write.load(Ordering::Acquire) {
            return None;
        }
        let base = (r & (self.cap - 1)) * self.channels.count();
        let l = f32::from_bits(self.data[base].load(Ordering::Relaxed));
        let fr = match self.channels {
            Channels::Mono => [l, l],
            Channels::Stereo => [l, f32::from_bits(self.data[base + 1].load(Ordering::Relaxed))],
        };
        self.read.store(r.wrapping_add(1), Ordering::Release);
        Some(fr)
    }

    pub(crate) fn note_underrun(&self) {
        self.underruns.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_rw() {
        let b = SoundBuffer::from_i16(&[0, 16384, -16384, 0], Channels::Stereo, 22050);
        assert_eq!(b.frames(), 2);
        assert_eq!(b.frame(0), [0.0, 0.5]);
        b.write_f32(1, &[0.25, 0.75, 9.0]);
        assert_eq!(b.frame(1), [0.25, 0.75]);
        b.write_pcm(0, &[0x00, 0x40], SampleFormat::S16Le);
        assert_eq!(b.frame(0)[0], 0.5);
        let m = SoundBuffer::from_pcm(&[0x80, 0xff], SampleFormat::U8, Channels::Mono, 8000);
        assert_eq!(m.frame(0), [0.0, 0.0]);
    }

    #[test]
    fn ring() {
        let r = StreamRing::new(64, Channels::Stereo, 48000);
        let data: Vec<f32> = (0..200).map(|i| i as f32).collect();
        assert_eq!(r.push(&data), 64);
        assert_eq!(r.free(), 0);
        assert_eq!(r.pop_frame(), Some([0.0, 1.0]));
        assert_eq!(r.push(&data[128..]), 1);
        for _ in 0..63 {
            r.pop_frame().unwrap();
        }
        assert_eq!(r.pop_frame(), Some([128.0, 129.0]));
        assert_eq!(r.pop_frame(), None);
    }
}

/// Sample data enters the crate only through finite values: NaN and infinity become 0 (one bad
/// sample costs that sample, never the voice, the reverb or the engine).
#[inline]
fn finite_bits(s: f32) -> u32 {
    if s.is_finite() { s.to_bits() } else { 0 }
}
