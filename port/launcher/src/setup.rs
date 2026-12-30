//! Where everything lies, what is there already, taking over the disc, and the command that starts the game. No drawing here: a page or the command line shows
//! what `Progress` says.
//!   <data folder>/files/{disc,game}   the player's disc files (regranwich-import), without the original program
//!                /game                the built game and its data file (build.rs)
//!                /build-cache/original  the original program: only the build reads it, and it goes with the build files
//!                /play/write/bin      saves, controls and the game's settings (settings.cfg: read and written by the game's own menu alone)
//!                /launcher.cfg        the launcher's own notes
//!                /usa/{files,game,play}  the same for the American edition; the European one stays where it always was. One set of build tools serves both
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::env;
use regranwich_import::edition::Edition;

/// portable mode: a file `portable.txt` next to the launcher (the AppImage's folder on Linux) keeps everything in `regranwich-data` beside it, and no app menu
/// entry is written. REGRANWICH_HOME still wins. A player with an install in the user folder keeps that one.
pub fn portable_root() -> Option<PathBuf> { portable_root_for(&appimage().or_else(|| env::current_exe().ok())?, &user_root()) }
fn portable_root_for(exe: &Path, user: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?; let data = dir.join("regranwich-data");
    (dir.join("portable.txt").is_file() && (data.is_dir() || !user.join("launcher.cfg").is_file())).then_some(data)
}

/// the AppImage file this launcher runs from: $APPIMAGE / $APPDIR count only when this program itself lies under $APPDIR (a launcher started from another
/// AppImage, e.g. a game manager, inherits that one's variables)
pub fn appimage() -> Option<PathBuf> { appimage_of(env::var_os("APPIMAGE")?.into(), env::var_os("APPDIR")?.into(), env::current_exe().ok()?) }
fn appimage_of(image: PathBuf, dir: PathBuf, exe: PathBuf) -> Option<PathBuf> {
    let canon = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    (image.is_absolute() && dir.is_absolute() && canon(&exe).starts_with(canon(&dir))).then_some(image)
}

/// %APPDATA%\regranwich on Windows, $XDG_DATA_HOME/regranwich or ~/.local/share/regranwich; empty when the system names none (root_problem refuses that)
pub fn user_root() -> PathBuf {
    let abs = |k: &str| env::var_os(k).map(PathBuf::from).filter(|p| p.is_absolute());
    if cfg!(windows) { abs("APPDATA").map(|p| p.join("regranwich")) }
    else { abs("XDG_DATA_HOME").map(|p| p.join("regranwich")).or_else(|| abs("HOME").map(|h| h.join(".local/share/regranwich"))) }.unwrap_or_default()
}

/// the length of a path as Windows counts it (UTF-16 units)
pub fn path_len(p: &Path) -> usize { p.to_string_lossy().encode_utf16().count() }
/// Windows' limit is 259 characters. The game's own files take up to 50 below the data folder (the build's, which take more, go elsewhere: build::build_root_for)
pub const MAX_DATA_ROOT: usize = 180;

/// the data folder must be a full path: anything else would create and delete folders relative to the current one
pub fn root_problem(root: &Path) -> Option<String> {
    let n = path_len(root);
    if cfg!(windows) && n > MAX_DATA_ROOT { return Some(format!("The folder reGranwich is in has a path that is too long for Windows ({n} characters, at most {MAX_DATA_ROOT} work): {}\n\nMove reGranwich to a shorter place, for example {}, and start it again.", root.display(), crate::build::PLAIN_EXAMPLE)); }
    (!root.is_absolute()).then(|| format!("The data folder is not a full path ({:?}). Set REGRANWICH_HOME to a full path, or start reGranwich from a normal user session.", root.display().to_string()))
}

/// one launcher per data folder: an OS lock, held while it runs, released by the system even after a crash
pub fn lock_instance(root: &Path) -> Result<File, String> {
    fs::create_dir_all(root).map_err(|e| format!("Cannot create {}: {e}", root.display()))?;
    let p = root.join("launcher.lock");
    let f = fs::OpenOptions::new().create(true).truncate(false).write(true).open(&p).map_err(|e| format!("Cannot open {}: {e}", p.display()))?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(fs::TryLockError::WouldBlock) => Err("reGranwich is already running (another launcher uses this data folder). Close it first.".into()),
        Err(fs::TryLockError::Error(e)) => { eprintln!("[launcher] {} cannot be locked ({e}); going on without the lock", p.display()); Ok(f) }
    }
}

