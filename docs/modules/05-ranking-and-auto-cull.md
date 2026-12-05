# 05: Ranking and automatic cull

## Goal

A photographer gets an automatic first cull they can steer with a few plain settings and understand
from a reason on every decision; their own decisions always win, are journaled append-only, survive
cache deletion and can be undone. `keepers analyse <dir>` runs the whole pipeline in one command.

## Depends on

03, 04.

## Scope

1. Components in [0, 1]: `focus = min(1, tile_max / max(P90(tile_max), 1e-9))` with P90 by nearest
   rank over the shoot's scored frames; `face_focus = min(1, max_face_sharpness / max(P90, 1e-9))`
   with P90 over the frames that have `judged ≥ 1` and a `max_face_sharpness` (`null` for any other
   frame); `exposure = clamp(1 − clip_high_pct/10 − crush_low_pct/40 − max(0, |mean_luma − 0.45| −
   0.25), 0, 1)`; with `open = judged − closed` and `assessed = judged + uncertain` from `faces@1`
   (where `judged` counts faces whose eyes are open or closed), `eyes = 1` when the faces were not
   checked or `assessed = 0`, else `(open + 0.5 × uncertain) / assessed`.
2. `composite = 0.5 × focus + 0.2 × exposure + 0.3 × eyes`.
3. Rules, all firing ones listed: with `T` = 0.25 / 0.40 / 0.55 and `M` = 0.45 / 0.60 / 0.75 for
   focus lenient / normal / strict, `motion_blur` when `anisotropy ≥ 3.0` and `focus < M`; otherwise
   `out_of_focus` when `focus < T`; `subject_out_of_focus` when `face_focus` is not null,
   `face_focus < T` and `focus ≥ T`; `eyes_closed` when `reject_closed_eyes` and `closed ≥ 1`, except
   in a group where every member has `closed ≥ 1`; `overexposed` / `underexposed` when
   `reject_exposure` and `exposure@1` has that flag. A frame with a rule reason is rejected.
4. Group rule (`one_per_group`): among members not rejected by a rule, the highest composite (lowest
   index on a tie) is the best and gets `best_in_group`; the others get `not_best_in_group` and are
   rejected, with `better_by` = the component with the largest positive weighted lead of the best
   (`0.5 × Δfocus`, `0.3 × Δeyes`, `0.2 × Δexposure`; ties focus > eyes > exposure), or `order` when
   no lead is positive. A group whose members are all rejected by rules has no best.
5. Keep target. Candidates are the frames not rejected by step 3 or 4. `mode: "keep_percent"`: per
   scene (or the whole shoot with `per: "shoot"`), `K = max(1, round_half_up(keep_percent × n / 100))`
   computed in integers as `(keep_percent × n + 50) / 100`, with n every frame of the scene
   (`last − first + 1`) or of the shoot; the scope's candidates sorted by composite descending, then
   index ascending: the first K are picks (`top_percent`), the rest `none` (`below_keep_target`).
   `mode: "threshold"`: candidates with `composite ≥ min_composite` are picks (`above_threshold`),
   the rest `none` (`below_threshold`).
6. Reasons: every automatic decision has at least one, with the exact codes and texts below, in this
   order: rule reasons in table order, then the group reason, then the keep-target reason. A frame
   rejected by a rule carries its rule reasons only.
7. CullSettings (ARCHITECTURE §4) with defaults `mode "keep_percent"`, `keep_percent 30`,
   `min_composite 0.6`, `per "scene"`, `one_per_group true`, `reject_closed_eyes true`, `focus
   "normal"`, `reject_exposure false`, `strictness "normal"`, `burst_gap_s 2.0`, `style false`;
   validation messages below; `settings_hash` (the defaults give `689dbfbc94876b60`).
8. The decision journal (format, events and replay rules in ARCHITECTURE §4 and Design notes):
   append with `fsync`, torn-line tolerance, undo, redo, reset, `accept_auto`, `cull_settings`; the
   effective decision; a read-only shoot for a newer format, never appended to (the scan records no
   `frames_added` in it either).
