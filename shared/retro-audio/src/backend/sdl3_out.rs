//! SDL3 audio backend (feature `sdl3`), for hosts that already use SDL3. Opens the default
//! playback device through an SDL audio stream (f32 stereo). Initialises the SDL audio subsystem
//! (reference counted by SDL).
//!
//! Rate: [`Sdl3Output::open_default_at`] renders at the caller's rate and opens the physical
//! device at that rate, so SDL does not convert when the device accepts it; use it when the sound
//! server's rate is known. [`Sdl3Output::open_default`] renders at the rate SDL reports for an
//! opened default device. With some backends that is SDL's own default rather than the sound
//! server's rate (seen: 44100 reported while the server ran at 48000); the server then resamples,
//! which costs an extra resampling stage and some latency. [`Sdl3Output::device_info`] reports the
//! device format SDL sees. The logical device opened to read the format stays open until `start`
//! has opened the stream (or the output is dropped), so the physical device is not closed and
//! reopened in between (some USB devices click on that).
//! Note: `SDL_PutAudioStreamData` copies into SDL's own queue; that part is SDL's business.

use std::ffi::{CStr, c_int, c_void};
use std::sync::Arc;

use sdl3_sys::audio::*;
use sdl3_sys::init::{SDL_INIT_AUDIO, SDL_InitSubSystem, SDL_QuitSubSystem};

use super::{AudioOutput, DeviceFormat, MAX_DEVICE_FRAMES};
use crate::engine::AudioError;
use crate::mixer::Mixer;
use crate::probe::ProbeLog;

const CHANNELS: usize = 2;

struct CallbackState {
    mixer: Mixer,
    scratch: Vec<f32>,
    /// render chunk: the device period SDL granted (capped at MAX_DEVICE_FRAMES)
    chunk: usize,
    /// latency probe (None = zero cost); frames rendered before the current callback
    probe: Option<Arc<ProbeLog>>,
    total: u64,
}

/// The device side of an open output, as SDL reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Device sample rate (Hz) and channel count.
    pub rate: u32,
    pub channels: u16,
    /// Device period in sample frames (None if SDL reports none).
    pub frames: Option<u32>,
    /// What SDL reported for the default device before it was opened (may differ from `rate`).
    pub rate_before_open: Option<u32>,
}

pub struct Sdl3Output {
    format: DeviceFormat,
    /// device format: from a short open at construction, refreshed from the stream at `start`
    info: Option<DeviceInfo>,
    /// the device period (sample frames) SDL reported at open, if any
    device_frames: Option<u32>,
    probe: Option<Arc<ProbeLog>>,
    stream: *mut SDL_AudioStream,
    state: *mut CallbackState,
    /// logical device from the format probe, held until the stream is open (0 = none)
    probe_dev: SDL_AudioDeviceID,
}

fn sdl_error() -> AudioError {
    let msg = unsafe { CStr::from_ptr(sdl3_sys::error::SDL_GetError()) };
    AudioError::Backend(format!("SDL: {}", msg.to_string_lossy()))
}

unsafe extern "C" fn feed(userdata: *mut c_void, stream: *mut SDL_AudioStream, additional: c_int, _total: c_int) {
    let st = unsafe { &mut *(userdata as *mut CallbackState) };
    // probe: entry time and what is already queued in the SDL stream (bytes / f32 stereo frame)
    let probe_in = st.probe.as_ref().map(|p| (p.now_ns(), (unsafe { SDL_GetAudioStreamQueued(stream) }.max(0) as u32) / (4 * CHANNELS as u32)));
    let mut frames = (additional.max(0) as usize).div_ceil(4 * CHANNELS);
    let (mut rendered, mut onset) = (0usize, -1i32);
    while frames > 0 {
        let n = frames.min(st.chunk);
        let buf = &mut st.scratch[..n * CHANNELS];
        st.mixer.render(buf, CHANNELS);
        if st.probe.is_some() && onset < 0 {
            let o = ProbeLog::onset(buf, CHANNELS, 0.5);
            if o >= 0 {
                onset = rendered as i32 + o;
            }
        }
        unsafe { SDL_PutAudioStreamData(stream, buf.as_ptr() as *const c_void, (buf.len() * 4) as c_int) };
        frames -= n;
        rendered += n;
    }
    if let (Some(p), Some((t_in, queued))) = (st.probe.as_ref(), probe_in) {
        p.callback(t_in, p.now_ns(), queued, rendered as u32, onset, st.total);
    }
    st.total += rendered as u64;
}

impl Sdl3Output {
    /// Opens the default playback device and renders at its actual rate.
    pub fn open_default() -> Result<Self, AudioError> {
        Self::open(None)
    }

    /// Opens the default playback device and renders at `rate` (Hz). If the device runs at another
    /// rate, SDL converts (an extra resampling stage and some latency); see [`Self::device_info`].
    pub fn open_default_at(rate: u32) -> Result<Self, AudioError> {
        if rate == 0 {
            return Err(AudioError::Invalid("rate must be > 0".into()));
        }
        Self::open(Some(rate))
    }

