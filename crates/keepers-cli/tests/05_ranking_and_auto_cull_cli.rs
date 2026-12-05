//! Module 05 (ranking and automatic cull), the command line: `keepers cull`, `analyse`, `decide`,
//! `undo` and `redo` on the generated sets (`docs/modules/05-ranking-and-auto-cull.md`,
//! acceptance 9, 10, 11, 15, 16, 17, 18 and 19, Scope 9 and 10, and the Design notes on settings,
//! the journal and the documents), with every error code the specification gives the CLI.
//!
//! Every run gets a fixed clock, its own data folder and an empty models folder, so faces are not
//! checked and grouping is hash-only. The decision journal is read from
//! `<data>/decisions/<shoot_id>.jsonl`.
//!
//! Expected values come from `tests/fixtures/gen/wedding-mini/truth.toml` (the expected cull at
//! the default settings, worked out by hand from the construction), from the rules of the
//! specification applied by hand to that construction for other settings (each test says how),
//! and from sha256sum of canonical settings texts, written out beside each test.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;
use serde_json::{Value, json};

const FIXED_CLOCK: &str = "2026-01-01T00:00:00.000Z";

/// The message of a shoot saved by a newer Keepers (JournalError::NewerFormat).
const NEWER: &str = "This shoot was saved by a newer Keepers. Update Keepers to edit it.";

/// The start of the I/O message (JournalError::Io).
const JOURNAL_IO: &str = "The decision journal could not be read or written: ";

/// The default CullSettings as the journal writes them (ARCHITECTURE §4 field order).
const DEFAULT_SETTINGS_LINE: &str = r#"{"version":1,"mode":"keep_percent","keep_percent":30,"min_composite":0.6,"per":"scene","one_per_group":true,"reject_closed_eyes":true,"focus":"normal","reject_exposure":false,"strictness":"normal","burst_gap_s":2.0,"style":false}"#;

/// sha256sum of the canonical CullSettings texts (keys sorted, no spaces), first 16 hex digits.
const HASH_DEFAULTS: &str = "689dbfbc94876b60";
const HASH_KEEP_10: &str = "93706b817c4eaa2e";
const HASH_KEEP_50: &str = "9250139881f9b343";
const HASH_KEEP_50_STRICT: &str = "9be5bfe4deb053c1";
const HASH_THRESHOLD_095: &str = "054e9eb2b38ee804";
const HASH_MIN_095_PER_SHOOT: &str = "dcdab8356be0ecc3";
const HASH_MIN_095_STRICT: &str = "dfa8421cb01744f3";
const HASH_MIN_095_NO_GROUPS: &str = "6125653e41de2d74";
const HASH_MIN_095_REJECT_EXPOSURE: &str = "71b500726b992b9e";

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

/// What `wedding-mini/truth.toml` records (other keys are ignored).
#[derive(Deserialize)]
struct Truth {
    shoot_id: String,
    frame: Vec<TruthFrame>,
}

#[derive(Deserialize)]
struct TruthFrame {
    index: u32,
    file: String,
    frame_id: String,
    scene: String,
    content: String,
    burst: Option<String>,
    expected_flag: String,
    expected_reasons: Vec<String>,
    expected_best: Option<u32>,
    expected_rank: Option<u32>,
    expected_of: Option<u32>,
}

fn wedding_truth() -> Truth {
    let text = fs::read_to_string(gen_set("wedding-mini").join("truth.toml")).unwrap();
    toml::from_str(&text).unwrap_or_else(|e| panic!("wedding-mini/truth.toml parses: {e}"))
}

/// A data folder and an empty models folder in a fresh temporary folder.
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

impl Setup {
    fn journal(&self, shoot_id: &str) -> PathBuf {
        self.data
            .join("decisions")
            .join(format!("{shoot_id}.jsonl"))
    }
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

    fn stderr_lines(&self) -> Vec<&str> {
        self.stderr
            .lines()
            .map(|l| l.trim_end_matches('\r'))
            .filter(|l| !l.is_empty())
            .collect()
    }

    /// Exit 1 with the `keepers.error/1` document of `code` and `message` on stdout.
    fn assert_error(&self, code: &str, message: &str) {
        assert_eq!(
            self.code, 1,
            "stdout {}\nstderr {}",
            self.stdout, self.stderr
        );
        assert_eq!(
            self.json(),
            json!({"schema": "keepers.error/1", "code": code, "message": message})
        );
    }
}

/// Runs `keepers <args…>` from the repository root with the fixed clock and the setup's folders.
fn keepers(args: &[&OsStr], s: &Setup) -> Run {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_keepers"))
        .args(args)
        .current_dir(repository_root())
        .env("KEEPERS_FIXED_CLOCK", FIXED_CLOCK)
        .env("KEEPERS_DATA_DIR", &s.data)
        .env("KEEPERS_MODELS_DIR", &s.models)
        .env_remove("ORT_DYLIB_PATH")
        .output()
        .expect("keepers runs");
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// `keepers <command> <dir> <extra…>`.
fn run(command: &str, dir: &Path, extra: &[&str], s: &Setup) -> Run {
    let mut args: Vec<&OsStr> = vec![OsStr::new(command), dir.as_os_str()];
    args.extend(extra.iter().map(OsStr::new));
    keepers(&args, s)
}

fn journal_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .map(str::to_string)
        .collect()
}

fn journal_types(path: &Path) -> Vec<String> {
    journal_lines(path)
        .iter()
        .map(|l| {
            let v: Value = serde_json::from_str(l).unwrap_or_else(|e| panic!("{l}: {e}"));
            v["type"].as_str().unwrap().to_string()
        })
        .collect()
}

fn count_type(path: &Path, kind: &str) -> usize {
    journal_types(path).iter().filter(|t| *t == kind).count()
}

fn codes(frame: &Value) -> Vec<String> {
    frame["auto"]["reasons"]
        .as_array()
        .unwrap_or_else(|| panic!("no reasons: {frame}"))
        .iter()
        .map(|r| r["code"].as_str().unwrap().to_string())
        .collect()
}

fn frame_of(doc: &Value, index: u32) -> &Value {
    let frame = &doc["frames"][index as usize];
    assert_eq!(frame["index"], index, "frames are listed by index");
    frame
}

