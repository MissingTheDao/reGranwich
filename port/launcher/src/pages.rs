//! What the launcher's pages say and do, without a picture: the window draws a `View` and hands back what was pressed. Every page has a way back or out, the first
//! item is the one a player most likely wants, and nothing is lost without a question.
use crate::saves::Save;
use crate::setup::{Need, Start};
use crate::text::tr;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum Page { Disc, Copying, Building, Cleaning, Ready, Load, Setup, Set(Topic), Files, Browse(What, Option<PathBuf>), Tools, Ask(Question), Failed { what: String, retry: Box<Act> } }
/// what the launcher's own file list looks for: the disc (an image or a folder), or the folder of a tool
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What { Disc, Tool(usize) }
/// the pages of the menu's configuration; Keys: a player's keys (0, 1) or the controller's buttons (2)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Topic { Controls, Keys(u8), Video, More(u8), Sound, Language }
/// a setting's line: its name, what it stands at, and its number on the page
#[derive(Clone, Debug, PartialEq)]
pub struct Row { pub name: String, pub value: String, /** a word under the page while the line is chosen */ pub note: String, pub kind: Kind }
/// what choosing the line does: nothing (a heading), the next value, another page, waiting for a key or button, or this line becomes the chosen one
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind { Turn, Open(Topic), Wait, Pick }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Question { StopBuild, QuitBuild, BuildAgain, DeleteBuildFiles, /** once, after the first build */ CleanUp }
#[derive(Clone, Debug, PartialEq)]
pub enum Act { PickImage, PickFolder, Go(Page), Take(What, PathBuf), Play(Start), Build, BuildAgain, DeleteBuildFiles, Copy(PathBuf), OwnTool(usize), PickTool(usize), Row(Topic, usize, Kind), PlayOld, /** the other edition of the game */ Edition, StopBuild, KeepBuildFiles, Quit, QuitNow }

/// What the window has to do; everything else happens here.
#[derive(Clone, Debug, PartialEq)]
pub enum Out { Nothing, PickImage, PickFolder, PickToolFolder(usize), Start(Start), Quit }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key { Up, Down, Left, Right, Select, Back }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step { Done, Now, Open }

/// A running copy or build, as far as the pages need it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Work { pub text: String, pub stage: String, pub part: Option<f32>, pub finished: bool, pub error: Option<String>, pub warn: Vec<String>, pub missing: Vec<String> }
#[derive(Clone, Debug, PartialEq)]
pub struct Item { pub text: String, pub value: Option<String>, pub act: Act }
#[derive(Clone, Debug, PartialEq)]
pub struct Tool { pub name: String, pub on: bool, pub folder: Option<String> }

/// The launcher's side of the pages: the real one starts threads and reads the disk, the tests' one only answers.
pub trait Host {
    /// asked with every picture, as are the saves: the answer must be ready, not looked up on the disk
    fn need(&self) -> Need;
    fn saves(&self) -> Vec<Save>;
    /// looks at the disk again
    fn look(&mut self);
    /// the disc, or only the original program from it when `need` says so
    fn copy(&mut self, from: &Path);
    /// is the original program here, which every build reads?
    fn program_here(&self) -> bool;
    /// a build is wanted and it is not: `need` is Program from now on, until the build starts or the installed game is chosen
    fn ask_program(&mut self);
    /// the installed game can be played although a build waits
    fn old_game(&self) -> bool;
    /// the player wants that; true: an update waits
    fn play_old(&mut self) -> bool;
    /// the other edition is here too: its line in the menu
    fn other_edition(&self) -> Option<&'static str>;
    /// plays that one from now on
    fn change_edition(&mut self);
    fn build(&mut self, from_scratch: bool);
    /// deletes what only the build needs: its tools, downloads and what it made on the way
    fn delete_build_files(&mut self);
    /// the first build has just ended (or its question was left open): the bytes its files take; None: nothing to ask
    fn clean_up(&self) -> Option<u64>;
    /// the question is answered, or (`left`) the player quit on its page: then it is asked at the next start, that once
    fn clean_up_done(&mut self, left: bool);
    /// ends the build with everything it started
    fn stop(&mut self);
    /// None when no copy or build was started
    fn work(&self) -> Option<Work>;
    fn tools(&self) -> Vec<Tool>;
    fn switch_tool(&mut self, i: usize);
    fn set_tool(&mut self, i: usize, folder: &Path);
    fn data_folder(&self) -> String;
    /// what is in a folder: (name, path, is it a folder); None: the places to start from (home, drives)
    fn entries(&self, dir: Option<&Path>) -> Vec<(String, PathBuf, bool)>;
    /// the settings of a page, read when it is opened
    fn rows(&self, t: Topic) -> Vec<Row>;
    /// the next (or previous) value of a line, or this line as the chosen one; kept at once
    fn turn(&mut self, t: Topic, row: usize, up: bool);
    /// the key (DirectInput number) or controller button for a line that waits; false: it cannot be used
    fn bind(&mut self, t: Topic, row: usize, code: u32) -> bool;
}

