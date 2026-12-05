// Component tests of docs/modules/06-culling-ui.md, "Components the tests render": acceptance 4
// (NoMatches), 8 (CullPanel), 12 (ModelsBanner) and 14 (ModelsSetup), and the status bar.
// Expected texts are the specification's strings; api.ts is mocked, so nothing reaches Tauri.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import * as api from '../api'
import type { CullSettings, CullUpdate, JobDone, ModelStatus, ProgressEvent } from '../types'
import { CullPanel } from './CullPanel'
import { NoMatches } from './Grid'
import { ModelsBanner, ModelsSetup } from './ModelsSetup'
import { StatusBar } from './StatusBar'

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
  onProgress: vi.fn(),
  onJobDone: vi.fn(),
  onDropFolder: vi.fn(),
  imageUrl: vi.fn(),
  faceUrl: vi.fn(),
}))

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

function cullUpdate(settings: CullSettings, changed: number): CullUpdate {
  return {
    settings,
    summary: { frames: 40, pick: 9, reject: 12, none: 19, user_decisions: 0 },
    changed,
  }
}

// Two faces models whose sizes add up to 4,100,000 bytes, and one similarity model.
const MODELS: ModelStatus[] = [
  {
    id: 'face-detector',
    task: 'face_detection',
    group: 'faces',
    size_bytes: 230_000,
    installed: false,
    verified: false,
    licence: 'MIT',
  },
  {
    id: 'face-landmarks',
    task: 'face_landmarks',
    group: 'faces',
    size_bytes: 3_870_000,
    installed: false,
    verified: false,
    licence: 'MIT',
  },
  {
    id: 'image-embedding',
    task: 'image_embedding',
    group: 'similarity',
    size_bytes: 351_686_194,
    installed: false,
    verified: false,
    licence: 'MIT',
  },
]

const FACES_IDS = ['face-detector', 'face-landmarks']

function installed(model: ModelStatus): ModelStatus {
  return { ...model, installed: true, verified: true }
}

// The handlers ModelsSetup subscribes with api.onProgress and api.onJobDone.
const listeners: {
  progress: ((e: ProgressEvent) => void) | null
  done: ((e: JobDone) => void) | null
} = { progress: null, done: null }

beforeEach(() => {
  vi.resetAllMocks()
  listeners.progress = null
  listeners.done = null
  vi.mocked(api.onProgress).mockImplementation((handler) => {
    listeners.progress = handler
    return Promise.resolve(() => {})
  })
  vi.mocked(api.onJobDone).mockImplementation((handler) => {
    listeners.done = handler
    return Promise.resolve(() => {})
  })
  vi.mocked(api.onDropFolder).mockResolvedValue(() => {})
  vi.mocked(api.cancelJob).mockResolvedValue(undefined)
  vi.mocked(api.modelsStatus).mockResolvedValue(MODELS)
  vi.mocked(api.modelsDownload).mockResolvedValue({ job_id: 'job-7' })
  vi.mocked(api.cullSet).mockResolvedValue(cullUpdate(SETTINGS, 0))
  vi.mocked(api.imageUrl).mockReturnValue('')
  vi.mocked(api.faceUrl).mockReturnValue('')
})

afterEach(() => {
  cleanup()
})

const GROUP_TITLES = ['Face and eye checks', 'Similarity grouping']

// The row of a group in the Models setup: the largest element around its title that does not
// also hold the other group's title.
function rowOf(title: string): HTMLElement {
  const others = GROUP_TITLES.filter((t) => t !== title)
  let row: HTMLElement = screen.getByText(title)
  for (let parent = row.parentElement; parent; parent = parent.parentElement) {
    const text = parent.textContent ?? ''
    if (others.some((other) => text.includes(other))) break
    row = parent
  }
  return row
}

// Picks the option of a <select> by its visible label.
function choose(name: string, label: string) {
  const select = screen.getByRole('combobox', { name }) as HTMLSelectElement
  const option = Array.from(select.options).find((o) => o.textContent === label)
  if (!option) throw new Error(`${name} has no option "${label}"`)
  fireEvent.change(select, { target: { value: option.value } })
}

