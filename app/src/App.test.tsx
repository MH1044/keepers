import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import App from './App'
import type {
  CullSettings,
  ExportPlan,
  ExportReport,
  FrameRow,
  FramesPage,
  JobDone,
  ProgressEvent,
  ShootStatus,
} from './types'

const SHOOT = 'c88d5fcfffcfe2db1c417d29b322542d'

const SETTINGS: CullSettings = {
  version: 1,
  mode: 'keep_percent',
  keep_percent: 30,
  min_composite: 0.6,
  per: 'scene',
  one_per_group: true,
  reject_closed_eyes: true,
  focus: 'normal',
  reject_exposure: false,
  strictness: 'normal',
  burst_gap_s: 2,
  style: false,
}

function frameId(index: number): string {
  return index.toString(16).padStart(32, '0')
}

const ROWS: FrameRow[] = Array.from({ length: 40 }, (_, index) => ({
  index,
  frame_id: frameId(index),
  path: `IMG_${String(index + 1).padStart(4, '0')}.JPG`,
  decision: { flag: 'none', stars: 0, label: null, source: 'auto' },
  auto_flag: 'none',
  reason: null,
  group: null,
  group_size: null,
  best: false,
  faces: null,
  eyes_closed: null,
  thumb: true,
}))

const STATUS: ShootStatus = {
  shoot_id: SHOOT,
  name: 'wedding-mini',
  root_path: '/photos/wedding-mini',
  frame_count: 40,
  analysed: false,
  job_id: 'job-1',
  faces: null,
  similarity: null,
  grouping: null,
  read_only: false,
  errors: [],
  summary: { frames: 40, pick: 0, reject: 0, none: 40, user_decisions: 0 },
  settings: SETTINGS,
}

const api = vi.hoisted(() => ({
  appInfo: vi.fn(),
  settingsGet: vi.fn(),
  recentShoots: vi.fn(),
  forgetShoot: vi.fn(),
  openShoot: vi.fn(),
  shootStatus: vi.fn(),
  framesPage: vi.fn(),
  setDecision: vi.fn(),
  modelsStatus: vi.fn(),
  onProgress: vi.fn(),
  onJobDone: vi.fn(),
  onDropFolder: vi.fn(),
  pickFolder: vi.fn(),
  cancelJob: vi.fn(),
  exportPlan: vi.fn(),
  exportRun: vi.fn(),
  exportUndo: vi.fn(),
  imageUrl: vi.fn(
    (kind: string, shoot: string, frame: string) => `test://${kind}/${shoot}/${frame}`,
  ),
}))

vi.mock('./api', () => api)

function page(offset: number, limit: number): FramesPage {
  return { total: 40, frames: 40, picks: 0, rejects: 0, rows: ROWS.slice(offset, offset + limit) }
}

// jsdom lays nothing out; the grid needs a size to show any cells.
const sized = ['clientWidth', 'clientHeight'] as const
beforeAll(() => {
  Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, value: 800 })
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, value: 600 })
})
afterAll(() => {
  sized.forEach((key) => delete (HTMLElement.prototype as unknown as Record<string, unknown>)[key])
})

beforeEach(() => {
  api.appInfo.mockResolvedValue({
    version: '0.1.0',
    models: [],
    accelerators: ['cpu'],
    open_on_start: null,
  })
  api.settingsGet.mockResolvedValue({
    version: 1,
    threads: 0,
    advance_after_flag: true,
    update_check: false,
    cull_defaults: SETTINGS,
  })
  api.recentShoots.mockResolvedValue([])
  api.forgetShoot.mockResolvedValue(undefined)
  api.openShoot.mockResolvedValue({
    shoot_id: SHOOT,
    name: 'wedding-mini',
    frame_count: 40,
    matched: 'new',
    job_id: 'job-1',
  })
  api.shootStatus.mockResolvedValue(STATUS)
  api.framesPage.mockImplementation(async (_shoot: string, offset: number, limit: number) =>
    page(offset, limit),
  )
  api.modelsStatus.mockResolvedValue([])
  api.onProgress.mockResolvedValue(() => {})
  api.onJobDone.mockResolvedValue(() => {})
  api.onDropFolder.mockResolvedValue(() => {})
  api.pickFolder.mockResolvedValue(null)
})

afterEach(() => {
  cleanup()
  vi.clearAllMocks()
})

