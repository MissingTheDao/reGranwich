//! Far objects: objects the game has put to sleep for distance are drawn
//! up to FAR times their own radius, standing still. Render only: everything runs on a copy of the memory image that is thrown away, so
//! game state, node pool and recordings never see it. Own toggle REGRANWICH_FAR_OBJECTS (Modern on, Original off).
//!
//! An object that still has its nodes keeps its last pose; one that has none gets the first pose of its animation from the game's own
//! set-up 0x469210, with nodes from a private area (one fixed slice per object, so its keys stay the same from step to step).
//!
//! The builders only put polygons into lists per texture; the picture is drawn from them later, in the frame flush 0x422eb0. What is built on a
//! copy therefore has to be flushed from the copy (`flush`): solid polygons right before the game's own world layer, see-through ones right after it.
//!
//! What a room switch leaves out: the list builder asks for an object's room in the list of visible rooms 0x4d56a0, but the draw writes that list only afterwards. So when
//! the camera comes into view of another room, the room is drawn at once and everything that belongs to it, the sky too, one step later. `arm` draws those.
//!
//! Awake objects too: past the distances +0x121 / +0x122 (x 256) the builder switches an object to a coarser set of meshes (0x469320, level in
//! +0x120). For small things (carrots) its one part has a matrix of zeros, so 0x405820 refuses it: awake, in the middle of the picture, and not there. The camera's own
//! swing round the figure is enough to cross the line. Such an object is drawn with its near set, in the pose it has.
use a2m_gen_runtime::mem::Mem;
use std::cell::RefCell;
use std::collections::{BTreeSet};
use crate::fasthash::{HashMap};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// six times drew 0.7 % more and showed nothing new in 172 pictures: walls are in front
pub const FAR: i64 = 4;
/// nothing beyond the game's own far clip (0x409840 holds it at 0x7fff): the scenery ends there, and places seen from the eye are 16-bit words, which would come round on the other side
const CLIP: i64 = 0x7f00;
const NODES: u32 = 0x7100_0000;
const NODE: u32 = 0x78;
/// nodes per object: more than any set-up stream asks for (MAX_CMDS commands, at most one node each); 0x468280 never returns from an
/// empty pool
const SLICE: u32 = 256;
const MAX_CMDS: u16 = 250;
const SLOTS: u32 = 512;

static ON: AtomicBool = AtomicBool::new(false);
/// Objects the builder rejected at the picture's edge (its cone, its box test, a neighbouring room's window) are drawn the same way, in
/// their own draw distance. They come and go with the far objects (Modern on, Original off); REGRANWICH_EDGE_OBJECTS=off: without them. Nothing with two players, as there.
static EDGE: AtomicBool = AtomicBool::new(false);
pub fn configure_edge(on: bool) { EDGE.store(on, Relaxed); }
pub fn edge_from_env(v: Option<&str>, far: bool) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()).as_deref() { None => Ok(far), Some("off" | "0") => Ok(false), Some("on" | "1") => Ok(true), Some(x) => Err(format!("REGRANWICH_EDGE_OBJECTS={x}: on or off")) }
}
static QUIET: AtomicBool = AtomicBool::new(false);
/// the runner's entry hooks (blend capture, diagnostics) pass over the calls of the view test
pub fn quiet() -> bool { QUIET.load(Relaxed) }
pub fn quietly(f: impl FnOnce()) { let old = QUIET.swap(true, Relaxed); f(); QUIET.store(old, Relaxed); }
pub fn configure(on: bool) { ON.store(on, Relaxed); }
pub fn on() -> bool { ON.load(Relaxed) }
pub fn from_env(v: Option<&str>, preset: &str) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()).as_deref() {
        None => Ok(preset == "modern"),
        Some("on" | "1") => Ok(true),
        Some("off" | "0") => Ok(false),
        Some(x) => Err(format!("REGRANWICH_FAR_OBJECTS={x}: on or off")),
    }
}

