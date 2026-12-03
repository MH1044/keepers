# 02: Technical scores

## Goal

Every frame gets sharpness, motion, exposure and noise numbers that order frames the way a person
would, computed once, cached with the scorer's version, and printed by `keepers score`. Module 05
turns them into cull components.

## Depends on

01.

## Scope

1. Luma of the working image: `Y = (54R + 183G + 19B + 128) >> 8` on 8-bit sRGB, then `Y/255` as f64.
2. `sharpness@1`: `lap_var` = population variance of the 3 × 3 Laplacian `[0 1 0; 1 −4 1; 0 1 0]` over interior
   pixels; `tile_max` = the largest `lap_var` of an 8 × 8 tile grid (tile size `floor(W/8)` ×
   `floor(H/8)`, remainder dropped); `tenengrad` = mean of `Gx² + Gy²` with 3 × 3 Sobel kernels.
3. `motion@1`: structure tensor sums `Sxx = ΣGx²`, `Syy = ΣGy²`, `Sxy = ΣGxGy`; eigenvalues λ1 ≥ λ2;
   `anisotropy = λ1 / max(λ2, 1e-12)`; dominant gradient angle `θ = ½·atan2(2Sxy, Sxx − Syy)`;
   `angle_deg` = the blur direction `(θ + 90°) mod 180`, in degrees, using `libm`.
4. `exposure@1`: `mean_luma`; `clip_high_pct` = 100 × share of pixels with max(R,G,B) ≥ 250;
   `crush_low_pct` = 100 × share with Y ≤ 5; flags `overexposed` when `clip_high_pct > 5.0`,
   `underexposed` when `crush_low_pct > 20.0` or `mean_luma < 0.10`.
5. `noise@1`: Immerkær's estimate `σ = sqrt(π/2) · Σ|Y * N| / (6 (W−2)(H−2))` with
   `N = [1 −2 1; −2 4 −2; 1 −2 1]`, on luma in 0..255 units.
6. A scorer registry: each scorer has a name and version; results go to `scores` (ARCHITECTURE §4);
   a frame is recomputed only when a scorer's row is missing or has another version. The cache
   gains the `scores` table, so its `user_version` becomes 2. A rescan that removes a frame, or
   changes where its preview is (file, offset, length) or its orientation, deletes its score rows.
7. Parallel scoring with `rayon`; results are sorted by frame index before they are stored or printed.
8. `keepers score <dir> --json [--threads N] [--progress jsonl]` printing `keepers.scores/1`: per frame
   `{"index","frame_id","sharpness":{…},"motion":{…},"exposure":{…},"noise":{…}}`, plus `errors`
   and `summary {"frames","scored","recomputed"}`.
9. Frames whose preview cannot be decoded get no scores and an entry in `errors` with code
   `preview_decode_failed`: "{name}: the embedded preview could not be decoded; not scored."
10. Fixture sets `blur-ladder/`, `exposure/`, `motion/`, `dof/`.

## Files

- `crates/keepers-core/src/score/{mod.rs,working.rs,luma.rs,sharpness.rs,motion.rs,exposure.rs,noise.rs,registry.rs}`
- `crates/keepers-core/src/cache/{scores.rs,schema.sql,mod.rs}` (the `scores` table, `user_version` 2,
  score rows dropped by a rescan as Scope 6 says)
- `crates/keepers-cli/src/commands/score.rs`, `crates/keepers-cli/src/main.rs`
- Tests: `crates/keepers-core/tests/02_technical_scores.rs` with `tests/support/reference.rs`,
  `crates/keepers-core/tests/originals_untouched.rs`
  (adds `score` and the new sets), `tests/cases/02-technical-scores/`
- Fixtures: `crates/keepers-fixtures/src/{blur_ladder.rs,exposure_sets.rs,motion.rs,dof.rs}`, the
  crate's `lib.rs` and `main.rs`, `tests/fixtures/gen.sha256`

