//! The port's pages in the game's pause menu: one row "more settings" under the last row of the game's own options page, and what it opens.
//! The game stays on its options page underneath. Drawing: our lines are given to the game's own text engine
//! 0x466d50 in place of the page's texts, for that one call (the bytes are put back at its exit), so letters, colours, blinking and the slide
//! are the game's. Input: at the pad decoder 0x461100, where the game has put keys and pads into one record per player; a press that is ours
//! never reaches the game, also not while it is still held afterwards. Sounds: the game's own menu sounds, as voices of the port's own. Real play only, in every look.
use crate::settings::{self, Needs, Opt, Settings, When, LOOK, OPTS};
use a2m_gen_runtime::mem::Mem;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;

const UP: u16 = 0x1000;
const RIGHT: u16 = 0x2000;
const DOWN: u16 = 0x4000;
const LEFT: u16 = 0x8000;
const ACCEPT: u16 = 0x40;
const BACK: u16 = 0x10;

/// The game's menu sounds (numbers of its sound request 0x407080)
pub const MOVE: u32 = 0x3a;
const PRESS: u32 = 0x39;
const OPEN: u32 = 0x37;
const CLOSE: u32 = 0x38;

#[derive(Clone, Copy, PartialEq, Debug)]
enum At { Game, Row, List(usize), Page(usize, usize) }
const PAGES: [&str; 4] = ["picture", "display", "controls", "advanced"];
/// What this run has: the wide picture, smooth motion, and the lines of the monitor (0 = not known).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Has { pub wide: bool, pub smooth: bool, pub lines: u32 }

