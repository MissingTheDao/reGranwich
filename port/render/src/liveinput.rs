//! Live window input (playable build): window events -> the messages the game's window procedure
//! receives through the host queue (drained by PeekMessageA, the same delivery as the gate replay) and the DirectInput
//! keyboard state. Mouse positions map from the window to the game's fixed client size. The window library only
//! translates its events into `Ev`. Game-agnostic.

use crate::livekeys::win_key;
use crate::messages::{WM_ACTIVATEAPP};
use std::collections::VecDeque;

pub const WM_CLOSE: u32 = 0x10;
pub const WM_KEYDOWN: u32 = 0x100;
pub const WM_KEYUP: u32 = 0x101;
pub const WM_MOUSEMOVE: u32 = 0x200;
pub const WM_LBUTTONDOWN: u32 = 0x201;
pub const WM_LBUTTONUP: u32 = 0x202;
pub const WM_RBUTTONDOWN: u32 = 0x204;
pub const WM_RBUTTONUP: u32 = 0x205;
const MK_LBUTTON: u32 = 1;
const MK_RBUTTON: u32 = 2;

/// A window event, in window pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ev {
    Motion { x: f32, y: f32 },
    /// button 1 = left, 3 = right (SDL numbering)
    Button { button: u8, down: bool, x: f32, y: f32 },
    /// an SDL scancode
    Key { scancode: u32, down: bool, repeat: bool },
    Focus(bool),
    Close,
    /// the window size in points (mouse coordinates)
    Resize { w: u32, h: u32 },
    /// the drawable size in pixels (the presenter's surface; the host resizes the output, the game keeps its size)
    Surface { w: u32, h: u32 },
    /// Alt+Enter was pressed: fullscreen on or off (the key itself is no `Key` event)
    AltEnter,
}

/// Keeps the Enter of an Alt+Enter from the game: the press, its repeats and its release.
#[derive(Default)]
pub struct AltEnter { held: Option<u32> }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KeyFor { Game, Nobody, Switch }
impl AltEnter {
    pub fn key(&mut self, scancode: u32, down: bool, repeat: bool, alt: bool) -> KeyFor {
        if self.held == Some(scancode) { if !down { self.held = None; } if !down || repeat { return KeyFor::Nobody; } }
        // Return or the keypad's Enter (SDL 40, 88); one that was already down when Alt came is the game's
        if down && !repeat && alt && matches!(scancode, 40 | 88) { self.held = Some(scancode); return KeyFor::Switch; }
        KeyFor::Game
    }
    /// the window lost the keyboard: the release may never come
    pub fn forget(&mut self) { self.held = None; }
}

/// The on-screen window of a live run, as the host sees it: its events since the last pump (the window library's
/// module implements it; the host stays free of it).
pub trait LiveWindow {
    fn pump(&mut self) -> Vec<Ev>;
    /// A modal dialog over the window (MessageBoxA): the id of the pressed button (`buttons`: (id, label), the first
    /// is the Return default, the last the Escape default).
    fn message_box(&mut self, caption: &str, text: &str, buttons: &[(u32, &str)]) -> u32;
    /// is the window fullscreen now?
    fn fullscreen(&self) -> bool;
    /// Fullscreen on the monitor the window is on, without changing the monitor's mode, or the window as it was before.
    fn set_fullscreen(&mut self, on: bool);
    /// the refresh rate of the monitor the window is on (Hz; 0 = not known)
    fn refresh_hz(&self) -> f32;
    /// The window's size without fullscreen (points) and whether it is maximized, once after it changed and came to rest.
    fn new_size(&mut self) -> Option<(u32, u32, bool)>;
}

/// MessageBoxA's buttons for its type (MB_OK .. MB_RETRYCANCEL): (IDOK 1, IDCANCEL 2, IDABORT 3, IDRETRY 4, IDIGNORE 5,
/// IDYES 6, IDNO 7) with their labels.
pub fn mb_buttons(ty: u32) -> &'static [(u32, &'static str)] {
    match ty & 0xf {
        1 => &[(1, "OK"), (2, "Cancel")],
        2 => &[(3, "Abort"), (4, "Retry"), (5, "Ignore")],
        3 => &[(6, "Yes"), (7, "No"), (2, "Cancel")],
        4 => &[(6, "Yes"), (7, "No")],
        5 => &[(4, "Retry"), (2, "Cancel")],
        _ => &[(1, "OK")],
    }
}

