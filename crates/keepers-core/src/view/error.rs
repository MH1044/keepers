//! The error every app command returns: `{"code","message"}`. Codes and messages are those of
//! `docs/modules/06-culling-ui.md`; where the CLI already reports the same problem, the app uses
//! its code and its words, so a person reads the same sentence in both.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::cache::CacheError;
use crate::faces::FacesError;
use crate::group::GroupError;
use crate::ingest::{NO_SUPPORTED_FILES_MESSAGE, ScanError};
use crate::journal::JournalError;
use crate::models::ModelError;
use crate::rank::{CullError, SettingsError, Stage};
use crate::score::ScoreError;

/// "That is already running.": a second analysis of a shoot, or a second model download.
pub const JOB_RUNNING_MESSAGE: &str = "That is already running.";
/// "Available when analysis finishes.": the cull panel before the first analysis finished.
pub const NOT_READY_MESSAGE: &str = "Available when analysis finishes.";

/// A command's error. Serialised as `{"code","message"}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    /// A stable code the window may branch on (`not_found`, `offline`, …).
    pub code: String,
    /// One sentence for a person, shown as it is.
    pub message: String,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ApiError {}

impl ApiError {
    /// An error with this code and message.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> ApiError {
        ApiError {
            code: code.into(),
            message: message.into(),
        }
    }

    /// `invalid_argument`: a value the command cannot take.
    pub fn invalid(message: impl Into<String>) -> ApiError {
        ApiError::new("invalid_argument", message)
    }

    /// `not_found`: an id the app does not know.
    pub fn not_found(message: impl Into<String>) -> ApiError {
        ApiError::new("not_found", message)
    }

    /// `shoot_not_open`: "no open shoot {id}".
    pub fn shoot_not_open(shoot_id: &str) -> ApiError {
        ApiError::new("shoot_not_open", format!("no open shoot {shoot_id}"))
    }

    /// `job_running`: "That is already running."
    pub fn job_running() -> ApiError {
        ApiError::new("job_running", JOB_RUNNING_MESSAGE)
    }

    /// `not_ready`: "Available when analysis finishes."
    pub fn not_ready() -> ApiError {
        ApiError::new("not_ready", NOT_READY_MESSAGE)
    }

    /// `not_found`: "no job {id}", for a job that is unknown or already finished.
    pub fn no_job(job_id: &str) -> ApiError {
        ApiError::not_found(format!("no job {job_id}"))
    }

    /// `internal`: something that should not happen did (a worker thread panicked).
    pub fn internal(message: impl Into<String>) -> ApiError {
        ApiError::new("internal", message)
    }

    /// A scan that stopped, as `keepers scan` reports it. `dir` is the folder as given.
    pub fn from_scan(dir: &Path, err: &ScanError) -> ApiError {
        match err {
            ScanError::NotAFolder(_) => {
                ApiError::new("not_a_folder", format!("Not a folder: {}", dir.display()))
            }
            ScanError::NoSupportedFiles => {
                ApiError::new("no_supported_files", NO_SUPPORTED_FILES_MESSAGE)
            }
            ScanError::Io(e) => ApiError::new(
                "io",
                format!("The scan could not read the folder or write Keepers' data: {e}"),
            ),
            ScanError::JournalWrite(e) => ApiError::new(
                "journal_write_failed",
                format!(
                    "The decision journal could not be written: {e}. Check that the data folder is writable and the disk has space."
                ),
            ),
        }
    }

    /// A journal error, as `keepers decide`, `undo` and `redo` report it.
    pub fn from_journal(err: &JournalError) -> ApiError {
        let code = match err {
            JournalError::Io(_) => "journal_write_failed",
            JournalError::NewerFormat => "read_only_shoot",
            JournalError::NothingToUndo => "nothing_to_undo",
            JournalError::NothingToRedo => "nothing_to_redo",
        };
        ApiError::new(code, err.to_string())
    }

    /// A settings error: `settings_invalid` for `settings.json`, `invalid_argument` for a value
    /// given in a command.
    pub fn from_settings(err: &SettingsError) -> ApiError {
        let code = match err {
            SettingsError::Invalid(_) => "settings_invalid",
            _ => "invalid_argument",
        };
        ApiError::new(code, err.to_string())
    }

    /// A model download that failed, with the code `keepers models download` prints.
    pub fn from_model(err: &ModelError) -> ApiError {
        ApiError::new(err.code(), err.to_string())
    }

    /// Anything that stopped an analysis or a new cull, each stage's errors as that stage's own
    /// command reports them; a cancelled stage is `cancelled` with that stage's message.
    pub fn from_cull(dir: &Path, err: &CullError) -> ApiError {
        let message = err.to_string();
        match err {
            CullError::Scan(e) => ApiError::from_scan(dir, e),
            CullError::Score(ScoreError::Cache(_))
            | CullError::Faces(FacesError::Cache(_))
            | CullError::Group(GroupError::Cache(_))
            | CullError::Cache(_) => ApiError::new("io", message),
            CullError::Faces(FacesError::Unavailable(a)) => {
                ApiError::new(a.reason().unwrap_or("unavailable"), message)
            }
            CullError::Faces(FacesError::Model(_)) | CullError::Group(GroupError::Model(_)) => {
                ApiError::new("model_failed", message)
            }
            CullError::Settings(e) => ApiError::from_settings(e),
            CullError::Journal(e) => ApiError::from_journal(e),
            CullError::NoFrame(_) => ApiError::invalid(message),
            CullError::Cancelled(Stage::Scan | Stage::Score | Stage::Faces | Stage::Group) => {
                ApiError::new("cancelled", message)
            }
        }
    }

    /// The shoot index or a shoot's cache could not be read or written.
    pub fn from_cache(err: &CacheError) -> ApiError {
        ApiError::new(
            "io",
            format!("Keepers could not read or write its data: {err}"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::path::PathBuf;

    #[test]
    fn serialises_as_code_and_message() {
        let e = ApiError::invalid("limit must be at most 500");
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"code":"invalid_argument","message":"limit must be at most 500"}"#
        );
        assert_eq!(
            serde_json::to_value(ApiError::job_running()).unwrap(),
            serde_json::json!({"code": "job_running", "message": "That is already running."})
        );
        assert_eq!(
            ApiError::not_ready().message,
            "Available when analysis finishes."
        );
        assert_eq!(ApiError::no_job("job-3").message, "no job job-3");
        assert_eq!(ApiError::no_job("job-3").code, "not_found");
    }

    #[test]
    fn scan_errors_read_as_the_cli_prints_them() {
        let dir = Path::new("some/where");
        let cases = [
            (
                ScanError::NotAFolder(PathBuf::from("ignored")),
                "not_a_folder",
                "Not a folder: some/where",
            ),
            (
                ScanError::NoSupportedFiles,
                "no_supported_files",
                NO_SUPPORTED_FILES_MESSAGE,
            ),
            (
                ScanError::Io(io::Error::other("disk on fire")),
                "io",
                "The scan could not read the folder or write Keepers' data: disk on fire",
            ),
            (
                ScanError::JournalWrite(io::Error::other("read-only")),
                "journal_write_failed",
                "The decision journal could not be written: read-only. Check that the data folder is writable and the disk has space.",
            ),
        ];
        for (err, code, message) in cases {
            let e = ApiError::from_scan(dir, &err);
            assert_eq!((e.code.as_str(), e.message.as_str()), (code, message));
        }
    }

    #[test]
    fn journal_and_cull_errors_map_to_their_codes() {
        let journal = [
            (
                JournalError::Io(io::Error::other("denied")),
                "journal_write_failed",
                "The decision journal could not be read or written: denied.",
            ),
            (
                JournalError::NewerFormat,
                "read_only_shoot",
                "This shoot was saved by a newer Keepers. Update Keepers to edit it.",
            ),
            (
                JournalError::NothingToUndo,
                "nothing_to_undo",
                "Nothing to undo.",
            ),
            (
                JournalError::NothingToRedo,
                "nothing_to_redo",
                "Nothing to redo.",
            ),
        ];
        for (err, code, message) in journal {
            let e = ApiError::from_journal(&err);
            assert_eq!((e.code.as_str(), e.message.as_str()), (code, message));
        }
        let dir = Path::new("x");
        let cancelled = [
            (Stage::Scan, "The scan was cancelled."),
            (Stage::Score, "Scoring was cancelled."),
            (Stage::Faces, "Face and eye checks were cancelled."),
            (Stage::Group, "Grouping was cancelled."),
        ];
        for (stage, message) in cancelled {
            let e = ApiError::from_cull(dir, &CullError::Cancelled(stage));
            assert_eq!(
                (e.code.as_str(), e.message.as_str()),
                ("cancelled", message)
            );
        }
        let e = ApiError::from_cull(
            dir,
            &CullError::Settings(SettingsError::Invalid("threads: bad".into())),
        );
        assert_eq!(e.code, "settings_invalid");
        let e = ApiError::from_cull(dir, &CullError::Settings(SettingsError::Keep("0".into())));
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("invalid_argument", "keep must be between 1 and 100 (got 0)")
        );
        let e = ApiError::from_cull(
            dir,
            &CullError::Cache(CacheError::Io(io::Error::other("gone"))),
        );
        assert_eq!(e.code, "io");
        assert_eq!(
            ApiError::from_cull(dir, &CullError::Journal(JournalError::NewerFormat)).code,
            "read_only_shoot"
        );
        assert_eq!(
            ApiError::from_cull(dir, &CullError::Scan(ScanError::NoSupportedFiles)).code,
            "no_supported_files"
        );
        let e = ApiError::from_model(&ModelError::Offline);
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("offline", "Could not download models: no connection.")
        );
        assert_eq!(
            ApiError::from_model(&ModelError::Cancelled).code,
            "cancelled"
        );
    }
}
