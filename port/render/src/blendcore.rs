//! smooth frames phase 2 blend core (pure, address-free): positions of frame B lerped from the previous tick's frame A
//! by vertex key. `Pair::new` runs once per (A, B) pair,
//! `Pair::positions` once per vblank.

use crate::fasthash::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct VKey {
    /// 0 world, 1 characters and objects, 2 sprites, 3 shadows and marks on the ground, 4 flat 2D at depth 0 (cinema bars: no depth guard)
    pub class: u8,
    pub pass: u32,
    pub id: u64,
    /// the object group (class 1: the root of the character's node chain): jump test and whole-object snaps
    pub obj: u32,
    /// the skeleton node (class 1; 0 for world): unmatched vertices move with their node's matched ones
    pub node: u32,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stats {
    pub blended: u32,
    pub unkeyed: u32,
    pub unmatched: u32,
    pub ambiguous: u32,
    pub dup_in_b: u32,
    pub dup_in_a: u32,
    pub jumped: u32,
    pub non_finite: u32,
    pub far: u32,
    pub obj_dup: u32,
    /// vertices of an object group snapped by the deformation test
    pub deform: u32,
    /// unmatched class-1 vertices given a tick-A estimate: B plus the mean A - B offset of their node's (else their
    /// object group's) blended vertices (they otherwise stay at B inside a blended mesh)
    pub estimated: u32,
    /// of `estimated`: object vertices whose node had no blended vertex (the root group's mean used)
    pub est_root: u32,
    /// estimates from a node's rigid fit (rotation + translation) instead of its mean offset
    pub est_rigid: u32,
    /// estimates refused because their depth was not in front of the camera (view depth must be < 0; 0x408990 / 0x408d00
    /// clamp depth >= 0): the vertex keeps B
    pub est_behind: u32,
    /// sprite corners (class 2) kept at B because another corner of their quad (same record) did not blend
    pub sprite_partial: u32,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    pos: [f32; 3],
    conflict: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_disp: f32,
    /// pose-switch snap (a character's shape collapsed between two poses): an object group (character) with at least 8 fully
    /// matched triangles of which this share or more collapse (an alpha-0.5 edge below half its A / B length) snaps
    /// rigidly: B's pose, offset by (1 - alpha) x the mean A - B of its matched vertices. INFINITY = off.
    pub collapse_share: f32,
    /// ... and at least this many collapsing triangles (on small meshes the share alone snaps on
    /// one or two folding triangles; seen: a 22-triangle object with 2 folding snapped every 2-4 builds)
    pub collapse_min: u32,
    /// unmatched object vertices: the node's rigid fit of its matched B -> A vertices (>= 3, not collinear) instead of
    /// the mean offset
    pub rigid_est: bool,
    /// view depth must be in front of the camera (< 0) in A and B for a vertex to blend or get an estimate; 0x408990 /
    /// 0x408d00 replace depth >= 0 by a constant, so such a vertex keeps B (`est_behind` for estimates, `non_finite`)
    pub front: bool,
}

impl Limits {
    /// no guard, no deformation snap (tests of the other rules)
    pub fn off() -> Limits { Limits { max_disp: f32::INFINITY, collapse_share: f32::INFINITY, collapse_min: 0, rigid_est: false, front: false } }
}

pub struct Index {
    by_key: HashMap<(u8, u32, u64), Entry>,
    by_id: HashMap<(u8, u64), Entry>,
}

impl Index {
    /// The tick-A position of a key as the pair would use it (diagnostics): (pass, id) first, else the unique id.
    pub fn lookup(&self, k: &VKey) -> Option<[f32; 3]> {
        match self.by_key.get(&(k.class, k.pass, k.id)) {
            Some(e) => (!e.conflict).then_some(e.pos),
            None => self.by_id.get(&(k.class, k.id)).filter(|e| !e.conflict).map(|e| e.pos),
        }
    }

    pub fn build(pos: &[[f32; 3]], keys: &[Option<VKey>]) -> Index {
        let mut by_key: HashMap<(u8, u32, u64), Entry> = HashMap::default();
        let mut by_id: HashMap<(u8, u64), Entry> = HashMap::default();
        for (k, p) in keys.iter().zip(pos) {
            let Some(k) = k else { continue };
            for e in [by_key.entry((k.class, k.pass, k.id)).or_insert(Entry { pos: *p, conflict: false }),
                      by_id.entry((k.class, k.id)).or_insert(Entry { pos: *p, conflict: false })] {
                if bits(e.pos) != bits(*p) { e.conflict = true; }
            }
        }
        Index { by_key, by_id }
    }
}

fn bits(p: [f32; 3]) -> [u32; 3] { p.map(f32::to_bits) }

fn is_finite(pos: [f32; 3]) -> bool {
    pos.iter().all(|&x| x.is_finite() && x.abs() < 3.0e38)
}

/// A rigid transform A = R B + t fitted to point pairs (least squares, Horn's closed-form quaternion method).
#[derive(Clone, Copy, Debug)]
pub struct RigidFit { r: [[f64; 3]; 3], t: [f64; 3] }
impl RigidFit {
    /// None below 3 pairs, or when the B points are (nearly) collinear (the rotation is then not determined).
    pub fn fit(pairs: &[([f64; 3], [f64; 3])]) -> Option<RigidFit> {
        let f = Self::fit_raw(pairs)?;
        let (mut cb, mut ca) = ([0.0; 3], [0.0; 3]);
        let n = pairs.len();
        for (b, a) in pairs { for c in 0..3 { cb[c] += b[c] / n as f64; ca[c] += a[c] / n as f64; } }
        let (mut rf, mut rt) = (0.0f64, 0.0f64);
        for (b, a) in pairs {
            let q = f.apply(b.map(|x| x as f32)).map(|x| x as f64);
            for c in 0..3 { rf += (q[c] - a[c]).powi(2); rt += (b[c] + ca[c] - cb[c] - a[c]).powi(2); }
        }
        if !(rt > 1e-6) || !(rf <= 0.25 * rt) { return None; }
        Some(f)
    }
    pub fn rotation(&self) -> [[f64; 3]; 3] { self.r }
    pub fn fit_raw_pub(pairs: &[([f64; 3], [f64; 3])]) -> Option<RigidFit> { Self::fit_raw(pairs) }
    fn fit_raw(pairs: &[([f64; 3], [f64; 3])]) -> Option<RigidFit> {
        let n = pairs.len();
        if n < 3 { return None; }
        let mut cb = [0.0; 3]; let mut ca = [0.0; 3];
        for (b, a) in pairs { for c in 0..3 { cb[c] += b[c] / n as f64; ca[c] += a[c] / n as f64; } }
        // cross-covariance S[i][j] = sum (b - cb)_i (a - ca)_j; B spread for the collinearity test
        let mut sm = [[0.0f64; 3]; 3]; let mut cov = [[0.0f64; 3]; 3];
        for (b, a) in pairs {
            let (x, y) = ([0, 1, 2].map(|c| b[c] - cb[c]), [0, 1, 2].map(|c| a[c] - ca[c]));
            for i in 0..3 { for j in 0..3 { sm[i][j] += x[i] * y[j]; cov[i][j] += x[i] * x[j]; } }
        }
        // collinear (or a single point): the second largest spread is tiny against the largest
        let tr = cov[0][0] + cov[1][1] + cov[2][2];
        let m2 = cov[0][0] * cov[1][1] - cov[0][1] * cov[1][0] + cov[0][0] * cov[2][2] - cov[0][2] * cov[2][0] + cov[1][1] * cov[2][2] - cov[1][2] * cov[2][1];
        if !(tr > 1e-9) || m2 < 1e-6 * tr * tr { return None; }
        let [[sxx, sxy, sxz], [syx, syy, syz], [szx, szy, szz]] = sm;
        let nm = [
            [sxx + syy + szz, syz - szy, szx - sxz, sxy - syx],
            [syz - szy, sxx - syy - szz, sxy + syx, szx + sxz],
            [szx - sxz, sxy + syx, -sxx + syy - szz, syz + szy],
            [sxy - syx, szx + sxz, syz + szy, -sxx - syy + szz],
        ];
        // the largest eigenvalue's eigenvector: power iteration on N + c I (c >= the spectral radius bound)
        let c = nm.iter().map(|r| r.iter().map(|x| x.abs()).sum::<f64>()).fold(0.0, f64::max);
        let mut q = [1.0, 0.1, 0.01, 0.001];
        for _ in 0..1000 {
            let mut v = [0.0; 4];
            for i in 0..4 { v[i] = c * q[i] + (0..4).map(|j| nm[i][j] * q[j]).sum::<f64>(); }
            let l = v.iter().map(|x| x * x).sum::<f64>().sqrt();
            if !(l > 0.0) { return None; }
            q = v.map(|x| x / l);
        }
        let [w, x, y, z] = q;
        let r = [
            [w * w + x * x - y * y - z * z, 2.0 * (x * y - w * z), 2.0 * (x * z + w * y)],
            [2.0 * (x * y + w * z), w * w - x * x + y * y - z * z, 2.0 * (y * z - w * x)],
            [2.0 * (x * z - w * y), 2.0 * (y * z + w * x), w * w - x * x - y * y + z * z],
        ];
        let t = [0, 1, 2].map(|i| ca[i] - (0..3).map(|j| r[i][j] * cb[j]).sum::<f64>());
        Some(RigidFit { r, t })
    }
    /// The fit without the better-than-translation guard (a static world under a camera move: any motion, including a
    /// pure translation, is the answer); None below 3 pairs, collinear, or an RMS residual above 4 units.
    pub fn fit_any(pairs: &[([f64; 3], [f64; 3])]) -> Option<RigidFit> {
        let n = pairs.len();
        if n < 3 { return None; }
        let mut cb = [0.0; 3]; let mut ca = [0.0; 3];
        for (b, a) in pairs { for c in 0..3 { cb[c] += b[c] / n as f64; ca[c] += a[c] / n as f64; } }
        // pure translation first (exact for a moving, non-turning camera)
        let mut rt = 0.0;
        for (b, a) in pairs { for c in 0..3 { rt += (b[c] + ca[c] - cb[c] - a[c]).powi(2); } }
        if (rt / n as f64).sqrt() <= 4.0 { return Some(RigidFit { r: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], t: [0, 1, 2].map(|c| ca[c] - cb[c]) }); }
        let f = Self::fit_raw(pairs)?;
        let mut rf = 0.0;
        for (b, a) in pairs { let q = f.apply(b.map(|x| x as f32)); for c in 0..3 { rf += (q[c] as f64 - a[c]).powi(2); } }
        ((rf / n as f64).sqrt() <= 4.0).then_some(f)
    }
    pub fn apply(&self, p: [f32; 3]) -> [f32; 3] {
        let p = p.map(|x| x as f64);
        [0, 1, 2].map(|i| ((0..3).map(|j| self.r[i][j] * p[j]).sum::<f64>() + self.t[i]) as f32)
    }
}

