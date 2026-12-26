//! Edge bleed at upload: fully transparent texels next to drawn ones get the drawn texels' colour (alpha unchanged), so
//! bilinear filtering at a cut-out's edge (drawn where filtered alpha > 0, GL_GREATER 0) blends towards the texture's own colour
//! instead of the black or white the transparent texels carry. Neighbour
//! colours are read from the output, so each ring grows from the previous one.

pub fn bleed_edges(rgba: &[u8], w: u32, h: u32, passes: u32) -> Vec<u8> {
    assert_eq!(rgba.len(), (w * h * 4) as usize);
    if w == 0 || h == 0 || passes == 0 {
        return rgba.to_vec();
    }

    let mut known = vec![false; (w * h) as usize];
    let mut out = rgba.to_vec();

    for i in 0..(w * h) {
        known[i as usize] = rgba[i as usize * 4 + 3] > 0;
    }

    for _ in 0..passes {
        let mut new_known = vec![false; (w * h) as usize];
        let mut changed = false;

        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) as usize;
                if known[i] {
                    continue;
                }

                let mut sum_r = 0u32;
                let mut sum_g = 0u32;
                let mut sum_b = 0u32;
                let mut count = 0u32;

                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = x as i32 + dx;
                        let ny = y as i32 + dy;
                        if nx >= 0 && nx < w as i32 && ny >= 0 && ny < h as i32 {
                            let ni = (ny as u32 * w + nx as u32) as usize;
                            if known[ni] {
                                sum_r += out[ni * 4 + 0] as u32;   // known texels' colours are final
                                sum_g += out[ni * 4 + 1] as u32;   // known texels' colours are final
                                sum_b += out[ni * 4 + 2] as u32;   // known texels' colours are final
                                count += 1;
                            }
                        }
                    }
                }

                if count > 0 {
                    let r = (sum_r + count / 2) / count;
                    let g = (sum_g + count / 2) / count;
                    let b = (sum_b + count / 2) / count;
                    out[i * 4 + 0] = r as u8;
                    out[i * 4 + 1] = g as u8;
                    out[i * 4 + 2] = b as u8;
                    new_known[i] = true;
                    changed = true;
                }
            }
        }

        if !changed {
            break;
        }

        for i in 0..(w * h) {
            if new_known[i as usize] {
                known[i as usize] = true;
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bleed_edges_3x1() {
        // [opaque red, transparent black, opaque blue] with passes 1
        // Expected result: [red, red, blue]
        let input = vec![255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 255, 255];
        let result = bleed_edges(&input, 3, 1, 1);
        // the middle texel takes the mean of red and blue: ((255 + 0 + 1) / 2, 0, (0 + 255 + 1) / 2); alpha stays 0
        assert_eq!(result, vec![255, 0, 0, 255, 128, 0, 128, 0, 0, 0, 255, 255]);
    }

    #[test]
    fn test_bleed_edges_two_rings() {
        // 5x1 [red, 4 x transparent black], 2 passes: texels 1 and 2 turn red (texel 2 from texel 1's NEW colour), 3 and 4 keep black
        let mut input = vec![0u8; 20]; input[0] = 255; input[3] = 255;
        let r = bleed_edges(&input, 5, 1, 2);
        assert_eq!(r, vec![255, 0, 0, 255, 255, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn test_bleed_edges_3x3_center() {
        // 3x3 with only the centre opaque with passes 1
        // Expected result: centre stays opaque, others get bleeded
        let input = vec![
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
        ];
        let result = bleed_edges(&input, 3, 3, 1);
        // every neighbour of the white centre turns white, alpha 0; the centre is unchanged
        let mut want = vec![255u8; 36];
        for i in 0..9 { if i != 4 { want[i * 4 + 3] = 0; } }
        assert_eq!(result, want);
    }

    #[test]
    fn test_bleed_edges_passes_0() {
        // passes = 0 returns the input
        let input = vec![255u8, 0, 0, 255, 0, 0, 0, 0];
        let result = bleed_edges(&input, 2, 1, 0);
        assert_eq!(result, input);
    }

    #[test]
    fn test_bleed_edges_alpha_unchanged() {
        // alpha unchanged everywhere
        let input = vec![255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 255, 255];
        let result = bleed_edges(&input, 3, 1, 1);
        assert_eq!(result[3], 255); // red alpha
        assert_eq!(result[7], 0);   // black alpha
        assert_eq!(result[11], 255); // blue alpha
    }
}
