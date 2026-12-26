/// A set of byte regions, each at its original address (the arena, the globals 0x4b1800..0x4b4000, the camera
/// block 0x52fce0, the focal 0x4efb30, the pass context at *0x4efac0, the game block). All values little-endian.
///
/// Lookup (first-match segments, 0.4.0 perf step 1, 2026-12-03): `segs` holds, sorted by address, the ranges in which each
/// region is the FIRST region holding the address (the region minus every earlier region). An access wholly inside one
/// segment belongs to that segment's region, the answer of the in-order scan; anything else (a straddle across a segment
/// edge, len 0) takes the scan. `blocks[addr >> 16]` is the first segment touching that 64 KiB block (u32::MAX: none), so a
/// lookup is one table load and a bounds check (the first version's binary search cost more than the old scan). `regions` is private so every change goes through push_region / set_region_pages, which
/// rebuild `segs` (a derived clone copies an equal table). Debug and test builds assert every answer against the scan.
#[derive(Debug, Clone, Default)]
pub struct Mem { regions: Vec<(u32, crate::pages::Pages)>, segs: Vec<Seg>, blocks: std::sync::Arc<[u32]>,
    /// the direct page table (Mem fast path):
    /// per 64 KiB block an index into `pte` (u32::MAX: no entry), there per 4 KiB guest page (region index << 32
    /// | page index in that region's Pages), u64::MAX: none. An entry exists only for a page wholly inside one first-match
    /// segment of a region whose page grid it shares; everything else takes the segment lookup. Rebuilt with `segs`
    /// (every region change); clones and copy-on-write copies change no index. MEMFAST=0: not built (the old path only).
    pt: std::sync::Arc<[u32]>, pte: std::sync::Arc<[[u64; 16]]> }
