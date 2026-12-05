// The export dialog of docs/modules/07-export.md, Window (acceptance 17, window part): its
// controls and help lines, the options object it plans with, Export disabled until a plan exists
// for the current form, the dry-run summary and conflicts, the move confirmation shown before
// exportRun is called, the running job and its result with "Undo this export", a cancelled run
// with its report, and command errors.
// Expected texts are the specification's strings; api.ts is mocked, so nothing reaches Tauri.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import * as api from '../api'
import type { ExportOptions, ExportPlan, ExportReport, JobDone, ProgressEvent } from '../types'
import { ExportDialog } from './ExportDialog'

// Every function of api.ts.
vi.mock('../api', () => ({
  appInfo: vi.fn(),
  pickFolder: vi.fn(),
  openShoot: vi.fn(),
  recentShoots: vi.fn(),
  forgetShoot: vi.fn(),
  shootStatus: vi.fn(),
  startAnalysis: vi.fn(),
  cancelJob: vi.fn(),
  framesPage: vi.fn(),
  frameDetail: vi.fn(),
  groupDetail: vi.fn(),
  setDecision: vi.fn(),
  undo: vi.fn(),
  redo: vi.fn(),
  cullGet: vi.fn(),
  cullSet: vi.fn(),
  modelsStatus: vi.fn(),
  modelsDownload: vi.fn(),
  settingsGet: vi.fn(),
  settingsSet: vi.fn(),
  exportPlan: vi.fn(),
  exportRun: vi.fn(),
  exportUndo: vi.fn(),
  onProgress: vi.fn(),
  onJobDone: vi.fn(),
  onDropFolder: vi.fn(),
  imageUrl: vi.fn(),
  faceUrl: vi.fn(),
}))

const SHOOT = 'e61044359842da1851c30a6b3ce17b2a'

const DEFAULT_OPTIONS: ExportOptions = {
  target: 'lightroom',
  selection: 'picks',
  unrated_pick_stars: 1,
  reject_as: null,
  copy_to: null,
  move_to: null,
  rejects_to: null,
  sidecars: null,
}

const EMBEDDED =
  'Lightroom Classic reads ratings inside JPEG and DNG files, not from sidecars; not written.'

const PLAN: ExportPlan = {
  plan_id: '3f2a9c41d07b8e65',
  target: 'lightroom',
  selection: 'picks',
  frames: 4,
  sidecars_new: 1,
  sidecars_merged: 1,
  backups: 1,
  embedded_only: 2,
  conflicts: [
    { path: 'IMG_0008.DNG', code: 'embedded_only', message: `IMG_0008.DNG: ${EMBEDDED}` },
    { path: 'IMG_0009.JPG', code: 'embedded_only', message: `IMG_0009.JPG: ${EMBEDDED}` },
  ],
  copies: 0,
  moves: 0,
  bytes: 0,
  destination: null,
  summary: 'Will write 1 new sidecars and update 1 (backing up 1). No original file is changed.',
}

const MOVE_PLAN: ExportPlan = {
  ...PLAN,
  plan_id: '0aa1bb2cc3dd4ee5',
  embedded_only: 0,
  conflicts: [],
  moves: 3,
  bytes: 61_000,
  destination: '/photos/moved',
  summary:
    'Will write 1 new sidecars and update 1 (backing up 1), move 3 files (0.1 MB) to /photos/moved. No original file is changed.',
}

const REPORT: ExportReport = {
  export_id: 'e6104435-0001',
  written: 1,
  merged: 1,
  backed_up: 1,
  copied: 0,
  moved: 0,
  skipped: [],
  errors: [
    {
      path: 'IMG_0002.CR3',
      code: 'io',
      message: 'IMG_0002.CR3: the disk refused the write',
    },
  ],
  cancelled: false,
}

