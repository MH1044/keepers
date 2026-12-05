//! Rules (Scope 3): the faults that reject a frame whatever its rank, each with its reason, in
//! the order of the reasons table. Every rule that fires is listed.

use super::composite::{Components, FrameFeatures};
use super::reasons::Reason;
use super::settings::CullSettings;
use crate::score::ExposureFlag;

/// Anisotropy at or above this makes a soft frame motion-blurred rather than out of focus.
pub const MOTION_ANISOTROPY: f64 = 3.0;

/// The number of faces with closed eyes; 0 when the faces were not checked.
pub(crate) fn closed_faces(f: &FrameFeatures) -> u32 {
    f.faces.as_ref().map_or(0, |v| v.closed)
}

/// The rule reasons of one frame. `eyes_exempt` is set for a member of a group in which every
/// member has closed eyes: rejecting them all would leave the burst without a frame.
pub fn rule_reasons(
    f: &FrameFeatures,
    c: &Components,
    s: &CullSettings,
    eyes_exempt: bool,
) -> Vec<Reason> {
    let t = s.focus.threshold();
    let m = s.focus.motion_threshold();
    let mut out = Vec::new();
    if f.anisotropy >= MOTION_ANISOTROPY && c.focus < m {
        out.push(Reason::motion_blur(f.angle_deg));
    } else if c.focus < t {
        out.push(Reason::out_of_focus(c.focus, t));
    }
    if let Some(face_focus) = c.face_focus
        && face_focus < t
        && c.focus >= t
    {
        out.push(Reason::subject_out_of_focus(face_focus, t));
    }
    let closed = closed_faces(f);
    if s.reject_closed_eyes && closed >= 1 && !eyes_exempt {
        let judged = f.faces.as_ref().map_or(0, |v| v.judged);
        out.push(Reason::eyes_closed(closed, judged));
    }
    if s.reject_exposure {
        if f.exposure.flags.contains(&ExposureFlag::Overexposed) {
            out.push(Reason::overexposed(f.exposure.clip_high_pct));
        }
        if f.exposure.flags.contains(&ExposureFlag::Underexposed) {
            out.push(Reason::underexposed(f.exposure.crush_low_pct));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::faces::FacesValue;
    use crate::rank::settings::FocusLevel;
    use crate::score::Exposure;

    fn features(
        anisotropy: f64,
        flags: Vec<ExposureFlag>,
        faces: Option<FacesValue>,
    ) -> FrameFeatures {
        FrameFeatures {
            index: 0,
            tile_max: 1.0,
            anisotropy,
            angle_deg: 45.0,
            exposure: Exposure {
                mean_luma: 0.5,
                clip_high_pct: 12.5,
                crush_low_pct: 30.0,
                flags,
            },
            faces,
        }
    }

    fn comps(focus: f64, face_focus: Option<f64>) -> Components {
        Components {
            focus,
            exposure: 1.0,
            eyes: 1.0,
            face_focus,
        }
    }

    fn codes(r: &[Reason]) -> Vec<&str> {
        r.iter().map(|r| r.code.as_str()).collect()
    }

    #[test]
    fn focus_rules_depend_on_the_level() {
        let normal = CullSettings::default();
        let lenient = CullSettings {
            focus: FocusLevel::Lenient,
            ..CullSettings::default()
        };
        let f = features(1.0, Vec::new(), None);
        let r = rule_reasons(&f, &comps(0.39, None), &normal, false);
        assert_eq!(codes(&r), ["out_of_focus"]);
        assert_eq!(r[0].extra["threshold"], 0.4);
        assert!(rule_reasons(&f, &comps(0.39, None), &lenient, false).is_empty());
        let moving = features(4.0, Vec::new(), None);
        let r = rule_reasons(&moving, &comps(0.5, None), &normal, false);
        assert_eq!(codes(&r), ["motion_blur"]);
        assert_eq!(r[0].extra["angle_deg"], 45.0);
        assert!(rule_reasons(&moving, &comps(0.65, None), &normal, false).is_empty());
        let r = rule_reasons(&f, &comps(0.7, Some(0.3)), &normal, false);
        assert_eq!(codes(&r), ["subject_out_of_focus"]);
        // A soft frame is out of focus, not a soft subject.
        let r = rule_reasons(&f, &comps(0.3, Some(0.3)), &normal, false);
        assert_eq!(codes(&r), ["out_of_focus"]);
    }

    #[test]
    fn eyes_and_exposure_rules() {
        let closed = FacesValue {
            checked: true,
            count: 3,
            judged: 3,
            closed: 2,
            uncertain: 0,
            too_small: 0,
            max_face_sharpness: None,
        };
        let d = CullSettings::default();
        let f = features(
            1.0,
            vec![ExposureFlag::Overexposed, ExposureFlag::Underexposed],
            Some(closed),
        );
        let r = rule_reasons(&f, &comps(1.0, None), &d, false);
        assert_eq!(codes(&r), ["eyes_closed"]);
        assert_eq!(r[0].text, "eyes closed: 2 of 3 faces");
        assert!(rule_reasons(&f, &comps(1.0, None), &d, true).is_empty());
        let strict = CullSettings {
            reject_exposure: true,
            reject_closed_eyes: false,
            ..d
        };
        let r = rule_reasons(&f, &comps(1.0, None), &strict, false);
        assert_eq!(codes(&r), ["overexposed", "underexposed"]);
        assert_eq!(r[0].text, "overexposed: 13% clipped highlights");
        assert_eq!(r[1].text, "underexposed: 30% crushed shadows");
    }
}
