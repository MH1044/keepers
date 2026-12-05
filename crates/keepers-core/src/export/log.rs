//! The export log, `data/exports/<shoot>/<export_id>.jsonl`: one JSON object per line, the first
//! naming the export, then one line per operation (absolute native paths and SHA-256), appended
//! and synced as each operation finishes, and an `undo` line once the export is undone. Undo reads
//! it back; `keepers export list` summarises every log of a shoot.
//!
//! `export_id` is the shoot id's first 8 hex digits, `-`, then a 4-digit number one above the
//! highest of that shoot's logs (`5c1f0e9a-0001`): unique, sortable, and no clock is needed.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::fs::{append_log, create_log, is_file, list_names, read_log_text};
use super::{ExportError, ExportSummary, Target};
use crate::ingest::ShootId;
use crate::paths::DataDir;

/// How a move was made: a rename on one volume, else a verified copy and a delete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MoveMethod {
    Rename,
    CopyDelete,
}

/// One line of an export log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum LogLine {
    Export {
        export_id: String,
        shoot_id: String,
        target: Target,
        plan_id: String,
        ts: String,
    },
    SidecarCreate {
        seq: u32,
        path: String,
        sha256: String,
    },
    SidecarMerge {
        seq: u32,
        path: String,
        backup: String,
        sha256_before: String,
        sha256_after: String,
    },
    Copy {
        seq: u32,
        from: String,
        to: String,
        sha256: String,
    },
    Move {
        seq: u32,
        from: String,
        to: String,
        sha256: String,
        method: MoveMethod,
    },
    Undo {
        ts: String,
    },
}

impl LogLine {
    fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a log line serialises")
    }
}

/// A path as the log writes it: the native path as text.
pub(crate) fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `data/exports/`.
fn exports_dir(data: &DataDir) -> PathBuf {
    data.data.join("exports")
}

/// `data/exports/<shoot>/`.
fn shoot_logs(data: &DataDir, shoot: &ShootId) -> PathBuf {
    exports_dir(data).join(&shoot.0)
}

/// `data/backups/<shoot>/<export_id>/`, where an export keeps the sidecars it changed.
pub(crate) fn backup_dir(data: &DataDir, shoot: &ShootId, export_id: &str) -> PathBuf {
    data.data.join("backups").join(&shoot.0).join(export_id)
}

/// The shoot id's first 8 characters, the first part of its export ids.
fn id_prefix(shoot: &ShootId) -> &str {
    shoot.0.get(..8).unwrap_or(&shoot.0)
}

