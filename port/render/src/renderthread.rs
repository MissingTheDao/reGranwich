//! The Modern render thread (smooth frames phase 1: Modern only, Original keeps the single-thread path).
//! The renderer (retro-gl11 on
//! retro-wgpu) is created, used and dropped on its own thread; the game thread keeps the GL state machine and sends one
//! ordered stream of renderer calls. The loop is free-running: it applies every queued call, keeps the newest presented
//! frame and redraws / presents it every vblank (the swap-return times feed retro-hfr's vblank grid). Teardown
//! : `Drop` sends `Quit` and joins, so the renderer is gone before the window; a dead render
//! thread ends the game with its message. Game-agnostic.

use retro_gl11::render::{GlRenderer, OutputConfig, PostAa};
use retro_gl11::state::{Op, Vertex};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TryRecvError};

static WANTED: AtomicBool = AtomicBool::new(false);
/// Whether the live presenter runs on the render thread (native_run sets it from REGRANWICH_HFR / the preset).
pub fn configure(on: bool) { WANTED.store(on, Relaxed); }

/// frame-rate setting: how the render thread paces its presents. Settings: FPS (0 =
/// the display's rate) and VSYNC; the launcher's Frame rate row writes them (Vsync / 30 / 60 / ... / Unlimited).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pace {
    /// vsync on, one present per vblank (the default; blend time from retro_hfr::VbGrid)
    Vsync,
    /// at most the game's tick rate: vsync on, one present per game frame, no blending (alpha 1)
    Ticks,
    /// vsync off, presents on a fixed grid of this rate (blend time = the grid deadline)
    Cap(f64),
    /// vsync off, as fast as it goes (blend time = now)
    Unlimited,
}
impl Pace {
    /// From the settings: `fps` (0 = display rate), `vsync`, the display's refresh (0 = unknown) and the tick rate. A cap
    /// within 1 % of the refresh, or with the refresh unknown, takes the vsync path (a timer against vblank beats).
    pub fn from_settings(fps: i32, vsync: bool, display_hz: f32, tick_hz: f64) -> (Pace, &'static str) {
        if fps <= 0 { return if vsync { (Pace::Vsync, "vsync") } else { (Pace::Unlimited, "unlimited") }; }
        let n = fps as f64;
        if n <= tick_hz { return (Pace::Ticks, "at or below the tick rate: one present per game frame"); }
        if display_hz <= 0.0 { return (Pace::Vsync, "display rate unknown: vsync"); }
        if (n - display_hz as f64).abs() <= 0.01 * display_hz as f64 { return (Pace::Vsync, "within 1 % of the display rate: vsync"); }
        if n > display_hz as f64 { return (Pace::Cap(n), "above the display rate: may tear"); }
        (Pace::Cap(n), "capped")
    }
    pub fn vsync(&self) -> bool { matches!(self, Pace::Vsync | Pace::Ticks) }
}
static PACE: std::sync::Mutex<Pace> = std::sync::Mutex::new(Pace::Vsync);
pub fn configure_pace(p: Pace) { *PACE.lock().unwrap() = p; }
/// Black pixels of the lower half: left quarter, right quarter, between.
fn lower_black(rgba: &[u8], w: usize) -> [u32; 3] {
    let clear = crate::env_set!("REGRANWICH_DIAG_CLEAR");
    let mut out = [0; 3]; let rows = rgba.chunks_exact(w * 4); let h = rows.len();
    for row in rows.skip(if crate::env_set!("REGRANWICH_DIAG_BLACK_ALL") { 0 } else { h / 2 }) {
        let mut n = [0u32; 3];
        for (x, p) in row.chunks_exact(4).enumerate() { if if clear { p[0] > 250 && p[1] < 5 && p[2] > 250 } else { p[0] as u32 + p[1] as u32 + p[2] as u32 <= 6 } { n[if x < w / 4 { 0 } else if x >= w - w / 4 { 1 } else { 2 }] += 1; } }
        if n.iter().sum::<u32>() * 10 < w as u32 * 9 { for i in 0..3 { out[i] += n[i]; } }
    }
    out
}
static DISPLAY: AtomicU32 = AtomicU32::new(0);
/// The display's refresh, for the log's late pictures (0 = unknown).
pub fn configure_display(hz: f32) { DISPLAY.store(hz.to_bits(), Relaxed); }
fn display_ms() -> f64 { let h = f32::from_bits(DISPLAY.load(Relaxed)); if h > 0.0 { 1000.0 / h as f64 } else { 0.0 } }
pub fn pace() -> Pace { *PACE.lock().unwrap() }

/// A fixed present grid (pure; times in seconds on any clock): `target` is the next deadline; `presented` advances it by
/// exactly one period, re-anchoring to `now` + period (no catch-up burst) when more than a period late.
#[derive(Clone, Copy, Debug)]
pub struct DeadlineGrid { period: f64, next: Option<f64> }
impl DeadlineGrid {
    pub fn new(hz: f64) -> DeadlineGrid { DeadlineGrid { period: 1.0 / hz, next: None } }
    pub fn target(&mut self, now: f64) -> f64 { *self.next.get_or_insert(now + self.period) }
    pub fn presented(&mut self, now: f64) {
        let t = self.target(now) + self.period;
        self.next = Some(if now > t { now + self.period } else { t });
    }
}
pub fn wanted() -> bool { WANTED.load(Relaxed) }

/// Level-load generation (the game's loader exits; a pair never spans one). Counted by the exit hook.
pub static LEVEL_GEN: AtomicU32 = AtomicU32::new(0);

/// The window's raw handles, moved to the render thread (the window itself stays on the main thread and outlives the
/// renderer: `RenderThread::drop` joins before the window goes).
struct SendHandles(retro_wgpu::present::WindowHandles);
// SAFETY: only the handles move; they are used to create the surface on the render thread while the window lives.
unsafe impl Send for SendHandles {}

/// What a frame shows: the game's 3D / GL frame, or the GDI window surface (menus, loading screens: never paired).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { World, Surface }

/// Live runs, every preset (it changes nothing in the game): this thread stays on the fast cores of a CPU with fast and slow ones
/// (BBLIT big_cores; retro-cores). REGRANWICH_BIG_CORES=0: off.
pub fn pin_fast(who: &str) {
    if std::env::var("REGRANWICH_BIG_CORES").as_deref() == Ok("0") { eprintln!("live: {who}: core choice off"); return; }
    eprintln!("live: {who}: {}", retro_cores::pin_current_thread());
}

/// One renderer call, in the order the game thread made it.
pub enum Msg {
    /// a drawn frame; it is shown from the next `Present` on
    Frame { v: Vec<Vertex>, ops: Vec<Op>, proj: [f32; 16], vp: (i32, i32, i32, i32), tick: retro_hfr::Tick, kind: Kind, fk: Option<crate::hfrblend::FrameKeys> },
    /// the game presented: the last `Frame` becomes the shown one; with `shot`, the next present is read back to
    /// `<shot>_<w>x<h>.rgba`
    Present { shot: Option<std::path::PathBuf> },
    TexImage { name: u32, w: u32, h: u32, rgba: Vec<u8> },
    DeleteTexture(u32),
    Resize(u32, u32),
    ResizeSurface(u32, u32),
    Output(OutputConfig),
    /// texture filter: (anisotropy, 0 = no mips; edge bleed rings)
    TextureFilter(u16, u32),
    /// texture filter: how cut-out edges are drawn
    CutoutEdges(retro_gl11::render::CutoutEdges),
    /// texture filter: this texture is text / HUD, it keeps its texels and one level
    MarkHud(u32),
    /// diagnostic: panic on the render thread (REGRANWICH_DIAG_PANIC=render, the forced-panic exit test)
    Panic,
    Quit,
}

/// A frame held for showing (phase 2 blends the previous and the newest one).
struct Held { v: Vec<Vertex>, ops: Vec<Op>, proj: [f32; 16], vp: (i32, i32, i32, i32), tick: retro_hfr::Tick, kind: Kind, tex_gen: u64, fk: Option<crate::hfrblend::FrameKeys> }

/// smooth frames phase 2: the screen-displacement guard (px per tick), from the valley of the census's world displacement
/// histogram (log2 bucket 13 = 4,096-8,191 px). Provisional, logged as `far`.
const MAX_DISP: f32 = 8192.0;
/// the deformation snap (blendcore::Limits, provisional)
/// the pose-switch snap share (counted over a played stretch: character-pairs by collapsing share: < 5 % 13,196, 5-10 % 32, >= 10 % 37)
const COLLAPSE_SHARE: f32 = 0.10;
/// ... with at least 3 collapsing triangles (coll1: 36 of the 37 >= 10 % pairs have >= 4)
const COLLAPSE_MIN: u32 = 3;

#[derive(Default, Debug)]
struct PlaceTotals { placed: u64, fresh: u64, checked: u64, bad: u64, worst: f64, lines: u64, limb: u64, limb_checked: u64, limb_bad: u64, limb_worst: f64 }
/// REGRANWICH_FADE_SWITCH=off (diagnostic): the fade-in by BBLIT's rule alone, as before the distance fades
fn fade_switch() -> bool { static W: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *W.get_or_init(|| std::env::var("REGRANWICH_FADE_SWITCH").as_deref() != Ok("off")) }
fn world_place() -> bool { static W: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *W.get_or_init(|| std::env::var("REGRANWICH_WORLD_PLACE").as_deref() != Ok("off")) }
/// REGRANWICH_LIMB_PLACE=off (diagnostic): points a body part newly shows move with the part's other points, as before
fn limb_place() -> bool { static W: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *W.get_or_init(|| std::env::var("REGRANWICH_LIMB_PLACE").as_deref() != Ok("off")) }

/// Why a (prev, shown) pair does not blend (counted per pair, printed at exit).
#[derive(Default, Debug)]
struct Drops { turn_switched: u64, split: u64, place: PlaceTotals, sprites: SpriteCensus, snap_logged: u32, snaps: u64, tear_class: [u64; 4], diag: crate::blendcore::Diag, tears: u64, stale: u64, blended: u64, no_keys: u64, surface: u64, tex: u64, not_consecutive: u64, pair_rule: u64, cut_hint: u64, cut_scripted: u64, cut_backstop: u64, persp: u64 }

