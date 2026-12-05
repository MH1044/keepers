//! Module 07 (export): the acceptance tests of `docs/modules/07-export.md` that are code tests (8,
//! 10, 11, 12, 13, 14 and 15), unit-level checks of `new_sidecar`, `merge_sidecar` and
//! `read_owned` against the exact bytes of the templates and merge rules, the planning rules, and
//! every error code and message of the specification that the command-line cases do not reach.
//!
//! Expected values come from the specification: the two templates and the merge rules applied by
//! hand (each expected text is written out beside its test), the planning rules applied by hand to
//! the generated `export` set (its `truth.toml` gives every file, frame id and planted sidecar's
//! SHA-256), and SHA-256 (FIPS 180-4) of bytes the tests write themselves. Every export source is
//! built by hand from a copy of the set in a temporary folder with decisions chosen here, so no test
//! depends on the automatic cull. Sizes in messages are formatted as the specification says,
//! `{:.1} MB` of bytes / 1e6; every other number compares exactly.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use keepers_core::env::{CancelToken, Env, FixedClock, Timestamp};
use keepers_core::export::{
    self, ExportError, ExportFrame, ExportFs, ExportOptions, ExportSource, FsMeta, OwnedProps,
    RealFs, RejectAs, Selection, SidecarPlace, Target, XmpError,
};
use keepers_core::ingest::{self, FileRef, Format, FrameId, Role, ScanOptions, ShootId};
use keepers_core::journal::{FrameDecision, Label, Source};
use keepers_core::paths::DataDir;
use keepers_core::progress::{NoProgress, ProgressEvent};
use keepers_core::rank::{Change, CullSettings, CulledShoot, Flag};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------------------------
// The templates of Scope 3, as the specification prints them
// ---------------------------------------------------------------------------------------------

const FIXED_CLOCK: &str = "2026-01-01T00:00:00.000Z";

/// The Adobe template: a pick with 0 stars (written with unrated_pick_stars 1) and a green label.
const SPEC_ADOBE_TEMPLATE: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Keepers XMP 1\">\n",
    "  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
    "    <rdf:Description rdf:about=\"\"\n",
    "        xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n",
    "        xmp:Rating=\"1\"\n",
    "        xmp:Label=\"Green\"/>\n",
    "  </rdf:RDF>\n",
    "</x:xmpmeta>\n",
);

/// The darktable template, the same frame.
const SPEC_DARKTABLE_TEMPLATE: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Keepers XMP 1\">\n",
    "  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
    "    <rdf:Description rdf:about=\"\"\n",
    "        xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n",
    "        xmlns:darktable=\"http://darktable.sf.net/\"\n",
    "        xmp:Rating=\"1\">\n",
    "      <darktable:colorlabels>\n",
    "        <rdf:Seq>\n",
    "          <rdf:li>2</rdf:li>\n",
    "        </rdf:Seq>\n",
    "      </darktable:colorlabels>\n",
    "    </rdf:Description>\n",
    "  </rdf:RDF>\n",
    "</x:xmpmeta>\n",
);

const TEMPLATE_HEAD: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Keepers XMP 1\">\n",
    "  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
    "    <rdf:Description rdf:about=\"\"\n",
    "        xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n",
);
const TEMPLATE_TAIL: &str = "  </rdf:RDF>\n</x:xmpmeta>\n";

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

const LABELS: [Option<Label>; 6] = [
    None,
    Some(Label::Red),
    Some(Label::Yellow),
    Some(Label::Green),
    Some(Label::Blue),
    Some(Label::Purple),
];

const TARGETS: [Target; 3] = [Target::Lightroom, Target::CaptureOne, Target::Darktable];

/// The Adobe name of a label (Scope 1).
fn adobe_name(label: Label) -> &'static str {
    match label {
        Label::Red => "Red",
        Label::Yellow => "Yellow",
        Label::Green => "Green",
        Label::Blue => "Blue",
        Label::Purple => "Purple",
    }
}

/// The darktable number of a label: red 0, yellow 1, green 2, blue 3, purple 4 (Scope 1).
fn darktable_number(label: Label) -> u8 {
    match label {
        Label::Red => 0,
        Label::Yellow => 1,
        Label::Green => 2,
        Label::Blue => 3,
        Label::Purple => 4,
    }
}

/// The Adobe template with rating `r` and `label`; without a label, `xmp:Rating="<r>"/>` and no
/// `xmp:Label` line (Scope 3).
fn adobe_template(r: i8, label: Option<Label>) -> String {
    let body = match label {
        None => format!("        xmp:Rating=\"{r}\"/>\n"),
        Some(l) => format!(
            "        xmp:Rating=\"{r}\"\n        xmp:Label=\"{}\"/>\n",
            adobe_name(l)
        ),
    };
    format!("{TEMPLATE_HEAD}{body}{TEMPLATE_TAIL}")
}

/// The darktable template with rating `r` and `label`; without a label, `xmp:Rating="<r>"/>`
/// closing the Description start tag, no `xmlns:darktable` line, no colorlabels element and no
/// `</rdf:Description>` line (Scope 3).
fn darktable_template(r: i8, label: Option<Label>) -> String {
    match label {
        None => adobe_template(r, None),
        Some(l) => format!(
            "{TEMPLATE_HEAD}        xmlns:darktable=\"http://darktable.sf.net/\"\n        \
             xmp:Rating=\"{r}\">\n      <darktable:colorlabels>\n        <rdf:Seq>\n          \
             <rdf:li>{}</rdf:li>\n        </rdf:Seq>\n      </darktable:colorlabels>\n    \
             </rdf:Description>\n{TEMPLATE_TAIL}",
            darktable_number(l)
        ),
    }
}

fn template(target: Target, r: i8, label: Option<Label>) -> String {
    match target {
        Target::Darktable => darktable_template(r, label),
        Target::Lightroom | Target::CaptureOne => adobe_template(r, label),
    }
}

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

fn fixed_time() -> Timestamp {
    FIXED_CLOCK.parse().expect("a valid timestamp")
}

fn env() -> Env {
    Env::fixed(fixed_time())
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

/// A planted sidecar of the generated set.
fn planted(name: &str) -> Vec<u8> {
    let path = export_set().join(name);
    fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[derive(Deserialize)]
struct Truth {
    shoot_id: String,
    frame: Vec<TruthFrame>,
    sidecar: Vec<TruthSidecar>,
}

#[derive(Deserialize)]
struct TruthFrame {
    index: u32,
    frame_id: String,
    primary: String,
    file: Vec<TruthFile>,
}

#[derive(Deserialize)]
struct TruthFile {
    path: String,
    format: String,
    role: String,
    size_bytes: u64,
}

#[derive(Deserialize)]
struct TruthSidecar {
    file: String,
    frame: u32,
    well_formed: bool,
    size_bytes: u64,
    sha256: String,
}

fn truth() -> Truth {
    let text = fs::read_to_string(export_set().join("truth.toml")).unwrap();
    let truth: Truth = toml::from_str(&text).unwrap_or_else(|e| panic!("truth.toml: {e}"));
    assert_eq!(truth.frame.len(), 9);
    for (i, f) in truth.frame.iter().enumerate() {
        assert_eq!(f.index, i as u32, "truth.toml lists frames by index");
    }
    truth
}

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn file_sha(path: &Path) -> String {
    sha_hex(&fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `{:.1} MB` of bytes / 1e6, as the specification formats sizes.
fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

/// Whether two paths name the same existing file or folder (canonical forms compared), or are
/// equal as given.
fn same_path(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// Every entry under `dir` (folders as `name/`) with the SHA-256 of each file; empty when the
/// folder does not exist.
fn tree(dir: &Path) -> BTreeMap<String, String> {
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
                out.insert(format!("{rel}/"), String::new());
                pending.push(path);
            } else {
                out.insert(rel, file_sha(&path));
            }
        }
    }
    out
}

/// Size and modification time of every file directly in `dir`.
fn times(dir: &Path) -> BTreeMap<String, (u64, SystemTime)> {
    let mut out = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let meta = entry.metadata().unwrap();
        if meta.is_file() {
            out.insert(
                entry.file_name().to_string_lossy().into_owned(),
                (meta.len(), meta.modified().unwrap()),
            );
        }
    }
    out
}

/// The file names directly in `dir`, exactly as the folder lists them.
fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

/// A copy of the generated set (without `truth.toml`) in a temporary folder, a data folder and
/// an `out` folder for destinations, all outside the shoot folder.
struct Shoot {
    tmp: tempfile::TempDir,
    root: PathBuf,
    data: DataDir,
    truth: Truth,
}

fn shoot() -> Shoot {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("shoot");
    fs::create_dir_all(&root).unwrap();
    for entry in fs::read_dir(export_set()).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if entry.file_type().unwrap().is_file() && name != "truth.toml" {
            fs::copy(entry.path(), root.join(&name)).unwrap();
        }
    }
    let data = DataDir::under(tmp.path().join("data"));
    fs::create_dir_all(&data.data).unwrap();
    Shoot {
        tmp,
        root,
        data,
        truth: truth(),
    }
}

