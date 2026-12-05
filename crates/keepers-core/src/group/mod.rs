//! Groups and duplicates (`docs/modules/04-groups-and-duplicates.md`): bursts and near-duplicates
//! grouped so that only the best frame of each needs a look, and the shoot cut into scenes. Each
//! frame's difference hash and, when the optional similarity model is ready, its CLIP embedding
//! are computed once and cached; groups and scenes are recomputed from them on every run and
//! printed as `keepers.groups/1`. Without the model grouping works on hashes alone and says so.

mod candidates;
mod clip;
mod components;
mod dhash;
mod scenes;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use crate::models::SimilarityAvailability;
pub use candidates::{
    FrameSignals, HASH_CANDIDATE_BITS, HASH_CANDIDATE_WINDOW_MS, candidate_pairs, confirmed_pairs,
};
pub use clip::{
    CLIP_DIM, CLIP_INPUT, CLIP_MEAN, CLIP_STD, Clip, centre_crop, clip_resize, clip_tensor, cosine,
    embed, l2_normalise,
};
pub use components::{Group, group_frames};
pub use dhash::{DHASH_VERSION, dhash, hamming, luma_image};
pub use scenes::{SCENE_GAP_MS, SCENE_MIN_COSINE, Scene, scenes_of};

use crate::cache::groups::{
    self as stored_groups, GroupingFrame, NewEmbedding, NewGroup, NewGrouping, NewHash, NewScene,
    StoredEmbedding,
};
use crate::cache::{CacheError, ShootCache};
use crate::env::CancelToken;
use crate::ingest::{self, FrameId, PreviewError, ScanResult};
use crate::models::{Models, embedding_model_key};
use crate::progress::{Progress, ProgressEvent};
use crate::score::{DocumentError, run_indexed};

/// The schema name of the groups document.
pub const GROUPS_SCHEMA: &str = "keepers.groups/1";
/// The progress and log stage name.
const STAGE: &str = "group";
/// In `clip` mode at most this many frames run at once: each CLIP session holds the model's
/// weights (about 350 MB).
const MAX_CLIP_FRAMES: usize = 2;

/// How alike two frames must be to share a group. Serialised as `loose`, `normal`, `strict`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strictness {
    /// Cosine ≥ 0.88, or at most 14 differing hash bits.
    Loose,
    /// Cosine ≥ 0.92, or at most 10 differing hash bits.
    #[default]
    Normal,
    /// Cosine ≥ 0.95, or at most 6 differing hash bits.
    Strict,
}

impl Strictness {
    /// The name used in JSON and in the settings hash.
    pub fn as_str(self) -> &'static str {
        match self {
            Strictness::Loose => "loose",
            Strictness::Normal => "normal",
            Strictness::Strict => "strict",
        }
    }

    /// The smallest cosine that confirms a candidate in `clip` mode.
    pub fn min_cosine(self) -> f64 {
        match self {
            Strictness::Loose => 0.88,
            Strictness::Normal => 0.92,
            Strictness::Strict => 0.95,
        }
    }

    /// The most differing hash bits that confirm a candidate in `hash_only` mode.
    pub fn max_hash_bits(self) -> u32 {
        match self {
            Strictness::Loose => 14,
            Strictness::Normal => 10,
            Strictness::Strict => 6,
        }
    }
}

/// How candidates are confirmed. Serialised as `clip` or `hash_only`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupingMode {
    /// By CLIP similarity: the similarity model is ready.
    Clip,
    /// By difference hash alone.
    HashOnly,
}

impl GroupingMode {
    /// The name used in JSON and in the settings hash.
    pub fn as_str(self) -> &'static str {
        match self {
            GroupingMode::Clip => "clip",
            GroupingMode::HashOnly => "hash_only",
        }
    }

    /// `clip` exactly when the similarity model is ready.
    pub fn of(availability: &SimilarityAvailability) -> GroupingMode {
        if *availability == SimilarityAvailability::Ready {
            GroupingMode::Clip
        } else {
            GroupingMode::HashOnly
        }
    }
}

/// The settings grouping depends on. Strictness and the burst gap are fields of the cull
/// settings (module 05).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupSettings {
    /// How alike frames must be.
    pub strictness: Strictness,
    /// Adjacent frames at most this many seconds apart are burst candidates.
    pub burst_gap_s: f64,
    /// A group never has more frames than this.
    pub max_group: usize,
}

impl Default for GroupSettings {
    fn default() -> Self {
        GroupSettings {
            strictness: Strictness::Normal,
            burst_gap_s: 2.0,
            max_group: 40,
        }
    }
}

