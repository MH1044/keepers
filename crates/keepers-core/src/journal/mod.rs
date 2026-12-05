//! The decision journal, `decisions/<shoot_id>.jsonl`: the only precious state, append-only
//! (ADR-0003). It records the shoot and its frames, every user decision, undo and redo, and the
//! cull settings in use; replaying it gives each frame's effective decision.

pub mod append;
pub mod event;
pub mod replay;

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

pub use event::{AcceptItem, EventBody, JOURNAL_VERSION, Label, Line, app_name};
pub use replay::{FrameDecision, Replay, Source, effective};

pub use crate::rank::{CullSettings, Flag};

use crate::env::Clock;
use crate::ingest::{FrameId, ShootId};
use crate::paths::DataDir;

/// A journal could not be used.
#[derive(Debug)]
pub enum JournalError {
    /// The file could not be read or written.
    Io(io::Error),
    /// The journal holds an event of a newer format: it is read-only.
    NewerFormat,
    /// No decision is left to undo.
    NothingToUndo,
    /// No undone decision is left to redo.
    NothingToRedo,
}

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JournalError::Io(e) => {
                write!(f, "The decision journal could not be read or written: {e}.")
            }
            JournalError::NewerFormat => {
                f.write_str("This shoot was saved by a newer Keepers. Update Keepers to edit it.")
            }
            JournalError::NothingToUndo => f.write_str("Nothing to undo."),
            JournalError::NothingToRedo => f.write_str("Nothing to redo."),
        }
    }
}

impl std::error::Error for JournalError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            JournalError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for JournalError {
    fn from(e: io::Error) -> Self {
        JournalError::Io(e)
    }
}

/// Serialises every write to any journal in this process: a decision taken in the app and a scan
/// recording new frames can run on different threads, and each line must take the next free
/// `seq` of the file as it is when the line is written.
static WRITES: Mutex<()> = Mutex::new(());

fn writes() -> MutexGuard<'static, ()> {
    WRITES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The journal file's length; 0 when it does not exist.
fn file_len(path: &Path) -> io::Result<u64> {
    match fs::metadata(path) {
        Ok(meta) => Ok(meta.len()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e),
    }
}

/// One shoot's journal: its path and its replayed state, kept current after every append.
#[derive(Clone, Debug)]
pub struct Journal {
    path: PathBuf,
    replay: Replay,
    /// The file's length when it was last read or written; another length means another
    /// writer appended since, and the file is read again before the next write.
    len: u64,
}

impl Journal {
    /// Opens and replays a journal; a missing file is an empty journal (nothing is created).
    pub fn open(path: &Path) -> Result<Journal, JournalError> {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(JournalError::Io(e)),
        };
        Ok(Journal {
            path: path.to_path_buf(),
            replay: Replay::parse(&String::from_utf8_lossy(&bytes)),
            len: bytes.len() as u64,
        })
    }

    /// Reads the file again when another writer appended to it since this journal last read or
    /// wrote it, so the next line follows that writer's lines. Called with the write lock held.
    fn refresh(&mut self) -> Result<(), JournalError> {
        if file_len(&self.path)? != self.len {
            *self = Journal::open(&self.path)?;
        }
        Ok(())
    }

    /// The journal file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The replayed state.
    pub fn replay(&self) -> &Replay {
        &self.replay
    }

    /// Appends one event at `next_seq` with the clock's time, syncs it to disk and replays it.
    /// Returns its `seq`.
    pub fn append(&mut self, ev: EventBody, clock: &dyn Clock) -> Result<u64, JournalError> {
        let _guard = writes();
        self.refresh()?;
        self.write(ev, None, clock.now_utc().to_string())
    }

    /// Reads the file again from disk, keeping nothing of the replayed state: what a front end
    /// does before it takes over a journal another part of the program may have written to.
    pub fn reload(&mut self) -> Result<(), JournalError> {
        *self = Journal::open(&self.path)?;
        Ok(())
    }

    /// Undoes the latest decision event not undone: appends `{"type":"undo","target":<seq>}`.
    /// Returns the frames of the undone event.
    pub fn undo(&mut self, clock: &dyn Clock) -> Result<Vec<FrameId>, JournalError> {
        let _guard = writes();
        self.refresh()?;
        if self.replay.read_only {
            return Err(JournalError::NewerFormat);
        }
        let (target, frames) = self
            .replay
            .latest_undoable()
            .map(|(seq, body)| (seq, body.decision_frames()))
            .ok_or(JournalError::NothingToUndo)?;
        self.write(
            EventBody::Undo { target },
            None,
            clock.now_utc().to_string(),
        )?;
        Ok(frames)
    }

    /// Redoes the most recently undone event: appends a copy of it with its own `seq` and `ts`
    /// and `"redo":<seq of the original>` last. Returns the frames of the redone event.
    pub fn redo(&mut self, clock: &dyn Clock) -> Result<Vec<FrameId>, JournalError> {
        let _guard = writes();
        self.refresh()?;
        if self.replay.read_only {
            return Err(JournalError::NewerFormat);
        }
        let (original, body) = self
            .replay
            .next_redo()
            .map(|(seq, body)| (seq, body.clone()))
            .ok_or(JournalError::NothingToRedo)?;
        let frames = body.decision_frames();
        self.write(body, Some(original), clock.now_utc().to_string())?;
        Ok(frames)
    }

    /// Writes one line. Refused on a read-only journal, and for an event replay would not
    /// accept as written (it would make the journal read-only for every later run). Called with
    /// the write lock held.
    fn write(
        &mut self,
        body: EventBody,
        redo: Option<u64>,
        ts: String,
    ) -> Result<u64, JournalError> {
        if self.replay.read_only {
            return Err(JournalError::NewerFormat);
        }
        if !body.is_writable() {
            return Err(JournalError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a {} event with a value out of range", body.type_name()),
            )));
        }
        let seq = self.replay.next_seq;
        let line = Line {
            v: JOURNAL_VERSION,
            seq,
            ts,
            body,
            redo,
        };
        append::append(&self.path, &line)?;
        // A length that cannot be read forces a fresh read before the next write.
        self.len = file_len(&self.path).unwrap_or(u64::MAX);
        self.replay.apply(seq, line.body, line.redo);
        self.replay.rebuild();
        Ok(seq)
    }
}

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

