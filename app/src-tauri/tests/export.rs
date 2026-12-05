//! Module 07 (export): the host commands `export_plan`, `export_run` and `export_undo`, called
//! without a window through `keepers_app::commands` on a copy of the generated `export` set
//! (`docs/modules/07-export.md`, Window, and the host part of acceptance test 17).
//!
//! Expected values come from the specification (codes, messages, the documents' keys and the
//! job-done payload) and from `tests/fixtures/gen/export/truth.toml` (the shoot id and frame ids),
//! with the sidecar bytes of the golden cases' expected files in `tests/cases/07-export/`.
//! Inputs are built from their JSON shape and results read through `serde_json::to_value`, so
//! these tests depend on the JSON the window receives. Every result is checked against its sample
//! in `app/src/fixtures/types.json`. Each test has its own data root and its own copy of the set.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use keepers_app::commands;
use keepers_app::state::{AppConfig, AppState, EventSink, RecordingSink};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tempfile::TempDir;

/// How long a job may take before a test gives up.
const JOB_TIMEOUT: Duration = Duration::from_secs(600);

const PROGRESS: &str = "keepers://progress";

/// 32 lowercase hex digits that are no shoot of any fixture.
const UNKNOWN_SHOOT: &str = "0123456789abcdef0123456789abcdef";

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
    frame_ids: Vec<String>,
}

