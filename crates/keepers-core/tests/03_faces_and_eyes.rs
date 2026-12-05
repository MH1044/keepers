//! Module 03 (faces and eyes): the acceptance tests of `docs/modules/03-faces-and-eyes.md` that
//! are code tests, tests for every message of its Messages list, and tests for the behaviour its
//! Design notes fix (downloads and the verification record, availability, crops, storage).
//!
//! Expected values come from the specification and from constructions stated beside each test:
//! eye points whose aspect ratio is worked out by hand (Soukupová and Čech 2016), boxes whose
//! intersection over union is counted by hand, previews whose sampled values follow from the crop
//! formula of the Design notes, the registry rows of the Design notes, SHA-256 (FIPS 180-4) of
//! bytes made here, and `tests/fixtures/cc0/labels.toml`, written by a person looking at each
//! image before any face code ran.
//!
//! No test reaches the network: downloads go to a fake server on 127.0.0.1 through a client
//! wrapped in a guard that fails the test for any other host (acceptance 15). The tests that need
//! the face models and the ONNX Runtime library read `KEEPERS_MODELS_DIR` (and `ORT_DYLIB_PATH`)
//! and skip with the line the specification gives when they are absent
//! (`scripts/fetch-models.sh`).

#[path = "support/faces_models.rs"]
mod faces_models;
#[path = "support/fake_http.rs"]
mod fake_http;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use faces_models::{Installed, LabelledImage};
use fake_http::{Answer, Breaking, Calls, FakeServer, LocalOnly, Seen};
use image::{Rgb, RgbImage, imageops};
use keepers_core::env::{CancelToken, Env, FsReader, OriginalReader, Timestamp};
use keepers_core::faces::{self, CropGeometry, EyeState, FACES_SCHEMA, Face, FaceBox, Point2};
use keepers_core::ingest::{self, ScanOptions, ScanResult, ShootCache};
use keepers_core::models::{
    self, FacesAvailability, Group, HttpError, HttpGet, MODELS_SCHEMA, ModelEntry, ModelError,
    ModelInput, Models, Registry, Task, UreqHttp,
};
use keepers_core::paths::DataDir;
use keepers_core::progress::{NoProgress, Progress, ProgressEvent};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------------------------

const FIXED_CLOCK: &str = "2026-01-01T00:00:00.000Z";

fn fixed_env() -> Env {
    Env::fixed(FIXED_CLOCK.parse::<Timestamp>().expect("a valid timestamp"))
}

/// A generated set, or a failure that says how to generate it.
fn gen_set(name: &str) -> PathBuf {
    let dir = faces_models::repository_root()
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

fn scan(root: &Path, data: &Path) -> ScanResult {
    let options = ScanOptions {
        data_dir: DataDir::under(data),
        threads: 1,
    };
    match ingest::scan(
        root,
        &options,
        &fixed_env(),
        &NoProgress,
        &CancelToken::new(),
    ) {
        Ok(result) => result,
        Err(e) => panic!("scan of {} failed: {e}", root.display()),
    }
}

fn open_cache(data: &Path, result: &ScanResult) -> ShootCache {
    ShootCache::open(&DataDir::under(data), &result.shoot_id, &fixed_env())
        .unwrap_or_else(|e| panic!("the cache of {} opens: {e}", result.shoot_id.0))
}

fn db_path(data: &Path, result: &ScanResult) -> PathBuf {
    DataDir::under(data).cache_db_path(&result.shoot_id)
}

/// Runs the faces stage over a scanned shoot; it must not fail.
fn run_faces(cache: &mut ShootCache, models: &Models, what: &str) {
    if faces::faces_shoot(cache, models, &NoProgress, &CancelToken::new()).is_err() {
        panic!("faces_shoot failed on {what}");
    }
}

fn query_i64(db: &Path, sql: &str) -> i64 {
    let conn = rusqlite::Connection::open(db).unwrap();
    let value = conn
        .query_row(sql, [], |row| row.get(0))
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
    drop(conn);
    value
}

/// The `faces` scorer's rows of the `scores` table: frame id → (version, value).
fn faces_values(db: &Path) -> BTreeMap<String, (i64, Value)> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut statement = conn
        .prepare("SELECT frame_id, version, value FROM scores WHERE scorer = 'faces'")
        .unwrap();
    let rows = statement
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    drop(statement);
    drop(conn);
    rows.into_iter()
        .map(|(frame, version, value)| {
            let value: Value = serde_json::from_str(&value)
                .unwrap_or_else(|e| panic!("the faces value of {frame} is JSON: {e}"));
            (frame, (version, value))
        })
        .collect()
}

/// One row of the `faces` table.
#[derive(Debug)]
struct FaceRow {
    frame_id: String,
    n: i64,
    bbox: [f64; 4],
    sharpness: Option<f64>,
    ear_left: Option<f64>,
    ear_right: Option<f64>,
    eyes: String,
    version: i64,
}

fn face_rows(db: &Path) -> Vec<FaceRow> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut statement = conn
        .prepare(
            "SELECT frame_id, n, x, y, w, h, sharpness, ear_left, ear_right, eyes, version \
             FROM faces ORDER BY frame_id, n",
        )
        .unwrap();
    let rows = statement
        .query_map([], |r| {
            Ok(FaceRow {
                frame_id: r.get(0)?,
                n: r.get(1)?,
                bbox: [r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?],
                sharpness: r.get(6)?,
                ear_left: r.get(7)?,
                ear_right: r.get(8)?,
                eyes: r.get(9)?,
                version: r.get(10)?,
            })
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    drop(statement);
    drop(conn);
    rows
}

fn assert_close(actual: f64, expected: f64, tolerance: f64, what: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{what}: {actual} is not within {tolerance} of {expected}"
    );
}

fn state_name(state: &EyeState) -> &'static str {
    match state {
        EyeState::Open => "open",
        EyeState::Closed => "closed",
        EyeState::Uncertain => "uncertain",
        EyeState::TooSmall => "too_small",
    }
}

