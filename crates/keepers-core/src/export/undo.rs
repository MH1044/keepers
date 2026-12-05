//! Undoing an export from its log, newest operation first. A file is only touched while it still
//! has the hash the log recorded; anything else is left as it is and reported (`undo_conflict`).
//! Folders created at a destination are left. An export is undone once: the `undo` line appended
//! at the end makes a second attempt `already_undone`.

use std::io;
use std::path::{Path, PathBuf};

use super::copy::{TransferError, move_verified};
use super::fs::{ExportFs, sha256_bytes};
use super::log::{LogLine, append_undo, find_log, read_log};
use super::{ExportError, ExportFileError, UndoReport};
use crate::env::Env;
use crate::paths::DataDir;

/// What undoing one operation did.
enum Undone {
    Restored,
    Removed,
    MovedBack,
    /// Nothing to do: the file the operation made is already gone.
    Nothing,
}

fn conflict(path: &Path) -> ExportFileError {
    let text = path.display().to_string();
    ExportFileError {
        message: format!("{text} changed after the export; left as it is."),
        path: text,
        code: "undo_conflict".into(),
    }
}

fn io_entry(path: &Path, e: impl std::fmt::Display) -> ExportFileError {
    let text = path.display().to_string();
    ExportFileError {
        message: format!("{text}: {e}"),
        path: text,
        code: "io".into(),
    }
}

/// The file's SHA-256, or `None` when nothing is there.
fn hash_of(fs: &dyn ExportFs, path: &Path) -> io::Result<Option<String>> {
    match fs.meta(path)? {
        None => Ok(None),
        Some(meta) if !meta.is_file => Ok(Some(String::new())),
        Some(_) => fs.sha256(path).map(Some),
    }
}

/// Undoes one logged operation.
fn undo_one(fs: &dyn ExportFs, op: &LogLine) -> Result<Undone, ExportFileError> {
    match op {
        // A created sidecar or a copy: removed while it has the logged hash; already gone is fine.
        LogLine::SidecarCreate { path, sha256, .. }
        | LogLine::Copy {
            to: path, sha256, ..
        } => {
            let path = PathBuf::from(path);
            match hash_of(fs, &path).map_err(|e| io_entry(&path, e))? {
                None => Ok(Undone::Nothing),
                Some(h) if h == *sha256 => {
                    fs.remove(&path).map_err(|e| io_entry(&path, e))?;
                    Ok(Undone::Removed)
                }
                Some(_) => Err(conflict(&path)),
            }
        }
        // A merged sidecar: its backup written back while it has the merged hash.
        LogLine::SidecarMerge {
            path,
            backup,
            sha256_before,
            sha256_after,
            ..
        } => {
            let path = PathBuf::from(path);
            let backup = PathBuf::from(backup);
            match hash_of(fs, &path).map_err(|e| io_entry(&path, e))? {
                Some(h) if h == *sha256_after => {}
                _ => return Err(conflict(&path)),
            }
            let bytes = fs.read(&backup).map_err(|e| io_entry(&backup, e))?;
            if sha256_bytes(&bytes) != *sha256_before {
                return Err(io_entry(
                    &backup,
                    "the backup no longer matches the sidecar it was taken from",
                ));
            }
            fs.replace(&path, &bytes).map_err(|e| io_entry(&path, e))?;
            Ok(Undone::Restored)
        }
        // A move: put back while the moved file has the logged hash and nothing took its place.
        LogLine::Move {
            from, to, sha256, ..
        } => {
            let from = PathBuf::from(from);
            let to = PathBuf::from(to);
            let moved = hash_of(fs, &to).map_err(|e| io_entry(&to, e))?;
            let taken = fs.meta(&from).map_err(|e| io_entry(&from, e))?.is_some();
            if moved.as_deref() != Some(sha256.as_str()) || taken {
                return Err(conflict(&to));
            }
            match move_verified(fs, &to, &from, sha256) {
                Ok(_) => Ok(Undone::MovedBack),
                Err(TransferError::Mismatch) => Err(ExportFileError {
                    path: to.display().to_string(),
                    code: "move_verify_failed".into(),
                    message: format!(
                        "{}: the copy did not match the original, so the original was kept.",
                        to.display()
                    ),
                }),
                Err(TransferError::Io(e)) => Err(io_entry(&to, e)),
            }
        }
        LogLine::Export { .. } | LogLine::Undo { .. } => Ok(Undone::Nothing),
    }
}

