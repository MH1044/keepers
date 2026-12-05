//! Module 03 (faces and eyes), the command line: what the golden cases cannot check, the lines
//! on stderr and the exit codes of `keepers faces` and `keepers models`
//! (`docs/modules/03-faces-and-eyes.md`, acceptance 11, 16 and 18, Scope 11, the Messages list
//! and "Downloads and verification").
//!
//! Every run gets a fixed clock, its own data folder and its own models folder, and no
//! `ORT_DYLIB_PATH` unless a test passes one. No run downloads anything: `keepers models
//! download` is never run here. Models are installed by writing files where the registry puts
//! them: bytes that do not match a row are a damaged model; bytes of a row's size with a
//! verification record `{"sha256","size_bytes","mtime_ns"}` that matches the row and the file
//! are a verified model, which the Design notes say is trusted without hashing until its size or
//! mtime changes. The tests that need the real face models and the ONNX Runtime library read
//! `KEEPERS_MODELS_DIR` and skip with the line the specification gives when they are absent.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use keepers_core::env::{FsReader, OriginalReader};
use keepers_core::models::{Group, ModelEntry, Registry, runtime_library_name};
use serde_json::{Value, json};

const FIXED_CLOCK: &str = "2026-01-01T00:00:00.000Z";

/// Scope 11, `models_missing`. The specification writes the command in backticks inside the
/// quoted message; the line is accepted with or without them.
const MODELS_MISSING: [&str; 2] = [
    "Face and eye checks are off: the face models are not installed. Download them with \
     `keepers models download`.",
    "Face and eye checks are off: the face models are not installed. Download them with \
     keepers models download.",
];

/// Scope 11, `runtime_missing`.
const RUNTIME_MISSING: &str = "Face and eye checks are off: the ONNX Runtime library was not \
                               found. Put it in the models folder or next to Keepers.";

/// The `Damaged` message of the Messages list, which is also Scope 11's `model_damaged` line.
fn damaged(id: &str) -> String {
    format!("Model {id} is damaged (checksum mismatch). Download it again in Settings > Models.")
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

fn gen_basic() -> PathBuf {
    let dir = repository_root()
        .join("tests")
        .join("fixtures")
        .join("gen")
        .join("basic");
    assert!(
        dir.join("truth.toml").is_file(),
        "tests/fixtures/gen/basic is missing; run the fixture generator: \
         cargo run -p keepers-fixtures -- --out tests/fixtures/gen --seed 1"
    );
    dir
}

fn cc0_dir() -> PathBuf {
    repository_root().join("tests").join("fixtures").join("cc0")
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
}

/// Runs `keepers` from the repository root with the fixed clock, `data` and `models` as the data
/// and models folders, and `ORT_DYLIB_PATH` set to `ort` or removed.
fn keepers(args: &[&OsStr], data: &Path, models: &Path, ort: Option<&Path>) -> Run {
    let mut command = Command::new(env!("CARGO_BIN_EXE_keepers"));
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

/// `keepers faces <dir> <extra…>`.
fn faces(dir: &Path, extra: &[&str], setup: &Setup, ort: Option<&Path>) -> Run {
    let mut args: Vec<&OsStr> = vec![OsStr::new("faces"), dir.as_os_str()];
    args.extend(extra.iter().map(OsStr::new));
    keepers(&args, &setup.data, &setup.models, ort)
}

/// `keepers models <sub> --json`.
fn models_cmd(sub: &str, setup: &Setup) -> Run {
    keepers(
        &[OsStr::new("models"), OsStr::new(sub), OsStr::new("--json")],
        &setup.data,
        &setup.models,
        None,
    )
}

fn faces_rows(registry: &Registry) -> Vec<&ModelEntry> {
    registry.group(Group::Faces)
}

fn model_file(models: &Path, entry: &ModelEntry) -> PathBuf {
    models.join(&entry.id).join(&entry.file)
}

fn record_path(models: &Path, entry: &ModelEntry) -> PathBuf {
    models.join(&entry.id).join("verified.json")
}

/// Writes `bytes` where a row's file is installed.
fn put_model(models: &Path, entry: &ModelEntry, bytes: &[u8]) {
    let path = model_file(models, entry);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
}

/// Installs a row as a verified model without its real bytes: zeros of the row's size and a
/// record with the row's SHA-256 and size and the file's mtime (`FileMeta::mtime_ns`).
fn put_recorded_model(models: &Path, entry: &ModelEntry) {
    let size = usize::try_from(entry.size_bytes).expect("a model size fits in memory");
    put_model(models, entry, &vec![0u8; size]);
    let mtime = FsReader
        .metadata(&model_file(models, entry))
        .unwrap()
        .mtime_ns;
    let record = json!({"sha256": entry.sha256, "size_bytes": entry.size_bytes, "mtime_ns": mtime});
    fs::write(record_path(models, entry), record.to_string()).unwrap();
}

/// The serde name of a registry value.
fn name_of<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("a registry value serialises")
}

/// The `keepers.models/1` document expected for `flags` (installed, verified) per registry row.
fn models_document(registry: &Registry, flags: &[(bool, bool)]) -> Value {
    let rows: Vec<Value> = registry
        .models
        .iter()
        .zip(flags)
        .map(|(m, &(installed, verified))| {
            json!({
                "id": m.id,
                "task": name_of(&m.task),
                "group": name_of(&m.group),
                "size_bytes": m.size_bytes,
                "installed": installed,
                "verified": verified,
                "licence": m.licence,
            })
        })
        .collect();
    json!({"schema": "keepers.models/1", "models": rows})
}

/// The runtime library next to the `keepers` executable, which the CLI also tries.
fn runtime_beside_keepers() -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_BIN_EXE_keepers")).with_file_name(runtime_library_name());
    path.is_file().then_some(path)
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

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }
}