fn availability_name(availability: &FacesAvailability) -> String {
    match availability {
        FacesAvailability::Ready => "Ready".to_string(),
        FacesAvailability::ModelsMissing => "ModelsMissing".to_string(),
        FacesAvailability::ModelDamaged { id } => format!("ModelDamaged {{ id: {id} }}"),
        FacesAvailability::RuntimeMissing => "RuntimeMissing".to_string(),
    }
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

/// SHA-256 as 64 lowercase hex digits.
fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Acceptance 1 and 2: eye aspect ratio and eye states
// ---------------------------------------------------------------------------------------------

/// MediaPipe Face Mesh indices of p1 … p6 (Scope 8): the subject's right eye, then the left.
const RIGHT_EYE: [usize; 6] = [33, 160, 158, 133, 153, 144];
const LEFT_EYE: [usize; 6] = [362, 385, 387, 263, 373, 380];

fn pt(x: f64, y: f64) -> Point2 {
    Point2 { x, y }
}

/// p1 … p6 of an eye whose corners p1 and p4 lie `width` apart on the line y = `dy`, starting at
/// x = `dx`, with the lid pairs p2/p6 and p3/p5 at 0.3 and 0.7 of the width, each pair `height`
/// apart and centred on the corner line. By construction |p2 − p6| = |p3 − p5| = `height` and
/// |p1 − p4| = `width`, so EAR = 2 · height / (2 · width) = height / width.
fn eye(dx: f64, dy: f64, width: f64, height: f64) -> [Point2; 6] {
    let half = height / 2.0;
    [
        pt(dx, dy),
        pt(dx + 0.3 * width, dy + half),
        pt(dx + 0.7 * width, dy + half),
        pt(dx + width, dy),
        pt(dx + 0.7 * width, dy - half),
        pt(dx + 0.3 * width, dy - half),
    ]
}

/// A landmark set of `count` points, all at the origin except the two eyes, placed at their
/// MediaPipe indices.
fn landmarks(count: usize, right: &[Point2; 6], left: &[Point2; 6]) -> Vec<Point2> {
    let mut points: Vec<Point2> = (0..count).map(|_| pt(0.0, 0.0)).collect();
    for (k, &index) in RIGHT_EYE.iter().enumerate() {
        points[index] = pt(right[k].x, right[k].y);
    }
    for (k, &index) in LEFT_EYE.iter().enumerate() {
        points[index] = pt(left[k].x, left[k].y);
    }
    points
}

/// The subject's right eye (left in the image) from x = 100, the left eye from x = 130, both on
/// y = 64, with the given widths and EARs (lid height = EAR × width).
fn face_landmarks(count: usize, right: (f64, f64), left: (f64, f64)) -> Vec<Point2> {
    let (right_width, right_ear) = right;
    let (left_width, left_ear) = left;
    landmarks(
        count,
        &eye(100.0, 64.0, right_width, right_ear * right_width),
        &eye(130.0, 64.0, left_width, left_ear * left_width),
    )
}

/// `eye_state` of a landmark set, as (left EAR, right EAR, state name).
fn judged(points: &[Point2]) -> (Option<f64>, Option<f64>, &'static str) {
    let (left, right, state) = faces::eye_state(points);
    (left, right, state_name(&state))
}

/// Acceptance 1: the stated points give EAR = (3 + 3) / 20 = 0.30 (open, ≥ 0.25); lid heights 1.0
/// give (1 + 1) / 20 = 0.10 (closed, < 0.18); 2.2 give 4.4 / 20 = 0.22 (uncertain).
#[test]
fn acceptance_01_eye_aspect_ratio_of_the_stated_points() {
    let open = [
        pt(0.0, 0.0),
        pt(3.0, 1.5),
        pt(7.0, 1.5),
        pt(10.0, 0.0),
        pt(7.0, -1.5),
        pt(3.0, -1.5),
    ];
    assert_close(faces::eye_aspect_ratio(&open), 0.30, 1e-12, "heights 3");
    let closed = [
        pt(0.0, 0.0),
        pt(3.0, 0.5),
        pt(7.0, 0.5),
        pt(10.0, 0.0),
        pt(7.0, -0.5),
        pt(3.0, -0.5),
    ];
    assert_close(faces::eye_aspect_ratio(&closed), 0.10, 1e-12, "heights 1");
    let uncertain = [
        pt(0.0, 0.0),
        pt(3.0, 1.1),
        pt(7.0, 1.1),
        pt(10.0, 0.0),
        pt(7.0, -1.1),
        pt(3.0, -1.1),
    ];
    assert_close(
        faces::eye_aspect_ratio(&uncertain),
        0.22,
        1e-12,
        "heights 2.2",
    );
    // The same eyes moved and with uneven lid pairs: (2 + 4) / (2 · 10) = 0.30.
    let uneven = [
        pt(50.0, 20.0),
        pt(53.0, 21.0),
        pt(57.0, 22.0),
        pt(60.0, 20.0),
        pt(57.0, 18.0),
        pt(53.0, 19.0),
    ];
    assert_close(faces::eye_aspect_ratio(&uneven), 0.30, 1e-12, "uneven lids");
}

/// Acceptance 1, the face states of Scope 8 from 478-point (and 468-point) landmark sets built
/// from the eyes above: closed if both eyes are closed, open if both are open, else uncertain.
/// `ear_left` comes from the left-eye indices (362 …) and `ear_right` from the right-eye ones
/// (33 …), so different EARs on the two sides show which is which.
#[test]
fn acceptance_01_face_states_from_landmark_sets() {
    let cases: [((f64, f64), &str); 7] = [
        ((0.30, 0.30), "open"),
        ((0.10, 0.10), "closed"),
        ((0.30, 0.10), "uncertain"),
        ((0.10, 0.30), "uncertain"),
        ((0.22, 0.22), "uncertain"),
        ((0.30, 0.22), "uncertain"),
        ((0.10, 0.22), "uncertain"),
    ];
    for count in [478, 468] {
        for ((right_ear, left_ear), expected) in cases {
            let points = face_landmarks(count, (10.0, right_ear), (10.0, left_ear));
            let (left, right, state) = judged(&points);
            let what = format!("{count} points, right {right_ear}, left {left_ear}");
            assert_eq!(state, expected, "{what}");
            assert_close(left.expect("a left EAR"), left_ear, 1e-9, &what);
            assert_close(right.expect("a right EAR"), right_ear, 1e-9, &what);
        }
    }
}

/// Scope 8's thresholds: closed below 0.18, open from 0.25. Lid heights 1.79, 1.81, 2.49, 2.5 and
/// 2.51 on width-10 eyes give 0.179 (closed), 0.181 and 0.249 (uncertain), 0.25 exactly (every
/// step of the construction and of the formula is exact in binary: open) and 0.251 (open).
#[test]
fn eye_state_thresholds_are_0_18_and_0_25() {
    for (ear, expected) in [
        (0.179, "closed"),
        (0.181, "uncertain"),
        (0.249, "uncertain"),
        (0.25, "open"),
        (0.251, "open"),
    ] {
        let points = landmarks(
            478,
            &eye(100.0, 0.0, 10.0, ear * 10.0),
            &eye(130.0, 0.0, 10.0, ear * 10.0),
        );
        assert_eq!(judged(&points).2, expected, "EAR {ear}");
    }
}

/// Interfaces: a landmark set that is neither 468 nor 478 points gives no ratios and
/// `uncertain`.
#[test]
fn eye_state_of_a_landmark_set_of_another_size_is_uncertain_without_ratios() {
    for count in [0, 6, 400, 467, 469, 477, 479] {
        let points: Vec<Point2> = (0..count).map(|i| pt(i as f64, 0.0)).collect();
        assert_eq!(judged(&points), (None, None, "uncertain"), "{count} points");
    }
}

/// Acceptance 2, a turned head: a right eye 10 wide and a left eye 4 wide (narrower than half of
/// 10) make the face `uncertain` whatever the EARs, and the same the other way round; the ratios
/// are still reported. An eye exactly half as wide (5 of 10) is not "less than half", so the
/// EARs decide.
#[test]
fn acceptance_02_a_turned_head_is_uncertain_whatever_the_ears() {
    for (right_width, left_width) in [(10.0, 4.0), (4.0, 10.0), (10.0, 4.9)] {
        for ear in [0.30, 0.10, 0.22] {
            let points = face_landmarks(478, (right_width, ear), (left_width, ear));
            let (left, right, state) = judged(&points);
            let what = format!("widths {right_width} and {left_width}, EAR {ear}");
            assert_eq!(state, "uncertain", "{what}");
            assert_close(left.expect("a left EAR"), ear, 1e-9, &what);
            assert_close(right.expect("a right EAR"), ear, 1e-9, &what);
        }
    }
    for (ear, expected) in [(0.30, "open"), (0.10, "closed")] {
        let points = face_landmarks(478, (10.0, ear), (5.0, ear));
        assert_eq!(judged(&points).2, expected, "widths 10 and 5, EAR {ear}");
    }
}

// ---------------------------------------------------------------------------------------------
// Acceptance 3: IoU and NMS
// ---------------------------------------------------------------------------------------------

/// A box with its eyes on a level line inside it.
fn bx(x: f64, y: f64, w: f64, h: f64, score: f64) -> FaceBox {
    FaceBox {
        x,
        y,
        w,
        h,
        score,
        right_eye: (x + 0.3 * w, y + 0.4 * h),
        left_eye: (x + 0.7 * w, y + 0.4 * h),
    }
}

/// Acceptance 3: (0, 0, 10, 10) and (1, 1, 10, 10) overlap in a 9 × 9 square: IoU = 81 / (100 +
/// 100 − 81) = 81/119 ≈ 0.68 > 0.3, so NMS keeps the first (score 0.9) only; (0, 0, 10, 10) and
/// (20, 20, 10, 10) do not overlap (IoU 0) and both stay; 60 separate boxes keep 50, the 50 best.
#[test]
fn acceptance_03_nms_keeps_the_first_of_two_overlapping_boxes_and_at_most_50() {
    let iou = faces::iou(
        &bx(0.0, 0.0, 10.0, 10.0, 0.9),
        &bx(1.0, 1.0, 10.0, 10.0, 0.8),
    );
    assert_close(iou, 81.0 / 119.0, 1e-12, "IoU of the overlapping pair");
    let disjoint = faces::iou(
        &bx(0.0, 0.0, 10.0, 10.0, 0.9),
        &bx(20.0, 20.0, 10.0, 10.0, 0.8),
    );
    assert_close(disjoint, 0.0, 1e-12, "IoU of the separate pair");
    let same = faces::iou(
        &bx(5.0, 5.0, 10.0, 20.0, 0.9),
        &bx(5.0, 5.0, 10.0, 20.0, 0.8),
    );
    assert_close(same, 1.0, 1e-12, "IoU of a box with itself");

    let kept = faces::nms(
        vec![bx(0.0, 0.0, 10.0, 10.0, 0.9), bx(1.0, 1.0, 10.0, 10.0, 0.8)],
        0.3,
        50,
    );
    assert_eq!(kept.len(), 1);
    assert_eq!((kept[0].x, kept[0].y, kept[0].score), (0.0, 0.0, 0.9));

    let kept = faces::nms(
        vec![
            bx(0.0, 0.0, 10.0, 10.0, 0.9),
            bx(20.0, 20.0, 10.0, 10.0, 0.8),
        ],
        0.3,
        50,
    );
    let corners: BTreeSet<(i64, i64)> = kept.iter().map(|b| (b.x as i64, b.y as i64)).collect();
    assert_eq!(corners, BTreeSet::from([(0, 0), (20, 20)]));

    // Sixty boxes 20 px apart in a row, scores 0.99, 0.989, … in that order.
    let row: Vec<FaceBox> = (0..60)
        .map(|i| {
            bx(
                20.0 * f64::from(i),
                0.0,
                10.0,
                10.0,
                0.99 - 0.001 * f64::from(i),
            )
        })
        .collect();
    let kept = faces::nms(row, 0.3, 50);
    assert_eq!(kept.len(), 50);
    let xs: BTreeSet<i64> = kept.iter().map(|b| b.x as i64).collect();
    let best: BTreeSet<i64> = (0..50).map(|i| 20 * i).collect();
    assert_eq!(xs, best, "the 50 kept are the 50 highest scores");
}

/// Design notes: NMS drops a box whose IoU with a kept box is above the threshold, so a box at
/// exactly 0.3 stays. (0, 0, 3, 10) lies inside (0, 0, 10, 10): intersection 30, union 100, IoU
/// 30/100, exact in floating point up to the rounding of 0.3 itself.
#[test]
fn nms_keeps_a_box_whose_iou_is_exactly_the_threshold() {
    let iou = faces::iou(
        &bx(0.0, 0.0, 10.0, 10.0, 0.9),
        &bx(0.0, 0.0, 3.0, 10.0, 0.8),
    );
    assert_eq!(iou, 0.3);
    let kept = faces::nms(
        vec![bx(0.0, 0.0, 10.0, 10.0, 0.9), bx(0.0, 0.0, 3.0, 10.0, 0.8)],
        0.3,
        50,
    );
    assert_eq!(kept.len(), 2);
}

// ---------------------------------------------------------------------------------------------
// Acceptance 14: summary text
// ---------------------------------------------------------------------------------------------

/// Acceptance 14 and Design notes "Summary text".
#[test]
fn acceptance_14_summary_text() {
    assert_eq!(faces::summary_text(0, 0), "no faces");
    assert_eq!(faces::summary_text(1, 0), "1 face, 0 with eyes closed");
    assert_eq!(faces::summary_text(3, 1), "3 faces, 1 with eyes closed");
    assert_eq!(faces::summary_text(1, 1), "1 face, 1 with eyes closed");
    assert_eq!(faces::summary_text(2, 0), "2 faces, 0 with eyes closed");
    assert_eq!(faces::summary_text(12, 12), "12 faces, 12 with eyes closed");
}

// ---------------------------------------------------------------------------------------------
// Acceptance 4 and 5: crops
// ---------------------------------------------------------------------------------------------

fn face_with_eyes(x: f64, y: f64, w: f64, h: f64, right: (f64, f64), left: (f64, f64)) -> FaceBox {
    FaceBox {
        x,
        y,
        w,
        h,
        score: 0.9,
        right_eye: right,
        left_eye: left,
    }
}

fn assert_geometry(g: &CropGeometry, expected: (f64, f64, f64, f64), what: &str) {
    assert_close(g.cx, expected.0, 1e-9, &format!("{what}: cx"));
    assert_close(g.cy, expected.1, 1e-9, &format!("{what}: cy"));
    assert_close(g.side, expected.2, 1e-9, &format!("{what}: side"));
    assert_close(g.angle, expected.3, 1e-9, &format!("{what}: angle"));
}

/// Acceptance 4: a box (100, 100, 40, 40) with level eyes gives centre (120, 120), side
/// 1.5 × 40 = 60 and angle 0, the square 90..150. The longer side counts (a 40 × 60 box gives
/// 90), and the angle is atan2(left.y − right.y, left.x − right.x): 45° for an eye line rising
/// one for one, 90° for a left eye straight below the right one, 180° for a face upside down.
#[test]
fn acceptance_04_crop_geometry_of_a_box() {
    let g = faces::crop_geometry(&bx(100.0, 100.0, 40.0, 40.0, 0.9));
    assert_geometry(&g, (120.0, 120.0, 60.0, 0.0), "level 40 px box");
    assert_close(g.cx - g.side / 2.0, 90.0, 1e-9, "left edge of the square");
    assert_close(g.cx + g.side / 2.0, 150.0, 1e-9, "right edge of the square");
    assert_close(g.cy - g.side / 2.0, 90.0, 1e-9, "top edge of the square");
    assert_close(
        g.cy + g.side / 2.0,
        150.0,
        1e-9,
        "bottom edge of the square",
    );

    let tall = faces::crop_geometry(&bx(100.0, 100.0, 40.0, 60.0, 0.9));
    assert_geometry(&tall, (120.0, 130.0, 90.0, 0.0), "40 × 60 box");
    let quarter = PI_4;
    let tilted = face_with_eyes(100.0, 100.0, 40.0, 40.0, (110.0, 110.0), (130.0, 130.0));
    assert_geometry(
        &faces::crop_geometry(&tilted),
        (120.0, 120.0, 60.0, quarter),
        "eye line at 45°",
    );
    let upright = face_with_eyes(100.0, 100.0, 40.0, 40.0, (120.0, 110.0), (120.0, 130.0));
    assert_geometry(
        &faces::crop_geometry(&upright),
        (120.0, 120.0, 60.0, 2.0 * quarter),
        "left eye below the right eye",
    );
    let upside_down = face_with_eyes(100.0, 100.0, 40.0, 40.0, (130.0, 125.0), (110.0, 125.0));
    let angle = faces::crop_geometry(&upside_down).angle;
    assert_close(angle.abs(), 4.0 * quarter, 1e-9, "face upside down");
}

const PI_4: f64 = std::f64::consts::FRAC_PI_4;

/// Acceptance 4, a box at the image corner keeps its side and the crop's corner pixel is black.
///
/// Construction: a flat (200, 150, 100) preview of 300 × 200, sampled to 256 × 256. For the box
/// (0, 0, 40, 40) (centre (20, 20), side 60, square −10..50), crop pixel u samples
/// x = 20 + ((u + 0.5)/256 − 0.5) · 60 − 0.5 = −10.5 + 0.234375 (u + 0.5), exact in binary. Both
/// neighbours floor(x) and floor(x) + 1 are inside from u = 45 (x = 0.1640625) but not at u = 44
/// (x = −0.0703125, neighbour −1); v likewise. So a pixel is black exactly when u ≤ 44 or v ≤ 44,
/// and the flat colour otherwise (bilinear sampling of a constant is the constant; ±1 allowed for
/// rounding). For the box (260, 160, 40, 40) at the opposite corner (centre (280, 180)), x =
/// 249.5 + 0.234375 (u + 0.5) is below 299 up to u = 210 (298.8359375) and above it at u = 211
/// (299.0703125), y = 149.5 + 0.234375 (v + 0.5) likewise against 199: black exactly when u ≥ 211
/// or v ≥ 211.
#[test]
fn acceptance_04_a_box_at_the_corner_keeps_its_side_and_its_outside_is_black() {
    let colour = [200u8, 150, 100];
    let preview = RgbImage::from_pixel(300, 200, Rgb(colour));
    type Outside = fn(u32, u32) -> bool;
    let cases: [(f64, f64, Outside); 2] = [
        (0.0, 0.0, |u, v| u <= 44 || v <= 44),
        (260.0, 160.0, |u, v| u >= 211 || v >= 211),
    ];
    for (x, y, outside) in cases {
        let g = faces::crop_geometry(&bx(x, y, 40.0, 40.0, 0.9));
        assert_geometry(&g, (x + 20.0, y + 20.0, 60.0, 0.0), "corner box");
        let crop = faces::sample_crop(&preview, &g, 256);
        assert_eq!(crop.dimensions(), (256, 256));
        let mut wrong = Vec::new();
        for (u, v, pixel) in crop.enumerate_pixels() {
            let ok = if outside(u, v) {
                pixel.0 == [0, 0, 0]
            } else {
                pixel
                    .0
                    .iter()
                    .zip(colour)
                    .all(|(&got, want)| got.abs_diff(want) <= 1)
            };
            if !ok {
                wrong.push(format!("({u}, {v}) = {:?}", pixel.0));
            }
        }
        assert!(
            wrong.is_empty(),
            "box at ({x}, {y}): {} pixels wrong, first {:?}",
            wrong.len(),
            &wrong[..wrong.len().min(8)]
        );
        let corner = if x == 0.0 { (0, 0) } else { (255, 255) };
        assert_eq!(crop.get_pixel(corner.0, corner.1).0, [0, 0, 0]);
    }
}

/// A 256 × 256 preview whose value is the column index in every channel.
fn ramp_preview() -> RgbImage {
    RgbImage::from_fn(256, 256, |x, _| Rgb([x as u8, x as u8, x as u8]))
}

/// Acceptance 4, orientation, by the crop formula of the Design notes with R(angle) the rotation
/// [[cos, −sin], [sin, cos]]. Box (108, 108, 40, 40): centre (128, 128), side 60, sampled to
/// 64 × 64, so d = ((2u − 63)/128, (2v − 63)/128) and d · 60 = (2u − 63) · 0.46875.
///
/// - Level eyes (angle 0): x = 127.5 + (2u − 63) · 0.46875, so on the ramp (value = x, which
///   bilinear sampling reproduces exactly) crop pixel (u, v) = round(x): it rises left to right
///   and is the same down every column.
/// - Left eye straight below the right eye (angle 90°): x = 127.5 − (2v − 63) · 0.46875, so the
///   value depends on v only and falls from top to bottom, as acceptance 4 and the Design notes
///   ("Crop rotation") state, so the face comes out upright: with the left eye below the right
///   one the top of the head points to +x, where the ramp is highest, and the top of an upright
///   crop is the top of the head (the next test checks the eyes themselves).
///
/// No sample falls on a rounding tie: (2u − 63) · 15/32 has an odd numerator over 32, so x is
/// never a whole number plus one half. ±1 is allowed for the rounding of the bilinear weights.
#[test]
fn acceptance_04_a_level_crop_follows_the_preview_and_a_turned_crop_turns_with_the_eyes() {
    let preview = ramp_preview();
    let level = faces::crop_geometry(&bx(108.0, 108.0, 40.0, 40.0, 0.9));
    assert_geometry(&level, (128.0, 128.0, 60.0, 0.0), "level");
    let turned = faces::crop_geometry(&face_with_eyes(
        108.0,
        108.0,
        40.0,
        40.0,
        (128.0, 118.0),
        (128.0, 138.0),
    ));
    assert_geometry(&turned, (128.0, 128.0, 60.0, 2.0 * PI_4), "turned");

    let expected = |k: u32| (127.5 + (2.0 * f64::from(k) - 63.0) * 0.46875).round() as i32;
    let expected_turned = |k: u32| (127.5 - (2.0 * f64::from(k) - 63.0) * 0.46875).round() as i32;

    let crop = faces::sample_crop(&preview, &level, 64);
    assert_eq!(crop.dimensions(), (64, 64));
    for v in 0..64 {
        for u in 0..64 {
            let got = i32::from(crop.get_pixel(u, v).0[0]);
            assert!(
                (got - expected(u)).abs() <= 1,
                "level crop ({u}, {v}) = {got}, formula {}",
                expected(u)
            );
            assert_eq!(crop.get_pixel(u, v), crop.get_pixel(u, 0), "column {u}");
        }
    }
    assert!(u16::from(crop.get_pixel(0, 32).0[0]) + 50 < u16::from(crop.get_pixel(63, 32).0[0]));
    for u in 1..64 {
        assert!(crop.get_pixel(u, 10).0[0] >= crop.get_pixel(u - 1, 10).0[0]);
    }

    let crop = faces::sample_crop(&preview, &turned, 64);
    for v in 0..64 {
        for u in 0..64 {
            let got = i32::from(crop.get_pixel(u, v).0[0]);
            assert!(
                (got - expected_turned(v)).abs() <= 1,
                "turned crop ({u}, {v}) = {got}, formula {}",
                expected_turned(v)
            );
        }
    }
    assert!(u16::from(crop.get_pixel(32, 0).0[0]) > u16::from(crop.get_pixel(32, 63).0[0]) + 50);
    for v in 1..64 {
        assert!(crop.get_pixel(10, v).0[0] <= crop.get_pixel(10, v - 1).0[0]);
    }
}

/// Scope 6, "turned so the eye line is level": on a black preview, a red disc (radius 2.5) at the
/// right eye and a green one at the left eye of a face turned by θ about (128, 128) (eyes at
/// (128, 128) + R(θ) · (∓10, −8)), cropped from the box (108, 108, 40, 40) to 64 × 64. By the
/// formula the crop pixel that samples an eye is ((d + 0.5) · 64 − 0.5) with d = (∓10, −8) / 60
/// whatever θ: the right eye at (20.83, 22.97), the left at (42.17, 22.97), level, the right eye
/// on the crop's left as in an upright face.
#[test]
fn crops_put_the_eyes_level_with_the_right_eye_on_the_left() {
    for degrees in [0.0f64, 30.0, 90.0, 180.0, -45.0, -120.0] {
        let theta = degrees.to_radians();
        let turn = |(x, y): (f64, f64)| {
            (
                128.0 + theta.cos() * x - theta.sin() * y,
                128.0 + theta.sin() * x + theta.cos() * y,
            )
        };
        let right = turn((-10.0, -8.0));
        let left = turn((10.0, -8.0));
        let preview = RgbImage::from_fn(256, 256, |i, j| {
            let centre = (f64::from(i) + 0.5, f64::from(j) + 0.5);
            let near = |e: (f64, f64)| (centre.0 - e.0).hypot(centre.1 - e.1) <= 2.5;
            if near(right) {
                Rgb([255, 0, 0])
            } else if near(left) {
                Rgb([0, 255, 0])
            } else {
                Rgb([0, 0, 0])
            }
        });
        let g = faces::crop_geometry(&face_with_eyes(108.0, 108.0, 40.0, 40.0, right, left));
        let angle_error = (g.angle - theta).rem_euclid(std::f64::consts::TAU);
        assert!(
            angle_error < 1e-9 || std::f64::consts::TAU - angle_error < 1e-9,
            "{degrees}°: angle {}",
            g.angle
        );
        let crop = faces::sample_crop(&preview, &g, 64);
        let centroid = |pick: fn([u8; 3]) -> bool| {
            let (mut n, mut su, mut sv) = (0.0, 0.0, 0.0);
            for (u, v, p) in crop.enumerate_pixels() {
                if pick(p.0) {
                    n += 1.0;
                    su += f64::from(u);
                    sv += f64::from(v);
                }
            }
            assert!(n > 0.0, "{degrees}°: an eye is missing from the crop");
            (su / n, sv / n)
        };
        let red = centroid(|p| p[0] > 100 && p[1] < 80);
        let green = centroid(|p| p[1] > 100 && p[0] < 80);
        let what = format!("{degrees}°: right eye at {red:?}, left eye at {green:?}");
        assert_close(red.0, 20.0 + 5.0 / 6.0, 1.0, &what);
        assert_close(red.1, 22.0 + 29.0 / 30.0, 1.0, &what);
        assert_close(green.0, 42.0 + 1.0 / 6.0, 1.0, &what);
        assert_close(green.1, 22.0 + 29.0 / 30.0, 1.0, &what);
    }
}

/// Acceptance 5 (geometry): a 40 px box gives a square of 60 (< 64, too small); a 44 px box gives
/// 66 (not); the longer side counts; the threshold is a side under 64.
#[test]
fn acceptance_05_a_40_px_box_is_too_small_and_a_44_px_box_is_not() {
    let small = faces::crop_geometry(&bx(10.0, 10.0, 40.0, 40.0, 0.9));
    assert_close(small.side, 60.0, 1e-9, "40 px box");
    assert!(faces::is_too_small(&small));
    let large = faces::crop_geometry(&bx(10.0, 10.0, 44.0, 44.0, 0.9));
    assert_close(large.side, 66.0, 1e-9, "44 px box");
    assert!(!faces::is_too_small(&large));
    let narrow = faces::crop_geometry(&bx(10.0, 10.0, 30.0, 44.0, 0.9));
    assert!(!faces::is_too_small(&narrow), "the longer side counts");
    let at = |side: f64| CropGeometry {
        cx: 100.0,
        cy: 100.0,
        side,
        angle: 0.0,
    };
    assert!(faces::is_too_small(&at(63.9)));
    assert!(!faces::is_too_small(&at(64.0)));
}

// ---------------------------------------------------------------------------------------------
// Interfaces, acceptance 17 (registry) and the Messages list
// ---------------------------------------------------------------------------------------------

/// Interfaces: the schema names, the serde names of `Task`, `Group` and `EyeState`, and the
/// runtime library's file name on this platform.
#[test]
fn interfaces_schema_names_serde_names_and_runtime_library_name() {
    assert_eq!(MODELS_SCHEMA, "keepers.models/1");
    assert_eq!(FACES_SCHEMA, "keepers.faces/1");
    assert_eq!(serde_name(&Task::FaceDetection), "face_detection");
    assert_eq!(serde_name(&Task::FaceLandmarks), "face_landmarks");
    assert_eq!(serde_name(&Task::ImageEmbedding), "image_embedding");
    assert_eq!(serde_name(&Group::Faces), "faces");
    assert_eq!(serde_name(&Group::Similarity), "similarity");
    assert_eq!(serde_name(&EyeState::Open), "open");
    assert_eq!(serde_name(&EyeState::Closed), "closed");
    assert_eq!(serde_name(&EyeState::Uncertain), "uncertain");
    assert_eq!(serde_name(&EyeState::TooSmall), "too_small");
    let library = if cfg!(windows) {
        "onnxruntime.dll"
    } else if cfg!(target_os = "macos") {
        "libonnxruntime.dylib"
    } else {
        "libonnxruntime.so"
    };
    assert_eq!(models::runtime_library_name(), library);
}

/// One model row of the Design notes ("Registry rows"); the URL is checked by its path, after
/// the host.
struct ModelRow {
    id: &'static str,
    task: &'static str,
    file: &'static str,
    url_path: &'static str,
    sha256: &'static str,
    size_bytes: u64,
    licence: &'static str,
    source: &'static str,
    group: &'static str,
    input: (&'static str, &'static str, bool),
}

const MODEL_ROWS: [ModelRow; 3] = [
    ModelRow {
        id: "yunet-2026may",
        task: "face_detection",
        file: "face_detection_yunet_2026may.onnx",
        url_path: "/opencv/opencv_zoo/raw/26cc381e4d2594bb9f47a26eb8fd96c94a13660d/models/\
                   face_detection_yunet/face_detection_yunet_2026may.onnx",
        sha256: "ebafce4e3c118d6554634be5c27ab333b4c047a9a8c3faf1d7cf93101c22f0f0",
        size_bytes: 229_738,
        licence: "MIT",
        source: "OpenCV Zoo, YuNet 2026may (dynamic input shape)",
        group: "faces",
        input: ("NCHW", "BGR", true),
    },
    ModelRow {
        id: "facemesh-v2",
        task: "face_landmarks",
        file: "face_landmarks.onnx",
        url_path: "/fernandotonon/QtMeshEditor-facemesh-onnx/resolve/\
                   32714088ed9830a98df6ee653ad406a3b83ef014/face_landmarks.onnx",
        sha256: "d16e5a55e6a480284d468ee32469692464049518c311662ab3956681de31e3e9",
        size_bytes: 4_920_979,
        licence: "Apache-2.0",
        source: "MediaPipe Face Mesh V2 (Face Landmarker), ONNX conversion by QtMeshEditor",
        group: "faces",
        input: ("NHWC", "RGB", false),
    },
    ModelRow {
        id: "clip-vit-b32",
        task: "image_embedding",
        file: "model.onnx",
        url_path: "/Qdrant/clip-ViT-B-32-vision/resolve/e0c24ed0fa57fa3e4f97f30de74c51d944036ace/\
                   model.onnx",
        sha256: "c68d3d9a200ddd2a8c8a5510b576d4c94d1ae383bf8b36dd8c084f94e1fb4d63",
        size_bytes: 351_686_194,
        licence: "MIT",
        source: "OpenAI CLIP ViT-B/32 image encoder, ONNX export by Qdrant",
        group: "similarity",
        input: ("NCHW", "RGB", false),
    },
];

/// The runtime rows: platform, URL path, SHA-256, size, member, file.
const RUNTIME_ROWS: [(&str, &str, &str, u64, &str, &str); 2] = [
    (
        "windows-x86_64",
        "/packages/a9/3e/27039badc39a1b01628b6b40b1ff1bf4a886e6dfb2f311c483606b7c86f7/\
         onnxruntime-1.32.0-cp312-cp312-win_amd64.whl",
        "efe7456952c243a05a53d5b8732953625144642c2f3989094277f6217f0c0c40",
        16_698_767,
        "onnxruntime/capi/onnxruntime.dll",
        "onnxruntime.dll",
    ),
    (
        "linux-x86_64",
        "/packages/a3/81/55845186c20cba59f614991f4065dea148e48eeb9749893768c85ce64327/\
         onnxruntime-1.32.0-cp312-cp312-manylinux_2_28_x86_64.whl",
        "99e1074c4b2197accd5073052a465361be17b89c093b8ffb6e6bd8f986c52df8",
        27_780_211,
        "onnxruntime/capi/libonnxruntime.so.1.32.0",
        "libonnxruntime.so",
    ),
];

const RUNTIME_SOURCE: &str =
    "ONNX Runtime 1.32.0 (Microsoft), the C API library inside the PyPI wheel";

fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The URL's path: everything from the first `/` after `https://`.
fn url_path(url: &str) -> &str {
    let rest = url.strip_prefix("https://").unwrap_or("");
    rest.find('/').map_or("", |i| &rest[i..])
}

fn serde_name<T: serde::Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(name)) => name,
        other => panic!("not a string name: {other:?}"),
    }
}

