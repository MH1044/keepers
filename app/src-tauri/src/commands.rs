//! The app's commands (`docs/modules/06-culling-ui.md`, "Commands"). Each is a plain function
//! taking the app state, so tests call it without a window, and a `#[tauri::command]` of the same
//! name in [`handlers`] runs it off the main thread. They only marshal: what a page holds, what a
//! decision changes and what an error says are answered by `keepers_core::view`.

use keepers_core::env::CancelToken;
use keepers_core::export::{self, RealFs};
use keepers_core::progress::NoProgress;
use keepers_core::view;

pub use keepers_core::view::{
    ApiError, AppInfo, AutoView, ChangedFrame, Components, CullSettings, CullSummary, CullUpdate,
    DecisionChange, Exif, ExportConflict, ExportFileError, ExportOptions, ExportReport, ExportSkip,
    FaceBox, FileProblem, Filter, Flag, FrameDecision, FrameDetail, FrameRow, FramesPage,
    GroupDetail, JobDone, JobStarted, Label, Matched, ModelStatus, PlanDocument, ProgressEvent,
    Reason, RecentShoot, RejectAs, Selection, Settings, ShootOpened, ShootStatus, SidecarPlace,
    Source, Target, UndoReport,
};

use crate::state::{AppState, lock};

/// The version, the models, the accelerators and the folder to open at start.
pub fn app_info(state: &AppState) -> AppInfo {
    AppInfo {
        version: keepers_core::VERSION.to_string(),
        models: models_status(state),
        accelerators: vec!["cpu".to_string()],
        open_on_start: state
            .config()
            .open_on_start
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
    }
}

/// Scans a folder and opens it; with `analyse_on_open` the analysis job starts and its id is
/// returned. A folder already open whose analysis runs is answered with that job.
pub fn shoot_open(state: &AppState, path: &str) -> Result<ShootOpened, ApiError> {
    let root = view::absolute_folder(std::path::Path::new(path));
    let existing = state.slot_at(&root);
    if let Some(slot) = &existing {
        let shoot = lock(&slot.state);
        if let Some(job) = state.analysis_job(shoot.shoot_id()) {
            return Ok(shoot.opened(Matched::Existing, Some(job)));
        }
    }
    // A rescan of an open shoot waits for any run over its folder to finish.
    let pipeline = existing.as_ref().map(|slot| lock(&slot.pipeline));
    let (shoot, matched) = view::open_folder(state.view(), path)?;
    drop(pipeline);
    let shoot_id = shoot.shoot_id().to_string();
    let mut opened = shoot.opened(matched, None);
    state.insert_shoot(shoot)?;
    if state.config().analyse_on_open {
        opened.job_id = Some(match state.start_analysis(&shoot_id) {
            Ok(job) => job,
            Err(e) => state.analysis_job(&shoot_id).ok_or(e)?,
        });
    }
    Ok(opened)
}

/// The shoots of the index, most recently opened first.
pub fn shoot_recent(state: &AppState) -> Result<Vec<RecentShoot>, ApiError> {
    view::recent_shoots(&state.config().data)
}

/// Deletes a shoot's cache and index rows (the journal stays) and closes it if it is open; its
/// analysis, if one runs, is cancelled first.
pub fn shoot_forget(state: &AppState, shoot_id: &str) -> Result<(), ApiError> {
    // Closed first, so nothing new starts on it while its files go; put back if they cannot.
    let Some(slot) = state.remove_shoot(shoot_id) else {
        return view::forget_shoot(&state.config().data, shoot_id);
    };
    state.cancel_analysis(shoot_id);
    let forgotten = {
        let _pipeline = lock(&slot.pipeline);
        view::forget_shoot(&state.config().data, shoot_id)
    };
    if forgotten.is_err() {
        state.restore_shoot(shoot_id, slot);
    }
    forgotten
}

/// An open shoot's state, its running analysis included.
pub fn shoot_status(state: &AppState, shoot_id: &str) -> Result<ShootStatus, ApiError> {
    let slot = state.slot(shoot_id)?;
    let shoot = lock(&slot.state);
    Ok(shoot.status(state.analysis_job(shoot_id)))
}

