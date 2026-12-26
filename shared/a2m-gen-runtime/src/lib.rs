//! a2m-gen-runtime: the game-agnostic runtime of c2rs-generated code (G2, 2026-12-04).
//! Split from reNowhere perf-0.4 b1e7021 (sim/src/mem.rs, pages.rs, lib.rs's switch macro, the c2rs prelude). Every
//! game-specific behaviour of those files now goes through `Hooks`, registered once by the game.
#![allow(unused_doc_comments)]   // doc comments on thread_local! items, as in the reNowhere sources
pub mod calls;
pub mod crt;
pub mod hostreplay;   // fndiff snapshot mode: a test host answers host calls from a record (opt-in)
pub mod mem;
pub mod pages;
#[cfg(feature = "x87-oracle")]
pub mod x87oracle;   // the native x87 oracle's comparer (tools/x87oracle), opt-in

/// A process environment variable, read once per call site and cached. `$diag` is the game's (or this crate's) list of
/// diagnostic switch names: in a release build (feature "release") those are never read.
#[macro_export]
macro_rules! env_var {
    ($diag:path, $n:literal) => {{
        const OFF: bool = $crate::RELEASE && $crate::is_diag_in($diag, $n);   // compile time: a release build drops the branch
        if OFF { Err(()) } else {
            static V: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new(); V.get_or_init(|| std::env::var($n).ok()).as_deref().ok_or(())
        }
    }};
}

/// a release build: the diagnostic switches are never read
pub const RELEASE: bool = cfg!(feature = "release");

/// the diagnostic switches this crate reads (all of them are diagnostic in reNowhere's DIAG list, checked 2026-12-04)
pub const RUNTIME_DIAG: &[&str] = &[
    "ARGG", "ARGHEAD", "FRAMEFILL", "ARGLOG", "ARGMEM", "ARGMEMFILE", "MEMWATCH", "MEMWATCHPATH", "MISSFULL", "NEWFN", "POKERANGE",
    "POKESTALE", "STACKLOW", "TAINTDBG",
];

/// `n` is in `list` (const: the check folds away in a release build)
pub const fn is_diag_in(list: &[&str], n: &str) -> bool {
    let n = n.as_bytes();
    let mut i = 0;
    while i < list.len() {
        let d = list[i].as_bytes();
        if d.len() == n.len() {
            let mut j = 0;
            while j < d.len() && d[j] == n[j] { j += 1; }
            if j == d.len() { return true; }
        }
        i += 1;
    }
    false
}

/// What a game plugs into the runtime (registered once, before any generated code runs).
pub struct Hooks {
    /// base of the generated code's scratch stack (the stack grows down from scratch + 0x10000)
    pub scratch: u32,
    /// stack-garbage store sites c2rs found: (function, C line, first byte, end byte)
    pub stale: &'static [(u32, u32, u32, u32)],
    /// the equality harness's write record (reNowhere: perf::harness::log_write)
    pub log_write: Option<fn(u32, u32, i64)>,
    /// called at every generated function's entry with its address (after the call stack is updated)
    pub on_enter: Option<fn(u32)>,
    /// called at every generated function's exit with its address and the caller now on top of the stack (0 = none)
    pub on_exit: Option<fn(u32, u32)>,
    /// the game's own entry hooks, run from `mem::dump_at` before the generic harness hooks
    pub dump_at: Option<fn(&mut mem::Mem, u32, &[u32])>,
}

static HOOKS: std::sync::OnceLock<Hooks> = std::sync::OnceLock::new();

/// Registers the game's hooks; once per process (a second call returns them back).
pub fn set_hooks(h: Hooks) -> Result<(), Hooks> { HOOKS.set(h) }

/// The registered hooks. Panics if the game did not call `set_hooks` before running generated code.
pub fn hooks() -> &'static Hooks {
    HOOKS.get().expect("a2m-gen-runtime: set_hooks was not called before generated code ran")
}

/// The entry hook c2rs emits with `--runtime-prelude` (same as `mem::dump_at`).
pub use mem::dump_at;
pub use mem::{exit_at, set_exit_hook};

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    static ENTERED: AtomicU32 = AtomicU32::new(0);
    static EXITED: AtomicU32 = AtomicU32::new(0);
    fn on_enter(f: u32) { ENTERED.store(f, Relaxed); }
    fn on_exit(f: u32, caller: u32) { EXITED.store(f ^ caller, Relaxed); }
    /// one registration for the whole test process (set_hooks is once per process)
    pub(crate) fn hooks_for_tests() {
        let _ = set_hooks(Hooks { scratch: 0x5800_0000, stale: &[], log_write: None, on_enter: Some(on_enter), on_exit: Some(on_exit), dump_at: None });
    }

    #[test]
    fn enter_exit_stack_and_hooks() {
        hooks_for_tests();
        {
            let _a = calls::Enter::new(0x401000);
            assert_eq!(ENTERED.load(Relaxed), 0x401000);
            {
                let _b = calls::Enter::new(0x402000);
                assert_eq!(calls::where_now(), (0x402000, 0));
            }
            assert_eq!(EXITED.load(Relaxed), 0x402000 ^ 0x401000);   // exit reports the caller now on top
            assert_eq!(calls::where_now().0, 0x401000);
        }
        assert_eq!(calls::where_now().0, 0);
    }

    #[test]
    fn frames_grow_down_from_scratch_top() {
        hooks_for_tests();
        let a = calls::Frame::new(0x20);
        let b = calls::Frame::new(0x10);
        assert_eq!(a.0, 0x5800_0000 + 0x10000 - 0x20);
        assert_eq!(b.0, a.0 - 0x10);
        drop(b);
        let c = calls::Frame::new(4);
        assert_eq!(c.0, a.0 - 4);
    }

    #[test]
    fn diag_lookup() {
        assert!(is_diag_in(RUNTIME_DIAG, "MEMWATCH"));
        assert!(!is_diag_in(RUNTIME_DIAG, "MEMWATC"));
        assert!(!is_diag_in(&[], "X"));
    }
}
