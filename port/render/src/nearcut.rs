//! Widescreen gaps (step 16100): a world polygon that reaches behind the camera is cut at the camera.
//! The original projects such a corner with a fixed scale (0x408990: 2 instead of -focal / z, depth 200), which bends the polygon away from
//! where it lies: floors at the picture's edge leave black. Here the corner's true view position (its depth noted at 0x4095e0) is put
//! back and the triangle cut in view space, in bands of depth (the game's projection is flat, glOrtho: within one triangle depth runs
//! straight across the screen, so each band stays short). The original also judges by the bent shape whether a polygon faces the camera and drops
//! floors it still sees (black triangles at the picture's lower edge while running away from the camera): `front` judges by the
//! true shape. It answers with the game's own both-sides bit, for that one test only. REGRANWICH_NEAR_CUT, Modern on, Original off. Hand-written.
use crate::hfrblend::FrameKeys;
use retro_gl11::state::{Op, Vertex};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// numbers for corners made here: no other has them
static ID: AtomicU64 = AtomicU64::new(1 << 63);
/// where the cut lies in front of the camera, in the game's units (a floor 150 below the camera leaves the picture at 250). Tried 24, to keep a wall the camera goes through
/// out of the picture: it then came and went between two steps, since each step cuts at its own distance
const NEAR: f32 = 2.0;
/// A corner this near in front of the camera lies up to 100,000 pixels beside the picture, more than a graphics card calculates cleanly: the wall lost its texture for
/// the steps before the corner went behind (2026-12-29). Such a triangle is cut in the same way, so nothing changes when it passes.
const CLOSE: f32 = 100.0;
/// what lies further than this from the middle, in the game's pixels, is in no picture
const BESIDE: f32 = 2400.0;
static ON: AtomicBool = AtomicBool::new(false);
/// The cut shades a polygon by its true shape, the card straight across the screen: a wall changed its brightness at the step in which one of its corners went behind the
/// camera (a third of the picture in a narrow room, 2026-12-29). So with the cut all of them are shaded by depth, as their textures are. REGRANWICH_NEAR_CUT_SHADE=off: as before.
pub fn configure(on: bool) { ON.store(on, Relaxed); retro_gl11::render::COLOR_BY_Q.store(on && crate::env_once!("REGRANWICH_NEAR_CUT_SHADE").as_deref() != Ok("off"), Relaxed); }
pub fn on() -> bool { ON.load(Relaxed) }
/// REGRANWICH_NEAR_CUT_TRUE=off (diagnostic): the facing test and the edges as before 2026-12-25, to prove the check of black pixels
pub fn keep_true() -> bool { crate::env_once!("REGRANWICH_NEAR_CUT_TRUE").as_deref() != Ok("off") }
pub fn from_env(v: Option<&str>, preset: &str) -> Result<bool, String> {
    match v.map(|x| x.to_ascii_lowercase()).as_deref() {
        None => Ok(preset == "modern"),
        Some("on" | "1") => Ok(true),
        Some("off" | "0") => Ok(false),
        Some(x) => Err(format!("REGRANWICH_NEAR_CUT={x}: on or off")),
    }
}

/// a corner in view space: position, texture coordinate, colour
#[derive(Clone, Copy)]
struct P { p: [f32; 3], uv: [f32; 2], c: [f32; 4], /* the triangle's edges it lies on: bit i = corner i to i + 1 */ on: u8 }
fn mix(a: &P, b: &P, z: f32) -> P {
    let t = (z - a.p[2]) / (b.p[2] - a.p[2]); let l = |x: f32, y: f32| x + (y - x) * t;
    P { p: [l(a.p[0], b.p[0]), l(a.p[1], b.p[1]), z], uv: std::array::from_fn(|i| l(a.uv[i], b.uv[i])), c: std::array::from_fn(|i| l(a.c[i], b.c[i])), on: a.on & b.on }
}
/// the part of a convex polygon with depth z <= `at` (`below`) or z >= `at`
fn half(v: &[P], at: f32, below: bool) -> Vec<P> {
    let inside = |p: &P| if below { p.p[2] <= at } else { p.p[2] >= at };
    let mut o = Vec::with_capacity(v.len() + 1);
    for i in 0..v.len() { let (a, b) = (&v[i], &v[(i + 1) % v.len()]); if inside(a) { o.push(*a); } if inside(a) != inside(b) { o.push(mix(a, b, at)); } }
    o
}
/// twice the signed area on the screen (the original's accept test 0x41f080, in its own corner order)
fn facing(v: &[Vertex]) -> f32 { let p = |i: usize| v[i].pos; (p(2)[1] - p(1)[1]) * (p(0)[0] - p(1)[0]) - (p(2)[0] - p(1)[0]) * (p(0)[1] - p(1)[1]) }

