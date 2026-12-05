# 03: Faces and eyes

## Goal

Faces are found in every frame, each face gets a sharpness value and an eye state (open, closed,
uncertain or too small), and the frame gets a summary such as "3 faces, 1 with eyes closed". Models
are downloaded on request with their size shown first and are verified by checksum. With no models
installed, everything else still works and the result says faces were not checked.

## Depends on

02.

## Scope

1. The model registry `crates/keepers-core/registry/models.toml` (format in ARCHITECTURE §4,
   compiled in with `include_str!`) with three `[[model]]` rows and two `[[runtime]]` rows, values
   exactly as in Design notes "Registry rows" (URLs pinned to a commit or a release file, SHA-256 and
   size taken from the downloaded files). Licences recorded in `THIRD_PARTY.md` and ADR-0004.
2. Downloads with `ureq` 3 (rustls with the `ring` provider, root certificates from the operating
   system through `rustls-native-certs`) behind the `HttpGet` trait: to `<models>/<id>/<file>.part`,
   resumed with a `Range` header, SHA-256 verified, then renamed; a mismatch deletes the part file.
   Nothing downloads without a command.
3. `keepers models list|download [--group faces|similarity|all]|verify --json` printing
   `keepers.models/1` `{"schema","models":[{"id","task","group","size_bytes","installed","verified","licence"}]}`.
4. ONNX sessions through `ort` 2.0.0-rc.15 with its `load-dynamic` feature on the CPU execution
   provider: the ONNX Runtime shared library is loaded at run time from the first existing candidate
   path, sessions are created lazily with one intra-op and one inter-op thread, and a model file is
   re-hashed when its size or mtime changed since its last verification.
5. Face detection: YuNet on the working image (module 02, long edge 1024) at two scales (long edge
   640 and 320, because YuNet finds faces of about 10 to 300 px), score threshold 0.8, merged by NMS
   at IoU 0.3, top 50; boxes normalised to 0..1 of the oriented preview.
6. Face crops from the full-size oriented embedded preview: a square of side 1.5 × the box's longer
   side (25% on each side of a square box), centred on the box, turned so the eye line is level, and
   sampled to 256 × 256 (the landmark model's input); outside the preview is black. A face whose
   square is under 64 preview pixels wide gets `eyes: "too_small"`, no eye judgement and no sharpness.
7. Face sharpness: `lap_var` (module 02 definition) of the 256 × 256 crop's luma.
8. Eye aspect ratio per eye from the landmark model's eye points (MediaPipe indices: right eye 33,
   160, 158, 133, 153, 144; left eye 362, 385, 387, 263, 373, 380):
   `EAR = (|p2 − p6| + |p3 − p5|) / (2 |p1 − p4|)`. Eye state: closed if EAR < 0.18, open if ≥ 0.25,
   else uncertain. Face state: `closed` if both eyes closed; `open` if both open; else `uncertain`.
   A face whose narrower eye (`|p1 − p4|`) is less than half the width of the other (turned head) is
   `uncertain`.
9. Per-frame `faces@1` summary (ARCHITECTURE §4) and the text "{count} faces, {closed} with eyes
   closed" ("1 face, …", "no faces"); `faces` rows stored without any face vector; cache
   `PRAGMA user_version = 3`.
10. `keepers faces <dir> --json [--threads N] [--progress jsonl]` printing `keepers.faces/1` (shape
    in Design notes): per frame `{"index","frame_id","checked","reason","count","judged","closed",
    "uncertain","too_small","summary","faces":[{"n","box":[x,y,w,h],"det_score","sharpness",
    "ear_left","ear_right","eyes"}]}`.
11. Face checks unavailable: every frame `checked: false` with a `reason`, exit 0, and one line on
    stderr. `models_missing`: "Face and eye checks are off: the face models are not installed.
    Download them with `keepers models download`." `model_damaged`: the `Damaged` message.
    `runtime_missing`: "Face and eye checks are off: the ONNX Runtime library was not found. Put it in
    the models folder or next to Keepers."
12. The CC0 set `tests/fixtures/cc0/` with `labels.toml` (written before any face code ran),
    `scripts/fetch-models.sh`, and the `models` CI job caching files by the registry's hash.

## Files

