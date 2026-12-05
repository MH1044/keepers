//! Module 06 (culling UI): the host commands, their events and the `keepers` image protocol,
//! called without a window through `keepers_app::commands` and `keepers_app::protocol::respond`
//! on the generated `wedding-mini` set. These are the host parts of acceptance tests 5, 6, 7, 8,
//! 9, 12 and 15 of `docs/modules/06-culling-ui.md`; each test names the bullets it covers.
//!
//! Expected values come from the specification (codes, messages, shapes, the rules of "Shoot
//! behaviour in the core") and from `tests/fixtures/gen/wedding-mini/truth.toml` (frame count,
//! frame ids, file names, bursts and their best frames, scenes, and the flags, reasons and ranks
//! of the automatic cull at the default settings). Inputs are built with `serde_json::from_value`
//! and results read through `serde_json::to_value` by field name, so these tests depend on the
//! JSON the window receives, not on Rust field types. Every count compares exactly; settings are
//! stored and echoed, never computed, so they compare exactly too.
//!
//! Each test has its own temporary data root. Analysing wedding-mini takes a while in a debug
//! build, so only two tests start an analysis: one runs it to the end, one cancels it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use keepers_app::commands;
use keepers_app::protocol::respond;
use keepers_app::state::{AppConfig, AppState, EventSink, RecordingSink};
use keepers_core::ingest::{FrameId, ShootId};
use keepers_core::paths::DataDir;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tempfile::TempDir;

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

/// How long a job may take before a test gives up; an analysis of wedding-mini in a debug build
/// takes a small fraction of it.
const JOB_TIMEOUT: Duration = Duration::from_secs(600);

const PROGRESS: &str = "keepers://progress";
const JOB_DONE: &str = "keepers://job-done";

/// 32 lowercase hex digits that are no shoot and no frame of any fixture.
const UNKNOWN_ID: &str = "0123456789abcdef0123456789abcdef";

/// The analysis stages of "Shoot behaviour in the core".
const ANALYSIS_STAGES: [&str; 4] = ["scan", "score", "faces", "group"];

fn repository_root() -> PathBuf {
    let mut dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    while !dir
        .join("tests")
        .join("fixtures")
        .join("gen.sha256")
        .is_file()
    {
        assert!(
            dir.pop(),
            "the repository root (the folder holding tests/fixtures/gen.sha256) was not found \
             above the crate"
        );
    }
    dir
}

/// The generated `wedding-mini` set (read only), or a failure that says how to generate it.
fn wedding_mini() -> PathBuf {
    let dir = repository_root()
        .join("tests")
        .join("fixtures")
        .join("gen")
        .join("wedding-mini");
    assert!(
        dir.join("truth.toml").is_file(),
        "tests/fixtures/gen/wedding-mini is missing; run the fixture generator: \
         cargo run -p keepers-fixtures -- --out tests/fixtures/gen --seed 1"
    );
    dir
}

/// What these tests read of `wedding-mini/truth.toml` (other keys are ignored).
#[derive(Deserialize)]
struct Truth {
    shoot_id: String,
    frame_count: u64,
    width: u64,
    height: u64,
    exif: TruthExif,
    frame: Vec<TruthFrame>,
    expected: TruthExpected,
}

#[derive(Deserialize)]
struct TruthExif {
    make: String,
    model: String,
    orientation: u64,
}

/// A filter object and the truth.toml predicate that says which frames it keeps.
type FilterCase = (Value, fn(&TruthFrame) -> bool);

#[derive(Deserialize)]
struct TruthFrame {
    index: u64,
    file: String,
    frame_id: String,
    scene: String,
    burst: Option<String>,
    expected_flag: String,
    expected_reasons: Vec<String>,
    expected_rank: Option<u64>,
    expected_best: Option<u64>,
}

#[derive(Deserialize)]
struct TruthExpected {
    grouping: String,
    settings: String,
    pick: u64,
    reject: u64,
    none: u64,
}

fn truth() -> Truth {
    let path = wedding_mini().join("truth.toml");
    let text =
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("{} reads: {e}", path.display()));
    let truth: Truth =
        toml::from_str(&text).unwrap_or_else(|e| panic!("wedding-mini/truth.toml parses: {e}"));
    assert_eq!(truth.frame.len() as u64, truth.frame_count);
    for (position, f) in truth.frame.iter().enumerate() {
        assert_eq!(
            f.index, position as u64,
            "truth.toml lists frames in index order"
        );
    }
    truth
}

impl Truth {
    fn frame(&self, index: u64) -> &TruthFrame {
        self.frame
            .iter()
            .find(|f| f.index == index)
            .unwrap_or_else(|| panic!("truth.toml has no frame {index}"))
    }

    fn id(&self, index: u64) -> String {
        self.frame(index).frame_id.clone()
    }

    /// Frames carrying the same `burst` value form one group: its members in index order.
    fn bursts(&self) -> BTreeMap<String, Vec<u64>> {
        let mut bursts: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for f in &self.frame {
            if let Some(burst) = &f.burst {
                bursts.entry(burst.clone()).or_default().push(f.index);
            }
        }
        bursts
    }

    /// The best frame of a burst: the one its other members name as `expected_best`.
    fn best_of(&self, burst: &str) -> u64 {
        let named: BTreeSet<u64> = self
            .frame
            .iter()
            .filter(|f| f.burst.as_deref() == Some(burst))
            .filter_map(|f| f.expected_best)
            .collect();
        assert_eq!(named.len(), 1, "the members of {burst} name one best frame");
        named.first().copied().expect("one best frame")
    }

    /// The best frame of every burst.
    fn bests(&self) -> BTreeSet<u64> {
        self.bursts().keys().map(|b| self.best_of(b)).collect()
    }

    /// `(index, group_size)` of the rows `frames_page` gives with `collapse_groups` for the frames
    /// `keep` matches: a burst not in `expand` shows one row, its best frame when that matches,
    /// else its lowest-index matching member, with the burst's member count; every other row has
    /// no group size.
    fn collapsed(
        &self,
        keep: impl Fn(&TruthFrame) -> bool,
        expand: &[&str],
    ) -> Vec<(u64, Option<u64>)> {
        let bursts = self.bursts();
        let mut rows = Vec::new();
        for f in self.frame.iter().filter(|f| keep(f)) {
            let Some(burst) = f.burst.as_deref().filter(|b| !expand.contains(b)) else {
                rows.push((f.index, None));
                continue;
            };
            let members = &bursts[burst];
            let matching: Vec<u64> = members
                .iter()
                .copied()
                .filter(|&i| keep(self.frame(i)))
                .collect();
            let best = self.best_of(burst);
            let shown = if matching.contains(&best) {
                best
            } else {
                matching[0]
            };
            if shown == f.index {
                rows.push((f.index, Some(members.len() as u64)));
            }
        }
        rows
    }

    /// The automatic flag of every frame, in index order, at `keep_percent` with the other
    /// settings at their defaults, by module 05's rule: rejects do not depend on the keep
    /// target; a ranked candidate is a pick when its rank is within its scene's
    /// `K = max(1, round_half_up(keep_percent × n / 100))`, n every frame of the scene, else none.
    fn flags_at(&self, keep_percent: u64) -> Vec<&'static str> {
        let mut scene_size: BTreeMap<&str, u64> = BTreeMap::new();
        for f in &self.frame {
            *scene_size.entry(f.scene.as_str()).or_default() += 1;
        }
        self.frame
            .iter()
            .map(|f| {
                let k = ((keep_percent * scene_size[f.scene.as_str()] + 50) / 100).max(1);
                if f.expected_flag == "reject" {
                    "reject"
                } else if f.expected_rank.is_some_and(|rank| rank <= k) {
                    "pick"
                } else {
                    "none"
                }
            })
            .collect()
    }
}

/// The default cull settings as truth.toml records them.
fn default_settings(truth: &Truth) -> Value {
    serde_json::from_str(&truth.expected.settings).expect("expected.settings is JSON")
}