/// Sprite census: class-2 corners keyed in B, of them matched in A; record lifetimes in builds;
/// matched corners' displacement (log2 buckets of view units).
#[derive(Default, Debug)]
struct SpriteCensus { newborn: u64, changed: u64, keyed: u64, matched: u64, partial: u64, life: std::collections::HashMap<u32, (u32, u32)>, disp: std::collections::BTreeMap<u32, u64> }
impl SpriteCensus {
    fn summary(&self) -> String {
        let mut lt: std::collections::BTreeMap<u32, u64> = std::collections::BTreeMap::new();
        for (a, b) in self.life.values() { let n = b - a + 1; *lt.entry(if n < 1 { 0 } else { 32 - n.leading_zeros() }).or_insert(0) += 1; }
        format!("sprites unmatched: newborn record {} / record present in A with another frame or ordinal {}; keyed {} matched {} ({:.1} %) partial quads (corners) {}; records {}; lifetime log2 buckets (builds) {:?}; displacement log2 buckets {:?}",
            self.newborn, self.changed, self.keyed, self.matched, 100.0 * self.matched as f64 / self.keyed.max(1) as f64, self.partial, self.life.len(), lt, self.disp)
    }
}

/// diagnostic: tick A's position of a key (linear search; tear log only)
fn a_index_pos(a_pos: &[[f32; 3]], a_keys: &[Option<crate::blendcore::VKey>], k: Option<crate::blendcore::VKey>) -> Option<[f32; 3]> {
    let k = k?;
    a_keys.iter().position(|x| *x == Some(k)).map(|i| a_pos[i])
}

/// The pair (prev = tick A, shown = tick B) prepared once when B becomes shown; None = B is drawn as it is.
/// draw distance fade-in, once per new game frame B: the class-1 objects' vertices (object root, view z) go to
/// `FadeIn::scan`. "On screen from the previous camera": the world is static, so the A <- B view change is the rigid fit
/// of the matched world vertices (class 0, eye B -> eye A); a vertex is in A when that maps it in front of the near
/// plane and A's projection puts it inside the viewport. No fit (no A, a cut, too few world vertices): `test` false.
/// The wrapper 0x408990's output (x, y scaled by -focal / z, z) back to view space.
fn unproject(p: [f32; 3], focal: f64) -> [f64; 3] { let k = -(p[2] as f64) / focal; [p[0] as f64 * k, p[1] as f64 * k, p[2] as f64] }

fn fade_scan(fade: &mut crate::fadein::FadeIn, a: Option<&Held>, b: &Held) {
    let Some(fb) = b.fk.as_ref() else { return };
    let key = |v: &Vertex, f: &crate::hfrblend::FrameKeys| if v.src == u32::MAX { None } else { f.keys.get(v.src as usize).copied() };
    let mut fit = None;
    if let Some((a, fa)) = a.and_then(|a| a.fk.as_ref().map(|f| (a, f))) {
        if !fb.cut && a.kind == Kind::World && b.kind == Kind::World && b.tick.build == a.tick.build.wrapping_add(1) {
            let mut pa: std::collections::HashMap<(u64, u32), [f64; 3]> = std::collections::HashMap::new();
            // the wrapper's output is (x, y) x (-focal / z), z: back to view space with each frame's focal
            let (ffa, ffb) = (fa.focal as f64, fb.focal as f64);
            for v in &a.v { if let Some(k) = key(v, fa) { if k.class == 0 && v.pos[2] < -1.0 { pa.insert((k.id, k.pass), unproject(v.pos, ffa)); } } }
            let mut pairs = Vec::new();
            for v in &b.v { if let Some(k) = key(v, fb) { if k.class == 0 && v.pos[2] < -1.0 { if let Some(p) = pa.get(&(k.id, k.pass)) { pairs.push((unproject(v.pos, ffb), *p)); } } } }
            // accepted when the matched world vertices re-project within 8 px of where A drew them (median; the wrapper
            // rounds screen x / y; replay fsh-diag: refusals at 2 px were a continuum 2.0-2.6 px, clear failures from
            // 8.7 px; an 8 px error only misjudges objects within 8 px of the screen edge)
            if pairs.len() >= 16 && ffa > 0.0 && ffb > 0.0 {
                if let Some(f) = crate::blendcore::RigidFit::fit_raw_pub(&pairs) {
                    let mut e: Vec<f64> = pairs.iter().filter_map(|(pb, pa)| {
                        let q = f.apply(pb.map(|x| x as f32)).map(|x| x as f64);
                        (q[2] < -1.0 && pa[2] < -1.0).then(|| { let (kq, ka) = (-ffa / q[2], -ffa / pa[2]); ((q[0] * kq - pa[0] * ka).powi(2) + (q[1] * kq - pa[1] * ka).powi(2)).sqrt() })
                    }).collect();
                    e.sort_by(f64::total_cmp);
                    let med = e.get(e.len() / 2).copied().unwrap_or(f64::MAX);
                    if med <= 8.0 { fit = Some((f, a.proj, ffa, ffb)); }
                    else if crate::env_set!("REGRANWICH_DIAG_FADEFIT") { eprintln!("fadefit build {}: refused, median re-projection {med:.2} px ({} pairs)", b.tick.build, e.len()); }
                }
            }
            if fit.is_none() && crate::env_set!("REGRANWICH_DIAG_FADEFIT") && b.tick.build % 25 == 0 {
                let n = pairs.len().max(1) as f64;
                let mut cb = [0.0; 3]; let mut ca = [0.0; 3];
                for (p, q) in &pairs { for c in 0..3 { cb[c] += p[c] / n; ca[c] += q[c] / n; } }
                let mut d: Vec<f64> = pairs.iter().map(|(p, q)| (0..3).map(|c| (p[c] + ca[c] - cb[c] - q[c]).powi(2)).sum::<f64>().sqrt()).collect();
                d.sort_by(f64::total_cmp);
                let raw = crate::blendcore::RigidFit::fit_raw_pub(&pairs);
                let rr = raw.map(|f| { let mut e: Vec<f64> = pairs.iter().map(|(p, q)| { let r = f.apply(p.map(|x| x as f32)); (0..3).map(|c| (r[c] as f64 - q[c]).powi(2)).sum::<f64>().sqrt() }).collect(); e.sort_by(f64::total_cmp); (e[e.len() / 2], e[e.len() * 9 / 10], e[e.len() - 1]) });
                eprintln!("fadefit build {}: {} world pairs; translation residual median {:.2} p90 {:.2} max {:.2}; rigid residual (median, p90, max) {:?}", b.tick.build, pairs.len(), d.get(d.len() / 2).copied().unwrap_or(0.0), d.get(d.len() * 9 / 10).copied().unwrap_or(0.0), d.last().copied().unwrap_or(0.0), rr);
            }
        }
    }
    let objs: Vec<(usize, u64, f32)> = b.v.iter().enumerate().filter_map(|(i, v)| key(v, fb).filter(|k| k.class == 1 && k.obj != 0).map(|k| (i, k.obj as u64, v.pos[2]))).collect();
    let verts: Vec<(u64, f32)> = objs.iter().map(|&(_, o, z)| (o, z)).collect();
    let mut in_a = |i: usize| -> bool {
        let Some((f, p, ffa, ffb)) = fit.as_ref() else { return false };
        let e = unproject(b.v[objs[i].0].pos, *ffb);
        let q = f.apply(e.map(|x| x as f32));
        if !(q[2] < -8.0) { return false; }
        // back to the wrapper's screen form with A's focal
        let k = -(*ffa as f32) / q[2];
        let q = [q[0] * k, q[1] * k, q[2]];
        // column-major GL projection
        let c = |r: usize| p[r] * q[0] + p[4 + r] * q[1] + p[8 + r] * q[2] + p[12 + r];
        let w = c(3);
        if !(w > 0.0) { return false; }
        (c(0) / w).abs() <= 1.0 && (c(1) / w).abs() <= 1.0
    };
    fade.scan(b.tick.build, fb.level, fit.is_some(), fb.cut, &verts, &mut in_a);
    for &r in &fb.known { fade.known(b.tick.build, r as u64); }
    for o in fade.starting(b.tick.build) {
        let near = objs.iter().filter(|x| x.1 == o).map(|x| -x.2).fold(f32::MAX, f32::min);
        let shadow = b.v.iter().filter(|v| v.src != u32::MAX && fb.keys.get(v.src as usize).is_some_and(|k| k.class == 3 && k.obj as u64 == o)).count();
        if census() { eprintln!("fade-in: build {} object {o:x} starts (nearest depth {near:.0}; camera fit {}; shadow vertices {shadow})", b.tick.build, fit.is_some()); }
    }
}

/// Distance fades: an object the game stopped drawing for distance, drawn on from its last mesh while it fades out. It stands still; only the
/// camera's move (blendcore::Place, room vertices) carries it from step to step.
/// REGRANWICH_DIAG_GHOST=1: every ghost's life in the log (diagnostic)
fn diag_ghost() -> bool { static W: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *W.get_or_init(|| std::env::var_os("REGRANWICH_DIAG_GHOST").is_some()) }
struct Ghost { obj: u64, draws: Vec<retro_gl11::state::DrawCall>, v: Vec<Vertex>, a: Vec<[f32; 3]>, b: Vec<[f32; 3]> }

