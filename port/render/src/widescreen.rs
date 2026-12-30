//! Widescreen Hor+. Its own toggle: preset Original = off, Modern = on. Live runs only; gate and dry
//! runs refuse it.
//!
//! The game keeps its 4:3 stored size (0x639a84, width low / height high), so the window, the display mode, the mode
//! string and the GDI menu screens never see a wide value. Only derived 3D state widens, to the width
//! `wide_w(height)` (the screen's own shape, up to 21:9; even):
//! - at the exit of the screen setup 0x405ef0: the x clip bounds it and 0x409760 derive from the width (fixed until the
//!   next mode set);
//! - during the world pass's view rectangle 0x464c30 and the full-screen quads 0x41d3a0 / 0x41d5f0 / 0x41d9d0: the
//!   stored width is the wide one for the call (entry hook) and restored at its exit (exit hook). All four are leaves:
//!   no generated callee reads the width;
//! - the GL viewport / ortho in the presenter (glrender), never here.
//! The exit hooks exist only in a tree generated with tools/decompile/exit_hook.txt; an entry without the matching exit
//! (an old tree) stops the run.

use a2m_gen_runtime::mem::Mem;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

static ON: AtomicBool = AtomicBool::new(false);
/// The stored size word saved at the entry of a wide-during function (0 = none pending).
static SAVED: AtomicU32 = AtomicU32::new(0);
static SAVED_FN: AtomicU32 = AtomicU32::new(0);

/// The functions that read the stored width per frame and want the wide one (world view rectangle, full-screen quads).
pub const WIDE_DURING: [u32; 4] = [0x464c30, 0x41d3a0, 0x41d5f0, 0x41d9d0];
/// The screen setup whose exit widens the fixed clip state.
pub const SETUP: u32 = 0x405ef0;

/// The wide picture's shape as width << 32 | height, set at the start before the first view is asked for: the screen's own.
static SHAPE: AtomicU64 = AtomicU64::new(16 << 32 | 9);
pub const HD: (u32, u32) = (16, 9);
/// what screens sold as 21:9 have (3440 x 1440); wider ones get this and bars at the sides
pub const ULTRA: (u32, u32) = (43, 18);
pub fn configure_shape(s: (u32, u32)) { SHAPE.store((s.0 as u64) << 32 | s.1 as u64, Relaxed); }
pub fn shape() -> (u32, u32) { let s = SHAPE.load(Relaxed); ((s >> 32) as u32, s as u32) }
/// The shape for a screen of this size: its own from 4:3 (the game's; narrower ones get bars) to 21:9. A screen not known: 16:9.
pub fn screen_shape(screen: Option<(u32, u32)>) -> (u32, u32) {
    match screen { None | Some((0, _)) | Some((_, 0)) => HD, Some((w, h)) if w as u64 * 3 < h as u64 * 4 => (4, 3), Some((w, h)) if w as u64 * 18 > h as u64 * 43 => ULTRA, Some(s) => s }
}
/// The Hor+ width for a game height, rounded to the nearest even number (16:9: 480 -> 854, 600 -> 1066, 768 -> 1366; 21:9: 480 -> 1146).
pub fn wide_w(h: u32) -> u32 { width(h, shape()) }
fn width(h: u32, (n, d): (u32, u32)) -> u32 { ((h as u64 * n as u64 + d as u64) / (2 * d as u64) * 2) as u32 }

/// The one description of the view: the game's own size and the width it is shown at. Every widened bound, shift and viewport
/// comes from here. Built from the game's size word 0x639a84 (height << 16 | width) or from a size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View { pub w: u32, pub h: u32, pub wide: u32 }
impl View {
    pub fn new(w: u32, h: u32) -> View { View::at(w, h, shape()) }
    fn at(w: u32, h: u32, shape: (u32, u32)) -> View { View { w, h, wide: width(h, shape) } }
    pub fn of_word(word: u32) -> View { View::new(word & 0xffff, word >> 16) }
    pub fn of(mem: &Mem) -> View { View::of_word(mem.u32(0x639a84)) }
    /// the size word with the wide width
    pub fn word(&self) -> u32 { self.h << 16 | self.wide }
    /// what the wide view adds at each side, in the game's pixels (0: not wider)
    pub fn extra(&self) -> f32 { (self.wide as f32 - self.w as f32).max(0.0) / 2.0 }
    /// the viewport shift of 4:3 content in the wide picture
    pub fn shift(&self) -> i32 { (self.wide as i32 - self.w as i32) / 2 }
}

pub fn enabled() -> bool { ON.load(Relaxed) }
/// Set once at start (live runs). A flip during a run is not supported yet (the fixed state is re-derived only at the
/// next mode set).
pub fn configure(on: bool) { ON.store(on, Relaxed); }

/// HUD to the edges (widescreen remainder): its own toggle on top of widescreen. The pause HUD's
/// pieces are placed one by one by 0x404d40, which leaves each piece's screen x in 0x639aa0 (float, pixels from the
/// centre at the stored 4:3 width) and its truncation in 0x639a98 for the draw that follows. The exe has no anchor
/// field: a piece's own side decides. At 0x404d40's exit a piece left of the centre band moves left by d, one right
/// of it right by d, d = (16:9 width - 4:3 width) / 2 (0 when widescreen is off); the centre band (the clapperboard,
/// x -31.25) stays. Measured (REGRANWICH_HUD_DIAG, pauseref2): centre -31.25, left -415..-205, right 188.75..400; the
/// band edge HUD_BAND sits in that gap, an x inside the gap beyond the band is reported once.
static HUD: AtomicBool = AtomicBool::new(false);
pub const HUD_PLACE: u32 = 0x404d40;
pub const HUD_BAND: f32 = 110.0;
static HUD_GAP_SEEN: AtomicBool = AtomicBool::new(false);
pub fn configure_hud(on: bool) { HUD.store(on, Relaxed); }
pub fn hud_enabled() -> bool { HUD.load(Relaxed) && enabled() }

/// `REGRANWICH_HUD_EDGES` = on | off overrides the preset: Modern on, Original off (after the pause and
/// play checks; the original's two-player pause HUD has the one-player layout, captures pause2p2 / pause2p3; the native
/// two-player check is still to do).
pub fn hud_from_env(v: Option<&str>, preset: &str) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()) {
        None => Ok(preset == "modern"),
        Some(x) if x == "on" || x == "1" => Ok(true),
        Some(x) if x == "off" || x == "0" => Ok(false),
        Some(x) => Err(format!("REGRANWICH_HUD_EDGES={x}: on or off")),
    }
}