/// Room vertices: where a room's vertices were in tick A, from the rooms' own view matrices.
/// Rooms don't deform (checked over whole levels), so view A = M(A) x M(B)^-1 x view B, without any matching.
#[derive(Clone, Debug, Default)]
pub struct Place { limbs: HashMap<(u32, u32), [f64; 12]>, first: HashMap<u64, (VKey, [f32; 3])>, by_pass: HashMap<u32, [f64; 12]>, other: Option<[f64; 12]>, fa: f64, fb: f64, /* corners behind the last view: their place in it, by index (nearcut::split) */ pub hidden: std::collections::HashMap<u32, [f32; 3]> }

/// `placed` world vertices, `fresh` of them without a tick-A position before; `checked` against the matched tick-A
/// position: `bad` = more than 1 px away, `worst` px.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlaceStats { pub placed: u32, pub fresh: u32, pub checked: u32, pub bad: u32, pub worst: f64, pub limb: u32, pub limb_checked: u32, pub limb_bad: u32, pub limb_worst: f64, pub hidden: u32 }

/// a room's view matrix as 0x4095e0 / 0x408d00 use it: rows m[0..3], m[3..6], m[6..9], translation m[9..12]
pub(crate) fn delta(a: &[f32; 12], b: &[f32; 12]) -> Option<[f64; 12]> {
    let (a, b) = (a.map(f64::from), b.map(f64::from));
    let c = |i: usize, j: usize| b[3 * ((i + 1) % 3) + (j + 1) % 3] * b[3 * ((i + 2) % 3) + (j + 2) % 3] - b[3 * ((i + 1) % 3) + (j + 2) % 3] * b[3 * ((i + 2) % 3) + (j + 1) % 3];
    let det: f64 = (0..3).map(|j| b[j] * c(0, j)).sum();
    if !det.is_finite() || det.abs() < 1e-9 { return None; }
    let mut d = [0.0; 12];
    for i in 0..3 { for j in 0..3 { d[3 * i + j] = (0..3).map(|k| a[3 * i + k] * c(j, k)).sum::<f64>() / det; } }
    for i in 0..3 { d[9 + i] = a[9 + i] - (0..3).map(|k| d[3 * i + k] * b[9 + k]).sum::<f64>(); }
    d.iter().all(|x| x.is_finite()).then_some(d)
}

impl Place {
    /// `rooms`: pass -> (is a sky dome, view matrix); `fa` / `fb` the projection factors. A room that tick A did not draw
    /// takes the camera's own move, from a room both ticks drew (never from a dome, which follows the camera).
    pub fn new(a: &HashMap<u32, (bool, [f32; 12])>, b: &HashMap<u32, (bool, [f32; 12])>, fa: f32, fb: f32) -> Option<Place> {
        if !(fa > 0.0 && fb > 0.0) { return None; }
        let mut p = Place { fa: fa as f64, fb: fb as f64, ..Place::default() };
        let mut ks: Vec<_> = b.keys().copied().collect(); ks.sort_unstable();
        for k in ks {
            let ((dome, mb), Some((_, ma))) = (b[&k], a.get(&k)) else { continue };
            if let Some(d) = delta(ma, &mb) { if !dome && p.other.is_none() { p.other = Some(d); } p.by_pass.insert(k, d); }
        }
        if let Some(o) = p.other { for (k, (dome, _)) in b { if !dome && !a.contains_key(k) { p.by_pass.insert(*k, o); } } }
        Some(p)
    }
    /// The body parts both ticks drew: like the rooms, by their matrices. `first`: a joint point's id -> the key that placed it before and where.
    pub fn limbs(mut self, a: &HashMap<(u32, u32), [f32; 12]>, b: &HashMap<(u32, u32), [f32; 12]>, first: &HashMap<u64, (VKey, [f32; 3])>) -> Place {
        self.limbs = b.iter().filter_map(|(k, mb)| Some((*k, delta(a.get(k)?, mb)?))).collect(); self.first = first.clone(); self
    }
    /// a point of tick B's view space in tick A's, by its room
    pub fn old(&self, pass: u32, p: [f64; 3]) -> Option<[f64; 3]> { let d = self.by_pass.get(&pass)?; Some(std::array::from_fn(|i| d[3 * i] * p[0] + d[3 * i + 1] * p[1] + d[3 * i + 2] * p[2] + d[9 + i])) }
    /// the tick-A position of an object's point; a joint point takes the mean of its two parts, as the game places it (0x408d00)
    pub fn limb(&self, k: &VKey, joints: &HashSet<u64>, v: [f32; 3]) -> Option<[f32; 3]> {
        let d = self.limbs.get(&(k.obj, k.node))?;
        if !joints.contains(&k.id) { return self.via(d, v); }
        // v = (its own placement + the other part's, cut to whole numbers) / 2
        let (n, q) = self.first.get(&k.id)?;
        if n.id == k.id { return None; }
        let p = self.via(d, std::array::from_fn(|i| 2.0 * v[i] - q[i].trunc()))?; let q = self.limb(n, joints, *q)?;
        Some(std::array::from_fn(|i| (p[i] + q[i].trunc()) * 0.5))
    }
    /// where a standing point of tick B's view lies in tick A's, by the camera's move alone (the fade-out, called with A and B swapped)
    pub fn by_camera(&self, v: [f32; 3]) -> Option<[f32; 3]> { self.via(self.other.as_ref()?, v) }
    /// the tick-A position (as stored: x, y projected, depth) of a vertex stored at `v` in tick B; both in front of the camera
    pub fn at(&self, pass: u32, v: [f32; 3]) -> Option<[f32; 3]> {
        self.via(self.by_pass.get(&pass)?, v)
    }
    fn via(&self, d: &[f64; 12], v: [f32; 3]) -> Option<[f32; 3]> {
        if !is_finite(v) || v[2] >= 0.0 { return None; }
        let z = v[2] as f64; let p = [v[0] as f64 * -z / self.fb, v[1] as f64 * -z / self.fb, z];
        let q: [f64; 3] = std::array::from_fn(|i| d[3 * i] * p[0] + d[3 * i + 1] * p[1] + d[3 * i + 2] * p[2] + d[9 + i]);
        if q[2] >= 0.0 { return None; }
        let r = [(q[0] * -self.fa / q[2]) as f32, (q[1] * -self.fa / q[2]) as f32, q[2] as f32];
        is_finite(r).then_some(r)
    }
}

pub struct Pair {
    /// room walls the camera passes in this step (nearcut::passed)
    pub passed: Vec<(u32, u32)>,
    src: Vec<Option<[f32; 3]>>,
    /// a rigidly snapped vertex: its group's mean A - B offset (drawn at B + (1 - alpha) x offset)
    rigid: Vec<Option<[f32; 3]>>,
    /// the object groups snapped by the pose-switch rule (diagnostic log)
    pub snapped: Vec<u32>,
    b: Vec<[f32; 3]>,
    pub stats: Stats,
    /// per vertex: its A position is an estimate (unmatched object vertex by node / object, or world flood fill)
    est: Vec<bool>,
    /// placed by its body part's matrix: exact, but without a point of its own in tick A
    limb: Vec<bool>,
    /// room vertices: what the placement did
    pub place: PlaceStats,
    /// stiff parts in fast turns, on top of the blend
    pub turn: Option<crate::nodeturn::Turn>,
}

