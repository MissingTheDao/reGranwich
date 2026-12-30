//! The game's memory image from game-data.bin, the file the build writes from the player's own exe (regranwich-import, gamedata.rs: the format): the original
//! program's tables and start values at their addresses, uninitialised parts zero, and its menu texts. The original program itself is never opened, and none of
//! its machine code is here: an access to its place counts as unmapped. Also the writable part (the state dumps' region, as the capture's tbtrace walks it).

use crate::strings::Strings;
use sim::mem::Mem;
use std::path::{Path, PathBuf};

pub struct Image { pub base: u32, pub size: u32, pub writable: Vec<(u32, u32)> }
/// the original's image: where it starts, how long it is, and its .data section with the uninitialised rest (Europe 1.0.3.0)
const BASE: u32 = 0x400000;
const SIZE: u32 = 0x244000;
const DATA: (u32, u32) = (0x484000, 0x1b949c);

/// beside the program and nowhere else; the harness, whose program lies in cargo's folder, names its own (REGRANWICH_GAME_DATA)
pub fn place() -> PathBuf { std::env::var_os("REGRANWICH_GAME_DATA").map(PathBuf::from).unwrap_or_else(|| std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join("game-data.bin"))).unwrap_or_else(|| "game-data.bin".into())) }

static USA: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// is the loaded data file the USA program's? Known after `load`
pub fn usa() -> bool { USA.load(std::sync::atomic::Ordering::Relaxed) }
fn is_usa(d: &[u8]) -> bool { d.get(12..15) == Some(b"us-") }

/// The file's areas into `mem`, its texts, and what the image is. An error is one line for the player.
pub fn load(mem: &mut Mem, file: &Path) -> Result<(Image, Strings), String> {
    let d = std::fs::read(file).map_err(|e| format!("{} cannot be read ({e}). Start reGranwich's launcher: it makes the file again.", file.display()))?;
    USA.store(is_usa(&d), std::sync::atomic::Ordering::Relaxed);
    map(mem, &d).map_err(|e| format!("{} is damaged ({e}). Start reGranwich's launcher: it makes the file again.", file.display()))
}
fn map(mem: &mut Mem, d: &[u8]) -> Result<(Image, Strings), String> {
    let r32 = |o: usize| d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or("too short");
    let end = d.len().checked_sub(8).ok_or("too short")?;
    if !d.starts_with(b"PORTDATA") { return Err("not a data file".into()); }
    if r32(8)? != 1 { return Err("another format".into()); }
    if d[..end].iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3)).to_le_bytes() != d[end..] { return Err("wrong checksum".into()); }
    let n = r32(60)? as usize; let mut at = 64 + 16 * n; let mut strings = Strings::default(); let mut parts: Vec<(u32, Vec<u8>)> = Vec::new();
    for i in 0..n {
        let h = 64 + 16 * i; let (kind, to, stored, full) = (r32(h)?, r32(h + 4)?, r32(h + 8)? as usize, r32(h + 12)? as usize);
        let b = d.get(at..at + stored).filter(|_| at + stored <= end).ok_or("too short")?; at += stored;
        match kind {
            0 if stored <= full && to >= BASE && to as u64 + full as u64 <= (BASE + SIZE) as u64 => { let mut v = b.to_vec(); v.resize((full + 0xfff) & !0xfff, 0); parts.push((to, v)); }
            1 => { let mut o = at - stored; while o < at { let (k, l) = (r32(o)?, r32(o + 4)? as usize); strings.table.insert(k, d.get(o + 8..o + 8 + l).filter(|_| o + 8 + l <= at).ok_or("bad texts")?.to_vec()); o += 8 + l; } }
            _ => return Err("unknown part".into()),
        }
    }
    if !parts.iter().any(|p| p.0 == DATA.0 && p.1.len() >= DATA.1 as usize) || strings.table.is_empty() { return Err("a part is missing".into()); }
    // neighbours as one region, as they lie in the original's memory
    parts.sort_by_key(|p| p.0); let mut whole: Vec<(u32, Vec<u8>)> = Vec::new();
    for (a, v) in parts { match whole.last_mut() { Some((b, w)) if *b + w.len() as u32 == a => w.extend(v), _ => whole.push((a, v)) } }
    for (a, v) in whole { mem.add(a, v); }
    Ok((Image { base: BASE, size: SIZE, writable: vec![DATA] }, strings))
}

