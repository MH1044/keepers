//! Technical scores (`docs/modules/02-technical-scores.md`): sharpness, motion, exposure and noise
//! of every frame, computed on the working image, cached per scorer version in the shoot's
//! `scores` table, and printed as `keepers.scores/1`.
//!
//! Each frame is decoded once and computed from start to end on one thread, with every sum in
//! row-major order, so the numbers do not depend on the thread count. Results are sorted by
//! frame index and stored in one transaction after the parallel step; documents are always
//! built from the stored rows, so a first run and a cached run print the same values.

mod exposure;
mod luma;
mod motion;
mod noise;
mod registry;
mod sharpness;
mod working;

use std::fmt;
use std::num::NonZero;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use rayon::prelude::*;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};

pub use exposure::{Exposure, ExposureFlag, exposure};
pub use luma::{LumaF64, luma_u8};
pub use motion::{Motion, motion};
pub use noise::{Noise, noise};
pub use registry::{
    ExposureScorer, MotionScorer, NoiseScorer, Scorer, SharpnessScorer, builtin_scorers,
};
pub use sharpness::{Sharpness, lap_var, laplacian_interior, sharpness};

use crate::cache::scores::{self, NewScore};
use crate::cache::{CacheError, ShootCache};
use crate::env::CancelToken;
use crate::ingest::{FileError, FrameId, PreviewError, ShootId};
use crate::progress::{Progress, ProgressEvent};
use working::Working;

/// The schema name of the scores document.
pub const SCORES_SCHEMA: &str = "keepers.scores/1";

/// The progress and log stage name.
const STAGE: &str = "score";

/// How to score.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScoreOptions {
    /// Worker threads; 0 is one per logical CPU.
    pub threads: usize,
}

/// Why a frame got no scores. Serialised in snake_case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoreErrorCode {
    /// The frame's embedded preview could not be read or decoded.
    PreviewDecodeFailed,
}

impl ScoreErrorCode {
    /// The snake_case code used in JSON and logs.
    pub fn as_str(self) -> &'static str {
        match self {
            ScoreErrorCode::PreviewDecodeFailed => "preview_decode_failed",
        }
    }
}

/// A frame that got no scores in this run. It is tried again on the next one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameScoreError {
    /// The frame's index.
    pub index: u32,
    /// The frame's identity.
    pub frame_id: FrameId,
    /// The frame's primary file, relative to the shoot's folder, with `/`.
    pub path: String,
    /// Why.
    pub code: ScoreErrorCode,
    /// One sentence for a person.
    pub message: String,
}

impl FrameScoreError {
    fn preview_decode_failed(index: u32, frame_id: &FrameId, path: &str) -> FrameScoreError {
        FrameScoreError {
            index,
            frame_id: frame_id.clone(),
            path: path.to_string(),
            code: ScoreErrorCode::PreviewDecodeFailed,
            message: format!("{path}: the embedded preview could not be decoded; not scored."),
        }
    }
}

/// What a [`score_shoot`] call did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoreSummary {
    /// Frames in the shoot's cache.
    pub frames: u32,
    /// Frames that, after the call, have a current row for every scorer in the list.
    pub scored: u32,
    /// Frames for which at least one scorer ran in this call and its row was stored.
    pub recomputed: u32,
    /// Frames that could not be scored, by index.
    pub errors: Vec<FrameScoreError>,
    /// Whether the run was cancelled; frames computed before that are stored.
    pub cancelled: bool,
}

/// A problem that stops scoring. A frame that cannot be decoded is a [`FrameScoreError`] instead.
#[derive(Debug)]
pub enum ScoreError {
    /// The shoot's cache could not be read or written.
    Cache(CacheError),
}

impl fmt::Display for ScoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScoreError::Cache(e) => {
                write!(f, "Scoring could not read or write Keepers' data: {e}")
            }
        }
    }
}

impl std::error::Error for ScoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ScoreError::Cache(e) => Some(e),
        }
    }
}

impl From<CacheError> for ScoreError {
    fn from(e: CacheError) -> Self {
        ScoreError::Cache(e)
    }
}

