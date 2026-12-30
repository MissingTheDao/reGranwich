//! The launcher builds the game from the shipped source tree and the player's own bblit2.exe: it runs the Python driver tools/release/build_game.py (fetches
//! the pinned tools, decompiles, generates, compiles) and shows its progress. On Windows it gets the driver's Python first, from the pinned embeddable package.
use std::env;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use crate::text::tr;
use crate::setup::{Paths, Shared};

/// the driver's cache: downloads, tools, Rust toolchain, decompile, build target, logs
pub fn cache_dir(paths: &Paths) -> PathBuf { build_root(paths).join("build-cache") }

/// where the build files live: the data folder, or for a data folder whose path the build tools cannot use a plain
/// folder: on Windows on the system drive (build_root_for), on Linux in the cache home or /var/tmp (build_root_unix);
/// the game, saves, settings and discs stay put
pub fn build_root(paths: &Paths) -> PathBuf {
    #[cfg(unix)]
    { build_root_unix(&paths.root, cache_home().as_deref(), current_uid()) }
    #[cfg(not(unix))]
    { build_root_for(&paths.root, cfg!(windows), &plain_user_base()) }
}

/// Windows opens no path of 260 characters or more (without a setting only an administrator changes), and the build's CMake, make and Java know no way around it.
/// The longest path the build makes below its cache folder: 154 (Ghidra's compiled scripts), 145 (CMake's objects of SDL); the parts of Ghidra with longer names
/// are not unpacked (tools/release/build_game.py), and cargo opens its own long ones itself
pub const BUILD_INNER: usize = 160;
/// the longest cache folder that leaves room for it; build_game.py MAX_CACHE is the same
pub const MAX_CACHE: usize = 259 - 1 - BUILD_INNER;
/// the longest data folder that can hold the build itself. 0.1.0 could not unpack Ghidra below a longer one, so every finished build stays where it is
const MAX_BUILD_ROOT: usize = MAX_CACHE - "\\build-cache".len();

/// at the launcher's start: what 0.1.0 left in the data folder (a build that stopped at a path too long, the original program and the downloads included) moves to
/// the folder the build works in now, when that is a mere renaming
pub fn move_old_cache(paths: &Paths) { if cfg!(windows) { rename_cache(&paths.root.join("build-cache"), &cache_dir(paths)); } }
fn rename_cache(old: &Path, new: &Path) {
    if old == new || !old.is_dir() || new.exists() { return; }
    if let Some(d) = new.parent() { let _ = fs::create_dir_all(d); }
    if fs::rename(old, new).is_ok() {
        // cargo's and CMake's files name the old place
        let _ = fs::remove_dir_all(new.join("target"));
        eprintln!("[launcher] build files moved: {} -> {}", old.display(), new.display());
    }
}
/// before a build: its folder is short enough, and the finished and partial downloads of an old folder that could not be renamed (another drive) are taken over. The
/// old one holds only what the build made or downloaded; it goes when nothing of it is needed any more
fn prepare_cache(paths: &Paths) -> Result<(), String> {
    if !cfg!(windows) { return Ok(()); }
    let cache = cache_dir(paths); let n = crate::setup::path_len(&cache);
    if n > MAX_CACHE { return Err(format!("The folder for the build files has a path that is too long for Windows ({n} characters, at most {MAX_CACHE} work): {}. Move reGranwich to a shorter place, for example {PLAIN_EXAMPLE}, and start it again.", cache.display())); }
    take_downloads(&paths.root.join("build-cache"), &cache); Ok(())
}
fn take_downloads(old: &Path, new: &Path) {
    if old == new || !old.is_dir() { return; }
    let (from, to) = (old.join("downloads"), new.join("downloads"));
    let mut all = fs::create_dir_all(&to).is_ok();
    for e in fs::read_dir(&from).into_iter().flatten().flatten().filter(|e| e.path().is_file()) {
        let (a, b) = (e.path(), to.join(e.file_name()));
        if b.exists() { continue; }
        let tmp = to.join(format!("{}.moving", e.file_name().to_string_lossy()));
        all &= fs::rename(&a, &b).is_ok() || (fs::copy(&a, &tmp).is_ok() && fs::rename(&tmp, &b).is_ok());
    }
    if all { let _ = fs::remove_dir_all(old); }
    eprintln!("[launcher] downloads taken over: {} -> {} ({})", from.display(), to.display(), if all { "all" } else { "not all" });
}

/// the example folder of the messages that ask for a plain data folder
pub const PLAIN_EXAMPLE: &str = if cfg!(windows) { "C:\\Games\\reGranwich" } else { "~/Games/reGranwich" };

/// the built game (regranwich-game) and build-id.txt
pub fn game_dir(paths: &Paths) -> PathBuf { paths.own.join("game") }

/// the game program's file name in `game_dir`
pub const GAME: &str = if cfg!(windows) { "regranwich-game.exe" } else { "regranwich-game" };

/// the source tree the game is built from: $REGRANWICH_SRC, else `source/regranwich` next to the launcher (the package), else
/// the tree a developer build runs from (an ancestor with tools/release/build_game.py)
pub fn source_tree() -> Option<PathBuf> {
    if let Ok(src) = env::var("REGRANWICH_SRC") { return Some(PathBuf::from(src)); }
    let mut dir = env::current_exe().ok()?.parent()?.to_path_buf();
    for _ in 0..7 {
        // the package
        let pkg = dir.join("source").join("regranwich");
        if pkg.join("tools").join("release").join("build_game.py").is_file() { return Some(pkg); }
        if dir.join("tools").join("release").join("build_game.py").is_file() { return Some(dir); }
        dir = dir.parent()?.to_path_buf();
    }
    None
}

/// Linux: the package's own SDL3 (lib/libSDL3.so.0 beside the launcher), linked into and copied beside the game; None in a developer's build, which then uses
/// the system's SDL3 and cc
#[cfg(not(windows))]
fn package_sdl() -> Option<PathBuf> { Some(env::current_exe().ok()?.parent()?.join("lib").join("libSDL3.so.0")).filter(|p| p.is_file()) }

/// a completed build is installed, with its data file
pub fn built_ok(paths: &Paths) -> bool { program_ok(paths) && regranwich_import::gamedata::good(&game_dir(paths)) }
/// the same without a look at the data file
pub fn program_ok(paths: &Paths) -> bool {
    let d = game_dir(paths);
    d.join("build-id.txt").is_file() && d.join(GAME).is_file() && same_source(&d)
}

