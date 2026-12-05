//! The app's state: its configuration, the open shoots, the latest export plan of each shoot,
//! the running jobs and where events go.
//!
//! Each open shoot has two locks. `state` guards the shoot itself and is held only for quick
//! work (a page, a decision, taking over an analysis). `pipeline` is held while the pipeline
//! runs over the shoot's folder (an analysis, a new cull, a rescan), so two runs never write the
//! same cache at once. Locks are taken in the order shoot list, `pipeline`, `state`; the job
//! list is never held while another lock is taken.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keepers_core::env::{CancelToken, Env};
use keepers_core::export::{self, ExportPlan, RealFs};
use keepers_core::models::{self, HttpError, HttpGet, HttpResponse, UreqHttp};
use keepers_core::paths::{DataDir, Platform, resolve_data_dir, resolve_models_dir};
use keepers_core::progress;
use keepers_core::view::{
    self, ApiError, ExportReport, FrameImages, JobDone, OpenShoot, ProgressEvent, ViewConfig,
};
use serde_json::Value;

/// The event a job reports progress with: `{job_id, stage, done, total}`.
pub const PROGRESS_EVENT: &str = "keepers://progress";
/// The event a job ends with: `{job_id, ok, error, export}`.
pub const JOB_DONE_EVENT: &str = "keepers://job-done";
/// The clock of [`AppConfig::for_data_root`].
const FIXED_CLOCK: &str = "2026-01-01T00:00:00.000Z";

/// Locks a mutex; a worker that panicked while holding it leaves the value usable.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where events go: the window in the app, a recording in tests.
pub trait EventSink: Send + Sync {
    fn emit(&self, event: &str, payload: Value);
}

/// Records every event, for tests.
#[derive(Default)]
pub struct RecordingSink {
    events: Mutex<Vec<(String, Value)>>,
    arrived: Condvar,
}

impl EventSink for RecordingSink {
    fn emit(&self, event: &str, payload: Value) {
        lock(&self.events).push((event.to_string(), payload));
        self.arrived.notify_all();
    }
}

impl RecordingSink {
    /// Every event so far, in order.
    pub fn events(&self) -> Vec<(String, Value)> {
        lock(&self.events).clone()
    }

