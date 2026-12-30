//! The app menu entry. Linux: $XDG_DATA_HOME/applications/regranwich.desktop (default ~/.local/share) pointing at the launcher, or at the AppImage file when it runs
//! from one, and its icon; written once setup is done and looked at again at every start, so a moved launcher keeps a working entry. An unchanged entry is not
//! rewritten. REGRANWICH_NO_MENU=1 skips it. Windows: a Start menu shortcut, made by PowerShell's WScript.Shell (part of Windows), redone only when the launcher's
//! path changes (marker file).
use std::env;
use std::fs;
use std::path::PathBuf;

/// the launcher's icon, our own drawing
const ICON: &[u8] = include_bytes!("../assets/regranwich.png");

/// desktop-entry quoting of one Exec argument (spec: double quotes, backslash before " ` $ and \)
fn quote(s: &str) -> String {
    let mut q = String::from("\"");
    for c in s.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') { q.push('\\'); }
        q.push(c);
    }
    q.push('"');
    // then the string-value escape (a backslash is written twice) and the field code escape (% as %%)
    q.replace('\\', "\\\\").replace('%', "%%")
}

/// a plain desktop-entry string value (TryExec): a backslash is written twice
fn string_value(s: &str) -> String { s.replace('\\', "\\\\") }

/// writes (or refreshes) the app menu entry; errors are only logged
pub fn install() {
    if env::var_os("REGRANWICH_NO_MENU").is_some() || crate::setup::portable_root().is_some() { return; }
    if cfg!(windows) { start_menu(); return; }
    if !cfg!(target_os = "linux") { return; }
    let Some(exe) = crate::setup::appimage().or_else(|| env::current_exe().ok()) else { return };
    let data = env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share")));
    let Some(data) = data else { return };
    let path = exe.to_string_lossy().into_owned();
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=reGranwich\nGenericName=Bugs Bunny & Taz: Time Busters (native port)\n\
         Comment=Play Bugs Bunny & Taz: Time Busters, built from your own copy\nExec={}\nTryExec={}\nIcon=regranwich\n\
         Categories=Game;\nTerminal=false\n", quote(&path), string_value(&path));
    let apps = data.join("applications");
    let file = apps.join("regranwich.desktop");
    if fs::read_to_string(&file).ok().as_deref() == Some(text.as_str()) { return; }
    {
        let dir = data.join("icons").join("hicolor").join("256x256").join("apps");
        if fs::create_dir_all(&dir).and_then(|_| fs::write(dir.join("regranwich.png"), ICON)).is_err() {
            eprintln!("[launcher] app menu: the icon could not be copied");
        }
    }
    match fs::create_dir_all(&apps).and_then(|_| fs::write(&file, text)) {
        Ok(()) => eprintln!("[launcher] app menu entry: {}", file.display()),
        Err(e) => eprintln!("[launcher] app menu entry not written ({e})"),
    }
}

/// a .ico holding one PNG image (Windows Vista+ reads PNG entries)
fn png_ico(png: &[u8]) -> Vec<u8> {
    let mut v = vec![0, 0, 1, 0, 1, 0];                    // ICONDIR: reserved, type 1 (icon), 1 image
    v.extend_from_slice(&[0, 0, 0, 0, 1, 0, 32, 0]);     // 256 x 256 (0 = 256), no palette, 1 plane, 32 bpp
    v.extend_from_slice(&(png.len() as u32).to_le_bytes());
    v.extend_from_slice(&22u32.to_le_bytes());           // data right after the 6 + 16 byte header
    v.extend_from_slice(png);
    v
}

/// the PowerShell script of the Start menu shortcut: constant text, the paths come from $env:RG_*
fn shortcut_script(icon: bool) -> String {
    format!("$s = (New-Object -ComObject WScript.Shell).CreateShortcut($env:RG_LNK); $s.TargetPath = $env:RG_EXE; \
             $s.WorkingDirectory = $env:RG_DIR; $s.Description = 'Bugs Bunny & Taz: Time Busters, built from your own copy'; {}$s.Save()",
            if icon { "$s.IconLocation = $env:RG_ICO; " } else { "" })
}

