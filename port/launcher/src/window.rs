//! The launcher's window: draws the pages (look.rs), takes keyboard, mouse and any controller, and starts the game. It is closed while the game runs and comes back
//! after it. SDL's own renderer: pictures and letters only.
use crate::art::{self, Art, Image, Scene};
use crate::screen;
use crate::host::Real;
use crate::look::{self, Cmd, Ink, Side};
use crate::options::{self, PAD};
use crate::pages::{Key, Out, Page, Pages, What, Work};
use crate::setup::{self, Paths, Start};
use crate::text::{self, tr};
use crate::{desktop, livejoy};
use sdl3_sys::everything::*;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PLAIN: &[u8] = include_bytes!("../assets/fonts/NotoSans-Regular.ttf");
/// our own pictures, for the time before there is a disc
const GROUND: &[u8] = include_bytes!("../assets/background.png");
const LOGO: &[u8] = include_bytes!("../assets/logo.png");
const ICON: &[u8] = include_bytes!("../assets/regranwich.png");
/// the button and key pictures, the game's own set (port/render/assets/icons)
const ICONS: &[u8] = include_bytes!("../../render/assets/icons/icons.rgba");
const ICON_LIST: &str = include_str!("../../render/assets/icons/icons.txt");
const ICON_H: usize = 13;

fn sdl_error() -> String { unsafe { CStr::from_ptr(SDL_GetError()).to_string_lossy().into_owned() } }
/// says something where there is no window yet
pub fn message(text: &str) { if let Ok(c) = CString::new(text.replace('\0', " ")) { unsafe { SDL_ShowSimpleMessageBox(SDL_MESSAGEBOX_ERROR, c"reGranwich".as_ptr(), c.as_ptr(), std::ptr::null_mut()); } } }

struct Font { f: fontdue::Font, /** letter size for a line height of 1 */ size: f32, up: f32 }
impl Font {
    fn new(bytes: &[u8]) -> Option<Font> {
        let f = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).ok()?; let m = f.horizontal_line_metrics(100.0)?; let h = (m.ascent - m.descent) / 100.0;
        (h > 0.1).then(|| Font { size: 1.0 / h, up: m.ascent / 100.0 / h, f })
    }
    fn has(&self, s: &str) -> bool { s.chars().all(|c| c == ' ' || self.f.lookup_glyph_index(c) != 0) }
    fn width(&self, s: &str, h: f32) -> f32 { s.chars().map(|c| self.f.metrics(c, h * self.size).advance_width).sum() }
    /// the text in white, its letters in the transparency
    fn image(&self, s: &str, h: f32) -> Image {
        let px = h * self.size; let (iw, ih) = (self.width(s, h).ceil() as usize + 6, h.ceil() as usize + 6); let mut o = Image { w: iw, h: ih, px: [255, 255, 255, 0].repeat(iw * ih) }; let mut pen = 2.0;
        for c in s.chars() {
            let (m, cov) = self.f.rasterize(c, px); let (gx, gy) = ((pen + m.xmin as f32).round() as i32, (2.0 + h * self.up).round() as i32 - m.height as i32 - m.ymin);
            for y in 0..m.height { for x in 0..m.width { let (tx, ty) = (gx + x as i32, gy + y as i32); if (0..iw as i32).contains(&tx) && (0..ih as i32).contains(&ty) { let d = (ty as usize * iw + tx as usize) * 4 + 3; o.px[d] = o.px[d].max(cov[y * m.width + x]); } } }
            pen += m.advance_width;
        }
        o
    }
}

/// a picture on the graphics card
struct Tex { t: *mut SDL_Texture, w: f32, h: f32 }
impl Drop for Tex { fn drop(&mut self) { unsafe { SDL_DestroyTexture(self.t); } } }

/// The letters of the disc where it has them all, else the plain ones.
struct Fonts { menu: Option<Font>, plain: Font }
impl Fonts {
    fn of(&self, s: &str) -> &Font { self.menu.as_ref().filter(|f| f.has(s)).unwrap_or(&self.plain) }
    fn width(&self, s: &str, h: f32) -> f32 { self.of(s).width(s, h) }
}