/// One tick's answer: what the game gets of this tick's new presses, and what is to be heard and done
#[derive(Default, PartialEq, Debug)]
struct Out { pass: u16, sounds: Vec<u32>, live: Vec<(&'static str, usize)>, save: bool }

struct Pages {
    at: At,
    /// "more settings" was opened since the options page came up: what was changed on the game's page before counts as accepted
    opened: bool,
    set: Settings,
    /// the values at work now of the options that change at once
    live: BTreeMap<&'static str, usize>,
    /// both as they were when the page was opened
    before: Option<(Settings, BTreeMap<&'static str, usize>)>,
    has: Has,
}
impl Pages {
    fn new(set: Settings, has: Has) -> Pages {
        let live = OPTS.iter().filter(|o| o.when != When::Start).map(|o| (o.id, set.value(o))).collect();
        Pages { at: At::Game, opened: false, set, live, before: None, has }
    }
    /// The rows of a page: None = the look row
    fn rows(&self, page: usize) -> Vec<Option<&'static Opt>> {
        let own = OPTS.iter().filter(|o| o.page == page && match o.needs { Needs::Nothing => true, Needs::WidePicture => self.has.wide, Needs::SmoothMotion => self.has.smooth }).map(Some);
        (page == 0).then_some(None).into_iter().chain(own).collect()
    }
    /// Can this value be had here? A picture with more lines than the monitor needs is not offered: up to the first size that reaches the monitor's.
    fn can(&self, o: &Opt, v: usize) -> bool {
        if o.id != "resolution" || self.has.lines == 0 { return true; }
        o.values[v].0.parse::<u32>().map_or(true, |n| n - 480 < self.has.lines)
    }
    /// Something that is kept whatever becomes of the open page (Alt+Enter, the window's size).
    fn apart(&mut self, f: impl Fn(&mut Settings, &mut BTreeMap<&'static str, usize>)) {
        f(&mut self.set, &mut self.live); if let Some((s, l)) = &mut self.before { f(s, l); }
    }
    /// The settings as far as they are accepted.
    fn accepted(&self) -> &Settings { self.before.as_ref().map_or(&self.set, |b| &b.0) }
    /// Back to what was there when the page was opened.
    fn undo(&mut self, out: &mut Out) {
        let Some((s, l)) = self.before.take() else { return };
        for (id, v) in &l { if self.live.get(id) != Some(v) { out.live.push((id, *v)); } }
        self.set = s; self.live = l;
    }
    /// Another look: the rows that take effect without a new start do so, as if each had been turned.
    fn follow(&mut self, out: &mut Out) {
        for o in settings::OPTS.iter().filter(|o| o.when != When::Start && o.page != settings::DISPLAY && !self.set.is_fixed(o.id)) {
            let v = self.set.value(o);
            if self.live.insert(o.id, v) != Some(v) { out.live.push((o.id, v)); }
        }
    }
    /// The options page is gone (the game left it by itself, or the player did).
    fn gone(&mut self) -> Out { let mut o = Out::default(); self.undo(&mut o); self.at = At::Game; self.opened = false; o }
    /// One tick on the options page: the presses new in this tick, and whether the game's lit row is its first / last.
    fn tick(&mut self, new: u16, first: bool, last: bool) -> Out {
        let mut o = Out::default();
        let around = |i: usize, n: usize| if new & DOWN != 0 { Some((i + 1) % n) } else if new & UP != 0 { Some((i + n - 1) % n) } else { None };
        match self.at {
            At::Game => if (new & DOWN != 0 && last) || (new & UP != 0 && first) { self.at = At::Row; o.sounds.push(MOVE); } else { o.pass = new; },
            At::Row => {
                if new & (UP | DOWN) != 0 {
                    self.at = At::Game;
                    // the game's row is the first or the last, where the player came from: the way back is ours, the way on is the game's
                    if (new & UP != 0 && last) || (new & DOWN != 0 && first) { o.sounds.push(MOVE); } else { o.pass = new & (UP | DOWN); }
                } else if new & ACCEPT != 0 { self.at = At::List(0); self.opened = true; o.sounds.extend([PRESS, OPEN]); }
                else if new & BACK != 0 { self.at = At::Game; o.pass = if self.opened { ACCEPT } else { BACK }; }
            }
            At::List(i) => {
                if let Some(n) = around(i, PAGES.len()) { self.at = At::List(n); o.sounds.push(MOVE); }
                else if new & ACCEPT != 0 { self.before = Some((self.set.clone(), self.live.clone())); self.at = At::Page(i, 0); o.sounds.extend([PRESS, OPEN]); }
                else if new & BACK != 0 { self.at = At::Row; o.sounds.extend([PRESS, CLOSE]); }
            }
            At::Page(p, r) => {
                let rows = self.rows(p);
                if let Some(n) = around(r, rows.len()) { self.at = At::Page(p, n); o.sounds.push(MOVE); }
                else if new & (LEFT | RIGHT) != 0 {
                    let was = self.set.clone(); let me = &*self; let can: Vec<bool> = rows[r].map_or(vec![], |o| (0..o.values.len()).map(|v| me.can(o, v)).collect());
                    match rows[r] {
                        None => { self.set.turn_look(new & RIGHT != 0); self.follow(&mut o); }
                        Some(opt) => if let Some(v) = self.set.turn_among(opt, new & RIGHT != 0, |v| can[v]) { if opt.when != When::Start { self.live.insert(opt.id, v); o.live.push((opt.id, v)); } }
                    }
                    if self.set != was { o.sounds.push(MOVE); }
                }
                else if new & ACCEPT != 0 { o.save = self.before.take().is_some_and(|b| b.0 != self.set); self.at = At::List(p); o.sounds.extend([PRESS, CLOSE]); }
                else if new & BACK != 0 { self.undo(&mut o); self.at = At::List(p); o.sounds.extend([PRESS, CLOSE]); }
            }
        }
        o
    }
}

/// One line of a page in the game's text form: a block per place, height, colour and text.
fn line(out: &mut Vec<u8>, x: (u8, i16), y: i16, colour: u8, text: &[u8]) {
    out.extend([1, 0, 3]);
    out.extend([x.0, 0, 5]); out.extend(x.1.to_be_bytes());
    out.extend([4, 0, 5]); out.extend(y.to_be_bytes());
    out.extend([5, 0, text.len() as u8 + 4, colour]); out.extend(text);
}
const LABEL: (u8, i16) = (9, 10);    // ends at 10
const VALUE: (u8, i16) = (7, 20);    // starts at 20
const CENTRE: (u8, i16) = (8, 0);
const PLAIN: u8 = 3;
const LIT: u8 = 1;
const LIT_VALUE: u8 = 2;
const WHITE: u8 = 0;
/// begins a text of the options page's slide group; ends a text
const BEGIN: [u8; 4] = [0x0e, 0, 4, 2];
const END: [u8; 11] = [1, 0, 3, 0x11, 0, 5, 0, 1, 0x18, 0, 0];

impl Pages {
    /// The text that stands in for the options page's own.
    fn text(&self, lang: usize) -> Vec<u8> {
        let mut t = BEGIN.to_vec(); let w = |id: &str| settings::word(id, lang);
        let y = |i: usize| -45 + 15 * i as i16;
        match self.at {
            At::Game | At::Row => unreachable!("the game's own page"),
            At::List(l) => { line(&mut t, CENTRE, -75, WHITE, &w("more")); for (i, p) in PAGES.iter().enumerate() { line(&mut t, CENTRE, y(i), if i == l { LIT } else { PLAIN }, &w(p)); } }
            At::Page(p, l) => {
                line(&mut t, CENTRE, -75, WHITE, &w(PAGES[p]));
                let mut note = Vec::new();
                for (i, o) in self.rows(p).iter().enumerate() {
                    let (id, value) = match o { None => (LOOK, ["original", "modern", "own"][self.set.look()]), Some(o) => (o.id, o.values[self.set.value(o)].0) };
                    let (c, v) = if i == l { (LIT, LIT_VALUE) } else { (PLAIN, PLAIN) };
                    line(&mut t, LABEL, y(i), c, &w(id)); line(&mut t, VALUE, y(i), v, &w(value));
                    if i == l { note = match o { None => vec!["restart"], Some(o) => o.note.into_iter().chain(match o.when { When::Now => None, When::Level => Some("level"), When::Start => Some("restart") }).collect() }; }
                }
                if !note.is_empty() { line(&mut t, CENTRE, 52, WHITE, &note.iter().map(|n| w(n)).collect::<Vec<_>>().join(&b", "[..])); }
            }
        }
        t.extend(END); t
    }
}

/// The blocks of a text: (type, content), without its end; None = not a whole text.
fn blocks(b: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let (mut p, mut v) = (0, Vec::new());
    loop {
        let h = b.get(p..p + 3)?; let n = (h[1] as usize) << 8 | h[2] as usize;
        if h[0] == 0x18 { return Some(v); }
        if n < 3 { return None; }
        v.push((h[0], b.get(p + 3..p + n)?)); p += n;
    }
}
/// The options page's labels (texts 40 to 42: with two, one or no vibration row), with our row under the last one: its first and last row's
/// number and the text; `lit`: our row is lit, the game's own unlit. None: not this page.
fn options(b: &[u8], lit: bool, more: &[u8]) -> Option<(u8, u8, Vec<u8>)> {
    let bl = blocks(b)?;
    let (mut t, mut y, mut colour, mut rows) = (Vec::new(), 0, PLAIN, Vec::new());
    if !bl.iter().any(|(k, c)| *k == 0x0e && c == &[2]) || !bl.iter().any(|(k, c)| *k == 0x0c && c == &[0, 0x0e]) { return None; }
    for (k, c) in &bl {
        if *k == 0x11 { break; }
        match k { 4 => y = i16::from_be_bytes([*c.first()?, *c.get(1)?]), 5 => colour = *c.first()?, _ => {} }
        if *k == 0x0a { rows.push((*c.first()?, colour)); }
        // a row that may be lit names its number first: as plain text it never is
        let plain; let (k, c): (u8, &[u8]) = if *k == 0x0a && lit { plain = [&[colour][..], &c[1..]].concat(); (5, &plain) } else { (*k, c) };
        t.push(k); t.extend((c.len() as u16 + 3).to_be_bytes()); t.extend(c);
    }
    if (rows.first()?.0, rows.last()?.0) != (0x15, 0x1a) { return None; }
    // the engine keeps a row's number until another comes: without its own (none, as at a text's start) our row would light up with the game's last one
    t.extend([0x0a, 0, 4, 0xff]);
    line(&mut t, LABEL, y + 15, if lit { LIT } else { PLAIN }, more); t.extend(END);
    Some((0x15, 0x1a, t))
}

struct State {
    pages: Pages,
    file: Option<PathBuf>,
    /// the options page was drawn since the last pad decode: (first, last row's number)
    seen: Option<(u8, u8)>,
    /// the same for this step, when the page stands in its place
    page: Option<(u8, u8)>,
    /// per player: the buttons kept from the game until they are let go, and the buttons down in the last step
    kept: [u16; 2],
    down: [u16; 2],
    /// changes that wait for the host: values that change at once, for the next level; sounds
    live: Vec<(&'static str, usize)>,
    level: BTreeMap<&'static str, usize>,
    sounds: Vec<u32>,
}
thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static UNDO: RefCell<Vec<(u32, Vec<u8>)>> = const { RefCell::new(Vec::new()) };
    static OURS: Cell<bool> = const { Cell::new(false) };
}
static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn on() -> bool { ON.load(std::sync::atomic::Ordering::Relaxed) }
/// Real play: the row is there. `file` None: nothing is kept (tests).
pub fn configure(set: Settings, file: Option<PathBuf>, has: Has) {
    STATE.with(|s| *s.borrow_mut() = Some(State { pages: Pages::new(set, has), file, seen: None, page: None, kept: [0; 2], down: [0; 2], live: vec![], level: BTreeMap::new(), sounds: vec![] }));
    ON.store(true, std::sync::atomic::Ordering::Relaxed);
}
fn with<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> { if !on() { return None; } STATE.with(|s| s.borrow_mut().as_mut().map(f)) }

const TABLE: u32 = 0x4d5b88;      // pointer to the level's texts: a u16 offset each, then the texts
const ROW: u32 = 0x4d24ae;        // the options page's lit row
const LANGUAGE: u32 = 0x639b48;
const SLIDE: u32 = 0x4d59a0 + 2 * 16;   // how far the options page is from its place

/// Entry of the text engine 0x466d50(.., stream, .., slot), before the button icons read the stream.
pub fn text_entry(mem: &mut Mem, stream: u32, slot: u32) {
    if !on() { return; }
    text_exit(mem);
    let table = mem.u32(TABLE);
    if table == 0 || stream < table || slot as u16 as i16 > 0 { return; }
    let Some(id) = (40..=56u32).find(|i| table + mem.u16(table + 2 * i) as u32 == stream) else { return };
    let lang = mem.u8(LANGUAGE) as usize;
    let new = with(|s| {
        // a page's texts are far below 1 KB; what follows them in the table is read along and not used
        let b = mem.read_bytes(stream, 1024)?;
        let page = |s: &State| matches!(s.pages.at, At::List(_) | At::Page(..));
        if id <= 42 {
            let (first, last, t) = options(&b, s.pages.at == At::Row, &settings::word("more", lang))?;
            s.seen = Some((first, last));
            return Some(if page(s) { s.pages.text(lang) } else { t });
        }
        // the values' texts (the game lays them out before the labels), one for the unlit and one for the lit row: the block 0x0b is their colour
        if page(s) { return Some([&BEGIN[..], &END].concat()); }
        if s.pages.at != At::Row { return None; }
        let i = (0..64).find(|&i| b[i..i + 3] == [0x0b, 0, 4])?; Some([&b[..i + 3], &[PLAIN]].concat())
    }).flatten();
    let Some(new) = new else { return };
    let old = mem.read_bytes(stream, new.len()).filter(|_| new.len() <= 1024);
    let Some(old) = old else { return };
    UNDO.with(|u| u.borrow_mut().push((stream, old))); mem.write_bytes(stream, &new);
}
/// Exit of the text engine, after the button icons have put their bytes back.
pub fn text_exit(mem: &mut Mem) { if on() { UNDO.with(|u| for (a, b) in u.borrow_mut().drain(..).rev() { mem.write_bytes(a, &b); }); } }

/// Entry of the pad decoder 0x461100(record, port, ..), once per player and step, player 1 first.
pub fn decode_entry(mem: &mut Mem, args: &[u32]) {
    let (Some(&rec), Some(port)) = (args.first(), args.get(1).map(|p| (*p & 0xffff) as usize)) else { return };
    if port > 1 || rec == 0 { return; }
    let word = |r: u32| -> u16 { if matches!(mem.u8(r + 1) & 0x7f, 0x41 | 0x73) { !((mem.u8(r + 2) as u16) << 8 | mem.u8(r + 3) as u16) } else { 0 } };
    let (now, row, slide) = (word(rec), mem.u8(ROW), mem.i16(SLIDE));
    let get = with(|s| {
        s.kept[port] &= now; let new = now & !s.down[port] & !s.kept[port]; s.down[port] = now;
        if port == 0 { s.page = s.seen.take().filter(|_| slide == 0); }
        let o = match s.page { Some((f, l)) => s.pages.tick(new, row == f, row == l), None => Out { pass: new, ..s.pages.gone() } };
        // while a row or page of ours is lit the game gets nothing but what is passed on; a button of ours stays kept until it is let go
        let (pass, ours) = (o.pass, s.pages.at != At::Game); s.run(o); OURS.set(ours);
        s.kept[port] |= new & !pass | if ours { now } else { 0 };
        (now & !s.kept[port] | pass, ours || s.kept[port] & 0xf000 != 0)
    });
    let Some((game, still)) = get else { return };
    if game != now { mem.set_u8(rec + 2, !((game >> 8) as u8)); mem.set_u8(rec + 3, !(game as u8)); }
    if still && mem.u8(rec + 1) & 0x7f == 0x73 { mem.write_bytes(rec + 4, &[0x7f, 0x7f, 0x80, 0x80]); }
}
impl State {
    fn run(&mut self, o: Out) {
        self.sounds.extend(o.sounds);
        for (id, v) in o.live { if settings::opt(id).is_some_and(|x| x.when == When::Level) { self.level.insert(id, v); } else { self.live.push((id, v)); } }
        if o.save { self.save(); }
    }
    fn save(&self) {
        if let Some(f) = &self.file { match settings::save(f, &self.pages.accepted().text()) { Ok(()) => eprintln!("settings: written to {}", f.display()), Err(e) => eprintln!("settings: not written to {}: {e}", f.display()) } }
    }
}
/// Alt+Enter: the window is fullscreen now, or not any more. Kept at once, also while a page is open.
pub fn fullscreen_is(on: bool) {
    with(|s| { let o = settings::opt("fullscreen").unwrap(); if s.pages.set.is_fixed(o.id) { return; }
        s.pages.apart(|s, l| { s.put(o, on as usize); l.insert(o.id, on as usize); }); s.save(); });
}
/// The window has another size (without fullscreen) or is maximized or not any more: kept for the next start.
pub fn size_is(size: (u32, u32, bool)) { with(|s| if s.pages.set.size != Some(size) { s.pages.apart(|s, _| s.size = Some(size)); s.save(); }); }
/// Is one of our rows or pages lit? (Key messages of the window are then not the game's.)
pub fn ours() -> bool { OURS.get() }
/// What the host has to do now: values that changed (option, value number).
pub fn take_live() -> Vec<(&'static str, usize)> { with(|s| std::mem::take(&mut s.live)).unwrap_or_default() }
/// The same when a level is loaded.
pub fn take_level() -> Vec<(&'static str, usize)> { with(|s| std::mem::take(&mut s.level).into_iter().collect()).unwrap_or_default() }
pub fn take_sounds() -> Vec<u32> { with(|s| std::mem::take(&mut s.sounds)).unwrap_or_default() }

#[cfg(test)]
mod tests {
    use super::*;
    const ALL: Has = Has { wide: true, smooth: true, lines: 1440 };
    fn pages() -> Pages { Pages::new(Settings::read(None, |_| None), ALL) }
    #[test]
    fn way_through_the_rows() {
        let mut p = pages();
        assert_eq!(p.tick(DOWN, true, false).pass, DOWN); assert_eq!(p.at, At::Game);
        // down on the last row: ours; up again: back, nothing for the game
        assert_eq!(p.tick(DOWN, false, true), Out { sounds: vec![MOVE], ..Default::default() }); assert_eq!(p.at, At::Row);
        assert_eq!(p.tick(UP, false, true).pass, 0); assert_eq!(p.at, At::Game);
        // down, down: the game goes round to its first row itself
        p.tick(DOWN, false, true); assert_eq!(p.tick(DOWN, false, true), Out { pass: DOWN, ..Default::default() }); assert_eq!(p.at, At::Game);
        // the other way round
        p.tick(UP, true, false); assert_eq!(p.at, At::Row); assert_eq!(p.tick(UP, true, false).pass, UP);
        p.tick(UP, true, false); assert_eq!(p.tick(DOWN, true, false).pass, 0); assert_eq!(p.at, At::Game);
        // back on our row is the game's back; after our pages were open it keeps what was changed before
        p.tick(DOWN, false, true); assert_eq!(p.tick(BACK, false, true).pass, BACK);
        p.tick(DOWN, false, true); assert_eq!(p.tick(ACCEPT, false, true).pass, 0); assert_eq!(p.at, At::List(0));
        assert_eq!(p.tick(BACK, false, true).pass, 0); assert_eq!(p.at, At::Row); assert_eq!(p.tick(BACK, false, true).pass, ACCEPT);
    }
    #[test]
    fn accept_keeps_and_back_undoes() {
        let mut p = pages(); let v = |p: &Pages, id| p.set.value(settings::opt(id).unwrap());
        for b in [ACCEPT, DOWN, DOWN, ACCEPT] { p.at = if p.at == At::Game { At::Row } else { p.at }; p.tick(b, false, true); }
        assert_eq!(p.at, At::Page(2, 0));
        assert_eq!(p.tick(RIGHT, false, true).live, [("rstick", 0)]); p.tick(DOWN, false, true); p.tick(DOWN, false, true); p.tick(LEFT, false, true); assert_eq!((v(&p, "rstick"), v(&p, "buttons")), (0, 0));
        let o = p.tick(BACK, false, true); assert!(!o.save); assert_eq!(o.live, [("buttons", 1), ("rstick", 1)]); assert_eq!((v(&p, "rstick"), p.at), (1, At::List(2)));
        p.tick(ACCEPT, false, true); p.tick(RIGHT, false, true); let o = p.tick(ACCEPT, false, true); assert!(o.save && o.live.is_empty()); assert_eq!(v(&p, "rstick"), 0);
        p.tick(ACCEPT, false, true); assert!(!p.tick(ACCEPT, false, true).save, "nothing changed, nothing written");
        // the game closes its page under ours: as back
        p.tick(ACCEPT, false, true); p.tick(RIGHT, false, true); assert_eq!(p.gone().live, [("rstick", 0)]); assert_eq!(p.at, At::Game);
    }
    #[test]
    fn another_look_takes_its_rows_along() {
        let mut p = pages(); assert_eq!(p.set.look(), 1);
        for b in [ACCEPT, ACCEPT] { p.at = if p.at == At::Game { At::Row } else { p.at }; p.tick(b, false, true); }
        // the page with the look row, wherever it stands
        let (pg, row) = (0..PAGES.len()).find_map(|g| p.rows(g).iter().position(|r| r.is_none()).map(|r| (g, r))).unwrap(); p.at = At::Page(pg, row);
        let at_once: Vec<_> = settings::OPTS.iter().filter(|o| o.when != When::Start && o.page != settings::DISPLAY && o.looks.0 != o.looks.1).map(|o| o.id).collect();
        let o = p.tick(LEFT, false, true); assert_eq!(p.set.look(), 0); assert!(at_once.contains(&"jump") && at_once.contains(&"vibration"));
        assert_eq!(o.live, at_once.iter().map(|id| (*id, settings::opt(id).unwrap().looks.0)).collect::<Vec<_>>());
        assert!(p.tick(LEFT, false, true).live.iter().all(|(id, v)| settings::opt(id).unwrap().looks.1 == *v), "and back");
        // left without accepting: everything as before
        p.tick(LEFT, false, true); let o = p.tick(BACK, false, true); assert_eq!((p.set.look(), o.live.len()), (1, at_once.len()));
    }
    #[test]
    fn rows_that_would_do_nothing_are_not_there() {
        let mut p = pages(); let n = p.rows(3).len(); p.has.wide = false; assert_eq!(p.rows(3).len(), n - 2); assert_eq!(p.rows(1).len(), 3); p.has.smooth = false; assert_eq!(p.rows(1).len(), 2);
        assert!((0..4).all(|i| (1..=6).contains(&p.rows(i).len())), "y -45 .. 30: the note stands at 52");
    }
    #[test]
    fn display_page() {
        let mut p = pages(); let v = |p: &Pages, id| p.set.value(settings::opt(id).unwrap()); let words = |p: &Pages| p.set.value(settings::opt("resolution").unwrap());
        p.at = At::List(1); p.tick(ACCEPT, false, true); p.tick(DOWN, false, true);
        // 1440 lines: 1440 is the last size offered; 1080 lines: 1440 too (the first that reaches it); 2160: 2400
        let seen: Vec<usize> = (0..5).map(|_| { p.tick(RIGHT, false, true); words(&p) }).collect(); assert_eq!(seen, [1, 2, 3, 0, 1]);
        let r = settings::opt("resolution").unwrap(); for (l, n) in [(0, 6), (720, 3), (1080, 4), (1200, 4), (1440, 4), (1600, 5), (2160, 6)] { p.has.lines = l; assert_eq!((0..6).filter(|&v| p.can(r, v)).count(), n, "{l}"); }
        // Alt+Enter while the page is open: stays when the page is left with back, the row that was turned does not; nothing of it is a look
        p.apart(|s, l| { let o = settings::opt("fullscreen").unwrap(); s.put(o, 1); l.insert(o.id, 1); }); assert!(!p.accepted().text().contains("resolution") && p.accepted().text().contains("fullscreen = yes"));
        assert_eq!(p.tick(BACK, false, true).live, [("resolution", 0)]); assert_eq!((v(&p, "fullscreen"), v(&p, "resolution"), p.set.look()), (1, 0, 1));
    }
    /// the game's labels as they stand in the level files, made here in the same form
    fn labels(rows: &[(u8, u8)]) -> Vec<u8> {
        let mut t = vec![0, 0, 3, 0x0e, 0, 4, 2, 0x0b, 0, 4, 1, 0x0c, 0, 5, 0, 0x0e];
        for (i, (n, c)) in rows.iter().enumerate() { line(&mut t, LABEL, -45 + 15 * i as i16, *c, b""); t.extend([0x0a, 0, 7, *n, b'a', b'b', b'c']); }
        t.extend(END); t
    }
    #[test]
    fn our_row_stands_under_the_last_one() {
        let four = labels(&[(0x15, 3), (0x16, 3), (0x17, 3), (0x1a, 3)]); let six = labels(&[(0x15, 3), (0x16, 3), (0x17, 3), (0x18, 3), (0x19, 5), (0x1a, 3)]);
        for (l, y) in [(&four, 15i16), (&six, 45)] {
            let (f, e, t) = options(l, false, b"more").unwrap(); assert_eq!((f, e), (0x15, 0x1a));
            assert_eq!(t[..l.len() - END.len()], l[..l.len() - END.len()], "the game's own rows as they were");
            let b = blocks(&t).unwrap(); assert!(b.ends_with(&[(4, &y.to_be_bytes()[..]), (5, b"\x03more"), (1, b""), (0x11, &[0, 1])]));
            let (_, _, t) = options(l, true, b"more").unwrap(); let b = blocks(&t).unwrap();
            assert!(b.iter().all(|x| x.0 != 0x0a || x.1 == [0xff]) && b.contains(&(5, b"\x03abc")) && b.contains(&(5, b"\x01more")));
        }
        assert!(options(&six, true, b"more").unwrap().2.windows(7).any(|w| w == b"\x05\x00\x07\x05abc"), "a grey row stays grey");
        assert!(options(&labels(&[(1, 3), (2, 3)]), false, b"x").is_none() && options(&[], false, b"x").is_none() && options(&four[..20], false, b"x").is_none());
    }
    /// how many lines of a text the engine 0x466d50 shows lit: the ones written in the lit colour, and the ones whose row number, kept from block 0x0a to block 0x0a, is the game's lit row
    fn lit_rows(t: &[u8], row: u8) -> usize {
        let (mut n, mut number, mut colour) = (0, 0xffu8, PLAIN); let mut shown = |c: &[u8], number: u8, colour: u8| if !c.is_empty() && (number == row || colour == LIT) { n += 1; };
        for (k, c) in blocks(t).unwrap() { match k { 0x11 => break, 5 => { colour = c[0]; shown(&c[1..], number, colour); } 0x0a => { number = c[0]; shown(&c[1..], number, colour); } _ => {} } }
        n
    }
    #[test]
    fn exactly_one_row_is_lit() {
        let four = [0x15u8, 0x16, 0x17, 0x1a]; let six = [0x15u8, 0x16, 0x17, 0x18, 0x19, 0x1a];
        for rows in [&four[..], &six[..]] {
            let l = labels(&rows.iter().map(|n| (*n, 3)).collect::<Vec<_>>());
            for row in rows { for ours in [false, true] { assert_eq!(lit_rows(&options(&l, ours, b"more").unwrap().2, *row), 1, "row {row:#x}, ours {ours}"); } }
        }
        let mut p = pages(); for l in 0..PAGES.len() { p.at = At::List(l); assert_eq!(lit_rows(&p.text(0), 0x1a), 1); for r in 0..p.rows(l).len() { p.at = At::Page(l, r); assert_eq!(lit_rows(&p.text(0), 0x1a), 1, "page {l} row {r}"); } }
    }
    #[test]
    fn a_press_of_ours_never_reaches_the_game() {
        sim::init_runtime();
        let mut m = Mem::default(); for a in [0x4d2000u32, 0x4d5000, 0x639000, 0x700000] { m.push_region(a, a2m_gen_runtime::pages::Pages::zeroed(0x1000)); }
        configure(Settings::read(None, |_| None), None, ALL);
        const R: u32 = 0x700000; m.set_u8(ROW, 0x1a);
        // one step: the page was drawn, then the decoder reads this word
        let step = |m: &mut Mem, page: bool, w: u16| { if page { with(|s| s.seen = Some((0x15, 0x1a))); } m.write_bytes(R, &[0, 0x73, !(w >> 8) as u8, !w as u8, 1, 1, 0, 0xff]); decode_entry(m, &[R, 0, 6]); (!((m.u8(R + 2) as u16) << 8 | m.u8(R + 3) as u16), m.u8(R + 6)) };
        assert_eq!(step(&mut m, false, DOWN), (DOWN, 0)); assert_eq!(step(&mut m, true, DOWN), (DOWN, 0), "held from before: no press"); step(&mut m, true, 0);
        assert_eq!(step(&mut m, true, DOWN), (0, 0x80)); assert!(ours()); for _ in 0..3 { assert_eq!(step(&mut m, true, DOWN).0, 0); }
        step(&mut m, true, 0); assert_eq!(step(&mut m, true, ACCEPT).0, 0); assert_eq!(step(&mut m, true, ACCEPT).0, 0); step(&mut m, true, 0);
        // the page goes while a button is held: it stays kept until it is let go
        assert_eq!(step(&mut m, true, DOWN).0, 0); assert_eq!(step(&mut m, false, DOWN).0, 0); assert!(!ours()); assert_eq!(step(&mut m, false, DOWN | ACCEPT).0, ACCEPT);
        assert_eq!(step(&mut m, false, 0).0, 0); assert_eq!(step(&mut m, false, DOWN).0, DOWN);
        // back on our row after our pages were open: the game gets accept for one step, then nothing while back is still held
        step(&mut m, true, 0); step(&mut m, true, DOWN); step(&mut m, true, 0); step(&mut m, true, ACCEPT); step(&mut m, true, 0); step(&mut m, true, BACK); step(&mut m, true, 0);
        assert_eq!(step(&mut m, true, BACK).0, ACCEPT); assert_eq!(step(&mut m, true, BACK).0, 0);
        assert_eq!(take_sounds()[..4], [MOVE, PRESS, OPEN, MOVE]);
        // the second player's pad moves in our pages the same way, and its presses are kept from the game too
        let two = |m: &mut Mem, w: u16| { with(|s| s.seen = Some((0x15, 0x1a))); let mut o = [0; 2]; for p in 0..2u32 { let w = if p == 1 { w } else { 0 }; m.write_bytes(R, &[0, 0x41, !(w >> 8) as u8, !w as u8]); decode_entry(m, &[R, p, 6]); o[p as usize] = !((m.u8(R + 2) as u16) << 8 | m.u8(R + 3) as u16); } o };
        two(&mut m, 0); take_sounds(); assert_eq!((two(&mut m, DOWN), ours()), ([0, 0], true)); two(&mut m, 0); assert_eq!(two(&mut m, ACCEPT), [0, 0]); assert_eq!(take_sounds(), [MOVE, PRESS, OPEN]);
        assert_eq!(with(|s| s.pages.at), Some(At::List(0)));
        ON.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}
