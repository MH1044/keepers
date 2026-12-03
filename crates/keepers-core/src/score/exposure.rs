//! `exposure@1` (Scope 4): mean luma, the share of clipped highlights and of crushed shadows, and
//! the two flags they raise. Computed over every pixel of the working image, not only the
//! interior.

use image::RgbImage;
use serde::{Deserialize, Serialize};

use super::luma::luma_u8;

/// A pixel whose largest 8-bit channel is at least this is a clipped highlight.
const CLIP_HIGH: u8 = 250;
/// A pixel whose integer luma is at most this is a crushed shadow.
const CRUSH_LOW: u8 = 5;
/// `overexposed` when more than this percentage of pixels is clipped.
const OVEREXPOSED_PCT: f64 = 5.0;
/// `underexposed` when more than this percentage of pixels is crushed...
const UNDEREXPOSED_PCT: f64 = 20.0;
/// ...or when the mean luma is below this.
const UNDEREXPOSED_MEAN: f64 = 0.10;

/// A problem `exposure@1` flags. Serialised in snake_case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExposureFlag {
    /// More than 5% of the pixels are clipped highlights.
    Overexposed,
    /// More than 20% of the pixels are crushed shadows, or the mean luma is below 0.10.
    Underexposed,
}

/// The value of `exposure@1`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Exposure {
    /// The mean of `Y/255` over all pixels.
    pub mean_luma: f64,
    /// 100 × the share of pixels whose largest channel is ≥ 250.
    pub clip_high_pct: f64,
    /// 100 × the share of pixels whose integer luma is ≤ 5.
    pub crush_low_pct: f64,
    /// `overexposed` before `underexposed`; empty when neither holds.
    pub flags: Vec<ExposureFlag>,
}

/// `exposure@1` of an 8-bit sRGB image. Counts are integers, so the shares are exact up to the
/// final division; an image with no pixels has 0 everywhere.
pub fn exposure(rgb: &RgbImage) -> Exposure {
    let mut luma_sum = 0u64;
    let mut clipped = 0u64;
    let mut crushed = 0u64;
    let mut count = 0u64;
    for p in rgb.pixels() {
        let [r, g, b] = p.0;
        let y = luma_u8(r, g, b);
        luma_sum += u64::from(y);
        if r.max(g).max(b) >= CLIP_HIGH {
            clipped += 1;
        }
        if y <= CRUSH_LOW {
            crushed += 1;
        }
        count += 1;
    }
    let (mean_luma, clip_high_pct, crush_low_pct) = if count == 0 {
        (0.0, 0.0, 0.0)
    } else {
        let n = count as f64;
        (
            luma_sum as f64 / 255.0 / n,
            100.0 * clipped as f64 / n,
            100.0 * crushed as f64 / n,
        )
    };
    let mut flags = Vec::new();
    if clip_high_pct > OVEREXPOSED_PCT {
        flags.push(ExposureFlag::Overexposed);
    }
    if crush_low_pct > UNDEREXPOSED_PCT || mean_luma < UNDEREXPOSED_MEAN {
        flags.push(ExposureFlag::Underexposed);
    }
    Exposure {
        mean_luma,
        clip_high_pct,
        crush_low_pct,
        flags,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn a_mid_grey_frame_has_no_flag() {
        let e = exposure(&RgbImage::from_pixel(10, 10, Rgb([128, 128, 128])));
        assert!((e.mean_luma - 128.0 / 255.0).abs() < 1e-15);
        assert_eq!((e.clip_high_pct, e.crush_low_pct), (0.0, 0.0));
        assert!(e.flags.is_empty());
        let json = serde_json::to_string(&e).unwrap();
        assert!(
            json.starts_with("{\"mean_luma\":") && json.ends_with(",\"flags\":[]}"),
            "{json}"
        );
    }

    #[test]
    fn thresholds_and_flag_order() {
        // 10 of 100 pixels have one channel at 250: clipped though their luma is low.
        let mut img = RgbImage::from_pixel(10, 10, Rgb([128, 128, 128]));
        for x in 0..10 {
            img.put_pixel(x, 0, Rgb([0, 0, 250]));
        }
        let e = exposure(&img);
        assert!((e.clip_high_pct - 10.0).abs() < 1e-12);
        assert_eq!(e.flags, [ExposureFlag::Overexposed]);
        // Exactly 5% is not over the line.
        let mut img = RgbImage::from_pixel(20, 5, Rgb([128, 128, 128]));
        for x in 0..5 {
            img.put_pixel(x, 0, Rgb([255, 255, 255]));
        }
        assert!(exposure(&img).flags.is_empty());
        // Clipped and crushed at once: both flags, overexposed first.
        let mut img = RgbImage::from_pixel(10, 10, Rgb([5, 5, 5]));
        for x in 0..10 {
            img.put_pixel(x, 0, Rgb([255, 255, 255]));
        }
        let e = exposure(&img);
        assert!((e.crush_low_pct - 90.0).abs() < 1e-12);
        assert_eq!(
            e.flags,
            [ExposureFlag::Overexposed, ExposureFlag::Underexposed]
        );
        assert_eq!(
            serde_json::to_value(&e.flags).unwrap(),
            serde_json::json!(["overexposed", "underexposed"])
        );
    }

    #[test]
    fn a_dark_frame_is_underexposed_by_its_mean() {
        // Y = 20 everywhere: nothing crushed, but the mean 20/255 is under 0.10.
        let e = exposure(&RgbImage::from_pixel(4, 4, Rgb([20, 20, 20])));
        assert_eq!(e.crush_low_pct, 0.0);
        assert_eq!(e.flags, [ExposureFlag::Underexposed]);
        // Y = 6 is not crushed; Y = 5 is.
        let mut img = RgbImage::from_pixel(2, 1, Rgb([6, 6, 6]));
        img.put_pixel(1, 0, Rgb([5, 5, 5]));
        assert_eq!(exposure(&img).crush_low_pct, 50.0);
    }

    #[test]
    fn an_empty_image_scores_zero() {
        let e = exposure(&RgbImage::new(0, 0));
        assert_eq!(
            (e.mean_luma, e.clip_high_pct, e.crush_low_pct),
            (0.0, 0.0, 0.0)
        );
    }
}
