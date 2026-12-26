//! The deterministic clock law of capture and gate runs.
//!
//! One virtual clock in microseconds:
//! - it starts at a fixed nonzero value (default 1 s), so nothing sees 0 or wraps downward;
//! - every read by the **main thread** (QueryPerformanceCounter, GetTickCount, ...) first advances it by a fixed tick
//!   (default 50 µs) and then returns it;
//! - reads from any other thread return the current value without advancing, so the read count per step never
//!   depends on thread scheduling (the caller logs such reads once per call site);
//! - `Sleep(n)` advances it by n ms at once, with no real waiting;
//! - wall-clock calls (local time) are the clock plus a fixed epoch.
//!
//! There is no lift or resync to the game step on either side: a jump would look like lateness to a game's frame
//! pacer and change its behaviour (catch-up, frame skip). Instead each side logs the clock at step start, and a
//! differing value is the first sign of a differing code path.
//!
//! Both the trace proxy of the original and the native host must build this with the same `Params`. The run header
//! (`Params::header`) is written into every capture and compared before frames or state are.

pub mod sound;

use std::sync::atomic::{AtomicU64, Ordering};

/// Frequency reported by QueryPerformanceFrequency: microseconds.
pub const QPF: u64 = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Params {
    /// clock value before the first read, µs
    pub start_us: u64,
    /// advance per main-thread read, µs
    pub tick_us: u64,
    /// wall-clock time at clock 0, seconds since 1970-01-01 UTC (fixed so local-time calls are reproducible)
    pub epoch_unix_s: u64,
}

impl Default for Params {
    fn default() -> Self { Params { start_us: 1_000_000, tick_us: 50, epoch_unix_s: 946_684_800 /* 2000-01-01 */ } }
}

impl Params {
    /// From the environment of a run: `A2M_CLOCK_TICK_US`, `A2M_CLOCK_START_US`, `A2M_CLOCK_EPOCH` (defaults otherwise).
    pub fn from_env() -> Params {
        let d = Params::default();
        let get = |k: &str, v: u64| std::env::var(k).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(v);
        Params { start_us: get("A2M_CLOCK_START_US", d.start_us), tick_us: get("A2M_CLOCK_TICK_US", d.tick_us),
                 epoch_unix_s: get("A2M_CLOCK_EPOCH", d.epoch_unix_s) }
    }
    /// The run header line: captures compare only with runs whose header is identical.
    pub fn header(&self) -> String {
        format!("a2m-clocklaw v1 qpf={} start_us={} tick_us={} epoch={}", QPF, self.start_us, self.tick_us, self.epoch_unix_s)
    }
}

/// Local time as Win32 SYSTEMTIME fields (UTC; the time zone is reported as UTC with no daylight saving).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemTime { pub year: u16, pub month: u16, pub day_of_week: u16, pub day: u16, pub hour: u16, pub minute: u16, pub second: u16, pub millis: u16 }

pub struct Clock {
    params: Params,
    now_us: AtomicU64,
    main_thread: u64,
    /// live mode (a port's playable build, never a gate run): the clock follows a monotonic wall clock from here
    live: Option<std::time::Instant>,
    /// live mode: the time the clock stood still (pause / resume, a port's pause on focus loss)
    paused: std::sync::Arc<Paused>,
}

/// The paused time of a live clock: (microseconds paused in closed pauses, the start of a running pause).
#[derive(Default, Debug)]
pub struct Paused(std::sync::Mutex<(u64, Option<std::time::Instant>)>);
impl Paused {
    /// microseconds the clock has stood still up to now
    fn total_us(&self) -> u64 { let g = self.0.lock().unwrap(); g.0 + g.1.map_or(0, |t| t.elapsed().as_micros() as u64) }
}
fn live_us(t0: std::time::Instant, start_us: u64, paused: &Paused) -> u64 {
    start_us + (t0.elapsed().as_micros() as u64).saturating_sub(paused.total_us())
}

