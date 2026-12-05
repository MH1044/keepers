//! Module 04 (groups and duplicates): the acceptance tests of
//! `docs/modules/04-groups-and-duplicates.md` that are code tests, and tests for the behaviour
//! its Scope and Design notes fix (candidates, confirmation, the split rule, scenes, the settings
//! hash, availability and its messages, storage, caching, progress and cancellation).
//!
//! Expected values come from the specification and from constructions stated beside each test:
//! 9 × 8 images whose bits are worked out by hand (Krawetz 2013), signals whose candidate pairs,
//! components (Tarjan 1975) and scenes follow from Scope 3 to 7 by hand, SHA-256 (FIPS 180-4) of
//! canonical texts written out here, CLIP's published preprocessing (Radford et al. 2021) and the
//! generated sets' `truth.toml` (`cargo run -p keepers-fixtures -- --out tests/fixtures/gen
//! --seed 1`). In-memory scenes come from the fixture library, so they are built with exactly
//! the generator's maths; the generator's own tests measure the dHash margins they rest on.
//!
//! The tests that need the similarity model and the ONNX Runtime library read
//! `KEEPERS_MODELS_DIR` (and `ORT_DYLIB_PATH`) and skip with the line `docs/TESTING.md` gives when
//! they are absent. They share one `Models`, because each CLIP session holds the model's weights.

#[path = "support/clip_model.rs"]
mod clip_model;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use image::imageops::{self, FilterType};
use image::{GrayImage, Luma, Rgb, RgbImage};
use keepers_core::env::{
    CancelToken, DirEntryInfo, Env, FileMeta, FixedClock, FsReader, OriginalReader, Timestamp,
};
use keepers_core::group::{
    self, CLIP_INPUT, CLIP_MEAN, CLIP_STD, DHASH_VERSION, FrameSignals, GROUPS_SCHEMA, Group,
    GroupError, GroupOptions, GroupSettings, GroupingMode, GroupsResult, Scene, Strictness,
};
use keepers_core::ingest::{self, CacheError, ScanOptions, ScanResult, ShootCache};
use keepers_core::models::{
    Group as ModelGroup, ModelEntry, ModelInput, Models, Registry, SimilarityAvailability, Task,
};
use keepers_core::paths::DataDir;
use keepers_core::progress::{NoProgress, Progress, ProgressEvent};
use keepers_fixtures::bursts;
use keepers_fixtures::scene::{self as fixture_scene, Rng};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------------------------
// Sets, environment, scanning and the cache
// ---------------------------------------------------------------------------------------------

const FIXED_CLOCK: &str = "2026-01-01T00:00:00.000Z";

/// A named case of frames and the pairs they should give.
type PairCase = (&'static str, Vec<FrameSignals>, Vec<(usize, usize)>);
/// A named case of frames and the scenes (id, first, last) they should give.
type SceneCase = (
    &'static str,
    Vec<FrameSignals>,
    Vec<(&'static str, u32, u32)>,
);
/// A named case of capture times and the groups they should give.
type SplitCase = (&'static str, Vec<Option<i64>>, Vec<Vec<u32>>);

fn fixed_time() -> Timestamp {
    FIXED_CLOCK.parse().expect("a valid timestamp")
}

fn fixed_env() -> Env {
    Env::fixed(fixed_time())
}

fn env_with(reader: Arc<dyn OriginalReader>) -> Env {
    Env {
        clock: Arc::new(FixedClock(fixed_time())),
        reader,
    }
}

/// A generated set, or a failure that says how to generate it.
fn gen_set(name: &str) -> PathBuf {
    let dir = clip_model::repository_root()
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

/// What a module 04 `truth.toml` records (other keys are ignored).
#[derive(Deserialize)]
struct Truth {
    shoot_id: String,
    frame: Vec<TruthFrame>,
    expected: TruthExpected,
}

#[derive(Deserialize)]
struct TruthFrame {
    index: u32,
    file: String,
    frame_id: String,
    capture_ms: i64,
}

#[derive(Deserialize)]
struct TruthExpected {
    settings_hash: String,
    singletons: Vec<u32>,
    group: Vec<TruthGroup>,
    scene: Vec<TruthScene>,
}

#[derive(Deserialize)]
struct TruthGroup {
    id: String,
    members: Vec<u32>,
}

#[derive(Deserialize)]
struct TruthScene {
    id: String,
    first: u32,
    last: u32,
}

fn truth(set: &str) -> Truth {
    let text = fs::read_to_string(gen_set(set).join("truth.toml")).expect("truth.toml reads");
    toml::from_str(&text).unwrap_or_else(|e| panic!("{set}/truth.toml parses: {e}"))
}

impl Truth {
    fn groups(&self) -> Vec<(String, Vec<u32>)> {
        self.expected
            .group
            .iter()
            .map(|g| (g.id.clone(), g.members.clone()))
            .collect()
    }

    fn scenes(&self) -> Vec<(String, u32, u32)> {
        self.expected
            .scene
            .iter()
            .map(|s| (s.id.clone(), s.first, s.last))
            .collect()
    }
}

fn scan_with(root: &Path, data: &Path, env: &Env) -> ScanResult {
    let options = ScanOptions {
        data_dir: DataDir::under(data),
        threads: 1,
    };
    match ingest::scan(root, &options, env, &NoProgress, &CancelToken::new()) {
        Ok(result) => result,
        Err(e) => panic!("scan of {} failed: {e}", root.display()),
    }
}

fn scan(root: &Path, data: &Path) -> ScanResult {
    scan_with(root, data, &fixed_env())
}

fn open_cache(data: &Path, result: &ScanResult, env: &Env) -> ShootCache {
    ShootCache::open(&DataDir::under(data), &result.shoot_id, env)
        .unwrap_or_else(|e| panic!("the cache of {} opens: {e}", result.shoot_id.0))
}

/// Models over a folder with nothing installed and no runtime: hash-only mode.
fn no_models(tmp: &Path) -> Models {
    Models::open(&tmp.join("no-models"), &[])
}

fn with_strictness(strictness: Strictness) -> GroupSettings {
    GroupSettings {
        strictness,
        ..GroupSettings::default()
    }
}

/// `group_shoot` with no progress and a fresh token; it must not fail.
fn run_group(cache: &mut ShootCache, settings: &GroupSettings, models: &Models) -> GroupsResult {
    match group::group_shoot(cache, settings, models, &NoProgress, &CancelToken::new()) {
        Ok(result) => result,
        Err(e) => panic!("group_shoot failed: {e}"),
    }
}

/// `group_shoot_with` on `threads` threads; it must not fail.
fn run_group_with(
    cache: &ShootCache,
    settings: &GroupSettings,
    models: &Models,
    threads: usize,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> GroupsResult {
    let opts = GroupOptions { threads };
    match group::group_shoot_with(cache, settings, models, &opts, progress, cancel) {
        Ok(result) => result,
        Err(e) => panic!("group_shoot_with failed: {e}"),
    }
}

/// The document as the CLI prints it with `--json`.
fn printed(scan: &ScanResult, result: &GroupsResult) -> String {
    serde_json::to_string(&group::groups_document(scan, result))
        .expect("the groups document serialises")
}

/// Scans `folder` into a fresh `data` with `env`, groups it with no models on `threads` threads
/// and returns the printed document.
fn run_document(folder: &Path, data: &Path, env: &Env, threads: usize) -> String {
    let result = scan_with(folder, data, env);
    let cache = open_cache(data, &result, env);
    let models = no_models(data);
    let grouped = run_group_with(
        &cache,
        &GroupSettings::default(),
        &models,
        threads,
        &NoProgress,
        &CancelToken::new(),
    );
    printed(&result, &grouped)
}

fn query_i64(db: &Path, sql: &str) -> i64 {
    let conn = rusqlite::Connection::open(db).unwrap();
    let value = conn
        .query_row(sql, [], |row| row.get(0))
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
    drop(conn);
    value
}

/// Every row of a query, each column as text (integers printed in decimal).
fn text_rows(db: &Path, sql: &str) -> Vec<Vec<String>> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut statement = conn.prepare(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let columns = statement.column_count();
    let rows = statement
        .query_map([], |r| {
            (0..columns)
                .map(|i| {
                    Ok(match r.get::<_, rusqlite::types::Value>(i)? {
                        rusqlite::types::Value::Integer(n) => n.to_string(),
                        rusqlite::types::Value::Text(t) => t,
                        rusqlite::types::Value::Real(x) => x.to_string(),
                        rusqlite::types::Value::Null => "NULL".to_string(),
                        rusqlite::types::Value::Blob(b) => format!("{} bytes", b.len()),
                    })
                })
                .collect::<Result<Vec<_>, rusqlite::Error>>()
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    drop(statement);
    drop(conn);
    rows
}

/// The `hashes` table: frame id → (the stored INTEGER, version).
fn stored_hashes(db: &Path) -> BTreeMap<String, (i64, i64)> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut statement = conn
        .prepare("SELECT frame_id, dhash, version FROM hashes")
        .unwrap();
    let rows = statement
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?),
            ))
        })
        .unwrap()
        .collect::<Result<BTreeMap<_, _>, _>>()
        .unwrap();
    drop(statement);
    drop(conn);
    rows
}

fn count(db: &Path, table: &str) -> i64 {
    query_i64(db, &format!("SELECT count(*) FROM {table}"))
}

fn assert_close(actual: f64, expected: f64, tolerance: f64, what: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{what}: {actual} is not within {tolerance} of {expected}"
    );
}

/// SHA-256 as 64 lowercase hex digits.
fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Seeded bytes (xorshift64*), different for every seed.
fn seeded_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8
        })
        .collect()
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

/// A frame image file of a set (not its truth file).
fn is_frame(name: &str) -> bool {
    name.ends_with(".jpg")
}

// ---------------------------------------------------------------------------------------------
// Signals built by hand
// ---------------------------------------------------------------------------------------------

/// 2026-06-13T10:00:00.000 read as UTC, in milliseconds; any instant would do.
const T0: i64 = 1_781_344_800_000;

/// A frame with a capture time `ms` after [`T0`], a dHash and no embedding.
fn at(ms: i64, dhash: u64) -> FrameSignals {
    FrameSignals {
        capture_ms: Some(T0 + ms),
        dhash: Some(dhash),
        embedding: None,
    }
}

/// A frame without a capture time.
fn untimed(dhash: u64) -> FrameSignals {
    FrameSignals {
        capture_ms: None,
        dhash: Some(dhash),
        embedding: None,
    }
}

/// A frame with a capture time and an embedding (and a dHash).
fn embedded(ms: i64, dhash: u64, embedding: Vec<f32>) -> FrameSignals {
    FrameSignals {
        capture_ms: Some(T0 + ms),
        dhash: Some(dhash),
        embedding: Some(embedding),
    }
}

/// The lowest `bits` bits set: `hamming(0, mask(n)) = n`.
fn mask(bits: u32) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

/// A 512-dimension vector at cosine `c` from `e0`: `(c, √(1 − c²), 0, …)`.
fn at_cosine(c: f64) -> Vec<f32> {
    let mut v = vec![0f32; 512];
    v[0] = c as f32;
    v[1] = (1.0 - c * c).sqrt() as f32;
    v
}

fn ids_and_members(groups: &[Group]) -> Vec<(String, Vec<u32>)> {
    groups
        .iter()
        .map(|g| (g.id.clone(), g.members.clone()))
        .collect()
}

fn members(frames: &[FrameSignals], settings: &GroupSettings, mode: GroupingMode) -> Vec<Vec<u32>> {
    group::group_frames(frames, settings, mode)
        .into_iter()
        .map(|g| g.members)
        .collect()
}

fn scene_triples(scenes: &[Scene]) -> Vec<(String, u32, u32)> {
    scenes
        .iter()
        .map(|s| (s.id.clone(), s.first, s.last))
        .collect()
}

fn triples(list: &[(&str, u32, u32)]) -> Vec<(String, u32, u32)> {
    list.iter()
        .map(|(id, first, last)| (id.to_string(), *first, *last))
        .collect()
}

fn range(first: u32, last: u32) -> Vec<u32> {
    (first..=last).collect()
}

const HASH_ONLY: GroupingMode = GroupingMode::HashOnly;

fn strictnesses() -> [Strictness; 3] {
    [Strictness::Loose, Strictness::Normal, Strictness::Strict]
}

// ---------------------------------------------------------------------------------------------
// Acceptance 1 and 2: dHash and Hamming
// ---------------------------------------------------------------------------------------------

/// A 9 × 8 grey image from its rows.
fn gray(rows: &[[u8; 9]; 8]) -> GrayImage {
    GrayImage::from_fn(9, 8, |x, y| Luma([rows[y as usize][x as usize]]))
}