/// the build files are there (not deleted by the player): the driver's record of finished steps
pub fn files_kept(paths: &Paths) -> bool { cache_dir(paths).join("state.json").is_file() }
/// the build folder may be written to: one under the shared /var/tmp must be our own
pub fn own_cache(paths: &Paths) -> Result<(), String> {
    #[cfg(unix)]
    { let br = build_root(paths); if br.starts_with("/var/tmp") { check_shared_build_root(&br, current_uid())?; } }
    let d = cache_dir(paths); fs::create_dir_all(&d).map_err(|e| format!("The build folder {} could not be created ({e}).", d.display()))
}

/// the installed game was built from this launcher's source: the package's tree.sha256 hash equals the one the build
/// recorded (source-id.txt); a game from another version is built again. A developer tree
/// without tree.sha256 counts as the same.
fn same_source(game: &Path) -> bool {
    let Some(tree) = source_tree().map(|t| t.join("tree.sha256")).filter(|t| t.is_file()) else { return true };
    let Ok(want) = regranwich_import::sha256::file_hex(&tree) else { return true };
    fs::read_to_string(game.join("source-id.txt")).map(|s| s.trim() == want).unwrap_or(false)
}

/// (url, sha256) of a tool in tools/build_tools.json (plain text search, no JSON crate)
pub fn tool_pin(tree: &Path, name: &str) -> Option<(String, String)> {
    let text = fs::read_to_string(tree.join("tools").join("release").join("build_tools.json")).ok()?;
    let at = text.find(&format!("\"{name}\":"))?;
    let field = |key: &str| -> Option<String> {
        let pat = format!("\"{key}\": \"");
        let s = at + text[at..].find(&pat)? + pat.len();
        Some(text[s..s + text[s..].find('"')?].to_string())
    };
    Some((field("url")?, field("sha256")?))
}

/// the Python that runs the driver: python3 on Linux (a listed prerequisite); on Windows the pinned embeddable package,
/// downloaded once into the cache (net.rs, unzip.rs: no curl.exe or tar.exe)
pub fn python(paths: &Paths, tree: &Path, p: &Shared) -> Result<PathBuf, String> {
    if !cfg!(windows) { return Ok(PathBuf::from("python3")); }
    // the player's own Python (Own tools)
    if let Some(own) = crate::owntools::python_override(&crate::setup::Cfg::load(&paths.cfg)) {
        return if own.is_file() { Ok(own) } else { Err(format!("Your own Python was not found: {}", own.display())) };
    }
    let dir = cache_dir(paths).join("python");
    // unpacked into python.part and renamed when complete, so an interrupted unpack is never trusted
    if dir.join("python.exe").is_file() { return Ok(dir.join("python.exe")); }
    let tmp = cache_dir(paths).join("python.part");
    let (url, sha) = tool_pin(tree, "python-windows").ok_or("The source tree has no Python pin (tools/release/build_tools.json).")?;
    let name = url.rsplit('/').next().unwrap_or("python.zip").to_string();
    let dl = cache_dir(paths).join("downloads");
    fs::create_dir_all(&dl).map_err(|e| e.to_string())?;
    let (zip, part) = (dl.join(&name), dl.join(format!("{name}.part")));
    if regranwich_import::sha256::file_hex(&zip).ok().as_deref() != Some(sha.as_str()) {
        let _ = fs::remove_file(&part);
        if let Ok(mut g) = p.lock() { g.stage = "fetch".into(); g.file = tr("Downloading Python").into(); g.total = 0; }
        // in process (net.rs: WinHTTP on Windows), no System32\curl.exe
        let dl_err = crate::net::download(&url, &part, &mut |done, _| { if let Ok(mut g) = p.lock() { g.done = done; } }).err();
        // offline: the same file put into the downloads folder by hand is used (sha256 checked above)
        let offline = |why: &str| {
            if let Ok(mut g) = p.lock() { g.missing = vec![name.clone()]; }
            format!("{why} Without a connection: put {name} from {url} into {}.", dl.display())
        };
        if let Some(e) = dl_err { let _ = fs::remove_file(&part); return Err(offline(&format!("Python could not be downloaded. Check the internet connection, then try again. ({e})"))); }
        if regranwich_import::sha256::file_hex(&part).map_err(|e| e.to_string())? != sha {
            let _ = fs::remove_file(&part);
            return Err(offline("The Python download does not match its checksum."));
        }
        fs::rename(&part, &zip).map_err(|e| e.to_string())?;
    }
    let _ = fs::remove_dir_all(&tmp);
    let _ = fs::remove_dir_all(&dir);   // an older half-unpacked folder without python.exe
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    // unpacked in process (unzip.rs), no System32\tar.exe (stock Wine and older Windows have none)
    if let Ok(mut g) = p.lock() { g.stage = "unpack".into(); g.file = tr("Unpacking Python").into(); g.total = 0; }
    let r = crate::unzip::extract(&zip, &tmp);
    if r.is_err() || !tmp.join("python.exe").is_file() {
        let _ = fs::remove_dir_all(&tmp);
        return Err(format!("Unpacking Python failed{}.", r.err().map(|e| format!(" ({e})")).unwrap_or_default()));
    }
    fs::rename(&tmp, &dir).map_err(|e| e.to_string())?;
    Ok(dir.join("python.exe"))
}

fn label(stage: &str) -> &'static str {
    match stage {
        "preflight" => "Checking", "fetch" => "Downloading tools", "unpack" => "Unpacking tools", "rust" => "Installing Rust",
        "decompile" => "Reading the game program", "gen" => "Generating the game code", "cargo" => "Compiling",
        "install" => "Installing", "cleanup" => "Cleaning up", _ => "Building",
    }
}

/// the page's line for a step: its name and what the driver says of it; a time after "again " is that of a repeated try
fn shown(stage: &str, text: &str) -> String {
    let l = tr(label(stage));
    match text.strip_prefix("again ") { Some(t) => format!("{l} – {}, {t}", tr("once more, with more time")), None if text.is_empty() => l.into(), None => format!("{l} – {text}") }
}

/// a Windows system program by its full path : %SystemRoot%\\System32\\<rel>, so a file of the same name
/// in the launcher's or the current folder is never started; elsewhere the name (looked up in PATH)
pub fn sys_tool(rel: &str) -> std::path::PathBuf {
    if cfg!(windows) {
        let root = env::var_os("SystemRoot").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
        root.join("System32").join(rel)
    } else {
        std::path::PathBuf::from(rel.trim_end_matches(".exe"))
    }
}

