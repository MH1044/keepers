// The shapes the core returns through the Tauri commands, with the core's own field names. A key
// that may be null is typed `| null`; every key is always present. The window renders these
// values as they are: it never computes a score, a threshold or a reason of its own.

export type Flag = 'pick' | 'reject' | 'none'
export type Label = 'red' | 'yellow' | 'green' | 'blue' | 'purple'
export type FocusLevel = 'lenient' | 'normal' | 'strict'
export type Strictness = 'loose' | 'normal' | 'strict'
export type EyeState = 'open' | 'closed' | 'uncertain' | 'too_small'

export interface ApiError {
  code: string
  message: string
}

export interface AppInfo {
  version: string
  models: ModelStatus[]
  accelerators: string[]
  open_on_start: string | null
}

export interface ModelStatus {
  id: string
  task: string
  group: 'faces' | 'similarity'
  size_bytes: number
  installed: boolean
  verified: boolean
  licence: string
}

export interface ShootOpened {
  shoot_id: string
  name: string
  frame_count: number
  matched: 'new' | 'existing'
  job_id: string | null
}

export interface RecentShoot {
  shoot_id: string
  name: string
  root_path: string | null
  frame_count: number
  last_opened: string
  folder_found: boolean
}

export interface ShootStatus {
  shoot_id: string
  name: string
  root_path: string
  frame_count: number
  analysed: boolean
  job_id: string | null
  faces: string | null
  similarity: string | null
  grouping: 'clip' | 'hash_only' | null
  read_only: boolean
  errors: FileProblem[]
  summary: CullSummary
  settings: CullSettings
}

export interface FileProblem {
  path: string
  code: string
  message: string
}

export interface CullSummary {
  frames: number
  pick: number
  reject: number
  none: number
  user_decisions: number
}

export interface FramesPage {
  total: number
  frames: number
  picks: number
  rejects: number
  rows: FrameRow[]
}

export interface FrameRow {
  index: number
  frame_id: string
  path: string
  decision: FrameDecision
  auto_flag: Flag
  reason: Reason | null
  group: string | null
  group_size: number | null
  best: boolean
  faces: number | null
  eyes_closed: number | null
  thumb: boolean
}

export interface FrameDecision {
  flag: Flag
  stars: number
  label: Label | null
  source: 'auto' | 'user'
}

/** A reason also carries its own numbers and names (`group`, `best`, `percent`, …); the window
 * shows only its `text`, so only `code` and `text` are declared. */
export interface Reason {
  code: string
  text: string
}

export interface AutoDecision {
  flag: Flag
  reasons: Reason[]
}

export interface FrameDetail {
  index: number
  frame_id: string
  path: string
  exif: Exif
  orientation: number
  preview_width: number
  preview_height: number
  decision: FrameDecision
  auto: AutoDecision | null
  components: Components | null
  composite: number | null
  group: string | null
  scene: string | null
  faces: FaceBox[] | null
}

export interface Exif {
  make: string | null
  model: string | null
  lens: string | null
  capture_time: string | null
  focal_mm: number | null
  shutter_s: number | null
  aperture: number | null
  iso: number | null
}

export interface Components {
  focus: number
  exposure: number
  eyes: number
  face_focus: number | null
}

export interface FaceBox {
  n: number
  x: number
  y: number
  w: number
  h: number
  eyes: EyeState
  sharpness: number | null
}

export interface GroupDetail {
  group_id: string
  members: number[]
  best: number | null
  rows: FrameRow[]
}

export interface ChangedFrame {
  index: number
  frame_id: string
  decision: FrameDecision
}

export interface CullSettings {
  version: number
  mode: 'keep_percent' | 'threshold'
  keep_percent: number
  min_composite: number
  per: 'scene' | 'shoot'
  one_per_group: boolean
  reject_closed_eyes: boolean
  focus: FocusLevel
  reject_exposure: boolean
  strictness: Strictness
  burst_gap_s: number
  style: boolean
}

