//! Export (`docs/modules/07-export.md`, ADR-0005): the cull lands in the photographer's editor as
//! XMP sidecars (ratings, colour labels and rejects for Lightroom Classic, Capture One or
//! darktable), existing sidecars are merged without losing anything Keepers does not own, prior
//! versions are backed up, every operation is logged so the export can be undone, and the keepers
//! (and optionally the rejects) can be copied or moved to another folder.
//!
//! Nothing is written before a plan exists: [`plan_export`] reads the folder and says what would
//! happen, [`run_export`] refuses a plan whose files changed since, and no original file is ever
//! opened for writing (a planned write equal to an original's path is refused).
//!
//! `fs.rs` is the only file of this module that touches the file system; everything else goes
//! through [`ExportFs`], so tests can fake free space or a bad copy.

mod copy;
mod fs;
mod log;
mod plan;
mod targets;
mod undo;
mod xmp_merge;
mod xmp_write;

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::ingest::{FileRef, FrameId, ScanResult, ShootId};
use crate::journal::{FrameDecision, Label};
use crate::rank::{CulledShoot, Flag};

pub use fs::{ExportFs, FsMeta, RealFs};
pub use log::list_exports;
pub use plan::{ExportPlan, check_plan, plan_export, run_export};
pub use undo::undo_export;
pub use xmp_merge::{XmpError, merge_sidecar, read_owned};
pub use xmp_write::new_sidecar;

/// The schema of the plan document `keepers export --dry-run` prints.
pub const PLAN_SCHEMA: &str = "keepers.export.plan/1";
/// The schema of the report `keepers export` prints.
pub const REPORT_SCHEMA: &str = "keepers.export.report/1";
/// The schema of the report `keepers export undo` prints.
pub const UNDO_SCHEMA: &str = "keepers.export.undo/1";
/// The schema of the list `keepers export list` prints.
pub const LIST_SCHEMA: &str = "keepers.export.list/1";

/// Sizes in messages: `{:.1} MB` of decimal megabytes, as `keepers models` prints them.
pub fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

/// A document with `"schema"` as its first key, then the keys of `doc` in their order: how the
/// CLI prints the objects the window receives without a schema.
pub fn with_schema<T: Serialize>(schema: &str, doc: &T) -> Value {
    let mut out = Map::new();
    out.insert("schema".into(), Value::String(schema.to_string()));
    match serde_json::to_value(doc).expect("an export document serialises") {
        Value::Object(fields) => out.extend(fields),
        other => {
            out.insert("value".into(), other);
        }
    }
    Value::Object(out)
}

/// The editor a sidecar is written for. Serialised as `lightroom`, `captureone` or `darktable`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    /// Lightroom Classic, and LightCraft, which reads the same sidecars.
    Lightroom,
    /// Capture One.
    CaptureOne,
    /// darktable.
    Darktable,
}

impl Target {
    /// The name used in JSON and on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Target::Lightroom => "lightroom",
            Target::CaptureOne => "captureone",
            Target::Darktable => "darktable",
        }
    }

    /// The target named `text`, if any.
    pub fn parse(text: &str) -> Option<Target> {
        [Target::Lightroom, Target::CaptureOne, Target::Darktable]
            .into_iter()
            .find(|t| t.as_str() == text)
    }

    /// How a reject is written when the options do not say: Lightroom Classic does not read
    /// `xmp:Rating="-1"` as rejected and Capture One has no reject state, so both get the red
    /// label; darktable reads −1 as rejected.
    pub fn default_reject_as(self) -> RejectAs {
        match self {
            Target::Lightroom | Target::CaptureOne => RejectAs::Red,
            Target::Darktable => RejectAs::Rating,
        }
    }
}

/// Which frames an export writes. Its text form is `picks`, `picks-and-rejects`, `all` or
/// `stars:N`, which is also how it is serialised.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Selection {
    /// Frames flagged pick (the default).
    Picks,
    /// Frames flagged pick or reject.
    PicksAndRejects,
    /// Every frame.
    All,
    /// Frames not rejected with at least this many stars, 1 to 5.
    Stars(u8),
}

/// The message of a `--select` value that is not a selection.
pub const SELECTION_MESSAGE: &str =
    "--select takes picks, picks-and-rejects, all or stars:N with N from 1 to 5.";