/// stop the build driver and everything it started (Ghidra's JVM, cargo, rustc), then the driver itself.
/// Unix: the driver leads its own process group (run_build), so the group gets SIGTERM; Windows: taskkill /T.
pub fn kill_tree(c: &mut Child) {
    let pid = c.id().to_string();
    #[cfg(unix)]
    let _ = Command::new("kill").args(["-TERM", "--", &format!("-{pid}")]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new(sys_tool("taskkill.exe")).args(["/T", "/F", "/PID", &pid]).creation_flags(0x0800_0000)   // CREATE_NO_WINDOW
            .stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    let _ = c.kill();
    let _ = c.wait();
}

/// No build runs in the cache folder any more. One can outlive the launcher that started it; its source tree must not be replaced under it. The build holds the
/// lock itself (build_game.py, lock_cache), here it is only looked at.
fn build_free(cache: &Path) -> Result<(), String> {
    let Ok(f) = fs::OpenOptions::new().create(true).truncate(false).write(true).open(cache.join("build.lock")) else { return Ok(()) };
    match f.try_lock() {
        Err(fs::TryLockError::WouldBlock) => Err("An earlier build is still running. Wait until it has ended and try again.".into()),
        _ => Ok(()),
    }
}

/// <somewhere>/reGranwich/target-<8 hex digits>
fn ours_target(t: &Path) -> bool {
    t.is_absolute() && t.parent().and_then(|p| p.file_name()).is_some_and(|n| n == "reGranwich")
        && t.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix("target-")).is_some_and(|h| h.len() == 8 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}
/// the bytes `delete_files` would free
pub fn files_size(paths: &Paths) -> u64 {
    fn size(p: &Path) -> u64 { let Ok(m) = fs::symlink_metadata(p) else { return 0 }; if m.is_dir() { fs::read_dir(p).into_iter().flatten().flatten().map(|e| size(&e.path())).sum() } else { m.len() } }
    let cache = cache_dir(paths); let kept = ["logs", "build.lock"].iter().map(|n| size(&cache.join(n))).sum::<u64>();
    let t = fs::read_to_string(cache.join("target.txt")).ok().map(|t| PathBuf::from(t.trim())).filter(|t| ours_target(t) && !t.starts_with(&cache));
    size(&cache) - kept + t.map_or(0, |t| size(&t))
}
/// deletes the build's folder but its logs; the game, the disc's files, saved games and settings lie elsewhere
pub fn delete_files(paths: &Paths) -> Result<(), String> {
    let cache = cache_dir(paths);
    if !cache.is_dir() { return Ok(()); }
    #[cfg(unix)]
    { let br = build_root(paths); if br.starts_with("/var/tmp") { check_shared_build_root(&br, current_uid())?; } }
    build_free(&cache)?;
    let err = |p: &Path, e: std::io::Error| format!("Cannot delete {}: {e}", p.display());
    // the record of finished steps first: a deletion that stops halfway leaves nothing that counts as done
    let state = cache.join("state.json");
    if state.exists() { fs::remove_file(&state).map_err(|e| err(&state, e))?; }
    // the compiler's folder lies elsewhere when this one's path has a space (build_game.py, target_dir); only one it can have named is deleted
    if let Ok(t) = fs::read_to_string(cache.join("target.txt")) { let t = PathBuf::from(t.trim());
        if ours_target(&t) && t.is_dir() { fs::remove_dir_all(&t).map_err(|e| err(&t, e))?; } }
    for e in fs::read_dir(&cache).map_err(|e| err(&cache, e))? {
        let p = e.map_err(|e| err(&cache, e))?.path();
        if p.file_name().is_some_and(|n| n == "logs" || n == "build.lock") { continue; }
        // a link is removed itself, never what it points to
        let folder = fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir());
        if folder { fs::remove_dir_all(&p) } else { fs::remove_file(&p) }.map_err(|e| err(&p, e))?;
    }
    Ok(())
}

