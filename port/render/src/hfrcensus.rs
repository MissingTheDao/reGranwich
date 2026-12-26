//! REGRANWICH_DIAG_HFRCENSUS=1 (diagnostic only; smooth frames phase 2, the census before the blend, reads
//! only). The step hook notes every transform wrapper's output address with its key (last writer wins; the 2D
//! inserts and 0x4094a0 culled points write "none"); glrender reports every glVertex3fv pointer and every texture
//! upload / delete; at each swap the frame is compared with the previous one. Printed at the end: key uniqueness per
//! frame, matches by (pass, id) and by id alone, displacement histograms per class, cross-pass duplicates bit-equal,
//! frames whose root-room set changed, texture changes per frame, camera-record deltas. Reads memory only.

use std::collections::{BTreeMap, HashMap};

/// A vertex key: class (0 world, 1 object), the pass (root-room argument of the world pass) and an id hash.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Key { pub class: u8, pub pass: u32, pub id: u64 }

#[derive(Default)]
struct Census {
    on: bool,
    addr: HashMap<u32, Option<Key>>,
    frame: Vec<(Key, [f32; 3])>,
    prev: Vec<(Key, [f32; 3])>,
    passes: Vec<u32>, prev_passes: Vec<u32>,
    tex_changes: u32,
    cam_prev: Option<[i32; 12]>,
    cam_now: Option<[i32; 12]>,
    /// per object (0x469aa0's object): its world translation this tick and last tick; histogram of the per-tick change
    obj_pos: HashMap<u32, [i32; 3]>, obj_pos_prev: HashMap<u32, [i32; 3]>, obj_move: BTreeMap<u32, u64>,
    frames: u64, root_changes: u64,
    /// the object type / part of the last noted object point (for the duplicate log), per key id
    info_now: (u32, u32), info: HashMap<u64, (u32, u32)>, dup_by: BTreeMap<(u32, u32), u64>, dup_frames: BTreeMap<u64, u64>,
    /// camera outliers: (rotation x100, translation) of ticks with rotation > 0.07 or translation >= 256
    cam_out: Vec<(u64, u32, i64)>,
    keyed: u64, unkeyed: u64, dup_in_frame: u64,
    by_pass: [u64; 2], by_id: [u64; 2], unmatched: [u64; 2],
    cross_pass_pairs: u64, cross_pass_equal: u64,
    disp: [BTreeMap<u32, u64>; 2],
    tex_hist: BTreeMap<u32, u64>,
    cam_rot: BTreeMap<u32, u64>, cam_move: BTreeMap<u32, u64>,
}

thread_local! { static C: std::cell::RefCell<Census> = std::cell::RefCell::new(Census::default()); }

pub fn enable() { C.with(|c| c.borrow_mut().on = true); }
pub fn enabled() -> bool { C.with(|c| c.borrow().on) }

fn hash(parts: &[u32]) -> u64 { let mut h = 0xcbf2_9ce4_8422_2325u64; for p in parts { for b in p.to_le_bytes() { h ^= b as u64; h = h.wrapping_mul(0x0100_0000_01b3); } } h }

/// A wrapper's output vertex at `addr`: `key` None for vertices that never blend (culled points, 2D inserts).
/// The object type (+0x31) and model part of the next noted object point (duplicate log only).
pub fn note_info(ty: u32, part: u32) { C.with(|c| { let mut c = c.borrow_mut(); if c.on { c.info_now = (ty, part); } }); }

pub fn note(addr: u32, key: Option<(u8, u32, &[u32])>) {
    C.with(|c| {
        let mut c = c.borrow_mut();
        if !c.on { return; }
        let k = key.map(|(class, pass, id)| Key { class, pass, id: hash(id) });
        if let Some(k) = k { if k.class == 1 { let i = c.info_now; c.info.insert(k.id, i); } }
        if let Some(k) = k { if !c.passes.contains(&k.pass) { c.passes.push(k.pass); } }
        c.addr.insert(addr, k);
    });
}

