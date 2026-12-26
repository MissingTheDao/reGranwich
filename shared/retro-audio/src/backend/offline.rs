//! Offline "device": renders on demand into memory. Deterministic; used by tests and tools.

use super::{AudioOutput, DeviceFormat};
use crate::engine::AudioError;
use crate::mixer::Mixer;

pub struct OfflineOutput {
    format: DeviceFormat,
    mixer: Option<Mixer>,
}

impl OfflineOutput {
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        OfflineOutput { format: DeviceFormat { sample_rate, channels: channels.max(1) }, mixer: None }
    }
    /// Renders `frames` frames (interleaved). Silence if not started.
    pub fn render(&mut self, frames: usize) -> Vec<f32> {
        let ch = self.format.channels as usize;
        let mut out = vec![0.0; frames * ch];
        if let Some(m) = self.mixer.as_mut() {
            m.render(&mut out, ch);
        }
        out
    }
    pub fn mixer_mut(&mut self) -> Option<&mut Mixer> {
        self.mixer.as_mut()
    }
}

impl AudioOutput for OfflineOutput {
    fn name(&self) -> String {
        "offline".into()
    }
    fn format(&self) -> DeviceFormat {
        self.format
    }
    fn start(&mut self, mixer: Mixer) -> Result<(), AudioError> {
        self.mixer = Some(mixer);
        Ok(())
    }
    fn stop(&mut self) {
        self.mixer = None;
    }
}
