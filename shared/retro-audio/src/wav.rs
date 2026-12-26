//! WAV writer for test captures and offline renders (not part of the real-time path).
//!
//! - [`WavFormat::F32`]: 32-bit IEEE float (format tag 3) with a `fact` chunk; bit-exact.
//! - [`WavFormat::S16`]: 16-bit PCM (format tag 1), converted with [`crate::format::f32_to_i16`]
//!   (scale 32768, round to nearest, clamp; undithered), the crate's single i16 convention, so
//!   i16 data converted with [`crate::format::i16_to_f32`] round-trips bit-exactly.
//! - A plain `fmt ` chunk is written for any channel count (no WAVE_FORMAT_EXTENSIBLE; most
//!   readers accept more than 2 channels this way, some expect EXTENSIBLE above 2).

use std::io::{self, Write};
use std::path::Path;

/// WAV format specifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavFormat {
    /// 32-bit IEEE float (WAVE_FORMAT_IEEE_FLOAT = 3), written with a `fact` chunk.
    F32,
    /// 16-bit signed PCM (WAVE_FORMAT_PCM = 1) via [`crate::format::f32_to_i16`]: scale 32768,
    /// round to nearest, clamp to [-32768, 32767]; undithered.
    S16,
}

/// Writes interleaved samples as a RIFF/WAVE file.
///
/// Errors (io::ErrorKind::InvalidInput) when `channels == 0`, `rate == 0`, or `samples.len()`
/// is not a multiple of `channels` (never truncates).
pub fn write_wav(mut w: impl Write, samples: &[f32], channels: u16, rate: u32, format: WavFormat) -> io::Result<()> {
    if channels == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "channels must be > 0"));
    }
    if rate == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "rate must be > 0"));
    }
    if samples.len() % channels as usize != 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "samples length must be a multiple of channels"));
    }

    let num_frames = samples.len() / channels as usize;
    let is_f32 = matches!(format, WavFormat::F32);
    let bytes_per_sample = if is_f32 { 4 } else { 2 };
    let too_big = || io::Error::new(io::ErrorKind::InvalidInput, "WAV size or channel count beyond the format's 32/16-bit fields");
    let block_align = channels as u32 * bytes_per_sample;
    if block_align > u16::MAX as u32 {
        return Err(too_big());
    }
    let byte_rate = rate.checked_mul(block_align).ok_or_else(too_big)?;
    let data_size = u32::try_from(num_frames).ok().and_then(|f| f.checked_mul(block_align)).ok_or_else(too_big)?;
    // the RIFF size must fit as well (header + data)
    data_size.checked_add(64).ok_or_else(too_big)?;

    // Calculate RIFF size: file length - 8.
    // File structure:
    // RIFF header: 4 (RIFF) + 4 (size) + 4 (WAVE) = 12
    // fmt chunk: 4 (fmt ) + 4 (size) + fmt_data_size + 4 (padding if odd, but sizes are even here)
    // fact chunk (F32 only): 4 (fact) + 4 (size) + 4 (data) = 12
    // data chunk: 4 (data) + 4 (size) + data_size
    // Total = 12 + fmt_chunk_size + (12 if f32) + 12 + data_size
    // fmt chunk size:
    //   S16: 4 + 4 + 16 = 24
    //   F32: 4 + 4 + 18 = 26
    let fmt_chunk_size = if is_f32 { 26 } else { 24 };
    let fact_chunk_size = if is_f32 { 12 } else { 0 };
    let data_chunk_header_size = 8; // "data" + size
    let riff_header_size = 12; // "RIFF" + size + "WAVE"
    
    let total_file_size = riff_header_size + fmt_chunk_size + fact_chunk_size + data_chunk_header_size + data_size;
    let riff_size = total_file_size - 8;

    // Write RIFF header
    w.write_all(b"RIFF")?;
    w.write_all(&riff_size.to_le_bytes())?;
    w.write_all(b"WAVE")?;

    // Write fmt chunk
    w.write_all(b"fmt ")?;
    if is_f32 {
        w.write_all(&18u32.to_le_bytes())?;
        w.write_all(&3u16.to_le_bytes())?; // WAVE_FORMAT_IEEE_FLOAT
        w.write_all(&channels.to_le_bytes())?;
        w.write_all(&rate.to_le_bytes())?;
        w.write_all(&byte_rate.to_le_bytes())?;
        w.write_all(&(block_align as u16).to_le_bytes())?; // u16 field
        w.write_all(&32u16.to_le_bytes())?; // bits per sample
        w.write_all(&0u16.to_le_bytes())?; // cbSize
    } else {
        w.write_all(&16u32.to_le_bytes())?;
        w.write_all(&1u16.to_le_bytes())?; // WAVE_FORMAT_PCM
        w.write_all(&channels.to_le_bytes())?;
        w.write_all(&rate.to_le_bytes())?;
        w.write_all(&byte_rate.to_le_bytes())?;
        w.write_all(&(block_align as u16).to_le_bytes())?; // u16 field
        w.write_all(&16u16.to_le_bytes())?; // bits per sample
    }

    // Write fact chunk (F32 only)
    if is_f32 {
        w.write_all(b"fact")?;
        w.write_all(&4u32.to_le_bytes())?;
        w.write_all(&(num_frames as u32).to_le_bytes())?;
    }

    // Write data chunk
    w.write_all(b"data")?;
    w.write_all(&data_size.to_le_bytes())?;

    // Write samples
    for &sample in samples.iter() {
        if is_f32 {
            w.write_all(&sample.to_le_bytes())?;
        } else {
            w.write_all(&crate::format::f32_to_i16(sample).to_le_bytes())?;
        }
    }

    Ok(())
}

