//! Second pad: a second pad plays player 2. The original knows one joystick, always player 1's, but both players
//! have a pad record of the same form: the record builder 0x40e710 resets both and fills player 1's from the joystick, then 0x40e0c0 adds the
//! keys. Here player 2's record is filled from the second pad at 0x40e0c0's entry, as 0x40e710 fills player 1's (same button map). Only in
//! the two-player game; without a second pad the record stays as the game left it (keyboard). REGRANWICH_PAD2, Modern on, Original off.
//! Hand-written.
use crate::livejoy::{Latch, LiveJoy, Reading, JOYSTATE_BYTES};
use a2m_gen_runtime::mem::Mem;
use retro_sdl::gamepad::{BACK, EAST, START};
use std::sync::{atomic::{AtomicBool, Ordering::Relaxed}, Mutex};

pub const KEYS: u32 = 0x40e0c0;   // the hook point
const TAKE: u32 = 0x461100;       // the game takes the two records, keyboard included, player 1's first
const RECORD_1: u32 = 0x4d096c;   // pointer to player 1's record
const RECORD: u32 = 0x4d0974;     // pointer to player 2's record
const GAME: u32 = 0x639b30;       // pointer; byte +0xa4 bit 0x10 = two-player game
const MAP: u32 = 0x639b80;        // 12 x button number of each slot (the game's joystick set-up)
const BITS: u32 = 0x488704;       // 12 x pad bit of each slot

pub fn from_env(v: Option<&str>, preset: &str) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()).as_deref() { None => Ok(preset == "modern"), Some("on" | "1") => Ok(true), Some("off" | "0") => Ok(false), Some(x) => Err(format!("REGRANWICH_PAD2={x}: on or off")) }
}
pub fn two_player(mem: &Mem) -> bool { let g = mem.u32(GAME); g != 0 && mem.u8(g + 0xa4) & 0x10 != 0 }

/// The pad record 0x40e710 builds from a joystick state: type 0x73, sticks, buttons active low.
pub fn record(state: &[u8; JOYSTATE_BYTES], map: &[u8; 12], bits: &[u16; 12]) -> [u8; 8] {
    let axis = |o: usize| (i32::from_le_bytes(state[o..o + 4].try_into().unwrap()).wrapping_add(0x80) as u32).min(0xff);
    let (x, y) = (axis(0), axis(4));
    let (mut b2, mut b3) = (0u8, 0u8);
    for n in 0..12u8 {
        if state[0x30 + n as usize] == 0 { continue; }
        for j in 0..12 {
            if map[j] != n { continue; }
            // slots 8 and 9 count only with a bit below 0x100; 10 and 11 set the other byte
            if j < 8 || (j < 10 && bits[j] < 0x100) { b3 |= bits[j] as u8; } else if j >= 10 { b2 |= bits[j] as u8; }
        }
    }
    if x < 0x10 { b2 |= 0x80; }
    if x > 200 { b2 |= 0x20; }
    if y < 0x10 { b2 |= 0x10; }
    if y > 200 { b2 |= 0x40; }
    [0, 0x73, !b2, !b3, 0x7f, 0x7f, x as u8, y as u8]
}

/// Start pauses and B goes back in menus, as player 1's do (there by the keys Escape and F4, which are player 1's alone; liveinput.rs `start_esc`)
static MENU_KEYS: AtomicBool = AtomicBool::new(false);
pub fn configure_menu(on: bool) { MENU_KEYS.store(on, Relaxed); }
/// The original's record has a Start of its own for each player, and the game says who paused by whose it is ("player 1 paused", "player 2 paused": 0x4014c0). So Start
/// and Back are the record's Start; and while the game is paused B is its Triangle, "previous menu", not its Circle; the press that closes the menu
/// stays the menu's until B is let go (`held`, as for player 1: livejoy.rs `menu_back`). Buttons active low.
fn menu_keys(rec: &mut [u8; 8], r: &Reading, menu: u8, held: &mut bool) {
    if r.buttons[START] || r.buttons[BACK] { rec[2] &= !0x08; }
    let (back, hide) = crate::livejoy::menu_back(true, menu, r.buttons[EAST], *held); *held = hide;
    if hide { rec[3] |= 0x20; } if back { rec[3] &= !0x10; }
}