/// The capture's state dump format (tbtrace: "A2MS" v1, region count, {addr, len, bytes} per writable section).
pub fn state_dump(mem: &Mem, img: &Image) -> Vec<u8> {
    let mut out = b"A2MS".to_vec();
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(img.writable.len() as u32).to_le_bytes());
    for &(a, n) in &img.writable {
        out.extend_from_slice(&a.to_le_bytes());
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&mem.read_bytes(a, n as usize).unwrap_or_else(|| vec![0; n as usize]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    // how the port read the original program itself until 2026-12-26, kept for the comparison
    fn r16(d: &[u8], o: usize) -> Result<u32, String> { d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32).ok_or("short PE".into()) }
    fn r32(d: &[u8], o: usize) -> Result<u32, String> { d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or("short PE".into()) }

    /// Maps `exe` into `mem`.
    fn map_exe(mem: &mut Mem, exe: &[u8]) -> Result<Image, String> {
        let e = r32(exe, 0x3c)? as usize;
        if exe.get(e..e + 4) != Some(b"PE\0\0") { return Err("not a PE file".into()); }
        let nsec = r16(exe, e + 6)? as usize;
        let opt = r16(exe, e + 20)? as usize;
        let base = r32(exe, e + 24 + 28)?;
        let size = r32(exe, e + 24 + 56)?;
        let hdrs = r32(exe, e + 24 + 60)? as usize;
        let mut img = vec![0u8; size as usize];
        img[..hdrs.min(exe.len())].copy_from_slice(&exe[..hdrs.min(exe.len())]);
        let mut writable = Vec::new();
        for i in 0..nsec {
            let s = e + 24 + opt + 40 * i;
            let (vsize, va, rsize, raw, ch) = (r32(exe, s + 8)? as usize, r32(exe, s + 12)? as usize, r32(exe, s + 16)? as usize, r32(exe, s + 20)? as usize, r32(exe, s + 36)?);
            let n = rsize.min(vsize.max(rsize)).min(exe.len().saturating_sub(raw)).min(size as usize - va);
            img[va..va + n].copy_from_slice(&exe[raw..raw + n]);
            if ch & 0x8000_0000 != 0 { writable.push((base + va as u32, vsize as u32)); }
        }
        mem.add(base, img);
        Ok(Image { base, size, writable })
    }
    fn rd16(d: &[u8], o: usize) -> Option<u16> { d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]])) }
    fn rd32(d: &[u8], o: usize) -> Option<u32> { d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])) }
        /// Every RT_STRING entry of a PE file (all languages merged; the first language wins per bundle).
        fn from_pe(d: &[u8]) -> Option<Strings> {
            let e = rd32(d, 0x3c)? as usize;
            let nsec = rd16(d, e + 6)? as usize;
            let opt = rd16(d, e + 20)? as usize;
            let magic = rd16(d, e + 24)?;
            let dd = e + 24 + if magic == 0x20b { 112 } else { 96 };
            let rsrc_rva = rd32(d, dd + 2 * 8)? as usize;
            let secs: Vec<(usize, usize, usize)> = (0..nsec).filter_map(|i| {
                let s = e + 24 + opt + 40 * i;
                Some((rd32(d, s + 12)? as usize, rd32(d, s + 16)? as usize, rd32(d, s + 20)? as usize))
            }).collect();
            let off = |rva: usize| secs.iter().find(|(va, size, _)| rva >= *va && rva < va + size).map(|(va, _, raw)| raw + rva - va);
            let root = off(rsrc_rva)?;
            let entries = |dir: usize| -> Vec<(u32, u32)> {
                let n = rd16(d, dir + 12).unwrap_or(0) as usize + rd16(d, dir + 14).unwrap_or(0) as usize;
                (0..n).filter_map(|k| Some((rd32(d, dir + 16 + 8 * k)?, rd32(d, dir + 20 + 8 * k)?))).collect()
            };
            let mut out = Strings::default();
            for (ty, sub) in entries(root) {
                if ty != 6 || sub & 0x8000_0000 == 0 { continue; }
                for (bundle, sub2) in entries(root + (sub & 0x7fff_ffff) as usize) {
                    if sub2 & 0x8000_0000 == 0 { continue; }
                    let Some(&(_, data)) = entries(root + (sub2 & 0x7fff_ffff) as usize).first() else { continue };
                    if data & 0x8000_0000 != 0 { continue; }
                    let de = root + data as usize;
                    let (rva, size) = (rd32(d, de)? as usize, rd32(d, de + 4)? as usize);
                    let Some(mut p) = off(rva) else { continue };
                    let end = p + size;
                    for k in 0..16u32 {
                        let Some(n) = rd16(d, p) else { break };
                        p += 2;
                        if n > 0 {
                            let s: Vec<u8> = (0..n as usize).map(|j| { let c = rd16(d, p + 2 * j).unwrap_or(0x3f); if c < 0x100 { c as u8 } else { b'?' } }).collect();
                            out.table.entry((bundle - 1) * 16 + k).or_insert(s);
                        }
                        p += 2 * n as usize;
                        if p > end { break; }
                    }
                }
            }
            Some(out)
        }

    /// With REGRANWICH_EXE: byte for byte the memory the exe itself gave, outside its header, code and resources, which are not there; the same texts; and the
    /// writable part is the capture's state dump layout (m1ref9).
    #[test]
    fn as_from_the_exe() {
        let Ok(p) = std::env::var("REGRANWICH_EXE") else { return }; let exe = std::fs::read(p).unwrap();
        let (mut a, mut b) = (Mem::default(), Mem::default()); let old = map_exe(&mut a, &exe).unwrap(); let file = regranwich_import::gamedata::from_exe(&exe).unwrap(); let (new, texts) = map(&mut b, &file).unwrap();
        assert_eq!((old.base, old.size, &old.writable), (new.base, new.size, &new.writable));
        let (lo, hi) = (0x481000u32, 0x63e000); let (x, y) = (a.read_bytes(lo, (hi - lo) as usize).unwrap(), b.read_bytes(lo, (hi - lo) as usize).unwrap()); assert!(x == y); println!("{} bytes equal", x.len());
        assert!(b.read_bytes(lo - 1, 1).is_none() && b.read_bytes(BASE, 1).is_none() && b.read_bytes(hi, 1).is_none());
        let t = from_pe(&exe).unwrap(); assert!(t.table == texts.table && !t.table.is_empty()); println!("{} texts equal", t.table.len());
        let code = &exe[0x1000..0x80000]; let n = code.chunks(32).filter(|c| c.iter().filter(|b| **b != 0).count() > 24 && file.windows(32).any(|w| w == *c)).count(); assert_eq!(n, 0, "code in the file");
        if let Ok(cap) = std::env::var("REGRANWICH_STATE_REF") {
            let d = std::fs::read(cap).unwrap(); let r = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap()); let (mut o, mut layout) = (12usize, Vec::new());
            for _ in 0..r(8) { layout.push((r(o), r(o + 4))); o += 8 + r(o + 4) as usize; }
            assert_eq!(layout, new.writable);
        }
    }
    #[test]
    fn a_bad_file_is_one_line() {
        let mut m = Mem::default(); let why = |m: &mut Mem, d: &[u8]| map(m, d).err().unwrap();
        assert!(load(&mut m, Path::new("/nowhere/game-data.bin")).err().unwrap().contains("launcher"));
        assert_eq!(why(&mut m, b"x"), "too short"); assert_eq!(why(&mut m, &[0; 100]), "not a data file");
        let mut d = regranwich_import::gamedata::from_exe(&regranwich_import::gamedata::sample()).unwrap(); assert_eq!(why(&mut m, &d), "a part is missing", "another program's");
        d[70] ^= 1; assert_eq!(why(&mut m, &d), "wrong checksum"); d[8] = 2; assert_eq!(why(&mut m, &d), "another format");
    }
}