## Interfaces

```rust
pub trait Scorer: Sync { fn name(&self) -> &'static str; fn version(&self) -> u32;
    fn score(&self, luma: &LumaF64, rgb: &RgbImage) -> serde_json::Value; }
pub fn score_shoot(cache: &ShootCache, scorers: &[&dyn Scorer], opts: &ScoreOptions,
    progress: &dyn Progress, cancel: &CancelToken) -> Result<ScoreSummary, ScoreError>;
pub struct Sharpness { pub lap_var: f64, pub tile_max: f64, pub tenengrad: f64 }
pub struct Motion { pub anisotropy: f64, pub angle_deg: f64 }
pub struct Exposure { pub mean_luma: f64, pub clip_high_pct: f64, pub crush_low_pct: f64, pub flags: Vec<ExposureFlag> }
pub struct Noise { pub sigma: f64 }
```

Interfaces in detail (fixed at planning so the implementation and its tests agree). Everything is
public under `keepers_core::score`; the four value structs derive `Serialize`, `Deserialize`,
`Debug`, `Clone` and `PartialEq`, with fields in the order shown.

```rust
pub const SCORES_SCHEMA: &str = "keepers.scores/1";
pub struct LumaF64 { /* row-major, values Y/255 in 0..=1 */ }
impl LumaF64 {
    pub fn new(width: u32, height: u32, data: Vec<f64>) -> LumaF64; // panics unless len == w × h
    pub fn from_rgb(rgb: &RgbImage) -> LumaF64;                     // luma_u8 per pixel, then / 255
    pub fn width(&self) -> u32; pub fn height(&self) -> u32;
    pub fn get(&self, x: u32, y: u32) -> f64; pub fn data(&self) -> &[f64];
}
pub fn luma_u8(r: u8, g: u8, b: u8) -> u8;              // Scope 1, integer
pub fn laplacian_interior(luma: &LumaF64) -> Vec<f64>;  // (W−2)(H−2) responses, row-major
pub fn sharpness(luma: &LumaF64) -> Sharpness;
pub fn motion(luma: &LumaF64) -> Motion;
pub fn exposure(rgb: &RgbImage) -> Exposure;
pub fn noise(luma: &LumaF64) -> Noise;
pub enum ExposureFlag { Overexposed, Underexposed }     // serde snake_case

pub struct SharpnessScorer; pub struct MotionScorer;    // names "sharpness", "motion",
pub struct ExposureScorer; pub struct NoiseScorer;      // "exposure", "noise"; version 1 each
pub fn builtin_scorers() -> Vec<&'static dyn Scorer>;   // in that order

pub struct ScoreOptions { pub threads: usize }          // 0: one thread per logical CPU
pub enum ScoreErrorCode { PreviewDecodeFailed }         // serde snake_case
pub struct FrameScoreError { pub index: u32, pub frame_id: FrameId, pub path: String,
    pub code: ScoreErrorCode, pub message: String }
pub struct ScoreSummary { pub frames: u32, pub scored: u32, pub recomputed: u32,
    pub errors: Vec<FrameScoreError>, pub cancelled: bool }
pub enum ScoreError { Cache(CacheError) }               // Display: see Messages

pub struct FrameScores { pub index: u32, pub frame_id: FrameId,
    pub values: Vec<(String, serde_json::Value)> }      // serialises {"index","frame_id",<name>: value, …}
pub fn read_scores(cache: &ShootCache, scorers: &[&dyn Scorer]) -> Result<Vec<FrameScores>, ScoreError>;
pub struct DocumentError { pub path: String, pub code: String, pub message: String }
pub struct DocumentSummary { pub frames: u32, pub scored: u32, pub recomputed: u32 }
pub struct ScoresDocument { pub schema: &'static str, pub shoot_id: ShootId,
    pub frames: Vec<FrameScores>, pub errors: Vec<DocumentError>, pub summary: DocumentSummary }
pub fn scores_document(cache: &ShootCache, scorers: &[&dyn Scorer], summary: &ScoreSummary,
    scan_errors: &[FileError]) -> Result<ScoresDocument, ScoreError>;
```

