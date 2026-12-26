//! A small software GDI for GDI-drawn screens: object tokens (bitmaps, brushes, fonts),
//! device contexts with SelectObject-returns-previous, bitmaps loaded from BMP files (LoadImageA LR_LOADFROMFILE),
//! GetObjectA's BITMAP, BitBlt (SRCCOPY, BLACKNESS, WHITENESS) and FillRect on 32-bit surfaces. The window DC draws on
//! the window surface (the frame of the screen). Text: see `text`.
//! Game-agnostic (no addresses).

use std::collections::HashMap;

pub const SRCCOPY: u32 = 0x00cc_0020;
pub const BLACKNESS: u32 = 0x0000_0042;
pub const WHITENESS: u32 = 0x00ff_0062;
const OBJ_BASE: u32 = 0x0002_0000;

/// A 32-bit surface, pixels as 0x00RRGGBB, top-down.
#[derive(Clone, Debug, PartialEq)]
pub struct Surface { pub w: u32, pub h: u32, pub px: Vec<u32> }

impl Surface {
    pub fn new(w: u32, h: u32) -> Surface { Surface { w, h, px: vec![0; (w * h) as usize] } }
    /// RGBA bytes (alpha 255), as the capture's frame dumps.
    pub fn rgba(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for &p in &self.px { out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8, 255]); }
        out
    }
}

/// A BMP file (BITMAPFILEHEADER + BITMAPINFOHEADER, 8-bit palette or 24/32-bit, uncompressed) as a surface.
pub fn decode_bmp(b: &[u8]) -> Option<Surface> {
    let u16_ = |o: usize| b.get(o..o + 2).map(|x| u16::from_le_bytes([x[0], x[1]]) as u32);
    let u32_ = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
    if b.get(0..2)? != b"BM" { return None; }
    let off = u32_(10)? as usize;
    let hsz = u32_(14)? as usize;
    let w = u32_(18)? as i32;
    let hraw = u32_(22)? as i32;
    let bpp = u16_(28)?;
    let comp = u32_(30)?;
    if comp != 0 || w <= 0 || hraw == 0 { return None; }
    let (h, bottom_up) = (hraw.unsigned_abs(), hraw > 0);
    let w = w as u32;
    let ncol = { let n = u32_(46)?; if n == 0 && bpp <= 8 { 1u32 << bpp } else { n } };
    let pal: Vec<u32> = (0..ncol as usize).map(|i| { let o = 14 + hsz + 4 * i; ((b.get(o + 2).copied().unwrap_or(0) as u32) << 16) | ((b.get(o + 1).copied().unwrap_or(0) as u32) << 8) | b.get(o).copied().unwrap_or(0) as u32 }).collect();
    let stride = ((w * bpp + 31) / 32 * 4) as usize;
    let mut s = Surface::new(w, h);
    for y in 0..h {
        let row = off + stride * (if bottom_up { h - 1 - y } else { y }) as usize;
        for x in 0..w {
            let p = match bpp {
                8 => pal.get(*b.get(row + x as usize)? as usize).copied().unwrap_or(0),
                24 => { let o = row + 3 * x as usize; ((*b.get(o + 2)? as u32) << 16) | ((*b.get(o + 1)? as u32) << 8) | *b.get(o)? as u32 }
                32 => { let o = row + 4 * x as usize; ((*b.get(o + 2)? as u32) << 16) | ((*b.get(o + 1)? as u32) << 8) | *b.get(o)? as u32 }
                _ => return None,
            };
            s.px[(y * w + x) as usize] = p;
        }
    }
    Some(s)
}

#[derive(Clone, Debug)]
pub enum Obj { Bitmap(Surface), Brush(u32), Font(Vec<u8>) }

#[derive(Clone, Debug, Default)]
pub struct Dc { pub bitmap: u32, pub brush: u32, pub font: u32, pub text_color: u32, pub bk_color: u32, pub bk_mode: u32, pub align: u32 }

pub struct Gdi {
    pub objs: HashMap<u32, Obj>,
    pub dcs: HashMap<u32, Dc>,
    next: u32,
    /// the window DC token and its surface (the screen)
    pub window_dc: u32,
    pub window: Surface,
    /// counts mutable accesses to the window surface (every draw onto the screen passes here): a live presenter
    /// presents the surface when this moved
    pub window_gen: u64,
    /// stock objects selected into a fresh DC (their tokens; a 1x1 bitmap for memory DCs)
    stock_bitmap: u32,
    stock_brush: u32,
    stock_font: u32,
    /// operations this layer does not model yet (name -> count)
    pub unmodelled: std::collections::BTreeMap<String, u64>,
}

/// COLORREF (0x00BBGGRR) -> surface pixel (0x00RRGGBB)
pub fn colorref(c: u32) -> u32 { ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff) }

