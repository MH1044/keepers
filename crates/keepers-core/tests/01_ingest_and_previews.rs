//! Module 01 (ingest and previews): the acceptance tests of `docs/modules/01-ingest-and-previews.md`
//! that are code tests, and tests for every per-file message of its Messages table.
//!
//! Expected values come from each generated set's `truth.toml` (true by construction), from the
//! identity definitions of `docs/ARCHITECTURE.md` §4 computed here by hand, and from the TIFF,
//! EXIF and ISO-BMFF layouts the fixtures were built with. The generated sets live in
//! `tests/fixtures/gen/` (`cargo run -p keepers-fixtures -- --out tests/fixtures/gen --seed 1`).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use keepers_core::env::{
    CancelToken, DirEntryInfo, Env, FileMeta, FixedClock, FsReader, OriginalReader, Timestamp,
};
use keepers_core::ingest::{
    self, FileErrorCode, Format, FrameInfo, Matched, Role, ScanError, ScanOptions, ScanResult,
    ShootCache,
};
use keepers_core::paths::DataDir;
use keepers_core::progress::{NoProgress, Progress, ProgressEvent};
use serde::Deserialize;
use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------------------------
// Truth files
// ---------------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct SetTruth {
    shoot_id: String,
    frame_count: usize,
    supported_files: u64,
    #[serde(default)]
    frame: Vec<FrameTruth>,
    #[serde(default)]
    error: Vec<ErrorTruth>,
    #[serde(default)]
    marker_rgb: Vec<u8>,
    planted_file: Option<String>,
    #[serde(default)]
    forbidden_text: Vec<String>,
    #[serde(default)]
    forbidden_keys: Vec<String>,
}

#[derive(Deserialize)]
struct FrameTruth {
    index: u32,
    frame_id: String,
    primary: String,
    make: Option<String>,
    model: Option<String>,
    lens: Option<String>,
    capture_time: Option<String>,
    capture_offset: Option<String>,
    focal_mm: Option<f64>,
    shutter_s: Option<f64>,
    aperture: Option<f64>,
    iso: Option<u32>,
    orientation: u8,
    preview_stored_width: u32,
    preview_stored_height: u32,
    preview_width: u32,
    preview_height: u32,
    preview_source: String,
    thumb_width: u32,
    thumb_height: u32,
    working_width: u32,
    working_height: u32,
    file: Vec<FileTruth>,
}

#[derive(Deserialize)]
struct FileTruth {
    path: String,
    format: String,
    role: String,
    file_id: String,
    size_bytes: u64,
    #[serde(default)]
    candidate: Vec<CandidateTruth>,
}

#[derive(Deserialize)]
struct CandidateTruth {
    source: String,
    offset: u64,
    length: u64,
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
struct ErrorTruth {
    path: String,
    code: String,
    message: String,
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

fn truth(name: &str) -> SetTruth {
    let text = fs::read_to_string(gen_set(name).join("truth.toml")).expect("truth.toml reads");
    toml::from_str(&text).expect("truth.toml parses")
}

// ---------------------------------------------------------------------------------------------
// Environment, readers and progress
// ---------------------------------------------------------------------------------------------

const FIXED_CLOCK: &str = "2026-01-01T00:00:00.000Z";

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

/// Wraps the real file system, counting `read_at` calls per path and recording every folder
/// listed; optionally refuses to read one file name.
#[derive(Default)]
struct CountingReader {
    reads: Mutex<BTreeMap<PathBuf, usize>>,
    listed: Mutex<Vec<PathBuf>>,
    refuse: Option<String>,
}

impl CountingReader {
    fn refusing(name: &str) -> Self {
        CountingReader {
            refuse: Some(name.to_string()),
            ..CountingReader::default()
        }
    }

    fn total_reads(&self) -> usize {
        self.reads.lock().unwrap().values().sum()
    }

    /// The file names that received at least one `read_at` call.
    fn names_read(&self) -> BTreeSet<String> {
        self.reads
            .lock()
            .unwrap()
            .keys()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    fn listed_names(&self) -> Vec<String> {
        self.listed
            .lock()
            .unwrap()
            .iter()
            .map(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .collect()
    }
}

impl OriginalReader for CountingReader {
    fn metadata(&self, path: &Path) -> io::Result<FileMeta> {
        FsReader.metadata(path)
    }

    fn read_at(&self, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        *self
            .reads
            .lock()
            .unwrap()
            .entry(path.to_path_buf())
            .or_default() += 1;
        if let Some(name) = &self.refuse
            && path.file_name() == Some(OsStr::new(name))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "access denied in testing",
            ));
        }
        FsReader.read_at(path, offset, len)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntryInfo>> {
        self.listed.lock().unwrap().push(path.to_path_buf());
        FsReader.read_dir(path)
    }
}

/// Records every progress event as the JSON line the CLI prints, and can cancel a token when
/// `done` reaches a given count.
#[derive(Default)]
struct Recorder {
    lines: Mutex<Vec<String>>,
    cancel_at: Option<(u64, CancelToken)>,
    cancelled_at: Mutex<Option<Instant>>,
}

impl Progress for Recorder {
    fn report(&self, event: &ProgressEvent) {
        let line = serde_json::to_string(event).expect("a progress event serialises");
        self.lines.lock().unwrap().push(line);
        if let (Some((at, token)), ProgressEvent::Progress { done, .. }) = (&self.cancel_at, event)
            && done == at
            && !token.is_cancelled()
        {
            token.cancel();
            *self.cancelled_at.lock().unwrap() = Some(Instant::now());
        }
    }
}

impl Recorder {
    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

// ---------------------------------------------------------------------------------------------
// Scanning helpers
// ---------------------------------------------------------------------------------------------

fn options(data: &Path) -> ScanOptions {
    ScanOptions {
        data_dir: DataDir::under(data),
        threads: 1,
    }
}

fn describe(error: &ScanError) -> String {
    match error {
        ScanError::NotAFolder(path) => format!("not a folder: {}", path.display()),
        ScanError::NoSupportedFiles => "no supported files".to_string(),
        ScanError::Io(e) => format!("i/o error: {e}"),
        ScanError::JournalWrite(e) => format!("journal write failed: {e}"),
    }
}

fn scan_with(root: &Path, data: &Path, env: &Env, progress: &dyn Progress) -> ScanResult {
    match ingest::scan(root, &options(data), env, progress, &CancelToken::new()) {
        Ok(result) => result,
        Err(e) => panic!("scan of {} failed: {}", root.display(), describe(&e)),
    }
}

fn scan_ok(root: &Path, data: &Path) -> ScanResult {
    scan_with(root, data, &fixed_env(), &NoProgress)
}

fn code_name(code: &FileErrorCode) -> &'static str {
    match code {
        FileErrorCode::UnsupportedFormat => "unsupported_format",
        FileErrorCode::TruncatedFile => "truncated_file",
        FileErrorCode::CorruptContainer => "corrupt_container",
        FileErrorCode::NoPreview => "no_preview",
        FileErrorCode::Unreadable => "unreadable",
        FileErrorCode::DuplicateFile => "duplicate_file",
    }
}

fn format_name(format: &Format) -> &'static str {
    match format {
        Format::Jpeg => "jpeg",
        Format::Cr2 => "cr2",
        Format::Cr3 => "cr3",
        Format::Nef => "nef",
        Format::Arw => "arw",
        Format::Raf => "raf",
        Format::Orf => "orf",
        Format::Rw2 => "rw2",
        Format::Dng => "dng",
    }
}

fn role_name(role: &Role) -> &'static str {
    match role {
        Role::Primary => "primary",
        Role::Companion => "companion",
    }
}

fn all_formats() -> [Format; 9] {
    [
        Format::Jpeg,
        Format::Cr2,
        Format::Cr3,
        Format::Nef,
        Format::Arw,
        Format::Raf,
        Format::Orf,
        Format::Rw2,
        Format::Dng,
    ]
}

/// The format a file name's extension names (case-insensitive, Scope 1).
fn format_of(name: &str) -> Format {
    let ext = name.rsplit('.').next().unwrap().to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => Format::Jpeg,
        "cr2" => Format::Cr2,
        "cr3" => Format::Cr3,
        "nef" => Format::Nef,
        "arw" => Format::Arw,
        "raf" => Format::Raf,
        "orf" => Format::Orf,
        "rw2" => Format::Rw2,
        "dng" => Format::Dng,
        other => panic!("not a supported extension: {other}"),
    }
}

/// The frame whose primary file has this relative path.
fn frame_by_primary<'a>(result: &'a ScanResult, path: &str) -> &'a FrameInfo {
    result
        .frames
        .iter()
        .find(|f| f.files.first().is_some_and(|file| file.path == path))
        .unwrap_or_else(|| panic!("no frame has {path} as its primary"))
}

/// `(path, code, message)` of every per-file error, sorted by path bytewise.
fn errors_of(result: &ScanResult) -> Vec<(String, String, String)> {
    let mut errors: Vec<(String, String, String)> = result
        .errors
        .iter()
        .map(|e| {
            (
                e.rel_path.clone(),
                code_name(&e.code).to_string(),
                e.message.clone(),
            )
        })
        .collect();
    errors.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    errors
}

/// Values derived from rationals are compared within 1e-9 relative (`CONTRIBUTING.md`).
fn assert_close(actual: Option<f64>, expected: Option<f64>, what: &str) {
    match (actual, expected) {
        (None, None) => {}
        (Some(a), Some(e)) => assert!(
            (a - e).abs() <= 1e-9 * e.abs(),
            "{what}: expected {e}, got {a}"
        ),
        _ => panic!("{what}: expected {expected:?}, got {actual:?}"),
    }
}

/// Copies the files of a set (not `truth.toml`, not sub-folders) into `to`.
fn copy_set_files(set: &str, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(gen_set(set)).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() && entry.file_name() != "truth.toml" {
            fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Identities by hand (docs/ARCHITECTURE.md §4) and test images
// ---------------------------------------------------------------------------------------------

fn hex16(digest: &[u8]) -> String {
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 over "keepers-file-v1\n" ‖ u64le(size) ‖ content, where content is the whole file up
/// to 131,072 bytes, else its first 65,536 ‖ last 65,536 bytes; the first 16 bytes as hex.
fn file_id_by_hand(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"keepers-file-v1\n");
    hasher.update((bytes.len() as u64).to_le_bytes());
    if bytes.len() <= 131_072 {
        hasher.update(bytes);
    } else {
        hasher.update(&bytes[..65_536]);
        hasher.update(&bytes[bytes.len() - 65_536..]);
    }
    hex16(&hasher.finalize())
}

/// SHA-256 over "keepers-shoot-v1\n" and the sorted frame ids joined by "\n".
fn shoot_id_by_hand(frame_ids: &[String]) -> String {
    let mut sorted = frame_ids.to_vec();
    sorted.sort();
    let mut hasher = Sha256::new();
    hasher.update(b"keepers-shoot-v1\n");
    hasher.update(sorted.join("\n").as_bytes());
    hex16(&hasher.finalize())
}

/// A JPEG of one flat colour that depends on `seed`, with a block whose place depends on it
/// too, so every seed gives a different file.
fn test_jpeg(seed: u32, width: u32, height: u32) -> Vec<u8> {
    let colour = [
        (seed * 37 % 256) as u8,
        (seed * 91 % 256) as u8,
        (seed * 53 % 256) as u8,
    ];
    let mut img = image::RgbImage::from_pixel(width, height, image::Rgb(colour));
    let x0 = seed * 7 % (width / 2);
    let y0 = seed * 5 % (height / 2);
    for y in y0..y0 + height / 4 {
        for x in x0..x0 + width / 4 {
            img.put_pixel(x, y, image::Rgb([255 - colour[0], colour[2], colour[1]]));
        }
    }
    let mut out = io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
        .encode_image(&img)
        .expect("JPEG encodes");
    out.into_inner()
}

fn write_test_jpeg(path: &Path, seed: u32, width: u32, height: u32) -> Vec<u8> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let bytes = test_jpeg(seed, width, height);
    fs::write(path, &bytes).unwrap();
    bytes
}

/// Every file under `dir`, recursively (nothing when `dir` does not exist).
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.extend(files_under(&path));
            } else {
                out.push(path);
            }
        }
    }
    out
}