/// One triangle with a corner behind the camera (`depth` per corner: Some = its true view depth, >= 0) as triangles in front of it, none if its true
/// shape is not to be seen; None: leave it as the game drew it. `front`: it is, by the game's test on the true shape. One the game marks as seen from both sides too:
/// its back this near means that the camera stands in the rock behind it, where the original's bent shape happens to leave the view free.
fn cut(t: &[Vertex; 3], depth: [Option<f32>; 3], focal: f32, front: bool) -> Option<Vec<(Vertex, Edge)>> {
    if t.iter().any(|v| v.q == 0.0 || !v.q.is_finite()) { return None; }
    if depth.iter().all(|d| d.is_some()) { return Some(Vec::new()); }   // wholly behind: only the fixed scale gave it a place
    // none behind and one weight for all: drawn without perspective by the game, stays so
    if depth.iter().all(|d| d.is_none()) && t.iter().all(|v| v.q == t[0].q) { return None; }
    let front = front || depth.iter().all(|d| d.is_none());   // none behind: the game judged the true shape
    let out = cut_all(t, depth, focal);
    if front { return Some(out); }
    // the bent triangle passed the game's test, so its turn is the front in whatever order the game hands its corners to GL. It truly faces away: not drawn. (Until
    // 2026-12-29 it stayed as bent, and between two steps, its bent corner among moved ones, it lay across the picture.)
    if out.chunks(3).map(|c| facing(&[c[0].0, c[1].0, c[2].0])).sum::<f32>() * facing(t) < 0.0 { return Some(Vec::new()); }
    Some(out)
}
/// a corner made between two corners in front of the camera: which two. The neighbour across that edge has no corner there.
type Edge = Option<(usize, usize)>;
/// the true shape, whichever way it turns
fn cut_all(t: &[Vertex; 3], depth: [Option<f32>; 3], focal: f32) -> Vec<(Vertex, Edge)> {
    let flat = t.iter().all(|v| v.q == t[0].q);
    let view: Vec<P> = (0..3).map(|i| { let v = &t[i]; let (s, z) = match depth[i] { Some(z) => (0.5, z), None => (-v.pos[2] / focal, v.pos[2]) };
        P { p: [v.pos[0] * s, v.pos[1] * s, z], uv: [v.uv[0] / v.q, v.uv[1] / v.q], c: v.color, on: 1 << i | 1 << ((i + 2) % 3) } }).collect();
    // q x depth is the same at every corner in front (q ~ 1 / depth)
    let qz = (0..3).filter(|&i| depth[i].is_none()).max_by(|&i, &j| t[j].pos[2].total_cmp(&t[i].pos[2])).map_or(0.0, |i| t[i].q * -t[i].pos[2]);
    let mut out = Vec::new(); let (mut lo, far) = (NEAR, view.iter().fold(0.0f32, |m, p| m.max(-p.p[2])));
    while lo < far {
        let band = half(&half(&view, -lo, true), -2.0 * lo, false); lo *= 2.0;
        let s: Vec<(Vertex, Edge)> = band.iter().map(|p| { let k = -focal / p.p[2]; let q = if flat { t[0].q } else { qz / -p.p[2] };
            let e = (0..3).find(|&i| p.on == 1 << i && depth[i].is_none() && depth[(i + 1) % 3].is_none()).map(|i| (i, (i + 1) % 3));
            (Vertex { pos: [p.p[0] * k, p.p[1] * k, p.p[2]], uv: [p.uv[0] * q, p.uv[1] * q], q, color: p.c, ..t[0] }, e) }).collect();
        // wholly beside the picture, also of one between two steps while the camera turns fast (widescreen::WIDEST at focal 400)
        if s.len() < 3 || (0..2).any(|c| s.iter().all(|v| v.0.pos[c] > BESIDE) || s.iter().all(|v| v.0.pos[c] < -BESIDE)) { continue; }
        for i in 1..s.len() - 1 { out.extend([s[0], s[i], s[i + 1]]); }
    }
    out
}