fn reason_of<'a>(frame: &'a Value, code: &str) -> &'a Value {
    frame["auto"]["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["code"] == code)
        .unwrap_or_else(|| panic!("no {code} in {frame}"))
}

/// The indices whose effective decision is `flag`.
fn with_decision(doc: &Value, flag: &str) -> Vec<u32> {
    doc["frames"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["decision"]["flag"] == flag)
        .map(|f| f["index"].as_u64().unwrap() as u32)
        .collect()
}

fn decision(flag: &str, stars: u8, label: Option<&str>, source: &str) -> Value {
    json!({"flag": flag, "stars": stars, "label": label, "source": source})
}

/// Copies the files of `from` whose names `keep` accepts into `to`.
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
// Acceptance 9: the wedding-mini cull and the settings flags
// ---------------------------------------------------------------------------------------------

/// The ladder step's score as `{:.2}` prints it: composite `0.5 focus + 0.5` with the focus the
/// generator's own test measures (1, 0.869, 0.702, 0.560, 0.467), and `0.5 × 0.764 + 0.3` for the
/// overexposed frames (exposure 0). The closest to a rounding boundary is ladder 1 (0.9347, 0.0003
/// below 0.935), several times the 1e-4 relative difference allowed between platforms.
fn score_text(content: &str) -> &'static str {
    match content {
        "ladder 0" => "1.00",
        "ladder 1" => "0.93",
        "ladder 2" => "0.85",
        "ladder 3" => "0.78",
        "ladder 4" => "0.73",
        "overexposed" => "0.68",
        other => panic!("no score for {other}"),
    }
}