const HELP = {
  lightroom:
    'Lightroom Classic and LightCraft read these sidecars. Rejects get the red label unless you choose Rating −1.',
  captureone:
    'Capture One reads these sidecars when its sidecar sync is set to Load or Full Sync, or with Load Metadata.',
  darktable: 'darktable reads these sidecars when it imports the photos.',
}

// Every handler subscribed with api.onProgress and api.onJobDone.
const listeners: {
  progress: ((e: ProgressEvent) => void)[]
  done: ((e: JobDone) => void)[]
} = { progress: [], done: [] }

beforeEach(() => {
  vi.resetAllMocks()
  listeners.progress = []
  listeners.done = []
  vi.mocked(api.onProgress).mockImplementation((handler) => {
    listeners.progress.push(handler)
    return Promise.resolve(() => {})
  })
  vi.mocked(api.onJobDone).mockImplementation((handler) => {
    listeners.done.push(handler)
    return Promise.resolve(() => {})
  })
  vi.mocked(api.onDropFolder).mockResolvedValue(() => {})
  vi.mocked(api.cancelJob).mockResolvedValue(undefined)
  vi.mocked(api.exportPlan).mockResolvedValue(PLAN)
  vi.mocked(api.exportRun).mockResolvedValue({ job_id: 'job-9' })
  vi.mocked(api.exportUndo).mockResolvedValue({
    export_id: REPORT.export_id,
    restored: 1,
    removed: 1,
    moved_back: 0,
    errors: [],
  })
  vi.mocked(api.pickFolder).mockResolvedValue('/photos/picked')
  vi.mocked(api.imageUrl).mockReturnValue('')
  vi.mocked(api.faceUrl).mockReturnValue('')
})

afterEach(() => {
  cleanup()
})

function openDialog(onClose = vi.fn()) {
  render(<ExportDialog shootId={SHOOT} onClose={onClose} />)
  return onClose
}

// Picks the option of a <select> by its visible label.
function choose(name: string, label: string) {
  const select = screen.getByRole('combobox', { name }) as HTMLSelectElement
  const option = Array.from(select.options).find((o) => o.textContent === label)
  if (!option) throw new Error(`${name} has no option "${label}"`)
  fireEvent.change(select, { target: { value: option.value } })
}

function optionLabels(name: string): (string | null)[] {
  const select = screen.getByRole('combobox', { name }) as HTMLSelectElement
  return Array.from(select.options).map((o) => o.textContent)
}

function button(name: string): HTMLButtonElement {
  return screen.getByRole('button', { name }) as HTMLButtonElement
}

function fill(name: string, value: string) {
  fireEvent.change(screen.getByRole('textbox', { name }), { target: { value } })
}

async function preview() {
  await act(async () => {
    fireEvent.click(button('Preview'))
  })
}

// Plans with the current form and waits until Export can be pressed.
async function planned() {
  await preview()
  await waitFor(() => expect(button('Export').disabled).toBe(false))
}

async function jobDone(event: JobDone) {
  await waitFor(() => expect(listeners.done.length).toBeGreaterThan(0))
  await act(async () => {
    listeners.done.forEach((handler) => handler(event))
  })
}