/// A glVertex3fv: the pointer and the position it hands to GL.
pub fn vertex(ptr: u32, pos: [f32; 3]) {
    C.with(|c| {
        let mut c = c.borrow_mut();
        if !c.on { return; }
        match c.addr.get(&ptr).copied().flatten() {
            Some(k) => { c.keyed += 1; c.frame.push((k, pos)); }
            None => c.unkeyed += 1,
        }
    });
}

/// The world pass's camera record (0x404c30's argument when 0x465710 calls it): 9 i16 rotation + 3 i32 translation.
pub fn camera(rec: [i32; 12]) { C.with(|c| { let mut c = c.borrow_mut(); if c.on { c.cam_now = Some(rec); } }); }

/// An object's world transform translation (0x405820's record +0x14, when 0x469aa0 calls it).
pub fn object_pos(obj: u32, pos: [i32; 3]) { C.with(|c| { let mut c = c.borrow_mut(); if c.on { c.obj_pos.insert(obj, pos); } }); }

pub fn texture_change() { C.with(|c| { let mut c = c.borrow_mut(); if c.on { c.tex_changes += 1; } }); }

fn bucket(v: f32) -> u32 { if !v.is_finite() { return u32::MAX; } let v = v.abs(); if v < 1.0 { 0 } else { (v.log2().floor() as i32 + 1).max(0) as u32 } }

/// At a swap: compare this frame with the previous one; `cam` = the 0x639940 camera record (9 i16 rotation + 3 i32).
pub fn swap(_cam_at_swap: [i32; 12]) {
    C.with(|c| {
        let mut c = c.borrow_mut();
        if !c.on { return; }
        c.frames += 1;
        // key uniqueness within the frame (same key twice with different positions is a real duplicate)
        let mut seen: HashMap<Key, [f32; 3]> = HashMap::new();
        let frame = std::mem::take(&mut c.frame);
        let fno = c.frames;
        for (k, p) in &frame {
            if let Some(q) = seen.insert(*k, *p) {
                if q != *p {
                    c.dup_in_frame += 1;
                    let i = c.info.get(&k.id).copied().unwrap_or((u32::MAX, u32::MAX));
                    *c.dup_by.entry(i).or_insert(0) += 1;
                    *c.dup_frames.entry(fno).or_insert(0) += 1;
                }
            }
        }
        // cross-pass duplicates: the same (class, id) in two passes of this frame, positions bit-equal?
        let mut by_id: HashMap<(u8, u64), Vec<(u32, [f32; 3])>> = HashMap::new();
        for (k, p) in &frame { by_id.entry((k.class, k.id)).or_default().push((k.pass, *p)); }
        for v in by_id.values() {
            let passes: Vec<u32> = v.iter().map(|x| x.0).collect();
            if passes.iter().any(|p| *p != passes[0]) {
                c.cross_pass_pairs += 1;
                if v.iter().all(|x| x.1.map(f32::to_bits) == v[0].1.map(f32::to_bits)) { c.cross_pass_equal += 1; }
            }
        }
        // match against the previous frame: (pass, id) first, then id alone when unique in the previous frame
        let prev = std::mem::take(&mut c.prev);
        let mut pk: HashMap<Key, [f32; 3]> = HashMap::new();
        let mut pid: HashMap<(u8, u64), (u32, [f32; 3])> = HashMap::new();
        for (k, p) in &prev { pk.insert(*k, *p); let e = pid.entry((k.class, k.id)).or_insert((0, *p)); e.0 += 1; }
        if !prev.is_empty() {
            for (k, p) in &frame {
                let ci = k.class as usize;
                let q = if let Some(q) = pk.get(k) { c.by_pass[ci] += 1; Some(*q) }
                        else if let Some((1, q)) = pid.get(&(k.class, k.id)).copied() { c.by_id[ci] += 1; Some(q) }
                        else { c.unmatched[ci] += 1; None };
                if let Some(q) = q {
                    let d = ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt();
                    *c.disp[ci].entry(bucket(d)).or_insert(0) += 1;
                }
            }
        }
        c.prev = frame;
        let passes = std::mem::take(&mut c.passes);
        let (mut a, mut b) = (passes.clone(), c.prev_passes.clone()); a.sort(); b.sort();
        if !b.is_empty() && a != b { c.root_changes += 1; }
        c.prev_passes = passes;
        let t = c.tex_changes; *c.tex_hist.entry(t).or_insert(0) += 1; c.tex_changes = 0;
        let Some(cam) = c.cam_now.take() else { c.addr.clear(); return; };
        if let Some(p) = c.cam_prev {
            let rot = (0..9).map(|i| (cam[i] - p[i]).abs()).max().unwrap_or(0) as f32 / 4096.0;
            let mv = (((cam[9] - p[9]) as f64).powi(2) + ((cam[10] - p[10]) as f64).powi(2) + ((cam[11] - p[11]) as f64).powi(2)).sqrt() as f32;
            *c.cam_rot.entry((rot * 100.0) as u32).or_insert(0) += 1;   // max matrix element change, in 1/100
            if rot > 0.07 || mv >= 256.0 { let f = c.frames; c.cam_out.push((f, (rot * 100.0) as u32, mv as i64)); }
            *c.cam_move.entry(bucket(mv)).or_insert(0) += 1;           // translation change, log2 buckets
        }
        c.cam_prev = Some(cam);
        let now = std::mem::take(&mut c.obj_pos);
        for (o, p) in &now {
            if let Some(q) = c.obj_pos_prev.get(o).copied() {
                let d = (((p[0] - q[0]) as f64).powi(2) + ((p[1] - q[1]) as f64).powi(2) + ((p[2] - q[2]) as f64).powi(2)).sqrt() as f32;
                *c.obj_move.entry(bucket(d)).or_insert(0) += 1;
            }
        }
        c.obj_pos_prev = now;
        // the address map belongs to this frame's tick: entries not rewritten next tick are stale ("none")
        c.addr.clear();
        c.info.clear();
    });
}

