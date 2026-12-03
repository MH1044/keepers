//! A direct, unoptimised transcription of `docs/modules/02-technical-scores.md`, Scope 1 to 5 and
//! "Behaviour fixed at planning", written from the specification alone. It shares no code with
//! `keepers_core::score`: plain loops over a plain `Vec<f64>`, sums in row-major order, every
//! formula spelled out where it is used. The score golden case's numbers come from here, and a
//! code test checks every number of its `expected.json` against it.
//!
//! References: Pech-Pacheco et al. 2000 (variance of the Laplacian), Krotkov 1987 (Tenengrad),
//! Bigün and Granlund 1987 (structure tensor), Immerkær 1996 (noise), IEC 61966-2-1 (sRGB).

use std::path::Path;

use image::RgbImage;
use keepers_core::env::{CancelToken, Env};
use keepers_core::ingest::{self, ScanOptions, ShootCache};
use keepers_core::paths::DataDir;
use keepers_core::progress::NoProgress;
use serde::Serialize;

/// Scope 1: `Y = (54R + 183G + 19B + 128) >> 8`, in integers.
pub fn luma_u8(r: u8, g: u8, b: u8) -> u8 {
    let sum = 54 * u32::from(r) + 183 * u32::from(g) + 19 * u32::from(b) + 128;
    (sum >> 8) as u8
}

/// Luma `Y/255` of every pixel, row-major, with the image's width and height.
pub struct Plane {
    pub w: usize,
    pub h: usize,
    pub v: Vec<f64>,
}

impl Plane {
    pub fn of(img: &RgbImage) -> Plane {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let mut v = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let [r, g, b] = img.get_pixel(x as u32, y as u32).0;
                v.push(f64::from(luma_u8(r, g, b)) / 255.0);
            }
        }
        Plane { w, h, v }
    }

    /// `p(x, y)`, `x` the column and `y` the row.
    pub fn p(&self, x: usize, y: usize) -> f64 {
        self.v[y * self.w + x]
    }

    /// Whether `(x, y)` is interior: `1 ≤ x ≤ W−2` and `1 ≤ y ≤ H−2`.
    pub fn interior(&self, x: usize, y: usize) -> bool {
        x >= 1 && y >= 1 && x + 2 <= self.w && y + 2 <= self.h
    }
}

/// Population variance (divide by n); 0 over no values.
pub fn population_variance(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let n = values.len() as f64;
    let mut sum = 0.0;
    for v in values {
        sum += v;
    }
    let mean = sum / n;
    let mut squares = 0.0;
    for v in values {
        squares += (v - mean) * (v - mean);
    }
    squares / n
}

/// `L(x,y) = p(x−1,y) + p(x+1,y) + p(x,y−1) + p(x,y+1) − 4p(x,y)` at one interior pixel.
pub fn laplacian_at(p: &Plane, x: usize, y: usize) -> f64 {
    p.p(x - 1, y) + p.p(x + 1, y) + p.p(x, y - 1) + p.p(x, y + 1) - 4.0 * p.p(x, y)
}

/// The Laplacian at every interior pixel, row-major: `(W−2)(H−2)` values.
pub fn laplacian_interior(p: &Plane) -> Vec<f64> {
    let mut out = Vec::new();
    for y in 0..p.h {
        for x in 0..p.w {
            if p.interior(x, y) {
                out.push(laplacian_at(p, x, y));
            }
        }
    }
    out
}