/// Acceptance 17: the compiled-in registry parses and holds exactly the rows of the Design notes
/// (three models, two runtimes, every field); every `sha256` is 64 lowercase hex digits and every
/// URL is https; `models.toml` in the crate parses to the same rows.
#[test]
fn acceptance_17_the_compiled_in_registry_has_the_rows_of_the_design_notes() {
    let registry = Registry::builtin();
    assert_eq!(registry.models.len(), MODEL_ROWS.len());
    for (entry, row) in registry.models.iter().zip(MODEL_ROWS.iter()) {
        assert_eq!(entry.id, row.id);
        assert_eq!(serde_name(&entry.task), row.task, "{}", row.id);
        assert_eq!(entry.file, row.file, "{}", row.id);
        assert!(
            entry.url.starts_with("https://"),
            "{}: {}",
            row.id,
            entry.url
        );
        assert_eq!(url_path(&entry.url), row.url_path, "{}", row.id);
        assert_eq!(entry.sha256, row.sha256, "{}", row.id);
        assert_eq!(entry.size_bytes, row.size_bytes, "{}", row.id);
        assert_eq!(entry.licence, row.licence, "{}", row.id);
        assert_eq!(entry.source, row.source, "{}", row.id);
        assert_eq!(serde_name(&entry.group), row.group, "{}", row.id);
        assert_eq!(
            (
                entry.input.layout.as_str(),
                entry.input.colour.as_str(),
                entry.input.dynamic
            ),
            row.input,
            "{}",
            row.id
        );
    }
    assert_eq!(registry.runtimes.len(), RUNTIME_ROWS.len());
    for (runtime, row) in registry.runtimes.iter().zip(RUNTIME_ROWS.iter()) {
        let (platform, path, sha256, size, member, file) = *row;
        assert_eq!(runtime.platform, platform);
        assert!(
            runtime.url.starts_with("https://"),
            "{platform}: {}",
            runtime.url
        );
        assert_eq!(url_path(&runtime.url), path, "{platform}");
        assert_eq!(runtime.sha256, sha256, "{platform}");
        assert_eq!(runtime.size_bytes, size, "{platform}");
        assert_eq!(runtime.member, member, "{platform}");
        assert_eq!(runtime.file, file, "{platform}");
        assert_eq!(runtime.licence, "MIT", "{platform}");
        assert_eq!(runtime.source, RUNTIME_SOURCE, "{platform}");
    }
    let hashes = registry
        .models
        .iter()
        .map(|m| m.sha256.as_str())
        .chain(registry.runtimes.iter().map(|r| r.sha256.as_str()));
    for hash in hashes {
        assert!(is_sha256_hex(hash), "{hash} is not 64 lowercase hex digits");
    }

    let file = faces_models::repository_root()
        .join("crates")
        .join("keepers-core")
        .join("registry")
        .join("models.toml");
    let text = fs::read_to_string(&file).expect("crates/keepers-core/registry/models.toml reads");
    let parsed = match Registry::parse(&text) {
        Ok(parsed) => parsed,
        Err(_) => panic!("registry/models.toml does not parse"),
    };
    let ids = |r: &Registry| -> Vec<(String, String)> {
        r.models
            .iter()
            .map(|m| (m.id.clone(), m.sha256.clone()))
            .collect()
    };
    assert_eq!(ids(&parsed), ids(&registry));
    assert_eq!(parsed.runtimes.len(), registry.runtimes.len());
}

