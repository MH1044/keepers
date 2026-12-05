//! Ranking and the automatic cull (`docs/modules/05-ranking-and-auto-cull.md`): each scored
//! frame's components and composite, the rules that reject a frame, the group rule that keeps one
//! frame per burst, and the keep target, every decision with its reasons. The photographer's own
//! decisions live in the journal (`crate::journal`) and always win over the automatic flag.
//!
//! [`cull`] is a pure function of the features, groups, scenes and settings; [`shoot`] runs the
//! pipeline around it, stores the result in the shoot's `cull` table and builds the documents.

mod composite;
mod cull;
mod reasons;
mod rules;
mod settings;
pub mod shoot;

pub use composite::{
    Components, EXPOSURE_WEIGHT, EYES_WEIGHT, FOCUS_WEIGHT, FrameFeatures, components, composite,
    exposure_component, eyes_component, p90,
};
pub use cull::{AutoDecision, Flag, cull};
pub use reasons::{BetterBy, Reason};
pub use rules::{MOTION_ANISOTROPY, rule_reasons};
pub use settings::{
    CullSettings, FocusLevel, MAX_BURST_GAP_S, Mode, Per, SETTINGS_VERSION, SettingsError,
    parse_focus, parse_keep, parse_min,
};
pub use shoot::{
    CULL_SCHEMA, Change, CullError, CullFrame, CullSummary, CulledShoot, DECIDE_SCHEMA,
    PipelineOptions, SettingsOverrides, Stage, parse_settings_json, read_settings_file,
    resolve_settings, run_pipeline, settings_path,
};