fn decode(path: &Path) -> image::RgbImage {
    image::open(path)
        .unwrap_or_else(|e| panic!("{} does not decode: {e}", path.display()))
        .to_rgb8()
}

/// Every frame of the set equals its `truth.toml` entry: index, id, files with formats and roles
/// (primary first), EXIF values and the oriented preview with its source.
fn assert_frames_match(result: &ScanResult, t: &SetTruth) {
    assert_eq!(result.frames.len(), t.frame_count, "frame count");
    assert_eq!(result.shoot_id.0, t.shoot_id, "shoot_id");
    for expected in &t.frame {
        let p = expected.primary.as_str();
        let frame = frame_by_primary(result, p);
        assert_eq!(frame.index, expected.index, "{p}: index");
        assert_eq!(frame.frame_id.0, expected.frame_id, "{p}: frame_id");
        let files: Vec<(String, &str, &str)> = frame
            .files
            .iter()
            .map(|f| (f.path.clone(), format_name(&f.format), role_name(&f.role)))
            .collect();
        let want: Vec<(String, &str, &str)> = expected
            .file
            .iter()
            .map(|f| (f.path.clone(), f.format.as_str(), f.role.as_str()))
            .collect();
        assert_eq!(files, want, "{p}: files");
        assert_eq!(frame.make, expected.make, "{p}: make");
        assert_eq!(frame.model, expected.model, "{p}: model");
        assert_eq!(frame.lens, expected.lens, "{p}: lens");
        assert_eq!(
            frame.capture_time, expected.capture_time,
            "{p}: capture_time"
        );
        assert_eq!(
            frame.capture_offset, expected.capture_offset,
            "{p}: capture_offset"
        );
        assert_close(frame.focal_mm, expected.focal_mm, &format!("{p}: focal_mm"));
        assert_close(
            frame.shutter_s,
            expected.shutter_s,
            &format!("{p}: shutter_s"),
        );
        assert_close(frame.aperture, expected.aperture, &format!("{p}: aperture"));
        assert_eq!(frame.iso, expected.iso, "{p}: iso");
        assert_eq!(frame.orientation, expected.orientation, "{p}: orientation");
        assert_eq!(
            (frame.preview.width, frame.preview.height),
            (expected.preview_width, expected.preview_height),
            "{p}: oriented preview size"
        );
        assert_eq!(
            frame.preview.source, expected.preview_source,
            "{p}: preview source"
        );
    }
    let mut indices: Vec<u32> = result.frames.iter().map(|f| f.index).collect();
    indices.sort_unstable();
    assert_eq!(
        indices,
        (0..t.frame_count as u32).collect::<Vec<_>>(),
        "indices are 0-based and contiguous"
    );
}

fn collect_keys(value: &serde_json::Value, keys: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, inner) in map {
                keys.push(key.clone());
                collect_keys(inner, keys);
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|v| collect_keys(v, keys)),
        _ => {}
    }
}

/// Within 40 per channel of `want`: JPEG twice and a resize keep a flat colour that close.
fn near(pixel: [u8; 3], want: &[u8]) -> bool {
    pixel.iter().zip(want).all(|(p, w)| p.abs_diff(*w) <= 40)
}

// ---------------------------------------------------------------------------------------------
// Acceptance 1 to 3: the exif set
// ---------------------------------------------------------------------------------------------

/// Acceptance 1: `scan` of `gen/exif` lists 8 frames whose Make, Model, LensModel, times,
/// sub-seconds, offsets, shutter, aperture, ISO and focal length equal `truth.toml`; the frame
/// with no date has `capture_time: null` and sorts last.
#[test]
fn acceptance_01_exif_values_equal_truth() {
    let t = truth("exif");
    let data = tempfile::tempdir().unwrap();
    let result = scan_ok(&gen_set("exif"), data.path());
    assert!(matches!(result.matched, Matched::New));
    assert!(!result.cancelled);
    assert!(result.errors.is_empty(), "{:?}", errors_of(&result));
    assert_frames_match(&result, &t);

    let undated: Vec<&FrameTruth> = t
        .frame
        .iter()
        .filter(|f| f.capture_time.is_none())
        .collect();
    assert_eq!(
        undated.len(),
        1,
        "the exif set has one frame without a date"
    );
    let last = result.frames.iter().max_by_key(|f| f.index).unwrap();
    assert_eq!(last.capture_time, None);
    assert_eq!(last.index as usize, t.frame_count - 1);
    assert_eq!(last.files[0].path, undated[0].primary);
}

/// Acceptance 2: the frame carrying a GPS IFD and BodySerialNumber/LensSerialNumber produces no
/// key or value containing its planted latitude, longitude or serial strings, in the scan result
/// or in anything the scan wrote (journal, index, cache, thumbnails), searched as text.
#[test]
fn acceptance_02_gps_and_serial_numbers_never_reach_any_output() {
    let t = truth("exif");
    let planted = t
        .planted_file
        .clone()
        .expect("the exif set names its planted file");
    assert!(!t.forbidden_text.is_empty() && !t.forbidden_keys.is_empty());
    let data = tempfile::tempdir().unwrap();
    let result = scan_ok(&gen_set("exif"), data.path());
    let frame = frame_by_primary(&result, &planted);
    assert!(
        frame.make.is_some(),
        "the planted frame keeps its other values"
    );

    let frames_json = serde_json::to_value(&result.frames).expect("frames serialise");
    let mut keys = Vec::new();
    collect_keys(&frames_json, &mut keys);
    for key in &keys {
        for fragment in &t.forbidden_keys {
            assert!(
                !key.to_ascii_lowercase().contains(fragment.as_str()),
                "the scan result has a key {key:?}"
            );
        }
    }

    let mut texts = vec![("the scan result".to_string(), frames_json.to_string())];
    for error in &result.errors {
        texts.push((
            "the errors".to_string(),
            format!("{} {}", error.rel_path, error.message),
        ));
    }
    let written = files_under(data.path());
    assert!(
        !written.is_empty(),
        "the scan writes its journal, index and cache"
    );
    for file in written {
        let bytes = fs::read(&file).unwrap();
        texts.push((
            file.display().to_string(),
            String::from_utf8_lossy(&bytes).into_owned(),
        ));
    }
    for (place, text) in &texts {
        for planted_text in &t.forbidden_text {
            assert!(
                !text.contains(planted_text.as_str()),
                "{place} contains the planted {planted_text:?}"
            );
        }
    }
}