/// Once per step, after `fade_scan`: the game's distance switches start, turn round or end fades, and the ghosts move with the camera.
/// Whether a triangle's box on the screen overlaps the picture (column-major GL projection; a corner without a place there: yes).
fn reaches_picture(t: &[Vertex], p: &[f32; 16]) -> bool {
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for v in t {
        let c = |r: usize| p[r] * v.pos[0] + p[4 + r] * v.pos[1] + p[8 + r] * v.pos[2] + p[12 + r]; let w = c(3);
        if !(w > 0.0) { return true; }
        for i in 0..2 { lo[i] = lo[i].min(c(i) / w); hi[i] = hi[i].max(c(i) / w); }
    }
    (0..2).all(|i| lo[i] <= 1.0 && hi[i] >= -1.0)
}
/// camera lead: the step's camera lead as it is shown (none while the camera is held; none when the test order has turned the scene already)
fn shown_lead(h: &Held) -> Option<crate::camlead::Motion> { if crate::camlead::before() { return None; } h.fk.as_ref().filter(|k| !k.lead_held).and_then(crate::camlead::motion) }
fn fade_switches(fade: &mut crate::fadein::FadeIn, ghosts: &mut Vec<Ghost>, a: Option<&Held>, b: &Held, n: &mut [u64; 4]) {
    let build = b.tick.build;
    let pair = a.and_then(|a| Some((a, a.fk.as_ref()?, b.fk.as_ref()?))).filter(|(a, fa, fb)| !fb.cut && fa.level == fb.level && a.kind == Kind::World && b.kind == Kind::World && build == a.tick.build.wrapping_add(1));
    let Some((a, fa, fb)) = pair else { if diag_ghost() && !ghosts.is_empty() { eprintln!("ghost: build {build} all {} end (no pair: cut {:?})", ghosts.len(), b.fk.as_ref().map(|f| f.cut_why.clone())); } fade.settle(build, true); ghosts.clear(); return };
    fade.settle(build, false);
    // tick A's view -> tick B's view: the placement with the two ticks swapped
    let fwd = crate::blendcore::Place::new(&fb.rooms, &fa.rooms, fb.focal, fa.focal);
    let mv = |v: &[[f32; 3]]| -> Option<Vec<[f32; 3]>> { let f = fwd.as_ref()?; v.iter().map(|p| f.by_camera(*p)).collect() };
    ghosts.retain_mut(|g| { if diag_ghost() { eprintln!("ghost: build {build} object {:x} going {} shown {:.3} moved {}", g.obj, fade.going(g.obj, build), fade.shown(g.obj, build, 0.0), mv(&g.b).is_some()); } if !fade.going(g.obj, build) { return false; } match mv(&g.b) { Some(x) => { g.a = std::mem::replace(&mut g.b, x); true } None => false } });
    let mut seen = std::collections::HashSet::new();
    // with the wider limits (camera lead, smooth frames) the game also draws beside the picture: only triangles that reach into it count as seen, or an
    // object that wakes just outside would fade in after it came into view
    let class1 = |v: &Vertex| if v.src == u32::MAX { None } else { fb.keys.get(v.src as usize).filter(|k| k.class == 1).map(|k| k.obj) };
    if crate::widescreen::margin_on() {
        // the picture as it is shown: with the step's lead (an object that wakes in the strip the lead uncovers fades in, 2026-12-24)
        let led = shown_lead(b).filter(|_| !fb.switched.is_empty()).map(|m| { let mut v = b.v.clone(); crate::camlead::apply(&mut v, fb, usize::MAX, &m); v }); let bv = led.as_ref().unwrap_or(&b.v);
        for op in &b.ops { if let Op::Draw(d) = op { if d.count % 3 == 0 {
            for t in bv[d.first as usize..(d.first + d.count) as usize].chunks_exact(3) { if let Some(o) = class1(&t[0]) { if reaches_picture(t, &b.proj) { seen.insert(o); } } }
        } } }
    } else { seen.extend(b.v.iter().filter_map(class1)); }
    for &(root, on) in &fb.switched {
        if diag_ghost() { eprintln!("ghost: build {build} switch {root:x} {} seen {} unkeyed vertices {}", if on { "on" } else { "off" }, seen.contains(&root), b.v.iter().filter(|v| v.src == u32::MAX && v.pos[2] < 0.0).count()); }
        let obj = root as u64;
        if on {
            if seen.contains(&root) { n[1] += ghosts.iter().any(|g| g.obj == obj) as u64; fade.switch(build, obj, true); n[0] += 1; }
            ghosts.retain(|g| g.obj != obj);
        } else if !seen.contains(&root) && !ghosts.iter().any(|g| g.obj == obj) {
            let of = |i: u32| { let v = &a.v[i as usize]; v.src != u32::MAX && fa.keys.get(v.src as usize).is_some_and(|k| (k.class == 1 || k.class == 3) && k.obj == root) };
            let mut g = Ghost { obj, draws: Vec::new(), v: Vec::new(), a: Vec::new(), b: Vec::new() };
            for op in &a.ops { if let Op::Draw(d) = op { if d.count % 3 == 0 {
                let first = g.v.len() as u32;
                for t in (d.first..d.first + d.count).step_by(3) { if of(t) { for i in t..t + 3 { let mut v = a.v[i as usize]; v.src = u32::MAX; g.v.push(v); } } }
                let count = g.v.len() as u32 - first;
                if count > 0 { let mut d = *d; d.first = first; d.count = count; g.draws.push(d); }
            } } }
            if g.v.is_empty() { continue; }   // it was not in the picture
            g.a = g.v.iter().map(|v| v.pos).collect();
            match mv(&g.a) { Some(x) => { g.b = x; fade.switch(build, obj, false); n[2] += 1; if census() { eprintln!("fade-out: build {build} object {obj:x} starts ({} vertices) at {:.3}", g.v.len(), fade.shown(obj, build, 0.0)); } ghosts.push(g); } None => n[3] += 1 }
        }
    }
}

/// A corner moved in depth from `z`: its texture weight (q = a constant / depth, u and v times q) goes with it. A corner behind the camera has no depth here.
fn weigh(x: &mut Vertex, z: f32) { let n = x.pos[2]; if z < 0.0 && n < 0.0 && n != z { let r = z / n; x.q *= r; x.uv = x.uv.map(|t| t * r); } }
/// The corners of `v` were moved from where step `b` has them. The game weighs a texture by the depth of its corners; with the step's weights on moved
/// corners it lies wrong in the polygon and springs back at the next step: textures seemed to bend while the camera moved. A polygon with one weight for all
/// its corners is drawn without perspective by the game (or lies flat to the view) and stays as it is.
fn keep_perspective(v: &mut [Vertex], b: &[Vertex], ops: &[Op]) {
    for op in ops { let Op::Draw(d) = op else { continue }; if !d.key.textured || d.count % 3 != 0 { continue; }
        let r = d.first as usize..((d.first + d.count) as usize).min(b.len());
        for (v, b) in v[r.clone()].chunks_exact_mut(3).zip(b[r].chunks_exact(3)) { keep_triangle(v, b); } }
}
fn keep_triangle(v: &mut [Vertex], b: &[Vertex]) {
    if b.iter().all(|x| x.q == b[0].q) { return; }
    for (v, b) in v.iter_mut().zip(b) { (v.q, v.uv) = (b.q, b.uv); weigh(v, b.pos[2]); }
}

/// The ghosts' draws go behind the last draw of the world or an object, before what is laid over them (HUD, screen fade).
fn with_ghosts(ghosts: &[Ghost], fade: &crate::fadein::FadeIn, f: &Held, alpha: f32, v: &mut Vec<Vertex>, ops: Vec<Op>) -> Vec<Op> {
    let Some(fk) = f.fk.as_ref() else { return ops };
    let world = |o: &Op| matches!(o, Op::Draw(d) if (d.first..d.first + d.count).any(|i| f.v.get(i as usize).is_some_and(|v| v.src != u32::MAX && fk.keys.get(v.src as usize).is_some_and(|k| k.class <= 1))));
    let Some(at) = ops.iter().rposition(world) else { return ops };
    let mut add = Vec::new();
    for g in ghosts {
        let hide = crate::fadein::FadeIn::hide16(fade.shown(g.obj, f.tick.build, alpha as f64));
        if diag_ghost() { eprintln!("ghost: build {} object {:x} alpha {alpha:.3} hide {hide} at op {at} of {} depth {:.0}", f.tick.build, g.obj, ops.len(), g.b[0][2]); }
        if hide >= 16 { continue; }
        let base = v.len() as u32;
        for (i, x) in g.v.iter().enumerate() { let mut x = *x; let z = x.pos[2]; x.pos = std::array::from_fn(|c| g.a[i][c] + (g.b[i][c] - g.a[i][c]) * alpha); if x.q != 1.0 { weigh(&mut x, z); } v.push(x); }
        for d in &g.draws { let mut d = *d; d.first += base; d.key.fade = d.key.fade.max(hide); add.push(Op::Draw(d)); }
    }
    let mut out = ops; out.splice(at + 1..at + 1, add); out
}

/// The frame's draws split by object where an object is fading (its triangles' fade in sixteenths, retro-gl11's
/// ordered-dither `fade`); unchanged when nothing fades.
fn fade_ops(fade: &crate::fadein::FadeIn, f: &Held, alpha: f64) -> Option<Vec<Op>> {
    let fk = f.fk.as_ref()?;
    let obj = |i: usize| { let v = &f.v[i]; if v.src == u32::MAX { None } else { fk.keys.get(v.src as usize).filter(|k| (k.class == 1 || k.class == 3) && k.obj != 0).map(|k| k.obj as u64) } };
    let hide = |i: usize| obj(i).map_or(0, |o| crate::fadein::FadeIn::hide16(fade.shown(o, f.tick.build, alpha)));
    if !(0..f.v.len()).any(|i| hide(i) > 0) { return None; }
    let mut out = Vec::with_capacity(f.ops.len());
    for op in &f.ops {
        match op {
            Op::Draw(dc) if dc.count % 3 == 0 && dc.count > 0 => {
                let mut start = dc.first;
                let mut cur = hide(dc.first as usize);
                let end = dc.first + dc.count;
                let mut t = dc.first + 3;
                while t <= end {
                    let h = if t < end { hide(t as usize) } else { u8::MAX };
                    if h != cur {
                        let mut d = *dc; d.first = start; d.count = t - start; d.key.fade = d.key.fade.max(cur);
                        out.push(Op::Draw(d));
                        start = t; cur = h;
                    }
                    t += 3;
                }
            }
            o => out.push(o.clone()),
        }
    }
    Some(out)
}

