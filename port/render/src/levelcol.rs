//! Bright level colours (trial): the PC's level data holds the
//! PS1's colours x 7 / 5 rounded down, but a colour with a channel that would pass 255 was left unscaled as a whole, so the brightest corners
//! are drawn too dark. REGRANWICH_BRIGHT_COLORS=on gives them the factor they missed. Live only, off in every preset.
//!
//! The rule uses the PC data alone: x 7 / 5 rounded down never gives 7n + 3 or 7n + 6, so a colour with a channel above 182 and such a value is
//! unscaled for certain. The others cannot be told apart and stay. It holds for every surface, also those without a picture on the PS1 (sky, plain
//! ground: other factors before this step, but the same step): corrected they match the PS1 disc to 1 in 255.
//!
//! Drawing only: the entry hooks of the game's converters (0x41f190 four corners, 0x41f300 three; raw surface, converted surface) note the
//! corners, glColor3fv takes the noted ones. Game memory is only read.
use a2m_gen_runtime::mem::Mem;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub const QUAD: u32 = 0x41f190;
pub const TRI: u32 = 0x41f300;
/// the game's surface drawers that multiply the colour (screen fade 0x4883e0, the surface's own +0x70): their only argument is the surface
pub const FADED: [u32; 6] = [0x4234d0, 0x423790, 0x423990, 0x423ba0, 0x423d50, 0x423f10];
/// the start of a tick's drawing list: the game's surface memory (from *0x639934 up to *0x639b2c) starts over. Scenery is converted once, at the
/// level's load, into its own buffer and stays noted until something else is converted there
pub const START: u32 = 0x401960;
const FACTOR: f32 = 7.0 / 5.0;

static ON: AtomicBool = AtomicBool::new(false);
pub fn configure(on: bool) { ON.store(on, Relaxed); }
pub fn on() -> bool { ON.load(Relaxed) }
pub fn from_env(v: Option<&str>) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()).as_deref() { None | Some("off" | "0") => Ok(false), Some("on" | "1") => Ok(true), Some(x) => Err(format!("REGRANWICH_BRIGHT_COLORS={x}: on or off")) }
}

/// Left unscaled for certain: a channel above 182 (x 7 / 5 passes 255) and a value x 7 / 5 rounded down never gives.
pub fn unscaled(c: [u8; 3]) -> bool { c.iter().any(|v| *v > 182) && c.iter().any(|v| matches!(v % 7, 3 | 6)) }

#[derive(Default)]
struct State {
    /// corner colours (address in the converted surface) to correct, with the bits expected there
    corners: HashMap<u32, [u32; 3]>,
    /// surfaces noted since the last START
    recent: Vec<u32>,
    quads: HashSet<u32>, tris: HashSet<u32>,
    drawn: u64, seen: BTreeMap<(u32, [u8; 3]), u64>,
}
thread_local! { static ST: RefCell<State> = RefCell::new(State::default()); }
// the surface one of FADED is drawing (address, corners); gone as soon as any other game function starts
thread_local! { static NOW: Cell<Option<(u32, u32)>> = const { Cell::new(None) }; }

fn offsets(four: bool) -> &'static [u32] { if four { &[0x34, 0x40, 0x4c, 0x58] } else { &[0x28, 0x34, 0x40] } }

/// The runner's entry hook.
pub fn enter(mem: &Mem, f: u32, args: &[u32]) {
    NOW.with(|n| n.set(None));
    if f == START {
        let (from, to) = (mem.u32(0x639934), mem.u32(0x639b2c));
        ST.with(|s| { let mut s = s.borrow_mut();
            for p in std::mem::take(&mut s.recent) { if (from..to).contains(&p) { s.quads.remove(&p); s.tris.remove(&p); for four in [true, false] { for o in offsets(four) { s.corners.remove(&(p + o)); } } } } });
        return;
    }
    if FADED.contains(&f) {
        let Some(&p) = args.first() else { return };
        NOW.with(|n| n.set(ST.with(|s| { let s = s.borrow(); if s.quads.contains(&p) { Some((p, 4)) } else if s.tris.contains(&p) { Some((p, 3)) } else { None } })));
        return;
    }
    if f != QUAD && f != TRI { return; }
    let (Some(&raw), Some(&surf)) = (args.first(), args.get(1)) else { return };
    let (four, table) = (f == QUAD, mem.u32(0x4d1e8c));
    let gouraud = mem.u8(raw) & 0x10 != 0;
    ST.with(|s| { let mut s = s.borrow_mut();
        let mut any = false;
        for (k, o) in offsets(four).iter().enumerate() {
            let at = raw + 4 + if gouraud { 4 * k as u32 } else { 0 };
            let c = [mem.u8(at), mem.u8(at + 1), mem.u8(at + 2)];
            if unscaled(c) { any = true; s.corners.insert(surf + o, c.map(|v| mem.u32(table + 4 * v as u32))); } else { s.corners.remove(&(surf + o)); }
        }
        if any { s.recent.push(surf); }
        let (a, b) = if four { (true, false) } else { (false, true) };
        if any && a { s.quads.insert(surf); } else { s.quads.remove(&surf); }
        if any && b { s.tris.insert(surf); } else { s.tris.remove(&surf); }
    });
}

