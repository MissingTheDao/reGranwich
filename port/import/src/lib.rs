//! Import of the player's own disc: a disc image (.cue, .bin, .iso) or a folder / drive holding the disc's files. Every file the port needs is
//! copied and checked against the disc's list (disc_eu.tsv or disc_usa.tsv: path, size, SHA-256). The result has the two trees the port reads:
//!   <out>/disc/DATAS/...            as on the disc
//!   <out>/game/{data,track}         as the original's setup would have installed it (long names for seven pictures; config.pc is written by the game)
//! The original program (bblit2.exe) is in neither: `program` fetches it by itself, for the build. WKeyKill.dll is not taken at all, the port never loads it.
//! Everything goes to <out>.part first and is renamed when all of it is right.
pub mod edition;
pub mod gamedata;
pub mod iso;
pub mod sha256;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// path on the disc (upper case) TAB size TAB SHA-256
pub const LIST: &str = include_str!("disc_eu.tsv");
pub const LIST_USA: &str = include_str!("disc_usa.tsv");
pub const EXE: &str = "DATAS/BIN/BBLIT2.EXE";
/// the original's programs, which the two trees leave out
pub fn left_out(path: &str) -> bool { path.starts_with("DATAS/BIN/") }
/// the disc has two directories: one with these seven names shortened (what Linux may show, and the list uses), one with the long names (Windows and
/// our image reader); the setup installs the long ones (found by equal content, 2026-12-25)
const LONG: [(&str, &str); 7] = [("CON_000C.BMP", "ControlsD.bmp"), ("CON_000D.BMP", "ControlsLogo.bmp"), ("LAN_0017.BMP", "LanguageD.bmp"), ("LAN_0018.BMP", "LanguageLogo.bmp"),
    ("LOA_001C.BMP", "LoadGameD.bmp"), ("SOU_0029.BMP", "SoundLogo.bmp"), ("VID_0032.BMP", "VideoLogo.bmp")];
pub const MARK: &str = "unfinished-import.txt";

pub struct Row { pub path: String, pub size: u64, pub sha: String }
pub fn rows(list: &str) -> Vec<Row> {
    list.lines().filter(|l| !l.starts_with('#')).map(|l| { let f: Vec<&str> = l.split('\t').collect(); assert_eq!(f.len(), 3, "disc list: {l}"); Row { path: f[0].into(), size: f[1].parse().expect("size"), sha: f[2].into() } }).collect()
}

enum Source { Image(iso::Iso), Folder(HashMap<String, PathBuf>) }
impl Source {
    fn open(p: &Path) -> Result<Source, String> {
        if p.is_dir() {
            let mut m = HashMap::new(); let mut todo = vec![(p.to_path_buf(), String::new())];
            while let Some((d, name)) = todo.pop() {
                for e in fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))?.flatten() {
                    let n = format!("{name}{}", e.file_name().to_string_lossy().to_ascii_uppercase());
                    // only the game's own folder: a drive or folder may hold anything else
                    if e.path().is_dir() { if n == "DATAS" || n.starts_with("DATAS/") { todo.push((e.path(), n + "/")); } } else { m.insert(n, e.path()); }
                }
            }
            return Ok(Source::Folder(m));
        }
        iso::Iso::open(p).map(Source::Image).map_err(|e| format!("{} can't be read as a disc image: {e}", p.display()))
    }
    /// the name this source has `path` under: the list's own, or the long one
    fn name(&self, path: &str) -> Option<String> {
        let has = |p: &str| match self { Source::Image(i) => i.find(p).is_some_and(|e| !e.is_dir), Source::Folder(m) => m.contains_key(p) };
        if has(path) { return Some(path.into()); }
        let (dir, n) = path.rsplit_once('/')?;
        let l = format!("{dir}/{}", LONG.iter().find(|l| l.0 == n)?.1.to_ascii_uppercase()); has(&l).then_some(l)
    }
    fn size(&self, path: &str) -> Option<u64> {
        let path = &self.name(path)?;
        match self { Source::Image(i) => i.find(path).map(|e| e.size), Source::Folder(m) => m.get(path).and_then(|p| fs::metadata(p).ok()).map(|m| m.len()) }
    }
    /// the file's bytes to `out`, its SHA-256 back
    fn copy(&mut self, path: &str, out: &mut dyn Write) -> Result<String, String> {
        struct Tee<'a> { out: &'a mut dyn Write, sha: sha256::Sha256 }
        impl Write for Tee<'_> {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> { self.out.write_all(b)?; self.sha.update(b); Ok(b.len()) }
            fn flush(&mut self) -> std::io::Result<()> { self.out.flush() }
        }
        let path = &self.name(path).ok_or_else(|| format!("{path} is not on the disc"))?;
        let mut t = Tee { out, sha: sha256::Sha256::new() }; let bad = |e: std::io::Error| format!("{path}: {e}");
        match self {
            Source::Image(i) => { let e = i.find(path).ok_or("gone")?; let e = iso::IsoEntry { path: e.path.clone(), lba: e.lba, size: e.size, is_dir: false }; i.copy_to(&e, &mut t, &mut |_| {}).map_err(bad)?; }
            Source::Folder(m) => {
                let mut f = fs::File::open(&m[path]).map_err(bad)?; let mut b = vec![0u8; 1 << 20];
                loop { let n = f.read(&mut b).map_err(bad)?; if n == 0 { break; } t.write_all(&b[..n]).map_err(bad)?; }
            }
        }
        t.flush().map_err(bad)?; Ok(sha256::hex(&t.sha.finish()))
    }
}

