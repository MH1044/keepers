//! Module 05 (ranking and automatic cull): the acceptance tests of
//! `docs/modules/05-ranking-and-auto-cull.md` that are code tests (1 to 8, 11 to 15 and 17), and
//! tests for the behaviour its Scope and Design notes fix: the reason texts and fields, the
//! settings and their validation, the journal's lines, replay, undo and redo, and the cache's
//! `cull` table.
//!
//! Expected values come from the specification's formulas applied by hand to synthetic
//! `FrameFeatures` (the arithmetic is written out beside each test), from the ten-line journal
//! example of `docs/ARCHITECTURE.md` §4 with its effective decisions worked out by hand
//! (`tests/cases/05-ranking-and-auto-cull/journal-replay/`), and from SHA-256 (FIPS 180-4) of
//! canonical settings texts written out here. Numbers compare within 1e-12 unless a test says
//! otherwise.
//!
//! Most shoots below end with nine "sharp" frames (tile_max 1, focus 1): with them P90 is 1, so a
//! test frame's focus is its own tile_max (nearest rank `⌈0.9 n⌉` of n frames falls on a sharp
//! frame whenever fewer than 72 frames are below 1).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use keepers_core::env::{CancelToken, Env, FixedClock, Timestamp};
use keepers_core::faces::FacesValue;
use keepers_core::group::{Group, Scene, Strictness};
use keepers_core::ingest::{self, FrameId, ScanOptions, ScanResult, ShootId};
use keepers_core::journal::{
    self, AcceptItem, EventBody, FrameDecision, Journal, JournalError, Label,
};
use keepers_core::paths::DataDir;
use keepers_core::progress::NoProgress;
use keepers_core::rank::{
    self, AutoDecision, CullSettings, Flag, FocusLevel, FrameFeatures, Mode, Per, Reason,
    SettingsError,
};
use keepers_core::score::{Exposure, ExposureFlag};
use keepers_fixtures::scene::Rng;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

const FIXED_CLOCK: &str = "2026-01-01T00:00:00.000Z";

/// The canonical JSON of the default CullSettings, as the Design notes write it.
const DEFAULT_CANONICAL: &str = r#"{"burst_gap_s":2.0,"focus":"normal","keep_percent":30,"min_composite":0.6,"mode":"keep_percent","one_per_group":true,"per":"scene","reject_closed_eyes":true,"reject_exposure":false,"strictness":"normal","style":false,"version":1}"#;

/// The default CullSettings serialised in field order, as the `cull_settings` line of
/// ARCHITECTURE §4 writes them (with keep_percent 30).
const DEFAULT_IN_FIELD_ORDER: &str = r#"{"version":1,"mode":"keep_percent","keep_percent":30,"min_composite":0.6,"per":"scene","one_per_group":true,"reject_closed_eyes":true,"focus":"normal","reject_exposure":false,"strictness":"normal","burst_gap_s":2.0,"style":false}"#;

/// The rule codes, in the reason table's order.
const RULES: [&str; 6] = [
    "motion_blur",
    "out_of_focus",
    "subject_out_of_focus",
    "eyes_closed",
    "overexposed",
    "underexposed",
];

/// Frames of the ARCHITECTURE §4 journal example.
const A: &str = "0b6f3a9c1d2e4f5061728394a5b6c7d8";
const B: &str = "19a2b3c4d5e6f708192a3b4c5d6e7f80";
const C: &str = "2c3d4e5f60718293a4b5c6d7e8f90a1b";
const SHOOT: &str = "5c1f0e9a2b7d4c61a0e3f9b28d7c4e15";

fn fixed_time() -> Timestamp {
    FIXED_CLOCK.parse().expect("a valid timestamp")
}

fn clock() -> FixedClock {
    FixedClock(fixed_time())
}

fn clock_at(ts: &str) -> FixedClock {
    FixedClock(ts.parse().expect("a valid timestamp"))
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

/// A directory of `tests/cases/05-ranking-and-auto-cull/`.
fn case_dir(name: &str) -> PathBuf {
    repository_root()
        .join("tests")
        .join("cases")
        .join("05-ranking-and-auto-cull")
        .join(name)
}

/// First 16 hex digits of SHA-256 over `text`.
fn sha16(text: &str) -> String {
    Sha256::digest(text.as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The JSON name serde gives a value: the string of a unit variant, `null` for `None`.
fn name<T: serde::Serialize>(value: &T) -> String {
    match serde_json::to_value(value).expect("serialises") {
        Value::String(s) => s,
        other => other.to_string(),
    }
}

fn flag_of(text: &str) -> Flag {
    match text {
        "pick" => Flag::Pick,
        "reject" => Flag::Reject,
        "none" => Flag::None,
        other => panic!("not a flag: {other}"),
    }
}

/// An effective decision as `{"flag","stars","label","source"}`.
fn decision_json(d: &FrameDecision) -> Value {
    json!({
        "flag": serde_json::to_value(d.flag).unwrap(),
        "stars": d.stars,
        "label": serde_json::to_value(d.label).unwrap(),
        "source": serde_json::to_value(d.source).unwrap(),
    })
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-12
}

fn exposure_ok() -> Exposure {
    Exposure {
        mean_luma: 0.45,
        clip_high_pct: 0.0,
        crush_low_pct: 0.0,
        flags: Vec::new(),
    }
}

/// A frame with nothing wrong but its tile_max: anisotropy 1, exposure 1, faces not checked.
fn frame(index: u32, tile_max: f64) -> FrameFeatures {
    FrameFeatures {
        index,
        tile_max,
        anisotropy: 1.0,
        angle_deg: 90.0,
        exposure: exposure_ok(),
        faces: None,
    }
}

/// A checked frame's `faces@1`: `count` is every face (judged, uncertain, none too small).
fn faces(judged: u32, closed: u32, uncertain: u32, sharpness: Option<f64>) -> Option<FacesValue> {
    Some(FacesValue {
        checked: true,
        count: judged + uncertain,
        judged,
        closed,
        uncertain,
        too_small: 0,
        max_face_sharpness: sharpness,
    })
}

/// `frames` (indices 0, 1, …) followed by nine sharp frames (tile_max 1), with one judged open
/// face of sharpness 1 each when `filler_faces`.
fn with_fillers(mut frames: Vec<FrameFeatures>, filler_faces: bool) -> Vec<FrameFeatures> {
    let start = frames.len() as u32;
    for k in 0..9 {
        let mut f = frame(start + k, 1.0);
        if filler_faces {
            f.faces = faces(1, 0, 0, Some(1.0));
        }
        frames.push(f);
    }
    frames
}

fn scene(id: &str, first: u32, last: u32) -> Scene {
    Scene {
        id: id.to_string(),
        first,
        last,
    }
}

fn one_scene(n: usize) -> Vec<Scene> {
    vec![scene("s001", 0, n as u32 - 1)]
}

fn group(id: &str, members: &[u32]) -> Group {
    Group {
        id: id.to_string(),
        members: members.to_vec(),
    }
}

fn defaults() -> CullSettings {
    CullSettings::default()
}

fn at_focus(level: FocusLevel) -> CullSettings {
    CullSettings {
        focus: level,
        ..CullSettings::default()
    }
}

/// `rank::cull`, checking that it returns one decision per frame in input order.
fn run(
    frames: &[FrameFeatures],
    groups: &[Group],
    scenes: &[Scene],
    s: &CullSettings,
) -> Vec<AutoDecision> {
    let out = rank::cull(frames, groups, scenes, s);
    assert_eq!(out.len(), frames.len(), "one decision per frame");
    for (d, f) in out.iter().zip(frames) {
        assert_eq!(d.index, f.index, "decisions come in input order");
    }
    out
}

/// One test frame (index 0) with the sharp fillers, in one scene, no groups.
fn run_one(test: FrameFeatures, filler_faces: bool, s: &CullSettings) -> AutoDecision {
    let frames = with_fillers(vec![test], filler_faces);
    run(&frames, &[], &one_scene(frames.len()), s).remove(0)
}

fn codes(d: &AutoDecision) -> Vec<&str> {
    d.reasons.iter().map(|r| r.code.as_str()).collect()
}

fn reason<'a>(d: &'a AutoDecision, code: &str) -> &'a Reason {
    d.reasons
        .iter()
        .find(|r| r.code == code)
        .unwrap_or_else(|| panic!("frame {} has no {code}: {:?}", d.index, codes(d)))
}

fn extra_f64(r: &Reason, key: &str) -> f64 {
    r.extra
        .get(key)
        .and_then(Value::as_f64)
        .unwrap_or_else(|| panic!("{} has no number {key}: {:?}", r.code, r.extra))
}

fn extra_u64(r: &Reason, key: &str) -> u64 {
    r.extra
        .get(key)
        .and_then(Value::as_u64)
        .unwrap_or_else(|| panic!("{} has no integer {key}: {:?}", r.code, r.extra))
}

fn extra_str<'a>(r: &'a Reason, key: &str) -> &'a str {
    r.extra
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{} has no string {key}: {:?}", r.code, r.extra))
}

fn has_rule(d: &AutoDecision) -> bool {
    d.reasons.iter().any(|r| RULES.contains(&r.code.as_str()))
}

fn settings_error<T>(result: Result<T, SettingsError>) -> String {
    match result {
        Ok(_) => panic!("the value was accepted"),
        Err(e) => e.to_string(),
    }
}

fn open(path: &Path) -> Journal {
    Journal::open(path).unwrap_or_else(|e| panic!("{} opens: {e}", path.display()))
}

fn fid(id: &str) -> FrameId {
    FrameId(id.to_string())
}

/// `{index × 32 hex digits}`-style frame ids for synthetic journals.
fn synthetic_id(n: u32) -> FrameId {
    FrameId(format!("{n:032x}"))
}

fn append(j: &mut Journal, ev: EventBody) -> u64 {
    j.append(ev, &clock())
        .unwrap_or_else(|e| panic!("append failed: {e}"))
}

fn last_line(path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap();
    text.lines()
        .last()
        .expect("the journal has a line")
        .to_string()
}

fn effective_json(j: &Journal, frame: &str, auto: Flag) -> Value {
    decision_json(&journal::effective(j.replay(), &fid(frame), auto))
}

fn shoot_event(frames: &[FrameId]) -> EventBody {
    EventBody::Shoot {
        shoot_id: ShootId(SHOOT.to_string()),
        app: "keepers 0.1.0".to_string(),
        frames: frames.to_vec(),
    }
}

