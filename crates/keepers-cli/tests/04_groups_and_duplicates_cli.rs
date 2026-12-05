//! Module 04 (groups and duplicates), the command line: what the golden cases cannot check, the
//! lines on stderr, the text summary and the exit codes of `keepers group`
//! (`docs/modules/04-groups-and-duplicates.md`, acceptance 11, 14, 17 and 18, Scope 10 and the
//! Design notes "CLI").
//!
//! Every run gets a fixed clock, its own data folder and its own models folder, and no
//! `ORT_DYLIB_PATH` unless a test passes one. Models are installed by writing files where the
//! registry puts them: bytes that do not match the row are a damaged model; a file of the row's
//! size with a verification record `{"sha256","size_bytes","mtime_ns"}` that matches the row and
//! the file is a verified model, trusted without hashing until its size or mtime changes. The
//! test that needs the real similarity model and the ONNX Runtime library reads
//! `KEEPERS_MODELS_DIR` and skips with the line `docs/TESTING.md` gives when they are absent.
//!
//! A run cancelled by Ctrl-C (exit 5, `cancelled`, "Grouping was cancelled.") cannot be reached
//! portably from a separate process; the core tests cancel the stage through its token.
//!
//! Expected documents and hashes come from `tests/fixtures/gen/*/truth.toml`, the golden cases of
//! `tests/cases/04-groups-and-duplicates/` and SHA-256 of the canonical settings texts (Scope 8),
//! computed with `sha256sum` and written out beside each test.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use keepers_core::env::{FsReader, OriginalReader};
use keepers_core::models::{Group, Registry, Task, runtime_library_name};
use serde_json::{Value, json};

const FIXED_CLOCK: &str = "2026-01-01T00:00:00.000Z";

/// Scope 10, `ModelMissing`. The specification writes the command in backticks inside the quoted
/// message; the line is accepted with or without them.
const SIMILARITY_MISSING: [&str; 2] = [
    "Grouping by similarity is limited: the similarity model is not installed. Download it with \
     `keepers models download --group similarity` for better groups.",
    "Grouping by similarity is limited: the similarity model is not installed. Download it with \
     keepers models download --group similarity for better groups.",
];

/// Scope 10, `RuntimeMissing`.
const SIMILARITY_RUNTIME_MISSING: &str = "Grouping by similarity is limited: the ONNX Runtime \
                                          library was not found. Put it in the models folder or \
                                          next to Keepers.";

/// Every Scope 10 line starts so.
const LIMITED: &str = "Grouping by similarity is limited:";

/// Scope 10, `ModelDamaged`, with and without the backticks.
fn similarity_damaged(id: &str) -> [String; 2] {
    [
        format!(
            "Grouping by similarity is limited: model {id} is damaged (checksum mismatch). \
             Download it again with `keepers models download --group similarity`."
        ),
        format!(
            "Grouping by similarity is limited: model {id} is damaged (checksum mismatch). \
             Download it again with keepers models download --group similarity."
        ),
    ]
}

/// Design notes "CLI": the message of a `--gap` value that is not a number from 0 to 60.
fn gap_message(value: &str) -> String {
    format!("--gap must be a number of seconds from 0 to 60, not '{value}'.")
}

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

/// A generated set, or a failure that says how to generate it.
fn gen_set(name: &str) -> PathBuf {
    let dir = repository_root()
        .join("tests")
        .join("fixtures")
        .join("gen")
        .join(name);
    assert!(
        dir.join("truth.toml").is_file(),
        "tests/fixtures/gen/{name} is missing; run the fixture generator: \
         cargo run -p keepers-fixtures -- --out tests/fixtures/gen --seed 1"
    );
    dir
}

