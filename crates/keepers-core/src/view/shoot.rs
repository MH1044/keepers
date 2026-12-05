//! An open shoot as the window sees it: scanned first (every frame listed, decisions working, no
//! automatic flag yet), then analysed by a pipeline run whose result replaces the state. Pages,
//! details, decisions and the cull settings are all answered here, from the core's own values;
//! the window only shows them.
//!
//! A pipeline run ([`analyse`], [`recull`]) takes no lock on the open shoot: the caller runs it
//! beside the shoot and hands the result to [`OpenShoot::finish_analysis`] or
//! [`OpenShoot::apply_cull`], which read the journal again first, so a decision taken while the
//! run went on is kept.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::ViewConfig;
use super::error::ApiError;
use super::images::FrameImages;
use super::page::{Facts, check_request, visible_rows};
use super::types::{
    AutoView, ChangedFrame, CullUpdate, DecisionChange, Exif, FaceBox, FileProblem, FrameDetail,
    FrameRow, FramesPage, GroupDetail, ShootOpened, ShootStatus,
};
use crate::cache::faces::{self as stored_faces, FaceRow};
use crate::cache::{CacheError, ShootCache, scores};
use crate::env::CancelToken;
use crate::export::{self, ExportSource};
use crate::faces::{FACES_SCORER, FACES_VERSION, FacesValue};
use crate::ingest::{FrameInfo, Matched, ScanResult};
use crate::models::{FacesAvailability, Models};
use crate::progress::{NoProgress, Progress};
use crate::rank::shoot::{RunSettings, cull_scanned, scan_folder};
use crate::rank::{
    Change, CullError, CullSettings, CulledShoot, Flag, PipelineOptions, Reason, SettingsError,
    SettingsOverrides, read_settings_file,
};

/// The code of a frame whose preview did not decode when grouping.
const DECODE_FAILED: &str = "preview_decode_failed";

/// The folder as an absolute path with normalised separators, as the scan records it: how an
/// open shoot names its folder.
pub fn absolute_folder(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    abs.components().collect()
}

/// A pipeline run's result, for the open shoot to take over.
#[derive(Debug)]
pub struct Analysis {
    scan: ScanResult,
    culled: CulledShoot,
}

/// One shoot opened in the window.
#[derive(Debug)]
pub struct OpenShoot {
    config: ViewConfig,
    root: PathBuf,
    name: String,
    scan: ScanResult,
    culled: CulledShoot,
    /// Position in `scan.frames` of each index.
    info: BTreeMap<u32, usize>,
    /// Index of each frame id.
    by_id: BTreeMap<String, u32>,
    /// `faces@1` of each frame whose faces were checked in the last run, by frame id.
    faces: BTreeMap<String, FacesValue>,
    /// The faces of those frames, by frame id.
    face_rows: BTreeMap<String, Vec<FaceRow>>,
    /// The group rule's best frame of each group.
    bests: BTreeMap<String, u32>,
}

fn options(config: &ViewConfig) -> PipelineOptions {
    PipelineOptions {
        data_dir: config.data.clone(),
        threads: config.threads,
    }
}

/// Scans a folder (no scoring) and opens it: every frame listed with the journal's decisions
/// and no automatic flag. `path` is the folder as the person gave it.
pub fn open_folder(config: &ViewConfig, path: &str) -> Result<(OpenShoot, Matched), ApiError> {
    let dir = Path::new(path);
    let scan = scan_folder(
        dir,
        &options(config),
        &config.env,
        &NoProgress,
        &CancelToken::new(),
    )
    .map_err(|e| ApiError::from_cull(dir, &e))?;
    // A broken `settings.json` is reported by the analysis, which reads it to cull; until then
    // the defaults stand in.
    let file_defaults = read_settings_file(&config.data).unwrap_or_default();
    let culled = CulledShoot::unanalysed(&scan, &config.data, &file_defaults)
        .map_err(|e| ApiError::from_cull(dir, &e))?;
    let matched = scan.matched;
    let shoot = OpenShoot::new(config.clone(), absolute_folder(dir), scan, culled, None);
    Ok((shoot, matched))
}