/// a first-match segment: [lo, hi) of region `idx` (based at `base`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seg { lo: u32, hi: u64, base: u32, idx: u32 }
/// the harness hooks of every access (taint / uninit / port-write tracking, watch points): on by default; the real-time
/// player switches them off (hand-written 2026-11-24, speed: rplay uses none of them)
pub static MEM_HOOKS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
impl Mem {
    /// DEMAND_ZERO (freerun): a write to unmapped memory above the null page maps a zero-filled 64 KiB page owned by the
    /// port and lands there (render working memory the simulation writes before it reads: draw-list scratch, polygon
    /// buffers); reads of never-written memory stay misses. Hand-written harness aid; off unless armed.
    fn demand_write(&mut self, a: u32, bytes: &[u8]) -> bool {
        if !DEMAND_ZERO.with(|d| d.get()) || a < 0x10000 { return false; }
        let end = a.wrapping_add(bytes.len() as u32 - 1);
        for page in [a & !0xffff, end & !0xffff] {
            if self.find(page.max(a.min(page.wrapping_add(0xffff))), 1).is_none() && self.find(if page == a & !0xffff { a } else { end }, 1).is_none() {
                self.push_region(page, crate::pages::Pages::zeroed(0x10000));
            }
        }
        for (k, b) in bytes.iter().enumerate() {
            let ad = a.wrapping_add(k as u32);
            if let Some((idx, off)) = self.find(ad, 1) { self.regions[idx].1.set(off, *b); } else { return false; }
        }
        true
    }
    pub fn add(&mut self, base: u32, bytes: Vec<u8>) {
        self.push_region(base, crate::pages::Pages::from(bytes));
    }
    /// Host bulk access (reGranwich loadio, 2026-12-05): writes `bytes` at `a` if one region holds the whole range;
    /// false otherwise (nothing written). No harness hooks (host writes are not game stores).
    pub fn write_bytes(&mut self, a: u32, bytes: &[u8]) -> bool {
        match self.find(a, bytes.len()) { Some((i, o)) => { self.regions[i].1.write(o, bytes); true } None => false }
    }
    /// Host bulk access: the `len` bytes at `a` if one region holds them.
    pub fn read_bytes(&self, a: u32, len: usize) -> Option<Vec<u8>> {
        let (i, o) = self.find(a, len)?;
        Some(self.regions[i].1.read_vec(o, len))
    }
    /// `N` bytes at `a` as an array: read_bytes without the allocation.
    #[inline]
    pub fn read_array<const N: usize>(&self, a: u32) -> Option<[u8; N]> { let (i, o) = self.find(a, N)?; Some(self.regions[i].1.read::<N>(o)) }
    /// A C string at `a` (stops at the first NUL or a missing byte), as bytes.
    pub fn cstr_bytes(&self, a: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut p = a;
        while let Some((i, o)) = self.find(p, 1) {
            let b = self.regions[i].1.get(o);
            if b == 0 { break; }
            out.push(b); p = p.wrapping_add(1);
        }
        out
    }
    /// the regions in lookup order (read only: changes go through push_region / set_region_pages)
    pub fn regions(&self) -> &[(u32, crate::pages::Pages)] { &self.regions }
    /// appends a region (it is found only where no earlier region holds the address) and rebuilds the segments
    pub fn push_region(&mut self, base: u32, pages: crate::pages::Pages) {
        self.regions.push((base, pages));
        self.rebuild_segs();
    }
    /// replaces region `i`'s bytes (its length may change) and rebuilds the segments (freerun's BSS swap)
    pub fn set_region_pages(&mut self, i: usize, pages: crate::pages::Pages) {
        self.regions[i].1 = pages;
        self.rebuild_segs();
    }
    /// region `i` made equal to `pages` (same length, else false): only what was written since where the marks allow it, a clone otherwise;
    /// the segments stay as they are
    pub fn refresh_region(&mut self, i: usize, pages: &crate::pages::Pages) -> bool {
        let Some((_, p)) = self.regions.get_mut(i) else { return false };
        if p.len() != pages.len() { return false; }
        if !p.refresh_from(pages) { *p = pages.clone(); }
        true
    }
    /// Makes this copy equal to `src` again without a whole clone (pages.rs refresh_from). Regions appended to this copy stay. False, with
    /// the content not usable, when the regions of `src` are not the first ones here (base, length): clone then.
    pub fn refresh_from(&mut self, src: &Mem) -> bool {
        if self.regions.len() < src.regions.len() || self.regions.iter().zip(&src.regions).any(|(a, b)| a.0 != b.0 || a.1.len() != b.1.len()) { return false; }
        src.regions.iter().enumerate().all(|(i, r)| self.refresh_region(i, &r.1))
    }
    fn rebuild_segs(&mut self) {
        let mut covered: Vec<(u64, u64)> = Vec::new();   // the earlier regions' union: sorted, disjoint, merged
        let mut segs = Vec::new();
        for (idx, (base, data)) in self.regions.iter().enumerate() {
            let (lo, hi) = (*base as u64, *base as u64 + data.len() as u64);
            if lo >= hi { continue; }
            let mut cur = lo;
            for &(c0, c1) in &covered {
                if c1 <= cur { continue; }
                if c0 >= hi { break; }
                if c0 > cur { segs.push(Seg { lo: cur as u32, hi: c0, base: *base, idx: idx as u32 }); }
                cur = c1;
                if cur >= hi { break; }
            }
            if cur < hi { segs.push(Seg { lo: cur as u32, hi, base: *base, idx: idx as u32 }); }
            covered.push((lo, hi));
            covered.sort_unstable();
            let mut merged: Vec<(u64, u64)> = Vec::with_capacity(covered.len());
            for (a, b) in covered { match merged.last_mut() { Some(m) if a <= m.1 => m.1 = m.1.max(b), _ => merged.push((a, b)) } }
            covered = merged;
        }
        segs.sort_unstable_by_key(|s| s.lo);
        let mut blocks = vec![u32::MAX; 0x10000];
        for (k, sg) in segs.iter().enumerate() {
            for b in (sg.lo >> 16) as usize..=((sg.hi - 1) >> 16) as usize { if blocks[b] == u32::MAX { blocks[b] = k as u32; } }
        }
        // the direct page table (see the struct): a guest page wholly inside one segment, on its region's page grid
        static MEMFAST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let (mut pt, mut pte) = (Vec::new(), Vec::<[u64; 16]>::new());
        if *MEMFAST.get_or_init(|| std::env::var("MEMFAST").map_or(true, |v| v != "0")) {
            pt = vec![u32::MAX; 0x10000];
            for sg in &segs {
                let mut page = (sg.lo as u64 + 0xfff) & !0xfff;
                while page + 0x1000 <= sg.hi {
                    let off = page - sg.base as u64;
                    if off % 0x1000 == 0 {
                        let b = (page >> 16) as usize;
                        if pt[b] == u32::MAX { pt[b] = pte.len() as u32; pte.push([u64::MAX; 16]); }
                        pte[pt[b] as usize][((page >> 12) & 15) as usize] = (sg.idx as u64) << 32 | off / 0x1000;
                    }
                    page += 0x1000;
                }
            }
        }
        self.segs = segs;
        self.blocks = blocks.into();
        self.pt = pt.into();
        self.pte = pte.into();
    }
    /// The direct page table's answer for [a, a + n): (region, page, offset in the page), or None (then the segment lookup
    /// answers). Debug and test builds assert it against the reference scan.
    #[inline(always)]
    fn fast(&self, a: u32, n: usize) -> Option<(usize, usize, usize)> {
        let o = (a & 0xfff) as usize;
        if n == 0 || o + n > 0x1000 { return None; }
        let t = *self.pt.get((a >> 16) as usize)?;
        if t == u32::MAX { return None; }
        let e = self.pte[t as usize][((a >> 12) & 15) as usize];
        if e == u64::MAX { return None; }
        let (r, p) = ((e >> 32) as usize, (e & 0xffff_ffff) as usize);
        debug_assert_eq!(self.find_scan(a, n), Some((r, p * 0x1000 + o)), "page table {a:#x}+{n} differs from the scan");
        Some((r, p, o))
    }
    /// The region holding [addr, addr + len), and the offset in it; None if no single region holds it. The first such
    /// region in list order wins (regions overlap: the exe data 0x45e000..0x4b1a00 and the demand page 0x4b0000..).
    #[inline]
    pub fn find(&self, addr: u32, len: usize) -> Option<(usize, usize)> {
        let r = self.find_seg(addr, len);
        debug_assert_eq!(r, self.find_scan(addr, len), "segment lookup {addr:#x}+{len} differs from the scan");
        r
    }
    /// the block's first segment, then the following ones while they start at or below addr (a mixed block such as
    /// 0x4b0000: the exe data's segment, then the demand page's); a straddle, len 0 or no segment take the scan
    #[inline(always)]
    fn find_seg(&self, addr: u32, len: usize) -> Option<(usize, usize)> {
        let end = addr as u64 + len as u64;
        if let Some(&first) = self.blocks.get((addr >> 16) as usize) {
            let mut i = first as usize;
            while let Some(sg) = self.segs.get(i) {
                if addr < sg.lo || len == 0 { break; }
                if end <= sg.hi { return Some((sg.idx as usize, (addr - sg.base) as usize)); }
                if (addr as u64) < sg.hi { break; }   // straddles this segment's end
                i += 1;
            }
        }
        self.find_scan(addr, len)
    }
    /// the reference lookup: every region in order, the first that holds [addr, addr + len)
    #[inline(never)]
    fn find_scan(&self, addr: u32, len: usize) -> Option<(usize, usize)> {
        for (idx, (base, data)) in self.regions.iter().enumerate() {
            if addr >= *base && addr as usize + len <= *base as usize + data.len() { return Some((idx, (addr - base) as usize)); }
        }
        None
    }
    #[inline(always)]
    pub fn u8(&self, a: u32) -> u8 {
        read_hit(a, 1);
        if let Some((r, p, o)) = self.fast(a, 1) { return self.regions[r].1.page(p)[o]; }
        self.u8_slow(a)
    }
    #[inline(always)]
    pub fn u16(&self, a: u32) -> u16 {
        read_hit(a, 2);
        if let Some((r, p, o)) = self.fast(a, 2) { return u16::from_le_bytes(self.regions[r].1.page(p)[o..o + 2].try_into().unwrap()); }
        self.u16_slow(a)
    }
    #[inline(always)]
    pub fn i16(&self, a: u32) -> i16 {
        read_hit(a, 2);
        if let Some((r, p, o)) = self.fast(a, 2) { return i16::from_le_bytes(self.regions[r].1.page(p)[o..o + 2].try_into().unwrap()); }
        self.i16_slow(a)
    }
    #[inline(always)]
    pub fn u32(&self, a: u32) -> u32 {
        read_hit(a, 4);
        if let Some((r, p, o)) = self.fast(a, 4) { return u32::from_le_bytes(self.regions[r].1.page(p)[o..o + 4].try_into().unwrap()); }
        self.u32_slow(a)
    }
    #[inline(always)]
    pub fn i32(&self, a: u32) -> i32 {
        read_hit(a, 4);
        if let Some((r, p, o)) = self.fast(a, 4) { return i32::from_le_bytes(self.regions[r].1.page(p)[o..o + 4].try_into().unwrap()); }
        self.i32_slow(a)
    }
    // the paths outside the page table (an access over a page end, overlapping regions, unmapped), kept out of the inlined accessors
    #[cold] #[inline(never)]
    fn u8_slow(&self, a: u32) -> u8 {
        self.find(a, 1).map(|(idx, off)| self.regions[idx].1.get(off)).unwrap_or_else(|| miss(a))
    }
    #[cold] #[inline(never)]
    fn u16_slow(&self, a: u32) -> u16 {
        self.find(a, 2).map(|(idx, off)| u16::from_le_bytes(self.regions[idx].1.read::<2>(off)))
            .unwrap_or_else(|| miss(a))
    }
    #[cold] #[inline(never)]
    fn i16_slow(&self, a: u32) -> i16 {
        self.find(a, 2).map(|(idx, off)| i16::from_le_bytes(self.regions[idx].1.read::<2>(off)))
            .unwrap_or_else(|| miss(a))
    }
    #[cold] #[inline(never)]
    fn u32_slow(&self, a: u32) -> u32 {
        self.find(a, 4).map(|(idx, off)| u32::from_le_bytes(self.regions[idx].1.read::<4>(off)))
            .unwrap_or_else(|| miss(a))
    }
    #[cold] #[inline(never)]
    fn i32_slow(&self, a: u32) -> i32 {
        self.find(a, 4).map(|(idx, off)| i32::from_le_bytes(self.regions[idx].1.read::<4>(off)))
            .unwrap_or_else(|| miss(a))
    }
    #[cold] #[inline(never)]
    fn set_slow(&mut self, a: u32, v: &[u8]) {
        if let Some((idx, off)) = self.find(a, v.len()) { self.regions[idx].1.write(off, v); }
        else if !self.demand_write(a, v) { miss::<u8>(a); }   // dropped write: counted with the unmapped reads
    }
    /// f32 / f64 views (x87 float operands of the generated code)
    #[inline]
    pub fn f32(&self, a: u32) -> f32 { f32::from_bits(self.u32(a)) }
    #[inline]
    pub fn f64(&self, a: u32) -> f64 { f64::from_bits(self.u32(a) as u64 | (self.u32(a + 4) as u64) << 32) }
    /// 8 raw bytes (Ghidra's untyped 8-byte type, module 4; hand-written).
    #[inline]
    pub fn u64(&self, a: u32) -> u64 { self.u32(a) as u64 | (self.u32(a + 4) as u64) << 32 }
    #[inline]
    pub fn set_u64(&mut self, a: u32, v: u64) { self.set_u32(a, v as u32); self.set_u32(a + 4, (v >> 32) as u32) }
    #[inline]
    pub fn set_f32(&mut self, a: u32, v: f32) { self.set_u32(a, v.to_bits()) }
    #[inline]
    pub fn set_f64(&mut self, a: u32, v: f64) { let b = v.to_bits(); self.set_u32(a, b as u32); self.set_u32(a + 4, (b >> 32) as u32) }
    /// `len` bytes from `a` set to `v`: exactly as `len` calls of `set_u8` (2026-12-18: frame_enter zeroed new frames byte by
    /// byte, 8 % of a game thread). One region holding them all and no write hooks: filled page by page; else per byte.
    pub fn fill(&mut self, a: u32, len: u32, v: u8) {
        if !MEM_HOOKS.load(std::sync::atomic::Ordering::Relaxed) {
            if let Some((idx, off)) = self.find(a, len as usize) { self.regions[idx].1.fill(off, len as usize, v); return; }
        }
        for i in 0..len { self.set_u8(a.wrapping_add(i), v); }
    }
    #[inline]
    pub fn set_u8(&mut self, a: u32, v: u8) {
        watch_hit(a, 1, v as i64);
        if let Some((r, p, o)) = self.fast(a, 1) { self.regions[r].1.page_for_write(p)[o] = v; return; }
        self.set_slow(a, &[v]);
    }
    #[inline]
    pub fn set_u16(&mut self, a: u32, v: u16) {
        watch_hit(a, 2, v as i64);
        if let Some((r, p, o)) = self.fast(a, 2) { self.regions[r].1.page_for_write(p)[o..o + 2].copy_from_slice(&v.to_le_bytes()); return; }
        self.set_slow(a, &v.to_le_bytes());
    }
    #[inline]
    pub fn set_i16(&mut self, a: u32, v: i16) {
        watch_hit(a, 2, v as i64);
        if let Some((r, p, o)) = self.fast(a, 2) { self.regions[r].1.page_for_write(p)[o..o + 2].copy_from_slice(&v.to_le_bytes()); return; }
        self.set_slow(a, &v.to_le_bytes());
    }
    #[inline]
    pub fn set_u32(&mut self, a: u32, v: u32) {
        watch_hit(a, 4, v as i64);
        if let Some((r, p, o)) = self.fast(a, 4) { self.regions[r].1.page_for_write(p)[o..o + 4].copy_from_slice(&v.to_le_bytes()); return; }
        self.set_slow(a, &v.to_le_bytes());
    }
    #[inline]
    pub fn set_i32(&mut self, a: u32, v: i32) {
        watch_hit(a, 4, v as i64);
        if let Some((r, p, o)) = self.fast(a, 4) { self.regions[r].1.page_for_write(p)[o..o + 4].copy_from_slice(&v.to_le_bytes()); return; }
        self.set_slow(a, &v.to_le_bytes());
    }
}