/// Checks a document of `keepers faces` in which no frame was checked, for `reason`, with
/// `frames` frames (Design notes, `keepers.faces/1`).
fn assert_unchecked_document(doc: &Value, reason: &str, frames: usize) {
    assert_eq!(doc["schema"], "keepers.faces/1");
    assert_eq!(doc["checked"], false);
    assert_eq!(doc["reason"], reason);
    let list = doc["frames"].as_array().expect("frames is an array");
    assert_eq!(list.len(), frames);
    for (i, frame) in list.iter().enumerate() {
        assert_eq!(frame["index"], json!(i), "frame {i}");
        assert!(frame["frame_id"].is_string(), "frame {i}");
        assert_eq!(frame["checked"], false, "frame {i}");
        assert_eq!(frame["reason"], reason, "frame {i}");
        for key in ["count", "judged", "closed", "uncertain", "too_small"] {
            assert_eq!(frame[key], Value::Null, "frame {i}: {key}");
        }
        assert_eq!(frame["summary"], "faces not checked", "frame {i}");
        assert_eq!(frame["faces"], json!([]), "frame {i}");
    }
    assert_eq!(doc["errors"], json!([]));
    assert_eq!(
        doc["summary"],
        json!({"frames": frames, "checked": 0, "recomputed": 0})
    );
}

/// Acceptance 11: with no models installed, `keepers faces gen/basic --json` exits 0, every
/// frame is `checked: false` with `reason: "models_missing"`, and stderr holds exactly the
/// `models_missing` line of Scope 11.
#[test]
fn acceptance_11_faces_without_models_exits_0_with_the_models_missing_line() {
    let s = setup();
    let run = faces(&gen_basic(), &["--json"], &s, None);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let lines = run.stderr_lines();
    assert_eq!(lines.len(), 1, "stderr: {lines:?}");
    assert!(MODELS_MISSING.contains(&lines[0]), "stderr: {lines:?}");
    assert_unchecked_document(&run.json(), "models_missing", 3);
}

/// Acceptance 11: the models folder does not need to exist, and the line is printed without
/// `--json` too.
#[test]
fn acceptance_11_the_models_missing_line_without_json_and_without_a_models_folder() {
    let s = setup();
    fs::remove_dir(&s.models).unwrap();
    let run = faces(&gen_basic(), &[], &s, None);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let lines = run.stderr_lines();
    assert!(
        lines.iter().any(|l| MODELS_MISSING.contains(l)),
        "stderr: {lines:?}"
    );
}

