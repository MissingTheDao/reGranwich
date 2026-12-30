//! A played session written down while it is played, so that it can be played again exactly.
//!
//! What reaches the game from outside goes through here in the order it happens: every time it sees, the window's events, the controllers' readings,
//! the date of a save. With the saves and settings of the start that is all; the game itself does the same again. In play nothing is changed: the values
//! are passed on as they came. Off unless the play folder has a folder `recordings` (the playtest folder has; an installed game has not).
//!
//! The file grows as it is played: twice a second what is new goes to a thread of its own, which writes it at once and has the disk keep it every five
//! seconds. A crash of the game costs at most half a second, one of the PC a little more. A file without an end mark is complete up to there.
//!
//! `REGRANWICH_REPLAY=<file>` plays it again (hidden, silent; tools/game/playrec): no time passes but the recorded one. Every ten seconds of play the file has
//! a sum of the game's own memory; the replay forms the same sums and says where the first one differs.

use crate::dinput::pad;
use crate::liveinput::Ev;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::mpsc::Sender;
use std::sync::Mutex;

pub const MAGIC: &[u8; 8] = b"RGPLAY1\n";
/// steps between two sums of the game's memory; at each of them one piece of it is looked at, so that no step takes noticeably longer
pub const CHECK: u32 = 300;
/// steps between two parcels to the writing thread
const PARCEL: u32 = 15;
/// the save block (*0x639b30): players, level, everything the game keeps
pub const SAVE_BYTES: usize = 0x2b0;

// record tags; 0x80 and up: a time, 0 to 127 us after the last one
const TIME: u8 = 1; const EVENT: u8 = 2; const PAD: u8 = 3; const VALUE: u8 = 4; const DATE: u8 = 5; const STEP: u8 = 6; const LEVEL: u8 = 7;
const SAVE: u8 = 8; const SUM: u8 = 9; const END: u8 = 10; const WAIT: u8 = 11;

/// What a controller gave at one look: its state (None: not connected), the buttons pressed since the last look, its set of button pictures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look { pub axes: [i16; 6], pub buttons: u32, pub there: bool, pub pressed: u32, pub set: u8 }

fn put(out: &mut Vec<u8>, mut v: u64) { while v >= 0x80 { out.push(v as u8 | 0x80); v >>= 7; } out.push(v as u8); }

/// The sum: eight bytes at a time, order kept.
pub fn sum(parts: &[&[u8]]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for p in parts {
        let mut c = p.chunks_exact(8);
        for w in &mut c { h = (h ^ u64::from_le_bytes(w.try_into().unwrap())).wrapping_mul(0x9e37_79b9_7f4a_7c15); h ^= h >> 29; }
        for b in c.remainder() { h = (h ^ *b as u64).wrapping_mul(0x100_0000_01b3); }
    }
    h
}

/// What of the game's state is watched at a step.
#[derive(Clone, Default)]
pub struct Watched { pub level: u32, pub save: Vec<u8>, pub sum: Option<u64> }
/// The pieces' sums of one round of `CHECK` steps in one; Some at the last piece.
fn whole(so_far: &mut u64, n: u32, piece: u64) -> Option<u64> { *so_far = (*so_far ^ piece).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(23); (n % CHECK == 0).then(|| std::mem::take(so_far)) }

#[derive(Default)]
struct Common { last: u64, wait: Option<u64>, looks: [Look; 2], level: Option<u32>, save: Vec<u8> }
impl Common {
    /// Is this look at the clock a further one of the same wait? The wait is over once the time due was seen.
    fn waiting(&self, due: u64) -> bool { self.wait.is_some_and(|w| w < due) }
}

pub struct Recorder { c: Common, out: Vec<u8>, held: Option<u64>, to: Option<Sender<Vec<u8>>>, writer: Option<std::thread::JoinHandle<()>>, steps: u32, cost: Cost, rounds: Rounds, sum: u64 }

/// The rounds of the game's message loop, from one look at the messages to the next, as long as nothing but times and tick counts comes: the one before and
/// the one now running. The title picture and the first menu go round some 600,000 times a second until their time is over. Of rounds that are alike, tick counts
/// among them, only the first (it may still answer a key pressed before) and the last are kept: the others changed nothing, and in a replay the loop goes round twice instead of a million times. A round without a tick count is kept,
/// whatever it is: a loader looks at the messages between two pieces of work.
#[derive(Default)]
struct Rounds { open: bool, run: u32, last: Vec<(u8, u64)>, now: Vec<(u8, u64)>, sent: u64 }
impl Rounds {
    fn alike(&self) -> bool { self.now.iter().any(|r| r.0 == VALUE) && self.last.iter().map(|r| r.0).eq(self.now.iter().map(|r| r.0)) }
}

/// What the recording costs the game's thread, in ns: the step now running, the looks while it waits for its next step anyway, all before the first, all of them, the dearest, how many.
#[derive(Default)]
struct Cost { idle: bool, now: u64, waiting: u64, before: u64, all: u64, most: u64, n: u64 }
impl Cost { fn waited(&mut self, ns: u64) { self.idle = true; self.waiting += ns; } fn step(&mut self) { if self.n == 0 && self.before == 0 { self.before = std::mem::take(&mut self.now).max(1); return; } self.all += self.now; self.most = self.most.max(self.now); self.n += 1; self.now = 0; } }

