//! Host-side window-system state for the boot closure's Win32 rows (sdlwin part; tools/game/host_imports.tsv,
//! WinMain closure block). Every answer follows the capture's laws, never the real machine: the 640x480 desktop of the
//! capture's virtual desktop, the fixed display-mode list, the capture prefix's drives (the disc drive with label
//! BUGS_TAZ). Handles are opaque tokens (the state gate masks the globals that hold them). Values marked provisional
//! in the rows are checked against the first native run.

use sim::mem::Mem;

pub const DESKTOP_W: u32 = 640;
pub const DESKTOP_H: u32 = 480;

/// Opaque handle tokens (non-zero, distinct per kind).
pub const TOK_WINDOW: u32 = 0x0001_0010;
/// non-client frame of a captioned, fixed-size window (measured, see Win32::window_shape)
pub const FRAME_CAPTION_W: u32 = 6;
pub const FRAME_CAPTION_H: u32 = 32;
pub const TOK_ICON: u32 = 0x0001_0020;
pub const TOK_CURSOR: u32 = 0x0001_0030;
pub const TOK_DC_BASE: u32 = 0x0001_1000;
/// the window DC of the n-th window created (n from 0): TOK_WINDOW_DC + 0x100 * n (each window its own DC, as Windows)
pub const TOK_WINDOW_DC: u32 = 0x0001_8000;
pub const TOK_STOCK: u32 = 0x0001_0040;
pub const ATOM_CLASS: u32 = 0xc001;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mode { pub w: u32, pub h: u32, pub bpp: u32, pub hz: u32 }

pub struct Win32 {
    pub modes: Vec<Mode>,
    pub current: Mode,
    /// GetSystemMetrics screen size of a gate run's reference capture desktop (None: the current mode). Set only from
    /// the reference header in gate runs (seam: a 646x512 capture desktop).
    pub screen: Option<(u32, u32)>,
    /// the disc drive letter (lower case) and its volume label
    pub disc: (u8, Vec<u8>),
    error_mode: u32,
    cursor_count: i32,
    bk_color: u32,
    bk_mode: u32,
    cursor: u32,
    window_visible: u32,
    window: bool,
    next_dc: u32,
    pub quit: Option<u32>,
    /// the window procedure the game registered (RegisterClassA, WNDCLASSA +4)
    pub wndproc: u32,
    /// posted messages (hwnd, msg, wParam, lParam) PeekMessageA returns in order
    pub queue: std::collections::VecDeque<(u32, u32, u32, u32)>,
    /// a paint is pending (InvalidateRect): PeekMessageA returns WM_PAINT when the queue is empty
    pub invalid: bool,
    /// the areas to be painted (InvalidateRect), and, between BeginPaint and EndPaint, those the paint DC is limited to (None: no limit)
    pub region: Vec<[i32; 4]>,
    pub painting: Option<Vec<[i32; 4]>>,
    /// the window's outer size (CreateWindowExA, SetWindowPos) and its non-client frame (client = outer - frame)
    pub win_size: (u32, u32),
    pub frame: (u32, u32),
    /// windows created so far (each gets its own DC token)
    pub windows_made: u32,
}

/// `<w>x<h>x<bpp>@<hz>` comma list, as tools/game/display_modes.txt (and the a2m display hook's A2M_DISPLAY_MODES).
pub fn parse_modes(s: &str) -> Option<Vec<Mode>> {
    s.split(',').map(|m| m.trim()).filter(|m| !m.is_empty()).map(|m| {
        let (d, hz) = m.split_once('@')?;
        let v: Vec<u32> = d.split('x').map(|x| x.parse().ok()).collect::<Option<Vec<u32>>>()?;
        let hz: u32 = hz.parse().ok()?;
        if v.len() != 3 { return None; }
        Some(Mode { w: v[0], h: v[1], bpp: v[2], hz })
    }).collect()
}

