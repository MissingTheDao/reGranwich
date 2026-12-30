//! smooth frames phase 2 capture (game thread, Modern live only): the per-tick address map wrapper output -> vertex key,
//! the per-frame key table glrender fills at each glVertex3fv, node world translations (jump test) and the world camera
//! record (cut test); handed to the render thread with each frame.
use crate::blendcore::VKey;
use crate::fasthash::{HashMap, HashSet};
use std::cell::RefCell;

thread_local! {
    static CAP: RefCell<Option<Cap>> = RefCell::new(None);
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CutLimits {
    pub jump: f64,
    pub hint: crate::cuthint::HintLimits,
}

impl Default for CutLimits {
    fn default() -> Self { CutLimits { jump: 2048.0, hint: crate::cuthint::HintLimits::default() } }
}

#[derive(Default, Debug, Clone)]
pub struct FrameKeys {
    pub keys: Vec<VKey>,
    /// room vertices: every room drawn this frame: pass -> (sky dome, view matrix 0x63bbe0 as its vertices used it)
    pub rooms: HashMap<u32, (bool, [f32; 12])>,
    /// distance fades: objects the game switched on (true) or off for distance this frame, by the root their vertices are keyed with
    pub switched: Vec<(u32, bool)>,
    /// far objects: roots that only changed between the game's own drawing and the far objects' (they were in view: no fade-in)
    pub known: Vec<u32>,
    /// near cut: key index -> the true view depth (>= 0) of a room vertex behind the camera
    pub behind: HashMap<u32, f32>,
    /// near cut: the polygons (three corners' ids, sorted) with a corner behind the camera that truly face it; and the corners it made on an edge
    /// between two others (vertex, and the edge's two)
    pub front: HashSet<[u64; 3]>,
    pub edges: Vec<(u32, u32, u32)>,
    /// near cut: the key index of a corner it made -> the polygon it belongs to (pass, its three corners' ids, sorted)
    pub part_of: HashMap<u32, (u32, [u64; 3])>,
    /// stiff parts: ids of the joint points (0x408d00: point byte +7 bit 0x80, the mean of two nodes' placements)
    pub joints: HashSet<u64>,
    /// characters: (object root, skeleton node) -> the view matrix 0x63bbe0 its points were placed with (0x409640), and for a joint
    /// point's id the key that placed it before, with that placement (the game keeps the mean of the two)
    pub limbs: HashMap<(u32, u32), [f32; 12]>,
    pub first: HashMap<u64, (VKey, [f32; 3])>,
    /// the world pass's camera record this frame (0x404c30: 3x3 i16 4.12 rotation, i32 translation; draw distance fade-in)
    pub cam: Option<[i32; 12]>,
    /// level loads so far (the loader 0x4347c0; draw distance fade-in's grace period)
    pub level: u32,
    /// the projection factor 0x639a74 this frame: the wrapper 0x408990 writes (x, y) x (-focal / z), z (draw distance fade-in)
    pub focal: f32,
    /// the fade factor the game drew this frame's world colours with (screen fade; 1 = no fade)
    pub fade: Option<f32>,
    pub jumped: HashSet<u32>,
    pub cut: bool,
    /// the camera-cut decision for (previous frame, this frame) (cuthint.rs); `Hint("no view")` when no view was built
    pub cut_why: Option<crate::cuthint::Cut>,
    /// the world camera's largest rotation-element change since the previous frame (0 when unknown)
    pub cam_rot: f64,
    /// camera lead: the camera turn stored for the next step (None: none, or no lead allowed in this step)
    pub lead: Option<crate::camlead::Stored>,
    /// camera lead: the last step's stored turn did not come (the camera is held, by a wall say): this step's is not shown
    pub lead_held: bool,
    /// keyed vertices refused this frame because their slot was rewritten after the wrapper (value check)
    pub stale: u32,
}

#[derive(Debug)]
struct Cap {
    lim: CutLimits,
    /// wrapper output address -> (key, the value the wrapper wrote there: x / y / z bits, set once it returned)
    addr: HashMap<u32, (Option<VKey>, Option<[u32; 3]>)>,
    /// keyed GL vertices whose value differs from the one their wrapper wrote (the slot was rewritten: never blended)
    stale: u32,
    keys: Vec<VKey>,
    /// pass -> (dome, matrix); None = two matrices in one pass (then its vertices are not placed)
    rooms: HashMap<u32, Option<(bool, [f32; 12])>>,
    /// distance fades: this frame's distance switches (object, on), and every object's root
    known: Vec<u32>,
    /// near cut: wrapper output address -> true view depth, and this frame's key indices behind the camera
    depth: HashMap<u32, f32>,
    behind: HashMap<u32, f32>,
    front: HashSet<[u64; 3]>,
    joints: HashSet<u64>,
    /// None = two matrices for one node in this frame (then its points are not placed)
    limbs: HashMap<(u32, u32), Option<[f32; 12]>>,
    first: HashMap<u64, (VKey, [f32; 3])>,
    limb_last: Option<((u32, u32), [f32; 12])>,
    switched: Vec<(u32, bool)>,
    roots: HashMap<u32, u32>,
    nodes_now: HashMap<u32, (u32, [i32; 3])>,
    nodes_prev: HashMap<u32, [i32; 3]>,
    cam_now: Option<[i32; 12]>,
    cam_prev: Option<[i32; 12]>,
    hint: crate::cuthint::CutHint,
    /// the window since the last view build: follow-camera flags, one-off writer, object camera (object, eased)
    win: (Option<u32>, Option<u32>, Option<(u32, bool)>),
    /// this frame's view build (its CamTick without the rotation)
    view: Option<crate::cuthint::CamTick>,
    /// camera lead: the turn the follow camera stored in this window, and the one that goes with this frame's view
    lead_win: Option<crate::camlead::Stored>,
    lead: Option<crate::camlead::Stored>,
}

pub fn enable(lim: CutLimits) {
    CAP.with(|cap| {
        *cap.borrow_mut() = Some(Cap {
            lim,
            addr: HashMap::default(),
            stale: 0,
            keys: Vec::new(),
            rooms: HashMap::default(),
            switched: Vec::new(),
            known: Vec::new(),
            depth: HashMap::default(),
            behind: HashMap::default(), front: HashSet::default(),
            joints: HashSet::default(),
            limbs: HashMap::default(), first: HashMap::default(), limb_last: None,
            roots: HashMap::default(),
            nodes_now: HashMap::default(),
            nodes_prev: HashMap::default(),
            cam_now: None,
            cam_prev: None,
            hint: crate::cuthint::CutHint::new(lim.hint),
            win: (None, None, None),
            view: None, lead_win: None, lead: None,
        });
    });
}

pub fn enabled() -> bool {
    CAP.with(|cap| cap.borrow().is_some())
}

/// `REGRANWICH_HFR_BLEND` = on | off overrides the preset: Modern on, Original off.
pub fn blend_from_env(v: Option<&str>, preset: &str) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()).as_deref() {
        None => Ok(preset == "modern"),
        Some("on" | "1") => Ok(true),
        Some("off" | "0") => Ok(false),
        Some(x) => Err(format!("REGRANWICH_HFR_BLEND={x}: on or off")),
    }
}