impl Recorder {
    fn new(to: Option<Sender<Vec<u8>>>, writer: Option<std::thread::JoinHandle<()>>) -> Recorder { Recorder { c: Common::default(), out: Vec::new(), held: None, to, writer, steps: 0, cost: Cost::default(), rounds: Rounds::default(), sum: 0 } }
    /// The last look of a wait: only that one ended it, those between are not kept.
    fn settle(&mut self) { self.close(); if let Some(v) = self.held.take() { self.out.push(WAIT); put(&mut self.out, v - self.c.last); self.c.last = v; } }
    fn tag(&mut self, t: u8) { self.settle(); self.c.wait = None; self.out.push(t); }
    fn time(&mut self, v: u64) {
        if self.rounds.open { self.c.wait = None; self.rounds.now.push((TIME, v)); return; }
        self.settle(); self.c.wait = None; self.write(TIME, v);
    }
    fn value(&mut self, v: u32) {
        if self.rounds.open { self.c.wait = None; self.rounds.now.push((VALUE, v as u64)); return; }
        self.tag(VALUE); put(&mut self.out, v as u64);
    }
    /// The time at which the game looks at its messages: a new round.
    fn round(&mut self, v: u64) {
        if self.held.is_some() { self.settle(); }
        self.c.wait = None;
        self.rounds.run = if self.rounds.open && self.rounds.alike() { self.rounds.run + 1 } else { 0 }; let last = std::mem::take(&mut self.rounds.last); if self.rounds.run < 2 { self.put_all(&last); }
        self.rounds.last = std::mem::replace(&mut self.rounds.now, vec![(TIME, v)]); self.rounds.open = true;
        // without steps too (the first menu) what is new is sent twice a second
        if v.saturating_sub(self.rounds.sent) > 500_000 { self.rounds.sent = v; self.send(); }
    }
    /// Something else than a time came: the rounds are over.
    fn close(&mut self) {
        if !self.rounds.open { return; }
        self.rounds.open = false; let (a, b) = (std::mem::take(&mut self.rounds.last), std::mem::take(&mut self.rounds.now)); self.put_all(&a); self.put_all(&b);
    }
    fn put_all(&mut self, v: &[(u8, u64)]) { for &(t, v) in v { self.write(t, v); } }
    fn write(&mut self, t: u8, v: u64) {
        if t == VALUE { self.out.push(VALUE); put(&mut self.out, v); return; }
        let d = v.saturating_sub(self.c.last); self.c.last = v;
        if d < 0x80 { self.out.push(0x80 | d as u8); } else { self.out.push(TIME); put(&mut self.out, d); }
    }
    fn wait(&mut self, v: u64, due: u64) {
        self.close(); if self.c.waiting(due) { self.held = Some(v); } else { self.time(v); }
        self.c.wait = Some(v);
    }
    fn event(&mut self, e: &Ev) {
        self.tag(EVENT); let o = &mut self.out;
        match *e {
            Ev::Motion { x, y } => { o.push(0); o.extend(x.to_le_bytes()); o.extend(y.to_le_bytes()); }
            Ev::Button { button, down, x, y } => { o.extend([1, button, down as u8]); o.extend(x.to_le_bytes()); o.extend(y.to_le_bytes()); }
            Ev::Key { scancode, down, repeat } => { o.extend([2, down as u8 | (repeat as u8) << 1]); put(o, scancode as u64); }
            Ev::Focus(on) => o.extend([3, on as u8]),
            Ev::Close => o.push(4),
            Ev::Resize { w, h } => { o.push(5); put(o, w as u64); put(o, h as u64); }
            Ev::Surface { w, h } => { o.push(6); put(o, w as u64); put(o, h as u64); }
            Ev::AltEnter => o.push(7),
        }
    }
    fn look(&mut self, k: usize, l: Look) {
        if l.pressed == 0 && l == self.c.looks[k] { return; }
        self.tag(PAD); let o = &mut self.out; o.push(k as u8 | (l.there as u8) << 1);
        for a in l.axes { o.extend(a.to_le_bytes()); }
        put(o, l.buttons as u64); put(o, l.pressed as u64); o.push(l.set);
        self.c.looks[k] = Look { pressed: 0, ..l };
    }
    fn step(&mut self, n: u32, w: Watched) {
        self.tag(STEP); self.steps = n;
        if self.c.level != Some(w.level) { self.tag(LEVEL); put(&mut self.out, w.level as u64); self.c.level = Some(w.level); }
        if w.save != self.c.save {
            let d = differences(&self.c.save, &w.save); self.tag(SAVE); put(&mut self.out, d.len() as u64);
            for (i, b) in d { self.out.extend((i as u16).to_le_bytes()); self.out.push(b); }
            self.c.save = w.save;
        }
        if let Some(s) = w.sum { self.tag(SUM); put(&mut self.out, n as u64); self.out.extend(s.to_le_bytes()); }
        if n % PARCEL == 0 { self.send(); }
    }
    fn send(&mut self) {
        if self.out.is_empty() { return; }
        let v = std::mem::take(&mut self.out);
        if self.to.as_ref().is_some_and(|t| t.send(v).is_err()) { self.to = None; eprintln!("RECORDING STOPPED: it could not be written"); }
    }
}

fn differences(a: &[u8], b: &[u8]) -> Vec<(usize, u8)> { b.iter().enumerate().filter(|(i, x)| a.get(*i) != Some(x)).map(|(i, x)| (i, *x)).collect() }

/// A recording as read: what was there at the start, and the records behind it.
pub struct Tape { pub head: Vec<(String, String)>, pub files: Vec<(String, Vec<u8>)>, data: Vec<u8>, start: usize }