9. The `cull` table (cache `user_version` 5); `keepers cull <dir>` and `keepers analyse <dir>` (both
   run scan, score, faces when the face models are installed, group and cull, each stage reusing its
   cache, and print `keepers.cull/1`) with `--keep <1–100> --per scene|shoot --focus
   lenient|normal|strict --strictness loose|normal|strict --reject-closed-eyes|--no-reject-closed-eyes
   --reject-exposure|--no-reject-exposure --one-per-group|--no-one-per-group --mode
   keep-percent|threshold --min <0–1> --data-dir D --threads N --progress jsonl --json`. Settings: the
   journal's last `cull_settings`, else `settings.json` `cull_defaults`, else the defaults, with each
   given flag overriding its field; `cull` and `analyse` journal the settings used as `cull_settings`
   when they differ from the last recorded ones (or none is recorded).
10. `keepers decide <dir> (--frame <index|frame_id>)… (--flag pick|reject|none | --stars 0-5 |
    --label red|yellow|green|blue|purple|none | --reset | --accept-auto) [--data-dir D] --json` →
    `keepers.decide/1`; `keepers undo <dir>` and `keepers redo <dir>` (same document).
11. The `wedding-mini/` fixture set (Design notes).

| Code | Text | Extra fields |
|---|---|---|
| `motion_blur` | motion blur | `angle_deg` |
| `out_of_focus` | out of focus | `focus`, `threshold` |
| `subject_out_of_focus` | face out of focus | `face_focus`, `threshold` |
| `eyes_closed` | eyes closed: {closed} of {faces} faces ("eyes closed: 1 of 1 face"); `faces` is `judged` | `closed`, `faces` |
| `overexposed` | overexposed: {pct}% clipped highlights (`clip_high_pct` rounded, halves up) | `clip_high_pct` |
| `underexposed` | underexposed: {pct}% crushed shadows (`crush_low_pct` rounded, halves up) | `crush_low_pct` |
| `not_best_in_group` | by `better_by`: focus "a sharper frame of this burst was kept", eyes "a frame with open eyes in this burst was kept", exposure "a better-exposed frame of this burst was kept", order "an earlier frame of this burst with the same score was kept" | `group`, `best`, `better_by` |
| `best_in_group` | best of a burst of {size} | `group`, `size` |
| `top_percent` | in the top {p}% of this scene / in the top {p}% of the shoot | `percent`, `rank`, `of` |
| `below_keep_target` | below the keep target | `rank`, `of` |
| `above_threshold` / `below_threshold` | score {c} is above the threshold {t} / score {c} is below the threshold {t} (two decimals, `{:.2}`) | `composite`, `threshold` |
| `not_analysed` | could not be analysed | (none) |

`threshold` in a focus reason is `T`; `best` is the best member's index; `size` counts every member;
`rank` is the 1-based position among the scope's candidates in the step 5 order and `of` their
number; `percent` is `keep_percent`.

Validation (exit 1, code `invalid_argument`, checked before the scan except the last): "keep must
be between 1 and 100 (got {v})"; "min must be between 0 and 1 (got {v})"; "unknown focus setting
'{v}' (use lenient, normal or strict)"; "no frame {v} in this shoot". `{v}` is the text given.

## Files

- `crates/keepers-core/src/rank/{mod.rs,settings.rs,composite.rs,rules.rs,cull.rs,reasons.rs,shoot.rs}`
- `crates/keepers-core/src/journal/{mod.rs,event.rs,append.rs,replay.rs}`, `crates/keepers-core/src/cache/{cull.rs,schema.sql,mod.rs}`
- `crates/keepers-cli/src/commands/{cull.rs,analyse.rs,decide.rs}`, `crates/keepers-cli/src/main.rs`
- Tests: `crates/keepers-core/tests/05_ranking_and_auto_cull.rs`,
  `crates/keepers-cli/tests/05_ranking_and_auto_cull_cli.rs`, `tests/cases/05-ranking-and-auto-cull/`