- `crates/keepers-core/src/models/{mod.rs,registry.rs,download.rs,session.rs}`, `crates/keepers-core/registry/models.toml`
- `crates/keepers-core/src/faces/{mod.rs,yunet.rs,nms.rs,crop.rs,landmarks.rs,eyes.rs}`
- `crates/keepers-cli/src/commands/{models.rs,faces.rs}`, `scripts/fetch-models.sh`, `.github/workflows/ci.yml` (job `models`)
- Tests: `crates/keepers-core/tests/03_faces_and_eyes.rs`,
  `crates/keepers-core/tests/support/` (new files only), `crates/keepers-cli/tests/03_faces_and_eyes_cli.rs`,
  `tests/cases/03-faces-and-eyes/`; `tests/fixtures/cc0/` is already written and is not changed.

## Interfaces

```rust
// models
pub const MODELS_SCHEMA: &str = "keepers.models/1";
pub struct Registry { pub models: Vec<ModelEntry>, pub runtimes: Vec<RuntimeEntry> }
impl Registry {
    pub fn builtin() -> Registry;                                  // the compiled-in models.toml
    pub fn parse(text: &str) -> Result<Registry, RegistryError>;   // schema = 1 only
    pub fn entry(&self, id: &str) -> Option<&ModelEntry>;
    pub fn group(&self, group: Group) -> Vec<&ModelEntry>;         // Group::All gives every row
}
pub struct ModelEntry { pub id: String, pub task: Task, pub file: String, pub url: String,
    pub sha256: String, pub size_bytes: u64, pub licence: String, pub source: String,
    pub group: Group, pub input: ModelInput }
pub enum Task { FaceDetection, FaceLandmarks, ImageEmbedding }   // serde: face_detection, …
pub enum Group { Faces, Similarity, All }                        // serde: faces, similarity (rows never say all)
pub struct ModelInput { pub layout: String, pub colour: String, pub dynamic: bool }
pub struct RuntimeEntry { pub platform: String, pub url: String, pub sha256: String,
    pub size_bytes: u64, pub member: String, pub file: String, pub licence: String, pub source: String }

pub trait HttpGet: Send + Sync {
    /// GET `url`; when `offset > 0` the request carries `Range: bytes={offset}-`.
    fn get(&self, url: &str, offset: u64) -> Result<HttpResponse, HttpError>;
}
pub struct HttpResponse { pub status: u16, pub body: Box<dyn std::io::Read + Send> }
pub enum HttpError { Offline, Io(std::io::Error) }   // refused, unreachable, DNS, timeout: Offline
pub struct UreqHttp;                                   // the real client (rustls, OS roots)
impl UreqHttp { pub fn new() -> UreqHttp; }
impl HttpGet for UreqHttp { /* … */ }

pub fn download(entry: &ModelEntry, dir: &Path, http: &dyn HttpGet, progress: &dyn Progress,
    cancel: &CancelToken) -> Result<PathBuf, ModelError>;     // dir is the models folder
pub fn verify(entry: &ModelEntry, dir: &Path) -> Result<(), ModelError>;   // always re-hashes
pub fn status(registry: &Registry, dir: &Path) -> Vec<ModelStatus>;      // no re-hash
pub struct ModelStatus { pub id: String, pub task: Task, pub group: Group, pub size_bytes: u64,
    pub installed: bool, pub verified: bool, pub licence: String }
pub enum ModelError { Offline, ChecksumMismatch { id: String }, Damaged { id: String },
    Io(io::Error), Http { id: String, code: u16 }, Cancelled }
impl Display for ModelError { /* the Messages below */ }

pub fn runtime_library_name() -> &'static str;   // onnxruntime.dll | libonnxruntime.so | libonnxruntime.dylib
pub struct Models { /* registry, models folder, runtime candidates, lazily created sessions */ }
impl Models {
    pub fn open(models_dir: &Path, runtime_candidates: &[PathBuf]) -> Models;     // builtin registry
    pub fn open_with(registry: Registry, models_dir: &Path, runtime_candidates: &[PathBuf]) -> Models;
    pub fn faces_availability(&self) -> FacesAvailability;   // checks files, hashes, runtime; loads sessions
}
pub enum FacesAvailability { Ready, ModelsMissing, ModelDamaged { id: String }, RuntimeMissing }

// faces
pub const FACES_SCHEMA: &str = "keepers.faces/1";
pub struct FaceBox { pub x: f64, pub y: f64, pub w: f64, pub h: f64, pub score: f64,
    pub right_eye: (f64, f64), pub left_eye: (f64, f64) }   // all in pixels of the image given
pub struct Point2 { pub x: f64, pub y: f64 }
pub enum EyeState { Open, Closed, Uncertain, TooSmall }       // serde: open, closed, uncertain, too_small
pub fn detect_faces(session: &YuNet, working: &RgbImage) -> Vec<FaceBox>;
pub fn nms(candidates: Vec<FaceBox>, iou_threshold: f64, keep: usize) -> Vec<FaceBox>;
pub fn iou(a: &FaceBox, b: &FaceBox) -> f64;
pub struct CropGeometry { pub cx: f64, pub cy: f64, pub side: f64, pub angle: f64 } // preview px, radians
pub fn crop_geometry(face: &FaceBox) -> CropGeometry;          // face in preview pixels
pub fn sample_crop(preview: &RgbImage, geometry: &CropGeometry, size: u32) -> RgbImage;
pub fn is_too_small(geometry: &CropGeometry) -> bool;          // side < 64
pub fn eye_aspect_ratio(points: &[Point2; 6]) -> f64;
pub fn eye_state(landmarks: &[Point2]) -> (Option<f64>, Option<f64>, EyeState); // (left, right, state); 468 or 478 points, else (None, None, Uncertain)
pub fn summary_text(count: u32, closed: u32) -> String;
pub struct Face { pub n: u32, pub bbox: [f64; 4], pub det_score: f64, pub sharpness: Option<f64>,
    pub ear_left: Option<f64>, pub ear_right: Option<f64>, pub eyes: EyeState } // bbox normalised
pub fn analyse_image(models: &Models, preview: &RgbImage) -> Result<Vec<Face>, FacesError>;
pub fn faces_shoot(cache: &mut ShootCache, models: &Models, progress: &dyn Progress,
    cancel: &CancelToken) -> Result<FacesSummary, FacesError>;
pub fn faces_document(/* like scores_document: scan, summary */) -> serde_json::Value;
```

