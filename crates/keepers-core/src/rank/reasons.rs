//! Reasons (Scope 6): every automatic decision carries at least one, with a stable code, a text
//! for a person and the numbers behind it. A reason serialises flat:
//! `{"code","text", then its extra fields in the order of the spec's table}`.

use serde::de::{self, Deserializer, MapAccess, Visitor};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// One reason for an automatic decision.
#[derive(Clone, Debug, PartialEq)]
pub struct Reason {
    /// The stable code, for example `out_of_focus`.
    pub code: String,
    /// The text a person reads.
    pub text: String,
    /// The numbers and names behind it, in the order they are printed.
    pub extra: Map<String, Value>,
}

/// Which component a group's best frame leads by. Serialised in snake_case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BetterBy {
    /// The best frame is sharper.
    Focus,
    /// The best frame has more open eyes.
    Eyes,
    /// The best frame is better exposed.
    Exposure,
    /// No component leads: the best frame is earlier with the same score.
    Order,
}

impl BetterBy {
    /// The name used in JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            BetterBy::Focus => "focus",
            BetterBy::Eyes => "eyes",
            BetterBy::Exposure => "exposure",
            BetterBy::Order => "order",
        }
    }

    /// The text of the `not_best_in_group` reason.
    pub fn text(self) -> &'static str {
        match self {
            BetterBy::Focus => "a sharper frame of this burst was kept",
            BetterBy::Eyes => "a frame with open eyes in this burst was kept",
            BetterBy::Exposure => "a better-exposed frame of this burst was kept",
            BetterBy::Order => "an earlier frame of this burst with the same score was kept",
        }
    }
}

/// A non-negative percentage rounded to a whole number, halves up.
fn whole_percent(pct: f64) -> String {
    format!("{}", pct.max(0.0).round() as u64)
}

impl Reason {
    /// A reason without extra fields.
    pub fn new(code: &str, text: impl Into<String>) -> Reason {
        Reason {
            code: code.to_string(),
            text: text.into(),
            extra: Map::new(),
        }
    }

    /// The reason with one more extra field, after the others.
    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Reason {
        self.extra.insert(key.to_string(), value.into());
        self
    }

    /// `motion_blur`: "motion blur", with the blur direction.
    pub fn motion_blur(angle_deg: f64) -> Reason {
        Reason::new("motion_blur", "motion blur").with("angle_deg", angle_deg)
    }

    /// `out_of_focus`: "out of focus", with the focus and the threshold `T`.
    pub fn out_of_focus(focus: f64, threshold: f64) -> Reason {
        Reason::new("out_of_focus", "out of focus")
            .with("focus", focus)
            .with("threshold", threshold)
    }

    /// `subject_out_of_focus`: "face out of focus", with the face focus and the threshold `T`.
    pub fn subject_out_of_focus(face_focus: f64, threshold: f64) -> Reason {
        Reason::new("subject_out_of_focus", "face out of focus")
            .with("face_focus", face_focus)
            .with("threshold", threshold)
    }

    /// `eyes_closed`: "eyes closed: 2 of 3 faces" ("eyes closed: 1 of 1 face"); `faces` counts
    /// the faces whose eyes were judged open or closed.
    pub fn eyes_closed(closed: u32, faces: u32) -> Reason {
        let noun = if faces == 1 { "face" } else { "faces" };
        Reason::new(
            "eyes_closed",
            format!("eyes closed: {closed} of {faces} {noun}"),
        )
        .with("closed", closed)
        .with("faces", faces)
    }

    /// `overexposed`: "overexposed: 7% clipped highlights".
    pub fn overexposed(clip_high_pct: f64) -> Reason {
        Reason::new(
            "overexposed",
            format!(
                "overexposed: {}% clipped highlights",
                whole_percent(clip_high_pct)
            ),
        )
        .with("clip_high_pct", clip_high_pct)
    }

    /// `underexposed`: "underexposed: 25% crushed shadows".
    pub fn underexposed(crush_low_pct: f64) -> Reason {
        Reason::new(
            "underexposed",
            format!(
                "underexposed: {}% crushed shadows",
                whole_percent(crush_low_pct)
            ),
        )
        .with("crush_low_pct", crush_low_pct)
    }

    /// `not_best_in_group`: why another member of the group was kept.
    pub fn not_best_in_group(group: &str, best: u32, better_by: BetterBy) -> Reason {
        Reason::new("not_best_in_group", better_by.text())
            .with("group", group)
            .with("best", best)
            .with("better_by", better_by.as_str())
    }

    /// `best_in_group`: "best of a burst of 4"; `size` counts every member.
    pub fn best_in_group(group: &str, size: u32) -> Reason {
        Reason::new("best_in_group", format!("best of a burst of {size}"))
            .with("group", group)
            .with("size", size)
    }