/// The current scores of one frame, `values` in the order of the scorer list. Serialised as
/// `{"index","frame_id",<name>: value, …}`.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameScores {
    /// The frame's index.
    pub index: u32,
    /// The frame's identity.
    pub frame_id: FrameId,
    /// Each scorer's name and value.
    pub values: Vec<(String, serde_json::Value)>,
}

impl Serialize for FrameScores {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2 + self.values.len()))?;
        map.serialize_entry("index", &self.index)?;
        map.serialize_entry("frame_id", &self.frame_id)?;
        for (name, value) in &self.values {
            map.serialize_entry(name, value)?;
        }
        map.end()
    }
}

/// One entry of the document's `errors`: a file the scan skipped or a frame that was not scored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentError {
    /// Relative path with `/`.
    pub path: String,
    /// The scan's code (`truncated_file`, …) or `preview_decode_failed`.
    pub code: String,
    /// One sentence for a person.
    pub message: String,
}

impl From<&FileError> for DocumentError {
    fn from(e: &FileError) -> Self {
        DocumentError {
            path: e.rel_path.clone(),
            code: e.code.as_str().to_string(),
            message: e.message.clone(),
        }
    }
}

impl From<&FrameScoreError> for DocumentError {
    fn from(e: &FrameScoreError) -> Self {
        DocumentError {
            path: e.path.clone(),
            code: e.code.as_str().to_string(),
            message: e.message.clone(),
        }
    }
}

/// The document's `summary`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentSummary {
    /// Frames in the shoot.
    pub frames: u32,
    /// Frames with every score.
    pub scored: u32,
    /// Frames computed in this run.
    pub recomputed: u32,
}

/// The `keepers.scores/1` document.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScoresDocument {
    /// Always [`SCORES_SCHEMA`].
    pub schema: &'static str,
    /// The shoot.
    pub shoot_id: ShootId,
    /// Every scored frame, by index.
    pub frames: Vec<FrameScores>,
    /// The scan's file errors and the frames' score errors, by path bytewise, then code.
    pub errors: Vec<DocumentError>,
    /// The counts.
    pub summary: DocumentSummary,
}

/// How one frame fared in the parallel step.
enum FrameOutcome {
    /// Every scorer in the list already had a current row; nothing was decoded.
    Cached,
    /// The values of the scorers the frame needed, in the order of its `needs`.
    Computed(Vec<serde_json::Value>),
    /// The preview could not be read or decoded.
    Failed,
    /// The cache could not be read: the run stops.
    CacheFailed(CacheError),
    /// Not started: the run was cancelled or stopped first.
    Skipped,
}

/// Runs `job` for `0..count` on a local pool of `threads` workers (0: one per logical CPU) and
/// returns the results in index order. The global pool is never used; when the local one cannot
/// be built, the jobs run on the calling thread.
pub(crate) fn run_indexed<T: Send>(
    threads: usize,
    count: usize,
    job: &(dyn Fn(usize) -> T + Sync),
) -> Vec<T> {
    let threads = if threads == 0 {
        std::thread::available_parallelism().map_or(1, NonZero::get)
    } else {
        threads
    };
    match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
        Ok(pool) => pool.install(|| (0..count).into_par_iter().map(job).collect()),
        Err(_) => (0..count).map(job).collect(),
    }
}

