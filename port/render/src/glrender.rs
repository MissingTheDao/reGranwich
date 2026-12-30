//! The GL render host: the game's GL 1.1 calls (by name, words as the generated code passes them) onto retro-gl11's
//! state model and its headless renderer, for frame dumps that pair with the reference capture's frames (the trace
//! proxy reads the back buffer at the first wglSwapBuffers of a dump step, before the swap; so does this host).
//! Textures are uploaded as they come; a frame is drawn only for a dump step. Game-agnostic: no game addresses, only
//! GL semantics (a candidate for a2m's gl-slots crate).

use retro_gl11::render::GlRenderer;

/// REGRANWICH_DIAG_GLKEYS=1 (diagnostic; smooth frames phase 2 prerequisite, 2026-12-08): every GL vertex classified as
/// keyed (glVertex3fv from the vertex pool *0x4d0418, 16 bytes per slot, index < 0x8000) or not (another pointer, or
/// glVertex3f by value), the unkeyed ones counted by their generated call stack (top 3); printed at the end.
#[derive(Default)]
struct GlKeys { keyed: u64, copied: u64, other: std::collections::BTreeMap<String, u64>, step: Option<u32>, pool: std::collections::HashMap<[u32; 3], u32>,
    /// the transform wrappers' output addresses this tick (address -> class 0 world / 1 object / 2 HUD), and per class hits
    out: std::collections::HashMap<u32, u8>, out_step: Option<u32>, by_addr: [u64; 3] }
thread_local! { static GLKEYS: std::cell::RefCell<Option<GlKeys>> = const { std::cell::RefCell::new(None) }; }
pub fn glkeys_on() { GLKEYS.with(|g| *g.borrow_mut() = Some(GlKeys::default())); }
/// (keyed: a pool pointer; copied: another pointer whose 3 floats equal a pool entry's first 3 words in this tick;
/// else unkeyed, counted by the generated call stack's top 3)
/// A transform wrapper's output vertex address this tick (native_run's step hook, at 0x4095e0 / 0x409640 entries).
pub fn glkeys_note(addr: u32, class: u8) {
    GLKEYS.with(|g| if let Some(k) = g.borrow_mut().as_mut() {
        let st = crate::calllog::step_now();
        if st != k.out_step { k.out_step = st; k.out.clear(); }
        k.out.insert(addr, class);
    });
}
fn glkeys_census(mem: &Mem, ptr: Option<u32>) {
    GLKEYS.with(|g| {
        let mut g = g.borrow_mut();
        let Some(k) = g.as_mut() else { return };
        if let Some(c) = ptr.and_then(|p| k.out.get(&p).copied()) { k.by_addr[c as usize] += 1; return; }
        let base = mem.u32(0x4d0418);
        if let Some(p) = ptr { if base != 0 && p >= base && p < base + 0x8000 * 16 && (p - base) % 16 == 0 { k.keyed += 1; return; } }
        let st = crate::calllog::step_now();
        if st != k.step {
            k.step = st; k.pool.clear();
            if base != 0 {
                for i in 0..0x8000u32 {
                    let Some(b) = mem.read_bytes(base + i * 16, 12) else { break };
                    let w = [u32::from_le_bytes([b[0], b[1], b[2], b[3]]), u32::from_le_bytes([b[4], b[5], b[6], b[7]]), u32::from_le_bytes([b[8], b[9], b[10], b[11]])];
                    k.pool.entry(w).or_insert(i);
                }
            }
        }
        if let Some(p) = ptr {
            if let Some(b) = mem.read_bytes(p, 12) {
                let w = [u32::from_le_bytes([b[0], b[1], b[2], b[3]]), u32::from_le_bytes([b[4], b[5], b[6], b[7]]), u32::from_le_bytes([b[8], b[9], b[10], b[11]])];
                if k.pool.contains_key(&w) { k.copied += 1; return; }
            }
        }
        let stack: Vec<String> = a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().iter().rev().take(3).map(|x| format!("{x:x}")).collect());
        // region: the pointer's 64 KiB block, and whether it is in the exe image (static buffers) or the heap
        let region = ptr.map(|p| format!("{:#x}{}", if p & 0xffff_0000 == 0x0183_0000 { p & 0xffff_ff00 } else { p & 0xffff_0000 }, if p < 0x0064_0000 { " exe" } else { "" })).unwrap_or_default();
        *k.other.entry(format!("{} {} @ {}", if ptr.is_some() { "ptr" } else { "value" }, stack.join(","), region)).or_insert(0) += 1;
    });
}
pub fn glkeys_summary() {
    GLKEYS.with(|g| if let Some(k) = g.borrow().as_ref() {
        let un: u64 = k.other.values().sum();
        let all = (k.keyed + k.copied + un).max(1) as f64;
        let ba: u64 = k.by_addr.iter().sum();
        let all = all + ba as f64;
        eprintln!("glkeys: {} GL vertices: a wrapper's output address this tick {} ({:.2} %: world {} object {} HUD {}), pool pointer {} ({:.2} %), exact copy of a pool entry {} ({:.2} %), unmatched {} ({:.2} %)", k.keyed + k.copied + un + ba, ba, 100.0 * ba as f64 / all, k.by_addr[0], k.by_addr[1], k.by_addr[2], k.keyed, 100.0 * k.keyed as f64 / all, k.copied, 100.0 * k.copied as f64 / all, un, 100.0 * un as f64 / all);
        let mut v: Vec<_> = k.other.iter().collect(); v.sort_by(|a, b| b.1.cmp(a.1));
        for (s, n) in v.iter().take(25) { eprintln!("glkeys unmatched {n} {s}"); }
    });
}

