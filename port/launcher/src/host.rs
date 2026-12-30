//! The launcher's side of the pages: copies and builds in a thread of their own, the answers about the disk kept ready.
use crate::options::Options;
use crate::pages::{Host, Row, Tool, Topic, Work};
use crate::saves::{self, Save};
use crate::setup::{self, Cfg, Need, Paths, Shared};
use crate::{build, owntools};
use regranwich_import::edition::Edition;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{atomic::{AtomicU64, Ordering::Relaxed}, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

struct Job { shared: Shared, child: Arc<Mutex<Option<Child>>>, thread: JoinHandle<()> }
pub struct Real { paths: Paths, need: Need, /** the player chose the installed game although an update waits */ old: bool, /** "Build again" found no original program */ again: bool, /** the other edition is here too */ other: bool, here: bool, playable: bool, saves: Vec<Save>, tools: Vec<Tool>, job: Option<Job>, /** the build that runs is the first one here; the bytes its files take at its end */ first: Option<Arc<AtomicU64>>, ask: Option<u64>, pub options: Options, /** tests of the window */ pub pretend: Option<Work> }

impl Real {
    pub fn new(paths: Paths) -> Real { let options = Options::new(&paths); let mut r = Real { old: false, again: false, other: false, here: false, playable: false, paths, options, pretend: None, need: Need::Disc, saves: vec![], tools: vec![], job: None, first: None, ask: None }; r.ask = asked(&Cfg::load(&r.paths.cfg)); r.look(); r.read_tools(); r }
    fn start(&mut self, work: impl FnOnce(Shared, Arc<Mutex<Option<Child>>>) + Send + 'static) {
        self.stop();
        let (shared, child) = (Shared::default(), Arc::default()); let (s, c) = (Shared::clone(&shared), Arc::clone(&child));
        self.job = Some(Job { shared, child, thread: std::thread::spawn(move || work(s, c)) });
    }
    pub fn paths(&self) -> &Paths { &self.paths }
    fn use_edition(&mut self, paths: Paths) { (self.old, self.again, self.first) = (false, false, None); let lines = self.options.lines; self.options = Options::new(&paths); self.options.lines = lines; self.paths = paths; }
    fn read_tools(&mut self) {
        let cfg = Cfg::load(&self.paths.cfg);
        self.tools = owntools::load(&cfg).into_iter().zip(owntools::tools()).map(|(o, d)| Tool { name: d.label.into(), on: o.on, folder: Some(o.path).filter(|p| !p.is_empty()) }).collect();
    }
    fn change_tools(&mut self, f: impl FnOnce(&mut Cfg)) { self.change_cfg(f); self.read_tools(); }
    /// the first build ended well: the question is open from now on
    fn first_ended(&mut self) {
        if self.need != Need::Nothing || self.job.as_ref().is_some_and(|j| !j.thread.is_finished()) { return; }
        if let Some(n) = self.first.take().map(|n| n.load(Relaxed)).filter(|n| *n > 0) { self.ask = Some(n); self.change_cfg(|c| c.set(ASK, &n.to_string())); }
    }
    /// before a build: is it the first one here? (the record is what a finished build writes last). An update closes a question left open
    fn is_first(&mut self) -> Option<Arc<AtomicU64>> {
        let first = !build::game_dir(&self.paths).join("build-id.txt").is_file(); self.first = first.then(Arc::default);
        if !first && self.ask.is_some() { self.clean_up_done(false); }
        self.first.clone()
    }
    fn change_cfg(&self, f: impl FnOnce(&mut Cfg)) {
        let mut cfg = Cfg::load(&self.paths.cfg); f(&mut cfg);
        if let Err(e) = cfg.save(&self.paths.cfg) { eprintln!("[launcher] {} could not be written ({e})", self.paths.cfg.display()); }
    }
}

/// The question about the build files after the first build, as launcher.cfg remembers it: a number: it is open, and so many bytes they take; the same with "again ": it was open once
/// before; "answered". Nothing: there was no first build with this launcher (an older installation is not asked).
const ASK: &str = "build.files";
fn asked(cfg: &Cfg) -> Option<u64> { let v = cfg.get(ASK)?; v.strip_prefix("again ").unwrap_or(v).parse().ok() }

impl Host for Real {
    fn need(&self) -> Need { self.need }
    fn saves(&self) -> Vec<Save> { self.saves.clone() }
    fn look(&mut self) {
        // a disc of the other edition was taken over: that one it is now
        let e = self.paths.chosen(); if e != self.paths.edition { self.use_edition(self.paths.with(e)); }
        setup::tidy(&self.paths); self.other = setup::other_here(&self.paths);
        let n = setup::need(&self.paths); self.here = setup::program(&self.paths).is_some(); self.playable = n != Need::Disc && setup::old_playable(&self.paths);
        self.need = match n {
            Need::Nothing if self.again => if self.here { Need::Build } else { Need::Program },
            Need::Build | Need::Program if self.old && self.playable => Need::Nothing, n => n };
        self.first_ended();
        self.saves = saves::list(&self.paths.saves()); self.options.read(); }
    fn copy(&mut self, from: &Path) {
        let (from, paths) = (from.to_path_buf(), self.paths.clone()); let (only, repair) = (matches!(self.need, Need::Program | Need::Repair), self.need == Need::Repair);
        self.start(move |s, _| if only { setup::take_program(&from, &paths, repair, s) } else { setup::take_disc(&from, &paths, s) });
    }
    fn program_here(&self) -> bool { self.here }
    fn ask_program(&mut self) { self.again = true; self.need = Need::Program; }
    fn old_game(&self) -> bool { self.playable }
    fn play_old(&mut self) -> bool { self.old = true; self.again = false; self.look(); setup::need(&self.paths) != Need::Nothing }
    fn other_edition(&self) -> Option<&'static str> { self.other.then_some(match self.paths.edition { Edition::Europe => "Play the American version", Edition::Usa => "Play the European version" }) }
    fn change_edition(&mut self) {
        self.stop(); let o = self.paths.other(); if let Err(e) = o.choose() { eprintln!("[launcher] {}: {e}", o.cfg.display()); } self.look();
    }
    fn build(&mut self, from_scratch: bool) {
        (self.old, self.again) = (false, false);
        let paths = self.paths.clone();
        let first = self.is_first();
        self.start(move |s, c| {
            // from the start: without the record of what is finished every stage runs again; the downloads stay
            let state = build::cache_dir(&paths).join("state.json");
            if from_scratch && state.exists() {
                if let Err(e) = std::fs::remove_file(&state) {
                    if let Ok(mut g) = s.lock() { g.error = Some(format!("{}: {e}", state.display())); g.finished = true; }
                    return;
                }
            }
            build::run_build(&paths, false, s, c);
            if let Some(n) = first.filter(|_| build::built_ok(&paths)) { n.store(build::files_size(&paths), Relaxed); }
        });
    }
    fn delete_build_files(&mut self) {
        let paths = self.paths.clone();
        self.start(move |s, _| { let r = build::delete_files(&paths); if let Ok(mut g) = s.lock() { g.error = r.err(); g.finished = true; } });
    }
    fn clean_up(&self) -> Option<u64> { self.ask }
    fn clean_up_done(&mut self, left: bool) {
        self.ask = None;
        self.change_cfg(|c| { let v = match c.get(ASK) { Some(v) if left && !v.starts_with("again ") => format!("again {v}"), _ => "answered".into() }; c.set(ASK, &v); });
    }
    fn stop(&mut self) {
        let Some(j) = self.job.take() else { return };
        // the build may be about to start its program: look until the thread has ended; the build also ends by itself with this program
        let t = Instant::now();
        while !j.thread.is_finished() && t.elapsed() < Duration::from_secs(5) {
            if let Ok(mut g) = j.child.lock() { if let Some(c) = g.as_mut() { build::kill_tree(c); } }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn work(&self) -> Option<Work> {
        if self.pretend.is_some() { return self.pretend.clone(); }
        let j = self.job.as_ref()?; let ended = j.thread.is_finished();
        let Ok(g) = j.shared.lock() else { return Some(Work { finished: true, error: Some("The work ended unexpectedly.".into()), ..Default::default() }) };
        let error = g.error.clone().or_else(|| (ended && !g.finished).then(|| "The work ended unexpectedly.".into()));
        Some(Work { text: g.file.clone(), stage: g.stage.clone(), part: (g.total > 0).then(|| (g.done as f64 / g.total as f64).min(1.0) as f32), finished: ended, error, warn: g.warn.clone(), missing: g.missing.clone() })
    }
    fn tools(&self) -> Vec<Tool> { self.tools.clone() }
    fn switch_tool(&mut self, i: usize) { if let Some(d) = owntools::tools().get(i) { self.change_tools(|c| { owntools::toggle(c, d.key); }); } }
    fn set_tool(&mut self, i: usize, folder: &Path) { if let Some(d) = owntools::tools().get(i) { let f = folder.display().to_string(); self.change_tools(|c| owntools::set_path(c, d.key, &f)); } }
    fn rows(&self, t: Topic) -> Vec<Row> { self.options.rows(t) }
    fn turn(&mut self, t: Topic, row: usize, up: bool) { self.options.turn(t, row, up); }
    fn bind(&mut self, t: Topic, row: usize, code: u32) -> bool { self.options.bind(t, row, code) }
    fn entries(&self, dir: Option<&Path>) -> Vec<(String, PathBuf, bool)> {
        let inside = |d: &Path| -> Vec<(String, PathBuf, bool)> {
            let mut v: Vec<_> = std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).filter(|e| !e.0.starts_with('.')).map(|(n, p)| { let f = p.is_dir(); (n, p, f) }).collect();
            v.sort_by_key(|e| (!e.2, e.0.to_lowercase())); v
        };
        if let Some(d) = dir { return inside(d); }
        let mut v = Vec::new(); let mut add = |p: PathBuf| if p.is_dir() && !v.iter().any(|e: &(String, PathBuf, bool)| e.1 == p) { v.push((p.display().to_string(), p, true)); };
        if let Some(h) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from) { add(h.join("Downloads")); add(h); }
        if cfg!(windows) { for d in b'C'..=b'Z' { add(PathBuf::from(format!("{}:\\", d as char))); } return v; }
        for base in ["/run/media", "/media", "/mnt"] { for (_, p, f) in inside(Path::new(base)) { if f { if base == "/run/media" { for (_, q, f) in inside(&p) { if f { add(q); } } } else { add(p); } } } }
        add("/".into()); v
    }
    fn data_folder(&self) -> String {
        let p = &self.paths.root;
        match std::env::var_os("HOME").and_then(|h| p.strip_prefix(h).ok().map(Path::to_path_buf)) { Some(r) if !cfg!(windows) => format!("~/{}", r.display()), _ => p.display().to_string() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::{Page, Pages};
    fn at(name: &str) -> Paths { let d = std::env::temp_dir().join(format!("rg-host-{name}-{}", std::process::id())); let _ = std::fs::remove_dir_all(&d); std::fs::create_dir_all(&d).unwrap(); Paths::at(d) }

    #[test]
    fn a_wrong_disc_is_said_on_the_page() {
        let paths = at("disc"); let root = paths.root.clone(); let empty = root.join("empty"); std::fs::create_dir_all(&empty).unwrap();
        let mut p = Pages::new(Real::new(paths)); assert_eq!(*p.page(), Page::Disc); p.picked(&empty);
        let t = Instant::now(); while *p.page() == Page::Copying { p.poll(); assert!(t.elapsed() < Duration::from_secs(20)); std::thread::sleep(Duration::from_millis(5)); }
        assert!(matches!(p.page(), Page::Failed { what, .. } if !what.is_empty()), "{:?}", p.page()); std::fs::remove_dir_all(root).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn stopping_ends_the_program_even_when_it_starts_late() {
        use std::os::unix::process::CommandExt;
        let paths = at("stop"); let root = paths.root.clone(); let mut r = Real::new(paths);
        r.start(|s, c| {
            std::thread::sleep(Duration::from_millis(300));
            *c.lock().unwrap() = Some(std::process::Command::new("sleep").arg("60").process_group(0).spawn().unwrap());
            loop { if c.lock().unwrap().as_mut().unwrap().try_wait().unwrap().is_some() { break; } std::thread::sleep(Duration::from_millis(10)); }
            s.lock().unwrap().finished = true;
        });
        let t = Instant::now(); r.stop(); assert!(t.elapsed() > Duration::from_millis(290) && t.elapsed() < Duration::from_secs(4)); assert!(r.work().is_none()); std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn a_thread_that_dies_is_a_failure() {
        let paths = at("dies"); let root = paths.root.clone(); let mut r = Real::new(paths); r.start(|_, _| panic!("on purpose"));
        let t = Instant::now(); while !r.work().unwrap().finished { assert!(t.elapsed() < Duration::from_secs(5)); std::thread::sleep(Duration::from_millis(5)); }
        assert!(r.work().unwrap().error.is_some()); std::fs::remove_dir_all(root).unwrap();
    }
    /// a build as the disk sees it: before it the game may be there, after it it is (or not)
    fn built(paths: &Paths, r: &mut Real, was_there: bool, ends_well: bool) {
        let g = build::game_dir(paths); std::fs::create_dir_all(&g).unwrap(); if was_there { std::fs::write(g.join("build-id.txt"), "x").unwrap(); }
        let n = r.is_first(); if ends_well { std::fs::write(g.join("build-id.txt"), "x").unwrap(); r.need = Need::Nothing; if let Some(n) = n { n.store(4_000_000_000, Relaxed); } }
        r.first_ended();
    }
    #[test]
    fn the_build_files_are_asked_about_once() {
        let paths = at("ask"); let root = paths.root.clone(); let again = || Real::new(paths.clone());
        let mut r = again(); assert_eq!(r.clean_up(), None, "an installation from before"); built(&paths, &mut r, false, false); assert_eq!(again().clean_up(), None, "a build that failed");
        built(&paths, &mut r, false, true); assert_eq!((r.clean_up(), again().clean_up()), (Some(4_000_000_000), Some(4_000_000_000)));
        // quit on the page: open at the next start, that once
        r.clean_up_done(true); assert_eq!(r.clean_up(), None); let mut r = again(); assert_eq!(r.clean_up(), Some(4_000_000_000)); r.clean_up_done(true); assert_eq!(again().clean_up(), None);
        built(&paths, &mut r, true, true); assert_eq!(again().clean_up(), None, "an update");
        // open, but an update comes first
        r.change_cfg(|c| c.set(ASK, "7")); let mut r = again(); assert_eq!(r.clean_up(), Some(7)); built(&paths, &mut r, true, true); assert_eq!(again().clean_up(), None);
        r.change_cfg(|c| c.set(ASK, "7")); let mut r = again(); r.clean_up_done(false); assert_eq!(again().clean_up(), None); std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn tools_are_kept() {
        let paths = at("tools"); let root = paths.root.clone(); let mut r = Real::new(paths.clone()); assert!(r.tools().iter().all(|t| !t.on && t.folder.is_none()));
        r.set_tool(0, Path::new("/opt/g")); assert_eq!(Real::new(paths.clone()).tools()[0], Tool { name: owntools::tools()[0].label.into(), on: true, folder: Some("/opt/g".into()) });
        r.switch_tool(0); assert!(!Real::new(paths).tools()[0].on); r.set_tool(99, Path::new("/x")); std::fs::remove_dir_all(root).unwrap();
    }
}