describe('ExportDialog controls', () => {
  it('is a dialog named Export with the three editors and the chosen editor’s help line', () => {
    openDialog()
    expect(screen.getByRole('dialog', { name: 'Export' })).toBeDefined()
    const editors = screen.getByRole('radiogroup', { name: 'Editor' })
    const lightroom = within(editors).getByRole('radio', { name: 'Lightroom Classic' })
    expect((lightroom as HTMLInputElement).checked).toBe(true)
    expect(screen.getByTestId('target-help').textContent).toBe(HELP.lightroom)
    fireEvent.click(within(editors).getByRole('radio', { name: 'Capture One' }))
    expect(screen.getByTestId('target-help').textContent).toBe(HELP.captureone)
    fireEvent.click(within(editors).getByRole('radio', { name: 'darktable' }))
    expect(screen.getByTestId('target-help').textContent).toBe(HELP.darktable)
    expect(within(editors).getAllByRole('radio')).toHaveLength(3)
  })

  it('offers the options of the specification in each select', () => {
    openDialog()
    expect(optionLabels('Which frames')).toEqual([
      'Picks',
      'Picks and rejects',
      'All frames',
      'Rated at least…',
    ])
    expect(optionLabels('Write rejects as')).toEqual([
      'Default for this editor',
      'Rating −1',
      'Red label',
      'Not written',
    ])
    expect(optionLabels('Copy or move')).toEqual([
      'Leave the files where they are',
      'Copy to a folder',
      'Move to a folder',
    ])
    expect(screen.getByRole('spinbutton', { name: 'Stars for a pick without stars' })).toBeDefined()
    // The transfer fields appear only when copying or moving.
    expect(screen.queryByRole('textbox', { name: 'Destination folder' })).toBeNull()
    expect(screen.queryByRole('combobox', { name: 'Sidecars' })).toBeNull()
    choose('Copy or move', 'Copy to a folder')
    expect(screen.getByRole('textbox', { name: 'Destination folder' })).toBeDefined()
    expect(screen.getByRole('textbox', { name: 'Rejects folder (optional)' })).toBeDefined()
    expect(button('Choose…')).toBeDefined()
    expect(optionLabels('Sidecars')).toEqual([
      'Default',
      'Beside the originals',
      'At the destination',
      'Both',
    ])
  })
})

