//! Invariant 1 of `docs/ARCHITECTURE.md` §7, originals are read-only: the SHA-256, size and
//! modification time of every generated fixture are unchanged after `scan`, a rescan, reading
//! each frame's preview and working image, `score`, `faces` and `group` (each a first and a
//! cached run), and no file appears beside them (module 01, acceptance test 15; module 02,
//! acceptance test 15; module 03, acceptance test 16; module 04, acceptance test 14). Exports for
//! every editor, a copy and a move of the `export` set leave every original as it was, a moved
//! one at its destination (module 07, acceptance test 16). Later modules add their operations
//! here (`docs/TESTING.md` §7).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use keepers_core::env::{CancelToken, Env, FixedClock, Timestamp};
use keepers_core::export::{self, ExportOptions, ExportSource, RealFs, Selection, Target};
use keepers_core::faces;
use keepers_core::group::{self, GroupSettings};
use keepers_core::ingest::{self, ScanError, ScanOptions, ScanResult, ShootCache};
use keepers_core::models::{self, Models};
use keepers_core::paths::DataDir;
use keepers_core::progress::NoProgress;
use keepers_core::rank::{Change, CullSettings, CulledShoot, Flag};
use keepers_core::score::{self, ScoreOptions};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The generated sets that hold originals.
const SETS: [&str; 8] = [
    "basic",
    "exif",
    "containers",
    "pairs",
    "blur-ladder",
    "exposure",
    "motion",
    "dof",
];

/// The module 04 sets, which are scanned and grouped (module 04, acceptance test 14).
const GROUP_SETS: [&str; 2] = ["bursts", "long-burst"];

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

/// `tests/fixtures/gen`, or a failure that says how to generate it.
fn gen_root() -> PathBuf {
    let generated = repository_root().join("tests").join("fixtures").join("gen");
    for set in SETS.iter().chain(&GROUP_SETS) {
        assert!(
            generated.join(set).join("truth.toml").is_file(),
            "tests/fixtures/gen/{set} is missing; run the fixture generator: \
             cargo run -p keepers-fixtures -- --out tests/fixtures/gen --seed 1"
        );
    }
    generated
}

#[derive(Debug, PartialEq, Eq)]
struct Seen {
    len: u64,
    modified: SystemTime,
    sha256: String,
}

/// Every file under `dir` with its size, mtime and SHA-256.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Seen> {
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
            let sha256 = Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            out.insert(
                path,
                Seen {
                    len: meta.len(),
                    modified: meta.modified().unwrap(),
                    sha256,
                },
            );
        }
    }
    out
}

fn env() -> Env {
    Env::fixed(
        "2026-01-01T00:00:00.000Z"
            .parse::<Timestamp>()
            .expect("a valid timestamp"),
    )
}

fn scan(root: &Path, data: &Path) -> ScanResult {
    let options = ScanOptions {
        data_dir: DataDir::under(data),
        threads: 1,
    };
    match ingest::scan(root, &options, &env(), &NoProgress, &CancelToken::new()) {
        Ok(result) => result,
        Err(ScanError::NotAFolder(p)) => panic!("not a folder: {}", p.display()),
        Err(ScanError::NoSupportedFiles) => panic!("{}: no supported files", root.display()),
        Err(ScanError::Io(e)) => panic!("{}: i/o error: {e}", root.display()),
        Err(ScanError::JournalWrite(e)) => panic!("{}: journal write: {e}", root.display()),
    }
}