/// the words of an object before and after the set-up gave it its first pose; a pose holds while the object stays as it was
struct Pose { before: Vec<u32>, after: Vec<u32> }
const WORDS: u32 = 0x180 / 4;
/// `o`'s words without the ones the sleep test itself changes (+0x24 flags, +0x50 timer)
fn words(mem: &Mem, o: u32) -> Vec<u32> { (0..WORDS).map(|i| if matches!(i, 9 | 0x14) { 0 } else { mem.u32(o + 4 * i) }).collect() }
#[derive(Default)]
struct State { copy: Option<Mem>, lists: Vec<u32>, nodes: Option<a2m_gen_runtime::pages::Pages>, poses: HashMap<u32, Option<Pose>>, t: [u64; 3], now: Vec<u32>, last: HashMap<u8, BTreeSet<u32>>, slot: HashMap<u32, u32>, steps: u64, lost: u64, drawn: u64, posed: u64, refused: u64, levels: u64, max: usize, us: u64 }
// The visible rooms as the last draw left them, and every awake object's last animation in this level.
thread_local! { static ROOMS: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) }; static MOVES: RefCell<HashMap<u32, i16>> = RefCell::new(HashMap::default()); static DOMES: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) }; static BEYOND: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) }; }
/// The rooms the game's search for them misses (rooms.rs) are drawn too. REGRANWICH_ROOMS_BEYOND=off: without them (to compare).
fn beyond() -> bool { static B: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *B.get_or_init(|| std::env::var("REGRANWICH_ROOMS_BEYOND").as_deref() != Ok("off")) }
thread_local! { static BAD: RefCell<BTreeSet<u32>> = const { RefCell::new(BTreeSet::new()) }; static NOW: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
thread_local! { static ST: RefCell<State> = RefCell::new(State::default()); }

/// the game's distance (0x404000): the largest axis and a quarter of the other two
pub fn octagonal(d: [i32; 3]) -> i64 { let mut a = d.map(|x| (x as i64).abs()); a.sort_unstable(); a[2] + (a[0] + a[1]) / 4 }

/// The active list *0x4d2744.
pub fn active(mem: &Mem) -> BTreeSet<u32> {
    let mut r = BTreeSet::new(); let mut p = mem.u32(0x4d2744);
    if p != 0 { for _ in 0..4096 { let o = mem.u32(p); if o == 0 { break; } if o != u32::MAX { r.insert(o); } p += 4; } }
    r
}

/// Would the list builder 0x45eee0 have kept `o` if its radius were FAR times as large? Only what sleeps for distance (+0x50), has a
/// model, hangs on no script or parent (+0x118), and lies in a visible room where the object asks for that (+0x6e bit 1).
/// `awake`: it is on the list all the same, because +0x6e & 0x50 keeps it moving while an edge test hides it (carrots, coins, natives): drawn in the pose it has.
fn wanted(mem: &Mem, o: u32, eye: [i32; 3], rooms: u32, edge: bool, reach: i64, awake: bool) -> bool {
    let f = mem.u16(o + 0x6e); let far = mem.i32(o + 0x50) > 0;
    if awake && (crate::env_set!("REGRANWICH_DIAG_EDGE_ASLEEP_ONLY") || far || f & 0x50 == 0 || mem.u32(o + 0x9c) == 0 || mem.u32(o + 0x28) & 0x1000 != 0 || mem.u8(o + 0x124) != 0) { return false; }
    if mem.u8(o + 0x31) != 14 || f & 0x20 != 0 || mem.u8(o + 0x24) & 4 == 0 { return false; }
    // asleep without the distance timer: 0x45eee0 clears the mark of everything that passes its tests, so within the distance and in a visible
    // room it was one of the edge tests
    if if far { f & 2 == 0 } else { !edge || f & 0xc == 0 || (f & 0x50 != 0) != awake } { return false; }
    if mem.u32(o + 0x98) == 0 || mem.u32(o + 0x118) != 0 || mem.u8(o + 4) & 0x20 != 0 || mem.u32(o + 0x10) & 0x200000 != 0 { return false; }
    if matches!(mem.i16(o + 0x14c), 0xf6 | 0x4f) || mem.u32(o + 0xc) & 0x2000000 != 0 { return false; }
    let d = octagonal(std::array::from_fn(|i| mem.i16(o + 0xfc + 2 * i as u32) as i32 - eye[i]));
    if d > CLIP { return false; }
    if f & 2 != 0 && 4 * d > if far { reach } else { 4 } * mem.u16(o + 0x76) as i64 { return false; }
    let room = mem.u8(o + 0x32) as u16; let seen = (0..16).any(|k| mem.u16(rooms + 20 * k) == room) || BEYOND.with(|b| b.borrow().contains(&room));
    // without the room mark the game shows it wherever it is near enough; from afar it needs its room around it, or it hangs in the black
    if f & 1 != 0 { seen } else { awake || seen || crate::rooms::node(mem, room) == 0 }
}

/// the visible rooms, the camera's own first
fn room_list(mem: &Mem, at: u32) -> Vec<u16> { (0..16).map(|k| mem.u16(at + 20 * k)).take_while(|&r| r != 0xffff).collect() }
/// Left out by the list builder only because its room was not in the last picture (+0x6e bit 1), in reach by its own distance, and nothing else hides it. (it, it is a sky)
fn late(mem: &Mem, o: u32, eye: [i32; 3], old: &[u16], new: &[u16]) -> Option<bool> {
    let (f, room) = (mem.u16(o + 0x6e), mem.u8(o + 0x32) as u16);
    if f & 1 == 0 || f & 0x20 != 0 || old.contains(&room) || !new.contains(&room) || mem.u8(o + 0x24) & 4 == 0 || mem.i32(o + 0x50) > 0 { return None; }
    if mem.u32(o + 0x10) & 0x200000 != 0 || matches!(mem.i16(o + 0x14c), 0xf6 | 0x4f) { return None; }
    if mem.u8(o + 0x31) == 9 { return (mem.u32(o + 0xc) & 0x2000000 != 0 && mem.u32(o + 0x9c) != 0).then_some(true); }
    if mem.u8(o + 0x31) != 14 || mem.u32(o + 0x98) == 0 || mem.u32(o + 0x118) != 0 || mem.u8(o + 4) & 0x20 != 0 || mem.u32(o + 0xc) & 0x2000000 != 0 || mem.u32(o + 0x28) & 0x1000 != 0 || mem.u8(o + 0x124) != 0 { return None; }
    let d = octagonal(std::array::from_fn(|i| mem.i16(o + 0xfc + 2 * i as u32) as i32 - eye[i]));
    (d <= CLIP && (f & 2 == 0 || d <= mem.u16(o + 0x76) as i64)).then_some(false)
}
/// At `arm`, the rooms of this picture are known: what of them the list builder could not know yet.
fn late_ones(mem: &Mem) {
    DOMES.with(|d| d.borrow_mut().clear());
    let pl = mem.u8(0x4d5928) as u32; let new = room_list(mem, 0x4d56a0 + pl * 0x140); let old = ROOMS.with(|r| r.borrow().clone());
    if !EDGE.load(Relaxed) || old.is_empty() || new.iter().all(|r| old.contains(r)) { return; }
    let eye = std::array::from_fn(|i| mem.i32(0x4d5124 + pl * 0x2c0 + 4 * i as u32)); let mut p = mem.u32(0x4d4fd0);
    for _ in 0..8192 { if p == 0 { break; }
        match late(mem, p, eye, &old, &new) {
            Some(sky) if (sky || !over(mem, p)) && !BAD.with(|b| b.borrow().contains(&p)) => if sky { DOMES.with(|d| d.borrow_mut().push(p)); } else { ST.with(|s| { let n = &mut s.borrow_mut().now; if !n.contains(&p) { n.push(p); } }); },
            _ => {}
        }
        p = mem.u32(p);
    }
}
/// the animation an object rests in, by its number: 0xd7 or, for what is collected, 0xd9. 288 of 297 that woke without parts in AZCA01 began with one of them, each with
/// the same one every time
const REST: [i16; 2] = [0xd7, 0xd9];
/// What the game takes away when it wakes: on its first wake (+0x24 bit 0x8000 still clear) 0x453de0 and 0x450bc0 look for the object's number (+0x48) in the saved game's list of what was
/// smashed or collected (*0x639b30 + 500, a bit each; only for objects with +0x10 bit 4) and mark it to go (+0x20 bit 0x2000). Until then it sleeps in the list like any other, and from afar
/// it stood there whole when the player came back into a level (the user, 2026-12-29). With +0xc bit 0x40 it is a path for others and goes in the same way.
fn taken(mem: &Mem, o: u32) -> bool {
    if mem.u32(o + 0x20) & 0x2000 != 0 { return true; }
    if mem.u32(o + 0x24) & 0x8000 != 0 { return false; }
    let id = mem.i16(o + 0x48) as i32; let save = mem.u32(0x639b30);
    mem.u8(o + 0xc) & 0x40 != 0 || mem.u8(o + 0x10) & 4 != 0 && (0..0x5e8).contains(&id) && save != 0 && mem.u8(save + 500 + (id as u32 >> 3)) & 1 << (id & 7) != 0
}
/// Smashed or gone: its parts are taken away, and the last thing it did awake was not to rest. The set-up would show it whole again (a crate stood there for eleven steps
/// right after it was smashed, 2026-12-29). Of 1303 objects that woke again in a long play 1290 had rested before and did again; of 10 that had been smashed 6 came back
/// as new ones, 3 showed their pieces and 1 did not come back.
fn over(mem: &Mem, o: u32) -> bool { taken(mem, o) || mem.u32(o + 0x9c) == 0 && MOVES.with(|m| m.borrow().get(&o).is_some_and(|k| !REST.contains(k))) }
/// The set-up of some objects (AZCA01's huts) leaves their parts without a place; the first step of the animation their script starts gives them one. On the copy, for one whose
/// set-up was just played: that first step. Only for what has not moved otherwise when it was last awake: a smashed hut does not stand up again.
fn first_step(mem: &mut Mem, ctx: &sim::Sim, host: &mut dyn sim::OutsideB, o: u32, scratch: u32) {
    if !bare(mem, o) || MOVES.with(|m| m.borrow().get(&o).is_some_and(|k| !REST.contains(k))) { return; }
    let Some(d) = REST.iter().find_map(|&k| entry(mem, mem.u32(o + 0x98), k)) else { return };
    let a = mem.u32(d + 0x18); let s = if a != 0 { mem.u32(a + 0xc) } else { 0 };
    if s == 0 || mem.u16(s + 2) > MAX_CMDS { return; }
    mem.set_u32(o + 0x160, s); mem.set_u16(o + 0x14a, 0);
    sim::gen::f_00468280(mem, ctx, host, o, (o + 0x148) as i32, scratch);
}

/// is there nothing 0x469aa0 would draw of `o`? A part does not show when it is hidden (node flag 8), when its mesh has no polygons, or when its
/// matrix is all zero (0x405820 refuses it).
fn bare(mem: &Mem, o: u32) -> bool {
    let mut p = mem.u32(o + 0x9c); if p == 0 { return false; }
    let shows = |p: u32| {
        let (f, x, h) = (mem.u16(p + 6), mem.u32(p + 8), mem.u32(p + 12));
        f & 8 == 0 && (f & 6 == 0 || (h != 0 && mem.u32(h) != 0 && mem.i32(h + 4) > 0 && x != 0 && ((1..5).any(|i| mem.u32(x + 4 * i) != 0) || mem.u8(x + 21) != 0)))
    };
    for _ in 0..SLICE { if shows(p) { return false; } p = mem.u32(p); if p == 0 { return true; } }
    false
}
/// Awake, one of what the draw 0x465130 passes on, at a coarser level and nothing of it to be seen: perhaps an empty level (`near_set` decides).
fn emptied(mem: &Mem, o: u32) -> bool {
    !crate::fullset::on() && mem.u8(o + 0x31) == 14 && mem.u8(o + 0x120) != 0 && mem.u8(o + 0x24) & 4 == 0 && mem.u8(o + 0x124) == 0 && mem.u32(o + 0x28) & 0x1000 == 0 && mem.u32(o + 0x10) & 0x200000 == 0
        && mem.u32(o + 0xc) & 0x2000008 == 0 && !matches!(mem.i16(o + 0x14c), 0xf6 | 0x4f) && bare(mem, o)
}
/// On the copy: `o` gets its near meshes if its present level is empty by its own data, not because something hid its parts. True: it has something to show.
fn near_set(mem: &mut Mem, ctx: &sim::Sim, host: &mut dyn sim::OutsideB, o: u32, scratch: u32) -> bool {
    // near already. A pose just made here counts as bare: its parts get their matrices only in the draw
    let level = mem.u8(o + 0x120) as i8; if level == 0 { return true; }
    if crate::fullset::on() { crate::fullset::give(mem, ctx, host, o, scratch); return !bare(mem, o); }
    if !bare(mem, o) { return true; }
    sim::gen::f_00469320(mem, ctx, host, o as i32, 0, 0, level, scratch);
    if !bare(mem, o) { return false; }
    sim::gen::f_00469320(mem, ctx, host, o as i32, 0, 0, 0, scratch);
    !bare(mem, o)
}

/// At the entry of the draw 0x465130: this step's far objects of the player drawn. Returns (they, the ones of the last step).
pub fn select(mem: &Mem, act: &BTreeSet<u32>) -> (BTreeSet<u32>, BTreeSet<u32>) {
    let pl = mem.u8(0x4d5928);
    let eye = std::array::from_fn(|i| mem.i32(0x4d5124 + pl as u32 * 0x2c0 + 4 * i as u32));
    let rooms = 0x4d56a0 + pl as u32 * 0x140;
    // 0x4cf18c > 400: the builder works with other limits then
    let edge = EDGE.load(Relaxed) && mem.i32(0x4cf18c) <= 400;
    let reach = REACH.load(Relaxed);
    ROOMS.with(|r| *r.borrow_mut() = room_list(mem, rooms));
    MOVES.with(|m| { let mut m = m.borrow_mut(); for &o in act {
        if mem.u8(o + 0x31) != 14 || mem.u32(o + 0x9c) == 0 || mem.i16(o + 0x14c) == 0 { continue; }
        let k = mem.i16(o + 0x14c); if m.insert(o, k) != Some(k) { ST.with(|s| { s.borrow_mut().poses.remove(&o); }); }
    } });
    let mut v = Vec::new(); let mut p = mem.u32(0x4d4fd0);
    for _ in 0..8192 { if p == 0 { break; } if if act.contains(&p) { emptied(mem, p) || wanted(mem, p, eye, rooms, edge, reach, true) } else { wanted(mem, p, eye, rooms, edge, reach, false) && !over(mem, p) } { v.push(p); } p = mem.u32(p); }
    if seen_log().is_some() {
        let mut all = Vec::new(); let mut p = mem.u32(0x4d4fd0);
        for _ in 0..8192 { if p == 0 { break; } all.push((p, if act.contains(&p) { if v.contains(&p) { 'L' } else { 'A' } } else if v.contains(&p) { 'F' } else { '-' })); p = mem.u32(p); }
        SEEN.with(|s| *s.borrow_mut() = all);
    }
    ST.with(|s| { let mut s = s.borrow_mut(); s.now = v.iter().copied().filter(|o| BAD.with(|b| !b.borrow().contains(o))).collect(); let n: BTreeSet<u32> = v.into_iter().collect(); let l = s.last.insert(pl, n.clone()).unwrap_or_default(); (n, l) })
}
pub fn level_loaded() { BAD.with(|b| b.borrow_mut().clear()); MOVES.with(|m| m.borrow_mut().clear()); ROOMS.with(|r| r.borrow_mut().clear()); BEYOND.with(|b| b.borrow_mut().clear()); ST.with(|s| { let mut s = s.borrow_mut(); s.copy = None; STAGE.store(0, Relaxed); s.lists.clear(); s.nodes = None; s.poses.clear(); s.slot.clear(); s.last.clear(); s.now.clear(); }); }
/// The game's flush in OpenGL mode; its layers are drawn by 0x424020 from the lists at *0x4d1e78.
const FLUSH: u32 = 0x422eb0;
/// one list entry per texture: triangles, quads, blended triangles, blended quads
const TEX: u32 = 1000;
/// the far objects' points lie behind the game's own in the point buffer 0x4d0414 (70,000 points), so that no point has two owners
const POINTS: i32 = 40_000;
const POINTS_END: i32 = 69_000;
/// 0: nothing to draw, 1: built, 2: solid polygons drawn
static STAGE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// At the entry of 0x451370, the successor of the objects' draw 0x465130 in 0x4013b0: camera and light are still the world's. The far objects are
/// built here, on the copy. One player only: with two the frame has two views and one flush.
pub fn arm(mem: &Mem) {
    if STAGE.swap(0, Relaxed) != 0 { ST.with(|s| s.borrow_mut().lost += 1); }   // built the last time and never drawn (far_check.py)
    if !on() || BAD.with(|b| b.borrow().len()) >= STOPS { return; }
    late_ones(mem);
    if ST.with(|s| s.borrow().now.is_empty()) && DOMES.with(|d| d.borrow().is_empty()) && !beyond() { return; }
    if mem.u32(0x4d0324) != FLUSH || mem.u8(0x4d2794) != 1 { ST.with(|s| s.borrow_mut().now.clear()); return; }
    guarded("built", || run(mem, &mut sim::stub_host::StubHost));
}
/// objects that stopped the drawing once; more than a few and the far objects stay away until the next level
const STOPS: usize = 4;
/// The drawing works on a copy and only for the picture: when it runs into something that is not there (a function never written, a host call), the game goes
/// on without that object, or, after `STOPS` of them, without far objects in this level.
fn guarded(what: &str, f: impl FnOnce()) {
    NOW.set(0);
    if crate::trouble::tried(f).is_some() { return; }
    QUIET.store(false, Relaxed); STAGE.store(0, Relaxed);
    let o = NOW.get(); let n = BAD.with(|b| { let mut b = b.borrow_mut(); b.insert(o); if o == 0 { b.extend(1..STOPS as u32); } b.len() });
    ST.with(|s| { let mut s = s.borrow_mut(); s.copy = None; s.lists.clear(); });
    eprintln!("far objects: not {what} at object {o:#x} ({}); {}", crate::calllog::step_now().map_or(String::new(), |s| format!("step {s}")), if n >= STOPS { "none any more in this level" } else { "it is left out from now on" });
}
/// The game clears (glClear) with this mask. True: `flush` has something to draw after this clear (solid) or before it (see-through).
pub fn due(mask: u32) -> Option<bool> {
    match (STAGE.load(Relaxed), mask) { (1, 0x4100) => { STAGE.store(2, Relaxed); Some(false) } (2, 0x100) => { STAGE.store(0, Relaxed); Some(true) } _ => None }
}
/// which list of a texture's four belongs to the see-through pass: both blended ones, and all of a texture with see-through parts (+9)
fn see_through(kind: u32, tex: u32, alpha: bool) -> bool { kind >= 2 || (tex != 0 && alpha) }
/// Draws the polygons built on the copy with the game's own layer draw 0x424020.
pub fn flush(host: &mut dyn sim::OutsideB, blended: bool) { guarded("drawn", || flush_copy(host, blended)); }
fn flush_copy(host: &mut dyn sim::OutsideB, blended: bool) {
    let Some(mut m) = ST.with(|s| s.borrow_mut().copy.take()) else { return };
    let mem = &mut m; let l = mem.u32(mem.u32(0x4d1e78)); let info = mem.u32(0x4d0388);
    let all = ST.with(|s| std::mem::take(&mut s.borrow_mut().lists)); let mut any = false;
    for (i, &h) in all.iter().enumerate() {
        let i = i as u32; let mine = h != 0 && see_through(i % 4, i / 4, mem.u8(info + i / 4 * 0x30 + 9) != 0) == blended;
        any |= mine; mem.set_u32(l + 4 * i, if mine { h } else { 0 });
    }
    if any { sim::gen::f_00424020(mem, &sim::Sim::default(), host, l, 0); }
    ST.with(|s| { let mut s = s.borrow_mut(); s.lists = all; s.copy = Some(m); });
}

/// the entry of kind `ty` in an object's list `p` of animations and meshes
fn entry(mem: &Mem, mut p: u32, ty: i16) -> Option<u32> { for _ in 0..256 { if p == 0 { return None; } let d = mem.u32(p + 8); if mem.i16(d + 10) == ty { return Some(d); } p = mem.u32(p); } None }
/// the set-up stream 0x469210 would play for `o`: its command count, None where 0x469210 finds nothing
fn commands(mem: &Mem, o: u32) -> Option<u16> {
    let again = mem.u16(o + 0x14e) & 0x4000 != 0;
    let find = |alt: u32, ty: i16| entry(mem, if again && mem.u32(o + alt) != 0 { mem.u32(o + alt) } else { mem.u32(o + 0x98) }, ty);
    find(0x170, 0xd)?;
    let s = mem.u32(mem.u32(find(0x174, 1)? + 0x18) + 0xc);
    (s != 0).then(|| mem.u16(s + 2))
}

/// REGRANWICH_DIAG_OBJSEEN=<file> (diagnostic): per step every object whose centre is in the wide picture: `<step> <A listed by the game | F far object | - neither> <object> ...`
fn seen_log() -> Option<&'static std::sync::Mutex<std::io::BufWriter<std::fs::File>>> {
    static L: std::sync::OnceLock<Option<std::sync::Mutex<std::io::BufWriter<std::fs::File>>>> = std::sync::OnceLock::new();
    L.get_or_init(|| std::env::var("REGRANWICH_DIAG_OBJSEEN").ok().map(|p| std::sync::Mutex::new(std::io::BufWriter::new(std::fs::File::create(p).expect("object log"))))).as_ref()
}
/// the game draws `o` (0x465af0's entry, from 0x465130): only for the log
pub fn drew(o: u32) { if seen_log().is_some() && !quiet() { DREW.with(|d| { d.borrow_mut().insert(o); }); } }
thread_local! { static DREW: RefCell<BTreeSet<u32>> = const { RefCell::new(BTreeSet::new()) }; }
thread_local! { static SEEN: RefCell<Vec<(u32, char)>> = const { RefCell::new(Vec::new()) }; }
thread_local! { static NEAR: RefCell<BTreeSet<u32>> = const { RefCell::new(BTreeSet::new()) }; }
thread_local! { static BEHIND: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
thread_local! { static EDGES: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) }; }
/// a sphere against a view whose half width and half height per unit of depth are TAN: wider than any picture (16:9 1.07, 21:9 1.4)
fn in_view(p: [i32; 3], r: i32) -> bool {
    const TAN: [f64; 2] = [1.5, 0.9];
    let (z, r) = (p[2] as f64, r as f64);
    z + r > 0.0 && (0..2).all(|i| ((p[i] as f64).abs() - TAN[i] * z) / (1.0 + TAN[i] * TAN[i]).sqrt() <= r)
}

