//! Even display pictures (Modern; with "sharp letters", REGRANWICH_HIRES_2D): the digits, bars, clock, mirrors and crosshair of the display during play with the disc's own
//! pixels, each as large as its neighbours. The game brings every texture up to the next powers of two by the nearest point (0x42cf10, 0x42d140): a digit of 32 x 22 becomes
//! 32 x 32, so ten of its rows are there twice and outlines are thick in one place and thin in another. The game lays the whole picture on its rectangle (0x41c660: 0 to 1
//! both ways), so the picture at its own size fits without any other change. It goes up with every pixel enlarged to about its size on the
//! screen (3.75 x 6 points at 1440 lines): the filter then mixes only the points on a seam, by the share each pixel has of them, and all pixels stay equal (the nearest point
//! alone would make them three and four points wide in turn). The host uploads it; the game's memory is only read, and only where the same rebuild at the
//! game's size gives the game's own pixels. Which pictures: the sprite tables the display itself has just read (0x462430), so letters and the world stay as they are.
use crate::ps1look::{rebuilt, same_as_the_game, CONVERT, UPLOAD};
use a2m_gen_runtime::mem::Mem;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

const RECORDS: u32 = 0x4d0388;     // pointer to the texture table, 0x30 bytes each: size +0, +4, alpha flags +9, pixels +0x2c
const DISPLAY: u32 = 0x463170;     // the display, once a step
const READY: u32 = 0x4d5ce8;       // it has read its tables in this level
const TABLES: [u32; 2] = [0x4d5c84, 0x4d5cdc];   // pointers to them: cells of 16 bytes, texture +10, width +12, height +14; the number of cells 16 bytes before the first
const GAME: u32 = 0x639b30;
/// How many times a pixel goes up across and down for a picture drawn with so many lines: the game's 512 x 240 points on its 4:3 field.
fn times(lines: u32) -> (u32, u32) { let r = |n: u32, d: u32| ((2 * n + d) / (2 * d)).clamp(1, 16); (r(lines * 4, 3 * 512), r(lines, 240)) }
/// the largest of them is 140 x 46
const LARGEST: (u32, u32) = (256, 64);

static KNOWN: AtomicBool = AtomicBool::new(false);
static ON: AtomicBool = AtomicBool::new(false);
/// Live runs only; the setting works at once, so the pictures are kept with it off too.
pub fn configure(on: bool) { ON.store(on, Relaxed); KNOWN.store(true, Relaxed); }

pub struct Pic { pub w: u32, pub h: u32, pub px: Vec<u8> }
impl Pic {
    fn enlarged(&self, (a, b): (u32, u32)) -> Pic {
        let line = |r: &[u8]| r.chunks_exact(4).flat_map(|p| std::iter::repeat_n(p, a as usize)).flatten().copied().collect::<Vec<u8>>();
        Pic { w: self.w * a, h: self.h * b, px: self.px.chunks_exact(self.w as usize * 4).flat_map(|r| std::iter::repeat_n(line(r), b as usize)).flatten().collect() }
    }
}
#[derive(Default)]
struct Pics { last: Option<(u32, u32)>, /** texture: at its own size, as the game made it */ kept: HashMap<u32, [Pic; 2]>, shown: HashSet<u32>, /** those that have their own size now, and how many times enlarged */ own: HashMap<u32, (u32, u32)>, look: bool }
thread_local! { static P: std::cell::RefCell<Pics> = std::cell::RefCell::new(Pics::default()); }

