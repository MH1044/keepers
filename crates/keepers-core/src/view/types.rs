//! The values the app's commands return and take, with the JSON field names of
//! `docs/modules/06-culling-ui.md` ("Result types"). Every key is always present: a missing value
//! is `null`, never an absent key, so the window's types can mirror these one for one.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::error::ApiError;
use crate::export::ExportReport;
use crate::ingest::Matched;
use crate::journal::{FrameDecision, Label};
use crate::models::ModelStatus;
use crate::progress;
use crate::rank::{Change, Components, CullSettings, CullSummary, Flag, Reason};

/// `app_info`: `{version, models, accelerators, open_on_start}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    /// The product version.
    pub version: String,
    /// Every model of the registry, in registry order.
    pub models: Vec<ModelStatus>,
    /// The accelerators analysis can use; `cpu` until module 08.
    pub accelerators: Vec<String>,
    /// A folder the window opens at start (debug builds, for the launch test); else null.
    pub open_on_start: Option<String>,
}

/// `shoot_open`: `{shoot_id, name, frame_count, matched, job_id}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShootOpened {
    pub shoot_id: String,
    /// The folder's last path component.
    pub name: String,
    pub frame_count: u32,
    /// `new` or `existing`.
    pub matched: Matched,
    /// The analysis job started for it, or null.
    pub job_id: Option<String>,
}

/// One entry of `shoot_recent`: `{shoot_id, name, root_path, frame_count, last_opened,
/// folder_found}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentShoot {
    pub shoot_id: String,
    pub name: String,
    /// The folder it was last opened from; null when only its journal is known.
    pub root_path: Option<String>,
    pub frame_count: u32,
    /// When it was last opened (RFC 3339, UTC).
    pub last_opened: String,
    /// Whether `root_path` is a folder that exists.
    pub folder_found: bool,
}

/// A file or frame that could not be used: `{path, code, message}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileProblem {
    pub path: String,
    pub code: String,
    pub message: String,
}

/// `shoot_status`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShootStatus {
    pub shoot_id: String,
    pub name: String,
    /// The folder, as an absolute path.
    pub root_path: String,
    pub frame_count: u32,
    /// Whether an analysis finished.
    pub analysed: bool,
    /// The analysis running now, or null.
    pub job_id: Option<String>,
    /// `ready` or why the face checks are off; null until an analysis finished.
    pub faces: Option<String>,
    /// `ready` or why grouping is limited to hashes; null until an analysis finished.
    pub similarity: Option<String>,
    /// `clip` or `hash_only`; null until an analysis finished.
    pub grouping: Option<String>,
    /// The journal was saved by a newer Keepers: decisions cannot be written.
    pub read_only: bool,
    /// The scan's errors, then (after analysis) the frames whose preview did not decode.
    pub errors: Vec<FileProblem>,
    pub summary: CullSummary,
    /// The cull settings in use (before analysis, those the analysis will use).
    pub settings: CullSettings,
}

/// `frames_page`: `{total, frames, picks, rejects, rows}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FramesPage {
    /// Rows after collapsing groups, over every page.
    pub total: u32,
    /// Frames the filter keeps.
    pub frames: u32,
    /// Of those, picks.
    pub picks: u32,
    /// Of those, rejects.
    pub rejects: u32,
    /// This page's rows, in frame index order.
    pub rows: Vec<FrameRow>,
}

/// One grid cell.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameRow {
    pub index: u32,
    pub frame_id: String,
    /// The primary file, relative to the shoot's folder, with `/`.
    pub path: String,
    /// The effective decision.
    pub decision: FrameDecision,
    /// The automatic flag (`none` before analysis and for a frame without scores).
    pub auto_flag: Flag,
    /// The first automatic reason, or null.
    pub reason: Option<Reason>,
    pub group: Option<String>,
    /// The group's member count when this row stands for a collapsed group; else null.
    pub group_size: Option<u32>,
    /// Whether this is its group's best frame under the group rule.
    pub best: bool,
    /// Faces found, when faces were checked; else null.
    pub faces: Option<u32>,
    /// Faces with closed eyes, when faces were checked; else null.
    pub eyes_closed: Option<u32>,
    /// Whether a thumbnail exists.
    pub thumb: bool,
}

/// EXIF values of a frame, as the camera wrote them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Exif {
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub capture_time: Option<String>,
    pub focal_mm: Option<f64>,
    pub shutter_s: Option<f64>,
    pub aperture: Option<f64>,
    pub iso: Option<u32>,
}

/// The automatic decision of a frame: `{flag, reasons}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutoView {
    pub flag: Flag,
    pub reasons: Vec<Reason>,
}

/// One face of a frame: its box as fractions (0..1) of the oriented preview, its eye state and
/// its sharpness. Never a face vector.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FaceBox {
    pub n: u32,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// `open`, `closed`, `uncertain` or `too_small`.
    pub eyes: String,
    pub sharpness: Option<f64>,
}