/// A text that is not one of the selections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionError;

impl fmt::Display for SelectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(SELECTION_MESSAGE)
    }
}

impl std::error::Error for SelectionError {}

impl Selection {
    /// Whether a frame with this effective decision is written.
    pub fn selects(self, decision: &FrameDecision) -> bool {
        match self {
            Selection::Picks => decision.flag == Flag::Pick,
            Selection::PicksAndRejects => decision.flag != Flag::None,
            Selection::All => true,
            Selection::Stars(n) => decision.flag != Flag::Reject && decision.stars >= n,
        }
    }

    /// The `stars:N` part of a text, with any number from 0 to 255; `None` for anything else.
    fn stars_of(text: &str) -> Option<u8> {
        let digits = text.strip_prefix("stars:")?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()
    }

    /// A selection from its text without checking the range of `N` (the window's options are
    /// checked by the command, which says what is wrong).
    fn parse_any(text: &str) -> Option<Selection> {
        match text {
            "picks" => Some(Selection::Picks),
            "picks-and-rejects" => Some(Selection::PicksAndRejects),
            "all" => Some(Selection::All),
            other => Selection::stars_of(other).map(Selection::Stars),
        }
    }
}

impl FromStr for Selection {
    type Err = SelectionError;

    /// `picks`, `picks-and-rejects`, `all` or `stars:N` with N from 1 to 5.
    fn from_str(s: &str) -> Result<Selection, SelectionError> {
        match Selection::parse_any(s) {
            Some(Selection::Stars(n)) if !(1..=5).contains(&n) => Err(SelectionError),
            Some(selection) => Ok(selection),
            None => Err(SelectionError),
        }
    }
}

impl fmt::Display for Selection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Selection::Picks => f.write_str("picks"),
            Selection::PicksAndRejects => f.write_str("picks-and-rejects"),
            Selection::All => f.write_str("all"),
            Selection::Stars(n) => write!(f, "stars:{n}"),
        }
    }
}

impl Serialize for Selection {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Selection {
    /// The text form; `stars:N` with N outside 1 to 5 is read, so the command that receives it
    /// can answer `invalid_argument` with a sentence.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Selection, D::Error> {
        let text = String::deserialize(deserializer)?;
        Selection::parse_any(&text).ok_or_else(|| serde::de::Error::custom(SELECTION_MESSAGE))
    }
}

/// How a rejected frame is written. Serialised as `rating`, `red` or `none`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RejectAs {
    /// Rating −1 and the frame's own label.
    Rating,
    /// Rating 0 and the red label.
    Red,
    /// Like an unflagged frame: its own stars and label.
    None,
}

/// Where Keepers' sidecars go when frames are copied or moved. Serialised as `source`,
/// `destination` or `both`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidecarPlace {
    /// Beside the originals in the shoot folder.
    Source,
    /// Beside the copied or moved files.
    Destination,
    /// Both.
    Both,
}

/// The options object of the window and the CLI. Every key is always present in JSON;
/// `reject_as: null` and `sidecars: null` take the defaults.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportOptions {
    /// The editor.
    pub target: Target,
    /// Which frames get a sidecar.
    pub selection: Selection,
    /// The rating of a pick with 0 stars, 0 to 5.
    pub unrated_pick_stars: u8,
    /// How a reject is written; null: the target's default.
    pub reject_as: Option<RejectAs>,
    /// Copy the keepers to this folder.
    pub copy_to: Option<PathBuf>,
    /// Move the keepers to this folder.
    pub move_to: Option<PathBuf>,
    /// With a copy or a move, every rejected frame goes to this folder.
    pub rejects_to: Option<PathBuf>,
    /// Where Keepers' sidecars go; null: beside the originals without a copy or move, at the
    /// destination with one.
    pub sidecars: Option<SidecarPlace>,
}

impl Default for ExportOptions {
    fn default() -> ExportOptions {
        ExportOptions {
            target: Target::Lightroom,
            selection: Selection::Picks,
            unrated_pick_stars: 1,
            reject_as: None,
            copy_to: None,
            move_to: None,
            rejects_to: None,
            sidecars: None,
        }
    }
}

