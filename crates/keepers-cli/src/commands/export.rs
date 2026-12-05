//! `keepers export <dir> --target lightroom|captureone|darktable …`: writes the cull as XMP
//! sidecars for an editor, and optionally copies or moves the keepers (and the rejects) to other
//! folders; `keepers export undo <export_id>` reverses one; `keepers export list <dir>` lists a
//! shoot's exports (`docs/modules/07-export.md`). The export first runs the same cached pipeline
//! as `keepers cull` with the recorded settings (as `keepers decide` does), then plans; with
//! `--dry-run` it prints the plan, otherwise it runs it and prints the report. A folder named
//! `undo` or `list` is given as `./undo`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{ArgGroup, Args, Subcommand, ValueEnum};
use keepers_core::env::{Env, FsReader};
use keepers_core::error::{ErrorDocument, ExitCode};
use keepers_core::export::{
    self, ExportError, ExportOptions, ExportReport, LIST_SCHEMA, PLAN_SCHEMA, REPORT_SCHEMA,
    RealFs, RejectAs, Selection, SidecarPlace, Target, UNDO_SCHEMA, UndoReport, with_schema,
};
use keepers_core::ingest::ScanResult;
use keepers_core::models::Models;
use keepers_core::paths::DataDir;
use keepers_core::progress::Progress;
use keepers_core::rank::shoot::{RunSettings, cull_scanned, scan_folder};
use keepers_core::rank::{self, CulledShoot, PipelineOptions, SettingsOverrides};
use serde_json::json;

use super::cull::{cull_error, settings_error};
use super::faces::runtime_candidates;
use super::models::resolve_models_dir;
use super::scan::{Context, Jsonl, Platform, ProgressFormat, Quiet, resolve_data_dir};

/// The editor the sidecars are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum TargetArg {
    /// Lightroom Classic (and LightCraft)
    Lightroom,
    /// Capture One
    Captureone,
    /// darktable
    Darktable,
}

impl From<TargetArg> for Target {
    fn from(t: TargetArg) -> Target {
        match t {
            TargetArg::Lightroom => Target::Lightroom,
            TargetArg::Captureone => Target::CaptureOne,
            TargetArg::Darktable => Target::Darktable,
        }
    }
}

/// How rejects are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum RejectAsArg {
    /// Rating −1
    Rating,
    /// Rating 0 and the red label
    Red,
    /// Like an unflagged frame
    None,
}

/// Where Keepers' sidecars go with a copy or a move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SidecarsArg {
    /// Beside the originals
    Source,
    /// At the destination
    Destination,
    /// Both
    Both,
}

#[derive(Args, Debug)]
#[command(
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true,
    group(ArgGroup::new("transfer").args(["copy_to", "move_to"]))
)]
pub struct ExportArgs {
    #[command(subcommand)]
    pub action: Option<ExportAction>,

    /// The folder or memory card of the shoot
    #[arg(value_name = "DIR", required = true)]
    pub dir: Option<PathBuf>,

    /// The editor that reads the sidecars
    #[arg(long, value_enum, value_name = "EDITOR", required = true)]
    pub target: Option<TargetArg>,

    /// Which frames: picks (the default), picks-and-rejects, all or stars:N (N from 1 to 5)
    // Taken as text so a bad value gets the one message.
    #[arg(long, value_name = "WHICH", allow_hyphen_values = true)]
    pub select: Option<String>,

    /// The rating of a pick without stars, 0 to 5
    #[arg(long, value_name = "N", default_value_t = 1,
          value_parser = clap::value_parser!(u8).range(0..=5))]
    pub unrated_pick_stars: u8,

    /// How rejects are written (default: red for Lightroom Classic and Capture One, rating for
    /// darktable)
    #[arg(long, value_enum, value_name = "HOW")]
    pub reject_as: Option<RejectAsArg>,

    /// Copy the keepers to this folder
    #[arg(long, value_name = "DIR")]
    pub copy_to: Option<PathBuf>,

    /// Move the keepers to this folder (with --confirm-move)
    #[arg(long, value_name = "DIR")]
    pub move_to: Option<PathBuf>,

    /// Confirms that --move-to removes the files from the shoot folder
    #[arg(long)]
    pub confirm_move: bool,

    /// With --copy-to or --move-to, every rejected frame goes to this folder
    #[arg(long, value_name = "DIR", requires = "transfer")]
    pub rejects_to: Option<PathBuf>,

    /// Where Keepers' sidecars go with a copy or move (default: destination)
    #[arg(long, value_enum, value_name = "WHERE")]
    pub sidecars: Option<SidecarsArg>,

    /// Print what would be done; write nothing
    #[arg(long)]
    pub dry_run: bool,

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