    fn open(requested: Option<u32>) -> Result<Self, AudioError> {
        if !unsafe { SDL_InitSubSystem(SDL_INIT_AUDIO) } {
            return Err(sdl_error());
        }
        // SDL's answer for the unopened default device (kept for reporting only)
        let mut spec = SDL_AudioSpec { format: SDL_AUDIO_F32, channels: 2, freq: 0 };
        let mut frames: c_int = 0;
        let before = (unsafe { SDL_GetAudioDeviceFormat(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, &mut spec, &mut frames) } && spec.freq > 0).then_some(spec.freq as u32);
        // the actual format: open a logical device on the default and read it; it stays open
        // until `start` has the stream open, so the physical device is not cycled
        let (probe_dev, info) = Self::probe_default(requested);
        let info = info.map(|mut i| {
            i.rate_before_open = before;
            i
        });
        let rate = requested.or(info.map(|i| i.rate)).or(before).unwrap_or(48000);
        Ok(Sdl3Output {
            format: DeviceFormat { sample_rate: rate, channels: CHANNELS as u16 },
            info,
            device_frames: info.and_then(|i| i.frames).or((frames > 0).then_some(frames as u32)),
            probe: None,
            stream: std::ptr::null_mut(),
            state: std::ptr::null_mut(),
            probe_dev,
        })
    }

    /// Opens a logical device on the default playback device (asking for `requested` Hz, if
    /// given, so the physical device opens at the rate the stream will use) to read its format;
    /// returns it (0 if the open failed) for the caller to close later.
    fn probe_default(requested: Option<u32>) -> (SDL_AudioDeviceID, Option<DeviceInfo>) {
        let want = requested.map(|r| SDL_AudioSpec { format: SDL_AUDIO_F32, channels: CHANNELS as c_int, freq: r as c_int });
        let dev = unsafe { SDL_OpenAudioDevice(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, want.as_ref().map_or(std::ptr::null(), |w| w as *const _)) };
        if dev == 0 {
            return (SDL_AudioDeviceID(0), None);
        }
        (dev, Self::device_format(dev))
    }

    fn close_probe_dev(&mut self) {
        if self.probe_dev != 0 {
            unsafe { SDL_CloseAudioDevice(self.probe_dev) };
            self.probe_dev = SDL_AudioDeviceID(0);
        }
    }

    fn device_format(dev: SDL_AudioDeviceID) -> Option<DeviceInfo> {
        let mut spec = SDL_AudioSpec { format: SDL_AUDIO_F32, channels: 0, freq: 0 };
        let mut frames: c_int = 0;
        (unsafe { SDL_GetAudioDeviceFormat(dev, &mut spec, &mut frames) } && spec.freq > 0).then(|| DeviceInfo {
            rate: spec.freq as u32,
            channels: spec.channels.max(0) as u16,
            frames: (frames > 0).then_some(frames as u32),
            rate_before_open: None,
        })
    }

    /// The device's actual format (from a short open at construction; after `start`, from the
    /// opened stream's device). None if SDL could not report it.
    pub fn device_info(&self) -> Option<DeviceInfo> {
        self.info
    }

    /// The device period in sample frames that SDL reported when the device was opened (None if
    /// it reported none). The callback renders in chunks of this size (at most MAX_DEVICE_FRAMES).
    pub fn device_frames(&self) -> Option<u32> {
        self.device_frames
    }

    /// Attaches a latency probe for the next `start` (records every callback; zero cost without).
    pub fn set_probe(&mut self, probe: Arc<ProbeLog>) {
        self.probe = Some(probe);
    }
}

impl AudioOutput for Sdl3Output {
    fn name(&self) -> String {
        "sdl3".into()
    }
    fn format(&self) -> DeviceFormat {
        self.format
    }
    fn start(&mut self, mixer: Mixer) -> Result<(), AudioError> {
        self.stop();
        let spec = SDL_AudioSpec { format: SDL_AUDIO_F32, channels: CHANNELS as c_int, freq: self.format.sample_rate as c_int };
        let chunk = self.device_frames.map_or(MAX_DEVICE_FRAMES, |f| (f as usize).clamp(1, MAX_DEVICE_FRAMES));
        let state = Box::into_raw(Box::new(CallbackState { mixer, scratch: vec![0.0; MAX_DEVICE_FRAMES * CHANNELS], chunk, probe: self.probe.clone(), total: 0 }));
        let stream = unsafe { SDL_OpenAudioDeviceStream(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, &spec, Some(feed), state as *mut c_void) };
        if stream.is_null() {
            drop(unsafe { Box::from_raw(state) });
            return Err(sdl_error());
        }
        self.stream = stream;
        self.state = state;
        // the format of the device the stream actually opened
        let dev = unsafe { SDL_GetAudioStreamDevice(stream) };
        if let Some(mut i) = Self::device_format(dev) {
            i.rate_before_open = self.info.and_then(|o| o.rate_before_open);
            self.info = Some(i);
            if let Some(f) = i.frames {
                self.device_frames = Some(f);
                unsafe { (*state).chunk = (f as usize).clamp(1, MAX_DEVICE_FRAMES) };
            }
        }
        // the stream holds the physical device open now
        self.close_probe_dev();
        if !unsafe { SDL_ResumeAudioStreamDevice(stream) } {
            let e = sdl_error();
            self.stop();
            return Err(e);
        }
        Ok(())
    }
    fn stop(&mut self) {
        if !self.stream.is_null() {
            unsafe { SDL_DestroyAudioStream(self.stream) }; // stops the callback first
            self.stream = std::ptr::null_mut();
        }
        if !self.state.is_null() {
            drop(unsafe { Box::from_raw(self.state) });
            self.state = std::ptr::null_mut();
        }
    }
}

impl Drop for Sdl3Output {
    fn drop(&mut self) {
        self.stop();
        self.close_probe_dev();
        unsafe { SDL_QuitSubSystem(SDL_INIT_AUDIO) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The requested rate is validated before SDL is touched. (Open, report, start and stop on
    /// SDL's dummy driver: tests/sdl_dummy.rs.)
    #[test]
    fn open_default_at_rejects_rate_zero() {
        assert!(matches!(Sdl3Output::open_default_at(0), Err(AudioError::Invalid(_))));
    }
}