/// Menu text to the wide edges (screen-edge fix): its own toggle on top of widescreen. The glyph builder
/// 0x466d50 keeps a glyph only while its x is inside -0x120 < x < 0x100 (twice; the 512-unit text space, +-256 = the 4:3
/// edges), so at 16:9 text sliding in from off the 4:3 screen appears cut at x ~68 of 854. Its refpatch reads both bounds
/// as -0x120 - e and 0x100 + e with e the i32 at MENU_TEXT_EXT, a zero word in the exe's .rdata padding (0x483f18..
/// 0x484000, read-only, never in the state dumps): 0 = the original bounds (gates, oracles, toggle off). With the toggle
/// on, the screen setup's exit writes e = the wide view's extra half width in text units, rounded up.
static MENU_TEXT: AtomicBool = AtomicBool::new(false);
pub const MENU_TEXT_EXT: u32 = 0x483ff0;
pub fn configure_menu_text(on: bool) { MENU_TEXT.store(on, Relaxed); }
pub fn menu_text_enabled() -> bool { MENU_TEXT.load(Relaxed) && enabled() }
/// Actor activation cone to the wide view (screen-edge fix): its own
/// toggle on top of widescreen (it changes game logic: more objects updated; Modern on, Original off; recordings carry it).
/// The object list builder 0x45eee0 tests objects against a horizontal plane with the unit normal (0xd7a, 0x8a0) / 4096
/// (half-angle 32.6 deg, inside the original's 4:3 view, objects kept by their radius); its refpatch reads the two
/// constants as 0xd7a + c and 0x8a0 + s with c / s the i32 at ACTOR_CONE_C / ACTOR_CONE_S (zero .rdata padding words: the
/// original constants for gates, oracles, toggle off, 4:3). With the toggle on, the screen setup writes the deltas of the
/// edge-equivalent normal (cone_deltas).
static ACTOR_CONE: AtomicBool = AtomicBool::new(false);
pub const ACTOR_CONE_C: u32 = 0x483ff8;
pub const ACTOR_CONE_S: u32 = 0x483ffc;
pub fn configure_actor_cone(on: bool) { ACTOR_CONE.store(on, Relaxed); }
pub fn actor_cone_enabled() -> bool { ACTOR_CONE.load(Relaxed) && enabled() }
pub fn actor_cone_from_env(v: Option<&str>, preset: &str) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()) {
        None => Ok(preset == "modern"),
        Some(x) if x == "on" || x == "1" => Ok(true),
        Some(x) if x == "off" || x == "0" => Ok(false),
        Some(x) => Err(format!("REGRANWICH_ACTOR_CONE_WIDE={x}: on or off")),
    }
}
/// The deltas (c, s) to the cone normal for the original view tan t43 and the wide view tan tw (edge equivalence: the
/// wide normal keeps the original's margin cos x t - sin at the view edge, 0.8423 x t43 - 0.5391); (0, 0) when not wider.
pub fn cone_deltas(t43: f64, tw: f64) -> (i32, i32) {
    let (c0, s0) = (0xd7a as f64 / 4096.0, 0x8a0 as f64 / 4096.0);
    if !(tw > t43 + 1e-9) { return (0, 0); }
    let k = c0 * t43 - s0;
    let f = |a: f64| a.cos() * tw - a.sin() - k;
    let (mut lo, mut hi) = (s0.atan2(c0), std::f64::consts::FRAC_PI_2);
    for _ in 0..80 { let m = 0.5 * (lo + hi); if f(m) > 0.0 { lo = m } else { hi = m } }
    let a = 0.5 * (lo + hi);
    ((a.cos() * 4096.0).round() as i32 - 0xd7a, (a.sin() * 4096.0).round() as i32 - 0x8a0)
}

/// The extension e for a stored width w and the wide width ww: ceil((ww - w) / 2 / (w / 512)), 0 when not wider.
pub fn menu_text_ext(w: u32, ww: u32) -> i32 { if w == 0 || ww <= w { 0 } else { ((ww - w) * 256).div_ceil(w) as i32 } }

/// `REGRANWICH_MENU_TEXT_WIDE` = on | off overrides the preset: Modern on, Original off.
pub fn menu_text_from_env(v: Option<&str>, preset: &str) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()) {
        None => Ok(preset == "modern"),
        Some(x) if x == "on" || x == "1" => Ok(true),
        Some(x) if x == "off" || x == "0" => Ok(false),
        Some(x) => Err(format!("REGRANWICH_MENU_TEXT_WIDE={x}: on or off")),
    }
}

/// Longer world draw distance: its own toggle, Modern on, Original off. Each level's far clip
/// is its cap word 0x4d5980 (level header, set by the loader 0x4347c0; the world pass 0x465710 hands it to 0x409840 as
/// the far plane, which clamps at 0x7fff). 52 of 58 levels already have 32000; in the five with 19000-27000 distant
/// geometry is cut (ARQ01: a dome roof, TRQ02: a fence). At the loader's exit the cap doubles, clamped at 0x7fff.
static DRAW_DIST: AtomicBool = AtomicBool::new(false);
pub const LEVEL_LOAD: u32 = 0x4347c0;
pub const FAR_CAP: u32 = 0x4d5980;
pub fn configure_draw_dist(on: bool) { DRAW_DIST.store(on, Relaxed); }
pub fn draw_dist_enabled() -> bool { DRAW_DIST.load(Relaxed) }
/// The doubled cap: 2x, at most 0x7fff (0x409840's limit; a cap already above it stays as the level has it).
pub fn far_cap_doubled(cap: u16) -> u16 { if cap >= 0x7fff { cap } else { (cap as u32 * 2).min(0x7fff) as u16 } }
/// `REGRANWICH_DRAW_DIST` = on | off overrides the preset: Modern on, Original off.
/// Wider actor activation: its own toggle (it changes
/// game logic; Modern on, Original off; recordings carry it). The list builder 0x45eee0 activates an object with the
/// distance flag within its own radius +0x76 (also its draw distance in 0x465af0, capped by the far band); the refpatches
/// scale the limit, the sleep-timer overshoot and the draw distance by 1 + m, m = the i32 at ACTOR_DIST_WORD (a zero
/// .rdata padding word: the original for gates, oracles, toggle off). With the toggle on, each level load writes m = 3 (4x).
static ACTOR_DIST: AtomicBool = AtomicBool::new(false);
pub const ACTOR_DIST_WORD: u32 = 0x483fec;
pub fn configure_actor_dist(on: bool) { ACTOR_DIST.store(on, Relaxed); }
pub fn actor_dist_enabled() -> bool { ACTOR_DIST.load(Relaxed) }
/// The wider actor activation guard, at each entry of the list builder 0x45eee0: the multiplier word is 3 (4x)
/// only while the animation node pool (*0x4d2484, i16 count 0x4d2488, 0x78 bytes per node, +4 bit 0 = free) has at least
/// ACTOR_DIST_RESERVE free nodes, else 0 (the original radius); deterministic (it reads only game state). Returns true on a
/// trip (the guard held the original radius), for the diagnostics.
pub const ACTOR_DIST_RESERVE: i32 = 705;
pub fn actor_dist_guard(mem: &mut Mem) -> bool {
    if !actor_dist_enabled() { return false; }
    let (base, n) = (mem.u32(0x4d2484), mem.i16(0x4d2488) as i32);
    let free = (0..n.max(0) as u32).filter(|k| mem.u8(base + k * 0x78 + 4) & 1 != 0).count() as i32;
    // REGRANWICH_DIAG_RESERVE=<n> (diagnostic only: the forced-trip test) overrides the reserve
    static RES: std::sync::OnceLock<i32> = std::sync::OnceLock::new();
    let reserve = *RES.get_or_init(|| std::env::var("REGRANWICH_DIAG_RESERVE").ok().and_then(|v| v.parse().ok()).unwrap_or(ACTOR_DIST_RESERVE));
    let ok = n > 0 && free >= reserve;
    mem.set_i32(ACTOR_DIST_WORD, if ok { 3 } else { 0 });
    !ok && n > 0
}

pub fn actor_dist_from_env(v: Option<&str>, _preset: &str) -> Result<bool, String> {
    // opt-in until the node-pool fix is proven (2026-12-09: 4x exhausts the 705-node animation pool in TRR01 / TRQ02 and
    // the original hangs); Modern will default to on again then
    match v.map(|x| x.to_ascii_lowercase()) {
        None => Ok(false),
        Some(x) if x == "on" || x == "1" => Ok(true),
        Some(x) if x == "off" || x == "0" => Ok(false),
        Some(x) => Err(format!("REGRANWICH_ACTOR_DIST={x}: on or off")),
    }
}

pub fn draw_dist_from_env(v: Option<&str>, preset: &str) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()) {
        None => Ok(preset == "modern"),
        Some(x) if x == "on" || x == "1" => Ok(true),
        Some(x) if x == "off" || x == "0" => Ok(false),
        Some(x) => Err(format!("REGRANWICH_DRAW_DIST={x}: on or off")),
    }
}

