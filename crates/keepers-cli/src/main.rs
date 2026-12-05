//! `keepers`: the command-line front end of the Keepers core.
//!
//! Every document printed with `--json` starts with a `schema` field. Errors print the
//! `keepers.error/1` document and exit with the codes in `docs/ARCHITECTURE.md` §5.

use std::ffi::OsString;
use std::io::Write;
use std::sync::Arc;

use clap::error::ErrorKind;
use clap::{Parser, Subcommand};
use keepers_core::env::{CancelToken, Clock, FixedClock, SystemClock, Timestamp};
use keepers_core::error::{ErrorDocument, ExitCode};
use serde::Serialize;

mod commands {
    pub mod analyse;
    pub mod cull;
    pub mod decide;
    pub mod export;
    pub mod faces;
    pub mod group;
    pub mod models;
    pub mod scan;
    pub mod score;
}

const VERSION_SCHEMA: &str = "keepers.version/1";
const HELP_HINT: &str = "Run keepers --help.";

#[derive(Parser, Debug)]
#[command(
    name = "keepers",
    about = "Culls a photo shoot on your own computer and explains every decision.",
    disable_version_flag = true,
    disable_help_subcommand = true
)]
struct Cli {
    /// Print the version
    #[arg(long)]
    version: bool,

    /// Print documents as JSON
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// List every photo in a folder with its EXIF, identity and embedded preview
    Scan(commands::scan::ScanArgs),

    /// Measure sharpness, motion blur, exposure and noise of every photo in a folder
    Score(commands::score::ScoreArgs),

    /// List, download or verify the face and similarity models
    Models(commands::models::ModelsArgs),

    /// Find the faces in every photo of a folder and say whose eyes are closed
    Faces(commands::faces::FacesArgs),

    /// Group bursts and near-duplicates in a folder and cut the shoot into scenes
    Group(commands::group::GroupArgs),

    /// Cull a folder: pick, reject or leave each photo, with a reason for every decision
    Cull(commands::cull::CullArgs),

    /// Run the whole analysis of a folder in one command and print the cull
    Analyse(commands::cull::CullArgs),

    /// Flag, star or label photos yourself; your decisions always win
    Decide(commands::decide::DecideArgs),

    /// Take back your last decision
    Undo(commands::decide::HistoryArgs),

    /// Bring back the decision you last took back
    Redo(commands::decide::HistoryArgs),

    /// Write the cull as XMP sidecars for your editor; copy or move the keepers; undo or list
    /// exports
    Export(commands::export::ExportArgs),

    /// Any command this version does not know.
    #[command(external_subcommand)]
    Unknown(Vec<OsString>),
}

#[derive(Serialize)]
struct VersionDocument {
    schema: &'static str,
    name: &'static str,
    version: &'static str,
}

/// What a run produced, separated so tests can check it without a process.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    exit: ExitCode,
    stdout: String,
    stderr: String,
}

impl Outcome {
    fn ok(stdout: String) -> Self {
        Outcome {
            exit: ExitCode::Ok,
            stdout,
            stderr: String::new(),
        }
    }

    fn error(exit: ExitCode, doc: &ErrorDocument, json: bool) -> Self {
        if json {
            let mut line = serde_json::to_string(doc).expect("an error document serialises");
            line.push('\n');
            Outcome {
                exit,
                stdout: line,
                stderr: String::new(),
            }
        } else {
            Outcome {
                exit,
                stdout: String::new(),
                stderr: format!("error: {}\n", doc.message),
            }
        }
    }
}

/// `KEEPERS_FIXED_CLOCK=<rfc3339>` selects a fixed clock (tests only); otherwise the system clock.
fn clock_from_env(value: Option<&str>) -> Result<Arc<dyn Clock>, ErrorDocument> {
    match value {
        None | Some("") => Ok(Arc::new(SystemClock)),
        Some(text) => {
            let instant: Timestamp = text.parse().map_err(|_| {
                ErrorDocument::usage(format!(
                    "KEEPERS_FIXED_CLOCK is not an RFC 3339 timestamp: '{text}'."
                ))
            })?;
            Ok(Arc::new(FixedClock(instant)))
        }
    }
}

