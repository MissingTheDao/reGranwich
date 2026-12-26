//! The C library's files, host side. Behaviour of the original's
//! MSVC debug runtime as far as the game can see it, gated by the trait-level call log (tools/game/calls_canon.py)
//! and the state gate's `crtbits` rows:
//! - low-level files: fd numbers are lowest-free from 3 (0..2 are the std handles); `_open` flags as MSVC
//!   (O_RDONLY 0, O_WRONLY 1, O_RDWR 2, O_APPEND 8, O_CREAT 0x100, O_TRUNC 0x200, O_EXCL 0x400, O_TEXT 0x4000,
//!   O_BINARY 0x8000; `_fmode` is 0, so text unless O_BINARY); text-mode `_read` turns CR LF into LF (a CR at the end
//!   of the buffer peeks one byte) and stops at Ctrl-Z, after which reads return 0;
//! - streams: FILE* values are the static `_iob` entries `IOB + 0x20 * i`, first free from 3 (`_getstream` 0x475220
//!   scans `__piob` in order; the first 20 are `_iob`); more than 17 open streams is an error here (the original
//!   would allocate CRT heap entries; the game never needs them). The FILE's `_flag` word (+0xc) is kept in game memory
//!   with the EOF bit 0x10 exact, because game code reads it (0x416290: feof after fgets). Reads go through a 4 KB
//!   buffer filled by `_read` semantics, as `_filbuf` does, so text and EOF behave the same;
//! - paths: the game's working directory is `<install>\bin`; relative paths resolve from there, `<drive>:\Datas\..`
//!   on the disc root, other absolute paths are not found. Lookup ignores case. Writes go to the install folder, or
//!   to `write_root` when set (gate runs keep the user's files untouched); reads check `write_root` first.
//! - a file opened with O_TRUNC (every save, config.pc) is written beside the old one and takes its place at a complete close
//!   (`Whole`): a full disk, a trap or a power cut in the middle of a save leaves the old save as it was.
//! Errors return what the original returns (-1, NULL, 0 items); errno is C library state (excluded, `crt` class).

use sim::mem::Mem;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// `_iob` in the EU exe (its `_flag` words are compared with the original's).
pub const IOB: u32 = 0x4cfc80;
pub const IOB_ENTRIES: usize = 20;
const FILE_SIZE: u32 = 0x20;
const IOREAD: u32 = 0x1;
const IOWRT: u32 = 0x2;
const IOEOF: u32 = 0x10;
const IORW: u32 = 0x80;
const BUFSIZ: usize = 0x1000;

#[derive(Clone, Debug)]
pub struct Roots {
    /// the install folder (holds bin\, track\, ...)
    pub install: PathBuf,
    /// the disc root (holds Datas\)
    pub disc: Option<PathBuf>,
    /// where writes go (None: the install folder itself)
    pub write_root: Option<PathBuf>,
}

struct Fd { file: File, text: bool, ctrlz: bool, append: bool, whole: Option<Whole> }

/// A file being rewritten: the game writes into `new`; `finish` puts it in the place of `path`. Dropped without that, the old file stays.
struct Whole { path: PathBuf, new: PathBuf, failed: bool }
impl Whole {
    /// None: the original's truncating open would have failed too, or there is no room beside the file.
    fn begin(path: &Path, read: bool) -> Option<(File, Whole)> {
        // a file that must not be written stays so; a link keeps pointing where it did
        let path = if path.exists() { OpenOptions::new().write(true).open(path).ok()?; path.canonicalize().ok()? } else { path.to_path_buf() };
        let mut name = path.file_name()?.to_os_string(); name.push(".new");
        let new = path.with_file_name(name);
        let file = OpenOptions::new().read(read).write(true).create(true).truncate(true).open(&new).ok()?;
        Some((file, Whole { path, new, failed: false }))
    }
    fn finish(self, file: File) -> bool {
        if self.failed || file.sync_all().is_err() { return false; }
        drop(file);   // Windows renames no open file
        // Windows: a virus scanner may hold either file for a moment
        for i in 0..5 {
            if i > 0 { std::thread::sleep(std::time::Duration::from_millis(40)); }
            if std::fs::rename(&self.new, &self.path).is_ok() {
                #[cfg(unix)] if let Some(d) = self.path.parent().and_then(|d| File::open(d).ok()) { let _ = d.sync_all(); }
                return true;
            }
        }
        false
    }
}
impl Drop for Whole { fn drop(&mut self) { let _ = std::fs::remove_file(&self.new); } }

