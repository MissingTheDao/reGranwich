//! Renderer-input hash (smooth frames check (c)): `HashR` wraps the direct `GlRenderer` and, with
//! REGRANWICH_DIAG_FRAMEHASH=<file>, hashes every call it receives in order (frames: vertices, ops, projection,
//! viewport; texture uploads and deletes; resizes; output settings; presents) and writes one line per present:
//! `<step> <fnv64 hex> <calls>`. Without the variable it only forwards. Used to show that a live run's renderer input
//! is identical across builds (window pixels are not verified by it). Game-agnostic.

use retro_gl11::render::{GlRenderer, OutputConfig, PostAa};
use retro_gl11::state::{Op, Vertex};

pub struct HashR {
    pub r: GlRenderer,
    h: Option<(u64, u64, std::io::BufWriter<std::fs::File>)>,
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
fn fnv(mut h: u64, b: &[u8]) -> u64 { for &x in b { h ^= x as u64; h = h.wrapping_mul(0x0100_0000_01b3); } h }

impl HashR {
    pub fn new(r: GlRenderer) -> HashR {
        let h = std::env::var("REGRANWICH_DIAG_FRAMEHASH").ok().and_then(|p| std::fs::File::create(p).ok())
            .map(|f| (FNV_OFFSET, 0, std::io::BufWriter::new(f)));
        HashR { r, h }
    }
    fn add(&mut self, what: &str, data: std::fmt::Arguments) {
        if let Some((h, n, _)) = self.h.as_mut() { *h = fnv(fnv(*h, what.as_bytes()), data.to_string().as_bytes()); *n += 1; }
    }
    fn line(&mut self) {
        let step = crate::calllog::step_now();
        if let Some((h, n, w)) = self.h.as_mut() {
            use std::io::Write;
            let _ = writeln!(w, "{} {:016x} {}", step.map(|s| s as i64).unwrap_or(-1), h, n);
            let _ = w.flush();
            *h = FNV_OFFSET; *n = 0;
        }
    }
    pub fn gpu(&self) -> &retro_wgpu::Gpu { self.r.gpu() }
    pub fn resize(&mut self, w: u32, h: u32) { self.add("resize", format_args!("{w} {h}")); self.r.resize(w, h) }
    pub fn resize_surface(&mut self, w: u32, h: u32) { self.add("resize_surface", format_args!("{w} {h}")); self.r.resize_surface(w, h) }
    pub fn set_cutout_edges(&mut self, on: retro_gl11::render::CutoutEdges) { self.add("set_cutout_edges", format_args!("{on:?}")); self.r.set_cutout_edges(on); }
    pub fn mark_texture_hud(&mut self, name: u32) { self.add("mark_texture_hud", format_args!("{name}")); self.r.mark_texture_hud(name); }
    pub fn set_texture_filter(&mut self, aniso: u16, bleed: u32) {
        self.add("set_texture_filter", format_args!("{aniso} {bleed}")); self.r.set_texture_filter(aniso > 0, aniso.max(1)); self.r.set_edge_bleed(bleed);
    }
    pub fn set_output(&mut self, cfg: OutputConfig, last: &mut Option<PostAa>) { self.add("set_output", format_args!("{cfg:?}")); self.r.set_output(cfg, last) }
    pub fn tex_image(&mut self, name: u32, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
        if let Some((hh, n, _)) = self.h.as_mut() { *hh = fnv(fnv(*hh, format!("tex_image {name} {w} {h}").as_bytes()), rgba); *n += 1; }
        self.r.tex_image(name, w, h, rgba)
    }
    pub fn delete_texture(&mut self, name: u32) { self.add("delete_texture", format_args!("{name}")); self.r.delete_texture(name) }
    pub fn frame(&mut self, v: &[Vertex], ops: &[Op], proj: &[f32; 16], vp: (i32, i32, i32, i32)) {
        self.add("frame", format_args!("{v:?} {ops:?} {proj:?} {vp:?}"));
        self.r.frame(v, ops, proj, vp)
    }
    pub fn present(&mut self) -> Result<Option<retro_wgpu::Image>, String> { self.add("present", format_args!("")); self.line(); self.r.present() }
    pub fn present_capture(&mut self, c: bool) -> Result<Option<retro_wgpu::Image>, String> { self.add("present", format_args!("")); self.line(); self.r.present_capture(c) }
}
