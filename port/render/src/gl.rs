//! The recording GL host (CPU dry runs before the GL render host): every GL / WGL call generated code makes
//! is answered without drawing. The reads the game can branch on are answered as the capture did: glGetString from the
//! reference capture's GL trace (tbtrace logs the results), glGetError 0 (every one of m1ref13's 1365 reads). WGL:
//! a context token, success. Calls arrive as gl_call(slot address) or indirect_unknown(slot address, entry token); the
//! slot table (tables/glslots.tsv, LOCAL) names them. Frames need the GL render host (next). Hand-written.

use sim::mem::Mem;
use crate::fasthash::{HashMap};

pub const GL_STRINGS_AT: u32 = 0x7f30_0000;
pub const TOK_GLRC: u32 = 0x000b_0010;

thread_local! {
    /// GL / WGL calls by name (diagnostic: the set a render host must cover)
    pub static NAMES: std::cell::RefCell<std::collections::BTreeMap<String, u64>> = Default::default();
}

pub struct QStats { pub n: u64, pub one: u64, pub nonpos: u64, pub min: f32, pub max: f32, prim_q: Option<f32>, prim_varies: bool, pub prims_const: u64, pub prims_varying: u64, prim_inf: bool, verts: Vec<[f32; 3]>, pub inf_prims: u64, pub inf_prims_onscreen: u64, pub inf_samples: Vec<Vec<[f32; 3]>> }
thread_local! {
    pub static QSTATS: std::cell::RefCell<QStats> = std::cell::RefCell::new(QStats { n: 0, one: 0, nonpos: 0, min: f32::INFINITY, max: f32::NEG_INFINITY, prim_q: None, prim_varies: false, prims_const: 0, prims_varying: 0, prim_inf: false, verts: Vec::new(), inf_prims: 0, inf_prims_onscreen: 0, inf_samples: Vec::new() });
}

#[derive(Default)]
pub struct RecordingGl {
    /// slot address -> GL function name
    pub slots: HashMap<u32, &'static str>,
    /// glGetString name -> the capture's string
    pub strings: HashMap<u32, Vec<u8>>,
    /// glGetString name -> its address in host memory (placed on first use)
    placed: HashMap<u32, u32>,
    next: u32,
    pub calls: u64,
    /// GL trace in tbtrace's line format (names and arguments only; no times), for the GL call-sequence compare
    trace_out: Option<std::io::BufWriter<std::fs::File>>,
    /// GL name -> prototype parameter types (gl_protos.txt)
    protos: HashMap<String, Vec<String>>,
    verts: u32,
    last_step: Option<u32>,
    /// the GL render host (frames for dump steps); None in CPU-only runs
    pub render: Option<crate::glrender::GlRender>,
}

/// The calls tbtrace logs with their arguments (fwd_log! and glTexImage2D), in its formatting.
const LOGGED: &[&str] = &["glAlphaFunc", "glBindTexture", "glBlendFunc", "glClear", "glClearColor", "glDeleteTextures",
    "glDepthFunc", "glDepthRange", "glDisable", "glEnable", "glFinish", "glFlush", "glHint", "glLoadIdentity", "glMatrixMode",
    "glOrtho", "glPolygonMode", "glShadeModel", "glTexParameterf", "glViewport", "glTexImage2D"];

/// Unescapes a Rust `{:?}` string body (the trace's format): \" \\ \n \t \u{..}.
fn unescape(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' { let mut b = [0u8; 4]; out.extend_from_slice(c.encode_utf8(&mut b).as_bytes()); continue; }
        match it.next() {
            Some('n') => out.push(b'\n'), Some('t') => out.push(b'\t'), Some('r') => out.push(b'\r'), Some('0') => out.push(0),
            Some('u') => { let h: String = it.by_ref().skip(1).take_while(|&c| c != '}').collect(); if let Ok(v) = u32::from_str_radix(&h, 16) { out.push(v as u8); } }
            Some(c) => out.push(c as u8),
            None => {}
        }
    }
    out
}

/// The driver's strings for real play, in the form of a recorded trace. The game only looks for the names of 3D cards of 1999 in them (0x42c910); the
/// maker is the one of all recordings, so real play takes the same way through the game as the gates.
pub const PLAY_STRINGS: &str = "glGetString 7936 -> \"ATI Technologies Inc.\"\nglGetString 7937 -> \"reGranwich\"\nglGetString 7938 -> \"1.1\"\nglGetString 7939 -> \"\"\n";
/// The exe's OpenGL pointers and their names.
pub const SLOTS: &str = include_str!("../../../tools/tables/glslots.tsv");