/// Runs the pipeline over a folder: scan again, score, faces when the face models are ready,
/// group and cull, each stage reusing its cache, with the settings the CLI would resolve (the
/// journal's, else `settings.json`'s).
pub fn analyse(
    config: &ViewConfig,
    root: &Path,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<Analysis, ApiError> {
    let file_defaults = read_settings_file(&config.data)
        .map_err(|e| ApiError::from_cull(root, &CullError::Settings(e)))?;
    run(
        config,
        root,
        RunSettings::Resolved {
            overrides: &SettingsOverrides::default(),
            file_defaults: &file_defaults,
        },
        progress,
        cancel,
    )
}

/// Checks cull settings the window sends: `validate()`, its message as it is (without the
/// `settings.json` prefix, since the settings did not come from that file).
pub fn check_cull_settings(settings: &CullSettings) -> Result<(), ApiError> {
    settings.validate().map_err(|e| match e {
        SettingsError::Invalid(detail) => ApiError::invalid(detail),
        other => ApiError::invalid(other.to_string()),
    })
}

/// Runs the pipeline again with exactly `settings` (every field); cached stages are reused.
pub fn recull(
    config: &ViewConfig,
    root: &Path,
    settings: &CullSettings,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<Analysis, ApiError> {
    check_cull_settings(settings)?;
    run(
        config,
        root,
        RunSettings::Exactly(settings),
        progress,
        cancel,
    )
}

fn run(
    config: &ViewConfig,
    root: &Path,
    settings: RunSettings<'_>,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<Analysis, ApiError> {
    let opts = options(config);
    let models = Models::open(&config.models_dir, &config.runtime_candidates);
    let run = || -> Result<Analysis, CullError> {
        let scan = scan_folder(root, &opts, &config.env, progress, cancel)?;
        let culled = cull_scanned(
            &scan,
            &opts,
            settings,
            &config.env,
            &models,
            progress,
            cancel,
        )?;
        Ok(Analysis { scan, culled })
    };
    run().map_err(|e| ApiError::from_cull(root, &e))
}

/// Each frame's `faces@1` and its face rows, by frame id: what the last run checked.
type Faces = (BTreeMap<String, FacesValue>, BTreeMap<String, Vec<FaceRow>>);

/// The faces of a culled shoot, when they were checked in its run: each frame's `faces@1` and
/// its face rows, by frame id.
fn load_faces(config: &ViewConfig, culled: &CulledShoot) -> Result<Faces, CacheError> {
    if !culled.is_analysed() || culled.faces != FacesAvailability::Ready || culled.frames.is_empty()
    {
        return Ok(Default::default());
    }
    let cache = ShootCache::open(&config.data, &culled.shoot_id, &config.env)?;
    let stored = scores::load(&cache, true)?;
    let mut values = BTreeMap::new();
    for frame in &culled.frames {
        let Some(row) = stored
            .row(&frame.frame_id, FACES_SCORER)
            .filter(|r| r.version == i64::from(FACES_VERSION))
        else {
            continue;
        };
        let value: FacesValue = serde_json::from_str(&row.value).map_err(|_| {
            CacheError::Database(format!(
                "the stored faces of frame {} are not valid JSON",
                frame.index
            ))
        })?;
        values.insert(frame.frame_id.0.clone(), value);
    }
    let mut rows = stored_faces::load(&cache)?;
    rows.retain(|id, _| values.contains_key(id));
    Ok((values, rows))
}

impl OpenShoot {
    fn new(
        config: ViewConfig,
        root: PathBuf,
        scan: ScanResult,
        culled: CulledShoot,
        faces: Option<Faces>,
    ) -> OpenShoot {
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.to_string_lossy().into_owned());
        let mut shoot = OpenShoot {
            config,
            root,
            name,
            scan: ScanResult {
                shoot_id: culled.shoot_id.clone(),
                matched: Matched::New,
                frames: Vec::new(),
                errors: Vec::new(),
                cancelled: false,
            },
            culled,
            info: BTreeMap::new(),
            by_id: BTreeMap::new(),
            faces: BTreeMap::new(),
            face_rows: BTreeMap::new(),
            bests: BTreeMap::new(),
        };
        shoot.install(scan, None, faces.unwrap_or_default());
        shoot
    }

    /// Takes over a scan and, when given, a culled shoot, with its faces.
    fn install(&mut self, scan: ScanResult, culled: Option<CulledShoot>, faces: Faces) {
        if let Some(culled) = culled {
            self.culled = culled;
        }
        self.info = scan
            .frames
            .iter()
            .enumerate()
            .map(|(i, f)| (f.index, i))
            .collect();
        self.scan = scan;
        self.by_id = self
            .culled
            .frames
            .iter()
            .map(|f| (f.frame_id.0.clone(), f.index))
            .collect();
        (self.faces, self.face_rows) = faces;
        self.bests = self.culled.group_bests();
    }

    /// The shoot's id.
    pub fn shoot_id(&self) -> &str {
        &self.culled.shoot_id.0
    }

    /// The folder, as an absolute path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether an analysis finished.
    pub fn is_analysed(&self) -> bool {
        self.culled.is_analysed()
    }

    /// The frame count.
    pub fn frame_count(&self) -> u32 {
        self.culled.frames.len() as u32
    }

    /// What `shoot_open` returns.
    pub fn opened(&self, matched: Matched, job_id: Option<String>) -> ShootOpened {
        ShootOpened {
            shoot_id: self.shoot_id().to_string(),
            name: self.name.clone(),
            frame_count: self.frame_count(),
            matched,
            job_id,
        }
    }

    /// A run whose scan matched another shoot (the folder changed that much meanwhile) cannot
    /// stand for this one: the folder is opened again instead.
    fn check_same_shoot(&self, culled: &CulledShoot) -> Result<(), ApiError> {
        if culled.shoot_id == self.culled.shoot_id {
            Ok(())
        } else {
            Err(ApiError::new(
                "folder_changed",
                "The folder changed while it was analysed. Open it again.",
            ))
        }
    }

    /// Takes over an analysis: the journal is read again (decisions taken during the run are
    /// kept), the new state replaces the old one, and the run's settings are recorded as
    /// `keepers analyse` records them. The state is replaced even when recording fails; the
    /// failure is returned.
    pub fn finish_analysis(&mut self, analysis: Analysis) -> Result<(), ApiError> {
        let Analysis { scan, mut culled } = analysis;
        self.check_same_shoot(&culled)?;
        culled
            .reload_journal()
            .map_err(|e| ApiError::from_cull(&self.root, &e))?;
        let faces = load_faces(&self.config, &culled).map_err(|e| ApiError::from_cache(&e))?;
        let recorded = culled.record_settings(self.config.env.clock.as_ref());
        self.install(scan, Some(culled), faces);
        recorded
            .map(drop)
            .map_err(|e| ApiError::from_cull(&self.root, &e))
    }

    /// Takes over a new cull ([`recull`]): the journal is read again, the settings are recorded,
    /// and then the new state replaces the old one. Nothing changes when recording fails.
    /// `changed` counts the frames whose effective flag differs from before.
    pub fn apply_cull(&mut self, analysis: Analysis) -> Result<CullUpdate, ApiError> {
        let Analysis { scan, mut culled } = analysis;
        self.check_same_shoot(&culled)?;
        culled
            .reload_journal()
            .map_err(|e| ApiError::from_cull(&self.root, &e))?;
        let faces = load_faces(&self.config, &culled).map_err(|e| ApiError::from_cache(&e))?;
        culled
            .record_settings(self.config.env.clock.as_ref())
            .map_err(|e| ApiError::from_cull(&self.root, &e))?;
        let before: BTreeMap<String, Flag> = self
            .culled
            .frames
            .iter()
            .map(|f| (f.frame_id.0.clone(), self.culled.decision(f.index).flag))
            .collect();
        self.install(scan, Some(culled), faces);
        let changed = self
            .culled
            .frames
            .iter()
            .filter(|f| before.get(&f.frame_id.0) != Some(&self.culled.decision(f.index).flag))
            .count() as u32;
        Ok(CullUpdate {
            settings: self.culled.settings.clone(),
            summary: self.culled.summary(),
            changed,
        })
    }

    /// The cull settings in use (before analysis, those the analysis will use).
    pub fn cull_settings(&self) -> CullSettings {
        self.culled.settings.clone()
    }

    /// What `shoot_status` returns; `job_id` is the analysis running now, if any.
    pub fn status(&self, job_id: Option<String>) -> ShootStatus {
        let analysed = self.is_analysed();
        let problem = |e: &crate::score::DocumentError| FileProblem {
            path: e.path.clone(),
            code: e.code.clone(),
            message: e.message.clone(),
        };
        // The scan's errors first, then the frames whose preview did not decode.
        let mut errors: Vec<FileProblem> = self
            .culled
            .errors
            .iter()
            .filter(|e| e.code != DECODE_FAILED)
            .map(problem)
            .collect();
        errors.extend(
            self.culled
                .errors
                .iter()
                .filter(|e| e.code == DECODE_FAILED)
                .map(problem),
        );
        ShootStatus {
            shoot_id: self.shoot_id().to_string(),
            name: self.name.clone(),
            root_path: self.root.to_string_lossy().into_owned(),
            frame_count: self.frame_count(),
            analysed,
            job_id,
            faces: analysed.then(|| self.culled.faces.reason().unwrap_or("ready").to_string()),
            similarity: analysed.then(|| {
                self.culled
                    .similarity
                    .reason()
                    .unwrap_or("ready")
                    .to_string()
            }),
            grouping: analysed.then(|| self.culled.grouping.as_str().to_string()),
            read_only: self.culled.read_only(),
            errors,
            summary: self.culled.summary(),
            settings: self.culled.settings.clone(),
        }
    }

    /// The automatic reasons of a frame: none before analysis, `not_analysed` for a frame
    /// without scores.
    fn reasons(&self, index: u32) -> Cow<'_, [Reason]> {
        if !self.is_analysed() {
            return Cow::Borrowed(&[]);
        }
        match self
            .culled
            .frames
            .get(index as usize)
            .and_then(|f| f.auto.as_ref())
        {
            Some(auto) => Cow::Borrowed(&auto.reasons),
            None => Cow::Owned(vec![Reason::not_analysed()]),
        }
    }

    /// Faces found and faces with closed eyes, when faces were checked.
    fn face_counts(&self, index: u32) -> Option<(u32, u32)> {
        let frame = self.culled.frames.get(index as usize)?;
        self.faces
            .get(&frame.frame_id.0)
            .map(|v| (v.count, v.closed))
    }

    fn row(&self, index: u32, group_size: Option<u32>) -> FrameRow {
        let f = &self.culled.frames[index as usize];
        let counts = self.face_counts(index);
        FrameRow {
            index,
            frame_id: f.frame_id.0.clone(),
            path: f.path.clone(),
            decision: self.culled.decision(index),
            auto_flag: self.culled.auto_flag(index),
            reason: self.reasons(index).first().cloned(),
            group: f.group.clone(),
            group_size,
            best: f
                .group
                .as_ref()
                .is_some_and(|g| self.bests.get(g) == Some(&index)),
            faces: counts.map(|c| c.0),
            eyes_closed: counts.map(|c| c.1),
            thumb: self
                .config
                .data
                .thumb_path(&self.culled.shoot_id, &f.frame_id)
                .is_file(),
        }
    }

    /// One page of the grid: the frames `filter` keeps, groups collapsed to one row unless in
    /// `expand`, rows `offset..offset + limit` of the result (at most 500).
    pub fn page(
        &self,
        offset: u32,
        limit: u32,
        filter: &super::Filter,
        collapse_groups: bool,
        expand: &[String],
    ) -> Result<FramesPage, ApiError> {
        check_request(limit, filter)?;
        let mut matching = Vec::new();
        let (mut picks, mut rejects) = (0u32, 0u32);
        for f in &self.culled.frames {
            let decision = self.culled.decision(f.index);
            let reasons = self.reasons(f.index);
            let facts = Facts {
                decision,
                reasons: &reasons,
                in_group: f.group.is_some(),
                faces: self.face_counts(f.index),
            };
            if filter.keeps(&facts) {
                matching.push(f.index);
                match decision.flag {
                    Flag::Pick => picks += 1,
                    Flag::Reject => rejects += 1,
                    Flag::None => {}
                }
            }
        }
        let visible = visible_rows(
            &matching,
            &self.culled.groups,
            &self.bests,
            expand,
            collapse_groups,
        );
        let rows = visible
            .iter()
            .skip(offset as usize)
            .take(limit as usize)
            .map(|&(index, size)| self.row(index, size))
            .collect();
        Ok(FramesPage {
            total: visible.len() as u32,
            frames: matching.len() as u32,
            picks,
            rejects,
            rows,
        })
    }

    fn info_of(&self, index: u32) -> Option<&FrameInfo> {
        self.info.get(&index).and_then(|&i| self.scan.frames.get(i))
    }

    /// Everything the loupe shows of frame `index`.
    pub fn frame_detail(&self, index: u32) -> Result<FrameDetail, ApiError> {
        let not_found = || ApiError::not_found(format!("no frame {index} in this shoot"));
        let f = self
            .culled
            .frames
            .get(index as usize)
            .ok_or_else(not_found)?;
        let info = self.info_of(index).ok_or_else(not_found)?;
        let analysed = self.is_analysed();
        let auto = analysed.then(|| AutoView {
            flag: self.culled.auto_flag(index),
            reasons: self.reasons(index).into_owned(),
        });
        let faces = self.face_rows_of(&f.frame_id.0).map(|rows| {
            rows.iter()
                .map(|r| FaceBox {
                    n: r.n,
                    x: r.x,
                    y: r.y,
                    w: r.w,
                    h: r.h,
                    eyes: r.eyes.clone(),
                    sharpness: r.sharpness,
                })
                .collect()
        });
        Ok(FrameDetail {
            index,
            frame_id: f.frame_id.0.clone(),
            path: f.path.clone(),
            exif: Exif {
                make: info.make.clone(),
                model: info.model.clone(),
                lens: info.lens.clone(),
                capture_time: info.capture_time.clone(),
                focal_mm: info.focal_mm,
                shutter_s: info.shutter_s,
                aperture: info.aperture,
                iso: info.iso,
            },
            orientation: info.orientation,
            preview_width: info.preview.width,
            preview_height: info.preview.height,
            decision: self.culled.decision(index),
            auto,
            components: f.auto.as_ref().map(|a| a.components.clone()),
            composite: f.auto.as_ref().map(|a| a.composite),
            group: f.group.clone(),
            scene: (analysed && !f.scene.is_empty()).then(|| f.scene.clone()),
            faces,
        })
    }

    /// The faces of a frame whose faces were checked (an empty list when none were found).
    fn face_rows_of(&self, frame_id: &str) -> Option<Vec<FaceRow>> {
        self.faces
            .contains_key(frame_id)
            .then(|| self.face_rows.get(frame_id).cloned().unwrap_or_default())
    }

    /// A group with its members: the best frame first, then the other scored members by
    /// composite (highest first, ties by index), then the members without scores by index.
    pub fn group_detail(&self, group_id: &str) -> Result<GroupDetail, ApiError> {
        let group = self
            .culled
            .groups
            .iter()
            .find(|g| g.id == group_id)
            .ok_or_else(|| ApiError::not_found(format!("no group {group_id} in this shoot")))?;
        let best = self.bests.get(group_id).copied();
        let composite = |i: u32| {
            self.culled
                .frames
                .get(i as usize)
                .and_then(|f| f.auto.as_ref())
                .map(|a| a.composite)
        };
        let mut scored: Vec<(u32, f64)> = group
            .members
            .iter()
            .filter(|&&m| Some(m) != best)
            .filter_map(|&m| composite(m).map(|c| (m, c)))
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut unscored: Vec<u32> = group
            .members
            .iter()
            .copied()
            .filter(|&m| Some(m) != best && composite(m).is_none())
            .collect();
        unscored.sort_unstable();
        let members: Vec<u32> = best
            .into_iter()
            .chain(scored.into_iter().map(|(m, _)| m))
            .chain(unscored)
            .filter(|&m| (m as usize) < self.culled.frames.len())
            .collect();
        let rows = members.iter().map(|&m| self.row(m, None)).collect();
        Ok(GroupDetail {
            group_id: group.id.clone(),
            members,
            best,
            rows,
        })
    }

    fn changed(&self, indices: &[u32]) -> Vec<ChangedFrame> {
        indices
            .iter()
            .filter_map(|&i| self.culled.frames.get(i as usize))
            .map(|f| ChangedFrame {
                index: f.index,
                frame_id: f.frame_id.0.clone(),
                decision: self.culled.decision(f.index),
            })
            .collect()
    }

    /// Writes one decision for the frames named by id and returns them, in index order, with
    /// their decision after the write. Every id is resolved before anything is written.
    pub fn decide(
        &mut self,
        frames: &[String],
        change: &DecisionChange,
    ) -> Result<Vec<ChangedFrame>, ApiError> {
        if frames.is_empty() {
            return Err(ApiError::invalid("no frames given"));
        }
        let mut indices = Vec::with_capacity(frames.len());
        for id in frames {
            let index = self
                .by_id
                .get(id)
                .ok_or_else(|| ApiError::invalid(format!("no frame {id} in this shoot")))?;
            indices.push(*index);
        }
        indices.sort_unstable();
        indices.dedup();
        let change = change.to_change()?;
        // Before the analysis every automatic flag is "none": accepting it would make "none"
        // the photographer's own flag for each frame and hide the cull that follows.
        if change == Change::AcceptAuto && !self.is_analysed() {
            return Err(ApiError::not_ready());
        }
        let named = self
            .culled
            .decide(&indices, change, self.config.env.clock.as_ref())
            .map_err(|e| ApiError::from_cull(&self.root, &e))?;
        Ok(self.changed(&named))
    }

    /// Reads the journal again from disk, so a decision written to the state this one replaces
    /// (while this one was being built) counts.
    pub fn reload_journal(&mut self) -> Result<(), ApiError> {
        self.culled
            .reload_journal()
            .map_err(|e| ApiError::from_cull(&self.root, &e))
    }

    /// Undoes the latest decision; returns the frames of the undone event.
    pub fn undo(&mut self) -> Result<Vec<ChangedFrame>, ApiError> {
        let named = self
            .culled
            .undo(self.config.env.clock.as_ref())
            .map_err(|e| ApiError::from_cull(&self.root, &e))?;
        Ok(self.changed(&named))
    }

    /// Redoes the most recently undone decision; returns the frames of the redone event.
    pub fn redo(&mut self) -> Result<Vec<ChangedFrame>, ApiError> {
        let named = self
            .culled
            .redo(self.config.env.clock.as_ref())
            .map_err(|e| ApiError::from_cull(&self.root, &e))?;
        Ok(self.changed(&named))
    }

    /// The shoot's frames with their files and effective decisions, for an export plan.
    pub fn export_source(&self) -> ExportSource {
        export::source_of(&self.root, &self.scan, &self.culled)
    }

    /// What serving the images of one frame needs, when the frame is in this shoot.
    pub fn frame_images(&self, frame_id: &str) -> Option<FrameImages> {
        let index = *self.by_id.get(frame_id)?;
        let frame = &self.culled.frames[index as usize];
        Some(FrameImages {
            data: self.config.data.clone(),
            env: self.config.env.clone(),
            shoot: self.culled.shoot_id.clone(),
            frame: frame.frame_id.clone(),
            faces: self.face_rows_of(frame_id),
        })
    }
}
