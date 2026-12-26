//! fndiff snapshot mode, host-call replay (a2m 2026-12-17). A test host answers the
//! host calls of one function call from the record a real run wrote (`<dump>.hostcalls`, see mem::hostcall), in order.
//! Results only: a recorded call is answered only when the pure list names it (a call that writes no memory and does
//! not change the x87 control word; or an allocator, whose recorded address is handed out). Stops, checked in this
//! order (fndiff.py's original side checks the same): `divergence` (other name, other arguments, past the record's
//! end), `float` (a float result: the x87 stack changes), `indirect` (calling convention unknown), `writes` (not on
//! the pure list). A stop is a panic whose message is `HOSTSTOP <reason> <call n> <kind>:<name>(<args>) ...` (the
//! harness catches it and reports what was written up to there).

/// One recorded call: kind (`import`, `com`, `indirect`), name, argument words, result, float result.
#[derive(Clone, Debug)]
pub struct Rec { pub kind: String, pub name: String, pub args: Vec<u32>, pub ret: u64, pub float: bool }

/// The calls of a record, its identity lines and the pure list.
pub struct Replay { pub recs: Vec<Rec>, pub next: usize, pub id: String, pure: std::collections::HashMap<String, String>, pub ended: bool }

impl Replay {
    /// Reads `<record>` (hostcalls 1) and the pure list (`<kind>:<name> <TAB> pure|alloc <TAB> reason`; # comments).
    pub fn load(record: &str, pure: Option<&str>) -> Result<Replay, String> {
        let t = std::fs::read_to_string(record).map_err(|e| format!("{record}: {e}"))?;
        let mut lines = t.lines();
        if lines.next() != Some("hostcalls 1") { return Err(format!("{record}: not a host-call record (hostcalls 1)")); }
        let (mut recs, mut id, mut ended) = (Vec::new(), String::new(), false);
        for l in lines {
            let p: Vec<&str> = l.split('\t').collect();
            if p[0] == "call" && p.len() == 7 {
                let args = if p[4] == "-" { vec![] } else { p[4].split(',').map(|x| u32::from_str_radix(x, 16).unwrap_or(0)).collect() };
                recs.push(Rec { kind: p[2].into(), name: p[3].into(), args, ret: u64::from_str_radix(p[5], 16).unwrap_or(0), float: p[6] == "f" });
            } else if let Some(v) = l.strip_prefix("id ") { id = v.into(); }
            else if l.starts_with("end ") { ended = true; }
        }
        let mut pm = std::collections::HashMap::new();
        if let Some(pf) = pure {
            for l in std::fs::read_to_string(pf).map_err(|e| format!("{pf}: {e}"))?.lines() {
                if l.starts_with('#') || l.trim().is_empty() { continue; }
                let p: Vec<&str> = l.split('\t').collect();
                if p.len() < 3 || !(p[1] == "pure" || p[1] == "alloc") || p[2].trim().is_empty() { return Err(format!("{pf}: a row needs <kind>:<name>, pure|alloc and a reason: {l}")); }
                pm.insert(p[0].to_string(), p[1].to_string());
            }
        }
        Ok(Replay { recs, next: 0, id, pure: pm, ended })
    }
    /// The answer to the next host call (kind, name, argument words), or a HOSTSTOP panic.
    pub fn answer(&mut self, kind: &str, name: &str, args: &[u32]) -> u64 {
        let n = self.next;
        let Some(r) = self.recs.get(n).cloned() else {
            panic!("HOSTSTOP divergence {n} the record has {} calls{}; this side calls {kind}:{name}({})", self.recs.len(), if self.ended { "" } else { " (not closed)" }, hexs(args))
        };
        if r.kind != kind || r.name != name || r.args != args {
            panic!("HOSTSTOP divergence {n} record {}:{}({}) this side {kind}:{name}({})", r.kind, r.name, hexs(&r.args), hexs(args));
        }
        // the same order of checks as fndiff.py's original side, so both sides stop at the same call for the same reason
        if r.float { panic!("HOSTSTOP float {n} {kind}:{name}({}) returns a float: the x87 stack changes, not replayed", hexs(args)); }
        if kind == "indirect" { panic!("HOSTSTOP indirect {n} {kind}:{name}({}) calling convention unknown, not replayed", hexs(args)); }
        match self.pure.get(&format!("{kind}:{name}")).map(|s| s.as_str()) {
            Some("pure") | Some("alloc") => { self.next += 1; r.ret }
            _ => panic!("HOSTSTOP writes {n} {kind}:{name}({}) is not on the pure list: it may write memory, not replayed", hexs(args)),
        }
    }
}
fn hexs(a: &[u32]) -> String { a.iter().map(|x| format!("{x:x}")).collect::<Vec<_>>().join(",") }

