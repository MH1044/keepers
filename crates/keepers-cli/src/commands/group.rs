//! `keepers group <dir>`: scans the folder exactly as `keepers scan` does, then groups bursts and
//! near-duplicates and cuts the shoot into scenes, and prints the `keepers.groups/1` document
//! (`docs/modules/04-groups-and-duplicates.md`). Without the similarity model or the ONNX
//! Runtime library grouping uses hashes only, one line on stderr says why, and the exit code is 0.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Args, ValueEnum};
use keepers_core::env::{Env, FsReader};
use keepers_core::error::{ErrorDocument, ExitCode};
use keepers_core::group::{
    self, GroupError, GroupOptions, GroupSettings, GroupsResult, SimilarityAvailability, Strictness,
};
use keepers_core::ingest::{self, ScanOptions, ShootCache};
use keepers_core::models::Models;
use keepers_core::progress::Progress;

use super::faces::runtime_candidates;
use super::models::resolve_models_dir;
use super::scan::{
    self, Context, Jsonl, Platform, ProgressFormat, Quiet, resolve_data_dir, scan_error,
};

/// The longest burst gap `--gap` takes, in seconds.
const MAX_GAP_S: f64 = 60.0;

/// How alike frames must be to share a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum StrictnessArg {
    /// Group more: frames need only look alike.
    Loose,
    /// The default.
    Normal,
    /// Group less: frames must be nearly identical.
    Strict,
}

impl From<StrictnessArg> for Strictness {
    fn from(s: StrictnessArg) -> Strictness {
        match s {
            StrictnessArg::Loose => Strictness::Loose,
            StrictnessArg::Normal => Strictness::Normal,
            StrictnessArg::Strict => Strictness::Strict,
        }
    }
}

#[derive(Args, Debug)]
pub struct GroupArgs {
    /// The folder or memory card to group
    pub dir: PathBuf,

    /// How alike frames must be to share a group
    #[arg(long, value_enum, value_name = "LEVEL", default_value_t = StrictnessArg::Normal)]
    pub strictness: StrictnessArg,

    /// Neighbouring frames at most this many seconds apart are a burst (0 to 60, default 2.0)
    // Taken as text so that any value out of range, negative ones included, gets the one message.
    #[arg(long, value_name = "SECONDS", allow_hyphen_values = true)]
    pub gap: Option<String>,

    /// Keep Keepers' data here (default: KEEPERS_DATA_DIR, then the platform's data folder)
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,

    /// Report progress on stderr; `jsonl` prints one JSON object per line
    #[arg(long, value_enum, value_name = "FORMAT")]
    pub progress: Option<ProgressFormat>,

    /// Worker threads (0: one per logical CPU; at most 2 when grouping by similarity)
    #[arg(long, value_name = "N", default_value_t = 0)]
    pub threads: usize,
}

/// The burst gap in seconds: 2.0 when not given, else a number from 0 to 60.
pub fn parse_gap(value: Option<&str>) -> Result<f64, ErrorDocument> {
    let Some(text) = value else {
        return Ok(GroupSettings::default().burst_gap_s);
    };
    match text.parse::<f64>() {
        // `-0` is 0: the settings hash must not tell them apart.
        Ok(gap) if (0.0..=MAX_GAP_S).contains(&gap) => Ok(if gap == 0.0 { 0.0 } else { gap }),
        _ => Err(ErrorDocument::usage(format!(
            "--gap must be a number of seconds from 0 to 60, not '{text}'."
        ))),
    }
}

/// The document printed when Ctrl-C cancelled grouping (a cancelled scan prints the scan's).
pub fn cancelled() -> ErrorDocument {
    ErrorDocument::new("cancelled", "Grouping was cancelled.")
}

