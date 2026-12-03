//! `keepers score <dir>`: scans the folder exactly as `keepers scan` does, then scores every frame
//! with the built-in scorers and prints the `keepers.scores/1` document
//! (`docs/modules/02-technical-scores.md`).

use std::path::PathBuf;
use std::sync::Arc;

use clap::Args;
use keepers_core::env::{Env, FsReader};
use keepers_core::error::{ErrorDocument, ExitCode};
use keepers_core::ingest::{self, ScanOptions, ShootCache};
use keepers_core::progress::Progress;
use keepers_core::score::{
    self, DocumentError, DocumentSummary, SCORES_SCHEMA, ScoreError, ScoreOptions, ScoresDocument,
};

use super::scan::{
    self, Context, Jsonl, Platform, ProgressFormat, Quiet, resolve_data_dir, scan_error,
};

#[derive(Args, Debug)]
pub struct ScoreArgs {
    /// The folder or memory card to score
    pub dir: PathBuf,

    /// Keep Keepers' data here (default: KEEPERS_DATA_DIR, then the platform's data folder)
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,

    /// Report progress on stderr; `jsonl` prints one JSON object per line
    #[arg(long, value_enum, value_name = "FORMAT")]
    pub progress: Option<ProgressFormat>,

    /// Worker threads for scoring (0: one per logical CPU)
    #[arg(long, value_name = "N", default_value_t = 0)]
    pub threads: usize,
}

/// The document printed when Ctrl-C cancelled scoring (a cancelled scan prints the scan's).
pub fn cancelled() -> ErrorDocument {
    ErrorDocument::new("cancelled", "Scoring was cancelled.")
}

/// The error document and exit code for scoring that stopped.
pub fn score_error(err: &ScoreError) -> (ExitCode, ErrorDocument) {
    match err {
        ScoreError::Cache(_) => (ExitCode::Usage, ErrorDocument::new("io", err.to_string())),
    }
}

/// The line printed without `--json`: `S of F frames scored, R recomputed; E errors.`
pub fn summary_line(doc: &ScoresDocument) -> String {
    let s = &doc.summary;
    let errors = doc.errors.len();
    format!(
        "{} of {} {} scored, {} recomputed; {} {}.\n",
        s.scored,
        s.frames,
        if s.frames == 1 { "frame" } else { "frames" },
        s.recomputed,
        errors,
        if errors == 1 { "error" } else { "errors" },
    )
}

/// Scans, scores and builds the document.
fn scan_and_score(
    args: &ScoreArgs,
    opts: &ScanOptions,
    env: &Env,
    progress: &dyn Progress,
    ctx: &Context<'_>,
) -> Result<ScoresDocument, (ExitCode, ErrorDocument)> {
    let scanned = ingest::scan(&args.dir, opts, env, progress, &ctx.cancel)
        .map_err(|e| scan_error(&args.dir, &e))?;
    if scanned.cancelled {
        return Err((ExitCode::Cancelled, scan::cancelled()));
    }
    if scanned.frames.is_empty() {
        // Nothing to score: no cache is opened, and the document lists the scan's errors.
        let mut errors: Vec<DocumentError> =
            scanned.errors.iter().map(DocumentError::from).collect();
        errors.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.code.cmp(&b.code)));
        return Ok(ScoresDocument {
            schema: SCORES_SCHEMA,
            shoot_id: scanned.shoot_id,
            frames: Vec::new(),
            errors,
            summary: DocumentSummary::default(),
        });
    }
    let fail = |e: ScoreError| score_error(&e);
    let cache = ShootCache::open(&opts.data_dir, &scanned.shoot_id, env)
        .map_err(|e| fail(ScoreError::Cache(e)))?;
    let scorers = score::builtin_scorers();
    let score_opts = ScoreOptions {
        threads: args.threads,
    };
    let summary =
        score::score_shoot(&cache, &scorers, &score_opts, progress, &ctx.cancel).map_err(fail)?;
    if summary.cancelled {
        return Err((ExitCode::Cancelled, cancelled()));
    }
    score::scores_document(&cache, &scorers, &summary, &scanned.errors).map_err(fail)
}