impl Shoot {
    /// A destination folder outside the shoot (not created).
    fn dest(&self, name: &str) -> PathBuf {
        self.tmp.path().join("out").join(name)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.file(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    fn size(&self, name: &str) -> u64 {
        fs::metadata(self.file(name)).unwrap().len()
    }

    fn shoot_id(&self) -> ShootId {
        ShootId(self.truth.shoot_id.clone())
    }

    /// The export id of the shoot's n-th export: its first 8 hex digits, `-`, a 4-digit number.
    fn export_id(&self, n: u32) -> String {
        format!("{}-{n:04}", &self.truth.shoot_id[..8])
    }

    fn exports_dir(&self) -> PathBuf {
        self.data.data.join("exports").join(&self.truth.shoot_id)
    }

    fn backups_dir(&self) -> PathBuf {
        self.data.data.join("backups").join(&self.truth.shoot_id)
    }

    /// The lines of an export log, parsed.
    fn log(&self, export_id: &str) -> Vec<Value> {
        let path = self.exports_dir().join(format!("{export_id}.jsonl"));
        fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
            .lines()
            .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{l}: {e}")))
            .collect()
    }

    /// Every frame of the set with the decisions given (others: no flag, no stars, no label).
    fn source(&self, decisions: &[(u32, FrameDecision)]) -> ExportSource {
        let frames = self
            .truth
            .frame
            .iter()
            .map(|f| ExportFrame {
                index: f.index,
                frame_id: FrameId(f.frame_id.clone()),
                files: f
                    .file
                    .iter()
                    .map(|file| FileRef {
                        path: file.path.clone(),
                        format: format_of(&file.format),
                        role: role_of(&file.role),
                    })
                    .collect(),
                decision: decisions
                    .iter()
                    .find(|(i, _)| *i == f.index)
                    .map_or_else(unflagged, |(_, d)| *d),
            })
            .collect();
        ExportSource {
            shoot_id: self.shoot_id(),
            root: self.root.clone(),
            frames,
        }
    }
}

fn format_of(name: &str) -> Format {
    match name {
        "cr3" => Format::Cr3,
        "jpeg" => Format::Jpeg,
        "dng" => Format::Dng,
        other => panic!("no format {other} in the export set"),
    }
}

fn role_of(name: &str) -> Role {
    match name {
        "primary" => Role::Primary,
        "companion" => Role::Companion,
        other => panic!("no role {other}"),
    }
}

fn decision(flag: Flag, stars: u8, label: Option<Label>) -> FrameDecision {
    FrameDecision {
        flag,
        stars,
        label,
        source: Source::User,
    }
}

fn unflagged() -> FrameDecision {
    decision(Flag::None, 0, None)
}

fn pick(stars: u8, label: Option<Label>) -> FrameDecision {
    decision(Flag::Pick, stars, label)
}

fn reject(stars: u8, label: Option<Label>) -> FrameDecision {
    decision(Flag::Reject, stars, label)
}

fn options(target: Target) -> ExportOptions {
    ExportOptions {
        target,
        ..ExportOptions::default()
    }
}

/// The JSON of a document without its `schema` key, if it has one.
fn document<T: serde::Serialize>(value: &T) -> Value {
    let mut v = serde_json::to_value(value).expect("a document serialises");
    if let Value::Object(map) = &mut v {
        map.remove("schema");
    }
    v
}

fn plan_ok(source: &ExportSource, opts: &ExportOptions, fs: &dyn ExportFs) -> export::ExportPlan {
    match export::plan_export(source, opts, fs) {
        Ok(plan) => plan,
        Err(e) => panic!("plan_export failed with {}: {e}", e.code()),
    }
}

fn plan_err(source: &ExportSource, opts: &ExportOptions, fs: &dyn ExportFs) -> ExportError {
    match export::plan_export(source, opts, fs) {
        Ok(plan) => panic!(
            "the plan should be refused, it gave {}",
            document(plan.document())
        ),
        Err(e) => e,
    }
}

fn run_ok(plan: &export::ExportPlan, s: &Shoot, fs: &dyn ExportFs) -> Value {
    match export::run_export(plan, &s.data, &env(), fs, &NoProgress, &CancelToken::new()) {
        Ok(report) => document(&report),
        Err(e) => panic!("run_export failed with {}: {e}", e.code()),
    }
}

fn undo_ok(s: &Shoot, export_id: &str) -> Value {
    match export::undo_export(&s.data, export_id, &env(), &RealFs) {
        Ok(report) => document(&report),
        Err(e) => panic!("undo_export failed with {}: {e}", e.code()),
    }
}

fn exports_of(s: &Shoot) -> Value {
    match export::list_exports(&s.data, &s.shoot_id()) {
        Ok(list) => serde_json::to_value(&list).unwrap(),
        Err(e) => panic!("list_exports failed with {}: {e}", e.code()),
    }
}

/// A report with these counts and nothing skipped, failed or cancelled.
fn report(export_id: &str, written: u64, merged: u64, copied: u64, moved: u64) -> Value {
    json!({
        "export_id": export_id,
        "written": written,
        "merged": merged,
        "backed_up": merged,
        "copied": copied,
        "moved": moved,
        "skipped": [],
        "errors": [],
        "cancelled": false
    })
}

/// Reads `bytes` to the end with quick-xml and checks that every start tag is closed by its own
/// end tag.
fn parses_with_quick_xml(bytes: &[u8]) -> Result<(), String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_reader(bytes);
    let mut open: Vec<Vec<u8>> = Vec::new();
    loop {
        match reader.read_event() {
            Err(e) => return Err(format!("quick-xml: {e}")),
            Ok(Event::Eof) => break,
            Ok(Event::Start(start)) => open.push(start.name().0.as_bytes().to_vec()),
            Ok(Event::End(end)) => {
                let name = end.name().0.as_bytes().to_vec();
                if open.pop().as_deref() != Some(name.as_slice()) {
                    return Err(format!("unexpected end tag {}", text(&name)));
                }
            }
            Ok(_) => {}
        }
    }
    if open.is_empty() {
        Ok(())
    } else {
        Err(format!("{} start tags never closed", open.len()))
    }
}

fn read_back(bytes: &[u8], target: Target) -> (i8, Option<Label>) {
    match export::read_owned(bytes, target) {
        Ok(p) => (p.rating, p.label),
        Err(XmpError::Unreadable) => panic!("read_owned: unreadable:\n{}", text(bytes)),
    }
}

fn merge(existing: &str, rating: i8, label: Option<Label>, target: Target) -> String {
    match export::merge_sidecar(existing.as_bytes(), &OwnedProps { rating, label }, target) {
        Ok(bytes) => String::from_utf8(bytes).expect("a merged sidecar is UTF-8"),
        Err(XmpError::Unreadable) => panic!("merge_sidecar: unreadable:\n{existing}"),
    }
}

/// `ExportFs` over the real file system with some operations replaced, as the acceptance tests
/// need: a fixed free space, a rename that crosses volumes, a copy that changes one byte, a write
/// that fails for one file name, a listing that shows an extra name.
#[derive(Default)]
struct FakeFs {
    free: Option<u64>,
    rename_crosses_devices: bool,
    corrupt_copies: bool,
    fail_write_named: Option<&'static str>,
    /// When a listing holds the first name, it also shows the second.
    case_twin: Option<(&'static str, &'static str)>,
}

impl ExportFs for FakeFs {
    fn meta(&self, path: &Path) -> io::Result<Option<FsMeta>> {
        RealFs.meta(path)
    }

    fn list(&self, dir: &Path) -> io::Result<Vec<String>> {
        let mut names = RealFs.list(dir)?;
        if let Some((present, twin)) = self.case_twin
            && names.iter().any(|n| n == present)
        {
            names.push(twin.to_string());
        }
        Ok(names)
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        RealFs.read(path)
    }

    fn sha256(&self, path: &Path) -> io::Result<String> {
        RealFs.sha256(path)
    }

    fn available_space(&self, dir: &Path) -> io::Result<u64> {
        match self.free {
            Some(free) => Ok(free),
            None => RealFs.available_space(dir),
        }
    }

    fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
        RealFs.create_dir_all(dir)
    }

    fn write_new(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        if let Some(name) = self.fail_write_named
            && path.file_name().is_some_and(|n| n == name)
        {
            return Err(io::Error::other("the disk refused the write"));
        }
        RealFs.write_new(path, bytes)
    }

    fn replace(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        RealFs.replace(path, bytes)
    }

    fn copy_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        RealFs.copy_new(from, to)?;
        if self.corrupt_copies {
            let mut bytes = fs::read(to)?;
            let middle = bytes.len() / 2;
            bytes[middle] ^= 0xFF;
            fs::write(to, bytes)?;
        }
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        if self.rename_crosses_devices {
            Err(io::Error::from(io::ErrorKind::CrossesDevices))
        } else {
            RealFs.rename(from, to)
        }
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        RealFs.remove(path)
    }
}

