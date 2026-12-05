//! `data/index.sqlite`: the shoots and their frame sets, used to match a folder to a shoot
//! (ADR-0006) and to find a folder's previous cache. Derived from the journals and rebuilt from
//! them when missing (or of another version, or left incomplete by a failed rebuild).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;

use rusqlite::{Connection, OptionalExtension, params};

use super::{CacheError, open_versioned};
use crate::ingest::{FrameId, ShootId};
use crate::journal;
use crate::paths::DataDir;

const INDEX_SCHEMA: &str = include_str!("index.sql");
const INDEX_USER_VERSION: i32 = 1;

/// A stored shoot's overlap with a folder.
pub(crate) use crate::ingest::identity::Overlap;

/// Opens the index; when it is missing (or unreadable, or of another version) it is created and
/// filled from the journals.
fn open(data: &DataDir) -> Result<Connection, CacheError> {
    let path = data.index_path();
    let remove = || match fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    // The rebuild runs inside the transaction that creates the index, so an index whose rebuild
    // failed or was interrupted is never taken for a complete one.
    let (conn, _) = open_versioned(&path, INDEX_SCHEMA, INDEX_USER_VERSION, &remove, &|conn| {
        rebuild(data, conn)
    })?;
    Ok(conn)
}

/// Fills a new index from every journal. Where the journal does not say (display name, root),
/// the shoot id stands in and the root stays unknown until the folder is scanned again.
fn rebuild(data: &DataDir, conn: &Connection) -> Result<(), CacheError> {
    let summaries = journal::summaries(data)?;
    for (shoot, summary) in &summaries {
        conn.execute(
            "INSERT OR REPLACE INTO shoots
             (shoot_id, display_name, root_path, first_seen, last_opened, frame_count)
             VALUES (?1, ?1, NULL, ?2, ?3, ?4)",
            params![
                shoot.0,
                summary.first_seen,
                summary.last_ts,
                summary.frames.len() as i64
            ],
        )?;
        let mut insert = conn.prepare_cached(
            "INSERT OR IGNORE INTO shoot_frames (shoot_id, frame_id) VALUES (?1, ?2)",
        )?;
        for frame in &summary.frames {
            insert.execute(params![shoot.0, frame.0])?;
        }
    }
    tracing::info!(
        stage = "index",
        shoots = summaries.len(),
        "index rebuilt from journals"
    );
    Ok(())
}

/// What the scan needs from the index before matching.
#[derive(Clone, Debug, Default)]
pub(crate) struct Snapshot {
    /// The shoot last scanned from this folder, if any.
    pub root_shoot: Option<ShootId>,
}