/// Runs the command. `Ok` carries the exit code and what to print on stdout. Frames that could
/// not be scored are listed in the document and still exit 0.
pub fn run(
    args: &ScoreArgs,
    json: bool,
    ctx: &Context<'_>,
) -> Result<(ExitCode, String), (ExitCode, ErrorDocument)> {
    let data_dir = resolve_data_dir(args.data_dir.as_deref(), ctx.env_var, Platform::current())
        .map_err(|doc| (ExitCode::Usage, doc))?;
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
    let go = || scan_and_score(args, &opts, &env, progress, ctx);
    // Logging is best effort, as for the scan.
    let doc = match keepers_core::logging::file_dispatch(&opts.data_dir) {
        Ok(dispatch) => tracing::dispatcher::with_default(&dispatch, go),
        Err(_) => go(),
    }?;
    let text = if json {
        format!(
            "{}\n",
            serde_json::to_string(&doc).expect("a scores document serialises")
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
    use keepers_core::ingest::ShootId;
    use std::ffi::OsString;
    use std::io;
    use std::path::Path;
    use std::sync::Mutex;

    fn doc(frames: u32, scored: u32, recomputed: u32, errors: usize) -> ScoresDocument {
        let error = DocumentError {
            path: "a.jpg".into(),
            code: "preview_decode_failed".into(),
            message: "a.jpg: the embedded preview could not be decoded; not scored.".into(),
        };
        ScoresDocument {
            schema: SCORES_SCHEMA,
            shoot_id: ShootId("0".repeat(32)),
            frames: Vec::new(),
            errors: vec![error; errors],
            summary: DocumentSummary {
                frames,
                scored,
                recomputed,
            },
        }
    }

    #[test]
    fn the_summary_line_counts_in_words() {
        assert_eq!(
            summary_line(&doc(6, 6, 6, 0)),
            "6 of 6 frames scored, 6 recomputed; 0 errors.\n"
        );
        assert_eq!(
            summary_line(&doc(1, 1, 0, 1)),
            "1 of 1 frame scored, 0 recomputed; 1 error.\n"
        );
        assert_eq!(
            summary_line(&doc(3, 1, 1, 2)),
            "1 of 3 frames scored, 1 recomputed; 2 errors.\n"
        );
        assert_eq!(
            summary_line(&doc(0, 0, 0, 1)),
            "0 of 0 frames scored, 0 recomputed; 1 error.\n"
        );
    }

    #[test]
    fn cancelled_and_io_documents_follow_the_messages_table() {
        assert_eq!(
            serde_json::to_string(&cancelled()).unwrap(),
            r#"{"schema":"keepers.error/1","code":"cancelled","message":"Scoring was cancelled."}"#
        );
        let err = ScoreError::Cache(CacheError::Io(io::Error::other("disk on fire")));
        let (exit, doc) = score_error(&err);
        assert_eq!(exit, ExitCode::Usage);
        assert_eq!(exit.code(), 1);
        assert_eq!(
            serde_json::to_string(&doc).unwrap(),
            r#"{"schema":"keepers.error/1","code":"io","message":"Scoring could not read or write Keepers' data: disk on fire"}"#
        );
    }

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

    fn args(dir: &Path, data: &Path) -> ScoreArgs {
        ScoreArgs {
            dir: dir.to_path_buf(),
            data_dir: Some(data.to_path_buf()),
            progress: Some(ProgressFormat::Jsonl),
            threads: 2,
        }
    }

    #[test]
    fn a_folder_without_usable_frames_prints_an_empty_document() {
        let tmp = tempfile::tempdir().unwrap();
        let photos = tmp.path().join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        std::fs::write(photos.join("broken.cr2"), b"\x89PNG\r\n\x1a\n").unwrap();
        let data = tmp.path().join("data");
        let no_vars = |_: &str| None;
        let seen = Mutex::new(Vec::new());
        let record = |line: &str| seen.lock().unwrap().push(line.to_string());
        let ctx = context(&no_vars, &record, CancelToken::new());
        let (exit, text) = run(&args(&photos, &data), true, &ctx).unwrap();
        assert_eq!(exit, ExitCode::Ok);
        let printed: serde_json::Value = serde_json::from_str(&text).unwrap();
        let keys: Vec<&str> = printed
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["schema", "shoot_id", "frames", "errors", "summary"]);
        assert_eq!(printed["schema"], SCORES_SCHEMA);
        assert_eq!(printed["frames"], serde_json::json!([]));
        assert_eq!(printed["errors"][0]["path"], "broken.cr2");
        assert_eq!(printed["errors"][0]["code"], "unsupported_format");
        assert_eq!(
            printed["summary"],
            serde_json::json!({"frames": 0, "scored": 0, "recomputed": 0})
        );
        assert!(!data.join("cache").join("shoots").exists(), "no cache");
        // The scan's progress, and no score stage.
        {
            let lines = seen.lock().unwrap();
            assert_eq!(
                lines.first().unwrap(),
                r#"{"event":"stage","stage":"scan","total":1}"#
            );
            assert_eq!(lines.last().unwrap(), r#"{"event":"done","stage":"scan"}"#);
            assert!(lines.iter().all(|l| !l.contains("\"score\"")));
        }
        let (_, line) = run(&args(&photos, &data), false, &ctx).unwrap();
        assert_eq!(line, "0 of 0 frames scored, 0 recomputed; 1 error.\n");
    }

    /// A file of the generated fixtures (`tests/fixtures/gen`), which the fixture step writes
    /// before the tests run.
    fn generated(set: &str, file: &str) -> PathBuf {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("gen")
            .join(set)
            .join(file);
        assert!(
            path.is_file(),
            "{} is missing; run the fixture generator (docs/TESTING.md §2)",
            path.display()
        );
        path
    }

    #[test]
    fn a_score_stage_cancelled_by_ctrl_c_exits_5_with_the_cancelled_document() {
        let tmp = tempfile::tempdir().unwrap();
        let photos = tmp.path().join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        std::fs::copy(
            generated("exposure", "ramp_ev_0.jpg"),
            photos.join("ramp_ev_0.jpg"),
        )
        .unwrap();
        let data = tmp.path().join("data");
        let no_vars = |_: &str| None;
        let token = CancelToken::new();
        let ctrl_c = token.clone();
        let seen = Mutex::new(Vec::new());
        // Ctrl-C arrives as the score stage starts, after the scan has finished.
        let cancel_at_score = |line: &str| {
            if line.contains(r#""stage":"score""#) {
                ctrl_c.cancel();
            }
            seen.lock().unwrap().push(line.to_string());
        };
        let ctx = context(&no_vars, &cancel_at_score, token);
        let (exit, doc) = run(&args(&photos, &data), true, &ctx).unwrap_err();
        assert_eq!(exit, ExitCode::Cancelled);
        assert_eq!(exit.code(), 5);
        assert_eq!(
            serde_json::to_string(&doc).unwrap(),
            r#"{"schema":"keepers.error/1","code":"cancelled","message":"Scoring was cancelled."}"#
        );
        let lines = seen.lock().unwrap();
        assert!(
            lines
                .iter()
                .any(|l| l == r#"{"event":"done","stage":"scan"}"#),
            "the scan finished first: {lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l == r#"{"event":"done","stage":"score"}"#),
            "a cancelled score stage sends no done event: {lines:?}"
        );
    }

    #[test]
    fn scan_errors_and_a_cancelled_scan_exit_as_the_scan_does() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file.jpg");
        std::fs::write(&file, b"x").unwrap();
        let data = tmp.path().join("data");
        let no_vars = |_: &str| None;
        let discard = |_: &str| {};
        let ctx = context(&no_vars, &discard, CancelToken::new());
        let (exit, doc) = run(&args(&file, &data), true, &ctx).unwrap_err();
        assert_eq!((exit, doc.code.as_str()), (ExitCode::Usage, "not_a_folder"));
        let token = CancelToken::new();
        token.cancel();
        let ctx = context(&no_vars, &discard, token);
        let (exit, doc) = run(&args(tmp.path(), &data), true, &ctx).unwrap_err();
        assert_eq!(exit, ExitCode::Cancelled);
        assert_eq!(doc.message, "The scan was cancelled.");
    }
}
