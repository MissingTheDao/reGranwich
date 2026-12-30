//! game-data.bin: what the built game reads instead of the original program. It holds the program's tables and start values (.rdata, .data) and the menu
//! texts, never its machine code. It is written once from the player's own exe; the running game knows only this file (render/src/image.rs reads it).
//! Little endian: "PORTDATA", u32 format version, 16 bytes edition (zero padded), 32 bytes SHA-256 of the exe, u32 number of areas; per area u32 kind,
//! u32 address, u32 stored length, u32 full length (zeros after the stored bytes); then the areas' bytes in that order; last 8 bytes FNV-1a 64 of all before.
//! Kind 0: memory at the address. Kind 1: texts, each u32 number, u32 length, bytes (Windows-1252), sorted by number.
//! The format is shared with the sibling port, which writes kind 0 only.
use crate::{edition::Edition, sha256};
use std::fs;
use std::path::{Path, PathBuf};

pub const NAME: &str = "game-data.bin";
pub const VERSION: u32 = 1;
const MAGIC: &[u8; 8] = b"PORTDATA";
const HEAD: usize = 8 + 4 + 16 + 32 + 4;

fn le16(d: &[u8], o: usize) -> Result<usize, String> { d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(|| "the program file is cut off".into()) }
fn le32(d: &[u8], o: usize) -> Result<u32, String> { d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(|| "the program file is cut off".into()) }
fn fnv(d: &[u8]) -> u64 { d.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3)) }

struct Section { name: String, va: usize, full: usize, raw: usize, stored: usize, flags: u32 }
/// (image base, the resources' address, sections)
fn sections(d: &[u8]) -> Result<(u32, usize, Vec<Section>), String> {
    let e = le32(d, 0x3c)? as usize;
    if d.get(e..e + 4) != Some(b"PE\0\0") { return Err("not a program file".into()); }
    let (n, opt) = (le16(d, e + 6)?, le16(d, e + 20)?); let mut v = Vec::new();
    for i in 0..n {
        let s = e + 24 + opt + 40 * i; let name = d.get(s..s + 8).ok_or("the program file is cut off")?;
        let (full, size) = (le32(d, s + 8)? as usize, le32(d, s + 16)? as usize);
        v.push(Section { name: String::from_utf8_lossy(name).trim_end_matches('\0').into(), va: le32(d, s + 12)? as usize, full: full.max(size), raw: le32(d, s + 20)? as usize, stored: size, flags: le32(d, s + 36)? });
    }
    Ok((le32(d, e + 24 + 28)?, le32(d, e + 24 + 96 + 16)? as usize, v))
}

/// every text of the string resources (RT_STRING), by number
fn texts(d: &[u8], at: usize, secs: &[Section]) -> Result<Vec<(u32, Vec<u8>)>, String> {
    let off = |rva: usize| secs.iter().find(|s| rva >= s.va && rva < s.va + s.stored).map(|s| s.raw + rva - s.va).ok_or_else(|| "the program has no texts".to_string());
    let root = off(at)?; let sub = |x: u32| (x & 0x8000_0000 != 0).then_some(root + (x & 0x7fff_ffff) as usize);
    let entries = |dir: usize| -> Result<Vec<(u32, u32)>, String> { (0..le16(d, dir + 12)? + le16(d, dir + 14)?).map(|k| Ok((le32(d, dir + 16 + 8 * k)?, le32(d, dir + 20 + 8 * k)?))).collect() };
    let mut out = Vec::new();
    for (_, types) in entries(root)?.into_iter().filter(|e| e.0 == 6) {
        let Some(types) = sub(types) else { continue };
        for (bundle, languages) in entries(types)? {
            let Some(&(_, leaf)) = sub(languages).map(&entries).transpose()?.as_deref().and_then(<[_]>::first) else { continue };
            let (mut p, size) = (off(le32(d, root + leaf as usize)? as usize)?, le32(d, root + leaf as usize + 4)? as usize); let end = p + size;
            for k in 0..16 {
                if p >= end { break; }
                let n = le16(d, p)?; p += 2;
                if n > 0 { out.push(((bundle - 1) * 16 + k, (0..n).map(|j| Ok(u8::try_from(le16(d, p + 2 * j)?).unwrap_or(b'?'))).collect::<Result<_, String>>()?)); }
                p += 2 * n;
            }
        }
    }
    out.sort(); Ok(out)
}

