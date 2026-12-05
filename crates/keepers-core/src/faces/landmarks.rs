//! Face landmarks with the MediaPipe Face Mesh V2 model (Kartynnik et al., 2019), converted to
//! ONNX: 478 points on a 256 × 256 upright face crop (Scope 8).

use image::RgbImage;
use ort::value::Tensor;

use super::Point2;
use crate::models::SessionPool;

/// The model's input side, and so the crop's.
pub const LANDMARK_INPUT: u32 = 256;
/// Points in the model's output.
const POINTS: usize = 478;

/// The landmark model's sessions.
pub struct Landmarks {
    pool: SessionPool,
}

/// The `[1, 256, 256, 3]` input: R, G, B, each value / 255.
fn input_values(crop: &RgbImage) -> Vec<f32> {
    let mut data = Vec::with_capacity(crop.as_raw().len());
    data.extend(crop.as_raw().iter().map(|&v| f32::from(v) / 255.0));
    data
}

/// The x and y of each (x, y, z) triple of the output, in crop pixels.
fn points_of(values: &[f32]) -> Result<Vec<Point2>, String> {
    if values.len() != 3 * POINTS {
        return Err(format!(
            "the landmark model gave {} values, not {}",
            values.len(),
            3 * POINTS
        ));
    }
    let (triples, _) = values.as_chunks::<3>();
    Ok(triples
        .iter()
        .map(|&[x, y, _]| Point2 {
            x: f64::from(x),
            y: f64::from(y),
        })
        .collect())
}

impl Landmarks {
    pub(crate) fn new(pool: SessionPool) -> Landmarks {
        Landmarks { pool }
    }

    /// The 478 points of a 256 × 256 crop. The presence outputs (`Identity_1`, `Identity_2`)
    /// are not used.
    pub(crate) fn points(&self, crop: &RgbImage) -> Result<Vec<Point2>, String> {
        let side = LANDMARK_INPUT as usize;
        if crop.dimensions() != (LANDMARK_INPUT, LANDMARK_INPUT) {
            return Err("the face crop is not 256 × 256".to_string());
        }
        let data = input_values(crop);
        self.pool.with(|session| {
            let input = Tensor::from_array(([1usize, side, side, 3], data.into_boxed_slice()))
                .map_err(|e| e.to_string())?;
            let outputs = session
                .run(ort::inputs!["input_12" => input])
                .map_err(|e| e.to_string())?;
            let value = outputs
                .get("Identity")
                .ok_or_else(|| "the landmark model has no output Identity".to_string())?;
            let (_, values) = value
                .try_extract_tensor::<f32>()
                .map_err(|e| e.to_string())?;
            points_of(values)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn the_input_is_rgb_over_255_in_pixel_order() {
        let crop = RgbImage::from_fn(2, 1, |x, _| Rgb([255, 51 * x as u8, 0]));
        assert_eq!(input_values(&crop), [1.0, 0.0, 0.0, 1.0, 0.2, 0.0]);
    }

    #[test]
    fn points_take_x_and_y_of_each_triple() {
        let values: Vec<f32> = (0..3 * POINTS).map(|i| i as f32).collect();
        let points = points_of(&values).unwrap();
        assert_eq!(points.len(), POINTS);
        assert_eq!(points[1], Point2 { x: 3.0, y: 4.0 });
        assert!(points_of(&values[..30]).is_err());
    }
}