export interface CullUpdate {
  settings: CullSettings
  summary: CullSummary
  changed: number
}

export interface Settings {
  version: number
  threads: number
  advance_after_flag: boolean
  update_check: boolean
  cull_defaults: CullSettings
}

export interface JobStarted {
  job_id: string
}

/** The `keepers://progress` event. */
export interface ProgressEvent {
  job_id: string
  stage: string
  done: number
  total: number
}

/** The `keepers://job-done` event; `export` is the report of an export job, else null. */
export interface JobDone {
  job_id: string
  ok: boolean
  error: ApiError | null
  export: ExportReport | null
}

export type ExportTarget = 'lightroom' | 'captureone' | 'darktable'
export type ExportSelection = 'picks' | 'picks-and-rejects' | 'all' | `stars:${number}`

/** The options of `export_plan` (an argument type): every key always present; `reject_as` and
 * `sidecars` null take the editor's and the transfer's defaults. */
export interface ExportOptions {
  target: ExportTarget
  selection: ExportSelection
  unrated_pick_stars: number
  reject_as: 'rating' | 'red' | 'none' | null
  copy_to: string | null
  move_to: string | null
  rejects_to: string | null
  sidecars: 'source' | 'destination' | 'both' | null
}

/** A frame the plan writes nothing for: `embedded_only`, `sidecar_name_conflict` or
 * `sidecar_unreadable`. */
export interface ExportConflict {
  path: string
  code: string
  message: string
}

/** What an export would do: `export_plan`'s result. */
export interface ExportPlan {
  plan_id: string
  target: ExportTarget
  selection: ExportSelection
  frames: number
  sidecars_new: number
  sidecars_merged: number
  backups: number
  embedded_only: number
  conflicts: ExportConflict[]
  copies: number
  moves: number
  bytes: number
  destination: string | null
  summary: string
}

export interface ExportSkip {
  path: string
  code: string
}

export interface ExportFileError {
  path: string
  code: string
  message: string
}

/** What an export did: the `export` of its job-done event. */
export interface ExportReport {
  export_id: string
  written: number
  merged: number
  backed_up: number
  copied: number
  moved: number
  skipped: ExportSkip[]
  errors: ExportFileError[]
  cancelled: boolean
}

/** What `export_undo` did. */
export interface UndoReport {
  export_id: string
  restored: number
  removed: number
  moved_back: number
  errors: ExportFileError[]
}

/** The `frames_page` filter: an absent key does not filter. */
export interface Filter {
  flag?: Flag
  min_stars?: number
  label?: Label
  reason?: string
  group_only?: boolean
  has_faces?: boolean
  eyes_closed?: boolean
}

/** Exactly one change per `decision_set`. */
export type DecisionChange =
  | { flag: Flag }
  | { stars: number }
  | { label: Label | null }
  | { reset: true }
  | { accept_auto: true }

// Each list below must name exactly the keys of its interface: a missing key fails the type
// check through `missing`, an unknown one through the element type.
type MissingKeys<T, K extends readonly PropertyKey[]> = Exclude<keyof T, K[number]>

function keysOf<T>() {
  return <const K extends readonly (keyof T & string)[]>(
    keys: K & ([MissingKeys<T, K>] extends [never] ? unknown : { missing: MissingKeys<T, K> }),
  ): readonly string[] => keys
}

