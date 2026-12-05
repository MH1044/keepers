# 06: Culling UI

## Goal

A photographer reviews 3,000 frames without touching the mouse: open a folder, watch the grid fill,
steer the automatic cull with a few controls, check faces in the loupe, compare near-identical frames
side by side, and flag, rate and label with single keys. The UI shows only what the core returns.

## Depends on

05.

## Scope

1. The Tauri commands of ARCHITECTURE §5 except the AI, style, export and update ones, in
   `app/src-tauri/src/commands.rs`, each a thin call into `keepers-core`, plus `keepers://progress`
   and `keepers://job-done` events. `app/src/api.ts` is the only file that calls `invoke` or
   `listen`. The shoot-level logic behind them (paging, filters, collapsing groups, details, the
   recent list, application settings) lives in the core (`crates/keepers-core/src/view/`,
   `src/settings.rs`), never in the host or the window.
2. The `keepers` URI scheme (`protocol.rs`): `thumb/<shoot>/<frame>` (image/jpeg from the cache),
   `preview/<shoot>/<frame>` (the embedded preview bytes, header `x-keepers-orientation: 1..8`),
   `face/<shoot>/<frame>/<n>` (512 px crop); 404 for unknown ids; `Cache-Control: max-age=3600`.
3. Screens of PRODUCT §5: Home (open folder, drop zone, recent shoots), Models setup, Grid, Loupe,
   Compare, Cull panel, Settings (General, Models). Empty, loading and error states with the
   strings below.
4. Grid: virtualised with `@tanstack/react-virtual`; pages of up to 500 rows through `frames_page`;
   groups collapsed to their best frame with a "×n" badge; flag, stars, label and first reason chip.
5. Loupe: fit and 100% (Z toggles; Shift+Z steps through faces at 100%); face boxes with eye state;
   all reasons; EXIF line "1/250 s · f/2.8 · ISO 800 · 85 mm".
