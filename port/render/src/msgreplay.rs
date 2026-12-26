//! Scripted window-message replay: gate runs take the window messages from the
//! reference capture's anchored message log instead of the provisional host sequences. The capture's call log holds
//! trace lines `<step> m > name(args)` / `<step> m < name = ret[ msg h m wp lp]` for the window procedure (`wndproc`)
//! and the user32 anchors around it (CreateWindowExA, ShowWindow, SetWindowPos, UpdateWindow, PeekMessageA,
//! DispatchMessageA, DefWindowProcA, BeginPaint, EndPaint, DestroyWindow). Each anchor the game calls consumes its
//! `>` line, then delivers every `> wndproc` line nested in it (the generated window procedure runs and calls anchors
//! again, which consume their own lines), then takes its `<` line: the logged return value and, for PeekMessageA,
//! the logged MSG. A call that does not match the next logged anchor is a loud gate failure (panic with the line).
//! After the log ends the host goes back to its plain behaviour. Game-agnostic (moves to a2m with the window host).

pub struct Line {
    pub no: usize,
    pub enter: bool,
    pub name: String,
    /// `>` lines: the hex arguments (wndproc deliveries only; other anchors are matched by name)
    pub args: Vec<u32>,
    /// `<` lines: the return value and the PeekMessageA message (hwnd, message, wParam, lParam)
    pub ret: u32,
    pub msg: Option<[u32; 4]>,
    /// `<` lines: what follows the return value other than a PeekMessageA message (out parameters ` R<k> {..}` /
    /// ` Z<k> {..}` of the GDI rows), as logged
    pub extra: String,
}

#[derive(Default)]
pub struct Replay {
    lines: Vec<Line>,
    pos: usize,
    /// the `extra` of the last `<` line taken
    pub last_extra: String,
    /// the names of all `>` lines (which imports the capture's hook table logged)
    names: std::collections::HashSet<String>,
}

fn hex(t: &str) -> Option<u32> { u32::from_str_radix(t.trim().trim_start_matches("0x"), 16).ok() }

/// One trace line of a capture call log, or None for other lines.
pub fn parse_line(no: usize, l: &str) -> Option<Line> {
    let mut w = l.splitn(4, ' ');
    let (_step, _m, dir, rest) = (w.next()?, w.next()?, w.next()?, w.next()?);
    match dir {
        ">" => {
            let (name, a) = rest.split_once('(')?;
            let args = if name == "wndproc" { a.trim_end_matches(')').split(',').map(hex).collect::<Option<Vec<u32>>>()? } else { Vec::new() };
            Some(Line { no, enter: true, name: name.into(), args, ret: 0, msg: None, extra: String::new() })
        }
        "<" => {
            let (name, r) = rest.split_once(" = ")?;
            let (rv, rest) = r.split_once(' ').unwrap_or((r, ""));
            let ret = hex(rv)?;
            let mut t = rest.split_whitespace();
            let (msg, extra) = if t.next() == Some("msg") {
                let v: Vec<u32> = t.map(hex).collect::<Option<Vec<u32>>>()?;
                (Some([*v.first()?, *v.get(1)?, *v.get(2)?, *v.get(3)?]), String::new())
            } else { (None, rest.trim().to_string()) };
            Some(Line { no, enter: false, name: name.into(), args: Vec::new(), ret, msg, extra })
        }
        _ => None,
    }
}

impl Replay {
    pub fn from_text(text: &str) -> Replay {
        let lines: Vec<Line> = text.lines().enumerate().filter_map(|(i, l)| parse_line(i + 1, l)).collect();
        let names = lines.iter().filter(|l| l.enter).map(|l| l.name.clone()).collect();
        Replay { lines, pos: 0, last_extra: String::new(), names }
    }
    pub fn load(path: &std::path::Path) -> std::io::Result<Replay> { Ok(Replay::from_text(&std::fs::read_to_string(path)?)) }
    pub fn len(&self) -> usize { self.lines.len() }
    pub fn consumed(&self) -> usize { self.pos }
    pub fn exhausted(&self) -> bool { self.pos >= self.lines.len() }
    /// Whether the log carries trace rows of this import (the capture's hook table had it).
    pub fn has(&self, name: &str) -> bool { self.names.contains(name) }