impl Pair {
    pub fn new(a: &Index, b_pos: &[[f32; 3]], b_keys: &[Option<VKey>], jumped: &HashSet<u32>, lim: &Limits) -> Pair { Pair::new_placed(a, b_pos, b_keys, jumped, lim, None, &HashSet::default()) }
    /// as `new`, with the world vertices placed by their rooms' matrices (room vertices) where that is possible
    pub fn new_placed(a: &Index, b_pos: &[[f32; 3]], b_keys: &[Option<VKey>], jumped: &HashSet<u32>, lim: &Limits, place: Option<&Place>, joints: &HashSet<u64>) -> Pair {
        let mut stats = Stats::default();
        let mut src: Vec<Option<[f32; 3]>> = Vec::with_capacity(b_pos.len());
        let mut unmatched_obj: Vec<usize> = Vec::new();
        // world vertices without a tick-A position that may get one from their triangle: unmatched or unkeyed
        let mut world_est: Vec<bool> = vec![false; b_pos.len()];
        let mut b = Vec::with_capacity(b_pos.len());

        // Compute dup-object set
        let mut b_first: HashMap<VKey, ([u32; 3], bool)> = HashMap::default();
        for (k, p) in b_keys.iter().zip(b_pos) {
            let Some(k) = k else { continue };
            let e = b_first.entry(*k).or_insert((bits(*p), false));
            if e.0 != bits(*p) { e.1 = true; }
        }

        let mut dup_obj: HashSet<u32> = HashSet::default();
        for (k, _) in b_keys.iter().zip(b_pos) {
            let Some(k) = k else { continue };
            if k.class == 1 {
                // duplicated in B, or the A lookup ends in dup_in_a / ambiguous
                let dup_b = b_first.get(k).is_some_and(|e| e.1);
                let dup_a = match a.by_key.get(&(k.class, k.pass, k.id)) {
                    Some(e) => e.conflict,
                    None => a.by_id.get(&(k.class, k.id)).is_some_and(|e| e.conflict),
                };
                if dup_b || dup_a { dup_obj.insert(k.obj); }
            }
        }

        // Precompute src and b
        for (&key, &pos) in b_keys.iter().zip(b_pos) {
            let output = pos;
            let mut src_pos = None;

            if key.is_none() {
                stats.unkeyed += 1;
                world_est[src.len()] = true;
            } else {
                let k = key.unwrap();
                let id_tuple = (k.class, k.id);

                // Check dup_in_b
                if k.class == 1 && dup_obj.contains(&k.obj) {
                    stats.obj_dup += 1;
                } else if b_first.get(&k).is_some_and(|e| e.1) {
                    stats.dup_in_b += 1;
                } else if (k.class == 1 || k.class == 3) && jumped.contains(&k.obj) {
                    stats.jumped += 1;
                } else {
                    // Look up in A by (class, pass, id)
                    let key_tuple = (k.class, k.pass, k.id);
                    if let Some(entry) = a.by_key.get(&key_tuple) {
                        if entry.conflict {
                            stats.dup_in_a += 1;
                        } else if !is_finite(entry.pos) || !is_finite(output) || (lim.front && k.class != 4 && !(entry.pos[2] < 0.0 && output[2] < 0.0)) {
                            stats.non_finite += 1;
                        } else {
                            // Check max_disp constraint
                            let dx = entry.pos[0] - output[0];
                            let dy = entry.pos[1] - output[1];
                            let dist_sq = dx * dx + dy * dy;
                            if dist_sq > lim.max_disp * lim.max_disp {
                                stats.far += 1;
                            } else {
                                src_pos = Some(entry.pos);
                                stats.blended += 1;
                            }
                        }
                    } else {
                        // Fallback: look up by (class, id)
                        if let Some(entry) = a.by_id.get(&id_tuple) {
                            if entry.conflict {
                                stats.ambiguous += 1;
                            } else if !is_finite(entry.pos) || !is_finite(output) || (lim.front && k.class != 4 && !(entry.pos[2] < 0.0 && output[2] < 0.0)) {
                                stats.non_finite += 1;
                            } else {
                                // Check max_disp constraint
                                let dx = entry.pos[0] - output[0];
                                let dy = entry.pos[1] - output[1];
                                let dist_sq = dx * dx + dy * dy;
                                if dist_sq > lim.max_disp * lim.max_disp {
                                    stats.far += 1;
                                } else {
                                    src_pos = Some(entry.pos);
                                    stats.blended += 1;
                                }
                            }
                        } else {
                            stats.unmatched += 1;
                            if k.class == 1 { unmatched_obj.push(src.len()); } else if k.class == 0 { world_est[src.len()] = true; }
                        }
                    }
                }
            }

            src.push(src_pos);
            b.push(output);
        }

        let mut ps = PlaceStats::default();
        if let Some(pl) = place {
            for (i, k) in b_keys.iter().enumerate() {
                // a body part's points: checked against the matched ones only (they keep their match)
                if let (Some(k), Some(q)) = (k.filter(|k| k.class == 1), src[i]) {
                    if let Some(p) = pl.limb(&k, joints, b[i]) { let e = ((p[0] - q[0]) as f64).hypot((p[1] - q[1]) as f64); ps.limb_checked += 1; ps.limb_bad += (e > 1.0) as u32; ps.limb_worst = ps.limb_worst.max(e); }
                }
                let Some(k) = k.filter(|k| k.class == 0) else { continue };
                if let Some(p) = pl.hidden.get(&(i as u32)) { src[i] = Some(*p); world_est[i] = false; ps.hidden += 1; continue; }
                let Some(p) = pl.at(k.pass, b[i]) else { continue };
                if let Some(q) = src[i] { let e = ((p[0] - q[0]) as f64).hypot((p[1] - q[1]) as f64); ps.checked += 1; ps.bad += (e > 1.0) as u32; ps.worst = ps.worst.max(e); }
                // no limit for how far it moved: the place is exact. With one, a corner near the camera was estimated by its neighbours' small move instead, and its
                // triangle lay across the picture while the camera turned fast (2026-12-29)
                if src[i].is_none() { ps.fresh += 1; stats.blended += 1; }
                src[i] = Some(p); world_est[i] = false; ps.placed += 1;
            }
        }

        let mut est_v: Vec<usize> = Vec::new(); let mut by_limb: Vec<usize> = Vec::new();
        // unmatched object vertices move with their node (else their object group): B + mean (A - B) of its blended ones
        if !unmatched_obj.is_empty() {
            let mut by_node: HashMap<u32, ([f64; 3], u32)> = HashMap::default();
            let mut by_obj: HashMap<u32, ([f64; 3], u32)> = HashMap::default();
            // the node's matched (B, A) pairs: a rigid fit (rotation + translation) when it has >= 3 (
            // the mean offset is wrong when the node turns)
            let mut node_pairs: HashMap<u32, Vec<([f64; 3], [f64; 3])>> = HashMap::default();
            for (i, k) in b_keys.iter().enumerate() {
                if let (Some(k), Some(a)) = (k, src[i]) {
                    if k.class != 1 { continue; }
                    for (m, g) in [(&mut by_node, k.node), (&mut by_obj, k.obj)] {
                        let e = m.entry(g).or_insert(([0.0; 3], 0));
                        for c in 0..3 { e.0[c] += (a[c] - b[i][c]) as f64; }
                        e.1 += 1;
                    }
                    if lim.rigid_est && k.node != 0 { node_pairs.entry(k.node).or_default().push((b[i].map(|x| x as f64), a.map(|x| x as f64))); }
                }
            }
            let fits: HashMap<u32, RigidFit> = node_pairs.iter().filter_map(|(n, p)| RigidFit::fit(p).map(|f| (*n, f))).collect();
            for i in unmatched_obj {
                let k = b_keys[i].unwrap();
                // where its body part was, if both ticks drew the part
                if let Some(p) = place.and_then(|pl| pl.limb(&k, joints, b[i])).filter(|p| (p[0] - b[i][0]).hypot(p[1] - b[i][1]) <= lim.max_disp) {
                    src[i] = Some(p); by_limb.push(i); ps.limb += 1; continue;
                }
                let node = by_node.get(&k.node).filter(|_| k.node != 0);
                let fit = fits.get(&k.node).filter(|_| k.node != 0);
                if let Some(f) = fit {
                    let est = f.apply(b[i]);
                    if lim.front && !(est[2] < 0.0) { stats.est_behind += 1; continue; }
                    src[i] = Some(est);
                    est_v.push(i);
                    stats.estimated += 1;
                    stats.est_rigid += 1;
                } else if let Some((d, n)) = node.or_else(|| by_obj.get(&k.obj)) {
                    let est = [0, 1, 2].map(|c| b[i][c] + (d[c] / *n as f64) as f32);
                    if lim.front && !(est[2] < 0.0) { stats.est_behind += 1; continue; }
                    src[i] = Some(est);
                    est_v.push(i);
                    stats.estimated += 1;
                    if node.is_none() { stats.est_root += 1; }
                }
            }
        }
        // world triangles mixing matched and estimable vertices (new polygons sharing corners, clipper vertices): the
        // estimable ones move by the mean A - B offset of the triangle's matched corners. One estimate per key (unkeyed:
        // per B position), applied to every occurrence of that key afterwards, so shared edges never crack.
        #[derive(PartialEq, Eq, Hash)]
        enum WId { Key(VKey), Pos([u32; 3]) }
        let wid = |k: usize| match b_keys[k] { Some(x) => WId::Key(x), None => WId::Pos(b[k].map(f32::to_bits)) };
        // flood fill: in each pass, a world triangle with positioned corners gives its unpositioned estimable corners the
        // mean A - B of the positioned ones (one estimate per key / position), until nothing changes; connected new
        // geometry so moves consistently with the matched geometry it touches
        let mut est_of: HashMap<WId, Option<[f32; 3]>> = HashMap::default();
        for _ in 0..16 {
            let mut changed = false;
            for i in (0..b.len() / 3 * 3).step_by(3) {
                if !(i..i + 3).any(|k| b_keys[k].is_some_and(|x| x.class == 0)) { continue; }
                let pos = |k: usize| src[k].or_else(|| if world_est[k] { est_of.get(&wid(k)).copied().flatten() } else { None });
                let m: Vec<(usize, [f32; 3])> = (i..i + 3).filter_map(|k| pos(k).map(|p| (k, p))).collect();
                let e: Vec<usize> = (i..i + 3).filter(|&k| src[k].is_none() && world_est[k] && !est_of.contains_key(&wid(k))).collect();
                if m.is_empty() || e.is_empty() { continue; }
                let d = [0, 1, 2].map(|c| m.iter().map(|(k, p)| p[c] - b[*k][c]).sum::<f32>() / m.len() as f32);
                for k in e {
                    let est = [0, 1, 2].map(|c| b[k][c] + d[c]);
                    // the depth guard: an estimate at or behind the camera keeps B
                    est_of.insert(wid(k), (!lim.front || est[2] < 0.0).then_some(est));
                    changed = true;
                }
            }
            if !changed { break; }
        }
        if !est_of.is_empty() {
            for k in 0..b.len() {
                if src[k].is_some() || !world_est[k] { continue; }
                match est_of.get(&wid(k)) {
                    Some(Some(est)) => { src[k] = Some(*est); est_v.push(k); stats.estimated += 1; }
                    Some(None) => stats.est_behind += 1,
                    None => {}
                }
            }
        }
        // pose-switch snap: per object group, the share of its fully matched triangles that collapse at alpha 0.5
        let mut rigid: Vec<Option<[f32; 3]>> = vec![None; b.len()];
        if lim.collapse_share.is_finite() {
            let e3 = |p: [f32; 3], q: [f32; 3]| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
            let mut share: HashMap<u32, (u32, u32)> = HashMap::default();
            for i in (0..b.len() / 3 * 3).step_by(3) {
                let ks = [b_keys[i], b_keys[i + 1], b_keys[i + 2]];
                if !ks.iter().all(|k| k.is_some_and(|k| k.class == 1)) || !(i..i + 3).all(|k| src[k].is_some()) { continue; }
                let a = [0, 1, 2].map(|k| src[i + k].unwrap());
                let bb = [0, 1, 2].map(|k| b[i + k]);
                let mid = [0, 1, 2].map(|k| [0, 1, 2].map(|c| (a[k][c] + bb[k][c]) * 0.5));
                let mut r = f32::INFINITY;
                for k in 0..3 {
                    let m = e3(a[k], a[(k + 1) % 3]).min(e3(bb[k], bb[(k + 1) % 3]));
                    if m >= 1.0 { r = r.min(e3(mid[k], mid[(k + 1) % 3]) / m); }
                }
                if !r.is_finite() { continue; }
                let e = share.entry(ks[0].unwrap().obj).or_insert((0, 0));
                e.0 += 1;
                if r < 0.5 { e.1 += 1; }
            }
            let snap: HashSet<u32> = share.iter().filter(|(_, (n, c))| *n >= 8 && *c >= lim.collapse_min && *c as f32 >= lim.collapse_share * *n as f32).map(|(o, _)| *o).collect();
            if !snap.is_empty() {
                let mut mean: HashMap<u32, ([f64; 3], u32)> = HashMap::default();
                for (i, k) in b_keys.iter().enumerate() {
                    if let (Some(k), Some(a)) = (k, src[i]) {
                        if k.class == 1 && snap.contains(&k.obj) {
                            let e = mean.entry(k.obj).or_insert(([0.0; 3], 0));
                            for c in 0..3 { e.0[c] += (a[c] - b[i][c]) as f64; }
                            e.1 += 1;
                        }
                    }
                }
                // every finite class-1 vertex of a snapped character (matched or not: no tear inside the snap); the
                // mean stays over the matched ones; jumped characters keep the plain B snap
                for (i, k) in b_keys.iter().enumerate() {
                    let Some(k) = k else { continue };
                    if k.class != 1 || jumped.contains(&k.obj) || !b[i].iter().all(|x| x.is_finite() && x.abs() < 3.0e38) { continue; }
                    if let Some((d, n)) = mean.get(&k.obj) {
                        rigid[i] = Some(d.map(|x| (x / *n as f64) as f32));
                        src[i] = None;
                        stats.deform += 1;
                    }
                }
            }
        }
        // sprites (class 2): a quad (one record) blends all its corners or none
        let mut part: HashSet<u32> = HashSet::default();
        for (i, k) in b_keys.iter().enumerate() { if let Some(k) = k { if k.class == 2 && src[i].is_none() { part.insert(k.obj); } } }
        if !part.is_empty() {
            for (i, k) in b_keys.iter().enumerate() {
                if let Some(k) = k { if k.class == 2 && src[i].is_some() && part.contains(&k.obj) { src[i] = None; stats.blended -= 1; stats.sprite_partial += 1; } }
            }
        }
        let mut snapped: Vec<u32> = rigid.iter().zip(b_keys).filter_map(|(r, k)| r.and(k.map(|k| k.obj))).collect();
        snapped.sort_unstable(); snapped.dedup();
        let mut est = vec![false; b.len()];
        for i in est_v { est[i] = true; }
        let mut limb = vec![false; b.len()]; for i in by_limb { limb[i] = true; }
        Pair { src, rigid, snapped, b, stats, est, limb, place: ps, turn: None, passed: Vec::new() }
    }