impl RecordingGl {
    /// `slots`: tables/glslots.tsv text; `trace`: the reference capture's gltrace.log text (glGetString results).
    pub fn new(slots: &str, trace: &str) -> RecordingGl {
        let mut g = RecordingGl { next: GL_STRINGS_AT, ..Default::default() };
        for l in slots.lines().skip(1) {
            let f: Vec<&str> = l.split('\t').collect();
            if f.len() >= 2 { if let Ok(a) = u32::from_str_radix(f[0], 16) { g.slots.insert(a, f[1].to_string().leak()); } }
        }
        for l in trace.lines() {
            let Some(i) = l.find("glGetString ") else { continue };
            let rest = &l[i + 12..];
            let Some((n, v)) = rest.split_once(" -> ") else { continue };
            let (Ok(n), Some(body)) = (n.trim().parse::<u32>(), v.strip_prefix('"').and_then(|v| v.strip_suffix('"'))) else { continue };
            g.strings.entry(n).or_insert_with(|| unescape(body));
        }
        g
    }

    /// Starts the GL trace: `path` gets tbtrace-format lines; `protos` = gl_protos.txt text.
    pub fn trace_to(&mut self, path: &std::path::Path, protos: &str) {
        self.trace_out = Some(std::io::BufWriter::new(std::fs::File::create(path).expect("GL trace file")));
        for l in protos.lines() {
            let l = l.trim(); if l.is_empty() || l.starts_with('#') { continue; }
            let f: Vec<&str> = l.split_whitespace().collect();
            self.protos.insert(f[0].to_string(), f[2..].iter().map(|s| s.to_string()).collect());
        }
    }
    fn trace(&mut self, name: &str, args: &[u32], step: Option<u32>) {
        use std::io::Write;
        let Some(w) = self.trace_out.as_mut() else { return };
        if step != self.last_step { if let Some(s) = step { let _ = w.flush(); let _ = writeln!(w, "T {s}"); } self.last_step = step; }
        // the frame's last call: written out, or the quit right after it loses the final step (in part, when it is longer than the buffer)
        if name == "glFinish" { let _ = writeln!(w, "glFinish"); let _ = w.flush(); return; }
        match name {
            "glBegin" => { self.verts = 0; let _ = writeln!(w, "B {}", args.first().copied().unwrap_or(0)); return; }
            "glEnd" => { let _ = writeln!(w, "E {}", self.verts); self.verts = 0; return; }
            "glVertex3f" | "glVertex3fv" => { self.verts += 1; return; }
            _ => {}
        }
        if !LOGGED.contains(&name) { return; }
        let mut text = String::from(name);
        let Some(ty) = self.protos.get(name) else { let _ = writeln!(w, "{text} ?"); return };
        let mut i = 0usize;
        for t in ty {
            let a = |k: usize| args.get(k).copied().unwrap_or(0);
            match t.as_str() {
                "float" => { text += &format!(" {:?}", f32::from_bits(a(i))); i += 1; }
                "double" => { text += &format!(" {:?}", f64::from_bits(a(i) as u64 | (a(i + 1) as u64) << 32)); i += 2; }
                "int" => { text += &format!(" {:?}", a(i) as i32); i += 1; }
                "ptr" => { text += &format!(" {:#x}", a(i)); i += 1; }
                _ => { text += &format!(" {:?}", a(i)); i += 1; }
            }
        }
        let _ = writeln!(w, "{text}");
    }
    pub fn flush_trace(&mut self) { use std::io::Write; if let Some(w) = self.trace_out.as_mut() { let _ = w.flush(); } }