/// Interfaces: `entry` finds a row by id; `group` gives the rows of a group in registry order,
/// `Group::All` every row.
#[test]
fn registry_entry_and_group() {
    let registry = Registry::builtin();
    let found = registry.entry("facemesh-v2").expect("facemesh-v2 is a row");
    assert_eq!(found.file, "face_landmarks.onnx");
    assert!(registry.entry("no-such-model").is_none());
    let ids = |group: Group| -> Vec<String> {
        registry.group(group).iter().map(|m| m.id.clone()).collect()
    };
    assert_eq!(ids(Group::Faces), ["yunet-2026may", "facemesh-v2"]);
    assert_eq!(ids(Group::Similarity), ["clip-vit-b32"]);
    assert_eq!(
        ids(Group::All),
        ["yunet-2026may", "facemesh-v2", "clip-vit-b32"]
    );
}

/// A one-row registry text (no real URL is needed to parse it).
fn registry_text(schema: u32) -> String {
    format!(
        "schema = {schema}\n\n[[model]]\nid = \"fake-detector\"\ntask = \"face_detection\"\n\
         file = \"fake-detector.onnx\"\nurl = \"https://127.0.0.1/fake-detector.onnx\"\n\
         sha256 = \"{}\"\nsize_bytes = 3\nlicence = \"MIT\"\nsource = \"made in testing\"\n\
         group = \"faces\"\n[model.input]\nlayout = \"NCHW\"\ncolour = \"BGR\"\ndynamic = true\n",
        sha256_hex(b"abc")
    )
}

/// Acceptance 17: `Registry::parse` reads schema 1 and refuses schema 2.
#[test]
fn acceptance_17_registry_parse_refuses_schema_2() {
    let one = match Registry::parse(&registry_text(1)) {
        Ok(registry) => registry,
        Err(_) => panic!("a schema 1 registry parses"),
    };
    assert_eq!(one.models.len(), 1);
    assert_eq!(one.models[0].id, "fake-detector");
    // SHA-256("abc"), FIPS 180-4 appendix B.1.
    assert_eq!(
        one.models[0].sha256,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert!(one.runtimes.is_empty());
    assert!(Registry::parse(&registry_text(2)).is_err());
}

/// The Messages list: every `ModelError` prints its message.
#[test]
fn messages_of_every_model_error() {
    let id = || "yunet-2026may".to_string();
    assert_eq!(
        ModelError::ChecksumMismatch { id: id() }.to_string(),
        "The download of yunet-2026may did not match its checksum and was deleted. Try again."
    );
    assert_eq!(
        ModelError::Damaged { id: id() }.to_string(),
        "Model yunet-2026may is damaged (checksum mismatch). Download it again in Settings > Models."
    );
    assert_eq!(
        ModelError::Offline.to_string(),
        "Could not download models: no connection."
    );
    assert_eq!(
        ModelError::Http {
            id: id(),
            code: 503
        }
        .to_string(),
        "Could not download yunet-2026may: the server answered 503."
    );
    assert_eq!(
        ModelError::Cancelled.to_string(),
        "The download was cancelled."
    );
    let io = ModelError::Io(std::io::Error::other("the disk is full")).to_string();
    assert!(!io.is_empty());
}

// ---------------------------------------------------------------------------------------------
// A registry built in testing; acceptance 10 and 18 (availability); the verification record
// ---------------------------------------------------------------------------------------------

/// A model row for bytes made in testing: its SHA-256 and size are those of `bytes`.
fn fake_entry(id: &str, task: Task, group: Group, bytes: &[u8], url: &str) -> ModelEntry {
    ModelEntry {
        id: id.to_string(),
        task,
        file: format!("{id}.onnx"),
        url: url.to_string(),
        sha256: sha256_hex(bytes),
        size_bytes: bytes.len() as u64,
        licence: "MIT".to_string(),
        source: "bytes made in testing".to_string(),
        group,
        input: ModelInput {
            layout: "NCHW".to_string(),
            colour: "BGR".to_string(),
            dynamic: true,
        },
    }
}

fn detector_bytes() -> Vec<u8> {
    seeded_bytes(4096, 1)
}

fn landmarks_bytes() -> Vec<u8> {
    seeded_bytes(6000, 2)
}

/// Two faces rows (a detector and a landmark model) and a similarity row; their URLs are never
/// fetched.
fn fake_registry() -> Registry {
    Registry {
        models: vec![
            fake_entry(
                "fake-detector",
                Task::FaceDetection,
                Group::Faces,
                &detector_bytes(),
                "http://127.0.0.1:9/fake-detector.onnx",
            ),
            fake_entry(
                "fake-landmarks",
                Task::FaceLandmarks,
                Group::Faces,
                &landmarks_bytes(),
                "http://127.0.0.1:9/fake-landmarks.onnx",
            ),
            fake_entry(
                "fake-embedding",
                Task::ImageEmbedding,
                Group::Similarity,
                &seeded_bytes(5000, 3),
                "http://127.0.0.1:9/fake-embedding.onnx",
            ),
        ],
        runtimes: Vec::new(),
    }
}

/// `<dir>/<id>/<file>`.
fn model_file(dir: &Path, entry: &ModelEntry) -> PathBuf {
    dir.join(&entry.id).join(&entry.file)
}

fn record_path(dir: &Path, entry: &ModelEntry) -> PathBuf {
    dir.join(&entry.id).join("verified.json")
}

/// Writes `bytes` where a model row's file is installed.
fn put_model(dir: &Path, entry: &ModelEntry, bytes: &[u8]) {
    let path = model_file(dir, entry);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
}

/// Installs both faces models of `registry` (the rows of [`fake_registry`]) intact.
fn put_face_models(dir: &Path, registry: &Registry) {
    put_model(dir, &registry.models[0], &detector_bytes());
    put_model(dir, &registry.models[1], &landmarks_bytes());
}

/// The modification time as `FileMeta::mtime_ns` defines it: nanoseconds since the Unix epoch.
fn mtime_ns(path: &Path) -> i64 {
    FsReader.metadata(path).unwrap().mtime_ns
}

/// Moves a file's modification time 10 s later, leaving its bytes alone.
fn touch_later(path: &Path) {
    let later = fs::metadata(path).unwrap().modified().unwrap() + Duration::from_secs(10);
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(later).unwrap();
}

/// Writes a verification record `{"sha256","size_bytes","mtime_ns"}`.
fn write_record(dir: &Path, entry: &ModelEntry, sha256: &str, size_bytes: u64, mtime: i64) {
    let record = json!({"sha256": sha256, "size_bytes": size_bytes, "mtime_ns": mtime});
    fs::write(record_path(dir, entry), record.to_string()).unwrap();
}

fn availability_of(registry: Registry, dir: &Path, runtime: &[PathBuf]) -> String {
    availability_name(&Models::open_with(registry, dir, runtime).faces_availability())
}

/// Design notes "Faces pipeline", availability in order: no faces model installed (an absent or
/// an empty folder, with the registry built here or the built-in one) is `ModelsMissing`; so is
/// one faces model installed and the other missing, even when the installed one is damaged.
#[test]
fn availability_is_models_missing_until_every_face_model_is_installed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    assert_eq!(availability_of(fake_registry(), &dir, &[]), "ModelsMissing");
    assert_eq!(
        availability_name(&Models::open(&dir, &[]).faces_availability()),
        "ModelsMissing"
    );
    fs::create_dir_all(&dir).unwrap();
    assert_eq!(availability_of(fake_registry(), &dir, &[]), "ModelsMissing");
    assert_eq!(
        availability_name(&Models::open(&dir, &[]).faces_availability()),
        "ModelsMissing"
    );
    let registry = fake_registry();
    put_model(&dir, &registry.models[0], &seeded_bytes(4096, 99));
    assert_eq!(availability_of(registry, &dir, &[]), "ModelsMissing");
}

/// Only the faces group counts: both face models intact and the similarity model absent go on
/// to the runtime check.
#[test]
fn availability_ignores_the_similarity_group() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let registry = fake_registry();
    put_face_models(&dir, &registry);
    assert_eq!(availability_of(registry, &dir, &[]), "RuntimeMissing");
}

/// Acceptance 10: a copy of a model file with one byte flipped fails `verify` and
/// `faces_availability` with the `Damaged` message (before the runtime is looked at), and is
/// left as it is; the intact file verifies.
#[test]
fn acceptance_10_a_flipped_byte_fails_verify_and_availability_with_the_damaged_message() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let registry = fake_registry();
    put_model(&dir, &registry.models[0], &detector_bytes());
    let mut flipped = landmarks_bytes();
    flipped[1234] ^= 0x01;
    put_model(&dir, &registry.models[1], &flipped);
    let message = "Model fake-landmarks is damaged (checksum mismatch). Download it again in Settings > Models.";

    assert!(models::verify(&registry.models[0], &dir).is_ok());
    match models::verify(&registry.models[1], &dir) {
        Err(e @ ModelError::Damaged { .. }) => assert_eq!(e.to_string(), message),
        Err(other) => panic!("expected Damaged, got: {other}"),
        Ok(()) => panic!("verify accepted a file with a flipped byte"),
    }
    let loaded = Models::open_with(registry, &dir, &[]);
    match loaded.faces_availability() {
        FacesAvailability::ModelDamaged { id } => {
            assert_eq!(id, "fake-landmarks");
            assert_eq!(ModelError::Damaged { id }.to_string(), message);
        }
        other => panic!("expected ModelDamaged, got {}", availability_name(&other)),
    }
    let registry = fake_registry();
    assert_eq!(
        fs::read(model_file(&dir, &registry.models[1])).unwrap(),
        flipped
    );
    assert!(models::verify(&registry.models[1], &dir).is_err());
}

/// Acceptance 18: both face models installed and intact (the registry built here) and no
/// runtime candidate give `RuntimeMissing`; so do candidates that do not exist.
#[test]
fn acceptance_18_runtime_missing_with_the_models_present_and_no_runtime() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let registry = fake_registry();
    put_face_models(&dir, &registry);
    assert_eq!(availability_of(registry, &dir, &[]), "RuntimeMissing");
    let absent = [
        dir.join("onnxruntime").join(models::runtime_library_name()),
        tmp.path()
            .join("nowhere")
            .join(models::runtime_library_name()),
    ];
    assert_eq!(
        availability_of(fake_registry(), &dir, &absent),
        "RuntimeMissing"
    );
}