struct Window {
    // textures go before the renderer, the renderer before SDL
    texts: HashMap<(u32, String), Tex>, icons: HashMap<String, Tex>, page: Option<(PageKey, Tex)>, rings: Option<((Scene, usize, usize), Tex)>, gears: Option<[Tex; 2]>, ground: Option<Tex>, logo: Option<Tex>,
    fonts: Fonts, art: Option<Art>, language: usize, icon_w: HashMap<&'static str, usize>, win: *mut SDL_Window, ren: *mut SDL_Renderer, full: bool, _sdl: Sdl,
}
type PageKey = (Scene, Vec<(art::Pic, bool)>, usize);
/// where the monitor of the last window lies: the game opens there, and so does the launcher after it
static PLACE: std::sync::Mutex<Option<screen::Place>> = std::sync::Mutex::new(None);
fn last_place() -> Option<screen::Place> { PLACE.lock().ok().and_then(|p| *p).or_else(|| screen::parse(&std::env::var(screen::ENV).ok()?)) }
struct Sdl; impl Drop for Sdl { fn drop(&mut self) { unsafe { SDL_Quit(); } } }
impl Drop for Window { fn drop(&mut self) {
    self.texts.clear(); self.icons.clear(); self.page = None; self.rings = None; self.gears = None; self.ground = None; self.logo = None;
    unsafe { if let Some(p) = screen::of(self.win) { if let Ok(mut l) = PLACE.lock() { *l = Some(p); } } SDL_DestroyRenderer(self.ren); SDL_DestroyWindow(self.win); }
} }

fn colour(i: Ink, own: bool) -> (u8, u8, u8) {
    match (i, own) {
        // the old menu's colours
        (Ink::Title | Ink::Label, false) => (242, 31, 16), (Ink::Text, false) => (49, 174, 241), (Ink::Lit, false) => (248, 230, 0), (Ink::Body, false) => (175, 238, 253),
        (Ink::Title, true) => (244, 196, 84), (Ink::Label | Ink::Text | Ink::Body, true) => (225, 240, 240), (Ink::Lit, true) => (248, 150, 46),
        (Ink::Small, _) => (168, 196, 215), (Ink::Done, _) => (120, 235, 120), (Ink::Wait, _) => (120, 140, 165),
    }
}

impl Window {
    fn open(paths: &Paths, size: Option<(u32, u32, bool)>, full: bool) -> Result<Window, String> {
        // SAFETY: SDL is set up first and torn down last (_sdl); every pointer is checked before use
        unsafe {
            SDL_SetAppMetadata(c"reGranwich".as_ptr(), std::ptr::null(), c"regranwich".as_ptr());
            if !SDL_Init(SDL_INIT_VIDEO | SDL_INIT_GAMEPAD) { return Err(format!("No window can be opened: {}", sdl_error())); }
            let sdl = Sdl; let d = screen::at(last_place()); let mut b = SDL_Rect::default(); let free = SDL_GetDisplayUsableBounds(d, &mut b) && b.w > 0;
            let (mut w, mut h, max) = size.map_or((1280, 720, false), |(w, h, m)| (w as i32, h as i32, m)); if free { w = w.min(b.w); h = h.min(b.h); }
            let mut flags = SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIGH_PIXEL_DENSITY; if full { flags |= SDL_WINDOW_FULLSCREEN; } if max { flags |= SDL_WINDOW_MAXIMIZED; }
            let win = screen::window(c"reGranwich", w, h, flags, d); let ren = if win.is_null() { std::ptr::null_mut() } else { SDL_CreateRenderer(win, std::ptr::null()) };
            if ren.is_null() { if !win.is_null() { SDL_DestroyWindow(win); } return Err(format!("No window can be opened: {}", sdl_error())); }
            SDL_SetRenderVSync(ren, 1); SDL_SetRenderDrawBlendMode(ren, SDL_BLENDMODE_BLEND); SDL_SetWindowMinimumSize(win, 480, 360);
            if let Some(mut i) = Image::read(ICON) { let s = SDL_CreateSurfaceFrom(i.w as c_int, i.h as c_int, SDL_PIXELFORMAT_RGBA32, i.px.as_mut_ptr().cast(), i.w as c_int * 4); if !s.is_null() { SDL_SetWindowIcon(win, s); SDL_DestroySurface(s); } }
            let mut w = Window { texts: HashMap::new(), icons: HashMap::new(), page: None, rings: None, gears: None, ground: None, logo: None, fonts: Fonts { menu: None, plain: Font::new(PLAIN).ok_or("the plain font")? }, art: None, language: usize::MAX,
                icon_w: ICON_LIST.lines().filter_map(|l| l.rsplit_once(' ')).filter_map(|(n, w)| Some((n, w.parse().ok()?))).collect(), win, ren, full, _sdl: sdl };
            w.dress(paths); Ok(w)
        }
    }
    /// takes the pictures from the disc's files, when they are there and again after a change of the language
    fn dress(&mut self, paths: &Paths) {
        let l = text::language(); if self.art.is_some() && self.language == l { return; }
        self.art = setup::files_ok(paths).then(|| Art::load(&paths.files.join("game").join("data"), l)).flatten(); self.language = l;
        self.fonts.menu = self.art.as_ref().and_then(|a| Font::new(&a.font)); self.page = None; self.rings = None; self.gears = None; self.texts.clear();
    }
    fn texture(&self, i: &Image, smooth: bool) -> Option<Tex> {
        if i.w == 0 || i.h == 0 { return None; }
        // SAFETY: px holds w * h * 4 bytes (Image)
        unsafe {
            let t = SDL_CreateTexture(self.ren, SDL_PIXELFORMAT_RGBA32, SDL_TEXTUREACCESS_STATIC, i.w as c_int, i.h as c_int); if t.is_null() { return None; }
            SDL_UpdateTexture(t, std::ptr::null(), i.px.as_ptr().cast(), i.w as c_int * 4); SDL_SetTextureBlendMode(t, SDL_BLENDMODE_BLEND);
            SDL_SetTextureScaleMode(t, if smooth { SDL_SCALEMODE_LINEAR } else { SDL_SCALEMODE_NEAREST }); Some(Tex { t, w: i.w as f32, h: i.h as f32 })
        }
    }
    fn blit(&self, t: &Tex, src: Option<SDL_FRect>, x: f32, y: f32, w: f32, h: f32, c: (u8, u8, u8), a: u8) {
        let d = SDL_FRect { x, y, w, h }; unsafe { SDL_SetTextureColorMod(t.t, c.0, c.1, c.2); SDL_SetTextureAlphaMod(t.t, a); SDL_RenderTexture(self.ren, t.t, src.as_ref().map_or(std::ptr::null(), |s| s), &d); }
    }
    fn fill(&self, x: f32, y: f32, w: f32, h: f32, c: (u8, u8, u8), a: u8) { let d = SDL_FRect { x, y, w, h }; unsafe { SDL_SetRenderDrawColor(self.ren, c.0, c.1, c.2, a); SDL_RenderFillRect(self.ren, &d); } }
    fn size(&self) -> (f32, f32) { let (mut w, mut h) = (0, 0); unsafe { SDL_GetRenderOutputSize(self.ren, &mut w, &mut h); } (w.max(1) as f32, h.max(1) as f32) }
    /// pixels for a unit of the menu, and where its left top is
    fn place(&self) -> (f32, f32, f32) { let (w, h) = self.size(); let k = (w / art::W as f32).min(h / art::H as f32); (k, ((w - 640.0 * k) / 2.0).round(), ((h - 480.0 * k) / 2.0).round()) }

