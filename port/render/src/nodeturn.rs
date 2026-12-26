//! Stiff parts: a stiff body part (the vertices of one skeleton node, without the joint points) moves along its turn between two steps, not along
//! straight lines. Only the difference between the turn and the straight line is added to today's blend, so both ends stay bit-exact.
//! Joint points take the mean of the parts next to them (as the game places them: 0x408d00), touching points of two parts the mean of both.
use crate::blendcore::{Pair, RigidFit, VKey};
use crate::hfrblend::FrameKeys;
use crate::nodecensus::{scales, view};
use std::collections::{BTreeMap};
use crate::fasthash::{HashMap, HashSet};

/// A part must fit a stiff move to this many game units, turn less than this, and be off by this much at half time to be corrected.
const STIFF: f64 = 1.0;
const MAX_DEG: f64 = 90.0;
const MIN_PX: f64 = 0.25;

#[derive(Clone, Debug)]
struct Part { axis: [f64; 3], ang: f64, cb: [f64; 3], ca: [f64; 3] }

/// One corrected vertex: its position in B's view and the parts it follows, with their weights (`uses[first..first + n]`).
#[derive(Clone, Copy, Debug)]
struct Item { v: u32, p: [f64; 3], first: u32, n: u32 }

#[derive(Clone, Debug, Default)]
pub struct Turn {
    parts: Vec<Part>, items: Vec<Item>, uses: Vec<(u32, f64)>, f: [f64; 2], s: [[f64; 3]; 2], pub worst: f64,
    /// parts left alone because their points belong to another object or node in step A (object, node, points)
    pub switched: Vec<(u32, u32, u32)>,
}

/// Diagnostic, at half time in px: gaps between vertices of different parts at the same place in both steps, before and after; how far a
/// joint point is from the mean of the parts next to it; edges between a joint point and a part's point against the mean of their lengths
/// in the two steps (sum over all edges, before and after: not a consequence of the averaging); `space`: the same edges' lengths in space
/// (game units), which a stiff turn keeps while their length in the picture changes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cracks { pub pairs: u32, pub before: f64, pub after: f64, pub opened: u32, pub joints: u32, pub lag: f64, pub lagging: u32, pub edges: u32, pub edge_before: f64, pub edge_after: f64, pub space_before: f64, pub space_after: f64 }

type Next = HashMap<VKey, (usize, std::collections::BTreeSet<u32>)>;
/// Joint point -> (a vertex of it, the nodes whose own points share a triangle with it), on triangle lists.
fn neighbours(keys: &[Option<VKey>], fb: &FrameKeys) -> Next {
    let mut next = Next::default();
    for t in (0..keys.len() / 3 * 3).step_by(3) {
        for i in t..t + 3 {
            let Some(k) = keys[i].filter(|k| k.class == 1 && fb.joints.contains(&k.id)) else { continue };
            let e = next.entry(k).or_insert((i, Default::default()));
            for o in keys[t..t + 3].iter().flatten().filter(|o| o.class == 1 && o.obj == k.obj && !fb.joints.contains(&o.id)) { e.1.insert(o.node); }
        }
    }
    next
}
/// Pairs of vertices (one per key) of different nodes of one object, at the same place in both steps.
fn touching(pair: &Pair, b_pos: &[[f32; 3]], keys: &[Option<VKey>]) -> Vec<(usize, usize)> {
    let near = |p: [f32; 3], q: [f32; 3]| (p[0] - q[0]).hypot(p[1] - q[1]) < 0.5 && (p[2] - q[2]).abs() < 2.0;
    let mut grid: HashMap<(i32, i32), Vec<usize>> = HashMap::default(); let mut seen = HashSet::default(); let mut out = Vec::new();
    for (i, k) in keys.iter().enumerate() {
        let Some(k) = k.filter(|k| k.class == 1) else { continue };
        let Some((a, _)) = pair.source(i) else { continue };
        if !seen.insert(k) { continue; }
        let (x, y) = (b_pos[i][0].floor() as i32, b_pos[i][1].floor() as i32);
        for j in (-1..2).flat_map(|dx| (-1..2).map(move |dy| (x + dx, y + dy))).filter_map(|c| grid.get(&c)).flatten().copied() {
            let o = keys[j].unwrap(); if o.obj == k.obj && o.node != k.node && near(b_pos[i], b_pos[j]) && near(a, pair.source(j).unwrap().0) { out.push((i, j)); }
        }
        grid.entry((x, y)).or_default().push(i);
    }
    out
}