impl Win32 {
    pub fn new(modes: Vec<Mode>, disc_letter: u8, label: &[u8]) -> Win32 {
        Win32 { modes, current: Mode { w: DESKTOP_W, h: DESKTOP_H, bpp: 32, hz: 60 }, screen: None, disc: (disc_letter.to_ascii_lowercase(), label.to_vec()),
                error_mode: 0, cursor_count: 0, bk_color: 0xff_ffff, bk_mode: 2, cursor: 0, window_visible: 0, window: false,
                next_dc: TOK_DC_BASE, quit: None, wndproc: 0, queue: Default::default(), invalid: false, region: Vec::new(), painting: None, win_size: (DESKTOP_W, DESKTOP_H), frame: (0, 0), windows_made: 0 }
    }
    pub fn window_created(&mut self) -> u32 { self.window = true; self.windows_made += 1; TOK_WINDOW }
    /// the current window's DC token (GetDC / BeginPaint); before any window, the first window's
    pub fn window_dc(&self) -> u32 { TOK_WINDOW_DC + 0x100 * self.windows_made.saturating_sub(1) }
    /// CreateWindowExA's size and style: the non-client frame of a captioned window (WS_CAPTION = WS_BORDER |
    /// WS_DLGFRAME, no WS_THICKFRAME) as measured in the capture (Wine 11 under gamescope, m1ref13: GetClientRect of a
    /// 640x480 window gave 634x448, the game then sized it to 646x512): 6 x 32; no caption, no frame.
    pub fn window_shape(&mut self, style: u32, w: u32, h: u32) {
        self.frame = if style & 0x00c0_0000 == 0x00c0_0000 && style & 0x0004_0000 == 0 { (FRAME_CAPTION_W, FRAME_CAPTION_H) } else { (0, 0) };
        if w != 0x8000_0000 && h != 0x8000_0000 { self.win_size = (w, h); }
    }
    /// SetWindowPos: the new outer size unless SWP_NOSIZE (1).
    pub fn window_pos(&mut self, cx: u32, cy: u32, flags: u32) { if flags & 1 == 0 { self.win_size = (cx, cy); } }
    pub fn window_destroyed(&mut self) { self.window = false; }

    pub fn set_error_mode(&mut self, m: u32) -> u32 { std::mem::replace(&mut self.error_mode, m) }
    /// ShowCursor: the display counter (+1 / -1), the new value.
    pub fn show_cursor(&mut self, show: u32) -> u32 { self.cursor_count += if show != 0 { 1 } else { -1 }; self.cursor_count as u32 }
    pub fn set_bk_color(&mut self, c: u32) -> u32 { std::mem::replace(&mut self.bk_color, c) }
    pub fn set_bk_mode(&mut self, m: u32) -> u32 { std::mem::replace(&mut self.bk_mode, m) }
    pub fn set_cursor(&mut self, c: u32) -> u32 { std::mem::replace(&mut self.cursor, c) }
    pub fn show_window(&mut self, cmd: u32) -> u32 { std::mem::replace(&mut self.window_visible, (cmd != 0) as u32) }
    pub fn new_dc(&mut self) -> u32 { self.next_dc += 0x10; self.next_dc }
    pub fn foreground(&self) -> u32 { if self.window { TOK_WINDOW } else { 0 } }

    /// GetSystemMetrics: SM_CXSCREEN 0 / SM_CYSCREEN 1 from the current mode; others 0 (provisional).
    /// In gate runs the screen size is the reference capture's desktop (`screen`).
    pub fn system_metrics(&self, i: u32) -> u32 {
        let (w, h) = self.screen.unwrap_or((self.current.w, self.current.h));
        match i { 0 => w, 1 => h, _ => 0 }
    }
    /// GetDeviceCaps of the capture desktop.
    pub fn device_caps(&self, i: u32) -> u32 {
        match i { 8 => self.current.w, 10 => self.current.h, 12 => self.current.bpp, 14 => 1, 88 | 90 => 96, _ => 0 }
    }
    /// GetDriveTypeA of a root path "X:\": the disc drive 5, c: and z: 3 (the prefix's fixed drives), others 1.
    pub fn drive_type(&self, root: &[u8]) -> u32 {
        match root.first().map(|c| c.to_ascii_lowercase()) {
            Some(c) if c == self.disc.0 => 5,
            Some(b'c') | Some(b'z') => 3,
            _ => 1,
        }
    }

    /// GetVolumeInformationA(root, name, nameSize, serial*, maxComp*, flags*, fsName, fsNameSize).
    pub fn volume_info(&self, mem: &mut Mem, a: [u32; 8]) -> u32 {
        let root = mem.cstr_bytes(a[0]);
        if root.first().map(|c| c.to_ascii_lowercase()) != Some(self.disc.0) { return 0; }
        if a[1] != 0 && a[2] != 0 {
            let mut name = self.disc.1.clone();
            name.truncate(a[2] as usize - 1);
            name.push(0);
            mem.write_bytes(a[1], &name);
        }
        // provisional values (an ISO 9660 disc under Wine): serial 0, max component length 110, flags 0x80001
        if a[3] != 0 { mem.write_bytes(a[3], &0u32.to_le_bytes()); }
        if a[4] != 0 { mem.write_bytes(a[4], &110u32.to_le_bytes()); }
        if a[5] != 0 { mem.write_bytes(a[5], &0x8_0001u32.to_le_bytes()); }
        if a[6] != 0 && a[7] != 0 { mem.write_bytes(a[6], b"CDFS\0"); }
        1
    }