Messages: `ChecksumMismatch`: "The download of {id} did not match its checksum and was deleted. Try
again."; `Damaged`: "Model {id} is damaged (checksum mismatch). Download it again in Settings > Models.";
`Offline`: "Could not download models: no connection."; `Http`: "Could not download {id}: the
server answered {code}."; `Cancelled`: "The download was cancelled."; the three stderr lines of
Scope 11; preview errors: code `preview_decode_failed`, "{name}: the embedded preview could not be
decoded; faces not checked."

## Out of scope

- CLIP embeddings and grouping (04); using eye states in the cull (05); the models screen (06);
  DirectML and CoreML (08); face recognition, face vectors or naming people (never).
- Fetching the ONNX Runtime library from the app: installers bundle it (11); until then
  `scripts/fetch-models.sh` puts it in the models folder. macOS runtime rows (11).
- Using the landmark model's face-presence output.

## Design notes

### Registry rows

```toml
schema = 1

[[model]]
id = "yunet-2026may"
task = "face_detection"
file = "face_detection_yunet_2026may.onnx"
url = "https://github.com/opencv/opencv_zoo/raw/26cc381e4d2594bb9f47a26eb8fd96c94a13660d/models/face_detection_yunet/face_detection_yunet_2026may.onnx"
sha256 = "ebafce4e3c118d6554634be5c27ab333b4c047a9a8c3faf1d7cf93101c22f0f0"
size_bytes = 229738
licence = "MIT"
source = "OpenCV Zoo, YuNet 2026may (dynamic input shape)"
group = "faces"
[model.input]
layout = "NCHW"
colour = "BGR"
dynamic = true

[[model]]
id = "facemesh-v2"
task = "face_landmarks"
file = "face_landmarks.onnx"
url = "https://huggingface.co/fernandotonon/QtMeshEditor-facemesh-onnx/resolve/32714088ed9830a98df6ee653ad406a3b83ef014/face_landmarks.onnx"
sha256 = "d16e5a55e6a480284d468ee32469692464049518c311662ab3956681de31e3e9"
size_bytes = 4920979
licence = "Apache-2.0"
source = "MediaPipe Face Mesh V2 (Face Landmarker), ONNX conversion by QtMeshEditor"
group = "faces"
[model.input]
layout = "NHWC"
colour = "RGB"
dynamic = false

[[model]]
id = "clip-vit-b32"
task = "image_embedding"
file = "model.onnx"
url = "https://huggingface.co/Qdrant/clip-ViT-B-32-vision/resolve/e0c24ed0fa57fa3e4f97f30de74c51d944036ace/model.onnx"
sha256 = "c68d3d9a200ddd2a8c8a5510b576d4c94d1ae383bf8b36dd8c084f94e1fb4d63"
size_bytes = 351686194
licence = "MIT"
source = "OpenAI CLIP ViT-B/32 image encoder, ONNX export by Qdrant"
group = "similarity"
[model.input]
layout = "NCHW"
colour = "RGB"
dynamic = false

[[runtime]]
platform = "windows-x86_64"
url = "https://files.pythonhosted.org/packages/a9/3e/27039badc39a1b01628b6b40b1ff1bf4a886e6dfb2f311c483606b7c86f7/onnxruntime-1.32.0-cp312-cp312-win_amd64.whl"
sha256 = "efe7456952c243a05a53d5b8732953625144642c2f3989094277f6217f0c0c40"
size_bytes = 16698767
member = "onnxruntime/capi/onnxruntime.dll"
file = "onnxruntime.dll"
licence = "MIT"
source = "ONNX Runtime 1.32.0 (Microsoft), the C API library inside the PyPI wheel"

[[runtime]]
platform = "linux-x86_64"
url = "https://files.pythonhosted.org/packages/a3/81/55845186c20cba59f614991f4065dea148e48eeb9749893768c85ce64327/onnxruntime-1.32.0-cp312-cp312-manylinux_2_28_x86_64.whl"
sha256 = "99e1074c4b2197accd5073052a465361be17b89c093b8ffb6e6bd8f986c52df8"
size_bytes = 27780211
member = "onnxruntime/capi/libonnxruntime.so.1.32.0"
file = "libonnxruntime.so"
licence = "MIT"
source = "ONNX Runtime 1.32.0 (Microsoft), the C API library inside the PyPI wheel"
```

