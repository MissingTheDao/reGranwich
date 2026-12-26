//! What the player is told when the game can not go on: the reason in a box, not only in the log. Real play only; tests and replays get the log line.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

thread_local! { static TRIED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
/// Runs `f`, which may stop without harm (work on a copy): None if it did. The panic hook then writes one line and shows nothing.
pub fn tried<R>(f: impl FnOnce() -> R) -> Option<R> {
    let was = TRIED.replace(true);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok();
    TRIED.set(was); r
}
pub fn trying() -> bool { TRIED.get() }

/// A box over everything, once. Not in unattended runs (a quit time is set): nobody would close it.
pub fn tell(text: &str) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if !crate::playtimes::on() || std::env::var_os("REGRANWICH_LIVE_QUIT_SECS").is_some() || TOLD.swap(true, Relaxed) { return; }
    use sdl3_sys::everything::*;
    if let Ok(c) = std::ffi::CString::new(text.replace('\0', " ")) { unsafe { SDL_ShowSimpleMessageBox(SDL_MESSAGEBOX_ERROR, c"reGranwich".as_ptr(), c.as_ptr(), std::ptr::null_mut()); } }
}
/// The text of the box for a trap.
pub fn trap_text(why: &str, step: Option<u32>) -> String {
    let why: String = why.lines().take(4).collect::<Vec<_>>().join("\n").chars().take(400).collect();
    format!("The game had to stop{}.\n\n{why}\n\nYour saved games are untouched. Please report this text at the project's page.", step.map_or(String::new(), |s| format!(" (step {s})")))
}
/// The game can not start or go on for a reason outside of it.
pub fn stop(text: &str) -> ! { eprintln!("stopped: {text}"); tell(text); crate::renderthread::end_process(1) }

/// Pictures that can not be shown. A covered, minimised or resized window gives such errors for a while; the surface is set up again each time. Only an
/// error that is none of these, for `LIMIT` on end, ends the game (the graphics driver is gone).
#[derive(Default)]
pub struct Unshown { since: Option<Instant>, said: Option<Instant>, n: u64 }
const LIMIT: Duration = Duration::from_secs(10);
impl Unshown {
    pub fn shown(&mut self) { if self.n > 1 { eprintln!("present: pictures again after {} failures", self.n); } *self = Unshown::default(); }
    /// How long to wait before the next try; true: give up.
    pub fn failed(&mut self, e: &str, now: Instant) -> (Duration, bool) {
        self.n += 1;
        if self.said.is_none_or(|t| now - t >= Duration::from_secs(5)) { self.said = Some(now); eprintln!("present: {e} ({} so far)", self.n); }
        if ["Timeout", "Occluded", "Outdated"].iter().any(|x| e.contains(x)) { self.since = None; } else { self.since.get_or_insert(now); }
        (Duration::from_millis(if self.n < 20 { 5 } else { 50 }), self.since.is_some_and(|t| now - t >= LIMIT))
    }
}

/// Frames handed to the drawing thread and not yet taken by it. While its window is covered that thread can hang in the driver for a second at a time;
/// the game then leaves frames out instead of waiting, and still sees its window being closed.
pub static WAITING: AtomicUsize = AtomicUsize::new(0);
pub fn room_for_a_frame() -> bool { !crate::playtimes::on() || WAITING.load(Relaxed) < 8 }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_covered_window_is_no_reason_to_stop() {
        let t = Instant::now(); let s = |n| t + Duration::from_secs(n); let mut u = Unshown::default();
        for k in 0..100 { assert!(!u.failed("no surface texture: Occluded", s(k)).1); }
        for k in 100..110 { assert!(!u.failed("no surface texture: Lost", s(k)).1); } assert!(u.failed("no surface texture: Lost", s(110)).1);
        u.shown(); assert!(!u.failed("no surface texture: Lost", s(200)).1);
    }
    #[test]
    fn tried_work_may_stop() { assert_eq!((tried(|| 5), tried(|| -> i32 { assert!(trying()); panic!("test") }), trying()), (Some(5), None, false)); }
}