/// The world's colours (z != 0) at another step of the screen fade. `light`: the PS1 light's factor, which the game's colours of up to 1 carry already; with 1 as the
/// limit the pictures between two steps of every fade lost what is brighter, and their tint with it (2026-12-29).
fn faded(v: &mut [Vertex], s: f32, light: f32) {
    if s != 1.0 { for x in v.iter_mut().filter(|x| x.pos[2] != 0.0) { for c in &mut x.color[..3] { *c = (*c * s).min(light.max(1.0)); } } }
}
fn prepare(a: Option<&Held>, b: &mut Held, drops: &mut Drops, total: &mut crate::blendcore::Stats) -> Option<crate::blendcore::Pair> {
    use crate::blendcore::{Index, Limits, Pair, VKey};
    let Some(fb) = b.fk.as_ref() else { drops.no_keys += 1; return None };
    drops.stale += fb.stale as u64;
    let Some(a) = a else { drops.no_keys += 1; eprintln!("hfr blend: drop no previous frame at build {}", b.tick.build); return None };
    let Some(fa) = a.fk.as_ref() else { drops.no_keys += 1; eprintln!("hfr blend: drop previous frame without keys at build {}", b.tick.build); return None };
    if a.kind != Kind::World || b.kind != Kind::World { drops.surface += 1; return None; }
    if a.tex_gen != b.tex_gen { drops.tex += 1; eprintln!("hfr blend: drop texture change at build {}", b.tick.build); return None; }
    // `jumped` and `cut` describe exactly the step A -> B
    if b.tick.build != a.tick.build.wrapping_add(1) { drops.not_consecutive += 1; return None; }
    // with a fixed in-between time (REGRANWICH_DIAG_ALPHA) the clock has no say: a step held up by other work would show another picture
    static FIXED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let mut bt = b.tick; if *FIXED.get_or_init(|| crate::env_set!("REGRANWICH_DIAG_ALPHA")) { bt.time = a.tick.time + 1.0 / 60.0; }
    if !retro_hfr::pair_ok(Some(a.tick), Some(bt), 1.0 / 30.0, &retro_hfr::Limits::default()) { drops.pair_rule += 1; eprintln!("hfr blend: drop pair rule at build {} (gap {:.1} ms, generation {} -> {})", b.tick.build, (b.tick.time - a.tick.time) * 1000.0, a.tick.generation, b.tick.generation); return None; }
    if fb.cut {
        use crate::cuthint::Cut;
        let n = match &fb.cut_why { Some(Cut::Scripted(_)) => &mut drops.cut_scripted, Some(Cut::Backstop(_)) => &mut drops.cut_backstop, _ => &mut drops.cut_hint };
        *n += 1;
        if drops.cut_hint + drops.cut_scripted + drops.cut_backstop <= 300 { eprintln!("hfr blend: camera cut at build {} rotation {:.3}: {:?}", b.tick.build, fb.cam_rot, fb.cut_why); }
        return None;
    }
    // subdivided midpoints carry no key (retro-gl11 PERSP): never on in this port; if it were, blending would tear
    if retro_gl11::state::PERSP.load(Relaxed) { drops.persp += 1; return None; }
    // room vertices by their room's matrices (REGRANWICH_WORLD_PLACE=off = matching only, to compare)
    let mut place = if world_place() { crate::blendcore::Place::new(&fa.rooms, &fb.rooms, fa.focal, fb.focal).map(|p| if limb_place() { p.limbs(&fa.limbs, &fb.limbs, &fb.first) } else { p }) } else { None };
    // room triangles that reach behind the last view (REGRANWICH_NEAR_SPLIT=off: as before 2026-12-29, to compare)
    if let (Some(p), true) = (place.as_mut(), crate::nearcut::on() && crate::env_once!("REGRANWICH_NEAR_SPLIT").as_deref() != Ok("off")) {
        let from = crate::nearcut::split(&mut b.v, &mut b.ops, b.fk.as_mut().unwrap(), fa.focal, |k, q| p.old(k, q));
        if !from.is_empty() { p.hidden = b.v.iter().enumerate().filter_map(|(i, x)| Some((i as u32, *from.get(&x.src)?))).collect(); drops.split += 1; }
    }
    let b = &*b; let fb = b.fk.as_ref().unwrap();
    // class 3, shadows and marks on the ground: until 2026-12-29 they stayed at the step while all else moved, and trembled (REGRANWICH_SHADOW_BLEND=off: so, to compare)
    static SHADOWS: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); let shadows = *SHADOWS.get_or_init(|| std::env::var("REGRANWICH_SHADOW_BLEND").as_deref() != Ok("off"));
    let key = |v: &Vertex, f: &crate::hfrblend::FrameKeys| -> Option<VKey> { if v.src == u32::MAX { None } else { f.keys.get(v.src as usize).copied().filter(|k| k.class != 3 || shadows) } };
    let a_pos: Vec<[f32; 3]> = a.v.iter().map(|v| v.pos).collect();
    let a_keys: Vec<Option<VKey>> = a.v.iter().map(|v| key(v, fa)).collect();
    let b_pos: Vec<[f32; 3]> = b.v.iter().map(|v| v.pos).collect();
    let b_keys: Vec<Option<VKey>> = b.v.iter().map(|v| key(v, fb)).collect();
    if crate::nodecensus::on() { crate::nodecensus::run(b.tick.build, (&a_pos, &a_keys, fa), (&b_pos, &b_keys, fb)); }
    let mut pair = Pair::new_placed(&Index::build(&a_pos, &a_keys), &b_pos, &b_keys, &fb.jumped, &Limits { max_disp: MAX_DISP, collapse_share: if crate::env_set!("REGRANWICH_DIAG_NODEFORM") { f32::INFINITY } else { COLLAPSE_SHARE }, collapse_min: COLLAPSE_MIN, rigid_est: crate::env_set!("REGRANWICH_DIAG_RIGIDEST"), front: true }, place.as_ref(), &fb.joints);   // rigid_est off: replays tclass2 / tclass3 raised estimate tears 24 -> 126 / 43
    if crate::nearcut::on() { let p = crate::nearcut::passed(&a.v, fa, &b.v, fb, |i| pair.source(i).map(|s| s.0)); pair.passed = p; }
    // stiff parts in fast turns (REGRANWICH_NODE_TURN=off: straight lines only, to compare)
    if crate::nodeturn::on() {
        let t0 = std::time::Instant::now();
        if let Some(t) = crate::nodeturn::Turn::new(&pair, &b_pos, &a_keys, &b_keys, fa, fb) {
            let us = t0.elapsed().as_micros();
            for (o, n, c) in &t.switched { drops.turn_switched += 1; if drops.turn_switched <= 60 { eprintln!("hfr blend: node turn skipped at build {}: object {o:x} node {n:x}, {c} points come from another object", b.tick.build); } }
            if crate::nodecensus::on() { let c = t.cracks(&pair, &pair.positions(0.5), &b_pos, &b_keys, fb); eprintln!("nodeturn {} worst {:.2} px, cracks {c:?} in {us} us, {} switched", b.tick.build, t.worst, t.switched.len()); }
            pair.turn = Some(t);
        }
    }
    let st = pair.stats;
    { let (s, p) = (&mut drops.place, pair.place); s.placed += p.placed as u64; s.fresh += p.fresh as u64; s.checked += p.checked as u64; s.bad += p.bad as u64; s.worst = s.worst.max(p.worst);
      s.limb += p.limb as u64; s.limb_checked += p.limb_checked as u64; s.limb_bad += p.limb_bad as u64; s.limb_worst = s.limb_worst.max(p.limb_worst);
      if p.bad > 0 { s.lines += 1; if s.lines <= 60 { eprintln!("hfr blend: placement at build {}: {} of {} checked room vertices more than 1 px off, worst {:.1}", b.tick.build, p.bad, p.checked, p.worst); } }
      if b.tick.build % 300 == 0 && census() { eprintln!("hfr blend: rooms placed {} vertices ({} without a match), checked {}, off by more than 1 px {}, worst {:.2} px; body parts placed {} points, checked {}, off by more than 1 px {}, worst {:.2} px", s.placed, s.fresh, s.checked, s.bad, s.worst, s.limb, s.limb_checked, s.limb_bad, s.limb_worst); } }
    for (t, x) in [(&mut total.blended, st.blended), (&mut total.unkeyed, st.unkeyed), (&mut total.unmatched, st.unmatched), (&mut total.ambiguous, st.ambiguous),
                   (&mut total.dup_in_b, st.dup_in_b), (&mut total.dup_in_a, st.dup_in_a), (&mut total.jumped, st.jumped), (&mut total.non_finite, st.non_finite),
                   (&mut total.far, st.far), (&mut total.obj_dup, st.obj_dup), (&mut total.deform, st.deform), (&mut total.estimated, st.estimated), (&mut total.est_root, st.est_root), (&mut total.est_rigid, st.est_rigid), (&mut total.est_behind, st.est_behind), (&mut total.sprite_partial, st.sprite_partial)] { *t = t.saturating_add(x); }
    // REGRANWICH_DIAG_DISP_BUILD=<build> (diagnostic, sprite-pop hunt): per (class, obj, node) of that pair, the matched
    // vertices' mean A - B displacement, count, mean B position
    if crate::env_once!("REGRANWICH_DIAG_DISP_BUILD").ok().and_then(|v| v.parse::<u32>().ok()) == Some(b.tick.build) {
        let idx = Index::build(&a_pos, &a_keys);
        let mut g: std::collections::BTreeMap<(u8, u32, u32), (f64, u32, [f64; 3])> = std::collections::BTreeMap::new();
        // per class and pass: the depth range of B's keyed vertices (is z in view units in every pass?)
        let mut zr: std::collections::BTreeMap<(u8, u32), (f32, f32, u32)> = std::collections::BTreeMap::new();
        for (i, k) in b_keys.iter().enumerate() {
            if let Some(k) = k { let e = zr.entry((k.class, k.pass)).or_insert((f32::MAX, f32::MIN, 0)); e.0 = e.0.min(b_pos[i][2]); e.1 = e.1.max(b_pos[i][2]); e.2 += 1; }
        }
        for ((c, ps), (lo, hi, n)) in &zr { eprintln!("hfr disp build {}: depth class {c} pass {ps:x}: {n} vertices, z {lo:.0} .. {hi:.0}", b.tick.build); }
        for (i, k) in b_keys.iter().enumerate() {
            let Some(k) = k else { continue };
            let Some(ap) = idx.lookup(k) else { continue };
            let d = ((ap[0] - b_pos[i][0]).powi(2) + (ap[1] - b_pos[i][1]).powi(2) + (ap[2] - b_pos[i][2]).powi(2)).sqrt() as f64;
            let e = g.entry((k.class, k.obj, k.node)).or_insert((0.0, 0, [0.0; 3]));
            e.0 += d; e.1 += 1; for c in 0..3 { e.2[c] += b_pos[i][c] as f64; }
        }
        for ((c, o, n), (d, cnt, p)) in g { eprintln!("hfr disp build {}: class {c} obj {o:x} node {n:x}: {cnt} vertices, mean move {:.0}, mean B ({:.0}, {:.0}, {:.0})", b.tick.build, d / cnt as f64, p[0] / cnt as f64, p[1] / cnt as f64, p[2] / cnt as f64); }
    }
    // sprite census; like all counting below only in test runs: it cost a second key index and several walks over all points a step, and wrote a growing list
    let census = census();
    if census {
        let idx = Index::build(&a_pos, &a_keys);
        let a_recs: std::collections::HashSet<u32> = a_keys.iter().flatten().filter(|k| k.class == 2).map(|k| k.obj).collect();
        for (i, k) in b_keys.iter().enumerate() {
            let Some(k) = k else { continue };
            if k.class != 2 { continue; }
            if idx.lookup(k).is_none() { if a_recs.contains(&k.obj) { drops.sprites.changed += 1; } else { drops.sprites.newborn += 1; } }
            drops.sprites.keyed += 1;
            let e = drops.sprites.life.entry(k.obj).or_insert((b.tick.build, b.tick.build)); e.1 = b.tick.build;
            if let Some(ap) = idx.lookup(k) {
                drops.sprites.matched += 1;
                let d = ((ap[0] - b_pos[i][0]).powi(2) + (ap[1] - b_pos[i][1]).powi(2) + (ap[2] - b_pos[i][2]).powi(2)).sqrt();
                *drops.sprites.disp.entry(if d < 1.0 { 0 } else { d.log2() as u32 + 1 }).or_insert(0) += 1;
            }
        }
        drops.sprites.partial += pair.stats.sprite_partial as u64;
        let n2 = b_keys.iter().flatten().filter(|k| k.class == 2).count();
        if n2 > 0 && crate::env_set!("REGRANWICH_DIAG_SPRITEBUILDS") { eprintln!("hfr blend: sprite build {} corners {n2}", b.tick.build); }
        if b.tick.build % 300 == 0 { eprintln!("hfr blend: {}", drops.sprites.summary()); }
    }
    drops.blended += 1;
    // screen fade check: do the world colours of matched vertices follow the two ticks' fade factors? And how far do the bars move?
    if let (true, Some(x), Some(y)) = (census, fa.fade, fb.fade) { if x != y && x > 0.0 {
        // corners shared by polygons of different colours say nothing (which colour belongs to which?): only those with one colour
        let one = |v: &[Vertex], k: &[Option<VKey>]| { let mut m: std::collections::HashMap<(u8, u32, u64), Option<[f32; 4]>> = Default::default();
            for (v, k) in v.iter().zip(k) { if let Some(k) = k { m.entry((k.class, k.pass, k.id)).and_modify(|e| if *e != Some(v.color) { *e = None }).or_insert(Some(v.color)); } } m };
        let (col, colb) = (one(&a.v, &a_keys), one(&b.v, &b_keys));
        let (mut hit, mut all) = (0u32, 0u32);
        let mut miss: std::collections::BTreeMap<(u8, u32, u32, i32), (u32, f32, f32)> = Default::default();
        for (v, k) in b.v.iter().zip(&b_keys) { if let Some(ca) = k.and_then(|k| { let k = (k.class, k.pass, k.id); colb.get(&k).copied().flatten()?; col.get(&k).copied().flatten() }) { for c in 0..3 { if v.pos[2] != 0.0 && ca[c] > 0.05 && ca[c] < 1.0 { all += 1; let ok = (v.color[c] / ca[c] - y / x).abs() < 0.03; hit += ok as u32;
            if !ok && crate::env_set!("REGRANWICH_DIAG_FADEMISS") { let k = k.unwrap(); let e = miss.entry((k.class, k.obj, k.pass, ((v.color[c] / ca[c]) * 20.0).round() as i32)).or_insert((0u32, 0f32, 0f32)); e.0 += 1; e.1 = ca[c]; e.2 = v.color[c]; } } } } }
        // REGRANWICH_DIAG_FADEMISS=1: who does not (class, object, pass, ratio): count, last colours A -> B
        let mut m: Vec<_> = miss.into_iter().collect(); m.sort_by_key(|x| std::cmp::Reverse(x.1.0));
        for ((c, o, p, r), (n, ca, cb)) in m.iter().take(8) { eprintln!("hfr fade miss build {}: class {c} obj {o:x} pass {p:x} ratio {:.2}: {n}, {ca:.3} -> {cb:.3}", b.tick.build, *r as f32 / 20.0); }
        eprintln!("hfr blend: fade {x:.4} -> {y:.4} at build {}: {hit} of {all} single-coloured corners' colours follow it", b.tick.build);
    } }
    if census {
        let ys = |v: &[Vertex], k: &[Option<VKey>]| -> Vec<f32> { v.iter().zip(k).filter(|(_, k)| k.is_some_and(|k| k.pass == 0x464c30)).map(|(v, _)| v.pos[1]).collect() };
        let (ya, yb) = (ys(&a.v, &a_keys), ys(&b.v, &b_keys));
        if !yb.is_empty() && ya != yb { eprintln!("hfr blend: cinema bars at build {}: {} -> {} vertices, largest move {:.0}", b.tick.build, ya.len(), yb.len(), ya.iter().zip(&yb).map(|(p, q)| (p - q).abs()).fold(0.0, f32::max)); }
    }
    if !census { return Some(pair); }
    // snap lines: the first 200, then one summary per 300 builds (they flooded the live log)
    if !pair.snapped.is_empty() {
        drops.snaps += 1;
        if drops.snaps <= 200 { eprintln!("hfr blend: snap at build {}: {:x?}", b.tick.build, pair.snapped); }
    }
    if b.tick.build % 300 == 0 && drops.snaps > 200 { eprintln!("hfr blend: {} snaps so far (lines after the first 200 suppressed)", drops.snaps); }
    // attribution: tears by class / status, mixed object triangles, mid-blend edge ratios, roots
    let dg = pair.diag(&b_keys);
    for c in 0..2 { for m in 0..2 { drops.diag.tear[c][m] += dg.tear[c][m]; } }
    drops.diag.mixed_obj_tris += dg.mixed_obj_tris;
    // per character and pair: the share of its fully matched triangles collapsing below 0.5 (twentieths; census only)
    for (o, (n, c)) in &dg.collapse {
        if *n >= 8 {
            let f = (*c as f32 / *n as f32 * 20.0).floor() as usize;
            drops.diag.mid_ratio_char[f.min(20)] += 1;
            if f >= 2 && *c >= COLLAPSE_MIN && drops.tears < 100000 { eprintln!("hfr blend: collapse at build {} root {o:x}: {c} of {n} triangles", b.tick.build); }
        }
    }
    for k in 0..21 { drops.diag.mid_ratio[k] += dg.mid_ratio[k]; }
    if b.tick.build % 300 == 0 {
        let mut r: Vec<(u32, u32)> = dg.roots.iter().map(|(a, b)| (*a, *b)).collect(); r.sort_by(|x, y| y.1.cmp(&x.1));
        eprintln!("hfr blend: roots at build {}: {} groups, largest (root, vertices) {:x?}", b.tick.build, r.len(), &r[..r.len().min(6)]);
    }
    // the mismatch detector: triangles whose tick-A shape is far larger than their tick-B one (logged with the key)
    let (n, worst) = pair.tears();
    drops.tears += n as u64;
    if n > 0 { let c = pair.tear_classes(); for k in 0..4 { drops.tear_class[k] += c[k] as u64; } }
    if let Some((i, r)) = worst {
        if drops.tears <= 20000 {
            let ks: Vec<String> = (i..i + 3).map(|k| match b_keys[k] { Some(x) => format!("{}:{:x}:{:x}:{:x}", x.class, x.obj, x.node, x.pass), None => "-".into() }).collect();
            let ap: Vec<String> = (i..i + 3).map(|k| { let p = a_index_pos(&a_pos, &a_keys, b_keys[k]).unwrap_or(b_pos[k]); format!("({:.0},{:.0},{:.1})", p[0], p[1], p[2]) }).collect();
            let bp: Vec<String> = (i..i + 3).map(|k| format!("({:.0},{:.0},{:.1})", b_pos[k][0], b_pos[k][1], b_pos[k][2])).collect();
            eprintln!("hfr blend: tears at build {}: {n} triangles, worst ratio {r:.1} kinds {} keys {} A {} B {}", b.tick.build, pair.vertex_kinds(i), ks.join(" "), ap.join(""), bp.join(""));
        }
    }
    Some(pair)
}

