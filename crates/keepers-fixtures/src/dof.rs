//! The `dof/` set (module 02): a shallow depth of field stand-in.
//!
//! - `dof_sharp.jpg`: a checkerboard of 8 × 8-pixel squares in greys 64 and 192 at 1536 × 1024;
//!   the texture is uniform, so every tile of the 8 × 8 grid is alike.
//! - `dof_centre.jpg`: the same board blurred with Gaussian σ 4 (the generator's
//!   `gaussian_blur`) except the rectangle `568 ≤ x < 968`, `376 ≤ y < 644`, which keeps the
//!   sharp board. In the 1024 × 683 working image (scale 2/3) that rectangle spans columns
//!   378.7 to 645.3 and rows 250.8 to 429.5, so it covers tiles 3 and 4 in both directions
//!   (columns 384–639, rows 255–424, tiles of 128 × 85) with a margin of at least 4 pixels.
//!
//! Nothing here is random: the set draws no number from its stream.

use std::fs;
use std::io;
use std::path::Path;

use image::{Rgb, RgbImage};

use crate::blur;
use crate::truth::{self, Toml};
use crate::{JPEG_QUALITY, SCENE_HEIGHT, SCENE_WIDTH, encode_jpeg};

/// The set's folder name.
pub const SET: &str = "dof";

/// Side of one checkerboard square, in pixels.
pub const SQUARE: u32 = 8;
/// The grey of the square at the top-left corner, and of every square of the same parity.
pub const DARK: u8 = 64;
/// The grey of the other squares.
pub const LIGHT: u8 = 192;
/// The blur of the surround, in thousandths of a pixel.
pub const SIGMA_MILLI: u32 = 4_000;
/// The sharp rectangle of `dof_centre.jpg`: `x0 ≤ x < x1`, `y0 ≤ y < y1`, in full-size pixels.
pub const SHARP: (u32, u32, u32, u32) = (568, 376, 968, 644);

pub const SHARP_FILE: &str = "dof_sharp.jpg";
pub const CENTRE_FILE: &str = "dof_centre.jpg";

/// The checkerboard at `width` × `height`.
pub fn board(width: u32, height: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, y| {
        let v = if (x / SQUARE + y / SQUARE).is_multiple_of(2) {
            DARK
        } else {
            LIGHT
        };
        Rgb([v, v, v])
    })
}

/// `sharp` blurred with σ [`SIGMA_MILLI`] outside the rectangle [`SHARP`], unchanged inside.
pub fn centre_sharp(sharp: &RgbImage) -> RgbImage {
    let mut out = blur::gaussian_blur(sharp, SIGMA_MILLI);
    let (x0, y0, x1, y1) = SHARP;
    for y in y0..y1.min(sharp.height()) {
        for x in x0..x1.min(sharp.width()) {
            out.put_pixel(x, y, *sharp.get_pixel(x, y));
        }
    }
    out
}

