//! The virtual system directory the GL driver probe (0x40ffd0, generated) inspects through the Win32 file API rows
//! (CreateFileA, GetFileInformationByHandle, CloseHandle, GetFullPathNameA). It mirrors the capture prefix: under
//! `C:\windows\system32` the files opengl32.dll and glu32.dll exist, both with the last-write time the capture pins
//! (tools/game/wine_capture.sh: 2000-11-17 12:00:00 UTC), no version resource; everything else is not found.

use sim::mem::Mem;

/// FILETIME of 2000-11-17 12:00:00 UTC (100 ns since 1601), as the capture pins both GL DLLs.
pub const PINNED_FILETIME: u64 = 0x01c0_508d_e93b_e000;
pub const SYSDIR: &str = "c:\\windows\\system32";
pub const FILES: &[(&str, u32)] = &[("opengl32.dll", 0x0004_0000), ("glu32.dll", 0x0002_0000)];
pub const TOK_FILE_BASE: u32 = 0x0005_0000;

#[derive(Default)]
pub struct SysDir { open: Vec<Option<usize>> }

impl SysDir {
    fn lookup(path: &[u8]) -> Option<usize> {
        let p = String::from_utf8_lossy(path).to_lowercase().replace('/', "\\");
        let (dir, name) = p.rsplit_once('\\')?;
        if dir != SYSDIR { return None; }
        FILES.iter().position(|(n, _)| *n == name)
    }
    /// CreateFileA: a token or INVALID_HANDLE_VALUE.
    pub fn create(&mut self, path: &[u8]) -> u32 {
        match Self::lookup(path) {
            Some(i) => { self.open.push(Some(i)); TOK_FILE_BASE + 0x10 * self.open.len() as u32 }
            None => 0xffff_ffff,
        }
    }
    fn file(&self, h: u32) -> Option<usize> {
        let k = h.checked_sub(TOK_FILE_BASE)? / 0x10;
        self.open.get(k.checked_sub(1)? as usize).copied().flatten()
    }
    pub fn close(&mut self, h: u32) -> u32 {
        let Some(k) = h.checked_sub(TOK_FILE_BASE).map(|v| v / 0x10) else { return 0 };
        match self.open.get_mut((k as usize).wrapping_sub(1)) { Some(s @ Some(_)) => { *s = None; 1 } _ => 0 }
    }
    /// GetFileInformationByHandle: BY_HANDLE_FILE_INFORMATION (52 bytes).
    pub fn info(&self, mem: &mut Mem, h: u32, out: u32) -> u32 {
        let Some(i) = self.file(h) else { return 0 };
        let t = PINNED_FILETIME;
        let mut b = Vec::with_capacity(52);
        b.extend_from_slice(&0x20u32.to_le_bytes());
        for _ in 0..3 { b.extend_from_slice(&(t as u32).to_le_bytes()); b.extend_from_slice(&((t >> 32) as u32).to_le_bytes()); }
        for v in [0u32, 0, FILES[i].1, 1, 0, i as u32 + 1] { b.extend_from_slice(&v.to_le_bytes()); }
        mem.write_bytes(out, &b);
        1
    }
}

/// GetFullPathNameA(name, size, buf, filepart*): drive-qualified names stay, others are joined to `cwd`.
pub fn full_path(mem: &mut Mem, name: u32, size: u32, buf: u32, part: u32, cwd: &str) -> u32 {
    let n = mem.cstr_bytes(name);
    let mut p: Vec<u8> = if n.get(1) == Some(&b':') { n.clone() } else { let mut v = cwd.as_bytes().to_vec(); v.push(b'\\'); v.extend_from_slice(&n); v };
    if (size as usize) <= p.len() { return p.len() as u32 + 1; }
    let file_off = p.iter().rposition(|&c| c == b'\\').map(|i| i + 1).unwrap_or(0) as u32;
    let len = p.len() as u32;
    p.push(0);
    mem.write_bytes(buf, &p);
    if part != 0 { mem.write_bytes(part, &(buf + file_off).to_le_bytes()); }
    len
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn files_times_paths() {
        let mut d = SysDir::default();
        let h = d.create(b"C:\\windows\\system32\\opengl32.dll");
        assert_ne!(h, 0xffff_ffff);
        assert_eq!(d.create(b"C:\\windows\\system32\\3dfxvgl.dll"), 0xffff_ffff);
        let mut m = Mem::default();
        m.add(0x500000, vec![0; 0x1000]);
        assert_eq!(d.info(&mut m, h, 0x500000), 1);
        assert_eq!(m.read_bytes(0x500000 + 20, 8).unwrap(), PINNED_FILETIME.to_le_bytes());
        assert_eq!(d.close(h), 1);
        assert_eq!(d.close(h), 0);
        m.write_bytes(0x500100, b"C:\\windows\\system32\\glu32.dll\0");
        assert_eq!(full_path(&mut m, 0x500100, 0x104, 0x500200, 0x500300, "C:\\tb\\bin"), 29);
        assert_eq!(m.read_bytes(0x500300, 4).unwrap(), (0x500200u32 + 20).to_le_bytes());
    }
}
