//! Real play: steps over their time and single late pictures go to the log, with the step, so that a stutter somebody felt can be looked up.
//! Counting costs two clock readings a step and none a picture; a line is written only for what was late, at most LINES a minute.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Mutex;

/// a step's share of the time, ms
const STEP: f64 = 1000.0 / 30.0;
/// a picture is late when it stays longer than twice its time and longer than this, ms
const PICTURE: f64 = 25.0;
const LINES: u32 = 20;
const MINUTE: f64 = 60.0;

/// `edges` in ms: how many were longer than each.
#[derive(Debug)]
pub struct Times<const N: usize> { edges: [f64; N], over: [u64; N], n: u64, worst: (f64, u32), lines: u32, hidden: u32, since: f64 }
impl<const N: usize> Times<N> {
    pub const fn new(edges: [f64; N]) -> Times<N> { Times { edges, over: [0; N], n: 0, worst: (0.0, 0), lines: 0, hidden: 0, since: 0.0 } }
    /// counts it; is it to be written (`late`, and not too many lines this minute)?
    pub fn add(&mut self, ms: f64, step: u32, late: bool) -> bool {
        self.n += 1;
        for (o, e) in self.over.iter_mut().zip(self.edges) { *o += (ms > e) as u64; }
        if ms > self.worst.0 { self.worst = (ms, step); }
        if !late { return false; }
        if self.lines < LINES { self.lines += 1; true } else { self.hidden += 1; false }
    }
    /// the counts since the last call, once a minute (`end`: now); None: nothing yet
    pub fn minute(&mut self, now: f64, end: bool) -> Option<String> {
        if !end && now - self.since < MINUTE { return None; }
        let o = (self.n > 0).then(|| {
            let v: Vec<String> = self.edges.iter().zip(self.over).map(|(e, n)| format!("{n} over {e:.0} ms")).collect();
            format!("{} in {:.0} s: {}; longest {:.1} ms at step {}{}", self.n, now - self.since, v.join(", "), self.worst.0, self.worst.1, if self.hidden > 0 { format!("; {} more lines left out", self.hidden) } else { String::new() })
        });
        *self = Times { since: now, ..Times::new(self.edges) };
        o
    }
}

static ON: AtomicBool = AtomicBool::new(false);
/// Real play only (never a gate or a replay).
pub fn arm() { ON.store(true, Relaxed); }
pub fn on() -> bool { ON.load(Relaxed) }

struct Steps { t: Times<3>, start: Option<f64>, work: f64 }
static STEPS: Mutex<Steps> = Mutex::new(Steps { t: Times::new([20.0, STEP, 2.0 * STEP]), start: None, work: 0.0 });
fn now() -> f64 { static T: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new(); T.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() }