/// Starts the analysis of an open shoot.
pub fn analysis_start(state: &AppState, shoot_id: &str) -> Result<JobStarted, ApiError> {
    state
        .start_analysis(shoot_id)
        .map(|job_id| JobStarted { job_id })
}

/// Asks a running job to stop.
pub fn job_cancel(state: &AppState, job_id: &str) -> Result<(), ApiError> {
    state.cancel_job(job_id)
}

/// One page of the grid.
pub fn frames_page(
    state: &AppState,
    shoot_id: &str,
    offset: u32,
    limit: u32,
    filter: &Filter,
    collapse_groups: bool,
    expand: &[String],
) -> Result<FramesPage, ApiError> {
    let slot = state.slot(shoot_id)?;
    let shoot = lock(&slot.state);
    shoot.page(offset, limit, filter, collapse_groups, expand)
}

/// Everything the loupe shows of one frame.
pub fn frame_detail(state: &AppState, shoot_id: &str, index: u32) -> Result<FrameDetail, ApiError> {
    let slot = state.slot(shoot_id)?;
    let shoot = lock(&slot.state);
    shoot.frame_detail(index)
}

/// A group and its members.
pub fn group_detail(
    state: &AppState,
    shoot_id: &str,
    group_id: &str,
) -> Result<GroupDetail, ApiError> {
    let slot = state.slot(shoot_id)?;
    let shoot = lock(&slot.state);
    shoot.group_detail(group_id)
}

/// Writes one decision for the named frames.
pub fn decision_set(
    state: &AppState,
    shoot_id: &str,
    frames: &[String],
    change: &DecisionChange,
) -> Result<Vec<ChangedFrame>, ApiError> {
    let slot = state.slot(shoot_id)?;
    let mut shoot = lock(&slot.state);
    shoot.decide(frames, change)
}

/// Undoes the latest decision.
pub fn decision_undo(state: &AppState, shoot_id: &str) -> Result<Vec<ChangedFrame>, ApiError> {
    let slot = state.slot(shoot_id)?;
    let mut shoot = lock(&slot.state);
    shoot.undo()
}

/// Redoes the most recently undone decision.
pub fn decision_redo(state: &AppState, shoot_id: &str) -> Result<Vec<ChangedFrame>, ApiError> {
    let slot = state.slot(shoot_id)?;
    let mut shoot = lock(&slot.state);
    shoot.redo()
}

/// The cull settings in use.
pub fn cull_get(state: &AppState, shoot_id: &str) -> Result<CullSettings, ApiError> {
    let slot = state.slot(shoot_id)?;
    let shoot = lock(&slot.state);
    Ok(shoot.cull_settings())
}

/// Culls again with these settings and records them; `not_ready` until an analysis finished
/// and while one runs.
pub fn cull_set(
    state: &AppState,
    shoot_id: &str,
    settings: &CullSettings,
) -> Result<CullUpdate, ApiError> {
    let slot = state.slot(shoot_id)?;
    if state.analysis_job(shoot_id).is_some() || !lock(&slot.state).is_analysed() {
        return Err(ApiError::not_ready());
    }
    view::check_cull_settings(settings)?;
    let _pipeline = lock(&slot.pipeline);
    let root = lock(&slot.state).root().to_path_buf();
    let analysis = view::recull(
        state.view(),
        &root,
        settings,
        &NoProgress,
        &CancelToken::new(),
    )?;
    lock(&slot.state).apply_cull(analysis)
}

/// Plans an export of an open shoot and keeps the plan as the shoot's latest; nothing is
/// written. `not_ready` until an analysis finished and while one runs, `invalid_argument` for
/// options that cannot be planned, then the plan's own refusals.
pub fn export_plan(
    state: &AppState,
    shoot_id: &str,
    options: &ExportOptions,
) -> Result<PlanDocument, ApiError> {
    let slot = state.slot(shoot_id)?;
    if state.analysis_job(shoot_id).is_some() || !lock(&slot.state).is_analysed() {
        return Err(ApiError::not_ready());
    }
    view::check_export_options(options)?;
    let source = lock(&slot.state).export_source();
    let plan =
        export::plan_export(&source, options, &RealFs).map_err(|e| ApiError::from_export(&e))?;
    let document = plan.document().clone();
    state.keep_plan(shoot_id, plan);
    Ok(document)
}

