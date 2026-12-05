//! `keepers faces <dir>`: scans the folder exactly as `keepers scan` does, then finds the faces of
//! every frame and judges their eyes, and prints the `keepers.faces/1` document
//! (`docs/modules/03-faces-and-eyes.md`). Without the face models or the ONNX Runtime library
//! every frame is reported unchecked, one line on stderr says why, and the exit code is 0.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Args;
use keepers_core::env::{Env, FsReader};
use keepers_core::error::{ErrorDocument, ExitCode};
use keepers_core::faces::{self, FacesError, FacesOptions, FacesSummary};
use keepers_core::ingest::{self, ScanOptions, ShootCache};
use keepers_core::models::{FacesAvailability, Models, runtime_library_name};
use keepers_core::progress::Progress;

use super::models::resolve_models_dir;
use super::scan::{
    self, Context, Jsonl, Platform, ProgressFormat, Quiet, resolve_data_dir, scan_error,
};

#[derive(Args, Debug)]
pub struct FacesArgs {
    /// The folder or memory card to check
    pub dir: PathBuf,

    /// Keep Keepers' data here (default: KEEPERS_DATA_DIR, then the platform's data folder)
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,

    /// Report progress on stderr; `jsonl` prints one JSON object per line
    #[arg(long, value_enum, value_name = "FORMAT")]
    pub progress: Option<ProgressFormat>,

    /// Worker threads (0: one per logical CPU)
    #[arg(long, value_name = "N", default_value_t = 0)]
    pub threads: usize,
}

/// Where the ONNX Runtime library is looked for, in order: `ORT_DYLIB_PATH`, the models folder's
/// `onnxruntime/`, and next to the executable.
pub fn runtime_candidates(
    env_var: &dyn Fn(&str) -> Option<OsString>,
    models_dir: &Path,
    exe_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let name = runtime_library_name();
    let mut out = Vec::new();
    if let Some(path) = env_var("ORT_DYLIB_PATH").filter(|v| !v.is_empty()) {
        out.push(PathBuf::from(path));
    }
    out.push(models_dir.join("onnxruntime").join(name));
    if let Some(dir) = exe_dir {
        out.push(dir.join(name));
    }
    out
}

/// The document printed when Ctrl-C cancelled the face checks (a cancelled scan prints the
/// scan's).
pub fn cancelled() -> ErrorDocument {
    ErrorDocument::new("cancelled", "Face and eye checks were cancelled.")
}

/// The error document and exit code for face checks that stopped.
pub fn faces_error(err: &FacesError) -> (ExitCode, ErrorDocument) {
    match err {
        FacesError::Cache(_) => (ExitCode::Usage, ErrorDocument::new("io", err.to_string())),
        FacesError::Unavailable(a) => (
            ExitCode::SetupNeeded,
            ErrorDocument::new(a.reason().unwrap_or("unavailable"), err.to_string()),
        ),
        FacesError::Model(_) => (
            ExitCode::Internal,
            ErrorDocument::new("model_failed", err.to_string()),
        ),
    }
}

/// The line printed without `--json`: `C of F frames checked for faces, R recomputed; E errors.`
pub fn summary_line(doc: &serde_json::Value) -> String {
    let count = |key: &str| doc["summary"][key].as_u64().unwrap_or(0);
    let frames = count("frames");
    let errors = doc["errors"].as_array().map_or(0, Vec::len);
    format!(
        "{} of {} {} checked for faces, {} recomputed; {} {}.\n",
        count("checked"),
        frames,
        if frames == 1 { "frame" } else { "frames" },
        count("recomputed"),
        errors,
        if errors == 1 { "error" } else { "errors" },
    )
}

/// Scans, checks the faces and builds the document.
fn scan_and_check(
    args: &FacesArgs,
    opts: &ScanOptions,
    env: &Env,
    models: &Models,
    progress: &dyn Progress,
    ctx: &Context<'_>,
) -> Result<(serde_json::Value, FacesAvailability), (ExitCode, ErrorDocument)> {
    let scanned = ingest::scan(&args.dir, opts, env, progress, &ctx.cancel)
        .map_err(|e| scan_error(&args.dir, &e))?;
    if scanned.cancelled {
        return Err((ExitCode::Cancelled, scan::cancelled()));
    }
    let summary = if scanned.frames.is_empty() {
        // Nothing to check: no cache is opened, and the document lists the scan's errors.
        FacesSummary::empty(models.faces_availability())
    } else {
        let fail = |e: FacesError| faces_error(&e);
        let cache = ShootCache::open(&opts.data_dir, &scanned.shoot_id, env)
            .map_err(|e| fail(FacesError::Cache(e)))?;
        let faces_opts = FacesOptions {
            threads: args.threads,
        };
        let summary = faces::faces_shoot_with(&cache, models, &faces_opts, progress, &ctx.cancel)
            .map_err(fail)?;
        if summary.cancelled {
            return Err((ExitCode::Cancelled, cancelled()));
        }
        summary
    };
    let availability = summary.availability.clone();
    Ok((faces::faces_document(&scanned, &summary), availability))
}