/// Scores every frame of the shoot with the built-in scorers; every frame must be scored.
fn score_all(cache: &ShootCache, frames: usize, root: &Path) {
    let scorers = score::builtin_scorers();
    let summary = match score::score_shoot(
        cache,
        &scorers,
        &ScoreOptions { threads: 2 },
        &NoProgress,
        &CancelToken::new(),
    ) {
        Ok(summary) => summary,
        Err(e) => panic!("{}: score failed: {e}", root.display()),
    };
    assert!(
        summary.errors.is_empty(),
        "{}: {:?}",
        root.display(),
        summary
            .errors
            .iter()
            .map(|e| e.message.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(summary.scored as usize, frames, "{}", root.display());
}

/// The models of `KEEPERS_MODELS_DIR` (a relative value is read against the repository root)
/// with the runtime of `ORT_DYLIB_PATH` or beside them; an empty variable counts as unset, as in
/// `tests/support/faces_models.rs`. Without them the faces step checks nothing and the group step
/// groups by hash only, and both are still run: they must not touch an original either.
fn face_models() -> Models {
    let dir = match std::env::var_os("KEEPERS_MODELS_DIR").filter(|v| !v.is_empty()) {
        Some(value) if Path::new(&value).is_absolute() => PathBuf::from(value),
        Some(value) => repository_root().join(value),
        None => repository_root().join("target").join("no-models"),
    };
    let mut runtime = Vec::new();
    if let Some(path) = std::env::var_os("ORT_DYLIB_PATH").filter(|v| !v.is_empty()) {
        runtime.push(PathBuf::from(path));
    }
    runtime.push(dir.join("onnxruntime").join(models::runtime_library_name()));
    Models::open(&dir, &runtime)
}

/// Looks for faces in every frame of the shoot (a ready run or an unavailable one).
fn faces_all(cache: &mut ShootCache, models: &Models, root: &Path) {
    if faces::faces_shoot(cache, models, &NoProgress, &CancelToken::new()).is_err() {
        panic!("{}: faces failed", root.display());
    }
}

/// Groups the shoot's frames with the default settings (by similarity when the model is
/// installed, else by hash only); the run must not fail.
fn group_all(cache: &mut ShootCache, models: &Models, root: &Path) {
    let settings = GroupSettings::default();
    if let Err(e) = group::group_shoot(cache, &settings, models, &NoProgress, &CancelToken::new()) {
        panic!("{}: group failed: {e}", root.display());
    }
}

/// Scans a set twice and groups it twice (a first run, then a cached one).
fn exercise_group(root: &Path, data: &Path, models: &Models) -> usize {
    let first = scan(root, data);
    let again = scan(root, data);
    assert_eq!(again.frames.len(), first.frames.len());
    let mut cache = ShootCache::open(&DataDir::under(data), &first.shoot_id, &env())
        .unwrap_or_else(|_| panic!("the cache of {} opens", root.display()));
    group_all(&mut cache, models, root);
    group_all(&mut cache, models, root);
    drop(cache);
    first.frames.len()
}

/// Scans a set twice, reads every frame's preview bytes and working image, scores it twice,
/// looks for faces twice and groups it twice (each a first run, then a cached one).
fn exercise(root: &Path, data: &Path, models: &Models) -> usize {
    let first = scan(root, data);
    let again = scan(root, data);
    assert_eq!(again.frames.len(), first.frames.len());
    let mut cache = ShootCache::open(&DataDir::under(data), &first.shoot_id, &env())
        .unwrap_or_else(|_| panic!("the cache of {} opens", root.display()));
    for frame in &first.frames {
        assert!(ingest::read_preview_bytes(&cache, &frame.frame_id).is_ok());
        assert!(ingest::working_image(&cache, &frame.frame_id).is_ok());
    }
    score_all(&cache, first.frames.len(), root);
    score_all(&cache, first.frames.len(), root);
    faces_all(&mut cache, models, root);
    faces_all(&mut cache, models, root);
    group_all(&mut cache, models, root);
    group_all(&mut cache, models, root);
    drop(cache);
    first.frames.len()
}

/// Acceptance 15 (modules 01 and 02), 16 (module 03) and 14 (module 04): SHA-256, size and
/// mtime of every fixture file are unchanged after `scan` (and a rescan, reading previews and
/// working images, `score`, `faces` and `group` twice each; the module 04 sets are scanned and
/// grouped twice), and no file is added or removed.
#[test]
fn acceptance_15_scan_leaves_every_original_untouched() {
    let generated = gen_root();
    let before = snapshot(&generated);
    assert!(
        before.len() >= 55,
        "the generated sets hold {} files",
        before.len()
    );
    let tmp = tempfile::tempdir().unwrap();
    let models = face_models();
    let mut frames = 0;
    for set in SETS {
        frames += exercise(&generated.join(set), &tmp.path().join(set), &models);
    }
    assert!(frames >= 40, "{frames} frames scanned and scored");
    let mut grouped = 0;
    for set in GROUP_SETS {
        grouped += exercise_group(&generated.join(set), &tmp.path().join(set), &models);
    }
    assert_eq!(grouped, 68, "the module 04 sets hold 18 and 50 frames");
    let after = snapshot(&generated);
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>(),
        "a file appeared or disappeared beside the originals"
    );
    for (path, seen) in &before {
        assert_eq!(&after[path], seen, "{} changed", path.display());
    }
}

/// Originals are opened read-only: a copy of the exif and containers sets whose files are all
/// marked read-only scans with every frame listed and no `unreadable` error.
#[test]
fn read_only_originals_scan_completely() {
    let generated = gen_root();
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("read-only");
    fs::create_dir_all(&shoot).unwrap();
    let mut copies = Vec::new();
    for set in ["exif", "containers"] {
        for entry in fs::read_dir(generated.join(set)).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() && path.file_name().is_some_and(|n| n != "truth.toml") {
                let copy = shoot.join(path.file_name().unwrap());
                fs::copy(&path, &copy).unwrap();
                copies.push(copy);
            }
        }
    }
    let mut originals = Vec::new();
    for copy in &copies {
        let permissions = fs::metadata(copy).unwrap().permissions();
        let mut read_only = permissions.clone();
        read_only.set_readonly(true);
        fs::set_permissions(copy, read_only).unwrap();
        originals.push(permissions);
    }
    let before = snapshot(&shoot);

    let result = scan(&shoot, &tmp.path().join("data"));
    let errors: Vec<&str> = result.errors.iter().map(|e| e.message.as_str()).collect();
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(result.frames.len(), 16);
    assert_eq!(snapshot(&shoot), before);

    // Give the files their permissions back so the temporary folder can be removed.
    for (copy, permissions) in copies.iter().zip(originals) {
        fs::set_permissions(copy, permissions).unwrap();
    }
}

