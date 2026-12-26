//! The order the see-through polygons are drawn in, by depth. The original (inside 0x424020) goes through all pairs and exchanges; with a thousand or more of them in view (TRR01) that was half
//! of all the work of a step here, three quarters of it only reading the game's memory. The same exchanges on a copy, so that equal depths end up in the same order too. Hand-written.
use crate::mem::Mem;

/// `list`: `n` addresses of records with the depth at +8. Deepest first in the end: whatever is less deep than a later one changes places with it.
pub fn by_depth(mem: &mut Mem, list: u32, n: i32) {
    if n < 2 { return; }
    let mut v: Vec<(f32, u32)> = (0..n as u32).map(|i| { let r = mem.u32(list.wrapping_add(4 * i)); (mem.f32(r.wrapping_add(8)), r) }).collect();
    exchange(&mut v);
    for (i, x) in v.iter().enumerate() { mem.set_u32(list.wrapping_add(4 * i as u32), x.1); }
}

/// for every place in turn: each later one that is smaller changes with it at once
fn exchange(v: &mut [(f32, u32)]) {
    for i in 0..v.len() {
        let (a, rest) = v.split_at_mut(i + 1); let mut top = a[i];
        for x in rest { if x.0 < top.0 { std::mem::swap(x, &mut top); } }
        a[i] = top;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// the original's loops, word for word
    fn plain(v: &mut [(f32, u32)]) { let n = v.len(); let mut i = 0; while i + 1 < n { let mut j = i + 1; while j < n { if v[j].0 < v[i].0 { v.swap(i, j); } j += 1; } i += 1; } }
    #[test]
    fn the_same_order_as_the_original_with_equal_depths_and_without_numbers() {
        let mut x = 12345u32; let mut r = |m: u32| { x = x.wrapping_mul(1103515245).wrapping_add(12345); (x >> 16) % m };
        for round in 0..200 {
            let n = r(60) as usize; let v: Vec<(f32, u32)> = (0..n).map(|i| (if round % 5 == 0 && r(9) == 0 { f32::NAN } else { -(r(12) as f32) * 0.5 }, i as u32)).collect();
            let (mut a, mut b) = (v.clone(), v); exchange(&mut a); plain(&mut b);
            assert_eq!(a.iter().map(|x| x.1).collect::<Vec<_>>(), b.iter().map(|x| x.1).collect::<Vec<_>>());
        }
    }
}