/// The golden document of a case of `tests/cases/04-groups-and-duplicates/`.
fn golden(case: &str) -> Value {
    let path = repository_root()
        .join("tests")
        .join("cases")
        .join("04-groups-and-duplicates")
        .join(case)
        .join("expected.json");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A data folder and a models folder in a fresh temporary folder (the models folder is created
/// empty).
struct Setup {
    tmp: tempfile::TempDir,
    data: PathBuf,
    models: PathBuf,
}

fn setup() -> Setup {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let models = tmp.path().join("models");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&models).unwrap();
    Setup { tmp, data, models }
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

    /// The non-empty lines of stderr, without line endings.
    fn stderr_lines(&self) -> Vec<&str> {
        self.stderr
            .lines()
            .map(|l| l.trim_end_matches('\r'))
            .filter(|l| !l.is_empty())
            .collect()
    }

    /// The non-empty lines of stdout, without line endings.
    fn stdout_lines(&self) -> Vec<&str> {
        self.stdout
            .lines()
            .map(|l| l.trim_end_matches('\r'))
            .filter(|l| !l.is_empty())
            .collect()
    }

    /// The stderr lines that are Scope 10 lines.
    fn limited_lines(&self) -> Vec<&str> {
        self.stderr_lines()
            .into_iter()
            .filter(|l| l.starts_with(LIMITED))
            .collect()
    }
}

/// Runs `keepers` from the repository root with the fixed clock, `data` and `models` as the data
/// and models folders, and `ORT_DYLIB_PATH` set to `ort` or removed.
fn keepers(args: &[&OsStr], data: &Path, models: &Path, ort: Option<&Path>) -> Run {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_keepers"));
    command
        .args(args)
        .current_dir(repository_root())
        .env("KEEPERS_FIXED_CLOCK", FIXED_CLOCK)
        .env("KEEPERS_DATA_DIR", data)
        .env("KEEPERS_MODELS_DIR", models);
    match ort {
        Some(path) => command.env("ORT_DYLIB_PATH", path),
        None => command.env_remove("ORT_DYLIB_PATH"),
    };
    let output = command.output().expect("keepers runs");
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// `keepers group <dir> <extra…>` with the setup's folders and no `ORT_DYLIB_PATH`.
fn group(dir: &Path, extra: &[&str], setup: &Setup) -> Run {
    group_with(dir, extra, setup, None)
}

fn group_with(dir: &Path, extra: &[&str], setup: &Setup, ort: Option<&Path>) -> Run {
    let mut args: Vec<&OsStr> = vec![OsStr::new("group"), dir.as_os_str()];
    args.extend(extra.iter().map(OsStr::new));
    keepers(&args, &setup.data, &setup.models, ort)
}

/// The built-in registry's similarity row (`image_embedding` in the `similarity` group).
fn similarity_row(registry: &Registry) -> &keepers_core::models::ModelEntry {
    registry
        .group(Group::Similarity)
        .into_iter()
        .find(|e| e.task == Task::ImageEmbedding)
        .expect("the registry has a similarity model")
}

fn model_file(models: &Path, entry: &keepers_core::models::ModelEntry) -> PathBuf {
    models.join(&entry.id).join(&entry.file)
}

/// The runtime library next to the `keepers` executable, which the CLI also tries.
fn runtime_beside_keepers() -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_BIN_EXE_keepers")).with_file_name(runtime_library_name());
    path.is_file().then_some(path)
}

/// Copies the files of `from` (not its subfolders) whose names `keep` accepts into `to`.
fn copy_files(from: &Path, to: &Path, keep: impl Fn(&str) -> bool) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().unwrap().is_file() && keep(&name) {
            fs::copy(entry.path(), to.join(&name)).unwrap();
        }
    }
}

/// Size, modification time and bytes of every file under `dir`.
type Snapshot = BTreeMap<PathBuf, (u64, SystemTime, Vec<u8>)>;

