//! The on-screen window of a live run (playable build; sdl3-sys 0.7 as the engine family's
//! window and keyboard layer; gamepads go through the shared retro-sdl crate, not here). Opens an SDL3
//! window, hands its native handles to the GL presenter (retro-wgpu WindowHandles: Wayland, X11, Win32) and turns SDL
//! events into the host's `Ev`. Game-agnostic.

use crate::liveinput::{AltEnter, Ev, KeyFor, LiveWindow};
use retro_wgpu::present::WindowHandles;
use sdl3_sys::everything::*;
use std::ffi::CStr;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

pub struct SdlWindow {
    win: *mut SDL_Window,
    alt_enter: AltEnter,
    /// the size and maximized state last told, and one that is not at rest yet
    told: (u32, u32, bool),
    moving: Option<((u32, u32, bool), Instant)>,
    /// when the mouse last moved (in fullscreen its pointer goes after a while), and whether it is hidden
    mouse: Instant,
    hidden: bool,
    diag: Vec<(Instant, String)>,
    settle: crate::screen::Settle,
}
/// REGRANWICH_DIAG_WINDOW=<second>:<what>[;...] (diagnostic; no real input): Alt+Enter as events of this window alone (`altenter`), a new size
/// (`<w>x<h>`), `max` and `restore`, each at that second.
fn diag_window() -> Vec<(Instant, String)> {
    let Ok(v) = std::env::var("REGRANWICH_DIAG_WINDOW") else { return vec![] };
    v.split(';').map(|x| { let (t, w) = x.split_once(':').expect("REGRANWICH_DIAG_WINDOW=<second>:<what>"); (Instant::now() + Duration::from_secs_f64(t.parse().expect("a second")), w.to_string()) }).collect()
}
/// How the window opens; its size in points.
#[derive(Clone, Copy, Debug)]
pub struct Opening { pub w: u32, pub h: u32, pub fullscreen: bool, pub maximized: bool, /** never larger than the monitor's free area */ pub fit: bool, /** the launcher's monitor */ pub on: Option<crate::screen::Place> }
/// A size made to fit into an area, its shape kept.
pub fn fitted(size: (u32, u32), area: (u32, u32)) -> (u32, u32) {
    let s = (area.0 as f64 / size.0 as f64).min(area.1 as f64 / size.1 as f64);
    if s >= 1.0 { size } else { ((size.0 as f64 * s) as u32, (size.1 as f64 * s) as u32) }
}

unsafe fn mode(d: SDL_DisplayID) -> Option<(u32, u32)> {
    let m = SDL_GetCurrentDisplayMode(d); if m.is_null() { return None; }
    let p = |v: i32| (v as f32 * (*m).pixel_density).round().max(0.0) as u32; Some((p((*m).w), p((*m).h))).filter(|s| s.0 > 0 && s.1 > 0)
}
/// the size in pixels of the monitor the window will open on
pub fn monitor_at(on: Option<crate::screen::Place>) -> Option<(u32, u32)> { unsafe { if SDL_Init(SDL_INIT_VIDEO) { mode(crate::screen::at(on)) } else { None } } }

