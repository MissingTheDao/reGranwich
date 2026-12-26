//! GDI TrueType text for GDI-drawn screens (crate fontdue as the engine family's one font crate): fonts registered from their files (AddFontResourceA), faces matched by name, GDI cell metrics
//! from the OS/2 table (an integer pixel size as Wine's FreeType path: ppem = floor(height * unitsPerEm / (winAscent +
//! winDescent)), advances rounded per glyph at that size, cell height = round(ascent) + round(descent); measured against
//! Wine's GDI), and glyphs drawn with fontdue's coverage. Game-agnostic; the fonts are the user's own files.

use crate::gdi::{colorref, Gdi, Surface};

pub struct Face { pub family: String, pub full: String, font: fontdue::Font, upem: u32, win_asc: u32, win_desc: u32 }

#[derive(Default)]
pub struct Fonts { faces: Vec<Face> }

/// Which GDI's text metrics a run follows. No default: a run chooses (a port's gate runs the law its references were
/// recorded under, its live runs the original platform's).
/// - `Wine`: integer pixel size floor(h * upem / (winAscent + winDescent)), advances rounded per glyph, cell =
///   round(ascent) + round(descent) at that size (Wine's FreeType path).
/// - `Windows`: pixel size rounded to nearest, advances through 26.6 fixed point (rounded to 1/64, then to a pixel,
///   halves up), cell from the requested height: round(winAscent * h / (a + d)) + round(winDescent * h / (a + d))
///   (measured on Windows 11 GDI, 96 DPI; older rasterisers are not claimed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Law { Wine, Windows }

/// A face at one LOGFONT height under one law: everything a run measures and draws at that height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size { pub law: Law, pub ppem: u32, pub asc: i32, pub desc: i32 }

fn rdiv(n: u64, d: u64) -> u64 { (2 * n + d) / (2 * d.max(1)) }   // n / d rounded, halves up

impl Law {
    pub fn ppem(self, height: i32, upem: u32, win_asc: u32, win_desc: u32) -> u32 {
        let cell = if height == 0 { 16 } else { height.unsigned_abs() } as u64;
        if height < 0 { return cell as u32; }
        let (u, ad) = (upem as u64, (win_asc + win_desc).max(1) as u64);
        (match self { Law::Wine => cell * u / ad, Law::Windows => rdiv(cell * u, ad) }) as u32
    }
    /// (ascent, descent) in pixels.
    pub fn cell(self, height: i32, ppem: u32, upem: u32, win_asc: u32, win_desc: u32) -> (i32, i32) {
        let (a, d, u) = (win_asc as u64, win_desc as u64, upem.max(1) as u64);
        match self {
            Law::Windows if height > 0 => { let (h, ad) = (height as u64, (a + d).max(1)); (rdiv(a * h, ad) as i32, rdiv(d * h, ad) as i32) }
            _ => (rdiv(a * ppem as u64, u) as i32, rdiv(d * ppem as u64, u) as i32),
        }
    }
    /// A glyph advance in pixels from its unrounded scaled advance.
    pub fn advance_px(self, scaled: f32) -> i32 {
        match self {
            Law::Wine => scaled.round() as i32,
            Law::Windows => { let f26 = (scaled as f64 * 64.0 + 0.5).floor() as i64; ((f26 + 32).div_euclid(64)) as i32 }
        }
    }
}

/// OS/2 usWinAscent / usWinDescent and the `name` table's family name (ID 1) of a TTF.
fn tables(b: &[u8]) -> Option<(u32, u32, u32, String)> {
    let u16_ = |o: usize| b.get(o..o + 2).map(|x| u16::from_be_bytes([x[0], x[1]]) as u32);
    let u32_ = |o: usize| b.get(o..o + 4).map(|x| u32::from_be_bytes([x[0], x[1], x[2], x[3]]));
    let n = u16_(4)? as usize;
    let find = |tag: &[u8]| (0..n).find_map(|i| { let r = 12 + 16 * i; (b.get(r..r + 4)? == tag).then(|| u32_(r + 8)).flatten() });
    let head = find(b"head")? as usize;
    let os2 = find(b"OS/2")? as usize;
    let name = find(b"name")? as usize;
    let upem = u16_(head + 18)?;
    let (asc, desc) = (u16_(os2 + 74)?, u16_(os2 + 76)?);
    let (count, strings) = (u16_(name + 2)? as usize, u16_(name + 4)? as usize);
    let mut family = String::new();
    for i in 0..count {
        let r = name + 6 + 12 * i;
        let (platform, id, len, off) = (u16_(r)?, u16_(r + 6)?, u16_(r + 8)? as usize, u16_(r + 10)? as usize);
        if id != 1 { continue; }
        let s = b.get(name + strings + off..name + strings + off + len)?;
        let t = if platform == 3 || platform == 0 { String::from_utf16_lossy(&s.chunks(2).map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect::<Vec<u16>>()) } else { String::from_utf8_lossy(s).into_owned() };
        if !t.is_empty() { family = t; if platform == 3 { break; } }
    }
    Some((upem, asc, desc, family))
}