/// Does one of the points `from`..`to` of the copy's point buffer lie beside or behind the camera (view depth >= 0)?
fn reaches_behind(mem: &Mem, from: i32, to: i32) -> bool { let b = mem.u32(0x4d0414); (from..to).any(|i| mem.f32(b + 16 * i as u32 + 8) >= 0.0) }

/// How far out the far objects are drawn, in quarters of an object's own distance: 4 * FAR where the PC keeps up, down to 4 (none beyond the game's own).
static REACH: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(4 * FAR);
/// The work of a step in ms (played, never in a replay). A game step has 33.3 ms; in a level full of things a small PC needed 33 to 58 with all of them (VICA01, 2026-12-26). So
/// they come nearer a little at a time while the steps get long, and go out again when there is room; the fade by distance covers it.
pub fn pace(ms: f64) {
    thread_local! { static P: std::cell::Cell<Pacer> = const { std::cell::Cell::new(Pacer { mean: 0.0, wait: 0, hold: 0, reach: 4 * FAR }) }; }
    if !on() { return; }
    // REGRANWICH_DIAG_SLOW=<times> (test): this PC as one that needs so much longer; every change is logged
    static SLOW: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new(); let slow = *SLOW.get_or_init(|| std::env::var("REGRANWICH_DIAG_SLOW").ok().and_then(|v| v.parse().ok()));
    let ms = ms * slow.unwrap_or(1.0);
    P.with(|p| { let mut q = p.get(); if q.step(ms) { REACH.store(q.reach, Relaxed); if slow.is_some() { eprintln!("far objects: reach {} of {} (steps of {:.1} ms) at step {}", q.reach, 4 * FAR, q.mean, crate::calllog::step_now().unwrap_or(0)); } } p.set(q); });
}
#[derive(Clone, Copy)]
/// `hold`: steps until they may go out again after they came nearer, so that nothing comes and goes in quick turns
struct Pacer { mean: f64, wait: u32, hold: u32, reach: i64 }
impl Pacer {
    fn step(&mut self, ms: f64) -> bool {
        self.mean += (ms.min(100.0) - self.mean) * 0.15; self.wait = self.wait.saturating_sub(1); self.hold = self.hold.saturating_sub(1);
        if self.wait > 0 { return false; }
        let r = if self.mean > 25.0 { self.reach - 1 } else if self.mean < 18.0 && self.hold == 0 { self.reach + 1 } else { self.reach }.clamp(4, 4 * FAR);
        if r == self.reach { return false; }
        if r < self.reach { self.wait = 4; self.hold = 150; } else { self.wait = 45; } self.reach = r; true
    }
}

