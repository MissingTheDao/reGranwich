//! PS1 blend modes: the see-through textures with the PS1's own colours and blend modes, REGRANWICH_PS1_BLEND=on (live only,
//! off in every preset: part of the PS1 look). The host uploads its own picture, rebuilt from the PS1 image the converter 0x42d140 gets; the game's memory is
//! only read. A picture is replaced only if the same rebuild with the game's palette gives the game's own pixels.
use a2m_gen_runtime::mem::Mem;

const TABLE: u32 = 0x4d0388;        // pointer to the texture table: 0x30 bytes each, width +0, height +4, alpha flags +9, mode +0x10, pixels +0x2c
pub const CONVERT: u32 = 0x42d440;  // (palette block = image + 0x18; texture number; flag)
pub const UPLOAD: u32 = 0x42d780;   // (texture number; level; filter): glTexImage2D of the record's pixels

/// The PS1's blend modes of a see-through polygon.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode { Half, Add, Subtract, AddQuarter }
impl Mode { pub fn of(m: u16) -> Option<Mode> { [Mode::Half, Mode::Add, Mode::Subtract, Mode::AddQuarter].get(m as usize).copied() } }

/// Whether an image is taken: it has a coloured entry. The disc's bit 15 does not matter: the PS1's loader (0x8006690c) sets it on every coloured palette entry before the upload.
pub fn wanted(raw: &[u16]) -> bool { raw.iter().any(|x| x & 0x7fff != 0) }

/// One palette entry (5 bits per channel, red lowest, bit 15 = blend) as uploaded. Channels x 8 like the game's own. Half: alpha 128 for the ordinary blend;
/// the others: the colour whole. Black is clear with or without the bit: the PS1's loader makes both 0.
pub fn rgba(m: Mode, x: u16) -> [u8; 4] {
    let c = |s: u32| ((x >> s & 31) << 3) as u8;
    let a = if x & 0x7fff == 0 { 0 } else if m == Mode::Half { 128 } else { 255 };
    [c(0), c(5), c(10), a]
}

/// A PS1 image with a palette: 4 or 8 bits per texel, size in texels.
pub struct Image<'a> { pub four: bool, pub w: u32, pub h: u32, pub texels: &'a [u8] }
/// The game's enlarging loop (0x42d140, nearest; bottom row first), positions summed as it does in single precision. None = it would take the reducing one (0x4077e0).
pub fn scaled(im: &Image, w: u32, h: u32, pal: &[[u8; 4]]) -> Option<Vec<u8>> {
    if im.w == 0 || im.h == 0 || w < im.w || h < im.h { return None; }
    let (sx, sy) = (im.w as f32 / w as f32, im.h as f32 / h as f32); let pitch = if im.four { im.w >> 1 } else { im.w };
    let mut out = Vec::with_capacity((w * h * 4) as usize); let mut y = (im.h - 1) as f32;
    for _ in 0..h {
        let row = y as i32; y -= sy; let mut x = 0f32;
        for _ in 0..w {
            let c = x as u32; x += sx;
            let b = *im.texels.get((row as u32 * pitch + if im.four { c >> 1 } else { c }) as usize)?;
            let i = if im.four { if c & 1 == 0 { b & 15 } else { b >> 4 } } else { b };
            out.extend_from_slice(pal.get(i as usize)?);
        }
    }
    Some(out)
}