impl Fonts {
    /// Registers a TTF file's face; false if it cannot be read.
    pub fn add(&mut self, bytes: Vec<u8>) -> bool {
        let Some((upem, win_asc, win_desc, family)) = tables(&bytes) else { return false };
        let Ok(font) = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()) else { return false };
        let full = font.name().unwrap_or("").to_string();
        if self.faces.iter().any(|f| f.family.eq_ignore_ascii_case(&family) && f.full == full) { return true; }
        self.faces.push(Face { family, full, font, upem, win_asc, win_desc });
        true
    }
    /// The face for a LOGFONT face name (family or full name, case-insensitive).
    pub fn find(&self, face: &str) -> Option<&Face> {
        self.faces.iter().find(|f| f.family.eq_ignore_ascii_case(face) || f.full.eq_ignore_ascii_case(face))
    }
}

impl Face {
    /// The size of a LOGFONT height under a law: positive = cell height (scaled by winAscent + winDescent), negative =
    /// character height (the em), 0 = the default 16-pixel cell.
    pub fn size(&self, height: i32, law: Law) -> Size {
        let ppem = law.ppem(height, self.upem, self.win_asc, self.win_desc);
        let (asc, desc) = law.cell(height, ppem, self.upem, self.win_asc, self.win_desc);
        Size { law, ppem, asc, desc }
    }
    fn advance(&self, c: char, sz: &Size) -> i32 { sz.law.advance_px(self.font.metrics(c, sz.ppem as f32).advance_width) }
    /// GetTextExtentPoint32A: (cx, cy) of the bytes (Windows-1252 as Latin-1).
    pub fn extent(&self, s: &[u8], sz: &Size) -> (i32, i32) {
        (s.iter().map(|&b| self.advance(b as char, sz)).sum(), sz.asc + sz.desc)
    }
    /// Draws the bytes with the top-left of the cell at (x, y), colour 0x00RRGGBB blended by coverage, clipped to `clip`
    /// (left, top, right, bottom); returns the advance.
    pub fn draw(&self, dst: &mut Surface, x: i32, y: i32, s: &[u8], sz: &Size, color: u32, clip: [i32; 4]) -> i32 {
        let base = y + sz.asc;
        let mut pen = x;
        for &b in s {
            let (m, cov) = self.font.rasterize(b as char, sz.ppem as f32);
            let (gx, gy) = (pen + m.xmin, base - m.ymin - m.height as i32);
            for j in 0..m.height as i32 {
                for i in 0..m.width as i32 {
                    let (px, py) = (gx + i, gy + j);
                    if px < clip[0].max(0) || py < clip[1].max(0) || px >= clip[2].min(dst.w as i32) || py >= clip[3].min(dst.h as i32) { continue; }
                    let a = cov[(j * m.width as i32 + i) as usize] as u32;
                    if a == 0 { continue; }
                    let p = &mut dst.px[(py as u32 * dst.w + px as u32) as usize];
                    let mix = |sh: u32| ((((color >> sh) & 0xff) * a + ((*p >> sh) & 0xff) * (255 - a) + 127) / 255) << sh;
                    *p = mix(16) | mix(8) | mix(0);
                }
            }
            pen += self.advance(b as char, sz);
        }
        pen - x
    }
}

/// The face name and lfHeight of a LOGFONTA (bytes as CreateFontIndirectA received them).
pub fn logfont_spec(lf: &[u8]) -> Option<(String, i32)> {
    if lf.len() < 60 { return None; }
    let end = lf[28..60].iter().position(|&c| c == 0).map(|i| 28 + i).unwrap_or(60);
    Some((String::from_utf8_lossy(&lf[28..end]).into_owned(), i32::from_le_bytes([lf[0], lf[1], lf[2], lf[3]])))
}

