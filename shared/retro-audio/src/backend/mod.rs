//! Output backends. A backend opens a device, reports its format, and drives a [`Mixer`] from
//! the device's callback thread.
//!
//! Typical use:
//! ```no_run
//! # #[cfg(feature = "cpal")] {
//! use retro_audio::{Engine, EngineConfig, backend::{AudioOutput, CpalOutput}};
//! let mut out = CpalOutput::open_default().unwrap();
//! let (engine, mixer) = Engine::new(EngineConfig { sample_rate: out.format().sample_rate, ..Default::default() });
//! out.start(mixer).unwrap();
//! # }
//! ```

use crate::engine::AudioError;
use crate::mixer::Mixer;

mod null;
mod offline;
pub use null::NullOutput;
pub use offline::OfflineOutput;

#[cfg(feature = "cpal")]
mod cpal_out;
#[cfg(feature = "cpal")]
pub use cpal_out::CpalOutput;

#[cfg(feature = "sdl3")]
mod sdl3_out;
#[cfg(feature = "sdl3")]
pub use sdl3_out::{DeviceInfo, Sdl3Output};

/// Device format the mixer should render at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

/// An audio output device.
pub trait AudioOutput {
    /// Human-readable backend/device name.
    fn name(&self) -> String;
    /// Format the device runs at; create the engine with this sample rate.
    fn format(&self) -> DeviceFormat;
    /// Starts pulling audio from `mixer` on the device thread.
    fn start(&mut self, mixer: Mixer) -> Result<(), AudioError>;
    /// Stops output (the mixer is dropped with the stream).
    fn stop(&mut self);
}

/// Largest device buffer (frames) a backend renders in one go; larger requests are chunked.
#[cfg_attr(not(any(feature = "cpal", feature = "sdl3")), allow(dead_code))]
pub(crate) const MAX_DEVICE_FRAMES: usize = 8192;