/// The fixture these tests build on: `truth.toml` lists every file with its size and each
/// planted sidecar with its frame, its size and its SHA-256, and the copies match.
#[test]
fn the_export_set_matches_its_truth() {
    let s = shoot();
    for frame in &s.truth.frame {
        for file in &frame.file {
            assert_eq!(s.size(&file.path), file.size_bytes, "{}", file.path);
        }
    }
    assert_eq!(s.truth.sidecar.len(), 6);
    for sidecar in &s.truth.sidecar {
        let bytes = s.read(&sidecar.file);
        assert_eq!(bytes.len() as u64, sidecar.size_bytes, "{}", sidecar.file);
        assert_eq!(sha_hex(&bytes), sidecar.sha256, "{}", sidecar.file);
        assert_eq!(bytes, planted(&sidecar.file));
        let primary = &s.truth.frame[sidecar.frame as usize].primary;
        assert!(
            sidecar.file.starts_with(&primary[..8]),
            "{} belongs to {primary}",
            sidecar.file
        );
        assert_eq!(
            sidecar.well_formed,
            sidecar.file != "IMG_0007.xmp",
            "{}",
            sidecar.file
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Scope 3: new sidecars, byte for byte
// ---------------------------------------------------------------------------------------------

/// Scope 3: the template builders of this file reproduce the specification's two templates, and
/// the golden cases' expected files hold those bytes (`lightroom-new`, `captureone-new`,
/// `darktable-new`).
#[test]
fn scope_3_templates_are_the_specification_text() {
    assert_eq!(adobe_template(1, Some(Label::Green)), SPEC_ADOBE_TEMPLATE);
    assert_eq!(
        darktable_template(1, Some(Label::Green)),
        SPEC_DARKTABLE_TEMPLATE
    );
    assert_eq!(
        text(&case_file("lightroom-new", "IMG_0001.xmp")),
        SPEC_ADOBE_TEMPLATE
    );
    assert_eq!(
        text(&case_file("captureone-new", "IMG_0001.xmp")),
        SPEC_ADOBE_TEMPLATE
    );
    for name in ["IMG_0001.CR3.xmp", "IMG_0001.JPG.xmp"] {
        assert_eq!(
            text(&case_file("darktable-new", name)),
            SPEC_DARKTABLE_TEMPLATE
        );
    }
    // The variants of the other cases: only the values change.
    assert_eq!(
        text(&case_file("lightroom-reject", "IMG_0001.xmp")),
        adobe_template(0, Some(Label::Red))
    );
    assert_eq!(
        text(&case_file("lightroom-reject-rating", "IMG_0001.xmp")),
        adobe_template(-1, None)
    );
    assert_eq!(
        text(&case_file("darktable-reject", "IMG_0001.CR3.xmp")),
        darktable_template(-1, None)
    );
}

/// Acceptance 1, 3 and 4 at the unit level (Scope 3): `new_sidecar` gives the template bytes for
/// every rating from -1 to 5 and every label, for all three targets: UTF-8 without a BOM, LF,
/// a final newline and `x:xmptk="Keepers XMP 1"`.
#[test]
fn acceptance_3_new_sidecar_is_byte_exact_for_every_rating_and_label() {
    for target in TARGETS {
        for rating in -1i8..=5 {
            for label in LABELS {
                let bytes = export::new_sidecar(&OwnedProps { rating, label }, target);
                let what = format!("{} rating {rating} label {label:?}", name(&target));
                assert_eq!(text(&bytes), template(target, rating, label), "{what}");
                assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]), "{what}: no BOM");
                assert!(!bytes.contains(&b'\r'), "{what}: LF only");
                assert!(bytes.ends_with(b"\n"), "{what}: a final newline");
                assert!(text(&bytes).contains("x:xmptk=\"Keepers XMP 1\""), "{what}");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Acceptance 8: round trips
// ---------------------------------------------------------------------------------------------

/// Acceptance 8: every sidecar the golden cases 1 to 6 (and 9) expect parses with quick-xml and
/// `read_owned` gives the planned rating and label. For `IMG_0006.xmp` the frame has no label,
/// so the planted Blue stays and is read back.
#[test]
fn acceptance_8_every_golden_sidecar_parses_and_reads_back() {
    let g = Some(Label::Green);
    let cases: [(&str, &str, Target, i8, Option<Label>); 17] = [
        ("lightroom-new", "IMG_0001.xmp", Target::Lightroom, 1, g),
        (
            "lightroom-reject",
            "IMG_0001.xmp",
            Target::Lightroom,
            0,
            Some(Label::Red),
        ),
        (
            "lightroom-reject-rating",
            "IMG_0001.xmp",
            Target::Lightroom,
            -1,
            None,
        ),
        (
            "darktable-reject",
            "IMG_0001.CR3.xmp",
            Target::Darktable,
            -1,
            None,
        ),
        (
            "darktable-reject",
            "IMG_0001.JPG.xmp",
            Target::Darktable,
            -1,
            None,
        ),
        ("darktable-new", "IMG_0001.CR3.xmp", Target::Darktable, 1, g),
        ("darktable-new", "IMG_0001.JPG.xmp", Target::Darktable, 1, g),
        ("captureone-new", "IMG_0001.xmp", Target::CaptureOne, 1, g),
        (
            "merge-lightroom",
            "IMG_0002.xmp",
            Target::Lightroom,
            4,
            None,
        ),
        ("merge-variants", "IMG_0003.xmp", Target::Lightroom, 3, None),
        ("merge-variants", "IMG_0004.xmp", Target::Lightroom, 1, None),
        (
            "merge-variants",
            "IMG_0006.xmp",
            Target::Lightroom,
            1,
            Some(Label::Blue),
        ),
        (
            "merge-darktable",
            "IMG_0005.CR3.xmp",
            Target::Darktable,
            2,
            g,
        ),
        (
            "embedded-darktable",
            "IMG_0008.DNG.xmp",
            Target::Darktable,
            1,
            None,
        ),
        (
            "embedded-darktable",
            "IMG_0009.JPG.xmp",
            Target::Darktable,
            1,
            None,
        ),
        (
            "embedded-captureone",
            "IMG_0008.xmp",
            Target::CaptureOne,
            1,
            None,
        ),
        (
            "embedded-captureone",
            "IMG_0009.xmp",
            Target::CaptureOne,
            1,
            None,
        ),
    ];
    for (case, file, target, rating, label) in cases {
        let bytes = case_file(case, file);
        if let Err(e) = parses_with_quick_xml(&bytes) {
            panic!("{case}/{file}: {e}");
        }
        assert_eq!(read_back(&bytes, target), (rating, label), "{case}/{file}");
    }
}

/// The well-formed planted sidecars, their file names and the label each carries as `xmp:Label`.
const BASES: [(&str, Option<Label>); 5] = [
    ("IMG_0002.xmp", None),
    ("IMG_0003.xmp", None),
    ("IMG_0004.xmp", None),
    ("IMG_0005.CR3.xmp", None),
    ("IMG_0006.xmp", Some(Label::Blue)),
];

/// Acceptance 8 (property, fixed seed): for both template families and every target, a new
/// sidecar of any rating from -1 to 5 and any label is the template, parses with quick-xml,
/// reads back as written, and merging the same values into it changes no byte; merging other
/// values into it or into a planted sidecar reads back the new rating and the new label (or the
/// one already there when the frame has none), parses, and a second merge of the same values
/// changes nothing.
#[test]
fn acceptance_8_property_round_trip_of_both_template_families() {
    use proptest::prelude::*;
    use proptest::test_runner::{Config, RngSeed, TestCaseError, TestRunner};

    let bases: Vec<(Vec<u8>, Option<Label>)> = BASES
        .iter()
        .map(|(file, label)| (planted(file), *label))
        .collect();

    let mut runner = TestRunner::new(Config {
        cases: 512,
        rng_seed: RngSeed::Fixed(0x4B45_4550_0007),
        failure_persistence: None,
        ..Config::default()
    });
    let strategy = (
        -1i8..=5,
        0usize..6,
        0usize..3,
        -1i8..=5,
        0usize..6,
        0usize..6,
    );
    let result = runner.run(&strategy, |(r0, l0, t, r1, l1, base)| {
        let target = TARGETS[t];
        let (label0, label1) = (LABELS[l0], LABELS[l1]);
        let first = export::new_sidecar(
            &OwnedProps {
                rating: r0,
                label: label0,
            },
            target,
        );
        prop_assert_eq!(text(&first), template(target, r0, label0));
        prop_assert!(parses_with_quick_xml(&first).is_ok());
        prop_assert_eq!(read_back(&first, target), (r0, label0));
        let same = export::merge_sidecar(
            &first,
            &OwnedProps {
                rating: r0,
                label: label0,
            },
            target,
        )
        .map_err(|_| TestCaseError::fail("a new sidecar is well-formed"))?;
        prop_assert_eq!(text(&same), text(&first));

        // The base: a planted sidecar, or the new sidecar above.
        let (existing, existing_label) = if base < bases.len() {
            let (bytes, label) = &bases[base];
            let label = match target {
                Target::Darktable => None,
                Target::Lightroom | Target::CaptureOne => *label,
            };
            (bytes.clone(), label)
        } else {
            (first.clone(), label0)
        };
        let props = OwnedProps {
            rating: r1,
            label: label1,
        };
        let merged = export::merge_sidecar(&existing, &props, target)
            .map_err(|_| TestCaseError::fail("the base is well-formed"))?;
        prop_assert!(parses_with_quick_xml(&merged).is_ok(), "{}", text(&merged));
        prop_assert_eq!(read_back(&merged, target), (r1, label1.or(existing_label)));
        let again = export::merge_sidecar(&merged, &props, target)
            .map_err(|_| TestCaseError::fail("a merged sidecar is well-formed"))?;
        prop_assert_eq!(text(&again), text(&merged));
        Ok(())
    });
    if let Err(e) = result {
        panic!("{e}");
    }
}

// ---------------------------------------------------------------------------------------------
// Merge rules, exact bytes
// ---------------------------------------------------------------------------------------------

/// Acceptance 5 and 6 at the unit level: `merge_sidecar` on each planted sidecar gives the bytes
/// of the golden case's expected file, made by hand from the input; Capture One merges as
/// Lightroom Classic does.
#[test]
fn acceptance_5_6_merge_sidecar_gives_the_golden_bytes() {
    let lr = text(&planted("IMG_0002.xmp"));
    let want = text(&case_file("merge-lightroom", "IMG_0002.xmp"));
    assert_eq!(merge(&lr, 4, None, Target::Lightroom), want);
    assert_eq!(merge(&lr, 4, None, Target::CaptureOne), want);
    assert_eq!(want, lr.replacen("xmp:Rating=\"3\"", "xmp:Rating=\"4\"", 1));

    let element = text(&planted("IMG_0003.xmp"));
    assert_eq!(
        merge(&element, 3, None, Target::Lightroom),
        text(&case_file("merge-variants", "IMG_0003.xmp"))
    );
    let bare = text(&planted("IMG_0004.xmp"));
    assert_eq!(
        merge(&bare, 1, None, Target::Lightroom),
        text(&case_file("merge-variants", "IMG_0004.xmp"))
    );
    let labelled = text(&planted("IMG_0006.xmp"));
    assert_eq!(
        merge(&labelled, 1, None, Target::Lightroom),
        text(&case_file("merge-variants", "IMG_0006.xmp"))
    );
    let dt = text(&planted("IMG_0005.CR3.xmp"));
    assert_eq!(
        merge(&dt, 2, Some(Label::Green), Target::Darktable),
        text(&case_file("merge-darktable", "IMG_0005.CR3.xmp"))
    );
}

/// The element-form sidecar `IMG_0003.xmp` merged for a rejected frame under `reject_as red`:
/// the rating element's text 2 -> 0 (rule 3), and `xmp:Label="Red"` added after D's last
/// attribute, `xmlns:xmp` (rule 4; the prefix is already bound at D).
const IMG_0003_REJECTED_RED: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n",
    "  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
    "    <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Label=\"Red\">\n",
    "      <xmp:Rating>0</xmp:Rating>\n",
    "      <xmp:CreatorTool>Element Writer 1.0</xmp:CreatorTool>\n",
    "    </rdf:Description>\n",
    "  </rdf:RDF>\n",
    "</x:xmpmeta>\n",
);

/// Merge rules 3 and 4 on the planted sidecars: an absent label goes after D's last attribute,
/// whether the rating is an attribute or an element; `read_owned` reads the planted values.
#[test]
fn merge_rule_4_adds_an_absent_label_after_the_last_attribute() {
    let element = text(&planted("IMG_0003.xmp"));
    assert_eq!(
        merge(&element, 0, Some(Label::Red), Target::Lightroom),
        IMG_0003_REJECTED_RED
    );
    let lr = text(&planted("IMG_0002.xmp"));
    let want = lr
        .replacen("xmp:Rating=\"3\"", "xmp:Rating=\"4\"", 1)
        .replacen(
            "crs:HasSettings=\"True\">",
            "crs:HasSettings=\"True\" xmp:Label=\"Green\">",
            1,
        );
    assert_eq!(merge(&lr, 4, Some(Label::Green), Target::Lightroom), want);

    assert_eq!(
        read_back(&planted("IMG_0002.xmp"), Target::Lightroom),
        (3, None)
    );
    assert_eq!(
        read_back(&planted("IMG_0003.xmp"), Target::CaptureOne),
        (2, None)
    );
    assert_eq!(
        read_back(&planted("IMG_0005.CR3.xmp"), Target::Darktable),
        (1, None)
    );
    assert_eq!(
        read_back(&planted("IMG_0006.xmp"), Target::Lightroom),
        (2, Some(Label::Blue))
    );
    // darktable owns darktable:colorlabels, not xmp:Label.
    assert_eq!(
        read_back(&planted("IMG_0006.xmp"), Target::Darktable),
        (2, None)
    );
}

/// Matching is by namespace URI and local name, whatever the prefix; only the bytes between an
/// attribute's quotes change, single quotes included; an element's text changes in place; every
/// occurrence is replaced and nothing is added when the property is present anywhere.
#[test]
fn merge_rule_3_replaces_values_in_place_whatever_the_prefix_or_quotes() {
    let prefixed = format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"{RDF}\"><rdf:Description \
         rdf:about=\"\" xmlns:ns0=\"http://ns.adobe.com/xap/1.0/\" ns0:Rating=\"2\" \
         ns0:Label=\"Blue\"/></rdf:RDF></x:xmpmeta>\n"
    );
    assert_eq!(
        merge(&prefixed, 5, Some(Label::Red), Target::Lightroom),
        prefixed
            .replace("ns0:Rating=\"2\"", "ns0:Rating=\"5\"")
            .replace("ns0:Label=\"Blue\"", "ns0:Label=\"Red\"")
    );

    let single = format!(
        "<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='{RDF}'><rdf:Description \
         rdf:about='' xmlns:xmp='http://ns.adobe.com/xap/1.0/' xmp:Rating='2'/></rdf:RDF>\
         </x:xmpmeta>\n"
    );
    assert_eq!(
        merge(&single, 5, None, Target::Lightroom),
        single.replace("xmp:Rating='2'", "xmp:Rating='5'")
    );

    let elements = format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF xmlns:rdf=\"{RDF}\">\n  \
         <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">\n   \
         <xmp:Rating>1</xmp:Rating>\n   <xmp:Label>Blue</xmp:Label>\n  </rdf:Description>\n \
         </rdf:RDF>\n</x:xmpmeta>\n"
    );
    assert_eq!(
        merge(&elements, 4, Some(Label::Purple), Target::CaptureOne),
        elements
            .replace("<xmp:Rating>1<", "<xmp:Rating>4<")
            .replace("<xmp:Label>Blue<", "<xmp:Label>Purple<")
    );

    // The label in the first Description, the rating in the second: each is replaced where it
    // is, and neither is added to D.
    let two = format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF xmlns:rdf=\"{RDF}\">\n  \
         <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" \
         xmp:Label=\"Yellow\"/>\n  <rdf:Description rdf:about=\"\" \
         xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Rating=\"2\"/>\n </rdf:RDF>\n\
         </x:xmpmeta>\n"
    );
    assert_eq!(
        merge(&two, 3, Some(Label::Red), Target::Lightroom),
        two.replace("xmp:Label=\"Yellow\"", "xmp:Label=\"Red\"")
            .replace("xmp:Rating=\"2\"", "xmp:Rating=\"3\"")
    );
}

/// Rule 3 for `darktable:colorlabels` as an element: everything between its tags becomes the
/// Seq block indented by the spaces and tabs before the element's `<` on its line; a self-closing
/// element is opened; without a label the element is not owned and stays.
#[test]
fn merge_rule_3_rewrites_the_colorlabels_element_with_its_own_indentation() {
    let tabs = format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\t<rdf:RDF xmlns:rdf=\"{RDF}\">\n\t\t\
         <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" \
         xmlns:darktable=\"http://darktable.sf.net/\" xmp:Rating=\"3\">\n\t\t\t\
         <darktable:colorlabels><rdf:Seq><rdf:li>4</rdf:li></rdf:Seq></darktable:colorlabels>\n\
         \t\t</rdf:Description>\n\t</rdf:RDF>\n</x:xmpmeta>\n"
    );
    let want = tabs
        .replace("xmp:Rating=\"3\"", "xmp:Rating=\"5\"")
        .replace(
            "<darktable:colorlabels><rdf:Seq><rdf:li>4</rdf:li></rdf:Seq></darktable:colorlabels>",
            "<darktable:colorlabels>\n\t\t\t  <rdf:Seq>\n\t\t\t    <rdf:li>1</rdf:li>\n\t\t\t  \
         </rdf:Seq>\n\t\t\t</darktable:colorlabels>",
        );
    assert_eq!(
        merge(&tabs, 5, Some(Label::Yellow), Target::Darktable),
        want
    );
    // Without a label only the rating is owned: the element and its 4 (purple) stay.
    let unlabelled = merge(&tabs, 2, None, Target::Darktable);
    assert_eq!(
        unlabelled,
        tabs.replace("xmp:Rating=\"3\"", "xmp:Rating=\"2\"")
    );
    assert_eq!(
        read_back(unlabelled.as_bytes(), Target::Darktable),
        (2, Some(Label::Purple))
    );

    let empty = format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n  <rdf:RDF xmlns:rdf=\"{RDF}\">\n    \
         <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" \
         xmlns:darktable=\"http://darktable.sf.net/\" xmp:Rating=\"1\">\n      \
         <darktable:colorlabels/>\n    </rdf:Description>\n  </rdf:RDF>\n</x:xmpmeta>\n"
    );
    assert_eq!(
        merge(&empty, 1, Some(Label::Red), Target::Darktable),
        empty.replace(
            "<darktable:colorlabels/>",
            "<darktable:colorlabels>\n        <rdf:Seq>\n          <rdf:li>0</rdf:li>\n        \
             </rdf:Seq>\n      </darktable:colorlabels>",
        )
    );
}