pub struct RenderThread {
    tx: Option<SyncSender<Msg>>,
    join: Option<std::thread::JoinHandle<()>>,
    /// the device's largest 2D texture side (queried on the render thread at start)
    pub max_tex: u32,
    /// the clock both threads use for tick and present times
    pub epoch: std::time::Instant,
}

impl RenderThread {
    /// Starts the thread and creates the renderer on it.
    ///
    /// # Safety
    /// The window must outlive this value (as for `GlRenderer::new_window`).
    pub unsafe fn start(handles: retro_wgpu::present::WindowHandles, w: u32, h: u32) -> Result<RenderThread, String> {
        let (tx, rx) = sync_channel::<Msg>(64);
        let (itx, irx) = sync_channel::<Result<u32, String>>(1);
        let hs = SendHandles(handles);
        let epoch = std::time::Instant::now();
        // REGRANWICH_DIAG_PRESENTLOG=<file> (diagnostic): one line per present: the time since the last one (ms) and
        // whether a new game frame came with it, that frame's step, its vertices, this thread's processor time so far (ns)
        let plog = std::env::var("REGRANWICH_DIAG_PRESENTLOG").ok();
        let join = std::thread::Builder::new().name("render".into()).spawn(move || {
            let hs = hs;
            pin_fast("render thread");
            let pc = pace();
            let mut r = match unsafe { GlRenderer::new_window(retro_wgpu::Backend::Vulkan, hs.0, w, h, pc.vsync()) } {
                Ok(r) => r,
                Err(e) => { let _ = itx.send(Err(e)); return; }
            };
            // at most one frame queued ahead  (retro-gl11's own call, render thread only)
            r.set_frame_latency(1);
            let _ = itx.send(Ok(r.gpu().device.limits().max_texture_dimension_2d));
            RUNNING.store(true, std::sync::atomic::Ordering::SeqCst);
            run(&mut r, &rx, epoch, plog, pc);
            drop(r);   // the renderer goes here, on its thread, before the thread ends
            RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
        }).map_err(|e| format!("render thread: {e}"))?;
        match irx.recv() {
            Ok(Ok(max_tex)) => Ok(RenderThread { tx: Some(tx), join: Some(join), max_tex, epoch }),
            Ok(Err(e)) => { let _ = join.join(); Err(e) }
            Err(_) => { let _ = join.join(); Err("render thread ended before creating the renderer".into()) }
        }
    }

