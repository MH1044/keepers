//! Luma of the working image (Scope 1): `Y = (54R + 183G + 19B + 128) >> 8` on 8-bit sRGB, then
//! `Y/255` as f64. The weights are BT.709's in 8-bit fixed point and sum to 256, so a grey pixel's
//! luma equals its channel value exactly.

use image::RgbImage;

/// The integer luma of one 8-bit sRGB pixel.
pub fn luma_u8(r: u8, g: u8, b: u8) -> u8 {
    let y = (54 * u32::from(r) + 183 * u32::from(g) + 19 * u32::from(b) + 128) >> 8;
    // At most (256 × 255 + 128) >> 8 = 255.
    y as u8
}

/// A luma image: row-major values `Y/255` in 0..=1.
#[derive(Clone, Debug, PartialEq)]
pub struct LumaF64 {
    width: u32,
    height: u32,
    data: Vec<f64>,
}

impl LumaF64 {
    /// A luma image from row-major values.
    ///
    /// # Panics
    ///
    /// When `data.len()` is not `width × height`.
    pub fn new(width: u32, height: u32, data: Vec<f64>) -> LumaF64 {
        assert_eq!(
            data.len() as u64,
            u64::from(width) * u64::from(height),
            "a {width} x {height} luma image needs {} values",
            u64::from(width) * u64::from(height)
        );
        LumaF64 {
            width,
            height,
            data,
        }
    }

    /// The luma of an sRGB image: [`luma_u8`] per pixel, then divided by 255.
    pub fn from_rgb(rgb: &RgbImage) -> LumaF64 {
        let data = rgb
            .pixels()
            .map(|p| f64::from(luma_u8(p[0], p[1], p[2])) / 255.0)
            .collect();
        LumaF64::new(rgb.width(), rgb.height(), data)
    }

    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The value at column `x`, row `y` (0, 0 is the top left).
    ///
    /// # Panics
    ///
    /// When `(x, y)` is outside the image.
    pub fn get(&self, x: u32, y: u32) -> f64 {
        assert!(
            x < self.width && y < self.height,
            "({x}, {y}) is outside a {} x {} image",
            self.width,
            self.height
        );
        self.data[y as usize * self.width as usize + x as usize]
    }

    /// All values, row-major.
    pub fn data(&self) -> &[f64] {
        &self.data
    }

    /// Calls `f(above, row, below, x)` for every interior pixel (`1 ≤ x ≤ W−2`, `1 ≤ y ≤ H−2`) in
    /// row-major order, where `row` is the pixel's row and `x` indexes all three. An image narrower
    /// or shorter than 3 pixels has no interior pixel, so `f` is never called.
    pub(crate) fn for_each_interior(&self, mut f: impl FnMut(&[f64], &[f64], &[f64], usize)) {
        let (w, h) = (self.width as usize, self.height as usize);
        if w < 3 || h < 3 {
            return;
        }
        for y in 1..h - 1 {
            let above = &self.data[(y - 1) * w..y * w];
            let row = &self.data[y * w..(y + 1) * w];
            let below = &self.data[(y + 1) * w..(y + 2) * w];
            for x in 1..w - 1 {
                f(above, row, below, x);
            }
        }
    }

    /// The number of interior pixels, `(W−2)(H−2)`, or 0 for an image narrower or shorter than 3.
    pub(crate) fn interior_count(&self) -> u64 {
        if self.width < 3 || self.height < 3 {
            0
        } else {
            u64::from(self.width - 2) * u64::from(self.height - 2)
        }
    }
}

/// The unnormalised 3 × 3 Sobel responses at column `x` of `row`, with `Gy` pointing up (the
/// row above minus the row below).
pub(crate) fn sobel(above: &[f64], row: &[f64], below: &[f64], x: usize) -> (f64, f64) {
    let gx = (above[x + 1] + 2.0 * row[x + 1] + below[x + 1])
        - (above[x - 1] + 2.0 * row[x - 1] + below[x - 1]);
    let gy = (above[x - 1] + 2.0 * above[x] + above[x + 1])
        - (below[x - 1] + 2.0 * below[x] + below[x + 1]);
    (gx, gy)
}

/// The population mean of values given in order; 0 when there are none.
pub(crate) fn mean(sum: f64, count: u64) -> f64 {
    if count == 0 { 0.0 } else { sum / count as f64 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn luma_weights_follow_scope_one() {
        assert_eq!(luma_u8(255, 255, 255), 255);
        assert_eq!(luma_u8(0, 0, 0), 0);
        assert_eq!(luma_u8(255, 0, 0), 54);
        assert_eq!(luma_u8(0, 255, 0), 182);
        assert_eq!(luma_u8(0, 0, 255), 19);
        for c in 0..=255u8 {
            assert_eq!(luma_u8(c, c, c), c, "grey {c}");
        }
    }

    #[test]
    fn luma_image_is_row_major_over_255() {
        let mut rgb = RgbImage::new(3, 2);
        rgb.put_pixel(2, 0, Rgb([255, 255, 255]));
        rgb.put_pixel(0, 1, Rgb([51, 51, 51]));
        let luma = LumaF64::from_rgb(&rgb);
        assert_eq!((luma.width(), luma.height()), (3, 2));
        assert_eq!(luma.data().len(), 6);
        assert_eq!(luma.get(2, 0), 1.0);
        assert_eq!(luma.data()[2], 1.0);
        assert_eq!(luma.get(0, 1), 51.0 / 255.0);
        assert_eq!(luma.data()[3], 51.0 / 255.0);
        assert_eq!(luma.get(1, 1), 0.0);
    }

    #[test]
    #[should_panic(expected = "needs 6 values")]
    fn new_refuses_the_wrong_length() {
        let _ = LumaF64::new(3, 2, vec![0.0; 5]);
    }

    #[test]
    #[should_panic(expected = "outside")]
    fn get_refuses_a_column_past_the_edge() {
        let luma = LumaF64::new(3, 2, vec![0.0; 6]);
        let _ = luma.get(3, 0);
    }

    #[test]
    fn interior_visits_row_major_and_skips_small_images() {
        let luma = LumaF64::new(4, 3, (0..12).map(f64::from).collect());
        let mut seen = Vec::new();
        luma.for_each_interior(|_, row, _, x| seen.push(row[x]));
        assert_eq!(seen, [5.0, 6.0]);
        assert_eq!(luma.interior_count(), 2);
        let thin = LumaF64::new(2, 5, vec![1.0; 10]);
        let mut calls = 0;
        thin.for_each_interior(|_, _, _, _| calls += 1);
        assert_eq!(calls, 0);
        assert_eq!(thin.interior_count(), 0);
        assert_eq!(mean(3.0, 0), 0.0);
    }

    #[test]
    fn sobel_points_right_and_up() {
        // Brighter to the right: Gx > 0. Brighter at the top: Gy > 0.
        let right = [0.0, 0.0, 1.0];
        let (gx, gy) = sobel(&right, &right, &right, 1);
        assert_eq!((gx, gy), (4.0, 0.0));
        let (gx, gy) = sobel(&[1.0; 3], &[0.0; 3], &[0.0; 3], 1);
        assert_eq!((gx, gy), (0.0, 4.0));
    }
}