/// Undoes an export: `not_found` for an unknown id, `already_undone` for one undone before.
/// Every operation is reversed, newest first, when its file still has the logged hash; the others
/// are `undo_conflict` entries of the report, and the export counts as undone.
pub fn undo_export(
    data: &DataDir,
    export_id: &str,
    env: &Env,
    fs: &dyn ExportFs,
) -> Result<UndoReport, ExportError> {
    let path = find_log(data, export_id)?;
    let log = read_log(&path)?;
    if log.undone {
        return Err(ExportError::AlreadyUndone {
            export_id: export_id.to_string(),
        });
    }
    let mut report = UndoReport {
        export_id: export_id.to_string(),
        restored: 0,
        removed: 0,
        moved_back: 0,
        errors: Vec::new(),
    };
    for op in log.operations.iter().rev() {
        match undo_one(fs, op) {
            Ok(Undone::Restored) => report.restored += 1,
            Ok(Undone::Removed) => report.removed += 1,
            Ok(Undone::MovedBack) => report.moved_back += 1,
            Ok(Undone::Nothing) => {}
            Err(error) => report.errors.push(error),
        }
    }
    append_undo(&path, &env.clock.now_utc().to_string())?;
    tracing::info!(
        stage = "export_undo",
        restored = report.restored,
        removed = report.removed,
        moved_back = report.moved_back,
        errors = report.errors.len(),
        "stage end"
    );
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::CancelToken;
    use crate::export::{
        ExportFrame, ExportOptions, ExportSource, OwnedProps, RealFs, Target, list_exports,
        new_sidecar, plan_export, run_export,
    };
    use crate::ingest::{FileRef, Format, FrameId, Role, ShootId};
    use crate::journal::{FrameDecision, Label, Source};
    use crate::progress::NoProgress;
    use crate::rank::Flag;

    fn frame(i: u32, name: &str) -> ExportFrame {
        ExportFrame {
            index: i,
            frame_id: FrameId(format!("{i:032x}")),
            files: vec![FileRef {
                path: name.into(),
                format: Format::Cr3,
                role: Role::Primary,
            }],
            decision: FrameDecision {
                flag: Flag::Pick,
                stars: 2,
                label: Some(Label::Blue),
                source: Source::User,
            },
        }
    }

    #[test]
    fn an_export_is_undone_once_and_a_changed_file_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shoot");
        RealFs.create_dir_all(&root).unwrap();
        for name in ["IMG_0001.CR3", "IMG_0002.CR3", "IMG_0003.CR3"] {
            RealFs.write_new(&root.join(name), name.as_bytes()).unwrap();
        }
        let prior = new_sidecar(
            &OwnedProps {
                rating: 5,
                label: None,
            },
            Target::Lightroom,
        );
        RealFs
            .write_new(&root.join("IMG_0002.xmp"), &prior)
            .unwrap();
        let source = ExportSource {
            shoot_id: ShootId("ab".repeat(16)),
            root: root.clone(),
            frames: vec![
                frame(0, "IMG_0001.CR3"),
                frame(1, "IMG_0002.CR3"),
                frame(2, "IMG_0003.CR3"),
            ],
        };
        let out = dir.path().join("out");
        let opts = ExportOptions {
            copy_to: Some(out.clone()),
            sidecars: Some(crate::export::SidecarPlace::Both),
            ..ExportOptions::default()
        };
        let data = DataDir::under(dir.path().join("data"));
        let env = Env::fixed("2026-01-01T00:00:00.000Z".parse().unwrap());
        let plan = plan_export(&source, &opts, &RealFs).unwrap();
        let report = run_export(
            &plan,
            &data,
            &env,
            &RealFs,
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.export_id, "abababab-0001");
        // Changed by hand after the export: left as it is.
        let edited = out.join("IMG_0003.xmp");
        RealFs.replace(&edited, b"edited").unwrap();

        let undone = undo_export(&data, "abababab-0001", &env, &RealFs).unwrap();
        assert_eq!(undone.restored, 2, "the source and the destination merge");
        assert_eq!(undone.errors.len(), 1);
        assert_eq!(undone.errors[0].code, "undo_conflict");
        assert_eq!(
            undone.errors[0].message,
            format!(
                "{} changed after the export; left as it is.",
                edited.display()
            )
        );
        assert_eq!(RealFs.read(&root.join("IMG_0002.xmp")).unwrap(), prior);
        assert!(RealFs.meta(&root.join("IMG_0001.xmp")).unwrap().is_none());
        assert!(RealFs.meta(&out.join("IMG_0001.CR3")).unwrap().is_none());
        assert_eq!(RealFs.read(&edited).unwrap(), b"edited");
        for name in ["IMG_0001.CR3", "IMG_0002.CR3", "IMG_0003.CR3"] {
            assert_eq!(RealFs.read(&root.join(name)).unwrap(), name.as_bytes());
        }

        assert_eq!(
            undo_export(&data, "abababab-0001", &env, &RealFs).unwrap_err(),
            ExportError::AlreadyUndone {
                export_id: "abababab-0001".into()
            }
        );
        assert_eq!(
            undo_export(&data, "abababab-0002", &env, &RealFs)
                .unwrap_err()
                .code(),
            "not_found"
        );
        let listed = list_exports(&data, &source.shoot_id).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].undone);
        assert_eq!(listed[0].operations, plan.document().copies + 6);
    }

    #[test]
    fn a_move_is_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shoot");
        RealFs.create_dir_all(&root).unwrap();
        RealFs
            .write_new(&root.join("IMG_0001.CR3"), b"raw")
            .unwrap();
        let source = ExportSource {
            shoot_id: ShootId("cd".repeat(16)),
            root: root.clone(),
            frames: vec![frame(0, "IMG_0001.CR3")],
        };
        let out = dir.path().join("out");
        let opts = ExportOptions {
            move_to: Some(out.clone()),
            ..ExportOptions::default()
        };
        let data = DataDir::under(dir.path().join("data"));
        let env = Env::fixed("2026-01-01T00:00:00.000Z".parse().unwrap());
        let plan = plan_export(&source, &opts, &RealFs).unwrap();
        let report = run_export(
            &plan,
            &data,
            &env,
            &RealFs,
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!((report.moved, report.written), (1, 1));
        assert!(RealFs.meta(&root.join("IMG_0001.CR3")).unwrap().is_none());
        let undone = undo_export(&data, &report.export_id, &env, &RealFs).unwrap();
        assert_eq!((undone.moved_back, undone.removed), (1, 1));
        assert!(undone.errors.is_empty());
        assert_eq!(RealFs.read(&root.join("IMG_0001.CR3")).unwrap(), b"raw");
        assert!(RealFs.meta(&out.join("IMG_0001.CR3")).unwrap().is_none());
    }
}
