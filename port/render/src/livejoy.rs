//! Live gamepad as a DirectInput joystick. The game's own joystick path reads a DIJOYSTATE (X / Y and 32 buttons) after
//! setting the axis range and dead zone; this module answers it from a gamepad reading as a DirectInput driver would.
//! Stick and d-pad drive X / Y; the buttons sit where the game's default joystick bindings (config identity, its pad
//! bit table) put Cross / Square / Circle / L1 / R1 / Triangle / L2 / R2 for a positional (Xbox-layout) pad.
//! Game-agnostic.

/// One gamepad reading (SDL3 gamepad units): axes = left X, left Y (+down), right X, right Y, left trigger, right
/// trigger; sticks -32768..=32767, triggers 0..=32767. buttons in SDL order: 0 south, 1 east, 2 west, 3 north, 4 back,
/// 5 guide, 6 start, 7 left stick, 8 right stick, 9 left shoulder, 10 right shoulder, 11-14 d-pad up / down / left / right.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reading { pub axes: [i16; 6], pub buttons: [bool; 15] }

/// Short presses: a press that is over before the game reads its pad again still counts for that one read (the game reads 30 times a second; the
/// press comes from the pad's events, `retro_sdl` `Pads::pressed`). REGRANWICH_PAD_LATCH, Modern on, Original off.
#[derive(Clone, Copy, Debug, Default)]
pub struct Latch { pub on: bool, bits: u32, until_us: u64 }
impl Latch {
    pub const OFF: Latch = Latch { on: false, bits: 0, until_us: 0 };
    /// where the game does not read its pad (loading, a film) a press is forgotten after this
    const KEEP_US: u64 = 100_000;
    pub fn from_env(v: Option<&str>, preset: &str) -> Result<bool, String> {
        match v.map(|x| x.to_ascii_lowercase()).as_deref() { None => Ok(preset == "modern"), Some("on" | "1") => Ok(true), Some("off" | "0") => Ok(false), Some(x) => Err(format!("REGRANWICH_PAD_LATCH={x}: on or off")) }
    }
    /// at every poll: `pressed` = bit n for button n, 15 / 16 for the triggers
    pub fn feed(&mut self, rd: &mut Option<Reading>, pressed: u32, now_us: u64) {
        if !self.on { return; }
        if pressed != 0 { self.bits |= pressed; self.until_us = now_us + Self::KEEP_US; }
        if rd.is_none() || now_us > self.until_us { self.bits = 0; }
        let Some(r) = rd.as_mut() else { return };
        for (n, b) in r.buttons.iter_mut().enumerate() { *b |= self.bits & 1 << n != 0; }
        for (n, a) in [(15, 4), (16, 5)] { if self.bits & 1 << n != 0 { r.axes[a] = r.axes[a].max(i16::MAX); } }
    }
    /// the game has read its pad
    pub fn read(&mut self) { self.bits = 0; }
}

/// The host word the DirectInput init's refpatch reads (0x40ee50): non-zero = skip the original's NT joystick refusal.
/// A zero word in the exe's .rdata padding (read-only, never in the state dumps): gates and oracles see 0.
pub const GAMEPAD_WORD: u32 = 0x483ff4;
/// The game's own pause (its main loop 0x4014c0): 0 = it plays, 1 = the pause menu is up, 2 = it goes on with the next step. Set on every page of the menu. Until 2026-12-29 the panels'
/// byte 0x4d24a4 was read here, which the menu clears on some of its pages: B did nothing in the level tips and the last question before leaving. In the drum, dance and Viking sequence
/// games and in races the level locks the pause menu, so this stays 0 and B is a button of the game like any other.
pub const PAUSED: u32 = 0x4d24a9;
pub fn menu_open(paused: u8) -> bool { paused != 0 }
/// B backs in menus (pad menu keys, Modern): with the option on and the pause menu up (`menu_open`), B sends F4 (the game's
/// back, which counts as Triangle) and not its own button; otherwise B stays the game's Circle.
/// The press that closes the menu belongs to the menu until B is let go: `held` = what this returned second at the last poll (the game took
/// the rest of that press for its Circle, 2026-12-28). Returns (send F4, suppress B's own button).
pub fn menu_back(on: bool, paused: u8, b: bool, held: bool) -> (bool, bool) {
    let back = on && b && menu_open(paused);
    (back, back || (held && b))
}
/// DirectInput's code for an unplugged device (0x80040209).
pub const DIERR_UNPLUGGED: u32 = 0x8004_0209;
/// The live joystick's read answers "unplugged" while it is offered and no pad is connected (pad hotplug).
pub fn unplugged(offered: bool, reading: bool) -> bool { offered && !reading }
pub const DIPROP_RANGE: u32 = 4;
pub const DIPROP_DEADZONE: u32 = 5;
pub const JOYSTATE_BYTES: usize = 0x50;

