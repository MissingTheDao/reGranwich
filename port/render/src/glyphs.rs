//! Button icons and key caps in the game's prompts. Modern only; Original keeps the quoted key names.
//! The text engine 0x466d50 reads a stream of blocks (type, 16-bit big-endian length with the header, content); type 0x14 names a key: one
//! action byte, then text. At its entry the stream is read ahead (`text_entry`) and its bytes are changed for this one call: Enter's block
//! takes the way of the named keys, the word for a key becomes the console version's word for a button, blanks after an icon go (the icon
//! brings its own gap). At the exit every byte is put back. The key's name becomes one icon char; its layout entry (cell marker, advance) is
//! set just before the engine lays it out. The drawer gets a real proxy cell for a marked record (restored at its exit), the quad it inserts is
//! tagged by its vertex block, and glrender draws a tagged quad with our own icon (tools/game/icons/make_button_icons.py) on the font's pixels.
use crate::livejoy::PadControl;
use a2m_gen_runtime::mem::Mem;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

/// the icon char and a char that is laid out as nothing (no glyph in the font for either, so no language's text uses them)
const ICON: u8 = 0x90;
const NOTHING: u8 = 0x91;
/// the record cell markers of the icons (past the font's 146 cells; only the drawer reads record cells)
const MARK0: u8 = 0xa0;
const MARKS: usize = 95;
pub const CONTROLS: usize = 13;
/// host texture names of the icons (outside the game's texture names): TEX0 + the icon's number in icons.txt
pub const TEX0: u32 = 0x7f00_0000;
/// an icon's height, and the row of the font cell its first row lies on (the letters fill the 7th to the 13th line of its 16)
pub const HEIGHT: u32 = 13;
const ROW0: f32 = 4.0;
/// blank font pixels after an icon, as on the console version's title screen
const GAP: u8 = 4;
const NAME: u32 = 0x4d5ba0;   // the quoted key name the engine lays out
const CELL: u32 = 0x4cee40;   // per char: cell + 1
const ADVANCE: u32 = 0x4cef40;

static ON: AtomicBool = AtomicBool::new(false);
/// per player: does the player use a pad (the device used last), its icon set, the controls it lacks
static PAD_ACTIVE: [AtomicBool; 2] = [const { AtomicBool::new(false) }; 2];
static FAMILY: [AtomicU8; 2] = [const { AtomicU8::new(0) }; 2];
static MISSING: [std::sync::atomic::AtomicU16; 2] = [const { std::sync::atomic::AtomicU16::new(0) }; 2];
static KEY_USED: [AtomicBool; 2] = [const { AtomicBool::new(false) }; 2];
static START_ESC: AtomicBool = AtomicBool::new(false);
use crate::padset::{set_for, SETS};
const NAMES: [&str; CONTROLS] = ["south", "east", "west", "north", "lb", "rb", "lt", "rt", "up", "down", "left", "right", "start"];