struct Second { joy: Option<LiveJoy>, latch: Latch, reading: Option<Reading>, /** the pad was there and was pulled out */ lost: bool, /** B is held since it was the menu's "back" */ held: bool }
static SECOND: Mutex<Second> = Mutex::new(Second { joy: None, latch: Latch::OFF, reading: None, lost: false, held: false });

/// Once per poll: the second pad's reading and what was pressed; `joy` = player 1's joystick with the ranges the game set. Returns the reading
/// with short presses kept.
pub fn feed(joy: Option<&LiveJoy>, latch: bool, mut rd: Option<Reading>, pressed: u32, now_us: u64) -> Option<Reading> {
    let mut s = SECOND.lock().unwrap();
    s.joy = joy.cloned(); s.latch.on = latch;
    s.latch.feed(&mut rd, pressed, now_us);
    s.lost = rd.is_none() && (s.lost || s.reading.is_some()); s.reading = rd; rd
}

/// A menu listens only to the player who paused. Player 2 may have done so, or the game for them because their pad was pulled out, and then nobody with a pad could go on:
/// so without that pad, while a menu is open, player 1's input is player 2's as well (player 2's keys still count).
fn stand_in(mem: &mut Mem) {
    let (one, two) = (mem.u32(RECORD_1), mem.u32(RECORD));
    if one == 0 || two == 0 || !crate::livejoy::menu_open(mem.u8(crate::livejoy::PAUSED)) || !two_player(mem) || !SECOND.lock().unwrap().lost { return; }
    let mut v: [u8; 8] = std::array::from_fn(|i| mem.u8(one + i as u32)); v[2] &= mem.u8(two + 2); v[3] &= mem.u8(two + 3); mem.write_bytes(two, &v);
}

