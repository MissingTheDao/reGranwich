//! Which monitor a window opens on (also the launcher's: src/main.rs there includes this file). The launcher closes its window before the game opens one, so it hands on
//! where it was: REGRANWICH_DISPLAY=x,y,w,h, the monitor's place on the desktop. SDL's own numbers for monitors are different in every program.
use sdl3_sys::everything::*;

pub type Place = [i32; 4];
pub const ENV: &str = "REGRANWICH_DISPLAY";
pub fn text(p: Place) -> String { p.map(|v| v.to_string()).join(",") }
pub fn parse(s: &str) -> Option<Place> { let v: Vec<i32> = s.split(',').map(|x| x.trim().parse()).collect::<Result<_, _>>().ok()?; v.try_into().ok().filter(|p: &Place| p[2] > 0 && p[3] > 0) }

/// where the monitor of a window lies. Call with SDL's video running.
pub unsafe fn of(win: *mut SDL_Window) -> Option<Place> { unsafe { place(SDL_GetDisplayForWindow(win)) } }
unsafe fn place(d: SDL_DisplayID) -> Option<Place> { let mut b = SDL_Rect::default(); (d.0 != 0 && unsafe { SDL_GetDisplayBounds(d, &mut b) } && b.w > 0).then_some([b.x, b.y, b.w, b.h]) }
/// The monitor at that place, else the first one.
pub unsafe fn at(p: Option<Place>) -> SDL_DisplayID {
    unsafe {
        let first = SDL_GetPrimaryDisplay(); let Some(p) = p else { return first };
        let mut n = 0; let l = SDL_GetDisplays(&mut n); if l.is_null() { return first; }
        let all: Vec<SDL_DisplayID> = std::slice::from_raw_parts(l, n.max(0) as usize).to_vec(); SDL_free(l.cast());
        all.into_iter().find(|&d| place(d) == Some(p)).unwrap_or(first)
    }
}
/// A new window in the middle of that monitor.
pub unsafe fn window(title: &std::ffi::CStr, w: i32, h: i32, flags: SDL_WindowFlags, d: SDL_DisplayID) -> *mut SDL_Window {
    unsafe {
        let there = SDL_WINDOWPOS_CENTERED_DISPLAY(d); let p = SDL_CreateProperties();
        SDL_SetStringProperty(p, SDL_PROP_WINDOW_CREATE_TITLE_STRING, title.as_ptr());
        for (k, v) in [(SDL_PROP_WINDOW_CREATE_X_NUMBER, there as i64), (SDL_PROP_WINDOW_CREATE_Y_NUMBER, there as i64), (SDL_PROP_WINDOW_CREATE_WIDTH_NUMBER, w as i64), (SDL_PROP_WINDOW_CREATE_HEIGHT_NUMBER, h as i64), (SDL_PROP_WINDOW_CREATE_FLAGS_NUMBER, flags.0 as i64)] { SDL_SetNumberProperty(p, k, v); }
        let win = SDL_CreateWindowWithProperties(p); SDL_DestroyProperties(p); win
    }
}
/// Which monitor a window came up on shows only once it has a picture. For the first three seconds: is a fullscreen one on another monitor than asked for? Then it goes
/// there, once. A window under Wayland stays where the desktop puts it: a program cannot place it, and by way of fullscreen it is put back where it was (KDE, 2026-12-26).
pub struct Settle { want: Option<Place>, until: std::time::Instant }
impl Settle {
    pub fn new(want: Option<Place>) -> Settle { Settle { want, until: std::time::Instant::now() + std::time::Duration::from_secs(3) } }
    /// Call with every round of events. True: the window was moved.
    pub unsafe fn step(&mut self, win: *mut SDL_Window) -> bool {
        let want = self.want; if want.is_none() { return false; }
        if std::time::Instant::now() > self.until { self.want = None; return false; }
        unsafe {
            let now = of(win); if now == want || now.is_none() || SDL_GetWindowFlags(win).0 & SDL_WINDOW_FULLSCREEN.0 == 0 { return false; }
            self.want = None; let d = at(want); if place(d) != want { return false; }   // that monitor is gone
            let there = SDL_WINDOWPOS_CENTERED_DISPLAY(d);
            SDL_SetWindowFullscreen(win, false); SDL_SyncWindow(win); SDL_SetWindowPosition(win, there, there); SDL_SetWindowFullscreen(win, true); SDL_SyncWindow(win);
            eprintln!("window: from monitor {now:?} to {want:?}, now on {:?}", of(win)); true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_place_survives_the_way() {
        for p in [[0, 0, 1920, 1080], [-2560, 120, 2560, 1440]] { assert_eq!(parse(&text(p)), Some(p)); }
        for s in ["", "1,2,3", "1,2,3,4,5", "0,0,0,1080", "a,b,c,d"] { assert_eq!(parse(s), None, "{s}"); }
    }
}