/// REGRANWICH_DIAG_PS1DRAWS=<step>[,<step>] (diagnostic): the draws of those steps in order, neighbours with the same texture and state together.
struct Run { tex: u32, mode: u8, key: String, n: u32, lo: [f32; 7], hi: [f32; 7] }
thread_local! { static DRAWS: std::cell::RefCell<Vec<Run>> = const { std::cell::RefCell::new(Vec::new()) }; }
static DRAW_STEPS: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
pub fn draws_on() -> bool { !DRAW_STEPS.get_or_init(|| std::env::var("REGRANWICH_DIAG_PS1DRAWS").ok().map(|v| v.split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default()).is_empty() }
pub fn draw(tex: u32, key: String, v: &[f32], c: [f32; 4]) {
    let x = [v[0], v[1], v[2], c[0], c[1], c[2], c[3]]; let mode = blend_mode(tex);
    DRAWS.with(|d| { let mut d = d.borrow_mut(); if !d.last().is_some_and(|r| r.tex == tex && r.key == key) { d.push(Run { tex, mode, key, n: 0, lo: x, hi: x }); }
        let r = d.last_mut().unwrap(); r.n += 1; for k in 0..7 { r.lo[k] = r.lo[k].min(x[k]); r.hi[k] = r.hi[k].max(x[k]); } });
}
pub fn draws_swap(step: Option<u32>) {
    DRAWS.with(|d| { let mut d = d.borrow_mut(); if step.is_some_and(|n| DRAW_STEPS.get().is_some_and(|l| l.contains(&n))) {
        for (i, r) in d.iter().enumerate() { eprintln!("ps1draw {} {i}: tex {} mode {} {} n {} x {:.0}..{:.0} y {:.0}..{:.0} z {:.3}..{:.3} rgb {:.2} {:.2} {:.2}..{:.2} {:.2} {:.2} a {:.2}..{:.2}", step.unwrap(), r.tex, r.mode, r.key, r.n,
            r.lo[0], r.hi[0], r.lo[1], r.hi[1], r.lo[2], r.hi[2], r.lo[3], r.lo[4], r.lo[5], r.hi[3], r.hi[4], r.hi[5], r.lo[6], r.hi[6]); } } d.clear(); });
}
static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn configure(on: bool) { ON.store(on, std::sync::atomic::Ordering::Relaxed); }
pub fn on() -> bool { ON.load(std::sync::atomic::Ordering::Relaxed) }
pub fn from_env(v: Option<&str>) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()).as_deref() { None | Some("off" | "0") => Ok(false), Some("on" | "1") => Ok(true), Some(x) => Err(format!("REGRANWICH_PS1_BLEND={x}: on or off")) }
}
impl Mode {
    /// retro-gl11's blend_mode for a texture with raw colours
    pub fn gl(self) -> u8 { match self { Mode::Half => 4, Mode::Add => 5, Mode::Subtract => 6, Mode::AddQuarter => 7 } }
}
/// The blend mode by texture name, and the picture waiting for its upload (name, size, mode, RGBA). Names are reused: every upload sets or clears the mark.
#[derive(Default)]
struct Marks { mode: std::collections::HashMap<u32, Mode>, next: Option<(u32, u32, u32, Mode, Vec<u8>)>, taken: [u32; 4], refused: u32 }
thread_local! { static M: std::cell::RefCell<Marks> = std::cell::RefCell::new(Marks::default()); }
/// At glTexImage2D of level 0: the host's own picture for this texture, if one waits for exactly it.
pub fn take(name: u32, w: u32, h: u32) -> Option<Vec<u8>> {
    if no_depth() { uploaded(name); }
    if !on() { return None; }
    M.with(|m| { let mut m = m.borrow_mut(); m.mode.remove(&name); let (n, a, b, mode, px) = m.next.take()?; if (n, a, b) != (name, w, h) { return None; } m.mode.insert(name, mode); m.taken[mode as usize] += 1; Some(px) })
}
pub fn deleted(name: u32) { if no_depth() { SEE.with(|s| { s.borrow_mut().remove(&name); }); } if on() { M.with(|m| { m.borrow_mut().mode.remove(&name); }); } }
/// retro-gl11's blend_mode for a draw with this texture (0xff = the game's own blending).
pub fn blend_mode(name: u32) -> u8 { if !on() { return 0xff; } M.with(|m| m.borrow().mode.get(&name).map_or(0xff, |x| x.gl())) }
/// PS1 colour byte / 128 for a colour the game hands to GL. World: the PC's level bytes are the PS1's x GENERAL_GAIN (ps1light.rs). 2D: the PS1's own byte.
const WORLD: f32 = 255.0 / (128.0 * crate::ps1light::GENERAL_GAIN);
const FLAT: f32 = 255.0 / 128.0;
/// The PC's text box (0x4662f0 -> 0x41cb30) in PS1 terms: 0x010101 arrives as 0.15, 0x383838 as 0.25.
fn box_byte(c: f32) -> Option<f32> { if c == f32::from_bits(0x3e19999a) { Some(1.0) } else if c == 0.25 { Some(56.0) } else { None } }
/// Blend mode and colour of one vertex drawn with a marked texture (`mode` from blend_mode). The colour is final: no brightness on top.
/// - Text box: the PS1 (0x8006bfa4) subtracts with byte / 128; the picture is uploaded for half and half (alpha 1/2), hence x 2. The PC's second middle piece
///   (depth -1; the PS1 has one) takes nothing away.
/// - Ground shadow (0x465540, the PS1's 0x8005f77c): the PC's 0xff stands for the PS1's 0x80, neutral. Level polygons with mode 2 have their own colours below 1.
pub fn vertex(mode: u8, c: [f32; 4], z: f32) -> (u8, [f32; 4]) {
    let flat = z == 0.0 || z == -1.0; let x = |k: f32| [c[0] * k, c[1] * k, c[2] * k, c[3]];
    if mode == 4 && flat { if let (Some(b), true) = (box_byte(c[0]), c[0] == c[1] && c[1] == c[2]) { let v = if z == -1.0 { 0.0 } else { b / 128.0 * 2.0 }; return (6, [v, v, v, c[3]]); } }
    if mode == 6 && !flat && c[..3] == [1.0; 3] { return (mode, c); }
    (mode, x(if flat { FLAT } else { WORLD }))
}
/// The PS1 draws the text box (list slot 16) before the letters (slot 0), without depth: the box's draws go to the front of the frame's 2D end.
pub fn order(v: &[retro_gl11::state::Vertex], ops: &mut Vec<retro_gl11::state::Op>) {
    use retro_gl11::state::Op;
    let flat = |d: &retro_gl11::state::DrawCall| v[d.first as usize..(d.first + d.count) as usize].iter().all(|p| p.pos[2] == 0.0 || p.pos[2] == -1.0);
    let Some(start) = ops.iter().rposition(|o| match o { Op::Draw(d) => !flat(d), _ => true }).map_or(Some(0), |i| (i + 1 < ops.len()).then_some(i + 1)) else { return };
    let (mut first, rest): (Vec<Op>, Vec<Op>) = ops.drain(start..).partition(|o| matches!(o, Op::Draw(d) if d.key.blend_mode == 6));
    for o in &mut first { if let Op::Draw(d) = o { d.key.depth_test = None; d.key.depth_write = false; } }
    ops.extend(first); ops.extend(rest);
}
/// See-through depth, REGRANWICH_SEE_DEPTH=off: see-through surfaces (textures whose record has blend mode 0 to 3) write no depth, so one can no longer cut another
/// that is drawn after it (light shafts, AZQ02). The game never calls glDepthMask; the PS1 has no depth at all. Live only, on (= the original) in every
/// preset; with REGRANWICH_PS1_BLEND=on it is off unless given.
static NO_DEPTH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn see_depth_from_env(v: Option<&str>, ps1_blend: bool) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()).as_deref() { None => Ok(!ps1_blend), Some("on" | "1") => Ok(true), Some("off" | "0") => Ok(false), Some(x) => Err(format!("REGRANWICH_SEE_DEPTH={x}: on or off")) }
}
pub fn configure_see_depth(on: bool) { NO_DEPTH.store(!on, std::sync::atomic::Ordering::Relaxed); }
fn no_depth() -> bool { NO_DEPTH.load(std::sync::atomic::Ordering::Relaxed) }
thread_local! { static SEE: std::cell::RefCell<std::collections::HashSet<u32>> = std::cell::RefCell::new(std::collections::HashSet::new()); }
thread_local! { static COMING: std::cell::Cell<Option<(u32, u16)>> = const { std::cell::Cell::new(None) }; }
/// The mark is set at the upload itself: the game deletes the old texture of that name after the upload function was entered.
fn uploaded(name: u32) { if let Some((n, m)) = COMING.take() { if n == name { note(n, m); return; } } note(name, 0xffff); }
fn note(name: u32, mode: u16) { SEE.with(|s| { let mut s = s.borrow_mut(); if Mode::of(mode).is_some() { s.insert(name); } else { s.remove(&name); } }); }
/// Does a draw with this texture leave its depth out?
pub fn leaves_no_depth(name: u32) -> bool { no_depth() && SEE.with(|s| s.borrow().contains(&name)) }
/// (uploads by mode, images refused because the rebuild did not give the game's pixels or the colours are shifted)
pub fn totals() -> ([u32; 4], u32) { M.with(|m| { let m = m.borrow(); (m.taken, m.refused) }) }
/// The game's colour shift 0x407d30 (hue added, two factors) and its two tables change nothing: only then are the raw colours what it would show.
fn neutral(mem: &Mem) -> bool { mem.u32(0x639da4) == 0 || (mem.f64(0x639c10) == 0.0 && mem.f64(0x639c18) == 1.0 && mem.f64(0x639c20) == 1.0 && (0..256u32).all(|i| mem.u8(0x639de0 + i) == i as u8 && mem.u8(0x63ae80 + i) == i as u8)) }
fn prepare(mem: &Mem, n: u32, im: u32, rec: u32, px: u32) {
    let Some(mode) = Mode::of(mem.u16(rec + 0x10)) else { return };
    let (cnt, rp) = (mem.u32(im + 0x24).min(256), mem.u32(im + 0x28)); if rp == 0 { return; }
    let raw: Vec<u16> = (0..cnt).map(|i| mem.u16(rp + 2 * i)).collect(); if !wanted(&raw) { return; }
    let (w, h) = (mem.u32(rec), mem.u32(rec + 4)); let ch = if mem.u8(rec + 9) == 0 { 3 } else { 4 };
    let same = neutral(mem) && rebuilt(mem, im, w, h, None).is_some_and(|v| equal(mem, &v, px, ch));
    let pic = if same { let pal: Vec<[u8; 4]> = raw.iter().map(|&x| rgba(mode, x)).collect(); rebuilt(mem, im, w, h, Some(&pal)) } else { None };
    M.with(|m| { let mut m = m.borrow_mut(); match pic {
        // clear texels take their neighbours' colour, so a filtered edge fades instead of darkening
        Some(v) => m.next = Some((n, w, h, mode, retro_gl11::bleed::bleed_edges(&v, w, h, 1))),
        None => { m.refused += 1; if m.refused <= 20 { eprintln!("ps1look: texture {n} {w}x{h}: kept as the PC has it"); } }
    } });
}
/// Is `v` what the game made for the texture record `rec`, with its pixels at `px`?
pub fn same_as_the_game(mem: &Mem, v: &[u8], px: u32, rec: u32) -> bool { equal(mem, v, px, if mem.u8(rec + 9) == 0 { 3 } else { 4 }) }
fn equal(mem: &Mem, v: &[u8], px: u32, ch: u32) -> bool { v.chunks_exact(4).enumerate().all(|(i, p)| (0..ch).all(|k| p[k as usize] == mem.u8(px + i as u32 * ch + k))) }

