//! Jump buffer. The jump is chosen by the characters' level-data state scripts through the
//! script VM's pad test, which reads the default pad word (held & ~(previous & edge mask)) of the character's slot; a
//! press made in the air or on the landing tick is lost because the landing mode tests it only from the next tick.
//! The buffer re-presents an unconsumed jump press (bit 0x40) in that word for up to N ticks while the character is on
//! the floor, as BBLIT's input-layer hold: after the pad update, before the character update. Held words are never
//! touched. Modern on, Original off (REGRANWICH_JUMP_BUFFER = on | off | <ticks 0..10>).
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// The jump bit of the logical pad word (physical Cross by the default remap table).
pub const JUMP: u16 = 0x40;
/// BBLIT's own buffer length (logic ticks; 30 per second, as Time Busters).
pub const DEFAULT_TICKS: u32 = 4;
/// Actions at or above this are internal (0x20000000: animation-end mode advance), not a choice of the scripts.
const INTERNAL_ACTION: u32 = 0x1000_0000;

static TICKS: AtomicU32 = AtomicU32::new(0);
pub fn configure(ticks: u32) { TICKS.store(ticks.min(10), Relaxed); }
pub fn ticks() -> u32 { TICKS.load(Relaxed) }
/// The setting: None = the preset (Modern DEFAULT_TICKS, else off), "on" = DEFAULT_TICKS, "off" = 0, a number = ticks.
pub fn from_env(v: Option<&str>, preset: &str) -> u32 {
    match v {
        Some("on") => DEFAULT_TICKS,
        Some("off") => 0,
        Some(x) => x.parse::<u32>().map(|n| n.min(10)).unwrap_or(0),
        None => if preset == "modern" { DEFAULT_TICKS } else { 0 },
    }
}

/// One pad slot's buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Slot { press: Option<u32>, injected: bool, jumping: bool }

/// What the previous tick did for the slot's character, and the state at the start of this tick.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tick {
    pub now: u32,
    /// the pad word already holds a fresh jump press this tick (the game handles it natively)
    pub fresh: bool,
    /// the character is on the floor or on an object (status bits 0x2 / 0x8)
    pub grounded: bool,
    /// the character's jump bit (status bit 0x1; set for the whole jump, so only its rise means a launch)
    pub jump_bit: bool,
    /// the scripts chose an action for the character during the previous tick
    pub acted_prev: bool,
    /// the game is not driving the character (pause, demo, level load, no character)
    pub idle: bool,
}

/// The pure step: the slot's next state and whether to present the jump bit this tick.
pub fn step(s: Slot, t: Tick, n: u32) -> (Slot, bool) {
    let mut s = s;
    let launched = t.jump_bit && !s.jumping;
    s.jumping = t.jump_bit;
    // consumed last tick: by the native press on its own tick, or by a presented press, or a jump has started
    if let Some(p) = s.press {
        if t.acted_prev && (s.injected || p + 1 == t.now) || launched { s.press = None; }
    }
    s.injected = false;
    if t.idle || n == 0 { return (Slot { jumping: s.jumping, ..Slot::default() }, false); }
    if t.fresh { s.press = Some(t.now); return (s, false); }
    match s.press {
        Some(p) if t.now - p > n => { s.press = None; (s, false) }
        Some(_) if t.grounded => { s.injected = true; (s, true) }
        _ => (s, false),
    }
}

thread_local! {
    static SLOTS: std::cell::RefCell<[Slot; 2]> = const { std::cell::RefCell::new([Slot { press: None, injected: false, jumping: false }; 2]) };
    static ACTED: std::cell::RefCell<[bool; 2]> = const { std::cell::RefCell::new([false; 2]) };
}
const CHARS: [u32; 2] = [0x4d236c, 0x4d2368];   // slot 0: the hero, slot 1: the partner

/// 0x44d990 entry (object, action): a script-chosen action for a slotted character.
pub fn action_entry(mem: &a2m_gen_runtime::mem::Mem, args: &[u32]) {
    if ticks() == 0 { return; }
    let (o, a) = (args.first().copied().unwrap_or(0), args.get(1).copied().unwrap_or(0));
    if o == 0 || a >= INTERNAL_ACTION { return; }
    for (k, p) in CHARS.iter().enumerate() {
        if mem.u32(*p) == o { ACTED.with(|x| x.borrow_mut()[k] = true); }
    }
}

