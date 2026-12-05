//! CLIP ViT-B/32 image embeddings (Radford et al., 2021) of a frame's working image (Scope 2):
//! CLIP's published preprocessing (bicubic resize of the shorter side to 224, centre crop, per
//! channel normalisation), one run of the vision tower, and the 512-value `image_embeds` output
//! L2-normalised in f64.

use image::RgbImage;
use image::imageops::{self, FilterType};
use ort::value::Tensor;

use super::GroupError;
use crate::models::SessionPool;

/// The side of the model's square input.
pub const CLIP_INPUT: u32 = 224;
/// The dimension of an embedding.
pub const CLIP_DIM: usize = 512;
/// CLIP's per-channel mean (R, G, B) of values in 0..1.
pub const CLIP_MEAN: [f64; 3] = [0.48145466, 0.4578275, 0.40821073];
/// CLIP's per-channel standard deviation (R, G, B).
pub const CLIP_STD: [f64; 3] = [0.26862954, 0.26130258, 0.27577711];
/// The model's input and output names.
const INPUT_NAME: &str = "pixel_values";
const OUTPUT_NAME: &str = "image_embeds";

/// The CLIP model's sessions: one per frame running at once, each holding the model's weights.
pub struct Clip {
    pool: SessionPool,
}

impl Clip {
    pub(crate) fn new(pool: SessionPool) -> Clip {
        Clip { pool }
    }
}

/// Resizes so the shorter side is 224 and the longer `round(long × 224 / short)` (`f64::round`),
/// with `CatmullRom` (bicubic). An image of that size already is copied as it is.
pub fn clip_resize(img: &RgbImage) -> RgbImage {
    let (w, h) = img.dimensions();
    let short = w.min(h);
    if short == 0 {
        return img.clone();
    }
    let long = w.max(h);
    let scaled = (f64::from(long) * f64::from(CLIP_INPUT) / f64::from(short)).round() as u32;
    let (nw, nh) = if w <= h {
        (CLIP_INPUT, scaled)
    } else {
        (scaled, CLIP_INPUT)
    };
    if (nw, nh) == (w, h) {
        img.clone()
    } else {
        imageops::resize(img, nw, nh, FilterType::CatmullRom)
    }
}

/// The centred `size` × `size` square, its left at `(w − size) / 2` and its top at
/// `(h − size) / 2`, rounded down. A side shorter than `size` is kept whole.
pub fn centre_crop(img: &RgbImage, size: u32) -> RgbImage {
    let (w, h) = img.dimensions();
    let (cw, ch) = (size.min(w), size.min(h));
    imageops::crop_imm(img, (w - cw) / 2, (h - ch) / 2, cw, ch).to_image()
}

/// The model's input values of an image (224 × 224 for the model): channel planes R, G, B, each
/// value `(v / 255 − mean) / std` computed in f64.
pub fn clip_tensor(img: &RgbImage) -> Vec<f32> {
    let plane = img.width() as usize * img.height() as usize;
    let mut data = vec![0f32; 3 * plane];
    for (at, px) in img.pixels().enumerate() {
        for c in 0..3 {
            let v = f64::from(px.0[c]) / 255.0;
            data[c * plane + at] = ((v - CLIP_MEAN[c]) / CLIP_STD[c]) as f32;
        }
    }
    data
}

/// The Euclidean norm, accumulated in f64.
fn norm(v: &[f32]) -> f64 {
    v.iter()
        .map(|&x| f64::from(x) * f64::from(x))
        .sum::<f64>()
        .sqrt()
}

/// Divides every value by the vector's norm, computed in f64. A vector whose norm is 0 or not
/// finite is left as it is.
pub fn l2_normalise(v: &mut [f32]) {
    let n = norm(v);
    if n == 0.0 || !n.is_finite() {
        return;
    }
    for x in v.iter_mut() {
        *x = (f64::from(*x) / n) as f32;
    }
}

/// The cosine of two vectors: their f64 dot product over the product of their norms. Vectors of
/// different lengths, or one with norm 0, give 0.
pub fn cosine(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() {
        return 0.0;
    }
    let (na, nb) = (norm(a), norm(b));
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(&x, &y)| f64::from(x) * f64::from(y))
        .sum();
    dot / (na * nb)
}