/// HUD pass state: on between a piece's placement (0x404d40's exit) and the end of the HUD pass (0x463ef0's exit), so
/// the world pass's own calls of 0x4090f0 are never touched; and the output record of the running 0x4090f0 call.
static HUD_PASS: AtomicBool = AtomicBool::new(false);
/// Piece classes (the inventory's rotating item icons were torn by the shift): each
/// placement 0x404d40 is classified by its record's word 7 (depth, static through the slide): <= 1800 a HUD piece
/// (shifted as before), >= 2000 a menu item (never shifted), between: a menu item, reported once. Observed on the main
/// pause and the inventory (HUD 1200 / 1600 / 1800, items 2000-3000), not proven from the item table yet.
static PLACE_REC: AtomicU32 = AtomicU32::new(0);
static GAP_DEPTH_SEEN: AtomicBool = AtomicBool::new(false);
pub const HUD_DEPTH_MAX: i32 = 1800;
pub const ITEM_DEPTH_MIN: i32 = 2000;
/// Tear detector: per placement, points shifted and points left (band / off screen); per depth, placements and mixed ones
static PLACE_PTS: std::sync::Mutex<(i32, u32, u32)> = std::sync::Mutex::new((0, 0, 0));
static TEAR: std::sync::Mutex<Option<std::collections::BTreeMap<i32, (u64, u64)>>> = std::sync::Mutex::new(None);
fn place_close() {
    let (depth, shifted, kept) = std::mem::replace(&mut *PLACE_PTS.lock().unwrap(), (0, 0, 0));
    if shifted + kept == 0 { return; }
    let mut t = TEAR.lock().unwrap();
    let e = t.get_or_insert_with(Default::default).entry(depth).or_insert((0, 0));
    e.0 += 1; if shifted > 0 && kept > 0 { e.1 += 1; }
}
/// The detector's summary (placements and mixed placements per depth; mixed is expected only for the centre piece,
/// whose clapperboard stays while its counter sub-parts move)
pub fn hud_tear_summary() {
    place_close();
    for ((k, i, s, x), (n, st)) in TALLY.lock().unwrap().iter() { eprintln!("widescreen: HUD {} {i} side {s} by piece, {x} by place: {n} (first step {st}){}", if *k == 's' { "sprite" } else { "3D piece" }, if s != x { " DIFFERENT" } else { "" }); }
    if let Some(t) = TEAR.lock().unwrap().as_ref() {
        for (d, (n, m)) in t { eprintln!("widescreen: HUD pieces depth {d}: {n} placements, {m} mixed (some points moved, some kept)"); }
    }
}
static OUT_REC: AtomicU32 = AtomicU32::new(0);
static SUB_REC: AtomicU32 = AtomicU32::new(0);
/// each sub-record's side once shifted (-1 / +1); a sub-part that changes side is reported (fails the check)
static SIDES: std::sync::Mutex<Option<std::collections::HashMap<u32, i8>>> = std::sync::Mutex::new(None);
pub fn new_level() { if let Ok(mut s) = SIDES.lock() { *s = None; } }
pub static SIDE_FLIPS: AtomicU32 = AtomicU32::new(0);
pub const HUD_PASS_FN: u32 = 0x463ef0;
pub const SUBPART: u32 = 0x4090f0;

/// The screen-space HUD sprites (heads, bars, counter digits): the world pass draws each through 0x464b20 -> 0x41c660,
/// whose first argument is the sprite's rectangle: 4 corners of 16-bit (x, y, u, v) in the game's 2D space (x times the
/// 2D factor 0x639ab0 = screen pixels from the centre). Inside 0x464b20, at 0x41c660's entry the four x move to the side
/// of the sprite's centre (outside the band), and at its exit they are restored: the game's own state never changes.
pub const SPRITE_OBJ: u32 = 0x464b20;
pub const SPRITE_DRAW: u32 = 0x41c660;
static IN_SPRITE: AtomicBool = AtomicBool::new(false);
static RECT_SAVED: std::sync::Mutex<Option<(u32, [i16; 4])>> = std::sync::Mutex::new(None);

/// HUD sides: the side of a HUD piece comes from which piece it is, by the game's own tables, not from where it is.
/// A resting x is read live (sprite 26 rests at -160 or 138 by the character in play). Centre pieces rest within 25, edge pieces from 112 on.
pub const SPRITES: u32 = 0x4d5d00;   // 32 sprite pointers
pub const SPRITE_REST: u32 = 0x4cebc0;   // their resting places, 2 x 16 bit
pub const PIECES: u32 = 0x4d5ca0;   // 15 pointers to 3D pieces
pub const PIECE_REST: u32 = 0x4ceb64;   // theirs, 3 x 16 bit
const GROUPS: [u32; 6] = [0x4cec40, 0x4cec46, 0x4cec4c, 0x4cec52, 0x4cec58, 0x4cec5e];   // numbers: x, y, first sprite, count (negative: right-aligned)
const BARS: [u32; 5] = [0x4ced78, 0x4ced88, 0x4ced98, 0x4ceda8, 0x4cedb8];   // fill sprite, frame sprite
fn rest_side(x: i16) -> i8 { if x > 60 { 1 } else if x < -60 { -1 } else { 0 } }
/// The HUD's mode as 0x463170 reads it: 0 (title) and 0x5d (end credits) fill the first sprite slots with a picture instead (0x462150, 0x4622d0).
pub const HUD_MODE: u32 = 0x4d5ce0;
/// (index, side) of a HUD sprite; None: not in the game's table, or the table holds a picture (the end credits' lettering, three tiles)
pub fn sprite_side(mem: &Mem, obj: u32) -> Option<(u32, i8)> {
    if matches!(mem.u32(HUD_MODE), 0 | 0x5d) { return None; }
    let i = (0..32).find(|&i| mem.u32(SPRITES + 4 * i) == obj)?;
    for g in GROUPS { let (first, n) = (mem.u8(g + 4) as i8 as i32, (mem.u8(g + 5) as i8 as i32).abs()); if (first..first + n).contains(&(i as i32)) { return Some((i, rest_side(mem.i16(g)))); } }
    // a bar's fill goes with its frame
    let at = BARS.iter().find(|&&b| mem.u8(b) as u32 == i).map_or(i, |&b| mem.u8(b + 1) as u32);
    Some((i, rest_side(mem.i16(SPRITE_REST + 4 * at))))
}
/// (slot, side) of the 3D piece a placement record (0x404d40's argument, node + 0x34) belongs to
pub fn piece_side(mem: &Mem, rec: u32) -> Option<(u32, i8)> {
    (0..15).find_map(|i| {
        let o = mem.u32(PIECES + 4 * i); if o == 0 { return None; }
        let mut n = mem.u32(o + 0x9c);
        for _ in 0..64 { if n == 0 { break; } if n.wrapping_add(0x34) == rec { return Some((i, rest_side(mem.i16(PIECE_REST + 6 * i)))); } n = mem.u32(n); }
        None
    })
}
/// (kind, index or 99, side by piece or 9, side by x) -> (count, first step): where the two rules agree and where not
type Tally = std::collections::BTreeMap<(char, u32, i8, i8), (u64, u32)>;
static TALLY: std::sync::Mutex<Tally> = std::sync::Mutex::new(Tally::new());
static PIECE: std::sync::Mutex<Option<(u32, i8)>> = std::sync::Mutex::new(None);
fn tally(kind: char, id: Option<(u32, i8)>, x: i8) {
    let (i, s) = id.unwrap_or((99, 9));
    TALLY.lock().unwrap().entry((kind, i, s, x)).or_insert((0, crate::calllog::step_now().unwrap_or(0))).0 += 1;
}

/// REGRANWICH_HUD_SIDE=place (diagnostic only): the older rule, for comparison
fn by_place() -> bool { static P: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *P.get_or_init(|| std::env::var("REGRANWICH_HUD_SIDE").as_deref() == Ok("place")) }