/// A 9 × 8 image whose row `y` has the comparison bits of `bytes[y]`, MSB first: starting at
/// 128, each next pixel is 10 lower where the bit is 1 (`p(x) > p(x + 1)`) and 10 higher where it
/// is 0. By Scope 1 the dHash is then the bytes read as one big-endian u64.
fn pattern(bytes: [u8; 8]) -> GrayImage {
    let mut rows = [[0u8; 9]; 8];
    for (row, byte) in rows.iter_mut().zip(bytes) {
        row[0] = 128;
        for x in 0..8 {
            let falls = byte & (0x80 >> x) != 0;
            row[x + 1] = if falls { row[x] - 10 } else { row[x] + 10 };
        }
    }
    gray(&rows)
}

/// Acceptance 1: a 9 × 8 image whose rows decrease left to right gives all ones; one whose rows
/// increase gives 0; a hand-built pattern gives its bytes read MSB first (bit `63 − (8y + x)` for
/// `p(x, y) > p(x + 1, y)`).
#[test]
fn acceptance_01_dhash_of_falling_rising_and_hand_built_rows() {
    let falling = GrayImage::from_fn(9, 8, |x, y| Luma([(200 - 20 * x + y) as u8]));
    assert_eq!(group::dhash(&falling), 0xFFFF_FFFF_FFFF_FFFF);
    let rising = GrayImage::from_fn(9, 8, |x, y| Luma([(20 + 20 * x + y) as u8]));
    assert_eq!(group::dhash(&rising), 0);

    let bytes = [0xA5, 0x3C, 0x00, 0xFF, 0x81, 0x7E, 0x0F, 0xF0];
    assert_eq!(group::dhash(&pattern(bytes)), 0xA53C_00FF_817E_0FF0);
    // One falling step at (x, y) = (0, 0) is bit 63; at (7, 7), the last, bit 0.
    assert_eq!(group::dhash(&pattern([0x80, 0, 0, 0, 0, 0, 0, 0])), 1 << 63);
    assert_eq!(group::dhash(&pattern([0, 0, 0, 0, 0, 0, 0, 0x01])), 1);
    // Equal neighbours are not "greater": a flat image gives 0.
    assert_eq!(group::dhash(&GrayImage::from_pixel(9, 8, Luma([77]))), 0);
}

/// Scope 1: a larger image is resized to 9 × 8 first. A 90 × 80 ramp falling 2.8 levels a
/// column (about 28 levels per 9 × 8 column, whatever the filter's weights) gives all ones, the
/// rising ramp 0, and an image that is flat along each row 0 whatever its rows hold.
#[test]
fn dhash_resizes_a_larger_image_to_9_by_8_first() {
    let falling = GrayImage::from_fn(90, 80, |x, _| Luma([(252 - (x * 28) / 10) as u8]));
    assert_eq!(group::dhash(&falling), u64::MAX);
    let rising = GrayImage::from_fn(90, 80, |x, _| Luma([(2 + (x * 28) / 10) as u8]));
    assert_eq!(group::dhash(&rising), 0);
    let rows = GrayImage::from_fn(90, 80, |_, y| Luma([(3 * y) as u8]));
    assert_eq!(group::dhash(&rows), 0);
}

/// Interfaces: `luma_image` applies `score::luma_u8`, the integer formula of ARCHITECTURE §6,
/// `Y = (54R + 183G + 19B + 128) >> 8`, to every pixel: white stays 255; pure red, green and blue
/// give 13,898 >> 8 = 54, 46,793 >> 8 = 182 and 4,973 >> 8 = 19; (10, 20, 30) gives
/// 4,898 >> 8 = 19.
#[test]
fn luma_image_applies_the_integer_formula() {
    let colours = [
        ([255, 255, 255], 255),
        ([255, 0, 0], 54),
        ([0, 255, 0], 182),
        ([0, 0, 255], 19),
        ([10, 20, 30], 19),
        ([0, 0, 0], 0),
    ];
    let img = RgbImage::from_fn(6, 2, |x, _| Rgb(colours[x as usize].0));
    let luma = group::luma_image(&img);
    assert_eq!(luma.dimensions(), (6, 2));
    for (x, (_, expected)) in colours.iter().enumerate() {
        for y in 0..2 {
            assert_eq!(
                luma.get_pixel(x as u32, y).0[0],
                *expected,
                "{:?}",
                colours[x].0
            );
        }
    }
}

/// Acceptance 2, and Interfaces: `hamming` counts the differing bits.
#[test]
fn acceptance_02_hamming() {
    assert_eq!(group::hamming(0b1011, 0b0001), 2);
    assert_eq!(group::hamming(u64::MAX, 0), 64);
    assert_eq!(group::hamming(0, u64::MAX), 64);
    assert_eq!(group::hamming(0xDEAD_BEEF, 0xDEAD_BEEF), 0);
    assert_eq!(group::hamming(0, mask(12)), 12);
    assert_eq!(group::hamming(1 << 63, 1), 2);
}

/// Interfaces: the schema name and the dHash version stored in `hashes`.
#[test]
fn interfaces_schema_name_and_dhash_version() {
    assert_eq!(GROUPS_SCHEMA, "keepers.groups/1");
    assert_eq!(DHASH_VERSION, 1);
}

// ---------------------------------------------------------------------------------------------
// Scope 3 to 6: candidates, confirmation, components and ids
// ---------------------------------------------------------------------------------------------

/// Scope 3, time candidates: adjacent frames that both have a time and lie at most
/// `burst_gap_s` apart, inclusive, whatever their hashes. Frames 0 and 1 are 2,000 ms apart
/// with opposite hashes (a time candidate at the default 2.0 s); 1 and 2 are 2,001 ms apart (not
/// at 2.0 s, a candidate at 2.5 s); 0 and 2 are not adjacent but share a hash 4,001 ms apart (a
/// hash candidate whatever the gap).
#[test]
fn time_candidates_are_adjacent_frames_within_the_gap() {
    let frames = [at(0, 0), at(2_000, u64::MAX), at(4_001, 0)];
    assert_eq!(group::candidate_pairs(&frames, 2.0), [(0, 1), (0, 2)]);
    assert_eq!(
        group::candidate_pairs(&frames, 2.5),
        [(0, 1), (0, 2), (1, 2)]
    );
    assert_eq!(group::candidate_pairs(&frames, 0.0), [(0, 2)]);
}

/// Scope 3, hash candidates: both dHashes present within 12 bits, and the times both present
/// at most 300,000 ms apart (inclusive) or both absent. A frame without a hash is only ever a
/// time candidate; a timed and an untimed frame are never a pair.
#[test]
fn hash_candidates_need_close_hashes_and_close_or_absent_times() {
    let cases: Vec<PairCase> = vec![
        (
            "12 bits, 300 s",
            vec![at(0, 0), at(300_000, mask(12))],
            vec![(0, 1)],
        ),
        (
            "12 bits, 300.001 s",
            vec![at(0, 0), at(300_001, mask(12))],
            vec![],
        ),
        (
            "13 bits, 60 s",
            vec![at(0, 0), at(60_000, mask(13))],
            vec![],
        ),
        (
            "both untimed, 12 bits",
            vec![untimed(0), untimed(mask(12))],
            vec![(0, 1)],
        ),
        (
            "both untimed, 13 bits",
            vec![untimed(0), untimed(mask(13))],
            vec![],
        ),
        ("one untimed", vec![at(0, 0), untimed(0)], vec![]),
        (
            "no hash, adjacent 1 s",
            vec![
                FrameSignals {
                    capture_ms: Some(T0),
                    dhash: None,
                    embedding: None,
                },
                at(1_000, 0),
            ],
            vec![(0, 1)],
        ),
        (
            "no hash, 10 s",
            vec![
                FrameSignals {
                    capture_ms: Some(T0),
                    dhash: None,
                    embedding: None,
                },
                at(10_000, 0),
            ],
            vec![],
        ),
        (
            "no hash, untimed",
            vec![
                FrameSignals {
                    capture_ms: None,
                    dhash: None,
                    embedding: None,
                },
                untimed(0),
            ],
            vec![],
        ),
    ];
    for (what, frames, expected) in cases {
        assert_eq!(group::candidate_pairs(&frames, 2.0), expected, "{what}");
    }
}

/// Interfaces: the candidates come sorted and unique. Three identical frames 0.1 s apart are
/// time candidates (0, 1) and (1, 2) and hash candidates (0, 1), (0, 2) and (1, 2).
#[test]
fn candidate_pairs_are_sorted_and_unique() {
    let frames = [at(0, 7), at(100, 7), at(200, 7)];
    assert_eq!(
        group::candidate_pairs(&frames, 2.0),
        [(0, 1), (0, 2), (1, 2)]
    );
}

/// Scope 4, hash-only mode: a candidate is confirmed at a Hamming distance of at most 14, 10 or
/// 6 for loose, normal or strict, inclusive. Two frames 0.1 s apart (a time candidate) at
/// distances 6, 7, 10, 11, 14 and 15.
#[test]
fn hash_only_confirmation_thresholds_are_14_10_and_6() {
    let table = [
        (6, [true, true, true]),
        (7, [true, true, false]),
        (10, [true, true, false]),
        (11, [true, false, false]),
        (14, [true, false, false]),
        (15, [false, false, false]),
    ];
    for (bits, confirmed) in table {
        let frames = [at(0, 0), at(100, mask(bits))];
        for (strictness, expected) in strictnesses().into_iter().zip(confirmed) {
            let what = format!("{bits} bits, {}", serde_name(&strictness));
            let pairs = group::confirmed_pairs(&frames, &with_strictness(strictness), HASH_ONLY);
            let expected_pairs: Vec<(usize, usize)> = if expected { vec![(0, 1)] } else { vec![] };
            assert_eq!(pairs, expected_pairs, "{what}");
        }
    }
}

/// Scope 4, `clip` mode: a candidate is confirmed when both frames have an embedding and their
/// cosine is at least 0.88, 0.92 or 0.95; the Hamming distance no longer matters (40 bits here,
/// a time candidate 0.1 s apart). A frame without an embedding is never confirmed, even at
/// distance 0, which hash-only mode confirms.
#[test]
fn clip_confirmation_thresholds_are_0_88_0_92_and_0_95() {
    let table = [
        (0.80, [false, false, false]),
        (0.90, [true, false, false]),
        (0.93, [true, true, false]),
        (0.97, [true, true, true]),
    ];
    for (cosine, confirmed) in table {
        let frames = [
            embedded(0, 0, at_cosine(1.0)),
            embedded(100, mask(40), at_cosine(cosine)),
        ];
        for (strictness, expected) in strictnesses().into_iter().zip(confirmed) {
            let what = format!("cosine {cosine}, {}", serde_name(&strictness));
            let pairs =
                group::confirmed_pairs(&frames, &with_strictness(strictness), GroupingMode::Clip);
            let expected_pairs: Vec<(usize, usize)> = if expected { vec![(0, 1)] } else { vec![] };
            assert_eq!(pairs, expected_pairs, "{what}");
        }
    }
    let one_missing = [at(0, 0), embedded(100, 0, at_cosine(1.0))];
    let defaults = GroupSettings::default();
    assert!(group::confirmed_pairs(&one_missing, &defaults, GroupingMode::Clip).is_empty());
    assert_eq!(
        group::confirmed_pairs(&one_missing, &defaults, HASH_ONLY),
        [(0, 1)]
    );
}

/// Scope 5, union-find: confirmed pairs (0, 1) and (1, 2) join all three frames although (0, 2),
/// a hash candidate at 12 bits, is not confirmed (12 > 10). Distances: 0 to mask(6) is 6,
/// mask(6) to mask(12) is 6, 0 to mask(12) is 12.
#[test]
fn components_join_frames_through_confirmed_pairs() {
    let frames = [at(0, 0), at(100, mask(6)), at(200, mask(12))];
    let defaults = GroupSettings::default();
    assert_eq!(
        group::candidate_pairs(&frames, 2.0),
        [(0, 1), (0, 2), (1, 2)]
    );
    assert_eq!(
        group::confirmed_pairs(&frames, &defaults, HASH_ONLY),
        [(0, 1), (1, 2)]
    );
    assert_eq!(
        ids_and_members(&group::group_frames(&frames, &defaults, HASH_ONLY)),
        [("g0001".to_string(), vec![0, 1, 2])]
    );
}

/// Scope 6: ids `g0001`, `g0002`, … in order of each group's first member, members by index; a
/// single frame is never a group. Untimed frames with hashes h, !h, h, !h and an unrelated one:
/// {0, 2} is g0001, {1, 3} is g0002 (its first member, 1, comes before 2), frame 4 is alone.
/// h ^ !h has 64 bits; h = 0x0F0F… and mask(32) differ in 32 bits, !h and mask(32) too.
#[test]
fn group_ids_follow_the_first_member_and_members_are_listed_by_index() {
    let h = 0x0F0F_0F0F_0F0F_0F0F_u64;
    let frames = [
        untimed(h),
        untimed(!h),
        untimed(h),
        untimed(!h),
        untimed(mask(32)),
    ];
    assert_eq!(
        ids_and_members(&group::group_frames(
            &frames,
            &GroupSettings::default(),
            HASH_ONLY
        )),
        [
            ("g0001".to_string(), vec![0, 2]),
            ("g0002".to_string(), vec![1, 3])
        ]
    );
    let alone = [at(0, 0)];
    assert!(group::group_frames(&alone, &GroupSettings::default(), HASH_ONLY).is_empty());
}

