//! Appending to a journal: UTF-8, one JSON object per line, LF, `fsync` after each append, and a
//! newline first when the file does not end in one (a torn last line stays a line of its own).

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::event::Line;

/// Appends one line and syncs it to disk.
pub fn append(path: &Path, line: &Line) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(path)?;
    let len = file.metadata()?.len();
    let mut text = String::new();
    if len > 0 {
        let mut last = [0u8; 1];
        file.seek(SeekFrom::Start(len - 1))?;
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            text.push('\n');
        }
    }
    text.push_str(&line.to_json());
    text.push('\n');
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::event::{EventBody, JOURNAL_VERSION};

    fn line(seq: u64) -> Line {
        Line {
            v: JOURNAL_VERSION,
            seq,
            ts: "2026-01-01T00:00:00.000Z".into(),
            body: EventBody::FramesAdded { frames: Vec::new() },
            redo: None,
        }
    }

    #[test]
    fn appends_lines_and_repairs_a_missing_newline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("decisions").join("s.jsonl");
        append(&path, &line(0)).unwrap();
        let first = fs::read_to_string(&path).unwrap();
        assert!(first.ends_with('\n'));
        // A torn write left a partial line without its newline.
        let mut torn = first.clone();
        torn.push_str("{\"v\":1,\"se");
        fs::write(&path, &torn).unwrap();
        append(&path, &line(1)).unwrap();
        let after = fs::read_to_string(&path).unwrap();
        assert!(
            after.starts_with(&torn),
            "the old file is a prefix of the new one"
        );
        assert_eq!(after.lines().count(), 3);
        assert!(after.lines().last().unwrap().contains("\"seq\":1"));
    }
}
