//! brightness: the PC turns a world vertex's level colour byte into
//! byte / 255 (table 0x4d1e8c, 0x424f60) and modulates in GL (no 2x stage); the PS1 GPU modulates the same byte as
//! byte / 128 and saturates after the modulate. The exact correction: the 3D world's vertex colours x 255 / 128,
//! unclamped (retro-gl11's colour scale; its shader saturates after the texture modulate). 2D, HUD, text unchanged.
//! The model is open (measured PS1 / PC 1.05-1.48 by surface), so what ships is the
//! general brightness: GENERAL_GAIN on the 3D world in Modern, off in
//! Original. REGRANWICH_PS1_LIGHT = on (the general gain) | ps1 (255 / 128, experimental) | off | <scale>; live runs only.
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
/// 255 / 128: the PS1 modulate (0x80 = 1.0) over the PC's (byte / 255).
pub const PS1_SCALE: f32 = 255.0 / 128.0;
/// The general gain: the PC level colours are the PS1 bytes x 1.4 (hub data compare), so PS1 / PC = 255 / (128 x 1.4) = 1.42
/// on textured world surfaces; also the measured median of the hub fly-over (grass 1.37, sky / water 1.48).
pub const GENERAL_GAIN: f32 = 1.4;
static SCALE: AtomicU32 = AtomicU32::new(0);
pub fn configure(scale: Option<f32>) { SCALE.store(scale.map_or(0, f32::to_bits), Relaxed); }
pub fn scale() -> Option<f32> { let b = SCALE.load(Relaxed); (b != 0).then(|| f32::from_bits(b)) }
/// The setting: None = the preset (Modern the general gain, else off), "on" = the general gain, "ps1" = 255 / 128,
/// "off" = none, a number = that scale.
pub fn from_env(v: Option<&str>, preset: &str) -> Option<f32> {
    match v {
        Some("off") | Some("0") => None,
        Some("on") | Some("1") => Some(GENERAL_GAIN),
        Some("ps1") => Some(PS1_SCALE),
        Some(x) => x.parse::<f32>().ok().filter(|k| *k > 0.0 && *k != 1.0),
        None => (preset == "modern").then_some(GENERAL_GAIN),
    }
}
thread_local! { static DIAG: std::cell::RefCell<std::collections::BTreeMap<u32, ([f64; 3], u32, [u32; 8])>> = std::cell::RefCell::new(Default::default()); }
static DIAG_STEPS: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
fn steps() -> &'static Vec<u32> { DIAG_STEPS.get_or_init(|| std::env::var("REGRANWICH_DIAG_COLORS").ok().map(|v| v.split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default()) }
pub fn diag_on() -> bool { !steps().is_empty() }
/// A 3D vertex's game colour under texture `t` (diagnostic).
pub fn diag_note(t: u32, c: [f32; 4]) {
    DIAG.with(|d| { let mut d = d.borrow_mut(); let e = d.entry(t).or_insert(([0.0; 3], 0, [0; 8]));
        for k in 0..3 { e.0[k] += c[k] as f64; } e.1 += 1; let l = (c[0] + c[1] + c[2]) / 3.0; e.2[((l * 4.0).max(0.0) as usize).min(7)] += 1; });
}
/// The frame's swap: print the colours if this step is listed, then clear.
pub fn diag_frame(step: Option<u32>) {
    if !diag_on() { return; }
    DIAG.with(|d| { let mut d = d.borrow_mut();
        if step.is_some_and(|s| steps().contains(&s)) {
            let mut all = [0u32; 8];
            for (t, (sum, n, h)) in d.iter() { for k in 0..8 { all[k] += h[k]; } if *n >= 30 { eprintln!("colors step {step:?} tex {t}: n {n} mean ({:.3} {:.3} {:.3}) hist(0.25 bins up to 2) {h:?}", sum[0] / *n as f64, sum[1] / *n as f64, sum[2] / *n as f64); } }
            eprintln!("colors step {step:?} all 3D vertices: luminance bins of 0.25 (0..2) {all:?}");
        }
        d.clear(); });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings() {
        assert_eq!(from_env(None, "modern"), Some(GENERAL_GAIN));
        assert_eq!(from_env(None, "original"), None);
        assert_eq!(from_env(Some("off"), "modern"), None);
        assert_eq!(from_env(Some("2.0"), "original"), Some(2.0));
        assert_eq!(from_env(Some("1"), "original"), Some(GENERAL_GAIN));
        assert_eq!(from_env(Some("ps1"), "modern"), Some(PS1_SCALE));
    }
}