    /// Sends one call; a dead render thread ends the game with its message.
    pub fn send(&mut self, m: Msg) {
        let Some(tx) = self.tx.as_ref() else { return };
        if tx.send(m).is_err() { self.dead(); }
    }

    /// The time of now on the shared clock (seconds).
    pub fn now(&self) -> f64 { self.epoch.elapsed().as_secs_f64() }

    fn dead(&mut self) -> ! {
        self.tx = None;
        let why = match self.join.take().map(|j| j.join()) {
            Some(Err(p)) => p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "panic".into()),
            _ => "ended".into(),
        };
        panic!("render thread: {why}");
    }
}

/// REGRANWICH_AS_PLAYED=1: a replay without the counting of test runs, to measure what real play costs.
pub fn as_played() -> bool { static A: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *A.get_or_init(|| std::env::var("REGRANWICH_AS_PLAYED").as_deref() == Ok("1")) }
/// Counting and its lines in the log: every run but real play, or REGRANWICH_DIAG_BLENDCENSUS=1.
pub fn census() -> bool { static C: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *C.get_or_init(|| !(crate::playtimes::on() || as_played()) || crate::env_set!("REGRANWICH_DIAG_BLENDCENSUS")) }
fn blend_summary(d: &Drops, t: &crate::blendcore::Stats) {
    if !census() { return; }
    if d.blended + d.no_keys + d.surface + d.tex + d.not_consecutive + d.pair_rule + d.cut_hint + d.cut_scripted + d.cut_backstop + d.persp == 0 { return; }
    eprintln!("hfr blend: pairs {d:?}");
    eprintln!("hfr blend: vertices {t:?}");
}

static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Ends the program from the game thread. The drawing thread is stopped first: ending the process while it is inside the graphics driver crashed in two of
/// three runs without a frame limit (2026-12-25). Waits at most one second for it.
pub fn end_process(code: i32) -> ! {
    use std::sync::atomic::Ordering::SeqCst;
    crate::playtimes::steps_end(); crate::playrec::finish();
    STOP.store(true, SeqCst);
    let t = std::time::Instant::now();
    while RUNNING.load(SeqCst) && t.elapsed().as_millis() < 1000 { std::thread::sleep(std::time::Duration::from_millis(1)); }
    if RUNNING.load(SeqCst) { eprintln!("render thread: still busy at the end"); }
    std::process::exit(code)
}