/// Scope 10 and 11: with `--progress jsonl --threads 1` the document is the same, stderr holds
/// the `models_missing` line once and every other stderr line is a JSON object.
#[test]
fn faces_with_jsonl_progress_keeps_the_line_and_the_document() {
    let s = setup();
    let run = faces(
        &gen_basic(),
        &["--json", "--progress", "jsonl", "--threads", "1"],
        &s,
        None,
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let lines = run.stderr_lines();
    let notices: Vec<&&str> = lines
        .iter()
        .filter(|l| MODELS_MISSING.contains(*l))
        .collect();
    assert_eq!(notices.len(), 1, "stderr: {lines:?}");
    for line in lines.iter().filter(|l| !MODELS_MISSING.contains(*l)) {
        let value: Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("a progress line is not JSON ({e}): {line}"));
        assert!(value.is_object(), "{line}");
    }
    assert_unchecked_document(&run.json(), "models_missing", 3);
}

/// Availability order: one face model installed (and damaged) and the other missing is still
/// `models_missing`.
#[test]
fn faces_with_one_face_model_missing_is_models_missing() {
    let s = setup();
    let registry = Registry::builtin();
    put_model(&s.models, faces_rows(&registry)[0], b"not a model");
    let run = faces(&gen_basic(), &["--json"], &s, None);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let lines = run.stderr_lines();
    assert_eq!(lines.len(), 1, "stderr: {lines:?}");
    assert!(MODELS_MISSING.contains(&lines[0]), "stderr: {lines:?}");
    assert_unchecked_document(&run.json(), "models_missing", 3);
}

/// Scope 11, `model_damaged`: both face models installed with bytes that do not match the
/// registry (and no record) give every frame `reason: "model_damaged"`, exit 0, and the `Damaged`
/// message on stderr, once. The availability check stops at the first damaged face model; the
/// registry lists yunet-2026may first, but either face model's id is accepted.
#[test]
fn faces_with_a_damaged_face_model_prints_the_damaged_line() {
    let s = setup();
    let registry = Registry::builtin();
    let rows = faces_rows(&registry);
    for row in &rows {
        put_model(&s.models, row, b"not a model");
    }
    let run = faces(&gen_basic(), &["--json"], &s, None);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let lines = run.stderr_lines();
    assert_eq!(lines.len(), 1, "stderr: {lines:?}");
    let expected: Vec<String> = rows.iter().map(|r| damaged(&r.id)).collect();
    assert!(
        expected.iter().any(|e| e == lines[0]),
        "stderr: {lines:?}, expected one of {expected:?}"
    );
    assert_unchecked_document(&run.json(), "model_damaged", 3);
}

/// Acceptance 18, Scope 11 `runtime_missing`: with both face models present and verified (zeros
/// of each row's size with a current record, trusted without hashing) and no runtime library —
/// no `ORT_DYLIB_PATH`, nothing in `<models>/onnxruntime/` — every frame has `reason:
/// "runtime_missing"`, exit 0, and stderr holds the `runtime_missing` line. A path in
/// `ORT_DYLIB_PATH` that does not exist, and files that exist but are not a library (at that
/// path and at `<models>/onnxruntime/<runtime_library_name()>`), count as missing too.
#[test]
fn acceptance_18_faces_prints_the_runtime_missing_line_when_no_runtime_loads() {
    if let Some(path) = runtime_beside_keepers() {
        println!(
            "skipped: {} lies next to keepers, so the runtime cannot be missing",
            path.display()
        );
        return;
    }
    let s = setup();
    let registry = Registry::builtin();
    for row in faces_rows(&registry) {
        put_recorded_model(&s.models, row);
    }
    let check = |run: &Run, what: &str| {
        assert_eq!(run.code, 0, "{what}: stderr: {}", run.stderr);
        assert_eq!(run.stderr_lines(), [RUNTIME_MISSING], "{what}");
        assert_unchecked_document(&run.json(), "runtime_missing", 3);
    };
    check(&faces(&gen_basic(), &["--json"], &s, None), "no runtime");
    let nowhere = s.tmp.path().join("nowhere").join(runtime_library_name());
    check(
        &faces(&gen_basic(), &["--json"], &s, Some(nowhere.as_path())),
        "ORT_DYLIB_PATH to a missing file",
    );
    let fake = s.tmp.path().join("fake").join(runtime_library_name());
    fs::create_dir_all(fake.parent().unwrap()).unwrap();
    fs::write(&fake, b"not a library").unwrap();
    let beside = s.models.join("onnxruntime").join(runtime_library_name());
    fs::create_dir_all(beside.parent().unwrap()).unwrap();
    fs::write(&beside, b"not a library either").unwrap();
    check(
        &faces(&gen_basic(), &["--json"], &s, Some(fake.as_path())),
        "files that are not a library",
    );
}