#[derive(Subcommand, Debug)]
pub enum ExportAction {
    /// Undo an export: restore the sidecars it changed and remove or move back what it wrote
    Undo(UndoArgs),
    /// List the exports of a shoot
    List(ListArgs),
}

#[derive(Args, Debug)]
pub struct UndoArgs {
    /// The export, as `keepers export` and `keepers export list` print it
    #[arg(value_name = "EXPORT_ID")]
    pub export_id: String,

    /// Keep Keepers' data here (default: KEEPERS_DATA_DIR, then the platform's data folder)
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct ListArgs {
    /// The folder or memory card of the shoot
    #[arg(value_name = "DIR")]
    pub dir: PathBuf,

    /// Keep Keepers' data here (default: KEEPERS_DATA_DIR, then the platform's data folder)
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
}

type Failure = (ExitCode, ErrorDocument);

/// The exit code and document of an export error: 1 for a destination inside the shoot, an
/// unknown export and a read or write failure; 6 for the rest.
pub fn export_error(err: &ExportError) -> Failure {
    let exit = match err {
        ExportError::DestinationInsideSource
        | ExportError::NotFound { .. }
        | ExportError::Io(_) => ExitCode::Usage,
        ExportError::NotEnoughSpace { .. }
        | ExportError::PlanStale
        | ExportError::TargetIsOriginal { .. }
        | ExportError::AlreadyUndone { .. } => ExitCode::ExportConflict,
    };
    (exit, ErrorDocument::new(err.code(), err.to_string()))
}

/// The options of the arguments; a bad `--select` is `invalid_argument` and `--move-to`
/// without `--confirm-move` is `confirm_move_required`, both before anything runs.
pub fn options(args: &ExportArgs) -> Result<ExportOptions, Failure> {
    let selection = match args.select.as_deref() {
        None => Selection::Picks,
        Some(text) => text.parse().map_err(|e: export::SelectionError| {
            (
                ExitCode::Usage,
                ErrorDocument::new("invalid_argument", e.to_string()),
            )
        })?,
    };
    if args.move_to.is_some() && !args.confirm_move {
        return Err((
            ExitCode::Usage,
            ErrorDocument::new("confirm_move_required", "Moving needs --confirm-move."),
        ));
    }
    Ok(ExportOptions {
        target: args.target.map_or(Target::Lightroom, Into::into),
        selection,
        unrated_pick_stars: args.unrated_pick_stars,
        reject_as: args.reject_as.map(|r| match r {
            RejectAsArg::Rating => RejectAs::Rating,
            RejectAsArg::Red => RejectAs::Red,
            RejectAsArg::None => RejectAs::None,
        }),
        copy_to: args.copy_to.clone(),
        move_to: args.move_to.clone(),
        rejects_to: args.rejects_to.clone(),
        sidecars: args.sidecars.map(|s| match s {
            SidecarsArg::Source => SidecarPlace::Source,
            SidecarsArg::Destination => SidecarPlace::Destination,
            SidecarsArg::Both => SidecarPlace::Both,
        }),
    })
}

fn line(doc: &serde_json::Value) -> String {
    format!(
        "{}\n",
        serde_json::to_string(doc).expect("an export document serialises")
    )
}

/// The report as printed: the document with `--json`, else its sentence and one line
/// `{path}: {message}` per error.
pub fn report_text(report: &ExportReport, json: bool) -> String {
    if json {
        return line(&with_schema(REPORT_SCHEMA, report));
    }
    let mut text = format!("{}\n", export::report_line(report));
    for e in &report.errors {
        text.push_str(&format!("{}: {}\n", e.path, e.message));
    }
    text
}

/// The undo report as printed, the same way.
pub fn undo_text(report: &UndoReport, json: bool) -> String {
    if json {
        return line(&with_schema(UNDO_SCHEMA, report));
    }
    let mut text = format!("{}\n", export::undo_line(report));
    for e in &report.errors {
        text.push_str(&format!("{}: {}\n", e.path, e.message));
    }
    text
}

/// What the export needs from the process and the data folder.
struct Setting<'a> {
    data: DataDir,
    env: Env,
    progress: &'a dyn Progress,
}

