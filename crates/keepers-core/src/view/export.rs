//! The export dialog's side of the core (`docs/modules/07-export.md`, "Window"): the open
//! shoot's frames as an export source, the options a person filled in checked with a sentence,
//! and export errors as the `{code, message}` every command returns. Planning, running and undoing
//! are `crate::export`'s; the host only keeps the latest plan of each shoot and runs it as a job.

use super::error::ApiError;
use crate::export::{ExportError, ExportOptions};

pub use crate::export::{
    ExportConflict, ExportFileError, ExportReport, ExportSkip, ExportSummary, PlanDocument,
    RejectAs, Selection, SidecarPlace, Target, UndoReport,
};

impl ApiError {
    /// An export error with its code and its message.
    pub fn from_export(err: &ExportError) -> ApiError {
        ApiError::new(err.code(), err.to_string())
    }
}

/// `invalid_argument` for options that cannot be planned: a copy and a move together, a rejects
/// folder without either, or a star count out of range.
pub fn check_export_options(options: &ExportOptions) -> Result<(), ApiError> {
    match options.problem() {
        Some(problem) => Err(ApiError::invalid(problem)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn export_errors_keep_their_codes_and_messages() {
        let e = ApiError::from_export(&ExportError::PlanStale);
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            (
                "plan_stale",
                "Files changed since the export was planned. Plan again."
            )
        );
        let e = ApiError::from_export(&ExportError::NotFound {
            export_id: "5c1f0e9a-0009".into(),
        });
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("not_found", "No export 5c1f0e9a-0009.")
        );
    }

    #[test]
    fn options_that_cannot_be_planned_are_invalid_arguments() {
        assert!(check_export_options(&ExportOptions::default()).is_ok());
        for bad in [
            ExportOptions {
                copy_to: Some(PathBuf::from("a")),
                move_to: Some(PathBuf::from("b")),
                ..ExportOptions::default()
            },
            ExportOptions {
                rejects_to: Some(PathBuf::from("r")),
                ..ExportOptions::default()
            },
            ExportOptions {
                selection: Selection::Stars(6),
                ..ExportOptions::default()
            },
            ExportOptions {
                unrated_pick_stars: 9,
                ..ExportOptions::default()
            },
        ] {
            assert_eq!(
                check_export_options(&bad).unwrap_err().code,
                "invalid_argument"
            );
        }
    }
}
