//! The shoot-level steps of the cull: the settings from flags, the journal, `settings.json` and
//! the defaults; the whole pipeline (scan, score, faces when the face models are ready, group)
//! with each stage reusing its cache; the features read back from the cache; the `cull` table;
//! the `keepers.cull/1` and `keepers.decide/1` documents; and decisions, undo and redo written
//! to the journal. Front ends only parse arguments and print.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::cull::{AutoDecision, Flag, cull, group_bests};
use super::settings::{CullSettings, FocusLevel, Mode, Per, SettingsError};
use super::{Components, FrameFeatures};
use crate::cache::cull::{self as stored_cull, CullRow};
use crate::cache::{CacheError, ShootCache, scores};
use crate::env::{CancelToken, Clock, Env};
use crate::faces::{self, FACES_SCORER, FACES_VERSION, FacesError, FacesOptions, FacesValue};
use crate::group::{
    self, Group, GroupError, GroupOptions, GroupingMode, Scene, SimilarityAvailability, Strictness,
};
use crate::ingest::{self, FrameId, ScanError, ScanOptions, ScanResult, ShootId};
use crate::journal::{
    AcceptItem, EventBody, FrameDecision, Journal, JournalError, Label, effective,
};
use crate::models::{FacesAvailability, Models};
use crate::paths::DataDir;
use crate::progress::Progress;
use crate::score::{self, DocumentError, Exposure, Motion, ScoreError, ScoreOptions, Sharpness};

/// The schema name of the cull document.
pub const CULL_SCHEMA: &str = "keepers.cull/1";
/// The schema name of the decision document.
pub const DECIDE_SCHEMA: &str = "keepers.decide/1";
/// The log stage name.
const STAGE: &str = "cull";

/// Settings given on the command line (or by the app), each overriding its field.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SettingsOverrides {
    pub mode: Option<Mode>,
    pub keep_percent: Option<u32>,
    pub min_composite: Option<f64>,
    pub per: Option<Per>,
    pub one_per_group: Option<bool>,
    pub reject_closed_eyes: Option<bool>,
    pub focus: Option<FocusLevel>,
    pub reject_exposure: Option<bool>,
    pub strictness: Option<Strictness>,
}

impl SettingsOverrides {
    /// `base` with every given field replaced.
    pub fn apply(&self, base: &CullSettings) -> CullSettings {
        let mut s = base.clone();
        if let Some(v) = self.mode {
            s.mode = v;
        }
        if let Some(v) = self.keep_percent {
            s.keep_percent = v;
        }
        if let Some(v) = self.min_composite {
            s.min_composite = v;
        }
        if let Some(v) = self.per {
            s.per = v;
        }
        if let Some(v) = self.one_per_group {
            s.one_per_group = v;
        }
        if let Some(v) = self.reject_closed_eyes {
            s.reject_closed_eyes = v;
        }
        if let Some(v) = self.focus {
            s.focus = v;
        }
        if let Some(v) = self.reject_exposure {
            s.reject_exposure = v;
        }
        if let Some(v) = self.strictness {
            s.strictness = v;
        }
        s.normalised()
    }
}

/// `data/settings.json`.
pub fn settings_path(data: &DataDir) -> PathBuf {
    data.data.join("settings.json")
}

/// The cull defaults of a `settings.json` text: its `cull_defaults`, field by field over the
/// defaults (unknown fields are ignored). Anything that cannot be read as settings, or a value
/// out of range, is [`SettingsError::Invalid`] with what is wrong.
pub fn parse_settings_json(text: &str) -> Result<CullSettings, SettingsError> {
    let invalid = SettingsError::Invalid;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let root: Value = serde_json::from_str(text).map_err(|e| invalid(e.to_string()))?;
    let Value::Object(root) = root else {
        return Err(invalid("the file is not a JSON object".into()));
    };
    let defaults = CullSettings::default();
    let given = match root.get("cull_defaults") {
        None | Some(Value::Null) => return Ok(defaults),
        Some(Value::Object(given)) => given,
        Some(_) => return Err(invalid("cull_defaults is not an object".into())),
    };
    let Value::Object(base) = serde_json::to_value(&defaults).expect("cull settings serialise")
    else {
        unreachable!("cull settings serialise as an object");
    };
    let mut merged = base.clone();
    for (key, value) in given {
        if !base.contains_key(key) {
            continue;
        }
        // Each field is checked on its own so the message names it.
        let mut one = base.clone();
        one.insert(key.clone(), value.clone());
        serde_json::from_value::<CullSettings>(Value::Object(one))
            .map_err(|e| invalid(format!("cull_defaults.{key}: {e}")))?;
        merged.insert(key.clone(), value.clone());
    }
    let settings = serde_json::from_value::<CullSettings>(Value::Object(merged))
        .map_err(|e| invalid(format!("cull_defaults: {e}")))?
        .normalised();
    settings.validate().map_err(|e| {
        invalid(format!(
            "cull_defaults: {}",
            match e {
                SettingsError::Invalid(detail) => detail,
                other => other.to_string(),
            }
        ))
    })?;
    Ok(settings)
}