    /// where vertex `i` blends from (tick A, as stored) and whether it had no point of its own there; None: it does not blend
    pub fn source(&self, i: usize) -> Option<([f32; 3], bool)> { self.src[i].map(|a| (a, self.est[i] || self.limb[i])) }

    /// positions for this alpha: alpha NaN or >= 1.0 -> B bit-exact for every vertex; alpha <= 0.0 -> A position
    /// where src is Some, B otherwise; else lerp a + (b - a) * alpha where src is Some, B otherwise.
    pub fn positions(&self, alpha: f32) -> Vec<[f32; 3]> {
        // alpha NaN or >= 1: B bit-exact; alpha <= 0: A where it blends (rigid: B + offset); else the lerp
        if alpha.is_nan() || alpha >= 1.0 { return self.b.clone(); }
        let t = alpha.max(0.0);
        let mut v: Vec<[f32; 3]> = (0..self.b.len()).map(|i| {
            let b = self.b[i];
            match (self.src[i], self.rigid[i]) {
                (Some(a), _) => if t <= 0.0 { a } else { [0, 1, 2].map(|c| a[c] + (b[c] - a[c]) * t) },
                (None, Some(d)) => [0, 1, 2].map(|c| b[c] + (1.0 - t) * d[c]),
                _ => b,
            }
        }).collect();
        if let Some(n) = &self.turn { n.bend(alpha, &mut v); }
        crate::nearcut::hide_backs(&mut v, &self.b, &self.passed);
        v
    }

}

/// Attribution of a pair's triangles (diagnostic tearing verdict).
#[derive(Default, Debug, Clone)]
pub struct Diag {
    /// tear triangles (tick-A shape > 2x tick B's): [class 0 / 1][all blended / mixed]
    pub tear: [[u32; 2]; 2],
    /// class-1 triangles mixing blended and kept-at-B vertices
    pub mixed_obj_tris: u32,
    /// fully matched class-1 triangles by the alpha-0.5 edge ratio min(em / min(ea, eb)), in twentieths (20 = >= 1.0)
    pub mid_ratio: [u32; 21],
    /// class-1 vertices per object group (VKey::obj)
    pub roots: HashMap<u32, u32>,
    /// per object group: (fully matched triangles, of them collapsing below 0.5 at the alpha-0.5 shape)
    pub collapse: HashMap<u32, (u32, u32)>,
    /// render-thread totals: character-pairs by their collapsing share in twentieths
    pub mid_ratio_char: [u32; 21],
}

