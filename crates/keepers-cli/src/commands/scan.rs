//! `keepers scan <dir>`: every frame of a folder with its EXIF, identity and preview, as the
//! `keepers.scan/1` document (`docs/modules/01-ingest-and-previews.md`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Args, ValueEnum};
use keepers_core::env::{CancelToken, Clock, Env, FsReader};
use keepers_core::error::{ErrorDocument, ExitCode};
use keepers_core::ingest::{
    self, FileError, FrameInfo, Matched, NO_SUPPORTED_FILES_MESSAGE, ScanError, ScanOptions,
    ShootId,
};
use keepers_core::paths::DataDir;
use keepers_core::progress::{Progress, ProgressEvent};
use serde::Serialize;

/// The schema name of the scan document.
pub const SCAN_SCHEMA: &str = "keepers.scan/1";

#[derive(Args, Debug)]
pub struct ScanArgs {
    /// The folder or memory card to scan
    pub dir: PathBuf,

    /// Keep Keepers' data here (default: KEEPERS_DATA_DIR, then the platform's data folder)
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,

    /// Report progress on stderr; `jsonl` prints one JSON object per line
    #[arg(long, value_enum, value_name = "FORMAT")]
    pub progress: Option<ProgressFormat>,

    /// Exit with code 2 when any file was skipped
    #[arg(long)]
    pub strict: bool,
}

/// How progress is reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ProgressFormat {
    /// JSON Lines on stderr.
    Jsonl,
}

/// What the scan command takes from the process.
pub struct Context<'a> {
    /// The clock (fixed in tests and golden cases).
    pub clock: Arc<dyn Clock>,
    /// Reads an environment variable.
    pub env_var: &'a dyn Fn(&str) -> Option<OsString>,
    /// Cancelled by Ctrl-C.
    pub cancel: CancelToken,
    /// Writes one line to stderr, immediately.
    pub progress_line: &'a (dyn Fn(&str) + Send + Sync),
}

/// The operating system family, which decides the default data folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    MacOs,
    OtherUnix,
}

impl Platform {
    pub fn current() -> Platform {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::OtherUnix
        }
    }
}

fn non_empty(value: Option<OsString>) -> Option<PathBuf> {
    value.filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The data and cache roots: `--data-dir`, then `KEEPERS_DATA_DIR`, then the platform default
/// of `docs/ARCHITECTURE.md` §4 (data in the local data folder, cache in the cache folder).
pub fn resolve_data_dir(
    flag: Option<&Path>,
    env_var: &dyn Fn(&str) -> Option<OsString>,
    platform: Platform,
) -> Result<DataDir, ErrorDocument> {
    if let Some(dir) = flag.filter(|d| !d.as_os_str().is_empty()) {
        return Ok(DataDir::under(dir));
    }
    if let Some(dir) = non_empty(env_var("KEEPERS_DATA_DIR")) {
        return Ok(DataDir::under(dir));
    }
    let home = || non_empty(env_var("HOME"));
    let xdg = |name: &str| non_empty(env_var(name)).filter(|p| p.is_absolute());
    let roots = match platform {
        Platform::Windows => non_empty(env_var("LOCALAPPDATA")).map(|base| (base.clone(), base)),
        Platform::MacOs => home().map(|h| {
            let library = h.join("Library");
            (library.join("Application Support"), library.join("Caches"))
        }),
        Platform::OtherUnix => {
            let data =
                xdg("XDG_DATA_HOME").or_else(|| home().map(|h| h.join(".local").join("share")));
            let cache = xdg("XDG_CACHE_HOME").or_else(|| home().map(|h| h.join(".cache")));
            data.zip(cache)
        }
    };
    match roots {
        Some((data, cache)) => Ok(DataDir {
            data: data.join("keepers"),
            cache: cache.join("keepers"),
        }),
        None => Err(ErrorDocument::new(
            "no_data_dir",
            "Could not find a folder for Keepers' data. Pass --data-dir or set KEEPERS_DATA_DIR.",
        )),
    }
}

#[derive(Serialize)]
struct ScanDocument<'a> {
    schema: &'static str,
    shoot_id: &'a ShootId,
    matched: Matched,
    frame_count: usize,
    frames: &'a [FrameInfo],
    errors: &'a [FileError],
}

/// Progress as JSON Lines.
pub struct Jsonl<'a>(pub &'a (dyn Fn(&str) + Send + Sync));

impl Progress for Jsonl<'_> {
    fn report(&self, event: &ProgressEvent) {
        if let Ok(line) = serde_json::to_string(event) {
            (self.0)(&line);
        }
    }
}

/// Discards progress.
pub struct Quiet;

impl Progress for Quiet {
    fn report(&self, _event: &ProgressEvent) {}
}