fn keep(mem: &Mem, n: u32, im: u32) -> Option<[Pic; 2]> {
    let rec = mem.u32(RECORDS) + n * 0x30; let px = mem.u32(rec + 0x2c); if px == 0 { return None; }
    let wide = match mem.u32(im + 8) & 7 { 0 => 2, 1 => 1, _ => return None };
    let (w, h, gw, gh) = (mem.u32(im + 0x10) << wide, mem.u32(im + 0x14), mem.u32(rec), mem.u32(rec + 4));
    if w > LARGEST.0 || h > LARGEST.1 || (w, h) == (gw, gh) || w > gw || h > gh { return None; }
    let game = rebuilt(mem, im, gw, gh, None)?; if !same_as_the_game(mem, &game, px, rec) { return None; }
    let opaque = mem.u8(rec + 9) == 0; let mut own = rebuilt(mem, im, w, h, None)?; let mut game = game;
    if opaque { for v in [&mut own, &mut game] { v.chunks_exact_mut(4).for_each(|p| p[3] = 255); } }
    Some([Pic { w, h, px: own }, Pic { w: gw, h: gh, px: game }])
}
/// The cells of a sprite table: (texture, width, height).
fn cells(mem: &Mem, t: u32) -> Vec<(u32, u32, u32)> {
    if t < 0x1000 { return vec![]; }
    (0..mem.u8(t - 16) as u32).map(|k| t + 16 * k).map(|c| (mem.u16(c + 10) as u32 & 0x7fff, mem.u16(c + 12) as u32, mem.u16(c + 14) as u32)).collect()
}
pub fn on_entry(mem: &Mem, f: u32, args: &[u32]) {
    if !matches!(f, CONVERT | UPLOAD | DISPLAY) || !KNOWN.load(Relaxed) { return; }
    P.with(|p| { let mut p = p.borrow_mut(); match f {
        CONVERT => p.last = args.get(1).map(|n| (*n, args[0].wrapping_sub(0x18))),
        UPLOAD if args.get(1) == Some(&0) => {
            let n = args[0]; p.kept.remove(&n); p.shown.remove(&n); p.own.remove(&n); p.look = true;
            if let Some((_, im)) = p.last.take().filter(|l| l.0 == n) { if let Some(k) = keep(mem, n, im) { p.kept.insert(n, k); } }
        }
        DISPLAY if p.look && mem.u8(READY) == 1 => {
            // the title page and the end credits put other pictures there
            let g = mem.u32(GAME); if g == 0 || matches!(mem.u32(g), 0 | 0x5d) { return; }
            p.look = false; let all: Vec<_> = TABLES.iter().flat_map(|t| cells(mem, mem.u32(*t))).collect();
            p.shown = all.iter().filter(|(n, w, h)| p.kept.get(n).is_some_and(|k| (k[0].w, k[0].h) == (*w, *h))).map(|c| c.0).collect();
        }
        _ => {}
    } });
}
/// Is this texture a display picture at its own size now?
pub fn own_size(n: u32) -> bool { ON.load(Relaxed) && KNOWN.load(Relaxed) && P.with(|p| p.borrow().own.contains_key(&n)) }
/// Before a frame of so many lines is drawn: `up` gets every texture that has to change, for the setting and the size as they are now.
pub fn due(lines: u32, mut up: impl FnMut(u32, &Pic)) {
    if !KNOWN.load(Relaxed) { return; }
    let want = ON.load(Relaxed).then(|| times(lines));
    P.with(|p| { let p = &mut *p.borrow_mut(); for n in &p.shown { if p.own.get(n).copied() != want { let k = &p.kept[n];
        match want { Some(t) => { up(*n, &k[0].enlarged(t)); p.own.insert(*n, t); } None => { up(*n, &k[1]); p.own.remove(n); } } } } });
}