pub fn summary() {
    C.with(|c| {
        let c = c.borrow();
        if !c.on { return; }
        eprintln!("hfrcensus frames {} keyed GL vertices {} unkeyed {} duplicates with different positions in a frame {}", c.frames, c.keyed, c.unkeyed, c.dup_in_frame);
        for (i, n) in ["world", "object"].iter().enumerate() {
            eprintln!("hfrcensus {n}: matched by (pass, id) {} by id alone {} unmatched {}; displacement px log2 buckets {:?}", c.by_pass[i], c.by_id[i], c.unmatched[i], c.disp[i]);
        }
        eprintln!("hfrcensus cross-pass duplicates {} of which bit-equal {}", c.cross_pass_pairs, c.cross_pass_equal);
        eprintln!("hfrcensus frames whose root-room set changed {}", c.root_changes);
        eprintln!("hfrcensus texture changes per frame (count: frames) {:?}", c.tex_hist);
        eprintln!("hfrcensus camera rotation change per tick (max element x100: ticks) {:?}", c.cam_rot);
        eprintln!("hfrcensus camera translation change per tick (log2 buckets: ticks) {:?}", c.cam_move);
        eprintln!("hfrcensus object world-position change per tick (log2 buckets: node-ticks) {:?}", c.obj_move);
        let mut by: Vec<_> = c.dup_by.iter().collect(); by.sort_by(|a, b| b.1.cmp(a.1));
        eprintln!("hfrcensus duplicates by (object type, part), top 20: {:?}", &by[..by.len().min(20)]);
        eprintln!("hfrcensus duplicates: frames with any {} (of {}); first 20 (frame: count) {:?}", c.dup_frames.len(), c.frames, c.dup_frames.iter().take(20).collect::<Vec<_>>());
        eprintln!("hfrcensus camera outliers (frame, rotation x100, translation): {:?}", c.cam_out);
    });
}
