//! Faces and eyes (`docs/modules/03-faces-and-eyes.md`): faces found with YuNet on the working
//! image, each cropped upright from the full-size preview, measured for sharpness and judged
//! open, closed, uncertain or too small from its eye landmarks. Results are cached per frame in
//! the `faces` table and as the `faces@1` score, and printed as `keepers.faces/1`.
//!
//! No face vector is ever computed or stored: only boxes, measurements and eye states.

mod crop;
mod eyes;
mod landmarks;
mod nms;
mod yunet;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use image::RgbImage;
use image::imageops::{self, FilterType};
use serde::{Deserialize, Serialize};

pub use crop::{CropGeometry, MIN_CROP_SIDE, crop_geometry, is_too_small, sample_crop};
pub use eyes::{EAR_CLOSED, EAR_OPEN, eye_aspect_ratio, eye_state};
pub use landmarks::{LANDMARK_INPUT, Landmarks};
pub use nms::{iou, nms};
pub use yunet::{NMS_IOU, SCORE_THRESHOLD, TOP_K, YuNet, detect_faces};

use crate::cache::faces::{self as stored_faces, FaceRow, NewFrameFaces};
use crate::cache::scores;
use crate::cache::{CacheError, ShootCache};
use crate::env::CancelToken;
use crate::ingest::{self, FrameId, PreviewError, ScanResult, fitted_size};
use crate::models::{FaceSessions, FacesAvailability, Models};
use crate::progress::{Progress, ProgressEvent};
use crate::score::{DocumentError, LumaF64, lap_var, run_indexed};

/// The schema name of the faces document.
pub const FACES_SCHEMA: &str = "keepers.faces/1";
/// The score row that holds a frame's face summary, and its version.
pub const FACES_SCORER: &str = "faces";
/// The version of the face check; a stored row of another version is computed again.
pub const FACES_VERSION: u32 = 1;
/// The progress and log stage name.
const STAGE: &str = "faces";
/// The summary of a frame whose faces were not checked.
pub const NOT_CHECKED: &str = "faces not checked";

/// A face box with its score and eye keypoints, all in pixels of the image it was found in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceBox {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub w: f64,
    /// Height.
    pub h: f64,
    /// Detection score, 0..1.
    pub score: f64,
    /// The subject's right eye (on the image's left for a frontal face).
    pub right_eye: (f64, f64),
    /// The subject's left eye.
    pub left_eye: (f64, f64),
}

/// A point in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Point2 {
    /// Horizontal, to the right.
    pub x: f64,
    /// Vertical, downwards.
    pub y: f64,
}

/// A face's eye state. Serialised in snake_case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EyeState {
    /// Both eyes open.
    Open,
    /// Both eyes closed.
    Closed,
    /// Anything in between, a turned head, or landmarks that could not be computed.
    Uncertain,
    /// The face is too small to judge.
    TooSmall,
}

impl EyeState {
    /// The snake_case name used in JSON and in the cache.
    pub fn as_str(self) -> &'static str {
        match self {
            EyeState::Open => "open",
            EyeState::Closed => "closed",
            EyeState::Uncertain => "uncertain",
            EyeState::TooSmall => "too_small",
        }
    }

    fn parse(text: &str) -> Option<EyeState> {
        [
            EyeState::Open,
            EyeState::Closed,
            EyeState::Uncertain,
            EyeState::TooSmall,
        ]
        .into_iter()
        .find(|s| s.as_str() == text)
    }
}

/// One face of a frame. Serialised as
/// `{"n","box":[x,y,w,h],"det_score","sharpness","ear_left","ear_right","eyes"}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Face {
    /// Its number in the frame: faces are ordered by box centre x, then centre y.
    pub n: u32,
    /// `[x, y, w, h]` as fractions of the oriented preview's width and height, each in 0..1.
    #[serde(rename = "box")]
    pub bbox: [f64; 4],
    /// The detection score.
    pub det_score: f64,
    /// `lap_var` of the face crop's luma; `None` for a face too small to judge.
    pub sharpness: Option<f64>,
    /// Eye aspect ratio of the subject's left eye.
    pub ear_left: Option<f64>,
    /// Eye aspect ratio of the subject's right eye.
    pub ear_right: Option<f64>,
    /// The eye state.
    pub eyes: EyeState,
}