/// The renderer: called directly (headless, gate runs, Original live) or through the Modern render thread.
enum Rend { Direct(crate::framehash::HashR), Thread(crate::renderthread::RenderThread) }
impl Rend {
    fn max_tex(&self) -> u32 { match self { Rend::Direct(r) => r.gpu().device.limits().max_texture_dimension_2d, Rend::Thread(t) => t.max_tex } }
    fn resize(&mut self, w: u32, h: u32) { match self { Rend::Direct(r) => r.resize(w, h), Rend::Thread(t) => t.send(crate::renderthread::Msg::Resize(w, h)) } }
    fn resize_surface(&mut self, w: u32, h: u32) { match self { Rend::Direct(r) => r.resize_surface(w, h), Rend::Thread(t) => t.send(crate::renderthread::Msg::ResizeSurface(w, h)) } }
    fn set_output(&mut self, cfg: retro_gl11::render::OutputConfig, last: &mut Option<retro_gl11::render::PostAa>) {
        match self { Rend::Direct(r) => r.set_output(cfg, last), Rend::Thread(t) => t.send(crate::renderthread::Msg::Output(cfg)) }
    }
    fn tex_image(&mut self, name: u32, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
        match self { Rend::Direct(r) => r.tex_image(name, w, h, rgba), Rend::Thread(t) => { t.send(crate::renderthread::Msg::TexImage { name, w, h, rgba: rgba.to_vec() }); Ok(()) } }
    }
    fn cutout_edges(&mut self, on: retro_gl11::render::CutoutEdges) { match self { Rend::Direct(r) => r.set_cutout_edges(on), Rend::Thread(t) => t.send(crate::renderthread::Msg::CutoutEdges(on)) } }
    fn mark_hud(&mut self, name: u32) { match self { Rend::Direct(r) => r.mark_texture_hud(name), Rend::Thread(t) => t.send(crate::renderthread::Msg::MarkHud(name)) } }
    fn texture_filter(&mut self, aniso: u16, bleed: u32) {
        match self { Rend::Direct(r) => r.set_texture_filter(aniso, bleed), Rend::Thread(t) => t.send(crate::renderthread::Msg::TextureFilter(aniso, bleed)) }
    }
    fn delete_texture(&mut self, name: u32) { match self { Rend::Direct(r) => r.delete_texture(name), Rend::Thread(t) => t.send(crate::renderthread::Msg::DeleteTexture(name)) } }
    /// `build`: the swap count (the tick's build number); `kind`: a game frame or the GDI surface
    /// `fk`: the frame's blend keys (smooth frames, World frames on the render thread only)
    fn frame(&mut self, v: Vec<retro_gl11::state::Vertex>, ops: Vec<retro_gl11::state::Op>, proj: &[f32; 16], vp: (i32, i32, i32, i32), build: u64, kind: crate::renderthread::Kind, fk: Option<crate::hfrblend::FrameKeys>) {
        match self {
            Rend::Direct(r) => r.frame(&v, &ops, proj, vp),
            Rend::Thread(t) => {
                let generation = crate::renderthread::LEVEL_GEN.load(std::sync::atomic::Ordering::Relaxed);
                let tick = retro_hfr::Tick { time: crate::playtimes::even(t.now(), generation), build: build as u32, generation };
                if !crate::trouble::room_for_a_frame() { return; }
                crate::trouble::WAITING.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                t.send(crate::renderthread::Msg::Frame { v, ops, proj: *proj, vp, tick, kind, fk })
            }
        }
    }
    fn direct(&mut self) -> &mut crate::framehash::HashR { match self { Rend::Direct(r) => r, Rend::Thread(_) => panic!("glrender: a headless-only call on the render thread path") } }
}
use retro_gl11::state::State;
use sim::mem::Mem;

const GL_PROJECTION: u32 = 0x1701;
const GL_TEXTURE_2D: u32 = 0x0de1;
const GL_RGB: u32 = 0x1907;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_LINEAR: f32 = 9729.0;
const GL_REPEAT: f32 = 10497.0;

/// Draw probe (diagnostic only, never a gate: a tool for "what draws this pixel"): with
/// `REGRANWICH_DRAWPROBE=<step>:<file>`, every primitive of that step writes one line: its eye-space bounding box (x0 x1
/// y0 y1; for an ortho projection that is the screen space of the projection, e.g. -320..320 x -240..240), vertex
/// count, the bound texture, whether the projection is ortho, and the generated code's call stack (innermost first).
/// Game-agnostic: no game addresses.
#[derive(Default)]
pub struct DrawProbe { step: u32, out: Option<std::io::BufWriter<std::fs::File>>, b: [f32; 4], n: u32 }

pub struct GlRender {
    /// controller glyphs: the texture bound before a glyph quad (restored at its glEnd), glyph textures uploaded so far
    glyph_saved: Option<u32>,
    /// the game's current colour (brightness restores it after a scaled vertex)
    col: [f32; 4],
    glyph_up: std::collections::HashSet<u32>,
    pub probe: DrawProbe,
    /// the texture filter is on (set_texture_filter): HUD draws are tagged so that it leaves them alone
    filter_on: bool,
    /// textures marked as text / HUD since their upload (mark_hud once each)
    hud_marked: std::collections::HashSet<u32>,
    unshown: crate::trouble::Unshown,
    /// the end credits in widescreen: the triangles of the current glBegin, whose outer edges are drawn on to the sides (widescreen::outer_strip)
    widen: bool, outer: Vec<crate::widescreen::Corner>, uv: ([f32; 2], f32),
    /// REGRANWICH_DIAG_CLEAR=r,g,b (0-255; headless diagnostic, never a gate run): the colour the picture is cleared to
    /// instead of the game's black, so that a hole in the geometry can be told from something black (artefacts.py holes)
    diag_clear: Option<[f32; 3]>,
    /// see-through depth: this glBegin..glEnd runs with depth writes off
    no_depth: bool,
    /// the glBegin mode, and whether a see-through face without an image is being drawn (ps1look.rs)
    begin_mode: u32, plain: bool,
    pub state: State,
    r: Rend,
    /// steps whose frame is dumped, and where
    dump_steps: Vec<u32>,
    dumped: Vec<u32>,
    out: std::path::PathBuf,
    size: (u32, u32),
    /// GL calls this host does not model yet (name -> count), reported once at the end
    pub unmodelled: std::collections::BTreeMap<String, u64>,
    /// on screen (playable build): every swap is drawn and presented
    live: bool,
    /// live: the window's drawable size (the output)
    surface: (u32, u32),
    /// wglSwapBuffers seen (the live window host shows the GDI surface only while no GL frame came after it)
    pub swaps: u64,
    /// live runs: the next present is read back and written here (a timed screenshot of an unattended smoke run)
    pub shot_next: Option<std::path::PathBuf>,
    /// live runs: the render resolution target (None = the game's own size) and the supersample factor in use
    target: Option<RenderTarget>,
    pub factor: u32,
    last_post: Option<retro_gl11::render::PostAa>,
    /// live runs: widescreen Hor+ (crate::widescreen): the internal width is wide_w(game height); the game's
    /// full-width viewport and ortho are widened around the centre, the GDI surface is centred (pillarboxed)
    wide: bool,
    /// live runs: MSAA samples of the scene (1 = off, Original); retro-wgpu lowers it to what the device
    /// supports
    msaa: u32,
}

/// Is the running draw part of the HUD: inside the 3D HUD pass (0x463ef0) or a screen-space HUD sprite (0x464b20)?
fn hud_draw() -> bool {
    a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().iter().any(|&f| f == crate::widescreen::HUD_PASS_FN || f == crate::widescreen::SPRITE_OBJ))
}