/// The cull defaults of `data/settings.json`; the defaults when the file does not exist.
pub fn read_settings_file(data: &DataDir) -> Result<CullSettings, SettingsError> {
    match fs::read_to_string(settings_path(data)) {
        Ok(text) => parse_settings_json(&text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(CullSettings::default()),
        Err(e) => Err(SettingsError::Invalid(format!("it could not be read: {e}"))),
    }
}

/// The settings a run uses: the journal's last `cull_settings`, else the `settings.json`
/// defaults, with each given override replacing its field.
pub fn resolve_settings(
    recorded: Option<&CullSettings>,
    file_defaults: &CullSettings,
    overrides: &SettingsOverrides,
) -> CullSettings {
    overrides.apply(recorded.unwrap_or(file_defaults))
}

/// A stage of the pipeline, named when it was cancelled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Scan,
    Score,
    Faces,
    Group,
}

/// A problem that stops a cull, a decision, an undo or a redo.
#[derive(Debug)]
pub enum CullError {
    /// The scan stopped.
    Scan(ScanError),
    /// Scoring stopped.
    Score(ScoreError),
    /// The face checks stopped.
    Faces(FacesError),
    /// Grouping stopped.
    Group(GroupError),
    /// The shoot's cache could not be read or written.
    Cache(CacheError),
    /// A setting is out of range, or `settings.json` is not valid.
    Settings(SettingsError),
    /// The journal could not be read or written, is read-only, or has nothing to undo or redo.
    Journal(JournalError),
    /// `--frame` names no frame of the shoot; the text given.
    NoFrame(String),
    /// Ctrl-C stopped this stage.
    Cancelled(Stage),
}

impl fmt::Display for CullError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CullError::Scan(e) => write!(f, "{e}"),
            CullError::Score(e) => write!(f, "{e}"),
            CullError::Faces(e) => write!(f, "{e}"),
            CullError::Group(e) => write!(f, "{e}"),
            CullError::Cache(e) => write!(f, "The cull could not read or write Keepers' data: {e}"),
            CullError::Settings(e) => write!(f, "{e}"),
            CullError::Journal(e) => write!(f, "{e}"),
            CullError::NoFrame(v) => write!(f, "no frame {v} in this shoot"),
            CullError::Cancelled(Stage::Scan) => f.write_str("The scan was cancelled."),
            CullError::Cancelled(Stage::Score) => f.write_str("Scoring was cancelled."),
            CullError::Cancelled(Stage::Faces) => {
                f.write_str("Face and eye checks were cancelled.")
            }
            CullError::Cancelled(Stage::Group) => f.write_str("Grouping was cancelled."),
        }
    }
}

impl std::error::Error for CullError {}

impl From<JournalError> for CullError {
    fn from(e: JournalError) -> Self {
        CullError::Journal(e)
    }
}

/// How to run the pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipelineOptions {
    /// Where the journal, the index and the caches live.
    pub data_dir: DataDir,
    /// Worker threads for scoring, faces and grouping (0: one per logical CPU).
    pub threads: usize,
}

/// One frame of a culled shoot.
#[derive(Clone, Debug, PartialEq)]
pub struct CullFrame {
    /// Its index.
    pub index: u32,
    /// Its identity.
    pub frame_id: FrameId,
    /// Its primary file, relative to the shoot's folder, with `/`.
    pub path: String,
    /// Its group, if any.
    pub group: Option<String>,
    /// Its scene.
    pub scene: String,
    /// Its automatic decision; `None` for a frame without scores.
    pub auto: Option<AutoDecision>,
}

/// A shoot after the pipeline and the automatic cull, with its journal.
#[derive(Debug)]
pub struct CulledShoot {
    /// The shoot.
    pub shoot_id: ShootId,
    /// The settings the cull ran with.
    pub settings: CullSettings,
    /// Whether the faces could be checked.
    pub faces: FacesAvailability,
    /// Whether grouping could use the similarity model.
    pub similarity: SimilarityAvailability,
    /// How groups were confirmed.
    pub grouping: GroupingMode,
    /// Every frame, by index.
    pub frames: Vec<CullFrame>,
    /// Every group.
    pub groups: Vec<Group>,
    /// Every scene.
    pub scenes: Vec<Scene>,
    /// The scan's errors and the frames whose preview did not decode, by path, then code.
    pub errors: Vec<DocumentError>,
    journal: Journal,
    /// False for a shoot that is only scanned ([`CulledShoot::unanalysed`]).
    analysed: bool,
}

/// What a decision changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Sets the user flag.
    Flag(Flag),
    /// Sets the stars, 0 to 5.
    Stars(u8),
    /// Sets the colour label, or removes it.
    Label(Option<Label>),
    /// Drops the user flag.
    Reset,
    /// Freezes each frame's current automatic flag as its user flag.
    AcceptAuto,
}

/// The counts of `keepers.cull/1`: effective flags and frames decided by the photographer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CullSummary {
    pub frames: u32,
    pub pick: u32,
    pub reject: u32,
    pub none: u32,
    pub user_decisions: u32,
}