#[derive(Debug, Clone)]
pub struct Paths { pub root: PathBuf, pub edition: Edition, /** the edition's own folder */ pub own: PathBuf, pub files: PathBuf, pub play: PathBuf, pub cfg: PathBuf }
impl Paths {
    /// the edition the player chose last (launcher.cfg), the European one at first
    pub fn new() -> Paths { let p = Paths::at(env::var_os("REGRANWICH_HOME").map(PathBuf::from).or_else(portable_root).unwrap_or_else(user_root)); let e = p.chosen(); p.with(e) }
    pub fn at(root: PathBuf) -> Paths { Paths::of(root, Edition::Europe) }
    fn of(root: PathBuf, edition: Edition) -> Paths {
        let own = match edition { Edition::Europe => root.clone(), Edition::Usa => root.join("usa") };
        Paths { files: own.join("files"), play: own.join("play"), cfg: root.join("launcher.cfg"), own, edition, root }
    }
    pub fn with(&self, edition: Edition) -> Paths { Paths::of(self.root.clone(), edition) }
    pub fn other(&self) -> Paths { self.with(match self.edition { Edition::Europe => Edition::Usa, Edition::Usa => Edition::Europe }) }
    pub fn chosen(&self) -> Edition { if Cfg::load(&self.cfg).get("edition") == Some("usa") { Edition::Usa } else { Edition::Europe } }
    pub fn choose(&self) -> io::Result<()> { let mut c = Cfg::load(&self.cfg); c.set("edition", match self.edition { Edition::Europe => "europe", Edition::Usa => "usa" }); c.save(&self.cfg) }
    pub fn list(&self) -> &'static str { self.edition.list() }
    /// the original program, for the build alone
    pub fn original(&self) -> PathBuf { crate::build::cache_dir(self).join(match self.edition { Edition::Europe => "original", Edition::Usa => "original-usa" }).join("bblit2.exe") }
    /// where launchers before 2026-12-26 put the original's two programs: (the program, or the library nothing uses; path)
    fn old_places(&self) -> [(bool, PathBuf); 4] {
        let (g, d) = (self.files.join("game").join("bin"), self.files.join("disc").join("DATAS").join("BIN"));
        [(true, g.join("bblit2.exe")), (true, d.join("BBLIT2.EXE")), (false, g.join("WKeyKill.dll")), (false, d.join("WKEYKILL.DLL"))]
    }
    pub fn saves(&self) -> PathBuf { self.play.join("write").join("bin") }
}

/// key=value lines; written to a new file first, so a full disk never leaves half of one
#[derive(Debug, Default)]
pub struct Cfg { pub map: BTreeMap<String, String> }
impl Cfg {
    pub fn load(p: &Path) -> Cfg {
        Cfg { map: fs::read_to_string(p).unwrap_or_default().lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim().into(), v.trim().into())).collect() }
    }
    pub fn save(&self, p: &Path) -> io::Result<()> {
        if let Some(d) = p.parent() { fs::create_dir_all(d)?; }
        let tmp = p.with_extension("cfg.tmp"); let mut f = File::create(&tmp)?;
        for (k, v) in &self.map { writeln!(f, "{k}={v}")?; }
        drop(f); fs::rename(tmp, p)
    }
    pub fn get(&self, k: &str) -> Option<&str> { self.map.get(k).map(String::as_str) }
    pub fn set(&mut self, k: &str, v: &str) { self.map.insert(k.into(), v.into()); }
}

/// What a worker thread is doing, for whoever shows it.
#[derive(Debug, Default)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub file: String,
    /// the build's stage, empty outside one
    pub stage: String,
    pub finished: bool,
    pub error: Option<String>,
    /// the build's warnings about the player's own tools
    pub warn: Vec<String>,
    /// files a failed download left missing (names for <build cache>/downloads)
    pub missing: Vec<String>,
}
pub type Shared = Arc<Mutex<Progress>>;

/// What has to happen before the game can start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Need { Disc, /** a build, and the original program for it is not here */ Program, /** only the game's data file, and the original program is not here */ Repair, Build, Nothing }
pub fn need(paths: &Paths) -> Need {
    if !files_ok(paths) { Need::Disc } else if crate::build::built_ok(paths) { Need::Nothing }
    else if program(paths).is_some() { Need::Build } else if crate::build::program_ok(paths) { Need::Repair } else { Need::Program }
}