fn truth() -> Truth {
    let text = fs::read_to_string(export_set().join("truth.toml")).unwrap();
    let truth: Truth = toml::from_str(&text).unwrap_or_else(|e| panic!("truth.toml: {e}"));
    assert_eq!(truth.frame_ids.len(), 9);
    truth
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
/// on both sides and into the first element of arrays that are non-empty on both sides.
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

/// The options object of the window with every key, the defaults, and `changes` on top.
fn options(changes: Value) -> Value {
    let mut options = json!({
        "target": "lightroom",
        "selection": "picks",
        "unrated_pick_stars": 1,
        "reject_as": null,
        "copy_to": null,
        "move_to": null,
        "rejects_to": null,
        "sidecars": null
    });
    if let (Value::Object(base), Value::Object(more)) = (&mut options, changes) {
        base.extend(more);
    }
    options
}

/// An `AppState` over a fresh data root and a copy of the export set, with the events it sends
/// recorded.
struct Host {
    state: AppState,
    sink: Arc<RecordingSink>,
    shoot_dir: PathBuf,
    /// Dropped last, after the state has let go of its files.
    _tmp: TempDir,
}

impl Host {
    fn new() -> Host {
        let tmp = tempfile::tempdir().expect("a temporary folder");
        let root = tmp.path().join("data");
        fs::create_dir_all(&root).expect("the data root is created");
        let shoot_dir = tmp.path().join("shoot");
        fs::create_dir_all(&shoot_dir).unwrap();
        for entry in fs::read_dir(export_set()).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() && entry.file_name() != "truth.toml" {
                fs::copy(entry.path(), shoot_dir.join(entry.file_name())).unwrap();
            }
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
            shoot_dir,
            _tmp: tmp,
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.shoot_dir.join(name)
    }

    /// Opens the copy of the export set; returns its shoot id.
    fn open(&self) -> String {
        let path = self.shoot_dir.to_str().expect("the folder path is UTF-8");
        let opened = ok(
            "shoot_open",
            json_result(commands::shoot_open(&self.state, path)),
        );
        opened["shoot_id"].as_str().unwrap().to_string()
    }

    /// Runs the analysis to the end; returns its job-done payload.
    fn analyse(&self, shoot: &str) -> Value {
        let started = ok(
            "analysis_start",
            json_result(commands::analysis_start(&self.state, shoot)),
        );
        let job = started["job_id"].as_str().unwrap().to_string();
        self.wait(&job)
    }

    fn decide(&self, shoot: &str, frames: &[String], change: Value) {
        ok(
            "decision_set",
            json_result(commands::decision_set(
                &self.state,
                shoot,
                frames,
                &input(change),
            )),
        );
    }

    fn plan(&self, shoot: &str, options: Value) -> Result<Value, Value> {
        json_result(commands::export_plan(&self.state, shoot, &input(options)))
    }

    fn run(&self, plan_id: &str) -> Result<Value, Value> {
        json_result(commands::export_run(&self.state, plan_id))
    }

    fn undo(&self, export_id: &str) -> Result<Value, Value> {
        json_result(commands::export_undo(&self.state, export_id))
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
}

/// Every frame unflagged, then frame 0 pick with the green label and frame 1 pick with 4 stars:
/// one new sidecar and one merge for Lightroom Classic.
fn pick_two(host: &Host, shoot: &str, truth: &Truth) {
    host.decide(shoot, &truth.frame_ids, json!({"flag": "none"}));
    let first = [truth.frame_ids[0].clone()];
    let second = [truth.frame_ids[1].clone()];
    host.decide(shoot, &first, json!({"flag": "pick"}));
    host.decide(shoot, &first, json!({"label": "green"}));
    host.decide(shoot, &second, json!({"flag": "pick"}));
    host.decide(shoot, &second, json!({"stars": 4}));
}

fn touch_later(path: &Path) {
    let file = fs::File::options().write(true).open(path).unwrap();
    let later = fs::metadata(path).unwrap().modified().unwrap() + Duration::from_secs(3_600);
    file.set_modified(later).unwrap();
}

/// Acceptance 17 (host): `export_plan` before the analysis is `not_ready`; after it the analysis
/// job-done payload carries `export: null`; `export_plan` returns the plan document without
/// `schema`; `export_run` starts a job whose progress is in the stage `export` and whose job-done
/// payload carries the export report; the sidecars are those of the golden cases;
/// `export_undo` restores them; a second undo is `already_undone`, an unknown export and an
/// unknown plan are `not_found` with their messages. Every result has the keys of its sample.
#[test]
fn acceptance_17_plan_run_and_undo_after_analysis() {
    let truth = truth();
    let samples = samples();
    let host = Host::new();
    let shoot = host.open();
    assert_eq!(shoot, truth.shoot_id);

    let err = fails(
        "export_plan before the analysis",
        host.plan(&shoot, options(json!({}))),
        "not_ready",
    );
    assert_shape(&samples, "ApiError", &err);

    let done = host.analyse(&shoot);
    assert_shape(&samples, "JobDone", &done);
    assert_eq!(done["ok"], json!(true), "{done}");
    assert_eq!(done["error"], Value::Null);
    assert_eq!(
        done["export"],
        Value::Null,
        "export is null for an analysis"
    );

    pick_two(&host, &shoot, &truth);
    let plan = ok("export_plan", host.plan(&shoot, options(json!({}))));
    assert_shape(&samples, "ExportPlan", &plan);
    assert!(
        plan.get("schema").is_none(),
        "the window gets no schema: {plan}"
    );
    let plan_id = plan["plan_id"].as_str().unwrap().to_string();
    assert!(
        plan_id.len() == 16
            && plan_id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "{plan_id}"
    );
    assert_eq!(plan["target"], "lightroom");
    assert_eq!(plan["selection"], "picks");
    assert_eq!(plan["frames"], 2);
    assert_eq!(plan["sidecars_new"], 1);
    assert_eq!(plan["sidecars_merged"], 1);
    assert_eq!(plan["backups"], 1);
    assert_eq!(plan["embedded_only"], 0);
    assert_eq!(plan["conflicts"], json!([]));
    assert_eq!(
        (&plan["copies"], &plan["moves"], &plan["bytes"]),
        (&json!(0), &json!(0), &json!(0))
    );
    assert_eq!(plan["destination"], Value::Null);
    assert_eq!(
        plan["summary"],
        "Will write 1 new sidecars and update 1 (backing up 1). No original file is changed."
    );

    let started = ok("export_run", host.run(&plan_id));
    assert_shape(&samples, "JobStarted", &started);
    let job = started["job_id"].as_str().unwrap().to_string();
    let done = host.wait(&job);
    assert_shape(&samples, "JobDone", &done);
    let export_id = format!("{}-0001", &truth.shoot_id[..8]);
    assert_eq!(
        done,
        json!({
            "job_id": job,
            "ok": true,
            "error": null,
            "export": {
                "export_id": export_id,
                "written": 1,
                "merged": 1,
                "backed_up": 1,
                "copied": 0,
                "moved": 0,
                "skipped": [],
                "errors": [],
                "cancelled": false
            }
        })
    );
    assert_shape(&samples, "ExportReport", &done["export"]);
    let progress = host.events_of(PROGRESS, &job);
    assert!(!progress.is_empty(), "the export job sent progress events");
    for event in &progress {
        assert_shape(&samples, "ProgressEvent", event);
        assert_eq!(event["stage"], "export", "{event}");
        assert_eq!(event["total"], 2, "total = operations: {event}");
    }
    assert_eq!(
        fs::read(host.file("IMG_0001.xmp")).unwrap(),
        case_file("lightroom-new", "IMG_0001.xmp")
    );
    assert_eq!(
        fs::read(host.file("IMG_0002.xmp")).unwrap(),
        case_file("merge-lightroom", "IMG_0002.xmp")
    );

    let undone = ok("export_undo", host.undo(&export_id));
    assert_shape(&samples, "UndoReport", &undone);
    assert_eq!(
        undone,
        json!({"export_id": export_id, "restored": 1, "removed": 1, "moved_back": 0, "errors": []})
    );
    assert!(!host.file("IMG_0001.xmp").exists());
    assert_eq!(
        fs::read(host.file("IMG_0002.xmp")).unwrap(),
        fs::read(export_set().join("IMG_0002.xmp")).unwrap()
    );
    fails_with(
        "a second export_undo",
        host.undo(&export_id),
        "already_undone",
        &format!("Export {export_id} was already undone."),
    );
    let unknown = format!("{}-0099", &truth.shoot_id[..8]);
    fails_with(
        "export_undo of an unknown export",
        host.undo(&unknown),
        "not_found",
        &format!("No export {unknown}."),
    );
    fails_with(
        "export_run of an unknown plan",
        host.run("0123456789abcdef"),
        "not_found",
        "no export plan 0123456789abcdef",
    );
}

/// Acceptance 17 (host): a plan whose files changed is refused by `export_run` with
/// `plan_stale` before any job starts, and nothing is written; a new plan runs. `export_plan`
/// checks its options (`invalid_argument` with the window's sentence for `copy_to` with `move_to`,
/// `rejects_to` alone, minimum stars out of range and the stars of a pick without stars out of
/// range; `destination_inside_source` with its message) and its shoot (`shoot_not_open`).
#[test]
fn acceptance_17_a_stale_plan_and_bad_options_are_refused() {
    let truth = truth();
    let host = Host::new();
    let shoot = host.open();
    host.analyse(&shoot);
    pick_two(&host, &shoot, &truth);

    let plan = ok("export_plan", host.plan(&shoot, options(json!({}))));
    let stale_id = plan["plan_id"].as_str().unwrap().to_string();
    touch_later(&host.file("IMG_0001.CR3"));
    let events_before = host.sink.events().len();
    fails_with(
        "export_run of a stale plan",
        host.run(&stale_id),
        "plan_stale",
        "Files changed since the export was planned. Plan again.",
    );
    assert!(!host.file("IMG_0001.xmp").exists());
    assert_eq!(
        fs::read(host.file("IMG_0002.xmp")).unwrap(),
        fs::read(export_set().join("IMG_0002.xmp")).unwrap()
    );
    assert!(
        host.sink.events()[events_before..]
            .iter()
            .all(|(name, _)| name != "keepers://job-done"),
        "no job was started"
    );

    let fresh = ok("export_plan again", host.plan(&shoot, options(json!({}))));
    let started = ok("export_run", host.run(fresh["plan_id"].as_str().unwrap()));
    let done = host.wait(started["job_id"].as_str().unwrap());
    assert_eq!(done["ok"], json!(true), "{done}");
    assert_eq!(done["export"]["written"], 1, "{done}");

    let outside = |name: &str| host.shoot_dir.parent().unwrap().join(name);
    let path = |p: PathBuf| p.to_str().unwrap().to_string();
    fails_with(
        "copy_to with move_to",
        host.plan(
            &shoot,
            options(json!({"copy_to": path(outside("a")), "move_to": path(outside("b"))})),
        ),
        "invalid_argument",
        "Choose either a folder to copy to or a folder to move to, not both.",
    );
    fails_with(
        "rejects_to alone",
        host.plan(&shoot, options(json!({"rejects_to": path(outside("r"))}))),
        "invalid_argument",
        "A rejects folder needs a folder to copy or move the keepers to.",
    );
    fails_with(
        "selection stars:9",
        host.plan(&shoot, options(json!({"selection": "stars:9"}))),
        "invalid_argument",
        "The minimum stars must be from 1 to 5.",
    );
    fails_with(
        "unrated_pick_stars 6",
        host.plan(&shoot, options(json!({"unrated_pick_stars": 6}))),
        "invalid_argument",
        "The stars for a pick without stars must be from 0 to 5.",
    );
    fails_with(
        "copy_to inside the shoot",
        host.plan(&shoot, options(json!({"copy_to": path(host.file("sub"))}))),
        "destination_inside_source",
        "Choose a destination outside the shoot folder.",
    );
    fails(
        "export_plan of a shoot that is not open",
        host.plan(UNKNOWN_SHOOT, options(json!({}))),
        "shoot_not_open",
    );
}