fn snapshot(dir: &Path) -> Snapshot {
    let mut out = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let meta = fs::metadata(&path).unwrap();
            let bytes = fs::read(&path).unwrap();
            out.insert(path, (meta.len(), meta.modified().unwrap(), bytes));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Acceptance 11: hash-only runs and the Scope 10 lines
// ---------------------------------------------------------------------------------------------

/// Acceptance 11 and 3: with an empty models folder, `keepers group gen/bursts --json` exits 0,
/// prints the bursts golden document (`grouping: "hash_only"`) and holds exactly one stderr line,
/// the `ModelMissing` line of Scope 10.
#[test]
fn acceptance_11_group_without_the_similarity_model_is_hash_only_with_the_missing_line() {
    let s = setup();
    let run = group(&gen_set("bursts"), &["--json"], &s);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let lines = run.stderr_lines();
    assert_eq!(lines.len(), 1, "stderr: {lines:?}");
    assert!(SIMILARITY_MISSING.contains(&lines[0]), "stderr: {lines:?}");
    let doc = run.json();
    assert_eq!(doc["grouping"], "hash_only");
    assert_eq!(doc, golden("bursts"));
}

/// Acceptance 11 and Design notes "CLI": the line goes to stderr without `--json` too, and the
/// models folder does not need to exist; stdout holds the one summary line.
#[test]
fn acceptance_11_the_missing_line_without_json_and_without_a_models_folder() {
    let s = setup();
    fs::remove_dir(&s.models).unwrap();
    let run = group(&gen_set("bursts"), &[], &s);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let lines = run.limited_lines();
    assert_eq!(lines.len(), 1, "stderr: {}", run.stderr);
    assert!(SIMILARITY_MISSING.contains(&lines[0]), "stderr: {lines:?}");
    assert_eq!(
        run.stdout_lines(),
        ["4 groups, 4 singletons, 2 scenes; grouped by hash only."]
    );
}

/// Acceptance 11, `ModelDamaged`: the built-in registry's similarity file present with bytes of
/// the wrong size (no record) is damaged; the run is hash-only, exits 0, and stderr holds the
/// Scope 10 line naming `clip-vit-b32`, once.
#[test]
fn acceptance_11_a_damaged_similarity_model_prints_its_own_line() {
    let s = setup();
    let registry = Registry::builtin();
    let row = similarity_row(&registry);
    assert_eq!(row.id, "clip-vit-b32");
    let file = model_file(&s.models, row);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"not the similarity model").unwrap();
    let run = group(&gen_set("bursts"), &["--json"], &s);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let lines = run.stderr_lines();
    assert_eq!(lines.len(), 1, "stderr: {lines:?}");
    assert!(
        similarity_damaged("clip-vit-b32")
            .iter()
            .any(|l| l == lines[0]),
        "stderr: {lines:?}"
    );
    let doc = run.json();
    assert_eq!(doc["grouping"], "hash_only");
    assert_eq!(doc, golden("bursts"));
}

