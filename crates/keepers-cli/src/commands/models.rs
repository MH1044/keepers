//! `keepers models list|download|verify`: the model registry's rows with their size, licence and
//! state, as the `keepers.models/1` document (`docs/modules/03-faces-and-eyes.md`). Only
//! `download` reaches the network, and only for the registry's URLs.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand, ValueEnum};
use keepers_core::env::CancelToken;
use keepers_core::error::{ErrorDocument, ExitCode};
use keepers_core::models::{self, Group, HttpGet, ModelError, ModelsDocument, Registry, UreqHttp};
use keepers_core::progress::Progress;

use super::scan::{Context, Jsonl, Platform, ProgressFormat, Quiet, resolve_data_dir};

#[derive(Args, Debug)]
pub struct ModelsArgs {
    #[command(subcommand)]
    pub action: ModelsAction,
}

#[derive(Subcommand, Debug)]
pub enum ModelsAction {
    /// List every model with its size, licence and whether it is installed and verified
    List(FolderArgs),
    /// Download the models of a group that are not verified yet, checking each checksum
    Download(DownloadArgs),
    /// Check every installed model against its checksum again
    Verify(FolderArgs),
}

#[derive(Args, Debug)]
pub struct FolderArgs {
    /// Keep Keepers' data here; models go to its `models` folder unless KEEPERS_MODELS_DIR is set
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct DownloadArgs {
    #[command(flatten)]
    pub folder: FolderArgs,

    /// Which models: `faces` (eye checks), `similarity` (grouping by content) or `all`
    #[arg(long, value_enum, value_name = "GROUP", default_value = "faces")]
    pub group: GroupArg,

    /// Report progress on stderr; `jsonl` prints one JSON object per line
    #[arg(long, value_enum, value_name = "FORMAT")]
    pub progress: Option<ProgressFormat>,
}

/// The `--group` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum GroupArg {
    Faces,
    Similarity,
    All,
}

impl From<GroupArg> for Group {
    fn from(g: GroupArg) -> Group {
        match g {
            GroupArg::Faces => Group::Faces,
            GroupArg::Similarity => Group::Similarity,
            GroupArg::All => Group::All,
        }
    }
}

