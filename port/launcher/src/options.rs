//! The settings a player changes in the launcher, where the game's old menu had them: keys and controller buttons, picture, sound, language. They are kept where
//! the game reads them: config.pc (the game's own file, 248 bytes), settings.cfg (the port's, the same rows as the game's "more settings") and launcher.cfg.
use crate::pages::{Kind, Row, Topic};
use crate::settings::{self, Needs, Opt, Settings, LOOK, OPTS};
use crate::setup::{Cfg, Paths};
use crate::text::{self, tr};
use crate::{keynames, livejoy, livekeys};
use std::path::PathBuf;

/// config.pc: the version in its first word, its length
const VERSION: u32 = 0x14;
const LEN: usize = 0xf8;
const EFFECTS: (usize, u32) = (0x30, 128);
const MUSIC: (usize, u32) = (0x34, 80);
const BUTTONS: usize = 0x40;
/// player 1's keys start here, player 2's 0x3c later
const KEYS: usize = 0x4c;
const PLAYER2: usize = 0x3c;
/// the keys of a player as the old menu listed them: name, place behind KEYS, controller slot
const ACTIONS: [(&str, usize, Option<usize>); 12] = [("Run", 0, None), ("Down", 4, None), ("Left", 0xc, None), ("Right", 8, None), ("Jump", 0x28, Some(0)), ("Kick / Spin", 0x2c, Some(1)), ("Sneak / Pull a face", 0x24, Some(2)),
    ("Call Bugs / Taz", 0x10, Some(3)), ("Switch player", 0x18, Some(4)), ("Action", 0x20, Some(5)), ("Camera left", 0x14, Some(6)), ("Camera right", 0x1c, Some(7))];
/// a controller's button in `bind`: this plus DirectInput's button number
pub const PAD: u32 = 0x1000;
/// how a row says "this one" / "not this one", and a button picture (its name follows)
pub const CHOSEN: &str = "\u{1}";
pub const OPEN: &str = "\u{2}";
pub const ICON: char = '\u{3}';
/// the game's languages in its own numbers (5 has no texts)
const LANGUAGES: [(&str, usize); 6] = [("English", 0), ("Fran\u{e7}ais", 1), ("Deutsch", 2), ("Espa\u{f1}ol", 3), ("Italiano", 4), ("Nederlands", 6)];

pub struct Options { paths: Paths, pc: Vec<u8>, set: Settings, /** lines of the monitor, 0 = not known */ pub lines: u32, /** the last write that failed */ pub error: Option<String> }

impl Options {
    pub fn new(paths: &Paths) -> Options { let mut o = Options { paths: paths.clone(), pc: vec![], set: Settings::default(), lines: 0, error: None }; o.read(); o }
    fn pc_file(&self) -> PathBuf { self.paths.saves().join("config.pc") }
    fn set_file(&self) -> PathBuf { self.paths.saves().join("settings.cfg") }
    /// reads the files again: the game writes them too
    pub fn read(&mut self) {
        self.pc = std::fs::read(self.pc_file()).ok().filter(|b| b.len() == LEN && word(b, 0) == VERSION).unwrap_or_else(|| fresh(letter));
        let t = std::fs::read(self.set_file()).ok().map(|b| String::from_utf8_lossy(&b).into_owned()); self.set = Settings::read(t.as_deref(), |_| None);
        text::set_language(language(&self.paths));
    }
    fn kept(&mut self, r: std::io::Result<()>, what: PathBuf) { self.error = r.err().map(|e| format!("{}: {e}", what.display())); if let Some(e) = &self.error { eprintln!("[launcher] {e}"); } }
    fn keep_pc(&mut self) {
        let f = self.pc_file(); let tmp = f.with_extension("new");
        let r = std::fs::create_dir_all(self.paths.saves()).and_then(|_| std::fs::write(&tmp, &self.pc)).and_then(|_| std::fs::rename(&tmp, &f)); self.kept(r, f);
    }
    fn keep_set(&mut self) { let f = self.set_file(); let r = settings::save(&f, &self.set.text()); self.kept(r, f); }