describe('ExportDialog planning', () => {
  it('Preview plans with the default options; Export is disabled until then', async () => {
    openDialog()
    expect(button('Export').disabled).toBe(true)
    await planned()
    expect(api.exportPlan).toHaveBeenCalledWith(SHOOT, DEFAULT_OPTIONS)
    expect(screen.getByTestId('export-summary').textContent).toBe(PLAN.summary)
    const conflicts = screen.getByTestId('export-conflicts')
    expect(
      within(conflicts)
        .getAllByRole('listitem')
        .map((li) => li.textContent),
    ).toEqual([`IMG_0008.DNG: ${EMBEDDED}`, `IMG_0009.JPG: ${EMBEDDED}`])
    expect(api.exportRun).not.toHaveBeenCalled()
  })

  it('choosing darktable and "Picks and rejects" plans with exactly those options', async () => {
    openDialog()
    fireEvent.click(screen.getByRole('radio', { name: 'darktable' }))
    choose('Which frames', 'Picks and rejects')
    await preview()
    expect(api.exportPlan).toHaveBeenCalledWith(SHOOT, {
      target: 'darktable',
      selection: 'picks-and-rejects',
      unrated_pick_stars: 1,
      reject_as: null,
      copy_to: null,
      move_to: null,
      rejects_to: null,
      sidecars: null,
    })
  })

  it('any change after a plan disables Export again and clears the plan', async () => {
    openDialog()
    await planned()
    choose('Which frames', 'All frames')
    expect(button('Export').disabled).toBe(true)
    expect(screen.queryByText(PLAN.summary)).toBeNull()
    await planned()
    expect(api.exportPlan).toHaveBeenLastCalledWith(SHOOT, { ...DEFAULT_OPTIONS, selection: 'all' })
    fireEvent.change(screen.getByRole('spinbutton', { name: 'Stars for a pick without stars' }), {
      target: { value: '0' },
    })
    expect(button('Export').disabled).toBe(true)
    await planned()
    expect(api.exportPlan).toHaveBeenLastCalledWith(SHOOT, {
      ...DEFAULT_OPTIONS,
      selection: 'all',
      unrated_pick_stars: 0,
    })
  })

  it('"Rated at least…" asks for the minimum stars and plans stars:N', async () => {
    openDialog()
    expect(screen.queryByRole('spinbutton', { name: 'Minimum stars' })).toBeNull()
    choose('Which frames', 'Rated at least…')
    fireEvent.change(screen.getByRole('spinbutton', { name: 'Minimum stars' }), {
      target: { value: '4' },
    })
    await preview()
    expect(api.exportPlan).toHaveBeenCalledWith(SHOOT, { ...DEFAULT_OPTIONS, selection: 'stars:4' })
  })

  it('"Write rejects as" maps to reject_as', async () => {
    openDialog()
    const cases: [string, ExportOptions['reject_as']][] = [
      ['Rating −1', 'rating'],
      ['Red label', 'red'],
      ['Not written', 'none'],
      ['Default for this editor', null],
    ]
    for (const [label, rejectAs] of cases) {
      choose('Write rejects as', label)
      await preview()
      expect(api.exportPlan).toHaveBeenLastCalledWith(SHOOT, {
        ...DEFAULT_OPTIONS,
        reject_as: rejectAs,
      })
    }
  })

  it('copying needs a destination before Preview; Choose… fills it; the sidecars place is sent', async () => {
    openDialog()
    choose('Copy or move', 'Copy to a folder')
    expect(button('Preview').disabled).toBe(true)
    await act(async () => {
      fireEvent.click(button('Choose…'))
    })
    expect(api.pickFolder).toHaveBeenCalled()
    await waitFor(() =>
      expect(
        (screen.getByRole('textbox', { name: 'Destination folder' }) as HTMLInputElement).value,
      ).toBe('/photos/picked'),
    )
    expect(button('Preview').disabled).toBe(false)
    fill('Rejects folder (optional)', '/photos/rejects')
    choose('Sidecars', 'Both')
    await preview()
    expect(api.exportPlan).toHaveBeenLastCalledWith(SHOOT, {
      ...DEFAULT_OPTIONS,
      copy_to: '/photos/picked',
      rejects_to: '/photos/rejects',
      sidecars: 'both',
    })
    const places: [string, ExportOptions['sidecars']][] = [
      ['Beside the originals', 'source'],
      ['At the destination', 'destination'],
      ['Default', null],
    ]
    for (const [label, sidecars] of places) {
      choose('Sidecars', label)
      await preview()
      expect(api.exportPlan).toHaveBeenLastCalledWith(SHOOT, {
        ...DEFAULT_OPTIONS,
        copy_to: '/photos/picked',
        rejects_to: '/photos/rejects',
        sidecars,
      })
    }
    fill('Destination folder', '')
    expect(button('Preview').disabled).toBe(true)
  })

  it('a command error shows in an alert', async () => {
    vi.mocked(api.exportPlan).mockRejectedValue({
      code: 'destination_inside_source',
      message: 'Choose a destination outside the shoot folder.',
    })
    openDialog()
    choose('Copy or move', 'Copy to a folder')
    fill('Destination folder', '/photos/shoot/sub')
    await preview()
    expect((await screen.findByRole('alert')).textContent).toContain(
      'Choose a destination outside the shoot folder.',
    )
    expect(button('Export').disabled).toBe(true)
  })
})

