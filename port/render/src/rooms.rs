//! Rooms the game sees through its openings but does not draw. Its world draw 0x465710 begins with the room the camera is in and adds, room by room, those behind the
//! openings on the screen (0x406840, the list 0x4d56a0). When an opening leads to a room that is in the list already, it stops looking (0x40699e jumps to the end instead
//! of to the next opening), and nearly every room has an opening back to where one came from. What lies behind the ones after it is missing: in the cave of the Arabian
//! boss the torches hung in plain black (the user, 2026-12-29). Here the search is done to the end, and more strictly than there: a room counts only where the openings on the way
//! to it leave a gap. For the picture only (farobj.rs draws them on its copy); the game's own list, by which its objects wake, stays as it is.
use a2m_gen_runtime::mem::Mem;

/// the room objects by number, 50 of them
const TABLE: u32 = 0x4d5040;
/// the transform of the room pass: 9 rotation, 3 translation floats
const MATRIX: u32 = 0x63bbe0;
pub type Window = [f32; 4];   // left, right, top, bottom on the screen

/// a room's entry: its place in the world at +8, its polygons at +0xc
pub fn entry(mem: &Mem, room: u16) -> u32 { if (1..50).contains(&room) { mem.u32(TABLE + 4 * room as u32) } else { 0 } }
pub fn node(mem: &Mem, room: u16) -> u32 { match entry(mem, room) { 0 => 0, o => mem.u32(o + 0xc) } }

fn meet(a: Window, b: Window) -> Option<Window> { let w = [a[0].max(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].min(b[3])]; (w[0] < w[1] && w[2] < w[3]).then_some(w) }
fn join(a: Window, b: Window) -> Window { [a[0].min(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].max(b[3])] }

/// Where an opening (four corners, z < 0 in front) lies on the screen, cut at the camera's plane; None: all of it is behind.
fn on_screen(p: [[f32; 3]; 4], focal: f32) -> Option<Window> {
    const NEAR: f32 = -1.0; let mut w: Option<Window> = None;
    let mut add = |q: [f32; 3]| { let k = -focal / q[2]; let (x, y) = (q[0] * k, q[1] * k); let n = [x, x, y, y]; w = Some(w.map_or(n, |a| join(a, n))); };
    for i in 0..4 {
        let (a, b) = (p[i], p[(i + 1) % 4]); if a[2] <= NEAR { add(a); }
        if (a[2] <= NEAR) != (b[2] <= NEAR) { let t = (NEAR - a[2]) / (b[2] - a[2]); add([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1]), NEAR]); }
    }
    w
}

/// The openings of a room: (the room behind, its four corners as the camera sees them).
fn openings(mem: &Mem, node: u32) -> Vec<(u16, [[f32; 3]; 4])> {
    let at = if node == 0 { 0 } else { mem.u32(node + 0x44) }; if at == 0 { return vec![]; }
    let m: [f32; 12] = std::array::from_fn(|i| mem.f32(MATRIX + 4 * i as u32));
    (0..mem.i32(at).clamp(0, 64) as u32).map(|k| { let e = at + 4 + 0x24 * k;
        (mem.u8(e + 3) as i8 as u16, std::array::from_fn(|j| { let v: [f32; 3] = std::array::from_fn(|i| mem.i16(e + 4 + 6 * j as u32 + 2 * i as u32) as f32); std::array::from_fn(|r| m[3 * r] * v[0] + m[3 * r + 1] * v[1] + m[3 * r + 2] * v[2] + m[9 + r]) }))
    }).collect()
}

