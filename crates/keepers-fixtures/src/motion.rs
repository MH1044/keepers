//! The `motion/` set (module 02): the base scene, 1536 × 1024, and three copies with a linear
//! motion blur of 15 samples at 0°, 45° and 90°.
//!
//! Each channel of a blurred pixel is the integer mean `(sum + 7) / 15` of the 15 pixels at
//! `(x + t·dx, y + t·dy)`, `t = −7…7`, each coordinate clamped to the image, with `(dx, dy)` =
//! `(1, 0)` for 0°, `(1, −1)` for 45° and `(0, 1)` for 90°. Rows grow downwards, so `(1, −1)`
//! runs from bottom-left to top-right: 45° counter-clockwise from +x with y pointing up.

use std::fs;
use std::io;
use std::path::Path;

use image::RgbImage;

use crate::scene::{self, Rng};
use crate::truth::Toml;
use crate::{JPEG_QUALITY, SCENE_HEIGHT, SCENE_WIDTH, encode_jpeg};

/// The set's folder name and the name its random stream is derived from.
pub const SET: &str = "motion";

/// Samples along the blur path (an odd number, centred on the pixel).
pub const LENGTH: i32 = 15;

/// The unblurred file.
pub const BASE_FILE: &str = "motion_base.jpg";

/// The blurred files: name, blur angle in degrees (counter-clockwise from +x, y up), and the
/// step `(dx, dy)` in image coordinates (rows grow downwards).
pub const DIRECTIONS: [(&str, u32, i32, i32); 3] = [
    ("motion_000.jpg", 0, 1, 0),
    ("motion_045.jpg", 45, 1, -1),
    ("motion_090.jpg", 90, 0, 1),
];

/// Linear motion blur of [`LENGTH`] samples along `(dx, dy)`, coordinates clamped.
pub fn linear_blur(img: &RgbImage, dx: i32, dy: i32) -> RgbImage {
    let (width, height) = img.dimensions();
    let (w, h) = (i64::from(width), i64::from(height));
    let src = img.as_raw();
    let half = i64::from(LENGTH / 2);
    let mut out = vec![0u8; src.len()];
    for y in 0..h {
        for x in 0..w {
            let mut sums = [0u32; 3];
            for t in -half..=half {
                let sx = (x + t * i64::from(dx)).clamp(0, w - 1);
                let sy = (y + t * i64::from(dy)).clamp(0, h - 1);
                let at = ((sy * w + sx) * 3) as usize;
                for (c, sum) in sums.iter_mut().enumerate() {
                    *sum += u32::from(src[at + c]);
                }
            }
            let at = ((y * w + x) * 3) as usize;
            for (c, sum) in sums.iter().enumerate() {
                out[at + c] = ((sum + (LENGTH as u32 / 2)) / LENGTH as u32) as u8;
            }
        }
    }
    RgbImage::from_raw(width, height, out).expect("buffer size matches")
}

/// The base scene from the set's own stream.
pub fn base(width: u32, height: u32, seed: u64) -> RgbImage {
    let mut rng = Rng::new(scene::set_seed(seed, SET));
    scene::base_scene(width, height, &mut rng)
}

/// Writes the base, the three blurred files and `truth.toml`; returns the number of files.
pub fn write(dir: &Path, seed: u64) -> io::Result<usize> {
    fs::create_dir_all(dir)?;
    let base = base(SCENE_WIDTH, SCENE_HEIGHT, seed);
    fs::write(dir.join(BASE_FILE), encode_jpeg(&base)?)?;
    let mut t = Toml::new(
        "Facts the motion set was built from. Expected results come from these, never from\n\
         running Keepers. The base scene is drawn from the stream set_seed(seed, \"motion\").\n\
         Each blurred channel is (sum + 7) / 15 over the 15 pixels (x + t dx, y + t dy),\n\
         t = -7..7, coordinates clamped; rows grow downwards. Angles are counter-clockwise from\n\
         +x with y pointing up, so the blur direction is the angle mod 180.",
    );
    t.int("schema", 1);
    t.str("set", SET);
    t.int("seed", seed as i64);
    t.int("width", i64::from(SCENE_WIDTH));
    t.int("height", i64::from(SCENE_HEIGHT));
    t.int("jpeg_quality", i64::from(JPEG_QUALITY));
    t.int("length", i64::from(LENGTH));
    t.str("base_file", BASE_FILE);
    for (file, angle, dx, dy) in DIRECTIONS {
        fs::write(dir.join(file), encode_jpeg(&linear_blur(&base, dx, dy))?)?;
        t.table("[[blur]]");
        t.str("file", file);
        t.int("angle_deg", i64::from(angle));
        t.int("dx", i64::from(dx));
        t.int("dy", i64::from(dy));
    }
    fs::write(dir.join("truth.toml"), t.finish())?;
    Ok(DIRECTIONS.len() + 2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn a_flat_image_stays_flat() {
        let flat = RgbImage::from_pixel(40, 30, Rgb([12, 140, 250]));
        for (_, _, dx, dy) in DIRECTIONS {
            assert_eq!(linear_blur(&flat, dx, dy).as_raw(), flat.as_raw());
        }
    }

    /// A blur along a direction in which the image does not change leaves it unchanged.
    #[test]
    fn blur_along_an_invariant_direction_is_the_identity() {
        let columns = RgbImage::from_fn(40, 30, |x, _| Rgb([(x * 6) as u8, 0, 255 - x as u8]));
        assert_eq!(linear_blur(&columns, 0, 1).as_raw(), columns.as_raw());
        let rows = RgbImage::from_fn(40, 30, |_, y| Rgb([(y * 8) as u8, 9, 0]));
        assert_eq!(linear_blur(&rows, 1, 0).as_raw(), rows.as_raw());
    }

    /// One bright pixel at 45° spreads over the 15 pixels of its anti-diagonal in row
    /// coordinates, (x + t, y − t), each `(255 + 7) / 15 = 17`; nothing else lights up.
    #[test]
    fn one_pixel_spreads_along_the_path() {
        let mut dot = RgbImage::from_pixel(41, 41, Rgb([0, 0, 0]));
        dot.put_pixel(20, 20, Rgb([255, 255, 255]));
        let out = linear_blur(&dot, 1, -1);
        for y in 0..41i32 {
            for x in 0..41i32 {
                let on_path = x + y == 40 && (x - 20).abs() <= 7;
                let want = if on_path { 17 } else { 0 };
                assert_eq!(out.get_pixel(x as u32, y as u32).0, [want; 3], "({x}, {y})");
            }
        }
    }

    #[test]
    fn coordinates_clamp_at_the_border() {
        // A ramp along x blurred along x: column 0 sums 8 copies of column 0 and columns 1 to
        // 7, 0 + 28 = 28, so it is (28 + 7) / 15 = 2; column 16 sums 9 to 23, (240 + 7) / 15 = 16.
        let ramp = RgbImage::from_fn(32, 4, |x, _| Rgb([x as u8, x as u8, x as u8]));
        let out = linear_blur(&ramp, 1, 0);
        assert_eq!(out.get_pixel(0, 0).0, [2, 2, 2]);
        assert_eq!(out.get_pixel(16, 0).0, [16, 16, 16]);
    }
}
