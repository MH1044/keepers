//! The derived per-shoot cache, `cache/shoots/<shoot>/cache.sqlite`, and the shoot index,
//! `data/index.sqlite` (ADR-0003). Both can be deleted at any time and are rebuilt. Every SQLite
//! connection is opened here and closed before the function that opened it returns.

pub(crate) mod cull;
pub(crate) mod faces;
pub(crate) mod groups;
pub(crate) mod index;
pub(crate) mod scores;

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::env::Env;
use crate::ingest::exif::FrameExif;
use crate::ingest::{FileError, FileErrorCode, FileId, Format, FrameId, Role, ShootId};
use crate::paths::DataDir;

/// The cache schema version (`PRAGMA user_version`). Any other value deletes and rebuilds it.
/// Version 2 adds the `scores` table (module 02), version 3 the `faces` table (module 03),
/// version 4 the `hashes`, `embeddings`, `groups`, `group_members` and `scenes` tables (module 04),
/// version 5 the `cull` table (module 05).
pub const CACHE_USER_VERSION: i32 = 5;

const SCHEMA: &str = include_str!("schema.sql");

/// The cache or the index could not be read or written.
#[derive(Debug)]
pub enum CacheError {
    /// A file system error.
    Io(io::Error),
    /// An SQLite error.
    Database(String),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CacheError::Io(e) => write!(f, "{e}"),
            CacheError::Database(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for CacheError {}

impl From<io::Error> for CacheError {
    fn from(e: io::Error) -> Self {
        CacheError::Io(e)
    }
}

impl From<rusqlite::Error> for CacheError {
    fn from(e: rusqlite::Error) -> Self {
        CacheError::Database(e.to_string())
    }
}

impl From<CacheError> for io::Error {
    fn from(e: CacheError) -> io::Error {
        match e {
            CacheError::Io(e) => e,
            CacheError::Database(msg) => io::Error::other(msg),
        }
    }
}

/// Opens an SQLite database, creating `schema` and running `fill` when the file is new. When the
/// file exists with another `user_version` (or is not a database), `on_mismatch` runs (it deletes
/// what must be rebuilt) and the database is created afresh. The flag says whether it was created.
pub(crate) fn open_versioned(
    path: &Path,
    schema: &str,
    version: i32,
    on_mismatch: &dyn Fn() -> io::Result<()>,
    fill: &dyn Fn(&Connection) -> Result<(), CacheError>,
) -> Result<(Connection, bool), CacheError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if path.is_file() {
        let current = Connection::open(path).and_then(|c| {
            let v: i32 = c.pragma_query_value(None, "user_version", |r| r.get(0))?;
            Ok((c, v))
        });
        match current {
            Ok((conn, v)) if v == version => return Ok((conn, false)),
            Ok((conn, _)) => drop(conn),
            Err(_) => {}
        }
        on_mismatch()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut conn = Connection::open(path)?;
    if let Err(e) = create(&mut conn, schema, version, fill) {
        // Nothing half-made may stay behind and pass for a complete database next time.
        drop(conn);
        let _ = fs::remove_file(path);
        return Err(e);
    }
    Ok((conn, true))
}

/// Creates the schema, fills it and stamps `user_version` in one transaction, so the version is
/// only ever found on a complete database: a failure or a crash part-way leaves version 0, which
/// the next open deletes and rebuilds.
fn create(
    conn: &mut Connection,
    schema: &str,
    version: i32,
    fill: &dyn Fn(&Connection) -> Result<(), CacheError>,
) -> Result<(), CacheError> {
    let tx = conn.transaction()?;
    tx.execute_batch(schema)?;
    fill(&tx)?;
    tx.pragma_update(None, "user_version", version)?;
    tx.commit()?;
    Ok(())
}

/// Opens (creating or rebuilding) a shoot's cache.
fn open_shoot_db(data: &DataDir, shoot: &ShootId) -> Result<Connection, CacheError> {
    let dir = data.shoot_dir(shoot);
    let wipe = || match fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    let (conn, _) = open_versioned(
        &data.cache_db_path(shoot),
        SCHEMA,
        CACHE_USER_VERSION,
        &wipe,
        &|_| Ok(()),
    )?;
    Ok(conn)
}

/// One shoot's derived cache. It holds no open connection: each call opens the database and
/// closes it again, so the files can be deleted or moved whenever no call is running.
#[derive(Clone, Debug)]
pub struct ShootCache {
    data: DataDir,
    shoot: ShootId,
    env: Env,
}

/// Where a frame's preview is: the original's absolute path, the byte range and the
/// orientation to show it with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PreviewLocation {
    pub path: PathBuf,
    pub offset: u64,
    pub length: u64,
    pub orientation: u8,
}

impl ShootCache {
    /// Opens a shoot's cache, creating it when missing; a cache with another `user_version`
    /// ([`CACHE_USER_VERSION`]) is deleted, thumbnails included, and created afresh.
    pub fn open(data: &DataDir, shoot: &ShootId, env: &Env) -> Result<ShootCache, CacheError> {
        drop(open_shoot_db(data, shoot)?);
        Ok(ShootCache {
            data: data.clone(),
            shoot: shoot.clone(),
            env: env.clone(),
        })
    }

