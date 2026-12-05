//! Module 07 (export), the command line: what the golden format cannot express
//! (`docs/modules/07-export.md`, CLI and acceptance 10, 12 and 15): the usage errors and their
//! messages, `export` then `export list` then `export undo` and the errors of a second and an
//! unknown undo, the text output of each command, and a dry run that writes nothing.
//!
//! Every run gets a fixed clock, its own data folder, an empty models folder and its own copy of
//! the generated `export` set, whose frames are first all set to no flag with `keepers decide`.
//! Expected values come from the specification's messages and documents, the planted sidecars of
//! `tests/fixtures/gen/export` and its `truth.toml` (the shoot id), and the expected files of the
//! golden cases in `tests/cases/07-export/`.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

const FIXED_CLOCK: &str = "2026-01-01T00:00:00.000Z";

const SELECT_MESSAGE: &str =
    "--select takes picks, picks-and-rejects, all or stars:N with N from 1 to 5.";

fn repository_root() -> PathBuf {
    let mut dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    while !dir.join("docs").join("TESTING.md").is_file() {
        assert!(
            dir.pop(),
            "the repository root was not found above the crate"
        );
    }
    dir
}

/// The generated `export` set, or a failure that says how to generate it.
fn export_set() -> PathBuf {
    let dir = repository_root()
        .join("tests")
        .join("fixtures")
        .join("gen")
        .join("export");
    assert!(
        dir.join("truth.toml").is_file(),
        "tests/fixtures/gen/export is missing; run the fixture generator: \
         cargo run -p keepers-fixtures -- --out tests/fixtures/gen --seed 1"
    );
    dir
}

/// What these tests read of `export/truth.toml`.
#[derive(Deserialize)]
struct Truth {
    shoot_id: String,
}

fn shoot_id() -> String {
    let text = fs::read_to_string(export_set().join("truth.toml")).unwrap();
    let truth: Truth = toml::from_str(&text).unwrap_or_else(|e| panic!("truth.toml: {e}"));
    truth.shoot_id
}

/// An expected file of a golden case of `tests/cases/07-export/`.
fn case_file(case: &str, name: &str) -> Vec<u8> {
    let path = repository_root()
        .join("tests")
        .join("cases")
        .join("07-export")
        .join(case)
        .join("expected")
        .join(name);
    fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A copy of the export set (without `truth.toml`), a data folder and an empty models folder.
struct Setup {
    tmp: tempfile::TempDir,
    shoot: PathBuf,
    data: PathBuf,
    models: PathBuf,
}

fn setup() -> Setup {
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    let data = tmp.path().join("data");
    let models = tmp.path().join("models");
    for dir in [&shoot, &data, &models] {
        fs::create_dir_all(dir).unwrap();
    }
    for entry in fs::read_dir(export_set()).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() && entry.file_name() != "truth.toml" {
            fs::copy(entry.path(), shoot.join(entry.file_name())).unwrap();
        }
    }
    let s = Setup {
        tmp,
        shoot,
        data,
        models,
    };
    // No automatic flag counts: every frame starts unflagged.
    let mut none = vec!["decide".to_string(), s.shoot_str()];
    for i in 0..9 {
        none.push("--frame".into());
        none.push(i.to_string());
    }
    none.extend(["--flag".into(), "none".into()]);
    s.keepers_strs(&none).ok();
    s
}

/// What a run printed and returned.
struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}):\n{}\nstderr:\n{}",
                self.stdout, self.stderr
            )
        })
    }

    fn ok(self) -> Run {
        assert_eq!(
            self.code, 0,
            "exit code; stdout {}\nstderr {}",
            self.stdout, self.stderr
        );
        self
    }

    fn stdout_lines(&self) -> Vec<&str> {
        self.stdout
            .lines()
            .map(|l| l.trim_end_matches('\r'))
            .filter(|l| !l.is_empty())
            .collect()
    }

    /// Exit `exit` with the `keepers.error/1` document of `code` and `message` on stdout.
    fn assert_error(&self, exit: i32, code: &str, message: &str) {
        assert_eq!(
            self.code, exit,
            "stdout {}\nstderr {}",
            self.stdout, self.stderr
        );
        assert_eq!(
            self.json(),
            json!({"schema": "keepers.error/1", "code": code, "message": message})
        );
    }
}

