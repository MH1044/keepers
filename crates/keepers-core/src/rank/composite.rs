//! Components and the composite (Scopes 1 and 2): focus, exposure, eyes and face focus of every
//! scored frame, each in [0, 1], and their weighted sum. Focus is relative to the shoot: a frame
//! as sharp as the 90th percentile of the shoot (nearest rank) scores 1.

use serde::{Deserialize, Serialize};

use crate::faces::FacesValue;
use crate::score::Exposure;

/// The weight of focus in the composite.
pub const FOCUS_WEIGHT: f64 = 0.5;
/// The weight of exposure in the composite.
pub const EXPOSURE_WEIGHT: f64 = 0.2;
/// The weight of eyes in the composite.
pub const EYES_WEIGHT: f64 = 0.3;
/// The smallest P90 a ratio divides by.
const MIN_P90: f64 = 1e-9;

/// What the cull reads of one scored frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameFeatures {
    /// The frame's index in the shoot.
    pub index: u32,
    /// `sharpness@1` `tile_max`.
    pub tile_max: f64,
    /// `motion@1` `anisotropy`.
    pub anisotropy: f64,
    /// `motion@1` `angle_deg`.
    pub angle_deg: f64,
    /// `exposure@1`.
    pub exposure: Exposure,
    /// `faces@1`; `None` when the faces were not checked.
    pub faces: Option<FacesValue>,
}

/// A frame's components, each in [0, 1]. Serialised as `{"focus","exposure","eyes","face_focus"}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Components {
    /// `min(1, tile_max / P90(tile_max))`.
    pub focus: f64,
    /// 1 less the clipped and crushed shares and the distance of the mean from mid-grey.
    pub exposure: f64,
    /// The share of open eyes among the faces assessed; 1 without any.
    pub eyes: f64,
    /// `min(1, max_face_sharpness / P90)`; `None` without a judged, measured face.
    pub face_focus: Option<f64>,
}

/// The nearest-rank 90th percentile: the value at 1-based rank `(9n + 9) / 10` (⌈0.9 n⌉) of the
/// ascending sort; `None` for no values.
pub fn p90(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    // (9n + 9) / 10 in integers, which is ⌈0.9 n⌉.
    let rank = (9 * sorted.len()).div_ceil(10);
    Some(sorted[rank - 1])
}

/// `min(1, value / max(p90, 1e-9))`.
fn relative(value: f64, p90: f64) -> f64 {
    (value / p90.max(MIN_P90)).min(1.0)
}

/// `clamp(1 − clip_high_pct/10 − crush_low_pct/40 − max(0, |mean_luma − 0.45| − 0.25), 0, 1)`.
pub fn exposure_component(e: &Exposure) -> f64 {
    let off_grey = ((e.mean_luma - 0.45).abs() - 0.25).max(0.0);
    (1.0 - e.clip_high_pct / 10.0 - e.crush_low_pct / 40.0 - off_grey).clamp(0.0, 1.0)
}

/// 1 when the faces were not checked or none was assessed, else `(open + 0.5 × uncertain) /
/// (judged + uncertain)` with `open = judged − closed`.
pub fn eyes_component(faces: Option<&FacesValue>) -> f64 {
    let Some(v) = faces else {
        return 1.0;
    };
    let open = v.judged.saturating_sub(v.closed);
    let assessed = v.judged + v.uncertain;
    if assessed == 0 {
        return 1.0;
    }
    (f64::from(open) + 0.5 * f64::from(v.uncertain)) / f64::from(assessed)
}

/// Whether a frame's face focus is defined: at least one judged face and a measured sharpness.
fn face_sharpness(f: &FrameFeatures) -> Option<f64> {
    f.faces
        .as_ref()
        .filter(|v| v.judged >= 1)
        .and_then(|v| v.max_face_sharpness)
}

/// The components of every frame, in input order. Both percentiles are taken over these frames.
pub fn components(frames: &[FrameFeatures]) -> Vec<Components> {
    let tile_max: Vec<f64> = frames.iter().map(|f| f.tile_max).collect();
    let focus_p90 = p90(&tile_max).unwrap_or(0.0);
    let faces: Vec<f64> = frames.iter().filter_map(face_sharpness).collect();
    let face_p90 = p90(&faces).unwrap_or(0.0);
    frames
        .iter()
        .map(|f| Components {
            focus: relative(f.tile_max, focus_p90),
            exposure: exposure_component(&f.exposure),
            eyes: eyes_component(f.faces.as_ref()),
            face_focus: face_sharpness(f).map(|s| relative(s, face_p90)),
        })
        .collect()
}

