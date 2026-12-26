//! The shared test set: the rules alone, then per position law. StepLaw's expected values are
//! reNowhere's V1 expectations (sim/src/dsmodel.rs tests); UsLaw's are computed by hand in the comments.
use super::*;

const ALL: u32 = CTRLFREQUENCY | CTRLPAN | CTRLVOLUME;

// ---- the rules (no law) ----

#[test]
fn version_names() {
    assert_eq!(Version::default(), Version::V1);
    assert_eq!(Version::V1.name(), "v1");
    assert_eq!(Version::parse("v1   (comment)"), Some(Version::V1));
    assert_eq!(Version::parse("v0"), None);
}

#[test]
fn status_play_stop_flags() {
    let mut b = Buf::new(0x1000, 44100, 4, ALL, false);
    assert_eq!(b.status(), 0);
    assert_eq!(b.play(DSBPLAY_LOOPING), PlayEffect::Started);
    assert_eq!(b.status(), 5);
    assert_eq!(b.play(0), PlayEffect::FlagsOnly);
    assert_eq!(b.status(), 1);
    b.stop();
    assert_eq!(b.status(), 0, "a stopped buffer is 0, also after a looping play");
    // settle: only a playing one-shot that ended
    b.play(DSBPLAY_LOOPING);
    assert!(!b.settle(true), "a looping buffer never ends");
    b.play(0);
    assert!(!b.settle(false));
    assert!(b.settle(true));
    assert_eq!(b.status(), 0);
}

#[test]
fn set_pos_rules() {
    let b = Buf::new(0x1000, 44100, 4, ALL, false);
    assert_eq!(b.set_pos(0x1000), Err(Err { hr: E_INVALIDARG, kind: ErrKind::SetPosPastEnd }));
    assert_eq!(b.set_pos(0x103), Ok(0x100), "aligned down to the block");
    assert_eq!(b.set_pos(0xffc), Ok(0xffc));
}

#[test]
fn freq_pan_volume_rules() {
    let mut b = Buf::new(0x1000, 22050, 4, ALL, false);
    assert_eq!(b.set_freq(0), Ok(()));
    assert_eq!(b.freq(), 22050, "0 = the format's rate");
    assert_eq!(b.set_freq(50).unwrap_err().kind, ErrKind::FreqOutOfRange);
    assert_eq!(b.set_freq(200_001).unwrap_err().hr, DSERR_INVALIDPARAM);
    assert_eq!(b.set_freq(44100), Ok(()));
    assert_eq!((b.freq(), b.eff_freq()), (44100, 44100));
    assert_eq!(b.check_pan(20_000).unwrap_err().kind, ErrKind::PanOutOfRange);
    assert_eq!(b.check_pan(-10_000), Ok(()));
    assert_eq!(b.check_volume(1).unwrap_err().kind, ErrKind::VolumeOutOfRange);
    assert_eq!(b.check_volume(-10_000), Ok(()));
    let mut n = Buf::new(0x1000, 22050, 4, 0, false);
    assert_eq!(n.set_freq(22050).unwrap_err(), Err { hr: DSERR_CONTROLUNAVAIL, kind: ErrKind::FreqNoControl });
    assert_eq!(n.check_pan(0).unwrap_err().kind, ErrKind::PanNoControl);
    assert_eq!(n.check_pan(20_000).unwrap_err().kind, ErrKind::PanOutOfRange, "the range is checked first");
    assert_eq!(n.check_volume(-100).unwrap_err().kind, ErrKind::VolumeNoControl);
    let mut p = Buf::new(0x1000, 22050, 4, ALL, true);
    assert_eq!(p.set_freq(22050).unwrap_err().kind, ErrKind::FreqNoControl, "the primary buffer has no frequency");
}