/// worker thread: runs the driver and maps its STAGE / PROGRESS / ERROR / BUILD lines into `p`; the running driver is
/// kept in `child` (so the launcher can stop it); errors end in p.error, the end in p.finished
pub fn run_build(paths: &Paths, delete_cache: bool, p: Shared, child: Arc<Mutex<Option<Child>>>) {
    let r = (|| -> Result<(), String> {
        let tree = source_tree().ok_or("The game's source files are missing next to the launcher.")?;
        prepare_cache(paths)?;
        // the build folder (outside the data folder for a path the build tools cannot use) must be creatable; one under
        // the shared /var/tmp must be our own (check_shared_build_root)
        #[cfg(unix)]
        { let br = build_root(paths); if br.starts_with("/var/tmp") { check_shared_build_root(&br, current_uid())?; } }
        if let Err(e) = fs::create_dir_all(cache_dir(paths)) {
            return Err(if build_root(paths) != paths.root {
                format!("The data folder's path ({}) has characters the build tools cannot use, and the build folder {} could not be created ({e}). Move reGranwich's data folder to a folder without them (e.g. {PLAIN_EXAMPLE}).", paths.root.display(), build_root(paths).display())
            } else { format!("The build folder {} could not be created ({e}).", cache_dir(paths).display()) });
        }
        build_free(&cache_dir(paths))?;
        let tree = writable_tree(paths, &tree, &p)?;
        let exe = crate::setup::program_for_build(paths)?;
        let py = python(paths, &tree, &p)?;
        let mut cmd = Command::new(&py);
        cmd.arg(tree.join("tools").join("release").join("build_game.py")).arg("--exe").arg(&exe)
            .arg("--cache").arg(cache_dir(paths)).arg("--out").arg(game_dir(paths));
        #[cfg(not(windows))]
        if let Some(sdl) = package_sdl() { cmd.arg("--sdl").arg(sdl); }
        if delete_cache { cmd.arg("--delete-cache"); }
        cmd.arg("--with-launcher").stdin(Stdio::piped());   // never written to: it closes when this program ends in any way, and the build stops with it
        cmd.args(crate::owntools::args(&crate::setup::Cfg::load(&paths.cfg)));   // the player's own tools
        // the driver's own stderr (a Python start-up error before it can print ERROR) goes to the build logs
        let logs = cache_dir(paths).join("logs");
        let _ = std::fs::create_dir_all(&logs);
        let err_log = std::fs::File::create(logs.join("driver-stderr.log")).map(Stdio::from).unwrap_or_else(|_| Stdio::null());
        cmd.env("PYTHONUTF8", "1");
        // Windows: the driver downloads its tools through this program (`--download`, net.rs), never through a curl.exe
        #[cfg(windows)]
        cmd.env("REGRANWICH_FETCH", env::current_exe().map_err(|e| format!("The launcher's own path is unknown ({e})."))?);
        // the driver gets its own process group, so cancelling can stop Ghidra and cargo with it (kill_tree)
        #[cfg(unix)]
        { use std::os::unix::process::CommandExt; cmd.process_group(0); }
        let mut c = crate::console::no_window(&mut cmd).current_dir(&tree).stdout(Stdio::piped()).stderr(err_log).spawn()
            .map_err(|e| format!("The build did not start ({}: {e}).", py.display()))?;
        let out = c.stdout.take().ok_or("no build output")?;
        if let Ok(mut g) = child.lock() { *g = Some(c); }
        let (mut err, mut id) = (None, None);
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            let mut w = line.splitn(5, ' ');
            match w.next() {
                Some("STAGE") => {
                    let st = w.next().unwrap_or("");
                    if w.next() == Some("start") { if let Ok(mut g) = p.lock() { g.stage = st.into(); g.file = tr(label(st)).into(); g.done = 0; g.total = 0; } }
                }
                Some("PROGRESS") => {
                    let st = w.next().unwrap_or("");
                    let done = w.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    let total = w.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    let text = w.next().unwrap_or("").trim();
                    if let Ok(mut g) = p.lock() {
                        g.stage = st.into();
                        g.done = done; g.total = total;
                        g.file = shown(st, text);
                    }
                }
                Some("ERROR") => err = Some(line[6..].to_string()),
                Some("TOOL") => if let Some(s) = crate::owntools::parse_tool_line(&line) {
                    if s.status == "warn" { if let Ok(mut g) = p.lock() { g.warn.push(format!("Your {} {}: {}", s.key, s.version, s.text)); } }
                },
                Some("MISSING") => if let (Some(f), Ok(mut g)) = (w.next(), p.lock()) { g.missing.push(f.to_string()); },
                Some("BUILD") => id = Some(line[6..].to_string()),
                _ => {}
            }
        }
        let st = child.lock().ok().and_then(|mut g| g.take()).map(|mut c| c.wait());
        if let Some(e) = err { return Err(e); }
        match st {
            Some(Ok(s)) if s.success() && id.is_some() => Ok(()),
            Some(Ok(s)) => Err(format!("The build stopped (exit {}). Details: {}", s.code().unwrap_or(-1), cache_dir(paths).join("logs").display())),
            _ => Err("The build was stopped.".into()),
        }
    })();
    if let Ok(mut g) = p.lock() { if let Err(e) = r { g.error = Some(e); } g.finished = true; }
}
/// the tree the build runs in: a shipped tree (it has tree.sha256: the AppImage, the Windows zip, the Linux tar) is
/// synced into <build cache>/source, a developer tree is used in place. The fixed place and the sync keep unchanged files
/// (and their times) and the generated sources, so an update recompiles only what changed; a first build or a damaged copy simply copies everything.
pub fn writable_tree(paths: &Paths, tree: &Path, p: &Shared) -> Result<PathBuf, String> {
    if !tree.join("tree.sha256").is_file() { return Ok(tree.to_path_buf()); }
    let source_dir = tree.ancestors().find(|a| a.file_name().is_some_and(|n| n == "source"))
        .ok_or("The source folder next to the launcher was not found.")?;
    let rel_path = tree.strip_prefix(source_dir).map_err(|_| "Failed to determine relative path".to_string())?;
    let cache_source = cache_dir(paths).join("source");
    let marker_file = cache_source.join(".tree.sha256");
    let tree_sha256 = fs::read_to_string(tree.join("tree.sha256")).unwrap_or_default();
    if fs::read_to_string(&marker_file).unwrap_or_default() != tree_sha256 {
        if let Ok(mut g) = p.lock() { g.stage.clear(); g.file = tr("Preparing the source files").into(); g.done = 0; g.total = 0; }
        let _ = fs::remove_file(&marker_file);   // written only when the sync is complete
        // the generated sources of the new tree (its manifest) stay; they are not part of the shipped tree
        let keep: std::collections::HashSet<PathBuf> = fs::read_to_string(tree.join("tools").join("game").join("gen.sha256"))
            .unwrap_or_default().lines().filter_map(|l| l.split_whitespace().nth(1))
            .map(|r| cache_source.join(rel_path).join("port").join("sim").join("src").join("gen").join(r)).collect();
        // only what this version's list names: a package unpacked over an older one still has the files that are gone since
        let mut listed: std::collections::HashSet<PathBuf> = tree_sha256.lines().filter_map(|l| l.split_once("  ")).map(|(_, r)| tree.join(r)).collect();
        listed.insert(tree.join("tree.sha256"));
        sync_tree(source_dir, &cache_source, &keep, &|p| !p.starts_with(tree) || listed.contains(p))?;
        fs::write(&marker_file, tree_sha256).map_err(|e| format!("Failed to write marker: {}", e))?;
    }
    Ok(cache_source.join(rel_path))
}