/// Another thread's view of a live clock (an audio thread): the same time, pauses included, without calling the clock.
#[derive(Clone, Debug)]
pub struct LiveReader { t0: std::time::Instant, start_us: u64, paused: std::sync::Arc<Paused> }
impl LiveReader {
    /// the live clock's value now (as the clock's own reads give it, before their max with earlier reads)
    pub fn now_us(&self) -> u64 { live_us(self.t0, self.start_us, &self.paused) }
}

impl Clock {
    /// `main_thread`: the id of the thread whose reads advance the clock (the game's main thread, captured at arm).
    pub fn new(params: Params, main_thread: u64) -> Clock {
        Clock { params, now_us: AtomicU64::new(params.start_us), main_thread, live: None, paused: Default::default() }
    }
    /// The live source for a playable build (not the law: never for a capture or gate run): every read is
    /// max(previous value, start + monotonic elapsed time), on any thread; jumps are not clamped (the original saw real
    /// time too); `sleep` really sleeps and the clock then follows. Same interface, so hosts need no second path.
    pub fn live(params: Params, main_thread: u64) -> Clock {
        Clock { params, now_us: AtomicU64::new(params.start_us), main_thread, live: Some(std::time::Instant::now()), paused: Default::default() }
    }
    /// Live mode: the clock stands still from now until `resume` (a port's pause, e.g. on focus loss: the game then sees
    /// no time pass). The law (capture, gate, replay) is never paused: false there, and nothing changes. A second pause
    /// while paused changes nothing either.
    pub fn pause(&self) -> bool {
        if self.live.is_none() { return false; }
        let mut g = self.paused.0.lock().unwrap();
        if g.1.is_none() { g.1 = Some(std::time::Instant::now()); }
        true
    }
    /// Live mode: the clock runs again from where it stood. False for the law or when not paused.
    pub fn resume(&self) -> bool {
        if self.live.is_none() { return false; }
        let mut g = self.paused.0.lock().unwrap();
        match g.1.take() { Some(t) => { g.0 += t.elapsed().as_micros() as u64; true } None => false }
    }
    pub fn is_paused(&self) -> bool { self.paused.0.lock().unwrap().1.is_some() }
    /// Live mode: a reader for another thread that sees the same time as the clock, pauses included (use it instead of
    /// `live_epoch` where the clock can be paused). None for the law.
    pub fn live_reader(&self) -> Option<LiveReader> { self.live.map(|t0| LiveReader { t0, start_us: self.params.start_us, paused: self.paused.clone() }) }
    pub fn is_live(&self) -> bool { self.live.is_some() }
    /// Live mode: (epoch, start value). Another thread computes the live time as start + epoch.elapsed() (in µs)
    /// without calling the clock (an audio thread). None for the law.
    pub fn live_epoch(&self) -> Option<(std::time::Instant, u64)> { self.live.map(|t0| (t0, self.params.start_us)) }
    pub fn params(&self) -> Params { self.params }
    /// The current value without advancing (for step-start logs); in live mode the current wall value.
    pub fn peek_us(&self) -> u64 {
        match self.live { Some(t0) => self.follow(t0), None => self.now_us.load(Ordering::SeqCst) }
    }
    fn follow(&self, t0: std::time::Instant) -> u64 {
        let t = live_us(t0, self.params.start_us, &self.paused);
        self.now_us.fetch_max(t, Ordering::SeqCst).max(t)
    }