/// The (installed, verified) pairs of a `keepers.models/1` document, in order.
fn flags(doc: &Value) -> Vec<(bool, bool)> {
    doc["models"]
        .as_array()
        .expect("models is an array")
        .iter()
        .map(|m| {
            (
                m["installed"].as_bool().expect("installed is a bool"),
                m["verified"].as_bool().expect("verified is a bool"),
            )
        })
        .collect()
}

/// Acceptance 12, beside the golden case: `keepers models list --json` on an existing, empty
/// models folder lists every registry row in order, not installed and not verified, with the
/// row's id, task, group, size and licence; exit 0 and nothing on stderr.
#[test]
fn acceptance_12_models_list_in_an_empty_folder() {
    let s = setup();
    let registry = Registry::builtin();
    let run = models_cmd("list", &s);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stderr_lines().is_empty(), "stderr: {}", run.stderr);
    let none = vec![(false, false); registry.models.len()];
    assert_eq!(run.json(), models_document(&registry, &none));
}

/// "Downloads and verification": `models list` never hashes. A model file without a record is
/// installed and not verified, and listing writes no record.
#[test]
fn models_list_reports_a_file_without_a_record_installed_and_not_verified() {
    let s = setup();
    let registry = Registry::builtin();
    let yunet = registry
        .entry("yunet-2026may")
        .expect("yunet-2026may is a row");
    put_model(&s.models, yunet, b"not a model");
    let run = models_cmd("list", &s);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let mut expected = vec![(false, false); registry.models.len()];
    expected[0] = (true, false);
    assert_eq!(run.json(), models_document(&registry, &expected));
    assert!(
        !record_path(&s.models, yunet).exists(),
        "list wrote a record"
    );
}

/// "Downloads and verification": `models verify --json` re-hashes every installed model, prints
/// the document, prints the `Damaged` message on stderr for each mismatch and exits 3. No record
/// is written for the damaged file.
#[test]
fn models_verify_exits_3_with_the_damaged_line_for_a_damaged_model() {
    let s = setup();
    let registry = Registry::builtin();
    let yunet = registry
        .entry("yunet-2026may")
        .expect("yunet-2026may is a row");
    put_model(&s.models, yunet, b"not a model");
    let run = models_cmd("verify", &s);
    assert_eq!(
        run.code, 3,
        "stdout: {}\nstderr: {}",
        run.stdout, run.stderr
    );
    assert_eq!(run.stderr_lines(), [damaged("yunet-2026may").as_str()]);
    let mut expected = vec![(false, false); registry.models.len()];
    expected[0] = (true, false);
    assert_eq!(run.json(), models_document(&registry, &expected));
    assert!(!record_path(&s.models, yunet).exists());
}

/// `models verify --json` with nothing installed has nothing to hash: exit 0, nothing on stderr,
/// every row not installed.
#[test]
fn models_verify_exits_0_when_nothing_is_installed() {
    let s = setup();
    let registry = Registry::builtin();
    let run = models_cmd("verify", &s);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stderr_lines().is_empty(), "stderr: {}", run.stderr);
    let none = vec![(false, false); registry.models.len()];
    assert_eq!(run.json(), models_document(&registry, &none));
}

