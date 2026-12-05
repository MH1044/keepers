//! Face detection with YuNet (Wu et al., Machine Intelligence Research, 2023) on the working image
//! at two scales (Scope 5). The output decoding is ported from OpenCV's `FaceDetectorYN`
//! (Apache-2.0; attribution in `THIRD_PARTY.md`).

use std::borrow::Cow;

use image::RgbImage;
use image::imageops::{self, FilterType};
use ort::value::Tensor;

use super::FaceBox;
use super::nms::nms;
use crate::ingest::fitted_size;
use crate::models::SessionPool;

/// The working image is resized so its long edge is each of these: YuNet finds faces of about 10
/// to 300 px, so the large scale catches small faces and the small one large faces.
const SCALES: [u32; 2] = [640, 320];
/// The three feature strides of the model's heads.
const STRIDES: [usize; 3] = [8, 16, 32];
/// The input's sides are padded up to a multiple of the largest stride.
const PAD: usize = 32;
/// Candidates scoring lower are dropped.
pub const SCORE_THRESHOLD: f64 = 0.8;
/// NMS drops a box overlapping a better one by more than this.
pub const NMS_IOU: f64 = 0.3;
/// At most this many faces per frame.
pub const TOP_K: usize = 50;

/// The face detector's sessions.
pub struct YuNet {
    pool: SessionPool,
}

impl YuNet {
    pub(crate) fn new(pool: SessionPool) -> YuNet {
        YuNet { pool }
    }
}

/// The twelve outputs of one run, by stride: `cls`, `obj` (one value per anchor), `bbox` (four)
/// and `kps` (ten).
#[derive(Clone, Debug, Default)]
pub(crate) struct Heads {
    pub cls: [Vec<f32>; 3],
    pub obj: [Vec<f32>; 3],
    pub bbox: [Vec<f32>; 3],
    pub kps: [Vec<f32>; 3],
}

/// The `[1, 3, H, W]` input: the image top-left on a zero canvas whose sides are rounded up to a
/// multiple of 32, channels B, G, R, values 0..255 unscaled. Returns the canvas width and height.
fn input_tensor(img: &RgbImage) -> (usize, usize, Vec<f32>) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let (pw, ph) = (w.div_ceil(PAD) * PAD, h.div_ceil(PAD) * PAD);
    let plane = pw * ph;
    let mut data = vec![0f32; 3 * plane];
    for (x, y, px) in img.enumerate_pixels() {
        let at = y as usize * pw + x as usize;
        data[at] = f32::from(px.0[2]);
        data[plane + at] = f32::from(px.0[1]);
        data[2 * plane + at] = f32::from(px.0[0]);
    }
    (pw, ph, data)
}

/// Runs the model on a canvas and copies the twelve outputs out.
fn run(yunet: &YuNet, pw: usize, ph: usize, data: Vec<f32>) -> Result<Heads, String> {
    yunet.pool.with(|session| {
        let input = Tensor::from_array(([1usize, 3, ph, pw], data.into_boxed_slice()))
            .map_err(|e| e.to_string())?;
        let outputs = session
            .run(ort::inputs!["input" => input])
            .map_err(|e| e.to_string())?;
        let mut heads = Heads::default();
        for (k, stride) in STRIDES.iter().enumerate() {
            let anchors = (pw / stride) * (ph / stride);
            for (name, width, slot) in [
                ("cls", 1, &mut heads.cls[k]),
                ("obj", 1, &mut heads.obj[k]),
                ("bbox", 4, &mut heads.bbox[k]),
                ("kps", 10, &mut heads.kps[k]),
            ] {
                let key = format!("{name}_{stride}");
                let value = outputs
                    .get(key.as_str())
                    .ok_or_else(|| format!("the face detector has no output {key}"))?;
                let (_, values) = value
                    .try_extract_tensor::<f32>()
                    .map_err(|e| e.to_string())?;
                if values.len() != anchors * width {
                    return Err(format!(
                        "the face detector's output {key} has {} values, not {}",
                        values.len(),
                        anchors * width
                    ));
                }
                *slot = values.to_vec();
            }
        }
        Ok(heads)
    })
}