/// `frame_detail`: everything the loupe shows of one frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameDetail {
    pub index: u32,
    pub frame_id: String,
    pub path: String,
    pub exif: Exif,
    /// EXIF orientation, 1 to 8.
    pub orientation: u8,
    /// The preview's size after orientation.
    pub preview_width: u32,
    pub preview_height: u32,
    pub decision: FrameDecision,
    /// Null before analysis.
    pub auto: Option<AutoView>,
    /// Null for a frame without scores.
    pub components: Option<Components>,
    pub composite: Option<f64>,
    pub group: Option<String>,
    /// Null before analysis.
    pub scene: Option<String>,
    /// Null when faces were not checked.
    pub faces: Option<Vec<FaceBox>>,
}

/// `group_detail`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GroupDetail {
    pub group_id: String,
    /// Best frame first, then the other scored members by composite (highest first, ties by
    /// index), then the members without scores by index.
    pub members: Vec<u32>,
    /// The group rule's best frame, or null.
    pub best: Option<u32>,
    /// One row per member, in `members` order.
    pub rows: Vec<FrameRow>,
}

/// A frame whose decision a command changed: `{index, frame_id, decision}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFrame {
    pub index: u32,
    pub frame_id: String,
    pub decision: FrameDecision,
}

/// `cull_set`: `{settings, summary, changed}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CullUpdate {
    pub settings: CullSettings,
    pub summary: CullSummary,
    /// Frames whose effective flag differs from before.
    pub changed: u32,
}

/// A job that started: `{job_id}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobStarted {
    pub job_id: String,
}

/// The `keepers://progress` payload: `{job_id, stage, done, total}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressEvent {
    pub job_id: String,
    /// The core's stage name: `scan`, `score`, `faces`, `group` or `download`.
    pub stage: String,
    /// 0 when a stage starts.
    pub done: u64,
    pub total: u64,
}

impl ProgressEvent {
    /// The event of a core progress report; none for the end of a stage (the next stage, or the
    /// end of the job, says it).
    pub fn of(job_id: &str, event: &progress::ProgressEvent) -> Option<ProgressEvent> {
        let (stage, done, total) = match event {
            progress::ProgressEvent::Stage { stage, total } => (stage, 0, *total),
            progress::ProgressEvent::Progress { stage, done, total } => (stage, *done, *total),
            progress::ProgressEvent::Done { .. } => return None,
        };
        Some(ProgressEvent {
            job_id: job_id.to_string(),
            stage: stage.clone(),
            done,
            total,
        })
    }
}

/// The `keepers://job-done` payload: `{job_id, ok, error, export}`, `error` null when it worked,
/// `export` the report of an export job (null for analysis and model jobs).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDone {
    pub job_id: String,
    pub ok: bool,
    pub error: Option<ApiError>,
    pub export: Option<ExportReport>,
}

impl JobDone {
    /// The payload of a job that ended with `result`.
    pub fn of(job_id: &str, result: &Result<(), ApiError>) -> JobDone {
        JobDone {
            job_id: job_id.to_string(),
            ok: result.is_ok(),
            error: result.as_ref().err().cloned(),
            export: None,
        }
    }

    /// The same payload carrying an export job's report.
    pub fn with_export(self, report: Option<ExportReport>) -> JobDone {
        JobDone {
            export: report,
            ..self
        }
    }
}

/// The grid's filter. Absent keys do not filter, unknown keys are ignored, and a frame is kept
/// when every given key matches. The three switches narrow only when true.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filter {
    /// The effective flag.
    pub flag: Option<Flag>,
    /// At least this many stars, 0 to 5.
    pub min_stars: Option<u32>,
    /// This colour label.
    pub label: Option<Label>,
    /// An automatic reason with this code.
    pub reason: Option<String>,
    /// In a group.
    pub group_only: Option<bool>,
    /// Faces were checked and at least one found.
    pub has_faces: Option<bool>,
    /// Faces were checked and at least one has closed eyes.
    pub eyes_closed: Option<bool>,
}

/// A decision, exactly one of `{"flag":"pick"}`, `{"stars":4}`, `{"label":"green"}` or
/// `{"label":null}`, `{"reset":true}`, `{"accept_auto":true}`. Kept as the object given and
/// checked by [`DecisionChange::to_change`], so a malformed change is an `invalid_argument` with
/// a sentence rather than a failure to read the command.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DecisionChange(pub Map<String, Value>);

/// The message of a change that is not one of the five.
const ONE_CHANGE: &str =
    "a decision must be exactly one of flag, stars, label, reset or accept_auto";