/// DirectInput button index <- gamepad button (SDL order); 6 / 7 are the triggers (below).
pub const BUTTONS: [(usize, usize); 10] = [(0, 0), (1, 2), (2, 1), (3, 9), (4, 10), (5, 3), (8, 4), (9, 6), (10, 7), (11, 8)];
const TRIGGER_DOWN: i16 = 16384;

/// controller glyphs: the pad control a prompt's key stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadControl { Button(usize), LeftTrigger, RightTrigger, DpadUp, DpadDown, DpadLeft, DpadRight }

/// The pad control for a pad-record bit (byte 2 or 3, bit mask) the prompt's key slot sets: directions (byte 2 0x10 up,
/// 0x40 down, 0x80 left, 0x20 right) are the d-pad; byte 3 bits go through the game's joystick slots (`slot_bits[j]`
/// = word 0x488704 + 2j, `slot_buttons[j]` = DI button byte 0x639b80 + j) to a DirectInput button, then to the pad's
/// button (BUTTONS; DI 6 / 7 are the triggers). `start_esc`: byte 2 0x08 (Esc / Start) is the Start button. None = no
/// pad control (the prompt keeps its key name).
pub fn pad_control(byte: u8, bit: u8, slot_buttons: &[u8; 12], slot_bits: &[u16; 12], start_esc: bool) -> Option<PadControl> {
    match (byte, bit) {
        (2, 0x10) => return Some(PadControl::DpadUp),
        (2, 0x40) => return Some(PadControl::DpadDown),
        (2, 0x80) => return Some(PadControl::DpadLeft),
        (2, 0x20) => return Some(PadControl::DpadRight),
        (2, 0x08) => return start_esc.then_some(PadControl::Button(6)),
        (3, b) if b != 0 => {
            let j = (0..10).find(|&j| slot_bits[j] < 0x100 && slot_bits[j] as u8 == b)?;
            let di = slot_buttons[j] as usize;
            return match di {
                6 => Some(PadControl::LeftTrigger),
                7 => Some(PadControl::RightTrigger),
                _ => BUTTONS.iter().find(|(d, _)| *d == di).map(|(_, sdl)| PadControl::Button(*sdl)),
            };
        }
        _ => None,
    }
}

/// A radial stick map (gamepad, Modern): the stick's magnitude past a small
/// radial dead zone goes straight into the game's own active band per axis, keeping the direction. Band values are in
/// the game's DIPROP_RANGE units (the host knows its game: reGranwich's analogue path starts at +50 / -52 of -127..128).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Radial {
    /// radial dead zone and saturation, fractions of the stick's throw (0.15 / 0.95)
    pub inner: f64, pub outer: f64,
    /// the first axis value the game counts as moved, and the axis extreme, per side
    pub pos_start: i32, pub pos_max: i32, pub neg_start: i32, pub neg_max: i32,
    /// a component below this fraction of the band stays centred (the game's analogue path also sets a digital direction
    /// bit for any value outside its dead band)
    pub min_frac: f64,
}
impl Radial {
    /// (x, y) stick in -1..1 (SDL units / 32767) -> axis values in the game's range
    pub fn map(&self, x: f64, y: f64) -> (i32, i32) {
        let r = (x * x + y * y).sqrt();
        if r <= 0.0 { return (0, 0); }
        let m = ((r - self.inner) / (self.outer - self.inner).max(1e-9)).clamp(0.0, 1.0);
        let axis = |c: f64| -> i32 {
            let f = m * (c / r).abs();
            if f < self.min_frac || f <= 0.0 { return 0; }
            if c > 0.0 { self.pos_start + (f * (self.pos_max - self.pos_start) as f64).round() as i32 }
            else { self.neg_start - (f * (self.neg_start - self.neg_max) as f64).round() as i32 }
        };
        (axis(x), axis(y))
    }
}