/// Sobel `Gx` (right minus left) and `Gy` (top minus bottom: `Gy` points up), unnormalised.
pub fn sobel_at(p: &Plane, x: usize, y: usize) -> (f64, f64) {
    let gx = (p.p(x + 1, y - 1) + 2.0 * p.p(x + 1, y) + p.p(x + 1, y + 1))
        - (p.p(x - 1, y - 1) + 2.0 * p.p(x - 1, y) + p.p(x - 1, y + 1));
    let gy = (p.p(x - 1, y - 1) + 2.0 * p.p(x, y - 1) + p.p(x + 1, y - 1))
        - (p.p(x - 1, y + 1) + 2.0 * p.p(x, y + 1) + p.p(x + 1, y + 1));
    (gx, gy)
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RefSharpness {
    pub lap_var: f64,
    pub tile_max: f64,
    pub tenengrad: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RefMotion {
    pub anisotropy: f64,
    pub angle_deg: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RefExposure {
    pub mean_luma: f64,
    pub clip_high_pct: f64,
    pub crush_low_pct: f64,
    pub flags: Vec<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RefNoise {
    pub sigma: f64,
}

/// Scope 2: `lap_var`, `tile_max` over the 8 × 8 grid, `tenengrad`.
pub fn sharpness(p: &Plane) -> RefSharpness {
    let lap_var = population_variance(&laplacian_interior(p));
    let (tw, th) = (p.w / 8, p.h / 8);
    let tile_max = if tw == 0 || th == 0 {
        lap_var
    } else {
        let mut best = 0.0_f64;
        for j in 0..8 {
            for i in 0..8 {
                let mut values = Vec::new();
                for y in j * th..(j + 1) * th {
                    for x in i * tw..(i + 1) * tw {
                        if p.interior(x, y) {
                            values.push(laplacian_at(p, x, y));
                        }
                    }
                }
                let variance = population_variance(&values);
                if variance > best {
                    best = variance;
                }
            }
        }
        best
    };
    let mut sum = 0.0;
    let mut n = 0usize;
    for y in 0..p.h {
        for x in 0..p.w {
            if p.interior(x, y) {
                let (gx, gy) = sobel_at(p, x, y);
                sum += gx * gx + gy * gy;
                n += 1;
            }
        }
    }
    let tenengrad = if n == 0 { 0.0 } else { sum / n as f64 };
    RefSharpness {
        lap_var,
        tile_max,
        tenengrad,
    }
}

/// Scope 3: the structure tensor of the Sobel gradients, its eigenvalues and the blur angle.
pub fn motion(p: &Plane) -> RefMotion {
    let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
    for y in 0..p.h {
        for x in 0..p.w {
            if p.interior(x, y) {
                let (gx, gy) = sobel_at(p, x, y);
                sxx += gx * gx;
                syy += gy * gy;
                sxy += gx * gy;
            }
        }
    }
    let half_trace = (sxx + syy) / 2.0;
    let root = (((sxx - syy) / 2.0) * ((sxx - syy) / 2.0) + sxy * sxy).sqrt();
    let lambda1 = half_trace + root;
    let lambda2 = half_trace - root;
    let anisotropy = lambda1 / lambda2.max(1e-12);
    let theta = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    let mut angle_deg = (theta * 180.0 / std::f64::consts::PI + 90.0).rem_euclid(180.0);
    if angle_deg == 180.0 {
        angle_deg = 0.0;
    }
    RefMotion {
        anisotropy,
        angle_deg,
    }
}

/// Scope 4: mean luma, clipped and crushed shares over all pixels, and the flags.
pub fn exposure(img: &RgbImage) -> RefExposure {
    let n = u64::from(img.width()) * u64::from(img.height());
    let (mut sum, mut clip, mut crush) = (0.0, 0u64, 0u64);
    for y in 0..img.height() {
        for x in 0..img.width() {
            let [r, g, b] = img.get_pixel(x, y).0;
            let luma = luma_u8(r, g, b);
            sum += f64::from(luma) / 255.0;
            if r.max(g).max(b) >= 250 {
                clip += 1;
            }
            if luma <= 5 {
                crush += 1;
            }
        }
    }
    let mean_luma = if n == 0 { 0.0 } else { sum / n as f64 };
    let share = |count: u64| {
        if n == 0 {
            0.0
        } else {
            100.0 * count as f64 / n as f64
        }
    };
    let clip_high_pct = share(clip);
    let crush_low_pct = share(crush);
    let mut flags = Vec::new();
    if clip_high_pct > 5.0 {
        flags.push("overexposed");
    }
    if crush_low_pct > 20.0 || mean_luma < 0.10 {
        flags.push("underexposed");
    }
    RefExposure {
        mean_luma,
        clip_high_pct,
        crush_low_pct,
        flags,
    }
}

/// Scope 5: Immerkær's estimate on `255 × luma`, `N = [1 −2 1; −2 4 −2; 1 −2 1]`.
pub fn noise(p: &Plane) -> RefNoise {
    const N: [[f64; 3]; 3] = [[1.0, -2.0, 1.0], [-2.0, 4.0, -2.0], [1.0, -2.0, 1.0]];
    if p.w < 3 || p.h < 3 {
        return RefNoise { sigma: 0.0 };
    }
    let mut total = 0.0;
    for y in 0..p.h {
        for x in 0..p.w {
            if !p.interior(x, y) {
                continue;
            }
            let mut response = 0.0;
            for (l, row) in N.iter().enumerate() {
                for (k, weight) in row.iter().enumerate() {
                    response += weight * 255.0 * p.p(x + k - 1, y + l - 1);
                }
            }
            total += response.abs();
        }
    }
    let interior = ((p.w - 2) * (p.h - 2)) as f64;
    let sigma = (std::f64::consts::PI / 2.0).sqrt() * total / (6.0 * interior);
    RefNoise { sigma }
}

/// Every scorer's values for one working image.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RefScores {
    pub sharpness: RefSharpness,
    pub motion: RefMotion,
    pub exposure: RefExposure,
    pub noise: RefNoise,
}

pub fn scores(img: &RgbImage) -> RefScores {
    let plane = Plane::of(img);
    RefScores {
        sharpness: sharpness(&plane),
        motion: motion(&plane),
        exposure: exposure(img),
        noise: noise(&plane),
    }
}

/// One frame of a `keepers.scores/1` document, fields in the documented order.
#[derive(Clone, Debug, Serialize)]
pub struct RefFrame {
    pub index: u32,
    pub frame_id: String,
    #[serde(flatten)]
    pub scores: RefScores,
}

#[derive(Clone, Debug, Serialize)]
pub struct RefSummary {
    pub frames: u32,
    pub scored: u32,
    pub recomputed: u32,
}

/// One entry of the document's `errors`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RefError {
    pub path: String,
    pub code: String,
    pub message: String,
}

/// A `keepers.scores/1` document as a first run on a fresh data folder prints it.
#[derive(Clone, Debug, Serialize)]
pub struct RefDocument {
    pub schema: &'static str,
    pub shoot_id: String,
    pub frames: Vec<RefFrame>,
    pub errors: Vec<RefError>,
    pub summary: RefSummary,
}

/// The document a first `score` run on a fresh data folder prints for `folder`, from module
/// 01's finished API only: `ingest::scan` (fixed clock, one thread), then this file's
/// transcription applied to `ingest::working_image` of every frame. Every frame decodes, so
/// `scored` and `recomputed` equal `frames`; the errors are the scan's, sorted by path bytewise
/// then code. Never calls `keepers_core::score`.
pub fn document_for(folder: &Path, data: &Path) -> RefDocument {
    let env = Env::fixed(
        "2026-01-01T00:00:00.000Z"
            .parse()
            .expect("a valid timestamp"),
    );
    let options = ScanOptions {
        data_dir: DataDir::under(data),
        threads: 1,
    };
    let result = match ingest::scan(folder, &options, &env, &NoProgress, &CancelToken::new()) {
        Ok(result) => result,
        Err(e) => panic!("scan of {} failed: {e}", folder.display()),
    };
    let mut frames = Vec::new();
    if !result.frames.is_empty() {
        let cache = ShootCache::open(&DataDir::under(data), &result.shoot_id, &env)
            .unwrap_or_else(|e| panic!("the cache of {} opens: {e}", folder.display()));
        for frame in &result.frames {
            let img = ingest::working_image(&cache, &frame.frame_id)
                .unwrap_or_else(|e| panic!("{}: working image: {e}", frame.files[0].path));
            frames.push(RefFrame {
                index: frame.index,
                frame_id: frame.frame_id.0.clone(),
                scores: scores(&img),
            });
        }
    }
    frames.sort_by_key(|f| f.index);
    let mut errors: Vec<RefError> = result
        .errors
        .iter()
        .map(|e| RefError {
            path: e.rel_path.clone(),
            code: e.code.as_str().to_string(),
            message: e.message.clone(),
        })
        .collect();
    errors.sort_by(|a, b| {
        a.path
            .as_bytes()
            .cmp(b.path.as_bytes())
            .then(a.code.cmp(&b.code))
    });
    let n = frames.len() as u32;
    RefDocument {
        schema: "keepers.scores/1",
        shoot_id: result.shoot_id.0.clone(),
        frames,
        errors,
        summary: RefSummary {
            frames: n,
            scored: n,
            recomputed: n,
        },
    }
}

/// `|actual − expected| ≤ 1e-9 × |expected|`, or `≤ 1e-12` when `expected` is near zero.
pub fn close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= (1e-9 * expected.abs()).max(1e-12)
}