/// Design notes "Downloads and verification": `status` never hashes. `installed` is the file's
/// existence; `verified` holds when the record exists, equals the registry's SHA-256 and size,
/// and the file's current size and mtime equal the record's. Bytes that do not match the
/// registry but carry such a record are reported verified; `verify` always re-hashes them.
#[test]
fn status_reads_installed_and_verified_from_the_file_and_the_record_without_hashing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let registry = fake_registry();
    let rows = models::status(&registry, &dir);
    assert_eq!(rows.len(), registry.models.len());
    for (row, entry) in rows.iter().zip(&registry.models) {
        assert_eq!(row.id, entry.id);
        assert_eq!(serde_name(&row.task), serde_name(&entry.task));
        assert_eq!(serde_name(&row.group), serde_name(&entry.group));
        assert_eq!(row.size_bytes, entry.size_bytes);
        assert_eq!(row.licence, entry.licence);
        assert!(!row.installed && !row.verified, "{}", row.id);
    }
    let flags = |registry: &Registry| -> Vec<(bool, bool)> {
        models::status(registry, &dir)
            .iter()
            .map(|s| (s.installed, s.verified))
            .collect()
    };

    let entry = &registry.models[0];
    let wrong = seeded_bytes(detector_bytes().len(), 77);
    put_model(&dir, entry, &wrong);
    let file = model_file(&dir, entry);
    assert_eq!(
        flags(&registry)[0],
        (true, false),
        "a file without a record"
    );
    assert!(!record_path(&dir, entry).exists(), "status wrote a record");

    let size = entry.size_bytes;
    write_record(&dir, entry, &entry.sha256, size, mtime_ns(&file));
    assert_eq!(flags(&registry)[0], (true, true), "a current record");
    assert_eq!(flags(&registry)[1], (false, false));
    match models::verify(entry, &dir) {
        Err(ModelError::Damaged { id }) => assert_eq!(id, "fake-detector"),
        Err(other) => panic!("expected Damaged, got: {other}"),
        Ok(()) => panic!("verify trusted the record instead of hashing"),
    }

    write_record(
        &dir,
        entry,
        &entry.sha256,
        size,
        mtime_ns(&file) + 1_000_000_000,
    );
    assert_eq!(flags(&registry)[0], (true, false), "another mtime");
    write_record(&dir, entry, &sha256_hex(b"other"), size, mtime_ns(&file));
    assert_eq!(flags(&registry)[0], (true, false), "another SHA-256");
    write_record(&dir, entry, &entry.sha256, size + 1, mtime_ns(&file));
    assert_eq!(flags(&registry)[0], (true, false), "another size");
}

/// Scope 4: a model file is re-hashed when its size or mtime changed since its last
/// verification. Face models whose bytes differ from the registry but whose records are current
/// are trusted (the next check is the runtime); once one file's mtime moves, it is hashed again
/// and found damaged.
#[test]
fn availability_trusts_a_current_record_and_rehashes_a_file_whose_mtime_moved() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let registry = fake_registry();
    for (i, seed) in [(0usize, 41u64), (1, 42)] {
        let entry = &registry.models[i];
        put_model(&dir, entry, &seeded_bytes(entry.size_bytes as usize, seed));
        let file = model_file(&dir, entry);
        write_record(
            &dir,
            entry,
            &entry.sha256,
            entry.size_bytes,
            mtime_ns(&file),
        );
    }
    let landmarks = model_file(&dir, &registry.models[1]);
    assert_eq!(availability_of(registry, &dir, &[]), "RuntimeMissing");
    touch_later(&landmarks);
    assert_eq!(
        availability_of(fake_registry(), &dir, &[]),
        "ModelDamaged { id: fake-landmarks }"
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 9 and 15: downloads from a fake server on 127.0.0.1
// ---------------------------------------------------------------------------------------------

const MIB: usize = 1 << 20;
/// 2.5 MiB and 123 bytes: a download crosses two 1 MiB marks and does not end on one.
const BODY_LEN: usize = 2 * MIB + MIB / 2 + 123;
const DOWNLOAD_PATH: &str = "/fake-detector.onnx";

fn body() -> Vec<u8> {
    seeded_bytes(BODY_LEN, 9)
}

/// The row of a model whose bytes are [`body`], served at `url`.
fn download_entry(url: &str) -> ModelEntry {
    fake_entry(
        "fake-detector",
        Task::FaceDetection,
        Group::Faces,
        &body(),
        url,
    )
}

fn part_path(dir: &Path, entry: &ModelEntry) -> PathBuf {
    dir.join(&entry.id).join(format!("{}.part", entry.file))
}

/// The real client, behind the guard that refuses every host but 127.0.0.1 and localhost.
fn local_client() -> LocalOnly<UreqHttp> {
    LocalOnly(UreqHttp::new())
}

fn fetch(entry: &ModelEntry, dir: &Path, client: &dyn HttpGet) -> Result<PathBuf, ModelError> {
    models::download(entry, dir, client, &NoProgress, &CancelToken::new())
}

fn fetched(entry: &ModelEntry, dir: &Path, client: &dyn HttpGet) -> PathBuf {
    fetch(entry, dir, client).unwrap_or_else(|e| panic!("the download failed: {e}"))
}

/// A request for [`DOWNLOAD_PATH`] with this `Range` header.
fn request(range: Option<String>) -> Seen {
    Seen {
        path: DOWNLOAD_PATH.to_string(),
        range,
    }
}

/// Whether the file holds exactly [`body`] (without printing megabytes on failure).
fn holds_body(path: &Path) -> bool {
    fs::read(path).is_ok_and(|bytes| bytes == body())
}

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
    /// The `progress` events as (stage, done, total).
    fn progress(&self) -> Vec<(String, u64, u64)> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                ProgressEvent::Progress { stage, done, total } => {
                    Some((stage.clone(), *done, *total))
                }
                _ => None,
            })
            .collect()
    }
}