/// Does a screen sprite with these corner x (times k = pixels from the centre) move to the wide edge?
fn moves(xs: &[i16; 4], k: f32) -> bool {
    let (lo, hi) = xs.iter().fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x as f32 * k), b.max(x as f32 * k)));
    lo > HUD_BAND || hi < -HUD_BAND
}

/// Two players share one picture. The camera 0x437800 puts player 2's character to rest (+0x20, top bit: it takes no input) once its place in the picture lies more
/// than 300 of the 4:3 picture's 320 points beside the middle, although the wide picture still shows it. It has the place of the feet written
/// to its scratch record (0x402040 to +0x14c), then that of the head (+0x150), then tests; so at the second call a place that is within the wide picture, by the same
/// 20 points, is set to the last one that passes. The camera's own framing takes the same places but stops counting at 230, so it does what it did.
/// Goes with the waking zone of the wide picture (`actor_cone_enabled`); never in Original, a gate or a replay.
pub fn partner_edge(mem: &mut Mem, f: u32, args: &[u32], caller: u32) {
    if f != 0x402040 || caller != 0x437800 || !(actor_cone_enabled() || crate::env_set!("REGRANWICH_DIAG_PARTNER")) || !crate::pad2::two_player(mem) { return; }
    let rec = mem.u32(0x639a00); if args.first() != Some(&rec.wrapping_add(0x150)) { return; }
    let x = mem.i16(rec + 0x14c); if actor_cone_enabled() { mem.set_i16(rec + 0x14c, within(x, View::of(mem).wide)); }
    // REGRANWICH_DIAG_PARTNER=1 (diagnostic only): per camera step player 2's place in the picture
    if crate::env_set!("REGRANWICH_DIAG_PARTNER") { eprintln!("partner {} x {x} y {} counts as {}", crate::calllog::step_now().unwrap_or(0), mem.i16(rec + 0x14e), mem.i16(rec + 0x14c)); }
}
fn within(x: i16, wide: u32) -> i16 { if x.unsigned_abs() > 300 && x.unsigned_abs() as u32 + 20 <= wide / 2 { 300 * x.signum() } else { x } }

/// Entry part with arguments (from the run's dump_at hook).
pub fn on_entry_args(mem: &mut Mem, f: u32, args: &[u32]) {
    if !hud_enabled() { return; }
    if f == SUBPART { OUT_REC.store(args.get(2).copied().unwrap_or(0), Relaxed); SUB_REC.store(args.get(1).copied().unwrap_or(0), Relaxed); }
    if f == HUD_PLACE { PLACE_REC.store(args.first().copied().unwrap_or(0), Relaxed); }
    if f == SPRITE_OBJ { IN_SPRITE.store(true, Relaxed); }
    if f == SPRITE_DRAW && IN_SPRITE.load(Relaxed) {
        let Some(&p) = args.first() else { return };
        let d = View::of(mem).extra();
        let k = mem.f32(0x639ab0);
        if d == 0.0 || k <= 0.0 { return; }
        let xs = [mem.i16(p), mem.i16(p + 8), mem.i16(p + 16), mem.i16(p + 24)];
        let c = xs.iter().map(|&x| x as f32).sum::<f32>() / 4.0 * k;
        // REGRANWICH_HUD_SPRITELOG=1 (diagnostic only): every HUD sprite with its step, centre x and whether it moves
        if crate::env_set!("REGRANWICH_HUD_SPRITELOG") { eprintln!("hudsprite {:?} c {c} inner {} outer {} {}", crate::calllog::step_now(), xs.iter().map(|&x| (x as f32 * k).abs()).fold(f32::MAX, f32::min), xs.iter().map(|&x| (x as f32 * k).abs()).fold(0.0, f32::max), if moves(&xs, k) { "move" } else { "stay" }); }
        // a sprite that reaches into the centre band is part of a picture around the centre, not a display at the edge (the end
        // credits' lettering: three tiles, the outer two from 77.5 to 232.5, torn apart until 2026-12-23; edge displays start at 131)
        let by_x = if !moves(&xs, k) { 0 } else if c < 0.0 { -1 } else { 1 };
        let id = sprite_side(mem, p.wrapping_sub(8));
        tally('s', id, by_x);
        // REGRANWICH_HUD_SIDELOG=1 (diagnostic only): every sprite the two rules put to different sides
        if id.map_or(9, |i| i.1) != by_x && crate::env_set!("REGRANWICH_HUD_SIDELOG") { eprintln!("hudside {:?} sprite {p:#x} {id:?} by place {by_x} x {xs:?} y {} k {k} uv {} {} flags {:#x} calls {:x?}", crate::calllog::step_now(), mem.i16(p + 2), mem.i16(p + 4), mem.i16(p + 6), mem.u16(p.wrapping_sub(2)), a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().clone())); }
        // the piece decides; a sprite the game's table does not name is no HUD display and stays
        let side = if by_place() { by_x } else { id.map_or(0, |i| i.1) };
        if side == 0 { return; }
        let du = (d / k).round() as i16 * side as i16;
        for (i, &x) in xs.iter().enumerate() { mem.set_i16(p + 8 * i as u32, x.wrapping_add(du)); }
        *RECT_SAVED.lock().unwrap() = Some((p, xs));
    }
}

/// The shift of one HUD sub-part (0x4090f0's exit, inside the HUD pass): the sub-part's final screen point is in its
/// output record (x, y, z, visibility flag): x moves to the side of its own x (the centre band stays), and the flag
/// (with the visible-point counter 0x4d0428) is re-evaluated with 0x4090f0's own bounds (z 0x639ad0..0x639ad4, x
/// 0x639ad8..0x639adc, y 0x639ae0..0x639ae4): per sub-part, since the counter digits are sub-parts of
/// the centre piece (clapperboard) with their own offsets.
fn hud_shift(mem: &mut Mem) {
    let r = OUT_REC.load(Relaxed);
    if !hud_enabled() || !HUD_PASS.load(Relaxed) || r == 0 { return; }
    let d = View::of(mem).extra();
    let (x, y, z) = (mem.f32(r), mem.f32(r + 4), mem.f32(r + 8));
    // REGRANWICH_HUD_SUBLOG=<step> (diagnostic only): every sub-part the pass sees at that step, before the shift
    if crate::env_once!("REGRANWICH_HUD_SUBLOG").ok().and_then(|v| v.parse::<u32>().ok()) == crate::calllog::step_now() {
        eprintln!("hudsub {:#x} x {x} y {y} step {:?}", SUB_REC.load(Relaxed), crate::calllog::step_now());
    }
    if x.is_finite() && x.abs() <= 2048.0 && d != 0.0 { tally('p', *PIECE.lock().unwrap(), if x.abs() <= HUD_BAND { 0 } else if x < 0.0 { -1 } else { 1 }); }
    let side: i8 = if by_place() { if x.abs() <= HUD_BAND { 0 } else if x < 0.0 { -1 } else { 1 } } else { PIECE.lock().unwrap().map_or(0, |p| p.1) };
    if side == 0 || d == 0.0 { PLACE_PTS.lock().unwrap().2 += 1; return; }
    // far off screen (a point behind the camera projects to huge x, e.g. 81525 in one session) or not finite:
    // invisible either way; neither shifted nor counted for the side check (it flipped the side record)
    if !x.is_finite() || x.abs() > 2048.0 { PLACE_PTS.lock().unwrap().2 += 1; return; }
    PLACE_PTS.lock().unwrap().1 += 1;
    if x.abs() < 188.0 && (!HUD_GAP_SEEN.swap(true, Relaxed) || crate::env_set!("REGRANWICH_HUD_GAPLOG")) {
        // REGRANWICH_HUD_GAPLOG=1 (diagnostic only): every such point, not only the first
        eprintln!("widescreen: HUD sub-part {:#x} at x {x} y {y} step {:?} inside the measured gap", SUB_REC.load(Relaxed), crate::calllog::step_now());
    }
    if let Some(m) = SIDES.lock().unwrap().get_or_insert_with(Default::default).insert(SUB_REC.load(Relaxed), side) {
        if m != side && SIDE_FLIPS.fetch_add(1, Relaxed) == 0 { eprintln!("widescreen: HUD sub-part {:#x} changed side (x {x})", SUB_REC.load(Relaxed)); }
    }
    let nx = x + d * side as f32;
    mem.set_f32(r, nx);
    let inb = |v: f32, lo: u32, hi: u32| mem.f32(lo) <= v && v <= mem.f32(hi);
    let was = mem.u32(r + 12) != 0;
    let now = inb(z, 0x639ad0, 0x639ad4) && inb(nx, 0x639ad8, 0x639adc) && inb(y, 0x639ae0, 0x639ae4);
    if was != now {
        mem.set_u32(r + 12, if now { 1 } else { 0 });   // 0x4090f0 writes f32 2^-149 (bits 1) or 0.0
        mem.set_i32(0x4d0428, mem.i32(0x4d0428).wrapping_add(if now { 1 } else { -1 }));
    }
}