/// Scores every frame of a shoot with `scorers`, computing only what is missing: a scorer runs
/// for a frame when the frame has no row for it or the row has another version. Rows of
/// scorers not in the list are left alone. A frame whose preview cannot be decoded is listed in
/// [`ScoreSummary::errors`] and tried again next time; only a cache that cannot be read or
/// written stops the run.
///
/// Progress: a `score` stage of one event per frame (cached, computed or failed), then `done`,
/// which a cancelled run never sends. The token is checked before each frame starts.
pub fn score_shoot(
    cache: &ShootCache,
    scorers: &[&dyn Scorer],
    opts: &ScoreOptions,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<ScoreSummary, ScoreError> {
    let started = cache.env().clock.now_utc();
    // One connection, closed before any frame is decoded.
    let stored = scores::load(cache, false)?;
    let total = stored.frames.len();
    tracing::info!(stage = STAGE, frames = total, "stage start");
    progress.report(&ProgressEvent::Stage {
        stage: STAGE.into(),
        total: total as u64,
    });
    // For each frame, the positions in `scorers` of the scorers it needs.
    let needs: Vec<Vec<usize>> = stored
        .frames
        .iter()
        .map(|frame| {
            scorers
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    stored
                        .row(&frame.frame_id, s.name())
                        .is_none_or(|row| row.version != i64::from(s.version()))
                })
                .map(|(k, _)| k)
                .collect()
        })
        .collect();

    let done = Mutex::new(0u64);
    let stop = AtomicBool::new(false);
    let job = |i: usize| -> FrameOutcome {
        if cancel.is_cancelled() || stop.load(Ordering::SeqCst) {
            return FrameOutcome::Skipped;
        }
        let outcome = if needs[i].is_empty() {
            FrameOutcome::Cached
        } else {
            match Working::load(cache, &stored.frames[i].frame_id) {
                Ok(working) => FrameOutcome::Computed(
                    needs[i]
                        .iter()
                        .map(|&k| scorers[k].score(&working.luma, &working.rgb))
                        .collect(),
                ),
                Err(PreviewError::Cache(e)) => {
                    stop.store(true, Ordering::SeqCst);
                    return FrameOutcome::CacheFailed(e);
                }
                Err(_) => FrameOutcome::Failed,
            }
        };
        // Under one lock, so `done` rises by one per event whatever the thread.
        let mut count = done.lock().unwrap_or_else(PoisonError::into_inner);
        *count += 1;
        progress.report(&ProgressEvent::Progress {
            stage: STAGE.into(),
            done: *count,
            total: total as u64,
        });
        outcome
    };
    let outcomes = run_indexed(opts.threads, total, &job);
    let cancelled = cancel.is_cancelled();

    let mut rows = Vec::new();
    let mut errors = Vec::new();
    let (mut scored, mut recomputed) = (0u32, 0u32);
    for ((frame, needed), outcome) in stored.frames.iter().zip(&needs).zip(outcomes) {
        match outcome {
            FrameOutcome::Cached => scored += 1,
            FrameOutcome::Computed(values) => {
                scored += 1;
                recomputed += 1;
                for (&k, value) in needed.iter().zip(values) {
                    rows.push(NewScore {
                        frame_id: frame.frame_id.clone(),
                        scorer: scorers[k].name().to_string(),
                        version: scorers[k].version(),
                        value: serde_json::to_string(&value).expect("a JSON value serialises"),
                    });
                }
            }
            FrameOutcome::Failed => errors.push(FrameScoreError::preview_decode_failed(
                frame.index,
                &frame.frame_id,
                &frame.path,
            )),
            FrameOutcome::CacheFailed(e) => {
                tracing::info!(stage = STAGE, code = "io", "stopped");
                return Err(ScoreError::Cache(e));
            }
            // A frame that was complete before the call is still complete.
            FrameOutcome::Skipped if needed.is_empty() => scored += 1,
            FrameOutcome::Skipped => {}
        }
    }
    if !rows.is_empty()
        && let Err(e) = scores::store(cache, &rows)
    {
        tracing::info!(stage = STAGE, code = "io", "stopped");
        return Err(ScoreError::Cache(e));
    }

    if !errors.is_empty() {
        tracing::info!(
            stage = STAGE,
            code = ScoreErrorCode::PreviewDecodeFailed.as_str(),
            count = errors.len(),
            "frames not scored"
        );
    }
    if cancelled {
        tracing::info!(stage = STAGE, recomputed, "cancelled");
    }
    tracing::info!(
        stage = STAGE,
        frames = total,
        scored,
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
    Ok(ScoreSummary {
        frames: total as u32,
        scored,
        recomputed,
        errors,
        cancelled,
    })
}