/// "Downloads and verification": `verified` comes from the record without hashing, and
/// `models verify` always re-hashes. Zeros of each face row's size with current records are
/// listed installed and verified; `models verify` finds both damaged, prints a `Damaged` line for
/// each, reports them not verified and exits 3.
#[test]
fn models_list_trusts_a_current_record_and_verify_rehashes() {
    let s = setup();
    let registry = Registry::builtin();
    let rows = faces_rows(&registry);
    for row in &rows {
        put_recorded_model(&s.models, row);
    }
    let in_faces = |m: &ModelEntry| rows.iter().any(|r| r.id == m.id);

    let list = models_cmd("list", &s);
    assert_eq!(list.code, 0, "stderr: {}", list.stderr);
    let trusted: Vec<(bool, bool)> = registry
        .models
        .iter()
        .map(|m| (in_faces(m), in_faces(m)))
        .collect();
    assert_eq!(flags(&list.json()), trusted);

    let verify = models_cmd("verify", &s);
    assert_eq!(verify.code, 3, "stderr: {}", verify.stderr);
    let lines: BTreeSet<String> = verify
        .stderr_lines()
        .iter()
        .map(|l| l.to_string())
        .collect();
    let expected: BTreeSet<String> = rows.iter().map(|r| damaged(&r.id)).collect();
    assert_eq!(lines, expected);
    let hashed: Vec<(bool, bool)> = registry
        .models
        .iter()
        .map(|m| (in_faces(m), false))
        .collect();
    assert_eq!(flags(&verify.json()), hashed);
}