    /// The shoot this cache belongs to.
    pub fn shoot_id(&self) -> &ShootId {
        &self.shoot
    }

    /// The cache database's path.
    pub fn path(&self) -> PathBuf {
        self.data.cache_db_path(&self.shoot)
    }

    pub(crate) fn env(&self) -> &Env {
        &self.env
    }

    /// Where a frame's preview is, or `None` when the frame is not in the cache.
    pub(crate) fn preview_location(
        &self,
        frame: &FrameId,
    ) -> Result<Option<PreviewLocation>, CacheError> {
        let conn = open_shoot_db(&self.data, &self.shoot)?;
        let root: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key = 'root'", [], |r| {
                r.get(0)
            })
            .optional()?;
        let row = conn
            .query_row(
                "SELECT f.rel_path, fr.preview_offset, fr.preview_length, fr.orientation
                 FROM frames fr JOIN files f ON f.file_id = fr.preview_file_id
                 WHERE fr.frame_id = ?1",
                params![frame.0],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()?;
        let (Some(root), Some((rel, offset, length, orientation))) = (root, row) else {
            return Ok(None);
        };
        let mut path = PathBuf::from(root);
        path.extend(rel.split('/'));
        Ok(Some(PreviewLocation {
            path,
            offset: offset.max(0) as u64,
            length: length.max(0) as u64,
            orientation: u8::try_from(orientation).unwrap_or(1),
        }))
    }
}

/// One `files` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileRow {
    pub file_id: FileId,
    pub frame_id: FrameId,
    pub rel_path: String,
    pub format: Format,
    pub role: Role,
    pub size: u64,
    pub mtime_ns: i64,
}

/// One `frames` row. `preview_w` and `preview_h` are oriented.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrameRow {
    pub frame_id: FrameId,
    pub idx: u32,
    pub exif: FrameExif,
    pub preview_file_id: FileId,
    pub preview_offset: u64,
    pub preview_length: u64,
    pub preview_source: String,
    pub preview_w: u32,
    pub preview_h: u32,
    pub thumb_ok: bool,
}

/// One `file_errors` row. Size, mtime and `file_id` (when known) let a rescan skip a skipped file
/// that has not changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ErrorRow {
    pub error: FileError,
    pub size: Option<u64>,
    pub mtime_ns: Option<i64>,
    pub file_id: Option<FileId>,
}

/// What a scan keeps in a shoot's cache.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Contents {
    pub files: Vec<FileRow>,
    pub frames: Vec<FrameRow>,
    pub errors: Vec<ErrorRow>,
}