/// The `faces@1` value of a checked frame:
/// `{"checked","count","judged","closed","uncertain","too_small","max_face_sharpness"}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FacesValue {
    /// Always true: only checked frames have the row.
    pub checked: bool,
    /// Every face.
    pub count: u32,
    /// Faces whose eyes are open or closed.
    pub judged: u32,
    /// Faces with both eyes closed.
    pub closed: u32,
    /// Faces whose eyes could not be judged.
    pub uncertain: u32,
    /// Faces too small to judge.
    pub too_small: u32,
    /// The largest face sharpness, `None` without a measured face.
    pub max_face_sharpness: Option<f64>,
}

impl FacesValue {
    /// The summary of a frame's faces.
    pub fn of(faces: &[Face]) -> FacesValue {
        let count_of = |state: EyeState| faces.iter().filter(|f| f.eyes == state).count() as u32;
        let closed = count_of(EyeState::Closed);
        FacesValue {
            checked: true,
            count: faces.len() as u32,
            judged: count_of(EyeState::Open) + closed,
            closed,
            uncertain: count_of(EyeState::Uncertain),
            too_small: count_of(EyeState::TooSmall),
            max_face_sharpness: faces.iter().filter_map(|f| f.sharpness).reduce(f64::max),
        }
    }
}

/// "no faces", "1 face, 0 with eyes closed", "3 faces, 1 with eyes closed".
pub fn summary_text(count: u32, closed: u32) -> String {
    match count {
        0 => "no faces".to_string(),
        1 => format!("1 face, {closed} with eyes closed"),
        n => format!("{n} faces, {closed} with eyes closed"),
    }
}

/// How to run the face checks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FacesOptions {
    /// Worker threads; 0 is one per logical CPU.
    pub threads: usize,
}

/// A problem that stops the face checks. Missing or damaged models are not errors: frames are
/// then reported unchecked.
#[derive(Debug)]
pub enum FacesError {
    /// The shoot's cache could not be read or written.
    Cache(CacheError),
    /// `analyse_image` was asked to run while the checks are off.
    Unavailable(FacesAvailability),
    /// A verified model failed to run.
    Model(String),
}

impl fmt::Display for FacesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FacesError::Cache(e) => {
                write!(f, "Face checks could not read or write Keepers' data: {e}")
            }
            FacesError::Unavailable(a) => f.write_str(
                &a.message()
                    .unwrap_or_else(|| "Face and eye checks are off.".to_string()),
            ),
            FacesError::Model(e) => write!(f, "A face model failed to run: {e}"),
        }
    }
}

impl std::error::Error for FacesError {}

impl From<CacheError> for FacesError {
    fn from(e: CacheError) -> Self {
        FacesError::Cache(e)
    }
}

/// The working image of a preview, as module 02 makes it (long edge 1024, `Triangle`, never
/// upscaled), without copying a preview that is already small enough.
fn working_of(preview: &RgbImage) -> Cow<'_, RgbImage> {
    let (w, h) = fitted_size(preview.width(), preview.height(), ingest::WORKING_EDGE);
    if (w, h) == preview.dimensions() {
        Cow::Borrowed(preview)
    } else {
        Cow::Owned(imageops::resize(preview, w, h, FilterType::Triangle))
    }
}

/// The loaded sessions, checking availability only when nothing is loaded yet.
fn ready_sessions(models: &Models) -> Result<&FaceSessions, FacesError> {
    if let Some(sessions) = models.face_sessions() {
        return Ok(sessions);
    }
    match models.faces_availability() {
        FacesAvailability::Ready => models
            .face_sessions()
            .ok_or(FacesError::Unavailable(FacesAvailability::RuntimeMissing)),
        other => Err(FacesError::Unavailable(other)),
    }
}