/// The frames that have a current row (the scorer's version) for every scorer in `scorers`, by
/// index, with `values` in the order of the list: exactly the frames [`ScoreSummary::scored`]
/// counts.
pub fn read_scores(
    cache: &ShootCache,
    scorers: &[&dyn Scorer],
) -> Result<Vec<FrameScores>, ScoreError> {
    let stored = scores::load(cache, true)?;
    let mut out = Vec::new();
    'frames: for frame in &stored.frames {
        let mut values = Vec::with_capacity(scorers.len());
        for scorer in scorers {
            let Some(row) = stored
                .row(&frame.frame_id, scorer.name())
                .filter(|row| row.version == i64::from(scorer.version()))
            else {
                continue 'frames;
            };
            let value = serde_json::from_str(&row.value).map_err(|_| {
                ScoreError::Cache(CacheError::Database(format!(
                    "the stored {} score of frame {} is not valid JSON",
                    scorer.name(),
                    frame.index
                )))
            })?;
            values.push((scorer.name().to_string(), value));
        }
        out.push(FrameScores {
            index: frame.index,
            frame_id: frame.frame_id.clone(),
            values,
        });
    }
    Ok(out)
}

/// The `keepers.scores/1` document of a run, built from the stored rows: the scored frames, the
/// scan's file errors merged with the frames' score errors (by path bytewise, then code), and
/// the run's counts.
pub fn scores_document(
    cache: &ShootCache,
    scorers: &[&dyn Scorer],
    summary: &ScoreSummary,
    scan_errors: &[FileError],
) -> Result<ScoresDocument, ScoreError> {
    let frames = read_scores(cache, scorers)?;
    let mut errors: Vec<DocumentError> = scan_errors
        .iter()
        .map(DocumentError::from)
        .chain(summary.errors.iter().map(DocumentError::from))
        .collect();
    errors.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.code.cmp(&b.code)));
    Ok(ScoresDocument {
        schema: SCORES_SCHEMA,
        shoot_id: cache.shoot_id().clone(),
        frames,
        errors,
        summary: DocumentSummary {
            frames: summary.frames,
            scored: summary.scored,
            recomputed: summary.recomputed,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::{DirEntryInfo, Env, FileMeta, FsReader, OriginalReader};
    use crate::ingest::{self, FileErrorCode, ScanOptions, ScanResult};
    use crate::paths::DataDir;
    use crate::progress::NoProgress;
    use image::codecs::jpeg::JpegEncoder;
    use image::{Rgb, RgbImage};
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    /// A small JPEG with detail that depends on `seed`.
    fn jpeg(seed: u32) -> Vec<u8> {
        let img = RgbImage::from_fn(96, 64, |x, y| {
            let v = (x * 7 + y * 13 + seed * 31) % 256;
            let w = if (x / (2 + seed) + y / 3).is_multiple_of(2) {
                40
            } else {
                210
            };
            Rgb([v as u8, w, ((x + y) * seed % 256) as u8])
        });
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 90)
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
        fn new(files: &[(&str, Vec<u8>)]) -> Shoot {
            let dir = tempfile::tempdir().unwrap();
            let photos = dir.path().join("photos");
            std::fs::create_dir_all(&photos).unwrap();
            for (name, bytes) in files {
                std::fs::write(photos.join(name), bytes).unwrap();
            }
            Shoot {
                data: DataDir::under(dir.path().join("data")),
                env: Env::fixed("2026-01-01T00:00:00.000Z".parse().unwrap()),
                photos,
                _dir: dir,
            }
        }

        fn three() -> Shoot {
            Shoot::new(&[("a.jpg", jpeg(1)), ("b.jpg", jpeg(2)), ("c.jpg", jpeg(3))])
        }

        fn scan(&self) -> (ScanResult, ShootCache) {
            let opts = ScanOptions {
                data_dir: self.data.clone(),
                threads: 1,
            };
            let result = ingest::scan(
                &self.photos,
                &opts,
                &self.env,
                &NoProgress,
                &CancelToken::new(),
            )
            .unwrap();
            let cache = ShootCache::open(&self.data, &result.shoot_id, &self.env).unwrap();
            (result, cache)
        }
    }

    fn run(cache: &ShootCache, scorers: &[&dyn Scorer], threads: usize) -> ScoreSummary {
        let opts = ScoreOptions { threads };
        score_shoot(cache, scorers, &opts, &NoProgress, &CancelToken::new()).unwrap()
    }

    fn document(cache: &ShootCache, summary: &ScoreSummary, scan: &ScanResult) -> String {
        let doc = scores_document(cache, &builtin_scorers(), summary, &scan.errors).unwrap();
        serde_json::to_string(&doc).unwrap()
    }

    #[test]
    fn scores_every_frame_once_and_prints_what_was_computed() {
        let shoot = Shoot::three();
        let (scan, cache) = shoot.scan();
        let first = run(&cache, &builtin_scorers(), 2);
        assert_eq!(
            first,
            ScoreSummary {
                frames: 3,
                scored: 3,
                recomputed: 3,
                errors: Vec::new(),
                cancelled: false
            }
        );
        let frames = read_scores(&cache, &builtin_scorers()).unwrap();
        assert_eq!(frames.len(), 3);
        for (i, frame) in frames.iter().enumerate() {
            assert_eq!(frame.index, i as u32);
            assert_eq!(frame.frame_id, scan.frames[i].frame_id);
            let names: Vec<&str> = frame.values.iter().map(|(n, _)| n.as_str()).collect();
            assert_eq!(names, ["sharpness", "motion", "exposure", "noise"]);
            // The stored values are exactly the functions' values on the working image.
            let rgb = ingest::working_image(&cache, &frame.frame_id).unwrap();
            let luma = LumaF64::from_rgb(&rgb);
            let expected = [
                serde_json::to_value(sharpness(&luma)).unwrap(),
                serde_json::to_value(motion(&luma)).unwrap(),
                serde_json::to_value(exposure(&rgb)).unwrap(),
                serde_json::to_value(noise(&luma)).unwrap(),
            ];
            for ((_, got), want) in frame.values.iter().zip(expected) {
                assert_eq!(got, &want);
            }
        }
        let printed = document(&cache, &first, &scan);
        assert!(
            printed.starts_with(&format!(
                "{{\"schema\":\"keepers.scores/1\",\"shoot_id\":\"{}\",\"frames\":[{{\"index\":0,\"frame_id\":\"{}\",\"sharpness\":{{\"lap_var\":",
                scan.shoot_id, scan.frames[0].frame_id
            )),
            "{printed}"
        );
        assert!(
            printed.ends_with(
                "],\"errors\":[],\"summary\":{\"frames\":3,\"scored\":3,\"recomputed\":3}}"
            ),
            "{printed}"
        );

        // A second run decodes nothing and prints the same values.
        let second = run(&cache, &builtin_scorers(), 2);
        assert_eq!((second.scored, second.recomputed), (3, 0));
        assert_eq!(
            document(&cache, &second, &scan),
            printed.replace("\"recomputed\":3}", "\"recomputed\":0}")
        );
    }

    #[test]
    fn thread_count_does_not_change_the_document() {
        let mut printed = Vec::new();
        for threads in [1, 4] {
            let shoot = Shoot::three();
            let (scan, cache) = shoot.scan();
            let summary = run(&cache, &builtin_scorers(), threads);
            printed.push(document(&cache, &summary, &scan));
        }
        assert_eq!(printed[0], printed[1]);
    }

    /// A scorer that counts its calls.
    struct Counting {
        name: &'static str,
        version: u32,
        calls: AtomicUsize,
    }

    impl Counting {
        fn new(name: &'static str, version: u32) -> Counting {
            Counting {
                name,
                version,
                calls: AtomicUsize::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl Scorer for Counting {
        fn name(&self) -> &'static str {
            self.name
        }
        fn version(&self) -> u32 {
            self.version
        }
        fn score(&self, luma: &LumaF64, _rgb: &RgbImage) -> serde_json::Value {
            self.calls.fetch_add(1, Ordering::SeqCst);
            serde_json::json!({"version": self.version, "width": luma.width()})
        }
    }

    #[test]
    fn only_missing_or_outdated_scorers_run() {
        let shoot = Shoot::three();
        let (_, cache) = shoot.scan();
        run(&cache, &builtin_scorers(), 0);
        let builtin_before = read_scores(&cache, &builtin_scorers()).unwrap();
        let v1 = Counting::new("extra", 1);
        let s = run(&cache, &[&v1], 2);
        assert_eq!((s.scored, s.recomputed, v1.calls()), (3, 3, 3));
        let s = run(&cache, &[&v1], 2);
        assert_eq!((s.scored, s.recomputed, v1.calls()), (3, 0, 3));
        let mut all = builtin_scorers();
        all.push(&v1);
        assert_eq!(run(&cache, &all, 2).recomputed, 0);

        let v2 = Counting::new("extra", 2);
        let s = run(&cache, &[&v2], 2);
        assert_eq!((s.scored, s.recomputed, v2.calls()), (3, 3, 3));
        assert_eq!(
            read_scores(&cache, &builtin_scorers()).unwrap(),
            builtin_before
        );
        assert!(read_scores(&cache, &[&v1]).unwrap().is_empty());
        let extra = read_scores(&cache, &[&v2]).unwrap();
        assert_eq!(extra.len(), 3);
        assert_eq!(extra[0].values[0].1["version"], 2);
    }

    /// Reads the real files, but answers garbage for one file's bytes.
    struct Garble(&'static str);

    impl OriginalReader for Garble {
        fn metadata(&self, path: &Path) -> io::Result<FileMeta> {
            FsReader.metadata(path)
        }
        fn read_at(&self, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            let bytes = FsReader.read_at(path, offset, len)?;
            if path.ends_with(self.0) {
                Ok(vec![0x5A; bytes.len()])
            } else {
                Ok(bytes)
            }
        }
        fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntryInfo>> {
            FsReader.read_dir(path)
        }
    }

    #[test]
    fn an_undecodable_preview_is_listed_and_tried_again() {
        let shoot = Shoot::three();
        let (scan, cache) = shoot.scan();
        let garbled_env = Env {
            clock: shoot.env.clock.clone(),
            reader: Arc::new(Garble("b.jpg")),
        };
        let garbled = ShootCache::open(&shoot.data, &scan.shoot_id, &garbled_env).unwrap();
        let s = run(&garbled, &builtin_scorers(), 2);
        assert_eq!((s.frames, s.scored, s.recomputed), (3, 2, 2));
        assert_eq!(
            s.errors,
            [FrameScoreError {
                index: 1,
                frame_id: scan.frames[1].frame_id.clone(),
                path: "b.jpg".into(),
                code: ScoreErrorCode::PreviewDecodeFailed,
                message: "b.jpg: the embedded preview could not be decoded; not scored.".into(),
            }]
        );
        let doc = scores_document(&garbled, &builtin_scorers(), &s, &scan.errors).unwrap();
        let indices: Vec<u32> = doc.frames.iter().map(|f| f.index).collect();
        assert_eq!(indices, [0, 2]);
        assert_eq!(doc.errors.len(), 1);
        assert_eq!(doc.errors[0].code, "preview_decode_failed");
        // Tried again on the next run; the others are not recomputed.
        let s = run(&garbled, &builtin_scorers(), 1);
        assert_eq!((s.scored, s.recomputed, s.errors.len()), (2, 0, 1));
        let s = run(&cache, &builtin_scorers(), 1);
        assert_eq!((s.scored, s.recomputed, s.errors.len()), (3, 1, 0));
    }

    #[test]
    fn a_cancelled_token_stores_nothing_and_sends_no_done() {
        let shoot = Shoot::three();
        let (_, cache) = shoot.scan();
        let token = CancelToken::new();
        token.cancel();
        let events = Mutex::new(Vec::new());
        let record = |e: &ProgressEvent| events.lock().unwrap().push(e.clone());
        let opts = ScoreOptions { threads: 2 };
        let s = score_shoot(&cache, &builtin_scorers(), &opts, &record, &token).unwrap();
        assert!(s.cancelled);
        assert_eq!((s.frames, s.scored, s.recomputed), (3, 0, 0));
        assert!(read_scores(&cache, &builtin_scorers()).unwrap().is_empty());
        assert_eq!(
            events.into_inner().unwrap(),
            [ProgressEvent::Stage {
                stage: "score".into(),
                total: 3
            }]
        );
    }

    #[test]
    fn progress_counts_every_frame_then_done() {
        let shoot = Shoot::three();
        let (_, cache) = shoot.scan();
        for _ in 0..2 {
            let events = Mutex::new(Vec::new());
            let record = |e: &ProgressEvent| events.lock().unwrap().push(e.clone());
            let opts = ScoreOptions { threads: 3 };
            score_shoot(
                &cache,
                &builtin_scorers(),
                &opts,
                &record,
                &CancelToken::new(),
            )
            .unwrap();
            let mut expected = vec![ProgressEvent::Stage {
                stage: "score".into(),
                total: 3,
            }];
            for done in 1..=3 {
                expected.push(ProgressEvent::Progress {
                    stage: "score".into(),
                    done,
                    total: 3,
                });
            }
            expected.push(ProgressEvent::Done {
                stage: "score".into(),
            });
            assert_eq!(events.into_inner().unwrap(), expected);
        }
    }

    #[test]
    fn a_cache_that_cannot_be_opened_stops_the_run() {
        let shoot = Shoot::three();
        let (_, cache) = shoot.scan();
        std::fs::remove_file(cache.path()).unwrap();
        std::fs::create_dir(cache.path()).unwrap();
        let opts = ScoreOptions::default();
        let err = score_shoot(
            &cache,
            &builtin_scorers(),
            &opts,
            &NoProgress,
            &CancelToken::new(),
        )
        .unwrap_err();
        assert!(matches!(err, ScoreError::Cache(_)));
        assert!(
            err.to_string()
                .starts_with("Scoring could not read or write Keepers' data: "),
            "{err}"
        );
        let io = ScoreError::Cache(CacheError::Io(io::Error::other("disk on fire")));
        assert_eq!(
            io.to_string(),
            "Scoring could not read or write Keepers' data: disk on fire"
        );
    }

    #[test]
    fn document_errors_are_merged_by_path_then_code() {
        let shoot = Shoot::new(&[("a.jpg", jpeg(1))]);
        let (_, cache) = shoot.scan();
        let summary = ScoreSummary {
            frames: 1,
            errors: vec![
                FrameScoreError::preview_decode_failed(0, &FrameId("f".repeat(32)), "m.jpg"),
                FrameScoreError::preview_decode_failed(1, &FrameId("e".repeat(32)), "b/x.cr2"),
            ],
            ..ScoreSummary::default()
        };
        let scan_errors = [
            FileError::new("z.cr2", FileErrorCode::TruncatedFile),
            FileError::new("b/x.cr2", FileErrorCode::NoPreview),
            FileError::new("B.jpg", FileErrorCode::DuplicateFile),
        ];
        let doc = scores_document(&cache, &builtin_scorers(), &summary, &scan_errors).unwrap();
        let order: Vec<(&str, &str)> = doc
            .errors
            .iter()
            .map(|e| (e.path.as_str(), e.code.as_str()))
            .collect();
        assert_eq!(
            order,
            [
                ("B.jpg", "duplicate_file"),
                ("b/x.cr2", "no_preview"),
                ("b/x.cr2", "preview_decode_failed"),
                ("m.jpg", "preview_decode_failed"),
                ("z.cr2", "truncated_file"),
            ]
        );
        assert!(doc.frames.is_empty(), "nothing was scored yet");
        assert_eq!(
            serde_json::to_value(ScoreErrorCode::PreviewDecodeFailed).unwrap(),
            "preview_decode_failed"
        );
    }
}