    /// One read: advances by the tick on the main thread, then returns the value. Returns (value, advanced).
    pub fn read_us(&self, thread: u64) -> (u64, bool) {
        if let Some(t0) = self.live { return (self.follow(t0), thread == self.main_thread); }
        if thread == self.main_thread {
            (self.now_us.fetch_add(self.params.tick_us, Ordering::SeqCst) + self.params.tick_us, true)
        } else {
            (self.now_us.load(Ordering::SeqCst), false)
        }
    }
    /// QueryPerformanceCounter: counts of `QPF` per second.
    pub fn qpc(&self, thread: u64) -> (u64, bool) { self.read_us(thread) }
    /// GetTickCount: milliseconds, wrapping at 2^32 as Win32 does.
    pub fn tick_count(&self, thread: u64) -> (u32, bool) { let (v, a) = self.read_us(thread); ((v / 1000) as u32, a) }
    /// Sleep(ms): advances by ms on the main thread (other threads: no effect), returns at once.
    pub fn sleep(&self, thread: u64, ms: u32) -> bool {
        if let Some(t0) = self.live { std::thread::sleep(std::time::Duration::from_millis(ms as u64)); self.follow(t0); return thread == self.main_thread; }
        if thread != self.main_thread { return false; }
        self.now_us.fetch_add(ms as u64 * 1000, Ordering::SeqCst);
        true
    }
    /// GetLocalTime / GetSystemTime: epoch + clock (a read: it advances like any other main-thread read).
    pub fn local_time(&self, thread: u64) -> (SystemTime, bool) {
        let (v, a) = self.read_us(thread);
        (civil(self.params.epoch_unix_s * 1000 + v / 1000), a)
    }
}

