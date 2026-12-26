//! Rumble and auto-pause on unplug (Modern).
//!
//! The PC exe still runs the PS1's actuator logic: 0x461100 (pad decode) and the actuator update 0x460e10 it calls ask the
//! PadInfoMode stub 0x40fc30, which answers 0 ("no DualShock"), so 0x460e10 wipes each port's record (base 0x4d2782,
//! stride 10: +1 small ticks, +2 large ticks, +3 strength, +4 fade, +5 small out, +6 large out, +7 var index). With rumble
//! on, the host answers 7 inside 0x461100 for the live pad's port only, so the game's own code counts the pulses down
//! and zeroes them in pause, demo and transitions; the host only reads +5 / +6 and drives the motors.
//!
//! Auto-pause: the PS1 injects Start when a pad stops answering for 4 reads in a level (0x461100's no-answer branch).
//! On the pad -> unplugged transition the host clears the record's answer byte (+1) for exactly 4 0x461100 calls of
//! that port, once; the game's own conditions (not paused, not demo, level) decide. One shot instead of the PS1's
//! repeated retry, because the keyboard takes over on the PC.
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

static RUMBLE: AtomicBool = AtomicBool::new(false);
static AUTOPAUSE: AtomicBool = AtomicBool::new(false);
static CONNECTED: [AtomicBool; 2] = [const { AtomicBool::new(false) }; 2];
/// The port 0x461100 is decoding (its second argument), set at its entry.
static PORT_IN: AtomicU32 = AtomicU32::new(u32::MAX);
/// 0x461100 calls left with the answer byte cleared (auto-pause).
static SILENT: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
/// Port 0 = player 1's pad, port 1 = player 2's (second pad).
fn port_in() -> Option<usize> { let p = PORT_IN.load(Relaxed); (p < 2).then_some(p as usize) }
const REC: u32 = 0x4d2782;
const ANSWER_DUALSHOCK: u32 = 7;
const REARM_US: u64 = 100_000;
const PULSE_MS: u32 = 250;

/// Only live, non-scripted runs turn these on; everywhere else the stub answers 0 as the original.
pub fn configure(rumble: bool, autopause: bool) { RUMBLE.store(rumble, Relaxed); AUTOPAUSE.store(autopause, Relaxed); }
pub fn switch_rumble(on: bool) { RUMBLE.store(on, Relaxed); }
pub fn switch_autopause(on: bool) { AUTOPAUSE.store(on, Relaxed); }
/// The setting: "on" / "off", else the preset (Modern on, Original off).
pub fn from_env(v: Option<&str>, preset: &str) -> bool {
    match v { Some("1") | Some("on") => true, Some("0") | Some("off") => false, _ => preset == "modern" }
}

/// The host answer of 0x40fc30 (PadInfoMode / PadSetActAlign stub).
pub fn answer(inside_decode: bool) -> u32 {
    let ok = RUMBLE.load(Relaxed) && inside_decode && port_in().is_some_and(|p| CONNECTED[p].load(Relaxed));
    if ok { ANSWER_DUALSHOCK } else { 0 }
}

/// REGRANWICH_DIAG_RUMBLE=1 (diagnostic): player 1 has a pad that rumbles, also in a step-clocked run: the game then shows its vibration row
pub fn diag_pad() { RUMBLE.store(true, Relaxed); CONNECTED[0].store(true, Relaxed); }

/// 0x461100 entry: args = (record pointer, port, 6).
pub fn decode_entry(mem: &mut a2m_gen_runtime::mem::Mem, args: &[u32]) {
    let port = args.get(1).copied().unwrap_or(u32::MAX) & 0xffff;
    PORT_IN.store(port, Relaxed);
    if port < 2 && SILENT[port as usize].load(Relaxed) > 0 {
        SILENT[port as usize].fetch_sub(1, Relaxed);
        if let Some(rec) = args.first() { mem.write_bytes(rec + 1, &[0]); }
    }
}