impl Gdi {
    pub fn new(window_dc: u32, w: u32, h: u32) -> Gdi {
        let mut g = Gdi { objs: HashMap::new(), dcs: HashMap::new(), next: OBJ_BASE, window_dc, window: Surface::new(w, h), window_gen: 0,
                          stock_bitmap: 0, stock_brush: 0, stock_font: 0, unmodelled: Default::default() };
        g.stock_bitmap = g.add(Obj::Bitmap(Surface::new(1, 1)));
        g.stock_brush = g.add(Obj::Brush(0xff_ffff));
        g.stock_font = g.add(Obj::Font(Vec::new()));
        let d = g.fresh_dc();
        g.dcs.insert(window_dc, d);
        g
    }
    fn fresh_dc(&self) -> Dc { Dc { bitmap: self.stock_bitmap, brush: self.stock_brush, font: self.stock_font, text_color: 0, bk_color: 0xff_ffff, bk_mode: 2, align: 0 } }
    fn add(&mut self, o: Obj) -> u32 { self.next += 0x10; self.objs.insert(self.next, o); self.next }
    pub fn create_compatible_dc(&mut self, token: u32) -> u32 { let d = self.fresh_dc(); self.dcs.insert(token, d); token }
    /// A new window: its DC draws on the window surface from now on (the old window's DC is gone).
    pub fn set_window_dc(&mut self, dc: u32) {
        let d = self.fresh_dc();
        self.dcs.remove(&self.window_dc);
        self.window_dc = dc;
        self.dcs.insert(dc, d);
    }
    pub fn delete_dc(&mut self, dc: u32) -> bool { dc != self.window_dc && self.dcs.remove(&dc).is_some() }
    pub fn load_bitmap(&mut self, s: Surface) -> u32 { self.add(Obj::Bitmap(s)) }
    pub fn create_brush(&mut self, colorref_: u32) -> u32 { self.add(Obj::Brush(colorref(colorref_))) }
    pub fn create_font(&mut self, logfont: Vec<u8>) -> u32 { self.add(Obj::Font(logfont)) }
    pub fn delete_object(&mut self, h: u32) -> bool {
        if [self.stock_bitmap, self.stock_brush, self.stock_font].contains(&h) { return true; }
        self.objs.remove(&h).is_some()
    }
    /// SelectObject: the previous object of that kind; 0 for an unknown object or DC.
    pub fn select(&mut self, dc: u32, h: u32) -> u32 {
        let kind = match self.objs.get(&h) { Some(Obj::Bitmap(_)) => 0, Some(Obj::Brush(_)) => 1, Some(Obj::Font(_)) => 2, None => return 0 };
        let Some(d) = self.dcs.get_mut(&dc) else { return 0 };
        let slot = match kind { 0 => &mut d.bitmap, 1 => &mut d.brush, _ => &mut d.font };
        std::mem::replace(slot, h)
    }
    /// GetObjectA of a bitmap: BITMAP {type 0, width, height, widthbytes, planes 1, bitspixel, bits 0} (24 bytes) at the
    /// screen depth (a device-dependent bitmap); None for other objects.
    pub fn bitmap_info(&self, h: u32, bpp: u32) -> Option<[u32; 6]> {
        match self.objs.get(&h) {
            Some(Obj::Bitmap(s)) => Some([0, s.w, s.h, (s.w * bpp + 15) / 16 * 2, 1 | (bpp << 16), 0]),
            _ => None,
        }
    }
    /// The LOGFONTA bytes of the DC's selected font (None for the stock font or an unknown DC).
    pub fn dc_font(&self, dc: u32) -> Option<&[u8]> {
        let f = self.dcs.get(&dc)?.font;
        match self.objs.get(&f) { Some(Obj::Font(lf)) if lf.len() >= 60 => Some(lf.as_slice()), _ => None }
    }
    pub fn surface_of(&mut self, dc: u32) -> Option<&mut Surface> {
        if dc == self.window_dc { self.window_gen += 1; return Some(&mut self.window); }
        let b = self.dcs.get(&dc)?.bitmap;
        match self.objs.get_mut(&b) { Some(Obj::Bitmap(s)) => Some(s), _ => None }
    }
    pub fn dc_mut(&mut self, dc: u32) -> Option<&mut Dc> { self.dcs.get_mut(&dc) }