fn is_program(p: &Path, list: &str) -> bool { is_file_of(p, list, |r| r == regranwich_import::EXE) }
/// is this the disc's file (one that `which` names), by its content?
fn is_file_of(p: &Path, list: &str, which: impl Fn(&str) -> bool) -> bool { regranwich_import::rows(list).iter().any(|r| which(&r.path) && fs::metadata(p).is_ok_and(|m| m.len() == r.size) && regranwich_import::sha256::file_hex(p).is_ok_and(|h| h == r.sha)) }
/// the original program, if it is here and right: with the build files, or where an older launcher put it
pub fn program(paths: &Paths) -> Option<PathBuf> { program_for(paths, paths.list()) }
fn program_for(paths: &Paths, list: &str) -> Option<PathBuf> { std::iter::once(paths.original()).chain(paths.old_places().into_iter().filter(|o| o.0).map(|o| o.1)).find(|p| is_program(p, list)) }
/// the same with the build files: an older launcher's is copied there first and checked; its own place is emptied only by `tidy`
pub fn program_for_build(paths: &Paths) -> Result<PathBuf, String> { bring(paths, paths.list()) }
fn bring(paths: &Paths, list: &str) -> Result<PathBuf, String> {
    let from = program_for(paths, list).ok_or("The original program is needed to build the game: choose your disc.")?; let to = paths.original();
    if from != to {
        let bad = |e: io::Error| format!("Cannot write {}: {e}", to.display()); let new = to.with_extension("new");
        fs::create_dir_all(to.parent().unwrap_or(&paths.root)).map_err(bad)?; fs::copy(&from, &new).map_err(bad)?;
        if !is_program(&new, list) { return Err(format!("{} could not be copied.", from.display())); }
        fs::rename(&new, &to).map_err(bad)?;
    }
    Ok(to)
}

/// After a look at the disk: a missing or damaged data file is made again when the original program is here, and once the new game is complete the original's
/// programs leave the places an older launcher gave them. Interrupted anywhere, the next start goes on.
pub fn tidy(paths: &Paths) { if let Err(e) = tidy_for(paths, paths.list()) { eprintln!("[launcher] {e}"); } }
fn tidy_for(paths: &Paths, list: &str) -> Result<(), String> {
    if !crate::build::program_ok(paths) { return Ok(()); }
    let game = crate::build::game_dir(paths);
    if !regranwich_import::gamedata::good(&game) {
        let Some(exe) = program_for(paths, list) else { return Ok(()) };
        eprintln!("[launcher] {} is made again", regranwich_import::gamedata::write(&exe, &game)?.display());
    }
    // only the four places an older launcher wrote to, only with the content it wrote, and never through a link
    let old: Vec<PathBuf> = paths.old_places().into_iter().map(|o| o.1).filter(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_file()) && is_file_of(p, list, regranwich_import::left_out)).collect(); if old.is_empty() { return Ok(()); }
    // build files that are kept keep the program with them
    if crate::build::files_kept(paths) && program_for(paths, list).is_some() { bring(paths, list)?; }
    // one that a program holds open (Windows) stays until the next start
    let mut held = Vec::new();
    for p in old {
        if let Err(e) = fs::remove_file(&p) { held.push(format!("{} could not be removed yet ({e})", p.display())); } else if p.exists() { held.push(format!("{} is still there", p.display())); }
        if let Some(d) = p.parent() { let _ = fs::remove_dir(d); }   // only when nothing else is in it
    }
    if held.is_empty() { Ok(()) } else { Err(held.join("; ")) }
}

/// the game that is installed can be played although an update waits: it has its data file, or it is from before there was one and the original program is where it reads it
pub fn old_playable(paths: &Paths) -> bool {
    let g = crate::build::game_dir(paths); let old = &paths.old_places()[0].1;
    g.join(crate::build::GAME).is_file() && g.join("build-id.txt").is_file() && (regranwich_import::gamedata::good(&g) || !g.join(regranwich_import::gamedata::NAME).exists() && is_program(old, paths.list()))
}

/// the disc's files are there: every one of the disc's list with its size. The original program is not one of them
pub fn files_ok(paths: &Paths) -> bool { files_ok_for(paths, paths.list()) }
fn files_ok_for(paths: &Paths, list: &str) -> bool {
    let rows = regranwich_import::rows(list); let size = |p: PathBuf, n: u64| fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() == n);
    !rows.is_empty() && rows.iter().filter(|r| !regranwich_import::left_out(&r.path)).all(|r| size(paths.files.join("disc").join(&r.path), r.size)
        && regranwich_import::installed(&r.path).is_none_or(|n| size(paths.files.join("game").join(n), r.size)))
}