/// Motor state the host keeps between pumps.
#[derive(Default)]
pub struct Motors { last: (u8, u8), armed_us: u64, was_connected: bool }

/// What to send to the pad this pump: Some((low, high, ms)) or None (nothing changes).
pub fn motor_command(m: &mut Motors, small: u8, large: u8, frozen: bool, now_us: u64) -> Option<(f32, f32, u32)> {
    let (s, l) = if frozen || !RUMBLE.load(Relaxed) { (0, 0) } else { (small, large) };
    let changed = (s, l) != m.last;
    let rearm = (s, l) != (0, 0) && now_us.saturating_sub(m.armed_us) >= REARM_US;
    if !changed && !rearm { return None; }
    m.last = (s, l);
    m.armed_us = now_us;
    if (s, l) == (0, 0) { return Some((0.0, 0.0, 0)); }
    Some((l as f32 / 255.0, if s != 0 { 1.0 } else { 0.0 }, PULSE_MS))
}

/// Live pump: the pad's connection (auto-pause on the transition) and the motor command from the game's record. `plugged`: the pad is there; `used`: and
/// the game plays with it (player 2's pad stays plugged when a two-player game ends: that is no unplugging).
pub fn pump(m: &mut Motors, mem: &a2m_gen_runtime::mem::Mem, port: usize, plugged: bool, used: bool, now_us: u64) -> Option<(f32, f32, u32)> {
    let connected = plugged && used;
    CONNECTED[port].store(connected, Relaxed);
    if m.was_connected && !plugged && AUTOPAUSE.load(Relaxed) { SILENT[port].store(4, Relaxed); }
    if plugged { SILENT[port].store(0, Relaxed); }   // back before the game asked: no pause any more
    m.was_connected = plugged;
    let base = REC + 10 * port as u32;
    // 0x4615b0 skips 0x461100 while one of these is set, so the outputs would freeze: stop the motors there
    let frozen = mem.u32(0x4d593a) != 0 || mem.u8(0x4d2378) != 0 || mem.u8(0x4d0358) != 0;
    motor_command(m, mem.u8(base + 5), mem.u8(base + 6), frozen || !connected, now_us)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_pulled_plug_pauses() {
        AUTOPAUSE.store(true, Relaxed); let mut m = Motors::default(); let mut mem = a2m_gen_runtime::mem::Mem::default(); mem.add(0x4d0000, vec![0; 0x6000]);
        let silent = || SILENT[1].load(Relaxed);
        pump(&mut m, &mem, 1, true, true, 0); pump(&mut m, &mem, 1, true, false, 1); assert_eq!(silent(), 0, "the two-player game ended, the pad is still there");
        pump(&mut m, &mem, 1, false, false, 2); assert_eq!(silent(), 4); pump(&mut m, &mem, 1, true, true, 3); assert_eq!(silent(), 0, "plugged in again");
        pump(&mut m, &mem, 1, false, false, 4); assert_eq!(silent(), 4); SILENT[1].store(0, Relaxed);
    }
    #[test]
    fn test_motor_command() {
        RUMBLE.store(true, Relaxed);
        let mut m = Motors::default();
        assert_eq!(motor_command(&mut m, 0, 0, false, 0), None);
        assert_eq!(motor_command(&mut m, 0, 255, false, 1000), Some((1.0, 0.0, PULSE_MS)));
        assert_eq!(motor_command(&mut m, 0, 255, false, 50_000), None);
        assert_eq!(motor_command(&mut m, 0, 255, false, 101_000), Some((1.0, 0.0, PULSE_MS)));
        assert_eq!(motor_command(&mut m, 1, 255, true, 102_000), Some((0.0, 0.0, 0)));
        assert_eq!(motor_command(&mut m, 1, 0, false, 103_000), Some((0.0, 1.0, PULSE_MS)));
        assert_eq!(motor_command(&mut m, 0, 0, false, 104_000), Some((0.0, 0.0, 0)));
        assert_eq!(motor_command(&mut m, 0, 0, false, 900_000), None);
    }
}