    /// BitBlt with SRCCOPY / BLACKNESS / WHITENESS, clipped to both surfaces; false for an unknown DC or ROP.
    pub fn bitblt(&mut self, dst: u32, x: i32, y: i32, w: i32, h: i32, src: u32, sx: i32, sy: i32, rop: u32) -> bool {
        match rop {
            SRCCOPY => {
                let Some(s) = self.surface_of(src).cloned() else { return false };
                let Some(d) = self.surface_of(dst) else { return false };
                for j in 0..h {
                    let (dy, syy) = (y + j, sy + j);
                    if dy < 0 || dy >= d.h as i32 || syy < 0 || syy >= s.h as i32 { continue; }
                    for i in 0..w {
                        let (dx, sxx) = (x + i, sx + i);
                        if dx < 0 || dx >= d.w as i32 || sxx < 0 || sxx >= s.w as i32 { continue; }
                        d.px[(dy as u32 * d.w + dx as u32) as usize] = s.px[(syy as u32 * s.w + sxx as u32) as usize];
                    }
                }
                true
            }
            BLACKNESS | WHITENESS => {
                let c = if rop == BLACKNESS { 0 } else { 0xff_ffff };
                let Some(d) = self.surface_of(dst) else { return false };
                fill(d, x, y, x + w, y + h, c);
                true
            }
            _ => { *self.unmodelled.entry(format!("BitBlt rop {rop:#x}")).or_insert(0) += 1; false }
        }
    }
    /// FillRect with a brush token (or a system colour index + 1, not modelled: counted).
    pub fn fill_rect(&mut self, dc: u32, r: [i32; 4], brush: u32) -> bool {
        let c = match self.objs.get(&brush) { Some(Obj::Brush(c)) => *c, _ => { *self.unmodelled.entry(format!("FillRect brush {brush:#x}")).or_insert(0) += 1; return false } };
        let Some(d) = self.surface_of(dc) else { return false };
        fill(d, r[0], r[1], r[2], r[3], c);
        true
    }
}

fn fill(d: &mut Surface, l: i32, t: i32, r: i32, b: i32, c: u32) {
    for y in t.max(0)..b.min(d.h as i32) { for x in l.max(0)..r.min(d.w as i32) { d.px[(y as u32 * d.w + x as u32) as usize] = c; } }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bmp24(w: u32, h: u32, f: impl Fn(u32, u32) -> u32) -> Vec<u8> {
        let stride = ((w * 24 + 31) / 32 * 4) as usize;
        let mut b = vec![0u8; 54 + stride * h as usize];
        b[0..2].copy_from_slice(b"BM"); b[10..14].copy_from_slice(&54u32.to_le_bytes()); b[14..18].copy_from_slice(&40u32.to_le_bytes());
        b[18..22].copy_from_slice(&w.to_le_bytes()); b[22..26].copy_from_slice(&h.to_le_bytes()); b[26..28].copy_from_slice(&1u16.to_le_bytes());
        b[28..30].copy_from_slice(&24u16.to_le_bytes());
        for y in 0..h { for x in 0..w { let p = f(x, y); let o = 54 + stride * (h - 1 - y) as usize + 3 * x as usize; b[o] = p as u8; b[o + 1] = (p >> 8) as u8; b[o + 2] = (p >> 16) as u8; } }
        b
    }
    #[test]
    fn bmp_select_blit_fill() {
        let s = decode_bmp(&bmp24(3, 2, |x, y| (x << 16) | y)).unwrap();
        assert_eq!((s.w, s.h), (3, 2));
        assert_eq!(s.px, vec![0, 0x1_0000, 0x2_0000, 1, 0x1_0001, 0x2_0001]);   // top-down
        let mut g = Gdi::new(0x1_1000, 4, 4);
        let bm = g.load_bitmap(s);
        let mdc = g.create_compatible_dc(0x1_1010);
        let prev = g.select(mdc, bm);
        assert!(prev != 0 && g.select(mdc, prev) == bm && g.select(mdc, bm) == prev);
        assert_eq!(g.select(mdc, 0), 0);
        assert_eq!(g.bitmap_info(bm, 32), Some([0, 3, 2, 12, 1 | 32 << 16, 0]));
        assert!(g.bitblt(0x1_1000, 1, 1, 3, 2, mdc, 0, 0, SRCCOPY));
        assert_eq!(g.window.px[5], 0); assert_eq!(g.window.px[7], 0x2_0000); assert_eq!(g.window.px[9], 1);
        let br = g.create_brush(0x0000_00ff);   // COLORREF red
        assert!(g.fill_rect(0x1_1000, [0, 0, 2, 1], br));
        assert_eq!(&g.window.px[0..3], &[0xff_0000, 0xff_0000, 0]);
        assert!(g.bitblt(0x1_1000, 0, 0, 4, 4, 0, 0, 0, BLACKNESS));
        assert!(g.window.px.iter().all(|&p| p == 0));
        assert!(!g.bitblt(0x1_1000, 0, 0, 1, 1, mdc, 0, 0, 0x0088_0062));
    }
}
