//! The menu's pictures and words, read from the player's own disc files at every start (nothing of them is in this program): the pages as `data/menu.men` lays
//! them out, 640x480, their buttons in place. The rings behind them go on to the sides of a wide window.
use sdl3_sys::everything::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const W: usize = 640;
pub const H: usize = 480;
/// the middle of the rings, the same in every page's picture
const CENTRE: (f32, f32) = (321.0, 275.0);

#[derive(Clone, Default)]
pub struct Image { pub w: usize, pub h: usize, pub px: Vec<u8> }
impl Image {
    /// a BMP or PNG file's bytes as RGBA
    pub fn read(bytes: &[u8]) -> Option<Image> {
        // SAFETY: the stream reads `bytes`, which outlives it (closed by the loader); the surfaces are checked, read inside their pitch and height, and freed once
        unsafe {
            let io = SDL_IOFromConstMem(bytes.as_ptr().cast(), bytes.len()); if io.is_null() { return None; }
            let s = if bytes.starts_with(b"BM") { SDL_LoadBMP_IO(io, true) } else { SDL_LoadPNG_IO(io, true) }; if s.is_null() { return None; }
            let c = SDL_ConvertSurface(s, SDL_PIXELFORMAT_RGBA32); SDL_DestroySurface(s); if c.is_null() { return None; }
            let (w, h, pitch) = ((*c).w as usize, (*c).h as usize, (*c).pitch as usize); let mut px = Vec::with_capacity(w * h * 4);
            for y in 0..h { px.extend_from_slice(std::slice::from_raw_parts((*c).pixels.cast::<u8>().add(y * pitch), w * 4)); }
            SDL_DestroySurface(c); Some(Image { w, h, px })
        }
    }
    /// copies `i` onto this picture at (x, y); what lies outside is left out
    pub fn put(&mut self, i: &Image, x: usize, y: usize) {
        let w = i.w.min(self.w.saturating_sub(x));
        for r in 0..i.h.min(self.h.saturating_sub(y)) { let (d, s) = (((y + r) * self.w + x) * 4, r * i.w * 4); self.px[d..d + w * 4].copy_from_slice(&i.px[s..s + w * 4]); }
    }
    /// the left and right edge fade out over `n` pixels, into the rings drawn below
    pub fn soften(&mut self, n: usize) { for y in 0..self.h { for x in 0..n { for q in [x, self.w - 1 - x] { self.px[(y * self.w + q) * 4 + 3] = (x * 255 / n) as u8; } } } }
}

/// The rings alone for a picture `w` wide: at every distance from the middle the colour most of the page's picture has there.
pub fn rings(page: &Image, w: usize) -> Image {
    let dist = |x: f32, y: f32| ((x - CENTRE.0).powi(2) + (y - CENTRE.1).powi(2)).sqrt();
    let mut by: Vec<[Vec<u8>; 3]> = vec![Default::default(); 430];
    for y in 0..page.h { for x in 0..page.w { let r = dist(x as f32, y as f32) as usize; if let Some(b) = by.get_mut(r) { for c in 0..3 { b[c].push(page.px[(y * page.w + x) * 4 + c]); } } } }
    let mut prof: Vec<[f32; 3]> = Vec::new();
    for (r, mut b) in by.into_iter().enumerate() { if b[0].is_empty() || r > 100 && b[0].len() < 24 { break; } prof.push(std::array::from_fn(|c| { let n = b[c].len() / 2; *b[c].select_nth_unstable(n).1 as f32 })); }
    let mut o = Image { w, h: page.h, px: vec![255; w * page.h * 4] }; if prof.len() < 2 { return o; }
    let left = (w as f32 - page.w as f32) / 2.0;
    for y in 0..o.h { for x in 0..w {
        let r = dist(x as f32 - left, y as f32).min((prof.len() - 2) as f32); let (i, f) = (r as usize, r.fract());
        for c in 0..3 { o.px[(y * w + x) * 4 + c] = (prof[i][c] * (1.0 - f) + prof[i + 1][c] * f) as u8; }
    } }
    o
}

/// a button of the menu: its section in menu.men, its place there
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pic { One, Two, Load, Setup, Quit, Controls, Video, Language, Sound, Back, Gear }
impl Pic {
    /// (section, picture, picture when chosen, place)
    fn data(self) -> (&'static str, &'static str, &'static str, (usize, usize)) {
        match self {
            Pic::One => ("ONE_PLAYER", "Play1", "Play1D", (33, 177)), Pic::Two => ("TWO_PLAYER", "Play2", "Play2D", (93, 323)), Pic::Load => ("LOAD", "Load", "LoadD", (221, 377)),
            Pic::Setup => ("CONFIG", "Config", "ConfigD", (383, 366)), Pic::Quit => ("QUIT", "Quit", "QuitD", (504, 337)),
            Pic::Controls => ("CONTROLS_BUTTON", "Controls", "ControlsD", (26, 186)), Pic::Video => ("VIDEO_BUTTON", "Video", "VideoD", (166, 181)),
            Pic::Language => ("LANGUAGE_BUTTON", "Language", "LanguageD", (306, 176)), Pic::Sound => ("SOUND_BUTTON", "Sound", "SoundD", (470, 208)),
            Pic::Back => ("BACK_SETTINGS", "Back", "BackD", (35, 375)), Pic::Gear => ("LOADGAME", "LoadGame", "LoadGameD", (539, 355)),
        }
    }
    pub const ALL: [Pic; 11] = [Pic::One, Pic::Two, Pic::Load, Pic::Setup, Pic::Quit, Pic::Controls, Pic::Video, Pic::Language, Pic::Sound, Pic::Back, Pic::Gear];
    pub fn place(self) -> (usize, usize) { self.data().3 }
}
/// the page's own picture
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scene { Title, Rings, List }