/// The free-running loop: apply every queued call in order, then redraw and present the shown frame once per vblank.
fn run(r: &mut GlRenderer, rx: &Receiver<Msg>, epoch: std::time::Instant, plog: Option<String>, mut pc: Pace) {
    let mut grid = retro_hfr::VbGrid::new();
    let mut dgrid = match pc { Pace::Cap(n) => Some(DeadlineGrid::new(n)), _ => None };
    let mut fade = crate::fadein::FadeIn::default();
    let mut ghosts: Vec<Ghost> = Vec::new();
    let mut near_n = (0u64, 0u64);
    let mut fade_n = [0u64; 4];
    let mut last_post: Option<PostAa> = None;
    let mut newest: Option<Held> = None;    // the last Frame, not yet presented by the game
    let mut shown: Option<Held> = None;     // the frame on screen
    let mut prev: Option<Held> = None;      // the one before it (phase 2: the pair's tick A)
    let mut shot: Option<std::path::PathBuf> = None;
    let mut shown_log = std::env::var("REGRANWICH_DIAG_SHOWN").ok().map(|p| std::io::BufWriter::new(std::fs::File::create(p).expect("shown log")));
    let mut later: Vec<Msg> = Vec::new();   // what came after the step a picture was asked of
    let mut tex_gen: u64 = 0;               // texture changes: a pair never spans one (phase 2)
    let mut fresh = false;                  // a new game frame since the last present
    let mut late_pipelines = 0;
    let mut log = plog.and_then(|p| std::fs::File::create(p).ok()).map(std::io::BufWriter::new);
    let mut unshown = crate::trouble::Unshown::default();
    let mut last_present = epoch.elapsed().as_secs_f64();
    let mut pair: Option<crate::blendcore::Pair> = None;   // phase 2: the prepared (prev, shown) pair
    let mut floor = retro_hfr::ShownFloor::default();
    let (mut drops, mut total) = (Drops::default(), crate::blendcore::Stats::default());
    // REGRANWICH_DIAG_SHOTSEQ=<dir>:<from build>:<count> (diagnostic, smooth frames artefact hunt): every present from the
    // first one showing build >= <from build> on is read back to <dir>/seq_<n>_b<build>_a<alpha x1000>, <count> of them
    // (several windows: <dir>:<from>:<count>,<from>:<count>,...)
    let mut times = crate::playtimes::Pictures::default();
    let mut lead_hold = crate::camlead::Hold::default();
    let mut lead_log = std::env::var("REGRANWICH_DIAG_LEADLOG").ok().map(|p| std::io::BufWriter::new(std::fs::File::create(p).expect("lead log")));
    let rest = crate::env_set!("REGRANWICH_DIAG_LEADREST");
    // the camera lead of a picture (off: nothing is stored, so there is none)
    let lead = |a: Option<&Held>, f: &Held, alpha: f32, v: &mut [Vertex]| -> bool {
        let Some(m) = crate::camlead::between(a.and_then(shown_lead), shown_lead(f), alpha as f64) else { return false };
        let Some(fk) = f.fk.as_ref() else { return false }; crate::camlead::apply(v, fk, f.v.len(), &m).1 > 0
    };
    let diag_alpha: Option<f32> = std::env::var("REGRANWICH_DIAG_ALPHA").ok().map(|v| v.parse().expect("REGRANWICH_DIAG_ALPHA=<0..1>"));
    let seq: Option<(std::path::PathBuf, Vec<(u32, u32)>)> = std::env::var("REGRANWICH_DIAG_SHOTSEQ").ok().and_then(|v| {
        let (dir, rest) = v.split_once(':')?;
        let w: Vec<(u32, u32)> = rest.split(',').filter_map(|x| { let (a, b) = x.split_once(':')?; Some((a.parse().ok()?, b.parse().ok()?)) }).collect();
        Some((std::path::PathBuf::from(dir), w))
    });
    // REGRANWICH_DIAG_BLACK=<file> (diagnostic): `<build> <alpha x1000> <left> <right> <middle>` black pixels of the lower half of every picture
    // (left and right: its outer quarters; rows that are black all over, the cinema bars, are left out); with REGRANWICH_DIAG_CLEAR=255,0,255 the
    // pixels where nothing was drawn; REGRANWICH_DIAG_BLACK_ALL=1: of the whole picture
    let mut black = std::env::var("REGRANWICH_DIAG_BLACK").ok().map(|p| std::io::BufWriter::new(std::fs::File::create(p).expect("black log")));
    let mut seq_done = vec![0u32; seq.as_ref().map_or(0, |s| s.1.len())];
    loop {
        if STOP.load(std::sync::atomic::Ordering::SeqCst) { times.end(epoch.elapsed().as_secs_f64()); blend_summary(&drops, &total); return; }
        // the frame rate was changed in the menu
        if pace() != pc {
            let p = pace(); if p.vsync() != pc.vsync() { r.set_vsync(p.vsync()); }
            pc = p; grid = retro_hfr::VbGrid::new(); dgrid = match pc { Pace::Cap(n) => Some(DeadlineGrid::new(n)), _ => None };
        }
        // nothing to show yet: wait for calls; else take what is queued without waiting
        let mut queue: Vec<Msg> = std::mem::take(&mut later);
        // frame-rate setting: capped: take messages until 0.5 ms before the deadline (the game thread never stalls on a full channel),
        // the rest is spun before the present; ticks: wait for the next game frame
        if let (Some(g), true) = (dgrid.as_mut(), shown.is_some()) {
            let until = g.target(epoch.elapsed().as_secs_f64()) - 0.0005;
            loop {
                let left = until - epoch.elapsed().as_secs_f64();
                if left <= 0.0 { break; }
                match rx.recv_timeout(std::time::Duration::from_secs_f64(left)) {
                    Ok(m) => queue.push(m),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => { blend_summary(&drops, &total); return; }
                }
            }
        }
        if pc == Pace::Ticks && shown.is_some() && !fresh {
            loop {
                match rx.recv_timeout(std::time::Duration::from_millis(100)) {
                    Ok(m) => { let p = matches!(m, Msg::Present { .. }); queue.push(m); if p { break; } }
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => { blend_summary(&drops, &total); return; }
                }
            }
        }
        if shown.is_none() {
            match rx.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(m) => queue.push(m),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        let mut gone = false;
        loop {
            match rx.try_recv() {
                Ok(m) => queue.push(m),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => { gone = true; break; }
            }
        }
        let mut queue = queue.into_iter();
        while let Some(m) = queue.next() {
            match m {
                Msg::Frame { mut v, mut ops, proj, vp, tick, kind, mut fk } => {
                    crate::trouble::WAITING.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                    if let (Some(d), Some(k)) = (crate::camlead::diag(), fk.as_mut()) { let n = crate::camlead::turn(&mut v, k, d); if tick.build % 300 == 0 { eprintln!("camera lead test: {n} of {} vertices turned by {d} degrees", v.len()); } }
                    // REGRANWICH_DIAG_LEAD_ORDER=before: the whole turn before the near cut (pictures at alpha 1 only), to compare the two orders
                    if crate::camlead::before() { if let Some(k) = fk.as_mut() { if let Some(m) = crate::camlead::motion(k) { let n = v.len(); k.behind = crate::camlead::apply(&mut v, k, n, &m).0; } } }
                    if crate::nearcut::on() { if let Some(k) = fk.as_mut() { let (c, l) = crate::nearcut::apply(&mut v, &mut ops, k); near_n.0 += c; near_n.1 += l; if census() && tick.build % 300 == 0 { eprintln!("near cut: {} triangles cut, {} left as drawn", near_n.0, near_n.1); } } }
                    newest = Some(Held { v, ops, proj, vp, tick, kind, tex_gen, fk })
                }
                Msg::Present { shot: s } => {
                    if let Some(n) = newest.take() {
                        prev = shown.take(); shown = Some(n); fresh = true;
                        // camera lead: did the turn the last step stored come? If not, this step's is not shown (REGRANWICH_DIAG_LEADLOG=<file>: step, turn
                        // stored, turn made, turn left, move left, held)
                        if let (Some(x), Some(y)) = (prev.as_ref().and_then(|p| p.fk.as_ref()), shown.as_mut()) {
                            let build = y.tick.build;
                            if let Some(k) = y.fk.as_mut() {
                                let c = if !k.cut && (x.lead.is_some() || lead_log.is_some()) { crate::camlead::check(x, k) } else { None };
                                k.lead_held = lead_hold.step(c.as_ref());
                                if let Some(c) = c {
                                    if let Some(l) = lead_log.as_mut() { use std::io::Write; let _ = writeln!(l, "{build} {:.4} {:.4} {:.4} {:.2} {}", c[0], c[1], c[2], c[3], k.lead_held as u8);
                                        // REGRANWICH_DIAG_LEADREST=1: also `seen <step> <points> <in front> <without a class to turn>` and `rest <step> <class, 255 none> <depth, power of two> <points> <box>` of what a turn leaves
                                        if rest && c[0] != 0.0 { let _ = writeln!(l, "seen {build} {} {} {}", y.v.len(), y.v.iter().filter(|x| x.pos[2] < 0.0).count(), y.v.iter().filter(|x| k.keys.get(x.src as usize).map_or(true, |k| k.class > 3)).count());
                                            for ((cl, d), (n, b)) in crate::camlead::left_behind(&y.v, k) { let _ = writeln!(l, "rest {build} {cl} {d} {n} {:.0} {:.0} {:.0} {:.0}", b[0], b[1], b[2], b[3]); } }
                                        let _ = l.flush(); }
                                }
                            }
                        }
                        pair = shown.as_mut().filter(|b| b.fk.is_some() && crate::hfrblend::blend_on()).and_then(|b| prepare(prev.as_ref(), b, &mut drops, &mut total));
                        if crate::fadein::on() { if let Some(b) = shown.as_ref() { fade_scan(&mut fade, prev.as_ref(), b); if fade_switch() { fade_switches(&mut fade, &mut ghosts, prev.as_ref(), b, &mut fade_n); }
                            if b.tick.build % 300 == 0 && census() { eprintln!("fade by distance: {} on ({} turned round), {} off, {} off not drawn (a corner behind the camera)", fade_n[0], fade_n[1], fade_n[2], fade_n[3]); } } }
                        // running summary (a quit step ends the process before `Quit` reaches this thread)
                        if shown.as_ref().is_some_and(|b| b.fk.is_some() && b.tick.build % 300 == 0) { blend_summary(&drops, &total); }
                    }
                    // the picture asked for is this step's, also when more steps are waiting
                    if s.is_some() { shot = s; later = queue.collect(); break; }
                }
                Msg::TexImage { name, w, h, rgba } => { tex_gen += 1; if let Err(e) = r.tex_image(name, w, h, &rgba) { eprintln!("render thread: texture {name} {w}x{h}: {e}"); } }
                Msg::DeleteTexture(n) => { tex_gen += 1; r.delete_texture(n); }
                Msg::Resize(w, h) => r.resize(w, h),
                Msg::ResizeSurface(w, h) => r.resize_surface(w, h),
                Msg::Output(cfg) => r.set_output(cfg, &mut last_post),
                Msg::CutoutEdges(on) => r.set_cutout_edges(on),
                Msg::MarkHud(name) => r.mark_texture_hud(name),
                Msg::TextureFilter(aniso, bleed) => { r.set_texture_filter(aniso > 0, aniso.max(1)); r.set_edge_bleed(bleed); }
                Msg::Panic => panic!("REGRANWICH_DIAG_PANIC=render: forced panic on the render thread"),
                Msg::Quit => { blend_summary(&drops, &total); return; }
            }
        }
        if gone { blend_summary(&drops, &total); return; }
        let Some(f) = shown.as_ref() else { continue };
        let mut alpha_used = 1.0f32;
        // phase 2: blend prev -> shown when the pair holds (`prepare`): positions, the textures' weights with them; B's ops / colours
        match (pair.as_ref().filter(|_| pc != Pace::Ticks), prev.as_ref()) {
            (Some(p), Some(a)) => {
                let now = epoch.elapsed().as_secs_f64();
                // the time this present is shown at: vblank grid (vsync), the deadline (capped), now (unlimited)
                let t_disp = match (pc, dgrid.as_mut()) { (Pace::Cap(_), Some(g)) => g.target(now), (Pace::Unlimited, _) => now, _ => grid.display_time(now) };
                let alpha = retro_hfr::blend_alpha(true, t_disp, f.tick.time, a.tick.time, 1.0);
                let alpha = floor.apply(true, f.tick.build, alpha, 1.0);
                // REGRANWICH_DIAG_ALPHA=<0..1> (diagnostic): every picture at this in-between time, so that two runs' pictures compare
                let alpha = diag_alpha.unwrap_or(alpha);
                alpha_used = alpha;
                // pose-switch snap check (diagnostic): the snapped vertices' centroid per present, first 40 snap pairs
                if p.stats.deform > 0 && drops.snap_logged < 400 {
                    drops.snap_logged += 1;
                    if let (true, Some(c)) = (census(), p.rigid_centroid(alpha)) { eprintln!("hfr blend: snap centroid build {} alpha {alpha:.3} ({:.1}, {:.1}, {:.1})", f.tick.build, c[0], c[1], c[2]); }
                }
                let mut v = f.v.clone();
                for (x, p) in v.iter_mut().zip(p.positions(alpha)) { x.pos = p; }
                keep_perspective(&mut v, &f.v, &f.ops);
                if let Some(k) = f.fk.as_ref() { if crate::nearcut::keep_true() { crate::nearcut::close_edges(&mut v, &k.edges); } }
                // the screen fade: world colours (z != 0) between the two ticks' fade factors
                let s = crate::hfrblend::fade_scale(a.fk.as_ref().and_then(|k| k.fade), f.fk.as_ref().and_then(|k| k.fade), alpha);
                faded(&mut v, s, crate::ps1light::scale().unwrap_or(1.0));
                let mut fo = if crate::fadein::on() { fade_ops(&fade, f, alpha as f64) } else { None };
                if !ghosts.is_empty() { fo = Some(with_ghosts(&ghosts, &fade, f, alpha, &mut v, fo.unwrap_or_else(|| f.ops.clone()))); }
                lead(Some(a), f, alpha, &mut v);
                r.frame(&v, fo.as_deref().unwrap_or(&f.ops), &f.proj, f.vp);
            }
            _ => {
                floor.apply(false, f.tick.build, 1.0, 1.0);
                // no blend: the whole frame B (alpha 1: the fade's step granularity)
                let mut fo = if crate::fadein::on() { fade_ops(&fade, f, 1.0) } else { None };
                let mut gv = None;
                if !ghosts.is_empty() { let mut v = f.v.clone(); fo = Some(with_ghosts(&ghosts, &fade, f, 1.0, &mut v, fo.unwrap_or_else(|| f.ops.clone()))); gv = Some(v); }
                if f.fk.as_ref().is_some_and(|k| k.lead.is_some()) { let mut v = gv.take().unwrap_or_else(|| f.v.clone()); lead(None, f, 1.0, &mut v); gv = Some(v); }
                r.frame(gv.as_deref().unwrap_or(&f.v), fo.as_deref().unwrap_or(&f.ops), &f.proj, f.vp);
            }
        }
        if let Some((d, w)) = seq.as_ref() {
            for (wi, (from, n)) in w.iter().enumerate() {
                if f.tick.build >= *from && seq_done[wi] < *n && shot.is_none() {
                    shot = Some(d.join(format!("seq_w{wi}_{:04}_b{}_a{:04}{}", seq_done[wi], f.tick.build, (alpha_used * 1000.0) as u32, if pair.is_some() { "" } else { "_nopair" })));
                    seq_done[wi] += 1;
                    break;
                }
            }
        }
        if let Some(g) = dgrid.as_mut() { retro_hfr::pace_until(epoch + std::time::Duration::from_secs_f64(g.target(epoch.elapsed().as_secs_f64()))); }
        let res = match shot.take() {
            None if black.is_some() && f.tick.build > 0 => r.present_capture(true).map(|img| if let (Some(img), Some(l)) = (img, black.as_mut()) {
                let n = lower_black(&img.rgba, img.width as usize); use std::io::Write; let _ = writeln!(l, "{} {} {} {} {}", f.tick.build, (alpha_used * 1000.0) as u32, n[0], n[1], n[2]);
            }),
            None => r.present().map(|_| ()),
            Some(p) => r.present_capture(true).and_then(|img| {
                if let Some(img) = img {
                    let path = p.with_file_name(format!("{}_{}x{}.rgba", p.file_name().and_then(|n| n.to_str()).unwrap_or("shot"), img.width, img.height));
                    std::fs::write(&path, &img.rgba).map_err(|e| format!("{}: {e}", path.display()))?;
                }
                Ok(())
            }),
        };
        // as the direct path: a failed present (resize, minimised window) is reported and the loop goes on
        match res {
            Ok(()) => unshown.shown(),
            Err(e) => { let (wait, over) = unshown.failed(&e, std::time::Instant::now()); if over { panic!("the picture can not be shown any more: {e}"); } std::thread::sleep(wait); }
        }
        let t = epoch.elapsed().as_secs_f64();
        // REGRANWICH_DIAG_SHOWN=<file> (test): `<time ms> <how far the game's time is in the picture, in steps>` of every picture
        if let Some(l) = shown_log.as_mut() { use std::io::Write; let _ = writeln!(l, "{:.3} {:.4}", t * 1000.0, f.tick.build as f64 + alpha_used as f64); }
        if pc == Pace::Vsync { grid.swapped(t); }
        if let Some(g) = dgrid.as_mut() { g.presented(t); }
        if let Some(l) = log.as_mut() { use std::io::Write; let cpu = crate::cputime::thread_ns();
            let _ = writeln!(l, "{:.3} {} {} {} {cpu}", (t - last_present) * 1000.0, fresh as u8, f.tick.build, f.v.len()); }
        // every pipeline is made before the first picture; one made in play can stop the picture for 0.4 s the first time (seen on Intel, 2026-12-25)
        let late = r.pipelines_made().1;
        if late > late_pipelines { late_pipelines = late; eprintln!("render thread: a pipeline was made in play, at step {}", f.tick.build); }
        let due = match pc { Pace::Vsync => display_ms(), Pace::Ticks => 1000.0 / 30.0, Pace::Cap(n) => 1000.0 / n, Pace::Unlimited => 0.0 };
        times.shown(t, (t - last_present) * 1000.0, due, f.tick.build);
        last_present = t;
        fresh = false;
    }
}

impl Drop for RenderThread {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() { let _ = tx.send(Msg::Quit); }
        if let Some(j) = self.join.take() { let _ = j.join(); }
    }
}