struct Stream { fd: u32, text: bool, read: bool, write: bool, flag: u32, buf: Vec<u8>, pos: usize }

pub struct LoadIo {
    roots: Roots,
    /// the working directory below the install folder (starts at `bin`, as the capture's process; `_chdir` moves it)
    cwd: Vec<String>,
    fds: Vec<Option<Fd>>,
    streams: Vec<Option<Stream>>,
}

/// Case-insensitive lookup of `rel` (components) under `base`; None if a component is missing.
fn find_ci(base: &Path, comps: &[String]) -> Option<PathBuf> {
    let mut p = base.to_path_buf();
    for c in comps {
        let direct = p.join(c);
        if direct.exists() { p = direct; continue; }
        let lc = c.to_lowercase();
        let hit = std::fs::read_dir(&p).ok()?.filter_map(|e| e.ok())
            .find(|e| e.file_name().to_string_lossy().to_lowercase() == lc)?;
        p = hit.path();
    }
    Some(p)
}

impl LoadIo {
    pub fn new(roots: Roots) -> LoadIo {
        let mut fds = Vec::new();
        for _ in 0..3 { fds.push(None); }
        LoadIo { roots, cwd: vec!["bin".into()], fds, streams: (0..IOB_ENTRIES).map(|_| None).collect() }
    }

    /// (root, components) of a game path: relative from `<install>\bin`, `X:\Datas\..` on the disc.
    fn split(&self, name: &str) -> Option<(PathBuf, Vec<String>)> {
        let b = name.as_bytes();
        if b.len() >= 2 && b[1] == b':' {
            let rest: Vec<String> = name[2..].split(['\\', '/']).filter(|c| !c.is_empty() && *c != ".").map(String::from).collect();
            if rest.iter().any(|c| c == "..") { return None; }   // the game never does; it would lead out of the disc's or our folder
            if rest.first().map(|c| c.eq_ignore_ascii_case("datas")) == Some(true) {
                return Some((self.roots.disc.clone()?, rest));
            }
            // the system drive's Windows folder (the menu copies its TTFs to C:\windows\FONTS before AddFontResourceA,
            // M2a): a virtual drive under the write root; the real system is never touched
            if b[0].eq_ignore_ascii_case(&b'c') && rest.first().map(|c| c.eq_ignore_ascii_case("windows")) == Some(true) {
                return Some((self.roots.write_root.clone()?.join("drive_c"), rest));
            }
            return None;
        }
        let mut comps: Vec<String> = self.cwd.clone();
        for c in name.split(['\\', '/']).filter(|c| !c.is_empty() && *c != ".") {
            if c == ".." { comps.pop()?; } else { comps.push(c.to_string()); }
        }
        Some((self.roots.install.clone(), comps))
    }

    /// The existing file for a game path (the write root first).
    fn resolve(&self, name: &str) -> Option<PathBuf> {
        // REGRANWICH_DIAG_LEVEL_SWAP=<FROM.BZE>=<TO.BZE> (diagnostic only, never a gate run; 2026-12-07, which level holds
        // an object kind): an open of FROM (any case, any folder) reads TO from the same folder instead
        let swapped;
        let name = match std::env::var("REGRANWICH_DIAG_LEVEL_SWAP").ok().and_then(|v| v.split_once('=').map(|(a, b)| (a.to_string(), b.to_string()))) {
            Some((from, to)) if name.to_ascii_lowercase().ends_with(&from.to_ascii_lowercase()) => {
                swapped = format!("{}{}", &name[..name.len() - from.len()], to); swapped.as_str()
            }
            _ => name,
        };
        let (root, comps) = self.split(name)?;
        if let (Some(w), true) = (&self.roots.write_root, root == self.roots.install) {
            if let Some(p) = find_ci(w, &comps) { if p.is_file() { return Some(p); } }
        }
        find_ci(&root, &comps).filter(|p| p.is_file())
    }

