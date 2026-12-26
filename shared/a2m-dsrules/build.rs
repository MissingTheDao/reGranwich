// The opt-in drift check (feature renowhere-drift): RENOWHERE_DSMODEL = the absolute path of reNowhere's frozen
// sim/src/dsmodel.rs; tests/renowhere_drift.rs includes it as a module. Without the feature nothing is generated.
fn main() {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("renowhere_dsmodel.rs");
    println!("cargo:rerun-if-env-changed=RENOWHERE_DSMODEL");
    let body = match (std::env::var("CARGO_FEATURE_RENOWHERE_DRIFT"), std::env::var("RENOWHERE_DSMODEL")) {
        (Ok(_), Ok(p)) => {
            println!("cargo:rerun-if-changed={p}");
            format!("#[allow(dead_code, unexpected_cfgs)]\n#[path = {p:?}]\nmod renowhere;\n")
        }
        (Ok(_), Err(_)) => "compile_error!(\"feature renowhere-drift needs RENOWHERE_DSMODEL=<path of reNowhere's sim/src/dsmodel.rs>\");\n".into(),
        _ => String::new(),
    };
    std::fs::write(out, body).unwrap();
}