/// The shoot whose `root_path` is this folder.
pub(crate) fn lookup_root(data: &DataDir, root: &str) -> Result<Snapshot, CacheError> {
    let conn = open(data)?;
    let root_shoot = conn
        .query_row(
            "SELECT shoot_id FROM shoots WHERE root_path = ?1 ORDER BY last_opened DESC, shoot_id LIMIT 1",
            params![root],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(ShootId);
    Ok(Snapshot { root_shoot })
}

/// Every stored shoot sharing at least one frame with `frames`, with its overlap and size.
pub(crate) fn overlaps(data: &DataDir, frames: &[FrameId]) -> Result<Vec<Overlap>, CacheError> {
    let conn = open(data)?;
    let mut common: BTreeMap<String, usize> = BTreeMap::new();
    {
        let mut stmt =
            conn.prepare_cached("SELECT shoot_id FROM shoot_frames WHERE frame_id = ?1")?;
        for frame in frames {
            let rows = stmt.query_map(params![frame.0], |r| r.get::<_, String>(0))?;
            for shoot in rows {
                *common.entry(shoot?).or_default() += 1;
            }
        }
    }
    let mut out = Vec::new();
    let mut info = conn.prepare_cached(
        "SELECT first_seen, (SELECT COUNT(*) FROM shoot_frames f WHERE f.shoot_id = s.shoot_id)
         FROM shoots s WHERE s.shoot_id = ?1",
    )?;
    for (shoot, n) in common {
        let row = info
            .query_row(params![shoot], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .optional()?;
        if let Some((first_seen, size)) = row {
            out.push(Overlap {
                shoot: ShootId(shoot),
                common: n,
                size: size.max(0) as usize,
                first_seen,
            });
        }
    }
    Ok(out)
}

/// Whether the index knows this shoot.
pub(crate) fn contains(data: &DataDir, shoot: &ShootId) -> Result<bool, CacheError> {
    let conn = open(data)?;
    let found = conn
        .query_row(
            "SELECT 1 FROM shoots WHERE shoot_id = ?1",
            params![shoot.0],
            |_| Ok(()),
        )
        .optional()?;
    Ok(found.is_some())
}

/// A shoot's frame set.
pub(crate) fn shoot_frames(
    data: &DataDir,
    shoot: &ShootId,
) -> Result<BTreeSet<FrameId>, CacheError> {
    let conn = open(data)?;
    let mut stmt = conn.prepare("SELECT frame_id FROM shoot_frames WHERE shoot_id = ?1")?;
    let rows = stmt.query_map(params![shoot.0], |r| r.get::<_, String>(0))?;
    let mut out = BTreeSet::new();
    for row in rows {
        out.insert(FrameId(row?));
    }
    Ok(out)
}

/// Records a scan: the shoot (created or updated, now owning `root`), and its new frames.
pub(crate) fn record(
    data: &DataDir,
    shoot: &ShootId,
    display_name: &str,
    root: &str,
    ts: &str,
    frames: &[FrameId],
) -> Result<(), CacheError> {
    let mut conn = open(data)?;
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE shoots SET root_path = NULL WHERE root_path = ?1 AND shoot_id <> ?2",
        params![root, shoot.0],
    )?;
    tx.execute(
        "INSERT INTO shoots (shoot_id, display_name, root_path, first_seen, last_opened, frame_count)
         VALUES (?1, ?2, ?3, ?4, ?4, 0)
         ON CONFLICT(shoot_id) DO UPDATE SET display_name = excluded.display_name,
            root_path = excluded.root_path, last_opened = excluded.last_opened",
        params![shoot.0, display_name, root, ts],
    )?;
    {
        let mut insert =
            tx.prepare("INSERT OR IGNORE INTO shoot_frames (shoot_id, frame_id) VALUES (?1, ?2)")?;
        for frame in frames {
            insert.execute(params![shoot.0, frame.0])?;
        }
    }
    tx.execute(
        "UPDATE shoots SET frame_count = (SELECT COUNT(*) FROM shoot_frames WHERE shoot_id = ?1)
         WHERE shoot_id = ?1",
        params![shoot.0],
    )?;
    tx.commit()?;
    Ok(())
}

/// One row of `shoots`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IndexedShoot {
    pub shoot_id: ShootId,
    pub display_name: String,
    pub root_path: Option<String>,
    pub last_opened: String,
    pub frame_count: u32,
}

/// Every shoot, most recently opened first (ties by shoot id).
pub(crate) fn recent(data: &DataDir) -> Result<Vec<IndexedShoot>, CacheError> {
    let conn = open(data)?;
    let mut stmt = conn.prepare(
        "SELECT shoot_id, display_name, root_path, last_opened, frame_count FROM shoots
         ORDER BY last_opened DESC, shoot_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(IndexedShoot {
            shoot_id: ShootId(r.get(0)?),
            display_name: r.get(1)?,
            root_path: r.get(2)?,
            last_opened: r.get(3)?,
            frame_count: r.get::<_, i64>(4)?.clamp(0, i64::from(u32::MAX)) as u32,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Deletes a shoot's rows (its `shoots` row and its frames). Returns whether it was there.
pub(crate) fn forget(data: &DataDir, shoot: &ShootId) -> Result<bool, CacheError> {
    let mut conn = open(data)?;
    let tx = conn.transaction()?;
    let removed = tx.execute("DELETE FROM shoots WHERE shoot_id = ?1", params![shoot.0])?;
    tx.execute(
        "DELETE FROM shoot_frames WHERE shoot_id = ?1",
        params![shoot.0],
    )?;
    tx.commit()?;
    Ok(removed > 0)
}

/// Deletes the index, as a user clearing derived state would (tests only).
#[cfg(test)]
pub(crate) fn delete_for_tests(data: &DataDir) {
    fs::remove_file(data.index_path()).unwrap();
}