/// Interfaces: the serde names of `Strictness` and `GroupingMode`, and the shapes of `Group`
/// and `Scene`.
#[test]
fn interfaces_serde_names_and_shapes() {
    assert_eq!(serde_name(&Strictness::Loose), "loose");
    assert_eq!(serde_name(&Strictness::Normal), "normal");
    assert_eq!(serde_name(&Strictness::Strict), "strict");
    assert_eq!(serde_name(&GroupingMode::Clip), "clip");
    assert_eq!(serde_name(&GroupingMode::HashOnly), "hash_only");
    let g = Group {
        id: "g0001".to_string(),
        members: vec![3, 4],
    };
    assert_eq!(
        serde_json::to_value(&g).unwrap(),
        json!({"id": "g0001", "members": [3, 4]})
    );
    let s = Scene {
        id: "s002".to_string(),
        first: 17,
        last: 17,
    };
    assert_eq!(
        serde_json::to_value(&s).unwrap(),
        json!({"id": "s002", "first": 17, "last": 17})
    );
    let defaults = GroupSettings::default();
    assert!(matches!(defaults.strictness, Strictness::Normal));
    assert_eq!(defaults.burst_gap_s, 2.0);
    assert_eq!(defaults.max_group, 40);
}

fn serde_name<T: serde::Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(name)) => name,
        other => panic!("not a string name: {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------------
// Acceptance 5 and 8: images built with the fixture library
// ---------------------------------------------------------------------------------------------

fn dhash_of(img: &RgbImage) -> u64 {
    group::dhash(&group::luma_image(img))
}

/// A frame of a generated set decoded as the scan's working image is: these JPEGs are
/// 768 × 512 with orientation 1, inside the 1024 px long edge, so the decoded image itself.
fn decoded(set: &str, file: &str) -> RgbImage {
    let path = gen_set(set).join(file);
    image::open(&path)
        .unwrap_or_else(|e| panic!("{} decodes: {e}", path.display()))
        .to_rgb8()
}

/// Acceptance 5, a property over seeds 1 to 20: ten distinct base scenes per seed (one shifted
/// copy each, `bursts::distinct_frames` at the sets' 768 × 512), 30 s apart, give no confirmed
/// pair, no group (ten singletons) and one scene. The generator's own test measures the nearest
/// two of these 200 frames 17 bits apart by Scope 1 transcribed, beyond the hash candidate's 12,
/// and 30 s is beyond the 2 s gap, so not even a candidate is expected.
#[test]
fn acceptance_05_distinct_scenes_are_never_merged() {
    let defaults = GroupSettings::default();
    let loose = with_strictness(Strictness::Loose);
    for seed in 1..=20 {
        let frames: Vec<FrameSignals> =
            bursts::distinct_frames(bursts::WIDTH, bursts::HEIGHT, 10, seed)
                .iter()
                .enumerate()
                .map(|(i, img)| at(30_000 * i as i64, dhash_of(img)))
                .collect();
        assert!(
            group::candidate_pairs(&frames, 2.0).is_empty(),
            "seed {seed}: {:?}",
            group::candidate_pairs(&frames, 2.0)
        );
        assert!(group::confirmed_pairs(&frames, &defaults, HASH_ONLY).is_empty());
        assert!(group::confirmed_pairs(&frames, &loose, HASH_ONLY).is_empty());
        assert!(
            group::group_frames(&frames, &defaults, HASH_ONLY).is_empty(),
            "seed {seed}: ten singletons"
        );
        assert_eq!(
            scene_triples(&group::scenes_of(&frames, HASH_ONLY)),
            triples(&[("s001", 0, 9)]),
            "seed {seed}"
        );
    }
}

/// Acceptance 8 (hash-only mode), with frames of `gen/bursts` decoded as the scan does: A1 and
/// A2 are shifted copies of one scene, B1 a distinct scene (truth.toml; the generator's own test
/// measures copies of one scene within 3 bits and distinct scenes at least 22 apart).
///
/// - A1 and A2 0.5 s apart: a time candidate, confirmed: one group.
/// - A1 and B1 1 s apart: a time candidate that fails confirmation: no group.
/// - A1 and A2 250 s apart: not a time candidate, but a hash candidate (≤ 12 bits, ≤ 300 s),
///   confirmed: one group.
/// - A1 and A2 400 s apart: no candidate at all: no group.
#[test]
fn acceptance_08_copies_and_distinct_scenes_by_time_and_hash() {
    let a1 = dhash_of(&decoded("bursts", "IMG_0001.jpg"));
    let a2 = dhash_of(&decoded("bursts", "IMG_0002.jpg"));
    let b1 = dhash_of(&decoded("bursts", "IMG_0006.jpg"));
    assert!(
        group::hamming(a1, a2) <= 6,
        "A1 and A2 are copies of one scene"
    );
    assert!(group::hamming(a1, b1) > 14, "A1 and B1 are distinct scenes");
    let defaults = GroupSettings::default();
    let check =
        |what: &str, frames: [FrameSignals; 2], candidates: &[(usize, usize)], grouped: bool| {
            assert_eq!(group::candidate_pairs(&frames, 2.0), candidates, "{what}");
            let expected: Vec<Vec<u32>> = if grouped { vec![vec![0, 1]] } else { vec![] };
            assert_eq!(members(&frames, &defaults, HASH_ONLY), expected, "{what}");
        };
    check(
        "copies 0.5 s apart",
        [at(0, a1), at(500, a2)],
        &[(0, 1)],
        true,
    );
    check(
        "distinct scenes 1 s apart",
        [at(0, a1), at(1_000, b1)],
        &[(0, 1)],
        false,
    );
    assert!(
        group::confirmed_pairs(&[at(0, a1), at(1_000, b1)], &defaults, HASH_ONLY).is_empty(),
        "the time candidate fails confirmation"
    );
    check(
        "copies 250 s apart",
        [at(0, a1), at(250_000, a2)],
        &[(0, 1)],
        true,
    );
    check(
        "copies 400 s apart",
        [at(0, a1), at(400_000, a2)],
        &[],
        false,
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 10: scenes
// ---------------------------------------------------------------------------------------------

/// Acceptance 10 and Scope 7: frames 30 s apart stay in one scene; a 90 s gap starts `s002`;
/// exactly 60 s does not break (the rule is "> 60,000 ms") and 60.001 s does; frames without a
/// capture time form the last scene; frames that all lack a time are one scene. Hashes play no
/// part.
#[test]
fn acceptance_10_scenes_break_at_gaps_over_60_s_and_before_untimed_frames() {
    let cases: Vec<SceneCase> = vec![
        (
            "30 s apart",
            vec![at(0, 0), at(30_000, u64::MAX), at(60_000, 0)],
            vec![("s001", 0, 2)],
        ),
        (
            "a 90 s gap",
            vec![at(0, 0), at(30_000, 0), at(120_000, 0)],
            vec![("s001", 0, 1), ("s002", 2, 2)],
        ),
        (
            "60 s, then 60.001 s",
            vec![at(0, 0), at(60_000, 0), at(120_001, 0)],
            vec![("s001", 0, 1), ("s002", 2, 2)],
        ),
        (
            "untimed frames last",
            vec![at(0, 0), at(30_000, 0), untimed(0), untimed(5)],
            vec![("s001", 0, 1), ("s002", 2, 3)],
        ),
        (
            "every frame untimed",
            vec![untimed(0), untimed(1), untimed(2)],
            vec![("s001", 0, 2)],
        ),
        (
            "three scenes",
            vec![at(0, 0), at(61_000, 0), at(122_001, 0), untimed(0)],
            vec![
                ("s001", 0, 0),
                ("s002", 1, 1),
                ("s003", 2, 2),
                ("s004", 3, 3),
            ],
        ),
    ];
    for (what, frames, expected) in cases {
        for mode in [HASH_ONLY, GroupingMode::Clip] {
            let name = serde_name(&mode);
            assert_eq!(
                scene_triples(&group::scenes_of(&frames, mode)),
                triples(&expected),
                "{what}, {name}"
            );
        }
    }
}

/// Scope 7, `clip` mode: a boundary also falls between neighbours that both have an embedding
/// and whose cosine is below 0.75, whatever the time; hash-only mode ignores embeddings. Frame 0
/// is `e0`, frame 1 at cosine 0.8 from it, frame 2 is `e1`: 1 and 2 are at cosine 0.6.
/// Without an embedding on one side there is no such boundary.
#[test]
fn scenes_in_clip_mode_also_break_between_dissimilar_neighbours() {
    let frames = [
        embedded(0, 0, at_cosine(1.0)),
        embedded(1_000, 0, at_cosine(0.8)),
        embedded(2_000, 0, at_cosine(0.0)),
    ];
    assert_eq!(
        scene_triples(&group::scenes_of(&frames, GroupingMode::Clip)),
        triples(&[("s001", 0, 1), ("s002", 2, 2)])
    );
    assert_eq!(
        scene_triples(&group::scenes_of(&frames, HASH_ONLY)),
        triples(&[("s001", 0, 2)])
    );
    let one_missing = [embedded(0, 0, at_cosine(1.0)), at(1_000, 0)];
    assert_eq!(
        scene_triples(&group::scenes_of(&one_missing, GroupingMode::Clip)),
        triples(&[("s001", 0, 1)])
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 15: the split rule
// ---------------------------------------------------------------------------------------------

/// `n` frames with the same hash at the given times (`None`: untimed), which Scope 3 and 4 join
/// into components wherever times allow.
fn alike(times: &[Option<i64>]) -> Vec<FrameSignals> {
    times
        .iter()
        .map(|t| match t {
            Some(ms) => at(*ms, 0),
            None => untimed(0),
        })
        .collect()
}

/// Times `step` ms apart, with `extra` added after the given indices.
fn spaced(n: usize, step: i64, extra: &[(usize, i64)]) -> Vec<Option<i64>> {
    let mut t = 0;
    let mut out = Vec::new();
    for i in 0..n {
        out.push(Some(t));
        t += step + extra.iter().filter(|e| e.0 == i).map(|e| e.1).sum::<i64>();
    }
    out
}

/// Acceptance 15, an even rate: 45 identical frames 100 ms apart, all confirmed, form one
/// component whose 44 gaps all tie, so Scope 5 cuts after the member k nearest the middle, the
/// smallest `|2(k + 1) − 45|`: k = 21 and k = 22 both give 1, the smaller wins, so two groups of
/// 22 and 23, {0–21} and {22–44}.
#[test]
fn acceptance_15_45_frames_100_ms_apart_give_groups_of_22_and_23() {
    let frames = alike(&spaced(45, 100, &[]));
    let defaults = GroupSettings::default();
    assert_eq!(
        group::confirmed_pairs(&frames, &defaults, HASH_ONLY).len(),
        45 * 44 / 2,
        "every pair is confirmed"
    );
    assert_eq!(
        members(&frames, &defaults, HASH_ONLY),
        [range(0, 21), range(22, 44)]
    );
}

/// Acceptance 15, no times: 100 identical untimed frames (every gap 0, "neither has" a time) tie
/// everywhere. The first cut falls at the middle, `2(k + 1) = 100`, k = 49: two parts of 50; each
/// is cut at its own middle, k = 24: four groups of 25, {0–24}, {25–49}, {50–74}, {75–99}, ids
/// g0001 to g0004.
#[test]
fn acceptance_15_100_untimed_frames_give_four_groups_of_25() {
    let frames = alike(&[None; 100]);
    let defaults = GroupSettings::default();
    assert_eq!(
        members(&frames, &defaults, HASH_ONLY),
        [range(0, 24), range(25, 49), range(50, 74), range(75, 99)]
    );
    let ids: Vec<String> = group::group_frames(&frames, &defaults, HASH_ONLY)
        .into_iter()
        .map(|g| g.id)
        .collect();
    assert_eq!(ids, ["g0001", "g0002", "g0003", "g0004"]);
}

/// Scope 5, gaps of 0 between timed frames are a tie like any other: 85 identical frames taken
/// at one instant are cut at k = 41 (`|2 · 42 − 85| = |2 · 43 − 85| = 1`, the smaller k), into 42
/// and 43; 42 is cut at k = 20 (`2 · 21 = 42`) into 21 and 21, 43 at k = 20 (a tie of 21 and 22,
/// the smaller k) into 21 and 22: {0–20}, {21–41}, {42–62}, {63–84}.
#[test]
fn zero_gaps_between_timed_frames_also_cut_in_the_middle() {
    let frames = alike(&[Some(0); 85]);
    assert_eq!(
        members(&frames, &GroupSettings::default(), HASH_ONLY),
        [range(0, 20), range(21, 41), range(42, 62), range(63, 84)]
    );
}

/// Acceptance 15, timed and untimed frames: 30 identical frames 0.1 s apart then 15 identical
/// untimed ones (45 in all) end up split exactly between the two kinds, {0–29} and {30–44}. Scope
/// 5 cuts such a component between them first (a gap between a frame with a time and one without
/// counts as larger than any time gap); Scope 3 never makes a timed and an untimed frame a
/// candidate pair, so here they are separate components from the start, and the result is the
/// same either way.
#[test]
fn acceptance_15_timed_and_untimed_frames_are_cut_between_them() {
    let mut times = spaced(30, 100, &[]);
    times.extend([None; 15]);
    let frames = alike(&times);
    assert_eq!(
        members(&frames, &GroupSettings::default(), HASH_ONLY),
        [range(0, 29), range(30, 44)]
    );
}

/// Scope 5 by hand: the cut falls after the member with the largest gap to the next one; among
/// equal largest gaps, after the member k nearest the middle (smallest `|2(k + 1) − n|`), the
/// smaller k on a tie.
/// - 50 frames 0.1 s apart with 0.5 s after index 24 (the long-burst construction): a unique
///   largest gap, {0–24} and {25–49}.
/// - 45 frames with equal largest gaps (0.5 s) after 10 and after 30: |22 − 45| = 23 against
///   |62 − 45| = 17, so after 30: {0–30} and {31–44}.
/// - 45 frames with equal largest gaps after 10 and after 33: |22 − 45| = |68 − 45| = 23, the
///   smaller k wins: {0–10} and {11–44}.
/// - 90 frames with 0.3 s after 59 and 0.2 s after 19: first {0–59} and {60–89}, then {0–59}
///   (60 > 40) at its own largest gap: {0–19}, {20–59}, {60–89}.
/// - 41 frames with 0.5 s after index 0: the cut leaves frame 0 alone, a singleton (Design notes
///   "Splitting"), and {1–40} is the group.
#[test]
fn the_split_rule_cuts_at_the_largest_gap_nearest_the_middle_on_a_tie() {
    let defaults = GroupSettings::default();
    let cases: [SplitCase; 5] = [
        (
            "long burst",
            spaced(50, 100, &[(24, 400)]),
            vec![range(0, 24), range(25, 49)],
        ),
        (
            "equal gaps after 10 and 30",
            spaced(45, 100, &[(10, 400), (30, 400)]),
            vec![range(0, 30), range(31, 44)],
        ),
        (
            "equal gaps after 10 and 33",
            spaced(45, 100, &[(10, 400), (33, 400)]),
            vec![range(0, 10), range(11, 44)],
        ),
        (
            "a second cut",
            spaced(90, 100, &[(59, 200), (19, 100)]),
            vec![range(0, 19), range(20, 59), range(60, 89)],
        ),
        (
            "a frame cut off alone",
            spaced(41, 100, &[(0, 400)]),
            vec![range(1, 40)],
        ),
    ];
    for (what, times, expected) in cases {
        assert_eq!(
            members(&alike(&times), &defaults, HASH_ONLY),
            expected,
            "{what}"
        );
    }
}

/// Scope 5 takes `max_group` from the settings: 7 identical frames at one instant with
/// `max_group` 3 tie everywhere and are cut at k = 2 (`|6 − 7| = |8 − 7|`, the smaller k) into 3
/// and 4; the 4 are cut at k = 1 (`2 · 2 = 4`) into 2 and 2: {0–2}, {3–4}, {5–6}. With
/// `max_group` 1 every part is a single frame, so there is no group; a `max_group` of 0 counts as
/// 1 (Design notes "Splitting").
#[test]
fn the_split_rule_follows_max_group() {
    let with_max = |max_group: usize| GroupSettings {
        max_group,
        ..GroupSettings::default()
    };
    let frames = alike(&[Some(0); 7]);
    assert_eq!(
        members(&frames, &with_max(3), HASH_ONLY),
        [range(0, 2), range(3, 4), range(5, 6)]
    );
    assert!(members(&frames, &with_max(1), HASH_ONLY).is_empty());
    assert!(members(&frames, &with_max(0), HASH_ONLY).is_empty());
}

// ---------------------------------------------------------------------------------------------
// Acceptance 16: the settings hash
// ---------------------------------------------------------------------------------------------

/// The first 16 hex digits of SHA-256 (FIPS 180-4) over a canonical text written out by hand.
fn reference_hash(text: &str) -> String {
    sha256_hex(text.as_bytes())[..16].to_string()
}

/// Acceptance 16 and Scope 8: the canonical JSON of `{"burst_gap_s","grouping","max_group",
/// "strictness"}` (keys sorted, no spaces, the gap as `serde_json` writes an `f64`, `max_group`
/// as an integer), SHA-256, first 16 hex digits. The defaults in hash-only mode give
/// `8d543f4ea86421a4`, and changing any one field gives the hash of the text written out here,
/// different from every other. The loose, strict and `--gap 0` hashes are those the golden cases
/// of `tests/cases/04-groups-and-duplicates/` state.
#[test]
fn acceptance_16_settings_hash_of_the_defaults_and_of_each_field() {
    let default_text =
        r#"{"burst_gap_s":2.0,"grouping":"hash_only","max_group":40,"strictness":"normal"}"#;
    assert_eq!(reference_hash(default_text), "8d543f4ea86421a4");
    assert_eq!(
        group::settings_hash(&GroupSettings::default(), HASH_ONLY),
        "8d543f4ea86421a4"
    );
    let gap = |burst_gap_s: f64| GroupSettings {
        burst_gap_s,
        ..GroupSettings::default()
    };
    let loose_text =
        r#"{"burst_gap_s":2.0,"grouping":"hash_only","max_group":40,"strictness":"loose"}"#;
    let strict_text =
        r#"{"burst_gap_s":2.0,"grouping":"hash_only","max_group":40,"strictness":"strict"}"#;
    let gap_0_text =
        r#"{"burst_gap_s":0.0,"grouping":"hash_only","max_group":40,"strictness":"normal"}"#;
    let cases: Vec<(&str, GroupSettings, GroupingMode, &str)> = vec![
        (
            "loose",
            with_strictness(Strictness::Loose),
            HASH_ONLY,
            loose_text,
        ),
        (
            "strict",
            with_strictness(Strictness::Strict),
            HASH_ONLY,
            strict_text,
        ),
        (
            "clip",
            GroupSettings::default(),
            GroupingMode::Clip,
            r#"{"burst_gap_s":2.0,"grouping":"clip","max_group":40,"strictness":"normal"}"#,
        ),
        ("gap 0", gap(0.0), HASH_ONLY, gap_0_text),
        (
            "gap 3.5",
            gap(3.5),
            HASH_ONLY,
            r#"{"burst_gap_s":3.5,"grouping":"hash_only","max_group":40,"strictness":"normal"}"#,
        ),
        (
            "gap 0.25",
            gap(0.25),
            HASH_ONLY,
            r#"{"burst_gap_s":0.25,"grouping":"hash_only","max_group":40,"strictness":"normal"}"#,
        ),
        (
            "gap 60",
            gap(60.0),
            HASH_ONLY,
            r#"{"burst_gap_s":60.0,"grouping":"hash_only","max_group":40,"strictness":"normal"}"#,
        ),
        (
            "max_group 20",
            GroupSettings {
                max_group: 20,
                ..GroupSettings::default()
            },
            HASH_ONLY,
            r#"{"burst_gap_s":2.0,"grouping":"hash_only","max_group":20,"strictness":"normal"}"#,
        ),
    ];
    let mut seen = BTreeSet::from(["8d543f4ea86421a4".to_string()]);
    for (what, settings, mode, text) in cases {
        let hash = group::settings_hash(&settings, mode);
        assert_eq!(hash, reference_hash(text), "{what}: {text}");
        assert!(
            seen.insert(hash),
            "{what} gives the hash of another setting"
        );
    }
    // The values the golden cases state, computed with sha256sum from the same texts.
    assert_eq!(reference_hash(loose_text), "bbf23f4b6c1c994c");
    assert_eq!(reference_hash(strict_text), "ef895c1c08d0621c");
    assert_eq!(reference_hash(gap_0_text), "1421feebcb4ae93d");
}

// ---------------------------------------------------------------------------------------------
// Acceptance 12: CLIP preprocessing (no model needed)
// ---------------------------------------------------------------------------------------------

const PLANE: usize = 224 * 224;

/// `(v / 255 − mean[c]) / std[c]` in f64 (Scope 2).
fn normalised(c: usize, v: u32) -> f64 {
    (f64::from(v) / 255.0 - CLIP_MEAN[c]) / CLIP_STD[c]
}

/// Acceptance 12: a 448 × 300 image becomes 335 × 224 before the crop (shorter side 224, width
/// `round(448 × 224 / 300)` = round(334.51) = 335) and 224 × 224 after; a mid-grey 128 pixel
/// normalises to `(128/255 − mean) / std` per channel within 1e-6, and the tensor has
/// 3 · 224 · 224 values. The constants are those of Scope 2 (CLIP's published preprocessing).
#[test]
fn acceptance_12_clip_preprocessing_of_a_448_by_300_mid_grey_image() {
    assert_eq!(CLIP_INPUT, 224);
    assert_eq!(CLIP_MEAN, [0.48145466, 0.4578275, 0.40821073]);
    assert_eq!(CLIP_STD, [0.26862954, 0.26130258, 0.27577711]);
    let grey = RgbImage::from_pixel(448, 300, Rgb([128, 128, 128]));
    let resized = group::clip_resize(&grey);
    assert_eq!(resized.dimensions(), (335, 224));
    let cropped = group::centre_crop(&resized, CLIP_INPUT);
    assert_eq!(cropped.dimensions(), (224, 224));
    let tensor = group::clip_tensor(&cropped);
    assert_eq!(tensor.len(), 3 * PLANE);
    for c in 0..3 {
        let expected = normalised(c, 128);
        for (i, v) in tensor[c * PLANE..(c + 1) * PLANE].iter().enumerate() {
            assert_close(
                f64::from(*v),
                expected,
                1e-6,
                &format!("channel {c}, value {i}"),
            );
        }
    }
}

/// Scope 2: the shorter side becomes 224 and the longer `round(long × 224 / short)` with
/// `f64::round` (halves away from zero: 449 × 224 / 448 = 224.5 gives 225); portrait images
/// likewise; a smaller image is enlarged; a flat colour stays flat (±1 for rounding).
#[test]
fn clip_resize_makes_the_shorter_side_224_and_rounds_the_longer() {
    let cases = [
        ((448, 300), (335, 224)),
        ((300, 448), (224, 335)),
        ((449, 448), (225, 224)),
        ((450, 300), (336, 224)),
        ((1024, 683), (336, 224)),
        ((100, 50), (448, 224)),
        ((224, 224), (224, 224)),
    ];
    for ((w, h), expected) in cases {
        let img = RgbImage::from_pixel(w, h, Rgb([10, 200, 30]));
        let resized = group::clip_resize(&img);
        assert_eq!(resized.dimensions(), expected, "{w} × {h}");
        for p in resized.pixels() {
            let ok =
                p.0.iter()
                    .zip([10u8, 200, 30])
                    .all(|(&a, b)| a.abs_diff(b) <= 1);
            assert!(ok, "{w} × {h}: {:?}", p.0);
        }
    }
}

/// Scope 2: the crop starts at left `(w − 224) / 2` and top `(h − 224) / 2`, rounded down:
/// (38, 13) for 300 × 250, (0, 1) for 225 × 227.
#[test]
fn centre_crop_takes_the_middle_rounding_the_offsets_down() {
    for ((w, h), (left, top)) in [((300, 250), (38, 13)), ((225, 227), (0, 1))] {
        let src = RgbImage::from_fn(w, h, |x, y| {
            Rgb([
                (x % 251) as u8,
                (y % 241) as u8,
                ((7 * x + 3 * y) % 239) as u8,
            ])
        });
        let crop = group::centre_crop(&src, 224);
        assert_eq!(crop.dimensions(), (224, 224));
        for (u, v, p) in crop.enumerate_pixels() {
            assert_eq!(
                p,
                src.get_pixel(u + left, v + top),
                "{w} × {h} at ({u}, {v})"
            );
        }
    }
}

/// Scope 2: `pixel_values` is `[1, 3, 224, 224]`, channels R, G, B as planes, each row by row:
/// the value of pixel (x, y) in channel c is at `c · 224² + 224 y + x`. An image whose red is x,
/// green y and blue 223 − x shows which is which.
#[test]
fn clip_tensor_is_planar_r_g_b_row_by_row() {
    let img = RgbImage::from_fn(224, 224, |x, y| Rgb([x as u8, y as u8, (223 - x) as u8]));
    let t = group::clip_tensor(&img);
    assert_eq!(t.len(), 3 * PLANE);
    for y in 0..224u32 {
        for x in 0..224u32 {
            let i = (224 * y + x) as usize;
            let what = format!("({x}, {y})");
            assert_close(f64::from(t[i]), normalised(0, x), 1e-6, &what);
            assert_close(f64::from(t[PLANE + i]), normalised(1, y), 1e-6, &what);
            assert_close(
                f64::from(t[2 * PLANE + i]),
                normalised(2, 223 - x),
                1e-6,
                &what,
            );
        }
    }
}

/// Interfaces: `l2_normalise` scales a vector to norm 1; `cosine` is the f64 dot product over
/// the product of the norms.
#[test]
fn l2_normalise_and_cosine() {
    let mut v = [3.0f32, 4.0];
    group::l2_normalise(&mut v);
    assert_close(f64::from(v[0]), 0.6, 1e-7, "3/5");
    assert_close(f64::from(v[1]), 0.8, 1e-7, "4/5");
    let mut ones = vec![1.0f32; 512];
    group::l2_normalise(&mut ones);
    let norm = ones
        .iter()
        .map(|x| f64::from(*x).powi(2))
        .sum::<f64>()
        .sqrt();
    assert_close(norm, 1.0, 1e-6, "norm of 512 ones");
    assert_close(f64::from(ones[0]), 1.0 / 512f64.sqrt(), 1e-7, "1/√512");

    assert_close(
        group::cosine(&[1.0, 0.0], &[0.0, 1.0]),
        0.0,
        1e-12,
        "orthogonal",
    );
    let expected = 32.0 / (14.0f64 * 77.0).sqrt();
    assert_close(
        group::cosine(&[1.0, 2.0, 3.0], &[4.0, 5.0, 6.0]),
        expected,
        1e-12,
        "32 / √(14 · 77)",
    );
    assert_close(
        group::cosine(&[1.0, 2.0, 3.0], &[2.0, 4.0, 6.0]),
        1.0,
        1e-12,
        "parallel",
    );
    assert_close(
        group::cosine(&[1.0, 2.0, 3.0], &[-1.0, -2.0, -3.0]),
        -1.0,
        1e-12,
        "opposite",
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 11: availability, reasons and the Scope 10 lines
// ---------------------------------------------------------------------------------------------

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

fn availability_name(availability: &SimilarityAvailability) -> String {
    match availability {
        SimilarityAvailability::Ready => "Ready".to_string(),
        SimilarityAvailability::ModelMissing => "ModelMissing".to_string(),
        SimilarityAvailability::ModelDamaged { id } => format!("ModelDamaged {{ id: {id} }}"),
        SimilarityAvailability::RuntimeMissing => "RuntimeMissing".to_string(),
    }
}

/// A model row for bytes made in testing: its SHA-256 and size are those of `bytes`; its URL is
/// never fetched.
fn fake_entry(id: &str, task: Task, group: ModelGroup, bytes: &[u8]) -> ModelEntry {
    ModelEntry {
        id: id.to_string(),
        task,
        file: format!("{id}.onnx"),
        url: format!("http://127.0.0.1:9/{id}.onnx"),
        sha256: sha256_hex(bytes),
        size_bytes: bytes.len() as u64,
        licence: "MIT".to_string(),
        source: "bytes made in testing".to_string(),
        group,
        input: ModelInput {
            layout: "NCHW".to_string(),
            colour: "RGB".to_string(),
            dynamic: false,
        },
    }
}

fn clip_bytes() -> Vec<u8> {
    seeded_bytes(5000, 3)
}

/// One `image_embedding` row in the `similarity` group, and nothing else (no face model).
fn similarity_registry() -> Registry {
    Registry {
        models: vec![fake_entry(
            "fake-clip",
            Task::ImageEmbedding,
            ModelGroup::Similarity,
            &clip_bytes(),
        )],
        runtimes: Vec::new(),
    }
}

fn model_file(dir: &Path, entry: &ModelEntry) -> PathBuf {
    dir.join(&entry.id).join(&entry.file)
}

/// Writes `bytes` where a row's file is installed.
fn put_model(dir: &Path, entry: &ModelEntry, bytes: &[u8]) {
    let path = model_file(dir, entry);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
}

fn availability_of(registry: Registry, dir: &Path, runtime: &[PathBuf]) -> String {
    availability_name(&Models::open_with(registry, dir, runtime).similarity_availability())
}

/// Checks the reason and the Scope 10 line of an availability that is not `Ready`.
fn assert_reason_and_line(availability: &SimilarityAvailability, reason: &str, lines: &[String]) {
    let what = availability_name(availability);
    assert_eq!(availability.reason(), Some(reason), "{what}");
    let message = availability
        .message()
        .unwrap_or_else(|| panic!("{what}: no message"));
    assert!(
        lines.contains(&message),
        "{what}: {message:?} is not one of {lines:?}"
    );
}

/// Acceptance 11 and Design notes "Availability": no similarity model installed (an absent or
/// an empty folder, with a registry made here or the built-in one) is `ModelMissing`, reason
/// `model_missing` and the Scope 10 line; no CLIP session is offered.
#[test]
fn acceptance_11_nothing_installed_is_model_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    assert_eq!(
        availability_of(similarity_registry(), &dir, &[]),
        "ModelMissing"
    );
    let builtin = Models::open(&dir, &[]);
    let availability = builtin.similarity_availability();
    assert_eq!(availability_name(&availability), "ModelMissing");
    let lines: Vec<String> = SIMILARITY_MISSING.iter().map(|l| l.to_string()).collect();
    assert_reason_and_line(&availability, "model_missing", &lines);
    assert!(builtin.clip().is_none());
    fs::create_dir_all(&dir).unwrap();
    assert_eq!(
        availability_of(similarity_registry(), &dir, &[]),
        "ModelMissing"
    );
    assert_eq!(
        availability_name(&Models::open(&dir, &[]).similarity_availability()),
        "ModelMissing"
    );
}

/// Design notes "Availability": only a `similarity` row with task `image_embedding` counts. A
/// registry with only a face model, a `similarity` row of another task and an `image_embedding`
/// row in the `faces` group, each installed intact, are all `ModelMissing`.
#[test]
fn availability_needs_an_image_embedding_row_in_the_similarity_group() {
    let tmp = tempfile::tempdir().unwrap();
    let bytes = clip_bytes();
    let rows = [
        ("faces only", Task::FaceDetection, ModelGroup::Faces),
        (
            "similarity, another task",
            Task::FaceLandmarks,
            ModelGroup::Similarity,
        ),
        (
            "image_embedding in faces",
            Task::ImageEmbedding,
            ModelGroup::Faces,
        ),
    ];
    for (n, (what, task, group)) in rows.into_iter().enumerate() {
        let dir = tmp.path().join(format!("models-{n}"));
        let entry = fake_entry("fake-row", task, group, &bytes);
        put_model(&dir, &entry, &bytes);
        let registry = Registry {
            models: vec![entry],
            runtimes: Vec::new(),
        };
        assert_eq!(
            availability_of(registry, &dir, &[]),
            "ModelMissing",
            "{what}"
        );
    }
}

/// Acceptance 11, `RuntimeMissing`: the similarity row installed with bytes that match its
/// checksum (junk, but verified) and no runtime candidate that loads (none, or paths that do not
/// exist) is `RuntimeMissing` with reason `runtime_missing` and the Scope 10 line. The face
/// models are not needed: the registry has none.
#[test]
fn acceptance_11_a_verified_model_without_a_runtime_is_runtime_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let registry = similarity_registry();
    put_model(&dir, &registry.models[0], &clip_bytes());
    let models = Models::open_with(registry, &dir, &[]);
    let availability = models.similarity_availability();
    assert_eq!(availability_name(&availability), "RuntimeMissing");
    assert_reason_and_line(
        &availability,
        "runtime_missing",
        &[SIMILARITY_RUNTIME_MISSING.to_string()],
    );
    assert!(models.clip().is_none());
    let absent = [
        dir.join("onnxruntime")
            .join(keepers_core::models::runtime_library_name()),
        tmp.path()
            .join("nowhere")
            .join(keepers_core::models::runtime_library_name()),
    ];
    assert_eq!(
        availability_of(similarity_registry(), &dir, &absent),
        "RuntimeMissing"
    );
}

/// Acceptance 11, `ModelDamaged`: the similarity file with one byte flipped is
/// `ModelDamaged { id }` (checked before the runtime), reason `model_damaged`, the Scope 10 line
/// naming the id; the file is left as it is.
#[test]
fn acceptance_11_a_flipped_byte_is_model_damaged() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let registry = similarity_registry();
    let mut flipped = clip_bytes();
    flipped[2345] ^= 0x01;
    put_model(&dir, &registry.models[0], &flipped);
    let file = model_file(&dir, &registry.models[0]);
    let models = Models::open_with(registry, &dir, &[]);
    let availability = models.similarity_availability();
    assert_eq!(
        availability_name(&availability),
        "ModelDamaged { id: fake-clip }"
    );
    assert_reason_and_line(
        &availability,
        "model_damaged",
        &similarity_damaged("fake-clip"),
    );
    assert!(models.clip().is_none());
    assert_eq!(
        fs::read(&file).unwrap(),
        flipped,
        "the damaged file is left alone"
    );
}

/// Design notes "Availability" (as module 03 does): a file whose verification record matches the
/// registry and the file's current size and mtime is trusted without hashing, so wrong bytes of
/// the right size go on to the runtime check; once the mtime moves the file is hashed again and
/// found damaged.
#[test]
fn availability_trusts_a_current_record_and_rehashes_a_file_whose_mtime_moved() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let registry = similarity_registry();
    let entry = registry.models[0].clone();
    put_model(&dir, &entry, &seeded_bytes(entry.size_bytes as usize, 77));
    let file = model_file(&dir, &entry);
    let mtime = FsReader.metadata(&file).unwrap().mtime_ns;
    let record = json!({"sha256": entry.sha256, "size_bytes": entry.size_bytes, "mtime_ns": mtime});
    fs::write(
        dir.join(&entry.id).join("verified.json"),
        record.to_string(),
    )
    .unwrap();
    assert_eq!(availability_of(registry, &dir, &[]), "RuntimeMissing");
    let later = fs::metadata(&file).unwrap().modified().unwrap() + Duration::from_secs(10);
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(later)
        .unwrap();
    assert_eq!(
        availability_of(similarity_registry(), &dir, &[]),
        "ModelDamaged { id: fake-clip }"
    );
}

/// Interfaces: `reason` and `message` of every availability; `Ready` has neither. The built-in
/// row's id is `clip-vit-b32`.
#[test]
fn reasons_and_lines_of_every_availability() {
    assert_eq!(SimilarityAvailability::Ready.reason(), None);
    assert_eq!(SimilarityAvailability::Ready.message(), None);
    let missing: Vec<String> = SIMILARITY_MISSING.iter().map(|l| l.to_string()).collect();
    assert_reason_and_line(
        &SimilarityAvailability::ModelMissing,
        "model_missing",
        &missing,
    );
    assert_eq!(clip_model::similarity_id(), "clip-vit-b32");
    let damaged = SimilarityAvailability::ModelDamaged {
        id: "clip-vit-b32".to_string(),
    };
    assert_reason_and_line(
        &damaged,
        "model_damaged",
        &similarity_damaged("clip-vit-b32"),
    );
    assert_reason_and_line(
        &SimilarityAvailability::RuntimeMissing,
        "runtime_missing",
        &[SIMILARITY_RUNTIME_MISSING.to_string()],
    );
}

/// Design notes "Computing": only a cache that cannot be read or written and a verified model
/// that fails to run stop the run, each with its message.
#[test]
fn group_error_messages() {
    assert_eq!(
        GroupError::Model("the session returned no output".to_string()).to_string(),
        "The similarity model failed to run: the session returned no output"
    );
    assert_eq!(
        GroupError::Cache(CacheError::Io(io::Error::other("the disk is full"))).to_string(),
        "Grouping could not read or write Keepers' data: the disk is full"
    );
}

// ---------------------------------------------------------------------------------------------
// gen/bursts: storage, determinism and strictness (acceptance 6 and 9)
// ---------------------------------------------------------------------------------------------

/// Scope 1 transcribed, sharing no code with `keepers_core::group`: luma
/// `(54R + 183G + 19B + 128) >> 8`, resized to 9 × 8 with `image::imageops::resize` and
/// `FilterType::Triangle` (an input already 9 × 8 is used as it is), bit `63 − (8y + x)` set when
/// `p(x, y) > p(x + 1, y)`.
fn reference_dhash(img: &RgbImage) -> u64 {
    let luma = GrayImage::from_fn(img.width(), img.height(), |x, y| {
        let [r, g, b] = img.get_pixel(x, y).0;
        let y = (54 * u32::from(r) + 183 * u32::from(g) + 19 * u32::from(b) + 128) >> 8;
        Luma([y as u8])
    });
    let small = if luma.dimensions() == (9, 8) {
        luma
    } else {
        imageops::resize(&luma, 9, 8, FilterType::Triangle)
    };
    let mut hash = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            if small.get_pixel(x, y).0[0] > small.get_pixel(x + 1, y).0[0] {
                hash |= 1 << (63 - (8 * y + x));
            }
        }
    }
    hash
}

/// The golden document of a case of `tests/cases/04-groups-and-duplicates/`.
fn golden(case: &str) -> Value {
    let path = clip_model::repository_root()
        .join("tests")
        .join("cases")
        .join("04-groups-and-duplicates")
        .join(case)
        .join("expected.json");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Scope 1, 6 and 12 and Design notes "Computing" (hash-only mode, the defaults): grouping
/// `gen/bursts` returns and stores what `truth.toml` and the transcription of Scope 1 give.
/// - `hashes`: one row per frame, version 1, the dHash of its working image (Scope 1 transcribed)
///   with the u64's bits stored as a signed INTEGER; no `embeddings` row.
/// - `groups`: g0001 … g0004 with the settings hash and `best_frame_id` the member of rank 0;
///   `group_members`: every member with its rank; `scenes`: s001 = 0–16, s002 = 17.
/// - The result: hash-only mode (`ModelMissing`), the truth's groups and scenes, 4 singletons, no
///   error, 18 recomputed; each frame's group, rank and scene; the document is the golden case's.
#[test]
fn grouping_bursts_stores_and_returns_what_the_construction_gives() {
    let t = truth("bursts");
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = scan(&gen_set("bursts"), &data);
    assert_eq!(result.shoot_id.0, t.shoot_id);
    let ids: Vec<&str> = result
        .frames
        .iter()
        .map(|f| f.frame_id.0.as_str())
        .collect();
    let truth_ids: Vec<&str> = t.frame.iter().map(|f| f.frame_id.as_str()).collect();
    assert_eq!(ids, truth_ids, "frames in capture order");
    let files: Vec<&str> = result
        .frames
        .iter()
        .map(|f| f.files[0].path.as_str())
        .collect();
    let truth_files: Vec<&str> = t.frame.iter().map(|f| f.file.as_str()).collect();
    assert_eq!(files, truth_files, "file names follow capture order");
    let mut cache = open_cache(&data, &result, &fixed_env());
    let grouped = run_group(
        &mut cache,
        &GroupSettings::default(),
        &no_models(tmp.path()),
    );
    let db = cache.path();

    let hashes = stored_hashes(&db);
    assert_eq!(hashes.len(), 18);
    for frame in &result.frames {
        let working = ingest::working_image(&cache, &frame.frame_id)
            .unwrap_or_else(|_| panic!("frame {} decodes", frame.index));
        let (bits, version) = hashes[&frame.frame_id.0];
        assert_eq!(version, 1, "frame {}", frame.index);
        assert_eq!(
            bits as u64,
            reference_dhash(&working),
            "frame {}",
            frame.index
        );
        assert_eq!(
            bits,
            reference_dhash(&working) as i64,
            "stored as the u64's bits"
        );
    }
    assert_eq!(
        count(&db, "embeddings"),
        0,
        "no embedding in hash-only mode"
    );

    let id = |index: u32| t.frame[index as usize].frame_id.clone();
    let hash = t.expected.settings_hash.clone();
    let expected_groups: Vec<Vec<String>> = t
        .expected
        .group
        .iter()
        .map(|g| vec![g.id.clone(), hash.clone(), id(g.members[0])])
        .collect();
    assert_eq!(
        text_rows(
            &db,
            "SELECT group_id, settings_hash, best_frame_id FROM groups ORDER BY group_id"
        ),
        expected_groups
    );
    let mut expected_members: Vec<Vec<String>> = Vec::new();
    for g in &t.expected.group {
        for (rank, &m) in g.members.iter().enumerate() {
            expected_members.push(vec![g.id.clone(), id(m), rank.to_string()]);
        }
    }
    assert_eq!(
        text_rows(
            &db,
            "SELECT group_id, frame_id, rank FROM group_members ORDER BY group_id, rank"
        ),
        expected_members
    );
    assert_eq!(
        text_rows(
            &db,
            "SELECT scene_id, first_idx, last_idx FROM scenes ORDER BY scene_id"
        ),
        [["s001", "0", "16"], ["s002", "17", "17"]]
    );

    assert_eq!(serde_name(&grouped.mode), "hash_only");
    assert_eq!(availability_name(&grouped.availability), "ModelMissing");
    assert_eq!(grouped.settings_hash, "8d543f4ea86421a4");
    assert_eq!(ids_and_members(&grouped.groups), t.groups());
    assert_eq!(scene_triples(&grouped.scenes), t.scenes());
    assert_eq!(grouped.singletons as usize, t.expected.singletons.len());
    assert!(grouped.errors.is_empty());
    assert_eq!(grouped.recomputed, 18);
    assert!(!grouped.cancelled);
    assert_eq!(grouped.frames.len(), 18);
    for (frame, truth_frame) in grouped.frames.iter().zip(&t.frame) {
        let what = format!("frame {}", truth_frame.index);
        assert_eq!(frame.index, truth_frame.index, "{what}");
        assert_eq!(frame.frame_id.0, truth_frame.frame_id, "{what}");
        let place = t.expected.group.iter().find_map(|g| {
            g.members
                .iter()
                .position(|&m| m == frame.index)
                .map(|r| (g, r))
        });
        match place {
            Some((g, rank)) => {
                assert_eq!(frame.group.as_deref(), Some(g.id.as_str()), "{what}");
                assert_eq!(frame.rank, Some(rank as u32), "{what}");
            }
            None => {
                assert!(t.expected.singletons.contains(&frame.index), "{what}");
                assert_eq!((frame.group.as_deref(), frame.rank), (None, None), "{what}");
            }
        }
        let scene = t
            .expected
            .scene
            .iter()
            .find(|s| (s.first..=s.last).contains(&frame.index))
            .expect("every frame is in a scene");
        assert_eq!(frame.scene, scene.id, "{what}");
    }
    assert_eq!(group::groups_document(&result, &grouped), golden("bursts"));
}

/// The real file system, except that every listing comes back in a seeded shuffled order
/// (reversed, then a Fisher-Yates shuffle), as an injected lister may return it.
struct ShuffledLister {
    seed: u64,
}

impl OriginalReader for ShuffledLister {
    fn metadata(&self, path: &Path) -> io::Result<FileMeta> {
        FsReader.metadata(path)
    }

    fn read_at(&self, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        FsReader.read_at(path, offset, len)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntryInfo>> {
        let mut entries = FsReader.read_dir(path)?;
        entries.sort_by(|a, b| b.name.cmp(&a.name));
        let mut rng = Rng::new(self.seed ^ entries.len() as u64);
        for i in (1..entries.len()).rev() {
            let j = rng.below(i as u32 + 1) as usize;
            entries.swap(i, j);
        }
        Ok(entries)
    }
}

/// Acceptance 6: listing `gen/bursts` in 10 seeded random orders (the seeds drawn from a fixed
/// stream) through the injected lister gives a `keepers.groups/1` document byte-identical to the
/// one from the plain listing. The orders themselves differ, so the test does shuffle.
#[test]
fn acceptance_06_shuffled_listings_give_byte_identical_documents() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = gen_set("bursts");
    let plain = run_document(&folder, &tmp.path().join("plain"), &fixed_env(), 2);
    let mut seeds = Rng::new(fixture_scene::set_seed(1, "acceptance-06"));
    let mut orders = BTreeSet::new();
    for n in 0..10 {
        let lister = ShuffledLister {
            seed: seeds.next_u64(),
        };
        let listed: Vec<String> = lister
            .read_dir(&folder)
            .unwrap()
            .iter()
            .map(|e| e.name.to_string_lossy().into_owned())
            .collect();
        orders.insert(listed);
        let env = env_with(Arc::new(lister));
        let shuffled = run_document(&folder, &tmp.path().join(format!("order-{n}")), &env, 2);
        assert_eq!(plain, shuffled, "order {n}");
    }
    assert!(orders.len() > 1, "the listings came back in one order only");
}

/// `docs/TESTING.md` §7 and Design notes "Computing" (results in frame order, values independent
/// of the thread count): 1 and 8 threads, and 0 (one per logical CPU), give byte-identical
/// documents.
#[test]
fn one_and_eight_threads_give_identical_documents() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = gen_set("bursts");
    let one = run_document(&folder, &tmp.path().join("one"), &fixed_env(), 1);
    let eight = run_document(&folder, &tmp.path().join("eight"), &fixed_env(), 8);
    let all = run_document(&folder, &tmp.path().join("all"), &fixed_env(), 0);
    assert_eq!(one, eight);
    assert_eq!(one, all);
}

/// Acceptance 9 on `gen/bursts` (hash-only mode): with the stored hashes and the scan's capture
/// times, the confirmed pairs under strict ⊆ normal ⊆ loose (a property of the thresholds 6 ≤ 10
/// ≤ 14 over the same candidates). By the construction's margins (copies of one scene within 3
/// bits, distinct scenes at least 22 apart, measured by the generator's own test) all three are
/// the 20 pairs of copies of one scene: 10 in burst A, 3 in B, 6 in C and the pair. Each
/// strictness gives its own settings hash, returned and stored with the groups.
#[test]
fn acceptance_09_strictness_orders_the_confirmed_pairs_and_changes_the_settings_hash() {
    let t = truth("bursts");
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = scan(&gen_set("bursts"), &data);
    let mut cache = open_cache(&data, &result, &fixed_env());
    let models = no_models(tmp.path());
    run_group(&mut cache, &GroupSettings::default(), &models);
    let db = cache.path();
    let hashes = stored_hashes(&db);
    let frames: Vec<FrameSignals> = result
        .frames
        .iter()
        .map(|f| FrameSignals {
            capture_ms: f.capture_ms,
            dhash: Some(hashes[&f.frame_id.0].0 as u64),
            embedding: None,
        })
        .collect();
    let times: Vec<Option<i64>> = frames.iter().map(|f| f.capture_ms).collect();
    let truth_times: Vec<Option<i64>> = t.frame.iter().map(|f| Some(f.capture_ms)).collect();
    assert_eq!(
        times, truth_times,
        "capture times as truth.toml records them"
    );

    let confirmed = |strictness: Strictness| -> BTreeSet<(usize, usize)> {
        group::confirmed_pairs(&frames, &with_strictness(strictness), HASH_ONLY)
            .into_iter()
            .collect()
    };
    let (loose, normal, strict) = (
        confirmed(Strictness::Loose),
        confirmed(Strictness::Normal),
        confirmed(Strictness::Strict),
    );
    assert!(strict.is_subset(&normal), "strict ⊆ normal");
    assert!(normal.is_subset(&loose), "normal ⊆ loose");
    assert!(strict.len() <= normal.len() && normal.len() <= loose.len());
    let mut copies = BTreeSet::new();
    for g in &t.expected.group {
        for (k, &i) in g.members.iter().enumerate() {
            for &j in &g.members[k + 1..] {
                copies.insert((i as usize, j as usize));
            }
        }
    }
    assert_eq!(copies.len(), 20);
    assert_eq!(loose, copies);
    assert_eq!(strict, copies);

    let mut seen = BTreeSet::new();
    for strictness in strictnesses() {
        let settings = with_strictness(strictness);
        let expected = group::settings_hash(&settings, HASH_ONLY);
        let grouped = run_group(&mut cache, &settings, &models);
        assert_eq!(grouped.settings_hash, expected);
        assert_eq!(ids_and_members(&grouped.groups), t.groups());
        assert_eq!(
            text_rows(&db, "SELECT DISTINCT settings_hash FROM groups"),
            [[expected.clone()]]
        );
        assert!(seen.insert(expected), "each strictness has its own hash");
    }
    assert_eq!(seen.len(), 3);
}

// ---------------------------------------------------------------------------------------------
// Acceptance 17 and Scope 12: caching and rescans
// ---------------------------------------------------------------------------------------------

/// Acceptance 17, as `keepers group` runs (a scan, then the grouping): a second run over the
/// unchanged `gen/bursts` recomputes nothing and prints the first document byte for byte apart
/// from `summary.recomputed` (18, then 0). A third run with strictness strict recomputes nothing
/// either and prints the same document with another settings hash (`ef895c1c08d0621c`, SHA-256 of
/// the canonical text; the groups do not change, by the construction's margins).
#[test]
fn acceptance_17_a_second_run_recomputes_nothing_and_prints_the_same_document() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let folder = gen_set("bursts");
    let models = no_models(tmp.path());
    let defaults = GroupSettings::default();

    let first_scan = scan(&folder, &data);
    let mut cache = open_cache(&data, &first_scan, &fixed_env());
    let first = run_group(&mut cache, &defaults, &models);
    assert_eq!(first.recomputed, 18);
    let first_doc = printed(&first_scan, &first);

    let again_scan = scan(&folder, &data);
    let mut cache = open_cache(&data, &again_scan, &fixed_env());
    let again = run_group(&mut cache, &defaults, &models);
    assert_eq!(again.recomputed, 0);
    let again_doc = printed(&again_scan, &again);
    assert!(first_doc.contains("\"recomputed\":18"), "{first_doc}");
    assert_eq!(
        first_doc.replace("\"recomputed\":18", "\"recomputed\":0"),
        again_doc,
        "byte for byte apart from summary.recomputed"
    );

    let strict_scan = scan(&folder, &data);
    let mut cache = open_cache(&data, &strict_scan, &fixed_env());
    let strict = run_group(&mut cache, &with_strictness(Strictness::Strict), &models);
    assert_eq!(strict.recomputed, 0);
    assert_eq!(strict.settings_hash, "ef895c1c08d0621c");
    assert_ne!(strict.settings_hash, again.settings_hash);
    let mut expected: Value = serde_json::from_str(&again_doc).unwrap();
    expected["settings_hash"] = json!("ef895c1c08d0621c");
    let strict_doc: Value = serde_json::from_str(&printed(&strict_scan, &strict)).unwrap();
    assert_eq!(strict_doc, expected);
}

