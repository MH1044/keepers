//! The `hashes`, `embeddings`, `groups`, `group_members` and `scenes` tables (module 04). A
//! frame's hash and embedding are kept while its preview and orientation are unchanged (the scan's
//! store deletes them otherwise); groups and scenes are recomputed on every run and replaced
//! whole, together with the hashes and embeddings of that run, in one transaction.

use std::collections::BTreeMap;

use rusqlite::params;

use super::{CacheError, ShootCache, open_shoot_db};
use crate::ingest::FrameId;

/// A frame as grouping sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GroupingFrame {
    /// Its index in the shoot.
    pub index: u32,
    /// Its identity.
    pub frame_id: FrameId,
    /// The primary file's path relative to the shoot's folder, with `/` (empty if unknown).
    pub path: String,
    /// Its capture time in milliseconds, if it has one.
    pub capture_ms: Option<i64>,
}

/// One `hashes` row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StoredHash {
    /// The `u64` hash's bits as a signed integer.
    pub dhash: i64,
    pub version: i64,
}

/// One `embeddings` row.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StoredEmbedding {
    /// `<model id>@<first 16 hex digits of its registry sha256>`.
    pub model: String,
    pub dim: i64,
    /// `dim` f32 values, little-endian.
    pub vector: Vec<u8>,
}

/// The frames of a shoot, by index, with every stored hash and embedding keyed by frame id.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Stored {
    pub frames: Vec<GroupingFrame>,
    pub hashes: BTreeMap<String, StoredHash>,
    pub embeddings: BTreeMap<String, StoredEmbedding>,
}

/// Reads every frame (sorted by index, with its primary file's path and capture time), every
/// hash and every embedding, in one connection closed before this returns.
pub(crate) fn load(cache: &ShootCache) -> Result<Stored, CacheError> {
    let conn = open_shoot_db(&cache.data, &cache.shoot)?;
    let mut stored = Stored::default();
    // A frame's id is its primary file's id, so this join finds exactly the primary.
    let mut stmt = conn.prepare(
        "SELECT fr.idx, fr.frame_id, f.rel_path, fr.capture_ms FROM frames fr
         LEFT JOIN files f ON f.file_id = fr.frame_id
         ORDER BY fr.idx",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(GroupingFrame {
            index: r.get::<_, i64>(0)?.max(0) as u32,
            frame_id: FrameId(r.get(1)?),
            path: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            capture_ms: r.get(3)?,
        })
    })?;
    for row in rows {
        stored.frames.push(row?);
    }
    let mut stmt = conn.prepare("SELECT frame_id, dhash, version FROM hashes")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            StoredHash {
                dhash: r.get(1)?,
                version: r.get(2)?,
            },
        ))
    })?;
    for row in rows {
        let (frame, hash) = row?;
        stored.hashes.insert(frame, hash);
    }
    let mut stmt = conn.prepare("SELECT frame_id, model, dim, vector FROM embeddings")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            StoredEmbedding {
                model: r.get(1)?,
                dim: r.get(2)?,
                vector: r.get(3)?,
            },
        ))
    })?;
    for row in rows {
        let (frame, embedding) = row?;
        stored.embeddings.insert(frame, embedding);
    }
    Ok(stored)
}

/// A hash to store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewHash {
    pub frame_id: FrameId,
    pub dhash: i64,
    pub version: u32,
}

/// An embedding to store.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NewEmbedding {
    pub frame_id: FrameId,
    pub model: String,
    pub dim: u32,
    pub vector: Vec<u8>,
}

/// One group to store: its id, the frame of rank 0 and every member with its rank.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewGroup {
    pub group_id: String,
    pub best_frame_id: FrameId,
    pub members: Vec<(FrameId, u32)>,
}

/// One scene to store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewScene {
    pub scene_id: String,
    pub first: u32,
    pub last: u32,
}

/// The groups and scenes of a run, all stored with its settings hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewGrouping {
    pub settings_hash: String,
    pub groups: Vec<NewGroup>,
    pub scenes: Vec<NewScene>,
}