pub fn check_on() -> bool { static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *O.get_or_init(|| std::env::var("REGRANWICH_DIAG_PS1LOOK").as_deref() == Ok("1")) }
thread_local! { static LAST: std::cell::Cell<Option<(u32, u32)>> = const { std::cell::Cell::new(None) }; static N: std::cell::Cell<[u32; 5]> = const { std::cell::Cell::new([0; 5]) }; }
/// REGRANWICH_DIAG_PS1LOOK=1: at every upload the image rebuilt with the game's own palette against the game's pixels. Reads only.
/// Faces without an image that carry the see-through mark (48 in all levels): the PC's builders make every face without an image solid (0x41f463 to 0x41f48d).
/// Noted by the draw record the builder is about to fill; found again when that record is drawn.
const BUILDERS: [u32; 4] = [0x41f420, 0x41f760, 0x41fa40, 0x41fd80];
const DRAWERS: [u32; 6] = [0x423010, 0x4231e0, 0x423290, 0x4233a0, 0x423790, 0x423ba0];   // one record each, by its address (chosen at 0x4d1e98 / 9c)
thread_local! {
    static PLAIN: std::cell::RefCell<std::collections::HashSet<u32>> = std::cell::RefCell::new(std::collections::HashSet::new());
    static PLAIN_NOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; static PLAIN_N: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}