/// 0x40e0c0's entry: player 2's record from the second pad.
pub fn on_entry(mem: &mut Mem, f: u32) {
    if f == TAKE && MENU_KEYS.load(Relaxed) { stand_in(mem); }
    if f != KEYS { return; }
    let mut s = SECOND.lock().unwrap();
    let (Some(joy), Some(rd)) = (s.joy.clone(), s.reading) else { return };
    let rec = mem.u32(RECORD);
    if rec == 0 || !two_player(mem) { return; }
    let map = std::array::from_fn(|i| mem.u8(MAP + i as u32)); let bits = std::array::from_fn(|i| mem.u16(BITS + 2 * i as u32));
    let mut v = record(&joy.state(Some(&rd)), &map, &bits); if MENU_KEYS.load(Relaxed) { menu_keys(&mut v, &rd, mem.u8(crate::livejoy::PAUSED), &mut s.held); }
    mem.write_bytes(rec, &v);
    s.latch.read();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::livejoy::{DIPROP_DEADZONE, DIPROP_RANGE};
    const BITS_V: [u16; 12] = [0x40, 0x80, 0x20, 0x04, 0x08, 0x10, 0x01, 0x02, 0x100, 0x800, 0, 0];
    fn joy() -> LiveJoy { let mut j = LiveJoy::new(); for o in [0, 4] { j.set_property(DIPROP_RANGE, o, 1, -127, 128); j.set_property(DIPROP_DEADZONE, o, 1, 2000, 0); } j }
    #[test]
    fn record_as_the_game_builds_it() {
        let map = std::array::from_fn(|i| i as u8);
        let rec = |r: &Reading| record(&joy().state(Some(r)), &map, &BITS_V);
        assert_eq!(rec(&Reading::default()), [0, 0x73, 0xff, 0xff, 0x7f, 0x7f, 0x80, 0x80]);
        let mut r = Reading::default(); r.buttons[0] = true; r.axes[0] = i16::MAX; r.axes[1] = i16::MIN; r.axes[5] = i16::MAX;
        assert_eq!(rec(&r), [0, 0x73, !0x30, !0x42, 0x7f, 0x7f, 0xff, 0x01]);   // Cross and R2, right and up; 128 + 128 is capped at 255
        let mut r = Reading::default(); r.buttons[4] = true; assert_eq!(rec(&r)[2..4], [0xff, 0xff]);   // Back: slot 8's bit does not fit a byte
    }
    #[test]
    fn start_and_back_are_player_twos_own() {
        let idle = [0u8, 0x73, 0xff, 0xff, 0x7f, 0x7f, 0x80, 0x80]; let with = |b: usize, menu: u8, from: [u8; 8]| { let mut r = Reading::default(); r.buttons[b] = true; let mut v = from; menu_keys(&mut v, &r, menu, &mut false); (v[2], v[3]) };
        assert_eq!((with(START, 0, idle), with(BACK, 1, idle)), ((!0x08, 0xff), (!0x08, 0xff)));
        let circle = [0, 0x73, 0xff, !0x20, 0x7f, 0x7f, 0x80, 0x80]; assert_eq!((with(EAST, 0, circle), with(EAST, 1, circle), with(EAST, 2, circle)), ((0xff, !0x20), (0xff, !0x10), (0xff, !0x10)));
        assert_eq!(with(0, 1, idle), (0xff, 0xff));
        // the press that closes the menu is not the game's Circle until B is let go
        let mut held = false; let mut r = Reading::default(); r.buttons[EAST] = true; let mut go = |menu: u8, r: &Reading| { let mut v = if r.buttons[EAST] { circle } else { idle }; menu_keys(&mut v, r, menu, &mut held); v[3] };
        assert_eq!([go(3, &r), go(0, &r), go(0, &Reading::default()), go(0, &r)], [!0x10, 0xff, 0xff, !0x20]);
    }
    #[test]
    fn only_in_the_two_player_game() {
        let mut m = Mem::default(); for p in [0x4d0000u32, 0x4d2000, 0x639000, 0x488000, 0x700000] { m.add(p, vec![0u8; 0x1000]); }
        m.set_u32(RECORD, 0x700100); m.set_u32(GAME, 0x700200); for i in 0..12 { m.write_bytes(MAP + i, &[i as u8]); m.set_u16(BITS + 2 * i, BITS_V[i as usize]); }
        let idle = [0u8, 0x41, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]; m.write_bytes(0x700100, &idle);
        let get = |m: &Mem| std::array::from_fn::<u8, 8, _>(|i| m.u8(0x700100 + i as u32));
        let j = joy(); let up = Reading::default();
        feed(Some(&j), true, Some(up), 1, 0); on_entry(&mut m, KEYS); assert_eq!(get(&m), idle, "one player: untouched");
        m.write_bytes(0x7002a4, &[0x10]);
        on_entry(&mut m, 0x40e710); assert_eq!(get(&m), idle);
        on_entry(&mut m, KEYS); assert_eq!(get(&m)[1..4], [0x73, 0xff, !0x40], "a short press counts");
        feed(Some(&j), true, Some(up), 0, 1000); on_entry(&mut m, KEYS); assert_eq!(get(&m)[3], 0xff, "for one read");
        m.write_bytes(0x700100, &idle); feed(Some(&j), true, None, 0, 2000); on_entry(&mut m, KEYS); assert_eq!(get(&m), idle, "no pad: keyboard");
        // pulled out while a menu is open: player 1's Start is player 2's too, and player 2's keys count; not in the game, not with the pad back
        m.set_u32(RECORD_1, 0x700140); m.write_bytes(0x700140, &[0, 0x73, !0x08, 0xff, 1, 2, 3, 4]); let mine = [0u8, 0x41, 0xff, !0x40, 0xff, 0xff, 0xff, 0xff]; MENU_KEYS.store(true, Relaxed);
        let mut take = |m: &mut Mem, menu: u8| { m.write_bytes(0x700100, &mine); m.write_bytes(crate::livejoy::PAUSED, &[menu]); on_entry(m, TAKE); get(m) };
        assert_eq!((take(&mut m, 0), take(&mut m, 1)), (mine, [0, 0x73, !0x08, !0x40, 1, 2, 3, 4]));
        feed(Some(&j), true, Some(up), 0, 3000); assert_eq!(take(&mut m, 1), mine); MENU_KEYS.store(false, Relaxed);
        feed(None, false, None, 0, 0); SECOND.lock().unwrap().lost = false;
    }
}