impl SdlWindow {
    /// SDL video, a resizable window, and its native handles for the presenter.
    ///
    /// # Safety
    /// Call on the thread that runs the game (SDL's video thread); the handles live as long as the window.
    pub unsafe fn open(title: &CStr, o: Opening) -> Result<(SdlWindow, WindowHandles), String> {
        unsafe {
            if !SDL_Init(SDL_INIT_VIDEO) { return Err("SDL_Init failed".into()); }
            let win = {
                let d = crate::screen::at(o.on); let (mut w, mut h) = (o.w, o.h); let mut b = SDL_Rect { x: 0, y: 0, w: 0, h: 0 };
                if o.fit && SDL_GetDisplayUsableBounds(d, &mut b) && b.w > 0 && b.h > 0 { (w, h) = fitted((w, h), (b.w as u32, b.h as u32)); }
                let mut f = SDL_WINDOW_RESIZABLE;
                if o.maximized { f = f | SDL_WINDOW_MAXIMIZED; }
                // fullscreen without a mode of its own: the monitor's own mode stays, and leaving it gives the window of this size
                if o.fullscreen { f = f | SDL_WINDOW_FULLSCREEN; }
                crate::screen::window(title, w as i32, h as i32, f, d)
            };
            if win.is_null() { return Err("SDL_CreateWindow failed".into()); }
            if o.fullscreen || o.maximized { SDL_SyncWindow(win); }   // the size the monitor or the desktop gives it
            let props = SDL_GetWindowProperties(win);
            let driver = CStr::from_ptr(SDL_GetCurrentVideoDriver()).to_string_lossy().into_owned();
            let handles = match driver.as_str() {
                "wayland" => {
                    let d = SDL_GetPointerProperty(props, SDL_PROP_WINDOW_WAYLAND_DISPLAY_POINTER, std::ptr::null_mut());
                    let s = SDL_GetPointerProperty(props, SDL_PROP_WINDOW_WAYLAND_SURFACE_POINTER, std::ptr::null_mut());
                    WindowHandles::wayland(NonNull::new(d).ok_or("no wl_display")?, NonNull::new(s).ok_or("no wl_surface")?)
                }
                "x11" => {
                    let d = SDL_GetPointerProperty(props, SDL_PROP_WINDOW_X11_DISPLAY_POINTER, std::ptr::null_mut());
                    let screen = SDL_GetNumberProperty(props, SDL_PROP_WINDOW_X11_SCREEN_NUMBER, 0) as i32;
                    let x = SDL_GetNumberProperty(props, SDL_PROP_WINDOW_X11_WINDOW_NUMBER, 0) as u64;
                    WindowHandles::xlib(NonNull::new(d), screen, x)
                }
                "windows" => {
                    let hwnd = SDL_GetPointerProperty(props, SDL_PROP_WINDOW_WIN32_HWND_POINTER, std::ptr::null_mut());
                    let hinst = SDL_GetPointerProperty(props, SDL_PROP_WINDOW_WIN32_INSTANCE_POINTER, std::ptr::null_mut());
                    WindowHandles::win32(std::num::NonZeroIsize::new(hwnd as isize).ok_or("no HWND")?, std::num::NonZeroIsize::new(hinst as isize))
                }
                other => return Err(format!("video driver {other} not supported")),
            };
            let mut me = SdlWindow { win, alt_enter: AltEnter::default(), told: (0, 0, false), moving: None, mouse: Instant::now(), hidden: false, diag: diag_window(), settle: crate::screen::Settle::new(o.on) };
            me.told = me.state().unwrap_or((o.w, o.h, o.maximized));
            Ok((me, handles))
        }
    }
    /// the size in pixels of the monitor the window is on
    pub fn monitor(&self) -> Option<(u32, u32)> { unsafe { mode(SDL_GetDisplayForWindow(self.win)) } }
    /// where that monitor lies
    pub fn place(&self) -> Option<crate::screen::Place> { unsafe { crate::screen::of(self.win) } }
    /// its lines (0 = not known)
    pub fn monitor_lines(&self) -> u32 { self.monitor().map_or(0, |m| m.1) }
    fn flag(&self, f: SDL_WindowFlags) -> bool { unsafe { SDL_GetWindowFlags(self.win) }.0 & f.0 != 0 }
    /// the window's size in points
    pub fn size(&self) -> (u32, u32) {
        let (mut w, mut h) = (0i32, 0i32);
        unsafe { SDL_GetWindowSize(self.win, &mut w, &mut h); }
        (w.max(1) as u32, h.max(1) as u32)
    }
    /// Size without fullscreen and maximized; a maximized window keeps the size it had before. None in fullscreen or minimized.
    fn state(&self) -> Option<(u32, u32, bool)> {
        if self.flag(SDL_WINDOW_FULLSCREEN) || self.flag(SDL_WINDOW_MINIMIZED) { return None; }
        if self.flag(SDL_WINDOW_MAXIMIZED) { return (self.told.0 > 0).then_some((self.told.0, self.told.1, true)); }
        let (w, h) = self.size(); Some((w, h, false))
    }
    fn diag_step(&mut self) {
        let Some(i) = self.diag.iter().position(|d| d.0 <= Instant::now()) else { return };
        let (_, what) = self.diag.remove(i);
        eprintln!("live: DIAGNOSTIC window: {what}");
        unsafe { match what.as_str() {
            "max" => { SDL_MaximizeWindow(self.win); }
            "restore" => { SDL_RestoreWindow(self.win); }
            "altenter" => for (down, repeat) in [(true, false), (true, true), (false, false)] {
                let mut e = SDL_Event::default(); let k = SDL_KeyboardEvent { r#type: if down { SDL_EVENT_KEY_DOWN } else { SDL_EVENT_KEY_UP }, scancode: SDL_SCANCODE_RETURN, r#mod: SDL_KMOD_LALT, down, repeat, ..Default::default() };
                e.key = k; SDL_PushEvent(&mut e);
            },
            _ => { let (w, h) = what.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))).expect("REGRANWICH_DIAG_WINDOW: a size"); SDL_SetWindowSize(self.win, w, h); }
        } }
    }
    /// In fullscreen the mouse pointer goes when it has not moved for two seconds.
    fn pointer(&mut self) {
        let hide = self.mouse.elapsed() > Duration::from_secs(2) && self.flag(SDL_WINDOW_FULLSCREEN);
        if hide != self.hidden { self.hidden = hide; unsafe { if hide { SDL_HideCursor(); } else { SDL_ShowCursor(); } } }
    }

    /// The window's drawable size in pixels (the presenter's surface).
    pub fn pixel_size(&self) -> (u32, u32) {
        let (mut w, mut h) = (0i32, 0i32);
        unsafe { SDL_GetWindowSizeInPixels(self.win, &mut w, &mut h); }
        (w.max(1) as u32, h.max(1) as u32)
    }
}