/// how far in front of the last view the split below lies: nothing of the picture is that near
const SPLIT: f64 = 16.0;
/// Room triangles that reach behind the LAST view, though they lie in front of this one (the camera went back, or turned): the corner has no place in the last picture,
/// was moved like its neighbours, and the triangle lay across the whole picture for a moment (2026-12-29). Such a triangle is split where the last view ends, in its own
/// plane, so this step's picture stays as it is. `old`: a corner's place in the last view (view space), by its room. Returns where each new corner comes from
/// (index -> x, y, depth in the last picture): the split's corners from their true place, and what lies behind from the split of its own triangle, so that this part
/// has no area at first. (From a neighbour's split it had, and where two walls meet beside the camera it lay across the picture.)
pub fn split(v: &mut Vec<Vertex>, ops: &mut [Op], fk: &mut FrameKeys, last_focal: f32, old: impl Fn(u32, [f64; 3]) -> Option<[f64; 3]>) -> std::collections::HashMap<u32, [f32; 3]> {
    let mut from = std::collections::HashMap::new(); let f = fk.focal;
    if !(f > 0.0 && last_focal > 0.0) { return from; }
    let world = |x: &Vertex, fk: &FrameKeys| fk.keys.get(x.src as usize).filter(|k| k.class == 0 && x.pos[2] < 0.0).copied();
    // each corner's place in the last view, once per key
    let mut seen: std::collections::HashMap<u32, Option<[f64; 3]>> = std::collections::HashMap::new();
    let by_q = retro_gl11::render::COLOR_BY_Q.load(Relaxed);
    for op in ops.iter_mut() {
        let Op::Draw(d) = op else { continue };
        if d.count % 3 != 0 { continue; }
        let (a, b) = (d.first as usize, (d.first + d.count) as usize); let mut any = false;
        for i in a..b {
            let x = v[i]; let Some(k) = world(&x, fk) else { continue };
            let q = *seen.entry(x.src).or_insert_with(|| { let s = -x.pos[2] as f64 / f as f64; old(k.pass, [x.pos[0] as f64 * s, x.pos[1] as f64 * s, x.pos[2] as f64]) });
            any |= q.is_some_and(|q| q[2] > -SPLIT);
        }
        if !any { continue; }
        let mut o: Vec<Vertex> = Vec::with_capacity(d.count as usize + 24); let mut kept: Vec<(u32, u32)> = Vec::new(); let base = v.len();
        for i in (a..b).step_by(3) {
            let t = [v[i], v[i + 1], v[i + 2]]; let ks = t.map(|x| world(&x, fk)); let z = t.map(|x| seen.get(&x.src).copied().flatten());
            let copy = |o: &mut Vec<Vertex>, kept: &mut Vec<(u32, u32)>| { for (n, x) in t.iter().enumerate() { kept.push(((i + n) as u32, (base + o.len()) as u32)); o.push(*x); } };
            let ([Some(k), Some(_), Some(_)], [Some(q0), Some(q1), Some(q2)]) = (ks, z) else { copy(&mut o, &mut kept); continue };
            let z = [q0[2], q1[2], q2[2]]; let back = z.map(|z| z > -SPLIT);
            if t.iter().any(|x| x.q == 0.0 || !x.q.is_finite()) || back == [false; 3] { copy(&mut o, &mut kept); continue; }
            let whole = polygon(&t, fk);
            let mut made = |x: Vertex, w: [f32; 3], fk: &mut FrameKeys| { fk.keys.push(crate::blendcore::VKey { id: ID.fetch_add(1, Relaxed), ..k }); let src = fk.keys.len() as u32 - 1; if let Some(w) = whole { fk.part_of.insert(src, w); } from.insert(src, w); Vertex { src, ..x } };
            if back == [true; 3] {
                // wholly behind: from one point, outside on its own side
                let m: [f64; 2] = std::array::from_fn(|c| q0[c] + q1[c] + q2[c]); let l = 4000.0 / m[0].hypot(m[1]).max(1e-6); let w = [(m[0] * l) as f32, (m[1] * l) as f32, -SPLIT as f32];
                for x in t { let x = made(x, w, fk); o.push(x); } continue;
            }
            // an edge is cut from its front end, whichever triangle asks: neighbours get the same corner. Everything of it runs straight across the screen, as the
            // card draws the whole triangle; its depth too, which is then not the true one: `from` carries the same factor (the texture's weight goes by their ratio)
            let cut = |n: usize, m: usize| {
                let (g, h) = if back[n] { (m, n) } else { (n, m) }; let u = (-SPLIT - z[g]) / (z[h] - z[g]);
                let (a, b) = (&t[g], &t[h]); let (za, zb) = (a.pos[2] as f64, b.pos[2] as f64); let deep = za + (zb - za) * u; let w = (u * zb / deep) as f32; let l = |x: f32, y: f32| x + (y - x) * w;
                let pos: [f32; 3] = std::array::from_fn(|i| l(a.pos[i], b.pos[i])); let e = -deep / f as f64; let q = old(k.pass, [pos[0] as f64 * e, pos[1] as f64 * e, deep]).unwrap_or([0.0, 0.0, -SPLIT]); let o = last_focal as f64 / SPLIT;
                (Vertex { pos, uv: std::array::from_fn(|i| l(a.uv[i], b.uv[i])), q: l(a.q, b.q), color: std::array::from_fn(|i| if by_q { l(a.color[i] * a.q, b.color[i] * b.q) / l(a.q, b.q) } else { l(a.color[i], b.color[i]) }), src: 0 }, [(q[0] * o) as f32, (q[1] * o) as f32, (-SPLIT * pos[2] as f64 / deep) as f32]) };
            let (mut near, mut far): (Vec<Vertex>, Vec<Vertex>) = (Vec::with_capacity(4), Vec::with_capacity(4)); let cuts: [_; 3] = std::array::from_fn(|n| (back[n] != back[(n + 1) % 3]).then(|| cut(n, (n + 1) % 3)));
            for n in 0..3 {
                if back[n] { let w = cuts[n].or(cuts[(n + 2) % 3]).map_or([0.0, 0.0, -SPLIT as f32], |c| c.1); far.push(made(t[n], w, fk)); } else { near.push(t[n]); }
                if let Some((x, w)) = cuts[n] { let x = made(x, w, fk); near.push(x); far.push(x); }
            }
            for part in [near, far] { for n in 1..part.len() - 1 { o.extend([part[0], part[n], part[n + 1]]); } }
        }
        // corners made on an edge (`apply`) stay on it
        let new: std::collections::HashMap<u32, u32> = kept.into_iter().collect(); let more: Vec<_> = fk.edges.iter().filter_map(|&(i, x, y)| Some((*new.get(&i)?, x, y))).collect(); fk.edges.extend(more);
        d.first = base as u32; d.count = o.len() as u32; v.extend(o);
    }
    from
}

