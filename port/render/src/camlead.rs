//! Camera lead: the camera's turn is shown one step earlier. The game stores at the end of a step how far the camera
//! turns about the followed character in the next one (0x437800); every picture's scene gets that turn on top of the blend, between two steps
//! the mean of both steps' turns by time, so there is no seam at a step. World, objects, shadows and sprites turn, the HUD stays. Render only.
//! Test: REGRANWICH_DIAG_LEAD=<degrees> turns every scene about the eye instead, before the near cut.
use crate::hfrblend::FrameKeys;
use retro_gl11::state::Vertex;
use crate::fasthash::{HashMap};

pub fn diag() -> Option<f64> {
    static D: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    *D.get_or_init(|| std::env::var("REGRANWICH_DIAG_LEAD").ok().map(|v| v.parse().expect("REGRANWICH_DIAG_LEAD=<degrees>")))
}
/// REGRANWICH_DIAG_LEAD_ORDER=before (diagnostic, with REGRANWICH_DIAG_ALPHA=1): the step's whole turn before the near cut, to compare
pub fn before() -> bool { static B: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *B.get_or_init(|| std::env::var("REGRANWICH_DIAG_LEAD_ORDER").as_deref() == Ok("before")) }

/// The turn stored for the next step, in the world: radians about the upright through `pivot`; growing from +z to +x, as the game counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stored { pub ang: f64, pub pivot: [f64; 3] }
/// from the camera's body, the offset stored for it and the pivot; None: no turn stored
pub fn stored(body: [i32; 3], off: [i32; 2], pivot: [i32; 3]) -> Option<Stored> {
    if off == [0, 0] { return None; }
    let d = [(body[0] - pivot[0]) as f64, (body[2] - pivot[2]) as f64]; let n = [d[0] + off[0] as f64, d[1] + off[1] as f64];
    let ang = (n[0] * d[1] - n[1] * d[0]).atan2(n[0] * d[0] + n[1] * d[1]);
    // the game's largest turn is 4.7 degrees a step; more is not a player's turn
    (ang.abs() < 0.12).then_some(Stored { ang, pivot: pivot.map(f64::from) })
}

/// A turn of the drawn scene in view space: by `ang` about the axis `u` (length 1) through `p`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion { pub ang: f64, pub u: [f64; 3], pub p: [f64; 3] }
impl Motion {
    fn point(&self, x: [f64; 3], sky: bool) -> [f64; 3] {
        let (s, c) = self.ang.sin_cos(); let (u, o) = (self.u, if sky { [0.0; 3] } else { self.p });
        let p: [f64; 3] = std::array::from_fn(|i| x[i] - o[i]);
        let d = u[0] * p[0] + u[1] * p[1] + u[2] * p[2]; let w = [u[1] * p[2] - u[2] * p[1], u[2] * p[0] - u[0] * p[2], u[0] * p[1] - u[1] * p[0]];
        std::array::from_fn(|i| p[i] * c + w[i] * s + u[i] * d * (1.0 - c) + o[i])
    }
}
/// the view matrix of the first room that is no sky dome
pub fn view(fk: &FrameKeys) -> Option<[f32; 12]> { fk.rooms.iter().filter(|(_, (dome, _))| !dome).min_by_key(|(k, _)| **k).map(|(_, (_, m))| *m) }
fn unit(u: [f64; 3]) -> Option<[f64; 3]> { let l = u.iter().map(|x| x * x).sum::<f64>().sqrt(); (l > 1e-9).then(|| u.map(|x| x / l)) }
/// The scene's motion for a stored turn: the camera turns by +ang about the pivot, so the scene turns back by it; a view matrix that mirrors
/// turns the sense round.
pub fn motion(fk: &FrameKeys) -> Option<Motion> {
    let l = fk.lead?; let m = view(fk)?.map(f64::from);
    let det = m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6]) + m[2] * (m[3] * m[7] - m[4] * m[6]);
    let w = l.pivot;
    Some(Motion { ang: -l.ang * det.signum(), u: unit([m[1], m[4], m[7]])?, p: std::array::from_fn(|i| m[3 * i] * w[0] + m[3 * i + 1] * w[1] + m[3 * i + 2] * w[2] + m[9 + i]) })
}
/// The motion of a picture at `alpha` between steps A and B: (1 - alpha) x A's turn + alpha x B's. A step without a turn counts as 0.
pub fn between(a: Option<Motion>, b: Option<Motion>, alpha: f64) -> Option<Motion> {
    let t = alpha.clamp(0.0, 1.0);
    let (a, b) = match (a, b) { (None, None) => return None, (Some(a), None) => (a, Motion { ang: 0.0, ..a }), (None, Some(b)) => (Motion { ang: 0.0, ..b }, b), (Some(a), Some(b)) => (a, b) };
    let mix = |x: [f64; 3], y: [f64; 3]| -> [f64; 3] { std::array::from_fn(|i| x[i] + (y[i] - x[i]) * t) };
    let ang = a.ang + (b.ang - a.ang) * t; if ang == 0.0 { return None; }
    Some(Motion { ang, u: unit(mix(a.u, b.u))?, p: mix(a.p, b.p) })
}