#[test]
fn write_cursor_and_lock_rules() {
    let b = Buf::new(0x1000, 44100, 4, ALL, false);
    assert_eq!(b.write_cursor(0x100, 0), 0x100, "lead 0 (reNowhere)");
    assert_eq!(b.write_cursor(0xffc, 8), 4, "a lead wraps");
    assert_eq!(b.lock(0, 0xff0, 0x20, 0), Ok((0xff0, 0x10, 0x10)), "the wrap split");
    assert_eq!(b.lock(0, 0, 0x1001, 0).unwrap_err().kind, ErrKind::LockTooLarge);
    assert_eq!(b.lock(0, 0x1000, 4, 0).unwrap_err().kind, ErrKind::LockOffsetPastEnd);
    assert_eq!(b.lock(0, 0x10, 0, 0), Ok((0x10, 0, 0)), "0 bytes is fine");
    assert_eq!(b.lock(0x200, 0x10, 4, DSBLOCK_FROMWRITECURSOR), Ok((0x200, 4, 0)), "from the write cursor");
    assert_eq!(b.lock(0, 0x800, 4, DSBLOCK_ENTIREBUFFER), Ok((0x800, 0x800, 0x800)), "entire buffer from the offset");
}

// ---- StepLaw (reNowhere's V1 expectations) ----

fn step() -> StepBuf { StepBuf::new(0x1000, 44100, 4, ALL, false) }

#[test]
fn step_play_stop_status_cursor() {
    let mut x = step();
    assert_eq!(x.status(), 0);
    let c = x.cursor(0, 100);
    x.play(0, c, 1);
    assert_eq!(x.status(), 5);
    // 44100 * 4 / 30 = 5880 bytes per step, 3 steps
    assert_eq!(x.cursor(300, 100), (3 * 5880) % 0x1000);
    let cur = x.cursor(300, 100);
    x.stop(cur);
    assert_eq!(x.cursor(400, 100), cur, "stop keeps the position");
    assert_eq!(x.status(), 0);
    let c = x.cursor(400, 100);
    x.play(400, c, 0);
    assert_eq!((x.law.play_start(), x.law.start_pos(), x.buf.looping()), (400, cur, false), "restart");
    let c = x.cursor(500, 100);
    x.play(500, c, 1);
    assert_eq!((x.law.play_start(), x.buf.looping()), (400, true), "flags only");
}

#[test]
fn step_one_shot_end() {
    // 7448 bytes at 15592 Hz mono 16-bit = 7.165 steps
    let mut x = StepBuf::new(7448, 15592, 2, CTRLFREQUENCY, false);
    x.play(0, 0, 0);
    assert_eq!(x.status(), 1);
    assert!(x.ended(7166, 1000), "past the exact length");
    assert!(!x.ended(7165, 1000), "before it");
    assert!(x.settle(9000, 1000));
    assert_eq!((x.buf.playing(), x.law.start_pos(), x.status()), (false, 0, 0), "ended one-shot");
}

#[test]
fn step_set_pos_freq() {
    let mut x = step();
    assert_eq!(x.set_pos(10, 0x1003).unwrap_err().hr, E_INVALIDARG);
    assert_eq!(x.law.start_pos(), 0, "a refused call changes nothing");
    assert_eq!(x.set_pos(10, 0x103), Ok(()));
    assert_eq!((x.law.start_pos(), x.law.play_start()), (0x100, 10));
    assert_eq!(x.set_freq(0), Ok(()));
    assert_eq!(x.cursor(0, 100), x.law.start_pos());
    // SetFrequency does not rebase under the step law: the new rate applies from play_start
    let c = x.cursor(10, 100);
    x.play(10, c, 1);
    // one step: 0x100 + 5880 = 6136, wraps at 0x1000: 2040
    assert_eq!(x.cursor(110, 100), 2040);
    assert_eq!(x.set_freq(22050), Ok(()));
    // 22050 * 4 / 30 = 2940 per step, counted from play_start 10: 2 steps at 210
    assert_eq!(x.cursor(210, 100), (0x100 + 2 * 2940) % 0x1000);
    assert_eq!(x.lock(0x10, 0, 0, 0x20, DSBLOCK_FROMWRITECURSOR), Ok((0x10, 0x20, 0)), "lead 0: write = play");
}

// ---- UsLaw (hand-computed) ----

