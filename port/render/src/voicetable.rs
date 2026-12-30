//! Voices: does the game run out of voices? Its sound requests (0x407080, flag bit 0 = start) take the first free one of 24
//! slots at 0x63b740 (28 bytes each, bit 15 of the first word = used) and are dropped without a word when all are used.
//! Counts only, reads only; one line at the end of a run.
use sim::mem::Mem;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub const REQUEST: u32 = 0x407080;
const TABLE: u32 = 0x63b740;
const SLOTS: u32 = 24;

static STARTS: AtomicU32 = AtomicU32::new(0);
static MOST: AtomicU32 = AtomicU32::new(0);
static DROPPED: AtomicU32 = AtomicU32::new(0);

/// 0x407080's entry; args[2] = the flags.
pub fn request(mem: &Mem, args: &[u32]) {
    if args.get(2).copied().unwrap_or(0) & 1 == 0 { return; }
    // REGRANWICH_DIAG_VOICES=1 (diagnostic): every request with its step
    if crate::env_set!("REGRANWICH_DIAG_VOICES") { eprintln!("voice request at step {:?}: {:x?}", crate::calllog::step_now(), args); }
    let used = count((0..SLOTS).map(|i| mem.u32(TABLE + 28 * i) as u16));
    STARTS.fetch_add(1, Relaxed);
    MOST.fetch_max(used, Relaxed);
    if used == SLOTS && DROPPED.fetch_add(1, Relaxed) == 0 { eprintln!("voices: all {SLOTS} slots used at step {:?}: a sound is dropped", crate::calllog::step_now()); }
}

/// The buffer (its object) and the volume of one of the game's sounds that is as loud everywhere, as 0x42ae60 starts it: the sound's 12
/// bytes at 0x63afa0 name its sample in the table 0x5dabc4 (bank * 16 + number), that one its ten equal buffers at 0x5e14a0; the volume
/// follows from the sample's, the sound's and the game's own setting (0x639b30 -> +0x97). For the menu sounds of the port's own pages (menu.rs).
pub fn sound(mem: &Mem, id: u32) -> Option<(u32, i32)> {
    let e = (0..mem.u16(0x63b73a) as u32).map(|i| 0x63afa0 + 12 * i).find(|&e| mem.u16(e) as u32 == id)?;
    if mem.u16(e + 4) & 0x402 != 2 { return None; }
    let s = 0x5dabc4 + 8 * (mem.u8(e + 2) as u32 * 16 + mem.u8(e + 3) as u32);
    let sample = mem.u16(s) as u32; if sample >= 0x80 { return None; }
    let buffers = mem.u32(0x5e14a0 + 4 * sample); if buffers == 0 { return None; }
    let set = mem.u8(mem.u32(0x639b30) + 0x97) as i32;
    let level = (mem.u8(s + 4) as i32 * 100 / 0x7f) * scale(set, crate::image::usa()) / 100;
    Some((mem.u32(buffers), if set == 0 { -10000 } else { ((mem.u8(e + 6) as i32 * level / 0x7f - 100) * 30).min(0) }))
}

/// the game's own setting as the program uses it: of 128 in the European one, as it is in the USA one
fn scale(set: i32, usa: bool) -> i32 { if usa { set } else { set * 100 >> 7 } }

fn count(flags: impl Iterator<Item = u16>) -> u32 { flags.filter(|f| f & 0x8000 != 0).count() as u32 }

pub fn summary() {
    eprintln!("voices: {} sounds requested, at most {} of {SLOTS} slots already used, {} dropped", STARTS.load(Relaxed), MOST.load(Relaxed), DROPPED.load(Relaxed));
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_setting_by_edition() { assert_eq!((super::scale(128, false), super::scale(64, false), super::scale(64, true), super::scale(0, true)), (100, 50, 64, 0)); }
    #[test]
    fn used_slots() { assert_eq!(super::count([0x8001, 0x8004, 0x0004, 0, 0x8000].into_iter()), 3); }
}
