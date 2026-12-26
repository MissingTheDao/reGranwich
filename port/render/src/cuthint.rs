//! smooth frames camera-cut hint (pure; fed by the game thread once per view build).

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CamTick {
    pub step: u32,            // the game step of this view build
    pub mode: u32,            // camera mode word at the view build
    pub follow_flags: Option<u32>, // follow-camera flags at its entry this window (None: the follow camera did not run)
    pub oneoff: Option<u32>,  // address of a one-off eye writer that ran this window (snap-behind, level load, ...), the first one
    pub obj: Option<u32>,     // the object camera's object this window (None: object camera did not run)
    pub obj_eased: bool,      // the object camera eased this window
    pub eye: [i32; 3],        // eye at the view build (world units)
    pub tgt: [i32; 3],        // target at the view build
    pub rot: f64,             // largest rotation-matrix element change since the previous view build (0..2), 0 when unknown
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HintLimits {
    pub backstop_rot: f64,   // 0.6
    pub gate_rot: f64,       // 0.01: a hint drops a pair only with rotation above this ...
    pub gate_move: f64,      // 16.0: ... or a camera move (max of eye and target move) above this
    pub chase: f64,          // 512.0: follow camera, target move >= this in one window
    pub rest: f64,           // 8.0: object camera "at rest" previous move
    pub from_rest: f64,      // 256.0: object camera move after rest that cuts
    pub obj_abs: f64,        // 2048.0: any object camera move above this cuts
    pub mode_ignore: u32,    // mode bits whose change never cuts (0: none known yet)
    pub ease_bit: u32,       // 0x20: mode bit meaning the fixed eye / target eases
}
impl Default for HintLimits {
    fn default() -> Self {
        Self {
            backstop_rot: 0.6,
            gate_rot: 0.01,
            gate_move: 16.0,
            chase: 512.0,
            rest: 8.0,
            from_rest: 256.0,
            obj_abs: 2048.0,
            mode_ignore: 0,
            ease_bit: 0x20,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cut {
    None,
    /// a named game signal: "start", "gap", "mode <old>-><new> changed <bits>", "flag 0x2000", "oneoff <addr>", "chase", "object <old>-><new>"
    Hint(String),
    /// object-camera discontinuity (scripted camera; the cutscene decision is open): "from-rest <move>" or "abs <move>"
    Scripted(String),
    /// nothing named it; rotation above backstop_rot
    Backstop(f64),
}

#[derive(Default, Debug)]
pub struct CutHint {
    lim: HintLimits,
    prev: Option<CamTick>,
    prev_move: Option<f64>,
}
impl CutHint {
    pub fn new(lim: HintLimits) -> CutHint {
        CutHint { lim, prev: None, prev_move: None }
    }

    /// The cut decision for the pair (previous view, this view); updates the state.
    pub fn next(&mut self, t: CamTick) -> Cut {
        let prev = self.prev.replace(t);
        let cut = match prev { None => Cut::Hint("start".into()), Some(p) => self.decide(&p, &t) };
        // history: rule 4's previous move survives only an uncut pair
        self.prev_move = match (&cut, prev) { (Cut::None, Some(p)) => Some(Self::moves(&p, &t).0), _ => None };
        cut
    }

    /// (max of eye and target move, target move), euclidean world units
    fn moves(p: &CamTick, t: &CamTick) -> (f64, f64) {
        let d = |a: &[i32; 3], b: &[i32; 3]| a.iter().zip(b).map(|(x, y)| (*x as f64 - *y as f64).powi(2)).sum::<f64>().sqrt();
        let (e, g) = (d(&p.eye, &t.eye), d(&p.tgt, &t.tgt));
        (e.max(g), g)
    }

    fn decide(&self, p: &CamTick, t: &CamTick) -> Cut {
        let l = &self.lim;
        if t.step != p.step.wrapping_add(1) { return Cut::Hint("gap".into()); }
        let (mv, tgt_mv) = Self::moves(p, t);
        let moved = t.rot > l.gate_rot || mv > l.gate_move;
        if moved {
            // a: any mode change, except 0x40 clearing alone and an eased switch of the fixed eye / target
            let ch = (p.mode ^ t.mode) & !l.mode_ignore;
            let only_40_cleared = ch == 0x40 && p.mode & 0x40 != 0 && t.mode & 0x40 == 0;
            let eased_fixed = t.mode & l.ease_bit != 0 && ch & !(0x400 | 0x800 | l.ease_bit) == 0;
            if ch != 0 && !only_40_cleared && !eased_fixed {
                return Cut::Hint(format!("mode {:#x}->{:#x} changed {:#x}", p.mode, t.mode, ch));
            }
            // b
            // the flag is a level (it stays set for some ticks): only its first appearance cuts (live run blend4)
            if t.follow_flags.is_some_and(|f| f & 0x2000 != 0) && !p.follow_flags.is_some_and(|f| f & 0x2000 != 0) { return Cut::Hint("flag 0x2000".into()); }
            // c
            if let Some(a) = t.oneoff { return Cut::Hint(format!("oneoff {a:#x}")); }
            // d: another camera object, or a switch between the object camera and the follow camera
            let switched = match (p.obj, t.obj) {
                (Some(a), Some(b)) => a != b,
                (Some(_), None) => t.follow_flags.is_some(),
                (None, Some(_)) => p.follow_flags.is_some(),
                (None, None) => false,
            };
            if switched { return Cut::Hint(format!("object {:?}->{:?}", p.obj, t.obj)); }
            // e
            if t.follow_flags.is_some() && tgt_mv >= l.chase { return Cut::Hint("chase".into()); }
        }
        if t.obj.is_some() && !t.obj_eased {
            if mv > l.obj_abs { return Cut::Scripted(format!("abs {mv:.0}")); }
            if self.prev_move.is_some_and(|pm| pm <= l.rest) && mv > l.from_rest { return Cut::Scripted(format!("from-rest {mv:.0}")); }
        }
        if t.rot > l.backstop_rot { return Cut::Backstop(t.rot); }
        Cut::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tick(step: u32) -> CamTick { CamTick { step, follow_flags: Some(0x280), ..Default::default() } }
    fn obj(step: u32, o: u32, x: i32) -> CamTick { CamTick { step, mode: 0x150, obj: Some(o), eye: [x, 0, 0], tgt: [x, 0, 0], ..Default::default() } }
    fn primed(t: CamTick) -> CutHint { let mut h = CutHint::new(HintLimits::default()); assert_eq!(h.next(t), Cut::Hint("start".into())); h }

    #[test]
    fn start_and_smooth() {
        let mut h = primed(tick(1));
        assert_eq!(h.next(CamTick { rot: 0.27, eye: [150, 0, 0], ..tick(2) }), Cut::None);
    }

    #[test]
    fn gap() { let mut h = primed(tick(1)); assert_eq!(h.next(tick(3)), Cut::Hint("gap".into())); }

    #[test]
    fn mode_change_needs_motion() {
        let mut h = primed(CamTick { mode: 0x10, ..tick(1) });
        let c = h.next(CamTick { mode: 0x1cc18, rot: 0.9, eye: [2000, 0, 0], ..tick(2) });
        assert!(matches!(&c, Cut::Hint(s) if s.starts_with("mode 0x10->0x1cc18")), "{c:?}");
        let mut h = primed(CamTick { mode: 0x10, ..tick(1) });
        assert_eq!(h.next(CamTick { mode: 0x1cc18, ..tick(2) }), Cut::None);
    }

    #[test]
    fn mode_40_clearing_and_eased_fixed() {
        let mut h = primed(CamTick { mode: 0x150, ..tick(1) });
        assert_eq!(h.next(CamTick { mode: 0x110, rot: 0.05, ..tick(2) }), Cut::None);
        let mut h = primed(CamTick { mode: 0x0, ..tick(1) });
        assert_eq!(h.next(CamTick { mode: 0x420, rot: 0.05, eye: [100, 0, 0], ..tick(2) }), Cut::None);
    }

    #[test]
    fn flag_oneoff_chase() {
        let mut h = primed(tick(1));
        assert_eq!(h.next(CamTick { follow_flags: Some(0x2280), rot: 0.5, ..tick(2) }), Cut::Hint("flag 0x2000".into()));
        assert_eq!(h.next(CamTick { follow_flags: Some(0x2280), rot: 0.005, eye: [30, 0, 0], ..tick(3) }), Cut::None);
        let mut h = primed(tick(1));
        assert_eq!(h.next(CamTick { oneoff: Some(0x437180), eye: [500, 0, 0], ..tick(2) }), Cut::Hint("oneoff 0x437180".into()));
        let mut h = primed(tick(1));
        assert_eq!(h.next(CamTick { tgt: [600, 0, 0], ..tick(2) }), Cut::Hint("chase".into()));
    }

    #[test]
    fn object_change() {
        let mut h = primed(obj(1, 0x10, 0));
        let c = h.next(CamTick { rot: 0.2, ..obj(2, 0x20, 0) });
        assert!(matches!(&c, Cut::Hint(s) if s.starts_with("object")), "{c:?}");
    }

    #[test]
    fn scripted_from_rest_abs_and_reset() {
        let mut h = primed(obj(1, 0x10, 0));
        assert_eq!(h.next(obj(2, 0x10, 2)), Cut::None);
        assert_eq!(h.next(obj(3, 0x10, 413)), Cut::Scripted("from-rest 411".into()));
        let mut h = primed(obj(1, 0x10, 0));
        assert_eq!(h.next(obj(2, 0x10, 3000)), Cut::Scripted("abs 3000".into()));
        // reset: A moves 2, B a mode change with motion (hint), C moves 300 -> no from-rest (history reset by B)
        let mut h = primed(obj(1, 0x10, 0));
        assert_eq!(h.next(obj(2, 0x10, 2)), Cut::None);
        let c = h.next(CamTick { mode: 0x2150, rot: 0.3, ..obj(3, 0x10, 2) });
        assert!(matches!(c, Cut::Hint(_)), "{c:?}");
        assert_eq!(h.next(CamTick { mode: 0x2150, ..obj(4, 0x10, 302) }), Cut::None);
    }

    #[test]
    fn backstop() {
        let mut h = primed(tick(1));
        assert_eq!(h.next(CamTick { rot: 0.7, eye: [10, 0, 0], ..tick(2) }), Cut::Backstop(0.7));
    }
}
