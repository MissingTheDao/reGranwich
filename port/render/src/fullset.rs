//! Full models at every distance (Modern; REGRANWICH_FULL_MODELS): the original swaps an object's meshes for a coarser set past +0x121 / +0x122 (x 256, level in +0x120),
//! mostly well inside the distance it is drawn at. The coarse coin is two crossed cards, a coarse carrot hangs on the part that flies about, enemies lose hands and feet.
//!
//! Picture only: at the entry of the objects' draw 0x465130 the objects at a coarser level get level 0 from the game's own 0x469320; at the entry of what follows it,
//! 0x451370, they get every word back, and the parts the original would have drawn get their placement in the world, which its draw keeps (0x405820). The level itself is
//! never touched. The parts a coarse set hides are moved on with the others, so level 0 has its right pose at any time.
use a2m_gen_runtime::mem::Mem;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static ON: AtomicBool = AtomicBool::new(false);
pub fn configure(on: bool) { ON.store(on, Relaxed); }
pub fn on() -> bool { ON.load(Relaxed) }
pub fn from_env(v: Option<&str>, preset: &str) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()).as_deref() { None => Ok(preset == "modern"), Some("on" | "1") => Ok(true), Some("off" | "0") => Ok(false), Some(x) => Err(format!("REGRANWICH_FULL_MODELS={x}: on or off")) }
}

/// a part: its words +4 .. +0xc (flags, placement, mesh), and the placement's (own matrix, the one in the world, the parent)
struct Part { at: u32, words: [u32; 3], place: [u32; 19] }
/// `was`, `gave`: the object's words +4 and +0x84 before the swap and after it; `root`: its own placement (+0xa0), the parent of the parts'
struct Object { at: u32, was: [u32; 2], gave: [u32; 2], root: [u32; 19], parts: Vec<Part> }
thread_local! { static SWAPPED: RefCell<Vec<Object>> = const { RefCell::new(Vec::new()) }; static COUNT: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) }; }
/// objects swapped so far, and steps with any (for the log at the end)
pub fn count() -> (u64, u64) { COUNT.get() }

const PARTS: usize = 256;
fn own(mem: &Mem, o: u32) -> [u32; 2] { [mem.u32(o + 4), mem.u32(o + 0x84)] }
fn save(mem: &Mem, o: u32) -> Object {
    let mut parts = Vec::new(); let mut p = mem.u32(o + 0x9c);
    while p != 0 && parts.len() < PARTS { let x = mem.u32(p + 8); parts.push(Part { at: p, words: std::array::from_fn(|i| mem.u32(p + 4 + 4 * i as u32)), place: std::array::from_fn(|i| if x != 0 { mem.u32(x + 4 * i as u32) } else { 0 }) }); p = mem.u32(p); }
    Object { at: o, was: own(mem, o), gave: [0; 2], root: std::array::from_fn(|i| mem.u32(o + 0xa0 + 4 * i as u32)), parts }
}
fn restore(mem: &mut Mem, o: &Object) {
    for (i, a) in [4u32, 0x84].into_iter().enumerate() { if mem.u32(o.at + a) == o.gave[i] { mem.set_u32(o.at + a, o.was[i]); } }
    for (i, w) in o.root.iter().enumerate() { mem.set_u32(o.at + 0xa0 + 4 * i as u32, *w); }
    for p in &o.parts { for (i, w) in p.words.iter().enumerate() { mem.set_u32(p.at + 4 + 4 * i as u32, *w); } if p.words[1] != 0 { for (i, w) in p.place.iter().enumerate() { mem.set_u32(p.words[1] + 4 * i as u32, *w); } } }
}
/// One the draw 0x465130 will draw with its parts' meshes, at a coarser level.
fn coarse(mem: &Mem, o: u32) -> bool {
    mem.u8(o + 0x120) != 0 && mem.u8(o + 0x31) == 14 && mem.u8(o + 0x24) & 4 == 0 && mem.u32(o + 0x9c) != 0 && mem.u32(o + 0x10) & 0x200000 == 0 && mem.u32(o + 0xc) & 0x2000008 == 0 && !matches!(mem.i16(o + 0x14c), 0xf6 | 0x4f)
}
/// the part is drawn as a mesh by 0x469aa0 / it is one of the other kinds, which draw in ways of their own
fn mesh(flags: u16) -> bool { flags & 8 == 0 && flags & 6 != 0 && flags & 0x8000 == 0 }
fn other(flags: u16) -> bool { flags & 0xe == 0 && flags & 0x71 != 0 }

/// the scratch area 0x469320 works in (as the list builder gives it), kept as it was
fn with_scratch(mem: &mut Mem, f: impl FnOnce(&mut Mem, u32)) {
    let at = mem.u32(0x639a00) + 0x13c; let n = 0x70 / 4 + PARTS as u32;
    let old: Vec<u32> = (0..n).map(|i| mem.u32(at + 4 * i)).collect(); f(mem, at);
    for (i, w) in old.into_iter().enumerate() { if mem.u32(at + 4 * i as u32) != w { mem.set_u32(at + 4 * i as u32, w); } }
}