/// A live run's window state in the host: the window, the input mapping and the GDI presenter's bookkeeping.
pub struct Live {
    pub window: Box<dyn LiveWindow>,
    pub input: LiveInput,
    /// the GDI surface draw count and GL swap count at the last surface present, and when (clock us)
    pub shown_gen: u64,
    pub shown_swaps: u64,
    pub shown_us: u64,
    /// unattended smoke runs: screenshots due at these clock times (us from the run start), written to `shots_dir`,
    /// and the run's end (a WM_CLOSE posted at this time)
    pub shots: Vec<u64>,
    pub shots_dir: std::path::PathBuf,
    pub quit_us: Option<u64>,
    pub start_us: u64,
    /// when the window was closed (clock us): the game gets WM_CLOSE (DefWindowProcA destroys the window as Win32 does);
    /// if the game has not ended 2 s later the run ends (a fallback)
    pub closed_us: Option<u64>,
    /// unattended smoke runs: in-process clicks (clock us from the start, client x, y), posted to the game's queue as
    /// the window would (never real input)
    pub clicks: Vec<(u64, u32, u32)>,
    /// the gamepad (retro-sdl; None = gamepad support off): read at every pump into the DirectInput joystick
    pub pads: Option<retro_sdl::gamepad::Pads>,
    /// second pad: player 2's pad
    pub pads2: Option<retro_sdl::gamepad::Pads>,
    /// Start acts as Escape (pause open / close; pad menu keys, Modern): the game's joystick path ignores Start
    pub start_esc: bool,
    /// Start's state at the last pump (edges become Escape key events)
    pub start_down: bool,
    /// rumble / auto-pause motor state (rumble.rs)
    pub motors: [crate::rumble::Motors; 2],
    /// REGRANWICH_LIVE_STEPCLOCK: input comes from the reference's script; the window's input events are ignored
    pub scripted: bool,
    /// when the last GL frame was presented (clock us): a screenshot then waits for the next GL frame
    pub gl_us: u64,
    /// B's back state at the last pump (with start_esc: B sends F4, the game's menu back, while a menu is open)
    pub back_down: bool,
    /// B is held since it was the menu's "back"
    pub back_held: bool,
}

/// (hwnd, message, wParam, lParam) as the host queue holds them
pub type Msg = (u32, u32, u32, u32);

pub struct LiveInput {
    hwnd: u32,
    window: (u32, u32),
    client: (u32, u32),
    buttons: u32,
    /// the DirectInput keyboard state by DIK code (0x80 = down)
    pub keys: [u8; 256],
    pub closed: bool,
}

impl LiveInput {
    pub fn new(hwnd: u32, window: (u32, u32), client: (u32, u32)) -> LiveInput {
        LiveInput { hwnd, window, client, buttons: 0, keys: [0; 256], closed: false }
    }
    /// The game's client size changed (it sized its window to another resolution).
    pub fn set_client(&mut self, client: (u32, u32)) { self.client = client; }
    pub fn client(&self) -> (u32, u32) { self.client }
    /// A window position on the client through the presenter's fit rectangle (the client's aspect, as large as fits,
    /// centred: letterboxed); None outside it.
    pub fn to_client(&self, x: f32, y: f32) -> Option<(u32, u32)> {
        let (ww, wh) = (self.window.0.max(1) as f32, self.window.1.max(1) as f32);
        let (cw, ch) = (self.client.0.max(1) as f32, self.client.1.max(1) as f32);
        let s = (ww / cw).min(wh / ch);
        let (ox, oy) = ((ww - cw * s) / 2.0, (wh - ch * s) / 2.0);
        let (fx, fy) = ((x - ox) / s, (y - oy) / s);
        if fx < 0.0 || fy < 0.0 || fx >= cw || fy >= ch { return None; }
        Some((fx as u32, fy as u32))
    }
    /// As `to_client`, but clamped to the client edge (a release outside the picture still releases).
    fn to_client_clamped(&self, x: f32, y: f32) -> (u32, u32) {
        let (ww, wh) = (self.window.0.max(1) as f32, self.window.1.max(1) as f32);
        let (cw, ch) = (self.client.0.max(1) as f32, self.client.1.max(1) as f32);
        let s = (ww / cw).min(wh / ch);
        let (ox, oy) = ((ww - cw * s) / 2.0, (wh - ch * s) / 2.0);
        (((x - ox) / s).clamp(0.0, cw - 1.0) as u32, ((y - oy) / s).clamp(0.0, ch - 1.0) as u32)
    }
    fn lp(c: (u32, u32)) -> u32 { c.1 << 16 | c.0 }