/// Size, mtime and SHA-256 of one file.
fn seen(path: &Path) -> Seen {
    let meta = fs::metadata(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let bytes = fs::read(path).unwrap();
    Seen {
        len: meta.len(),
        modified: meta.modified().unwrap(),
        sha256: Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    }
}

/// Every original of `source` (each file of each frame) as found under `root`.
fn originals_under(source: &ExportSource, root: &Path) -> BTreeMap<String, Seen> {
    source
        .frames
        .iter()
        .flat_map(|f| f.files.iter())
        .map(|file| (file.path.clone(), seen(&root.join(&file.path))))
        .collect()
}

/// Plans and runs one export of every frame; the run must report no error.
fn export_all(source: &ExportSource, opts: &ExportOptions, data: &DataDir) -> Value {
    let plan = match export::plan_export(source, opts, &RealFs) {
        Ok(plan) => plan,
        Err(e) => panic!("plan_export failed with {}: {e}", e.code()),
    };
    let report = match export::run_export(
        &plan,
        data,
        &env(),
        &RealFs,
        &NoProgress,
        &CancelToken::new(),
    ) {
        Ok(report) => serde_json::to_value(&report).unwrap(),
        Err(e) => panic!("run_export failed with {}: {e}", e.code()),
    };
    assert_eq!(report["errors"], json!([]), "{report}");
    assert_eq!(report["cancelled"], json!(false), "{report}");
    report
}

/// Acceptance 16 (module 07): on a copy of the `export` set, a Lightroom Classic, a Capture One
/// and a darktable export of every frame, then a copy and a move of the picked frames (every
/// frame but the one whose sidecar is not well-formed) to folders outside the shoot, leave the
/// size, mtime and SHA-256 of every original as they were; the moved originals are checked at
/// their destination. The generated set itself is not touched.
#[test]
fn acceptance_16_export_copy_and_move_leave_every_original_untouched() {
    let generated = repository_root()
        .join("tests")
        .join("fixtures")
        .join("gen")
        .join("export");
    assert!(
        generated.join("truth.toml").is_file(),
        "tests/fixtures/gen/export is missing; run the fixture generator: \
         cargo run -p keepers-fixtures -- --out tests/fixtures/gen --seed 1"
    );
    let generated_before = snapshot(&generated);
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    fs::create_dir_all(&shoot).unwrap();
    for entry in fs::read_dir(&generated).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() && entry.file_name() != "truth.toml" {
            fs::copy(entry.path(), shoot.join(entry.file_name())).unwrap();
        }
    }
    let data_root = tmp.path().join("data");
    let data = DataDir::under(&data_root);
    let scanned = scan(&shoot, &data_root);
    let mut culled = match CulledShoot::unanalysed(&scanned, &data, &CullSettings::default()) {
        Ok(culled) => culled,
        Err(e) => panic!("{e}"),
    };
    let source = export::source_of(&shoot, &scanned, &culled);
    let before = originals_under(&source, &shoot);
    assert_eq!(
        before.len(),
        10,
        "nine frames, one of them a RAW + JPEG pair"
    );
    let every_frame = |target| ExportOptions {
        target,
        selection: Selection::All,
        ..ExportOptions::default()
    };

    for target in [Target::Lightroom, Target::CaptureOne, Target::Darktable] {
        export_all(&source, &every_frame(target), &data);
        assert_eq!(
            originals_under(&source, &shoot),
            before,
            "after the {} export",
            serde_json::to_value(target).unwrap()
        );
    }

    // Every frame but frame 6 (IMG_0007.CR3, whose sidecar is not well-formed) is picked and
    // travels; its own original stays where it is.
    let picked: Vec<u32> = (0..9).filter(|&i| i != 6).collect();
    if let Err(e) = culled.decide(
        &picked,
        Change::Flag(Flag::Pick),
        &FixedClock(
            "2026-01-01T00:00:00.000Z"
                .parse::<Timestamp>()
                .expect("a valid timestamp"),
        ),
    ) {
        panic!("{e}");
    }
    let keepers = export::source_of(&shoot, &scanned, &culled);
    let stays = "IMG_0007.CR3";
    let travelling: BTreeMap<String, Seen> = originals_under(&keepers, &shoot)
        .into_iter()
        .filter(|(path, _)| path != stays)
        .collect();
    assert_eq!(travelling.len(), 9);

    let copies = tmp.path().join("copies");
    let copied = export_all(
        &keepers,
        &ExportOptions {
            target: Target::CaptureOne,
            copy_to: Some(copies.clone()),
            ..ExportOptions::default()
        },
        &data,
    );
    assert!(copied["copied"].as_u64().unwrap() >= 9, "{copied}");
    assert_eq!(originals_under(&source, &shoot), before, "after the copy");
    for (path, original) in &travelling {
        let copy = seen(&copies.join(path));
        assert_eq!(
            (copy.len, &copy.sha256),
            (original.len, &original.sha256),
            "{path}"
        );
    }

    let moved_to = tmp.path().join("moved");
    let moved = export_all(
        &keepers,
        &ExportOptions {
            target: Target::Darktable,
            move_to: Some(moved_to.clone()),
            ..ExportOptions::default()
        },
        &data,
    );
    assert!(moved["moved"].as_u64().unwrap() >= 9, "{moved}");
    for (path, original) in &travelling {
        assert!(!shoot.join(path).exists(), "{path} was moved");
        assert_eq!(
            &seen(&moved_to.join(path)),
            original,
            "{path} at its destination"
        );
    }
    assert_eq!(seen(&shoot.join(stays)), before[stays], "{stays} stays");

    assert_eq!(
        snapshot(&generated),
        generated_before,
        "the generated set is never written"
    );
}
