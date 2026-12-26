//! The call stack, frames, trace and C-semantics helpers of generated code: the c2rs prelude, moved here so the
//! generated code of every game shares one copy. Game-specific entry/exit marks go through crate::Hooks.
use crate::mem::Mem;
// Helpers of the generated code (c2rs): C division and remainder on 32-bit x86 (truncating; a division by zero
// would trap in the original and gives 0 here).
#[inline] pub fn c_div_i32(a: i32, b: i32) -> i32 { if b == 0 { 0 } else { a.wrapping_div(b) } }
#[inline] pub fn c_rem_i32(a: i32, b: i32) -> i32 { if b == 0 { 0 } else { a.wrapping_rem(b) } }
#[inline] pub fn c_div_u32(a: u32, b: u32) -> u32 { if b == 0 { 0 } else { a / b } }
#[inline] pub fn c_rem_u32(a: u32, b: u32) -> u32 { if b == 0 { 0 } else { a % b } }
/// The scratch stack of the generated code's locals (the original's stack frames): it grows down from
/// SCRATCH + 0x10000; the harness maps SCRATCH .. SCRATCH + 0x10000.
thread_local!(static SP: std::cell::Cell<u32> = std::cell::Cell::new(crate::hooks().scratch.wrapping_add(0x10000)));
/// The scratch stack pointer now (fndiff snapshot mode: written to a dump's manifest) and its setter (a harness
/// that runs a function from a dump starts its frames there, below the dumped run's live frames).
pub fn scratch_sp() -> u32 { SP.with(|s| s.get()) }
pub fn set_scratch_sp(v: u32) { SP.with(|s| s.set(v)); }
pub struct Frame(pub u32, u32);
impl Frame { pub fn new(size: u32) -> Frame { let b = SP.with(|s| { let v = s.get().wrapping_sub(size); s.set(v); v }); Frame(b, size) } }
impl Drop for Frame { fn drop(&mut self) { SP.with(|s| s.set(s.get().wrapping_add(self.1))); } }
/// Call stack of generated functions (diagnostics: names the innermost running function for MEMWATCH, WRITELOG and
/// the reader check; hand-written prelude).
thread_local! { pub static CALLS: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) }; }
pub struct Enter;
/// Harness aid: when Some, the number of entries of each generated function.
thread_local! { pub static ENTRIES: std::cell::RefCell<Option<std::collections::HashMap<u32, u32>>> = const { std::cell::RefCell::new(None) }; }
/// the innermost running generated function of the game thread, for a watchdog thread (BBLIT probe.c WATCH; 0 = none)
pub static NOW_FN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// BBLIT probe.c frametick marks: the logic tick 0x4065e0's entry / exit (ns on a process clock), 0 = not yet
pub static FT0: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static FT1: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// the pacer 0x406ee0's last exit (BBLIT bb_pacer_exit_ts) and the host's check run at its entry (probe.c on_pacer)
pub static PACER_EXIT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static PACER_HOOK: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();
/// set at the pacer's entry, taken by its first clock read (the host's pre-hook point: BBLIT pacer.c on_pacer)
pub static PACER_FRESH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// nanoseconds since the first call (the marks' clock)
pub fn mark_ns() -> u64 { static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new(); T0.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64 }
impl Enter { #[inline] pub fn new(f: u32) -> Enter {
    CALLS.with(|c| c.borrow_mut().push(f)); ENTRIES.with(|e| if let Some(m) = e.borrow_mut().as_mut() { *m.entry(f).or_insert(0) += 1; });
    NOW_FN.store(f, std::sync::atomic::Ordering::Relaxed);
    // BBLIT's marks: the logic tick as the main loop 0x405950 calls it (not its nested calls during a load); the pacer's
    // entry runs the STALL check (PACER_HOOK)
    if let Some(h) = crate::hooks().on_enter { h(f); }
    Enter } }
impl Drop for Enter { #[inline] fn drop(&mut self) { CALLS.with(|c| { let mut c = c.borrow_mut(); let f = c.pop();
    if crate::mem::HOSTREC_DEPTH.with(|d| { let d = d.get(); d != 0 && c.len() < d }) { crate::mem::hostrec_returned(); }
    if let (Some(h), Some(f)) = (crate::hooks().on_exit, f) { h(f, c.last().copied().unwrap_or(0)); }
    NOW_FN.store(c.last().copied().unwrap_or(0), std::sync::atomic::Ordering::Relaxed); }); } }