/// Worker: takes the disc's files over. An install whose files are damaged is replaced only after the new ones are complete and checked.
/// The disc says which edition it is; that one is played from now on, and the other one, if it is here, stays as it is.
pub fn take_disc(from: &Path, paths: &Paths, p: Shared) {
    let r = regranwich_import::edition(from).and_then(|e| {
        let to = paths.with(e); take_disc_from(from, &to, to.list(), &p)?; own_settings(&to);
        to.choose().map_err(|e| format!("{}: {e}", to.cfg.display()))
    });
    if let Ok(mut g) = p.lock() { g.error = r.err(); g.finished = true; }
}
/// Worker: only the original program; everything else stays as it is. `repair`: not for a build, only for the game's data file.
pub fn take_program(from: &Path, paths: &Paths, repair: bool, p: Shared) {
    let r = take_program_from(from, paths, paths.list(), repair, &p);
    if let Ok(mut g) = p.lock() { g.error = r.err(); g.finished = true; }
}
fn take_program_from(from: &Path, paths: &Paths, list: &str, repair: bool, p: &Shared) -> Result<(), String> {
    if let Ok(mut g) = p.lock() { *g = Progress { file: crate::text::tr("Copying the disc").into(), ..Default::default() }; }
    let kept = !repair || crate::build::files_kept(paths); let to = paths.original();
    crate::build::own_cache(paths)?; regranwich_import::program(from, &to, list)?;
    // only the data file was missing and the player had deleted the build files: the program does not stay either
    if !kept { regranwich_import::gamedata::write(&to, &crate::build::game_dir(paths))?; if let Some(d) = to.parent() { let _ = fs::remove_dir_all(d); } }
    Ok(())
}
fn take_disc_from(from: &Path, paths: &Paths, list: &str, p: &Shared) -> Result<(), String> {
    let all = regranwich_import::bytes(list);
    if let Ok(mut g) = p.lock() { *g = Progress { total: all, file: crate::text::tr("Copying the disc").into(), ..Default::default() }; }
    fs::create_dir_all(&paths.own).map_err(|e| format!("Cannot create {}: {e}", paths.own.display()))?;
    let need = all + (64 << 20);
    if let Some(free) = free_bytes(&paths.root).filter(|f| *f < need) { return Err(format!("Not enough free disk space for the game's files: {} MB needed, {} MB free.", need >> 20, free >> 20)); }
    let (new, old) = (paths.own.join("files.new"), paths.own.join("files.old"));
    // a folder of the same name that is not ours (a data folder put where the player keeps other things) is never moved or deleted
    for d in [&paths.files, &new, &old] {
        let strange = fs::read_dir(d).into_iter().flatten().flatten().any(|e| !["disc", "game", regranwich_import::MARK].iter().any(|n| e.file_name() == *n));
        if strange { return Err(format!("The folder {} holds other files. Move them away, then try again.", d.display())); }
    }
    let gone = |d: &Path| if d.exists() { fs::remove_dir_all(d).map_err(|e| format!("Cannot remove {}: {e}", d.display())) } else { Ok(()) };
    if !paths.files.exists() && old.exists() { fs::rename(&old, &paths.files).map_err(|e| format!("Cannot restore {}: {e}", paths.files.display()))?; }   // stopped between the two renames below
    gone(&new)?; gone(&old)?;
    if crate::build::files_kept(paths) || !crate::build::built_ok(paths) { crate::build::own_cache(paths)?; regranwich_import::program(from, &paths.original(), list)?; }
    regranwich_import::import(from, &new, list, &mut |done, total| if let Ok(mut g) = p.lock() { g.done = done; g.total = total; })?;
    if paths.files.exists() { fs::rename(&paths.files, &old).map_err(|e| format!("Cannot move {}: {e}", paths.files.display()))?; }
    fs::rename(&new, &paths.files).map_err(|e| format!("Cannot write {}: {e}", paths.files.display()))?;
    let _ = gone(&old); Ok(())
}