// Each CullPanel control other than Keep about, and the field it changes.
const CONTROLS: [string, () => void, Partial<CullSettings>][] = [
  [
    'Reject closed eyes',
    () => fireEvent.click(screen.getByRole('checkbox', { name: 'Reject closed eyes' })),
    { reject_closed_eyes: false },
  ],
  [
    'One per burst',
    () => fireEvent.click(screen.getByRole('checkbox', { name: 'One per burst' })),
    { one_per_group: false },
  ],
  ['Focus Strict', () => choose('Focus', 'Strict'), { focus: 'strict' }],
  ['Focus Lenient', () => choose('Focus', 'Lenient'), { focus: 'lenient' }],
  ['Grouping Loose', () => choose('Grouping', 'Loose'), { strictness: 'loose' }],
  ['Grouping Strict', () => choose('Grouping', 'Strict'), { strictness: 'strict' }],
  ['Whole shoot', () => fireEvent.click(screen.getByText('Whole shoot')), { per: 'shoot' }],
]

describe('NoMatches (acceptance 4)', () => {
  it('says no frames match and Clear filters calls onClear', () => {
    const onClear = vi.fn()
    render(<NoMatches onClear={onClear} />)
    expect(screen.getByText('No frames match these filters.')).toBeDefined()
    fireEvent.click(screen.getByRole('button', { name: 'Clear filters' }))
    expect(onClear).toHaveBeenCalledTimes(1)
  })
})

describe('CullPanel (acceptance 8)', () => {
  it('Keep about is a slider from 5 to 80 in steps of 5, shown as a percentage', () => {
    render(<CullPanel shootId="shoot-id" settings={SETTINGS} enabled onUpdated={vi.fn()} />)
    const slider = screen.getByRole('slider', { name: 'Keep about' }) as HTMLInputElement
    expect(slider.min).toBe('5')
    expect(slider.max).toBe('80')
    expect(slider.step).toBe('5')
    expect(slider.value).toBe('30')
    expect(document.body.textContent).toContain('30%')
  })

  it('moving Keep about from 30 to 10 calls cullSet with keep_percent 10 and shows the changed count', async () => {
    const result = cullUpdate({ ...SETTINGS, keep_percent: 10 }, 7)
    vi.mocked(api.cullSet).mockResolvedValue(result)
    const onUpdated = vi.fn()
    render(<CullPanel shootId="shoot-id" settings={SETTINGS} enabled onUpdated={onUpdated} />)

    await act(async () => {
      fireEvent.change(screen.getByRole('slider', { name: 'Keep about' }), {
        target: { value: '10' },
      })
    })
    await waitFor(() =>
      expect(api.cullSet).toHaveBeenCalledWith('shoot-id', { ...SETTINGS, keep_percent: 10 }),
    )
    expect(await screen.findByText('7 decisions changed')).toBeDefined()
    expect(onUpdated).toHaveBeenCalledWith(result)
  })

  it('one changed frame reads "1 decision changed"', async () => {
    vi.mocked(api.cullSet).mockResolvedValue(cullUpdate({ ...SETTINGS, keep_percent: 10 }, 1))
    render(<CullPanel shootId="shoot-id" settings={SETTINGS} enabled onUpdated={vi.fn()} />)
    await act(async () => {
      fireEvent.change(screen.getByRole('slider', { name: 'Keep about' }), {
        target: { value: '10' },
      })
    })
    expect(await screen.findByText('1 decision changed')).toBeDefined()
  })

  for (const [name, change, field] of CONTROLS) {
    it(`${name} calls cullSet with the settings and that field changed`, async () => {
      render(<CullPanel shootId="shoot-id" settings={SETTINGS} enabled onUpdated={vi.fn()} />)
      await act(async () => {
        change()
      })
      await waitFor(() =>
        expect(api.cullSet).toHaveBeenCalledWith('shoot-id', { ...SETTINGS, ...field }),
      )
      expect(api.cullSet).toHaveBeenCalledTimes(1)
    })
  }

  it('Focus and Grouping offer three levels each', () => {
    render(<CullPanel shootId="shoot-id" settings={SETTINGS} enabled onUpdated={vi.fn()} />)
    const labels = (name: string) =>
      Array.from((screen.getByRole('combobox', { name }) as HTMLSelectElement).options).map(
        (o) => o.textContent,
      )
    expect(labels('Focus')).toEqual(['Lenient', 'Normal', 'Strict'])
    expect(labels('Grouping')).toEqual(['Loose', 'Normal', 'Strict'])
  })

  it('disabled, it says when it becomes available and its controls are disabled', () => {
    render(<CullPanel shootId="shoot-id" settings={SETTINGS} enabled={false} onUpdated={vi.fn()} />)
    expect(screen.getByText('Available when analysis finishes.')).toBeDefined()
    const controls = [
      screen.getByRole('slider', { name: 'Keep about' }),
      screen.getByRole('checkbox', { name: 'Reject closed eyes' }),
      screen.getByRole('checkbox', { name: 'One per burst' }),
      screen.getByRole('combobox', { name: 'Focus' }),
      screen.getByRole('combobox', { name: 'Grouping' }),
    ]
    for (const control of controls) {
      expect((control as HTMLInputElement | HTMLSelectElement).disabled).toBe(true)
    }
    expect(api.cullSet).not.toHaveBeenCalled()
  })
})