- `crates/keepers-fixtures/src/wedding_mini.rs` (and its registration in `lib.rs` and `main.rs`)

## Interfaces

```rust
// keepers_core::rank
pub fn cull(frames: &[FrameFeatures], groups: &[Group], scenes: &[Scene], s: &CullSettings) -> Vec<AutoDecision>;
// One AutoDecision per input frame, in input order. `frames` are the scored frames; group members
// and scene ranges may name indices that are not in `frames` (unscored frames): they count in n.
pub struct FrameFeatures { pub index: u32, pub tile_max: f64, pub anisotropy: f64, pub angle_deg: f64,
    pub exposure: Exposure /* score::exposure */, pub faces: Option<FacesValue> /* faces@1; None: not checked */ }
pub struct Components { pub focus: f64, pub exposure: f64, pub eyes: f64, pub face_focus: Option<f64> }
pub struct AutoDecision { pub index: u32, pub components: Components, pub composite: f64,
    pub flag: Flag, pub reasons: Vec<Reason> }
pub enum Flag { Pick, Reject, None }                       // serde "pick" | "reject" | "none"
pub struct Reason { pub code: String, pub text: String, pub extra: serde_json::Map<String, serde_json::Value> }
// serialises flat: {"code","text", then the extra fields in table order}
pub struct CullSettings { pub version: u32, pub mode: Mode, pub keep_percent: u32, pub min_composite: f64,
    pub per: Per, pub one_per_group: bool, pub reject_closed_eyes: bool, pub focus: FocusLevel,
    pub reject_exposure: bool, pub strictness: Strictness /* group::Strictness */, pub burst_gap_s: f64,
    pub style: bool }                                      // serde in this field order; Default = Scope 7
pub enum Mode { KeepPercent, Threshold }                   // "keep_percent" | "threshold"
pub enum Per { Scene, Shoot }                              // "scene" | "shoot"
pub enum FocusLevel { Lenient, Normal, Strict }            // "lenient" | "normal" | "strict"
impl CullSettings { pub fn settings_hash(&self) -> String; pub fn validate(&self) -> Result<(), SettingsError>; }
pub fn parse_keep(text: &str) -> Result<u32, SettingsError>;
pub fn parse_min(text: &str) -> Result<f64, SettingsError>;          // -0 becomes 0
pub fn parse_focus(text: &str) -> Result<FocusLevel, SettingsError>;
pub enum SettingsError { Keep(String), Min(String), Focus(String), Invalid(String) } // Display = the messages

// keepers_core::journal
pub struct Journal;
impl Journal {
    pub fn open(path: &Path) -> Result<Journal, JournalError>;   // a missing file is an empty journal
    pub fn replay(&self) -> &Replay;                              // kept current after every append
    pub fn append(&mut self, ev: EventBody, clock: &dyn Clock) -> Result<u64, JournalError>; // returns seq
    pub fn undo(&mut self, clock: &dyn Clock) -> Result<Vec<FrameId>, JournalError>; // frames of the undone event
    pub fn redo(&mut self, clock: &dyn Clock) -> Result<Vec<FrameId>, JournalError>; // frames of the redone event
}
pub struct Replay { pub read_only: bool, pub skipped: usize, pub next_seq: u64,
    pub frames: BTreeSet<FrameId>, pub cull_settings: Option<CullSettings>, /* private state */ }
pub enum EventBody { Shoot { shoot_id: ShootId, app: String, frames: Vec<FrameId> },
    FramesAdded { frames: Vec<FrameId> }, Flag { frames: Vec<FrameId>, value: Flag, via: Option<String> },
    Stars { frames: Vec<FrameId>, value: u8 }, Label { frames: Vec<FrameId>, value: Option<Label> },
    Reset { frames: Vec<FrameId> }, Undo { target: u64 }, AcceptAuto { items: Vec<AcceptItem> },
    CullSettings { settings: CullSettings } }
pub struct AcceptItem { pub frame: FrameId, pub flag: Flag }
pub enum Label { Red, Yellow, Green, Blue, Purple }        // lowercase; None is JSON null
pub enum Source { Auto, User }                             // "auto" | "user"
pub struct FrameDecision { pub flag: Flag, pub stars: u8, pub label: Option<Label>, pub source: Source }
pub fn effective(replay: &Replay, frame: &FrameId, auto: Flag) -> FrameDecision;
pub enum JournalError { Io(io::Error), NewerFormat, NothingToUndo, NothingToRedo }
// Display: Io "The decision journal could not be read or written: {error}."; NewerFormat "This shoot
// was saved by a newer Keepers. Update Keepers to edit it."; "Nothing to undo."; "Nothing to redo."
```