/// The faces of one oriented preview: detected on its working image, each cropped upright from
/// the preview itself, measured and judged. Faces are numbered by box centre x, then centre y.
pub fn analyse_image(models: &Models, preview: &RgbImage) -> Result<Vec<Face>, FacesError> {
    let sessions = ready_sessions(models)?;
    let working = working_of(preview);
    let boxes = yunet::try_detect_faces(&sessions.yunet, &working).map_err(FacesError::Model)?;
    let (ww, wh) = (f64::from(working.width()), f64::from(working.height()));
    let kx = f64::from(preview.width()) / ww;
    let ky = f64::from(preview.height()) / wh;
    let unit = |v: f64| v.clamp(0.0, 1.0);
    let mut faces = Vec::with_capacity(boxes.len());
    for (n, b) in boxes.iter().enumerate() {
        let in_preview = FaceBox {
            x: b.x * kx,
            y: b.y * ky,
            w: b.w * kx,
            h: b.h * ky,
            score: b.score,
            right_eye: (b.right_eye.0 * kx, b.right_eye.1 * ky),
            left_eye: (b.left_eye.0 * kx, b.left_eye.1 * ky),
        };
        let geometry = crop_geometry(&in_preview);
        let (sharpness, ear_left, ear_right, eyes) = if is_too_small(&geometry) {
            (None, None, None, EyeState::TooSmall)
        } else {
            let crop = sample_crop(preview, &geometry, LANDMARK_INPUT);
            let sharpness = lap_var(&LumaF64::from_rgb(&crop));
            let (left, right, state) = match sessions.landmarks.points(&crop) {
                Ok(points) => eye_state(&points),
                Err(_) => (None, None, EyeState::Uncertain),
            };
            (Some(sharpness), left, right, state)
        };
        faces.push(Face {
            n: n as u32,
            bbox: [
                unit(b.x / ww),
                unit(b.y / wh),
                unit(b.w / ww),
                unit(b.h / wh),
            ],
            det_score: b.score,
            sharpness,
            ear_left,
            ear_right,
            eyes,
        });
    }
    Ok(faces)
}

/// One frame of `keepers.faces/1`: `{"index","frame_id","checked","reason","count","judged",
/// "closed","uncertain","too_small","summary","faces"}`. An unchecked frame has null counts, the
/// summary "faces not checked" and no faces.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FrameFaces {
    /// The frame's index.
    pub index: u32,
    /// The frame's identity.
    pub frame_id: FrameId,
    /// The primary file, relative to the shoot's folder (not printed).
    #[serde(skip)]
    pub path: String,
    /// Whether its faces were checked.
    pub checked: bool,
    /// Why not: `models_missing`, `model_damaged`, `runtime_missing`, `preview_decode_failed`
    /// (or `cancelled` in a cancelled run).
    pub reason: Option<String>,
    /// Every face.
    pub count: Option<u32>,
    /// Faces whose eyes are open or closed.
    pub judged: Option<u32>,
    /// Faces with both eyes closed.
    pub closed: Option<u32>,
    /// Faces whose eyes could not be judged.
    pub uncertain: Option<u32>,
    /// Faces too small to judge.
    pub too_small: Option<u32>,
    /// "3 faces, 1 with eyes closed", "no faces" or "faces not checked".
    pub summary: String,
    /// The faces, by `n`.
    pub faces: Vec<Face>,
}

impl FrameFaces {
    fn unchecked(frame: &scores::ScoringFrame, reason: &str) -> FrameFaces {
        FrameFaces {
            index: frame.index,
            frame_id: frame.frame_id.clone(),
            path: frame.path.clone(),
            checked: false,
            reason: Some(reason.to_string()),
            count: None,
            judged: None,
            closed: None,
            uncertain: None,
            too_small: None,
            summary: NOT_CHECKED.to_string(),
            faces: Vec::new(),
        }
    }

    fn checked(frame: &scores::ScoringFrame, value: &FacesValue, faces: Vec<Face>) -> FrameFaces {
        FrameFaces {
            index: frame.index,
            frame_id: frame.frame_id.clone(),
            path: frame.path.clone(),
            checked: true,
            reason: None,
            count: Some(value.count),
            judged: Some(value.judged),
            closed: Some(value.closed),
            uncertain: Some(value.uncertain),
            too_small: Some(value.too_small),
            summary: summary_text(value.count, value.closed),
            faces,
        }
    }
}

/// A frame whose faces could not be checked in this run; it is tried again on the next one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameFacesError {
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

impl FrameFacesError {
    fn preview_decode_failed(frame: &scores::ScoringFrame) -> FrameFacesError {
        FrameFacesError {
            index: frame.index,
            frame_id: frame.frame_id.clone(),
            path: frame.path.clone(),
            code: "preview_decode_failed".to_string(),
            message: format!(
                "{}: the embedded preview could not be decoded; faces not checked.",
                frame.path
            ),
        }
    }
}