impl Tape {
    pub fn parse(b: Vec<u8>) -> Result<Tape, String> {
        let mut r = Reader { b: &b, at: 0 }; let bad = || "the recording's beginning is damaged".to_string();
        if r.take(8) != Some(MAGIC) { return Err("not a recording of reGranwich".into()); }
        let n = r.num().ok_or_else(bad)? as usize; let t = String::from_utf8_lossy(r.take(n).ok_or_else(bad)?).into_owned();
        let head = t.lines().filter_map(|l| l.split_once('\t')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let mut files = vec![];
        for _ in 0..r.num().ok_or_else(bad)? {
            let n = r.num().ok_or_else(bad)? as usize; let name = String::from_utf8_lossy(r.take(n).ok_or_else(bad)?).into_owned();
            // a name leads only downwards from the folder it is put into
            if Path::new(&name).components().any(|c| !matches!(c, std::path::Component::Normal(_))) { return Err(format!("the recording holds a file outside its folder: {name}")); }
            let n = r.num().ok_or_else(bad)? as usize; files.push((name, r.take(n).ok_or_else(bad)?.to_vec()));
        }
        let start = r.at; Ok(Tape { head, files, data: b, start })
    }
    pub fn get(&self, k: &str) -> Option<&str> { self.head.iter().find(|h| h.0 == k).map(|h| h.1.as_str()) }
}

struct Reader<'a> { b: &'a [u8], at: usize }
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> { let s = self.b.get(self.at..self.at.checked_add(n)?)?; self.at += n; Some(s) }
    fn byte(&mut self) -> Option<u8> { self.take(1).map(|b| b[0]) }
    fn num(&mut self) -> Option<u64> { let mut v = 0u64; for k in 0..10 { let b = self.byte()?; v |= ((b & 0x7f) as u64) << (7 * k); if b < 0x80 { return Some(v); } } None }
    fn f(&mut self) -> Option<f32> { Some(f32::from_le_bytes(self.take(4)?.try_into().unwrap())) }
}

/// One record of the stream.
#[derive(Clone, Debug, PartialEq)]
pub enum Rec { Time(u64), Wait(u64), Event(Ev), Look(usize, Look), Value(u32), Date([i32; 6]), Step, Level(u32), Save(Vec<(usize, u8)>), Sum(u32, u64), End }

fn read(r: &mut Reader) -> Option<Rec> {
    let t = r.byte()?;
    if t >= 0x80 { return Some(Rec::Time((t & 0x7f) as u64)); }
    Some(match t {
        TIME => Rec::Time(r.num()?),
        WAIT => Rec::Wait(r.num()?),
        EVENT => Rec::Event(match r.byte()? {
            0 => Ev::Motion { x: r.f()?, y: r.f()? },
            1 => { let (button, d) = (r.byte()?, r.byte()?); Ev::Button { button, down: d != 0, x: r.f()?, y: r.f()? } }
            2 => { let f = r.byte()?; Ev::Key { down: f & 1 != 0, repeat: f & 2 != 0, scancode: r.num()? as u32 } }
            3 => Ev::Focus(r.byte()? != 0),
            4 => Ev::Close,
            5 => Ev::Resize { w: r.num()? as u32, h: r.num()? as u32 },
            6 => Ev::Surface { w: r.num()? as u32, h: r.num()? as u32 },
            7 => Ev::AltEnter,
            _ => return None,
        }),
        PAD => {
            let f = r.byte()?; let mut axes = [0i16; 6]; for a in &mut axes { *a = i16::from_le_bytes(r.take(2)?.try_into().unwrap()); }
            Rec::Look((f & 1) as usize, Look { axes, there: f & 2 != 0, buttons: r.num()? as u32, pressed: r.num()? as u32, set: r.byte()? })
        }
        VALUE => Rec::Value(r.num()? as u32),
        DATE => { let mut d = [0; 6]; for x in &mut d { *x = r.num()? as i32; } Rec::Date(d) }
        STEP => Rec::Step,
        LEVEL => Rec::Level(r.num()? as u32),
        SAVE => { let n = r.num()?; if n > SAVE_BYTES as u64 { return None; } let mut v = vec![]; for _ in 0..n { let i = u16::from_le_bytes(r.take(2)?.try_into().unwrap()); v.push((i as usize, r.byte()?)); } Rec::Save(v) }
        SUM => Rec::Sum(r.num()? as u32, u64::from_le_bytes(r.take(8)?.try_into().unwrap())),
        END => Rec::End,
        _ => return None,
    })
}

/// All records of a file, up to its end or to where it was cut off (a crash). For the tools.
pub fn records(t: &Tape) -> Vec<Rec> { let mut r = Reader { b: &t.data, at: t.start }; std::iter::from_fn(|| read(&mut r)).collect() }

/// The inputs of a replay as a pad file, one record a step: what the game itself read (REGRANWICH_REPLAY_PAD=<file>). The original takes such a file.
#[derive(Default)]
struct PadFile { to: PathBuf, steps: Vec<Given>, now: Given, joystick: bool, begun: bool }
#[derive(Clone)]
struct Given { keys: [u8; 256], joy: [u8; pad::JOY_BYTES], aux: u32 }
impl Default for Given { fn default() -> Given { Given { keys: [0; 256], joy: [0; pad::JOY_BYTES], aux: 0 } } }
impl PadFile {
    /// A step begins: what was read until now belongs to the one before. A pad stays unplugged until a read says otherwise; a key press counts once.
    fn step(&mut self) { if self.begun { self.steps.push(self.now.clone()); } self.begun = true; self.now.aux &= !1; }
    fn write(&mut self) -> std::io::Result<usize> {
        if self.begun { self.steps.push(self.now.clone()); }
        // before the first read the pad is at rest, as the file's first record says for every step that is not in it
        if let Some(rest) = self.steps.iter().find(|s| s.joy != [0; pad::JOY_BYTES]).map(|s| s.joy) { for s in self.steps.iter_mut().take_while(|s| s.joy == [0; pad::JOY_BYTES]) { s.joy = rest; } }
        let mut w = pad::PadWriter::with_flags(std::fs::File::create(&self.to)?, if self.joystick { pad::FLAG_JOYSTICK | pad::FLAG_WIN98 } else { 0 })?;
        for s in &self.steps { w.push(&s.keys, s.aux, self.joystick.then_some(&s.joy))?; }
        w.finish()?; Ok(self.steps.len())
    }
}