CLI error codes (all exit 1): `invalid_argument` (validation), `settings_invalid` ("settings.json is
not valid: {detail}"), `read_only_shoot`, `nothing_to_undo`, `nothing_to_redo`,
`journal_write_failed` (any `JournalError::Io`), each with the message above.

## Out of scope

- The review UI (06); export (07); style learning (10, which only reads `style`); second opinions (09).
- Writing the best member into module 04's `groups` and `group_members` rows: they keep their index
  order, and the best of a group under the current settings is in the cull results.

## Design notes

### Fixed at planning

- `cull` is a pure function of its inputs, single-threaded; the `cull` table caches its result for
  the scored frames (`reasons` is the JSON array as printed). The shoot-level steps (features from
  the cache, settings resolution, journal replay, the cull table, the document, applying a decision)
  live in `rank/shoot.rs` and `journal/`; the CLI only parses arguments and prints.
- Nearest-rank P90 of n values: the value at 1-based rank `(9n + 9) / 10` (integer division, that is
  ⌈0.9 n⌉) of the ascending sort.
- A frame without scores (its preview did not decode) takes no part in the cull: in the document its
  `components` and `composite` are `null` and its `auto` is `none` with the single reason
  `not_analysed`; its error is in `errors`; it has no `cull` row. It still counts in its scene's n.
- Settings hash: the canonical JSON of the CullSettings (keys sorted, no spaces, numbers as
  `serde_json` writes them), SHA-256, first 16 hex digits. The defaults are
  `{"burst_gap_s":2.0,"focus":"normal","keep_percent":30,"min_composite":0.6,"mode":"keep_percent","one_per_group":true,"per":"scene","reject_closed_eyes":true,"reject_exposure":false,"strictness":"normal","style":false,"version":1}`
  → `689dbfbc94876b60` (sha256sum). `strictness` and `burst_gap_s` are the grouping settings.
- `settings.json` (data root) is optional; only `cull_defaults` is read, field by field over the
  defaults. Unparsable JSON or an invalid value gives `settings_invalid`. `burst_gap_s` must be within
  0 to 60.
- Journal lines: keys `v`, `seq`, `ts`, `type`, then the event's fields as in ARCHITECTURE §4; `via` is
  written only when present; `ts` from the injected clock. `seq` = `next_seq` (one more than the
  largest valid `seq`, 0 for an empty journal).
- Replay: lines that are not valid JSON are skipped (`skipped` counts them). A valid JSON line that
  is not a valid version 1 event (`v` above 1, an unknown `type`, a missing or mistyped field) makes
  the journal read-only: replay still applies the valid events, `append`, `undo` and `redo` return
  `NewerFormat`, `decide`/`undo`/`redo` exit 1 with `read_only_shoot`, and `cull`/`analyse` print the
  document without journaling settings and print the message on stderr.
- Decision events are `flag`, `stars`, `label`, `reset` and `accept_auto`. An event is undone when an
  `undo` names its seq. The state of a frame is the result of applying, in file order, every decision
  event not undone: `flag` and `accept_auto` items set the user flag, `reset` clears it, `stars` and
  `label` set those. `effective`: the user flag with source `user` when set, else the automatic flag
  with source `auto`; stars 0 and label null by default.
- Undo targets the latest decision event not undone (`NothingToUndo` when none) and appends
  `{"type":"undo","target":<seq>}`. Redo appends a copy of the most recently undone event that is
  still redoable, with its own `seq` and `ts` and `"redo":<seq of the original>` as its last key.
  Redoable: each `undo` pushes its target; a decision event carrying `redo` equal to the top pops it;
  any other decision event clears the stack (`NothingToRedo` when empty). Other event types leave it.
- `keepers decide`: frames are resolved before writing (a 32-character value is a frame id, else a
  decimal index); the event names them once each, in index order. `--accept-auto` writes one
  `accept_auto` with each frame's current automatic flag; `--label none` writes `null`. `decide`,
  `undo` and `redo` run the same cached pipeline as `cull` with the resolved settings (no flags, so no
  `cull_settings` line), then append.
- `keepers.decide/1`: `{"schema","shoot_id","changed":[{"index","frame_id","decision":{"flag","stars",
  "label","source"}}]}`, `changed` = the frames the written event names (for undo and redo, the frames
  of the undone or redone event that are in the shoot), in index order, with their decision after it.
  Without `--json`: "1 frame changed." / "{n} frames changed.".
- `keepers.cull/1`: as ARCHITECTURE §5, plus `errors` (the scan's errors and the frames whose
  preview did not decode, as `keepers.groups/1` lists them); `summary` counts effective flags and
  `user_decisions` the frames with source `user`; `groups[].best` is the group rule's best or null
  (no best, or `one_per_group` false). Without `--json`: "{n} frames: {p} picks, {r} rejects, {u}
  unflagged." (singular "1 frame", "1 pick", "1 reject"). Missing face or similarity models print the
  `keepers faces` / `keepers group` stderr lines and exit 0.

### `wedding-mini/` fixture

40 JPEGs 1536 × 1024 in three scenes whose capture times are 120 s apart. It is built so the
expected cull at default settings, without models (hash-only grouping, faces not checked), follows
from construction:

- Every frame carries the same focus target: one black-and-white pattern (values 20 and 235), at the
  same 16-pixel-aligned position, large enough to hold a whole tile of the 8 × 8 working-image grid
  with a margin, and sharp enough to give the largest tile variance of the frame at every blur used
  on non-fault frames. Frames of equal blur therefore have equal `tile_max`.
- The rest of each frame is its own draw (distinct dHashes, more than 12 bits apart), every channel
  value within [20, 235], so clip and crush are 0 and mean luma within [0.20, 0.70]: exposure is 1.0
  unless a fault is planted, and anisotropy stays well under 3.0.
- Non-fault distinct frames carry blurs from a ladder whose focus values stay above the normal `T`
  with a margin and differ step to step by a margin; at least five frames are unblurred, so P90 is
  the unblurred value.
- Faults: Gaussian σ 8 (`out_of_focus`) and +3 EV (overexposed, not rejected at default settings,
  ranked below the ladder). Bursts are pixel-identical copies 0.2 s apart (exact ties: the lowest
  index is best, the others `better_by: "order"`); other frames are at least 3 s apart.
- Frame 5 is an automatic reject.
- `truth.toml` lists per frame its scene, content, blur, EV shift, burst, and expected flag and
  reason codes. The generator's own tests check the margins with a transcription of module 02's
  sharpness, motion and exposure (as the `bursts/` generator test does for dHash).

### Further decisions

- A frame takes part in the cull when it has a current row of every built-in scorer (the frames
  `keepers.scores/1` lists). Faces are read only when the face models are ready in this run;
  `faces@1` rows left from an earlier run with the models are not used otherwise, so deleting the
  cache never changes the document.
- The eyes exception looks at a group's scored members only: when every one of them has
  `closed ≥ 1`, none is rejected by `eyes_closed`; an unscored member neither blocks nor triggers
  it.
- `n` for the whole shoot (`per: "shoot"`, or when `cull` is given no scenes) is the number of
  distinct indices named by the scored frames, the scene ranges and the group members. In
  per-scene mode, scored frames outside every scene keep their share together, `n` being their
  count. The `top_percent` text follows `per`.
- `errors` in `keepers.cull/1` are the scan's errors and the group stage's `preview_decode_failed`
  entries, sorted by path, then code; any frame without scores is `not_analysed` whether listed or
  not.
- `settings.json` is read and checked on every `cull`, `analyse`, `decide`, `undo` and `redo`
  before the scan, even when the journal has recorded settings, so a broken file is reported
  rather than ignored. Unknown keys are ignored and a leading byte-order mark is accepted. The
  detail names the field ("cull_defaults.focus: …") or the range ("cull_defaults: keep must be
  between 1 and 100 (got 0)"). `-0` becomes 0 wherever settings are resolved.
- `SettingsError::Invalid(detail)` displays as "settings.json is not valid: {detail}".
  `validate()` reports `keep_percent` and `min_composite` as `Keep` and `Min` with the number, and
  `version` other than 1 or `burst_gap_s` outside 0 to 60 as `Invalid`. `--keep` takes decimal
  digits only ("30.5" is refused); `--min` any form of a finite number.
- Journal reading: blank lines are ignored and not counted as skipped. A line that is valid JSON
  but not an object, has `v` other than 1, an unknown `type`, a missing or mistyped field, `stars`
  above 5, an unknown flag or label, or `cull_settings` that fail `validate()`, makes the journal
  read-only. Unknown extra keys are ignored; `redo` is read on decision events only.
- An `undo` whose target is not an earlier decision event, or is already undone, changes nothing
  and pushes nothing for redo.
- `Journal::append` refuses an event replay would not accept (stars above 5, settings out of
  range) with `JournalError::Io` of kind `InvalidInput` and writes nothing, so no call can make a
  shoot read-only. A journal holding no valid event yet gets the scan's `shoot` line at
  `next_seq`.
- The `cull` table is replaced whole by every cull run, in one transaction, and emptied by a
  rescan, by a scores or faces store and by a new grouping, so no row outlives the inputs it was
  made from. Documents are always built from a fresh cull, which is cheap; the rows are for
  readers that need the result without running it.
- A shoot without frames prints an empty document and writes nothing: no cache, no journal line.
- `cull` and `analyse` record `cull_settings` after the cull and before printing; when that fails
  they exit 1 with `journal_write_failed` and print no document. On stderr they print the faces
  line, then the similarity line, then the read-only line. `decide`, `undo` and `redo` print none
  of these and also take `--threads` and `--progress jsonl`, as they run the pipeline.
- `decide` resolves the frames first and checks the journal at the write. A frame id is exactly
  32 characters; an index is decimal digits only, so `-1` and `+1` name no frame.
- A shoot's cache that cannot be read or written stops a cull with code `io` (exit 1): "The cull
  could not read or write Keepers' data: …". Errors of the earlier stages keep their own codes and
  messages.
- The shoot-level steps are `rank::run_pipeline`, which returns a `CulledShoot` (its document,
  `record_settings`, `resolve_frames`, `decide`, `undo`, `redo` and `decide_document`), with
  `SettingsOverrides` for the flags and `read_settings_file` for `settings.json`. `Flag` and
  `CullSettings` live in `rank`; `journal` re-exports them.

## Acceptance tests

Golden cases in `tests/cases/05-ranking-and-auto-cull/`; code tests in
`crates/keepers-core/tests/05_ranking_and_auto_cull.rs` and
`crates/keepers-cli/tests/05_ranking_and_auto_cull_cli.rs`. References: the formulas above applied by
hand to synthetic `FrameFeatures` (exact), the blur ordering of module 02, `truth.toml`, and
`sha256sum` for hashes.

1. Components: tile_max values {1, 2, …, 10} give P90 = 9 and focus 1/9 … 1, with frame 10 capped at
   1; clip 5% and crush 20% give exposure 0.0; mean 0.80 alone gives 0.90; open 1, uncertain 1,
   closed 0 (`judged` 1) give eyes 0.75; face_focus follows its formula and is null without a judged
   face.
2. Composite of focus 0.8, exposure 1.0, eyes 0.5 is 0.75 within 1e-12.
3. Rules on synthetic features: focus 0.39 → `out_of_focus` at normal, not at lenient; focus 0.5 with
   anisotropy 4 → `motion_blur` at normal (0.5 < 0.6) and no `out_of_focus`; focus 0.7 and
   face_focus 0.3 → `subject_out_of_focus`; closed 2 of judged 3 → `eyes_closed` with text "eyes
   closed: 2 of 3 faces"; overexposed and underexposed only with `reject_exposure`.
4. Eyes exception: a group whose three members each have one closed face rejects none by
   `eyes_closed`; the group rule keeps the best.
5. Group rule: members with composites 0.9, 0.7 (focus lead) and 0.9 (tie, higher index) give best =
   the first with `best_in_group` "best of a burst of 3"; the second has `better_by: "focus"` and "a
   sharper frame of this burst was kept"; the third has `better_by: "order"`.
6. Keep target: one scene of 40 candidates at 30% gives exactly 12 picks, the 12 highest composites;
   scenes of 12 and 14 give 4 and 4 (`round_half_up(3.6)`, `round_half_up(4.2)`); a scene of one frame
   gives one pick; `per: "shoot"` counts over all 40.
7. Threshold mode with `min 0.6`: composites 0.61 and 0.59 give pick and none with the texts
   "score 0.61 is above the threshold 0.60" and "score 0.59 is below the threshold 0.60".
8. Property (proptest, 1,000 random shoots of synthetic features and settings): every decision has at
   least one reason; picks never exceed K per scene; the frames rejected by a rule under a stricter
   focus setting are a superset of those under a looser one.
9. Case `wedding-mini` (default settings; components, composites and numeric reason fields ignored):
   flags and reason codes equal `truth.toml`: σ 8 frames `out_of_focus`; burst copies after the first
   `not_best_in_group` with `better_by: "order"`; per scene the least-blurred K candidates are picks.
10. Override: `keepers decide wedding-mini --frame 5 --flag pick` on an automatic reject, then `cull
    --keep 10`: frame 5 stays `pick` with `source: "user"`; `--reset` returns it to automatic.
11. Undo and redo: flag, stars and label, then undo twice: flag only remains; redo restores the stars;
    undo with nothing left gives "Nothing to undo."; redo with nothing undone gives "Nothing to redo.".
12. Journal golden: `tests/cases/05-ranking-and-auto-cull/journal-replay/decisions.jsonl` (the ten
    lines of ARCHITECTURE §4) replays, with the automatic flags listed in its `expected.json`, to the
    effective decisions listed there by hand (a code test drives it; the directory has no
    `case.toml`).
13. Append-only: after each of 20 random operations the previous journal bytes are a prefix of the new.
14. Torn line: a journal ending in a half-written line replays all complete events; the next append
    starts on a new line; replay still skips the fragment.
15. A journal with `"v":2` opens read-only with "This shoot was saved by a newer Keepers. Update
    Keepers to edit it."; `decide` then exits 1 with the same message.
16. Delete the cache and `index.sqlite`, run `analyse` again: byte-identical `keepers.cull/1`.
17. `settings_hash` of the defaults is `689dbfbc94876b60` on every run and platform and changes when
    any field changes; the first `cull` journals one `cull_settings` line, a second identical run none.
18. Validation: `--keep 0`, `--min 1.5`, `--focus blurry`, `--frame 999` give exit 1 with the messages
    above; an invalid `settings.json` gives `settings_invalid`; a journal that cannot be written gives
    `journal_write_failed`.
19. The originals of a copied `wedding-mini` keep their bytes and modification times after `keepers
    analyse` and `keepers decide` (CLI test, the snapshot rule of `originals_untouched.rs`).

## Status

Done (2026-12-05)