/// Runs the command. `Ok` carries the exit code and what to print on stdout; when the checks are
/// off, their one-line reason goes to stderr.
pub fn run(
    args: &FacesArgs,
    json: bool,
    ctx: &Context<'_>,
) -> Result<(ExitCode, String), (ExitCode, ErrorDocument)> {
    let platform = Platform::current();
    let data_dir = resolve_data_dir(args.data_dir.as_deref(), ctx.env_var, platform)
        .map_err(|doc| (ExitCode::Usage, doc))?;
    let models_dir = resolve_models_dir(args.data_dir.as_deref(), ctx.env_var, platform)
        .map_err(|doc| (ExitCode::Usage, doc))?;
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let candidates = runtime_candidates(ctx.env_var, &models_dir, exe_dir.as_deref());
    let models = Models::open(&models_dir, &candidates);
    let env = Env {
        clock: ctx.clock.clone(),
        reader: Arc::new(FsReader),
    };
    let opts = ScanOptions {
        data_dir,
        threads: args.threads,
    };
    let jsonl = Jsonl(ctx.progress_line);
    let progress: &dyn Progress = match args.progress {
        Some(ProgressFormat::Jsonl) => &jsonl,
        None => &Quiet,
    };
    let go = || scan_and_check(args, &opts, &env, &models, progress, ctx);
    // Logging is best effort, as for the scan.
    let (doc, availability) = match keepers_core::logging::file_dispatch(&opts.data_dir) {
        Ok(dispatch) => tracing::dispatcher::with_default(&dispatch, go),
        Err(_) => go(),
    }?;
    if let Some(message) = availability.message() {
        (ctx.progress_line)(&message);
    }
    let text = if json {
        format!(
            "{}\n",
            serde_json::to_string(&doc).expect("a faces document serialises")
        )
    } else {
        summary_line(&doc)
    };
    Ok((ExitCode::Ok, text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use keepers_core::cache::CacheError;
    use keepers_core::env::{CancelToken, FixedClock, Timestamp};
    use keepers_core::models::{Group, Models, Registry};
    use std::io;
    use std::sync::Mutex;

    fn context<'a>(
        env_var: &'a dyn Fn(&str) -> Option<OsString>,
        lines: &'a (dyn Fn(&str) + Send + Sync),
        cancel: CancelToken,
    ) -> Context<'a> {
        let instant: Timestamp = "2026-01-01T00:00:00.000Z".parse().unwrap();
        Context {
            clock: Arc::new(FixedClock(instant)),
            env_var,
            cancel,
            progress_line: lines,
        }
    }

    fn args(dir: &Path, data: &Path) -> FacesArgs {
        FacesArgs {
            dir: dir.to_path_buf(),
            data_dir: Some(data.to_path_buf()),
            progress: None,
            threads: 2,
        }
    }

    /// The committed CC0 photos (`tests/fixtures/cc0`), scanned in place: nothing is written there.
    fn cc0() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("cc0")
    }

    #[test]
    fn runtime_candidates_are_the_variable_the_models_folder_then_the_executable() {
        let name = runtime_library_name();
        let models = Path::new("m");
        let none = |_: &str| None;
        assert_eq!(
            runtime_candidates(&none, models, Some(Path::new("bin"))),
            [
                models.join("onnxruntime").join(name),
                Path::new("bin").join(name)
            ]
        );
        let set = |n: &str| (n == "ORT_DYLIB_PATH").then(|| OsString::from("ort.lib"));
        assert_eq!(
            runtime_candidates(&set, models, None),
            [
                PathBuf::from("ort.lib"),
                models.join("onnxruntime").join(name)
            ]
        );
    }

    #[test]
    fn errors_map_to_documents() {
        let (exit, doc) = faces_error(&FacesError::Cache(CacheError::Io(io::Error::other(
            "disk on fire",
        ))));
        assert_eq!(exit, ExitCode::Usage);
        assert_eq!(
            serde_json::to_string(&doc).unwrap(),
            r#"{"schema":"keepers.error/1","code":"io","message":"Face checks could not read or write Keepers' data: disk on fire"}"#
        );
        let (exit, doc) = faces_error(&FacesError::Model("bad shape".into()));
        assert_eq!(
            (exit, doc.code.as_str()),
            (ExitCode::Internal, "model_failed")
        );
        let (exit, doc) = faces_error(&FacesError::Unavailable(FacesAvailability::RuntimeMissing));
        assert_eq!(
            (exit, doc.code.as_str()),
            (ExitCode::SetupNeeded, "runtime_missing")
        );
        assert_eq!(
            serde_json::to_string(&cancelled()).unwrap(),
            r#"{"schema":"keepers.error/1","code":"cancelled","message":"Face and eye checks were cancelled."}"#
        );
    }

    #[test]
    fn the_summary_line_counts_in_words() {
        let doc = serde_json::json!({"errors": [{}],
            "summary": {"frames": 1, "checked": 1, "recomputed": 0}});
        assert_eq!(
            summary_line(&doc),
            "1 of 1 frame checked for faces, 0 recomputed; 1 error.\n"
        );
        let doc = serde_json::json!({"errors": [],
            "summary": {"frames": 3, "checked": 0, "recomputed": 0}});
        assert_eq!(
            summary_line(&doc),
            "0 of 3 frames checked for faces, 0 recomputed; 0 errors.\n"
        );
    }

    #[test]
    fn without_models_every_frame_is_unchecked_with_one_line_on_stderr() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let none = |_: &str| None;
        let lines = Mutex::new(Vec::new());
        let record = |line: &str| lines.lock().unwrap().push(line.to_string());
        let ctx = context(&none, &record, CancelToken::new());
        let (exit, text) = run(&args(&cc0(), &data), true, &ctx).unwrap();
        assert_eq!(exit, ExitCode::Ok);
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["schema"], "keepers.faces/1");
        assert_eq!(
            (doc["checked"].clone(), doc["reason"].clone()),
            (false.into(), "models_missing".into())
        );
        let frames = doc["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 11);
        for frame in frames {
            assert_eq!(frame["reason"], "models_missing");
            assert_eq!(frame["count"], serde_json::Value::Null);
            assert_eq!(frame["summary"], "faces not checked");
        }
        assert_eq!(
            lines.into_inner().unwrap(),
            [
                "Face and eye checks are off: the face models are not installed. Download them with `keepers models download`."
            ]
        );
    }

    #[test]
    fn a_folder_without_usable_frames_prints_an_empty_document() {
        let tmp = tempfile::tempdir().unwrap();
        let photos = tmp.path().join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        std::fs::write(photos.join("broken.cr2"), b"\x89PNG\r\n\x1a\n").unwrap();
        let data = tmp.path().join("data");
        let none = |_: &str| None;
        let discard = |_: &str| {};
        let ctx = context(&none, &discard, CancelToken::new());
        let (exit, text) = run(&args(&photos, &data), true, &ctx).unwrap();
        assert_eq!(exit, ExitCode::Ok);
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["frames"], serde_json::json!([]));
        assert_eq!(doc["errors"][0]["code"], "unsupported_format");
        assert_eq!(
            doc["summary"],
            serde_json::json!({"frames": 0, "checked": 0, "recomputed": 0})
        );
        assert!(!data.join("cache").join("shoots").exists(), "no cache");
        let (_, line) = run(&args(&photos, &data), false, &ctx).unwrap();
        assert_eq!(
            line,
            "0 of 0 frames checked for faces, 0 recomputed; 1 error.\n"
        );
    }

    #[test]
    fn scan_errors_and_a_cancelled_scan_exit_as_the_scan_does() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file.jpg");
        std::fs::write(&file, b"x").unwrap();
        let data = tmp.path().join("data");
        let none = |_: &str| None;
        let discard = |_: &str| {};
        let ctx = context(&none, &discard, CancelToken::new());
        let (exit, doc) = run(&args(&file, &data), true, &ctx).unwrap_err();
        assert_eq!((exit, doc.code.as_str()), (ExitCode::Usage, "not_a_folder"));
        let token = CancelToken::new();
        token.cancel();
        let ctx = context(&none, &discard, token);
        let (exit, doc) = run(&args(tmp.path(), &data), true, &ctx).unwrap_err();
        assert_eq!(exit, ExitCode::Cancelled);
        assert_eq!(doc.message, "The scan was cancelled.");
    }

    /// `KEEPERS_MODELS_DIR` of this process (a relative value read against the repository root,
    /// where `scripts/fetch-models.sh` puts `models`) when it holds the face models and a runtime
    /// loads, with `ORT_DYLIB_PATH`; empty values count as unset. Otherwise `None` after printing
    /// the skip line of `docs/modules/03-faces-and-eyes.md`.
    fn installed_models() -> Option<(PathBuf, Option<OsString>)> {
        let registry = Registry::builtin();
        let faces = registry.group(Group::Faces);
        let skip_model =
            |id: &str| eprintln!("skipped: model {id} not installed (scripts/fetch-models.sh)");
        let Some(value) = std::env::var_os("KEEPERS_MODELS_DIR").filter(|v| !v.is_empty()) else {
            skip_model(&faces[0].id);
            return None;
        };
        let dir = PathBuf::from(value);
        let dir = if dir.is_absolute() {
            dir
        } else {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join(dir)
        };
        let ort = std::env::var_os("ORT_DYLIB_PATH").filter(|v| !v.is_empty());
        let vars = |name: &str| {
            if name == "ORT_DYLIB_PATH" {
                ort.clone()
            } else {
                None
            }
        };
        let runtime = runtime_candidates(&vars, &dir, None);
        match Models::open(&dir, &runtime).faces_availability() {
            FacesAvailability::Ready => Some((dir, ort)),
            FacesAvailability::ModelsMissing => {
                let missing = faces
                    .iter()
                    .find(|e| !dir.join(&e.id).join(&e.file).is_file())
                    .unwrap_or(&faces[0]);
                skip_model(&missing.id);
                None
            }
            FacesAvailability::RuntimeMissing => {
                eprintln!("skipped: ONNX Runtime not installed (scripts/fetch-models.sh)");
                None
            }
            FacesAvailability::ModelDamaged { id } => {
                panic!("the installed model {id} is damaged")
            }
        }
    }

    /// Design notes "CLI" (Ctrl-C exits 5 with "Face and eye checks were cancelled.") and module
    /// 02's cancellation rules (needs the face models and the runtime): a Ctrl-C that arrives with
    /// the first progress line after the scan's `done` stops the faces stage; the command exits 5
    /// with the `cancelled` document, and no stage after the scan reports `done`. The stage is
    /// found by the order of the lines, not by its name.
    #[test]
    fn a_faces_stage_cancelled_by_ctrl_c_exits_5_with_the_cancelled_document() {
        const SCAN_DONE: &str = r#"{"event":"done","stage":"scan"}"#;
        let Some((models, ort)) = installed_models() else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let photos = tmp.path().join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        for name in [
            "always-smile.jpg",
            "grey-hair-glasses.jpg",
            "father-and-daughter.jpg",
        ] {
            std::fs::copy(cc0().join(name), photos.join(name)).unwrap();
        }
        let data = tmp.path().join("data");
        let vars = |name: &str| match name {
            "KEEPERS_MODELS_DIR" => Some(models.clone().into_os_string()),
            "ORT_DYLIB_PATH" => ort.clone(),
            _ => None,
        };
        let token = CancelToken::new();
        let ctrl_c = token.clone();
        let seen: Mutex<Vec<String>> = Mutex::new(Vec::new());
        // Ctrl-C arrives with the first line after the scan has finished.
        let cancel_after_scan = |line: &str| {
            let mut lines = seen.lock().unwrap();
            if lines.iter().any(|l| l == SCAN_DONE) {
                ctrl_c.cancel();
            }
            lines.push(line.to_string());
        };
        let ctx = context(&vars, &cancel_after_scan, token);
        let faces_args = FacesArgs {
            progress: Some(ProgressFormat::Jsonl),
            threads: 1,
            ..args(&photos, &data)
        };
        let (exit, doc) = run(&faces_args, true, &ctx).unwrap_err();
        assert_eq!(exit, ExitCode::Cancelled);
        assert_eq!(exit.code(), 5);
        assert_eq!(
            serde_json::to_string(&doc).unwrap(),
            r#"{"schema":"keepers.error/1","code":"cancelled","message":"Face and eye checks were cancelled."}"#
        );
        let lines = seen.lock().unwrap();
        let Some(scan_done) = lines.iter().position(|l| l == SCAN_DONE) else {
            panic!("the scan finished first: {lines:?}");
        };
        let after = &lines[scan_done + 1..];
        assert!(
            !after.is_empty(),
            "the faces stage reported progress: {lines:?}"
        );
        assert!(
            !after.iter().any(|l| l.contains(r#""event":"done""#)),
            "a cancelled faces stage sends no done event: {lines:?}"
        );
    }
}