/// Whether the smooth frames blend uses the capture (set once at start; the capture may also run for diagnostics alone).
static BLEND_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn set_blend(blend: bool) { BLEND_ON.store(blend, std::sync::atomic::Ordering::Relaxed); }
pub fn blend_on() -> bool { BLEND_ON.load(std::sync::atomic::Ordering::Relaxed) }

/// The key pushed at table index `i` this frame (diagnostics).
pub fn key_at(i: u32) -> Option<VKey> { CAP.with(|cap| cap.borrow().as_ref().and_then(|c| c.keys.get(i as usize).copied())) }

pub fn hash(parts: &[u32]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for &part in parts {
        let bytes = part.to_le_bytes();
        for &byte in &bytes {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    hash
}

pub fn note(addr: u32, key: Option<VKey>) { with(|c| { c.addr.insert(addr, (key, None)); }); }

/// Stiff parts: the object point with this key id is a joint point.
pub fn joint(id: u64) { with(|c| { c.joints.insert(id); }); }

/// An object point is transformed (0x409640) with this matrix; `joint`: the slot it is averaged into and what is there (call before `note`).
pub fn limb(k: VKey, joint: Option<(u32, [f32; 3])>, m: [f32; 12]) {
    with(|c| {
        let n = (k.obj, k.node);
        if let Some((a, v)) = joint { if let Some((Some(p), _)) = c.addr.get(&a) { if p.class == 1 && p.obj == k.obj { let p = *p; c.first.insert(k.id, (p, v)); } } }
        if k.node == 0 || c.limb_last == Some((n, m)) { return; }
        c.limb_last = Some((n, m));
        let e = c.limbs.entry(n).or_insert(Some(m)); if e.is_some_and(|x| x.map(f32::to_bits) != m.map(f32::to_bits)) { *e = None; }
    });
}

/// The room vertex the wrapper is about to write at `addr` lies at view depth `z` >= 0, behind the camera.
pub fn depth(addr: u32, z: f32) { with(|c| { c.depth.insert(addr, z); }); }

/// The game is about to test whether a polygon faces the camera (0x41f080 / 0x41eee0: corners at these addresses, as stored). With a corner
/// behind the camera, does it in its true shape? None: no such corner, or one that is no room vertex.
pub fn faces(corners: &[(u32, [f32; 3])], focal: f32, second: bool) -> Option<bool> {
    if !corners.iter().any(|c| c.1[2] >= 0.0) || corners.iter().all(|c| c.1[2] >= 0.0) || corners.iter().any(|c| !(c.1[0].abs() < 1e30)) { return None; }
    CAP.with(|cap| {
        let mut cap = cap.borrow_mut(); let c = cap.as_mut()?;
        let mut v = Vec::with_capacity(4); let mut id = Vec::with_capacity(4);
        for (a, p) in corners {
            let (Some(k), _) = c.addr.get(a)? else { return None }; if k.class != 0 { return None; }
            id.push(k.id); v.push((*p, if p[2] >= 0.0 { Some(*c.depth.get(a)?) } else { None }));
        }
        let front = crate::nearcut::front(&v, focal, second);
        if front { for skip in 0..if id.len() == 4 { 4 } else { 1 } {
            let mut t: Vec<u64> = if id.len() == 4 { (0..4).filter(|&i| i != skip).map(|i| id[i]).collect() } else { id.clone() };
            t.sort_unstable(); c.front.insert([t[0], t[1], t[2]]);
        } }
        Some(front)
    })
}

/// The value the wrapper wrote at `addr` (read after it returned): a later GL vertex blends only if it still reads this.
pub fn written(addr: u32, v: [f32; 3]) {
    with(|c| {
        if let Some(e) = c.addr.get_mut(&addr) { e.1 = Some(v.map(f32::to_bits)); }
    });
}

/// glVertex3fv with pointer `ptr` reading `v`: if the address map has a key for it and the value is the one its wrapper
/// wrote, push the key onto this frame's table and return its index; else u32::MAX (a rewritten slot counts as stale)
pub fn vertex(ptr: u32, v: [f32; 3]) -> u32 {
    CAP.with(|cap| {
        let mut cap = cap.borrow_mut();
        let Some(c) = cap.as_mut() else { return u32::MAX };
        match c.addr.get(&ptr) {
            Some((Some(k), Some(w))) if *w == v.map(f32::to_bits) => { let k = *k; c.keys.push(k); let i = (c.keys.len() - 1) as u32; if v[2] >= 0.0 { if let Some(z) = c.depth.get(&ptr) { c.behind.insert(i, *z); } } i }
            Some((Some(_), _)) => { c.stale += 1; u32::MAX }
            _ => u32::MAX,
        }
    })
}

pub fn node(node: u32, obj: u32, pos: [i32; 3]) {
    CAP.with(|cap| {
        if let Some(ref mut c) = *cap.borrow_mut() {
            c.nodes_now.insert(node, (obj, pos));
        }
    });
}

static LEVELS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static FOCAL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The world pass's projection factor (0x639a74, read at its camera setup).
pub fn focal(f: f32) { FOCAL.store(f.to_bits(), std::sync::atomic::Ordering::Relaxed); }
thread_local! { static FADE: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) }; }
/// Screen fade, at 0x464c30's entry (0x465130: fade update 0x464ef0, then the cinema bars, then the world): the fade mode byte
/// 0x4d2740 and the darkness 0x4d4fc4 (0..0x1000).
pub fn fade(mode: u8, dark: i16) { FADE.with(|f| f.set(fade_factor(mode, dark))); }
/// What 0x464ef0 multiplied the light factors by; None in the fades through a colour (bit 0x40: 0x464c30 sets the factors anew).
pub fn fade_factor(mode: u8, dark: i16) -> Option<f32> {
    match mode & 0x7f { 0 => Some(1.0), m if m & 0x40 != 0 => None, _ => Some((0x1000 - dark as i32).clamp(0, 0x1000) as f32 / 4096.0) }
}
/// The factor that turns colours drawn at fade `b` into those between `a` and `b` (`alpha` 1 = `b`); 1 where nothing can be said
/// (a black frame `b` holds no colours to brighten).
pub fn fade_scale(a: Option<f32>, b: Option<f32>, alpha: f32) -> f32 {
    match (a, b) { (Some(a), Some(b)) if a != b && b > 0.0 => (a + (b - a) * alpha) / b, _ => 1.0 }
}
/// A level load began (the loader 0x4347c0).
pub fn level_loaded() { LEVELS.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }

/// Distance fades: the game switched `obj` on or off for distance.
pub fn switched(obj: u32, on: bool) { with(|c| c.switched.push((obj, on))); }
/// Far objects: `obj` was in view in the last step too, as a far object or as the game's own.
pub fn known(obj: u32) { with(|c| c.known.push(obj)); }
/// a level is loaded: its objects are new ones, also at an address an old one had
pub fn new_level() { with(|c| c.roots.clear()); }
pub fn root(obj: u32, root: u32) { with(|c| { c.roots.insert(obj, root); }); }
/// A room vertex is transformed (0x4095e0) with this matrix.
pub fn room(pass: u32, dome: bool, m: [f32; 12]) {
    with(|c| { let e = c.rooms.entry(pass).or_insert(Some((dome, m))); if e.is_some_and(|(_, x)| x.map(f32::to_bits) != m.map(f32::to_bits)) { *e = None; } });
}

pub fn camera(rec: [i32; 12]) {
    CAP.with(|cap| {
        if let Some(ref mut c) = *cap.borrow_mut() {
            c.cam_now = Some(rec);
        }
    });
}

/// The follow camera ran this window with these flags (camera +0xe0 at its entry).
pub fn cam_follow(flags: u32) { with(|c| { c.win.0 = Some(flags); }); }
/// The follow camera stored this turn for the next step.
pub fn cam_lead(l: Option<crate::camlead::Stored>) { with(|c| c.lead_win = l); }
/// A one-off eye writer ran this window (the first one is kept).
pub fn cam_oneoff(addr: u32) { with(|c| { c.win.1.get_or_insert(addr); }); }
/// The object camera ran this window with this camera object (eased: its driver's ease bit).
pub fn cam_object(obj: u32, eased: bool) { with(|c| { c.win.2 = Some((obj, eased)); }); }
/// The world view is built (0x406280) from the camera record: the window's events go with it, a new window starts.
pub fn view_build(step: u32, mode: u32, eye: [i32; 3], tgt: [i32; 3]) {
    with(|c| {
        let (follow_flags, oneoff, o) = std::mem::take(&mut c.win);
        c.lead = c.lead_win.take().filter(|_| oneoff.is_none() && o.is_none());
        c.view = Some(crate::cuthint::CamTick { step, mode, follow_flags, oneoff, obj: o.map(|x| x.0), obj_eased: o.is_some_and(|x| x.1), eye, tgt, rot: 0.0 });
    });
}
fn with(f: impl FnOnce(&mut Cap)) { CAP.with(|cap| if let Some(c) = cap.borrow_mut().as_mut() { f(c) }); }

