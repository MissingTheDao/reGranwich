//! PS1 blend modes, step 1 (diagnostic, REGRANWICH_DIAG_TIM=1): the colours of the PS1 images (TIM) the original's converter
//! 0x42d440 gets, by the blend mode their polygons ask for, with the PS1's semi-transparency bit (bit 15), which the PC version ignores. Hand-written.
use a2m_gen_runtime::mem::Mem;

pub const CONVERT: u32 = 0x42d440;   // (colours: count +0xc, pointer +0x10; texture number; flag)
const TABLE: u32 = 0x4d0388;         // pointer to the texture table, 0x30 bytes each, mode at +0x10 (0-3 = the PS1's, 4 = opaque)

/// Colours with the bit, without it, black with it, black without it (black without it is never drawn on the PS1).
pub fn count(c: impl Iterator<Item = u16>) -> [u32; 4] { let mut n = [0; 4]; for x in c { n[2 * (x & 0x7fff == 0) as usize + (x & 0x8000 == 0) as usize] += 1; } n }
pub fn on() -> bool { static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *O.get_or_init(|| std::env::var_os("REGRANWICH_DIAG_TIM").is_some()) }
pub fn on_entry(mem: &Mem, f: u32, args: &[u32]) {
    if f != CONVERT || !on() || args.len() < 2 { return; }
    let (n, p, t) = (mem.i32(args[0] + 0xc), mem.u32(args[0] + 0x10), mem.u32(TABLE));
    if n <= 0 || p == 0 || t == 0 { return; }
    let c = count((0..n as u32).map(|i| mem.u16(p + 2 * i)));
    eprintln!("tim: texture {} mode {} colours {n}: with the bit {}, without {}, black with {}, black without {}", args[1], mem.u16(t + args[1] * 0x30 + 0x10), c[0], c[1], c[2], c[3]);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn colours_by_bit() { assert_eq!(count([0u16, 0x8000, 0x8000, 0x1f, 0x801f, 0xffff, 0x7fff, 0xfc00].into_iter()), [3, 2, 2, 1]); }
}