/// `0.5 × focus + 0.2 × exposure + 0.3 × eyes`.
pub fn composite(c: &Components) -> f64 {
    FOCUS_WEIGHT * c.focus + EXPOSURE_WEIGHT * c.exposure + EYES_WEIGHT * c.eyes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exposure(mean: f64, clip: f64, crush: f64) -> Exposure {
        Exposure {
            mean_luma: mean,
            clip_high_pct: clip,
            crush_low_pct: crush,
            flags: Vec::new(),
        }
    }

    fn faces(judged: u32, closed: u32, uncertain: u32, sharp: Option<f64>) -> FacesValue {
        FacesValue {
            checked: true,
            count: judged + uncertain,
            judged,
            closed,
            uncertain,
            too_small: 0,
            max_face_sharpness: sharp,
        }
    }

    fn frame(index: u32, tile_max: f64) -> FrameFeatures {
        FrameFeatures {
            index,
            tile_max,
            anisotropy: 1.0,
            angle_deg: 90.0,
            exposure: exposure(0.45, 0.0, 0.0),
            faces: None,
        }
    }

    #[test]
    fn p90_is_the_nearest_rank() {
        let ten: Vec<f64> = (1..=10).map(f64::from).collect();
        assert_eq!(p90(&ten), Some(9.0));
        assert_eq!(p90(&[3.0]), Some(3.0));
        assert_eq!(p90(&[]), None);
        // ⌈0.9 × 11⌉ = 10.
        let eleven: Vec<f64> = (1..=11).rev().map(f64::from).collect();
        assert_eq!(p90(&eleven), Some(10.0));
    }

    #[test]
    fn focus_is_relative_to_the_shoot() {
        let frames: Vec<FrameFeatures> = (1..=10).map(|i| frame(i, f64::from(i))).collect();
        let c = components(&frames);
        for (i, comp) in c.iter().enumerate().take(9) {
            assert_eq!(comp.focus, (i as f64 + 1.0) / 9.0);
        }
        assert_eq!(c[9].focus, 1.0);
        assert!(c.iter().all(|c| c.face_focus.is_none() && c.eyes == 1.0));
    }

    #[test]
    fn exposure_and_eyes_follow_their_formulas() {
        assert_eq!(exposure_component(&exposure(0.45, 5.0, 20.0)), 0.0);
        assert!((exposure_component(&exposure(0.80, 0.0, 0.0)) - 0.90).abs() < 1e-12);
        assert_eq!(exposure_component(&exposure(0.45, 0.0, 0.0)), 1.0);
        assert_eq!(eyes_component(None), 1.0);
        assert_eq!(eyes_component(Some(&faces(1, 0, 1, None))), 0.75);
        assert_eq!(eyes_component(Some(&faces(0, 0, 0, None))), 1.0);
        assert_eq!(eyes_component(Some(&faces(3, 2, 0, None))), 1.0 / 3.0);
    }

    #[test]
    fn face_focus_needs_a_judged_measured_face() {
        let mut frames: Vec<FrameFeatures> = (0..3).map(|i| frame(i, 1.0)).collect();
        frames[0].faces = Some(faces(1, 0, 0, Some(50.0)));
        frames[1].faces = Some(faces(1, 0, 0, Some(100.0)));
        frames[2].faces = Some(faces(0, 0, 1, Some(500.0)));
        let c = components(&frames);
        assert_eq!(c[0].face_focus, Some(0.5));
        assert_eq!(c[1].face_focus, Some(1.0));
        assert_eq!(c[2].face_focus, None);
    }

    #[test]
    fn the_composite_weighs_the_components() {
        let c = Components {
            focus: 0.8,
            exposure: 1.0,
            eyes: 0.5,
            face_focus: None,
        };
        assert!((composite(&c) - 0.75).abs() < 1e-12);
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"focus":0.8,"exposure":1.0,"eyes":0.5,"face_focus":null}"#
        );
    }
}