/// Decodes one run's heads (canvas `pw` × `ph`) into candidates scoring at least `threshold`,
/// in the pixels of the image the canvas was resized from (`sx`, `sy`: resized over original).
///
/// For anchor (r, c) of stride s: `score = sqrt(clamp(cls, 0, 1) · clamp(obj, 0, 1))`,
/// `cx = (c + bbox[0])·s`, `cy = (r + bbox[1])·s`, `w = exp(bbox[2])·s`, `h = exp(bbox[3])·s`, and
/// keypoint k at `((kps[2k] + c)·s, (kps[2k+1] + r)·s)` (k = 0 right eye, 1 left eye).
pub(crate) fn decode(
    heads: &Heads,
    pw: usize,
    ph: usize,
    sx: f64,
    sy: f64,
    threshold: f64,
) -> Vec<FaceBox> {
    let mut out = Vec::new();
    for (k, &stride) in STRIDES.iter().enumerate() {
        let cols = pw / stride;
        let rows = ph / stride;
        let s = stride as f64;
        for r in 0..rows {
            for c in 0..cols {
                let a = r * cols + c;
                let (Some(&cls), Some(&obj)) = (heads.cls[k].get(a), heads.obj[k].get(a)) else {
                    continue;
                };
                let score =
                    (f64::from(cls).clamp(0.0, 1.0) * f64::from(obj).clamp(0.0, 1.0)).sqrt();
                if score < threshold {
                    continue;
                }
                let (Some(b), Some(p)) = (
                    heads.bbox[k].get(4 * a..4 * a + 4),
                    heads.kps[k].get(10 * a..10 * a + 10),
                ) else {
                    continue;
                };
                let (cf, rf) = (c as f64, r as f64);
                let cx = (cf + f64::from(b[0])) * s;
                let cy = (rf + f64::from(b[1])) * s;
                let w = libm::exp(f64::from(b[2])) * s;
                let h = libm::exp(f64::from(b[3])) * s;
                let point = |i: usize| {
                    (
                        (f64::from(p[2 * i]) + cf) * s / sx,
                        (f64::from(p[2 * i + 1]) + rf) * s / sy,
                    )
                };
                out.push(FaceBox {
                    x: (cx - w / 2.0) / sx,
                    y: (cy - h / 2.0) / sy,
                    w: w / sx,
                    h: h / sy,
                    score,
                    right_eye: point(0),
                    left_eye: point(1),
                });
            }
        }
    }
    out
}

/// The image resized so its long edge is `target` (`ingest::fitted_size` rounding, `Triangle`
/// filter); an image already within `target` is used as it is.
fn scaled(img: &RgbImage, target: u32) -> Cow<'_, RgbImage> {
    let (w, h) = fitted_size(img.width(), img.height(), target);
    if (w, h) == img.dimensions() {
        Cow::Borrowed(img)
    } else {
        Cow::Owned(imageops::resize(img, w, h, FilterType::Triangle))
    }
}

/// The faces in a working image, in its pixels: candidates from both scales, NMS at IoU 0.3, the
/// best 50, then ordered by box centre x, then centre y (the order faces are numbered in).
pub(crate) fn try_detect_faces(yunet: &YuNet, working: &RgbImage) -> Result<Vec<FaceBox>, String> {
    if working.width() == 0 || working.height() == 0 {
        return Ok(Vec::new());
    }
    let mut candidates = Vec::new();
    for target in SCALES {
        let img = scaled(working, target);
        let sx = f64::from(img.width()) / f64::from(working.width());
        let sy = f64::from(img.height()) / f64::from(working.height());
        let (pw, ph, data) = input_tensor(&img);
        let heads = run(yunet, pw, ph, data)?;
        candidates.extend(decode(&heads, pw, ph, sx, sy, SCORE_THRESHOLD));
    }
    let mut faces = nms(candidates, NMS_IOU, TOP_K);
    faces.sort_by(|a, b| {
        (a.x + a.w / 2.0)
            .total_cmp(&(b.x + b.w / 2.0))
            .then_with(|| (a.y + a.h / 2.0).total_cmp(&(b.y + b.h / 2.0)))
    });
    Ok(faces)
}

