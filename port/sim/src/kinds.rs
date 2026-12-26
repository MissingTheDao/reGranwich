//! Indirect calls of generated code (c2rs emits crate::kinds::indirect for every call through a pointer). Hand-written.
use crate::mem::Mem;
use crate::{OutsideB, Sim};

/// The GL slots (addresses of the exe's GL function-pointer table, 0x4d168c..0x4d1c94, tables/glslots.tsv).
const GL_SLOTS: std::ops::RangeInclusive<u32> = 0x4d168c..=0x4d1c94;

/// `ptr` is the address the call reads its target from: a GL slot goes to the host's GL layer; otherwise the target
/// word is dispatched to the generated function at that address, or to the host if there is none.
pub fn indirect(mem: &mut Mem, sim: &Sim, out: &mut dyn OutsideB, ptr: u32, args: &[u32]) -> u32 {
    if GL_SLOTS.contains(&ptr) { return out.gl_call(mem, ptr, args); }
    let target = mem.u32(ptr);
    match crate::gen::byaddr::call(mem, sim, out, target, args) {
        Some(r) => r.unwrap_or(0),
        None => written(mem, sim, out, target, args).unwrap_or_else(|| out.indirect_unknown(mem, ptr, target, args)),
    }
}

/// A call through a function pointer already loaded from memory (hand inputs: CALL_PTRn): `target` is the code
/// address; dispatched to the generated function there, or to the host if there is none.
pub fn call_addr(mem: &mut Mem, sim: &Sim, out: &mut dyn OutsideB, target: u32, args: &[u32]) -> u32 {
    match crate::gen::byaddr::call(mem, sim, out, target, args) {
        Some(r) => r.unwrap_or(0),
        None => written(mem, sim, out, target, args).unwrap_or_else(|| out.indirect_unknown(mem, 0, target, args)),
    }
}

/// Functions the game reaches only through a pointer it stores itself, so that the decompile never listed them; written from their code. The other
/// address of that kind, 0x40f240, stands in for a keyboard device that could not be created: the host's always can.
fn written(mem: &mut Mem, sim: &Sim, out: &mut dyn OutsideB, target: u32, args: &[u32]) -> Option<u32> {
    match target { 0x419df0 => { slider(mem, sim, out, args.first().copied()?); Some(0) } _ => None }
}
/// 0x419df0, the picture of a slider of the first menu (volumes, contrast): its name above it in the middle, unless that is "xxx", then the bar (0x41adc0).
fn slider(mem: &mut Mem, sim: &Sim, out: &mut dyn OutsideB, item: u32) {
    let name = item + 0x2c; let text = mem.cstr_bytes(name); let n = text.len() as u32;
    if text != mem.cstr_bytes(0x48b4a8) {
        let frame = crate::gen::Frame::new(0x18); crate::gen::frame_enter(mem, frame.0, 0x18); let (size, rect) = (frame.0, frame.0 + 8);
        let dc = mem.u32(0x639320);
        out.text_extent(mem, dc, name, n, size);
        let (w, h) = (mem.i32(size), mem.i32(size + 4));
        let half = |v: i32| (v as f64 * mem_f32(mem, 0x481620)) as i32;   // -0.5
        let (left, top) = (half(w) - half(mem.i32(item + 0x78)) + mem.i32(item + 0x70), mem.i32(item + 0x74) - 0x1e);
        for (i, v) in [left, top, left + w, top + h].into_iter().enumerate() { mem.set_i32(rect + 4 * i as u32, v); }
        out.set_text_align(mem, dc, 0);
        let font = mem.u32(0x4d1dd8); out.select_object(mem, dc, font);
        out.set_bk_mode(mem, dc, 1);
        let colour = mem.u32(0x48b0d8) & 0xff_ffff; out.set_text_color(mem, dc, colour);
        out.draw_text_a(mem, dc, name, n as i32, rect, 0x101);   // DT_NOCLIP | DT_CENTER
    }
    crate::gen::f_0041adc0(mem, sim, out, item as _, 0);
}
fn mem_f32(mem: &Mem, a: u32) -> f64 { mem.f32(a) as f64 }