/// The features of every scored frame (every built-in scorer current), by index. Faces are read
/// only when they were checked in this run.
fn read_features(
    cache: &ShootCache,
    faces_checked: bool,
) -> Result<Vec<FrameFeatures>, CacheError> {
    let stored = scores::load(cache, true)?;
    let scorers = score::builtin_scorers();
    let mut out = Vec::new();
    'frames: for frame in &stored.frames {
        let mut values: BTreeMap<&str, &str> = BTreeMap::new();
        for scorer in &scorers {
            match stored
                .row(&frame.frame_id, scorer.name())
                .filter(|row| row.version == i64::from(scorer.version()))
            {
                Some(row) => values.insert(scorer.name(), row.value.as_str()),
                None => continue 'frames,
            };
        }
        let bad = |name: &str| {
            CacheError::Database(format!(
                "the stored {name} score of frame {} is not valid JSON",
                frame.index
            ))
        };
        let sharpness: Sharpness =
            serde_json::from_str(values["sharpness"]).map_err(|_| bad("sharpness"))?;
        let motion: Motion = serde_json::from_str(values["motion"]).map_err(|_| bad("motion"))?;
        let exposure: Exposure =
            serde_json::from_str(values["exposure"]).map_err(|_| bad("exposure"))?;
        let faces = if faces_checked {
            match stored
                .row(&frame.frame_id, FACES_SCORER)
                .filter(|row| row.version == i64::from(FACES_VERSION))
            {
                Some(row) => {
                    Some(serde_json::from_str::<FacesValue>(&row.value).map_err(|_| bad("faces"))?)
                }
                None => None,
            }
        } else {
            None
        };
        out.push(FrameFeatures {
            index: frame.index,
            tile_max: sharpness.tile_max,
            anisotropy: motion.anisotropy,
            angle_deg: motion.angle_deg,
            exposure,
            faces,
        });
    }
    Ok(out)
}

/// Which settings a pipeline run culls with.
#[derive(Clone, Copy, Debug)]
pub enum RunSettings<'a> {
    /// The journal's last `cull_settings`, else `file_defaults` (from `settings.json`), with
    /// `overrides` on top: what the CLI runs with.
    Resolved {
        overrides: &'a SettingsOverrides,
        file_defaults: &'a CullSettings,
    },
    /// Exactly these settings, every field: what the app's cull panel asks for.
    Exactly(&'a CullSettings),
}

impl RunSettings<'_> {
    fn choose(&self, recorded: Option<&CullSettings>) -> CullSettings {
        match self {
            RunSettings::Resolved {
                overrides,
                file_defaults,
            } => resolve_settings(recorded, file_defaults, overrides),
            RunSettings::Exactly(settings) => (*settings).clone().normalised(),
        }
    }
}