/// Acceptance 9 and Scope 9: `cull` of wedding-mini at the defaults gives every flag, reason code,
/// best member and rank of truth.toml, with `better_by: "order"` for the burst copies, decisions
/// automatic, the groups' best members, the summary 12 / 12 / 16, the settings hash of the
/// defaults, and the missing-model lines of `keepers faces` and `keepers group` on stderr (exit
/// 0). Then each settings flag, worked out by hand from the construction (every flag overrides its
/// field of the journal's last `cull_settings`, so each run names what it changes back):
/// - `--mode threshold --min 0.95`: only unblurred candidates (composite 1) reach 0.95; the
///   others are `below_threshold` with their score to two decimals.
/// - `--mode keep-percent --per shoot`: K = (30 × 40 + 50) / 100 = 12 over the shoot's 28
///   candidates: the six unblurred, then the six of ladder step 1, by index, "in the top 30% of
///   the shoot".
/// - `--per scene --focus strict` (T 0.55): ladder step 4 (focus 0.467) becomes `out_of_focus`
///   with threshold 0.55; step 3 (0.560) stays.
/// - `--focus normal --no-one-per-group`: no group reason, `best` null; the burst copies are
///   candidates and tie with their first copy, so ties go by index.
/// - `--one-per-group --reject-exposure`: the overexposed frames are rejected `overexposed`.
/// - `--no-reject-exposure --min 0.6`: the defaults again, the first document byte for byte.
///
/// Each run whose settings differ from the last recorded ones journals one `cull_settings` line;
/// `analyse` prints the same document as `cull`; without `--json` one line counts the flags.
#[test]
fn acceptance_9_wedding_mini_cull_matches_truth_and_every_settings_flag() {
    let s = setup();
    let wm = gen_set("wedding-mini");
    let truth = wedding_truth();
    let first = run("cull", &wm, &["--json"], &s).ok();
    let lines = first.stderr_lines();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Face and eye checks are off:")),
        "the faces line: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Grouping by similarity is limited:")),
        "the similarity line: {lines:?}"
    );
    let doc = first.json();
    assert_eq!(doc["schema"], "keepers.cull/1");
    assert_eq!(doc["shoot_id"], truth.shoot_id.as_str());
    assert_eq!(doc["settings_hash"], HASH_DEFAULTS);
    assert_eq!(
        doc["settings"],
        serde_json::from_str::<Value>(DEFAULT_SETTINGS_LINE).unwrap()
    );
    assert_eq!(doc["faces_checked"], false);
    assert_eq!(doc["grouping"], "hash_only");
    assert_eq!(doc["errors"], json!([]));
    assert_eq!(
        doc["summary"],
        json!({"frames": 40, "pick": 12, "reject": 12, "none": 16, "user_decisions": 0})
    );
    assert_eq!(doc["frames"].as_array().unwrap().len(), 40);
    for t in &truth.frame {
        let f = frame_of(&doc, t.index);
        let what = format!("frame {} ({})", t.index, t.content);
        assert_eq!(f["frame_id"], t.frame_id.as_str(), "{what}");
        assert_eq!(f["path"], t.file.as_str(), "{what}");
        assert_eq!(f["scene"], t.scene.as_str(), "{what}");
        assert_eq!(f["group"], json!(t.burst), "{what}");
        assert_eq!(f["auto"]["flag"], t.expected_flag.as_str(), "{what}");
        assert_eq!(codes(f), t.expected_reasons, "{what}");
        assert_eq!(
            f["decision"],
            decision(&t.expected_flag, 0, None, "auto"),
            "{what}"
        );
        if let Some(best) = t.expected_best {
            let r = reason_of(f, "not_best_in_group");
            assert_eq!(r["best"], best, "{what}");
            assert_eq!(r["better_by"], "order", "{what}");
            assert_eq!(
                r["text"],
                "an earlier frame of this burst with the same score was kept"
            );
        }
        if let (Some(rank), Some(of)) = (t.expected_rank, t.expected_of) {
            let code = if t.expected_flag == "pick" {
                "top_percent"
            } else {
                "below_keep_target"
            };
            let r = reason_of(f, code);
            assert_eq!(
                (r["rank"].clone(), r["of"].clone()),
                (json!(rank), json!(of)),
                "{what}"
            );
        }
        if t.expected_reasons.contains(&"out_of_focus".to_string()) {
            assert_eq!(reason_of(f, "out_of_focus")["threshold"], 0.4, "{what}");
        }
    }
    assert_eq!(
        doc["groups"],
        json!([
            {"id": "g0001", "members": [2, 3, 4], "best": 2},
            {"id": "g0002", "members": [13, 14, 15, 16], "best": 13},
            {"id": "g0003", "members": [28, 29], "best": 28},
            {"id": "g0004", "members": [34, 35, 36], "best": 34}
        ])
    );
    assert_eq!(
        doc["scenes"],
        json!([
            {"id": "s001", "first": 0, "last": 11},
            {"id": "s002", "first": 12, "last": 25},
            {"id": "s003", "first": 26, "last": 39}
        ])
    );
    let journal = s.journal(&truth.shoot_id);
    assert_eq!(
        journal_lines(&journal)[1],
        format!(
            r#"{{"v":1,"seq":1,"ts":"{FIXED_CLOCK}","type":"cull_settings","settings":{DEFAULT_SETTINGS_LINE}}}"#
        )
    );

    // Threshold mode at 0.95.
    let doc = run(
        "cull",
        &wm,
        &["--json", "--mode", "threshold", "--min", "0.95"],
        &s,
    )
    .ok()
    .json();
    assert_eq!(doc["settings_hash"], HASH_THRESHOLD_095);
    assert_eq!(with_decision(&doc, "pick"), [0, 8, 12, 13, 27, 32]);
    for t in &truth.frame {
        let f = frame_of(&doc, t.index);
        if t.expected_rank.is_none() {
            assert_eq!(codes(f), t.expected_reasons, "frame {}", t.index);
            continue;
        }
        let score = score_text(&t.content);
        let (code, text) = if score == "1.00" {
            (
                "above_threshold",
                "score 1.00 is above the threshold 0.95".to_string(),
            )
        } else {
            (
                "below_threshold",
                format!("score {score} is below the threshold 0.95"),
            )
        };
        assert_eq!(codes(f).last().unwrap(), code, "frame {}", t.index);
        assert_eq!(
            reason_of(f, code)["text"],
            text.as_str(),
            "frame {}",
            t.index
        );
        assert_eq!(reason_of(f, code)["threshold"], 0.95, "frame {}", t.index);
    }

    // The keep target over the whole shoot.
    let doc = run(
        "cull",
        &wm,
        &["--json", "--mode", "keep-percent", "--per", "shoot"],
        &s,
    )
    .ok()
    .json();
    assert_eq!(doc["settings_hash"], HASH_MIN_095_PER_SHOOT);
    assert_eq!(
        with_decision(&doc, "pick"),
        [0, 2, 8, 10, 12, 13, 17, 23, 27, 30, 32, 39]
    );
    for (rank, index) in [0u32, 8, 12, 13, 27, 32, 2, 10, 17, 23, 30, 39]
        .iter()
        .enumerate()
    {
        let r = reason_of(frame_of(&doc, *index), "top_percent");
        assert_eq!(r["text"], "in the top 30% of the shoot", "frame {index}");
        assert_eq!(r["rank"], rank as u64 + 1, "frame {index}");
        assert_eq!(r["of"], 28, "frame {index}");
    }

    // Strict focus: ladder step 4 is out of focus.
    let doc = run(
        "cull",
        &wm,
        &["--json", "--per", "scene", "--focus", "strict"],
        &s,
    )
    .ok()
    .json();
    assert_eq!(doc["settings_hash"], HASH_MIN_095_STRICT);
    for t in &truth.frame {
        let f = frame_of(&doc, t.index);
        if t.content == "ladder 4" {
            assert_eq!(codes(f), ["out_of_focus"], "frame {}", t.index);
            assert_eq!(reason_of(f, "out_of_focus")["threshold"], 0.55);
            assert_eq!(f["auto"]["flag"], "reject");
        } else {
            assert_eq!(
                f["auto"]["flag"],
                t.expected_flag.as_str(),
                "frame {}",
                t.index
            );
        }
    }

    // No group rule.
    let doc = run(
        "cull",
        &wm,
        &["--json", "--focus", "normal", "--no-one-per-group"],
        &s,
    )
    .ok()
    .json();
    assert_eq!(doc["settings_hash"], HASH_MIN_095_NO_GROUPS);
    for g in doc["groups"].as_array().unwrap() {
        assert_eq!(g["best"], Value::Null, "{g}");
    }
    for f in doc["frames"].as_array().unwrap() {
        assert!(!codes(f).iter().any(|c| c.ends_with("_in_group")), "{f}");
    }
    assert_eq!(
        with_decision(&doc, "pick"),
        [0, 2, 3, 8, 12, 13, 14, 15, 27, 30, 32, 39]
    );
    assert_eq!(with_decision(&doc, "reject"), [5, 18, 24, 31]);

    // Exposure faults rejected.
    let doc = run(
        "cull",
        &wm,
        &["--json", "--one-per-group", "--reject-exposure"],
        &s,
    )
    .ok()
    .json();
    assert_eq!(doc["settings_hash"], HASH_MIN_095_REJECT_EXPOSURE);
    for t in &truth.frame {
        let f = frame_of(&doc, t.index);
        if t.content == "overexposed" {
            assert_eq!(codes(f), ["overexposed"], "frame {}", t.index);
            assert_eq!(f["auto"]["flag"], "reject");
        } else {
            assert_eq!(
                f["auto"]["flag"],
                t.expected_flag.as_str(),
                "frame {}",
                t.index
            );
        }
    }

    // Back to the defaults: the first document, byte for byte.
    let back = run(
        "cull",
        &wm,
        &["--json", "--no-reject-exposure", "--min", "0.6"],
        &s,
    )
    .ok();
    assert_eq!(back.stdout, first.stdout);
    assert_eq!(count_type(&journal, "cull_settings"), 7);

    let text = run("cull", &wm, &[], &s).ok();
    assert_eq!(
        text.stdout_lines(),
        ["40 frames: 12 picks, 12 rejects, 16 unflagged."]
    );
    let analysed = run("analyse", &wm, &["--json"], &s).ok();
    assert_eq!(analysed.stdout, first.stdout);
    assert_eq!(
        count_type(&journal, "cull_settings"),
        7,
        "the same settings again journal nothing"
    );
}