/// Runs the model on a preprocessed 224 × 224 image and copies the 512 values out.
fn run(session: &Clip, data: Vec<f32>) -> Result<Vec<f32>, String> {
    let side = CLIP_INPUT as usize;
    session.pool.with(|s| {
        let input = Tensor::from_array(([1usize, 3, side, side], data.into_boxed_slice()))
            .map_err(|e| e.to_string())?;
        let outputs = s
            .run(ort::inputs![INPUT_NAME => input])
            .map_err(|e| e.to_string())?;
        let value = outputs
            .get(OUTPUT_NAME)
            .ok_or_else(|| format!("the similarity model has no output {OUTPUT_NAME}"))?;
        let (_, values) = value
            .try_extract_tensor::<f32>()
            .map_err(|e| e.to_string())?;
        Ok(values.to_vec())
    })
}

/// The L2-normalised embedding of a working image. An output of another length, or one whose
/// norm is 0 or not finite, is a model failure.
pub fn embed(session: &Clip, working: &RgbImage) -> Result<[f32; CLIP_DIM], GroupError> {
    let crop = centre_crop(&clip_resize(working), CLIP_INPUT);
    if crop.dimensions() != (CLIP_INPUT, CLIP_INPUT) {
        return Err(GroupError::Model(format!(
            "the image is {} × {} after the crop, not 224 × 224",
            crop.width(),
            crop.height()
        )));
    }
    let values = run(session, clip_tensor(&crop)).map_err(GroupError::Model)?;
    let mut out: [f32; CLIP_DIM] = values.as_slice().try_into().map_err(|_| {
        GroupError::Model(format!(
            "the similarity model gave {} values, not {CLIP_DIM}",
            values.len()
        ))
    })?;
    let n = norm(&out);
    if n == 0.0 || !n.is_finite() {
        return Err(GroupError::Model(
            "the similarity model gave an embedding whose norm is 0 or not finite".to_string(),
        ));
    }
    l2_normalise(&mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn the_shorter_side_becomes_224_and_the_crop_is_centred() {
        let img = RgbImage::new(448, 300);
        let resized = clip_resize(&img);
        // round(448 × 224 / 300) = round(334.51) = 335.
        assert_eq!(resized.dimensions(), (335, 224));
        assert_eq!(centre_crop(&resized, 224).dimensions(), (224, 224));
        assert_eq!(
            clip_resize(&RgbImage::new(300, 448)).dimensions(),
            (224, 335)
        );
        assert_eq!(
            clip_resize(&RgbImage::new(100, 100)).dimensions(),
            (224, 224)
        );
        assert_eq!(
            clip_resize(&RgbImage::new(224, 224)).dimensions(),
            (224, 224)
        );
    }

    #[test]
    fn the_crop_starts_at_half_the_spare_rounded_down() {
        // 7 spare columns: the left edge is at 3.
        let img = RgbImage::from_fn(9, 2, |x, y| Rgb([x as u8, y as u8, 0]));
        let crop = centre_crop(&img, 2);
        assert_eq!(crop.dimensions(), (2, 2));
        assert_eq!(crop.get_pixel(0, 0).0, [3, 0, 0]);
        assert_eq!(crop.get_pixel(1, 1).0, [4, 1, 0]);
    }

    #[test]
    fn values_are_normalised_per_channel_in_planes() {
        let mut img = RgbImage::from_pixel(2, 1, Rgb([128, 128, 128]));
        img.put_pixel(1, 0, Rgb([255, 0, 10]));
        let t = clip_tensor(&img);
        assert_eq!(t.len(), 6);
        for c in 0..3 {
            let want = (128.0 / 255.0 - CLIP_MEAN[c]) / CLIP_STD[c];
            assert!((f64::from(t[c * 2]) - want).abs() < 1e-6, "channel {c}");
        }
        assert!((f64::from(t[1]) - (1.0 - CLIP_MEAN[0]) / CLIP_STD[0]).abs() < 1e-6);
        assert!((f64::from(t[3]) - (0.0 - CLIP_MEAN[1]) / CLIP_STD[1]).abs() < 1e-6);
        assert!((f64::from(t[5]) - (10.0 / 255.0 - CLIP_MEAN[2]) / CLIP_STD[2]).abs() < 1e-6);
    }

    #[test]
    fn normalising_and_cosines() {
        let mut v = [3.0f32, 4.0];
        l2_normalise(&mut v);
        assert_eq!(v, [0.6, 0.8]);
        let mut zero = [0.0f32; 3];
        l2_normalise(&mut zero);
        assert_eq!(zero, [0.0; 3]);
        assert!((cosine(&[1.0, 0.0], &[2.0, 0.0]) - 1.0).abs() < 1e-12);
        assert!(cosine(&[1.0, 0.0], &[0.0, 5.0]).abs() < 1e-12);
        assert!((cosine(&[1.0, 1.0], &[-1.0, -1.0]) + 1.0).abs() < 1e-12);
        assert_eq!(cosine(&[1.0], &[1.0, 0.0]), 0.0);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
    }
}