    fn lay(&self, pages: &Pages<Real>, pad: Option<&str>) -> look::Look {
        look::lay(pages.page(), &pages.view(), &look::With { art: self.art.as_ref(), measure: &|s, h| self.fonts.width(s, h), icon: &|n, h| self.icon_w.get(n).map_or(h, |w| h * *w as f32 / ICON_H as f32), pad })
    }
    fn draw(&mut self, l: &look::Look) {
        unsafe { SDL_SetRenderDrawColor(self.ren, 0, 0, 0, 255); SDL_RenderClear(self.ren); }
        let ((w, h), (k, ox, oy)) = (self.size(), self.place()); let own = l.scene.is_none(); const PLAIN_C: (u8, u8, u8) = (255, 255, 255);
        if let (Some(s), Some(a)) = (l.scene, &self.art) {
            // the rings first, as wide as the window, then the page over them
            let wide = ((w / k).ceil() as usize).clamp(art::W, 4096); let key = (s, wide, self.language);
            if self.rings.as_ref().is_none_or(|r| r.0 != key) { let t = self.texture(&art::rings(a.scene(s), wide), true); self.rings = t.map(|t| (key, t)); }
            let key = (s, l.buttons.clone(), self.language); if self.page.as_ref().is_none_or(|p| p.0 != key) { let t = self.texture(&a.page(s, &l.buttons), true); self.page = t.map(|t| (key, t)); }
            if self.gears.is_none() { let g = a.gears(); self.gears = self.texture(&g[0], true).zip(self.texture(&g[1], true)).map(|g| g.into()); }
            if let Some((_, t)) = &self.rings { let tw = t.w * k; self.blit(t, None, (w - tw) / 2.0, oy, tw, 480.0 * k, PLAIN_C, 255); }
            if let Some((_, t)) = &self.page { self.blit(t, None, ox, oy, 640.0 * k, 480.0 * k, PLAIN_C, 255); }
        } else {
            if self.ground.is_none() { self.ground = Image::read(GROUND).and_then(|i| self.texture(&i, true)); self.logo = Image::read(LOGO).and_then(|i| self.texture(&i, true)); }
            if let Some(t) = &self.ground { let s = (w / t.w).max(h / t.h); let (sw, sh) = (w / s, h / s); self.blit(t, Some(SDL_FRect { x: t.w - sw, y: (t.h - sh) / 2.0, w: sw, h: sh }), 0.0, 0.0, w, h, (204, 204, 204), 255); }
            if let Some(t) = &self.logo { let lw = 372.0 * k; self.blit(t, None, (w - lw) / 2.0, oy + 9.0 * k, lw, lw * t.h / t.w, PLAIN_C, 255); }
        }
        if self.texts.len() > 400 { self.texts.clear(); }
        for c in &l.cmds { match c {
            Cmd::Text { s, x, y, h, ink, side } => {
                let px = (h * k).round().max(6.0); let key = (px as u32, s.clone());
                if !self.texts.contains_key(&key) { let i = self.fonts.of(s).image(s, px); if let Some(t) = self.texture(&i, true) { self.texts.insert(key.clone(), t); } }
                let Some(t) = self.texts.get(&key) else { continue }; let tw = t.w - 6.0;
                let (x, y) = ((ox + x * k - match side { Side::Left => 0.0, Side::Middle => tw / 2.0, Side::Right => tw }).round() - 2.0, (oy + y * k).round() - 2.0);
                let d = (k * h / 20.0).round().max(1.0); self.blit(t, None, x + d, y + d, t.w, t.h, (0, 0, 20), 190); self.blit(t, None, x, y, t.w, t.h, colour(*ink, own), 255);
            }
            Cmd::Icon { name, x, y, h } => {
                if !self.icons.contains_key(name) { if let Some(t) = icon(name).and_then(|i| self.texture(&i, false)) { self.icons.insert(name.clone(), t); } }
                if let Some(t) = self.icons.get(name) { let h = (h * k).round(); self.blit(t, None, (ox + x * k).round(), (oy + y * k).round(), (h * t.w / t.h).round(), h, PLAIN_C, 255); }
            }
            Cmd::Bar { x, y, w, h, part, ink } => {
                let (x, y, w, h, e) = ((ox + x * k).round(), (oy + y * k).round(), (w * k).round(), (h * k).round(), k.round().max(1.0)); let c = colour(*ink, own);
                self.fill(x, y, w, h, c, 255); self.fill(x + e, y + e, w - 2.0 * e, h - 2.0 * e, (0, 0, 24), 255); self.fill(x + 2.0 * e, y + 2.0 * e, ((w - 4.0 * e) * part).round(), h - 4.0 * e, c, 255);
            }
            Cmd::Mark { x, y, h, on, ink } => {
                let (x, y, h, e) = ((ox + x * k).round(), (oy + y * k).round(), (h * k).round(), k.round().max(1.0)); let c = colour(*ink, own);
                self.fill(x, y, h, h, c, 255); self.fill(x + e, y + e, h - 2.0 * e, h - 2.0 * e, (0, 0, 24), 255); if *on { self.fill(x + 3.0 * e, y + 3.0 * e, h - 6.0 * e, h - 6.0 * e, c, 255); }
            }
            Cmd::Gear { x, y, h, on } => if let Some(g) = &self.gears { let t = &g[*on as usize]; self.blit(t, None, ox + x * k, oy + y * k, h * k * t.w / t.h, h * k, PLAIN_C, 255); },
            Cmd::Panel { x, y, w, h } => { let (x, y, w, h, e) = ((ox + x * k).round(), (oy + y * k).round(), (w * k).round(), (h * k).round(), k.round().max(1.0)); let c = colour(Ink::Title, own);
                self.fill(x, y, w, h, (0, 0, 24), 190); for (x, y, w, h) in [(x, y, w, e), (x, y + h - e, w, e), (x, y, e, h), (x + w - e, y, e, h)] { self.fill(x, y, w, h, c, 255); } }
        } }
    }
    /// the window's picture as it is about to be shown (tests)
    fn shot(&self, file: &str) { unsafe { let s = SDL_RenderReadPixels(self.ren, std::ptr::null()); if let Ok(c) = CString::new(file) { if s.is_null() || !SDL_SaveBMP(s, c.as_ptr()) { eprintln!("[launcher] no picture: {}", sdl_error()); } } SDL_DestroySurface(s); } }
}