thread_local! {
    /// The replay of the running test (set by the harness; None = no replay, the test host answers as it always did).
    pub static REPLAY: std::cell::RefCell<Option<Replay>> = const { std::cell::RefCell::new(None) };
}
/// For a test host: Some(answer) while a replay is set (or a HOSTSTOP panic), None without one.
pub fn replayed(kind: &str, name: &str, args: &[u32]) -> Option<u64> {
    REPLAY.with(|r| r.borrow_mut().as_mut().map(|r| r.answer(kind, name, args)))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rec(calls: &str, pure: &str) -> Replay {
        let d = std::env::temp_dir().join(format!("hostreplay-test-{}-{}", std::process::id(), calls.len() + pure.len()));
        std::fs::create_dir_all(&d).unwrap();
        let (r, p) = (d.join("r.hostcalls"), d.join("pure.tsv"));
        std::fs::write(&r, format!("hostcalls 1\nid x\nfn 00401000\nentry 1\nframe 0\n{calls}end returned 1\n")).unwrap();
        std::fs::write(&p, pure).unwrap();
        Replay::load(r.to_str().unwrap(), Some(p.to_str().unwrap())).unwrap()
    }
    fn stop(r: &mut Replay, kind: &str, name: &str, args: &[u32]) -> String {
        let e = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| { r.answer(kind, name, args); })).unwrap_err();
        e.downcast_ref::<String>().cloned().unwrap_or_default()
    }
    #[test]
    fn answers_and_stops() {
        let mut r = rec("call\t0\timport\tcrt_operator_new\t50\t22ff3e00\ti\ncall\t1\timport\ttime_get_time\t-\t7\ti\n",
                        "import:crt_operator_new\talloc\treason\nimport:time_get_time\tpure\treason\n");
        assert_eq!(r.answer("import", "crt_operator_new", &[0x50]), 0x22ff3e00);   // the recorded address
        assert_eq!(r.answer("import", "time_get_time", &[]), 7);
        assert!(stop(&mut r, "import", "time_get_time", &[]).starts_with("HOSTSTOP divergence 2 "));   // past the end
        let mut r = rec("call\t0\timport\tcrt_operator_new\t50\t1\ti\n", "import:crt_operator_new\tpure\treason\n");
        assert!(stop(&mut r, "import", "crt_operator_new", &[0x51]).starts_with("HOSTSTOP divergence 0 "));
        let mut r = rec("call\t0\timport\tcrt_operator_new\t50\t1\ti\n", "");
        assert!(stop(&mut r, "import", "crt_operator_new", &[0x50]).starts_with("HOSTSTOP writes 0 import:crt_operator_new"));
        let mut r = rec("call\t0\timport\tf\t-\t3ff0000000000000\tf\n", "import:f\tpure\treason\n");
        assert!(stop(&mut r, "import", "f", &[]).starts_with("HOSTSTOP float 0 "));
        let mut r = rec("call\t0\tindirect\t401000\t1\t0\ti\n", "indirect:401000\tpure\treason\n");
        assert!(stop(&mut r, "indirect", "401000", &[1]).starts_with("HOSTSTOP indirect 0 "));
        assert!(Replay::load("/nonexistent", None).is_err());
    }
}