fn into_io(e: JournalError) -> io::Error {
    match e {
        JournalError::Io(e) => e,
        other => io::Error::other(other.to_string()),
    }
}

/// Records a scan: a `shoot` line when the journal holds no valid event yet (with every frame),
/// otherwise one `frames_added` line with the frames new to the shoot, if any. A read-only
/// journal (saved by a newer Keepers) is left untouched.
pub(crate) fn record_scan(
    data: &DataDir,
    shoot: &ShootId,
    all_frames: &[FrameId],
    added: &[FrameId],
    ts: &str,
) -> io::Result<()> {
    let _guard = writes();
    let mut journal = Journal::open(&data.journal_path(shoot)).map_err(into_io)?;
    if journal.replay.read_only {
        tracing::warn!("the journal is read-only; the scan records nothing in it");
        return Ok(());
    }
    let body = if journal.replay.is_empty() {
        EventBody::Shoot {
            shoot_id: shoot.clone(),
            app: app_name(),
            frames: all_frames.to_vec(),
        }
    } else if added.is_empty() {
        return Ok(());
    } else {
        EventBody::FramesAdded {
            frames: added.to_vec(),
        }
    };
    journal
        .write(body, None, ts.to_string())
        .map(drop)
        .map_err(into_io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::{FixedClock, Timestamp};

    fn ids(n: &[&str]) -> Vec<FrameId> {
        n.iter().map(|s| FrameId(s.repeat(32))).collect()
    }

    fn clock(text: &str) -> FixedClock {
        FixedClock(text.parse::<Timestamp>().unwrap())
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

    #[test]
    fn decisions_undo_and_redo_append_and_replay() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId("5".repeat(32));
        let frames = ids(&["a", "b"]);
        record_scan(&data, &shoot, &frames, &[], "2026-01-01T00:00:00.000Z").unwrap();
        let path = data.journal_path(&shoot);
        let mut j = Journal::open(&path).unwrap();
        assert_eq!(j.replay().next_seq, 1);
        let c = clock("2026-01-02T03:04:05.006Z");
        let a = frames[0].clone();
        let seq = j
            .append(
                EventBody::Flag {
                    frames: vec![a.clone()],
                    value: Flag::Pick,
                    via: None,
                },
                &c,
            )
            .unwrap();
        assert_eq!(seq, 1);
        j.append(
            EventBody::Stars {
                frames: vec![a.clone()],
                value: 4,
            },
            &c,
        )
        .unwrap();
        j.append(
            EventBody::Label {
                frames: vec![a.clone()],
                value: Some(Label::Red),
            },
            &c,
        )
        .unwrap();
        let before = fs::read(&path).unwrap();
        assert_eq!(j.undo(&c).unwrap(), std::slice::from_ref(&a));
        assert_eq!(j.undo(&c).unwrap(), std::slice::from_ref(&a));
        let d = effective(j.replay(), &a, Flag::None);
        assert_eq!((d.flag, d.stars, d.label), (Flag::Pick, 0, None));
        assert_eq!(j.redo(&c).unwrap(), std::slice::from_ref(&a));
        assert_eq!(effective(j.replay(), &a, Flag::None).stars, 4);
        let after = fs::read(&path).unwrap();
        assert!(after.starts_with(&before), "append-only");
        let text = String::from_utf8(after).unwrap();
        assert_eq!(
            text.lines().last().unwrap(),
            format!(
                r#"{{"v":1,"seq":6,"ts":"2026-01-02T03:04:05.006Z","type":"stars","frames":["{}"],"value":4,"redo":2}}"#,
                a.0
            )
        );
        // Reopening gives the same state.
        let again = Journal::open(&path).unwrap();
        assert_eq!(again.replay(), j.replay());
        j.redo(&c).unwrap();
        assert!(matches!(j.redo(&c), Err(JournalError::NothingToRedo)));
        for _ in 0..3 {
            j.undo(&c).unwrap();
        }
        assert!(matches!(j.undo(&c), Err(JournalError::NothingToUndo)));
        assert_eq!(JournalError::NothingToUndo.to_string(), "Nothing to undo.");
        assert_eq!(JournalError::NothingToRedo.to_string(), "Nothing to redo.");
        // An event replay would refuse is not written.
        let len = fs::metadata(&path).unwrap().len();
        assert!(matches!(
            j.append(
                EventBody::Stars {
                    frames: vec![a],
                    value: 9
                },
                &c
            ),
            Err(JournalError::Io(_))
        ));
        assert_eq!(fs::metadata(&path).unwrap().len(), len);
    }

    #[test]
    fn a_second_writer_never_reuses_a_seq() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId("7".repeat(32));
        let frames = ids(&["a", "b"]);
        record_scan(&data, &shoot, &frames, &[], "2026-01-01T00:00:00.000Z").unwrap();
        let path = data.journal_path(&shoot);
        let c = clock("2026-01-02T00:00:00.000Z");
        let mut first = Journal::open(&path).unwrap();
        let mut second = Journal::open(&path).unwrap();
        let stars = |value| EventBody::Stars {
            frames: vec![frames[0].clone()],
            value,
        };
        assert_eq!(first.append(stars(1), &c).unwrap(), 1);
        // The second journal read the file before that line; it reads it again first.
        assert_eq!(second.append(stars(2), &c).unwrap(), 2);
        // A scan recording a new frame appends behind both.
        record_scan(
            &data,
            &shoot,
            &ids(&["a", "b", "c"]),
            &ids(&["c"]),
            "2026-01-03T00:00:00.000Z",
        )
        .unwrap();
        assert_eq!(first.undo(&c).unwrap(), std::slice::from_ref(&frames[0]));
        assert_eq!(effective(first.replay(), &frames[0], Flag::None).stars, 1);
        let text = fs::read_to_string(&path).unwrap();
        let seqs: Vec<u64> = text
            .lines()
            .map(|l| {
                serde_json::from_str::<serde_json::Value>(l).unwrap()["seq"]
                    .as_u64()
                    .unwrap()
            })
            .collect();
        assert_eq!(seqs, [0, 1, 2, 3, 4]);
        // Reloading gives what the file says.
        second.reload().unwrap();
        assert_eq!(second.replay(), first.replay());
    }

    #[test]
    fn a_newer_journal_is_read_only_and_the_scan_leaves_it() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId("6".repeat(32));
        let path = data.journal_path(&shoot);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = format!(
            "{{\"v\":1,\"seq\":0,\"ts\":\"t\",\"type\":\"shoot\",\"shoot_id\":\"{}\",\"app\":\"keepers 9\",\"frames\":[]}}\n{{\"v\":2,\"seq\":1,\"ts\":\"t\",\"type\":\"rating\"}}\n",
            shoot.0
        );
        fs::write(&path, &text).unwrap();
        record_scan(&data, &shoot, &ids(&["a"]), &ids(&["a"]), "t2").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        let mut j = Journal::open(&path).unwrap();
        assert!(j.replay().read_only);
        let c = clock("2026-01-01T00:00:00.000Z");
        let err = j
            .append(EventBody::Reset { frames: Vec::new() }, &c)
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "This shoot was saved by a newer Keepers. Update Keepers to edit it."
        );
        assert!(matches!(j.undo(&c), Err(JournalError::NewerFormat)));
        assert!(matches!(j.redo(&c), Err(JournalError::NewerFormat)));
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        let missing = Journal::open(&dir.path().join("none.jsonl")).unwrap();
        assert!(missing.replay().is_empty() && !missing.path().exists());
    }
}