fn icon(name: &str) -> Option<Image> {
    let mut at = 0;
    for l in ICON_LIST.lines() { let (n, w) = l.rsplit_once(' ')?; let w: usize = w.parse().ok()?; let len = w * ICON_H * 4; if n == name { return Some(Image { w, h: ICON_H, px: ICONS.get(at..at + len)?.to_vec() }); } at += len; }
    None
}

/// what the system's file window answered, from whatever thread it answers on
static PICKED: Mutex<Vec<(What, Result<PathBuf, ()>)>> = Mutex::new(Vec::new());
unsafe extern "C" fn chosen(user: *mut c_void, files: *const *const c_char, _: c_int) {
    // SAFETY: `user` is the box of `ask`, given back once; `files` is SDL's list, ended by a null
    let what = unsafe { *Box::from_raw(user.cast::<What>()) };
    let r = if files.is_null() { eprintln!("[launcher] no file window: {}", sdl_error()); Err(()) } else { let f = unsafe { *files }; if f.is_null() { return; } Ok(PathBuf::from(unsafe { CStr::from_ptr(f) }.to_string_lossy().into_owned())) };
    if let Ok(mut p) = PICKED.lock() { p.push((what, r)); }
}
fn ask(win: *mut SDL_Window, what: What, folder: bool) {
    struct Filter([SDL_DialogFileFilter; 1]);
    // SAFETY: two pointers to constant texts, never written
    unsafe impl Sync for Filter {}
    static IMAGES: Filter = Filter([SDL_DialogFileFilter { name: c"Disc image".as_ptr(), pattern: c"cue;bin;iso;CUE;BIN;ISO".as_ptr() }]);
    let user = Box::into_raw(Box::new(what)).cast();
    unsafe { if folder { SDL_ShowOpenFolderDialog(Some(chosen), user, win, std::ptr::null(), false); } else { SDL_ShowOpenFileDialog(Some(chosen), user, win, IMAGES.0.as_ptr(), 1, std::ptr::null(), false); } }
}

