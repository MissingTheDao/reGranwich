//! Stiff parts, step 1 (diagnostic, REGRANWICH_DIAG_NODES=1): do the vertices of one skeleton node move as one stiff piece from step to step, and how
//! far is today's straight-line blend from the turn at half time? Per (object, node) with 4 or more matched vertices. Hand-written.
use crate::blendcore::{RigidFit, VKey};
use crate::hfrblend::FrameKeys;
use std::collections::HashMap;

/// One node between two steps: vertices, largest distance from the stiff fit (game units), turn (degrees), largest picture error at half time (px).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Node { pub n: usize, pub resid: f64, pub deg: f64, pub mid_px: f64 }

/// The scale of the view's three axes (the game stretches x and y for the picture's shape), from a room's matrix.
pub fn scales(fk: &FrameKeys) -> Option<[f64; 3]> {
    let (_, (_, m)) = fk.rooms.iter().filter(|(_, (dome, _))| !dome).min_by_key(|(k, _)| **k)?;
    let s = [0, 3, 6].map(|i| (0..3).map(|j| (m[i + j] as f64).powi(2)).sum::<f64>().sqrt());
    s.iter().all(|x| *x > 1e-9 && x.is_finite()).then_some(s.map(|x| x / s[2]))
}
pub(crate) fn view(p: [f32; 3], f: f64, s: &[f64; 3]) -> [f64; 3] { let k = -(p[2] as f64) / f; [p[0] as f64 * k / s[0], p[1] as f64 * k / s[1], p[2] as f64] }

/// `pairs`: the stored (projected) positions in steps B and A.
pub fn node(pairs: &[([f32; 3], [f32; 3])], fb: f64, fa: f64, sb: &[f64; 3], sa: &[f64; 3]) -> Option<Node> {
    if pairs.len() < 4 { return None; }
    let v: Vec<([f64; 3], [f64; 3])> = pairs.iter().map(|(b, a)| (view(*b, fb, sb), view(*a, fa, sa))).collect();
    let r = RigidFit::fit_raw_pub(&v)?.rotation(); let n = v.len() as f64;
    let mean = |g: fn(&([f64; 3], [f64; 3])) -> [f64; 3]| -> [f64; 3] { std::array::from_fn(|c| v.iter().map(|p| g(p)[c]).sum::<f64>() / n) };
    let (cb, ca) = (mean(|p| p.0), mean(|p| p.1));
    let turn = |r: &[[f64; 3]; 3], p: &[f64; 3]| -> [f64; 3] { let d: [f64; 3] = std::array::from_fn(|c| p[c] - cb[c]); std::array::from_fn(|i| (0..3).map(|j| r[i][j] * d[j]).sum()) };
    // half the turn about the same axis
    let co = ((r[0][0] + r[1][1] + r[2][2] - 1.0) / 2.0).clamp(-1.0, 1.0); let ang = co.acos();
    let ax = [r[2][1] - r[1][2], r[0][2] - r[2][0], r[1][0] - r[0][1]]; let l = ax.iter().map(|x| x * x).sum::<f64>().sqrt();
    let half = if l > 1e-9 {
        let u = ax.map(|x| x / l); let (s, c) = (ang / 2.0).sin_cos(); let k = [[0.0, -u[2], u[1]], [u[2], 0.0, -u[0]], [-u[1], u[0], 0.0]];
        std::array::from_fn(|i| std::array::from_fn(|j| (i == j) as u32 as f64 * c + k[i][j] * s + u[i] * u[j] * (1.0 - c)))
    } else { [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] };
    let (mut resid, mut mid_px) = (0.0f64, 0.0f64); let (f, s) = ((fa + fb) / 2.0, [0, 1, 2].map(|i| (sa[i] + sb[i]) / 2.0));
    for (k, (b, a)) in v.iter().enumerate() {
        let q = turn(&r, b); resid = resid.max((0..3).map(|c| (q[c] + ca[c] - a[c]).powi(2)).sum::<f64>().sqrt());
        let h = turn(&half, b); let h: [f64; 3] = std::array::from_fn(|c| h[c] + (ca[c] + cb[c]) / 2.0);
        if h[2] >= -1.0 { continue; }
        let e = (0..2).map(|c| { let line = (pairs[k].0[c] as f64 + pairs[k].1[c] as f64) / 2.0; (h[c] * s[c] * -f / h[2] - line).powi(2) }).sum::<f64>().sqrt();
        mid_px = mid_px.max(e);
    }
    Some(Node { n: v.len(), resid, deg: ang.to_degrees(), mid_px })
}

