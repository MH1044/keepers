//! The `scores` table (module 02): one row per frame and scorer, holding the scorer's version and
//! its JSON value as text. Scoring reads what is there in one connection, closes it, computes,
//! and writes its results in one transaction afterwards.

use std::collections::BTreeMap;

use rusqlite::params;

use super::{CacheError, ShootCache, open_shoot_db};
use crate::ingest::FrameId;

/// A frame as scoring sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScoringFrame {
    /// Its index in the shoot.
    pub index: u32,
    /// Its identity.
    pub frame_id: FrameId,
    /// The primary file's path relative to the shoot's folder, with `/` (empty if unknown).
    pub path: String,
}

/// One stored score.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StoredScore {
    /// The version of the scorer that wrote it, as stored.
    pub version: i64,
    /// The JSON value as text (empty when values were not asked for).
    pub value: String,
}

/// The frames of a shoot, by index, and the score rows it holds, keyed by (frame id, scorer).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stored {
    pub frames: Vec<ScoringFrame>,
    pub rows: BTreeMap<(String, String), StoredScore>,
}

impl Stored {
    /// The stored row of one frame and scorer.
    pub fn row(&self, frame: &FrameId, scorer: &str) -> Option<&StoredScore> {
        self.rows.get(&(frame.0.clone(), scorer.to_string()))
    }
}

/// Reads every frame (sorted by index, with its primary file's path) and every score row, in one
/// connection that is closed before this returns. With `values` false the JSON text is not read.
pub(crate) fn load(cache: &ShootCache, values: bool) -> Result<Stored, CacheError> {
    let conn = open_shoot_db(&cache.data, &cache.shoot)?;
    let mut stored = Stored::default();
    // A frame's id is its primary file's id, so this join finds exactly the primary.
    let mut stmt = conn.prepare(
        "SELECT fr.idx, fr.frame_id, f.rel_path FROM frames fr
         LEFT JOIN files f ON f.file_id = fr.frame_id
         ORDER BY fr.idx",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ScoringFrame {
            index: r.get::<_, i64>(0)?.max(0) as u32,
            frame_id: FrameId(r.get(1)?),
            path: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
        })
    })?;
    for row in rows {
        stored.frames.push(row?);
    }
    let sql = if values {
        "SELECT frame_id, scorer, version, value FROM scores"
    } else {
        "SELECT frame_id, scorer, version, '' FROM scores"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            StoredScore {
                version: r.get(2)?,
                value: r.get(3)?,
            },
        ))
    })?;
    for row in rows {
        let (frame, scorer, score) = row?;
        stored.rows.insert((frame, scorer), score);
    }
    Ok(stored)
}

/// A score to store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewScore {
    pub frame_id: FrameId,
    pub scorer: String,
    pub version: u32,
    pub value: String,
}

