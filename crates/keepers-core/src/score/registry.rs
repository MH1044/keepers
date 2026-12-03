//! The scorer registry (Scope 6): each scorer has a name and a version, and its value is stored
//! per frame in the cache's `scores` table under that name, with that version. Changing what a
//! scorer computes means a new version, which recomputes it for every frame.

use image::RgbImage;
use serde::Serialize;

use super::exposure::exposure;
use super::luma::LumaF64;
use super::motion::motion;
use super::noise::noise;
use super::sharpness::sharpness;

/// A per-frame measurement. Scorers run in parallel on different frames, so they are `Sync`.
pub trait Scorer: Sync {
    /// The name its value is stored and printed under, for example `sharpness`.
    fn name(&self) -> &'static str;
    /// Its version: a stored value with another version is computed again.
    fn version(&self) -> u32;
    /// Its value for one frame: a JSON object of finite numbers. `luma` is the luma of `rgb`.
    fn score(&self, luma: &LumaF64, rgb: &RgbImage) -> serde_json::Value;
}

/// A value struct as a JSON object, fields in struct order.
fn to_json(value: &impl Serialize) -> serde_json::Value {
    serde_json::to_value(value).expect("a score of finite numbers serialises")
}

/// `sharpness@1`: [`sharpness`](super::sharpness()).
#[derive(Clone, Copy, Debug, Default)]
pub struct SharpnessScorer;

impl Scorer for SharpnessScorer {
    fn name(&self) -> &'static str {
        "sharpness"
    }
    fn version(&self) -> u32 {
        1
    }
    fn score(&self, luma: &LumaF64, _rgb: &RgbImage) -> serde_json::Value {
        to_json(&sharpness(luma))
    }
}

/// `motion@1`: [`motion`](super::motion()).
#[derive(Clone, Copy, Debug, Default)]
pub struct MotionScorer;

impl Scorer for MotionScorer {
    fn name(&self) -> &'static str {
        "motion"
    }
    fn version(&self) -> u32 {
        1
    }
    fn score(&self, luma: &LumaF64, _rgb: &RgbImage) -> serde_json::Value {
        to_json(&motion(luma))
    }
}

/// `exposure@1`: [`exposure`](super::exposure()).
#[derive(Clone, Copy, Debug, Default)]
pub struct ExposureScorer;

impl Scorer for ExposureScorer {
    fn name(&self) -> &'static str {
        "exposure"
    }
    fn version(&self) -> u32 {
        1
    }
    fn score(&self, _luma: &LumaF64, rgb: &RgbImage) -> serde_json::Value {
        to_json(&exposure(rgb))
    }
}

/// `noise@1`: [`noise`](super::noise()).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoiseScorer;

impl Scorer for NoiseScorer {
    fn name(&self) -> &'static str {
        "noise"
    }
    fn version(&self) -> u32 {
        1
    }
    fn score(&self, luma: &LumaF64, _rgb: &RgbImage) -> serde_json::Value {
        to_json(&noise(luma))
    }
}

/// The built-in scorers, in the order their values are printed: sharpness, motion, exposure,
/// noise.
pub fn builtin_scorers() -> Vec<&'static dyn Scorer> {
    vec![
        &SharpnessScorer,
        &MotionScorer,
        &ExposureScorer,
        &NoiseScorer,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn builtins_are_named_versioned_and_ordered() {
        let names: Vec<(&str, u32)> = builtin_scorers()
            .iter()
            .map(|s| (s.name(), s.version()))
            .collect();
        assert_eq!(
            names,
            [
                ("sharpness", 1),
                ("motion", 1),
                ("exposure", 1),
                ("noise", 1)
            ]
        );
    }

    #[test]
    fn values_are_objects_with_struct_field_order() {
        let rgb = RgbImage::from_fn(16, 12, |x, y| Rgb([(x * 15) as u8, (y * 20) as u8, 90]));
        let luma = LumaF64::from_rgb(&rgb);
        let expect = [
            ("sharpness", vec!["lap_var", "tile_max", "tenengrad"]),
            ("motion", vec!["anisotropy", "angle_deg"]),
            (
                "exposure",
                vec!["mean_luma", "clip_high_pct", "crush_low_pct", "flags"],
            ),
            ("noise", vec!["sigma"]),
        ];
        for (scorer, (name, keys)) in builtin_scorers().into_iter().zip(expect) {
            assert_eq!(scorer.name(), name);
            let value = scorer.score(&luma, &rgb);
            let object = value.as_object().expect("an object");
            let got: Vec<&str> = object.keys().map(String::as_str).collect();
            assert_eq!(got, keys, "{name}");
            // The text keeps the order too, so the stored row reads back in it.
            let text = serde_json::to_string(&value).unwrap();
            let back: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(serde_json::to_string(&back).unwrap(), text);
        }
        let s = SharpnessScorer.score(&luma, &rgb);
        assert_eq!(s, serde_json::to_value(sharpness(&luma)).unwrap());
    }
}