/// Scope 12: the scan's store deletes every `groups`, `group_members` and `scenes` row and keeps
/// the hashes of unchanged frames; it deletes the hash of a removed frame. On a copy of
/// `gen/bursts`: after grouping, a rescan leaves 18 hashes and no group, member or scene row;
/// removing IMG_0013.jpg (S1, index 12) and rescanning (the same shoot: 17 of 18 frames) leaves
/// 17 hashes, none for S1, and the next run recomputes nothing. The remaining frames re-index
/// by capture time: S2 to S4 become 12 to 14 and the pair 15 and 16, so the groups are {0–4},
/// {5–7}, {8–11} and {15, 16}, 3 singletons, scenes 0–15 and 16.
#[test]
fn a_rescan_drops_the_group_rows_and_the_hashes_of_removed_frames_only() {
    let t = truth("bursts");
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    copy_files(&gen_set("bursts"), &shoot, is_frame);
    let data = tmp.path().join("data");
    let models = no_models(tmp.path());
    let first = scan(&shoot, &data);
    let mut cache = open_cache(&data, &first, &fixed_env());
    run_group(&mut cache, &GroupSettings::default(), &models);
    let db = cache.path();
    assert_eq!(count(&db, "hashes"), 18);
    assert_eq!(count(&db, "groups"), 4);
    assert_eq!(count(&db, "group_members"), 14);
    assert_eq!(count(&db, "scenes"), 2);

    scan(&shoot, &data);
    assert_eq!(
        count(&db, "hashes"),
        18,
        "unchanged frames keep their hashes"
    );
    assert_eq!(count(&db, "groups"), 0);
    assert_eq!(count(&db, "group_members"), 0);
    assert_eq!(count(&db, "scenes"), 0);

    fs::remove_file(shoot.join("IMG_0013.jpg")).unwrap();
    let after = scan(&shoot, &data);
    assert_eq!(after.shoot_id.0, first.shoot_id.0, "the same shoot");
    assert_eq!(after.frames.len(), 17);
    let hashes = stored_hashes(&db);
    assert_eq!(hashes.len(), 17);
    assert!(
        !hashes.contains_key(&t.frame[12].frame_id),
        "S1's hash is deleted"
    );
    let mut cache = open_cache(&data, &after, &fixed_env());
    let grouped = run_group(&mut cache, &GroupSettings::default(), &models);
    assert_eq!(grouped.recomputed, 0);
    assert_eq!(
        grouped
            .groups
            .iter()
            .map(|g| g.members.clone())
            .collect::<Vec<_>>(),
        [range(0, 4), range(5, 7), range(8, 11), vec![15, 16]]
    );
    assert_eq!(grouped.singletons, 3);
    assert_eq!(
        scene_triples(&grouped.scenes),
        triples(&[("s001", 0, 15), ("s002", 16, 16)])
    );
}