/// The faces in a working image (see [`try_detect_faces`]); a run that fails finds none.
pub fn detect_faces(session: &YuNet, working: &RgbImage) -> Vec<FaceBox> {
    try_detect_faces(session, working).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    /// Heads for a 32 × 32 canvas with every anchor at score 0 except `(stride index, anchor)`.
    fn heads_with(k: usize, anchor: usize, bbox: [f32; 4], kps: [f32; 10]) -> Heads {
        let mut heads = Heads::default();
        for (i, stride) in STRIDES.iter().enumerate() {
            let n = (32 / stride) * (32 / stride);
            heads.cls[i] = vec![0.0; n];
            heads.obj[i] = vec![0.0; n];
            heads.bbox[i] = vec![0.0; 4 * n];
            heads.kps[i] = vec![0.0; 10 * n];
        }
        heads.cls[k][anchor] = 0.81;
        heads.obj[k][anchor] = 1.2;
        heads.bbox[k][4 * anchor..4 * anchor + 4].copy_from_slice(&bbox);
        heads.kps[k][10 * anchor..10 * anchor + 10].copy_from_slice(&kps);
        heads
    }

    #[test]
    fn decode_follows_the_anchor_formulas() {
        // Stride 8 on a 32-wide canvas has 4 columns: anchor 6 is row 1, column 2.
        let kps = [0.25, 0.5, 0.75, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let heads = heads_with(0, 6, [0.5, 0.25, 0.0, 1.0f32.ln()], kps);
        let found = decode(&heads, 32, 32, 1.0, 1.0, 0.8);
        assert_eq!(found.len(), 1);
        let f = found[0];
        // score = sqrt(0.81 · 1) = 0.9 (obj is clamped to 1).
        assert!((f.score - 0.9).abs() < 1e-7, "{}", f.score);
        // cx = (2 + 0.5)·8 = 20, cy = (1 + 0.25)·8 = 10, w = h = 8.
        assert!((f.x - 16.0).abs() < 1e-9 && (f.y - 6.0).abs() < 1e-9);
        assert!((f.w - 8.0).abs() < 1e-9 && (f.h - 8.0).abs() < 1e-6);
        assert!((f.right_eye.0 - 18.0).abs() < 1e-9 && (f.right_eye.1 - 12.0).abs() < 1e-9);
        assert!((f.left_eye.0 - 22.0).abs() < 1e-9 && (f.left_eye.1 - 12.0).abs() < 1e-9);
        // Halving the image doubles every coordinate.
        let half = decode(&heads, 32, 32, 0.5, 0.5, 0.8)[0];
        assert!((half.x - 32.0).abs() < 1e-9 && (half.w - 16.0).abs() < 1e-9);
        assert!((half.left_eye.0 - 44.0).abs() < 1e-9);
        // Under the threshold nothing is kept.
        assert!(decode(&heads, 32, 32, 1.0, 1.0, 0.95).is_empty());
    }

    #[test]
    fn short_heads_are_skipped_rather_than_read_past() {
        let mut heads = heads_with(2, 0, [0.0; 4], [0.0; 10]);
        heads.bbox[2].clear();
        assert!(decode(&heads, 32, 32, 1.0, 1.0, 0.8).is_empty());
    }

    #[test]
    fn the_input_is_bgr_on_a_padded_canvas() {
        let img = RgbImage::from_fn(33, 2, |x, _| Rgb([x as u8, 100, 200]));
        let (pw, ph, data) = input_tensor(&img);
        assert_eq!((pw, ph), (64, 32));
        let plane = pw * ph;
        assert_eq!(data.len(), 3 * plane);
        assert_eq!(data[5], 200.0, "blue first");
        assert_eq!(data[plane + 5], 100.0);
        assert_eq!(data[2 * plane + 5], 5.0, "red last");
        assert_eq!(data[pw + 32 + 2 * plane], 32.0, "row 1, column 32");
        assert_eq!(data[33], 0.0, "padding is zero");
        assert_eq!(data[2 * pw], 0.0, "padding rows are zero");
    }

    #[test]
    fn scales_use_the_working_image_rounding() {
        let img = RgbImage::new(1024, 683);
        assert_eq!(scaled(&img, 640).dimensions(), (640, 427));
        assert_eq!(scaled(&img, 320).dimensions(), (320, 213));
        let small = RgbImage::new(300, 200);
        assert!(matches!(scaled(&small, 640), Cow::Borrowed(_)));
    }
}