/// A direction held down goes on by itself: after 0.4 s, then nine times a second.
#[derive(Default)]
pub struct Held { key: Option<Key>, next: Option<Instant> }
impl Held {
    /// the direction held now; the answer: is it a step?
    pub fn step(&mut self, now: Option<Key>, t: Instant) -> Option<Key> {
        if now != self.key { self.key = now; self.next = now.map(|_| t + Duration::from_millis(400)); return now; }
        if now.is_some() && self.next.is_some_and(|n| t >= n) { self.next = Some(t + Duration::from_millis(110)); return now; }
        None
    }
}
/// the direction of a stick, with a gap so that it does not flutter at the edge
fn stick(x: i16, y: i16, held: bool) -> Option<Key> {
    let (x, y) = (x as i32, y as i32); if x.abs().max(y.abs()) < if held { 12000 } else { 18000 } { return None; }
    Some(if y.abs() >= x.abs() { if y > 0 { Key::Down } else { Key::Up } } else if x > 0 { Key::Right } else { Key::Left })
}

/// all controllers together: any of them moves the menu
#[derive(Default)]
struct Padlist { open: Vec<(SDL_JoystickID, *mut SDL_Gamepad)>, held: Held, triggers: [bool; 2] }
impl Padlist {
    fn add(&mut self, id: SDL_JoystickID) { if self.open.iter().any(|p| p.0 == id) { return; } let g = unsafe { SDL_OpenGamepad(id) }; if !g.is_null() { self.open.push((id, g)); } }
    fn remove(&mut self, id: SDL_JoystickID) { self.open.retain(|p| if p.0 == id { unsafe { SDL_CloseGamepad(p.1); } false } else { true }); }
    fn direction(&self) -> Option<(SDL_JoystickID, Key)> {
        for (id, g) in &self.open { unsafe {
            for (b, k) in [(SDL_GAMEPAD_BUTTON_DPAD_UP, Key::Up), (SDL_GAMEPAD_BUTTON_DPAD_DOWN, Key::Down), (SDL_GAMEPAD_BUTTON_DPAD_LEFT, Key::Left), (SDL_GAMEPAD_BUTTON_DPAD_RIGHT, Key::Right)] { if SDL_GetGamepadButton(*g, b) { return Some((*id, k)); } }
            if let Some(k) = stick(SDL_GetGamepadAxis(*g, SDL_GAMEPAD_AXIS_LEFTX), SDL_GetGamepadAxis(*g, SDL_GAMEPAD_AXIS_LEFTY), self.held.key.is_some()) { return Some((*id, k)); }
        } }
        None
    }
    /// a trigger pressed since the last look, as DirectInput's button number
    fn trigger(&mut self) -> Option<u32> {
        let mut r = None;
        for (i, a) in [SDL_GAMEPAD_AXIS_LEFT_TRIGGER, SDL_GAMEPAD_AXIS_RIGHT_TRIGGER].into_iter().enumerate() { let down = self.open.iter().any(|p| unsafe { SDL_GetGamepadAxis(p.1, a) } > 16384); if down && !self.triggers[i] { r = Some(6 + i as u32); } self.triggers[i] = down; }
        r
    }
    /// the pictures that fit this controller
    fn set(&self, id: SDL_JoystickID) -> &'static str {
        let (v, p, t) = unsafe { (SDL_GetGamepadVendorForID(id), SDL_GetGamepadProductForID(id), SDL_GetGamepadTypeForID(id).0) };
        crate::padset::SETS[crate::padset::set_for(v, p, t, std::env::var("SteamDeck").as_deref() == Ok("1")) as usize]
    }
}
impl Drop for Padlist { fn drop(&mut self) { for p in &self.open { unsafe { SDL_CloseGamepad(p.1); } } } }