/// Runs the whole pipeline on a folder and the automatic cull on its result: scan, score, faces
/// (only when the face models are ready), group with the resolved settings' strictness and gap,
/// then the cull, whose rows replace the `cull` table. Each stage reuses its cache, so a second
/// run over an unchanged folder decodes nothing.
///
/// The settings are resolved after the scan, from the journal's last `cull_settings`, else
/// `file_defaults` (from `settings.json`), with `overrides` on top. Nothing is written to the
/// journal here except what the scan records.
#[allow(clippy::too_many_arguments)]
pub fn run_pipeline(
    dir: &Path,
    opts: &PipelineOptions,
    overrides: &SettingsOverrides,
    file_defaults: &CullSettings,
    env: &Env,
    models: &Models,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<CulledShoot, CullError> {
    let scanned = scan_folder(dir, opts, env, progress, cancel)?;
    cull_scanned(
        &scanned,
        opts,
        RunSettings::Resolved {
            overrides,
            file_defaults,
        },
        env,
        models,
        progress,
        cancel,
    )
}

/// The pipeline's first stage: the scan, a cancelled one being [`CullError::Cancelled`].
pub fn scan_folder(
    dir: &Path,
    opts: &PipelineOptions,
    env: &Env,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<ScanResult, CullError> {
    let scan_opts = ScanOptions {
        data_dir: opts.data_dir.clone(),
        threads: opts.threads,
    };
    let scanned = ingest::scan(dir, &scan_opts, env, progress, cancel).map_err(CullError::Scan)?;
    if scanned.cancelled {
        return Err(CullError::Cancelled(Stage::Scan));
    }
    Ok(scanned)
}

/// The pipeline after the scan (score, faces, group and the cull, as [`run_pipeline`] runs
/// them) over what `scanned` found, which must be the folder's latest scan.
#[allow(clippy::too_many_arguments)]
pub fn cull_scanned(
    scanned: &ScanResult,
    opts: &PipelineOptions,
    run_settings: RunSettings<'_>,
    env: &Env,
    models: &Models,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<CulledShoot, CullError> {
    let journal = Journal::open(&opts.data_dir.journal_path(&scanned.shoot_id))?;
    let settings = run_settings.choose(journal.replay().cull_settings.as_ref());
    let faces_availability = models.faces_availability();
    let similarity = models.similarity_availability();
    let mut errors: Vec<DocumentError> = scanned.errors.iter().map(DocumentError::from).collect();
    let paths: BTreeMap<u32, String> = scanned
        .frames
        .iter()
        .map(|f| {
            let path = f.files.first().map(|r| r.path.clone()).unwrap_or_default();
            (f.index, path)
        })
        .collect();

    if scanned.frames.is_empty() {
        // Nothing to cull: no cache is opened and nothing is written.
        errors.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.code.cmp(&b.code)));
        return Ok(CulledShoot {
            shoot_id: scanned.shoot_id.clone(),
            settings,
            grouping: GroupingMode::of(&similarity),
            faces: faces_availability,
            similarity,
            frames: Vec::new(),
            groups: Vec::new(),
            scenes: Vec::new(),
            errors,
            journal,
            analysed: true,
        });
    }

    let cache =
        ShootCache::open(&opts.data_dir, &scanned.shoot_id, env).map_err(CullError::Cache)?;
    let scorers = score::builtin_scorers();
    let scored = score::score_shoot(
        &cache,
        &scorers,
        &ScoreOptions {
            threads: opts.threads,
        },
        progress,
        cancel,
    )
    .map_err(CullError::Score)?;
    if scored.cancelled {
        return Err(CullError::Cancelled(Stage::Score));
    }
    let faces_checked = faces_availability == FacesAvailability::Ready;
    if faces_checked {
        let checked = faces::faces_shoot_with(
            &cache,
            models,
            &FacesOptions {
                threads: opts.threads,
            },
            progress,
            cancel,
        )
        .map_err(CullError::Faces)?;
        if checked.cancelled {
            return Err(CullError::Cancelled(Stage::Faces));
        }
    }
    let grouped = group::group_shoot_with(
        &cache,
        &settings.group_settings(),
        models,
        &GroupOptions {
            threads: opts.threads,
        },
        progress,
        cancel,
    )
    .map_err(CullError::Group)?;
    if grouped.cancelled {
        return Err(CullError::Cancelled(Stage::Group));
    }

    let started = env.clock.now_utc();
    let features = read_features(&cache, faces_checked).map_err(CullError::Cache)?;
    let decisions = cull(&features, &grouped.groups, &grouped.scenes, &settings);
    let mut by_index: BTreeMap<u32, AutoDecision> =
        decisions.into_iter().map(|d| (d.index, d)).collect();
    let frames: Vec<CullFrame> = grouped
        .frames
        .iter()
        .map(|f| CullFrame {
            index: f.index,
            frame_id: f.frame_id.clone(),
            path: paths.get(&f.index).cloned().unwrap_or_default(),
            group: f.group.clone(),
            scene: f.scene.clone(),
            auto: by_index.remove(&f.index),
        })
        .collect();
    let hash = settings.settings_hash();
    let rows: Vec<CullRow> = frames
        .iter()
        .filter_map(|f| {
            f.auto.as_ref().map(|a| CullRow {
                frame_id: f.frame_id.clone(),
                settings_hash: hash.clone(),
                composite: a.composite,
                flag: a.flag.as_str().to_string(),
                reasons: serde_json::to_string(&a.reasons).expect("reasons serialise"),
            })
        })
        .collect();
    stored_cull::replace(&cache, &rows).map_err(CullError::Cache)?;

    errors.extend(grouped.errors.iter().map(DocumentError::from));
    errors.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.code.cmp(&b.code)));
    let count = |flag: Flag| {
        frames
            .iter()
            .filter(|f| f.auto.as_ref().is_some_and(|a| a.flag == flag))
            .count()
    };
    tracing::info!(
        stage = STAGE,
        frames = frames.len(),
        scored = rows.len(),
        picks = count(Flag::Pick),
        rejects = count(Flag::Reject),
        unflagged = count(Flag::None),
        groups = grouped.groups.len(),
        faces_checked,
        elapsed_ms = env.clock.now_utc().unix_ms() - started.unix_ms(),
        "stage end"
    );
    Ok(CulledShoot {
        shoot_id: scanned.shoot_id.clone(),
        settings,
        faces: faces_availability,
        similarity,
        grouping: grouped.mode,
        frames,
        groups: grouped.groups,
        scenes: grouped.scenes,
        errors,
        journal,
        analysed: true,
    })
}

impl CulledShoot {
    /// A shoot that is scanned but not analysed yet: every frame without an automatic decision
    /// (its flag is the photographer's, else none), in no group and no scene, with the settings
    /// the next run will resolve (the journal's, else `file_defaults`). Decisions, undo and redo
    /// work as after a cull. `faces`, `similarity` and `grouping` say nothing until a run: they
    /// read as if no model were installed.
    pub fn unanalysed(
        scanned: &ScanResult,
        data_dir: &DataDir,
        file_defaults: &CullSettings,
    ) -> Result<CulledShoot, CullError> {
        let journal = Journal::open(&data_dir.journal_path(&scanned.shoot_id))?;
        let settings = resolve_settings(
            journal.replay().cull_settings.as_ref(),
            file_defaults,
            &SettingsOverrides::default(),
        );
        let frames = scanned
            .frames
            .iter()
            .map(|f| CullFrame {
                index: f.index,
                frame_id: f.frame_id.clone(),
                path: f.files.first().map(|r| r.path.clone()).unwrap_or_default(),
                group: None,
                scene: String::new(),
                auto: None,
            })
            .collect();
        Ok(CulledShoot {
            shoot_id: scanned.shoot_id.clone(),
            settings,
            faces: FacesAvailability::ModelsMissing,
            similarity: SimilarityAvailability::ModelMissing,
            grouping: GroupingMode::HashOnly,
            frames,
            groups: Vec::new(),
            scenes: Vec::new(),
            errors: scanned.errors.iter().map(DocumentError::from).collect(),
            journal,
            analysed: false,
        })
    }

    /// Whether the pipeline ran: false for a shoot made by [`CulledShoot::unanalysed`].
    pub fn is_analysed(&self) -> bool {
        self.analysed
    }