/// The file's bytes from the original program's bytes. No area is ever taken from a section that holds machine code.
pub fn from_exe(d: &[u8]) -> Result<Vec<u8>, String> {
    let mut sha = sha256::Sha256::new(); sha.update(d); let sha = sha.finish(); let edition = Edition::of(&sha256::hex(&sha));
    let (base, rsrc, secs) = sections(d)?; let mut areas: Vec<(u32, u32, u32, Vec<u8>)> = Vec::new();
    for name in [".rdata", ".data"] {
        let s = secs.iter().find(|s| s.name == name).ok_or_else(|| format!("the program has no {name}"))?;
        if s.flags & 0x2000_0020 != 0 { return Err(format!("{name} holds machine code")); }
        let mut b = d.get(s.raw..s.raw + s.stored).ok_or("the program file is cut off")?.to_vec(); if edition == Edition::Usa { crate::edition::settle(base + s.va as u32, &mut b)?; }
        areas.push((0, base + s.va as u32, s.full as u32, b));
    }
    let mut t = Vec::new(); for (n, s) in texts(d, rsrc, &secs)? { t.extend(n.to_le_bytes()); t.extend((s.len() as u32).to_le_bytes()); t.extend(s); }
    if t.is_empty() { return Err("the program has no texts".into()); }
    areas.push((1, 0, t.len() as u32, t));
    let mut out = MAGIC.to_vec(); out.extend(VERSION.to_le_bytes()); let mut e = [0; 16]; e[..edition.name().len()].copy_from_slice(edition.name().as_bytes()); out.extend(e); out.extend(sha);
    out.extend((areas.len() as u32).to_le_bytes());
    for (kind, at, full, b) in &areas { for v in [*kind, *at, b.len() as u32, *full] { out.extend(v.to_le_bytes()); } }
    for a in areas { out.extend(a.3); }
    out.extend(fnv(&out).to_le_bytes()); Ok(out)
}

/// is `game`/game-data.bin whole and of this version?
pub fn good(game: &Path) -> bool { fs::read(game.join(NAME)).is_ok_and(|d| whole(&d)) }
fn whole(d: &[u8]) -> bool { d.len() > HEAD + 8 && d.starts_with(MAGIC) && d[8..12] == VERSION.to_le_bytes() && fnv(&d[..d.len() - 8]).to_le_bytes() == d[d.len() - 8..] }

/// writes `game`/game-data.bin from the original program: a new file first, renamed when it is on the disk and reads back the same
pub fn write(exe: &Path, game: &Path) -> Result<PathBuf, String> {
    let d = from_exe(&fs::read(exe).map_err(|e| format!("{}: {e}", exe.display()))?)?; let to = game.join(NAME); let new = game.join(format!("{NAME}.new"));
    let put = || -> std::io::Result<()> { fs::create_dir_all(game)?; let mut f = fs::File::create(&new)?; std::io::Write::write_all(&mut f, &d)?; f.sync_all()?; drop(f);
        if fs::read(&new)? != d { return Err(std::io::Error::other("it does not read back as written")); } fs::rename(&new, &to) };
    put().map_err(|e| format!("{}: {e}", to.display()))?; Ok(to)
}