    /// Where a file to be created goes: the write root (install-relative paths only) or the existing parent folder.
    fn create_path(&self, name: &str) -> Option<PathBuf> {
        let (root, comps) = self.split(name)?;
        let (last, dirs) = comps.split_last()?;
        if root == self.roots.install {
            if let Some(w) = &self.roots.write_root {
                let d = w.join(dirs.iter().collect::<PathBuf>());
                std::fs::create_dir_all(&d).ok()?;
                return Some(d.join(last));
            }
        }
        if self.roots.write_root.as_ref().is_some_and(|w| root == w.join("drive_c")) {
            let d = root.join(dirs.iter().collect::<PathBuf>());
            std::fs::create_dir_all(&d).ok()?;
            return Some(d.join(last));
        }
        Some(find_ci(&root, dirs)?.join(last))
    }

    fn new_fd(&mut self, f: Fd) -> u32 {
        if let Some(i) = (3..self.fds.len()).find(|&i| self.fds[i].is_none()) { self.fds[i] = Some(f); return i as u32; }
        self.fds.push(Some(f));
        (self.fds.len() - 1) as u32
    }

    /// _open: fd or -1.
    pub fn open(&mut self, name: &str, flags: u32) -> i32 {
        let acc = flags & 3;
        let (create, trunc, excl, append) = (flags & 0x100 != 0, flags & 0x200 != 0, flags & 0x400 != 0, flags & 8 != 0);
        let existing = self.resolve(name);
        if excl && create && existing.is_some() { return -1; }
        // a write into the install folder goes to the write root: copy the current file there first
        let path = match (&existing, acc != 0 || create) {
            (Some(p), true) if self.roots.write_root.is_some() && !p.starts_with(self.roots.write_root.as_ref().unwrap()) => {
                let Some(dst) = self.create_path(name) else { return -1 };
                if std::fs::copy(p, &dst).is_err() { return -1; }
                dst
            }
            (Some(p), _) => p.clone(),
            (None, _) if create => match self.create_path(name) { Some(p) => p, None => return -1 },
            (None, _) => return -1,
        };
        let text = flags & 0x8000 == 0;
        if trunc && acc != 0 {
            return match Whole::begin(&path, acc != 1) { Some((file, w)) => self.new_fd(Fd { file, text, ctrlz: false, append, whole: Some(w) }) as i32, None => -1 };
        }
        let mut o = OpenOptions::new();
        o.read(acc != 1).write(acc != 0).create(create);
        match o.open(&path) {
            Ok(file) => self.new_fd(Fd { file, text, ctrlz: false, append, whole: None }) as i32,
            Err(_) => -1,
        }
    }

    fn fd(&mut self, fd: u32) -> Option<&mut Fd> { self.fds.get_mut(fd as usize)?.as_mut() }

    /// _read into a host buffer: bytes stored, or -1 for a bad fd.
    pub fn read_fd(&mut self, fd: u32, n: usize) -> Option<Vec<u8>> {
        let f = self.fd(fd)?;
        if f.ctrlz || n == 0 { return Some(Vec::new()); }
        let mut raw = vec![0u8; n];
        let got = read_full(&mut f.file, &mut raw);
        raw.truncate(got);
        if !f.text { return Some(raw); }
        let mut out = Vec::with_capacity(got);
        let mut i = 0;
        while i < raw.len() {
            let c = raw[i];
            if c == 0x1a { f.ctrlz = true; let back = (raw.len() - i) as i64; let _ = f.file.seek(SeekFrom::Current(-back)); break; }
            if c == b'\r' {
                if i + 1 < raw.len() {
                    if raw[i + 1] == b'\n' { out.push(b'\n'); i += 2; continue; }
                } else {
                    // CR at the end of the buffer: peek one byte
                    let mut one = [0u8; 1];
                    if read_full(&mut f.file, &mut one) == 1 {
                        if one[0] == b'\n' { out.push(b'\n'); i += 1; continue; }
                        let _ = f.file.seek(SeekFrom::Current(-1));
                    }
                }
            }
            out.push(c);
            i += 1;
        }
        Some(out)
    }