#[cfg(test)]
mod tests {
    use super::*;
    use a2m_gen_runtime::pages::Pages;
    /// a picture of 12 x 3 in 16 colours as the game holds it, brought up to 16 x 4 by the game's rule, and a table that names it
    #[test]
    fn a_picture_of_the_display_gets_its_own_size_and_back() {
        sim::init_runtime(); const A: u32 = 2; const B: u32 = 3;
        assert_eq!([240, 480, 720, 1440, 2160, 2400].map(times), [(1, 1), (1, 2), (A, B), (4, 6), (6, 9), (6, 10)]);
        let mut m = Mem::default(); for p in [0x10000u32, 0x20000, 0x4d0000, 0x4d5000, 0x639000] { m.push_region(p, Pages::zeroed(0x2000)); }
        let (im, texels, pal, rec) = (0x10000u32, 0x10100u32, 0x10200u32, 0x10400u32);
        m.set_u32(im + 8, 0); m.set_u32(im + 0x10, 3); m.set_u32(im + 0x14, 3); m.set_u32(im + 0x24, 16); m.set_u32(im + 0x2c, pal); m.set_u32(im + 0x30, texels);
        for i in 0..18 { m.set_u8(texels + i, (i * 7 + 3) as u8); } for i in 0..64 { m.set_u8(pal + i, (i * 3) as u8); }
        m.set_u32(RECORDS, rec - 5 * 0x30); m.set_u32(rec, 16); m.set_u32(rec + 4, 4); m.set_u8(rec + 9, 1); m.set_u32(rec + 0x2c, 0x20000);
        let game = rebuilt(&m, im, 16, 4, None).unwrap(); for (i, b) in game.iter().enumerate() { m.set_u8(0x20000 + i as u32, *b); }
        let t = 0x11010u32; m.set_u32(TABLES[0], t); m.set_u8(t - 16, 2); m.set_u16(t + 10, 5); m.set_u16(t + 12, 12); m.set_u16(t + 14, 3); m.set_u16(t + 26, 6); m.set_u16(t + 28, 12); m.set_u16(t + 30, 3);
        m.set_u32(GAME, 0x11800); m.set_u32(0x11800, 6); m.set_u8(READY, 1);
        let ups = || { let mut v = vec![]; due(720, |n, p| v.push((n, p.w, p.h, p.px.clone()))); v };
        on_entry(&m, CONVERT, &[im + 0x18, 5, 0]); on_entry(&m, UPLOAD, &[5, 0, 1]); assert!(ups().is_empty(), "not configured: nothing");
        configure(true); on_entry(&m, CONVERT, &[im + 0x18, 5, 0]); on_entry(&m, UPLOAD, &[5, 0, 1]); assert!(ups().is_empty(), "not known as the display's yet");
        on_entry(&m, DISPLAY, &[]); let v = ups(); assert_eq!((v.len(), v[0].0, v[0].1, v[0].2), (1, 5, 12 * A, 3 * B)); assert!(ups().is_empty(), "once"); assert!(own_size(5) && !own_size(6));
        // every pixel of the picture once, the bottom row first
        for (yy, xx) in (0..3 * B).flat_map(|y| (0..12 * A).map(move |x| (y, x))) { { let (x, y) = (xx / A, yy / B); let b = m.u8(texels + (2 - y) * 6 + x / 2); let i = if x & 1 == 0 { b & 15 } else { b >> 4 } as u32; assert_eq!(v[0].3[((yy * 12 * A + xx) * 4) as usize], m.u8(pal + 4 * i)); } }
        configure(false); assert!(!own_size(5)); let w = ups(); assert_eq!((w[0].1, w[0].2), (16, 4)); assert_eq!(w[0].3, game); configure(true); assert_eq!(ups().len(), 1);
        let mut v = vec![]; due(1440, |n, p| v.push((n, p.w, p.h))); assert_eq!(v, [(5, 48, 18)], "another picture size"); assert_eq!(ups().len(), 1);
        // a changed picture, a table with another size, the credits: left alone
        m.set_u8(0x20000, m.u8(0x20000) ^ 1); on_entry(&m, CONVERT, &[im + 0x18, 5, 0]); on_entry(&m, UPLOAD, &[5, 0, 1]); on_entry(&m, DISPLAY, &[]); assert!(ups().is_empty(), "not the game's pixels");
        m.set_u8(0x20000, m.u8(0x20000) ^ 1); m.set_u16(t + 12, 11); on_entry(&m, CONVERT, &[im + 0x18, 5, 0]); on_entry(&m, UPLOAD, &[5, 0, 1]); on_entry(&m, DISPLAY, &[]); assert!(ups().is_empty(), "another size");
        m.set_u16(t + 12, 12); m.set_u32(0x11800, 0x5d); on_entry(&m, CONVERT, &[im + 0x18, 5, 0]); on_entry(&m, UPLOAD, &[5, 0, 1]); on_entry(&m, DISPLAY, &[]); assert!(ups().is_empty(), "end credits");
        KNOWN.store(false, Relaxed);
    }
}