impl Setup {
    fn shoot_str(&self) -> String {
        self.shoot.to_string_lossy().into_owned()
    }

    fn file(&self, name: &str) -> PathBuf {
        self.shoot.join(name)
    }

    /// Runs `keepers <args…> --data-dir <data>` from the repository root with the fixed clock and
    /// the setup's folders.
    fn keepers(&self, args: &[&OsStr]) -> Run {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_keepers"))
            .args(args)
            .arg("--data-dir")
            .arg(&self.data)
            .current_dir(repository_root())
            .env("KEEPERS_FIXED_CLOCK", FIXED_CLOCK)
            .env("KEEPERS_DATA_DIR", &self.data)
            .env("KEEPERS_MODELS_DIR", &self.models)
            .env_remove("ORT_DYLIB_PATH")
            .output()
            .expect("keepers runs");
        Run {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    fn keepers_strs(&self, args: &[String]) -> Run {
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        self.keepers(&args)
    }

    /// `keepers export <shoot> <extra…>`.
    fn export(&self, extra: &[&str]) -> Run {
        let mut args = vec!["export".to_string(), self.shoot_str()];
        args.extend(extra.iter().map(|a| a.to_string()));
        self.keepers_strs(&args)
    }

    /// `keepers decide <shoot> --frame <frame> <change…>`, which must succeed.
    fn decide(&self, frame: u32, change: &[&str]) {
        let mut args = vec![
            "decide".to_string(),
            self.shoot_str(),
            "--frame".into(),
            frame.to_string(),
        ];
        args.extend(change.iter().map(|a| a.to_string()));
        self.keepers_strs(&args).ok();
    }

    /// Frame 0 pick with the green label, frame 1 pick with 4 stars: one new sidecar
    /// (`IMG_0001.xmp`) and one merge (`IMG_0002.xmp`) for Lightroom Classic.
    fn pick_two(&self) {
        self.decide(0, &["--flag", "pick"]);
        self.decide(0, &["--label", "green"]);
        self.decide(1, &["--flag", "pick"]);
        self.decide(1, &["--stars", "4"]);
    }

    fn exports(&self) -> PathBuf {
        self.data.join("exports")
    }

    fn backups(&self) -> PathBuf {
        self.data.join("backups")
    }
}

/// Every entry under `dir` (folders as `name/`) with each file's bytes; empty when the folder
/// does not exist.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    if !dir.exists() {
        return out;
    }
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let rel = path
                .strip_prefix(dir)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                out.insert(format!("{rel}/"), Vec::new());
                pending.push(path);
            } else {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    out
}

fn export_id(n: u32) -> String {
    format!("{}-{n:04}", &shoot_id()[..8])
}

// ---------------------------------------------------------------------------------------------
// Usage errors
// ---------------------------------------------------------------------------------------------

/// Acceptance 12 (CLI): `--move-to` without `--confirm-move` exits 1 with
/// `confirm_move_required` and "Moving needs --confirm-move."; nothing is moved or written. Without
/// `--json` the message goes to stderr.
#[test]
fn acceptance_12_move_without_confirm_move_exits_1() {
    let s = setup();
    s.decide(0, &["--flag", "pick"]);
    let before = tree(&s.shoot);
    let moved = s.tmp.path().join("moved");
    let moved_str = moved.to_string_lossy().into_owned();
    let run = s.export(&["--target", "lightroom", "--move-to", &moved_str, "--json"]);
    run.assert_error(1, "confirm_move_required", "Moving needs --confirm-move.");
    let text = s.export(&["--target", "lightroom", "--move-to", &moved_str]);
    assert_eq!(text.code, 1);
    assert!(
        text.stderr.contains("Moving needs --confirm-move."),
        "{}",
        text.stderr
    );
    assert_eq!(tree(&s.shoot), before);
    assert!(!moved.exists());
    assert!(tree(&s.exports()).is_empty());
}