pub struct Player { menu: bool, sum: u64, c: Common, tape: Tape, at: usize, next: Option<Rec>, step: u32, sums: u32, pub over: Option<String>, pad: Option<PadFile> }

impl Player {
    pub fn new(tape: Tape) -> Player { let at = tape.start; let mut p = Player { menu: false, sum: 0, c: Common::default(), tape, at, next: None, step: 0, sums: 0, over: None, pad: None }; p.advance(); p }
    fn advance(&mut self) -> Option<Rec> {
        let mut r = Reader { b: &self.tape.data, at: self.at }; let n = read(&mut r); if n.is_some() { self.at = r.at; }
        std::mem::replace(&mut self.next, n)
    }
    fn stop(&mut self, mut what: String) {
        if self.over.is_some() { return; }
        if let Some(mut p) = self.pad.take() { what += &match p.write() { Ok(n) => format!("; inputs of {n} steps in {}", p.to.display()), Err(e) => format!("; the inputs could not be written: {e}") }; }
        self.over = Some(what);
    }
    /// The next record is not the one the game asks for: the recording is at its end, or the replay has left its course.
    fn other(&mut self, asked: &str) {
        let s = self.step;
        match &self.next { None | Some(Rec::End) => self.stop(format!("REPLAY COMPLETE: {s} steps, {} sums equal{}", self.sums, if self.next.is_none() { " (the recording has no end mark)" } else { "" })),
            Some(r) => { let t = format!("{r:?}"); self.stop(format!("REPLAY LEFT ITS COURSE at step {s}, {} sums equal: the game asks for {asked}, the recording has {}", self.sums, t.chars().take(80).collect::<String>())) } }
    }
    fn time(&mut self) -> u64 {
        self.c.wait = None;
        if let Some(Rec::Time(d)) = self.next { self.advance(); self.c.last += d; } else { self.other("the time"); }
        self.c.last
    }
    fn wait(&mut self, due: u64) -> u64 {
        let v = if !self.c.waiting(due) { self.time() } else if let Some(Rec::Wait(d)) = self.next { self.advance(); self.c.last += d; self.c.last } else { self.other("the end of a wait"); due };
        self.c.wait = Some(v); v
    }
    fn events(&mut self) -> Vec<Ev> {
        let mut v = vec![]; while let Some(Rec::Event(e)) = self.next { self.advance(); v.push(e); }
        if !v.is_empty() { self.c.wait = None; }
        if let Some(p) = self.pad.as_mut() { if v.iter().any(|e| matches!(e, Ev::Key { down: true, repeat: false, .. })) { p.now.aux |= 1; } }
        v
    }
    fn look(&mut self, k: usize) -> Look {
        if let Some(Rec::Look(i, l)) = self.next { if i == k { self.advance(); self.c.wait = None; self.c.looks[k] = Look { pressed: 0, ..l }; return l; } }
        self.c.looks[k]
    }
    fn step(&mut self, n: u32, w: Watched) {
        self.c.wait = None;
        if self.next != Some(Rec::Step) { return self.other("a step"); }
        self.advance(); self.step = n; if let Some(p) = self.pad.as_mut() { p.step(); }
        let level = if let Some(Rec::Level(l)) = self.next { self.advance(); Some(l) } else { self.c.level };
        if level != Some(w.level) { return self.stop(format!("REPLAY LEFT ITS COURSE at step {n}: level {} instead of {level:?}", w.level)); }
        self.c.level = level;
        if let Some(Rec::Save(d)) = self.next.clone() { self.advance(); for (i, b) in d { if self.c.save.len() <= i { self.c.save.resize(i + 1, 0); } self.c.save[i] = b; } }
        if self.c.save != w.save { let d = differences(&self.c.save, &w.save); return self.stop(format!("REPLAY LEFT ITS COURSE at step {n}: {} bytes of what the game keeps differ, the first at +{:#x}", d.len(), d.first().map_or(0, |x| x.0))); }
        if let Some(Rec::Sum(at, s)) = self.next {
            self.advance();
            if at != n || w.sum != Some(s) { return self.stop(format!("REPLAY LEFT ITS COURSE between the sums before step {at} and step {n}: the game's memory differs ({} sums equal)", self.sums)); }
            self.sums += 1;
        }
    }
}

// ---- the one session of this program

enum Now { Recording(Recorder), Replaying(Player) }
static NOW: Mutex<Option<Now>> = Mutex::new(None);
/// 0 neither, 1 recording, 2 replaying: asked at every look at the clock
static MODE: AtomicU8 = AtomicU8::new(0);
pub fn replaying() -> bool { MODE.load(Relaxed) == 2 }