/** The field names of every result type, by type name. */
export const TYPE_KEYS: Record<string, readonly string[]> = {
  ApiError: keysOf<ApiError>()(['code', 'message']),
  AppInfo: keysOf<AppInfo>()(['version', 'models', 'accelerators', 'open_on_start']),
  ModelStatus: keysOf<ModelStatus>()([
    'id',
    'task',
    'group',
    'size_bytes',
    'installed',
    'verified',
    'licence',
  ]),
  ShootOpened: keysOf<ShootOpened>()(['shoot_id', 'name', 'frame_count', 'matched', 'job_id']),
  RecentShoot: keysOf<RecentShoot>()([
    'shoot_id',
    'name',
    'root_path',
    'frame_count',
    'last_opened',
    'folder_found',
  ]),
  ShootStatus: keysOf<ShootStatus>()([
    'shoot_id',
    'name',
    'root_path',
    'frame_count',
    'analysed',
    'job_id',
    'faces',
    'similarity',
    'grouping',
    'read_only',
    'errors',
    'summary',
    'settings',
  ]),
  FileProblem: keysOf<FileProblem>()(['path', 'code', 'message']),
  CullSummary: keysOf<CullSummary>()(['frames', 'pick', 'reject', 'none', 'user_decisions']),
  FramesPage: keysOf<FramesPage>()(['total', 'frames', 'picks', 'rejects', 'rows']),
  FrameRow: keysOf<FrameRow>()([
    'index',
    'frame_id',
    'path',
    'decision',
    'auto_flag',
    'reason',
    'group',
    'group_size',
    'best',
    'faces',
    'eyes_closed',
    'thumb',
  ]),
  FrameDecision: keysOf<FrameDecision>()(['flag', 'stars', 'label', 'source']),
  Reason: keysOf<Reason>()(['code', 'text']),
  FrameDetail: keysOf<FrameDetail>()([
    'index',
    'frame_id',
    'path',
    'exif',
    'orientation',
    'preview_width',
    'preview_height',
    'decision',
    'auto',
    'components',
    'composite',
    'group',
    'scene',
    'faces',
  ]),
  Exif: keysOf<Exif>()([
    'make',
    'model',
    'lens',
    'capture_time',
    'focal_mm',
    'shutter_s',
    'aperture',
    'iso',
  ]),
  Components: keysOf<Components>()(['focus', 'exposure', 'eyes', 'face_focus']),
  FaceBox: keysOf<FaceBox>()(['n', 'x', 'y', 'w', 'h', 'eyes', 'sharpness']),
  GroupDetail: keysOf<GroupDetail>()(['group_id', 'members', 'best', 'rows']),
  ChangedFrame: keysOf<ChangedFrame>()(['index', 'frame_id', 'decision']),
  CullSettings: keysOf<CullSettings>()([
    'version',
    'mode',
    'keep_percent',
    'min_composite',
    'per',
    'one_per_group',
    'reject_closed_eyes',
    'focus',
    'reject_exposure',
    'strictness',
    'burst_gap_s',
    'style',
  ]),
  CullUpdate: keysOf<CullUpdate>()(['settings', 'summary', 'changed']),
  Settings: keysOf<Settings>()([
    'version',
    'threads',
    'advance_after_flag',
    'update_check',
    'cull_defaults',
  ]),
  JobStarted: keysOf<JobStarted>()(['job_id']),
  ProgressEvent: keysOf<ProgressEvent>()(['job_id', 'stage', 'done', 'total']),
  JobDone: keysOf<JobDone>()(['job_id', 'ok', 'error', 'export']),
  ExportPlan: keysOf<ExportPlan>()([
    'plan_id',
    'target',
    'selection',
    'frames',
    'sidecars_new',
    'sidecars_merged',
    'backups',
    'embedded_only',
    'conflicts',
    'copies',
    'moves',
    'bytes',
    'destination',
    'summary',
  ]),
  ExportConflict: keysOf<ExportConflict>()(['path', 'code', 'message']),
  ExportReport: keysOf<ExportReport>()([
    'export_id',
    'written',
    'merged',
    'backed_up',
    'copied',
    'moved',
    'skipped',
    'errors',
    'cancelled',
  ]),
  ExportSkip: keysOf<ExportSkip>()(['path', 'code']),
  ExportFileError: keysOf<ExportFileError>()(['path', 'code', 'message']),
  UndoReport: keysOf<UndoReport>()(['export_id', 'restored', 'removed', 'moved_back', 'errors']),
}
