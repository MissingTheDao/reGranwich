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

/// where the cut lies in front of the camera, in the game's units (a floor 150 below the camera leaves the picture at 250)
const NEAR: f32 = 2.0;
static ON: AtomicBool = AtomicBool::new(false);
pub fn configure(on: bool) { ON.store(on, Relaxed); }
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

/// One triangle with a corner behind the camera (`depth` per corner: Some = its true view depth, >= 0) as triangles in front of it; None: leave
/// it as the game drew it (a true shape that faces away: only the bent one passed the game's test, or the polygon is two-sided).
fn cut(t: &[Vertex; 3], depth: [Option<f32>; 3], focal: f32, front: bool) -> Option<Vec<(Vertex, Edge)>> {
    if t.iter().any(|v| v.q == 0.0 || !v.q.is_finite()) || depth.iter().all(|d| d.is_some()) { return None; }
    let out = cut_all(t, depth, focal);
    if front { return Some(out); }
    // the bent triangle passed the game's test, so its turn is the front in whatever order the game hands its corners to GL
    if out.chunks(3).map(|c| facing(&[c[0].0, c[1].0, c[2].0])).sum::<f32>() * facing(t) < 0.0 { return None; }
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
    let qz = (0..3).find(|&i| depth[i].is_none()).map_or(0.0, |i| t[i].q * -t[i].pos[2]);
    let mut out = Vec::new(); let (mut lo, far) = (NEAR, view.iter().fold(0.0f32, |m, p| m.max(-p.p[2])));
    while lo < far {
        let band = half(&half(&view, -lo, true), -2.0 * lo, false); lo *= 2.0;
        let s: Vec<(Vertex, Edge)> = band.iter().map(|p| { let k = -focal / p.p[2]; let q = if flat { t[0].q } else { qz / -p.p[2] };
            let e = (0..3).find(|&i| p.on == 1 << i && depth[i].is_none() && depth[(i + 1) % 3].is_none()).map(|i| (i, (i + 1) % 3));
            (Vertex { pos: [p.p[0] * k, p.p[1] * k, p.p[2]], uv: [p.uv[0] * q, p.uv[1] * q], q, color: p.c, ..t[0] }, e) }).collect();
        // wholly beside the picture (its largest half width: 21:9)
        if s.len() < 3 || (0..2).any(|c| s.iter().all(|v| v.0.pos[c] > 700.0) || s.iter().all(|v| v.0.pos[c] < -700.0)) { continue; }
        for i in 1..s.len() - 1 { out.extend([s[0], s[i], s[i + 1]]); }
    }
    out
}

/// Does this polygon (corners as the game stored them: x, y, depth; `depth`: the true depth of one behind the camera) face the camera in its true
/// shape? The game's test 0x41f080 / 0x41eee0 on the first three corners (`second`: the other half of a quad, its own test), in view space.
pub fn front(c: &[([f32; 3], Option<f32>)], focal: f32, second: bool) -> bool {
    let w: Vec<[f64; 3]> = c.iter().map(|(p, d)| { let (s, z) = match d { Some(z) => (0.5, *z), None => (-p[2] / focal, p[2]) }; [p[0] as f64 * s as f64, p[1] as f64 * s as f64, z as f64] }).collect();
    let det = |a: [f64; 3], b: [f64; 3], c: [f64; 3]| a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0]);
    det(w[0], w[1], w[2]) > 0.0 || (second && w.len() == 4 && det(w[3], w[2], w[1]) > 0.0)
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
    static ID: AtomicU64 = AtomicU64::new(1 << 63);
    if fk.behind.is_empty() || !(fk.focal > 0.0) { return (0, 0); }
    let (mut n, mut left) = (0, 0);
    for op in ops.iter_mut() {
        let Op::Draw(d) = op else { continue };
        if d.count % 3 != 0 || !(d.first..d.first + d.count).any(|i| v[i as usize].src != u32::MAX && fk.behind.contains_key(&v[i as usize].src)) { continue; }
        let mut o: Vec<Vertex> = Vec::with_capacity(d.count as usize + 24); let mut edges = Vec::new();
        for i in (d.first as usize..(d.first + d.count) as usize).step_by(3) {
            let t = [v[i], v[i + 1], v[i + 2]]; let z = t.map(|x| fk.behind.get(&x.src).copied());
            // every corner either lies in front or has its true depth
            if z.iter().all(|z| z.is_none()) || (0..3).any(|k| z[k].is_none() && !(t[k].pos[2] < 0.0)) { o.extend(t); continue; }
            let mut ids = t.map(|x| fk.keys.get(x.src as usize).map_or(0, |k| k.id)); ids.sort_unstable();
            match cut(&t, z, fk.focal, fk.front.contains(&ids)) {
                Some(mut c) => {
                    n += 1; let mut at = 0;
                    // the room's key (its place moves with the camera), under a number no other tick has
                    let k = t.iter().find_map(|x| fk.keys.get(x.src as usize).copied());
                    for (x, e) in c.iter_mut() { if let Some((a, b)) = *e { edges.push((o.len() as u32 + at, (i + a) as u32, (i + b) as u32)); } at += 1; x.src = match k { Some(mut k) => { k.id = ID.fetch_add(1, Relaxed); fk.keys.push(k); fk.keys.len() as u32 - 1 } None => u32::MAX }; }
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
        // the bent and the true floor here turn opposite ways: such a triangle stays as drawn, in either corner order
        let turned = facing(&t) * cut_all(&t, z, f).chunks(3).map(|c| facing(&[c[0].0, c[1].0, c[2].0])).sum::<f32>() < 0.0;
        for (a, b) in [(t, z), ([t[1], t[0], t[2]], z)] { assert_eq!(cut(&a, b, f, false).is_none(), turned); assert!(cut(&a, b, f, true).is_some()); }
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
    #[test]
    fn a_frame_without_corners_behind_stays() {
        let mut v = vec![at([0.0, 0.0, -10.0], 400.0); 3]; let mut fk = FrameKeys { focal: 400.0, ..Default::default() };
        assert_eq!(apply(&mut v, &mut [], &mut fk), (0, 0)); assert_eq!(v.len(), 3);
    }
}
