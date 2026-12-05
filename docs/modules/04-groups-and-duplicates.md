# 04: Groups and duplicates

## Goal

Bursts and near-duplicates are grouped so that only the best frame of each needs a look, and the
shoot is cut into scenes (ceremony, portraits, reception) so the keep target can apply per scene.
Grouping works without the optional similarity model, and says when it ran in that simpler mode.

## Depends on

02, and 03 for the model registry and downloader.

## Scope

1. `dhash@1`: the working image (module 02: oriented, long edge 1024, `Triangle`) turned to luma
   with the integer formula of ARCHITECTURE §6 (`score::luma_u8`), resized to 9 × 8 with
   `image::imageops::resize` and `FilterType::Triangle` (an input already 9 × 8 is used as it is);
   bit `i = 8y + x` for x in 0..8, y in 0..8, MSB first (bit `63 − i` of the `u64`), is 1 when
   `p(x, y) > p(x + 1, y)`. Stored in `hashes` with `version` 1, the `u64`'s bits as a signed INTEGER.
2. CLIP ViT-B/32 image embedding (512 dimensions, L2-normalised, f32 LE in `embeddings`) of the
   working image: resize so the shorter side is 224 and the longer `round(long × 224 / short)`
   (`f64::round`) with `FilterType::CatmullRom` (bicubic); centre-crop 224 × 224 at left
   `(w − 224) / 2` and top `(h − 224) / 2`, rounded down; tensor `pixel_values` `[1, 3, 224, 224]`
   f32, channels R, G, B, value `(v / 255 − mean) / std` computed in f64 with mean (0.48145466,
   0.4578275, 0.40821073) and std (0.26862954, 0.26130258, 0.27577711); output `image_embeds`
   `[1, 512]`, L2-normalised in f64 and stored as f32. Registry entry `clip-vit-b32` (the row
   reserved at 03), group `similarity`, optional.
3. Candidate pairs (i < j by frame index): adjacent frames (j = i + 1) that both have a capture time
   with `|capture_ms(j) − capture_ms(i)| ≤ burst_gap_s × 1000` (default 2.0 s); and any pair whose
   dHashes are both present with Hamming distance ≤ 12 and whose capture times are both present and
   differ by ≤ 300,000 ms, or are both absent.
4. Confirmation: in `grouping: "clip"` mode a candidate is confirmed when both frames have an
   embedding and their cosine is ≥ 0.88 / 0.92 / 0.95 for strictness loose / normal / strict; in
   `grouping: "hash_only"` mode when the Hamming distance is ≤ 14 / 10 / 6. The mode is `clip` only
   when the similarity model is ready (Design notes "Availability"), else `hash_only`.
5. Groups: connected components of confirmed pairs by union-find, processing pairs in (i, j) index
   order. A component larger than `max_group` (40) frames is cut, repeatedly, until every part has
   ≤ 40 frames: with its n members sorted by index, the cut falls after the member with the largest
   gap to the next one, where the gap is `capture_ms(next) − capture_ms(member)` when both have a
   time, larger than any time gap when only one has one, and 0 when neither has. Among equal largest
   gaps the cut takes the one nearest the middle: after member k (0-based) with the smallest
   `|2(k + 1) − n|`, the smaller k on a tie. A burst taken at an even rate (or without times) so
   splits in halves instead of shedding single frames: 45 frames 100 ms apart give 22 and 23.
6. Group ids `g0001`, `g0002`, … in order of each group's first member index; members listed by
   index. A single frame is never a group (`group: null`, `rank: null`). Members are ranked later by
   module 05; here `rank` is the member's position in its group by index (0 for the first).
7. Scenes: with frames in index order, a boundary between frames i and i + 1 when both have a
   capture time and the gap is > 60,000 ms; or, in `clip` mode, both have an embedding and their
   cosine is < 0.75; or frame i has a capture time and frame i + 1 has none. Frames without a capture
   time sort last (ARCHITECTURE §4), so they form the last scene. Ids `s001`, `s002`, ….