/// `PRAGMA table_info(<table>)`: (name, declared type) in column order.
fn columns(db: &Path, table: &str) -> Vec<(String, String)> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut statement = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .unwrap();
    let columns = statement
        .query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    drop(statement);
    drop(conn);
    columns
}

/// Scope 12: the cache has the `hashes`, `embeddings`, `groups`, `group_members` and `scenes`
/// tables of ARCHITECTURE §4, column for column, at the current `user_version` (4 from module
/// 04, 5 from module 05); a cache stamped version 3 (the module 03 schema, without them) is
/// rebuilt by the next scan.
#[test]
fn the_cache_is_current_with_the_tables_of_architecture_4() {
    assert_eq!(ingest::CACHE_USER_VERSION, 5);
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = scan(&gen_set("basic"), &data);
    let db = DataDir::under(&data).cache_db_path(&result.shoot_id);
    assert_eq!(query_i64(&db, "PRAGMA user_version"), 5);
    let expected: [(&str, &[(&str, &str)]); 5] = [
        (
            "hashes",
            &[
                ("frame_id", "TEXT"),
                ("dhash", "INTEGER"),
                ("version", "INTEGER"),
            ],
        ),
        (
            "embeddings",
            &[
                ("frame_id", "TEXT"),
                ("model", "TEXT"),
                ("dim", "INTEGER"),
                ("vector", "BLOB"),
            ],
        ),
        (
            "groups",
            &[
                ("group_id", "TEXT"),
                ("settings_hash", "TEXT"),
                ("best_frame_id", "TEXT"),
            ],
        ),
        (
            "group_members",
            &[
                ("group_id", "TEXT"),
                ("frame_id", "TEXT"),
                ("rank", "INTEGER"),
            ],
        ),
        (
            "scenes",
            &[
                ("scene_id", "TEXT"),
                ("first_idx", "INTEGER"),
                ("last_idx", "INTEGER"),
            ],
        ),
    ];
    for (table, wanted) in expected {
        let wanted: Vec<(String, String)> = wanted
            .iter()
            .map(|(n, t)| (n.to_string(), t.to_string()))
            .collect();
        assert_eq!(columns(&db, table), wanted, "{table}");
    }

    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("DROP TABLE hashes; PRAGMA user_version = 3;")
        .unwrap();
    drop(conn);
    let again = scan(&gen_set("basic"), &data);
    assert_eq!(again.shoot_id.0, result.shoot_id.0);
    assert_eq!(query_i64(&db, "PRAGMA user_version"), 5);
    assert_eq!(columns(&db, "hashes").len(), 3, "the hashes table is back");
}