/// Milliseconds since 1970-01-01 UTC as SYSTEMTIME fields (proleptic Gregorian; Howard Hinnant's days_from_civil inverse).
pub fn civil(ms: u64) -> SystemTime {
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    SystemTime {
        year: year as u16, month: month as u16, day_of_week: ((days + 4).rem_euclid(7)) as u16, day: day as u16,
        hour: (rem / 3600) as u16, minute: (rem % 3600 / 60) as u16, second: (rem % 60) as u16, millis: (ms % 1000) as u16,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MAIN: u64 = 7;
    fn ms(n: u64) { std::thread::sleep(std::time::Duration::from_millis(n)); }
    #[test]
    fn the_law_is_never_paused() {
        let c = Clock::new(Params::default(), MAIN);
        assert!(!c.pause() && !c.resume() && !c.is_paused() && c.live_reader().is_none());
        let (a, _) = c.read_us(MAIN); let (b, _) = c.read_us(MAIN);
        assert_eq!(b - a, Params::default().tick_us);   // still advancing per read
    }
    #[test]
    fn live_without_pause_reads_the_old_formula() {
        let c = Clock::live(Params::default(), MAIN);
        let (t0, start) = c.live_epoch().unwrap();
        let before = start + t0.elapsed().as_micros() as u64;
        let (v, _) = c.read_us(MAIN);
        let after = start + t0.elapsed().as_micros() as u64;
        assert!(before <= v && v <= after, "{before} {v} {after}");
        let r = c.live_reader().unwrap();
        let (b2, rv, a2) = (start + t0.elapsed().as_micros() as u64, r.now_us(), start + t0.elapsed().as_micros() as u64);
        assert!(b2 <= rv && rv <= a2);
    }
    #[test]
    fn a_pause_stops_the_clock_and_the_reader_alike() {
        let c = Clock::live(Params::default(), MAIN);
        let r = c.live_reader().unwrap();
        ms(5);
        assert!(c.pause() && c.is_paused() && c.pause());   // a second pause changes nothing
        let (p1, _) = c.read_us(MAIN); let q1 = r.now_us();
        ms(30);
        let (p2, _) = c.read_us(MAIN); let q2 = r.now_us();
        assert!(p2 - p1 < 2_000 && q2 - q1 < 2_000, "{p1} {p2} {q1} {q2}");   // stood still (within a lock's time)
        assert!(p2.abs_diff(q2) < 2_000);
        assert!(c.resume() && !c.resume() && !c.is_paused());
        let (p3, _) = c.read_us(MAIN);
        assert!(p3 >= p2 && p3 - p2 < 5_000, "{p2} {p3}");   // no jump for the pause
        ms(10);
        let (p4, _) = c.read_us(MAIN); let q4 = r.now_us();
        assert!(p4 - p3 >= 10_000 && p4.abs_diff(q4) < 2_000);   // running again, reader agrees
    }

    #[test]
    fn main_thread_reads_advance_by_the_tick() {
        let c = Clock::new(Params::default(), MAIN);
        assert_eq!(c.peek_us(), 1_000_000);
        assert_eq!(c.qpc(MAIN), (1_000_050, true));
        assert_eq!(c.qpc(MAIN), (1_000_100, true));
        assert_eq!(c.tick_count(MAIN), (1_000, true));   // 1_000_150 µs -> 1000 ms
        assert_eq!(c.peek_us(), 1_000_150);
    }

    #[test]
    fn other_threads_do_not_advance() {
        let c = Clock::new(Params::default(), MAIN);
        assert_eq!(c.qpc(99), (1_000_000, false));
        assert_eq!(c.tick_count(99), (1_000, false));
        assert!(!c.sleep(99, 500));
        assert_eq!(c.peek_us(), 1_000_000);
    }

    #[test]
    fn sleep_advances_without_waiting() {
        let c = Clock::new(Params { tick_us: 10, ..Params::default() }, MAIN);
        let t = std::time::Instant::now();
        assert!(c.sleep(MAIN, 2_000));
        assert!(t.elapsed().as_millis() < 100);
        assert_eq!(c.peek_us(), 3_000_000);
        assert_eq!(c.qpc(MAIN).0, 3_000_010);
    }

    #[test]
    fn a_pacer_wait_ends_after_a_fixed_number_of_reads() {
        // a busy-wait until target, as a frame pacer does: the read count depends only on the law
        let c = Clock::new(Params::default(), MAIN);
        let target = c.peek_us() + 33_333;
        let mut reads = 0;
        while c.qpc(MAIN).0 < target { reads += 1; }
        assert_eq!(reads, 33_333 / 50);   // 666 reads stay below the target, the 667th reaches it
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil(0), SystemTime { year: 1970, month: 1, day_of_week: 4, day: 1, hour: 0, minute: 0, second: 0, millis: 0 });
        // 2000-01-01 00:00:00 UTC was a Saturday (6)
        assert_eq!(civil(946_684_800_000), SystemTime { year: 2000, month: 1, day_of_week: 6, day: 1, hour: 0, minute: 0, second: 0, millis: 0 });
        // 2000-02-29 12:34:56.789 (leap day, Tuesday)
        let ms = (946_684_800 + 59 * 86_400 + 12 * 3600 + 34 * 60 + 56) * 1000 + 789;
        assert_eq!(civil(ms), SystemTime { year: 2000, month: 2, day_of_week: 2, day: 29, hour: 12, minute: 34, second: 56, millis: 789 });
    }

    #[test]
    fn local_time_is_epoch_plus_clock() {
        let c = Clock::new(Params::default(), MAIN);
        let (t, adv) = c.local_time(MAIN);
        assert!(adv);
        assert_eq!((t.year, t.month, t.day, t.hour, t.minute, t.second), (2000, 1, 1, 0, 0, 1));
    }

    #[test]
    fn header_names_every_parameter() {
        assert_eq!(Params::default().header(), "a2m-clocklaw v1 qpf=1000000 start_us=1000000 tick_us=50 epoch=946684800");
    }

    #[test]
    fn live_follows_wall_time_and_sleep_waits() {
        let c = Clock::live(Params::default(), 1);
        assert!(c.is_live());
        let (a, adv) = c.read_us(1);
        assert!(adv && a >= Params::default().start_us);
        let t = std::time::Instant::now();
        assert!(c.sleep(1, 20));
        assert!(t.elapsed() >= std::time::Duration::from_millis(20), "live sleep really waits");
        let (b, _) = c.read_us(2);   // any thread sees wall time
        assert!(b >= a + 20_000, "clock followed the sleep: {a} -> {b}");
        let p = c.peek_us();
        assert!(p >= b, "never behind");
        assert!(!Clock::new(Params::default(), 1).is_live());
    }
}