describe('ExportDialog running', () => {
  it('a move asks for confirmation before exportRun is called', async () => {
    vi.mocked(api.exportPlan).mockResolvedValue(MOVE_PLAN)
    openDialog()
    choose('Copy or move', 'Move to a folder')
    fill('Destination folder', '/photos/moved')
    await planned()
    expect(api.exportPlan).toHaveBeenCalledWith(SHOOT, {
      ...DEFAULT_OPTIONS,
      move_to: '/photos/moved',
    })

    await act(async () => {
      fireEvent.click(button('Export'))
    })
    const confirm = screen.getByRole('alertdialog')
    expect(confirm.textContent).toContain(
      'Move 3 files? They will be removed from the shoot folder after each copy is verified.',
    )
    expect(api.exportRun).not.toHaveBeenCalled()
    await act(async () => {
      fireEvent.click(within(confirm).getByRole('button', { name: "Don't move" }))
    })
    expect(screen.queryByRole('alertdialog')).toBeNull()
    expect(api.exportRun).not.toHaveBeenCalled()

    await act(async () => {
      fireEvent.click(button('Export'))
    })
    await act(async () => {
      fireEvent.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Move' }))
    })
    expect(api.exportRun).toHaveBeenCalledWith(MOVE_PLAN.plan_id)
    expect(api.exportRun).toHaveBeenCalledTimes(1)
  })

  it('without a move Export runs at once; the result shows the report, its errors and Undo', async () => {
    const onClose = openDialog()
    await planned()
    await act(async () => {
      fireEvent.click(button('Export'))
    })
    expect(screen.queryByRole('alertdialog')).toBeNull()
    expect(api.exportRun).toHaveBeenCalledWith(PLAN.plan_id)
    expect(await screen.findByText(/Exporting…/)).toBeDefined()
    await act(async () => {
      listeners.progress.forEach((handler) =>
        handler({ job_id: 'job-9', stage: 'export', done: 1, total: 2 }),
      )
    })

    await jobDone({ job_id: 'job-9', ok: true, error: null, export: REPORT })
    expect((await screen.findByTestId('export-report')).textContent).toBe(
      'Wrote 1 new sidecars, updated 1, copied 0 files, moved 0 files.',
    )
    expect(screen.getByText('IMG_0002.CR3: the disk refused the write')).toBeDefined()

    await act(async () => {
      fireEvent.click(button('Undo this export'))
    })
    expect(api.exportUndo).toHaveBeenCalledWith('e6104435-0001')
    expect(await screen.findByText('Export undone.')).toBeDefined()

    fireEvent.click(button('Close'))
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('Cancel while running cancels the job; Escape does not close the dialog then', async () => {
    const onClose = openDialog()
    await planned()
    await act(async () => {
      fireEvent.click(button('Export'))
    })
    await screen.findByText(/Exporting…/)
    fireEvent.keyDown(screen.getByRole('dialog', { name: 'Export' }), { key: 'Escape' })
    expect(onClose).not.toHaveBeenCalled()
    await act(async () => {
      fireEvent.click(button('Cancel'))
    })
    expect(api.cancelJob).toHaveBeenCalledWith('job-9')
  })

  it('a cancelled export says so above its report and shows no error', async () => {
    const cancelled: ExportReport = {
      ...REPORT,
      written: 1,
      merged: 0,
      backed_up: 0,
      copied: 2,
      moved: 0,
      errors: [],
      cancelled: true,
    }
    openDialog()
    await planned()
    await act(async () => {
      fireEvent.click(button('Export'))
    })
    await screen.findByText(/Exporting…/)

    await jobDone({
      job_id: 'job-9',
      ok: false,
      error: { code: 'cancelled', message: 'The export was cancelled.' },
      export: cancelled,
    })
    const sentence = await screen.findByText('The export was cancelled before it finished.')
    const report = screen.getByTestId('export-report')
    expect(report.textContent).toBe(
      'Wrote 1 new sidecars, updated 0, copied 2 files, moved 0 files.',
    )
    expect(sentence.compareDocumentPosition(report) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect(screen.queryByRole('alert')).toBeNull()
  })
})

describe('ExportDialog closing', () => {
  it('Cancel closes it when nothing runs', () => {
    const onClose = openDialog()
    fireEvent.click(button('Cancel'))
    expect(onClose).toHaveBeenCalledTimes(1)
    expect(api.exportPlan).not.toHaveBeenCalled()
  })

  it('Escape closes it when nothing runs', () => {
    const onClose = openDialog()
    fireEvent.keyDown(screen.getByRole('dialog', { name: 'Export' }), { key: 'Escape' })
    expect(onClose).toHaveBeenCalledTimes(1)
  })
})