fn wants_json(argv: &[OsString]) -> bool {
    argv.iter().skip(1).any(|arg| arg == "--json")
}

/// What a command takes from the process besides its arguments.
struct Process<'a> {
    env_var: &'a dyn Fn(&str) -> Option<OsString>,
    cancel: CancelToken,
    progress_line: &'a (dyn Fn(&str) + Send + Sync),
}

/// Runs with no environment variables, a fresh cancellation token and progress discarded.
#[cfg(test)]
fn run(argv: &[OsString], fixed_clock: Option<&str>) -> Outcome {
    let no_vars = |_: &str| None;
    let discard = |_: &str| {};
    let process = Process {
        env_var: &no_vars,
        cancel: CancelToken::new(),
        progress_line: &discard,
    };
    run_with(argv, fixed_clock, &process)
}

fn run_with(argv: &[OsString], fixed_clock: Option<&str>, process: &Process<'_>) -> Outcome {
    let json = wants_json(argv);
    // Parsing the clock first makes a bad value a usage error for every command.
    let clock = match clock_from_env(fixed_clock) {
        Ok(clock) => clock,
        Err(doc) => return Outcome::error(ExitCode::Usage, &doc, json),
    };

    let cli = match Cli::try_parse_from(argv) {
        Ok(cli) => cli,
        Err(err) if err.kind() == ErrorKind::DisplayHelp => {
            return Outcome::ok(err.to_string());
        }
        Err(err) => {
            let first_line = err
                .to_string()
                .lines()
                .next()
                .unwrap_or("invalid arguments")
                .trim_start_matches("error: ")
                .to_string();
            let doc = ErrorDocument::usage(format!("{first_line}. {HELP_HINT}"));
            return Outcome::error(ExitCode::Usage, &doc, json);
        }
    };

    if cli.version {
        let doc = VersionDocument {
            schema: VERSION_SCHEMA,
            name: "keepers",
            version: env!("CARGO_PKG_VERSION"),
        };
        let text = if json {
            format!(
                "{}\n",
                serde_json::to_string(&doc).expect("a version document serialises")
            )
        } else {
            format!("keepers {}\n", doc.version)
        };
        return Outcome::ok(text);
    }

    let ctx = commands::scan::Context {
        clock,
        env_var: process.env_var,
        cancel: process.cancel.clone(),
        progress_line: process.progress_line,
    };
    let finish = |result: Result<(ExitCode, String), (ExitCode, ErrorDocument)>| match result {
        Ok((exit, stdout)) => Outcome {
            exit,
            stdout,
            stderr: String::new(),
        },
        Err((exit, doc)) => Outcome::error(exit, &doc, json),
    };
    match cli.command {
        Some(Command::Scan(args)) => finish(commands::scan::run(&args, json, &ctx)),
        Some(Command::Score(args)) => finish(commands::score::run(&args, json, &ctx)),
        Some(Command::Models(args)) => finish(commands::models::run(&args, json, &ctx)),
        Some(Command::Faces(args)) => finish(commands::faces::run(&args, json, &ctx)),
        Some(Command::Group(args)) => finish(commands::group::run(&args, json, &ctx)),
        Some(Command::Cull(args)) => finish(commands::cull::run(&args, json, &ctx)),
        Some(Command::Analyse(args)) => finish(commands::analyse::run(&args, json, &ctx)),
        Some(Command::Decide(args)) => finish(commands::decide::run(&args, json, &ctx)),
        Some(Command::Undo(args)) => finish(commands::decide::run_history(
            &args,
            commands::decide::Direction::Undo,
            json,
            &ctx,
        )),
        Some(Command::Redo(args)) => finish(commands::decide::run_history(
            &args,
            commands::decide::Direction::Redo,
            json,
            &ctx,
        )),
        Some(Command::Export(args)) => finish(commands::export::run(&args, json, &ctx)),
        Some(Command::Unknown(args)) => {
            let name = args
                .first()
                .map(|a| a.to_string_lossy().into_owned())
                .unwrap_or_default();
            let doc = ErrorDocument::usage(format!("unknown command '{name}'. {HELP_HINT}"));
            Outcome::error(ExitCode::Usage, &doc, json)
        }
        None => {
            let doc = ErrorDocument::usage(format!("no command given. {HELP_HINT}"));
            Outcome::error(ExitCode::Usage, &doc, json)
        }
    }
}

