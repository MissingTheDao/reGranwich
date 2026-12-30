//! native_run: boots the generated game through its own WinMain 0x4147f0 on the native hosts.
//! Configuration by environment (tools/game/native_run.sh sets it):
//!   REGRANWICH_INSTALL   install folder (holds track\, data\)
//!   REGRANWICH_DISC      disc root (holds Datas\)
//!   REGRANWICH_OUT       output folder: calls.log, state_s<n>.bin, heap_s<n>.bin, header.txt, write\ (files the game writes)
//!   REGRANWICH_RUN_HEADER  `exe <sha256> pad <sha256>` (the scripted heap table must carry the same)
//!   REGRANWICH_HEAP_TABLE  scripted heap placement table (gate runs); unset = plain placement at 0x10000000
//!   REGRANWICH_STATESTEP   comma list of steps that dump state and heap at step start
//!   REGRANWICH_LANGUAGE   0 English, 1 French, 2 German, 3 Spanish, 4 Italian, 6 Dutch
//!   REGRANWICH_START      1p, 2p or load:<slot>: start without the game's menu; not with /skip_intro in the command line
//!   REGRANWICH_QUIT_STEP   the step at whose start the run ends (exit 0, after flushing)
//!   REGRANWICH_CMDLINE     WinMain's command line (default "/win /ogl /skip_intro", as the capture)
//!   REGRANWICH_DISPLAY_MODES  the fixed display list (tools/game/display_modes.txt, comma list)
//! The step boundary is the capture's: the start of 0x4011c0 (its first instruction is the call tbtrace hooks), seen
//! through the runtime's `dump_at` entry hook. Until all hosts exist the run stops at the first trap with its name.
//! Reads game-data.bin (image.rs; REGRANWICH_GAME_DATA=<file> outside an installation) and the player's own disc files.

use render::calllog::CallLog;
use render::heap::{Heap, Placement, Table};
use render::image;
use render::loadio::{LoadIo, Roots};
use render::native::NativeHost;
use render::win32::{parse_modes, Win32};
use sim::mem::Mem;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::path::PathBuf;

const STEP_FN: u32 = 0x4011c0;
const WINMAIN: u32 = 0x4147f0;
const CMDLINE_AT: u32 = 0x7f00_0000;
/// the window-message flag the title and menus wait for (tbtrace's any-key poke; EU, LOCAL)
const ANYKEY: u32 = 0x6396e8;
static PAD_AUX: std::sync::OnceLock<render::dinput::pad::Pad> = std::sync::OnceLock::new();

struct Run { heap: Rc<RefCell<Heap>>, img: image::Image, out: PathBuf, states: Vec<u32>, quit: Option<u32>, clock_peek: std::sync::OnceLock<Box<dyn Fn() -> u64>> }
thread_local! {
    static RUN: Cell<Option<&'static Run>> = const { Cell::new(None) };
    static STEP: Cell<u32> = const { Cell::new(0) };
}

fn env(k: &str) -> Option<String> { std::env::var(k).ok().filter(|v| !v.is_empty()) }