    /// _read(fd, buf, n) into game memory: count or -1.
    pub fn read(&mut self, mem: &mut Mem, fd: u32, buf: u32, n: u32) -> i32 {
        match self.read_fd(fd, n as usize) {
            Some(b) => { if !b.is_empty() && !mem.write_bytes(buf, &b) { return -1; } b.len() as i32 }
            None => -1,
        }
    }

    /// _lseek: new position or -1.
    pub fn lseek(&mut self, fd: u32, off: i32, origin: u32) -> i32 {
        let Some(f) = self.fd(fd) else { return -1 };
        let to = match origin { 0 => SeekFrom::Start(off.max(0) as u64), 1 => SeekFrom::Current(off as i64), 2 => SeekFrom::End(off as i64), _ => return -1 };
        if origin == 0 && off < 0 { return -1; }
        f.ctrlz = false;
        f.file.seek(to).map(|p| p as i32).unwrap_or(-1)
    }

    pub fn close(&mut self, fd: u32) -> i32 {
        if fd < 3 || self.fd(fd).is_none() { return -1; }
        let f = self.fds[fd as usize].take().unwrap();
        match f.whole {
            Some(w) => { let name = w.path.clone(); if w.finish(f.file) { 0 } else { eprintln!("files: {} could not be written; the old file stays", name.display()); -1 } }
            None => 0,
        }
    }

    pub fn filelength(&mut self, fd: u32) -> i32 {
        let Some(f) = self.fd(fd) else { return -1 };
        f.file.metadata().map(|m| m.len() as i32).unwrap_or(-1)
    }

    pub fn write_fd(&mut self, fd: u32, data: &[u8]) -> i32 {
        let Some(f) = self.fd(fd) else { return -1 };
        if f.append { let _ = f.file.seek(SeekFrom::End(0)); }
        let bytes: Vec<u8> = if f.text { data.iter().flat_map(|&c| if c == b'\n' { vec![b'\r', b'\n'] } else { vec![c] }).collect() } else { data.to_vec() };
        if f.file.write_all(&bytes).is_err() { if let Some(w) = &mut f.whole { w.failed = true; } return -1; }
        data.len() as i32
    }

    /// _chdir (0x46e0d0): `C:\tb[\...]` (the registry's virtual install path, registry.rs) or a path relative to the
    /// working directory; the folder must exist. 0 or -1.
    pub fn chdir(&mut self, name: &str) -> i32 {
        let virt = crate::registry::INSTALL_PATH;
        let rest = if name.len() >= virt.len() && name[..virt.len()].eq_ignore_ascii_case(virt) && name[virt.len()..].chars().next().map(|c| c == '\\' || c == '/').unwrap_or(true) {
            Some(&name[virt.len()..])
        } else if name.as_bytes().get(1) == Some(&b':') || name.starts_with('\\') { return -1 } else { None };
        let mut comps: Vec<String> = if rest.is_some() { Vec::new() } else { self.cwd.clone() };
        for c in rest.unwrap_or(name).split(['\\', '/']).filter(|c| !c.is_empty() && *c != ".") {
            if c == ".." { if comps.pop().is_none() { return -1; } } else { comps.push(c.to_string()); }
        }
        if !find_ci(&self.roots.install, &comps).map(|p| p.is_dir()).unwrap_or(false) { return -1; }
        self.cwd = comps;
        0
    }

    /// The working directory as the game sees it: the registry's virtual install path plus the components below it
    /// (`C:\tb\bin` at start, as the capture's process).
    pub fn cwd_windows(&self) -> String {
        let mut p = crate::registry::INSTALL_PATH.to_string();
        for c in &self.cwd { p.push('\\'); p.push_str(c); }
        p
    }