fn main() {
    let argv: Vec<OsString> = std::env::args_os().collect();
    let fixed_clock = std::env::var("KEEPERS_FIXED_CLOCK").ok();
    // Ctrl-C cancels the running command through the token instead of killing the process,
    // so a scan stops between files and leaves its caches consistent.
    let cancel = CancelToken::new();
    let on_interrupt = cancel.clone();
    let _ = ctrlc::set_handler(move || on_interrupt.cancel());
    let env_var = |name: &str| std::env::var_os(name);
    let progress_line = |line: &str| {
        let mut stderr = std::io::stderr().lock();
        let _ = writeln!(stderr, "{line}");
        let _ = stderr.flush();
    };
    let process = Process {
        env_var: &env_var,
        cancel,
        progress_line: &progress_line,
    };
    let outcome = run_with(&argv, fixed_clock.as_deref(), &process);
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    let _ = stdout.write_all(outcome.stdout.as_bytes());
    let _ = stderr.write_all(outcome.stderr.as_bytes());
    let _ = stdout.flush();
    let _ = stderr.flush();
    std::process::exit(outcome.exit.code());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<OsString> {
        std::iter::once("keepers")
            .chain(args.iter().copied())
            .map(OsString::from)
            .collect()
    }

    #[test]
    fn version_as_json_is_the_version_document() {
        let out = run(&argv(&["--version", "--json"]), None);
        assert_eq!(out.exit, ExitCode::Ok);
        assert_eq!(
            out.stdout,
            format!(
                "{{\"schema\":\"keepers.version/1\",\"name\":\"keepers\",\"version\":\"{}\"}}\n",
                env!("CARGO_PKG_VERSION")
            )
        );
        assert!(out.stderr.is_empty());
    }

    #[test]
    fn version_as_text_is_one_line() {
        let out = run(&argv(&["--version"]), None);
        assert_eq!(out.exit, ExitCode::Ok);
        assert_eq!(
            out.stdout,
            format!("keepers {}\n", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn unknown_command_is_the_usage_document() {
        let out = run(&argv(&["frobnicate", "--json"]), None);
        assert_eq!(out.exit, ExitCode::Usage);
        assert_eq!(
            out.stdout,
            "{\"schema\":\"keepers.error/1\",\"code\":\"usage\",\"message\":\"unknown command 'frobnicate'. Run keepers --help.\"}\n"
        );
        assert!(out.stderr.is_empty());
    }

    #[test]
    fn unknown_command_without_json_goes_to_stderr() {
        let out = run(&argv(&["frobnicate"]), None);
        assert_eq!(out.exit, ExitCode::Usage);
        assert!(out.stdout.is_empty());
        assert_eq!(
            out.stderr,
            "error: unknown command 'frobnicate'. Run keepers --help.\n"
        );
    }

    #[test]
    fn no_command_is_a_usage_error() {
        let out = run(&argv(&["--json"]), None);
        assert_eq!(out.exit, ExitCode::Usage);
        assert!(out.stdout.contains("\"code\":\"usage\""));
        assert!(out.stdout.contains("no command given. Run keepers --help."));
    }

    #[test]
    fn unexpected_flag_is_a_usage_error() {
        let out = run(&argv(&["--bogus", "--json"]), None);
        assert_eq!(out.exit, ExitCode::Usage);
        let doc: ErrorDocument = serde_json::from_str(out.stdout.trim()).unwrap();
        assert_eq!(doc.code, "usage");
        assert!(doc.message.contains("--bogus"), "{}", doc.message);
        assert!(
            doc.message.ends_with("Run keepers --help."),
            "{}",
            doc.message
        );
    }

    #[test]
    fn help_exits_zero() {
        let out = run(&argv(&["--help"]), None);
        assert_eq!(out.exit, ExitCode::Ok);
        assert!(out.stdout.contains("Usage: keepers"));
        assert!(out.stdout.contains("--json"));
    }

    #[test]
    fn fixed_clock_is_selected_by_the_environment() {
        let clock = clock_from_env(Some("2026-01-01T00:00:00.000Z")).unwrap();
        assert_eq!(clock.now_utc().to_string(), "2026-01-01T00:00:00.000Z");
        assert!(clock_from_env(None).is_ok());
        assert!(clock_from_env(Some("")).is_ok());
        let Err(err) = clock_from_env(Some("noon")) else {
            panic!("'noon' should not parse as a timestamp");
        };
        assert_eq!(err.code, "usage");
        assert_eq!(
            err.message,
            "KEEPERS_FIXED_CLOCK is not an RFC 3339 timestamp: 'noon'."
        );
    }

    #[test]
    fn a_bad_fixed_clock_fails_every_command() {
        let out = run(&argv(&["--version", "--json"]), Some("noon"));
        assert_eq!(out.exit, ExitCode::Usage);
        assert!(out.stdout.contains("KEEPERS_FIXED_CLOCK"));
    }

    #[test]
    fn scan_is_wired_with_its_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_string_lossy().into_owned();
        let out = run(
            &argv(&[
                "scan",
                "no-such-folder",
                "--json",
                "--data-dir",
                &data,
                "--strict",
            ]),
            None,
        );
        assert_eq!(out.exit, ExitCode::Usage);
        assert_eq!(
            out.stdout,
            "{\"schema\":\"keepers.error/1\",\"code\":\"not_a_folder\",\"message\":\"Not a folder: no-such-folder\"}\n"
        );
        let out = run(
            &argv(&["scan", "no-such-folder", "--data-dir", &data]),
            None,
        );
        assert_eq!(out.stderr, "error: Not a folder: no-such-folder\n");
        let out = run(&argv(&["scan", ".", "--progress", "xml", "--json"]), None);
        assert_eq!(out.exit, ExitCode::Usage);
        assert!(out.stdout.contains("\"code\":\"usage\""));
        let out = run(&argv(&["scan", "--json"]), None);
        assert_eq!(out.exit, ExitCode::Usage);
    }

    #[test]
    fn score_is_wired_with_its_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_string_lossy().into_owned();
        let out = run(
            &argv(&[
                "score",
                "no-such-folder",
                "--json",
                "--data-dir",
                &data,
                "--threads",
                "3",
                "--progress",
                "jsonl",
            ]),
            None,
        );
        assert_eq!(out.exit, ExitCode::Usage);
        assert_eq!(
            out.stdout,
            "{\"schema\":\"keepers.error/1\",\"code\":\"not_a_folder\",\"message\":\"Not a folder: no-such-folder\"}\n"
        );
        let out = run(
            &argv(&["score", "no-such-folder", "--data-dir", &data]),
            None,
        );
        assert_eq!(out.stderr, "error: Not a folder: no-such-folder\n");
        for bad in [
            ["--threads", "-1"],
            ["--threads", "two"],
            ["--progress", "xml"],
        ] {
            let mut args = vec!["score", ".", "--json", "--data-dir", &data];
            args.extend(bad);
            let out = run(&argv(&args), None);
            assert_eq!(out.exit, ExitCode::Usage, "{bad:?}");
            assert!(out.stdout.contains("\"code\":\"usage\""), "{bad:?}");
        }
        let out = run(&argv(&["score", "--json"]), None);
        assert_eq!(out.exit, ExitCode::Usage);
    }

    #[test]
    fn models_and_faces_are_wired_with_their_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_string_lossy().into_owned();
        let out = run(
            &argv(&["models", "list", "--json", "--data-dir", &data]),
            None,
        );
        assert_eq!(out.exit, ExitCode::Ok);
        assert!(out.stdout.starts_with("{\"schema\":\"keepers.models/1\""));
        let out = run(&argv(&["models", "verify", "--data-dir", &data]), None);
        assert_eq!(out.exit, ExitCode::Ok);
        assert!(out.stdout.contains("not installed"));
        for bad in [
            vec!["models", "download", "--group", "eyes", "--json"],
            vec!["models", "download", "--progress", "xml", "--json"],
            vec!["models", "--json"],
            vec!["models", "fetch", "--json"],
        ] {
            let out = run(&argv(&bad), None);
            assert_eq!(out.exit, ExitCode::Usage, "{bad:?}");
            assert!(out.stdout.contains("\"code\":\"usage\""), "{bad:?}");
        }
        let out = run(
            &argv(&[
                "faces",
                "no-such-folder",
                "--json",
                "--data-dir",
                &data,
                "--threads",
                "2",
                "--progress",
                "jsonl",
            ]),
            None,
        );
        assert_eq!(out.exit, ExitCode::Usage);
        assert_eq!(
            out.stdout,
            "{\"schema\":\"keepers.error/1\",\"code\":\"not_a_folder\",\"message\":\"Not a folder: no-such-folder\"}\n"
        );
        let out = run(&argv(&["faces", ".", "--threads", "two", "--json"]), None);
        assert_eq!(out.exit, ExitCode::Usage);
        let help = run(&argv(&["--help"]), None);
        assert!(help.stdout.contains("models") && help.stdout.contains("faces"));
    }

    #[test]
    fn group_is_wired_with_its_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_string_lossy().into_owned();
        let out = run(
            &argv(&[
                "group",
                "no-such-folder",
                "--json",
                "--data-dir",
                &data,
                "--strictness",
                "strict",
                "--gap",
                "0.5",
                "--threads",
                "2",
                "--progress",
                "jsonl",
            ]),
            None,
        );
        assert_eq!(out.exit, ExitCode::Usage);
        assert_eq!(
            out.stdout,
            "{\"schema\":\"keepers.error/1\",\"code\":\"not_a_folder\",\"message\":\"Not a folder: no-such-folder\"}\n"
        );
        // A negative gap is a value, not a flag, and gets the gap's own message.
        for gap in ["-1", "61", "soon"] {
            let out = run(
                &argv(&["group", ".", "--gap", gap, "--json", "--data-dir", &data]),
                None,
            );
            assert_eq!(out.exit, ExitCode::Usage, "{gap}");
            assert_eq!(
                out.stdout,
                format!(
                    "{{\"schema\":\"keepers.error/1\",\"code\":\"usage\",\"message\":\"--gap must be a number of seconds from 0 to 60, not '{gap}'.\"}}\n"
                )
            );
        }
        let out = run(
            &argv(&["group", ".", "--gap", "61", "--data-dir", &data]),
            None,
        );
        assert_eq!(
            out.stderr,
            "error: --gap must be a number of seconds from 0 to 60, not '61'.\n"
        );
        for bad in [
            vec!["group", ".", "--strictness", "fussy", "--json"],
            vec!["group", ".", "--threads", "two", "--json"],
            vec!["group", "--json"],
        ] {
            let out = run(&argv(&bad), None);
            assert_eq!(out.exit, ExitCode::Usage, "{bad:?}");
            assert!(out.stdout.contains("\"code\":\"usage\""), "{bad:?}");
        }
        let help = run(&argv(&["--help"]), None);
        assert!(help.stdout.contains("group"));
    }

    #[test]
    fn cull_analyse_decide_undo_and_redo_are_wired_with_their_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_string_lossy().into_owned();
        let not_a_folder = "{\"schema\":\"keepers.error/1\",\"code\":\"not_a_folder\",\"message\":\"Not a folder: no-such-folder\"}\n";
        for command in ["cull", "analyse"] {
            let out = run(
                &argv(&[
                    command,
                    "no-such-folder",
                    "--json",
                    "--data-dir",
                    &data,
                    "--keep",
                    "25",
                    "--per",
                    "shoot",
                    "--focus",
                    "strict",
                    "--strictness",
                    "loose",
                    "--no-reject-closed-eyes",
                    "--reject-exposure",
                    "--no-one-per-group",
                    "--mode",
                    "threshold",
                    "--min",
                    "0.5",
                    "--threads",
                    "2",
                    "--progress",
                    "jsonl",
                ]),
                None,
            );
            assert_eq!(out.exit, ExitCode::Usage, "{command}");
            assert_eq!(out.stdout, not_a_folder, "{command}");
            // The values are checked before the folder.
            let out = run(
                &argv(&[command, "no-such-folder", "--keep", "-1", "--json"]),
                None,
            );
            assert_eq!(
                out.stdout,
                "{\"schema\":\"keepers.error/1\",\"code\":\"invalid_argument\",\"message\":\"keep must be between 1 and 100 (got -1)\"}\n"
            );
            let out = run(
                &argv(&[command, ".", "--min", "2", "--data-dir", &data]),
                None,
            );
            assert_eq!(out.stderr, "error: min must be between 0 and 1 (got 2)\n");
            for bad in [
                vec![
                    command,
                    ".",
                    "--reject-exposure",
                    "--no-reject-exposure",
                    "--json",
                ],
                vec![
                    command,
                    ".",
                    "--one-per-group",
                    "--no-one-per-group",
                    "--json",
                ],
                vec![
                    command,
                    ".",
                    "--reject-closed-eyes",
                    "--no-reject-closed-eyes",
                    "--json",
                ],
                vec![command, ".", "--per", "week", "--json"],
                vec![command, ".", "--mode", "best", "--json"],
                vec![command, ".", "--strictness", "fussy", "--json"],
                vec![command, "--json"],
            ] {
                let out = run(&argv(&bad), None);
                assert_eq!(out.exit, ExitCode::Usage, "{bad:?}");
                assert!(out.stdout.contains("\"code\":\"usage\""), "{bad:?}");
            }
        }
        for change in [
            vec!["--flag", "pick"],
            vec!["--stars", "3"],
            vec!["--label", "none"],
            vec!["--reset"],
            vec!["--accept-auto"],
        ] {
            let mut args = vec![
                "decide",
                "no-such-folder",
                "--frame",
                "0",
                "--json",
                "--data-dir",
                &data,
            ];
            args.extend(change.iter().copied());
            let out = run(&argv(&args), None);
            assert_eq!(out.stdout, not_a_folder, "{change:?}");
        }
        for bad in [
            vec!["decide", ".", "--frame", "0", "--json"],
            vec!["decide", ".", "--flag", "pick", "--json"],
            vec!["decide", ".", "--frame", "0", "--stars", "6", "--json"],
            vec!["decide", ".", "--frame", "0", "--flag", "maybe", "--json"],
            vec![
                "decide",
                ".",
                "--frame",
                "0",
                "--reset",
                "--accept-auto",
                "--json",
            ],
            vec!["decide", ".", "--frame", "0", "--label", "pink", "--json"],
        ] {
            let out = run(&argv(&bad), None);
            assert_eq!(out.exit, ExitCode::Usage, "{bad:?}");
            assert!(out.stdout.contains("\"code\":\"usage\""), "{bad:?}");
        }
        for command in ["undo", "redo"] {
            let out = run(
                &argv(&[command, "no-such-folder", "--json", "--data-dir", &data]),
                None,
            );
            assert_eq!(out.stdout, not_a_folder, "{command}");
        }
        let help = run(&argv(&["--help"]), None);
        for command in ["cull", "analyse", "decide", "undo", "redo"] {
            assert!(help.stdout.contains(command), "{command}");
        }
    }

    #[test]
    fn export_is_wired_with_its_flags_and_subcommands() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_string_lossy().into_owned();
        let out = tmp.path().join("out").to_string_lossy().into_owned();
        let not_a_folder = "{\"schema\":\"keepers.error/1\",\"code\":\"not_a_folder\",\"message\":\"Not a folder: no-such-folder\"}