/// CLI usage errors (exit 1, nothing written): `--copy-to` with `--move-to`, and `--rejects-to`
/// without either.
#[test]
fn copy_with_move_and_rejects_alone_are_usage_errors() {
    let s = setup();
    s.decide(0, &["--flag", "pick"]);
    let before = tree(&s.shoot);
    let out = |name: &str| s.tmp.path().join(name).to_string_lossy().into_owned();
    let (a, b, r) = (out("a"), out("b"), out("r"));
    let runs = [
        s.export(&[
            "--target",
            "lightroom",
            "--copy-to",
            &a,
            "--move-to",
            &b,
            "--confirm-move",
            "--json",
        ]),
        s.export(&["--target", "lightroom", "--rejects-to", &r, "--json"]),
    ];
    for run in runs {
        assert_eq!(run.code, 1, "stdout {}\nstderr {}", run.stdout, run.stderr);
        let doc = run.json();
        assert_eq!(doc["schema"], "keepers.error/1");
        assert!(
            doc["code"] == "usage" || doc["code"] == "invalid_argument",
            "{doc}"
        );
        assert!(
            doc["message"].as_str().is_some_and(|m| !m.is_empty()),
            "{doc}"
        );
    }
    assert_eq!(tree(&s.shoot), before);
    for dir in [a, b, r] {
        assert!(!Path::new(&dir).exists(), "{dir}");
    }
    assert!(tree(&s.exports()).is_empty());
}

/// CLI: a bad `--select` exits 1 with `invalid_argument` and the specification's message.
#[test]
fn a_bad_select_gives_the_select_message() {
    let s = setup();
    for bad in ["best", "stars:0", "stars:6", "stars:"] {
        let run = s.export(&["--target", "lightroom", "--select", bad, "--json"]);
        run.assert_error(1, "invalid_argument", SELECT_MESSAGE);
    }
}

/// Acceptance 13 (CLI): a destination inside the shoot folder exits 1 with
/// `destination_inside_source` and its message.
#[test]
fn a_destination_inside_the_shoot_exits_1() {
    let s = setup();
    s.decide(0, &["--flag", "pick"]);
    let inside = s.file("sub").to_string_lossy().into_owned();
    let run = s.export(&["--target", "lightroom", "--copy-to", &inside, "--json"]);
    run.assert_error(
        1,
        "destination_inside_source",
        "Choose a destination outside the shoot folder.",
    );
    assert!(!s.file("sub").exists());
}

// ---------------------------------------------------------------------------------------------
// Export, list, undo
// ---------------------------------------------------------------------------------------------

/// Acceptance 10 (CLI): `export` writes and merges and prints its report; `export list` shows
/// the export; `export undo` restores the planted sidecar and removes the new one; a second undo
/// exits 6 with `already_undone`; an unknown export exits 1 with `not_found`; the list then shows
/// the export undone.
#[test]
fn acceptance_10_export_list_undo_and_undo_errors() {
    let s = setup();
    s.pick_two();
    let id = export_id(1);
    let report = s.export(&["--target", "lightroom", "--json"]).ok().json();
    assert_eq!(
        report,
        json!({
            "schema": "keepers.export.report/1",
            "export_id": id,
            "written": 1,
            "merged": 1,
            "backed_up": 1,
            "copied": 0,
            "moved": 0,
            "skipped": [],
            "errors": [],
            "cancelled": false
        })
    );
    assert_eq!(
        fs::read(s.file("IMG_0001.xmp")).unwrap(),
        case_file("lightroom-new", "IMG_0001.xmp")
    );
    assert_eq!(
        fs::read(s.file("IMG_0002.xmp")).unwrap(),
        case_file("merge-lightroom", "IMG_0002.xmp")
    );

    let shoot = s.shoot_str();
    let listed = s
        .keepers_strs(&[
            "export".into(),
            "list".into(),
            shoot.clone(),
            "--json".into(),
        ])
        .ok()
        .json();
    assert_eq!(
        listed,
        json!({
            "schema": "keepers.export.list/1",
            "shoot_id": shoot_id(),
            "exports": [{
                "export_id": id,
                "target": "lightroom",
                "created": FIXED_CLOCK,
                "operations": 2,
                "undone": false
            }]
        })
    );

    let undo = |export_id: &str| {
        s.keepers_strs(&[
            "export".into(),
            "undo".into(),
            export_id.to_string(),
            "--json".into(),
        ])
    };
    assert_eq!(
        undo(&id).ok().json(),
        json!({
            "schema": "keepers.export.undo/1",
            "export_id": id,
            "restored": 1,
            "removed": 1,
            "moved_back": 0,
            "errors": []
        })
    );
    assert!(!s.file("IMG_0001.xmp").exists());
    assert_eq!(
        fs::read(s.file("IMG_0002.xmp")).unwrap(),
        fs::read(export_set().join("IMG_0002.xmp")).unwrap()
    );

    undo(&id).assert_error(
        6,
        "already_undone",
        &format!("Export {id} was already undone."),
    );
    let unknown = format!("{}-0099", &shoot_id()[..8]);
    undo(&unknown).assert_error(1, "not_found", &format!("No export {unknown}."));

    let listed = s
        .keepers_strs(&["export".into(), "list".into(), shoot, "--json".into()])
        .ok()
        .json();
    assert_eq!(listed["exports"][0]["undone"], json!(true));
    assert_eq!(listed["exports"].as_array().unwrap().len(), 1);
}