    /// The `keepers://job-done` payload of `job_id`, waiting up to `timeout` for it.
    pub fn wait_job_done(&self, job_id: &str, timeout: Duration) -> Option<Value> {
        let deadline = Instant::now() + timeout;
        let mut events = lock(&self.events);
        loop {
            if let Some((_, payload)) = events
                .iter()
                .find(|(event, payload)| event == JOB_DONE_EVENT && payload["job_id"] == job_id)
            {
                return Some(payload.clone());
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            events = self
                .arrived
                .wait_timeout(events, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// An HTTP client that is never connected: no test reaches the network.
struct Offline;

impl HttpGet for Offline {
    fn get(&self, _url: &str, _offset: u64) -> Result<HttpResponse, HttpError> {
        Err(HttpError::Offline)
    }
}

/// How the app runs.
pub struct AppConfig {
    /// The data and cache roots.
    pub data: DataDir,
    /// The models folder.
    pub models_dir: PathBuf,
    /// Where the ONNX Runtime library is looked for.
    pub runtime_candidates: Vec<PathBuf>,
    /// The clock and the reader of originals.
    pub env: Env,
    /// The client model downloads use.
    pub http: Arc<dyn HttpGet>,
    /// Worker threads for the analysis (0: one per logical CPU).
    pub threads: usize,
    /// `shoot_open` starts the analysis job.
    pub analyse_on_open: bool,
    /// A folder the window opens at start (`KEEPERS_E2E_OPEN`, debug builds only).
    pub open_on_start: Option<PathBuf>,
}

impl AppConfig {
    /// Data at `root`, cache at `root/cache`, models at `root/models`, no runtime candidates, a
    /// fixed clock, an HTTP client that answers every request with `Offline`, 2 threads,
    /// `analyse_on_open: true`, nothing opened on start.
    pub fn for_data_root(root: &Path) -> AppConfig {
        AppConfig {
            data: DataDir::under(root),
            models_dir: root.join("models"),
            runtime_candidates: Vec::new(),
            env: Env::fixed(FIXED_CLOCK.parse().expect("a valid timestamp")),
            http: Arc::new(Offline),
            threads: 2,
            analyse_on_open: true,
            open_on_start: None,
        }
    }

    /// The app as started by a person: the data folder from `KEEPERS_DATA_DIR`, else the
    /// platform's; the models from `KEEPERS_MODELS_DIR`, else the data folder's `models`; the
    /// runtime where the CLI looks for it; the threads of `settings.json` (0: automatic); the
    /// real clock and HTTP client. `KEEPERS_E2E_OPEN` is read by debug builds only.
    pub fn from_environment() -> Result<AppConfig, String> {
        let env_var = |name: &str| std::env::var_os(name);
        let platform = Platform::current();
        let data = resolve_data_dir(None, &env_var, platform).map_err(|doc| doc.message)?;
        let models_dir = resolve_models_dir(None, &env_var, platform).map_err(|doc| doc.message)?;
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        let runtime_candidates =
            models::runtime_candidates(&env_var, &models_dir, exe_dir.as_deref());
        let threads = keepers_core::settings::read(&data)
            .map(|s| s.threads as usize)
            .unwrap_or(0);
        let open_on_start = if cfg!(debug_assertions) {
            env_var("KEEPERS_E2E_OPEN")
                .filter(|v: &OsString| !v.is_empty())
                .map(|v| {
                    let path = PathBuf::from(v);
                    std::path::absolute(&path).unwrap_or(path)
                })
        } else {
            None
        };
        Ok(AppConfig {
            data,
            models_dir,
            runtime_candidates,
            env: Env::system(),
            http: Arc::new(UreqHttp::new()),
            threads,
            analyse_on_open: true,
            open_on_start,
        })
    }
}

/// One open shoot and its two locks.
pub(crate) struct ShootSlot {
    pub(crate) pipeline: Mutex<()>,
    pub(crate) state: Mutex<OpenShoot>,
}

/// What a running job is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum JobKind {
    /// The analysis of the open shoot with this id.
    Analysis(String),
    /// A model download.
    Download,
    /// An export of the open shoot with this id.
    Export(String),
}

/// How a job ended: its result and, for an export, its report.
pub(crate) struct JobEnd {
    result: Result<(), ApiError>,
    export: Option<ExportReport>,
}

impl From<Result<(), ApiError>> for JobEnd {
    fn from(result: Result<(), ApiError>) -> JobEnd {
        JobEnd {
            result,
            export: None,
        }
    }
}

struct Job {
    kind: JobKind,
    cancel: CancelToken,
}

struct Inner {
    config: AppConfig,
    view: ViewConfig,
    events: Arc<dyn EventSink>,
    shoots: Mutex<BTreeMap<String, Arc<ShootSlot>>>,
    /// The latest export plan of each shoot, by shoot id.
    plans: Mutex<BTreeMap<String, ExportPlan>>,
    jobs: Mutex<BTreeMap<String, Job>>,
    next_job: AtomicU64,
}

/// The app's state. Clones share it, so worker threads hold one.
#[derive(Clone)]
pub struct AppState {
    inner: Arc<Inner>,
}

impl AppState {
    pub fn new(config: AppConfig, events: Arc<dyn EventSink>) -> AppState {
        let view = ViewConfig {
            data: config.data.clone(),
            models_dir: config.models_dir.clone(),
            runtime_candidates: config.runtime_candidates.clone(),
            env: config.env.clone(),
            threads: config.threads,
        };
        AppState {
            inner: Arc::new(Inner {
                config,
                view,
                events,
                shoots: Mutex::new(BTreeMap::new()),
                plans: Mutex::new(BTreeMap::new()),
                jobs: Mutex::new(BTreeMap::new()),
                next_job: AtomicU64::new(1),
            }),
        }
    }

    pub(crate) fn config(&self) -> &AppConfig {
        &self.inner.config
    }

    pub(crate) fn view(&self) -> &ViewConfig {
        &self.inner.view
    }

    fn emit(&self, event: &str, payload: impl serde::Serialize) {
        let value = serde_json::to_value(payload).expect("an event payload serialises");
        self.inner.events.emit(event, value);
    }

    /// The open shoot with this id.
    pub(crate) fn slot(&self, shoot_id: &str) -> Result<Arc<ShootSlot>, ApiError> {
        lock(&self.inner.shoots)
            .get(shoot_id)
            .cloned()
            .ok_or_else(|| ApiError::shoot_not_open(shoot_id))
    }

    /// The open shoot last opened from this folder, if any.
    pub(crate) fn slot_at(&self, root: &Path) -> Option<Arc<ShootSlot>> {
        let slots: Vec<Arc<ShootSlot>> = lock(&self.inner.shoots).values().cloned().collect();
        slots.into_iter().find(|s| lock(&s.state).root() == root)
    }

    /// Keeps one state per shoot: an open shoot of the same id takes the new state.
    pub(crate) fn insert_shoot(&self, mut shoot: OpenShoot) -> Result<(), ApiError> {
        let id = shoot.shoot_id().to_string();
        let mut shoots = lock(&self.inner.shoots);
        match shoots.get(&id).cloned() {
            Some(slot) => {
                // The shoot list is let go before the shoot is waited for.
                drop(shoots);
                let mut current = lock(&slot.state);
                // A decision taken on the state being replaced while this one was built is on
                // disk but not in this one yet.
                shoot.reload_journal()?;
                *current = shoot;
            }
            None => {
                shoots.insert(
                    id,
                    Arc::new(ShootSlot {
                        pipeline: Mutex::new(()),
                        state: Mutex::new(shoot),
                    }),
                );
            }
        }
        Ok(())
    }

    /// Closes a shoot, returning it so it can be put back.
    pub(crate) fn remove_shoot(&self, shoot_id: &str) -> Option<Arc<ShootSlot>> {
        lock(&self.inner.shoots).remove(shoot_id)
    }

    /// Puts a closed shoot back, unless the same shoot was opened again meanwhile.
    pub(crate) fn restore_shoot(&self, shoot_id: &str, slot: Arc<ShootSlot>) {
        lock(&self.inner.shoots)
            .entry(shoot_id.to_string())
            .or_insert(slot);
    }

    /// What serving one frame's images needs, when its shoot is open and has the frame.
    pub(crate) fn frame_images(&self, shoot_id: &str, frame_id: &str) -> Option<FrameImages> {
        let slot = lock(&self.inner.shoots).get(shoot_id).cloned()?;
        lock(&slot.state).frame_images(frame_id)
    }

    /// The analysis of this shoot that is running, if any.
    pub(crate) fn analysis_job(&self, shoot_id: &str) -> Option<String> {
        let wanted = JobKind::Analysis(shoot_id.to_string());
        lock(&self.inner.jobs)
            .iter()
            .find(|(_, job)| job.kind == wanted)
            .map(|(id, _)| id.clone())
    }

    /// Registers a job unless one of the same kind runs (`job_running`).
    fn register(&self, kind: JobKind) -> Result<(String, CancelToken), ApiError> {
        let mut jobs = lock(&self.inner.jobs);
        if jobs.values().any(|job| job.kind == kind) {
            return Err(ApiError::job_running());
        }
        let id = format!("job-{}", self.inner.next_job.fetch_add(1, Ordering::SeqCst));
        let cancel = CancelToken::new();
        jobs.insert(
            id.clone(),
            Job {
                kind,
                cancel: cancel.clone(),
            },
        );
        Ok((id, cancel))
    }

    /// Runs `work` on a worker thread as job `job_id`: its progress goes out as
    /// `keepers://progress`, and when it ends the job is taken off the list before
    /// `keepers://job-done` says how it went (with the report of an export).
    fn spawn(
        &self,
        job_id: String,
        work: impl FnOnce(&dyn progress::Progress) -> JobEnd + Send + 'static,
    ) -> Result<(), ApiError> {
        let state = self.clone();
        let id = job_id.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("keepers-{job_id}"))
            .spawn(move || {
                let report = |event: &progress::ProgressEvent| {
                    if let Some(p) = ProgressEvent::of(&id, event) {
                        state.emit(PROGRESS_EVENT, p);
                    }
                };
                let end = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&report)))
                    .unwrap_or_else(|_| {
                        JobEnd::from(Err(ApiError::internal("The job stopped unexpectedly.")))
                    });
                lock(&state.inner.jobs).remove(&id);
                state.emit(
                    JOB_DONE_EVENT,
                    JobDone::of(&id, &end.result).with_export(end.export),
                );
            });
        spawned.map(drop).map_err(|e| {
            lock(&self.inner.jobs).remove(&job_id);
            ApiError::internal(format!("The job could not start: {e}"))
        })
    }