    /// Reads the journal again from disk, so decisions written since this shoot was culled
    /// (by another holder of the same journal) count.
    pub fn reload_journal(&mut self) -> Result<(), CullError> {
        self.journal.reload()?;
        Ok(())
    }

    /// The best frame of each group under the group rule (the frame with `best_in_group`), by
    /// group id; empty when `one_per_group` is off.
    pub fn group_bests(&self) -> BTreeMap<String, u32> {
        let decisions: Vec<AutoDecision> =
            self.frames.iter().filter_map(|f| f.auto.clone()).collect();
        group_bests(&decisions)
    }

    /// The shoot's journal.
    pub fn journal(&self) -> &Journal {
        &self.journal
    }

    /// Whether the journal was saved by a newer Keepers, so nothing may be written to it.
    pub fn read_only(&self) -> bool {
        self.journal.replay().read_only
    }

    fn frame(&self, index: u32) -> Option<&CullFrame> {
        self.frames.get(index as usize).filter(|f| f.index == index)
    }

    /// A frame's automatic flag; `none` for a frame without scores or not in the shoot.
    pub fn auto_flag(&self, index: u32) -> Flag {
        self.frame(index)
            .and_then(|f| f.auto.as_ref())
            .map_or(Flag::None, |a| a.flag)
    }

    /// A frame's effective decision.
    pub fn decision(&self, index: u32) -> FrameDecision {
        let id = self
            .frame(index)
            .map(|f| f.frame_id.clone())
            .unwrap_or_else(|| FrameId(String::new()));
        effective(self.journal.replay(), &id, self.auto_flag(index))
    }

    /// Records the settings of this run as a `cull_settings` line when they differ from the last
    /// recorded ones, or none is recorded. Nothing is written for a shoot without frames or a
    /// read-only journal. Returns whether a line was written.
    pub fn record_settings(&mut self, clock: &dyn Clock) -> Result<bool, CullError> {
        if self.frames.is_empty() || self.read_only() {
            return Ok(false);
        }
        let hash = self.settings.settings_hash();
        let recorded = self.journal.replay().cull_settings.as_ref();
        if recorded.is_some_and(|r| r.settings_hash() == hash) {
            return Ok(false);
        }
        self.journal.append(
            EventBody::CullSettings {
                settings: self.settings.clone(),
            },
            clock,
        )?;
        Ok(true)
    }