    /// One GL / WGL call by name: the return value.
    pub fn call(&mut self, mem: &mut Mem, name: &str, args: &[u32]) -> u32 {
        self.calls += 1;
        // statistics of the monitoring build only
        if !a2m_gen_runtime::RELEASE {
        NAMES.with(|n| *n.borrow_mut().entry(name.to_string()).or_insert(0) += 1);
        // q statistics (diagnostic): glTexCoord4f(s, t, r, q) / glTexCoord4fv(p)
        let q = match name {
            "glTexCoord4f" => args.get(3).map(|&w| f32::from_bits(w)),
            "glTexCoord4fv" => args.first().and_then(|&p| mem.read_bytes(p + 12, 4)).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            _ => None,
        };
        QSTATS.with(|st| {
            let mut st = st.borrow_mut();
            match (name, q) {
                ("glBegin", _) => { st.prim_q = None; st.prim_varies = false; st.prim_inf = false; st.verts.clear(); }
                ("glEnd", _) => {
                    if st.prim_varies { st.prims_varying += 1; } else if st.prim_q.is_some() { st.prims_const += 1; }
                    if st.prim_inf {
                        st.inf_prims += 1;
                        let on = st.verts.iter().any(|v| v[0] >= 0.0 && v[0] < 640.0 && v[1] >= 0.0 && v[1] < 480.0);
                        if on { st.inf_prims_onscreen += 1; if st.inf_samples.len() < 8 { let v = st.verts.clone(); st.inf_samples.push(v); } }
                    }
                }
                ("glVertex3fv", _) => {
                    if let Some(b) = args.first().and_then(|&p| mem.read_bytes(p, 12)) {
                        let f = |i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
                        let v = [f(0), f(4), f(8)]; st.verts.push(v);
                    }
                }
                (_, Some(q)) => {
                    st.n += 1;
                    if q == 1.0 { st.one += 1; }
                    if q <= 0.0 || !q.is_finite() { st.nonpos += 1; st.prim_inf = true; }
                    st.min = st.min.min(q); st.max = st.max.max(q);
                    match st.prim_q { None => st.prim_q = Some(q), Some(p) if p != q => st.prim_varies = true, _ => {} }
                }
                _ => {}
            }
        });
        }
        self.trace(name, args, crate::calllog::step_now());
        // payload hash of each level-0 byte texture upload (the gates compared only the pointer, so a
        // palette difference stayed invisible); the same line and hash as tbtrace's
        if name == "glTexImage2D" && args.get(1) == Some(&0) && args.get(7) == Some(&0x1401) && args.get(8).is_some_and(|&p| p != 0) {
            let bpp = match args[6] { 0x1908 => 4, 0x1907 => 3, _ => 1 };
            let len = (args[3] as i32).max(0) as usize * (args[4] as i32).max(0) as usize * bpp;
            if let (Some(w), Some(mut data)) = (self.trace_out.as_mut(), mem.read_bytes(args[8], len)) {
                use std::io::Write;
                // negative control of the hash gate: REGRANWICH_TEXHASH_FLIP=<upload index> flips the
                // first payload byte of that upload before hashing (native only; the comparison must then go red there)
                static UPLOADS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let n = UPLOADS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if std::env::var("REGRANWICH_TEXHASH_FLIP").ok().and_then(|v| v.parse::<u32>().ok()) == Some(n) {
                    if let Some(b) = data.first_mut() { *b ^= 1; }
                }
                let _ = writeln!(w, "glTexImage2D.hash {:016x}", fnv1a64(&data));
            }
        }
        if let Some(r) = self.render.as_mut() { r.call(mem, name, args, crate::calllog::step_now()); }
        match name {
            "wglCreateContext" => TOK_GLRC,
            "wglMakeCurrent" | "wglDeleteContext" | "wglSwapBuffers" | "SwapBuffers" | "wglShareLists" => 1,
            // the pixel-format probes 0x422b30/0x422c10 (M2a): a positive format index (the capture's 0x4d1e68 = 1 shows
            // it was > 0; the index itself reaches only wglSetPixelFormat, not game memory) and success
            "wglChoosePixelFormat" | "ChoosePixelFormat" => 1,
            "wglSetPixelFormat" | "SetPixelFormat" => 1,
            "wglGetCurrentContext" => TOK_GLRC,
            "glGetError" => 0,
            "glGetString" => {
                let n = args.first().copied().unwrap_or(0);
                if let Some(&p) = self.placed.get(&n) { return p; }
                let Some(s) = self.strings.get(&n).cloned() else { return 0 };
                if self.next == GL_STRINGS_AT { mem.add(GL_STRINGS_AT, vec![0; 0x2_0000]); }
                let p = self.next;
                let mut b = s; b.push(0);
                mem.write_bytes(p, &b);
                self.next += (b.len() as u32 + 15) & !15;
                self.placed.insert(n, p);
                p
            }
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strings_and_slots() {
        let slots = "slot\tname\n004d168c\tglAccum\n004d1860\tglGetString\n";
        let trace = "42.9 glGetString 7936 -> \"ATI Technologies Inc.\"\n42.9 glGetString 7938 -> \"4.6 (Compatibility Profile) Mesa\"\n";
        let mut g = RecordingGl::new(slots, trace);
        assert_eq!(g.slots[&0x4d1860], "glGetString");
        let mut m = Mem::default();
        let p = g.call(&mut m, "glGetString", &[7936]);
        assert_eq!(m.cstr_bytes(p), b"ATI Technologies Inc.");
        assert_eq!(g.call(&mut m, "glGetString", &[7936]), p);   // same pointer every time
        assert_eq!(g.call(&mut m, "glGetString", &[9999]), 0);
        assert_eq!(g.call(&mut m, "wglCreateContext", &[1]), TOK_GLRC);
        assert_eq!(g.call(&mut m, "glGetError", &[]), 0);
    }
}

/// FNV-1a 64 (the texture payload hash; tbtrace computes the same)
pub fn fnv1a64(b: &[u8]) -> u64 { b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &x| (h ^ x as u64).wrapping_mul(0x0100_0000_01b3)) }