/// 0x401960 entry (right after the pad update 0x4615b0, before the characters' update): apply the buffer.
pub fn after_pad_update(mem: &mut a2m_gen_runtime::mem::Mem, now: u32) {
    let n = ticks();
    if n == 0 { return; }
    let g = mem.u32(0x639b30);
    let level_busy = mem.u32(0x4d593a) & 0xffff != 0 || mem.u8(0x4d2378) != 0 || mem.u8(0x4d0358) != 0;
    let paused = mem.u8(0x4d24a9) != 0 || (g != 0 && mem.u8(g + 0x8a) != 0);
    for k in 0..2 {
        let o = mem.u32(CHARS[k]);
        let word = g.wrapping_add(8 + 0x28 * k as u32);
        let f20 = if o != 0 { mem.u32(o + 0x20) } else { 0 };
        let t = Tick {
            now,
            fresh: g != 0 && mem.u16(word) & JUMP != 0,
            grounded: f20 & 0xa != 0,
            jump_bit: f20 & 1 != 0,
            acted_prev: ACTED.with(|x| std::mem::take(&mut x.borrow_mut()[k])),
            idle: g == 0 || o == 0 || level_busy || paused,
        };
        let inject = SLOTS.with(|s| { let mut s = s.borrow_mut(); let (ns, i) = step(s[k], t, n); s[k] = ns; i });
        if inject {
            // the first of each press, in the log: a replay with the buffer on proves something only where it was used
            thread_local! { static LAST: std::cell::Cell<([u32; 2], u32)> = const { std::cell::Cell::new(([u32::MAX; 2], 0)) }; }
            let p = SLOTS.with(|s| s.borrow()[k].press).unwrap_or(now); let (mut last, c) = LAST.get();
            if last[k] != p { last[k] = p; LAST.set((last, c + 1)); if c < 200 { eprintln!("live: jump buffer: press of step {p} handed on at step {now} (player {})", k + 1); } }
            let w = mem.u16(word) | JUMP; mem.write_bytes(word, &w.to_le_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn t(now: u32) -> Tick { Tick { now, grounded: true, ..Default::default() } }

    #[test]
    fn press_on_the_ground_is_native() {
        // pressed at 10 on the ground: the game jumps at once (an action at 10), nothing is presented later
        let (s, i) = step(Slot::default(), Tick { fresh: true, ..t(10) }, 4);
        assert!(!i);
        let (s, i) = step(s, Tick { acted_prev: true, jump_bit: true, grounded: false, ..t(11) }, 4);
        assert!(!i && s.press.is_none());
    }

    #[test]
    fn press_in_the_air_jumps_on_landing() {
        // pressed at 10 in the air (no action), lands at 12: presented at 12, consumed by the action it led to
        let air = Tick { grounded: false, ..t(10) };
        let (s, i) = step(Slot::default(), Tick { fresh: true, ..air }, 4);
        assert!(!i);
        let (s, i) = step(s, Tick { grounded: false, ..t(11) }, 4);
        assert!(!i && s.press == Some(10));
        let (s, i) = step(s, t(12), 4);
        assert!(i);
        let (s, i) = step(s, Tick { acted_prev: true, ..t(13) }, 4);
        assert!(!i && s.press.is_none());
    }

    #[test]
    fn press_during_a_jump_survives_the_jump_bit() {
        // the trace case (igjump1 + an extra press at 2779): in a jump (bit 0x1 set since the launch), press at 2779,
        // landing at 2782 clears the bit: presented from 2782 on
        let mut s = Slot::default();
        for now in 2760..2779 { s = step(s, Tick { jump_bit: true, grounded: false, ..t(now) }, 4).0; }
        let (s, i) = step(s, Tick { fresh: true, jump_bit: true, grounded: false, ..t(2779) }, 4);
        assert!(!i);
        let (s, i) = step(s, Tick { jump_bit: true, grounded: false, ..t(2780) }, 4);
        assert!(!i && s.press == Some(2779));
        let (s, _) = step(s, Tick { jump_bit: true, grounded: false, ..t(2781) }, 4);
        let (s, i) = step(s, t(2782), 4);
        assert!(i);
        let (s, i) = step(s, Tick { acted_prev: true, jump_bit: true, grounded: false, ..t(2783) }, 4);
        assert!(!i && s.press.is_none());
    }

    #[test]
    fn expires_after_n_ticks() {
        let (mut s, _) = step(Slot::default(), Tick { fresh: true, grounded: false, ..t(10) }, 4);
        for now in 11..=14 { s = step(s, Tick { grounded: false, ..t(now) }, 4).0; }
        let (s, i) = step(s, t(15), 4);
        assert!(!i && s.press.is_none());
    }

    #[test]
    fn presented_until_used_within_the_window() {
        // landing mode without a jump test for a tick: the press stays presented (no action yet) until expiry
        let (s, _) = step(Slot::default(), Tick { fresh: true, grounded: false, ..t(10) }, 4);
        let (s, i1) = step(s, t(11), 4);
        let (s, i2) = step(s, t(12), 4);
        assert!(i1 && i2);
        let (s, i3) = step(s, Tick { acted_prev: true, ..t(13) }, 4);
        assert!(!i3 && s.press.is_none());
    }

    #[test]
    fn idle_and_off_clear() {
        let (s, _) = step(Slot::default(), Tick { fresh: true, grounded: false, ..t(10) }, 4);
        let (s, i) = step(s, Tick { idle: true, ..t(11) }, 4);
        assert!(!i && s.press.is_none());
        let (s, i) = step(Slot::default(), Tick { fresh: true, ..t(10) }, 0);
        assert!(!i && s == Slot::default());
    }

    #[test]
    fn setting() {
        assert_eq!(from_env(None, "modern"), DEFAULT_TICKS);
        assert_eq!(from_env(None, "original"), 0);
        assert_eq!(from_env(Some("off"), "modern"), 0);
        assert_eq!(from_env(Some("6"), "original"), 6);
        assert_eq!(from_env(Some("99"), "original"), 10);
    }
}