describe('App at start', () => {
  it('shows Home with the empty-state sentence, Open folder… and the drop zone', async () => {
    render(<App />)
    expect(
      await screen.findByText(
        'Open a folder of photos to start. Keepers never changes your original files.',
      ),
    ).toBeDefined()
    expect(screen.getByRole('button', { name: 'Open folder…' })).toBeDefined()
    expect(screen.getByText('Drop a folder here')).toBeDefined()
    expect(api.openShoot).not.toHaveBeenCalled()
  })

  it('lists recent shoots, marks a missing folder and forgets a shoot', async () => {
    api.recentShoots.mockResolvedValue([
      {
        shoot_id: SHOOT,
        name: 'wedding-mini',
        root_path: null,
        frame_count: 2412,
        last_opened: '2026-06-13T21:09:47Z',
        folder_found: false,
      },
    ])
    render(<App />)
    const recent = await screen.findByRole('region', { name: 'Recent shoots' })
    expect(within(recent).getByText('wedding-mini')).toBeDefined()
    expect(within(recent).getByText('2,412 frames')).toBeDefined()
    expect(within(recent).getByText('folder not found')).toBeDefined()
    fireEvent.click(within(recent).getByRole('button', { name: 'Forget' }))
    expect(api.forgetShoot).toHaveBeenCalledWith(SHOOT)
  })

  it('opens the folder named by open_on_start and shows the grid and the status bar', async () => {
    api.appInfo.mockResolvedValue({
      version: '0.1.0',
      models: [],
      accelerators: ['cpu'],
      open_on_start: '/photos/wedding-mini',
    })
    render(<App />)
    const bar = await screen.findByTestId('status-bar')
    expect(api.openShoot).toHaveBeenCalledWith('/photos/wedding-mini')
    expect(await within(bar).findByText(/^40 frames · 0 picks · 0 rejects/)).toBeDefined()
    expect(await screen.findByTestId('cell-0')).toBeDefined()
    expect(within(screen.getByTestId('cell-0')).queryByTestId('flag-chip')).toBeNull()
    // Grouped rows are asked for collapsed, 500 at most.
    expect(api.framesPage).toHaveBeenCalledWith(SHOOT, 0, 500, {}, true, [])
  })
})

describe('Decisions from the keyboard', () => {
  async function openShoot() {
    api.appInfo.mockResolvedValue({
      version: '0.1.0',
      models: [],
      accelerators: ['cpu'],
      open_on_start: '/photos/wedding-mini',
    })
    render(<App />)
    await screen.findByTestId('cell-0')
  }

  it('X rejects the current frame once the core has saved it', async () => {
    api.setDecision.mockResolvedValue([
      {
        index: 0,
        frame_id: frameId(0),
        decision: { flag: 'reject', stars: 0, label: null, source: 'user' },
      },
    ])
    await openShoot()
    await act(async () => {
      fireEvent.keyDown(window, { key: 'x' })
    })
    expect(api.setDecision).toHaveBeenCalledWith(SHOOT, [frameId(0)], { flag: 'reject' })
    const chip = await within(screen.getByTestId('cell-0')).findByTestId('flag-chip')
    expect(chip.textContent).toBe('reject')
  })

  it('a decision the core could not save is not shown, and says why', async () => {
    api.setDecision.mockRejectedValue({ code: 'journal_write_failed', message: 'disk full' })
    await openShoot()
    await act(async () => {
      fireEvent.keyDown(window, { key: 'p' })
    })
    expect(await screen.findByText('Your decision could not be saved: disk full')).toBeDefined()
    expect(within(screen.getByTestId('cell-0')).queryByTestId('flag-chip')).toBeNull()
  })

  it('ignores keys typed into a form control', async () => {
    await openShoot()
    const select = screen.getByRole('combobox', { name: 'Flag' })
    select.focus()
    fireEvent.keyDown(select, { key: 'x' })
    expect(api.setDecision).not.toHaveBeenCalled()
  })
})