/// The `[[model]]` rows of the registry compiled into the core, in file order.
fn registry_models() -> Vec<Value> {
    let path = repository_root()
        .join("crates")
        .join("keepers-core")
        .join("registry")
        .join("models.toml");
    let text =
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("{} reads: {e}", path.display()));
    let table: toml::Table =
        toml::from_str(&text).unwrap_or_else(|e| panic!("models.toml parses: {e}"));
    to_json(&table)["model"]
        .as_array()
        .expect("models.toml has [[model]] rows")
        .clone()
}

fn to_json<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("serialises to JSON")
}

/// A command's result as JSON: the value, or the `ApiError`.
fn json_result<T: Serialize, E: Serialize>(result: Result<T, E>) -> Result<Value, Value> {
    result.as_ref().map(to_json).map_err(to_json)
}

/// An argument built from its JSON shape, as the window sends it.
fn input<T: DeserializeOwned>(value: Value) -> T {
    let text = value.to_string();
    serde_json::from_value(value).unwrap_or_else(|e| panic!("{text} deserialises: {e}"))
}

fn ok(what: &str, result: Result<Value, Value>) -> Value {
    result.unwrap_or_else(|e| panic!("{what} failed with {e}"))
}

/// The error of a call that must fail: an `ApiError` with `code` and a message.
fn fails(what: &str, result: Result<Value, Value>, code: &str) -> Value {
    let err = match result {
        Ok(value) => panic!("{what} should fail with {code}, it gave {value}"),
        Err(err) => err,
    };
    assert_eq!(err["code"], code, "{what}: the error code of {err}");
    assert!(
        err["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{what}: the error {err} has a message"
    );
    err
}

/// As `fails`, with the exact message.
fn fails_with(what: &str, result: Result<Value, Value>, code: &str, message: &str) -> Value {
    let err = fails(what, result, code);
    assert_eq!(err["message"], message, "{what}: the error message");
    err
}

/// `value` with `key` set to `to`.
fn with(value: &Value, key: &str, to: Value) -> Value {
    let mut changed = value.clone();
    changed[key] = to;
    changed
}

fn rows(page: &Value) -> &Vec<Value> {
    page["rows"].as_array().expect("rows is a list")
}

fn indexes(page: &Value) -> Vec<u64> {
    rows(page)
        .iter()
        .map(|r| r["index"].as_u64().expect("a row has an index"))
        .collect()
}

/// `(index, group_size)` of every row of a page.
fn index_and_size(page: &Value) -> Vec<(u64, Option<u64>)> {
    rows(page)
        .iter()
        .map(|r| {
            (
                r["index"].as_u64().expect("a row has an index"),
                r["group_size"].as_u64(),
            )
        })
        .collect()
}

/// The effective flag of every row of a page.
fn flags(page: &Value) -> Vec<String> {
    rows(page)
        .iter()
        .map(|r| {
            r["decision"]["flag"]
                .as_str()
                .expect("a row has a flag")
                .to_string()
        })
        .collect()
}

/// The settings of the journal's last `cull_settings` line.
fn last_cull_settings(journal: &Path) -> Value {
    let text =
        fs::read_to_string(journal).unwrap_or_else(|e| panic!("{} reads: {e}", journal.display()));
    text.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| event["type"] == "cull_settings")
        .map(|event| event["settings"].clone())
        .unwrap_or_else(|| panic!("{} has no cull_settings line", journal.display()))
}

// --- Acceptance 9: the JSON of every result has the keys of its sample ------------------------

/// `app/src/fixtures/types.json`: one sample object of each result type, by type name.
fn samples() -> Value {
    let path = repository_root()
        .join("app")
        .join("src")
        .join("fixtures")
        .join("types.json");
    let text =
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("{} reads: {e}", path.display()));
    serde_json::from_str(&text).expect("types.json parses")
}

/// `actual` has exactly the keys of the sample of `type_name`, recursively into objects present
/// on both sides (except inside `reason` and `reasons`, whose fields depend on the code) and
/// into the first element of arrays that are non-empty on both sides.
fn assert_shape(samples: &Value, type_name: &str, actual: &Value) {
    let sample = samples
        .get(type_name)
        .unwrap_or_else(|| panic!("app/src/fixtures/types.json has no {type_name}"));
    assert!(
        actual.is_object(),
        "a {type_name} is a JSON object, got {actual}"
    );
    let mut problems = Vec::new();
    same_keys(type_name, sample, actual, &mut problems);
    assert!(
        problems.is_empty(),
        "the JSON of a {type_name} does not have the keys of its sample in \
         app/src/fixtures/types.json:\n{}\n(got {actual})",
        problems.join("\n")
    );
}

fn same_keys(at: &str, sample: &Value, actual: &Value, problems: &mut Vec<String>) {
    match (sample, actual) {
        (Value::Object(want), Value::Object(got)) => {
            let want_keys: BTreeSet<&str> = want.keys().map(String::as_str).collect();
            let got_keys: BTreeSet<&str> = got.keys().map(String::as_str).collect();
            if want_keys != got_keys {
                let missing: Vec<&&str> = want_keys.difference(&got_keys).collect();
                let extra: Vec<&&str> = got_keys.difference(&want_keys).collect();
                problems.push(format!(
                    "{at}: missing {missing:?}, not in the sample {extra:?}"
                ));
            }
            for (key, want_value) in want {
                if key == "reason" || key == "reasons" {
                    continue;
                }
                if let Some(got_value) = got.get(key) {
                    same_keys(&format!("{at}.{key}"), want_value, got_value, problems);
                }
            }
        }
        (Value::Array(want), Value::Array(got)) => {
            if let (Some(want_first), Some(got_first)) = (want.first(), got.first()) {
                same_keys(&format!("{at}[0]"), want_first, got_first, problems);
            }
        }
        _ => {}
    }
}

/// Every element of a list result has the keys of the sample of `type_name`.
fn assert_each_shape(samples: &Value, type_name: &str, list: &Value) {
    let items = list
        .as_array()
        .unwrap_or_else(|| panic!("a list of {type_name} is a JSON array, got {list}"));
    for item in items {
        assert_shape(samples, type_name, item);
    }
}

// --- The host under test ---------------------------------------------------------------------

/// An `AppState` over a fresh data root, with the events it sends recorded.
struct Host {
    state: AppState,
    sink: Arc<RecordingSink>,
    data: DataDir,
    /// Dropped last, after the state has let go of its files.
    tmp: TempDir,
}

impl Host {
    /// `AppConfig::for_data_root` on an empty data root, with `analyse_on_open` off (analyses
    /// start through `analysis_start`); `settings` is written to `settings.json` first when given.
    fn new(settings: Option<&Value>) -> Host {
        let tmp = tempfile::tempdir().expect("a temporary folder");
        let root = tmp.path().join("data");
        fs::create_dir_all(&root).expect("the data root is created");
        if let Some(settings) = settings {
            let text = serde_json::to_string_pretty(settings).expect("settings serialise");
            fs::write(root.join("settings.json"), text).expect("settings.json is written");
        }
        let config = AppConfig {
            analyse_on_open: false,
            ..AppConfig::for_data_root(&root)
        };
        let sink = Arc::new(RecordingSink::default());
        let events: Arc<dyn EventSink> = sink.clone();
        Host {
            state: AppState::new(config, events),
            sink,
            data: DataDir::under(root),
            tmp,
        }
    }

    fn open(&self, folder: &Path) -> Result<Value, Value> {
        let path = folder.to_str().expect("the folder path is UTF-8");
        json_result(commands::shoot_open(&self.state, path))
    }

    /// Opens wedding-mini and returns its shoot id.
    fn open_wedding_mini(&self) -> String {
        let opened = ok("shoot_open", self.open(&wedding_mini()));
        opened["shoot_id"]
            .as_str()
            .expect("shoot_id is a string")
            .to_string()
    }

    fn status(&self, shoot: &str) -> Result<Value, Value> {
        json_result(commands::shoot_status(&self.state, shoot))
    }