/// Time Busters' analogue band for the radial stick map: the game reads the stick byte 128 + lX and moves only outside
/// 0x4d..0xb2 (0x460f80), i.e. lX >= 50 or <= -52 of its DIPROP_RANGE -127..128.
fn tb_radial() -> render::livejoy::Radial {
    let f = |k: &str, d: f64| env(k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(d);
    render::livejoy::Radial { inner: f("REGRANWICH_PAD_DEADZONE", 0.15), outer: f("REGRANWICH_PAD_OUTER", 0.95), pos_start: 50, pos_max: 128, neg_start: -52, neg_max: -127, min_frac: 0.08 }
}

/// The game's entry hook: the step boundary at 0x4011c0.
/// Dumps keyed by message-pump anchor (M2a: the menu runs no game steps), as the capture proxy's A2M_DUMP_ANCHORS /
/// A2M_FRAME_ANCHORS: REGRANWICH_DUMP_ANCHORS writes state_a<n>.bin + heap_a<n>.bin (stale bytes as stale_a<n>.txt),
/// REGRANWICH_FRAME_ANCHORS writes the window surface as menu_a<n>_<w>x<h>.rgba.
static HUD_DIAG: std::sync::OnceLock<std::sync::Mutex<std::fs::File>> = std::sync::OnceLock::new();
static WIDE_TOO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The live exit hook: the widescreen hook (when on) and the controller glyphs drawer exit (glyphs.rs).
fn live_exit(mem: &mut Mem, f: u32, ret: u32) {
    if WIDE_TOO.load(std::sync::atomic::Ordering::Relaxed) { render::widescreen::on_exit(mem, f, ret); }
    match f { 0x4662f0 => render::glyphs::drawer_exit(mem), 0x466d50 => { render::glyphs::text_exit(mem); render::menu::text_exit(mem); } _ => {} }
}
/// Camera lead: the turn the follow camera has just stored for the next step (record 0x4d5120: body +0x2c, offset +0xd0 / +0xd8, flags +0xe0). Its pivot,
/// the followed character or the point between both, still lies in the function's scratch at *0x639a00 + 0x134. No lead with two players, in
/// the pause menu or while the flags hold the turn at 0.
fn camera_lead(mem: &mut Mem) {
    let c = 0x4d5120u32; let sc = mem.u32(0x639a00);
    let ok = sc != 0 && mem.u8(0x4d2794) == 1 && mem.u8(0x4d24a4) & 0x1f == 0 && mem.u32(c + 0xe0) & 0x38 == 0;
    let l = if ok { render::camlead::stored(std::array::from_fn(|i| mem.i32(c + 0x2c + 4 * i as u32)), [mem.i32(c + 0xd0), mem.i32(c + 0xd8)], std::array::from_fn(|i| mem.i32(sc + 0x134 + 4 * i as u32))) } else { None };
    render::hfrblend::cam_lead(l);
}
/// REGRANWICH_HUD_DIAG's exit hook: the widescreen hook first (when on), then the 0x404d40 line.
fn hud_exit(mem: &mut Mem, f: u32, ret: u32) {
    if WIDE_TOO.load(std::sync::atomic::Ordering::Relaxed) { render::widescreen::on_exit(mem, f, ret); }
    if f == 0x404d40 {
        if let Some(m) = HUD_DIAG.get() {
            use std::io::Write;
            let _ = writeln!(m.lock().unwrap(), "{:?} {} {}", render::calllog::step_now(), mem.f32(0x639aa0), mem.f32(0x639aa4));
        }
    }
}

fn anchor_hook(mem: &mut Mem, n: u64, window: &render::gdi::Surface) {
    thread_local! { static LISTS: (Vec<u64>, Vec<u64>) = (
        env("REGRANWICH_DUMP_ANCHORS").map(|v| v.split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default(),
        env("REGRANWICH_FRAME_ANCHORS").map(|v| v.split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default()); }
    let Some(run) = RUN.with(|r| r.get()) else { return };
    let (dump, frame) = LISTS.with(|l| (l.0.contains(&n), l.1.contains(&n)));
    if dump {
        std::fs::write(run.out.join(format!("state_a{n}.bin")), image::state_dump(mem, &run.img)).expect("state dump");
        std::fs::write(run.out.join(format!("heap_a{n}.bin")), run.heap.borrow().dump(mem)).expect("heap dump");
        let stale: Vec<u32> = a2m_gen_runtime::mem::STALE_COPIED.with(|s| { let mut v: Vec<u32> = s.borrow().iter().copied().collect(); v.sort(); v });
        if a2m_gen_runtime::mem::UNINIT.with(|u| u.borrow().is_some()) {
            let _ = std::fs::write(run.out.join(format!("stale_a{n}.txt")), stale.iter().map(|a| format!("{a:08x}\n")).collect::<String>());
        }
    }
    if frame { let _ = std::fs::write(run.out.join(format!("menu_a{n}_{}x{}.rgba", window.w, window.h)), window.rgba()); }
}

static INSERTS: std::sync::OnceLock<Option<(u32, Vec<u32>, std::sync::Mutex<std::fs::File>)>> = std::sync::OnceLock::new();
/// REGRANWICH_DIAG_HFRKEYS=1 (diagnostic only; smooth frames phase 0 passive capture, 2026-12-08): the per-vertex keys of
/// each tick (world: the point's level-data address at 0x4095e0; object: (object at 0x469aa0, part at 0x406d90, point at
/// 0x409640); HUD: 0x409640 under the HUD pass 0x464480) compared with the previous tick's; reads memory only.
#[derive(Default)]
struct HfrKeys { obj: u32, part: u32, cur: [std::collections::HashSet<(u32, u32, u32)>; 3], prev: [std::collections::HashSet<(u32, u32, u32)>; 3],
    ticks: u64, keys: [u64; 3], matched: [u64; 3], dup: [u64; 3], partial: u64,
    /// world passes (0x465710 entries) this tick and the histogram over ticks; object pointer -> type byte (+0x31) and
    /// model part seen last tick, and how often a pointer came back with another type (a reused slot)
    views: u32, view_hist: std::collections::BTreeMap<u32, u64>, types: std::collections::HashMap<u32, u8>, types_prev: std::collections::HashMap<u32, u8>, retyped: u64, retyped_log: u32 }
thread_local! { static HFR: std::cell::RefCell<Option<HfrKeys>> = const { std::cell::RefCell::new(None) }; }
thread_local! { static HFR_MEM_TYPE: std::cell::Cell<u8> = const { std::cell::Cell::new(0) }; }
fn hfr_keys(f: u32, args: &[u32]) {
    HFR.with(|h| {
        let mut h = h.borrow_mut();
        let Some(k) = h.as_mut() else { return };
        let a0 = args.first().copied().unwrap_or(0);
        if f == 0x469aa0 && a0 != 0 {
            let ty = HFR_MEM_TYPE.with(|t| t.get());
            k.types.insert(a0, ty);
            if let Some(&old) = k.types_prev.get(&a0) {
                if old != ty { k.retyped += 1; if k.retyped_log < 20 { k.retyped_log += 1; eprintln!("hfrkeys {:?} object {a0:#x} type {old} -> {ty} (slot reused)", render::calllog::step_now()); } }
            }
        }
        match f {
            0x469aa0 => { k.obj = a0; }
            0x465710 => k.views += 1,
            0x406d90 => k.part = a0,
            0x4095e0 => { if !k.cur[0].insert((a0, 0, 0)) { k.dup[0] += 1; } }
            0x409640 => {
                let hud = a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().contains(&0x464480));
                let (i, key) = if hud { (2, (0, k.part, a0)) } else { (1, (k.obj, k.part, a0)) };
                if !k.cur[i].insert(key) { k.dup[i] += 1; }
            }
            0x4011c0 => {
                let st = render::calllog::step_now();
                let mut lost = Vec::new();
                for i in 0..3 {
                    let m = k.cur[i].intersection(&k.prev[i]).count() as u64;
                    if !k.prev[i].is_empty() {
                        k.keys[i] += k.cur[i].len() as u64; k.matched[i] += m;
                        if m < k.cur[i].len() as u64 { lost.push(format!("{}:{}/{}", ["world", "object", "hud"][i], m, k.cur[i].len())); }
                    }
                    k.prev[i] = std::mem::take(&mut k.cur[i]);
                }
                k.ticks += 1;
                *k.view_hist.entry(k.views).or_insert(0) += 1; k.views = 0;
                k.types_prev = std::mem::take(&mut k.types);
                if !lost.is_empty() { k.partial += 1; if k.partial <= 200 { eprintln!("hfrkeys {st:?} unmatched {}", lost.join(" ")); } }
            }
            _ => {}
        }
    });
}
thread_local! { static PACER_AT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
/// REGRANWICH_DIAG_CAMSIG=<file> (diagnostic only; smooth frames camera-cut census): one line per
/// tick: step, world-camera rotation delta (largest 3x3 element change / 4096) and its second difference, translation
/// delta and its second difference, eye / target moves of the 0x406280 records, the follow cameras' flags (+0xe0, bit 4 =
/// snap-behind) and mode (+0x3c) at 0x437800 entry, the snap routines entered (0x437180 / 0x4373c0 / 0x437260), the
/// camera records 0x406280 was called with.
#[derive(Default)]
struct CamSig { out: Option<std::io::BufWriter<std::fs::File>>, cam: Option<[i32; 12]>, prev: Option<[i32; 12]>, dprev: Option<[f64; 10]>,
    recs: Vec<(u32, [i32; 6])>, objs: Vec<(u32, u32)>, rec_prev: std::collections::HashMap<u32, [i32; 6]>, cams: Vec<(u32, u32, u32)>, snaps: Vec<u32> }
thread_local! { static CAMSIG: std::cell::RefCell<Option<CamSig>> = const { std::cell::RefCell::new(None) }; }
fn camsig(mem: &mut Mem, f: u32, args: &[u32]) {
    CAMSIG.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_none() {
            if !render::env_set!("REGRANWICH_DIAG_CAMSIG") { return; }   // read once: this runs at every call of the game
            let Some(p) = std::env::var_os("REGRANWICH_DIAG_CAMSIG") else { return };
            *c = Some(CamSig { out: std::fs::File::create(p).ok().map(std::io::BufWriter::new), ..Default::default() });
        }
        let c = c.as_mut().unwrap();
        let a0 = args.first().copied().unwrap_or(0);
        match f {
            0x404c30 if a2m_gen_runtime::calls::CALLS.with(|k| { let k = k.borrow(); k.len() >= 2 && k[k.len() - 2] == 0x465710 }) => {
                if c.cam.is_none() {
                    let mut cam = [0i32; 12];
                    for (k, v) in cam.iter_mut().enumerate().take(9) { *v = mem.i16(a0 + 2 * k as u32) as i32; }
                    for k in 0..3 { cam[9 + k] = mem.i32(a0 + 20 + 4 * k as u32); }
                    c.cam = Some(cam);
                }
            }
            0x406280 => { let mut r = [0i32; 6]; for (k, v) in r.iter_mut().enumerate() { *v = mem.i32(a0 + 4 * k as u32); } c.recs.push((a0, r)); }
            0x437800 => { let cam = args.get(1).copied().unwrap_or(0); if cam != 0 { c.cams.push((cam, mem.u32(cam + 0xe0), mem.u32(cam + 0x3c))); } }
            0x437180 | 0x4373c0 | 0x437260 | 0x405b50 | 0x45a060 | 0x4347c0 => c.snaps.push(f),
            // the camera-object driver: eye from an animated node (its second argument's +0x10 bit 0x40 = eased 1/8 per tick)
            0x464820 => {
                let p2 = args.get(1).copied().unwrap_or(0);
                let node = if a0 != 0 { mem.u32(a0 + 8) } else { 0 };
                let eased = p2 != 0 && mem.u32(p2) != 0 && mem.u8(mem.u32(p2) + 0x10) & 0x40 != 0;
                c.snaps.push(0x46_0000 | eased as u32);
                c.objs.push((a0, node));
            }
            0x4011c0 => {
                use std::io::Write;
                let step = render::calllog::step_now().unwrap_or(0);
                let (mut d, mut line) = ([0f64; 10], String::new());
                if let (Some(n), Some(p)) = (c.cam, c.prev) {
                    for k in 0..9 { d[k] = (n[k] - p[k]) as f64 / 4096.0; }
                    d[9] = (((n[9] - p[9]) as f64).powi(2) + ((n[10] - p[10]) as f64).powi(2) + ((n[11] - p[11]) as f64).powi(2)).sqrt();
                    let rot = d[..9].iter().fold(0f64, |m, x| m.max(x.abs()));
                    let (rot2, tr2) = match c.dprev { Some(q) => ((0..9).fold(0f64, |m, k| m.max((d[k] - q[k]).abs())), (d[9] - q[9]).abs()), None => (-1.0, -1.0) };
                    line = format!("{rot:.3} {rot2:.3} {:.0} {tr2:.0}", d[9]);
                    c.dprev = Some(d);
                } else if c.cam.is_some() { c.dprev = None; }
                if c.cam.is_some() { c.prev = c.cam; }
                let mut recs = String::new();
                for (a, r) in &c.recs {
                    let mv = |o: usize, q: &[i32; 6]| (((r[o] - q[o]) as f64).powi(2) + ((r[o + 1] - q[o + 1]) as f64).powi(2) + ((r[o + 2] - q[o + 2]) as f64).powi(2)).sqrt();
                    match c.rec_prev.get(a) { Some(q) => recs += &format!(" rec {a:#x} eye {:.0} tgt {:.0}", mv(0, q), mv(3, q)), None => recs += &format!(" rec {a:#x} new") }
                }
                c.rec_prev = c.recs.drain(..).collect();
                let cams: String = c.cams.drain(..).map(|(a, fl, m)| format!(" cam {a:#x} fl {fl:#x} mode {m:#x}")).collect();
                let snaps: String = c.snaps.drain(..).map(|f| if f >> 16 == 0x46 { format!(" objcam{}", if f & 1 != 0 { "-eased" } else { "" }) } else { format!(" snap {f:#x}") }).collect();
                let snaps = snaps + &c.objs.drain(..).map(|(o, n)| format!(" obj {o:#x}/{n:#x}")).collect::<String>();
                if !line.is_empty() || !recs.is_empty() {
                    // the camera mode word of player 0 (0x4d515c: 0x400 / 0x800 fixed eye / target, 0x20 eased, 0x100 object camera)
                    let m = mem.u32(0x4d515c);
                    if let Some(o) = c.out.as_mut() { let _ = writeln!(o, "{step} {line}{recs}{cams}{snaps} m {m:#x}"); let _ = o.flush(); }
                }
                c.cam = None;
            }
            _ => {}
        }
    });
}

fn hfr_keys_summary() {
    HFR.with(|h| if let Some(k) = h.borrow().as_ref() {
        for i in 0..3 { eprintln!("hfrkeys summary {}: {} of {} keys matched the previous tick ({:.2} %), duplicates {}", ["world", "object", "hud"][i], k.matched[i], k.keys[i], 100.0 * k.matched[i] as f64 / k.keys[i].max(1) as f64, k.dup[i]); }
        eprintln!("hfrkeys summary ticks {} with unmatched keys {}", k.ticks, k.partial);
        eprintln!("hfrkeys summary world passes per tick (count: ticks) {:?}; objects reappearing with another type {}", k.view_hist, k.retyped);
    });
}

/// The entry hook's diagnostics: only runs with a REGRANWICH_DIAG_ variable come here.
#[cold] #[inline(never)]
fn step_diag(mem: &mut Mem, f: u32, args: &[u32]) {
    // REGRANWICH_DIAG_STEPMS=<ms>: steps at least this far apart (step-clocked runs are faster than smooth motion's shortest step, 8.3 ms, and would never blend)
    if f == 0x4011c0 {
        if let Some(ms) = render::env_once!("REGRANWICH_DIAG_STEPMS").ok().and_then(|v| v.parse::<f64>().ok()) {
            thread_local! { static LAST: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) }; }
            if let Some(l) = LAST.get() { std::thread::sleep(std::time::Duration::from_secs_f64(ms / 1000.0).saturating_sub(l.elapsed())); }
            LAST.set(Some(std::time::Instant::now()));
        }
    }
    // REGRANWICH_DIAG_WATCHDOG=<seconds> (diagnostic): each entry saves the top of the call stack; a watchdog thread prints
    // it and ends the run (exit 3) when the step counter has not moved for that long (a tight loop without calls)
    {
        static WD: std::sync::OnceLock<Option<std::sync::Arc<std::sync::Mutex<(Vec<u32>, u32)>>>> = std::sync::OnceLock::new();
        let wd = WD.get_or_init(|| {
            let secs: u64 = std::env::var("REGRANWICH_DIAG_WATCHDOG").ok().and_then(|v| v.parse().ok())?;
            let m = std::sync::Arc::new(std::sync::Mutex::new((Vec::new(), 0u32)));
            let m2 = m.clone();
            std::thread::spawn(move || {
                let mut last = (u32::MAX, std::time::Instant::now());
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    let st = render::calllog::step_now().unwrap_or(0);
                    if st != last.0 { last = (st, std::time::Instant::now()); continue; }
                    if last.1.elapsed().as_secs() >= secs {
                        let (stack, f) = m2.lock().unwrap().clone();
                        eprintln!("WATCHDOG step {st}: no step for {secs} s; last entered {f:x}; stack (outer > inner) {}", stack.iter().map(|x| format!("{x:x}")).collect::<Vec<_>>().join(" > "));
                        std::process::exit(3);
                    }
                }
            });
            Some(m)
        });
        if let Some(m) = wd { let st: Vec<u32> = a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().clone()); if let Ok(mut g) = m.try_lock() { *g = (st, f); } }
    }
    // REGRANWICH_DIAG_HANGTRAP=<entries> (diagnostic): a step with more function entries than that prints the call stack and
    // the most frequent functions of its last 200,000 entries, then ends the run (exit 3)
    {
        thread_local! { static HT: std::cell::RefCell<(u64, Option<u64>, std::collections::HashMap<u32, u64>)> = std::cell::RefCell::new((0, None, std::collections::HashMap::new())); }
        HT.with(|h| {
            let mut h = h.borrow_mut();
            if h.1.is_none() { h.1 = Some(std::env::var("REGRANWICH_DIAG_HANGTRAP").ok().and_then(|v| v.parse().ok()).unwrap_or(0)); }
            let lim = h.1.unwrap();
            if lim == 0 { return; }
            if f == 0x4011c0 { h.0 = 0; h.2.clear(); return; }
            h.0 += 1;
            if h.0 + 200_000 > lim { *h.2.entry(f).or_insert(0) += 1; }
            if h.0 > lim {
                let stack = a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().iter().map(|x| format!("{x:x}")).collect::<Vec<_>>().join(" > "));
                let mut hot: Vec<_> = h.2.iter().map(|(a, b)| (*b, *a)).collect(); hot.sort_unstable_by(|a, b| b.cmp(a));
                eprintln!("HANGTRAP step {:?}: {} entries in one step; stack {stack}; hottest {:x?}", render::calllog::step_now(), h.0, &hot[..hot.len().min(12)]);
                std::process::exit(3);
            }
        });
    }
    // REGRANWICH_DIAG_LEVELCAP=1 (diagnostic, wider actor activation cap proof): per level (cap 0x4d5978 from the header), the master object
    // count (list 0x4d4fd0, next at +0) and the largest active list (0x460630's list *(0x4d2370 + player x 4), 0-terminated);
    // a line whenever the cap changes and every 500 steps; "CAP HIT" when an active list reaches the cap
    if render::env_set!("REGRANWICH_DIAG_LEVELCAP") {
        thread_local! { static CANARY: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((0, 0)) }; }
        thread_local! { static LC: std::cell::Cell<(i32, u32, u32, u32)> = const { std::cell::Cell::new((-1, 0, 0, 0)) }; } // cap, objects, max active, hits
        let cap = mem.i16(0x4d5978) as i32;
        if f == 0x45ee90 {
            let mut n = 0u32; let mut o = args.first().copied().unwrap_or(0);
            while o != 0 && n < 100_000 { n += 1; o = mem.u32(o); }
            thread_local! { static LG: std::cell::Cell<u32> = const { std::cell::Cell::new(u32::MAX) }; }
            let lg = render::renderthread::LEVEL_GEN.load(std::sync::atomic::Ordering::Relaxed);
            let newlvl = LG.with(|g| { let c = g.get() != lg; g.set(lg); c });
            LC.with(|l| { let v = l.get(); if v.0 != cap || newlvl {
                // wider actor activation arena: the loader's 0x480000 block, level data at +0x180000 (0x4d26a0), so the block ends at
                // 0x4d26a0 + 0x300000; the arena's last known area: the active lists at 0x4d2734 (2 x cap x 4 bytes)
                let end = mem.u32(0x4d26a0).wrapping_add(0x300000);
                let used = mem.u32(0x4d2734).wrapping_add(2 * cap.max(0) as u32 * 4);
                let head = end as i64 - used as i64;
                eprintln!("levelcap: cap {cap} objects {n} (new level); nodes {} at {:#x}; arena end {:#x} of block end {:#x}: headroom {head} bytes = {} nodes", mem.i16(0x4d2488), mem.u32(0x4d2484), used, end, head / 0x78);
                // REGRANWICH_DIAG_CANARY=1 (diagnostic only, writes game memory): the block's tail beyond the arena (+64 KB margin)
                // filled with 0xa5; checked every 500 steps (does anything use it at run time?)
                // REGRANWICH_DIAG_CANARY=1 (diagnostic, read-only): the block's tail beyond the arena is watched for its highest
                // non-zero byte (the game uses it at run time, zero-initialised); checked every 500 steps
                if render::env_set!("REGRANWICH_DIAG_CANARY") && head > 0 {
                    CANARY.with(|c| c.set((used, end)));
                    let b = mem.read_bytes(used, (end - used) as usize).unwrap_or_default();
                    let hw = b.iter().rposition(|x| *x != 0).map(|i| i as u32 + 1).unwrap_or(0);
                    let lw = b.iter().position(|x| *x != 0).unwrap_or(usize::MAX);
                    eprintln!("canary: tail {:#x}..{:#x} ({} bytes); non-zero from +{lw} up to +{hw} at load", used, end, end - used);
                }
                l.set((cap, n, 0, 0)); } else { l.set((cap, v.1.max(n), v.2, v.3)); } });
        }
        if f == 0x460630 {
            let p = mem.u8(0x4d5928) as u32;
            let base = mem.u32(0x4d2370 + p * 4);
            let mut n = 0u32; while base != 0 && n < 100_000 && mem.u32(base + 4 * n) != 0 { n += 1; }
            LC.with(|l| { let v = l.get(); let hit = cap > 0 && n as i32 >= cap; if hit && v.3 < 5 { eprintln!("levelcap: CAP HIT active {n} cap {cap}"); } l.set((v.0, v.1, v.2.max(n), v.3 + hit as u32)); });
        }
        if f == 0x4011c0 && render::calllog::step_now().is_some_and(|s| s % 500 == 0) {
            let (lo, hi) = CANARY.with(|c| c.get());
            if hi > lo {
                let b = mem.read_bytes(lo, (hi - lo) as usize).unwrap_or_default();
                let hw = b.iter().rposition(|x| *x != 0).map(|i| i as u32 + 1).unwrap_or(0);
                eprintln!("canary step {:?}: tail non-zero up to +{hw} of {} bytes ({} nodes of room above it)", render::calllog::step_now(), hi - lo, (hi - lo - hw) / 0x78);
            }
        }
        if f == 0x4011c0 && render::calllog::step_now().is_some_and(|s| s % 500 == 0) { LC.with(|l| { let v = l.get(); eprintln!("levelcap step {:?}: cap {} objects {} max active {} hits {}", render::calllog::step_now(), v.0, v.1, v.2, v.3); }); }
    }
    // REGRANWICH_DIAG_CONE2=1 (diagnostic, screen-edge fix cone): radius-aware: the object from 0x403e10's second
    // argument (object + 0xfc, called per object in 0x45eee0's loop), then at 0x401fa0 its camera-space x / z with r (+0x4a):
    // gap = d_cone > r and d_16 < r (centre in view d_16 < 0, or sphere-only), control = d_cone > r and d_43 < r; by type and
    // fate (bits 0x50 = updated but hidden); also 3b: distance-tested objects whose +0x76 exceeds the far band 0x4d5954
    if render::env_set!("REGRANWICH_DIAG_CONE2") {
        thread_local! { static COBJ: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
        thread_local! { static C2: std::cell::RefCell<std::collections::BTreeMap<String, u64>> = std::cell::RefCell::new(std::collections::BTreeMap::new()); }
        let from_builder = a2m_gen_runtime::calls::CALLS.with(|c| { let c = c.borrow(); c.len() >= 2 && c[c.len() - 2] == 0x45eee0 });
        if f == 0x403e10 && from_builder { COBJ.with(|o| o.set(args.get(1).copied().unwrap_or(0).wrapping_sub(0xfc))); }
        if f == 0x401fa0 && from_builder {
            let o = COBJ.with(|o| o.get());
            let (x, z) = (mem.i16(0x63c028) as f64, mem.i16(0x63c040) as f64);
            if o != 0 && z + 0.0 >= 400.0 {
                let r = mem.u16(o + 0x4a) as f64;
                let ty = mem.u8(o + 0x31);
                let fl = mem.u16(o + 0x6e) as u32;
                let fate = if fl & 0x50 != 0 { "kept" } else { "dropped" };
                // the cone's normal as in force (the refpatched constants: 0xd7a / 0x8a0 + the actor-cone words)
                let (cn, sn) = ((0xd7a + mem.i32(0x483ff8)) as f64 / 4096.0, (0x8a0 + mem.i32(0x483ffc)) as f64 / 4096.0);
                let (dc, d16, d43) = (cn * x.abs() - sn * z, 0.6838 * x.abs() - 0.7297 * z, 0.7809 * x.abs() - 0.6247 * z);
                // REGRANWICH_DIAG_CONE2_ROWS=<file>: one row per tested object (x z r type flags cos sin) for the desk checks
                thread_local! { static ROWS: std::cell::RefCell<Option<std::io::BufWriter<std::fs::File>>> = std::cell::RefCell::new(std::env::var("REGRANWICH_DIAG_CONE2_ROWS").ok().and_then(|p| std::fs::File::create(p).ok()).map(std::io::BufWriter::new)); }
                ROWS.with(|w| if let Some(w) = w.borrow_mut().as_mut() { use std::io::Write; let _ = writeln!(w, "{x} {z} {r} {ty} {fl} {cn:.6} {sn:.6}"); });
                let mut add = |k: String| C2.with(|c| *c.borrow_mut().entry(k).or_insert(0) += 1);
                add("tested".into());
                if dc > r && d16 < r { add(format!("gap {} type {ty} {fate}", if d16 < 0.0 { "centre" } else { "sphere" })); add(format!("gap {}", if d16 < 0.0 { "centre" } else { "sphere" })); }
                if dc > r && d43 < r { add(format!("control {} type {ty}", if d43 < 0.0 { "centre" } else { "sphere" })); add(format!("control {}", if d43 < 0.0 { "centre" } else { "sphere" })); }
                if fl & 4 != 0 && mem.u16(o + 0x76) > mem.u16(0x4d5954) { add("3b: +0x76 above the far band".into()); }
            }
        }
        if f == 0x4011c0 {
            let st = render::calllog::step_now().unwrap_or(0);
            if st % 500 == 0 && st > 0 { C2.with(|c| eprintln!("cone2 step {st}: {:?}", c.borrow())); }
        }
    }
    // REGRANWICH_DIAG_CONE=1 (diagnostic, screen-edge fix cone): every object the list builder 0x45eee0 transforms (0x401fa0 entry:
    // camera-space x / y / z in 0x63c028 / 0x63c034 / 0x63c040), banded by |x| / z: <= 0.64 (the game's cone at radius 0),
    // 0.64-0.8 (inside 4:3, outside the cone), 0.8-1.067 (inside 16:9 only), beyond; printed every 300 steps
    if f == 0x401fa0 && render::env_set!("REGRANWICH_DIAG_CONE") && a2m_gen_runtime::calls::CALLS.with(|c| { let c = c.borrow(); c.len() >= 2 && c[c.len() - 2] == 0x45eee0 }) {
        thread_local! { static CB: std::cell::Cell<[u64; 5]> = const { std::cell::Cell::new([0; 5]) }; }
        let (x, z) = (mem.i16(0x63c028) as f32, mem.i16(0x63c040) as f32);
        let b = if z < 400.0 { 4 } else { let r = x.abs() / z; if r <= 0.64 { 0 } else if r <= 0.8 { 1 } else if r <= 1.067 { 2 } else { 3 } };
        CB.with(|c| { let mut v = c.get(); v[b] += 1; c.set(v); });
        let st = render::calllog::step_now().unwrap_or(0);
        thread_local! { static LAST: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
        if st / 300 != LAST.with(|l| l.get()) { LAST.with(|l| l.set(st / 300)); CB.with(|c| { let v = c.get(); eprintln!("cone step {st}: |x|/z <=0.64 {} | 0.64-0.8 (4:3, outside cone) {} | 0.8-1.067 (16:9 only) {} | beyond {} | near {}", v[0], v[1], v[2], v[3], v[4]); }); }
    }
    // REGRANWICH_DIAG_FOCAL=<step> (diagnostic, screen-edge fix cone): the projection factor 0x639a74 and 0x4cf18c at that step
    if f == 0x4011c0 {
        if let Some(st) = render::env_once!("REGRANWICH_DIAG_FOCAL").ok().and_then(|v| v.parse::<u32>().ok()) {
            if render::calllog::step_now() == Some(st) { eprintln!("focal step {st}: 0x639a74 {} 0x4cf18c {} 0x639ab0 {} 0x639ab4 {} cone words {} {} menu {} 0x639a84 {:#x}", mem.f32(0x639a74), mem.i16(0x4cf18c), mem.f32(0x639ab0), mem.f32(0x639ab4), mem.i32(0x483ff8), mem.i32(0x483ffc), mem.i32(0x483ff0), mem.u32(0x639a84)); }
        }
    }
    // REGRANWICH_DIAG_WORLDOUT=1 (diagnostic, fog research, domes): world-vertex transforms 0x4095e0 outside any room pass 0x465710,
    // counted by their call path (printed at exit via the census summary line)
    if f == 0x4095e0 && render::env_set!("REGRANWICH_DIAG_WORLDOUT") {
        thread_local! { static WO: std::cell::RefCell<std::collections::BTreeMap<String, u64>> = std::cell::RefCell::new(std::collections::BTreeMap::new()); }
        let path = a2m_gen_runtime::calls::CALLS.with(|c| { let c = c.borrow(); if c.contains(&0x465710) { None } else { Some(c.iter().rev().take(6).map(|x| format!("{x:x}")).collect::<Vec<_>>().join("<")) } });
        if let Some(p) = path {
            WO.with(|w| { let mut w = w.borrow_mut(); let n = { let e = w.entry(p.clone()).or_insert(0); *e += 1; *e }; if n == 1 || n == 100000 { eprintln!("worldout {n}: {p}"); } });
        }
    }
    if (f == 0x409950 || f == 0x406840 || f == 0x465710) && behind_step().is_some() {
        if f == 0x409950 {
            let m: Vec<String> = (0..12).map(|i| format!("{}", mem.f32(0x63bbe0 + 4 * i))).collect();
            eprintln!("block {:x} at {} {} {} size {} {} {} lim {} {} {} {} m {}", args[0], mem.i16(args[0]), mem.i16(args[0] + 2), mem.i16(args[0] + 4), mem.u16(args[1]), mem.u16(args[1] + 2), mem.u16(args[1] + 4),
                mem.f32(0x639ad8), mem.f32(0x639adc), mem.f32(0x639ae0), mem.f32(0x639ae4), m.join(" "));
        } else if f == 0x465710 { eprintln!("pass {:x} at step {}", args[0], behind_step().unwrap()); } else {
            let l = mem.u32(args[0] + 0x44); let n = if l == 0 { 0 } else { mem.i32(l) };
            eprintln!("room {:x} doorways {n}", args[0]);
            for k in 0..n.clamp(0, 64) as u32 { let b = l + 7 + 0x24 * k; let c: Vec<String> = (0..15).map(|i| mem.i16(b + 1 + 2 * i).to_string()).collect(); eprintln!("doorway {} to {} corners {}", k, mem.u8(b) as i8, c.join(" ")); }
        }
    }
    // REGRANWICH_DIAG_BEHIND=<step>,<step>.. (diagnostic, widescreen floor gaps 2026-12-23): at that step every world polygon given to the accept tests
    // 0x41eee0 (quads) / 0x41f080 (triangles) with a corner behind the camera: true view position (from 0x408990's own inputs) and what the original stored, per corner
    if f == 0x408990 || f == 0x41eee0 || f == 0x41f080 {
        thread_local! { static BH: std::cell::RefCell<std::collections::HashMap<u32, [f64; 3]>> = Default::default(); }
        BH.with(|m| {
            let Some(_) = behind_step() else { return };
            if f == 0x408990 {
                let p: Vec<f64> = (0..3).map(|i| mem.i16(args[1] + 2 * i) as f64).collect();
                let r = |k: u32| (0..3).map(|i| p[i as usize] * mem.f32(args[0] + 4 * (3 * k + i)) as f64).sum::<f64>() + mem.f32(args[0] + 36 + 4 * k) as f64;
                m.borrow_mut().insert(args[2], [r(0), r(1), r(2)]);
            } else {
                let quad = f == 0x41eee0;
                let v: Vec<u32> = (0..if quad { 4 } else { 3 }).map(|i| mem.u32(args[0] + 4 * i)).collect();
                let m = m.borrow();
                let c: Vec<String> = v.iter().map(|a| { let w = m.get(a).copied().unwrap_or([f64::NAN; 3]);
                    format!("{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:x}", w[0], w[1], w[2], mem.f32(*a), mem.f32(a + 4), mem.f32(a + 8), mem.u32(a + 12)) }).collect();
                eprintln!("behind {:x} flags {:02x} tex {:x} | {}", args[0], mem.u8(args[0] + if quad { 0x67 } else { 0x4f }), mem.u16(args[0] + if quad { 0x64 } else { 0x4c }), c.join(" | "));
            }
        });
    }
    if f == 0x406730 && render::env_set!("REGRANWICH_DIAG_ROOMWALK") { for i in 0..50 { let (r, l) = (mem.u32(args[0] + 4 * i), mem.u32(args[1] + 4 * i)); let e = mem.u32(0x4d5040 + 4 * i); if r != 0 || e != 0 { eprintln!("walk slot {i}: raw {r:x} len {l:x} room {e:x} room+c {:x}", if e != 0 { mem.u32(e + 0xc) } else { 0 }); } } }
    if f == 0x404f40 && render::env_set!("REGRANWICH_DIAG_ROOMWALK") { eprintln!("walk build raw {:x} -> list {:x} size {:x} views {}", args[0], args[2], args[3], args[4]); }
    // REGRANWICH_DIAG_ROOMWALK=1 (diagnostic, black levels 2026-12-23): every 100th step, the room draw list's walk (0x4052b0 node,
    // 0x405470 leaf): node, six bound words, child pointers, and the camera's translation words
    if (f == 0x4052b0 || f == 0x405470 || f == 0x406840) && render::env_set!("REGRANWICH_DIAG_ROOMWALK") {
        let n = args.first().copied().unwrap_or(0); let st = render::calllog::step_now().unwrap_or(0);
        if st % 100 == 0 && n != 0 {
            let w: Vec<i16> = (0..6).map(|i| mem.i16(n + 4 + 2 * i)).collect(); let c: Vec<String> = (0..9).map(|i| format!("{:x}", mem.u32(n + 4 * i))).collect();
            eprintln!("walk step {st} {f:x} node {n:x} bounds {w:?} words {} cam {} {} {} list {:x} view {}", c.join(" "), mem.i32(0x639a60), mem.i32(0x639a64), mem.i32(0x639a68), if f == 0x406840 { mem.u32(n + 0x38) } else { 0 }, mem.u8(0x4d5928));
        }
    }
    // REGRANWICH_DIAG_ROOMS=1 (diagnostic, sky research): per tick, the world pass's root rooms with their flag word
    // +0xc (0x2000000 = background / sky room?) and the level far / cap words
    if f == 0x465710 && render::env_set!("REGRANWICH_DIAG_ROOMS") {
        let a0 = args.first().copied().unwrap_or(0);
        let st = render::calllog::step_now().unwrap_or(0);
        if st % 100 == 0 {
            // 0x465710 tests the owning object (*arg1, set by 0x465130) +0xc & 0x2000000
            let a1 = args.get(1).copied().unwrap_or(0);
            let obj = if a1 != 0 { mem.u32(a1) } else { 0 };
            let fl = if obj != 0 { mem.u32(obj + 0xc) } else { 0 };
            eprintln!("rooms step {st}: room {a0:x} object {obj:x} type {} flags {fl:#x} sky {} far {} cap {}", if obj != 0 { mem.u8(obj + 0x31) } else { 0 }, (fl & 0x2000000 != 0) as u8, mem.i32(0x4d5954), mem.i32(0x4d5980));
        }
    }
    // REGRANWICH_DIAG_INSERTS=<from>-<to> (diagnostic, sprite census prerequisite): per step in that range, every entry
    // of the sprite / 2D inserts 0x41c660 / 0x41cb30 / 0x41cff0 / 0x41d7d0 with its caller, first argument and HUD pass
    if matches!(f, 0x41c660 | 0x41cb30 | 0x41cff0 | 0x41d7d0) {
        if let Some((lo, hi)) = render::env_once!("REGRANWICH_DIAG_INSERTS").ok().and_then(|v| { let (a, b) = v.split_once('-')?; Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)) }) {
            let st = render::calllog::step_now().unwrap_or(0);
            if (lo..=hi).contains(&st) {
                let (caller, hud) = a2m_gen_runtime::calls::CALLS.with(|c| { let c = c.borrow(); (c.len().checked_sub(2).map(|i| c[i]).unwrap_or(0), c.contains(&0x464480)) });
                eprintln!("inserts step {st}: {f:x} from {caller:x} a0 {:x} a1 {:x} hud {}", args.first().copied().unwrap_or(0), args.get(1).copied().unwrap_or(0), hud as u8);
            }
        }
    }
}
/// REGRANWICH_DIAG_TOUR=<steps in each>[,<steps in RETRY>[,<first level>]] (test, never a gate; memory over long play): the game is asked for one level after the other, as it asks itself
/// (the number into the save block *0x639b30, 1 into 0x4d593a), from GRANNY (4) to TRBOSS02 (66), and after each for RETRY (5), where a death without lives
/// leads; then the program ends.
#[cold] #[inline(never)]
fn tour(mem: &mut Mem) {
    static T: std::sync::Mutex<(u32, u32, u32)> = std::sync::Mutex::new((0, 4, 0));   // steps here, next level, loads
    let stay: u32 = std::env::var("REGRANWICH_DIAG_TOUR").ok().and_then(|v| v.split(',').next()?.parse().ok()).expect("REGRANWICH_DIAG_TOUR=<steps>");
    let mut t = T.lock().unwrap(); t.0 += 1;
    let b = mem.u32(0x639b30);
    if t.2 == 0 { if let Some(l) = std::env::var("REGRANWICH_DIAG_TOUR").ok().and_then(|v| v.split(',').nth(2)?.parse().ok()) { t.1 = l; if t.0 > 30 { t.0 = t.0.max(stay); } } }
    let stay = if t.2 > 0 && t.2 % 2 == 0 && (render::env_set!("REGRANWICH_DIAG_KEYS") || render::env_set!("REGRANWICH_DIAG_PADS")) { std::env::var("REGRANWICH_DIAG_TOUR").ok().and_then(|v| v.split(',').nth(1)?.parse().ok()).unwrap_or(stay.min(60)) } else { stay };   // RETRY: nothing to play there
    if t.0 < stay || b == 0 || mem.u16(0x4d593a) != 0 { return; }
    let retry = t.2 % 2 == 1; 
    // on the disc: neither 5 (that is RETRY) nor the levels only the table names
    while matches!(t.1, 5 | 33 | 38 | 44..=54 | 58..=61) { t.1 += 1; }
    if t.1 > 66 && !retry { eprintln!("tour: {} loads done", t.2); if let Some(r) = RUN.with(|r| r.get()) { write_entries(&r.out); } render::renderthread::end_process(0); }
    let n = if retry { 5 } else { t.1 += 1; t.1 - 1 };
    t.0 = 0; t.2 += 1; mem.set_u32(b, n); mem.set_u16(0x4d593a, 1); render::native::TOUR.store(t.2 << 8 | n, std::sync::atomic::Ordering::Relaxed);
}
/// settings of time measurements and test tours: what they measure is the game as it is played
const NOT_COUNTED: [&str; 11] = ["REGRANWICH_DIAG_SHOWN", "REGRANWICH_DIAG_NOREST", "REGRANWICH_DIAG_UNEVEN", "REGRANWICH_DIAG_WORK", "REGRANWICH_DIAG_TOUR", "REGRANWICH_DIAG_KEYS", "REGRANWICH_DIAG_SLOW", "REGRANWICH_DIAG_STEPLOG", "REGRANWICH_DIAG_PRESENTLOG", "REGRANWICH_DIAG_STEP_MS", "REGRANWICH_DIAG_STEPMS"];
/// Real play without any setting for tests: the counting and logging hooks below are left out (they are called at every function of the game).
fn plain_play() -> bool {
    static PLAIN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PLAIN.get_or_init(|| (render::native::REAL_PLAY.load(std::sync::atomic::Ordering::Relaxed) || render::renderthread::as_played()) && !std::env::vars_os().any(|(k, _)| {
        let k = k.to_string_lossy(); ["REGRANWICH_DIAG_", "REGRANWICH_DRAWINSERTS", "REGRANWICH_TEXTCOUNTS", "REGRANWICH_PAL"].iter().any(|p| k.starts_with(p)) && !NOT_COUNTED.contains(&&*k) }))   // the time measurements are made on what is played
}
/// The counting and logging hooks of the test runs.
#[inline(never)]
fn census_hooks(mem: &mut Mem, f: u32, args: &[u32]) {
    hfr_keys(f, args);
    // REGRANWICH_DIAG_GLKEYS: the transform wrappers' output addresses (0x4095e0: pool slot = running counter 0x4d0420;
    // 0x409640: the point's own index +6 & 0x7fff), for the GL-vertex key census
    if f == 0x4095e0 || f == 0x409640 {
        let base = mem.u32(0x4d0418);
        let a0 = args.first().copied().unwrap_or(0);
        let slot = if f == 0x4095e0 { mem.u32(0x4d0420) } else { (mem.u16(a0 + 6) as u32) & 0x7fff };
        let hud = f == 0x409640 && a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().contains(&0x464480));
        render::glrender::glkeys_note(base.wrapping_add(slot * 16), if f == 0x4095e0 { 0 } else if hud { 2 } else { 1 });
    }
    // REGRANWICH_DIAG_ACTIVE=<file> (diagnostic, distance fades 2026-12-23): every object that enters or leaves the active list *0x4d2744 between two
    // steps: step, + or -, object, type +0x31, flags +0x6e, octagonal distance to the camera, radius +0x76, sleep timer +0x50 (> 0 = switched off
    // for distance), depth along the view and sideways distance (world units, y ignored). First line per run: the column names.
    if f == 0x4011c0 {
        static AL: std::sync::OnceLock<Option<std::sync::Mutex<(std::io::BufWriter<std::fs::File>, std::collections::BTreeSet<u32>)>>> = std::sync::OnceLock::new();
        if let (Some(m), Some(st)) = (AL.get_or_init(|| std::env::var("REGRANWICH_DIAG_ACTIVE").ok().map(|p| { use std::io::Write; let mut w = std::io::BufWriter::new(std::fs::File::create(p).expect("active log")); let _ = writeln!(w, "step io obj type flags dist radius sleep depth side"); std::sync::Mutex::new((w, Default::default())) })), render::calllog::step_now()) {
            use std::io::Write; let mut m = m.lock().unwrap();
            let mut now = std::collections::BTreeSet::new(); let mut p = mem.u32(0x4d2744);
            if p != 0 { for _ in 0..4096 { let o = mem.u32(p); if o == 0 { break; } now.insert(o); p += 4; } }
            let eye: Vec<f64> = (0..3).map(|i| mem.i32(0x4d5124 + 4 * i) as f64).collect(); let tgt: Vec<f64> = (0..3).map(|i| mem.i32(0x4d5130 + 4 * i) as f64).collect();
            let (dx, dz) = (tgt[0] - eye[0], tgt[2] - eye[2]); let n = dx.hypot(dz).max(1.0);
            let old = std::mem::take(&mut m.1);
            for (io, o) in now.difference(&old).map(|o| ('+', *o)).chain(old.difference(&now).map(|o| ('-', *o))).collect::<Vec<_>>() {
                let d: Vec<f64> = (0..3).map(|i| mem.i16(o + 0xfc + 2 * i) as f64 - eye[i as usize]).collect();
                let mut a: Vec<f64> = d.iter().map(|v| v.abs()).collect(); a.sort_by(|x, y| y.total_cmp(x));
                let _ = writeln!(m.0, "{st} {io} {o:x} {} {:x} {:.0} {} {} {:.0} {:.0}", mem.u8(o + 0x31), mem.u16(o + 0x6e), a[0] + (a[1] + a[2]) / 4.0, mem.u16(o + 0x76), mem.i32(o + 0x50), (d[0] * dx + d[2] * dz) / n, (d[0] * dz - d[2] * dx) / n);
            }
            m.1 = now; let _ = m.0.flush();
        }
    }
    // REGRANWICH_DIAG_STEPPOS=<file> (diagnostic; what a recording contains, 2026-12-23): per step the pause menu's state byte, the played
    // character's position (*0x4d2368 + 0xfc), the camera's eye and target (0x4d5124.., 0x4d5130..), the partner's position (*0x4d236c)
    if f == 0x4011c0 {
        static SP: std::sync::OnceLock<Option<std::sync::Mutex<std::io::BufWriter<std::fs::File>>>> = std::sync::OnceLock::new();
        if let (Some(w), Some(st)) = (SP.get_or_init(|| std::env::var("REGRANWICH_DIAG_STEPPOS").ok().map(|p| std::sync::Mutex::new(std::io::BufWriter::new(std::fs::File::create(p).expect("step log"))))), render::calllog::step_now()) {
            use std::io::Write; let o = mem.u32(0x4d2368);
            let mut v: Vec<i32> = vec![mem.u8(0x4d24a4) as i32]; for i in 0..3 { v.push(if o != 0 { mem.i16(o + 0xfc + 2 * i) as i32 } else { 0 }); } for i in 0..6 { v.push(mem.i32(0x4d5124 + 4 * i)); } let q = mem.u32(0x4d236c); for i in 0..3 { v.push(if q != 0 { mem.i16(q + 0xfc + 2 * i) as i32 } else { 0 }); }
            // camera lead: the camera's own eye (+0x2c), flags (+0xe0), turning speed (+0xe4), the next step's turn (+0xd0, +0xd8), player 1's held buttons
            for a in [0x4d514c, 0x4d5150, 0x4d5154, 0x4d5200, 0x4d5204, 0x4d51f0, 0x4d51f8u32] { v.push(mem.i32(a)); } let g = mem.u32(0x639b30); v.push(if g != 0 { mem.u16(g + 8) as i32 } else { 0 });
            v.push(mem.i32(0x4cf26c)); for i in [0x7c, 0x7d, 0x7f, 0x8b, 0x1fe, 0x1ff] { v.push(mem.u8(0x4d24a0 + i) as i32); }   // the random state, script variables of the ring game
            let mut w = w.lock().unwrap(); let _ = writeln!(w, "{st} {}", v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(" ")); let _ = w.flush();
        }
    }
    // REGRANWICH_DIAG_CAMLOG=1 (diagnostic only; smooth frames phase 0, 2026-12-08): every 10th step the view struct *0x639a00's
    // first 128 words (hex), to find the camera words
    if f == 0x4011c0 && render::env_set!("REGRANWICH_DIAG_CAMLOG") {
        if let Some(st) = render::calllog::step_now().filter(|s| s % 10 == 0) {
            let p = mem.u32(0x639a00);
            if p != 0 { eprintln!("camlog {st} {}", (0..128).map(|k| format!("{:x}", mem.u32(p + 4 * k))).collect::<Vec<_>>().join(" ")); }
        }
    }
    // REGRANWICH_DIAG_ARGS=<fn hex>:<step> (diagnostic only, never a gate; parity hunts): every entry of that function in
    // that step prints its arguments
    static DIAG_ARGS: std::sync::OnceLock<Option<(u32, u32)>> = std::sync::OnceLock::new();
    if let Some((df, ds)) = *DIAG_ARGS.get_or_init(|| std::env::var("REGRANWICH_DIAG_ARGS").ok().and_then(|v| { let (a, b) = v.split_once(':')?; Some((u32::from_str_radix(a.trim_start_matches("0x"), 16).ok()?, b.parse().ok()?)) })) {
        if f == df && render::calllog::step_now() == Some(ds) { eprintln!("diagargs {f:#x} step {ds}: {:x?}", args); }
    }
    // REGRANWICH_DIAG_SNAP=<fn hex>:<step>[+<step>...][:<max entries, default 4>][/<fn>:...] (diagnostic only, never a gate; parity hunts): at every
    // entry of that function in that step, a memory dump with fndiff.py's snapshot manifest (OUT/snap_<fn>_s<step>_<n>.dump, n counted over all steps), so the
    // original's code and the port's run on the same live input
    static DIAG_SNAP: std::sync::OnceLock<Vec<(u32, Vec<u32>, u32)>> = std::sync::OnceLock::new();
    static SNAP_N: std::sync::Mutex<std::collections::BTreeMap<u32, u32>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
    for (df, dss, max) in DIAG_SNAP.get_or_init(|| std::env::var("REGRANWICH_DIAG_SNAP").unwrap_or_default().split('/').filter(|v| !v.is_empty()).map(|v| {
        let w: Vec<&str> = v.split(':').collect();
        (u32::from_str_radix(w[0].trim_start_matches("0x"), 16).expect("DIAG_SNAP function"), w.get(1).expect("DIAG_SNAP step").split('+').map(|x| x.parse().expect("DIAG_SNAP step")).collect(), w.get(2).map_or(4, |x| x.parse().expect("DIAG_SNAP entries")))
    }).collect()) {
        if let Some(ds) = render::calllog::step_now().filter(|s| f == *df && dss.contains(s)) {
            let n = { let mut m = SNAP_N.lock().unwrap(); let c = m.entry(f).or_insert(0); *c += 1; *c };
            if n <= *max {
                let p = format!("{}/snap_{f:08x}_s{ds}_{n}.dump", std::env::var("REGRANWICH_OUT").unwrap_or_else(|_| ".".into()));
                mem.dump(&p);
                let a: Vec<String> = args.iter().map(|x| format!("{x:x}")).collect();
                std::fs::write(format!("{p}.manifest"), format!("snapshot 1\nfn {f:08x}\nentry {n}\nargs {}\nframe {ds}\nsp {:08x}\n", a.join(" "), a2m_gen_runtime::calls::scratch_sp())).expect("snapshot manifest");
            }
            eprintln!("diagsnap {f:#x} step {ds} entry {n}: {args:x?}");
        }
    }
    // REGRANWICH_DIAG_JUMP=1 (diagnostic only, never a gate; jump buffer step 1):
    // every action the hero (obj+0xc & 0x400) or Taz (& 0x800) gets through 0x44d990 (args: object, action), and per
    // tick both characters' action / mode record / status bits / vertical velocity and both pad slots' words
    static DIAG_JUMP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *DIAG_JUMP.get_or_init(|| std::env::var_os("REGRANWICH_DIAG_JUMP").is_some()) {
        let st = render::calllog::step_now().unwrap_or(0);
        if f == 0x44d990 {
            let o = args.first().copied().unwrap_or(0);
            let fl = if o != 0 { mem.u32(o + 0xc) } else { 0 };
            if fl & 0xc00 != 0 {
                let rec = mem.u32(o + 0x17c);
                eprintln!("jumpact {st} {} action={:#x} from_action={:#x} rec={rec:#x} f20={:#x} vy={}", if fl & 0x400 != 0 { "hero" } else { "taz" },
                    args.get(1).copied().unwrap_or(0), mem.u32(o + 0x178), mem.u32(o + 0x20), mem.i16(o + 0x72));
            }
        }
        if f == 0x4011c0 {
            let g = mem.u32(0x639b30);
            let pads = if g != 0 { (0..2).map(|k| { let b = g + 8 + 0x28 * k; format!("s{k}:{:04x}/{:04x}/{:04x}", mem.u16(b), mem.u16(b + 2), mem.u16(b + 6)) }).collect::<Vec<_>>().join(" ") } else { String::new() };
            for (who, p) in [("hero", 0x4d236cu32), ("taz", 0x4d2368u32)] {
                let o = mem.u32(p);
                if o != 0 { eprintln!("jumptick {st} {who} action={:#x} rec={:#x} f20={:#x} vy={} {pads}", mem.u32(o + 0x178), mem.u32(o + 0x17c), mem.u32(o + 0x20), mem.i16(o + 0x72)); }
            }
        }
    }
    // REGRANWICH_DIAG_JOY runs: every 25th step the player object's (*0x4d236c) first 128 words as i16, to see movement
    if f == 0x4011c0 && render::env_set!("REGRANWICH_DIAG_JOY") {
        if let Some(st) = render::calllog::step_now().filter(|s| s % 25 == 0) {
            let p = mem.u32(0x4d236c);
            if p != 0 { eprintln!("joypos {st} {} p={p:#x}", (0..128).map(|k| mem.i16(p + 2 * k).to_string()).collect::<Vec<_>>().join(" ")); }
        }
    }
    render::timcensus::on_entry(mem, f, args);
    // REGRANWICH_DRAWINSERTS=<step>:<fn hex,...>:<file> (diagnostic only, never a gate; with the GL draw probe): at that
    // step, every entry of the listed functions (a game's draw-list insertions) appends the generated call stack, so a
    // drawn primitive can be traced to the code that queued it (the GL calls themselves run from the list's flush)
    if let Some((st, fns, out)) = INSERTS.get_or_init(|| std::env::var("REGRANWICH_DRAWINSERTS").ok().and_then(|v| {
        let p: Vec<&str> = v.splitn(3, ':').collect();
        Some((p.first()?.parse().ok()?, p.get(1)?.split(',').filter_map(|x| u32::from_str_radix(x.trim_start_matches("0x"), 16).ok()).collect(),
              std::sync::Mutex::new(std::fs::File::create(p.get(2)?).ok()?)))
    })) {
        if fns.contains(&f) && render::calllog::step_now() == Some(*st) {
            use std::io::Write;
            let stack: Vec<String> = a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().iter().rev().take(10).map(|x| format!("{x:x}")).collect());
            let a: Vec<String> = args.iter().map(|x| format!("{x:x}")).collect();
            // the 2D sprite drawer's rectangle (its first argument: 16-bit fields in the game's 2D space)
            let rect = if f == 0x41c660 { args.first().map(|&p| (0..8).map(|k| mem.i16(p + 2 * k).to_string()).collect::<Vec<_>>().join(",")).unwrap_or_default() }
                // a HUD / menu piece record placed by 0x404d40: its first 30 words (to tell HUD counters from menu items)
                else if f == 0x404d40 {
                    // the HUD pass's current object (word 0 of the view struct *0x639a00 is its list cursor) and its type
                    let o = mem.u32(mem.u32(0x639a00));
                    format!("obj {o:#x} | rest x {} y {} z {} anchor {}", args.first().map(|&p| mem.i32(p + 20)).unwrap_or(0), args.first().map(|&p| mem.i32(p + 24)).unwrap_or(0), args.first().map(|&p| mem.i32(p + 28)).unwrap_or(0), mem.f32(0x639aa0))
                }
                else { String::new() };
            let _ = writeln!(out.lock().unwrap(), "{f:x} {} args {} rect {rect}", stack.join(","), a.join(","));
        }
    }
    // REGRANWICH_TEXTCOUNTS=<file> (diagnostic only, never a gate; screen-edge fix census, 2026-12-08): every entry of the
    // text drawer 0x4662f0 appends the step, its glyph count (first argument, after 0x466d50's x cull) and the caller
    // stack; a menu-text-wide run against a plain one shows which text gains glyphs, and for how long
    if f == 0x4662f0 {
        static TC: std::sync::OnceLock<Option<std::sync::Mutex<std::fs::File>>> = std::sync::OnceLock::new();
        if let Some(fh) = TC.get_or_init(|| std::env::var("REGRANWICH_TEXTCOUNTS").ok().and_then(|p| std::fs::File::create(p).ok()).map(std::sync::Mutex::new)) {
            use std::io::Write;
            let stack: Vec<String> = a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().iter().rev().take(6).map(|x| format!("{x:x}")).collect());
            let _ = writeln!(fh.lock().unwrap(), "{:?} {} {}", render::calllog::step_now(), args.first().copied().unwrap_or(0) as i16, stack.join(","));
        }
    }
    // REGRANWICH_DIAG_RANGES=<p1>,<p2>,<p3> (diagnostic only, never a gate; draw distance, 2026-12-08): at every entry of
    // the world pass 0x465710 the level's range words 0x4d2718 / 0x4d5954 / 0x4d237a are set to p percent of the level's
    // value (remembered when the word differs from the last value written), to see which range culls what
    if f == 0x465710 {
        if let Some(pc) = render::env_once!("REGRANWICH_DIAG_RANGES").ok().map(|v| v.split(',').filter_map(|x| x.trim().parse::<u32>().ok()).collect::<Vec<_>>()) {
            static LAST: std::sync::Mutex<[(u16, u16); 4]> = std::sync::Mutex::new([(0, 0); 4]);
            let mut last = LAST.lock().unwrap();
            // a fourth value scales the far clip cap 0x4d5980 (clamped to 0x7fff, the far clip's own limit in 0x409840)
            for (i, a) in [0x4d2718u32, 0x4d5954, 0x4d237a, 0x4d5980].into_iter().enumerate() {
                let Some(&p) = pc.get(i) else { continue };
                let cur = mem.u16(a);
                if cur != last[i].1 { last[i].0 = cur; }
                let v = (last[i].0 as u32 * p / 100).min(if i == 3 { 0x7fff } else { 0xfa00 }) as u16;
                mem.set_u16(a, v); last[i].1 = v;
            }
        }
    }
    // REGRANWICH_DIAG_TRACK=<pool index> (diagnostic only, never a gate run; 2026-12-07, 0x44d1f0's object): every 100th
    // object dispatch 0x460630 appends to track.txt the object's type byte and whether it is on the active list
    // *0x4d2744 (the list 0x460630 runs). Position fields are not identified yet: none are printed.
    if f == 0x460630 {
        if let Some(idx) = render::env_once!("REGRANWICH_DIAG_TRACK").ok().and_then(|v| v.parse::<u32>().ok()) {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 100 == 0 {
                let obj = mem.u32(0x4d2704) + idx * 0x1b0;
                let mut on = false; let mut p = mem.u32(0x4d2744);
                for _ in 0..4096 { let v = mem.i32(p); if v == 0 { break; } if v as u32 == obj { on = true; break; } p += 4; }
                if let Some(run) = RUN.with(|r| r.get()) {
                    use std::io::Write;
                    if let Ok(mut fh) = std::fs::OpenOptions::new().create(true).append(true).open(run.out.join("track.txt")) {
                        let _ = writeln!(fh, "{:?} type {} active {}", render::calllog::step_now(), mem.u8(obj + 0x31), on);
                    }
                }
            }
        }
    }
    // REGRANWICH_DIAG_OBJTYPES=1 (diagnostic only, never a gate run; 2026-12-07): after every level load (entry of the
    // loader 0x4347c0 re-arms) the first object dispatch 0x460630 appends one line to objtypes.txt: the step, the pool
    // size and the histogram type:count of the type byte (+0x31) over the pool (base 0x4d2704, count 0x4d270e, 0x1b0 each)
    if render::env_set!("REGRANWICH_DIAG_OBJTYPES") {
        static ARMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
        if f == 0x4347c0 { ARMED.store(true, std::sync::atomic::Ordering::Relaxed); }
        if f == 0x460630 && ARMED.swap(false, std::sync::atomic::Ordering::Relaxed) {
            let (base, n) = (mem.u32(0x4d2704), mem.u16(0x4d270e) as i16 as i32);
            let mut h = std::collections::BTreeMap::new();
            for i in 0..n.max(0) as u32 { *h.entry(mem.u8(base + i * 0x1b0 + 0x31)).or_insert(0u32) += 1; }
            if let Some(run) = RUN.with(|r| r.get()) {
                use std::io::Write;
                let mut line = format!("step {:?} objects {n} {}\n", render::calllog::step_now(), h.iter().map(|(t, c)| format!("{t}:{c}")).collect::<Vec<_>>().join(" "));
                // REGRANWICH_DIAG_OBJTYPE_DUMP=<type>: the first 0x60 bytes of each object of that type and of the player
                // (*0x4d236c) as f32 words, to locate them
                if let Some(want) = std::env::var("REGRANWICH_DIAG_OBJTYPE_DUMP").ok().and_then(|v| v.parse::<u8>().ok()) {
                    let words = |a: u32| (0..0x30).map(|k| format!("{:08x}", mem.u32(a + 4 * k))).collect::<Vec<_>>().join(" ");
                    for i in 0..n.max(0) as u32 { let a = base + i * 0x1b0; if mem.u8(a + 0x31) == want { line += &format!("  obj {i} @{a:#x}: {}\n", words(a)); } }
                    let pl = mem.u32(0x4d236c); if pl != 0 { line += &format!("  player @{pl:#x}: {}\n", words(pl)); }
                }
                if let Ok(mut fh) = std::fs::OpenOptions::new().create(true).append(true).open(run.out.join("objtypes.txt")) { let _ = fh.write_all(line.as_bytes()); }
            }
        }
    }
    // REGRANWICH_PALDUMP=1 (oracle the palette pass on real inputs): every palette 0x407d30 gets,
    // at its entry, appended to palettes.bin as u32 count + count x RGBx bytes (struct +0x0c count, +0x14 pointer)
    // REGRANWICH_PALPERTURB=1 (does 0x407d30's output reach the uploads?): hue shift 180 degrees
    // (0x639c10) at each entry of the pass. A diagnostic only: the run is not a gate run.
    if f == 0x407d30 && render::env_set!("REGRANWICH_PALPERTURB") {
        mem.write_bytes(0x639c10, &180.0f64.to_le_bytes());
    }
    if f == 0x407d30 && render::env_set!("REGRANWICH_PALDUMP") {
        if let (Some(run), Some(&s)) = (RUN.with(|r| r.get()), args.first()) {
            let rd = |a: u32| mem.read_bytes(a, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0);
            let (n, p) = (rd(s + 0x0c), rd(s + 0x14));
            if let Some(bytes) = mem.read_bytes(p, (n as usize).min(1024) * 4) {
                use std::io::Write;
                if let Ok(mut fh) = std::fs::OpenOptions::new().create(true).append(true).open(run.out.join("palettes.bin")) {
                    let _ = fh.write_all(&n.min(1024).to_le_bytes()); let _ = fh.write_all(&bytes);
                }
            }
        }
    }
}
thread_local! { static BOTH_SIDES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
fn step_hook(mem: &mut Mem, f: u32, args: &[u32]) {
    if render::levelcol::on() { render::levelcol::enter(mem, f, args); }   // before quiet(): only notes surfaces
    // our both-sides bit (below) only for the test it was set for: the next function called is past it (0x420880 / 0x4209f0 are the test's own helpers). Left there,
    // a sprite insert (0x41c660, 0x41c8d0: they do not write the flags) would find it in a record it uses again
    if BOTH_SIDES.get() != 0 && f != 0x420880 && f != 0x4209f0 { let a = BOTH_SIDES.take(); let x = mem.u8(a); mem.set_u8(a, x & 0x7f); }
    if render::farobj::quiet() { return; }   // the far objects' view test runs the camera set-up on a copy: not the game's own
    // controller glyphs in prompts (glyphs.rs): the key name, the drawer's marked records, the icon quads
    match f {
        0x461100 => { render::rumble::decode_entry(mem, args); render::menu::decode_entry(mem, args); }
        // the start of the level: the save block as the menu or the direct start hands it over (tools/game/start_save_cmp.py)
        0x401000 => if let Some(p) = std::env::var_os("REGRANWICH_DIAG_SAVE_BLOCK").filter(|p| !std::path::Path::new(p).exists()) {
            let (b, e) = (mem.u32(0x639b30), |a: u32, n: u32| (a..a + n).map(|a| mem.u8(a)).collect::<Vec<u8>>());
            let _ = std::fs::write(p, [e(0x48840c, 4), e(0x63931c, 12), e(b, 0x2b0)].concat());
        },
        render::widescreen::LEVEL_LOAD => { render::hfrblend::new_level(); render::widescreen::new_level(); for (id, v) in render::menu::take_level() { render::native::apply_setting(id, v == 1); } }
        render::voicetable::REQUEST => render::voicetable::request(mem, args),
        // jump buffer (jumpbuf.rs): after the pad update, before the characters' update; the scripts' chosen actions
        0x401960 => render::jumpbuf::after_pad_update(mem, render::calllog::step_now().unwrap_or(0)),
        0x44d990 => render::jumpbuf::action_entry(mem, args),
        0x466d50 => { let a = |k: usize| args.get(k).copied().unwrap_or(0); render::menu::text_entry(mem, a(1), a(3)); render::glyphs::text_entry(mem, a(1), a(3)); }
        0x4668f0 | 0x466810 => render::glyphs::layout_entry(mem, args),
        0x4662f0 => render::glyphs::drawer_entry(mem, args.get(2).copied().unwrap_or(0), args.get(3).copied().unwrap_or(0) & 0xffff),
        0x41cff0 | 0x41cb30 | 0x41d3a0 | 0x41d5f0 | 0x41d9d0 | 0x41d7d0 => {
            // 2D screen inserts (text, menu art; 0x41d3a0 / 0x41d5f0 / 0x41d9d0 / 0x41d7d0: HUD pieces): each opens one
            // vertex block through 0x409700 (*0x4d0414 + *0x4d041c x 16, else *0x4d0418)
            let b0 = mem.u32(0x4d0414);
            let blk = if b0 == 0 { mem.u32(0x4d0418) } else { b0.wrapping_add(mem.u32(0x4d041c).wrapping_mul(16)) };
            render::hires::flat_block(blk);
            if f == 0x41cff0 && a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().contains(&0x4662f0)) { render::glyphs::quad_insert(mem, args.first().copied().unwrap_or(0), blk); }
        }
        _ => {}
    }
    if f == 0x4011c0 { render::playtimes::step_begins(render::calllog::step_now().unwrap_or(0)); } else if f == 0x4156c0 { render::playtimes::step_done(); }
    if f == 0x4011c0 { render::native::hotplug_record(mem); }   // REGRANWICH_DIAG_HOTPLUG: last tick's pad record
    // wider actor activation guard: the multiplier word per tick from the free animation nodes (widescreen::actor_dist_guard)
    if f == 0x45eee0 && render::widescreen::actor_dist_guard(mem) {
        thread_local! { static TRIPS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
        TRIPS.with(|t| { t.set(t.get() + 1); if t.get() <= 5 || t.get() % 1000 == 0 { eprintln!("actor dist guard: trip {} at step {:?} (free nodes below the reserve)", t.get(), render::calllog::step_now()); } });
    }
    // REGRANWICH_DIAG_NODEPOOL=1 (diagnostic, wider actor activation hang): at each 0x4609e0 entry (node allocator, pool *0x4d2484, count
    // i16 0x4d2488, 0x78 bytes per node, +4 bit 0 = free) the free count; the minimum every 250 steps, "EXHAUSTED" when 0
    if f == 0x4609e0 && render::env_set!("REGRANWICH_DIAG_NODEPOOL") {
        thread_local! { static NP: std::cell::Cell<(i32, u32, u32)> = const { std::cell::Cell::new((i32::MAX, 0, 0)) }; } // min free, exhausted, last report step
        let (base, n) = (mem.u32(0x4d2484), mem.i16(0x4d2488) as i32);
        let free = (0..n.max(0) as u32).filter(|k| mem.u8(base + k * 0x78 + 4) & 1 != 0).count() as i32;
        let st = render::calllog::step_now().unwrap_or(0);
        NP.with(|p| {
            let (mut mn, mut ex, mut last) = p.get();
            mn = mn.min(free); if free == 0 { ex += 1; if ex <= 3 { eprintln!("nodepool step {st}: EXHAUSTED (pool {n})"); } }
            if st / 250 != last { eprintln!("nodepool step {st}: pool {n}, min free {mn}, exhausted calls {ex}"); last = st / 250; mn = i32::MAX; }
            p.set((mn, ex, last));
        });
    }
    // room vertices census: which room vertices move in the world
    if render::worldcensus::enabled() {
        thread_local! { static ROOM: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((0, 0)) }; }
        match f {
            0x4347c0 => render::worldcensus::level(),
            0x465710 => ROOM.with(|r| r.set((args.first().copied().unwrap_or(0), args.get(1).map_or(0, |&p| if p != 0 { mem.u32(p) } else { 0 })))),
            0x4095e0 => {
                let inside = a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().contains(&0x465710));
                let (pass, obj) = if inside { ROOM.with(|r| r.get()) } else { (0, 0) };
                render::worldcensus::vertex(mem, render::calllog::step_now().unwrap_or(0), pass, obj, args.first().copied().unwrap_or(0));
            }
            _ => {}
        }
    }
    // smooth frames value check: once a keyed wrapper (0x4095e0 / 0x409640) has returned, the value it wrote at its output
    // address is recorded; a GL vertex later reading another value there is never blended (the slot was rewritten)
    if render::hfrblend::enabled() {
        // (address, writer): read once the writer has returned (the call stack already holds the function being entered:
        // look at its callers only)
        thread_local! { static PENDW: std::cell::RefCell<Vec<(u32, u32)>> = const { std::cell::RefCell::new(Vec::new()) }; }
        PENDW.with(|p| {
            let mut p = p.borrow_mut();
            if p.is_empty() { return; }
            p.retain(|&(w, writer)| {
                if a2m_gen_runtime::calls::CALLS.with(|c| { let c = c.borrow(); c[..c.len().saturating_sub(1)].contains(&writer) }) { return true; }
                render::hfrblend::written(w, [mem.f32(w), mem.f32(w + 4), mem.f32(w + 8)]);
                false
            });
        });
        if f == 0x4095e0 && render::nearcut::on() {   // the wrapper's own depth row (0x408990 with the matrix 0x63bbe0)
            let c: [f32; 3] = std::array::from_fn(|i| mem.i16(args[0] + 2 * i as u32) as f32); let m = |i: u32| mem.f32(0x63bbe0 + 4 * i);
            let z = c[0] * m(6) + c[1] * m(7) + c[2] * m(8) + m(11);
            if z >= 0.0 { render::hfrblend::depth(mem.u32(0x4d0418).wrapping_add(mem.u32(0x4d0420) * 16), z); }
        }
        // a polygon's facing test (quads 0x41eee0, flags +0x67; triangles 0x41f080, +0x4f): one that truly faces the camera passes, by the game's own
        // both-sides flag 0x80, which nothing else reads
        if (f == 0x41eee0 || f == 0x41f080) && render::nearcut::on() && render::nearcut::keep_true() {
            let n = if f == 0x41eee0 { 4 } else { 3 };
            // most have no corner behind the camera: nothing to judge (`faces` would say so too)
            if (0..n as u32).any(|i| mem.f32(mem.u32(args[0] + 4 * i) + 8) >= 0.0) {
            let fl = args[0] + if n == 4 { 0x67 } else { 0x4f };
            let c: [(u32, [f32; 3]); 4] = std::array::from_fn(|i| if i < n { let a = mem.u32(args[0] + 4 * i as u32); (a, [mem.f32(a), mem.f32(a + 4), mem.f32(a + 8)]) } else { (0, [0.0; 3]) });
            if render::hfrblend::faces(&c[..n], mem.f32(0x639a74), mem.u8(fl) & 1 != 0) == Some(true) { let x = mem.u8(fl); if x & 0x80 == 0 { mem.set_u8(fl, x | 0x80); BOTH_SIDES.set(fl); } } }
        }
        if f == 0x4095e0 { PENDW.with(|p| p.borrow_mut().push((mem.u32(0x4d0418).wrapping_add(mem.u32(0x4d0420) * 16), f))); }
        if f == 0x409640 { if let Some(&a0) = args.first() { PENDW.with(|p| p.borrow_mut().push((mem.u32(0x4d0418).wrapping_add(((mem.u16(a0 + 6) as u32) & 0x7fff) * 16), f))); } }
        // the sprite insert 0x41c660 (particles / effects in the world pass): its record's four corners go to the block
        // 0x409700 opens (*0x4d0414 + *0x4d041c x 16, else *0x4d0418), written by 0x41c660 itself
        // the cinema bars (screen fade): 0x464c30 draws both through 0x41d7d0
        if f == 0x41c660 || f == 0x4204f0 || (f == 0x41d7d0 && a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().contains(&0x464c30))) {
            let b0 = mem.u32(0x4d0414);
            let blk = if b0 == 0 { mem.u32(0x4d0418) } else { b0.wrapping_add(mem.u32(0x4d041c).wrapping_mul(16)) };
            PENDW.with(|p| { let mut p = p.borrow_mut(); for k in 0..4 { p.push((blk + 16 * k, f)); } });
        }
    }
    static DIAG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *DIAG.get_or_init(|| std::env::vars_os().any(|(k, _)| { let k = k.to_string_lossy(); k.starts_with("REGRANWICH_DIAG_") && !NOT_COUNTED.contains(&&*k) })) { step_diag(mem, f, args); }
    if !plain_play() { camsig(mem, f, args); }
    if f == 0x465af0 { if let Some(&o) = args.first() { render::farobj::drew(o); } }
    if f == 0x469aa0 { if let Some(&o) = args.first() { if o != 0 { HFR_MEM_TYPE.with(|t| t.set(mem.u8(o + 0x31))); } } }
    // REGRANWICH_DIAG_HFRCENSUS: the keys of the transform wrappers' output addresses (smooth frames phase 2 census)
    // the same hooks feed the census (diagnostic) and the smooth frames blend capture (Modern live, REGRANWICH_HFR_BLEND)
    let blend = render::hfrblend::enabled();
    if f == 0x406600 && render::native::REAL_PLAY.load(std::sync::atomic::Ordering::Relaxed) { render::native::choose_renderer(mem); }
    if f == 0x4014c0 && render::env_set!("REGRANWICH_DIAG_TOUR") { tour(mem); }
    if f == 0x465130 { render::fullset::put(mem); }
    if f == 0x451370 { render::fullset::take(mem); render::farobj::arm(mem); }   // the frame draw 0x4013b0 calls it right after the objects
    if !blend && !render::hfrcensus::enabled() && render::farobj::on() {   // far objects without smooth frames
        if f == 0x465130 { let a = render::farobj::active(mem); render::farobj::select(mem, &a); }
        if f == 0x4347c0 { render::farobj::level_loaded(); }
    }
    if render::hfrcensus::enabled() || blend {
        thread_local! { static CK: std::cell::Cell<(u32, u32, u32, u32)> = const { std::cell::Cell::new((0, 0, 0, 0)) }; }   // pass, object, type, part
        thread_local! { static WORLDKIND: std::cell::Cell<u8> = const { std::cell::Cell::new(0) }; }   // the drawn room's type
        thread_local! { static PSEQ: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }   // the part call's number within its object
        // the skeleton node last composed for the current object (0x405820 from 0x469aa0): a limb's stable identity
        thread_local! { static NODE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
        // the root of that node's chain (parent at +0x48, as 0x405820 walks it): the character, for the jump test and the
        // whole-object snaps (joints never split)
        thread_local! { static ROOT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
        thread_local! { static OBJROOT: std::cell::RefCell<render::fasthash::HashMap<u32, u32>> = std::cell::RefCell::new(Default::default()); }
        thread_local! { static BARS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }   // cinema bars drawn this tick
        // sprite inserts seen inside the HUD pass (must stay unkeyed; counted)
        thread_local! { static SPRITE_HUD: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
        thread_local! { static PEND: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((0, 0)) }; }   // (node, object) whose 0x405820 has not returned yet
        // the occurrence ordinal of an object point id within the tick (tie-breaker for the within-frame duplicates)
        thread_local! { static FOOT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
        thread_local! { static ORD: std::cell::RefCell<render::fasthash::HashMap<[u32; 6], u32>> = std::cell::RefCell::new(Default::default()); }
        let a0 = args.first().copied().unwrap_or(0);
        let base = |mem: &Mem| mem.u32(0x4d0418);
        // exit read: the node's world translation once its 0x405820 has returned = this tick's value
        let (n, nobj) = PEND.with(|p| p.get());
        if n != 0 && !a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().contains(&0x405820)) {
            let pos = [mem.i32(n + 0x38), mem.i32(n + 0x3c), mem.i32(n + 0x40)];
            render::hfrcensus::object_pos(n, pos);
            render::hfrblend::node(n, nobj, pos);
            PEND.with(|p| p.set((0, 0)));
        }
        if f == 0x4011c0 { ORD.with(|o| o.borrow_mut().clear()); }
        match f {
            // distance fades: the draw walks the active list *0x4d2744: who came or went for distance since the last draw (per player)?
            0x465130 if render::fadein::on() || render::farobj::on() => {
                thread_local! { static ACT: std::cell::RefCell<std::collections::HashMap<u8, std::collections::BTreeSet<u32>>> = std::cell::RefCell::new(Default::default()); }
                let now = render::farobj::active(mem);
                let (far, far_old) = if render::farobj::on() { render::farobj::select(mem, &now) } else { Default::default() };
                let pl = mem.u8(0x4d5928);
                let old = ACT.with(|a| a.borrow_mut().insert(pl, now.clone())).unwrap_or_default();
                for &o in old.difference(&now) { if far.contains(&o) { render::hfrblend::known(o); } else if mem.i32(o + 0x50) > 0 { render::hfrblend::switched(o, false); } }
                let rec = 0x4d5124 + pl as u32 * 0x2c0;
                for &o in now.difference(&old) {
                    if far_old.contains(&o) { render::hfrblend::known(o); continue; }
                    // on: tested for distance (+0x6e bit 2) and still in the outer 15 % of its radius +0x76 (0x404000's octagonal distance)
                    let mut a: [i32; 3] = std::array::from_fn(|i| (mem.i16(o + 0xfc + 2 * i as u32) as i32 - mem.i32(rec + 4 * i as u32)).abs()); a.sort_unstable();
                    if mem.u16(o + 0x6e) & 2 != 0 && (a[2] + (a[0] + a[1]) / 4) as f64 > 0.85 * mem.u16(o + 0x76) as f64 { render::hfrblend::switched(o, true); }
                }
            }
            0x465710 => {
                CK.with(|c| { let mut v = c.get(); v.0 = a0; c.set(v) });
                let o = args.get(1).map_or(0, |&p| if p != 0 { mem.u32(p) } else { 0 }); WORLDKIND.with(|k| k.set(if o != 0 { mem.u8(o + 0x31) } else { 0 }));
            }
            0x469aa0 => { PSEQ.with(|p| p.set(0)); NODE.with(|n| n.set(0)); ROOT.with(|r| r.set(0)); CK.with(|c| { let mut v = c.get(); v.1 = a0; v.2 = if a0 != 0 { mem.u8(a0 + 0x31) as u32 } else { 0 }; c.set(v) }) }
            0x406d90 => { PSEQ.with(|p| p.set(p.get() + 1)); CK.with(|c| { let mut v = c.get(); v.3 = a0; c.set(v) }) }
            0x405820 => {
                // the node's world transform (words 9..16: 3x3 i16 rotation, then i32 translation at +0x38): read at the next
                // hook event after this call returned (keyed by node: one object composes several nodes per tick)
                if a2m_gen_runtime::calls::CALLS.with(|c| { let c = c.borrow(); c.len() >= 2 && c[c.len() - 2] == 0x469aa0 }) {
                    let (_, obj, ..) = CK.with(|c| c.get());
                    let _ = obj;
                    let mut root = a0;
                    for _ in 0..32 { let p = mem.u32(root + 0x48); if p == 0 { break; } root = p; }
                    PEND.with(|p| p.set((a0, root)));
                    NODE.with(|n| n.set(a0));
                    ROOT.with(|r| r.set(root));
                    // the object behind this record (0x469aa0's first argument; its first word): its key root, for the
                    // shadows the queue drawer 0x464480 casts for it (draw distance fade-in)
                    let ob = if obj != 0 { mem.u32(obj) } else { 0 };
                    if ob != 0 { render::hfrblend::root(ob, root); }
                    if ob != 0 { OBJROOT.with(|m| { m.borrow_mut().insert(ob, root); }); }
                    // REGRANWICH_DIAG_ROOTOBJ=1 (diagnostic, read-only): each new blend group root once, with its object and type
                    if render::env_set!("REGRANWICH_DIAG_ROOTOBJ") {
                        thread_local! { static SEEN: std::cell::RefCell<std::collections::HashSet<u32>> = std::cell::RefCell::new(Default::default()); }
                        if SEEN.with(|s| s.borrow_mut().insert(root)) {
                            let t = if obj != 0 { mem.u8(obj + 0x31) } else { 0 };
                            eprintln!("rootobj: root {root:x} object {obj:x} type {t} flags {:#x} pos ({}, {}, {}) step {:?}", if obj != 0 { mem.u32(obj + 0xc) } else { 0 }, mem.i32(root + 0x38), mem.i32(root + 0x3c), mem.i32(root + 0x40), render::calllog::step_now());
                        }
                    }
                }
            }
            0x4347c0 => { render::hfrblend::level_loaded(); render::farobj::level_loaded(); }
            0x464c30 => { render::hfrblend::fade(mem.u8(0x4d2740), mem.i16(0x4d4fc4)); BARS.with(|b| b.set(0)); }
            // a cinema bar: its corners are the same ones from tick to tick (first call the upper bar, second the lower)
            0x41d7d0 if a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().contains(&0x464c30)) => {
                let b0 = mem.u32(0x4d0414);
                let blk = if b0 == 0 { base(mem) } else { b0.wrapping_add(mem.u32(0x4d041c).wrapping_mul(16)) };
                let n = BARS.with(|b| b.replace(b.get() + 1));
                for k in 0..4 { render::hfrblend::note(blk + 16 * k, Some(render::blendcore::VKey { class: 4, pass: 0x464c30, id: render::hfrblend::hash(&[0x464c30, n, k]), obj: 0, node: 0 })); }
            }
            0x404c30 => {
                // the world pass's camera record (0x465710 calls 0x404c30 once per pass; 0x469aa0 calls it per object)
                if a2m_gen_runtime::calls::CALLS.with(|c| { let c = c.borrow(); c.len() >= 2 && c[c.len() - 2] == 0x465710 }) {
                    let mut cam = [0i32; 12];
                    for (k, v) in cam.iter_mut().enumerate().take(9) { *v = mem.i16(a0 + 2 * k as u32) as i32; }
                    for k in 0..3 { cam[9 + k] = mem.i32(a0 + 20 + 4 * k as u32); }
                    render::hfrcensus::camera(cam);
                    render::hfrblend::camera(cam);
                    render::hfrblend::focal(f32::from_bits(mem.u32(0x639a74)));
                }
            }
            0x4095e0 => {
                let (pass, ..) = CK.with(|c| c.get());
                let addr = base(mem).wrapping_add(mem.u32(0x4d0420) * 16);
                render::hfrcensus::note(addr, Some((0, pass, &[a0])));
                render::hfrblend::note(addr, Some(render::blendcore::VKey { class: 0, pass, id: render::hfrblend::hash(&[a0]), obj: 0, node: 0 }));
                // room vertices: the room's view matrix (type 9 = the sky dome, set to the camera's position every tick)
                if pass != 0 { render::hfrblend::room(pass, WORLDKIND.with(|k| k.get()) == 9, std::array::from_fn(|k| mem.f32(0x63bbe0 + 4 * k as u32))); }
            }
            0x409640 => {
                let addr = base(mem).wrapping_add(((mem.u16(a0 + 6) as u32) & 0x7fff) * 16);
                let hud = a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().contains(&0x464480));
                let (pass, obj, ty, part) = CK.with(|c| c.get());
                // the part's identity: its skeleton node (stable per limb) unless REGRANWICH_DIAG_KEYPSEQ keeps the
                // census's part-call number (which shifts when a part is skipped: limbs sharing one mesh then swap keys)
                let pseq = if render::env_set!("REGRANWICH_DIAG_KEYPSEQ") { PSEQ.with(|p| p.get()) } else { NODE.with(|n| n.get()) };
                let ord = if blend || render::env_set!("REGRANWICH_DIAG_HFRORD") {
                    ORD.with(|o| { let mut o = o.borrow_mut(); let e = o.entry([pass, obj, ty, part, pseq, a0]).or_insert(0); *e += 1; *e })
                } else { 0 };
                let mut id = [obj, ty, part, pseq, a0, ord];
                // REGRANWICH_DIAG_KEYDROP=<field>[,...] (diagnostic, tear attribution): drop key fields to see which one breaks
                // matching between ticks (obj, ty, part, node, ord)
                if let Ok(v) = render::env_once!("REGRANWICH_DIAG_KEYDROP") {
                    for f in v.split(',') { match f { "obj" => id[0] = 0, "ty" => id[1] = 0, "part" => id[2] = 0, "node" => id[3] = 0, "ord" => id[5] = 0, _ => {} } }
                }
                render::hfrcensus::note_info(ty, part);
                render::hfrcensus::note(addr, if hud { None } else { Some((1, pass, &id)) });
                // the object identity for the jump test and the whole-object snap: the scene node being drawn (0x469aa0's
                // first argument is the room view, the same for every object of the pass)
                let root = ROOT.with(|r| r.get());
                // shadows (the queue drawer 0x464480 draws each queued object's shadow model on a stack node): class 3, by their caster (*(*0x639a00), the queue's
                // current object) and the model's point; the last object drawn before, in CK, says nothing about them. They fade in with the caster's root
                let key = if hud {
                    let caster = mem.u32(mem.u32(0x639a00));
                    let n = ORD.with(|o| { let mut o = o.borrow_mut(); let e = o.entry([0x464480, caster, a0, 0, 0, 0]).or_insert(0); *e += 1; *e });
                    Some(render::blendcore::VKey { class: 3, pass: 0, id: render::hfrblend::hash(&[0x464480, caster, a0, n]), obj: OBJROOT.with(|m| m.borrow().get(&caster).copied()).unwrap_or(0), node: 0 })
                } else { Some(render::blendcore::VKey { class: 1, pass, id: render::hfrblend::hash(&id), obj: root, node: NODE.with(|n| n.get()) }) };
                if mem.u8(a0 + 7) & 0x80 != 0 { if let Some(k) = key.filter(|k| k.class == 1) { render::hfrblend::joint(k.id); } }
                if let Some(k) = key.filter(|k| k.class == 1) { render::hfrblend::limb(k, (mem.u8(a0 + 7) & 0x80 != 0).then(|| (addr, [mem.f32(addr), mem.f32(addr + 4), mem.f32(addr + 8)])), std::array::from_fn(|i| mem.f32(0x63bbe0 + 4 * i as u32))); }
                render::hfrblend::note(addr, key);
            }
            0x4094a0 => {
                let addr = base(mem).wrapping_add(((mem.u16(a0 + 6) as u32) & 0x7fff) * 16);
                render::hfrcensus::note(addr, None);
                render::hfrblend::note(addr, None);
            }
            // the sprite insert 0x41c660 (world-space particles / effects sprites verdict): key = (class 2,
            // record, corner, frame id +6 & 0x7fff, occurrence ordinal); the HUD pass stays unkeyed
            0x41c660 => {
                let b0 = mem.u32(0x4d0414);
                let blk = if b0 == 0 { base(mem) } else { b0.wrapping_add(mem.u32(0x4d041c).wrapping_mul(16)) };
                let hud = a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().contains(&0x464480));
                let frame = (mem.u16(a0 + 6) as u32) & 0x7fff;
                let (pass, ..) = CK.with(|c| c.get());
                let ord = ORD.with(|o| { let mut o = o.borrow_mut(); let e = o.entry([pass, 0x41c660, a0, frame, 0, 0]).or_insert(0); *e += 1; *e });
                // particles (they were paired wrongly): the particle drawers 0x452e80 / 0x453350 take the
                // record from the per-frame packet buffer (*0x639b2c, draw order), so the record address is a slot, not a
                // particle. Their context *0x639a00 holds the particle being drawn at +100 (its record at +0x58, the
                // insert's argument - 8) and the particle's age byte +7 (0 at birth, +1 per draw): key = (particle, birth
                // tick = step - age); a particle born this tick (age 0) stays unkeyed (drawn at B)
                let particle = if a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().iter().any(|&x| x == 0x452e80 || x == 0x453350)) {
                    let ctx = mem.u32(0x639a00);
                    if ctx != 0 && mem.u32(ctx + 0x58).wrapping_add(8) == a0 { let pt = mem.u32(ctx + 100); (pt != 0).then(|| (pt, mem.u8(pt + 7) as i8)) } else { None }
                } else { None };
                let step = render::calllog::step_now().unwrap_or(0);
                for k in 0..4 {
                    render::hfrcensus::note(blk + 16 * k, None);
                    let key = match particle {
                        _ if hud => None,
                        Some((_, age)) if age <= 0 => None,
                        Some((pt, age)) => Some(render::blendcore::VKey { class: 2, pass, id: render::hfrblend::hash(&[pt, step.wrapping_sub(age as u32), k, frame]), obj: pt, node: 0 }),
                        None => Some(render::blendcore::VKey { class: 2, pass, id: render::hfrblend::hash(&[a0, k, frame, ord]), obj: a0, node: 0 }),
                    };
                    render::hfrblend::note(blk + 16 * k, key);
                }
                if hud { SPRITE_HUD.with(|h| { h.set(h.get() + 1); if h.get() <= 5 { eprintln!("hfr blend: sprite insert 0x41c660 inside the HUD pass (left unkeyed), record {a0:x}"); } }); }
            }
            // marks on the ground (0x465540: footprints): each has a place in the list *0x4d2748 as long as it lasts; its corners go through 0x401de0 (record + 4 + 8 x corner)
            // before its polygon is made by 0x4204f0
            0x465540 => FOOT.with(|p| p.set(1)),
            0x451370 => FOOT.with(|p| p.set(0)),
            0x401de0 if FOOT.with(|p| p.get()) != 0 => FOOT.with(|p| p.set(a0)),
            0x4204f0 if FOOT.with(|p| p.get()) > 1 => {
                let b0 = mem.u32(0x4d0414); let blk = if b0 == 0 { base(mem) } else { b0.wrapping_add(mem.u32(0x4d041c).wrapping_mul(16)) };
                let mark = FOOT.with(|p| p.get()).wrapping_sub(28);
                for k in 0..4 { render::hfrblend::note(blk + 16 * k, Some(render::blendcore::VKey { class: 3, pass: 0, id: render::hfrblend::hash(&[0x465540, mark, k]), obj: 0, node: 0 })); }
            }
            // the 2D text / sprite inserts: 0x409700 (through *0x4d0440) opens a block at *0x4d0414 + *0x4d041c x 16 (or
            // keeps *0x4d0418 when *0x4d0414 is 0) and the insert writes 4 vertices there: those addresses never blend
            0x41cff0 | 0x41cb30 => {
                let b0 = mem.u32(0x4d0414);
                let blk = if b0 == 0 { base(mem) } else { b0.wrapping_add(mem.u32(0x4d041c).wrapping_mul(16)) };
                for k in 0..4 { render::hfrcensus::note(blk + 16 * k, None); render::hfrblend::note(blk + 16 * k, None); }
            }
            _ => {}
        }
    }
    // camera lead: 0x437800 reports no exit; its caller 0x439700 calls 0x439650 straight after it (read), and the scratch still holds then
    if (f == 0x437800 || f == 0x439650) && render::widescreen::lead_enabled() {
        thread_local! { static RAN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        if f == 0x437800 { RAN.with(|r| r.set(args.get(1) == Some(&0x4d5120))); } else if RAN.with(|r| r.replace(false)) { camera_lead(mem); }
    }
    // smooth frames camera-cut hint inputs (cuthint.rs): the window's camera events, then the view build
    if render::hfrblend::enabled() {
        let a0 = args.first().copied().unwrap_or(0);
        match f {
            0x437800 => { let cam = args.get(1).copied().unwrap_or(0); if cam != 0 { render::hfrblend::cam_follow(mem.u32(cam + 0xe0)); } }
            0x437180 | 0x4373c0 | 0x437260 | 0x405b50 | 0x45a060 | 0x4347c0 => render::hfrblend::cam_oneoff(f),
            0x464820 => {
                let p2 = args.get(1).copied().unwrap_or(0);
                let eased = p2 != 0 && mem.u32(p2) != 0 && mem.u8(mem.u32(p2) + 0x10) & 0x40 != 0;
                render::hfrblend::cam_object(a0, eased);
            }
            // the view of player 0's camera record (eye +0, target +0xc; mode word 0x4d515c)
            0x406280 if a0 == 0x4d5124 => {
                let rd = |o: u32| [mem.i32(a0 + o), mem.i32(a0 + o + 4), mem.i32(a0 + o + 8)];
                let (eye, tgt) = (rd(0), rd(0xc));
                render::hfrblend::view_build(render::calllog::step_now().unwrap_or(0), mem.u32(0x4d515c), eye, tgt);
                if !render::farobj::quiet() { render::widescreen::turn_begin(mem, render::calllog::step_now().unwrap_or(0), eye, tgt); }
            }
            _ => {}
        }
    }
    // REGRANWICH_DIAG_STEPLOG=<file> (diagnostic; smooth frames step-rate check): every game step's
    // wall-clock time (seconds since the first step)
    if f == 0x4156c0 && render::env_set!("REGRANWICH_DIAG_STEPLOG") { PACER_AT.with(|p| p.set(render::cputime::thread_ns())); }
    if f == 0x4011c0 {
        static SL: std::sync::OnceLock<Option<(std::sync::Mutex<std::io::BufWriter<std::fs::File>>, std::time::Instant)>> = std::sync::OnceLock::new();
        if let Some((w, t0)) = SL.get_or_init(|| std::env::var("REGRANWICH_DIAG_STEPLOG").ok().and_then(|p| std::fs::File::create(p).ok()).map(|f| (std::sync::Mutex::new(std::io::BufWriter::new(f)), std::time::Instant::now()))) {
            use std::io::Write;
            let mut w = w.lock().unwrap();
            // second column: this thread's processor time so far, in ns; third: the same when the last step reached its pacer 0x4156c0 (the
            // step's work ends there; the pacer reads the clock until the step's 1/30 s is over)
            let _ = writeln!(w, "{:.6} {} {}", t0.elapsed().as_secs_f64(), render::cputime::thread_ns(), PACER_AT.with(|p| p.get()));
            let _ = w.flush();
        }
    }
    if !plain_play() { census_hooks(mem, f, args); }
    if f == STEP_FN { render::widescreen::turn_end(mem); }
    render::widescreen::on_entry(mem, f);   // widescreen (live only; a no-op when off)
    render::widescreen::on_entry_args(mem, f, args);
    if f == 0x402040 { let caller = a2m_gen_runtime::calls::CALLS.with(|c| { let c = c.borrow(); c.len().checked_sub(2).map_or(0, |i| c[i]) }); render::widescreen::partner_edge(mem, f, args, caller); }
    render::pad2::on_entry(mem, f);
    render::ps1look::on_entry(mem, f, args);
    render::evenhud::on_entry(mem, f, args);
    if f != STEP_FN { return; }
    let Some(run) = RUN.with(|r| r.get()) else { return };
    let n = STEP.with(|s| { let v = s.get(); s.set(v + 1); v });
    render::calllog::set_step(n);
    render::stall::step(n);
    // REGRANWICH_DIAG_HANG=<step> (test): the game's thread goes round for ever in that step
    { static AT: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new(); if *AT.get_or_init(|| env("REGRANWICH_DIAG_HANG").and_then(|v| v.parse().ok())) == Some(n) { loop { std::hint::spin_loop(); } } }
    render::playrec::step(n, |piece| {
        let b = mem.u32(0x639b30); let mut w = render::playrec::Watched { level: if b != 0 { mem.u32(b) } else { 0 }, save: vec![], sum: None };
        if b != 0 { w.save = mem.read_bytes(b, render::playrec::SAVE_BYTES).unwrap_or_default(); }
        // one of the pieces of the game's own memory
        let all: u32 = run.img.writable.iter().map(|r| r.1).sum(); let size = all.div_ceil(render::playrec::CHECK); let (mut at, mut v) = (piece * size, vec![]); let to = (at + size).min(all); let mut base = 0;
        for &(a, len) in &run.img.writable { while at < to && at < base + len { let k = (to - at).min(base + len - at); v.extend(mem.read_bytes(a + at - base, k as usize).unwrap_or_default()); at += k; } base += len; }
        w.sum = Some(render::playrec::sum(&[&v]));
        w
    });
    // REGRANWICH_DIAG_TAKE=<step>:<file> (diagnostic): the save block and the random state at that step, as lines for the file below
    if let Some((s, p)) = std::env::var("REGRANWICH_DIAG_TAKE").ok().as_deref().and_then(|v| v.split_once(':')) { if s.parse() == Ok(n) {
        let hex = |b: Vec<u8>| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        std::fs::write(p, format!("{n} *639b30 {}\n{n} 4cf26c {}\n", hex(mem.read_bytes(mem.u32(0x639b30), 0x2b0).unwrap_or_default()), hex(mem.read_bytes(0x4cf26c, 4).unwrap_or_default()))).expect("state file");
    } }
    // REGRANWICH_PUT=<file>: what the capture gave the original at the start of a step (tbtrace put.rs, same file, same moment)
    static PUTS: std::sync::OnceLock<Vec<(u32, bool, u32, Vec<u8>)>> = std::sync::OnceLock::new();
    for (s, through, at, b) in PUTS.get_or_init(|| std::env::var("REGRANWICH_PUT").map(|p| std::fs::read_to_string(p).expect("put file")).unwrap_or_default().lines().filter(|l| !l.trim().is_empty()).map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect(); let a = w[1].trim_start_matches('*');
        (w[0].parse().expect("put step"), a != w[1], u32::from_str_radix(a, 16).expect("put address"), (0..w[2].len() / 2).map(|i| u8::from_str_radix(&w[2][2 * i..2 * i + 2], 16).expect("put bytes")).collect())
    }).collect()) { if *s == n {
        let at = if *through { mem.u32(*at) } else { *at };
        if at != 0 { mem.write_bytes(at, b); eprintln!("put {n} {at:#x} {} bytes", b.len()); }
    } }
    // the capture's any-key poke (tbtrace tbcap.rs): pad aux bit 0 sets the window-message flag 0x6396e8 at step start
    if let Some(p) = PAD_AUX.get() { if p.aux(Some(n)) & 1 != 0 { mem.write_bytes(ANYKEY, &1u32.to_le_bytes()); } }
    // not in real play: opening and writing a file every step can hold the game when the player's disk is slow (a hard disk: 200 ms, 2026-12-25)
    // the capture's step line: T <step> <clock peek> <main-thread clock reads> (tbtrace; thread and sound reads apart)
    if !render::env_set!("REGRANWICH_LIVE") || render::env_set!("REGRANWICH_LIVE_STEPCLOCK") {
        use std::io::Write;
        let peek = run.clock_peek.get().map(|f| f()).unwrap_or(0);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(run.out.join("steps.log")) {
            let _ = writeln!(f, "T {n} {peek} {} {}", render::native::CLOCK_READS.load(std::sync::atomic::Ordering::Relaxed), render::dsound::SOUND_READS.load(std::sync::atomic::Ordering::Relaxed));
        }
    }
    if run.quit == Some(n) {
        render::native::flush_logs();
        // unmapped accesses (reads answered 0, dropped writes) per 64 KB page: a silent-drop gate (2026-12-06, after the
        // 64 KB stack hid a 72 KB frame); expected empty
        let misses = a2m_gen_runtime::mem::MISSES.with(|m| m.borrow().clone().unwrap_or_default());
        let full = std::env::var("MISSFULL").is_ok(); let text: String = misses.iter().map(|(p, c)| format!("{:#010x} {c}\n", if full { *p } else { p << 16 })).collect();
        let _ = std::fs::write(run.out.join("misses.txt"), &text);
        println!("native_run: unmapped accesses: {} in {} pages", misses.values().sum::<usize>(), misses.len());
        let names: String = render::gl::NAMES.with(|m| m.borrow().iter().map(|(k, v)| format!("{k}\t{v}\n")).collect());
        let _ = std::fs::write(run.out.join("gl_names.txt"), names);
        let q = render::gl::QSTATS.with(|q| { let q = q.borrow(); format!("q values {} q==1 {} q<=0/nonfinite {} min {} max {} prims const-q {} varying-q {}\ninf-q prims {} on screen {}\nsamples {:?}\n", q.n, q.one, q.nonpos, q.min, q.max, q.prims_const, q.prims_varying, q.inf_prims, q.inf_prims_onscreen, q.inf_samples) });
        let _ = std::fs::write(run.out.join("q_stats.txt"), q);
        write_entries(&run.out);
        render::voicetable::summary(); render::worldcensus::summary(); hfr_keys_summary(); render::glrender::glkeys_summary(); render::hfrcensus::summary(); render::widescreen::hud_tear_summary();
        println!("native_run: quit at step {n}");
        if render::levelcol::on() { println!("{}", render::levelcol::report()); }
        if render::ps1look::on() { println!("ps1look: see-through faces without an image drawn: {}", render::ps1look::plain_total()); let (t, r) = render::ps1look::totals(); println!("ps1look: uploads with the PS1's colours: half {}, add {}, subtract {}, quarter {}; kept as the PC has them: {r}", t[0], t[1], t[2], t[3]); }
        render::renderthread::end_process(0);
    }
    if run.states.contains(&n) {
        std::fs::write(run.out.join(format!("state_s{n}.bin")), image::state_dump(mem, &run.img)).expect("state dump");
        let stale: Vec<u32> = a2m_gen_runtime::mem::STALE_COPIED.with(|s| { let mut v: Vec<u32> = s.borrow().iter().copied().collect(); v.sort(); v });
        if a2m_gen_runtime::mem::UNINIT.with(|u| u.borrow().is_some()) {
            let txt: String = stale.iter().map(|a| format!("{a:08x}\n")).collect();
            std::fs::write(run.out.join(format!("stale_s{n}.txt")), txt).expect("stale map");
        }
        // the hook runs between host calls: no heap borrow is live
        std::fs::write(run.out.join(format!("heap_s{n}.bin")), run.heap.borrow().dump(mem)).expect("heap dump");
    }
}