/// The setting: `REGRANWICH_WIDESCREEN` = on | off overrides the preset; 16:9, 16:10 and 21:9 (tests) are on in that shape whatever the screen; else `REGRANWICH_PRESET` = modern -> on,
/// original (default) -> off. Returns (on, preset name for the header).
pub fn from_env(widescreen: Option<&str>, preset: Option<&str>) -> Result<(bool, String), String> {
    let p = preset.unwrap_or("original").to_ascii_lowercase();
    let by_preset = match p.as_str() { "original" => false, "modern" => true, _ => return Err(format!("REGRANWICH_PRESET={p}: original or modern")) };
    match widescreen.map(|v| v.to_ascii_lowercase()) {
        None => Ok((by_preset, p)),
        Some(v) if v == "on" || v == "1" || SHAPES.iter().any(|s| s.0 == v) => Ok((true, p)),
        Some(v) if v == "off" || v == "0" => Ok((false, p)),
        Some(v) => Err(format!("REGRANWICH_WIDESCREEN={v}: on or off")),
    }
}

/// shapes a test can ask for
const SHAPES: [(&str, (u32, u32)); 3] = [("16:9", HD), ("16:10", (16, 10)), ("21:9", ULTRA)];
/// The shape for the setting on a screen of this size.
pub fn shape_for(v: Option<&str>, screen: Option<(u32, u32)>) -> (u32, u32) { SHAPES.iter().find(|s| Some(s.0) == v).map_or_else(|| screen_shape(screen), |s| s.1) }

/// The entry hook part (from the run's dump_at hook).
pub fn on_entry(mem: &mut Mem, f: u32) {
    if !enabled() || !WIDE_DURING.contains(&f) { return; }
    if SAVED_FN.load(Relaxed) != 0 {
        panic!("widescreen: {f:#x} entered while {:#x} has not exited: the tree lacks the exit hooks (regenerate with tools/decompile/exit_hook.txt)", SAVED_FN.load(Relaxed));
    }
    let word = mem.u32(0x639a84);
    SAVED.store(word, Relaxed);
    SAVED_FN.store(f, Relaxed);
    mem.set_u32(0x639a84, View::of_word(word).word());
}

/// The exit hook (registered with a2m_gen_runtime::set_exit_hook). Never touches the return value.
pub fn on_exit(mem: &mut Mem, f: u32, _ret: u32) {
    if f == LEVEL_LOAD {
        crate::renderthread::LEVEL_GEN.fetch_add(1, Relaxed);
        if draw_dist_enabled() { mem.set_u16(FAR_CAP, far_cap_doubled(mem.u16(FAR_CAP))); }
        set_actor_cone(mem);
        mem.set_i32(ACTOR_DIST_WORD, 0);   // set per tick by actor_dist_guard (below)
        return;
    }
    if f == SETUP && (enabled() || margin_on()) { widen_fixed(mem); return; }
    if !enabled() { return; }
    if f == HUD_PLACE {
        place_close();
        let rec = PLACE_REC.load(Relaxed);
        let depth = if rec != 0 { mem.i32(rec + 28) } else { 0 };
        // REGRANWICH_HUD_CLASS=off (diagnostic only): every piece shifted as before the fix (to prove the detector)
        let off = crate::env_once!("REGRANWICH_HUD_CLASS").as_deref() == Ok("off");
        let hud = off || depth <= HUD_DEPTH_MAX;
        if !hud && depth < ITEM_DEPTH_MIN && !GAP_DEPTH_SEEN.swap(true, Relaxed) { eprintln!("widescreen: HUD / menu piece with depth {depth} between {HUD_DEPTH_MAX} and {ITEM_DEPTH_MIN}: treated as a menu item"); }
        // REGRANWICH_HUD_CLASSLOG=1 (diagnostic only): every placement's record, depth and class
        if crate::env_set!("REGRANWICH_HUD_CLASSLOG") { eprintln!("hudclass {:?} rec {rec:#x} depth {depth} {}", crate::calllog::step_now(), if hud { "hud" } else { "menu" }); }
        PLACE_PTS.lock().unwrap().0 = depth;
        *PIECE.lock().unwrap() = piece_side(mem, rec);
        HUD_PASS.store(hud_enabled() && hud, Relaxed);
        return;
    }
    if f == HUD_PASS_FN { HUD_PASS.store(false, Relaxed); return; }
    if f == SUBPART { hud_shift(mem); return; }
    if f == SPRITE_DRAW { if let Some((p, xs)) = RECT_SAVED.lock().unwrap().take() { for (i, &x) in xs.iter().enumerate() { mem.set_i16(p + 8 * i as u32, x); } } return; }
    if f == SPRITE_OBJ { IN_SPRITE.store(false, Relaxed); return; }
    if WIDE_DURING.contains(&f) && SAVED_FN.load(Relaxed) == f {
        mem.set_u32(0x639a84, SAVED.load(Relaxed));
        SAVED_FN.store(0, Relaxed);
    }
}

/// Camera lead: what the camera lead may show beside the game's own picture, in the game's pixels on every side. With the lead on the game keeps
/// polygons that far out (it also widens the values the game's own on-screen tests read, 0x420880 / 0x4209f0; call log and objects came out the same in the replays; 100 px cover
/// 4.7 degrees, the largest turn of one step). Modern only.
pub const LEAD_PX: i32 = 100;
static LEAD: AtomicBool = AtomicBool::new(false);
pub fn configure_lead(on: bool) { LEAD.store(on, Relaxed); }
pub fn lead_enabled() -> bool { LEAD.load(Relaxed) && enabled() }
/// Are the drawing limits LEAD_PX further out? For the camera lead and for smooth frames: a picture between two steps still shows a strip the
/// newer step's camera has turned away from, and the game had dropped its polygons (the world went missing at the edges in fast turns).
pub fn margin_on() -> bool { margin(enabled(), LEAD.load(Relaxed), crate::hfrblend::blend_on()) }
fn margin(wide: bool, lead: bool, blend: bool) -> bool { blend || (wide && lead) }
/// REGRANWICH_CAMERA_LEAD=on|off; off in every preset until the lead itself is built.
pub fn lead_from_env(v: Option<&str>) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()).as_deref() {
        None | Some("off") | Some("0") => Ok(false),
        Some("on") | Some("1") => Ok(true),
        Some(x) => Err(format!("REGRANWICH_CAMERA_LEAD={x}: on or off")),
    }
}
/// How much further out the limits lie (sides, above and below): the lead's or the smooth frames', plus the diagnostics REGRANWICH_DIAG_CULL / _CULLY=<pixels>.
fn wider() -> (i32, i32) {
    let d = |n: &str| std::env::var(n).ok().map_or(0, |v| v.parse::<i32>().unwrap_or_else(|_| panic!("{n}=<pixels>")));
    let l = if margin_on() { LEAD_PX } else { 0 };
    (l + d("REGRANWICH_DIAG_CULL"), l + d("REGRANWICH_DIAG_CULLY"))
}