describe('ModelsBanner (acceptance 12)', () => {
  it('says face checks are off when a faces model is not installed, with a Download button', () => {
    const onDownload = vi.fn()
    render(
      <ModelsBanner
        models={[installed(MODELS[0]), MODELS[1], MODELS[2]]}
        onDownload={onDownload}
      />,
    )
    expect(
      screen.getByText('Face and eye checks are off: the face models are not installed.'),
    ).toBeDefined()
    fireEvent.click(screen.getByRole('button', { name: /^Download \(\d+\.\d MB\)$/ }))
    expect(onDownload).toHaveBeenCalledTimes(1)
  })

  it('renders nothing when every faces model is installed', () => {
    const { container } = render(
      <ModelsBanner
        models={[installed(MODELS[0]), installed(MODELS[1]), MODELS[2]]}
        onDownload={vi.fn()}
      />,
    )
    expect(container.innerHTML).toBe('')
  })
})

describe('ModelsSetup (acceptance 14)', () => {
  it('shows each group with the total size of its models from models_status', async () => {
    render(<ModelsSetup />)
    await screen.findByText('Face and eye checks')
    const faces = rowOf('Face and eye checks')
    expect(faces.textContent).toContain('4.1 MB')
    expect(faces.textContent).toContain('Not installed')
    expect(faces.textContent).toContain('MIT')
    const similarity = rowOf('Similarity grouping')
    expect(similarity.textContent).toContain('351.7 MB')
    expect(similarity.textContent).toContain('Not installed')
    expect(screen.getByRole('button', { name: 'Skip for now' })).toBeDefined()
    expect(api.modelsStatus).toHaveBeenCalled()
  })

  it('a group with every model installed reads Installed', async () => {
    vi.mocked(api.modelsStatus).mockResolvedValue([
      installed(MODELS[0]),
      installed(MODELS[1]),
      MODELS[2],
    ])
    render(<ModelsSetup />)
    await screen.findByText('Face and eye checks')
    const faces = rowOf('Face and eye checks')
    expect(faces.textContent).toContain('Installed')
    expect(faces.textContent).not.toContain('Not installed')
    expect(rowOf('Similarity grouping').textContent).toContain('Not installed')
  })

  it('Download fetches the group’s models, a progress event moves the bar, Cancel cancels the job', async () => {
    render(<ModelsSetup />)
    await screen.findByText('Face and eye checks')
    const faces = rowOf('Face and eye checks')

    await act(async () => {
      fireEvent.click(within(faces).getByRole('button', { name: 'Download' }))
    })
    expect(api.modelsDownload).toHaveBeenCalledWith(FACES_IDS)
    await waitFor(() => expect(listeners.progress).not.toBeNull())

    await act(async () => {
      listeners.progress?.({
        job_id: 'job-7',
        stage: 'download',
        done: 1_000_000,
        total: 4_100_000,
      })
    })
    await waitFor(() => {
      const bar = screen.getByRole('progressbar')
      expect(bar.getAttribute('aria-valuenow')).toBe('1000000')
      expect(bar.getAttribute('aria-valuemax')).toBe('4100000')
    })
    expect(document.body.textContent).toContain('1.0 MB of 4.1 MB')

    await act(async () => {
      listeners.progress?.({
        job_id: 'job-7',
        stage: 'download',
        done: 3_000_000,
        total: 4_100_000,
      })
    })
    await waitFor(() =>
      expect(screen.getByRole('progressbar').getAttribute('aria-valuenow')).toBe('3000000'),
    )

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
    })
    expect(api.cancelJob).toHaveBeenCalledWith('job-7')
  })

  it('a download that fails offline says the models need a connection', async () => {
    render(<ModelsSetup />)
    await screen.findByText('Face and eye checks')
    await act(async () => {
      fireEvent.click(
        within(rowOf('Face and eye checks')).getByRole('button', { name: 'Download' }),
      )
    })
    await waitFor(() => expect(listeners.done).not.toBeNull())
    await act(async () => {
      listeners.done?.({
        job_id: 'job-7',
        ok: false,
        error: { code: 'offline', message: 'no connection' },
        export: null,
      })
    })
    expect(
      await screen.findByText(
        'Models need a connection to download. Keepers works without them: faces will not be checked.',
      ),
    ).toBeDefined()
  })

  it('another failed download shows the job’s message and Try again', async () => {
    render(<ModelsSetup />)
    await screen.findByText('Face and eye checks')
    await act(async () => {
      fireEvent.click(
        within(rowOf('Face and eye checks')).getByRole('button', { name: 'Download' }),
      )
    })
    await waitFor(() => expect(listeners.done).not.toBeNull())
    await act(async () => {
      listeners.done?.({
        job_id: 'job-7',
        ok: false,
        error: { code: 'checksum_mismatch', message: 'The download of face-detector was damaged.' },
        export: null,
      })
    })
    await waitFor(() =>
      expect(document.body.textContent).toContain('The download of face-detector was damaged.'),
    )
    expect(screen.getByRole('button', { name: 'Try again' })).toBeDefined()
  })
})