    /// the window as the game leaves it: its last size (maximized?), and fullscreen
    pub fn window(&self) -> (Option<(u32, u32, bool)>, bool) { (self.set.size, settings::opt("fullscreen").is_some_and(|o| self.set.value(o) == 1)) }

    /// the window's key for it, wherever the player is
    pub fn turn_fullscreen(&mut self) { if let Some(o) = settings::opt("fullscreen") { if self.set.turn(o, true).is_some() { self.keep_set(); } } }

    /// the port's settings on a page: the look first on the picture page
    fn opts(&self, t: Topic) -> Vec<&'static Opt> {
        let page = match t { Topic::Video => 0, Topic::More(p) => p as usize, Topic::Controls => 2, _ => return vec![] };
        let on = |id: &str| settings::opt(id).is_some_and(|o| self.set.value(o) == 1);
        OPTS.iter().filter(|o| o.page == page && match o.needs { Needs::Nothing => true, Needs::WidePicture => on("widescreen"), Needs::SmoothMotion => on("smooth") }).collect()
    }
    fn opt_row(&self, o: &Opt) -> Row { Row { name: said(o.id), value: said(o.values[self.set.value(o)].0), note: o.note.map(said).unwrap_or_default(), kind: Kind::Turn } }
    pub fn rows(&self, t: Topic) -> Vec<Row> {
        let row = |name: String, value: String, kind| Row { name, value, note: String::new(), kind };
        let mut v = Vec::new();
        match t {
            Topic::Controls => {
                for (n, k) in [("Keyboard: player one", 0), ("Keyboard: player two", 1), ("Controller buttons", 2)] { v.push(row(tr(n).into(), String::new(), Kind::Open(Topic::Keys(k)))); }
                v.extend(self.opts(t).into_iter().map(|o| self.opt_row(o)));
            }
            Topic::Keys(2) => for (n, _, slot) in ACTIONS { if let Some(s) = slot { v.push(row(tr(n).into(), button(self.pc[BUTTONS + s]), Kind::Wait)); } },
            Topic::Keys(p) => for (n, at, _) in ACTIONS { v.push(row(tr(n).into(), key(word(&self.pc, KEYS + PLAYER2 * p as usize + at)), Kind::Wait)); },
            Topic::Video => {
                v.push(row(said(LOOK), said(["original", "modern", "own"][self.set.look()]), Kind::Turn)); v.extend(self.opts(t).into_iter().map(|o| self.opt_row(o)));
                for (n, p) in [("display", settings::DISPLAY), ("advanced", 3)] { v.push(row(said(n), String::new(), Kind::Open(Topic::More(p as u8)))); }
            }
            Topic::More(_) => v.extend(self.opts(t).into_iter().map(|o| self.opt_row(o))),
            Topic::Sound => for (n, (at, full)) in [("Music", MUSIC), ("Sound effects", EFFECTS)] { v.push(row(tr(n).into(), format!("{} %", (word(&self.pc, at).min(full) * 100 + full / 2) / full), Kind::Turn)); },
            Topic::Language => for (n, l) in languages(&self.paths) { v.push(row(n.into(), if l == language(&self.paths) { CHOSEN } else { OPEN }.into(), Kind::Pick)); },
        }
        v
    }
    pub fn turn(&mut self, t: Topic, row: usize, up: bool) {
        match t {
            Topic::Sound => {
                let Some(&(at, full)) = [MUSIC, EFFECTS].get(row) else { return };
                // twenty steps, as the old menu's bars had
                let step = (word(&self.pc, at).min(full) * 20 + full / 2) / full; let step = if up { (step + 1).min(20) } else { step.saturating_sub(1) };
                put(&mut self.pc, at, step * full / 20); self.keep_pc();
            }
            Topic::Language => if let Some((_, l)) = languages(&self.paths).nth(row) {
                let mut c = Cfg::load(&self.paths.cfg); c.set("language", &l.to_string()); let r = c.save(&self.paths.cfg); let f = self.paths.cfg.clone(); self.kept(r, f); text::set_language(l);
            },
            Topic::Video if row == 0 => { self.set.turn_look(up); self.keep_set(); }
            _ => {
                let first = match t { Topic::Video => 1, Topic::Controls => 3, _ => 0 };
                let Some(o) = row.checked_sub(first).and_then(|r| self.opts(t).get(r).copied()) else { return };
                // a resolution above the monitor's lines gives nothing to see
                let lines = self.lines; let can = |v: usize| o.id != "resolution" || lines == 0 || o.values[v].0.parse::<u32>().map_or(true, |l| l <= lines);
                if self.set.turn_among(o, up, can).is_some() { self.keep_set(); }
            }
        }
    }
    /// A key or button for an action. One that another action has changes places with it, so that no action is left without.
    pub fn bind(&mut self, t: Topic, row: usize, code: u32) -> bool {
        match t {
            Topic::Keys(2) => {
                let Some(b) = code.checked_sub(PAD).filter(|b| livejoy::BUTTONS.iter().any(|x| x.0 as u32 == *b) || matches!(b, 6 | 7)) else { return false };
                let slots: Vec<usize> = ACTIONS.iter().filter_map(|a| a.2).collect(); let Some(&s) = slots.get(row) else { return false };
                let was = self.pc[BUTTONS + s]; if let Some(o) = slots.iter().find(|o| self.pc[BUTTONS + **o] as u32 == b) { self.pc[BUTTONS + o] = was; } self.pc[BUTTONS + s] = b as u8;
            }
            Topic::Keys(p) => {
                // Escape and F4 are the game's own menu keys, F9 and F11 the window's
                if code >= PAD || matches!(code, 0x01 | 0x3e | 0x43 | 0x57) || row >= ACTIONS.len() { return false; }
                let all: Vec<usize> = (0..2).flat_map(|q| ACTIONS.iter().map(move |a| KEYS + PLAYER2 * q + a.1)).collect(); let at = all[p as usize * ACTIONS.len() + row];
                let was = word(&self.pc, at); if let Some(o) = all.iter().find(|o| plain(word(&self.pc, **o)) == code) { put(&mut self.pc, *o, was); } put(&mut self.pc, at, code);
            }
            _ => return false,
        }
        self.keep_pc(); true
    }
}