/// REGRANWICH_PAD_GLYPHS (native_run: Modern on, Original off); `start_esc`: Start / B back act as Escape / F4 (pad menu keys)
pub fn configure(on: bool, start_esc: bool) { ON.store(on, Relaxed); START_ESC.store(start_esc, Relaxed); }
/// On or off in the running game (the pause menu's page)
pub fn switch(on: bool) { ON.store(on, Relaxed); }
pub fn on() -> bool { ON.load(Relaxed) }
/// The device `player` (0, 1) used last: true = the pad (native's live pump), with its icon set (SETS).
pub fn set_device(player: usize, pad: bool, family: u8) { PAD_ACTIVE[player].store(pad, Relaxed); if pad { FAMILY[player].store(family.min(5), Relaxed); } }
/// A key press (DirectInput scan code): the keyboard is the device used last. In the two-player game a key only one player has is that player's.
pub fn keyboard_used(mem: &Mem, scan: Option<u32>) {
    let has = |p: u32| scan.is_some_and(|k| SLOTS.iter().any(|s| mem.u32(s.0 + PLAYER2 * p) == k));
    let own = crate::pad2::two_player(mem) && has(0) != has(1);
    for p in 0..2 { if !own || has(p as u32) { KEY_USED[p].store(true, Relaxed); PAD_ACTIVE[p].store(false, Relaxed); } }
}
/// A pad poll: None = no pad connected (keyboard); Some(input) = connected, with or without input this poll.
pub fn pad_seen(player: usize, input: Option<bool>, family: u8) {
    match input {
        None => PAD_ACTIVE[player].store(false, Relaxed),
        Some(any) => if any || !KEY_USED[player].load(Relaxed) { set_device(player, true, family); },
    }
}
/// The controls a pad does not have, one bit each (NAMES), from its SDL mapping: an original GameCube pad has no left shoulder button. Their
/// prompts name the key. No mapping: everything is taken as there.
fn missing_in(mapping: &str) -> u16 {
    const FIELD: [&str; CONTROLS] = ["a", "b", "x", "y", "leftshoulder", "rightshoulder", "lefttrigger", "righttrigger", "dpup", "dpdown", "dpleft", "dpright", "start"];
    if mapping.is_empty() { return 0; }
    FIELD.iter().enumerate().filter(|(_, f)| !mapping.split(',').any(|m| m.split_once(':').is_some_and(|(k, v)| k == **f && !v.is_empty()))).fold(0, |b, (i, _)| b | 1 << i)
}
/// The set of a player's pad (SDL's instance id); asked again only when the pad changes.
pub fn connected_set(player: usize, id: Option<u32>) -> u8 {
    thread_local! { static LAST: Cell<[(Option<u32>, u8); 2]> = const { Cell::new([(None, 5); 2]) }; }
    let mut l = LAST.get();
    if let Some(id) = id.filter(|i| l[player].0 != Some(*i)) {
        use sdl3_sys::everything::*;
        let id = SDL_JoystickID(id);
        let (v, p, t) = unsafe { (SDL_GetGamepadVendorForID(id), SDL_GetGamepadProductForID(id), SDL_GetGamepadTypeForID(id).0) };
        // SAFETY: the mapping is SDL's own string, copied and freed once
        let map = unsafe { let m = SDL_GetGamepadMappingForID(id); let s = if m.is_null() { String::new() } else { std::ffi::CStr::from_ptr(m).to_string_lossy().into_owned() }; SDL_free(m.cast()); s };
        let missing = missing_in(&map); MISSING[player].store(missing, Relaxed);
        l[player] = (Some(id.0), set_for(v, p, t, std::env::var("SteamDeck").as_deref() == Ok("1"))); LAST.set(l);
        eprintln!("button icons: player {}: {} ({v:04x}:{p:04x}, type {t}, not on it: {:?})", player + 1, SETS[l[player].1 as usize], (0..CONTROLS).filter(|c| missing >> c & 1 != 0).map(|c| NAMES[c]).collect::<Vec<_>>());
    }
    l[player].1
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode { Off, Pad, Keys }
fn mode(mem: &Mem, player: usize) -> Mode {
    if !on() { return Mode::Off; }
    // REGRANWICH_DIAG_GLYPHS=<icon set 0..5, 6 = key caps>[,<player 2's>] (diagnostic, replays without any pad opened): as if that device were used last
    static DIAG: std::sync::OnceLock<Option<[u8; 2]>> = std::sync::OnceLock::new();
    if let Some(f) = DIAG.get_or_init(|| { let v = std::env::var("REGRANWICH_DIAG_GLYPHS").ok()?; let mut p = v.split(',').map(|x| x.parse().ok()); let a = p.next()??; Some([a, p.next().flatten().unwrap_or(a)]) }) {
        if f[player] > 5 { return Mode::Keys; }
        FAMILY[player].store(f[player], Relaxed); return Mode::Pad;
    }
    if PAD_ACTIVE[player].load(Relaxed) && mem.u32(0x639804) != 0 { Mode::Pad } else { Mode::Keys }
}

/// The glyph index of a pad control: south, east, west, north, LB, RB, LT, RT, up, down, left, right, start.
pub fn control_index(c: PadControl) -> Option<usize> {
    Some(match c {
        PadControl::Button(0) => 0, PadControl::Button(1) => 1, PadControl::Button(2) => 2, PadControl::Button(3) => 3,
        PadControl::Button(9) => 4, PadControl::Button(10) => 5, PadControl::LeftTrigger => 6, PadControl::RightTrigger => 7,
        PadControl::DpadUp => 8, PadControl::DpadDown => 9, PadControl::DpadLeft => 10, PadControl::DpadRight => 11,
        PadControl::Button(6) => 12,
        _ => return None,
    })
}

/// Player 2's key slots lie this far behind player 1's, in the same order.
const PLAYER2: u32 = 0x3c;
/// Player 1's key slots and the pad-record bit each sets (keyboard read 0x40e0c0): (slot, byte, bit).
const SLOTS: [(u32, u8, u8); 14] = [
    (0x639b8c, 2, 0x10), (0x639b94, 2, 0x20), (0x639b90, 2, 0x40), (0x639b98, 2, 0x80),
    (0x639bac, 3, 0x10), (0x639bb0, 3, 0x20), (0x639bb4, 3, 0x40), (0x639bb8, 3, 0x80),
    (0x639ba0, 3, 0x01), (0x639ba8, 3, 0x02), (0x639b9c, 3, 0x04), (0x639ba4, 3, 0x08),
    (0x639bbc, 2, 0x01), (0x639bc0, 2, 0x08),
];
const F4: u32 = 0x3e;

/// The glyph for a player's key scan code, from the game's current bindings; None = keep the key name.
pub fn glyph_for_scan(mem: &Mem, player: usize, scan: u32) -> Option<usize> {
    let there = |c: &usize| MISSING[player].load(Relaxed) >> c & 1 == 0;
    if scan == F4 { return START_ESC.load(Relaxed).then_some(1).filter(there); }   // F4 = the game's back; B sends it (pad menu keys)
    let &(_, byte, bit) = SLOTS.iter().find(|(s, ..)| mem.u32(*s + PLAYER2 * player as u32) == scan)?;
    let buttons: [u8; 12] = std::array::from_fn(|j| mem.u8(0x639b80 + j as u32));
    let bits: [u16; 12] = std::array::from_fn(|j| mem.u16(0x488704 + 2 * j as u32));
    control_index(crate::livejoy::pad_control(byte, bit, &buttons, &bits, START_ESC.load(Relaxed))?).filter(there)
}

/// The proxy cell for icons: an untinted, square cell the size of the letters (the tinted cells' median height; cell
/// table *0x4d5b00, 16 bytes per cell: +1 tint flag, +0xc / +0xe w / h, one texture each); (cell, width, height).
fn proxy(mem: &Mem) -> Option<(u8, u8, u8)> {
    let t = mem.u32(0x4d5b00);
    if t == 0 { return None; }
    let cell = |c: u32| { let e = t + c * 16; (mem.u8(e + 1), mem.u16(e + 0xc), mem.u16(e + 0xe)) };
    let mut hs: Vec<u16> = (0..146).map(cell).filter(|c| c.0 == 1 && c.2 > 0).map(|c| c.2).collect();
    hs.sort_unstable();
    let letter = *hs.get(hs.len() / 2)?;
    (0..146u32).filter_map(|c| { let (tint, w, h) = cell(c); (tint != 1 && w == h && w > 0).then_some((c as u8, w.min(255) as u8, (w as i32 - letter as i32).abs())) })
        .min_by_key(|x| x.2).map(|(c, w, _)| (c, w, w))
}

/// Whose key an action byte stands for (the engine's own choice, 0x466d50 case 0x14): (player 0 / 1, scan code).
fn scan_for(mem: &Mem, action: u8) -> Option<(usize, u32)> {
    let g = mem.u32(0x639b30); let two = crate::pad2::two_player(mem);
    // in the levels 0x24, 9 and 0x14 every action is player 2's while the active figure (0x45a120(8, ..)) is of kind 3
    let second = two && matches!(mem.u32(g), 0x24 | 9 | 0x14) && {
        let (a, b) = (mem.u32(0x4d5eb8), mem.u32(0x4d236c));
        (a == 0 || mem.u16(a + 0x34) != 8) && b != 0 && mem.u16(b + 0x34) == 3
    };
    const AT: [u32; 14] = [0x639bb8, 0x639bb0, 0x639bac, 0x639bb4, 0x639b9c, 0x639ba0, 0x639ba4, 0x639ba8, 0x639bbc, 0x639bc0, 0x639b98, 0x639b94, 0x639b8c, 0x639b90];
    let slot = match action {
        0..=0x13 => mem.u8(0x4cf118 + action as u32 + mem.u8(g + 0x95) as u32 * 16),
        0x22 => 0xe,
        0x23 => return Some((0, 0x1c)),
        0x14..=0x31 => mem.u8(0x4cf104 + action as u32),
        _ if two => return AT.get((action - 0x32) as usize).filter(|_| action < 0x3a).map(|&a| (1, mem.u32(a + PLAYER2))),
        _ => action - 0x32,
    };
    if slot == 0xe { return Some((0, F4)); }
    let p = (second && slot < 10) as usize;
    AT.get(slot as usize).map(|&a| (p, mem.u32(a + PLAYER2 * p as u32)))
}

/// All icons: name -> number, and (width, first byte in ICONS) by number
struct Icons { by_name: HashMap<&'static str, usize>, at: Vec<(u32, usize)> }
static PIXELS: &[u8] = include_bytes!("../assets/icons/icons.rgba");
fn icons() -> &'static Icons {
    static I: std::sync::OnceLock<Icons> = std::sync::OnceLock::new();
    I.get_or_init(|| {
        let (mut by_name, mut at, mut o) = (HashMap::new(), Vec::new(), 0);
        for (i, l) in include_str!("../assets/icons/icons.txt").lines().enumerate() {
            let (n, w) = l.rsplit_once(' ').expect("icons.txt"); let w: u32 = w.parse().expect("icons.txt");
            by_name.insert(n, i); at.push((w, o)); o += (w * HEIGHT * 4) as usize;
        }
        assert_eq!(o, PIXELS.len(), "icons.rgba does not fit icons.txt");
        Icons { by_name, at }
    })
}
/// The icon image of a host texture name: (width, height, RGBA rows top down).
pub fn image(name: u32) -> Option<(u32, u32, &'static [u8])> {
    let &(w, o) = icons().at.get(name.checked_sub(TEX0)? as usize)?;
    Some((w, HEIGHT, &PIXELS[o..o + (w * HEIGHT * 4) as usize]))
}
fn pad_icon(player: usize, control: usize) -> usize { icons().by_name[format!("{}_{}", SETS[FAMILY[player].load(Relaxed) as usize], NAMES[control]).as_str()] }
/// The cap of a key: by its place for the keys with a name, by the layout's own letter (`name`, the game's key name) for the others.
fn key_icon(scan: u32, name: &[u8]) -> Option<usize> {
    let cap = match scan {
        0x01 => "ESC", 0x0e => "BKSP", 0x0f => "TAB", 0x1c | 0x9c => "enter", 0x1d | 0x9d => "CTRL", 0x2a | 0x36 => "SHIFT", 0x38 | 0xb8 => "ALT", 0x39 => "SPACE",
        0x3a => "CAPS", 0x45 => "NUM", 0x46 => "SCR", 0xc7 => "HOME", 0xcf => "END", 0xc9 => "PGUP", 0xd1 => "PGDN", 0xd2 => "INS", 0xd3 => "DEL",
        0xc8 => "up", 0xd0 => "down", 0xcb => "left", 0xcd => "right",
        0x3b..=0x44 => ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10"][scan as usize - 0x3b], 0x57 => "F11", 0x58 => "F12",
        0x47..=0x53 => ["N7", "N8", "N9", "N-", "N4", "N5", "N6", "N+", "N1", "N2", "N3", "N0", "N."][scan as usize - 0x47], 0x37 => "N*", 0xb5 => "N/",
        _ => {
            let [c] = name else { return None };
            return icons().by_name.get(format!("key_{}", c.to_ascii_uppercase() as char).as_str()).copied();
        }
    };
    icons().by_name.get(format!("key_{cap}").as_str()).copied()
}

/// What the stream says about one key block: whose key, Enter's (its action byte was changed), the word "button" after it, the gap after its icon
#[derive(Clone, Copy, Debug, PartialEq)]
struct Key { player: usize, scan: u32, enter: bool, word: bool, gap: u8 }
thread_local! {
    static KEYS: RefCell<VecDeque<Key>> = const { RefCell::new(VecDeque::new()) };
    /// the stream's bytes changed for this call, in order: (address, byte before)
    static UNDO: RefCell<Vec<(u32, u8)>> = const { RefCell::new(Vec::new()) };
    /// the quote's layout entries while a name without quotes is laid out
    static QUOTE: Cell<Option<(u8, u8)>> = const { Cell::new(None) };
    /// marker number -> icon (textures' numbers)
    static MARKED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    static NEXT_MARK: Cell<usize> = const { Cell::new(0) };
}
fn change(mem: &mut Mem, a: u32, new: &[u8]) {
    UNDO.with(|u| for (i, &b) in new.iter().enumerate() { let a = a + i as u32; u.borrow_mut().push((a, mem.u8(a))); mem.set_u8(a, b); });
}
fn quote_back(mem: &mut Mem) { if let Some((c, a)) = QUOTE.take() { mem.set_u8(CELL + 0x27, c); mem.set_u8(ADVANCE + 0x27, a); } }

/// Entry of the text engine 0x466d50(box, stream, .., slot): reads the stream ahead and changes it for this call. `slot` > 0 only stores the call.
pub fn text_entry(mem: &mut Mem, stream: u32, slot: u32) {
    text_exit(mem);
    if !on() || stream == 0 || slot as u16 as i16 > 0 { return; }
    let mut keys = VecDeque::new(); let (mut p, mut text0) = (stream, stream);   // text0: where the text before this block begins
    while p < stream + 0x4000 {
        let (t, len) = (mem.u8(p), (mem.u8(p + 1) as u32) << 8 | mem.u8(p + 2) as u32);
        if t == 0x18 || len < 3 || (t == 0x11 && mem.u16(p + 3) != 0) { break; }   // the end of the text, or of its page (0x11)
        if t == 0x14 && len >= 4 {
            let (action, end) = (mem.u8(p + 3), p + len);
            // our own icon will stand here? (the words around it change only then)
            let (key, player) = (scan_for(mem, action), scan_for(mem, action).map_or(0, |k| k.0)); let m = mode(mem, player);
            let pad = m == Mode::Pad && key.is_some_and(|(p, s)| action == 0x23 || glyph_for_scan(mem, p, s).is_some());
            let mut q = p + 4; while q < end && mem.u8(q) == b' ' { q += 1; }
            let word = pad && q + 3 <= end && (0..3).all(|i| mem.u8(q + i).to_ascii_lowercase() == b"key"[i as usize]) && !(q + 3 < end && mem.u8(q + 3).is_ascii_alphabetic());
            if word { q += 3; }
            let next = if q < end { mem.u8(q) } else { b' ' };
            let gap = if word { GAP } else { match next { b'.' | b',' | b'!' | b'?' | b':' | b';' | b')' => 1, b'-' => 2, _ => GAP } };
            let known = action == 0x23 || pad || m == Mode::Keys;
            if known { let n = vec![NOTHING; (q - p - 4) as usize]; change(mem, p + 4, &n); }
            if pad {   // Spanish and Portuguese name the key before it; the words are the console version's
                let mut e = p; while e > text0 && mem.u8(e - 1) == b' ' { e -= 1; }
                let ends = |mem: &Mem, w: &[u8]| e >= text0 + w.len() as u32 && w.iter().enumerate().all(|(i, c)| mem.u8(e - w.len() as u32 + i as u32).to_ascii_lowercase() == *c);
                if ends(mem, b"la tecla") { change(mem, e - 8, b"el bot\xf3n"); }
                else if ends(mem, b"a tecla") && (e - 7 == text0 || !mem.u8(e - 8).is_ascii_alphabetic()) { change(mem, e - 7, b"o bot\xe3o"); }
            }
            if action == 0x23 { change(mem, p + 3, &[0x22]); }
            keys.push_back(Key { player, scan: key.map_or(0, |k| k.1), enter: action == 0x23, word, gap });
        }
        text0 = p + if t == 0x14 || t == 5 { 4 } else { 3 }; p += len;
    }
    KEYS.with(|k| *k.borrow_mut() = keys);
}
/// Exit of the text engine: the stream and the quote as they were.
pub fn text_exit(mem: &mut Mem) {
    UNDO.with(|u| for (a, b) in u.borrow_mut().drain(..).rev() { mem.set_u8(a, b); });
    quote_back(mem); KEYS.with(|k| k.borrow_mut().clear());
}
/// Is the key name asked for next one that only the icons ask for (an Enter block)?
pub fn own_question() -> bool { KEYS.with(|k| k.borrow().front().is_some_and(|k| k.enter)) }
/// The key name's host call inside the text engine (name at NAME + 1, scan code at 0x4d5ae0): with an icon for it, the name becomes the icon
/// char (and the word that follows it), and its layout entries are set. The char after it lets the engine's own line break see its width.
pub fn key_name(mem: &mut Mem) {
    if !on() { return; }
    let key = KEYS.with(|k| k.borrow_mut().pop_front()); let mut scan = mem.u32(0x4d5ae0);
    let mut key = key.unwrap_or(Key { player: 0, scan: 0, enter: false, word: false, gap: GAP }); let m = mode(mem, key.player);
    if key.enter && scan == F4 { scan = 0x1c; }
    if key.scan != scan { eprintln!("button icons: the stream and the engine disagree (scan {scan:#x}, {key:x?})"); key.enter = false; }
    let name: Vec<u8> = (1..32).map(|i| mem.u8(NAME + i)).take_while(|&b| b != 0).collect();
    let control = if m != Mode::Pad { None } else if key.enter { Some(0) } else { glyph_for_scan(mem, key.player, scan) };
    let icon = control.map(|c| pad_icon(key.player, c)).or_else(|| key_icon(scan, &name));
    if crate::env_set!("REGRANWICH_DIAG_GLYPHS") { eprintln!("button icons: scan {scan:#x} {key:?} -> {icon:?} (proxy {:?})", proxy(mem)); }
    // REGRANWICH_DIAG_ICONS=1 (diagnostic): every icon in turn, one a step
    let icon = if crate::env_set!("REGRANWICH_DIAG_ICONS") { crate::calllog::step_now().map(|s| { MARKED.with(|t| t.borrow_mut().clear()); s as usize % icons().at.len() }) } else { icon };
    let Some(icon) = icon else { return };
    let mark = MARKED.with(|t| { let mut t = t.borrow_mut(); t.iter().position(|&i| i == icon).or_else(|| {
        // all marks taken (many controllers in one session): the oldest are used again
        if t.len() < MARKS { t.push(icon); return Some(t.len() - 1); }
        let k = NEXT_MARK.replace((NEXT_MARK.get() + 1) % MARKS); t[k] = icon; Some(k)
    }) });
    let (Some(mark), Some(_)) = (mark, proxy(mem)) else { return };
    mem.set_u8(CELL + ICON as u32, MARK0 + mark as u8 + 1);
    mem.set_u8(ADVANCE + ICON as u32, icons().at[icon].0 as u8 + key.gap);
    let mut text = vec![ICON]; if key.word { text.extend(b"button"); } text.extend([NOTHING, 0]);
    for (i, &b) in text.iter().enumerate() { mem.set_u8(NAME + 1 + i as u32, b); }
    quote_back(mem); QUOTE.set(Some((mem.u8(CELL + 0x27), mem.u8(ADVANCE + 0x27))));
    mem.set_u8(CELL + 0x27, 0); mem.set_u8(ADVANCE + 0x27, 0);
}
/// Entry of the two layout functions 0x4668f0 / 0x466810: any text but the key name has its quotes again.
pub fn layout_entry(mem: &mut Mem, args: &[u32]) { if QUOTE.get().is_some() && !args.contains(&NAME) { quote_back(mem); } }

#[derive(Clone, Copy)]
struct Tag { icon: usize, cell: (f32, f32) }
thread_local! {
    /// inside the drawer: (record, x, y, marker number) of the marked records
    static PENDING: RefCell<Vec<(u32, i16, i16, u8)>> = const { RefCell::new(Vec::new()) };
    /// this frame's tagged vertex blocks
    static TAGS: RefCell<HashMap<u32, Tag>> = RefCell::new(HashMap::new());
}

/// Entry of the drawer 0x4662f0(.., records, count, ..): marked records get the proxy cell for the drawer's read.
pub fn drawer_entry(mem: &mut Mem, recs: u32, count: u32) {
    PENDING.with(|p| p.borrow_mut().clear());
    let marks = MARKED.with(|t| t.borrow().len()) as u8;
    if !on() || marks == 0 || recs == 0 { return; }
    let Some((cell, ..)) = proxy(mem) else { return };
    PENDING.with(|p| {
        let mut p = p.borrow_mut();
        for i in 0..count.min(4096) {
            let r = recs + 6 * i;
            let c = mem.u8(r + 5);
            if (MARK0..MARK0 + marks).contains(&c) {
                p.push((r, mem.u16(r) as i16, mem.u16(r + 2) as i16, c - MARK0));
                mem.set_u8(r + 5, cell);
            }
        }
    });
}
/// Exit of the drawer: the marked records get their markers back (the records may be drawn again).
pub fn drawer_exit(mem: &mut Mem) {
    PENDING.with(|p| { for (r, _, _, k) in p.borrow_mut().drain(..) { mem.set_u8(r + 5, MARK0 + k); } });
}
/// The quad insert 0x41cff0(prim) inside the drawer: a prim at a marked record's x / y draws that icon; its vertex block
/// `blk` (4 vertices of 16 bytes) is tagged for this frame.
pub fn quad_insert(mem: &Mem, prim: u32, blk: u32) {
    let (x, y) = (mem.u16(prim) as i16, mem.u16(prim + 2) as i16);
    let Some(k) = PENDING.with(|p| p.borrow().iter().find(|e| e.1 == x && e.2 == y).map(|e| e.3)) else { return };
    let Some((_, w, h)) = proxy(mem) else { return };
    let icon = MARKED.with(|t| t.borrow()[k as usize]);
    TAGS.with(|t| t.borrow_mut().insert(blk, Tag { icon, cell: (w as f32, h as f32) }));
}
fn tag(ptr: u32) -> Option<(u32, Tag)> { TAGS.with(|t| { let t = t.borrow(); (0..4).map(|i| ptr.wrapping_sub(16 * i)).find_map(|b| t.get(&b).map(|t| (b, *t))) }) }
/// The icon of the vertex at `ptr` (glrender, glVertex3fv): Some(texture name) for a tagged block's vertex.
pub fn tag_at(ptr: u32) -> Option<u32> { tag(ptr).map(|(_, t)| TEX0 + t.icon as u32) }
/// A tagged quad's vertex `v` (at `ptr`) placed for its icon: the quad covers the proxy cell, so it gives the size of a font pixel; the icon starts
/// at the cell's left edge, ROW0 pixels below its top (y grows upwards in these vertices), and is as many font pixels wide and high as drawn.
pub fn fit_vertex(mem: &Mem, ptr: u32, v: [f32; 3]) -> [f32; 3] {
    let Some((b, t)) = tag(ptr) else { return v };
    let of = |o: u32| (0..4).map(|i| f32::from_bits(mem.u32(b + 16 * i + o))).fold((f32::MAX, f32::MIN), |(l, h), x| (l.min(x), h.max(x)));
    place(of(0), of(4), t.cell, icons().at[t.icon].0 as f32, v)
}
fn place((x0, x1): (f32, f32), (y0, y1): (f32, f32), (cw, ch): (f32, f32), w: f32, v: [f32; 3]) -> [f32; 3] {
    let (px, py) = ((x1 - x0) / cw, (y1 - y0) / ch); let top = y1 - ROW0 * py;
    [if v[0] > (x0 + x1) / 2.0 { x0 + w * px } else { x0 }, if v[1] > (y0 + y1) / 2.0 { top } else { top - HEIGHT as f32 * py }, v[2]]
}
/// End of a frame (glrender's swap): the tags were for its draws.
pub fn frame_done() { TAGS.with(|t| t.borrow_mut().clear()); }

/// REGRANWICH_DIAG_TEXTS=<file> (diagnostic, live runs only; mock-ups of menu pages): lines `<step> <text number> <stream in hex>`; from that step on the
/// text stands in place of the level's own. The streams go over the level's long speeches (from text 139 on), the table's entry points there.
pub fn texts(mem: &mut Mem) {
    static ASK: std::sync::OnceLock<Vec<(u32, u32, Vec<u8>)>> = std::sync::OnceLock::new();
    thread_local! { static AT: Cell<(usize, u32)> = const { Cell::new((0, 0)) }; }
    let list = ASK.get_or_init(|| {
        let f = std::fs::read_to_string(std::env::var("REGRANWICH_DIAG_TEXTS").expect("REGRANWICH_DIAG_TEXTS=<file>")).expect("texts");
        let v: Vec<_> = f.lines().map(|l| { let w: Vec<&str> = l.split(' ').collect(); assert_eq!(w.len(), 3, "{l}");
            (w[0].parse().expect("step"), w[1].parse().expect("text"), (0..w[2].len() / 2).map(|i| u8::from_str_radix(&w[2][2 * i..2 * i + 2], 16).expect("hex")).collect()) }).collect();
        assert!(!v.is_empty() && v.is_sorted_by_key(|x| x.0), "texts: none, or not in the order of the steps"); v
    });
    let (step, table) = (crate::calllog::step_now().unwrap_or(0), mem.u32(0x4d5b88)); let (mut n, mut at) = AT.get();
    while n < list.len() && list[n].0 <= step && table != 0 {
        let (_, id, b) = &list[n]; if at == 0 { at = mem.u16(table + 2 * 139) as u32; }
        assert!(at + b.len() as u32 <= 0x648b, "texts: no room left"); mem.write_bytes(table + at, b); mem.set_u16(table + 2 * id, at as u16); at += b.len() as u32; n += 1;
    }
    AT.set((n, at));
}

/// REGRANWICH_DIAG_PROMPTS=<in>:<out>:<step>[:2 | :3] (diagnostic; 2 = as in the two-player game, 3 = there in level 9 with a figure of kind 3): from that step on, once, the game's text engine lays out every stream of <in> (u32
/// length, bytes) on a copy of the memory; <out> gets a line for each: its number and the records as x,y,cell (an icon's cell as i<width>+<gap>).
pub fn prompts(real: &Mem, host: &mut dyn sim::OutsideB) {
    static ASK: std::sync::OnceLock<Option<(String, String, u32, u8)>> = std::sync::OnceLock::new();
    static DONE: AtomicBool = AtomicBool::new(false);
    let Some((i, o, step, two)) = ASK.get_or_init(|| { let v = std::env::var("REGRANWICH_DIAG_PROMPTS").ok()?; let mut p = v.split(':'); Some((p.next()?.into(), p.next()?.into(), p.next()?.parse().ok()?, p.next().map_or(0, |x| x.parse().expect("prompts: 2 or 3")))) }) else { return };
    if DONE.load(Relaxed) || crate::calllog::step_now().unwrap_or(0) < *step || DONE.swap(true, Relaxed) { return; }
    const AT: u32 = 0x7180_0000;
    let (b, ctx) = (std::fs::read(i).expect("prompts"), sim::Sim::default());
    let mut m = real.clone(); let mem = &mut m; mem.push_region(AT, a2m_gen_runtime::pages::Pages::zeroed(0x10000));
    if *two > 0 { let g = mem.u32(0x639b30); mem.set_u8(g + 0xa4, mem.u8(g + 0xa4) | 0x10); }
    if *two == 3 { let g = mem.u32(0x639b30); mem.set_u32(g, 9); mem.set_u32(0x4d5eb8, 0); mem.set_u32(0x4d236c, AT + 0xf000); mem.set_u16(AT + 0xf034, 3); }
    let (mut p, mut n, mut text) = (0, 0, String::new());
    while p + 4 <= b.len() {
        let l = u32::from_le_bytes(b[p..p + 4].try_into().unwrap()) as usize; let s = &b[p + 4..p + 4 + l]; p += 4 + l;
        mem.write_bytes(AT, s); mem.write_bytes(AT + l as u32, &[0x18, 0, 0]);
        mem.set_u16(0x4d5afc, 0); mem.set_u16(0x4d598e, 0); mem.set_u32(0x4d5af0, 0); mem.set_u32(0x4d5990, 0);
        sim::gen::f_00466d50(mem, &ctx, host, 0, AT as i32, 0, 0);
        assert_eq!(mem.read_bytes(AT, l).as_deref(), Some(s), "stream {n} not put back");
        text += &format!("{n}"); let r0 = mem.u32(0x4d5af8);
        for k in 0..mem.u16(0x4d5afc) as u32 {
            let r = r0 + 6 * k; let c = mem.u8(r + 5);
            let cell = if c >= MARK0 { MARKED.with(|t| format!("i{}", icons().at[t.borrow()[(c - MARK0) as usize]].0)) } else { c.to_string() };
            text += &format!(" {},{},{cell}", mem.i16(r), mem.i16(r + 2));
        }
        text.push('\n'); n += 1;
    }
    std::fs::write(o, text).expect("prompts out"); eprintln!("prompts: {n} streams laid out");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_control_and_key_has_an_icon() {
        assert_eq!((control_index(PadControl::Button(0)), control_index(PadControl::Button(6)), control_index(PadControl::Button(4))), (Some(0), Some(12), None));
        for f in 0..6 { FAMILY[1].store(f, Relaxed); for k in 0..CONTROLS { assert_eq!(image(TEX0 + pad_icon(1, k) as u32).unwrap().1, HEIGHT); } }
        FAMILY[1].store(0, Relaxed);
        for s in (0x01..=0x58).chain([0x9c, 0x9d, 0xb5, 0xb8, 0xc7, 0xc8, 0xc9, 0xcb, 0xcd, 0xcf, 0xd0, 0xd1, 0xd2, 0xd3]) {
            let letter = !matches!(s, 0x01 | 0x0e | 0x0f | 0x1c | 0x1d | 0x2a | 0x36..=0x53 | 0x57.. | 0x54..=0x56);
            if !matches!(s, 0x54..=0x56) { assert!(key_icon(s, if letter { b"z" } else { b"?name" }).is_some(), "{s:#x}"); }
        }
        assert_eq!(key_icon(0x27, &[0xf6]), None);   // a letter without a cap keeps the game's name
        assert_eq!(image(TEX0 + icons().at.len() as u32), None);
    }
    #[test]
    fn controls_a_pad_lacks() {
        // the shape of SDL's mappings for the GameCube adapter and for the Switch 2 GameCube pad
        let gc = "0300,Nintendo GameCube Controller,a:b0,x:b2,dpdown:b6,dpleft:b4,dpright:b5,dpup:b7,lefttrigger:a4,rightshoulder:b9,righttrigger:a5,start:b8,b:b1,y:b3,";
        assert_eq!((missing_in(gc), missing_in(&format!("{gc}leftshoulder:b6,")), missing_in("")), (1 << 4, 0, 0));
    }
    /// The button a prompt shows is the button that counts: every button and every kind of pad, both players, in play, in a level that has locked the
    /// pause menu (the sequence games: 0x10) and with a page of the menu up, where only B changes (it goes back, as the F4 prompts say).
    #[test]
    fn the_button_shown_is_the_button_that_counts() {
        use crate::livejoy::{menu_back, LiveJoy, Reading, DIPROP_RANGE};
        const BITS: [u16; 12] = [0x40, 0x80, 0x20, 0x04, 0x08, 0x10, 0x01, 0x02, 0x100, 0x800, 0, 0];
        // the slot of an action (0x466d50) and the bit of the record that the levels' scripts ask for
        const WANT: [u8; 8] = [0x80, 0x20, 0x10, 0x40, 0x04, 0x01, 0x08, 0x02];
        let mut m = Mem::default(); for p in [0x1000u32, 0x488000, 0x4cf000, 0x4d2000, 0x4d5000, 0x639000] { m.push_region(p, a2m_gen_runtime::pages::Pages::zeroed(0x1000)); }
        m.set_u32(0x639b30, 0x1800); for k in 0..16 { m.set_u8(0x4cf118 + k, k as u8); }
        for k in 0..12 { m.set_u8(0x639b80 + k, k as u8); m.set_u16(0x488704 + 2 * k, BITS[k as usize]); }
        for (k, &(a, ..)) in SLOTS.iter().enumerate() { m.set_u32(a, 0x10 + k as u32); m.set_u32(a + PLAYER2, 0x70 + k as u32); }
        let mut joy = LiveJoy::new(); for o in [0, 4] { joy.set_property(DIPROP_RANGE, o, 1, -127, 128); }
        let map = std::array::from_fn(|i| i as u8);
        for two in [false, true] {
            m.set_u8(0x18a4, if two { 0x10 } else { 0 });
            for (n, &want) in WANT.iter().enumerate() { for row in [0u8, 0x32] {
                let (player, scan) = scan_for(&m, n as u8 + row).unwrap(); assert_eq!(player, (two && row != 0) as usize);
                // keyboard: the key named sets the bit asked for, for that player
                let own = PLAYER2 * player as u32; assert_eq!(SLOTS.iter().find(|s| m.u32(s.0 + own) == scan).map(|s| (s.1, s.2)), Some((3, want)));
                // pad: the control shown, pressed
                let control = glyph_for_scan(&m, player, scan).unwrap();
                let mut r = Reading::default(); match control { 0..=3 => r.buttons[control] = true, 4 | 5 => r.buttons[control + 5] = true, 6 | 7 => r.axes[control - 2] = i16::MAX, _ => panic!("{control}") }
                for set in SETS { assert!(icons().by_name.contains_key(format!("{set}_{}", NAMES[control]).as_str())); }
                for menu in [0u8, 1, 2] {
                    // as native.rs does it for player 1: B may go to the game as F4, which the keyboard's reader takes for Triangle
                    let (back, hide) = menu_back(true, menu, r.buttons[1], false); let mut g = r; if hide { g.buttons[1] = false; }
                    let mut got = !crate::pad2::record(&joy.state(Some(&g)), &map, &BITS)[3]; if back { got |= 0x10; }
                    let expect = if control == 1 && menu != 0 { 0x10 } else { want };
                    assert_eq!(got, expect, "action {n:#x} row {row:#x}, menu {menu:#x}: shown {}, counted {got:#x}", NAMES[control]);
                }
            } }
        }
    }
    #[test]
    fn placed_on_font_pixels() {
        // a 16 x 16 cell over 32 x 64 units: a pixel is 2 x 4; an icon 19 wide
        let f = |x, y| place((100.0, 132.0), (0.0, 64.0), (16.0, 16.0), 19.0, [x, y, 5.0]);
        assert_eq!((f(100.0, 64.0), f(132.0, 0.0)), ([100.0, 48.0, 5.0], [138.0, -4.0, 5.0]));
    }
    fn stream(blocks: &[(u8, &[u8])]) -> Vec<u8> { [(0, &b""[..])].iter().chain(blocks).flat_map(|(t, c)| [&[*t, 0, c.len() as u8 + 3], *c].concat()).chain([0x18, 0, 0]).collect() }
    #[test]
    fn words_change_for_the_call_only() {
        sim::init_runtime();
        let mut m = Mem::default(); m.push_region(0x1000, a2m_gen_runtime::pages::Pages::zeroed(0x1000)); m.push_region(0x4c0000, a2m_gen_runtime::pages::Pages::zeroed(0x20000));
        m.push_region(0x639000, a2m_gen_runtime::pages::Pages::zeroed(0x1000)); m.set_u32(0x639b30, 0x1800); m.set_u32(0x639804, 1);
        configure(true, true); set_device(0, true, 1);
        for (from, to, word) in [
            (stream(&[(5, b"\x01press the "), (0x14, b"\x23 key to exit ")]), stream(&[(5, b"\x01press the "), (0x14, b"\x22\x91\x91\x91\x91 to exit ")]), true),
            (stream(&[(5, b"\x01pulsa la tecla "), (0x14, b"\x23 para salir")]), stream(&[(5, b"\x01pulsa el bot\xf3n "), (0x14, b"\x22\x91para salir")]), false),
            (stream(&[(5, b"\x01pressione a tecla "), (0x14, b"\x22.")]), stream(&[(5, b"\x01pressione o bot\xe3o "), (0x14, b"\x22.")]), false),
            (stream(&[(0x14, b"\x23 keys")]), stream(&[(0x14, b"\x22\x91keys")]), false),
        ] {
            m.write_bytes(0x1000, &from); text_entry(&mut m, 0x1000, 0);
            assert_eq!(m.read_bytes(0x1000, to.len()), Some(to)); assert_eq!(KEYS.with(|k| k.borrow()[0].word), word);
            text_exit(&mut m); assert_eq!(m.read_bytes(0x1000, from.len()), Some(from));
        }
        // whose key: actions from 0x32 on are player 2's in the two-player game, in level 9 every action with a figure of kind 3
        m.push_region(0x488000, a2m_gen_runtime::pages::Pages::zeroed(0x1000));
        for (k, &(a, ..)) in SLOTS.iter().enumerate() { m.set_u32(a, 0x10 + k as u32); m.set_u32(a + PLAYER2, 0x40 + k as u32); }
        for k in 0..0x14 { m.set_u8(0x4cf118 + k, k as u8); }
        assert_eq!((scan_for(&m, 0x32), scan_for(&m, 0), scan_for(&m, 0x22)), (Some((0, 0x17)), Some((0, 0x17)), Some((0, F4))));
        m.set_u8(0x18a4, 0x10); assert_eq!((scan_for(&m, 0x32), scan_for(&m, 0x39), scan_for(&m, 0)), (Some((1, 0x47)), Some((1, 0x49)), Some((0, 0x17))));
        m.set_u32(0x1800, 9); m.set_u32(0x4d236c, 0x1900); assert_eq!(scan_for(&m, 0), Some((0, 0x17)));
        m.set_u16(0x1934, 3); assert_eq!((scan_for(&m, 0), scan_for(&m, 9), scan_for(&m, 10)), (Some((1, 0x47)), Some((1, 0x4d)), Some((0, 0x13))));
        // a key of player 2 alone leaves player 1's pad icons
        let now = || (PAD_ACTIVE[0].load(Relaxed), PAD_ACTIVE[1].load(Relaxed));
        set_device(1, true, 0); keyboard_used(&m, Some(0x47)); assert_eq!(now(), (true, false));
        keyboard_used(&m, Some(0x01)); assert_eq!(now(), (false, false));
        configure(false, false);
    }
}