// ---------------------------------------------------------------------------------------------
// Acceptance 18 and Design notes "Computing": progress, cancellation, preview errors
// ---------------------------------------------------------------------------------------------

/// Records progress events, and cancels a token at the first `progress` event when given one.
#[derive(Default)]
struct Events {
    events: Mutex<Vec<ProgressEvent>>,
    cancel_at_first: Option<CancelToken>,
}

impl Progress for Events {
    fn report(&self, event: &ProgressEvent) {
        self.events.lock().unwrap().push(event.clone());
        if let (Some(token), ProgressEvent::Progress { .. }) = (&self.cancel_at_first, event) {
            token.cancel();
        }
    }
}

impl Events {
    fn list(&self) -> Vec<ProgressEvent> {
        self.events.lock().unwrap().clone()
    }

    fn sent_done(&self) -> bool {
        self.list()
            .iter()
            .any(|e| matches!(e, ProgressEvent::Done { .. }))
    }
}

/// Design notes "Computing": stage `group` sends one `stage` event (total 18), one `progress`
/// event per frame (done 1 to 18 of 18) and then `done`.
#[test]
fn the_group_stage_reports_its_stage_one_event_per_frame_and_done() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = scan(&gen_set("bursts"), &data);
    let cache = open_cache(&data, &result, &fixed_env());
    let events = Events::default();
    let models = no_models(tmp.path());
    let defaults = GroupSettings::default();
    run_group_with(&cache, &defaults, &models, 2, &events, &CancelToken::new());
    let list = events.list();
    assert_eq!(
        list.first(),
        Some(&ProgressEvent::Stage {
            stage: "group".to_string(),
            total: 18
        })
    );
    assert_eq!(
        list.last(),
        Some(&ProgressEvent::Done {
            stage: "group".to_string()
        })
    );
    let mut done: Vec<u64> = Vec::new();
    for event in &list[1..list.len() - 1] {
        match event {
            ProgressEvent::Progress {
                stage,
                done: d,
                total,
            } => {
                assert_eq!((stage.as_str(), *total), ("group", 18), "{event:?}");
                done.push(*d);
            }
            other => panic!("between stage and done: {other:?}"),
        }
    }
    done.sort_unstable();
    assert_eq!(done, (1..=18).collect::<Vec<u64>>());
}