impl Pair {
    /// Classifies this pair's triangles (triangle lists) for the tear attribution.
    pub fn diag(&self, keys: &[Option<VKey>]) -> Diag {
        let mut d = Diag::default();
        let e2 = |p: [f32; 3], q: [f32; 3]| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt();
        let e3 = |p: [f32; 3], q: [f32; 3]| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
        for k in keys.iter().flatten() { if k.class == 1 { *d.roots.entry(k.obj).or_insert(0) += 1; } }
        for i in (0..self.b.len() / 3 * 3).step_by(3) {
            let nb = (i..i + 3).filter(|&k| self.src[k].is_some()).count();
            if nb == 0 { continue; }
            let class = if (i..i + 3).any(|k| keys.get(k).copied().flatten().is_some_and(|x| x.class == 1)) { 1 } else { 0 };
            let mixed = nb < 3;
            if mixed && class == 1 { d.mixed_obj_tris += 1; }
            let a = [0, 1, 2].map(|k| self.src[i + k].unwrap_or(self.b[i + k]));
            let b = [0, 1, 2].map(|k| self.b[i + k]);
            let (ea, eb) = ((0..3).map(|k| e2(a[k], a[(k + 1) % 3])).fold(0f32, f32::max), (0..3).map(|k| e2(b[k], b[(k + 1) % 3])).fold(0f32, f32::max));
            if ea > 2.0 * eb && ea > eb + 16.0 { d.tear[class][mixed as usize] += 1; }
            if class == 1 && !mixed {
                let mid = [0, 1, 2].map(|k| [0, 1, 2].map(|c| (a[k][c] + b[k][c]) * 0.5));
                let mut r = f32::INFINITY;
                for k in 0..3 {
                    let m = e3(a[k], a[(k + 1) % 3]).min(e3(b[k], b[(k + 1) % 3]));
                    if m >= 1.0 { r = r.min(e3(mid[k], mid[(k + 1) % 3]) / m); }
                }
                if r.is_finite() {
                    d.mid_ratio[((r * 20.0).floor() as usize).min(20)] += 1;
                    if let Some(o) = keys.get(i).copied().flatten().map(|k| k.obj) {
                        let e = d.collapse.entry(o).or_insert((0, 0));
                        e.0 += 1;
                        if r < 0.5 { e.1 += 1; }
                    }
                }
            }
        }
        d
    }

    /// The centroid of the rigidly snapped vertices at `alpha` (diagnostic: the snap must move them smoothly).
    pub fn rigid_centroid(&self, alpha: f32) -> Option<[f32; 3]> {
        let p = self.positions(alpha);
        let idx: Vec<usize> = (0..self.b.len()).filter(|&i| self.rigid[i].is_some()).collect();
        if idx.is_empty() { return None; }
        Some([0, 1, 2].map(|c| idx.iter().map(|&i| p[i][c]).sum::<f32>() / idx.len() as f32))
    }

    /// Mismatch detector (diagnostic, smooth frames artefact hunt): the vertices are triangle lists; a triangle whose
    /// tick-A shape (A position where it blends, else B) has a longest screen edge more than twice its tick-B one (and
    /// 16 px longer) was matched to wrong points. Returns their count and the worst (first vertex index, ratio).
    /// The tear triangles by class of their vertices (classification before any fix): [all matched,
    /// with an estimated vertex, with a rigidly snapped vertex, with a vertex kept at B (no A)]; a triangle counts once,
    /// in the first class that applies in the order rigid, estimated, kept at B, all matched.
    pub fn tear_classes(&self) -> [u32; 4] {
        let e = |p: [[f32; 3]; 3]| (0..3).map(|i| { let (a, b) = (p[i], p[(i + 1) % 3]); ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt() }).fold(0f32, f32::max);
        let mut c = [0u32; 4];
        for i in (0..self.b.len() / 3 * 3).step_by(3) {
            if (i..i + 3).all(|k| self.src[k].is_none()) { continue; }
            let a = [0, 1, 2].map(|k| self.src[i + k].unwrap_or(self.b[i + k]));
            let b = [0, 1, 2].map(|k| self.b[i + k]);
            let (ea, eb) = (e(a), e(b));
            if !(ea > 2.0 * eb && ea > eb + 16.0) { continue; }
            let cl = if (i..i + 3).any(|k| self.rigid[k].is_some()) { 2 } else if (i..i + 3).any(|k| self.est[k]) { 1 } else if (i..i + 3).any(|k| self.src[k].is_none()) { 3 } else { 0 };
            c[cl] += 1;
        }
        c
    }
    /// Per vertex of the triangle at `i`: 'm' matched, 'p' placed by its part, 'e' estimated, 'r' rigid, 'b' kept at B (diagnostics).
    pub fn vertex_kinds(&self, i: usize) -> String {
        (i..i + 3).map(|k| if self.rigid.get(k).copied().flatten().is_some() { 'r' } else if self.est.get(k).copied().unwrap_or(false) { 'e' } else if self.limb.get(k).copied().unwrap_or(false) { 'p' } else if self.src.get(k).copied().flatten().is_some() { 'm' } else { 'b' }).collect()
    }