/// a small made-up program for tests, also the launcher's: code, two data sections, one text
#[doc(hidden)]
pub fn sample() -> Vec<u8> { made_up(0x4000_0040) }
fn made_up(rdata_flags: u32) -> Vec<u8> {
    let mut d = vec![0u8; 0x1000]; let mut p = |o: usize, v: &[u8]| d[o..o + v.len()].copy_from_slice(v); let w = |v: u32| v.to_le_bytes();
    p(0x3c, &w(0x80)); p(0x80, b"PE\0\0"); p(0x86, &4u16.to_le_bytes()); p(0x94, &0xe0u16.to_le_bytes()); p(0x98 + 28, &w(0x400000)); p(0x98 + 112, &w(0x5000));
    for (i, (n, va, full, raw, size, fl)) in [(".text", 0x1000, 0x100, 0x400, 0x200, 0x6000_0020), (".rdata", 0x2000, 0x10, 0x600, 0x200, rdata_flags), (".data", 0x3000, 0x1800, 0x800, 0x200, 0xc000_0040), (".rsrc", 0x5000, 0x100, 0xa00, 0x200, 0x4000_0040u32)].into_iter().enumerate() {
        let s = 0x178 + 40 * i; p(s, n.as_bytes()); for (k, v) in [(8, full), (12, va), (16, size), (20, raw), (36, fl)] { p(s + k, &w(v)); }
    }
    p(0x400, b"MACHINE CODE"); p(0x600, b"tables"); p(0x800, b"values");
    // type 6 -> bundle 3 -> language -> data
    p(0xa0e, &1u16.to_le_bytes()); p(0xa10, &w(6)); p(0xa14, &w(0x8000_0020)); p(0xa2e, &1u16.to_le_bytes()); p(0xa30, &w(3)); p(0xa34, &w(0x8000_0040)); p(0xa4e, &1u16.to_le_bytes()); p(0xa50, &w(0x409)); p(0xa54, &w(0x60)); p(0xa60, &w(0x5080)); p(0xa64, &w(8));
    p(0xa82, &2u16.to_le_bytes()); p(0xa84, &[b'H', 0, 0xe9, 0]); d
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn data_and_texts_but_no_code() {
        let f = from_exe(&made_up(0x4000_0040)).unwrap(); assert!(whole(&f)); let has = |t: &[u8]| f.windows(t.len()).any(|w| w == t);
        assert!(has(b"tables") && has(b"values") && !has(b"MACHINE"));
        let areas: Vec<u32> = f[HEAD - 4..HEAD + 48].chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
        assert_eq!(areas, [3, 0, 0x402000, 0x200, 0x200, 0, 0x403000, 0x200, 0x1800, 1, 0, 10, 10]);
        assert_eq!(f[f.len() - 18..f.len() - 8], [33, 0, 0, 0, 2, 0, 0, 0, b'H', 0xe9]);
        assert!(from_exe(&made_up(0x6000_0020)).unwrap_err().contains("machine code")); assert!(from_exe(b"MZ").is_err() && from_exe(&made_up(0x4000_0040)[..0x700]).is_err());
    }
    #[test]
    fn damage_is_noticed() {
        let d = std::env::temp_dir().join(format!("rg-gamedata-{}", std::process::id())); fs::create_dir_all(&d).unwrap(); let exe = d.join("x.exe"); fs::write(&exe, made_up(0x4000_0040)).unwrap();
        assert!(!good(&d)); let to = write(&exe, &d).unwrap(); assert!(good(&d) && !d.join("game-data.bin.new").exists());
        let whole = fs::read(&to).unwrap(); for k in [0, 8, 70, 300, whole.len() - 1] { let mut b = whole.clone(); b[k] ^= 1; fs::write(&to, &b).unwrap(); assert!(!good(&d), "{k}"); }
        for n in [0, 5, 70, whole.len() - 1] { fs::write(&to, &whole[..n]).unwrap(); assert!(!good(&d), "{n}"); } write(&exe, &d).unwrap(); assert!(good(&d)); fs::remove_dir_all(d).unwrap();
    }
}