/// The error document and exit code for a scan that stopped.
pub fn scan_error(dir: &Path, err: &ScanError) -> (ExitCode, ErrorDocument) {
    let doc = match err {
        ScanError::NotAFolder(_) => {
            ErrorDocument::new("not_a_folder", format!("Not a folder: {}", dir.display()))
        }
        ScanError::NoSupportedFiles => {
            ErrorDocument::new("no_supported_files", NO_SUPPORTED_FILES_MESSAGE)
        }
        ScanError::Io(e) => ErrorDocument::new(
            "io",
            format!("The scan could not read the folder or write Keepers' data: {e}"),
        ),
        ScanError::JournalWrite(e) => ErrorDocument::new(
            "journal_write_failed",
            format!(
                "The decision journal could not be written: {e}. Check that the data folder is writable and the disk has space."
            ),
        ),
    };
    (ExitCode::Usage, doc)
}

/// The document printed when Ctrl-C cancelled the scan.
pub fn cancelled() -> ErrorDocument {
    ErrorDocument::new("cancelled", "The scan was cancelled.")
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Runs the command. `Ok` carries the exit code and what to print on stdout.
pub fn run(
    args: &ScanArgs,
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
        threads: 0,
    };
    let jsonl = Jsonl(ctx.progress_line);
    let progress: &dyn Progress = match args.progress {
        Some(ProgressFormat::Jsonl) => &jsonl,
        None => &Quiet,
    };
    let go = || ingest::scan(&args.dir, &opts, &env, progress, &ctx.cancel);
    // Logging is best effort: a data folder that cannot hold a log does not stop the scan.
    let outcome = match keepers_core::logging::file_dispatch(&opts.data_dir) {
        Ok(dispatch) => tracing::dispatcher::with_default(&dispatch, go),
        Err(_) => go(),
    };
    let result = outcome.map_err(|e| scan_error(&args.dir, &e))?;
    if result.cancelled {
        return Err((ExitCode::Cancelled, cancelled()));
    }
    let exit = if args.strict && !result.errors.is_empty() {
        ExitCode::PerFileErrors
    } else {
        ExitCode::Ok
    };
    let text = if json {
        let doc = ScanDocument {
            schema: SCAN_SCHEMA,
            shoot_id: &result.shoot_id,
            matched: result.matched,
            frame_count: result.frames.len(),
            frames: &result.frames,
            errors: &result.errors,
        };
        format!(
            "{}\n",
            serde_json::to_string(&doc).expect("a scan document serialises")
        )
    } else {
        format!(
            "{} in {} shoot {}; {} skipped.\n",
            plural(result.frames.len(), "frame", "frames"),
            if result.matched == Matched::New {
                "new"
            } else {
                "existing"
            },
            result.shoot_id,
            plural(result.errors.len(), "file", "files"),
        )
    };
    Ok((exit, text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::Mutex;

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name: &str| {
            owned
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn data_dir_comes_from_the_flag_then_the_variable_then_the_platform() {
        let env = vars(&[("KEEPERS_DATA_DIR", "from-env"), ("LOCALAPPDATA", "local")]);
        let flag = resolve_data_dir(Some(Path::new("flag")), &env, Platform::Windows).unwrap();
        assert_eq!(flag, DataDir::under("flag"));
        let from_env = resolve_data_dir(None, &env, Platform::Windows).unwrap();
        assert_eq!(from_env, DataDir::under("from-env"));
        let win =
            resolve_data_dir(None, &vars(&[("LOCALAPPDATA", "local")]), Platform::Windows).unwrap();
        assert_eq!(win.data, Path::new("local").join("keepers"));
        assert_eq!(win.cache, Path::new("local").join("keepers"));
        let home = vars(&[("HOME", "h")]);
        let mac = resolve_data_dir(None, &home, Platform::MacOs).unwrap();
        assert_eq!(
            mac.data,
            Path::new("h")
                .join("Library")
                .join("Application Support")
                .join("keepers")
        );
        assert_eq!(
            mac.cache,
            Path::new("h")
                .join("Library")
                .join("Caches")
                .join("keepers")
        );
        let unix = resolve_data_dir(None, &home, Platform::OtherUnix).unwrap();
        assert_eq!(
            unix.data,
            Path::new("h").join(".local").join("share").join("keepers")
        );
        assert_eq!(unix.cache, Path::new("h").join(".cache").join("keepers"));
    }

    #[test]
    fn no_data_folder_is_an_error_document() {
        let none = vars(&[("KEEPERS_DATA_DIR", "")]);
        for platform in [Platform::Windows, Platform::MacOs, Platform::OtherUnix] {
            let err = resolve_data_dir(None, &none, platform).unwrap_err();
            assert_eq!(err.code, "no_data_dir");
            assert_eq!(
                err.message,
                "Could not find a folder for Keepers' data. Pass --data-dir or set KEEPERS_DATA_DIR."
            );
        }
    }

    #[test]
    fn scan_errors_map_to_documents_and_exit_codes() {
        let dir = Path::new("some/where");
        let cases = [
            (ScanError::NotAFolder(dir.to_path_buf()), "not_a_folder", "Not a folder: some/where".to_string()),
            (ScanError::NoSupportedFiles, "no_supported_files", NO_SUPPORTED_FILES_MESSAGE.to_string()),
            (
                ScanError::Io(io::Error::other("disk on fire")),
                "io",
                "The scan could not read the folder or write Keepers' data: disk on fire".to_string(),
            ),
            (
                ScanError::JournalWrite(io::Error::other("read-only")),
                "journal_write_failed",
                "The decision journal could not be written: read-only. Check that the data folder is writable and the disk has space.".to_string(),
            ),
        ];
        for (err, code, message) in cases {
            let (exit, doc) = scan_error(dir, &err);
            assert_eq!(exit, ExitCode::Usage);
            assert_eq!(doc.code, code);
            assert_eq!(doc.message, message);
        }
        let doc = cancelled();
        assert_eq!(
            serde_json::to_string(&doc).unwrap(),
            r#"{"schema":"keepers.error/1","code":"cancelled","message":"The scan was cancelled."}"#
        );
    }

    fn context<'a>(
        env_var: &'a dyn Fn(&str) -> Option<OsString>,
        lines: &'a (dyn Fn(&str) + Send + Sync),
        cancel: CancelToken,
    ) -> Context<'a> {
        let instant: keepers_core::env::Timestamp = "2026-01-01T00:00:00.000Z".parse().unwrap();
        Context {
            clock: Arc::new(keepers_core::env::FixedClock(instant)),
            env_var,
            cancel,
            progress_line: lines,
        }
    }

    fn args(dir: &Path, data: &Path) -> ScanArgs {
        ScanArgs {
            dir: dir.to_path_buf(),
            data_dir: Some(data.to_path_buf()),
            progress: Some(ProgressFormat::Jsonl),
            strict: false,
        }
    }

    #[test]
    fn strict_prints_the_document_then_exits_two_and_progress_is_json_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let photos = tmp.path().join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        std::fs::write(photos.join("broken.cr2"), b"\x89PNG\r\n\x1a\n").unwrap();
        let data = tmp.path().join("data");
        let no_vars = |_: &str| None;
        let seen = Mutex::new(Vec::new());
        let record = |line: &str| seen.lock().unwrap().push(line.to_string());
        let ctx = context(&no_vars, &record, CancelToken::new());
        let mut a = args(&photos, &data);
        let (exit, text) = run(&a, true, &ctx).unwrap();
        assert_eq!(exit, ExitCode::Ok);
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["schema"], SCAN_SCHEMA);
        assert_eq!(doc["frame_count"], 0);
        assert_eq!(doc["errors"][0]["code"], "unsupported_format");
        a.strict = true;
        let (exit, text) = run(&a, true, &ctx).unwrap();
        assert_eq!(exit, ExitCode::PerFileErrors);
        assert!(text.contains("keepers.scan/1"));
        let (_, summary) = run(&a, false, &ctx).unwrap();
        assert_eq!(summary.lines().count(), 1);
        assert!(summary.starts_with("0 frames in new shoot "), "{summary}");
        assert!(summary.ends_with("; 1 file skipped.\n"), "{summary}");
        let lines = seen.into_inner().unwrap();
        for line in &lines {
            serde_json::from_str::<serde_json::Value>(line).unwrap();
        }
        assert_eq!(lines[0], r#"{"event":"stage","stage":"scan","total":1}"#);
        assert_eq!(
            lines[1],
            r#"{"event":"progress","stage":"scan","done":1,"total":1}"#
        );
        assert_eq!(lines[2], r#"{"event":"done","stage":"scan"}"#);
    }

    #[test]
    fn folder_errors_and_cancellation_exit_as_specified() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file.jpg");
        std::fs::write(&file, b"x").unwrap();
        let no_vars = |_: &str| None;
        let discard = |_: &str| {};
        let ctx = context(&no_vars, &discard, CancelToken::new());
        let data = tmp.path().join("data");
        let (exit, doc) = run(&args(&file, &data), true, &ctx).unwrap_err();
        assert_eq!((exit, doc.code.as_str()), (ExitCode::Usage, "not_a_folder"));
        assert_eq!(doc.message, format!("Not a folder: {}", file.display()));
        let empty = tmp.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let (exit, doc) = run(&args(&empty, &data), true, &ctx).unwrap_err();
        assert_eq!(
            (exit, doc.code.as_str()),
            (ExitCode::Usage, "no_supported_files")
        );
        let token = CancelToken::new();
        token.cancel();
        let ctx = context(&no_vars, &discard, token);
        let (exit, doc) = run(&args(tmp.path(), &data), true, &ctx).unwrap_err();
        assert_eq!(
            (exit, doc.code.as_str()),
            (ExitCode::Cancelled, "cancelled")
        );
    }
}