/// Acceptance 11, `RuntimeMissing`: the similarity file verified without its real bytes (a file
/// of the row's size, zeros, with a current verification record, trusted without hashing) and no
/// runtime library (no `ORT_DYLIB_PATH`, nothing in `<models>/onnxruntime/`) give the
/// `RuntimeMissing` line; so does an `ORT_DYLIB_PATH` and a `<models>/onnxruntime/` file that are
/// not a library. The run is hash-only and exits 0.
#[test]
fn acceptance_11_a_verified_model_without_a_runtime_prints_the_runtime_line() {
    if let Some(path) = runtime_beside_keepers() {
        println!(
            "skipped: {} lies next to keepers, so the runtime cannot be missing",
            path.display()
        );
        return;
    }
    let s = setup();
    let registry = Registry::builtin();
    let row = similarity_row(&registry);
    let file = model_file(&s.models, row);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let handle = fs::File::create(&file).unwrap();
    handle.set_len(row.size_bytes).unwrap();
    drop(handle);
    let mtime = FsReader.metadata(&file).unwrap().mtime_ns;
    let record = json!({"sha256": row.sha256, "size_bytes": row.size_bytes, "mtime_ns": mtime});
    fs::write(file.with_file_name("verified.json"), record.to_string()).unwrap();

    let check = |run: &Run, what: &str| {
        assert_eq!(run.code, 0, "{what}: stderr: {}", run.stderr);
        assert_eq!(run.stderr_lines(), [SIMILARITY_RUNTIME_MISSING], "{what}");
        assert_eq!(run.json()["grouping"], "hash_only", "{what}");
    };
    check(&group(&gen_set("bursts"), &["--json"], &s), "no runtime");
    let fake = s.tmp.path().join("fake").join(runtime_library_name());
    fs::create_dir_all(fake.parent().unwrap()).unwrap();
    fs::write(&fake, b"not a library").unwrap();
    let beside = s.models.join("onnxruntime").join(runtime_library_name());
    fs::create_dir_all(beside.parent().unwrap()).unwrap();
    fs::write(&beside, b"not a library either").unwrap();
    check(
        &group_with(&gen_set("bursts"), &["--json"], &s, Some(fake.as_path())),
        "files that are not a library",
    );
}

/// Design notes "Computing" and "CLI", with `--progress jsonl --threads 1`: every stderr line but
/// the Scope 10 line is a JSON object; the group stage sends `stage` (total 18), 18 `progress`
/// events and `done`; the Scope 10 line comes once, after the run (after the group stage's
/// `done`); the document is the golden one.
#[test]
fn progress_lines_and_the_missing_line_after_the_run() {
    let s = setup();
    let run = group(
        &gen_set("bursts"),
        &["--json", "--progress", "jsonl", "--threads", "1"],
        &s,
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let lines = run.stderr_lines();
    let notices: Vec<usize> = (0..lines.len())
        .filter(|&i| SIMILARITY_MISSING.contains(&lines[i]))
        .collect();
    assert_eq!(notices.len(), 1, "stderr: {lines:?}");
    let mut group_events = Vec::new();
    let mut done_at = None;
    for (i, line) in lines.iter().enumerate() {
        if i == notices[0] {
            continue;
        }
        let value: Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("a progress line is not JSON ({e}): {line}"));
        assert!(value.is_object(), "{line}");
        if value["stage"] == "group" {
            if value["event"] == "done" {
                done_at = Some(i);
            }
            group_events.push(value);
        }
    }
    assert_eq!(
        group_events.first(),
        Some(&json!({"event": "stage", "stage": "group", "total": 18}))
    );
    assert_eq!(
        group_events.last(),
        Some(&json!({"event": "done", "stage": "group"}))
    );
    let progress = group_events
        .iter()
        .filter(|e| e["event"] == "progress")
        .count();
    assert_eq!(progress, 18);
    let done_at = done_at.expect("the group stage sends done");
    assert!(
        notices[0] > done_at,
        "the line comes after the run: {lines:?}"
    );
    assert_eq!(run.json(), golden("bursts"));
}

// ---------------------------------------------------------------------------------------------
// Acceptance 18 and Design notes "CLI": options, errors and the summary line
// ---------------------------------------------------------------------------------------------