/// Rule 4: a prefix already bound to the namespace at D (on D or an ancestor) is used with no
/// declaration; when none is, ` xmlns:xmp="…"` is declared first, or `xmp2`, `xmp3`, … when
/// `xmp` (and `xmp2`) are bound to something else; then Rating, then Label; a Description without
/// attributes gets them right after its name.
#[test]
fn merge_rule_4_declares_the_namespace_and_chooses_the_prefix() {
    let wrap = |inner: &str, rdf_attrs: &str| {
        format!(
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"{RDF}\"{rdf_attrs}>\
             {inner}</rdf:RDF></x:xmpmeta>\n"
        )
    };
    let on_ancestor = wrap(
        "<rdf:Description rdf:about=\"\"/>",
        " xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"",
    );
    assert_eq!(
        merge(&on_ancestor, 2, None, Target::Lightroom),
        wrap(
            "<rdf:Description rdf:about=\"\" xmp:Rating=\"2\"/>",
            " xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\""
        )
    );
    let other_prefix = wrap(
        "<rdf:Description rdf:about=\"\"/>",
        " xmlns:a=\"http://ns.adobe.com/xap/1.0/\"",
    );
    assert_eq!(
        merge(&other_prefix, 2, Some(Label::Blue), Target::Lightroom),
        wrap(
            "<rdf:Description rdf:about=\"\" a:Rating=\"2\" a:Label=\"Blue\"/>",
            " xmlns:a=\"http://ns.adobe.com/xap/1.0/\""
        )
    );

    let taken = wrap(
        "<rdf:Description rdf:about=\"\" xmlns:xmp=\"http://example.com/other/\" \
         xmp:Rating=\"9\"/>",
        "",
    );
    assert_eq!(
        merge(&taken, 2, None, Target::Lightroom),
        wrap(
            "<rdf:Description rdf:about=\"\" xmlns:xmp=\"http://example.com/other/\" \
             xmp:Rating=\"9\" xmlns:xmp2=\"http://ns.adobe.com/xap/1.0/\" xmp2:Rating=\"2\"/>",
            ""
        )
    );
    let taken_twice = wrap(
        "<rdf:Description rdf:about=\"\" xmlns:xmp=\"http://example.com/a/\" \
         xmlns:xmp2=\"http://example.com/b/\"/>",
        "",
    );
    assert_eq!(
        merge(&taken_twice, 2, None, Target::Lightroom),
        wrap(
            "<rdf:Description rdf:about=\"\" xmlns:xmp=\"http://example.com/a/\" \
             xmlns:xmp2=\"http://example.com/b/\" xmlns:xmp3=\"http://ns.adobe.com/xap/1.0/\" \
             xmp3:Rating=\"2\"/>",
            ""
        )
    );

    let bare = wrap("<rdf:Description></rdf:Description>", "");
    assert_eq!(
        merge(&bare, 4, Some(Label::Green), Target::CaptureOne),
        wrap(
            "<rdf:Description xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Rating=\"4\" \
             xmp:Label=\"Green\"></rdf:Description>",
            ""
        )
    );
}

/// Rule 5: an absent `darktable:colorlabels` becomes D's first child, right after D's `>`,
/// indented from the spaces before D's `<`; its namespace is declared on D by rule 4.
#[test]
fn merge_rule_5_adds_colorlabels_as_the_first_child_and_declares_its_namespace() {
    let input = format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF xmlns:rdf=\"{RDF}\">\n  \
         <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" \
         xmp:Rating=\"2\">\n   <xmp:CreatorTool>Tool</xmp:CreatorTool>\n  </rdf:Description>\n \
         </rdf:RDF>\n</x:xmpmeta>\n"
    );
    let want = format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF xmlns:rdf=\"{RDF}\">\n  \
         <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" \
         xmp:Rating=\"3\" xmlns:darktable=\"http://darktable.sf.net/\">\n    \
         <darktable:colorlabels>\n      <rdf:Seq>\n        <rdf:li>3</rdf:li>\n      \
         </rdf:Seq>\n    </darktable:colorlabels>\n   <xmp:CreatorTool>Tool</xmp:CreatorTool>\n  \
         </rdf:Description>\n </rdf:RDF>\n</x:xmpmeta>\n"
    );
    assert_eq!(merge(&input, 3, Some(Label::Blue), Target::Darktable), want);
}

