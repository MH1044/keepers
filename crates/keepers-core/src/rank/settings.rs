//! Cull settings (Scope 7): the few plain settings that steer the automatic cull, their defaults,
//! their validation messages and the settings hash that identifies them.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::group::{GroupSettings, Strictness};

/// The settings format version this build writes and reads.
pub const SETTINGS_VERSION: u32 = 1;
/// The longest burst gap the settings take, in seconds.
pub const MAX_BURST_GAP_S: f64 = 60.0;

/// How the picks are chosen. Serialised as `keep_percent` or `threshold`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// The best `keep_percent` of each scene (or of the shoot).
    #[default]
    KeepPercent,
    /// Every candidate whose composite reaches `min_composite`.
    Threshold,
}

impl Mode {
    /// The name used in JSON and in the settings hash.
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::KeepPercent => "keep_percent",
            Mode::Threshold => "threshold",
        }
    }
}

/// What the keep target counts over. Serialised as `scene` or `shoot`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Per {
    /// Each scene keeps its own share.
    #[default]
    Scene,
    /// The whole shoot keeps one share.
    Shoot,
}

impl Per {
    /// The name used in JSON and in the settings hash.
    pub fn as_str(self) -> &'static str {
        match self {
            Per::Scene => "scene",
            Per::Shoot => "shoot",
        }
    }
}

/// How sharp a frame must be. Serialised as `lenient`, `normal` or `strict`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusLevel {
    /// Out of focus below 0.25, motion blur below 0.45.
    Lenient,
    /// Out of focus below 0.40, motion blur below 0.60.
    #[default]
    Normal,
    /// Out of focus below 0.55, motion blur below 0.75.
    Strict,
}

impl FocusLevel {
    /// The name used in JSON and in the settings hash.
    pub fn as_str(self) -> &'static str {
        match self {
            FocusLevel::Lenient => "lenient",
            FocusLevel::Normal => "normal",
            FocusLevel::Strict => "strict",
        }
    }

    /// `T`: a frame whose focus (or face focus) is below this is out of focus.
    pub fn threshold(self) -> f64 {
        match self {
            FocusLevel::Lenient => 0.25,
            FocusLevel::Normal => 0.40,
            FocusLevel::Strict => 0.55,
        }
    }

    /// `M`: a strongly directional frame whose focus is below this has motion blur.
    pub fn motion_threshold(self) -> f64 {
        match self {
            FocusLevel::Lenient => 0.45,
            FocusLevel::Normal => 0.60,
            FocusLevel::Strict => 0.75,
        }
    }
}

/// The cull settings (`docs/ARCHITECTURE.md` §4), serialised in this field order. `strictness`
/// and `burst_gap_s` are the grouping settings; `style` is read by style learning (module 10).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CullSettings {
    /// Always [`SETTINGS_VERSION`].
    pub version: u32,
    /// How the picks are chosen.
    pub mode: Mode,
    /// The share of each scene (or of the shoot) to pick, 1 to 100.
    pub keep_percent: u32,
    /// In threshold mode, the smallest composite that is a pick, 0 to 1.
    pub min_composite: f64,
    /// What the keep target counts over.
    pub per: Per,
    /// Keep only the best frame of each burst or near-duplicate group.
    pub one_per_group: bool,
    /// Reject frames with closed eyes.
    pub reject_closed_eyes: bool,
    /// How sharp a frame must be.
    pub focus: FocusLevel,
    /// Reject frames `exposure@1` flags as over- or underexposed.
    pub reject_exposure: bool,
    /// How alike frames must be to share a group.
    pub strictness: Strictness,
    /// Neighbouring frames at most this many seconds apart are a burst, 0 to 60.
    pub burst_gap_s: f64,
    /// Whether the learned style adjusts the composite (module 10).
    pub style: bool,
}

impl Default for CullSettings {
    fn default() -> Self {
        CullSettings {
            version: SETTINGS_VERSION,
            mode: Mode::KeepPercent,
            keep_percent: 30,
            min_composite: 0.6,
            per: Per::Scene,
            one_per_group: true,
            reject_closed_eyes: true,
            focus: FocusLevel::Normal,
            reject_exposure: false,
            strictness: Strictness::Normal,
            burst_gap_s: 2.0,
            style: false,
        }
    }
}

impl CullSettings {
    /// The canonical JSON: keys sorted, no spaces, numbers as `serde_json` writes them. The map
    /// is sorted explicitly: the core's `serde_json` keeps insertion order in its own objects.
    pub fn canonical_json(&self) -> String {
        let value = serde_json::to_value(self).expect("cull settings serialise");
        let sorted: BTreeMap<String, serde_json::Value> = match value {
            serde_json::Value::Object(map) => map.into_iter().collect(),
            _ => BTreeMap::new(),
        };
        serde_json::to_string(&sorted).expect("cull settings serialise")
    }

