//! Live input tables (playable build): SDL scancodes (USB HID usage IDs) -> Windows virtual-key
//! code, PC/AT set-1 scancode and the extended-key flag. DirectInput's DIK code is the set-1 scancode with 0x80 for
//! extended keys, so one table serves WM_KEYDOWN/WM_KEYUP and the DirectInput keyboard. Game-agnostic (a candidate for
//! a2m).

/// (SDL scancode, VK, set-1 scancode, extended)
const KEYS: &[(u32, u8, u8, bool)] = &[
    // letters A..Z (HID 4..29)
    (4, 0x41, 0x1e, false), (5, 0x42, 0x30, false), (6, 0x43, 0x2e, false), (7, 0x44, 0x20, false),
    (8, 0x45, 0x12, false), (9, 0x46, 0x21, false), (10, 0x47, 0x22, false), (11, 0x48, 0x23, false),
    (12, 0x49, 0x17, false), (13, 0x4a, 0x24, false), (14, 0x4b, 0x25, false), (15, 0x4c, 0x26, false),
    (16, 0x4d, 0x32, false), (17, 0x4e, 0x31, false), (18, 0x4f, 0x18, false), (19, 0x50, 0x19, false),
    (20, 0x51, 0x10, false), (21, 0x52, 0x13, false), (22, 0x53, 0x1f, false), (23, 0x54, 0x14, false),
    (24, 0x55, 0x16, false), (25, 0x56, 0x2f, false), (26, 0x57, 0x11, false), (27, 0x58, 0x2d, false),
    (28, 0x59, 0x15, false), (29, 0x5a, 0x2c, false),
    // digits 1..9, 0 (HID 30..39)
    (30, 0x31, 0x02, false), (31, 0x32, 0x03, false), (32, 0x33, 0x04, false), (33, 0x34, 0x05, false),
    (34, 0x35, 0x06, false), (35, 0x36, 0x07, false), (36, 0x37, 0x08, false), (37, 0x38, 0x09, false),
    (38, 0x39, 0x0a, false), (39, 0x30, 0x0b, false),
    // return, escape, backspace, tab, space
    (40, 0x0d, 0x1c, false), (41, 0x1b, 0x01, false), (42, 0x08, 0x0e, false), (43, 0x09, 0x0f, false), (44, 0x20, 0x39, false),
    // - = [ ] \ ; ' ` , . /
    (45, 0xbd, 0x0c, false), (46, 0xbb, 0x0d, false), (47, 0xdb, 0x1a, false), (48, 0xdd, 0x1b, false),
    (49, 0xdc, 0x2b, false), (51, 0xba, 0x27, false), (52, 0xde, 0x28, false), (53, 0xc0, 0x29, false),
    (54, 0xbc, 0x33, false), (55, 0xbe, 0x34, false), (56, 0xbf, 0x35, false),
    // caps lock, F1..F12
    (57, 0x14, 0x3a, false),
    (58, 0x70, 0x3b, false), (59, 0x71, 0x3c, false), (60, 0x72, 0x3d, false), (61, 0x73, 0x3e, false),
    (62, 0x74, 0x3f, false), (63, 0x75, 0x40, false), (64, 0x76, 0x41, false), (65, 0x77, 0x42, false),
    (66, 0x78, 0x43, false), (67, 0x79, 0x44, false), (68, 0x7a, 0x57, false), (69, 0x7b, 0x58, false),
    // print screen, scroll lock, pause
    (70, 0x2c, 0x37, true), (71, 0x91, 0x46, false), (72, 0x13, 0x45, false),
    // insert, home, page up, delete, end, page down (extended)
    (73, 0x2d, 0x52, true), (74, 0x24, 0x47, true), (75, 0x21, 0x49, true), (76, 0x2e, 0x53, true),
    (77, 0x23, 0x4f, true), (78, 0x22, 0x51, true),
    // right, left, down, up (extended)
    (79, 0x27, 0x4d, true), (80, 0x25, 0x4b, true), (81, 0x28, 0x50, true), (82, 0x26, 0x48, true),
    // num lock, keypad / * - + enter
    (83, 0x90, 0x45, true), (84, 0x6f, 0x35, true), (85, 0x6a, 0x37, false), (86, 0x6d, 0x4a, false),
    (87, 0x6b, 0x4e, false), (88, 0x0d, 0x1c, true),
    // keypad 1..9, 0, .
    (89, 0x61, 0x4f, false), (90, 0x62, 0x50, false), (91, 0x63, 0x51, false), (92, 0x64, 0x4b, false),
    (93, 0x65, 0x4c, false), (94, 0x66, 0x4d, false), (95, 0x67, 0x47, false), (96, 0x68, 0x48, false),
    (97, 0x69, 0x49, false), (98, 0x60, 0x52, false), (99, 0x6e, 0x53, false),
    // the 102nd key (ISO \ between left shift and Z)
    (100, 0xe2, 0x56, false),
    // left ctrl, shift, alt, gui; right ctrl, shift, alt, gui (HID 224..231)
    (224, 0xa2, 0x1d, false), (225, 0xa0, 0x2a, false), (226, 0xa4, 0x38, false), (227, 0x5b, 0x5b, true),
    (228, 0xa3, 0x1d, true), (229, 0xa1, 0x36, false), (230, 0xa5, 0x38, true), (231, 0x5c, 0x5c, true),
];