/// Acceptance 18 and Design notes "CLI": `--gap` takes a number of seconds from 0 to 60; 61,
/// 60.5, a negative number (values starting with `-` are read as values), words, NaN and
/// infinity exit 1 with code `usage` and the one message naming the value as given. The value is
/// checked before the scan, so a path that is not a folder still gets the `--gap` message; a
/// failed run prints no Scope 10 line. Without `--json` the message goes to stderr.
#[test]
fn acceptance_18_gap_out_of_range_exits_1_with_its_message() {
    let s = setup();
    for value in ["61", "60.5", "-1", "-0.5", "two", "NaN", "inf", ""] {
        let run = group(&gen_set("bursts"), &["--json", "--gap", value], &s);
        assert_eq!(run.code, 1, "--gap {value:?}: stdout {}", run.stdout);
        assert_eq!(
            run.json(),
            json!({"schema": "keepers.error/1", "code": "usage", "message": gap_message(value)}),
            "--gap {value:?}"
        );
        assert!(
            run.limited_lines().is_empty(),
            "--gap {value:?}: {}",
            run.stderr
        );
    }
    let not_a_folder = gen_set("bursts").join("truth.toml");
    let run = group(&not_a_folder, &["--json", "--gap", "61"], &s);
    assert_eq!(run.code, 1);
    assert_eq!(run.json()["message"], gap_message("61"));
    let run = group(&gen_set("bursts"), &["--gap", "61"], &s);
    assert_eq!(run.code, 1);
    assert!(
        run.stderr.contains(&gap_message("61")),
        "stderr: {}",
        run.stderr
    );
}

/// Design notes "CLI" and Scope 8: `--gap` 0, 60 and 0.5 are in range and give the hashes of
/// `{"burst_gap_s":0.0|60.0|0.5,"grouping":"hash_only","max_group":40,"strictness":"normal"}`
/// (sha256sum: 1421feebcb4ae93d, 966a9614e6196417, e8af789f1041af8d); `-0` is read as 0 and
/// hashes as 0.0. The groups do not change: the time candidates added by a longer gap join
/// distinct scenes, which are never confirmed, and with no time candidate the bursts are still
/// joined by their hash candidates.
#[test]
fn gaps_in_range_change_the_settings_hash_only() {
    let s = setup();
    let expected_groups = golden("bursts")["groups"].clone();
    for (value, hash) in [
        ("0", "1421feebcb4ae93d"),
        ("60", "966a9614e6196417"),
        ("0.5", "e8af789f1041af8d"),
        ("-0", "1421feebcb4ae93d"),
    ] {
        let run = group(&gen_set("bursts"), &["--json", "--gap", value], &s);
        assert_eq!(run.code, 0, "--gap {value}: stderr {}", run.stderr);
        let doc = run.json();
        assert_eq!(doc["settings_hash"], hash, "--gap {value}");
        assert_eq!(doc["groups"], expected_groups, "--gap {value}");
    }
}

/// Design notes "CLI": `--strictness` takes loose, normal or strict; another value is a `usage`
/// error (exit 1); strict gives its hash (sha256sum of the canonical text: ef895c1c08d0621c).
#[test]
fn strictness_takes_loose_normal_or_strict() {
    let s = setup();
    let run = group(
        &gen_set("bursts"),
        &["--json", "--strictness", "medium"],
        &s,
    );
    assert_eq!(run.code, 1, "stdout: {}", run.stdout);
    assert_eq!(run.json()["code"], "usage");
    for (value, hash) in [
        ("loose", "bbf23f4b6c1c994c"),
        ("normal", "8d543f4ea86421a4"),
        ("strict", "ef895c1c08d0621c"),
    ] {
        let run = group(&gen_set("bursts"), &["--json", "--strictness", value], &s);
        assert_eq!(run.code, 0, "--strictness {value}: stderr {}", run.stderr);
        assert_eq!(run.json()["settings_hash"], hash, "--strictness {value}");
    }
}