/// the room polygon a triangle is, or is a part of: its pass and its corners' ids
fn polygon(t: &[Vertex], fk: &FrameKeys) -> Option<(u32, [u64; 3])> {
    if let Some(w) = t.iter().find_map(|x| fk.part_of.get(&x.src)) { return Some(*w); }
    let k: [_; 3] = std::array::from_fn(|i| fk.keys.get(t[i].src as usize).filter(|k| k.class == 0)); let mut ids = [k[0]?.id, k[1]?.id, k[2]?.id]; ids.sort_unstable(); Some((k[0]?.pass, ids))
}
/// The game draws a wall from its front only. At a step at which the camera has passed one, the pictures before the pass showed its back, over everything (2026-12-29).
/// `at`: where a corner of `b` starts. Returns the triangles whose shape turns round on the way, each with the one to judge by (all parts of a polygon by the same); not
/// those the last step drew too: they are seen from both sides.
pub fn passed(a: &[Vertex], fa: &FrameKeys, b: &[Vertex], fb: &FrameKeys, at: impl Fn(usize) -> Option<[f32; 3]>) -> Vec<(u32, u32)> {
    let mut by: std::collections::HashMap<(u32, [u64; 3]), u32> = std::collections::HashMap::new();
    for i in (0..b.len() / 3 * 3).step_by(3) {
        let t = &b[i..i + 3]; if !fb.keys.get(t[0].src as usize).is_some_and(|k| k.class == 0) { continue; }
        let (Some(p0), Some(p1), Some(p2)) = (at(i), at(i + 1), at(i + 2)) else { continue };
        let s = [Vertex { pos: p0, ..t[0] }, Vertex { pos: p1, ..t[1] }, Vertex { pos: p2, ..t[2] }]; let (x, y) = (facing(&s) as f64, facing(t) as f64);
        if x * y < 0.0 && x.abs() > 1.0 && y.abs() > 1.0 { if let Some(w) = polygon(t, fb) { by.entry(w).or_insert(i as u32); } }
    }
    if by.is_empty() { return Vec::new(); }
    for t in a.chunks_exact(3) { if let Some(w) = polygon(t, fa) { by.remove(&w); } }
    if by.is_empty() { return Vec::new(); }
    (0..b.len() / 3 * 3).step_by(3).filter_map(|i| Some((i as u32, *by.get(&polygon(&b[i..i + 3], fb)?)?))).collect()
}
/// Takes those that still show their back out of a picture between two steps (`v`: the corners in it, `b`: at the step).
pub fn hide_backs(v: &mut [[f32; 3]], b: &[[f32; 3]], passed: &[(u32, u32)]) {
    if passed.is_empty() { return; }
    let turn = |v: &[[f32; 3]], i: u32| { let p = |k: usize| v[i as usize + k].map(f64::from); (p(2)[1] - p(1)[1]) * (p(0)[0] - p(1)[0]) - (p(2)[0] - p(1)[0]) * (p(0)[1] - p(1)[1]) };
    let back: Vec<bool> = passed.iter().map(|&(_, r)| turn(v, r) * turn(b, r) <= 0.0).collect();
    for (&(i, _), back) in passed.iter().zip(back) { if back { let i = i as usize; v[i + 1] = v[i]; v[i + 2] = v[i]; } }
}