impl ExportOptions {
    /// What is wrong with options a person filled in, as one sentence; `None` when they can be
    /// planned. The CLI's parser refuses the same combinations itself.
    pub fn problem(&self) -> Option<&'static str> {
        if self.copy_to.is_some() && self.move_to.is_some() {
            Some("Choose either a folder to copy to or a folder to move to, not both.")
        } else if self.rejects_to.is_some() && self.copy_to.is_none() && self.move_to.is_none() {
            Some("A rejects folder needs a folder to copy or move the keepers to.")
        } else if matches!(self.selection, Selection::Stars(n) if !(1..=5).contains(&n)) {
            Some("The minimum stars must be from 1 to 5.")
        } else if self.unrated_pick_stars > 5 {
            Some("The stars for a pick without stars must be from 0 to 5.")
        } else {
            None
        }
    }

    /// The reject mapping in force: the given one, else the target's default.
    pub fn reject_mapping(&self) -> RejectAs {
        self.reject_as
            .unwrap_or_else(|| self.target.default_reject_as())
    }
}

/// One frame of a shoot as export sees it: its files (primary first, paths relative to the shoot
/// folder with `/`) and its effective decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportFrame {
    pub index: u32,
    pub frame_id: FrameId,
    pub files: Vec<FileRef>,
    pub decision: FrameDecision,
}

/// A shoot to export: its folder and every frame, by index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportSource {
    pub shoot_id: ShootId,
    pub root: PathBuf,
    pub frames: Vec<ExportFrame>,
}

/// The open or culled shoot's frames with their files and effective decisions.
pub fn source_of(root: &Path, scan: &ScanResult, culled: &CulledShoot) -> ExportSource {
    let frames = scan
        .frames
        .iter()
        .map(|f| ExportFrame {
            index: f.index,
            frame_id: f.frame_id.clone(),
            files: f.files.clone(),
            decision: culled.decision(f.index),
        })
        .collect();
    ExportSource {
        shoot_id: culled.shoot_id.clone(),
        root: root.to_path_buf(),
        frames,
    }
}

/// The owned values of one sidecar: the rating (−1 to 5) and the colour label.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OwnedProps {
    pub rating: i8,
    pub label: Option<Label>,
}

/// What a frame's sidecar carries under the options; `None` when the frame is not selected.
///
/// A pick gets its stars, or `unrated_pick_stars` when it has none; an unflagged frame its stars;
/// a reject what `reject_as` says (rating −1 with its own label, rating 0 with the red label, or
/// its stars and label). The label is the frame's own unless the red one replaces it.
pub fn owned_props(decision: &FrameDecision, opts: &ExportOptions) -> Option<OwnedProps> {
    if !opts.selection.selects(decision) {
        return None;
    }
    let stars = decision.stars.min(5) as i8;
    let own = OwnedProps {
        rating: stars,
        label: decision.label,
    };
    Some(match decision.flag {
        Flag::Pick if stars == 0 => OwnedProps {
            rating: opts.unrated_pick_stars.min(5) as i8,
            ..own
        },
        Flag::Pick | Flag::None => own,
        Flag::Reject => match opts.reject_mapping() {
            RejectAs::Rating => OwnedProps { rating: -1, ..own },
            RejectAs::Red => OwnedProps {
                rating: 0,
                label: Some(Label::Red),
            },
            RejectAs::None => own,
        },
    })
}

/// A frame the plan writes nothing for, or a file it leaves where it is: `{path, code, message}`,
/// `path` being the frame's primary file.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ExportConflict {
    pub path: String,
    pub code: String,
    pub message: String,
}

