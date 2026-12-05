//! `keepers decide <dir> --frame … --flag|--stars|--label|--reset|--accept-auto`, `keepers undo
//! <dir>` and `keepers redo <dir>`: the photographer's own decisions, written to the shoot's
//! decision journal, and printed as `keepers.decide/1` with each changed frame's decision. Each
//! runs the same cached pipeline as `keepers cull` with the recorded settings first, so the
//! automatic flags it shows and accepts are the current ones.

use std::path::PathBuf;

use clap::{ArgGroup, Args, ValueEnum};
use keepers_core::error::{ErrorDocument, ExitCode};
use keepers_core::journal::Label;
use keepers_core::rank::{Change, CullError, Flag, SettingsOverrides};

use super::cull::{Pipeline, with_culled_shoot};
use super::scan::{Context, ProgressFormat};

/// A flag to set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum FlagArg {
    Pick,
    Reject,
    None,
}

/// A colour label to set, or `none` to remove it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum LabelArg {
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
    None,
}

#[derive(Args, Debug)]
#[command(group(
    ArgGroup::new("change")
        .required(true)
        .args(["flag", "stars", "label", "reset", "accept_auto"])
))]
pub struct DecideArgs {
    /// The folder or memory card of the shoot
    pub dir: PathBuf,

    /// A frame, by index or frame id; repeat for several
    // Taken as text so that any value naming no frame, negative ones included, gets one message.
    #[arg(
        long = "frame",
        value_name = "INDEX|FRAME_ID",
        required = true,
        allow_hyphen_values = true
    )]
    pub frames: Vec<String>,

    /// Flag the frames
    #[arg(long, value_enum, value_name = "FLAG")]
    pub flag: Option<FlagArg>,

    /// Give the frames 0 to 5 stars
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u8).range(0..=5))]
    pub stars: Option<u8>,

    /// Give the frames a colour label, or none
    #[arg(long, value_enum, value_name = "COLOUR")]
    pub label: Option<LabelArg>,

    /// Drop your flag: the frames go back to the automatic one
    #[arg(long)]
    pub reset: bool,

    /// Make the frames' current automatic flags your own
    #[arg(long)]
    pub accept_auto: bool,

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

#[derive(Args, Debug)]
pub struct HistoryArgs {
    /// The folder or memory card of the shoot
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

/// The change the arguments ask for; clap makes sure exactly one is given.
pub fn change(args: &DecideArgs) -> Change {
    if let Some(flag) = args.flag {
        Change::Flag(match flag {
            FlagArg::Pick => Flag::Pick,
            FlagArg::Reject => Flag::Reject,
            FlagArg::None => Flag::None,
        })
    } else if let Some(stars) = args.stars {
        Change::Stars(stars)
    } else if let Some(label) = args.label {
        Change::Label(match label {
            LabelArg::Red => Some(Label::Red),
            LabelArg::Yellow => Some(Label::Yellow),
            LabelArg::Green => Some(Label::Green),
            LabelArg::Blue => Some(Label::Blue),
            LabelArg::Purple => Some(Label::Purple),
            LabelArg::None => None,
        })
    } else if args.reset {
        Change::Reset
    } else {
        Change::AcceptAuto
    }
}

/// The line printed without `--json`: `1 frame changed.` or `N frames changed.`
pub fn changed_line(doc: &serde_json::Value) -> String {
    match doc["changed"].as_array().map_or(0, Vec::len) {
        1 => "1 frame changed.\n".to_string(),
        n => format!("{n} frames changed.\n"),
    }
}

fn print(doc: &serde_json::Value, json: bool) -> String {
    if json {
        format!(
            "{}\n",
            serde_json::to_string(doc).expect("a decide document serialises")
        )
    } else {
        changed_line(doc)
    }
}

/// Runs `keepers decide`: the frames are resolved before anything is written.
pub fn run(
    args: &DecideArgs,
    json: bool,
    ctx: &Context<'_>,
) -> Result<(ExitCode, String), (ExitCode, ErrorDocument)> {
    let pipeline = Pipeline {
        dir: &args.dir,
        data_dir: args.data_dir.as_deref(),
        threads: args.threads,
        progress: args.progress,
    };
    let want = change(args);
    let (changed, shoot) = with_culled_shoot(
        &pipeline,
        &SettingsOverrides::default(),
        ctx,
        |shoot, env| {
            let frames = shoot.resolve_frames(&args.frames)?;
            shoot.decide(&frames, want, env.clock.as_ref())
        },
    )?;
    Ok((ExitCode::Ok, print(&shoot.decide_document(&changed), json)))
}

/// Which way through the history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Undo,
    Redo,
}