fn with<T>(f: impl FnOnce(&mut Now) -> T) -> Option<T> { with_since(std::time::Instant::now(), f) }
fn with_since<T>(t: std::time::Instant, f: impl FnOnce(&mut Now) -> T) -> Option<T> {
    let mut g = NOW.lock().unwrap_or_else(|e| e.into_inner()); let r = g.as_mut().map(f);
    if let Some(Now::Recording(r)) = g.as_mut() { if !std::mem::take(&mut r.cost.idle) { r.cost.now += t.elapsed().as_nanos() as u64; } }
    let over = if let Some(Now::Replaying(p)) = g.as_mut() { p.over.take() } else { None };
    if let Some(t) = over { *g = None; drop(g); println!("{t}"); eprintln!("{t}"); crate::renderthread::end_process(if t.starts_with("REPLAY COMPLETE") { 0 } else { 4 }); }
    r
}

/// The time the game's thread sees: `v` from the clock, or the recorded one.
pub fn time(v: impl FnOnce() -> u64) -> u64 {
    match MODE.load(Relaxed) { 0 => v(), m => { let real = if m == 1 { v() } else { 0 }; with(|n| match n { Now::Recording(r) => { r.time(real); real } Now::Replaying(p) => p.time() }).unwrap_or(real) } }
}
/// The time at a look at the messages: a round of the game's message loop begins.
pub fn round(v: impl FnOnce() -> u64) -> u64 {
    if MODE.load(Relaxed) != 1 { return time(v); }
    let v = v(); with(|n| if let Now::Recording(r) = n { r.round(v); }); v
}
/// The time at a look of the game's wait for its next step, which is due at `due`.
pub fn wait(v: u64, due: u64) -> u64 {
    if MODE.load(Relaxed) == 0 { return v; }
    with(|n| match n { Now::Recording(r) => { let (t, more) = (std::time::Instant::now(), r.c.waiting(due)); r.wait(v, due); if more { r.cost.waited(t.elapsed().as_nanos() as u64); } v } Now::Replaying(p) => p.wait(due) }).unwrap_or(v)
}
/// The window's events of one look: written down, or the recorded ones in their place (closing the replay's own window still ends it).
pub fn events(evs: Vec<Ev>) -> Vec<Ev> {
    if MODE.load(Relaxed) == 0 { return evs; }
    with(|n| match n {
        Now::Recording(r) => { for e in &evs { r.event(e); } evs }
        Now::Replaying(p) => { if evs.contains(&Ev::Close) { p.stop("REPLAY ENDED: its window was closed".into()); } p.events() }
    }).unwrap_or_default()
}
/// Controller `k` as it is now.
pub fn look(k: usize, l: Look) -> Look {
    if MODE.load(Relaxed) == 0 { return l; }
    with(|n| match n { Now::Recording(r) => { r.look(k, l); l } Now::Replaying(p) => p.look(k) }).unwrap_or(l)
}
/// What the game read from its keyboard or joystick; None: the joystick is unplugged. Only a replay that writes a pad file wants to know.
pub fn given(joystick: bool, data: Option<&[u8]>) {
    if MODE.load(Relaxed) != 2 { return; }
    with(|n| if let Now::Replaying(Player { pad: Some(p), .. }) = n {
        p.joystick |= joystick;
        match (joystick, data) {
            (true, None) => p.now.aux |= pad::AUX_UNPLUGGED,
            (true, Some(d)) => { p.now.aux &= !pad::AUX_UNPLUGGED; let k = d.len().min(pad::JOY_BYTES); p.now.joy[..k].copy_from_slice(&d[..k]); }
            (false, Some(d)) => { let k = d.len().min(256); p.now.keys[..k].copy_from_slice(&d[..k]); }
            _ => {}
        }
    });
}
/// An answer that comes from outside (a message box).
pub fn value(v: impl FnOnce() -> u32) -> u32 {
    match MODE.load(Relaxed) {
        0 => v(),
        1 => { let v = v(); with(|n| if let Now::Recording(r) = n { r.value(v); }); v }
        _ => with(|n| if let Now::Replaying(p) = n { p.c.wait = None; if let Some(Rec::Value(v)) = p.next { p.advance(); v } else { p.other("an answer"); 0 } } else { 0 }).unwrap_or(0),
    }
}
/// The date and time of a save.
pub fn date(d: impl FnOnce() -> [i32; 6]) -> [i32; 6] {
    match MODE.load(Relaxed) {
        0 => d(),
        1 => { let d = d(); with(|n| if let Now::Recording(r) = n { r.tag(DATE); for x in d { put(&mut r.out, x.max(0) as u64); } }); d }
        _ => with(|n| if let Now::Replaying(p) = n { p.c.wait = None; if let Some(Rec::Date(d)) = p.next { p.advance(); d } else { p.other("the date"); [0; 6] } } else { [0; 6] }).unwrap_or([0; 6]),
    }
}
/// A step of the game begins. `w` reads the state; it is told which of the `CHECK` pieces of the memory it is to sum up.
pub fn step(n: u32, w: impl FnOnce(u32) -> Watched) {
    if MODE.load(Relaxed) == 0 { return; }
    let t = std::time::Instant::now(); let mut w = w(n % CHECK);
    with_since(t, |x| { let so_far = match x { Now::Recording(r) => &mut r.sum, Now::Replaying(p) => &mut p.sum }; w.sum = w.sum.and_then(|s| whole(so_far, n, s)); match x { Now::Recording(r) => { r.cost.step(); r.step(n, w) } Now::Replaying(p) => p.step(n, w) } });
}
/// A replay says when the pause menu was opened.
pub fn menu(open: bool) {
    with(|n| if let Now::Replaying(p) = n { if open && !p.menu { eprintln!("replay: the pause menu is opened at step {}", p.step); } p.menu = open; });
}
/// What the recorder still holds goes to the writing thread now: the game's step does not end (stall.rs).
pub fn flush() { if MODE.load(Relaxed) == 1 { if let Ok(mut g) = NOW.try_lock() { if let Some(Now::Recording(r)) = g.as_mut() { r.send(); } } } }
/// The program ends: what is left goes to the disk. Never waits long, and never for a thread that stopped in here.
pub fn finish() {
    if MODE.swap(0, Relaxed) == 0 { return; }
    let Ok(mut g) = NOW.try_lock() else { return };
    // the recorded play ended here too (its window was closed)
    if let Some(Now::Replaying(p)) = g.as_mut() { p.other("the end"); if let Some(t) = p.over.take() { println!("{t}"); eprintln!("{t}"); } return; }
    if let Some(Now::Recording(mut r)) = g.take() {
        r.tag(END); r.send(); r.to = None;
        let t = std::time::Instant::now(); if let Some(w) = r.writer.take() { while !w.is_finished() && t.elapsed().as_millis() < 3000 { std::thread::sleep(std::time::Duration::from_millis(5)); } }
        let c = &r.cost; eprintln!("recording: ended at step {}; it cost {:.1} us a step, {:.1} at most, {:.1} ms before the first; {:.1} us a step of its waiting", r.steps, c.all as f64 / 1000.0 / c.n.max(1) as f64, c.most as f64 / 1000.0, c.before as f64 / 1e6, c.waiting as f64 / 1000.0 / c.n.max(1) as f64);
    }
}