/// Acceptance 9: the right bytes install at `<dir>/<id>/<file>` with no part file left, verify,
/// and write the record `{"sha256","size_bytes","mtime_ns"}` of the installed file; one request,
/// without a Range header; `status` reports the model installed and verified. Progress (Design
/// notes): stage `download`, done and total in bytes, one event per 1 MiB written and one at the
/// end, so 2.5 MiB give two events on the way (in [1, 2) MiB and [2, 2.5) MiB) and one at done =
/// total.
#[test]
fn acceptance_09_the_right_bytes_install_verify_and_write_the_record() {
    let server = FakeServer::tiny(body(), vec![Answer::Full]);
    let entry = download_entry(&server.url(DOWNLOAD_PATH));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let events = Events::default();
    let path = models::download(&entry, &dir, &local_client(), &events, &CancelToken::new())
        .unwrap_or_else(|e| panic!("the download failed: {e}"));
    assert_eq!(path, model_file(&dir, &entry));
    assert!(
        holds_body(&path),
        "the installed bytes differ from the served ones"
    );
    assert!(!part_path(&dir, &entry).exists(), "the part file is left");
    assert_eq!(server.seen(), vec![request(None)]);

    let text = fs::read_to_string(record_path(&dir, &entry)).expect("the record is written");
    let record: Value = serde_json::from_str(&text).expect("the record is JSON");
    let keys: BTreeSet<&str> = record
        .as_object()
        .expect("the record is an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, BTreeSet::from(["mtime_ns", "sha256", "size_bytes"]));
    assert_eq!(record["sha256"], json!(sha256_hex(&body())));
    assert_eq!(record["sha256"], json!(entry.sha256));
    assert_eq!(record["size_bytes"], json!(BODY_LEN));
    assert_eq!(record["mtime_ns"], json!(mtime_ns(&path)));

    assert!(models::verify(&entry, &dir).is_ok());
    let registry = Registry {
        models: vec![download_entry(&server.url(DOWNLOAD_PATH))],
        runtimes: Vec::new(),
    };
    let rows = models::status(&registry, &dir);
    assert!(rows[0].installed && rows[0].verified);

    let total = BODY_LEN as u64;
    let progress = events.progress();
    assert!(
        progress
            .iter()
            .all(|(stage, _, t)| stage == "download" && *t == total),
        "{progress:?}"
    );
    let done: Vec<u64> = progress.iter().map(|p| p.1).collect();
    assert!(done.windows(2).all(|w| w[0] < w[1]), "{done:?}");
    assert_eq!(done.last(), Some(&total), "an event at the end");
    let on_the_way: Vec<u64> = done
        .iter()
        .copied()
        .filter(|&d| d > 0 && d < total)
        .collect();
    let mib = MIB as u64;
    assert_eq!(on_the_way.len(), 2, "one event per MiB: {done:?}");
    assert!((mib..2 * mib).contains(&on_the_way[0]), "{done:?}");
    assert!((2 * mib..total).contains(&on_the_way[1]), "{done:?}");
}

/// Acceptance 9: wrong bytes of the right length give `ChecksumMismatch` with its message and
/// leave no file: no model, no part file, no record.
#[test]
fn acceptance_09_wrong_bytes_give_the_checksum_message_and_leave_no_file() {
    let wrong: Vec<u8> = body().iter().map(|b| !b).collect();
    let server = FakeServer::tiny(body(), vec![Answer::Bytes(wrong)]);
    let entry = download_entry(&server.url(DOWNLOAD_PATH));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    match fetch(&entry, &dir, &local_client()) {
        Err(e @ ModelError::ChecksumMismatch { .. }) => assert_eq!(
            e.to_string(),
            "The download of fake-detector did not match its checksum and was deleted. Try again."
        ),
        Err(other) => panic!("expected ChecksumMismatch, got: {other}"),
        Ok(_) => panic!("wrong bytes were installed"),
    }
    assert!(!model_file(&dir, &entry).exists());
    assert!(!part_path(&dir, &entry).exists());
    assert!(!record_path(&dir, &entry).exists());
    assert_eq!(server.seen(), vec![request(None)]);
}

/// Acceptance 9: a connection dropped at half (the server announces the whole length, sends
/// half and closes) resumes with `Range: bytes=<half>-`, answered 206 with the rest, and the
/// download completes with the right bytes.
#[test]
fn acceptance_09_a_connection_dropped_at_half_resumes_with_a_range_request() {
    let half = BODY_LEN / 2;
    let server = FakeServer::plain(body(), vec![Answer::Cut(half), Answer::Partial]);
    let entry = download_entry(&server.url(DOWNLOAD_PATH));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let path = fetched(&entry, &dir, &local_client());
    assert!(
        holds_body(&path),
        "the resumed file differs from the served bytes"
    );
    assert!(!part_path(&dir, &entry).exists());
    assert_eq!(
        server.seen(),
        vec![request(None), request(Some(format!("bytes={half}-")))]
    );
    assert!(models::verify(&entry, &dir).is_ok());
}

/// Acceptance 9: a refused connection (a port on 127.0.0.1 where nothing listens) is `Offline`,
/// with its message; nothing is installed.
#[test]
fn acceptance_09_a_refused_connection_is_offline() {
    let entry = download_entry(&fake_http::refused_url(DOWNLOAD_PATH));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    match fetch(&entry, &dir, &local_client()) {
        Err(e @ ModelError::Offline) => {
            assert_eq!(e.to_string(), "Could not download models: no connection.")
        }
        Err(other) => panic!("expected Offline, got: {other}"),
        Ok(_) => panic!("a refused connection installed a model"),
    }
    assert!(!model_file(&dir, &entry).exists());
}

/// Acceptance 9: a 404 gives `Http { id, code: 404 }` with its message. Design notes: any status
/// other than 200, 206 and 416 keeps the part file, so a part file of 1000 bytes is asked from
/// 1000 and is still there, unchanged, after the 404.
#[test]
fn acceptance_09_a_404_gives_the_http_message_and_keeps_the_part_file() {
    for part in [None, Some(1000usize)] {
        let server = FakeServer::tiny(body(), vec![Answer::Status(404)]);
        let entry = download_entry(&server.url(DOWNLOAD_PATH));
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("models");
        if let Some(len) = part {
            fs::create_dir_all(dir.join(&entry.id)).unwrap();
            fs::write(part_path(&dir, &entry), &body()[..len]).unwrap();
        }
        match fetch(&entry, &dir, &local_client()) {
            Err(e @ ModelError::Http { .. }) => {
                assert_eq!(
                    e.to_string(),
                    "Could not download fake-detector: the server answered 404."
                );
                if let ModelError::Http { id, code } = e {
                    assert_eq!((id.as_str(), code), ("fake-detector", 404));
                }
            }
            Err(other) => panic!("expected Http, got: {other}"),
            Ok(_) => panic!("a 404 installed a model"),
        }
        assert!(!model_file(&dir, &entry).exists());
        let range = part.map(|len| format!("bytes={len}-"));
        assert_eq!(server.seen(), vec![request(range)]);
        if let Some(len) = part {
            let kept = fs::read(part_path(&dir, &entry)).expect("the part file is kept");
            assert!(kept == body()[..len], "the part file changed");
        }
    }
}

/// Acceptance 9: a 200 answer to a Range request restarts the file from zero. A part file of
/// half the length holding other bytes is asked from its length; the server sends the whole body
/// with 200; after that one request the model holds exactly the body (appending would have made
/// it longer and wrong).
#[test]
fn acceptance_09_a_200_answer_to_a_range_request_restarts_from_zero() {
    let half = BODY_LEN / 2;
    let server = FakeServer::tiny(body(), vec![Answer::Full]);
    let entry = download_entry(&server.url(DOWNLOAD_PATH));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    fs::create_dir_all(dir.join(&entry.id)).unwrap();
    fs::write(part_path(&dir, &entry), seeded_bytes(half, 31)).unwrap();
    let path = fetched(&entry, &dir, &local_client());
    assert!(
        holds_body(&path),
        "the restarted file differs from the served bytes"
    );
    assert_eq!(server.seen(), vec![request(Some(format!("bytes={half}-")))]);
}

/// Design notes: with a part file holding the first half, the download asks from its length and
/// a 206 answer is appended.
#[test]
fn a_206_answer_appends_to_the_part_file() {
    let half = BODY_LEN / 2;
    let server = FakeServer::tiny(body(), vec![Answer::Partial]);
    let entry = download_entry(&server.url(DOWNLOAD_PATH));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    fs::create_dir_all(dir.join(&entry.id)).unwrap();
    fs::write(part_path(&dir, &entry), &body()[..half]).unwrap();
    let path = fetched(&entry, &dir, &local_client());
    assert!(
        holds_body(&path),
        "the appended file differs from the served bytes"
    );
    assert_eq!(server.seen(), vec![request(Some(format!("bytes={half}-")))]);
}

/// Design notes: a 416 answer deletes the part file and starts once more from zero.
#[test]
fn a_416_answer_deletes_the_part_file_and_starts_once_more_from_zero() {
    let half = BODY_LEN / 2;
    let server = FakeServer::tiny(body(), vec![Answer::Status(416), Answer::Full]);
    let entry = download_entry(&server.url(DOWNLOAD_PATH));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    fs::create_dir_all(dir.join(&entry.id)).unwrap();
    fs::write(part_path(&dir, &entry), seeded_bytes(half, 32)).unwrap();
    let path = fetched(&entry, &dir, &local_client());
    assert!(
        holds_body(&path),
        "the restarted file differs from the served bytes"
    );
    assert_eq!(
        server.seen(),
        vec![request(Some(format!("bytes={half}-"))), request(None)]
    );
}

/// Design notes: a part file longer than the model is deleted and the download starts again from
/// zero, so the last request carries no Range header and the result is exactly the body.
#[test]
fn a_part_file_longer_than_the_model_is_deleted_and_the_download_starts_from_zero() {
    let server = FakeServer::tiny(body(), vec![Answer::Full, Answer::Full]);
    let entry = download_entry(&server.url(DOWNLOAD_PATH));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    fs::create_dir_all(dir.join(&entry.id)).unwrap();
    fs::write(part_path(&dir, &entry), seeded_bytes(BODY_LEN + 10, 33)).unwrap();
    let path = fetched(&entry, &dir, &local_client());
    assert!(
        holds_body(&path),
        "the restarted file differs from the served bytes"
    );
    let seen = server.seen();
    assert_eq!(seen.last(), Some(&request(None)), "{seen:?}");
}

/// Design notes: a download replaces an older file and its record.
#[test]
fn a_download_replaces_an_older_file_and_its_record() {
    let server = FakeServer::tiny(body(), vec![Answer::Full]);
    let entry = download_entry(&server.url(DOWNLOAD_PATH));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let older = b"an older file".to_vec();
    put_model(&dir, &entry, &older);
    let file = model_file(&dir, &entry);
    write_record(&dir, &entry, &sha256_hex(&older), 13, mtime_ns(&file));
    let path = fetched(&entry, &dir, &local_client());
    assert!(holds_body(&path), "the older file was not replaced");
    let record: Value =
        serde_json::from_str(&fs::read_to_string(record_path(&dir, &entry)).unwrap()).unwrap();
    assert_eq!(record["sha256"], json!(entry.sha256));
    assert_eq!(record["size_bytes"], json!(BODY_LEN));
    assert_eq!(record["mtime_ns"], json!(mtime_ns(&path)));
}

/// Design notes: a body that breaks off mid-way is retried up to 3 more times, each time from
/// the part file's current length. An in-memory client delivering 1000 bytes of a 10,000-byte
/// model per answer is asked from 0, 1000, 2000 and 3000, and the download then fails with an
/// I/O error, installing nothing.
#[test]
fn a_body_that_keeps_breaking_off_is_retried_three_more_times_from_the_part_length() {
    let small = seeded_bytes(10_000, 5);
    let url = "http://127.0.0.1:9/fake-detector.onnx";
    let entry = fake_entry(
        "fake-detector",
        Task::FaceDetection,
        Group::Faces,
        &small,
        url,
    );
    let client = Breaking::new(small, 1000);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    match fetch(&entry, &dir, &client) {
        Err(ModelError::Io(_)) => {}
        Err(other) => panic!("expected an I/O error, got: {other}"),
        Ok(_) => panic!("a body that never completed was installed"),
    }
    assert_eq!(client.offsets(), [0, 1000, 2000, 3000]);
    assert!(!model_file(&dir, &entry).exists());
}

/// Design notes: a body that breaks off once (after 6000 of 10,000 bytes) completes on the
/// retry from 6000.
#[test]
fn a_body_that_breaks_off_once_completes_on_the_retry() {
    let small = seeded_bytes(10_000, 6);
    let url = "http://127.0.0.1:9/fake-detector.onnx";
    let entry = fake_entry(
        "fake-detector",
        Task::FaceDetection,
        Group::Faces,
        &small,
        url,
    );
    let client = Breaking::new(small.clone(), 6000);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let path = fetched(&entry, &dir, &client);
    assert!(
        fs::read(&path).unwrap() == small,
        "the resumed file differs"
    );
    assert_eq!(client.offsets(), [0, 6000]);
    assert!(models::verify(&entry, &dir).is_ok());
}

/// Design notes: `HttpError::Offline` from the client is `ModelError::Offline`.
#[test]
fn an_offline_client_gives_model_error_offline() {
    let url = "http://127.0.0.1:9/fake-detector.onnx";
    let entry = fake_entry(
        "fake-detector",
        Task::FaceDetection,
        Group::Faces,
        &body(),
        url,
    );
    let client = LocalOnly(Calls::default());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    assert!(matches!(
        fetch(&entry, &dir, &client),
        Err(ModelError::Offline)
    ));
    let calls = client.0.seen();
    assert!(!calls.is_empty());
    assert_eq!(calls[0], (url.to_string(), 0));
}

/// Design notes: the cancel token is checked between reads and leaves the part file for a later
/// resume. Cancelling at the first progress event (after 1 MiB) gives `Cancelled` with its
/// message, no model and a part file of at least 1 MiB and less than the whole; the next
/// download asks from the part file's length, gets the rest with 206 and installs the model.
#[test]
fn cancelling_mid_download_keeps_the_part_file_for_a_later_resume() {
    let server = FakeServer::tiny(body(), vec![Answer::Full, Answer::Partial]);
    let entry = download_entry(&server.url(DOWNLOAD_PATH));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let token = CancelToken::new();
    let events = Events {
        events: Mutex::default(),
        cancel_at_first: Some(token.clone()),
    };
    match models::download(&entry, &dir, &local_client(), &events, &token) {
        Err(e @ ModelError::Cancelled) => {
            assert_eq!(e.to_string(), "The download was cancelled.")
        }
        Err(other) => panic!("expected Cancelled, got: {other}"),
        Ok(_) => panic!("a cancelled download installed a model"),
    }
    assert!(!model_file(&dir, &entry).exists());
    let kept = fs::metadata(part_path(&dir, &entry))
        .expect("the part file is kept")
        .len();
    assert!(
        (MIB as u64..BODY_LEN as u64).contains(&kept),
        "part file of {kept} bytes"
    );
    let path = fetched(&entry, &dir, &local_client());
    assert!(
        holds_body(&path),
        "the resumed file differs from the served bytes"
    );
    assert_eq!(
        server.seen(),
        vec![request(None), request(Some(format!("bytes={kept}-")))]
    );
}

/// Acceptance 15: the guard every download test uses lets only 127.0.0.1 and localhost through
/// and fails the test for any other host, user-information and look-alike forms included; every
/// URL of the built-in registry is refused, before the wrapped client sees it.
#[test]
fn acceptance_15_the_guard_lets_only_127_0_0_1_and_localhost_through() {
    for url in [
        "http://127.0.0.1:8080/model.onnx",
        "http://127.0.0.1/x",
        "https://localhost/x",
        "http://LOCALHOST:9/x",
        "http://user@127.0.0.1:1/x?y#z",
    ] {
        assert!(fake_http::is_local(url), "{url}");
    }
    for url in [
        "http://192.0.2.1/x",
        "http://127.0.0.10/x",
        "http://127.0.0.1@192.0.2.1/x",
        "http://127.0.0.1.192.0.2.1/x",
        "http://localhost.192.0.2.1/x",
        "http://[::1]:80/x",
        "127.0.0.1/x",
        "",
    ] {
        assert!(!fake_http::is_local(url), "{url}");
    }
    assert_eq!(
        fake_http::host_of("http://user@127.0.0.1:8080/a?b#c").as_deref(),
        Some("127.0.0.1")
    );
    let registry = Registry::builtin();
    let urls: Vec<&String> = registry
        .models
        .iter()
        .map(|m| &m.url)
        .chain(registry.runtimes.iter().map(|r| &r.url))
        .collect();
    assert_eq!(urls.len(), 5);
    for url in &urls {
        assert!(!fake_http::is_local(url), "{url}");
    }

    let guarded = LocalOnly(Calls::default());
    let refused = panic::catch_unwind(AssertUnwindSafe(|| guarded.get(urls[0], 0)));
    assert!(refused.is_err(), "the guard let a registry URL through");
    assert!(guarded.0.seen().is_empty());
    let passed = guarded.get("http://127.0.0.1:9/x", 7);
    assert!(matches!(passed, Err(HttpError::Offline)));
    assert_eq!(guarded.0.seen(), [("http://127.0.0.1:9/x".to_string(), 7)]);
}

/// Acceptance 15: downloading a built-in registry row through the guarded client fails the test
/// (caught here) before any request is made, and installs nothing.
#[test]
fn acceptance_15_a_registry_download_through_the_guard_fails_before_any_request() {
    let registry = Registry::builtin();
    let entry = registry
        .entry("yunet-2026may")
        .expect("yunet-2026may is a row");
    let client = LocalOnly(Calls::default());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("models");
    let outcome = panic::catch_unwind(AssertUnwindSafe(|| fetch(entry, &dir, &client)));
    assert!(outcome.is_err(), "the guard let a registry URL through");
    assert!(client.0.seen().is_empty());
    assert!(!model_file(&dir, entry).exists());
}

// ---------------------------------------------------------------------------------------------
// Acceptance 13: the cache schema; faces without models; acceptance 16
// ---------------------------------------------------------------------------------------------

/// `PRAGMA table_info(faces)`: (name, declared type) in column order.
fn faces_columns(db: &Path) -> Vec<(String, String)> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut statement = conn.prepare("PRAGMA table_info(faces)").unwrap();
    let columns = statement
        .query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    drop(statement);
    drop(conn);
    columns
}

/// Acceptance 13: the cache is at the current `user_version` (3 from module 03, 4 from module
/// 04, 5 from module 05) and its `faces` table, with the columns of `docs/ARCHITECTURE.md` §4,
/// has no BLOB column and no column named like `embedding` or `vector`. A cache stamped version 2
/// is rebuilt by the next scan with the `faces` table.
#[test]
fn acceptance_13_faces_table_has_no_vector_column_and_the_cache_is_current() {
    assert_eq!(ingest::CACHE_USER_VERSION, 5);
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = scan(&gen_set("basic"), &data);
    let db = db_path(&data, &result);
    assert_eq!(query_i64(&db, "PRAGMA user_version"), 5);
    let columns = faces_columns(&db);
    let names: Vec<&str> = columns.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "frame_id",
            "n",
            "x",
            "y",
            "w",
            "h",
            "det_score",
            "sharpness",
            "ear_left",
            "ear_right",
            "eyes",
            "version"
        ]
    );
    for (name, declared) in &columns {
        let lower = name.to_ascii_lowercase();
        assert!(
            !declared.to_ascii_uppercase().contains("BLOB"),
            "{name} is {declared}"
        );
        assert!(
            !lower.contains("embedding") && !lower.contains("vector"),
            "column {name}"
        );
    }

    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("DROP TABLE faces; PRAGMA user_version = 2;")
        .unwrap();
    drop(conn);
    let again = scan(&gen_set("basic"), &data);
    assert_eq!(again.shoot_id.0, result.shoot_id.0);
    assert_eq!(query_i64(&db, "PRAGMA user_version"), 5);
    assert_eq!(faces_columns(&db).len(), 12, "the faces table is back");
}

/// Design notes "Faces pipeline": with face checks unavailable `faces_shoot` returns every frame
/// unchecked and stores nothing: no `faces` scorer value and no `faces` row.
#[test]
fn faces_without_models_checks_nothing_and_stores_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = scan(&gen_set("basic"), &data);
    let mut cache = open_cache(&data, &result);
    let models = Models::open(&tmp.path().join("models"), &[]);
    assert_eq!(
        availability_name(&models.faces_availability()),
        "ModelsMissing"
    );
    run_faces(&mut cache, &models, "gen/basic");
    let db = db_path(&data, &result);
    assert!(faces_values(&db).is_empty());
    assert_eq!(query_i64(&db, "SELECT count(*) FROM faces"), 0);

    // The same with the face models present (a registry built here) and no runtime.
    let dir = tmp.path().join("fake-models");
    let registry = fake_registry();
    put_face_models(&dir, &registry);
    let models = Models::open_with(registry, &dir, &[]);
    assert_eq!(
        availability_name(&models.faces_availability()),
        "RuntimeMissing"
    );
    run_faces(&mut cache, &models, "gen/basic");
    assert!(faces_values(&db).is_empty());
    assert_eq!(query_i64(&db, "SELECT count(*) FROM faces"), 0);
}

/// Size, modification time and SHA-256 of every file under a folder.
type Snapshot = BTreeMap<PathBuf, (u64, std::time::SystemTime, String)>;