pub fn on() -> bool { static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *O.get_or_init(|| std::env::var_os("REGRANWICH_DIAG_NODES").is_some()) }

/// One pair of steps; one line per node: build, object, node, vertices, distance, turn, picture error.
pub fn run(build: u32, a: (&[[f32; 3]], &[Option<VKey>], &FrameKeys), b: (&[[f32; 3]], &[Option<VKey>], &FrameKeys)) {
    let (Some(sa), Some(sb)) = (scales(a.2), scales(b.2)) else { return };
    let mut at: HashMap<VKey, [f32; 3]> = HashMap::new();
    for (p, k) in a.0.iter().zip(a.1) { if let Some(k) = k.filter(|k| k.class == 1 && p[2] < -1.0) { at.insert(k, *p); } }
    let mut g: std::collections::BTreeMap<(u32, u32), HashMap<VKey, ([f32; 3], [f32; 3])>> = Default::default(); let mut lone = 0;
    for (p, k) in b.0.iter().zip(b.1) { if let Some(k) = k.filter(|k| k.class == 1 && p[2] < -1.0) { match at.get(&k) { Some(q) => { g.entry((k.obj, k.node)).or_default().insert(k, (*p, *q)); } None => lone += 1 } } }
    let mut o = String::new(); let mut joint = 0;
    for ((obj, nd), m) in &g {
        // joint points lie between two nodes (0x408d00): not part of the stiff piece
        let v: Vec<_> = m.iter().filter(|(k, _)| !b.2.joints.contains(&k.id)).map(|(_, p)| *p).collect(); joint += m.len() - v.len();
        match node(&v, b.2.focal as f64, a.2.focal as f64, &sb, &sa) {
            Some(n) => o += &format!("node {build} {obj:x} {nd:x} {} {:.2} {:.2} {:.3}\n", n.n, n.resid, n.deg, n.mid_px),
            None => o += &format!("nodefew {build} {obj:x} {nd:x} {}\n", v.len()),
        }
    }
    eprint!("{o}"); if joint > 0 { eprintln!("nodejoint {build} {joint}"); } if lone > 0 { eprintln!("nodelone {build} {lone}"); }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_stiff_turn_and_a_bent_one() {
        let (f, s) = (500.0, [1.25, 2.0, 1.0]);
        let put = |p: [f64; 3]| -> [f32; 3] { let k = -f / p[2]; [(p[0] * s[0] * k) as f32, (p[1] * s[1] * k) as f32, p[2] as f32] };
        let pts = [[40.0, 0.0, 0.0], [-40.0, 10.0, 5.0], [0.0, 60.0, -20.0], [10.0, -30.0, 30.0], [25.0, 25.0, 0.0f64]];
        let rot = |p: [f64; 3], d: f64| { let (sn, c) = d.to_radians().sin_cos(); [p[0] * c - p[1] * sn, p[0] * sn + p[1] * c, p[2] - 600.0] };
        let mk = |d: f64| -> Vec<([f32; 3], [f32; 3])> { pts.iter().map(|p| (put(rot(*p, 0.0)), put(rot(*p, d)))).collect() };
        let n = node(&mk(30.0), f, f, &s, &s).unwrap();
        assert!(n.resid < 0.05 && (n.deg - 30.0).abs() < 0.05, "{n:?}");
        // the chord of a 30 degree turn lies 1 - cos 15 = 3.4 % of the arm inside it; the third point: arm (-7, 47) about the middle (7, 13), so
        // 1.62 units at 113 degrees = (0.65, 1.49), at depth 620 and scales 1.25 / 2: (0.65, 2.39) px = 2.48
        assert!((n.mid_px - 2.48).abs() < 0.03, "{n:?}");
        let still = node(&mk(0.0), f, f, &s, &s).unwrap(); assert!(still.resid < 0.05 && still.mid_px < 0.05 && still.deg < 0.1, "{still:?}");
        let mut b = mk(30.0); b[2].1 = put([0.0, 90.0, -600.0]); assert!(node(&b, f, f, &s, &s).unwrap().resid > 5.0, "not stiff");
        assert!(node(&mk(5.0)[..3], f, f, &s, &s).is_none());
    }
}
