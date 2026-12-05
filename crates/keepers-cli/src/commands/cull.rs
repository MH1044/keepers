//! `keepers cull <dir>`: runs the whole pipeline (scan, score, faces when the face models are
//! installed, group) with each stage reusing its cache, culls the shoot with the resolved
//! settings and prints the `keepers.cull/1` document (`docs/modules/05-ranking-and-auto-cull.md`).
//! The settings used are recorded in the decision journal when they changed. Missing models print
//! the same stderr lines as `keepers faces` and `keepers group`, and the exit code is 0.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Args, ValueEnum};
use keepers_core::env::{Env, FsReader};
use keepers_core::error::{ErrorDocument, ExitCode};
use keepers_core::journal::JournalError;
use keepers_core::models::Models;
use keepers_core::paths::DataDir;
use keepers_core::progress::Progress;
use keepers_core::rank::{
    self, CullError, CulledShoot, Mode, Per, PipelineOptions, SettingsError, SettingsOverrides,
    Stage,
};

use super::faces::{faces_error, runtime_candidates};
use super::group::{StrictnessArg, group_error};
use super::models::resolve_models_dir;
use super::scan::{Context, Jsonl, Platform, ProgressFormat, Quiet, resolve_data_dir, scan_error};
use super::score::score_error;

/// What the keep target counts over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum PerArg {
    /// Each scene keeps its own share.
    Scene,
    /// The whole shoot keeps one share.
    Shoot,
}

/// How the picks are chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ModeArg {
    /// The best share of each scene (`--keep`).
    KeepPercent,
    /// Every frame whose score reaches `--min`.
    Threshold,
}

#[derive(Args, Debug)]
pub struct CullArgs {
    /// The folder or memory card to cull
    pub dir: PathBuf,

    /// The share of each scene to pick, 1 to 100 (default 30)
    // Taken as text so that any value out of range, negative ones included, gets the one message.
    #[arg(long, value_name = "PERCENT", allow_hyphen_values = true)]
    pub keep: Option<String>,

    /// Whether the keep target counts per scene or over the whole shoot
    #[arg(long, value_enum, value_name = "SCOPE")]
    pub per: Option<PerArg>,

    /// How sharp a frame must be: lenient, normal or strict
    #[arg(long, value_name = "LEVEL", allow_hyphen_values = true)]
    pub focus: Option<String>,

    /// How alike frames must be to share a group
    #[arg(long, value_enum, value_name = "LEVEL")]
    pub strictness: Option<StrictnessArg>,

    /// Reject frames with closed eyes (the default)
    #[arg(long, conflicts_with = "no_reject_closed_eyes")]
    pub reject_closed_eyes: bool,

    /// Do not reject frames with closed eyes
    #[arg(long)]
    pub no_reject_closed_eyes: bool,

    /// Reject over- and underexposed frames
    #[arg(long, conflicts_with = "no_reject_exposure")]
    pub reject_exposure: bool,

    /// Do not reject frames for their exposure (the default)
    #[arg(long)]
    pub no_reject_exposure: bool,

    /// Keep only the best frame of each burst (the default)
    #[arg(long, conflicts_with = "no_one_per_group")]
    pub one_per_group: bool,

    /// Let several frames of a burst be picks
    #[arg(long)]
    pub no_one_per_group: bool,

    /// Pick a share of each scene, or every frame above a score
    #[arg(long, value_enum, value_name = "MODE")]
    pub mode: Option<ModeArg>,

