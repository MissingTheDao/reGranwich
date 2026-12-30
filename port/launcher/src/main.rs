// release builds on Windows are GUI programs: no console window on a double-click (console.rs)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! reGranwich's launcher: the player's disc -> the game's files (setup.rs) -> the built game (build.rs) -> play. Without arguments its window opens (window.rs), at
//! every start and again after the game; every step can be run from a terminal too, and the pages show the same `Progress`.
#[allow(dead_code)]
mod art;
mod build;
mod console;
mod desktop;
#[allow(dead_code)]   // for the window
mod host;
mod look;
// the port's own tables, shared with the game
#[allow(dead_code)]
#[path = "../../render/src/keynames.rs"]
mod keynames;
#[allow(dead_code)]
#[path = "../../render/src/livejoy.rs"]
mod livejoy;
#[allow(dead_code)]
#[path = "../../render/src/livekeys.rs"]
mod livekeys;
mod net;
#[allow(dead_code)]
mod options;
mod owntools;
#[allow(dead_code)]
mod pages;
#[path = "../../render/src/padset.rs"]
mod padset;
mod saves;
#[allow(dead_code)]
#[path = "../../render/src/screen.rs"]
mod screen;
#[allow(dead_code)]
#[path = "../../render/src/settings.rs"]
mod settings;
mod setup;
mod text;
mod unzip;
mod window;
use setup::{Need, Paths, Shared, Start};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use regranwich_import::edition::Edition;

const USAGE: &str = "regranwich                          the launcher's window
regranwich --status                 what is there and what is missing
regranwich --import <disc>          take the game's files from a disc image (.cue, .bin, .iso), folder or drive
regranwich --program <disc>         read only the original program again, when a later build or repair needs it
regranwich --build [--delete-cache] build the game (also after an update; only what changed is built again)
regranwich --edition europe|usa    the edition to play from now on, when both discs are here
regranwich --start 1p|2p|load:<n>   start the game: one player, two players or a saved game";

const NO_DISC: &str = "The game's files are not there yet: --import <disc>";
const NO_PROGRAM: &str = "The game has to be built again, which needs your disc once more: --program <disc>";

/// Runs a worker and prints what it says until it ends.
fn shown(work: impl FnOnce(Shared) + Send + 'static) -> Result<(), String> {
    let p = Shared::default(); let q = p.clone(); let t = std::thread::spawn(move || work(q)); let mut last = String::new();
    loop {
        let ended = t.is_finished();
        if let Ok(g) = p.lock() {
            let line = if g.total > 0 { format!("{} {} %", g.file, (g.done as f64 * 100.0 / g.total as f64) as u32) } else { g.file.clone() };
            if line != last && !line.is_empty() { println!("{line}"); last = line; }
        }
        if ended { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let died = t.join().is_err(); let g = p.lock().map_err(|_| "The work ended unexpectedly.")?;
    for w in &g.warn { println!("{w}"); }
    if !g.missing.is_empty() { println!("missing downloads: {}", g.missing.join(", ")); }
    match &g.error { Some(e) => Err(e.clone()), None if died || !g.finished => Err("The work ended unexpectedly.".into()), None => Ok(()) }
}

/// Starts the game; the result is its own. On Linux the launcher becomes the game (one program for the desktop and Steam).
fn start(paths: &Paths, s: Start) -> Result<u8, String> {
    setup::tidy(paths);
    match setup::need(paths) { Need::Nothing => {} Need::Disc => return Err(NO_DISC.into()), Need::Build => return Err("The game is not built yet, or an update is waiting: --build".into()), Need::Program | Need::Repair => return Err(NO_PROGRAM.into()) }
    if let Start::Load(n) = s { if !saves::list(&paths.saves()).iter().any(|x| x.slot == n) { return Err(format!("There is no saved game {n}.")); } }
    let mut c = setup::game_command(paths, s)?;
    #[cfg(unix)]
    { use std::os::unix::process::CommandExt; Err(format!("The game did not start: {}", c.exec())) }
    #[cfg(not(unix))]
    { c.status().map(|s| s.code().and_then(|c| u8::try_from(c).ok()).unwrap_or(1)).map_err(|e| format!("The game did not start: {e}")) }
}

fn run() -> Result<u8, String> {
    let a: Vec<String> = std::env::args().skip(1).collect(); let w: Vec<&str> = a.iter().map(String::as_str).collect();
    // one download for the build driver on Windows, which checks the file's checksum; no data folder, no lock (the launcher that runs the build holds it)
    if let ["--download", url, dest] = w[..] { return net::download(url, Path::new(dest), &mut |_, _| {}).map(|_| 0); }
    if w == ["--help"] { println!("{USAGE}"); return Ok(0); }
    let mut paths = Paths::new();
    if let Some(m) = setup::root_problem(&paths.root) { return Err(m); }
    console::attach_or_log(&paths.root);
    let _lock = setup::lock_instance(&paths.root)?;
    build::move_old_cache(&paths);
    match w[..] {
        [] => window::run(&paths),
        ["--status"] => {
            setup::tidy(&paths);
            println!("data folder: {}\nedition: {}{}\nneeded: {}", paths.root.display(), paths.edition.name(), if setup::other_here(&paths) { " (the other one is here too)" } else { "" }, match setup::need(&paths) { Need::Disc => "the disc", Need::Build => "the build", Need::Program | Need::Repair => "the disc, for a build", Need::Nothing => "nothing" });
            for s in saves::list(&paths.saves()) { println!("saved game {}: {}, level {}, {} player{}", s.slot, s.text, s.level, 1 + s.two_players as u8, if s.two_players { "s" } else { "" }); }
            Ok(0)
        }
        ["--edition", e @ ("europe" | "usa")] => {
            let e = if e == "usa" { Edition::Usa } else { Edition::Europe }; if e != paths.edition { if !setup::other_here(&paths) { return Err(NO_DISC.into()); } paths = paths.other(); }
            paths.choose().map_err(|e| e.to_string())?; Ok(0)
        }
        ["--import", from] => { let (from, q) = (PathBuf::from(from), paths.clone()); shown(move |p| setup::take_disc(&from, &q, p)).map(|_| 0) }
        ["--build"] | ["--build", "--delete-cache"] if !setup::files_ok(&paths) => Err(NO_DISC.into()),
        ["--program", from] => { let (from, q, repair) = (PathBuf::from(from), paths.clone(), setup::need(&paths) == Need::Repair); shown(move |p| setup::take_program(&from, &q, repair, p))?; setup::tidy(&paths); Ok(0) }
        ["--build"] | ["--build", "--delete-cache"] if setup::program(&paths).is_none() => Err(NO_PROGRAM.into()),
        ["--build"] | ["--build", "--delete-cache"] => { let (q, del) = (paths.clone(), w.len() == 2); shown(move |p| build::run_build(&q, del, p, Default::default()))?; setup::tidy(&paths); Ok(0) }
        ["--start", how] => start(&paths, Start::parse(how).ok_or(USAGE)?),
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(c) => ExitCode::from(c),
        // started by a click there is no terminal to read it in
        Err(e) => { eprintln!("{e}"); if std::env::args().len() < 2 { window::message(&e); } ExitCode::FAILURE }
    }
}