pub struct Art { pub title: Image, pub rings: Image, pub list: Image, pics: HashMap<Pic, [Image; 2]>, words: HashMap<String, Vec<String>>, pub font: Vec<u8> }
impl Art {
    /// None: no disc files yet, or not whole; the launcher then wears its own plain look
    pub fn load(data: &Path, language: usize) -> Option<Art> {
        // file names come in capitals from the disc and in small letters from the import
        let files: HashMap<String, PathBuf> = std::fs::read_dir(data).ok()?.flatten().map(|e| (e.file_name().to_string_lossy().to_lowercase(), e.path())).collect();
        let file = |n: &str| std::fs::read(files.get(&n.to_lowercase())?).ok(); let bmp = |n: &str| Image::read(&file(&format!("{n}.bmp"))?);
        let page = |n: &str| bmp(n).filter(|i| (i.w, i.h) == (W, H));
        let mut pics = HashMap::new(); for p in Pic::ALL { let d = p.data(); pics.insert(p, [bmp(d.1)?, bmp(d.2)?]); }
        Some(Art { title: page(TITLES[language.min(TITLES.len() - 1)])?, rings: page("pc03")?, list: page("pc07")?, pics, words: words(&file("menu.men")?), font: file("bradybun.ttf")? })
    }
    pub fn size(&self, p: Pic) -> (usize, usize) { let i = &self.pics[&p][0]; (i.w, i.h) }
    /// the text of a button in the game's language
    pub fn word(&self, p: Pic, language: usize) -> Option<&str> { self.words.get(p.data().0)?.get(language).map(String::as_str).filter(|w| !w.is_empty() && *w != "xxx") }
    pub fn scene(&self, s: Scene) -> &Image { match s { Scene::Title => &self.title, Scene::Rings => &self.rings, Scene::List => &self.list } }
    /// the golden wheel of the list page without its blue ground: [dark, bright]
    pub fn gears(&self) -> [Image; 2] {
        let mut b = self.pics[&Pic::Gear][0].clone(); for p in b.px.chunks_exact_mut(4) { p[3] = (p[0] as i32 - p[2] as i32 - 20).clamp(0, 32) as u8 * 7; }
        let mut d = b.clone(); for p in d.px.chunks_exact_mut(4) { for c in &mut p[..3] { *c = (*c as f32 * 0.3) as u8; } } [d, b]
    }
    /// the page with its buttons; the second value: is it the chosen one?
    pub fn page(&self, s: Scene, buttons: &[(Pic, bool)]) -> Image {
        let mut o = self.scene(s).clone(); for (p, lit) in buttons { let (x, y) = p.place(); o.put(&self.pics[p][*lit as usize], x, y); }
        o.soften(20); o
    }
}
/// the title picture of each language, in the order of the game's language number
const TITLES: [&str; 7] = ["english", "french", "german", "spanish", "italian", "dutch", "dutch"];

/// menu.men: section -> its text in the seven languages
fn words(men: &[u8]) -> HashMap<String, Vec<String>> {
    let (mut o, mut at) = (HashMap::new(), String::new());
    for l in men.split(|b| *b == b'\n') {
        let l: String = l.iter().map(|b| *b as char).collect(); let l = l.trim();
        if let Some(n) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) { at = n.into(); }
        else if let Some(t) = l.strip_prefix("Texte=") { o.entry(at.clone()).or_insert_with(|| t.split('~').map(|w| w.trim().to_string()).collect()); }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn words_of_a_menu_file() {
        let w = words(b"// x\r\n[QUIT]\r\nTexte=Quit ~ Quitter ~ Ende ~ \r\n[A]\r\nTexte=Vid\xe9o ~ xxx ~ \r\n");
        assert_eq!((w["QUIT"][2].as_str(), w["A"][0].as_str(), w["A"].len()), ("Ende", "Vid\u{e9}o", 3)); assert!(words(b"").is_empty());
    }
    #[test]
    fn rings_go_on_to_the_sides() {
        // rings of 40 pixels, one half brighter; a picture in the way on less than half of each ring
        let mut p = Image { w: W, h: H, px: vec![255; W * H * 4] };
        for y in 0..H { for x in 0..W { let r = ((x as f32 - 321.0).powi(2) + (y as f32 - 275.0).powi(2)).sqrt(); let v = if (300..340).contains(&x) { 9 } else if r as usize / 40 % 2 == 0 { 100 } else { 200 }; p.px[(y * W + x) * 4] = v; } }
        let o = rings(&p, 1000); assert_eq!((o.w, o.h, o.px.len()), (1000, H, 1000 * H * 4));
        let at = |x: usize, y: usize| o.px[(y * 1000 + x) * 4]; assert_eq!((at(180 + 20, 275), at(180 + 321, 275 - 60), at(180 + 321, 275 - 100)), (200, 200, 100)); assert_ne!(at(180 + 320, 20), 9);
        assert_eq!(rings(&Image::default(), 10).w, 10);
    }
    #[test]
    fn a_missing_file_is_no_art() { assert!(Art::load(&std::env::temp_dir().join("rg-no-such-folder"), 0).is_none()); }
}