/// The files the game wrote before (saves, settings): what a replay needs to begin the same way. Fonts are left out, and anything large.
fn kept(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v = vec![]; let mut dirs = vec![root.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path(); let Ok(m) = e.metadata() else { continue };
            if m.is_dir() { if !p.ends_with("Fonts") { dirs.push(p); } continue; }
            if m.len() > 1 << 18 { continue; }
            if let (Ok(r), Ok(b)) = (p.strip_prefix(root), std::fs::read(&p)) { v.push((r.to_string_lossy().replace('\\', "/"), b)); }
        }
    }
    v.sort(); v
}

fn beginning(head: &[(String, String)], files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut b = MAGIC.to_vec(); let t: String = head.iter().map(|(k, v)| format!("{k}\t{}\n", v.replace(['\n', '\t'], " "))).collect();
    put(&mut b, t.len() as u64); b.extend(t.as_bytes()); put(&mut b, files.len() as u64);
    for (n, d) in files { put(&mut b, n.len() as u64); b.extend(n.as_bytes()); put(&mut b, d.len() as u64); b.extend(d); }
    b
}

/// Writes what comes. A full disk ends the recording, not the game; what is written stays usable.
fn store(mut file: std::fs::File, from: std::sync::mpsc::Receiver<Vec<u8>>) {
    use std::io::Write; let mut synced = std::time::Instant::now();
    for v in from {
        if let Err(e) = file.write_all(&v) { eprintln!("RECORDING STOPPED: {e}"); return; }
        if synced.elapsed().as_secs() >= 5 { let _ = file.sync_data(); synced = std::time::Instant::now(); }
    }
    let _ = file.sync_all();
}

/// Starts a recording if `out` has a folder `recordings`. `head`: what a replay must set up alike.
pub fn begin(out: &Path, mut head: Vec<(String, String)>) {
    let dir = out.join("recordings"); if !dir.is_dir() { return; }
    let t = crate::localtime::now(); let name = format!("{:04}{:02}{:02}-{:02}{:02}{:02}", t.year, t.mon, t.mday, t.hour, t.min, t.sec);
    // a name of its own, also for two starts in one second; never over a file that is there
    let open = |k: u32| { let p = dir.join(if k == 0 { format!("{name}.rgplay") } else { format!("{name}-{k}.rgplay") }); std::fs::OpenOptions::new().write(true).create_new(true).open(&p).map(|f| (p, f)) };
    let (path, mut file) = match (0..100).map(open).find(|r| !matches!(r, Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists)) { Some(Ok(x)) => x, e => { eprintln!("RECORDING NOT POSSIBLE in {}: {}", dir.display(), e.map_or("no free name".into(), |e| e.err().unwrap().to_string())); return } };
    head.push(("date".into(), name));
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let first = beginning(&head, &kept(&out.join("write")));
    use std::io::Write;
    if let Err(e) = file.write_all(&first).and_then(|_| file.sync_all()) { eprintln!("RECORDING NOT POSSIBLE: {e}"); return; }
    let writer = std::thread::Builder::new().name("recording".into()).spawn(move || store(file, rx));
    match writer { Ok(w) => { eprintln!("recording: {}", path.display()); *NOW.lock().unwrap() = Some(Now::Recording(Recorder::new(Some(tx), Some(w)))); MODE.store(1, Relaxed); } Err(e) => eprintln!("RECORDING NOT POSSIBLE: {e}") }
}

static HEAD: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
/// A value of the replayed recording's beginning.
pub fn head(k: &str) -> Option<&'static str> { HEAD.get()?.iter().find(|h| h.0 == k).map(|h| h.1.as_str()) }