// Debug aid (hand-written harness code): MEMWATCH=<hex addr> reports every write that covers it, with the last
// C line recorded by the generated code's trace (crate::gen::tr, only for functions generated with --trace).
/// Addresses the port wrote since the set was armed (freerun's write-based classification; hand-written).
thread_local! { pub static DEMAND_ZERO: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
thread_local! { pub static PORTW: std::cell::RefCell<Option<std::collections::HashSet<u32>>> = const { std::cell::RefCell::new(None) }; }
/// the hook: one inlined flag load, the body out of line (0.4.0 perf step 2, inlining only)
#[inline(always)]
fn watch_hit(a: u32, n: u32, v: i64) {
    if MEM_HOOKS.load(std::sync::atomic::Ordering::Relaxed) { watch_hit_on(a, n, v); }
}
#[inline(never)] #[cold]
fn watch_hit_on(a: u32, n: u32, v: i64) {
    if let Some(h) = crate::hooks().log_write { h(a, n, v) }   // the equality harness's host-call write record (perf/harness.rs)
    PORTW.with(|p| if let Some(set) = p.borrow_mut().as_mut() { for j in 0..n { set.insert(a + j); } });
    // whether the copied value came from a read of a host-tainted byte (the reader check's own propagation; hand-written)
    let host_copy = LAST_UNINIT_READ.with(|l| l.get().map(|x| x.2).unwrap_or(false));
    UNINIT.with(|u| if let Some(set) = u.borrow_mut().as_mut() {
        let last = LAST_UNINIT_READ.with(|l| l.take());
        STALE_COPIED.with(|sc| {
            let mut sc = sc.borrow_mut();
            for j in 0..n { set.remove(&(a + j)); sc.remove(&(a + j)); }
            if let Some((len, mask, reported)) = last {
                if len == n {
                    for j in 0..n { if mask & (1 << j) != 0 { sc.insert(a + j); } }
                    // a copy is not a use: withdraw the taint read the copy's load reported
                    if reported { TAINTREADS.with(|r| { r.borrow_mut().pop(); }); TAINTMASK.with(|m| { m.borrow_mut().pop(); }); }
                }
            }
        });
    });
    // MEMWATCH=<hex>[,<hex>...]: several addresses (comma list, 2026-11-25)
    thread_local! { static W: Vec<u32> = crate::env_var!(crate::RUNTIME_DIAG, "MEMWATCH").map(|x| x.split(',').filter_map(|t| u32::from_str_radix(t.trim().trim_start_matches("0x"), 16).ok()).collect()).unwrap_or_default(); }
    WRITELOG.with(|l| if let Some(v) = l.borrow_mut().as_mut() {
        let t = crate::calls::TRACE.lock().unwrap().len();
        v.push((a, n, crate::calls::where_now(), t));
    });
    TAINT.with(|t| if let Some(set) = t.borrow_mut().as_mut() {
        let last = crate::calls::TRACE.lock().unwrap().last().copied().unwrap_or((0, 0));
        // the stale-store rule applies only while the traced function is the one running (hand-written fix: the last
        // trace entry outlives its function, and every later untraced write was taken for its stale store)
        let st = if crate::calls::where_now().0 == last.0 { stale_bytes(last, n) } else { 0..0 };
        let copied = STALE_COPIED.with(|sc| { let sc = sc.borrow(); (0..n).map(|j| sc.contains(&(a + j))).collect::<Vec<_>>() });
        // a stale-stack copy stays tainted only when it copies a tainted byte (host taint is not the stale rule's)
        for j in 0..n { if st.contains(&j) || (copied[j as usize] && host_copy) { set.insert(a + j); } else { set.remove(&(a + j)); } }
        // stale-stack origin (hand-written, 2026-11-18): bytes whose last write was a stale-stack store (gen/stale.rs)
        // (stale copies too: a copy of uninitialised frame bytes, e.g. 0x4088b0 copying 0x408690's unwritten pad)
        STALE_ORIGIN.with(|o| { let mut o = o.borrow_mut(); for j in 0..n { if st.contains(&j) || copied[j as usize] { o.insert(a + j); } else { o.remove(&(a + j)); } } });
        // TAINTDBG=<hex addr>: report what this write does to that byte's taint (hand-written debug aid)
        if let Some(d) = crate::env_var!(crate::RUNTIME_DIAG, "TAINTDBG").ok().and_then(|x| u32::from_str_radix(x.trim_start_matches("0x"), 16).ok()) {
            if a <= d && d < a.wrapping_add(n) { eprintln!("TAINTDBG write {d:x} in {:x?}: stale {} copied {} host_copy {} -> tainted {}", crate::calls::where_now(), st.contains(&(d - a)), copied[(d - a) as usize], host_copy, set.contains(&d)); }
        }
    });
    W.with(|ws| for &w in ws.iter() {
        if a <= w && w < a.wrapping_add(n) {
            eprintln!("MEMWATCH {:x} <- write {:x}/{} value {:#x} in {:x?} (innermost generated function, C line or 0)", w, a, n, v, crate::calls::where_now());
            if crate::env_var!(crate::RUNTIME_DIAG, "MEMWATCHPATH").is_ok() {
                // the recent path: the last trace entry of each function change, newest first (up to 12)
                let t = crate::calls::TRACE.lock().unwrap();
                let mut path: Vec<(u32, u32)> = Vec::new();
                for e in t.iter().rev() { if path.last().map_or(true, |p| p.0 != e.0) { path.push(*e); if path.len() >= 12 { break; } } }
                eprintln!("    path {:x?}", path);
            }
        }
    });
}

thread_local! {
    /// Debug/harness aid: when Some, every write is logged as (address, length, last traced (function, line), trace length).
    pub static WRITELOG: std::cell::RefCell<Option<Vec<(u32, u32, (u32, u32), usize)>>> = std::cell::RefCell::new(None);
}

/// Bytes of a store that the ORIGINAL takes from an uninitialised stack local (stale stack contents), by the store's
/// traced (function, C line): 0x4081c0 (the high half of its second output word) and 0x408260 (its fourth output word).
/// Since 2026-11-18 the sites come from c2rs (stale_stores: locals stored while (partly) uninitialised), not a hand list.
pub fn stale_bytes(last: (u32, u32), len: u32) -> std::ops::Range<u32> {
    if len != 4 { return 0..0; }
    crate::hooks().stale.iter().find(|r| (r.0, r.1) == last).map(|r| r.2..r.3).unwrap_or(0..0)
}
thread_local! {
    /// Bytes whose last write was a stale-stack store (the original writes its stack garbage there; masked by origin
    /// in the gate as in callcheck, decision 2026-11-17 (a); kept across steps until overwritten).
    pub static STALE_ORIGIN: std::cell::RefCell<std::collections::HashSet<u32>> = std::cell::RefCell::new(Default::default());
}
thread_local! {
    /// Reader check: when Some, the set of bytes currently holding stale-stack data; reads of them go to TAINTREADS.
    pub static TAINT: std::cell::RefCell<Option<std::collections::HashSet<u32>>> = std::cell::RefCell::new(None);
    /// (address, read length, last traced (function, line)) of every read that touched a stale byte.
    pub static TAINTREADS: std::cell::RefCell<Vec<(u32, u32, (u32, u32))>> = std::cell::RefCell::new(Vec::new());
    /// Per TAINTREADS entry: which bytes of the read were tainted at the time of the read (bit j = byte a + j).
    pub static TAINTMASK: std::cell::RefCell<Vec<u32>> = std::cell::RefCell::new(Vec::new());
}
thread_local! {
    /// Harness aid: when Some, reads and writes that no region holds are counted (a dropped write is a harness gap:
    /// e.g. a list cursor kept in an unmapped context block never advances and the walk does not end)
    /// — per 64 KiB page (address >> 16).
    pub static MISSES: std::cell::RefCell<Option<std::collections::BTreeMap<u32, usize>>> = std::cell::RefCell::new(None);
}
thread_local! {
    /// Stale tracking (harness aid): when Some, frame bytes not yet written since frame entry (the original's
    /// uninitialised stack). A read of such bytes directly followed by a store of the same width marks the stored
    /// bytes STALE_COPIED (the original copies its stack garbage there, e.g. 0x408640's matrix pad); every write
    /// clears the bytes it covers from both sets first.
    pub static UNINIT: std::cell::RefCell<Option<std::collections::HashSet<u32>>> = std::cell::RefCell::new(None);
    pub static STALE_COPIED: std::cell::RefCell<std::collections::HashSet<u32>> = std::cell::RefCell::new(Default::default());
    static LAST_UNINIT_READ: std::cell::Cell<Option<(u32, u32, bool)>> = std::cell::Cell::new(None);   // (len, byte mask, reported as a taint read)
}
/// the hook: one inlined flag load, the body out of line (0.4.0 perf step 2, inlining only)
#[inline(always)]
fn read_hit(a: u32, n: u32) {
    if MEM_HOOKS.load(std::sync::atomic::Ordering::Relaxed) { read_hit_on(a, n); }
}
#[inline(never)] #[cold]
fn read_hit_on(a: u32, n: u32) {
    UNINIT.with(|u| if let Some(set) = u.borrow().as_ref() {
        // uninitialised frame bytes, or bytes already holding a stale copy (propagates through further copies)
        let mask = STALE_COPIED.with(|sc| { let sc = sc.borrow();
            (0..n).filter(|j| set.contains(&(a + j)) || sc.contains(&(a + j))).fold(0u32, |m, j| m | 1 << j) });
        LAST_UNINIT_READ.with(|l| l.set(if mask != 0 { Some((n, mask, false)) } else { None }));
    });
    TAINT.with(|t| if let Some(set) = t.borrow().as_ref() {
        if (0..n).any(|j| set.contains(&(a + j))) {
            TAINTREADS.with(|r| r.borrow_mut().push((a, n, crate::calls::where_now())));
            TAINTMASK.with(|m| m.borrow_mut().push((0..n).filter(|j| set.contains(&(a + j))).fold(0u32, |x, j| x | 1 << j)));
            if let Some(d) = crate::env_var!(crate::RUNTIME_DIAG, "TAINTDBG").ok().and_then(|x| u32::from_str_radix(x.trim_start_matches("0x"), 16).ok()) {
                if a <= d && d < a.wrapping_add(n) { eprintln!("TAINTDBG tainted read {d:x} in {:x?}", crate::calls::where_now()); }
            }
            // only a read of stale (copied / uninitialised) bytes may be withdrawn as a copy; other tainted reads count
            LAST_UNINIT_READ.with(|l| if let Some((len, mask, _)) = l.get() { l.set(Some((len, mask, true))); });
        }
    });
}

fn miss<T: Default>(a: u32) -> T {
    MISSES.with(|m| if let Some(m) = m.borrow_mut().as_mut() { *m.entry(if crate::env_var!(crate::RUNTIME_DIAG, "MISSFULL").is_ok() { a } else { a >> 16 }).or_insert(0) += 1; });
    T::default()
}

// ---- hand-written harness aid: memory dumps for entry-state diffs (freerun DUMPAT / callcheck DUMPCALL) ----
impl Mem {
    /// Writes every region as (base u32, len u32, bytes) to `path`.
    pub fn dump(&self, path: &str) {
        let mut v = Vec::new();
        for (b, d) in &self.regions { v.extend_from_slice(&b.to_le_bytes()); v.extend_from_slice(&(d.len() as u32).to_le_bytes()); d.write_to(&mut v); }
        std::fs::write(path, v).expect("dump");
    }
}
thread_local! {
    /// (function address, entries still to skip, path): kinds::dispatch dumps memory at that handler's entry.
    pub static DUMPAT: std::cell::RefCell<Option<(u32, u32, String)>> = const { std::cell::RefCell::new(None) };
}
thread_local! {
    /// (function address, callback): every generated function with that address calls the callback with the live
    /// memory at its entry (the gate compares at each main_loop entry, nested ones included; hand-written).
    pub static ENTRY_CB: std::cell::RefCell<Option<(u32, Box<dyn FnMut(&mut Mem)>)>> = std::cell::RefCell::new(None);
}
/// Entry hook of every generated function (emitted by c2rs): DUMPAT and ENTRY_CB; a no-op unless armed.
thread_local! {
    /// Leftover-read sites (harness aid): (function, argument index, offset lo, hi):
    /// at every entry of that function the bytes argument + lo .. + hi become allowed leftover reads for that function.
    pub static LEFTOVER_SITES: std::cell::RefCell<Vec<(u32, usize, u32, u32)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The allowed (address, reader function) pairs collected in the current step (the gate clears it per step).
    pub static LEFTOVER_ALLOWED: std::cell::RefCell<std::collections::HashSet<(u32, u32)>> = std::cell::RefCell::new(Default::default());
}

thread_local! { static STACKLOW: Option<std::cell::RefCell<std::collections::HashMap<u32, u32>>> = crate::env_var!(crate::RUNTIME_DIAG, "STACKLOW").ok().map(|_| Default::default()); }
pub fn stack_report() {
    STACKLOW.with(|s| if let Some(m) = s { let mut v: Vec<(u32, u32)> = m.borrow().iter().map(|(f, sp)| (*f, *sp)).collect(); v.sort_by_key(|x| x.1);
        for (f, sp) in v { eprintln!("[stacklow] {f:#08x} {sp:#010x}"); } });
}
/// The game's exit hook (a2m 2026-12-07): generated functions translated with `c2rs --exit-hook 1` call `exit_at`
/// exactly once per call on every exit path, with the return value as a word (0 for void; floats as f32 bits). The
/// hook may change memory (derived state) but never what the caller receives (the value is already computed). Kept out
/// of `Hooks` so that existing `Hooks { .. }` literals stay valid. Without a registered hook `exit_at` does nothing.
pub static EXIT_HOOK: std::sync::OnceLock<fn(&mut Mem, u32, u32)> = std::sync::OnceLock::new();
/// Registers the exit hook (once per process); false when one is registered already.
pub fn set_exit_hook(h: fn(&mut Mem, u32, u32)) -> bool { EXIT_HOOK.set(h).is_ok() }
#[inline]
pub fn exit_at(mem: &mut Mem, f: u32, ret: u32) { if let Some(h) = EXIT_HOOK.get() { h(mem, f, ret); } }

thread_local! {
    /// Entries of the DUMPAT function seen while it is armed (the entry number written to the manifest).
    static DUMPAT_SEEN: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}
/// fndiff snapshot mode (a2m 2026-12-17): `<dump>.manifest` next to a DUMPAT dump, so the comparison takes the call
/// from the dump itself instead of hand-copied arguments. Lines: `snapshot 1`, `fn <hex>`, `entry <n>` (1-based among
/// that function's entries), `args <hex words>` (as the generated function received them: `this` first where it has one).
fn write_manifest(dump: &str, f: u32, entry: u32, args: &[u32]) -> String {
    let a: Vec<String> = args.iter().map(|x| format!("{x:x}")).collect();
    let id = format!("{:x}-{:x}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    let frame = FRAME.with(|x| x.get());
    // sp: the scratch stack pointer at the entry (the dumped function's own frame lies below it)
    let _ = std::fs::write(format!("{dump}.manifest"), format!("snapshot 1\nfn {f:08x}\nentry {entry}\nargs {}\nid {id}\nframe {frame}\nsp {:08x}\n", a.join(" "), crate::calls::scratch_sp()));
    id
}
thread_local! {
    /// fndiff snapshot mode, host-call record (a2m 2026-12-17, opt-in): set by the game's launcher together with DUMPAT;
    /// then every host call made during the dumped call is written to `<dump>.hostcalls` (see `hostcall`).
    pub static DUMPAT_HOSTCALLS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The game's frame counter where its host keeps one (part of a snapshot's identity; 0 = not kept).
    pub static FRAME: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// (path, call depth of the dumped function, calls written so far) while a record is open.
    static HOSTREC: std::cell::RefCell<Option<(String, usize, u32)>> = const { std::cell::RefCell::new(None) };
}
fn hostrec_append(path: &str, line: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open(path) { let _ = f.write_all(line.as_bytes()); }
}
thread_local! {
    /// The call depth of the dumped function while a host-call record is open (0 = none): read by `Enter`'s drop.
    pub static HOSTREC_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
/// A host-call record is open (one Cell read: a host checks it before collecting a call's arguments).
#[inline] pub fn hostrec_open() -> bool { HOSTREC_DEPTH.with(|d| d.get() != 0) }
/// Called by `Enter`'s drop with the call depth after the pop: the dumped call has returned, the record is closed.
pub fn hostrec_returned() {
    HOSTREC_DEPTH.with(|d| d.set(0));
    HOSTREC.with(|h| { let mut h = h.borrow_mut(); if let Some((p, _, n)) = h.take() { hostrec_append(&p, &format!("end returned {n}\n")); } });
}
/// One host call of the game (called by the game's host for every call it serves, generated or hand-written):
/// kind (`import`, `com`, `indirect`), method name, argument words, result (a float result as the bits of an f64 with
/// `float` set). Recorded only while a record is open and the call is inside the dumped call. Line format:
/// `call <n> <kind> <name> <args hex, comma-separated or -> <result hex> <i|f>`.
pub fn hostcall(kind: &str, name: &str, args: &[u32], ret: u64, float: bool) {
    HOSTREC.with(|h| if let Some((p, _, n)) = h.borrow_mut().as_mut() {
        let a: Vec<String> = args.iter().map(|x| format!("{x:x}")).collect();
        hostrec_append(p, &format!("call\t{n}\t{kind}\t{name}\t{}\t{ret:x}\t{}\n", if a.is_empty() { "-".to_string() } else { a.join(",") }, if float { 'f' } else { 'i' }));
        *n += 1;
    });
}
pub fn dump_at(mem: &mut Mem, f: u32, args: &[u32]) {
    STACKLOW.with(|s| if let Some(m) = s { let sp = { let fr = crate::calls::Frame::new(0); fr.0 }; let mut m = m.borrow_mut(); let e = m.entry(f).or_insert(u32::MAX); if sp < *e { *e = sp; } });
    // the game's own entry hooks (reNowhere: PS1 ordered drawing, HUD tilt, part identity, debug logs), registered with set_hooks
    if let Some(h) = crate::hooks().dump_at { h(mem, f, args); }
    poke_tainted(mem, f);
    // ARGLOG=<fn hex> (hand-written debug aid): print each entry's arguments and the innermost caller
    thread_local! { static ARGLOG: Option<u32> = crate::env_var!(crate::RUNTIME_DIAG, "ARGLOG").ok().and_then(|x| u32::from_str_radix(x.trim_start_matches("0x"), 16).ok()); }
    ARGLOG.with(|a| if *a == Some(f) { let caller = crate::calls::CALLS.with(|c| { let c = c.borrow(); c.len().checked_sub(2).map(|i| c[i]).unwrap_or(0) }); println!("ARGLOG {f:x} from {caller:x} {:x?}", args); if let Ok(g) = crate::env_var!(crate::RUNTIME_DIAG, "ARGG") { println!("ARGG {}", g.split(',').filter_map(|x| u32::from_str_radix(x.trim_start_matches("0x"), 16).ok()).map(|x| format!("{x:x}={:#x}", mem.u32(x))).collect::<Vec<_>>().join(" ")); } if let (Ok(n), Some(&p)) = (crate::env_var!(crate::RUNTIME_DIAG, "ARGMEM"), args.first()) { let n: u32 = n.parse().unwrap_or(32); let v: Vec<u8> = (0..n).map(|k| mem.u8(p.wrapping_add(k))).collect(); let nz = v.iter().filter(|&&x| x != 0).count(); if let Ok(fp) = crate::env_var!(crate::RUNTIME_DIAG, "ARGMEMFILE") { let _ = std::fs::write(format!("{fp}_{:x}x{:x}", args.get(3).copied().unwrap_or(0), args.get(4).copied().unwrap_or(0)), &v); } println!("ARGMEM {p:#x} nonzero {nz}/{n} head {:02x?}", &v[..crate::env_var!(crate::RUNTIME_DIAG, "ARGHEAD").ok().and_then(|x| x.parse().ok()).unwrap_or(48usize).min(v.len())]); } });
    // NEWFN=1 (hand-written debug aid): print every generated function on its first entry, with its caller
    thread_local! { static NEWFN: Option<std::cell::RefCell<std::collections::HashSet<u32>>> = crate::env_var!(crate::RUNTIME_DIAG, "NEWFN").ok().map(|_| Default::default()); }
    NEWFN.with(|n| if let Some(n) = n { if n.borrow_mut().insert(f) { let caller = crate::calls::CALLS.with(|c| { let c = c.borrow(); c.len().checked_sub(2).map(|i| c[i]).unwrap_or(0) }); eprintln!("NEWFN {f:x} from {caller:x}"); } });
    LEFTOVER_SITES.with(|s| for &(sf, ai, lo, hi) in s.borrow().iter() {
        if sf == f { if let Some(&b) = args.get(ai) { LEFTOVER_ALLOWED.with(|a| { let mut a = a.borrow_mut(); for o in lo..hi { a.insert((b.wrapping_add(o), f)); } }); } }
    });
    let cb = ENTRY_CB.with(|c| { let mut c = c.borrow_mut(); match c.as_ref() { Some((a, _)) if *a == f => c.take(), _ => None } });
    if let Some((a, mut cb)) = cb { cb(mem); ENTRY_CB.with(|c| { let mut c = c.borrow_mut(); if c.is_none() { *c = Some((a, cb)); } }); }
    DUMPAT.with(|d| {
        let mut d = d.borrow_mut();
        let hit = match d.as_mut() { Some((fa, skip, _)) if *fa == f => { DUMPAT_SEEN.with(|n| n.set(n.get() + 1)); if *skip == 0 { true } else { *skip -= 1; false } } _ => false };
        if hit {
            let (_, _, p) = d.take().unwrap(); mem.dump(&p); let entry = DUMPAT_SEEN.with(|n| n.get()); let id = write_manifest(&p, f, entry, args);
            if DUMPAT_HOSTCALLS.with(|x| x.get()) {
                let hp = format!("{p}.hostcalls"); let depth = crate::calls::CALLS.with(|c| c.borrow().len());
                let _ = std::fs::write(&hp, format!("hostcalls 1\nid {id}\nfn {f:08x}\nentry {entry}\nframe {}\n", FRAME.with(|x| x.get())));
                HOSTREC.with(|h| *h.borrow_mut() = Some((hp, depth, 0))); HOSTREC_DEPTH.with(|d| d.set(depth));
            }
            eprintln!("DUMPAT {f:x} -> {p}");
        }
    });
}
impl Mem {
    /// Reads a dump written by `dump` (hand-written harness aid).
    pub fn load_dump(path: &str) -> Mem {
        let d = std::fs::read(path).expect("dump"); let mut m = Mem::default(); let mut i = 0;
        while i + 8 <= d.len() { let b = u32::from_le_bytes(d[i..i + 4].try_into().unwrap()); let n = u32::from_le_bytes(d[i + 4..i + 8].try_into().unwrap()) as usize;
            m.push_region(b, d[i + 8..i + 8 + n].to_vec().into()); i += 8 + n; }
        m
    }
}

thread_local! {
    /// (function addresses, ctx range start, ctx range end, value): set by the harness (POKETAINT); None = off.
    pub static POKE_TAINTED: std::cell::RefCell<Option<(Vec<u32>, u32, u32, u16)>> = const { std::cell::RefCell::new(None) };
}
/// At the entry of one of the listed functions, overwrite every byte in [start, end) that is still in the TAINT set
/// with the corresponding byte of `value` (little-endian u16, byte (addr - start) % 2), and count the bytes written.
pub fn poke_tainted(mem: &mut Mem, f: u32) -> usize {
    let Some((addrs, start, end, value)) = POKE_TAINTED.with(|cell| cell.borrow().clone()) else { return 0 };
    if !addrs.contains(&f) { return 0; }
    let value_bytes = value.to_le_bytes();
    // POKESTALE (hand-written variant, 2026-11-18): poke only bytes whose last write was a stale-stack store
    let only_stale = crate::env_var!(crate::RUNTIME_DIAG, "POKESTALE").is_ok();
    // POKERANGE=<hex lo>-<hex hi> (ctx offsets; hand-written): restrict the poke to that range of the block
    let (start, end) = match crate::env_var!(crate::RUNTIME_DIAG, "POKERANGE").ok().and_then(|r| { let (a, b) = r.split_once('-')?; Some((u32::from_str_radix(a, 16).ok()?, u32::from_str_radix(b, 16).ok()?)) }) {
        Some((a, b)) => (start + a, start + b),
        None => { if crate::env_var!(crate::RUNTIME_DIAG, "POKERANGE").is_ok() { panic!("POKERANGE is not <hex lo>-<hex hi>"); } (start, end) } };
    let bytes_to_write: Vec<(u32, u8)> = if only_stale {
        STALE_ORIGIN.with(|o| { let o = o.borrow(); (start..end).filter(|a| o.contains(a)).map(|a| (a, value_bytes[((a - start) % 2) as usize])).collect() })
    } else { TAINT.with(|t| match t.borrow().as_ref() {
        Some(set) => (start..end).filter(|a| set.contains(a)).map(|a| (a, value_bytes[((a - start) % 2) as usize])).collect(),
        None => Vec::new(),
    }) };
    for &(addr, byte_val) in &bytes_to_write {
        mem.set_u8(addr, byte_val);
        if only_stale { STALE_ORIGIN.with(|o| { o.borrow_mut().insert(addr); }); }
        TAINT.with(|t| { if let Some(set) = t.borrow_mut().as_mut() { set.insert(addr); } });
    }
    bytes_to_write.len()
}

#[cfg(test)]
mod segment_tests {
    use super::*;
    use crate::pages::Pages;

    fn lcg(s: &mut u64) -> u64 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *s >> 33
    }

    #[test]
    fn random_overlapping_sets() {
        for seed in 0..200 {
            let mut s = seed as u64;
            let mut m = Mem::default();
            let region_count = 1 + (lcg(&mut s) % 10) as usize;
            for _ in 0..region_count {
                let base = 0x1000 + (lcg(&mut s) % 0x8000) as u32;
                let len = 1 + (lcg(&mut s) % 0x3000) as usize;
                m.add(base, vec![0u8; len]);
            }
            for _ in 0..2000 {
                let a = if lcg(&mut s) % 2 == 0 {
                    0x0f00 + (lcg(&mut s) % 0xb100) as u32
                } else {
                    let region_idx = lcg(&mut s) % region_count as u64;
                    let region = &m.regions()[region_idx as usize];
                    let base = region.0;
                    let len = region.1.len();
                    // a region edge (its base or its end), -8..=8 around it
                    let edge = if lcg(&mut s) % 2 == 0 { base } else { base + len as u32 };
                    edge + (lcg(&mut s) % 17) as u32 - 8
                };
                let len = [1, 2, 4, 8][(lcg(&mut s) % 4) as usize];
                let result1 = m.find(a, len);
                let result2 = m.find_scan(a, len);
                assert_eq!(result1, result2, "seed {}, addr {:#x}, len {}", seed, a, len);
                // Query twice to test caching
                let result3 = m.find(a, len);
                assert_eq!(result1, result3);
            }
        }
    }

    /// the random sets again, spread over many 64 KiB blocks and up to the top of the address space (block table)
    #[test]
    fn random_sets_across_blocks() {
        for seed in 0..100u64 {
            let mut s = seed;
            let mut m = Mem::default();
            let n = 1 + (lcg(&mut s) % 10) as usize;
            for _ in 0..n {
                let base = if lcg(&mut s) % 4 == 0 { 0xfffc_0000 + (lcg(&mut s) % 0x3_0000) as u32 } else { 0x4a_0000 + (lcg(&mut s) % 0x4_0000) as u32 };
                let len = 1 + (lcg(&mut s) % 0x3_0000) as usize;
                let len = len.min((0x1_0000_0000u64 - base as u64) as usize);
                m.add(base, vec![0u8; len]);
            }
            for _ in 0..3000 {
                let r = &m.regions()[(lcg(&mut s) % n as u64) as usize];
                let edge = if lcg(&mut s) % 3 == 0 { r.0 as u64 + r.1.len() as u64 } else if lcg(&mut s) % 2 == 0 { r.0 as u64 } else { (r.0 as u64 & !0xffff) + 0x1_0000 };
                let a = (edge + (lcg(&mut s) % 17)).wrapping_sub(8) as u32;
                let len = [1, 2, 4, 8][(lcg(&mut s) % 4) as usize];
                assert_eq!(m.find(a, len), m.find_scan(a, len), "seed {seed}, addr {a:#x}, len {len}");
            }
        }
    }

    #[test]
    fn straddle_at_the_exe_data_end() {
        let mut m = Mem::default();
        m.add(0x45e000, vec![0x11; 0x53a00]);
        m.push_region(0x4b0000, Pages::zeroed(0x10000));
        
        for a in 0x4b19e0..0x4b1a20 {
            for &len in &[1, 2, 4, 8] {
                let result1 = m.find(a, len);
                let result2 = m.find_scan(a, len);
                assert_eq!(result1, result2, "addr {:#x}, len {}", a, len);
            }
        }

        assert_eq!(m.find(0x4b19fc, 4), Some((0, 0x539fc)));
        assert_eq!(m.find(0x4b19fe, 4), Some((1, 0x19fe)));
        assert_eq!(m.find(0x4b1a00, 4), Some((1, 0x1a00)));
        assert_eq!(m.find(0x4b0000, 4), Some((0, 0x52000)));

        // Interleave test
        for _ in 0..100 {
            assert_eq!(m.find(0x4b1a00, 4), Some((1, 0x1a00)));
            assert_eq!(m.find(0x4b19fe, 4), Some((1, 0x19fe)));
            assert_eq!(m.find(0x4b19fc, 4), Some((0, 0x539fc)));
        }

        m.set_u32(0x4b19fe, 0xaabbccdd);
        assert_eq!(m.u32(0x4b19fe), 0xaabbccdd);
        assert_eq!(m.u8(0x4b19fe), 0x11);
    }

    #[test]
    fn changes_while_cached() {
        // Test case a)
        let mut m = Mem::default();
        m.add(0x2000, vec![1; 0x1000]);
        m.add(0x2800, vec![2; 0x1000]);
        let _ = m.find(0x2900, 4); // Cache hit
        let _ = m.find(0x2900, 4); // Second query to ensure caching
        m.set_region_pages(0, Pages::from(vec![3u8; 0x100]));
        for a in (0x1f00..0x3900).step_by(3) {
            for &len in &[1, 4] {
                let result1 = m.find(a, len);
                let result2 = m.find_scan(a, len);
                assert_eq!(result1, result2);
            }
        }
        assert_eq!(m.find(0x2900, 4), Some((1, 0x100)));

        // Test case b)
        let mut m = Mem::default();
        m.add(0x10000, vec![0; 0x100]);
        let _ = m.find(0x10010, 4); // Cache hit
        m.push_region(0x10080, Pages::zeroed(0x100));
        for a in 0xfff0..0x10200 {
            for &len in &[1, 4] {
                let result1 = m.find(a, len);
                let result2 = m.find_scan(a, len);
                assert_eq!(result1, result2);
            }
        }

        // Test case c)
        let mut m = Mem::default();
        m.add(0x1000, vec![0; 0x100]);
        let mut c = m.clone();
        c.push_region(0x20000, Pages::zeroed(0x100));
        assert_eq!(c.find(0x20010, 4), c.find_scan(0x20010, 4));
        assert_eq!(c.find(0x20010, 4), Some((1, 0x10)));   // review: the pushed region is index 1 (draft had 0)
        assert_eq!(m.find(0x20010, 4), None);
        for a in 0x1000..0x20000 {
            let result1 = m.find(a, 1);
            let result2 = m.find_scan(a, 1);
            assert_eq!(result1, result2);
            let result3 = c.find(a, 1);
            let result4 = c.find_scan(a, 1);
            assert_eq!(result3, result4);
        }
    }
}
#[cfg(test)]
mod fill_tests {
    use super::*;
    /// Mem::fill gives exactly the bytes of the per-byte set_u8 loop it replaces, across page edges, inside and at the
    /// ends of a region; a clone taken before stays as it was (copy-on-write unchanged); a range no region holds whole
    /// takes the per-byte path (the same drops as before)
    #[test]
    fn fill_is_the_per_byte_loop() {
        crate::tests::hooks_for_tests();
        let base = 0x1000_0000u32;
        let init: Vec<u8> = (0..3 * 4096 + 77).map(|i| (i * 7 + 3) as u8).collect();
        // both paths: write hooks off (the fast page fill, as the launcher runs) and on (the per-byte loop)
        let hooks_were = MEM_HOOKS.load(std::sync::atomic::Ordering::Relaxed);
        for hooks in [false, true] {
        MEM_HOOKS.store(hooks, std::sync::atomic::Ordering::Relaxed);
        for &(off, len, v) in &[(0u32, 1u32, 0u8), (5, 100, 0xaa), (4090, 20, 1), (4096, 4096, 0), (100, 3 * 4096 - 100 + 77, 0x55), (3 * 4096 + 76, 1, 9)] {
            let mut a = Mem::default(); a.add(base, init.clone());
            let mut b = Mem::default(); b.add(base, init.clone());
            let before = a.clone();
            a.fill(base + off, len, v);
            for i in 0..len { b.set_u8(base + off + i, v); }
            let ra = a.read_bytes(base, init.len()).unwrap(); let rb = b.read_bytes(base, init.len()).unwrap();
            assert_eq!(ra, rb, "fill {off:#x}+{len:#x}");
            assert_eq!(before.read_bytes(base, init.len()).unwrap(), init, "the clone taken before changed");
        }
        }
        MEM_HOOKS.store(hooks_were, std::sync::atomic::Ordering::Relaxed);
        // a range past the region's end: the per-byte path, the bytes inside are written, the rest are dropped as before
        let mut a = Mem::default(); a.add(base, vec![1; 16]);
        let mut b = Mem::default(); b.add(base, vec![1; 16]);
        a.fill(base + 10, 10, 7); for i in 0..10 { b.set_u8(base + 10 + i, 7); }
        assert_eq!(a.read_bytes(base, 16), b.read_bytes(base, 16));
        assert_eq!(a.read_bytes(base, 16).unwrap()[10..], [7; 6]);
    }
}

#[cfg(test)]
mod read_bytes_tests {
    use super::*;
    /// read_bytes gives exactly the bytes of the old per-byte path (Pages::get over the region), across page edges, on a
    /// region whose pages are partly shared with a clone after copy-on-write writes; None for a range no single region holds
    #[test]
    fn read_bytes_is_the_per_byte_read() {
        crate::tests::hooks_for_tests();
        let base = 0x2000_0000u32;
        let init: Vec<u8> = (0..3 * 4096 + 77).map(|i| (i * 13 + 5) as u8).collect();
        let mut m = Mem::default(); m.add(base, init.clone());
        let c = m.clone();
        let hooks_were = MEM_HOOKS.load(std::sync::atomic::Ordering::Relaxed);
        MEM_HOOKS.store(false, std::sync::atomic::Ordering::Relaxed);
        m.set_u32(base + 4094, 0xdead_beef); m.set_u8(base + 2 * 4096 + 1, 0x42);
        MEM_HOOKS.store(hooks_were, std::sync::atomic::Ordering::Relaxed);
        let old = |m: &Mem, a: u32, len: usize| -> Option<Vec<u8>> { let (i, o) = m.find(a, len)?; let p = &m.regions[i].1; Some((o..o + len).map(|k| p.get(k)).collect()) };
        for mm in [&m, &c] {
            for &(off, len) in &[(0u32, 1usize), (5, 100), (4090, 20), (4096, 4096), (100, 3 * 4096 - 100 + 77), (3 * 4096 + 76, 1), (0, 3 * 4096 + 77), (10, 0)] {
                assert_eq!(mm.read_bytes(base + off, len), old(mm, base + off, len), "read {off:#x}+{len:#x}");
            }
            assert_eq!(mm.read_bytes(base + 3 * 4096 + 70, 20), None);
        }
        assert_eq!(c.read_bytes(base, init.len()).unwrap(), init);
    }
}

#[cfg(test)]
mod memfast_tests {
    use super::*;
    fn lcg(s: &mut u64) -> u64 { *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); *s >> 33 }
    /// a memory with overlapping regions, unaligned bases, segment edges inside 64 KiB blocks and region ends off the page grid
    fn world() -> Mem {
        let mut m = Mem::default();
        let fill = |n: usize, k: u8| -> Vec<u8> { (0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(k)).collect() };
        m.add(0x0040_0000, fill(0x2_3000, 1));          // page-aligned
        m.add(0x0042_1800, fill(0x4000, 2));            // overlaps the first's end; unaligned base
        m.add(0x0050_0000, fill(0x1_0000 + 0x123, 3));  // ends off the grid
        m.add(0x0050_8000, fill(0x2000, 4));            // wholly shadowed by the third (never answers)
        m.add(0x2000_0000, fill(0x3_0000, 5));
        m
    }
    fn bytes_of(m: &Mem) -> Vec<Vec<u8>> { m.regions().iter().map(|(_, p)| (0..p.len()).map(|i| p.get(i)).collect()).collect() }
    #[test]
    fn the_page_table_gives_the_segment_lookups_answers() {
        crate::tests::hooks_for_tests();
        let hooks_were = MEM_HOOKS.load(std::sync::atomic::Ordering::Relaxed);
        MEM_HOOKS.store(false, std::sync::atomic::Ordering::Relaxed);
        let mut fast = world();
        let mut slow = world();
        assert!(fast.pte.len() > 0, "no page table was built");
        slow.pt = std::sync::Arc::from(Vec::new()); slow.pte = std::sync::Arc::from(Vec::new());
        let addrs = |s: &mut u64| -> u32 {
            let bases = [0x0040_0000u32, 0x0042_0ffe, 0x0042_17fc, 0x0042_5800, 0x0050_0ffd, 0x0051_0120, 0x0050_7ffe, 0x2000_0000, 0x2002_fffd, 0x0300_0000];
            bases[(lcg(s) % bases.len() as u64) as usize].wrapping_add((lcg(s) % 0x2_4000) as u32 * if lcg(s) % 3 == 0 { 1 } else { 0 } + (lcg(s) % 8) as u32)
        };
        let mut seed = 7u64;
        let mut clones = Vec::new();
        let cow0 = crate::pages::COW_COPIES.load(std::sync::atomic::Ordering::Relaxed);
        let mut fast_hits = 0;
        for step in 0..60_000 {
            let a = addrs(&mut seed);
            if fast.fast(a, 4).is_some() { fast_hits += 1; }
            match lcg(&mut seed) % 10 {
                0 => assert_eq!(fast.u8(a), slow.u8(a), "u8 {a:#x} step {step}"),
                1 => assert_eq!(fast.u16(a), slow.u16(a), "u16 {a:#x}"),
                2 => assert_eq!(fast.i16(a), slow.i16(a), "i16 {a:#x}"),
                3 => assert_eq!(fast.u32(a), slow.u32(a), "u32 {a:#x}"),
                4 => assert_eq!(fast.i32(a), slow.i32(a), "i32 {a:#x}"),
                5 => { let v = lcg(&mut seed) as u8; fast.set_u8(a, v); slow.set_u8(a, v); }
                6 => { let v = lcg(&mut seed) as u16; fast.set_u16(a, v); slow.set_u16(a, v); }
                7 => { let v = lcg(&mut seed) as i16; fast.set_i16(a, v); slow.set_i16(a, v); }
                8 => { let v = lcg(&mut seed) as u32; fast.set_u32(a, v); slow.set_u32(a, v); }
                _ => { if step % 997 == 0 { clones.push((fast.clone(), slow.clone())); } let v = lcg(&mut seed) as i32; fast.set_i32(a, v); slow.set_i32(a, v); }
            }
        }
        assert!(fast_hits > 10_000, "the page table answered only {fast_hits} times");
        assert_eq!(bytes_of(&fast), bytes_of(&slow), "region bytes differ");
        for (f, s) in &clones { assert_eq!(bytes_of(f), bytes_of(s), "a clone's bytes differ"); }
        let _ = cow0;   // (the counter is process-wide and tests run in parallel: the clones' bytes above prove copy-on-write)
        MEM_HOOKS.store(hooks_were, std::sync::atomic::Ordering::Relaxed);
    }

    #[test]
    fn a_kept_copy_follows() {
        let mut a = Mem::default(); a.add(0x40_0000, vec![1; 0x5000]); a.add(0x100_0000, vec![2; 0x23456]);
        let mut b = a.clone(); b.push_region(0x7100_0000, crate::pages::Pages::zeroed(0x2000));
        b.set_u32(0x7100_0010, 77); b.set_u32(0x40_1000, 5); a.set_u32(0x100_2000, 9);
        assert!(b.refresh_from(&a)); assert_eq!((b.u32(0x40_1000), b.u32(0x100_2000), b.u32(0x7100_0010)), (0x0101_0101, 9, 77));
        let _dump = a.clone(); a.set_u32(0x40_0004, 3); assert!(b.refresh_from(&a)); assert_eq!(b.u32(0x40_0004), 3);   // cloned in between: a full copy
        b.set_u8(0x40_0004, 8); assert_eq!(a.u32(0x40_0004), 3);
        a.add(0x200_0000, vec![0; 16]); assert!(!b.refresh_from(&a));   // another layout
    }
}
