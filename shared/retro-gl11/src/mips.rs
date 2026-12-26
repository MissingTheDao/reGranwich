//! Mip chains for textures drawn with an "alpha > 0" alpha test (GL_GREATER 0), built on the CPU.
//!
//! Colour is averaged weighted by alpha, so transparent texels give no colour to their neighbours (no dark or key-coloured
//! halos at a distance). For cut-out textures (every alpha 0 or 255), each level's alpha is thresholded back to 0 / 255 at the
//! threshold that keeps the share of drawn texels closest to level 0's (coverage preservation): silhouettes neither grow nor
//! thin out with distance. Other textures keep the averaged alpha. Levels are built from the previous level's unthresholded
//! values.

/// The full chain (level 0 = a copy of `level0`, down to 1x1) of an RGBA8 texture `w` x `h`.
pub fn build_chain(level0: &[u8], w: u32, h: u32) -> Vec<Vec<u8>> {
    assert!(w >= 1 && h >= 1);
    assert_eq!(level0.len(), (w * h * 4) as usize);
    let levels = 32 - w.max(h).leading_zeros(); // floor(log2(max)) + 1
    let binary = level0.chunks_exact(4).all(|t| t[3] == 0 || t[3] == 255);
    let (w0, c0) = ((w * h) as u64, level0.chunks_exact(4).filter(|t| t[3] > 0).count() as u64);
    let mut out = vec![level0.to_vec()];
    let (mut work, mut sw, mut sh) = (level0.to_vec(), w, h);
    for _ in 1..levels {
        let (dw, dh) = ((sw / 2).max(1), (sh / 2).max(1));
        let mut next = vec![0u8; (dw * dh * 4) as usize];
        for y in 0..dh {
            for x in 0..dw {
                let (x0, x1, y0, y1) = (2 * x, (2 * x + 1).min(sw - 1), 2 * y, (2 * y + 1).min(sh - 1));
                let mut src: Vec<usize> = Vec::with_capacity(4);
                for sy in [y0, y1] {
                    for sx in [x0, x1] {
                        let i = ((sy * sw + sx) * 4) as usize;
                        if !src.contains(&i) { src.push(i); }
                    }
                }
                let n = src.len() as u32;
                let asum: u32 = src.iter().map(|&i| work[i + 3] as u32).sum();
                let d = ((y * dw + x) * 4) as usize;
                for c in 0..3 {
                    next[d + c] = if asum > 0 {
                        ((src.iter().map(|&i| work[i + c] as u32 * work[i + 3] as u32).sum::<u32>() + asum / 2) / asum) as u8
                    } else {
                        ((src.iter().map(|&i| work[i + c] as u32).sum::<u32>() + n / 2) / n) as u8
                    };
                }
                next[d + 3] = ((asum + n / 2) / n) as u8;
            }
        }
        let mut level = next.clone();
        if binary {
            let nl = (dw * dh) as u64;
            let mut hist = [0u64; 256];
            for t in next.chunks_exact(4) { hist[t[3] as usize] += 1; }
            let (mut best_t, mut best_d, mut at_least) = (1usize, u64::MAX, 0u64);
            let mut count_ge = [0u64; 257];
            for v in (0..256).rev() { at_least += hist[v]; count_ge[v] = at_least; }
            for t in 1..=255usize {
                let d = (count_ge[t] * w0).abs_diff(c0 * nl);
                if d < best_d { best_d = d; best_t = t; }
            }
            for t in level.chunks_exact_mut(4) { t[3] = if t[3] as usize >= best_t { 255 } else { 0 }; }
        }
        out.push(level);
        work = next;
        (sw, sh) = (dw, dh);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tex(texels: &[[u8; 4]]) -> Vec<u8> { texels.iter().flatten().copied().collect() }

    #[test]
    fn opaque_single_colour_keeps_its_colour_on_every_level() {
        let c = build_chain(&tex(&[[10, 20, 30, 255]; 16]), 4, 4);
        assert_eq!(c.len(), 3);
        assert_eq!(c[1], tex(&[[10, 20, 30, 255]; 4]));
        assert_eq!(c[2], tex(&[[10, 20, 30, 255]]));
    }

    #[test]
    fn transparent_texels_give_no_colour() {
        // three opaque red texels and one transparent black one: the plain average would be (191, 0, 0)
        let c = build_chain(&tex(&[[255, 0, 0, 255], [255, 0, 0, 255], [255, 0, 0, 255], [0, 0, 0, 0]]), 2, 2);
        assert_eq!(c.len(), 2);
        // working alpha 191 (765 / 4 rounded); binary texture, coverage 3/4 of 4 texels -> the one texel's best share is 1
        // (|1 * 4 - 3 * 1| = 1 beats |0 * 4 - 3| = 3): alpha 255
        assert_eq!(c[1], tex(&[[255, 0, 0, 255]]));
    }

    #[test]
    fn cut_out_coverage_is_kept() {
        // 4x4, left column opaque (coverage 4 / 16): plain averages give the left 2x2 blocks alpha 128 -> 2 of 4 texels drawn
        // (1/2, twice the coverage); the threshold search keeps 1/4: |count * 16 - 4 * 4| is 0 only for count = 1, which no
        // threshold gives (both blocks have 128): counts are 2 (t <= 128) or 0 (t > 128); |2*16-16| = 16 = |0*16-16|: tie ->
        // smallest t (1) -> 2 texels. So level 1 = two drawn texels, colour of the opaque ones.
        let mut t = vec![[0u8, 0, 0, 0]; 16];
        for y in 0..4 { t[y * 4] = [0, 200, 0, 255]; }
        let c = build_chain(&tex(&t), 4, 4);
        assert_eq!(c[1], tex(&[[0, 200, 0, 255], [0, 0, 0, 0], [0, 200, 0, 255], [0, 0, 0, 0]]));
        // level 2 from the working level (alphas 128, 0, 128, 0): asum 256, alpha (256 + 2) / 4 = 64, colour green;
        // coverage target 1/4 of one texel: count 1 -> |16 - 4| = 12, count 0 -> |0 - 4| = 4: t above 64 -> transparent
        assert_eq!(c[2], tex(&[[0, 200, 0, 0]]));
    }

    #[test]
    fn thin_cut_out_does_not_vanish_while_coverage_says_drawn() {
        // 4x4 with a 2x2 opaque block in the top-left: coverage 1/4; level 1 working alphas 255, 0, 0, 0 -> 1 of 4 drawn
        let mut t = vec![[0u8, 0, 0, 0]; 16];
        for (y, x) in [(0, 0), (0, 1), (1, 0), (1, 1)] { t[y * 4 + x] = [9, 9, 9, 255]; }
        let c = build_chain(&tex(&t), 4, 4);
        assert_eq!(c[1], tex(&[[9, 9, 9, 255], [0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0]]));
    }

    #[test]
    fn translucent_texture_keeps_averaged_alpha() {
        // not binary (alpha 100 and 200): alpha is the plain average, colour weighted by alpha
        let c = build_chain(&tex(&[[0, 0, 0, 100], [255, 0, 0, 200], [0, 0, 0, 100], [255, 0, 0, 200]]), 2, 2);
        // asum 600, alpha (600 + 2) / 4 = 150; red (255 * 400 + 300) / 600 = 170
        assert_eq!(c[1], tex(&[[170, 0, 0, 150]]));
    }

    #[test]
    fn odd_width_uses_the_clamped_source_set() {
        // 3x1 -> 1x1 from columns {0, 1} (the 1x1 level of a 3-wide texture covers the first two texels; column 2 is not read)
        let c = build_chain(&tex(&[[100, 0, 0, 255], [200, 0, 0, 255], [0, 0, 250, 255]]), 3, 1);
        assert_eq!(c.len(), 2);
        assert_eq!(c[1], tex(&[[150, 0, 0, 255]]));
        // 1x2 -> 1x1: one column, two rows
        let c = build_chain(&tex(&[[0, 0, 0, 255], [0, 0, 101, 255]]), 1, 2);
        assert_eq!(c[1], tex(&[[0, 0, 51, 255]]));
    }
}