/// Runs a kept plan as a job; `plan_stale` (checked before the job starts) when its files
/// changed, `not_found` when no kept plan has this id.
pub fn export_run(state: &AppState, plan_id: &str) -> Result<JobStarted, ApiError> {
    let plan = state
        .kept_plan(plan_id)
        .ok_or_else(|| ApiError::not_found(format!("no export plan {plan_id}")))?;
    export::check_plan(&plan, &RealFs).map_err(|e| ApiError::from_export(&e))?;
    state.start_export(plan).map(|job_id| JobStarted { job_id })
}

/// Undoes an export.
pub fn export_undo(state: &AppState, export_id: &str) -> Result<UndoReport, ApiError> {
    export::undo_export(
        &state.config().data,
        export_id,
        &state.config().env,
        &RealFs,
    )
    .map_err(|e| ApiError::from_export(&e))
}

/// Every model of the registry with its state, in registry order.
pub fn models_status(state: &AppState) -> Vec<ModelStatus> {
    view::models_status(&state.config().models_dir)
}

/// Starts downloading the named models.
pub fn models_download(state: &AppState, ids: &[String]) -> Result<JobStarted, ApiError> {
    state
        .start_download(ids.to_vec())
        .map(|job_id| JobStarted { job_id })
}

/// `settings.json`, the defaults when it does not exist.
pub fn settings_get(state: &AppState) -> Result<Settings, ApiError> {
    view::settings_get(&state.config().data)
}

/// Checks and saves settings, keeping the keys of the file this build does not know.
pub fn settings_set(state: &AppState, settings: &Settings) -> Result<Settings, ApiError> {
    view::settings_set(&state.config().data, settings)
}

/// The commands the window invokes: each runs its plain function on a worker thread, with the
/// arguments named in snake_case as the spec lists them.
pub mod handlers {
    use tauri::State;

    use super::*;