/// Takes up a recording for a replay: its files into `write`, its settings into the environment. The replay itself begins with `replay`.
pub fn load(file: &str, write: &Path) -> Result<Player, String> {
    let t = Tape::parse(std::fs::read(file).map_err(|e| format!("{file}: {e}"))?)?;
    if write.join("bin").exists() { return Err(format!("{} already holds saves or settings: a replay needs an empty folder", write.display())); }
    for (n, b) in &t.files { let p: PathBuf = write.join(n); if let Some(d) = p.parent() { std::fs::create_dir_all(d).map_err(|e| e.to_string())?; } std::fs::write(&p, b).map_err(|e| format!("{}: {e}", p.display()))?; }
    for (k, v) in &t.head { if let Some(k) = k.strip_prefix("env ") { if std::env::var_os(k).is_none() { std::env::set_var(k, v); } } }
    let _ = HEAD.set(t.head.clone()); Ok(Player::new(t))
}
pub fn replay(mut p: Player) {
    if let Some(f) = std::env::var_os("REGRANWICH_REPLAY_PAD") { p.pad = Some(PadFile { to: f.into(), ..Default::default() }); }
    *NOW.lock().unwrap() = Some(Now::Replaying(p)); MODE.store(2, Relaxed); }

#[cfg(test)]
mod tests {
    use super::*;
    fn w(level: u32, save: &[u8], sum: Option<u64>) -> Watched { Watched { level, save: save.to_vec(), sum } }
    fn player(r: Recorder) -> Player { let mut b = beginning(&[("a".into(), "b\tc".into())], &[("bin/x.dat".into(), vec![1, 2, 3])]); b.extend(&r.out); Player::new(Tape::parse(b).unwrap()) }