impl From<&FrameFacesError> for DocumentError {
    fn from(e: &FrameFacesError) -> Self {
        DocumentError {
            path: e.path.clone(),
            code: e.code.clone(),
            message: e.message.clone(),
        }
    }
}

/// What a face check of a shoot found.
#[derive(Clone, Debug, PartialEq)]
pub struct FacesSummary {
    /// Whether the checks could run.
    pub availability: FacesAvailability,
    /// Every frame, by index.
    pub frames: Vec<FrameFaces>,
    /// Frames whose preview could not be decoded.
    pub errors: Vec<FrameFacesError>,
    /// Frames whose faces were checked (now or before).
    pub checked: u32,
    /// Frames checked by this run.
    pub recomputed: u32,
    /// Whether the run was cancelled; frames checked before that are stored.
    pub cancelled: bool,
}

impl FacesSummary {
    /// The summary of a shoot without frames.
    pub fn empty(availability: FacesAvailability) -> FacesSummary {
        FacesSummary {
            availability,
            frames: Vec::new(),
            errors: Vec::new(),
            checked: 0,
            recomputed: 0,
            cancelled: false,
        }
    }
}

/// How one frame fared in the parallel step.
enum Outcome {
    Cached,
    Computed(Vec<Face>),
    Failed,
    CacheFailed(CacheError),
    ModelFailed(String),
    Skipped,
}

/// A frame's preview, decoded and oriented once; dropped after the frame.
fn decoded_preview(cache: &ShootCache, frame: &FrameId) -> Result<RgbImage, PreviewError> {
    let (bytes, orientation) = ingest::read_preview_bytes(cache, frame)?;
    ingest::decode_oriented(&bytes, orientation.0).ok_or(PreviewError::Decode)
}

fn face_row(face: &Face) -> FaceRow {
    FaceRow {
        n: face.n,
        x: face.bbox[0],
        y: face.bbox[1],
        w: face.bbox[2],
        h: face.bbox[3],
        det_score: face.det_score,
        sharpness: face.sharpness,
        ear_left: face.ear_left,
        ear_right: face.ear_right,
        eyes: face.eyes.as_str().to_string(),
        version: FACES_VERSION,
    }
}

fn face_of(row: &FaceRow) -> Face {
    Face {
        n: row.n,
        bbox: [row.x, row.y, row.w, row.h],
        det_score: row.det_score,
        sharpness: row.sharpness,
        ear_left: row.ear_left,
        ear_right: row.ear_right,
        eyes: EyeState::parse(&row.eyes).unwrap_or(EyeState::Uncertain),
    }
}