/// Acceptance 18 and Design notes "Computing": a token cancelled before the stage gives
/// `cancelled` with nothing recomputed, stores no hash and no `groups`, `group_members` or
/// `scenes` row, and sends no `done` event. The next run, with a fresh token, does everything.
#[test]
fn acceptance_18_a_run_cancelled_before_the_stage_stores_no_groups() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = scan(&gen_set("bursts"), &data);
    let cache = open_cache(&data, &result, &fixed_env());
    let models = no_models(tmp.path());
    let defaults = GroupSettings::default();
    let token = CancelToken::new();
    token.cancel();
    let events = Events::default();
    let cancelled = run_group_with(&cache, &defaults, &models, 2, &events, &token);
    assert!(cancelled.cancelled);
    assert_eq!(cancelled.recomputed, 0);
    let db = cache.path();
    for table in ["hashes", "groups", "group_members", "scenes"] {
        assert_eq!(count(&db, table), 0, "{table}");
    }
    assert!(
        !events.sent_done(),
        "a cancelled run sends no done: {:?}",
        events.list()
    );

    let whole = run_group_with(
        &cache,
        &defaults,
        &models,
        2,
        &NoProgress,
        &CancelToken::new(),
    );
    assert!(!whole.cancelled);
    assert_eq!(whole.recomputed, 18);
    assert_eq!(count(&db, "hashes"), 18);
    assert_eq!(count(&db, "groups"), 4);
    assert_eq!(count(&db, "group_members"), 14);
    assert_eq!(count(&db, "scenes"), 2);
}

/// Acceptance 18 and Design notes "Computing": the token is checked before each frame starts and
/// a cancelled run stores the hashes it computed and no groups. With one thread, cancelling at
/// the first `progress` event stops before the next frame: at least one frame and not all are
/// recomputed, exactly those have a hash, no group row is stored and no `done` is sent. The next
/// run computes only the rest and prints what a run in a fresh data folder prints, apart from
/// `summary.recomputed`.
#[test]
fn cancelling_mid_run_keeps_the_hashes_computed_and_stores_no_groups() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = gen_set("bursts");
    let data = tmp.path().join("data");
    let result = scan(&folder, &data);
    let cache = open_cache(&data, &result, &fixed_env());
    let models = no_models(tmp.path());
    let defaults = GroupSettings::default();
    let token = CancelToken::new();
    let events = Events {
        events: Mutex::default(),
        cancel_at_first: Some(token.clone()),
    };
    let first = run_group_with(&cache, &defaults, &models, 1, &events, &token);
    assert!(first.cancelled);
    assert!(
        (1..18).contains(&first.recomputed),
        "recomputed {} of 18",
        first.recomputed
    );
    assert!(
        !events.sent_done(),
        "a cancelled run sends no done: {:?}",
        events.list()
    );
    let db = cache.path();
    assert_eq!(count(&db, "hashes"), i64::from(first.recomputed));
    for table in ["groups", "group_members", "scenes"] {
        assert_eq!(count(&db, table), 0, "{table}");
    }

    let rest = run_group_with(
        &cache,
        &defaults,
        &models,
        1,
        &NoProgress,
        &CancelToken::new(),
    );
    assert!(!rest.cancelled);
    assert_eq!(rest.recomputed, 18 - first.recomputed);
    let mut resumed: Value = serde_json::from_str(&printed(&result, &rest)).unwrap();
    resumed["summary"]["recomputed"] = json!(18);
    let fresh = run_document(&folder, &tmp.path().join("fresh"), &fixed_env(), 1);
    assert_eq!(resumed, serde_json::from_str::<Value>(&fresh).unwrap());
}