/// Resolves the data folder and runs `go` under the log file (logging is best effort).
fn with_data<T>(
    data_dir: Option<&Path>,
    progress: Option<ProgressFormat>,
    ctx: &Context<'_>,
    go: impl FnOnce(&Setting<'_>) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let data = resolve_data_dir(data_dir, ctx.env_var, Platform::current())
        .map_err(|doc| (ExitCode::Usage, doc))?;
    let env = Env {
        clock: ctx.clock.clone(),
        reader: Arc::new(FsReader),
    };
    let jsonl = Jsonl(ctx.progress_line);
    let progress: &dyn Progress = match progress {
        Some(ProgressFormat::Jsonl) => &jsonl,
        None => &Quiet,
    };
    let setting = Setting {
        data,
        env,
        progress,
    };
    let run = || go(&setting);
    match keepers_core::logging::file_dispatch(&setting.data) {
        Ok(dispatch) => tracing::dispatcher::with_default(&dispatch, run),
        Err(_) => run(),
    }
}

/// Runs the cached pipeline over `dir` with the recorded settings and returns the scan and the
/// culled shoot, as `keepers decide` does before it writes.
fn culled(
    dir: &Path,
    data_dir: Option<&Path>,
    threads: usize,
    setting: &Setting<'_>,
    ctx: &Context<'_>,
) -> Result<(ScanResult, CulledShoot), Failure> {
    let platform = Platform::current();
    let models_dir = resolve_models_dir(data_dir, ctx.env_var, platform)
        .map_err(|doc| (ExitCode::Usage, doc))?;
    let file_defaults = rank::read_settings_file(&setting.data).map_err(|e| settings_error(&e))?;
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let candidates = runtime_candidates(ctx.env_var, &models_dir, exe_dir.as_deref());
    let models = Models::open(&models_dir, &candidates);
    let opts = PipelineOptions {
        data_dir: setting.data.clone(),
        threads,
    };
    let scan = scan_folder(dir, &opts, &setting.env, setting.progress, &ctx.cancel)
        .map_err(|e| cull_error(dir, &e))?;
    let shoot = cull_scanned(
        &scan,
        &opts,
        RunSettings::Resolved {
            overrides: &SettingsOverrides::default(),
            file_defaults: &file_defaults,
        },
        &setting.env,
        &models,
        setting.progress,
        &ctx.cancel,
    )
    .map_err(|e| cull_error(dir, &e))?;
    Ok((scan, shoot))
}

/// Runs `keepers export`, `keepers export undo` or `keepers export list`.
pub fn run(
    args: &ExportArgs,
    json: bool,
    ctx: &Context<'_>,
) -> Result<(ExitCode, String), Failure> {
    match &args.action {
        Some(ExportAction::Undo(undo)) => run_undo(undo, json, ctx),
        Some(ExportAction::List(list)) => run_list(list, json, ctx),
        None => run_export(args, json, ctx),
    }
}

fn run_export(
    args: &ExportArgs,
    json: bool,
    ctx: &Context<'_>,
) -> Result<(ExitCode, String), Failure> {
    let Some(dir) = args.dir.as_deref() else {
        return Err((
            ExitCode::Usage,
            ErrorDocument::usage("no folder given. Run keepers --help."),
        ));
    };
    let options = options(args)?;
    with_data(args.data_dir.as_deref(), args.progress, ctx, |setting| {
        let (scan, shoot) = culled(dir, args.data_dir.as_deref(), args.threads, setting, ctx)?;
        let root = keepers_core::view::absolute_folder(dir);
        let source = export::source_of(&root, &scan, &shoot);
        let plan = export::plan_export(&source, &options, &RealFs).map_err(|e| export_error(&e))?;
        if args.dry_run {
            let text = if json {
                line(&with_schema(PLAN_SCHEMA, plan.document()))
            } else {
                format!("{}\n", plan.document().summary)
            };
            return Ok((ExitCode::Ok, text));
        }
        let report = export::run_export(
            &plan,
            &setting.data,
            &setting.env,
            &RealFs,
            setting.progress,
            &ctx.cancel,
        )
        .map_err(|e| export_error(&e))?;
        let exit = if report.cancelled {
            ExitCode::Cancelled
        } else if !report.errors.is_empty() {
            ExitCode::ExportConflict
        } else {
            ExitCode::Ok
        };
        Ok((exit, report_text(&report, json)))
    })
}

fn run_undo(args: &UndoArgs, json: bool, ctx: &Context<'_>) -> Result<(ExitCode, String), Failure> {
    with_data(args.data_dir.as_deref(), None, ctx, |setting| {
        let report = export::undo_export(&setting.data, &args.export_id, &setting.env, &RealFs)
            .map_err(|e| export_error(&e))?;
        let exit = if report.errors.is_empty() {
            ExitCode::Ok
        } else {
            ExitCode::ExportConflict
        };
        Ok((exit, undo_text(&report, json)))
    })
}

fn run_list(args: &ListArgs, json: bool, ctx: &Context<'_>) -> Result<(ExitCode, String), Failure> {
    with_data(args.data_dir.as_deref(), None, ctx, |setting| {
        let opts = PipelineOptions {
            data_dir: setting.data.clone(),
            threads: 0,
        };
        // The scan names the shoot; nothing is scored.
        let scan = scan_folder(
            &args.dir,
            &opts,
            &setting.env,
            setting.progress,
            &ctx.cancel,
        )
        .map_err(|e| cull_error(&args.dir, &e))?;
        let exports =
            export::list_exports(&setting.data, &scan.shoot_id).map_err(|e| export_error(&e))?;
        let text = if json {
            line(&json!({
                "schema": LIST_SCHEMA,
                "shoot_id": scan.shoot_id,
                "exports": exports,
            }))
        } else {
            exports
                .iter()
                .map(|e| format!("{}\n", export::summary_line(e)))
                .collect()
        };
        Ok((ExitCode::Ok, text))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use keepers_core::env::{CancelToken, FixedClock, Timestamp};
    use keepers_core::export::{ExportFileError, ExportSkip};
    use std::ffi::OsString;

    fn context<'a>(
        env_var: &'a dyn Fn(&str) -> Option<OsString>,
        lines: &'a (dyn Fn(&str) + Send + Sync),
    ) -> Context<'a> {
        let instant: Timestamp = "2026-01-01T00:00:00.000Z".parse().unwrap();
        Context {
            clock: Arc::new(FixedClock(instant)),
            env_var,
            cancel: CancelToken::new(),
            progress_line: lines,
        }
    }

    fn args(dir: &Path, data: &Path) -> ExportArgs {
        ExportArgs {
            action: None,
            dir: Some(dir.to_path_buf()),
            target: Some(TargetArg::Lightroom),
            select: None,
            unrated_pick_stars: 1,
            reject_as: None,
            copy_to: None,
            move_to: None,
            confirm_move: false,
            rejects_to: None,
            sidecars: None,
            dry_run: false,
            data_dir: Some(data.to_path_buf()),
            progress: None,
            threads: 2,
        }
    }

    #[test]
    fn errors_exit_with_their_codes() {
        let cases = [
            (ExportError::DestinationInsideSource, 1),
            (
                ExportError::NotFound {
                    export_id: "x-0001".into(),
                },
                1,
            ),
            (ExportError::Io("x".into()), 1),
            (ExportError::NotEnoughSpace { need: 2, free: 1 }, 6),
            (ExportError::PlanStale, 6),
            (
                ExportError::TargetIsOriginal {
                    path: PathBuf::from("a"),
                },
                6,
            ),
            (
                ExportError::AlreadyUndone {
                    export_id: "x-0001".into(),
                },
                6,
            ),
        ];
        for (err, exit) in cases {
            let (code, doc) = export_error(&err);
            assert_eq!(code.code(), exit, "{err:?}");
            assert_eq!(doc.code, err.code());
            assert_eq!(doc.message, err.to_string());
        }
    }

    #[test]
    fn bad_values_exit_1_before_anything_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let mut a = args(Path::new("no-such-folder"), &data);
        a.select = Some("stars:9".into());
        let (exit, doc) = options(&a).unwrap_err();
        assert_eq!((exit.code(), doc.code.as_str()), (1, "invalid_argument"));
        assert_eq!(
            doc.message,
            "--select takes picks, picks-and-rejects, all or stars:N with N from 1 to 5."
        );
        let mut a = args(Path::new("no-such-folder"), &data);
        a.move_to = Some(tmp.path().join("out"));
        let none = |_: &str| None;
        let discard = |_: &str| {};
        let (exit, doc) = run(&a, true, &context(&none, &discard)).unwrap_err();
        assert_eq!(
            (exit.code(), doc.code.as_str(), doc.message.as_str()),
            (1, "confirm_move_required", "Moving needs --confirm-move.")
        );
        assert!(!data.exists(), "nothing was scanned");
        a.confirm_move = true;
        a.select = Some("stars:3".into());
        a.reject_as = Some(RejectAsArg::Rating);
        a.sidecars = Some(SidecarsArg::Both);
        let o = options(&a).unwrap();
        assert_eq!(o.selection, Selection::Stars(3));
        assert_eq!(o.reject_as, Some(RejectAs::Rating));
        assert_eq!(o.sidecars, Some(SidecarPlace::Both));
        assert_eq!(o.move_to, Some(tmp.path().join("out")));
    }

    #[test]
    fn reports_print_their_sentence_and_one_line_per_error() {
        let report = ExportReport {
            export_id: "5c1f0e9a-0001".into(),
            written: 1,
            merged: 2,
            backed_up: 2,
            copied: 0,
            moved: 3,
            skipped: vec![ExportSkip {
                path: "IMG_0007.CR3".into(),
                code: "sidecar_unreadable".into(),
            }],
            errors: vec![ExportFileError {
                path: "IMG_0001.CR3".into(),
                code: "move_verify_failed".into(),
                message:
                    "IMG_0001.CR3: the copy did not match the original, so the original was kept."
                        .into(),
            }],
            cancelled: false,
        };
        assert_eq!(
            report_text(&report, false),
            "Export 5c1f0e9a-0001: wrote 1 new sidecars, updated 2, copied 0 files, moved 3 files.\n\
             IMG_0001.CR3: IMG_0001.CR3: the copy did not match the original, so the original was kept.\n"
        );
        let doc: serde_json::Value = serde_json::from_str(&report_text(&report, true)).unwrap();
        assert_eq!(doc["schema"], "keepers.export.report/1");
        assert_eq!(doc["moved"], 3);
        let undo = UndoReport {
            export_id: "5c1f0e9a-0001".into(),
            restored: 2,
            removed: 1,
            moved_back: 3,
            errors: Vec::new(),
        };
        assert_eq!(
            undo_text(&undo, false),
            "Export 5c1f0e9a-0001 undone: restored 2, removed 1, moved back 3.\n"
        );
        let doc: serde_json::Value = serde_json::from_str(&undo_text(&undo, true)).unwrap();
        assert_eq!(doc["schema"], "keepers.export.undo/1");
    }

    #[test]
    fn an_unknown_export_is_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let none = |_: &str| None;
        let discard = |_: &str| {};
        let undo = UndoArgs {
            export_id: "5c1f0e9a-0042".into(),
            data_dir: Some(tmp.path().to_path_buf()),
        };
        let (exit, doc) = run_undo(&undo, true, &context(&none, &discard)).unwrap_err();
        assert_eq!(
            (exit.code(), doc.code.as_str(), doc.message.as_str()),
            (1, "not_found", "No export 5c1f0e9a-0042.")
        );
    }
}