/// The rooms to be seen from `first` that are not in the game's list `have`, nearest first. The matrix must be the room pass's.
pub fn missing(mem: &Mem, have: &[u16]) -> Vec<u16> { look(mem, have).into_iter().map(|s| s.0).filter(|r| !have.contains(r)).collect() }
/// Every room to be seen from the first of `have`, with the part of the screen it shows in.
pub fn look(mem: &Mem, have: &[u16]) -> Vec<(u16, Window)> {
    let Some(&first) = have.first() else { return vec![] };
    let screen = [mem.f32(0x639ad8), mem.f32(0x639adc), mem.f32(0x639ae0), mem.f32(0x639ae4)]; let focal = mem.f32(0x639a74);
    let mut seen: Vec<(u16, Window)> = vec![(first, screen)]; let mut todo = vec![0usize]; let mut turns = 0;
    while let Some(i) = todo.pop() {
        turns += 1; if turns > 400 { break; }
        let (room, w) = seen[i];
        for (to, p) in openings(mem, node(mem, room)) {
            if node(mem, to) == 0 { continue; }
            let Some(n) = on_screen(p, focal).and_then(|o| meet(o, w)) else { continue };
            match seen.iter().position(|s| s.0 == to) {
                None => { seen.push((to, n)); todo.insert(0, seen.len() - 1); }
                Some(j) => { let u = join(seen[j].1, n); if u.iter().zip(&seen[j].1).any(|(a, b)| (a - b).abs() > 1.0) { seen[j].1 = u; todo.insert(0, j); } }
            }
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;
    const S: Window = [-100.0, 100.0, -75.0, 75.0];
    #[test]
    fn an_opening_on_the_screen() {
        let q = |x: f32, z: f32| [[x - 10.0, -10.0, z], [x + 10.0, -10.0, z], [x + 10.0, 10.0, z], [x - 10.0, 10.0, z]];
        assert_eq!(on_screen(q(0.0, -100.0), 100.0), Some([-10.0, 10.0, -10.0, 10.0])); assert_eq!(on_screen(q(0.0, 50.0), 100.0), None, "behind the camera");
        let half = on_screen([[-5.0, -5.0, -100.0], [-5.0, -5.0, 100.0], [-5.0, 5.0, 100.0], [-5.0, 5.0, -100.0]], 100.0).unwrap(); assert!(half[0] <= -500.0 && half[1] == -5.0, "one goes past the camera: {half:?}");
        assert!(meet(on_screen(q(300.0, -100.0), 100.0).unwrap(), S).is_none()); assert_eq!(meet([-10.0, 10.0, -10.0, 10.0], S), Some([-10.0, 10.0, -10.0, 10.0]));
    }
    /// Rooms 1 to 4 behind one another: 1 opens to 2; 2 back to 1 and on to 3; 3 back to 2 and to 4, whose opening is not in line.
    #[test]
    fn the_search_goes_on_behind_an_opening_that_leads_back() {
        sim::init_runtime(); let mut m = Mem::default(); for p in [0x639000u32, 0x63b000, 0x4d5000, 0x10000] { m.push_region(p, a2m_gen_runtime::pages::Pages::zeroed(0x1000)); }
        m.set_f32(0x639a74, 100.0); for (i, v) in S.iter().enumerate() { m.set_f32(0x639ad8 + 4 * i as u32, *v); } for i in 0..3 { m.set_f32(MATRIX + 16 * i, 1.0); }
        let rooms: [&[(u8, i16, i16)]; 4] = [&[(2, 0, -100)], &[(1, 0, -100), (3, 0, -200)], &[(2, 0, -200), (4, 90, -300)], &[]];
        for (r, l) in rooms.iter().enumerate() {
            let (o, n, p) = (0x10000 + 0x400 * r as u32, 0x10100 + 0x400 * r as u32, 0x10200 + 0x400 * r as u32);
            m.set_u32(TABLE + 4 * (r as u32 + 1), o); m.set_u32(o + 0xc, n); if l.is_empty() { continue; } m.set_u32(n + 0x44, p); m.set_u32(p, l.len() as u32);
            for (k, &(to, x, z)) in l.iter().enumerate() { let e = p + 4 + 0x24 * k as u32; m.set_u8(e + 3, to); for (j, (dx, dy)) in [(-10, -10), (10, -10), (10, 10), (-10, 10)].into_iter().enumerate() { for (i, v) in [x + dx, dy, z].into_iter().enumerate() { m.set_i16(e + 4 + 6 * j as u32 + 2 * i as u32, v); } } }
        }
        assert_eq!(missing(&m, &[1, 2]), [3], "2's first opening leads back to 1, 3 lies behind the second; 4 is on the screen, but not through the gaps");
        for have in [&[1u16, 2, 3][..], &[], &[7]] { assert!(missing(&m, have).is_empty()); }
    }
}
