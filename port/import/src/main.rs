//! regranwich-import <disc image, folder or drive> <new folder>
use std::path::Path;
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [from, out] = a.as_slice() else { eprintln!("regranwich-import <disc image (.cue, .bin, .iso), folder or drive> <new folder>"); std::process::exit(2) };
    let mut shown = 0;
    let list = match regranwich_import::edition(Path::new(from)) { Ok(e) => { println!("edition {}", e.name()); e.list() } Err(e) => { eprintln!("{e}"); std::process::exit(1) } };
    match regranwich_import::import(Path::new(from), Path::new(out), list, &mut |d, n| { let p = d * 100 / n.max(1); if p / 10 > shown { shown = p / 10; println!("{p} %"); } }) {
        Ok(n) => println!("{n} files imported"),
        Err(e) => { eprintln!("{e}"); std::process::exit(1) }
    }
}