/// Reads a shoot's rows (opening, and if need be rebuilding, the cache).
pub(crate) fn load(data: &DataDir, shoot: &ShootId) -> Result<Contents, CacheError> {
    let conn = open_shoot_db(data, shoot)?;
    let mut contents = Contents::default();
    let mut stmt = conn.prepare(
        "SELECT file_id, frame_id, rel_path, format, role, size_bytes, mtime_ns FROM files",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, i64>(6)?,
        ))
    })?;
    for row in rows {
        let (file_id, frame_id, rel_path, format, role, size, mtime_ns) = row?;
        let Some(format) = Format::from_extension(&format) else {
            continue;
        };
        let role = if role == "companion" {
            Role::Companion
        } else {
            Role::Primary
        };
        contents.files.push(FileRow {
            file_id: FileId(file_id),
            frame_id: FrameId(frame_id),
            rel_path,
            format,
            role,
            size: size.max(0) as u64,
            mtime_ns,
        });
    }
    let mut stmt = conn.prepare(
        "SELECT frame_id, idx, capture_time, capture_offset, capture_ms, make, model, lens,
                focal_mm, shutter_s, aperture, iso, orientation, preview_file_id,
                preview_offset, preview_length, preview_source, preview_w, preview_h, thumb_ok
         FROM frames",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(FrameRow {
            frame_id: FrameId(r.get(0)?),
            idx: r.get::<_, i64>(1)?.max(0) as u32,
            exif: FrameExif {
                capture_time: r.get(2)?,
                capture_offset: r.get(3)?,
                capture_ms: r.get(4)?,
                make: r.get(5)?,
                model: r.get(6)?,
                lens: r.get(7)?,
                focal_mm: r.get(8)?,
                shutter_s: r.get(9)?,
                aperture: r.get(10)?,
                iso: r
                    .get::<_, Option<i64>>(11)?
                    .map(|v| v.clamp(0, i64::from(u32::MAX)) as u32),
                orientation: r.get::<_, i64>(12)?.clamp(1, 8) as u8,
            },
            preview_file_id: FileId(r.get(13)?),
            preview_offset: r.get::<_, i64>(14)?.max(0) as u64,
            preview_length: r.get::<_, i64>(15)?.max(0) as u64,
            preview_source: r.get(16)?,
            preview_w: r.get::<_, i64>(17)?.max(0) as u32,
            preview_h: r.get::<_, i64>(18)?.max(0) as u32,
            thumb_ok: r.get::<_, i64>(19)? != 0,
        })
    })?;
    for row in rows {
        contents.frames.push(row?);
    }
    let mut stmt = conn.prepare(
        "SELECT rel_path, code, message, size_bytes, mtime_ns, file_id FROM file_errors",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<i64>>(3)?,
            r.get::<_, Option<i64>>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;
    for row in rows {
        let (rel_path, code, message, size, mtime_ns, file_id) = row?;
        let Some(code) = FileErrorCode::parse(&code) else {
            continue;
        };
        contents.errors.push(ErrorRow {
            error: FileError {
                rel_path,
                code,
                message,
            },
            size: size.map(|s| s.max(0) as u64),
            mtime_ns,
            file_id: file_id.map(FileId),
        });
    }
    Ok(contents)
}

