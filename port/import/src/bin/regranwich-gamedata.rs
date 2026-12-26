//! regranwich-gamedata <bblit2.exe> <folder>: writes <folder>/game-data.bin, the last step of the build
use std::path::Path;
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [exe, out] = a.as_slice() else { eprintln!("regranwich-gamedata <bblit2.exe> <folder>"); std::process::exit(2) };
    match regranwich_import::gamedata::write(Path::new(exe), Path::new(out)) { Ok(p) => println!("{}", p.display()), Err(e) => { eprintln!("{e}"); std::process::exit(1) } }
}
