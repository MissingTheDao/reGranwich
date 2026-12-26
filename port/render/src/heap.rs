//! The C library heap, host side. Behaviour of the original's debug runtime
//! as the game can see it: a fresh block is filled with 0xCD, the 4 guard bytes on each side with 0xFD, a freed
//! block (with its guards) with 0xDD (`_free_dbg` 0x46ba50 memsets the whole block before HeapFree).
//!
//! Placement is a policy, not game knowledge:
//! - `Plain`: blocks one after another from a base (16-byte aligned, a 0x20 header gap before each block as the
//!   debug runtime has); the room of freed blocks is used again (`Room`). Normal play and the plain gate run.
//! - `Scripted`: gate runs only. Allocation n goes to the address the reference capture gave allocation n, from a
//!   table generated from the reference's call log (tools/game/heap_table.py; kept outside the repository, loaded from the
//!   path in `REGRANWICH_HEAP_TABLE`, never compiled in). Any divergence fails loudly: a different size at n, a target
//!   overlapping a block still live here, an unknown or double free, more allocations than the table inside the gate
//!   window, a different header. After the window, allocations go to a disjoint overflow range.
//!
//! Memory: one region per policy area. Scripted: the reference heap span, filled with a poison byte (0xA5) so that
//! reads of bytes the reference never gave the game are visible. Plain: a zeroed region from the base.

use sim::mem::Mem;
use std::collections::BTreeMap;

pub const FILL_NEW: u8 = 0xcd;
pub const FILL_GUARD: u8 = 0xfd;
pub const FILL_DEAD: u8 = 0xdd;
pub const POISON: u8 = 0xa5;
/// debug-runtime block header before the data (_CrtMemBlockHeader, 0x20 bytes incl. the leading guard)
pub const HEADER: u32 = 0x20;
/// plain policy: the region size reserved from the base
pub const PLAIN_SPAN: u32 = 0x1000_0000;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry { pub n: u32, pub size: u32, pub addr: u32, pub main_thread: bool }

#[derive(Clone, Debug)]
pub struct Table { pub header: String, pub entries: Vec<Entry> }

impl Table {
    /// `# heap table v1 <header text>` then `n size addr thread` per line (hex size/addr, thread m/t).
    pub fn parse(text: &str) -> Result<Table, String> {
        let mut lines = text.lines();
        let first = lines.next().ok_or("empty heap table")?;
        let header = first.strip_prefix("# heap table v1 ").ok_or("not a heap table v1")?.to_string();
        let mut entries = Vec::new();
        for (k, l) in lines.enumerate() {
            let l = l.trim();
            if l.is_empty() || l.starts_with('#') { continue; }
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() != 4 { return Err(format!("heap table line {}: 4 fields expected", k + 2)); }
            let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).map_err(|_| format!("heap table line {}: {s}", k + 2));
            let n: u32 = f[0].parse().map_err(|_| format!("heap table line {}: n", k + 2))?;
            if n as usize != entries.len() { return Err(format!("heap table line {}: allocation {} out of order", k + 2, n)); }
            entries.push(Entry { n, size: hex(f[1])?, addr: hex(f[2])?, main_thread: f[3] == "m" });
        }
        Ok(Table { header, entries })
    }
}

#[derive(Clone, Debug)]
pub enum Placement {
    Plain { base: u32 },
    /// `window_end`: the first step after the gate window (allocations past the table fail before it)
    Scripted { table: Table, window_end: u32, overflow_base: u32 },
}