/// Acceptance 18 and Design notes "CLI": without `--json`, one line `{G} groups, {S} singletons,
/// {N} scenes; grouped by hash only.` with "1 group", "1 singleton" and "1 scene" in the
/// singular. Each folder's counts are worked out by hand from its frames in truth.toml:
/// - gen/bursts: 4 groups, 4 singletons, 2 scenes (the bursts golden case).
/// - gen/long-burst: 2 groups, no singleton, 1 scene (the long-burst golden case).
/// - A1, A2 and S1 (10:00:00.0, .2 and 10:00:50): {A1, A2}, S1 alone, one scene (49.8 s).
/// - S1, P1 and P2 (10:00:50, 10:03:00, 10:06:20): {P1, P2} through the hash candidate (200 s),
///   S1 alone, three scenes (130 s and 200 s gaps).
/// - S1 alone: no group, 1 singleton, 1 scene.
/// - S1 and S2 (30 s apart, distinct scenes): no group, 2 singletons, 1 scene.
/// - gen/containers/broken (no usable frame): nothing at all.
#[test]
fn acceptance_18_the_text_summary_line() {
    let s = setup();
    let bursts = gen_set("bursts");
    let subset = |name: &str, files: &[&str]| -> PathBuf {
        let dir = s.tmp.path().join(name);
        copy_files(&bursts, &dir, |f| files.contains(&f));
        dir
    };
    let cases = [
        (
            bursts.clone(),
            "4 groups, 4 singletons, 2 scenes; grouped by hash only.",
        ),
        (
            gen_set("long-burst"),
            "2 groups, 0 singletons, 1 scene; grouped by hash only.",
        ),
        (
            subset(
                "a1-a2-s1",
                &["IMG_0001.jpg", "IMG_0002.jpg", "IMG_0013.jpg"],
            ),
            "1 group, 1 singleton, 1 scene; grouped by hash only.",
        ),
        (
            subset(
                "s1-p1-p2",
                &["IMG_0013.jpg", "IMG_0017.jpg", "IMG_0018.jpg"],
            ),
            "1 group, 1 singleton, 3 scenes; grouped by hash only.",
        ),
        (
            subset("s1", &["IMG_0013.jpg"]),
            "0 groups, 1 singleton, 1 scene; grouped by hash only.",
        ),
        (
            subset("s1-s2", &["IMG_0013.jpg", "IMG_0014.jpg"]),
            "0 groups, 2 singletons, 1 scene; grouped by hash only.",
        ),
        (
            gen_set("containers").join("broken"),
            "0 groups, 0 singletons, 0 scenes; grouped by hash only.",
        ),
    ];
    for (dir, line) in cases {
        let run = group(&dir, &[], &s);
        assert_eq!(run.code, 0, "{}: stderr {}", dir.display(), run.stderr);
        assert_eq!(run.stdout_lines(), [line], "{}", dir.display());
    }
}

// ---------------------------------------------------------------------------------------------
// Acceptance 17 and 14 from the command line
// ---------------------------------------------------------------------------------------------

/// Acceptance 17: a second `keepers group --json` over the unchanged gen/bursts in the same data
/// folder recomputes nothing (`summary.recomputed` 0) and prints the first document otherwise
/// unchanged; a third run with `--strictness strict` recomputes nothing and prints another
/// settings hash (ef895c1c08d0621c), the groups unchanged.
#[test]
fn acceptance_17_a_second_run_recomputes_nothing() {
    let s = setup();
    let bursts = gen_set("bursts");
    let first = group(&bursts, &["--json"], &s);
    assert_eq!(first.code, 0, "stderr: {}", first.stderr);
    let first = first.json();
    assert_eq!(first["summary"], json!({"frames": 18, "recomputed": 18}));

    let second = group(&bursts, &["--json"], &s);
    assert_eq!(second.code, 0, "stderr: {}", second.stderr);
    let second = second.json();
    let mut expected = first.clone();
    expected["summary"]["recomputed"] = json!(0);
    assert_eq!(second, expected);

    let strict = group(&bursts, &["--json", "--strictness", "strict"], &s);
    assert_eq!(strict.code, 0, "stderr: {}", strict.stderr);
    let strict = strict.json();
    expected["settings_hash"] = json!("ef895c1c08d0621c");
    assert_eq!(strict, expected);
}