fn extra(ms: f64, from: f64) { while now() - from < ms / 1000.0 { std::thread::sleep(std::time::Duration::from_micros(200)); } }
/// A step begins (0x4011c0); the one before it is complete.
pub fn step_begins(step: u32) {
    if !on() { return; }
    // REGRANWICH_DIAG_WORK=<ms> (test): every step needs so much longer, as on a slow PC
    static WORK: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    if let Some(ms) = *WORK.get_or_init(|| std::env::var("REGRANWICH_DIAG_WORK").ok().and_then(|v| v.parse().ok())) { let a = now(); extra(ms, a); }
    let t = now(); let mut s = STEPS.lock().unwrap(); let work = std::mem::take(&mut s.work);
    if let Some(a) = s.start.replace(t) {
        let gap = (t - a) * 1000.0; let was = step.saturating_sub(1);
        // late: its own work took too long, or the next step came half a step late for another reason
        if s.t.add(work, was, work > STEP || gap > 1.5 * STEP) { eprintln!("play times: step {was} took {work:.1} ms, the next one came after {gap:.1} ms"); }
        if let Some(l) = s.t.minute(t, false) { eprintln!("play times: steps {l}"); }
    }
}
/// A step's work is done, it waits for the next one's time (0x4156c0).
pub fn step_done() {
    if !on() { return; }
    READS.set(0);
    let t = now(); let mut s = STEPS.lock().unwrap(); if let Some(a) = s.start { s.work = (t - a) * 1000.0; crate::farobj::pace(s.work); }
}
thread_local! { static READS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
/// The game waits for its next step by reading the clock over and over, which keeps a processor core busy all the time. Its first reading decides whether it waits at all; from the second on it does,
/// and most of that wait is slept here: up to `EARLY` before the step's time `due`, the rest it reads as ever. The loop itself does nothing but read the clock (no messages, no controller), so nothing is
/// looked at less often. A sleep that ends late (an old Windows without a fine timer: 15 ms) makes the part that is read longer at once, up to no sleep at all. Real play only;
/// REGRANWICH_DIAG_NOREST=1 (test): waits the old way. True: time has passed.
pub fn waited(due: u64, now: u64, per_second: u64) -> bool {
    if !on() || crate::env_set!("REGRANWICH_DIAG_NOREST") { return false; }
    READS.set(READS.get() + 1); if READS.get() != 2 { return false; }
    thread_local! { static M: std::cell::Cell<f64> = const { std::cell::Cell::new(EARLY) }; }
    let early = M.get(); let Some(d) = rest(due, now, per_second, early) else { M.set(margin(early, 0.0)); return false };
    let a = std::time::Instant::now(); std::thread::sleep(d); M.set(margin(early, a.elapsed().as_secs_f64() - d.as_secs_f64())); true
}
/// How long before the step's time the next sleep ends, after one that ended `late` seconds late: one and a half times that, and slowly less again.
fn margin(early: f64, late: f64) -> f64 { (early * 0.998).max(late * 1.5).clamp(EARLY, STEP / 1000.0) }
const EARLY: f64 = 0.002;
fn rest(due: u64, now: u64, per_second: u64, early: f64) -> Option<std::time::Duration> {
    let left = due.saturating_sub(now) as f64 / per_second as f64 - early;
    (left > 0.0).then(|| std::time::Duration::from_secs_f64(left.min(STEP / 1000.0)))
}

/// The time a step's picture counts from in smooth motion. The game waits for its next step only when more than half a step is left (0x4156c0): on a PC that needs 17 to 33 ms for one,
/// steps come 20 and 47 ms apart in turn, and motion drawn by those times runs fast and slow fifteen times a second. The steps are equally long in the game, so their pictures count from an even
/// beat: at the latest of the last ones, and slowly earlier again when they all come sooner. Real play only.
pub fn even(t: f64, generation: u32) -> f64 {
    static BEAT: Mutex<Beat> = Mutex::new(Beat(None));
    if !on() || crate::env_set!("REGRANWICH_DIAG_UNEVEN") { return t; }
    BEAT.lock().unwrap().next(t, generation)
}
struct Beat(Option<(f64, u32)>);
impl Beat {
    fn next(&mut self, t: f64, generation: u32) -> f64 {
        const P: f64 = STEP / 1000.0;
        let e = match self.0 { Some((l, g)) if g == generation && (t - l - P).abs() <= P => { let due = l + P; if t > due { t } else { due - (due - t).min(0.0003) } } _ => t };
        self.0 = Some((e, generation)); e
    }
}

/// The rest at the end of the game.
pub fn steps_end() { if on() { if let Some(l) = STEPS.lock().unwrap().t.minute(now(), true) { eprintln!("play times: steps {l}"); } } }

/// The drawing thread's part: `ms` since the last picture, `due` ms a picture has (0: no limit).
pub struct Pictures(Times<4>);
impl Default for Pictures { fn default() -> Pictures { Pictures(Times::new([12.0, PICTURE, 50.0, 100.0])) } }
impl Pictures {
    pub fn shown(&mut self, t: f64, ms: f64, due: f64, step: u32) {
        if !on() { return; }
        if self.0.add(ms, step, is_late(ms, due)) { eprintln!("play times: a picture stayed {ms:.1} ms at step {step} ({due:.1} are due)"); }
        if let Some(l) = self.0.minute(t, false) { eprintln!("play times: pictures {l}"); }
    }
    pub fn end(&mut self, t: f64) { if on() { if let Some(l) = self.0.minute(t, true) { eprintln!("play times: pictures {l}"); } } }
}
fn is_late(ms: f64, due: f64) -> bool { ms > PICTURE.max(2.0 * due) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_wait_is_slept_but_for_its_end() {
        let ms = |due, now| rest(due, now, 1_000_000, EARLY).map(|d| (d.as_secs_f64() * 1000.0).round());
        assert_eq!((ms(30_000, 10_000), ms(12_000, 10_000), ms(11_900, 10_000), ms(5, 10_000)), (Some(18.0), None, None, None));
        assert_eq!(ms(u64::MAX, 0), Some(33.0));   // never longer than a step
        assert!(!waited(30_000, 10_000, 1_000_000), "only in real play");
        // sleeps that end up to 15.6 ms late: from the second one on none reaches past the step's time
        let (mut early, mut past) = (EARLY, 0);
        for i in 0..2000 { let Some(d) = rest(28_000, 0, 1_000_000, early) else { early = margin(early, 0.0); continue }; let late = 0.0156 * ((i * 7) % 10) as f64 / 9.0;
            if d.as_secs_f64() + late > 0.028 { past += 1; } early = margin(early, late); }
        assert!(past <= 3, "{past}"); assert!(margin(EARLY, 0.0001) == EARLY);
    }
    #[test]
    fn an_even_beat_for_uneven_steps() {
        let mut b = Beat(None); let mut t = 0.0; let mut last = 0.0; let mut worst: f64 = 0.0;
        for i in 0..200 { t += if i % 2 == 0 { 0.020 } else { 2.0 / 30.0 - 0.020 }; let e = b.next(t, 1); assert!(e >= t - 1e-9 && e - t < 0.015, "never before it is there, never long after"); if i > 4 { worst = worst.max((e - last - 1.0 / 30.0).abs()); } last = e; }
        assert!(worst < 0.001, "{worst}");
        // a long stop, a new level: counted anew; a fast PC keeps its times
        assert_eq!(b.next(t + 1.0, 1), t + 1.0); assert_eq!(b.next(t + 1.02, 2), t + 1.02);
        let mut b = Beat(None); for i in 0..90 { let t = i as f64 / 30.0; assert!((b.next(t, 0) - t).abs() < 1e-6); }
    }
    #[test]
    fn late_ones_are_counted_and_written() {
        assert_eq!([is_late(20.0, 3.1), is_late(26.0, 3.1), is_late(33.4, 33.3), is_late(67.0, 33.3)], [false, true, false, true]);
        let mut t = Times::new([12.0, 25.0]);
        assert_eq!(t.minute(61.0, false), None);   // nothing yet
        assert!(!t.add(3.0, 1, false)); assert!(t.add(30.0, 2, true)); assert!(!t.add(13.0, 3, false));
        assert_eq!(t.minute(70.0, false), None);
        assert_eq!(t.minute(121.0, false).unwrap(), "3 in 60 s: 2 over 12 ms, 1 over 25 ms; longest 30.0 ms at step 2");
        let w = (0..LINES + 5).filter(|&k| t.add(40.0, k, true)).count(); assert_eq!(w as u32, LINES);
        assert!(t.minute(122.0, true).unwrap().ends_with("; 5 more lines left out"));
        assert!(t.add(40.0, 9, true));   // a new minute writes again
    }
}