";
        let full = [
            "export",
            "no-such-folder",
            "--target",
            "captureone",
            "--select",
            "stars:2",
            "--unrated-pick-stars",
            "0",
            "--reject-as",
            "none",
            "--copy-to",
            &out,
            "--rejects-to",
            &out,
            "--sidecars",
            "both",
            "--dry-run",
            "--json",
            "--data-dir",
            &data,
            "--threads",
            "2",
            "--progress",
            "jsonl",
        ];
        let result = run(&argv(&full), None);
        assert_eq!(result.exit, ExitCode::Usage);
        assert_eq!(result.stdout, not_a_folder);
        let moved = run(
            &argv(&[
                "export",
                "no-such-folder",
                "--target",
                "darktable",
                "--move-to",
                &out,
                "--confirm-move",
                "--json",
                "--data-dir",
                &data,
            ]),
            None,
        );
        assert_eq!(moved.stdout, not_a_folder);
        // A folder named like a subcommand is given as ./undo.
        let folder = run(
            &argv(&[
                "export",
                "./undo",
                "--target",
                "lightroom",
                "--json",
                "--data-dir",
                &data,
            ]),
            None,
        );
        assert!(folder.stdout.contains("not_a_folder"), "{}", folder.stdout);
        for bad in [
            vec!["export", ".", "--json"],
            vec!["export", "--target", "lightroom", "--json"],
            vec!["export", ".", "--target", "photoshop", "--json"],
            vec![
                "export",
                ".",
                "--target",
                "lightroom",
                "--copy-to",
                "a",
                "--move-to",
                "b",
                "--json",
            ],
            vec![
                "export",
                ".",
                "--target",
                "lightroom",
                "--rejects-to",
                "r",
                "--json",
            ],
            vec![
                "export",
                ".",
                "--target",
                "lightroom",
                "--unrated-pick-stars",
                "6",
                "--json",
            ],
            vec![
                "export",
                ".",
                "--target",
                "lightroom",
                "--sidecars",
                "nowhere",
                "--json",
            ],
            vec!["export", "undo", "--json"],
            vec!["export", "list", "--json"],
        ] {
            let result = run(&argv(&bad), None);
            assert_eq!(result.exit, ExitCode::Usage, "{bad:?}");
            assert!(
                result.stdout.contains("\"code\":\"usage\""),
                "{bad:?}: {}",
                result.stdout
            );
        }
        let select = run(
            &argv(&[
                "export",
                ".",
                "--target",
                "lightroom",
                "--select",
                "best",
                "--json",
            ]),
            None,
        );
        assert_eq!(
            select.stdout,
            "{\"schema\":\"keepers.error/1\",\"code\":\"invalid_argument\",\"message\":\"--select takes picks, picks-and-rejects, all or stars:N with N from 1 to 5.\"}
"
        );
        let confirm = run(
            &argv(&["export", ".", "--target", "lightroom", "--move-to", &out]),
            None,
        );
        assert_eq!(confirm.exit, ExitCode::Usage);
        assert_eq!(
            confirm.stderr,
            "error: Moving needs --confirm-move.
"
        );
        let undo = run(
            &argv(&[
                "export",
                "undo",
                "5c1f0e9a-0001",
                "--json",
                "--data-dir",
                &data,
            ]),
            None,
        );
        assert_eq!(
            undo.stdout,
            "{\"schema\":\"keepers.error/1\",\"code\":\"not_found\",\"message\":\"No export 5c1f0e9a-0001.\"}
"
        );
        let list = run(
            &argv(&[
                "export",
                "list",
                "no-such-folder",
                "--json",
                "--data-dir",
                &data,
            ]),
            None,
        );
        assert_eq!(list.stdout, not_a_folder);
        let help = run(&argv(&["--help"]), None);
        assert!(help.stdout.contains("export"));
    }
}
