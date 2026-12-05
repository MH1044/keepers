// The window's state and the commands that change it. Everything is asked of the core through
// ./api: a decision shows only once the core has written it, and every count, flag and reason on
// screen is one the core returned.
import * as api from '../api'
import type {
  AppInfo,
  ChangedFrame,
  CullUpdate,
  DecisionChange,
  FrameRow,
  JobDone,
  ModelStatus,
  ProgressEvent,
  RecentShoot,
  Settings,
  ShootOpened,
  ShootStatus,
} from '../types'
import { buildFilter, EMPTY_FILTER_UI, type FilterUi } from './filters'
import {
  initialViewState,
  openCompare,
  reduce,
  type Command,
  type GridItem,
  type KeyInput,
  type ViewState,
} from './keyboard'

/** Rows per `frames_page` request: the most the core returns at once. */
export const PAGE_SIZE = 500

export const OFFLINE_TEXT =
  'Models need a connection to download. Keepers works without them: faces will not be checked.'

/** The rows with the decisions of `changed` put in, matched by frame id; other rows are kept as
 * they are (the same objects). */
export function applyChanged(rows: FrameRow[], changed: ChangedFrame[]): FrameRow[] {
  const byId = new Map(changed.map((c) => [c.frame_id, c.decision]))
  return rows.map((row) => {
    const decision = byId.get(row.frame_id)
    return decision ? { ...row, decision } : row
  })
}

/** The message of an ApiError, an Error or anything else thrown. */
export function errorMessage(err: unknown): string {
  if (typeof err === 'object' && err !== null && 'message' in err) {
    return String((err as { message: unknown }).message)
  }
  return String(err)
}

export function decisionErrorText(err: unknown): string {
  return `Your decision could not be saved: ${errorMessage(err)}`
}

/** Sends a decision to the core first; the rows change only with what the core returns. */
export async function applyDecision(
  shootId: string,
  frames: string[],
  change: DecisionChange,
  rows: FrameRow[],
): Promise<{ rows: FrameRow[]; notice: string | null }> {
  try {
    const changed = await api.setDecision(shootId, frames, change)
    return { rows: applyChanged(rows, changed), notice: null }
  } catch (err) {
    return { rows, notice: decisionErrorText(err) }
  }
}

export function toGridItem(row: FrameRow): GridItem {
  return {
    index: row.index,
    frameId: row.frame_id,
    label: row.decision.label,
    group: row.group,
    faces: row.faces ?? 0,
  }
}

/** A grid position whose page has not arrived yet. */
export const PENDING_ITEM: GridItem = { index: -1, frameId: '', label: null, group: null, faces: 0 }

export interface Counts {
  frames: number
  picks: number
  rejects: number
}

export interface StoreState {
  info: AppInfo | null
  models: ModelStatus[]
  settings: Settings | null
  recent: RecentShoot[]
  recentLoaded: boolean
  screen: 'home' | 'shoot'
  opening: boolean
  shoot: ShootOpened | null
  status: ShootStatus | null
  analysisJob: string | null
  job: ProgressEvent | null
  filter: FilterUi
  total: number // grid rows after collapsing groups
  pages: Readonly<Record<number, FrameRow[]>>
  counts: Counts | null // from the latest FramesPage
  view: ViewState
  compareRows: FrameRow[] // rows of a group opened in compare
  revision: number // grows when the core's analysis or cull changed
  notice: string | null
  panel: 'none' | 'settings' | 'problems' | 'export'
  setupDismissed: boolean
}

/** The row at a grid position, when its page has arrived. */
export function rowAt(state: StoreState, position: number): FrameRow | null {
  return state.pages[Math.floor(position / PAGE_SIZE)]?.[position % PAGE_SIZE] ?? null
}

/** The loaded row of a frame, from the grid or from the group in compare. */
export function rowOf(state: StoreState, frameId: string): FrameRow | null {
  const fromCompare = state.compareRows.find((row) => row.frame_id === frameId)
  if (fromCompare) return fromCompare
  for (const rows of Object.values(state.pages)) {
    const row = rows.find((r) => r.frame_id === frameId)
    if (row) return row
  }
  return null
}

function buildItems(total: number, pages: Readonly<Record<number, FrameRow[]>>): GridItem[] {
  const items = new Array<GridItem>(total)
  for (let position = 0; position < total; position++) {
    const row = pages[Math.floor(position / PAGE_SIZE)]?.[position % PAGE_SIZE]
    items[position] = row ? toGridItem(row) : PENDING_ITEM
  }
  return items
}

function withItems(view: ViewState, items: GridItem[]): ViewState {
  const last = Math.max(0, items.length - 1)
  return {
    ...view,
    items,
    cursor: Math.min(view.cursor, last),
    anchor: view.anchor === null ? null : Math.min(view.anchor, last),
    selection: view.selection.filter((p) => p < items.length),
  }
}