8. The grouping settings hash: the canonical JSON (keys sorted, no spaces, numbers as `serde_json`
   writes an `f64` or an integer) of `{"burst_gap_s","grouping","max_group","strictness"}`, hashed
   with SHA-256, first 16 hex digits. The defaults in hash-only mode,
   `{"burst_gap_s":2.0,"grouping":"hash_only","max_group":40,"strictness":"normal"}`, give
   `8d543f4ea86421a4`. Strictness and `burst_gap_s` are fields of CullSettings (module 05), so a
   change there changes this hash. Groups and scenes are recomputed on every run from the cached
   hashes and embeddings, and stored with this hash.
9. `keepers group <dir> --json [--strictness loose|normal|strict] [--gap <s>] [--data-dir D]
   [--threads N] [--progress jsonl]` printing `keepers.groups/1` (shape in Design notes).
10. When the similarity model is not ready, the run is `hash_only`, exits 0, and prints one line on
    stderr after the run: `ModelMissing`: "Grouping by similarity is limited: the similarity model is
    not installed. Download it with `keepers models download --group similarity` for better
    groups." `ModelDamaged`: "Grouping by similarity is limited: model {id} is damaged (checksum
    mismatch). Download it again with `keepers models download --group similarity`."
    `RuntimeMissing`: "Grouping by similarity is limited: the ONNX Runtime library was not found.
    Put it in the models folder or next to Keepers."
11. Fixture sets `bursts/` and `long-burst/` (Design notes "Fixtures").
12. The shoot cache gains `hashes`, `embeddings`, `groups`, `group_members` and `scenes` exactly as in
    ARCHITECTURE §4, at `PRAGMA user_version = 4`. A frame's hash and embedding are computed once and
    kept while its preview and orientation are unchanged; the scan's store deletes the hashes and
    embeddings of removed frames and of frames whose preview or orientation changed, and every
    `groups`, `group_members` and `scenes` row.

## Files

- `crates/keepers-core/src/group/{mod.rs,dhash.rs,clip.rs,candidates.rs,components.rs,scenes.rs}`
- `crates/keepers-core/src/cache/{groups.rs,mod.rs,schema.sql}`, `crates/keepers-core/src/models/session.rs`
  (the CLIP session and its availability), `crates/keepers-core/registry/models.toml` (the CLIP row)