#[cfg(test)]
mod pace_tests {
    use super::*;

    #[test]
    fn grid_no_drift_and_reanchor() {
        for hz in [60.0, 120.0, 144.0, 165.0, 240.0, 320.0] {
            let mut g = DeadlineGrid::new(hz);
            let t0 = g.target(0.0);
            // presenting exactly at each deadline for 100,000 periods: the n-th deadline is t0 + n / hz (no drift)
            let mut t = t0;
            for _ in 0..100_000 { g.presented(t); t = g.target(t); }
            let want = t0 + 100_000.0 / hz;
            assert!((t - want).abs() < 1e-6, "{hz}: {t} vs {want}");
            // a stall of 5 periods: the next deadline is now + 1 period, not a burst of past deadlines
            let late = t + 5.0 / hz;
            g.presented(late);
            assert!((g.target(late) - (late + 1.0 / hz)).abs() < 1e-9);
            // less than a period late: the grid keeps its phase
            let t1 = g.target(late);
            g.presented(t1 + 0.5 / hz);
            assert!((g.target(t1) - (t1 + 1.0 / hz)).abs() < 1e-9);
        }
    }

    #[test]
    fn a_triangle_beside_the_picture_is_not_seen() {
        // a projection that maps x, y by 1 / 100 over a depth of 1
        let mut p = [0f32; 16]; p[0] = 0.01; p[5] = 0.01; p[15] = 1.0;
        let t = |x: [f32; 3]| x.map(|x| Vertex { pos: [x, 0.0, -5.0], uv: [0.0; 2], q: 1.0, color: [1.0; 4], src: 0 });
        assert!(!reaches_picture(&t([110.0, 150.0, 180.0]), &p) && !reaches_picture(&t([-110.0, -150.0, -101.0]), &p));
        assert!(reaches_picture(&t([90.0, 150.0, 180.0]), &p) && reaches_picture(&t([-150.0, 150.0, 180.0]), &p), "one corner in, or right across");
    }

    #[test]
    fn a_texture_stays_in_place_between_two_steps() {
        // a floor triangle, the camera 100 units further at step B; the texture repeats every 256 units of the floor
        let floor = [[-300.0f32, -100.0, -200.0], [400.0, -100.0, -300.0], [50.0, -100.0, -2000.0]]; let f = 400.0f32;
        let put = |p: [f32; 3], ahead: f32| { let z = p[2] + ahead; Vertex { pos: [p[0] * f / -z, p[1] * f / -z, z], uv: [p[0] / 256.0 / -z, p[2] / 256.0 / -z], q: 1.0 / -z, color: [1.0; 4], src: 0 } };
        let b = floor.map(|p| put(p, 100.0)); let half = floor.map(|p| put(p, 50.0));
        // where the floor's own middle lies in the picture, and which place of the texture is drawn there
        let mid: [f32; 3] = std::array::from_fn(|c| (floor[0][c] + floor[1][c] + floor[2][c]) / 3.0); let at = put(mid, 50.0).pos;
        let drawn = |t: &[Vertex; 3]| { let p = t.map(|v| v.pos); let area = |a: [f32; 3], b: [f32; 3], c: [f32; 3]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            let w = [area(at, p[1], p[2]), area(p[0], at, p[2]), area(p[0], p[1], at)]; let q: f32 = (0..3).map(|i| w[i] * t[i].q).sum(); [0, 1].map(|c| (0..3).map(|i| w[i] * t[i].uv[c]).sum::<f32>() / q * 256.0) };
        let mut v = b; for (x, h) in v.iter_mut().zip(&half) { x.pos = h.pos; }
        let off = |d: [f32; 2]| (d[0] - mid[0]).hypot(d[1] - mid[2]);
        assert!(off(drawn(&v)) > 20.0, "with the step's weights the texture lies {:.1} units off", off(drawn(&v)));
        keep_triangle(&mut v, &b); assert!(off(drawn(&v)) < 0.1, "{:.3} units off", off(drawn(&v)));
        // at the step itself nothing changes; one weight for all corners stays; a corner behind the camera keeps its weight
        let mut same = b; keep_triangle(&mut same, &b); assert_eq!(same, b);
        let flat = b.map(|x| Vertex { q: 0.5, ..x }); let mut v = flat; v[0].pos = half[0].pos; keep_triangle(&mut v, &flat); assert_eq!(v.map(|x| x.q), [0.5; 3]);
        let mut c = b; c[0].pos[2] = 200.0; let mut v = c; v[1].pos = half[1].pos; keep_triangle(&mut v, &c); assert_eq!((v[0].q, v[1].q != c[1].q), (c[0].q, true));
    }

    #[test]
    fn a_fade_keeps_the_tint_of_what_is_brighter_than_white() {
        let at = |z: f32, c: [f32; 4]| Vertex { pos: [0.0, 0.0, z], uv: [0.0; 2], q: 1.0, color: c, src: 0 }; let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        // a step darker by a tenth, light 1.4; the first picture after the step before is as that was: blue stays above the others
        let before = [0.9, 1.0, 1.4, 0.5]; let mut v = [at(-100.0, [0.81, 0.9, 1.26, 0.5]), at(0.0, [0.9; 4])]; faded(&mut v, 1.0 / 0.9, 1.4);
        assert!(near(v[0].color, before), "{:?}", v[0].color); assert_eq!(v[1].color, [0.9; 4], "what lies on the screen is not faded here");
        // no more than the light gives; without it no more than 1
        for (light, most) in [(1.4, 1.4), (1.0, 1.0)] { let mut v = [at(-100.0, [1.0; 4])]; faded(&mut v, 2.0, light); assert_eq!(v[0].color, [most, most, most, 1.0]); }
    }
    #[test]
    fn pace_from_settings() {
        assert_eq!(Pace::from_settings(0, true, 144.0, 30.0).0, Pace::Vsync);
        assert_eq!(Pace::from_settings(0, false, 144.0, 30.0).0, Pace::Unlimited);
        assert_eq!(Pace::from_settings(30, false, 144.0, 30.0).0, Pace::Ticks);
        assert_eq!(Pace::from_settings(60, false, 144.0, 30.0).0, Pace::Cap(60.0));
        assert_eq!(Pace::from_settings(144, false, 144.0, 30.0).0, Pace::Vsync);
        assert_eq!(Pace::from_settings(320, false, 319.9, 30.0).0, Pace::Vsync);
        assert_eq!(Pace::from_settings(240, false, 144.0, 30.0), (Pace::Cap(240.0), "above the display rate: may tear"));
        assert_eq!(Pace::from_settings(60, false, 0.0, 30.0).0, Pace::Vsync);
        assert!(Pace::Ticks.vsync() && !Pace::Cap(60.0).vsync() && !Pace::Unlimited.vsync());
    }
}