/// The first 16 hex digits of SHA-256 over the canonical JSON (keys sorted, no spaces, numbers
/// as `serde_json` writes an f64 or an integer) of
/// `{"burst_gap_s","grouping","max_group","strictness"}`. The map is sorted explicitly: the
/// core's `serde_json` keeps insertion order in its own objects.
pub fn settings_hash(settings: &GroupSettings, mode: GroupingMode) -> String {
    let mut canonical: BTreeMap<&str, serde_json::Value> = BTreeMap::new();
    canonical.insert("burst_gap_s", settings.burst_gap_s.into());
    canonical.insert("grouping", mode.as_str().into());
    canonical.insert("max_group", settings.max_group.into());
    canonical.insert("strictness", settings.strictness.as_str().into());
    let text = serde_json::to_string(&canonical).expect("the grouping settings serialise");
    Sha256::digest(text.as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// How to run grouping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupOptions {
    /// Worker threads; 0 is one per logical CPU. In `clip` mode at most two run.
    pub threads: usize,
}

/// A problem that stops grouping. A missing similarity model is not one: grouping then uses
/// hashes only.
#[derive(Debug)]
pub enum GroupError {
    /// The shoot's cache could not be read or written.
    Cache(CacheError),
    /// The verified similarity model failed to run.
    Model(String),
}

impl fmt::Display for GroupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GroupError::Cache(e) => {
                write!(f, "Grouping could not read or write Keepers' data: {e}")
            }
            GroupError::Model(e) => write!(f, "The similarity model failed to run: {e}"),
        }
    }
}

impl std::error::Error for GroupError {}

impl From<CacheError> for GroupError {
    fn from(e: CacheError) -> Self {
        GroupError::Cache(e)
    }
}

/// One frame of `keepers.groups/1`: `{"index","frame_id","group","rank","scene"}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameGroup {
    /// The frame's index.
    pub index: u32,
    /// The frame's identity.
    pub frame_id: FrameId,
    /// Its group's id; `None` for a frame in no group.
    pub group: Option<String>,
    /// Its position in the group by index (0 for the first) until module 05 ranks members.
    pub rank: Option<u32>,
    /// Its scene's id.
    pub scene: String,
}

/// A frame whose preview could not be decoded in this run: it has no hash and no embedding, so
/// it is in no group, and it is tried again next time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameGroupError {
    /// The frame's index.
    pub index: u32,
    /// The frame's identity.
    pub frame_id: FrameId,
    /// The primary file, relative to the shoot's folder, with `/`.
    pub path: String,
    /// `preview_decode_failed`.
    pub code: String,
    /// One sentence for a person.
    pub message: String,
}

impl FrameGroupError {
    fn preview_decode_failed(frame: &GroupingFrame) -> FrameGroupError {
        FrameGroupError {
            index: frame.index,
            frame_id: frame.frame_id.clone(),
            path: frame.path.clone(),
            code: "preview_decode_failed".to_string(),
            message: format!(
                "{}: the embedded preview could not be decoded; not grouped by similarity.",
                frame.path
            ),
        }
    }
}

impl From<&FrameGroupError> for DocumentError {
    fn from(e: &FrameGroupError) -> Self {
        DocumentError {
            path: e.path.clone(),
            code: e.code.clone(),
            message: e.message.clone(),
        }
    }
}

/// What grouping a shoot found.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupsResult {
    /// How candidates were confirmed.
    pub mode: GroupingMode,
    /// Whether the similarity model was ready, and why not.
    pub availability: SimilarityAvailability,
    /// The settings hash the groups are stored with.
    pub settings_hash: String,
    /// Every frame, by index (none in a cancelled run).
    pub frames: Vec<FrameGroup>,
    /// Every group, by id (none in a cancelled run).
    pub groups: Vec<Group>,
    /// Every scene, by index (none in a cancelled run).
    pub scenes: Vec<Scene>,
    /// Frames in no group.
    pub singletons: u32,
    /// Frames whose preview could not be decoded.
    pub errors: Vec<FrameGroupError>,
    /// Frames whose hash (and in `clip` mode embedding) this run computed.
    pub recomputed: u32,
    /// Whether the run was cancelled; the hashes and embeddings computed before are stored.
    pub cancelled: bool,
}

impl GroupsResult {
    /// The result of a shoot without frames.
    pub fn empty(availability: SimilarityAvailability, settings: &GroupSettings) -> GroupsResult {
        let mode = GroupingMode::of(&availability);
        GroupsResult {
            mode,
            availability,
            settings_hash: settings_hash(settings, mode),
            frames: Vec::new(),
            groups: Vec::new(),
            scenes: Vec::new(),
            singletons: 0,
            errors: Vec::new(),
            recomputed: 0,
            cancelled: false,
        }
    }
}

