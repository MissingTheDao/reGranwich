//! Hi-res HUD / menu art and font (pure nearest at the continuous scale): the 2D screen inserts (0x41cff0 / 0x41cb30: text, menu art; 0x41d3a0 /
//! 0x41d5f0 / 0x41d9d0 / 0x41d7d0: HUD pieces)
//! sample their textures nearest-neighbour; the 3D world, world sprites (0x41c660) and the controller glyph icons keep the
//! GL filter. Modern on, Original off (REGRANWICH_HIRES_2D).
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static ON: AtomicBool = AtomicBool::new(false);
static TRACK: AtomicBool = AtomicBool::new(false);
pub fn configure(on: bool) { ON.store(on, Relaxed); }
pub fn on() -> bool { ON.load(Relaxed) }

thread_local! {
    /// this frame's 2D insert vertex blocks (4 vertices of 16 bytes each)
    static FLAT: std::cell::RefCell<std::collections::HashSet<u32>> = std::cell::RefCell::new(std::collections::HashSet::new());
}
/// A 2D screen insert wrote its quad at `blk`.
pub fn flat_block(blk: u32) { if on() || TRACK.load(Relaxed) { FLAT.with(|f| { f.borrow_mut().insert(blk); }); } }
/// The vertex at `ptr` belongs to a 2D screen insert this frame.
pub fn is_flat(ptr: u32) -> bool { on() && FLAT.with(|f| { let f = f.borrow(); (0..4).any(|i| f.contains(&ptr.wrapping_sub(16 * i))) }) }
/// The same without the hi-res setting: is the vertex at `ptr` a flat insert's (text, prompts)? For the texture filter (texture filter).
pub fn flat_drawn(ptr: u32) -> bool { FLAT.with(|f| { let f = f.borrow(); (0..4).any(|i| f.contains(&ptr.wrapping_sub(16 * i))) }) }
/// The texture filter needs the flat inserts even with the hi-res setting off.
pub fn track(on: bool) { TRACK.store(on, Relaxed); }
/// End of a frame (glrender's swap).
pub fn frame_done() { FLAT.with(|f| f.borrow_mut().clear()); }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blocks() {
        configure(true);
        flat_block(0x1000);
        assert!(is_flat(0x1000) && is_flat(0x1030) && !is_flat(0x1040) && !is_flat(0xff0));
        frame_done();
        assert!(!is_flat(0x1000));
        configure(false);
        flat_block(0x2000);
        assert!(!is_flat(0x2000) && !flat_drawn(0x2000));
        track(true);
        flat_block(0x3000);
        assert!(flat_drawn(0x3010) && !is_flat(0x3010) && !flat_drawn(0x3040));   // tracked, but the hi-res setting stays off
        track(false); frame_done();
    }
}