// 22050 Hz, 16-bit stereo: align 4, 88200 bytes per second; 2 s ring = 176400 bytes
fn ring() -> UsBuf { UsBuf::new(176_400, 22_050, 4, ALL, false) }

#[test]
fn us_looping_position() {
    let mut b = ring();
    b.play(1_000_000, DSBPLAY_LOOPING);
    assert_eq!(b.cursor(1_000_000), 0);
    // 0.5 s: 0.5 * 88200 = 44100 bytes (a multiple of 4)
    assert_eq!(b.cursor(1_500_000), 44_100);
    // 33333 us: 33333 * 88200 / 1e6 = 2939.97 -> 2939 -> aligned down to 4: 2936
    assert_eq!(b.cursor(1_033_333), 2_936);
    // 2.5 s: 220500 bytes, wraps at 176400 -> 44100
    assert_eq!(b.cursor(3_500_000), 44_100);
    assert_eq!(b.status(3_500_000), 5);
    // a host lead of 30 ms: 0.03 * 88200 = 2646 -> aligned 2644 (passed in by the host)
    assert_eq!(b.cursors(1_500_000, 2_644), (44_100, 46_744));
}

#[test]
fn us_one_shot_end() {
    // 8820 bytes = 0.1 s
    let mut b = UsBuf::new(8_820, 22_050, 4, ALL, false);
    b.play(0, 0);
    assert_eq!(b.status(50_000), 1);
    // 0.05 s: 4410 bytes -> aligned 4408
    assert_eq!(b.cursor(50_000), 4_408);
    // at 0.1 s the position reaches 8820 = the length: ended, stopped, position 0
    assert_eq!(b.status(100_000), 0);
    assert_eq!(b.cursors(200_000, 0).0, 0);
    // starts again from 0
    b.play(300_000, 0);
    assert_eq!((b.cursor(300_000), b.status(300_000)), (0, 1));
    // 99999 us: 99999 * 88200 / 1e6 = 8819.9 -> 8819 -> 8816: still playing
    assert_eq!(b.status(300_000 + 99_999), 1);
}

#[test]
fn us_stop_setpos_setfreq_rebase() {
    let mut b = ring();
    b.play(0, DSBPLAY_LOOPING);
    b.stop(500_000);
    // 0.5 s = 44100, then stopped: stays
    assert_eq!((b.cursor(900_000), b.status(900_000)), (44_100, 0));
    assert_eq!(b.set_pos(900_000, 1_001), Ok(()));
    assert_eq!(b.cursor(900_000), 1_000, "aligned down");
    b.play(1_000_000, DSBPLAY_LOOPING);
    // 0.1 s = 8820
    assert_eq!(b.cursor(1_100_000), 1_000 + 8_820);
    // SetFrequency rebases under this law: 44100 Hz = 176400 bytes per second from 1.1 s; 0.1 s = 17640
    assert_eq!(b.set_freq(1_100_000, 44_100), Ok(()));
    assert_eq!(b.cursor(1_200_000), 1_000 + 8_820 + 17_640);
    // refused calls change nothing (V1 refuses what clocklaw clamped)
    assert_eq!(b.set_pos(1_200_000, 176_400).unwrap_err().kind, ErrKind::SetPosPastEnd);
    assert_eq!(b.set_freq(1_200_000, 50).unwrap_err().kind, ErrKind::FreqOutOfRange);
    assert_eq!(b.cursor(1_300_000), 1_000 + 8_820 + 2 * 17_640);
}

#[test]
fn us_play_flags_change_rebases() {
    let mut b = UsBuf::new(8_820, 22_050, 4, ALL, false);
    b.play(0, DSBPLAY_LOOPING);
    // 0.15 s = 13230 bytes -> wraps at 8820: 4410 -> aligned 4408
    assert_eq!(b.cursor(150_000), 4_408);
    // now a one-shot from the position reached: it ends at 8820, i.e. 4412 bytes later = 50022.6 us
    b.play(150_000, 0);
    assert_eq!(b.cursor(150_000), 4_408);
    assert_eq!(b.status(150_000 + 50_000), 1);
    assert_eq!(b.status(150_000 + 50_100), 0);
}