    pub fn tears(&self) -> (u32, Option<(usize, f32)>) {
        let e = |p: [[f32; 3]; 3]| (0..3).map(|i| { let (a, b) = (p[i], p[(i + 1) % 3]); ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt() }).fold(0f32, f32::max);
        let (mut n, mut worst): (u32, Option<(usize, f32)>) = (0, None);
        for i in (0..self.b.len() / 3 * 3).step_by(3) {
            if (i..i + 3).all(|k| self.src[k].is_none()) { continue; }
            let a = [0, 1, 2].map(|k| self.src[i + k].unwrap_or(self.b[i + k]));
            let b = [0, 1, 2].map(|k| self.b[i + k]);
            let (ea, eb) = (e(a), e(b));
            // all three matched: a lerp stays within max(A, B), so a large A shape is the original's own;
            // only triangles with an estimated, rigid or kept-at-B vertex count (tear_classes keeps all)
            let all_matched = (i..i + 3).all(|k| self.src[k].is_some() && !self.est[k] && self.rigid[k].is_none());
            if !all_matched && ea > 2.0 * eb && ea > eb + 16.0 {
                n += 1;
                let r = ea / eb.max(1e-3);
                if worst.is_none_or(|w| r > w.1) { worst = Some((i, r)); }
            }
        }
        (n, worst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placed_by_the_room() {
        // a camera turned by 0.1 rad and moved, y scaled as the game does; stored = (x, y) x -f / z, z
        let m = |a: f32, t: [f32; 3]| -> [f32; 12] { let (s, c) = a.sin_cos(); [c, 0.0, s, 0.0, -1.2353516, 0.0, -s, 0.0, c, t[0], t[1], t[2]] };
        let put = |m: &[f32; 12], v: [f32; 3], f: f32| { let p: [f32; 3] = std::array::from_fn(|i| m[3 * i] * v[0] + m[3 * i + 1] * v[1] + m[3 * i + 2] * v[2] + m[9 + i]); [p[0] * -f / p[2], p[1] * -f / p[2], p[2]] };
        let (ma, mb) = (m(0.3, [10.0, 20.0, -900.0]), m(0.4, [-35.0, 22.0, -950.0]));
        let r = |m| HashMap::from_iter([(7u32, (false, m))]);
        let (mut a, mut b) = (r(ma), r(mb)); b.insert(8, (false, mb)); b.insert(9, (true, mb)); a.insert(11, (true, ma));
        let p = Place::new(&a, &b, 400.0, 420.0).unwrap();
        for v in [[100.0, 50.0, -300.0], [-400.0, -90.0, 200.0]] {
            let (qa, qb) = (put(&ma, v, 400.0), put(&mb, v, 420.0));
            for pass in [7, 8] { let q = p.at(pass, qb).unwrap(); for c in 0..3 { assert!((q[c] - qa[c]).abs() < 0.02, "{q:?} {qa:?}"); } }   // 8: a room tick A did not draw
            assert_eq!(p.at(9, qb), None);   // a dome tick A did not draw: no camera move
        }
        let back = Place::new(&b, &a, 420.0, 400.0).unwrap(); let v = [100.0, 50.0, -300.0];
        let (q, w) = (back.by_camera(put(&ma, v, 400.0)).unwrap(), put(&mb, v, 420.0)); for c in 0..3 { assert!((q[c] - w[c]).abs() < 0.02); }
        assert_eq!(p.at(7, [1.0, 1.0, 200.0]), None);   // behind the camera
        assert!(Place::new(&a, &b, 0.0, 420.0).is_none());
        assert!(delta(&ma, &[0.0; 12]).is_none());
        // in the pair: a vertex without a match gets a place, a matched one is checked
        let (v1, v2) = ([100.0, 50.0, -300.0], [-400.0, -90.0, 200.0]);
        let key = |id| Some(VKey { class: 0, pass: 7, id, obj: 0, node: 0 });
        let (bp, bk) = ([put(&mb, v1, 420.0), put(&mb, v2, 420.0)], [key(1), key(2)]);
        let idx = Index::build(&[put(&ma, v1, 400.0)], &[key(1)]);
        let pair = Pair::new_placed(&idx, &bp, &bk, &HashSet::default(), &Limits::off(), Some(&p), &HashSet::default());
        assert_eq!((pair.place.placed, pair.place.fresh, pair.place.checked, pair.place.bad), (2, 1, 1, 0));
        let q = pair.positions(0.0)[1]; let qa = put(&ma, v2, 400.0); assert!((q[0] - qa[0]).abs() < 0.02);
        assert_eq!(pair.positions(1.0), bp.to_vec());
        // a corner that comes from far outside keeps its place: no limit for it
        { let v3 = [30.0, 10.0, 100.0]; let (bp, bk) = ([bp[0], bp[1], put(&mb, v3, 420.0)], [key(1), key(2), key(4)]);
        let q = Pair::new_placed(&idx, &bp, &bk, &HashSet::default(), &Limits { max_disp: 1.0, front: true, ..Limits::off() }, Some(&p), &HashSet::default()).positions(0.0); let qa = put(&ma, v3, 400.0); assert!((q[2][0] - qa[0]).abs() < 0.02); }
        // body parts: a point the part newly shows is where the part's matrix had it; a joint point half way between its two parts
        let l = |x, y| HashMap::from_iter([((5u32, 1u32), x), ((5, 2), y)]);
        let p = p.limbs(&l(ma, mb), &l(mb, mb), &HashMap::from_iter([(4u64, (VKey { class: 1, pass: 7, id: 40, obj: 5, node: 2 }, put(&mb, v2, 420.0)))]));
        let limb = |id, node| Some(VKey { class: 1, pass: 7, id, obj: 5, node });
        let (lp, lk) = ([put(&mb, v1, 420.0), std::array::from_fn(|c| (put(&mb, v2, 420.0)[c] + put(&mb, v2, 420.0)[c].trunc()) / 2.0), put(&mb, v2, 420.0), put(&mb, v1, 420.0)], [limb(3, 1), limb(4, 1), limb(6, 1), limb(8, 9)]);
        let idx = Index::build(&[put(&ma, v1, 400.0)], &[limb(3, 1)]);
        let pair = Pair::new_placed(&idx, &lp, &lk, &HashSet::default(), &Limits::off(), Some(&p), &HashSet::from_iter([4u64]));
        assert_eq!((pair.place.limb, pair.place.limb_checked, pair.place.limb_bad, pair.stats.estimated), (2, 1, 0, 1));   // 8: its part was not drawn: the old rule
        let (q, w1, w2) = (pair.positions(0.0), put(&ma, v2, 400.0), put(&mb, v2, 400.0));
        for c in 0..2 { assert!((q[2][c] - w1[c]).abs() < 0.02, "{q:?} {w1:?}"); assert!((q[1][c] - (w1[c] + w2[c].trunc()) / 2.0).abs() < 0.02, "{q:?} {w2:?}"); }
        // a wrong match is reported
        let idx = Index::build(&[[0.0, 0.0, -5.0]], &[key(1)]);
        assert_eq!(Pair::new_placed(&idx, &bp, &bk, &HashSet::default(), &Limits::off(), Some(&p), &HashSet::default()).place.bad, 1);
    }

    #[test]
    fn flat_pieces_blend_at_depth_zero() {
        // the port's limits have the depth guard on: a world corner at depth 0 keeps B, a flat piece's blends
        let lim = Limits { front: true, ..Limits::off() };
        for (class, want) in [(0u8, 10.0f32), (4, 5.0)] {
            let k = [Some(VKey { class, pass: 1, id: 1, obj: 0, node: 0 })];
            let p = Pair::new(&Index::build(&[[7.0, 0.0, 0.0]], &k), &[[7.0, 10.0, 0.0]], &k, &Default::default(), &lim);
            assert_eq!(p.positions(0.5)[0], [7.0, want, 0.0], "class {class}");
        }
    }
    #[test]
    fn test_alpha_one() {
        // 0.1 + (0.3 - 0.1) * 1.0 != 0.3 in f32: alpha 1 must return B itself
        let a_pos = [[0.1, 2.0, 3.0], [4.0, 5.0, 6.0]];
        let a_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 }), None];
        let a_index = Index::build(&a_pos, &a_keys);
        let b_pos = [[0.3, 8.0, 9.0], [10.0, 11.0, 12.0]];
        let b_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 }), None];
        let jumped = HashSet::default();

        let pair = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits::off());
        let result = pair.positions(1.0);
        assert_eq!(result.iter().map(|p| bits(*p)).collect::<Vec<_>>(), b_pos.iter().map(|p| bits(*p)).collect::<Vec<_>>());
        assert_eq!(pair.stats.blended, 1);
        assert_eq!(pair.stats.unkeyed, 1);
    }

    #[test]
    fn test_alpha_nan() {
        let a_pos = [[0.0, 0.0, 0.0]];
        let a_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let a_index = Index::build(&a_pos, &a_keys);
        let b_pos = [[2.0, 4.0, -6.0]];
        let b_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let jumped = HashSet::default();

        let pair = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits::off());
        let result = pair.positions(f32::NAN);
        assert_eq!(result, b_pos);
    }

    #[test]
    fn test_alpha_zero() {
        let a_pos = [[0.0, 0.0, 0.0]];
        let a_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let a_index = Index::build(&a_pos, &a_keys);
        let b_pos = [[2.0, 4.0, -6.0]];
        let b_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let jumped = HashSet::default();

        let pair = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits::off());
        let result = pair.positions(0.0);
        assert_eq!(result, a_pos);
    }

    #[test]
    fn test_alpha_half() {
        let a_pos = [[0.0, 0.0, 0.0]];
        let a_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let a_index = Index::build(&a_pos, &a_keys);
        let b_pos = [[2.0, 4.0, -6.0]];
        let b_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let jumped = HashSet::default();

        let pair = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits::off());
        let result = pair.positions(0.5);
        let expected = [[1.0, 2.0, -3.0]];
        assert_eq!(result, expected);
        assert_eq!(pair.stats.blended, 1);
    }

    #[test]
    fn test_unkeyed() {
        let a_pos = [[1.0, 2.0, 3.0]];
        let a_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let a_index = Index::build(&a_pos, &a_keys);
        let b_pos = [[7.0, 8.0, 9.0]];
        let b_keys = [None];
        let jumped = HashSet::default();

        let pair = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits::off());
        let result = pair.positions(0.5);
        assert_eq!(result, b_pos);
        assert_eq!(pair.stats.unkeyed, 1);
    }

    #[test]
    fn test_unmatched() {
        let a_pos = [[1.0, 2.0, 3.0]];
        let a_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let a_index = Index::build(&a_pos, &a_keys);
        let b_pos = [[7.0, 8.0, 9.0]];
        let b_keys = [Some(VKey { class: 0, pass: 0, id: 2, obj: 0, node: 0 })];
        let jumped = HashSet::default();

        let pair = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits::off());
        let result = pair.positions(0.5);
        assert_eq!(result, b_pos);
        assert_eq!(pair.stats.unmatched, 1);
    }

    #[test]
    fn test_jumped() {
        let a_pos = [[1.0, 2.0, 3.0]];
        let a_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let a_index = Index::build(&a_pos, &a_keys);
        let b_pos = [[7.0, 8.0, 9.0]];
        let b_keys = [Some(VKey { class: 1, pass: 0, id: 1, obj: 42, node: 0 })];
        let jumped = HashSet::from_iter([42]);

        let pair = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits::off());
        let result = pair.positions(0.5);
        assert_eq!(result, b_pos);
        assert_eq!(pair.stats.jumped, 1);
    }

    #[test]
    fn test_dup_in_a() {
        let a_pos = [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]];
        let a_keys = [
            Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 }),
            Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 }),
        ];
        let a_index = Index::build(&a_pos, &a_keys);
        let b_pos = [[7.0, 8.0, 9.0]];
        let b_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let jumped = HashSet::default();

        let pair = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits::off());
        let result = pair.positions(0.5);
        assert_eq!(result, b_pos);
        assert_eq!(pair.stats.dup_in_a, 1);
    }

    #[test]
    fn test_dup_in_b() {
        let a_pos = [[1.0, 2.0, 3.0]];
        let a_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let a_index = Index::build(&a_pos, &a_keys);
        let b_pos = [[7.0, 8.0, 9.0], [10.0, 11.0, 12.0]];
        let b_keys = [
            Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 }),
            Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 }),
        ];
        let jumped = HashSet::default();

        let pair = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits::off());
        let result = pair.positions(0.5);
        assert_eq!(result, b_pos);
        assert_eq!(pair.stats.dup_in_b, 2);
    }

    #[test]
    fn test_ambiguous() {
        let a_pos = [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]];
        let a_keys = [
            Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 }),
            Some(VKey { class: 0, pass: 1, id: 1, obj: 0, node: 0 }),
        ];
        let a_index = Index::build(&a_pos, &a_keys);
        let b_pos = [[7.0, 8.0, 9.0]];
        let b_keys = [Some(VKey { class: 0, pass: 5, id: 1, obj: 0, node: 0 })];
        let jumped = HashSet::default();

        let pair = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits::off());
        let result = pair.positions(0.5);
        assert_eq!(result, b_pos);
        assert_eq!(pair.stats.ambiguous, 1);
    }

    #[test]
    fn test_non_finite() {
        let a_pos = [[f32::MAX, 2.0, 3.0]]; // FLT_MAX sentinel
        let a_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let a_index = Index::build(&a_pos, &a_keys);
        let b_pos = [[7.0, 8.0, 9.0]];
        let b_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let jumped = HashSet::default();

        let pair = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits::off());
        let result = pair.positions(0.5);
        assert_eq!(result, b_pos);
        assert_eq!(pair.stats.non_finite, 1);
    }

    #[test]
    fn test_pass_fallback() {
        let a_pos = [[1.0, 2.0, 3.0]];
        let a_keys = [Some(VKey { class: 0, pass: 7, id: 1, obj: 0, node: 0 })];
        let a_index = Index::build(&a_pos, &a_keys);
        let b_pos = [[7.0, 8.0, 9.0]];
        let b_keys = [Some(VKey { class: 0, pass: 9, id: 1, obj: 0, node: 0 })];
        let jumped = HashSet::default();

        let pair = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits::off());
        let result = pair.positions(0.5);
        let expected = [[4.0, 5.0, 6.0]];
        assert_eq!(result, expected);
        assert_eq!(pair.stats.blended, 1);
    }

    #[test]
    fn test_far() {
        let a_pos = [[0.0, 0.0, 0.0]];
        let a_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let a_index = Index::build(&a_pos, &a_keys);
        let b_pos = [[100.0, 0.0, 0.0]];
        let b_keys = [Some(VKey { class: 0, pass: 0, id: 1, obj: 0, node: 0 })];
        let jumped = HashSet::default();

        let pair = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits { max_disp: 50.0, ..Limits::off() });
        let result = pair.positions(0.5);
        assert_eq!(result, b_pos);
        assert_eq!(pair.stats.far, 1);

        let pair2 = Pair::new(&a_index, &b_pos, &b_keys, &jumped, &Limits { max_disp: 200.0, ..Limits::off() });
        let result2 = pair2.positions(0.5);
        assert_eq!(result2, [[50.0, 0.0, 0.0]]);
        assert_eq!(pair2.stats.blended, 1);
    }

    #[test]
    fn test_estimate_unmatched() {
        // node 3: two matched vertices moving by (+4, 0, 0) from A to B and one vertex new in B -> its A estimate = B - 4
        let k = |id, node| Some(VKey { class: 1, pass: 0, id, obj: 9, node });
        let a = Index::build(&[[0.0, 0.0, -1.0], [10.0, 0.0, -1.0]], &[k(1, 3), k(2, 3)]);
        let b_pos = [[4.0, 0.0, -1.0], [14.0, 0.0, -1.0], [4.0, 10.0, -1.0]];
        let p = Pair::new(&a, &b_pos, &[k(1, 3), k(2, 3), k(3, 3)], &HashSet::default(), &Limits { front: true, ..Limits::off() });
        assert_eq!(p.stats.unmatched, 1);
        assert_eq!(p.stats.estimated, 1);
        assert_eq!(p.positions(0.5), vec![[2.0, 0.0, -1.0], [12.0, 0.0, -1.0], [2.0, 10.0, -1.0]]);
        assert_eq!(p.positions(1.0), b_pos.to_vec());
        // a world vertex never gets an estimate
        let w = Some(VKey { class: 0, pass: 0, id: 7, obj: 0, node: 0 });
        let p = Pair::new(&a, &[[1.0, 1.0, 1.0]], &[w], &HashSet::default(), &Limits { front: true, ..Limits::off() });
        assert_eq!(p.stats.estimated, 0);
    }

    #[test]
    fn test_estimate_world() {
        // a world triangle: two corners matched moving by (-6, 0, 0), the third new in B -> estimated with the same offset
        let k = |id| Some(VKey { class: 0, pass: 0, id, obj: 0, node: 0 });
        let a = Index::build(&[[0.0, 0.0, -1.0], [10.0, 0.0, -1.0]], &[k(1), k(2)]);
        let b_pos = [[6.0, 0.0, -1.0], [16.0, 0.0, -1.0], [6.0, 10.0, -1.0]];
        let p = Pair::new(&a, &b_pos, &[k(1), k(2), k(3)], &HashSet::default(), &Limits { front: true, ..Limits::off() });
        assert_eq!(p.stats.estimated, 1);
        assert_eq!(p.positions(0.5), vec![[3.0, 0.0, -1.0], [13.0, 0.0, -1.0], [3.0, 10.0, -1.0]]);
        // the same new key in a second triangle without matched corners gets the same estimate (no crack)
        let b3 = [[6.0, 0.0, -1.0], [16.0, 0.0, -1.0], [6.0, 10.0, -1.0], [6.0, 10.0, -1.0], [30.0, 30.0, -1.0], [40.0, 30.0, -1.0]];
        let p = Pair::new(&a, &b3, &[k(1), k(2), k(3), k(3), k(8), k(9)], &HashSet::default(), &Limits { front: true, ..Limits::off() });
        let r = p.positions(0.5);
        assert_eq!(r[2], r[3]);
        assert_eq!(r[3], [3.0, 10.0, -1.0]);
        // depth guard: an estimate at or behind the camera keeps B
        let a2 = Index::build(&[[0.0, 0.0, -1.0], [10.0, 0.0, -1.0]], &[k(1), k(2)]);
        let p = Pair::new(&a2, &[[0.0, 0.0, -2.0], [10.0, 0.0, -2.0], [0.0, 10.0, -0.5]], &[k(1), k(2), k(3)], &HashSet::default(), &Limits { front: true, ..Limits::off() });
        assert_eq!(p.stats.est_behind, 1);
        assert_eq!(p.positions(0.5)[2], [0.0, 10.0, -0.5]);
        // an all-new world triangle stays at B
        let p = Pair::new(&a, &b_pos, &[k(4), k(5), k(6)], &HashSet::default(), &Limits { front: true, ..Limits::off() });
        assert_eq!(p.stats.estimated, 0);
        assert_eq!(p.positions(0.5), b_pos.to_vec());
    }

    #[test]
    fn test_pose_switch_rigid_snap() {
        // object 5: 8 triangles each rotating 180 deg about vertex 0 in one tick (collapse) and moving by +10 in x;
        // object 6: 8 triangles moving rigidly by +10. Share 0.1: object 5 snaps rigidly, object 6 blends.
        let mut a_pos = Vec::new(); let mut a_keys = Vec::new(); let mut b_pos = Vec::new(); let mut b_keys = Vec::new();
        let mut id = 0u64;
        for (obj, rot) in [(5u32, true), (6u32, false)] {
            for t in 0..8 {
                let o = t as f32 * 100.0;
                for (x, y) in [(0.0f32, 0.0f32), (10.0, 0.0), (0.0, 10.0)] {
                    id += 1;
                    let k = Some(VKey { class: 1, pass: 0, id, obj, node: obj });
                    a_pos.push([o + x, y, 0.0]); a_keys.push(k);
                    let (bx, by) = if rot { (-x, -y) } else { (x, y) };
                    b_pos.push([o + bx + 10.0, by, 0.0]); b_keys.push(k);
                }
            }
        }
        let lim = Limits { max_disp: f32::INFINITY, collapse_share: 0.1, collapse_min: 0, rigid_est: false, front: false };
        let p = Pair::new(&Index::build(&a_pos, &a_keys), &b_pos, &b_keys, &HashSet::default(), &lim);
        assert_eq!(p.stats.deform, 24);
        let half = p.positions(0.5);
        // object 5: B's pose shifted by half its mean A - B; per triangle A - B = (2x - 10, 2y), mean over (0,0) (10,0)
        // (0,10) = (20/3 - 10, 20/3)
        let d = [20.0f32 / 3.0 - 10.0, 20.0 / 3.0];
        let near = |p: [f32; 3], q: [f32; 3]| (0..3).all(|c| (p[c] - q[c]).abs() < 1e-4);
        assert!(near(half[1], [b_pos[1][0] + 0.5 * d[0], b_pos[1][1] + 0.5 * d[1], 0.0]), "{:?}", half[1]);
        // object 6: the plain lerp
        assert_eq!(half[25], [a_pos[25][0] + 5.0, a_pos[25][1], 0.0]);
        // alpha 0: object 5 at B + the full offset; alpha 1: B bit-exact
        assert!(near(p.positions(0.0)[1], [b_pos[1][0] + d[0], b_pos[1][1] + d[1], 0.0]));
        assert_eq!(p.positions(1.0), b_pos);
        // an unmatched vertex of the snapped object moves with it (alpha 0 / 0.5 / 1)
        let mut b2 = b_pos.clone(); let mut k2 = b_keys.clone();
        b2.push([500.0, 5.0, 0.0]); k2.push(Some(VKey { class: 1, pass: 0, id: 999, obj: 5, node: 5 }));
        let p2 = Pair::new(&Index::build(&a_pos, &a_keys), &b2, &k2, &HashSet::default(), &lim);
        let last = b2.len() - 1;
        assert!(near(p2.positions(0.0)[last], [500.0 + d[0], 5.0 + d[1], 0.0]));
        assert!(near(p2.positions(0.5)[last], [500.0 + 0.5 * d[0], 5.0 + 0.5 * d[1], 0.0]));
        assert_eq!(p2.positions(1.0)[last], [500.0, 5.0, 0.0]);
        // off: object 5 blends too
        assert_eq!(Pair::new(&Index::build(&a_pos, &a_keys), &b_pos, &b_keys, &HashSet::default(), &Limits::off()).stats.deform, 0);
    }

    #[test]
    fn test_rigid_fit_rotation() {
        // B points rotated 90 deg about z and moved by (5, -2, 3) give A; the fit maps a new B point the same way
        let rot = |p: [f64; 3]| [-p[1] + 5.0, p[0] - 2.0, p[2] + 3.0];
        let bs = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0], [0.0, 0.0, 10.0], [3.0, 7.0, -2.0]];
        let pairs: Vec<_> = bs.iter().map(|b| (*b, rot(*b))).collect();
        let f = RigidFit::fit(&pairs).unwrap();
        let q = f.apply([4.0, -6.0, 1.0]);
        let e = rot([4.0, -6.0, 1.0]);
        for c in 0..3 { assert!((q[c] as f64 - e[c]).abs() < 1e-3, "{q:?} vs {e:?}"); }
        // collinear and too few: no fit
        assert!(RigidFit::fit(&[([0.0; 3], [0.0; 3]), ([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]), ([2.0, 0.0, 0.0], [2.0, 0.0, 0.0])]).is_none());
        assert!(RigidFit::fit(&pairs[..2]).is_none());
    }

    #[test]
    fn test_rigid_estimate_turning_node() {
        // node 3: 4 matched vertices turning 90 deg about z (around the origin) and one unmatched vertex; with rigid_est
        // the unmatched vertex's A estimate is its B rotated back, not B + the mean offset
        let a_pts = [[10.0f32, 0.0, -50.0], [0.0, 10.0, -50.0], [-10.0, 0.0, -50.0], [0.0, 0.0, -40.0]];
        let turn = |p: [f32; 3]| [-p[1], p[0], p[2]];
        let k = |id| Some(VKey { class: 1, pass: 0, id, obj: 3, node: 3 });
        let a_keys: Vec<_> = (1..=4).map(k).collect();
        let mut b_pos: Vec<[f32; 3]> = a_pts.iter().map(|p| turn(*p)).collect();
        let mut b_keys = a_keys.clone();
        let unmatched_a = [0.0f32, -10.0, -50.0];
        b_pos.push(turn(unmatched_a)); b_keys.push(k(99));
        let mut lim = Limits::off(); lim.rigid_est = true;
        let p = Pair::new(&Index::build(&a_pts, &a_keys), &b_pos, &b_keys, &HashSet::default(), &lim);
        assert_eq!(p.stats.est_rigid, 1);
        let a0 = p.positions(0.0)[4];
        for c in 0..3 { assert!((a0[c] - unmatched_a[c]).abs() < 1e-3, "{a0:?}"); }
        lim.rigid_est = false;
        let p2 = Pair::new(&Index::build(&a_pts, &a_keys), &b_pos, &b_keys, &HashSet::default(), &lim);
        assert_eq!(p2.stats.est_rigid, 0);
    }

    #[test]
    fn test_collapse_floor_small_mesh() {
        // one object of 20 triangles moving rigidly by +10, of which `folds` rotate 180 deg about vertex 0 (collapse).
        // Share 0.1 with the floor 3: 2 folding (10 %) blend (no rigid vertex), 3 folding (15 %) snap.
        let build = |folds: usize| {
            let (mut a_pos, mut a_keys, mut b_pos, mut b_keys) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            let mut id = 0u64;
            for t in 0..20 {
                let o = t as f32 * 100.0;
                for (x, y) in [(0.0f32, 0.0f32), (10.0, 0.0), (0.0, 10.0)] {
                    id += 1;
                    let k = Some(VKey { class: 1, pass: 0, id, obj: 7, node: 7 });
                    a_pos.push([o + x, y, 0.0]); a_keys.push(k);
                    let (bx, by) = if t < folds { (-x, -y) } else { (x, y) };
                    b_pos.push([o + bx + 10.0, by, 0.0]); b_keys.push(k);
                }
            }
            let lim = Limits { max_disp: f32::INFINITY, collapse_share: 0.1, collapse_min: 3, rigid_est: false, front: false };
            Pair::new(&Index::build(&a_pos, &a_keys), &b_pos, &b_keys, &HashSet::default(), &lim)
        };
        let p2 = build(2);
        assert_eq!(p2.stats.deform, 0);
        assert!(p2.rigid.iter().all(|r| r.is_none()));
        assert!(p2.src.iter().all(|s| s.is_some()));
        assert!(p2.snapped.is_empty());
        let p3 = build(3);
        assert_eq!(p3.stats.deform, 60);
        assert_eq!(p3.snapped, vec![7]);
    }

    #[test]
    fn test_sprite_quad_all_or_none() {
        let k = |id, obj| Some(VKey { class: 2, pass: 0, id, obj, node: 0 });
        // record 7: 4 corners all matched -> blend; record 8: one corner unmatched -> the whole quad keeps B
        let a = Index::build(&[[0.0, 0.0, -5.0], [4.0, 0.0, -5.0], [4.0, 4.0, -5.0], [0.0, 4.0, -5.0], [10.0, 0.0, -5.0], [14.0, 0.0, -5.0], [14.0, 4.0, -5.0]],
                             &[k(1, 7), k(2, 7), k(3, 7), k(4, 7), k(5, 8), k(6, 8), k(7, 8)]);
        let b_pos = [[2.0, 0.0, -5.0], [6.0, 0.0, -5.0], [6.0, 4.0, -5.0], [2.0, 4.0, -5.0], [12.0, 0.0, -5.0], [16.0, 0.0, -5.0], [16.0, 4.0, -5.0], [12.0, 4.0, -5.0]];
        let keys = [k(1, 7), k(2, 7), k(3, 7), k(4, 7), k(5, 8), k(6, 8), k(7, 8), k(9, 8)];
        let p = Pair::new(&a, &b_pos, &keys, &HashSet::default(), &Limits { front: true, ..Limits::off() });
        assert_eq!(p.stats.sprite_partial, 3);
        assert_eq!(p.stats.estimated, 0);
        let r = p.positions(0.5);
        assert_eq!(r[0], [1.0, 0.0, -5.0]);
        assert_eq!(&r[4..], &b_pos[4..]);
        assert_eq!(p.positions(1.0), b_pos.to_vec());
    }

    #[test]
    fn a_shadow_moves_with_its_figure() {
        let k = |class, id| Some(VKey { class, pass: 0, id, obj: 7, node: 0 }); let (a, b) = ([[0.0, 0.0, -500.0], [0.0, 9.0, -500.0]], [[10.0, 0.0, -500.0], [10.0, 9.0, -500.0]]); let keys = [k(3, 1), k(1, 2)];
        let pair = |jumped: &HashSet<u32>| Pair::new(&Index::build(&a, &keys), &b, &keys, jumped, &Limits { front: true, ..Limits::off() }).positions(0.5);
        let v = pair(&HashSet::default()); assert_eq!((v[0][0], v[1][0]), (5.0, 5.0));
        let v = pair(&HashSet::from_iter([7u32])); assert_eq!((v[0][0], v[1][0]), (10.0, 10.0));   // the figure jumped: both at once
    }
    #[test]
    fn test_tears() {
        let k = |id| Some(VKey { class: 0, pass: 0, id, obj: 0, node: 0 });
        // A: a small triangle with vertex 3 matched to a far point; B: the same small triangle moved by 5
        let a = Index::build(&[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [300.0, 300.0, 0.0]], &[k(1), k(2), k(3)]);
        let b_pos = [[5.0, 0.0, 0.0], [15.0, 0.0, 0.0], [5.0, 10.0, 0.0]];
        let p = Pair::new(&a, &b_pos, &[k(1), k(2), k(3)], &HashSet::default(), &Limits::off());
        // all three matched: the A shape is genuine (a lerp stays within max(A, B)): classified, not counted
        assert_eq!(p.tears().0, 0);
        assert_eq!(p.tear_classes(), [1, 0, 0, 0]);
        // a correctly matched triangle: no tear
        let a = Index::build(&[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]], &[k(1), k(2), k(3)]);
        let p = Pair::new(&a, &b_pos, &[k(1), k(2), k(3)], &HashSet::default(), &Limits::off());
        assert_eq!(p.tears().0, 0);
    }

    #[test]
    fn test_obj_dup() {
        // object 7: key id 1 twice in B with different positions, id 2 clean and matched; object 8 clean and matched
        let k = |id, obj| Some(VKey { class: 1, pass: 0, id, obj, node: 0 });
        let a_index = Index::build(&[[0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [2.0, 2.0, 2.0]], &[k(1, 7), k(2, 7), k(3, 8)]);
        let b_pos = [[10.0, 10.0, 10.0], [10.5, 10.0, 10.0], [11.0, 11.0, 11.0], [4.0, 4.0, 4.0]];
        let b_keys = [k(1, 7), k(1, 7), k(2, 7), k(3, 8)];
        let pair = Pair::new(&a_index, &b_pos, &b_keys, &HashSet::default(), &Limits::off());
        let result = pair.positions(0.5);
        assert_eq!(result, [b_pos[0], b_pos[1], b_pos[2], [3.0, 3.0, 3.0]]);
        assert_eq!(pair.stats.obj_dup, 3);
        assert_eq!(pair.stats.dup_in_b, 0);
        assert_eq!(pair.stats.blended, 1);
    }

    #[test]
    fn test_obj_dup_from_a() {
        // object 9: its key is held twice in A with different positions -> the whole object keeps B
        let k = |id| Some(VKey { class: 1, pass: 0, id, obj: 9, node: 0 });
        let a_index = Index::build(&[[0.0; 3], [1.0; 3], [2.0; 3]], &[k(1), k(1), k(2)]);
        let b_pos = [[5.0; 3], [6.0; 3]];
        let pair = Pair::new(&a_index, &b_pos, &[k(1), k(2)], &HashSet::default(), &Limits::off());
        assert_eq!(pair.positions(0.5), b_pos);
        assert_eq!(pair.stats.obj_dup, 2);
    }
}
