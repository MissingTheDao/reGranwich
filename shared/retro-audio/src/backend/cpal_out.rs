//! cpal backend: WASAPI (Windows), ALSA (Linux; reaches PulseAudio/PipeWire through their ALSA
//! plugins), CoreAudio (macOS). Uses the default output device in its default format.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};

use super::{AudioOutput, DeviceFormat, MAX_DEVICE_FRAMES};
use crate::engine::AudioError;
use crate::mixer::Mixer;

pub struct CpalOutput {
    device: cpal::Device,
    config: cpal::StreamConfig,
    sample_format: cpal::SampleFormat,
    name: String,
    stream: Option<cpal::Stream>,
}

fn err(e: impl std::fmt::Display) -> AudioError {
    AudioError::Backend(e.to_string())
}

impl CpalOutput {
    /// Opens the default output device of the default host.
    pub fn open_default() -> Result<Self, AudioError> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or_else(|| AudioError::Backend("no output device".into()))?;
        let supported = device.default_output_config().map_err(err)?;
        let name = device.description().map(|d| d.to_string()).unwrap_or_else(|_| "default".into());
        Ok(CpalOutput {
            name: format!("cpal/{:?}: {name}", host.id()),
            sample_format: supported.sample_format(),
            config: supported.config(),
            device,
            stream: None,
        })
    }

    fn build<T>(&self, mut mixer: Mixer) -> Result<cpal::Stream, AudioError>
    where
        T: SizedSample + FromSample<f32> + Send + 'static,
    {
        let ch = self.config.channels as usize;
        let mut scratch = vec![0.0f32; MAX_DEVICE_FRAMES * ch];
        self.device
            .build_output_stream::<T, _, _>(
                self.config,
                move |out: &mut [T], _info| {
                    for chunk in out.chunks_mut(MAX_DEVICE_FRAMES * ch) {
                        let s = &mut scratch[..chunk.len()];
                        mixer.render(s, ch);
                        for (o, &x) in chunk.iter_mut().zip(s.iter()) {
                            *o = T::from_sample(x);
                        }
                    }
                },
                |e| eprintln!("retro-audio: cpal stream error: {e}"),
                None,
            )
            .map_err(err)
    }
}

impl AudioOutput for CpalOutput {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn format(&self) -> DeviceFormat {
        DeviceFormat { sample_rate: self.config.sample_rate, channels: self.config.channels }
    }
    fn start(&mut self, mixer: Mixer) -> Result<(), AudioError> {
        let stream = match self.sample_format {
            cpal::SampleFormat::F32 => self.build::<f32>(mixer)?,
            cpal::SampleFormat::I16 => self.build::<i16>(mixer)?,
            cpal::SampleFormat::U16 => self.build::<u16>(mixer)?,
            cpal::SampleFormat::I32 => self.build::<i32>(mixer)?,
            cpal::SampleFormat::U8 => self.build::<u8>(mixer)?,
            f => return Err(AudioError::Backend(format!("unsupported device sample format {f:?}"))),
        };
        stream.play().map_err(err)?;
        self.stream = Some(stream);
        Ok(())
    }
    fn stop(&mut self) {
        self.stream = None;
    }
}
