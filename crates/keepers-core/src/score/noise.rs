//! `noise@1` (Scope 5): Immerkær's fast noise estimate ("Fast Noise Variance Estimation", CVIU
//! 1996). The mask `N` is the difference of two Laplacians, so it cancels image structure up to
//! second order and what is left is mostly noise.

use std::f64::consts::FRAC_PI_2;

use serde::{Deserialize, Serialize};

use super::luma::LumaF64;

/// The value of `noise@1`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Noise {
    /// The estimated standard deviation of Gaussian noise, in 8-bit levels (luma 0..255).
    pub sigma: f64,
}

/// `noise@1` of a luma image (values `Y/255`):
/// `σ = sqrt(π/2) · Σ|Y * N| / (6 (W−2)(H−2))` with `N = [1 −2 1; −2 4 −2; 1 −2 1]` on `255 × luma`,
/// summed over interior pixels. `N` is symmetric, so convolution and correlation agree.
pub fn noise(luma: &LumaF64) -> Noise {
    let mut sum = 0.0;
    luma.for_each_interior(|above, row, below, x| {
        let p = |line: &[f64], at: usize| 255.0 * line[at];
        let response = p(above, x - 1) - 2.0 * p(above, x) + p(above, x + 1) - 2.0 * p(row, x - 1)
            + 4.0 * p(row, x)
            - 2.0 * p(row, x + 1)
            + p(below, x - 1)
            - 2.0 * p(below, x)
            + p(below, x + 1);
        sum += response.abs();
    });
    let n = luma.interior_count();
    let sigma = if n == 0 {
        0.0
    } else {
        FRAC_PI_2.sqrt() * sum / (6.0 * n as f64)
    };
    Noise { sigma }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_and_linear_images_have_no_noise() {
        let flat = LumaF64::new(8, 8, vec![128.0 / 255.0; 64]);
        assert_eq!(noise(&flat).sigma, 0.0);
        // A plane is cancelled exactly in exact arithmetic; here up to rounding.
        let data = (0..64).map(|i| f64::from(i % 8 + i / 8) / 255.0).collect();
        let plane = LumaF64::new(8, 8, data);
        assert!(noise(&plane).sigma < 1e-9);
        assert_eq!(noise(&LumaF64::new(2, 2, vec![0.5; 4])).sigma, 0.0);
    }

    #[test]
    fn one_impulse_gives_the_formula_by_hand() {
        // A 3 x 3 image: one interior pixel. A +1 level at the centre gives |4| there.
        let mut data = vec![0.0; 9];
        data[4] = 1.0 / 255.0;
        let s = noise(&LumaF64::new(3, 3, data)).sigma;
        let expected = FRAC_PI_2.sqrt() * 4.0 / 6.0;
        assert!((s - expected).abs() < 1e-12, "{s} vs {expected}");
    }
}