#[derive(Clone, Debug, PartialEq)]
pub struct View { pub title: String, pub body: Vec<String>, pub small: Vec<String>, pub items: Vec<Item>, pub selected: usize, pub steps: Vec<(&'static str, Step)>, pub part: Option<f32>, /** a word in the lower left corner */ pub corner: Option<String>, /** the page waits for a key or button for the chosen line */ pub waiting: bool }

/// The build's steps as the page numbers them, with the names the build driver uses.
const STEPS: [(&str, &[&str]); 8] = [("Check", &["preflight"]), ("Download tools", &["fetch"]), ("Unpack tools", &["unpack"]), ("Install Rust", &["rust"]), ("Read the game program", &["decompile"]),
    ("Generate the code", &["gen"]), ("Compile", &["cargo"]), ("Install", &["install", "cleanup"])];

pub struct Pages<H> { pub host: H, page: Page, selected: usize, notes: Vec<String>, waiting: bool, /** after the clean-up: the title page, not the game files */ first: bool, /** the pages above this one and what was chosen there */ above: Vec<(Page, usize)> }

impl<H: Host> Pages<H> {
    /// The page follows from what is there: no disc yet, a build to make (also after an update: it starts by itself), or ready.
    pub fn new(host: H) -> Pages<H> { let mut p = Pages { host, page: Page::Disc, selected: 0, notes: Vec::new(), waiting: false, first: false, above: Vec::new() }; p.home(); p }

    pub fn page(&self) -> &Page { &self.page }
    /// a page by itself (tests of the window)
    pub fn show(&mut self, p: Page) { self.page = p; self.selected = 0; }
    /// a page opens at its first item; going back, at the item that led away from it
    fn go(&mut self, p: Page) {
        self.waiting = false;
        match self.above.iter().position(|a| a.0 == p) {
            Some(k) => { self.selected = self.above[k].1; self.above.truncate(k); }
            None => { self.above.push((self.page.clone(), self.selected)); self.selected = 0; }
        }
        self.page = p;
    }
    fn home(&mut self) {
        match self.host.need() { Need::Disc | Need::Program | Need::Repair => self.go(Page::Disc), Need::Build => self.build(false), Need::Nothing => self.go(if self.host.clean_up().is_some() { Page::Ask(Question::CleanUp) } else { Page::Ready }) }
        self.above.clear();
    }
    fn build(&mut self, from_scratch: bool) {
        if !self.host.program_here() { self.host.ask_program(); self.go(Page::Disc); self.above.clear(); return; }
        self.notes.clear(); self.host.build(from_scratch); self.go(Page::Building); self.above.clear(); }

    fn edition_item(&self) -> Option<Item> { self.host.other_edition().map(|w| Item { text: tr(w).into(), value: None, act: Act::Edition }) }
    fn items(&self) -> Vec<Item> {
        let i = |w: &'static str, a: Act| Item { text: tr(w).to_string(), value: None, act: a }; let s = |text: String, act: Act| Item { text, value: None, act };
        match &self.page {
            Page::Disc => {
                let mut v = vec![i("Disc image", Act::PickImage), i("Disc or folder", Act::PickFolder)];
                match self.host.need() { Need::Program if self.host.old_game() => v.push(i("Play the installed version", Act::PlayOld)), Need::Program | Need::Repair => {} _ => v.push(i("Own tools", Act::Go(Page::Tools))) }
                if self.host.need() != Need::Nothing { v.extend(self.edition_item()); }
                // reached from Setup, with the game already there
                v.push(if self.host.need() != Need::Nothing { i("Quit", Act::Quit) } else { i("Back", Act::Go(Page::Files)) });
                v
            }
            Page::Copying | Page::Cleaning => vec![],
            Page::Building => vec![i("Cancel", Act::Go(Page::Ask(Question::StopBuild)))],
            Page::Ready => {
                vec![i("1 Player", Act::Play(Start::One)), i("2 Players", Act::Play(Start::Two)), i("Load game", Act::Go(Page::Load)), i("Setup", Act::Go(Page::Setup)), i("Quit", Act::Quit)]
            }
            Page::Load => self.host.saves().into_iter().map(|g| s(g.text, Act::Play(Start::Load(g.slot)))).chain([i("Back", Act::Go(Page::Ready))]).collect(),
            // the order they stand in on the menu's page, left to right
            Page::Setup => vec![i("Controls", Act::Go(Page::Set(Topic::Controls))), i("Video", Act::Go(Page::Set(Topic::Video))), i("Language", Act::Go(Page::Set(Topic::Language))), i("Sound", Act::Go(Page::Set(Topic::Sound))),
                i("Game files", Act::Go(Page::Files)), i("Back", Act::Go(Page::Ready))],
            Page::Set(t) => self.host.rows(*t).into_iter().enumerate().map(|(k, r)| Item { text: r.name, value: Some(r.value).filter(|v| !v.is_empty()), act: Act::Row(*t, k, r.kind) }).chain([i("Back", Act::Go(over(*t)))]).collect(),
            Page::Files => self.edition_item().into_iter().chain([i("Own tools", Act::Go(Page::Tools)), i("Build again", Act::Go(Page::Ask(Question::BuildAgain))), i("Delete build files", Act::Go(Page::Ask(Question::DeleteBuildFiles))), i("Another disc", Act::Go(Page::Disc)), i("Back", Act::Go(Page::Setup))]).collect(),
            Page::Browse(w, dir) => {
                let from = match w { What::Disc => Page::Disc, What::Tool(_) => Page::Tools }; let mut v = Vec::new();
                if let Some(d) = dir {
                    v.push(i("Take this folder", Act::Take(*w, d.clone())));
                    v.push(i("One folder up", Act::Go(Page::Browse(*w, d.parent().map(Path::to_path_buf).filter(|_| !self.host.entries(None).iter().any(|p| p.1 == *d))))));
                }
                for (name, path, folder) in self.host.entries(dir.as_deref()) {
                    if folder { v.push(s(format!("{}{}", name.trim_end_matches(['/', '\\']), std::path::MAIN_SEPARATOR), Act::Go(Page::Browse(*w, Some(path))))); }
                    else if *w == What::Disc && path.extension().is_some_and(|e| ["cue", "bin", "iso"].iter().any(|x| e.eq_ignore_ascii_case(x))) { v.push(s(name, Act::Take(*w, path))); }
                }
                v.push(i("Back", Act::Go(from))); v
            }
            Page::Tools => {
                let mut v = Vec::new();
                for (k, t) in self.host.tools().into_iter().enumerate() {
                    if t.folder.is_some() { v.push(s(format!("{}: {}", t.name, tr(if t.on { "own" } else { "download" })), Act::OwnTool(k))); }
                    v.push(s(format!("{}: {}", t.name, tr("folder")), Act::PickTool(k)));
                }
                if self.host.need() == Need::Build && self.host.old_game() { v.push(i("Play the installed version", Act::PlayOld)); }
                if self.host.need() == Need::Build { v.extend(self.edition_item()); }
                v.push(match self.host.need() { Need::Disc | Need::Program | Need::Repair => i("Back", Act::Go(Page::Disc)), Need::Build => i("Build", Act::Build), Need::Nothing => i("Back", Act::Go(Page::Files)) });
                v
            }
            // the harmless answer first
            Page::Ask(Question::StopBuild) => vec![i("Go on building", Act::Go(Page::Building)), i("Stop", Act::StopBuild)],
            Page::Ask(Question::QuitBuild) => vec![i("Go on building", Act::Go(Page::Building)), i("Quit", Act::QuitNow)],
            Page::Ask(Question::BuildAgain) => vec![i("Back", Act::Go(Page::Files)), i("Build again", Act::BuildAgain)],
            Page::Ask(Question::DeleteBuildFiles) => vec![i("Back", Act::Go(Page::Files)), i("Delete", Act::DeleteBuildFiles)],
            Page::Ask(Question::CleanUp) => vec![i("Keep", Act::KeepBuildFiles), i("Delete", Act::DeleteBuildFiles)],
            Page::Failed { retry, .. } => {
                let mut v = vec![i("Try again", (**retry).clone())];
                if **retry == Act::Build { v.push(i("Own tools", Act::Go(Page::Tools))); if self.host.need() != Need::Nothing && self.host.old_game() { v.push(i("Play the installed version", Act::PlayOld)); } } else if **retry == Act::DeleteBuildFiles { v.push(i("Back", Act::Go(self.cleaned()))); } else { v.push(i("Another disc", Act::Go(Page::Disc))); }
                if **retry != Act::DeleteBuildFiles { v.extend(self.edition_item()); }
                v.push(i("Quit", Act::Quit));
                v
            }
        }
    }

    pub fn view(&self) -> View {
        let items = self.items(); let t = |s: &'static str| tr(s).to_string();
        let mut v = View { title: String::new(), body: vec![], small: vec![], selected: self.selected.min(items.len().saturating_sub(1)), items, steps: vec![], part: None, corner: None, waiting: self.waiting };
        let work = self.host.work().unwrap_or_default();
        match &self.page {
            Page::Disc => {
                v.title = t("Your disc, please");
                if let n @ (Need::Program | Need::Repair) = self.host.need() {
                    v.body.push(t(if n == Need::Program { "The game has to be built again, which needs your disc once more. Choose its disc image (.cue, .bin or .iso), or the inserted disc or a folder with its files." }
                        else { "A file of the game is missing or damaged; your disc is needed once more to make it again. Choose its disc image (.cue, .bin or .iso), or the inserted disc or a folder with its files." }));
                    v.small.push(t("Only the game's program is read from it. Your saved games and settings stay.")); return v;
                }
                v.body.push(t("Choose your PC disc of Bugs Bunny & Taz: Time Busters, the European or the American one: its disc image (.cue, .bin or .iso), or the inserted disc or a folder with its files. You can also drop it on this window."));
                v.small.push(t("The files are copied once (about 510 MB) and checked. Nothing is sent anywhere."));
                v.small.push(format!("{} {}", tr("Data folder:"), self.host.data_folder()));
            }
            Page::Copying => { v.title = t("Copying the disc"); v.body.push(work.text); v.part = work.part; }
            Page::Cleaning => { v.title = t("Delete build files"); v.body.push(t("Cleaning up")); }
            Page::Building => {
                v.title = t("Building the game"); v.body.push(work.text); v.part = work.part;
                let now = STEPS.iter().position(|(_, names)| names.contains(&work.stage.as_str()));
                v.steps = STEPS.iter().enumerate().map(|(k, (n, _))| (tr(n), match now { Some(x) if k < x => Step::Done, Some(x) if k == x => Step::Now, _ => Step::Open })).collect();
                v.small.push(t("Only once: a few minutes to half an hour, plus the downloads from the official sites."));
            }
            Page::Ready => { v.title = t("Ready to play"); v.small = self.notes.clone();
                // with both editions here: which one this is
                if let Some(o) = self.host.other_edition() { v.corner = Some(t(if o == "Play the American version" { "European version" } else { "American version" })); }
            }
            Page::Load => { v.title = t("Load game"); if v.items.len() == 1 { v.body.push(t("There are no saved games yet.")); } }
            Page::Setup => v.title = t("Setup"),
            Page::Set(q) => {
                v.title = t(match q { Topic::Controls => "Controls", Topic::Keys(0) => "Player one", Topic::Keys(1) => "Player two", Topic::Keys(_) => "Controller", Topic::Video | Topic::More(_) => "Video", Topic::Sound => "Sound", Topic::Language => "Language" });
                if let Some(r) = self.host.rows(*q).get(v.selected).filter(|r| !r.note.is_empty()) { v.small.push(r.note.clone()); }
                if self.waiting { v.small.push(t(if *q == Topic::Keys(2) { "Press the new button. Esc: leave it as it is." } else { "Press the new key. Esc: leave it as it is." })); }
            }
            Page::Files => { v.title = t("Game files"); v.small.extend(self.notes.iter().cloned()); v.small.push(format!("{} {}", tr("Data folder:"), self.host.data_folder())); }
            Page::Browse(w, dir) => {
                v.title = t(match w { What::Disc => "Your disc, please", What::Tool(_) => "Own tools" });
                if let Some(d) = dir { v.body.push(d.display().to_string()); }
            }
            Page::Tools => {
                v.title = t("Own tools"); v.body.push(t("The build downloads its tools. If you have them already, or a download does not work, choose their folders here."));
                v.small = self.host.tools().into_iter().filter_map(|x| x.folder.map(|f| format!("{}: {f}", x.name))).collect();
            }
            Page::Ask(q) => {
                v.title = t(match q { Question::StopBuild => "Stop the build?", Question::QuitBuild => "Quit during the build?", Question::BuildAgain => "Build again?", Question::DeleteBuildFiles => "Delete build files?", Question::CleanUp => "The game is ready" });
                if *q == Question::CleanUp { v.body.push(tr("Delete the build files? They take {} GB. The game, your saved games and settings stay. A later update downloads the tools again and asks for your disc.").replace("{}", &gigabytes(self.host.clean_up().unwrap_or(0)))); return v; }
                v.body.push(t(match q { Question::BuildAgain => "The game is built from the start, which takes as long as the first time. Your saved games and settings stay.",
                    Question::DeleteBuildFiles => "The tools and leftovers of the build are deleted, 4 to 5 GB. The game, your saved games and settings stay. A later build, after an update for example, downloads the tools again and asks for your disc.",
                    _ => "What is finished is kept; the next build goes on from there." }));
            }
            Page::Failed { what, .. } => {
                v.title = t(if work.missing.is_empty() { "Something went wrong" } else { "The download stopped" }); v.body.push(what.clone());
                if !work.missing.is_empty() { v.small.push(format!("{} {}", tr("Not downloaded:"), work.missing.join(", "))); }
            }
        }
        v
    }

    pub fn key(&mut self, k: Key) -> Out {
        if self.waiting { if k == Key::Back { self.waiting = false; } return Out::Nothing; }
        let items = self.items(); let n = items.len();
        if let (Key::Left | Key::Right, Some(Item { act: Act::Row(t, r, Kind::Turn), .. })) = (k, items.get(self.selected)) { self.host.turn(*t, *r, k == Key::Right); return Out::Nothing; }
        match k {
            Key::Select => match items.get(self.selected.min(n.saturating_sub(1))) { Some(i) => self.act(i.act.clone()), None => Out::Nothing },
            Key::Back => self.back(),
            // sideways through a long list: a page of it
            Key::Left | Key::Right if matches!(self.page, Page::Browse(..) | Page::Load) => { let s = self.selected.min(n - 1); self.selected = if k == Key::Left { s.saturating_sub(10) } else { (s + 10).min(n - 1) }; Out::Nothing }
            _ if n == 0 => Out::Nothing,
            Key::Up | Key::Left => { self.selected = (self.selected.min(n - 1) + n - 1) % n; Out::Nothing }
            Key::Down | Key::Right => { self.selected = (self.selected.min(n - 1) + 1) % n; Out::Nothing }
        }
    }
    /// a key (DirectInput number) or a controller button (100 and up) while a line waits for one
    pub fn code(&mut self, code: u32) {
        let Some(Item { act: Act::Row(t, r, _), .. }) = self.items().get(self.selected).cloned() else { return };
        if self.waiting && self.host.bind(t, r, code) { self.waiting = false; }
    }
    pub fn waiting(&self) -> bool { self.waiting }
    /// the mouse on an item, and its click
    pub fn point(&mut self, i: usize) { if !self.waiting && i < self.items().len() { self.selected = i; } }
    pub fn click(&mut self, i: usize) -> Out { match self.items().get(i) { _ if self.waiting => Out::Nothing, Some(x) => { self.selected = i; self.act(x.act.clone()) } None => Out::Nothing } }

    fn back(&mut self) -> Out {
        match &self.page {
            Page::Copying | Page::Cleaning => Out::Nothing,
            Page::Building => self.act(Act::Go(Page::Ask(Question::StopBuild))),
            Page::Ask(Question::BuildAgain | Question::DeleteBuildFiles) => self.act(Act::Go(Page::Files)),
            Page::Ask(Question::CleanUp) => self.act(Act::KeepBuildFiles),
            Page::Set(t) => { let to = over(*t); self.act(Act::Go(to)) }
            Page::Files => self.act(Act::Go(Page::Setup)),
            Page::Browse(What::Disc, _) => self.act(Act::Go(Page::Disc)), Page::Browse(..) => self.act(Act::Go(Page::Tools)),
            Page::Ask(_) => self.act(Act::Go(Page::Building)),
            Page::Ready | Page::Failed { .. } => self.leave(),
            Page::Load | Page::Setup => self.act(Act::Go(Page::Ready)),
            Page::Disc if self.host.need() != Need::Nothing => self.leave(),
            Page::Disc => self.act(Act::Go(Page::Files)),
            // never into a build by going back
            Page::Tools => match self.host.need() { Need::Disc | Need::Program | Need::Repair => self.act(Act::Go(Page::Disc)), Need::Build => self.act(Act::Quit), Need::Nothing => self.act(Act::Go(Page::Files)) },
        }
    }
    /// one press too many on the way back does not close the launcher: first onto its Quit, then out
    fn leave(&mut self) -> Out { let q = self.items().len() - 1; if self.selected == q { return self.act(Act::Quit); } self.selected = q; Out::Nothing }
    /// the window's close button: at once, but for a running build
    pub fn close(&mut self) -> Out { self.act(Act::Quit) }

    /// the launcher's own file list, for a player with a controller and where the system has no file window
    pub fn browse(&mut self, w: What) { self.go(Page::Browse(w, None)); }
    /// back from the game; `what`: it did not end well
    pub fn ended(&mut self, what: Option<String>) { self.host.look(); if self.host.need() == Need::Nothing { self.notes = what.into_iter().collect(); self.page = Page::Ready; self.selected = 0; self.above.clear(); } else { self.home(); } }

    pub fn host_working(&self) -> bool { self.working() }
    /// where the clean-up goes back to
    fn cleaned(&self) -> Page { if self.first { Page::Ready } else { Page::Files } }
    fn working(&self) -> bool { self.host.work().is_some_and(|w| !w.finished) }

    fn act(&mut self, a: Act) -> Out {
        match a {
            Act::PickImage => return Out::PickImage,
            Act::PickFolder => return Out::PickFolder,
            Act::PickTool(i) => return Out::PickToolFolder(i),
            Act::OwnTool(i) => self.host.switch_tool(i),
            Act::Go(p) => {
                self.go(p);
                // the build may have ended while its question was on the screen
                if self.page == Page::Building { self.poll(); }
            }
            Act::Take(What::Disc, p) => { self.go(Page::Disc); self.picked(&p); }
            Act::Take(What::Tool(i), p) => { self.go(Page::Tools); self.tool_picked(i, &p); }
            Act::Row(_, _, Kind::Open(t)) => self.go(Page::Set(t)),
            Act::Row(_, _, Kind::Wait) => self.waiting = true,
            Act::Row(t, r, _) => self.host.turn(t, r, true),
            Act::Play(s) => {
                self.host.look();
                if self.host.need() != Need::Nothing { self.home(); return Out::Nothing; }
                return Out::Start(s);
            }
            Act::PlayOld => { let waits = self.host.play_old(); self.home(); self.notes = if waits { vec![tr("This is the version from before the update. The update goes on at the next start.").into()] } else { vec![] }; }
            Act::Edition => { self.host.change_edition(); self.home(); }
            Act::Build => self.build(false),
            Act::BuildAgain => self.build(true),
            Act::KeepBuildFiles => { self.host.clean_up_done(false); self.home(); }
            Act::DeleteBuildFiles => {
                if self.page == Page::Ask(Question::CleanUp) { self.host.clean_up_done(false); self.first = true; } else if !matches!(self.page, Page::Failed { .. }) { self.first = false; }
                self.notes.clear(); self.host.delete_build_files(); let to = self.cleaned(); self.go(to); self.page = Page::Cleaning;
            }
            Act::Copy(p) => self.picked(&p),
            Act::StopBuild => { self.host.stop(); self.go(Page::Tools); }
            Act::Quit if self.working() && matches!(self.page, Page::Building | Page::Ask(_)) => self.go(Page::Ask(Question::QuitBuild)),
            Act::Quit | Act::QuitNow => { if self.page == Page::Ask(Question::CleanUp) { self.host.clean_up_done(true); } self.host.stop(); return Out::Quit; }
        }
        Out::Nothing
    }

    /// a disc image, drive or folder from the file window, or dropped on ours; only taken where the page asks for one
    pub fn picked(&mut self, from: &Path) {
        if matches!(self.page, Page::Disc) || matches!(&self.page, Page::Failed { retry, .. } if matches!(**retry, Act::Copy(_))) { self.host.copy(from); self.go(Page::Copying); self.notes = vec![from.display().to_string()]; }
    }
    pub fn tool_picked(&mut self, i: usize, folder: &Path) { if self.page == Page::Tools { self.host.set_tool(i, folder); } }

    /// looks at the running work; call it with every picture
    pub fn poll(&mut self) {
        if !matches!(self.page, Page::Copying | Page::Building | Page::Cleaning | Page::Ask(Question::StopBuild | Question::QuitBuild)) { return; }
        let Some(w) = self.host.work().filter(|w| w.finished) else { return };
        self.host.look();
        if self.page == Page::Cleaning {
            match w.error { Some(what) => self.go(Page::Failed { what, retry: Box::new(Act::DeleteBuildFiles) }), None => { self.notes = vec![tr("The build files are deleted.").into()]; self.page = self.cleaned(); self.selected = 0; } }
            return;
        }
        match (w.error, self.page == Page::Copying) {
            (Some(what), true) => { let from = PathBuf::from(self.notes.first().cloned().unwrap_or_default()); self.go(Page::Failed { what, retry: Box::new(Act::Copy(from)) }); }
            (Some(what), false) => self.go(Page::Failed { what, retry: Box::new(Act::Build) }),
            // the build follows the copy by itself
            (None, true) => self.home(),
            (None, false) if self.host.need() == Need::Nothing => { self.notes = w.warn; self.home(); }
            // never round and round: a build that says it is done and leaves nothing is a failure
            (None, false) => self.go(Page::Failed { what: tr("The build ended, but the game is not there.").into(), retry: Box::new(Act::Build) }),
        }
    }
}

/// one place after the point, as the language writes it
fn gigabytes(n: u64) -> String { let s = format!("{:.1}", (n as f64 / 1e9).max(0.1)); if crate::text::language() == 0 { s } else { s.replace('.', ",") } }
/// the page a settings page goes back to
fn over(t: Topic) -> Page { match t { Topic::Keys(_) => Page::Set(Topic::Controls), Topic::More(_) => Page::Set(Topic::Video), _ => Page::Setup } }

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct State { disc: bool, built: bool, no_program: bool, asked: bool, old: bool, playing_old: bool, saves: Vec<Save>, work: Option<Work>, log: Vec<String>, tool: Option<String>, tool_on: bool, value: i32, ask: Option<u64>, other: bool }
    #[derive(Clone, Default)]
    struct Fake(Rc<RefCell<State>>);
    impl Host for Fake {
        fn need(&self) -> Need { let s = self.0.borrow(); if !s.disc { Need::Disc } else if s.playing_old || s.built && !s.asked { Need::Nothing } else if s.no_program { Need::Program } else { Need::Build } }
        fn program_here(&self) -> bool { !self.0.borrow().no_program }
        fn ask_program(&mut self) { self.0.borrow_mut().asked = true; }
        fn old_game(&self) -> bool { self.0.borrow().old }
        fn play_old(&mut self) -> bool { let mut s = self.0.borrow_mut(); s.playing_old = true; s.asked = false; !s.built }
        fn other_edition(&self) -> Option<&'static str> { self.0.borrow().other.then_some("Play the American version") }
        fn change_edition(&mut self) { let mut s = self.0.borrow_mut(); s.log.push("edition".into()); s.built = !s.built; }
        fn saves(&self) -> Vec<Save> { self.0.borrow().saves.clone() }
        fn look(&mut self) {}
        fn copy(&mut self, from: &Path) { let mut s = self.0.borrow_mut(); s.log.push(format!("copy {}", from.display())); s.work = Some(Work::default()); }
        fn build(&mut self, a: bool) { let mut s = self.0.borrow_mut(); s.log.push(format!("build {a}")); s.work = Some(Work::default()); }
        fn delete_build_files(&mut self) { let mut s = self.0.borrow_mut(); s.log.push("delete".into()); s.work = Some(Work::default()); }
        fn clean_up(&self) -> Option<u64> { self.0.borrow().ask }
        fn clean_up_done(&mut self, left: bool) { let mut s = self.0.borrow_mut(); s.log.push(if left { "left" } else { "answered" }.into()); s.ask = None; }
        fn stop(&mut self) { let mut s = self.0.borrow_mut(); if s.work.as_ref().is_some_and(|w| !w.finished) { s.log.push("stop".into()); } s.work = None; }
        fn work(&self) -> Option<Work> { self.0.borrow().work.clone() }
        fn tools(&self) -> Vec<Tool> { let s = self.0.borrow(); vec![Tool { name: "Rust".into(), on: s.tool_on, folder: s.tool.clone() }] }
        fn switch_tool(&mut self, _: usize) { let mut s = self.0.borrow_mut(); s.tool_on = !s.tool_on; }
        fn set_tool(&mut self, _: usize, f: &Path) { let mut s = self.0.borrow_mut(); s.tool = Some(f.display().to_string()); s.tool_on = true; }
        fn data_folder(&self) -> String { "~/x".into() }
        fn entries(&self, dir: Option<&Path>) -> Vec<(String, PathBuf, bool)> {
            match dir { None => vec![("home".into(), "/h".into(), true)], Some(_) => vec![("sub".into(), "/h/sub".into(), true), ("a.CUE".into(), "/h/a.CUE".into(), false), ("b.txt".into(), "/h/b.txt".into(), false)] }
        }
        fn rows(&self, t: Topic) -> Vec<Row> {
            let r = |n: &str, v: String, kind| Row { name: n.into(), value: v, note: String::new(), kind }; let v = self.0.borrow().value;
            match t { Topic::Controls => vec![r("one", String::new(), Kind::Open(Topic::Keys(0)))], Topic::Keys(_) => vec![r("jump", v.to_string(), Kind::Wait)], _ => vec![r("a", v.to_string(), Kind::Turn), r("b", String::new(), Kind::Pick)] }
        }
        fn turn(&mut self, _: Topic, row: usize, up: bool) { let mut s = self.0.borrow_mut(); s.value = if row == 1 { 50 } else if up { s.value + 1 } else { s.value - 1 }; }
        fn bind(&mut self, _: Topic, _: usize, code: u32) -> bool { if code == 1 { return false; } self.0.borrow_mut().value = code as i32; true }
    }
    fn at(disc: bool, built: bool) -> (Pages<Fake>, Rc<RefCell<State>>) {
        let f = Fake(Rc::new(RefCell::new(State { disc, built, ..Default::default() }))); let s = f.0.clone(); (Pages::new(f), s)
    }
    #[test]
    fn the_other_edition_is_offered_where_it_helps() {
        let (mut p, s) = at(true, true); let has = |p: &Pages<Fake>| p.view().items.iter().position(|i| i.act == Act::Edition);
        p.show(Page::Files); assert_eq!(has(&p), None); s.borrow_mut().other = true; let k = has(&p).unwrap();
        // the other one is not built yet: its build starts; stopped, the way back is there
        p.click(k); assert_eq!((p.page(), s.borrow().log.join(",")), (&Page::Building, "edition,build false".to_string()));
        p.act(Act::StopBuild); let k = has(&p).unwrap(); p.click(k); assert_eq!((p.page(), p.view().corner.as_deref()), (&Page::Ready, Some("European version")));
        p.show(Page::Disc); assert_eq!(has(&p), None, "with a game that is ready the switch is one page up"); s.borrow_mut().disc = false; assert!(has(&p).is_some());
    }
    fn end(s: &Rc<RefCell<State>>, error: Option<&str>) { s.borrow_mut().work = Some(Work { finished: true, error: error.map(Into::into), ..Default::default() }); }
    fn press(p: &mut Pages<Fake>, word: &str) -> Out { let word = &word.replace('/', std::path::MAIN_SEPARATOR_STR); let i = p.view().items.iter().position(|x| x.text == *word).unwrap_or_else(|| panic!("no {word} on {:?}", p.page())); p.click(i) }

    #[test]
    fn from_the_disc_to_the_game() {
        let (mut p, s) = at(false, false); assert_eq!(*p.page(), Page::Disc); assert_eq!(p.key(Key::Select), Out::PickImage);
        p.picked(Path::new("/a.cue")); assert_eq!(*p.page(), Page::Copying); p.poll(); assert_eq!(*p.page(), Page::Copying); assert_eq!(p.key(Key::Back), Out::Nothing);
        s.borrow_mut().disc = true; end(&s, None); p.poll(); assert_eq!(*p.page(), Page::Building);
        s.borrow_mut().work = Some(Work { stage: "gen".into(), part: Some(0.5), ..Default::default() }); p.poll();
        let v = p.view(); assert_eq!((v.steps[4].1, v.steps[5].1, v.steps[6].1, v.part), (Step::Done, Step::Now, Step::Open, Some(0.5)));
        s.borrow_mut().built = true; end(&s, None); p.poll(); assert_eq!(*p.page(), Page::Ready); assert_eq!(p.key(Key::Select), Out::Start(Start::One));
        assert_eq!(s.borrow().log, ["copy /a.cue", "build false"]);
    }
    #[test]
    fn an_update_without_the_program_asks_for_the_disc() {
        let (mut p, s) = at(true, false); s.borrow_mut().no_program = true; p.home(); assert_eq!(*p.page(), Page::Disc); assert!(p.view().body[0].contains("built again") && p.view().items.len() == 3); assert_eq!(p.key(Key::Back), Out::Nothing); assert_eq!(p.key(Key::Back), Out::Quit);
        p.picked(Path::new("/a.cue")); s.borrow_mut().no_program = false; end(&s, None); p.poll(); assert_eq!(*p.page(), Page::Building);
        // a failed one, with a game there: it can be played as it is
        s.borrow_mut().old = true; end(&s, Some("no")); p.poll(); press(&mut p, "Play the installed version"); assert_eq!(*p.page(), Page::Ready); assert_eq!(p.view().small.len(), 1); assert_eq!(p.key(Key::Select), Out::Start(Start::One));
        // "Build again" after the build files were deleted
        let (mut p, s) = at(true, true); { let mut s = s.borrow_mut(); s.no_program = true; s.old = true; } p.show(Page::Ask(Question::BuildAgain)); press(&mut p, "Build again"); assert_eq!(*p.page(), Page::Disc);
        press(&mut p, "Play the installed version"); assert_eq!(*p.page(), Page::Ready); assert!(p.view().small.is_empty()); assert!(!s.borrow().log.contains(&"build true".to_string()));
    }
    #[test]
    fn an_update_builds_by_itself_and_stays_asked_before_it_stops() {
        let (mut p, s) = at(true, false); assert_eq!(*p.page(), Page::Building);
        assert_eq!(p.close(), Out::Nothing); assert_eq!(*p.page(), Page::Ask(Question::QuitBuild)); assert_eq!(p.key(Key::Select), Out::Nothing); assert_eq!(*p.page(), Page::Building);
        p.key(Key::Back); assert_eq!(*p.page(), Page::Ask(Question::StopBuild)); assert_eq!(press(&mut p, "Stop"), Out::Nothing); assert_eq!(*p.page(), Page::Tools);
        assert_eq!(s.borrow().log, ["build false", "stop"]); press(&mut p, "Build"); assert_eq!(*p.page(), Page::Building);
        p.close(); assert_eq!(press(&mut p, "Quit"), Out::Quit); assert_eq!(s.borrow().log.last().unwrap(), "stop");
    }
    #[test]
    fn a_build_that_ends_under_the_question() {
        let (mut p, s) = at(true, false); p.key(Key::Back); s.borrow_mut().built = true; end(&s, None); p.poll(); assert_eq!(*p.page(), Page::Ready);
        let (mut p, s) = at(true, false); p.key(Key::Back); s.borrow_mut().built = true; end(&s, None); press(&mut p, "Go on building"); assert_eq!(*p.page(), Page::Ready);
    }
    #[test]
    fn failures_say_what_and_offer_the_same_again() {
        let (mut p, s) = at(false, false); p.picked(Path::new("/b.iso")); end(&s, Some("not the disc")); p.poll(); assert_eq!(p.view().body, ["not the disc"]);
        press(&mut p, "Try again"); assert_eq!(*p.page(), Page::Copying); assert_eq!(s.borrow().log, ["copy /b.iso", "copy /b.iso"]);
        let (mut p, s) = at(true, false); end(&s, Some("no network")); p.poll(); assert_eq!(p.view().body, ["no network"]); press(&mut p, "Try again"); assert_eq!(s.borrow().log.len(), 2);
        assert_eq!(p.view().title, "Building the game"); s.borrow_mut().work = Some(Work { finished: true, error: Some("x".into()), missing: vec!["a.zip".into()], ..Default::default() }); p.poll(); assert_eq!(p.view().title, "The download stopped"); press(&mut p, "Try again"); s.borrow_mut().log.pop();
        end(&s, None); p.poll(); assert!(matches!(p.page(), Page::Failed { .. }), "done without a game"); assert_eq!(p.view().title, "Something went wrong"); assert_eq!(s.borrow().log.len(), 2, "no build by itself");
        assert_eq!(p.close(), Out::Quit);
    }
    #[test]
    fn saved_games_and_setup() {
        let (mut p, s) = at(true, true); press(&mut p, "Load game"); assert_eq!((p.view().items.len(), p.view().body.len()), (1, 1)); p.key(Key::Select); assert_eq!((p.page().clone(), p.view().selected), (Page::Ready, 2));
        s.borrow_mut().saves = vec![Save { slot: 3, text: "monday".into(), level: 4, two_players: false }]; press(&mut p, "Load game"); assert_eq!(p.key(Key::Select), Out::Start(Start::Load(3)));
        assert_eq!(p.key(Key::Back), Out::Nothing); assert_eq!(*p.page(), Page::Ready); press(&mut p, "Setup"); press(&mut p, "Game files"); press(&mut p, "Another disc"); p.key(Key::Back); assert_eq!((p.page().clone(), p.view().selected), (Page::Files, 3));
        press(&mut p, "Build again"); assert_eq!(p.view().selected, 0); p.key(Key::Select); assert_eq!(*p.page(), Page::Files, "the first answer builds nothing"); assert!(s.borrow().log.is_empty());
        press(&mut p, "Build again"); press(&mut p, "Build again"); assert_eq!(s.borrow().log, ["build true"]);
    }
    #[test]
    fn the_build_files_go_when_asked() {
        let (mut p, s) = at(true, true); press(&mut p, "Setup"); press(&mut p, "Game files"); press(&mut p, "Delete build files"); assert_eq!(p.key(Key::Select), Out::Nothing); assert_eq!((p.page().clone(), s.borrow().log.len()), (Page::Files, 0), "the first answer deletes nothing");
        press(&mut p, "Delete build files"); press(&mut p, "Delete"); p.poll(); assert_eq!(*p.page(), Page::Cleaning); assert_eq!(p.key(Key::Back), Out::Nothing); assert_eq!(s.borrow().log, ["delete"]);
        end(&s, Some("in use")); p.poll(); assert!(matches!(p.page(), Page::Failed { what, .. } if what == "in use")); press(&mut p, "Try again"); assert_eq!(*p.page(), Page::Cleaning); end(&s, None); p.poll();
        assert_eq!((p.page().clone(), p.view().small[0].as_str()), (Page::Files, "The build files are deleted.")); p.key(Key::Back); assert_eq!(*p.page(), Page::Setup); p.key(Key::Back); assert_eq!(*p.page(), Page::Ready);
    }
    /// the first build's end with its question
    fn first_build() -> (Pages<Fake>, Rc<RefCell<State>>) { let (mut p, s) = at(true, false); s.borrow_mut().built = true; s.borrow_mut().ask = Some(4_140_000_000); end(&s, None); p.poll(); s.borrow_mut().log.clear(); (p, s) }
    #[test]
    fn after_the_first_build_it_asks_about_the_build_files() {
        let (mut p, s) = first_build(); assert_eq!(*p.page(), Page::Ask(Question::CleanUp)); let v = p.view(); assert_eq!((v.title.as_str(), v.selected, v.items.len()), ("The game is ready", 0, 2)); assert!(v.body[0].contains("They take 4.1 GB."), "{}", v.body[0]);
        assert_eq!(p.key(Key::Select), Out::Nothing); assert_eq!((p.page().clone(), s.borrow().log.clone()), (Page::Ready, vec!["answered".to_string()]), "the first answer keeps them");
        let (mut p, s) = first_build(); assert_eq!(p.key(Key::Back), Out::Nothing); assert_eq!((p.page().clone(), s.borrow().log.clone()), (Page::Ready, vec!["answered".to_string()]), "Back keeps them");
        let (mut p, s) = first_build(); press(&mut p, "Delete"); assert_eq!((p.page().clone(), s.borrow().log.clone()), (Page::Cleaning, vec!["answered".to_string(), "delete".into()])); end(&s, None); p.poll();
        assert_eq!((p.page().clone(), p.view().small), (Page::Ready, vec!["The build files are deleted.".to_string()])); assert_eq!(p.key(Key::Select), Out::Start(Start::One));
        // it fails: said as ever, once more or on to the game
        let (mut p, s) = first_build(); press(&mut p, "Delete"); end(&s, Some("in use")); p.poll(); press(&mut p, "Try again"); assert_eq!(*p.page(), Page::Cleaning); end(&s, Some("in use")); p.poll(); assert_eq!(p.view().body, ["in use"]); press(&mut p, "Back"); assert_eq!(*p.page(), Page::Ready);
        // deleting them later from the game files goes back there
        press(&mut p, "Setup"); press(&mut p, "Game files"); press(&mut p, "Delete build files"); press(&mut p, "Delete"); end(&s, None); p.poll(); assert_eq!(*p.page(), Page::Files);
        let (mut p, s) = first_build(); assert_eq!(p.close(), Out::Quit); assert_eq!(s.borrow().log, ["left"]);
    }
    #[test]
    fn it_never_asks_after_a_failed_or_stopped_build() {
        let (mut p, s) = at(true, false); end(&s, Some("no network")); p.poll(); assert!(matches!(p.page(), Page::Failed { .. }));
        let (mut p, _) = at(true, false); p.key(Key::Back); press(&mut p, "Stop"); assert_eq!(*p.page(), Page::Tools);
    }
    #[test]
    fn the_size_as_the_language_writes_it() { assert_eq!((gigabytes(4_140_000_000), gigabytes(0)), ("4.1".into(), "0.1".into())); }
    #[test]
    fn settings_turn_pick_and_wait_for_a_key() {
        let (mut p, s) = at(true, true); press(&mut p, "Setup"); press(&mut p, "Video"); p.key(Key::Right); p.key(Key::Select); p.key(Key::Left); assert_eq!((s.borrow().value, p.view().items[0].value.as_deref()), (1, Some("1")));
        p.key(Key::Down); assert_eq!(p.view().selected, 1); p.key(Key::Right); assert_eq!((p.view().selected, s.borrow().value), (2, 1), "only a line with values turns"); p.click(1); assert_eq!(s.borrow().value, 50);
        p.key(Key::Back); assert_eq!((p.page().clone(), p.view().selected), (Page::Setup, 1)); press(&mut p, "Controls"); press(&mut p, "one"); p.code(7); assert_eq!(s.borrow().value, 50, "nothing waits");
        p.key(Key::Select); assert!(p.view().waiting && p.view().small.len() == 1); p.key(Key::Down); p.click(1); p.point(1); assert_eq!(p.view().selected, 0); p.code(1); assert!(p.waiting(), "a key that cannot be used"); p.code(33); assert!(!p.waiting()); assert_eq!(s.borrow().value, 33);
        p.key(Key::Select); p.key(Key::Back); assert!(!p.waiting() && *p.page() == Page::Set(Topic::Keys(0))); p.key(Key::Back); assert_eq!(*p.page(), Page::Set(Topic::Controls)); p.key(Key::Back); p.key(Key::Back); assert_eq!(*p.page(), Page::Ready);
    }
    #[test]
    fn the_game_went_away() { let (mut p, s) = at(true, true); s.borrow_mut().built = false; assert_eq!(p.key(Key::Select), Out::Nothing); assert_eq!(*p.page(), Page::Building); }
    #[test]
    fn own_tools() {
        let (mut p, s) = at(false, false); press(&mut p, "Own tools"); assert_eq!(p.click(0), Out::PickToolFolder(0)); p.tool_picked(0, Path::new("/r")); assert_eq!(p.view().items[0].text, "Rust: own");
        p.click(0); assert_eq!(p.view().items[0].text, "Rust: download"); assert_eq!(p.view().small, ["Rust: /r"]); p.key(Key::Back); assert_eq!(*p.page(), Page::Disc); assert!(s.borrow().tool.is_some());
    }
    #[test]
    fn the_own_file_list() {
        let (mut p, s) = at(false, false); p.browse(What::Disc); press(&mut p, "home/"); assert_eq!(p.view().items.iter().map(|i| i.text.replace(std::path::MAIN_SEPARATOR, "/")).collect::<Vec<_>>(), ["Take this folder", "One folder up", "sub/", "a.CUE", "Back"]);
        press(&mut p, "sub/"); assert_eq!(*p.page(), Page::Browse(What::Disc, Some("/h/sub".into()))); press(&mut p, "One folder up"); assert_eq!(*p.page(), Page::Browse(What::Disc, Some("/h".into())));
        press(&mut p, "One folder up"); assert_eq!(*p.page(), Page::Browse(What::Disc, None), "never above the first places"); p.key(Key::Right); assert_eq!(p.view().selected, 1); press(&mut p, "home/"); press(&mut p, "a.CUE"); assert_eq!(*p.page(), Page::Copying); assert_eq!(s.borrow().log, ["copy /h/a.CUE"]);
        let (mut p, s) = at(false, false); press(&mut p, "Own tools"); p.browse(What::Tool(0)); press(&mut p, "home/"); assert_eq!(p.view().items.len(), 4, "folders only"); press(&mut p, "Take this folder"); assert_eq!((p.page().clone(), s.borrow().tool.as_deref()), (Page::Tools, Some("/h")));
        p.browse(What::Tool(0)); p.key(Key::Back); assert_eq!(*p.page(), Page::Tools);
    }
    #[test]
    fn one_press_too_many_does_not_quit() {
        let (mut p, _) = at(true, true); press(&mut p, "Setup"); p.key(Key::Back); assert_eq!(p.key(Key::Back), Out::Nothing); assert_eq!((p.page().clone(), p.view().selected), (Page::Ready, 4)); assert_eq!(p.key(Key::Back), Out::Quit);
    }
    #[test]
    fn back_from_the_game() {
        let (mut p, s) = at(true, true); press(&mut p, "Setup"); p.ended(None); assert_eq!((p.page().clone(), p.view().small.len()), (Page::Ready, 0)); p.ended(Some("x".into())); assert_eq!(p.view().small, ["x"]);
        s.borrow_mut().built = false; p.ended(None); assert_eq!(*p.page(), Page::Building);
    }
    #[test]
    fn a_dropped_file_counts_only_where_one_is_asked_for() { let (mut p, s) = at(true, true); p.picked(Path::new("/x")); assert_eq!(*p.page(), Page::Ready); assert!(s.borrow().log.is_empty()); }
    #[test]
    fn the_selection_goes_round_and_stays_on_the_page() {
        let (mut p, _) = at(true, true); let n = p.view().items.len(); p.key(Key::Up); assert_eq!(p.view().selected, n - 1); p.key(Key::Down); assert_eq!(p.view().selected, 0); p.point(99); assert_eq!(p.view().selected, 0);
    }
    #[test]
    fn every_stage_of_the_build_has_its_step() {
        for s in ["preflight", "fetch", "unpack", "rust", "decompile", "gen", "cargo", "install", "cleanup"] { assert_eq!(STEPS.iter().filter(|x| x.1.contains(&s)).count(), 1, "{s}"); }
    }
}
