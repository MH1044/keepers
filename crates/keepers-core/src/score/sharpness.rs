//! `sharpness@1` (Scope 2): the variance of the Laplacian (Pech-Pacheco et al., ICPR 2000),
//! globally and as the largest over an 8 × 8 tile grid, and Tenengrad (Krotkov, 1987). Luma is in
//! 0..1 and every kernel is applied at interior pixels only.

use serde::{Deserialize, Serialize};

use super::luma::{LumaF64, mean, sobel};

/// The tile grid is this many tiles across and down.
const TILES: usize = 8;

/// The value of `sharpness@1`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Sharpness {
    /// Population variance of the 3 × 3 Laplacian over interior pixels.
    pub lap_var: f64,
    /// The largest population variance of the Laplacian over the tiles of an 8 × 8 grid, so a
    /// sharp subject in a blurred surround still scores high.
    pub tile_max: f64,
    /// Mean of `Gx² + Gy²` with unnormalised 3 × 3 Sobel kernels.
    pub tenengrad: f64,
}

/// The Laplacian `L(x,y) = p(x−1,y) + p(x+1,y) + p(x,y−1) + p(x,y+1) − 4p(x,y)` at every interior
/// pixel, row-major: `(W−2)(H−2)` values, none for an image narrower or shorter than 3.
pub fn laplacian_interior(luma: &LumaF64) -> Vec<f64> {
    let mut out = Vec::with_capacity(luma.interior_count() as usize);
    luma.for_each_interior(|above, row, below, x| {
        out.push(row[x - 1] + row[x + 1] + above[x] + below[x] - 4.0 * row[x]);
    });
    out
}

/// Population variance (divide by n), two passes in the order given; 0 over no values.
fn population_variance<I: Iterator<Item = f64>>(values: impl Fn() -> I) -> f64 {
    let mut sum = 0.0;
    let mut count = 0u64;
    for v in values() {
        sum += v;
        count += 1;
    }
    if count == 0 {
        return 0.0;
    }
    let m = sum / count as f64;
    let mut squares = 0.0;
    for v in values() {
        let d = v - m;
        squares += d * d;
    }
    squares / count as f64
}

/// The largest Laplacian variance over the 8 × 8 grid of `floor(W/8)` × `floor(H/8)` tiles (the
/// remainder columns and rows belong to no tile). A tile's variance is over its pixels that are
/// interior to the image. With no tiles (`W` or `H` under 8) it is `lap_var`.
fn tile_max(luma: &LumaF64, lap: &[f64], lap_var: f64) -> f64 {
    let (w, h) = (luma.width() as usize, luma.height() as usize);
    let (tw, th) = (w / TILES, h / TILES);
    if tw == 0 || th == 0 {
        return lap_var;
    }
    // Here w and h are at least 8, so the interior is not empty; `L` at (x, y) is
    // `lap[(y − 1)(W − 2) + (x − 1)]`.
    let stride = w - 2;
    let mut best: f64 = 0.0;
    for j in 0..TILES {
        let rows = (j * th).max(1)..=((j + 1) * th - 1).min(h - 2);
        for i in 0..TILES {
            let cols = (i * tw).max(1)..=((i + 1) * tw - 1).min(w - 2);
            let variance = population_variance(|| {
                let cols = cols.clone();
                rows.clone()
                    .flat_map(move |y| cols.clone().map(move |x| lap[(y - 1) * stride + (x - 1)]))
            });
            best = best.max(variance);
        }
    }
    best
}

/// `lap_var` alone: the population variance of the Laplacian over interior pixels. Module 03
/// measures a face crop's sharpness with it.
pub fn lap_var(luma: &LumaF64) -> f64 {
    let lap = laplacian_interior(luma);
    population_variance(|| lap.iter().copied())
}

/// `sharpness@1` of a luma image (values `Y/255`).
pub fn sharpness(luma: &LumaF64) -> Sharpness {
    let lap = laplacian_interior(luma);
    let lap_var = population_variance(|| lap.iter().copied());
    let tile_max = tile_max(luma, &lap, lap_var);
    let mut sum = 0.0;
    luma.for_each_interior(|above, row, below, x| {
        let (gx, gy) = sobel(above, row, below, x);
        sum += gx * gx + gy * gy;
    });
    Sharpness {
        lap_var,
        tile_max,
        tenengrad: mean(sum, luma.interior_count()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(w: u32, h: u32, f: impl Fn(u32, u32) -> f64) -> LumaF64 {
        let data = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| f(x, y));
        LumaF64::new(w, h, data.collect())
    }

    #[test]
    fn single_bright_pixel_gives_the_textbook_laplacian() {
        let luma = image(5, 5, |x, y| if (x, y) == (2, 2) { 1.0 } else { 0.0 });
        let lap = laplacian_interior(&luma);
        assert_eq!(lap, [0.0, 1.0, 0.0, 1.0, -4.0, 1.0, 0.0, 1.0, 0.0]);
        let s = sharpness(&luma);
        assert!((s.lap_var - 20.0 / 9.0).abs() < 1e-12, "{}", s.lap_var);
        // Under 8 pixels across, there are no tiles.
        assert_eq!(s.tile_max, s.lap_var);
    }

    #[test]
    fn flat_and_tiny_images_score_zero() {
        for (w, h) in [(0, 0), (1, 1), (2, 9), (9, 2), (16, 16)] {
            let s = sharpness(&image(w, h, |_, _| 0.5));
            assert_eq!(
                s,
                Sharpness {
                    lap_var: 0.0,
                    tile_max: 0.0,
                    tenengrad: 0.0
                },
                "{w} x {h}"
            );
        }
    }

    #[test]
    fn tenengrad_of_a_ramp_is_the_squared_sobel_gain() {
        // p = x/10: Gx = 4 × (p(x+1) − p(x−1)) = 0.8 everywhere inside, Gy = 0.
        let s = sharpness(&image(10, 6, |x, _| f64::from(x) / 10.0));
        assert!((s.tenengrad - 0.64).abs() < 1e-12, "{}", s.tenengrad);
        assert!(s.lap_var.abs() < 1e-24);
    }

    #[test]
    fn a_sharp_tile_outscores_the_whole_frame() {
        // Detail only inside tile (3, 3) of a 64 x 64 image (tiles of 8 x 8).
        let luma = image(64, 64, |x, y| {
            let inside = (24..32).contains(&x) && (24..32).contains(&y);
            if inside && (x + y).is_multiple_of(2) {
                1.0
            } else {
                0.0
            }
        });
        let s = sharpness(&luma);
        assert!(s.lap_var > 0.0);
        assert!(s.tile_max > 10.0 * s.lap_var, "{s:?}");
    }

    #[test]
    fn tiles_drop_the_remainder_and_the_border() {
        // 17 x 17: tiles of 2 x 2, column and row 16 belong to no tile. Detail only there gives
        // every tile a variance of 0 except where the Laplacian reaches into column or row 15.
        let luma = image(17, 17, |x, y| if x == 16 && y == 8 { 1.0 } else { 0.0 });
        let lap = laplacian_interior(&luma);
        assert_eq!(lap.len(), 15 * 15);
        let s = sharpness(&luma);
        // Only L(15, 8) = 1 is non-zero; it lies in tile (7, 4), whose interior pixels are
        // (14..=15) x (8..=9): values 0, 1, 0, 0, variance 3/16.
        assert!((s.tile_max - 3.0 / 16.0).abs() < 1e-12, "{s:?}");
    }
}