The CLIP row is reserved for module 04, which may replace it; `models download` fetches the `faces`
group unless `--group` says otherwise.

### Runtime and licences

- `ort` is built with `default-features = false` and `load-dynamic`: no ONNX Runtime binaries are
  downloaded at build time. The `download-binaries` path was rejected at planning because its TLS
  stack pulls `webpki-roots` or `webpki-root-certs`, whose CDLA-Permissive-2.0 licence is outside the
  allow list (ADR-0002). For the same reason `ureq` is used with `rustls-no-provider` only, the `ring`
  provider set explicitly, and root certificates loaded from the operating system with
  `rustls-native-certs`; no feature that pulls either crate may be enabled.
- ONNX Runtime 1.32.0 (MIT) is the tested runtime. The library is looked up, in order, at the path
  in `ORT_DYLIB_PATH`, at `<models>/onnxruntime/<runtime_library_name()>`, and next to the
  executable; the CLI builds this list (the core reads no environment) and the first existing file
  is loaded once per process with `ort::init_from`. A file that exists but does not load counts as
  missing.
- The models folder is `KEEPERS_MODELS_DIR` when set, else `<data>/models` (ARCHITECTURE §4).
- `scripts/fetch-models.sh [--group faces|similarity|all]` (default `faces`) downloads the group's
  models into `${KEEPERS_MODELS_DIR:-models}/<id>/<file>` and the runtime row for the current platform,
  checks every SHA-256, and extracts `member` from the wheel with `unzip` to
  `<models>/onnxruntime/<file>`. It never writes outside that folder. Tests that need a model or the
  runtime skip with "skipped: model <id> not installed (scripts/fetch-models.sh)" or "skipped: ONNX
  Runtime not installed (scripts/fetch-models.sh)".
- CI job `models` (ubuntu-latest and windows-latest, independent of `verify`): cache
  `models/` keyed by `hashFiles('crates/keepers-core/registry/models.toml')`, run
  `sh scripts/fetch-models.sh` on a miss, then with `KEEPERS_MODELS_DIR` set to that `models/`
  folder (as an absolute path, see "CI and the fetch script"):
  `cargo test -p keepers-core --test 03_faces_and_eyes`, `cargo test -p keepers-cli --test
  03_faces_and_eyes_cli` and `GOLDEN_FILTER=03-faces-and-eyes cargo test -p keepers-cli --test golden`.

### Downloads and verification

- `download` writes `<dir>/<id>/<file>.part`. With an existing part file it asks from its length.
  Status 206 appends; 200 truncates the part file and writes from the start; 416 deletes the part
  file and starts once more from zero; any other status is `Http { id, code }` and keeps the part
  file. A body that breaks off mid-way (an `Io` error while reading) is retried up to 3 more times,
  each time from the part file's current length. When the part file reaches `size_bytes` it is
  hashed: a match renames it to `<file>` (replacing an older file) and writes the verification
  record; a mismatch deletes it and returns `ChecksumMismatch`. A part file longer than `size_bytes`
  is deleted and the download starts again from zero. `HttpError::Offline` is `ModelError::Offline`.
  Progress: one `ProgressEvent` per 1 MiB written and at the end (stage `download`, done and total
  in bytes); the cancel token is checked between reads and leaves the part file for a later resume.