/// Rule 1: a sidecar that is not UTF-8, does not read to the end, leaves a start tag open, or has
/// no `rdf:RDF` (by namespace) with an `rdf:Description` in it is `Unreadable` for every
/// target, for merging and for reading.
#[test]
fn merge_rule_1_not_well_formed_is_unreadable() {
    let mut not_utf8 = format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"{RDF}\"><rdf:Description \
         rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Label=\""
    )
    .into_bytes();
    not_utf8.extend_from_slice(&[0xFF, 0xFE]);
    not_utf8.extend_from_slice(b"\"/></rdf:RDF></x:xmpmeta>\n");
    let inputs: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("plain text", b"rating: 3\n".to_vec()),
        ("not UTF-8", not_utf8),
        ("the planted IMG_0007.xmp", planted("IMG_0007.xmp")),
        (
            "an end tag that closes the wrong element",
            format!(
                "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"{RDF}\">\
                 <rdf:Description rdf:about=\"\"></rdf:RDF></rdf:Description></x:xmpmeta>\n"
            )
            .into_bytes(),
        ),
        (
            "no rdf:RDF",
            b"<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><other/></x:xmpmeta>\n".to_vec(),
        ),
        (
            "rdf:RDF without a Description",
            format!(
                "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"{RDF}\">\
                 </rdf:RDF></x:xmpmeta>\n"
            )
            .into_bytes(),
        ),
        (
            "a Description outside rdf:RDF",
            format!(
                "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" xmlns:rdf=\"{RDF}\"><rdf:Description \
                 rdf:about=\"\"/><rdf:RDF></rdf:RDF></x:xmpmeta>\n"
            )
            .into_bytes(),
        ),
        (
            "rdf bound to another namespace",
            b"<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://example.com/rdf#\">\
              <rdf:Description rdf:about=\"\"/></rdf:RDF></x:xmpmeta>\n"
                .to_vec(),
        ),
    ];
    for (what, bytes) in inputs {
        for target in TARGETS {
            let props = OwnedProps {
                rating: 3,
                label: Some(Label::Red),
            };
            assert!(
                matches!(
                    export::merge_sidecar(&bytes, &props, target),
                    Err(XmpError::Unreadable)
                ),
                "{what}: merge for {}",
                name(&target)
            );
            assert!(
                matches!(
                    export::read_owned(&bytes, target),
                    Err(XmpError::Unreadable)
                ),
                "{what}: read for {}",
                name(&target)
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Interfaces and planning rules
// ---------------------------------------------------------------------------------------------

/// The JSON name serde gives a value.
fn name<T: serde::Serialize>(value: &T) -> String {
    match serde_json::to_value(value).expect("serialises") {
        Value::String(s) => s,
        other => other.to_string(),
    }
}

/// Interfaces: the serde names of the enums, the text form of Selection (FromStr, Display and
/// serde), the default reject_as of each target, and ExportOptions with every key in JSON.
#[test]
fn interfaces_names_selection_text_and_default_options() {
    assert_eq!(name(&Target::Lightroom), "lightroom");
    assert_eq!(name(&Target::CaptureOne), "captureone");
    assert_eq!(name(&Target::Darktable), "darktable");
    assert_eq!(name(&RejectAs::Rating), "rating");
    assert_eq!(name(&RejectAs::Red), "red");
    assert_eq!(name(&RejectAs::None), "none");
    assert_eq!(name(&SidecarPlace::Source), "source");
    assert_eq!(name(&SidecarPlace::Destination), "destination");
    assert_eq!(name(&SidecarPlace::Both), "both");
    assert_eq!(name(&Target::Lightroom.default_reject_as()), "red");
    assert_eq!(name(&Target::CaptureOne.default_reject_as()), "red");
    assert_eq!(name(&Target::Darktable.default_reject_as()), "rating");

    for text in [
        "picks",
        "picks-and-rejects",
        "all",
        "stars:1",
        "stars:3",
        "stars:5",
    ] {
        let selection: Selection = text
            .parse()
            .unwrap_or_else(|_| panic!("{text} is a selection"));
        assert_eq!(selection.to_string(), text);
        assert_eq!(name(&selection), text);
        let back: Selection = serde_json::from_value(json!(text)).unwrap();
        assert_eq!(back.to_string(), text);
    }
    assert_eq!(Selection::Stars(4).to_string(), "stars:4");
    assert_eq!(Selection::PicksAndRejects.to_string(), "picks-and-rejects");
    for bad in [
        "", "pick", "best", "stars:0", "stars:6", "stars:", "stars:x",
    ] {
        assert!(bad.parse::<Selection>().is_err(), "{bad:?} is refused");
    }

    assert_eq!(
        serde_json::to_value(ExportOptions::default()).unwrap(),
        json!({
            "target": "lightroom",
            "selection": "picks",
            "unrated_pick_stars": 1,
            "reject_as": null,
            "copy_to": null,
            "move_to": null,
            "rejects_to": null,
            "sidecars": null
        })
    );
    let from_window: ExportOptions = serde_json::from_value(json!({
        "target": "darktable",
        "selection": "stars:2",
        "unrated_pick_stars": 0,
        "reject_as": "none",
        "copy_to": "out",
        "move_to": null,
        "rejects_to": "rejects",
        "sidecars": "both"
    }))
    .unwrap();
    assert_eq!(name(&from_window.target), "darktable");
    assert_eq!(from_window.selection.to_string(), "stars:2");
    assert_eq!(from_window.unrated_pick_stars, 0);
    assert_eq!(
        from_window.reject_as.as_ref().map(name),
        Some("none".into())
    );
    assert_eq!(from_window.copy_to, Some(PathBuf::from("out")));
    assert_eq!(from_window.move_to, None);
    assert_eq!(from_window.rejects_to, Some(PathBuf::from("rejects")));
    assert_eq!(from_window.sidecars.as_ref().map(name), Some("both".into()));
}

fn props_of(d: FrameDecision, opts: &ExportOptions) -> Option<(i8, Option<Label>)> {
    export::owned_props(&d, opts).map(|p| (p.rating, p.label))
}

/// Scope 2 and 7, Planning rules: what each selected frame's sidecar carries; `None` for a frame
/// the selection leaves out.
#[test]
fn planning_rules_owned_props_follow_flag_selection_and_reject_as() {
    let (blue, green, red) = (Some(Label::Blue), Some(Label::Green), Some(Label::Red));
    let lr = options(Target::Lightroom);
    // A pick: its stars, or unrated_pick_stars when it has none; its own label.
    assert_eq!(props_of(pick(0, green), &lr), Some((1, green)));
    assert_eq!(props_of(pick(4, None), &lr), Some((4, None)));
    let three = ExportOptions {
        unrated_pick_stars: 3,
        ..options(Target::Lightroom)
    };
    assert_eq!(props_of(pick(0, None), &three), Some((3, None)));
    assert_eq!(props_of(pick(2, None), &three), Some((2, None)));
    let zero = ExportOptions {
        unrated_pick_stars: 0,
        ..options(Target::Lightroom)
    };
    assert_eq!(props_of(pick(0, None), &zero), Some((0, None)));

    // picks (the default) leaves out unflagged and rejected frames.
    assert_eq!(props_of(unflagged(), &lr), None);
    assert_eq!(props_of(reject(3, blue), &lr), None);

    // picks-and-rejects: a reject by the target's default reject_as.
    let with_rejects = |target| ExportOptions {
        selection: Selection::PicksAndRejects,
        ..options(target)
    };
    assert_eq!(
        props_of(reject(3, blue), &with_rejects(Target::Lightroom)),
        Some((0, red))
    );
    assert_eq!(
        props_of(reject(3, blue), &with_rejects(Target::CaptureOne)),
        Some((0, red))
    );
    assert_eq!(
        props_of(reject(3, blue), &with_rejects(Target::Darktable)),
        Some((-1, blue))
    );
    assert_eq!(
        props_of(unflagged(), &with_rejects(Target::Lightroom)),
        None
    );
    let reject_as = |target, value| ExportOptions {
        reject_as: Some(value),
        ..with_rejects(target)
    };
    assert_eq!(
        props_of(
            reject(3, blue),
            &reject_as(Target::Lightroom, RejectAs::Rating)
        ),
        Some((-1, blue))
    );
    assert_eq!(
        props_of(
            reject(3, None),
            &reject_as(Target::Darktable, RejectAs::Red)
        ),
        Some((0, red))
    );
    assert_eq!(
        props_of(
            reject(3, blue),
            &reject_as(Target::Lightroom, RejectAs::None)
        ),
        Some((3, blue))
    );

    // all: every frame, an unflagged one with its own stars and label.
    let all = ExportOptions {
        selection: Selection::All,
        ..options(Target::Lightroom)
    };
    assert_eq!(props_of(unflagged(), &all), Some((0, None)));
    assert_eq!(
        props_of(decision(Flag::None, 2, blue), &all),
        Some((2, blue))
    );
    assert_eq!(props_of(reject(4, None), &all), Some((0, red)));

    // stars:N: not rejected and at least N stars.
    let stars3 = ExportOptions {
        selection: Selection::Stars(3),
        ..options(Target::Lightroom)
    };
    assert_eq!(props_of(pick(2, None), &stars3), None);
    assert_eq!(props_of(pick(3, None), &stars3), Some((3, None)));
    assert_eq!(
        props_of(decision(Flag::None, 4, green), &stars3),
        Some((4, green))
    );
    assert_eq!(props_of(reject(5, None), &stars3), None);
}

/// `source_of`: the scanned shoot's frames by index, with their files and effective decisions
/// (a user decision written through the journal shows; the others are unflagged and automatic).
/// Exporting that source writes the template.
#[test]
fn source_of_lists_every_frame_with_its_files_and_decision() {
    let s = shoot();
    let scanned = ingest::scan(
        &s.root,
        &ScanOptions {
            data_dir: s.data.clone(),
            threads: 1,
        },
        &env(),
        &NoProgress,
        &CancelToken::new(),
    )
    .unwrap_or_else(|_| panic!("the copy of the export set scans"));
    assert_eq!(scanned.shoot_id.as_str(), s.truth.shoot_id);
    let mut culled = match CulledShoot::unanalysed(&scanned, &s.data, &CullSettings::default()) {
        Ok(c) => c,
        Err(e) => panic!("{e}"),
    };
    let clock = FixedClock(fixed_time());
    for change in [Change::Flag(Flag::Pick), Change::Label(Some(Label::Green))] {
        if let Err(e) = culled.decide(&[0], change, &clock) {
            panic!("{e}");
        }
    }
    let source = export::source_of(&s.root, &scanned, &culled);
    assert_eq!(source.shoot_id.as_str(), s.truth.shoot_id);
    assert!(same_path(&source.root, &s.root));
    assert_eq!(source.frames.len(), 9);
    for (frame, t) in source.frames.iter().zip(&s.truth.frame) {
        assert_eq!(frame.index, t.index);
        assert_eq!(frame.frame_id.as_str(), t.frame_id);
        let files: Vec<(String, Format, Role)> = frame
            .files
            .iter()
            .map(|f| (f.path.clone(), f.format, f.role))
            .collect();
        let want: Vec<(String, Format, Role)> = t
            .file
            .iter()
            .map(|f| (f.path.clone(), format_of(&f.format), role_of(&f.role)))
            .collect();
        assert_eq!(files, want, "frame {}", t.index);
        assert_eq!(frame.files[0].path, t.primary);
        if t.index == 0 {
            assert_eq!(frame.decision, pick(0, Some(Label::Green)));
        } else {
            assert_eq!(
                frame.decision,
                FrameDecision {
                    flag: Flag::None,
                    stars: 0,
                    label: None,
                    source: Source::Auto
                },
                "frame {}",
                t.index
            );
        }
    }
    let plan = plan_ok(&source, &options(Target::Lightroom), &RealFs);
    run_ok(&plan, &s, &RealFs);
    assert_eq!(text(&s.read("IMG_0001.xmp")), SPEC_ADOBE_TEMPLATE);
}

/// Planning rules: an existing sidecar is found case-insensitively in the file's folder
/// (`IMG_0002.XMP` counts) and merged under its own name.
#[test]
fn planning_an_existing_sidecar_is_found_whatever_its_case() {
    let s = shoot();
    fs::rename(s.file("IMG_0002.xmp"), s.file("IMG_0002.XMP")).unwrap();
    let source = s.source(&[(1, pick(4, None))]);
    let plan = plan_ok(&source, &options(Target::Lightroom), &RealFs);
    let doc = document(plan.document());
    assert_eq!(
        (&doc["sidecars_new"], &doc["sidecars_merged"]),
        (&json!(0), &json!(1))
    );
    let got = run_ok(&plan, &s, &RealFs);
    assert_eq!(got, report(&s.export_id(1), 0, 1, 0, 0));
    let listed = names(&s.root);
    assert!(listed.contains(&"IMG_0002.XMP".to_string()), "{listed:?}");
    assert!(!listed.contains(&"IMG_0002.xmp".to_string()), "{listed:?}");
    assert_eq!(
        s.read("IMG_0002.XMP"),
        case_file("merge-lightroom", "IMG_0002.xmp")
    );
}

fn conflict(path: &str, code: &str, message: &str) -> Value {
    json!({"path": path, "code": code, "message": message})
}

/// Scope 1 and Documents: under Lightroom Classic a selected DNG or JPEG frame is counted
/// `embedded_only`, a broken sidecar is `sidecar_unreadable`; each is a conflict with its message,
/// sorted by path then code, and nothing is planned for those frames.
#[test]
fn planning_embedded_only_and_unreadable_conflicts_carry_their_messages() {
    let s = shoot();
    let source = s.source(&[
        (6, pick(0, None)),
        (7, pick(0, None)),
        (8, pick(2, Some(Label::Red))),
    ]);
    let plan = plan_ok(&source, &options(Target::Lightroom), &RealFs);
    let doc = document(plan.document());
    assert_eq!(doc["frames"], 3);
    assert_eq!(doc["sidecars_new"], 0);
    assert_eq!(doc["sidecars_merged"], 0);
    assert_eq!(doc["embedded_only"], 2);
    assert_eq!(
        doc["conflicts"],
        json!([
            conflict(
                "IMG_0007.CR3",
                "sidecar_unreadable",
                "IMG_0007.CR3: the existing sidecar is not valid XMP; left unchanged."
            ),
            conflict(
                "IMG_0008.DNG",
                "embedded_only",
                "IMG_0008.DNG: Lightroom Classic reads ratings inside JPEG and DNG files, not \
                 from sidecars; not written."
            ),
            conflict(
                "IMG_0009.JPG",
                "embedded_only",
                "IMG_0009.JPG: Lightroom Classic reads ratings inside JPEG and DNG files, not \
                 from sidecars; not written."
            ),
        ])
    );
    let got = run_ok(&plan, &s, &RealFs);
    assert_eq!(
        got["skipped"],
        json!([
            {"path": "IMG_0007.CR3", "code": "sidecar_unreadable"},
            {"path": "IMG_0008.DNG", "code": "embedded_only"},
            {"path": "IMG_0009.JPG", "code": "embedded_only"},
        ])
    );
    assert_eq!(got["written"], 0);
    assert_eq!(s.read("IMG_0007.xmp"), planted("IMG_0007.xmp"));
    assert!(!s.file("IMG_0008.xmp").exists() && !s.file("IMG_0009.xmp").exists());
}

/// Planning rules, `sidecar_name_conflict`: a sidecar path that exists and is not a file, two
/// names that differ only in case, and two planned sidecars on one path; nothing is written for
/// those frames.
#[test]
fn planning_sidecar_name_conflicts() {
    // A folder named like the sidecar.
    let s = shoot();
    fs::create_dir(s.file("IMG_0001.xmp")).unwrap();
    let source = s.source(&[(0, pick(0, Some(Label::Green)))]);
    let plan = plan_ok(&source, &options(Target::Lightroom), &RealFs);
    let doc = document(plan.document());
    assert_eq!(
        doc["conflicts"],
        json!([conflict(
            "IMG_0001.CR3",
            "sidecar_name_conflict",
            "IMG_0001.CR3: another file uses the sidecar name IMG_0001.xmp; not written."
        )])
    );
    assert_eq!(doc["sidecars_new"], 0);
    let got = run_ok(&plan, &s, &RealFs);
    assert_eq!(
        got["skipped"],
        json!([{"path": "IMG_0001.CR3", "code": "sidecar_name_conflict"}])
    );
    assert_eq!(got["written"], 0);
    assert!(s.file("IMG_0001.xmp").is_dir());

    // Two names that differ only in case (shown by the listing).
    let s = shoot();
    let twin = FakeFs {
        case_twin: Some(("IMG_0002.xmp", "IMG_0002.XMP")),
        ..FakeFs::default()
    };
    let source = s.source(&[(1, pick(4, None))]);
    let plan = plan_ok(&source, &options(Target::Lightroom), &twin);
    let doc = document(plan.document());
    let conflicts = doc["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 1, "{doc}");
    assert_eq!(conflicts[0]["path"], "IMG_0002.CR3");
    assert_eq!(conflicts[0]["code"], "sidecar_name_conflict");
    let message = conflicts[0]["message"].as_str().unwrap();
    assert!(
        message == "IMG_0002.CR3: another file uses the sidecar name IMG_0002.xmp; not written."
            || message
                == "IMG_0002.CR3: another file uses the sidecar name IMG_0002.XMP; not written.",
        "{message}"
    );
    assert_eq!(doc["sidecars_merged"], 0);
    run_ok(&plan, &s, &twin);
    assert_eq!(s.read("IMG_0002.xmp"), planted("IMG_0002.xmp"));

    // Two frames (IMG_0011.CR3 and IMG_0011.NEF, RAWs sharing a stem) whose Lightroom sidecar is
    // the same IMG_0011.xmp.
    let s = shoot();
    fs::copy(s.file("IMG_0002.CR3"), s.file("IMG_0011.CR3")).unwrap();
    fs::copy(s.file("IMG_0003.CR3"), s.file("IMG_0011.NEF")).unwrap();
    let frame = |index: u32, path: &str, format: Format| ExportFrame {
        index,
        frame_id: FrameId(format!("{index:032x}")),
        files: vec![FileRef {
            path: path.to_string(),
            format,
            role: Role::Primary,
        }],
        decision: pick(2, None),
    };
    let source = ExportSource {
        shoot_id: s.shoot_id(),
        root: s.root.clone(),
        frames: vec![
            frame(0, "IMG_0011.CR3", Format::Cr3),
            frame(1, "IMG_0011.NEF", Format::Nef),
        ],
    };
    let plan = plan_ok(&source, &options(Target::Lightroom), &RealFs);
    let doc = document(plan.document());
    assert_eq!(
        doc["conflicts"],
        json!([
            conflict(
                "IMG_0011.CR3",
                "sidecar_name_conflict",
                "IMG_0011.CR3: another file uses the sidecar name IMG_0011.xmp; not written."
            ),
            conflict(
                "IMG_0011.NEF",
                "sidecar_name_conflict",
                "IMG_0011.NEF: another file uses the sidecar name IMG_0011.xmp; not written."
            ),
        ])
    );
    run_ok(&plan, &s, &RealFs);
    assert!(!s.file("IMG_0011.xmp").exists());
}

// ---------------------------------------------------------------------------------------------
// Acceptance 10: backups, the log and undo
// ---------------------------------------------------------------------------------------------

/// Acceptance 10: exporting over two existing sidecars backs both up (backup bytes equal the
/// planted files, named `<seq>-<file name>` in operation order) and logs every operation with
/// paths and SHA-256; `undo_export` restores them byte for byte and removes the new sidecar;
/// `list_exports` shows the export undone; a second undo is `already_undone`; an unknown export
/// is `not_found`. A second export of the shoot is numbered 0002; editing one sidecar after it
/// makes its undo report `undo_conflict` for that file and restore the rest.
#[test]
fn acceptance_10_backups_undo_conflicts_and_list() {
    let s = shoot();
    let decisions = [
        (0, pick(0, Some(Label::Green))),
        (1, pick(4, None)),
        (5, pick(0, None)),
    ];
    let opts = options(Target::Lightroom);
    let plan = plan_ok(&s.source(&decisions), &opts, &RealFs);
    let plan_id = document(plan.document())["plan_id"].clone();
    assert_eq!(plan.shoot_id().as_str(), s.truth.shoot_id);
    let first = s.export_id(1);
    assert_eq!(run_ok(&plan, &s, &RealFs), report(&first, 1, 2, 0, 0));

    assert_eq!(text(&s.read("IMG_0001.xmp")), SPEC_ADOBE_TEMPLATE);
    assert_eq!(
        s.read("IMG_0002.xmp"),
        case_file("merge-lightroom", "IMG_0002.xmp")
    );
    assert_eq!(
        s.read("IMG_0006.xmp"),
        case_file("merge-variants", "IMG_0006.xmp")
    );

    // Backups: operations by frame index, seq 1 the new IMG_0001.xmp, 2 and 3 the merges.
    let backups = s.backups_dir().join(&first);
    assert_eq!(names(&backups), ["2-IMG_0002.xmp", "3-IMG_0006.xmp"]);
    let sha_of = |file: &str| {
        s.truth
            .sidecar
            .iter()
            .find(|p| p.file == file)
            .unwrap_or_else(|| panic!("truth.toml lists {file}"))
            .sha256
            .clone()
    };
    for (backup, file) in [
        ("2-IMG_0002.xmp", "IMG_0002.xmp"),
        ("3-IMG_0006.xmp", "IMG_0006.xmp"),
    ] {
        let bytes = fs::read(backups.join(backup)).unwrap();
        assert_eq!(bytes, planted(file), "{backup}");
        assert_eq!(sha_hex(&bytes), sha_of(file), "{backup}");
    }

    // The log: the export line, then one line per operation, absolute paths.
    let log = s.log(&first);
    assert_eq!(log.len(), 4, "{log:?}");
    assert_eq!(log[0]["op"], "export");
    assert_eq!(log[0]["export_id"], first.as_str());
    assert_eq!(log[0]["shoot_id"], s.truth.shoot_id.as_str());
    assert_eq!(log[0]["target"], "lightroom");
    assert_eq!(log[0]["plan_id"], plan_id);
    assert_eq!(log[0]["ts"], fixed_time().to_string());
    let path_of = |v: &Value| PathBuf::from(v.as_str().expect("a path is a string"));
    assert_eq!(log[1]["op"], "sidecar_create");
    assert_eq!(log[1]["seq"], 1);
    assert!(path_of(&log[1]["path"]).is_absolute());
    assert!(same_path(
        &path_of(&log[1]["path"]),
        &s.file("IMG_0001.xmp")
    ));
    assert_eq!(log[1]["sha256"], sha_hex(SPEC_ADOBE_TEMPLATE.as_bytes()));
    for (line, seq, file, backup) in [
        (&log[2], 2, "IMG_0002.xmp", "2-IMG_0002.xmp"),
        (&log[3], 3, "IMG_0006.xmp", "3-IMG_0006.xmp"),
    ] {
        assert_eq!(line["op"], "sidecar_merge", "{line}");
        assert_eq!(line["seq"], seq, "{line}");
        assert!(same_path(&path_of(&line["path"]), &s.file(file)), "{line}");
        assert!(
            same_path(&path_of(&line["backup"]), &backups.join(backup)),
            "{line}"
        );
        assert_eq!(line["sha256_before"], sha_of(file), "{line}");
        assert_eq!(line["sha256_after"], file_sha(&s.file(file)), "{line}");
    }
    let ts = fixed_time().to_string();
    assert_eq!(
        exports_of(&s),
        json!([{"export_id": first, "target": "lightroom", "created": ts, "operations": 3, "undone": false}])
    );

    // Undo: the merges restored from their backups, the new sidecar removed.
    assert_eq!(
        undo_ok(&s, &first),
        json!({"export_id": first, "restored": 2, "removed": 1, "moved_back": 0, "errors": []})
    );
    assert!(!s.file("IMG_0001.xmp").exists());
    assert_eq!(s.read("IMG_0002.xmp"), planted("IMG_0002.xmp"));
    assert_eq!(s.read("IMG_0006.xmp"), planted("IMG_0006.xmp"));
    let log = s.log(&first);
    assert_eq!(log.len(), 5);
    assert_eq!(log[4], json!({"op": "undo", "ts": ts}));
    assert_eq!(
        exports_of(&s),
        json!([{"export_id": first, "target": "lightroom", "created": ts, "operations": 3, "undone": true}])
    );

    match export::undo_export(&s.data, &first, &env(), &RealFs) {
        Err(e @ ExportError::AlreadyUndone { .. }) => {
            assert_eq!(e.code(), "already_undone");
            assert_eq!(e.to_string(), format!("Export {first} was already undone."));
        }
        Err(e) => panic!("a second undo gave {}: {e}", e.code()),
        Ok(r) => panic!("a second undo gave {}", document(&r)),
    }
    let unknown = format!("{}-0099", &s.truth.shoot_id[..8]);
    match export::undo_export(&s.data, &unknown, &env(), &RealFs) {
        Err(e @ ExportError::NotFound { .. }) => {
            assert_eq!(e.code(), "not_found");
            assert_eq!(e.to_string(), format!("No export {unknown}."));
        }
        Err(e) => panic!("an unknown undo gave {}: {e}", e.code()),
        Ok(r) => panic!("an unknown undo gave {}", document(&r)),
    }

    // A second export, then IMG_0002.xmp edited: undo leaves it and reports it.
    let plan = plan_ok(&s.source(&decisions), &opts, &RealFs);
    let second = s.export_id(2);
    assert_eq!(run_ok(&plan, &s, &RealFs), report(&second, 1, 2, 0, 0));
    let mut edited = s.read("IMG_0002.xmp");
    edited.extend_from_slice(b"<!-- edited in another program -->\n");
    fs::write(s.file("IMG_0002.xmp"), &edited).unwrap();
    let undone = undo_ok(&s, &second);
    assert_eq!(undone["export_id"], second.as_str());
    assert_eq!(undone["restored"], 1);
    assert_eq!(undone["removed"], 1);
    assert_eq!(undone["moved_back"], 0);
    let errors = undone["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{undone}");
    assert_eq!(errors[0]["code"], "undo_conflict");
    let conflict_path = errors[0]["path"].as_str().unwrap();
    assert!(Path::new(conflict_path).is_absolute(), "{conflict_path}");
    assert!(same_path(Path::new(conflict_path), &s.file("IMG_0002.xmp")));
    assert_eq!(
        errors[0]["message"],
        format!("{conflict_path} changed after the export; left as it is.")
    );
    assert_eq!(s.read("IMG_0002.xmp"), edited);
    assert_eq!(s.read("IMG_0006.xmp"), planted("IMG_0006.xmp"));
    assert!(!s.file("IMG_0001.xmp").exists());
    let list = exports_of(&s);
    let ids: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["export_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [first.as_str(), second.as_str()], "oldest first");
    assert_eq!(list[1]["undone"], json!(true));

    // Another shoot has no export.
    let other = ShootId("0123456789abcdef0123456789abcdef".to_string());
    match export::list_exports(&s.data, &other) {
        Ok(list) => assert_eq!(serde_json::to_value(&list).unwrap(), json!([])),
        Err(e) => panic!("{e}"),
    }
}

// ---------------------------------------------------------------------------------------------
// Acceptance 11: copy
// ---------------------------------------------------------------------------------------------

/// Acceptance 11: with `D/IMG_0001.CR3` present with other content, frame 0 is copied as
/// `IMG_0001 (2).CR3` with its companion `IMG_0001 (2).JPG` and its sidecar `IMG_0001 (2).xmp`;
/// frame 4's darktable-named sidecar travels renamed with it (`IMG_0005 (2).CR3.xmp`). With
/// sidecars at the destination (the default with a copy) nothing is written beside the originals.
#[test]
fn acceptance_11_copy_renames_on_collision() {
    let s = shoot();
    let d = s.dest("copies");
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("IMG_0001.CR3"), b"other content").unwrap();
    fs::write(d.join("IMG_0005.CR3"), b"other content too").unwrap();
    let before = tree(&s.root);
    let source = s.source(&[(0, pick(0, Some(Label::Green))), (4, pick(0, None))]);
    let opts = ExportOptions {
        copy_to: Some(d.clone()),
        ..options(Target::Lightroom)
    };
    let plan = plan_ok(&source, &opts, &RealFs);
    let doc = document(plan.document());
    assert_eq!(doc["copies"], 4);
    assert_eq!(
        doc["bytes"],
        s.size("IMG_0001.CR3")
            + s.size("IMG_0001.JPG")
            + s.size("IMG_0005.CR3")
            + s.size("IMG_0005.CR3.xmp")
    );
    assert_eq!(doc["destination"], json!(d.to_str().unwrap()));
    assert_eq!(doc["sidecars_new"], 2);
    assert_eq!(
        run_ok(&plan, &s, &RealFs),
        report(&s.export_id(1), 2, 0, 4, 0)
    );

    assert_eq!(
        names(&d),
        [
            "IMG_0001 (2).CR3",
            "IMG_0001 (2).JPG",
            "IMG_0001 (2).xmp",
            "IMG_0001.CR3",
            "IMG_0005 (2).CR3",
            "IMG_0005 (2).CR3.xmp",
            "IMG_0005 (2).xmp",
            "IMG_0005.CR3",
        ]
    );
    assert_eq!(fs::read(d.join("IMG_0001.CR3")).unwrap(), b"other content");
    assert_eq!(
        fs::read(d.join("IMG_0001 (2).CR3")).unwrap(),
        s.read("IMG_0001.CR3")
    );
    assert_eq!(
        fs::read(d.join("IMG_0001 (2).JPG")).unwrap(),
        s.read("IMG_0001.JPG")
    );
    assert_eq!(
        text(&fs::read(d.join("IMG_0001 (2).xmp")).unwrap()),
        SPEC_ADOBE_TEMPLATE
    );
    assert_eq!(
        fs::read(d.join("IMG_0005 (2).CR3")).unwrap(),
        s.read("IMG_0005.CR3")
    );
    assert_eq!(
        fs::read(d.join("IMG_0005 (2).CR3.xmp")).unwrap(),
        planted("IMG_0005.CR3.xmp")
    );
    assert_eq!(
        text(&fs::read(d.join("IMG_0005 (2).xmp")).unwrap()),
        adobe_template(1, None)
    );
    assert_eq!(
        tree(&s.root),
        before,
        "nothing is written beside the originals"
    );
}

/// Acceptance 11: a file whose identical content is already at its destination path is skipped
/// as `already_there` (its source path in `skipped`, not counted in `copies` or `bytes`); the
/// rest of the frame is copied under its own name. With `sidecars: both` a sidecar is also
/// written beside the original.
#[test]
fn acceptance_11_identical_content_is_already_there() {
    let s = shoot();
    let d = s.dest("again");
    fs::create_dir_all(&d).unwrap();
    fs::copy(s.file("IMG_0001.CR3"), d.join("IMG_0001.CR3")).unwrap();
    let source = s.source(&[(0, pick(0, Some(Label::Green)))]);
    let opts = ExportOptions {
        copy_to: Some(d.clone()),
        sidecars: Some(SidecarPlace::Both),
        ..options(Target::Lightroom)
    };
    let plan = plan_ok(&source, &opts, &RealFs);
    let doc = document(plan.document());
    assert_eq!(doc["copies"], 1);
    assert_eq!(doc["bytes"], s.size("IMG_0001.JPG"));
    assert_eq!(doc["sidecars_new"], 2);
    let got = run_ok(&plan, &s, &RealFs);
    let mut want = report(&s.export_id(1), 2, 0, 1, 0);
    want["skipped"] = json!([{"path": "IMG_0001.CR3", "code": "already_there"}]);
    assert_eq!(got, want);
    assert_eq!(names(&d), ["IMG_0001.CR3", "IMG_0001.JPG", "IMG_0001.xmp"]);
    assert_eq!(
        fs::read(d.join("IMG_0001.JPG")).unwrap(),
        s.read("IMG_0001.JPG")
    );
    assert_eq!(
        text(&fs::read(d.join("IMG_0001.xmp")).unwrap()),
        SPEC_ADOBE_TEMPLATE
    );
    assert_eq!(text(&s.read("IMG_0001.xmp")), SPEC_ADOBE_TEMPLATE);
}

/// Scope 8: with `rejects_to`, a rejected frame goes to its own folder with its existing
/// sidecar, which is merged there (with a backup) while the original beside the source stays.
#[test]
fn acceptance_11_rejects_go_to_their_own_folder_with_their_sidecars() {
    let s = shoot();
    let (d, r) = (s.dest("keepers"), s.dest("rejects"));
    let source = s.source(&[(0, pick(0, Some(Label::Green))), (2, reject(1, None))]);
    let opts = ExportOptions {
        selection: Selection::PicksAndRejects,
        copy_to: Some(d.clone()),
        rejects_to: Some(r.clone()),
        ..options(Target::Lightroom)
    };
    let plan = plan_ok(&source, &opts, &RealFs);
    let doc = document(plan.document());
    assert_eq!(doc["copies"], 4);
    assert_eq!(
        doc["bytes"],
        s.size("IMG_0001.CR3")
            + s.size("IMG_0001.JPG")
            + s.size("IMG_0003.CR3")
            + s.size("IMG_0003.xmp")
    );
    assert_eq!(
        (&doc["sidecars_new"], &doc["sidecars_merged"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(
        run_ok(&plan, &s, &RealFs),
        report(&s.export_id(1), 1, 1, 4, 0)
    );
    assert_eq!(names(&d), ["IMG_0001.CR3", "IMG_0001.JPG", "IMG_0001.xmp"]);
    assert_eq!(names(&r), ["IMG_0003.CR3", "IMG_0003.xmp"]);
    assert_eq!(
        fs::read(r.join("IMG_0003.CR3")).unwrap(),
        s.read("IMG_0003.CR3")
    );
    assert_eq!(
        text(&fs::read(r.join("IMG_0003.xmp")).unwrap()),
        IMG_0003_REJECTED_RED
    );
    assert_eq!(s.read("IMG_0003.xmp"), planted("IMG_0003.xmp"));
    // The merge at the destination backed up the travelled copy.
    let backups = s.backups_dir().join(s.export_id(1));
    let files = names(&backups);
    assert_eq!(files.len(), 1, "{files:?}");
    assert!(files[0].ends_with("-IMG_0003.xmp"), "{files:?}");
    assert_eq!(
        fs::read(backups.join(&files[0])).unwrap(),
        planted("IMG_0003.xmp")
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 12: move
// ---------------------------------------------------------------------------------------------

/// Acceptance 12: a move on one volume is a rename: the sources are gone, the destination holds
/// the same bytes, the log's `method` is `rename`; undo moves them back and removes the new
/// sidecar (folders created at the destination are left).
#[test]
fn acceptance_12_move_on_one_volume_is_a_rename() {
    let s = shoot();
    let m = s.dest("moved");
    let (cr3, jpg) = (
        file_sha(&s.file("IMG_0001.CR3")),
        file_sha(&s.file("IMG_0001.JPG")),
    );
    let source = s.source(&[(0, pick(0, Some(Label::Green)))]);
    let opts = ExportOptions {
        move_to: Some(m.clone()),
        ..options(Target::Lightroom)
    };
    let plan = plan_ok(&source, &opts, &RealFs);
    let doc = document(plan.document());
    assert_eq!((&doc["copies"], &doc["moves"]), (&json!(0), &json!(2)));
    let id = s.export_id(1);
    assert_eq!(run_ok(&plan, &s, &RealFs), report(&id, 1, 0, 0, 2));
    assert!(!s.file("IMG_0001.CR3").exists() && !s.file("IMG_0001.JPG").exists());
    assert_eq!(file_sha(&m.join("IMG_0001.CR3")), cr3);
    assert_eq!(file_sha(&m.join("IMG_0001.JPG")), jpg);
    assert_eq!(
        text(&fs::read(m.join("IMG_0001.xmp")).unwrap()),
        SPEC_ADOBE_TEMPLATE
    );
    assert!(!s.file("IMG_0001.xmp").exists());
    let moves: Vec<Value> = s
        .log(&id)
        .into_iter()
        .filter(|l| l["op"] == "move")
        .collect();
    assert_eq!(moves.len(), 2);
    for line in &moves {
        assert_eq!(line["method"], "rename", "{line}");
    }
    assert_eq!(moves[0]["sha256"], cr3.as_str());
    assert!(same_path(
        &PathBuf::from(moves[0]["to"].as_str().unwrap()),
        &m.join("IMG_0001.CR3")
    ));

    assert_eq!(
        undo_ok(&s, &id),
        json!({"export_id": id, "restored": 0, "removed": 1, "moved_back": 2, "errors": []})
    );
    assert_eq!(file_sha(&s.file("IMG_0001.CR3")), cr3);
    assert_eq!(file_sha(&s.file("IMG_0001.JPG")), jpg);
    assert!(m.is_dir(), "folders created at a destination are left");
    assert!(names(&m).is_empty(), "{:?}", names(&m));
}

/// Acceptance 12: where the rename crosses volumes, the move is a copy, a SHA-256 check, then a
/// delete (`method` `copy_delete`); when the copy does not match, the original stays and the
/// report has `move_verify_failed` for the frame, whose other operations are skipped.
#[test]
fn acceptance_12_move_across_volumes_with_a_bad_copy_keeps_the_original() {
    let s = shoot();
    let m = s.dest("other-volume");
    let original = s.read("IMG_0001.CR3");
    let source = s.source(&[(0, pick(0, Some(Label::Green)))]);
    let opts = ExportOptions {
        move_to: Some(m.clone()),
        ..options(Target::Lightroom)
    };
    let bad = FakeFs {
        rename_crosses_devices: true,
        corrupt_copies: true,
        ..FakeFs::default()
    };
    let plan = plan_ok(&source, &opts, &bad);
    let got = run_ok(&plan, &s, &bad);
    let mut want = report(&s.export_id(1), 0, 0, 0, 0);
    want["errors"] = json!([{
        "path": "IMG_0001.CR3",
        "code": "move_verify_failed",
        "message": "IMG_0001.CR3: the copy did not match the original, so the original was kept."
    }]);
    assert_eq!(got, want);
    assert_eq!(s.read("IMG_0001.CR3"), original);
    assert!(s.file("IMG_0001.JPG").exists());
    assert!(!m.join("IMG_0001.xmp").exists());

    // The same with a good copy: moved by copy, check and delete.
    let s = shoot();
    let m = s.dest("other-volume");
    let cr3 = file_sha(&s.file("IMG_0001.CR3"));
    let crossing = FakeFs {
        rename_crosses_devices: true,
        ..FakeFs::default()
    };
    let opts = ExportOptions {
        move_to: Some(m.clone()),
        ..options(Target::Lightroom)
    };
    let plan = plan_ok(
        &s.source(&[(0, pick(0, Some(Label::Green)))]),
        &opts,
        &crossing,
    );
    let id = s.export_id(1);
    assert_eq!(run_ok(&plan, &s, &crossing), report(&id, 1, 0, 0, 2));
    assert!(!s.file("IMG_0001.CR3").exists());
    assert_eq!(file_sha(&m.join("IMG_0001.CR3")), cr3);
    for line in s.log(&id).iter().filter(|l| l["op"] == "move") {
        assert_eq!(line["method"], "copy_delete", "{line}");
    }
}

/// Scope 8: every copy is checked against its SHA-256; a copy that does not match is removed
/// and reported as `copy_verify_failed`, and the frame's other operations are skipped.
#[test]
fn copy_verify_failed_removes_the_bad_copy() {
    let s = shoot();
    let d = s.dest("copies");
    let source = s.source(&[(0, pick(0, Some(Label::Green)))]);
    let opts = ExportOptions {
        copy_to: Some(d.clone()),
        ..options(Target::Lightroom)
    };
    let bad = FakeFs {
        corrupt_copies: true,
        ..FakeFs::default()
    };
    let plan = plan_ok(&source, &opts, &bad);
    let got = run_ok(&plan, &s, &bad);
    let mut want = report(&s.export_id(1), 0, 0, 0, 0);
    want["errors"] = json!([{
        "path": "IMG_0001.CR3",
        "code": "copy_verify_failed",
        "message": "IMG_0001.CR3: the copy did not match the original and was removed."
    }]);
    assert_eq!(got, want);
    assert!(!d.join("IMG_0001.CR3").exists());
    assert!(!d.join("IMG_0001.xmp").exists());
}

// ---------------------------------------------------------------------------------------------
// Acceptance 13: guards
// ---------------------------------------------------------------------------------------------

/// Acceptance 13: a destination equal to the shoot folder or inside it (compared by path
/// components, case-insensitively) is refused with `destination_inside_source` and its message;
/// nothing is written.
#[test]
fn acceptance_13_destination_inside_the_shoot_is_refused() {
    let s = shoot();
    let before = tree(&s.root);
    let source = s.source(&[(0, pick(0, None)), (2, reject(0, None))]);
    let upper = s.root.parent().unwrap().join("SHOOT").join("sub");
    let outside = s.dest("fine");
    let cases: Vec<(&str, ExportOptions)> = vec![
        (
            "copy_to <shoot>/sub",
            ExportOptions {
                copy_to: Some(s.root.join("sub")),
                ..options(Target::Lightroom)
            },
        ),
        (
            "copy_to <shoot>",
            ExportOptions {
                copy_to: Some(s.root.clone()),
                ..options(Target::Lightroom)
            },
        ),
        (
            "move_to <shoot>/a/b",
            ExportOptions {
                move_to: Some(s.root.join("a").join("b")),
                ..options(Target::Lightroom)
            },
        ),
        (
            "copy_to <SHOOT>/sub",
            ExportOptions {
                copy_to: Some(upper),
                ..options(Target::Lightroom)
            },
        ),
        (
            "rejects_to <shoot>/rejects",
            ExportOptions {
                selection: Selection::PicksAndRejects,
                copy_to: Some(outside.clone()),
                rejects_to: Some(s.root.join("rejects")),
                ..options(Target::Lightroom)
            },
        ),
    ];
    for (what, opts) in cases {
        let e = plan_err(&source, &opts, &RealFs);
        assert!(
            matches!(e, ExportError::DestinationInsideSource),
            "{what}: {}",
            e.code()
        );
        assert_eq!(e.code(), "destination_inside_source", "{what}");
        assert_eq!(
            e.to_string(),
            "Choose a destination outside the shoot folder.",
            "{what}"
        );
    }
    assert_eq!(tree(&s.root), before);
    assert!(!outside.exists());
}

/// Acceptance 13: with 1,000 bytes free the plan is refused with `not_enough_space`: need = the
/// bytes of its copies plus 64 KiB per sidecar written at the destination, and the message gives
/// both sizes in MB.
#[test]
fn acceptance_13_not_enough_space() {
    let s = shoot();
    let d = s.dest("small-card");
    let source = s.source(&[(0, pick(0, Some(Label::Green)))]);
    let opts = ExportOptions {
        copy_to: Some(d.clone()),
        ..options(Target::Lightroom)
    };
    let tiny = FakeFs {
        free: Some(1_000),
        ..FakeFs::default()
    };
    let need = s.size("IMG_0001.CR3") + s.size("IMG_0001.JPG") + 65_536;
    let e = plan_err(&source, &opts, &tiny);
    match e {
        ExportError::NotEnoughSpace { need: n, free } => {
            assert_eq!((n, free), (need, 1_000));
        }
        ref other => panic!("expected not_enough_space, got {}", other.code()),
    }
    assert_eq!(e.code(), "not_enough_space");
    assert_eq!(
        e.to_string(),
        format!(
            "Not enough free space at the destination: {} needed, 0.0 MB free.",
            mb(need)
        )
    );
    assert!(!d.exists());
}

/// Acceptance 13: a source in which one frame's file is named `IMG_0010.xmp` and another frame is
/// `IMG_0010.CR3`, exported for Lightroom Classic, is refused with `target_is_original` naming that
/// path; the file is left as it is.
#[test]
fn acceptance_13_target_is_original() {
    let s = shoot();
    fs::copy(s.file("IMG_0002.CR3"), s.file("IMG_0010.CR3")).unwrap();
    fs::write(s.file("IMG_0010.xmp"), SPEC_ADOBE_TEMPLATE).unwrap();
    let frame = |index: u32, path: &str, format: Format, decision| ExportFrame {
        index,
        frame_id: FrameId(format!("{:032x}", index + 100)),
        files: vec![FileRef {
            path: path.to_string(),
            format,
            role: Role::Primary,
        }],
        decision,
    };
    let source = ExportSource {
        shoot_id: s.shoot_id(),
        root: s.root.clone(),
        frames: vec![
            frame(0, "IMG_0010.xmp", Format::Jpeg, unflagged()),
            frame(1, "IMG_0010.CR3", Format::Cr3, pick(3, None)),
        ],
    };
    let e = plan_err(&source, &options(Target::Lightroom), &RealFs);
    let ExportError::TargetIsOriginal { path } = &e else {
        panic!("expected target_is_original, got {}", e.code());
    };
    assert!(path.is_absolute(), "{}", path.display());
    assert!(
        same_path(path, &s.file("IMG_0010.xmp")),
        "{}",
        path.display()
    );
    assert_eq!(e.code(), "target_is_original");
    assert_eq!(
        e.to_string(),
        format!(
            "{} is one of the shoot's originals; Keepers never writes it.",
            path.display()
        )
    );
    assert_eq!(text(&s.read("IMG_0010.xmp")), SPEC_ADOBE_TEMPLATE);
}

// ---------------------------------------------------------------------------------------------
// Acceptance 14: plan then run
// ---------------------------------------------------------------------------------------------

fn touch_later(path: &Path) {
    let file = fs::File::options().write(true).open(path).unwrap();
    let later = fs::metadata(path).unwrap().modified().unwrap() + Duration::from_secs(3_600);
    file.set_modified(later).unwrap();
}

/// Acceptance 14 (and Scope 9): the plan id is the same for the same files and options and
/// changes with them; `check_plan` passes right after planning. Changing a source file's mtime,
/// editing an existing sidecar it read, or a planned new sidecar appearing makes `check_plan`
/// and `run_export` refuse with `plan_stale` and write nothing: no log, no backup, no sidecar.
#[test]
fn acceptance_14_a_stale_plan_writes_nothing() {
    let decisions = [(0, pick(0, Some(Label::Green))), (1, pick(4, None))];
    let s = shoot();
    let opts = options(Target::Lightroom);
    let plan = plan_ok(&s.source(&decisions), &opts, &RealFs);
    let again = plan_ok(&s.source(&decisions), &opts, &RealFs);
    let id = document(plan.document())["plan_id"].clone();
    assert_eq!(document(again.document())["plan_id"], id);
    let other = plan_ok(
        &s.source(&decisions),
        &ExportOptions {
            unrated_pick_stars: 2,
            ..options(Target::Lightroom)
        },
        &RealFs,
    );
    assert_ne!(document(other.document())["plan_id"], id);
    if let Err(e) = export::check_plan(&plan, &RealFs) {
        panic!("a fresh plan is current: {e}");
    }

    type Edit = fn(&Shoot);
    let changes: [(&str, Edit); 3] = [
        ("a source file's mtime", |s| {
            touch_later(&s.file("IMG_0001.CR3"))
        }),
        ("an existing sidecar edited", |s| {
            let mut bytes = s.read("IMG_0002.xmp");
            bytes.extend_from_slice(b"\n");
            fs::write(s.file("IMG_0002.xmp"), bytes).unwrap();
        }),
        ("a planned new sidecar appeared", |s| {
            fs::write(s.file("IMG_0001.xmp"), b"written by another program").unwrap();
        }),
    ];
    for (what, change) in changes {
        let s = shoot();
        let plan = plan_ok(&s.source(&decisions), &opts, &RealFs);
        change(&s);
        let shoot_files = tree(&s.root);
        match export::check_plan(&plan, &RealFs) {
            Err(e @ ExportError::PlanStale) => {
                assert_eq!(e.code(), "plan_stale", "{what}");
                assert_eq!(
                    e.to_string(),
                    "Files changed since the export was planned. Plan again.",
                    "{what}"
                );
            }
            Err(e) => panic!("{what}: check_plan gave {}", e.code()),
            Ok(()) => panic!("{what}: check_plan passed"),
        }
        match export::run_export(
            &plan,
            &s.data,
            &env(),
            &RealFs,
            &NoProgress,
            &CancelToken::new(),
        ) {
            Err(ExportError::PlanStale) => {}
            Err(e) => panic!("{what}: run_export gave {}", e.code()),
            Ok(r) => panic!("{what}: run_export ran: {}", document(&r)),
        }
        assert_eq!(tree(&s.root), shoot_files, "{what}: nothing written");
        assert!(
            tree(&s.data.data.join("exports")).is_empty(),
            "{what}: no log"
        );
        assert!(
            tree(&s.data.data.join("backups")).is_empty(),
            "{what}: no backup"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Acceptance 15: dry run
// ---------------------------------------------------------------------------------------------

/// Acceptance 15: planning (a dry run) changes nothing (the tree hash and times of the shoot
/// folder, the data folder's `exports` and `backups`, no destination created) and the summary
/// sentence has the planned counts: the copy clause with its size and destination, the move
/// clause with both destinations, and no clause when nothing is copied or moved.
#[test]
fn acceptance_15_dry_run_changes_nothing_and_summarises() {
    let s = shoot();
    let files = tree(&s.root);
    let file_times = times(&s.root);
    let decisions = [
        (0, pick(0, Some(Label::Green))),
        (1, pick(4, None)),
        (2, reject(0, None)),
    ];

    let plan = plan_ok(&s.source(&decisions), &options(Target::Lightroom), &RealFs);
    let doc = document(plan.document());
    assert_eq!(doc["frames"], 2);
    assert_eq!(doc["destination"], Value::Null);
    assert_eq!(
        doc["summary"],
        "Will write 1 new sidecars and update 1 (backing up 1). No original file is changed."
    );

    let d = s.dest("copies");
    let copy = ExportOptions {
        copy_to: Some(d.clone()),
        ..options(Target::Lightroom)
    };
    let plan = plan_ok(&s.source(&decisions), &copy, &RealFs);
    let doc = document(plan.document());
    let bytes = s.size("IMG_0001.CR3")
        + s.size("IMG_0001.JPG")
        + s.size("IMG_0002.CR3")
        + s.size("IMG_0002.xmp");
    assert_eq!(doc["selection"], "picks");
    assert_eq!(doc["target"], "lightroom");
    assert_eq!(
        (
            &doc["sidecars_new"],
            &doc["sidecars_merged"],
            &doc["backups"]
        ),
        (&json!(1), &json!(1), &json!(1))
    );
    assert_eq!((&doc["copies"], &doc["moves"]), (&json!(4), &json!(0)));
    assert_eq!(doc["bytes"], bytes);
    assert_eq!(doc["embedded_only"], 0);
    assert_eq!(doc["conflicts"], json!([]));
    assert_eq!(
        doc["summary"],
        format!(
            "Will write 1 new sidecars and update 1 (backing up 1), copy 4 files ({}) to {}. No \
             original file is changed.",
            mb(bytes),
            d.display()
        )
    );

    let (m, r) = (s.dest("moved"), s.dest("rejected"));
    let mv = ExportOptions {
        selection: Selection::PicksAndRejects,
        move_to: Some(m.clone()),
        rejects_to: Some(r.clone()),
        ..options(Target::Lightroom)
    };
    let plan = plan_ok(&s.source(&decisions), &mv, &RealFs);
    let doc = document(plan.document());
    let bytes = bytes + s.size("IMG_0003.CR3") + s.size("IMG_0003.xmp");
    assert_eq!(doc["selection"], "picks-and-rejects");
    assert_eq!(doc["frames"], 3);
    assert_eq!((&doc["copies"], &doc["moves"]), (&json!(0), &json!(6)));
    assert_eq!(doc["destination"], json!(m.to_str().unwrap()));
    assert_eq!(
        doc["summary"],
        format!(
            "Will write 1 new sidecars and update 2 (backing up 2), move 6 files ({}) to {} and \
             {}. No original file is changed.",
            mb(bytes),
            m.display(),
            r.display()
        )
    );

    assert_eq!(tree(&s.root), files);
    assert_eq!(times(&s.root), file_times);
    assert!(tree(&s.data.data.join("exports")).is_empty());
    assert!(tree(&s.data.data.join("backups")).is_empty());
    assert!(
        !s.tmp.path().join("out").exists(),
        "no destination is created"
    );
}

// ---------------------------------------------------------------------------------------------
// Run: failures, cancel and progress
// ---------------------------------------------------------------------------------------------

/// Planning rules, Run: a failed write is an `io` error for the frame (`{name}: {error}`), its
/// remaining operations are skipped and the next frame goes on.
#[test]
fn an_io_error_skips_the_rest_of_the_frame_and_the_next_frame_goes_on() {
    let s = shoot();
    let failing = FakeFs {
        fail_write_named: Some("IMG_0001.xmp"),
        ..FakeFs::default()
    };
    let source = s.source(&[(0, pick(0, Some(Label::Green))), (1, pick(4, None))]);
    let plan = plan_ok(&source, &options(Target::Lightroom), &failing);
    let got = run_ok(&plan, &s, &failing);
    let mut want = report(&s.export_id(1), 0, 1, 0, 0);
    want["errors"] = json!([{
        "path": "IMG_0001.CR3",
        "code": "io",
        "message": "IMG_0001.CR3: the disk refused the write"
    }]);
    assert_eq!(got, want);
    assert!(!s.file("IMG_0001.xmp").exists());
    assert_eq!(
        s.read("IMG_0002.xmp"),
        case_file("merge-lightroom", "IMG_0002.xmp")
    );
}

/// Planning rules, Run: progress is reported in the stage `export` with total = operations, and
/// a cancel is checked between frames: the frame being written finishes, the next is not
/// started, and the report says `cancelled: true`.
#[test]
fn run_reports_progress_and_stops_between_frames_when_cancelled() {
    let s = shoot();
    let source = s.source(&[(0, pick(0, Some(Label::Green))), (1, pick(4, None))]);
    let plan = plan_ok(&source, &options(Target::Lightroom), &RealFs);
    let cancel = CancelToken::new();
    let events: Mutex<Vec<ProgressEvent>> = Mutex::new(Vec::new());
    let progress = |event: &ProgressEvent| {
        if let ProgressEvent::Progress { done, .. } = event
            && *done >= 1
        {
            cancel.cancel();
        }
        events.lock().unwrap().push(event.clone());
    };
    let got = match export::run_export(&plan, &s.data, &env(), &RealFs, &progress, &cancel) {
        Ok(r) => document(&r),
        Err(e) => panic!("{e}"),
    };
    assert_eq!(got["cancelled"], json!(true));
    assert_eq!(got["written"], 1);
    assert_eq!(got["merged"], 0);
    assert_eq!(text(&s.read("IMG_0001.xmp")), SPEC_ADOBE_TEMPLATE);
    assert_eq!(s.read("IMG_0002.xmp"), planted("IMG_0002.xmp"));
    let events = events.into_inner().unwrap();
    assert!(
        events.iter().any(|e| matches!(
            e,
            ProgressEvent::Stage { stage, total } if stage == "export" && *total == 2
        )),
        "{events:?}"
    );
    for event in &events {
        match event {
            ProgressEvent::Stage { stage, total }
            | ProgressEvent::Progress { stage, total, .. } => {
                assert_eq!((stage.as_str(), *total), ("export", 2), "{events:?}")
            }
            ProgressEvent::Done { stage } => assert_eq!(stage, "export"),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Error codes and messages
// ---------------------------------------------------------------------------------------------

/// Interfaces and Messages: the code and message of every `ExportError`; sizes are
/// `{:.1} MB` of bytes / 1e6.
#[test]
fn every_export_error_has_its_code_and_message() {
    let original = std::env::temp_dir().join("shoot").join("IMG_0010.xmp");
    let cases: Vec<(ExportError, &str, String)> = vec![
        (
            ExportError::DestinationInsideSource,
            "destination_inside_source",
            "Choose a destination outside the shoot folder.".into(),
        ),
        (
            ExportError::NotEnoughSpace {
                need: 2_500_000,
                free: 1_000,
            },
            "not_enough_space",
            "Not enough free space at the destination: 2.5 MB needed, 0.0 MB free.".into(),
        ),
        (
            ExportError::NotEnoughSpace {
                need: 1_234_567,
                free: 999_999,
            },
            "not_enough_space",
            "Not enough free space at the destination: 1.2 MB needed, 1.0 MB free.".into(),
        ),
        (
            ExportError::PlanStale,
            "plan_stale",
            "Files changed since the export was planned. Plan again.".into(),
        ),
        (
            ExportError::TargetIsOriginal {
                path: original.clone(),
            },
            "target_is_original",
            format!(
                "{} is one of the shoot's originals; Keepers never writes it.",
                original.display()
            ),
        ),
        (
            ExportError::NotFound {
                export_id: "5c1f0e9a-0007".into(),
            },
            "not_found",
            "No export 5c1f0e9a-0007.".into(),
        ),
        (
            ExportError::AlreadyUndone {
                export_id: "5c1f0e9a-0001".into(),
            },
            "already_undone",
            "Export 5c1f0e9a-0001 was already undone.".into(),
        ),
    ];
    for (error, code, message) in cases {
        assert_eq!(error.code(), code);
        assert_eq!(error.to_string(), message, "{code}");
    }
    let io_error = ExportError::Io("the disk is full".into());
    assert_eq!(io_error.code(), "io");
    assert!(
        io_error.to_string().contains("the disk is full"),
        "{io_error}"
    );
}