    /// Starts the analysis of an open shoot: the pipeline over its folder, then the result
    /// replaces the shoot's state (keeping decisions taken meanwhile).
    pub(crate) fn start_analysis(&self, shoot_id: &str) -> Result<String, ApiError> {
        let slot = self.slot(shoot_id)?;
        let (job_id, cancel) = self.register(JobKind::Analysis(shoot_id.to_string()))?;
        let view = self.view().clone();
        self.spawn(job_id.clone(), move |progress| {
            let _pipeline = lock(&slot.pipeline);
            let root = lock(&slot.state).root().to_path_buf();
            let finished = view::analyse(&view, &root, progress, &cancel)
                .and_then(|analysis| lock(&slot.state).finish_analysis(analysis));
            JobEnd::from(finished)
        })?;
        Ok(job_id)
    }

    /// Starts downloading the named models.
    pub(crate) fn start_download(&self, ids: Vec<String>) -> Result<String, ApiError> {
        view::check_model_ids(&ids)?;
        let (job_id, cancel) = self.register(JobKind::Download)?;
        let models_dir = self.config().models_dir.clone();
        let http = self.config().http.clone();
        self.spawn(job_id.clone(), move |progress| {
            JobEnd::from(view::download_models(
                &models_dir,
                &ids,
                http.as_ref(),
                progress,
                &cancel,
            ))
        })?;
        Ok(job_id)
    }

