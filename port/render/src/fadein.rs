//! The same as in the sister port, for reGranwich's draw distance; constants
//! kept (8 / 45 / 2000: both games run 30 ticks per second with the focal 400). Only `on` differs (REGRANWICH_FADE_IN).
//! BBLIT-Remaster fade-in of distant objects (render.c fd_scan / fd_fade, draw distance): a world object (not the
//! sky) that was not drawn in the previous step and appears with every vertex at view depth 2000 or more, at a spot
//! already on screen from the previous step's camera (not revealed by turning), and not in the first 45 steps of a
//! level, appears by 4x4 ordered dither over 8 steps (shown fraction (steps since + alpha) / 8). Near appearances, a
//! camera cut and the level start show at once.
use std::collections::HashMap;

pub const FADE_TICKS: f64 = 8.0;

static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// REGRANWICH_FADE_IN (native_run: Modern on, Original off; render only, nothing in game state or recordings)
pub fn configure(on: bool) { ON.store(on, std::sync::atomic::Ordering::Relaxed); }
pub fn on() -> bool { ON.load(std::sync::atomic::Ordering::Relaxed) }
const FADE_GRACE: u32 = 45;
const FADE_W: f32 = 2000.0;

#[derive(Default, Clone, Copy)]
struct Obj { first: u32, last: u32, distant: bool, inview: bool }

/// Distance fades (reGranwich addition, 2026-12-23): the game switched this object on or off for distance; its shown share runs from
/// `from` at build `start` towards 1 (on) or 0 (off), and turns round where it stands when the switch reverses.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Switch { from: f64, on: bool, start: u32 }
impl Switch { fn level(&self, build: u32, alpha: f64) -> f64 { let d = (build.saturating_sub(self.start) as f64 + alpha) / FADE_TICKS; (if self.on { self.from + d } else { self.from - d }).clamp(0.0, 1.0) } }

#[derive(Default)]
pub struct FadeIn { sw: HashMap<u64, Switch>, tab: HashMap<u64, Obj>, level: Option<u32>, level_build: u32 }