pub fn take_frame() -> FrameKeys {
    CAP.with(|cap| {
        if let Some(ref mut c) = *cap.borrow_mut() {
            let mut jumped = HashSet::default();
            for (node, (obj, p)) in c.nodes_now.iter() {
                if let Some(q) = c.nodes_prev.get(node) {
                    let diff = p.iter().zip(q.iter()).map(|(a, b)| (*a as f64 - *b as f64)).map(|x| x * x);
                    let dist = diff.sum::<f64>().sqrt();
                    if dist > c.lim.jump {
                        jumped.insert(*obj);
                    }
                }
            }

            let rot = match (c.cam_now, c.cam_prev) {
                (Some(now), Some(prev)) => (0..9).fold(0.0f64, |m, i| m.max((now[i] as f64 - prev[i] as f64).abs() / 4096.0)),
                _ => 0.0,
            };
            // the camera-cut decision for this pair (no view built this frame: cut, the safe failure)
            let why = match c.view.take() {
                Some(mut t) => { t.rot = rot; c.hint.next(t) }
                None => crate::cuthint::Cut::Hint("no view".into()),
            };
            let cut = why != crate::cuthint::Cut::None;
            let keys = std::mem::take(&mut c.keys);
            c.nodes_prev = c.nodes_now.iter().map(|(&k, &(_, v))| (k, v)).collect();
            c.nodes_now.clear();
            let cam = c.cam_now;
            if let Some(now) = c.cam_now.take() { c.cam_prev = Some(now); }
            c.addr.clear(); c.depth.clear();

            let switched = std::mem::take(&mut c.switched).into_iter().filter_map(|(o, on)| c.roots.get(&o).map(|r| (*r, on))).collect();
            let known = std::mem::take(&mut c.known).into_iter().filter_map(|o| c.roots.get(&o).copied()).collect();
            FrameKeys {
                keys,
                switched,
                behind: std::mem::take(&mut c.behind), front: std::mem::take(&mut c.front), edges: Vec::new(), part_of: HashMap::default(),
                joints: std::mem::take(&mut c.joints),
                limbs: { c.limb_last = None; std::mem::take(&mut c.limbs).into_iter().filter_map(|(k, v)| v.map(|v| (k, v))).collect() },
                first: std::mem::take(&mut c.first),
                known,
                rooms: std::mem::take(&mut c.rooms).into_iter().filter_map(|(k, v)| v.map(|v| (k, v))).collect(),
                jumped,
                cut,
                cut_why: Some(why),
                cam_rot: rot,
                lead: c.lead.take().filter(|_| !cut),
                lead_held: false,
                stale: std::mem::take(&mut c.stale),
                cam,
                level: LEVELS.load(std::sync::atomic::Ordering::Relaxed),
                fade: FADE.with(|f| f.take()),
                focal: f32::from_bits(FOCAL.load(std::sync::atomic::Ordering::Relaxed)),
            }
        } else {
            FrameKeys::default()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooth_frames_by_preset() {
        let f = super::blend_from_env;
        assert_eq!([f(None, "modern"), f(None, "original"), f(Some("off"), "modern"), f(Some("ON"), "original")], [Ok(true), Ok(false), Ok(false), Ok(true)]);
        assert!(f(Some("maybe"), "modern").is_err());
    }
    #[test]
    fn fades() {
        let f = super::fade_factor; let s = super::fade_scale;
        assert_eq!((f(0, 0xe00), f(0x80, 0), f(2, 0x900), f(1, 0x1000), f(0x42, 0x100)), (Some(1.0), Some(1.0), Some(0.4375), Some(0.0), None));
        assert_eq!(s(Some(0.5), Some(0.25), 0.5), 1.5);      // half way: 0.375 = 0.25 x 1.5
        assert_eq!((s(Some(0.5), Some(0.25), 1.0), s(Some(0.5), Some(0.25), 0.0)), (1.0, 2.0));
        assert_eq!((s(Some(0.1), Some(0.0), 0.5), s(None, Some(0.5), 0.5)), (1.0, 1.0));
    }
    #[test]
    fn test_off() {
        std::thread::spawn(|| {
            assert_eq!(vertex(0x100, [0.0; 3]), u32::MAX);
            let keys = take_frame();
            assert_eq!(keys.keys.len(), 0);
            assert_eq!(keys.jumped.len(), 0);
            assert_eq!(keys.cut, false);
        }).join().unwrap();
    }

    #[test]
    fn test_note_vertex() {
        enable(CutLimits::default());
        let k = VKey { class: 0, pass: 0, id: 0, obj: 0, node: 0 };
        note(0x100, Some(k));
        // no written value yet, then a different value: stale; the written value: keyed
        assert_eq!(vertex(0x100, [1.0, 2.0, 3.0]), u32::MAX);
        written(0x100, [1.0, 2.0, 3.0]);
        assert_eq!(vertex(0x100, [1.0, 2.0, 4.0]), u32::MAX);
        assert_eq!(vertex(0x100, [1.0, 2.0, 3.0]), 0);
        assert_eq!(vertex(0x200, [1.0, 2.0, 3.0]), u32::MAX);
        note(0x100, None);
        assert_eq!(vertex(0x100, [1.0, 2.0, 3.0]), u32::MAX);
        let keys = take_frame();
        assert_eq!(keys.stale, 2);
        assert_eq!(keys.keys.len(), 1);
        assert_eq!(keys.keys[0], k);
    }

    #[test]
    fn test_addr_cleared() {
        enable(CutLimits::default());
        let k = VKey { class: 0, pass: 0, id: 0, obj: 0, node: 0 };
        note(0x100, Some(k));
        written(0x100, [0.0; 3]);
        assert_eq!(vertex(0x100, [0.0; 3]), 0);
        let f = take_frame();
        assert_eq!(f.stale, 0);
        assert_eq!(vertex(0x100, [0.0; 3]), u32::MAX);
    }

    #[test]
    fn test_jump() {
        enable(CutLimits::default());
        node(1, 7, [0, 0, 0]);
        let keys = take_frame();
        assert_eq!(keys.jumped.len(), 0);

        node(1, 7, [3000, 0, 0]);
        let keys = take_frame();
        assert_eq!(keys.jumped.len(), 1);
        assert_eq!(*keys.jumped.iter().next().unwrap(), 7);

        node(1, 7, [3100, 0, 0]);
        let keys = take_frame();
        assert_eq!(keys.jumped.len(), 0);
    }

    #[test]
    fn test_first_appearance_not_jumped() {
        enable(CutLimits::default());
        let keys = take_frame();
        assert_eq!(keys.jumped.len(), 0);

        node(5, 9, [100000, 0, 0]);
        let keys = take_frame();
        assert_eq!(keys.jumped.len(), 0);
    }

    #[test]
    fn test_camera_cut() {
        enable(CutLimits::default());
        let rec = [4096, 0, 0, 0, 4096, 0, 0, 0, 4096, 0, 0, 0];
        // frame 1: the first view -> "start"
        cam_follow(0x280); view_build(1, 0, [0; 3], [0; 3]); camera(rec);
        let k = take_frame();
        assert!(k.cut);
        // frame 2: a smooth follow-camera turn (rotation 0.27) -> no cut
        cam_follow(0x280); view_build(2, 0, [150, 0, 0], [0; 3]); camera([4096 - 1106, 0, 0, 0, 4096, 0, 0, 0, 4096, 0, 0, 0]);
        let k = take_frame();
        assert!(!k.cut, "{:?}", k.cut_why);
        assert!((k.cam_rot - 0.27).abs() < 0.001);
        // frame 3: flag 0x2000 with motion -> cut
        cam_follow(0x2280); view_build(3, 0, [900, 0, 0], [0; 3]); camera(rec);
        let k = take_frame();
        assert_eq!(k.cut_why, Some(crate::cuthint::Cut::Hint("flag 0x2000".into())));
        // frame 4: no view built -> cut
        let k = take_frame();
        assert_eq!(k.cut_why, Some(crate::cuthint::Cut::Hint("no view".into())));
    }
}