/// Replaces a shoot's rows with a scan's. Frames are updated in place (not deleted and
/// re-inserted) so that later modules' per-frame rows survive a rescan; frames no longer in the
/// folder are removed. Score, face, hash and embedding rows go with them, and so do those of a
/// frame whose preview moved (another file, offset or length) or whose orientation changed, since
/// its working image is then another image. Every group, member, scene and cull row goes too:
/// grouping and the cull recompute them on every run. This is explicit SQL: foreign keys are not
/// enforced.
pub(crate) fn store(
    data: &DataDir,
    shoot: &ShootId,
    root: &str,
    contents: &Contents,
) -> Result<(), CacheError> {
    let mut conn = open_shoot_db(data, shoot)?;
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM files", [])?;
    tx.execute("DELETE FROM file_errors", [])?;
    // Move every index out of the way first so the UNIQUE constraint holds while rows change.
    tx.execute("UPDATE frames SET idx = -1 - idx", [])?;
    {
        let mut insert_file = tx.prepare(
            "INSERT INTO files (file_id, frame_id, rel_path, format, role, size_bytes, mtime_ns)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for f in &contents.files {
            insert_file.execute(params![
                f.file_id.0,
                f.frame_id.0,
                f.rel_path,
                f.format.as_str(),
                f.role.as_str(),
                f.size as i64,
                f.mtime_ns
            ])?;
        }
        let mut upsert_frame = tx.prepare(
            "INSERT INTO frames (frame_id, idx, capture_time, capture_offset, capture_ms, make,
                model, lens, focal_mm, shutter_s, aperture, iso, orientation, preview_file_id,
                preview_offset, preview_length, preview_source, preview_w, preview_h, thumb_ok)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                ?18, ?19, ?20)
             ON CONFLICT(frame_id) DO UPDATE SET idx = excluded.idx,
                capture_time = excluded.capture_time, capture_offset = excluded.capture_offset,
                capture_ms = excluded.capture_ms, make = excluded.make, model = excluded.model,
                lens = excluded.lens, focal_mm = excluded.focal_mm,
                shutter_s = excluded.shutter_s, aperture = excluded.aperture,
                iso = excluded.iso, orientation = excluded.orientation,
                preview_file_id = excluded.preview_file_id,
                preview_offset = excluded.preview_offset,
                preview_length = excluded.preview_length,
                preview_source = excluded.preview_source, preview_w = excluded.preview_w,
                preview_h = excluded.preview_h, thumb_ok = excluded.thumb_ok",
        )?;
        // Runs before the frame's row is overwritten, so it compares the stored preview with
        // the new one. `IS NOT` also treats a NULL as a change.
        let mut drop_moved = PER_FRAME_TABLES
            .iter()
            .map(|table| {
                tx.prepare(&format!(
                    "DELETE FROM {table} WHERE frame_id = ?1 AND EXISTS (SELECT 1 FROM frames
                        WHERE frame_id = ?1 AND (preview_file_id IS NOT ?2
                            OR preview_offset IS NOT ?3 OR preview_length IS NOT ?4
                            OR orientation IS NOT ?5))"
                ))
            })
            .collect::<Result<Vec<_>, _>>()?;
        for fr in &contents.frames {
            let e = &fr.exif;
            let moved = params![
                fr.frame_id.0,
                fr.preview_file_id.0,
                fr.preview_offset as i64,
                fr.preview_length as i64,
                i64::from(e.orientation)
            ];
            for statement in &mut drop_moved {
                statement.execute(moved)?;
            }
            upsert_frame.execute(params![
                fr.frame_id.0,
                i64::from(fr.idx),
                e.capture_time,
                e.capture_offset,
                e.capture_ms,
                e.make,
                e.model,
                e.lens,
                e.focal_mm,
                e.shutter_s,
                e.aperture,
                e.iso.map(i64::from),
                i64::from(e.orientation),
                fr.preview_file_id.0,
                fr.preview_offset as i64,
                fr.preview_length as i64,
                fr.preview_source,
                i64::from(fr.preview_w),
                i64::from(fr.preview_h),
                i64::from(fr.thumb_ok)
            ])?;
        }
        let mut insert_error = tx.prepare(
            "INSERT OR REPLACE INTO file_errors
             (rel_path, code, message, size_bytes, mtime_ns, file_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for row in &contents.errors {
            let e = &row.error;
            insert_error.execute(params![
                e.rel_path,
                e.code.as_str(),
                e.message,
                row.size.map(|s| s as i64),
                row.mtime_ns,
                row.file_id.as_ref().map(|f| f.0.clone())
            ])?;
        }
        let mut meta = tx.prepare("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)")?;
        meta.execute(params!["shoot_id", shoot.0])?;
        meta.execute(params!["root", root])?;
        meta.execute(params!["app_version", crate::VERSION])?;
    }
    tx.execute("DELETE FROM frames WHERE idx < 0", [])?;
    for table in PER_FRAME_TABLES {
        tx.execute(
            &format!("DELETE FROM {table} WHERE frame_id NOT IN (SELECT frame_id FROM frames)"),
            [],
        )?;
    }
    tx.execute("DELETE FROM group_members", [])?;
    tx.execute("DELETE FROM groups", [])?;
    tx.execute("DELETE FROM scenes", [])?;
    tx.execute("DELETE FROM cull", [])?;
    tx.commit()?;
    Ok(())
}