impl LiveWindow for SdlWindow {
    fn pump(&mut self) -> Vec<Ev> {
        let mut out = Vec::new(); crate::stall::LOOKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.diag_step(); unsafe { self.settle.step(self.win); }
        let mut ev = SDL_Event::default();
        while unsafe { SDL_PollEvent(&mut ev) } {
            let ty = SDL_EventType(unsafe { ev.r#type });
            match ty {
                SDL_EVENT_QUIT | SDL_EVENT_WINDOW_CLOSE_REQUESTED => out.push(Ev::Close),
                SDL_EVENT_WINDOW_FOCUS_GAINED => out.push(Ev::Focus(true)),
                SDL_EVENT_WINDOW_FOCUS_LOST => { self.alt_enter.forget(); out.push(Ev::Focus(false)); }
                SDL_EVENT_WINDOW_RESIZED => { let (w, h) = unsafe { (ev.window.data1, ev.window.data2) }; out.push(Ev::Resize { w: w.max(1) as u32, h: h.max(1) as u32 }); }
                SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED => { let (w, h) = unsafe { (ev.window.data1, ev.window.data2) }; out.push(Ev::Surface { w: w.max(1) as u32, h: h.max(1) as u32 }); }
                SDL_EVENT_MOUSE_MOTION => { self.mouse = Instant::now(); let m = unsafe { ev.motion }; out.push(Ev::Motion { x: m.x, y: m.y }); }
                SDL_EVENT_MOUSE_BUTTON_DOWN | SDL_EVENT_MOUSE_BUTTON_UP => {
                    let b = unsafe { ev.button };
                    out.push(Ev::Button { button: b.button, down: b.down, x: b.x, y: b.y });
                }
                SDL_EVENT_KEY_DOWN | SDL_EVENT_KEY_UP => {
                    let k = unsafe { ev.key };
                    let code = k.scancode.0 as u32;
                    match self.alt_enter.key(code, k.down, k.repeat, k.r#mod.0 & SDL_KMOD_ALT.0 != 0) {
                        KeyFor::Game => out.push(Ev::Key { scancode: code, down: k.down, repeat: k.repeat }),
                        KeyFor::Switch => out.push(Ev::AltEnter),
                        KeyFor::Nobody => {}
                    }
                }
                _ => {}
            }
        }
        self.pointer();
        out
    }
    fn fullscreen(&self) -> bool { self.flag(SDL_WINDOW_FULLSCREEN) }
    fn set_fullscreen(&mut self, on: bool) {
        self.mouse = Instant::now();
        if !unsafe { SDL_SetWindowFullscreen(self.win, on) } { eprintln!("live: fullscreen {on} refused: {}", unsafe { CStr::from_ptr(SDL_GetError()) }.to_string_lossy()); }
    }
    fn refresh_hz(&self) -> f32 { unsafe { let m = SDL_GetCurrentDisplayMode(SDL_GetDisplayForWindow(self.win)); if m.is_null() { 0.0 } else { (*m).refresh_rate } } }
    // on the way into and out of fullscreen the size and the state do not change together, hence the rest of a second
    fn new_size(&mut self) -> Option<(u32, u32, bool)> {
        let Some(s) = self.state() else { self.moving = None; return None };
        if s == self.told { self.moving = None; return None; }
        match self.moving { Some((m, t)) if m == s => if t.elapsed() >= Duration::from_secs(1) { self.moving = None; self.told = s; eprintln!("live: window {}x{}{}", s.0, s.1, if s.2 { ", maximized" } else { "" }); return Some(s); }, _ => self.moving = Some((s, Instant::now())) }
        None
    }
    fn message_box(&mut self, caption: &str, text: &str, buttons: &[(u32, &str)]) -> u32 {
        let c = |t: &str| std::ffi::CString::new(t.replace('\0', " ")).unwrap_or_default();
        let (title, message) = (c(caption), c(text));
        let labels: Vec<std::ffi::CString> = buttons.iter().map(|b| c(b.1)).collect();
        let last = buttons.len().saturating_sub(1);
        let data: Vec<SDL_MessageBoxButtonData> = buttons.iter().zip(&labels).enumerate().map(|(i, (b, l))| SDL_MessageBoxButtonData {
            flags: if i == 0 { SDL_MESSAGEBOX_BUTTON_RETURNKEY_DEFAULT } else if i == last { SDL_MESSAGEBOX_BUTTON_ESCAPEKEY_DEFAULT } else { SDL_MessageBoxButtonFlags::default() },
            buttonID: b.0 as i32, text: l.as_ptr() }).collect();
        let mb = SDL_MessageBoxData { flags: SDL_MESSAGEBOX_INFORMATION, window: self.win, title: title.as_ptr(), message: message.as_ptr(),
                                      numbuttons: data.len() as i32, buttons: data.as_ptr(), colorScheme: std::ptr::null() };
        let mut id = -1i32;
        if !unsafe { SDL_ShowMessageBox(&mb, &mut id) } || id < 0 { return buttons.last().map(|b| b.0).unwrap_or(1); }
        id as u32
    }
}

impl Drop for SdlWindow {
    fn drop(&mut self) { unsafe { SDL_DestroyWindow(self.win); SDL_Quit(); } }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_window_fits_the_monitor() {
        use super::fitted;
        assert_eq!(fitted((1708, 960), (1920, 1040)), (1708, 960)); assert_eq!(fitted((1708, 960), (1280, 760)), (1280, 719)); assert_eq!(fitted((1280, 960), (1280, 720)), (960, 720));
    }
}