/// Acceptance 16 from the command line: `keepers faces` run twice on a copy of gen/basic (and
/// twice with the installed models, when there are some) leaves the copy exactly as it was:
/// the same files, sizes, modification times and bytes.
#[test]
fn acceptance_16_keepers_faces_leaves_the_originals_untouched() {
    let s = setup();
    let shoot = s.tmp.path().join("shoot");
    copy_dir(&gen_basic(), &shoot);
    let before = snapshot(&shoot);
    for _ in 0..2 {
        let run = faces(&shoot, &["--json"], &s, None);
        assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    }
    if let Some(installed) = installed() {
        let data = s.tmp.path().join("data-with-models");
        fs::create_dir_all(&data).unwrap();
        for _ in 0..2 {
            let run = keepers(
                &[OsStr::new("faces"), shoot.as_os_str(), OsStr::new("--json")],
                &data,
                &installed.dir,
                installed.ort.as_deref(),
            );
            assert_eq!(run.code, 0, "stderr: {}", run.stderr);
        }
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
// With the face models and the runtime installed
// ---------------------------------------------------------------------------------------------

/// The installed models folder and the `ORT_DYLIB_PATH` to pass on.
struct Installed {
    dir: PathBuf,
    ort: Option<PathBuf>,
}

/// `KEEPERS_MODELS_DIR` (a relative value read against the repository root, where
/// `scripts/fetch-models.sh` puts `models`) holding every face model, and a runtime library in
/// `ORT_DYLIB_PATH` or `<models>/onnxruntime/`; otherwise `None` after printing the skip line.
fn installed() -> Option<Installed> {
    let registry = Registry::builtin();
    let rows = faces_rows(&registry);
    let skip_model =
        |id: &str| println!("skipped: model {id} not installed (scripts/fetch-models.sh)");
    let Some(value) = std::env::var_os("KEEPERS_MODELS_DIR").filter(|v| !v.is_empty()) else {
        skip_model(&rows[0].id);
        return None;
    };
    let dir = PathBuf::from(value);
    let dir = if dir.is_absolute() {
        dir
    } else {
        repository_root().join(dir)
    };
    for row in &rows {
        if !model_file(&dir, row).is_file() {
            skip_model(&row.id);
            return None;
        }
    }
    let ort = std::env::var_os("ORT_DYLIB_PATH")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let beside = dir.join("onnxruntime").join(runtime_library_name());
    if !ort.as_deref().is_some_and(Path::is_file) && !beside.is_file() {
        println!("skipped: ONNX Runtime not installed (scripts/fetch-models.sh)");
        return None;
    }
    Some(Installed { dir, ort })
}

/// Acceptance 18 with the real face models (needs them): the face models copied into an empty
/// models folder with no runtime library there, none in `ORT_DYLIB_PATH` and none next to
/// `keepers` give the `runtime_missing` line and reason.
#[test]
fn acceptance_18_runtime_missing_with_the_real_face_models() {
    let Some(installed) = installed() else {
        return;
    };
    if let Some(path) = runtime_beside_keepers() {
        println!(
            "skipped: {} lies next to keepers, so the runtime cannot be missing",
            path.display()
        );
        return;
    }
    let s = setup();
    let registry = Registry::builtin();
    for row in faces_rows(&registry) {
        let target = model_file(&s.models, row);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(model_file(&installed.dir, row), &target).unwrap();
    }
    let run = faces(&gen_basic(), &["--json"], &s, None);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert_eq!(run.stderr_lines(), [RUNTIME_MISSING]);
    assert_unchecked_document(&run.json(), "runtime_missing", 3);
}

/// Design notes "Summary text": count 0 → "no faces"; otherwise "{count} face" or
/// "{count} faces", then ", {closed} with eyes closed".
fn summary_rule(count: u64, closed: u64) -> String {
    match count {
        0 => "no faces".to_string(),
        1 => format!("1 face, {closed} with eyes closed"),
        n => format!("{n} faces, {closed} with eyes closed"),
    }
}

/// The keys of a JSON object.
fn keys(value: &Value) -> BTreeSet<&str> {
    value
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect()
}

/// Checks one checked frame of `keepers.faces/1` (Scope 10, Design notes) and returns its count.
fn check_checked_frame(frame: &Value, what: &str) -> u64 {
    assert_eq!(
        keys(frame),
        BTreeSet::from([
            "checked",
            "closed",
            "count",
            "faces",
            "frame_id",
            "index",
            "judged",
            "reason",
            "summary",
            "too_small",
            "uncertain"
        ]),
        "{what}"
    );
    assert_eq!(frame["checked"], true, "{what}");
    assert_eq!(frame["reason"], Value::Null, "{what}");
    let faces = frame["faces"].as_array().expect("faces is an array");
    let count = frame["count"].as_u64().expect("count is a number");
    assert_eq!(count as usize, faces.len(), "{what}: count");
    let tally = |state: &str| faces.iter().filter(|f| f["eyes"] == state).count() as u64;
    let closed = tally("closed");
    assert_eq!(
        frame["judged"],
        json!(tally("open") + closed),
        "{what}: judged"
    );
    assert_eq!(frame["closed"], json!(closed), "{what}: closed");
    assert_eq!(frame["uncertain"], json!(tally("uncertain")), "{what}");
    assert_eq!(frame["too_small"], json!(tally("too_small")), "{what}");
    assert_eq!(
        frame["summary"],
        summary_rule(count, closed),
        "{what}: summary"
    );
    for (n, face) in faces.iter().enumerate() {
        let what = format!("{what}, face {n}");
        assert_eq!(
            keys(face),
            BTreeSet::from([
                "box",
                "det_score",
                "ear_left",
                "ear_right",
                "eyes",
                "n",
                "sharpness"
            ]),
            "{what}"
        );
        assert_eq!(face["n"], json!(n), "{what}");
        let bbox: Vec<f64> = face["box"]
            .as_array()
            .expect("box is an array")
            .iter()
            .map(|v| v.as_f64().expect("a box value is a number"))
            .collect();
        assert_eq!(bbox.len(), 4, "{what}");
        assert!(
            bbox.iter().all(|v| (0.0..=1.0).contains(v)),
            "{what}: {bbox:?}"
        );
        let score = face["det_score"].as_f64().expect("det_score is a number");
        assert!((0.8..=1.0).contains(&score), "{what}: det_score {score}");
        let eyes = face["eyes"].as_str().expect("eyes is a string");
        assert!(
            ["open", "closed", "uncertain", "too_small"].contains(&eyes),
            "{what}: {eyes}"
        );
        if eyes == "too_small" {
            for key in ["sharpness", "ear_left", "ear_right"] {
                assert_eq!(face[key], Value::Null, "{what}: {key}");
            }
        } else {
            assert!(face["sharpness"].is_number(), "{what}: sharpness");
        }
    }
    count
}

/// Scope 10 and the Design notes (needs the models and the runtime): `keepers faces` on the CC0
/// set checks every frame (top-level `checked` true and `reason` null) and prints frames of the
/// `keepers.faces/1` shape whose counts agree with their faces, with detection scores of at
/// least 0.8 and the summary rule; each clear image's count equals its label (paths from
/// `keepers scan`); nothing is printed on stderr about face checks. `--threads 1` and
/// `--threads 3` on fresh data folders print identical documents, and a second run on the same
/// data recomputes nothing and prints the same frames.
#[test]
fn faces_on_the_cc0_set_with_models_is_checked_deterministic_and_cached() {
    let Some(installed) = installed() else {
        return;
    };
    let (first, second, scanned) = (setup(), setup(), setup());
    let dir = cc0_dir();
    let run_faces = |s: &Setup, threads: &str| {
        let run = keepers(
            &[
                OsStr::new("faces"),
                dir.as_os_str(),
                OsStr::new("--json"),
                OsStr::new("--threads"),
                OsStr::new(threads),
            ],
            &s.data,
            &installed.dir,
            installed.ort.as_deref(),
        );
        assert_eq!(run.code, 0, "stderr: {}", run.stderr);
        assert!(
            !run.stderr.contains("Face and eye checks are off"),
            "stderr: {}",
            run.stderr
        );
        run.json()
    };
    let doc = run_faces(&first, "1");
    assert_eq!(doc["schema"], "keepers.faces/1");
    assert_eq!(doc["checked"], true);
    assert_eq!(doc["reason"], Value::Null);
    assert_eq!(doc["errors"], json!([]));
    let frames = doc["frames"].as_array().expect("frames is an array");

    let scan = keepers(
        &[OsStr::new("scan"), dir.as_os_str(), OsStr::new("--json")],
        &scanned.data,
        &scanned.models,
        None,
    );
    assert_eq!(scan.code, 0, "stderr: {}", scan.stderr);
    let scan = scan.json();
    let paths: BTreeMap<u64, String> = scan["frames"]
        .as_array()
        .expect("scan frames")
        .iter()
        .map(|f| {
            (
                f["index"].as_u64().expect("an index"),
                f["files"][0]["path"].as_str().expect("a path").to_string(),
            )
        })
        .collect();
    assert_eq!(frames.len(), paths.len());

    let labels: toml::Table =
        toml::from_str(&fs::read_to_string(dir.join("labels.toml")).expect("labels.toml reads"))
            .expect("labels.toml parses");
    let clear: BTreeMap<String, u64> = labels["image"]
        .as_array()
        .expect("images")
        .iter()
        .filter(|i| i["clear"].as_bool() == Some(true))
        .map(|i| {
            (
                i["file"].as_str().expect("a file").to_string(),
                i["faces"].as_integer().expect("a count") as u64,
            )
        })
        .collect();
    let mut failures = Vec::new();
    for frame in frames {
        let index = frame["index"].as_u64().expect("an index");
        let path = &paths[&index];
        let count = check_checked_frame(frame, path);
        if let Some(&labelled) = clear.get(path)
            && labelled != count
        {
            failures.push(format!("{path}: {count} faces, {labelled} labelled"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    let total = frames.len();
    assert_eq!(
        doc["summary"],
        json!({"frames": total, "checked": total, "recomputed": total})
    );

    assert_eq!(
        run_faces(&second, "3"),
        doc,
        "--threads 3 differs from --threads 1"
    );
    let again = run_faces(&first, "1");
    assert_eq!(again["frames"], doc["frames"]);
    assert_eq!(
        again["summary"],
        json!({"frames": total, "checked": total, "recomputed": 0})
    );
}