/// Texture filter, see-through depth: `REGRANWICH_CUTOUT_EDGES` = blended (the original), coverage or split; else the preset's (Modern split, BBLIT's
/// alpha_split; Original blended).
pub fn cutout_edges_setting(v: Option<&str>, preset: &str) -> retro_gl11::render::CutoutEdges {
    use retro_gl11::render::CutoutEdges::*;
    match v.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("blended") => Blended, Some("coverage") => Coverage, Some("split") => Split,
        _ => if preset == "modern" { Split } else { Blended },
    }
}

/// Texture filter's settings: `REGRANWICH_ANISO` (0 = the original's textures, 1 = mip chains, up to 16) and `REGRANWICH_EDGE_BLEED` (0..=8);
/// not given or not a number in range: the preset's (Modern 16 and 2, Original 0 and 0).
pub fn texture_filter_setting(aniso: Option<&str>, bleed: Option<&str>, preset: &str) -> (u16, u32) {
    let d = if preset == "modern" { (16, 2) } else { (0, 0) };
    (aniso.and_then(|v| v.trim().parse().ok()).filter(|&v| v <= 16).unwrap_or(d.0), bleed.and_then(|v| v.trim().parse().ok()).filter(|&v| v <= 8).unwrap_or(d.1))
}

/// REGRANWICH_DIAG_STEP_MS=<ms>:<step> (diagnostic): from that step on a step takes at least so long. A step-clock run takes some 6 ms a step, and the
/// smooth frames rightly refuse pairs that close together, so such a run shows no in-between pictures (found 2026-12-25).
fn step_pace() {
    static ASK: std::sync::OnceLock<Option<(u64, u32)>> = std::sync::OnceLock::new();
    let Some((ms, from)) = *ASK.get_or_init(|| { let v = std::env::var("REGRANWICH_DIAG_STEP_MS").ok()?; let (a, b) = v.split_once(':').expect("REGRANWICH_DIAG_STEP_MS=<ms>:<step>"); Some((a.parse().expect("ms"), b.parse().expect("step"))) }) else { return };
    thread_local! { static LAST: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) }; }
    if crate::calllog::step_now().is_none_or(|s| s < from) { return; }
    if let Some(t) = LAST.get() { std::thread::sleep(std::time::Duration::from_millis(ms).saturating_sub(t.elapsed())); }
    LAST.set(Some(std::time::Instant::now()));
}
/// `REGRANWICH_DIAG_CLEAR`: three numbers 0-255.
fn parse_clear(v: &str) -> Result<[f32; 3], String> {
    let n: Vec<u8> = v.split(',').map(|x| x.trim().parse()).collect::<Result<_, _>>().map_err(|_| format!("REGRANWICH_DIAG_CLEAR=<r>,<g>,<b> (0-255), not {v:?}"))?;
    let [r, g, b] = n[..] else { return Err(format!("REGRANWICH_DIAG_CLEAR needs three numbers, not {v:?}")) };
    Ok([r, g, b].map(|x| x as f32 / 255.0))
}

/// The render resolution of a live run (a presenter setting; the game never sees it): the 3D scene is drawn at the
/// smallest integer multiple of the game's size whose height reaches the target, then fitted (4:3, letterboxed) into
/// the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderTarget { Height(u32), Window }

impl RenderTarget {
    /// `RETRO_RENDER_HEIGHT`: a pixel height (e.g. 1440) or `window` (the window's drawable height).
    pub fn parse(v: &str) -> Option<RenderTarget> {
        let v = v.trim();
        if v.eq_ignore_ascii_case("window") { return Some(RenderTarget::Window); }
        v.parse::<u32>().ok().filter(|&h| h > 0).map(RenderTarget::Height)
    }
}

/// The supersample factor for a target height over the game's height, clamped so the scene fits the device's largest
/// texture (`max_tex`) along the game's longer side.
pub fn render_factor(target_h: u32, game: (u32, u32), max_tex: u32) -> u32 {
    let f = target_h.div_ceil(game.1.max(1)).max(1);
    f.min((max_tex / game.0.max(game.1).max(1)).max(1))
}

/// The texture name the GDI surface presenter uses (outside the range GL names of the 1990s games take).
const SURFACE_TEX: u32 = 0xa2a2_0001;
const GL_MODELVIEW: u32 = 0x1700;
const GL_QUADS: u32 = 0x0007;

fn f(w: &[u32], i: usize) -> f32 { f32::from_bits(w.get(i).copied().unwrap_or(0)) }
fn d(w: &[u32], i: usize) -> f64 { f64::from_bits(w.get(i).copied().unwrap_or(0) as u64 | (w.get(i + 1).copied().unwrap_or(0) as u64) << 32) }
fn rd<const N: usize, const B: usize>(mem: &Mem, p: u32) -> [f32; N] {
    let b = mem.read_array::<B>(p).unwrap_or([0; B]); const { assert!(B == 4 * N) }
    std::array::from_fn(|i| f32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]))
}

/// State of a see-through face without an image (ps1look.rs): half and half, no depth, own tag; back to the solid faces' state after it.
fn plain_state(s: &mut State, on: bool) {
    if on { s.enable(0x0be2); s.blend_func(0x0302, 0x0303); s.depth_mask(false); s.draw_tag |= crate::ps1look::PLAIN_DRAW; }
    else { s.disable(0x0be2); s.depth_mask(true); s.draw_tag &= !crate::ps1look::PLAIN_DRAW; }
}
impl GlRender {
    /// A headless renderer of the window's client size; `dump_steps`: the steps whose frame is written to
    /// `<out>/native_s<step>_<w>x<h>.rgba` (top-down RGBA, the capture's `orig_s` format).
    pub fn new_headless(w: u32, h: u32, dump_steps: Vec<u32>, out: &std::path::Path) -> Result<GlRender, String> {
        let mut r = Rend::Direct(crate::framehash::HashR::new(GlRenderer::new_headless(retro_wgpu::Backend::Vulkan, w, h)?));
        // REGRANWICH_GL_FACTOR=n (diagnostic only, never a gate run): dumps drawn at n x the game's size with the live
        // presenter's viewport scaling, to compare against the factor-1 frames
        let factor = std::env::var("REGRANWICH_GL_FACTOR").ok().and_then(|v| v.parse::<u32>().ok()).unwrap_or(1).max(1);
        if factor > 1 { r.resize(w * factor, h * factor); eprintln!("glrender: DIAGNOSTIC factor {factor}"); }
        let probe = match std::env::var("REGRANWICH_DRAWPROBE").ok().and_then(|v| v.split_once(':').map(|(a, b)| (a.to_string(), b.to_string()))) {
            Some((st, file)) => DrawProbe { step: st.parse().map_err(|_| "REGRANWICH_DRAWPROBE=<step>:<file>".to_string())?,
                out: Some(std::io::BufWriter::new(std::fs::File::create(&file).map_err(|e| format!("draw probe {file}: {e}"))?)), ..Default::default() },
            None => DrawProbe::default(),
        };
        let diag_clear = std::env::var("REGRANWICH_DIAG_CLEAR").ok().map(|v| parse_clear(&v)).transpose()?;
        if let Some(c) = diag_clear { eprintln!("glrender: DIAGNOSTIC clear colour {c:?}"); }
        Ok(GlRender { begin_mode: 0, plain: false, no_depth: false, filter_on: false, hud_marked: Default::default(), unshown: Default::default(), diag_clear, widen: false, outer: Vec::new(), uv: ([0.0; 2], 1.0), col: [1.0; 4], glyph_saved: None, glyph_up: Default::default(), probe, state: State::new(), r, dump_steps, dumped: Vec::new(), out: out.to_path_buf(), size: (w, h), unmodelled: Default::default(), live: false, surface: (0, 0), swaps: 0, shot_next: None, target: None, factor, last_post: None, wide: false, msaa: 1 })
    }