    /// Keeps a shoot's latest export plan, replacing the one before.
    pub(crate) fn keep_plan(&self, shoot_id: &str, plan: ExportPlan) {
        lock(&self.inner.plans).insert(shoot_id.to_string(), plan);
    }

    /// The kept plan with this id, of any shoot.
    pub(crate) fn kept_plan(&self, plan_id: &str) -> Option<ExportPlan> {
        lock(&self.inner.plans)
            .values()
            .find(|plan| plan.document().plan_id == plan_id)
            .cloned()
    }

    /// Starts running an export plan (already checked to be current); one export of a shoot at
    /// a time. The job ends with the report; a cancelled run ends `cancelled` with the report of
    /// what was done, so it can be undone.
    pub(crate) fn start_export(&self, plan: ExportPlan) -> Result<String, ApiError> {
        let (job_id, cancel) = self.register(JobKind::Export(plan.shoot_id().0.clone()))?;
        let data = self.config().data.clone();
        let env = self.config().env.clone();
        self.spawn(job_id.clone(), move |progress| {
            match export::run_export(&plan, &data, &env, &RealFs, progress, &cancel) {
                Ok(report) => JobEnd {
                    result: if report.cancelled {
                        Err(ApiError::new("cancelled", "The export was cancelled."))
                    } else {
                        Ok(())
                    },
                    export: Some(report),
                },
                Err(e) => JobEnd::from(Err(ApiError::from_export(&e))),
            }
        })?;
        Ok(job_id)
    }

    /// Asks a running job to stop; it ends with `cancelled`.
    pub(crate) fn cancel_job(&self, job_id: &str) -> Result<(), ApiError> {
        match lock(&self.inner.jobs).get(job_id) {
            Some(job) => {
                job.cancel.cancel();
                Ok(())
            }
            None => Err(ApiError::no_job(job_id)),
        }
    }