// docs/modules/07-export.md, Window: Ctrl+E opens the export dialog over an open shoot, Escape
// closes it only when nothing runs, export progress shows in the dialog and not in the status bar,
// and Ctrl+E is in the shortcut list.
describe('The export dialog in the window', () => {
  const PLAN: ExportPlan = {
    plan_id: '3f2a9c41d07b8e65',
    target: 'lightroom',
    selection: 'picks',
    frames: 2,
    sidecars_new: 1,
    sidecars_merged: 1,
    backups: 1,
    embedded_only: 0,
    conflicts: [],
    copies: 0,
    moves: 0,
    bytes: 0,
    destination: null,
    summary: 'Will write 1 new sidecars and update 1 (backing up 1). No original file is changed.',
  }

  const REPORT: ExportReport = {
    export_id: 'c88d5fcf-0001',
    written: 1,
    merged: 1,
    backed_up: 1,
    copied: 0,
    moved: 0,
    skipped: [],
    errors: [],
    cancelled: false,
  }

  // Every handler subscribed with api.onProgress and api.onJobDone, the store's and the dialog's.
  const listeners: {
    progress: ((e: ProgressEvent) => void)[]
    done: ((e: JobDone) => void)[]
  } = { progress: [], done: [] }

  beforeEach(() => {
    listeners.progress = []
    listeners.done = []
    api.onProgress.mockImplementation(async (handler: (e: ProgressEvent) => void) => {
      listeners.progress.push(handler)
      return () => {}
    })
    api.onJobDone.mockImplementation(async (handler: (e: JobDone) => void) => {
      listeners.done.push(handler)
      return () => {}
    })
    api.cancelJob.mockResolvedValue(undefined)
    api.exportPlan.mockResolvedValue(PLAN)
    api.exportRun.mockResolvedValue({ job_id: 'job-9' })
  })

  function pressCtrlE() {
    fireEvent.keyDown(window, { key: 'e', ctrlKey: true })
  }

  async function openShoot() {
    api.appInfo.mockResolvedValue({
      version: '0.1.0',
      models: [],
      accelerators: ['cpu'],
      open_on_start: '/photos/wedding-mini',
    })
    render(<App />)
    await screen.findByTestId('cell-0')
  }

  // Opens the dialog with Ctrl+E, plans with the default options and starts the export.
  async function startExport(): Promise<HTMLElement> {
    await act(async () => {
      pressCtrlE()
    })
    const dialog = await screen.findByRole('dialog', { name: 'Export' })
    await act(async () => {
      fireEvent.click(within(dialog).getByRole('button', { name: 'Preview' }))
    })
    expect(api.exportPlan).toHaveBeenCalledWith(SHOOT, expect.anything())
    const exportButton = within(dialog).getByRole('button', { name: 'Export' }) as HTMLButtonElement
    await waitFor(() => expect(exportButton.disabled).toBe(false))
    await act(async () => {
      fireEvent.click(exportButton)
    })
    expect(api.exportRun).toHaveBeenCalledWith(PLAN.plan_id)
    await within(dialog).findByText(/Exporting…/)
    return dialog
  }

  it('Ctrl+E opens the export dialog when a shoot is open, and not on Home', async () => {
    render(<App />)
    await screen.findByText(
      'Open a folder of photos to start. Keepers never changes your original files.',
    )
    await act(async () => {
      pressCtrlE()
    })
    expect(screen.queryByRole('dialog', { name: 'Export' })).toBeNull()

    api.pickFolder.mockResolvedValue('/photos/wedding-mini')
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Open folder…' }))
    })
    await screen.findByTestId('cell-0')
    expect(screen.queryByRole('dialog', { name: 'Export' })).toBeNull()
    await act(async () => {
      pressCtrlE()
    })
    expect(await screen.findByRole('dialog', { name: 'Export' })).toBeDefined()
  })

  it('Escape does not close the export dialog while an export runs, and closes it after', async () => {
    await openShoot()
    await startExport()
    await act(async () => {
      fireEvent.keyDown(window, { key: 'Escape' })
    })
    expect(screen.getByRole('dialog', { name: 'Export' })).toBeDefined()
    expect(screen.getByText(/Exporting…/)).toBeDefined()

    await act(async () => {
      listeners.done.forEach((handler) =>
        handler({ job_id: 'job-9', ok: true, error: null, export: REPORT }),
      )
    })
    expect(await screen.findByTestId('export-report')).toBeDefined()
    await act(async () => {
      fireEvent.keyDown(window, { key: 'Escape' })
    })
    expect(screen.queryByRole('dialog', { name: 'Export' })).toBeNull()
  })

  it('export progress shows in the dialog, not in the status bar', async () => {
    await openShoot()
    const bar = screen.getByTestId('status-bar')
    await within(bar).findByText('40 frames · 0 picks · 0 rejects')
    const dialog = await startExport()
    // The window's store and the dialog both listen to progress.
    expect(listeners.progress.length).toBeGreaterThanOrEqual(2)
    await act(async () => {
      listeners.progress.forEach((handler) =>
        handler({ job_id: 'job-9', stage: 'export', done: 1, total: 2 }),
      )
    })
    expect(within(dialog).getByText(/Exporting…/)).toBeDefined()
    expect(bar.textContent).toBe('40 frames · 0 picks · 0 rejects')
    expect(within(bar).queryByRole('button', { name: 'Cancel' })).toBeNull()
  })

  it('Ctrl+E is in the keyboard shortcut list', async () => {
    render(<App />)
    await screen.findByText(
      'Open a folder of photos to start. Keepers never changes your original files.',
    )
    await act(async () => {
      fireEvent.keyDown(window, { key: '?' })
    })
    const shortcuts = screen.getByRole('dialog', { name: 'Keyboard shortcuts' })
    const row = within(shortcuts).getByRole('rowheader', { name: 'Ctrl+E' }).closest('tr')
    expect(row?.textContent?.toLowerCase()).toContain('export')
  })
})
