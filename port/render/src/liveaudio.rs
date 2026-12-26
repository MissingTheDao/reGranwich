//! The live run's audio thread (playable build): an SDL3 output through
//! retro-audio playing one endless stream, whose refill mixes the DirectSound mirror (a2m-dsmix) at the time the block
//! will be heard. The time comes from the live clock's epoch (never a call into the clock). Game-agnostic.
use std::sync::mpsc;

/// Frames queued ahead in the stream ring (also the estimate of when a refilled block is heard).
const RING_FRAMES: usize = 2048;

/// Starts the audio thread; returns the event channel for the DirectSound host. `epoch`, `start_us`: the live clock's
/// (Clock::live_epoch). Err when no audio device opens (the run continues silent).
pub fn start(epoch: std::time::Instant, start_us: u64) -> Result<mpsc::Sender<Vec<a2m_dsmix::Event>>, String> {
    let (tx, rx) = mpsc::channel::<Vec<a2m_dsmix::Event>>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, String>>();
    std::thread::Builder::new().name("live-audio".into()).spawn(move || {
        use retro_audio::backend::{AudioOutput, Sdl3Output};
        let mut out = match Sdl3Output::open_default() { Ok(o) => o, Err(e) => { let _ = ready_tx.send(Err(format!("{e:?}"))); return; } };
        let rate = out.format().sample_rate;
        let (mut engine, mixer) = retro_audio::Engine::new(retro_audio::EngineConfig { sample_rate: rate, ..Default::default() });
        if let Err(e) = out.start(mixer) { let _ = ready_tx.send(Err(format!("{e:?}"))); return; }
        let mut mirror = a2m_dsmix::Mirror::new(rate);
        let ahead_us = RING_FRAMES as u64 * 1_000_000 / rate.max(1) as u64;
        let (mut resyncs, mut worst) = (0u32, 0u64);
        let (mut peak, mut mixed) = (0.0f32, 0u64);
        // clipping (seen once: 5 s at full scale): samples at the mixer's clamp and the longest run
        // of consecutive clamped frames (a2m-dsmix saturates as DirectSound does)
        let (mut clipped, mut run, mut longest) = (0u64, 0u64, 0u64);
        let mut last = std::time::Instant::now();
        let source = move |buf: &mut [f32]| -> usize {
            let gap = last.elapsed().as_millis(); last = std::time::Instant::now();
            if gap > 200 && mixed > 0 { eprintln!("live-audio: the sound thread had no turn for {gap} ms"); }
            while let Ok(batch) = rx.try_recv() { for e in batch { mirror.apply(e); } }
            let now = start_us + epoch.elapsed().as_micros() as u64 + ahead_us;
            let st = mirror.mix(now, buf);
            // audible proof (2026-12-06): the peak output level, logged every 5 s of mixed audio
            peak = buf.iter().fold(peak, |m, x| m.max(x.abs()));
            for fr in buf[..st_len(buf)].chunks(2) {
                if fr.iter().any(|x| *x >= a2m_dsmix::FULL_SCALE || *x <= -1.0) { clipped += 1; run += 1; longest = longest.max(run); } else { run = 0; }
            }
            mixed += (buf.len() / 2) as u64;
            if mixed >= 5 * rate as u64 {
                if clipped > 0 { eprintln!("live-audio: peak {peak:.4} over the last 5 s; clipped frames {clipped}, longest run {longest} ({:.2} ms)", longest as f64 * 1000.0 / rate as f64); }
                else if !crate::playtimes::on() { eprintln!("live-audio: peak {peak:.4} over the last 5 s"); }
                peak = 0.0; mixed = 0; clipped = 0; longest = 0;
            }
            if st.resyncs > 0 { resyncs += st.resyncs; eprintln!("live-audio: resync ({resyncs} so far, drift {} us)", st.max_drift_us); }
            if st.max_drift_us > worst {   // log the worst drift each time it grows by another millisecond
                if st.max_drift_us / 1000 > worst / 1000 { eprintln!("live-audio: worst drift {} us", st.max_drift_us); }
                worst = st.max_drift_us;
            }
            buf.len() / 2
        };
        if let Err(e) = engine.play_stream(source, retro_audio::Channels::Stereo, rate, RING_FRAMES, retro_audio::PlayOptions::default()) {
            let _ = ready_tx.send(Err(format!("{e:?}"))); return;
        }
        let _ = ready_tx.send(Ok(rate));
        loop { engine.update(); std::thread::sleep(std::time::Duration::from_millis(2)); }
    }).map_err(|e| e.to_string())?;
    match ready_rx.recv() {
        Ok(Ok(rate)) => { eprintln!("live-audio: SDL3 output at {rate} Hz, {RING_FRAMES} frames ahead"); Ok(tx) }
        Ok(Err(e)) => Err(e),
        Err(_) => Err("audio thread ended".into()),
    }
}

/// The stereo part of a mix buffer (whole frames).
fn st_len(buf: &[f32]) -> usize { buf.len() / 2 * 2 }