    /// The first page of up to 500 rows.
    fn page(&self, shoot: &str, filter: Value, collapse: bool, expand: &[&str]) -> Value {
        ok(
            "frames_page",
            self.page_at(shoot, 0, 500, filter, collapse, expand),
        )
    }

    fn page_at(
        &self,
        shoot: &str,
        offset: u32,
        limit: u32,
        filter: Value,
        collapse: bool,
        expand: &[&str],
    ) -> Result<Value, Value> {
        let expand: Vec<String> = expand.iter().map(|g| g.to_string()).collect();
        json_result(commands::frames_page(
            &self.state,
            shoot,
            offset,
            limit,
            &input(filter),
            collapse,
            &expand,
        ))
    }

    fn decide(&self, shoot: &str, frames: &[String], change: Value) -> Result<Value, Value> {
        json_result(commands::decision_set(
            &self.state,
            shoot,
            frames,
            &input(change),
        ))
    }

    fn undo(&self, shoot: &str) -> Result<Value, Value> {
        json_result(commands::decision_undo(&self.state, shoot))
    }

    fn redo(&self, shoot: &str) -> Result<Value, Value> {
        json_result(commands::decision_redo(&self.state, shoot))
    }

    fn cull_get(&self, shoot: &str) -> Result<Value, Value> {
        json_result(commands::cull_get(&self.state, shoot))
    }

    fn cull_set(&self, shoot: &str, settings: Value) -> Result<Value, Value> {
        json_result(commands::cull_set(&self.state, shoot, &input(settings)))
    }

    fn analysis_start(&self, shoot: &str) -> Result<Value, Value> {
        json_result(commands::analysis_start(&self.state, shoot))
    }

    fn job_cancel(&self, job: &str) -> Result<Value, Value> {
        json_result(commands::job_cancel(&self.state, job))
    }

    fn recent(&self) -> Value {
        ok(
            "shoot_recent",
            json_result(commands::shoot_recent(&self.state)),
        )
    }

    fn settings_get(&self) -> Value {
        ok(
            "settings_get",
            json_result(commands::settings_get(&self.state)),
        )
    }

    fn settings_set(&self, settings: Value) -> Result<Value, Value> {
        json_result(commands::settings_set(&self.state, &input(settings)))
    }

    /// The `keepers://job-done` payload of `job`.
    fn wait(&self, job: &str) -> Value {
        self.sink
            .wait_job_done(job, JOB_TIMEOUT)
            .unwrap_or_else(|| {
                panic!(
                    "job {job} did not finish within {} s",
                    JOB_TIMEOUT.as_secs()
                )
            })
    }

    /// The payloads of the `event` events of `job`, in the order they were sent.
    fn events_of(&self, event: &str, job: &str) -> Vec<Value> {
        self.sink
            .events()
            .into_iter()
            .filter(|(name, payload)| name == event && payload["job_id"] == job)
            .map(|(_, payload)| payload)
            .collect()
    }

    fn journal(&self, shoot: &str) -> PathBuf {
        self.data.journal_path(&ShootId(shoot.to_string()))
    }
}

/// Makes a file read-only and gives it back its permissions when dropped, so the temporary
/// folder can be removed afterwards.
struct ReadOnly {
    path: PathBuf,
    original: fs::Permissions,
}

impl ReadOnly {
    fn set(path: &Path) -> ReadOnly {
        let original = fs::metadata(path)
            .unwrap_or_else(|e| panic!("{} has metadata: {e}", path.display()))
            .permissions();
        let mut read_only = original.clone();
        read_only.set_readonly(true);
        fs::set_permissions(path, read_only)
            .unwrap_or_else(|e| panic!("{} is made read-only: {e}", path.display()));
        ReadOnly {
            path: path.to_path_buf(),
            original,
        }
    }
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.path, self.original.clone());
    }
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

/// Acceptance 12 (host part): with an empty data directory `models_status` lists every model of
/// the registry, in registry order, none installed or verified. Acceptance 9: `ModelStatus` and
/// `AppInfo` have the keys of their samples; `app_info` offers the CPU and opens nothing on
/// start.
#[test]
fn acceptance_12_models_status_lists_every_registry_model_not_installed() {
    let samples = samples();
    let host = Host::new(None);
    let models = to_json(&commands::models_status(&host.state));
    let listed = models.as_array().expect("models_status gives a list");
    let registry = registry_models();
    assert_eq!(listed.len(), registry.len(), "one row per registry model");
    for (got, want) in listed.iter().zip(&registry) {
        assert_shape(&samples, "ModelStatus", got);
        for key in ["id", "task", "group", "size_bytes", "licence"] {
            assert_eq!(got[key], want[key], "{key} of {}", want["id"]);
        }
        assert_eq!(
            got["installed"],
            json!(false),
            "{} is not installed",
            want["id"]
        );
        assert_eq!(
            got["verified"],
            json!(false),
            "{} is not verified",
            want["id"]
        );
    }

    let info = to_json(&commands::app_info(&host.state));
    assert_shape(&samples, "AppInfo", &info);
    assert!(
        info["version"].as_str().is_some_and(|v| !v.is_empty()),
        "app_info has a version: {info}"
    );
    assert_eq!(info["models"], models, "app_info lists the same models");
    assert_eq!(info["accelerators"], json!(["cpu"]));
    assert_eq!(
        info["open_on_start"],
        Value::Null,
        "nothing is opened on start"
    );
}