    /// The client size of the game window (outer size minus the non-client frame); the current mode without a window.
    pub fn client_size(&self) -> (u32, u32) {
        if self.window { (self.win_size.0.saturating_sub(self.frame.0), self.win_size.1.saturating_sub(self.frame.1)) } else { (self.current.w, self.current.h) }
    }
    /// GetClientRect: the 640x480 client area.
    pub fn client_rect(&self, mem: &mut Mem, rect: u32) -> u32 {
        let mut b = Vec::new();
        let (w, h) = if self.window { (self.win_size.0.saturating_sub(self.frame.0), self.win_size.1.saturating_sub(self.frame.1)) } else { (self.current.w, self.current.h) };
        for v in [0u32, 0, w, h] { b.extend_from_slice(&v.to_le_bytes()); }
        mem.write_bytes(rect, &b) as u32
    }

    /// EnumDisplaySettingsA(device, n, devmode): the fixed list; ENUM_CURRENT_SETTINGS (-1) / REGISTRY (-2) = current.
    /// DEVMODEA fields as the a2m display hook writes them, never past the caller's dmSize.
    pub fn enum_display(&self, mem: &mut Mem, n: u32, dm: u32) -> u32 {
        if dm == 0 { return 0; }
        let m = match n { 0xffff_ffff | 0xffff_fffe => self.current, i => match self.modes.get(i as usize) { Some(m) => *m, None => return 0 } };
        let size = mem.read_bytes(dm + 36, 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32).unwrap_or(0x7c).clamp(0x7c, 0x9c);
        let mut put = |o: u32, v: u32, n: usize| if o + n as u32 <= size { mem.write_bytes(dm + o, &v.to_le_bytes()[..n]); };
        put(32, 0x0401, 2); put(34, 0, 2); put(38, 0, 2);
        put(40, 0x007c_0000, 4); put(104, m.bpp, 4); put(108, m.w, 4); put(112, m.h, 4); put(116, 0, 4); put(120, m.hz, 4);
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn w() -> (Win32, Mem) {
        let mut mem = Mem::default();
        mem.add(0x500000, vec![0; 0x1000]);
        (Win32::new(parse_modes("320x240x16@60,640x480x32@60").unwrap(), b't', b"BUGS_TAZ"), mem)
    }
    #[test]
    fn drives_and_volume() {
        let (w, mut mem) = w();
        assert_eq!((w.drive_type(b"t:\\"), w.drive_type(b"C:\\"), w.drive_type(b"d:\\")), (5, 3, 1));
        mem.write_bytes(0x500000, b"t:\\\0");
        assert_eq!(w.volume_info(&mut mem, [0x500000, 0x500100, 0x104, 0x500200, 0, 0, 0, 0]), 1);
        assert_eq!(mem.cstr_bytes(0x500100), b"BUGS_TAZ");
        mem.write_bytes(0x500000, b"c:\\\0");
        assert_eq!(w.volume_info(&mut mem, [0x500000, 0x500300, 0x104, 0, 0, 0, 0, 0]), 0);
    }
    #[test]
    fn counters_and_previous_values() {
        let (mut w, _) = w();
        assert_eq!((w.show_cursor(1), w.show_cursor(1), w.show_cursor(0)), (1, 2, 1));
        assert_eq!((w.set_error_mode(1), w.set_error_mode(5)), (0, 1));
        assert_eq!(w.foreground(), 0);
        w.window_created();
        assert_eq!(w.foreground(), TOK_WINDOW);
        assert_eq!((w.system_metrics(0), w.system_metrics(1)), (640, 480));
    }
    #[test]
    fn display_list() {
        let (w, mut mem) = w();
        mem.write_bytes(0x500000 + 36, &0x9cu16.to_le_bytes());
        assert_eq!(w.enum_display(&mut mem, 1, 0x500000), 1);
        assert_eq!(mem.read_bytes(0x500000 + 104, 12).unwrap(), [32, 0, 0, 0, 0x80, 2, 0, 0, 0xe0, 1, 0, 0]);
        assert_eq!(w.enum_display(&mut mem, 2, 0x500000), 0);
        assert_eq!(w.enum_display(&mut mem, 0xffff_ffff, 0x500000), 1);
    }
}