fn scan(root: &Path, data: &Path) -> ScanResult {
    let options = ScanOptions {
        data_dir: DataDir::under(data),
        threads: 1,
    };
    let env = Env::fixed(fixed_time());
    match ingest::scan(root, &options, &env, &NoProgress, &CancelToken::new()) {
        Ok(result) => result,
        Err(e) => panic!("scan of {} failed: {e}", root.display()),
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

// ---------------------------------------------------------------------------------------------
// Acceptance 1 and 2: components and the composite
// ---------------------------------------------------------------------------------------------

/// Acceptance 1 (focus): tile_max 1 to 10 give P90 = 9 (nearest rank `(9·10 + 9) / 10 = 9` of
/// the ascending sort) and focus `i / 9`, the frame of tile_max 10 capped at 1.
#[test]
fn acceptance_1_focus_is_tile_max_over_the_nearest_rank_p90_capped_at_1() {
    let frames: Vec<FrameFeatures> = (0..10).map(|i| frame(i, f64::from(i + 1))).collect();
    let out = run(&frames, &[], &one_scene(10), &defaults());
    for (i, d) in out.iter().enumerate() {
        let expected = (f64::from(i as u32 + 1) / 9.0).min(1.0);
        assert!(
            close(d.components.focus, expected),
            "frame {i}: focus {} expected {expected}",
            d.components.focus
        );
    }
    assert_eq!(out[8].components.focus, 1.0);
    assert_eq!(out[9].components.focus, 1.0, "capped at 1");
}

/// Design notes, nearest-rank P90: for 20 values 1 to 20 the rank is `(9·20 + 9) / 10 = 18`, so
/// P90 is 18 (17 → 17/18, 18 to 20 → 1); a single frame is its own P90 (focus 1); tile_max all 0
/// divide by `max(P90, 1e-9)` and give focus 0.
#[test]
fn p90_is_the_nearest_rank_value_and_never_divides_by_zero() {
    let frames: Vec<FrameFeatures> = (0..20).map(|i| frame(i, f64::from(i + 1))).collect();
    let out = run(&frames, &[], &one_scene(20), &defaults());
    assert!(close(out[16].components.focus, 17.0 / 18.0));
    for d in &out[17..] {
        assert_eq!(d.components.focus, 1.0, "frame {}", d.index);
    }
    let single = run(&[frame(0, 0.3)], &[], &one_scene(1), &defaults());
    assert_eq!(single[0].components.focus, 1.0);
    let flat: Vec<FrameFeatures> = (0..3).map(|i| frame(i, 0.0)).collect();
    for d in run(&flat, &[], &one_scene(3), &defaults()) {
        assert_eq!(d.components.focus, 0.0, "frame {}", d.index);
        assert!(d.composite.is_finite());
    }
}

/// Acceptance 1 (exposure): `clamp(1 − clip/10 − crush/40 − max(0, |mean − 0.45| − 0.25), 0, 1)`:
/// clip 5% and crush 20% give 1 − 0.5 − 0.5 = 0; mean 0.80 alone gives 1 − 0.10 = 0.90; mean
/// 0.05 gives 1 − 0.15 = 0.85; means 0.20 and 0.70 cost nothing; clip 20% alone clamps at 0;
/// clip 2.5% alone gives 0.75.
#[test]
fn acceptance_1_exposure_follows_its_formula() {
    let cases: [(f64, f64, f64, f64); 7] = [
        (0.45, 5.0, 20.0, 0.0),
        (0.80, 0.0, 0.0, 0.90),
        (0.05, 0.0, 0.0, 0.85),
        (0.20, 0.0, 0.0, 1.0),
        (0.70, 0.0, 0.0, 1.0),
        (0.45, 20.0, 0.0, 0.0),
        (0.45, 2.5, 0.0, 0.75),
    ];
    let frames: Vec<FrameFeatures> = cases
        .iter()
        .enumerate()
        .map(|(i, &(mean, clip, crush, _))| FrameFeatures {
            exposure: Exposure {
                mean_luma: mean,
                clip_high_pct: clip,
                crush_low_pct: crush,
                flags: Vec::new(),
            },
            ..frame(i as u32, 1.0)
        })
        .collect();
    let out = run(&frames, &[], &one_scene(frames.len()), &defaults());
    for (d, &(mean, clip, crush, expected)) in out.iter().zip(&cases) {
        assert!(
            close(d.components.exposure, expected),
            "mean {mean} clip {clip} crush {crush}: {} expected {expected}",
            d.components.exposure
        );
    }
}

/// Acceptance 1 (eyes): with `open = judged − closed` and `assessed = judged + uncertain`, eyes
/// is `(open + 0.5 × uncertain) / assessed`: open 1, uncertain 1, closed 0 (judged 1) give 0.75;
/// judged 3 with 2 closed give 1/3; judged 2 and uncertain 2 give (2 + 1) / 4 = 0.75. Faces not
/// checked, or nothing assessed (no face, or only faces too small to judge), give 1.
#[test]
fn acceptance_1_eyes_follows_its_formula() {
    let too_small_only = Some(FacesValue {
        checked: true,
        count: 2,
        judged: 0,
        closed: 0,
        uncertain: 0,
        too_small: 2,
        max_face_sharpness: None,
    });
    let cases: [(Option<FacesValue>, f64); 6] = [
        (faces(1, 0, 1, None), 0.75),
        (faces(3, 2, 0, None), 1.0 / 3.0),
        (faces(2, 0, 2, None), 0.75),
        (None, 1.0),
        (faces(0, 0, 0, None), 1.0),
        (too_small_only, 1.0),
    ];
    let expected: Vec<f64> = cases.iter().map(|c| c.1).collect();
    let frames: Vec<FrameFeatures> = cases
        .into_iter()
        .enumerate()
        .map(|(i, (f, _))| FrameFeatures {
            faces: f,
            ..frame(i as u32, 1.0)
        })
        .collect();
    let out = run(&frames, &[], &one_scene(frames.len()), &defaults());
    for (d, e) in out.iter().zip(&expected) {
        assert!(
            close(d.components.eyes, *e),
            "frame {}: eyes {} expected {e}",
            d.index,
            d.components.eyes
        );
    }
}

/// Acceptance 1 (face_focus): `min(1, max_face_sharpness / max(P90, 1e-9))` with P90 over the
/// frames that have `judged ≥ 1` and a sharpness. Four such frames of sharpness 0.1 to 0.4 give
/// P90 = 0.4 (rank `(9·4 + 9) / 10 = 4`) and face_focus 0.25, 0.5, 0.75, 1. A frame whose faces
/// are only uncertain (judged 0, sharpness 10), a frame without a measured sharpness, a frame
/// with no face and a frame whose faces were not checked have face_focus null, and the first of
/// them does not count in P90 (it would make P90 10).
#[test]
fn acceptance_1_face_focus_follows_its_formula_and_is_null_without_a_judged_face() {
    let mut frames: Vec<FrameFeatures> = [0.1, 0.2, 0.3, 0.4]
        .iter()
        .enumerate()
        .map(|(i, &s)| FrameFeatures {
            faces: faces(1, 0, 0, Some(s)),
            ..frame(i as u32, 1.0)
        })
        .collect();
    frames.push(FrameFeatures {
        faces: faces(0, 0, 1, Some(10.0)),
        ..frame(4, 1.0)
    });
    frames.push(FrameFeatures {
        faces: faces(1, 0, 0, None),
        ..frame(5, 1.0)
    });
    frames.push(FrameFeatures {
        faces: faces(0, 0, 0, None),
        ..frame(6, 1.0)
    });
    frames.push(frame(7, 1.0));
    let out = run(&frames, &[], &one_scene(frames.len()), &defaults());
    for (d, e) in out.iter().zip([0.25, 0.5, 0.75, 1.0]) {
        let got = d
            .components
            .face_focus
            .expect("a judged face with a sharpness");
        assert!(close(got, e), "frame {}: {got} expected {e}", d.index);
    }
    for d in &out[4..] {
        assert_eq!(d.components.face_focus, None, "frame {}", d.index);
    }
}

/// Acceptance 2: `composite = 0.5 × focus + 0.2 × exposure + 0.3 × eyes`; focus 0.8 (tile_max
/// 0.8 against the sharp frames' P90 of 1), exposure 1 and eyes 0.5 (two uncertain faces:
/// `(0 + 0.5 × 2) / 2`) give 0.4 + 0.2 + 0.15 = 0.75 within 1e-12; the sharp frames give 1.
#[test]
fn acceptance_2_composite_of_focus_08_exposure_1_eyes_05_is_075() {
    let test = FrameFeatures {
        faces: faces(0, 0, 2, None),
        ..frame(0, 0.8)
    };
    let frames = with_fillers(vec![test], false);
    let out = run(&frames, &[], &one_scene(frames.len()), &defaults());
    let d = &out[0];
    assert!(close(d.components.focus, 0.8), "{}", d.components.focus);
    assert_eq!(d.components.exposure, 1.0);
    assert!(close(d.components.eyes, 0.5), "{}", d.components.eyes);
    assert!(
        (d.composite - 0.75).abs() <= 1e-12,
        "composite {}",
        d.composite
    );
    for d in &out[1..] {
        assert!(close(d.composite, 1.0), "frame {}", d.index);
    }
}

// ---------------------------------------------------------------------------------------------
// Acceptance 3 and 4: rules
// ---------------------------------------------------------------------------------------------

/// Acceptance 3: focus 0.39 is `out_of_focus` at normal (T 0.40), with the reason's text, focus
/// and threshold (T); not at lenient (T 0.25); at strict with threshold 0.55. A rejected frame
/// carries its rule reasons only. Focus exactly at T is not out of focus.
#[test]
fn acceptance_3_out_of_focus_below_t_for_each_focus_setting() {
    let d = run_one(frame(0, 0.39), false, &defaults());
    assert_eq!(codes(&d), ["out_of_focus"]);
    assert_eq!(name(&d.flag), "reject");
    let r = reason(&d, "out_of_focus");
    assert_eq!(r.text, "out of focus");
    assert!(close(extra_f64(r, "focus"), 0.39));
    assert!(close(extra_f64(r, "threshold"), 0.40));

    let lenient = run_one(frame(0, 0.39), false, &at_focus(FocusLevel::Lenient));
    assert!(!has_rule(&lenient), "{:?}", codes(&lenient));
    assert_ne!(name(&lenient.flag), "reject");

    let strict = run_one(frame(0, 0.39), false, &at_focus(FocusLevel::Strict));
    assert_eq!(codes(&strict), ["out_of_focus"]);
    assert!(close(
        extra_f64(reason(&strict, "out_of_focus"), "threshold"),
        0.55
    ));

    let at_t = run_one(frame(0, 0.40), false, &defaults());
    assert!(!has_rule(&at_t), "{:?}", codes(&at_t));
}

/// Acceptance 3: focus 0.5 with anisotropy 4 is `motion_blur` at normal (0.5 < M 0.60) with the
/// frame's angle, and no `out_of_focus`; at lenient (M 0.45) nothing fires (0.5 ≥ T 0.25); at
/// strict (M 0.75) it is motion blur again. With focus 0.3 and anisotropy 4 motion blur replaces
/// out of focus; with anisotropy 2.9 it is out of focus.
#[test]
fn acceptance_3_motion_blur_replaces_out_of_focus() {
    let blurred = |tile_max: f64, anisotropy: f64| FrameFeatures {
        anisotropy,
        angle_deg: 30.0,
        ..frame(0, tile_max)
    };
    let d = run_one(blurred(0.5, 4.0), false, &defaults());
    assert_eq!(codes(&d), ["motion_blur"]);
    assert_eq!(name(&d.flag), "reject");
    let r = reason(&d, "motion_blur");
    assert_eq!(r.text, "motion blur");
    assert!(close(extra_f64(r, "angle_deg"), 30.0));

    let lenient = run_one(blurred(0.5, 4.0), false, &at_focus(FocusLevel::Lenient));
    assert!(!has_rule(&lenient), "{:?}", codes(&lenient));
    let strict = run_one(blurred(0.5, 4.0), false, &at_focus(FocusLevel::Strict));
    assert_eq!(codes(&strict), ["motion_blur"]);

    let very = run_one(blurred(0.3, 4.0), false, &defaults());
    assert_eq!(codes(&very), ["motion_blur"]);
    let soft = run_one(blurred(0.3, 2.9), false, &defaults());
    assert_eq!(codes(&soft), ["out_of_focus"]);
    let at_three = run_one(blurred(0.5, 3.0), false, &defaults());
    assert_eq!(codes(&at_three), ["motion_blur"], "anisotropy ≥ 3.0");
}

/// Acceptance 3: focus 0.7 and face_focus 0.3 (sharpness 0.3 against the sharp frames' face P90
/// of 1) give `subject_out_of_focus` "face out of focus" with face_focus and threshold T; with
/// focus 0.3 the frame is out of focus instead (subject needs focus ≥ T).
#[test]
fn acceptance_3_subject_out_of_focus_needs_a_sharp_frame_and_a_soft_face() {
    let test = |tile_max: f64| FrameFeatures {
        faces: faces(1, 0, 0, Some(0.3)),
        ..frame(0, tile_max)
    };
    let d = run_one(test(0.7), true, &defaults());
    assert!(close(d.components.face_focus.unwrap(), 0.3));
    assert_eq!(codes(&d), ["subject_out_of_focus"]);
    assert_eq!(name(&d.flag), "reject");
    let r = reason(&d, "subject_out_of_focus");
    assert_eq!(r.text, "face out of focus");
    assert!(close(extra_f64(r, "face_focus"), 0.3));
    assert!(close(extra_f64(r, "threshold"), 0.40));

    let soft = run_one(test(0.3), true, &defaults());
    assert_eq!(codes(&soft), ["out_of_focus"]);
}

/// Acceptance 3: closed 2 of judged 3 give `eyes_closed` "eyes closed: 2 of 3 faces" with closed
/// 2 and faces 3 (faces is judged); 1 of 1 reads "eyes closed: 1 of 1 face"; with
/// `reject_closed_eyes` off neither is rejected.
#[test]
fn acceptance_3_eyes_closed_names_the_closed_and_judged_faces() {
    let closed = |judged: u32, n: u32| FrameFeatures {
        faces: faces(judged, n, 0, None),
        ..frame(0, 1.0)
    };
    let d = run_one(closed(3, 2), false, &defaults());
    assert_eq!(codes(&d), ["eyes_closed"]);
    assert_eq!(name(&d.flag), "reject");
    let r = reason(&d, "eyes_closed");
    assert_eq!(r.text, "eyes closed: 2 of 3 faces");
    assert_eq!(extra_u64(r, "closed"), 2);
    assert_eq!(extra_u64(r, "faces"), 3);

    let one = run_one(closed(1, 1), false, &defaults());
    assert_eq!(reason(&one, "eyes_closed").text, "eyes closed: 1 of 1 face");

    let off = CullSettings {
        reject_closed_eyes: false,
        ..defaults()
    };
    let kept = run_one(closed(3, 2), false, &off);
    assert!(!has_rule(&kept), "{:?}", codes(&kept));
}

/// Acceptance 3: frames flagged overexposed and underexposed by `exposure@1` are rejected only
/// with `reject_exposure`: "overexposed: 13% clipped highlights" (12.5 rounded, halves up) with
/// clip_high_pct, "underexposed: 23% crushed shadows" (22.5) with crush_low_pct; a frame with
/// both flags lists overexposed first. 6.4% rounds to 6.
#[test]
fn acceptance_3_exposure_faults_only_with_reject_exposure() {
    let faulty = |index: u32, clip: f64, crush: f64, flags: Vec<ExposureFlag>| FrameFeatures {
        exposure: Exposure {
            mean_luma: 0.45,
            clip_high_pct: clip,
            crush_low_pct: crush,
            flags,
        },
        ..frame(index, 1.0)
    };
    let frames = with_fillers(
        vec![
            faulty(0, 12.5, 0.0, vec![ExposureFlag::Overexposed]),
            faulty(1, 0.0, 22.5, vec![ExposureFlag::Underexposed]),
            faulty(
                2,
                6.4,
                21.0,
                vec![ExposureFlag::Overexposed, ExposureFlag::Underexposed],
            ),
        ],
        false,
    );
    let scenes = one_scene(frames.len());
    let off = run(&frames, &[], &scenes, &defaults());
    for d in &off[..3] {
        assert!(!has_rule(d), "frame {}: {:?}", d.index, codes(d));
    }
    let on = CullSettings {
        reject_exposure: true,
        ..defaults()
    };
    let out = run(&frames, &[], &scenes, &on);
    assert_eq!(codes(&out[0]), ["overexposed"]);
    let r = reason(&out[0], "overexposed");
    assert_eq!(r.text, "overexposed: 13% clipped highlights");
    assert!(close(extra_f64(r, "clip_high_pct"), 12.5));
    assert_eq!(codes(&out[1]), ["underexposed"]);
    let r = reason(&out[1], "underexposed");
    assert_eq!(r.text, "underexposed: 23% crushed shadows");
    assert!(close(extra_f64(r, "crush_low_pct"), 22.5));
    assert_eq!(codes(&out[2]), ["overexposed", "underexposed"]);
    assert_eq!(
        reason(&out[2], "overexposed").text,
        "overexposed: 6% clipped highlights"
    );
    assert_eq!(
        reason(&out[2], "underexposed").text,
        "underexposed: 21% crushed shadows"
    );
    for d in &out[..3] {
        assert_eq!(name(&d.flag), "reject");
    }
}

/// Scope 3 and 6: every firing rule is listed, in table order. Focus 0.5 with anisotropy 4 at
/// normal is motion blur (0.5 < M); its face_focus 0.3 is below T while its focus 0.5 is not, so
/// subject_out_of_focus fires too; one closed face of two; both exposure flags with
/// `reject_exposure`. Nothing else: a rule-rejected frame has no group or keep-target reason.
#[test]
fn every_firing_rule_is_listed_in_table_order() {
    let test = FrameFeatures {
        anisotropy: 4.0,
        angle_deg: 120.0,
        exposure: Exposure {
            mean_luma: 0.45,
            clip_high_pct: 8.0,
            crush_low_pct: 25.0,
            flags: vec![ExposureFlag::Overexposed, ExposureFlag::Underexposed],
        },
        faces: faces(2, 1, 0, Some(0.3)),
        ..frame(0, 0.5)
    };
    let s = CullSettings {
        reject_exposure: true,
        ..defaults()
    };
    let d = run_one(test, true, &s);
    assert_eq!(
        codes(&d),
        [
            "motion_blur",
            "subject_out_of_focus",
            "eyes_closed",
            "overexposed",
            "underexposed"
        ]
    );
    assert_eq!(reason(&d, "eyes_closed").text, "eyes closed: 1 of 2 faces");
}

/// Acceptance 4: a group whose three members each have one closed face (judged 1, closed 1)
/// rejects none of them by `eyes_closed`; the group rule keeps the best (tile_max 1, 0.9, 0.8:
/// composites 0.70, 0.65, 0.60 with eyes 0) and the others are `not_best_in_group` by focus.
/// When one member has its eyes open, the exception does not apply: the two closed ones are
/// rejected by `eyes_closed` and the open one is the best.
#[test]
fn acceptance_4_a_group_where_every_member_has_closed_eyes_rejects_none_by_eyes() {
    let member = |index: u32, tile_max: f64, closed: u32| FrameFeatures {
        faces: faces(1, closed, 0, None),
        ..frame(index, tile_max)
    };
    let frames = with_fillers(
        vec![member(0, 1.0, 1), member(1, 0.9, 1), member(2, 0.8, 1)],
        false,
    );
    let groups = [group("g0001", &[0, 1, 2])];
    let out = run(&frames, &groups, &one_scene(frames.len()), &defaults());
    for d in &out[..3] {
        assert!(
            !codes(d).contains(&"eyes_closed"),
            "frame {}: {:?}",
            d.index,
            codes(d)
        );
        assert_eq!(d.components.eyes, 0.0);
    }
    assert_eq!(codes(&out[0])[0], "best_in_group");
    for d in &out[1..3] {
        assert_eq!(codes(d), ["not_best_in_group"]);
        let r = reason(d, "not_best_in_group");
        assert_eq!(extra_str(r, "better_by"), "focus");
        assert_eq!(extra_u64(r, "best"), 0);
        assert_eq!(name(&d.flag), "reject");
    }

    let mixed = with_fillers(
        vec![member(0, 1.0, 1), member(1, 0.9, 0), member(2, 0.8, 1)],
        false,
    );
    let out = run(&mixed, &groups, &one_scene(mixed.len()), &defaults());
    assert_eq!(codes(&out[0]), ["eyes_closed"]);
    assert_eq!(codes(&out[2]), ["eyes_closed"]);
    assert_eq!(codes(&out[1])[0], "best_in_group");
    assert_eq!(extra_u64(reason(&out[1], "best_in_group"), "size"), 3);
}

// ---------------------------------------------------------------------------------------------
// Acceptance 5: the group rule
// ---------------------------------------------------------------------------------------------

/// Acceptance 5: members with composites 0.9 (focus 0.8, exposure 1), 0.7 (focus 0.5, exposure
/// 0.75 from 2.5% clipped: leads 0.5 × 0.3 = 0.15 in focus and 0.2 × 0.25 = 0.05 in exposure) and
/// 0.9 again (a tie, higher index) give best = the first, "best of a burst of 3" with group and
/// size; the second `better_by: "focus"`, "a sharper frame of this burst was kept", best 0; the
/// third `better_by: "order"`. Each keeps only its group reason and, for the best, a keep-target
/// reason.
#[test]
fn acceptance_5_group_rule_best_member_and_better_by() {
    let second = FrameFeatures {
        exposure: Exposure {
            mean_luma: 0.45,
            clip_high_pct: 2.5,
            crush_low_pct: 0.0,
            flags: Vec::new(),
        },
        ..frame(1, 0.5)
    };
    let frames = with_fillers(vec![frame(0, 0.8), second, frame(2, 0.8)], false);
    let groups = [group("g0007", &[0, 1, 2])];
    let out = run(&frames, &groups, &one_scene(frames.len()), &defaults());
    assert!(close(out[0].composite, 0.9), "{}", out[0].composite);
    assert!(close(out[1].composite, 0.7), "{}", out[1].composite);
    assert_eq!(out[0].composite, out[2].composite, "an exact tie");

    let best = &out[0];
    assert_eq!(best.reasons.len(), 2, "{:?}", codes(best));
    assert_eq!(best.reasons[0].code, "best_in_group");
    assert!(
        ["top_percent", "below_keep_target"].contains(&best.reasons[1].code.as_str()),
        "{:?}",
        codes(best)
    );
    let r = &best.reasons[0];
    assert_eq!(r.text, "best of a burst of 3");
    assert_eq!(extra_str(r, "group"), "g0007");
    assert_eq!(extra_u64(r, "size"), 3);

    assert_eq!(codes(&out[1]), ["not_best_in_group"]);
    let r = reason(&out[1], "not_best_in_group");
    assert_eq!(r.text, "a sharper frame of this burst was kept");
    assert_eq!(extra_str(r, "group"), "g0007");
    assert_eq!(extra_u64(r, "best"), 0);
    assert_eq!(extra_str(r, "better_by"), "focus");
    assert_eq!(name(&out[1].flag), "reject");

    assert_eq!(codes(&out[2]), ["not_best_in_group"]);
    let r = reason(&out[2], "not_best_in_group");
    assert_eq!(
        r.text,
        "an earlier frame of this burst with the same score was kept"
    );
    assert_eq!(extra_str(r, "better_by"), "order");
    assert_eq!(extra_u64(r, "best"), 0);
    assert_eq!(name(&out[2].flag), "reject");
}

/// Scope 4: `better_by` is the component with the largest weighted lead of the best. Eyes: the
/// best has no faces checked (eyes 1), the other one uncertain face (eyes 0.5): lead 0.3 × 0.5 =
/// 0.15, nothing else differs: "a frame with open eyes in this burst was kept". Exposure: the
/// other has 5% clipped (exposure 0.5): lead 0.2 × 0.5 = 0.1: "a better-exposed frame of this
/// burst was kept". The best is the higher composite even at a higher index.
#[test]
fn better_by_names_eyes_and_exposure_leads() {
    let uncertain = FrameFeatures {
        faces: faces(0, 0, 1, None),
        ..frame(0, 0.8)
    };
    let frames = with_fillers(vec![uncertain, frame(1, 0.8)], false);
    let groups = [group("g0001", &[0, 1])];
    let out = run(&frames, &groups, &one_scene(frames.len()), &defaults());
    assert_eq!(codes(&out[1])[0], "best_in_group");
    let r = reason(&out[0], "not_best_in_group");
    assert_eq!(extra_str(r, "better_by"), "eyes");
    assert_eq!(r.text, "a frame with open eyes in this burst was kept");
    assert_eq!(extra_u64(r, "best"), 1);

    let clipped = FrameFeatures {
        exposure: Exposure {
            mean_luma: 0.45,
            clip_high_pct: 5.0,
            crush_low_pct: 0.0,
            flags: Vec::new(),
        },
        ..frame(1, 0.8)
    };
    let frames = with_fillers(vec![frame(0, 0.8), clipped], false);
    let out = run(&frames, &groups, &one_scene(frames.len()), &defaults());
    let r = reason(&out[1], "not_best_in_group");
    assert_eq!(extra_str(r, "better_by"), "exposure");
    assert_eq!(r.text, "a better-exposed frame of this burst was kept");
}

/// Scope 4: rule-rejected members take no part in the group rule (the best is the best of the
/// others, even with a lower composite), a group whose members are all rejected by rules has no
/// best, `size` counts every member including unscored ones, and with `one_per_group` off no
/// frame gets a group reason.
#[test]
fn group_rule_skips_rule_rejected_members_and_can_be_turned_off() {
    // Member 0 is out of focus (0.3); members 1 and 2 have focus 0.6 and 0.7.
    let frames = with_fillers(vec![frame(0, 0.3), frame(1, 0.6), frame(2, 0.7)], false);
    let scenes = one_scene(frames.len());
    let out = run(&frames, &[group("g0001", &[0, 1, 2])], &scenes, &defaults());
    assert_eq!(codes(&out[0]), ["out_of_focus"]);
    assert_eq!(codes(&out[2])[0], "best_in_group");
    assert_eq!(extra_u64(reason(&out[2], "best_in_group"), "size"), 3);
    assert_eq!(codes(&out[1]), ["not_best_in_group"]);
    assert_eq!(extra_u64(reason(&out[1], "not_best_in_group"), "best"), 2);

    // Every member out of focus: no best, only rule reasons.
    let soft = with_fillers(vec![frame(0, 0.3), frame(1, 0.2)], false);
    let out = run(
        &soft,
        &[group("g0001", &[0, 1])],
        &one_scene(soft.len()),
        &defaults(),
    );
    assert_eq!(codes(&out[0]), ["out_of_focus"]);
    assert_eq!(codes(&out[1]), ["out_of_focus"]);

    // A group naming an unscored frame (index 20, not among the frames): size counts it.
    let out = run(
        &frames,
        &[group("g0001", &[2, 20])],
        &[scene("s001", 0, 20)],
        &defaults(),
    );
    let r = reason(&out[2], "best_in_group");
    assert_eq!(r.text, "best of a burst of 2");
    assert_eq!(extra_u64(r, "size"), 2);

    let off = CullSettings {
        one_per_group: false,
        ..defaults()
    };
    let out = run(&frames, &[group("g0001", &[0, 1, 2])], &scenes, &off);
    for d in &out {
        assert!(
            !codes(d).iter().any(|c| c.ends_with("_in_group")),
            "frame {}: {:?}",
            d.index,
            codes(d)
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Acceptance 6 and 7: the keep target
// ---------------------------------------------------------------------------------------------

/// The candidates of `out` in the step 5 order: composite descending, then index ascending.
fn step_5_order(out: &[AutoDecision]) -> Vec<u32> {
    let mut candidates: Vec<&AutoDecision> = out
        .iter()
        .filter(|d| !has_rule(d) && !codes(d).contains(&"not_best_in_group"))
        .collect();
    candidates.sort_by(|a, b| {
        b.composite
            .partial_cmp(&a.composite)
            .unwrap()
            .then(a.index.cmp(&b.index))
    });
    candidates.iter().map(|d| d.index).collect()
}

/// Checks the keep-target reason of every candidate of a scope: the first `k` in step 5 order are
/// `top_percent` picks with `percent`, `rank`, `of` and `text`, the rest `below_keep_target` with
/// `rank` and `of`, flag none.
fn check_keep_target(out: &[AutoDecision], scope: &[u32], k: usize, keep: u64, text: &str) {
    let order: Vec<u32> = step_5_order(out)
        .into_iter()
        .filter(|i| scope.contains(i))
        .collect();
    let of = order.len() as u64;
    for (r, &index) in order.iter().enumerate() {
        let d = out.iter().find(|d| d.index == index).unwrap();
        if r < k {
            assert_eq!(name(&d.flag), "pick", "frame {index}");
            let reason = reason(d, "top_percent");
            assert_eq!(reason.text, text, "frame {index}");
            assert_eq!(extra_u64(reason, "percent"), keep);
            assert_eq!(extra_u64(reason, "rank"), r as u64 + 1, "frame {index}");
            assert_eq!(extra_u64(reason, "of"), of, "frame {index}");
        } else {
            assert_eq!(name(&d.flag), "none", "frame {index}");
            let reason = reason(d, "below_keep_target");
            assert_eq!(reason.text, "below the keep target");
            assert_eq!(extra_u64(reason, "rank"), r as u64 + 1, "frame {index}");
            assert_eq!(extra_u64(reason, "of"), of, "frame {index}");
        }
        assert_eq!(
            d.reasons.last().unwrap().code,
            if r < k {
                "top_percent"
            } else {
                "below_keep_target"
            },
            "the keep-target reason comes last"
        );
    }
}

/// tile_max `(50 + p) / 100` for a permutation `p = 17 i mod 40` of 0 to 39: every focus is at
/// least 0.50 / 0.85 = 0.59 (P90 is rank 36, `(50 + 35) / 100`), so all 40 are candidates and the
/// composite grows with `p` (the top five, at or above P90, tie at focus 1).
fn forty_frames() -> Vec<FrameFeatures> {
    (0..40u32)
        .map(|i| frame(i, f64::from(50 + (17 * i) % 40) / 100.0))
        .collect()
}

/// Acceptance 6: one scene of 40 candidates at 30% gives exactly K = (30 × 40 + 50) / 100 = 12
/// picks, the 12 highest composites (p ≥ 28), in the top 30% of this scene.
#[test]
fn acceptance_6_one_scene_of_40_candidates_at_30_percent_gives_12_picks() {
    let frames = forty_frames();
    let out = run(&frames, &[], &one_scene(40), &defaults());
    let picks: BTreeSet<u32> = out
        .iter()
        .filter(|d| name(&d.flag) == "pick")
        .map(|d| d.index)
        .collect();
    let expected: BTreeSet<u32> = (0..40u32).filter(|i| (17 * i) % 40 >= 28).collect();
    assert_eq!(picks, expected);
    let all: Vec<u32> = (0..40).collect();
    check_keep_target(&out, &all, 12, 30, "in the top 30% of this scene");
}

/// Acceptance 6: scenes of 12 and 14 frames give 4 and 4 picks (`(30·12 + 50) / 100 = 4`,
/// round_half_up(3.6); `(30·14 + 50) / 100 = 4`, round_half_up(4.2)); a scene of one frame gives
/// one pick (`max(1, 80 / 100)`); at 50% a scene of 3 gives 2 (`(150 + 50) / 100`).
#[test]
fn acceptance_6_keep_target_per_scene_rounds_half_up_and_keeps_at_least_one() {
    let frames: Vec<FrameFeatures> = forty_frames().into_iter().take(26).collect();
    let scenes = [scene("s001", 0, 11), scene("s002", 12, 25)];
    let out = run(&frames, &[], &scenes, &defaults());
    let first: Vec<u32> = (0..12).collect();
    let second: Vec<u32> = (12..26).collect();
    check_keep_target(&out, &first, 4, 30, "in the top 30% of this scene");
    check_keep_target(&out, &second, 4, 30, "in the top 30% of this scene");

    let frames: Vec<FrameFeatures> = forty_frames().into_iter().take(11).collect();
    let scenes = [scene("s001", 0, 0), scene("s002", 1, 10)];
    let out = run(&frames, &[], &scenes, &defaults());
    check_keep_target(&out, &[0], 1, 30, "in the top 30% of this scene");
    let rest: Vec<u32> = (1..11).collect();
    check_keep_target(&out, &rest, 3, 30, "in the top 30% of this scene");

    let frames: Vec<FrameFeatures> = forty_frames().into_iter().take(3).collect();
    let half = CullSettings {
        keep_percent: 50,
        ..defaults()
    };
    let out = run(&frames, &[], &one_scene(3), &half);
    check_keep_target(&out, &[0, 1, 2], 2, 50, "in the top 50% of this scene");
}

/// Acceptance 6: with `per: "shoot"` the target counts over all 40 frames of three scenes (12,
/// 14, 14): K = 12, and since the first scene holds the 12 highest composites, its 12 frames are
/// the picks, "in the top 30% of the shoot", ranked over all 40. Per scene the same frames give
/// 4 picks in each scene.
#[test]
fn acceptance_6_per_shoot_counts_over_the_whole_shoot() {
    let frames: Vec<FrameFeatures> = (0..40u32)
        .map(|i| frame(i, f64::from(100 - i) / 100.0))
        .collect();
    let scenes = [
        scene("s001", 0, 11),
        scene("s002", 12, 25),
        scene("s003", 26, 39),
    ];
    let shoot = CullSettings {
        per: Per::Shoot,
        ..defaults()
    };
    let out = run(&frames, &[], &scenes, &shoot);
    let picks: Vec<u32> = out
        .iter()
        .filter(|d| name(&d.flag) == "pick")
        .map(|d| d.index)
        .collect();
    assert_eq!(picks, (0..12).collect::<Vec<u32>>());
    let all: Vec<u32> = (0..40).collect();
    check_keep_target(&out, &all, 12, 30, "in the top 30% of the shoot");

    let out = run(&frames, &[], &scenes, &defaults());
    for (first, last) in [(0u32, 11u32), (12, 25), (26, 39)] {
        let scope: Vec<u32> = (first..=last).collect();
        check_keep_target(&out, &scope, 4, 30, "in the top 30% of this scene");
    }
}

/// Interfaces: scene ranges may name frames that are not among the scored frames; they count in
/// n. A scene of 10 frames (0 to 9) of which 5 are scored keeps `(30·10 + 50) / 100 = 3`, not
/// `(30·5 + 50) / 100 = 2`; `of` is the 5 candidates.
#[test]
fn unscored_frames_count_in_the_scene_size() {
    let frames: Vec<FrameFeatures> = (0..5u32)
        .map(|i| frame(i, f64::from(10 - i) / 10.0))
        .collect();
    let out = run(&frames, &[], &[scene("s001", 0, 9)], &defaults());
    check_keep_target(
        &out,
        &[0, 1, 2, 3, 4],
        3,
        30,
        "in the top 30% of this scene",
    );
}

/// Acceptance 7: threshold mode with min 0.6: composites 0.61 (focus 0.62, exposure 0 from 10%
/// clipped, eyes 1: 0.31 + 0 + 0.3) and 0.59 (focus 0.58) give pick "score 0.61 is above the
/// threshold 0.60" and none "score 0.59 is below the threshold 0.60", with composite and
/// threshold; the sharp frames (composite 1) are picks too.
#[test]
fn acceptance_7_threshold_mode_picks_at_or_above_min_composite() {
    let clipped = |index: u32, tile_max: f64| FrameFeatures {
        exposure: Exposure {
            mean_luma: 0.45,
            clip_high_pct: 10.0,
            crush_low_pct: 0.0,
            flags: Vec::new(),
        },
        ..frame(index, tile_max)
    };
    let frames = with_fillers(vec![clipped(0, 0.62), clipped(1, 0.58)], false);
    let s = CullSettings {
        mode: Mode::Threshold,
        min_composite: 0.6,
        ..defaults()
    };
    let out = run(&frames, &[], &one_scene(frames.len()), &s);
    assert_eq!(name(&out[0].flag), "pick");
    assert_eq!(codes(&out[0]), ["above_threshold"]);
    let r = reason(&out[0], "above_threshold");
    assert_eq!(r.text, "score 0.61 is above the threshold 0.60");
    assert!((extra_f64(r, "composite") - 0.61).abs() <= 1e-12);
    assert!(close(extra_f64(r, "threshold"), 0.6));
    assert_eq!(name(&out[1].flag), "none");
    assert_eq!(codes(&out[1]), ["below_threshold"]);
    let r = reason(&out[1], "below_threshold");
    assert_eq!(r.text, "score 0.59 is below the threshold 0.60");
    assert!((extra_f64(r, "composite") - 0.59).abs() <= 1e-12);
    for d in &out[2..] {
        assert_eq!(codes(d), ["above_threshold"]);
        assert_eq!(
            reason(d, "above_threshold").text,
            "score 1.00 is above the threshold 0.60"
        );
    }
}

/// Interfaces: a reason serialises flat, `{"code","text", then the extra fields in table
/// order}`.
#[test]
fn a_reason_serialises_flat_with_its_fields_in_table_order() {
    let frames = with_fillers(vec![frame(0, 0.39)], false);
    let groups = [group("g0001", &[1, 2])];
    let out = run(&frames, &groups, &one_scene(frames.len()), &defaults());
    let keys = |r: &Reason| -> Vec<String> {
        match serde_json::to_value(r).unwrap() {
            Value::Object(map) => map.keys().cloned().collect(),
            other => panic!("not an object: {other}"),
        }
    };
    let oof = reason(&out[0], "out_of_focus");
    assert_eq!(keys(oof), ["code", "text", "focus", "threshold"]);
    let value = serde_json::to_value(oof).unwrap();
    assert_eq!(value["code"], "out_of_focus");
    assert_eq!(value["text"], "out of focus");
    assert_eq!(
        keys(reason(&out[1], "best_in_group")),
        ["code", "text", "group", "size"]
    );
    assert_eq!(
        keys(reason(&out[2], "not_best_in_group")),
        ["code", "text", "group", "best", "better_by"]
    );
    let top = out
        .iter()
        .find(|d| codes(d).contains(&"top_percent"))
        .unwrap();
    assert_eq!(
        keys(reason(top, "top_percent")),
        ["code", "text", "percent", "rank", "of"]
    );
    let below = out
        .iter()
        .find(|d| codes(d).contains(&"below_keep_target"))
        .unwrap();
    assert_eq!(
        keys(reason(below, "below_keep_target")),
        ["code", "text", "rank", "of"]
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 8: property test
// ---------------------------------------------------------------------------------------------

/// The settings of a random shoot, apart from the focus level.
struct Knobs {
    threshold: bool,
    keep: u32,
    min: f64,
    per_shoot: bool,
    one_per_group: bool,
    reject_closed_eyes: bool,
    reject_exposure: bool,
}

impl Knobs {
    fn settings(&self, focus: FocusLevel) -> CullSettings {
        CullSettings {
            version: 1,
            mode: if self.threshold {
                Mode::Threshold
            } else {
                Mode::KeepPercent
            },
            keep_percent: self.keep,
            min_composite: self.min,
            per: if self.per_shoot {
                Per::Shoot
            } else {
                Per::Scene
            },
            one_per_group: self.one_per_group,
            reject_closed_eyes: self.reject_closed_eyes,
            focus,
            reject_exposure: self.reject_exposure,
            strictness: Strictness::Normal,
            burst_gap_s: 2.0,
            style: false,
        }
    }
}

struct RandomShoot {
    total: u32,
    frames: Vec<FrameFeatures>,
    groups: Vec<Group>,
    scenes: Vec<Scene>,
    knobs: Knobs,
}

/// A random shoot from `seed`: 1 to 30 frames, about one in eight unscored; tile_max, anisotropy
/// (0 to 6), exposure (flags set by module 02's thresholds) and faces drawn at random; scenes are
/// consecutive ranges covering every frame; groups runs of 2 to 4 consecutive frames (they may
/// name unscored frames and cross scenes); every setting at random.
fn random_shoot(seed: u64) -> RandomShoot {
    let mut rng = Rng::new(seed);
    let unit = |rng: &mut Rng| f64::from(rng.below(1_001)) / 1_000.0;
    let total = 1 + rng.below(30);
    let mut frames = Vec::new();
    for index in 0..total {
        if rng.below(8) == 0 {
            continue;
        }
        let clip = f64::from(rng.below(151)) / 10.0;
        let crush = f64::from(rng.below(301)) / 10.0;
        let mean = unit(&mut rng);
        let mut flags = Vec::new();
        if clip > 5.0 {
            flags.push(ExposureFlag::Overexposed);
        }
        if crush > 20.0 || mean < 0.10 {
            flags.push(ExposureFlag::Underexposed);
        }
        let faces = if rng.below(3) == 0 {
            None
        } else {
            let judged = rng.below(4);
            let closed = rng.below(judged + 1);
            let uncertain = rng.below(3);
            let too_small = rng.below(2);
            let sharpness =
                (judged + uncertain > 0 && rng.below(4) != 0).then(|| unit(&mut rng) * 0.05);
            Some(FacesValue {
                checked: true,
                count: judged + uncertain + too_small,
                judged,
                closed,
                uncertain,
                too_small,
                max_face_sharpness: sharpness,
            })
        };
        frames.push(FrameFeatures {
            index,
            tile_max: unit(&mut rng) * 0.02,
            anisotropy: f64::from(rng.below(61)) / 10.0,
            angle_deg: f64::from(rng.below(180)),
            exposure: Exposure {
                mean_luma: mean,
                clip_high_pct: clip,
                crush_low_pct: crush,
                flags,
            },
            faces,
        });
    }
    let mut scenes = Vec::new();
    let mut first = 0;
    for i in 0..total {
        if i + 1 == total || rng.below(5) == 0 {
            scenes.push(scene(&format!("s{:03}", scenes.len() + 1), first, i));
            first = i + 1;
        }
    }
    let mut groups = Vec::new();
    let mut i = 0;
    while i + 1 < total {
        if rng.below(4) == 0 {
            let last = (i + 1 + rng.below(3)).min(total - 1);
            let members: Vec<u32> = (i..=last).collect();
            groups.push(group(&format!("g{:04}", groups.len() + 1), &members));
            i = last + 1;
        } else {
            i += 1;
        }
    }
    let knobs = Knobs {
        threshold: rng.below(3) == 0,
        keep: 1 + rng.below(100),
        min: unit(&mut rng),
        per_shoot: rng.below(3) == 0,
        one_per_group: rng.below(4) != 0,
        reject_closed_eyes: rng.below(3) != 0,
        reject_exposure: rng.below(2) == 0,
    };
    RandomShoot {
        total,
        frames,
        groups,
        scenes,
        knobs,
    }
}

/// Acceptance 8's properties for one shoot, at the three focus settings.
fn check_random_shoot(shoot: &RandomShoot) -> Result<(), String> {
    let mut rejected: Vec<BTreeSet<u32>> = Vec::new();
    for level in [FocusLevel::Lenient, FocusLevel::Normal, FocusLevel::Strict] {
        let s = shoot.knobs.settings(level);
        let out = rank::cull(&shoot.frames, &shoot.groups, &shoot.scenes, &s);
        if out.len() != shoot.frames.len() {
            return Err(format!(
                "{} decisions for {} frames",
                out.len(),
                shoot.frames.len()
            ));
        }
        for d in &out {
            if d.reasons.is_empty() {
                return Err(format!("frame {} has no reason", d.index));
            }
            if has_rule(d)
                && (name(&d.flag) != "reject"
                    || d.reasons.iter().any(|r| !RULES.contains(&r.code.as_str())))
            {
                return Err(format!(
                    "frame {}: a rule-rejected frame {:?}",
                    d.index,
                    codes(d)
                ));
            }
        }
        if !shoot.knobs.threshold {
            let keep = shoot.knobs.keep as usize;
            let scopes: Vec<(u32, u32)> = if shoot.knobs.per_shoot {
                vec![(0, shoot.total - 1)]
            } else {
                shoot.scenes.iter().map(|s| (s.first, s.last)).collect()
            };
            for (first, last) in scopes {
                let n = (last - first + 1) as usize;
                let k = ((keep * n + 50) / 100).max(1);
                let picks = out
                    .iter()
                    .filter(|d| (first..=last).contains(&d.index) && name(&d.flag) == "pick")
                    .count();
                if picks > k {
                    return Err(format!("{picks} picks in {first}..={last}, K {k}"));
                }
            }
        }
        rejected.push(
            out.iter()
                .filter(|d| has_rule(d))
                .map(|d| d.index)
                .collect(),
        );
    }
    if !rejected[0].is_subset(&rejected[1]) || !rejected[1].is_subset(&rejected[2]) {
        return Err(format!(
            "rule rejects not nested: lenient {:?}, normal {:?}, strict {:?}",
            rejected[0], rejected[1], rejected[2]
        ));
    }
    Ok(())
}

/// Acceptance 8 (property, 1,000 random shoots with a fixed seed, no failure files): every
/// decision has at least one reason; a rule-rejected frame is rejected and carries rule reasons
/// only; picks never exceed K per scene (or per shoot with `per: "shoot"`); the frames rejected
/// by a rule under a stricter focus setting are a superset of those under a looser one.
#[test]
fn acceptance_8_property_reasons_keep_target_and_stricter_focus() {
    use proptest::prelude::*;
    use proptest::test_runner::{Config, RngSeed, TestCaseError, TestRunner};

    let mut runner = TestRunner::new(Config {
        cases: 1_000,
        rng_seed: RngSeed::Fixed(0x4B45_4550_0005),
        failure_persistence: None,
        ..Config::default()
    });
    let result = runner.run(&any::<u64>(), |seed| {
        check_random_shoot(&random_shoot(seed)).map_err(TestCaseError::fail)
    });
    if let Err(e) = result {
        panic!("{e}");
    }
}

// ---------------------------------------------------------------------------------------------
// Settings: defaults, hash, validation (acceptance 17 and 18 in the core)
// ---------------------------------------------------------------------------------------------

/// Scope 7: the defaults, serialised in the field order of the Interfaces (the `cull_settings`
/// object of ARCHITECTURE §4), and the serde names of the setting enums.
#[test]
fn defaults_follow_scope_7_and_serialise_in_field_order() {
    let d = defaults();
    assert_eq!(d.version, 1);
    assert_eq!(name(&d.mode), "keep_percent");
    assert_eq!(d.keep_percent, 30);
    assert_eq!(d.min_composite, 0.6);
    assert_eq!(name(&d.per), "scene");
    assert!(d.one_per_group);
    assert!(d.reject_closed_eyes);
    assert_eq!(name(&d.focus), "normal");
    assert!(!d.reject_exposure);
    assert_eq!(name(&d.strictness), "normal");
    assert_eq!(d.burst_gap_s, 2.0);
    assert!(!d.style);
    assert_eq!(serde_json::to_string(&d).unwrap(), DEFAULT_IN_FIELD_ORDER);
    assert_eq!(name(&Mode::Threshold), "threshold");
    assert_eq!(name(&Per::Shoot), "shoot");
    assert_eq!(name(&FocusLevel::Lenient), "lenient");
    assert_eq!(name(&FocusLevel::Strict), "strict");
    assert_eq!(name(&Flag::Pick), "pick");
    assert_eq!(name(&Flag::Reject), "reject");
    assert_eq!(name(&Flag::None), "none");
}

/// Acceptance 17: the settings hash of the defaults is `689dbfbc94876b60` (sha256sum of the
/// canonical text of the Design notes) on every call, and changes when any field changes: each
/// variant hashes to the first 16 hex digits of SHA-256 over the canonical text with that field
/// changed (keys sorted, no spaces, numbers as serde_json writes them), and no two agree.
#[test]
fn acceptance_17_settings_hash_of_the_defaults_and_of_every_changed_field() {
    assert_eq!(sha16(DEFAULT_CANONICAL), "689dbfbc94876b60");
    for _ in 0..3 {
        assert_eq!(defaults().settings_hash(), "689dbfbc94876b60");
    }
    let swap = |from: &str, to: &str| {
        assert!(DEFAULT_CANONICAL.contains(from), "{from}");
        DEFAULT_CANONICAL.replace(from, to)
    };
    let d = defaults;
    let variants: [(CullSettings, String); 12] = [
        (
            CullSettings { version: 2, ..d() },
            swap("\"version\":1", "\"version\":2"),
        ),
        (
            CullSettings {
                mode: Mode::Threshold,
                ..d()
            },
            swap("\"mode\":\"keep_percent\"", "\"mode\":\"threshold\""),
        ),
        (
            CullSettings {
                keep_percent: 25,
                ..d()
            },
            swap("\"keep_percent\":30", "\"keep_percent\":25"),
        ),
        (
            CullSettings {
                min_composite: 0.75,
                ..d()
            },
            swap("\"min_composite\":0.6", "\"min_composite\":0.75"),
        ),
        (
            CullSettings {
                per: Per::Shoot,
                ..d()
            },
            swap("\"per\":\"scene\"", "\"per\":\"shoot\""),
        ),
        (
            CullSettings {
                one_per_group: false,
                ..d()
            },
            swap("\"one_per_group\":true", "\"one_per_group\":false"),
        ),
        (
            CullSettings {
                reject_closed_eyes: false,
                ..d()
            },
            swap(
                "\"reject_closed_eyes\":true",
                "\"reject_closed_eyes\":false",
            ),
        ),
        (
            CullSettings {
                focus: FocusLevel::Strict,
                ..d()
            },
            swap("\"focus\":\"normal\"", "\"focus\":\"strict\""),
        ),
        (
            CullSettings {
                reject_exposure: true,
                ..d()
            },
            swap("\"reject_exposure\":false", "\"reject_exposure\":true"),
        ),
        (
            CullSettings {
                strictness: Strictness::Loose,
                ..d()
            },
            swap("\"strictness\":\"normal\"", "\"strictness\":\"loose\""),
        ),
        (
            CullSettings {
                burst_gap_s: 1.5,
                ..d()
            },
            swap("\"burst_gap_s\":2.0", "\"burst_gap_s\":1.5"),
        ),
        (
            CullSettings { style: true, ..d() },
            swap("\"style\":false", "\"style\":true"),
        ),
    ];
    let mut seen = BTreeSet::from(["689dbfbc94876b60".to_string()]);
    for (settings, text) in &variants {
        let hash = settings.settings_hash();
        assert_eq!(hash, sha16(text), "{text}");
        assert!(seen.insert(hash), "{text} hashes like another variant");
    }
    // Two values from the CLI tests, written out from sha256sum.
    assert_eq!(
        CullSettings {
            keep_percent: 10,
            ..d()
        }
        .settings_hash(),
        "93706b817c4eaa2e"
    );
    assert_eq!(
        CullSettings {
            keep_percent: 50,
            ..d()
        }
        .settings_hash(),
        "9250139881f9b343"
    );
}

/// Validation messages (`{v}` is the text given): keep 1 to 100, min 0 to 1 (`-0` reads as 0),
/// focus lenient, normal or strict.
#[test]
fn parsing_the_settings_flags_gives_the_specified_messages() {
    for (text, value) in [("1", 1), ("30", 30), ("100", 100)] {
        match rank::parse_keep(text) {
            Ok(v) => assert_eq!(v, value),
            Err(e) => panic!("keep {text}: {e}"),
        }
    }
    for text in ["0", "101", "-5", "+30", "2.5", "abc", ""] {
        assert_eq!(
            settings_error(rank::parse_keep(text)),
            format!("keep must be between 1 and 100 (got {text})")
        );
    }
    for (text, value) in [("0", 0.0), ("1", 1.0), ("0.6", 0.6), ("0.25", 0.25)] {
        match rank::parse_min(text) {
            Ok(v) => assert_eq!(v, value, "min {text}"),
            Err(e) => panic!("min {text}: {e}"),
        }
    }
    match rank::parse_min("-0") {
        Ok(v) => assert_eq!(v.to_bits(), 0.0f64.to_bits(), "-0 becomes 0"),
        Err(e) => panic!("min -0: {e}"),
    }
    for text in ["1.5", "-0.1", "abc", "NaN", "inf", ""] {
        assert_eq!(
            settings_error(rank::parse_min(text)),
            format!("min must be between 0 and 1 (got {text})")
        );
    }
    for (text, level) in [
        ("lenient", "lenient"),
        ("normal", "normal"),
        ("strict", "strict"),
    ] {
        match rank::parse_focus(text) {
            Ok(v) => assert_eq!(name(&v), level),
            Err(e) => panic!("focus {text}: {e}"),
        }
    }
    for text in ["blurry", ""] {
        assert_eq!(
            settings_error(rank::parse_focus(text)),
            format!("unknown focus setting '{text}' (use lenient, normal or strict)")
        );
    }
}

/// Scope 7 and Design notes: `validate` accepts the defaults and the edges (keep 1 and 100, min
/// 0 and 1, burst_gap_s 0 and 60) and refuses values outside them.
#[test]
fn validate_accepts_the_ranges_and_refuses_the_rest() {
    let d = defaults;
    let good = [
        d(),
        CullSettings {
            keep_percent: 1,
            ..d()
        },
        CullSettings {
            keep_percent: 100,
            ..d()
        },
        CullSettings {
            min_composite: 0.0,
            ..d()
        },
        CullSettings {
            min_composite: 1.0,
            ..d()
        },
        CullSettings {
            burst_gap_s: 0.0,
            ..d()
        },
        CullSettings {
            burst_gap_s: 60.0,
            ..d()
        },
    ];
    for s in &good {
        if let Err(e) = s.validate() {
            panic!("{}: {e}", serde_json::to_string(s).unwrap());
        }
    }
    let bad = [
        CullSettings {
            keep_percent: 0,
            ..d()
        },
        CullSettings {
            keep_percent: 101,
            ..d()
        },
        CullSettings {
            min_composite: -0.1,
            ..d()
        },
        CullSettings {
            min_composite: 1.5,
            ..d()
        },
        CullSettings {
            min_composite: f64::NAN,
            ..d()
        },
        CullSettings {
            burst_gap_s: -1.0,
            ..d()
        },
        CullSettings {
            burst_gap_s: 61.0,
            ..d()
        },
        CullSettings {
            burst_gap_s: f64::NAN,
            ..d()
        },
    ];
    for s in &bad {
        assert!(
            s.validate().is_err(),
            "accepted keep {} min {} gap {}",
            s.keep_percent,
            s.min_composite,
            s.burst_gap_s
        );
    }
    // Further decisions: keep and min are reported as `Keep` and `Min` with the number, a version
    // other than 1 and a gap outside 0 to 60 as `Invalid`, which reads "settings.json is not
    // valid: {detail}".
    let message = |s: CullSettings| settings_error(s.validate());
    assert_eq!(
        message(CullSettings {
            keep_percent: 0,
            ..d()
        }),
        "keep must be between 1 and 100 (got 0)"
    );
    assert_eq!(
        message(CullSettings {
            min_composite: 1.5,
            ..d()
        }),
        "min must be between 0 and 1 (got 1.5)"
    );
    for s in [
        CullSettings { version: 2, ..d() },
        CullSettings {
            burst_gap_s: 61.0,
            ..d()
        },
    ] {
        let text = message(s);
        assert!(text.starts_with("settings.json is not valid: "), "{text}");
    }
}

// ---------------------------------------------------------------------------------------------
// The journal: lines, replay (acceptance 12), undo and redo (11), append-only (13), torn lines
// (14), newer formats (15)
// ---------------------------------------------------------------------------------------------

/// Design notes "Journal lines": the ten events of the ARCHITECTURE §4 example, appended through
/// `Journal::append` with a clock at each line's `ts`, write exactly
/// `journal-replay/decisions.jsonl` (keys `v`, `seq`, `ts`, `type`, then the event's fields;
/// `via` only when present), with `seq` 0 to 9; a missing file is an empty journal.
#[test]
fn appended_events_write_the_architecture_example_byte_for_byte() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("decisions").join(format!("{SHOOT}.jsonl"));
    let mut j = open(&path);
    assert_eq!(j.replay().next_seq, 0);
    assert!(j.replay().frames.is_empty());
    assert!(j.replay().cull_settings.is_none());
    let keep_25 = CullSettings {
        keep_percent: 25,
        ..defaults()
    };
    let events: [(&str, EventBody); 10] = [
        ("2026-06-13T21:04:10.512Z", shoot_event(&[fid(A), fid(B)])),
        (
            "2026-06-13T21:09:44.020Z",
            EventBody::Flag {
                frames: vec![fid(A)],
                value: Flag::Pick,
                via: None,
            },
        ),
        (
            "2026-06-13T21:09:45.101Z",
            EventBody::Stars {
                frames: vec![fid(A)],
                value: 4,
            },
        ),
        (
            "2026-06-13T21:09:47.300Z",
            EventBody::Label {
                frames: vec![fid(B)],
                value: Some(Label::Green),
            },
        ),
        ("2026-06-13T21:10:02.000Z", EventBody::Undo { target: 3 }),
        (
            "2026-06-13T21:11:30.000Z",
            EventBody::CullSettings { settings: keep_25 },
        ),
        (
            "2026-06-13T21:12:00.000Z",
            EventBody::Reset {
                frames: vec![fid(A)],
            },
        ),
        (
            "2026-06-13T21:15:00.000Z",
            EventBody::AcceptAuto {
                items: vec![AcceptItem {
                    frame: fid(B),
                    flag: Flag::Reject,
                }],
            },
        ),
        (
            "2026-06-14T08:00:00.000Z",
            EventBody::FramesAdded {
                frames: vec![fid(C)],
            },
        ),
        (
            "2026-06-14T08:01:00.000Z",
            EventBody::Flag {
                frames: vec![fid(C)],
                value: Flag::Pick,
                via: Some("second_opinion".to_string()),
            },
        ),
    ];
    for (k, (ts, ev)) in events.into_iter().enumerate() {
        let seq = j
            .append(ev, &clock_at(ts))
            .unwrap_or_else(|e| panic!("event {k}: {e}"));
        assert_eq!(seq, k as u64);
        assert_eq!(j.replay().next_seq, k as u64 + 1, "kept current");
    }
    let written = fs::read(&path).unwrap();
    let expected = fs::read(case_dir("journal-replay").join("decisions.jsonl")).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&written),
        String::from_utf8_lossy(&expected)
    );
}

/// Acceptance 12: `journal-replay/decisions.jsonl` (the ten lines of ARCHITECTURE §4) replays,
/// with the automatic flags listed in `journal-replay/expected.json`, to the effective decisions
/// worked out there by hand; nothing is redoable; undo then targets seq 9 and redo copies it back
/// with `"redo":9` last, each with the line and decisions written there.
#[test]
fn acceptance_12_the_architecture_journal_replays_to_the_decisions_worked_out_by_hand() {
    let dir = case_dir("journal-replay");
    let expected: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("expected.json")).unwrap()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("decisions").join(format!("{SHOOT}.jsonl"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::copy(dir.join("decisions.jsonl"), &path).unwrap();

    let mut j = open(&path);
    let replay = &expected["replay"];
    assert_eq!(j.replay().read_only, replay["read_only"].as_bool().unwrap());
    assert_eq!(
        j.replay().skipped as u64,
        replay["skipped"].as_u64().unwrap()
    );
    assert_eq!(j.replay().next_seq, replay["next_seq"].as_u64().unwrap());
    let frames: Vec<String> = j.replay().frames.iter().map(|f| f.0.clone()).collect();
    let listed: Vec<String> = replay["frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(frames, listed);
    let settings = j
        .replay()
        .cull_settings
        .as_ref()
        .expect("cull_settings recorded");
    assert_eq!(
        serde_json::to_value(settings).unwrap(),
        replay["cull_settings"]
    );

    let auto = |frame: &str| flag_of(expected["auto"][frame].as_str().unwrap());
    for frame in [A, B, C] {
        assert_eq!(
            effective_json(&j, frame, auto(frame)),
            expected["effective"][frame],
            "{frame}"
        );
    }

    let before = fs::read(&path).unwrap();
    assert!(expected["nothing_to_redo_before_undo"].as_bool().unwrap());
    match j.redo(&clock()) {
        Err(JournalError::NothingToRedo) => {}
        Err(e) => panic!("redo: {e}"),
        Ok(frames) => panic!("redo redid {frames:?}"),
    }
    assert_eq!(
        fs::read(&path).unwrap(),
        before,
        "a refused redo writes nothing"
    );

    for step in ["undo", "redo"] {
        let result = if step == "undo" {
            j.undo(&clock())
        } else {
            j.redo(&clock())
        };
        let frames = result.unwrap_or_else(|e| panic!("{step}: {e}"));
        let listed: Vec<FrameId> = expected[step]["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| fid(v.as_str().unwrap()))
            .collect();
        assert_eq!(frames, listed, "{step}");
        assert_eq!(
            last_line(&path),
            expected[step]["line"].as_str().unwrap(),
            "{step}"
        );
        for (frame, decision) in expected[step]["effective"].as_object().unwrap() {
            assert_eq!(
                &effective_json(&j, frame, auto(frame)),
                decision,
                "{step} {frame}"
            );
        }
        let reopened = open(&path);
        assert_eq!(
            effective_json(&reopened, C, auto(C)),
            expected[step]["effective"][C],
            "{step}: replay from the file agrees"
        );
    }
}

/// Acceptance 11: flag, stars and label, then undo twice: the flag only remains; redo restores the
/// stars (a copy of the stars event with `"redo":<its seq>` last); undoing everything then leaves
/// the automatic decision, and one more undo gives "Nothing to undo."; redo with nothing undone
/// gives "Nothing to redo.". Each refused call writes nothing.
#[test]
fn acceptance_11_undo_and_redo_of_flag_stars_and_label() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("j.jsonl");
    let a = synthetic_id(0xa);
    let id = a.0.clone();
    let mut j = open(&path);
    append(&mut j, shoot_event(std::slice::from_ref(&a)));
    assert_eq!(
        append(
            &mut j,
            EventBody::Flag {
                frames: vec![a.clone()],
                value: Flag::Pick,
                via: None
            }
        ),
        1
    );
    assert_eq!(
        append(
            &mut j,
            EventBody::Stars {
                frames: vec![a.clone()],
                value: 3
            }
        ),
        2
    );
    assert_eq!(
        append(
            &mut j,
            EventBody::Label {
                frames: vec![a.clone()],
                value: Some(Label::Red)
            }
        ),
        3
    );
    let state = |j: &Journal| effective_json(j, &id, Flag::Reject);
    assert_eq!(
        state(&j),
        json!({"flag": "pick", "stars": 3, "label": "red", "source": "user"})
    );

    let undone = j.undo(&clock()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(undone, vec![a.clone()]);
    assert_eq!(
        last_line(&path),
        r#"{"v":1,"seq":4,"ts":"2026-01-01T00:00:00.000Z","type":"undo","target":3}"#
    );
    j.undo(&clock()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        last_line(&path),
        r#"{"v":1,"seq":5,"ts":"2026-01-01T00:00:00.000Z","type":"undo","target":2}"#
    );
    assert_eq!(
        state(&j),
        json!({"flag": "pick", "stars": 0, "label": null, "source": "user"}),
        "the flag only remains"
    );

    let redone = j.redo(&clock()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(redone, vec![a.clone()]);
    assert_eq!(
        last_line(&path),
        format!(
            r#"{{"v":1,"seq":6,"ts":"2026-01-01T00:00:00.000Z","type":"stars","frames":["{id}"],"value":3,"redo":2}}"#
        )
    );
    assert_eq!(
        state(&j),
        json!({"flag": "pick", "stars": 3, "label": null, "source": "user"}),
        "redo restores the stars"
    );

    // The redone copy is the latest decision event not undone, then the flag.
    j.undo(&clock()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        last_line(&path),
        r#"{"v":1,"seq":7,"ts":"2026-01-01T00:00:00.000Z","type":"undo","target":6}"#
    );
    j.undo(&clock()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        state(&j),
        json!({"flag": "reject", "stars": 0, "label": null, "source": "auto"})
    );
    let before = fs::read(&path).unwrap();
    match j.undo(&clock()) {
        Err(e @ JournalError::NothingToUndo) => assert_eq!(e.to_string(), "Nothing to undo."),
        Err(e) => panic!("undo: {e}"),
        Ok(frames) => panic!("undid {frames:?}"),
    }
    assert_eq!(fs::read(&path).unwrap(), before);

    // Nothing undone: an empty journal, and one whose last decision cleared the redo stack.
    let fresh_path = tmp.path().join("fresh.jsonl");
    let mut fresh = open(&fresh_path);
    match fresh.redo(&clock()) {
        Err(e @ JournalError::NothingToRedo) => assert_eq!(e.to_string(), "Nothing to redo."),
        Err(e) => panic!("redo: {e}"),
        Ok(frames) => panic!("redid {frames:?}"),
    }
    match fresh.undo(&clock()) {
        Err(JournalError::NothingToUndo) => {}
        Err(e) => panic!("undo: {e}"),
        Ok(frames) => panic!("undid {frames:?}"),
    }
    append(&mut fresh, shoot_event(std::slice::from_ref(&a)));
    append(
        &mut fresh,
        EventBody::Flag {
            frames: vec![a.clone()],
            value: Flag::Pick,
            via: None,
        },
    );
    fresh.undo(&clock()).unwrap_or_else(|e| panic!("{e}"));
    append(
        &mut fresh,
        EventBody::Stars {
            frames: vec![a.clone()],
            value: 1,
        },
    );
    let before = fs::read(&fresh_path).unwrap();
    match fresh.redo(&clock()) {
        Err(JournalError::NothingToRedo) => {}
        Err(e) => panic!("redo: {e}"),
        Ok(frames) => panic!("a new decision clears the redo stack, yet redo gave {frames:?}"),
    }
    assert_eq!(fs::read(&fresh_path).unwrap(), before);
}

/// Design notes, replay: `flag` and `accept_auto` set the user flag, `reset` clears it (stars and
/// label stay), `stars` and `label` set those (`label` null clears it), and `effective` falls back
/// to the automatic flag with source `auto`; non-decision events (`frames_added`,
/// `cull_settings`) change no decision and are never undone.
#[test]
fn replay_applies_decision_events_in_file_order() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("j.jsonl");
    let (a, b) = (synthetic_id(1), synthetic_id(2));
    let mut j = open(&path);
    append(&mut j, shoot_event(&[a.clone(), b.clone()]));
    append(
        &mut j,
        EventBody::Flag {
            frames: vec![a.clone(), b.clone()],
            value: Flag::Reject,
            via: None,
        },
    );
    append(
        &mut j,
        EventBody::Label {
            frames: vec![a.clone()],
            value: Some(Label::Purple),
        },
    );
    append(
        &mut j,
        EventBody::Stars {
            frames: vec![a.clone()],
            value: 5,
        },
    );
    append(
        &mut j,
        EventBody::Reset {
            frames: vec![a.clone()],
        },
    );
    append(
        &mut j,
        EventBody::AcceptAuto {
            items: vec![AcceptItem {
                frame: b.clone(),
                flag: Flag::None,
            }],
        },
    );
    append(
        &mut j,
        EventBody::CullSettings {
            settings: CullSettings {
                keep_percent: 40,
                ..defaults()
            },
        },
    );
    append(
        &mut j,
        EventBody::FramesAdded {
            frames: vec![synthetic_id(3)],
        },
    );
    assert_eq!(
        effective_json(&j, &a.0, Flag::Pick),
        json!({"flag": "pick", "stars": 5, "label": "purple", "source": "auto"})
    );
    assert_eq!(
        effective_json(&j, &b.0, Flag::Pick),
        json!({"flag": "none", "stars": 0, "label": null, "source": "user"})
    );
    assert_eq!(j.replay().frames.len(), 3);
    assert_eq!(j.replay().cull_settings.as_ref().unwrap().keep_percent, 40);
    // Undo skips the non-decision events and undoes the accept_auto.
    let undone = j.undo(&clock()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(undone, vec![b.clone()]);
    assert_eq!(
        effective_json(&j, &b.0, Flag::Pick),
        json!({"flag": "reject", "stars": 0, "label": null, "source": "user"})
    );
    append(
        &mut j,
        EventBody::Label {
            frames: vec![a.clone()],
            value: None,
        },
    );
    assert_eq!(effective_json(&j, &a.0, Flag::None)["label"], Value::Null);
    let text = fs::read_to_string(&path).unwrap();
    assert!(
        text.lines().last().unwrap().ends_with(
            r#""type":"label","frames":["00000000000000000000000000000001"],"value":null}"#
        ),
        "{text}"
    );
    // A frame the journal never decided is automatic.
    assert_eq!(
        effective_json(&j, &synthetic_id(9).0, Flag::Reject),
        json!({"flag": "reject", "stars": 0, "label": null, "source": "auto"})
    );
}

/// Acceptance 13: after each of 20 random operations (decisions, settings, frames added, undo and
/// redo, from a fixed seed) the previous journal bytes are a prefix of the new ones; a refused
/// undo or redo writes nothing; reopening the file replays to the same next seq.
#[test]
fn acceptance_13_every_operation_only_appends() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("decisions").join("append-only.jsonl");
    let frames = [synthetic_id(1), synthetic_id(2), synthetic_id(3)];
    let mut j = open(&path);
    append(&mut j, shoot_event(&frames));
    let mut rng = Rng::new(0x0513);
    let mut before = fs::read(&path).unwrap();
    let mut kinds = BTreeSet::new();
    for step in 0..20u32 {
        let frame = frames[rng.below(3) as usize].clone();
        let kind = rng.below(9);
        kinds.insert(kind);
        const FLAGS: [&str; 3] = ["pick", "reject", "none"];
        let result = match kind {
            0 => j.append(
                EventBody::Flag {
                    frames: vec![frame],
                    value: flag_of(FLAGS[rng.below(3) as usize]),
                    via: None,
                },
                &clock(),
            ),
            1 => j.append(
                EventBody::Stars {
                    frames: vec![frame],
                    value: rng.below(6) as u8,
                },
                &clock(),
            ),
            2 => {
                let value = match rng.below(5) {
                    0 => Some(Label::Red),
                    1 => Some(Label::Yellow),
                    2 => Some(Label::Green),
                    3 => Some(Label::Blue),
                    _ => None,
                };
                j.append(
                    EventBody::Label {
                        frames: vec![frame],
                        value,
                    },
                    &clock(),
                )
            }
            3 => j.append(
                EventBody::Reset {
                    frames: vec![frame],
                },
                &clock(),
            ),
            4 => j.append(
                EventBody::AcceptAuto {
                    items: vec![AcceptItem {
                        frame,
                        flag: flag_of(FLAGS[rng.below(3) as usize]),
                    }],
                },
                &clock(),
            ),
            5 => j.append(
                EventBody::CullSettings {
                    settings: CullSettings {
                        keep_percent: 1 + rng.below(100),
                        ..defaults()
                    },
                },
                &clock(),
            ),
            6 => j.append(
                EventBody::FramesAdded {
                    frames: vec![synthetic_id(100 + step)],
                },
                &clock(),
            ),
            7 => j.undo(&clock()).map(|_| 0),
            _ => j.redo(&clock()).map(|_| 0),
        };
        let after = fs::read(&path).unwrap();
        assert!(
            after.starts_with(&before),
            "step {step} (kind {kind}): the old journal is not a prefix of the new one"
        );
        match result {
            Ok(_) => assert!(after.len() > before.len(), "step {step} wrote a line"),
            Err(JournalError::NothingToUndo) | Err(JournalError::NothingToRedo) => {
                assert_eq!(after, before, "step {step}: a refused call writes nothing");
            }
            Err(e) => panic!("step {step} (kind {kind}): {e}"),
        }
        assert_eq!(
            open(&path).replay().next_seq,
            j.replay().next_seq,
            "step {step}"
        );
        before = after;
    }
    assert!(
        kinds.len() >= 6,
        "the seed exercises most operations: {kinds:?}"
    );
}

/// Acceptance 14: a journal ending in a half-written line replays every complete event (the
/// fragment is skipped and counted); the next append starts on a new line after it (the old bytes
/// stay a prefix) with seq one more than the largest valid one; replay still skips the fragment.
/// A fragment in the middle of the file is skipped too.
#[test]
fn acceptance_14_a_torn_last_line_is_skipped_and_the_next_append_starts_a_new_line() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("torn.jsonl");
    let a = synthetic_id(0xa);
    let id = &a.0;
    let complete = format!(
        "{{\"v\":1,\"seq\":0,\"ts\":\"{FIXED_CLOCK}\",\"type\":\"shoot\",\"shoot_id\":\"{SHOOT}\",\"app\":\"keepers 0.1.0\",\"frames\":[\"{id}\"]}}\n\
         {{\"v\":1,\"seq\":1,\"ts\":\"{FIXED_CLOCK}\",\"type\":\"flag\",\"frames\":[\"{id}\"],\"value\":\"pick\"}}\n"
    );
    let torn = format!("{complete}{{\"v\":1,\"seq\":2,\"ts\":\"{FIXED_CLOCK}\",\"type\":\"sta");
    fs::write(&path, &torn).unwrap();

    let mut j = open(&path);
    assert_eq!(j.replay().skipped, 1);
    assert!(
        !j.replay().read_only,
        "a line that is not JSON is skipped, not a newer format"
    );
    assert_eq!(j.replay().next_seq, 2);
    assert_eq!(
        effective_json(&j, id, Flag::None),
        json!({"flag": "pick", "stars": 0, "label": null, "source": "user"})
    );
    let seq = append(
        &mut j,
        EventBody::Stars {
            frames: vec![a.clone()],
            value: 3,
        },
    );
    assert_eq!(seq, 2);
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(
        text,
        format!(
            "{torn}\n{{\"v\":1,\"seq\":2,\"ts\":\"{FIXED_CLOCK}\",\"type\":\"stars\",\"frames\":[\"{id}\"],\"value\":3}}\n"
        )
    );
    let again = open(&path);
    assert_eq!(again.replay().skipped, 1, "the fragment is still skipped");
    assert_eq!(again.replay().next_seq, 3);
    assert_eq!(
        effective_json(&again, id, Flag::None),
        json!({"flag": "pick", "stars": 3, "label": null, "source": "user"})
    );
}

/// Acceptance 15 and Design notes, replay: a journal with a `"v":2` line opens read-only; replay
/// still applies the valid events before it; `append`, `undo` and `redo` return `NewerFormat`
/// ("This shoot was saved by a newer Keepers. Update Keepers to edit it.") and write nothing. An
/// unknown `type`, a missing field and a mistyped field make it read-only too.
#[test]
fn acceptance_15_a_newer_journal_is_read_only() {
    let tmp = tempfile::tempdir().unwrap();
    let a = synthetic_id(0xa);
    let id = &a.0;
    let head = format!(
        "{{\"v\":1,\"seq\":0,\"ts\":\"{FIXED_CLOCK}\",\"type\":\"shoot\",\"shoot_id\":\"{SHOOT}\",\"app\":\"keepers 0.1.0\",\"frames\":[\"{id}\"]}}\n\
         {{\"v\":1,\"seq\":1,\"ts\":\"{FIXED_CLOCK}\",\"type\":\"flag\",\"frames\":[\"{id}\"],\"value\":\"pick\"}}\n"
    );
    let newer: [(&str, String); 4] = [
        (
            "v 2",
            format!(
                "{{\"v\":2,\"seq\":2,\"ts\":\"{FIXED_CLOCK}\",\"type\":\"flag\",\"frames\":[\"{id}\"],\"value\":\"reject\"}}\n"
            ),
        ),
        (
            "unknown type",
            format!(
                "{{\"v\":1,\"seq\":2,\"ts\":\"{FIXED_CLOCK}\",\"type\":\"rating\",\"frames\":[\"{id}\"],\"value\":5}}\n"
            ),
        ),
        (
            "missing field",
            format!(
                "{{\"v\":1,\"seq\":2,\"ts\":\"{FIXED_CLOCK}\",\"type\":\"flag\",\"frames\":[\"{id}\"]}}\n"
            ),
        ),
        (
            "mistyped field",
            format!(
                "{{\"v\":1,\"seq\":2,\"ts\":\"{FIXED_CLOCK}\",\"type\":\"stars\",\"frames\":[\"{id}\"],\"value\":\"four\"}}\n"
            ),
        ),
    ];
    for (what, line) in newer {
        let path = tmp.path().join(format!("{}.jsonl", what.replace(' ', "-")));
        fs::write(&path, format!("{head}{line}")).unwrap();
        let before = fs::read(&path).unwrap();
        let mut j = open(&path);
        assert!(j.replay().read_only, "{what}");
        assert_eq!(
            effective_json(&j, id, Flag::None),
            json!({"flag": "pick", "stars": 0, "label": null, "source": "user"}),
            "{what}: the valid events still apply"
        );
        let refused = |r: Result<String, JournalError>, call: &str| match r {
            Err(e @ JournalError::NewerFormat) => assert_eq!(
                e.to_string(),
                "This shoot was saved by a newer Keepers. Update Keepers to edit it.",
                "{what}: {call}"
            ),
            Err(e) => panic!("{what}: {call}: {e}"),
            Ok(done) => panic!("{what}: {call} went through: {done}"),
        };
        refused(
            j.append(
                EventBody::Stars {
                    frames: vec![a.clone()],
                    value: 2,
                },
                &clock(),
            )
            .map(|s| s.to_string()),
            "append",
        );
        refused(j.undo(&clock()).map(|f| format!("{f:?}")), "undo");
        refused(j.redo(&clock()).map(|f| format!("{f:?}")), "redo");
        assert_eq!(fs::read(&path).unwrap(), before, "{what}: nothing written");
    }
}

/// Spec Interfaces, JournalError Display: the I/O message wraps the error. A journal path that is
/// a folder cannot be read: opening it is `Io` with "The decision journal could not be read or
/// written: …".
#[test]
fn a_journal_that_cannot_be_read_is_an_io_error_with_its_message() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("folder.jsonl");
    fs::create_dir_all(&path).unwrap();
    match Journal::open(&path) {
        Err(e @ JournalError::Io(_)) => {
            let text = e.to_string();
            assert!(
                text.starts_with("The decision journal could not be read or written: ")
                    && text.ends_with('.'),
                "{text}"
            );
        }
        Err(e) => panic!("another error: {e}"),
        Ok(_) => panic!("a folder opened as a journal"),
    }
}

/// Further decisions: `Journal::append` refuses an event replay would not accept (stars above 5,
/// settings out of range) with `JournalError::Io` of kind `InvalidInput`, writes nothing, and the
/// journal stays writable.
#[test]
fn append_refuses_an_event_replay_would_not_accept() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("j.jsonl");
    let a = synthetic_id(0xa);
    let mut j = open(&path);
    append(&mut j, shoot_event(std::slice::from_ref(&a)));
    let before = fs::read(&path).unwrap();
    let refused = [
        EventBody::Stars {
            frames: vec![a.clone()],
            value: 6,
        },
        EventBody::CullSettings {
            settings: CullSettings {
                keep_percent: 0,
                ..defaults()
            },
        },
    ];
    for ev in refused {
        match j.append(ev, &clock()) {
            Err(JournalError::Io(e)) => assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput),
            Err(e) => panic!("another error: {e}"),
            Ok(seq) => panic!("appended at seq {seq}"),
        }
        assert_eq!(fs::read(&path).unwrap(), before, "nothing written");
    }
    assert!(!open(&path).replay().read_only);
    assert_eq!(
        append(
            &mut j,
            EventBody::Stars {
                frames: vec![a.clone()],
                value: 5
            }
        ),
        1
    );
}

/// Design notes and Further decisions, replay: blank lines are ignored and not counted as skipped;
/// an `undo` whose target is not an earlier decision event (the `shoot` line) or is already undone
/// changes nothing and pushes nothing for redo, so the one real undo is redone once and then
/// nothing is left to redo.
#[test]
fn undo_lines_that_name_no_decision_change_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("j.jsonl");
    let a = synthetic_id(0xa);
    let id = &a.0;
    let line = |seq: u32, rest: &str| {
        format!("{{\"v\":1,\"seq\":{seq},\"ts\":\"{FIXED_CLOCK}\",{rest}}}\n")
    };
    let text = [
        line(
            0,
            &format!(
                "\"type\":\"shoot\",\"shoot_id\":\"{SHOOT}\",\"app\":\"keepers 0.1.0\",\"frames\":[\"{id}\"]"
            ),
        ),
        "\n".to_string(),
        line(1, &format!("\"type\":\"flag\",\"frames\":[\"{id}\"],\"value\":\"pick\"")),
        line(2, "\"type\":\"undo\",\"target\":0"),
        "\n".to_string(),
        line(3, "\"type\":\"undo\",\"target\":1"),
        line(4, "\"type\":\"undo\",\"target\":1"),
    ]
    .concat();
    fs::write(&path, text).unwrap();
    let mut j = open(&path);
    assert_eq!(j.replay().skipped, 0, "blank lines are not torn lines");
    assert!(!j.replay().read_only);
    assert_eq!(j.replay().next_seq, 5);
    assert_eq!(effective_json(&j, id, Flag::None)["source"], "auto");
    let redone = j.redo(&clock()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(redone, vec![a.clone()]);
    assert_eq!(
        last_line(&path),
        format!(
            r#"{{"v":1,"seq":5,"ts":"{FIXED_CLOCK}","type":"flag","frames":["{id}"],"value":"pick","redo":1}}"#
        )
    );
    assert_eq!(
        effective_json(&j, id, Flag::None),
        json!({"flag": "pick", "stars": 0, "label": null, "source": "user"})
    );
    match j.redo(&clock()) {
        Err(JournalError::NothingToRedo) => {}
        Err(e) => panic!("redo: {e}"),
        Ok(frames) => panic!("redid {frames:?} twice"),
    }
}

// ---------------------------------------------------------------------------------------------
// Scope 9: the cache
// ---------------------------------------------------------------------------------------------

/// Scope 9: the cache is `user_version` 5 with the `cull` table of ARCHITECTURE §4, column for
/// column; a cache stamped version 4 (the module 04 schema, without it) is rebuilt by the next
/// scan.
#[test]
fn the_cache_is_version_5_with_the_cull_table_of_architecture_4() {
    assert_eq!(ingest::CACHE_USER_VERSION, 5);
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = scan(&gen_set("basic"), &data);
    let db = DataDir::under(&data).cache_db_path(&result.shoot_id);
    assert_eq!(query_i64(&db, "PRAGMA user_version"), 5);
    let wanted: Vec<(String, String)> = [
        ("frame_id", "TEXT"),
        ("settings_hash", "TEXT"),
        ("composite", "REAL"),
        ("flag", "TEXT"),
        ("reasons", "TEXT"),
    ]
    .iter()
    .map(|(n, t)| (n.to_string(), t.to_string()))
    .collect();
    assert_eq!(columns(&db, "cull"), wanted);

    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("DROP TABLE cull; PRAGMA user_version = 4;")
        .unwrap();
    drop(conn);
    let again = scan(&gen_set("basic"), &data);
    assert_eq!(again.shoot_id.0, result.shoot_id.0);
    assert_eq!(query_i64(&db, "PRAGMA user_version"), 5);
    assert_eq!(columns(&db, "cull").len(), 5, "the cull table is back");
}