    /// Asks the analysis of a shoot to stop, if one runs.
    pub(crate) fn cancel_analysis(&self, shoot_id: &str) {
        if let Some(id) = self.analysis_job(shoot_id) {
            let _ = self.cancel_job(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands;
    use serde_json::json;
    use std::sync::mpsc;

    fn basic() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/gen/basic")
    }

    fn quiet(root: &Path) -> (AppState, Arc<RecordingSink>) {
        let sink = Arc::new(RecordingSink::default());
        let mut config = AppConfig::for_data_root(root);
        config.analyse_on_open = false;
        (AppState::new(config, sink.clone()), sink)
    }

    #[test]
    fn a_job_that_panics_ends_internal_and_leaves_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let (state, sink) = quiet(dir.path());
        let (job, _cancel) = state.register(JobKind::Download).unwrap();
        state
            .spawn(job.clone(), |_: &dyn progress::Progress| -> JobEnd {
                panic!("a fault in the job")
            })
            .unwrap();
        let done = sink.wait_job_done(&job, Duration::from_secs(60)).unwrap();
        assert_eq!(
            done,
            json!({"job_id": job, "ok": false,
                   "error": {"code": "internal", "message": "The job stopped unexpectedly."},
                   "export": null})
        );
        assert_eq!(state.cancel_job(&job).unwrap_err().code, "not_found");
        assert!(
            state.register(JobKind::Download).is_ok(),
            "the list is free"
        );
    }

    /// Answers once the test lets it, so a download is surely still running meanwhile.
    struct Held(Mutex<mpsc::Receiver<()>>);

    impl HttpGet for Held {
        fn get(&self, _url: &str, _offset: u64) -> Result<HttpResponse, HttpError> {
            let _ = lock(&self.0).recv();
            Err(HttpError::Offline)
        }
    }

    #[test]
    fn one_download_runs_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let sink = Arc::new(RecordingSink::default());
        let (release, held) = mpsc::channel();
        let mut config = AppConfig::for_data_root(dir.path());
        config.http = Arc::new(Held(Mutex::new(held)));
        let state = AppState::new(config, sink.clone());
        let ids: Vec<String> = commands::models_status(&state)
            .into_iter()
            .map(|m| m.id)
            .take(1)
            .collect();
        let job = commands::models_download(&state, &ids).unwrap().job_id;
        let e = commands::models_download(&state, &ids).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("job_running", "That is already running.")
        );
        release.send(()).unwrap();
        let done = sink.wait_job_done(&job, Duration::from_secs(60)).unwrap();
        assert_eq!(done["error"]["code"], "offline");
    }

    #[test]
    fn a_state_that_replaces_another_reads_the_decisions_taken_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _) = quiet(dir.path());
        let folder = basic();
        let opened = commands::shoot_open(&state, folder.to_str().unwrap()).unwrap();
        // Built from a rescan before the decision below, as a second open builds it.
        let (rebuilt, _) = view::open_folder(state.view(), folder.to_str().unwrap()).unwrap();
        let page = commands::frames_page(
            &state,
            &opened.shoot_id,
            0,
            10,
            &commands::Filter::default(),
            false,
            &[],
        )
        .unwrap();
        let stars: commands::DecisionChange = serde_json::from_value(json!({"stars": 3})).unwrap();
        commands::decision_set(
            &state,
            &opened.shoot_id,
            std::slice::from_ref(&page.rows[0].frame_id),
            &stars,
        )
        .unwrap();
        state.insert_shoot(rebuilt).unwrap();
        let detail = commands::frame_detail(&state, &opened.shoot_id, 0).unwrap();
        assert_eq!(detail.decision.stars, 3);
    }

    #[test]
    fn a_shoot_that_cannot_be_forgotten_stays_open() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _) = quiet(dir.path());
        // Only a broken file: a shoot without frames, which the index never records.
        let folder = dir.path().join("broken");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("x.jpg"), b"not a photo").unwrap();
        let opened = commands::shoot_open(&state, folder.to_str().unwrap()).unwrap();
        assert_eq!(opened.frame_count, 0);
        let e = commands::shoot_forget(&state, &opened.shoot_id).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message),
            ("not_found", format!("no shoot {}", opened.shoot_id))
        );
        let status = commands::shoot_status(&state, &opened.shoot_id).unwrap();
        assert_eq!(status.errors.len(), 1);
    }
}