/// The entry of 0x465130.
pub fn put(mem: &mut Mem) {
    if !on() { return; }
    take(mem);
    let list: Vec<u32> = crate::farobj::active(mem).into_iter().filter(|&o| coarse(mem, o)).collect();
    if list.is_empty() { return; }
    let mut v = Vec::with_capacity(list.len());
    crate::farobj::quietly(|| with_scratch(mem, |mem, scratch| for o in list {
        let mut s = save(mem, o); if s.parts.len() >= PARTS || s.parts.iter().any(|p| other((p.words[0] >> 16) as u16)) { continue; }
        sim::gen::f_00469320(mem, &sim::Sim::default(), &mut sim::stub_host::StubHost, o as i32, 0, 0, 0, scratch);
        s.gave = own(mem, o);
        if s.parts.iter().any(|p| other(mem.u16(p.at + 6))) { restore(mem, &s); } else { v.push(s); }
    }));
    COUNT.with(|c| { let (a, b) = c.get(); c.set((a + v.len() as u64, b + 1)); });
    SWAPPED.with(|s| *s.borrow_mut() = v);
}
/// The entry of 0x451370, right behind it.
pub fn take(mem: &mut Mem) {
    let v = SWAPPED.with(|s| std::mem::take(&mut *s.borrow_mut())); if v.is_empty() { return; }
    crate::farobj::quietly(|| with_scratch(mem, |mem, scratch| for o in &v {
        restore(mem, o);
        for p in &o.parts { if mesh((p.words[0] >> 16) as u16) { mem.set_u32(o.at + 0xa0, 0); sim::gen::f_00405820(mem, &sim::Sim::default(), &mut sim::stub_host::StubHost, p.words[1], scratch, scratch + 0x40); } }
    }));
}
/// A copy's object at level 0 (the far objects).
pub fn give(mem: &mut Mem, ctx: &sim::Sim, host: &mut dyn sim::OutsideB, o: u32, scratch: u32) { if mem.u8(o + 0x120) != 0 { sim::gen::f_00469320(mem, ctx, host, o as i32, 0, 0, 0, scratch); } }

#[cfg(test)]
mod tests {
    use super::*;
    const O: u32 = 0x70_0000; const A: u32 = 0x70_1000; const X: u32 = 0x70_2000;
    fn world() -> Mem {
        let mut m = Mem::default(); m.add(O, vec![0u8; 0x4000]);
        m.write_bytes(O + 0x31, &[14]); m.write_bytes(O + 0x120, &[1]); m.set_u32(O + 0x9c, A); m.set_u32(O + 4, 0x11); m.set_u32(O + 0x84, 0x22);
        for i in 0..2 { let p = A + 0x40 * i; m.set_u32(p, if i == 0 { A + 0x40 } else { 0 }); m.set_u32(p + 4, [0x0004_0001, 0x0008_0001][i as usize]); m.set_u32(p + 8, X + 0x80 * i); m.set_u32(p + 12, 0x500 + i); for k in 0..19 { m.set_u32(X + 0x80 * i + 4 * k, 100 * i + k); } }
        m
    }
    #[test]
    fn every_word_comes_back() {
        sim::init_runtime();
        let mut m = world(); let before: Vec<u32> = (0..0x1000).map(|i| m.u32(O + 4 * i)).collect(); assert!(coarse(&m, O));
        let mut s = save(&m, O); assert_eq!(s.parts.len(), 2);
        m.set_u32(O + 4, 0x31); m.set_u32(O + 0x84, 0); m.set_u32(O + 0xa0, 9); m.set_u32(O + 0xc4, 9); for p in [A, A + 0x40] { m.set_u16(p + 6, 4); m.set_u32(p + 12, 0x900); m.set_u32(m.u32(p + 8), 0); m.set_u32(m.u32(p + 8) + 0x24, 7); }
        s.gave = own(&m, O); restore(&mut m, &s); assert_eq!((0..0x1000).map(|i| m.u32(O + 4 * i)).collect::<Vec<_>>(), before);
        // what the draw itself changed in the object meanwhile stays
        m.set_u32(O + 4, 0x77); restore(&mut m, &s); assert_eq!(m.u32(O + 4), 0x77);
    }
    #[test]
    fn only_what_the_draw_takes_at_a_coarser_level() {
        sim::init_runtime();
        for (at, v) in [(0x120u32, 0u8), (0x31, 7), (0x24, 4), (0xc, 8)] { let mut m = world(); m.write_bytes(O + at, &[v]); assert!(!coarse(&m, O), "{at:#x}"); }
        let mut m = world(); m.set_u16(O + 0x14c, 0xf6); assert!(!coarse(&m, O));
        assert_eq!([4u16, 2, 8, 0x8004, 0xc, 0x40].map(mesh), [true, true, false, false, false, false]); assert_eq!([0x40u16, 0x20, 1, 4, 8, 0].map(other), [true, true, true, false, false, false]);
    }
    #[test]
    fn the_setting() { assert_eq!((from_env(None, "modern"), from_env(None, "original"), from_env(Some("off"), "modern")), (Ok(true), Ok(false), Ok(false))); assert!(from_env(Some("x"), "modern").is_err()); }
}
