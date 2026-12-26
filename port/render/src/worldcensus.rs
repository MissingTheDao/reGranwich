//! Room vertices census (REGRANWICH_DIAG_WORLDMOVE=1, reads only): which room vertices move in the world? Per tick and room pass
//! (0x465710: its first argument, node at +8, the node's world matrix at node + 0x24: 9 rotation words, 3 translation words) every
//! vertex transformed by 0x4095e0 is compared with the previous tick: its model coordinates and its room's matrix.
use sim::mem::Mem;
use std::collections::{BTreeMap, HashMap};

type Mat = [u8; 32];
#[derive(Default)]
struct Room { kind: u8, seen: u64, vert: u64, mat: u64, ticks: u32, first: u32, last: u32 }
#[derive(Default)]
struct Census {
    step: u32, now: HashMap<(u32, u32), ([u8; 6], Mat)>, prev: HashMap<(u32, u32), ([u8; 6], Mat)>,
    level: u32, rooms: BTreeMap<(u32, u32), Room>, total: u64, fresh: u64, outside: u64, steps: u64, moving_steps: u64, moved_this: bool,
}
thread_local! { static C: std::cell::RefCell<Census> = std::cell::RefCell::new(Census::default()); }

pub fn enabled() -> bool { static E: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *E.get_or_init(|| std::env::var("REGRANWICH_DIAG_WORLDMOVE").as_deref() == Ok("1")) }

/// A level load: addresses are reused, nothing before it compares.
pub fn level() { C.with(|c| { let c = &mut *c.borrow_mut(); c.level += 1; c.now.clear(); c.prev.clear(); }) }

/// 0x4095e0's entry inside the room pass `pass` of object `obj` (0 = outside any).
pub fn vertex(mem: &Mem, step: u32, pass: u32, obj: u32, vtx: u32) {
    if pass == 0 { C.with(|c| c.borrow_mut().outside += 1); return; }
    let mut v = [0u8; 6]; for (i, b) in v.iter_mut().enumerate() { *b = mem.u8(vtx + i as u32); }
    let node = mem.u32(pass + 8);
    let mut m: Mat = [0; 32]; if node != 0 { for (i, b) in m.iter_mut().enumerate() { *b = mem.u8(node + 0x24 + i as u32); } m[18] = 0; m[19] = 0; }
    let kind = if obj != 0 { mem.u8(obj + 0x31) } else { 0 };
    C.with(|c| c.borrow_mut().add(step, pass, kind, vtx, v, m));
}

impl Census {
    fn add(&mut self, step: u32, pass: u32, kind: u8, vtx: u32, v: [u8; 6], m: Mat) {
        if step != self.step {
            self.prev = if step == self.step + 1 { std::mem::take(&mut self.now) } else { self.now.clear(); HashMap::new() };
            self.steps += 1; self.moving_steps += self.moved_this as u64; self.moved_this = false; self.step = step;
        }
        if self.now.insert((pass, vtx), (v, m)).is_some() { return; }   // once per tick
        self.total += 1;
        let Some((pv, pm)) = self.prev.get(&(pass, vtx)) else { self.fresh += 1; return };
        let r = self.rooms.entry((self.level, pass)).or_default();
        r.kind = kind; r.seen += 1;
        let (dv, dm) = (*pv != v, *pm != m);
        if dv { r.vert += 1; } if dm { r.mat += 1; }
        if dv || dm { self.moved_this = true; if r.last != step { r.ticks += 1; if r.first == 0 { r.first = step; } r.last = step; } }
    }
}

pub fn summary() {
    if !enabled() { return; }
    C.with(|c| { let c = c.borrow();
        let (s, v, m) = c.rooms.values().fold((0, 0, 0), |a, r| (a.0 + r.seen, a.1 + r.vert, a.2 + r.mat));
        eprintln!("worldmove: {} ticks, {} vertices, {} new that tick, {} outside a room pass; of {s} compared: model coordinates changed {v}, room matrix changed {m}; ticks with a mover {}", c.steps, c.total, c.fresh, c.outside, c.moving_steps + c.moved_this as u64);
        for ((l, p), r) in c.rooms.iter().filter(|(_, r)| r.vert + r.mat > 0) { eprintln!("worldmove: level load {l} room {p:x} type {}: {} compared, coordinates {}, matrix {}, in {} ticks {}..{}", r.kind, r.seen, r.vert, r.mat, r.ticks, r.first, r.last); }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts() {
        let mut c = Census::default();
        let (m, mut m2) = ([1u8; 32], [1u8; 32]); m2[20] = 9;
        for (step, v, mat) in [(1, [0u8; 6], m), (2, [0; 6], m), (3, [1; 6], m), (4, [1; 6], m2), (6, [2; 6], m)] { c.add(step, 7, 1, 100, v, mat); c.add(step, 7, 1, 100, v, mat); }
        let r = &c.rooms[&(0, 7)];
        assert_eq!((c.total, c.fresh, r.seen, r.vert, r.mat, r.ticks), (5, 2, 3, 1, 1, 2));   // step 6 follows a gap: new
    }
}