/// (innermost running generated function, its C line if that function is built with --trace 1, else 0).
pub fn where_now() -> (u32, u32) {
    let f = CALLS.with(|c| c.borrow().last().copied().unwrap_or(0));
    let l = TRACE.lock().ok().and_then(|t| t.last().copied()).filter(|e| e.0 == f).map(|e| e.1).unwrap_or(0);
    (f, l)
}
/// Path trace of generated code built with `--trace 1` (debugging only): (function address, C input line).
pub static TRACE: std::sync::Mutex<Vec<(u32, u32)>> = std::sync::Mutex::new(Vec::new());
/// A new frame: zeroed (the port's defined value for locals the C code reads before writing); with stale tracking on,
/// its bytes count as uninitialised until written (crate::mem::UNINIT; see Mem's stale-copy rule).
pub fn frame_enter(mem: &mut Mem, base: u32, size: u32) {
    // FRAMEFILL=<hex byte> (diagnostic, 2026-12-06): fill new frames with that byte instead of 0, so a read of an
    // uninitialised local shows up as a behaviour change (the original reads earlier frames' leftovers there)
    thread_local! { static FILL: u8 = crate::env_var!(crate::RUNTIME_DIAG, "FRAMEFILL").ok().and_then(|x| u8::from_str_radix(x.trim_start_matches("0x"), 16).ok()).unwrap_or(0); }
    let fill = FILL.with(|f| *f);
    mem.fill(base, size, fill);
    crate::mem::UNINIT.with(|u| if let Some(set) = u.borrow_mut().as_mut() { for i in 0..size { set.insert(base + i); } });
}
/// Coverage: every (function, C line) executed so far (functions generated with `--trace 1`).
pub static COVER: std::sync::Mutex<Option<std::collections::HashSet<(u32, u32)>>> = std::sync::Mutex::new(None);
#[inline] pub fn tr(f: u32, l: u32) {
    if let Ok(mut t) = TRACE.lock() { if t.len() > 1 << 22 { let k = t.len() - 1024; t.drain(..k); } t.push((f, l)); }
    if let Ok(mut c) = COVER.lock() { c.get_or_insert_with(Default::default).insert((f, l)); }
}
/// Writes the coverage set to `path` (one "function line" per row, hex function, decimal line).
pub fn cover_dump(path: &str) {
    let c = COVER.lock().unwrap();
    let mut v: Vec<_> = c.as_ref().map(|s| s.iter().copied().collect()).unwrap_or_default(); v.sort();
    let txt: String = v.iter().map(|(f, l)| format!("{f:08x} {l}
")).collect();
    std::fs::write(path, txt).expect("cover dump");
}
/// float -> integer as the exe does it (__ftol: fistp qword with truncation, the low 32 bits); NaN or outside the
/// 64-bit range gives the integer indefinite 0x8000000000000000, whose low 32 bits are 0.
/// x87 compare (fcom, fnstsw, test ah + jcc): op 0 <, 1 >, 2 <=, 3 >=, 4 ==, 5 !=; on an unordered (NaN) operand the
/// result the original's flag test gives (`nan`, from the decompile with the NaN terms kept)
#[inline] pub fn c_fcmp(a: f64, b: f64, op: u8, nan: bool) -> bool { if a.is_nan() || b.is_nan() { nan } else { match op { 0 => a < b, 1 => a > b, 2 => a <= b, 3 => a >= b, 4 => a == b, _ => a != b } } }
#[inline] pub fn c_f2i(x: f64) -> i32 { if x.is_nan() || x >= 9.223372036854775807e18 || x < -9.223372036854775808e18 { 0 } else { (x.trunc() as i64) as i32 } }
/// x87 frndint with the default control word (round to nearest, ties to even).
#[inline] pub fn c_round(x: f64) -> f64 { x.round_ties_even() }
/// fistp dword / word of a rounded value: NaN or outside the target range gives the integer indefinite (0x80000000 / 0x8000).
#[inline] pub fn c_fist32(x: f64) -> i32 { let r = x.round_ties_even(); if r.is_nan() || r >= 2147483648.0 || r < -2147483648.0 { i32::MIN } else { r as i32 } }
#[inline] pub fn c_fist16(x: f64) -> i16 { let r = x.round_ties_even(); if r.is_nan() || r >= 32768.0 || r < -32768.0 { i16::MIN } else { r as i16 } }
#[inline] pub fn c_div_i64(a: i64, b: i64) -> i64 { if b == 0 { 0 } else { a.wrapping_div(b) } }
#[inline] pub fn c_rem_i64(a: i64, b: i64) -> i64 { if b == 0 { 0 } else { a.wrapping_rem(b) } }
// 64-bit unsigned (c2rs emits them for ulonglong operands; not in the reNowhere prelude, added 2026-12-04)
#[inline] pub fn c_div_u64(a: u64, b: u64) -> u64 { if b == 0 { 0 } else { a / b } }
#[inline] pub fn c_rem_u64(a: u64, b: u64) -> u64 { if b == 0 { 0 } else { a % b } }