/// Writes the two JPEGs and `truth.toml`; returns the number of files.
pub fn write(dir: &Path, seed: u64) -> io::Result<usize> {
    fs::create_dir_all(dir)?;
    let sharp = board(SCENE_WIDTH, SCENE_HEIGHT);
    fs::write(dir.join(SHARP_FILE), encode_jpeg(&sharp)?)?;
    fs::write(dir.join(CENTRE_FILE), encode_jpeg(&centre_sharp(&sharp))?)?;

    let (ww, wh) = truth::scaled(SCENE_WIDTH, SCENE_HEIGHT, 1024);
    let (tw, th) = (ww / 8, wh / 8);
    let (x0, y0, x1, y1) = SHARP;
    let sx = f64::from(ww) / f64::from(SCENE_WIDTH);
    let sy = f64::from(wh) / f64::from(SCENE_HEIGHT);
    let mut t = Toml::new(
        "Facts the dof set was built from. Expected results come from these, never from running\n\
         Keepers. Nothing in this set is random. The sharp rectangle is x0 <= x < x1,\n\
         y0 <= y < y1 in full-size pixels; the working image is the full size scaled to a\n\
         1024-pixel long edge, and the tiles are those of the 8 x 8 grid (floor(W/8) x floor(H/8)).",
    );
    t.int("schema", 1);
    t.str("set", SET);
    t.int("seed", seed as i64);
    t.int("width", i64::from(SCENE_WIDTH));
    t.int("height", i64::from(SCENE_HEIGHT));
    t.int("jpeg_quality", i64::from(JPEG_QUALITY));
    t.int("square", i64::from(SQUARE));
    t.ints("greys", &[i64::from(DARK), i64::from(LIGHT)]);
    t.str("sharp_file", SHARP_FILE);
    t.str("centre_file", CENTRE_FILE);
    t.int("blur_sigma_milli", i64::from(SIGMA_MILLI));
    t.ints(
        "sharp_rect",
        &[i64::from(x0), i64::from(y0), i64::from(x1), i64::from(y1)],
    );
    t.int("working_width", i64::from(ww));
    t.int("working_height", i64::from(wh));
    t.opt_float("working_sharp_x0", Some(f64::from(x0) * sx));
    t.opt_float("working_sharp_y0", Some(f64::from(y0) * sy));
    t.opt_float("working_sharp_x1", Some(f64::from(x1) * sx));
    t.opt_float("working_sharp_y1", Some(f64::from(y1) * sy));
    t.int("tile_width", i64::from(tw));
    t.int("tile_height", i64::from(th));
    t.ints("sharp_tile_columns", &[3, 4]);
    t.ints("sharp_tile_rows", &[3, 4]);
    t.ints(
        "sharp_tiles_cover",
        &[
            i64::from(3 * tw),
            i64::from(3 * th),
            i64::from(5 * tw - 1),
            i64::from(5 * th - 1),
        ],
    );
    fs::write(dir.join("truth.toml"), t.finish())?;
    Ok(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_board_alternates_every_eight_pixels() {
        let b = board(64, 32);
        assert_eq!(b.get_pixel(0, 0).0, [DARK; 3]);
        assert_eq!(b.get_pixel(7, 7).0, [DARK; 3]);
        assert_eq!(b.get_pixel(8, 0).0, [LIGHT; 3]);
        assert_eq!(b.get_pixel(0, 8).0, [LIGHT; 3]);
        assert_eq!(b.get_pixel(8, 8).0, [DARK; 3]);
        let dark = b.pixels().filter(|p| p.0 == [DARK; 3]).count();
        assert_eq!(dark, 64 * 32 / 2);
    }

    #[test]
    fn only_the_rectangle_stays_sharp() {
        let sharp = board(SCENE_WIDTH, SCENE_HEIGHT);
        let centre = centre_sharp(&sharp);
        let (x0, y0, x1, y1) = SHARP;
        for (x, y) in [(x0, y0), (x1 - 1, y1 - 1), ((x0 + x1) / 2, (y0 + y1) / 2)] {
            assert_eq!(centre.get_pixel(x, y), sharp.get_pixel(x, y), "({x}, {y})");
        }
        // Outside, σ 4 over 8-pixel squares pulls every pixel towards the mean grey 128.
        for (x, y) in [(100, 100), (x0 - 20, y0), (x1 + 20, y1), (1400, 900)] {
            let v = centre.get_pixel(x, y).0[0];
            assert!((96..=160).contains(&v), "({x}, {y}): {v}");
        }
    }

    /// The working-image numbers in the module description: the rectangle covers tiles 3 and 4
    /// in both directions with a margin.
    #[test]
    fn the_rectangle_covers_two_by_two_tiles_of_the_working_image() {
        let (ww, wh) = truth::scaled(SCENE_WIDTH, SCENE_HEIGHT, 1024);
        assert_eq!((ww, wh), (1024, 683));
        let (tw, th) = (ww / 8, wh / 8);
        assert_eq!((tw, th), (128, 85));
        let (x0, y0, x1, y1) = SHARP;
        let sx = f64::from(ww) / f64::from(SCENE_WIDTH);
        let sy = f64::from(wh) / f64::from(SCENE_HEIGHT);
        assert!(f64::from(x0) * sx + 4.0 <= f64::from(3 * tw));
        assert!(f64::from(x1) * sx - 4.0 >= f64::from(5 * tw));
        assert!(f64::from(y0) * sy + 4.0 <= f64::from(3 * th));
        assert!(f64::from(y1) * sy - 4.0 >= f64::from(5 * th));
    }
}