    // ---- streams

    fn iob(i: usize) -> u32 { IOB + FILE_SIZE * i as u32 }
    fn stream_index(fp: u32) -> Option<usize> {
        let i = fp.checked_sub(IOB)? / FILE_SIZE;
        ((i as usize) < IOB_ENTRIES && fp == Self::iob(i as usize)).then_some(i as usize)
    }
    fn sync_flag(&self, mem: &mut Mem, i: usize) {
        let (flag, fd) = self.streams[i].as_ref().map(|s| (s.flag, s.fd)).unwrap_or((0, 0));
        // host writes: no harness hooks (not game stores)
        mem.write_bytes(Self::iob(i) + 0xc, &flag.to_le_bytes());
        mem.write_bytes(Self::iob(i) + 0x10, &fd.to_le_bytes());
    }

    /// fopen: FILE* or 0.
    pub fn fopen(&mut self, mem: &mut Mem, name: &str, mode: &str) -> u32 {
        let Some(i) = (3..IOB_ENTRIES).find(|&i| self.streams[i].is_none()) else { return 0 };
        let m = mode.as_bytes();
        let (base, plus) = (m.first().copied().unwrap_or(b'r'), mode.contains('+'));
        let mut flags = match base { b'r' => if plus { 2 } else { 0 }, b'w' => (if plus { 2 } else { 1 }) | 0x100 | 0x200, b'a' => (if plus { 2 } else { 1 }) | 0x100 | 8, _ => return 0 };
        if mode.contains('b') { flags |= 0x8000; }
        let fd = self.open(name, flags);
        if fd < 0 { return 0; }
        let (read, write) = (base == b'r' || plus, base != b'r' || plus);
        let flag = if plus { IORW } else if read { IOREAD } else { IOWRT };
        self.streams[i] = Some(Stream { fd: fd as u32, text: flags & 0x8000 == 0, read, write, flag, buf: Vec::new(), pos: 0 });
        self.sync_flag(mem, i);
        Self::iob(i)
    }

    pub fn fclose(&mut self, mem: &mut Mem, fp: u32) -> i32 {
        let Some(i) = Self::stream_index(fp) else { return -1 };
        let Some(s) = self.streams[i].take() else { return -1 };
        let r = self.close(s.fd);
        self.sync_flag(mem, i);
        if r < 0 { -1 } else { 0 }
    }

    /// Next bytes of a read stream (refills its 4 KB buffer by `_read`); empty at the end, which sets the EOF bit.
    fn stream_fill(&mut self, i: usize) -> bool {
        let fd = self.streams[i].as_ref().unwrap().fd;
        let b = self.read_fd(fd, BUFSIZ).unwrap_or_default();
        let s = self.streams[i].as_mut().unwrap();
        if b.is_empty() { s.flag |= IOEOF; return false; }
        s.buf = b; s.pos = 0;
        true
    }

    pub fn fread(&mut self, mem: &mut Mem, buf: u32, size: u32, count: u32, fp: u32) -> u32 {
        let Some(i) = Self::stream_index(fp) else { return 0 };
        if self.streams[i].as_ref().map(|s| !s.read) != Some(false) || size == 0 || count == 0 { return 0; }
        let total = size as usize * count as usize;
        let mut out = Vec::with_capacity(total);
        while out.len() < total {
            let s = self.streams[i].as_mut().unwrap();
            if s.pos < s.buf.len() {
                let k = (s.buf.len() - s.pos).min(total - out.len());
                out.extend_from_slice(&s.buf[s.pos..s.pos + k]); s.pos += k;
            } else if !self.stream_fill(i) { break; }
        }
        if !out.is_empty() { mem.write_bytes(buf, &out); }
        self.sync_flag(mem, i);
        (out.len() / size as usize) as u32
    }