6. Compare: 2 to 4 frames (the selection, or the current group's top four), zoom and pan synced.
7. The keyboard map below as a pure reducer `app/src/state/keyboard.ts`
   `(state, key) → {state, commands[]}`; "Advance after flag" setting (default on).
8. Filters (`app/src/state/filters.ts`) built into the `frames_page` filter object: flag, minimum
   stars, label, reason code, group only, has faces, eyes closed; combined with AND.
9. Cull panel bound to `cull_get`/`cull_set`: Keep about (5–80%, step 5), Per scene / Whole shoot,
   Focus (3-way), Reject closed eyes, One per burst, Grouping (3-way); shows "{n} decisions changed".
10. Models setup screen and banner (sizes from `models_status`, download with progress and cancel).
11. Progress in the status bar with **Cancel**; errors from commands shown as their `message`.
12. One dark theme defined once as CSS custom properties in `theme.css`; no colour literal elsewhere.
13. The e2e smoke test and the `e2e-smoke` CI job; the manual checklist rows in `docs/TESTING.md` §10.

| Key | Action | Key | Action |
|---|---|---|---|
| ← → ↑ ↓ | move (grid); previous / next (loupe, compare) | Space | grid ↔ loupe |
| P / X / U | pick / reject / unflag | 0–5 | stars |
| 6 / 7 / 8 / 9 | red / yellow / green / blue label (same key again clears) | Z, Shift+Z | zoom 100%; next face |
| C | compare the selection or the group | G | expand or collapse the group |
| Shift+arrows | extend the selection (grid) | Ctrl+Z / Ctrl+Shift+Z (Cmd on macOS) | undo / redo |
| Esc | back to grid; clear selection | ? | shortcut overlay |
| Ctrl+E | export dialog (07) | Ctrl+O | open folder |

## Files

- Core: `crates/keepers-core/src/view/` (the open shoot, pages, filters, details, images, the
  error object), `crates/keepers-core/src/settings.rs` (application settings, read and written),
  `crates/keepers-core/src/cache/` (the recent list and forgetting a shoot), and the data-folder,
  runtime-candidate and model-download helpers moved from the CLI into `paths.rs` and `models/`
  (the CLI calls them; its behaviour is unchanged).
- Host: `app/src-tauri/src/{lib.rs,commands.rs,protocol.rs,state.rs,main.rs}`,
  `app/src-tauri/capabilities/default.json`, `app/src-tauri/Cargo.toml` (a `[lib]` target named
  `keepers_app`, `tauri-plugin-dialog`, dev-dependencies `tempfile` and `toml`).
- Window: `app/src/api.ts`, `app/src/types.ts` (mirrors the Rust result types), `app/src/format.ts`,
  `app/src/state/{store.ts,keyboard.ts,filters.ts,selection.ts}`,
  `app/src/views/{Home.tsx,ModelsSetup.tsx,Grid.tsx,Loupe.tsx,Compare.tsx,CullPanel.tsx,Settings.tsx,StatusBar.tsx}`,
  `app/src/App.tsx`, `app/src/theme.css`; `app/package.json` (`@tanstack/react-virtual`,
  `@tauri-apps/plugin-dialog`), `app/tsconfig.json` (`resolveJsonModule`), `app/eslint.config.js`
  (Node globals for `app/e2e/`).
- CI: `.github/workflows/ci.yml` (the `e2e-smoke` job).
- Tests (see Acceptance tests): `app/src/state/{keyboard,filters,selection,store}.test.ts`,
  `app/src/{api,format,theme,types}.test.ts`, `app/src/fixtures/types.json`,
  `app/src/views/{views,screens}.test.tsx`, `app/src-tauri/tests/commands.rs`,
  `app/e2e/smoke.test.mjs`, and unit tests beside the code (`crates/keepers-core/src/view/`,
  `app/src-tauri/src/`).

## Interfaces

### Commands

Each command is a plain function in `keepers_app::commands` taking `&AppState` (callable without a
Tauri runtime), wrapped by a `#[tauri::command(rename_all = "snake_case")]` of the same name, so the
window passes snake_case arguments exactly as named here. Long commands run off the main thread.
Errors are `ApiError {code, message}` (serialised `{"code","message"}`). Result and argument types
live in `keepers_core::view` and are re-exported by `keepers_app::commands`.

| Command | Arguments | Result | Errors |
|---|---|---|---|
| `app_info` | | `AppInfo` | |
| `shoot_open` | `path` | `ShootOpened` | `not_a_folder`, `no_supported_files`, `io`, `journal_write_failed` |
| `shoot_recent` | | `RecentShoot[]`, most recently opened first | `io` |
| `shoot_forget` | `shoot_id` | `null` (deletes the shoot's cache and index rows; the journal stays) | `not_found` |
| `shoot_status` | `shoot_id` | `ShootStatus` | `shoot_not_open` |
| `analysis_start` | `shoot_id` | `JobStarted` | `shoot_not_open`, `job_running` |
| `job_cancel` | `job_id` | `null` | `not_found` |
| `frames_page` | `shoot_id, offset, limit, filter, collapse_groups, expand` | `FramesPage` | `shoot_not_open`, `invalid_argument` |
| `frame_detail` | `shoot_id, index` | `FrameDetail` | `shoot_not_open`, `not_found` |
| `group_detail` | `shoot_id, group_id` | `GroupDetail` | `shoot_not_open`, `not_found` |
| `decision_set` | `shoot_id, frames` (frame ids), `change` | `ChangedFrame[]` | `shoot_not_open`, `invalid_argument`, `not_ready` (`accept_auto` before analysis), `journal_write_failed`, `read_only_shoot` |
| `decision_undo` / `decision_redo` | `shoot_id` | `ChangedFrame[]` | `shoot_not_open`, `nothing_to_undo` / `nothing_to_redo`, `journal_write_failed`, `read_only_shoot` |
| `cull_get` | `shoot_id` | `CullSettings` | `shoot_not_open` |
| `cull_set` | `shoot_id, settings` | `CullUpdate` | `shoot_not_open`, `not_ready`, `invalid_argument`, `journal_write_failed` |
| `models_status` | | `ModelStatus[]` (registry order) | |
| `models_download` | `ids` | `JobStarted` | `invalid_argument`, `job_running` |
| `settings_get` / `settings_set` | / `settings` | `Settings` | `invalid_argument`, `io` |

Rust signatures (`state: &AppState` first; `Result<T, ApiError>` unless noted):
`app_info(state) -> AppInfo`, `shoot_open(state, path: &str)`, `shoot_recent(state)`,
`shoot_forget(state, shoot_id: &str)`, `shoot_status(state, shoot_id: &str)`,
`analysis_start(state, shoot_id: &str)`, `job_cancel(state, job_id: &str)`,
`frames_page(state, shoot_id: &str, offset: u32, limit: u32, filter: &Filter, collapse_groups: bool, expand: &[String])`,
`frame_detail(state, shoot_id: &str, index: u32)`, `group_detail(state, shoot_id: &str, group_id: &str)`,
`decision_set(state, shoot_id: &str, frames: &[String], change: &DecisionChange)`,
`decision_undo(state, shoot_id: &str)`, `decision_redo(state, shoot_id: &str)`,
`cull_get(state, shoot_id: &str)`, `cull_set(state, shoot_id: &str, settings: &CullSettings)`,
`models_status(state) -> Vec<ModelStatus>`, `models_download(state, ids: &[String])`,
`settings_get(state)`, `settings_set(state, settings: &Settings)`. `Filter`, `DecisionChange`,
`CullSettings` and `Settings` deserialise from the JSON shapes below.

```rust
// keepers_app::state
pub trait EventSink: Send + Sync { fn emit(&self, event: &str, payload: serde_json::Value); }
#[derive(Default)] pub struct RecordingSink { .. }   // records every event, for tests
impl RecordingSink {
    pub fn events(&self) -> Vec<(String, serde_json::Value)>;
    /// The `keepers://job-done` payload of `job_id`, waiting up to `timeout` for it.
    pub fn wait_job_done(&self, job_id: &str, timeout: std::time::Duration) -> Option<serde_json::Value>;
}
pub struct AppConfig {
    pub data: DataDir, pub models_dir: PathBuf, pub runtime_candidates: Vec<PathBuf>, pub env: Env,
    pub http: Arc<dyn HttpGet>, pub threads: usize,
    pub analyse_on_open: bool,          // shoot_open starts the analysis job
    pub open_on_start: Option<PathBuf>, // KEEPERS_E2E_OPEN, debug builds only
}
impl AppConfig {
    /// Data at `root`, cache at `root/cache`, models at `root/models`, no runtime candidates, a
    /// fixed clock, an HTTP client that answers every request with `Offline`, 2 threads,
    /// `analyse_on_open: true`, nothing opened on start.
    pub fn for_data_root(root: &Path) -> AppConfig;
}
pub struct AppState { .. }
impl AppState { pub fn new(config: AppConfig, events: Arc<dyn EventSink>) -> AppState; }

// keepers_app::protocol
pub struct ProtocolResponse { pub status: u16, pub headers: Vec<(String, String)>, pub body: Vec<u8> }
impl ProtocolResponse { pub fn header(&self, name: &str) -> Option<&str>; } // name case-insensitive
/// `path` is the request path, with or without its leading `/`: `thumb/<shoot>/<frame>`, ….
pub fn respond(state: &AppState, path: &str) -> ProtocolResponse;
```

Every 200 carries `content-type: image/jpeg` and `cache-control: max-age=3600`; a 404 has an empty
body. Shoot and frame ids must be 32 lowercase hex digits and `n` decimal digits, anything else is a
404, so a path can never leave the cache. `thumb` reads the cache file
`DataDir::thumb_path(shoot, frame)` byte for byte; `preview` returns `read_preview_bytes` and
`x-keepers-orientation`; `face` crops face `n` from the oriented preview with `crop_geometry` and
`sample_crop` at 512 px and encodes it as JPEG.

### Result types (JSON field names; `?` = may be `null`, every key always present)

```text
ApiError       {code, message}
AppInfo        {version, models: ModelStatus[], accelerators: ["cpu"], open_on_start?}
ModelStatus    {id, task, group: "faces"|"similarity", size_bytes, installed, verified, licence}
ShootOpened    {shoot_id, name, frame_count, matched: "new"|"existing", job_id?}
RecentShoot    {shoot_id, name, root_path?, frame_count, last_opened, folder_found}
ShootStatus    {shoot_id, name, root_path, frame_count, analysed, job_id?, faces?, similarity?,
                grouping: "clip"|"hash_only"|null, read_only, errors: FileProblem[],
                summary: CullSummary, settings: CullSettings}
FileProblem    {path, code, message}
CullSummary    {frames, pick, reject, none, user_decisions}
FramesPage     {total, frames, picks, rejects, rows: FrameRow[]}
FrameRow       {index, frame_id, path, decision: FrameDecision, auto_flag, reason?: Reason,
                group?, group_size?, best, faces?, eyes_closed?, thumb}
FrameDecision  {flag: "pick"|"reject"|"none", stars, label?, source: "auto"|"user"}
Reason         {code, text, …the reason's own numbers and names}
FrameDetail    {index, frame_id, path, exif: Exif, orientation, preview_width, preview_height,
                decision: FrameDecision, auto?: {flag, reasons: Reason[]}, components?: Components,
                composite?, group?, scene?, faces?: FaceBox[]}
Exif           {make?, model?, lens?, capture_time?, focal_mm?, shutter_s?, aperture?, iso?}
Components     {focus, exposure, eyes, face_focus?}
FaceBox        {n, x, y, w, h, eyes: "open"|"closed"|"uncertain"|"too_small", sharpness?}
GroupDetail    {group_id, members: number[], best?, rows: FrameRow[]}
ChangedFrame   {index, frame_id, decision: FrameDecision}
CullSettings   {version, mode, keep_percent, min_composite, per, one_per_group, reject_closed_eyes,
                focus, reject_exposure, strictness, burst_gap_s, style}   (as in the journal)
CullUpdate     {settings: CullSettings, summary: CullSummary, changed}
Settings       {version, threads, advance_after_flag, update_check, cull_defaults: CullSettings}
JobStarted     {job_id}
ProgressEvent  {job_id, stage, done, total}           keepers://progress
JobDone        {job_id, ok, error?: ApiError}        keepers://job-done
```

Inputs: `Filter {flag?, min_stars?, label?, reason?, group_only?, has_faces?, eyes_closed?}` (absent
keys do not filter; unknown keys are ignored); `DecisionChange` exactly one of `{"flag":"pick"}`,
`{"stars":4}`, `{"label":"green"}` or `{"label":null}`, `{"reset":true}`, `{"accept_auto":true}`.

### Window

```ts
// app/src/api.ts: every function returns a Promise that rejects with an ApiError {code, message}
appInfo(): Promise<AppInfo>
pickFolder(): Promise<string | null>                       // the dialog plugin's folder picker
openShoot(path: string): Promise<ShootOpened>
recentShoots(): Promise<RecentShoot[]>
forgetShoot(shootId: string): Promise<void>
shootStatus(shootId: string): Promise<ShootStatus>
startAnalysis(shootId: string): Promise<JobStarted>
cancelJob(jobId: string): Promise<void>
framesPage(shootId: string, offset: number, limit: number, filter: Filter, collapseGroups: boolean, expand: string[]): Promise<FramesPage>
frameDetail(shootId: string, index: number): Promise<FrameDetail>
groupDetail(shootId: string, groupId: string): Promise<GroupDetail>
setDecision(shootId: string, frames: string[], change: DecisionChange): Promise<ChangedFrame[]>
undo(shootId: string): Promise<ChangedFrame[]>
redo(shootId: string): Promise<ChangedFrame[]>
cullGet(shootId: string): Promise<CullSettings>
cullSet(shootId: string, settings: CullSettings): Promise<CullUpdate>
modelsStatus(): Promise<ModelStatus[]>
modelsDownload(ids: string[]): Promise<JobStarted>
settingsGet(): Promise<Settings>
settingsSet(settings: Settings): Promise<Settings>
onProgress(handler: (e: ProgressEvent) => void): Promise<() => void>   // resolves to unlisten
onJobDone(handler: (e: JobDone) => void): Promise<() => void>
onDropFolder(handler: (path: string) => void): Promise<() => void>
imageUrl(kind: 'thumb' | 'preview', shootId: string, frameId: string): string
faceUrl(shootId: string, frameId: string, n: number): string
```

`app/src/types.ts` declares every type above with the same field names, and exports
`TYPE_KEYS: Record<string, readonly string[]>`: for each result type name in the table above, its
field names, checked at compile time to be exactly the interface's keys.

```ts
// app/src/format.ts
formatExif(e: { shutter_s: number | null; aperture: number | null; iso: number | null; focal_mm: number | null }): string
formatMegabytes(bytes: number): string   // (bytes / 1e6).toFixed(1) + " MB"
formatCount(n: number): string           // en-US grouping: 2412 → "2,412"

// app/src/state/filters.ts
export interface FilterUi { flag: Flag | 'any'; minStars: number; label: Label | 'any'; reason: string;
  groupOnly: boolean; hasFaces: boolean; eyesClosed: boolean }    // reason '' = any
export const EMPTY_FILTER_UI: FilterUi
export function buildFilter(ui: FilterUi): Filter   // only narrowing keys: flag unless 'any',
  // min_stars when > 0, label unless 'any', reason when not '', group_only / has_faces /
  // eyes_closed only when true
export function isFiltered(ui: FilterUi): boolean

// app/src/state/selection.ts
export function range(a: number, b: number): number[]               // inclusive, ascending
export function targets(selection: number[], cursor: number): number[] // the selection, else [cursor]

// app/src/state/store.ts
export function applyChanged(rows: FrameRow[], changed: ChangedFrame[]): FrameRow[] // by frame_id
export function decisionErrorText(err: unknown): string // "Your decision could not be saved: {message}"
export async function applyDecision(shootId: string, frames: string[], change: DecisionChange,
  rows: FrameRow[]): Promise<{ rows: FrameRow[]; notice: string | null }>
  // calls api.setDecision; on success the returned decisions replace the rows' and notice is
  // null; on failure the rows are returned unchanged with decisionErrorText(err)
```

```ts
// app/src/state/keyboard.ts
export type View = 'grid' | 'loupe' | 'compare'
export interface GridItem { index: number; frameId: string; label: Label | null; group: string | null; faces: number }
export interface ViewState {
  view: View
  items: GridItem[]       // the grid's rows in order; positions index this array
  columns: number         // cells per grid row, at least 1
  cursor: number          // position of the current frame
  anchor: number | null   // where a Shift selection started
  selection: number[]     // selected positions, ascending; [] when none
  compare: GridItem[]     // the frames in compare, 2 to 4
  compareCursor: number   // the active compare pane
  zoom: 'fit' | '100'
  face: number | null     // the face Shift+Z centres on, 0-based
  advance: boolean        // Advance after flag
  overlay: boolean        // the shortcut overlay
  expanded: string[]      // groups shown in full in the grid
  notice: string | null   // e.g. "Compare shows up to 4 frames."
}
export interface KeyInput { key: string; shift?: boolean; ctrl?: boolean; meta?: boolean; alt?: boolean }
export type Command =
  | { type: 'setDecision'; frames: string[]; change: DecisionChange }
  | { type: 'undo' } | { type: 'redo' }
  | { type: 'compareGroup'; group: string } | { type: 'toggleGroup'; group: string }
  | { type: 'openFolder' } | { type: 'openExport' }
export function initialViewState(items: GridItem[], columns: number, advance: boolean): ViewState
  // grid, cursor 0, anchor null, no selection, compare [], compareCursor 0, zoom 'fit', face null,
  // overlay false, expanded [], notice null
export function reduce(state: ViewState, key: KeyInput): { state: ViewState; commands: Command[] }
export function openCompare(state: ViewState, items: GridItem[]): ViewState
  // view 'compare', compare = the first four items, compareCursor 0, zoom 'fit', face null
```

Reducer rules. `key` is `KeyboardEvent.key` (`ArrowLeft`, `ArrowRight`, `ArrowUp`, `ArrowDown`,
`" "` for Space, `Escape`, `?`, digits, letters); letters match either case; Ctrl means `ctrl` or
`meta`; Alt combinations do nothing. Shift matters only for the arrows, Z and Ctrl+Z; every other
key acts the same with or without it. Every key first sets `notice` to null. Anything not listed
returns the state (with `notice` null) and no command.

- Any view: Ctrl+Z gives `[undo]`, Ctrl+Shift+Z `[redo]`, Ctrl+O `[openFolder]`, Ctrl+E
  `[openExport]`; other Ctrl keys do nothing. `?` toggles `overlay`. Escape closes the overlay when
  it is open and does nothing else; otherwise loupe and compare go back to the grid (`zoom` 'fit',
  `face` null) and the grid clears `selection` and `anchor`.
- With no items, the other keys do nothing.
- Targets: in the grid the selected positions when `selection` is not empty, else the cursor; in the
  loupe the cursor; in compare `compare[compareCursor]`.
- P, X, U: `[setDecision(targets, {flag: "pick" | "reject" | "none"})]`. With `advance` on, in the
  loupe, and in the grid with no selection, the cursor then moves one forward (not past the last
  item) and `face` becomes null. Compare never advances.
- 0–5: `[setDecision(targets, {stars: n})]`; no advance.
- 6, 7, 8, 9: red, yellow, green, blue. When every target already has that label the change is
  `{label: null}`, else `{label: <colour>}`; no advance.
- Arrows in the grid: ←/→ move the cursor by 1, ↑/↓ by `columns`, clamped to the items. Without
  Shift `selection` and `anchor` are cleared. With Shift `anchor` becomes `anchor ?? cursor`
  (before the move) and `selection` every position from the smaller to the larger of `anchor` and
  the new cursor. In the loupe ← and ↑ go to the previous item and → and ↓ to the next (clamped),
  `face` null, `zoom` kept, Shift ignored. In compare they move `compareCursor` within `compare`.
- Space: grid → loupe (`zoom` 'fit', `face` null); loupe or compare → grid.
- Z: in the loupe and compare toggles `zoom` between 'fit' and '100' and sets `face` null; nothing in
  the grid. Shift+Z: in the loupe, when the cursor item has `faces > 0`, `zoom` '100' and `face`
  `0` when null, else `(face + 1) % faces`; nothing otherwise.
- C in the grid or the loupe: more than 4 selected (grid) sets `notice` "Compare shows up to 4
  frames."; 2 to 4 selected (grid) opens compare with those items (`compareCursor` 0, `zoom` 'fit');
  otherwise, when the cursor item has a group, `[compareGroup(group)]` with the state unchanged (the
  store opens compare with `openCompare` on the group's rows); else nothing. C in compare does
  nothing.
- G in the grid or the loupe: when the cursor item has a group, that group is added to `expanded`
  (or removed when present) and `[toggleGroup(group)]`; else nothing.

### Shoot behaviour in the core

- `shoot_open` scans the folder (no scoring) on a worker thread and returns once the frames are
  known; every frame is then listed, with `auto_flag` "none", no reason and the journal's
  decisions. With `analyse_on_open` it starts the analysis job (scan again, score, faces when the
  face models are ready, group, cull) and returns its id. When the job finishes, the result
  replaces the shoot's state after reloading the journal, so decisions written meanwhile are kept,
  and the run's settings are recorded as `keepers analyse` records them (a `cull_settings` line
  when they changed).
  Opening a shoot that is already open re-scans it and keeps one state per shoot.
- `name` is the folder's last path component. `ShootStatus.faces` is "ready" or the
  `FacesAvailability` reason, `similarity` likewise, both null (as `grouping`) until an analysis
  finished; `errors` are the scan's errors, then (after analysis) the frames whose preview did not
  decode.
- `frames_page`: `limit` above 500 is `invalid_argument` "limit must be at most 500"; `min_stars`
  above 5 is `invalid_argument` "min_stars must be between 0 and 5". The filter keeps a frame when
  every given key matches: `flag` its effective flag; `min_stars` its stars at least; `label` its
  label; `reason` an automatic reason with that code; `group_only` it is in a group; `has_faces`
  faces were checked and found at least one; `eyes_closed` faces were checked and at least one has
  closed eyes. `frames`, `picks` and `rejects` count the matching frames. With `collapse_groups`,
  each group not in `expand` is shown by one row: its best frame when it matches, else its
  lowest-index matching member, with `group_size` the group's member count; every other row has
  `group_size` null. `total` counts the rows after collapsing; rows are in frame index order;
  `offset` past the end gives no rows. `reason` is the first automatic reason; `best` is true for
  the group rule's best frame; `faces` and `eyes_closed` are the `faces@1` count and closed count
  when faces were checked, else null; `thumb` is whether a thumbnail exists.
- `frame_detail` of an index the shoot does not have is `not_found` "no frame {index} in this
  shoot"; `group_detail` of an unknown id is `not_found` "no group {id} in this shoot". A group's
  `members` (and `rows`) are its best frame first, then the other scored members by composite
  descending (ties by index), then unscored members by index.
- `decision_set` resolves every frame id first: an unknown id is `invalid_argument` "no frame {id}
  in this shoot", no frames is `invalid_argument` "no frames given", stars above 5 or a change
  that is not exactly one of the five is `invalid_argument`. It returns the named frames in index
  order with their decision after the write. A journal that cannot be written is
  `journal_write_failed` with the journal's message; a journal of a newer format is
  `read_only_shoot`. `decision_undo` and `decision_redo` return the frames of the undone or redone
  event, as `keepers undo`/`redo` do.
- `cull_set` before the first analysis finished (or while it runs) is `not_ready` "Available when
  analysis finishes."; settings that fail `validate()` are `invalid_argument` with that message.
  Otherwise the cull runs again with every field of `settings` (cached stages are reused), the
  settings are recorded, and `changed` counts the frames whose effective flag differs from before.
- Jobs: one analysis per shoot and one model download at a time (`job_running` "That is already
  running."). Progress events carry the core's stage names (`scan`, `score`, `faces`, `group`,
  `download`) with `done` 0 when a stage starts. A cancelled job ends with `ok: false` and code
  `cancelled` with the stage's message; `job_cancel` of an unknown or finished job is `not_found`
  "no job {id}". `models_download` of an id the registry does not have is `invalid_argument`
  "unknown model {id}"; it downloads each named model that is not verified, as `keepers models
  download` does.
- `shoot_recent` lists `index.sqlite`'s shoots, `folder_found` true when `root_path` is a folder
  that exists. `shoot_forget` deletes the shoot's cache folder and its index rows, closes it if it
  is open, and never touches the journal; a shoot not in the index is `not_found` "no shoot {id}".
- `settings_get` reads `settings.json` (defaults when missing); `settings_set` checks `threads`
  (0 to 64: "threads must be between 0 and 64") and `cull_defaults` (`validate()`), then writes the
  file, keeping every key it does not know (for example `second_opinion`). The window reads
  `advance_after_flag` from it.
- `KEEPERS_E2E_OPEN=<folder>` (debug builds only) is returned as `AppInfo.open_on_start`, and the
  window opens it at start so the smoke test needs no native dialog. Release builds ignore it.

### Strings

Home: "Open folder…", "Open a folder of photos to start. Keepers never changes your original
files.", drop zone "Drop a folder here", "Recent shoots", badge "folder not found", "Forget".
Models setup: title "Models"; rows "Face and eye checks" (group `faces`) and "Similarity grouping"
(group `similarity`) with the group's total size (`formatMegabytes` of the sum of its models'
`size_bytes`), licence and status ("Installed" when every model is installed, else "Not
installed"); buttons "Download" and "Skip for now"; while downloading a `progressbar`
(`aria-valuenow` = done bytes, `aria-valuemax` = total bytes) with "{done} of {total}" in
`formatMegabytes` and "Cancel"; an error shows the job's `message` and "Try again"; code `offline`
shows "Models need a connection to download. Keepers works without them: faces will not be
checked." Banner (grid, when a `faces` model is not installed): "Face and eye checks are off: the
face models are not installed." with "Download ({size})". Grid: "No frames match these filters."
with "Clear filters"; badge "×{n}"; flag chip text "pick" or "reject" (no chip when unflagged).
Status bar: "{frames} frames · {picks} picks · {rejects} rejects" (`formatCount`), then while a job
runs " · analysing {stage} {done} of {total}" with "Cancel" (`formatCount`; a `download` job reads
" · downloading {done} of {total}" in `formatMegabytes`); "{n} files could not be read" when the shoot has
errors (it opens the list). Loupe: "The preview of this frame could not be read." Compare: "Compare
shows up to 4 frames." Cull panel: "Keep about" (slider 5 to 80, step 5, shown as "{n}%"), "Per
scene" / "Whole shoot", "Focus" (Lenient, Normal, Strict), "Reject closed eyes", "One per burst",
"Grouping" (Loose, Normal, Strict), "{n} decisions changed" ("1 decision changed"), "Updating the
cull…", and when disabled "Available when analysis finishes." Decisions: "Your decision could not be
saved: {message}". Settings: "General", "Models", "Threads" (0 = automatic), "Advance after flag",
"Check for updates".

### Components the tests render

```ts
// views/ModelsSetup.tsx
export function ModelsSetup(props: { onDone?: () => void }): JSX.Element
  // loads api.modelsStatus() on mount; one row per group; Download → api.modelsDownload(the
  // group's ids in registry order); subscribes api.onProgress / api.onJobDone; Cancel →
  // api.cancelJob(job id)
export function ModelsBanner(props: { models: ModelStatus[]; onDownload: () => void }): JSX.Element | null
// views/CullPanel.tsx
export function CullPanel(props: { shootId: string; settings: CullSettings; enabled: boolean;
  onUpdated: (u: CullUpdate) => void }): JSX.Element
  // every control calls api.cullSet(shootId, settings with that field changed) on change; the
  // slider's accessible name is "Keep about"; checkboxes are named by their strings; Focus and
  // Grouping are <select>s named "Focus" and "Grouping"
// views/Grid.tsx
export function NoMatches(props: { onClear: () => void }): JSX.Element
// views/StatusBar.tsx
export function StatusBar(props: { page: { frames: number; picks: number; rejects: number } | null;
  job: ProgressEvent | null; problems: number; onCancel: () => void; onShowProblems: () => void }): JSX.Element
```

DOM hooks for the smoke test: the status bar element has `data-testid="status-bar"`; each grid cell
`data-testid="cell-{frame index}"`; its flag chip `data-testid="flag-chip"`. Keys are read by one
`keydown` listener on `window`, ignored while focus is in an input, select or textarea.

## Out of scope

- Export dialog (07: Ctrl+E only emits `openExport`), accelerator setting (08), second-opinion UI
  (09), style panel (10), update check (11; the setting is stored only). No score, threshold or
  reason is computed in TypeScript.
- Downloading the ONNX Runtime library from the app (installers bring it, 11); a scan that streams
  frames into the grid while it runs (the grid fills when `shoot_open` returns).

## Design notes

- Decisions are sent to the core first; the UI updates from the returned `ChangedFrame[]`, so a
  failed journal write never shows a decision that was not saved ("Your decision could not be saved:
  {message}").
- The smoke test speaks the W3C WebDriver protocol to `tauri-driver` with Node's own `fetch`, so it
  needs no npm package: it starts `tauri-driver`, creates a session whose `tauri:options.application`
  is the debug binary (`KEEPERS_APP`, default `target/debug/keepers-app`), sets `KEEPERS_E2E_OPEN`
  and a fresh `KEEPERS_DATA_DIR` for it with `TAURI_WEBVIEW_AUTOMATION=true` (without it the webview
  refuses automation and the session never starts), reads `[data-testid="status-bar"]`, sends the key through
  the actions endpoint, and counts the `"type":"flag"` lines of the only journal under
  `decisions/`. The CI job installs WebKitWebDriver (`webkitgtk-webdriver`, or `webkit2gtk-driver`
  on older images) and `xvfb` beside Tauri's prerequisites, installs `tauri-driver` with
  `cargo install --locked`, generates the fixtures, builds the window and `keepers-app` (debug),
  and runs `xvfb-run -a node app/e2e/smoke.test.mjs`.
- The smoke binary is a debug build with Tauri's `custom-protocol` feature
  (`cargo build -p keepers-app --features tauri/custom-protocol`): without it a binary loads the
  development server's address instead of the built window. A debug build still honours
  `KEEPERS_E2E_OPEN`, which is made absolute against the working folder.

### Further decisions

- Journal writes: one process-wide lock covers every append, undo, redo and scan record, and a
  journal reads its file again before writing when the file's length changed since it last read or
  wrote it, so a scan's `frames_added` line and a decision never share a `seq`.
- Each open shoot has two locks: a short one for pages, decisions and taking over a result, and one
  held while the pipeline runs (the analysis, `cull_set`, a rescan). They are taken in the order
  shoot list, pipeline, state; the job list is taken last and alone.
- The analysis job resolves settings as `keepers analyse` does, then, under the state lock, reloads
  the journal, reads the faces, records the settings and takes over the result. The result is
  taken over even when recording fails; the job then ends `journal_write_failed`. When the new
  scan matched another shoot, nothing is taken over and the job ends `folder_changed` "The folder
  changed while it was analysed. Open it again."
- `shoot_open` of a folder whose analysis is running returns that job without scanning again;
  otherwise it scans again under the pipeline lock and the scan-only state replaces the old one
  after reading the journal again under the state lock, so a decision taken on the old state
  meanwhile is kept (the analysis then reuses every cache). A `settings.json` that is not valid does not stop the
  opening; the analysis ends with `settings_invalid`.
- `cull_set` runs the cached pipeline with every field of the given settings, `burst_gap_s` and
  `style` included, reloads the journal and records the settings; when recording fails nothing
  changes. `validate()` messages are kept as they are, without the "settings.json is not valid:"
  prefix (for example "burst_gap_s must be within 0 to 60 (got 61)"). `changed` compares
  effective flags by frame id.
- Messages the table leaves open: `shoot_not_open` "no open shoot {id}"; `models_download` without
  ids "no models given"; "flag must be pick, reject or none"; "stars must be between 0 and 5";
  "label must be red, yellow, green, blue, purple or null"; "a decision must be exactly one of
  flag, stars, label, reset or accept_auto" (frame ids are resolved first); a job that stops
  unexpectedly ends `internal` "The job stopped unexpectedly."; in the window an error that is not
  an `ApiError` becomes code `internal`.
- `settings.json`: reading a file that is not valid is `settings_invalid` (the CLI's code and
  message) and the file is never overwritten; values are range-checked on read too. `settings_set`
  refuses "version must be 1 (got {n})", "threads must be between 0 and 64" and "cull_defaults:
  {detail}". The file is written formatted with a final newline, through `settings.json.tmp` and a
  rename; known keys keep their place and unknown ones follow. A changed `threads` applies at the
  next start.
- `{"accept_auto": true}` before the first analysis finished is `not_ready` "Available when
  analysis finishes.": there is no automatic flag yet, so it would freeze "none" as the
  photographer's own flag and hide the cull to come. Every other change works before analysis.
- Filters: `group_only`, `has_faces` and `eyes_closed` narrow only when true. After an analysis a
  frame without scores carries the `not_analysed` reason in its row, its detail and for the
  `reason` filter. Rows of `group_detail` have `group_size` null.
- Jobs are numbered `job-1`, `job-2`, …; a finished job leaves the list before its `job-done` event.
  The end of a stage is not sent as progress. A model download reports one `download` stage in bytes
  over the whole job: from 0 to the summed sizes of the named models not yet verified.
- Images: 404 for a malformed id, a frame not in an open shoot, a missing thumbnail, faces not
  checked or an unknown `n`; 500 with an empty body when the original or the thumbnail cannot be
  read. Every 200 also carries `access-control-allow-origin: *`, and previews
  `access-control-expose-headers: x-keepers-orientation`. Face crops are not rotated (the eye line
  is not stored) and are JPEG quality 90.
- `shoot_forget` closes the shoot first, then cancels its analysis, waits for its pipeline run and
  deletes the cache folder before the index rows (so a failure can be retried); when deleting fails
  the shoot is put back open as it was, unless it was opened again meanwhile. An id that is not 32
  hex digits is `not_found`. A shoot forgotten this way comes back if `index.sqlite` is ever rebuilt
  from the journals. The recent list is ordered by `last_opened` descending, then `shoot_id`.
- Window: Escape from the loupe or compare keeps the selection (only the grid clears it). The grid
  fetches the pages covering the visible rows and the cursor; a position not loaded yet is a grey
  cell and keys on it do nothing. After a decision only the counts are fetched again, so rows do
  not move under the cursor while a filter is on; after a filter, group, cull or job change the old
  rows stay until the new page arrives.
- Cull panel: every change is sent at once; only the newest answer is shown, and when an older
  request finishes last the newest settings are sent again. The panel is enabled when the shoot is
  analysed and no analysis runs.
- Models: the banner's Download fetches the face models with progress in the status bar and starts
  a new analysis when it succeeds, so faces are checked. Models setup shows any download's
  progress, including one started from the banner. Home shows Models setup on a first run (no
  recent shoot and a face model missing).
- Also in the window: Home, Open folder… and Settings buttons in the toolbar, Pick, Reject and
  Unflag buttons in the loupe, each compare pane's composite as returned ("Score 0.83"), and the
  reason codes in the filter's Reason menu. One problem reads "1 file could not be read".

## Acceptance tests

UI logic in `app/src/state/*.test.ts` and `app/src/{format,theme,types}.test.ts` (Vitest);
components in `app/src/views/{views,screens}.test.tsx` and `app/src/api.test.ts` (Testing Library,
`../api` or `invoke` mocked); host tests in
`app/src-tauri/tests/commands.rs` (the generated `tests/fixtures/gen/wedding-mini/`, a fresh data
root per test, `AppConfig::for_data_root`, inputs built with `serde_json::from_value` and results
read through `serde_json::to_value`); the smoke in `app/e2e/smoke.test.mjs`. References: the
keyboard table and reducer rules above, the strings above (PRODUCT §5), and the `wedding-mini/`
fixture's frame count and truth.

1. Keyboard reducer, table-driven: each key in the map from a grid state and from a loupe state gives
   the listed state change and command (for example P in the loupe with advance on gives
   `[setDecision(flag: pick)]` and moves to the next frame; with advance off it stays).
2. 7 on a frame labelled yellow gives `label: null`; 7 on a green frame gives `label: "yellow"`.
3. Shift+→ three times from position 4 selects 4–7; C with that selection opens compare with 4
   frames; C with 5 selected sets the notice "Compare shows up to 4 frames."
4. Filters: flag pick + eyes closed + stars ≥ 2 produce the filter object `{flag:"pick",
   eyes_closed:true, min_stars:2}`; clearing gives `{}`; `NoMatches` shows "No frames match these
   filters." and its **Clear filters** button calls `onClear`.
5. `frames_page` host test on `wedding-mini`: `total` is 40 right after `shoot_open`; after the
   analysis job, `collapse_groups: true` gives 40 minus the collapsed burst members from
   `truth.toml` and a group in `expand` adds its members back; `limit: 501` gives
   `invalid_argument` "limit must be at most 500".
6. Protocol handler: a known thumbnail returns 200 with `image/jpeg` bytes equal to the cache file; an
   unknown frame and a malformed id return 404; the preview response carries
   `x-keepers-orientation` (1 for `wedding-mini`).
7. `decision_set` then `decision_undo` through the host returns the prior decision; a journal made
   read-only on disk gives `journal_write_failed`, and `applyDecision` with a rejecting
   `api.setDecision` returns the rows unchanged and "Your decision could not be saved: …".
8. Cull panel: moving Keep about from 30 to 10 calls `cullSet` with `keep_percent: 10` and shows the
   returned changed count ("{n} decisions changed"); disabled, it shows "Available when analysis
   finishes."; host: `cull_set` before analysis is `not_ready`, and after it returns `changed` and
   the new settings.
9. Serialisation: `app/src/fixtures/types.json` maps each result type name above to one sample
   object of it; the host test checks that every command result and event payload it obtains on
   `wedding-mini` has exactly the keys of its type's sample (recursively into nested objects present
   on both sides, except inside `reason` and `reasons`), and `types.test.ts` that each sample's
   keys equal `TYPE_KEYS` of its type.
10. Theme: a lint test fails on a colour literal (`#` followed by 3 to 8 hex digits, `rgb(`, `rgba(`,
    `hsl(`, `hsla(`) in any `.tsx` or `.css` file under `app/src` other than `theme.css`.
11. Smoke (CI, Ubuntu): the app launches with `KEEPERS_E2E_OPEN=tests/fixtures/gen/wedding-mini`, the
    status bar reads "40 frames" within 60 s, pressing X on the first frame makes its flag chip read
    "reject", and the journal holds one more `flag` line.
12. No-models state: with an empty data directory `models_status` lists every model not installed,
    `shoot_status` after analysis has `faces` "models_missing", and `frames_page` still lists 40
    frames; `ModelsBanner` with a `faces` model not installed shows "Face and eye checks are off:
    the face models are not installed." and renders nothing when they are installed.
13. EXIF line formatter: shutter 0.004, aperture 2.8, ISO 800, focal 85.0 give "1/250 s · f/2.8 ·
    ISO 800 · 85 mm"; shutter 2.0 gives "2 s"; missing values are left out with their separator.
14. Models setup and progress (component tests, `api` mocked): rows show the sizes from
    `models_status` as "4.1 MB"; **Download** calls `modelsDownload` with the group's ids; a progress
    event updates the bar; **Cancel** calls `cancelJob` with the job id.
15. Errors and lists (host): `shoot_open` of a missing folder is `not_a_folder`; `frame_detail`
    of index 40 is `not_found`; `decision_set` with an unknown frame id is `invalid_argument`;
    `decision_undo` with nothing to undo is `nothing_to_undo`; `shoot_recent` lists the opened
    shoot with its 40 frames and `folder_found` true; `shoot_forget` removes it from the list and
    leaves the journal file; `settings_set` with `threads: 65` is `invalid_argument` and a valid
    one keeps an unknown key of `settings.json`.

## Status

Done (2026-12-05)