/// The x clip state 0x405ef0 / 0x409760 derive from the width, rewritten for the wide width (same formulas); in 4:3 (smooth frames) for the
/// game's own width, only the limits lie further out.
fn widen_fixed(mem: &mut Mem) {
    let view = View::of(mem);
    let w = if enabled() { view.wide } else { view.w } as i32;
    let half = w / 2;
    let (more_x, more_y) = wider();
    let cull = half + more_x;
    // 0x405ef0: integer x bounds and their float copies
    mem.set_i32(0x63bc10, -cull);
    mem.set_i32(0x63bb4c, cull - 1);
    mem.set_f32(0x63bc14, -cull as f32);
    mem.set_f32(0x63bb50, (cull - 1) as f32);
    // the half sizes (low = width / 2; read by the on-screen tests 0x420880 / 0x4209f0) and the copy 0x639b24
    let halves = mem.u32(0x639a88);
    mem.set_u32(0x639a88, (halves & 0xffff_0000) | cull as u32);
    mem.set_u32(0x639b24, half as u32);
    // 0x409760(0, 0x7fff, w, h): float x bounds and the last column
    mem.set_f32(0x639ad8, -cull as f32);
    mem.set_f32(0x639adc, (cull - 1) as f32);
    mem.set_i32(0x639af4, w - 1);
    if more_y != 0 {
        let y = (halves >> 16) as i32 + more_y;
        mem.set_i32(0x63bc24, y); mem.set_i32(0x63bb48, 1 - y); mem.set_f32(0x63bc20, (1 - y) as f32); mem.set_f32(0x63bc1c, y as f32);
        mem.set_u32(0x639a88, (y as u32) << 16 | cull as u32); mem.set_f32(0x639ae0, (1 - y) as f32); mem.set_f32(0x639ae4, y as f32);
    }
    // the glyph builder's x bound extension (0 unless the menu-text toggle is on)
    let e = if menu_text_enabled() { menu_text_ext(view.w, view.wide) } else { 0 };
    mem.set_i32(MENU_TEXT_EXT, e);
    set_actor_cone(mem);
}

/// The camera in the last step (step, eye, direction), and what the limits were before a fast turn.
static LOOKED: std::sync::Mutex<Option<(u32, [f64; 3], [f64; 3])>> = std::sync::Mutex::new(None);
static TURN_SAVED: std::sync::Mutex<Vec<(u32, u32)>> = std::sync::Mutex::new(Vec::new());
/// The widest turn between two steps that is still a movement (cuthint.rs calls more than about this a cut).
const TURN_MAX: f64 = 0.62;
/// Where a limit `half` pixels from the middle has to lie so that the view `turn` radians away still has its picture filled.
fn turned_limit(half: f64, focal: f64, turn: f64) -> i32 {
    if !(focal > 1.0) || turn > TURN_MAX { return 0; }
    // three tenths more: at the picture's corners a turn reaches further than on its middle line, and the camera also moves (a tenth left up to 3 of 640 pixels empty
    // in AZR01's opening flight, three tenths none)
    (focal * ((half / focal).atan() + turn * 1.3).min(1.4).tan()).ceil() as i32
}
type V3 = [f64; 3];
fn dot(a: V3, b: V3) -> f64 { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }
fn unit(a: V3) -> Option<V3> { let l = dot(a, a).sqrt(); (l > 1e-6).then(|| a.map(|x| x / l)) }
/// the axes of a view that looks along `d` and stands upright: to the side, up, ahead
fn axes(d: V3) -> Option<[V3; 3]> {
    let d = unit(d)?; let s = unit([d[2], 0.0, -d[0]])?;
    Some([s, [d[1] * s[2] - d[2] * s[1], d[2] * s[0] - d[0] * s[2], d[0] * s[1] - d[1] * s[0]], d])
}
/// nothing of the scenery is nearer to the eye than about this
const NEAREST: f64 = 500.0;
/// a move of the eye up to this in a step is covered by the usual limits (running, the camera behind it: 30 to 180)
const USUAL_MOVE: f64 = 200.0;
/// How far from the middle, in pixels, the last view's picture reaches in this one: its four corners, far away and `NEAREST` ahead, seen from here. A camera that
/// looks steeply down turns its picture round, one that jumps ahead has beside it what was in front. (0, 0): a cut, by cuthint.rs's backstop.
fn left_behind(half: [f64; 2], focal: f64, (e0, d0): (V3, V3), (e1, d1): (V3, V3)) -> [i32; 2] {
    let (Some(a), Some(b)) = (axes(d0), axes(d1)) else { return [0, 0] };
    if !(focal > 1.0) || (0..9).any(|i| (a[i / 3][i % 3] - b[i / 3][i % 3]).abs() > 0.6) { return [0, 0]; }
    let mv: V3 = std::array::from_fn(|i| e0[i] - e1[i]); let l = dot(mv, mv).sqrt(); let mv = mv.map(|x| x * (1.0 - USUAL_MOVE / l.max(USUAL_MOVE)) / NEAREST);
    let mut r = [0.0f64; 2];
    for c in 0..8 {
        let s = |bit: u32| if c >> bit & 1 == 0 { 1.0 } else { -1.0 };
        let p: V3 = std::array::from_fn(|i| a[2][i] + s(0) * half[0] / focal * a[0][i] + s(1) * half[1] / focal * a[1][i] + if c < 4 { 0.0 } else { mv[i] });
        let z = dot(p, b[2]); for k in 0..2 { r[k] = r[k].max(if z > 0.0 { (dot(p, b[k]).abs() / z).min(WIDEST) } else { WIDEST }); }
    }
    r.map(|x| (focal * x).ceil() as i32)
}
/// tan 1.4
const WIDEST: f64 = 5.798;
/// The world view is built. The pictures between two steps look from between the two views, and in the opening flights of the races the camera turns by more
/// in a step than LEAD_PX covers: the edge it turns away from was empty for some pictures (AZR01, 2026-12-28). For such a step the limits go out as far as its
/// turn needs; the next step starts with the usual ones (`turn_end`), so nothing of it stays in the game's memory.
pub fn turn_begin(mem: &mut Mem, step: u32, eye: [i32; 3], tgt: [i32; 3]) {
    if !crate::hfrblend::blend_on() { return; }
    let d: [f64; 3] = std::array::from_fn(|i| tgt[i] as f64 - eye[i] as f64);
    let (side, up) = (d[0].atan2(d[2]), d[1].atan2(d[0].hypot(d[2])));
    let eye = eye.map(f64::from); let last = LOOKED.lock().unwrap().replace((step, eye, d));
    let Some((_, e0, d0)) = last.filter(|l| l.0.wrapping_add(1) == step) else { return };
    let (s0, u0) = (d0[0].atan2(d0[2]), d0[1].atan2(d0[0].hypot(d0[2])));
    let turn = |a: f64, b: f64| { let d = (a - b).abs(); d.min(std::f64::consts::TAU - d) };
    let (halves, f, word) = (mem.u32(0x639a88), mem.f32(0x639a74) as f64, mem.u32(0x639a84));
    let half = if enabled() { View::of_word(word).wide } else { word as u16 as u32 } as f64 / 2.0;
    let (cx, cy) = ((halves & 0xffff) as i32, (halves >> 16) as i32);
    let high = (word >> 16) as f64 / 2.0; let [bx, by] = left_behind([half, high], f, (e0, d0), (eye, d));
    let (x, y) = (turned_limit(half, f, turn(side, s0)).max(bx), turned_limit(high, f, turn(up, u0)).max(by));
    let mut saved = TURN_SAVED.lock().unwrap();
    if !saved.is_empty() || (x <= cx && y <= cy) || cx == 0 || cy == 0 { return; }
    let (x, y) = (x.max(cx), y.max(cy));
    let mut w = |a: u32, v: u32| { saved.push((a, mem.u32(a))); mem.set_u32(a, v); };
    w(0x639a88, (y as u32) << 16 | x as u32);
    w(0x63bc10, -x as u32); w(0x63bb4c, (x - 1) as u32); w(0x63bc14, (-x as f32).to_bits()); w(0x63bb50, ((x - 1) as f32).to_bits());
    w(0x639ad8, (-x as f32).to_bits()); w(0x639adc, ((x - 1) as f32).to_bits());
    w(0x63bc24, y as u32); w(0x63bb48, (1 - y) as u32); w(0x63bc20, ((1 - y) as f32).to_bits()); w(0x63bc1c, (y as f32).to_bits());
    w(0x639ae0, ((1 - y) as f32).to_bits()); w(0x639ae4, (y as f32).to_bits());
}
/// A step begins: the usual limits again.
pub fn turn_end(mem: &mut Mem) { for (a, v) in std::mem::take(&mut *TURN_SAVED.lock().unwrap()).into_iter().rev() { mem.set_u32(a, v); } }