/// The error document and exit code for grouping that stopped.
pub fn group_error(err: &GroupError) -> (ExitCode, ErrorDocument) {
    match err {
        GroupError::Cache(_) => (ExitCode::Usage, ErrorDocument::new("io", err.to_string())),
        GroupError::Model(_) => (
            ExitCode::Internal,
            ErrorDocument::new("model_failed", err.to_string()),
        ),
    }
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The line printed without `--json`:
/// `G groups, S singletons, N scenes; grouped by clip similarity|hash only.`
pub fn summary_line(doc: &serde_json::Value) -> String {
    let len = |key: &str| doc[key].as_array().map_or(0, Vec::len) as u64;
    let by = if doc["grouping"] == "clip" {
        "clip similarity"
    } else {
        "hash only"
    };
    format!(
        "{}, {}, {}; grouped by {by}.\n",
        count(len("groups"), "group", "groups"),
        count(
            doc["singletons"].as_u64().unwrap_or(0),
            "singleton",
            "singletons"
        ),
        count(len("scenes"), "scene", "scenes"),
    )
}

/// Scans, groups and builds the document.
fn scan_and_group(
    args: &GroupArgs,
    settings: &GroupSettings,
    opts: &ScanOptions,
    env: &Env,
    models: &Models,
    progress: &dyn Progress,
    ctx: &Context<'_>,
) -> Result<(serde_json::Value, SimilarityAvailability), (ExitCode, ErrorDocument)> {
    let scanned = ingest::scan(&args.dir, opts, env, progress, &ctx.cancel)
        .map_err(|e| scan_error(&args.dir, &e))?;
    if scanned.cancelled {
        return Err((ExitCode::Cancelled, scan::cancelled()));
    }
    let result = if scanned.frames.is_empty() {
        // Nothing to group: no cache is opened, and the document lists the scan's errors.
        GroupsResult::empty(models.similarity_availability(), settings)
    } else {
        let fail = |e: GroupError| group_error(&e);
        let cache = ShootCache::open(&opts.data_dir, &scanned.shoot_id, env)
            .map_err(|e| fail(GroupError::Cache(e)))?;
        let group_opts = GroupOptions {
            threads: args.threads,
        };
        let result =
            group::group_shoot_with(&cache, settings, models, &group_opts, progress, &ctx.cancel)
                .map_err(fail)?;
        if result.cancelled {
            return Err((ExitCode::Cancelled, cancelled()));
        }
        result
    };
    let availability = result.availability.clone();
    Ok((group::groups_document(&scanned, &result), availability))
}

/// Runs the command. `Ok` carries the exit code and what to print on stdout; when grouping is
/// limited to hashes, its one-line reason goes to stderr after the run.
pub fn run(
    args: &GroupArgs,
    json: bool,
    ctx: &Context<'_>,
) -> Result<(ExitCode, String), (ExitCode, ErrorDocument)> {
    let burst_gap_s = parse_gap(args.gap.as_deref()).map_err(|doc| (ExitCode::Usage, doc))?;
    let settings = GroupSettings {
        strictness: args.strictness.into(),
        burst_gap_s,
        ..GroupSettings::default()
    };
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
    let go = || scan_and_group(args, &settings, &opts, &env, &models, progress, ctx);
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
            serde_json::to_string(&doc).expect("a groups document serialises")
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

    fn args(dir: &Path, data: &Path) -> GroupArgs {
        GroupArgs {
            dir: dir.to_path_buf(),
            strictness: StrictnessArg::Normal,
            gap: None,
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
    fn errors_map_to_documents() {
        let (exit, doc) = group_error(&GroupError::Cache(CacheError::Io(io::Error::other(
            "disk on fire",
        ))));
        assert_eq!(exit, ExitCode::Usage);
        assert_eq!(exit.code(), 1);
        assert_eq!(
            serde_json::to_string(&doc).unwrap(),
            r#"{"schema":"keepers.error/1","code":"io","message":"Grouping could not read or write Keepers' data: disk on fire"}"#
        );
        let (exit, doc) = group_error(&GroupError::Model("bad shape".into()));
        assert_eq!(exit.code(), 10);
        assert_eq!(
            serde_json::to_string(&doc).unwrap(),
            r#"{"schema":"keepers.error/1","code":"model_failed","message":"The similarity model failed to run: bad shape"}"#
        );
        assert_eq!(ExitCode::Cancelled.code(), 5);
        assert_eq!(
            serde_json::to_string(&cancelled()).unwrap(),
            r#"{"schema":"keepers.error/1","code":"cancelled","message":"Grouping was cancelled."}"#
        );
    }

    #[test]
    fn the_gap_is_a_number_of_seconds_from_0_to_60() {
        assert_eq!(parse_gap(None).unwrap(), 2.0);
        for (text, want) in [
            ("0", 0.0),
            ("0.5", 0.5),
            ("60", 60.0),
            ("2", 2.0),
            ("1e1", 10.0),
        ] {
            assert_eq!(parse_gap(Some(text)).unwrap(), want, "{text}");
        }
        let zero = parse_gap(Some("-0")).unwrap();
        assert!(zero == 0.0 && zero.is_sign_positive());
        for text in ["60.5", "-1", "abc", "", "NaN", "inf", "2s", " 2"] {
            let doc = parse_gap(Some(text)).unwrap_err();
            assert_eq!(doc.code, "usage", "{text}");
            assert_eq!(
                doc.message,
                format!("--gap must be a number of seconds from 0 to 60, not '{text}'."),
            );
        }
    }

    #[test]
    fn the_summary_line_counts_in_words() {
        let doc = serde_json::json!({"grouping": "hash_only", "groups": [{}],
            "singletons": 1, "scenes": [{}]});
        assert_eq!(
            summary_line(&doc),
            "1 group, 1 singleton, 1 scene; grouped by hash only.\n"
        );
        let doc = serde_json::json!({"grouping": "clip", "groups": [{}, {}, {}, {}],
            "singletons": 0, "scenes": [{}, {}]});
        assert_eq!(
            summary_line(&doc),
            "4 groups, 0 singletons, 2 scenes; grouped by clip similarity.\n"
        );
        let doc = serde_json::json!({"grouping": "hash_only", "groups": [],
            "singletons": 3, "scenes": []});
        assert_eq!(
            summary_line(&doc),
            "0 groups, 3 singletons, 0 scenes; grouped by hash only.\n"
        );
    }

    #[test]
    fn without_the_model_frames_are_grouped_by_hash_with_one_line_on_stderr() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let none = |_: &str| None;
        let lines = Mutex::new(Vec::new());
        let record = |line: &str| lines.lock().unwrap().push(line.to_string());
        let ctx = context(&none, &record, CancelToken::new());
        let (exit, text) = run(&args(&cc0(), &data), true, &ctx).unwrap();
        assert_eq!(exit, ExitCode::Ok);
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["schema"], "keepers.groups/1");
        assert_eq!(doc["grouping"], "hash_only");
        assert_eq!(doc["settings_hash"], "8d543f4ea86421a4");
        let frames = doc["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 11);
        assert_eq!(doc["summary"]["frames"], 11);
        assert_eq!(doc["summary"]["recomputed"], 11);
        assert_eq!(
            lines.lock().unwrap().clone(),
            [
                "Grouping by similarity is limited: the similarity model is not installed. Download it with `keepers models download --group similarity` for better groups."
            ]
        );

        // The same folder again, as text and with another strictness: nothing is recomputed.
        lines.lock().unwrap().clear();
        let strict = GroupArgs {
            strictness: StrictnessArg::Strict,
            gap: Some("0.5".into()),
            ..args(&cc0(), &data)
        };
        let (_, again) = run(&strict, true, &ctx).unwrap();
        let again: serde_json::Value = serde_json::from_str(&again).unwrap();
        assert_eq!(again["summary"]["recomputed"], 0);
        assert_ne!(again["settings_hash"], doc["settings_hash"]);
        let (_, line) = run(&args(&cc0(), &data), false, &ctx).unwrap();
        assert_eq!(line, summary_line(&doc));
        assert!(line.ends_with("; grouped by hash only.\n"), "{line}");
        assert_eq!(lines.lock().unwrap().len(), 2, "one line per run");
    }

    #[test]
    fn a_bad_gap_exits_1_before_anything_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let none = |_: &str| None;
        let discard = |_: &str| {};
        let ctx = context(&none, &discard, CancelToken::new());
        let bad = GroupArgs {
            gap: Some("61".into()),
            ..args(&cc0(), &data)
        };
        let (exit, doc) = run(&bad, true, &ctx).unwrap_err();
        assert_eq!((exit, doc.code.as_str()), (ExitCode::Usage, "usage"));
        assert_eq!(
            doc.message,
            "--gap must be a number of seconds from 0 to 60, not '61'."
        );
        assert!(!data.exists(), "nothing was scanned");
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
        assert_eq!(doc["groups"], serde_json::json!([]));
        assert_eq!(doc["scenes"], serde_json::json!([]));
        assert_eq!(doc["singletons"], 0);
        assert_eq!(doc["errors"][0]["code"], "unsupported_format");
        assert_eq!(
            doc["summary"],
            serde_json::json!({"frames": 0, "recomputed": 0})
        );
        assert!(!data.join("cache").join("shoots").exists(), "no cache");
        let (_, line) = run(&args(&photos, &data), false, &ctx).unwrap();
        assert_eq!(
            line,
            "0 groups, 0 singletons, 0 scenes; grouped by hash only.\n"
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

    /// Design notes "CLI": a Ctrl-C that arrives with the first progress line after the scan's
    /// `done` stops the group stage; the command exits 5 with the `cancelled` document, and no
    /// stage after the scan reports `done`.
    #[test]
    fn a_group_stage_cancelled_by_ctrl_c_exits_5_with_the_cancelled_document() {
        const SCAN_DONE: &str = r#"{"event":"done","stage":"scan"}"#;
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let none = |_: &str| None;
        let token = CancelToken::new();
        let ctrl_c = token.clone();
        let seen: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let cancel_after_scan = |line: &str| {
            let mut lines = seen.lock().unwrap();
            if lines.iter().any(|l| l == SCAN_DONE) {
                ctrl_c.cancel();
            }
            lines.push(line.to_string());
        };
        let ctx = context(&none, &cancel_after_scan, token);
        let group_args = GroupArgs {
            progress: Some(ProgressFormat::Jsonl),
            threads: 1,
            ..args(&cc0(), &data)
        };
        let (exit, doc) = run(&group_args, true, &ctx).unwrap_err();
        assert_eq!(exit.code(), 5);
        assert_eq!(
            serde_json::to_string(&doc).unwrap(),
            r#"{"schema":"keepers.error/1","code":"cancelled","message":"Grouping was cancelled."}"#
        );
        let lines = seen.lock().unwrap();
        let scan_done = lines.iter().position(|l| l == SCAN_DONE).unwrap();
        let after = &lines[scan_done + 1..];
        assert!(!after.is_empty(), "the group stage started: {lines:?}");
        assert!(
            !after.iter().any(|l| l.contains(r#""event":"done""#)),
            "a cancelled group stage sends no done event: {lines:?}"
        );
    }
}