fn edge_log(mem: &Mem, list: &[u32]) {
    static L: std::sync::OnceLock<Option<std::sync::Mutex<std::fs::File>>> = std::sync::OnceLock::new();
    let Some(f) = L.get_or_init(|| std::env::var("REGRANWICH_DIAG_EDGELOG").ok().map(|p| std::sync::Mutex::new(std::fs::File::create(p).expect("edge log")))) else { return };
    thread_local! { static OLD: RefCell<BTreeSet<u32>> = const { RefCell::new(BTreeSet::new()) }; }
    let now: BTreeSet<u32> = list.iter().copied().filter(|&o| mem.i32(o + 0x50) <= 0).collect(); let act = active(mem);
    let step = crate::calllog::step_now().unwrap_or(0); let mut f = f.lock().unwrap(); use std::io::Write;
    let show = |v: Vec<u32>| v.iter().map(|&o| format!(" {o:x}:{},{},{}:{}", mem.i16(o + 0xfc), mem.i16(o + 0xfe), mem.i16(o + 0x100), if mem.u32(o + 0x9c) != 0 { "pose" } else { "none" })).collect::<String>();
    if !now.is_empty() { let _ = writeln!(f, "{step} edge{}", show(now.iter().copied().collect())); }
    let w: Vec<u32> = OLD.with(|o| o.replace(now)).into_iter().filter(|o| act.contains(o)).collect();
    if !w.is_empty() { let _ = writeln!(f, "{step} wake{}", show(w)); }
}

