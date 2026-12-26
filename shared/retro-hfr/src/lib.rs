//! retro-hfr: display pacing and blend-factor rules for fixed-tick games drawn at the display's rate (game-agnostic).
//! The rules come from reNowhere's play binary, itself after BBLIT's pacer.c.

/// The display's vblank period and phase, measured from present (swap) return times in seconds.
#[derive(Default, Clone, Debug)]
pub struct VbGrid {
    prev: f64,
    period: f64,
    grid: f64,
    cap: Vec<f64>,
    rej: u32,
    miss: u32,
    missed: u32,
}

impl VbGrid {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one swap-return time (seconds, monotonic). Port of `swapped` without the RTLOG print.
    pub fn swapped(&mut self, t: f64) {
        let dt = t - self.prev;
        self.prev = t;
        if self.period <= 0.0 {
            if !(0.002..=0.040).contains(&dt) {
                return;
            }
            self.cap.push(dt);
            if self.cap.len() < 16 {
                return;
            }
            let mn = self.cap.iter().cloned().fold(f64::MAX, f64::min);
            let low: Vec<f64> = self.cap.iter().cloned().filter(|&d| d <= mn * 23.0 / 20.0).collect();
            self.cap.clear();
            if low.len() < 6 {
                return;
            }
            self.period = low.iter().sum::<f64>() / low.len() as f64;
            self.grid = 0.0;
            self.rej = 0;
            return;
        }
        // BBLIT M4g: a frame shown a vblank late (pacer.c 67)
        if dt > self.period * 23.0 / 20.0 && dt < self.period * 4.0 {
            self.missed += 1;
        }
        if dt < self.period / 2.0 || dt > self.period * 8.0 / 5.0 {
            self.rej += 1;
            if self.rej >= 120 {
                let missed = self.missed;
                *self = VbGrid {
                    prev: t,
                    missed,
                    ..Default::default()
                };
            }
            return;
        }
        self.rej = 0;
        self.period += (dt - self.period) / 16.0;
        let p = self.period;
        if self.grid <= 0.0 {
            self.grid = t;
            return;
        }
        let n = ((t - self.grid) / p + 0.5).floor();
        let e = t - (self.grid + n * p);
        if e.abs() < p / 4.0 {
            self.grid += n * p + e / 8.0;
            self.miss = 0;
        } else {
            self.miss += 1;
            if self.miss >= 8 {
                self.grid = t;
                self.miss = 0;
            }
        }
    }

    /// Port of `display_time`.
    pub fn display_time(&self, t: f64) -> f64 {
        if self.period <= 0.0 || self.grid <= 0.0 {
            return t;
        }
        let x = t + 0.001 - self.grid;
        if x <= -self.period || x >= 8.0 * self.period {
            return t;
        }
        self.grid + ((x / self.period).floor() + 1.0) * self.period
    }

    /// The measured period in seconds (0.0 while measuring).
    pub fn period(&self) -> f64 {
        self.period
    }

    /// Frames shown a vblank late since the last call; resets the counter.
    pub fn take_missed(&mut self) -> u32 {
        let missed = self.missed;
        self.missed = 0;
        missed
    }
}

/// Port of pace_until: sleep to 0.5 ms before `t` when more than 0.5 ms remain, then spin.
pub fn pace_until(t: std::time::Instant) {
    let now = std::time::Instant::now();
    if t > now {
        let remain = t - now;
        if remain > std::time::Duration::from_micros(500) {
            std::thread::sleep(remain - std::time::Duration::from_micros(500));
        }
    }
    while std::time::Instant::now() < t {
        std::hint::spin_loop();
    }
}

/// The presentation rate: `fps` > 0 that rate, 0 the display's rate; outside tick_hz..=500 it is 60; `fps` < 0 the
/// display's rate rounded down to a multiple of the game's tick rate `tick_hz` (reNowhere / Lost in Time: 30).
pub fn pacer_hz(fps: i32, display: i32, tick_hz: i32) -> i32 {
    let tick_hz = tick_hz.max(1);
    let mut hz = if fps > 0 { fps } else { 0 };
    if hz <= 0 {
        hz = display;
    }
    if !(tick_hz..=500).contains(&hz) {
        hz = 60;
    }
    if fps < 0 {
        hz = hz / tick_hz * tick_hz;
    }
    hz
}

/// The pair and extrapolation limits (reNowhere's tuning for Lost in Time as the defaults).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// a pair is dropped when its ticks are more than this many tick lengths apart (reNowhere: 3)
    pub max_gap_ticks: f64,
    /// ... or less than this many apart (reNowhere: 0.25)
    pub min_gap_ticks: f64,
    /// the largest blend factor (extrapolation past tick B; reNowhere: 1.3)
    pub amax: f64,
}
impl Default for Limits { fn default() -> Self { Limits { max_gap_ticks: 3.0, min_gap_ticks: 0.25, amax: 1.3 } } }

/// One published game tick: its publish time (seconds, same clock as VbGrid), its build (tick) counter and its
/// level-load generation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tick {
    pub time: f64,
    pub build: u32,
    pub generation: u32,
}

/// The pair rule from alpha.rs: false without both ticks, across a generation change, or when the ticks are more than
/// `lim.max_gap_ticks` or less than `lim.min_gap_ticks` tick lengths apart (`tick` = the tick length in seconds).
pub fn pair_ok(a: Option<Tick>, b: Option<Tick>, tick: f64, lim: &Limits) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            a.generation == b.generation
                && b.time - a.time <= lim.max_gap_ticks * tick
                && b.time - a.time >= lim.min_gap_ticks * tick
        }
        _ => false,
    }
}

