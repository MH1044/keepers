//! The decision journal, `decisions/<shoot_id>.jsonl`: the only precious state, append-only
//! (ADR-0003). This version writes the `shoot` and `frames_added` events and reads back what the
//! shoot index needs.

pub mod append;
pub mod event;

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;

pub use event::{Event, JOURNAL_VERSION, Line, app_name};

use crate::ingest::{FrameId, ShootId};
use crate::paths::DataDir;

/// What the shoot index needs from one journal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    /// Every frame of the shoot (`shoot` plus all `frames_added`).
    pub frames: BTreeSet<FrameId>,
    /// `ts` of the `shoot` line (else of the first valid line).
    pub first_seen: String,
    /// `ts` of the last valid line.
    pub last_ts: String,
    /// The largest `seq`.
    pub max_seq: u64,
}

/// Reads a journal. `None` when it is missing or holds no valid line. Lines that are not valid
/// JSON (a torn write) are skipped with a warning, wherever they are.
pub(crate) fn read_summary(path: &Path) -> io::Result<Option<Summary>> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut summary: Option<Summary> = None;
    let mut skipped = 0usize;
    for raw in text.split('\n') {
        if raw.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
            skipped += 1;
            continue;
        };
        let s = summary.get_or_insert_with(Summary::default);
        let ts = value["ts"].as_str().unwrap_or_default().to_string();
        if let Some(seq) = value["seq"].as_u64() {
            s.max_seq = s.max_seq.max(seq);
        }
        let kind = value["type"].as_str().unwrap_or_default();
        if (kind == "shoot" || kind == "frames_added")
            && let Some(frames) = value["frames"].as_array()
        {
            s.frames.extend(
                frames
                    .iter()
                    .filter_map(|f| f.as_str())
                    .map(|f| FrameId(f.to_string())),
            );
        }
        if kind == "shoot" || s.first_seen.is_empty() {
            s.first_seen = ts.clone();
        }
        s.last_ts = ts;
    }
    if skipped > 0 {
        tracing::warn!(
            skipped,
            "journal lines that are not valid JSON were skipped"
        );
    }
    Ok(summary)
}

/// Every journal under `data/decisions/`, sorted by shoot id.
pub(crate) fn summaries(data: &DataDir) -> io::Result<Vec<(ShootId, Summary)>> {
    let entries = match fs::read_dir(data.decisions_dir()) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut names = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            names.push((stem.to_string(), path.clone()));
        }
    }
    names.sort();
    let mut out = Vec::new();
    for (stem, path) in names {
        if let Some(summary) = read_summary(&path)? {
            out.push((ShootId(stem), summary));
        }
    }
    Ok(out)
}

/// Records a scan: a `shoot` line at `seq` 0 when the journal does not exist yet (with every
/// frame), otherwise one `frames_added` line with the frames new to the shoot, if any.
pub(crate) fn record_scan(
    data: &DataDir,
    shoot: &ShootId,
    all_frames: &[FrameId],
    added: &[FrameId],
    ts: &str,
) -> io::Result<()> {
    let path = data.journal_path(shoot);
    let line = match read_summary(&path)? {
        None => Line {
            v: JOURNAL_VERSION,
            seq: 0,
            ts: ts.to_string(),
            event: Event::Shoot {
                shoot_id: shoot.clone(),
                app: app_name(),
                frames: all_frames.to_vec(),
            },
        },
        Some(_) if added.is_empty() => return Ok(()),
        Some(summary) => Line {
            v: JOURNAL_VERSION,
            seq: summary.max_seq + 1,
            ts: ts.to_string(),
            event: Event::FramesAdded {
                frames: added.to_vec(),
            },
        },
    };
    append::append(&path, &line)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: &[&str]) -> Vec<FrameId> {
        n.iter().map(|s| FrameId(s.repeat(32))).collect()
    }

    #[test]
    fn a_new_shoot_then_frames_added() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId("5".repeat(32));
        record_scan(
            &data,
            &shoot,
            &ids(&["a", "b"]),
            &[],
            "2026-01-01T00:00:00.000Z",
        )
        .unwrap();
        record_scan(
            &data,
            &shoot,
            &ids(&["a", "b"]),
            &[],
            "2026-01-02T00:00:00.000Z",
        )
        .unwrap();
        record_scan(
            &data,
            &shoot,
            &ids(&["a", "b", "c"]),
            &ids(&["c"]),
            "2026-01-03T00:00:00.000Z",
        )
        .unwrap();
        let text = fs::read_to_string(data.journal_path(&shoot)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0]
                .starts_with(r#"{"v":1,"seq":0,"ts":"2026-01-01T00:00:00.000Z","type":"shoot""#)
        );
        assert!(lines[1].starts_with(
            r#"{"v":1,"seq":1,"ts":"2026-01-03T00:00:00.000Z","type":"frames_added""#
        ));
        let all = summaries(&data).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, shoot);
        assert_eq!(all[0].1.frames.len(), 3);
        assert_eq!(all[0].1.first_seen, "2026-01-01T00:00:00.000Z");
        assert_eq!(all[0].1.last_ts, "2026-01-03T00:00:00.000Z");
    }

    #[test]
    fn torn_lines_are_skipped_on_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.jsonl");
        fs::write(
            &path,
            "{\"v\":1,\"seq\":0,\"ts\":\"t0\",\"type\":\"shoot\",\"frames\":[\"f\"]}\n{\"v\":1,\"se",
        )
        .unwrap();
        let s = read_summary(&path).unwrap().unwrap();
        assert_eq!(s.max_seq, 0);
        assert_eq!(s.frames.len(), 1);
        assert!(
            read_summary(&dir.path().join("missing.jsonl"))
                .unwrap()
                .is_none()
        );
    }
}