/// Writes scores in one transaction, in the order given, replacing any row of the same frame and
/// scorer. The cull made from the old scores goes with them.
pub(crate) fn store(cache: &ShootCache, rows: &[NewScore]) -> Result<(), CacheError> {
    let mut conn = open_shoot_db(&cache.data, &cache.shoot)?;
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM cull", [])?;
    {
        let mut insert = tx.prepare(
            "INSERT OR REPLACE INTO scores (frame_id, scorer, version, value)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        for row in rows {
            insert.execute(params![
                row.frame_id.0,
                row.scorer,
                i64::from(row.version),
                row.value
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{Contents, FileRow, FrameRow};
    use super::*;
    use crate::env::Env;
    use crate::ingest::exif::FrameExif;
    use crate::ingest::{FileId, Format, Role, ShootId};
    use crate::paths::DataDir;

    fn id(c: char) -> String {
        c.to_string().repeat(32)
    }

    /// A frame `c` with one primary file `<c>.jpg` that is its own preview.
    fn frame(c: char, idx: u32, offset: u64, orientation: u8) -> (FileRow, FrameRow) {
        let file = FileRow {
            file_id: FileId(id(c)),
            frame_id: FrameId(id(c)),
            rel_path: format!("{c}.jpg"),
            format: Format::Jpeg,
            role: Role::Primary,
            size: 100,
            mtime_ns: 1,
        };
        let row = FrameRow {
            frame_id: FrameId(id(c)),
            idx,
            exif: FrameExif {
                orientation,
                ..FrameExif::default()
            },
            preview_file_id: FileId(id(c)),
            preview_offset: offset,
            preview_length: 50,
            preview_source: "jpeg:file".into(),
            preview_w: 4,
            preview_h: 3,
            thumb_ok: false,
        };
        (file, row)
    }

    fn contents(frames: &[(FileRow, FrameRow)]) -> Contents {
        Contents {
            files: frames.iter().map(|(f, _)| f.clone()).collect(),
            frames: frames.iter().map(|(_, r)| r.clone()).collect(),
            errors: Vec::new(),
        }
    }

    fn score_all(cache: &ShootCache, frames: &[char]) {
        let rows: Vec<NewScore> = frames
            .iter()
            .flat_map(|&c| {
                ["sharpness", "noise"].map(|scorer| NewScore {
                    frame_id: FrameId(id(c)),
                    scorer: scorer.into(),
                    version: 1,
                    value: format!("{{\"of\":\"{c}\"}}"),
                })
            })
            .collect();
        store(cache, &rows).unwrap();
    }

    fn scored_frames(cache: &ShootCache) -> Vec<String> {
        let stored = load(cache, false).unwrap();
        let mut frames: Vec<String> = stored
            .rows
            .keys()
            .map(|(f, _)| f[..1].to_string())
            .collect();
        frames.dedup();
        frames
    }

    #[test]
    fn rows_read_back_with_frames_by_index_and_primary_paths() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId(id('s'));
        let frames = [frame('b', 0, 0, 1), frame('a', 1, 0, 1)];
        super::super::store(&data, &shoot, "root", &contents(&frames)).unwrap();
        let cache = ShootCache::open(&data, &shoot, &Env::system()).unwrap();
        score_all(&cache, &['a']);
        let stored = load(&cache, true).unwrap();
        let listed: Vec<(u32, &str)> = stored
            .frames
            .iter()
            .map(|f| (f.index, f.path.as_str()))
            .collect();
        assert_eq!(listed, [(0, "b.jpg"), (1, "a.jpg")]);
        let row = stored.row(&FrameId(id('a')), "noise").unwrap();
        assert_eq!(
            row,
            &StoredScore {
                version: 1,
                value: "{\"of\":\"a\"}".into()
            }
        );
        assert!(stored.row(&FrameId(id('b')), "noise").is_none());
        let bare = load(&cache, false).unwrap();
        assert_eq!(bare.row(&FrameId(id('a')), "noise").unwrap().value, "");
    }

    #[test]
    fn a_rescan_drops_the_scores_of_removed_and_changed_frames_only() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId(id('s'));
        let cache = ShootCache::open(&data, &shoot, &Env::system()).unwrap();
        let rescan = |frames: &[(FileRow, FrameRow)]| {
            super::super::store(&data, &shoot, "root", &contents(frames)).unwrap();
        };
        let all = ['a', 'b', 'c', 'd', 'e'];
        rescan(&all.map(|c| frame(c, c as u32 - 'a' as u32, 0, 1)));
        score_all(&cache, &all);
        assert_eq!(scored_frames(&cache), ["a", "b", "c", "d", "e"]);

        // Same previews, new indices, and an EXIF-only change: the scores stay.
        let mut moved = frame('a', 3, 0, 1);
        moved.1.exif.make = Some("Changed".into());
        rescan(&[
            moved,
            frame('b', 0, 0, 1),
            frame('c', 1, 0, 1),
            frame('d', 2, 0, 1),
            frame('e', 4, 0, 1),
        ]);
        assert_eq!(scored_frames(&cache), ["a", "b", "c", "d", "e"]);

        // b's preview moved, c turned, d's preview is now another file, e is gone.
        let mut d = frame('d', 3, 0, 1);
        d.1.preview_file_id = FileId(id('x'));
        let mut b = frame('b', 1, 0, 1);
        b.1.preview_length = 60;
        rescan(&[frame('a', 0, 0, 1), b, frame('c', 2, 0, 6), d]);
        assert_eq!(scored_frames(&cache), ["a"]);
        let stored = load(&cache, false).unwrap();
        assert_eq!(stored.rows.len(), 2, "both of a's rows are kept");

        // An offset change counts too.
        score_all(&cache, &['b']);
        rescan(&[frame('a', 0, 0, 1), frame('b', 1, 8, 1)]);
        assert_eq!(scored_frames(&cache), ["a"]);
    }
}