    /// An on-screen renderer (playable build) on a window's handles: every swap is drawn and presented; nothing dumped.
    ///
    /// # Safety
    /// The window must outlive the renderer (retro-wgpu Presenter).
    pub unsafe fn new_window(handles: retro_wgpu::present::WindowHandles, w: u32, h: u32) -> Result<GlRender, String> {
        // the Modern render thread (smooth frames, REGRANWICH_HFR=on|off overrides; set by native_run before this call)
        let r = if crate::renderthread::wanted() { Rend::Thread(unsafe { crate::renderthread::RenderThread::start(handles, w, h)? }) }
                else { Rend::Direct(crate::framehash::HashR::new(unsafe { GlRenderer::new_window(retro_wgpu::Backend::Vulkan, handles, w, h, true)? })) };
        // the same diagnostic as in the headless renderer: holes show in this colour (never a gate run)
        let diag_clear = std::env::var("REGRANWICH_DIAG_CLEAR").ok().map(|v| parse_clear(&v)).transpose()?;
        if let Some(c) = diag_clear { eprintln!("glrender: DIAGNOSTIC clear colour {c:?}"); }
        let mut g = GlRender { begin_mode: 0, plain: false, no_depth: false, filter_on: false, hud_marked: Default::default(), unshown: Default::default(), diag_clear, widen: false, outer: Vec::new(), uv: ([0.0; 2], 1.0), col: [1.0; 4], glyph_saved: None, glyph_up: Default::default(), probe: DrawProbe::default(), state: State::new(), r, dump_steps: Vec::new(), dumped: Vec::new(), out: std::path::PathBuf::new(), size: (w, h), unmodelled: Default::default(), live: true, surface: (w, h), swaps: 0, shot_next: None, target: None, factor: 0, last_post: None, wide: false, msaa: 1 };
        g.apply_factor();
        Ok(g)
    }

    /// Live runs: the render resolution target (see `RenderTarget`).
    pub fn set_render_target(&mut self, t: Option<RenderTarget>) { self.target = t; self.factor = 0; self.apply_factor(); }

    /// Live runs: widescreen Hor+ on or off (see `wide`).
    pub fn set_widescreen(&mut self, on: bool) { self.wide = on; self.factor = 0; self.apply_factor(); }
    /// MSAA samples for the live scene (1 = off); applied with the next output configuration
    pub fn set_msaa(&mut self, samples: u32) { self.msaa = samples.max(1); self.factor = 0; self.apply_factor(); }

    /// Texture filter (Modern; Original 0, 0): `aniso` 0 = single-level textures as the original, 1 = mip chains, 2..=16 = mip chains with that
    /// anisotropy; `bleed` = rings of transparent texels that take their drawn neighbours' colour (no dark fringe on cut-outs).
    /// For textures uploaded from now on, so before the game's first upload. The HUD keeps the original's sampling (hud_draw).
    pub fn set_texture_filter(&mut self, aniso: u16, bleed: u32) {
        self.filter_on = aniso > 0 || bleed > 0;
        crate::hires::track(self.filter_on);
        self.r.texture_filter(aniso, bleed);
        eprintln!("glrender: texture filter: anisotropy {aniso} (0 = no mips), edge bleed {bleed}");
    }

    /// Texture filter: how cut-out edges are drawn (retro-gl11 CutoutEdges). Before the game's first upload.
    pub fn set_cutout_edges(&mut self, on: retro_gl11::render::CutoutEdges) { self.r.cutout_edges(on); eprintln!("glrender: cut-out edges {on:?}"); }
    /// (draws with coverage or split, blended draws left alone) of a headless run
    pub fn cutout_stats(&mut self) -> (u64, u64) { self.r.direct().r.cutout_stats }

    /// The scene's internal size before the supersample factor: the game's size, or wide_w(height) x height.
    fn internal(&self) -> (u32, u32) { if self.wide { (crate::widescreen::View::new(self.size.0, self.size.1).wide, self.size.1) } else { self.size } }
    /// The extra width each side of a widened full-width viewport / ortho (0 when not wide).
    fn side(&self) -> i32 { let (iw, _) = self.internal(); (iw as i32 - self.size.0 as i32) / 2 }

    /// The supersample factor for the current game size, target and window; the output always fits the game's aspect
    /// into the window (letterboxed). Logged when it changes.
    fn apply_factor(&mut self) {
        let th = match self.target { None => self.size.1, Some(RenderTarget::Height(h)) => h, Some(RenderTarget::Window) => self.surface.1 };
        let max_tex = self.r.max_tex();
        let (iw, ih) = self.internal();
        let f = render_factor(th, (iw, ih), max_tex);
        if f == self.factor { return; }
        let want = th.div_ceil(self.size.1.max(1)).max(1);
        if f < want { eprintln!("live: render factor {want} lowered to {f} (device texture limit {max_tex})"); }
        self.factor = f;
        // the scene target is the game's size times f and the game's viewport is scaled by f in `swap` (retro-gl11's
        // supersample leaves an explicit glViewport unscaled, so it is not used); the game never sees f
        self.r.resize(iw * f, ih * f);
        let (sw, sh) = self.surface;
        if sw > 0 { self.r.resize_surface(sw, sh); }
        let cfg = retro_gl11::render::OutputConfig { supersample: 1, msaa: self.msaa, scale: retro_wgpu::ScaleMode::Fit, ..Default::default() };
        self.r.set_output(cfg, &mut self.last_post);
        eprintln!("live: render target {:?}, factor {f}, internal {}x{}{}, output {}x{}", self.target, iw * f, ih * f, if self.wide { " (widescreen)" } else { "" }, self.surface.0, self.surface.1);
    }

