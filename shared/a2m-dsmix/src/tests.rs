//! Offline tests of the mixer core (no device). Expected values by hand: at an equal device and buffer rate with no
//! drift the step is exactly 1.0, where the resampler passes samples through unfiltered, so the output must equal the
//! buffer's frames (at a fixed offset, the resampler's window).
use super::*;

const RATE: u32 = 22_050;
/// 441 frames at 22050 Hz = exactly 20000 us
const BLOCK: usize = 441;
const BLOCK_US: u64 = 20_000;

/// a 16-bit mono ring of `n` frames, frame i = (i % 1000 + 1) * 30 (inside i16 for every ring)
fn ring(n: usize) -> Vec<u8> { (0..n).flat_map(|i| (((i % 1000 + 1) * 30) as i16).to_le_bytes()).collect() }
fn val(i: usize, n: usize) -> f32 { (((i % n) % 1000 + 1) * 30) as f32 / 32768.0 }

fn mirror_with(n: usize, looping: bool) -> Mirror {
    let mut m = Mirror::new(RATE);
    m.apply(Event::Store { id: 1, data: ring(n) });
    let mut law = Buffer::new((n * 2) as u32, RATE, 2);
    law.play(0, looping);
    m.apply(Event::Voice { voice: 7, data_id: 1, channels: 1, bits: 16, law, volume: 0, pan: 0 });
    m
}

/// the left channel of `blocks` blocks mixed back to back from time 0 (device clock = law clock)
fn run(m: &mut Mirror, blocks: usize) -> (Vec<f32>, MixStats) {
    let (mut left, mut st) = (Vec::new(), MixStats::default());
    let mut buf = vec![0.0f32; BLOCK * 2];
    for b in 0..blocks {
        let s = m.mix(b as u64 * BLOCK_US, &mut buf);
        st.resyncs += s.resyncs; st.max_drift_us = st.max_drift_us.max(s.max_drift_us);
        left.extend(buf.chunks(2).map(|c| c[0]));
    }
    (left, st)
}

/// the offset o with out[k] == val(k + o) for every k, if one exists
fn offset(out: &[f32], n: usize) -> Option<usize> {
    (0..n).find(|&o| out.iter().enumerate().all(|(k, &x)| x == val(k + o, n)))
}

#[test]
fn gains_are_directsound_millibels() {
    assert_eq!(gains(0, 0), [1.0, 1.0]);
    let g = gains(-2000, 0);                       // -20 dB = 0.1
    assert!((g[0] - 0.1).abs() < 1e-6 && (g[1] - 0.1).abs() < 1e-6);
    let p = gains(0, 2000);                        // pan right: the left side -20 dB, the right unattenuated
    assert!((p[0] - 0.1).abs() < 1e-6 && p[1] == 1.0);
    assert_eq!(gains(-20000, 0), gains(-10000, 0)); // clamped
}

#[test]
fn a_looping_ring_wraps_exactly() {
    let n = 100;
    let mut m = mirror_with(n, true);
    let (out, st) = run(&mut m, 3);                // 1323 frames: 13 passes of the ring
    assert_eq!(st.resyncs, 0);
    let o = offset(&out, n).expect("pass-through of the ring at a fixed offset, wrap-around included");
    // the played position starts at the law cursor: frame 0 heard at time 0, up to the window's start-up frames
    assert!(o < n);
    let _ = o;
}

#[test]
fn an_unlock_mid_loop_is_heard_on_the_next_pass() {
    let n = 1000;                                  // a pass is 1000 frames, more than two blocks
    let mut m = mirror_with(n, true);
    let (first, _) = run(&mut m, 1);
    let o = offset(&first, n).expect("pass-through");
    // frames 800..810 rewritten while the ring plays near frame 441
    m.apply(Event::Write { id: 1, offset: 1600, data: (0..10).flat_map(|_| 1234i16.to_le_bytes()).collect() });
    let mut buf = vec![0.0f32; BLOCK * 2];
    let mut heard = Vec::new();
    for b in 1..4 { m.mix(b as u64 * BLOCK_US, &mut buf); heard.extend(buf.chunks(2).map(|c| c[0])); }
    // output index k (from block 1 on) plays frame (BLOCK + k + o) % n
    let new = 1234.0 / 32768.0;
    for f in 800..810 {
        let k = (f + n - (BLOCK + o) % n) % n;
        assert_eq!(heard[k], new, "frame {f}");
    }
    let k = (799 + n - (BLOCK + o) % n) % n;
    assert_eq!(heard[k], val(799, n), "untouched neighbour");
}

#[test]
fn a_game_stall_keeps_the_ring_playing() {
    let n = 500;
    let mut m = mirror_with(n, true);
    let (out, st) = run(&mut m, 100);              // 2 s with no events at all
    assert_eq!(st.resyncs, 0);
    let last = &out[out.len() - BLOCK..];
    assert!(last.iter().all(|&x| x != 0.0), "still playing after a 2 s stall");
}

