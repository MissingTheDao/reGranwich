//! The native side of the trait-level call log (option 2): one line per host call in the format
//! of the capture's a2m fnhook log, `<step> m <name>(<args>) = <ret hex>[ <fnv1a64>| -]`, void calls without
//! `= ret`, so tools/game/calls_canon.py compares a native run with a capture line for line. All host calls run on
//! the game thread (`m`).
use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering};

/// The game step every log line carries: set by the runner's step hook (u32::MAX: not known yet). A global, so the
/// hook never needs the host while generated code holds it.
pub static STEP: AtomicU32 = AtomicU32::new(u32::MAX);
pub fn set_step(n: u32) { STEP.store(n, Ordering::Relaxed); }
pub fn step_now() -> Option<u32> { let v = STEP.load(Ordering::Relaxed); (v != u32::MAX).then_some(v) }

pub fn fnv1a64(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &x in b { h ^= x as u64; h = h.wrapping_mul(0x100_0000_01b3); }
    h
}

/// What follows the return value: nothing, a hash of delivered bytes, or `-` (a hash rule that did not apply).
pub enum Tail { None, Hash(u64), Dash }

#[derive(Default)]
pub struct CallLog { out: Option<std::io::LineWriter<std::fs::File>>, pub lines: u64 }

impl CallLog {
    pub fn to_file(path: &std::path::Path) -> std::io::Result<CallLog> {
        Ok(CallLog { out: Some(std::io::LineWriter::new(std::fs::File::create(path)?)), lines: 0 })
    }
    pub fn off() -> CallLog { CallLog::default() }
    fn step(&self) -> String { step_now().map(|s| s.to_string()).unwrap_or_else(|| "-".into()) }
    /// A call with a return value.
    pub fn ret(&mut self, name: &str, args: &[String], ret: u32, tail: Tail) {
        let step = self.step();
        let Some(o) = self.out.as_mut() else { return };
        let t = match tail { Tail::None => String::new(), Tail::Hash(h) => format!(" {h:016x}"), Tail::Dash => " -".into() };
        let _ = writeln!(o, "{step} m {name}({}) = {ret:#x}{t}", args.join(", "));
        self.lines += 1;
    }
    /// A void call.
    pub fn void(&mut self, name: &str, args: &[String]) {
        let step = self.step();
        let Some(o) = self.out.as_mut() else { return };
        let _ = writeln!(o, "{step} m {name}({})", args.join(", "));
        self.lines += 1;
    }
    /// Trace entry line of the window procedure or a user32 anchor (`> name(args)`, as the capture's fnhooks write it).
    pub fn enter(&mut self, name: &str, args: &[String]) {
        let step = self.step();
        let Some(o) = self.out.as_mut() else { return };
        let _ = writeln!(o, "{step} m > {name}({})", args.join(", "));
        self.lines += 1;
    }
    /// Trace return line (`< name = ret`, PeekMessageA with ` msg hwnd message wParam lParam` when it returned one).
    pub fn leave(&mut self, name: &str, ret: u32, msg: Option<[u32; 4]>) {
        let step = self.step();
        let Some(o) = self.out.as_mut() else { return };
        let t = msg.map(|m| format!(" msg {:#x} {:#x} {:#x} {:#x}", m[0], m[1], m[2], m[3])).unwrap_or_default();
        let _ = writeln!(o, "{step} m < {name} = {ret:#x}{t}");
        self.lines += 1;
    }
    /// Trace return line with out parameters already formatted (` R3 {..}`, ` Z3 {..}`; empty for none).
    pub fn leave_text(&mut self, name: &str, ret: u32, extra: &str) {
        let step = self.step();
        let Some(o) = self.out.as_mut() else { return };
        let _ = writeln!(o, "{step} m < {name} = {ret:#x}{extra}");
        self.lines += 1;
    }
    pub fn flush(&mut self) { if let Some(o) = self.out.as_mut() { let _ = o.flush(); } }
}

/// Argument formats of the capture log: integers as `{:#x}`, strings as Rust `{:?}` of the lossy text.
pub fn hx(v: u32) -> String { format!("{v:#x}") }
pub fn qs(text: &[u8]) -> String { format!("{:?}", String::from_utf8_lossy(text)) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn format_matches_the_capture() {
        let p = std::env::temp_dir().join(format!("calllog-test-{}", std::process::id()));
        let mut l = CallLog::to_file(&p).unwrap();
        l.ret("fopen", &[qs(b"..\\bin\\config.pc"), qs(b"wb+")], 0x4cfce0, Tail::None);
        set_step(9);
        l.ret("_read", &[hx(3), hx(0x2660040), hx(0x800)], 0x800, Tail::Hash(fnv1a64(b"x")));
        l.void("free", &[hx(0x1234)]);
        l.flush();
        let t = std::fs::read_to_string(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        assert_eq!(t, "- m fopen(\"..\\\\bin\\\\config.pc\", \"wb+\") = 0x4cfce0\n9 m _read(0x3, 0x2660040, 0x800) = 0x800 af63f54c86021707\n9 m free(0x1234)\n");
    }
}