    /// Live present, with a read-back when a screenshot is due.
    fn live_present(&mut self) -> Result<(), String> { let r = self.live_present_now(); step_pace(); r }
    fn live_present_now(&mut self) -> Result<(), String> {
        if let Rend::Thread(t) = &mut self.r { t.send(crate::renderthread::Msg::Present { shot: self.shot_next.take() }); return Ok(()); }
        let r = self.r.direct();
        match self.shot_next.take() {
            None => r.present().map(|_| ()),
            Some(p) => {
                if let Some(img) = r.present_capture(true)? {
                    let path = p.with_file_name(format!("{}_{}x{}.rgba", p.file_name().and_then(|n| n.to_str()).unwrap_or("shot"), img.width, img.height));
                    std::fs::write(&path, &img.rgba).map_err(|e| format!("{}: {e}", path.display()))?;
                }
                Ok(())
            }
        }
    }

    /// REGRANWICH_DIAG_PANIC=render (diagnostic): a forced panic on the render thread (false without one)
    pub fn diag_panic_render(&mut self) -> bool { if let Rend::Thread(t) = &mut self.r { t.send(crate::renderthread::Msg::Panic); true } else { false } }

    /// The window's drawable size changed: the output follows, the game's internal size stays.
    pub fn resize_surface(&mut self, w: u32, h: u32) { self.surface = (w, h); self.r.resize_surface(w, h); if self.live { self.apply_factor(); } }
    /// Live runs: the game's client size changed (another resolution): the internal size follows, the output keeps the
    /// window's drawable size.
    pub fn set_internal(&mut self, w: u32, h: u32) {
        if self.size == (w, h) { return; }
        self.size = (w, h);
        self.factor = 0;
        self.apply_factor();
    }
    pub fn internal_size(&self) -> (u32, u32) { self.size }

    /// The GDI presenter (playable build): the window surface (0x00RRGGBB, top-down) as one textured quad over the
    /// client area, with its own GL state (the game's state is not touched).
    pub fn present_surface(&mut self, px: &[u32], w: u32, h: u32) -> Result<(), String> {
        let rgba: Vec<u8> = px.iter().flat_map(|&p| [(p >> 16) as u8, (p >> 8) as u8, p as u8, 0xff]).collect();
        self.r.tex_image(SURFACE_TEX, w, h, &rgba)?;
        let mut s = State::new();
        let f = self.factor.max(1) as i32;
        // widescreen: the 4:3 surface centred in the wide scene (pillarboxed), never stretched
        let sx = if self.wide { crate::widescreen::View::new(w as u32, h as u32).shift() } else { 0 };
        if self.wide {
            // the pillar bars are cleared black: the scene target still holds the last 3D frame, which would show at
            // the sides of a GDI screen (level intro, 2026-12-07); the 4:3 path draws over the whole target as before
            s.viewport(0, 0, crate::widescreen::View::new(w as u32, h as u32).wide as i32 * f, h as i32 * f);
            s.clear_color(0.0, 0.0, 0.0, 1.0); s.clear(0x4000);   // GL_COLOR_BUFFER_BIT
        }
        s.viewport(sx * f, 0, w as i32 * f, h as i32 * f);
        s.matrix_mode(GL_PROJECTION); s.load_identity(); s.ortho(0.0, w as f64, h as f64, 0.0, -1.0, 1.0);
        s.matrix_mode(GL_MODELVIEW); s.load_identity();
        s.enable(GL_TEXTURE_2D); s.bind_texture(SURFACE_TEX); s.color(1.0, 1.0, 1.0, 1.0);
        s.begin(GL_QUADS);
        for (u, v) in [(0.0f32, 0.0f32), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] { s.tex_coord(u, v); s.vertex(u * w as f32, v * h as f32, 0.0); }
        s.end();
        let (v, ops) = s.take_frame();
        self.r.frame(v, ops, &s.matrix(GL_PROJECTION), s.viewport_rect(), self.swaps, crate::renderthread::Kind::Surface, None);
        self.live_present()
    }