/// Moves world, objects, sprites and shadows of `v` and everything from `extra` on (fading-out objects, which carry no key). `behind`: true
/// depth of room corners behind the camera. Returns the new `behind` and how many points moved.
pub fn apply(v: &mut [Vertex], fk: &FrameKeys, extra: usize, m: &Motion) -> (HashMap<u32, f32>, usize) {
    let mut new = HashMap::default(); let mut n = 0; let f = fk.focal as f64;
    if !(f > 0.0) || m.ang == 0.0 { return (fk.behind.clone(), 0); }
    for (i, x) in v.iter_mut().enumerate() {
        let k = fk.keys.get(x.src as usize);
        if i < extra && !k.is_some_and(|k| k.class <= 3) { continue; }
        let depth = if fk.behind.is_empty() { None } else { fk.behind.get(&x.src).copied() };
        let (z, e) = match depth { Some(z) => (z as f64, 0.5), None if x.pos[2] < 0.0 => (x.pos[2] as f64, -x.pos[2] as f64 / f), None => continue };
        let sky = k.is_some_and(|k| k.class == 0 && fk.rooms.get(&k.pass).is_some_and(|r| r.0));
        let q = m.point([x.pos[0] as f64 * e, x.pos[1] as f64 * e, z], sky);
        if q[2] < 0.0 {
            let r = if depth.is_none() { (z / q[2]) as f32 } else { 1.0 };
            x.pos = [(q[0] * -f / q[2]) as f32, (q[1] * -f / q[2]) as f32, q[2] as f32]; x.q *= r; x.uv = x.uv.map(|t| t * r);
        } else if k.is_some_and(|k| k.class == 0) { x.pos = [2.0 * q[0] as f32, 2.0 * q[1] as f32, 200.0]; new.insert(x.src, q[2] as f32); } else { continue }
        n += 1;
    }
    (new, n)
}
/// Diagnostic: the points in front of the camera `apply` leaves where they are, in groups of (class, 255 = no key; power of two of the depth):
/// how many and their box in pixels about the picture's middle.
pub fn left_behind(v: &[Vertex], fk: &FrameKeys) -> std::collections::BTreeMap<(u8, i32), (usize, [f32; 4])> {
    let mut r = std::collections::BTreeMap::new();
    for x in v {
        let c = fk.keys.get(x.src as usize).map_or(255, |k| k.class);
        if c <= 3 || !(x.pos[2] < 0.0) { continue; }
        let e = r.entry((c, (-x.pos[2]).log2().floor() as i32)).or_insert((0, [f32::MAX, f32::MAX, f32::MIN, f32::MIN])); e.0 += 1;
        for i in 0..2 { e.1[i] = e.1[i].min(x.pos[i]); e.1[i + 2] = e.1[i + 2].max(x.pos[i]); }
    }
    r
}
/// the test turn about the eye
pub fn turn(v: &mut [Vertex], fk: &mut FrameKeys, deg: f64) -> usize {
    let Some(u) = view(fk).and_then(|m| unit([m[1] as f64, m[4] as f64, m[7] as f64])) else { return 0 };
    let (b, n) = apply(v, fk, usize::MAX, &Motion { ang: deg.to_radians(), u, p: [0.0; 3] }); fk.behind = b; n
}
/// How good step A's turn was, seen from B: (A's turn, the whole turn from A to B, what is left after A's lead) in degrees and the camera's
/// remaining move in units. None without a common room.
pub fn check(a: &FrameKeys, b: &FrameKeys) -> Option<[f64; 4]> {
    let (k, (_, ma)) = a.rooms.iter().filter(|(k, (d, _))| !d && b.rooms.contains_key(k)).min_by_key(|(k, _)| **k)?; let mb = b.rooms.get(k)?.1;
    let d = crate::blendcore::delta(&mb, ma)?;    // view A -> view B
    let deg = |m: &[f64; 9]| (((m[0] + m[4] + m[8] - 1.0) / 2.0).clamp(-1.0, 1.0)).acos().to_degrees();
    let r: [f64; 9] = std::array::from_fn(|i| d[i]); let all = deg(&r); let t = [d[9], d[10], d[11]];
    let Some(m) = motion(a) else { return Some([0.0, all, all, t.iter().map(|x| x * x).sum::<f64>().sqrt()]) };
    // left = (A -> B) after undoing the lead: x -> d(inverse lead(x))
    let inv = Motion { ang: -m.ang, ..m }; let f = |x: [f64; 3]| -> [f64; 3] { let q = inv.point(x, false); std::array::from_fn(|i| (0..3).map(|j| d[3 * i + j] * q[j]).sum::<f64>() + d[9 + i]) };
    let o = f([0.0; 3]); let c: [[f64; 3]; 3] = [f([1.0, 0.0, 0.0]), f([0.0, 1.0, 0.0]), f([0.0, 0.0, 1.0])];
    let left: [f64; 9] = std::array::from_fn(|i| c[i % 3][i / 3] - o[i / 3]);
    Some([m.ang.to_degrees(), all, deg(&left), o.iter().map(|x| x * x).sum::<f64>().sqrt()])
}