/// Design notes `keepers.cull/1`: without `--json` one line, "1 frame", "1 pick" and "1 reject"
/// in the singular. Subsets of wedding-mini worked out by hand: IMG_0001 (unblurred) alone is its
/// own P90 and the one pick of its scene; with IMG_0006 (σ 8, 15 s later, one scene) it is still
/// the pick and IMG_0006 is out of focus.
#[test]
fn the_text_summary_line_uses_the_singular_for_one() {
    let s = setup();
    let wm = gen_set("wedding-mini");
    let one = s.tmp.path().join("one");
    copy_files(&wm, &one, |f| f == "IMG_0001.jpg");
    let two = s.tmp.path().join("two");
    copy_files(&wm, &two, |f| f == "IMG_0001.jpg" || f == "IMG_0006.jpg");
    assert_eq!(
        run("cull", &one, &[], &s).ok().stdout_lines(),
        ["1 frame: 1 pick, 0 rejects, 0 unflagged."]
    );
    assert_eq!(
        run("analyse", &two, &[], &s).ok().stdout_lines(),
        ["2 frames: 1 pick, 1 reject, 0 unflagged."]
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 10: user decisions win
// ---------------------------------------------------------------------------------------------

/// Acceptance 10: `decide wedding-mini --frame 5 --flag pick` on an automatic reject (σ 8, out of
/// focus) journals one `flag` line and prints `keepers.decide/1` with the user's pick; `cull --keep
/// 10` keeps frame 5 a pick with source user while its automatic flag stays reject (K = (10 n +
/// 50) / 100 = 1 per scene: picks 0, 12 and 27, the lowest unblurred index of each scene), so the
/// effective summary is 4 picks, 11 rejects, 25 unflagged, 1 user decision; `--reset` (naming the
/// frame by its id) returns it to automatic, and the next `cull`, with the journal's keep 10,
/// counts 3 / 12 / 25 and no user decision.
#[test]
fn acceptance_10_a_user_decision_wins_until_it_is_reset() {
    let s = setup();
    let wm = gen_set("wedding-mini");
    let truth = wedding_truth();
    let five = &truth.frame[5];
    assert_eq!(five.expected_flag, "reject");
    let id5 = five.frame_id.as_str();

    let decided = run(
        "decide",
        &wm,
        &["--frame", "5", "--flag", "pick", "--json"],
        &s,
    )
    .ok();
    assert_eq!(
        decided.json(),
        json!({"schema": "keepers.decide/1", "shoot_id": truth.shoot_id,
               "changed": [{"index": 5, "frame_id": id5,
                            "decision": decision("pick", 0, None, "user")}]})
    );
    let journal = s.journal(&truth.shoot_id);
    assert_eq!(
        journal_lines(&journal),
        [
            journal_lines(&journal)[0].clone(),
            format!(
                r#"{{"v":1,"seq":1,"ts":"{FIXED_CLOCK}","type":"flag","frames":["{id5}"],"value":"pick"}}"#
            )
        ],
        "decide journals no cull_settings"
    );
    assert_eq!(journal_types(&journal)[0], "shoot");

    let doc = run("cull", &wm, &["--keep", "10", "--json"], &s)
        .ok()
        .json();
    assert_eq!(doc["settings_hash"], HASH_KEEP_10);
    assert_eq!(doc["settings"]["keep_percent"], 10);
    let f = frame_of(&doc, 5);
    assert_eq!(f["auto"]["flag"], "reject");
    assert_eq!(codes(f), ["out_of_focus"]);
    assert_eq!(f["decision"], decision("pick", 0, None, "user"));
    assert_eq!(with_decision(&doc, "pick"), [0, 5, 12, 27]);
    assert_eq!(
        doc["summary"],
        json!({"frames": 40, "pick": 4, "reject": 11, "none": 25, "user_decisions": 1})
    );
    let settings_line = format!(
        r#"{{"v":1,"seq":2,"ts":"{FIXED_CLOCK}","type":"cull_settings","settings":{}}}"#,
        DEFAULT_SETTINGS_LINE.replace("\"keep_percent\":30", "\"keep_percent\":10")
    );
    assert_eq!(journal_lines(&journal)[2], settings_line);

    let reset = run("decide", &wm, &["--frame", id5, "--reset", "--json"], &s).ok();
    assert_eq!(
        reset.json()["changed"],
        json!([{"index": 5, "frame_id": id5, "decision": decision("reject", 0, None, "auto")}])
    );
    assert_eq!(
        journal_lines(&journal)[3],
        format!(r#"{{"v":1,"seq":3,"ts":"{FIXED_CLOCK}","type":"reset","frames":["{id5}"]}}"#)
    );

    let doc = run("cull", &wm, &["--json"], &s).ok().json();
    assert_eq!(
        doc["settings_hash"], HASH_KEEP_10,
        "the journal's last settings"
    );
    assert_eq!(
        frame_of(&doc, 5)["decision"],
        decision("reject", 0, None, "auto")
    );
    assert_eq!(
        doc["summary"],
        json!({"frames": 40, "pick": 3, "reject": 12, "none": 25, "user_decisions": 0})
    );
    assert_eq!(journal_lines(&journal).len(), 4, "no new settings line");
}

// ---------------------------------------------------------------------------------------------
// Acceptance 11: undo and redo
// ---------------------------------------------------------------------------------------------

/// Acceptance 11 from the command line on gen/basic (three frames): flag, stars and label on
/// frame 0, then `undo` twice leaves the flag only; `redo` restores the stars; undoing the rest
/// returns it to its automatic flag; one more `undo` exits 1 with `nothing_to_undo` and "Nothing to
/// undo.". `redo` with nothing undone (a new decision clears what could be redone, and a shoot
/// without decisions) exits 1 with `nothing_to_redo` and "Nothing to redo.". Refused calls write
/// nothing. Without `--json` each prints "1 frame changed.".
#[test]
fn acceptance_11_undo_and_redo_from_the_command_line() {
    let s = setup();
    let basic = gen_set("basic");
    let doc = run("cull", &basic, &["--json"], &s).ok().json();
    let shoot = doc["shoot_id"].as_str().unwrap().to_string();
    let auto0 = frame_of(&doc, 0)["auto"]["flag"]
        .as_str()
        .unwrap()
        .to_string();
    let id0 = frame_of(&doc, 0)["frame_id"].as_str().unwrap().to_string();
    let journal = s.journal(&shoot);

    let changed = |r: Run| -> Value {
        let doc = r.ok().json();
        assert_eq!(doc["schema"], "keepers.decide/1");
        assert_eq!(doc["shoot_id"], shoot.as_str());
        let changed = doc["changed"].as_array().unwrap();
        assert_eq!(changed.len(), 1, "{doc}");
        assert_eq!(changed[0]["index"], 0);
        assert_eq!(changed[0]["frame_id"], id0.as_str());
        changed[0]["decision"].clone()
    };
    let decide = |extra: &[&str]| {
        let mut args = vec!["--frame", "0", "--json"];
        args.extend_from_slice(extra);
        run("decide", &basic, &args, &s)
    };
    assert_eq!(
        changed(decide(&["--flag", "pick"])),
        decision("pick", 0, None, "user")
    );
    assert_eq!(
        changed(decide(&["--stars", "3"])),
        decision("pick", 3, None, "user")
    );
    assert_eq!(
        changed(decide(&["--label", "red"])),
        decision("pick", 3, Some("red"), "user")
    );
    let undo = || run("undo", &basic, &["--json"], &s);
    let redo = || run("redo", &basic, &["--json"], &s);
    assert_eq!(changed(undo()), decision("pick", 3, None, "user"));
    assert_eq!(
        changed(undo()),
        decision("pick", 0, None, "user"),
        "the flag only remains"
    );
    assert_eq!(
        changed(redo()),
        decision("pick", 3, None, "user"),
        "redo restores the stars"
    );
    let lines = journal_lines(&journal);
    let last: Value = serde_json::from_str(lines.last().unwrap()).unwrap();
    assert_eq!(last["type"], "stars");
    assert_eq!(last["value"], 3);
    assert!(
        lines.last().unwrap().ends_with(",\"redo\":3}"),
        "{}",
        lines.last().unwrap()
    );
    assert_eq!(changed(undo()), decision("pick", 0, None, "user"));
    assert_eq!(changed(undo()), decision(&auto0, 0, None, "auto"));
    let before = fs::read(&journal).unwrap();
    undo().assert_error("nothing_to_undo", "Nothing to undo.");
    assert_eq!(fs::read(&journal).unwrap(), before);
    let text = run("undo", &basic, &[], &s);
    assert_eq!(text.code, 1);
    assert!(text.stderr.contains("Nothing to undo."), "{}", text.stderr);

    // A new decision clears what could be redone.
    assert_eq!(
        changed(decide(&["--flag", "reject"])),
        decision("reject", 0, None, "user")
    );
    let before = fs::read(&journal).unwrap();
    redo().assert_error("nothing_to_redo", "Nothing to redo.");
    assert_eq!(fs::read(&journal).unwrap(), before);
    let text = run("redo", &basic, &[], &s);
    assert_eq!(text.code, 1);
    assert!(text.stderr.contains("Nothing to redo."), "{}", text.stderr);

    let quiet = run("decide", &basic, &["--frame", "0", "--stars", "1"], &s).ok();
    assert_eq!(quiet.stdout_lines(), ["1 frame changed."]);
    assert_eq!(
        run("undo", &basic, &[], &s).ok().stdout_lines(),
        ["1 frame changed."]
    );
    assert_eq!(
        run("redo", &basic, &[], &s).ok().stdout_lines(),
        ["1 frame changed."]
    );

    // A shoot without decisions.
    let fresh = setup();
    run("undo", &basic, &["--json"], &fresh).assert_error("nothing_to_undo", "Nothing to undo.");
    run("redo", &basic, &["--json"], &fresh).assert_error("nothing_to_redo", "Nothing to redo.");
}

/// Design notes `keepers decide`: frames are resolved first and the event names each once, in
/// index order (`--frame 2 --frame 0 --frame 2` → frames [id0, id2]); `changed` lists them by
/// index; "2 frames changed." without `--json`; `--accept-auto` writes one `accept_auto` with each
/// frame's current automatic flag (from the cull document) and makes it a user decision; `--label
/// none` writes `null`.
#[test]
fn decide_names_each_frame_once_in_index_order() {
    let s = setup();
    let basic = gen_set("basic");
    let doc = run("cull", &basic, &["--json"], &s).ok().json();
    let shoot = doc["shoot_id"].as_str().unwrap().to_string();
    let ids: Vec<String> = (0..3)
        .map(|i| frame_of(&doc, i)["frame_id"].as_str().unwrap().to_string())
        .collect();
    let autos: Vec<String> = (0..3)
        .map(|i| {
            frame_of(&doc, i)["auto"]["flag"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    let journal = s.journal(&shoot);

    let out = run(
        "decide",
        &basic,
        &[
            "--frame", "2", "--frame", "0", "--frame", "2", "--stars", "2", "--json",
        ],
        &s,
    )
    .ok()
    .json();
    let changed = out["changed"].as_array().unwrap();
    let indices: Vec<u64> = changed
        .iter()
        .map(|c| c["index"].as_u64().unwrap())
        .collect();
    assert_eq!(indices, [0, 2]);
    assert_eq!(changed[0]["frame_id"], ids[0].as_str());
    assert_eq!(changed[1]["decision"], decision(&autos[2], 2, None, "auto"));
    let line: Value = serde_json::from_str(journal_lines(&journal).last().unwrap()).unwrap();
    assert_eq!(line["type"], "stars");
    assert_eq!(line["frames"], json!([ids[0], ids[2]]));

    let text = run(
        "decide",
        &basic,
        &["--frame", "0", "--frame", "1", "--flag", "none"],
        &s,
    )
    .ok();
    assert_eq!(text.stdout_lines(), ["2 frames changed."]);

    let accepted = run(
        "decide",
        &basic,
        &["--frame", "1", "--accept-auto", "--json"],
        &s,
    )
    .ok()
    .json();
    assert_eq!(
        accepted["changed"][0]["decision"],
        decision(&autos[1], 0, None, "user")
    );
    let line = journal_lines(&journal).last().unwrap().clone();
    assert_eq!(
        line,
        format!(
            r#"{{"v":1,"seq":{},"ts":"{FIXED_CLOCK}","type":"accept_auto","items":[{{"frame":"{}","flag":"{}"}}]}}"#,
            journal_lines(&journal).len() - 1,
            ids[1],
            autos[1]
        )
    );

    run("decide", &basic, &["--frame", "0", "--label", "green"], &s).ok();
    let cleared = run(
        "decide",
        &basic,
        &["--frame", "0", "--label", "none", "--json"],
        &s,
    )
    .ok()
    .json();
    assert_eq!(cleared["changed"][0]["decision"]["label"], Value::Null);
    let line = journal_lines(&journal).last().unwrap().clone();
    assert!(
        line.ends_with(&format!(
            r#""type":"label","frames":["{}"],"value":null}}"#,
            ids[0]
        )),
        "{line}"
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 15: a newer journal
// ---------------------------------------------------------------------------------------------

/// Acceptance 15 from the command line: after a journal line with `"v":2`, `decide`, `undo` and
/// `redo` exit 1 with `read_only_shoot` and "This shoot was saved by a newer Keepers. Update
/// Keepers to edit it."; `cull` (with a settings flag) still prints its document, prints the
/// message on stderr and journals nothing; the journal keeps its bytes.
#[test]
fn acceptance_15_a_newer_journal_makes_the_shoot_read_only() {
    let s = setup();
    let basic = gen_set("basic");
    let doc = run("cull", &basic, &["--json"], &s).ok().json();
    let shoot = doc["shoot_id"].as_str().unwrap().to_string();
    let id0 = frame_of(&doc, 0)["frame_id"].as_str().unwrap().to_string();
    let journal = s.journal(&shoot);
    let mut text = fs::read_to_string(&journal).unwrap();
    text.push_str(&format!(
        "{{\"v\":2,\"seq\":2,\"ts\":\"{FIXED_CLOCK}\",\"type\":\"flag\",\"frames\":[\"{id0}\"],\"value\":\"pick\",\"why\":\"later\"}}\n"
    ));
    fs::write(&journal, &text).unwrap();
    let before = fs::read(&journal).unwrap();

    run(
        "decide",
        &basic,
        &["--frame", "0", "--flag", "reject", "--json"],
        &s,
    )
    .assert_error("read_only_shoot", NEWER);
    run("undo", &basic, &["--json"], &s).assert_error("read_only_shoot", NEWER);
    run("redo", &basic, &["--json"], &s).assert_error("read_only_shoot", NEWER);
    let plain = run("decide", &basic, &["--frame", "0", "--flag", "reject"], &s);
    assert_eq!(plain.code, 1);
    assert!(plain.stderr.contains(NEWER), "{}", plain.stderr);

    let culled = run("cull", &basic, &["--keep", "50", "--json"], &s).ok();
    let doc = culled.json();
    assert_eq!(doc["schema"], "keepers.cull/1");
    assert_eq!(doc["settings_hash"], HASH_KEEP_50);
    assert!(
        culled.stderr_lines().contains(&NEWER),
        "stderr: {}",
        culled.stderr
    );
    assert_eq!(fs::read(&journal).unwrap(), before, "nothing journaled");
}

// ---------------------------------------------------------------------------------------------
// Acceptance 16 and 17: rebuilding, and journaling the settings
// ---------------------------------------------------------------------------------------------

/// Acceptance 16: on gen/bursts with one user decision, deleting the cache folder and
/// `index.sqlite` and running `analyse` again prints a byte-identical `keepers.cull/1`, the user's
/// decision included (the journal is the source of truth).
#[test]
fn acceptance_16_deleting_the_cache_and_the_index_gives_a_byte_identical_document() {
    let s = setup();
    let bursts = gen_set("bursts");
    run("analyse", &bursts, &["--json"], &s).ok();
    run("decide", &bursts, &["--frame", "3", "--flag", "pick"], &s).ok();
    let before = run("analyse", &bursts, &["--json"], &s).ok();
    let doc = before.json();
    assert_eq!(
        frame_of(&doc, 3)["decision"],
        decision("pick", 0, None, "user")
    );
    assert_eq!(doc["summary"]["user_decisions"], 1);

    let cache = s.data.join("cache");
    let index = s.data.join("index.sqlite");
    assert!(cache.is_dir(), "the cache lives in <data>/cache");
    assert!(index.is_file(), "the index is <data>/index.sqlite");
    fs::remove_dir_all(&cache).unwrap();
    fs::remove_file(&index).unwrap();
    let after = run("analyse", &bursts, &["--json"], &s).ok();
    assert_eq!(after.stdout, before.stdout);
    assert!(cache.is_dir() && index.is_file(), "both are rebuilt");
}

/// Acceptance 17 and Scope 9: the first `cull` journals one `cull_settings` line (the defaults,
/// hash 689dbfbc94876b60) and a second identical run none, printing the same document; a flag
/// journals a new line (`--keep 50`: 9250139881f9b343); a run without flags takes the journal's
/// last settings and journals nothing; a flag overrides only its own field (`--focus strict` over
/// keep 50: 9be5bfe4deb053c1).
#[test]
fn acceptance_17_cull_journals_its_settings_only_when_they_change() {
    let s = setup();
    let basic = gen_set("basic");
    let first = run("cull", &basic, &["--json"], &s).ok();
    let doc = first.json();
    assert_eq!(doc["settings_hash"], HASH_DEFAULTS);
    let journal = s.journal(doc["shoot_id"].as_str().unwrap());
    assert_eq!(journal_types(&journal), ["shoot", "cull_settings"]);
    assert_eq!(
        journal_lines(&journal)[1],
        format!(
            r#"{{"v":1,"seq":1,"ts":"{FIXED_CLOCK}","type":"cull_settings","settings":{DEFAULT_SETTINGS_LINE}}}"#
        )
    );
    let second = run("cull", &basic, &["--json"], &s).ok();
    assert_eq!(second.stdout, first.stdout);
    assert_eq!(count_type(&journal, "cull_settings"), 1);

    let keep = run("cull", &basic, &["--keep", "50", "--json"], &s)
        .ok()
        .json();
    assert_eq!(keep["settings_hash"], HASH_KEEP_50);
    assert_eq!(count_type(&journal, "cull_settings"), 2);
    let again = run("cull", &basic, &["--json"], &s).ok().json();
    assert_eq!(again["settings"]["keep_percent"], 50);
    assert_eq!(again["settings_hash"], HASH_KEEP_50);
    assert_eq!(count_type(&journal, "cull_settings"), 2);
    let strict = run("analyse", &basic, &["--focus", "strict", "--json"], &s)
        .ok()
        .json();
    assert_eq!(strict["settings"]["keep_percent"], 50);
    assert_eq!(strict["settings"]["focus"], "strict");
    assert_eq!(strict["settings_hash"], HASH_KEEP_50_STRICT);
    assert_eq!(count_type(&journal, "cull_settings"), 3);
}

/// Scope 9 and Design notes: `settings.json`'s `cull_defaults` is read field by field over the
/// defaults when the journal records no settings (`keep_percent` 50 alone: the defaults with keep
/// 50), and the journal's last settings win over it afterwards.
#[test]
fn settings_json_cull_defaults_apply_until_the_journal_records_settings() {
    let s = setup();
    let basic = gen_set("basic");
    fs::write(
        s.data.join("settings.json"),
        r#"{"version":1,"cull_defaults":{"keep_percent":50}}"#,
    )
    .unwrap();
    let doc = run("cull", &basic, &["--json"], &s).ok().json();
    assert_eq!(doc["settings_hash"], HASH_KEEP_50);
    let journal = s.journal(doc["shoot_id"].as_str().unwrap());
    assert_eq!(count_type(&journal, "cull_settings"), 1);
    fs::write(
        s.data.join("settings.json"),
        r#"{"version":1,"cull_defaults":{"keep_percent":20}}"#,
    )
    .unwrap();
    let doc = run("cull", &basic, &["--json"], &s).ok().json();
    assert_eq!(
        doc["settings_hash"], HASH_KEEP_50,
        "the journal's last settings win"
    );
    assert_eq!(count_type(&journal, "cull_settings"), 1);
}

// ---------------------------------------------------------------------------------------------
// Acceptance 18: errors
// ---------------------------------------------------------------------------------------------

/// Acceptance 18: the validation messages, exit 1 with `invalid_argument`, `{v}` the text given,
/// for `cull` and `analyse`, checked before the scan (a path that is not a folder still gets the
/// validation error); without `--json` the message goes to stderr.
#[test]
fn acceptance_18_settings_flags_out_of_range_exit_1_with_their_messages() {
    let s = setup();
    let basic = gen_set("basic");
    let cases: [(&[&str], &str); 7] = [
        (&["--keep", "0"], "keep must be between 1 and 100 (got 0)"),
        (
            &["--keep", "101"],
            "keep must be between 1 and 100 (got 101)",
        ),
        (
            &["--keep", "abc"],
            "keep must be between 1 and 100 (got abc)",
        ),
        (&["--min", "1.5"], "min must be between 0 and 1 (got 1.5)"),
        (&["--min=-0.1"], "min must be between 0 and 1 (got -0.1)"),
        (&["--min", "x"], "min must be between 0 and 1 (got x)"),
        (
            &["--focus", "blurry"],
            "unknown focus setting 'blurry' (use lenient, normal or strict)",
        ),
    ];
    for command in ["cull", "analyse"] {
        for (flags, message) in cases {
            let mut args = flags.to_vec();
            args.push("--json");
            run(command, &basic, &args, &s).assert_error("invalid_argument", message);
        }
    }
    let not_a_folder = basic.join("truth.toml");
    run("cull", &not_a_folder, &["--keep", "0", "--json"], &s)
        .assert_error("invalid_argument", "keep must be between 1 and 100 (got 0)");
    let plain = run("cull", &basic, &["--keep", "0"], &s);
    assert_eq!(plain.code, 1);
    assert!(
        plain
            .stderr
            .contains("keep must be between 1 and 100 (got 0)"),
        "{}",
        plain.stderr
    );
    assert!(
        !s.data.join("decisions").exists(),
        "nothing scanned or journaled"
    );
}

/// Acceptance 18: `decide --frame 999` (gen/basic has indices 0 to 2), an unknown frame id and a
/// value that is neither give "no frame {v} in this shoot" (exit 1, `invalid_argument`), and
/// nothing is journaled, even when another named frame exists.
#[test]
fn acceptance_18_decide_on_a_frame_not_in_the_shoot() {
    let s = setup();
    let basic = gen_set("basic");
    let doc = run("cull", &basic, &["--json"], &s).ok().json();
    let journal = s.journal(doc["shoot_id"].as_str().unwrap());
    let before = fs::read(&journal).unwrap();
    let unknown = "ffffffffffffffffffffffffffffffff";
    let cases: [(&[&str], &str); 4] = [
        (&["999"], "999"),
        (&[unknown], unknown),
        (&["abc"], "abc"),
        (&["0", "999"], "999"),
    ];
    for (frames, v) in cases {
        let mut args: Vec<&str> = Vec::new();
        for f in frames {
            args.push("--frame");
            args.push(f);
        }
        args.extend_from_slice(&["--flag", "pick", "--json"]);
        run("decide", &basic, &args, &s)
            .assert_error("invalid_argument", &format!("no frame {v} in this shoot"));
    }
    assert_eq!(fs::read(&journal).unwrap(), before, "nothing journaled");
}

/// Acceptance 18 and Design notes: an invalid `settings.json` (not JSON, or a `cull_defaults` value
/// out of range: keep 0, burst_gap_s 61, an unknown focus) exits 1 with `settings_invalid` and a
/// message starting "settings.json is not valid: ".
#[test]
fn acceptance_18_an_invalid_settings_json_gives_settings_invalid() {
    let basic = gen_set("basic");
    for text in [
        "{not json",
        r#"{"cull_defaults":{"keep_percent":0}}"#,
        r#"{"cull_defaults":{"burst_gap_s":61}}"#,
        r#"{"cull_defaults":{"focus":"blurry"}}"#,
    ] {
        let s = setup();
        fs::write(s.data.join("settings.json"), text).unwrap();
        let r = run("cull", &basic, &["--json"], &s);
        assert_eq!(r.code, 1, "{text}: stdout {}", r.stdout);
        let doc = r.json();
        assert_eq!(doc["schema"], "keepers.error/1", "{text}");
        assert_eq!(doc["code"], "settings_invalid", "{text}");
        assert!(
            doc["message"]
                .as_str()
                .unwrap()
                .starts_with("settings.json is not valid: "),
            "{text}: {doc}"
        );
    }
}

/// Acceptance 18: a journal that cannot be written (made read-only after the first `cull`) makes
/// `decide` and a `cull` that must journal new settings exit 1 with `journal_write_failed` and
/// "The decision journal could not be read or written: {error}."; the journal keeps its bytes.
#[test]
fn acceptance_18_a_journal_that_cannot_be_written_gives_journal_write_failed() {
    let s = setup();
    let basic = gen_set("basic");
    let doc = run("cull", &basic, &["--json"], &s).ok().json();
    let journal = s.journal(doc["shoot_id"].as_str().unwrap());
    let before = fs::read(&journal).unwrap();
    let original = fs::metadata(&journal).unwrap().permissions();
    let mut read_only = original.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&journal, read_only).unwrap();

    let check = |r: Run, what: &str| {
        assert_eq!(
            r.code, 1,
            "{what}: stdout {}\nstderr {}",
            r.stdout, r.stderr
        );
        let doc = r.json();
        assert_eq!(doc["schema"], "keepers.error/1", "{what}");
        assert_eq!(doc["code"], "journal_write_failed", "{what}");
        let message = doc["message"].as_str().unwrap();
        assert!(
            message.starts_with(JOURNAL_IO) && message.ends_with('.'),
            "{what}: {message}"
        );
    };
    check(
        run(
            "decide",
            &basic,
            &["--frame", "0", "--flag", "pick", "--json"],
            &s,
        ),
        "decide",
    );
    check(
        run("cull", &basic, &["--keep", "50", "--json"], &s),
        "cull --keep 50",
    );
    fs::set_permissions(&journal, original).unwrap();
    assert_eq!(fs::read(&journal).unwrap(), before);
}

// ---------------------------------------------------------------------------------------------
// Acceptance 19: originals untouched
// ---------------------------------------------------------------------------------------------

/// Acceptance 19 (the snapshot rule of `originals_untouched.rs`): a copy of wedding-mini keeps
/// every file's size, modification time and bytes, and nothing is added beside them, after
/// `analyse`, `decide` (a flag, stars, a label), `undo`, `redo` and `cull` with other settings.
#[test]
fn acceptance_19_analyse_and_decide_leave_the_originals_untouched() {
    let s = setup();
    let shoot = s.tmp.path().join("wedding");
    copy_files(&gen_set("wedding-mini"), &shoot, |_| true);
    let before = snapshot(&shoot);
    run("analyse", &shoot, &["--json"], &s).ok();
    run("decide", &shoot, &["--frame", "5", "--flag", "pick"], &s).ok();
    run(
        "decide",
        &shoot,
        &["--frame", "0", "--frame", "1", "--stars", "4"],
        &s,
    )
    .ok();
    run("decide", &shoot, &["--frame", "2", "--label", "blue"], &s).ok();
    run("undo", &shoot, &[], &s).ok();
    run("redo", &shoot, &[], &s).ok();
    run(
        "cull",
        &shoot,
        &["--keep", "50", "--per", "shoot", "--json"],
        &s,
    )
    .ok();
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
// Design notes: a frame without scores
// ---------------------------------------------------------------------------------------------

/// "A frame without scores (its preview did not decode) takes no part in the cull": after a scan
/// of a copy of gen/basic, IMG_0002.jpg (index 1 by DateTimeOriginal, gen/basic/truth.toml) is
/// overwritten with seeded bytes of the same length and given back its modification time, so the
/// next scan keeps the frame and scoring cannot decode its preview. The cull then lists it with
/// null components and composite, the single reason `not_analysed`, an automatic `none`, and the
/// `preview_decode_failed` error; the two other frames are culled.
#[test]
fn a_frame_whose_preview_does_not_decode_is_not_analysed() {
    let s = setup();
    let shoot = s.tmp.path().join("basic");
    copy_files(&gen_set("basic"), &shoot, |name| name.ends_with(".jpg"));
    run("scan", &shoot, &["--json"], &s).ok();

    let target = shoot.join("IMG_0002.jpg");
    let modified = fs::metadata(&target).unwrap().modified().unwrap();
    let len = fs::metadata(&target).unwrap().len() as usize;
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let noise: Vec<u8> = (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 56) as u8
        })
        .collect();
    fs::write(&target, &noise).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&target)
        .unwrap()
        .set_modified(modified)
        .unwrap();

    let doc = run("cull", &shoot, &["--json"], &s).ok().json();
    let frame = frame_of(&doc, 1);
    assert_eq!(frame["path"], "IMG_0002.jpg");
    assert_eq!(frame["components"], Value::Null);
    assert_eq!(frame["composite"], Value::Null);
    assert_eq!(
        frame["auto"],
        json!({"flag": "none", "reasons": [{"code": "not_analysed", "text": "could not be analysed"}]})
    );
    assert_eq!(frame["decision"], decision("none", 0, None, "auto"));
    let errors = doc["errors"].as_array().unwrap();
    assert!(
        errors
            .iter()
            .any(|e| e["path"] == "IMG_0002.jpg" && e["code"] == "preview_decode_failed"),
        "{errors:?}"
    );
    for index in [0, 2] {
        let other = frame_of(&doc, index);
        assert!(other["components"].is_object(), "{other}");
        assert!(
            !codes(other).contains(&"not_analysed".to_string()),
            "{other}"
        );
    }
    assert_eq!(doc["summary"]["frames"], 3);
}

/// Further decisions: a shoot without frames prints an empty document and writes nothing, so no
/// decision journal and no shoot cache appear in the data folder (the document itself is the
/// `no-usable-frame` golden case).
#[test]
fn a_shoot_without_frames_writes_no_journal_and_no_cache() {
    let s = setup();
    let broken = gen_set("containers").join("broken");
    let doc = run("cull", &broken, &["--json"], &s).ok().json();
    assert_eq!(doc["frames"], json!([]));
    assert_eq!(doc["errors"].as_array().unwrap().len(), 4);
    let journals = fs::read_dir(s.data.join("decisions"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(journals, 0, "no decision journal is written");
    let caches = fs::read_dir(s.data.join("cache").join("shoots"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(caches, 0, "no shoot cache is opened");
}