impl FadeIn {
    /// once per step. `verts`: (object, view z) of the step's world, non-sky vertices in draw order; `in_a(i)`: whether
    /// vertex i lies on screen from the previous step's camera (only asked when `test`: a previous camera, no cut).
    /// `cut`: a camera cut with a previous camera (new objects then show at once).
    pub fn scan(&mut self, build: u32, level: u32, test: bool, cut: bool, verts: &[(u64, f32)], in_a: &mut dyn FnMut(usize) -> bool) {
        if self.level != Some(level) { self.level = Some(level); self.level_build = build; }
        let grace = build < self.level_build + FADE_GRACE;
        if self.tab.len() > 2048 { self.tab.retain(|_, o| o.last + FADE_TICKS as u32 >= build); }
        for (i, &(obj, z)) in verts.iter().enumerate() {
            let o = self.tab.entry(obj).or_default();
            if o.last != build {
                // gone for less than a fade: the game blinks it (a character every second step, 4700 to 5020 of rec-full1), no newcomer;
                // a fade it was in runs on (as in the sister port)
                let blink = o.last != 0 && build - o.last < FADE_TICKS as u32;
                if o.last + 1 < build && !blink {   // absent in the previous step: it appears now
                    o.first = build;
                    o.distant = !grace && (o.last != 0 || build > 2);
                    o.inview = !test && !cut;   // no previous camera: as before; a cut: at once
                }
                o.last = build;
            }
            if o.first == build && -z < FADE_W { o.distant = false; }   // one vertex nearer: at once
            if o.first == build && o.distant && !o.inview && test && in_a(i) { o.inview = true; }
        }
    }
    /// Far objects: `obj` is no newcomer in step `build`, only its key is.
    pub fn known(&mut self, build: u32, obj: u64) { if let Some(o) = self.tab.get_mut(&obj) { if o.first == build { o.distant = false; } } }
    /// The game's distance switch of `obj` in step `build` (distance fades). `visible`: what the last step showed of it (1 unless a fade was running).
    pub fn switch(&mut self, build: u32, obj: u64, on: bool) {
        let from = match self.sw.get(&obj) { Some(s) => s.level(build, 0.0), None => if on { 0.0 } else { self.shown(obj, build, 0.0) } };
        self.sw.insert(obj, Switch { from, on, start: build });
    }
    /// is `obj` still on its way out (distance fades)? No once it is gone, turned round or its fade was cleared.
    pub fn going(&self, obj: u64, build: u32) -> bool { self.sw.get(&obj).is_some_and(|s| !s.on && s.level(build, 0.0) > 0.0) }
    /// finished fades go; `all`: a cut, a level load or a surface change ends every one
    pub fn settle(&mut self, build: u32, all: bool) { if all { self.sw.clear(); } else { self.sw.retain(|_, s| (0.0..1.0).contains(&s.level(build, 0.0)) && !(s.level(build, 0.0) == 0.0 && !s.on)); } }
    /// the shown fraction of `obj` in the step `build` at blend factor `alpha` (1 = whole)
    pub fn shown(&self, obj: u64, build: u32, alpha: f64) -> f64 {
        if let Some(s) = self.sw.get(&obj) { return s.level(build, alpha); }
        match self.tab.get(&obj) {
            Some(o) if o.distant && o.inview => ((build - o.first) as f64 / FADE_TICKS + alpha / FADE_TICKS).min(1.0),
            _ => 1.0,
        }
    }
    /// The objects that start a fade in step `build` (diagnostics; reGranwich addition).
    pub fn starting(&self, build: u32) -> Vec<u64> { self.tab.iter().filter(|(_, o)| o.first == build && o.distant && o.inview).map(|(k, _)| *k).collect() }
    /// sixteenths of the pixels to hide for a shown fraction (BBLIT: drawn where the Bayer rank (k + 0.5) / 16 <= f)
    pub fn hide16(f: f64) -> u8 { 16 - ((16.0 * f + 0.5).floor().clamp(0.0, 16.0) as u8) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distance_switch_turns_round() {
        let mut f = FadeIn::default();
        assert_eq!(f.shown(7, 100, 0.0), 1.0);
        f.switch(100, 7, false);
        assert_eq!((f.shown(7, 100, 0.0), f.shown(7, 104, 0.0), f.shown(7, 108, 0.5)), (1.0, 0.5, 0.0));
        assert!(f.going(7, 104) && !f.going(7, 108) && !f.going(8, 100));
        { let mut g = FadeIn::default(); g.switch(100, 7, false); g.settle(108, false); assert!(!g.going(7, 108)); }   // cleared = gone, not visible again
        f.settle(104, false);
        f.switch(104, 7, true);   // back on halfway: from 0.5, not from 0
        assert_eq!((f.shown(7, 104, 0.0), f.shown(7, 106, 0.0), f.shown(7, 108, 0.0)), (0.5, 0.75, 1.0));
        f.settle(108, false); assert!(f.sw.is_empty());
        f.switch(200, 7, false); f.settle(207, false); assert_eq!(f.sw.len(), 1); f.settle(208, false); assert!(f.sw.is_empty());
        f.switch(300, 7, true); assert_eq!(f.shown(7, 300, 0.0), 0.0); f.settle(300, false); assert_eq!(f.sw.len(), 1);
        f.settle(301, true); assert_eq!(f.shown(7, 301, 0.0), 1.0);
    }
    #[test]
    fn distant_new_object_fades() {
        let mut f = FadeIn::default();
        let far = [(1u64, -5000.0f32), (1, -5100.0)];
        let both = [(1u64, -5000.0f32), (2, -3000.0), (3, -500.0)];
        for b in 1..=50 { f.scan(b, 5, true, false, &far, &mut |_| true); }
        assert_eq!(f.shown(1, 50, 0.0), 1.0);           // there since the level start
        f.scan(51, 5, true, false, &both, &mut |_| true);
        assert_eq!(f.shown(2, 51, 0.0), 0.0);           // new, far, already on screen: fades from 0
        assert!((f.shown(2, 51, 0.5) - 1.0 / 16.0).abs() < 1e-9);
        assert_eq!(f.shown(3, 51, 0.0), 1.0);           // new but near: at once
        assert!((f.shown(2, 55, 0.0) - 0.5).abs() < 1e-9);
        assert_eq!(FadeIn::hide16(0.0), 16);
        assert_eq!(FadeIn::hide16(1.0), 0);
        assert_eq!(FadeIn::hide16(0.5), 8);
        // blinking: away for a step, then shown whole at once; away for longer than a fade, it fades in again
        { let mut g = FadeIn::default(); for b in 1..=60 { g.scan(b, 5, true, false, if b == 58 { &[] } else { &far }, &mut |_| true); } assert_eq!(g.shown(1, 59, 0.0), 1.0);
          for b in 61..=75 { g.scan(b, 5, true, false, &[], &mut |_| true); } g.scan(76, 5, true, false, &far, &mut |_| true); assert_eq!(g.shown(1, 76, 0.0), 0.0); }
        // blinking while it still fades in: the fade runs on; and a full table does not forget it
        { let mut g = FadeIn::default(); for b in 1..=50 { g.scan(b, 5, true, false, &[(9, -5000.0)], &mut |_| true); }
          for b in 51..=54 { g.scan(b, 5, true, false, if b % 2 == 1 { &far } else { &[] }, &mut |_| true); } g.scan(55, 5, true, false, &far, &mut |_| true); assert_eq!(g.shown(1, 55, 0.0), 0.5);
          let many: Vec<(u64, f32)> = (100..2300).map(|i| (i, -5000.0)).collect(); for b in 56..=59 { g.scan(b, 5, true, false, &many, &mut |_| true); }
          g.scan(60, 5, true, false, &far, &mut |_| true); assert_eq!(g.shown(1, 60, 0.0), 1.0); }
        // long after its fade-in it goes for distance: out from 1, not from the count of steps since it came
        assert_eq!(f.shown(2, 67, 0.0), 1.0);
        f.switch(67, 2, false); f.settle(68, false);
        assert!(f.going(2, 68)); assert_eq!((f.shown(2, 67, 0.0), f.shown(2, 71, 0.0), f.shown(2, 75, 0.0)), (1.0, 0.5, 0.0));
        // revealed by turning (not on screen from the previous camera): at once
        let mut g = FadeIn::default();
        for b in 1..=50 { g.scan(b, 5, true, false, &far, &mut |_| true); }
        g.scan(51, 5, true, false, &both, &mut |_| false);
        assert_eq!(g.shown(2, 51, 0.0), 1.0);
    }
}