    pub fn fgets(&mut self, mem: &mut Mem, buf: u32, n: i32, fp: u32) -> u32 {
        let Some(i) = Self::stream_index(fp) else { return 0 };
        if self.streams[i].is_none() || n <= 0 { return 0; }
        let mut out = Vec::new();
        while (out.len() as i32) < n - 1 {
            let s = self.streams[i].as_mut().unwrap();
            if s.pos < s.buf.len() {
                let c = s.buf[s.pos]; s.pos += 1; out.push(c);
                if c == b'\n' { break; }
            } else if !self.stream_fill(i) { break; }
        }
        self.sync_flag(mem, i);
        if out.is_empty() { return 0; }
        out.push(0);
        mem.write_bytes(buf, &out);
        buf
    }

    pub fn fwrite(&mut self, mem: &mut Mem, buf: u32, size: u32, count: u32, fp: u32) -> u32 {
        let Some(i) = Self::stream_index(fp) else { return 0 };
        let Some(s) = self.streams[i].as_ref() else { return 0 };
        if !s.write || size == 0 || count == 0 { return 0; }
        let fd = s.fd;
        let Some(data) = mem.read_bytes(buf, size as usize * count as usize) else { return 0 };
        if self.write_fd(fd, &data) < 0 { return 0; }
        count
    }

    pub fn rewind(&mut self, mem: &mut Mem, fp: u32) {
        let Some(i) = Self::stream_index(fp) else { return };
        let Some(fd) = self.streams[i].as_ref().map(|s| s.fd) else { return };
        self.lseek(fd, 0, 0);
        let s = self.streams[i].as_mut().unwrap();
        s.buf.clear(); s.pos = 0; s.flag &= !(IOEOF | 0x20);
        self.sync_flag(mem, i);
    }

    pub fn fileno(&self, fp: u32) -> i32 {
        Self::stream_index(fp).and_then(|i| self.streams[i].as_ref()).map(|s| s.fd as i32).unwrap_or(-1)
    }

    /// DeleteFileA: only a file in the write root (the run's own copies and saves); the install is never touched (a
    /// file that exists only there reports failure). Win32 result: non-zero on success.
    pub fn delete(&mut self, name: &str) -> u32 {
        let (Some(p), Some(w)) = (self.resolve(name), self.roots.write_root.as_ref()) else { return 0 };
        if !p.starts_with(w) { return 0; }
        std::fs::remove_file(&p).is_ok() as u32
    }

    pub fn rename(&mut self, old: &str, new: &str) -> i32 {
        let (Some(src), Some(dst)) = (self.resolve(old), self.create_path(new)) else { return -1 };
        if dst.exists() { return -1; }   // MoveFileA does not replace
        if std::fs::rename(&src, &dst).is_err() { return -1; }
        0
    }

    /// Text and binary of an open stream (for tests and logs).
    pub fn stream_is_text(&self, fp: u32) -> Option<bool> { Self::stream_index(fp).and_then(|i| self.streams[i].as_ref()).map(|s| s.text) }
}

fn read_full(f: &mut File, buf: &mut [u8]) -> usize {
    let mut got = 0;
    while got < buf.len() {
        match f.read(&mut buf[got..]) { Ok(0) => break, Ok(k) => got += k, Err(_) => break }
    }
    got
}