export class Store {
  private state: StoreState = {
    info: null,
    models: [],
    settings: null,
    recent: [],
    recentLoaded: false,
    screen: 'home',
    opening: false,
    shoot: null,
    status: null,
    analysisJob: null,
    job: null,
    filter: EMPTY_FILTER_UI,
    total: 0,
    pages: {},
    counts: null,
    view: initialViewState([], 1, true),
    compareRows: [],
    revision: 0,
    notice: null,
    panel: 'none',
    setupDismissed: false,
  }
  private listeners = new Set<() => void>()
  private started = 0 // grows on every start and stop; answers to an older start are dropped
  private unlisteners: (() => void)[] = []
  private generation = 0 // grows with every reload of the grid's pages
  private pagesGeneration = -1 // the generation the pages on screen belong to
  private requested = new Set<number>()
  private visible = { first: 0, last: 0 }
  private jobStages = new Map<string, string>()
  private downloadJob: string | null = null

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
  }

  getState = (): StoreState => this.state

  private set(patch: Partial<StoreState>): void {
    this.state = { ...this.state, ...patch }
    this.listeners.forEach((listener) => listener())
  }

  private fail = (err: unknown): void => {
    this.set({ notice: errorMessage(err) })
  }

  private current(shootId: string): boolean {
    return this.state.shoot?.shoot_id === shootId
  }

  /** Reads the app's state from the core and listens to its events. */
  start = (): void => {
    const started = ++this.started
    const live = () => started === this.started
    api
      .appInfo()
      .then((info) => {
        if (!live()) return
        this.set({ info, models: info.models })
        if (info.open_on_start) this.openPath(info.open_on_start)
      })
      .catch((err) => live() && this.fail(err))
    api
      .settingsGet()
      .then((settings) => live() && this.settingsSaved(settings))
      .catch((err) => live() && this.fail(err))
    api
      .recentShoots()
      .then((recent) => live() && this.set({ recent, recentLoaded: true }))
      .catch((err) => live() && this.fail(err))
    const keep = (pending: Promise<() => void>) => {
      pending
        .then((unlisten) => (live() ? this.unlisteners.push(unlisten) : unlisten()))
        .catch((err) => live() && this.fail(err))
    }
    keep(api.onProgress(this.progress))
    keep(api.onJobDone(this.jobDone))
    keep(api.onDropFolder((path) => this.openPath(path)))
  }

  stop = (): void => {
    this.started++
    this.unlisteners.forEach((unlisten) => unlisten())
    this.unlisteners = []
  }

  // Keys

  keyDown = (key: KeyInput): void => {
    const { state: view, commands } = reduce(this.state.view, key)
    this.set({ view, notice: null })
    commands.forEach((command) => this.run(command))
    this.ensurePages()
  }

  private run(command: Command): void {
    switch (command.type) {
      case 'setDecision':
        this.decide(command.frames, command.change)
        return
      case 'undo':
      case 'redo':
        this.undoRedo(command.type)
        return
      case 'compareGroup':
        this.compareGroup(command.group)
        return
      case 'toggleGroup':
        this.reload()
        return
      case 'openFolder':
        this.openFolder()
        return
      case 'openExport':
        // The export dialog, over the open shoot.
        if (this.state.screen === 'shoot' && this.state.shoot) this.set({ panel: 'export' })
        return
    }
  }

  private async decide(frameIds: string[], change: DecisionChange): Promise<void> {
    const shoot = this.state.shoot
    const frames = frameIds.filter((id) => id !== '')
    if (!shoot || frames.length === 0) return
    const loaded = Object.values(this.state.pages).flat()
    const known = new Set(loaded.map((row) => row.frame_id))
    const before = [...loaded, ...this.state.compareRows.filter((r) => !known.has(r.frame_id))]
    const result = await applyDecision(shoot.shoot_id, frames, change, before)
    if (!this.current(shoot.shoot_id)) return
    if (result.notice !== null) {
      this.set({ notice: result.notice })
      return
    }
    const changed = result.rows
      .filter((row, i) => row !== before[i])
      .map((row) => ({ index: row.index, frame_id: row.frame_id, decision: row.decision }))
    this.applyChanges(changed)
  }

  private undoRedo(which: 'undo' | 'redo'): void {
    const shoot = this.state.shoot
    if (!shoot) return
    const request = which === 'undo' ? api.undo(shoot.shoot_id) : api.redo(shoot.shoot_id)
    request
      .then((changed) => this.current(shoot.shoot_id) && this.applyChanges(changed))
      .catch(this.fail)
  }

  private applyChanges(changed: ChangedFrame[]): void {
    if (changed.length === 0) return
    const pages: Record<number, FrameRow[]> = {}
    for (const [page, rows] of Object.entries(this.state.pages)) {
      pages[Number(page)] = applyChanged(rows, changed)
    }
    const labels = new Map(changed.map((c) => [c.frame_id, c.decision.label]))
    const view = this.state.view
    const compare = view.compare.map((item) =>
      labels.has(item.frameId) ? { ...item, label: labels.get(item.frameId) ?? null } : item,
    )
    this.set({
      pages,
      compareRows: applyChanged(this.state.compareRows, changed),
      view: withItems({ ...view, compare }, buildItems(this.state.total, pages)),
    })
    this.refreshCounts()
  }

  private compareGroup(group: string): void {
    const shoot = this.state.shoot
    if (!shoot) return
    api
      .groupDetail(shoot.shoot_id, group)
      .then((detail) => {
        if (!this.current(shoot.shoot_id) || detail.rows.length < 2) return
        this.set({
          view: openCompare(this.state.view, detail.rows.map(toGridItem)),
          compareRows: detail.rows,
        })
      })
      .catch(this.fail)
  }

  // Opening a shoot

  openFolder = (): void => {
    api
      .pickFolder()
      .then((path) => {
        if (path !== null) this.openPath(path)
      })
      .catch(this.fail)
  }

  openPath = (path: string): void => {
    this.set({ opening: true, notice: null })
    api
      .openShoot(path)
      .then((opened) => {
        this.generation++
        this.pagesGeneration = -1
        this.requested = new Set()
        this.visible = { first: 0, last: 0 }
        const view = this.state.view
        this.set({
          screen: 'shoot',
          opening: false,
          shoot: opened,
          status: null,
          analysisJob: opened.job_id,
          filter: EMPTY_FILTER_UI,
          total: 0,
          pages: {},
          counts: null,
          view: initialViewState([], view.columns, view.advance),
          compareRows: [],
          revision: this.state.revision + 1,
          panel: 'none',
        })
        this.refreshStatus()
        this.ensurePages()
        this.refreshRecent()
      })
      .catch((err) => this.set({ opening: false, notice: errorMessage(err) }))
  }

  forget = (shootId: string): void => {
    api
      .forgetShoot(shootId)
      .then(() => this.refreshRecent())
      .catch(this.fail)
  }

  goHome = (): void => {
    this.set({ screen: 'home', panel: 'none', notice: null })
    this.refreshRecent()
  }

  private refreshRecent(): void {
    api
      .recentShoots()
      .then((recent) => this.set({ recent, recentLoaded: true }))
      .catch(this.fail)
  }

  private refreshStatus(): void {
    const shoot = this.state.shoot
    if (!shoot) return
    api
      .shootStatus(shoot.shoot_id)
      .then((status) => {
        if (this.current(shoot.shoot_id)) this.set({ status, analysisJob: status.job_id })
      })
      .catch(this.fail)
  }

  // The grid's pages

  /** The grid positions on screen; the pages that hold them are fetched. */
  setVisibleRange = (first: number, last: number): void => {
    this.visible = { first, last }
    this.ensurePages()
  }

  private ensurePages(): void {
    const shoot = this.state.shoot
    if (!shoot) return
    // The visible rows, and the cursor with the next frame for the loupe, which moves without
    // the grid. Page 0 is always fetched: it tells how many rows there are.
    const { first, last } = this.visible
    const cursor = this.state.view.cursor
    const lastPage = Math.max(0, Math.floor((this.state.total - 1) / PAGE_SIZE))
    const wanted = new Set<number>()
    for (let p = Math.floor(first / PAGE_SIZE); p <= Math.floor(last / PAGE_SIZE); p++)
      wanted.add(p)
    wanted.add(Math.floor(cursor / PAGE_SIZE))
    wanted.add(Math.floor((cursor + 1) / PAGE_SIZE))
    for (const page of wanted) {
      if (page > lastPage || this.requested.has(page)) continue
      this.requested.add(page)
      this.loadPage(shoot.shoot_id, page, this.generation)
    }
  }

  private loadPage(shootId: string, page: number, generation: number): void {
    const filter = buildFilter(this.state.filter)
    api
      .framesPage(shootId, page * PAGE_SIZE, PAGE_SIZE, filter, true, this.state.view.expanded)
      .then((result) => {
        if (generation !== this.generation || !this.current(shootId)) return
        const pages =
          this.pagesGeneration === generation
            ? { ...this.state.pages, [page]: result.rows }
            : { [page]: result.rows }
        this.pagesGeneration = generation
        this.set({
          pages,
          total: result.total,
          counts: { frames: result.frames, picks: result.picks, rejects: result.rejects },
          view: withItems(this.state.view, buildItems(result.total, pages)),
        })
        this.ensurePages()
      })
      .catch((err) => {
        if (generation === this.generation) this.requested.delete(page)
        this.fail(err)
      })
  }

  /** Fetches the visible pages again; the rows on screen stay until the new ones arrive. */
  private reload(): void {
    this.generation++
    this.requested = new Set()
    this.ensurePages()
  }

  // A decision changes the counts but not the rows on screen, which stay where they are.
  private refreshCounts(): void {
    const shoot = this.state.shoot
    if (!shoot) return
    const filter = buildFilter(this.state.filter)
    api
      .framesPage(shoot.shoot_id, 0, 1, filter, true, this.state.view.expanded)
      .then((result) => {
        if (!this.current(shoot.shoot_id)) return
        this.set({
          counts: { frames: result.frames, picks: result.picks, rejects: result.rejects },
        })
      })
      .catch(this.fail)
  }

  // Controls

  setFilter = (filter: FilterUi): void => {
    this.set({ filter, view: { ...this.state.view, cursor: 0, anchor: null, selection: [] } })
    this.reload()
  }

  clearFilters = (): void => this.setFilter(EMPTY_FILTER_UI)

  setColumns = (columns: number): void => {
    const view = this.state.view
    if (columns >= 1 && columns !== view.columns) this.set({ view: { ...view, columns } })
  }

  setCursor = (position: number): void => {
    this.set({ view: { ...this.state.view, cursor: position, anchor: null, selection: [] } })
  }

  openLoupe = (position: number): void => {
    const view = this.state.view
    this.set({ view: { ...view, cursor: position, view: 'loupe', zoom: 'fit', face: null } })
    this.ensurePages()
  }

  cullUpdated = (update: CullUpdate): void => {
    const status = this.state.status
    if (status) {
      this.set({ status: { ...status, settings: update.settings, summary: update.summary } })
    }
    this.set({ revision: this.state.revision + 1 })
    this.reload()
  }

  settingsSaved = (settings: Settings): void => {
    this.set({ settings, view: { ...this.state.view, advance: settings.advance_after_flag } })
  }

  openPanel = (panel: 'settings' | 'problems'): void => this.set({ panel })

  closePanel = (): void => this.set({ panel: 'none' })

  dismissSetup = (): void => this.set({ setupDismissed: true })

  // Jobs

  cancelJob = (): void => {
    const job = this.state.job
    if (job) api.cancelJob(job.job_id).catch(this.fail)
  }

  /** The face models, from the banner; progress shows in the status bar. */
  downloadFaceModels = (): void => {
    const faces = this.state.models.filter((m) => m.group === 'faces')
    const total = faces.reduce((sum, m) => sum + m.size_bytes, 0)
    api
      .modelsDownload(faces.map((m) => m.id))
      .then(({ job_id }) => {
        this.downloadJob = job_id
        this.jobStages.set(job_id, 'download')
        if (this.state.job === null) {
          this.set({ job: { job_id, stage: 'download', done: 0, total } })
        }
      })
      .catch(this.fail)
  }

  private progress = (event: ProgressEvent): void => {
    this.jobStages.set(event.job_id, event.stage)
    // An export shows its progress in the export dialog, not in the status bar.
    if (event.stage === 'export') return
    this.set({ job: event })
  }

  private jobDone = (event: JobDone): void => {
    const download = this.jobStages.get(event.job_id) === 'download'
    // The export dialog shows how its job ended.
    const exported =
      this.jobStages.get(event.job_id) === 'export' || (event.export ?? null) !== null
    const fromBanner = event.job_id === this.downloadJob
    this.jobStages.delete(event.job_id)
    if (fromBanner) this.downloadJob = null
    const patch: Partial<StoreState> = {}
    if (this.state.job?.job_id === event.job_id) patch.job = null
    if (this.state.analysisJob === event.job_id) patch.analysisJob = null
    const shown = !download || fromBanner
    if (!event.ok && event.error && event.error.code !== 'cancelled' && shown && !exported) {
      patch.notice = event.error.code === 'offline' ? OFFLINE_TEXT : event.error.message
    }
    this.set(patch)
    api
      .modelsStatus()
      .then((models) => this.set({ models }))
      .catch(this.fail)
    const shoot = this.state.shoot
    if (!shoot) return
    this.refreshStatus()
    this.set({ revision: this.state.revision + 1 })
    this.reload()
    // With new models the shoot is analysed again, so faces are checked and groups use them.
    if (download && event.ok && this.state.analysisJob === null) {
      api
        .startAnalysis(shoot.shoot_id)
        .then(({ job_id }) => this.current(shoot.shoot_id) && this.set({ analysisJob: job_id }))
        .catch((err) => {
          // An analysis already running has the models' results from its next stage on.
          if ((err as { code?: string }).code !== 'job_running') this.fail(err)
        })
    }
  }
}