/// Writes, in one transaction: the hashes, the embeddings (each replacing the frame's row), then,
/// when given, the grouping, which replaces every group, member and scene row.
pub(crate) fn store(
    cache: &ShootCache,
    hashes: &[NewHash],
    embeddings: &[NewEmbedding],
    grouping: Option<&NewGrouping>,
) -> Result<(), CacheError> {
    let mut conn = open_shoot_db(&cache.data, &cache.shoot)?;
    let tx = conn.transaction()?;
    {
        let mut hash = tx.prepare(
            "INSERT OR REPLACE INTO hashes (frame_id, dhash, version) VALUES (?1, ?2, ?3)",
        )?;
        for h in hashes {
            hash.execute(params![h.frame_id.0, h.dhash, i64::from(h.version)])?;
        }
        let mut embedding = tx.prepare(
            "INSERT OR REPLACE INTO embeddings (frame_id, model, dim, vector)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        for e in embeddings {
            embedding.execute(params![e.frame_id.0, e.model, i64::from(e.dim), e.vector])?;
        }
        if let Some(grouping) = grouping {
            tx.execute("DELETE FROM group_members", [])?;
            tx.execute("DELETE FROM groups", [])?;
            tx.execute("DELETE FROM scenes", [])?;
            // The cull made from the old groups goes with them.
            tx.execute("DELETE FROM cull", [])?;
            let mut group = tx.prepare(
                "INSERT INTO groups (group_id, settings_hash, best_frame_id) VALUES (?1, ?2, ?3)",
            )?;
            let mut member = tx.prepare(
                "INSERT INTO group_members (group_id, frame_id, rank) VALUES (?1, ?2, ?3)",
            )?;
            for g in &grouping.groups {
                group.execute(params![
                    g.group_id,
                    grouping.settings_hash,
                    g.best_frame_id.0
                ])?;
                for (frame, rank) in &g.members {
                    member.execute(params![g.group_id, frame.0, i64::from(*rank)])?;
                }
            }
            let mut scene = tx.prepare(
                "INSERT INTO scenes (scene_id, first_idx, last_idx) VALUES (?1, ?2, ?3)",
            )?;
            for s in &grouping.scenes {
                scene.execute(params![s.scene_id, i64::from(s.first), i64::from(s.last)])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

/// A stored group: its settings hash, best frame and members by rank (read back by tests).
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StoredGroup {
    pub settings_hash: String,
    pub best_frame_id: String,
    pub members: Vec<(String, u32)>,
}

/// Every stored group by id, and every stored scene as (id, first, last) by first index.
#[cfg(test)]
pub(crate) type StoredGrouping = (BTreeMap<String, StoredGroup>, Vec<(String, u32, u32)>);

/// Reads the stored groups and scenes.
#[cfg(test)]
pub(crate) fn load_grouping(cache: &ShootCache) -> Result<StoredGrouping, CacheError> {
    let conn = open_shoot_db(&cache.data, &cache.shoot)?;
    let mut groups: BTreeMap<String, StoredGroup> = BTreeMap::new();
    let mut stmt = conn.prepare("SELECT group_id, settings_hash, best_frame_id FROM groups")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            StoredGroup {
                settings_hash: r.get(1)?,
                best_frame_id: r.get(2)?,
                members: Vec::new(),
            },
        ))
    })?;
    for row in rows {
        let (id, group) = row?;
        groups.insert(id, group);
    }
    let mut stmt =
        conn.prepare("SELECT group_id, frame_id, rank FROM group_members ORDER BY group_id, rank")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?.clamp(0, i64::from(u32::MAX)) as u32,
        ))
    })?;
    for row in rows {
        let (id, frame, rank) = row?;
        if let Some(group) = groups.get_mut(&id) {
            group.members.push((frame, rank));
        }
    }
    let mut stmt =
        conn.prepare("SELECT scene_id, first_idx, last_idx FROM scenes ORDER BY first_idx")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?.clamp(0, i64::from(u32::MAX)) as u32,
            r.get::<_, i64>(2)?.clamp(0, i64::from(u32::MAX)) as u32,
        ))
    })?;
    let mut scenes = Vec::new();
    for row in rows {
        scenes.push(row?);
    }
    Ok((groups, scenes))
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

    fn frame(c: char, idx: u32, length: u64, orientation: u8) -> (FileRow, FrameRow) {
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
                capture_ms: (c != 'c').then_some(1000 * i64::from(idx)),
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

    fn hash(c: char, dhash: i64) -> NewHash {
        NewHash {
            frame_id: FrameId(id(c)),
            dhash,
            version: 1,
        }
    }

    fn embedding(c: char) -> NewEmbedding {
        NewEmbedding {
            frame_id: FrameId(id(c)),
            model: "clip@0123456789abcdef".into(),
            dim: 2,
            vector: [0.6f32, 0.8].iter().flat_map(|v| v.to_le_bytes()).collect(),
        }
    }

    fn grouping() -> NewGrouping {
        NewGrouping {
            settings_hash: "8d543f4ea86421a4".into(),
            groups: vec![NewGroup {
                group_id: "g0001".into(),
                best_frame_id: FrameId(id('a')),
                members: vec![(FrameId(id('a')), 0), (FrameId(id('b')), 1)],
            }],
            scenes: vec![
                NewScene {
                    scene_id: "s001".into(),
                    first: 0,
                    last: 1,
                },
                NewScene {
                    scene_id: "s002".into(),
                    first: 2,
                    last: 2,
                },
            ],
        }
    }

    #[test]
    fn rows_read_back_and_a_grouping_replaces_the_last() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId(id('s'));
        let cache = ShootCache::open(&data, &shoot, &Env::system()).unwrap();
        rescan(
            &data,
            &shoot,
            &[
                frame('a', 0, 50, 1),
                frame('b', 1, 50, 1),
                frame('c', 2, 50, 1),
            ],
        );
        // u64::MAX's bits are -1 as a signed integer.
        store(
            &cache,
            &[hash('a', -1), hash('b', 5)],
            &[embedding('a')],
            Some(&grouping()),
        )
        .unwrap();
        let stored = load(&cache).unwrap();
        let frames: Vec<(u32, &str, Option<i64>)> = stored
            .frames
            .iter()
            .map(|f| (f.index, f.path.as_str(), f.capture_ms))
            .collect();
        assert_eq!(
            frames,
            [
                (0, "a.jpg", Some(0)),
                (1, "b.jpg", Some(1000)),
                (2, "c.jpg", None)
            ]
        );
        assert_eq!(
            stored.hashes[&id('a')],
            StoredHash {
                dhash: -1,
                version: 1
            }
        );
        assert_eq!(stored.hashes[&id('a')].dhash as u64, u64::MAX);
        assert_eq!(stored.embeddings[&id('a')].vector, embedding('a').vector);
        assert_eq!(stored.embeddings[&id('a')].dim, 2);
        let (groups, scenes) = load_grouping(&cache).unwrap();
        assert_eq!(groups["g0001"].best_frame_id, id('a'));
        assert_eq!(groups["g0001"].members, [(id('a'), 0), (id('b'), 1)]);
        assert_eq!(scenes[1], ("s002".to_string(), 2, 2));

        // Hashes alone (a cancelled run) leave the grouping; a new grouping replaces it whole.
        store(&cache, &[hash('c', 9)], &[], None).unwrap();
        assert_eq!(load_grouping(&cache).unwrap().0.len(), 1);
        let empty = NewGrouping {
            settings_hash: "x".into(),
            groups: Vec::new(),
            scenes: Vec::new(),
        };
        store(&cache, &[], &[], Some(&empty)).unwrap();
        let (groups, scenes) = load_grouping(&cache).unwrap();
        assert!(groups.is_empty() && scenes.is_empty());
        assert_eq!(load(&cache).unwrap().hashes.len(), 3);
    }

    #[test]
    fn a_rescan_drops_changed_and_removed_signals_and_every_grouping() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let shoot = ShootId(id('s'));
        let cache = ShootCache::open(&data, &shoot, &Env::system()).unwrap();
        let all = [
            frame('a', 0, 50, 1),
            frame('b', 1, 50, 1),
            frame('c', 2, 50, 1),
            frame('d', 3, 50, 1),
        ];
        rescan(&data, &shoot, &all);
        let every = ['a', 'b', 'c', 'd'];
        let hashes: Vec<NewHash> = every.iter().map(|&c| hash(c, 1)).collect();
        let embeddings: Vec<NewEmbedding> = every.iter().map(|&c| embedding(c)).collect();
        store(&cache, &hashes, &embeddings, Some(&grouping())).unwrap();

        // The same frames again: signals stay, the grouping goes.
        rescan(&data, &shoot, &all);
        let stored = load(&cache).unwrap();
        assert_eq!((stored.hashes.len(), stored.embeddings.len()), (4, 4));
        let (groups, scenes) = load_grouping(&cache).unwrap();
        assert!(groups.is_empty() && scenes.is_empty());

        // b's preview moved, c turned, d is gone: only a's signals stay.
        rescan(
            &data,
            &shoot,
            &[
                frame('a', 0, 50, 1),
                frame('b', 1, 60, 1),
                frame('c', 2, 50, 6),
            ],
        );
        let stored = load(&cache).unwrap();
        assert_eq!(stored.hashes.keys().cloned().collect::<Vec<_>>(), [id('a')]);
        assert_eq!(
            stored.embeddings.keys().cloned().collect::<Vec<_>>(),
            [id('a')]
        );
    }
}