pub fn language(paths: &Paths) -> usize { Cfg::load(&paths.cfg).get("language").and_then(|l| l.parse().ok()).filter(|l| languages(paths).any(|x| x.1 == *l)).unwrap_or(0) }
/// the American disc speaks English, French and Spanish
fn languages(paths: &Paths) -> impl Iterator<Item = (&'static str, usize)> { let all = paths.edition == regranwich_import::edition::Edition::Europe; LANGUAGES.into_iter().filter(move |l| all || matches!(l.1, 0 | 1 | 3)) }
fn word(b: &[u8], at: usize) -> u32 { u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) }
fn put(b: &mut [u8], at: usize, v: u32) { b[at..at + 4].copy_from_slice(&v.to_le_bytes()); }
/// the game writes some extended keys as 0x80 + n (DirectInput) and some as 0x100 + n; both mean the same
fn plain(k: u32) -> u32 { if (0x80..0x100).contains(&k) { k + 0x80 } else { k } }
fn latin(b: &[u8]) -> String { b.iter().take_while(|c| **c != 0).map(|c| *c as char).collect() }
/// a word of the game's "more settings" pages, written as a name
fn said(id: &str) -> String { let w = latin(&settings::word(id, text::language())); let mut c = w.chars(); c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect()) }
fn key(k: u32) -> String { if k == 0 || k > 0x1ff { "-".into() } else { latin(&keynames::name(plain(k))) } }
fn button(di: u8) -> String {
    let n = match di { 6 => "lt", 7 => "rt", _ => match livejoy::BUTTONS.iter().find(|b| b.0 == di as usize).map(|b| b.1) { Some(0) => "south", Some(1) => "east", Some(2) => "west", Some(3) => "north", Some(9) => "lb", Some(10) => "rb", Some(6) => "start", _ => return format!("{}", di as u32 + 1) } };
    format!("{ICON}{n}")
}
/// the letter a key types here
fn letter(scan: u32) -> Option<char> { let n = latin(&keynames::name(scan)); let mut c = n.chars(); c.next().filter(|_| c.next().is_none()) }