/// Does this polygon (corners as the game stored them: x, y, depth; `depth`: the true depth of one behind the camera) face the camera in its true
/// shape? The game's test 0x41f080 / 0x41eee0 on the first three corners (`second`: the other half of a quad, its own test), in view space.
pub fn front(c: &[([f32; 3], Option<f32>)], focal: f32, second: bool) -> bool {
    let w: Vec<[f64; 3]> = c.iter().map(|(p, d)| { let (s, z) = match d { Some(z) => (0.5, *z), None => (-p[2] / focal, p[2]) }; [p[0] as f64 * s as f64, p[1] as f64 * s as f64, z as f64] }).collect();
    let det = |a: [f64; 3], b: [f64; 3], c: [f64; 3]| a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0]);
    det(w[0], w[1], w[2]) > 0.0 || (second && w.len() == 4 && det(w[3], w[2], w[1]) > 0.0)
}

/// The original's quads with a tint (0x4234d0: dark and coloured rooms, under water, every screen fade) give their first corner the texture weight of the second; the
/// drawer without a tint (0x423010) has each corner's own. So the texture is bent in one half of each, and springs when a tint begins or ends, or when the near cut
/// takes the triangle. The corner's own: 1 / depth. None: it has it, or is drawn without one (1).
pub fn weight((uv, q): ([f32; 2], f32), z: f32) -> Option<([f32; 2], f32)> {
    let w = (1.0 / z).abs(); if q == 1.0 || !(q > 0.0) || !w.is_finite() || !(z != 0.0) || (q / w - 1.0).abs() < 1e-3 { return None; }
    Some((uv.map(|t| t / q * w), w))
}

/// The pictures between two steps move every corner straight across the screen: one made on an edge would leave it, and the background shows as a thin
/// line beside the neighbour. Put back on the edge (`v`: the corners as shown in this picture).
pub fn close_edges(v: &mut [Vertex], edges: &[(u32, u32, u32)]) {
    for &(i, a, b) in edges {
        let (p, a, b) = (v[i as usize].pos, v[a as usize].pos, v[b as usize].pos);
        let (dx, dy) = (b[0] as f64 - a[0] as f64, b[1] as f64 - a[1] as f64); let l = dx * dx + dy * dy;
        if !(l > 1e-6) { continue; }
        let t = (((p[0] as f64 - a[0] as f64) * dx + (p[1] as f64 - a[1] as f64) * dy) / l).clamp(0.0, 1.0);
        v[i as usize].pos = [(a[0] as f64 + t * dx) as f32, (a[1] as f64 + t * dy) as f32, p[2]];
    }
}