/// An edition's first start: the player's keys and settings are taken over from the other edition; saved games are not, the levels differ.
fn own_settings(paths: &Paths) {
    let (to, from) = (paths.saves(), paths.other().saves());
    if to.is_dir() || !from.is_dir() || fs::create_dir_all(&to).is_err() { return; }
    for f in ["config.pc", "settings.cfg"] { if from.join(f).is_file() { if let Err(e) = fs::copy(from.join(f), to.join(f)) { eprintln!("[launcher] {f}: {e}"); } } }
}
/// the other edition's files are here too
pub fn other_here(paths: &Paths) -> bool { let o = paths.other(); o.files.is_dir() && files_ok(&o) }

/// How the game starts, chosen on the launcher's page (the game's own old menu is not shown).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Start { One, Two, Load(u8) }
impl Start {
    pub fn parse(s: &str) -> Option<Start> { match s { "1p" => Some(Start::One), "2p" => Some(Start::Two), _ => s.strip_prefix("load:")?.parse().ok().map(Start::Load) } }
    fn word(self) -> String { match self { Start::One => "1p".into(), Start::Two => "2p".into(), Start::Load(n) => format!("load:{n}") } }
}

/// The game's three fonts go where the original's setup puts them; the game looks for them there.
const FONTS: [&str; 3] = ["Keystrok.ttf", "adelaidn.ttf", "bradybun.ttf"];

/// The command that starts the built game. Settings of a developer's shell never reach it; the player's own choice of a sound or video driver (SDL_*) does.
pub fn game_command(paths: &Paths, start: Start) -> Result<Command, String> {
    let exe = env::var_os("REGRANWICH_GAME").map(PathBuf::from).unwrap_or_else(|| crate::build::game_dir(paths).join(crate::build::GAME));
    if !exe.is_file() { return Err(format!("The built game was not found: {}", exe.display())); }
    let fonts = paths.play.join("write").join("drive_c").join("windows").join("Fonts"); let bad = |e: io::Error| format!("Cannot write {}: {e}", fonts.display());
    fs::create_dir_all(&fonts).and_then(|_| fs::create_dir_all(paths.saves())).map_err(bad)?;
    // the disc has them in capitals, an installation as FONTS says, the import in small letters
    let data = paths.files.join("game").join("data");
    for f in FONTS {
        if fonts.join(f).is_file() { continue; }
        let from = fs::read_dir(&data).ok().and_then(|d| d.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(f)))
            .ok_or_else(|| format!("{f} is missing from the game's files: {}", data.display()))?;
        fs::copy(from.path(), fonts.join(f)).map_err(bad)?;
    }
    let mut c = Command::new(exe);
    for (k, _) in env::vars_os() { let n = k.to_string_lossy().into_owned(); if ["REGRANWICH_", "RETRO_", "NATIVE_", "A2M_"].iter().any(|p| n.starts_with(p)) { c.env_remove(k); } }
    c.current_dir(&paths.play).env("REGRANWICH_LIVE", "1").env("REGRANWICH_CMDLINE", "/win /ogl").env("REGRANWICH_START", start.word()).env("REGRANWICH_LANGUAGE", crate::text::language().to_string())
        .env("REGRANWICH_INSTALL", paths.files.join("game")).env("REGRANWICH_DISC", paths.files.join("disc")).env("REGRANWICH_OUT", &paths.play);
    Ok(c)
}

/// free space at `p` (or the nearest folder above it that exists); None: the system does not say
pub fn free_bytes(p: &Path) -> Option<u64> { let mut q = p; while !q.exists() { q = q.parent()?; } sys_free(q) }

#[cfg(target_os = "linux")]
fn sys_free(p: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    // glibc x86_64 / aarch64 struct statvfs
    #[repr(C)]
    struct StatVfs { f_bsize: u64, f_frsize: u64, f_blocks: u64, f_bfree: u64, f_bavail: u64, f_files: u64, f_ffree: u64,
                     f_favail: u64, f_fsid: u64, f_flag: u64, f_namemax: u64, spare: [i32; 6] }
    extern "C" { fn statvfs(path: *const std::ffi::c_char, buf: *mut StatVfs) -> std::ffi::c_int; }
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut s: StatVfs = unsafe { std::mem::zeroed() };
    (unsafe { statvfs(c.as_ptr(), &mut s) } == 0).then(|| s.f_bavail.saturating_mul(s.f_frsize))
}

#[cfg(windows)]
fn sys_free(p: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" { fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32; }
    let w: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut avail = 0u64;
    (unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut()) } != 0).then_some(avail)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn sys_free(_p: &Path) -> Option<u64> { None }

