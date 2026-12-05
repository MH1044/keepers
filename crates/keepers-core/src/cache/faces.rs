//! The `faces` table (module 03): one row per detected face with its box, measurements and eye
//! state, and never a face vector. A frame's rows are written together with its `faces@1` score
//! row, in one transaction, so the two always agree.

use std::collections::BTreeMap;

use rusqlite::params;

use super::{CacheError, ShootCache, open_shoot_db};
use crate::ingest::FrameId;

/// One `faces` row.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FaceRow {
    pub n: u32,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub det_score: f64,
    pub sharpness: Option<f64>,
    pub ear_left: Option<f64>,
    pub ear_right: Option<f64>,
    pub eyes: String,
    pub version: u32,
}

/// What one frame's face check stores: its `faces@1` value (JSON text) and its faces.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NewFrameFaces {
    pub frame_id: FrameId,
    pub scorer: &'static str,
    pub version: u32,
    pub value: String,
    pub faces: Vec<FaceRow>,
}

/// Every frame's face rows, keyed by frame id, each list by `n`.
pub(crate) fn load(cache: &ShootCache) -> Result<BTreeMap<String, Vec<FaceRow>>, CacheError> {
    let conn = open_shoot_db(&cache.data, &cache.shoot)?;
    let mut stmt = conn.prepare(
        "SELECT frame_id, n, x, y, w, h, det_score, sharpness, ear_left, ear_right, eyes, version
         FROM faces ORDER BY frame_id, n",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            FaceRow {
                n: r.get::<_, i64>(1)?.clamp(0, i64::from(u32::MAX)) as u32,
                x: r.get(2)?,
                y: r.get(3)?,
                w: r.get(4)?,
                h: r.get(5)?,
                det_score: r.get(6)?,
                sharpness: r.get(7)?,
                ear_left: r.get(8)?,
                ear_right: r.get(9)?,
                eyes: r.get(10)?,
                version: r.get::<_, i64>(11)?.clamp(0, i64::from(u32::MAX)) as u32,
            },
        ))
    })?;
    let mut out: BTreeMap<String, Vec<FaceRow>> = BTreeMap::new();
    for row in rows {
        let (frame, face) = row?;
        out.entry(frame).or_default().push(face);
    }
    Ok(out)
}

/// Replaces each frame's faces and its score row, all in one transaction. The cull made from the
/// old faces goes with them.
pub(crate) fn store(cache: &ShootCache, frames: &[NewFrameFaces]) -> Result<(), CacheError> {
    let mut conn = open_shoot_db(&cache.data, &cache.shoot)?;
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM cull", [])?;
    {
        let mut clear = tx.prepare("DELETE FROM faces WHERE frame_id = ?1")?;
        let mut insert = tx.prepare(
            "INSERT INTO faces (frame_id, n, x, y, w, h, det_score, sharpness, ear_left,
                ear_right, eyes, version)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )?;
        let mut score = tx.prepare(
            "INSERT OR REPLACE INTO scores (frame_id, scorer, version, value)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        for frame in frames {
            clear.execute(params![frame.frame_id.0])?;
            for f in &frame.faces {
                insert.execute(params![
                    frame.frame_id.0,
                    i64::from(f.n),
                    f.x,
                    f.y,
                    f.w,
                    f.h,
                    f.det_score,
                    f.sharpness,
                    f.ear_left,
                    f.ear_right,
                    f.eyes,
                    i64::from(f.version)
                ])?;
            }
            score.execute(params![
                frame.frame_id.0,
                frame.scorer,
                i64::from(frame.version),
                frame.value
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
    use crate::cache::scores;
    use crate::env::Env;
    use crate::ingest::exif::FrameExif;
    use crate::ingest::{FileId, Format, Role, ShootId};
    use crate::paths::DataDir;

    fn id(c: char) -> String {
        c.to_string().repeat(32)
    }

    fn frame(c: char, idx: u32, length: u64) -> (FileRow, FrameRow) {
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
                orientation: 1,
                ..FrameExif::default()
            },
            preview_file_id: FileId(id(c)),
            preview_offset: 0,
            preview_length: length,
            preview_source: "jpeg:file".into(),
            preview_w: 4,
            preview_h: 3,
            thumb_ok: false,
        };
        (file, row)
    }

    fn rescan(data: &DataDir, shoot: &ShootId, frames: &[(FileRow, FrameRow)]) {
        let contents = Contents {
            files: frames.iter().map(|(f, _)| f.clone()).collect(),
            frames: frames.iter().map(|(_, r)| r.clone()).collect(),
            errors: Vec::new(),
        };
        super::super::store(data, shoot, "root", &contents).unwrap();
    }

    fn faces_of(c: char, n: u32) -> NewFrameFaces {
        NewFrameFaces {
            frame_id: FrameId(id(c)),
            scorer: "faces",
            version: 1,
            value: format!("{{\"count\":{n}}}"),
            faces: (0..n)
                .map(|k| FaceRow {
                    n: k,
                    x: 0.1,
                    y: 0.2,
                    w: 0.3,
                    h: 0.4,
                    det_score: 0.9,
                    sharpness: if k == 0 { None } else { Some(0.25) },
                    ear_left: None,
                    ear_right: Some(0.3),
                    eyes: if k == 0 { "too_small" } else { "open" }.into(),
                    version: 1,
                })
                .collect(),
        }
    }

    #[test]
    fn rows_replace_per_frame_and_go_with_moved_or_removed_frames() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId(id('s'));
        let cache = ShootCache::open(&data, &shoot, &Env::system()).unwrap();
        rescan(
            &data,
            &shoot,
            &[frame('a', 0, 50), frame('b', 1, 50), frame('c', 2, 50)],
        );
        store(
            &cache,
            &[faces_of('a', 3), faces_of('b', 2), faces_of('c', 1)],
        )
        .unwrap();
        let rows = load(&cache).unwrap();
        assert_eq!(rows[&id('a')].len(), 3);
        assert_eq!(rows[&id('a')][0], faces_of('a', 3).faces[0]);
        // A second check of a frame replaces its rows, fewer faces included.
        store(&cache, &[faces_of('a', 1)]).unwrap();
        assert_eq!(load(&cache).unwrap()[&id('a')].len(), 1);
        let scored = scores::load(&cache, true).unwrap();
        assert_eq!(
            scored.row(&FrameId(id('a')), "faces").unwrap().value,
            "{\"count\":1}"
        );
        // b's preview moved and c is gone: their faces and summaries go; a's stay.
        rescan(&data, &shoot, &[frame('a', 0, 50), frame('b', 1, 60)]);
        let rows = load(&cache).unwrap();
        assert_eq!(rows.keys().cloned().collect::<Vec<_>>(), [id('a')]);
        let scored = scores::load(&cache, false).unwrap();
        assert!(scored.row(&FrameId(id('b')), "faces").is_none());
        assert!(scored.row(&FrameId(id('a')), "faces").is_some());
    }
}