    /// One GL / WGL call (after the recording host answered it).
    pub fn call(&mut self, mem: &Mem, name: &str, w: &[u32], step: Option<u32>) {
        let a = |i: usize| w.get(i).copied().unwrap_or(0);
        let (side, gw) = (self.side(), self.size.0 as i32);   // widescreen: extra width each side; the game's width
        if self.probe.out.is_some() && step == Some(self.probe.step) {
            let s = &self.state;
            match name {
                "glBegin" => { self.probe.b = [f32::MAX, f32::MIN, f32::MAX, f32::MIN]; self.probe.n = 0; }
                "glVertex3fv" | "glVertex3f" => {
                    let v = if name == "glVertex3fv" { rd::<3, 12>(mem, a(0)) } else { [f(w, 0), f(w, 1), f(w, 2)] };
                    let m = s.matrix(0x1700);   // GL_MODELVIEW, column-major
                    let ex = m[0] * v[0] + m[4] * v[1] + m[8] * v[2] + m[12];
                    let ey = m[1] * v[0] + m[5] * v[1] + m[9] * v[2] + m[13];
                    let b = &mut self.probe.b;
                    b[0] = b[0].min(ex); b[1] = b[1].max(ex); b[2] = b[2].min(ey); b[3] = b[3].max(ey); self.probe.n += 1;
                }
                "glEnd" => {
                    let p = s.matrix(GL_PROJECTION);
                    let ortho = p[11] == 0.0 && p[15] == 1.0;
                    let stack: Vec<String> = a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().iter().rev().take(10).map(|x| format!("{x:x}")).collect());
                    let (b, n, tex) = (self.probe.b, self.probe.n, s.bound_texture());
                    if let Some(o) = self.probe.out.as_mut() {
                        use std::io::Write;
                        let _ = writeln!(o, "{:.1} {:.1} {:.1} {:.1} n {} tex {} {} col {:.3?} {}", b[0], b[1], b[2], b[3], n, if s.current_key().textured { tex } else { 0 }, if ortho { "ortho" } else { "persp" }, self.col, stack.join(","));
                        let _ = o.flush();   // the run ends by exit, which drops nothing
                    }
                }
                _ => {}
            }
        }
        let s = &mut self.state;
        match name {
            "glBegin" => {
                self.glyph_saved = None; if s.nearest { s.nearest = false; }
                if self.filter_on { s.draw_tag = if hud_draw() { retro_gl11::state::HUD_DRAW } else { 0 }; }
                s.blend_mode = if s.is_enabled(GL_TEXTURE_2D) { crate::ps1look::blend_mode(s.bound_texture()) } else { 0xff };   // PS1 blend modes
                if s.is_enabled(GL_TEXTURE_2D) && crate::ps1look::leaves_no_depth(s.bound_texture()) { s.depth_mask(false); self.no_depth = true; }   // see-through depth
                // a display picture ends at its edge: wrapped round, the filter drew a line of its first row under its last (the orange line under the bars)
                s.clamp = s.is_enabled(GL_TEXTURE_2D) && crate::evenhud::own_size(s.bound_texture());
                self.begin_mode = a(0); self.plain = false; crate::ps1look::plain_reset();
                self.outer.clear(); self.widen = side > 0 && a(0) == 4 && crate::widescreen::end_credits(mem);
                s.begin(a(0))
            }
            "glEnd" => { if self.widen { for t in self.outer.chunks_exact(3) { for (v, uv, q, c) in crate::widescreen::outer_strip([t[0], t[1], t[2]]).into_iter().flatten() {
                    s.color(c[0], c[1], c[2], c[3]); s.tex_coord4(uv[0], uv[1], 0.0, q); s.vertex(v[0], v[1], v[2]); } } }
                s.end(); if std::mem::take(&mut self.plain) { plain_state(s, false); } if std::mem::take(&mut self.no_depth) { s.depth_mask(true); } s.nearest = false; s.clamp = false; if let Some(t) = self.glyph_saved.take() { s.bind_texture(t); } }
            "glVertex3fv" => {
                // hi-res HUD / menu art (hires.rs): a 2D screen insert's quad samples nearest
                if !s.nearest && crate::hires::is_flat(a(0)) && crate::glyphs::tag_at(a(0)).is_none() { s.nearest = true; }
                // text and flat inserts keep their texels (texture filter: the edge bleed made the dialogue's letters fuzzy, 2026-12-23)
                // only a textured quad: the fade over the whole picture has none, and what is still bound then belongs to the world
                if self.filter_on && s.is_enabled(GL_TEXTURE_2D) && crate::hires::flat_drawn(a(0)) { let n = s.bound_texture(); if self.hud_marked.insert(n) { self.r.mark_hud(n); } }
                // controller glyphs: a prompt icon's quad (glyphs.rs) draws with the pad's glyph texture
                if self.glyph_saved.is_none() {
                    if let Some(t) = crate::glyphs::tag_at(a(0)) {
                        if self.glyph_up.insert(t) { if let Some((w, h, px)) = crate::glyphs::image(t) {
                            // rows bottom-up, as the game's own uploads (GL's texture origin)
                            let flipped: Vec<u8> = px.chunks(w as usize * 4).rev().flatten().copied().collect();
                            if let Err(e) = self.r.tex_image(t, w, h, &flipped) { eprintln!("glrender: icon {t:#x}: {e}"); }
                            self.r.mark_hud(t);
                        } }
                        s.nearest = true;   // the font's own pixels
                        self.glyph_saved = Some(s.bound_texture());
                        s.bind_texture(t);
                    }
                }
                glkeys_census(mem, Some(a(0)));
                let mut v = rd::<3, 12>(mem, a(0));
                if self.glyph_saved.is_some() { let f = crate::glyphs::fit_vertex(mem, a(0), [v[0], v[1], v[2]]); v[0] = f[0]; v[1] = f[1]; v[2] = f[2]; }
                if crate::hfrcensus::enabled() { crate::hfrcensus::vertex(a(0), [v[0], v[1], v[2]]); }
                // smooth frames blend: the vertex carries its key-table index (u32::MAX = never blends)
                if crate::hfrblend::enabled() { s.vertex_src = crate::hfrblend::vertex(a(0), [v[0], v[1], v[2]]); }
                // brightness: world vertex colours x the PS1-light scale, clamped to 1.0 before the
                // modulate (the PS1 lights above neutral, the PC's colours are halved); 3D vertices only (z != 0, as
                // retro-gl11's own scale), 2D / HUD / text unchanged
                // REGRANWICH_DIAG_COLORS=<step>[,<step>] (diagnostic, brightness): the game's colours of the 3D vertices drawn
                // in those steps, per bound texture (printed at the step's swap)
                if v[2] != 0.0 && crate::ps1light::diag_on() { crate::ps1light::diag_note(s.bound_texture(), self.col); }
                if crate::nearcut::on() { if let Some((uv, q)) = crate::nearcut::weight(self.uv, v[2]) { self.uv = (uv, q); s.tex_coord4(uv[0], uv[1], 0.0, q); } }
                if crate::ps1look::draws_on() { let k = s.current_key(); crate::ps1look::draw(if k.textured { s.bound_texture() } else { 0 }, format!("blend {:x?} atest {:x?} depth {:x?} write {}", k.blend, k.alpha_test, k.depth_test, k.depth_write as u8), &v, self.col); }
                // PS1 blend modes: a face without an image, see-through on the PS1 only: half and half, no depth, as its own draw
                if crate::ps1look::on() && crate::ps1look::plain_now() != self.plain {
                    self.plain = !self.plain; s.end(); plain_state(s, self.plain); s.begin(self.begin_mode);
                }
                if self.plain { let c = self.col; s.color(c[0], c[1], c[2], 0.5); s.vertex(v[0], v[1], v[2]); s.color(c[0], c[1], c[2], c[3]); } else
                if (4..=7).contains(&s.blend_mode) {   // PS1 blend modes: the PS1's own factor, no brightness on top
                    let (m, c) = crate::ps1look::vertex(crate::ps1look::blend_mode(s.bound_texture()), self.col, v[2]); let k = std::mem::replace(&mut s.color_scale, 1.0);
                    s.blend_mode = m; s.color(c[0], c[1], c[2], c[3]); s.vertex(v[0], v[1], v[2]);
                    s.color(self.col[0], self.col[1], self.col[2], self.col[3]); s.color_scale = k;
                } else { s.vertex(v[0], v[1], v[2]); }
                if self.widen { self.outer.push(([v[0], v[1], v[2]], self.uv.0, self.uv.1, self.col)); }
                s.vertex_src = u32::MAX;
            }
            "glVertex3f" => {
                glkeys_census(mem, None);
                let v = [f(w, 0), f(w, 1), f(w, 2)];
                s.vertex(v[0], v[1], v[2]);
            }
            "glColor3fv" => { let mut c = rd::<3, 12>(mem, a(0)); if crate::levelcol::on() { c = crate::levelcol::color(mem, Some(a(0)), [c[0], c[1], c[2]], s.bound_texture()); } self.col = [c[0], c[1], c[2], 1.0]; s.color(c[0], c[1], c[2], 1.0); }
            "glColor3f" => { self.col = [f(w, 0), f(w, 1), f(w, 2), 1.0]; s.color(f(w, 0), f(w, 1), f(w, 2), 1.0) }
            "glColor4f" => { let mut c = [f(w, 0), f(w, 1), f(w, 2)]; if crate::levelcol::on() { c = crate::levelcol::color(mem, None, c, s.bound_texture()); } self.col = [c[0], c[1], c[2], f(w, 3)]; s.color(c[0], c[1], c[2], f(w, 3)) }
            "glTexCoord2f" => { self.uv = ([f(w, 0), f(w, 1)], 1.0); s.tex_coord(f(w, 0), f(w, 1)) }
            "glTexCoord4f" => { self.uv = ([f(w, 0), f(w, 1)], f(w, 3)); s.tex_coord4(f(w, 0), f(w, 1), f(w, 2), f(w, 3)) }
            "glTexCoord4fv" => { let t = rd::<4, 16>(mem, a(0)); self.uv = ([t[0], t[1]], t[3]); s.tex_coord4(t[0], t[1], t[2], t[3]); }
            "glEnable" => s.enable(a(0)),
            "glDisable" => s.disable(a(0)),
            "glBlendFunc" => s.blend_func(a(0), a(1)),
            "glAlphaFunc" => s.alpha_func(a(0), f(w, 1)),
            "glDepthFunc" => s.depth_func(a(0)),
            "glDepthMask" => s.depth_mask(a(0) != 0),
            "glClearColor" => { let c = self.diag_clear.unwrap_or([f(w, 0), f(w, 1), f(w, 2)]); s.clear_color(c[0], c[1], c[2], f(w, 3)) }
            "glClear" => s.clear(a(0)),
            // widescreen: the game's full-width viewport covers the wide scene (other viewports shift to stay centred)
            "glViewport" => {
                let (x, y, vw, vh) = (a(0) as i32, a(1) as i32, a(2) as i32, a(3) as i32);
                if side > 0 && x == 0 && vw == gw { s.viewport(0, y, vw + 2 * side, vh) } else { s.viewport(x + side, y, vw, vh) }
            }
            "glMatrixMode" => s.matrix_mode(a(0)),
            "glLoadIdentity" => s.load_identity(),
            // widescreen: a full-width ortho (span = the game's width) widens by the same amount each side (Hor+)
            "glOrtho" => {
                let (l, r) = (d(w, 0), d(w, 2));
                let (l, r) = if side > 0 && (r - l) == gw as f64 { (l - side as f64, r + side as f64) } else { (l, r) };
                s.ortho(l, r, d(w, 4), d(w, 6), d(w, 8), d(w, 10))
            }
            "glBindTexture" => s.bind_texture(a(1)),
            "glTexImage2D" => { crate::hfrcensus::texture_change(); self.tex_image(mem, w) }
            "glDeleteTextures" => {
                crate::hfrcensus::texture_change();
                for k in 0..a(0) {
                    if let Some(b) = mem.read_bytes(a(1) + 4 * k, 4) { let n = u32::from_le_bytes([b[0], b[1], b[2], b[3]]); self.hud_marked.remove(&n); crate::ps1look::deleted(n); self.r.delete_texture(n); }
                }
            }
            "glTexParameterf" => {
                // the GL defaults this host draws with: LINEAR filters, REPEAT wrap; anything else is not modelled yet
                let v = f(w, 2);
                let ok = a(0) == GL_TEXTURE_2D && match a(1) {
                    GL_TEXTURE_MAG_FILTER | GL_TEXTURE_MIN_FILTER => v == GL_LINEAR,
                    GL_TEXTURE_WRAP_S | GL_TEXTURE_WRAP_T => v == GL_REPEAT,
                    _ => false,
                };
                if !ok { *self.unmodelled.entry(format!("glTexParameterf {:#x} {:#x} {v}", a(0), a(1))).or_insert(0) += 1; }
            }
            "glDepthRange" => { if d(w, 0) != 0.0 || d(w, 2) != 1.0 { *self.unmodelled.entry(format!("glDepthRange {} {}", d(w, 0), d(w, 2))).or_insert(0) += 1; } }
            // state with no effect on this path (smooth shading and filled polygons are the defaults; hints, finish, flush)
            "glShadeModel" | "glPolygonMode" | "glHint" | "glFinish" | "glFlush" | "glGetError" | "glGetString" | "glGetIntegerv"
            | "wglCreateContext" | "wglMakeCurrent" | "wglDeleteContext" | "wglGetCurrentContext" => {}
            "wglSwapBuffers" | "SwapBuffers" => {
                if crate::hfrcensus::enabled() {
                    // the camera record 0x639940 (9 i16 rotation, 4.12; then 3 i32 translation at +0x14)
                    let mut cam = [0i32; 12];
                    for (k, c) in cam.iter_mut().enumerate().take(9) { *c = mem.i16(0x639940 + 2 * k as u32) as i32; }
                    for k in 0..3 { cam[9 + k] = mem.i32(0x639954 + 4 * k as u32); }
                    crate::hfrcensus::swap(cam);
                }
                self.swap(step)
            }
            _ => { *self.unmodelled.entry(name.to_string()).or_insert(0) += 1; }
        }
    }

    fn tex_image(&mut self, mem: &Mem, w: &[u32]) {
        let a = |i: usize| w.get(i).copied().unwrap_or(0);
        let (target, level, tw, th, format, ty, p) = (a(0), a(1), a(3), a(4), a(6), a(7), a(8));
        if target != GL_TEXTURE_2D || level != 0 || ty != GL_UNSIGNED_BYTE || !(format == GL_RGB || format == GL_RGBA) {
            *self.unmodelled.entry(format!("glTexImage2D target {target:#x} level {level} format {format:#x} type {ty:#x}")).or_insert(0) += 1;
            return;
        }
        let bpp = if format == GL_RGBA { 4 } else { 3 };
        let px = mem.read_bytes(p, (tw * th * bpp) as usize).unwrap_or_default();
        let rgba = if bpp == 3 { GlRenderer::rgb_to_rgba(&px) } else { px };
        let name = self.state.bound_texture();
        // REGRANWICH_DIAG_TEXDUMP=<dir> (diagnostic, hi-res design mockups): every texture up to 64 x 64 as
        // <dir>/tex_<name>_<w>x<h>.rgba (as uploaded)
        if let Ok(d) = std::env::var("REGRANWICH_DIAG_TEXDUMP") { if tw <= 64 && th <= 64 { let _ = std::fs::write(std::path::Path::new(&d).join(format!("tex_{name}_{tw}x{th}.rgba")), &rgba); } }
        self.hud_marked.remove(&name);
        let rgba = crate::ps1look::take(name, tw, th).unwrap_or(rgba);
        if let Err(e) = self.r.tex_image(name, tw, th, &rgba) { eprintln!("glrender: texture {name} {tw}x{th}: {e}"); }
    }

    /// The swap: the frame is drawn and read back only for a dump step (its first swap), else dropped.
    fn swap(&mut self, step: Option<u32>) {
        let lines = self.internal().1 * self.factor.max(1); crate::evenhud::due(lines, |n, p| { self.hud_marked.remove(&n); if let Err(e) = self.r.tex_image(n, p.w, p.h, &p.px) { eprintln!("glrender: display picture {n} {}x{}: {e}", p.w, p.h); } });
        crate::glyphs::frame_done();
        // brightness: the PS1's byte / 128 modulate vs the PC's byte / 255: retro-gl11's
        // own colour scale on 3D vertices (z != 0), unclamped, the shader saturates after the texture modulate
        self.state.color_scale = crate::ps1light::scale().unwrap_or(1.0);
        crate::hires::frame_done();
        crate::ps1light::diag_frame(step);
        if crate::ps1look::draws_on() { crate::ps1look::draws_swap(step); }
        self.swaps += 1;
        // smooth frames: this frame's blend keys; taken at every swap so the per-tick state never spans two frames
        let fk = if crate::hfrblend::enabled() { Some(crate::hfrblend::take_frame()) } else { None };
        let fk = fk.filter(|_| crate::hfrblend::blend_on() || crate::fadein::on());   // the draw distance fade-in needs the keys too
        // REGRANWICH_LIVE_SHOT_STEPS=<dir>:<step>,<step>... (diagnostic, live step-clock runs: the live pump does not run
        // while a gate replay answers PeekMessageA): the live present of those steps is read back to <dir>/live_s<step>
        if self.live {
            if let (Some(st), Ok(v)) = (step, std::env::var("REGRANWICH_LIVE_SHOT_STEPS")) {
                if let Some((d, l)) = v.split_once(':') {
                    if l.split(',').any(|x| x.trim().parse::<u32>().ok() == Some(st)) && !self.dumped.contains(&st) {
                        self.dumped.push(st);
                        self.shot_next = Some(std::path::Path::new(d).join(format!("live_s{st}")));
                    }
                }
            }
        }
        let (mut v, mut ops) = self.state.take_frame();
        if crate::ps1look::on() { crate::ps1look::plain_frame(); crate::ps1look::after_solids(&mut ops); crate::ps1look::order(&v, &mut ops); }
        if self.live {
            let proj = self.state.matrix(GL_PROJECTION);
            let f = self.factor.max(1) as i32;
            let (x, y, w, h) = self.state.viewport_rect();
            let vp = (x * f, y * f, w * f, h * f);
            self.r.frame(v, ops, &proj, vp, self.swaps, crate::renderthread::Kind::World, fk);
            match self.live_present() { Ok(()) => self.unshown.shown(), Err(e) => if self.unshown.failed(&e, std::time::Instant::now()).1 { panic!("the picture can not be shown any more: {e}"); } }
            return;
        }
        let Some(st) = step else { return };
        if !self.dump_steps.contains(&st) || self.dumped.contains(&st) { return; }
        self.dumped.push(st);
        let proj = self.state.matrix(GL_PROJECTION);
        let f = self.factor.max(1) as i32;
        let (x, y, w, h) = self.state.viewport_rect();
        let vp = (x * f, y * f, w * f, h * f);
        self.r.frame(v, ops, &proj, vp, self.swaps, crate::renderthread::Kind::World, None);
        match self.r.direct().present_capture(true) {
            Ok(Some(img)) => {
                let path = self.out.join(format!("native_s{st}_{}x{}.rgba", img.width, img.height));
                if let Err(e) = std::fs::write(&path, &img.rgba) { eprintln!("glrender: {}: {e}", path.display()); }
            }
            Ok(None) => eprintln!("glrender: step {st}: no image read back"),
            Err(e) => eprintln!("glrender: step {st}: {e}"),
        }
        let text: String = self.unmodelled.iter().map(|(k, n)| format!("{k}\t{n}\n")).collect();
        let _ = std::fs::write(self.out.join("glrender_unmodelled.txt"), text);
    }
}