/// where the setup puts a file of the disc's DATAS folder; None: it stays on the disc
pub fn installed(path: &str) -> Option<String> {
    let (dir, name) = path.strip_prefix("DATAS/")?.split_once('/')?;
    if name.contains('/') { return None; }
    match dir {
        "DATA" => Some(format!("data/{}", LONG.iter().find(|l| l.0 == name || l.1.eq_ignore_ascii_case(name)).map_or_else(|| name.to_ascii_lowercase(), |l| l.1.to_string()))),
        "TRACK" => Some(format!("track/{}", name.to_ascii_lowercase())),
        _ => None,
    }
}

fn some(v: &[String]) -> String { let mut s = v.iter().take(4).cloned().collect::<Vec<_>>().join(", "); if v.len() > 4 { s += &format!(" and {} more", v.len() - 4); } s }

/// what `import` copies
pub fn bytes(list: &str) -> u64 { rows(list).iter().filter(|r| !left_out(&r.path)).map(|r| r.size).sum() }

/// is it this disc at all? The program file says so before anything is copied
fn right_disc(src: &mut Source, rows: &[Row]) -> Result<(), String> {
    let exe = rows.iter().find(|r| r.path == EXE).ok_or("the disc list is empty")?;
    if src.size(EXE).is_none() && src.size("SYSTEM.CNF").is_some() { return Err("this is a PlayStation disc; the PC disc of Bugs Bunny & Taz: Time Busters is needed".into()); }
    if src.size(EXE).is_none() { return Err("this isn't the disc of Bugs Bunny & Taz: Time Busters (no Datas/bin/bblit2.exe on it)".into()); }
    if src.copy(EXE, &mut std::io::sink())? != exe.sha { return Err(format!("this is another edition of Bugs Bunny & Taz: Time Busters; the {} PC disc (version 1.0.3.0) is needed", if edition::Edition::of(&exe.sha) == edition::Edition::Usa { "American" } else { "European" })); }
    Ok(())
}

/// which of the known discs this is, by its program file
pub fn edition(from: &Path) -> Result<edition::Edition, String> {
    let mut src = Source::open(from)?; if src.size(EXE).is_none() { right_disc(&mut src, &rows(LIST))?; }
    let sha = src.copy(EXE, &mut std::io::sink())?;
    [edition::Edition::Europe, edition::Edition::Usa].into_iter().find(|e| rows(e.list()).iter().any(|r| r.path == EXE && r.sha == sha))
        .ok_or_else(|| "this is another edition of Bugs Bunny & Taz: Time Busters; the European or the American PC disc (version 1.0.3.0) is needed".into())
}

/// Only the original program, from the disc into the file `to`: a new file first, renamed when it is right.
pub fn program(from: &Path, to: &Path, list: &str) -> Result<(), String> {
    let rows = rows(list); let mut src = Source::open(from)?; right_disc(&mut src, &rows)?;
    let io = |e: std::io::Error| format!("{}: {e}", to.display()); let new = PathBuf::from(format!("{}.new", to.display()));
    if let Some(d) = to.parent() { fs::create_dir_all(d).map_err(io)?; }
    let mut f = fs::File::create(&new).map_err(io)?; let sha = src.copy(EXE, &mut f)?; f.sync_all().map_err(io)?; drop(f);
    if rows.iter().any(|r| r.path == EXE && r.sha == sha) { fs::rename(&new, to).map_err(io) } else { let _ = fs::remove_file(&new); Err("the disc has read errors".into()) }
}