/// Acceptance 3: orientation 6 and 8 frames report width and height swapped relative to the
/// stored pixels; thumbnails are oriented (256 px long edge) and the planted top-left marker of
/// the stored image lands at the bottom right for 3, the top right for 6 and the bottom left
/// for 8 (EXIF 2.32, Orientation).
#[test]
fn acceptance_03_orientation_swaps_sizes_and_turns_thumbnails() {
    let t = truth("exif");
    assert_eq!(t.marker_rgb.len(), 3);
    let data = tempfile::tempdir().unwrap();
    let result = scan_ok(&gen_set("exif"), data.path());
    let dirs = DataDir::under(data.path());
    let mut seen = BTreeSet::new();
    for expected in &t.frame {
        let p = expected.primary.as_str();
        let frame = frame_by_primary(&result, p);
        let stored = (
            expected.preview_stored_width,
            expected.preview_stored_height,
        );
        let reported = (frame.preview.width, frame.preview.height);
        if matches!(expected.orientation, 5..=8) {
            assert_eq!(reported, (stored.1, stored.0), "{p}: swapped");
        } else {
            assert_eq!(reported, stored, "{p}: not swapped");
        }
        seen.insert(expected.orientation);

        let thumb = decode(&dirs.thumb_path(&result.shoot_id, &frame.frame_id));
        assert_eq!(
            thumb.dimensions(),
            (expected.thumb_width, expected.thumb_height),
            "{p}: thumbnail size"
        );
        let (w, h) = thumb.dimensions();
        let corners = [
            ("top left", w / 8, h / 8),
            ("top right", w - 1 - w / 8, h / 8),
            ("bottom left", w / 8, h - 1 - h / 8),
            ("bottom right", w - 1 - w / 8, h - 1 - h / 8),
        ];
        let marked = match expected.orientation {
            3 => "bottom right",
            6 => "top right",
            8 => "bottom left",
            _ => "top left",
        };
        for (name, x, y) in corners {
            let pixel = thumb.get_pixel(x, y).0;
            assert_eq!(
                near(pixel, &t.marker_rgb),
                name == marked,
                "{p} (orientation {}): {name} pixel {pixel:?}",
                expected.orientation
            );
        }
    }
    assert!(
        [1, 3, 6, 8].iter().all(|o| seen.contains(o)),
        "the set covers orientations 1, 3, 6 and 8"
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 4 to 6: containers, broken files, pairs
// ---------------------------------------------------------------------------------------------

/// Acceptance 4: each synthetic family file yields one frame whose preview is 1536 × 1024 (not
/// the 160 × 120), with `preview.source` naming its location in the preview table. `parse_bytes`
/// lists exactly the valid candidates of that table, at their absolute offsets, largest first
/// (JPEG-looking raw data, CFA and LinearRaw strips and EXIF thumbnails are never candidates).
#[test]
fn acceptance_04_each_family_file_yields_its_largest_preview() {
    let t = truth("containers");
    let dir = gen_set("containers");
    assert_eq!(t.frame.len(), 8, "one file per family");
    for frame in &t.frame {
        let file = &frame.file[0];
        let bytes = fs::read(dir.join(&file.path)).unwrap();
        let parsed = ingest::parse_bytes(format_of(&file.path), &bytes)
            .unwrap_or_else(|code| panic!("{}: {}", file.path, code_name(&code)));
        let got: Vec<(String, u64, u64, u32, u32)> = parsed
            .previews
            .iter()
            .map(|c| (c.source.clone(), c.offset, c.length, c.width, c.height))
            .collect();
        let want: Vec<(String, u64, u64, u32, u32)> = file
            .candidate
            .iter()
            .map(|c| (c.source.clone(), c.offset, c.length, c.width, c.height))
            .collect();
        assert_eq!(got, want, "{}: candidates", file.path);
        assert_eq!(parsed.previews[0].source, frame.preview_source);
        assert_eq!(
            (parsed.previews[0].width, parsed.previews[0].height),
            (1536, 1024)
        );
        assert_eq!(parsed.exif.make, frame.make, "{}: make", file.path);
        assert_eq!(parsed.exif.model, frame.model, "{}: model", file.path);
        assert_eq!(parsed.exif.lens, frame.lens, "{}: lens", file.path);
    }

    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    copy_set_files("containers", &shoot);
    let result = scan_ok(&shoot, &tmp.path().join("data"));
    assert!(result.errors.is_empty(), "{:?}", errors_of(&result));
    assert_frames_match(&result, &t);
    for frame in &result.frames {
        assert_eq!((frame.preview.width, frame.preview.height), (1536, 1024));
    }
}

/// Acceptance 5: in `gen/containers` the truncated CR3 gives `truncated_file`, the `.cr2` holding
/// PNG bytes `unsupported_format`, the DNG whose only JPEG is CFA data `no_preview` and the box
/// smaller than its header `corrupt_container`; each message matches the table and the family
/// frames are still listed. (The exit codes 0 and 2 with `--strict` are golden cases.)
#[test]
fn acceptance_05_broken_files_give_their_errors_and_the_rest_is_listed() {
    let t = truth("containers");
    let dir = gen_set("containers");
    let data = tempfile::tempdir().unwrap();
    let result = scan_ok(&dir, data.path());
    assert_frames_match(&result, &t);
    let want: Vec<(String, String, String)> = t
        .error
        .iter()
        .map(|e| (e.path.clone(), e.code.clone(), e.message.clone()))
        .collect();
    assert_eq!(errors_of(&result), want);
    let codes: BTreeSet<&str> = t.error.iter().map(|e| e.code.as_str()).collect();
    for code in ["truncated_file", "unsupported_format", "no_preview"] {
        assert!(codes.contains(code), "broken/ covers {code}");
    }

    // The parser alone refuses the same files the same way (a sound DNG without a candidate
    // may also come back with no previews).
    for error in &t.error {
        let bytes = fs::read(dir.join(&error.path)).unwrap();
        match ingest::parse_bytes(format_of(&error.path), &bytes) {
            Err(code) => assert_eq!(code_name(&code), error.code, "{}", error.path),
            Ok(parsed) => assert!(
                error.code == "no_preview" && parsed.previews.is_empty(),
                "{}: parsed with {} previews",
                error.path,
                parsed.previews.len()
            ),
        }
    }
}

/// Acceptance 6: `IMG_0001.dng` + `IMG_0001.jpg` are one frame, the DNG primary and the JPEG
/// companion, with the DNG's `file_id` as `frame_id`; the byte-identical copy gives
/// `duplicate_file` naming the original. Also: the stem matches case-insensitively
/// (`IMG_0003.CR2` + `img_0003.jpg`), two RAWs with one stem stay separate frames with the JPEG
/// alone, and a frame's preview is the largest over its files (the primary winning a tie).
#[test]
fn acceptance_06_pairs_and_the_duplicate() {
    let t = truth("pairs");
    let dir = gen_set("pairs");
    let data = tempfile::tempdir().unwrap();
    let result = scan_ok(&dir, data.path());
    assert_frames_match(&result, &t);
    let want: Vec<(String, String, String)> = t
        .error
        .iter()
        .map(|e| (e.path.clone(), e.code.clone(), e.message.clone()))
        .collect();
    assert_eq!(
        want,
        vec![(
            "IMG_0002_copy.jpg".to_string(),
            "duplicate_file".to_string(),
            "IMG_0002_copy.jpg: identical to IMG_0002.jpg; skipped.".to_string()
        )]
    );
    assert_eq!(errors_of(&result), want);

    let pair = frame_by_primary(&result, "IMG_0001.dng");
    assert_eq!(pair.files.len(), 2);
    assert!(matches!(pair.files[0].role, Role::Primary));
    assert!(matches!(pair.files[1].role, Role::Companion));
    assert_eq!(pair.files[1].path, "IMG_0001.jpg");
    let dng = fs::read(dir.join("IMG_0001.dng")).unwrap();
    assert_eq!(pair.frame_id.0, file_id_by_hand(&dng));
    for name in ["IMG_0004.arw", "IMG_0004.nef", "IMG_0004.jpg"] {
        let alone = frame_by_primary(&result, name);
        assert_eq!(alone.files.len(), 1, "{name} is a frame of its own");
        assert!(matches!(alone.files[0].role, Role::Primary));
    }
}

// ---------------------------------------------------------------------------------------------
// The per-file messages of the Messages table
// ---------------------------------------------------------------------------------------------

/// Scans `shoot` (which must hold at least one good frame) and returns its errors.
fn scan_errors(shoot: &Path, data: &Path) -> Vec<(String, String, String)> {
    errors_of(&scan_ok(shoot, data))
}

fn error(path: &str, code: &str, message: &str) -> (String, String, String) {
    (path.to_string(), code.to_string(), message.to_string())
}

/// `unsupported_format`: "{name}: this file's contents do not match its type; skipped."
#[test]
fn message_unsupported_format() {
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    write_test_jpeg(&shoot.join("good.jpg"), 1, 64, 48);
    fs::write(shoot.join("notes.jpg"), b"these are notes, not a photo").unwrap();
    fs::write(shoot.join("fake.nef"), test_jpeg(2, 64, 48)).unwrap();
    assert_eq!(
        scan_errors(&shoot, &tmp.path().join("data")),
        vec![
            error(
                "fake.nef",
                "unsupported_format",
                "fake.nef: this file's contents do not match its type; skipped."
            ),
            error(
                "notes.jpg",
                "unsupported_format",
                "notes.jpg: this file's contents do not match its type; skipped."
            ),
        ]
    );
}

/// `truncated_file`: "{name}: the file ends early (truncated); skipped." A JPEG that ends before
/// its SOF, and a RAF whose header is shorter than 92 bytes.
#[test]
fn message_truncated_file() {
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    write_test_jpeg(&shoot.join("good.jpg"), 3, 64, 48);
    let jpeg = test_jpeg(4, 64, 48);
    // SOI (2) + the encoder's APP0 JFIF segment (2 + 16): the file ends before its SOF.
    assert_eq!(&jpeg[2..4], &[0xFF, 0xE0]);
    fs::write(shoot.join("cut.jpg"), &jpeg[..20]).unwrap();
    let raf = fs::read(gen_set("containers").join("DSCF2008.RAF")).unwrap();
    fs::write(shoot.join("short.raf"), &raf[..60]).unwrap();
    assert_eq!(
        scan_errors(&shoot, &tmp.path().join("data")),
        vec![
            error(
                "cut.jpg",
                "truncated_file",
                "cut.jpg: the file ends early (truncated); skipped."
            ),
            error(
                "short.raf",
                "truncated_file",
                "short.raf: the file ends early (truncated); skipped."
            ),
        ]
    );
}

/// `corrupt_container`: "{name}: the file structure is damaged; skipped.", with `{name}` the
/// path relative to the shoot root written with `/`.
#[test]
fn message_corrupt_container() {
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    write_test_jpeg(&shoot.join("good.jpg"), 5, 64, 48);
    fs::create_dir_all(shoot.join("sub").join("dir")).unwrap();
    fs::copy(
        gen_set("containers").join("broken").join("bad-box.cr3"),
        shoot.join("sub").join("dir").join("bad.cr3"),
    )
    .unwrap();
    assert_eq!(
        scan_errors(&shoot, &tmp.path().join("data")),
        vec![error(
            "sub/dir/bad.cr3",
            "corrupt_container",
            "sub/dir/bad.cr3: the file structure is damaged; skipped."
        )]
    );
}

/// `no_preview`: "{name}: no usable embedded preview was found; skipped."
#[test]
fn message_no_preview() {
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    write_test_jpeg(&shoot.join("good.jpg"), 6, 64, 48);
    fs::copy(
        gen_set("containers").join("broken").join("cfa-only.dng"),
        shoot.join("cfa.dng"),
    )
    .unwrap();
    assert_eq!(
        scan_errors(&shoot, &tmp.path().join("data")),
        vec![error(
            "cfa.dng",
            "no_preview",
            "cfa.dng: no usable embedded preview was found; skipped."
        )]
    );
}

/// `unreadable`: "{name}: could not be read ({os error}); skipped." The reader refuses one file;
/// the run goes on. The OS text in the middle varies, so the prefix and suffix are compared.
#[test]
fn message_unreadable() {
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    write_test_jpeg(&shoot.join("good.jpg"), 7, 64, 48);
    write_test_jpeg(&shoot.join("locked.jpg"), 8, 64, 48);
    let env = env_with(Arc::new(CountingReader::refusing("locked.jpg")));
    let result = scan_with(&shoot, &tmp.path().join("data"), &env, &NoProgress);
    assert_eq!(result.frames.len(), 1, "the readable file is still listed");
    let errors = errors_of(&result);
    assert_eq!(errors.len(), 1, "{errors:?}");
    let (path, code, message) = &errors[0];
    assert_eq!(path, "locked.jpg");
    assert_eq!(code, "unreadable");
    assert!(
        message.starts_with("locked.jpg: could not be read (") && message.ends_with("); skipped."),
        "{message}"
    );
    assert!(message.len() > "locked.jpg: could not be read (); skipped.".len());
}

/// `duplicate_file`: "{name}: identical to {other}; skipped.", where `{other}` is the file whose
/// relative path sorts first bytewise among those with the same `file_id`.
#[test]
fn message_duplicate_file_names_the_kept_file() {
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    let bytes = write_test_jpeg(&shoot.join("b").join("x.jpg"), 9, 64, 48);
    fs::create_dir_all(shoot.join("a")).unwrap();
    fs::write(shoot.join("a").join("x.jpg"), &bytes).unwrap();
    fs::write(shoot.join("c.jpg"), &bytes).unwrap();
    let result = scan_ok(&shoot, &tmp.path().join("data"));
    assert_eq!(result.frames.len(), 1);
    assert_eq!(result.frames[0].files[0].path, "a/x.jpg");
    assert_eq!(
        errors_of(&result),
        vec![
            error(
                "b/x.jpg",
                "duplicate_file",
                "b/x.jpg: identical to a/x.jpg; skipped."
            ),
            error(
                "c.jpg",
                "duplicate_file",
                "c.jpg: identical to a/x.jpg; skipped."
            ),
        ]
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 7 to 9: identities and shoot matching
// ---------------------------------------------------------------------------------------------

/// A valid JPEG of exactly `size` bytes: COM segments (T.81 B.2.4.5) inserted after SOI hold
/// deterministic filler, never 0xFF.
fn padded_jpeg(size: usize, seed: u32) -> Vec<u8> {
    let base = test_jpeg(seed, 64, 48);
    let mut remaining = size - base.len();
    let mut out = vec![0xFF, 0xD8];
    let mut filler = 0u32;
    while remaining > 0 {
        let mut segment = remaining.min(65_537);
        if (1..4).contains(&(remaining - segment)) {
            segment -= 4;
        }
        assert!(segment >= 4);
        out.extend_from_slice(&[0xFF, 0xFE]);
        out.extend_from_slice(&((segment - 2) as u16).to_be_bytes());
        for _ in 0..segment - 4 {
            out.push((32 + filler % 200) as u8);
            filler += 1;
        }
        remaining -= segment;
    }
    out.extend_from_slice(&base[2..]);
    assert_eq!(out.len(), size);
    out
}

/// Acceptance 7: `file_id` of a 100-byte file and of a 300,000-byte file equal SHA-256 values
/// computed here from the definition (prefix, u64le size, the content or its first and last
/// 65,536 bytes). Through `scan`: files of 131,072, 131,073 and 300,000 bytes get those ids as
/// frame ids, and two 131,073-byte files that differ only in byte 65,536 (outside both windows)
/// share an id, so the second is a duplicate.
#[test]
fn acceptance_07_file_id_matches_the_definition() {
    let small: Vec<u8> = (0..100u32).map(|i| (i * 13 % 256) as u8).collect();
    let mut hasher = Sha256::new();
    hasher.update(b"keepers-file-v1\n");
    hasher.update(100u64.to_le_bytes());
    hasher.update(&small);
    assert_eq!(ingest::file_id(100, &small).0, hex16(&hasher.finalize()));

    let big: Vec<u8> = (0..300_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    let mut head_and_tail = big[..65_536].to_vec();
    head_and_tail.extend_from_slice(&big[300_000 - 65_536..]);
    let mut hasher = Sha256::new();
    hasher.update(b"keepers-file-v1\n");
    hasher.update(300_000u64.to_le_bytes());
    hasher.update(&big[..65_536]);
    hasher.update(&big[234_464..]);
    let expected = hex16(&hasher.finalize());
    assert_eq!(ingest::file_id(300_000, &head_and_tail).0, expected);
    assert_eq!(expected.len(), 32);

    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    fs::create_dir_all(&shoot).unwrap();
    let mut by_name = BTreeMap::new();
    for (name, size, seed) in [
        ("exact.jpg", 131_072, 11),
        ("one-more.jpg", 131_073, 12),
        ("large.jpg", 300_000, 13),
    ] {
        let bytes = padded_jpeg(size, seed);
        fs::write(shoot.join(name), &bytes).unwrap();
        by_name.insert(name, file_id_by_hand(&bytes));
    }
    let mid_a = padded_jpeg(131_073, 14);
    let mut mid_b = mid_a.clone();
    mid_b[65_536] = if mid_a[65_536] == b'A' { b'B' } else { b'A' };
    fs::write(shoot.join("mid_a.jpg"), &mid_a).unwrap();
    fs::write(shoot.join("mid_b.jpg"), &mid_b).unwrap();
    by_name.insert("mid_a.jpg", file_id_by_hand(&mid_a));

    let result = scan_ok(&shoot, &tmp.path().join("data"));
    for (name, id) in &by_name {
        assert_eq!(&frame_by_primary(&result, name).frame_id.0, id, "{name}");
    }
    assert_eq!(result.frames.len(), 4);
    assert_eq!(
        errors_of(&result),
        vec![error(
            "mid_b.jpg",
            "duplicate_file",
            "mid_b.jpg: identical to mid_a.jpg; skipped."
        )]
    );
}

/// Writes `count` distinct JPEGs named `IMG_<n>.jpg` from `first` on; returns their file ids.
fn write_card(dir: &Path, first: u32, count: u32, seed: u32) -> Vec<String> {
    (0..count)
        .map(|i| {
            let name = format!("IMG_{:04}.jpg", first + i);
            file_id_by_hand(&write_test_jpeg(&dir.join(name), seed + i, 96, 64))
        })
        .collect()
}

/// Acceptance 8: renaming the folder and scanning again gives the same `shoot_id` and
/// `matched: existing`; adding 10% new frames keeps the id and appends exactly one
/// `frames_added` line; a disjoint folder gets a new id. The new shoot's id and its journal's
/// `shoot` line are checked byte for byte against `docs/ARCHITECTURE.md` §4.
#[test]
fn acceptance_08_rename_add_and_disjoint_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let dirs = DataDir::under(&data);
    let card = tmp.path().join("card-a");
    let ids = write_card(&card, 1, 20, 100);

    let first = scan_ok(&card, &data);
    assert!(matches!(first.matched, Matched::New));
    let shoot_id = shoot_id_by_hand(&ids);
    assert_eq!(first.shoot_id.0, shoot_id);
    let journal_path = dirs.journal_path(&first.shoot_id);
    let journal = fs::read_to_string(&journal_path).expect("a new shoot writes its journal");
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(
        journal,
        format!(
            "{{\"v\":1,\"seq\":0,\"ts\":\"{FIXED_CLOCK}\",\"type\":\"shoot\",\"shoot_id\":\
             \"{shoot_id}\",\"app\":\"keepers {}\",\"frames\":{}}}\n",
            keepers_core::VERSION,
            serde_json::to_string(&sorted).unwrap()
        )
    );

    let renamed = tmp.path().join("renamed card");
    fs::rename(&card, &renamed).unwrap();
    let second = scan_ok(&renamed, &data);
    assert!(matches!(second.matched, Matched::Existing));
    assert_eq!(second.shoot_id.0, shoot_id);
    assert_eq!(
        fs::read_to_string(&journal_path).unwrap(),
        journal,
        "no new frames, no new line"
    );

    let mut added_ids = write_card(&renamed, 21, 2, 200);
    let third = scan_ok(&renamed, &data);
    assert!(matches!(third.matched, Matched::Existing));
    assert_eq!(third.shoot_id.0, shoot_id);
    assert_eq!(third.frames.len(), 22);
    let after = fs::read_to_string(&journal_path).unwrap();
    assert!(after.starts_with(&journal), "the journal is append-only");
    let added = &after[journal.len()..];
    assert_eq!(added.lines().count(), 1, "one frames_added line: {added}");
    assert!(
        added.starts_with(&format!(
            "{{\"v\":1,\"seq\":1,\"ts\":\"{FIXED_CLOCK}\",\"type\":\"frames_added\",\"frames\":["
        )),
        "{added}"
    );
    assert!(added.ends_with("]}\n"), "{added}");
    let line: serde_json::Value = serde_json::from_str(added.trim_end()).unwrap();
    let mut got: Vec<String> = line["frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    got.sort();
    added_ids.sort();
    assert_eq!(got, added_ids);

    let other = tmp.path().join("card-b");
    let other_ids = write_card(&other, 1, 5, 300);
    let fourth = scan_ok(&other, &data);
    assert!(matches!(fourth.matched, Matched::New));
    assert_eq!(fourth.shoot_id.0, shoot_id_by_hand(&other_ids));
    assert_ne!(fourth.shoot_id.0, shoot_id);
    let other_journal = fs::read_to_string(dirs.journal_path(&fourth.shoot_id)).unwrap();
    assert_eq!(other_journal.lines().count(), 1);
    assert!(other_journal.contains("\"type\":\"shoot\""));
}

/// Acceptance 9: deleting `index.sqlite` and scanning a known folder again matches the same
/// shoot, rebuilt from the journal, even when the folder was renamed meanwhile; the journal is
/// left as it was.
#[test]
fn acceptance_09_index_is_rebuilt_from_the_journal() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let dirs = DataDir::under(&data);
    let shoot = tmp.path().join("shoot");
    copy_set_files("exif", &shoot);
    let first = scan_ok(&shoot, &data);
    assert!(matches!(first.matched, Matched::New));
    let journal = fs::read(dirs.journal_path(&first.shoot_id)).unwrap();

    for (round, folder) in [(1, "shoot"), (2, "moved")] {
        assert!(dirs.index_path().is_file(), "round {round}: index written");
        fs::remove_file(dirs.index_path()).unwrap();
        let target = tmp.path().join(folder);
        if !target.exists() {
            fs::rename(&shoot, &target).unwrap();
        }
        let again = scan_ok(&target, &data);
        assert!(matches!(again.matched, Matched::Existing), "round {round}");
        assert_eq!(again.shoot_id.0, first.shoot_id.0, "round {round}");
        assert!(dirs.index_path().is_file(), "round {round}: index rebuilt");
        assert_eq!(
            fs::read(dirs.journal_path(&first.shoot_id)).unwrap(),
            journal,
            "round {round}: journal unchanged"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Acceptance 10 and 11: incremental rescan, parsers on hostile bytes
// ---------------------------------------------------------------------------------------------

/// Acceptance 10: the second scan of an unchanged folder makes no `read_at` call at all (no
/// identity, header or preview bytes); touching one file's mtime re-reads that file only. The
/// frames are the same each time.
#[test]
fn acceptance_10_incremental_rescan_reads_nothing_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let shoot = tmp.path().join("shoot");
    copy_set_files("containers", &shoot);
    copy_set_files("exif", &shoot);

    let first_reader = Arc::new(CountingReader::default());
    let first = scan_with(&shoot, &data, &env_with(first_reader.clone()), &NoProgress);
    assert!(first_reader.total_reads() > 0);
    assert_eq!(first.frames.len(), 16);
    assert!(first.errors.is_empty(), "{:?}", errors_of(&first));
    let frames = serde_json::to_value(&first.frames).unwrap();

    let second_reader = Arc::new(CountingReader::default());
    let second = scan_with(&shoot, &data, &env_with(second_reader.clone()), &NoProgress);
    assert_eq!(
        second_reader.total_reads(),
        0,
        "an unchanged folder is not read again; read: {:?}",
        second_reader.names_read()
    );
    assert!(matches!(second.matched, Matched::Existing));
    assert_eq!(serde_json::to_value(&second.frames).unwrap(), frames);

    let touched = shoot.join("DSC_2003.NEF");
    let file = fs::OpenOptions::new().write(true).open(&touched).unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000))
        .unwrap();
    drop(file);
    let third_reader = Arc::new(CountingReader::default());
    let third = scan_with(&shoot, &data, &env_with(third_reader.clone()), &NoProgress);
    assert_eq!(
        third_reader.names_read(),
        BTreeSet::from(["DSC_2003.NEF".to_string()]),
        "only the touched file is read again"
    );
    assert_eq!(serde_json::to_value(&third.frames).unwrap(), frames);
}

/// Scope 10 also holds for skipped files: an unchanged broken file gives the same error on a
/// rescan without being read again.
#[test]
fn scope_10_unchanged_skipped_files_are_not_read_again() {
    let dir = gen_set("containers");
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");

    let first = scan_with(&dir, &data, &fixed_env(), &NoProgress);
    assert!(!first.errors.is_empty(), "the set has broken files");

    let reader = Arc::new(CountingReader::default());
    let second = scan_with(&dir, &data, &env_with(reader.clone()), &NoProgress);
    assert_eq!(
        reader.total_reads(),
        0,
        "unchanged files, skipped ones included, are not read again; read: {:?}",
        reader.names_read()
    );
    assert_eq!(errors_of(&second), errors_of(&first));
    assert_eq!(
        serde_json::to_value(&second.frames).unwrap(),
        serde_json::to_value(&first.frames).unwrap()
    );
}

#[derive(Clone, Debug)]
enum Hostile {
    Random(Vec<u8>),
    Signed(usize, Vec<u8>),
    Mutated {
        file: usize,
        at: proptest::sample::Index,
        region: u8,
        xor: u8,
    },
    Truncated {
        file: usize,
        at: proptest::sample::Index,
    },
}

/// The first bytes of every supported format, so random tails reach past the signature checks.
const SIGNATURES: &[&[u8]] = &[
    b"\xFF\xD8\xFF",
    b"II*\0",
    b"MM\0*",
    b"IIRO",
    b"IIU\0",
    b"\0\0\0\x18ftypcrx ",
    b"FUJIFILMCCD-RAW ",
];

/// Acceptance 11: random byte strings (bare and behind each format's signature), single-byte
/// mutations and truncations of each `containers/` file, fed to every parser, never panic and
/// never point outside the buffer: every candidate returned lies inside the input, starts with
/// SOI, and they come largest first. 2,000 cases, fixed seed, no failure files.
#[test]
fn acceptance_11_parsers_never_panic_or_read_outside_the_buffer() {
    use proptest::prelude::*;
    use proptest::test_runner::{Config, RngSeed, TestRunner};

    let dir = gen_set("containers");
    let t = truth("containers");
    let files: Vec<Vec<u8>> = t
        .frame
        .iter()
        .map(|f| fs::read(dir.join(&f.file[0].path)).unwrap())
        .collect();
    let n = files.len();
    let strategy = prop_oneof![
        proptest::collection::vec(any::<u8>(), 0..2048).prop_map(Hostile::Random),
        (
            0..SIGNATURES.len(),
            proptest::collection::vec(any::<u8>(), 0..2048)
        )
            .prop_map(|(s, tail)| Hostile::Signed(s, tail)),
        (0..n, any::<proptest::sample::Index>(), 0u8..3, 1u8..=255).prop_map(
            |(file, at, region, xor)| Hostile::Mutated {
                file,
                at,
                region,
                xor
            }
        ),
        (0..n, any::<proptest::sample::Index>())
            .prop_map(|(file, at)| Hostile::Truncated { file, at }),
    ];
    let mut runner = TestRunner::new(Config {
        cases: 2_000,
        rng_seed: RngSeed::Fixed(0x4B45_4550_0011),
        failure_persistence: None,
        ..Config::default()
    });
    let result = runner.run(&strategy, |input| {
        let bytes = match input {
            Hostile::Random(bytes) => bytes,
            Hostile::Signed(s, tail) => {
                let mut bytes = SIGNATURES[s].to_vec();
                bytes.extend(tail);
                bytes
            }
            Hostile::Mutated {
                file,
                at,
                region,
                xor,
            } => {
                let mut bytes = files[file].clone();
                let span = match region {
                    0 => bytes.len().min(512),
                    1 => bytes.len().min(8_192),
                    _ => bytes.len(),
                };
                bytes[at.index(span)] ^= xor;
                bytes
            }
            Hostile::Truncated { file, at } => {
                let bytes = &files[file];
                bytes[..at.index(bytes.len())].to_vec()
            }
        };
        for format in all_formats() {
            let name = format_name(&format);
            if let Ok(parsed) = ingest::parse_bytes(format, &bytes) {
                for c in &parsed.previews {
                    let inside = c
                        .offset
                        .checked_add(c.length)
                        .is_some_and(|end| end <= bytes.len() as u64);
                    prop_assert!(inside, "{name}: candidate outside the buffer");
                    let at = c.offset as usize;
                    prop_assert!(
                        c.length >= 2 && bytes[at] == 0xFF && bytes[at + 1] == 0xD8,
                        "{name}: candidate does not start with SOI"
                    );
                }
                let pixels: Vec<u64> = parsed
                    .previews
                    .iter()
                    .map(|c| u64::from(c.width) * u64::from(c.height))
                    .collect();
                prop_assert!(
                    pixels.windows(2).all(|w| w[0] >= w[1]),
                    "{name}: not largest first"
                );
            }
        }
        Ok(())
    });
    if let Err(e) = result {
        panic!("{e}");
    }
}

// ---------------------------------------------------------------------------------------------
// Acceptance 12 to 14: cancellation, progress, folder errors
// ---------------------------------------------------------------------------------------------

fn progress_done(line: &str) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_str(line).expect("a progress line is JSON");
    (value["event"] == "progress").then(|| value["done"].as_u64().expect("done is a number"))
}

/// Acceptance 12: cancelling from the progress callback when it reports 5 of 40 returns
/// `cancelled: true` within 1 s, sends no `done` event, leaves no file in any `tmp/` folder, and
/// every thumbnail present decodes.
#[test]
fn acceptance_12_cancel_after_five_of_forty() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let shoot = tmp.path().join("shoot");
    for i in 0..40 {
        write_test_jpeg(
            &shoot.join(format!("IMG_{:04}.jpg", i + 1)),
            500 + i,
            640,
            480,
        );
    }
    let token = CancelToken::new();
    let recorder = Recorder {
        cancel_at: Some((5, token.clone())),
        ..Recorder::default()
    };
    let result = match ingest::scan(&shoot, &options(&data), &fixed_env(), &recorder, &token) {
        Ok(result) => result,
        Err(e) => panic!(
            "a cancelled scan still returns its result: {}",
            describe(&e)
        ),
    };
    let returned = Instant::now();
    assert!(result.cancelled);
    let cancelled_at = recorder
        .cancelled_at
        .lock()
        .unwrap()
        .expect("the callback reported 5 of 40");
    assert!(
        returned.duration_since(cancelled_at) < Duration::from_secs(1),
        "returned {:?} after the cancel",
        returned.duration_since(cancelled_at)
    );

    let lines = recorder.lines();
    assert_eq!(lines[0], r#"{"event":"stage","stage":"scan","total":40}"#);
    assert!(
        !lines.iter().any(|l| l.contains(r#""event":"done""#)),
        "a cancelled run sends no done event: {lines:?}"
    );
    let last_done = lines.iter().filter_map(|l| progress_done(l)).max();
    assert!(last_done.is_some_and(|d| (5..40).contains(&d)), "{lines:?}");

    let written = files_under(&DataDir::under(&data).cache);
    for file in &written {
        assert!(
            !file.components().any(|c| c.as_os_str() == "tmp"),
            "a cancelled run left {} in tmp/",
            file.display()
        );
        if file.extension().is_some_and(|e| e == "jpg") {
            decode(file);
        }
    }
}

/// Acceptance 13: progress events serialise as the JSON Lines the CLI writes to stderr: one
/// `stage` event with the number of supported files listed (errors and duplicates included),
/// `progress` events with `done` rising to `total`, then `done`.
#[test]
fn acceptance_13_progress_events_as_json_lines() {
    for set in ["containers", "pairs"] {
        let t = truth(set);
        let data = tempfile::tempdir().unwrap();
        let recorder = Recorder::default();
        scan_with(&gen_set(set), data.path(), &fixed_env(), &recorder);
        let lines = recorder.lines();
        let total = t.supported_files;
        assert!(lines.len() >= 3, "{set}: {lines:?}");
        assert_eq!(
            lines[0],
            format!(r#"{{"event":"stage","stage":"scan","total":{total}}}"#),
            "{set}"
        );
        assert_eq!(
            lines[lines.len() - 1],
            r#"{"event":"done","stage":"scan"}"#,
            "{set}"
        );
        let mut last_done = 0;
        for line in &lines[1..lines.len() - 1] {
            let done = progress_done(line).unwrap_or_else(|| panic!("{set}: {line}"));
            assert_eq!(
                line,
                &format!(r#"{{"event":"progress","stage":"scan","done":{done},"total":{total}}}"#),
                "{set}"
            );
            assert!(done > last_done, "{set}: done rises: {lines:?}");
            last_done = done;
        }
        assert_eq!(
            last_done, total,
            "{set}: the last progress has done == total"
        );
    }
}

fn expect_folder_error(root: &Path, data: &Path) -> ScanError {
    match ingest::scan(
        root,
        &options(data),
        &fixed_env(),
        &NoProgress,
        &CancelToken::new(),
    ) {
        Ok(result) => panic!(
            "{} gave {} frames, not a folder error",
            root.display(),
            result.frames.len()
        ),
        Err(e) => e,
    }
}

/// Acceptance 14: a file path gives `NotAFolder` with that path; an empty folder, and a folder
/// whose only files are unsupported or skipped names, give `NoSupportedFiles`; nothing is
/// journalled. (The CLI documents and exit code 1 are golden cases.)
#[test]
fn acceptance_14_folder_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let file = gen_set("exif").join("IMG_0001.jpg");
    match expect_folder_error(&file, &data) {
        ScanError::NotAFolder(path) => assert_eq!(path, file),
        other => panic!("expected NotAFolder, got {}", describe(&other)),
    }

    let empty = tmp.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    let skipped = tmp.path().join("only-skipped");
    fs::create_dir_all(skipped.join("@eaDir")).unwrap();
    fs::write(skipped.join("notes.txt"), b"notes").unwrap();
    fs::write(skipped.join("IMG_0001.xmp"), b"<x:xmpmeta/>").unwrap();
    write_test_jpeg(&skipped.join(".hidden.jpg"), 1, 32, 32);
    write_test_jpeg(&skipped.join("@eaDir").join("IMG_0002.jpg"), 2, 32, 32);
    for folder in [&empty, &skipped] {
        match expect_folder_error(folder, &data) {
            ScanError::NoSupportedFiles => {}
            other => panic!(
                "{}: expected NoSupportedFiles, got {}",
                folder.display(),
                describe(&other)
            ),
        }
    }
    let journals = files_under(&DataDir::under(&data).data.join("decisions"));
    assert!(
        journals.is_empty(),
        "folder errors write no journal: {journals:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance 17 to 19: logs, real samples, the working image
// ---------------------------------------------------------------------------------------------

/// Acceptance 17: a scan of the exif set copied into `zz-private-folder-name` with files named
/// `zz-private-file-*` (one of them broken, so an error is logged) leaves a log that is not
/// empty and contains neither name, no EXIF string (make, model, lens, dates) and none of the
/// planted GPS or serial text (`docs/ARCHITECTURE.md` §7, invariant 10).
#[test]
fn acceptance_17_log_carries_no_names_and_no_exif_values() {
    let t = truth("exif");
    let tmp = tempfile::tempdir().unwrap();
    let private = tmp.path().join("zz-private-folder-name");
    fs::create_dir_all(&private).unwrap();
    let mut originals: Vec<PathBuf> = fs::read_dir(gen_set("exif"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "jpg"))
        .collect();
    originals.sort();
    for (i, original) in originals.iter().enumerate() {
        fs::copy(
            original,
            private.join(format!("zz-private-file-{:02}.jpg", i + 1)),
        )
        .unwrap();
    }
    fs::copy(
        gen_set("containers").join("broken").join("png-bytes.cr2"),
        private.join("zz-private-file-broken.cr2"),
    )
    .unwrap();

    let data = tmp.path().join("data");
    let dirs = DataDir::under(&data);
    let dispatch = keepers_core::logging::file_dispatch(&dirs)
        .unwrap_or_else(|e| panic!("the log file opens: {e}"));
    let result = tracing::dispatcher::with_default(&dispatch, || scan_ok(&private, &data));
    drop(dispatch);
    assert_eq!(result.frames.len(), 8);
    assert_eq!(result.errors.len(), 1);

    let log: String = files_under(&dirs.data.join("logs"))
        .iter()
        .map(|p| String::from_utf8_lossy(&fs::read(p).unwrap()).into_owned())
        .collect();
    assert!(
        !log.trim().is_empty(),
        "the scan logs its stages and counts at info"
    );
    let mut forbidden: Vec<String> = vec![
        "zz-private".to_string(),
        "zz-private-folder-name".to_string(),
        "zz-private-file".to_string(),
        "2019:05:14".to_string(),
        "2019-05-14".to_string(),
    ];
    for frame in &t.frame {
        forbidden.extend(frame.make.iter().cloned());
        forbidden.extend(frame.model.iter().cloned());
        forbidden.extend(frame.lens.iter().cloned());
        forbidden.extend(frame.capture_time.iter().cloned());
    }
    forbidden.extend(t.forbidden_text.iter().cloned());
    for needle in &forbidden {
        assert!(
            !log.contains(needle.as_str()),
            "the log contains {needle:?}"
        );
    }
}

#[derive(Deserialize)]
struct RawSamples {
    schema: u32,
    #[serde(default)]
    sample: Vec<RawSample>,
}

#[derive(Deserialize)]
struct RawSample {
    file: String,
    url: String,
    sha256: String,
    licence: String,
    make: String,
    model: String,
    preview_width: u32,
    preview_height: u32,
    reference: String,
}

/// Acceptance 18: for each `[[sample]]` of `tests/fixtures/raw-samples.toml` the make, model and
/// largest preview size (as its SOF stores it) equal the values recorded from ExifTool. Skipped
/// with the message of `docs/TESTING.md` §4 when a sample is not downloaded; an empty list
/// passes.
#[test]
fn acceptance_18_real_samples_match_recorded_values() {
    let root = repository_root();
    let fixtures = root.join("tests").join("fixtures");
    let text = fs::read_to_string(fixtures.join("raw-samples.toml")).expect("raw-samples.toml");
    let samples: RawSamples = toml::from_str(&text).expect("raw-samples.toml parses");
    assert_eq!(samples.schema, 1);
    let mut missing = false;
    for sample in &samples.sample {
        assert!(sample.url.starts_with("https://"), "{}: url", sample.file);
        assert!(
            sample.licence.starts_with("CC0"),
            "{}: licence",
            sample.file
        );
        assert!(
            sample.reference.starts_with("ExifTool "),
            "{}: reference",
            sample.file
        );
        let path = fixtures.join("raw").join(&sample.file);
        if !path.is_file() {
            missing = true;
            continue;
        }
        let bytes = fs::read(&path).unwrap();
        let digest: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(digest, sample.sha256, "{}: checksum", sample.file);
        let parsed = ingest::parse_bytes(format_of(&sample.file), &bytes)
            .unwrap_or_else(|code| panic!("{}: {}", sample.file, code_name(&code)));
        assert_eq!(parsed.exif.make.as_deref(), Some(sample.make.as_str()));
        assert_eq!(parsed.exif.model.as_deref(), Some(sample.model.as_str()));
        let best = parsed.previews.first().expect("a preview");
        assert_eq!(
            (best.width, best.height),
            (sample.preview_width, sample.preview_height),
            "{}: preview size",
            sample.file
        );
    }
    if missing {
        println!("skipped: raw samples not downloaded (scripts/fetch-raw-samples.sh)");
    }
}

fn open_cache(data: &Path, result: &ScanResult) -> ShootCache {
    ShootCache::open(&DataDir::under(data), &result.shoot_id, &fixed_env())
        .unwrap_or_else(|_| panic!("the cache of {} opens", result.shoot_id.0))
}

/// Acceptance 19: `working_image` of the 1536 × 1024 `basic/` base scene is 1024 × 683
/// (Triangle filter, short edge rounded); of a 640 × 480 JPEG it is 640 × 480 (never upscaled);
/// it is oriented (a 640 × 480 frame with orientation 6 gives 480 × 640).
#[test]
fn acceptance_19_working_image_sizes() {
    let tmp = tempfile::tempdir().unwrap();
    let basic_data = tmp.path().join("basic-data");
    let basic = scan_ok(&gen_set("basic"), &basic_data);
    let cache = open_cache(&basic_data, &basic);
    let base = frame_by_primary(&basic, "IMG_0001.jpg");
    let image = ingest::working_image(&cache, &base.frame_id)
        .unwrap_or_else(|_| panic!("the base scene gives a working image"));
    assert_eq!(image.dimensions(), (1024, 683));
    drop(cache);

    let t = truth("exif");
    let exif_data = tmp.path().join("exif-data");
    let exif = scan_ok(&gen_set("exif"), &exif_data);
    let cache = open_cache(&exif_data, &exif);
    let mut checked = BTreeSet::new();
    for expected in &t.frame {
        let frame = frame_by_primary(&exif, &expected.primary);
        let image = ingest::working_image(&cache, &frame.frame_id)
            .unwrap_or_else(|_| panic!("{}: working image", expected.primary));
        assert_eq!(
            image.dimensions(),
            (expected.working_width, expected.working_height),
            "{}",
            expected.primary
        );
        checked.insert(image.dimensions());
    }
    assert!(checked.contains(&(640, 480)) && checked.contains(&(480, 640)));
}

// ---------------------------------------------------------------------------------------------
// Acceptance 20 and 21: cache versions, walk rules
// ---------------------------------------------------------------------------------------------

fn user_version(db: &Path) -> i32 {
    let conn = rusqlite::Connection::open(db).unwrap();
    let version = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    drop(conn);
    version
}

/// Acceptance 20: a cache written with `user_version = 0` is deleted and rebuilt on open (a
/// table planted in it is gone, the version is back to `CACHE_USER_VERSION`), and the scan
/// result is unchanged.
#[test]
fn acceptance_20_cache_with_another_user_version_is_rebuilt() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let shoot = tmp.path().join("shoot");
    copy_set_files("exif", &shoot);
    let first = scan_ok(&shoot, &data);
    let second = scan_ok(&shoot, &data);
    assert!(matches!(second.matched, Matched::Existing));
    let dirs = DataDir::under(&data);
    let db = dirs.cache_db_path(&first.shoot_id);
    assert!(db.is_file(), "the cache lives at {}", db.display());
    // 2 from module 02 (`scores`), 3 from module 03 (`faces`), 4 from module 04 (groups), 5 from
    // module 05 (`cull`).
    assert_eq!(ingest::CACHE_USER_VERSION, 5);
    assert_eq!(user_version(&db), ingest::CACHE_USER_VERSION);

    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("CREATE TABLE planted_marker (x INTEGER); PRAGMA user_version = 0;")
        .unwrap();
    drop(conn);
    assert_eq!(user_version(&db), 0);

    let third = scan_ok(&shoot, &data);
    assert!(matches!(third.matched, Matched::Existing));
    assert_eq!(third.shoot_id.0, second.shoot_id.0);
    assert_eq!(
        serde_json::to_value(&third.frames).unwrap(),
        serde_json::to_value(&second.frames).unwrap()
    );
    assert_eq!(errors_of(&third), errors_of(&second));
    assert_eq!(user_version(&db), ingest::CACHE_USER_VERSION);
    let conn = rusqlite::Connection::open(&db).unwrap();
    let planted: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = 'planted_marker'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    drop(conn);
    assert_eq!(planted, 0, "the old cache was deleted, not reused");
    for frame in &third.frames {
        decode(&dirs.thumb_path(&third.shoot_id, &frame.frame_id));
    }
}

#[cfg(unix)]
fn try_symlink(target: &Path, link: &Path, _dir: bool) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn try_symlink(target: &Path, link: &Path, dir: bool) -> io::Result<()> {
    if dir {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

/// Acceptance 21: in a tree built here, files under `.hidden/`, `@eaDir/` (any case),
/// `$RECYCLE.BIN/`, `System Volume Information/`, dot files and files at depth 17 are not
/// listed and those folders are never entered; a file at depth 16 is; `IMG_0001.JPG` and
/// `img_0002.Jpeg` are both found; symbolic links (to a folder elsewhere, to a file) are not
/// followed. Without symlink rights (Windows runners) the link part is skipped with a message.
#[test]
fn acceptance_21_walk_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("walk");
    write_test_jpeg(&root.join("IMG_0001.JPG"), 41, 64, 48);
    write_test_jpeg(&root.join("img_0002.Jpeg"), 42, 64, 48);
    write_test_jpeg(&root.join(".hidden").join("IMG_0003.jpg"), 43, 64, 48);
    write_test_jpeg(&root.join(".IMG_0004.jpg"), 44, 64, 48);
    write_test_jpeg(&root.join("@eaDir").join("IMG_0005.jpg"), 45, 64, 48);
    write_test_jpeg(
        &root.join("sub").join("@EADIR").join("IMG_0006.jpg"),
        46,
        64,
        48,
    );
    write_test_jpeg(&root.join("$RECYCLE.BIN").join("IMG_0007.jpg"), 47, 64, 48);
    write_test_jpeg(
        &root.join("System Volume Information").join("IMG_0008.jpg"),
        48,
        64,
        48,
    );
    fs::write(root.join("notes.txt"), b"not a photo").unwrap();
    let mut deep = root.clone();
    for depth in 1..=16 {
        deep.push(format!("d{depth}"));
    }
    write_test_jpeg(&deep.join("IMG_0016.jpg"), 49, 64, 48);
    write_test_jpeg(&deep.join("d17").join("IMG_0017.jpg"), 50, 64, 48);

    let elsewhere = tmp.path().join("elsewhere");
    write_test_jpeg(&elsewhere.join("IMG_0099.jpg"), 51, 64, 48);
    let dir_link = try_symlink(&elsewhere, &root.join("linked"), true);
    let file_link = try_symlink(
        &root.join("IMG_0001.JPG"),
        &root.join("IMG_0100.jpg"),
        false,
    );
    if let Err(e) = dir_link.as_ref().and(file_link.as_ref()) {
        eprintln!(
            "skipped: symbolic links could not be created here ({e}); the walk is still checked"
        );
    }

    let reader = Arc::new(CountingReader::default());
    let recorder = Recorder::default();
    let data = tmp.path().join("data");
    let result = scan_with(&root, &data, &env_with(reader.clone()), &recorder);
    let mut paths: Vec<String> = result
        .frames
        .iter()
        .flat_map(|f| f.files.iter().map(|file| file.path.clone()))
        .collect();
    paths.sort();
    let deep_path = (1..=16)
        .map(|d| format!("d{d}"))
        .collect::<Vec<_>>()
        .join("/")
        + "/IMG_0016.jpg";
    let mut want = vec![
        "IMG_0001.JPG".to_string(),
        "img_0002.Jpeg".to_string(),
        deep_path,
    ];
    want.sort();
    assert_eq!(paths, want);
    assert!(result.errors.is_empty(), "{:?}", errors_of(&result));
    for frame in &result.frames {
        assert!(matches!(frame.files[0].format, Format::Jpeg));
    }
    assert_eq!(
        recorder.lines()[0],
        r#"{"event":"stage","stage":"scan","total":3}"#,
        "skipped names are not counted"
    );
    let listed = reader.listed_names();
    assert!(listed.iter().any(|n| n == "d16"), "{listed:?}");
    for name in [
        ".hidden",
        "@eaDir",
        "@EADIR",
        "$RECYCLE.BIN",
        "System Volume Information",
        "d17",
        "linked",
    ] {
        assert!(
            !listed.iter().any(|n| n == name),
            "{name} was entered: {listed:?}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Scope: the cache, thumbnails, candidate fallback, error classes, preview bytes
// ---------------------------------------------------------------------------------------------

fn columns(conn: &rusqlite::Connection, table: &str) -> Vec<String> {
    let mut statement = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .unwrap();
    statement
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// `capture_ms`: the camera's local time read as UTC.
fn capture_ms_by_hand(capture_time: &str) -> i64 {
    let n = |from: usize, to: usize| capture_time[from..to].parse::<u32>().unwrap();
    let millis = if capture_time.len() > 19 {
        n(20, 23)
    } else {
        0
    };
    Timestamp::from_civil(
        i64::from(n(0, 4)),
        n(5, 7),
        n(8, 10),
        n(11, 13),
        n(14, 16),
        n(17, 19),
        millis,
    )
    .unwrap()
    .unix_ms()
}

/// Scope 9: `cache.sqlite` has the `meta`, `files`, `frames` and `file_errors` tables of
/// `docs/ARCHITECTURE.md` §4 at `user_version` 1, filled from the scan (file sizes and mtimes,
/// preview offsets, oriented sizes, `capture_ms`, `thumb_ok`, the errors), and `index.sqlite`
/// records the shoot and its frames.
#[test]
fn scope_09_cache_and_index_tables() {
    let t = truth("containers");
    let dir = gen_set("containers");
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = scan_ok(&dir, &data);
    let dirs = DataDir::under(&data);
    let conn = rusqlite::Connection::open(dirs.cache_db_path(&result.shoot_id)).unwrap();
    assert_eq!(columns(&conn, "meta"), ["key", "value"]);
    assert_eq!(
        columns(&conn, "files"),
        [
            "file_id",
            "frame_id",
            "rel_path",
            "format",
            "role",
            "size_bytes",
            "mtime_ns"
        ]
    );
    assert_eq!(
        columns(&conn, "frames"),
        [
            "frame_id",
            "idx",
            "capture_time",
            "capture_offset",
            "capture_ms",
            "make",
            "model",
            "lens",
            "focal_mm",
            "shutter_s",
            "aperture",
            "iso",
            "orientation",
            "preview_file_id",
            "preview_offset",
            "preview_length",
            "preview_source",
            "preview_w",
            "preview_h",
            "thumb_ok"
        ]
    );
    // ARCHITECTURE §4: the size, mtime and identity of a skipped file let a rescan give the same
    // error without reading it again (Scope 10).
    assert_eq!(
        columns(&conn, "file_errors"),
        [
            "rel_path",
            "code",
            "message",
            "size_bytes",
            "mtime_ns",
            "file_id"
        ]
    );
    let meta_id: String = conn
        .query_row("SELECT value FROM meta WHERE key = 'shoot_id'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(meta_id, t.shoot_id);

    for frame in &t.frame {
        let file = &frame.file[0];
        let (frame_id, format, role, size, mtime): (String, String, String, i64, i64) = conn
            .query_row(
                "SELECT frame_id, format, role, size_bytes, mtime_ns FROM files WHERE rel_path = ?1",
                [&file.path],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap_or_else(|e| panic!("{}: files row: {e}", file.path));
        assert_eq!(
            (frame_id.as_str(), format.as_str(), role.as_str()),
            (
                frame.frame_id.as_str(),
                file.format.as_str(),
                file.role.as_str()
            )
        );
        assert_eq!(size as u64, file.size_bytes, "{}", file.path);
        let modified = fs::metadata(dir.join(&file.path))
            .unwrap()
            .modified()
            .unwrap();
        let mtime_ns = modified
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        assert_eq!(mtime as i128, mtime_ns as i128, "{}: mtime_ns", file.path);

        type Row = (i64, Option<i64>, String, i64, i64, String, i64, i64, i64);
        let row: Row = conn
            .query_row(
                "SELECT idx, capture_ms, preview_file_id, preview_offset, preview_length, \
                 preview_source, preview_w, preview_h, thumb_ok FROM frames WHERE frame_id = ?1",
                [&frame.frame_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                },
            )
            .unwrap_or_else(|e| panic!("{}: frames row: {e}", file.path));
        let best = &file.candidate[0];
        let want: Row = (
            i64::from(frame.index),
            frame.capture_time.as_deref().map(capture_ms_by_hand),
            file.file_id.clone(),
            best.offset as i64,
            best.length as i64,
            frame.preview_source.clone(),
            i64::from(frame.preview_width),
            i64::from(frame.preview_height),
            1,
        );
        assert_eq!(row, want, "{}: frames row", file.path);
    }
    let mut statement = conn
        .prepare("SELECT rel_path, code, message FROM file_errors ORDER BY rel_path")
        .unwrap();
    let errors: Vec<(String, String, String)> = statement
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    drop(statement);
    drop(conn);
    let want: Vec<(String, String, String)> = t
        .error
        .iter()
        .map(|e| (e.path.clone(), e.code.clone(), e.message.clone()))
        .collect();
    assert_eq!(errors, want);

    let index = rusqlite::Connection::open(dirs.index_path()).unwrap();
    assert_eq!(
        columns(&index, "shoots"),
        [
            "shoot_id",
            "display_name",
            "root_path",
            "first_seen",
            "last_opened",
            "frame_count"
        ]
    );
    assert_eq!(columns(&index, "shoot_frames"), ["shoot_id", "frame_id"]);
    let count: i64 = index
        .query_row(
            "SELECT frame_count FROM shoots WHERE shoot_id = ?1",
            [&t.shoot_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count as usize, t.frame_count);
    let mut statement = index
        .prepare("SELECT frame_id FROM shoot_frames WHERE shoot_id = ?1 ORDER BY frame_id")
        .unwrap();
    let ids: Vec<String> = statement
        .query_map([&t.shoot_id], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    drop(statement);
    drop(index);
    let mut want_ids: Vec<String> = t.frame.iter().map(|f| f.frame_id.clone()).collect();
    want_ids.sort();
    assert_eq!(ids, want_ids);
}

/// Scope 7: a complete scan writes `thumbs/<frame_id>.jpg` for every frame (256 px long edge,
/// short edge rounded) and leaves nothing in `tmp/`.
#[test]
fn scope_07_thumbnails_written_and_tmp_left_empty() {
    let t = truth("containers");
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = scan_ok(&gen_set("containers"), &data);
    let dirs = DataDir::under(&data);
    assert_eq!(result.frames.len(), t.frame_count);
    for frame in &result.frames {
        let expected = t
            .frame
            .iter()
            .find(|f| f.frame_id == frame.frame_id.0)
            .expect("every frame is in truth.toml");
        let path = dirs.thumb_path(&result.shoot_id, &frame.frame_id);
        assert_eq!(
            path.file_name().unwrap().to_string_lossy(),
            format!("{}.jpg", expected.frame_id)
        );
        let thumb = decode(&path);
        assert_eq!(
            thumb.dimensions(),
            (expected.thumb_width, expected.thumb_height),
            "{}",
            expected.primary
        );
    }
    let left = files_under(&dirs.tmp_dir(&result.shoot_id));
    assert!(left.is_empty(), "tmp/ holds {left:?}");
}

/// Scope 5: a candidate that runs past the end of the file is refused and the next one is used;
/// when every candidate runs past the end the file is `truncated_file`.
#[test]
fn scope_05_a_preview_past_the_end_falls_back_and_none_left_is_truncated() {
    let t = truth("containers");
    let frame = t
        .frame
        .iter()
        .find(|f| f.primary == "IMG_2001.CR2")
        .expect("the CR2");
    let (large, small) = (&frame.file[0].candidate[0], &frame.file[0].candidate[1]);
    assert!(
        small.offset < large.offset,
        "the CR2 holds its thumbnail first"
    );
    let bytes = fs::read(gen_set("containers").join("IMG_2001.CR2")).unwrap();

    let into_large = &bytes[..(large.offset + large.length / 2) as usize];
    let parsed = ingest::parse_bytes(Format::Cr2, into_large)
        .unwrap_or_else(|code| panic!("the IFDs are whole: {}", code_name(&code)));
    let got: Vec<(String, u64, u32, u32)> = parsed
        .previews
        .iter()
        .map(|c| (c.source.clone(), c.offset, c.width, c.height))
        .collect();
    assert_eq!(
        got,
        vec![(
            small.source.clone(),
            small.offset,
            small.width,
            small.height
        )]
    );

    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    fs::create_dir_all(&shoot).unwrap();
    fs::write(shoot.join("fallback.cr2"), into_large).unwrap();
    let into_small = &bytes[..(small.offset + small.length / 2) as usize];
    fs::write(shoot.join("cut.cr2"), into_small).unwrap();
    let result = scan_ok(&shoot, &tmp.path().join("data"));
    let fallback = frame_by_primary(&result, "fallback.cr2");
    assert_eq!(
        (
            fallback.preview.width,
            fallback.preview.height,
            fallback.preview.source.as_str()
        ),
        (160, 120, "cr2:ifd1-jpeg")
    );
    assert_eq!(
        errors_of(&result),
        vec![error(
            "cut.cr2",
            "truncated_file",
            "cut.cr2: the file ends early (truncated); skipped."
        )]
    );
}

fn parse_error(format: Format, bytes: &[u8]) -> &'static str {
    match ingest::parse_bytes(format, bytes) {
        Ok(parsed) => panic!("parsed with {} previews", parsed.previews.len()),
        Err(code) => code_name(&code),
    }
}

/// Error classes of `parse_bytes`: a first-bytes signature that does not match the format is
/// `unsupported_format`; a file ending inside a structure its headers declare (a JPEG before
/// its SOF, a RAF header or its JPEG, a TIFF IFD and its entries, an ISO-BMFF box) is
/// `truncated_file`; a box smaller than its header is `corrupt_container`.
#[test]
fn parse_bytes_error_classes() {
    let containers = gen_set("containers");
    let read = |name: &str| fs::read(containers.join(name)).unwrap();
    let jpeg = test_jpeg(60, 64, 48);
    let nef = read("DSC_2003.NEF");
    let raf = read("DSCF2008.RAF");
    let cr3 = read("IMG_2002.CR3");

    for format in all_formats() {
        if !matches!(format, Format::Jpeg) {
            assert_eq!(
                parse_error(format, &jpeg),
                "unsupported_format",
                "a JPEG read as {}",
                format_name(&format)
            );
        }
    }
    assert_eq!(parse_error(Format::Jpeg, &nef), "unsupported_format");
    assert_eq!(parse_error(Format::Raf, &cr3), "unsupported_format");
    assert_eq!(parse_error(Format::Cr3, &raf), "unsupported_format");
    assert_eq!(parse_error(Format::Orf, &nef), "unsupported_format");
    assert_eq!(parse_error(Format::Rw2, &nef), "unsupported_format");
    assert_eq!(
        parse_error(Format::Cr2, &read("broken/png-bytes.cr2")),
        "unsupported_format"
    );

    assert_eq!(parse_error(Format::Jpeg, &jpeg[..20]), "truncated_file");
    assert_eq!(parse_error(Format::Raf, &raf[..60]), "truncated_file");
    let jpeg_at = u32::from_be_bytes(raf[84..88].try_into().unwrap()) as usize;
    let jpeg_len = u32::from_be_bytes(raf[88..92].try_into().unwrap()) as usize;
    assert_eq!(
        parse_error(Format::Raf, &raf[..jpeg_at + jpeg_len / 2]),
        "truncated_file"
    );
    // The NEF is big-endian with IFD0 at 8: cut in the middle of IFD0's third entry.
    assert_eq!(&nef[..8], b"MM\0*\0\0\0\x08");
    assert_eq!(
        parse_error(Format::Nef, &nef[..8 + 2 + 12 * 2 + 5]),
        "truncated_file"
    );
    assert_eq!(
        parse_error(Format::Cr3, &read("broken/truncated.cr3")),
        "truncated_file"
    );
    assert_eq!(
        parse_error(Format::Cr3, &read("broken/bad-box.cr3")),
        "corrupt_container"
    );
}

/// `read_preview_bytes` returns the chosen preview's bytes, exactly the candidate's span of the
/// original file, which decode to the stored size.
#[test]
fn read_preview_bytes_returns_the_chosen_jpeg() {
    let t = truth("containers");
    let dir = gen_set("containers");
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let result = scan_ok(&dir, &data);
    let cache = open_cache(&data, &result);
    for expected in &t.frame {
        let frame = frame_by_primary(&result, &expected.primary);
        let (bytes, _orientation) = ingest::read_preview_bytes(&cache, &frame.frame_id)
            .unwrap_or_else(|_| panic!("{}: preview bytes", expected.primary));
        let best = &expected.file[0].candidate[0];
        let original = fs::read(dir.join(&expected.primary)).unwrap();
        let span = &original[best.offset as usize..(best.offset + best.length) as usize];
        assert!(
            bytes == span,
            "{}: not the candidate's bytes",
            expected.primary
        );
        let image = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(
            image.dimensions(),
            (
                expected.preview_stored_width,
                expected.preview_stored_height
            )
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Folder errors and preview errors that need a refusing file system
// ---------------------------------------------------------------------------------------------

/// The real file system, except that listing a folder with the given name fails with `kind`.
struct RefusingLister {
    folder: String,
    kind: io::ErrorKind,
}

impl OriginalReader for RefusingLister {
    fn metadata(&self, path: &Path) -> io::Result<FileMeta> {
        FsReader.metadata(path)
    }

    fn read_at(&self, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        FsReader.read_at(path, offset, len)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntryInfo>> {
        if path.file_name() == Some(OsStr::new(&self.folder)) {
            return Err(io::Error::new(self.kind, "listing refused in testing"));
        }
        FsReader.read_dir(path)
    }
}

/// Nothing of a stopped scan reaches the data folder: no journal, no shoot in the index, no cache.
fn assert_nothing_recorded(data: &Path) {
    let dirs = DataDir::under(data);
    if let Ok(entries) = fs::read_dir(
        dirs.journal_path(&ingest::ShootId("x".into()))
            .parent()
            .unwrap(),
    ) {
        assert_eq!(entries.count(), 0, "a journal was written");
    }
    if dirs.index_path().is_file() {
        let conn = rusqlite::Connection::open(dirs.index_path()).unwrap();
        let shoots: i64 = conn
            .query_row("SELECT COUNT(*) FROM shoots", [], |r| r.get(0))
            .unwrap();
        assert_eq!(shoots, 0, "a shoot reached the index");
    }
    let shoots_dir = dirs.shoot_dir(&ingest::ShootId("x".into()));
    if let Ok(entries) = fs::read_dir(shoots_dir.parent().unwrap()) {
        assert_eq!(entries.count(), 0, "a shoot cache was created");
    }
}

/// Scope 11, folder errors stop the run: a folder below the root that cannot be listed stops the
/// scan with `ScanError::Io` instead of being skipped.
#[test]
fn folder_error_a_subfolder_that_cannot_be_listed_stops_the_scan() {
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    let data = tmp.path().join("data");
    write_test_jpeg(&shoot.join("a.jpg"), 21, 64, 48);
    write_test_jpeg(&shoot.join("locked").join("b.jpg"), 22, 64, 48);
    let env = env_with(Arc::new(RefusingLister {
        folder: "locked".into(),
        kind: io::ErrorKind::PermissionDenied,
    }));
    let outcome = ingest::scan(
        &shoot,
        &options(&data),
        &env,
        &NoProgress,
        &CancelToken::new(),
    );
    match outcome {
        Err(ScanError::Io(e)) => assert_eq!(e.kind(), io::ErrorKind::PermissionDenied),
        Err(other) => panic!("expected an i/o error, got {}", describe(&other)),
        Ok(_) => panic!("a folder that cannot be listed must stop the scan"),
    }
    assert_nothing_recorded(&data);
}

/// A root the system refuses to list is an i/o error, not `not_a_folder` (the folder exists).
#[test]
fn folder_error_a_refused_root_is_an_io_error() {
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    let data = tmp.path().join("data");
    write_test_jpeg(&shoot.join("a.jpg"), 23, 64, 48);
    let env = env_with(Arc::new(RefusingLister {
        folder: "shoot".into(),
        kind: io::ErrorKind::PermissionDenied,
    }));
    let outcome = ingest::scan(
        &shoot,
        &options(&data),
        &env,
        &NoProgress,
        &CancelToken::new(),
    );
    match outcome {
        Err(ScanError::Io(e)) => assert_eq!(e.kind(), io::ErrorKind::PermissionDenied),
        Err(other) => panic!("expected an i/o error, got {}", describe(&other)),
        Ok(_) => panic!("a refused root must stop the scan"),
    }
    assert_nothing_recorded(&data);
}

/// `ScanError::JournalWrite`: when the journal cannot be written the scan stops before the index
/// and the cache learn about the shoot, so the journal stays the source of truth.
#[test]
fn journal_write_failure_stops_before_the_index_and_the_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let dirs = DataDir::under(&data);
    // A complete index exists already, built from a readable journal folder.
    let other = tmp.path().join("other");
    write_test_jpeg(&other.join("z.jpg"), 26, 64, 48);
    assert_eq!(scan_ok(&other, &data).frames.len(), 1);
    let shoot = tmp.path().join("shoot");
    let bytes = write_test_jpeg(&shoot.join("a.jpg"), 24, 64, 48);
    let new_id = ingest::ShootId(shoot_id_by_hand(&[file_id_by_hand(&bytes)]));
    // The new shoot's journal cannot be created: a folder has taken its name.
    fs::create_dir_all(dirs.journal_path(&new_id)).unwrap();
    let outcome = ingest::scan(
        &shoot,
        &options(&data),
        &fixed_env(),
        &NoProgress,
        &CancelToken::new(),
    );
    match outcome {
        Err(ScanError::JournalWrite(_)) => {}
        Err(other) => panic!("expected a journal write failure, got {}", describe(&other)),
        Ok(_) => panic!("a journal that cannot be written must stop the scan"),
    }
    let conn = rusqlite::Connection::open(dirs.index_path()).unwrap();
    let listed: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM shoots WHERE shoot_id = ?1",
            [&new_id.0],
            |r| r.get(0),
        )
        .unwrap();
    drop(conn);
    assert_eq!(
        listed, 0,
        "the index must not list a shoot the journal lacks"
    );
    assert!(
        !dirs.shoot_dir(&new_id).exists(),
        "no cache without a journal"
    );
}

/// Scans one JPEG and returns the data folder, the original's path and its frame.
fn one_scanned_jpeg(tmp: &Path) -> (PathBuf, PathBuf, ScanResult) {
    let shoot = tmp.join("shoot");
    let data = tmp.join("data");
    let original = shoot.join("only.jpg");
    write_test_jpeg(&original, 25, 64, 48);
    let result = scan_ok(&shoot, &data);
    assert_eq!(result.frames.len(), 1);
    (data, original, result)
}

/// `read_preview_bytes` when the original has become shorter than the preview the scan recorded.
#[test]
fn preview_error_truncated_when_the_original_shrank() {
    let tmp = tempfile::tempdir().unwrap();
    let (data, original, result) = one_scanned_jpeg(tmp.path());
    let bytes = fs::read(&original).unwrap();
    fs::write(&original, &bytes[..bytes.len() / 2]).unwrap();
    let cache = open_cache(&data, &result);
    let outcome = ingest::read_preview_bytes(&cache, &result.frames[0].frame_id);
    assert!(
        matches!(outcome, Err(ingest::PreviewError::Truncated)),
        "{:?}",
        outcome.map(|(b, _)| b.len())
    );
}

/// `read_preview_bytes` when the original can no longer be read.
#[test]
fn preview_error_unreadable_when_the_original_cannot_be_read() {
    let tmp = tempfile::tempdir().unwrap();
    let (data, _original, result) = one_scanned_jpeg(tmp.path());
    let env = env_with(Arc::new(CountingReader::refusing("only.jpg")));
    let cache = ShootCache::open(&DataDir::under(&data), &result.shoot_id, &env).unwrap();
    let outcome = ingest::read_preview_bytes(&cache, &result.frames[0].frame_id);
    assert!(
        matches!(outcome, Err(ingest::PreviewError::Unreadable(_))),
        "{:?}",
        outcome.map(|(b, _)| b.len())
    );
}

/// `working_image` when the preview's bytes no longer decode (same length, damaged content).
#[test]
fn preview_error_decode_when_the_preview_is_damaged() {
    let tmp = tempfile::tempdir().unwrap();
    let (data, original, result) = one_scanned_jpeg(tmp.path());
    let length = fs::read(&original).unwrap().len();
    let mut damaged = vec![0u8; length];
    damaged[0] = 0xFF;
    damaged[1] = 0xD8;
    fs::write(&original, &damaged).unwrap();
    let cache = open_cache(&data, &result);
    let outcome = ingest::working_image(&cache, &result.frames[0].frame_id);
    assert!(
        matches!(outcome, Err(ingest::PreviewError::Decode)),
        "{:?}",
        outcome.map(|i| i.dimensions())
    );
}

/// Scope 3 and ADR-0006: when the index cannot be rebuilt from the journals (one journal is
/// unreadable), no incomplete index is kept. Once the journal reads again, a rescan of the known
/// folder matches its shoot and adds no journal line.
#[test]
fn scope_03_a_failed_index_rebuild_never_hides_a_known_shoot() {
    let tmp = tempfile::tempdir().unwrap();
    let shoot = tmp.path().join("shoot");
    let data = tmp.path().join("data");
    for (i, name) in ["a.jpg", "b.jpg", "c.jpg"].iter().enumerate() {
        write_test_jpeg(&shoot.join(name), 30 + i as u32, 64, 48);
    }
    let first = scan_ok(&shoot, &data);
    let dirs = DataDir::under(&data);
    let journal = dirs.journal_path(&first.shoot_id);
    let journal_before = fs::read(&journal).unwrap();

    // A folder where a journal file is expected cannot be read as one.
    fs::remove_file(dirs.index_path()).unwrap();
    let obstacle = dirs.journal_path(&ingest::ShootId("zz".into()));
    fs::create_dir_all(&obstacle).unwrap();
    let blocked = ingest::scan(
        &shoot,
        &options(&data),
        &fixed_env(),
        &NoProgress,
        &CancelToken::new(),
    );
    assert!(
        matches!(blocked, Err(ScanError::Io(_))),
        "a scan that cannot rebuild the index must stop, not treat the shoot as new"
    );
    assert_eq!(fs::read(&journal).unwrap(), journal_before);

    fs::remove_dir(&obstacle).unwrap();
    let again = scan_ok(&shoot, &data);
    assert!(matches!(again.matched, Matched::Existing));
    assert_eq!(again.shoot_id.0, first.shoot_id.0);
    assert_eq!(
        fs::read(&journal).unwrap(),
        journal_before,
        "no frames_added line for frames the shoot already has"
    );
}