/// Acceptance 5, 8 (host part), 9 (host part) and 12 (host part), around the one analysis these
/// tests run to the end: `frames_page` lists 40 frames right after `shoot_open`; `limit: 501` is
/// `invalid_argument`; `cull_set` is `not_ready` until the analysis has finished; afterwards the
/// faces checks report `models_missing` and the page still lists 40 frames, with the flags and
/// reasons of truth.toml; `collapse_groups` folds each burst into one row and a group in
/// `expand` adds its members back; `cull_set` returns the changed count and the new settings,
/// records them and keeps a user decision; every result and event payload has the keys of its
/// sample.
#[test]
fn acceptance_5_8_9_12_analysis_pages_groups_and_culls_wedding_mini() {
    let truth = truth();
    let samples = samples();
    let host = Host::new(None);
    let n = truth.frame_count;
    let defaults = default_settings(&truth);

    // --- Right after shoot_open (acceptance 5).
    let opened = ok("shoot_open", host.open(&wedding_mini()));
    assert_shape(&samples, "ShootOpened", &opened);
    assert_eq!(opened["shoot_id"], truth.shoot_id.as_str());
    assert_eq!(
        opened["name"], "wedding-mini",
        "the folder's last path component"
    );
    assert_eq!(opened["frame_count"], n);
    assert_eq!(opened["matched"], "new");
    assert_eq!(opened["job_id"], Value::Null, "analyse_on_open is off");
    let shoot = truth.shoot_id.clone();

    let status = ok("shoot_status", host.status(&shoot));
    assert_shape(&samples, "ShootStatus", &status);
    assert_eq!(status["shoot_id"], shoot.as_str());
    assert_eq!(status["name"], "wedding-mini");
    assert_eq!(status["frame_count"], n);
    assert_eq!(status["analysed"], json!(false));
    assert_eq!(status["read_only"], json!(false));
    assert_eq!(
        status["errors"],
        json!([]),
        "every frame of wedding-mini reads"
    );
    for key in ["job_id", "faces", "similarity", "grouping"] {
        assert_eq!(status[key], Value::Null, "{key} before any analysis");
    }
    assert!(
        status["root_path"]
            .as_str()
            .is_some_and(|p| p.ends_with("wedding-mini")),
        "root_path is the opened folder: {status}"
    );

    let page = host.page(&shoot, json!({}), false, &[]);
    assert_shape(&samples, "FramesPage", &page);
    assert_eq!(page["total"], n, "total right after shoot_open");
    assert_eq!(page["frames"], n);
    assert_eq!(rows(&page).len() as u64, n);
    for (row, f) in rows(&page).iter().zip(&truth.frame) {
        let at = format!("frame {}", f.index);
        assert_eq!(row["index"], f.index, "{at}");
        assert_eq!(row["frame_id"], f.frame_id.as_str(), "{at}");
        assert_eq!(
            row["path"],
            f.file.as_str(),
            "{at}: path relative to the folder"
        );
        assert_eq!(
            row["auto_flag"], "none",
            "{at}: no automatic flag before analysis"
        );
        assert_eq!(
            row["reason"],
            Value::Null,
            "{at}: no reason before analysis"
        );
        assert_eq!(
            row["decision"],
            json!({"flag": "none", "stars": 0, "label": null, "source": "auto"}),
            "{at}"
        );
        assert_eq!(
            row["thumb"],
            json!(true),
            "{at}: the scan made its thumbnail"
        );
    }
    let folded = host.page(&shoot, json!({}), true, &[]);
    assert_eq!(folded["total"], n, "no groups are known before an analysis");

    // limit above 500 (acceptance 5) and min_stars above 5.
    let err = fails_with(
        "frames_page with limit 501",
        host.page_at(&shoot, 0, 501, json!({}), false, &[]),
        "invalid_argument",
        "limit must be at most 500",
    );
    assert_shape(&samples, "ApiError", &err);
    fails_with(
        "frames_page with min_stars 6",
        host.page_at(&shoot, 0, 500, json!({"min_stars": 6}), false, &[]),
        "invalid_argument",
        "min_stars must be between 0 and 5",
    );

    // cull_set before the analysis (acceptance 8).
    let current = ok("cull_get", host.cull_get(&shoot));
    assert_shape(&samples, "CullSettings", &current);
    assert_eq!(current, defaults, "the default cull settings of truth.toml");
    assert_eq!(status["settings"], defaults);
    let ten = with(&defaults, "keep_percent", json!(10));
    fails_with(
        "cull_set before the analysis",
        host.cull_set(&shoot, ten.clone()),
        "not_ready",
        "Available when analysis finishes.",
    );

    // --- The analysis: one per shoot at a time, and the cull waits for it.
    let started = ok("analysis_start", host.analysis_start(&shoot));
    assert_shape(&samples, "JobStarted", &started);
    let job = started["job_id"]
        .as_str()
        .expect("job_id is a string")
        .to_string();
    fails_with(
        "a second analysis_start while one runs",
        host.analysis_start(&shoot),
        "job_running",
        "That is already running.",
    );
    fails_with(
        "cull_set while the analysis runs",
        host.cull_set(&shoot, ten.clone()),
        "not_ready",
        "Available when analysis finishes.",
    );
    let running = ok("shoot_status", host.status(&shoot));
    assert_eq!(
        running["job_id"],
        job.as_str(),
        "shoot_status names the running analysis"
    );

    let done = host.wait(&job);
    assert_shape(&samples, "JobDone", &done);
    assert_eq!(
        done,
        json!({"job_id": job, "ok": true, "error": null, "export": null})
    );
    assert_eq!(
        host.events_of(JOB_DONE, &job).len(),
        1,
        "one keepers://job-done event for the analysis"
    );

    // Progress events carry the core's stage names, each stage starting at done 0.
    let progress = host.events_of(PROGRESS, &job);
    assert!(!progress.is_empty(), "the analysis sent progress events");
    let mut stages = BTreeSet::new();
    for event in &progress {
        assert_shape(&samples, "ProgressEvent", event);
        let stage = event["stage"]
            .as_str()
            .expect("stage is a string")
            .to_string();
        assert!(
            ANALYSIS_STAGES.contains(&stage.as_str()),
            "an analysis stage: {event}"
        );
        let done = event["done"].as_u64().expect("done is a count");
        let total = event["total"].as_u64().expect("total is a count");
        assert!(done <= total, "done is at most total: {event}");
        if stages.insert(stage) {
            assert_eq!(done, 0, "a stage starts at done 0: {event}");
        }
    }
    for stage in ["scan", "score"] {
        assert!(
            stages.contains(stage),
            "the analysis reports its {stage} stage"
        );
    }

    // --- After the analysis, with no models installed (acceptance 12).
    let status = ok("shoot_status", host.status(&shoot));
    assert_shape(&samples, "ShootStatus", &status);
    assert_eq!(status["analysed"], json!(true));
    assert_eq!(status["job_id"], Value::Null, "no job runs any more");
    assert_eq!(status["faces"], "models_missing");
    assert_eq!(status["similarity"], "model_missing");
    assert_eq!(status["grouping"], truth.expected.grouping.as_str());
    assert_eq!(status["errors"], json!([]));
    assert_eq!(
        status["summary"],
        json!({
            "frames": n,
            "pick": truth.expected.pick,
            "reject": truth.expected.reject,
            "none": truth.expected.none,
            "user_decisions": 0,
        }),
        "the summary of truth.toml at the default settings"
    );
    assert_eq!(status["settings"], defaults);

    // The page still lists 40 frames, with the flags and first reasons of truth.toml.
    let bests = truth.bests();
    let page = host.page(&shoot, json!({}), false, &[]);
    assert_shape(&samples, "FramesPage", &page);
    assert_eq!(page["total"], n, "frames_page still lists every frame");
    assert_eq!(page["frames"], n);
    assert_eq!(page["picks"], truth.expected.pick);
    assert_eq!(page["rejects"], truth.expected.reject);
    assert_eq!(rows(&page).len() as u64, n);
    for (row, f) in rows(&page).iter().zip(&truth.frame) {
        let at = format!("frame {}", f.index);
        assert_eq!(row["index"], f.index, "{at}");
        assert_eq!(
            row["auto_flag"],
            f.expected_flag.as_str(),
            "{at}: automatic flag"
        );
        assert_eq!(
            row["decision"],
            json!({"flag": f.expected_flag, "stars": 0, "label": null, "source": "auto"}),
            "{at}"
        );
        assert_eq!(
            row["reason"]["code"],
            f.expected_reasons[0].as_str(),
            "{at}: the first automatic reason"
        );
        assert!(
            row["reason"]["text"]
                .as_str()
                .is_some_and(|t| !t.is_empty()),
            "{at}: the reason has a text"
        );
        assert_eq!(row["group"], json!(f.burst), "{at}: its group");
        assert_eq!(
            row["group_size"],
            Value::Null,
            "{at}: groups are not collapsed"
        );
        assert_eq!(
            row["best"],
            json!(bests.contains(&f.index)),
            "{at}: the best frame of its group"
        );
        assert_eq!(row["faces"], Value::Null, "{at}: faces were not checked");
        assert_eq!(
            row["eyes_closed"],
            Value::Null,
            "{at}: faces were not checked"
        );
    }

    // collapse_groups (acceptance 5): 40 minus, for each burst, its size minus one.
    let bursts = truth.bursts();
    let folded_total = n - bursts
        .values()
        .map(|members| members.len() as u64 - 1)
        .sum::<u64>();
    let folded = host.page(&shoot, json!({}), true, &[]);
    assert_shape(&samples, "FramesPage", &folded);
    assert_eq!(
        folded["total"], folded_total,
        "40 minus the collapsed burst members of truth.toml"
    );
    assert_eq!(folded["frames"], n, "frames counts every matching frame");
    assert_eq!(
        index_and_size(&folded),
        truth.collapsed(|_| true, &[]),
        "each burst is shown by its best frame with its member count"
    );

    // A group in `expand` adds its members back.
    let (largest, members) = bursts
        .iter()
        .max_by_key(|(_, members)| members.len())
        .expect("wedding-mini has bursts");
    let unfolded = host.page(&shoot, json!({}), true, &[largest.as_str()]);
    assert_eq!(
        unfolded["total"],
        folded_total + members.len() as u64 - 1,
        "expanding {largest} adds its other members back"
    );
    assert_eq!(
        index_and_size(&unfolded),
        truth.collapsed(|_| true, &[largest.as_str()])
    );

    // Offsets: a window of rows, and nothing past the end.
    let window = ok(
        "frames_page",
        host.page_at(&shoot, 10, 5, json!({}), false, &[]),
    );
    assert_eq!(window["total"], n);
    assert_eq!(indexes(&window), [10, 11, 12, 13, 14]);
    let past = ok(
        "frames_page",
        host.page_at(&shoot, folded_total as u32 + 10, 10, json!({}), true, &[]),
    );
    assert_eq!(
        past["rows"],
        json!([]),
        "an offset past the end gives no rows"
    );

    // Filters combine with AND; frames, picks and rejects count the matching frames.
    let filters: &[FilterCase] = &[
        (json!({"flag": "pick"}), |f| f.expected_flag == "pick"),
        (json!({"flag": "none"}), |f| f.expected_flag == "none"),
        (json!({"flag": "reject", "group_only": true}), |f| {
            f.expected_flag == "reject" && f.burst.is_some()
        }),
        (json!({"group_only": true}), |f| f.burst.is_some()),
        (json!({"reason": "out_of_focus"}), |f| {
            f.expected_reasons.iter().any(|r| r == "out_of_focus")
        }),
        (json!({"flag": "none", "reason": "best_in_group"}), |f| {
            f.expected_flag == "none" && f.expected_reasons.iter().any(|r| r == "best_in_group")
        }),
        (json!({"min_stars": 0}), |_| true),
        (json!({"min_stars": 1}), |_| false),
        (json!({"label": "red"}), |_| false),
        (json!({"has_faces": true}), |_| false),
        (json!({"eyes_closed": true}), |_| false),
        (json!({"not_a_filter": "ignored"}), |_| true),
    ];
    for (filter, keep) in filters {
        let matching: Vec<&TruthFrame> = truth.frame.iter().filter(|f| keep(f)).collect();
        let count_of = |flag: &str| matching.iter().filter(|f| f.expected_flag == flag).count();
        let flat = host.page(&shoot, filter.clone(), false, &[]);
        assert_eq!(flat["total"], matching.len() as u64, "total of {filter}");
        assert_eq!(flat["frames"], matching.len() as u64, "frames of {filter}");
        assert_eq!(flat["picks"], count_of("pick") as u64, "picks of {filter}");
        assert_eq!(
            flat["rejects"],
            count_of("reject") as u64,
            "rejects of {filter}"
        );
        assert_eq!(
            indexes(&flat),
            matching.iter().map(|f| f.index).collect::<Vec<_>>(),
            "rows of {filter}"
        );
        let folded = host.page(&shoot, filter.clone(), true, &[]);
        let expected = truth.collapsed(keep, &[]);
        assert_eq!(
            folded["total"],
            expected.len() as u64,
            "collapsed total of {filter}"
        );
        assert_eq!(
            folded["frames"],
            matching.len() as u64,
            "collapsed frames of {filter}"
        );
        assert_eq!(
            index_and_size(&folded),
            expected,
            "collapsed rows of {filter}"
        );
    }

    // frame_detail: EXIF, orientation, the automatic flag with every reason, group and scene.
    for index in [0, 2, 3, 5] {
        let f = truth.frame(index);
        let at = format!("frame_detail {index}");
        let detail = ok(
            &at,
            json_result(commands::frame_detail(&host.state, &shoot, index as u32)),
        );
        assert_shape(&samples, "FrameDetail", &detail);
        assert_eq!(detail["index"], index, "{at}");
        assert_eq!(detail["frame_id"], f.frame_id.as_str(), "{at}");
        assert_eq!(detail["path"], f.file.as_str(), "{at}");
        assert_eq!(detail["orientation"], truth.exif.orientation, "{at}");
        assert_eq!(detail["preview_width"], truth.width, "{at}");
        assert_eq!(detail["preview_height"], truth.height, "{at}");
        assert_eq!(detail["exif"]["make"], truth.exif.make.as_str(), "{at}");
        assert_eq!(detail["exif"]["model"], truth.exif.model.as_str(), "{at}");
        assert_eq!(detail["decision"]["flag"], f.expected_flag.as_str(), "{at}");
        assert_eq!(detail["auto"]["flag"], f.expected_flag.as_str(), "{at}");
        let codes: Vec<&str> = detail["auto"]["reasons"]
            .as_array()
            .expect("auto.reasons is a list")
            .iter()
            .map(|r| r["code"].as_str().expect("a reason has a code"))
            .collect();
        assert_eq!(codes, f.expected_reasons, "{at}: every automatic reason");
        assert_eq!(detail["group"], json!(f.burst), "{at}");
        assert_eq!(detail["scene"], f.scene.as_str(), "{at}");
        assert!(
            detail["components"].is_object(),
            "{at}: components after analysis"
        );
        assert!(
            detail["composite"].is_number(),
            "{at}: composite after analysis"
        );
    }

    // group_detail: the best frame first, then the other members by composite; burst copies
    // are pixel-identical, so their composites tie and they follow by index.
    for (burst, members) in &bursts {
        let best = truth.best_of(burst);
        let mut order = vec![best];
        order.extend(members.iter().copied().filter(|&i| i != best));
        let group = ok(
            "group_detail",
            json_result(commands::group_detail(&host.state, &shoot, burst)),
        );
        assert_shape(&samples, "GroupDetail", &group);
        assert_eq!(group["group_id"], burst.as_str());
        assert_eq!(group["best"], best, "{burst}");
        assert_eq!(group["members"], json!(order), "{burst}");
        assert_eq!(indexes(&group), order, "{burst}: rows in member order");
    }
    fails_with(
        "group_detail of an unknown group",
        json_result(commands::group_detail(&host.state, &shoot, "g9999")),
        "not_found",
        "no group g9999 in this shoot",
    );

    // --- cull_set after the analysis (acceptance 8): Keep about 10%.
    let at_thirty = truth.flags_at(30);
    let expected_flags: Vec<&str> = truth
        .frame
        .iter()
        .map(|f| f.expected_flag.as_str())
        .collect();
    assert_eq!(
        at_thirty, expected_flags,
        "the keep rule reproduces truth.toml at the defaults"
    );
    let at_ten = truth.flags_at(10);
    let expected_changed = at_ten
        .iter()
        .zip(&at_thirty)
        .filter(|(a, b)| a != b)
        .count() as u64;
    let picks_at_ten = at_ten.iter().filter(|flag| **flag == "pick").count() as u64;
    assert!(
        expected_changed > 0,
        "a lower keep target changes some frames"
    );

    let before = host.page(&shoot, json!({}), false, &[]);
    let update = ok("cull_set", host.cull_set(&shoot, ten.clone()));
    assert_shape(&samples, "CullUpdate", &update);
    assert_eq!(update["settings"], ten, "cull_set returns the new settings");
    assert_eq!(
        update["changed"], expected_changed,
        "the frames whose flag changed"
    );
    assert_eq!(
        update["summary"],
        json!({
            "frames": n,
            "pick": picks_at_ten,
            "reject": truth.expected.reject,
            "none": n - picks_at_ten - truth.expected.reject,
            "user_decisions": 0,
        })
    );
    let after = host.page(&shoot, json!({}), false, &[]);
    assert_eq!(flags(&after), at_ten, "the flags at 10%");
    let differing = flags(&before)
        .iter()
        .zip(flags(&after).iter())
        .filter(|(a, b)| a != b)
        .count() as u64;
    assert_eq!(
        update["changed"], differing,
        "changed counts the frames whose effective flag differs from before"
    );
    assert_eq!(ok("cull_get", host.cull_get(&shoot)), ten);
    assert_eq!(
        last_cull_settings(&host.journal(&shoot)),
        ten,
        "the settings are recorded in the journal"
    );
    fails(
        "cull_set with keep_percent 0",
        host.cull_set(&shoot, with(&defaults, "keep_percent", json!(0))),
        "invalid_argument",
    );

    // A user decision survives cull_set.
    let five = truth.id(5);
    let user_pick = json!({"flag": "pick", "stars": 0, "label": null, "source": "user"});
    let changed = ok(
        "decision_set",
        host.decide(&shoot, std::slice::from_ref(&five), json!({"flag": "pick"})),
    );
    assert_each_shape(&samples, "ChangedFrame", &changed);
    assert_eq!(
        changed,
        json!([{"index": 5, "frame_id": five, "decision": user_pick}])
    );
    let back = ok("cull_set", host.cull_set(&shoot, defaults.clone()));
    assert_eq!(back["settings"], defaults);
    assert_eq!(
        back["changed"], expected_changed,
        "back at 30% the same frames change again; frame 5 keeps its own pick"
    );
    let page = host.page(&shoot, json!({}), false, &[]);
    assert_eq!(
        rows(&page)[5]["decision"],
        user_pick,
        "the user's pick stays"
    );
    assert_eq!(
        rows(&page)[5]["auto_flag"],
        truth.frame(5).expected_flag.as_str()
    );
    assert_eq!(last_cull_settings(&host.journal(&shoot)), defaults);

    // The recent list and the settings have the keys of their samples too.
    assert_each_shape(&samples, "RecentShoot", &host.recent());
    assert_shape(&samples, "Settings", &host.settings_get());
}

