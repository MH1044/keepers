//! The `exposure/` set (module 02): a grey ramp shifted by −2 to +2 EV in linear light, and two
//! flat grey patches with a known share of white or black.
//!
//! - `ramp_ev_m2.jpg` … `ramp_ev_p2.jpg`: 1024 × 128, every pixel of column `x` the grey code
//!   `floor(255x/1023)`, then shifted by the generator's `exposure_shift`. The clipped and
//!   crushed shares are written to `truth.toml` twice: analytically, from the IEC 61966-2-1
//!   curve (`sRGB(min(1, lin(c)·2^EV))`, rounded to the nearest code), and as built, counted on
//!   the shifted pixels before JPEG encoding.
//! - `patch_clip10.jpg`: grey 128 at 1024 × 640 with the top-left 256 × 256 at 255, 10.0% of the
//!   area; `patch_crush25.jpg`: the same with the top-left 512 × 320 at 0, 25.0%.
//!
//! Nothing here is random: the set draws no number from its stream.

use std::fs;
use std::io;
use std::path::Path;

use image::{Rgb, RgbImage};

use crate::scene;
use crate::truth::Toml;
use crate::{JPEG_QUALITY, encode_jpeg};

/// The set's folder name.
pub const SET: &str = "exposure";

/// Ramp size: one column per code step of `floor(255x/1023)`.
pub const RAMP_WIDTH: u32 = 1024;
pub const RAMP_HEIGHT: u32 = 128;

/// The ramp files and their shift in thousandths of a stop.
pub const RAMPS: [(&str, i32); 5] = [
    ("ramp_ev_m2.jpg", -2_000),
    ("ramp_ev_m1.jpg", -1_000),
    ("ramp_ev_0.jpg", 0),
    ("ramp_ev_p1.jpg", 1_000),
    ("ramp_ev_p2.jpg", 2_000),
];

/// Patch images: size and background grey.
pub const PATCH_WIDTH: u32 = 1024;
pub const PATCH_HEIGHT: u32 = 640;
pub const PATCH_GREY: u8 = 128;

/// A patch file: its name, the patch value and the top-left patch's width and height.
pub const PATCHES: [(&str, u8, u32, u32); 2] = [
    ("patch_clip10.jpg", 255, 256, 256),
    ("patch_crush25.jpg", 0, 512, 320),
];

/// Thresholds of the exposure scorer (module 02, Scope 4), used for the analytic shares.
pub const CLIP_CODE: u8 = 250;
pub const CRUSH_CODE: u8 = 5;

/// The grey code of ramp column `x`: `floor(255x/1023)`.
pub fn ramp_code(x: u32) -> u8 {
    (255 * x / (RAMP_WIDTH - 1)) as u8
}

/// The unshifted ramp.
pub fn ramp() -> RgbImage {
    RgbImage::from_fn(RAMP_WIDTH, RAMP_HEIGHT, |x, _| {
        let c = ramp_code(x);
        Rgb([c, c, c])
    })
}

/// The ramp shifted by `ev_milli` thousandths of a stop with the generator's `exposure_shift`.
pub fn shifted_ramp(ev_milli: i32) -> RgbImage {
    scene::exposure_shift(&ramp(), ev_milli)
}

/// Grey [`PATCH_GREY`] with the top-left `patch_w` × `patch_h` pixels at `value`.
pub fn patch(value: u8, patch_w: u32, patch_h: u32) -> RgbImage {
    RgbImage::from_fn(PATCH_WIDTH, PATCH_HEIGHT, |x, y| {
        let v = if x < patch_w && y < patch_h {
            value
        } else {
            PATCH_GREY
        };
        Rgb([v, v, v])
    })
}

/// IEC 61966-2-1: an 8-bit code to linear light in 0..=1.
pub fn srgb_to_linear(code: u8) -> f64 {
    let c = f64::from(code) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        libm::pow((c + 0.055) / 1.055, 2.4)
    }
}

/// IEC 61966-2-1: linear light in 0..=1 to the nearest 8-bit code.
pub fn linear_to_srgb_code(linear: f64) -> u8 {
    let v = linear.clamp(0.0, 1.0);
    let encoded = if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * libm::pow(v, 1.0 / 2.4) - 0.055
    };
    libm::round(encoded * 255.0).clamp(0.0, 255.0) as u8
}