    /// `top_percent`: "in the top 30% of this scene" (or "of the shoot").
    pub fn top_percent(percent: u32, per_shoot: bool, rank: u32, of: u32) -> Reason {
        let scope = if per_shoot { "the shoot" } else { "this scene" };
        Reason::new("top_percent", format!("in the top {percent}% of {scope}"))
            .with("percent", percent)
            .with("rank", rank)
            .with("of", of)
    }

    /// `below_keep_target`: "below the keep target".
    pub fn below_keep_target(rank: u32, of: u32) -> Reason {
        Reason::new("below_keep_target", "below the keep target")
            .with("rank", rank)
            .with("of", of)
    }

    /// `above_threshold`: "score 0.61 is above the threshold 0.60".
    pub fn above_threshold(composite: f64, threshold: f64) -> Reason {
        Reason::new(
            "above_threshold",
            format!("score {composite:.2} is above the threshold {threshold:.2}"),
        )
        .with("composite", composite)
        .with("threshold", threshold)
    }

    /// `below_threshold`: "score 0.59 is below the threshold 0.60".
    pub fn below_threshold(composite: f64, threshold: f64) -> Reason {
        Reason::new(
            "below_threshold",
            format!("score {composite:.2} is below the threshold {threshold:.2}"),
        )
        .with("composite", composite)
        .with("threshold", threshold)
    }

    /// `not_analysed`: "could not be analysed", for a frame without scores.
    pub fn not_analysed() -> Reason {
        Reason::new("not_analysed", "could not be analysed")
    }
}

impl Serialize for Reason {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2 + self.extra.len()))?;
        map.serialize_entry("code", &self.code)?;
        map.serialize_entry("text", &self.text)?;
        for (key, value) in &self.extra {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

struct ReasonVisitor;

impl<'de> Visitor<'de> for ReasonVisitor {
    type Value = Reason;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a reason object with code and text")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Reason, A::Error> {
        let mut code = None;
        let mut text = None;
        let mut extra = Map::new();
        while let Some(key) = access.next_key::<String>()? {
            match key.as_str() {
                "code" => code = Some(access.next_value::<String>()?),
                "text" => text = Some(access.next_value::<String>()?),
                _ => {
                    let value = access.next_value::<Value>()?;
                    extra.insert(key, value);
                }
            }
        }
        Ok(Reason {
            code: code.ok_or_else(|| de::Error::missing_field("code"))?,
            text: text.ok_or_else(|| de::Error::missing_field("text"))?,
            extra,
        })
    }
}

impl<'de> Deserialize<'de> for Reason {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Reason, D::Error> {
        deserializer.deserialize_map(ReasonVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_serialise_flat_in_table_order() {
        let r = Reason::not_best_in_group("g0001", 1, BetterBy::Focus);
        let json = serde_json::to_string(&r).unwrap();
        assert_eq!(
            json,
            r#"{"code":"not_best_in_group","text":"a sharper frame of this burst was kept","group":"g0001","best":1,"better_by":"focus"}"#
        );
        let back: Reason = serde_json::from_str(&json).unwrap();
        assert_eq!(back, r);
        assert_eq!(
            serde_json::to_string(&Reason::not_analysed()).unwrap(),
            r#"{"code":"not_analysed","text":"could not be analysed"}"#
        );
        assert_eq!(
            serde_json::to_string(&Reason::top_percent(30, false, 2, 9)).unwrap(),
            r#"{"code":"top_percent","text":"in the top 30% of this scene","percent":30,"rank":2,"of":9}"#
        );
        assert!(serde_json::from_str::<Reason>(r#"{"code":"x"}"#).is_err());
    }

    #[test]
    fn texts_follow_the_table() {
        assert_eq!(Reason::eyes_closed(1, 1).text, "eyes closed: 1 of 1 face");
        assert_eq!(Reason::eyes_closed(2, 3).text, "eyes closed: 2 of 3 faces");
        assert_eq!(
            Reason::overexposed(7.5).text,
            "overexposed: 8% clipped highlights"
        );
        assert_eq!(
            Reason::underexposed(24.4).text,
            "underexposed: 24% crushed shadows"
        );
        assert_eq!(
            Reason::best_in_group("g0002", 3).text,
            "best of a burst of 3"
        );
        assert_eq!(
            Reason::top_percent(25, true, 1, 4).text,
            "in the top 25% of the shoot"
        );
        assert_eq!(
            Reason::above_threshold(0.61, 0.6).text,
            "score 0.61 is above the threshold 0.60"
        );
        assert_eq!(
            Reason::below_threshold(0.59, 0.6).text,
            "score 0.59 is below the threshold 0.60"
        );
        for (b, text) in [
            (
                BetterBy::Eyes,
                "a frame with open eyes in this burst was kept",
            ),
            (
                BetterBy::Exposure,
                "a better-exposed frame of this burst was kept",
            ),
            (
                BetterBy::Order,
                "an earlier frame of this burst with the same score was kept",
            ),
        ] {
            assert_eq!(Reason::not_best_in_group("g", 0, b).text, text);
        }
    }
}