#[cfg(test)]
mod target_tests {
    #[test]
    fn cutout_edges_settings() {
        use {super::cutout_edges_setting as f, retro_gl11::render::CutoutEdges::*};
        assert_eq!((f(None, "modern"), f(None, "original"), f(Some("x"), "original")), (Split, Blended, Blended));
        assert_eq!((f(Some("blended"), "modern"), f(Some("Coverage"), "original"), f(Some("split"), "original")), (Blended, Coverage, Split));
    }
    #[test]
    fn texture_filter_settings() {
        use super::texture_filter_setting as f;
        assert_eq!(f(None, None, "modern"), (16, 2));
        assert_eq!(f(None, None, "original"), (0, 0));
        assert_eq!(f(Some("0"), Some("0"), "modern"), (0, 0));
        assert_eq!(f(Some("4"), Some("1"), "original"), (4, 1));
        assert_eq!(f(Some("17"), Some("x"), "original"), (0, 0));   // out of range / not a number: the preset's
    }
    #[test]
    fn diag_clear_colour() {
        assert_eq!(super::parse_clear("255,0,255"), Ok([1.0, 0.0, 1.0]));
        for bad in ["", "1,2", "1,2,3,4", "256,0,0", "a,b,c"] { assert!(super::parse_clear(bad).is_err(), "{bad}"); }
    }

    use super::*;
    #[test]
    fn factor_rule() {
        assert_eq!(RenderTarget::parse("window"), Some(RenderTarget::Window));
        assert_eq!(RenderTarget::parse("1440"), Some(RenderTarget::Height(1440)));
        assert_eq!(RenderTarget::parse("0"), None);
        assert_eq!(render_factor(1440, (640, 480), 8192), 3);    // 1920x1440
        assert_eq!(render_factor(1200, (640, 480), 8192), 3);    // 2.5 -> 3, fitted down to 1600x1200
        assert_eq!(render_factor(960, (640, 480), 8192), 2);
        assert_eq!(render_factor(480, (640, 480), 8192), 1);
        assert_eq!(render_factor(100, (640, 480), 8192), 1);     // never below the game's size
        assert_eq!(render_factor(2160, (1024, 768), 8192), 3);   // 3072x2304
        assert_eq!(render_factor(4320, (640, 480), 2048), 3);    // clamped by a 2048 texture limit (3 x 640 = 1920)
    }
}