- `crates/keepers-cli/src/commands/group.rs`, `crates/keepers-cli/src/main.rs`,
  `.github/workflows/ci.yml` (the `models` job fetches every group and runs this module's model tests)
- Tests: `crates/keepers-core/tests/04_groups_and_duplicates.rs`,
  `crates/keepers-cli/tests/04_groups_and_duplicates_cli.rs`, the group step of
  `crates/keepers-core/tests/originals_untouched.rs`, `tests/cases/04-groups-and-duplicates/`
- Fixtures: `crates/keepers-fixtures/src/{bursts.rs,long_burst.rs}` (registered in `lib.rs` and
  `main.rs`), `tests/fixtures/gen.sha256`

## Interfaces

```rust
pub const GROUPS_SCHEMA: &str = "keepers.groups/1";
pub const DHASH_VERSION: u32 = 1;
pub fn luma_image(rgb: &RgbImage) -> GrayImage;                 // score::luma_u8 per pixel
pub fn dhash(luma_working: &GrayImage) -> u64;
pub fn hamming(a: u64, b: u64) -> u32;                          // (a ^ b).count_ones()

pub const CLIP_INPUT: u32 = 224;
pub const CLIP_MEAN: [f64; 3]; pub const CLIP_STD: [f64; 3];
pub fn clip_resize(img: &RgbImage) -> RgbImage;                 // shorter side 224, CatmullRom
pub fn centre_crop(img: &RgbImage, size: u32) -> RgbImage;
pub fn clip_tensor(img: &RgbImage) -> Vec<f32>;                 // 224 × 224 in, 3·224·224 CHW out
pub fn l2_normalise(v: &mut [f32]);
pub fn cosine(a: &[f32], b: &[f32]) -> f64;                     // f64 dot product over |a|·|b|
pub struct Clip { /* a pool of ONNX sessions of the CLIP model */ }
pub fn embed(session: &Clip, working: &RgbImage) -> Result<[f32; 512], GroupError>;

pub enum Strictness { Loose, Normal, Strict }                   // serde: loose, normal, strict
pub enum GroupingMode { Clip, HashOnly }                        // serde: clip, hash_only
pub struct GroupSettings { pub strictness: Strictness, pub burst_gap_s: f64, pub max_group: usize }
impl Default for GroupSettings { /* Normal, 2.0, 40 */ }
pub fn settings_hash(settings: &GroupSettings, mode: GroupingMode) -> String;

/// One frame's signals, the slice position being the frame's index.
pub struct FrameSignals { pub capture_ms: Option<i64>, pub dhash: Option<u64>, pub embedding: Option<Vec<f32>> }
pub fn candidate_pairs(frames: &[FrameSignals], burst_gap_s: f64) -> Vec<(usize, usize)>; // sorted, unique
pub fn confirmed_pairs(frames: &[FrameSignals], settings: &GroupSettings, mode: GroupingMode) -> Vec<(usize, usize)>;
pub fn group_frames(frames: &[FrameSignals], settings: &GroupSettings, mode: GroupingMode) -> Vec<Group>;
pub fn scenes_of(frames: &[FrameSignals], mode: GroupingMode) -> Vec<Scene>;
pub struct Group { pub id: String, pub members: Vec<u32> }      // serde: {"id","members"}
pub struct Scene { pub id: String, pub first: u32, pub last: u32 } // serde: {"id","first","last"}

pub enum SimilarityAvailability { Ready, ModelMissing, ModelDamaged { id: String }, RuntimeMissing }
impl SimilarityAvailability { pub fn reason(&self) -> Option<&'static str>; pub fn message(&self) -> Option<String>; }
impl Models { pub fn similarity_availability(&self) -> SimilarityAvailability; pub fn clip(&self) -> Option<&Clip>; }

pub struct GroupOptions { pub threads: usize }                   // 0: one per logical CPU
pub fn group_shoot(cache: &mut ShootCache, settings: &GroupSettings, models: &Models,
    progress: &dyn Progress, cancel: &CancelToken) -> Result<GroupsResult, GroupError>;
pub fn group_shoot_with(cache: &ShootCache, settings: &GroupSettings, models: &Models,
    opts: &GroupOptions, progress: &dyn Progress, cancel: &CancelToken) -> Result<GroupsResult, GroupError>;
pub struct GroupsResult { pub mode: GroupingMode, pub availability: SimilarityAvailability,
    pub settings_hash: String, pub frames: Vec<FrameGroup>, pub groups: Vec<Group>,
    pub scenes: Vec<Scene>, pub singletons: u32, pub errors: Vec<FrameGroupError>,
    pub recomputed: u32, pub cancelled: bool }
pub struct FrameGroup { pub index: u32, pub frame_id: FrameId, pub group: Option<String>,
    pub rank: Option<u32>, pub scene: String }                   // serde: {"index","frame_id","group","rank","scene"}
pub enum GroupError { Cache(CacheError), Model(String) }
pub fn groups_document(scan: &ScanResult, result: &GroupsResult) -> serde_json::Value;
```

## Out of scope

- Choosing the best frame of a group (05); showing groups (06); grouping across shoots.
- A quantised CLIP export (Design notes "CLIP export").

## Design notes

### `keepers.groups/1`

```json
{"schema":"keepers.groups/1","shoot_id":"…","grouping":"hash_only","settings_hash":"8d543f4ea86421a4",
 "frames":[{"index":0,"frame_id":"…","group":"g0001","rank":0,"scene":"s001"}],
 "groups":[{"id":"g0001","members":[0,1,2,3,4]}],
 "scenes":[{"id":"s001","first":0,"last":16}],
 "singletons":4,
 "errors":[],
 "summary":{"frames":18,"recomputed":18}}
```

`singletons` counts frames in no group. `errors` merges the scan's file errors with the frames whose
preview did not decode (code `preview_decode_failed`, "{path}: the embedded preview could not be
decoded; not grouped by similarity."), by path bytewise, then code, as `keepers.faces/1` does. Such a
frame has no hash and no embedding, is never in a confirmed pair, and still gets a scene by its time.
`summary.recomputed` counts the frames whose hash (and, in `clip` mode, embedding) this run computed;
a second run over an unchanged folder gives 0 and the same groups.

### Availability

`Models::similarity_availability`, in this order: no `similarity` row with task `image_embedding`, or
its file is not installed → `ModelMissing` (reason `model_missing`); the file does not match its
checksum (hashed again when its size or mtime changed since the last verification, as 03 does) →
`ModelDamaged { id }` (`model_damaged`); no runtime candidate loads → `RuntimeMissing`
(`runtime_missing`); the session does not load → `ModelDamaged { id }`; else `Ready`. Only `Ready`
gives `clip` mode. The face models are not needed for grouping.

### Computing

- Stage `group`: one `Stage` event, one `Progress` event per frame, then `Done` (never sent by a
  cancelled run); the token is checked before each frame starts.
- A frame needs work when it has no `hashes` row of version 1, or, in `clip` mode, no `embeddings`
  row whose `model` is `<id>@<first 16 hex digits of the registry sha256>` and `dim` 512. Its preview
  is decoded once into the working image for both. Frames run in parallel (`--threads`, results in
  frame order); in `clip` mode at most two frames run at once, because each CLIP session holds the
  model's weights (about 350 MB). Every session has one intra-op and one inter-op thread, so values
  do not depend on the thread count.
- Results are written in one transaction after the frames ran: hashes, embeddings, then the groups
  (`best_frame_id` is the member of rank 0 until module 05 ranks them), members and scenes, all
  replaced. A cancelled run stores the hashes and embeddings it computed and no groups.
- Only a cache that cannot be read or written (`GroupError::Cache`, "Grouping could not read or
  write Keepers' data: {e}") or a verified model that fails to run (`GroupError::Model`, "The
  similarity model failed to run: {e}") stops the run. An embedding whose norm is 0 or not finite is
  a model failure.
- The settings hash is built from a sorted map, not from a struct (the core's `serde_json` keeps
  insertion order).

### CLI

- `keepers group` scans the folder as `keepers scan` does, then groups. The models folder and the
  runtime candidates are found as `keepers faces` finds them.
- `--strictness` takes `loose`, `normal` (default) or `strict`; `--gap` takes seconds as a number
  from 0 to 60 (default 2.0); anything else exits 1 with code `usage` and "--gap must be a number of
  seconds from 0 to 60, not '{value}'.".
- Without `--json` one line: `{G} groups, {S} singletons, {N} scenes; grouped by {clip similarity|
  hash only}.` with "1 group", "1 singleton", "1 scene" in the singular.
- The Scope 10 line goes to stderr once, after the run, with or without `--json`.
- Errors: Ctrl-C exits 5 with code `cancelled` and "Grouping was cancelled."; `GroupError::Cache`
  exits 1 with code `io`; `GroupError::Model` exits 10 with code `model_failed`; scan errors exit as
  `keepers scan` does.

### Fixtures

Both sets use 768 × 512 frames (smaller than the other sets so 68 frames generate and decode
quickly), the EXIF writer with DateTimeOriginal and a three-digit SubSecTimeOriginal, and file names
`IMG_0001.jpg` onward in capture order, so a frame's index is its position in time. A shifted copy is
a 768 × 512 window, moved by 0 to 4 px, of one scene drawn 8 px larger in each direction, plus seeded
noise of at most ±3 levels per channel; every scene is its own draw from the set's stream.

- `bursts/` (18 frames): burst A of 5 shifted copies of one scene, 0.2 s apart from 10:00:00.000;
  burst B of 3 from 10:00:10.000; burst C of 4 from 10:00:20.000; four distinct scenes 30 s apart
  from 10:00:50.000; a near-duplicate pair, two shifted copies of one scene at 10:03:00.000 and
  10:06:20.000 (200 s apart). Expected under the defaults in hash-only mode: groups {0–4}, {5–7},
  {8–11}, {16, 17}; singletons 12–15; scenes s001 = 0–16 and s002 = 17 (the only gap over 60 s is the
  pair's).
- `long-burst/` (50 frames): shifted copies of one scene, 0.1 s apart from 10:00:00.000 except a
  0.5 s gap between indices 24 and 25. Expected: one component of 50 cut at that gap into {0–24} and
  {25–49}; one scene.

Each `truth.toml` records the seed, size, every frame's index, file, frame id, size in bytes, capture
time, scene draw and shift, the shoot id, and the expected groups, singletons and scenes.

### CLIP export

The CLIP row reserved at 03 is kept: OpenAI CLIP ViT-B/32's vision tower with its projection,
exported to ONNX by Qdrant (MIT, pinned to revision `e0c24ed0`, fp32, 351,686,194 bytes), input
`pixel_values` with a dynamic batch and size, output `image_embeds`. A quantised export may replace it
if, on the generated bursts, every pairwise cosine stays within 0.01 of the fp32 export's.

Compared during implementation: the dynamically quantised vision tower published with
`Xenova/clip-vit-base-patch32` (`onnx/vision_model_quantized.onnx`, revision `6b7c5237`, MIT,
89,117,001 bytes, same input and output names), run through the same preprocessing on the 18 frames
of `bursts/`. Its pairwise cosines differ from the fp32 export's by up to 0.033, and a frame's two
embeddings agree only to cosine 0.955, so it fails the 0.01 rule and the fp32 export stays. It was
faster (about 100 ms a frame against 139 ms in a release build on one thread) and a quarter of the
size; module 08 may look at speed again.

Decided during implementation:

- **Interfaces as built.** Everything in Interfaces, in `keepers_core::group`; `SimilarityAvailability`
  lives in `models` and is re-exported from `group`. `group_shoot(&mut ShootCache, …)` uses one
  worker per logical CPU; `group_shoot_with(&ShootCache, …, &GroupOptions { threads }, …)` takes
  `--threads`. Added: `CLIP_DIM` (512), `HASH_CANDIDATE_BITS` (12), `HASH_CANDIDATE_WINDOW_MS`
  (300,000), `SCENE_GAP_MS` (60,000), `SCENE_MIN_COSINE` (0.75); `Strictness::as_str`, `min_cosine`,
  `max_hash_bits` (and `Default` = `Normal`); `GroupingMode::as_str` and `GroupingMode::of(&availability)`;
  `GroupsResult::empty(availability, &settings)` for a folder without frames; `FrameGroupError`
  `{index, frame_id, path, code, message}`. `Clip` is a pool of sessions of the model, opened by
  the availability check (so a verified file that does not load is `ModelDamaged`).
- **Settings hash.** The defaults in `clip` mode give `fd061ef9b1da864b`; `strict` in hash-only mode
  `ef895c1c08d0621c`. The CLI reads `-0` as 0 so the two never hash apart.
- **What a frame needs.** A stored embedding counts only with this model's key, `dim` 512 and a
  2,048-byte vector; anything else is computed again. A frame whose preview does not decode in
  this run has no hash and no embedding for its grouping, even if older rows exist. In `hash_only`
  mode stored embeddings are neither read nor removed. `recomputed` counts the frames this run
  decoded and computed something for.
- **Parallel frames.** In `clip` mode `--threads` 0 or above 2 runs two workers; the session pool
  holds one session from the availability check and opens a second only when two frames run at
  once.
- **Comparisons.** The burst and hash windows compare `|Δ|` in f64 with `burst_gap_s × 1000` and
  300,000; the scene rule uses `|Δ| > 60,000` (the same as the gap in index order). `cosine` gives 0
  for vectors of different lengths or a zero norm; `l2_normalise` leaves a zero or non-finite vector
  as it is (`embed` reports it as a model failure first).
- **Splitting.** A gap between a frame with a time and one without counts as larger than any time
  gap in either order (in index order only the timed frame comes first). A part of one frame left
  by a cut is a singleton. A `max_group` below 1 counts as 1. Equal largest gaps are cut nearest the
  middle (Scope 5): cutting the earliest of them, as the first draft of the rule said, made a burst
  shot at an even frame rate shed one frame per cut (45 frames 100 ms apart became five singletons
  and a group of 40).
- **Cancelled runs.** The result of a cancelled run has no frames, groups or scenes; the CLI prints
  the `cancelled` document instead. It writes no group, member or scene rows and leaves stored ones
  alone (every scan deletes them anyway).
- **CLI.** `--gap` is read as text with values starting with `-` allowed, so `-1`, `61`, `abc`,
  `NaN` and `inf` all get its one message; it is checked before the scan. A bad `--strictness` is
  the usual `usage` error. The Scope 10 line is printed after a run that completes, not after a
  cancelled or failed one. A folder without usable frames prints an empty document without opening
  a cache; its `grouping` still follows the availability.
- **Cache.** The scan's store deletes the hashes and embeddings of removed frames and of frames
  whose preview or orientation changed (like scores and faces), and every group, member and scene
  row, so stored groups always come from a grouping run after the latest scan.
- **CI.** The `models` job fetches every group (`--group all`) under a cache key starting
  `models-all-`, and also runs `cargo test -p keepers-core --lib group::`, whose unit test runs the
  installed CLIP model.

## Acceptance tests

Golden cases in `tests/cases/04-groups-and-duplicates/`; code tests in
`crates/keepers-core/tests/04_groups_and_duplicates.rs` and
`crates/keepers-cli/tests/04_groups_and_duplicates_cli.rs`; `originals_untouched.rs`. References:
Krawetz 2013 for dHash, Tarjan 1975 for union-find, SHA-256 (FIPS 180-4) for the settings hash, CLIP's
published preprocessing (Radford et al. 2021) and the fixtures' construction (`truth.toml`).

1. dHash unit test: a 9 × 8 image whose rows decrease left to right gives `0xFFFF_FFFF_FFFF_FFFF`; one
   whose rows increase gives 0; a hand-built pattern gives the value worked out in the test.
2. Hamming: `hamming(0b1011, 0b0001) = 2`; `hamming(u64::MAX, 0) = 64`.
3. Case `bursts` (hash-only mode, no models needed): groups exactly {A1–A5}, {B1–B3}, {C1–C4} and the
   near-duplicate pair, as listed in `truth.toml`; the 4 singletons have `group: null`; scenes,
   settings hash and identities as in `truth.toml` and Scope 8.
4. The same set with CLIP installed (skips otherwise) gives the same groups.
5. Distinct images are never merged: property test over seeds 1 to 20, 10 distinct base scenes 30 s
   apart per seed, gives 10 singletons and no groups.
6. Order invariance: shuffling the directory listing (injected lister, 10 random orders with a fixed
   seed) gives byte-identical `keepers.groups/1` output.
7. Case `long-burst`: 50 frames split into exactly two groups, indices 0–24 and 25–49.
8. Two shifted copies of one scene 0.5 s apart form a group; two distinct scenes 1 s apart (a time
   candidate that fails confirmation) do not; two shifted copies 250 s apart form a group through the
   hash candidate; the same copies 400 s apart do not (hash-only mode).
9. Strictness: on `bursts/` the number of confirmed pairs under strict ≤ normal ≤ loose (property of the
   thresholds), and the `settings_hash` differs between the three.
10. Scenes: frames 30 s apart stay in one scene; a 90 s gap starts `s002`; frames without a capture
    time form the last scene.
11. Without CLIP, the output has `grouping: "hash_only"` and stderr carries the Scope 10 line; a damaged
    model and a missing runtime give their own lines and reasons.
12. CLIP preprocessing unit test: a 448 × 300 image becomes 335 × 224 before the crop (shorter side 224,
    width `round(448 × 224 / 300)` = 335) and 224 × 224 after; a mid-grey pixel of 128 normalises to
    `(128/255 − mean) / std` per channel within 1e-6.
13. Embeddings are stored L2-normalised: every stored vector's norm is 1 within 1e-5 (skips without
    CLIP).
14. `originals_untouched.rs` passes after `group`.
15. Splitting: 45 frames 100 ms apart, all confirmed, give two groups of 22 and 23; 100 frames
    without a capture time give four groups of 25; a component mixing timed and untimed frames is cut
    between them first.
16. Settings hash: the defaults in hash-only mode give `8d543f4ea86421a4`; the hash changes with each
    field.
17. A second run over an unchanged folder recomputes nothing and prints the same document; a run
    with another strictness recomputes nothing and prints another settings hash.
18. A cancelled run stores no groups and the CLI exits 5 with the cancelled document; `--gap` out of
    range exits 1 with its message; the text summary line follows the CLI notes.

## Status

Done (2026-12-05)