/// The calls of a game step through loadio, logged in the capture's call-log format (one line per trait call).
pub fn log_str(mem: &Mem, p: u32) -> String {
    if p == 0 { return "NULL".into(); }
    format!("{:?}", String::from_utf8_lossy(&mem.cstr_bytes(p)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempdir::Dir, LoadIo, Mem) {
        let d = tempdir::Dir::new();
        std::fs::create_dir_all(d.0.join("inst/bin")).unwrap();
        std::fs::create_dir_all(d.0.join("inst/Track")).unwrap();
        std::fs::create_dir_all(d.0.join("disc/Datas/BZE")).unwrap();
        std::fs::write(d.0.join("inst/bin/config.pc"), b"0123456789").unwrap();
        std::fs::write(d.0.join("inst/Track/Track2.xa"), vec![7u8; 5000]).unwrap();
        std::fs::write(d.0.join("disc/Datas/BZE/CCINTRO.BZE"), b"pack").unwrap();
        std::fs::write(d.0.join("inst/bin/text.txt"), b"a\r\nb\r\r\nc\x1azz").unwrap();
        let io = LoadIo::new(Roots { install: d.0.join("inst"), disc: Some(d.0.join("disc")), write_root: Some(d.0.join("w")) });
        let mut mem = Mem::default();
        mem.add(0x400000, vec![0; 0x240000]);
        (d, io, mem)
    }

    mod tempdir {
        pub struct Dir(pub std::path::PathBuf);
        impl Dir {
            pub fn new() -> Dir {
                static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let p = std::env::temp_dir().join(format!("loadio-test-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
                let _ = std::fs::remove_dir_all(&p);
                std::fs::create_dir_all(&p).unwrap();
                Dir(p)
            }
        }
        impl Drop for Dir { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    }

    #[test]
    fn paths_fds_and_failures() {
        let (_d, mut io, mut mem) = setup();
        assert_eq!(io.open("..\\BZE\\CCINTRO.BZE", 0x8000), -1);            // not in the install folder
        assert_eq!(io.open("t:\\Datas\\BZE\\ccintro.bze", 0x8000), 3);       // disc, any case
        assert_eq!(io.open("..\\track\\Track2.xa", 0x8000), 4);
        assert_eq!(io.open("C:\\windows\\system32\\3dfxvgl.dll", 0x8000), -1);
        assert_eq!(io.close(3), 0);
        assert_eq!(io.open("..\\bin\\config.pc", 0x8000), 3);                // lowest free
        assert_eq!(io.filelength(4), 5000);
        assert_eq!(io.lseek(3, 4, 0), 4);
        assert_eq!(io.read(&mut mem, 3, 0x500000, 100), 6);
        assert_eq!(mem.read_bytes(0x500000, 6).unwrap(), b"456789");
        assert_eq!(io.read(&mut mem, 3, 0x500000, 100), 0);
        assert_eq!(io.read(&mut mem, 9, 0x500000, 1), -1);
        assert_eq!(io.close(9), -1);
    }

    #[test]
    fn chdir_moves_relative_paths() {
        let (_d, mut io, _mem) = setup();
        assert_eq!(io.chdir("C:\\tb\\bin"), 0);
        assert_eq!(io.open("config.pc", 0x8000), 3);
        assert_eq!(io.chdir("C:\\tb"), 0);
        assert_eq!(io.open("bin\\config.pc", 0x8000), 4);
        assert_eq!(io.cwd_windows(), "C:\\tb");
        assert_eq!(io.chdir("D:\\elsewhere"), -1);
        assert_eq!(io.chdir("C:\\tb\\missing"), -1);
    }

    #[test]
    fn text_mode_read() {
        let (_d, mut io, _mem) = setup();
        let fd = io.open("text.txt", 0) as u32;                               // O_TEXT by _fmode 0
        assert_eq!(io.read_fd(fd, 100).unwrap(), b"a\nb\r\nc");                // CR CR LF -> CR LF; stops at ^Z
        assert_eq!(io.read_fd(fd, 100).unwrap(), b"");
        let fd2 = io.open("text.txt", 0) as u32;
        assert_eq!(io.read_fd(fd2, 2).unwrap(), b"a\n");                       // CR at the buffer end peeks the LF
        assert_eq!(io.read_fd(fd2, 1).unwrap(), b"b");
    }

    #[test]
    fn a_save_is_written_whole_or_not_at_all() {
        let (d, mut io, mut mem) = setup();
        let sv = d.0.join("w/bin/Savegame0.dat"); let new = d.0.join("w/bin/Savegame0.dat.new");
        let mut save = |io: &mut LoadIo, mem: &mut Mem, text: &[u8]| { let fp = io.fopen(mem, "Savegame0.dat", "w+b"); assert_ne!(fp, 0); mem.write_bytes(0x500000, text); (io.fwrite(mem, 0x500000, text.len() as u32, 1, fp), fp) };
        let (n, fp) = save(&mut io, &mut mem, b"first");
        assert!(n == 1 && !sv.exists(), "nothing in its place before the close");
        assert_eq!(io.fclose(&mut mem, fp), 0);
        assert!(std::fs::read(&sv).unwrap() == b"first" && !new.exists());
        // the program ends in the middle of a save
        let (_, _) = save(&mut io, &mut mem, b"sec"); assert_eq!(std::fs::read(&sv).unwrap(), b"first");
        drop(io); assert!(std::fs::read(&sv).unwrap() == b"first" && !new.exists());
        let mut io = LoadIo::new(Roots { install: d.0.join("inst"), disc: None, write_root: Some(d.0.join("w")) });
        // a full disk
        #[cfg(target_os = "linux")] {
            let fp = io.fopen(&mut mem, "Savegame0.dat", "w+b"); let fd = io.fileno(fp) as usize;
            io.fds[fd].as_mut().unwrap().file = OpenOptions::new().write(true).open("/dev/full").unwrap();
            assert_eq!(io.fwrite(&mut mem, 0x500000, 5, 1, fp), 0); assert_eq!(io.fclose(&mut mem, fp), -1);
            assert!(std::fs::read(&sv).unwrap() == b"first" && !new.exists());
        }
        // written again, and read back through the game's calls
        let (_, fp) = save(&mut io, &mut mem, b"third"); assert_eq!(io.fclose(&mut mem, fp), 0);
        let fp = io.fopen(&mut mem, "Savegame0.dat", "rb"); assert_eq!(io.fread(&mut mem, 0x500100, 1, 9, fp), 5);
        assert_eq!(mem.read_bytes(0x500100, 5).unwrap(), b"third"); io.fclose(&mut mem, fp);
        // a write-protected file is refused, as before
        let mut p = std::fs::metadata(&sv).unwrap().permissions(); p.set_readonly(true); std::fs::set_permissions(&sv, p).unwrap();
        assert_eq!(io.fopen(&mut mem, "Savegame0.dat", "w+b"), 0); assert_eq!(std::fs::read(&sv).unwrap(), b"third");
    }

    #[test]
    fn streams_iob_eof_and_writes() {
        let (d, mut io, mut mem) = setup();
        let fp = io.fopen(&mut mem, "..\\bin\\config.pc", "wb+");
        assert_eq!(fp, IOB + 0x60);                                            // _iob[3], as the capture
        mem.write_bytes(0x500000, b"cfg");
        assert_eq!(io.fwrite(&mut mem, 0x500000, 3, 1, fp), 1);
        assert_eq!(io.fclose(&mut mem, fp), 0);
        assert_eq!(std::fs::read(d.0.join("w/bin/config.pc")).unwrap(), b"cfg");      // write root
        assert_eq!(std::fs::read(d.0.join("inst/bin/config.pc")).unwrap(), b"0123456789");  // user's file untouched
        let fp = io.fopen(&mut mem, "text.txt", "r");
        assert_eq!(io.stream_is_text(fp), Some(true));
        assert_eq!(io.fgets(&mut mem, 0x500000, 80, fp), 0x500000);
        assert_eq!(mem.read_bytes(0x500000, 3).unwrap(), b"a\n\0");
        assert_eq!(mem.u32(fp + 0xc) & IOEOF, 0);
        io.fgets(&mut mem, 0x500000, 80, fp);
        assert_eq!(io.fgets(&mut mem, 0x500000, 80, fp), 0x500000);            // "c" then the end
        assert_eq!(mem.u32(fp + 0xc) & IOEOF, IOEOF);                          // feof as the game reads it
        assert_eq!(io.fgets(&mut mem, 0x500000, 80, fp), 0);
        io.rewind(&mut mem, fp);
        assert_eq!(mem.u32(fp + 0xc) & IOEOF, 0);
        assert_eq!(io.fread(&mut mem, 0x500000, 1, 100, fp), 6);
        assert_eq!(io.fileno(fp), 3);
        assert_eq!(io.fopen(&mut mem, "missing.txt", "r"), 0);
    }
}