pub fn on() -> bool { static W: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *W.get_or_init(|| std::env::var("REGRANWICH_NODE_TURN").as_deref() != Ok("off")) }

fn rotate(u: &[f64; 3], ang: f64, p: [f64; 3]) -> [f64; 3] {
    let (s, c) = ang.sin_cos(); let d = (0..3).map(|i| u[i] * p[i]).sum::<f64>() * (1.0 - c);
    let x = [u[1] * p[2] - u[2] * p[1], u[2] * p[0] - u[0] * p[2], u[0] * p[1] - u[1] * p[0]];
    std::array::from_fn(|i| p[i] * c + x[i] * s + u[i] * d)
}

impl Turn {
    /// `a_keys` / `keys`: tick A's and B's vertices; `pair`: today's blend of B's. None: nothing to correct.
    pub fn new(pair: &Pair, b_pos: &[[f32; 3]], a_keys: &[Option<VKey>], keys: &[Option<VKey>], fa: &FrameKeys, fb: &FrameKeys) -> Option<Turn> {
        if !(fa.focal > 0.0 && fb.focal > 0.0) { return None; }
        let mut t = Turn { f: [fa.focal as f64, fb.focal as f64], s: [scales(fa)?, scales(fb)?], ..Turn::default() };
        let old: HashSet<(u32, u32, u64)> = a_keys.iter().flatten().filter(|k| k.class == 1).map(|k| (k.obj, k.node, k.id)).collect();
        let usable = |i: usize| b_pos[i][2] < -1.0 && pair.source(i).is_some_and(|(a, _)| a[2] < -1.0);
        let mut g: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new(); let mut seen = HashSet::default();
        for (i, k) in keys.iter().enumerate() {
            let Some(k) = k.filter(|k| k.class == 1) else { continue };
            if usable(i) && seen.insert(k) && k.node != 0 && !fb.joints.contains(&k.id) { g.entry((k.obj, k.node)).or_default().push(i); }
        }
        // one vertex per key: the parts it follows
        let mut follow: HashMap<VKey, Vec<(u32, f64)>> = HashMap::default(); let mut of: HashMap<(u32, u32), u32> = HashMap::default();
        for (&(obj, nd), vs) in &g {
            let own: Vec<usize> = vs.iter().copied().filter(|&i| pair.source(i).is_some_and(|x| !x.1)).collect();
            let away = own.iter().filter(|&&i| !old.contains(&(obj, nd, keys[i].unwrap().id))).count();
            let m: Vec<([f64; 3], [f64; 3])> = own.iter().map(|&i| (view(b_pos[i], t.f[1], &t.s[1]), view(pair.source(i).unwrap().0, t.f[0], &t.s[0]))).collect();
            let Some(p) = part(&m) else { continue };
            t.parts.push(p); let n = (t.parts.len() - 1) as u32;
            let off = vs.iter().map(|&i| { let d = t.bow(n, view(b_pos[i], t.f[1], &t.s[1]), 0.5); d[0].hypot(d[1]) }).fold(0.0, f64::max);
            if off < MIN_PX { t.parts.pop(); continue; }
            if away > 0 { t.parts.pop(); t.switched.push((obj, nd, away as u32)); continue; }
            t.worst = t.worst.max(off); of.insert((obj, nd), n);
            for &i in vs { follow.insert(keys[i].unwrap(), vec![(n, 1.0)]); }
        }
        if t.parts.is_empty() { return (!t.switched.is_empty()).then_some(t); }
        for (k, (i, nodes)) in neighbours(keys, fb) {
            if !usable(i) || nodes.is_empty() { continue; }
            follow.insert(k, nodes.iter().filter_map(|n| of.get(&(k.obj, *n)).map(|p| (*p, 1.0 / nodes.len() as f64))).collect());
        }
        // touching points: one group, one correction. With a joint point among them they follow the joint (both rules hold), else the mean of all
        let mut up: HashMap<usize, usize> = HashMap::default();
        fn top(up: &HashMap<usize, usize>, mut i: usize) -> usize { while let Some(&j) = up.get(&i) { if j == i { break; } i = j; } i }
        for (i, j) in touching(pair, b_pos, keys) {
            if !usable(i) || !usable(j) { continue; }
            for x in [i, j] { up.entry(x).or_insert(x); }
            let (a, b) = (top(&up, i), top(&up, j)); if a != b { up.insert(a.max(b), a.min(b)); }
        }
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for &i in up.keys() { groups.entry(top(&up, i)).or_default().push(i); }
        for m in groups.values() {
            let j: Vec<usize> = m.iter().copied().filter(|&i| fb.joints.contains(&keys[i].unwrap().id)).collect(); let from = if j.is_empty() { m } else { &j };
            let mut w: BTreeMap<u32, f64> = BTreeMap::new();
            // every part counts once, however many points it has there
            let mut per: BTreeMap<u32, u32> = BTreeMap::new(); for i in from { *per.entry(keys[*i].unwrap().node).or_default() += 1; }
            for i in from { let k = keys[*i].unwrap(); let share = 1.0 / (per.len() as f64 * per[&k.node] as f64); for (p, x) in follow.get(&k).into_iter().flatten() { *w.entry(*p).or_default() += x * share; } }
            for i in m { follow.insert(keys[*i].unwrap(), w.iter().map(|(p, x)| (*p, *x)).collect()); }
        }
        for (i, k) in keys.iter().enumerate() {
            let Some(u) = k.as_ref().and_then(|k| follow.get(k)).filter(|u| !u.is_empty()) else { continue };
            if !usable(i) { continue; }
            t.items.push(Item { v: i as u32, p: view(b_pos[i], t.f[1], &t.s[1]), first: t.uses.len() as u32, n: u.len() as u32 }); t.uses.extend(u);
        }
        Some(t)
    }