#[cfg(test)]
mod tests {
    use super::*;
    fn dir(n: &str) -> PathBuf { let d = env::temp_dir().join(format!("rg-setup-{}-{n}", std::process::id())); let _ = fs::remove_dir_all(&d); fs::create_dir_all(&d).unwrap(); d }
    /// a small made-up disc and its list
    fn disc(d: &Path, music: &str) -> String {
        [("DATAS/BIN/BBLIT2.EXE", "exe"), ("DATAS/DATA/KEYSTROK.TTF", "k"), ("DATAS/TRACK/TRACK1.XA", music)].iter().map(|(p, b)| {
            let f = d.join(p); fs::create_dir_all(f.parent().unwrap()).unwrap(); fs::write(&f, b).unwrap();
            let mut s = regranwich_import::sha256::Sha256::new(); s.update(b.as_bytes()); format!("{p}\t{}\t{}\n", b.len(), regranwich_import::sha256::hex(&s.finish()))
        }).collect()
    }
    #[test]
    fn the_disc_is_taken_and_damage_is_noticed_and_repaired() {
        let d = dir("disc"); let (src, p) = (d.join("in"), Paths::at(d.join("home"))); let l = disc(&src, "mus"); let s = Shared::default();
        assert!(!files_ok_for(&p, &l) && !files_ok_for(&p, ""), "nothing there, and an empty list is never complete");
        take_disc_from(&src, &p, &l, &s).unwrap(); assert!(files_ok_for(&p, &l)); { let g = s.lock().unwrap(); assert_eq!((g.done, g.total), (4, 4)); } assert!(is_program(&p.original(), &l) && !p.files.join("game/bin").exists() && !p.files.join("disc/DATAS/BIN").exists());
        fs::remove_file(p.files.join("game/track/track1.xa")).unwrap(); assert!(!files_ok_for(&p, &l), "a missing file");
        take_disc_from(&src, &p, &l, &s).unwrap(); assert!(files_ok_for(&p, &l)); assert!(!p.root.join("files.old").exists() && !p.root.join("files.new").exists());
        // a bad disc never costs the files that are there
        fs::write(src.join("DATAS/TRACK/TRACK1.XA"), "MUS").unwrap(); assert!(take_disc_from(&src, &p, &l, &s).unwrap_err().contains("damaged")); assert!(files_ok_for(&p, &l));
        // stopped between the two renames: the old files come back even when the new try fails
        fs::rename(&p.files, p.root.join("files.old")).unwrap(); assert!(take_disc_from(&src, &p, &l, &s).is_err()); assert!(files_ok_for(&p, &l));
        fs::write(p.original(), "EXE").unwrap(); assert!(files_ok_for(&p, &l) && program_for(&p, &l).is_none(), "a changed program of the same size");
        take_program_from(&src, &p, &l, false, &s).unwrap(); assert_eq!(program_for(&p, &l), Some(p.original()));
        // a folder with other things in it is not ours to replace
        fs::write(p.files.join("holiday.jpg"), "x").unwrap(); fs::write(src.join("DATAS/TRACK/TRACK1.XA"), "mus").unwrap();
        assert!(take_disc_from(&src, &p, &l, &s).unwrap_err().contains("other files")); assert!(p.files.join("holiday.jpg").exists());
        fs::remove_dir_all(d).unwrap();
    }
    /// an installation of a launcher from before 2026-12-26, with a program that can be read
    fn older(n: &str) -> (PathBuf, Paths, String) {
        let d = dir(n); let p = Paths::at(d.join("home")); let exe = regranwich_import::gamedata::sample(); let mut s = regranwich_import::sha256::Sha256::new(); s.update(&exe);
        for (prog, f) in p.old_places() { fs::create_dir_all(f.parent().unwrap()).unwrap(); fs::write(&f, if prog { &exe[..] } else { b"dll" }).unwrap(); }
        let mut t = regranwich_import::sha256::Sha256::new(); t.update(b"dll");
        (d, p, format!("DATAS/BIN/BBLIT2.EXE\t{}\t{}\nDATAS/BIN/WKEYKILL.DLL\t3\t{}\n", exe.len(), regranwich_import::sha256::hex(&s.finish()), regranwich_import::sha256::hex(&t.finish())))
    }
    fn built(p: &Paths) { let g = crate::build::game_dir(p); fs::create_dir_all(&g).unwrap(); for f in [crate::build::GAME, "build-id.txt"] { fs::write(g.join(f), "x").unwrap(); } }
    #[test]
    fn an_older_installation_is_tidied_only_when_the_new_game_is_there() {
        for kept in [true, false] {
            let (d, p, l) = older(if kept { "old1" } else { "old2" }); let there = || p.old_places().iter().filter(|o| o.1.exists()).count(); let game = crate::build::game_dir(&p);
            tidy_for(&p, &l).unwrap(); assert_eq!(there(), 4, "no game yet: nothing is moved");
            if kept { bring(&p, &l).unwrap(); fs::write(crate::build::cache_dir(&p).join("state.json"), "{}").unwrap(); } assert_eq!(there(), 4, "the build has its copy, the old game still its own");
            built(&p); tidy_for(&p, &l).unwrap(); assert_eq!((there(), p.original().exists(), regranwich_import::gamedata::good(&game)), (0, kept, true));
            assert!(!p.files.join("game/bin").exists() && !p.files.join("disc/DATAS/BIN").exists()); tidy_for(&p, &l).unwrap();
            // the data file is damaged: made again by itself, or with the disc
            fs::write(game.join("game-data.bin"), "x").unwrap(); tidy_for(&p, &l).unwrap(); assert_eq!(regranwich_import::gamedata::good(&game), kept);
            let disc = d.join("in/DATAS/BIN"); fs::create_dir_all(&disc).unwrap(); fs::write(disc.join("BBLIT2.EXE"), regranwich_import::gamedata::sample()).unwrap();
            take_program_from(&d.join("in"), &p, &l, true, &Shared::default()).unwrap(); assert_eq!((regranwich_import::gamedata::good(&game), p.original().exists()), (true, kept));
            // "Build again" with the build files deleted: the program stays for the build
            take_program_from(&d.join("in"), &p, &l, false, &Shared::default()).unwrap(); assert!(p.original().exists());
            fs::remove_dir_all(d).unwrap();
        }
    }
    #[test]
    fn only_our_own_copies_are_removed() {
        let (d, p, l) = older("own"); built(&p); let o = p.old_places(); let mine = p.files.join("game/bin/notes.txt"); fs::write(&mine, "x").unwrap();
        fs::write(&o[2].1, "another library").unwrap(); tidy_for(&p, &l).unwrap(); assert!(!o[0].1.exists() && !o[1].1.exists() && o[2].1.exists() && !o[3].1.exists() && mine.exists(), "what is not ours stays");
        #[cfg(unix)]
        { let far = d.join("far.exe"); fs::write(&far, regranwich_import::gamedata::sample()).unwrap(); std::os::unix::fs::symlink(&far, &o[0].1).unwrap(); tidy_for(&p, &l).unwrap(); assert!(far.exists() && o[0].1.exists(), "a link is left alone"); }
        fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn stopped_halfway_the_next_start_goes_on() {
        let (d, p, l) = older("half"); built(&p); fs::create_dir_all(crate::build::cache_dir(&p)).unwrap(); fs::write(crate::build::cache_dir(&p).join("state.json"), "{}").unwrap();
        // only one of the four was removed, a copy was cut off
        fs::remove_file(&p.old_places()[0].1).unwrap(); fs::create_dir_all(p.original().parent().unwrap()).unwrap(); fs::write(p.original().with_extension("new"), "MZ").unwrap(); fs::write(p.original(), "MZ").unwrap();
        tidy_for(&p, &l).unwrap(); assert!(p.old_places().iter().all(|o| !o.1.exists()) && is_program(&p.original(), &l)); fs::remove_dir_all(d).unwrap();
        // a damaged old program and no other: nothing to make a data file from, and nothing is thrown away before there is one
        let (d, p, l) = older("bad"); built(&p); for (prog, f) in p.old_places() { if prog { fs::write(f, "MZ").unwrap(); } }
        tidy_for(&p, &l).unwrap(); assert!(p.old_places()[0].1.exists() && program_for(&p, &l).is_none() && !old_playable(&p)); fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn the_game_gets_its_folders_and_no_stray_settings() {
        let d = dir("cmd"); let p = Paths::at(d.clone()); assert!(game_command(&p, Start::One).unwrap_err().contains("not found"));
        let g = crate::build::game_dir(&p); fs::create_dir_all(&g).unwrap(); fs::write(g.join(crate::build::GAME), "x").unwrap();
        let data = p.files.join("game/data"); fs::create_dir_all(&data).unwrap(); assert!(game_command(&p, Start::One).is_err(), "no fonts to copy");
        for f in FONTS { fs::write(data.join(f.to_lowercase()), f).unwrap(); }
        env::set_var("REGRANWICH_DIAG_TEST_ONLY", "1"); let c = game_command(&p, Start::Load(3)).unwrap(); env::remove_var("REGRANWICH_DIAG_TEST_ONLY");
        let e: BTreeMap<String, Option<String>> = c.get_envs().map(|(k, v)| (k.to_string_lossy().into(), v.map(|v| v.to_string_lossy().into()))).collect();
        assert_eq!(e["REGRANWICH_DIAG_TEST_ONLY"], None); assert_eq!(e["REGRANWICH_START"].as_deref(), Some("load:3")); assert_eq!(e["REGRANWICH_LIVE"].as_deref(), Some("1"));
        assert!(FONTS.iter().all(|f| p.play.join("write/drive_c/windows/Fonts").join(f).is_file()) && p.saves().is_dir());
        fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn words_and_places() {
        for (w, s) in [("1p", Start::One), ("2p", Start::Two), ("load:0", Start::Load(0)), ("load:12", Start::Load(12))] { assert_eq!(Start::parse(w), Some(s)); assert_eq!(s.word(), w); }
        for w in ["", "3p", "load:", "load:-1", "load:300"] { assert_eq!(Start::parse(w), None, "{w}"); }
        assert!(root_problem(Path::new("")).is_some() && root_problem(Path::new("a/b")).is_some() && root_problem(&env::temp_dir()).is_none());
        let d = dir("port"); let (exe, user) = (d.join("regranwich"), d.join("user")); fs::create_dir_all(&user).unwrap();
        assert_eq!(portable_root_for(&exe, &user), None); fs::write(d.join("portable.txt"), "").unwrap(); assert_eq!(portable_root_for(&exe, &user), Some(d.join("regranwich-data")));
        fs::write(user.join("launcher.cfg"), "").unwrap(); assert_eq!(portable_root_for(&exe, &user), None, "an install in the user folder stays the one in use");
        fs::create_dir_all(d.join("regranwich-data")).unwrap(); assert!(portable_root_for(&exe, &user).is_some());
        let l = lock_instance(&d).unwrap(); assert!(lock_instance(&d).unwrap_err().contains("already running")); drop(l); lock_instance(&d).unwrap();
        #[cfg(unix)] assert_eq!(appimage_of("/a/x.AppImage".into(), "/tmp/.mount".into(), "/tmp/.mount/usr/bin/r".into()), Some("/a/x.AppImage".into()));
        assert_eq!(appimage_of("/a/x.AppImage".into(), "/tmp/.mount".into(), "/usr/bin/r".into()), None);
        fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn notes_survive_a_round() {
        let d = dir("cfg"); let f = d.join("sub/launcher.cfg"); let mut c = Cfg::load(&f); assert!(c.map.is_empty());
        c.set("tool.java", "/opt/a=b"); c.save(&f).unwrap(); assert_eq!(Cfg::load(&f).get("tool.java"), Some("/opt/a=b")); fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn two_editions_side_by_side() {
        let d = dir("two"); let e = Paths::at(d.clone()); let u = e.other();
        assert_eq!((&e.files, &u.files, &u.cfg), (&d.join("files"), &d.join("usa/files"), &e.cfg)); assert_eq!((u.edition, u.other().files), (Edition::Usa, e.files.clone()));
        assert_eq!((crate::build::game_dir(&e), crate::build::game_dir(&u), crate::build::cache_dir(&u)), (d.join("game"), d.join("usa/game"), crate::build::cache_dir(&e))); assert_ne!(e.original(), u.original());
        assert_eq!(e.chosen(), Edition::Europe); u.choose().unwrap(); assert_eq!(e.chosen(), Edition::Usa); e.choose().unwrap(); assert_eq!(u.chosen(), Edition::Europe);
        // keys and settings go along once, saved games do not
        fs::create_dir_all(e.saves()).unwrap(); for f in ["config.pc", "settings.cfg", "Savedata.dat"] { fs::write(e.saves().join(f), "eu").unwrap(); }
        own_settings(&u); assert!(u.saves().join("config.pc").is_file() && u.saves().join("settings.cfg").is_file() && !u.saves().join("Savedata.dat").exists());
        fs::write(e.saves().join("config.pc"), "new").unwrap(); own_settings(&u); assert_eq!(fs::read_to_string(u.saves().join("config.pc")).unwrap(), "eu");
        assert!(!other_here(&e)); fs::remove_dir_all(d).unwrap();
    }
}