/// entries.tsv (address, count) when REGRANWICH_ENTRY_COUNTS=1 turned the counts on; called at every normal end
fn write_entries(out: &std::path::Path) {
    let Some(mut v) = a2m_gen_runtime::calls::ENTRIES.with(|e| e.borrow().as_ref().map(|m| m.iter().map(|(a, n)| (*a, *n)).collect::<Vec<(u32, u32)>>())) else { return };
    v.sort();
    let t: String = v.iter().map(|(a, n)| format!("{a:08x}\t{n}\n")).collect();
    std::fs::write(out.join("entries.tsv"), t).expect("entries.tsv");
}

/// The current step if REGRANWICH_DIAG_BEHIND lists it.
fn behind_step() -> Option<u32> {
    thread_local! { static W: Vec<u32> = std::env::var("REGRANWICH_DIAG_BEHIND").map(|v| v.split(',').map(|x| x.trim().parse().expect("REGRANWICH_DIAG_BEHIND=<step>,<step>..")).collect()).unwrap_or_default(); }
    W.with(|w| if w.is_empty() { None } else { render::calllog::step_now().filter(|s| w.contains(s)) })
}
fn main() {
    let install = PathBuf::from(env("REGRANWICH_INSTALL").expect("REGRANWICH_INSTALL"));
    let disc = env("REGRANWICH_DISC").map(PathBuf::from);
    let out = PathBuf::from(env("REGRANWICH_OUT").expect("REGRANWICH_OUT"));
    std::fs::create_dir_all(out.join("write")).expect("out dir");
    // REGRANWICH_REPLAY=<file>: a recorded play again (playrec.rs), in an empty output folder
    let replay = env("REGRANWICH_REPLAY").map(|f| {
        if env("REGRANWICH_LIVE").as_deref() != Some("1") || env("REGRANWICH_LIVE_STEPCLOCK").is_some() { panic!("REGRANWICH_REPLAY needs REGRANWICH_LIVE=1"); }
        render::playrec::load(&f, &out.join("write")).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(2) })
    });
    // what was asked of this run from outside, before the settings are read: a replay needs the same
    let asked: Vec<(String, String)> = std::env::vars().filter(|(k, _)| k.starts_with("REGRANWICH_") && !["INSTALL", "DISC", "OUT", "GAME_DATA", "REPLAY", "LIVE", "LIVE_QUIT_SECS", "LIVE_SHOTS", "RUN_HEADER"].contains(&&k[11..])).map(|(k, v)| (format!("env {k}"), v)).collect();
    let header = env("REGRANWICH_RUN_HEADER").unwrap_or_default();

    let mut mem = Mem::default();
    let (img, strings) = image::load(&mut mem, &image::place()).unwrap_or_else(|e| { eprintln!("{e}"); if env("REGRANWICH_LIVE").as_deref() == Some("1") { render::playtimes::arm(); render::trouble::tell(&e); } std::process::exit(1) });
    // the emulated stack: the runtime's stack pointer starts at SCRATCH + 0x10000 and grows down; one region of the exe's
    // SizeOfStackReserve (1 MB) ending there. A 64 KB region (before 2026-12-06) left the 72 KB frame of 0x424020 (render
    // draw lists) unmapped: its writes were dropped and its bucket counts read as 0, so no texture bucket was drawn.
    /// WinMain's nCmdShow as the capture's launch passed it (m1ref13: ShowWindow(hwnd, 0xa) = SW_SHOWDEFAULT)
    const SHOW_CMD: u32 = 10;
    const STACK_RESERVE: u32 = 0x10_0000;
    mem.add(sim::anim::SCRATCH + 0x10000 - STACK_RESERVE, vec![0; STACK_RESERVE as usize]);
    // COM object pages (DirectInput 0xc0000, DirectSound 0xd0000): every object token's first word is a vtable
    // pointer, as in the original (the game loads *obj before each method call; the generated code keeps those loads,
    // the call itself goes to com_call by token). Without the pages each load was an unmapped read (1957 in M1).
    for (page, vt) in [(0x000c_0000u32, 0x000c_f000u32), (0x000d_0000, 0x000d_f000)] {
        let mut v = vec![0u8; 0x1_0000];
        for o in (0..0xf000usize).step_by(0x10) { v[o..o + 4].copy_from_slice(&vt.to_le_bytes()); }
        mem.add(page, v);
    }
    let cmd = env("REGRANWICH_CMDLINE").unwrap_or_else(|| "/win /ogl /skip_intro".into());
    let mut c = cmd.as_bytes().to_vec(); c.push(0);
    mem.add(CMDLINE_AT, { let mut v = vec![0u8; 0x1000]; v[..c.len()].copy_from_slice(&c); v });

    let placement = match env("REGRANWICH_HEAP_TABLE") {
        Some(p) => Placement::Scripted { table: Table::parse(&std::fs::read_to_string(p).expect("heap table")).expect("heap table"),
                                         window_end: env("REGRANWICH_QUIT_STEP").and_then(|v| v.parse().ok()).unwrap_or(u32::MAX), overflow_base: 0x4000_0000 },
        None => Placement::Plain { base: 0x1000_0000 },
    };
    let heap = Rc::new(RefCell::new(Heap::new(&mut mem, placement, &header).unwrap_or_else(|e| panic!("gate failure: {e}"))));
    let io = LoadIo::new(Roots { install: install.clone(), disc, write_root: Some(out.join("write")) });
    // real play needs none of the recorded or measured inputs: without them the built-in ones (display sizes, OpenGL names, driver strings, key names)
    let real = env("REGRANWICH_LIVE").as_deref() == Some("1") && env("REGRANWICH_LIVE_STEPCLOCK").is_none();
    render::native::REAL_PLAY.store(real, std::sync::atomic::Ordering::Relaxed);
    if real { render::playtimes::arm(); render::stall::watch(); }
    std::panic::set_hook(Box::new(move |info| {
        render::native::flush_logs();
        if render::trouble::trying() { eprintln!("left out: {info}"); return; }
        eprintln!("native_run: stopped at step {:?}: {info}", render::calllog::step_now());
        render::playrec::finish();
        if std::thread::current().name() == Some("main") { render::trouble::tell(&render::trouble::trap_text(&info.to_string(), render::calllog::step_now())); }
    }));
    let live_modes = || include_str!("../../../tools/game/display_modes_live.txt").lines().filter(|l| !l.starts_with('#')).collect::<String>().replace(' ', "");
    // the port's own settings (settings.rs): real play reads its file next to the saves; the environment wins. Never in a gate, replay or reference run.
    // REGRANWICH_DIAG_MENU=<file> (diagnostic: the walk through the pages, and the check that the options leg notices the row): the same with that
    // file in any run
    let menu_file = env("REGRANWICH_DIAG_MENU").map(PathBuf::from).or_else(|| real.then(|| out.join("write/bin/settings.cfg")));
    let menu_set = menu_file.as_ref().map(|f| {
        let set = render::settings::Settings::read(std::fs::read_to_string(f).ok().as_deref(), |k| env(k));
        if env("REGRANWICH_LIVE").as_deref() == Some("1") { for (k, v) in set.env() { std::env::set_var(k, v); } }
        if !real { println!("native_run: DIAGNOSTIC settings row"); }
        eprintln!("settings: {} ({:?})", f.display(), set.env()); set
    });
    let modes = parse_modes(&env("REGRANWICH_DISPLAY_MODES").unwrap_or_else(|| if real { live_modes() } else { "640x480x32@60".into() })).expect("display modes");
    // where the list came from (the scripts set it): gate and dry runs must use the capture list
    let modes_src = env("REGRANWICH_DISPLAY_MODES_SOURCE").unwrap_or_else(|| "unset".into());
    let mut host = NativeHost::new(io, heap.clone(), CallLog::to_file(&out.join("calls.log")).expect("calls.log"), Win32::new(modes, b't', b"BUGS_TAZ"));
    // REGRANWICH_LANGUAGE (the launcher): the language the original's setup program wrote into the registry; 5 has no texts
    if let Some(v) = env("REGRANWICH_LANGUAGE") { match v.parse() { Ok(l @ (0..=4 | 6)) => host.registry.write_language(l), _ => panic!("REGRANWICH_LANGUAGE: 0 to 4 or 6, not {v}") } }
    // REGRANWICH_DIAG_LANGUAGE=<0..6> (diagnostic): the game in that language
    if let Some(l) = env("REGRANWICH_DIAG_LANGUAGE").and_then(|v| v.parse().ok()) { println!("native_run: DIAGNOSTIC language {l}"); host.registry.write_language(l); }
    host.strings = strings;
    // the recording GL host: the slot table and the reference capture's GL trace (glGetString results)
    let slots = env("REGRANWICH_GLSLOTS").map_or_else(|| render::gl::SLOTS.to_string(), |p| std::fs::read_to_string(p).expect("glslots.tsv"));
    let trace = env("REGRANWICH_GL_TRACE").map(|p| std::fs::read_to_string(p).expect("GL trace")).unwrap_or_else(|| if real { render::gl::PLAY_STRINGS.into() } else { String::new() });
    host.gl = render::gl::RecordingGl::new(&slots, &trace);
    // REGRANWICH_GL_PROTOS: the GL call trace in tbtrace's format -> <out>/gltrace.native (GL call-sequence compare)
    if let Some(p) = env("REGRANWICH_GL_PROTOS") { host.gl.trace_to(&out.join("gltrace.native"), &std::fs::read_to_string(p).expect("gl_protos.txt")); }
    // REGRANWICH_DUMPAT=<fn hex>:<entries to skip>:<path>: memory dump at that generated function's entry (fndiff input)
    if let Some(v) = env("REGRANWICH_DUMPAT") {
        let f: Vec<&str> = v.splitn(3, ':').collect();
        let fa = u32::from_str_radix(f[0].trim_start_matches("0x"), 16).expect("REGRANWICH_DUMPAT fn");
        a2m_gen_runtime::mem::DUMPAT.with(|d| *d.borrow_mut() = Some((fa, f[1].parse().expect("skip"), f[2].to_string())));
    }
    // REGRANWICH_STALE=1: track bytes copied out of uninitialised stack frames (the runtime's UNINIT / STALE_COPIED
    // provenance) and write stale_s<n>.txt at each state step: the compares skip exactly those bytes (2026-12-06)
    if env("REGRANWICH_STALE").is_some() { a2m_gen_runtime::mem::UNINIT.with(|u| *u.borrow_mut() = Some(Default::default())); }
    // count unmapped accesses (written to misses.txt at the quit step)
    a2m_gen_runtime::mem::MISSES.with(|m| *m.borrow_mut() = Some(Default::default()));
    // a played game needs none of the harness's hooks on every memory access (about a quarter of the game thread's time, profile 2026-12-25);
    // they stay on in every gate and dry run, with the uninitialised-byte tracking and with a memory watch
    // REGRANWICH_MEM_HOOKS=off: the same in a scripted run, for the check of the player build against the original (tools/game/player_gate.sh)
    let quiet = env("REGRANWICH_MEM_HOOKS").as_deref() == Some("off");
    if (quiet || env("REGRANWICH_LIVE").as_deref() == Some("1")) && env("REGRANWICH_STALE").is_none() && env("MEMWATCH").is_none() && env("TAINTDBG").is_none() {
        a2m_gen_runtime::mem::MEM_HOOKS.store(false, std::sync::atomic::Ordering::Relaxed);
        eprintln!("memory hooks off");
    }
    // dsound.log as the capture's sound hook writes it (object tokens in creation order, for the compare tools)
    host.dsound.log_path = (!real).then(|| out.join("dsound.log"));   // for the comparisons; real play would only make it longer
    // Wine's key names in the capture's display (measured: tools/game/keynames_probe.sh)
    if let Some(p) = env("REGRANWICH_KEYNAMES") { host.load_keynames(&std::fs::read_to_string(p).expect("keynames table")); }
    else if !real { panic!("a gate, dry or replay run needs the key names of its recording: REGRANWICH_KEYNAMES"); }
    // the pad file of the run (the capture's input): DirectInput states per step and the "any key" aux bit
    if let Some(p) = env("REGRANWICH_PAD") {
        let pad = render::dinput::pad::Pad::parse(&std::fs::read(&p).expect("pad file")).expect("pad file format");
        host.dinput = render::dinput::DInput::new(Some(pad));
        let _ = PAD_AUX.set(render::dinput::pad::Pad::parse(&std::fs::read(&p).unwrap()).unwrap());
    }
    let _ = render::native::ANCHOR_HOOK.set(anchor_hook);
    // gate runs: window messages from the reference capture's anchored message log (msgreplay.rs)
    let mut screen_note = String::new();
    if let Some(p) = env("REGRANWICH_MSGLOG") {
        let r = render::msgreplay::Replay::load(std::path::Path::new(&p)).expect("message log");
        println!("native_run: message replay from {p}: {} trace lines", r.len());
        host.replay = Some(r);
        host.dsound.strict = true;   // gate runs: a v1 refusal the capture law would not make is a loud finding
        // the screen size of the reference capture desktop (a capture-environment value,
        // taken only here, from the reference header; native_run.sh checks it against the words the game stored)
        let dir = std::path::Path::new(&p).parent().unwrap_or(std::path::Path::new("."));
        let hd = std::fs::read_to_string(dir.join("header.txt")).unwrap_or_default();
        if let Some(wh) = hd.split("(desktop ").nth(1).and_then(|t| t.split(',').next()) {
            let v: Vec<u32> = wh.split('x').filter_map(|x| x.trim().parse().ok()).collect();
            if let [w, h] = v[..] {
                host.win.screen = Some((w, h));
                screen_note = format!("screen {w}x{h} from {}\n", dir.file_name().and_then(|n| n.to_str()).unwrap_or("?"));
                print!("native_run: {screen_note}");
            }
        }
    }
    // live run (playable build, REGRANWICH_LIVE=1): wall-time clock, an SDL window with the GL
    // presenter on it, live input; never with a gate run's inputs (wall time and live input must not reach a gate)
    let live = env("REGRANWICH_LIVE").as_deref() == Some("1");
    // REGRANWICH_LIVE_STEPCLOCK=1 (diagnostic, smooth frames check (c)): the live window path on the gate's
    // step clock with the reference's scripted pad, messages and heap table, window input ignored; refused in gate runs
    let stepclock = live && env("REGRANWICH_LIVE_STEPCLOCK").as_deref() == Some("1");
    if !live && env("REGRANWICH_LIVE_STEPCLOCK").is_some() { panic!("REGRANWICH_LIVE_STEPCLOCK outside a live run: gate runs keep their own path"); }
    let mut render_note = String::new();
    // the text law by run mode: live = Windows (the original platform), every other run = Wine
    // (the references were recorded under Wine); stamped into the run header
    host.text_law = Some(if live { render::text::Law::Windows } else { render::text::Law::Wine });
    if !live && modes_src != "display_modes.txt" { panic!("a gate/dry run with display modes from {modes_src}: only the capture list (display_modes.txt)"); }
    if live {
        // the live screen size answered by GetSystemMetrics: the largest listed mode (the presenter scales; the game
        // only needs a desktop that holds every size it may choose)
        let big = host.win.modes.iter().map(|m| (m.w, m.h)).max_by_key(|&(w, h)| w as u64 * h as u64).unwrap_or((640, 480));
        host.win.screen = Some(big);
    }
    // the render resolution (a presenter setting, live only): RETRO_RENDER_HEIGHT = a pixel height or
    // `window` (default); a gate or dry run that sees it fails
    let render_target = env("RETRO_RENDER_HEIGHT");
    if !live && render_target.is_some() { panic!("RETRO_RENDER_HEIGHT outside a live run: gate and dry runs render at the game's size"); }
    if !live && env("REGRANWICH_LIVE_AUDIO").is_some() { panic!("REGRANWICH_LIVE_AUDIO outside a live run: gate and dry runs are silent"); }
    // widescreen Hor+ (render::widescreen: its own toggle, Original = off, Modern = on): live only
    // REGRANWICH_WIDESCREEN_DIAG=1 (diagnostic only, never a gate run; stamped into the header): widescreen in a
    // headless run, for frame dumps of the wide view (diagnose the level-intro overlay)
    let ws_diag = !live && env("REGRANWICH_WIDESCREEN_DIAG").as_deref() == Some("1");
    for k in ["REGRANWICH_WIDESCREEN", "REGRANWICH_PRESET"] {
        if !live && !ws_diag && env(k).is_some() { panic!("{k} outside a live run: gate and dry runs are the original 4:3 game"); }
    }
    let (wide, preset) = if live || ws_diag { render::widescreen::from_env(env("REGRANWICH_WIDESCREEN").as_deref(), env("REGRANWICH_PRESET").as_deref()).expect("widescreen setting") } else { (false, "original".into()) };
    render::widescreen::configure(wide); let shape = |screen| render::widescreen::configure_shape(render::widescreen::shape_for(env("REGRANWICH_WIDESCREEN").map(|v| v.to_ascii_lowercase()).as_deref(), screen)); shape(None);
    // HUD to the edges (its own toggle on top of widescreen; Modern on, Original off)
    let hud_edges = if live || ws_diag { render::widescreen::hud_from_env(env("REGRANWICH_HUD_EDGES").as_deref(), &preset).expect("HUD edges setting") } else { false };
    if !live && !ws_diag && env("REGRANWICH_HUD_EDGES").is_some() { panic!("REGRANWICH_HUD_EDGES outside a live run: gate and dry runs are the original game"); }
    render::widescreen::configure_hud(hud_edges);
    // menu text to the wide edges (its own toggle on top of widescreen; Modern on, Original off; screen-edge fix)
    let menu_text = if live || ws_diag { render::widescreen::menu_text_from_env(env("REGRANWICH_MENU_TEXT_WIDE").as_deref(), &preset).expect("menu text setting") } else { false };
    if !live && !ws_diag && env("REGRANWICH_MENU_TEXT_WIDE").is_some() { panic!("REGRANWICH_MENU_TEXT_WIDE outside a live run: gate and dry runs are the original game"); }
    render::widescreen::configure_menu_text(menu_text);
    // the actor activation cone to the wide view (its own toggle on top of widescreen; Modern on, Original off; screen-edge fix)
    let actor_cone = if live || ws_diag { render::widescreen::actor_cone_from_env(env("REGRANWICH_ACTOR_CONE_WIDE").as_deref(), &preset).expect("actor cone setting") } else { false };
    if !live && !ws_diag && env("REGRANWICH_ACTOR_CONE_WIDE").is_some() { panic!("REGRANWICH_ACTOR_CONE_WIDE outside a live run: gate and dry runs are the original game"); }
    render::widescreen::configure_actor_cone(actor_cone);
    // longer world draw distance (its own toggle, independent of widescreen; Modern on, Original off; draw distance)
    let draw_dist = if live || ws_diag { render::widescreen::draw_dist_from_env(env("REGRANWICH_DRAW_DIST").as_deref(), &preset).expect("draw distance setting") } else { false };
    if !live && (env("REGRANWICH_FPS").is_some() || env("REGRANWICH_VSYNC").is_some()) { panic!("REGRANWICH_FPS / REGRANWICH_VSYNC outside a live run"); }
    if !live && env("REGRANWICH_FULLSCREEN").is_some() { panic!("REGRANWICH_FULLSCREEN outside a live run"); }
    if !live && env("REGRANWICH_HFR").is_some() { panic!("REGRANWICH_HFR outside a live run: gate and dry runs are the original game"); }
    if !live && !ws_diag && env("REGRANWICH_DRAW_DIST").is_some() { panic!("REGRANWICH_DRAW_DIST outside a live run: gate and dry runs are the original game"); }
    render::widescreen::configure_draw_dist(draw_dist);
    // wider actor activation (its own toggle, independent of widescreen; Modern on, Original off)
    let actor_dist = if live || ws_diag { render::widescreen::actor_dist_from_env(env("REGRANWICH_ACTOR_DIST").as_deref(), &preset).expect("actor distance setting") } else { false };
    // jump buffer (jumpbuf.rs; REGRANWICH_JUMP_BUFFER = on | off | <ticks> overrides the preset: Modern 4 ticks, Original
    // off; step-clocked and headless runs take only the explicit setting, so gates stay as the original)
    render::jumpbuf::configure(render::jumpbuf::from_env(env("REGRANWICH_JUMP_BUFFER").as_deref(), if stepclock { "original" } else { &preset }));
    if live { eprintln!("live: jump buffer {} steps", render::jumpbuf::ticks()); }
    // world polygons reaching behind the camera cut where they lie (nearcut.rs; needs the blend capture; Modern on, Original off)
    if !live && env("REGRANWICH_NEAR_CUT").is_some() { panic!("REGRANWICH_NEAR_CUT outside a live run: gate and dry runs are the original game"); }
    render::nearcut::configure(live && render::nearcut::from_env(env("REGRANWICH_NEAR_CUT").as_deref(), &preset).expect("near cut setting"));
    // PS1 blend modes: the PS1's colours and blend modes on see-through textures (ps1look.rs; off in every preset)
    let ps1b = render::ps1look::from_env(env("REGRANWICH_PS1_BLEND").as_deref()).expect("PS1 blend setting");
    if ps1b && !live { panic!("REGRANWICH_PS1_BLEND=on outside a live run: gate and dry runs are the original game"); }
    render::ps1look::configure(ps1b);
    // see-through depth: see-through surfaces write no depth (ps1look.rs; the original's depth in every preset, off with the PS1 blend)
    let see = render::ps1look::see_depth_from_env(env("REGRANWICH_SEE_DEPTH").as_deref(), ps1b).expect("see-through depth setting");
    if !see && !live { panic!("REGRANWICH_SEE_DEPTH=off outside a live run: gate and dry runs are the original game"); }
    render::ps1look::configure_see_depth(see); if !see { eprintln!("see-through surfaces write no depth"); }
    // the level colours the PC's conversion left too dark (levelcol.rs; trial, off in every preset)
    let brightc = render::levelcol::from_env(env("REGRANWICH_BRIGHT_COLORS").as_deref()).expect("bright colours setting");
    if brightc && !live { panic!("REGRANWICH_BRIGHT_COLORS=on outside a live run: gate and dry runs are the original game"); }
    render::levelcol::configure(brightc);
    // wider drawing limits for the camera lead (widescreen.rs; Modern only)
    let lead = render::widescreen::lead_from_env(env("REGRANWICH_CAMERA_LEAD").as_deref()).expect("camera lead setting");
    if lead && (!live || preset != "modern") { panic!("REGRANWICH_CAMERA_LEAD=on needs a live run with the Modern preset"); }
    render::widescreen::configure_lead(lead);
    // far objects drawn standing still (render only; Modern on, Original off; not together with the wider activation)
    if !live && env("REGRANWICH_FAR_OBJECTS").is_some() { panic!("REGRANWICH_FAR_OBJECTS outside a live run: gate and dry runs are the original game"); }
    render::farobj::configure(live && !actor_dist && render::farobj::from_env(env("REGRANWICH_FAR_OBJECTS").as_deref(), &preset).expect("far objects setting"));
    if !live && env("REGRANWICH_FULL_MODELS").is_some() { panic!("REGRANWICH_FULL_MODELS outside a live run: gate and dry runs are the original game"); }
    render::fullset::configure(live && render::fullset::from_env(env("REGRANWICH_FULL_MODELS").as_deref(), &preset).expect("full models setting"));
    let edge = render::farobj::edge_from_env(env("REGRANWICH_EDGE_OBJECTS").as_deref(), render::farobj::on()).expect("edge objects setting");
    if edge && (!live || !render::farobj::on()) { panic!("REGRANWICH_EDGE_OBJECTS=on needs a live run with the far objects on"); }
    render::farobj::configure_edge(edge);
    if !live && !ws_diag && env("REGRANWICH_ACTOR_DIST").is_some() { panic!("REGRANWICH_ACTOR_DIST outside a live run: gate and dry runs are the original game"); }
    render::widescreen::configure_actor_dist(actor_dist);
    // what of the settings pages applies in this run (menu.rs)
    let mut has = render::menu::Has { wide, ..Default::default() };
    if live {
        for k in ["REGRANWICH_MSGLOG", "REGRANWICH_HEAP_TABLE", "REGRANWICH_PAD", "REGRANWICH_FRAMES"] {
            if env(k).is_some() && !(stepclock && k != "REGRANWICH_FRAMES") { panic!("REGRANWICH_LIVE=1 with {k}: a live run never takes a gate run's inputs"); }
        }
        if !stepclock { host.clock = Rc::new(a2m_clocklaw::Clock::live(a2m_clocklaw::Params::default(), render::native::CLOCK_THREAD)); }
        // sound (REGRANWICH_LIVE_AUDIO=0: silent): the DirectSound host's events to an audio thread (a2m-dsmix, retro-audio)
        if env("REGRANWICH_LIVE_AUDIO").as_deref() != Some("0") {
            let (epoch, start) = host.clock.live_epoch().expect("live clock");
            match render::liveaudio::start(epoch, start) {
                Ok(tx) => host.dsound.sink = Some(tx),
                Err(e) => eprintln!("live-audio: no output ({e}); the run continues silent"),
            }
        }
        if !stepclock { host.log = CallLog::off(); }
        let scale: u32 = env("REGRANWICH_LIVE_SCALE").and_then(|v| v.parse().ok()).unwrap_or(2).clamp(1, 8);
        let on = env(render::screen::ENV).and_then(|v| render::screen::parse(&v)).filter(|_| real);   // the launcher's monitor
        if wide && real { shape(render::sdlwin::monitor_at(on)); }   // a new window in the picture's shape
        let win_w = if wide { render::widescreen::wide_w(480) } else { 640 } * scale;
        // the render thread (smooth frames; REGRANWICH_HFR = on | off overrides the preset: Modern on, Original off)
        let hfr = match env("REGRANWICH_HFR").as_deref() { Some("1") | Some("on") => true, Some("0") | Some("off") => false, _ => preset == "modern" };
        render::renderthread::configure(hfr);
        // smooth frames: blending between ticks on the render thread; part of Modern, off in Original (before that the start
        // script switched it on). REGRANWICH_HFR_BLEND overrides it for tests.
        let blend = hfr && render::hfrblend::blend_from_env(env("REGRANWICH_HFR_BLEND").as_deref(), &preset).expect("smooth frames setting");
        eprintln!("live: smooth frames {}", if blend { "on" } else { "off" });
        render::hfrblend::set_blend(blend);
        // draw distance fade-in (BBLIT's own rule, render/src/fadein.rs): REGRANWICH_FADE_IN = on | off
        // overrides the preset (Modern on, Original off); render only (needs the key capture, not the blend)
        let fade = hfr && match env("REGRANWICH_FADE_IN").as_deref() { Some("1") | Some("on") => true, Some("0") | Some("off") => false, _ => preset == "modern" };
        render::fadein::configure(fade);
        if blend || fade { render::hfrblend::enable(render::hfrblend::CutLimits::default()); }
        // real play: the window as it was left (settings.cfg), and never larger than the monitor; REGRANWICH_LIVE_SCALE = a size of its own
        let kept = menu_set.as_ref().and_then(|s| s.size).filter(|_| real && env("REGRANWICH_LIVE_SCALE").is_none());
        let fullscreen = match env("REGRANWICH_FULLSCREEN").as_deref() { None | Some("off" | "0") => false, Some("on" | "1") => true, Some(v) => panic!("REGRANWICH_FULLSCREEN={v}: on or off") };
        let (w, h, maximized) = kept.unwrap_or((win_w, 480 * scale, false));
        let opening = render::sdlwin::Opening { w, h, fullscreen, maximized, fit: real, on };
        let (win, handles) = unsafe { render::sdlwin::SdlWindow::open(c"reGranwich", opening) }.unwrap_or_else(|e| render::trouble::stop(&format!("The window could not be opened.\n\n{e}")));
        use render::liveinput::LiveWindow;
        if real { eprintln!("live: monitor {:?}, asked for {on:?}", win.place()); }
        if wide && real { shape(win.monitor()); }
        has = render::menu::Has { wide, smooth: hfr, lines: win.monitor_lines() };
        // frame-rate setting: REGRANWICH_FPS (0 / unset = the display's rate; 30 = one present per game
        // frame; N = a capped grid) and REGRANWICH_VSYNC (0 = off); the launcher's Frame rate
        // row writes them. Render thread only (the direct path stays at vsync).
        {
            let fps = env("REGRANWICH_FPS").map(|v| v.trim().parse::<i32>().unwrap_or_else(|_| { eprintln!("live: REGRANWICH_FPS={v} is not a number: vsync"); 0 })).unwrap_or(0);
            let vsync = env("REGRANWICH_VSYNC").as_deref() != Some("0");
            let hz = win.refresh_hz();
            let (pc, why) = render::renderthread::Pace::from_settings(fps, vsync, hz, 30.0);
            render::renderthread::configure_pace(pc); render::renderthread::configure_display(hz);  
            eprintln!("live: frame rate {pc:?} ({why}; REGRANWICH_FPS {fps}, vsync {vsync}, display {hz:.2} Hz)");
        }
        let (pw, ph) = win.pixel_size();
        let (mut ww, mut wh) = win.size();
        let mut r = unsafe { render::glrender::GlRender::new_window(handles, 640, 480) }.unwrap_or_else(|e| render::trouble::stop(&format!("The graphics card could not be used. reGranwich needs a graphics driver with Vulkan; a newer driver may help.\n\n{e}")));
        r.resize_surface(pw, ph);
        let t = render::glrender::RenderTarget::parse(render_target.as_deref().unwrap_or("window")).expect("RETRO_RENDER_HEIGHT: a pixel height or 'window'");
        r.set_render_target(Some(t));
        r.set_widescreen(wide);
        // 4x MSAA (its own setting: REGRANWICH_MSAA = samples, default Modern 4, Original 1; live only)
        let msaa = env("REGRANWICH_MSAA").and_then(|v| v.parse::<u32>().ok()).unwrap_or(if preset == "modern" { 4 } else { 1 });
        r.set_msaa(msaa);
        let (aniso, bleed) = render::glrender::texture_filter_setting(env("REGRANWICH_ANISO").as_deref(), env("REGRANWICH_EDGE_BLEED").as_deref(), &preset);
        r.set_texture_filter(aniso, bleed);
        r.set_cutout_edges(render::glrender::cutout_edges_setting(env("REGRANWICH_CUTOUT_EDGES").as_deref(), &preset));
        render_note = format!("render target {t:?} (factor {}, game 640x480 at start)\npreset {preset}, widescreen {}\n", r.factor, if wide { let (a, b) = render::widescreen::shape(); format!("on ({a}:{b} Hor+)") } else { "off".into() });
        // gamepads (playtesting: on in both presets, REGRANWICH_GAMEPAD=0 = off). The original
        // refuses joysticks on NT-family Windows and uses them on Win9x; its refpatch skips that refusal while the host
        // word GAMEPAD_WORD is non-zero, set here only for a live run with a pad connected at start. A joystick puts
        // player 1's pad in analogue mode, which drops the keyboard's directions, so no pad at start = no joystick
        // (one connected later is taken in as below). Start = Escape with
        // REGRANWICH_PAD_START_ESC (preset Modern on, Original off: the original's joystick path ignores Start).
        // REGRANWICH_VIRTUAL_PAD=<left x>,<left y>[,<button>...] (diagnostic smoke only): an in-process SDL virtual pad
        // (retro-sdl; never real input) attached before the pads open, held at that state for the whole run
        if let Some(v) = env("REGRANWICH_VIRTUAL_PAD") {
            let mut vp = retro_sdl::gamepad::VirtualPad::attach(retro_sdl::gamepad::Family::Xbox, None).expect("virtual pad");
            let mut st = retro_sdl::gamepad::Snapshot::default();
            for (i, f) in v.split(',').enumerate() {
                match (i, f.trim().parse::<i32>()) { (0 | 1, Ok(x)) => st.axes[i] = x.clamp(-32768, 32767) as i16, (_, Ok(b)) if (0..15).contains(&b) => st.buttons[b as usize] = true, _ => {} }
            }
            vp.set(&st);
            eprintln!("live: virtual pad held at {st:?}");
            std::mem::forget(vp);
        }
        // step-clocked replays read no live input (their input is the recording's; a connected
        // controller must not disturb it): no pad support there, except the in-process virtual pad of REGRANWICH_DIAG_HOTPLUG
        let pads = if replay.is_some() || env("REGRANWICH_GAMEPAD").as_deref() == Some("0") || (stepclock && env("REGRANWICH_DIAG_HOTPLUG").is_none()) { None } else {
            // SDL finds HIDAPI pads (e.g. the Steam Controller dongle) a moment after the subsystem starts: poll up to 1 s
            match retro_sdl::gamepad::Pads::open(Some(|a| eprintln!("live: {a}"))).map(|mut p| {
                for _ in 0..20 { if p.poll().is_some() { break; } std::thread::sleep(std::time::Duration::from_millis(50)); }
                p
            }) {
                // pad hotplug: pad support stays open without a pad; the joystick is offered
                // anyway and answers "unplugged" until a pad connects (retro-sdl reopens pads as they come and go)
                Ok(p) => { if p.name().is_none() { eprintln!("live: no gamepad connected at start: keyboard until one connects"); } Some(p) }
                Err(e) => { eprintln!("live: no gamepad support ({e})"); None }
            }
        };
        // the second pad plays player 2 (pad2.rs)
        let pads2 = if pads.is_some() && render::pad2::from_env(env("REGRANWICH_PAD2").as_deref(), &preset).expect("second pad setting") {
            retro_sdl::gamepad::Pads::open_slot(Some(|a| eprintln!("live: player 2: {a}")), 1).map_err(|e| eprintln!("live: no second gamepad ({e})")).ok()
        } else { None };
        // REGRANWICH_PAD_RSTICK_CAMERA: the right stick turns the camera (preset Modern on, Original off)
        let rstick = match env("REGRANWICH_PAD_RSTICK_CAMERA").as_deref() { Some("1") | Some("on") => true, Some("0") | Some("off") => false, _ => preset == "modern" };
        // the radial stick map (gamepad, Modern; REGRANWICH_PAD_RADIAL = on | off overrides the preset; dead zone /
        // saturation REGRANWICH_PAD_DEADZONE / REGRANWICH_PAD_OUTER, fractions, default 0.15 / 0.95)
        let radial = match env("REGRANWICH_PAD_RADIAL").as_deref() { Some("1") | Some("on") => true, Some("0") | Some("off") => false, _ => preset == "modern" };
        host.dinput.latch.on = render::livejoy::Latch::from_env(env("REGRANWICH_PAD_LATCH").as_deref(), &preset).expect("pad latch setting");
        let had = render::playrec::head("pads").map(str::to_string);   // a replay's controllers are the recording's
        if pads.is_some() || had.as_deref().is_some_and(|n| n != "0") { host.dinput.live_joy = Some({ let mut j = render::livejoy::LiveJoy::new(); j.right_stick_camera = rstick; j.right_stick_reversed = matches!(env("REGRANWICH_PAD_RSTICK_REVERSED").as_deref(), Some("1") | Some("on")); j.radial = radial.then(tb_radial); j }); mem.write_bytes(render::livejoy::GAMEPAD_WORD, &1i32.to_le_bytes()); }
        let start_esc = match env("REGRANWICH_PAD_START_ESC").as_deref() { Some("1") | Some("on") => true, Some("0") | Some("off") => false, _ => preset == "modern" };
        // controller glyphs in prompts (REGRANWICH_PAD_GLYPHS = on | off overrides the preset: Modern on)
        let glyphs = match env("REGRANWICH_PAD_GLYPHS").as_deref() { Some("1") | Some("on") => true, Some("0") | Some("off") => false, _ => preset == "modern" };
        render::pad2::configure_menu(start_esc);
        render::glyphs::configure(glyphs, start_esc);
        // rumble and auto-pause on pad unplug (rumble.rs; REGRANWICH_PAD_RUMBLE / REGRANWICH_PAD_AUTOPAUSE = on | off
        // override the preset: Modern on, Original off); never in step-clocked runs (the stub answers 0 as the original)
        render::rumble::configure(!stepclock && render::rumble::from_env(env("REGRANWICH_PAD_RUMBLE").as_deref(), &preset),
            !stepclock && render::rumble::from_env(env("REGRANWICH_PAD_AUTOPAUSE").as_deref(), &preset));
        // REGRANWICH_DIAG_VOICES=1 in a step-clocked run: the sound events go nowhere, but which sounds the pages play is printed
        if stepclock && env("REGRANWICH_DIAG_VOICES").is_some() { let (tx, rx) = std::sync::mpsc::channel(); std::mem::forget(rx); host.dsound.sink = Some(tx); }
        if env("REGRANWICH_DIAG_RUMBLE").is_some() { println!("native_run: DIAGNOSTIC rumbling pad"); render::rumble::diag_pad(); }
        // general brightness (3D world vertex colours x 1.4, unclamped; REGRANWICH_PS1_LIGHT; Modern on)
        render::ps1light::configure(render::ps1light::from_env(env("REGRANWICH_PS1_LIGHT").as_deref(), &preset));
        // hi-res HUD / menu art and font: nearest sampling for the 2D screen inserts (REGRANWICH_HIRES_2D overrides
        // the preset: Modern on, Original off)
        let sharp = match env("REGRANWICH_HIRES_2D").as_deref() { Some("1") | Some("on") => true, Some("0") | Some("off") => false, _ => preset == "modern" };
        render::hires::configure(sharp); render::evenhud::configure(sharp);
        let pad_count = pads.is_some() as u32 + pads2.is_some() as u32;
        if let Some(v) = render::playrec::head("window").and_then(|v| v.split_once('x')) { (ww, wh) = (v.0.parse().unwrap_or(ww), v.1.parse().unwrap_or(wh)); }
        if let Some(v) = render::playrec::head("shape").and_then(|v| v.split_once(':')) { render::widescreen::configure_shape((v.0.parse().expect("shape"), v.1.parse().expect("shape")));r.set_widescreen(wide); }   // the picture too: on a screen of another shape it was squeezed
        if let Some(n) = render::playrec::head("lines").and_then(|v| v.parse().ok()) { has.lines = n; }
        host.live = Some(render::liveinput::Live {
            window: Box::new(win), input: render::liveinput::LiveInput::new(render::win32::TOK_WINDOW, (ww, wh), (640, 480)),
            shown_gen: 0, shown_swaps: 0, shown_us: 0,
            shots: env("REGRANWICH_LIVE_SHOTS").map(|v| v.split(',').filter_map(|x| x.trim().parse::<u64>().ok()).map(|s| s * 1_000_000).collect()).unwrap_or_default(),
            shots_dir: out.clone(), quit_us: env("REGRANWICH_LIVE_QUIT_SECS").and_then(|v| v.parse::<u64>().ok()).map(|s| s * 1_000_000),
            start_us: host.clock.peek_us(), closed_us: None,
            // REGRANWICH_LIVE_CLICK=<s>:<x>,<y>[;...]: in-process clicks in client coordinates (unattended smoke runs)
            clicks: env("REGRANWICH_LIVE_CLICK").map(|v| v.split(';').filter_map(|c| { let (t, xy) = c.split_once(':')?; let (x, y) = xy.split_once(',')?;
                Some((t.trim().parse::<u64>().ok()? * 1_000_000, x.trim().parse().ok()?, y.trim().parse().ok()?)) }).collect()).unwrap_or_default(),
            pads, pads2, start_esc, start_down: false, back_down: false, back_held: false, motors: Default::default(), scripted: stepclock, gl_us: 0 });
        // the presenter goes into the host only after the window: a panic in between drops the local presenter (its
        // wgpu surface) before the local window, whose drop ends SDL and the Wayland connection (2026-12-08: the
        // other order segfaulted in the swapchain teardown after an early panic)
        host.gl.render = Some(r);
        match replay {
            Some(p) => { println!("native_run: REPLAY of a recorded play"); render::playrec::replay(p); }
            None if real => {
                let own = std::env::current_exe().and_then(std::fs::read).map_or("?".into(), |b| format!("{:016x}", render::playrec::sum(&[&b])));
                let (a, b) = render::widescreen::shape(); let mut head = asked;
                head.extend([("program", own), ("run", header.clone()), ("pads", pad_count.to_string()), ("window", format!("{ww}x{wh}")), ("shape", format!("{a}:{b}")), ("lines", has.lines.to_string())].map(|(k, v)| (k.to_string(), v)));
                render::playrec::begin(&out, head);
            }
            None => {}
        }
        // last: the audio thread, started before, keeps all cores (Linux hands the choice on to threads started later)
        render::renderthread::pin_fast("game thread");
        println!("native_run: LIVE (wall-time clock, window {}x{}, surface {pw}x{ph}, preset {preset}, widescreen {}, fullscreen {fullscreen})", ww, wh, if wide { let (a, b) = render::widescreen::shape(); format!("{a}:{b}") } else { "off".into() });
    }
    // REGRANWICH_DIAG_JOY=<left x>,<left y> (diagnostic only, never a gate; gamepad, 2026-12-08): a headless run
    // offers the game a joystick held at that reading (SDL units), as a live run with a pad does (the host word lets the
    // DirectInput init take it); to measure whether the stick's strength changes movement
    if let Some(v) = env("REGRANWICH_DIAG_JOY") {
        if live { panic!("REGRANWICH_DIAG_JOY is for headless diagnostic runs"); }
        let a: Vec<i16> = v.split(',').filter_map(|x| x.trim().parse::<i32>().ok()).map(|x| x.clamp(-32768, 32767) as i16).collect();
        host.dinput.live_joy = Some({ let mut j = render::livejoy::LiveJoy::new(); if env("REGRANWICH_PAD_RADIAL").as_deref() == Some("on") { j.radial = Some(tb_radial()); } j });
        host.dinput.live_reading = Some(render::livejoy::Reading { axes: [a.first().copied().unwrap_or(0), a.get(1).copied().unwrap_or(0), 0, 0, 0, 0], buttons: [false; 15] });
        mem.write_bytes(render::livejoy::GAMEPAD_WORD, &1i32.to_le_bytes());
        std::fs::write(out.join("DIAGNOSTIC_JOY"), "joystick diagnostic run: never a gate\n").ok();
    }
    // wider actor activation: the animation node pool grows with the wider activation (the loader's count reads + i16 at 0x483fe8, a
    // zero padding word: the original for gates); provisional 3,000 extra nodes (every level has room for >= 3,091 above
    // its load-time high-water) until the bound is computed. REGRANWICH_DIAG_NODES=<n>
    // overrides it in diagnostic runs (never in a gate: refused outside live / widescreen-diagnostic runs)
    let node_extra: i32 = match env("REGRANWICH_DIAG_NODES") {
        Some(v) => { if !live && !ws_diag { panic!("REGRANWICH_DIAG_NODES outside a live or widescreen-diagnostic run"); } v.parse().expect("REGRANWICH_DIAG_NODES") }
        None => if actor_dist { 3000 } else { 0 },
    };
    // Told to do something it does not know, an object does nothing instead of holding the whole game for ever (0x44d990, refpatch; the plates'
    // game, the user's play of 2026-12-29). Real play: on in every look (the settings row "freezes"); step-clocked and reference runs are the shipped game unless told or Modern. REGRANWICH_UNKNOWN_ACTION=on|off
    let unknown_action = match env("REGRANWICH_UNKNOWN_ACTION").as_deref() { None => real || live && preset == "modern", Some("on") => true, Some("off") => false, Some(x) => panic!("REGRANWICH_UNKNOWN_ACTION={x}: on or off") };
    if !live && !ws_diag && unknown_action { panic!("REGRANWICH_UNKNOWN_ACTION outside a live run: gate and dry runs are the original game"); }
    if unknown_action { mem.write_bytes(0x483fe4, &1i32.to_le_bytes()); }
    if node_extra != 0 { mem.write_bytes(0x483fe8, &(node_extra.clamp(0, 0x7fff) as i16).to_le_bytes()); }
    // the GL render host (GPU, headless; only in a GPU window): REGRANWICH_FRAMES=<step>,<step>... dumps those frames
    if let (false, Some(list)) = (live, env("REGRANWICH_FRAMES")) {
        let steps: Vec<u32> = list.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        let mut r = render::glrender::GlRender::new_headless(640, 480, steps.clone(), &out).expect("GL render host");
        if wide { r.set_widescreen(true); println!("native_run: DIAGNOSTIC widescreen frames (never a gate run)"); }
        // REGRANWICH_DIAG_TEXFILTER=<anisotropy>,<edge bleed> (never a gate run): the texture filter's settings in dumped frames
        if let Some(v) = env("REGRANWICH_DIAG_TEXFILTER") {
            let (a, b) = v.split_once(',').expect("REGRANWICH_DIAG_TEXFILTER=<anisotropy>,<edge bleed>");
            println!("native_run: DIAGNOSTIC texture filter {v}");
            let (a, b) = render::glrender::texture_filter_setting(Some(a), Some(b), "original"); r.set_texture_filter(a, b);
        }
        // REGRANWICH_DIAG_COVERAGE=<height>,<MSAA samples>,<0|1|2> (never a gate run): dumped frames at that height with MSAA, cut-out edges blended / coverage / split
        if let Some(v) = env("REGRANWICH_DIAG_COVERAGE") {
            let n: Vec<u32> = v.split(',').map(|x| x.trim().parse().expect("REGRANWICH_DIAG_COVERAGE=<height>,<samples>,<0|1|2>")).collect();
            assert!(n.len() == 3 && n[2] < 3, "REGRANWICH_DIAG_COVERAGE=<height>,<samples>,<0|1|2>");
            println!("native_run: DIAGNOSTIC cut-out edges {v}");
            r.set_render_target(Some(render::glrender::RenderTarget::Height(n[0]))); r.set_msaa(n[1]); { use retro_gl11::render::CutoutEdges as C; r.set_cutout_edges([C::Blended, C::Coverage, C::Split][n[2] as usize]); }
        }
        println!("native_run: GL render host, frames at steps {steps:?}");
        host.gl.render = Some(r);
    }

    std::fs::write(out.join("header.txt"), format!("native run\n{header}\ncommand line {cmd}\nheap {}\ntext law {:?}\ndisplay modes from {modes_src}\n{render_note}{screen_note}",
        if env("REGRANWICH_HEAP_TABLE").is_some() { "scripted" } else { "plain" }, host.text_law.unwrap())).expect("header");
    let states: Vec<u32> = env("REGRANWICH_STATESTEP").map(|v| v.split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default();
    let run: &'static Run = Box::leak(Box::new(Run { heap: heap.clone(), img, out: out.clone(), states, quit: env("REGRANWICH_QUIT_STEP").and_then(|v| v.parse().ok()), clock_peek: std::sync::OnceLock::new() }));
    // the hook peeks the clock through its own handle on the shared clock (no access to the host)
    let clock_view = host.clock.clone();
    let _ = run.clock_peek.set(Box::new(move || clock_view.peek_us()));
    RUN.with(|r| r.set(Some(run)));
    let _ = a2m_gen_runtime::set_hooks(a2m_gen_runtime::Hooks { scratch: sim::anim::SCRATCH, stale: sim::gen::stale::STALE_STORES,
        log_write: None, on_enter: None, on_exit: None, dump_at: Some(step_hook) });
    // the exit hook (c2rs --exit-hook 1 functions, tools/decompile/exit_hook.txt): widescreen only; off = never registered
    if let Some(set) = menu_set { let keep = !set.is_fixed(render::settings::LOOK); render::menu::configure(set, menu_file.filter(|_| keep), has); }
    // REGRANWICH_HUD_DIAG=<file> (diagnostic only, never a gate; widescreen-audit HUD item): at every exit of 0x404d40
    // (a pause-HUD piece placed) one line `<step> <x> <y>` with its projection centre 0x639aa0 / 0x639aa4
    if env("REGRANWICH_DIAG_GLKEYS").as_deref() == Some("1") { render::glrender::glkeys_on(); }
    if env("REGRANWICH_DIAG_HFRCENSUS").as_deref() == Some("1") { render::hfrcensus::enable(); }
    if env("REGRANWICH_DIAG_HFRKEYS").as_deref() == Some("1") { HFR.with(|h| *h.borrow_mut() = Some(HfrKeys::default())); }
    let hud_diag = env("REGRANWICH_HUD_DIAG");
    if let Some(p) = &hud_diag {
        let _ = HUD_DIAG.set(std::sync::Mutex::new(std::fs::File::create(p).expect("REGRANWICH_HUD_DIAG file")));
        WIDE_TOO.store(wide || draw_dist || render::renderthread::wanted(), std::sync::atomic::Ordering::Relaxed);
        let _ = a2m_gen_runtime::set_exit_hook(hud_exit);
        std::fs::write(out.join("DIAGNOSTIC_HUD"), "HUD diagnostic run: never a gate\n").ok();
    } else if wide || draw_dist || render::renderthread::wanted() || render::glyphs::on() || render::menu::on() {
        WIDE_TOO.store(wide || draw_dist || render::renderthread::wanted() || render::menu::on(), std::sync::atomic::Ordering::Relaxed);
        let _ = a2m_gen_runtime::set_exit_hook(live_exit);
    }
    if ws_diag { std::fs::write(out.join("DIAGNOSTIC_WIDESCREEN"), "widescreen diagnostic run: never a gate\n").ok(); }
    // a trap or gate failure ends the run: flush the call log first so it shows how far the run got
    // REGRANWICH_ENTRY_COUNTS=1 (2026-12-06): count the entries of every generated function and write entries.tsv
    // (address, count) at the end of the run: which functions a run reaches
    let counts = env("REGRANWICH_ENTRY_COUNTS").is_some_and(|v| v == "1");
    if counts { a2m_gen_runtime::calls::ENTRIES.with(|e| *e.borrow_mut() = Some(Default::default())); }
    // REGRANWICH_START=1p|2p|load:<slot> (the launcher): the game starts without its own menu and the program ends when the player leaves the game
    let start = env("REGRANWICH_START").map(|v| sim::start::Start::parse(&v).unwrap_or_else(|e| panic!("REGRANWICH_START: {e}")));
    if let Some(s) = start {
        if !live { std::fs::write(out.join("DIAGNOSTIC_START"), "start without the menu: not a gate against a run through it\n").ok(); }
        sim::start::choose(s);
    }
    let r = sim::gen::f_004147f0(&mut mem, &sim::Sim::default(), &mut host, 0x400000, 0, CMDLINE_AT, SHOW_CMD);
    write_entries(&out);
    host.log.flush();
    render::voicetable::summary(); render::worldcensus::summary(); hfr_keys_summary(); render::glrender::glkeys_summary(); render::hfrcensus::summary(); render::widescreen::hud_tear_summary();
    println!("native_run: WinMain {WINMAIN:#x} returned {r} after {} steps", STEP.with(|s| s.get()));
    if sim::start::save_failed() { eprintln!("the saved game could not be loaded"); if live { render::renderthread::end_process(3); } std::process::exit(3); }
    if start.is_some() && live { render::renderthread::end_process(0); }
}