/// Acceptance 14 from the command line: `keepers group` run twice on a copy of gen/bursts (and
/// with `--strictness loose`) leaves the copy exactly as it was: the same files, sizes,
/// modification times and bytes, nothing added beside them.
#[test]
fn acceptance_14_keepers_group_leaves_the_originals_untouched() {
    let s = setup();
    let shoot = s.tmp.path().join("shoot");
    copy_files(&gen_set("bursts"), &shoot, |_| true);
    let before = snapshot(&shoot);
    let runs: [&[&str]; 3] = [&["--json"], &[], &["--json", "--strictness", "loose"]];
    for extra in runs {
        let run = group(&shoot, extra, &s);
        assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    }
    let after = snapshot(&shoot);
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>(),
        "a file appeared or disappeared beside the originals"
    );
    for (path, (len, modified, bytes)) in &before {
        let (len_after, modified_after, bytes_after) = &after[path];
        assert_eq!(
            (len, modified),
            (len_after, modified_after),
            "{}",
            path.display()
        );
        assert!(bytes == bytes_after, "{} changed", path.display());
    }
}

// ---------------------------------------------------------------------------------------------
// With the similarity model and the runtime installed
// ---------------------------------------------------------------------------------------------

/// Acceptance 4 and 11 from the command line (needs the similarity model and the runtime):
/// `KEEPERS_MODELS_DIR` (a relative value read against the repository root, an empty value as
/// unset) holding `clip-vit-b32`, and a runtime library in `ORT_DYLIB_PATH` or
/// `<models>/onnxruntime/`, give `grouping: "clip"`, the bursts groups of truth.toml, the `clip`
/// settings hash (sha256sum of `{"burst_gap_s":2.0,"grouping":"clip","max_group":40,
/// "strictness":"normal"}`: fd061ef9b1da864b), no Scope 10 line, and a summary line ending
/// "grouped by clip similarity.".
#[test]
fn group_with_the_similarity_model_groups_by_clip_similarity() {
    let registry = Registry::builtin();
    let row = similarity_row(&registry);
    let skip_model = || {
        println!(
            "skipped: model {} not installed (scripts/fetch-models.sh)",
            row.id
        )
    };
    let Some(value) = std::env::var_os("KEEPERS_MODELS_DIR").filter(|v| !v.is_empty()) else {
        skip_model();
        return;
    };
    let dir = PathBuf::from(value);
    let dir = if dir.is_absolute() {
        dir
    } else {
        repository_root().join(dir)
    };
    if !model_file(&dir, row).is_file() {
        skip_model();
        return;
    }
    let ort = std::env::var_os("ORT_DYLIB_PATH")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let beside = dir.join("onnxruntime").join(runtime_library_name());
    if !ort.as_deref().is_some_and(Path::is_file) && !beside.is_file() {
        println!("skipped: ONNX Runtime not installed (scripts/fetch-models.sh)");
        return;
    }
    let s = setup();
    let bursts = gen_set("bursts");
    let run = keepers(
        &[
            OsStr::new("group"),
            bursts.as_os_str(),
            OsStr::new("--json"),
        ],
        &s.data,
        &dir,
        ort.as_deref(),
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.limited_lines().is_empty(), "stderr: {}", run.stderr);
    let doc = run.json();
    assert_eq!(doc["grouping"], "clip");
    assert_eq!(doc["settings_hash"], "fd061ef9b1da864b");
    assert_eq!(doc["groups"], golden("bursts")["groups"]);
    assert_eq!(doc["summary"], json!({"frames": 18, "recomputed": 18}));

    let text = keepers(
        &[OsStr::new("group"), bursts.as_os_str()],
        &s.data,
        &dir,
        ort.as_deref(),
    );
    assert_eq!(text.code, 0, "stderr: {}", text.stderr);
    let lines = text.stdout_lines();
    assert_eq!(lines.len(), 1, "stdout: {}", text.stdout);
    assert!(
        lines[0].starts_with("4 groups, 4 singletons, ")
            && lines[0].ends_with("; grouped by clip similarity."),
        "{}",
        lines[0]
    );
}