    fn fail(&self, want: &str) -> ! {
        match self.lines.get(self.pos) {
            Some(l) => panic!("message replay: the game called {want}, the log has {} {} at line {} (gate failure)",
                              if l.enter { ">" } else { "<" }, l.name, l.no),
            None => panic!("message replay: the game called {want} after the end of the log (gate failure)"),
        }
    }
    /// Takes the `> name` line.
    pub fn enter(&mut self, name: &str) {
        match self.lines.get(self.pos) { Some(l) if l.enter && l.name == name => self.pos += 1, _ => self.fail(&format!("> {name}")) }
    }
    /// The next nested delivery (`> wndproc` line, taken), or None when the anchor's own `<` line comes next.
    pub fn next_delivery(&mut self) -> Option<[u32; 4]> {
        let l = self.lines.get(self.pos)?;
        if !(l.enter && l.name == "wndproc") { return None; }
        let a = [*l.args.first()?, *l.args.get(1)?, *l.args.get(2)?, *l.args.get(3)?];
        self.pos += 1;
        Some(a)
    }
    /// Takes the `< name = ret` line: the logged return value and message.
    pub fn leave(&mut self, name: &str) -> (u32, Option<[u32; 4]>) {
        match self.lines.get(self.pos) {
            Some(l) if !l.enter && l.name == name => { self.last_extra = l.extra.clone(); self.pos += 1; (l.ret, l.msg) }
            _ => self.fail(&format!("< {name}")),
        }
    }
}

/// Out parameters on a logged return line: ` R<k> {l,t,r,b}` / ` Z<k> {cx,cy}` -> (tag, values).
pub fn outs(extra: &str) -> Vec<(String, Vec<i32>)> {
    let mut v = Vec::new();
    let mut it = extra.split_whitespace();
    while let (Some(tag), Some(body)) = (it.next(), it.next()) {
        let nums = body.trim_matches(|c| c == '{' || c == '}').split(',').filter_map(|x| x.trim().parse().ok()).collect();
        v.push((tag.to_string(), nums));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    const LOG: &str = "- m _open(\"x\", 0x8000) = 0x3\n\
- m > PeekMessageA(0x26e81c, 0x0, 0x0, 0x0, 0x1)\n\
- m < PeekMessageA = 0x1 msg 0x1005a 0xa0 0x12 0x0\n\
- m > DispatchMessageA(0x26e81c)\n\
- m > wndproc(0x1005a, 0xa0, 0x12, 0x0)\n\
- m > DefWindowProcA(0x1005a, 0xa0, 0x12, 0x0)\n\
- m < DefWindowProcA = 0x0\n\
- m < wndproc = 0x0\n\
- m < DispatchMessageA = 0x0\n\
- m > CreateWindowExA(0x40000, \"BBLIT Game\", \"a, b\", 0x0)\n\
- m < CreateWindowExA = 0x1005a\n";

    #[test]
    fn parses_and_walks_nested_deliveries() {
        let mut r = Replay::from_text(LOG);
        assert_eq!(r.len(), 10);
        r.enter("PeekMessageA");
        assert_eq!(r.next_delivery(), None);
        assert_eq!(r.leave("PeekMessageA"), (1, Some([0x1005a, 0xa0, 0x12, 0])));
        r.enter("DispatchMessageA");
        assert_eq!(r.next_delivery(), Some([0x1005a, 0xa0, 0x12, 0]));
        r.enter("DefWindowProcA");
        assert_eq!(r.leave("DefWindowProcA"), (0, None));
        assert_eq!(r.leave("wndproc"), (0, None));
        assert_eq!(r.next_delivery(), None);
        assert_eq!(r.leave("DispatchMessageA"), (0, None));
        r.enter("CreateWindowExA");
        assert_eq!(r.leave("CreateWindowExA").0, 0x1005a);
        assert!(r.exhausted());
        let mut g = Replay::from_text("- m > DrawTextA(0x1, \"a b\", 0x3, {1,2,3,4}, 0x400)\n- m < DrawTextA = 0x1d R3 {50,270,118,299}\n");
        g.enter("DrawTextA"); assert_eq!(g.leave("DrawTextA").0, 0x1d);
        assert_eq!(outs(&g.last_extra), vec![("R3".to_string(), vec![50, 270, 118, 299])]);
    }

    #[test]
    #[should_panic(expected = "line 2")]
    fn mismatch_fails_loudly() {
        let mut r = Replay::from_text(LOG);
        r.enter("UpdateWindow");
    }
}