/// Columns of the ramp whose code, shifted in linear light by `ev` stops, lands at or above
/// [`CLIP_CODE`] and at or below [`CRUSH_CODE`]: the analytic counts.
pub fn analytic_columns(ev: f64) -> (u32, u32) {
    let factor = libm::exp2(ev);
    let mut clip = 0;
    let mut crush = 0;
    for x in 0..RAMP_WIDTH {
        let code = linear_to_srgb_code((srgb_to_linear(ramp_code(x)) * factor).min(1.0));
        clip += u32::from(code >= CLIP_CODE);
        crush += u32::from(code <= CRUSH_CODE);
    }
    (clip, crush)
}

/// Counts of pixels of a grey image at or above [`CLIP_CODE`] in their largest channel and at
/// or below [`CRUSH_CODE`] in luma (a grey pixel's luma is its code), and the mean of `code/255`.
pub fn built_counts(img: &RgbImage) -> (u64, u64, f64) {
    let mut clip = 0u64;
    let mut crush = 0u64;
    let mut sum = 0u64;
    for p in img.pixels() {
        let [r, g, b] = p.0;
        clip += u64::from(r.max(g).max(b) >= CLIP_CODE);
        let y = (54 * u32::from(r) + 183 * u32::from(g) + 19 * u32::from(b) + 128) >> 8;
        crush += u64::from(y <= u32::from(CRUSH_CODE));
        sum += u64::from(y);
    }
    let n = u64::from(img.width()) * u64::from(img.height());
    (clip, crush, sum as f64 / n as f64 / 255.0)
}

fn pct(count: u64, of: u64) -> f64 {
    100.0 * count as f64 / of as f64
}