/// The first 28 bytes of a face. See-through mark, "no image" mark, the last two halfwords the same (its one-colour picture) and all corners of one colour: in the
/// files of all 58 levels exactly the PS1's 48. Other faces with both marks (0xffff there: an arm among them) are not see-through on the PS1.
fn plain_see_through(f: &[u8]) -> bool {
    f.len() == 28 && f[0] & 2 != 0 && f[1] & 0x40 != 0 && f[0x18..0x1a] == f[0x1a..0x1c] && f[0x18..0x1a] != [0xff; 2] && (8..20).step_by(4).all(|k| f[4..7] == f[k..k + 3])
}
fn plain_entry(mem: &Mem, f: u32, args: &[u32]) {
    let Some(&a) = args.first() else { return };
    if BUILDERS.contains(&f) { let rec = mem.u32(0x639b2c); let see = mem.u8(a) & 2 != 0 && mem.u8(a + 1) & 0x40 != 0 && mem.read_bytes(a, 28).is_some_and(|f| plain_see_through(&f)); PLAIN.with(|p| { let mut p = p.borrow_mut(); if see { p.insert(rec); } else { p.remove(&rec); } }); }
    else if DRAWERS.contains(&f) { let now = PLAIN.with(|p| p.borrow_mut().remove(&a)); PLAIN_NOW.set(now); PLAIN_N.set(PLAIN_N.get() + now as u32); }
}
/// The face being drawn now is one of them.
pub fn plain_now() -> bool { PLAIN_NOW.get() }
/// glBegin and glEnd: no face yet.
pub fn plain_reset() { PLAIN_NOW.set(false); }
#[cfg(test)]
fn plain_set(on: bool) { PLAIN_NOW.set(on); }
/// Frame end: the records' addresses are used again, also by builders not watched here.
pub fn plain_frame() { PLAIN.with(|p| p.borrow_mut().clear()); }
pub fn plain_total() -> u32 { PLAIN_N.get() }
/// draw_tag bit of their draws.
pub const PLAIN_DRAW: u32 = 1 << 30;
/// They stand among the solid faces: their draws go behind the last solid one of the same pass (no clear in between), before the game's own see-through ones.
pub fn after_solids(ops: &mut Vec<retro_gl11::state::Op>) {
    use retro_gl11::state::Op;
    let mut i = 0;
    while i < ops.len() {
        let end = ops[i..].iter().position(|o| !matches!(o, Op::Draw(_))).map_or(ops.len(), |n| i + n);
        if ops[i..end].iter().any(|o| matches!(o, Op::Draw(d) if d.tag & PLAIN_DRAW != 0)) {
            if let Some(last) = ops[i..end].iter().rposition(|o| matches!(o, Op::Draw(d) if d.key.blend.is_none() && d.key.depth_write)) {
                let (mut solid, see): (Vec<Op>, Vec<Op>) = ops.drain(i..=i + last).partition(|o| !matches!(o, Op::Draw(d) if d.tag & PLAIN_DRAW != 0));
                solid.extend(see); ops.splice(i..i, solid);
            }
        }
        i = end + 1;
    }
}
pub fn on_entry(mem: &Mem, f: u32, args: &[u32]) {
    if on() { plain_entry(mem, f, args); }
    if !(check_on() || on() || no_depth()) || (f != CONVERT && f != UPLOAD) || args.len() < 2 { return; }
    if f == CONVERT { LAST.set(Some((args[1], args[0].wrapping_sub(0x18)))); return; }
    let n = args[0]; let rec = mem.u32(TABLE) + n * 0x30; let px = mem.u32(rec + 0x2c); if px == 0 { return; }
    if no_depth() && args[1] == 0 { COMING.set(Some((n, mem.u16(rec + 0x10)))); }
    if on() { M.with(|m| m.borrow_mut().next = None); if let Some((_, im)) = LAST.get().filter(|l| l.0 == n && args[1] == 0) { prepare(mem, n, im, rec, px); } }
    if !check_on() { LAST.set(None); return; }
    let mut c = N.get();
    let what = match LAST.take().filter(|l| l.0 == n) {
        None => { c[0] += 1; "no palette" }
        Some((_, im)) => match rebuilt(mem, im, mem.u32(rec), mem.u32(rec + 4), None) {
            None => { c[1] += 1; "not rebuilt" }
            Some(v) => {
                let ch = if mem.u8(rec + 9) == 0 { 3 } else { 4 };
                let same = equal(mem, &v, px, ch);
                let mode = mem.u16(rec + 0x10);
                if !same { c[2] += 1; "DIFFERENT" } else { c[3] += 1; if Mode::of(mode).is_some() { c[4] += 1; } "equal" }
            }
        },
    };
    N.set(c);
    if what != "equal" { eprintln!("ps1look: texture {n} {}x{}: {what}", mem.u32(rec), mem.u32(rec + 4)); }
    let total: u32 = c[..4].iter().sum();
    if total % 100 == 0 || what == "DIFFERENT" { eprintln!("ps1look: {total} uploads: no palette {}, not rebuilt {}, different {}, equal {} (see-through {})", c[0], c[1], c[2], c[3], c[4]); }
}
/// The image at the size of its upload, with the given palette or the game's own.
pub fn rebuilt(mem: &Mem, im: u32, w: u32, h: u32, own: Option<&[[u8; 4]]>) -> Option<Vec<u8>> {
    let four = match mem.u32(im + 8) & 7 { 0 => true, 1 => false, _ => return None };
    let (iw, ih) = (mem.u32(im + 0x10) << if four { 2 } else { 1 }, mem.u32(im + 0x14)); if iw > 1024 || ih > 1024 { return None; }
    let (t, p, n) = (mem.u32(im + 0x30), mem.u32(im + 0x2c), mem.u32(im + 0x24).min(256)); if t == 0 || p == 0 { return None; }
    let texels: Vec<u8> = (0..if four { iw / 2 } else { iw } * ih).map(|i| mem.u8(t + i)).collect();
    let pal: Vec<[u8; 4]> = match own { Some(x) => x.to_vec(), None => (0..n).map(|i| std::array::from_fn(|k| mem.u8(p + 4 * i + k as u32))).collect() };
    scaled(&Image { four, w: iw, h: ih, texels: &texels }, w, h, &pal)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn see_through_depth() {
        assert_eq!([see_depth_from_env(None, false), see_depth_from_env(None, true), see_depth_from_env(Some("on"), true), see_depth_from_env(Some("off"), false)], [Ok(true), Ok(false), Ok(true), Ok(false)]);
        assert!(see_depth_from_env(Some("x"), false).is_err());
        for m in 0..6 { COMING.set(Some((100 + m as u32, m))); deleted(100 + m as u32); uploaded(100 + m as u32); }   // the game's order
        assert!(!leaves_no_depth(101));   // not switched on: the original
        configure_see_depth(false);
        assert_eq!((100..106).map(leaves_no_depth).collect::<Vec<_>>(), [true, true, true, true, false, false]);
        uploaded(101); deleted(102);       // the name is used again for a solid picture; the texture is deleted
        assert_eq!((100..104).map(leaves_no_depth).collect::<Vec<_>>(), [true, false, false, true]);
        configure_see_depth(true);
        assert!(!leaves_no_depth(100));
    }
    #[test]
    fn plain_faces() {
        let mut f = [0u8; 28]; (f[0], f[1]) = (0x3e, 0x4c); for k in (4..20).step_by(4) { f[k..k + 3].copy_from_slice(&[1, 2, 3]); } (f[0x18], f[0x19], f[0x1a], f[0x1b]) = (5, 1, 5, 1);
        assert!(plain_see_through(&f));
        for (k, x) in [(0, 0x3c), (1, 0x0c), (0x18, 6), (12, 9)] { let mut g = f; g[k] = x; assert!(!plain_see_through(&g), "{k:#x}"); }
        let mut g = f; g[0x18..].fill(0xff); assert!(!plain_see_through(&g));
        plain_set(true); assert!(plain_now()); plain_reset(); assert!(!plain_now());
        use retro_gl11::state::{Op, State};
        let mut s = State::new();
        // solid, plain, solid, the game's own see-through one
        for (x, tag, see) in [(0.0, 0, false), (1.0, PLAIN_DRAW, true), (2.0, 0, false), (3.0, 0, true)] {
            s.draw_tag = tag; if see { s.enable(0x0be2); s.blend_func(0x302, 0x303); s.depth_mask(false); } else { s.disable(0x0be2); s.depth_mask(true); }
            s.begin(4); for k in 0..3 { s.vertex(x, k as f32, 5.0); } s.end();
        }
        let (v, mut ops) = s.take_frame();
        after_solids(&mut ops);
        let xs: Vec<f32> = ops.iter().filter_map(|o| match o { Op::Draw(d) => Some(v[d.first as usize].pos[0]), _ => None }).collect();
        assert!(xs == [0.0, 2.0, 1.0, 3.0], "{xs:?}");
    }
    #[test]
    fn palette_entries() {
        // 0x8c41: bit, red 1, green 2, blue 3 -> 8, 16, 24
        for (m, a) in [(Mode::Half, 128), (Mode::Add, 255), (Mode::Subtract, 255), (Mode::AddQuarter, 255)] { assert_eq!(rgba(m, 0x8c41), [8, 16, 24, a]); assert_eq!(rgba(m, 0), [0; 4]); }
        assert_eq!((rgba(Mode::Half, 0x8000), rgba(Mode::Add, 0x8000), rgba(Mode::Subtract, 0x8000), rgba(Mode::AddQuarter, 0x8000)), ([0; 4], [0; 4], [0; 4], [0; 4]));
        assert_eq!(rgba(Mode::Add, 0xffff), [248, 248, 248, 255]);
        assert_eq!((Mode::of(0), Mode::of(3), Mode::of(4)), (Some(Mode::Half), Some(Mode::AddQuarter), None));
    }
    #[test]
    fn images_with_a_colour_whatever_the_bit() {
        assert!(wanted(&[0, 0x8000, 0x801f]) && wanted(&[0, 0x801f, 0x001f]) && wanted(&[0x001f]) && !wanted(&[0, 0x8000]) && !wanted(&[]));
    }
    #[test]
    fn bottom_row_first_low_nibble_left() {
        let pal: Vec<[u8; 4]> = (0..16).map(|i| [i, 0, 0, 255]).collect(); let red = |v: Vec<u8>| v.chunks(4).map(|p| p[0]).collect::<Vec<_>>();
        let t = [0x21, 0x43, 0x65, 0x87]; let im = Image { four: true, w: 4, h: 2, texels: &t };   // 1 2 3 4 above 5 6 7 8
        assert_eq!(red(scaled(&im, 4, 2, &pal).unwrap()), [5, 6, 7, 8, 1, 2, 3, 4]);
        assert_eq!(red(scaled(&im, 8, 2, &pal).unwrap()), [5, 5, 6, 6, 7, 7, 8, 8, 1, 1, 2, 2, 3, 3, 4, 4]);
        // rows at 1, 0.5, 0, -0.5: truncated towards zero = 1, 0, 0, 0 (the game's own unevenness)
        assert_eq!(red(scaled(&im, 4, 4, &pal).unwrap()), [5, 6, 7, 8, 1, 2, 3, 4, 1, 2, 3, 4, 1, 2, 3, 4]);
        assert!(scaled(&im, 2, 2, &pal).is_none());
    }
    #[test]
    fn a_mark_lives_with_its_texture() {
        configure(true); let wait = |n| M.with(|m| m.borrow_mut().next = Some((n, 2, 1, Mode::Add, vec![7; 8])));
        wait(5); assert_eq!((take(5, 2, 1), blend_mode(5), blend_mode(6)), (Some(vec![7; 8]), 5, 0xff));
        assert_eq!((take(5, 2, 1), blend_mode(5)), (None, 0xff));             // the name used again for an ordinary picture
        wait(5); assert!(take(6, 2, 1).is_none() && take(5, 2, 1).is_none()); // another texture came first: nothing left over
        wait(5); take(5, 2, 1); deleted(5); assert_eq!(blend_mode(5), 0xff); configure(false);
        assert!(from_env(None) == Ok(false) && from_env(Some("ON")) == Ok(true) && from_env(Some("x")).is_err());
    }
    #[test]
    fn colours_as_the_ps1_multiplies_them() {
        let g = |x: f32| [x, x, x, 1.0]; let edge = f32::from_bits(0x3e19999a);
        assert_eq!(vertex(4, g(0.25), 0.0), (6, g(0.875))); assert_eq!(vertex(4, g(edge), 0.0), (6, g(1.0 / 64.0))); assert_eq!(vertex(4, g(0.25), -1.0), (6, g(0.0)));
        assert_eq!(vertex(6, g(1.0), -1400.0), (6, g(1.0)));                               // ground shadow: neutral
        assert!((vertex(6, g(0.82), -2000.0).1[0] - 0.82 * 1.42299).abs() < 1e-4 && vertex(4, g(0.25), -2000.0).0 == 4);
    }
}
