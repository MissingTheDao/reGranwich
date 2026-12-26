//! The Windows program's version details and icon. Needs a windres (WINDRES, or x86_64-w64-mingw32-windres); without one the build goes on with a warning.
//! REGRANWICH_VERSION sets the version, else the crate's.
use std::{env, fs, process::Command};

fn main() {
    for v in ["REGRANWICH_VERSION", "WINDRES"] { println!("cargo:rerun-if-env-changed={v}"); }
    for f in ["build.rs", "assets/regranwich.png"] { println!("cargo:rerun-if-changed={f}"); }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") { return; }
    if let Err(e) = resource() { println!("cargo:warning=no version details in the Windows program: {e}"); }
}

fn resource() -> Result<(), String> {
    let version: String = env::var("REGRANWICH_VERSION").ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| env::var("CARGO_PKG_VERSION").unwrap_or_default())
        .chars().filter(|c| c.is_ascii_alphanumeric() || ".-+".contains(*c)).collect();
    let mut n: Vec<u16> = version.split('.').map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0)).collect();
    n.resize(4, 0);
    let num = n.iter().map(u16::to_string).collect::<Vec<_>>().join(",");
    let out = env::var("OUT_DIR").map_err(|e| e.to_string())?;
    let png = fs::read("assets/regranwich.png").map_err(|e| e.to_string())?;
    // one 256 x 256 PNG as an .ico: 6 bytes header, 16 bytes entry, the picture
    let mut ico = vec![0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 1, 0, 32, 0];
    ico.extend((png.len() as u32).to_le_bytes()); ico.extend(22u32.to_le_bytes()); ico.extend(&png);
    fs::write(format!("{out}/icon.ico"), ico).map_err(|e| e.to_string())?;
    let values: String = [("FileDescription", "reGranwich launcher"), ("FileVersion", &version), ("ProductName", "reGranwich"), ("ProductVersion", &version),
        ("OriginalFilename", "regranwich.exe"), ("InternalName", "regranwich"), ("LegalCopyright", "MIT OR Apache-2.0")]
        .iter().map(|(k, v)| format!("VALUE \"{k}\", \"{v}\\0\"\n")).collect();
    fs::write(format!("{out}/version.rc"), format!("1 ICON \"icon.ico\"\n1 VERSIONINFO\nFILEVERSION {num}\nPRODUCTVERSION {num}\nFILEOS 0x40004\nFILETYPE 0x1\nBEGIN\n\
        BLOCK \"StringFileInfo\"\nBEGIN\nBLOCK \"040904B0\"\nBEGIN\n{values}END\nEND\nBLOCK \"VarFileInfo\"\nBEGIN\nVALUE \"Translation\", 0x409, 1200\nEND\nEND\n"))
        .map_err(|e| e.to_string())?;
    let windres = env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
    let st = Command::new(&windres).current_dir(&out).args(["version.rc", "-O", "coff", "-o", "version.o"]).status().map_err(|e| format!("{windres}: {e}"))?;
    if !st.success() { return Err(format!("{windres}: {st}")); }
    println!("cargo:rustc-link-arg-bins={out}/version.o");
    Ok(())
}