/// Runs `keepers undo` or `keepers redo`.
pub fn run_history(
    args: &HistoryArgs,
    direction: Direction,
    json: bool,
    ctx: &Context<'_>,
) -> Result<(ExitCode, String), (ExitCode, ErrorDocument)> {
    let pipeline = Pipeline {
        dir: &args.dir,
        data_dir: args.data_dir.as_deref(),
        threads: args.threads,
        progress: args.progress,
    };
    let (changed, shoot) = with_culled_shoot(
        &pipeline,
        &SettingsOverrides::default(),
        ctx,
        |shoot, env| -> Result<Vec<u32>, CullError> {
            match direction {
                Direction::Undo => shoot.undo(env.clock.as_ref()),
                Direction::Redo => shoot.redo(env.clock.as_ref()),
            }
        },
    )?;
    Ok((ExitCode::Ok, print(&shoot.decide_document(&changed), json)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use keepers_core::env::{CancelToken, FixedClock, Timestamp};
    use std::ffi::OsString;
    use std::path::Path;
    use std::sync::Arc;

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

    fn cc0() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("fixtures")
            .join("cc0")
    }

    fn decide(data: &Path, frames: &[&str]) -> DecideArgs {
        DecideArgs {
            dir: cc0(),
            frames: frames.iter().map(|f| f.to_string()).collect(),
            flag: None,
            stars: None,
            label: None,
            reset: false,
            accept_auto: false,
            data_dir: Some(data.to_path_buf()),
            progress: None,
            threads: 2,
        }
    }

    fn history(data: &Path) -> HistoryArgs {
        HistoryArgs {
            dir: cc0(),
            data_dir: Some(data.to_path_buf()),
            progress: None,
            threads: 2,
        }
    }

    #[test]
    fn the_changed_line_counts_in_words() {
        let doc = |n: usize| serde_json::json!({"changed": vec![serde_json::json!({}); n]});
        assert_eq!(changed_line(&doc(1)), "1 frame changed.\n");
        assert_eq!(changed_line(&doc(3)), "3 frames changed.\n");
        assert_eq!(changed_line(&doc(0)), "0 frames changed.\n");
    }

    #[test]
    fn decisions_undo_and_redo_print_the_changed_frames() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let none = |_: &str| None;
        let discard = |_: &str| {};
        let ctx = context(&none, &discard);

        let pick = DecideArgs {
            flag: Some(FlagArg::Pick),
            ..decide(&data, &["2", "0", "2"])
        };
        let (exit, text) = run(&pick, true, &ctx).unwrap();
        assert_eq!(exit, ExitCode::Ok);
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["schema"], "keepers.decide/1");
        let changed = doc["changed"].as_array().unwrap();
        assert_eq!(changed.len(), 2);
        assert_eq!(changed[0]["index"], 0);
        assert_eq!(changed[1]["index"], 2);
        assert_eq!(
            changed[1]["decision"],
            serde_json::json!({"flag": "pick", "stars": 0, "label": null, "source": "user"})
        );
        let id = changed[1]["frame_id"].as_str().unwrap().to_string();
        let stars = DecideArgs {
            stars: Some(5),
            ..decide(&data, &[&id])
        };
        let (_, line) = run(&stars, false, &ctx).unwrap();
        assert_eq!(line, "1 frame changed.\n");

        let (_, undone) = run_history(&history(&data), Direction::Undo, true, &ctx).unwrap();
        let undone: serde_json::Value = serde_json::from_str(&undone).unwrap();
        assert_eq!(undone["changed"][0]["index"], 2);
        assert_eq!(undone["changed"][0]["decision"]["stars"], 0);
        let (_, redone) = run_history(&history(&data), Direction::Redo, true, &ctx).unwrap();
        let redone: serde_json::Value = serde_json::from_str(&redone).unwrap();
        assert_eq!(redone["changed"][0]["decision"]["stars"], 5);
        let (exit, doc) = run_history(&history(&data), Direction::Redo, true, &ctx).unwrap_err();
        assert_eq!((exit.code(), doc.code.as_str()), (1, "nothing_to_redo"));
        assert_eq!(doc.message, "Nothing to redo.");
        for _ in 0..2 {
            run_history(&history(&data), Direction::Undo, true, &ctx).unwrap();
        }
        let (_, doc) = run_history(&history(&data), Direction::Undo, true, &ctx).unwrap_err();
        assert_eq!(
            (doc.code.as_str(), doc.message.as_str()),
            ("nothing_to_undo", "Nothing to undo.")
        );

        let missing = DecideArgs {
            reset: true,
            ..decide(&data, &["999"])
        };
        let (exit, doc) = run(&missing, true, &ctx).unwrap_err();
        assert_eq!((exit.code(), doc.code.as_str()), (1, "invalid_argument"));
        assert_eq!(doc.message, "no frame 999 in this shoot");
    }

    #[test]
    fn a_shoot_saved_by_a_newer_keepers_is_read_only() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let none = |_: &str| None;
        let discard = |_: &str| {};
        let ctx = context(&none, &discard);
        let accept = DecideArgs {
            accept_auto: true,
            ..decide(&data, &["0"])
        };
        run(&accept, true, &ctx).unwrap();
        let journal = std::fs::read_dir(data.join("decisions"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let mut text = std::fs::read_to_string(&journal).unwrap();
        text.push_str("{\"v\":2,\"seq\":99,\"ts\":\"t\",\"type\":\"rating\"}\n");
        std::fs::write(&journal, &text).unwrap();
        let (exit, doc) = run(&accept, true, &ctx).unwrap_err();
        assert_eq!((exit.code(), doc.code.as_str()), (1, "read_only_shoot"));
        assert_eq!(
            doc.message,
            "This shoot was saved by a newer Keepers. Update Keepers to edit it."
        );
        let (_, doc) = run_history(&history(&data), Direction::Undo, true, &ctx).unwrap_err();
        assert_eq!(doc.code, "read_only_shoot");
        assert_eq!(
            std::fs::read_to_string(&journal).unwrap(),
            text,
            "untouched"
        );
    }
}