/// Replaces the bent triangles of a frame. Returns how many were cut and how many left.
pub fn apply(v: &mut Vec<Vertex>, ops: &mut [Op], fk: &mut FrameKeys) -> (u64, u64) {
    if !(fk.focal > 0.0) { return (0, 0); }
    let near = |x: &Vertex, fk: &FrameKeys| x.src != u32::MAX && (fk.behind.contains_key(&x.src) || (x.pos[2] > -CLOSE && x.pos[2] < 0.0 && fk.keys.get(x.src as usize).is_some_and(|k| k.class == 0)));
    let (mut n, mut left) = (0, 0);
    for op in ops.iter_mut() {
        let Op::Draw(d) = op else { continue };
        if d.count % 3 != 0 || !(d.first..d.first + d.count).any(|i| near(&v[i as usize], fk)) { continue; }
        let mut o: Vec<Vertex> = Vec::with_capacity(d.count as usize + 24); let mut edges = Vec::new();
        for i in (d.first as usize..(d.first + d.count) as usize).step_by(3) {
            let t = [v[i], v[i + 1], v[i + 2]]; let z = t.map(|x| fk.behind.get(&x.src).copied());
            // every corner either lies in front or has its true depth
            if !t.iter().any(|x| near(x, fk)) || (0..3).any(|k| z[k].is_none() && !(t[k].pos[2] < 0.0)) { o.extend(t); continue; }
            let mut ids = t.map(|x| fk.keys.get(x.src as usize).map_or(0, |k| k.id)); ids.sort_unstable();
            match cut(&t, z, fk.focal, fk.front.contains(&ids)) {
                Some(mut c) => {
                    n += 1; let mut at = 0;
                    // the room's key (its place moves with the camera), under a number no other tick has
                    let k = t.iter().find_map(|x| fk.keys.get(x.src as usize).copied());
                    for (x, e) in c.iter_mut() { if let Some((a, b)) = *e { edges.push((o.len() as u32 + at, (i + a) as u32, (i + b) as u32)); } at += 1; x.src = match k { Some(mut k) => { k.id = ID.fetch_add(1, Relaxed); fk.keys.push(k); let i = fk.keys.len() as u32 - 1; fk.part_of.insert(i, (k.pass, ids)); i } None => u32::MAX }; }
                    o.extend(c.into_iter().map(|x| x.0));
                }
                None => { left += 1; o.extend(t); }
            }
        }
        fk.edges.extend(edges.into_iter().map(|(i, a, b)| (v.len() as u32 + i, a, b)));
        d.first = v.len() as u32; d.count = o.len() as u32; v.extend(o);
    }
    (n, left)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(p: [f32; 3], f: f32) -> Vertex {   // as 0x408990 stores a view position; texture = (x, z), q = 1 / depth
        let (k, z, q) = if p[2] < 0.0 { (-f / p[2], p[2], -1.0 / p[2]) } else { (2.0, 200.0, 0.005) };
        Vertex { pos: [p[0] * k, p[1] * k, z], uv: [p[0] * q, p[2] * q], q, color: [1.0; 4], src: 0 }
    }
    #[test]
    fn floor_is_cut_where_it_lies() {
        let f = 400.0; let w = [[-500.0, -150.0, -2000.0], [500.0, -150.0, -2000.0], [0.0, -150.0, 1000.0f32]];
        let t = w.map(|p| at(p, f)); let z = [None, None, Some(1000.0)];
        // the bent and the true floor here turn opposite ways: such a triangle is not drawn, in either corner order
        let turned = facing(&t) * cut_all(&t, z, f).chunks(3).map(|c| facing(&[c[0].0, c[1].0, c[2].0])).sum::<f32>() < 0.0;
        for (a, b) in [(t, z), ([t[1], t[0], t[2]], z)] { assert_eq!(cut(&a, b, f, false).unwrap().is_empty(), turned); assert!(!cut(&a, b, f, true).unwrap().is_empty()); }
        assert!(cut(&t, [Some(5.0), Some(9.0), Some(1000.0)], f, true).unwrap().is_empty(), "wholly behind");
        let c = cut_all(&t, z, f);
        assert!(!c.is_empty() && c.len() % 3 == 0);
        for (v, _) in &c {
            let d = -v.pos[2]; assert!(d >= NEAR && d <= 2000.1);
            let (x, y) = (v.pos[0] * d / f, v.pos[1] * d / f);
            assert!((y + 150.0).abs() < 0.1, "on the floor");
            assert!((v.uv[0] / v.q - x).abs() < 0.5 && (v.uv[1] / v.q + d).abs() < 0.5, "texture where it was");
        }
        // it reaches the picture's lower edge, where the floor lies 250 in front of the camera
        assert!(c.iter().any(|v| v.0.pos[1] < -240.0));
    }
    #[test]
    fn a_floor_under_the_camera_faces_it() {
        // as step 6697 of rec-full1-acc: one corner far behind; the bent shape turns away, the true one does not
        let f = 400.0; let w = [[-900.0, -150.0, -1300.0], [-300.0, -150.0, -900.0], [800.0, -150.0, 400.0f32]];
        let (mut bent, mut kept) = (0, 0);
        for k in 0..200 {
            let v = w.map(|p| at([p[0], p[1], p[2] - k as f32], f)); let z = w.map(|p| (p[2] - k as f32 >= 0.0).then_some(p[2] - k as f32));
            for o in [[0, 1, 2], [0, 2, 1]] {
                let c: Vec<_> = o.iter().map(|&i| (v[i].pos, z[i])).collect(); let t = [v[o[0]], v[o[1]], v[o[2]]];
                // seen from above: always the same answer, and the opposite one for the other order
                assert_eq!(front(&c, f, false), o[1] == 1); if o[1] == 1 { if facing(&t) > 0.0 { kept += 1; } else { bent += 1; } }
            }
        }
        assert!(bent > 0 && kept > 0, "the original's test: {bent} dropped, {kept} kept");
        // without a corner behind the camera both tests agree
        let n = [[-50.0, -150.0, -900.0], [60.0, -150.0, -400.0], [-70.0, -150.0, -300.0f32]].map(|p| at(p, f));
        let c: Vec<_> = n.iter().map(|x| (x.pos, None)).collect(); assert_eq!(front(&c, f, false), facing(&n) > 0.0);
    }
    #[test]
    fn corners_on_an_edge_stay_on_it() {
        let f = 400.0; let w = [[-500.0, -150.0, -2000.0], [400.0, -150.0, -30.0], [0.0, -150.0, 1000.0f32]];
        let c = cut_all(&w.map(|p| at(p, f)), [None, None, Some(1000.0)], f);
        assert!(c.iter().any(|x| x.1 == Some((0, 1))) && c.iter().all(|x| matches!(x.1, None | Some((0, 1)))));
        let p = |x, y| Vertex { pos: [x, y, -9.0], uv: [0.0; 2], q: 1.0, color: [1.0; 4], src: 0 };
        let mut v = [p(0.0, 0.0), p(100.0, 50.0), p(41.0, 18.0)]; close_edges(&mut v, &[(2, 0, 1)]);
        assert!((v[2].pos[0] - 2.0 * v[2].pos[1]).abs() < 1e-3 && (v[2].pos[0] - 40.0).abs() < 1.0 && v[2].pos[2] == -9.0);
    }
    fn world_op(n: usize) -> Op { let mut s = retro_gl11::state::State::new(); s.begin(4); for _ in 0..n { s.vertex(0.0, 0.0, 0.0); } s.end(); s.take_frame().1.into_iter().find(|o| matches!(o, Op::Draw(_))).unwrap() }
    #[test]
    fn what_reaches_behind_the_last_view_comes_from_outside() {
        // a floor triangle ahead of this view; the last one stood 1000 further on: one or two corners were behind it
        let f = 400.0; let key = |id| crate::blendcore::VKey { class: 0, pass: 7, id, obj: 0, node: 0 };
        for w in [[[-500.0, -150.0, -4000.0], [500.0, -150.0, -4000.0], [0.0, -150.0, -400.0f32]], [[-500.0, -150.0, -500.0], [500.0, -150.0, -400.0], [0.0, -150.0, -3000.0]]] {
            let mut v: Vec<Vertex> = w.iter().enumerate().map(|(i, p)| Vertex { src: i as u32, ..at(*p, f) }).collect();
            let mut fk = FrameKeys { focal: f, keys: (1..4).map(key).collect(), ..Default::default() }; let old = |_, p: [f64; 3]| Some([p[0], p[1], p[2] + 1000.0]);
            let draw = |v: &[Vertex]| world_op(v.len());
            let mut ops = [draw(&v)]; let from = split(&mut v, &mut ops, &mut fk, f, old);
            let Op::Draw(d) = &ops[0] else { panic!() }; let n = &v[d.first as usize..(d.first + d.count) as usize]; assert_eq!(n.len(), 9);
            // this step's picture is the same: same area, every weight still 1 / depth
            let area = |v: &[Vertex]| v.chunks(3).map(facing).sum::<f32>(); assert!((area(n) / area(&v[..3]) - 1.0).abs() < 1e-3);
            let k = |x: &Vertex| -f * 150.0 / x.pos[1]; for x in n { assert!((x.q * k(x) - 1.0).abs() < 1e-3 && (x.uv[1] / x.q + k(x)).abs() < 1.0, "{x:?}"); }
            // in the last one: what was in front keeps its place, all else comes from below the picture
            for x in n { match from.get(&x.src) { Some(p) => assert!(p[1] < -3000.0 && p[2] < 0.0, "{p:?}"), None => assert!(-x.pos[2] > 1016.0) } }
            // and what lies behind it has no area there
            let back: Vec<_> = n.chunks(3).filter(|t| t.iter().all(|x| from.contains_key(&x.src))).collect(); assert!(!back.is_empty());
            for t in back { let p: Vec<Vertex> = t.iter().map(|x| Vertex { pos: from[&x.src], ..*x }).collect(); assert!(facing(&p).abs() < 1.0, "{p:?}"); }
        }
        // wholly in front of the last view: nothing changes
        let mut v: Vec<Vertex> = (0..3).map(|i| Vertex { src: i, ..at([i as f32 * 50.0, (i * i) as f32, -2000.0], f) }).collect(); let mut fk = FrameKeys { focal: f, keys: (1..4).map(key).collect(), ..Default::default() };
        assert!(split(&mut v, &mut [world_op(3)], &mut fk, f, |_, p| Some(p)).is_empty() && v.len() == 3);
    }
    #[test]
    fn a_corner_has_its_own_weight() {
        let (uv, q) = weight(([0.982 * 0.009742, 0.018 * 0.009742], 0.009742), -1315.0).unwrap(); assert!((q * 1315.0 - 1.0).abs() < 1e-5 && (uv[0] / q - 0.982).abs() < 1e-5 && (uv[1] / q - 0.018).abs() < 1e-5);
        assert!(weight(([0.5, 0.5], 1.0), -1315.0).is_none() && weight(([0.5 / 1315.0, 0.0], 1.0 / 1315.0), -1315.0).is_none() && weight(([0.5, 0.5], 0.01), 0.0).is_none());
    }
    #[test]
    fn a_wall_is_not_seen_from_behind() {
        let key = |id| crate::blendcore::VKey { class: 0, pass: 7, id, obj: 0, node: 0 }; let fk = |n: u64| FrameKeys { focal: 400.0, keys: (1..1 + n).map(key).collect(), ..Default::default() };
        let tri = |p: [[f32; 2]; 3], s: u32| p.iter().enumerate().map(|(i, p)| Vertex { pos: [p[0], p[1], -500.0], uv: [0.0; 2], q: 1.0, color: [1.0; 4], src: s + i as u32 }).collect::<Vec<_>>();
        // the wall turns round from the last step to this one; beside it one that does not
        let mut b = tri([[0.0, 0.0], [100.0, 0.0], [0.0, 100.0]], 0); b.extend(tri([[5.0, 0.0], [90.0, 0.0], [0.0, 90.0]], 3)); let old = |i: usize| Some([[0.0, 0.0, -500.0], [-300.0, 0.0, -500.0], [0.0, 100.0, -500.0], [6.0, 0.0, -500.0], [91.0, 0.0, -500.0], [0.0, 91.0, -500.0]][i]);
        let other = tri([[0.0, 0.0], [9.0, 0.0], [0.0, 9.0]], 3);
        let p = passed(&other, &fk(6), &b, &fk(6), old); assert_eq!(p, [(0, 0)]);
        // drawn by the last step too: seen from both sides
        assert!(passed(&b, &fk(6), &b, &fk(6), old).is_empty());
        let end: Vec<_> = b.iter().map(|x| x.pos).collect(); let mid = |t: f32| { let mut v: Vec<[f32; 3]> = (0..6).map(|i| { let a = old(i).unwrap(); std::array::from_fn(|c| a[c] + (end[i][c] - a[c]) * t) }).collect(); hide_backs(&mut v, &end, &p); v };
        assert!(mid(0.1)[1] == mid(0.1)[0] && mid(0.1)[4] != mid(0.1)[3]); assert!(mid(0.9)[1] != mid(0.9)[0]);   // passed at 0.75
        // parts of one polygon go together
        let mut f = fk(6); for i in 0..6 { f.part_of.insert(i, (7, [1, 2, 3])); } assert_eq!(passed(&[], &fk(0), &b, &f, old), [(0, 0), (3, 0)]);
    }
    #[test]
    fn nothing_changes_when_a_corner_goes_behind() {
        // a wall beside the camera, its near corner 1 in front and 1 behind: the same picture, texture and all
        let f = 400.0; let key = |id| crate::blendcore::VKey { class: 0, pass: 7, id, obj: 0, node: 0 };
        let at_mid = |z: f32| { let w = [[-300.0, -150.0, z], [-100.0, 150.0, -1000.0], [-100.0, -150.0, -1000.0f32]];
            let mut v: Vec<Vertex> = w.iter().enumerate().map(|(i, p)| Vertex { src: i as u32, ..at(*p, f) }).collect(); let mut fk = FrameKeys { focal: f, keys: (1..4).map(key).collect(), ..Default::default() };
            if z >= 0.0 { fk.behind.insert(0, z); fk.front.insert([1, 2, 3]); }
            let mut ops = [world_op(3)]; assert_eq!(apply(&mut v, &mut ops, &mut fk), (1, 0)); let Op::Draw(d) = &ops[0] else { panic!() };
            let n = &v[d.first as usize..(d.first + d.count) as usize]; assert!(n.iter().all(|x| x.pos[0].abs() < 70_000.0));
            // the texture at one spot of the picture
            let p = [-60.0f32, -40.0]; n.chunks(3).find_map(|t| { let e = |i: usize| { let (a, b) = (t[(i + 1) % 3].pos, t[(i + 2) % 3].pos); (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]) }; let (e0, e1, e2) = (e(0), e(1), e(2)); let s = e0 + e1 + e2;
                (e0 * s >= 0.0 && e1 * s >= 0.0 && e2 * s >= 0.0 && s != 0.0).then(|| { let m = |g: &dyn Fn(&Vertex) -> f32| (g(&t[0]) * e0 + g(&t[1]) * e1 + g(&t[2]) * e2) / s; let q = m(&|x| x.q); [m(&|x| x.uv[0]) / q, m(&|x| x.uv[1]) / q] }) }).expect("the spot is covered") };
        let (a, b) = (at_mid(-1.0), at_mid(1.0)); assert!((a[0] - b[0]).abs() < 2.0 && (a[1] - b[1]).abs() < 3.0, "{a:?} {b:?}");
        // a corner that is not that near: left to the card
        let mut v: Vec<Vertex> = (0..3).map(|i| Vertex { src: i, ..at([i as f32 * 50.0, (i * i) as f32, -200.0], f) }).collect(); let mut fk = FrameKeys { focal: f, keys: (1..4).map(key).collect(), ..Default::default() };
        assert_eq!(apply(&mut v, &mut [world_op(3)], &mut fk), (0, 0)); assert_eq!(v.len(), 3);
    }
    #[test]
    fn a_frame_without_corners_behind_stays() {
        let mut v = vec![at([0.0, 0.0, -10.0], 400.0); 3]; let mut fk = FrameKeys { focal: 400.0, ..Default::default() };
        assert_eq!(apply(&mut v, &mut [], &mut fk), (0, 0)); assert_eq!(v.len(), 3);
    }
}