    /// The first 16 hex digits of SHA-256 over [`CullSettings::canonical_json`]; the defaults
    /// give `689dbfbc94876b60`.
    pub fn settings_hash(&self) -> String {
        Sha256::digest(self.canonical_json().as_bytes())[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Checks every value against its range: `keep_percent` 1 to 100, `min_composite` 0 to 1,
    /// `burst_gap_s` 0 to 60 and `version` 1.
    pub fn validate(&self) -> Result<(), SettingsError> {
        if self.version != SETTINGS_VERSION {
            return Err(SettingsError::Invalid(format!(
                "version must be {SETTINGS_VERSION} (got {})",
                self.version
            )));
        }
        if !(1..=100).contains(&self.keep_percent) {
            return Err(SettingsError::Keep(self.keep_percent.to_string()));
        }
        if !self.min_composite.is_finite() || !(0.0..=1.0).contains(&self.min_composite) {
            return Err(SettingsError::Min(self.min_composite.to_string()));
        }
        if !self.burst_gap_s.is_finite() || !(0.0..=MAX_BURST_GAP_S).contains(&self.burst_gap_s) {
            return Err(SettingsError::Invalid(format!(
                "burst_gap_s must be within 0 to 60 (got {})",
                self.burst_gap_s
            )));
        }
        Ok(())
    }

    /// The settings grouping runs with (the largest group stays at its default).
    pub fn group_settings(&self) -> GroupSettings {
        GroupSettings {
            strictness: self.strictness,
            burst_gap_s: self.burst_gap_s,
            ..GroupSettings::default()
        }
    }

    /// The same settings with `-0` numbers written as `0`, so equal settings hash equally.
    pub(crate) fn normalised(mut self) -> CullSettings {
        if self.min_composite == 0.0 {
            self.min_composite = 0.0;
        }
        if self.burst_gap_s == 0.0 {
            self.burst_gap_s = 0.0;
        }
        self
    }
}

/// A setting out of range. Display is the message a person reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsError {
    /// `--keep` (or `keep_percent`) is not a whole number from 1 to 100; the text given.
    Keep(String),
    /// `--min` (or `min_composite`) is not a number from 0 to 1; the text given.
    Min(String),
    /// `--focus` is not `lenient`, `normal` or `strict`; the text given.
    Focus(String),
    /// `settings.json` cannot be read as settings; what is wrong with it.
    Invalid(String),
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SettingsError::Keep(v) => write!(f, "keep must be between 1 and 100 (got {v})"),
            SettingsError::Min(v) => write!(f, "min must be between 0 and 1 (got {v})"),
            SettingsError::Focus(v) => {
                write!(
                    f,
                    "unknown focus setting '{v}' (use lenient, normal or strict)"
                )
            }
            SettingsError::Invalid(detail) => write!(f, "settings.json is not valid: {detail}"),
        }
    }
}

impl std::error::Error for SettingsError {}

/// `--keep`: a whole number from 1 to 100.
pub fn parse_keep(text: &str) -> Result<u32, SettingsError> {
    // Decimal digits only: `parse` would also take a leading `+`.
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SettingsError::Keep(text.to_string()));
    }
    match text.parse::<u32>() {
        Ok(v) if (1..=100).contains(&v) => Ok(v),
        _ => Err(SettingsError::Keep(text.to_string())),
    }
}

/// `--min`: a number from 0 to 1. `-0` becomes 0, so it hashes as 0 does.
pub fn parse_min(text: &str) -> Result<f64, SettingsError> {
    match text.parse::<f64>() {
        Ok(v) if v.is_finite() && (0.0..=1.0).contains(&v) => Ok(if v == 0.0 { 0.0 } else { v }),
        _ => Err(SettingsError::Min(text.to_string())),
    }
}