    #[test]
    fn plays_back_what_was_written_down() {
        let mut r = Recorder::new(None, None);
        let l = Look { axes: [1, -2, 300, -32768, 32767, 0], buttons: 0x4001, there: true, pressed: 0x10, set: 2 };
        r.step(1, w(4, &[1, 2, 3], None)); r.time(1000); r.time(1050); r.time(500_000);
        r.wait(500_100, 499_000); for t in [500_200, 500_300, 533_000] { r.wait(t, 533_000); }   // the first look is before the time due is set anew
        let evs = [Ev::Motion { x: 1.5, y: -2.0 }, Ev::Button { button: 3, down: true, x: 0.0, y: 9.0 }, Ev::Key { scancode: 300, down: true, repeat: true }, Ev::Focus(false), Ev::Resize { w: 5360, h: 1440 }, Ev::Surface { w: 1, h: 2 }, Ev::AltEnter];
        for e in &evs { r.event(e); }
        r.look(0, l); r.look(0, Look { pressed: 0, ..l }); r.look(1, Look::default());
        r.step(2, w(5, &[1, 9, 3], Some(77))); r.wait(533_100, 533_000); r.tag(END);
        let mut p = player(r);
        assert_eq!(p.tape.files, [("bin/x.dat".to_string(), vec![1, 2, 3])]); assert_eq!(p.tape.get("a"), Some("b c"));
        p.step(1, w(4, &[1, 2, 3], None)); assert_eq!([p.time(), p.time(), p.time()], [1000, 1050, 500_000]);
        assert_eq!(p.wait(499_000), 500_100); assert_eq!(p.wait(533_000), 533_000, "one look instead of three, the one that ended the wait");
        assert_eq!(p.events(), evs); assert_eq!(p.look(0), l); assert_eq!(p.look(0), Look { pressed: 0, ..l }, "a press is seen once"); assert_eq!(p.look(1), Look::default());
        p.step(2, w(5, &[1, 9, 3], Some(77))); assert_eq!(p.wait(533_000), 533_100); assert_eq!(p.over, None);
        p.time(); assert!(p.over.unwrap().starts_with("REPLAY COMPLETE: 2 steps, 1 sums equal"));
    }
    #[test]
    fn a_wait_that_is_over_at_the_first_look() {
        let mut r = Recorder::new(None, None); r.wait(900, 500); r.wait(950, 800); r.wait(1700, 1600); r.tag(END);
        let mut p = player(r); assert_eq!([p.wait(500), p.wait(800), p.wait(1600)], [900, 950, 1700]); assert_eq!(p.over, None);
    }
    #[test]
    fn of_idle_rounds_the_first_and_the_last_are_kept() {
        let mut r = Recorder::new(None, None); r.rounds.sent = 1 << 40;
        r.round(10); r.round(20);   // a loader's looks: both kept
        for k in 0..100_000u64 { r.round(100 + k); r.value(k as u32); r.value(k as u32); }
        r.round(200_000); r.value(7); r.event(&Ev::AltEnter); r.tag(END);
        assert!(r.out.len() < 60, "{}", r.out.len());
        let mut p = player(r); assert_eq!([p.time(), p.time()], [10, 20]);
        for (t, v) in [(100, 0), (100_099, 99_999)] { assert_eq!(p.time(), t); for _ in 0..2 { assert_eq!(p.next, Some(Rec::Value(v))); p.advance(); } }
        assert_eq!(p.time(), 200_000); p.advance(); assert_eq!(p.events(), [Ev::AltEnter]); assert_eq!(p.over, None);
        // a wait after a round, and a step
        let mut r = Recorder::new(None, None); r.round(5); r.wait(9, 7); r.wait(12, 14); r.wait(15, 14); r.round(16); r.time(17); r.step(1, w4()); r.tag(END);
        let mut p = player(r); assert_eq!([p.time(), p.wait(7), p.wait(14)], [5, 9, 15]); assert_eq!([p.time(), p.time()], [16, 17]); p.step(1, w4()); assert_eq!(p.over, None);
    }
    #[test]
    fn a_replay_that_goes_another_way_says_so() {   // 301: at every 15th step the recorder gives away what it has
        let rec = || { let mut r = Recorder::new(None, None); r.step(301, w(4, &[1, 2], Some(5))); r.time(7); r };
        let end = |f: &dyn Fn(&mut Player)| { let mut p = player(rec()); f(&mut p); p.over.unwrap_or_default() };
        assert!(end(&|p| { p.step(301, w(6, &[1, 2], Some(5))); }).contains("level 6 instead of Some(4)"));
        assert!(end(&|p| { p.step(301, w(4, &[1, 3], Some(5))); }).contains("the first at +0x1"));
        assert!(end(&|p| { p.step(301, w(4, &[1, 2], Some(6))); }).contains("memory differs"));
        assert!(end(&|p| { p.time(); }).starts_with("REPLAY LEFT ITS COURSE"));
        assert!(end(&|p| { p.step(301, w(4, &[1, 2], Some(5))); p.step(302, w(4, &[1, 2], None)); }).starts_with("REPLAY LEFT ITS COURSE"));
        assert_eq!(end(&|p| { p.step(301, w(4, &[1, 2], Some(5))); p.time(); }), "");
    }
    #[test]
    fn a_file_cut_off_anywhere_is_read_up_to_there() {
        let mut r = Recorder::new(None, None);
        for n in 0..40 { r.step(15 * n + 1, w(n / 10, &[n as u8; 20], (n % 5 == 0).then_some(n as u64))); r.time(n as u64 * 33_333); r.event(&Ev::Key { scancode: 200, down: true, repeat: false }); }
        let mut b = beginning(&[], &[]); let from = b.len(); b.extend(&r.out);
        let all = records(&Tape::parse(b.clone()).unwrap()); assert_eq!(all.iter().filter(|x| **x == Rec::Step).count(), 40);
        for n in from..b.len() { let part = records(&Tape::parse(b[..n].to_vec()).unwrap()); assert_eq!(part[..], all[..part.len()]); }
        assert!(Tape::parse(b"RGPLAY0\n".to_vec()).is_err());
    }
    #[test]
    fn the_inputs_as_a_pad_file() {
        let f = std::env::temp_dir().join(format!("rgplay-{}.pad", std::process::id())); let mut p = PadFile { to: f.clone(), joystick: true, ..Default::default() };
        p.step(); p.now.aux |= pad::AUX_UNPLUGGED; p.now.keys[30] = 0x80; p.now.aux |= 1; p.step(); p.now.keys[30] = 0; p.now.joy[0] = 9; p.now.aux &= !pad::AUX_UNPLUGGED; p.step(); p.now.joy[0] = 4;
        assert_eq!(p.write().unwrap(), 3); let r = pad::Pad::parse(&std::fs::read(&f).unwrap()).unwrap(); std::fs::remove_file(&f).unwrap();
        let (k, j) = (|s| { let mut b = [0; 256]; r.keyboard(Some(s), &mut b); b[30] }, |s| { let mut b = [0; 80]; r.joystick(Some(s), &mut b); b[0] });
        assert_eq!([k(0), k(1), k(2)], [0x80, 0, 0]); assert_eq!([j(0), j(1), j(2)], [9, 9, 4]);
        assert_eq!([r.joystick_unplugged(Some(0)), r.joystick_unplugged(Some(1))], [true, false]); assert_eq!([r.aux(Some(0)) & 1, r.aux(Some(1)) & 1], [1, 0]); assert!(r.win98());
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn a_full_disk_ends_the_recording_and_not_the_game() {
        let full = std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap(); let (tx, rx) = std::sync::mpsc::channel();
        let w = std::thread::spawn(move || store(full, rx)); let mut r = Recorder::new(Some(tx), None);
        r.step(0, w4()); while !w.is_finished() { std::thread::sleep(std::time::Duration::from_millis(1)); }
        for n in 1..100 { r.step(n, w4()); r.time(n as u64); }
        assert!(r.to.is_none()); assert!(r.out.len() < 1000, "nothing piles up");
    }
    fn w4() -> Watched { w(4, &[1; 4], None) }
    #[test]
    fn a_recording_cannot_write_outside_its_folder() {
        for n in ["../x", "/etc/x", "bin/../../x"] { assert!(Tape::parse(beginning(&[], &[(n.into(), vec![])])).is_err(), "{n}"); }
    }
    #[test]
    fn a_session_on_disk() {
        let d = std::env::temp_dir().join(format!("rgplay-{}", std::process::id())); let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("write/bin")).unwrap(); std::fs::create_dir_all(d.join("write/drive_c/windows/Fonts")).unwrap();
        std::fs::write(d.join("write/bin/Savedata.dat"), b"save").unwrap(); std::fs::write(d.join("write/drive_c/windows/Fonts/a.ttf"), b"font").unwrap();
        begin(&d, vec![]); assert_eq!(MODE.load(Relaxed), 0, "no folder, no recording");
        std::fs::create_dir(d.join("recordings")).unwrap(); begin(&d, vec![("players".into(), "1".into())]);
        for n in 0..16 { step(n, |_| w(4, &[0; 4], None)); assert_eq!(time(|| 100 + n as u64), 100 + n as u64); }
        finish();
        let f = std::fs::read_dir(d.join("recordings")).unwrap().next().unwrap().unwrap().path(); let t = Tape::parse(std::fs::read(f).unwrap()).unwrap();
        assert_eq!(t.files, [("bin/Savedata.dat".to_string(), b"save".to_vec())]); assert_eq!(t.get("players"), Some("1"));
        let r = records(&t); assert_eq!(r.last(), Some(&Rec::End)); assert_eq!(r.iter().filter(|x| **x == Rec::Step).count(), 16);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