#[derive(Clone, Debug)]
pub struct LiveJoy {
    /// per axis (X, Y): lMin, lMax, dead zone (0..=10000)
    range: [(i32, i32); 2],
    dead: [u32; 2],
    /// right stick turns the camera (gamepad, Modern): past half deflection right / left it holds the joystick
    /// buttons the triggers hold (6 = L2, 7 = R2: the game's camera turn, keyboard D / F)
    pub right_stick_camera: bool,
    /// false: pushed right, the view turns right (L2, "camera left": the camera moves left round the figure); true: the other way round
    pub right_stick_reversed: bool,
    /// Modern: the radial stick map; when set, the game's DIPROP_DEADZONE request is not applied to the stick
    pub radial: Option<Radial>,
}

impl Default for LiveJoy { fn default() -> Self { Self::new() } }

impl LiveJoy {
    /// DirectInput's defaults: range 0..=65535, no dead zone.
    pub fn new() -> LiveJoy { LiveJoy { range: [(0, 65535); 2], dead: [0; 2], right_stick_camera: false, right_stick_reversed: false, radial: None } }

    /// SetProperty(prop, header {obj, how}, a, b): RANGE a = lMin, b = lMax; DEADZONE a = 0..=10000. how 0 (device) =
    /// both axes; how 1 (by offset): obj 0 = X, 4 = Y. Anything else is not stored (false).
    pub fn set_property(&mut self, prop: u32, obj: u32, how: u32, a: i32, b: i32) -> bool {
        let axes: &[usize] = match (how, obj) { (0, 0) => &[0, 1], (1, 0) => &[0], (1, 4) => &[1], _ => return false };
        match prop {
            DIPROP_RANGE if a <= b => { for &i in axes { self.range[i] = (a, b); } true }
            DIPROP_DEADZONE => { for &i in axes { self.dead[i] = a.clamp(0, 10000) as u32; } true }
            _ => false,
        }
    }

    fn axis(&self, i: usize, raw: f64) -> i32 {
        let d = self.dead[i] as f64 / 10000.0;
        let mut v = raw.clamp(-1.0, 1.0);
        v = if d >= 1.0 || v.abs() < d { 0.0 } else { v.signum() * (v.abs() - d) / (1.0 - d) };
        let (lo, hi) = self.range[i];
        let out = lo as i64 + ((v + 1.0) / 2.0 * (hi as i64 - lo as i64) as f64).floor() as i64;
        out.clamp(lo as i64, hi as i64) as i32
    }