    /// The turn minus the straight way in space between the same two ends at time `t` (0 = A, 1 = B), as stored (x, y projected, depth), for a
    /// point at `p` in B's view. Only the turn: what the projection does to a straight way close to the camera (up to 422 px, step 312 of
    /// rec-pad1-acc, a part that did not turn) stays as the blend has it, because the rooms around the part are blended the same way.
    fn bow(&self, part: u32, p: [f64; 3], t: f64) -> [f64; 3] {
        let q = &self.parts[part as usize]; let d: [f64; 3] = std::array::from_fn(|i| p[i] - q.cb[i]);
        let at = |t: f64| -> [f64; 3] { let r = rotate(&q.axis, q.ang * (1.0 - t), d); std::array::from_fn(|i| r[i] + q.cb[i] + (q.ca[i] - q.cb[i]) * (1.0 - t)) };
        let put = |v: [f64; 3]| -> Option<[f64; 3]> {
            if !(v[2] < -1.0) { return None; }
            let k = (self.f[0] + (self.f[1] - self.f[0]) * t) / -v[2]; let s = |i: usize| self.s[0][i] + (self.s[1][i] - self.s[0][i]) * t;
            Some([v[0] * s(0) * k, v[1] * s(1) * k, v[2]])
        };
        let (a, b) = (at(0.0), at(1.0));
        match (put(at(t)), put(std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t))) { (Some(m), Some(l)) => std::array::from_fn(|i| m[i] - l[i]), _ => [0.0; 3] }
    }

    /// Adds the correction to the blended positions `v` at `alpha`; nothing at either end.
    pub fn bend(&self, alpha: f32, v: &mut [[f32; 3]]) {
        if !(alpha > 0.0 && alpha < 1.0) { return; }
        for it in &self.items {
            let mut d = [0.0; 3];
            for &(n, w) in &self.uses[it.first as usize..(it.first + it.n) as usize] { let b = self.bow(n, it.p, alpha as f64); for c in 0..3 { d[c] += b[c] * w; } }
            let o = &mut v[it.v as usize];
            if o[2] as f64 + d[2] < 0.0 { for c in 0..3 { o[c] += d[c] as f32; } }
        }
    }

    /// The crack counter, on triangle lists. `line`: today's blend at half time. The parts' own corrections are read back from bent points
    /// that follow one part alone, not from the weights.
    pub fn cracks(&self, pair: &Pair, line: &[[f32; 3]], b_pos: &[[f32; 3]], keys: &[Option<VKey>], fb: &FrameKeys) -> Cracks {
        let mut c = Cracks::default(); let mut v = line.to_vec(); self.bend(0.5, &mut v);
        let gap = |w: &[[f32; 3]], i: usize, j: usize| ((w[i][0] - w[j][0]) as f64).hypot((w[i][1] - w[j][1]) as f64);
        for (i, j) in touching(pair, b_pos, keys) {
            let (g0, g1) = (gap(line, i, j), gap(&v, i, j));
            c.pairs += 1; c.before = c.before.max(g0); c.after = c.after.max(g1); c.opened += (g1 > g0 + 0.5) as u32;
        }
        let mut of: HashMap<(u32, u32), u32> = HashMap::default();
        for it in self.items.iter().filter(|x| x.n == 1) { let (n, w) = self.uses[it.first as usize]; let k = keys[it.v as usize].unwrap(); if w == 1.0 && !fb.joints.contains(&k.id) { of.insert((k.obj, k.node), n); } }
        for (k, (i, nodes)) in neighbours(keys, fb) {
            if !(b_pos[i][2] < -1.0) || pair.source(i).is_none() { continue; }
            let parts: Vec<u32> = nodes.iter().filter_map(|n| of.get(&(k.obj, *n)).copied()).collect(); if parts.is_empty() { continue; }
            let p = view(b_pos[i], self.f[1], &self.s[1]); let mut m = [0.0; 2];
            for q in parts { let d = self.bow(q, p, 0.5); for x in 0..2 { m[x] += d[x] / nodes.len() as f64; } }
            let l = (m[0] - (v[i][0] - line[i][0]) as f64).hypot(m[1] - (v[i][1] - line[i][1]) as f64); c.joints += 1; c.lag = c.lag.max(l); c.lagging += (l > 0.5) as u32;
        }
        let (fm, sm) = ((self.f[0] + self.f[1]) / 2.0, [0, 1, 2].map(|i| (self.s[0][i] + self.s[1][i]) / 2.0));
        let long = |p: [f64; 3], q: [f64; 3]| (0..3).map(|i| (p[i] - q[i]).powi(2)).sum::<f64>().sqrt();
        let mut seen = HashSet::default();
        for t in (0..keys.len() / 3 * 3).step_by(3) {
            for (i, j) in [(t, t + 1), (t + 1, t + 2), (t + 2, t)] {
                let (Some(x), Some(y)) = (keys[i], keys[j]) else { continue };
                if x.class != 1 || y.class != 1 || fb.joints.contains(&x.id) == fb.joints.contains(&y.id) || !(of.contains_key(&(x.obj, x.node)) || of.contains_key(&(y.obj, y.node))) || !seen.insert(if x.id < y.id { (x, y) } else { (y, x) }) { continue; }
                let (Some((ai, _)), Some((aj, _))) = (pair.source(i), pair.source(j)) else { continue };
                let want = (gap(b_pos, i, j) + ((ai[0] - aj[0]) as f64).hypot((ai[1] - aj[1]) as f64)) / 2.0;
                c.edges += 1; c.edge_before += (gap(line, i, j) - want).abs(); c.edge_after += (gap(&v, i, j) - want).abs();
                let want = (long(view(b_pos[i], self.f[1], &self.s[1]), view(b_pos[j], self.f[1], &self.s[1])) + long(view(ai, self.f[0], &self.s[0]), view(aj, self.f[0], &self.s[0]))) / 2.0;
                let half = |w: &[[f32; 3]]| long(view(w[i], fm, &sm), view(w[j], fm, &sm)); c.space_before += (half(line) - want).abs(); c.space_after += (half(&v) - want).abs();
            }
        }
        c
    }
}

