//! `motion@1` (Scope 3): the structure tensor of the Sobel gradients (Bigün and Granlund, 1987).
//! Motion blur smooths the image along its direction, so the gradients that survive point across
//! it: the blur runs at the dominant gradient angle plus 90°, and a strongly one-sided tensor
//! (high anisotropy) means a directional blur.

use std::f64::consts::PI;

use serde::{Deserialize, Serialize};

use super::luma::{LumaF64, sobel};

/// The floor under the smaller eigenvalue, so a tensor with one zero eigenvalue stays finite.
const MIN_EIGENVALUE: f64 = 1e-12;

/// The value of `motion@1`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Motion {
    /// `λ1 / max(λ2, 1e-12)` of the structure tensor; 0 for a flat image.
    pub anisotropy: f64,
    /// The blur direction in degrees, `0 ≤ angle_deg < 180`, counter-clockwise from the +x axis
    /// with y pointing up (45 runs from bottom left to top right); 90 for a flat image.
    pub angle_deg: f64,
}

/// `motion@1` of a luma image (values `Y/255`).
pub fn motion(luma: &LumaF64) -> Motion {
    let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
    luma.for_each_interior(|above, row, below, x| {
        let (gx, gy) = sobel(above, row, below, x);
        sxx += gx * gx;
        syy += gy * gy;
        sxy += gx * gy;
    });
    let half_trace = (sxx + syy) / 2.0;
    let half_diff = (sxx - syy) / 2.0;
    let root = (half_diff * half_diff + sxy * sxy).sqrt();
    let lambda1 = half_trace + root;
    let lambda2 = half_trace - root;
    let theta = 0.5 * libm::atan2(2.0 * sxy, sxx - syy);
    let mut angle_deg = (theta * 180.0 / PI + 90.0).rem_euclid(180.0);
    // rem_euclid can round up to the modulus itself for a tiny negative input.
    if angle_deg >= 180.0 {
        angle_deg = 0.0;
    }
    Motion {
        anisotropy: lambda1 / lambda2.max(MIN_EIGENVALUE),
        angle_deg,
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

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn a_flat_image_has_no_direction() {
        for (w, h) in [(0, 0), (2, 2), (20, 10)] {
            let m = motion(&image(w, h, |_, _| 0.3));
            assert_eq!(
                m,
                Motion {
                    anisotropy: 0.0,
                    angle_deg: 90.0
                }
            );
        }
    }

    #[test]
    fn stripes_give_the_blur_direction_along_them() {
        // Horizontal stripes look like a horizontal blur: angle 0.
        let rows = motion(&image(20, 20, |_, y| f64::from(y % 3) / 2.0));
        assert!(close(rows.angle_deg, 0.0), "{rows:?}");
        // Vertical stripes: angle 90.
        let cols = motion(&image(20, 20, |x, _| f64::from(x % 3) / 2.0));
        assert!(close(cols.angle_deg, 90.0), "{cols:?}");
        // Constant along x + y (rows grow downwards): lines from bottom left to top right, 45.
        let diag = motion(&image(20, 20, |x, y| f64::from((x + y) % 4) / 3.0));
        assert!(close(diag.angle_deg, 45.0), "{diag:?}");
        // Constant along x − y: lines from top left to bottom right, 135.
        let anti = motion(&image(20, 20, |x, y| f64::from((x + 40 - y) % 4) / 3.0));
        assert!(close(anti.angle_deg, 135.0), "{anti:?}");
        // One-directional structure: the smaller eigenvalue is about 0.
        assert!(rows.anisotropy > 1e6, "{rows:?}");
    }

    #[test]
    fn isotropic_detail_has_anisotropy_near_one() {
        // A single bright pixel: the tensor is symmetric, λ1 = λ2.
        let m = motion(&image(
            9,
            9,
            |x, y| if (x, y) == (4, 4) { 1.0 } else { 0.0 },
        ));
        assert!(close(m.anisotropy, 1.0), "{m:?}");
        assert!((0.0..180.0).contains(&m.angle_deg));
    }
}