/// What a frame needs this run.
#[derive(Clone, Copy, Debug)]
struct Needs {
    hash: bool,
    embedding: bool,
}

/// How one frame fared in the parallel step.
enum Outcome {
    /// Everything it needs was stored already; nothing was decoded.
    Cached,
    /// What this run computed for it.
    Computed {
        hash: Option<u64>,
        embedding: Option<Vec<f32>>,
    },
    /// Its preview could not be read or decoded.
    Failed,
    /// The cache could not be read: the run stops.
    CacheFailed(CacheError),
    /// The similarity model failed: the run stops.
    ModelFailed(String),
    /// Not started: the run was cancelled or stopped first.
    Skipped,
}

/// Whether a stored embedding was made by this model: its key, 512 values, 2,048 bytes.
fn is_current(stored: &StoredEmbedding, model_key: &str) -> bool {
    stored.model == model_key
        && stored.dim == CLIP_DIM as i64
        && stored.vector.len() == 4 * CLIP_DIM
}

fn vector_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn vector_of(bytes: &[u8]) -> Vec<f32> {
    let (chunks, _) = bytes.as_chunks::<4>();
    chunks.iter().map(|&c| f32::from_le_bytes(c)).collect()
}

/// [`group_shoot_with`] with one worker per logical CPU.
pub fn group_shoot(
    cache: &mut ShootCache,
    settings: &GroupSettings,
    models: &Models,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<GroupsResult, GroupError> {
    group_shoot_with(
        cache,
        settings,
        models,
        &GroupOptions::default(),
        progress,
        cancel,
    )
}

/// Groups a shoot: computes the hash (and in `clip` mode the embedding) of every frame that has
/// none of the current version, then builds the groups and scenes from every frame's signals and
/// stores them, all in one transaction, with the settings hash. A second run over an unchanged
/// shoot decodes nothing and gives the same result.
///
/// The mode is `clip` only when the similarity model is ready. A frame whose preview cannot be
/// decoded is listed in `errors`, has no hash and no embedding, still gets a scene, and is tried
/// again next time. Only a cache that cannot be read or written, or a verified model that fails
/// to run, stops the run. A cancelled run stores the hashes and embeddings it computed and no
/// groups.
///
/// Progress: a `group` stage of one event per frame, then `done`, which a cancelled run never
/// sends. The token is checked before each frame starts.
pub fn group_shoot_with(
    cache: &ShootCache,
    settings: &GroupSettings,
    models: &Models,
    opts: &GroupOptions,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<GroupsResult, GroupError> {
    let started = cache.env().clock.now_utc();
    let availability = models.similarity_availability();
    // The session and the key its embeddings are stored under; `Ready` loaded both.
    let clip = match GroupingMode::of(&availability) {
        GroupingMode::Clip => models
            .clip()
            .zip(models.similarity_entry().map(embedding_model_key)),
        GroupingMode::HashOnly => None,
    };
    let mode = if clip.is_some() {
        GroupingMode::Clip
    } else {
        GroupingMode::HashOnly
    };
    let hash_key = settings_hash(settings, mode);
    let stored = stored_groups::load(cache)?;
    let total = stored.frames.len();
    tracing::info!(
        stage = STAGE,
        frames = total,
        mode = mode.as_str(),
        "stage start"
    );
    progress.report(&ProgressEvent::Stage {
        stage: STAGE.into(),
        total: total as u64,
    });
    let done = Mutex::new(0u64);
    // Under one lock, so `done` rises by one per event whatever the thread.
    let tick = || {
        let mut count = done.lock().unwrap_or_else(PoisonError::into_inner);
        *count += 1;
        progress.report(&ProgressEvent::Progress {
            stage: STAGE.into(),
            done: *count,
            total: total as u64,
        });
    };

    let hash_version = i64::from(DHASH_VERSION);
    let needs: Vec<Needs> = stored
        .frames
        .iter()
        .map(|f| Needs {
            hash: stored
                .hashes
                .get(&f.frame_id.0)
                .is_none_or(|h| h.version != hash_version),
            embedding: clip.as_ref().is_some_and(|(_, key)| {
                stored
                    .embeddings
                    .get(&f.frame_id.0)
                    .is_none_or(|e| !is_current(e, key))
            }),
        })
        .collect();
    let stop = AtomicBool::new(false);
    let job = |i: usize| -> Outcome {
        if cancel.is_cancelled() || stop.load(Ordering::SeqCst) {
            return Outcome::Skipped;
        }
        let need = needs[i];
        let outcome = if need.hash || need.embedding {
            // One decode of the preview serves both.
            match ingest::working_image(cache, &stored.frames[i].frame_id) {
                Ok(working) => {
                    let hash = need.hash.then(|| dhash(&luma_image(&working)));
                    match clip.as_ref().filter(|_| need.embedding) {
                        Some((session, _)) => match embed(session, &working) {
                            Ok(v) => Outcome::Computed {
                                hash,
                                embedding: Some(v.to_vec()),
                            },
                            Err(GroupError::Model(e)) => Outcome::ModelFailed(e),
                            Err(GroupError::Cache(e)) => Outcome::CacheFailed(e),
                        },
                        None => Outcome::Computed {
                            hash,
                            embedding: None,
                        },
                    }
                }
                Err(PreviewError::Cache(e)) => Outcome::CacheFailed(e),
                Err(_) => Outcome::Failed,
            }
        } else {
            Outcome::Cached
        };
        if matches!(outcome, Outcome::CacheFailed(_) | Outcome::ModelFailed(_)) {
            stop.store(true, Ordering::SeqCst);
            return outcome;
        }
        tick();
        outcome
    };
    let threads = match mode {
        GroupingMode::Clip if opts.threads == 0 || opts.threads > MAX_CLIP_FRAMES => {
            MAX_CLIP_FRAMES
        }
        _ => opts.threads,
    };
    let outcomes = run_indexed(threads, total, &job);
    let cancelled = cancel.is_cancelled();

    let mut new_hashes = Vec::new();
    let mut new_embeddings = Vec::new();
    let mut errors = Vec::new();
    let mut recomputed = 0u32;
    let mut signals = Vec::with_capacity(total);
    for (frame, outcome) in stored.frames.iter().zip(outcomes) {
        let id = &frame.frame_id;
        let mut hash = stored
            .hashes
            .get(&id.0)
            .filter(|h| h.version == hash_version)
            .map(|h| h.dhash as u64);
        let mut embedding = clip.as_ref().and_then(|(_, key)| {
            stored
                .embeddings
                .get(&id.0)
                .filter(|e| is_current(e, key))
                .map(|e| vector_of(&e.vector))
        });
        match outcome {
            Outcome::Cached | Outcome::Skipped => {}
            Outcome::Computed {
                hash: new_hash,
                embedding: new_embedding,
            } => {
                recomputed += 1;
                if let Some(h) = new_hash {
                    new_hashes.push(NewHash {
                        frame_id: id.clone(),
                        dhash: h as i64,
                        version: DHASH_VERSION,
                    });
                    hash = Some(h);
                }
                if let (Some(v), Some((_, key))) = (new_embedding, clip.as_ref()) {
                    new_embeddings.push(NewEmbedding {
                        frame_id: id.clone(),
                        model: key.clone(),
                        dim: CLIP_DIM as u32,
                        vector: vector_bytes(&v),
                    });
                    embedding = Some(v);
                }
            }
            Outcome::Failed => {
                errors.push(FrameGroupError::preview_decode_failed(frame));
                hash = None;
                embedding = None;
            }
            Outcome::CacheFailed(e) => {
                tracing::info!(stage = STAGE, code = "io", "stopped");
                return Err(GroupError::Cache(e));
            }
            Outcome::ModelFailed(e) => {
                tracing::info!(stage = STAGE, code = "model_failed", "stopped");
                return Err(GroupError::Model(e));
            }
        }
        signals.push(FrameSignals {
            capture_ms: frame.capture_ms,
            dhash: hash,
            embedding,
        });
    }
    let (frames, groups, scenes) = if cancelled {
        (Vec::new(), Vec::new(), Vec::new())
    } else {
        let groups = group_frames(&signals, settings, mode);
        let scenes = scenes_of(&signals, mode);
        let frames = frame_groups(&stored.frames, &groups, &scenes);
        (frames, groups, scenes)
    };
    let grouping = (!cancelled).then(|| NewGrouping {
        settings_hash: hash_key.clone(),
        groups: groups
            .iter()
            .map(|g| {
                let id_of = |m: u32| stored.frames[m as usize].frame_id.clone();
                NewGroup {
                    group_id: g.id.clone(),
                    // Until module 05 ranks the members, the first one is the best.
                    best_frame_id: id_of(g.members[0]),
                    members: (0u32..)
                        .zip(&g.members)
                        .map(|(r, &m)| (id_of(m), r))
                        .collect(),
                }
            })
            .collect(),
        scenes: scenes
            .iter()
            .map(|s| NewScene {
                scene_id: s.id.clone(),
                first: s.first,
                last: s.last,
            })
            .collect(),
    });
    if grouping.is_some() || !new_hashes.is_empty() || !new_embeddings.is_empty() {
        stored_groups::store(cache, &new_hashes, &new_embeddings, grouping.as_ref())?;
    }
    let grouped: usize = groups.iter().map(|g| g.members.len()).sum();
    let singletons = (frames.len() - grouped) as u32;

    if !errors.is_empty() {
        tracing::info!(
            stage = STAGE,
            code = "preview_decode_failed",
            count = errors.len(),
            "frames not grouped by similarity"
        );
    }
    tracing::info!(
        stage = STAGE,
        frames = total,
        mode = mode.as_str(),
        groups = groups.len(),
        singletons,
        scenes = scenes.len(),
        recomputed,
        errors = errors.len(),
        elapsed_ms = cache.env().clock.now_utc().unix_ms() - started.unix_ms(),
        cancelled,
        "stage end"
    );
    if !cancelled {
        progress.report(&ProgressEvent::Done {
            stage: STAGE.into(),
        });
    }
    Ok(GroupsResult {
        mode,
        availability,
        settings_hash: hash_key,
        frames,
        groups,
        scenes,
        singletons,
        errors,
        recomputed,
        cancelled,
    })
}

/// Every frame's group, rank and scene, by index.
fn frame_groups(frames: &[GroupingFrame], groups: &[Group], scenes: &[Scene]) -> Vec<FrameGroup> {
    let mut membership: BTreeMap<u32, (&str, u32)> = BTreeMap::new();
    for g in groups {
        for (rank, &m) in (0u32..).zip(&g.members) {
            membership.insert(m, (g.id.as_str(), rank));
        }
    }
    let mut scene_of = scenes.iter().peekable();
    frames
        .iter()
        .enumerate()
        .map(|(i, frame)| {
            let i = i as u32;
            while scene_of.peek().is_some_and(|s| s.last < i) {
                scene_of.next();
            }
            let member = membership.get(&i);
            FrameGroup {
                index: frame.index,
                frame_id: frame.frame_id.clone(),
                group: member.map(|(id, _)| (*id).to_string()),
                rank: member.map(|&(_, rank)| rank),
                scene: scene_of.peek().map(|s| s.id.clone()).unwrap_or_default(),
            }
        })
        .collect()
}

/// The `keepers.groups/1` document of a scan and its grouping: `{"schema","shoot_id","grouping",
/// "settings_hash","frames","groups","scenes","singletons","errors","summary":{"frames",
/// "recomputed"}}`. `errors` merges the scan's file errors with the frames whose preview did not
/// decode, by path bytewise, then code.
pub fn groups_document(scan: &ScanResult, result: &GroupsResult) -> serde_json::Value {
    let mut errors: Vec<DocumentError> = scan
        .errors
        .iter()
        .map(DocumentError::from)
        .chain(result.errors.iter().map(DocumentError::from))
        .collect();
    errors.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.code.cmp(&b.code)));
    serde_json::json!({
        "schema": GROUPS_SCHEMA,
        "shoot_id": scan.shoot_id,
        "grouping": result.mode,
        "settings_hash": result.settings_hash,
        "frames": result.frames,
        "groups": result.groups,
        "scenes": result.scenes,
        "singletons": result.singletons,
        "errors": errors,
        "summary": {
            "frames": result.frames.len(),
            "recomputed": result.recomputed,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::groups::load_grouping;
    use crate::env::{DirEntryInfo, Env, FileMeta, FsReader, OriginalReader};
    use crate::ingest::{FileError, FileErrorCode, ScanOptions};
    use crate::paths::DataDir;
    use crate::progress::NoProgress;
    use image::codecs::jpeg::JpegEncoder;
    use image::{Rgb, RgbImage};
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    #[test]
    fn the_default_settings_hash_in_hash_only_mode_is_fixed() {
        let defaults = GroupSettings::default();
        assert_eq!(
            defaults,
            GroupSettings {
                strictness: Strictness::Normal,
                burst_gap_s: 2.0,
                max_group: 40
            }
        );
        assert_eq!(
            settings_hash(&defaults, GroupingMode::HashOnly),
            "8d543f4ea86421a4"
        );
        let changed = [
            settings_hash(&defaults, GroupingMode::Clip),
            settings_hash(
                &GroupSettings {
                    strictness: Strictness::Loose,
                    ..defaults
                },
                GroupingMode::HashOnly,
            ),
            settings_hash(
                &GroupSettings {
                    strictness: Strictness::Strict,
                    ..defaults
                },
                GroupingMode::HashOnly,
            ),
            settings_hash(
                &GroupSettings {
                    burst_gap_s: 2.5,
                    ..defaults
                },
                GroupingMode::HashOnly,
            ),
            settings_hash(
                &GroupSettings {
                    max_group: 41,
                    ..defaults
                },
                GroupingMode::HashOnly,
            ),
        ];
        for (k, hash) in changed.iter().enumerate() {
            assert_eq!(hash.len(), 16);
            assert_ne!(hash, "8d543f4ea86421a4", "change {k}");
            assert!(changed[..k].iter().all(|h| h != hash), "change {k}");
        }
    }

    #[test]
    fn names_serialise_as_the_spec_says() {
        for (s, name) in [
            (Strictness::Loose, "loose"),
            (Strictness::Normal, "normal"),
            (Strictness::Strict, "strict"),
        ] {
            assert_eq!(serde_json::to_value(s).unwrap(), name);
            assert_eq!(s.as_str(), name);
        }
        assert_eq!(serde_json::to_value(GroupingMode::Clip).unwrap(), "clip");
        assert_eq!(
            serde_json::to_value(GroupingMode::HashOnly).unwrap(),
            "hash_only"
        );
        let frame = FrameGroup {
            index: 3,
            frame_id: FrameId("f".repeat(32)),
            group: None,
            rank: None,
            scene: "s002".into(),
        };
        assert_eq!(
            serde_json::to_string(&frame).unwrap(),
            format!(
                "{{\"index\":3,\"frame_id\":\"{}\",\"group\":null,\"rank\":null,\"scene\":\"s002\"}}",
                "f".repeat(32)
            )
        );
        assert_eq!(
            GroupingMode::of(&SimilarityAvailability::RuntimeMissing),
            GroupingMode::HashOnly
        );
        assert_eq!(
            GroupingMode::of(&SimilarityAvailability::Ready),
            GroupingMode::Clip
        );
    }

    #[test]
    fn errors_read_as_the_spec_says() {
        let cache = GroupError::Cache(CacheError::Io(io::Error::other("disk on fire")));
        assert_eq!(
            cache.to_string(),
            "Grouping could not read or write Keepers' data: disk on fire"
        );
        assert_eq!(
            GroupError::Model("bad shape".into()).to_string(),
            "The similarity model failed to run: bad shape"
        );
    }

    #[test]
    fn vectors_round_trip_through_bytes() {
        let v = [0.25f32, -1.5, f32::MIN_POSITIVE];
        assert_eq!(vector_of(&vector_bytes(&v)), v);
        assert_eq!(vector_bytes(&[1.0])[..], 1.0f32.to_le_bytes());
    }

    /// A horizontal ramp (rising, or falling when `falling`), encoded at `quality`.
    fn jpeg(falling: bool, quality: u8) -> Vec<u8> {
        let img = RgbImage::from_fn(120, 80, |x, y| {
            let r = if falling { 240 - 2 * x } else { 2 * x };
            Rgb([r as u8, (y * 3) as u8, 100])
        });
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, quality)
            .encode_image(&img)
            .unwrap();
        out
    }

    struct Shoot {
        _dir: tempfile::TempDir,
        photos: PathBuf,
        data: DataDir,
        env: Env,
    }

    impl Shoot {
        /// a.jpg and b.jpg: one ramp at two qualities; c.jpg: the ramp mirrored. No EXIF, so no
        /// capture times: the frames sort by name.
        fn new() -> Shoot {
            let dir = tempfile::tempdir().unwrap();
            let photos = dir.path().join("photos");
            std::fs::create_dir_all(&photos).unwrap();
            std::fs::write(photos.join("a.jpg"), jpeg(false, 90)).unwrap();
            std::fs::write(photos.join("b.jpg"), jpeg(false, 80)).unwrap();
            std::fs::write(photos.join("c.jpg"), jpeg(true, 90)).unwrap();
            Shoot {
                data: DataDir::under(dir.path().join("data")),
                env: Env::fixed("2026-01-01T00:00:00.000Z".parse().unwrap()),
                photos,
                _dir: dir,
            }
        }

        fn scan(&self, env: &Env) -> (ScanResult, ShootCache) {
            let opts = ScanOptions {
                data_dir: self.data.clone(),
                threads: 1,
            };
            let scan =
                ingest::scan(&self.photos, &opts, env, &NoProgress, &CancelToken::new()).unwrap();
            let cache = ShootCache::open(&self.data, &scan.shoot_id, env).unwrap();
            (scan, cache)
        }
    }

    fn no_models() -> (tempfile::TempDir, Models) {
        let empty = tempfile::tempdir().unwrap();
        let models = Models::open(empty.path(), &[]);
        (empty, models)
    }

    #[test]
    fn without_the_model_frames_are_grouped_by_hash_and_cached() {
        let shoot = Shoot::new();
        let (scan, mut cache) = shoot.scan(&shoot.env);
        let (_empty, models) = no_models();
        let seen = Mutex::new(Vec::new());
        let record = |e: &ProgressEvent| seen.lock().unwrap().push(e.clone());
        let settings = GroupSettings::default();
        let first =
            group_shoot(&mut cache, &settings, &models, &record, &CancelToken::new()).unwrap();
        assert_eq!(first.mode, GroupingMode::HashOnly);
        assert_eq!(first.availability, SimilarityAvailability::ModelMissing);
        assert_eq!(first.settings_hash, "8d543f4ea86421a4");
        assert_eq!(
            first.groups,
            [Group {
                id: "g0001".into(),
                members: vec![0, 1]
            }]
        );
        assert_eq!((first.singletons, first.recomputed), (1, 3));
        assert!(!first.cancelled && first.errors.is_empty());
        let events = seen.into_inner().unwrap();
        assert_eq!(events.len(), 5, "stage, 3 frames, done");
        assert_eq!(
            events[4],
            ProgressEvent::Done {
                stage: "group".into()
            }
        );

        let doc = groups_document(&scan, &first);
        let keys: Vec<&str> = doc
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "schema",
                "shoot_id",
                "grouping",
                "settings_hash",
                "frames",
                "groups",
                "scenes",
                "singletons",
                "errors",
                "summary"
            ]
        );
        assert_eq!(doc["schema"], GROUPS_SCHEMA);
        assert_eq!(doc["grouping"], "hash_only");
        assert_eq!(
            serde_json::to_string(&doc["frames"][1]).unwrap(),
            format!(
                "{{\"index\":1,\"frame_id\":\"{}\",\"group\":\"g0001\",\"rank\":1,\"scene\":\"s001\"}}",
                scan.frames[1].frame_id
            )
        );
        assert_eq!(doc["frames"][2]["group"], serde_json::Value::Null);
        assert_eq!(
            doc["scenes"],
            serde_json::json!([{"id": "s001", "first": 0, "last": 2}])
        );
        assert_eq!(
            doc["summary"],
            serde_json::json!({"frames": 3, "recomputed": 3})
        );
        let (groups, scenes) = load_grouping(&cache).unwrap();
        assert_eq!(groups["g0001"].settings_hash, "8d543f4ea86421a4");
        assert_eq!(groups["g0001"].best_frame_id, scan.frames[0].frame_id.0);
        assert_eq!(groups["g0001"].members.len(), 2);
        assert_eq!(scenes, [("s001".to_string(), 0, 2)]);

        // Nothing changed: nothing is decoded and the document is the same. Another strictness
        // recomputes nothing and gives another settings hash.
        let opts = GroupOptions { threads: 2 };
        let again = group_shoot_with(
            &cache,
            &settings,
            &models,
            &opts,
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(again.recomputed, 0);
        let mut doc_again = groups_document(&scan, &again);
        doc_again["summary"]["recomputed"] = 3.into();
        assert_eq!(doc_again, doc);
        let strict = GroupSettings {
            strictness: Strictness::Strict,
            ..settings
        };
        let other = group_shoot_with(
            &cache,
            &strict,
            &models,
            &opts,
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(other.recomputed, 0);
        assert_ne!(other.settings_hash, first.settings_hash);
        assert_eq!(
            load_grouping(&cache).unwrap().0["g0001"].settings_hash,
            other.settings_hash
        );
    }

    #[test]
    fn a_cancelled_run_keeps_its_hashes_and_stores_no_groups() {
        let shoot = Shoot::new();
        let (_, cache) = shoot.scan(&shoot.env);
        let (_empty, models) = no_models();
        let token = CancelToken::new();
        let seen = Mutex::new(Vec::new());
        // Ctrl-C arrives as the first frame finishes.
        let cancel_after_one = |e: &ProgressEvent| {
            if matches!(e, ProgressEvent::Progress { .. }) {
                token.cancel();
            }
            seen.lock().unwrap().push(e.clone());
        };
        let opts = GroupOptions { threads: 1 };
        let result = group_shoot_with(
            &cache,
            &GroupSettings::default(),
            &models,
            &opts,
            &cancel_after_one,
            &token,
        )
        .unwrap();
        assert!(result.cancelled);
        assert_eq!(result.recomputed, 1);
        assert!(result.frames.is_empty() && result.groups.is_empty());
        let events = seen.into_inner().unwrap();
        assert_eq!(events.len(), 2, "stage and one frame: {events:?}");
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, ProgressEvent::Done { .. }))
        );
        let (groups, scenes) = load_grouping(&cache).unwrap();
        assert!(groups.is_empty() && scenes.is_empty());
        assert_eq!(stored_groups::load(&cache).unwrap().hashes.len(), 1);
        // The next run computes only the other two.
        let next = group_shoot_with(
            &cache,
            &GroupSettings::default(),
            &models,
            &opts,
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!((next.recomputed, next.groups.len()), (2, 1));
    }

    /// Reads the real files, but answers garbage for one file's bytes.
    struct Garble(&'static str);

    impl OriginalReader for Garble {
        fn metadata(&self, path: &Path) -> io::Result<FileMeta> {
            FsReader.metadata(path)
        }
        fn read_at(&self, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            let bytes = FsReader.read_at(path, offset, len)?;
            Ok(if path.ends_with(self.0) {
                vec![0x5A; bytes.len()]
            } else {
                bytes
            })
        }
        fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntryInfo>> {
            FsReader.read_dir(path)
        }
    }

    #[test]
    fn a_frame_that_does_not_decode_is_listed_ungrouped_and_tried_again() {
        let shoot = Shoot::new();
        let (mut scan, cache) = shoot.scan(&shoot.env);
        let garbled_env = Env {
            clock: shoot.env.clock.clone(),
            reader: Arc::new(Garble("b.jpg")),
        };
        let garbled = ShootCache::open(&shoot.data, &scan.shoot_id, &garbled_env).unwrap();
        let (_empty, models) = no_models();
        let settings = GroupSettings::default();
        let opts = GroupOptions { threads: 2 };
        let first = group_shoot_with(
            &garbled,
            &settings,
            &models,
            &opts,
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap();
        assert!(first.groups.is_empty());
        assert_eq!((first.singletons, first.recomputed), (3, 2));
        assert_eq!(first.frames[1].scene, "s001", "it still has a scene");
        scan.errors = vec![
            FileError::new("z.cr2", FileErrorCode::TruncatedFile),
            FileError::new("b.jpg", FileErrorCode::NoPreview),
        ];
        let doc = groups_document(&scan, &first);
        let order: Vec<(&str, &str)> = doc["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["path"].as_str().unwrap(), e["code"].as_str().unwrap()))
            .collect();
        assert_eq!(
            order,
            [
                ("b.jpg", "no_preview"),
                ("b.jpg", "preview_decode_failed"),
                ("z.cr2", "truncated_file")
            ]
        );
        assert_eq!(
            doc["errors"][1]["message"],
            "b.jpg: the embedded preview could not be decoded; not grouped by similarity."
        );
        let second = group_shoot_with(
            &cache,
            &settings,
            &models,
            &opts,
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!((second.recomputed, second.groups.len()), (1, 1));
    }

    #[test]
    fn an_empty_result_carries_the_mode_and_hash() {
        let empty = GroupsResult::empty(
            SimilarityAvailability::ModelMissing,
            &GroupSettings::default(),
        );
        assert_eq!(empty.mode, GroupingMode::HashOnly);
        assert_eq!(empty.settings_hash, "8d543f4ea86421a4");
        assert!(empty.frames.is_empty() && !empty.cancelled);
    }

    /// The models folder of the repository (`scripts/fetch-models.sh --group similarity`), when
    /// the similarity model and the runtime are installed there.
    fn installed_clip() -> Option<Models> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("models");
        let runtime = dir
            .join("onnxruntime")
            .join(crate::models::runtime_library_name());
        let models = Models::open(&dir, &[runtime]);
        if models.similarity_availability() == SimilarityAvailability::Ready {
            Some(models)
        } else {
            eprintln!(
                "skipped: similarity model or ONNX Runtime not installed (scripts/fetch-models.sh)"
            );
            None
        }
    }

    #[test]
    fn with_the_installed_model_frames_are_embedded_once() {
        let Some(models) = installed_clip() else {
            return;
        };
        let shoot = Shoot::new();
        let (scan, cache) = shoot.scan(&shoot.env);
        let settings = GroupSettings::default();
        let opts = GroupOptions { threads: 4 };
        let first = group_shoot_with(
            &cache,
            &settings,
            &models,
            &opts,
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(first.mode, GroupingMode::Clip);
        assert_eq!(first.recomputed, 3);
        assert_ne!(first.settings_hash, "8d543f4ea86421a4");
        let stored = stored_groups::load(&cache).unwrap();
        assert_eq!(stored.embeddings.len(), 3);
        for e in stored.embeddings.values() {
            assert_eq!(e.model, "clip-vit-b32@c68d3d9a200ddd2a");
            assert_eq!(e.dim, 512);
            let v = vector_of(&e.vector);
            let norm = v.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>().sqrt();
            assert!((norm - 1.0).abs() < 1e-5, "norm {norm}");
        }
        // The two qualities of one ramp are one picture.
        assert_eq!(first.groups.len(), 1);
        assert_eq!(first.groups[0].members, [0, 1]);
        let again = group_shoot_with(
            &cache,
            &settings,
            &models,
            &opts,
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(again.recomputed, 0);
        assert_eq!(
            groups_document(&scan, &again)["frames"],
            groups_document(&scan, &first)["frames"]
        );
    }
}