/// What the game writes at its first start: its values, the letter keys where this keyboard has them.
fn fresh(letter: impl Fn(u32) -> Option<char>) -> Vec<u8> {
    let mut b = vec![0u8; LEN]; const ONE: u32 = 0x3ff0_0000;
    for (at, v) in [(0, VERSION), (4, 2), (0x10, 640 | 480 << 16), (0x14, 1), (0x18, 2), (0x24, ONE), (0x2c, ONE), (EFFECTS.0, 128), (MUSIC.0, 40), (0x38, 100), (0xcc, 0x110), (0xdc, ONE), (0xe4, ONE), (0xec, ONE)] { put(&mut b, at, v); }
    for i in 0..12 { b[BUTTONS + i] = i as u8; }
    let at = |scan: u32, c: char| (0x10..=0x19).chain(0x1e..=0x26).chain(0x2c..=0x32).find(|s| letter(*s) == Some(c)).unwrap_or(scan);
    let one = [0x148, 0x150, 0x14d, 0x14b, at(0x1e, 'A'), at(0x20, 'D'), at(0x1f, 'S'), at(0x21, 'F'), at(0x11, 'W'), at(0x10, 'Q'), at(0x12, 'E'), at(0x13, 'R'), 0x0f, 0x01, 0];
    let two = [0x48, 0x4c, 0x4d, 0x4b, at(0x26, 'L'), 0x27, at(0x25, 'K'), 0x28, at(0x18, 'O'), at(0x17, 'I'), at(0x19, 'P'), 0x1a, 0x9d, 0x36, 0];
    for (i, k) in one.into_iter().chain(two).enumerate() { put(&mut b, KEYS + 4 * i, k); }
    put(&mut b, 0xc4, 0x0f); put(&mut b, 0xc8, 0x1c);
    b
}
/// an SDL key as config.pc writes it
pub fn code_of(sdl_scancode: u32) -> Option<u32> { livekeys::win_key(sdl_scancode).map(|k| k.scan as u32 | (k.extended as u32) << 8) }

#[cfg(test)]
mod tests {
    use super::*;
    fn at(name: &str) -> (Options, PathBuf) { let d = std::env::temp_dir().join(format!("rg-opt-{name}-{}", std::process::id())); let _ = std::fs::remove_dir_all(&d); std::fs::create_dir_all(&d).unwrap(); (Options::new(&Paths::at(d.clone())), d) }
    fn us(s: u32) -> Option<char> { match s { 0x10..=0x19 => "QWERTYUIOP".chars().nth(s as usize - 0x10), 0x1e..=0x26 => "ASDFGHJKL".chars().nth(s as usize - 0x1e), 0x2c..=0x32 => "ZXCVBNM".chars().nth(s as usize - 0x2c), _ => None } }