#[test]
fn a_one_shot_ends_at_its_length_and_a_stopped_voice_is_silent() {
    let n = 300;
    let mut m = mirror_with(n, false);
    let (out, _) = run(&mut m, 4);                 // 1764 frames > 300
    assert!(out[..100].iter().any(|&x| x != 0.0));
    assert!(out[400..].iter().all(|&x| x == 0.0), "silent after the end");
    let mut m = mirror_with(n, true);
    let mut law = Buffer::new((n * 2) as u32, RATE, 2);
    law.play(0, true); law.stop(0);
    m.apply(Event::Voice { voice: 7, data_id: 1, channels: 1, bits: 16, law, volume: 0, pan: 0 });
    let (out, _) = run(&mut m, 2);
    assert!(out.iter().all(|&x| x == 0.0), "stopped");
}

/// The device consumes `rate_factor` x faster than the law clock: per block of BLOCK frames the law advances
/// BLOCK_US / rate_factor.
fn drift_run(rate_factor: f64, seconds: u64) -> MixStats {
    let n = 22_050;                                // a 1 s ring
    let mut m = mirror_with(n, true);
    let mut buf = vec![0.0f32; BLOCK * 2];
    let mut st = MixStats::default();
    let blocks = seconds * 1_000_000 / BLOCK_US;
    for b in 0..blocks {
        let now = (b as f64 * BLOCK_US as f64 / rate_factor) as u64;
        let s = m.mix(now, &mut buf);
        st.resyncs += s.resyncs; st.max_drift_us = st.max_drift_us.max(s.max_drift_us);
    }
    st
}

#[test]
fn small_device_drift_is_trimmed_without_resync() {
    // 0.1 % fast: inside the 0.5 % trim; the drift settles at drift = 0.001 * CORRECT_US = 500 us
    let st = drift_run(1.001, 30);
    assert_eq!(st.resyncs, 0, "{st:?}");
    assert!(st.max_drift_us < 2_000, "{st:?}");
}

#[test]
fn large_device_drift_resyncs() {
    // 2 % fast: beyond the 0.5 % trim; 1.5 % net drift reaches 40 ms in about 2.7 s
    let st = drift_run(1.02, 10);
    assert!(st.resyncs >= 1, "{st:?}");
}

/// a 16-bit mono ring of `n` frames, every frame `v`
fn flat(n: usize, v: i16) -> Vec<u8> { (0..n).flat_map(|_| v.to_le_bytes()).collect() }

/// two voices near full scale sum past it; the output saturates as DirectSound's 16-bit mix does
#[test]
fn sum_saturates_to_16_bit_full_scale() {
    for (v, want) in [(30_000i16, FULL_SCALE), (-30_000, -1.0)] {
        let mut m = Mirror::new(RATE);
        m.apply(Event::Store { id: 1, data: flat(4000, v) });
        for voice in [1u32, 2] {
            let mut law = Buffer::new(8000, RATE, 2);
            law.play(0, true);
            m.apply(Event::Voice { voice, data_id: 1, channels: 1, bits: 16, law, volume: 0, pan: 0 });
        }
        let mut buf = vec![0.0f32; BLOCK * 2];
        m.mix(0, &mut buf);
        m.mix(BLOCK_US, &mut buf);   // past the resampler's priming: every sample is the full sum 2 * v
        assert!(buf.iter().all(|&x| x == want), "v {v}: got {:?}", &buf[..4]);
    }
    // one voice below full scale passes unchanged (the clamp is not a gain)
    let mut m = mirror_with(1000, true);
    let (left, _) = run(&mut m, 3);
    assert!(left.iter().all(|&x| x.abs() < FULL_SCALE));
}

/// A silent looping voice adds nothing and is skipped; made audible again it plays from the law's position, not from where it was.
#[test]
fn silent_voice_is_skipped_and_returns_in_place() {
    assert_eq!(gains(-10_000, 0), [0.0; 2]);
    assert_eq!(gains(0, 10_000), [0.0, 1.0]);   // hard right: the left side silent
    assert!(gains(-9_999, 0)[0] > 0.0);
    let n = 20_000;
    let mut law = Buffer::new((n * 2) as u32, RATE, 2);
    law.play(0, true);
    let voice = |volume| Event::Voice { voice: 7, data_id: 1, channels: 1, bits: 16, law, volume, pan: 0 };
    let mut m = Mirror::new(RATE);
    m.apply(Event::Store { id: 1, data: ring(n) });
    m.apply(voice(-10_000));
    let mut buf = vec![1.0f32; BLOCK * 2];
    for b in 0..5 { m.mix(b * BLOCK_US, &mut buf); assert!(buf.iter().all(|&x| x == 0.0)); assert_eq!(m.voices[&7].pull, 0, "not skipped"); }
    m.apply(voice(0));
    m.mix(5 * BLOCK_US, &mut buf);
    let left: Vec<f32> = buf.chunks(2).map(|c| c[0]).collect();
    let mut audible = mirror_with(n, true);      // the same voice, never silent
    let (want, _) = run(&mut audible, 6);
    assert_eq!(left, want[5 * BLOCK..]);
}
