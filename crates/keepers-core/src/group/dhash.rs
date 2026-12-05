//! The difference hash `dhash@1` (Krawetz, "Kind of Like That", 2013) of a frame's working image
//! (Scope 1): its luma reduced to 9 × 8 pixels, one bit per horizontal neighbour pair saying
//! whether the left pixel is brighter. Two copies of a scene shifted by a few pixels differ in a
//! handful of bits; two different scenes differ in about half of them.

use image::imageops::{self, FilterType};
use image::{GrayImage, Luma, RgbImage};

use crate::score::luma_u8;

/// The version stored in `hashes.version`; a row of another version is computed again.
pub const DHASH_VERSION: u32 = 1;
/// The reduced image is this wide: one more column than bits per row.
const HASH_W: u32 = 9;
/// The reduced image is this tall: one row per byte of the hash.
const HASH_H: u32 = 8;

/// The luma of an sRGB image, [`luma_u8`] per pixel (`docs/ARCHITECTURE.md` §6).
pub fn luma_image(rgb: &RgbImage) -> GrayImage {
    GrayImage::from_fn(rgb.width(), rgb.height(), |x, y| {
        let p = rgb.get_pixel(x, y).0;
        Luma([luma_u8(p[0], p[1], p[2])])
    })
}

/// The 64-bit difference hash of a luma image: resized to 9 × 8 with `Triangle` (an image already
/// 9 × 8 is used as it is), then bit `i = 8y + x` (x, y in 0..8), counted from the most significant
/// bit, is 1 when `p(x, y) > p(x + 1, y)`.
pub fn dhash(luma_working: &GrayImage) -> u64 {
    let small;
    let img = if luma_working.dimensions() == (HASH_W, HASH_H) {
        luma_working
    } else {
        small = imageops::resize(luma_working, HASH_W, HASH_H, FilterType::Triangle);
        &small
    };
    let mut hash = 0u64;
    for y in 0..HASH_H {
        for x in 0..HASH_W - 1 {
            let i = 8 * y + x;
            if img.get_pixel(x, y).0[0] > img.get_pixel(x + 1, y).0[0] {
                hash |= 1u64 << (63 - i);
            }
        }
    }
    hash
}

/// The number of bits in which two hashes differ.
pub fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn rows(f: impl Fn(u32, u32) -> u8) -> GrayImage {
        GrayImage::from_fn(HASH_W, HASH_H, |x, y| Luma([f(x, y)]))
    }

    #[test]
    fn rows_falling_to_the_right_set_every_bit() {
        assert_eq!(dhash(&rows(|x, _| 200 - 10 * x as u8)), u64::MAX);
        assert_eq!(dhash(&rows(|x, y| 100 + 10 * x as u8 + y as u8)), 0);
        // Equal neighbours are not brighter.
        assert_eq!(dhash(&rows(|_, _| 128)), 0);
    }

    #[test]
    fn bits_are_numbered_from_the_top_left_most_significant_first() {
        // Row 0: only p(0,0) > p(1,0): bit 0, the MSB. Row 7: only p(7,7) > p(8,7): bit 63, the LSB.
        // Row 2: p(3,2) > p(4,2): bit 19.
        let img = rows(|x, y| match (x, y) {
            (0, 0) | (7, 7) | (3, 2) => 255,
            _ => 0,
        });
        // The dark pixel left of each bright one is not brighter than it, so it sets nothing.
        let want = (1u64 << 63) | 1 | (1u64 << (63 - 19));
        assert_eq!(dhash(&img), want);
    }

    #[test]
    fn a_larger_image_is_reduced_first() {
        // A horizontal ramp falling to the right stays falling after the reduction.
        let ramp = GrayImage::from_fn(90, 40, |x, _| Luma([250 - (x as u8) * 2]));
        assert_eq!(dhash(&ramp), u64::MAX);
        let flat = GrayImage::from_pixel(64, 64, Luma([77]));
        assert_eq!(dhash(&flat), 0);
    }

    #[test]
    fn luma_uses_the_integer_formula() {
        let rgb = RgbImage::from_fn(2, 1, |x, _| {
            if x == 0 {
                Rgb([255, 0, 0])
            } else {
                Rgb([10, 20, 30])
            }
        });
        let luma = luma_image(&rgb);
        assert_eq!(luma.get_pixel(0, 0).0[0], luma_u8(255, 0, 0));
        assert_eq!(luma.get_pixel(1, 0).0[0], luma_u8(10, 20, 30));
        assert_eq!(luma.dimensions(), (2, 1));
    }

    #[test]
    fn hamming_counts_differing_bits() {
        assert_eq!(hamming(0b1011, 0b0001), 2);
        assert_eq!(hamming(u64::MAX, 0), 64);
        assert_eq!(hamming(42, 42), 0);
    }
}