/// the Start menu shortcut (Windows); errors are only logged
fn start_menu() {
    let (Some(appdata), Some(local), Ok(exe)) = (env::var_os("APPDATA"), env::var_os("LOCALAPPDATA"), env::current_exe()) else { return };
    let lnk = PathBuf::from(appdata).join("Microsoft").join("Windows").join("Start Menu").join("Programs").join("reGranwich.lnk");
    let own = PathBuf::from(local).join("reGranwich");
    let (ico, marker) = (own.join("regranwich.ico"), own.join("startmenu.txt"));
    let target = exe.to_string_lossy().into_owned();
    if lnk.is_file() && fs::read_to_string(&marker).ok().as_deref() == Some(target.as_str()) { return; }
    let _ = fs::create_dir_all(&own);
    let icon_ok = fs::write(&ico, png_ico(ICON)).is_ok();
    let workdir = exe.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    // the paths reach PowerShell as environment variables, never in the script text (PowerShell also takes the
    // curly quotes U+2018-U+201B as quotes, so a folder like "Bob\u{2019}s games" broke a quoted literal or injected code)
    let mut c = std::process::Command::new(crate::build::sys_tool("WindowsPowerShell\\v1.0\\powershell.exe"));
    c.args(["-NoProfile", "-NonInteractive", "-Command", &shortcut_script(icon_ok)]);
    c.env("RG_LNK", &lnk).env("RG_EXE", &exe).env("RG_DIR", &workdir).env("RG_ICO", &ico);
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; c.creation_flags(0x0800_0000); }   // CREATE_NO_WINDOW
    match c.status() {
        Ok(st) if st.success() && lnk.is_file() => { let _ = fs::write(&marker, &target); eprintln!("[launcher] Start menu shortcut: {}", lnk.display()); }
        Ok(st) => eprintln!("[launcher] Start menu shortcut not made (PowerShell exit {:?})", st.code()),
        Err(e) => eprintln!("[launcher] Start menu shortcut not made (PowerShell did not start: {e})"),
    }
}

#[cfg(test)]
mod t {
    /// the entry for an AppImage path with a space, written into a scratch XDG_DATA_HOME
    #[cfg(not(windows))]
    #[test]
    fn entry() {
        let d = std::env::temp_dir().join(format!("rg-desktop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::env::set_var("XDG_DATA_HOME", &d);
        std::env::set_var("APPIMAGE", "/home/x/My Apps/regranwich-0.2.0-x86_64.AppImage");
        std::env::set_var("APPDIR", std::env::current_exe().unwrap().parent().unwrap());   // our own AppImage
        super::install();
        let t = std::fs::read_to_string(d.join("applications").join("regranwich.desktop")).unwrap();
        assert!(t.contains("Exec=\"/home/x/My Apps/regranwich-0.2.0-x86_64.AppImage\"\n"));
        assert!(t.contains("TryExec=/home/x/My Apps/regranwich-0.2.0-x86_64.AppImage\n"));
        let _ = std::fs::remove_dir_all(&d);
    }
    /// percent, backslash and quote in a path
    #[test]
    fn escapes() {
        assert_eq!(super::quote("/a/100% b"), "\"/a/100%% b\"");
        assert_eq!(super::quote("/a\\b"), "\"/a\\\\\\\\b\"");
        assert_eq!(super::quote("/a\"$b"), "\"/a\\\\\"\\\\$b\"");
        assert_eq!(super::string_value("/a\\b"), "/a\\\\b");
    }
    /// the shortcut script never contains a path (quotes of any kind in a folder name cannot reach it)
    #[test]
    fn shortcut_script_has_no_paths() {
        for icon in [false, true] {
            let t = super::shortcut_script(icon);
            assert!(t.contains("$env:RG_LNK") && t.contains("$env:RG_EXE") && t.contains("$env:RG_DIR"));
            assert_eq!(t.contains("$env:RG_ICO"), icon);
            assert!(!t.chars().any(|c| ('\u{2018}'..='\u{201b}').contains(&c)) && t.matches('\'').count() == 2, "{t}");
        }
    }
    /// the ICO header around a PNG
    #[test]
    fn ico() {
        let v = super::png_ico(&[1, 2, 3]);
        assert_eq!(v.len(), 25);
        assert_eq!(&v[..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(&v[14..18], &3u32.to_le_bytes());
        assert_eq!(&v[18..22], &22u32.to_le_bytes());
    }
}