/// The DC's selected font as (face, size under `law`), when its face is registered.
pub fn dc_face<'a>(gdi: &Gdi, fonts: &'a Fonts, dc: u32, law: Law) -> Option<(&'a Face, Size)> {
    let (name, height) = logfont_spec(gdi.dc_font(dc)?)?;
    let face = fonts.find(&name)?;
    Some((face, face.size(height, law)))
}

/// DrawTextA on the DC's surface with its font, colour and background mode: (returned height, rect after the call).
/// Single lines; DT_CENTER 1, DT_RIGHT 2, DT_VCENTER 4, DT_BOTTOM 8 (with DT_SINGLELINE 0x20), DT_NOCLIP 0x100,
/// DT_CALCRECT 0x400 (no drawing: the rect grows to the text). None without a registered face.
pub fn draw_text(gdi: &mut Gdi, fonts: &Fonts, dc: u32, text: &[u8], r: [i32; 4], fmt: u32, law: Law) -> Option<(i32, [i32; 4])> {
    let (face, sz) = dc_face(gdi, fonts, dc, law)?;
    let (cx, cy) = face.extent(text, &sz);
    if fmt & 0x400 != 0 { return Some((cy, [r[0], r[1], r[0] + cx, r[1] + cy])); }
    let x = if fmt & 1 != 0 { r[0] + (r[2] - r[0] - cx) / 2 } else if fmt & 2 != 0 { r[2] - cx } else { r[0] };
    let y = if fmt & 0x20 != 0 && fmt & 4 != 0 { r[1] + (r[3] - r[1] - cy) / 2 } else if fmt & 0x20 != 0 && fmt & 8 != 0 { r[3] - cy } else { r[1] };
    let clip = if fmt & 0x100 != 0 { [i32::MIN / 2, i32::MIN / 2, i32::MAX / 2, i32::MAX / 2] } else { r };
    let d = gdi.dcs.get(&dc).cloned().unwrap_or_default();
    let (color, bk, opaque) = (colorref(d.text_color), colorref(d.bk_color), d.bk_mode == 2);
    let surf = gdi.surface_of(dc)?;
    if opaque {
        for yy in y.max(clip[1]).max(0)..(y + cy).min(clip[3]).min(surf.h as i32) {
            for xx in x.max(clip[0]).max(0)..(x + cx).min(clip[2]).min(surf.w as i32) { surf.px[(yy as u32 * surf.w + xx as u32) as usize] = bk; }
        }
    }
    face.draw(surf, x, y, text, &sz, color, clip);
    Some((cy, r))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn logfont_face_and_height() {
        let mut lf = vec![0u8; 60];
        lf[..4].copy_from_slice(&(-30i32).to_le_bytes());
        lf[28..33].copy_from_slice(b"Arial");
        assert_eq!(logfont_spec(&lf), Some(("Arial".to_string(), -30)));
        assert_eq!(logfont_spec(&lf[..40]), None);
    }
    #[test]
    fn the_two_laws_on_synthetic_metrics() {
        // a synthetic face: upem 1000, winAscent 800, winDescent 250 (a + d = 1050); requested cell height 25
        let (u, a, d) = (1000, 800, 250);
        assert_eq!(Law::Wine.ppem(25, u, a, d), 23);       // 23.81 floored
        assert_eq!(Law::Windows.ppem(25, u, a, d), 24);    // 23.81 rounded
        assert_eq!(Law::Wine.cell(25, 23, u, a, d), (18, 6));     // 18.4, 5.75 at ppem 23
        assert_eq!(Law::Windows.cell(25, 24, u, a, d), (19, 6));  // 19.05, 5.95 from the height
        assert_eq!(Law::Windows.ppem(-20, u, a, d), 20);
        // advances: 9.496 px is 9 under Wine, 10 under Windows (607.75/64 -> 608/64 = 9.5 -> 10)
        assert_eq!(Law::Wine.advance_px(9.49609375), 9);
        assert_eq!(Law::Windows.advance_px(9.49609375), 10);
        assert_eq!(Law::Windows.advance_px(9.48), 9);      // 606.72 -> 607/64 = 9.48 -> 9
        assert_eq!(Law::Windows.advance_px(0.0), 0);
    }
}