Behaviour fixed at planning (both the code and its tests rely on these):

- **Coordinates and borders.** `x` is the column (0 at the left), `y` the row (0 at the top). Interior
  pixels are those with `1 ≤ x ≤ W−2` and `1 ≤ y ≤ H−2`; every kernel is applied at interior pixels
  only, so no border rule is needed. Sums run in row-major order. A sum over no values is 0; a mean
  or variance over no values is 0 (an image narrower or shorter than 3 pixels scores 0 everywhere).
- **Units.** `lap_var`, `tile_max`, `tenengrad` and the structure tensor use luma in 0..1 (`Y/255`).
  `noise` uses `255 × luma` (0..255). `mean_luma` is the mean of `Y/255` over all pixels.
  `crush_low_pct` counts pixels whose integer `Y` (Scope 1) is ≤ 5; `clip_high_pct` counts pixels
  whose largest 8-bit channel is ≥ 250. Both shares are over all pixels, times 100.
- **Laplacian.** `L(x,y) = p(x−1,y) + p(x+1,y) + p(x,y−1) + p(x,y+1) − 4p(x,y)`. `lap_var` is the
  population variance (divide by n) of `L` over interior pixels.
- **Tiles.** `tw = floor(W/8)`, `th = floor(H/8)`. Tile `(i, j)`, `0 ≤ i, j < 8`, covers columns
  `i·tw … (i+1)·tw − 1` and rows `j·th … (j+1)·th − 1`; its variance is the population variance of
  `L` at those of its pixels that are interior to the image. `tile_max` is the largest of the 64.
  When `tw` or `th` is 0, `tile_max = lap_var`.
- **Sobel.** `Gx = [p(x+1,y−1) + 2p(x+1,y) + p(x+1,y+1)] − [p(x−1,y−1) + 2p(x−1,y) + p(x−1,y+1)]`;
  `Gy` points **up**: `Gy = [p(x−1,y−1) + 2p(x,y−1) + p(x+1,y−1)] − [p(x−1,y+1) + 2p(x,y+1) + p(x+1,y+1)]`.
  Kernels are not normalised. `tenengrad` is the mean of `Gx² + Gy²` over interior pixels.
- **Motion.** `Sxx`, `Syy`, `Sxy` are sums over interior pixels of the same `Gx`, `Gy`.
  `λ1,2 = (Sxx + Syy)/2 ± sqrt(((Sxx − Syy)/2)² + Sxy²)`. Angles are measured counter-clockwise from
  the +x axis with y pointing up, so a 45° blur runs from bottom-left to top-right. `θ` comes from
  `libm::atan2`; `angle_deg = (θ·180/π + 90).rem_euclid(180)`, and a result equal to 180 is 0, so
  `0 ≤ angle_deg < 180`. A flat image has `anisotropy` 0 and `angle_deg` 90.
- **Exposure flags** are listed `overexposed` before `underexposed`; `flags` is `[]` when neither holds.
- **Noise.** `N` is symmetric, so convolution and correlation agree; the sum is over interior pixels
  of `|Σ N(k,l)·255·luma(x+k, y+l)|`.
- **Values.** Full `f64`, no rounding; every value is finite. The JSON object of a scorer has the
  fields of its struct, in order. Each scorer's JSON is stored as text in `scores.value`, and every
  document is built from the stored rows after the run, so a first run and a cached run print
  identical values.
- **What is recomputed.** For each frame, a scorer runs when the frame has no row for it or the row's
  `version` differs from the scorer's. A frame with nothing to recompute is not decoded. A frame with
  something to recompute is decoded once (`ingest::working_image`), turned into one `LumaF64`, and
  every scorer it needs reads those two buffers. Rows of scorers not in the list are left alone.