/// The turn from B to A of (B, A) point pairs, when they move as one stiff piece.
fn part(m: &[([f64; 3], [f64; 3])]) -> Option<Part> {
    if m.len() < 4 { return None; }
    let r = RigidFit::fit_raw_pub(m)?.rotation(); let n = m.len() as f64;
    let mean = |g: fn(&([f64; 3], [f64; 3])) -> [f64; 3]| -> [f64; 3] { std::array::from_fn(|c| m.iter().map(|p| g(p)[c]).sum::<f64>() / n) };
    let (cb, ca) = (mean(|p| p.0), mean(|p| p.1));
    let ax = [r[2][1] - r[1][2], r[0][2] - r[2][0], r[1][0] - r[0][1]]; let l = ax.iter().map(|x| x * x).sum::<f64>().sqrt();
    let ang = (l / 2.0).atan2((r[0][0] + r[1][1] + r[2][2] - 1.0) / 2.0);
    let p = Part { axis: if l > 1e-9 { ax.map(|x| x / l) } else { [0.0, 0.0, 1.0] }, ang: if l > 1e-9 { ang } else { 0.0 }, cb, ca };
    if !(ang.to_degrees() < MAX_DEG) { return None; }
    let stiff = m.iter().all(|(b, a)| { let q = rotate(&p.axis, p.ang, std::array::from_fn(|i| b[i] - cb[i])); (0..3).map(|i| (q[i] + ca[i] - a[i]).powi(2)).sum::<f64>().sqrt() <= STIFF });
    stiff.then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blendcore::{Index, Limits};
    const S: [f64; 3] = [1.25, 2.0, 1.0];
    const F: f64 = 500.0;
    fn put(p: [f64; 3]) -> [f32; 3] { let k = -F / p[2]; [(p[0] * S[0] * k) as f32, (p[1] * S[1] * k) as f32, p[2] as f32] }
    fn turned(p: [f64; 3], deg: f64) -> [f32; 3] { let q = rotate(&[0.0, 0.6, 0.8], deg.to_radians(), p); put([q[0], q[1], q[2] - 600.0]) }
    /// two triangles; the last vertex is a joint point when `joint`
    fn case(deg: f64, bent: bool, joint: bool) -> (Pair, Vec<[f32; 3]>, Vec<Option<VKey>>, FrameKeys, Vec<[f64; 3]>) {
        // the points' mean is 0, so the part turns about its middle
        let pts = vec![[40.0, 0.0, 0.0], [-40.0, 10.0, 5.0], [0.0, 60.0, -20.0], [10.0, -30.0, 30.0], [-10.0, -40.0, -15.0], [0.0, 0.0, 0.0f64]];
        let keys: Vec<Option<VKey>> = (0..6).map(|i| Some(VKey { class: 1, pass: 1, id: i, obj: 7, node: 9 })).collect();
        let mut a: Vec<[f32; 3]> = pts.iter().map(|p| turned(*p, 0.0)).collect(); let b: Vec<[f32; 3]> = pts.iter().map(|p| turned(*p, deg)).collect();
        if bent { a[2] = put([0.0, 90.0, -600.0]); }
        let mut fk = FrameKeys { focal: F as f32, ..FrameKeys::default() };
        let mut m = [0f32; 12]; for i in 0..3 { m[4 * i] = S[i] as f32; } fk.rooms.insert(1, (false, m));
        if joint { fk.joints.insert(0); }
        (Pair::new(&Index::build(&a, &keys), &b, &keys, &HashSet::default(), &Limits::off()), b, keys, fk, pts)
    }
    #[test]
    fn a_stiff_part_follows_its_turn_and_keeps_both_ends() {
        let (mut p, b, k, fk, pts) = case(30.0, false, false);
        let line = p.positions(0.5); let (a0, b1) = (p.positions(0.0), p.positions(1.0));
        p.turn = Some(Turn::new(&p, &b, &k, &k, &fk, &fk).expect("a fast turn"));
        assert_eq!((p.positions(0.0), p.positions(1.0)), (a0, b1), "the ends stay bit-exact");
        for al in [0.25f32, 0.5, 0.75] {
            // what is left is the projection of the straight way (at most 0.148 px here, worked out apart), left to the blend
            for (v, q) in p.positions(al).iter().zip(&pts) { let w = turned(*q, 30.0 * al as f64); assert!((v[0] - w[0]).hypot(v[1] - w[1]) < 0.15 && (v[2] - w[2]).abs() < 0.02, "{al}: {v:?} {w:?}"); }
        }
        let off = line.iter().zip(&pts).map(|(v, q)| { let w = turned(*q, 15.0); (v[0] - w[0]).hypot(v[1] - w[1]) }).fold(0f32, f32::max);
        assert!(off > 1.0, "the straight line is off without it: {off}");
    }
    #[test]
    fn coming_close_without_a_turn_is_not_corrected() {
        let (_, _, k, fk, pts) = case(0.0, false, false);
        let at = |z: f64| -> Vec<[f32; 3]> { pts.iter().map(|p| put([p[0] + 60.0, p[1], p[2] + z])).collect() }; let (a, b) = (at(-400.0), at(-80.0));
        let p = Pair::new(&Index::build(&a, &k), &b, &k, &HashSet::default(), &Limits::off());
        assert!(Turn::new(&p, &b, &k, &k, &fk, &fk).is_none());
    }
    #[test]
    fn slow_bent_and_switched_parts_stay_on_the_blend() {
        let (p, b, k, fk, _) = case(0.5, false, false); assert!(Turn::new(&p, &b, &k, &k, &fk, &fk).is_none(), "too little to correct");
        let (p, b, k, fk, _) = case(30.0, true, false); assert!(Turn::new(&p, &b, &k, &k, &fk, &fk).is_none(), "not stiff");
        // the points belong to another object in step A: left alone and listed
        let (p, b, k, fk, _) = case(30.0, false, false); let a: Vec<_> = k.iter().map(|k| k.map(|k| VKey { obj: 8, ..k })).collect();
        let t = Turn::new(&p, &b, &a, &k, &fk, &fk).unwrap(); assert!(t.items.is_empty() && t.switched == [(7, 9, 6)]);
    }
    #[test]
    fn a_joint_point_takes_the_mean_of_its_parts() {
        // vertex 0 is a joint point; its triangle holds two points of the turning part and, in a second triangle, two of a part that stands still
        let (_, mut b, mut k, mut fk, pts) = case(30.0, false, true); let mut a: Vec<[f32; 3]> = pts.iter().map(|p| turned(*p, 0.0)).collect();
        let still = [[90.0, 0.0, 0.0], [90.0, 20.0, 0.0f64]].map(|p| turned(p, 0.0));
        a.push(a[0]); b.push(b[0]); k.push(k[0]);
        for (i, q) in still.into_iter().enumerate() { a.push(q); b.push(q); k.push(Some(VKey { class: 1, pass: 1, id: 20 + i as u64, obj: 7, node: 10 })); }
        let mk = || Pair::new(&Index::build(&a, &k), &b, &k, &HashSet::default(), &Limits::off());
        let mut p = mk(); let line = p.positions(0.5); let t = Turn::new(&p, &b, &k, &k, &fk, &fk).unwrap(); let c = t.cracks(&p, &line, &b, &k, &fk);
        assert!(c.joints == 1 && c.lagging == 0 && c.lag < 0.01 && c.edges == 4, "{c:?}");
        let full = t.bow(0, view(b[0], F, &S), 0.5); p.turn = Some(t); let v = p.positions(0.5);
        assert!((v[0][0] - line[0][0] - full[0] as f32 / 2.0).abs() < 0.01 && v[0] == v[6] && v[7] == line[7], "half of the one part's correction, at every copy of the point");
        assert!((full[0] as f32).hypot(full[1] as f32) > 1.0);
        // no joint: the same point follows its own part whole
        fk.joints.clear(); let mut p = mk(); p.turn = Turn::new(&p, &b, &k, &k, &fk, &fk); assert!((p.positions(0.5)[0][0] - line[0][0]).abs() > (v[0][0] - line[0][0]).abs());
    }
    #[test]
    fn touching_points_stay_together_and_the_counter_sees_a_crack() {
        let (_, mut b, mut k, fk, pts) = case(30.0, false, false);
        // a second, unmoving-with-it part of three vertices (too few to correct) that touches vertex 0 in both steps
        let mut a: Vec<[f32; 3]> = pts.iter().map(|p| turned(*p, 0.0)).collect();
        for i in 0..3u64 { a.push(a[0]); b.push(b[0]); k.push(Some(VKey { class: 1, pass: 1, id: 20 + i, obj: 7, node: 10 })); }
        let p = Pair::new(&Index::build(&a, &k), &b, &k, &HashSet::default(), &Limits::off()); let mut t = Turn::new(&p, &b, &k, &k, &fk, &fk).unwrap();
        let line = p.positions(0.5); let c = t.cracks(&p, &line, &b, &k, &fk);
        assert!(c.pairs == 3 && c.opened == 0 && c.after < 0.01, "{c:?}"); let mut v = line.clone(); t.bend(0.5, &mut v); assert_ne!(v[0], line[0]);
        // the counter itself: with the second part's points left behind it must report three gaps
        t.items.retain(|x| x.v < 6); let c = t.cracks(&p, &line, &b, &k, &fk);
        assert!(c.opened == 3 && c.before < 0.01 && c.after > 0.1, "{c:?}");
    }
}