/// The colour to draw with: `p` the game's pointer (glColor3fv; None = glColor4f, see-through surfaces), `c` the colour, `tex` the bound texture.
pub fn color(mem: &Mem, p: Option<u32>, c: [f32; 3], tex: u32) -> [f32; 3] {
    ST.with(|s| { let mut s = s.borrow_mut();
        let bits = c.map(f32::to_bits);
        let hit = if p.is_some_and(|p| s.corners.get(&p) == Some(&bits)) { Some(bits) } else if let Some((surf, n)) = NOW.with(Cell::get) {
            // a faded surface: the drawer hands over its own product; find the corner it belongs to
            let k = [0x4883e0, 0x4883e4, 0x4883e8].map(|a| f32::from_bits(mem.u32(a)));
            let own = f32::from_bits(mem.u32(surf + if n == 4 { 0x70 } else { 0x58 }));
            offsets(n == 4).iter().filter_map(|o| s.corners.get(&(surf + o))).copied()
                .find(|b| (0..3).all(|i| (f32::from_bits(b[i]) * k[i] * own - c[i]).abs() < 1e-5))
        } else { None };
        let Some(b) = hit else { return c };
        s.drawn += 1; *s.seen.entry((tex, b.map(|v| (f32::from_bits(v) * 255.0).round() as u8))).or_insert(0) += 1;
        c.map(|v| v * FACTOR) })
}

/// The run's report: corners drawn corrected, the colours by texture.
pub fn report() -> String {
    ST.with(|s| { let s = s.borrow(); let mut l: Vec<_> = s.seen.iter().collect(); l.sort_by_key(|x| std::cmp::Reverse(*x.1));
        let mut r = format!("bright colours: {} corners drawn corrected, {} different (texture, colour)", s.drawn, l.len());
        for ((t, c), n) in l.iter().take(40) { r += &format!("\nbright colours: tex {t} {c:?} x {n}"); } r })
}

#[cfg(test)]
mod tests {
    use super::*;
    /// one quad: corner 0 unscaled, corner 1 scaled; raw at 0x1000, surface at 0x2000, table at 0x3000
    fn quad() -> Mem { sim::init_runtime();
        let mut m = Mem::default(); m.add(0x1000, vec![0; 0x4000]); m.add(0x400000, vec![0; 0x240000]);
        m.set_u32(0x4d1e8c, 0x3000); for i in 0..256u32 { m.set_u32(0x3000 + 4 * i, (i as f32 * 0.003921569).to_bits()); }
        m.set_u8(0x1000, 0x3c); for (k, c) in [[200u8, 193, 255], [210, 100, 70], [0; 3], [0; 3]].iter().enumerate() { for j in 0..3 { m.set_u8(0x1004 + 4 * k as u32 + j as u32, c[j]); } }
        for a in [0x4883e0, 0x4883e4, 0x4883e8] { m.set_u32(a, 0.5f32.to_bits()); } m.set_u32(0x2070, 1f32.to_bits());
        m
    }
    #[test]
    fn corners_plain_and_faded() {
        let m = quad(); let t = |c: [u8; 3]| c.map(|v| v as f32 * 0.003921569);
        enter(&m, START, &[]); enter(&m, QUAD, &[0x1000, 0x2000]);
        let (a, b) = (t([200, 193, 255]), t([210, 100, 70]));
        assert_eq!(color(&m, Some(0x2034), a, 9), a.map(|v| v * FACTOR));
        assert_eq!(color(&m, Some(0x2040), b, 9), b, "a scaled corner stays");
        assert_eq!(color(&m, Some(0x5000), a, 9), a, "not a level surface");
        let h = a.map(|v| v * 0.5);
        assert_eq!(color(&m, None, h, 9), h, "no surface being drawn");
        enter(&m, FADED[4], &[0x2000]); assert_eq!(color(&m, None, h, 9), h.map(|v| v * FACTOR));
        enter(&m, 0x424cb0, &[]); assert_eq!(color(&m, None, h, 9), h, "another function runs");
        enter(&m, START, &[]); assert_eq!(color(&m, Some(0x2034), a, 9), a.map(|v| v * FACTOR), "scenery converted at the load stays");
        let mut m = m; m.set_u32(0x639934, 0x2000); m.set_u32(0x639b2c, 0x2074); enter(&m, QUAD, &[0x1000, 0x2000]);
        enter(&m, START, &[]); assert_eq!(color(&m, Some(0x2034), a, 9), a, "the tick's own surfaces go");
    }
    #[test]
    fn setting_is_off_unless_asked() {
        assert_eq!(from_env(None), Ok(false)); assert_eq!(from_env(Some("on")), Ok(true)); assert_eq!(from_env(Some("off")), Ok(false)); assert!(from_env(Some("x")).is_err());
    }
    #[test]
    fn no_scaled_colour_is_ever_taken() {
        // every value the conversion can give (0..=182 x 7 / 5) in every channel pair: never recognised
        let v: Vec<u8> = (0..=182u32).map(|p| (p * 7 / 5) as u8).collect();
        for &a in &v { for &b in &v { assert!(!unscaled([a, b, v[0]]) && !unscaled([v[182], a, b])); } }
    }
    #[test]
    fn unscaled_colours() {
        assert!(unscaled([200, 193, 255]));
        assert!(!unscaled([207, 186, 88]), "ambiguous: stays");
        assert!(!unscaled([171, 100, 10]), "no channel above 182");
    }
}