- **Counts.** `frames` = frames in the shoot's cache; `recomputed` = frames for which at least one
  scorer ran in this call and its row was stored; `scored` = frames that, after the call, have a
  current row for every scorer in the list. `read_scores` returns exactly the `scored` frames, by
  index, with `values` in the order of the list.
- **Errors.** Any `PreviewError` other than `Cache` makes that frame `preview_decode_failed`
  (`path` and `{name}` are the frame's primary file, relative, with `/`); `PreviewError::Cache` stops
  the run with `ScoreError::Cache`. A failed frame is tried again on the next run. `scores_document`
  merges the scan's file errors (`code` as in `keepers.scan/1`) and the frames' score errors into one
  list `[{"path","code","message"}]`, sorted by path bytewise, then code.
- **Threads.** `threads` builds a local `rayon` pool for the call (never the global one); if the pool
  cannot be built, frames are scored on the calling thread. Each frame is computed by one thread
  from start to end, so the numbers do not depend on the thread count.
- **Storage.** Results are written in one transaction after the parallel step, sorted by index,
  through `cache/` (the only place that opens SQLite). No connection is held while frames are being
  decoded. `schema.sql` adds the `scores` table exactly as ARCHITECTURE §4; `CACHE_USER_VERSION` is
  2. The scan's cache write deletes the score rows of each frame it removes and of each frame whose
  `preview_file_id`, `preview_offset`, `preview_length` or `orientation` changed.
- **Progress.** Stage `score`, `total` = frames in the shoot; one `progress` event per frame
  (cached, computed or failed), reported under one lock so `done` rises by one per event, then
  `done`. A cancelled run sends no `done` event.
- **Cancellation.** The token is checked before each frame starts; frames already computed are
  stored; `cancelled` is true. Nothing else is written.
- **CLI.** `keepers score <dir> [--json] [--threads N] [--progress jsonl] [--data-dir D]` scans the
  folder first exactly as `keepers scan` does (same data-folder rules, same error documents and exit
  codes, the scan's progress events before the score stage), then scores with `builtin_scorers()`.
  When the scan finds no usable frame, no cache is opened and the document has no frames. Top level
  `{"schema","shoot_id","frames","errors","summary"}`. Without `--json` it prints one line,
  `S of F frames scored, R recomputed; E errors.` (`1 frame`, `1 error` when the count is 1). Exit 0
  even with per-frame errors. `--threads` takes an integer ≥ 0. A cancelled score exits 5 with
  `cancelled`; `ScoreError::Cache` prints code `io` and exits 1.
- **Logs.** The score stage logs its start, end, frame count, recomputed count and error codes at
  `info`; never a path, a file name or a value.
- **Fixture library.** `keepers-fixtures` is a library and a binary; the library exposes the scene,
  blur and set modules, and `keepers-core` lists it as a dev-dependency, so code tests build scenes
  in memory with the generator's own code.

Messages (`{name}` as above):

| Code | Message |
|---|---|
| `preview_decode_failed` | "{name}: the embedded preview could not be decoded; not scored." |
| `cancelled` | "Scoring was cancelled." (exit 5) |
| `io` (`ScoreError::Cache`) | "Scoring could not read or write Keepers' data: {error}" (exit 1) |

Fixtures (integer maths and `libm`; JPEG quality 95; each set its own stream `set_seed(seed, "<set>")`
and a `truth.toml`):

| Set | Files | Construction |
|---|---|---|
| `blur-ladder/` | `IMG_0001.jpg` … `IMG_0006.jpg` | base scene 1536 × 1024 at Gaussian σ 0, 0.5, 1, 2, 4, 8 (the generator's `gaussian_blur`); EXIF as `basic/` with DateTimeOriginal one second apart, so index follows σ |
| `exposure/` | `ramp_ev_m2.jpg`, `ramp_ev_m1.jpg`, `ramp_ev_0.jpg`, `ramp_ev_p1.jpg`, `ramp_ev_p2.jpg`; `patch_clip10.jpg`, `patch_crush25.jpg` | ramps: grey 1024 × 128, column value `floor(255x/1023)`, shifted by the generator's `exposure_shift`; patches: grey 128 at 1024 × 640 with the top-left 256 × 256 at 255 (10.0%), or the top-left 512 × 320 at 0 (25.0%) |
| `motion/` | `motion_base.jpg`, `motion_000.jpg`, `motion_045.jpg`, `motion_090.jpg` | base scene 1536 × 1024; each channel the integer mean `(sum + 7) / 15` of the 15 pixels at `(x + t·dx, y + t·dy)`, `t = −7…7`, coordinates clamped, with `(dx, dy)` = `(1, 0)` for 0°, `(1, −1)` for 45° and `(0, 1)` for 90° (rows grow downwards) |
| `dof/` | `dof_sharp.jpg`, `dof_centre.jpg` | a checkerboard of 8 × 8-pixel squares in greys 64 and 192 at 1536 × 1024 (uniform texture, so every tile is alike); `dof_centre` is that board σ 4 blurred except the rectangle `568 ≤ x < 968`, `376 ≤ y < 644`, which in the 1024 × 683 working image covers tiles 3 and 4 in both directions (columns 384–639, rows 255–424) with a margin |

## Out of scope

- Face-region sharpness (03); turning values into cull components or thresholds for rejection (05);
  GPU paths (08).

## Design notes

- The working image is decoded once per frame and every scorer reads the same buffer.
- Cross-platform tolerance is 1e-4 relative instead of the earlier plan's 1e-6: SIMD JPEG decoding
  paths may differ by one level in a few pixels between machines. Runs on one machine are exact.

Decided during implementation:

- **Field order and exact values through the cache.** The core enables serde_json's
  `preserve_order` and `float_roundtrip` features. Without the first, a `serde_json::Value` object
  sorts its keys, so a scorer's JSON could not keep its struct's field order through `Scorer::score`,
  the `scores.value` text and the printed document; without the second, a stored score could read
  back one unit in the last place away from the computed one. The only crates this adds are
  `indexmap` (MIT OR Apache-2.0) and its `foldhash` (Zlib), both already in the lockfile.
- **Reads before, one write after.** `score_shoot` reads every frame (index, id, primary path) and
  the version of every score row in one connection and closes it before the parallel step. Each
  frame that needs work is decoded with `ingest::working_image`, which opens and closes its own
  short read-only query for the preview's location. The new rows are written afterwards in one
  transaction.
- **Sums and variances.** Population variances take two passes (the mean, then the squared
  deviations), each in row-major order. `mean_luma` sums the integer `Y` and divides by 255 and by
  the pixel count once; the two percentages are integer counts divided once. The noise mask is
  applied row by row, left to right, to `255 × luma`.
- **Edge cases.** A tile with no pixel interior to the image (possible when `floor(W/8)` is 1) has
  variance 0. Exposure is computed over every pixel, so only an image with no pixels at all has 0
  for its three numbers, and its mean of 0 then flags it `underexposed`; a decoded preview always
  has pixels. An `angle_deg` that rounds up to 180 is written as 0.
- **Threads.** `threads: 0` means `std::thread::available_parallelism()` (1 if unknown); rayon's
  own environment variable is not consulted. A new pool is built for each call and dropped after it.
- **Progress and cancellation.** A frame's event is sent when it finishes (at once for a frame with
  nothing to recompute), so events come in completion order while `done` counts up by one. The run
  is `cancelled` when the token is set at the end of the parallel step, so a Ctrl-C that arrives
  after the last frame has started still exits 5, with every computed row stored. `scored` counts a
  frame that was complete before the call even when cancellation skipped it.
- **Errors that stop the run.** After a frame meets `PreviewError::Cache`, no new frame starts,
  nothing is stored, and the error of the lowest index is returned. A stored score whose text is not
  valid JSON (possible only by editing the cache) makes `read_scores` fail with `ScoreError::Cache`,
  so the printed frames can never disagree with `scored`.
- **Rescan.** The scan's store compares each frame's stored `preview_file_id`, `preview_offset`,
  `preview_length` and `orientation` with the new ones (`IS NOT`) before updating the row and
  deletes the frame's score rows on any difference; after removed frames are deleted, every score
  row whose frame no longer exists is deleted too.
- **CLI.** When the scan finds no usable frame, no score stage is reported. `--threads` is also
  given to the scan's options, which still scan on one thread. A Ctrl-C during the scan prints the
  scan's own `cancelled` document ("The scan was cancelled."). The log file covers both stages.
  In the summary line, `frame` or `frames` follows the frame count `F`, and `error` or `errors`
  the error count `E`.
- **Conversions.** `DocumentError` implements `From<&FileError>` and `From<&FrameScoreError>`; the
  CLI builds the document of a folder without frames with the first. `FrameScores` and
  `ScoresDocument` are serialised only (`schema` is a `&'static str`).
- **Logs.** The `score` stage logs `stage start` with the frame count, `frames not scored` with the
  error code and count, `cancelled` or `stopped` (code `io`) when that happens, and `stage end` with
  the counts and the elapsed milliseconds from the injected clock.

Decided in testing (from the reference transcription and the fixtures' construction):

- **Acceptance 1 and 8 as first written did not hold.** From σ 4 to σ 8 the in-memory scene's
  `lap_var` sits at the 8-bit rounding floor (about 2.2e-5), where it rose by up to 2.5% for seeds
  10, 11, 16 and 18 and `tile_max` by 0.7% for seed 10; `tenengrad` falls throughout. The base
  scene's rectangles have only horizontal and vertical edges, which a 45° blur softens alike, so
  the reference anisotropy ratios over the base are 2.5 at 0°, 1.29 at 45° and 1.60 at 90°. The
  base itself already leans one way (its own `angle_deg` is 177°, a mostly vertical gradient),
  which is why the 90° blur gains less than the 0° one. The angles are within the ±10° bound at
  all three (45° reads 37.3°). The bullets now say what holds.
- **Pixel shares compare absolutely in the goldens.** `clip_high_pct` and `crush_low_pct` are
  counts of pixels, and the generated frames hold a few working-image pixels one level from the
  thresholds, so a share of exactly 0 on one machine can be a few pixels on another; 0.01
  percentage points is 70 pixels of a 1024 × 683 working image.
- **`tile_max ≥ lap_var` is a property of the generated frames, not of the definition**: the
  whole-frame variance also counts how far the tiles' means differ and the border rows and columns
  in no tile. On the generated sets the thinnest margins are `ramp_ev_0` (1.004 ×) and `dof_sharp`
  (1.05 ×).

## Acceptance tests

Golden cases in `tests/cases/02-technical-scores/`; code tests in
`crates/keepers-core/tests/02_technical_scores.rs`. References: Pech-Pacheco et al. 2000, Krotkov
1987, Bigün and Granlund 1987, Immerkær 1996, IEC 61966-2-1 for the sRGB transfer function, and
each fixture's construction.

1. Blur ladder: for the base scene at σ 0, 0.5, 1, 2, 4, 8, `tenengrad` is strictly decreasing, and
   `lap_var` and `tile_max` are strictly decreasing from σ 0 to σ 4 and at most 5% above their σ 4
   value at σ 8. Property test over seeds 1 to 20 of the in-memory scene generator (no JPEG), at
   768 × 512. On the generated `blur-ladder/` set all three are strictly decreasing over the six frames.
2. `tile_max ≥ lap_var` for every frame of every generated set (property).
3. `dof/`: `lap_var(dof) ≤ 0.1 × lap_var(sharp base)` and `tile_max(dof) ≥ 0.5 × tile_max(sharp base)`,
   from the construction (a sharp region covering at least 2 × 2 whole tiles in a σ 4 surround).
4. Exposure ramp: for EV shifts −2, −1, 0, +1, +2, `clip_high_pct` and `crush_low_pct` equal the values
   the test computes analytically from the ramp and the sRGB formula, within ±1.5 percentage points:
   it counts the columns whose code c, shifted in linear light (`sRGB(min(1, lin(c)·2^EV))`), lands at
   or above 250 or at or below 5 (for a grey pixel Y equals c exactly, since 54 + 183 + 19 = 256).
5. Flags: the flat-patch image with 10% of its area at 255 has `clip_high_pct` 10.0 ± 0.5 and is flagged
   overexposed; one with 25% of its area at 0 is flagged underexposed; the 0 EV ramp has neither flag.
6. `mean_luma` is strictly increasing over the EV shifts.
7. Noise (in-memory, not JPEG): flat grey 128 plus seeded Gaussian noise of σ 2, 5 and 10, rounded and
   clamped, gives `sigma` within ±15% of the true σ; a noise-free flat image gives `sigma < 0.1`.
8. Motion: blur of length 15 at 0° gives `angle_deg` within ±10° of 0 (mod 180), at 90° within ±10° of
   90, at 45° within ±10° of 45; `anisotropy` of the 0° frame is at least 2 × that of the base, and
   that of the 45° and 90° frames is above the base's.
9. Determinism: two `score` runs, each with a fresh data folder, print byte-identical documents; a
   second run on the same data folder prints the same document except `summary.recomputed`; 1 and 8
   threads give identical documents; enumeration order shuffled by the injected lister gives an
   identical `scores_document`.
10. Case `blur-ladder` golden: the JSON matches with `rel = 1e-4` on every float except
    `clip_high_pct` and `crush_low_pct`, which match within 0.01 percentage points; passes on both runners.
    Its numbers come from a reference in `crates/keepers-core/tests/support/reference.rs`, a direct
    transcription of Scope 1 to 5 sharing no code with `score/`, applied to `ingest::working_image`
    of each frame; a code test checks every number of `expected.json` against that reference within
    1e-9 relative, so the file can only change with the reference (`WRITE_REFERENCE=1` rewrites it
    from the reference).
11. Caching: a second `score` run reports `recomputed: 0`; bumping a test scorer's version to 2
    recomputes that scorer only (the built-in scorers are not called).
12. A frame whose preview bytes are replaced by random data (in a temp copy, after the scan) gives
    `preview_decode_failed` with the message above; other frames are scored.
13. Luma unit test: (255, 255, 255) → 255, (0, 0, 0) → 0, (255, 0, 0) → 54, (0, 255, 0) → 182, (0, 0, 255) → 19.
14. Laplacian unit test: a 5 × 5 image with one centre pixel of 1.0 and zeros elsewhere gives interior
    responses −4 at the centre, 1 at its four neighbours and 0 at the four interior corners; `lap_var`
    (population variance over the 9 interior pixels, mean 0) is 20/9 within 1e-12.
15. `originals_untouched.rs` still passes after `score`, with the new sets included.
16. Invalidation: `pairs/` copied without `img_0003.jpg`, scanned and scored; the file put back,
    scanned and scored again: `recomputed` is 1 (the `IMG_0003.CR2` frame, whose preview moved to the
    companion JPEG) and every other frame keeps its rows.
17. A token cancelled before `score_shoot` gives `cancelled: true`, `recomputed: 0` and no rows; a
    cache database replaced by a folder gives `ScoreError::Cache` with the message above.
18. The cache's `user_version` is 2 and a version-1 cache is rebuilt (module 01's acceptance 20 with
    the new number).

## Status

Done (2026-12-03)
