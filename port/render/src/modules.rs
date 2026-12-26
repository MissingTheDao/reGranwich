//! Modules and entry points the GL loader 0x410430 asks for (LoadLibraryA / GetProcAddress rows). Tokens, not
//! addresses: the slot table they fill is masked (glproc, null-ness compared) and generated code calls GL through the
//! slot addresses (gl_call); a call through a returned pointer reaches the host as indirect_unknown(token), and
//! `name_of` maps the token back. Every name resolves in a loaded module, as in the capture. Hand-written.

pub const MODULES: &[(&str, u32)] = &[("opengl32.dll", 0x0008_0000), ("glu32.dll", 0x0009_0000), ("gdi32.dll", 0x000a_0000)];

#[derive(Default)]
pub struct Modules { pub procs: Vec<(u32, String)> }

impl Modules {
    /// LoadLibraryA by base name (any directory), 0 if not one of the capture's GL DLLs.
    pub fn load(&self, name: &[u8]) -> u32 {
        let n = String::from_utf8_lossy(name).to_lowercase().replace('/', "\\");
        let base = n.rsplit('\\').next().unwrap_or("").to_string();
        MODULES.iter().find(|(m, _)| *m == base).map(|(_, t)| *t).unwrap_or(0)
    }
    /// A module token LoadLibraryA hands out.
    pub fn is_module(&self, h: u32) -> bool { h != 0 && MODULES.iter().any(|(_, t)| *t == h) }
    /// GetProcAddress: a distinct token for (module, name); 0 for an unknown module.
    pub fn proc_address(&mut self, module: u32, name: &[u8]) -> u32 {
        if !MODULES.iter().any(|(_, t)| *t == module) { return 0; }
        let n = String::from_utf8_lossy(name).into_owned();
        if let Some(i) = self.procs.iter().position(|(m, p)| *m == module && *p == n) { return module | (i as u32 + 1); }
        self.procs.push((module, n));
        module | self.procs.len() as u32
    }
    pub fn name_of(&self, token: u32) -> Option<&str> {
        let i = (token & 0xffff) as usize;
        self.procs.get(i.checked_sub(1)?).filter(|(m, _)| *m == token & 0xffff_0000).map(|(_, n)| n.as_str())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tokens() {
        let mut m = super::Modules::default();
        let gl = m.load(b"C:\\windows\\system32\\OPENGL32.DLL");
        assert_eq!(gl, 0x0008_0000);
        assert_eq!(m.load(b"3dfxvgl.dll"), 0);
        let a = m.proc_address(gl, b"glAccum");
        let b = m.proc_address(gl, b"glBegin");
        assert!(a != 0 && b != 0 && a != b);
        assert_eq!(m.proc_address(gl, b"glAccum"), a);
        assert_eq!(m.name_of(b), Some("glBegin"));
        assert_eq!(m.proc_address(0x1234_0000, b"x"), 0);
    }
}