/// The last stored turn did not come: the camera turned less than stored and more than 70 % of the lead is left (`check`'s numbers; turns under
/// a degree always lead). A camera that turned further only had too small a lead: the next one is still right. Four recordings, 901 steps with a
/// lead: 6 held back, the worst error 2.9 -> 2.2 degrees, the same for limits from 0.5 to 0.9 within 0.001 of the mean.
pub fn held(c: &[f64; 4]) -> bool { c[0].abs() > 1.0 && c[1] < c[0].abs() && c[2] > 0.7 * c[0].abs() }

/// Leading starts again only after this many steps without a stop: a camera that sticks and slips along a wall otherwise switches the lead on and off.
/// 13 level starts with a turn into walls (3,648 steps): 1 -> 5 steps: steps more than half a degree worse than without a lead 116 -> 45, switches 114 -> 56,
/// worst error 10.9 -> 6.4 degrees (6.4 without any lead); the four recordings: mean 0.313 -> 0.322.
const RESUME: u8 = 5;
#[derive(Default)]
pub struct Hold(u8);
impl Hold {
    /// once per step with `check`'s numbers, None = nothing to check: is the turn stored in this step held back?
    pub fn step(&mut self, c: Option<&[f64; 4]>) -> bool { self.0 = if c.is_some_and(held) { RESUME } else { self.0.saturating_sub(1) }; self.0 > 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blendcore::VKey;
    #[test]
    fn turns_and_turns_back() {
        let mut fk = FrameKeys { focal: 500.0, ..FrameKeys::default() };
        fk.rooms.insert(1, (false, [1.0, 0.0, 0.0, 0.0, 0.8, 0.6, 0.0, -0.6, 0.8, 0.0, 0.0, 0.0]));
        for i in 0..3 { fk.keys.push(VKey { class: if i == 2 { 2 } else { 0 }, pass: 1, id: i, obj: 0, node: 0 }); }
        let mk = |p: [f32; 3], src| Vertex { pos: p, uv: [0.1, 0.2], q: 1.0, color: [1.0; 4], src };
        // near the camera's side, far ahead, a sprite, no key
        let start = [mk([4000.0, 100.0, -20.0], 0), mk([50.0, -30.0, -900.0], 1), mk([5.0, 5.0, -30.0], 2), mk([5.0, 5.0, -30.0], u32::MAX)]; let mut v = start;
        assert_eq!(turn(&mut v, &mut fk, 30.0), 3);    // the sprite too
        assert_eq!(v[3], start[3]);
        // exactly the point that stayed is listed: no key, depth 16 to 32
        assert_eq!(left_behind(&start, &fk).into_iter().collect::<Vec<_>>(), [((255, 4), (1, [5.0, 5.0, 5.0, 5.0]))]);
        let mut w = start; let mut g = fk.clone(); g.behind.clear(); turn(&mut w, &mut g, -30.0);
        assert_eq!(fk.behind.len() + g.behind.len(), 1, "one way round the near corner goes behind the camera");
        turn(&mut v, &mut fk, -30.0); turn(&mut w, &mut g, 30.0);
        for x in [&v, &w] { for i in 0..2 { for c in 0..3 { assert!((x[i].pos[c] - start[i].pos[c]).abs() < 0.05 * (1.0 + start[i].pos[c].abs() / 100.0), "{i} {c} {:?}", x[i].pos); } } }
        assert!(fk.behind.is_empty() && g.behind.is_empty());
        assert_eq!(turn(&mut v, &mut FrameKeys::default(), 5.0), 0);
    }
    /// a camera looking at `p`, body and target at the same height: rows right, up, back
    fn cam(body: [f64; 3], tgt: [f64; 3], mirror: f64) -> [f32; 12] {
        let b = unit(std::array::from_fn(|i| body[i] - tgt[i])).unwrap(); let r = [b[2] * mirror, 0.0, -b[0] * mirror]; let u = [0.0, 1.0, 0.0];
        let mut m = [0.0f32; 12];
        for (i, a) in [r, u, b].iter().enumerate() { for c in 0..3 { m[3 * i + c] = a[c] as f32; } m[9 + i] = -(a[0] * body[0] + a[1] * body[1] + a[2] * body[2]) as f32; }
        m
    }
    #[test]
    fn a_right_guess_is_the_next_step() {
        for mirror in [1.0, -1.0] {
            let piv = [15000, -300, 9000]; let body = [15900, -300, 10200]; let (d, a) = ([900.0f64, 1200.0], 3.0f64.to_radians());
            let th = d[0].atan2(d[1]) + a; let off = [(1500.0 * th.sin() - 900.0).round() as i32, (1500.0 * th.cos() - 1200.0).round() as i32];
            let s = stored(body, off, piv).unwrap(); assert!((s.ang - a).abs() < 1e-3);
            let mut fa = FrameKeys { focal: 500.0, lead: Some(s), ..Default::default() }; let mut fb = FrameKeys { focal: 500.0, ..Default::default() };
            let (p, b0) = (piv.map(f64::from), body.map(f64::from));
            fa.rooms.insert(1, (false, cam(b0, p, mirror))); fb.rooms.insert(1, (false, cam([b0[0] + off[0] as f64, b0[1], b0[2] + off[1] as f64], p, mirror)));
            let c = check(&fa, &fb).unwrap(); assert!((c[1] - 3.0).abs() < 0.05 && c[2] < 0.05 && c[3] < 2.0, "{c:?}");
            let none = check(&FrameKeys { lead: None, ..fa.clone() }, &fb).unwrap(); assert!(none[2] > 2.9 && none[3] > 50.0);
        }
        assert!(stored([0; 3], [0, 0], [5; 3]).is_none() && stored([1000, 0, 0], [0, 900], [0; 3]).is_none());
    }
    #[test]
    fn a_held_camera_gets_no_lead() {
        assert!(held(&[-2.9, 0.0, 2.8, 5.0]) && !held(&[3.0, 2.9, 0.2, 9.0]) && !held(&[0.0, 2.0, 2.0, 0.0]) && !held(&[0.8, 0.0, 0.8, 0.0]) && !held(&[3.0, 1.5, 1.6, 5.0]));
        assert!(!held(&[2.34, 4.22, 1.75, 20.0]));   // padtest1-acc step 2519: it turned further than stored, the lead was right
    }
    #[test]
    fn leads_again_after_five_good_steps() {
        let (stop, good) = ([3.0, 0.0, 3.0, 5.0], [3.0, 3.0, 0.1, 5.0]); let mut h = Hold::default();
        assert!(!h.step(Some(&good)) && h.step(Some(&stop)));
        for i in 0..4 { assert!(h.step(if i == 2 { None } else { Some(&good) }), "{i}"); }
        assert!(!h.step(Some(&good)) && !h.step(None));
        assert!(h.step(Some(&stop)) && h.step(Some(&good)) && h.step(Some(&stop))); for _ in 0..4 { assert!(h.step(None)); } assert!(!h.step(None));
    }
    #[test]
    fn no_seam_and_eases_out() {
        let m = |ang: f64| Some(Motion { ang, u: [0.0, 1.0, 0.0], p: [0.0, 0.0, -900.0] });
        // the end of A-B is the start of B-C, whatever A and C are
        assert_eq!(between(m(0.01), m(0.05), 1.0), between(m(0.05), m(-0.03), 0.0));
        assert_eq!(between(m(0.04), None, 0.25).unwrap().ang, 0.03);
        assert!(between(m(0.04), None, 1.0).is_none() && between(None, None, 0.5).is_none());
        // the pivot itself stays where it is, the sky only turns
        let k = m(0.05).unwrap(); assert_eq!(k.point(k.p, false), k.p); assert_eq!(k.point([0.0; 3], true), [0.0; 3]);
    }
}