/// Design notes `keepers.groups/1`: a frame whose preview does not decode is listed in `errors`
/// with code `preview_decode_failed` and "{path}: the embedded preview could not be decoded; not
/// grouped by similarity."; it has no hash, is never in a confirmed pair, and still gets a scene
/// by its time; `summary.recomputed` counts only the frames hashed. The scan's file errors are
/// merged in, sorted by path bytewise. Construction: burst A (IMG_0001 to IMG_0005) and a
/// byte-identical IMG_0001_copy.jpg (the scan's `duplicate_file`, module 01) are scanned, then
/// IMG_0003.jpg (index 2) is overwritten with seeded bytes of the same length, as module 03's
/// test does. A1, A2, A4 and A5 still form one group, through the time candidates (0, 1) and
/// (3, 4) and the hash candidate (0, 3), so the group is {0, 1, 3, 4} with ranks 0 to 3; index 2
/// has `group` and `rank` null and scene s001 (it is 0.2 s from its neighbours).
#[test]
fn a_preview_that_cannot_be_decoded_is_listed_and_left_out_of_every_group() {
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    let burst_a = [
        "IMG_0001.jpg",
        "IMG_0002.jpg",
        "IMG_0003.jpg",
        "IMG_0004.jpg",
        "IMG_0005.jpg",
    ];
    copy_files(&gen_set("bursts"), &shoot, |name| burst_a.contains(&name));
    fs::copy(shoot.join("IMG_0001.jpg"), shoot.join("IMG_0001_copy.jpg")).unwrap();
    let data = tmp.path().join("data");
    let result = scan(&shoot, &data);
    assert_eq!(result.frames.len(), 5);
    assert_eq!(result.errors.len(), 1, "the copy is a duplicate");
    let broken = shoot.join("IMG_0003.jpg");
    let len = fs::metadata(&broken).unwrap().len() as usize;
    fs::write(&broken, seeded_bytes(len, 3)).unwrap();

    let mut cache = open_cache(&data, &result, &fixed_env());
    let grouped = run_group(
        &mut cache,
        &GroupSettings::default(),
        &no_models(tmp.path()),
    );
    assert_eq!(grouped.recomputed, 4);
    let doc = group::groups_document(&result, &grouped);
    assert_eq!(
        doc["errors"],
        json!([
            {
                "path": "IMG_0001_copy.jpg",
                "code": "duplicate_file",
                "message": "IMG_0001_copy.jpg: identical to IMG_0001.jpg; skipped."
            },
            {
                "path": "IMG_0003.jpg",
                "code": "preview_decode_failed",
                "message": "IMG_0003.jpg: the embedded preview could not be decoded; not grouped by similarity."
            }
        ])
    );
    assert_eq!(
        doc["groups"],
        json!([{"id": "g0001", "members": [0, 1, 3, 4]}])
    );
    let placed: Vec<(Value, Value, Value)> = doc["frames"]
        .as_array()
        .expect("frames")
        .iter()
        .map(|f| (f["group"].clone(), f["rank"].clone(), f["scene"].clone()))
        .collect();
    assert_eq!(
        placed,
        [
            (json!("g0001"), json!(0), json!("s001")),
            (json!("g0001"), json!(1), json!("s001")),
            (Value::Null, Value::Null, json!("s001")),
            (json!("g0001"), json!(2), json!("s001")),
            (json!("g0001"), json!(3), json!("s001")),
        ]
    );
    assert_eq!(doc["singletons"], json!(1));
    assert_eq!(
        doc["scenes"],
        json!([{"id": "s001", "first": 0, "last": 4}])
    );
    assert_eq!(doc["summary"], json!({"frames": 5, "recomputed": 4}));
    let hashes = stored_hashes(&cache.path());
    assert_eq!(hashes.len(), 4);
    assert!(!hashes.contains_key(&result.frames[2].frame_id.0));
}

/// A shoot of A1, A2 (copies of one scene 0.2 s apart) and S1 (a distinct scene 49.8 s later),
/// copied from `gen/bursts`: one group {0, 1}, one singleton, one scene.
fn small_shoot(dir: &Path, data: &Path) -> ScanResult {
    let files = ["IMG_0001.jpg", "IMG_0002.jpg", "IMG_0013.jpg"];
    copy_files(&gen_set("bursts"), dir, |name| files.contains(&name));
    let result = scan(dir, data);
    assert_eq!(result.frames.len(), 3);
    result
}

/// Scope 4 and 10: when the similarity model is not ready (here a registry made in testing whose
/// row is verified but finds no runtime, or is damaged) the run is hash-only: the result says so
/// with the availability, the settings hash is the hash-only one, no embedding is stored, and the
/// document says `grouping: "hash_only"`.
#[test]
fn grouping_without_a_ready_model_is_hash_only() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = small_shoot(&tmp.path().join("shoot"), &data);
    let mut cache = open_cache(&data, &result, &fixed_env());

    let verified = tmp.path().join("verified");
    let registry = similarity_registry();
    put_model(&verified, &registry.models[0], &clip_bytes());
    let damaged = tmp.path().join("damaged");
    put_model(&damaged, &registry.models[0], &seeded_bytes(5000, 4));
    let cases = [
        (verified, "RuntimeMissing"),
        (damaged, "ModelDamaged { id: fake-clip }"),
    ];
    for (dir, availability) in cases {
        let models = Models::open_with(similarity_registry(), &dir, &[]);
        let grouped = run_group(&mut cache, &GroupSettings::default(), &models);
        assert_eq!(serde_name(&grouped.mode), "hash_only", "{availability}");
        assert_eq!(availability_name(&grouped.availability), availability);
        assert_eq!(grouped.settings_hash, "8d543f4ea86421a4");
        assert_eq!(
            ids_and_members(&grouped.groups),
            [("g0001".to_string(), vec![0, 1])]
        );
        assert_eq!(grouped.singletons, 1);
        assert_eq!(scene_triples(&grouped.scenes), triples(&[("s001", 0, 2)]));
        let doc = group::groups_document(&result, &grouped);
        assert_eq!(doc["grouping"], "hash_only");
        assert_eq!(doc["schema"], GROUPS_SCHEMA);
        assert_eq!(count(&cache.path(), "embeddings"), 0);
    }
}

// ---------------------------------------------------------------------------------------------
// With the similarity model and the runtime installed: acceptance 4 and 13
// ---------------------------------------------------------------------------------------------

/// The installed similarity model, opened once for every test of this file that needs it.
static CLIP: OnceLock<Result<Models, String>> = OnceLock::new();

/// Those tests run one at a time, because each grouping in `clip` mode may hold two sessions of
/// about 350 MB.
static CLIP_TURN: Mutex<()> = Mutex::new(());

/// The ready, shared models, or the skip line to print.
fn clip_models() -> Result<&'static Models, String> {
    let shared = CLIP.get_or_init(|| {
        let installed = clip_model::installed()?;
        let models = Models::open(&installed.dir, &installed.runtime);
        let availability = models.similarity_availability();
        assert!(
            matches!(availability, SimilarityAvailability::Ready),
            "the installed similarity model is not ready: {}",
            availability_name(&availability)
        );
        Ok(models)
    });
    shared.as_ref().map_err(String::clone)
}

/// The `model` column of a CLIP embedding: `<id>@<first 16 hex digits of the registry sha256>`.
fn clip_model_column() -> String {
    let id = clip_model::similarity_id();
    let registry = Registry::builtin();
    let entry = registry.entry(&id).expect("the similarity row");
    format!("{id}@{}", &entry.sha256[..16])
}

/// The `embeddings` table: frame id → (model, dim, the vector read as f32 LE).
fn stored_embeddings(db: &Path) -> BTreeMap<String, (String, i64, Vec<f32>)> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut statement = conn
        .prepare("SELECT frame_id, model, dim, vector FROM embeddings")
        .unwrap();
    let rows = statement
        .query_map([], |r| {
            let blob: Vec<u8> = r.get(3)?;
            assert_eq!(blob.len() % 4, 0, "a whole number of f32 values");
            let vector = blob
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b))
                .collect();
            Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, vector)))
        })
        .unwrap()
        .collect::<Result<BTreeMap<_, _>, _>>()
        .unwrap();
    drop(statement);
    drop(conn);
    rows
}

fn norm(v: &[f32]) -> f64 {
    v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt()
}

/// The cosine of two vectors in f64, computed here.
fn cosine_here(a: &[f32], b: &[f32]) -> f64 {
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    dot / (norm(a) * norm(b))
}

/// Acceptance 4 (needs the similarity model and the runtime): `gen/bursts` in `clip` mode gives
/// the same groups as in hash-only mode (truth.toml), with the `clip` settings hash (SHA-256 of
/// `{"burst_gap_s":2.0,"grouping":"clip","max_group":40,"strictness":"normal"}`). Every frame
/// has a stored embedding of the registry model, 512 values of norm 1 within 1e-5. The scenes
/// follow Scope 7 applied to the stored embeddings and times: a boundary where two neighbours are
/// more than 60 s apart (16 | 17) or their cosine is below 0.75. A second run recomputes nothing.
#[test]
fn acceptance_04_bursts_with_clip_gives_the_same_groups() {
    let models = match clip_models() {
        Ok(models) => models,
        Err(skip) => {
            println!("{skip}");
            return;
        }
    };
    let _turn = CLIP_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let t = truth("bursts");
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let folder = gen_set("bursts");
    let result = scan(&folder, &data);
    let mut cache = open_cache(&data, &result, &fixed_env());
    let grouped = run_group(&mut cache, &GroupSettings::default(), models);
    assert_eq!(serde_name(&grouped.mode), "clip");
    assert_eq!(availability_name(&grouped.availability), "Ready");
    assert_eq!(ids_and_members(&grouped.groups), t.groups());
    assert_eq!(
        grouped.settings_hash,
        reference_hash(
            r#"{"burst_gap_s":2.0,"grouping":"clip","max_group":40,"strictness":"normal"}"#
        )
    );
    assert_eq!(grouped.recomputed, 18);
    assert_eq!(
        group::groups_document(&result, &grouped)["grouping"],
        "clip"
    );

    let stored = stored_embeddings(&cache.path());
    assert_eq!(stored.len(), 18);
    let vectors: Vec<&Vec<f32>> = result
        .frames
        .iter()
        .map(|f| {
            let (model, dim, vector) = &stored[&f.frame_id.0];
            assert_eq!(model, &clip_model_column());
            assert_eq!((*dim, vector.len()), (512, 512));
            assert_close(norm(vector), 1.0, 1e-5, "stored norm");
            vector
        })
        .collect();
    let mut expected_scenes = Vec::new();
    let mut first = 0u32;
    for i in 1..t.frame.len() {
        let gap = t.frame[i].capture_ms - t.frame[i - 1].capture_ms;
        if gap > 60_000 || cosine_here(vectors[i - 1], vectors[i]) < 0.75 {
            expected_scenes.push((first, i as u32 - 1));
            first = i as u32;
        }
    }
    expected_scenes.push((first, 17));
    let expected: Vec<(String, u32, u32)> = expected_scenes
        .iter()
        .enumerate()
        .map(|(n, (a, b))| (format!("s{:03}", n + 1), *a, *b))
        .collect();
    assert_eq!(scene_triples(&grouped.scenes), expected);
    assert!(
        expected.iter().any(|s| s.2 == 16),
        "the 200 s gap ends a scene"
    );

    let again_scan = scan(&folder, &data);
    let mut cache = open_cache(&data, &again_scan, &fixed_env());
    let again = run_group(&mut cache, &GroupSettings::default(), models);
    assert_eq!(again.recomputed, 0);
    assert_eq!(ids_and_members(&again.groups), t.groups());
}

/// Acceptance 13 (needs the similarity model and the runtime): every stored vector's norm is 1
/// within 1e-5, on a shoot of three frames of `gen/bursts`; `embed` of A1's working image, run
/// directly, is normalised too and points the same way as A1's stored vector (cosine ≥ 0.9999:
/// the same model and input, one thread per session).
#[test]
fn acceptance_13_embeddings_are_stored_l2_normalised() {
    let models = match clip_models() {
        Ok(models) => models,
        Err(skip) => {
            println!("{skip}");
            return;
        }
    };
    let _turn = CLIP_TURN.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = small_shoot(&tmp.path().join("shoot"), &data);
    let mut cache = open_cache(&data, &result, &fixed_env());
    let grouped = run_group(&mut cache, &GroupSettings::default(), models);
    assert_eq!(grouped.recomputed, 3);
    let stored = stored_embeddings(&cache.path());
    assert_eq!(stored.len(), 3);
    for (frame, (model, dim, vector)) in &stored {
        assert_eq!(model, &clip_model_column(), "{frame}");
        assert_eq!(*dim, 512, "{frame}");
        assert_eq!(vector.len(), 512, "{frame}");
        assert_close(norm(vector), 1.0, 1e-5, &format!("norm of {frame}"));
    }
    let clip = models.clip().expect("a ready model offers its session");
    let direct = match group::embed(clip, &decoded("bursts", "IMG_0001.jpg")) {
        Ok(v) => v,
        Err(e) => panic!("embed failed: {e}"),
    };
    assert_close(norm(&direct), 1.0, 1e-5, "norm of a direct embedding");
    let a1 = &stored[&result.frames[0].frame_id.0].2;
    assert!(cosine_here(&direct, a1) >= 0.9999);
}