pub fn run(real: &Mem, host: &mut dyn sim::OutsideB) {
    let t = std::time::Instant::now();
    let list = ST.with(|s| std::mem::take(&mut s.borrow_mut().now));
    if list.is_empty() && !beyond() { return; }
    // the copy is kept from step to step and only the pages written since are taken over: a clone of the whole memory's page pointers cost
    // most of what Modern costs over Original (1.7 of 2.4 ms a step here, about 19 ms on a small PC; 2026-12-25)
    let mut m = match ST.with(|s| s.borrow_mut().copy.take()) { Some(mut c) => if c.refresh_from(real) { c } else { real.clone() }, None => real.clone() };
    let mem = &mut m; let ctx = sim::Sim::default();
    // in view? The list builder's own camera transform (0x45eee0: 0x401de0, 0x402b60, 0x401fa0). It changes the transform state, so the copy
    // is refreshed once more afterwards
    let list: Vec<u32> = {
        let c = &mut *mem; let rec = c.u32(0x639a00); let v = rec + 0x20; let pl = c.u8(0x4d5928) as u32;
        let eye: [i32; 3] = std::array::from_fn(|i| c.i32(0x4d5124 + pl * 0x2c0 + 4 * i as u32));
        let cam = c.u32(0x4d5120 + pl * 0x2c0);
        QUIET.store(true, Relaxed); NEAR.with(|n| n.borrow_mut().clear());
        sim::gen::f_00406270(c, &ctx, host, cam); sim::gen::f_00403170(c, &ctx, host, 0x639d40); sim::gen::f_00403150(c, &ctx, host, 0x639d54); sim::gen::f_00403240(c, &ctx, host, 0x639d54);
        let l = list.into_iter().filter(|&o| {
            for i in 0..3 { let d = c.i16(o + 0xfc + 2 * i) as i32 - eye[i as usize]; c.set_i16(v + 2 * i, d as i16); }
            sim::gen::f_00401de0(c, &ctx, host, v); sim::gen::f_00402b60(c, &ctx, host); sim::gen::f_00401fa0(c, &ctx, host, v);
            let p = [c.i16(v), c.i16(v + 2), c.i16(v + 4)].map(i32::from);
            // near enough that a part of it could lie behind the camera (its own radius +0x4a is 0 for some): looked at when it is drawn
            if p[2] < 5000 { NEAR.with(|n| { n.borrow_mut().insert(o); }); }
            in_view(p, c.u16(o + 0x4a) as i32)
        }).collect();
        if let Some(f) = seen_log() {
            use std::io::Write; let mut f = f.lock().unwrap(); let drew = DREW.with(|d| std::mem::take(&mut *d.borrow_mut())); let step = crate::calllog::step_now().unwrap_or(0); let rooms = 0x4d56a0 + pl * 0x140;
            for (o, how) in SEEN.with(|s| std::mem::take(&mut *s.borrow_mut())) {
                for i in 0..3 { let d = c.i16(o + 0xfc + 2 * i) as i32 - eye[i as usize]; c.set_i16(v + 2 * i, d as i16); }
                sim::gen::f_00401de0(c, &ctx, host, v); sim::gen::f_00402b60(c, &ctx, host); sim::gen::f_00401fa0(c, &ctx, host, v);
                let q = [c.i16(v) as i32, c.i16(v + 2) as i32, c.i16(v + 4) as i32];
                if q[2] < 200 || q[0].abs() * 1000 > q[2] * 1067 || q[1].abs() * 10 > q[2] * 6 { continue; }
                let d = octagonal(std::array::from_fn(|i| real.i16(o + 0xfc + 2 * i as u32) as i32 - eye[i]));
                let vis = (0..16).any(|k| real.u16(rooms + 20 * k) == real.u8(o + 0x32) as u16);
                let _ = writeln!(f, "{step} {how} {o:x} type {} model {:x} at {},{},{} view {} {} {} r {} dist {d} own {} sleep {} flags {:x} f24 {:x} f4 {:x} f10 {:x} fc {:x} f28 {:x} parent {:x} nodes {} seq {} room {} {} {} level {} limits {} {} parts {}",
                    real.u8(o + 0x31), real.i16(o + 0x14c), real.i16(o + 0xfc), real.i16(o + 0xfe), real.i16(o + 0x100), q[0], q[1], q[2], real.u16(o + 0x4a), real.u16(o + 0x76), real.i32(o + 0x50), real.u16(o + 0x6e),
                    real.u8(o + 0x24), real.u8(o + 4), real.u32(o + 0x10), real.u32(o + 0xc), real.u32(o + 0x28), real.u32(o + 0x118), (real.u32(o + 0x9c) != 0) as u8, (real.u32(o + 0x98) != 0) as u8, real.u8(o + 0x32), if vis { "seen" } else { "unseen" }, if drew.contains(&o) { "drawn" } else { "not" }, real.u8(o + 0x120), real.u8(o + 0x121), real.u8(o + 0x122), { let (mut p, mut t) = (real.u32(o + 0x9c), String::new()); while p != 0 && t.len() < 1200 { t += &{ let (h, x) = (real.u32(p + 12), real.u32(p + 8)); let g = |a: u32| if a == 0 { 0 } else { real.u32(a) }; format!("{:x}/{h:x}[{:x} {}]@{x:x}[{}],", real.u16(p + 6), g(h), if h == 0 { 0 } else { g(h + 4) }, if x == 0 { String::new() } else { (0..19).map(|i| format!("{:x} ", g(x + 4 * i))).collect() }) }; p = real.u32(p); } t });
            }
        }
        QUIET.store(false, Relaxed);
        l
    };
    if !mem.refresh_from(real) { *mem = real.clone(); }
    // REGRANWICH_DIAG_FARCHECK=1 (diagnostic): nothing of the view test is left in the copy
    if crate::env_set!("REGRANWICH_DIAG_FARCHECK") {
        // =plant: one byte is changed first, so the check must stop the run (its own test)
        if std::env::var("REGRANWICH_DIAG_FARCHECK").as_deref() == Ok("plant") { let a = 0x63_9d40; mem.set_u8(a, mem.u8(a) ^ 1); }
        for (r, k) in mem.regions().iter().zip(real.regions()) {
            if r.1 == k.1 { continue; }   // pages still shared count as equal unread, so this costs little (226 ms a step before)
            let (a, b) = (r.1.to_vec(), k.1.to_vec());
            if let Some(i) = (0..a.len()).find(|&i| a[i] != b[i]) { panic!("far objects: the view test left a change at {:#x} (region {:#x}, {} bytes)", r.0 as usize + i, r.0, a.len()); }
        }
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0); let n = N.fetch_add(1, Relaxed) + 1;
        if n % 100 == 0 { eprintln!("far objects check: {n} view tests left nothing behind"); }
    }
    let t0 = t.elapsed();
    if list.iter().any(|&o| mem.u32(o + 0x9c) == 0) {
        // the private nodes as the last set-up left them, without what drawing them changed
        ST.with(|s| { let mut s = s.borrow_mut(); let n = s.nodes.get_or_insert_with(|| a2m_gen_runtime::pages::Pages::zeroed((SLOTS * SLICE * NODE) as usize));
            match mem.regions().iter().position(|r| r.0 == NODES) { Some(i) => assert!(mem.refresh_region(i, n)), None => mem.push_region(NODES, n.clone()) } });
    }
    let rec = mem.u32(0x639a00); let view = rec + 0x44;
    mem.set_u8(0x4d0408, 0); mem.set_f32(0x488400, 1.0); mem.set_i32(0x488404, 0xff);
    // only the far objects' own polygons in the copy's lists
    let l = mem.u32(mem.u32(0x4d1e78));
    for i in 0..TEX * 4 { if mem.u32(l + 4 * i) != 0 { mem.set_u32(l + 4 * i, 0); } }
    for i in 0..TEX { for a in [0x637f80, 0x6377a0] { if mem.u16(a + 2 * i) != 0 { mem.set_u16(a + 2 * i, 0); } } }
    mem.set_i32(0x4d041c, mem.i32(0x4d041c).max(POINTS));
    let _ = sim::kinds::indirect(mem, &ctx, host, 0x4d033c, &[]);
    let (mut drawn, mut posed, mut refused, mut edges, mut levels) = (0, 0, 0, 0u64, 0u64);
    let mut show = Vec::with_capacity(list.len());
    // REGRANWICH_DIAG_EDGELOG=<file> (diagnostic): `<step> edge <objects in view>`; `<step> wake <those of the last step the builder now lists>`
    if EDGE.load(Relaxed) { edge_log(real, &list); }
    for o in list {
        NOW.set(o);
        if mem.u32(o + 0x9c) != 0 { show.push(o); continue; }
        let w = words(mem, o);
        let kept = ST.with(|s| match s.borrow().poses.get(&o) { Some(None) => Some(None), Some(Some(p)) if p.before == w => Some(Some(p.after.clone())), _ => None });
        match kept {
            Some(None) => { refused += 1; continue; }
            Some(Some(a)) => { for (i, x) in a.iter().enumerate() { if !matches!(i, 0 | 9 | 0x14) { mem.set_u32(o + 4 * i as u32, *x); } } show.push(o); continue; }
            None => {}
        }
        let k = ST.with(|s| { let mut s = s.borrow_mut(); let n = s.slot.len() as u32; *s.slot.entry(o).or_insert(n) });
        let can = k < SLOTS && commands(mem, o).is_some_and(|c| c > 0 && c <= MAX_CMDS);
        if can {
            let base = NODES + k * SLICE * NODE;
            for i in 0..SLICE { mem.set_u16(base + i * NODE + 4, 1); }
            mem.set_u32(0x4d2484, base); mem.set_i16(0x4d2488, SLICE as i16);
            mem.set_u32(o + 0x88, 0);   // 0x468280 marks the object behind it
            sim::gen::f_00469210(mem, &ctx, host, o as i32, rec + 0x13c);
            if mem.u32(o + 0x9c) != 0 { first_step(mem, &ctx, host, o, rec + 0x13c); }
        }
        let ok = can && mem.u32(o + 0x9c) != 0;
        let p = ok.then(|| Pose { before: w, after: words(mem, o) });
        ST.with(|s| s.borrow_mut().poses.insert(o, p));
        if ok { posed += 1; show.push(o); } else { refused += 1; }
    }
    if posed > 0 { let n = mem.regions().iter().find(|r| r.0 == NODES).map(|r| r.1.clone()); ST.with(|s| s.borrow_mut().nodes = n); }
    let t1 = t.elapsed();
    // the rooms the game's own search misses, with the room pass's transform as 0x465710 sets it
    if beyond() {
        let have = room_list(mem, 0x4d56a0); let first = have.first().map_or(0, |&r| crate::rooms::entry(mem, r)); let mut more = vec![];
        if first != 0 {
            sim::gen::f_00405820(mem, &ctx, host, mem.u32(first + 8), view, view + 0x20); sim::gen::f_00404c30(mem, &ctx, host, view);
            more = crate::rooms::missing(mem, &have);
            for &r in &more { if mem.i32(0x4d041c) > POINTS_END - 6000 { break; } NOW.set(r as u32); let _ = sim::gen::f_00406840(mem, &ctx, host, crate::rooms::node(mem, r) as i32, mem.u16(rec + 0x10), mem.u16(rec + 0xe)); drawn += 1; }
            if !more.is_empty() { let _ = sim::kinds::indirect(mem, &ctx, host, 0x4d033c, &[]); }
        }
        BEYOND.with(|b| { let mut b = b.borrow_mut(); if *b != more && crate::env_set!("REGRANWICH_DIAG_ROOMS") { eprintln!("rooms: step {:?} the game's {have:?}, beyond them {more:?}", crate::calllog::step_now()); } *b = more; });
    }
    // the sky of a room that has just come into view, as 0x465130 draws it; first, since everything else is in front
    for o in DOMES.with(|d| std::mem::take(&mut *d.borrow_mut())) {
        // the sky has a focal length of its own, and with 2 in 0x4d03a8 each change of it gives OpenGL the projection again (0x424ae0), which depends on the window alone
        NOW.set(o); mem.set_u32(rec, o); let gl = mem.u32(0x4d03a8); mem.set_u32(0x4d03a8, 0);
        sim::gen::f_00465710(mem, &ctx, host, mem.u32(o + 0x9c), rec, view); mem.set_u32(0x4d03a8, gl); drawn += 1;
    }
    for o in show {
        NOW.set(o);
        // REGRANWICH_DIAG_FARSTOP=<step> (test): the first object drawn from that step on runs into something that was never written
        if crate::env_set!("REGRANWICH_DIAG_FARSTOP") && crate::calllog::step_now() == std::env::var("REGRANWICH_DIAG_FARSTOP").ok().and_then(|v| v.parse().ok()) { sim::OutsideB::gl_call(&mut sim::stub_host::StubHost, mem, 0x4d1b90, &[]); }
        if mem.i32(0x4d041c) > POINTS_END { break; }
        let awake = mem.u8(o + 0x24) & 4 == 0;
        if !near_set(mem, &ctx, host, o, rec + 0x13c) { continue; }
        if awake { levels += 1; } else if mem.i32(o + 0x50) > 0 { mem.set_u16(o + 0x76, (mem.u16(o + 0x76) as i64 * FAR).min(0xffff) as u16); } else { edges += 1; }   // also its draw distance (0x465af0)
        mem.set_u8(o + 0x124, 0); mem.set_u32(o + 0x28, mem.u32(o + 0x28) & !0x1000);
        mem.set_u32(rec, o);
        let _ = sim::kinds::call_addr(mem, &ctx, host, mem.u32(0x4d0440), &[]);
        // One the game leaves asleep is not drawn when it reaches behind the camera: 0x408990 gives such a point a fixed scale, which bends what it belongs to across
        // the picture, and the near cut only helps the rooms' polygons. A polygon is put in front of its list, so the old heads undo it.
        let before = (!awake && NEAR.with(|n| n.borrow().contains(&o))).then(|| (mem.i32(0x4d041c), (0..TEX * 4).map(|i| mem.u32(l + 4 * i)).collect::<Vec<u32>>()));
        if sim::gen::f_00469aa0(mem, &ctx, host, rec, view) != 0 {
            mem.set_i16(rec + 10, mem.u8(o + 0x33) as i8 as i16);
            sim::gen::f_00465af0(mem, &ctx, host, o as i32, mem.u32(o + 0x9c), rec as i32);
            let _ = sim::kinds::indirect(mem, &ctx, host, 0x4d033c, &[]);
            if let Some((n, heads)) = before { if reaches_behind(mem, n, mem.i32(0x4d041c)) { for (i, h) in heads.into_iter().enumerate() { if mem.u32(l + 4 * i as u32) != h { mem.set_u32(l + 4 * i as u32, h); } } BEHIND.with(|b| b.set(b.get() + 1)); continue; } }
            drawn += 1;
        }
    }
    if drawn > 0 { let v = (0..TEX * 4).map(|i| mem.u32(l + 4 * i)).collect(); ST.with(|s| s.borrow_mut().lists = v); STAGE.store(1, Relaxed); }
    ST.with(|s| s.borrow_mut().copy = Some(m));
    EDGES.with(|e| { let (n, m) = e.get(); e.set((n + edges, m.max(edges))); });
    ST.with(|s| {
        let mut s = s.borrow_mut(); s.steps += 1; s.drawn += drawn; s.posed += posed; s.refused += refused; s.levels += levels; s.max = s.max.max(drawn as usize); s.us += t.elapsed().as_micros() as u64;
        for (i, d) in [t0, t1 - t0, t.elapsed() - t1].iter().enumerate() { s.t[i] += d.as_micros() as u64; }
        if s.steps % 300 == 0 && EDGE.load(Relaxed) { let (n, m) = EDGES.with(|e| e.get()); eprintln!("edge objects: {n} drawn in {} steps, most in a step {m}; {} left out, they reach behind the camera", s.steps, BEHIND.with(|b| b.get())); }
        if s.steps % 300 == 0 && crate::renderthread::census() { eprintln!("far objects: {} steps, {} drawn (most in a step {}), {} posed new, {} without a pose, {} awake with their near meshes, {} never flushed, {} us per step (copy {}, poses {}, drawing {})", s.steps, s.drawn, s.max, s.posed, s.refused, s.levels, s.lost, s.us / s.steps, s.t[0] / s.steps, s.t[1] / s.steps, s.t[2] / s.steps); }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    /// the stage is one for the whole program: its tests one after the other
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    #[test]
    fn settings_and_distance() {
        assert_eq!((from_env(None, "modern"), from_env(None, "original"), from_env(Some("ON"), "original")), (Ok(true), Ok(false), Ok(true)));
        assert!(from_env(Some("x"), "modern").is_err());
        assert_eq!(octagonal([-100, 40, 20]), 115);
        assert!(in_view([1000, 0, 1000], 0) && !in_view([1600, 0, 1000], 0) && in_view([1600, 0, 1000], 100) && !in_view([0, 0, -500], 400) && !in_view([0, 1000, 1000], 10));
    }
    #[test]
    fn a_slow_pc_gets_them_nearer_and_a_fast_one_all() {
        let mut p = Pacer { mean: 0.0, wait: 0, hold: 0, reach: 4 * FAR }; for _ in 0..500 { assert!(!p.step(12.0)); } assert_eq!(p.reach, 4 * FAR);
        for _ in 0..100 { p.step(40.0); } assert_eq!(p.reach, 4); for _ in 0..100 { p.step(22.0); } assert_eq!(p.reach, 4, "no to and fro in between");
        for _ in 0..1100 { p.step(10.0); } assert_eq!(p.reach, 4 * FAR); p.step(5000.0); assert!(p.reach >= 4 * FAR - 1, "one long step (a level load) changes little");
    }
    #[test]
    fn a_stop_leaves_the_object_out_and_then_the_level() {
        let _g = ONE.lock().unwrap();
        level_loaded(); let hit = |o| guarded("built", || { NOW.set(o); STAGE.store(1, Relaxed); QUIET.store(true, Relaxed); panic!("host not implemented (test)") }); let bad = || BAD.with(|b| b.borrow().len());
        guarded("built", || NOW.set(0x5000)); assert_eq!(bad(), 0);
        hit(0x5000); hit(0x5000); assert_eq!((bad(), quiet()), (1, false));
        for o in [0x5100, 0x5200, 0x5300] { hit(o); } assert!(bad() >= STOPS); level_loaded(); assert_eq!(bad(), 0);
        hit(0); assert!(bad() >= STOPS, "not inside an object: off for the level"); level_loaded();
    }
    #[test]
    fn solid_first_then_see_through_once_a_frame() {
        let _g = ONE.lock().unwrap();
        assert!(!see_through(0, 5, false) && !see_through(1, 5, false) && see_through(0, 5, true) && see_through(2, 5, false) && see_through(3, 0, false) && !see_through(1, 0, true));
        STAGE.store(0, Relaxed); assert_eq!((due(0x4100), due(0x100)), (None, None), "nothing built");
        STAGE.store(1, Relaxed); assert_eq!(due(0x100), None, "not before the frame's first clear");
        assert_eq!((due(0x4100), due(0x100), due(0x100), due(0x4100)), (Some(false), Some(true), None, None));
    }
    #[test]
    fn an_empty_level_is_noticed() {
        sim::init_runtime();
        let mut m = Mem::default(); m.push_region(0x1000, a2m_gen_runtime::pages::Pages::zeroed(0x1000));
        let (o, a, b) = (0x1000, 0x1800, 0x1900);
        m.set_u8(o + 0x31, 14); m.set_u8(o + 0x120, 1);
        assert!(!emptied(&m, o), "no parts at all");
        m.set_u32(o + 0x9c, a); m.set_u32(a, b); m.set_u16(a + 6, 8); m.set_u16(b + 6, 0x8008);
        assert!(emptied(&m, o));
        // a part with a mesh, but its matrix is zero: not drawn either
        let (x, h) = (0x1a00, 0x1b00); m.set_u16(b + 6, 4); m.set_u32(b + 8, x); m.set_u32(b + 12, h); m.set_u32(h, 0x1c00); m.set_u32(h + 4, 6); assert!(emptied(&m, o));
        m.set_u32(x + 4, 0x1000); assert!(!emptied(&m, o), "one part shows"); m.set_u32(h + 4, 0); assert!(emptied(&m, o)); m.set_u16(b + 6, 8);
        m.set_u8(o + 0x120, 0); assert!(!emptied(&m, o), "near already: hidden on purpose"); m.set_u8(o + 0x120, 2);
        m.set_u8(o + 0x24, 4); assert!(!emptied(&m, o), "asleep"); m.set_u8(o + 0x24, 0); assert!(emptied(&m, o));
    }
    #[test]
    fn a_room_that_comes_into_view_brings_its_things() {
        sim::init_runtime();
        let mut m = Mem::default(); m.push_region(0x1000, a2m_gen_runtime::pages::Pages::zeroed(0x1000)); let o = 0x1000; let (old, new) = ([1u16], [2u16, 1]);
        m.set_u8(o + 0x31, 14); m.set_u16(o + 0x6e, 3); m.set_u8(o + 0x24, 4); m.set_u32(o + 0x98, 1); m.set_u16(o + 0x76, 1000); m.set_u8(o + 0x32, 2); m.set_i16(o + 0xfc, 900);
        let is = |m: &Mem| late(m, o, [0; 3], &old, &new); assert_eq!(is(&m), Some(false));
        assert_eq!(late(&m, o, [0; 3], &new, &new), None, "seen before"); assert_eq!(late(&m, o, [-200, 0, 0], &old, &new), None, "out of reach");
        for (at, v) in [(0x24u32, 0u8), (0x32, 1), (0x6e, 2), (0x6e, 0x23), (0x50, 5), (0x31, 16), (0x118, 1), (0x124, 1), (0x29, 0x10)] { let mut m = m.clone(); m.set_u8(o + at, v); assert_eq!(is(&m), None, "{at:#x}"); }
        // the sky: far away, with parts, and marked as one
        m.set_u8(o + 0x31, 9); m.set_i16(o + 0xfc, 30_000); assert_eq!(is(&m), None); m.set_u32(o + 0xc, 0x2000000); assert_eq!(is(&m), None); m.set_u32(o + 0x9c, 1); assert_eq!(is(&m), Some(true));
        // the list of rooms ends at 0xffff
        for (k, r) in [3u16, 5, 0xffff, 7].into_iter().enumerate() { m.set_u16(0x1800 + 20 * k as u32, r); } assert_eq!(room_list(&m, 0x1800), [3, 5]);
    }
    #[test]
    fn what_was_smashed_is_not_shown_whole() {
        sim::init_runtime();
        let mut m = Mem::default(); m.push_region(0x1000, a2m_gen_runtime::pages::Pages::zeroed(0x1000)); let o = 0x1000; let last = |k| MOVES.with(|m| { m.borrow_mut().clear(); if let Some(k) = k { m.borrow_mut().insert(o, k); } });
        for (k, r) in [(None, false), (Some(0xd7), false), (Some(0xd9), false), (Some(0xeb), true)] { last(k); assert_eq!(over(&m, o), r, "{k:?}"); }
        m.set_u32(o + 0x9c, 1); assert!(!over(&m, o), "it still has its parts"); last(None);
    }
    #[test]
    fn what_was_taken_in_an_earlier_visit_is_not_shown() {
        sim::init_runtime();
        let mut m = Mem::default(); m.push_region(0x1000, a2m_gen_runtime::pages::Pages::zeroed(0x1000)); m.add(0x639b30, vec![0u8; 4]); m.set_u32(0x639b30, 0x1400); let o = 0x1000;
        m.set_u8(o + 0x10, 4); m.set_i16(o + 0x48, 0x12b); assert!(!taken(&m, o)); m.set_u8(0x1400 + 500 + 0x25, 1 << 3); assert!(taken(&m, o) && over(&m, o), "its bit is set");
        m.set_u8(o + 0x10, 0); assert!(!taken(&m, o), "the game asks only for those with the mark"); m.set_u8(o + 0x10, 4);
        m.set_u32(o + 0x24, 0x8000); assert!(!taken(&m, o), "it woke before: its own state counts"); m.set_u32(o + 0x20, 0x2000); assert!(taken(&m, o), "on its way out");
        m.set_u32(o + 0x20, 0); m.set_u32(o + 0x24, 0); m.set_i16(o + 0x48, 0x700); assert!(!taken(&m, o), "beyond the list"); m.set_i16(o + 0x48, -1); assert!(!taken(&m, o));
        m.set_u8(o + 0xc, 0x40); assert!(taken(&m, o), "a path");
    }
    #[test]
    fn an_entry_is_found_by_its_kind() {
        sim::init_runtime();
        let mut m = Mem::default(); m.push_region(0x1000, a2m_gen_runtime::pages::Pages::zeroed(0x1000));
        for (i, k) in [1i16, 0xd, 0xd7].into_iter().enumerate() { let (p, d) = (0x1100 + 0x10 * i as u32, 0x1200 + 0x20 * i as u32); if i < 2 { m.set_u32(p, p + 0x10); } m.set_u32(p + 8, d); m.set_i16(d + 10, k); }
        assert_eq!((entry(&m, 0x1100, 0xd7), entry(&m, 0x1100, 0xd9), entry(&m, 0, 1)), (Some(0x1240), None, None));
    }
    #[test]
    fn only_sleepers_in_reach_are_wanted() {
        sim::init_runtime();
        let mut m = Mem::default(); m.push_region(0x1000, a2m_gen_runtime::pages::Pages::zeroed(0x1000));
        let o = 0x1000; let rooms = 0x1800;
        m.set_u8(o + 0x31, 14); m.set_u16(o + 0x6e, 3); m.set_i32(o + 0x50, 5); m.set_u8(o + 0x24, 4); m.set_u32(o + 0x98, 1); m.set_u16(o + 0x76, 1000);
        m.set_i16(o + 0xfc, 3999); m.set_u8(o + 0x32, 7); m.set_u16(rooms + 20 * 15, 7);
        assert!(wanted(&m, o, [0; 3], rooms, false, 4 * FAR, false));
        assert!(!wanted(&m, o, [-10, 0, 0], rooms, false, 4 * FAR, false));            // beyond FAR radii
        m.set_u16(rooms + 20 * 15, 8); assert!(!wanted(&m, o, [0; 3], rooms, false, 4 * FAR, false));   // its room is not in view
        m.set_u16(o + 0x6e, 2); assert!(wanted(&m, o, [0; 3], rooms, false, 4 * FAR, false));
        m.set_i32(o + 0x50, 0); assert!(!wanted(&m, o, [0; 3], rooms, false, 4 * FAR, false));          // not asleep for distance
        // at the edge: only with the setting, in its own distance, with the edge bits and without the "updated though hidden" ones
        assert!(!wanted(&m, o, [3000, 0, 0], rooms, true, 4 * FAR, false));
        m.set_u16(o + 0x6e, 2 | 8); assert!(wanted(&m, o, [3000, 0, 0], rooms, true, 4 * FAR, false) && !wanted(&m, o, [3000, 0, 0], rooms, false, 4 * FAR, false) && !wanted(&m, o, [2990, 0, 0], rooms, true, 4 * FAR, false));
        m.set_u16(o + 0x6e, 2 | 8 | 0x10); assert!(!wanted(&m, o, [3000, 0, 0], rooms, true, 4 * FAR, false));
        m.set_u16(o + 0x6e, 8); m.set_u8(o + 0x24, 0); assert!(!wanted(&m, o, [0; 3], rooms, true, 4 * FAR, false));   // awake
        // within its reach, but beyond the far clip
        { let mut m = m.clone(); m.set_u8(o + 0x24, 4); m.set_u16(o + 0x6e, 2); m.set_i32(o + 0x50, 5); m.set_u16(o + 0x76, 12000); m.set_i16(o + 0xfc, 32000); assert!(wanted(&m, o, [0; 3], rooms, false, 4 * FAR, false) && !wanted(&m, o, [-1000, 0, 0], rooms, false, 4 * FAR, false)); }
        // kept moving and hidden at the edge: drawn in the pose it has, and only then
        m.set_u8(o + 0x24, 4); m.set_u16(o + 0x6e, 2 | 8 | 0x10); m.set_u32(o + 0x9c, 0); let seen = |m: &Mem| wanted(m, o, [3000, 0, 0], rooms, true, 4 * FAR, true); assert!(!seen(&m));
        m.set_u32(o + 0x9c, 1); assert!(seen(&m)); m.set_u16(o + 0x6e, 2 | 8); assert!(!seen(&m)); m.set_u16(o + 0x6e, 2 | 8 | 0x10); m.set_i32(o + 0x50, 9); assert!(!seen(&m)); m.set_i32(o + 0x50, 0);
        m.set_u32(o + 0x28, 0x1000); assert!(!seen(&m)); m.set_u32(o + 0x28, 0);
    }
}