/// A key as Win32 sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WinKey { pub vk: u8, pub scan: u8, pub extended: bool }

impl WinKey {
    /// The DirectInput key code (DIK_*): the set-1 scancode, 0x80 added for extended keys.
    /// NumLock and Pause are the exception: Win32 marks NumLock extended, DirectInput has DIK_NUMLOCK 0x45 and
    /// DIK_PAUSE 0xc5.
    pub fn dik(&self) -> u8 {
        match self.vk { 0x90 => 0x45, 0x13 => 0xc5, _ => self.scan | if self.extended { 0x80 } else { 0 } }
    }
    /// The VK the window procedure receives with WM_KEYDOWN: modifiers arrive as the generic VK_SHIFT / VK_CONTROL /
    /// VK_MENU (Win32 posts the side-specific codes only through GetKeyState-style queries).
    pub fn message_vk(&self) -> u8 {
        match self.vk { 0xa0 | 0xa1 => 0x10, 0xa2 | 0xa3 => 0x11, 0xa4 | 0xa5 => 0x12, v => v }
    }
    /// WM_KEYDOWN / WM_KEYUP lParam: repeat count 1, scancode in bits 16..23, extended in bit 24; key up sets the
    /// previous-state and transition bits (30, 31); a repeated down sets bit 30.
    pub fn lparam(&self, down: bool, repeat: bool) -> u32 {
        let mut l = 1 | (self.scan as u32) << 16 | (self.extended as u32) << 24;
        if !down { l |= 0xc000_0000; } else if repeat { l |= 0x4000_0000; }
        l
    }
}

/// The Win32 key of an SDL scancode (None for keys without a PC/AT equivalent).
pub fn win_key(sdl_scancode: u32) -> Option<WinKey> {
    KEYS.iter().find(|k| k.0 == sdl_scancode).map(|k| WinKey { vk: k.1, scan: k.2, extended: k.3 })
}

/// The SDL scancode of a set-1 scan code.
pub fn sdl_scancode(scan: u8, extended: bool) -> Option<u32> { KEYS.iter().find(|k| k.2 == scan && k.3 == extended).map(|k| k.0) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_keys() {
        // Escape, Return, Space, Up arrow, right Ctrl, keypad Enter
        assert_eq!(win_key(41), Some(WinKey { vk: 0x1b, scan: 0x01, extended: false }));
        assert_eq!(win_key(40).unwrap().dik(), 0x1c);
        assert_eq!(win_key(44).unwrap().dik(), 0x39);
        assert_eq!(win_key(82).unwrap().dik(), 0xc8);    // DIK_UP
        assert_eq!(win_key(228).unwrap().dik(), 0x9d);   // DIK_RCONTROL
        assert_eq!(win_key(88).unwrap().dik(), 0x9c);    // DIK_NUMPADENTER
        assert_eq!(win_key(225).unwrap().message_vk(), 0x10);
        // WM_KEYDOWN Escape: 0x00010001; WM_KEYUP Up: 0xc1480001
        assert_eq!(win_key(41).unwrap().lparam(true, false), 0x0001_0001);
        assert_eq!(win_key(82).unwrap().lparam(false, false), 0xc148_0001);
        assert_eq!(win_key(83).unwrap().dik(), 0x45);    // DIK_NUMLOCK
        assert_eq!(win_key(72).unwrap().dik(), 0xc5);    // DIK_PAUSE
        assert_eq!(win_key(84).unwrap().dik(), 0xb5);    // DIK_DIVIDE
        assert_eq!(win_key(1000), None);
        // no SDL scancode twice
        let mut s: Vec<u32> = KEYS.iter().map(|k| k.0).collect(); s.sort(); s.dedup(); assert_eq!(s.len(), KEYS.len());
    }
}