/// The number of an export id or log name (`5c1f0e9a-0007` or `5c1f0e9a-0007.jsonl` → 7).
fn number_of(name: &str) -> Option<u32> {
    let stem = name.strip_suffix(".jsonl").unwrap_or(name);
    let (_, digits) = stem.rsplit_once('-')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn io_error(what: &str, e: &io::Error) -> ExportError {
    ExportError::Io(format!("The export log could not be {what}: {e}."))
}

/// An open export log.
#[derive(Debug)]
pub(crate) struct ExportLog {
    path: PathBuf,
    export_id: String,
}

impl ExportLog {
    /// Creates the log of a new export with its first line; its id is one above the highest of
    /// the shoot's logs (and above any created meanwhile by another run).
    pub(crate) fn create(
        data: &DataDir,
        shoot: &ShootId,
        target: Target,
        plan_id: &str,
        ts: &str,
    ) -> Result<ExportLog, ExportError> {
        let dir = shoot_logs(data, shoot);
        let prefix = id_prefix(shoot);
        let highest = list_names(&dir)
            .map_err(|e| io_error("read", &e))?
            .iter()
            .filter(|n| n.starts_with(&format!("{prefix}-")) && n.ends_with(".jsonl"))
            .filter_map(|n| number_of(n))
            .max()
            .unwrap_or(0);
        let mut n = highest + 1;
        loop {
            let export_id = format!("{prefix}-{n:04}");
            let path = dir.join(format!("{export_id}.jsonl"));
            let first = LogLine::Export {
                export_id: export_id.clone(),
                shoot_id: shoot.0.clone(),
                target,
                plan_id: plan_id.to_string(),
                ts: ts.to_string(),
            };
            match create_log(&path, &first.to_json()) {
                Ok(()) => return Ok(ExportLog { path, export_id }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(io_error("written", &e)),
            }
        }
    }

    pub(crate) fn export_id(&self) -> &str {
        &self.export_id
    }

    /// Appends one line and syncs it.
    pub(crate) fn append(&self, line: &LogLine) -> Result<(), ExportError> {
        append_log(&self.path, &line.to_json()).map_err(|e| io_error("written", &e))
    }
}

/// A log read back.
#[derive(Debug)]
pub(crate) struct ReadLog {
    /// The first line's fields, when it was read.
    pub(crate) target: Option<Target>,
    pub(crate) created: String,
    /// Operation lines in file order.
    pub(crate) operations: Vec<LogLine>,
    /// Whether an `undo` line is there.
    pub(crate) undone: bool,
}

/// Reads a log; lines that are not valid JSON (a torn write) or not a known line are skipped.
pub(crate) fn read_log(path: &Path) -> Result<ReadLog, ExportError> {
    let text = read_log_text(path).map_err(|e| io_error("read", &e))?;
    let mut log = ReadLog {
        target: None,
        created: String::new(),
        operations: Vec::new(),
        undone: false,
    };
    for raw in text.lines() {
        let Ok(line) = serde_json::from_str::<LogLine>(raw) else {
            continue;
        };
        match line {
            LogLine::Export { target, ts, .. } => {
                log.target = Some(target);
                log.created = ts;
            }
            LogLine::Undo { .. } => log.undone = true,
            op => log.operations.push(op),
        }
    }
    Ok(log)
}

/// Appends the `undo` line to a log.
pub(crate) fn append_undo(path: &Path, ts: &str) -> Result<(), ExportError> {
    let line = LogLine::Undo { ts: ts.to_string() };
    append_log(path, &line.to_json()).map_err(|e| io_error("written", &e))
}

/// The log of an export, wherever its shoot is; `NotFound` for an id that names none.
pub(crate) fn find_log(data: &DataDir, export_id: &str) -> Result<PathBuf, ExportError> {
    let not_found = || ExportError::NotFound {
        export_id: export_id.to_string(),
    };
    // An id is `<prefix>-<number>`; anything else (a path, a dot) names no export.
    let well_formed = number_of(export_id).is_some()
        && export_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let Some((prefix, _)) = export_id.rsplit_once('-').filter(|_| well_formed) else {
        return Err(not_found());
    };
    let shoots = list_names(&exports_dir(data)).map_err(|e| io_error("read", &e))?;
    shoots
        .iter()
        .filter(|shoot| shoot.starts_with(prefix))
        .map(|shoot| {
            exports_dir(data)
                .join(shoot)
                .join(format!("{export_id}.jsonl"))
        })
        .find(|path| is_file(path))
        .ok_or_else(not_found)
}

/// Every export of a shoot, oldest first.
pub fn list_exports(data: &DataDir, shoot: &ShootId) -> Result<Vec<ExportSummary>, ExportError> {
    let dir = shoot_logs(data, shoot);
    let mut logs: Vec<(u32, String)> = list_names(&dir)
        .map_err(|e| io_error("read", &e))?
        .into_iter()
        .filter(|n| n.ends_with(".jsonl"))
        .filter_map(|n| number_of(&n).map(|k| (k, n)))
        .collect();
    logs.sort();
    let mut out = Vec::with_capacity(logs.len());
    for (_, name) in logs {
        let path = dir.join(&name);
        if !is_file(&path) {
            continue;
        }
        let log = read_log(&path)?;
        let Some(target) = log.target else {
            continue;
        };
        out.push(ExportSummary {
            export_id: name.trim_end_matches(".jsonl").to_string(),
            target,
            created: log.created,
            operations: log.operations.len() as u32,
            undone: log.undone,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{ExportFs, RealFs};

    fn shoot() -> ShootId {
        ShootId("5c1f0e9a2b7d4c61a0e3f9b28d7c4e15".into())
    }

    #[test]
    fn lines_are_written_as_the_spec_shows() {
        let lines = [
            (
                LogLine::Export {
                    export_id: "5c1f0e9a-0001".into(),
                    shoot_id: "s".into(),
                    target: Target::Lightroom,
                    plan_id: "p".into(),
                    ts: "t".into(),
                },
                r#"{"op":"export","export_id":"5c1f0e9a-0001","shoot_id":"s","target":"lightroom","plan_id":"p","ts":"t"}"#,
            ),
            (
                LogLine::SidecarCreate {
                    seq: 1,
                    path: "a".into(),
                    sha256: "h".into(),
                },
                r#"{"op":"sidecar_create","seq":1,"path":"a","sha256":"h"}"#,
            ),
            (
                LogLine::SidecarMerge {
                    seq: 2,
                    path: "a".into(),
                    backup: "b".into(),
                    sha256_before: "x".into(),
                    sha256_after: "y".into(),
                },
                r#"{"op":"sidecar_merge","seq":2,"path":"a","backup":"b","sha256_before":"x","sha256_after":"y"}"#,
            ),
            (
                LogLine::Copy {
                    seq: 3,
                    from: "f".into(),
                    to: "t".into(),
                    sha256: "h".into(),
                },
                r#"{"op":"copy","seq":3,"from":"f","to":"t","sha256":"h"}"#,
            ),
            (
                LogLine::Move {
                    seq: 4,
                    from: "f".into(),
                    to: "t".into(),
                    sha256: "h".into(),
                    method: MoveMethod::Rename,
                },
                r#"{"op":"move","seq":4,"from":"f","to":"t","sha256":"h","method":"rename"}"#,
            ),
            (
                LogLine::Undo { ts: "t".into() },
                r#"{"op":"undo","ts":"t"}"#,
            ),
        ];
        for (line, json) in lines {
            assert_eq!(line.to_json(), json);
            assert_eq!(serde_json::from_str::<LogLine>(json).unwrap(), line);
        }
        assert_eq!(
            serde_json::to_string(&MoveMethod::CopyDelete).unwrap(),
            "\"copy_delete\""
        );
    }

    #[test]
    fn export_ids_number_one_above_the_highest_log() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let first = ExportLog::create(&data, &shoot(), Target::Darktable, "p1", "t1").unwrap();
        assert_eq!(first.export_id(), "5c1f0e9a-0001");
        let second = ExportLog::create(&data, &shoot(), Target::Lightroom, "p2", "t2").unwrap();
        assert_eq!(second.export_id(), "5c1f0e9a-0002");
        // A gap (a log removed by hand) is not filled: the next is above the highest.
        let logs = dir.path().join("exports").join(&shoot().0);
        RealFs.remove(&logs.join("5c1f0e9a-0001.jsonl")).unwrap();
        let third = ExportLog::create(&data, &shoot(), Target::Lightroom, "p3", "t3").unwrap();
        assert_eq!(third.export_id(), "5c1f0e9a-0003");
        assert_eq!(number_of("5c1f0e9a-0012.jsonl"), Some(12));
        assert_eq!(number_of("5c1f0e9a-12345"), Some(12345));
        assert_eq!(number_of("notes.txt"), None);
        assert_eq!(number_of("5c1f0e9a-"), None);
    }

    #[test]
    fn logs_are_found_read_listed_and_marked_undone() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let log = ExportLog::create(
            &data,
            &shoot(),
            Target::CaptureOne,
            "p",
            "2026-01-01T00:00:00.000Z",
        )
        .unwrap();
        log.append(&LogLine::SidecarCreate {
            seq: 1,
            path: "a".into(),
            sha256: "h".into(),
        })
        .unwrap();
        log.append(&LogLine::Copy {
            seq: 2,
            from: "f".into(),
            to: "t".into(),
            sha256: "h".into(),
        })
        .unwrap();
        let path = find_log(&data, "5c1f0e9a-0001").unwrap();
        let read = read_log(&path).unwrap();
        assert_eq!(read.operations.len(), 2);
        assert!(!read.undone);
        for missing in ["5c1f0e9a-0002", "deadbeef-0001", "../x", "5c1f0e9a", ""] {
            assert_eq!(
                find_log(&data, missing).unwrap_err().code(),
                "not_found",
                "{missing:?}"
            );
        }
        let listed = list_exports(&data, &shoot()).unwrap();
        assert_eq!(
            listed,
            [ExportSummary {
                export_id: "5c1f0e9a-0001".into(),
                target: Target::CaptureOne,
                created: "2026-01-01T00:00:00.000Z".into(),
                operations: 2,
                undone: false,
            }]
        );
        append_undo(&path, "2026-01-02T00:00:00.000Z").unwrap();
        assert!(read_log(&path).unwrap().undone);
        assert!(list_exports(&data, &shoot()).unwrap()[0].undone);
        assert!(
            list_exports(&data, &ShootId("0".repeat(32)))
                .unwrap()
                .is_empty()
        );
    }
}