    #[test]
    fn a_first_file() {
        let b = fresh(us); assert_eq!((b.len(), word(&b, 0), word(&b, 0x34), &b[0x40..0x4c]), (LEN, 0x14, 40, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11][..]));
        assert_eq!((word(&b, 0x4c), word(&b, 0x5c), word(&b, 0x60), word(&b, 0x7c), word(&b, 0x88), word(&b, 0xb8), word(&b, 0xc8)), (0x148, 0x1e, 0x20, 0x0f, 0x48, 0x9d, 0x1c));
        // a French keyboard types A where the American one has Q
        let fr = fresh(|s| match s { 0x10 => Some('A'), 0x1e => Some('Q'), _ => us(s) }); assert_eq!((word(&fr, 0x5c), word(&fr, 0x70)), (0x10, 0x1e));
    }
    #[test]
    fn keys_change_places_and_are_kept() {
        let (mut o, d) = at("keys"); let t = Topic::Keys(0); let v = |o: &Options, p, r: usize| o.rows(Topic::Keys(p))[r].value.clone(); let (jump, kick) = (v(&o, 0, 4), v(&o, 0, 5)); assert!(!jump.is_empty() && jump != kick);
        let code = word(&o.pc, KEYS + 0x2c); assert!(o.bind(t, 4, code)); assert_eq!((v(&o, 0, 4), v(&o, 0, 5)), (kick, jump.clone()));
        // player 2's right Ctrl stands as 0x9d in the file and comes as 0x11d
        assert!(o.bind(t, 4, 0x11d)); assert_eq!(word(&o.pc, KEYS + 0x28), 0x11d); assert!(!o.bind(t, 4, 1) && !o.bind(t, 4, 0x3e) && !o.bind(t, 99, 0x20) && !o.bind(t, 4, PAD));
        assert_eq!(Options::new(&Paths::at(d.clone())).pc, o.pc); assert_eq!(o.rows(t).len(), 12); std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn controller_buttons_change_places() {
        let (mut o, d) = at("pad"); let t = Topic::Keys(2); assert_eq!(o.rows(t)[0].value, "\u{3}south"); assert_eq!(o.rows(t).len(), 8);
        assert!(o.bind(t, 0, PAD + 5)); assert_eq!((o.rows(t)[0].value.as_str(), o.rows(t)[5].value.as_str()), ("\u{3}north", "\u{3}south")); assert!(!o.bind(t, 0, 0x20) && !o.bind(t, 0, PAD + 20) && !o.bind(t, 9, PAD)); std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn volumes_have_ends() {
        let (mut o, d) = at("sound"); let v = |o: &Options, r: usize| o.rows(Topic::Sound)[r].value.clone(); assert_eq!((v(&o, 0), v(&o, 1)), ("50 %".into(), "100 %".into()));
        o.turn(Topic::Sound, 1, true); assert_eq!(v(&o, 1), "100 %"); for _ in 0..30 { o.turn(Topic::Sound, 0, false); } assert_eq!((v(&o, 0), word(&o.pc, 0x34)), ("0 %".into(), 0)); o.turn(Topic::Sound, 0, true); assert_eq!(v(&o, 0), "5 %");
        for _ in 0..30 { o.turn(Topic::Sound, 0, true); } assert_eq!(word(&o.pc, 0x34), 80); std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn the_ports_settings_and_the_language() {
        let (mut o, d) = at("set"); o.lines = 1080; let find = |o: &Options, t, id: &str| o.rows(t).iter().position(|r| r.name == said(id)); let w = find(&o, Topic::Video, "widescreen").unwrap();
        assert!(find(&o, Topic::More(3), "hud").is_some()); o.turn(Topic::Video, w, true); assert!(find(&o, Topic::More(3), "hud").is_none(), "only with a wide picture"); assert_eq!(o.rows(Topic::Video)[0].value, said("own"));
        let r = find(&o, Topic::More(1), "resolution").unwrap(); let mut seen = vec![]; for _ in 0..3 { o.turn(Topic::More(1), r, true); seen.push(o.rows(Topic::More(1))[r].value.clone()); } assert_eq!(seen, ["480", "960", &said("window")]);
        assert_eq!(Options::new(&Paths::at(d.clone())).set.text(), o.set.text()); let j = find(&o, Topic::Controls, "jump").unwrap(); assert_eq!(o.rows(Topic::Controls)[j].note, said("course"));
        assert_eq!(language(&Paths::at(d.clone())), 0); assert_eq!(o.rows(Topic::Language).iter().filter(|r| r.value == CHOSEN).count(), 1); std::fs::write(&o.paths.cfg, "language=5\n").unwrap(); assert_eq!(language(&o.paths), 0, "no texts"); std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn a_damaged_file_is_not_taken() { let (o, d) = at("bad"); std::fs::create_dir_all(o.paths.saves()).unwrap(); std::fs::write(o.pc_file(), [1; 40]).unwrap(); assert_eq!(word(&Options::new(&o.paths).pc, 0), VERSION); std::fs::remove_dir_all(d).unwrap(); }
}