/// [`faces_shoot_with`] with one worker per logical CPU.
pub fn faces_shoot(
    cache: &mut ShootCache,
    models: &Models,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<FacesSummary, FacesError> {
    faces_shoot_with(cache, models, &FacesOptions::default(), progress, cancel)
}

/// Checks the faces of every frame of a shoot that has no `faces@1` row of the current version,
/// and returns every frame's result, built from the stored rows so a first and a cached run
/// print the same values.
///
/// When the checks are off (models missing or damaged, no runtime) every frame is unchecked with
/// the reason and nothing is stored. A frame whose preview cannot be decoded is listed in
/// `errors` and tried again next time. Only a cache that cannot be read or written, or a verified
/// model that fails to run, stops the run.
///
/// Progress: a `faces` stage of one event per frame, then `done`, which a cancelled run never
/// sends. The token is checked before each frame starts.
pub fn faces_shoot_with(
    cache: &ShootCache,
    models: &Models,
    opts: &FacesOptions,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<FacesSummary, FacesError> {
    let started = cache.env().clock.now_utc();
    let availability = models.faces_availability();
    let stored = scores::load(cache, false)?;
    let total = stored.frames.len();
    tracing::info!(stage = STAGE, frames = total, "stage start");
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

    if let Some(reason) = availability.reason() {
        let frames = stored
            .frames
            .iter()
            .map(|frame| {
                tick();
                FrameFaces::unchecked(frame, reason)
            })
            .collect();
        tracing::info!(
            stage = STAGE,
            code = reason,
            frames = total,
            "faces not checked"
        );
        progress.report(&ProgressEvent::Done {
            stage: STAGE.into(),
        });
        return Ok(FacesSummary {
            frames,
            ..FacesSummary::empty(availability)
        });
    }

    let version = i64::from(FACES_VERSION);
    let needs: Vec<bool> = stored
        .frames
        .iter()
        .map(|f| {
            stored
                .row(&f.frame_id, FACES_SCORER)
                .is_none_or(|row| row.version != version)
        })
        .collect();
    let stop = AtomicBool::new(false);
    let job = |i: usize| -> Outcome {
        if cancel.is_cancelled() || stop.load(Ordering::SeqCst) {
            return Outcome::Skipped;
        }
        let outcome = if needs[i] {
            match decoded_preview(cache, &stored.frames[i].frame_id) {
                Ok(preview) => match analyse_image(models, &preview) {
                    Ok(faces) => Outcome::Computed(faces),
                    Err(FacesError::Cache(e)) => Outcome::CacheFailed(e),
                    Err(e) => Outcome::ModelFailed(e.to_string()),
                },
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
    let outcomes = run_indexed(opts.threads, total, &job);
    let cancelled = cancel.is_cancelled();

    let mut rows = Vec::new();
    let mut errors = Vec::new();
    // Frames that are not read back from the cache: failed ones, and ones a cancelled run skipped.
    let mut not_checked: BTreeMap<usize, &'static str> = BTreeMap::new();
    for (i, (frame, outcome)) in stored.frames.iter().zip(outcomes).enumerate() {
        match outcome {
            Outcome::Cached => {}
            Outcome::Computed(faces) => rows.push(NewFrameFaces {
                frame_id: frame.frame_id.clone(),
                scorer: FACES_SCORER,
                version: FACES_VERSION,
                value: serde_json::to_string(&FacesValue::of(&faces))
                    .expect("a faces value serialises"),
                faces: faces.iter().map(face_row).collect(),
            }),
            Outcome::Failed => {
                errors.push(FrameFacesError::preview_decode_failed(frame));
                not_checked.insert(i, "preview_decode_failed");
            }
            Outcome::CacheFailed(e) => {
                tracing::info!(stage = STAGE, code = "io", "stopped");
                return Err(FacesError::Cache(e));
            }
            Outcome::ModelFailed(e) => {
                tracing::info!(stage = STAGE, code = "model_failed", "stopped");
                return Err(FacesError::Model(e));
            }
            Outcome::Skipped if needs[i] => {
                not_checked.insert(i, "cancelled");
            }
            Outcome::Skipped => {}
        }
    }
    let recomputed = rows.len() as u32;
    if !rows.is_empty() {
        stored_faces::store(cache, &rows)?;
    }

    let values = scores::load(cache, true)?;
    let mut face_rows = stored_faces::load(cache)?;
    let mut frames = Vec::with_capacity(total);
    for (i, frame) in stored.frames.iter().enumerate() {
        if let Some(reason) = not_checked.get(&i) {
            frames.push(FrameFaces::unchecked(frame, reason));
            continue;
        }
        let value = values
            .row(&frame.frame_id, FACES_SCORER)
            .filter(|row| row.version == version)
            .map(|row| serde_json::from_str::<FacesValue>(&row.value));
        let value = match value {
            Some(Ok(value)) => value,
            Some(Err(_)) => {
                return Err(FacesError::Cache(CacheError::Database(format!(
                    "the stored faces of frame {} are not valid JSON",
                    frame.index
                ))));
            }
            None => {
                frames.push(FrameFaces::unchecked(frame, "cancelled"));
                continue;
            }
        };
        let faces = face_rows
            .remove(&frame.frame_id.0)
            .unwrap_or_default()
            .iter()
            .filter(|row| row.version == FACES_VERSION)
            .map(face_of)
            .collect();
        frames.push(FrameFaces::checked(frame, &value, faces));
    }
    let checked = frames.iter().filter(|f| f.checked).count() as u32;

    if !errors.is_empty() {
        tracing::info!(
            stage = STAGE,
            code = "preview_decode_failed",
            count = errors.len(),
            "frames not checked"
        );
    }
    tracing::info!(
        stage = STAGE,
        frames = total,
        checked,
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
    Ok(FacesSummary {
        availability,
        frames,
        errors,
        checked,
        recomputed,
        cancelled,
    })
}

/// The `keepers.faces/1` document of a scan and its face check:
/// `{"schema","shoot_id","checked","reason","frames","errors","summary":{"frames","checked",
/// "recomputed"}}`. `checked` and `reason` repeat the availability; `errors` merges the scan's
/// file errors with the frames whose preview did not decode, by path bytewise, then code.
pub fn faces_document(scan: &ScanResult, summary: &FacesSummary) -> serde_json::Value {
    let mut errors: Vec<DocumentError> = scan
        .errors
        .iter()
        .map(DocumentError::from)
        .chain(summary.errors.iter().map(DocumentError::from))
        .collect();
    errors.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.code.cmp(&b.code)));
    serde_json::json!({
        "schema": FACES_SCHEMA,
        "shoot_id": scan.shoot_id,
        "checked": summary.availability == FacesAvailability::Ready,
        "reason": summary.availability.reason(),
        "frames": summary.frames,
        "errors": errors,
        "summary": {
            "frames": summary.frames.len(),
            "checked": summary.checked,
            "recomputed": summary.recomputed,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::{DirEntryInfo, Env, FileMeta, FsReader, OriginalReader};
    use crate::ingest::{FileError, FileErrorCode, ScanOptions};
    use crate::paths::DataDir;
    use crate::progress::NoProgress;
    use image::Rgb;
    use image::codecs::jpeg::JpegEncoder;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    fn face(n: u32, eyes: EyeState, sharpness: Option<f64>) -> Face {
        Face {
            n,
            bbox: [0.1, 0.2, 0.3, 0.4],
            det_score: 0.9,
            sharpness,
            ear_left: sharpness.map(|_| 0.3),
            ear_right: sharpness.map(|_| 0.31),
            eyes,
        }
    }

    #[test]
    fn summary_texts_follow_the_counts() {
        assert_eq!(summary_text(0, 0), "no faces");
        assert_eq!(summary_text(1, 0), "1 face, 0 with eyes closed");
        assert_eq!(summary_text(3, 1), "3 faces, 1 with eyes closed");
    }

    #[test]
    fn the_frame_value_counts_each_state() {
        let faces = [
            face(0, EyeState::Open, Some(2.0)),
            face(1, EyeState::Closed, Some(5.0)),
            face(2, EyeState::Uncertain, Some(1.0)),
            face(3, EyeState::TooSmall, None),
            face(4, EyeState::Closed, Some(3.0)),
        ];
        let value = FacesValue::of(&faces);
        assert_eq!(
            value,
            FacesValue {
                checked: true,
                count: 5,
                judged: 3,
                closed: 2,
                uncertain: 1,
                too_small: 1,
                max_face_sharpness: Some(5.0),
            }
        );
        assert_eq!(
            serde_json::to_string(&FacesValue::of(&[])).unwrap(),
            r#"{"checked":true,"count":0,"judged":0,"closed":0,"uncertain":0,"too_small":0,"max_face_sharpness":null}"#
        );
    }

    #[test]
    fn a_face_serialises_with_its_box() {
        assert_eq!(
            serde_json::to_string(&face(0, EyeState::TooSmall, None)).unwrap(),
            r#"{"n":0,"box":[0.1,0.2,0.3,0.4],"det_score":0.9,"sharpness":null,"ear_left":null,"ear_right":null,"eyes":"too_small"}"#
        );
        for state in [
            EyeState::Open,
            EyeState::Closed,
            EyeState::Uncertain,
            EyeState::TooSmall,
        ] {
            assert_eq!(serde_json::to_value(state).unwrap(), state.as_str());
            assert_eq!(EyeState::parse(state.as_str()), Some(state));
        }
        assert_eq!(EyeState::parse("squinting"), None);
    }

    fn jpeg(seed: u32) -> Vec<u8> {
        let img = RgbImage::from_fn(120, 80, |x, y| {
            Rgb([((x * 3 + seed * 40) % 256) as u8, (y * 3 % 256) as u8, 128])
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
        fn new() -> Shoot {
            let dir = tempfile::tempdir().unwrap();
            let photos = dir.path().join("photos");
            std::fs::create_dir_all(&photos).unwrap();
            std::fs::write(photos.join("a.jpg"), jpeg(1)).unwrap();
            std::fs::write(photos.join("b.jpg"), jpeg(2)).unwrap();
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

    #[test]
    fn without_models_every_frame_is_unchecked_and_nothing_is_stored() {
        let shoot = Shoot::new();
        let (scan, mut cache) = shoot.scan(&shoot.env);
        let empty = tempfile::tempdir().unwrap();
        let models = Models::open(empty.path(), &[]);
        let seen = Mutex::new(Vec::new());
        let record = |e: &ProgressEvent| seen.lock().unwrap().push(e.clone());
        let summary = faces_shoot(&mut cache, &models, &record, &CancelToken::new()).unwrap();
        assert_eq!(summary.availability, FacesAvailability::ModelsMissing);
        assert_eq!((summary.checked, summary.recomputed), (0, 0));
        assert_eq!(summary.frames.len(), 2);
        assert!(
            summary
                .frames
                .iter()
                .all(|f| !f.checked && f.faces.is_empty())
        );
        assert_eq!(seen.into_inner().unwrap().len(), 4, "stage, 2 frames, done");
        assert!(stored_faces::load(&cache).unwrap().is_empty());
        assert!(scores::load(&cache, false).unwrap().rows.is_empty());
        assert!(matches!(
            analyse_image(&models, &RgbImage::new(8, 8)),
            Err(FacesError::Unavailable(FacesAvailability::ModelsMissing))
        ));

        let doc = faces_document(&scan, &summary);
        let keys: Vec<&str> = doc
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "schema", "shoot_id", "checked", "reason", "frames", "errors", "summary"
            ]
        );
        assert_eq!(doc["schema"], FACES_SCHEMA);
        assert_eq!(doc["checked"], false);
        assert_eq!(doc["reason"], "models_missing");
        assert_eq!(
            serde_json::to_string(&doc["frames"][1]).unwrap(),
            format!(
                "{{\"index\":1,\"frame_id\":\"{}\",\"checked\":false,\"reason\":\"models_missing\",\"count\":null,\"judged\":null,\"closed\":null,\"uncertain\":null,\"too_small\":null,\"summary\":\"faces not checked\",\"faces\":[]}}",
                scan.frames[1].frame_id
            )
        );
        assert_eq!(
            doc["summary"],
            serde_json::json!({"frames": 2, "checked": 0, "recomputed": 0})
        );
    }

    #[test]
    fn document_errors_merge_the_scan_and_the_frames() {
        let shoot = Shoot::new();
        let (mut scan, _) = shoot.scan(&shoot.env);
        scan.errors = vec![
            FileError::new("z.cr2", FileErrorCode::TruncatedFile),
            FileError::new("b/x.cr2", FileErrorCode::NoPreview),
        ];
        let frame = scores::ScoringFrame {
            index: 0,
            frame_id: FrameId("f".repeat(32)),
            path: "b/x.cr2".into(),
        };
        let summary = FacesSummary {
            errors: vec![FrameFacesError::preview_decode_failed(&frame)],
            ..FacesSummary::empty(FacesAvailability::Ready)
        };
        let doc = faces_document(&scan, &summary);
        assert_eq!(doc["checked"], true);
        assert_eq!(doc["reason"], serde_json::Value::Null);
        let order: Vec<(String, String)> = doc["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["path"].to_string(), e["code"].to_string()))
            .collect();
        assert_eq!(
            order,
            [
                ("\"b/x.cr2\"".into(), "\"no_preview\"".into()),
                ("\"b/x.cr2\"".into(), "\"preview_decode_failed\"".into()),
                ("\"z.cr2\"".into(), "\"truncated_file\"".into()),
            ]
        );
        assert_eq!(
            doc["errors"][1]["message"],
            "b/x.cr2: the embedded preview could not be decoded; faces not checked."
        );
    }

    /// The models folder of the repository (`scripts/fetch-models.sh`), when the face models and
    /// the runtime are installed there.
    fn installed_models() -> Option<Models> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("models");
        let runtime = dir
            .join("onnxruntime")
            .join(crate::models::runtime_library_name());
        let models = Models::open(&dir, &[runtime]);
        if models.faces_availability() == FacesAvailability::Ready {
            Some(models)
        } else {
            eprintln!(
                "skipped: face models or ONNX Runtime not installed (scripts/fetch-models.sh)"
            );
            None
        }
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
    fn with_installed_models_frames_are_checked_once_and_cached() {
        let Some(models) = installed_models() else {
            return;
        };
        let shoot = Shoot::new();
        let (scan, cache) = shoot.scan(&shoot.env);
        let garbled_env = Env {
            clock: shoot.env.clock.clone(),
            reader: Arc::new(Garble("b.jpg")),
        };
        let garbled = ShootCache::open(&shoot.data, &scan.shoot_id, &garbled_env).unwrap();
        let opts = FacesOptions { threads: 2 };
        let first =
            faces_shoot_with(&garbled, &models, &opts, &NoProgress, &CancelToken::new()).unwrap();
        assert_eq!((first.checked, first.recomputed), (1, 1));
        assert_eq!(first.errors.len(), 1);
        assert_eq!(first.frames[0].summary, "no faces", "a plain gradient");
        assert_eq!(
            first.frames[1].reason.as_deref(),
            Some("preview_decode_failed")
        );
        let second =
            faces_shoot_with(&cache, &models, &opts, &NoProgress, &CancelToken::new()).unwrap();
        assert_eq!((second.checked, second.recomputed), (2, 1));
        let third =
            faces_shoot_with(&cache, &models, &opts, &NoProgress, &CancelToken::new()).unwrap();
        assert_eq!((third.checked, third.recomputed), (2, 0));
        assert_eq!(third.frames, second.frames);
    }

    /// `img` turned by `degrees` about its centre (clockwise on screen) on a black square as wide
    /// as its longer side, sampled bilinearly with the crop's own sampler.
    fn turned(img: &RgbImage, degrees: f64) -> RgbImage {
        let side = f64::from(img.width().max(img.height()));
        let geometry = CropGeometry {
            cx: f64::from(img.width()) / 2.0,
            cy: f64::from(img.height()) / 2.0,
            side,
            angle: -degrees.to_radians(),
        };
        sample_crop(img, &geometry, side as u32)
    }

    #[test]
    fn a_tilted_face_is_cropped_upright() {
        let Some(models) = installed_models() else {
            return;
        };
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("cc0")
            .join("always-smile.jpg");
        let upright = image::open(&path).unwrap().to_rgb8();
        let sessions = models.face_sessions().unwrap();
        let level_state = analyse_image(&models, &upright).unwrap()[0].eyes;
        let mut own_tilt = None;
        for degrees in [0.0f64, -30.0, 30.0] {
            let img = turned(&upright, degrees);
            let working = working_of(&img);
            let found = yunet::try_detect_faces(&sessions.yunet, &working).unwrap();
            assert_eq!(found.len(), 1, "{degrees}°");
            let k = f64::from(img.width()) / f64::from(working.width());
            let b = found[0];
            let face = FaceBox {
                x: b.x * k,
                y: b.y * k,
                w: b.w * k,
                h: b.h * k,
                score: b.score,
                right_eye: (b.right_eye.0 * k, b.right_eye.1 * k),
                left_eye: (b.left_eye.0 * k, b.left_eye.1 * k),
            };
            let geometry = crop_geometry(&face);
            // Turned clockwise on screen, the detector's eye line turns the same way (y down),
            // though its eye points report only part of the turn.
            let tilt = geometry.angle.to_degrees();
            let own = *own_tilt.get_or_insert(tilt);
            assert!(
                degrees == 0.0 || (tilt - own) * degrees > 25.0,
                "{degrees}°: eye line at {tilt}°, {own}° untouched"
            );
            let crop = sample_crop(&img, &geometry, LANDMARK_INPUT);
            let points = sessions.landmarks.points(&crop).unwrap();
            // In the crop only what the detector missed is left of the turn: turning the wrong
            // way would add the detector's angle to it instead (about 45° here).
            let (right, left) = (points[33], points[263]);
            let line = libm::atan2(left.y - right.y, left.x - right.x).to_degrees();
            let missed = degrees - (tilt - own);
            assert!(
                (line - missed).abs() < 8.0,
                "{degrees}°: eye line in the crop at {line}°, {missed}° expected"
            );
            assert_eq!(eye_state(&points).2, level_state, "{degrees}°");
        }
    }
}