- The verification record `<dir>/<id>/verified.json` is `{"sha256","size_bytes","mtime_ns"}` of the
  file as last hashed and found equal to the registry. `installed` = the file exists;
  `verified` = the record exists, equals the registry's SHA-256 and size, and the file's current size
  and mtime equal the record's. Loading a model whose `verified` is false re-hashes it first: equal
  writes a fresh record; different is `Damaged`. Only `models/download.rs` writes files
  (`source_rules.rs`), so the record writer lives there.
- `keepers models list --json` never hashes. `keepers models verify --json` re-hashes every installed
  model, prints the document, prints the `Damaged` message on stderr for each mismatch and exits 3 if
  there was one, else 0. `keepers models download --json [--group …]` downloads every row of the
  group that is not verified, prints the document and exits 0; a `ModelError` prints the error
  document (`keepers.error/1`, codes `offline`, `checksum_mismatch`, `http`, `io`, `cancelled`) and
  exits 3 (5 for `cancelled`).

### Faces pipeline

- Availability, in this order: any `faces` model not installed → `ModelsMissing`; a `faces` model
  whose hash differs → `ModelDamaged { id }`; no runtime candidate loads → `RuntimeMissing`; else
  `Ready`. Only `Ready` runs anything; otherwise `faces_shoot` returns every frame unchecked with the
  reason (`models_missing`, `model_damaged`, `runtime_missing`) and stores nothing.
- YuNet input: the working image resized with `image::imageops::resize` (`FilterType::Triangle`) so
  its long edge is 640, respectively 320 (`ingest::fitted_size` rounding), placed top-left on a zero
  canvas whose sides are rounded up to a multiple of 32, as a `[1, 3, H, W]` f32 tensor named
  `input`, channels B, G, R, values 0..255 unscaled.
- YuNet output decoding, ported from OpenCV's `FaceDetectorYN` (Apache-2.0, attribution in
  `THIRD_PARTY.md`): outputs `cls_s`, `obj_s`, `bbox_s`, `kps_s` for strides s = 8, 16, 32, each
  `[1, A, k]` with A = (H/s)·(W/s) anchors in row-major order. For anchor (r, c):
  `score = sqrt(clamp(cls, 0, 1) · clamp(obj, 0, 1))`; `cx = (c + bbox[0])·s`, `cy = (r + bbox[1])·s`,
  `w = exp(bbox[2])·s`, `h = exp(bbox[3])·s`, box `(cx − w/2, cy − h/2, w, h)`; keypoint k (k = 0
  right eye, 1 left eye, 2 nose, 3 and 4 mouth corners) `((kps[2k] + c)·s, (kps[2k+1] + r)·s)`.
  Everything is divided by the resize factor to give working-image pixels.
- Candidates with score ≥ 0.8 from both scales go into one list, sorted by score descending (ties:
  x, then y, ascending); greedy NMS drops a box whose IoU with a kept box is above 0.3; the first 50
  kept boxes are the faces. They are numbered `n` = 0, 1, … in order of box centre x, then centre y.
  Boxes are normalised by the working image's width and height (equal to the oriented preview's
  proportions), each value clamped to 0..1.
- Crops: the box and eye keypoints are scaled to oriented-preview pixels; `side = 1.5 · max(w, h)`,
  centre = box centre, `angle = atan2(left_eye.y − right_eye.y, left_eye.x − right_eye.x)`. Crop pixel
  (u, v) of a size × size crop samples the preview at `centre + R(angle) · ((u + 0.5)/size − 0.5,
  (v + 0.5)/size − 0.5) · side − (0.5, 0.5)` bilinearly, each channel rounded to 8 bits; a sample
  whose four neighbours are not all inside the preview is black. Turning the crop by the eye line
  follows MediaPipe's own region of interest; without it tilted faces gave unreliable eyelids at
  planning. The preview is decoded once per frame (`ingest::read_preview_bytes` and the oriented
  decode module 02 uses) and dropped after the frame.
- Landmarks: the 256 × 256 crop as a `[1, 256, 256, 3]` f32 tensor (input `input_12`), R, G, B,
  value / 255. Output `Identity` `[1, 1, 1, 1434]` holds 478 points as (x, y, z) in crop pixels;
  only x and y are used. Outputs `Identity_1` and `Identity_2` are ignored.