/// Imports `from` into the new folder `out`. `progress(done, all)` in bytes. The text of an error is meant for the player.
pub fn import(from: &Path, out: &Path, list: &str, progress: &mut dyn FnMut(u64, u64)) -> Result<usize, String> {
    let rows = rows(list); let all = bytes(list);
    if rows.is_empty() || !rows.iter().any(|r| r.path == EXE) { return Err("the disc list is empty".into()); }
    if out.exists() { return Err(format!("{} exists already", out.display())); }
    let mut src = Source::open(from)?;
    right_disc(&mut src, &rows)?; let rows: Vec<Row> = rows.into_iter().filter(|r| !left_out(&r.path)).collect();
    let gone: Vec<String> = rows.iter().filter(|r| src.size(&r.path) != Some(r.size)).map(|r| r.path.clone()).collect();
    if !gone.is_empty() { return Err(format!("the disc or copy is incomplete: {}", some(&gone))); }
    let part = PathBuf::from(format!("{}.part", out.display()));
    if part.exists() {
        if !part.join(MARK).is_file() { return Err(format!("{} is in the way", part.display())); }   // not ours: never removed
        fs::remove_dir_all(&part).map_err(|e| format!("{}: {e}", part.display()))?;
    }
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    fs::create_dir_all(&part).map_err(|e| io(&part, e))?; fs::write(part.join(MARK), "An import that has not finished. The next import removes this folder.\n").map_err(|e| io(&part, e))?;
    let (mut done, mut wrong) = (0, Vec::new());
    for r in &rows {
        let to = part.join("disc").join(&r.path); fs::create_dir_all(to.parent().unwrap()).map_err(|e| io(&to, e))?;
        let mut f = fs::File::create(&to).map_err(|e| io(&to, e))?;
        if src.copy(&r.path, &mut f)? != r.sha { wrong.push(r.path.clone()); }
        done += r.size; progress(done, all);
    }
    if !wrong.is_empty() { return Err(format!("the disc has read errors or the copy is damaged: {}", some(&wrong))); }
    for r in &rows {
        if let Some(n) = installed(&r.path) {
            let (a, b) = (part.join("disc").join(&r.path), part.join("game").join(n)); fs::create_dir_all(b.parent().unwrap()).map_err(|e| io(&b, e))?;
            if b.exists() { return Err(format!("two files for {}", b.display())); }
            if fs::hard_link(&a, &b).is_err() { fs::copy(&a, &b).map_err(|e| io(&b, e))?; }
        }
    }
    // the mark goes last: a folder without it that is still called .part would be taken for somebody else's and stay in the way
    fs::rename(&part, out).map_err(|e| io(out, e))?;
    let _ = fs::remove_file(out.join(MARK));
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dir(n: &str) -> PathBuf { let d = std::env::temp_dir().join(format!("rg-import-{}-{n}", std::process::id())); let _ = fs::remove_dir_all(&d); fs::create_dir_all(&d).unwrap(); d }
    /// a small made-up disc in a folder, with odd letter case, and its list
    fn disc(n: &str) -> (PathBuf, String) {
        let d = dir(n); let mut list = String::from("# test\n");
        for (p, b) in [("Datas/bin/bblit2.exe", "exe"), ("Datas/data/Con_000c.bmp", "pic"), ("Datas/data/VideoLogo.bmp", "log"), ("Datas/data/Up.bmp", "up"), ("Datas/track/track1.xa", "mus"), ("Datas/speech/00/a.xa", "say"), ("Datas/bze/X.BZE", "lvl")] {
            let f = d.join("in").join(p); fs::create_dir_all(f.parent().unwrap()).unwrap(); fs::write(&f, b).unwrap();
            let mut s = sha256::Sha256::new(); s.update(b.as_bytes()); list += &format!("{}\t{}\t{}\n", p.to_ascii_uppercase().replace("VIDEOLOGO", "VID_0032"), b.len(), sha256::hex(&s.finish()));
        }
        (d, list)
    }
    #[test]
    fn a_folder_becomes_both_trees() {
        let (d, l) = disc("ok"); let out = d.join("out"); let mut last = (0, 0);
        assert_eq!(import(&d.join("in"), &out, &l, &mut |a, b| last = (a, b)).unwrap(), 6); assert_eq!((last, bytes(&l)), ((17, 17), 17));
        for (p, b) in [("game/data/ControlsD.bmp", "pic"), ("game/data/VideoLogo.bmp", "log"), ("game/data/up.bmp", "up"), ("game/track/track1.xa", "mus"), ("disc/DATAS/SPEECH/00/A.XA", "say")] { assert_eq!(fs::read_to_string(out.join(p)).unwrap(), b, "{p}"); }
        assert!(!out.join("disc/DATAS/BIN").exists() && !out.join("game/bin").exists() && !out.join("game/speech").exists() && !out.join(MARK).exists() && !d.join("out.part").exists());
        assert!(import(&d.join("in"), &out, &l, &mut |_, _| {}).unwrap_err().contains("exists already"));
        // the program by itself; a wrong one leaves nothing
        let to = d.join("build/original/bblit2.exe"); program(&d.join("in"), &to, &l).unwrap(); assert_eq!(fs::read_to_string(&to).unwrap(), "exe"); fs::remove_file(&to).unwrap();
        fs::write(d.join("in/Datas/bin/bblit2.exe"), "EXE").unwrap(); assert!(program(&d.join("in"), &to, &l).unwrap_err().contains("another edition")); assert_eq!(fs::read_dir(to.parent().unwrap()).unwrap().count(), 0);
        fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn faults_are_named_and_leave_no_result() {
        let (d, l) = disc("bad"); let (i, out) = (d.join("in"), d.join("out")); let go = |l: &str| import(&i, &out, l, &mut |_, _| {}).unwrap_err();
        assert!(go("").contains("list is empty"));
        fs::write(i.join("Datas/bze/X.BZE"), "LVL").unwrap(); assert!(go(&l).contains("damaged: DATAS/BZE/X.BZE"));
        assert!(!out.exists()); assert!(go(&l).contains("damaged"));   // the unfinished folder of the first try is replaced
        fs::write(i.join("Datas/bze/X.BZE"), "lv").unwrap(); assert!(go(&l).contains("incomplete: DATAS/BZE/X.BZE"));
        fs::write(i.join("Datas/bin/bblit2.exe"), "EXE").unwrap(); assert!(go(&l).contains("another edition"));
        fs::remove_file(i.join("Datas/bin/bblit2.exe")).unwrap(); assert!(go(&l).contains("isn't the disc"));
        fs::write(i.join("SYSTEM.CNF"), "x").unwrap(); assert!(go(&l).contains("PlayStation"));
        // a foreign folder in the way is left alone
        let (d2, l2) = disc("way"); fs::create_dir_all(d2.join("out.part")).unwrap(); fs::write(d2.join("out.part/mine"), "x").unwrap();
        assert!(import(&d2.join("in"), &d2.join("out"), &l2, &mut |_, _| {}).unwrap_err().contains("in the way")); assert!(d2.join("out.part/mine").exists());
        fs::remove_dir_all(d).unwrap(); fs::remove_dir_all(d2).unwrap();
    }
    #[test]
    fn the_list_fits_the_name_map() {
        let r = rows(LIST); assert!(r.len() > 500 && r.iter().all(|r| r.sha.len() == 64 && r.path.starts_with("DATAS/") && r.path == r.path.to_ascii_uppercase()));
        for (s, _) in LONG { assert!(r.iter().any(|r| r.path == format!("DATAS/DATA/{s}")), "{s}"); }
        let mut n: Vec<String> = r.iter().filter_map(|r| installed(&r.path)).collect(); let k = n.len(); n.sort(); n.dedup(); assert_eq!((n.len(), k), (94, 94));
        // the USA disc has the long names itself, three languages and three language pictures fewer
        let u = rows(LIST_USA); assert_eq!((u.len(), r.len()), (352, 556)); let mut m: Vec<String> = u.iter().filter_map(|r| installed(&r.path)).collect(); m.sort(); m.dedup();
        assert_eq!(m.len(), 91); assert!(m.iter().all(|x| n.contains(x)), "every file of the USA game has a name the European one has too");
        assert_eq!(edition::Edition::of(&u.iter().find(|r| r.path == EXE).unwrap().sha), edition::Edition::Usa); assert_eq!(edition::Edition::of(&r.iter().find(|r| r.path == EXE).unwrap().sha), edition::Edition::Europe);
    }
}
