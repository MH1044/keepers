//! The `cull` table (module 05): the automatic decision of every scored frame under the settings
//! it was made with, `reasons` holding the JSON array as printed. Every cull run replaces all of
//! its rows in one transaction, and a rescan deletes them, so a row never outlives the groups and
//! scores it was made from.

use rusqlite::params;

use super::{CacheError, ShootCache, open_shoot_db};
use crate::ingest::FrameId;

/// One `cull` row.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CullRow {
    pub frame_id: FrameId,
    pub settings_hash: String,
    pub composite: f64,
    /// `pick`, `reject` or `none`.
    pub flag: String,
    /// The reasons as a JSON array.
    pub reasons: String,
}

/// Replaces every row with `rows`, in one transaction.
pub(crate) fn replace(cache: &ShootCache, rows: &[CullRow]) -> Result<(), CacheError> {
    let mut conn = open_shoot_db(&cache.data, &cache.shoot)?;
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM cull", [])?;
    {
        let mut insert = tx.prepare(
            "INSERT INTO cull (frame_id, settings_hash, composite, flag, reasons)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for row in rows {
            insert.execute(params![
                row.frame_id.0,
                row.settings_hash,
                row.composite,
                row.flag,
                row.reasons
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Every row, by frame id (read back by tests).
#[cfg(test)]
pub(crate) fn load(cache: &ShootCache) -> Result<Vec<CullRow>, CacheError> {
    let conn = open_shoot_db(&cache.data, &cache.shoot)?;
    let mut stmt = conn.prepare(
        "SELECT frame_id, settings_hash, composite, flag, reasons FROM cull ORDER BY frame_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(CullRow {
            frame_id: FrameId(r.get(0)?),
            settings_hash: r.get(1)?,
            composite: r.get(2)?,
            flag: r.get(3)?,
            reasons: r.get(4)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::{Contents, FileRow, FrameRow};
    use super::*;
    use crate::env::Env;
    use crate::ingest::exif::FrameExif;
    use crate::ingest::{FileId, Format, Role, ShootId};
    use crate::paths::DataDir;

    fn row(c: char, flag: &str) -> CullRow {
        CullRow {
            frame_id: FrameId(c.to_string().repeat(32)),
            settings_hash: "689dbfbc94876b60".into(),
            composite: 0.1 + 0.2,
            flag: flag.into(),
            reasons:
                r#"[{"code":"below_keep_target","text":"below the keep target","rank":2,"of":2}]"#
                    .into(),
        }
    }

    #[test]
    fn a_run_replaces_every_row_and_a_rescan_deletes_them() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId("s".repeat(32));
        let cache = ShootCache::open(&data, &shoot, &Env::system()).unwrap();
        replace(&cache, &[row('a', "pick"), row('b', "none")]).unwrap();
        let rows = load(&cache).unwrap();
        assert_eq!(rows, [row('a', "pick"), row('b', "none")]);
        assert_eq!(rows[0].composite, 0.1 + 0.2, "stored exactly");
        replace(&cache, &[row('c', "reject")]).unwrap();
        assert_eq!(load(&cache).unwrap(), [row('c', "reject")]);
        assert!(
            replace(&cache, &[row('d', "maybe")]).is_err(),
            "flags are checked"
        );
        assert_eq!(
            load(&cache).unwrap(),
            [row('c', "reject")],
            "nothing half-written"
        );

        let id = FrameId("c".repeat(32));
        let contents = Contents {
            files: vec![FileRow {
                file_id: FileId(id.0.clone()),
                frame_id: id.clone(),
                rel_path: "c.jpg".into(),
                format: Format::Jpeg,
                role: Role::Primary,
                size: 1,
                mtime_ns: 1,
            }],
            frames: vec![FrameRow {
                frame_id: id.clone(),
                idx: 0,
                exif: FrameExif {
                    orientation: 1,
                    ..FrameExif::default()
                },
                preview_file_id: FileId(id.0.clone()),
                preview_offset: 0,
                preview_length: 1,
                preview_source: "jpeg:file".into(),
                preview_w: 1,
                preview_h: 1,
                thumb_ok: false,
            }],
            errors: Vec::new(),
        };
        super::super::store(&data, &shoot, "root", &contents).unwrap();
        assert!(load(&cache).unwrap().is_empty());
    }
}
