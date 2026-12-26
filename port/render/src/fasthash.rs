//! Hash maps for the vertex path: std's maps with a small multiplicative hash (FxHash's mixing, the high bits folded down for keys that are multiples of
//! 16) in place of SipHash. Only for keys the game or the host makes.
use std::hash::{BuildHasherDefault, Hasher};
pub type HashMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<Fast>>;
pub type HashSet<K> = std::collections::HashSet<K, BuildHasherDefault<Fast>>;
#[derive(Default, Clone, Copy)]
pub struct Fast(u64);
impl Hasher for Fast {
    #[inline] fn finish(&self) -> u64 { self.0 ^ (self.0 >> 32) }
    #[inline] fn write_u64(&mut self, v: u64) { self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95); }
    #[inline] fn write_u32(&mut self, v: u32) { self.write_u64(v as u64) }
    #[inline] fn write_u8(&mut self, v: u8) { self.write_u64(v as u64) }
    #[inline] fn write_usize(&mut self, v: usize) { self.write_u64(v as u64) }
    fn write(&mut self, b: &[u8]) { for c in b.chunks(8) { let mut w = [0u8; 8]; w[..c.len()].copy_from_slice(c); self.write_u64(u64::from_le_bytes(w)); } self.write_u64(b.len() as u64); }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vertex_addresses_spread() {
        // the real keys: 0x8000 slots of 16 bytes; low 12 bits (bucket) and top 7 bits (tag) of the hash
        let h = |a: u32| { let mut f = Fast::default(); f.write_u32(a); f.finish() };
        let mut n = vec![0u32; 4096]; let mut t = [0u32; 128];
        for i in 0..0x8000u32 { let x = h(0x0293_0040 + 16 * i); n[(x & 4095) as usize] += 1; t[(x >> 57) as usize] += 1; }
        assert!(*n.iter().max().unwrap() <= 32, "{:?}", n.iter().max()); assert!(t.iter().all(|&c| (64..=512).contains(&c)), "{t:?}");
    }
}