/// What an export would do, as the dry run prints it (CLI schema `keepers.export.plan/1`; the
/// window receives it without the schema as `ExportPlan`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanDocument {
    /// The first 16 hex digits of SHA-256 over the operations and the recorded sizes and times.
    pub plan_id: String,
    pub target: Target,
    pub selection: Selection,
    /// Selected frames.
    pub frames: u32,
    /// Sidecars created, at the source and at destinations.
    pub sidecars_new: u32,
    /// Existing sidecars merged, at the source and at destinations.
    pub sidecars_merged: u32,
    /// Prior sidecars backed up (one per merge).
    pub backups: u32,
    /// Frames Lightroom Classic reads only from inside the file.
    pub embedded_only: u32,
    /// Every `embedded_only`, `sidecar_name_conflict` and `sidecar_unreadable`, by path then code.
    pub conflicts: Vec<ExportConflict>,
    /// Files to copy (those already at the destination left out).
    pub copies: u32,
    /// Files to move (those already at the destination left out).
    pub moves: u32,
    /// The size of the files to copy or move.
    pub bytes: u64,
    /// `copy_to` or `move_to` as given, else null.
    pub destination: Option<String>,
    /// The dry-run sentence.
    pub summary: String,
}

/// A frame or file an export left alone: `{path, code}`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ExportSkip {
    pub path: String,
    pub code: String,
}

/// An operation that failed: `{path, code, message}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportFileError {
    pub path: String,
    pub code: String,
    pub message: String,
}

/// What an export did (CLI schema `keepers.export.report/1`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportReport {
    pub export_id: String,
    /// Sidecars created.
    pub written: u32,
    /// Sidecars merged.
    pub merged: u32,
    /// Prior sidecars backed up.
    pub backed_up: u32,
    /// Files copied.
    pub copied: u32,
    /// Files moved.
    pub moved: u32,
    /// The plan's conflicts and each file already at its destination, by path then code.
    pub skipped: Vec<ExportSkip>,
    /// Operations that failed.
    pub errors: Vec<ExportFileError>,
    /// Whether the run stopped early because it was cancelled.
    pub cancelled: bool,
}

/// What an undo did (CLI schema `keepers.export.undo/1`; absolute paths).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoReport {
    pub export_id: String,
    /// Merged sidecars written back from their backups.
    pub restored: u32,
    /// Created sidecars and copies removed.
    pub removed: u32,
    /// Moved files put back.
    pub moved_back: u32,
    pub errors: Vec<ExportFileError>,
}

/// One export of a shoot, as `keepers export list` shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSummary {
    pub export_id: String,
    pub target: Target,
    /// When it ran (RFC 3339, UTC).
    pub created: String,
    /// Operations it logged.
    pub operations: u32,
    /// Whether it was undone.
    pub undone: bool,
}

/// A problem that stops a plan, a run or an undo. Problems with one file are entries of the
/// report instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportError {
    /// A destination is the shoot folder or inside it.
    DestinationInsideSource,
    /// A destination has less free space than the export needs there.
    NotEnoughSpace { need: u64, free: u64 },
    /// A file the plan recorded changed since.
    PlanStale,
    /// A planned write is one of the shoot's originals.
    TargetIsOriginal { path: PathBuf },
    /// No export with this id.
    NotFound { export_id: String },
    /// The export was undone before.
    AlreadyUndone { export_id: String },
    /// Keepers' own data or a folder could not be read or written; the message says which.
    Io(String),
}

