//! Key names for real play, as GetKeyNameTextA gives them (the game prints them in its prompts and on the controls page). On Windows the system's
//! own call, as the original makes it. Elsewhere: letters and signs from the player's keyboard layout, the other keys by the names an English
//! Windows uses. Gates and replays take the table measured with their recording instead (REGRANWICH_KEYNAMES).

/// the name of `scan` (set-1 scan code, 0x100 added for extended keys) with its closing 0, at most 14 letters; only a 0 for a key without one
#[cfg(windows)]
pub fn name(scan: u32) -> Vec<u8> {
    #[link(name = "user32")] unsafe extern "system" { fn GetKeyNameTextA(l: i32, s: *mut u8, n: i32) -> i32; }
    let mut b = [0u8; 15]; let n = unsafe { GetKeyNameTextA((scan << 16) as i32, b.as_mut_ptr(), 15) }.clamp(0, 14) as usize;
    let mut v = b[..n].to_vec(); v.push(0); v
}
#[cfg(not(windows))]
pub fn name(scan: u32) -> Vec<u8> {
    let typed = crate::livekeys::sdl_scancode(scan as u8, scan & 0x100 != 0).filter(|_| types(scan)).map_or(0, |s| unsafe { sdl3_sys::everything::SDL_GetKeyFromScancode(sdl3_sys::everything::SDL_Scancode(s as i32), sdl3_sys::everything::SDL_Keymod(0), false).0 });
    from(scan, typed)
}

/// keys that type a letter, digit or sign of the layout
#[cfg(any(not(windows), test))]
fn types(scan: u32) -> bool { matches!(scan, 0x02..=0x0d | 0x10..=0x1b | 0x1e..=0x29 | 0x2b..=0x35 | 0x56) }

/// `typed`: what the layout types with the key (Unicode), 0 if unknown
#[cfg(any(not(windows), test))]
fn from(scan: u32, typed: u32) -> Vec<u8> {
    let fixed = match scan {
        0x01 => "Esc", 0x0e => "Backspace", 0x0f => "Tab", 0x1c => "Enter", 0x1d => "Ctrl", 0x2a => "Shift", 0x36 => "Right Shift", 0x37 => "Num *", 0x38 => "Alt", 0x39 => "Space",
        0x3a => "Caps Lock", 0x3b..=0x44 => ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10"][scan as usize - 0x3b], 0x45 => "Pause", 0x46 => "Scroll Lock",
        0x47..=0x53 => ["Num 7", "Num 8", "Num 9", "Num -", "Num 4", "Num 5", "Num 6", "Num +", "Num 1", "Num 2", "Num 3", "Num 0", "Num Del"][scan as usize - 0x47],
        0x54 => "Sys Req", 0x57 => "F11", 0x58 => "F12",
        0x11c => "Num Enter", 0x11d => "Right Ctrl", 0x135 => "Num /", 0x137 => "Prnt Scrn", 0x138 => "Right Alt", 0x145 => "Num Lock", 0x146 => "Break",
        0x147 => "Home", 0x148 => "Up", 0x149 => "Page Up", 0x14b => "Left", 0x14d => "Right", 0x14f => "End", 0x150 => "Down", 0x151 => "Page Down", 0x152 => "Insert", 0x153 => "Delete",
        0x15b => "Left Windows", 0x15c => "Right Windows", 0x15d => "Application",
        _ => "",
    };
    let mut v = fixed.as_bytes().to_vec();
    if v.is_empty() && types(scan) {
        // the game's letters are Latin-1; a layout with others (Greek, Cyrillic) gets the letter printed on the key beside it
        const US: [(u32, &[u8]); 4] = [(0x02, b"1234567890-="), (0x10, b"QWERTYUIOP[]"), (0x1e, b"ASDFGHJKL;'`"), (0x2b, b"\\ZXCVBNM,./")];
        let up = char::from_u32(typed).filter(|c| *c != 'ß' && *c != 'ÿ').and_then(|c| c.to_uppercase().next()).map_or(typed, |c| c as u32);
        v.push(if matches!(up, 0x21..=0x7e | 0xa1..=0xff) { up as u8 } else { US.iter().find_map(|(a, s)| s.get(scan.wrapping_sub(*a) as usize).copied()).unwrap_or(b'<') });
    }
    v.push(0); v
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        for (s, t, n) in [(0x1e, 'a', "A"), (0x15, 'z', "Z"), (0x11, 'w', "W"), (0x1c, '\r', "Enter"), (0x148, '\0', "Up"), (0x48, '\0', "Num 8"), (0x02, '1', "1"), (0x15, '\0', "Y"), (0x1e, 'ф', "A"), (0x35, '\0', "/"), (0x56, '\0', "<"), (0x7f, 'x', ""), (0x0, 'x', "")] {
            assert_eq!(from(s, t as u32), [n.as_bytes(), &[0]].concat(), "{s:#x} {t:?}");
        }
        assert_eq!(from(0x27, 'ö' as u32), [0xd6, 0]); assert_eq!(from(0x0c, 'ß' as u32), [0xdf, 0]);
        // GetKeyNameTextA gets room for 15 bytes; every key the live input knows has a name
        assert!((0..0x200).all(|s| from(s, 0).len() <= 15));
        assert!((0..256).filter_map(crate::livekeys::win_key).all(|k| from(k.scan as u32 | (k.extended as u32) << 8, 0).len() > 1));
    }
}