describe('StatusBar', () => {
  function bar(props: Partial<Parameters<typeof StatusBar>[0]> = {}) {
    const onCancel = vi.fn()
    const onShowProblems = vi.fn()
    render(
      <StatusBar
        page={{ frames: 40, picks: 3, rejects: 5 }}
        job={null}
        problems={0}
        onCancel={onCancel}
        onShowProblems={onShowProblems}
        {...props}
      />,
    )
    return { element: screen.getByTestId('status-bar'), onCancel, onShowProblems }
  }

  it('shows the frames, picks and rejects of the page', () => {
    const { element } = bar()
    expect(element.textContent).toContain('40 frames · 3 picks · 5 rejects')
    expect(within(element).queryByRole('button', { name: 'Cancel' })).toBeNull()
    expect(element.textContent).not.toContain('could not be read')
  })

  it('groups thousands', () => {
    const { element } = bar({ page: { frames: 2412, picks: 1005, rejects: 0 } })
    expect(element.textContent).toContain('2,412 frames · 1,005 picks · 0 rejects')
  })

  it('shows a running analysis with Cancel', () => {
    const { element, onCancel } = bar({
      page: { frames: 2412, picks: 3, rejects: 5 },
      job: { job_id: 'job-3', stage: 'score', done: 1200, total: 2412 },
    })
    expect(element.textContent).toContain(
      '2,412 frames · 3 picks · 5 rejects · analysing score 1,200 of 2,412',
    )
    fireEvent.click(within(element).getByRole('button', { name: 'Cancel' }))
    expect(onCancel).toHaveBeenCalledTimes(1)
  })

  it('shows a download in megabytes', () => {
    const { element } = bar({
      job: { job_id: 'job-7', stage: 'download', done: 1_000_000, total: 4_100_000 },
    })
    expect(element.textContent).toContain(' · downloading 1.0 MB of 4.1 MB')
    expect(within(element).getByRole('button', { name: 'Cancel' })).toBeDefined()
  })

  it('names the files that could not be read and opens their list', () => {
    const { onShowProblems } = bar({ problems: 3 })
    fireEvent.click(screen.getByText('3 files could not be read'))
    expect(onShowProblems).toHaveBeenCalledTimes(1)
  })
})