    /// The frames named by `--frame` values: a 32-character value is a frame id, anything else a
    /// decimal index. Each frame once, in index order.
    pub fn resolve_frames(&self, values: &[String]) -> Result<Vec<u32>, CullError> {
        let by_id: BTreeMap<&str, u32> = self
            .frames
            .iter()
            .map(|f| (f.frame_id.0.as_str(), f.index))
            .collect();
        let mut out = Vec::with_capacity(values.len());
        for v in values {
            let found = if v.chars().count() == 32 {
                by_id.get(v.as_str()).copied()
            } else if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
                v.parse::<u32>().ok().filter(|&i| self.frame(i).is_some())
            } else {
                None
            };
            out.push(found.ok_or_else(|| CullError::NoFrame(v.clone()))?);
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// The indices of the shoot's frames among `ids`, each once, in index order.
    fn indices_of(&self, ids: &[FrameId]) -> Vec<u32> {
        let wanted: BTreeSet<&FrameId> = ids.iter().collect();
        let mut out: Vec<u32> = self
            .frames
            .iter()
            .filter(|f| wanted.contains(&f.frame_id))
            .map(|f| f.index)
            .collect();
        out.sort_unstable();
        out
    }

    /// Writes one decision for `frames` (indices from [`CulledShoot::resolve_frames`]) and
    /// returns the frames it names, in index order.
    pub fn decide(
        &mut self,
        frames: &[u32],
        change: Change,
        clock: &dyn Clock,
    ) -> Result<Vec<u32>, CullError> {
        let ids: Vec<FrameId> = frames
            .iter()
            .filter_map(|&i| self.frame(i).map(|f| f.frame_id.clone()))
            .collect();
        let body = match change {
            Change::Flag(value) => EventBody::Flag {
                frames: ids,
                value,
                via: None,
            },
            Change::Stars(value) => EventBody::Stars { frames: ids, value },
            Change::Label(value) => EventBody::Label { frames: ids, value },
            Change::Reset => EventBody::Reset { frames: ids },
            Change::AcceptAuto => EventBody::AcceptAuto {
                items: frames
                    .iter()
                    .filter_map(|&i| {
                        self.frame(i).map(|f| AcceptItem {
                            frame: f.frame_id.clone(),
                            flag: self.auto_flag(i),
                        })
                    })
                    .collect(),
            },
        };
        let named = self.indices_of(&body.decision_frames());
        self.journal.append(body, clock)?;
        Ok(named)
    }

    /// Undoes the latest decision; returns the frames of the undone event that are in the shoot.
    pub fn undo(&mut self, clock: &dyn Clock) -> Result<Vec<u32>, CullError> {
        let ids = self.journal.undo(clock)?;
        Ok(self.indices_of(&ids))
    }

    /// Redoes the most recently undone decision; returns the frames of the redone event that
    /// are in the shoot.
    pub fn redo(&mut self, clock: &dyn Clock) -> Result<Vec<u32>, CullError> {
        let ids = self.journal.redo(clock)?;
        Ok(self.indices_of(&ids))
    }

    /// The counts of the effective decisions.
    pub fn summary(&self) -> CullSummary {
        let mut s = CullSummary {
            frames: self.frames.len() as u32,
            ..CullSummary::default()
        };
        for f in &self.frames {
            let d = self.decision(f.index);
            match d.flag {
                Flag::Pick => s.pick += 1,
                Flag::Reject => s.reject += 1,
                Flag::None => s.none += 1,
            }
            if d.source == crate::journal::Source::User {
                s.user_decisions += 1;
            }
        }
        s
    }

    /// One frame of `keepers.cull/1`: `{"index","frame_id","path","group","scene","components",
    /// "composite","auto":{"flag","reasons"},"decision":{"flag","stars","label","source"}}`.
    fn frame_json(&self, f: &CullFrame) -> Value {
        let (components, composite, flag, reasons): (
            Option<&Components>,
            Option<f64>,
            Flag,
            Value,
        ) = match &f.auto {
            Some(a) => (
                Some(&a.components),
                Some(a.composite),
                a.flag,
                serde_json::to_value(&a.reasons).expect("reasons serialise"),
            ),
            None => (
                None,
                None,
                Flag::None,
                json!([super::Reason::not_analysed()]),
            ),
        };
        json!({
            "index": f.index,
            "frame_id": f.frame_id,
            "path": f.path,
            "group": f.group,
            "scene": f.scene,
            "components": components,
            "composite": composite,
            "auto": {"flag": flag, "reasons": reasons},
            "decision": self.decision(f.index),
        })
    }

    /// The `keepers.cull/1` document: `{"schema","shoot_id","settings","settings_hash",
    /// "faces_checked","grouping","frames","groups":[{"id","members","best"}],
    /// "scenes":[{"id","first","last"}],"errors","summary":{"frames","pick","reject","none",
    /// "user_decisions"}}`. `best` is the group rule's best, or null.
    pub fn document(&self) -> Value {
        let decisions: Vec<AutoDecision> =
            self.frames.iter().filter_map(|f| f.auto.clone()).collect();
        let bests = group_bests(&decisions);
        let groups: Vec<Value> = self
            .groups
            .iter()
            .map(|g| json!({"id": g.id, "members": g.members, "best": bests.get(&g.id)}))
            .collect();
        let frames: Vec<Value> = self.frames.iter().map(|f| self.frame_json(f)).collect();
        json!({
            "schema": CULL_SCHEMA,
            "shoot_id": self.shoot_id,
            "settings": self.settings,
            "settings_hash": self.settings.settings_hash(),
            "faces_checked": self.faces == FacesAvailability::Ready,
            "grouping": self.grouping,
            "frames": frames,
            "groups": groups,
            "scenes": self.scenes,
            "errors": self.errors,
            "summary": self.summary(),
        })
    }

    /// The `keepers.decide/1` document: `{"schema","shoot_id","changed":[{"index","frame_id",
    /// "decision":{"flag","stars","label","source"}}]}` with each changed frame's decision now.
    pub fn decide_document(&self, changed: &[u32]) -> Value {
        let changed: Vec<Value> = changed
            .iter()
            .filter_map(|&i| self.frame(i))
            .map(|f| {
                let mut m = Map::new();
                m.insert("index".into(), f.index.into());
                m.insert("frame_id".into(), f.frame_id.0.clone().into());
                m.insert(
                    "decision".into(),
                    serde_json::to_value(self.decision(f.index)).expect("a decision serialises"),
                );
                Value::Object(m)
            })
            .collect();
        json!({
            "schema": DECIDE_SCHEMA,
            "shoot_id": self.shoot_id,
            "changed": changed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::{FixedClock, Timestamp};
    use crate::journal::Source;
    use crate::progress::NoProgress;
    use image::codecs::jpeg::JpegEncoder;
    use image::{Rgb, RgbImage};

    #[test]
    fn settings_json_is_read_field_by_field_over_the_defaults() {
        assert_eq!(parse_settings_json("{}").unwrap(), CullSettings::default());
        assert_eq!(
            parse_settings_json(r#"{"version":1,"threads":0}"#).unwrap(),
            CullSettings::default()
        );
        let s = parse_settings_json(
            "\u{feff}{\"cull_defaults\":{\"keep_percent\":20,\"focus\":\"strict\",\"unknown\":1}}",
        )
        .unwrap();
        assert_eq!(
            s,
            CullSettings {
                keep_percent: 20,
                focus: FocusLevel::Strict,
                ..CullSettings::default()
            }
        );
        let message = |text: &str| parse_settings_json(text).unwrap_err().to_string();
        assert!(message("{not json").starts_with("settings.json is not valid: "));
        assert_eq!(
            message("[1]"),
            "settings.json is not valid: the file is not a JSON object"
        );
        assert_eq!(
            message(r#"{"cull_defaults":{"keep_percent":0}}"#),
            "settings.json is not valid: cull_defaults: keep must be between 1 and 100 (got 0)"
        );
        assert!(
            message(r#"{"cull_defaults":{"focus":"blurry"}}"#)
                .starts_with("settings.json is not valid: cull_defaults.focus: ")
        );
        assert_eq!(
            message(r#"{"cull_defaults":{"burst_gap_s":61}}"#),
            "settings.json is not valid: cull_defaults: burst_gap_s must be within 0 to 60 (got 61)"
        );
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        assert_eq!(read_settings_file(&data).unwrap(), CullSettings::default());
    }

    #[test]
    fn flags_override_the_journal_or_the_file() {
        let file = CullSettings {
            keep_percent: 50,
            ..CullSettings::default()
        };
        let journal = CullSettings {
            keep_percent: 25,
            per: Per::Shoot,
            ..CullSettings::default()
        };
        let flags = SettingsOverrides {
            focus: Some(FocusLevel::Lenient),
            min_composite: Some(-0.0),
            ..SettingsOverrides::default()
        };
        let s = resolve_settings(Some(&journal), &file, &flags);
        assert_eq!(
            (s.keep_percent, s.per, s.focus),
            (25, Per::Shoot, FocusLevel::Lenient)
        );
        assert!(s.min_composite.is_sign_positive());
        let s = resolve_settings(None, &file, &SettingsOverrides::default());
        assert_eq!(s.keep_percent, 50);
    }

    /// A small JPEG: a ramp with a sharp checker square whose sharpness depends on `blur`.
    fn jpeg(seed: u32, blur: u32) -> Vec<u8> {
        let img = RgbImage::from_fn(96, 64, |x, y| {
            let ramp = (x * 2 + y + seed * 37) % 200;
            let check = if ((x / (1 + blur)) + (y / (1 + blur))).is_multiple_of(2) {
                30
            } else {
                220
            };
            let v = if (20..60).contains(&x) && (10..50).contains(&y) {
                check
            } else {
                ramp + 20
            };
            Rgb([v as u8, v as u8, ((v + seed) % 200 + 20) as u8])
        });
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 95)
            .encode_image(&img)
            .unwrap();
        out
    }

    struct Shoot {
        _dir: tempfile::TempDir,
        photos: PathBuf,
        data: DataDir,
        env: Env,
        models_dir: tempfile::TempDir,
    }

    impl Shoot {
        fn new() -> Shoot {
            let dir = tempfile::tempdir().unwrap();
            let photos = dir.path().join("photos");
            std::fs::create_dir_all(&photos).unwrap();
            for (i, blur) in [0u32, 1, 3, 6].iter().enumerate() {
                std::fs::write(photos.join(format!("f{i}.jpg")), jpeg(i as u32, *blur)).unwrap();
            }
            Shoot {
                data: DataDir::under(dir.path().join("data")),
                env: Env::fixed("2026-01-01T00:00:00.000Z".parse().unwrap()),
                photos,
                _dir: dir,
                models_dir: tempfile::tempdir().unwrap(),
            }
        }

        fn run(&self, overrides: &SettingsOverrides) -> CulledShoot {
            let models = Models::open(self.models_dir.path(), &[]);
            let opts = PipelineOptions {
                data_dir: self.data.clone(),
                threads: 2,
            };
            let defaults = read_settings_file(&self.data).unwrap();
            run_pipeline(
                &self.photos,
                &opts,
                overrides,
                &defaults,
                &self.env,
                &models,
                &NoProgress,
                &CancelToken::new(),
            )
            .unwrap()
        }
    }

    #[test]
    fn the_pipeline_culls_records_settings_and_takes_decisions() {
        let shoot = Shoot::new();
        let clock = FixedClock("2026-01-02T00:00:00.000Z".parse::<Timestamp>().unwrap());
        let mut first = shoot.run(&SettingsOverrides::default());
        assert_eq!(first.frames.len(), 4);
        assert!(first.frames.iter().all(|f| f.auto.is_some()));
        let doc = first.document();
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
                "settings",
                "settings_hash",
                "faces_checked",
                "grouping",
                "frames",
                "groups",
                "scenes",
                "errors",
                "summary"
            ]
        );
        assert_eq!(doc["settings_hash"], "689dbfbc94876b60");
        assert_eq!(doc["faces_checked"], false);
        assert_eq!(doc["grouping"], "hash_only");
        let frame_keys: Vec<&str> = doc["frames"][0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            frame_keys,
            [
                "index",
                "frame_id",
                "path",
                "group",
                "scene",
                "components",
                "composite",
                "auto",
                "decision"
            ]
        );
        assert_eq!(doc["summary"]["frames"], 4);
        assert_eq!(doc["summary"]["user_decisions"], 0);
        assert_eq!(
            stored_cull::load(&ShootCache::open(&shoot.data, &first.shoot_id, &shoot.env).unwrap())
                .unwrap()
                .len(),
            4
        );

        // The first run records its settings once; the same settings again record nothing.
        assert!(first.record_settings(&clock).unwrap());
        let mut again = shoot.run(&SettingsOverrides::default());
        assert!(!again.record_settings(&clock).unwrap());
        assert_eq!(again.document(), doc);
        let mut other = shoot.run(&SettingsOverrides {
            keep_percent: Some(10),
            ..SettingsOverrides::default()
        });
        assert!(other.record_settings(&clock).unwrap());
        // The journal's settings are now used without the flag.
        let later = shoot.run(&SettingsOverrides::default());
        assert_eq!(later.settings.keep_percent, 10);

        // A user decision wins, survives a rerun and is undone and redone.
        let mut s = shoot.run(&SettingsOverrides::default());
        let frames = s.resolve_frames(&["3".into(), "3".into()]).unwrap();
        assert_eq!(frames, [3]);
        let id = s.frames[0].frame_id.0.clone();
        assert_eq!(s.resolve_frames(std::slice::from_ref(&id)).unwrap(), [0]);
        for bad in ["4", "x", "-1", "", "0123456789abcdef0123456789abcdef"] {
            assert_eq!(
                s.resolve_frames(&[bad.to_string()])
                    .unwrap_err()
                    .to_string(),
                format!("no frame {bad} in this shoot")
            );
        }
        let auto = s.auto_flag(3);
        let wanted = if auto == Flag::Pick {
            Flag::Reject
        } else {
            Flag::Pick
        };
        assert_eq!(s.decide(&[3], Change::Flag(wanted), &clock).unwrap(), [3]);
        s.decide(&[3], Change::Stars(4), &clock).unwrap();
        let rerun = shoot.run(&SettingsOverrides::default());
        let d = rerun.decision(3);
        assert_eq!((d.flag, d.stars, d.source), (wanted, 4, Source::User));
        assert_eq!(rerun.summary().user_decisions, 1);
        let changed = rerun.decide_document(&[3]);
        assert_eq!(changed["schema"], DECIDE_SCHEMA);
        assert_eq!(changed["changed"][0]["decision"]["source"], "user");
        let mut s = rerun;
        assert_eq!(s.undo(&clock).unwrap(), [3]);
        assert_eq!(s.decision(3).stars, 0);
        assert_eq!(s.redo(&clock).unwrap(), [3]);
        assert_eq!(s.decision(3).stars, 4);
        s.decide(&[3], Change::Reset, &clock).unwrap();
        assert_eq!(s.decision(3).flag, auto);
        assert_eq!(s.decision(3).source, Source::Auto);
        s.decide(&[0, 3], Change::AcceptAuto, &clock).unwrap();
        assert_eq!(s.decision(0).source, Source::User);
        assert_eq!(s.decision(0).flag, s.auto_flag(0));
        s.decide(&[0], Change::Label(Some(Label::Blue)), &clock)
            .unwrap();
        assert_eq!(s.decision(0).label, Some(Label::Blue));
    }

    #[test]
    fn an_unanalysed_shoot_takes_decisions_and_a_run_takes_exact_settings() {
        let shoot = Shoot::new();
        let clock = FixedClock("2026-01-02T00:00:00.000Z".parse::<Timestamp>().unwrap());
        let opts = PipelineOptions {
            data_dir: shoot.data.clone(),
            threads: 2,
        };
        let cancel = CancelToken::new();
        let scanned = scan_folder(&shoot.photos, &opts, &shoot.env, &NoProgress, &cancel).unwrap();
        let mut scanned_only =
            CulledShoot::unanalysed(&scanned, &shoot.data, &CullSettings::default()).unwrap();
        assert!(!scanned_only.is_analysed());
        assert_eq!(scanned_only.frames.len(), 4);
        assert!(scanned_only.frames.iter().all(|f| f.auto.is_none()));
        assert_eq!(scanned_only.settings, CullSettings::default());
        scanned_only
            .decide(&[1], Change::Flag(Flag::Pick), &clock)
            .unwrap();
        assert_eq!(scanned_only.summary().pick, 1);
        assert_eq!(scanned_only.summary().none, 3);

        // Every field of the given settings is used, the grouping ones too.
        let exact = CullSettings {
            keep_percent: 10,
            burst_gap_s: 5.0,
            min_composite: -0.0,
            ..CullSettings::default()
        };
        let models = Models::open(shoot.models_dir.path(), &[]);
        let mut culled = cull_scanned(
            &scanned,
            &opts,
            RunSettings::Exactly(&exact),
            &shoot.env,
            &models,
            &NoProgress,
            &cancel,
        )
        .unwrap();
        assert!(culled.is_analysed());
        assert_eq!(culled.settings.burst_gap_s, 5.0);
        assert_eq!(culled.settings.keep_percent, 10);
        assert!(culled.settings.min_composite.is_sign_positive());
        assert_eq!(culled.decision(1).flag, Flag::Pick);
        assert!(culled.frames.iter().all(|f| f.auto.is_some()));

        // A decision the other holder writes after the run counts once the journal is read again.
        scanned_only.decide(&[2], Change::Stars(3), &clock).unwrap();
        assert_eq!(culled.decision(2).stars, 0);
        culled.reload_journal().unwrap();
        assert_eq!(culled.decision(2).stars, 3);
        // And the next write follows both.
        culled.decide(&[0], Change::Stars(1), &clock).unwrap();
        assert_eq!(culled.journal().replay().next_seq, 4);
    }

    #[test]
    fn deleting_the_cache_gives_the_same_document() {
        let shoot = Shoot::new();
        let mut first = shoot.run(&SettingsOverrides::default());
        first
            .record_settings(&FixedClock("2026-01-02T00:00:00.000Z".parse().unwrap()))
            .unwrap();
        let doc = first.document();
        std::fs::remove_dir_all(&shoot.data.cache).unwrap();
        std::fs::remove_file(shoot.data.index_path()).unwrap();
        let again = shoot.run(&SettingsOverrides::default());
        assert_eq!(
            serde_json::to_string(&again.document()).unwrap(),
            serde_json::to_string(&doc).unwrap()
        );
    }
}