/// `--focus`: `lenient`, `normal` or `strict`.
pub fn parse_focus(text: &str) -> Result<FocusLevel, SettingsError> {
    [FocusLevel::Lenient, FocusLevel::Normal, FocusLevel::Strict]
        .into_iter()
        .find(|level| level.as_str() == text)
        .ok_or_else(|| SettingsError::Focus(text.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_and_their_hash_are_fixed() {
        let defaults = CullSettings::default();
        assert_eq!(
            defaults.canonical_json(),
            r#"{"burst_gap_s":2.0,"focus":"normal","keep_percent":30,"min_composite":0.6,"mode":"keep_percent","one_per_group":true,"per":"scene","reject_closed_eyes":true,"reject_exposure":false,"strictness":"normal","style":false,"version":1}"#
        );
        assert_eq!(defaults.settings_hash(), "689dbfbc94876b60");
        assert_eq!(
            serde_json::to_string(&defaults).unwrap(),
            r#"{"version":1,"mode":"keep_percent","keep_percent":30,"min_composite":0.6,"per":"scene","one_per_group":true,"reject_closed_eyes":true,"focus":"normal","reject_exposure":false,"strictness":"normal","burst_gap_s":2.0,"style":false}"#
        );
        assert!(defaults.validate().is_ok());
    }

    #[test]
    fn every_field_changes_the_hash() {
        let d = CullSettings::default();
        let changed = [
            CullSettings {
                version: 2,
                ..d.clone()
            },
            CullSettings {
                mode: Mode::Threshold,
                ..d.clone()
            },
            CullSettings {
                keep_percent: 31,
                ..d.clone()
            },
            CullSettings {
                min_composite: 0.5,
                ..d.clone()
            },
            CullSettings {
                per: Per::Shoot,
                ..d.clone()
            },
            CullSettings {
                one_per_group: false,
                ..d.clone()
            },
            CullSettings {
                reject_closed_eyes: false,
                ..d.clone()
            },
            CullSettings {
                focus: FocusLevel::Strict,
                ..d.clone()
            },
            CullSettings {
                reject_exposure: true,
                ..d.clone()
            },
            CullSettings {
                strictness: Strictness::Loose,
                ..d.clone()
            },
            CullSettings {
                burst_gap_s: 2.5,
                ..d.clone()
            },
            CullSettings {
                style: true,
                ..d.clone()
            },
        ];
        let hashes: Vec<String> = changed.iter().map(CullSettings::settings_hash).collect();
        for (k, h) in hashes.iter().enumerate() {
            assert_eq!(h.len(), 16);
            assert_ne!(h, "689dbfbc94876b60", "field {k}");
            assert!(hashes[..k].iter().all(|o| o != h), "field {k}");
        }
    }

    #[test]
    fn validation_messages_name_the_text_given() {
        assert_eq!(parse_keep("30"), Ok(30));
        assert_eq!(parse_keep("100"), Ok(100));
        for bad in ["0", "101", "-5", "+30", "abc", "", "30.5", " 30"] {
            let err = parse_keep(bad).unwrap_err();
            assert_eq!(
                err.to_string(),
                format!("keep must be between 1 and 100 (got {bad})")
            );
        }
        assert_eq!(parse_min("0.6"), Ok(0.6));
        assert_eq!(parse_min("1"), Ok(1.0));
        let zero = parse_min("-0").unwrap();
        assert!(zero == 0.0 && zero.is_sign_positive());
        for bad in ["1.5", "-0.1", "NaN", "inf", "x"] {
            assert_eq!(
                parse_min(bad).unwrap_err().to_string(),
                format!("min must be between 0 and 1 (got {bad})")
            );
        }
        assert_eq!(parse_focus("lenient"), Ok(FocusLevel::Lenient));
        assert_eq!(parse_focus("strict"), Ok(FocusLevel::Strict));
        assert_eq!(
            parse_focus("blurry").unwrap_err().to_string(),
            "unknown focus setting 'blurry' (use lenient, normal or strict)"
        );
        assert_eq!(
            SettingsError::Invalid("expected a JSON object".into()).to_string(),
            "settings.json is not valid: expected a JSON object"
        );
    }

    #[test]
    fn validate_checks_every_range() {
        let d = CullSettings::default();
        assert_eq!(
            CullSettings {
                keep_percent: 0,
                ..d.clone()
            }
            .validate(),
            Err(SettingsError::Keep("0".into()))
        );
        assert_eq!(
            CullSettings {
                min_composite: 1.5,
                ..d.clone()
            }
            .validate(),
            Err(SettingsError::Min("1.5".into()))
        );
        assert!(matches!(
            CullSettings {
                burst_gap_s: 61.0,
                ..d.clone()
            }
            .validate(),
            Err(SettingsError::Invalid(_))
        ));
        assert!(matches!(
            CullSettings {
                version: 2,
                ..d.clone()
            }
            .validate(),
            Err(SettingsError::Invalid(_))
        ));
        let g = d.group_settings();
        assert_eq!(
            (g.strictness, g.burst_gap_s, g.max_group),
            (Strictness::Normal, 2.0, 40)
        );
    }

    #[test]
    fn levels_and_names() {
        assert_eq!(
            [FocusLevel::Lenient, FocusLevel::Normal, FocusLevel::Strict]
                .map(FocusLevel::threshold),
            [0.25, 0.40, 0.55]
        );
        assert_eq!(
            [FocusLevel::Lenient, FocusLevel::Normal, FocusLevel::Strict]
                .map(FocusLevel::motion_threshold),
            [0.45, 0.60, 0.75]
        );
        assert_eq!(serde_json::to_value(Mode::Threshold).unwrap(), "threshold");
        assert_eq!(serde_json::to_value(Per::Shoot).unwrap(), "shoot");
        assert_eq!(
            serde_json::to_value(FocusLevel::Lenient).unwrap(),
            "lenient"
        );
        let back: CullSettings =
            serde_json::from_str(&serde_json::to_string(&CullSettings::default()).unwrap())
                .unwrap();
        assert_eq!(back, CullSettings::default());
    }
}