/// CLI text output (without `--json`): a dry run prints the plan's summary sentence; an export
/// prints "Export {export_id}: wrote …"; `export list` one line per export with ", undone" once it
/// is; `export undo` "Export {export_id} undone: …".
#[test]
fn text_output_of_export_list_and_undo() {
    let s = setup();
    s.pick_two();
    let shoot = s.shoot_str();
    let id = export_id(1);

    let dry = s.export(&["--target", "lightroom", "--dry-run"]).ok();
    assert_eq!(
        dry.stdout_lines(),
        ["Will write 1 new sidecars and update 1 (backing up 1). No original file is changed."]
    );
    let run = s.export(&["--target", "lightroom"]).ok();
    assert_eq!(
        run.stdout_lines(),
        [format!(
            "Export {id}: wrote 1 new sidecars, updated 1, copied 0 files, moved 0 files."
        )]
    );
    let list = || {
        s.keepers_strs(&["export".into(), "list".into(), shoot.clone()])
            .ok()
    };
    assert_eq!(
        list().stdout_lines(),
        [format!("{id} {FIXED_CLOCK} lightroom 2 operations")]
    );
    let undone = s
        .keepers_strs(&["export".into(), "undo".into(), id.clone()])
        .ok();
    assert_eq!(
        undone.stdout_lines(),
        [format!(
            "Export {id} undone: restored 1, removed 1, moved back 0."
        )]
    );
    assert_eq!(
        list().stdout_lines(),
        [format!("{id} {FIXED_CLOCK} lightroom 2 operations, undone")]
    );
}

/// Acceptance 15 (CLI): `--dry-run` prints the plan and writes nothing: the shoot folder holds
/// the same files with the same bytes, and the data folder has no export log and no backup.
#[test]
fn acceptance_15_a_dry_run_writes_nothing() {
    let s = setup();
    s.pick_two();
    let before = tree(&s.shoot);
    let copies = s.tmp.path().join("copies");
    let copies_str = copies.to_string_lossy().into_owned();
    for extra in [
        vec!["--target", "lightroom", "--dry-run", "--json"],
        vec!["--target", "darktable", "--dry-run", "--json"],
        vec![
            "--target",
            "captureone",
            "--copy-to",
            copies_str.as_str(),
            "--dry-run",
            "--json",
        ],
    ] {
        let plan = s.export(&extra).ok().json();
        assert_eq!(plan["schema"], "keepers.export.plan/1", "{extra:?}");
        assert_eq!(plan["frames"], 2, "{extra:?}");
    }
    assert_eq!(tree(&s.shoot), before);
    assert!(tree(&s.exports()).is_empty());
    assert!(tree(&s.backups()).is_empty());
    assert!(!copies.exists());
}