/// Renders `frames` stereo frames offline with `crate::engine::render_offline` and writes them to `path`.
pub fn render_offline_to_wav(engine: &mut crate::Engine, mixer: &mut crate::Mixer, frames: usize, block: usize, path: &Path, format: WavFormat) -> io::Result<()> {
    // render_offline produces interleaved stereo at the engine's sample rate
    let channels = 2;
    let rate = engine.sample_rate();
    let buffer = crate::engine::render_offline(engine, mixer, frames, block);

    // Write to file
    let file = std::fs::File::create(path)?;
    let mut writer = io::BufWriter::new(file);
    write_wav(&mut writer, &buffer, channels, rate, format)?;
    // surface write errors (e.g. a full disk) instead of losing them at drop
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
    }

    /// The body of the first RIFF chunk with id `id` (walks the chunks after the 12-byte header).
    fn chunk<'a>(b: &'a [u8], id: &[u8; 4]) -> &'a [u8] {
        let mut o = 12;
        while o + 8 <= b.len() {
            let size = u32_at(b, o + 4) as usize;
            if &b[o..o + 4] == id {
                return &b[o + 8..o + 8 + size];
            }
            o += 8 + size + (size & 1);
        }
        panic!("chunk {:?} not found", std::str::from_utf8(id));
    }

    fn u16_at(b: &[u8], o: usize) -> u16 {
        u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
    }

    #[test]
    fn test_s16_stereo_48k_3_frames_header() {
        let channels = 2;
        let rate = 48000;
        let num_frames = 3;
        let samples_count = num_frames * channels as usize;
        let samples = vec![0.0f32; samples_count];
        
        let mut buf = Vec::new();
        write_wav(&mut buf, &samples, channels, rate, WavFormat::S16).unwrap();

        // Check total length: 44 (wav header min) + 12 (data for 3 frames * 2 ch * 2 bytes = 12) = 56?
        // Standard WAV header is 44 bytes. Data size = 3 frames * 2 ch * 2 bytes = 12 bytes.
        // Total = 44 + 12 = 56.
        assert_eq!(buf.len(), 56);

        // Parse header
        // RIFF header
        assert_eq!(&buf[0..4], b"RIFF");
        
        let riff_size = u32_at(&buf, 4);
        assert_eq!(riff_size, 56 - 8); // 48

        assert_eq!(&buf[8..12], b"WAVE");

        // fmt chunk
        assert_eq!(&buf[12..16], b"fmt ");

        let fmt_size = u32_at(&buf, 16);
        assert_eq!(fmt_size, 16);

        let format = u16_at(&buf, 20);
        assert_eq!(format, 1); // PCM

        let ch = u16_at(&buf, 22);
        assert_eq!(ch, 2);

        let r = u32_at(&buf, 24);
        assert_eq!(r, 48000);

        let br = u32_at(&buf, 28);
        assert_eq!(br, 48000 * 2 * 2);

        let ba = u16_at(&buf, 32);
        assert_eq!(ba, 2 * 2);

        let bits = u16_at(&buf, 34);
        assert_eq!(bits, 16);

        // data chunk
        assert_eq!(&buf[36..40], b"data");

        let ds = u32_at(&buf, 40);
        assert_eq!(ds, 3 * 2 * 2); // 12
    }

    #[test]
    fn test_f32_mono_24k_4_frames_header() {
        let channels = 1;
        let rate = 24000;
        let num_frames = 4;
        let samples_count = num_frames * channels as usize;
        let samples = vec![0.0f32; samples_count];
        
        let mut buf = Vec::new();
        write_wav(&mut buf, &samples, channels, rate, WavFormat::F32).unwrap();

        // Total length:
        // RIFF header: 12
        // fmt chunk: 26
        // fact chunk: 12
        // data chunk header: 8
        // data size: 4 frames * 1 ch * 4 bytes = 16
        // Total = 12 + 26 + 12 + 8 + 16 = 74
        assert_eq!(buf.len(), 74);

        // RIFF
        assert_eq!(&buf[0..4], b"RIFF");
        
        let riff_size = u32_at(&buf, 4);
        assert_eq!(riff_size, 74 - 8); // 66

        assert_eq!(&buf[8..12], b"WAVE");

        // fmt
        assert_eq!(&buf[12..16], b"fmt ");

        let fmt_size = u32_at(&buf, 16);
        assert_eq!(fmt_size, 18);

        let format = u16_at(&buf, 20);
        assert_eq!(format, 3); // IEEE Float

        let ch = u16_at(&buf, 22);
        assert_eq!(ch, 1);

        let r = u32_at(&buf, 24);
        assert_eq!(r, 24000);

        let br = u32_at(&buf, 28);
        assert_eq!(br, 24000 * 1 * 4);

        let ba = u16_at(&buf, 32);
        assert_eq!(ba, 1 * 4);

        let bits = u16_at(&buf, 34);
        assert_eq!(bits, 32);

        let cb = u16_at(&buf, 36);
        assert_eq!(cb, 0);

        // fact
        assert_eq!(&buf[38..42], b"fact");

        let fs = u32_at(&buf, 42);
        assert_eq!(fs, 4);

        let fd = u32_at(&buf, 46);
        assert_eq!(fd, 4); // 4 frames

        // data
        assert_eq!(&buf[50..54], b"data");

        let ds = u32_at(&buf, 54);
        assert_eq!(ds, 4 * 1 * 4); // 16
    }

    #[test]
    fn test_round_trip_f32() {
        let samples = [-1.0f32, 0.5, 1e-7, f32::MIN_POSITIVE, 0.0, -0.25];
        let mut buf = Vec::new();
        write_wav(&mut buf, &samples, 2, 44100, WavFormat::F32).unwrap();
        assert_eq!(u32_at(chunk(&buf, b"fact"), 0), 3);
        let data = chunk(&buf, b"data");
        let parsed: Vec<f32> = data.chunks(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(parsed.len(), samples.len());
        for (a, b) in samples.iter().zip(&parsed) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
    }

    #[test]
    fn test_round_trip_s16() {
        let samples = [-1.0f32, 0.5, 0.25, 0.0, -0.75, 1.0];
        let mut buf = Vec::new();
        write_wav(&mut buf, &samples, 1, 22050, WavFormat::S16).unwrap();
        let data = chunk(&buf, b"data");
        let parsed: Vec<i16> = data.chunks(2).map(|c| i16::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(parsed.len(), samples.len());
        for (a, b) in samples.iter().zip(&parsed) {
            let expect = crate::format::f32_to_i16(*a);
            assert_eq!(*b, expect);
        }
    }

    #[test]
    fn test_s16_clamping() {
        // scale 32768: +1.0 clamps to 32767, -1.0 is exactly -32768
        let cases: [(f32, i16); 6] = [(1.5, 32767), (-1.5, -32768), (1.0, 32767), (-1.0, -32768), (0.49 / 32768.0, 0), (0.51 / 32768.0, 1)];
        for (sample, expect) in cases {
            let mut buf = Vec::new();
            write_wav(&mut buf, &[sample], 1, 44100, WavFormat::S16).unwrap();
            let data = chunk(&buf, b"data");
            assert_eq!(data.len(), 2);
            assert_eq!(i16::from_le_bytes([data[0], data[1]]), expect, "sample {sample}");
        }
    }

    #[test]
    fn test_errors() {
        let samples = vec![0.0f32; 10];
        let mut buf = Vec::new();

        // Channels 0
        let res = write_wav(&mut buf, &samples, 0, 44100, WavFormat::S16);
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert!(buf.is_empty());

        // Rate 0
        buf.clear();
        let res = write_wav(&mut buf, &samples, 1, 0, WavFormat::S16);
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert!(buf.is_empty());

        // Samples not multiple of channels
        buf.clear();
        let res = write_wav(&mut buf, &[0.0, 0.0, 0.0, 0.0, 0.0], 2, 44100, WavFormat::S16);
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert!(buf.is_empty());
    }

    #[test]
    fn test_render_offline_to_wav() {
        let (mut engine, mut mixer) = crate::Engine::new(crate::EngineConfig { sample_rate: 24000, ..Default::default() });
        let path = std::env::temp_dir().join(format!("retro_audio_wav_test_{}.wav", std::process::id()));
        render_offline_to_wav(&mut engine, &mut mixer, 100, 10, &path, WavFormat::S16).unwrap();
        let buf = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(&buf[0..4], b"RIFF");
        assert_eq!(&buf[8..12], b"WAVE");
        let fmt = chunk(&buf, b"fmt ");
        assert_eq!(u32_at(fmt, 4), 24000, "the engine's sample rate");
        let data = chunk(&buf, b"data");
        assert_eq!(data.len(), 100 * 2 * 2, "100 stereo S16 frames");
        assert!(data.iter().all(|&b| b == 0), "no voices: silence");
    }


    #[test]
    fn s16_round_trips_every_i16() {
        let all: Vec<f32> = (i16::MIN..=i16::MAX).map(crate::format::i16_to_f32).collect();
        let mut buf = Vec::new();
        write_wav(&mut buf, &all, 1, 48000, WavFormat::S16).unwrap();
        let data = chunk(&buf, b"data");
        for (i, c) in data.chunks(2).enumerate() {
            assert_eq!(i16::from_le_bytes([c[0], c[1]]) as i32, i16::MIN as i32 + i as i32);
        }
    }

    /// Header fields that depend on the channel count and sample size.
    fn check_header(format: WavFormat, channels: u16, rate: u32, frames: usize) {
        let mut buf = Vec::new();
        write_wav(&mut buf, &vec![0.25; frames * channels as usize], channels, rate, format).unwrap();
        let bps = if format == WavFormat::F32 { 4 } else { 2 };
        let fmt = chunk(&buf, b"fmt ");
        assert_eq!(&fmt[2..4], &channels.to_le_bytes());
        assert_eq!(u32_at(fmt, 4), rate);
        assert_eq!(u32_at(fmt, 8), rate * channels as u32 * bps, "byte rate");
        assert_eq!(&fmt[12..14], &((channels as u32 * bps) as u16).to_le_bytes(), "block align");
        assert_eq!(chunk(&buf, b"data").len(), frames * channels as usize * bps as usize);
        assert_eq!(u32_at(&buf, 4) as usize, buf.len() - 8, "RIFF size");
        if format == WavFormat::F32 {
            assert_eq!(u32_at(chunk(&buf, b"fact"), 0) as usize, frames);
        }
    }

    #[test]
    fn headers_depend_on_channels() {
        check_header(WavFormat::S16, 1, 22050, 5); // block align 2
        check_header(WavFormat::F32, 2, 48000, 7); // block align 8
        check_header(WavFormat::S16, 3, 44100, 4); // block align 6
        check_header(WavFormat::F32, 6, 48000, 3); // block align 24
    }
}