    /// Runs `work` on the blocking pool, away from the main thread.
    async fn blocking<T: Send + 'static>(
        work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
    ) -> Result<T, ApiError> {
        tauri::async_runtime::spawn_blocking(work)
            .await
            .unwrap_or_else(|e| Err(ApiError::internal(format!("The command stopped: {e}"))))
    }

    #[tauri::command(rename_all = "snake_case")]
    pub fn app_info(state: State<'_, AppState>) -> AppInfo {
        super::app_info(&state)
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn shoot_open(
        state: State<'_, AppState>,
        path: String,
    ) -> Result<ShootOpened, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::shoot_open(&state, &path)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn shoot_recent(state: State<'_, AppState>) -> Result<Vec<RecentShoot>, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::shoot_recent(&state)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn shoot_forget(
        state: State<'_, AppState>,
        shoot_id: String,
    ) -> Result<(), ApiError> {
        let state = state.inner().clone();
        blocking(move || super::shoot_forget(&state, &shoot_id)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn shoot_status(
        state: State<'_, AppState>,
        shoot_id: String,
    ) -> Result<ShootStatus, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::shoot_status(&state, &shoot_id)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn analysis_start(
        state: State<'_, AppState>,
        shoot_id: String,
    ) -> Result<JobStarted, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::analysis_start(&state, &shoot_id)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn job_cancel(state: State<'_, AppState>, job_id: String) -> Result<(), ApiError> {
        let state = state.inner().clone();
        blocking(move || super::job_cancel(&state, &job_id)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    #[allow(clippy::too_many_arguments)]
    pub async fn frames_page(
        state: State<'_, AppState>,
        shoot_id: String,
        offset: u32,
        limit: u32,
        filter: Filter,
        collapse_groups: bool,
        expand: Vec<String>,
    ) -> Result<FramesPage, ApiError> {
        let state = state.inner().clone();
        blocking(move || {
            super::frames_page(
                &state,
                &shoot_id,
                offset,
                limit,
                &filter,
                collapse_groups,
                &expand,
            )
        })
        .await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn frame_detail(
        state: State<'_, AppState>,
        shoot_id: String,
        index: u32,
    ) -> Result<FrameDetail, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::frame_detail(&state, &shoot_id, index)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn group_detail(
        state: State<'_, AppState>,
        shoot_id: String,
        group_id: String,
    ) -> Result<GroupDetail, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::group_detail(&state, &shoot_id, &group_id)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn decision_set(
        state: State<'_, AppState>,
        shoot_id: String,
        frames: Vec<String>,
        change: DecisionChange,
    ) -> Result<Vec<ChangedFrame>, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::decision_set(&state, &shoot_id, &frames, &change)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn decision_undo(
        state: State<'_, AppState>,
        shoot_id: String,
    ) -> Result<Vec<ChangedFrame>, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::decision_undo(&state, &shoot_id)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn decision_redo(
        state: State<'_, AppState>,
        shoot_id: String,
    ) -> Result<Vec<ChangedFrame>, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::decision_redo(&state, &shoot_id)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn cull_get(
        state: State<'_, AppState>,
        shoot_id: String,
    ) -> Result<CullSettings, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::cull_get(&state, &shoot_id)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn cull_set(
        state: State<'_, AppState>,
        shoot_id: String,
        settings: CullSettings,
    ) -> Result<CullUpdate, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::cull_set(&state, &shoot_id, &settings)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn export_plan(
        state: State<'_, AppState>,
        shoot_id: String,
        options: ExportOptions,
    ) -> Result<PlanDocument, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::export_plan(&state, &shoot_id, &options)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn export_run(
        state: State<'_, AppState>,
        plan_id: String,
    ) -> Result<JobStarted, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::export_run(&state, &plan_id)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn export_undo(
        state: State<'_, AppState>,
        export_id: String,
    ) -> Result<UndoReport, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::export_undo(&state, &export_id)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub fn models_status(state: State<'_, AppState>) -> Vec<ModelStatus> {
        super::models_status(&state)
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn models_download(
        state: State<'_, AppState>,
        ids: Vec<String>,
    ) -> Result<JobStarted, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::models_download(&state, &ids)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn settings_get(state: State<'_, AppState>) -> Result<Settings, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::settings_get(&state)).await
    }

    #[tauri::command(rename_all = "snake_case")]
    pub async fn settings_set(
        state: State<'_, AppState>,
        settings: Settings,
    ) -> Result<Settings, ApiError> {
        let state = state.inner().clone();
        blocking(move || super::settings_set(&state, &settings)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AppConfig, RecordingSink};
    use std::sync::Arc;

    fn state(root: &std::path::Path) -> (AppState, Arc<RecordingSink>) {
        let sink = Arc::new(RecordingSink::default());
        let mut config = AppConfig::for_data_root(root);
        config.analyse_on_open = false;
        (AppState::new(config, sink.clone()), sink)
    }

    #[test]
    fn app_info_reports_the_version_and_every_model() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _) = state(dir.path());
        let info = app_info(&state);
        assert_eq!(info.version, keepers_core::VERSION);
        assert_eq!(info.accelerators, ["cpu"]);
        assert_eq!(info.open_on_start, None);
        assert!(!info.models.is_empty());
        assert!(info.models.iter().all(|m| !m.installed));
        let json = serde_json::to_value(&info).unwrap();
        let keys: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["version", "models", "accelerators", "open_on_start"]);
    }

    #[test]
    fn commands_on_a_shoot_that_is_not_open_say_so() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _) = state(dir.path());
        let id = "0123456789abcdef0123456789abcdef";
        let e = shoot_status(&state, id).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            (
                "shoot_not_open",
                "no open shoot 0123456789abcdef0123456789abcdef"
            )
        );
        assert_eq!(
            analysis_start(&state, id).unwrap_err().code,
            "shoot_not_open"
        );
        assert_eq!(
            frames_page(&state, id, 0, 10, &Filter::default(), false, &[])
                .unwrap_err()
                .code,
            "shoot_not_open"
        );
        assert_eq!(cull_get(&state, id).unwrap_err().code, "shoot_not_open");
        let e = job_cancel(&state, "job-9").unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("not_found", "no job job-9")
        );
        let e = shoot_forget(&state, id).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message),
            ("not_found", format!("no shoot {id}"))
        );
        let e = models_download(&state, &["nonesuch".into()]).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("invalid_argument", "unknown model nonesuch")
        );
    }

    #[test]
    fn an_opened_folder_is_analysed_by_its_job_culled_again_and_forgotten() {
        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/gen/basic");
        assert!(fixture.is_dir(), "generate the fixtures first");
        let dir = tempfile::tempdir().unwrap();
        let sink = Arc::new(RecordingSink::default());
        let state = AppState::new(AppConfig::for_data_root(dir.path()), sink.clone());
        let wait = std::time::Duration::from_secs(300);

        let opened = shoot_open(&state, fixture.to_str().unwrap()).unwrap();
        assert_eq!(opened.frame_count, 3);
        let id = opened.shoot_id.clone();
        let job = opened.job_id.clone().expect("the analysis starts on open");
        let done = sink.wait_job_done(&job, wait).unwrap();
        assert_eq!(
            done,
            serde_json::json!({"job_id": job, "ok": true, "error": null, "export": null})
        );
        let status = shoot_status(&state, &id).unwrap();
        assert!(status.analysed);
        assert_eq!(status.job_id, None);
        assert_eq!(status.faces.as_deref(), Some("models_missing"));
        assert_eq!(status.grouping.as_deref(), Some("hash_only"));
        // Each stage's first event starts at 0, and every event names the job.
        let progress: Vec<serde_json::Value> = sink
            .events()
            .into_iter()
            .filter(|(e, _)| e == crate::state::PROGRESS_EVENT)
            .map(|(_, p)| p)
            .collect();
        for stage in ["scan", "score", "group"] {
            let first = progress.iter().find(|p| p["stage"] == stage).unwrap();
            assert_eq!(first["done"], 0, "{stage}");
            assert_eq!(first["job_id"], job.as_str());
        }
        assert_eq!(job_cancel(&state, &job).unwrap_err().code, "not_found");

        // Opening it again keeps one state and analyses it again.
        let again = shoot_open(&state, fixture.to_str().unwrap()).unwrap();
        assert_eq!(
            (again.shoot_id.as_str(), again.matched),
            (id.as_str(), Matched::Existing)
        );
        let second = again.job_id.unwrap();
        assert_ne!(second, job);
        assert_eq!(sink.wait_job_done(&second, wait).unwrap()["ok"], true);

        let wanted = CullSettings {
            keep_percent: 80,
            ..cull_get(&state, &id).unwrap()
        };
        let update = cull_set(&state, &id, &wanted).unwrap();
        assert_eq!(update.settings, wanted);
        assert_eq!(cull_get(&state, &id).unwrap(), wanted);
        let bad = CullSettings {
            keep_percent: 0,
            ..wanted.clone()
        };
        assert_eq!(
            cull_set(&state, &id, &bad).unwrap_err().code,
            "invalid_argument"
        );

        let journal = dir.path().join("decisions").join(format!("{id}.jsonl"));
        let before = std::fs::read(&journal).unwrap();
        shoot_forget(&state, &id).unwrap();
        assert_eq!(
            shoot_status(&state, &id).unwrap_err().code,
            "shoot_not_open"
        );
        assert!(shoot_recent(&state).unwrap().is_empty());
        assert_eq!(std::fs::read(&journal).unwrap(), before);
    }

    #[test]
    fn the_cull_waits_for_an_analysis() {
        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/gen/basic");
        let dir = tempfile::tempdir().unwrap();
        let (state, _) = state(dir.path());
        let opened = shoot_open(&state, fixture.to_str().unwrap()).unwrap();
        assert_eq!(opened.job_id, None, "analyse_on_open is off");
        let settings = cull_get(&state, &opened.shoot_id).unwrap();
        let e = cull_set(&state, &opened.shoot_id, &settings).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("not_ready", "Available when analysis finishes.")
        );
    }

    #[test]
    fn a_download_without_a_connection_ends_offline() {
        let dir = tempfile::tempdir().unwrap();
        let (state, sink) = state(dir.path());
        let ids: Vec<String> = models_status(&state).into_iter().map(|m| m.id).collect();
        let job = models_download(&state, &ids).unwrap().job_id;
        let done = sink
            .wait_job_done(&job, std::time::Duration::from_secs(60))
            .unwrap();
        assert_eq!(done["ok"], false);
        assert_eq!(done["error"]["code"], "offline");
        assert_eq!(job_cancel(&state, &job).unwrap_err().code, "not_found");
        let progress: Vec<_> = sink
            .events()
            .into_iter()
            .filter(|(e, _)| e == crate::state::PROGRESS_EVENT)
            .collect();
        assert_eq!(progress[0].1["stage"], "download");
        assert_eq!(progress[0].1["done"], 0);
        assert_eq!(progress[0].1["job_id"], job.as_str());
    }

    #[test]
    fn an_export_is_planned_after_analysis_run_as_a_job_and_undone() {
        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/gen/basic");
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("basic");
        std::fs::create_dir_all(&folder).unwrap();
        for entry in std::fs::read_dir(&fixture).unwrap() {
            let entry = entry.unwrap();
            if entry.path().extension().is_some_and(|e| e == "jpg") {
                std::fs::copy(entry.path(), folder.join(entry.file_name())).unwrap();
            }
        }
        let (state, sink) = state(&dir.path().join("data"));
        let wait = std::time::Duration::from_secs(300);
        let opened = shoot_open(&state, folder.to_str().unwrap()).unwrap();
        let id = opened.shoot_id.clone();
        let all = ExportOptions {
            target: Target::CaptureOne,
            selection: Selection::All,
            ..ExportOptions::default()
        };
        let e = export_plan(&state, &id, &all).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("not_ready", "Available when analysis finishes.")
        );
        let job = analysis_start(&state, &id).unwrap().job_id;
        assert_eq!(sink.wait_job_done(&job, wait).unwrap()["ok"], true);

        let both = ExportOptions {
            copy_to: Some(dir.path().join("a")),
            move_to: Some(dir.path().join("b")),
            ..all.clone()
        };
        assert_eq!(
            export_plan(&state, &id, &both).unwrap_err().code,
            "invalid_argument"
        );
        let inside = ExportOptions {
            copy_to: Some(folder.join("out")),
            ..all.clone()
        };
        assert_eq!(
            export_plan(&state, &id, &inside).unwrap_err().code,
            "destination_inside_source"
        );
        assert_eq!(
            export_run(&state, "0123456789abcdef").unwrap_err().code,
            "not_found"
        );

        let plan = export_plan(&state, &id, &all).unwrap();
        assert_eq!(plan.frames, 3);
        assert_eq!(plan.sidecars_new, 3);
        let job = export_run(&state, &plan.plan_id).unwrap().job_id;
        let done = sink.wait_job_done(&job, wait).unwrap();
        assert_eq!(done["ok"], true, "{done}");
        assert_eq!(done["error"], serde_json::Value::Null);
        assert_eq!(done["export"]["written"], 3);
        let export_id = done["export"]["export_id"].as_str().unwrap().to_string();
        // The plan ran: its sidecars now exist, so it is stale.
        assert_eq!(
            export_run(&state, &plan.plan_id).unwrap_err().code,
            "plan_stale"
        );

        let undone = export_undo(&state, &export_id).unwrap();
        assert_eq!(undone.removed, 3);
        assert_eq!(
            export_undo(&state, &export_id).unwrap_err().code,
            "already_undone"
        );
        assert_eq!(
            export_undo(&state, "nope-0001").unwrap_err().code,
            "not_found"
        );
    }

    #[test]
    fn settings_keep_unknown_keys_and_refuse_too_many_threads() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _) = state(dir.path());
        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"second_opinion":{"enabled":false},"threads":0}"#,
        )
        .unwrap();
        let mut s = settings_get(&state).unwrap();
        s.threads = 65;
        let e = settings_set(&state, &s).unwrap_err();
        assert_eq!(
            (e.code.as_str(), e.message.as_str()),
            ("invalid_argument", "threads must be between 0 and 64")
        );
        s.threads = 3;
        assert_eq!(settings_set(&state, &s).unwrap().threads, 3);
        let text = std::fs::read_to_string(dir.path().join("settings.json")).unwrap();
        assert!(text.contains("second_opinion"));
    }
}