/// Writes the five ramps, the two patches and `truth.toml`; returns the number of files.
pub fn write(dir: &Path, seed: u64) -> io::Result<usize> {
    fs::create_dir_all(dir)?;
    let mut t = Toml::new(
        "Facts the exposure set was built from. Expected results come from these, never from\n\
         running Keepers. Nothing in this set is random. Analytic shares count the ramp columns\n\
         whose code c, shifted in linear light (sRGB(min(1, lin(c) * 2^EV)), IEC 61966-2-1,\n\
         rounded to the nearest code), is >= 250 (clip) or <= 5 (crush); built shares are counted\n\
         on the shifted pixels before JPEG encoding (the generator rounds in Q16 linear light).",
    );
    t.int("schema", 1);
    t.str("set", SET);
    t.int("seed", seed as i64);
    t.int("jpeg_quality", i64::from(JPEG_QUALITY));
    t.int("ramp_width", i64::from(RAMP_WIDTH));
    t.int("ramp_height", i64::from(RAMP_HEIGHT));
    t.str(
        "ramp_rule",
        "every pixel of column x is the grey code floor(255 x / 1023)",
    );
    t.int("clip_code", i64::from(CLIP_CODE));
    t.int("crush_code", i64::from(CRUSH_CODE));
    let mut written = 0;
    for (file, ev_milli) in RAMPS {
        let img = shifted_ramp(ev_milli);
        fs::write(dir.join(file), encode_jpeg(&img)?)?;
        written += 1;
        let ev = f64::from(ev_milli) / 1_000.0;
        let (clip_cols, crush_cols) = analytic_columns(ev);
        let (clip, crush, mean) = built_counts(&img);
        let pixels = u64::from(RAMP_WIDTH) * u64::from(RAMP_HEIGHT);
        t.table("[[ramp]]");
        t.str("file", file);
        t.int("ev_milli", i64::from(ev_milli));
        t.int("clip_columns_analytic", i64::from(clip_cols));
        t.int("crush_columns_analytic", i64::from(crush_cols));
        t.opt_float(
            "clip_high_pct_analytic",
            Some(pct(u64::from(clip_cols), u64::from(RAMP_WIDTH))),
        );
        t.opt_float(
            "crush_low_pct_analytic",
            Some(pct(u64::from(crush_cols), u64::from(RAMP_WIDTH))),
        );
        t.opt_float("clip_high_pct_built", Some(pct(clip, pixels)));
        t.opt_float("crush_low_pct_built", Some(pct(crush, pixels)));
        t.opt_float("mean_luma_built", Some(mean));
    }
    for (file, value, patch_w, patch_h) in PATCHES {
        let img = patch(value, patch_w, patch_h);
        fs::write(dir.join(file), encode_jpeg(&img)?)?;
        written += 1;
        let area = u64::from(patch_w) * u64::from(patch_h);
        let pixels = u64::from(PATCH_WIDTH) * u64::from(PATCH_HEIGHT);
        t.table("[[patch]]");
        t.str("file", file);
        t.int("width", i64::from(PATCH_WIDTH));
        t.int("height", i64::from(PATCH_HEIGHT));
        t.int("background", i64::from(PATCH_GREY));
        t.int("value", i64::from(value));
        t.int("patch_x", 0);
        t.int("patch_y", 0);
        t.int("patch_width", i64::from(patch_w));
        t.int("patch_height", i64::from(patch_h));
        t.opt_float("area_pct", Some(pct(area, pixels)));
    }
    fs::write(dir.join("truth.toml"), t.finish())?;
    Ok(written + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ramp_columns_follow_the_rule() {
        assert_eq!(ramp_code(0), 0);
        assert_eq!(ramp_code(1023), 255);
        assert_eq!(ramp_code(512), 127); // floor(130560 / 1023) = 127
        let img = ramp();
        assert_eq!(img.dimensions(), (RAMP_WIDTH, RAMP_HEIGHT));
        assert_eq!(img.get_pixel(1023, 127).0, [255, 255, 255]);
        assert_eq!(img.get_pixel(4, 64).0, [0, 0, 0]); // floor(1020 / 1023) = 0
        assert_eq!(img.get_pixel(5, 64).0, [1, 1, 1]); // floor(1275 / 1023) = 1
    }

    #[test]
    fn the_srgb_curve_round_trips_every_code() {
        for code in 0..=255u8 {
            assert_eq!(linear_to_srgb_code(srgb_to_linear(code)), code);
        }
        // IEC 61966-2-1: code 128 is 0.2158 in linear light.
        assert!((srgb_to_linear(128) - 0.2158).abs() < 1e-4);
    }

    /// At 0 EV the analytic count is the plain column count: codes >= 250 start at x = 1003
    /// (255 · 1003 / 1023 = 250.01), codes <= 5 end at x = 24 (255 · 25 / 1023 = 6.23).
    #[test]
    fn analytic_columns_at_zero_ev_are_the_ramp_counts() {
        assert_eq!(analytic_columns(0.0), (21, 25));
        let (clip_m2, crush_m2) = analytic_columns(-2.0);
        let (clip_p2, crush_p2) = analytic_columns(2.0);
        assert_eq!(clip_m2, 0, "-2 EV: even white falls to code 137");
        assert!(crush_m2 > 25 && crush_p2 < 25);
        assert!(clip_p2 > 21);
    }

    /// The generator's Q16 shift and the analytic curve agree to within eight columns (0.8%).
    #[test]
    fn built_shares_are_close_to_the_analytic_ones() {
        for (_, ev_milli) in RAMPS {
            let img = shifted_ramp(ev_milli);
            let (clip, crush, _) = built_counts(&img);
            let (clip_cols, crush_cols) = analytic_columns(f64::from(ev_milli) / 1_000.0);
            let rows = u64::from(RAMP_HEIGHT);
            assert!(
                clip.abs_diff(u64::from(clip_cols) * rows) <= 8 * rows,
                "{ev_milli}"
            );
            assert!(
                crush.abs_diff(u64::from(crush_cols) * rows) <= 8 * rows,
                "{ev_milli}"
            );
        }
    }

    #[test]
    fn mean_rises_with_ev() {
        let means: Vec<f64> = RAMPS
            .iter()
            .map(|(_, ev)| built_counts(&shifted_ramp(*ev)).2)
            .collect();
        assert!(means.windows(2).all(|w| w[0] < w[1]), "{means:?}");
    }

    #[test]
    fn patches_cover_the_stated_areas() {
        for (_, value, w, h) in PATCHES {
            let img = patch(value, w, h);
            let at_value = img.pixels().filter(|p| p.0 == [value; 3]).count();
            assert_eq!(at_value as u32, w * h);
            assert_eq!(img.get_pixel(w, h).0, [PATCH_GREY; 3]);
        }
        assert_eq!(pct(256 * 256, 1024 * 640), 10.0);
        assert_eq!(pct(512 * 320, 1024 * 640), 25.0);
    }
}