/// makes `dest` equal to `source`: copies a file only when it is new or its content differs (an unchanged file keeps its
/// time, so cargo does not recompile it), removes files and folders that `source` no longer has (except `keep`, the
/// generated sources, and `target`). A file `wanted` refuses counts as one `source` does not have.
fn sync_tree(source: &Path, dest: &Path, keep: &std::collections::HashSet<PathBuf>, wanted: &dyn Fn(&Path) -> bool) -> Result<(), String> {
    let err = |p: &Path, e: std::io::Error| format!("Copying the source failed ({}: {e})", p.display());
    fs::create_dir_all(dest).map_err(|e| err(dest, e))?;
    let mut seen = std::collections::HashSet::new();
    for entry in fs::read_dir(source).map_err(|e| err(source, e))? {
        let entry = entry.map_err(|e| err(source, e))?;
        let (from, to) = (entry.path(), dest.join(entry.file_name()));
        let kind = entry.file_type().map_err(|e| err(&from, e))?;
        if kind.is_file() && !wanted(&from) { continue; }
        seen.insert(entry.file_name());
        if kind.is_dir() {
            if to.is_file() { fs::remove_file(&to).map_err(|e| err(&to, e))?; }
            sync_tree(&from, &to, keep, wanted)?;
        } else if kind.is_file() {
            if to.is_dir() { fs::remove_dir_all(&to).map_err(|e| err(&to, e))?; }
            let same = match (fs::metadata(&from), fs::metadata(&to)) {
                (Ok(a), Ok(b)) if a.len() == b.len() => fs::read(&from).ok() == fs::read(&to).ok(),
                _ => false,
            };
            if !same {
                // remove first (a read-only file), and give the copy the current time: Windows'
                // copy keeps the source's time (the package's), older than cargo's last build, so cargo would skip it
                if to.exists() { fs::remove_file(&to).map_err(|e| err(&to, e))?; }
                fs::copy(&from, &to).map_err(|e| err(&from, e))?;
                fs::File::options().write(true).open(&to).and_then(|f| f.set_modified(std::time::SystemTime::now()))
                    .map_err(|e| err(&to, e))?;
            }
        }
    }
    for entry in fs::read_dir(dest).map_err(|e| err(dest, e))? {
        let entry = entry.map_err(|e| err(dest, e))?;
        let name = entry.file_name();
        if seen.contains(&name) || name == ".tree.sha256" || name == "target" { continue; }
        let path = entry.path();
        if path.is_dir() {
            if !keep.iter().any(|k| k.starts_with(&path)) { fs::remove_dir_all(&path).map_err(|e| err(&path, e))?; }
        } else if !keep.contains(&path) {
            fs::remove_file(&path).map_err(|e| err(&path, e))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_step_shows_its_time_and_a_repeated_try() {
        assert_eq!((super::shown("cargo", "2:15"), super::shown("gen", ""), super::shown("decompile", "again 0:07")), ("Compiling – 2:15".into(), "Generating the game code".into(), "Reading the game program – once more, with more time, 0:07".into()));
    }
    #[test]
    fn deleting_the_build_files_leaves_the_game() {
        let d = std::env::temp_dir().join(format!("rg-buildfiles-{}", std::process::id())); let _ = std::fs::remove_dir_all(&d); let p = crate::setup::Paths::at(d.clone()); let c = super::cache_dir(&p);
        super::delete_files(&p).unwrap();   // nothing there yet
        for f in ["tools/zig/zig", "logs/cargo.log", "state.json", "downloads/a.zip"] { let f = c.join(f); std::fs::create_dir_all(f.parent().unwrap()).unwrap(); std::fs::write(f, "x").unwrap(); }
        for f in ["game/regranwich-game", "files/disc/a", "play/write/bin/save"] { let f = d.join(f); std::fs::create_dir_all(f.parent().unwrap()).unwrap(); std::fs::write(f, "x").unwrap(); }
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.join("game"), c.join("link")).unwrap();
        let far = d.join("reGranwich/target-0123abcd"); std::fs::create_dir_all(far.join("release")).unwrap(); std::fs::write(c.join("target.txt"), far.display().to_string()).unwrap();
        assert!(!super::ours_target(&d.join("game")) && !super::ours_target(&d.join("reGranwich/target-../../x")) && !super::ours_target(&d.join("reGranwich")));
        std::fs::write(far.join("release/x"), "12345").unwrap(); let all = super::files_size(&p); assert_eq!(all, 3 + 5 + std::fs::symlink_metadata(c.join("link")).map_or(0, |m| m.len()) + std::fs::metadata(c.join("target.txt")).unwrap().len(), "tools, record, download, the compiler's folder; no logs");
        super::delete_files(&p).unwrap(); assert!(!far.exists()); assert_eq!(super::files_size(&p), 0);
        let mut left: Vec<_> = std::fs::read_dir(&c).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect(); left.sort(); assert_eq!(left, ["build.lock", "logs"]);
        for f in ["game/regranwich-game", "files/disc/a", "play/write/bin/save"] { assert!(d.join(f).is_file(), "{f}"); }
        std::fs::remove_dir_all(d).unwrap();
    }
    /// a build that outlived its launcher holds the lock: no second one, and no change to its source tree
    #[test]
    fn a_running_build_is_seen() {
        let d = std::env::temp_dir().join(format!("rg-buildlock-{}", std::process::id())); std::fs::create_dir_all(&d).unwrap();
        super::build_free(&d).unwrap();
        let f = std::fs::File::create(d.join("build.lock")).unwrap(); f.lock().unwrap();
        assert!(super::build_free(&d).unwrap_err().contains("still running")); drop(f); super::build_free(&d).unwrap();
        std::fs::remove_dir_all(d).unwrap();
    }
    use super::*;

    /// the update sync: unchanged files keep their time, changed ones are replaced, removed ones go, the generated
    /// sources (keep) stay
    #[test]
    fn sync_keeps_unchanged_and_generated_files() {
        let base = env::temp_dir().join(format!("rn-sync-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (src, dst) = (base.join("src"), base.join("dst"));
        for d in [src.join("a"), dst.join("a"), dst.join("gen"), dst.join("old")] { fs::create_dir_all(d).unwrap(); }
        fs::write(src.join("a/same.rs"), "same").unwrap();
        fs::write(dst.join("a/same.rs"), "same").unwrap();
        fs::write(src.join("a/changed.rs"), "new").unwrap();
        fs::write(dst.join("a/changed.rs"), "old").unwrap();
        fs::write(src.join("added.rs"), "added").unwrap();
        fs::write(src.join("a/older-version.rs"), "x").unwrap();
        fs::write(dst.join("removed.rs"), "x").unwrap();
        fs::write(dst.join("old/stale.rs"), "x").unwrap();
        fs::write(dst.join("gen/f.rs"), "generated").unwrap();
        let t0 = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        fs::File::options().write(true).open(dst.join("a/same.rs")).unwrap().set_modified(t0).unwrap();
        let keep: std::collections::HashSet<PathBuf> = [dst.join("gen/f.rs")].into_iter().collect();
        sync_tree(&src, &dst, &keep, &|p| !p.ends_with("older-version.rs")).unwrap();
        assert!(!dst.join("a/older-version.rs").exists(), "left over from an older package");
        assert_eq!(fs::metadata(dst.join("a/same.rs")).unwrap().modified().unwrap(), t0, "an unchanged file keeps its time");
        assert_eq!(fs::read_to_string(dst.join("a/changed.rs")).unwrap(), "new");
        assert_eq!(fs::read_to_string(dst.join("added.rs")).unwrap(), "added");
        assert!(!dst.join("removed.rs").exists() && !dst.join("old").exists(), "removed files and folders go");
        assert_eq!(fs::read_to_string(dst.join("gen/f.rs")).unwrap(), "generated", "generated sources stay");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn same_source_follows_the_tree_manifest() {
        let base = env::temp_dir().join(format!("rn-same-source-{}", std::process::id()));
        let (tree, game) = (base.join("tree"), base.join("game"));
        fs::create_dir_all(&tree).unwrap(); fs::create_dir_all(&game).unwrap();
        fs::write(tree.join("tree.sha256"), "abc  x\n").unwrap();
        env::set_var("REGRANWICH_SRC", &tree);
        assert!(!same_source(&game), "a game without source-id.txt is rebuilt");
        let id = regranwich_import::sha256::file_hex(&tree.join("tree.sha256")).unwrap();
        fs::write(game.join("source-id.txt"), format!("{id}\n")).unwrap();
        assert!(same_source(&game), "the same source is not rebuilt");
        // on a small stack (the Windows main thread has 1 MB; a 1 MiB stack buffer overflowed it)
        let g2 = game.clone();
        assert!(std::thread::Builder::new().stack_size(512 * 1024).spawn(move || same_source(&g2)).unwrap().join().unwrap());
        fs::write(tree.join("tree.sha256"), "abd  x\n").unwrap();
        assert!(!same_source(&game), "an update is rebuilt");
        fs::remove_file(tree.join("tree.sha256")).unwrap();
        assert!(same_source(&game), "a developer tree without a manifest counts as the same");
        env::remove_var("REGRANWICH_SRC");
        let _ = fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod sys_tool_test {
    #[test]
    fn system_programs_by_full_path() {
        let p = super::sys_tool("taskkill.exe");
        if cfg!(windows) { assert!(p.is_absolute() && p.ends_with("System32/taskkill.exe"), "{}", p.display()); }
        else { assert_eq!(p, std::path::PathBuf::from("taskkill")); }
    }
}

#[cfg(all(test, unix))]
mod kill_tree_test {
    /// a driver with a grandchild (sh starting a background sleep): cancelling stops both
    #[test]
    fn stops_grandchildren() {
        use std::os::unix::process::CommandExt;
        let mut c = std::process::Command::new("sh").args(["-c", "sleep 300 & sleep 300"]).process_group(0).spawn().unwrap();
        let pgid = c.id().to_string();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let alive = || std::process::Command::new("pgrep").args(["-g", &pgid]).output().map(|o| !o.stdout.is_empty()).unwrap_or(false);
        assert!(alive());
        super::kill_tree(&mut c);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!alive(), "processes of group {pgid} still running");
    }
}

/// Ghidra 12.2's rule for a local path (NamingUtilities.checkName via GhidraURL.checkLocalAbsolutePath), and plain ASCII:
/// every character ASCII, every path element after the root not empty, not starting with '.', and made of ASCII letters,
/// digits and . - = @ space _ ( ) [ ] ~ +. Windows: "X:" is the root, '\' and '/' separate, a UNC "\\server\share" has
/// its server and share checked; POSIX: '/' is the root. Trailing separators are ignored; "" is not plain.
#[cfg_attr(unix, allow(dead_code))]   // Windows only (unix: build_root_unix)
pub fn plain_build_path(path: &str) -> bool {
    if path.is_empty() || !path.is_ascii() { return false; }
    let b = path.as_bytes();
    let rest = if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' { &path[2..] } else { path };
    let rest = rest.trim_start_matches(['\\', '/']).trim_end_matches(['\\', '/']);
    if rest.is_empty() { return true; }   // a root alone
    rest.split(['\\', '/']).all(|e| !e.is_empty() && !e.starts_with('.')
        && e.chars().all(|c| c.is_ascii_alphanumeric() || ".-=@ _()[]~+".contains(c)))
}

/// the folder the build files (cache, tools, the source copy, logs) go under: `root` itself unless on Windows its path is
/// not plain (plain_build_path) or too long (MAX_BUILD_ROOT), then `<base>\reGranwich\build-<8 hex of the sha256 of the lower-cased path>`, base =
/// plain_user_base
/// (8.3 short names are turned back into long ones by the bat / Java, and Ghidra's log4j fails on "Bob’s")
#[cfg_attr(unix, allow(dead_code))]   // Windows only (unix: build_root_unix)
pub fn build_root_for(root: &std::path::Path, windows: bool, base: &str) -> std::path::PathBuf {
    let text = root.to_string_lossy();
    if !windows || (root.to_str().is_some() && plain_build_path(&text) && text.len() <= MAX_BUILD_ROOT) { return root.to_path_buf(); }
    let mut h = regranwich_import::sha256::Sha256::new();
    h.update(text.to_lowercase().as_bytes());
    // nothing directly under C:\: under a plain per-user folder (plain_user_base)
    std::path::PathBuf::from(format!("{base}\\reGranwich\\build-{}", &regranwich_import::sha256::hex(&h.finish())[..8]))
}

/// room for \reGranwich\build-<8 hex>\build-cache behind it
const MAX_USER_BASE: usize = MAX_CACHE - "\\reGranwich\\build-01234567\\build-cache".len();

/// Windows: the plain folder the build fallbacks go under: %LOCALAPPDATA% when its path is plain (plain_build_path), else %ProgramData% (a user name with a space or
/// non-ASCII letters; 8.3 short forms are no way out: the bat / Java / cargo turned them back into long ones);
/// never a drive's root
#[cfg_attr(unix, allow(dead_code))]   // Windows only
pub fn plain_user_base() -> String {
    let plain = |k: &str| env::var(k).ok().filter(|p| plain_build_path(p) && (4..=MAX_USER_BASE).contains(&p.trim_end_matches(['\\', '/']).len()));
    plain("LOCALAPPDATA").or_else(|| plain("ProgramData")).unwrap_or_else(|| "C:\\ProgramData".into())
}

/// the unix form of plain_build_path (on Linux any non-ASCII character in the build
/// path broke the decompile; Ghidra's log4j refused its own jar URL): ASCII, absolute, every element after the root made
/// of ASCII letters, digits and . - = @ space _ ( ) [ ] ~ +; elements starting with '.' are allowed (the decompile links
/// around them, see project_location: the default ~/.local/share/regranwich works), "." and ".." are not; one trailing
/// '/' is ignored.
pub fn plain_unix_path(path: &str) -> bool {
    if path.is_empty() || !path.is_ascii() || !path.starts_with('/') { return false; }
    let path = path.strip_suffix('/').unwrap_or(path);
    let rest = path.strip_prefix('/').unwrap_or(path);
    if rest.is_empty() { return true; }   // just the root
    rest.split('/').all(|e| !e.is_empty() && e != "." && e != ".."
        && e.chars().all(|c| c.is_ascii_alphanumeric() || ".-=@ _()[]~+".contains(c)))
}

/// unix: the folder the build files go under: `root` itself when its path is plain (plain_unix_path); else
/// <cache home>/regranwich-build-<8 hex of the sha256 of the path> when that is plain, else
/// /var/tmp/regranwich-build-<uid>-<8 hex> (checked by check_shared_build_root before use).
pub fn build_root_unix(root: &Path, cache_home: Option<&Path>, uid: u32) -> PathBuf {
    let text = root.to_string_lossy();
    if plain_unix_path(&text) {
        return root.to_path_buf();
    }
    let mut h = regranwich_import::sha256::Sha256::new();
    h.update(text.as_bytes());
    let hash = &regranwich_import::sha256::hex(&h.finish())[..8];
    
    if let Some(cache_home) = cache_home {
        let candidate = cache_home.join(format!("regranwich-build-{hash}"));
        if let Some(candidate_str) = candidate.to_str() {
            if plain_unix_path(candidate_str) {
                return candidate;
            }
        }
    }
    
    PathBuf::from(format!("/var/tmp/regranwich-build-{uid}-{hash}"))
}

/// $XDG_CACHE_HOME, else $HOME/.cache (absolute paths only)
pub fn cache_home() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        if !xdg.is_empty() && xdg.starts_with('/') {
            return Some(PathBuf::from(xdg));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() && home.starts_with('/') {
            return Some(PathBuf::from(format!("{home}/.cache")));
        }
    }
    None
}

/// a build folder under the shared /var/tmp must be our own: created here with mode 0700 (not recursive), or an existing
/// directory (not a link) owned by `uid` and closed to others; anything else is refused, never followed or changed.
#[cfg(unix)]
pub fn check_shared_build_root(dir: &Path, uid: u32) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let refuse = |why: &str| Err(format!("The build folder {} is not reGranwich's own ({why}). Delete it, or move reGranwich's data folder to a path with plain letters only (e.g. ~/Games/reGranwich).", dir.display()));
    let check = |m: std::fs::Metadata| -> Result<(), String> {
        if m.file_type().is_symlink() || !m.file_type().is_dir() { return refuse("a link or not a folder"); }
        if m.uid() != uid { return refuse("owned by someone else"); }
        if m.mode() & 0o077 != 0 { return refuse("open to other users"); }
        Ok(())
    };
    match fs::symlink_metadata(dir) {
        Ok(m) => check(m),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => match fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => check(fs::symlink_metadata(dir).map_err(|e| format!("The build folder {} cannot be read ({e}).", dir.display()))?),
            Err(e) => Err(format!("The build folder {} could not be created ({e}).", dir.display())),
        },
        Err(e) => Err(format!("The build folder {} cannot be read ({e}).", dir.display())),
    }
}

/// this process's user id without a libc dependency: the owner of /proc/self, else of $HOME
#[cfg(unix)]
pub fn current_uid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self").or_else(|_| fs::metadata(env::var("HOME").unwrap_or_default())).map(|m| m.uid()).unwrap_or(0)
}

#[cfg(all(test, unix))]
mod unix_build_root_tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    #[test]
    fn plain_unix_paths() {
        for p in ["/home/u/regranwich", "/home/u/.local/share/regranwich", "/home/u/.cache/regranwich-build-abcd1234", "/x/re(Nowhere)_[1]~+=@", "/home/u/data/"] {
            assert!(plain_unix_path(p), "{p}");
        }
        for p in ["", "relative/x", "/home/j\u{fc}rgen/data", "/home/u/\u{30c6}\u{30b9}\u{30c8}", "/home/u/Bob\u{2019}s", "/home/u/a&b", "/home/u/x!", "/home/u//x", "/home/u/../x", "/home/u/./x"] {
            assert!(!plain_unix_path(p), "{p}");
        }
    }

    #[test]
    fn build_root_unix_choice() {
        assert_eq!(build_root_unix(Path::new("/home/u/regranwich"), None, 1000), Path::new("/home/u/regranwich"));
        let bob = build_root_unix(Path::new("/home/j\u{fc}rgen/regranwich-data"), Some(Path::new("/home/u/.cache")), 1000);
        let t = bob.to_string_lossy().into_owned();
        assert!(t.starts_with("/home/u/.cache/regranwich-build-") && t.len() == "/home/u/.cache/regranwich-build-".len() + 8, "{t}");
        assert!(t["/home/u/.cache/regranwich-build-".len()..].chars().all(|c| c.is_ascii_hexdigit()), "{t}");
        
        let bob2 = build_root_unix(Path::new("/home/j\u{fc}rgen/regranwich-data"), Some(Path::new("/home/j\u{fc}rgen/.cache")), 1000);
        assert!(bob2.to_string_lossy().starts_with("/var/tmp/regranwich-build-1000-"));
        assert_eq!(build_root_unix(Path::new("/home/u/regranwich"), None, 1000), Path::new("/home/u/regranwich"));
        assert_eq!(build_root_unix(Path::new("/home/u/regranwich"), Some(Path::new("/home/u/.cache")), 1000), Path::new("/home/u/regranwich"));
        // the default data folder stays where it is (a '.' element is fine on unix)
        assert_eq!(build_root_unix(Path::new("/home/u/.local/share/regranwich"), None, 1000), Path::new("/home/u/.local/share/regranwich"));
        // no cache home: /var/tmp; the same root: the same folder; another root: another folder
        let none = build_root_unix(Path::new("/home/j\u{fc}rgen/regranwich-data"), None, 1000);
        let t = none.to_string_lossy().into_owned();
        assert!(t.starts_with("/var/tmp/regranwich-build-1000-") && t.len() == "/var/tmp/regranwich-build-1000-".len() + 8, "{t}");
        assert_eq!(build_root_unix(Path::new("/home/j\u{fc}rgen/regranwich-data"), Some(Path::new("/home/u/.cache")), 1000), bob);
        assert_ne!(build_root_unix(Path::new("/home/j\u{fc}rgen/other"), Some(Path::new("/home/u/.cache")), 1000), bob);
        assert_ne!(build_root_unix(Path::new("/home/j\u{fc}rgen/regranwich-data"), None, 1001), none);
    }

    #[test]
    fn check_shared_build_root_test() {
        let test_dir = std::env::temp_dir().join(format!("rbr-test-{}", std::process::id()));
        let d1 = test_dir.join("d1");
        let d2 = test_dir.join("d2");
        let d3 = test_dir.join("d3");
        
        // Create test directory
        let _ = std::fs::remove_dir_all(&test_dir);
        std::fs::create_dir_all(&test_dir).unwrap();
        
        // Test creating a new directory
        check_shared_build_root(&d1, current_uid()).unwrap();
        let metadata = std::fs::metadata(&d1).unwrap();
        assert_eq!(metadata.mode() & 0o777, 0o700);
        
        // Test re-checking existing directory
        check_shared_build_root(&d1, current_uid()).unwrap();
        
        // Test creating directory with wrong permissions
        std::fs::create_dir_all(&d2).unwrap();
        std::fs::set_permissions(&d2, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(check_shared_build_root(&d2, current_uid()).is_err());
        
        // Test symlink
        std::os::unix::fs::symlink(&d1, &d3).unwrap();
        assert!(check_shared_build_root(&d3, current_uid()).is_err());
        
        // Test wrong uid
        let fake_uid = current_uid() + 1;
        assert!(check_shared_build_root(&d1, fake_uid).is_err());
        // a plain file is refused
        let f = test_dir.join("f"); std::fs::write(&f, b"x").unwrap();
        assert!(check_shared_build_root(&f, current_uid()).is_err());
        
        // Cleanup
        let _ = std::fs::remove_dir_all(&test_dir);
    }
}

#[cfg(test)]
mod build_root_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn plain_paths() {
        for p in ["C:\\Games\\reGranwich", "C:\\rn test\\data", "/home/u/regranwich", "C:\\x\\re(Nowhere)_[1]~+=@", "C:\\Games\\reGranwich\\"] {
            assert!(plain_build_path(p), "{p}");
        }
        for p in ["C:\\rn test\\Bob\u{2019}s stuff", "C:\\J\u{fc}rgen\\d", "C:\\\u{30c6}\u{30b9}\u{30c8}", "C:\\Bob's", "C:\\a&b", "C:\\x!",
                  "/home/u/.local/share/regranwich", "C:\\a\\\\b", "", "\\\\ser\u{2019}ver\\share"] {
            assert!(!plain_build_path(p), "{p}");
        }
    }

    /// an update of an installation that stopped half way: its files move to the new build folder, or, when that exists already, its downloads do
    #[test]
    fn an_old_cache_is_taken_over() {
        let t = env::temp_dir().join(format!("rg-adopt-{}", std::process::id())); let _ = fs::remove_dir_all(&t);
        let (old, new) = (t.join("data/build-cache"), t.join("base/build-1/build-cache"));
        let fill = || for (f, c) in [("downloads/g.zip", "whole"), ("downloads/j.zip.part", "pa"), ("target/release/x", "x"), ("original/bblit2.exe", "exe")] {
            fs::create_dir_all(old.join(f).parent().unwrap()).unwrap(); fs::write(old.join(f), c).unwrap();
        };
        let read = |f: &str| fs::read_to_string(new.join(f)).unwrap_or_default();
        fill(); rename_cache(&old, &new); assert!(!old.exists() && !new.join("target").exists());
        assert_eq!((read("downloads/g.zip"), read("downloads/j.zip.part"), read("original/bblit2.exe")), ("whole".into(), "pa".into(), "exe".into()));
        // the new folder is there already, with one of the files
        fill(); fs::write(new.join("downloads/g.zip"), "newer").unwrap(); fs::remove_file(new.join("downloads/j.zip.part")).unwrap();
        rename_cache(&old, &new); assert!(old.exists(), "nothing is written over"); take_downloads(&old, &new); assert!(!old.exists());
        assert_eq!((read("downloads/g.zip"), read("downloads/j.zip.part")), ("newer".into(), "pa".into()));
        // nothing old, or the same folder: untouched
        for o in [&old, &new] { rename_cache(o, &new); take_downloads(o, &new); }
        assert_eq!(read("downloads/g.zip"), "newer"); fs::remove_dir_all(&t).unwrap();
    }

    /// Windows' limit of 259 characters
    #[test]
    fn long_folders() {
        for user in ["m", "abcdefghijkl", "abcdefghijklmnopqrst"] {
            let base = format!("C:\\Users\\{user}\\AppData\\Local");
            let r = build_root_for(Path::new(&format!("C:\\Users\\{user}\\Downloads\\regranwich-0.2.0-windows-x64\\reGranwich\\regranwich-data")), true, &base);
            let longest = crate::setup::path_len(&r) + "\\build-cache\\".len() + BUILD_INNER; assert!(longest <= 259, "{user}: {longest}");
            if user.len() > 11 { assert!(r.starts_with(&base) || r.to_string_lossy().starts_with(&base), "{r:?}"); }
        }
        // the longest folder in which 0.1.0 could unpack Ghidra (its longest name: 160 below the cache) keeps its finished build
        let old = format!("C:\\{}", "x".repeat(259 - 160 - "\\build-cache\\".len() - 3));
        assert_eq!(build_root_for(Path::new(&old), true, "C:"), Path::new(&old));
        assert_ne!(build_root_for(Path::new(&format!("{old}x")), true, "C:"), Path::new(&format!("{old}x")));
    }

    #[test]
    fn build_root_choice() {
        assert_eq!(build_root_for(Path::new("C:\\Games\\reGranwich"), true, "C:"), Path::new("C:\\Games\\reGranwich"));
        assert_eq!(build_root_for(Path::new("/home/j\u{fc}rgen/data"), false, "C:"), Path::new("/home/j\u{fc}rgen/data"));
        let bob = build_root_for(Path::new("C:\\rn test\\Bob\u{2019}s stuff\\regranwich-data"), true, "C:");
        let t = bob.to_string_lossy().into_owned();
        assert!(t.starts_with("C:\\reGranwich\\build-") && t.len() == "C:\\reGranwich\\build-".len() + 8, "{t}");
        assert!(t["C:\\reGranwich\\build-".len()..].chars().all(|c| c.is_ascii_hexdigit()), "{t}");
        // the same folder in another letter case: the same build folder; another folder: another one
        assert_eq!(build_root_for(Path::new("C:\\RN TEST\\BOB\u{2019}S STUFF\\REGRANWICH-DATA"), true, "C:"), bob);
        assert_ne!(build_root_for(Path::new("C:\\rn test\\J\u{fc}rgen\\regranwich-data"), true, "C:"), bob);
        let j = build_root_for(Path::new("C:\\J\u{fc}rgen"), true, "C:\\Users\\bob\\AppData\\Local");
        assert!(j.to_string_lossy().starts_with("C:\\Users\\bob\\AppData\\Local\\reGranwich\\build-"), "{j:?}");
    }
}