/// Jobs ("Shoot behaviour in the core"): a cancelled analysis ends with `ok: false` and code
/// `cancelled` and leaves the shoot unanalysed; cancelling a finished or unknown job is
/// `not_found` "no job {id}". Acceptance 9: the `JobDone` of a failed job, with its error, has
/// the keys of its sample.
#[test]
fn acceptance_9_a_cancelled_analysis_ends_with_cancelled() {
    let samples = samples();
    let host = Host::new(None);
    let shoot = host.open_wedding_mini();
    let started = ok("analysis_start", host.analysis_start(&shoot));
    let job = started["job_id"]
        .as_str()
        .expect("job_id is a string")
        .to_string();
    assert_eq!(ok("job_cancel", host.job_cancel(&job)), Value::Null);

    let done = host.wait(&job);
    assert_shape(&samples, "JobDone", &done);
    assert_eq!(done["job_id"], job.as_str());
    assert_eq!(done["ok"], json!(false));
    assert_eq!(done["error"]["code"], "cancelled");
    assert!(
        done["error"]["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty()),
        "the cancelled job has a message: {done}"
    );

    fails_with(
        "job_cancel of a finished job",
        host.job_cancel(&job),
        "not_found",
        &format!("no job {job}"),
    );
    fails_with(
        "job_cancel of an unknown job",
        host.job_cancel("no-such-job"),
        "not_found",
        "no job no-such-job",
    );
    let status = ok("shoot_status", host.status(&shoot));
    assert_eq!(
        status["analysed"],
        json!(false),
        "a cancelled analysis changes nothing"
    );
    assert_eq!(status["job_id"], Value::Null);
}

/// Models (Scope 10): `models_download` of an id the registry does not have is
/// `invalid_argument` "unknown model {id}"; with the offline HTTP client of
/// `AppConfig::for_data_root` a download job ends with `ok: false` and code `offline`, and
/// nothing is installed. Acceptance 9: `JobStarted` and `JobDone` have the keys of their samples.
#[test]
fn acceptance_9_models_download_offline_ends_with_offline() {
    let samples = samples();
    let host = Host::new(None);
    fails_with(
        "models_download of an unknown id",
        json_result(commands::models_download(
            &host.state,
            &["zz-unknown".to_string()],
        )),
        "invalid_argument",
        "unknown model zz-unknown",
    );

    let faces: Vec<String> = registry_models()
        .iter()
        .filter(|m| m["group"] == "faces")
        .map(|m| m["id"].as_str().expect("a model id").to_string())
        .collect();
    assert!(!faces.is_empty(), "the registry has faces models");
    let started = ok(
        "models_download",
        json_result(commands::models_download(&host.state, &faces)),
    );
    assert_shape(&samples, "JobStarted", &started);
    let job = started["job_id"]
        .as_str()
        .expect("job_id is a string")
        .to_string();
    let done = host.wait(&job);
    assert_shape(&samples, "JobDone", &done);
    assert_eq!(done["ok"], json!(false), "no connection: {done}");
    assert_eq!(done["error"]["code"], "offline");
    for event in host.events_of(PROGRESS, &job) {
        assert_shape(&samples, "ProgressEvent", &event);
        assert_eq!(event["stage"], "download", "a download job's stage");
    }
    for model in to_json(&commands::models_status(&host.state))
        .as_array()
        .expect("models_status gives a list")
    {
        assert_eq!(model["installed"], json!(false), "{model}");
    }
}

/// Acceptance 6: the `keepers` protocol serves a cached thumbnail byte for byte and the preview
/// with its orientation (1 for wedding-mini), both as JPEG with `max-age=3600`; an unknown frame,
/// an unknown shoot and every malformed id or path are a 404 with an empty body.
#[test]
fn acceptance_6_protocol_serves_thumbnails_and_previews_and_refuses_the_rest() {
    let truth = truth();
    let host = Host::new(None);
    let shoot = host.open_wedding_mini();
    let frame = truth.id(0);
    let cached = host
        .data
        .thumb_path(&ShootId(shoot.clone()), &FrameId(frame.clone()));
    let bytes = fs::read(&cached)
        .unwrap_or_else(|e| panic!("the thumbnail {} reads: {e}", cached.display()));

    for path in [
        format!("thumb/{shoot}/{frame}"),
        format!("/thumb/{shoot}/{frame}"),
    ] {
        let response = respond(&host.state, &path);
        assert_eq!(response.status, 200, "{path}");
        assert_eq!(
            response.header("content-type"),
            Some("image/jpeg"),
            "{path}"
        );
        assert_eq!(
            response.header("Cache-Control"),
            Some("max-age=3600"),
            "{path}: header names are case-insensitive"
        );
        assert!(
            response.body == bytes,
            "{path}: the body is the cache file byte for byte ({} bytes, the file has {})",
            response.body.len(),
            bytes.len()
        );
    }

    let path = format!("preview/{shoot}/{frame}");
    let response = respond(&host.state, &path);
    assert_eq!(response.status, 200, "{path}");
    assert_eq!(
        response.header("content-type"),
        Some("image/jpeg"),
        "{path}"
    );
    assert_eq!(
        response.header("cache-control"),
        Some("max-age=3600"),
        "{path}"
    );
    assert_eq!(
        response.header("X-Keepers-Orientation"),
        Some(truth.exif.orientation.to_string().as_str()),
        "{path}: the orientation of truth.toml"
    );
    assert!(
        response.body.starts_with(&[0xFF, 0xD8]),
        "{path}: the body is a JPEG"
    );

    let upper = shoot.to_uppercase();
    let short = &frame[..31];
    let not_found = [
        format!("thumb/{shoot}/{UNKNOWN_ID}"),
        format!("thumb/{UNKNOWN_ID}/{frame}"),
        format!("preview/{shoot}/{UNKNOWN_ID}"),
        format!("face/{shoot}/{UNKNOWN_ID}/0"),
        format!("thumb/{upper}/{frame}"),
        format!("thumb/{shoot}/{short}"),
        format!("thumb/{shoot}/{frame}.jpg"),
        format!("thumb/{shoot}/{frame}/extra"),
        format!("thumb/{shoot}"),
        format!("thumb/{shoot}/../../settings.json"),
        format!("thumb/{shoot}/..%2F..%2Fsettings.json"),
        format!("full/{shoot}/{frame}"),
        format!("face/{shoot}/{frame}/x"),
        format!("face/{shoot}/{frame}/-1"),
        // Faces were not checked, so the frame has no face 0.
        format!("face/{shoot}/{frame}/0"),
        String::new(),
    ];
    for path in &not_found {
        let response = respond(&host.state, path);
        assert_eq!(response.status, 404, "{path:?}");
        assert!(
            response.body.is_empty(),
            "{path:?}: a 404 has an empty body"
        );
    }
}

/// Acceptance 7 (host part): `decision_set` then `decision_undo` returns the frame with its
/// prior decision, and `decision_redo` brings the change back. Acceptance 15: `decision_undo`
/// with nothing to undo is `nothing_to_undo`, `decision_set` with an unknown frame id is
/// `invalid_argument`. Also the other changes, the index order of the result and the argument
/// checks of `decision_set`. Acceptance 9: `ChangedFrame` has the keys of its sample.
#[test]
fn acceptance_7_15_decision_set_then_undo_returns_the_prior_decision() {
    let truth = truth();
    let samples = samples();
    let host = Host::new(None);
    let shoot = host.open_wedding_mini();

    fails(
        "decision_undo on a fresh shoot",
        host.undo(&shoot),
        "nothing_to_undo",
    );
    fails(
        "decision_redo on a fresh shoot",
        host.redo(&shoot),
        "nothing_to_redo",
    );

    let first = truth.id(0);
    let prior = rows(&host.page(&shoot, json!({}), false, &[]))[0]["decision"].clone();
    assert_eq!(
        prior,
        json!({"flag": "none", "stars": 0, "label": null, "source": "auto"})
    );

    let pick = json!({"flag": "pick", "stars": 0, "label": null, "source": "user"});
    let picked = ok(
        "decision_set",
        host.decide(
            &shoot,
            std::slice::from_ref(&first),
            json!({"flag": "pick"}),
        ),
    );
    assert_each_shape(&samples, "ChangedFrame", &picked);
    assert_eq!(
        picked,
        json!([{"index": 0, "frame_id": first, "decision": pick}])
    );
    assert_eq!(
        rows(&host.page(&shoot, json!({}), false, &[]))[0]["decision"],
        pick,
        "the page shows the saved decision"
    );

    let undone = ok("decision_undo", host.undo(&shoot));
    assert_each_shape(&samples, "ChangedFrame", &undone);
    assert_eq!(
        undone,
        json!([{"index": 0, "frame_id": first, "decision": prior}]),
        "undo returns the prior decision"
    );
    assert_eq!(
        rows(&host.page(&shoot, json!({}), false, &[]))[0]["decision"],
        prior
    );

    let redone = ok("decision_redo", host.redo(&shoot));
    assert_each_shape(&samples, "ChangedFrame", &redone);
    assert_eq!(
        redone,
        json!([{"index": 0, "frame_id": first, "decision": pick}])
    );
    fails(
        "decision_redo with nothing undone",
        host.redo(&shoot),
        "nothing_to_redo",
    );

    // Several frames come back in index order, whatever order they were named in.
    let (one, three) = (truth.id(1), truth.id(3));
    let starred = ok(
        "decision_set",
        host.decide(&shoot, &[three, one], json!({"stars": 4})),
    );
    assert_eq!(indexes(&json!({ "rows": starred })), [1, 3]);
    for frame in starred.as_array().expect("a list") {
        assert_eq!(frame["decision"]["stars"], 4, "{frame}");
    }

    // A label, and `label: null` clearing it.
    let two = truth.id(2);
    let green = ok(
        "decision_set",
        host.decide(
            &shoot,
            std::slice::from_ref(&two),
            json!({"label": "green"}),
        ),
    );
    assert_eq!(green[0]["decision"]["label"], "green");
    let cleared = ok(
        "decision_set",
        host.decide(&shoot, std::slice::from_ref(&two), json!({"label": null})),
    );
    assert_eq!(cleared[0]["decision"]["label"], Value::Null);

    // `reset` drops the user flag; stars stay.
    ok(
        "decision_set",
        host.decide(&shoot, std::slice::from_ref(&first), json!({"stars": 2})),
    );
    let reset = ok(
        "decision_set",
        host.decide(&shoot, std::slice::from_ref(&first), json!({"reset": true})),
    );
    assert_eq!(
        reset[0]["decision"]["flag"], "none",
        "back to the automatic flag"
    );
    assert_eq!(reset[0]["decision"]["stars"], 2, "stars stay after a reset");

    // Argument checks.
    fails_with(
        "decision_set with no frames",
        host.decide(&shoot, &[], json!({"flag": "pick"})),
        "invalid_argument",
        "no frames given",
    );
    fails_with(
        "decision_set with an unknown frame id",
        host.decide(&shoot, &[UNKNOWN_ID.to_string()], json!({"flag": "pick"})),
        "invalid_argument",
        &format!("no frame {UNKNOWN_ID} in this shoot"),
    );
    fails(
        "decision_set with stars 6",
        host.decide(&shoot, std::slice::from_ref(&first), json!({"stars": 6})),
        "invalid_argument",
    );
    // A change that is not exactly one of the five is refused, when it deserialises at all.
    for change in [json!({"flag": "pick", "stars": 1}), json!({})] {
        if let Ok(parsed) = serde_json::from_value(change.clone()) {
            fails(
                &format!("decision_set with {change}"),
                json_result(commands::decision_set(
                    &host.state,
                    &shoot,
                    std::slice::from_ref(&first),
                    &parsed,
                )),
                "invalid_argument",
            );
        }
    }
}

/// Acceptance 7 (host part): a journal made read-only on disk gives `journal_write_failed`, and
/// the frame keeps the decision it had, so nothing unsaved is ever shown.
#[test]
fn acceptance_7_a_read_only_journal_gives_journal_write_failed() {
    let truth = truth();
    let samples = samples();
    let host = Host::new(None);
    let shoot = host.open_wedding_mini();
    let journal = host.journal(&shoot);
    assert!(
        journal.is_file(),
        "shoot_open wrote the journal {}",
        journal.display()
    );
    let first = truth.id(0);
    let prior = rows(&host.page(&shoot, json!({}), false, &[]))[0]["decision"].clone();

    let read_only = ReadOnly::set(&journal);
    let err = fails(
        "decision_set on a read-only journal",
        host.decide(
            &shoot,
            std::slice::from_ref(&first),
            json!({"flag": "reject"}),
        ),
        "journal_write_failed",
    );
    assert_shape(&samples, "ApiError", &err);
    assert_eq!(
        rows(&host.page(&shoot, json!({}), false, &[]))[0]["decision"],
        prior,
        "the frame keeps its saved decision"
    );
    drop(read_only);

    let saved = ok(
        "decision_set on a writable journal",
        host.decide(
            &shoot,
            std::slice::from_ref(&first),
            json!({"flag": "reject"}),
        ),
    );
    assert_eq!(saved[0]["decision"]["flag"], "reject");
}

/// Acceptance 15: `shoot_open` of a missing folder is `not_a_folder` (so is a file), a folder
/// with no photos is `no_supported_files`; `frame_detail` of index 40 is `not_found`;
/// `decision_set` with an unknown frame id is `invalid_argument`; `decision_undo` with nothing to
/// undo is `nothing_to_undo`; a shoot that is not open is `shoot_not_open`.
#[test]
fn acceptance_15_errors_name_what_went_wrong() {
    let truth = truth();
    let samples = samples();
    let host = Host::new(None);

    let missing = host.tmp.path().join("no-such-folder");
    let err = fails(
        "shoot_open of a missing folder",
        host.open(&missing),
        "not_a_folder",
    );
    assert_shape(&samples, "ApiError", &err);
    fails(
        "shoot_open of a file",
        host.open(&wedding_mini().join("truth.toml")),
        "not_a_folder",
    );
    let empty = host.tmp.path().join("empty");
    fs::create_dir_all(&empty).expect("an empty folder is created");
    fails(
        "shoot_open of an empty folder",
        host.open(&empty),
        "no_supported_files",
    );

    // Nothing is open yet.
    fails("shoot_status", host.status(UNKNOWN_ID), "shoot_not_open");
    fails(
        "frames_page",
        host.page_at(UNKNOWN_ID, 0, 10, json!({}), false, &[]),
        "shoot_not_open",
    );
    fails(
        "analysis_start",
        host.analysis_start(UNKNOWN_ID),
        "shoot_not_open",
    );
    fails("cull_get", host.cull_get(UNKNOWN_ID), "shoot_not_open");
    fails("decision_undo", host.undo(UNKNOWN_ID), "shoot_not_open");
    fails(
        "frame_detail",
        json_result(commands::frame_detail(&host.state, UNKNOWN_ID, 0)),
        "shoot_not_open",
    );

    let shoot = host.open_wedding_mini();
    let last = ok(
        "frame_detail of the last frame",
        json_result(commands::frame_detail(
            &host.state,
            &shoot,
            truth.frame_count as u32 - 1,
        )),
    );
    assert_eq!(last["index"], truth.frame_count - 1);
    fails_with(
        "frame_detail of index 40",
        json_result(commands::frame_detail(
            &host.state,
            &shoot,
            truth.frame_count as u32,
        )),
        "not_found",
        &format!("no frame {} in this shoot", truth.frame_count),
    );
    fails_with(
        "group_detail of an unknown group",
        json_result(commands::group_detail(&host.state, &shoot, "zz")),
        "not_found",
        "no group zz in this shoot",
    );
    fails_with(
        "decision_set with an unknown frame id",
        host.decide(&shoot, &[UNKNOWN_ID.to_string()], json!({"flag": "reject"})),
        "invalid_argument",
        &format!("no frame {UNKNOWN_ID} in this shoot"),
    );
    fails(
        "decision_undo with nothing to undo",
        host.undo(&shoot),
        "nothing_to_undo",
    );
}

/// Acceptance 15: `shoot_recent` lists the opened shoot with its 40 frames and `folder_found`
/// true; `shoot_forget` removes it from the list, deletes its cache folder, closes it and leaves
/// the journal file as it was; forgetting it again is `not_found` "no shoot {id}". Acceptance 9:
/// `RecentShoot` has the keys of its sample.
#[test]
fn acceptance_15_shoot_recent_lists_and_shoot_forget_removes() {
    let truth = truth();
    let samples = samples();
    let host = Host::new(None);
    assert_eq!(host.recent(), json!([]), "nothing was opened yet");

    let shoot = host.open_wedding_mini();
    let recent = host.recent();
    assert_each_shape(&samples, "RecentShoot", &recent);
    let listed: Vec<&Value> = recent
        .as_array()
        .expect("shoot_recent gives a list")
        .iter()
        .filter(|r| r["shoot_id"] == shoot.as_str())
        .collect();
    assert_eq!(listed.len(), 1, "the opened shoot is listed once: {recent}");
    assert_eq!(listed[0]["name"], "wedding-mini");
    assert_eq!(listed[0]["frame_count"], truth.frame_count);
    assert_eq!(listed[0]["folder_found"], json!(true));
    assert!(
        listed[0]["root_path"]
            .as_str()
            .is_some_and(|p| p.ends_with("wedding-mini")),
        "root_path is the opened folder: {}",
        listed[0]
    );

    let journal = host.journal(&shoot);
    let journal_bytes = fs::read(&journal)
        .unwrap_or_else(|e| panic!("the journal {} reads: {e}", journal.display()));
    let cache = host.data.shoot_dir(&ShootId(shoot.clone()));
    assert!(
        cache.is_dir(),
        "the shoot has a cache folder {}",
        cache.display()
    );

    let forgotten = ok(
        "shoot_forget",
        json_result(commands::shoot_forget(&host.state, &shoot)),
    );
    assert_eq!(forgotten, Value::Null);
    let recent = host.recent();
    assert!(
        recent
            .as_array()
            .expect("shoot_recent gives a list")
            .iter()
            .all(|r| r["shoot_id"] != shoot.as_str()),
        "a forgotten shoot is not listed: {recent}"
    );
    assert!(
        !cache.exists(),
        "the cache folder {} is deleted",
        cache.display()
    );
    assert!(
        fs::read(&journal).is_ok_and(|bytes| bytes == journal_bytes),
        "the journal {} stays as it was",
        journal.display()
    );
    fails(
        "shoot_status after shoot_forget",
        host.status(&shoot),
        "shoot_not_open",
    );
    fails_with(
        "shoot_forget of a forgotten shoot",
        json_result(commands::shoot_forget(&host.state, &shoot)),
        "not_found",
        &format!("no shoot {shoot}"),
    );
}

/// Acceptance 15: `settings_set` with `threads: 65` is `invalid_argument` and leaves
/// `settings.json` as it was; a valid one is written and keeps every key of the file it does not
/// know. `settings_get` gives the defaults of ARCHITECTURE §4 when the file is missing.
/// Acceptance 9: `Settings` has the keys of its sample.
#[test]
fn acceptance_15_settings_set_checks_threads_and_keeps_unknown_keys() {
    let truth = truth();
    let samples = samples();
    let defaults = default_settings(&truth);

    // No settings.json: the defaults.
    let fresh = Host::new(None);
    let got = fresh.settings_get();
    assert_shape(&samples, "Settings", &got);
    assert_eq!(
        got,
        json!({
            "version": 1,
            "threads": 0,
            "advance_after_flag": true,
            "update_check": true,
            "cull_defaults": defaults,
        })
    );

    // A settings.json with keys this window does not know.
    let second_opinion = json!({
        "enabled": false,
        "provider": null,
        "own": {"base_url": null, "model": null},
        "local": {"base_url": null, "model": null, "multi_image": null},
        "permission_confirmed": false,
    });
    let later_option = json!({"kept": [1, 2, 3]});
    let file = json!({
        "version": 1,
        "threads": 0,
        "accelerator": "cpu",
        "advance_after_flag": true,
        "update_check": true,
        "cull_defaults": defaults,
        "second_opinion": second_opinion,
        "style": {"enabled": false},
        "later_option": later_option,
    });
    let host = Host::new(Some(&file));
    let path = host.data.data.join("settings.json");
    let written = fs::read(&path).expect("settings.json reads");
    let got = host.settings_get();
    assert_shape(&samples, "Settings", &got);
    assert_eq!(got["threads"], 0);
    assert_eq!(got["advance_after_flag"], json!(true));
    assert_eq!(got["cull_defaults"], defaults);

    let err = fails_with(
        "settings_set with threads 65",
        host.settings_set(with(&got, "threads", json!(65))),
        "invalid_argument",
        "threads must be between 0 and 64",
    );
    assert_shape(&samples, "ApiError", &err);
    assert!(
        fs::read(&path).is_ok_and(|bytes| bytes == written),
        "a refused settings_set leaves settings.json as it was"
    );
    fails(
        "settings_set with cull_defaults.keep_percent 0",
        host.settings_set(with(
            &got,
            "cull_defaults",
            with(&defaults, "keep_percent", json!(0)),
        )),
        "invalid_argument",
    );
    assert!(
        fs::read(&path).is_ok_and(|bytes| bytes == written),
        "a refused settings_set leaves settings.json as it was"
    );

    let wanted = with(
        &with(&got, "threads", json!(4)),
        "advance_after_flag",
        json!(false),
    );
    let saved = ok("settings_set", host.settings_set(wanted.clone()));
    assert_shape(&samples, "Settings", &saved);
    assert_eq!(saved, wanted, "settings_set returns the settings it wrote");
    let on_disk: Value = serde_json::from_slice(&fs::read(path).expect("settings.json reads"))
        .expect("settings.json is JSON");
    assert_eq!(on_disk["threads"], 4);
    assert_eq!(on_disk["advance_after_flag"], json!(false));
    assert_eq!(on_disk["cull_defaults"], defaults);
    assert_eq!(on_disk["accelerator"], "cpu", "an unknown key is kept");
    assert_eq!(
        on_disk["second_opinion"], second_opinion,
        "an unknown key is kept"
    );
    assert_eq!(
        on_disk["style"],
        json!({"enabled": false}),
        "an unknown key is kept"
    );
    assert_eq!(
        on_disk["later_option"], later_option,
        "an unknown key is kept"
    );
    assert_eq!(
        host.settings_get(),
        wanted,
        "settings_get reads what was written"
    );

    // The ends of the threads range are accepted.
    for threads in [0, 64] {
        let saved = ok(
            "settings_set",
            host.settings_set(with(&wanted, "threads", json!(threads))),
        );
        assert_eq!(saved["threads"], threads);
    }
}