/// The actor-cone words (0 unless its toggle is on), at the screen setup and at each level load (the focal 0x639a74 is
/// set by then; derived from the live aspect at level load): tans = the stored half width (0x639a84 low) and
/// the wide half width (0x639a88 low, set by the screen setup) over the focal; a focal not yet set leaves them 0.
fn set_actor_cone(mem: &mut a2m_gen_runtime::mem::Mem) {
    let (c, s) = if actor_cone_enabled() {
        let f = mem.f32(0x639a74) as f64;
        // the picture's own half width, not 0x639a88: the draw limits there may be wider (camera lead), and the cone decides which objects are awake
        let (w43, hw) = ((mem.u32(0x639a84) & 0xffff) as f64, (View::of(mem).wide / 2) as f64);
        if f > 0.0 && w43 > 0.0 && hw > 0.0 { cone_deltas(w43 / 2.0 / f, hw / f) } else { (0, 0) }
    } else { (0, 0) };
    mem.set_i32(ACTOR_CONE_C, c);
    mem.set_i32(ACTOR_CONE_S, s);
}

/// A corner as the game draws it: position (x and y in 2D units from the centre, depth), texture place, its divisor, colour.
pub type Corner = ([f32; 3], [f32; 2], f32, [f32; 4]);
pub fn end_credits(mem: &Mem) -> bool { mem.u32(HUD_MODE) == 0x5d }
/// The end credits' rings fill the 4:3 picture and end there (their outermost corners lie at 312 to 315 of 320); at these edges the picture is one
/// flat colour. For a triangle with an edge there: two triangles that carry the edge's own colour and texture on to the side, past any wide picture.
pub fn outer_strip(t: [Corner; 3]) -> Option<[Corner; 6]> {
    let far = |c: &Corner, side: f32| (300.0..330.0).contains(&(c.0[0] * side));
    let side = [1.0, -1.0].into_iter().find(|&k| t.iter().filter(|c| far(c, k)).count() == 2)?;
    let mut e = t.into_iter().filter(|c| far(c, side)); let (a, b) = (e.next()?, e.next()?);
    let out = |c: Corner| ([c.0[0] * 3.0, c.0[1], c.0[2]], c.1, c.2, c.3);
    Some([a, b, out(a), b, out(b), out(a)])
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_credits_edges_go_on() {
        let c = |x: f32, y: f32| ([x, y, -1819.0], [x / 1000.0, y], 1.0, [0.5, 0.5, 0.5, 1.0]);
        let s = super::outer_strip([c(-115.0, 0.0), c(-315.0, 5.0), c(-315.0, 304.0)]).unwrap();
        assert_eq!((s[0], s[1], s[2].0, s[2].1), (c(-315.0, 5.0), c(-315.0, 304.0), [-945.0, 5.0, -1819.0], [-0.315, 5.0]));
        assert!(super::outer_strip([c(-115.0, 0.0), c(-315.0, 5.0), c(0.0, 304.0)]).is_none());
        assert!(super::outer_strip([c(-312.0, 0.0), c(312.0, 5.0), c(0.0, 304.0)]).is_none());
    }
    use super::*;
    #[test]
    fn a_fast_turn_moves_the_limits_out() {
        // no turn: the picture's own edge; a wider turn, a wider limit; a cut: none
        assert_eq!(turned_limit(341.0, 512.0, 0.0), 341);
        let (a, b) = (turned_limit(341.0, 512.0, 0.05), turned_limit(341.0, 512.0, 0.2)); assert!(341 < a && a < 441 && b > 441, "{a} {b}");
        assert_eq!((turned_limit(341.0, 512.0, 1.0), turned_limit(341.0, 0.0, 0.1)), (0, 0));
        // a point at the old view's edge is inside the limits after the turn
        let (f, turn) = (512.0f64, 0.2f64); let edge = (341.0 / f).atan() + turn; assert!(f * edge.tan() < b as f64);
    }
    #[test]
    fn what_the_last_view_leaves_behind() {
        let h = [427.0, 240.0]; let (o, z) = ([0.0; 3], [0.0, 0.0, 1000.0]); let see = |e1, d1| left_behind(h, 512.0, (o, z), (e1, d1));
        assert_eq!(see(o, z), [427, 240]);
        assert_eq!(see([0.0, 0.0, 180.0], z), [427, 240], "a run");
        // ahead by 450: a corner at 500 is only half as far away now
        assert_eq!(see([0.0, 0.0, 450.0], z), [854, 480]);
        // to the side by 0.2: the edge goes further out than by the angle on the middle line alone
        let s = see(o, [0.2f64.sin() * 1e3, 0.0, 0.2f64.cos() * 1e3]); let line = 512.0 * ((427.0f64 / 512.0).atan() + 0.2).tan(); assert!(s[0] as f64 >= line && s[0] < 700 && s[1] > 240, "{s:?} {line}");
        assert_eq!(see(o, [1000.0, 0.0, 200.0]), [0, 0], "a cut");
        // steeply down and round by half a radian: the picture turns about its middle, the angles alone (0.5 to the side) would say something else
        let down = |a: f64| [a.sin() * 200.0, 1000.0, a.cos() * 200.0]; let t = left_behind(h, 512.0, (o, down(0.0)), (o, down(0.5))); assert!(t[0] < 700 && t[1] > 340 && t[1] < 600, "{t:?}");
        assert_eq!(left_behind(h, 0.0, (o, z), (o, z)), [0, 0]);
    }
    #[test]
    fn margin_rule() {
        // smooth frames need the wider limits, in 4:3 too; the lead is a widescreen option, and the original's path never gets them
        assert!(margin(true, false, true) && margin(true, true, false) && margin(false, false, true));
        assert!(!margin(true, false, false) && !margin(false, true, false) && !margin(false, false, false));
    }
    #[test]
    fn a_piece_keeps_its_side() {
        assert_eq!([-244, -220, -200, -160, -25, -20, -16, 0, 5, 112, 132, 138, 176, 200, 215].map(rest_side), [-1, -1, -1, -1, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1]);
        let mut m = Mem::default();
        for page in [0x4ce000u32, 0x4cf000, 0x4d5000, 0x700000] { m.add(page, vec![0u8; 0x1000]); }
        assert_eq!((sprite_side(&m, 0x700000), piece_side(&m, 0x700034)), (None, None));   // empty tables: nothing is a HUD piece
        m.set_u32(HUD_MODE, 0x5d);   // the end credits: the same slots hold the lettering
        m.set_u32(SPRITES + 4 * 12, 0x700000 + 0x40 * 12); assert_eq!(sprite_side(&m, 0x700000 + 0x40 * 12), None);
        m.set_u32(HUD_MODE, 9);
        for i in [4u32, 12, 26] { m.set_u32(SPRITES + 4 * i, 0x700000 + 0x40 * i); }
        m.write_bytes(0x4cec4c, &[176, 0, 70, 0, 11, 252]);   // 176, 70, sprites 11 to 14, right-aligned
        m.write_bytes(0x4ceda8, &[4, 1]); m.set_i16(SPRITE_REST + 4, -244); m.set_i16(SPRITE_REST + 4 * 4, -30);
        assert_eq!(sprite_side(&m, 0x700000 + 0x40 * 12), Some((12, 1)));
        assert_eq!(sprite_side(&m, 0x700000 + 0x40 * 4), Some((4, -1)), "the fill goes with its frame");
        for (x, side) in [(-160, -1), (138, 1)] { m.set_i16(SPRITE_REST + 4 * 26, x); assert_eq!(sprite_side(&m, 0x700000 + 0x40 * 26), Some((26, side))); }
        // a 3D piece by its second node
        m.set_u32(PIECES + 8, 0x700800); m.set_u32(0x70089c, 0x700900); m.set_u32(0x700900, 0x700a00); m.set_i16(PIECE_REST + 12, 215);
        assert_eq!((piece_side(&m, 0x700a34), piece_side(&m, 0x700b34)), (Some((2, 1)), None));
    }
    #[test]
    fn one_view() {
        let v = View::of_word(480 << 16 | 640);
        assert_eq!((v, v.word(), v.extra(), v.shift()), (View { w: 640, h: 480, wide: 854 }, 480 << 16 | 854, 107.0, 107));
        assert_eq!(View::new(1000, 480).extra(), 0.0);
        assert_eq!((from_env(Some("16:10"), None), width(480, shape_for(Some("16:10"), None))), (Ok((true, "original".into())), 768));
        // 21:9: the same rules, only wider
        assert_eq!([240, 480, 600, 768].map(|h| width(h, ULTRA)), [574, 1146, 1434, 1834]); let u = View::at(640, 480, ULTRA);
        assert_eq!((u.word(), u.extra(), u.shift()), (480 << 16 | 1146, 253.0, 253)); assert_eq!(menu_text_ext(640, 1146), 203);
        // the cone at the wider edge keeps the original's margin too, and what lies beside the picture is still within the far objects' view (tan 1.5)
        let tw = 573.0 / 400.0; let (c, s) = cone_deltas(0.8, tw); let (c, s) = ((0xd7a + c) as f64 / 4096.0, (0x8a0 + s) as f64 / 4096.0); assert!((c * tw - s - (0xd7a as f64 / 4096.0 * 0.8 - 0x8a0 as f64 / 4096.0)).abs() < 1e-3 && tw < 1.5);
        assert_eq!((from_env(Some("21:9"), None), from_env(Some("32:9"), None).is_err()), (Ok((true, "original".into())), true));
        // the screen's own shape: whole at 16:9, 21:9 of either kind and 16:10; never narrower than the game's, never wider than 21:9
        for (s, w) in [(Some((1920, 1080)), 854), (Some((2560, 1440)), 854), (Some((3440, 1440)), 1146), (Some((2560, 1080)), 1138), (Some((1280, 800)), 768), (Some((1024, 768)), 640), (Some((1080, 1920)), 640), (Some((5120, 1440)), 1146), (None, 854), (Some((0, 0)), 854)] {
            assert_eq!(width(480, shape_for(None, s)), w, "{s:?}"); assert_eq!((shape_for(Some("16:9"), s), shape_for(Some("21:9"), s), shape_for(Some("on"), s)), (HD, ULTRA, screen_shape(s)));
        }
        assert_eq!(View::at(640, 480, (4, 3)).extra(), 0.0);
    }
    #[test]
    fn player_two_moves_as_far_as_the_picture_goes() {
        assert_eq!([0, 300, -300, 301, -553, 553, 554, -900, i16::MIN].map(|x| within(x, 1146)), [0, 300, -300, 300, -300, 300, 554, -900, i16::MIN]);
        assert_eq!(([407, 408].map(|x| within(x, 854)), [301, 320].map(|x| within(x, 640))), ([300, 408], [301, 320]), "16:9, and 4:3 as the original");
    }
    #[test]
    fn only_edge_sprites_move() {
        // measured in the 2D space x 1.25: credits tiles, a boss bar, a head
        assert!(!moves(&[62, 186, 62, 186], 1.25) && !moves(&[-186, -62, -186, -62], 1.25) && !moves(&[-62, 62, -62, 62], 1.25));
        assert!(moves(&[-244, -105, -244, -105], 1.25) && moves(&[132, 247, 132, 247], 1.25));
    }

    #[test]
    fn cone_deltas_edge_equivalent() {
        assert_eq!(cone_deltas(0.8, 0.8), (0, 0));
        assert_eq!(cone_deltas(0.8, 0.7), (0, 0));
        // 16:9 at 854 x 480, focal 400: 0xbf8 / 0xa9f (41.6 deg)
        assert_eq!(cone_deltas(0.8, 427.0 / 400.0), (0xbf8 - 0xd7a, 0xa9f - 0x8a0));
        // the margin at the wide edge equals the original's at the 4:3 edge (to 4.12 rounding)
        let (c, s) = cone_deltas(0.8, 1.0675);
        let (cw, sw) = ((0xd7a + c) as f64 / 4096.0, (0x8a0 + s) as f64 / 4096.0);
        assert!((cw * 1.0675 - sw - (0xd7a as f64 / 4096.0 * 0.8 - 0x8a0 as f64 / 4096.0)).abs() < 1e-3);
    }

    #[test]
    fn widths_are_even_16_9() {
        assert_eq!(wide_w(480), 854); assert_eq!(wide_w(600), 1066); assert_eq!(wide_w(768), 1366); assert_eq!(wide_w(240), 426);
        for h in [240u32, 384, 480, 600, 768] { assert_eq!(wide_w(h) % 2, 0); assert!((wide_w(h) as f64 - h as f64 * 16.0 / 9.0).abs() <= 1.0); }
    }
    #[test]
    fn far_cap() {
        assert_eq!(far_cap_doubled(19000), 0x7fff);
        assert_eq!(far_cap_doubled(12000), 24000);
        assert_eq!(far_cap_doubled(32000), 0x7fff);
        assert_eq!(far_cap_doubled(40000), 40000);
        assert_eq!(draw_dist_from_env(None, "modern"), Ok(true));
        assert_eq!(draw_dist_from_env(None, "original"), Ok(false));
    }

    #[test]
    fn menu_text_ext_values() {
        assert_eq!(menu_text_ext(640, 640), 0);
        assert_eq!(menu_text_ext(640, 854), 86);   // 214 * 256 / 640 = 85.6
        assert_eq!(menu_text_ext(1024, 1366), 86); // 342 * 256 / 1024 = 85.5
        assert_eq!(menu_text_ext(800, 600), 0);
        assert_eq!(menu_text_from_env(None, "modern"), Ok(true));
        assert_eq!(menu_text_from_env(None, "original"), Ok(false));
        assert_eq!(menu_text_from_env(Some("off"), "modern"), Ok(false));
        assert!(menu_text_from_env(Some("x"), "modern").is_err());
    }

    #[test]
    fn presets() {
        assert_eq!(from_env(None, None).unwrap(), (false, "original".into()));
        assert_eq!(from_env(None, Some("modern")).unwrap(), (true, "modern".into()));
        assert_eq!(from_env(Some("on"), None).unwrap(), (true, "original".into()));
        assert_eq!(from_env(Some("off"), Some("modern")).unwrap(), (false, "modern".into()));   // the other Modern settings stay on
        assert_eq!(from_env(Some("on"), Some("modern")).unwrap(), (true, "modern".into()));
        assert!(from_env(Some("x"), None).is_err()); assert!(from_env(None, Some("x")).is_err());
    }
}