- `ear_left` uses the left-eye indices (the subject's left eye, 362 …), `ear_right` the right-eye
  ones (33 …); values are reported for `open`, `closed` and `uncertain` faces and are null for
  `too_small`. A face whose landmarks cannot be computed is `uncertain` with null ratios.
- `faces@1` value: `checked` true; `count` all faces; `judged` faces whose eyes are `open` or
  `closed`; `closed`, `uncertain`, `too_small` their counts; `max_face_sharpness` the largest
  sharpness or null. `faces` rows: `version` 1, box as normalised, the face's values. A frame with a
  stored `faces@1` row of version 1 is not recomputed. Frames are processed in parallel like module
  02 (rayon pool of `--threads`, results in frame order); every session runs one thread, so results do
  not depend on the thread count.
- Summary text: count 0 → "no faces"; otherwise "{count} face" or "{count} faces", then
  ", {closed} with eyes closed". Unchecked frames: "faces not checked".

### `keepers.faces/1`

```json
{"schema":"keepers.faces/1","shoot_id":"…","checked":true,"reason":null,
 "frames":[{"index":0,"frame_id":"…","checked":true,"reason":null,"count":1,"judged":1,"closed":0,
   "uncertain":0,"too_small":0,"summary":"1 face, 0 with eyes closed",
   "faces":[{"n":0,"box":[0.41,0.18,0.14,0.2],"det_score":0.93,"sharpness":0.0312,
     "ear_left":0.29,"ear_right":0.28,"eyes":"open"}]}],
 "errors":[],"summary":{"frames":1,"checked":1,"recomputed":1}}
```

Top-level `checked`/`reason` repeat the availability (`reason` null when `Ready`). An unchecked frame
has `count`, `judged`, `closed`, `uncertain`, `too_small` null, `summary` "faces not checked" and
`faces` []. `errors` lists the scan's errors and `preview_decode_failed` frames, as `keepers.scores/1`
does; `summary.checked` counts frames checked, `recomputed` those computed by this run.

### Other decisions

- The landmark model is the MediaPipe Face Mesh V2 graph (478 points, 256 × 256 input) converted to
  ONNX and published under Apache-2.0 with a numerical-parity check against MediaPipe; it replaces the
  192 × 192 Face Mesh V1 the first draft assumed, so the crop is 256 × 256. No maintainer decision is
  needed: the conversion is permissively licensed.
- Thresholds 0.18 and 0.25 are the starting values and are kept; any change is justified here with
  the CC0 results.

Decided during implementation:

- **Interfaces as built.** `faces_shoot(cache: &mut ShootCache, models, progress, cancel)` keeps
  the signature above and uses one worker per logical CPU; `faces_shoot_with(cache: &ShootCache,
  models, &FacesOptions { threads }, progress, cancel)` takes the `--threads` count (the numbers do
  not depend on it). `faces_document(scan: &ScanResult, summary: &FacesSummary)` builds the
  document from the scan (shoot id, file errors) and the summary, whose `frames` are read back
  from the cache, so a first and a cached run print the same values. `FacesSummary` is
  `{availability, frames: Vec<FrameFaces>, errors: Vec<FrameFacesError>, checked, recomputed,
  cancelled}`, with `FacesSummary::empty(availability)` for a folder without frames. Added:
  `Models::yunet()`, `registry()`, `dir()`; `FacesAvailability::reason()` and `message()`;
  `ModelError::code()`; `ModelsDocument`; `Registry::runtime(platform)`; `ingest::fitted_size` is
  public; `score::lap_var` measures a crop. `detect_faces` returns no faces when a run fails;
  `analyse_image` reports that as `FacesError::Model`. `FacesError` is `Cache`, `Unavailable` (only
  from `analyse_image` while the checks are off) or `Model`.
- **Unchecked frames.** Besides the three availability reasons, a frame whose preview does not
  decode is `checked: false` with reason `preview_decode_failed` (and listed in `errors`). In a
  cancelled run's `FacesSummary`, the frames it did not reach are `checked: false` with reason
  `cancelled`; the CLI prints the `cancelled` error document instead of the summary.
- **Runtime loading.** Every candidate that exists is tried in order and the first that loads
  wins. ONNX Runtime can be loaded once per process, so a candidate other than the library
  already loaded counts as not loading (paths compared in absolute form). ONNX Runtime's
  telemetry is off and its own log is discarded: its lines can name files, and stderr belongs to
  the command. Each model keeps a pool of sessions, one per frame running at once, each with one
  intra-op and one inter-op thread; the availability check opens one of each, so a verified file
  that does not load is `ModelDamaged`. A `faces` group without a detection or a landmark row is
  `ModelsMissing`.
- **Registry.** `Registry::parse` requires plain ids and file names (no path separator, no
  leading dot, no control character), unique ids and 64 hex digits per checksum (kept in
  lowercase); a row's group cannot be `all`; `input`, `licence` and `source` may be left out. It
  does not require https, so a registry built in a test can point at localhost; every built-in
  URL is https (tested).
- **Downloads.** A 206 to a request without `Range` counts as a 200. Bytes beyond `size_bytes` are
  never written: such a body starts once more from zero, and a second one is `ChecksumMismatch`. A
  body that ends early without an error counts as broken and is retried like one. A 416 restarts
  from zero once; a second is `Http`. Progress is `progress` events only (stage `download`), the
  closing one left out when the last MiB event already reported the full size. The verification
  record is written best effort: a folder that cannot hold it still holds good models, hashed
  again next time. `verify` of a file of another size is `Damaged` without hashing, removes an
  old record, and is `Io` for a missing file. `keepers models download` hashes an installed but
  unverified file first and keeps it when it matches (a file copied by hand or by
  `fetch-models.sh`); a damaged one is downloaded again. `ModelError::Io` reads "The models folder
  could not be read or written: {e}"; `Damaged` has code `model_damaged` (exit 3).
- **CLI.** The models folder is `KEEPERS_MODELS_DIR`, else `<data>/models` from `--data-dir`,
  `KEEPERS_DATA_DIR` or the platform folder; every `models` subcommand takes `--data-dir`, and
  `download` takes `--progress jsonl`. `download` shows each model's size before fetching it, as
  one stderr line `Downloading {id} ({size} MB).` (megabytes with one decimal, as `list` shows
  them); a model that needs no fetch gets no line. Without `--json`: `models` prints one line per model
  (`yunet-2026may: face detection, group faces, 0.2 MB, MIT; not installed.`), `faces` prints
  `C of F frames checked for faces, R recomputed; E errors.` The Scope 11 line goes to stderr once,
  after the run, with or without `--json`. Errors of `faces`: Ctrl-C exits 5 with "Face and eye
  checks were cancelled."; a cache that cannot be read or written exits 1 with code `io` ("Face
  checks could not read or write Keepers' data: …"); a verified model that fails to run exits 10
  with code `model_failed`.
- **Detection.** The working image is made from the frame's decoded preview exactly as module 02
  makes it, so the preview is decoded once. The resize factors are taken per axis (scaled width
  over working width, and likewise for height), the exact inverse of the resize; they differ only
  by the rounding of the short edge. Boxes and eye points go from working to preview pixels per
  axis too. Faces are numbered after NMS by box centre x, then centre y, in working pixels.
- **Crop rotation.** `R(a)` is `[[cos a, −sin a], [sin a, cos a]]` in image coordinates (y down), so
  the crop's x axis runs from the right eye to the left eye and the face comes out upright. For a
  face whose left eye is straight below its right eye the head's top points to +x, so the upright
  crop of a preview rising left to right falls from top to bottom (acceptance test 4). Checked on a CC0
  photo turned 30° each way: the eye line inside the crop keeps only the part of the turn YuNet's
  eye points missed (they report about half of it), where the opposite direction would add the
  two. Because YuNet's eye points under-report a tilt, a strongly tilted face is only partly
  levelled.
- **Numbers.** `atan2`, `sin`, `cos` and `exp` come from `libm`, and distances use `sqrt` rather
  than `hypot`, so values agree across platforms. Face sharpness is module 02's `lap_var` with luma
  in 0..1, so a face measures around 0.01 to 0.05. A
  face whose landmarks cannot be computed keeps its sharpness. A ratio that is not finite (an eye
  of zero width) is null and makes the face `uncertain`.
- **Cache.** The `faces@1` value is a `scores` row (scorer `faces`, version 1) written in the
  same transaction as the frame's `faces` rows. A rescan deletes a frame's face rows together with
  its score rows when its preview moves, its orientation changes, or it leaves the folder.
- **CI and the fetch script.** The `models` job gives `KEEPERS_MODELS_DIR` as
  `${{ github.workspace }}/models` (test processes run in their crate's folder), keys its cache by
  the runner's OS as well as the registry (the runtime library differs per OS), and generates the
  fixtures before the tests (the goldens use `gen/basic`). Besides the three commands above it runs
  the CLI's own faces tests (`cargo test -p keepers-cli --bin keepers commands::faces`, where a
  cancelled faces stage is checked) and `originals_untouched` with the models installed. The registry has no checksum for the
  library inside a wheel, so `fetch-models.sh` writes `<file>.sha256` beside it with the wheel's
  checksum and keeps a library whose record matches; a platform without a runtime row (macOS
  until module 11) gets a message, not a failure.

## Acceptance tests

Golden cases in `tests/cases/03-faces-and-eyes/`; code tests in
`crates/keepers-core/tests/03_faces_and_eyes.rs` and `crates/keepers-cli/tests/03_faces_and_eyes_cli.rs`.
References: Soukupová and Čech 2016 for EAR, the IoU and NMS definitions, `tests/fixtures/cc0/labels.toml`
written before any code ran, SHA-256 (FIPS 180-4), and constructions stated in each test.

1. EAR unit test: eye points p1 (0,0), p4 (10,0), p2 (3,1.5), p6 (3,−1.5), p3 (7,1.5), p5 (7,−1.5) give
   EAR = (3 + 3) / 20 = 0.30 → open; heights 1.0 and 1.0 give 0.10 → closed; heights 2.2 and 2.2 give
   0.22 → uncertain; built into 478-point landmark sets, `eye_state` gives the face states of Scope 8.
2. Turned head: right-eye width 10 and left-eye width 4 give `uncertain` whatever the EARs.
3. NMS unit test: boxes (0,0,10,10) score 0.9 and (1,1,10,10) score 0.8 (IoU 81/119 ≈ 0.68) keep the
   first only; (0,0,10,10) and (20,20,10,10) keep both; more than 50 separate boxes keep 50.
4. Crop geometry: a box (100, 100, 40, 40) with level eyes gives centre (120, 120), side 60, angle 0
   (the square 90..150); a box at the image corner keeps its side and the crop's corner pixel is black;
   on a preview whose value rises left to right, a level crop rises left to right and a crop whose
   left eye is straight below the right eye (angle 90°) falls from top to bottom, so the face comes
   out upright.
5. `too_small`: a 40 px box (square 60) is too small, a 44 px box (square 66) is not; a too-small face
   is reported with `eyes: "too_small"`, `ear_left` and `ear_right` null and sharpness null.
6. CC0 face counts (needs models and the runtime; skips otherwise): for each image labelled `clear`,
   `count` equals `faces`, and every labelled face centre lies inside a detected box.
7. CC0 eye states (needs models and the runtime): among labelled faces with `eyes` open or closed whose
   matched face is judged (`open` or `closed`), at least 90% match the label and at least 5 are judged;
   a face labelled closed is never reported `open`.
8. Face sharpness: `always-smile.jpg` blurred with Gaussian σ 3 in memory has lower face sharpness than
   the original for every detected face (needs models and the runtime).
9. Download from a localhost fake server (`tiny_http`): the right bytes install and verify (and write
   the record); wrong bytes give the `ChecksumMismatch` message and leave no file; a connection dropped
   at half resumes with `Range: bytes=<half>-` and completes; connection refused gives `Offline`; 404
   gives the `Http` message; a 200 answer to a Range request restarts the file from zero.
10. A copy of a model file with one byte flipped fails `verify` and `faces_availability` with the
    `Damaged` message (a registry built in the test; no real model needed).
11. No models installed: `keepers faces gen/basic --json` exits 0 with `checked: false`,
    `reason: "models_missing"` on every frame (golden case `faces-no-models`, with
    `KEEPERS_MODELS_DIR` pointing into `{tmp}`), and the stderr line of Scope 11 (CLI test).
12. Case `models-list`: `keepers models list --json` in an empty models folder lists every registry
    entry with `installed: false`; ids, tasks, groups, sizes and licences equal the registry rows above.
13. Schema test: the `faces` table has no BLOB column and no column named like `embedding` or `vector`;
    `user_version` is 3.
14. Summary text: counts (0,0), (1,0), (3,1) give "no faces", "1 face, 0 with eyes closed",
    "3 faces, 1 with eyes closed".
15. No test performs a real download: the HTTP client is injected and a test fails if a non-localhost
    host is requested.
16. `originals_untouched.rs` passes after `faces`.
17. Registry: the compiled-in registry parses, has the rows above, every `sha256` is 64 lowercase hex
    and every URL is https; `Registry::parse` refuses `schema = 2`.
18. Runtime missing: with the models present (a fake registry) and no runtime candidate,
    availability is `RuntimeMissing`; the CLI prints the `runtime_missing` line.

## Status

Done (2026-12-05)