/// Freed ranges of an address space, joined where they touch (start -> end).
#[derive(Default, Debug)]
pub struct Room(BTreeMap<u32, u32>);
impl Room {
    /// The smallest freed range that holds `len` bytes, cut to that length.
    pub fn take(&mut self, len: u32) -> Option<u32> {
        let (a, b) = self.0.iter().map(|(a, b)| (*a, *b)).filter(|(a, b)| b - a >= len).min_by_key(|(a, b)| (b - a, *a))?;
        self.0.remove(&a); if b - a > len { self.0.insert(a + len, b); }
        Some(a)
    }
    /// (pieces, bytes, the largest)
    pub fn sizes(&self) -> (usize, u32, u32) { (self.0.len(), self.0.iter().map(|(a, b)| b - a).sum(), self.0.iter().map(|(a, b)| b - a).max().unwrap_or(0)) }
    pub fn give(&mut self, start: u32, end: u32) {
        let (mut a, mut b) = (start, end);
        if let Some((&s, &e)) = self.0.range(..start).next_back() { assert!(e <= start, "freed twice: {start:#x}"); if e == start { self.0.remove(&s); a = s; } }
        if let Some((&s, &e)) = self.0.range(start..).next() { assert!(s >= end, "freed twice: {start:#x}"); if s == end { self.0.remove(&s); b = e; } }
        self.0.insert(a, b);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block { pub n: u32, pub size: u32, pub live: bool }

pub struct Heap {
    placement: Placement,
    /// data address -> block (live and freed; freed blocks stay as 0xDD until a new block covers them)
    blocks: BTreeMap<u32, Block>,
    n: u32,
    next: u32,
    overflow_next: u32,
    /// plain policy: freed blocks with their headers and guards
    room: Room,
}

impl Heap {
    /// Maps the policy's memory into `mem` and returns the heap. Scripted: the table's header must equal `run_header`.
    pub fn new(mem: &mut Mem, placement: Placement, run_header: &str) -> Result<Heap, String> {
        let (next, overflow_next) = match &placement {
            Placement::Plain { base } => {
                mem.push_region(*base, sim_pages_zeroed(PLAIN_SPAN as usize));
                (*base + HEADER, 0)
            }
            Placement::Scripted { table, overflow_base, .. } => {
                if table.header != run_header {
                    return Err(format!("heap table header differs:\n  table {}\n  run   {}", table.header, run_header));
                }
                let lo = table.entries.iter().map(|e| e.addr - HEADER).min().unwrap_or(0) & !0xfff;
                let hi = table.entries.iter().map(|e| e.addr + e.size + 4).max().unwrap_or(0);
                if hi > lo { mem.add(lo, vec![POISON; (hi - lo) as usize]); }
                mem.push_region(*overflow_base, sim_pages_zeroed(PLAIN_SPAN as usize));
                if *overflow_base < hi && *overflow_base + PLAIN_SPAN > lo { return Err("overflow range overlaps the scripted span".into()); }
                (0, *overflow_base + HEADER)
            }
        };
        Ok(Heap { placement, blocks: BTreeMap::new(), n: 0, next, overflow_next, room: Room::default() })
    }

    /// Allocation count so far (the next allocation's number).
    pub fn count(&self) -> u32 { self.n }

    /// malloc(size) at game step `step` on the main thread or not; 0 for size 0 is not special (the runtime returns a
    /// block for 0 too). Err = a loud gate failure (scripted policy).
    pub fn malloc(&mut self, mem: &mut Mem, size: u32, step: u32, main_thread: bool) -> Result<u32, String> {
        let n = self.n;
        let addr = match &self.placement {
            Placement::Plain { .. } => {
                let len = Self::plain_len(size);
                match self.room.take(len) {
                    Some(a) => a + HEADER,
                    None => {
                        let a = self.next;
                        self.next = a + len;
                        if self.next - HEADER >= self.plain_end() { return Err("plain heap exhausted".into()); }
                        a
                    }
                }
            }
            Placement::Scripted { table, window_end, .. } => match table.entries.get(n as usize) {
                Some(e) => {
                    if e.size != size { return Err(format!("heap: allocation {n} is {size:#x} bytes, the reference's is {:#x}", e.size)); }
                    if e.main_thread != main_thread { return Err(format!("heap: allocation {n} from another thread than the reference's")); }
                    let (lo, hi) = (e.addr - HEADER, e.addr + size + 4);
                    if let Some((a, b)) = self.blocks.range(..hi + HEADER).rev().find(|(a, b)| b.live && **a + b.size + 4 > lo && **a - HEADER < hi) {
                        return Err(format!("heap: allocation {n} at {:#x} overlaps live block {} at {a:#x} (a missing or late free)", e.addr, b.n));
                    }
                    e.addr
                }
                None if step < *window_end => return Err(format!("heap: allocation {n} at step {step} is past the reference table")),
                None => {
                    let a = self.overflow_next;
                    self.overflow_next = (a + size + 4 + HEADER + 15) & !15;
                    a
                }
            },
        };
        // drop freed blocks the new one covers (their bytes are overwritten below)
        let covered: Vec<u32> = self.blocks.range(addr.saturating_sub(0x1000_0000)..addr + size + 4 + HEADER)
            .filter(|(a, b)| !b.live && **a < addr + size + 4 && **a + b.size + 4 > addr - HEADER).map(|(a, _)| *a).collect();
        for a in covered { self.blocks.remove(&a); }
        let mut bytes = vec![FILL_GUARD; size as usize + 8];
        for b in &mut bytes[4..4 + size as usize] { *b = FILL_NEW; }
        if !mem.write_bytes(addr - 4, &bytes) { return Err(format!("heap: no memory at {addr:#x}+{size:#x}")); }
        self.blocks.insert(addr, Block { n, size, live: true });
        self.n += 1;
        Ok(addr)
    }

    /// free(ptr): NULL is a no-op; an unknown or already freed pointer is an error (loud in every policy: the original
    /// debug runtime asserts on both).
    pub fn free(&mut self, mem: &mut Mem, ptr: u32) -> Result<(), String> {
        if ptr == 0 { return Ok(()); }
        let b = match self.blocks.get_mut(&ptr) {
            Some(b) if b.live => b,
            Some(b) => return Err(format!("heap: double free of allocation {} at {ptr:#x}", b.n)),
            None => return Err(format!("heap: free of unknown pointer {ptr:#x}")),
        };
        b.live = false;
        let size = b.size;
        mem.write_bytes(ptr - 4, &vec![FILL_DEAD; size as usize + 8]);
        if let Placement::Plain { .. } = self.placement { self.room.give(ptr - HEADER, ptr - HEADER + Self::plain_len(size)); }
        Ok(())
    }

    /// The block holding `p` (live or freed): (number, data address, size, live).
    pub fn block_of(&self, p: u32) -> Option<(u32, u32, u32, bool)> {
        let (a, b) = self.blocks.range(..=p).next_back()?;
        (p <= *a + b.size).then_some((b.n, *a, b.size, b.live))
    }

    /// The A2MH v1 dump of the live blocks (newest first, as the capture's walk), block use 1, request = number.
    pub fn dump(&self, mem: &Mem) -> Vec<u8> {
        let live: Vec<(&u32, &Block)> = self.blocks.iter().filter(|(_, b)| b.live).collect();
        let mut v: Vec<(u32, u32, u32)> = live.iter().map(|(a, b)| (b.n, **a, b.size)).collect();
        v.sort_by(|x, y| y.0.cmp(&x.0));
        let mut out = b"A2MH".to_vec();
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(v.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for (n, a, size) in v {
            for w in [a, size, 1, n] { out.extend_from_slice(&w.to_le_bytes()); }
            out.extend_from_slice(&mem.read_bytes(a, size as usize).unwrap_or_else(|| vec![0; size as usize]));
        }
        out
    }

    /// a block of the plain policy with its header and guards, to the next block's header
    fn plain_len(size: u32) -> u32 { (size + 4 + HEADER + 15) & !15 }
    /// (highest address used so far, from the start) of the plain policy
    pub fn plain_used(&self) -> u32 { match &self.placement { Placement::Plain { base } => self.next - HEADER - base, _ => 0 } }
    fn plain_end(&self) -> u32 {
        match &self.placement { Placement::Plain { base } => base + PLAIN_SPAN, _ => 0 }
    }
}

fn sim_pages_zeroed(len: usize) -> a2m_gen_runtime::pages::Pages { a2m_gen_runtime::pages::Pages::zeroed(len) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_play_uses_freed_room_again() {
        let mut mem = Mem::default(); let mut h = Heap::new(&mut mem, Placement::Plain { base: 0x1000_0000 }, "").unwrap();
        let keep = h.malloc(&mut mem, 0x18, 0, true).unwrap(); mem.write_bytes(keep, &[7; 0x18]);
        let mut used = 0;
        for level in 0..300u32 {
            // sizes as in the recording (3.3 MB a level), a little different each time
            let v: Vec<u32> = (0..40).map(|i| h.malloc(&mut mem, 0x1000 + 0x137 * ((i * 7 + level) % 50) + if i == 0 { 0x30_0000 + level % 9 * 0x1000 } else { 0 }, 0, true).unwrap()).collect();
            for (i, a) in v.iter().enumerate() { assert!(a % 16 == 0 && !v[..i].contains(a)); assert_eq!(mem.read_bytes(*a, 4).unwrap(), [FILL_NEW; 4]); }
            for a in v.iter().rev() { h.free(&mut mem, *a).unwrap(); }
            if level == 8 { used = h.plain_used(); }
        }
        assert!(h.plain_used() < used + 0x1_0000, "{} after 300 levels, {used} after 9 (1 GB without using it again)", h.plain_used()); assert!(h.blocks.len() < 200);
        assert_eq!(mem.read_bytes(keep, 0x18).unwrap(), [7; 0x18]);
    }
    #[test]
    fn room_joins_and_cuts() {
        let mut r = Room::default(); r.give(0x100, 0x200); r.give(0x300, 0x400); r.give(0x200, 0x300); assert_eq!(r.0.len(), 1);
        assert_eq!((r.take(0x40), r.take(0x400), r.take(0x2c0), r.take(1)), (Some(0x100), None, Some(0x140), None));
        r.give(0x100, 0x110); assert!(std::panic::catch_unwind(move || r.give(0x108, 0x118)).is_err());
    }
    fn table(entries: &[(u32, u32)]) -> Table {
        let mut t = String::from("# heap table v1 H\n");
        for (k, (s, a)) in entries.iter().enumerate() { t += &format!("{k} {s:x} {a:x} m\n"); }
        Table::parse(&t).unwrap()
    }

    #[test]
    fn plain_fills_and_frees() {
        let mut mem = Mem::default();
        let mut h = Heap::new(&mut mem, Placement::Plain { base: 0x1000_0000 }, "").unwrap();
        let a = h.malloc(&mut mem, 8, 0, true).unwrap();
        assert_eq!(mem.read_bytes(a - 4, 16).unwrap(), [0xfd, 0xfd, 0xfd, 0xfd, 0xcd, 0xcd, 0xcd, 0xcd, 0xcd, 0xcd, 0xcd, 0xcd, 0xfd, 0xfd, 0xfd, 0xfd]);
        let b = h.malloc(&mut mem, 3, 0, true).unwrap();
        assert!(b >= a + 8 + 4 + HEADER && b % 16 == 0);
        h.free(&mut mem, a).unwrap();
        assert_eq!(mem.read_bytes(a, 8).unwrap(), vec![0xdd; 8]);
        assert!(h.free(&mut mem, a).unwrap_err().contains("double free"));
        assert!(h.free(&mut mem, 0x1234).unwrap_err().contains("unknown"));
        assert_eq!(h.block_of(b + 2), Some((1, b, 3, true)));
        let d = h.dump(&mem);
        assert_eq!(&d[..4], b"A2MH");
        assert_eq!(u32::from_le_bytes(d[8..12].try_into().unwrap()), 1);   // one live block
    }

    #[test]
    fn scripted_places_and_fails_loudly() {
        let mut mem = Mem::default();
        let t = table(&[(0x10, 0x0100_0040), (0x20, 0x0100_0080), (0x10, 0x0100_0040)]);
        let pl = Placement::Scripted { table: t.clone(), window_end: 100, overflow_base: 0x2000_0000 };
        assert!(Heap::new(&mut mem, pl.clone(), "other").is_err());
        let mut h = Heap::new(&mut mem, pl, "H").unwrap();
        assert_eq!(h.malloc(&mut mem, 0x10, 0, true).unwrap(), 0x0100_0040);
        assert_eq!(mem.u8(0x0100_0030), POISON);                        // never given to the game: poison
        assert_eq!(h.malloc(&mut mem, 0x20, 0, true).unwrap(), 0x0100_0080);
        // allocation 2 reuses block 0's address: block 0 must be freed first
        assert!(h.malloc(&mut mem, 0x10, 0, true).unwrap_err().contains("overlaps live block 0"));
        h.free(&mut mem, 0x0100_0040).unwrap();
        assert_eq!(h.malloc(&mut mem, 0x10, 0, true).unwrap(), 0x0100_0040);
        assert_eq!(mem.u8(0x0100_0040), FILL_NEW);
        // past the table: an error inside the window, the overflow range after it
        assert!(h.malloc(&mut mem, 4, 99, true).unwrap_err().contains("past the reference table"));
        assert_eq!(h.malloc(&mut mem, 4, 100, true).unwrap(), 0x2000_0000 + HEADER);
    }

    #[test]
    fn scripted_size_and_thread_mismatch() {
        let mut mem = Mem::default();
        let t = table(&[(0x10, 0x0100_0040)]);
        let mut h = Heap::new(&mut mem, Placement::Scripted { table: t.clone(), window_end: 10, overflow_base: 0x2000_0000 }, "H").unwrap();
        assert!(h.malloc(&mut mem, 0x11, 0, true).unwrap_err().contains("0x11 bytes"));
        let mut mem2 = Mem::default();
        let mut h2 = Heap::new(&mut mem2, Placement::Scripted { table: t, window_end: 10, overflow_base: 0x2000_0000 }, "H").unwrap();
        assert!(h2.malloc(&mut mem2, 0x10, 0, false).unwrap_err().contains("another thread"));
    }
}

#[cfg(test)]
mod reference_table {
    use super::*;
    /// With REGRANWICH_HEAP_TABLE set (a real reference table, LOCAL): it parses, maps, and replays its own sequence
    /// without a placement error when every block is freed only as the table's reuse requires.
    #[test]
    fn real_table_maps() {
        let Ok(p) = std::env::var("REGRANWICH_HEAP_TABLE") else { return };
        let t = Table::parse(&std::fs::read_to_string(p).unwrap()).unwrap();
        let mut mem = Mem::default();
        let header = t.header.clone();
        let n = t.entries.len();
        let mut h = Heap::new(&mut mem, Placement::Scripted { table: t.clone(), window_end: 1200, overflow_base: 0x4000_0000 }, &header).unwrap();
        for e in &t.entries {
            // free whatever live block the reference evidently freed before reusing its address
            let lo = e.addr - HEADER; let hi = e.addr + e.size + 4;
            let live: Vec<u32> = (0..h.count()).filter_map(|k| { let f = &t.entries[k as usize]; h.block_of(f.addr).filter(|b| b.3 && b.0 == k && f.addr + f.size + 4 > lo && f.addr - HEADER < hi).map(|_| f.addr) }).collect();
            for a in live { h.free(&mut mem, a).unwrap(); }
            assert_eq!(h.malloc(&mut mem, e.size, 0, e.main_thread).unwrap(), e.addr);
        }
        assert_eq!(h.count() as usize, n);
    }
}