impl DecisionChange {
    /// The change this object asks for.
    pub fn to_change(&self) -> Result<Change, ApiError> {
        let mut entries = self.0.iter();
        let (Some((key, value)), None) = (entries.next(), entries.next()) else {
            return Err(ApiError::invalid(ONE_CHANGE));
        };
        match key.as_str() {
            "flag" => value
                .as_str()
                .and_then(Flag::parse)
                .map(Change::Flag)
                .ok_or_else(|| ApiError::invalid("flag must be pick, reject or none")),
            "stars" => value
                .as_u64()
                .filter(|&n| n <= 5)
                .map(|n| Change::Stars(n as u8))
                .ok_or_else(|| ApiError::invalid("stars must be between 0 and 5")),
            "label" => match value {
                Value::Null => Ok(Change::Label(None)),
                other => other
                    .as_str()
                    .and_then(Label::parse)
                    .map(|l| Change::Label(Some(l)))
                    .ok_or_else(|| {
                        ApiError::invalid("label must be red, yellow, green, blue, purple or null")
                    }),
            },
            "reset" if *value == Value::Bool(true) => Ok(Change::Reset),
            "accept_auto" if *value == Value::Bool(true) => Ok(Change::AcceptAuto),
            _ => Err(ApiError::invalid(ONE_CHANGE)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn change(v: Value) -> Result<Change, ApiError> {
        serde_json::from_value::<DecisionChange>(v)
            .unwrap()
            .to_change()
    }

    #[test]
    fn a_change_is_exactly_one_of_five() {
        assert_eq!(
            change(json!({"flag": "pick"})).unwrap(),
            Change::Flag(Flag::Pick)
        );
        assert_eq!(change(json!({"stars": 4})).unwrap(), Change::Stars(4));
        assert_eq!(change(json!({"stars": 0})).unwrap(), Change::Stars(0));
        assert_eq!(
            change(json!({"label": "green"})).unwrap(),
            Change::Label(Some(Label::Green))
        );
        assert_eq!(change(json!({"label": null})).unwrap(), Change::Label(None));
        assert_eq!(change(json!({"reset": true})).unwrap(), Change::Reset);
        assert_eq!(
            change(json!({"accept_auto": true})).unwrap(),
            Change::AcceptAuto
        );
        let message = |v: Value| change(v).unwrap_err().message;
        assert_eq!(
            message(json!({"stars": 6})),
            "stars must be between 0 and 5"
        );
        assert_eq!(
            message(json!({"stars": -1})),
            "stars must be between 0 and 5"
        );
        assert_eq!(
            message(json!({"stars": 2.5})),
            "stars must be between 0 and 5"
        );
        assert_eq!(
            message(json!({"flag": "maybe"})),
            "flag must be pick, reject or none"
        );
        for bad in [
            json!({}),
            json!({"flag": "pick", "stars": 1}),
            json!({"reset": false}),
            json!({"accept_auto": 1}),
            json!({"rating": 3}),
        ] {
            let e = change(bad).unwrap_err();
            assert_eq!(e.code, "invalid_argument");
            assert_eq!(e.message, ONE_CHANGE);
        }
        assert_eq!(
            message(json!({"label": "orange"})),
            "label must be red, yellow, green, blue, purple or null"
        );
    }

    #[test]
    fn filters_read_absent_keys_as_no_filter_and_ignore_unknown_ones() {
        let f: Filter = serde_json::from_value(json!({})).unwrap();
        assert_eq!(f, Filter::default());
        let f: Filter = serde_json::from_value(
            json!({"flag": "pick", "eyes_closed": true, "min_stars": 2, "zoom": "fit"}),
        )
        .unwrap();
        assert_eq!(
            f,
            Filter {
                flag: Some(Flag::Pick),
                min_stars: Some(2),
                eyes_closed: Some(true),
                ..Filter::default()
            }
        );
    }

    #[test]
    fn progress_events_start_at_zero_and_skip_the_end_of_a_stage() {
        let start = progress::ProgressEvent::Stage {
            stage: "score".into(),
            total: 40,
        };
        assert_eq!(
            serde_json::to_value(ProgressEvent::of("job-1", &start).unwrap()).unwrap(),
            json!({"job_id": "job-1", "stage": "score", "done": 0, "total": 40})
        );
        let step = progress::ProgressEvent::Progress {
            stage: "score".into(),
            done: 5,
            total: 40,
        };
        assert_eq!(ProgressEvent::of("job-1", &step).unwrap().done, 5);
        let end = progress::ProgressEvent::Done {
            stage: "score".into(),
        };
        assert!(ProgressEvent::of("job-1", &end).is_none());
        assert_eq!(
            serde_json::to_value(JobDone::of("job-1", &Ok(()))).unwrap(),
            json!({"job_id": "job-1", "ok": true, "error": null, "export": null})
        );
        let failed = JobDone::of(
            "job-2",
            &Err(ApiError::new("cancelled", "The scan was cancelled.")),
        );
        assert_eq!(
            serde_json::to_value(failed).unwrap(),
            json!({"job_id": "job-2", "ok": false,
                   "error": {"code": "cancelled", "message": "The scan was cancelled."},
                   "export": null})
        );
        let report = ExportReport {
            export_id: "5c1f0e9a-0001".into(),
            written: 1,
            merged: 0,
            backed_up: 0,
            copied: 0,
            moved: 0,
            skipped: Vec::new(),
            errors: Vec::new(),
            cancelled: false,
        };
        let exported = JobDone::of("job-3", &Ok(())).with_export(Some(report));
        let value = serde_json::to_value(exported).unwrap();
        assert_eq!(value["export"]["export_id"], "5c1f0e9a-0001");
        assert_eq!(value["ok"], true);
    }
}
