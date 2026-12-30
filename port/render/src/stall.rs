//! A watcher for a step that never ends (the user's play of 2026-12-29 went round for ever inside one step; the pictures went on, and nothing in the log said where).
//! The window's close button did nothing either, since only the game's thread looks at the window's events: the player needed several tries.
//! When no new step has come for 2 seconds, it looks for half a second at which of the game's functions runs (`NOW_FN`, kept by the generated code for this) and writes them
//! down with their share; again after 30 seconds if it still stands, and a line when it goes on. What the recording holds back goes to the disk at once. If nobody has looked at
//! the window's events for that long either, it does so itself, and a wish to close ends the program. (Windows gives a window's events to its own thread only; there the system
//! offers to end a program that does not answer.) It stops nothing by itself: a long load may take that long too.
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
static STEP: AtomicU32 = AtomicU32::new(u32::MAX);
/// The window's events were looked at (counted): sdlwin.rs.
pub static LOOKED: AtomicU32 = AtomicU32::new(0);
const LOOK_MS: u64 = 250; const FIRST: u32 = 8; const AGAIN: u32 = 120;

/// A step begins.
pub fn step(n: u32) { STEP.store(n, Relaxed); }

/// What one look finds: the step now, and how many looks the same step has stood.
#[derive(Default)]
struct Watch { step: u32, looks: u32, told: bool }
#[derive(Debug, PartialEq)]
enum Say { Nothing, Stands, GoesOn(u32) }
impl Watch {
    fn look(&mut self, now: u32) -> Say {
        if now == u32::MAX { return Say::Nothing; }
        if now != self.step { let was = std::mem::take(&mut self.told).then_some(self.looks); self.step = now; self.looks = 0; return was.map_or(Say::Nothing, Say::GoesOn); }
        self.looks += 1;
        if self.looks == FIRST || self.looks == FIRST + AGAIN { self.told = true; return Say::Stands; }
        Say::Nothing
    }
}

/// The functions seen, the most frequent first: "0x453de0 61 %, 0x469770 39 %".
fn shares(seen: &[u32]) -> String {
    let mut v: Vec<(u32, usize)> = vec![]; for f in seen { match v.iter_mut().find(|x| x.0 == *f) { Some(x) => x.1 += 1, None => v.push((*f, 1)) } }
    v.sort_by_key(|x| (std::cmp::Reverse(x.1), x.0));
    v.iter().take(8).map(|(f, n)| format!("{f:#08x} {} %", n * 100 / seen.len().max(1))).collect::<Vec<_>>().join(", ")
}

/// Starts the watcher (real play and replays).
pub fn watch() {
    let _ = std::thread::Builder::new().name("step watch".into()).spawn(|| {
        let mut w = Watch::default(); let (mut looked, mut unseen) = (0, 0);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(LOOK_MS));
            let l = LOOKED.load(Relaxed); unseen = if l == looked { unseen + 1 } else { 0 }; looked = l;
            if w.told && unseen >= FIRST && close_wanted() { eprintln!("live: window closed while step {} stood", w.step); crate::renderthread::end_process(0); }
            match w.look(STEP.load(Relaxed)) {
                Say::Nothing => {}
                Say::GoesOn(n) => eprintln!("step watch: it goes on after {:.1} s, now step {}", n as f64 * LOOK_MS as f64 / 1000.0, w.step),
                Say::Stands => {
                    crate::playrec::flush();
                    let mut seen = vec![]; for _ in 0..250 { seen.push(a2m_gen_runtime::calls::NOW_FN.load(Relaxed)); std::thread::sleep(std::time::Duration::from_millis(2)); }
                    eprintln!("step watch: NO NEW STEP for {:.0} s, it stands in step {}; the game's functions that ran: {}", w.looks as f64 * LOOK_MS as f64 / 1000.0, w.step, shares(&seen));
                }
            }
        }
    });
}

/// Looks at the window's events in the game thread's place. Only a wish to close counts; the others are lost, nobody would take them.
#[cfg(not(windows))]
fn close_wanted() -> bool {
    use sdl3_sys::everything::*;
    let mut ev = SDL_Event::default(); let mut close = false;
    unsafe { while SDL_PollEvent(&mut ev) { close |= matches!(SDL_EventType(ev.r#type), SDL_EVENT_QUIT | SDL_EVENT_WINDOW_CLOSE_REQUESTED); } }
    close
}
#[cfg(windows)]
fn close_wanted() -> bool { false }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_standing_step_is_told_once_and_again() {
        let mut w = Watch::default(); assert_eq!(w.look(u32::MAX), Say::Nothing, "no step yet: loading"); assert_eq!(w.look(7), Say::Nothing);
        let v: Vec<u32> = (1..=200).filter(|_| w.look(7) == Say::Stands).collect(); assert_eq!(v, [8, 128]);
        assert_eq!((w.look(8), w.look(9)), (Say::GoesOn(200), Say::Nothing));
        for n in 10..100 { assert_eq!(w.look(n), Say::Nothing, "a running game"); }
    }
    #[test]
    fn the_functions_are_named_by_share() { assert_eq!(shares(&[0x453de0, 0x469770, 0x453de0, 0x453de0]), "0x453de0 75 %, 0x469770 25 %"); assert_eq!(shares(&[]), ""); }
}