    /// Applies one event: messages go to `queue`, key state to `keys`.
    pub fn apply(&mut self, ev: Ev, queue: &mut VecDeque<Msg>) {
        let h = self.hwnd;
        match ev {
            Ev::Motion { x, y } => { if let Some(c) = self.to_client(x, y) { queue.push_back((h, WM_MOUSEMOVE, self.buttons, Self::lp(c))); } }
            Ev::Button { button, down, x, y } => {
                let (bit, msg) = match (button, down) {
                    (1, true) => (MK_LBUTTON, WM_LBUTTONDOWN), (1, false) => (MK_LBUTTON, WM_LBUTTONUP),
                    (3, true) => (MK_RBUTTON, WM_RBUTTONDOWN), (3, false) => (MK_RBUTTON, WM_RBUTTONUP),
                    _ => return,
                };
                // a press outside the picture is no click; a release always releases (clamped to the edge)
                let at = if down { match self.to_client(x, y) { Some(c) => c, None => return } } else if self.buttons & bit != 0 { self.to_client_clamped(x, y) } else { return };
                if down { self.buttons |= bit } else { self.buttons &= !bit }
                queue.push_back((h, msg, self.buttons, Self::lp(at)));
            }
            Ev::Key { scancode, down, repeat } => {
                let Some(k) = win_key(scancode) else { return };
                self.keys[k.dik() as usize] = if down { 0x80 } else { 0 };
                queue.push_back((h, if down { WM_KEYDOWN } else { WM_KEYUP }, k.message_vk() as u32, k.lparam(down, repeat)));
            }
            Ev::Focus(on) => {
                if !on { self.keys = [0; 256]; self.buttons = 0; }   // keys held while leaving would stick
                queue.push_back((h, WM_ACTIVATEAPP, on as u32, 0));
            }
            Ev::Close => { self.closed = true; queue.push_back((h, WM_CLOSE, 0, 0)); }
            Ev::Resize { w, h: hh } => self.window = (w, hh),
            Ev::Surface { .. } | Ev::AltEnter => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn alt_enter_is_not_the_games() {
        use KeyFor::*; let mut a = AltEnter::default();
        assert_eq!((a.key(40, true, false, false), a.key(40, false, false, false)), (Game, Game));
        assert_eq!([a.key(226, true, false, true), a.key(40, true, false, true), a.key(40, true, true, true), a.key(41, true, false, true)], [Game, Switch, Nobody, Game]);
        // Alt is let go first: the rest of the press still is not the game's; the next one is
        assert_eq!([a.key(226, false, false, false), a.key(40, true, true, false), a.key(40, false, false, false), a.key(40, true, false, false)], [Game, Nobody, Nobody, Game]);
        assert_eq!(a.key(40, true, true, true), Game, "down before Alt"); a.key(40, false, false, true);
        assert_eq!(a.key(88, true, false, true), Switch); a.forget(); assert_eq!(a.key(88, true, false, false), Game);
    }
    #[test]
    fn events_become_messages() {
        let mut q = VecDeque::new();
        let mut li = LiveInput::new(0x10010, (1280, 960), (640, 480));
        li.apply(Ev::Motion { x: 168.0, y: 568.0 }, &mut q);                         // window 2x: client (84, 284)
        li.apply(Ev::Button { button: 1, down: true, x: 168.0, y: 568.0 }, &mut q);
        li.apply(Ev::Button { button: 1, down: false, x: 168.0, y: 568.0 }, &mut q);
        li.apply(Ev::Key { scancode: 41, down: true, repeat: false }, &mut q);       // Escape
        li.apply(Ev::Key { scancode: 82, down: true, repeat: false }, &mut q);       // Up (extended)
        assert_eq!(li.keys[0xc8], 0x80);
        li.apply(Ev::Key { scancode: 82, down: false, repeat: false }, &mut q);
        li.apply(Ev::Focus(false), &mut q);
        li.apply(Ev::Close, &mut q);
        let lp = 284 << 16 | 84;
        assert_eq!(q.into_iter().collect::<Vec<_>>(), vec![
            (0x10010, WM_MOUSEMOVE, 0, lp),
            (0x10010, WM_LBUTTONDOWN, 1, lp),
            (0x10010, WM_LBUTTONUP, 0, lp),
            (0x10010, WM_KEYDOWN, 0x1b, 0x0001_0001),
            (0x10010, WM_KEYDOWN, 0x26, 0x0148_0001),
            (0x10010, WM_KEYUP, 0x26, 0xc148_0001),
            (0x10010, WM_ACTIVATEAPP, 0, 0),
            (0x10010, WM_CLOSE, 0, 0),
        ]);
        assert!(li.closed && li.keys[0xc8] == 0);
        // outside the window: nothing
        assert_eq!(li.to_client(5000.0, -3.0), None);
        // a wider window letterboxes: 1600x960 shows the 640x480 client as 1280x960 from x = 160
        let mut q = VecDeque::new();
        let mut lb = LiveInput::new(0x10010, (1600, 960), (640, 480));
        assert_eq!(lb.to_client(160.0 + 168.0, 568.0), Some((84, 284)));
        assert_eq!(lb.to_client(100.0, 500.0), None);
        lb.apply(Ev::Button { button: 1, down: true, x: 100.0, y: 500.0 }, &mut q);    // press in the bar: no click
        lb.apply(Ev::Motion { x: 1500.0, y: 10.0 }, &mut q);                           // move in the bar: nothing
        assert!(q.is_empty());
        lb.apply(Ev::Button { button: 1, down: true, x: 328.0, y: 568.0 }, &mut q);
        lb.apply(Ev::Button { button: 1, down: false, x: 1590.0, y: 568.0 }, &mut q);  // release outside: clamped
        assert_eq!(q.into_iter().collect::<Vec<_>>(), vec![(0x10010, WM_LBUTTONDOWN, 1, 284 << 16 | 84), (0x10010, WM_LBUTTONUP, 0, 284 << 16 | 639)]);
        // the client follows the game's size
        lb.set_client((800, 600));
        assert_eq!(lb.to_client(800.0, 480.0), Some((400, 300)));
    }
}