/// Forgets a shoot's derived state: its cache folder (thumbnails included), then its index rows.
/// The journal is never touched, so opening the folder again brings every decision back. Returns
/// false, deleting nothing, when the index does not know the shoot; a folder that cannot be
/// deleted leaves the index rows, so forgetting can be tried again.
pub(crate) fn forget_shoot(data: &DataDir, shoot: &ShootId) -> Result<bool, CacheError> {
    if !index::contains(data, shoot)? {
        return Ok(false);
    }
    match fs::remove_dir_all(data.shoot_dir(shoot)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    index::forget(data, shoot)
}

/// The tables holding values computed from a frame's working image, kept across rescans while
/// the frame's preview and orientation are unchanged.
const PER_FRAME_TABLES: [&str; 4] = ["scores", "faces", "hashes", "embeddings"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_user_version_deletes_and_rebuilds_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId("a".repeat(32));
        let env = Env::system();
        let cache = ShootCache::open(&data, &shoot, &env).unwrap();
        assert_eq!(cache.shoot_id(), &shoot);
        fs::create_dir_all(data.thumbs_dir(&shoot)).unwrap();
        fs::write(data.thumbs_dir(&shoot).join("old.jpg"), b"x").unwrap();
        {
            let conn = Connection::open(cache.path()).unwrap();
            conn.pragma_update(None, "user_version", 0).unwrap();
        }
        ShootCache::open(&data, &shoot, &env).unwrap();
        assert!(!data.thumbs_dir(&shoot).join("old.jpg").exists());
        let conn = Connection::open(cache.path()).unwrap();
        let v: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, CACHE_USER_VERSION);
        let tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'
                 AND name IN ('meta', 'files', 'frames', 'file_errors', 'scores', 'faces',
                    'hashes', 'embeddings', 'groups', 'group_members', 'scenes', 'cull')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 12);
    }

    #[test]
    fn forgetting_a_shoot_deletes_its_cache_and_rows_but_never_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId("d".repeat(32));
        let other = ShootId("e".repeat(32));
        let frames = [FrameId("1".repeat(32)), FrameId("2".repeat(32))];
        crate::journal::record_scan(&data, &shoot, &frames, &[], "2026-01-01T00:00:00.000Z")
            .unwrap();
        let journal = fs::read(data.journal_path(&shoot)).unwrap();
        index::record(
            &data,
            &shoot,
            "a",
            "root-a",
            "2026-01-01T00:00:00.000Z",
            &frames,
        )
        .unwrap();
        index::record(
            &data,
            &other,
            "b",
            "root-b",
            "2026-01-02T00:00:00.000Z",
            &[],
        )
        .unwrap();
        ShootCache::open(&data, &shoot, &Env::system()).unwrap();
        fs::create_dir_all(data.thumbs_dir(&shoot)).unwrap();
        fs::write(data.thumb_path(&shoot, &frames[0]), b"jpeg").unwrap();

        let listed = index::recent(&data).unwrap();
        assert_eq!(
            listed
                .iter()
                .map(|s| s.shoot_id.clone())
                .collect::<Vec<_>>(),
            [other.clone(), shoot.clone()],
            "most recently opened first"
        );
        assert_eq!(listed[1].display_name, "a");
        assert_eq!(listed[1].root_path.as_deref(), Some("root-a"));
        assert_eq!(listed[1].frame_count, 2);

        assert!(forget_shoot(&data, &shoot).unwrap());
        assert!(!data.shoot_dir(&shoot).exists());
        assert_eq!(fs::read(data.journal_path(&shoot)).unwrap(), journal);
        assert_eq!(index::recent(&data).unwrap().len(), 1);
        assert!(index::shoot_frames(&data, &shoot).unwrap().is_empty());
        assert!(!forget_shoot(&data, &shoot).unwrap());
        assert!(!forget_shoot(&data, &ShootId("f".repeat(32))).unwrap());
    }

    #[test]
    fn a_file_that_is_not_a_database_is_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId("b".repeat(32));
        fs::create_dir_all(data.shoot_dir(&shoot)).unwrap();
        fs::write(data.cache_db_path(&shoot), b"garbage, not SQLite").unwrap();
        let contents = load(&data, &shoot).unwrap();
        assert!(contents.files.is_empty());
    }

    #[test]
    fn stored_rows_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId("c".repeat(32));
        let frame = FrameId("f".repeat(32));
        let contents = Contents {
            files: vec![FileRow {
                file_id: FileId("f".repeat(32)),
                frame_id: frame.clone(),
                rel_path: "a/b.jpg".into(),
                format: Format::Jpeg,
                role: Role::Primary,
                size: 10,
                mtime_ns: -5,
            }],
            frames: vec![FrameRow {
                frame_id: frame.clone(),
                idx: 0,
                exif: FrameExif {
                    orientation: 6,
                    iso: Some(100),
                    ..FrameExif::default()
                },
                preview_file_id: FileId("f".repeat(32)),
                preview_offset: 0,
                preview_length: 10,
                preview_source: "jpeg:file".into(),
                preview_w: 3,
                preview_h: 4,
                thumb_ok: true,
            }],
            errors: Vec::new(),
        };
        store(&data, &shoot, "root", &contents).unwrap();
        store(&data, &shoot, "root", &contents).unwrap();
        assert_eq!(load(&data, &shoot).unwrap(), contents);
        let cache = ShootCache::open(&data, &shoot, &Env::system()).unwrap();
        let at = cache.preview_location(&frame).unwrap().unwrap();
        assert_eq!(at.path, PathBuf::from("root").join("a").join("b.jpg"));
        assert_eq!(at.orientation, 6);
        assert!(
            cache
                .preview_location(&FrameId("0".repeat(32)))
                .unwrap()
                .is_none()
        );
    }
}