/// Size, modification time and SHA-256 of every file under `dir`.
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
            let hash = sha256_hex(&fs::read(&path).unwrap());
            out.insert(path, (meta.len(), meta.modified().unwrap(), hash));
        }
    }
    out
}

/// Acceptance 16 (the faces step of `originals_untouched.rs`, `docs/TESTING.md` §7): the
/// SHA-256, size and mtime of every original are unchanged, and no file appears beside them,
/// after scanning and running `faces_shoot` on the generated sets basic, exif (every
/// orientation), containers and pairs without models, and, when the models and the runtime are
/// installed, on the same sets and the CC0 set with them (twice, the second run cached).
#[test]
fn acceptance_16_faces_leaves_every_original_untouched() {
    let sets = ["basic", "exif", "containers", "pairs"];
    let roots: Vec<PathBuf> = sets
        .iter()
        .copied()
        .map(gen_set)
        .chain([faces_models::cc0_dir()])
        .collect();
    let before: Vec<Snapshot> = roots.iter().map(PathBuf::as_path).map(snapshot).collect();
    let tmp = tempfile::tempdir().unwrap();
    let missing = Models::open(&tmp.path().join("models"), &[]);
    for (i, root) in roots.iter().take(sets.len()).enumerate() {
        let data = tmp.path().join(format!("without-{i}"));
        let result = scan(root, &data);
        let mut cache = open_cache(&data, &result);
        run_faces(&mut cache, &missing, &root.display().to_string());
    }
    if let Some(installed) = faces_models::installed() {
        let models = ready_models(&installed);
        for (i, root) in roots.iter().enumerate() {
            let data = tmp.path().join(format!("with-{i}"));
            let result = scan(root, &data);
            let mut cache = open_cache(&data, &result);
            run_faces(&mut cache, &models, &root.display().to_string());
            run_faces(&mut cache, &models, &root.display().to_string());
        }
    }
    for (root, seen) in roots.iter().zip(&before) {
        let after = snapshot(root);
        assert_eq!(
            seen.keys().collect::<Vec<_>>(),
            after.keys().collect::<Vec<_>>(),
            "a file appeared or disappeared in {}",
            root.display()
        );
        for (path, value) in seen {
            assert_eq!(&after[path], value, "{} changed", path.display());
        }
    }
}

// ---------------------------------------------------------------------------------------------
// With the face models and the runtime installed: acceptance 5, 6, 7, 8 and storage
// ---------------------------------------------------------------------------------------------

/// Models opened from the installed folder; they must be ready.
fn ready_models(installed: &Installed) -> Models {
    let models = Models::open(&installed.dir, &installed.runtime);
    let availability = models.faces_availability();
    assert!(
        matches!(availability, FacesAvailability::Ready),
        "the installed models are not ready: {}",
        availability_name(&availability)
    );
    models
}

fn analyse(models: &Models, image: &RgbImage, what: &str) -> Vec<Face> {
    match faces::analyse_image(models, image) {
        Ok(found) => found,
        Err(_) => panic!("analyse_image failed on {what}"),
    }
}

fn load_cc0(file: &str) -> RgbImage {
    let path = faces_models::cc0_dir().join(file);
    image::open(&path)
        .unwrap_or_else(|e| panic!("{} decodes: {e}", path.display()))
        .to_rgb8()
}

/// The faces found in one CC0 image, with the image's size.
struct Analysed {
    file: String,
    width: u32,
    height: u32,
    faces: Vec<Face>,
}

static CC0_FACES: OnceLock<Vec<Analysed>> = OnceLock::new();

/// Every CC0 image analysed once per test run.
fn cc0_faces(installed: &Installed) -> &'static [Analysed] {
    CC0_FACES.get_or_init(|| {
        let models = ready_models(installed);
        faces_models::labels()
            .image
            .iter()
            .map(|label| {
                let image = load_cc0(&label.file);
                Analysed {
                    file: label.file.clone(),
                    width: image.width(),
                    height: image.height(),
                    faces: analyse(&models, &image, &label.file),
                }
            })
            .collect()
    })
}

fn faces_of<'a>(analysed: &'a [Analysed], label: &LabelledImage) -> &'a Analysed {
    analysed
        .iter()
        .find(|a| a.file == label.file)
        .expect("every labelled image is analysed")
}

/// Whether a labelled centre lies inside a face's normalised box.
fn contains(face: &Face, centre: [f64; 2]) -> bool {
    let [x, y, w, h] = face.bbox;
    (x..=x + w).contains(&centre[0]) && (y..=y + h).contains(&centre[1])
}

fn box_centre(face: &Face) -> [f64; 2] {
    let [x, y, w, h] = face.bbox;
    [x + w / 2.0, y + h / 2.0]
}

/// The detected face matched to a labelled centre: among the boxes holding the centre, the one
/// whose own centre is nearest.
fn matched(found: &[Face], centre: [f64; 2]) -> Option<&Face> {
    let distance = |f: &Face| {
        let c = box_centre(f);
        (c[0] - centre[0]).hypot(c[1] - centre[1])
    };
    found
        .iter()
        .filter(|f| contains(f, centre))
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
}

/// Acceptance 6 (needs the models and the runtime): for every CC0 image labelled `clear`, the
/// number of faces found equals the labelled count, and every labelled face centre lies inside a
/// detected box (boxes and centres are both fractions of the image's width and height).
#[test]
fn acceptance_06_cc0_face_counts_match_the_labels() {
    let Some(installed) = faces_models::installed() else {
        return;
    };
    let analysed = cc0_faces(&installed);
    let labels = faces_models::labels();
    let mut failures = Vec::new();
    let mut checked = 0;
    for label in labels.image.iter().filter(|l| l.clear) {
        checked += 1;
        let found = &faces_of(analysed, label).faces;
        if found.len() != label.faces {
            failures.push(format!(
                "{}: {} faces found, {} labelled",
                label.file,
                found.len(),
                label.faces
            ));
        }
        for face in &label.face {
            if !found.iter().any(|f| contains(f, face.centre)) {
                failures.push(format!(
                    "{}: no detected box holds the labelled face at {:?}",
                    label.file, face.centre
                ));
            }
        }
    }
    assert!(checked >= 8, "{checked} clear images");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Acceptance 7 (needs the models and the runtime): among the labelled faces whose eyes are
/// `open` or `closed` and whose matched face is judged (`open` or `closed`), at least 90% match
/// the label and at least 5 are judged; a face labelled closed is never reported `open`. A
/// labelled face is matched to the detected box holding its centre (the nearest such box when
/// several do); faces labelled `unsure`, unmatched faces and faces reported `uncertain` or
/// `too_small` are not judged. All images count here, clear or not.
#[test]
fn acceptance_07_cc0_eye_states_agree_with_the_labels() {
    let Some(installed) = faces_models::installed() else {
        return;
    };
    let analysed = cc0_faces(&installed);
    let labels = faces_models::labels();
    let (mut judged, mut agree) = (0usize, 0usize);
    let mut report = Vec::new();
    let mut closed_reported_open = Vec::new();
    for label in &labels.image {
        let found = &faces_of(analysed, label).faces;
        for face in label
            .face
            .iter()
            .filter(|f| f.eyes == "open" || f.eyes == "closed")
        {
            let Some(hit) = matched(found, face.centre) else {
                report.push(format!("{} {:?}: not detected", label.file, face.centre));
                continue;
            };
            let reported = state_name(&hit.eyes);
            let line = format!(
                "{} {:?}: labelled {}, reported {reported} (EAR left {:?}, right {:?})",
                label.file, face.centre, face.eyes, hit.ear_left, hit.ear_right
            );
            if face.eyes == "closed" && reported == "open" {
                closed_reported_open.push(line.clone());
            }
            if reported == "open" || reported == "closed" {
                judged += 1;
                if reported == face.eyes {
                    agree += 1;
                }
            }
            report.push(line);
        }
    }
    let report = report.join("\n");
    assert!(
        closed_reported_open.is_empty(),
        "faces labelled closed reported open:\n{}",
        closed_reported_open.join("\n")
    );
    assert!(judged >= 5, "only {judged} faces judged:\n{report}");
    assert!(
        agree * 10 >= judged * 9,
        "{agree} of {judged} judged faces match their label (at least 90% needed):\n{report}"
    );
}

/// Acceptance 8 (needs the models and the runtime): `always-smile.jpg` blurred in memory with a
/// Gaussian of σ 3 (`image::imageops::blur`) has a lower face sharpness than the original, for
/// every face detected in the original (found again in the blurred image by the box holding its
/// centre).
#[test]
fn acceptance_08_blurring_lowers_face_sharpness() {
    let Some(installed) = faces_models::installed() else {
        return;
    };
    let models = ready_models(&installed);
    let original = load_cc0("always-smile.jpg");
    let blurred = imageops::blur(&original, 3.0);
    let sharp = analyse(&models, &original, "always-smile.jpg");
    let soft = analyse(&models, &blurred, "always-smile.jpg blurred");
    assert!(!sharp.is_empty(), "no face found in always-smile.jpg");
    for face in &sharp {
        let centre = box_centre(face);
        let Some(again) = matched(&soft, centre) else {
            panic!("the face at {centre:?} is not found after blurring");
        };
        let (Some(before), Some(after)) = (face.sharpness, again.sharpness) else {
            panic!(
                "the face at {centre:?} has sharpness {:?} before and {:?} after blurring",
                face.sharpness, again.sharpness
            );
        };
        assert!(
            after < before,
            "the face at {centre:?}: sharpness {after} after blurring, {before} before"
        );
    }
}

/// Checks Scope 6 on one reported face of an image `width` × `height`: the square is 1.5 × the
/// box's longer side in image pixels; under 64 is `too_small`, with no ratios and no sharpness;
/// otherwise there is a sharpness, and ratios when the face is judged. Faces whose square is
/// within 1 px of 64, or whose box touches an edge (where the normalised box is clamped), are
/// not held to the size rule.
fn check_size_rule(face: &Face, width: u32, height: u32, what: &str, failures: &mut Vec<String>) {
    let [x, y, w, h] = face.bbox;
    let side = 1.5 * (w * f64::from(width)).max(h * f64::from(height));
    let inside = x > 0.0 && y > 0.0 && x + w < 1.0 && y + h < 1.0;
    let name = format!(
        "{what}, face {} (square {side:.1} px, {})",
        face.n,
        state_name(&face.eyes)
    );
    if matches!(face.eyes, EyeState::TooSmall) {
        if face.ear_left.is_some() || face.ear_right.is_some() || face.sharpness.is_some() {
            failures.push(format!("{name}: too small but has ratios or a sharpness"));
        }
        if inside && side > 65.0 {
            failures.push(format!("{name}: too small with a square over 64 px"));
        }
    } else {
        if face.sharpness.is_none() {
            failures.push(format!("{name}: no sharpness"));
        }
        if inside && side < 63.0 {
            failures.push(format!("{name}: a square under 64 px is not too_small"));
        }
        let judged = matches!(face.eyes, EyeState::Open | EyeState::Closed);
        if judged && (face.ear_left.is_none() || face.ear_right.is_none()) {
            failures.push(format!("{name}: judged without both ratios"));
        }
    }
}

/// Acceptance 5 (needs the models and the runtime): a face whose square is under 64 preview
/// pixels is reported `too_small` with `ear_left`, `ear_right` and sharpness null. Construction:
/// `always-smile.jpg` is 1280 × 1280 with one face about a fifth of the frame high, so scaled to
/// 224, 192, 160 and 128 px its box is about 45 down to 25 px and its square about 67 down to
/// 38 px: at least one of these faces is too small. Every face of the CC0 set is held to the
/// same rule.
#[test]
fn acceptance_05_too_small_faces_have_no_eye_ratios_and_no_sharpness() {
    let Some(installed) = faces_models::installed() else {
        return;
    };
    let models = ready_models(&installed);
    let original = load_cc0("always-smile.jpg");
    let mut failures = Vec::new();
    let mut too_small = 0usize;
    for edge in [224u32, 192, 160, 128] {
        let small = imageops::resize(&original, edge, edge, imageops::FilterType::Triangle);
        let what = format!("always-smile.jpg at {edge} px");
        for face in analyse(&models, &small, &what) {
            too_small += usize::from(matches!(face.eyes, EyeState::TooSmall));
            check_size_rule(&face, edge, edge, &what, &mut failures);
        }
    }
    for analysed in cc0_faces(&installed) {
        for face in &analysed.faces {
            check_size_rule(
                face,
                analysed.width,
                analysed.height,
                &analysed.file,
                &mut failures,
            );
        }
    }
    assert!(too_small >= 1, "no scaled face was reported too_small");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Design notes "Faces pipeline" and Scope 9 (needs the models and the runtime): `faces_shoot`
/// on the CC0 set stores, per frame, one `faces` value of version 1,
/// `{"checked","count","judged","closed","uncertain","too_small","max_face_sharpness"}`,
/// consistent with the frame's `faces` rows: `count` rows numbered from 0 in order of box centre
/// x then y, every box value within 0..1, version 1, `judged` the open and closed ones, the three
/// counts, the largest sharpness (null without one), and no sharpness or ratios on a too-small
/// face. Each clear image's count equals its label. A second run leaves the rows as they were.
#[test]
fn faces_shoot_stores_a_faces_value_per_frame_and_rows_without_vectors() {
    let Some(installed) = faces_models::installed() else {
        return;
    };
    let models = ready_models(&installed);
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = scan(&faces_models::cc0_dir(), &data);
    let mut cache = open_cache(&data, &result);
    run_faces(&mut cache, &models, "the CC0 set");
    let db = db_path(&data, &result);
    let values = faces_values(&db);
    let rows = face_rows(&db);
    assert_eq!(
        values.len(),
        result.frames.len(),
        "one faces value per frame"
    );
    let labels = faces_models::labels();
    let mut failures = Vec::new();
    for frame in &result.frames {
        let id = &frame.frame_id.0;
        let file = &frame.files[0].path;
        let Some((version, value)) = values.get(id) else {
            panic!("{file} has no faces value");
        };
        assert_eq!(*version, 1, "{file}");
        let keys: BTreeSet<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from([
                "checked",
                "closed",
                "count",
                "judged",
                "max_face_sharpness",
                "too_small",
                "uncertain"
            ]),
            "{file}"
        );
        assert_eq!(value["checked"], json!(true), "{file}");
        let mine: Vec<&FaceRow> = rows.iter().filter(|r| &r.frame_id == id).collect();
        let tally = |state: &str| mine.iter().filter(|r| r.eyes == state).count();
        assert_eq!(value["count"], json!(mine.len()), "{file}");
        assert_eq!(
            value["judged"],
            json!(tally("open") + tally("closed")),
            "{file}"
        );
        assert_eq!(value["closed"], json!(tally("closed")), "{file}");
        assert_eq!(value["uncertain"], json!(tally("uncertain")), "{file}");
        assert_eq!(value["too_small"], json!(tally("too_small")), "{file}");
        let largest = mine
            .iter()
            .filter_map(|r| r.sharpness)
            .fold(None, |m: Option<f64>, s| Some(m.map_or(s, |m| m.max(s))));
        match largest {
            None => assert_eq!(value["max_face_sharpness"], Value::Null, "{file}"),
            Some(m) => assert_close(
                value["max_face_sharpness"].as_f64().expect("a number"),
                m,
                1e-9 * m.abs().max(1.0),
                file,
            ),
        }
        for (k, row) in mine.iter().enumerate() {
            assert_eq!(row.n, k as i64, "{file}: numbering");
            assert_eq!(row.version, 1, "{file}");
            assert!(
                row.bbox.iter().all(|v| (0.0..=1.0).contains(v)),
                "{file}: box {:?}",
                row.bbox
            );
            assert!(
                ["open", "closed", "uncertain", "too_small"].contains(&row.eyes.as_str()),
                "{file}: eyes {}",
                row.eyes
            );
            if row.eyes == "too_small" {
                assert!(
                    row.sharpness.is_none() && row.ear_left.is_none() && row.ear_right.is_none(),
                    "{file}: a too-small face with values"
                );
            }
        }
        let centre = |r: &FaceRow| (r.bbox[0] + r.bbox[2] / 2.0, r.bbox[1] + r.bbox[3] / 2.0);
        for pair in mine.windows(2) {
            let (a, b) = (centre(pair[0]), centre(pair[1]));
            assert!(
                a.0 < b.0 + 1e-9 && (a.0 < b.0 - 1e-9 || a.1 <= b.1 + 1e-9),
                "{file}: faces not numbered by centre x, then y: {a:?} before {b:?}"
            );
        }
        if let Some(label) = labels.image.iter().find(|l| &l.file == file)
            && label.clear
            && mine.len() != label.faces
        {
            failures.push(format!(
                "{file}: {} faces stored, {} labelled",
                mine.len(),
                label.faces
            ));
        }
    }
    let total: u64 = values
        .values()
        .map(|(_, v)| v["count"].as_u64().expect("a count"))
        .sum();
    assert_eq!(total, rows.len() as u64, "every row belongs to a frame");
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    run_faces(&mut cache, &models, "the CC0 set, again");
    assert_eq!(faces_values(&db), values);
    assert_eq!(face_rows(&db).len(), rows.len());
}

/// The Messages list, preview errors (needs the models and the runtime, since only a ready faces
/// stage decodes previews). As in module 02, a frame whose preview bytes are replaced by seeded
/// random data after the scan (in a temp copy) cannot be decoded: it is listed in `errors` with
/// code `preview_decode_failed` and "{name}: the embedded preview could not be decoded; faces not
/// checked.", it is not checked, and the other frame is.
#[test]
fn a_preview_that_cannot_be_decoded_is_listed_with_its_message() {
    let Some(installed) = faces_models::installed() else {
        return;
    };
    let models = ready_models(&installed);
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    fs::create_dir_all(&shoot).unwrap();
    for name in ["always-smile.jpg", "grey-hair-glasses.jpg"] {
        fs::copy(faces_models::cc0_dir().join(name), shoot.join(name)).unwrap();
    }
    let data = tmp.path().join("data");
    let result = scan(&shoot, &data);
    assert_eq!(result.frames.len(), 2, "both copies are frames");
    let broken = shoot.join("grey-hair-glasses.jpg");
    let len = fs::metadata(&broken).unwrap().len() as usize;
    fs::write(&broken, seeded_bytes(len, 3)).unwrap();

    let mut cache = open_cache(&data, &result);
    let summary = faces::faces_shoot(&mut cache, &models, &NoProgress, &CancelToken::new())
        .unwrap_or_else(|_| panic!("faces_shoot failed"));
    assert_eq!((summary.checked, summary.recomputed), (1, 1));
    assert_eq!(summary.errors.len(), 1);
    let e = &summary.errors[0];
    assert_eq!(e.path, "grey-hair-glasses.jpg");
    assert_eq!(e.code, "preview_decode_failed");
    assert_eq!(
        e.message,
        "grey-hair-glasses.jpg: the embedded preview could not be decoded; faces not checked."
    );
    let frame = summary
        .frames
        .iter()
        .find(|f| f.path == "grey-hair-glasses.jpg")
        .expect("the broken frame is listed");
    assert!(!frame.checked);
    assert_eq!(frame.reason.as_deref(), Some("preview_decode_failed"));
}

// ---------------------------------------------------------------------------------------------
// Cancellation (needs the models and the runtime), by the rules of module 02
// ---------------------------------------------------------------------------------------------

/// Four CC0 photos, each a frame of its own.
const SMALL_SHOOT: [&str; 4] = [
    "always-smile.jpg",
    "grey-hair-glasses.jpg",
    "father-and-daughter.jpg",
    "closed-eye-smile.jpg",
];

/// Copies [`SMALL_SHOOT`] from the CC0 set into `dir` and scans it into `data`.
fn small_cc0_shoot(dir: &Path, data: &Path) -> ScanResult {
    fs::create_dir_all(dir).unwrap();
    for name in SMALL_SHOOT {
        fs::copy(faces_models::cc0_dir().join(name), dir.join(name)).unwrap();
    }
    let result = scan(dir, data);
    assert_eq!(
        result.frames.len(),
        SMALL_SHOOT.len(),
        "every copy is a frame"
    );
    result
}

fn sent_done(events: &Events) -> bool {
    events
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, ProgressEvent::Done { .. }))
}