    /// In threshold mode, the smallest score that is a pick, 0 to 1 (default 0.6)
    #[arg(long, value_name = "SCORE", allow_hyphen_values = true)]
    pub min: Option<String>,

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

/// A paired switch: `Some(true)` for `--x`, `Some(false)` for `--no-x`, `None` for neither.
fn switch(on: bool, off: bool) -> Option<bool> {
    if on {
        Some(true)
    } else if off {
        Some(false)
    } else {
        None
    }
}

/// The settings given on the command line. `--keep`, `--min` and `--focus` are checked here,
/// before anything runs.
pub fn overrides(args: &CullArgs) -> Result<SettingsOverrides, SettingsError> {
    Ok(SettingsOverrides {
        mode: args.mode.map(|m| match m {
            ModeArg::KeepPercent => Mode::KeepPercent,
            ModeArg::Threshold => Mode::Threshold,
        }),
        keep_percent: args.keep.as_deref().map(rank::parse_keep).transpose()?,
        min_composite: args.min.as_deref().map(rank::parse_min).transpose()?,
        per: args.per.map(|p| match p {
            PerArg::Scene => Per::Scene,
            PerArg::Shoot => Per::Shoot,
        }),
        one_per_group: switch(args.one_per_group, args.no_one_per_group),
        reject_closed_eyes: switch(args.reject_closed_eyes, args.no_reject_closed_eyes),
        focus: args.focus.as_deref().map(rank::parse_focus).transpose()?,
        reject_exposure: switch(args.reject_exposure, args.no_reject_exposure),
        strictness: args.strictness.map(Into::into),
    })
}

/// The error document and exit code of a settings error: `invalid_argument` for a flag,
/// `settings_invalid` for `settings.json`. Both exit 1.
pub fn settings_error(err: &SettingsError) -> (ExitCode, ErrorDocument) {
    let code = match err {
        SettingsError::Invalid(_) => "settings_invalid",
        _ => "invalid_argument",
    };
    (ExitCode::Usage, ErrorDocument::new(code, err.to_string()))
}

/// The error document and exit code of a journal error. All exit 1.
pub fn journal_error(err: &JournalError) -> (ExitCode, ErrorDocument) {
    let code = match err {
        JournalError::Io(_) => "journal_write_failed",
        JournalError::NewerFormat => "read_only_shoot",
        JournalError::NothingToUndo => "nothing_to_undo",
        JournalError::NothingToRedo => "nothing_to_redo",
    };
    (ExitCode::Usage, ErrorDocument::new(code, err.to_string()))
}

/// The error document and exit code of anything that stopped a cull, a decision, an undo or a
/// redo; each stage's errors read as they do in that stage's own command.
pub fn cull_error(dir: &Path, err: &CullError) -> (ExitCode, ErrorDocument) {
    match err {
        CullError::Scan(e) => scan_error(dir, e),
        CullError::Score(e) => score_error(e),
        CullError::Faces(e) => faces_error(e),
        CullError::Group(e) => group_error(e),
        CullError::Cache(_) => (ExitCode::Usage, ErrorDocument::new("io", err.to_string())),
        CullError::Settings(e) => settings_error(e),
        CullError::Journal(e) => journal_error(e),
        CullError::NoFrame(_) => (
            ExitCode::Usage,
            ErrorDocument::new("invalid_argument", err.to_string()),
        ),
        CullError::Cancelled(stage) => {
            let doc = match stage {
                Stage::Scan => super::scan::cancelled(),
                Stage::Score => super::score::cancelled(),
                Stage::Faces => super::faces::cancelled(),
                Stage::Group => super::group::cancelled(),
            };
            (ExitCode::Cancelled, doc)
        }
    }
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The line printed without `--json`: `N frames: P picks, R rejects, U unflagged.`
pub fn summary_line(doc: &serde_json::Value) -> String {
    let n = |key: &str| doc["summary"][key].as_u64().unwrap_or(0);
    format!(
        "{}: {}, {}, {} unflagged.\n",
        count(n("frames"), "frame", "frames"),
        count(n("pick"), "pick", "picks"),
        count(n("reject"), "reject", "rejects"),
        n("none"),
    )
}

/// What every command of this module takes besides its own arguments.
pub struct Pipeline<'a> {
    /// The folder.
    pub dir: &'a Path,
    /// `--data-dir`.
    pub data_dir: Option<&'a Path>,
    /// `--threads`.
    pub threads: usize,
    /// `--progress`.
    pub progress: Option<ProgressFormat>,
}

/// Resolves the data folder, reads `settings.json`, runs the pipeline and the cull with the
/// overrides, then `then` on the culled shoot, all under the log file. The stderr lines of
/// missing models are returned for the caller to print.
pub fn with_culled_shoot<T>(
    p: &Pipeline<'_>,
    overrides: &SettingsOverrides,
    ctx: &Context<'_>,
    then: impl FnOnce(&mut CulledShoot, &Env) -> Result<T, CullError>,
) -> Result<(T, CulledShoot), (ExitCode, ErrorDocument)> {
    let platform = Platform::current();
    let data_dir: DataDir = resolve_data_dir(p.data_dir, ctx.env_var, platform)
        .map_err(|doc| (ExitCode::Usage, doc))?;
    let models_dir = resolve_models_dir(p.data_dir, ctx.env_var, platform)
        .map_err(|doc| (ExitCode::Usage, doc))?;
    let file_defaults = rank::read_settings_file(&data_dir).map_err(|e| settings_error(&e))?;
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let candidates = runtime_candidates(ctx.env_var, &models_dir, exe_dir.as_deref());
    let models = Models::open(&models_dir, &candidates);
    let env = Env {
        clock: ctx.clock.clone(),
        reader: Arc::new(FsReader),
    };
    let opts = PipelineOptions {
        data_dir,
        threads: p.threads,
    };
    let jsonl = Jsonl(ctx.progress_line);
    let progress: &dyn Progress = match p.progress {
        Some(ProgressFormat::Jsonl) => &jsonl,
        None => &Quiet,
    };
    let go = || -> Result<(T, CulledShoot), CullError> {
        let mut shoot = rank::run_pipeline(
            p.dir,
            &opts,
            overrides,
            &file_defaults,
            &env,
            &models,
            progress,
            &ctx.cancel,
        )?;
        let out = then(&mut shoot, &env)?;
        Ok((out, shoot))
    };
    // Logging is best effort, as for the scan.
    match keepers_core::logging::file_dispatch(&opts.data_dir) {
        Ok(dispatch) => tracing::dispatcher::with_default(&dispatch, go),
        Err(_) => go(),
    }
    .map_err(|e| cull_error(p.dir, &e))
}

/// Runs the command. `Ok` carries the exit code and what to print on stdout; the lines about
/// missing models, and about a shoot saved by a newer Keepers, go to stderr after the run.
pub fn run(
    args: &CullArgs,
    json: bool,
    ctx: &Context<'_>,
) -> Result<(ExitCode, String), (ExitCode, ErrorDocument)> {
    let overrides = overrides(args).map_err(|e| settings_error(&e))?;
    let pipeline = Pipeline {
        dir: &args.dir,
        data_dir: args.data_dir.as_deref(),
        threads: args.threads,
        progress: args.progress,
    };
    let (_, shoot) = with_culled_shoot(&pipeline, &overrides, ctx, |shoot, env| {
        shoot.record_settings(env.clock.as_ref())
    })?;
    for line in [shoot.faces.message(), shoot.similarity.message()]
        .into_iter()
        .flatten()
    {
        (ctx.progress_line)(&line);
    }
    if shoot.read_only() {
        (ctx.progress_line)(&JournalError::NewerFormat.to_string());
    }
    let doc = shoot.document();
    let text = if json {
        format!(
            "{}\n",
            serde_json::to_string(&doc).expect("a cull document serialises")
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
    use std::ffi::OsString;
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

    pub(crate) fn args(dir: &Path, data: &Path) -> CullArgs {
        CullArgs {
            dir: dir.to_path_buf(),
            keep: None,
            per: None,
            focus: None,
            strictness: None,
            reject_closed_eyes: false,
            no_reject_closed_eyes: false,
            reject_exposure: false,
            no_reject_exposure: false,
            one_per_group: false,
            no_one_per_group: false,
            mode: None,
            min: None,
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
    fn the_summary_line_counts_in_words() {
        let doc = |f: u64, p: u64, r: u64, u: u64| serde_json::json!({"summary": {"frames": f, "pick": p, "reject": r, "none": u}});
        assert_eq!(
            summary_line(&doc(40, 12, 9, 19)),
            "40 frames: 12 picks, 9 rejects, 19 unflagged.\n"
        );
        assert_eq!(
            summary_line(&doc(1, 1, 0, 0)),
            "1 frame: 1 pick, 0 rejects, 0 unflagged.\n"
        );
        assert_eq!(
            summary_line(&doc(2, 0, 1, 1)),
            "2 frames: 0 picks, 1 reject, 1 unflagged.\n"
        );
    }

    #[test]
    fn errors_map_to_documents() {
        let (exit, doc) = settings_error(&SettingsError::Keep("0".into()));
        assert_eq!(exit.code(), 1);
        assert_eq!(
            serde_json::to_string(&doc).unwrap(),
            r#"{"schema":"keepers.error/1","code":"invalid_argument","message":"keep must be between 1 and 100 (got 0)"}"#
        );
        let (_, doc) = settings_error(&SettingsError::Invalid("x".into()));
        assert_eq!(doc.code, "settings_invalid");
        assert_eq!(doc.message, "settings.json is not valid: x");
        for (err, code, message) in [
            (
                JournalError::Io(io::Error::other("disk full")),
                "journal_write_failed",
                "The decision journal could not be read or written: disk full.",
            ),
            (
                JournalError::NewerFormat,
                "read_only_shoot",
                "This shoot was saved by a newer Keepers. Update Keepers to edit it.",
            ),
            (
                JournalError::NothingToUndo,
                "nothing_to_undo",
                "Nothing to undo.",
            ),
            (
                JournalError::NothingToRedo,
                "nothing_to_redo",
                "Nothing to redo.",
            ),
        ] {
            let (exit, doc) = journal_error(&err);
            assert_eq!(
                (exit.code(), doc.code.as_str(), doc.message.as_str()),
                (1, code, message)
            );
        }
        let dir = Path::new("photos");
        let (_, doc) = cull_error(dir, &CullError::NoFrame("999".into()));
        assert_eq!(
            (doc.code.as_str(), doc.message.as_str()),
            ("invalid_argument", "no frame 999 in this shoot")
        );
        let (exit, doc) = cull_error(dir, &CullError::Cancelled(Stage::Group));
        assert_eq!(
            (exit.code(), doc.message.as_str()),
            (5, "Grouping was cancelled.")
        );
        let (exit, doc) = cull_error(
            dir,
            &CullError::Cache(CacheError::Io(io::Error::other("disk on fire"))),
        );
        assert_eq!((exit.code(), doc.code.as_str()), (1, "io"));
        assert_eq!(
            doc.message,
            "The cull could not read or write Keepers' data: disk on fire"
        );
    }

    #[test]
    fn bad_values_exit_1_before_anything_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let none = |_: &str| None;
        let discard = |_: &str| {};
        let ctx = context(&none, &discard, CancelToken::new());
        for (keep, min, focus, message) in [
            (
                Some("0"),
                None,
                None,
                "keep must be between 1 and 100 (got 0)",
            ),
            (
                Some("-3"),
                None,
                None,
                "keep must be between 1 and 100 (got -3)",
            ),
            (
                None,
                Some("1.5"),
                None,
                "min must be between 0 and 1 (got 1.5)",
            ),
            (
                None,
                None,
                Some("blurry"),
                "unknown focus setting 'blurry' (use lenient, normal or strict)",
            ),
        ] {
            let bad = CullArgs {
                keep: keep.map(Into::into),
                min: min.map(Into::into),
                focus: focus.map(Into::into),
                ..args(&cc0(), &data)
            };
            let (exit, doc) = run(&bad, true, &ctx).unwrap_err();
            assert_eq!((exit.code(), doc.code.as_str()), (1, "invalid_argument"));
            assert_eq!(doc.message, message);
        }
        assert!(!data.exists(), "nothing was scanned");
    }

    #[test]
    fn an_invalid_settings_file_exits_1_before_the_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("settings.json"), "{\"cull_defaults\":").unwrap();
        let none = |_: &str| None;
        let discard = |_: &str| {};
        let ctx = context(&none, &discard, CancelToken::new());
        let (exit, doc) = run(&args(&cc0(), &data), true, &ctx).unwrap_err();
        assert_eq!((exit.code(), doc.code.as_str()), (1, "settings_invalid"));
        assert!(doc.message.starts_with("settings.json is not valid: "));
        assert!(!data.join("decisions").exists());
    }

    #[test]
    fn a_cull_prints_the_document_records_settings_once_and_names_missing_models() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let none = |_: &str| None;
        let lines = Mutex::new(Vec::new());
        let record = |line: &str| lines.lock().unwrap().push(line.to_string());
        let ctx = context(&none, &record, CancelToken::new());
        let (exit, text) = run(&args(&cc0(), &data), true, &ctx).unwrap();
        assert_eq!(exit, ExitCode::Ok);
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["schema"], "keepers.cull/1");
        assert_eq!(doc["settings_hash"], "689dbfbc94876b60");
        assert_eq!(doc["faces_checked"], false);
        assert_eq!(doc["summary"]["frames"], 11);
        let seen = lines.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(seen[0].starts_with("Face and eye checks are off"));
        assert!(seen[1].starts_with("Grouping by similarity is limited"));
        let journal = std::fs::read_dir(data.join("decisions"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let settings_lines = || {
            std::fs::read_to_string(&journal)
                .unwrap()
                .lines()
                .filter(|l| l.contains("\"type\":\"cull_settings\""))
                .count()
        };
        assert_eq!(settings_lines(), 1);
        let (_, again) = run(&args(&cc0(), &data), true, &ctx).unwrap();
        assert_eq!(again, text, "the same document");
        assert_eq!(
            settings_lines(),
            1,
            "the same settings are not recorded again"
        );
        let (_, line) = run(&args(&cc0(), &data), false, &ctx).unwrap();
        assert_eq!(line, summary_line(&doc));
        let keep = CullArgs {
            keep: Some("10".into()),
            no_one_per_group: true,
            ..args(&cc0(), &data)
        };
        let (_, other) = run(&keep, true, &ctx).unwrap();
        let other: serde_json::Value = serde_json::from_str(&other).unwrap();
        assert_eq!(other["settings"]["keep_percent"], 10);
        assert_eq!(other["settings"]["one_per_group"], false);
        assert_eq!(settings_lines(), 2);
    }
}
