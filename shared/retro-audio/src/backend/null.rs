//! Null device: a thread renders and discards audio in real time (headless servers, CI, or a
//! machine without sound hardware). Keeps voices progressing and finishing like a real device.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{AudioOutput, DeviceFormat};
use crate::engine::AudioError;
use crate::mixer::Mixer;

pub struct NullOutput {
    format: DeviceFormat,
    period_frames: usize,
    run: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl NullOutput {
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        NullOutput {
            format: DeviceFormat { sample_rate, channels: channels.max(1) },
            period_frames: (sample_rate as usize / 100).max(64), // 10 ms
            run: Arc::new(AtomicBool::new(false)),
            thread: None,
        }
    }
}

impl AudioOutput for NullOutput {
    fn name(&self) -> String {
        "null".into()
    }
    fn format(&self) -> DeviceFormat {
        self.format
    }
    fn start(&mut self, mut mixer: Mixer) -> Result<(), AudioError> {
        self.stop();
        self.run.store(true, Ordering::Release);
        let run = self.run.clone();
        let ch = self.format.channels as usize;
        let n = self.period_frames;
        let period = Duration::from_secs_f64(n as f64 / self.format.sample_rate as f64);
        let t = std::thread::Builder::new()
            .name("retro-audio-null".into())
            .spawn(move || {
                let mut buf = vec![0.0f32; n * ch];
                let mut next = Instant::now();
                while run.load(Ordering::Acquire) {
                    mixer.render(&mut buf, ch);
                    next += period;
                    if let Some(d) = next.checked_duration_since(Instant::now()) {
                        std::thread::sleep(d);
                    }
                }
            })
            .map_err(|e| AudioError::Backend(e.to_string()))?;
        self.thread = Some(t);
        Ok(())
    }
    fn stop(&mut self) {
        self.run.store(false, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for NullOutput {
    fn drop(&mut self) {
        self.stop();
    }
}