fn non_empty(value: Option<OsString>) -> Option<PathBuf> {
    value.filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The models folder: `KEEPERS_MODELS_DIR` when set, else `<data>/models` (`--data-dir`, then
/// `KEEPERS_DATA_DIR`, then the platform's data folder).
pub fn resolve_models_dir(
    data_dir: Option<&Path>,
    env_var: &dyn Fn(&str) -> Option<OsString>,
    platform: Platform,
) -> Result<PathBuf, ErrorDocument> {
    if let Some(dir) = non_empty(env_var("KEEPERS_MODELS_DIR")) {
        return Ok(dir);
    }
    Ok(resolve_data_dir(data_dir, env_var, platform)?.models_dir())
}

/// The error document and exit code of a failed download or verification: 3, or 5 when
/// cancelled.
pub fn model_error(err: &ModelError) -> (ExitCode, ErrorDocument) {
    let exit = match err {
        ModelError::Cancelled => ExitCode::Cancelled,
        _ => ExitCode::SetupNeeded,
    };
    (exit, ErrorDocument::new(err.code(), err.to_string()))
}

/// Megabytes with one decimal, the way sizes are shown before a download.
fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

/// One line per model without `--json`.
pub fn text_lines(doc: &ModelsDocument) -> String {
    let mut out = String::new();
    for m in &doc.models {
        let state = match (m.installed, m.verified) {
            (false, _) => "not installed",
            (true, false) => "installed, not verified",
            (true, true) => "installed and verified",
        };
        let group = serde_json::to_value(m.group).expect("a group serialises");
        let task = serde_json::to_value(m.task).expect("a task serialises");
        out.push_str(&format!(
            "{}: {}, group {}, {}, {}; {}.\n",
            m.id,
            task.as_str().unwrap_or_default().replace('_', " "),
            group.as_str().unwrap_or_default(),
            megabytes(m.size_bytes),
            m.licence,
            state
        ));
    }
    out
}

fn print(doc: &ModelsDocument, json: bool) -> String {
    if json {
        format!(
            "{}\n",
            serde_json::to_string(doc).expect("a models document serialises")
        )
    } else {
        text_lines(doc)
    }
}

/// The line on stderr before a model is fetched, so its size is shown before the bytes arrive.
pub fn downloading_line(id: &str, size_bytes: u64) -> String {
    format!("Downloading {id} ({}).", megabytes(size_bytes))
}

/// Downloads every row of `group` that is not verified. An installed file is hashed first, so a
/// file put there by hand is recorded rather than fetched again; a damaged one is replaced. Each
/// fetch is announced on `stderr_line` with the model's size first.
pub fn download_group(
    registry: &Registry,
    dir: &Path,
    group: Group,
    http: &dyn HttpGet,
    progress: &dyn Progress,
    cancel: &CancelToken,
    stderr_line: &dyn Fn(&str),
) -> Result<(), ModelError> {
    let state = models::status(registry, dir);
    for entry in registry.group(group) {
        let Some(now) = state.iter().find(|s| s.id == entry.id) else {
            continue;
        };
        if now.verified {
            continue;
        }
        if now.installed {
            match models::verify(entry, dir) {
                Ok(()) => continue,
                Err(ModelError::Damaged { .. }) => {}
                Err(e) => return Err(e),
            }
        }
        stderr_line(&downloading_line(&entry.id, entry.size_bytes));
        models::download(entry, dir, http, progress, cancel)?;
    }
    Ok(())
}

/// Hashes every installed model; each mismatch is one line on stderr. Returns whether all
/// matched.
fn verify_installed(registry: &Registry, dir: &Path, stderr_line: &dyn Fn(&str)) -> bool {
    let mut all_good = true;
    for (entry, state) in registry.models.iter().zip(models::status(registry, dir)) {
        if !state.installed {
            continue;
        }
        if let Err(e) = models::verify(entry, dir) {
            stderr_line(&e.to_string());
            all_good = false;
        }
    }
    all_good
}

/// Runs the command with the given HTTP client (the real one in `run`).
pub fn run_with_http(
    args: &ModelsArgs,
    json: bool,
    ctx: &Context<'_>,
    http: &dyn Fn() -> Box<dyn HttpGet>,
) -> Result<(ExitCode, String), (ExitCode, ErrorDocument)> {
    let folder = match &args.action {
        ModelsAction::List(f) | ModelsAction::Verify(f) => f,
        ModelsAction::Download(d) => &d.folder,
    };
    let dir = resolve_models_dir(folder.data_dir.as_deref(), ctx.env_var, Platform::current())
        .map_err(|doc| (ExitCode::Usage, doc))?;
    let registry = Registry::builtin();
    match &args.action {
        ModelsAction::List(_) => Ok((
            ExitCode::Ok,
            print(&ModelsDocument::of(&registry, &dir), json),
        )),
        ModelsAction::Verify(_) => {
            let line = |text: &str| (ctx.progress_line)(text);
            let all_good = verify_installed(&registry, &dir, &line);
            let exit = if all_good {
                ExitCode::Ok
            } else {
                ExitCode::SetupNeeded
            };
            Ok((exit, print(&ModelsDocument::of(&registry, &dir), json)))
        }
        ModelsAction::Download(d) => {
            let jsonl = Jsonl(ctx.progress_line);
            let progress: &dyn Progress = match d.progress {
                Some(ProgressFormat::Jsonl) => &jsonl,
                None => &Quiet,
            };
            let client = http();
            let line = |text: &str| (ctx.progress_line)(text);
            download_group(
                &registry,
                &dir,
                d.group.into(),
                client.as_ref(),
                progress,
                &ctx.cancel,
                &line,
            )
            .map_err(|e| model_error(&e))?;
            Ok((
                ExitCode::Ok,
                print(&ModelsDocument::of(&registry, &dir), json),
            ))
        }
    }
}

/// Runs the command. `Ok` carries the exit code and what to print on stdout.
pub fn run(
    args: &ModelsArgs,
    json: bool,
    ctx: &Context<'_>,
) -> Result<(ExitCode, String), (ExitCode, ErrorDocument)> {
    run_with_http(args, json, ctx, &|| Box::new(UreqHttp::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use keepers_core::env::{FixedClock, Timestamp};
    use keepers_core::models::{HttpError, HttpResponse, ModelEntry, ModelInput, Task};
    use keepers_core::progress::NoProgress;
    use std::io;
    use std::sync::{Arc, Mutex};

    /// SHA-256 of "abc", the FIPS 180-4 example, which the tiny model below consists of.
    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    /// Answers every request the same way and counts the requests.
    struct Fake {
        answer: Box<dyn Fn() -> Result<HttpResponse, HttpError> + Send + Sync>,
        calls: Mutex<u32>,
    }

    impl HttpGet for Fake {
        fn get(&self, _url: &str, _offset: u64) -> Result<HttpResponse, HttpError> {
            *self.calls.lock().unwrap() += 1;
            (self.answer)()
        }
    }

    fn serving(bytes: &'static [u8]) -> Fake {
        Fake {
            answer: Box::new(move || {
                Ok(HttpResponse {
                    status: 200,
                    body: Box::new(bytes),
                })
            }),
            calls: Mutex::new(0),
        }
    }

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

    fn folder(data: &Path) -> FolderArgs {
        FolderArgs {
            data_dir: Some(data.to_path_buf()),
        }
    }

    #[test]
    fn errors_map_to_codes_messages_and_exit_codes() {
        let cases = [
            (
                ModelError::Offline,
                ExitCode::SetupNeeded,
                "offline",
                "Could not download models: no connection.",
            ),
            (
                ModelError::ChecksumMismatch { id: "m".into() },
                ExitCode::SetupNeeded,
                "checksum_mismatch",
                "The download of m did not match its checksum and was deleted. Try again.",
            ),
            (
                ModelError::Http {
                    id: "m".into(),
                    code: 404,
                },
                ExitCode::SetupNeeded,
                "http",
                "Could not download m: the server answered 404.",
            ),
            (
                ModelError::Io(io::Error::other("disk full")),
                ExitCode::SetupNeeded,
                "io",
                "The models folder could not be read or written: disk full",
            ),
            (
                ModelError::Cancelled,
                ExitCode::Cancelled,
                "cancelled",
                "The download was cancelled.",
            ),
            (
                ModelError::Damaged { id: "m".into() },
                ExitCode::SetupNeeded,
                "model_damaged",
                "Model m is damaged (checksum mismatch). Download it again in Settings > Models.",
            ),
        ];
        for (err, exit, code, message) in cases {
            let (got_exit, doc) = model_error(&err);
            assert_eq!(got_exit, exit, "{code}");
            assert_eq!((doc.code.as_str(), doc.message.as_str()), (code, message));
        }
        assert_eq!(model_error(&ModelError::Offline).0.code(), 3);
        assert_eq!(model_error(&ModelError::Cancelled).0.code(), 5);
    }

    #[test]
    fn the_models_folder_comes_from_the_variable_then_the_data_folder() {
        let data = Path::new("data");
        let none = |_: &str| None;
        assert_eq!(
            resolve_models_dir(Some(data), &none, Platform::Windows).unwrap(),
            data.join("models")
        );
        let set = |name: &str| (name == "KEEPERS_MODELS_DIR").then(|| OsString::from("elsewhere"));
        assert_eq!(
            resolve_models_dir(Some(data), &set, Platform::Windows).unwrap(),
            PathBuf::from("elsewhere")
        );
        let empty = |name: &str| (name == "KEEPERS_MODELS_DIR").then(OsString::new);
        assert_eq!(
            resolve_models_dir(Some(data), &empty, Platform::Windows).unwrap(),
            data.join("models")
        );
        assert_eq!(
            resolve_models_dir(None, &none, Platform::Windows)
                .unwrap_err()
                .code,
            "no_data_dir"
        );
    }

    #[test]
    fn list_prints_every_row_without_hashing_anything() {
        let tmp = tempfile::tempdir().unwrap();
        let none = |_: &str| None;
        let discard = |_: &str| {};
        let ctx = context(&none, &discard);
        let args = ModelsArgs {
            action: ModelsAction::List(folder(tmp.path())),
        };
        let never = || -> Box<dyn HttpGet> { panic!("list never downloads") };
        let (exit, text) = run_with_http(&args, true, &ctx, &never).unwrap();
        assert_eq!(exit, ExitCode::Ok);
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["schema"], "keepers.models/1");
        let first = &doc["models"][0];
        let keys: Vec<&str> = first
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "id",
                "task",
                "group",
                "size_bytes",
                "installed",
                "verified",
                "licence"
            ]
        );
        assert_eq!(first["id"], "yunet-2026may");
        assert_eq!(first["task"], "face_detection");
        assert_eq!(first["installed"], false);
        assert_eq!(doc["models"].as_array().unwrap().len(), 3);
        let (_, text) = run_with_http(&args, false, &ctx, &never).unwrap();
        assert_eq!(
            text.lines().next().unwrap(),
            "yunet-2026may: face detection, group faces, 0.2 MB, MIT; not installed."
        );
        assert!(!tmp.path().join("models").exists(), "nothing is written");
    }

    #[test]
    fn download_errors_print_the_error_document() {
        let tmp = tempfile::tempdir().unwrap();
        let none = |_: &str| None;
        let lines = Mutex::new(Vec::new());
        let record = |line: &str| lines.lock().unwrap().push(line.to_string());
        let ctx = context(&none, &record);
        let args = ModelsArgs {
            action: ModelsAction::Download(DownloadArgs {
                folder: folder(tmp.path()),
                group: GroupArg::Faces,
                progress: None,
            }),
        };
        let offline = || -> Box<dyn HttpGet> {
            Box::new(Fake {
                answer: Box::new(|| Err(HttpError::Offline)),
                calls: Mutex::new(0),
            })
        };
        let (exit, doc) = run_with_http(&args, true, &ctx, &offline).unwrap_err();
        assert_eq!(
            (exit, doc.code.as_str()),
            (ExitCode::SetupNeeded, "offline")
        );
        // The first face model's size was shown on stderr before the request was made.
        assert_eq!(
            *lines.lock().unwrap(),
            ["Downloading yunet-2026may (0.2 MB)."]
        );
        let not_found = || -> Box<dyn HttpGet> {
            Box::new(Fake {
                answer: Box::new(|| {
                    Ok(HttpResponse {
                        status: 404,
                        body: Box::new(io::empty()),
                    })
                }),
                calls: Mutex::new(0),
            })
        };
        let (exit, doc) = run_with_http(&args, true, &ctx, &not_found).unwrap_err();
        assert_eq!(exit.code(), 3);
        assert_eq!(
            serde_json::to_string(&doc).unwrap(),
            r#"{"schema":"keepers.error/1","code":"http","message":"Could not download yunet-2026may: the server answered 404."}"#
        );
    }

    fn tiny_registry() -> Registry {
        Registry {
            models: vec![ModelEntry {
                id: "tiny".into(),
                task: Task::FaceDetection,
                file: "tiny.onnx".into(),
                url: "http://127.0.0.1:9/tiny.onnx".into(),
                sha256: ABC_SHA256.into(),
                size_bytes: 3,
                licence: "MIT".into(),
                source: "test".into(),
                group: Group::Faces,
                input: ModelInput::default(),
            }],
            runtimes: Vec::new(),
        }
    }

    /// Each fetch is announced once on stderr with its size; a model that needs no fetch is not.
    #[test]
    fn a_group_download_fetches_only_what_is_not_verified() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = tiny_registry();
        let fake = serving(b"abc");
        let token = CancelToken::new();
        let notices = Mutex::new(Vec::new());
        let notice = |line: &str| notices.lock().unwrap().push(line.to_string());
        let announced = || notices.lock().unwrap().clone();
        download_group(
            &registry,
            tmp.path(),
            Group::All,
            &fake,
            &NoProgress,
            &token,
            &notice,
        )
        .unwrap();
        assert_eq!(*fake.calls.lock().unwrap(), 1);
        assert_eq!(announced(), ["Downloading tiny (0.0 MB)."]);
        let installed = tmp.path().join("tiny").join("tiny.onnx");
        assert_eq!(std::fs::read(&installed).unwrap(), b"abc");
        download_group(
            &registry,
            tmp.path(),
            Group::Faces,
            &fake,
            &NoProgress,
            &token,
            &notice,
        )
        .unwrap();
        assert_eq!(*fake.calls.lock().unwrap(), 1, "verified: nothing to fetch");
        download_group(
            &registry,
            tmp.path(),
            Group::Similarity,
            &fake,
            &NoProgress,
            &token,
            &notice,
        )
        .unwrap();
        assert_eq!(*fake.calls.lock().unwrap(), 1, "another group");

        // A file put there by hand is hashed and kept; a damaged one is fetched again.
        std::fs::remove_file(tmp.path().join("tiny").join("verified.json")).unwrap();
        download_group(
            &registry,
            tmp.path(),
            Group::Faces,
            &fake,
            &NoProgress,
            &token,
            &notice,
        )
        .unwrap();
        assert_eq!(*fake.calls.lock().unwrap(), 1);
        std::fs::write(&installed, b"abd").unwrap();
        let lines = Mutex::new(Vec::new());
        let record = |line: &str| lines.lock().unwrap().push(line.to_string());
        assert!(!verify_installed(&registry, tmp.path(), &record));
        assert_eq!(
            lines.into_inner().unwrap(),
            ["Model tiny is damaged (checksum mismatch). Download it again in Settings > Models."]
        );
        download_group(
            &registry,
            tmp.path(),
            Group::Faces,
            &fake,
            &NoProgress,
            &token,
            &notice,
        )
        .unwrap();
        assert_eq!(*fake.calls.lock().unwrap(), 2);
        assert_eq!(
            announced(),
            ["Downloading tiny (0.0 MB).", "Downloading tiny (0.0 MB)."],
            "only the two fetches are announced"
        );
        assert_eq!(std::fs::read(&installed).unwrap(), b"abc");
        assert!(verify_installed(&registry, tmp.path(), &|_| {}));
    }

    #[test]
    fn the_downloading_line_shows_the_size_in_megabytes() {
        assert_eq!(
            downloading_line("facemesh-v2", 4_920_979),
            "Downloading facemesh-v2 (4.9 MB)."
        );
        assert_eq!(
            downloading_line("clip-vit-b32", 351_686_194),
            "Downloading clip-vit-b32 (351.7 MB)."
        );
    }

    #[test]
    fn verify_with_nothing_installed_exits_zero() {
        let tmp = tempfile::tempdir().unwrap();
        let none = |_: &str| None;
        let discard = |_: &str| {};
        let ctx = context(&none, &discard);
        let args = ModelsArgs {
            action: ModelsAction::Verify(folder(tmp.path())),
        };
        let never = || -> Box<dyn HttpGet> { panic!("verify never downloads") };
        let (exit, text) = run_with_http(&args, true, &ctx, &never).unwrap();
        assert_eq!(exit, ExitCode::Ok);
        assert!(text.starts_with("{\"schema\":\"keepers.models/1\",\"models\":[{"));
    }
}