    /// The DIJOYSTATE for a reading (None = no pad connected: centred, nothing pressed).
    pub fn state(&self, r: Option<&Reading>) -> [u8; JOYSTATE_BYTES] {
        let mut s = [0u8; JOYSTATE_BYTES];
        let rd = r.copied().unwrap_or_default();
        let dpad = |neg: usize, pos: usize| match (rd.buttons[neg], rd.buttons[pos]) { (true, false) => Some(-1.0), (false, true) => Some(1.0), (true, true) => Some(0.0), _ => None };
        let (dx, dy) = (dpad(13, 14), dpad(11, 12));
        let x = dx.unwrap_or(rd.axes[0] as f64 / 32767.0);
        let y = dy.unwrap_or(rd.axes[1] as f64 / 32767.0);
        let (mut ax, mut ay) = (self.axis(0, x), self.axis(1, y));
        // Modern radial map for the stick (a held d-pad direction keeps today's path for its axis)
        if let Some(rm) = self.radial {
            let (rx, ry) = rm.map(rd.axes[0] as f64 / 32767.0, rd.axes[1] as f64 / 32767.0);
            if dx.is_none() { ax = rx.clamp(self.range[0].0, self.range[0].1); }
            if dy.is_none() { ay = ry.clamp(self.range[1].0, self.range[1].1); }
        }
        s[0..4].copy_from_slice(&ax.to_le_bytes());
        s[4..8].copy_from_slice(&ay.to_le_bytes());
        s[0x20..0x30].fill(0xff);
        if r.is_some() {
            for (di, sdl) in BUTTONS { if rd.buttons[sdl] { s[0x30 + di] = 0x80; } }
            if rd.axes[4] > TRIGGER_DOWN { s[0x36] = 0x80; }
            if rd.axes[5] > TRIGGER_DOWN { s[0x37] = 0x80; }
            if self.right_stick_camera && rd.axes[2].unsigned_abs() as i32 > TRIGGER_DOWN as i32 { s[if (rd.axes[2] > 0) != self.right_stick_reversed { 0x36 } else { 0x37 }] = 0x80; }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_press_counts_for_one_read() {
        let up = Reading::default(); let j = LiveJoy::new();
        let jump = |r: &Option<Reading>| j.state(r.as_ref())[0x30] != 0;
        let mut l = Latch { on: true, ..Default::default() };
        let mut r = Some(up); l.feed(&mut r, 1 | 1 << 16, 1000); assert!(jump(&r) && r.unwrap().axes[5] == i16::MAX);
        let mut r = Some(up); l.feed(&mut r, 0, 9000); assert!(jump(&r), "held until the game reads");
        l.read(); let mut r = Some(up); l.feed(&mut r, 0, 12_000); assert!(!jump(&r) && r == Some(up), "one read only");
        let mut r = Some(up); l.feed(&mut r, 1, 20_000); let mut r2 = Some(up); l.feed(&mut r2, 0, 130_000); assert!(jump(&r) && !jump(&r2), "not read: forgotten");
        l.feed(&mut Some(up), 1, 140_000); l.feed(&mut None, 0, 141_000); let mut r = Some(up); l.feed(&mut r, 0, 142_000); assert!(!jump(&r), "unplugged: forgotten");
        let mut off = Latch::default(); let mut r = Some(up); off.feed(&mut r, 1, 0); assert_eq!(r, Some(up));
        assert_eq!((Latch::from_env(None, "modern"), Latch::from_env(None, "original"), Latch::from_env(Some("on"), "original")), (Ok(true), Ok(false), Ok(true)));
    }
    #[test]
    fn hotplug_answers() {
        assert!(unplugged(true, false));    // offered, no pad: DIERR_UNPLUGGED (keyboard path that tick)
        assert!(!unplugged(true, true));    // offered, pad connected: the pad state
        assert!(!unplugged(false, false));  // not offered (REGRANWICH_GAMEPAD=0, headless): as before
        assert_eq!(DIERR_UNPLUGGED as i32, -0x7ffb_fdf7);
    }
    fn game() -> LiveJoy {
        // the game's setup 0x40ecd0: range -127..128 and dead zone 2000, per axis by offset
        let mut j = LiveJoy::new();
        for obj in [0, 4] { assert!(j.set_property(DIPROP_RANGE, obj, 1, -127, 128)); assert!(j.set_property(DIPROP_DEADZONE, obj, 1, 2000, 0)); }
        j
    }
    fn xy(s: &[u8; JOYSTATE_BYTES]) -> (i32, i32) { (i32::from_le_bytes(s[0..4].try_into().unwrap()), i32::from_le_bytes(s[4..8].try_into().unwrap())) }
    fn rd(axes: [i16; 6], pressed: &[usize]) -> Reading { let mut r = Reading { axes, buttons: [false; 15] }; for &b in pressed { r.buttons[b] = true; } r }

    #[test]
    fn axes_in_the_game_range() {
        let j = game();
        assert_eq!(xy(&j.state(Some(&rd([0; 6], &[])))), (0, 0));
        assert_eq!(xy(&j.state(Some(&rd([-32768, 32767, 0, 0, 0, 0], &[])))), (-127, 128));
        assert_eq!(xy(&j.state(Some(&rd([6000, -6000, 0, 0, 0, 0], &[])))), (0, 0));   // inside the 20 % dead zone
        let (x, _) = xy(&j.state(Some(&rd([24576, 0, 0, 0, 0, 0], &[])))); // 0.75 -> (0.75-0.2)/0.8 = 0.6875
        assert_eq!(x, (-127.0f64 + (1.6875 / 2.0 * 255.0f64).floor()) as i32);
        assert_eq!(xy(&j.state(None)), (0, 0));
    }

    #[test]
    fn dpad_overrides_the_stick() {
        let j = game();
        assert_eq!(xy(&j.state(Some(&rd([-32768, 0, 0, 0, 0, 0], &[14])))), (128, 0));
        assert_eq!(xy(&j.state(Some(&rd([-32768, 0, 0, 0, 0, 0], &[13, 14])))), (0, 0));
        assert_eq!(xy(&j.state(Some(&rd([0; 6], &[11])))), (0, -127));
    }

    #[test]
    fn buttons_and_povs() {
        let j = game();
        let s = j.state(Some(&rd([0, 0, 0, 0, 20000, 100], &[0, 1, 2, 3, 9, 10, 4, 6, 5])));
        let down: Vec<usize> = (0..32).filter(|&i| s[0x30 + i] == 0x80).collect();
        assert_eq!(down, vec![0, 1, 2, 3, 4, 5, 6, 8, 9]);   // guide (5) unmapped, right trigger below the threshold
        assert!(s[0x20..0x30].iter().all(|&b| b == 0xff));
        assert!(j.state(None)[0x30..].iter().all(|&b| b == 0));
    }

    #[test]
    fn right_stick_camera() {
        let mut j = game();
        let s = j.state(Some(&rd([0, 0, -30000, 0, 0, 0], &[])));
        assert_eq!(s[0x36], 0, "off by default");
        j.right_stick_camera = true;
        let both = |j: &LiveJoy, x| { let s = j.state(Some(&rd([0, 0, x, 0, 0, 0], &[]))); (s[0x36], s[0x37]) };
        assert_eq!((both(&j, -30000), both(&j, 30000), both(&j, i16::MIN)), ((0, 0x80), (0x80, 0), (0, 0x80)));
        j.right_stick_reversed = true; assert_eq!((both(&j, -30000), both(&j, 30000)), ((0x80, 0), (0, 0x80))); j.right_stick_reversed = false;
        let s = j.state(Some(&rd([0, 0, 10000, 0, 0, 0], &[])));
        assert_eq!((s[0x36], s[0x37]), (0, 0), "below half deflection");
    }

    #[test]
    fn b_backs_only_in_menus() {
        assert_eq!(menu_back(true, 0, true, false), (false, false), "in play, and where the level locks the pause menu, B stays Circle");
        assert_eq!((menu_back(true, 1, true, false), menu_back(true, 2, true, false)), ((true, true), (true, true)), "paused, and the step in which it ends");
        assert_eq!((menu_back(false, 1, true, false), menu_back(true, 1, false, false)), ((false, false), (false, false)), "option off (Original); B not pressed");
        // the press that closed the menu: nothing more until B is let go, then B is the game's again
        assert_eq!([menu_back(true, 0x00, true, true), menu_back(true, 0x00, false, true), menu_back(true, 0x00, true, false)], [(false, true), (false, false), (false, false)]);
    }

    #[test]
    fn radial_map() {
        let rm = Radial { inner: 0.15, outer: 0.95, pos_start: 50, pos_max: 128, neg_start: -52, neg_max: -127, min_frac: 0.08 };
        assert_eq!(rm.map(0.10, 0.0), (0, 0), "inside the radial dead zone");
        assert_eq!(rm.map(0.15, 0.0), (0, 0));
        // m = (0.25 - 0.15) / 0.8 = 0.125 -> 50 + round(0.125 * 78) = 50 + 10 = 60; negative: -52 - round(0.125 * 75) = -61
        assert_eq!(rm.map(0.25, 0.0), (60, 0));
        assert_eq!(rm.map(-0.25, 0.0), (-61, 0));
        assert_eq!(rm.map(0.0, 0.25), (0, 60));
        // saturation at 0.95 and beyond: the extremes
        assert_eq!(rm.map(0.95, 0.0), (128, 0));
        assert_eq!(rm.map(1.0, 0.0), (128, 0));
        assert_eq!(rm.map(-1.0, 0.0), (-127, 0));
        // a diagonal keeps both components: r = 1 -> m = 1, each 0.7071 -> 50 + round(0.7071 * 78) = 105
        let d = std::f64::consts::FRAC_1_SQRT_2;
        assert_eq!(rm.map(d, d), (105, 105));
        // near an axis the small component stays centred below 8 % (angle 3 deg: sin = 0.052 at full throw)
        let a = 3f64.to_radians();
        assert_eq!(rm.map(a.cos(), a.sin()).1, 0);
        // monotone along the throw on the positive side, steps of at most 2
        let mut last = 0;
        for i in 0..=100 { let v = rm.map(i as f64 / 100.0, 0.0).0; assert!(v >= last && (last == 0 || v - last <= 2), "{i}: {last} -> {v}"); last = v; }
    }

    #[test]
    fn radial_off_is_unchanged() {
        let j = game();
        assert!(j.radial.is_none());
        assert_eq!(xy(&j.state(Some(&rd([6000, -6000, 0, 0, 0, 0], &[])))), (0, 0));
    }

    #[test]
    fn properties() {
        let mut j = LiveJoy::new();
        assert_eq!(xy(&j.state(Some(&rd([0; 6], &[])))), (32767, 32767));
        assert!(!j.set_property(DIPROP_RANGE, 8, 1, -1, 1));
        assert!(!j.set_property(7, 0, 0, 0, 0));
        assert!(j.set_property(DIPROP_RANGE, 0, 0, -100, 100));
        assert_eq!(xy(&j.state(Some(&rd([32767, -32768, 0, 0, 0, 0], &[])))), (100, -100));
    }
}

#[cfg(test)]
mod glyph_tests {
    use super::*;
    const BITS: [u16; 12] = [0x40, 0x80, 0x20, 0x4, 0x8, 0x10, 0x1, 0x2, 0x100, 0x800, 0, 0];
    const DEF: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
    #[test]
    fn default_bindings() {
        // key slot bits (keyboard read) -> expected pad control, worked by hand in
        assert_eq!(pad_control(3, 0x40, &DEF, &BITS, false), Some(PadControl::Button(0)));  // E -> slot 0 -> DI 0 -> south
        assert_eq!(pad_control(3, 0x80, &DEF, &BITS, false), Some(PadControl::Button(2)));  // R -> slot 1 -> DI 1 -> west
        assert_eq!(pad_control(3, 0x20, &DEF, &BITS, false), Some(PadControl::Button(1)));  // Q -> slot 2 -> DI 2 -> east
        assert_eq!(pad_control(3, 0x10, &DEF, &BITS, false), Some(PadControl::Button(3)));  // W -> slot 5 -> DI 5 -> north
        assert_eq!(pad_control(3, 0x04, &DEF, &BITS, false), Some(PadControl::Button(9)));  // A -> slot 3 -> DI 3 -> LB
        assert_eq!(pad_control(3, 0x08, &DEF, &BITS, false), Some(PadControl::Button(10))); // S -> slot 4 -> DI 4 -> RB
        assert_eq!(pad_control(3, 0x01, &DEF, &BITS, false), Some(PadControl::LeftTrigger)); // D -> slot 6 -> DI 6
        assert_eq!(pad_control(3, 0x02, &DEF, &BITS, false), Some(PadControl::RightTrigger)); // F -> slot 7 -> DI 7
        assert_eq!(pad_control(2, 0x10, &DEF, &BITS, false), Some(PadControl::DpadUp));
        assert_eq!(pad_control(2, 0x01, &DEF, &BITS, false), None);                       // Tab: no pad button
        assert_eq!(pad_control(2, 0x08, &DEF, &BITS, false), None);                       // Esc without Start = Escape
        assert_eq!(pad_control(2, 0x08, &DEF, &BITS, true), Some(PadControl::Button(6)));  // ... with it: Start
    }
    #[test]
    fn rebound() {
        // slot 0 (bit 0x40, E) rebound to DI button 5: SDL north (BUTTONS (5, 3))
        let mut b = DEF; b[0] = 5;
        assert_eq!(pad_control(3, 0x40, &b, &BITS, false), Some(PadControl::Button(3)));
    }
}
