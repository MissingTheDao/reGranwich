//! The game's list of saves (Savedata.dat: an entry count, five bytes of version text, 84 bytes an entry) for the page that loads one. The game's own reader
//! trusts the count; here a list that is not whole counts as none, and only entries whose save file has its full size are offered.
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Save { pub slot: u8, pub text: String, pub level: i32, pub two_players: bool }

const HEAD: usize = 9;
const ENTRY: usize = 84;
const SAVE: usize = 0x2b0;

pub fn list(dir: &Path) -> Vec<Save> {
    let Ok(d) = std::fs::read(dir.join("Savedata.dat")) else { return Vec::new() };
    let Some(n) = d.get(..4).map(|b| i32::from_le_bytes(b.try_into().unwrap())).filter(|n| (1..=255).contains(n)) else { return Vec::new() };
    if d.len() < HEAD + n as usize * ENTRY { return Vec::new(); }
    let mut v: Vec<Save> = d[HEAD..HEAD + n as usize * ENTRY].chunks(ENTRY).filter_map(|e| {
        let g = std::fs::read(dir.join(format!("Savegame{}.dat", e[0]))).ok().filter(|g| g.len() == SAVE)?;
        let text = e[1..0x4c].split(|b| *b == 0).next().unwrap_or(&[]).iter().map(|b| *b as char).collect();
        Some(Save { slot: e[0], text, level: i32::from_le_bytes(e[0x4c..0x50].try_into().unwrap()), two_players: g[0xa4] & 0x10 != 0 })
    }).collect();
    v.sort_by_key(|s| s.slot);
    v.dedup_by_key(|s| s.slot);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(slot: u8, text: &str, level: i32) -> Vec<u8> {
        let mut e = vec![0u8; ENTRY]; e[0] = slot; e[1..1 + text.len()].copy_from_slice(text.as_bytes()); e[0x4c..0x50].copy_from_slice(&level.to_le_bytes()); e
    }
    #[test]
    fn only_whole_saves_are_offered() {
        let d = std::env::temp_dir().join(format!("rg-saves-{}", std::process::id())); let _ = std::fs::remove_dir_all(&d); std::fs::create_dir_all(&d).unwrap();
        assert!(list(&d).is_empty(), "no list");
        let mut f = 3i32.to_le_bytes().to_vec(); f.extend(b"1.00\0");
        for e in [entry(1, "12/09/26, 07:45:54, 0%", 6), entry(0, "a", 4), entry(2, "b", 9)] { f.extend(e); }
        std::fs::write(d.join("Savedata.dat"), &f).unwrap();
        let mut g = vec![0u8; SAVE]; std::fs::write(d.join("Savegame1.dat"), &g).unwrap(); g[0xa4] = 0x10; std::fs::write(d.join("Savegame0.dat"), &g).unwrap();
        std::fs::write(d.join("Savegame2.dat"), &g[..300]).unwrap();
        let v = list(&d);
        assert_eq!(v.iter().map(|s| (s.slot, s.level, s.two_players)).collect::<Vec<_>>(), [(0, 4, true), (1, 6, false)], "slot 2 is cut short");
        assert_eq!(v[1].text, "12/09/26, 07:45:54, 0%");
        std::fs::write(d.join("Savedata.dat"), &f[..f.len() - 1]).unwrap(); assert!(list(&d).is_empty(), "a cut-off list");
        f[..4].copy_from_slice(&i32::MAX.to_le_bytes()); std::fs::write(d.join("Savedata.dat"), &f).unwrap(); assert!(list(&d).is_empty(), "a wild count");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