/// The blend factor from alpha.rs: ((t_display - tb) / (tb - ta)).clamp(0, amax) as f32 when the pair is ok, else 1.0.
pub fn blend_alpha(pair_ok: bool, t_display: f64, tb: f64, ta: f64, amax: f64) -> f32 {
    if !pair_ok {
        1.0
    } else {
        ((t_display - tb) / (tb - ta)).clamp(0.0, amax) as f32
    }
}

/// The "shown time never goes back" floor from alpha.rs (the `shown_last` logic), as a small state machine.
#[derive(Default, Clone, Debug)]
pub struct ShownFloor {
    last: Option<(u32, f32)>,
}

impl ShownFloor {
    /// Apply the floor to `alpha` for tick build `build` (`pair_ok` as computed), with the cap `amax`; returns the alpha
    /// to use and updates the state exactly as alpha.rs does (reset when there is no pair).
    pub fn apply(&mut self, pair_ok: bool, build: u32, alpha: f32, amax: f32) -> f32 {
        if !pair_ok { self.last = None; return alpha; }
        let mut alpha = alpha;
        if let Some((lb, la)) = self.last {
            if build != lb {
                let floor = (la - build.wrapping_sub(lb) as f32).max(0.0);
                if alpha < floor { alpha = floor.min(amax); }
            } else if alpha < la {
                alpha = la;
            }
        }
        self.last = Some((build, alpha));
        alpha
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pacer_hz() {
        assert_eq!(pacer_hz(0, 144, 30), 144);
        assert_eq!(pacer_hz(0, 20, 30), 60);
        assert_eq!(pacer_hz(-1, 144, 30), 120);
        assert_eq!(pacer_hz(-1, 144, 25), 125, "another tick rate");
        assert_eq!(pacer_hz(75, 0, 30), 75);
        assert_eq!(pacer_hz(600, 0, 30), 60);
    }

    #[test]
    fn test_vb_grid() {
        let mut vbg = VbGrid::new();
        let period = 1.0 / 60.0;
        let t0 = 10.0;
        for i in 0..40 { vbg.swapped(t0 + i as f64 * period); }
        assert!((vbg.period() - period).abs() < 1e-6, "period {}", vbg.period());
        // a time inside the grid's window: the next grid point after t + 1 ms
        let t = t0 + 39.0 * period + 0.2 * period;
        let d = vbg.display_time(t);
        assert!(d >= t + 0.001 && d < t + 0.001 + period + 1e-9, "display {d} for {t}");
        let k = (d - t0) / period;
        assert!((k - k.round()).abs() < 1e-3, "on the grid: {k}");
        // without a measured period the time comes back unchanged
        assert_eq!(VbGrid::new().display_time(3.0), 3.0);
    }

    #[test]
    fn test_pair_ok() {
        let tick = 1.0 / 30.0;
        let at = |time: f64, generation: u32| Some(Tick { time, build: 0, generation });
        const L: Limits = Limits { max_gap_ticks: 3.0, min_gap_ticks: 0.25, amax: 1.3 };
        assert_eq!(Limits::default(), L);
        assert!(pair_ok(at(0.0, 0), at(4.0 * tick, 0), tick, &Limits { max_gap_ticks: 5.0, ..L }), "a wider limit");
        assert!(pair_ok(at(0.0, 0), at(tick, 0), tick, &L));
        assert!(!pair_ok(at(0.0, 0), at(tick, 1), tick, &L), "across a level load");
        assert!(!pair_ok(at(0.0, 0), at(4.0 * tick, 0), tick, &L), "over 3 ticks apart");
        assert!(!pair_ok(at(0.0, 0), at(0.2 * tick, 0), tick, &L), "under a quarter tick apart");
        assert!(!pair_ok(None, at(tick, 0), tick, &L));
    }

    #[test]
    fn test_blend_alpha() {
        // tb = 0.10, ta = 0.05 (gap 0.05): display 0.125 -> 0.5; past amax -> amax; before tb -> 0; no pair -> 1
        assert!((blend_alpha(true, 0.125, 0.10, 0.05, 1.3) - 0.5).abs() < 1e-6);
        assert_eq!(blend_alpha(true, 0.30, 0.10, 0.05, 1.3), 1.3);
        assert_eq!(blend_alpha(true, 0.05, 0.10, 0.05, 1.3), 0.0);
        assert_eq!(blend_alpha(false, 0.125, 0.10, 0.05, 1.3), 1.0);
    }

    #[test]
    fn test_shown_floor() {
        let mut f = ShownFloor::default();
        assert_eq!(f.apply(true, 1, 0.9, 1.3), 0.9);
        assert_eq!(f.apply(true, 1, 0.7, 1.3), 0.9, "same build: never back");
        assert_eq!(f.apply(true, 1, 1.0, 1.3), 1.0);
        // next build: floor = 1.0 - 1 = 0.0, so a small alpha stands
        assert_eq!(f.apply(true, 2, 0.1, 1.3), 0.1);
        // a build shown at 1.2, then the next build at 0.1: floor 0.2 lifts it
        assert_eq!(f.apply(true, 2, 1.2, 1.3), 1.2);
        assert!((f.apply(true, 3, 0.1, 1.3) - 0.2).abs() < 1e-6);
        // no pair resets the floor
        assert_eq!(f.apply(false, 3, 0.0, 1.3), 0.0);
        assert_eq!(f.apply(true, 3, 0.05, 1.3), 0.05);
    }
}