impl ExportError {
    /// The stable code.
    pub fn code(&self) -> &'static str {
        match self {
            ExportError::DestinationInsideSource => "destination_inside_source",
            ExportError::NotEnoughSpace { .. } => "not_enough_space",
            ExportError::PlanStale => "plan_stale",
            ExportError::TargetIsOriginal { .. } => "target_is_original",
            ExportError::NotFound { .. } => "not_found",
            ExportError::AlreadyUndone { .. } => "already_undone",
            ExportError::Io(_) => "io",
        }
    }
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExportError::DestinationInsideSource => {
                f.write_str("Choose a destination outside the shoot folder.")
            }
            ExportError::NotEnoughSpace { need, free } => write!(
                f,
                "Not enough free space at the destination: {} needed, {} free.",
                megabytes(*need),
                megabytes(*free)
            ),
            ExportError::PlanStale => {
                f.write_str("Files changed since the export was planned. Plan again.")
            }
            ExportError::TargetIsOriginal { path } => write!(
                f,
                "{} is one of the shoot's originals; Keepers never writes it.",
                path.display()
            ),
            ExportError::NotFound { export_id } => write!(f, "No export {export_id}."),
            ExportError::AlreadyUndone { export_id } => {
                write!(f, "Export {export_id} was already undone.")
            }
            ExportError::Io(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ExportError {}

/// The report's sentence without `--json`: `Export {id}: wrote {written} new sidecars, updated
/// {merged}, copied {copied} files, moved {moved} files.`
pub fn report_line(report: &ExportReport) -> String {
    format!(
        "Export {}: wrote {} new sidecars, updated {}, copied {} files, moved {} files.",
        report.export_id, report.written, report.merged, report.copied, report.moved
    )
}

/// The undo report's sentence without `--json`: `Export {id} undone: restored {restored},
/// removed {removed}, moved back {moved_back}.`
pub fn undo_line(report: &UndoReport) -> String {
    format!(
        "Export {} undone: restored {}, removed {}, moved back {}.",
        report.export_id, report.restored, report.removed, report.moved_back
    )
}

/// One line of `keepers export list` without `--json`: `{id} {created} {target} {n}
/// operations`, with `, undone` when it was.
pub fn summary_line(summary: &ExportSummary) -> String {
    format!(
        "{} {} {} {} operations{}",
        summary.export_id,
        summary.created,
        summary.target.as_str(),
        summary.operations,
        if summary.undone { ", undone" } else { "" }
    )
}

/// The move confirmation: "Move {n} files? They will be removed from the shoot folder after each
/// copy is verified."
pub fn move_confirmation(n: u32) -> String {
    format!(
        "Move {n} files? They will be removed from the shoot folder after each copy is verified."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::Source;
    use serde_json::json;

    fn decision(flag: Flag, stars: u8, label: Option<Label>) -> FrameDecision {
        FrameDecision {
            flag,
            stars,
            label,
            source: Source::User,
        }
    }

    #[test]
    fn selections_read_and_print_their_text_form() {
        for (text, selection) in [
            ("picks", Selection::Picks),
            ("picks-and-rejects", Selection::PicksAndRejects),
            ("all", Selection::All),
            ("stars:1", Selection::Stars(1)),
            ("stars:5", Selection::Stars(5)),
        ] {
            assert_eq!(text.parse::<Selection>(), Ok(selection), "{text}");
            assert_eq!(selection.to_string(), text);
            assert_eq!(serde_json::to_value(selection).unwrap(), json!(text));
            assert_eq!(
                serde_json::from_value::<Selection>(json!(text)).unwrap(),
                selection
            );
        }
        for bad in [
            "", "pick", "Picks", "stars", "stars:", "stars:0", "stars:6", "stars:-1", "stars:x",
            "stars: 3", "rejects",
        ] {
            assert_eq!(bad.parse::<Selection>(), Err(SelectionError), "{bad:?}");
        }
        assert_eq!(
            SelectionError.to_string(),
            "--select takes picks, picks-and-rejects, all or stars:N with N from 1 to 5."
        );
        // The window's options keep an out-of-range N for the command to refuse with a sentence.
        assert_eq!(
            serde_json::from_value::<Selection>(json!("stars:9")).unwrap(),
            Selection::Stars(9)
        );
        assert!(serde_json::from_value::<Selection>(json!("some")).is_err());
    }

    #[test]
    fn selections_choose_frames_by_effective_decision() {
        let pick = decision(Flag::Pick, 0, None);
        let reject = decision(Flag::Reject, 5, None);
        let none3 = decision(Flag::None, 3, None);
        let none2 = decision(Flag::None, 2, None);
        let cases = [
            (Selection::Picks, [true, false, false, false]),
            (Selection::PicksAndRejects, [true, true, false, false]),
            (Selection::All, [true, true, true, true]),
            (Selection::Stars(3), [false, false, true, false]),
            (Selection::Stars(2), [false, false, true, true]),
        ];
        for (selection, wanted) in cases {
            let got = [&pick, &reject, &none3, &none2].map(|d| selection.selects(d));
            assert_eq!(got, wanted, "{selection}");
        }
    }

    #[test]
    fn options_serialise_every_key_and_take_defaults_from_null() {
        let defaults = ExportOptions::default();
        assert_eq!(
            serde_json::to_value(&defaults).unwrap(),
            json!({"target": "lightroom", "selection": "picks", "unrated_pick_stars": 1,
                   "reject_as": null, "copy_to": null, "move_to": null, "rejects_to": null,
                   "sidecars": null})
        );
        let read: ExportOptions = serde_json::from_value(json!({"target": "captureone",
            "selection": "stars:3", "unrated_pick_stars": 0, "reject_as": "none",
            "copy_to": "out", "move_to": null, "rejects_to": "rej", "sidecars": "both"}))
        .unwrap();
        assert_eq!(read.target, Target::CaptureOne);
        assert_eq!(read.selection, Selection::Stars(3));
        assert_eq!(read.reject_as, Some(RejectAs::None));
        assert_eq!(read.copy_to, Some(PathBuf::from("out")));
        assert_eq!(read.sidecars, Some(SidecarPlace::Both));
        assert_eq!(read.problem(), None);
        assert_eq!(defaults.reject_mapping(), RejectAs::Red);
        let dt = ExportOptions {
            target: Target::Darktable,
            ..ExportOptions::default()
        };
        assert_eq!(dt.reject_mapping(), RejectAs::Rating);
        assert_eq!(Target::CaptureOne.default_reject_as(), RejectAs::Red);
        for t in [Target::Lightroom, Target::CaptureOne, Target::Darktable] {
            assert_eq!(Target::parse(t.as_str()), Some(t));
            assert_eq!(serde_json::to_value(t).unwrap(), json!(t.as_str()));
        }
    }

    #[test]
    fn options_a_person_cannot_plan_say_why() {
        let base = ExportOptions::default();
        let both = ExportOptions {
            copy_to: Some("a".into()),
            move_to: Some("b".into()),
            ..base.clone()
        };
        assert!(both.problem().is_some());
        let rejects_alone = ExportOptions {
            rejects_to: Some("r".into()),
            ..base.clone()
        };
        assert!(rejects_alone.problem().is_some());
        let stars = ExportOptions {
            selection: Selection::Stars(0),
            ..base.clone()
        };
        assert!(stars.problem().is_some());
        let unrated = ExportOptions {
            unrated_pick_stars: 6,
            ..base
        };
        assert!(unrated.problem().is_some());
    }

    #[test]
    fn owned_props_follow_the_planning_rules() {
        let opts = ExportOptions::default();
        let props = |d: FrameDecision, o: &ExportOptions| owned_props(&d, o);
        // A pick without stars takes unrated_pick_stars; with stars, its own.
        assert_eq!(
            props(decision(Flag::Pick, 0, Some(Label::Green)), &opts),
            Some(OwnedProps {
                rating: 1,
                label: Some(Label::Green)
            })
        );
        assert_eq!(
            props(decision(Flag::Pick, 4, None), &opts),
            Some(OwnedProps {
                rating: 4,
                label: None
            })
        );
        let zero = ExportOptions {
            unrated_pick_stars: 0,
            ..opts.clone()
        };
        assert_eq!(
            props(decision(Flag::Pick, 0, None), &zero).unwrap().rating,
            0
        );
        // Not selected: nothing.
        assert_eq!(props(decision(Flag::None, 5, None), &opts), None);
        assert_eq!(props(decision(Flag::Reject, 5, None), &opts), None);
        // Rejects by reject_as, the default per target.
        let both = ExportOptions {
            selection: Selection::PicksAndRejects,
            ..opts.clone()
        };
        let reject = decision(Flag::Reject, 3, Some(Label::Blue));
        assert_eq!(
            props(reject, &both),
            Some(OwnedProps {
                rating: 0,
                label: Some(Label::Red)
            })
        );
        let rating = ExportOptions {
            reject_as: Some(RejectAs::Rating),
            ..both.clone()
        };
        assert_eq!(
            props(reject, &rating),
            Some(OwnedProps {
                rating: -1,
                label: Some(Label::Blue)
            })
        );
        let none = ExportOptions {
            reject_as: Some(RejectAs::None),
            ..both.clone()
        };
        assert_eq!(
            props(reject, &none),
            Some(OwnedProps {
                rating: 3,
                label: Some(Label::Blue)
            })
        );
        let darktable = ExportOptions {
            target: Target::Darktable,
            ..both
        };
        assert_eq!(props(reject, &darktable).unwrap().rating, -1);
        // An unflagged frame keeps its stars and label.
        let all = ExportOptions {
            selection: Selection::All,
            ..opts
        };
        assert_eq!(
            props(decision(Flag::None, 2, Some(Label::Yellow)), &all),
            Some(OwnedProps {
                rating: 2,
                label: Some(Label::Yellow)
            })
        );
    }

    #[test]
    fn errors_have_their_codes_and_messages() {
        let cases = [
            (
                ExportError::DestinationInsideSource,
                "destination_inside_source",
                "Choose a destination outside the shoot folder.".to_string(),
            ),
            (
                ExportError::NotEnoughSpace {
                    need: 25_400_000,
                    free: 1_000,
                },
                "not_enough_space",
                "Not enough free space at the destination: 25.4 MB needed, 0.0 MB free."
                    .to_string(),
            ),
            (
                ExportError::PlanStale,
                "plan_stale",
                "Files changed since the export was planned. Plan again.".to_string(),
            ),
            (
                ExportError::TargetIsOriginal {
                    path: PathBuf::from("shoot").join("IMG_0010.xmp"),
                },
                "target_is_original",
                format!(
                    "{} is one of the shoot's originals; Keepers never writes it.",
                    PathBuf::from("shoot").join("IMG_0010.xmp").display()
                ),
            ),
            (
                ExportError::NotFound {
                    export_id: "5c1f0e9a-0003".into(),
                },
                "not_found",
                "No export 5c1f0e9a-0003.".to_string(),
            ),
            (
                ExportError::AlreadyUndone {
                    export_id: "5c1f0e9a-0001".into(),
                },
                "already_undone",
                "Export 5c1f0e9a-0001 was already undone.".to_string(),
            ),
            (
                ExportError::Io("disk on fire".into()),
                "io",
                "disk on fire".to_string(),
            ),
        ];
        for (err, code, message) in cases {
            assert_eq!(err.code(), code);
            assert_eq!(err.to_string(), message);
        }
    }

    #[test]
    fn documents_have_their_keys_in_order() {
        let report = ExportReport {
            export_id: "5c1f0e9a-0001".into(),
            written: 2,
            merged: 1,
            backed_up: 1,
            copied: 3,
            moved: 0,
            skipped: vec![ExportSkip {
                path: "IMG_0007.CR3".into(),
                code: "sidecar_unreadable".into(),
            }],
            errors: Vec::new(),
            cancelled: false,
        };
        let doc = with_schema(REPORT_SCHEMA, &report);
        let keys: Vec<&str> = doc
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "schema",
                "export_id",
                "written",
                "merged",
                "backed_up",
                "copied",
                "moved",
                "skipped",
                "errors",
                "cancelled"
            ]
        );
        assert_eq!(doc["schema"], "keepers.export.report/1");
        assert_eq!(
            report_line(&report),
            "Export 5c1f0e9a-0001: wrote 2 new sidecars, updated 1, copied 3 files, moved 0 files."
        );
        let undo = UndoReport {
            export_id: "5c1f0e9a-0001".into(),
            restored: 1,
            removed: 2,
            moved_back: 0,
            errors: Vec::new(),
        };
        assert_eq!(
            undo_line(&undo),
            "Export 5c1f0e9a-0001 undone: restored 1, removed 2, moved back 0."
        );
        let keys: Vec<String> = with_schema(UNDO_SCHEMA, &undo)
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(
            keys,
            [
                "schema",
                "export_id",
                "restored",
                "removed",
                "moved_back",
                "errors"
            ]
        );
        let summary = ExportSummary {
            export_id: "5c1f0e9a-0002".into(),
            target: Target::Darktable,
            created: "2026-01-01T00:00:00.000Z".into(),
            operations: 4,
            undone: true,
        };
        assert_eq!(
            summary_line(&summary),
            "5c1f0e9a-0002 2026-01-01T00:00:00.000Z darktable 4 operations, undone"
        );
        assert_eq!(
            summary_line(&ExportSummary {
                undone: false,
                ..summary
            }),
            "5c1f0e9a-0002 2026-01-01T00:00:00.000Z darktable 4 operations"
        );
        assert_eq!(
            move_confirmation(3),
            "Move 3 files? They will be removed from the shoot folder after each copy is verified."
        );
        assert_eq!(megabytes(1_234_567), "1.2 MB");
    }
}