/// A shoot's stored `faces` values and `faces` rows by file name, so that two data folders can
/// be compared without their frame ids: the value with its version, and every column of the
/// frame's rows after `frame_id`, in order of `n`.
type StoredFaces = BTreeMap<String, ((i64, Value), Vec<Vec<rusqlite::types::Value>>)>;

fn stored_faces(data: &Path, result: &ScanResult) -> StoredFaces {
    let db = db_path(data, result);
    let values = faces_values(&db);
    let conn = rusqlite::Connection::open(&db).unwrap();
    let mut statement = conn
        .prepare(
            "SELECT n, x, y, w, h, det_score, sharpness, ear_left, ear_right, eyes, version \
             FROM faces WHERE frame_id = ?1 ORDER BY n",
        )
        .unwrap();
    let mut out = BTreeMap::new();
    for frame in &result.frames {
        let id = frame.frame_id.0.as_str();
        let rows = statement
            .query_map([id], |r| {
                (0..11)
                    .map(|i| r.get::<_, rusqlite::types::Value>(i))
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        if let Some(value) = values.get(id) {
            out.insert(frame.files[0].path.clone(), (value.clone(), rows));
        } else {
            assert!(
                rows.is_empty(),
                "{}: rows without a faces value",
                frame.files[0].path
            );
        }
    }
    drop(statement);
    drop(conn);
    out
}

/// The `frames` of a `keepers.faces/1` document with each `frame_id` blanked, so that two data
/// folders can be compared.
fn document_frames(result: &ScanResult, summary: &faces::FacesSummary) -> Vec<Value> {
    let doc = faces::faces_document(result, summary);
    let mut frames = doc["frames"].as_array().expect("a frames array").clone();
    for frame in &mut frames {
        frame["frame_id"] = Value::Null;
    }
    frames
}

/// Module 02's cancellation rules, which the faces stage follows (its Design notes "Progress"
/// and "Cancellation", and acceptance 17 there): a token cancelled before `faces_shoot` gives
/// `cancelled: true` with nothing recomputed or checked, stores no `faces` value and no `faces`
/// row, and sends no `done` event. The next run, with a fresh token, computes every frame.
#[test]
fn a_token_cancelled_before_the_faces_stage_stores_nothing() {
    let Some(installed) = faces_models::installed() else {
        return;
    };
    let models = ready_models(&installed);
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = small_cc0_shoot(&tmp.path().join("shoot"), &data);
    let frames = u32::try_from(result.frames.len()).unwrap();
    let mut cache = open_cache(&data, &result);
    let token = CancelToken::new();
    token.cancel();
    let events = Events::default();
    let summary = faces::faces_shoot(&mut cache, &models, &events, &token)
        .unwrap_or_else(|_| panic!("faces_shoot failed"));
    assert!(summary.cancelled);
    assert_eq!((summary.recomputed, summary.checked), (0, 0));
    let db = db_path(&data, &result);
    assert!(faces_values(&db).is_empty(), "a faces value was stored");
    assert_eq!(query_i64(&db, "SELECT count(*) FROM faces"), 0);
    assert!(
        !sent_done(&events),
        "a cancelled run sends no done event: {:?}",
        events.events.lock().unwrap()
    );

    let again = faces::faces_shoot(&mut cache, &models, &NoProgress, &CancelToken::new())
        .unwrap_or_else(|_| panic!("faces_shoot failed"));
    assert!(!again.cancelled);
    assert_eq!((again.recomputed, again.checked), (frames, frames));
    assert_eq!(faces_values(&db).len(), result.frames.len());
}

/// Module 02's cancellation rules, which the faces stage follows: the token is checked before
/// each frame starts, frames already computed are stored, and a cancelled run sends no `done`
/// event. With one thread, cancelling at the first `progress` event stops before the next frame:
/// at least one frame and not all are recomputed, exactly those have a `faces` value (and only
/// they have rows). The next run computes only the rest, and the shoot then holds what an
/// uncancelled run stores in a fresh data folder, value for value, and prints the same frames
/// (Design notes "Faces pipeline": the numbers do not depend on the thread count, and runs on
/// one machine are exact).
#[test]
fn cancelling_the_faces_stage_mid_run_keeps_the_frames_already_computed() {
    let Some(installed) = faces_models::installed() else {
        return;
    };
    let models = ready_models(&installed);
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    let data = tmp.path().join("data");
    let result = small_cc0_shoot(&shoot, &data);
    let frames = u32::try_from(result.frames.len()).unwrap();
    let cache = open_cache(&data, &result);
    let one_thread = faces::FacesOptions { threads: 1 };
    let token = CancelToken::new();
    let events = Events {
        events: Mutex::default(),
        cancel_at_first: Some(token.clone()),
    };
    let first = faces::faces_shoot_with(&cache, &models, &one_thread, &events, &token)
        .unwrap_or_else(|_| panic!("faces_shoot_with failed"));
    assert!(first.cancelled);
    assert!(
        (1..frames).contains(&first.recomputed),
        "recomputed {} of {frames}",
        first.recomputed
    );
    assert_eq!(first.checked, first.recomputed);
    assert!(
        !sent_done(&events),
        "a cancelled run sends no done event: {:?}",
        events.events.lock().unwrap()
    );
    let db = db_path(&data, &result);
    let values = faces_values(&db);
    assert_eq!(values.len(), first.recomputed as usize);
    for row in face_rows(&db) {
        assert!(
            values.contains_key(&row.frame_id),
            "a face row of a frame without a faces value"
        );
    }

    let rest = faces::faces_shoot_with(
        &cache,
        &models,
        &one_thread,
        &NoProgress,
        &CancelToken::new(),
    )
    .unwrap_or_else(|_| panic!("faces_shoot_with failed"));
    assert!(!rest.cancelled);
    assert_eq!(rest.recomputed, frames - first.recomputed);
    assert_eq!(rest.checked, frames);

    let fresh = tmp.path().join("fresh");
    let reference = scan(&shoot, &fresh);
    let mut fresh_cache = open_cache(&fresh, &reference);
    let whole = faces::faces_shoot(&mut fresh_cache, &models, &NoProgress, &CancelToken::new())
        .unwrap_or_else(|_| panic!("faces_shoot failed"));
    assert!(!whole.cancelled);
    assert_eq!((whole.recomputed, whole.checked), (frames, frames));
    let resumed = stored_faces(&data, &result);
    assert_eq!(
        resumed.len(),
        SMALL_SHOOT.len(),
        "every frame has a faces value"
    );
    assert_eq!(resumed, stored_faces(&fresh, &reference));
    assert_eq!(
        document_frames(&result, &rest),
        document_frames(&reference, &whole)
    );
}