/// REGRANWICH_LAUNCHER_TEST="<folder>;<step>,<step>..." (tests without a player): up down left right ok back, pad (as if a controller was used), key:<SDL scancode>,
/// joy (a controller inside this program appears), press:<SDL button>, tilt:<axis>=<value>, click:<x>x<y> (units of the menu),
/// size:<w>x<h>, building:<part> (that page, with nothing built), shot:<name> (the window's picture as <folder>/<name>.bmp), wait:<ms>, work (until the copy or build has ended)
struct Test { dir: String, steps: std::collections::VecDeque<String>, until: Instant, joy: *mut SDL_Joystick, down: Option<i32> }
impl Test { fn new() -> Option<Test> { let v = std::env::var("REGRANWICH_LAUNCHER_TEST").ok()?; let (d, s) = v.split_once(';')?; Some(Test { dir: d.into(), steps: s.split(',').map(String::from).collect(), until: Instant::now(), joy: std::ptr::null_mut(), down: None }) } }

/// One opening of the window, until the game is to start (Some) or the player quits (None).
fn session(pages: &mut Pages<Real>, test: &mut Option<Test>) -> Result<Option<Start>, String> {
    pages.host.options.read(); let mut edition = pages.host.paths().edition; let (size, full) = pages.host.options.window(); let mut settle = screen::Settle::new(last_place()); let mut w = Window::open(pages.host.paths(), size, full)?; let mut pads = Padlist::default(); let mut pad: Option<&'static str> = None;
    unsafe { let m = SDL_GetCurrentDisplayMode(SDL_GetDisplayForWindow(w.win)); if !m.is_null() { pages.host.options.lines = ((*m).h as f32 * (*m).pixel_density) as u32; } }
    let mut redraw = true; let mut art = 0;
    loop {
        // SAFETY: the event is SDL's plain union; each field is read for the event type it belongs to
        let mut ev: SDL_Event = unsafe { std::mem::zeroed() }; let mut outs: Vec<Out> = Vec::new();
        let busy = pages.host_working() || test.is_some(); let mut got = unsafe { SDL_WaitEventTimeout(&mut ev, if pads.held.key.is_some() || busy { 15 } else { 50 }) };
        while got {
            redraw = true;
            match SDL_EventType(unsafe { ev.r#type }) {
                SDL_EVENT_QUIT | SDL_EVENT_WINDOW_CLOSE_REQUESTED => outs.push(pages.close()),
                SDL_EVENT_DROP_FILE => { let d = unsafe { ev.drop.data }; if !d.is_null() { pages.picked(&PathBuf::from(unsafe { CStr::from_ptr(d) }.to_string_lossy().into_owned())); } }
                SDL_EVENT_MOUSE_MOTION | SDL_EVENT_MOUSE_BUTTON_DOWN => {
                    let down = SDL_EventType(unsafe { ev.r#type }) == SDL_EVENT_MOUSE_BUTTON_DOWN; unsafe { SDL_ConvertEventToRenderCoordinates(w.ren, &mut ev); }
                    let (x, y) = unsafe { if down { (ev.button.x, ev.button.y) } else { (ev.motion.x, ev.motion.y) } }; let (k, ox, oy) = w.place(); let (x, y) = ((x - ox) / k, (y - oy) / k);
                    let hit = under(&w.lay(pages, pad), (x, y));
                    if let Some(i) = hit { if !down { pages.point(i); } else if unsafe { ev.button.button } == SDL_BUTTON_LEFT as u8 { pad = None; outs.push(pages.click(i)); } }
                }
                SDL_EVENT_MOUSE_WHEEL => { pages.key(if unsafe { ev.wheel.y } > 0.0 { Key::Up } else { Key::Down }); }
                SDL_EVENT_KEY_DOWN => { pad = None; let (c, again) = unsafe { (ev.key.scancode, ev.key.repeat) }; if let Some(o) = keyboard(pages, &mut w, c, again) { outs.push(o); } }
                SDL_EVENT_GAMEPAD_ADDED => pads.add(unsafe { ev.gdevice.which }),
                SDL_EVENT_GAMEPAD_REMOVED => pads.remove(unsafe { ev.gdevice.which }),
                SDL_EVENT_GAMEPAD_BUTTON_DOWN => {
                    let (id, b) = unsafe { (ev.gbutton.which, ev.gbutton.button as i32) }; pad = Some(pads.set(id));
                    if pages.waiting() { if let Some(d) = livejoy::BUTTONS.iter().find(|x| x.1 as i32 == b) { pages.code(PAD + d.0 as u32); } }
                    else if b == SDL_GAMEPAD_BUTTON_SOUTH.0 || b == SDL_GAMEPAD_BUTTON_START.0 { outs.push(pages.key(Key::Select)); } else if b == SDL_GAMEPAD_BUTTON_EAST.0 || b == SDL_GAMEPAD_BUTTON_BACK.0 { outs.push(pages.key(Key::Back)); }
                }
                _ => {}
            }
            got = unsafe { SDL_PollEvent(&mut ev) };
        }
        if unsafe { settle.step(w.win) } { redraw = true; }
        let dir = pads.direction(); if let Some((id, _)) = dir { let s = pads.set(id); if pad != Some(s) { pad = Some(s); redraw = true; } }
        if let Some(k) = pads.held.step(dir.map(|d| d.1), Instant::now()) { pages.key(k); redraw = true; }
        if let Some(t) = pads.trigger() { if pages.waiting() { pages.code(PAD + t); redraw = true; } }
        for (what, r) in PICKED.lock().map(|mut p| std::mem::take(&mut *p)).unwrap_or_default() { redraw = true; match (what, r) { (w, Err(())) => pages.browse(w), (What::Disc, Ok(p)) => pages.picked(&p), (What::Tool(i), Ok(p)) => pages.tool_picked(i, &p) } }
        let mut shot = None;
        if let Some(t) = test.as_mut().filter(|t| Instant::now() >= t.until) {
            redraw = true;
            // a pressed button is let go at the next step
            if let Some(b) = t.down.take() { unsafe { SDL_SetJoystickVirtualButton(t.joy, b, false); } t.steps.push_front("wait:30".into()); }
            match t.steps.pop_front().as_deref().map(|s| s.split_once(':').unwrap_or((s, ""))) {
                Some(("up", _)) => { pages.key(Key::Up); } Some(("down", _)) => { pages.key(Key::Down); } Some(("left", _)) => { pages.key(Key::Left); } Some(("right", _)) => { pages.key(Key::Right); }
                Some(("ok", _)) => outs.push(pages.key(Key::Select)), Some(("back", _)) => outs.push(pages.key(Key::Back)), Some(("pad", _)) => pad = Some("xbox"),
                Some(("key", c)) => if let Some(o) = keyboard(pages, &mut w, SDL_Scancode(c.parse().unwrap_or(0)), false) { outs.push(o); },
                Some(("joy", _)) => unsafe {
                    let mut d: SDL_VirtualJoystickDesc = std::mem::zeroed(); d.version = std::mem::size_of::<SDL_VirtualJoystickDesc>() as u32; d.r#type = SDL_JOYSTICK_TYPE_GAMEPAD.0 as u16; d.naxes = 6; d.nbuttons = 15; d.vendor_id = 0x54c; d.product_id = 0xce6;
                    let id = SDL_AttachVirtualJoystick(&d); t.joy = SDL_OpenJoystick(id); if t.joy.is_null() { return Err(format!("no test controller: {}", sdl_error())); } t.until = Instant::now() + Duration::from_millis(100);
                },
                Some(("press", b)) => { let b = b.parse().unwrap_or(0); unsafe { SDL_SetJoystickVirtualButton(t.joy, b, true); } t.down = Some(b); t.until = Instant::now() + Duration::from_millis(60); }
                Some(("tilt", s)) => { if let Some((a, v)) = s.split_once('=') { unsafe { SDL_SetJoystickVirtualAxis(t.joy, a.parse().unwrap_or(0), v.parse().unwrap_or(0)); } } t.until = Instant::now() + Duration::from_millis(60); }
                Some(("click", s)) => if let Some((a, b)) = s.split_once('x') { let p = (a.parse().unwrap_or(0.0), b.parse().unwrap_or(0.0)); if let Some(i) = under(&w.lay(pages, pad), p) { pages.point(i); pad = None; outs.push(pages.click(i)); } },
                Some(("size", s)) => if let Some((a, b)) = s.split_once('x') { unsafe { SDL_SetWindowSize(w.win, a.parse().unwrap_or(640), b.parse().unwrap_or(480)); SDL_SyncWindow(w.win); } },
                Some(("building", n)) => { pages.host.pretend = Some(Work { text: "regranwich v0.1.0".into(), stage: "cargo".into(), part: n.parse().ok(), ..Default::default() }); pages.show(Page::Building); }
                Some(("drop", f)) => pages.picked(&PathBuf::from(f)),
                Some(("shot", n)) => shot = Some(format!("{}/{n}.bmp", t.dir)), Some(("wait", n)) => t.until = Instant::now() + Duration::from_millis(n.parse().unwrap_or(0)),
                Some(("work", _)) => if pages.host_working() { t.steps.push_front("work".into()); }, Some((x, _)) => return Err(format!("REGRANWICH_LAUNCHER_TEST: {x}?")), None => return Ok(None),
            }
        }
        pages.poll();
        for o in outs { match o {
            Out::Nothing => {} Out::Quit => return Ok(None), Out::Start(s) => return Ok(Some(s)),
            // a file window cannot be used with a controller
            Out::PickImage | Out::PickFolder if pad.is_some() => pages.browse(What::Disc), Out::PickToolFolder(i) if pad.is_some() => pages.browse(What::Tool(i)),
            Out::PickImage => ask(w.win, What::Disc, false), Out::PickFolder => ask(w.win, What::Disc, true), Out::PickToolFolder(i) => ask(w.win, What::Tool(i), true),
        } }
        // the fullscreen line of the video page works at once, as in the game
        let full = pages.host.options.window().1; if full != w.full { w.full = full; unsafe { SDL_SetWindowFullscreen(w.win, full); } redraw = true; }
        if redraw || busy {
            // the disc's files may have just come, or another language been chosen
            if art == 0 || w.language != text::language() || edition != pages.host.paths().edition { edition = pages.host.paths().edition; w.dress(pages.host.paths()); if w.art.is_some() { desktop::install(); } } art = (art + 1) % 60;
            let l = w.lay(pages, pad); w.draw(&l); if let Some(s) = &shot { w.shot(s); } unsafe { SDL_RenderPresent(w.ren); } redraw = false;
        }
    }
}

/// the item at a place of the menu
fn under(l: &look::Look, (x, y): (f32, f32)) -> Option<usize> { l.hits.iter().find(|(_, [a, b, c, d])| (*a..a + c).contains(&x) && (*b..b + d).contains(&y)).map(|h| h.0) }

fn keyboard(pages: &mut Pages<Real>, w: &mut Window, c: SDL_Scancode, again: bool) -> Option<Out> {
    if pages.waiting() { if c == SDL_SCANCODE_ESCAPE { return Some(pages.key(Key::Back)); } if let (Some(k), false) = (options::code_of(c.0 as u32), again) { pages.code(k); } return None; }
    let k = match c {
        SDL_SCANCODE_UP => Key::Up, SDL_SCANCODE_DOWN => Key::Down, SDL_SCANCODE_LEFT => Key::Left, SDL_SCANCODE_RIGHT => Key::Right, _ if again => return None,
        SDL_SCANCODE_RETURN | SDL_SCANCODE_KP_ENTER | SDL_SCANCODE_SPACE => Key::Select, SDL_SCANCODE_ESCAPE | SDL_SCANCODE_BACKSPACE => Key::Back,
        SDL_SCANCODE_F11 => { pages.host.options.turn_fullscreen(); let _ = w; return None; }
        _ => return None,
    };
    Some(pages.key(k))
}

/// The launcher, from its window's opening to the last closing: after each game it is there again.
pub fn run(paths: &Paths) -> Result<u8, String> {
    let mut pages = Pages::new(Real::new(paths.clone())); let mut test = Test::new();
    while let Some(s) = session(&mut pages, &mut test)? {
        let r = setup::game_command(pages.host.paths(), s).and_then(|mut c| { if let Some(p) = last_place() { c.env(screen::ENV, screen::text(p)); } c.status().map_err(|e| e.to_string()) });
        pages.ended(match r {
            Ok(s) if s.success() => None,
            Ok(s) => Some(format!("{} ({s})", tr("The game did not end properly."))),
            Err(e) => Some(format!("{} {e}", tr("The game did not start:"))),
        });
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_held_direction_repeats() {
        let mut h = Held::default(); let t = Instant::now(); let ms = |n| t + Duration::from_millis(n); let d = Some(Key::Down);
        assert_eq!((h.step(d, t), h.step(d, ms(300)), h.step(d, ms(401)), h.step(d, ms(450)), h.step(d, ms(520))), (d, None, d, None, d)); assert_eq!((h.step(None, ms(530)), h.step(Some(Key::Up), ms(540))), (None, Some(Key::Up)));
    }
    #[test]
    fn sticks() { assert_eq!((stick(0, 20000, false), stick(-20000, 100, false), stick(15000, 0, false), stick(15000, 0, true), stick(0, i16::MIN, false)), (Some(Key::Down), Some(Key::Left), None, Some(Key::Right), Some(Key::Up))); }
    #[test]
    fn every_picture_the_pages_name_is_there() {
        for s in crate::padset::SETS { for b in ["south", "east", "west", "north", "lb", "rb", "lt", "rt", "start"] { assert!(icon(&format!("{s}_{b}")).is_some(), "{s} {b}"); } }
        assert!(icon("key_enter").is_some() && icon("key_ESC").is_some() && icon("nothing").is_none());
    }
    #[test]
    fn the_plain_font_has_the_words() { let f = Font::new(PLAIN).unwrap(); assert!(f.has("Fran\u{e7}ais ~ ... 100 %") && f.width("aa", 20.0) > f.width("a", 20.0)); let i = f.image("A", 20.0); assert!(i.px.chunks(4).any(|p| p[3] > 200)); assert!(Font::new(b"no font").is_none()); }
}
