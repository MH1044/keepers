// Acceptance 7 (window part): decisions go to the core first and the rows change only from what
// it returns, so a failed journal write never shows a decision that was not saved.
import { beforeEach, describe, expect, it, vi } from 'vitest'
import * as api from '../api'
import type { ChangedFrame, FrameRow } from '../types'
import { applyChanged, applyDecision, decisionErrorText } from './store'

// Every function of api.ts, so nothing reaches the Tauri runtime.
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

function row(index: number, frameId: string): FrameRow {
  return {
    index,
    frame_id: frameId,
    path: `ceremony/IMG_${String(index + 1).padStart(4, '0')}.JPG`,
    decision: { flag: 'none', stars: 0, label: null, source: 'auto' },
    auto_flag: 'none',
    reason: null,
    group: null,
    group_size: null,
    best: false,
    faces: null,
    eyes_closed: null,
    thumb: true,
  }
}

// A collapsed page: positions in the page are not frame indexes.
function rows(): FrameRow[] {
  return [row(0, 'a'.repeat(32)), row(2, 'b'.repeat(32)), row(5, 'c'.repeat(32))]
}

const REJECTED: ChangedFrame = {
  index: 5,
  frame_id: 'c'.repeat(32),
  decision: { flag: 'reject', stars: 0, label: null, source: 'user' },
}

const STARRED: ChangedFrame = {
  index: 0,
  frame_id: 'a'.repeat(32),
  decision: { flag: 'none', stars: 4, label: 'green', source: 'auto' },
}

beforeEach(() => {
  vi.resetAllMocks()
})

describe('applyChanged', () => {
  it('replaces the decision of the row with the same frame_id and nothing else', () => {
    const before = rows()
    const after = applyChanged(before, [REJECTED])
    expect(after).toHaveLength(3)
    expect(after[2]).toEqual({ ...rows()[2], decision: REJECTED.decision })
    expect(after[0]).toEqual(rows()[0])
    expect(after[1]).toEqual(rows()[1])
  })

  it('applies several changed frames at once', () => {
    const after = applyChanged(rows(), [REJECTED, STARRED])
    expect(after.map((r) => r.decision)).toEqual([
      STARRED.decision,
      rows()[1].decision,
      REJECTED.decision,
    ])
  })

  it('ignores a changed frame that is not on the page', () => {
    const elsewhere: ChangedFrame = { ...REJECTED, index: 30, frame_id: 'd'.repeat(32) }
    expect(applyChanged(rows(), [elsewhere])).toEqual(rows())
  })

  it('does not change the rows it is given', () => {
    const before = rows()
    applyChanged(before, [REJECTED, STARRED])
    expect(before).toEqual(rows())
  })
})

describe('decisionErrorText', () => {
  it('puts the error message after "Your decision could not be saved: "', () => {
    expect(
      decisionErrorText({
        code: 'journal_write_failed',
        message: 'the journal could not be written',
      }),
    ).toBe('Your decision could not be saved: the journal could not be written')
  })

  it('reads the message of an Error too', () => {
    expect(decisionErrorText(new Error('disk full'))).toBe(
      'Your decision could not be saved: disk full',
    )
  })
})

describe('applyDecision', () => {
  it('sends the change to the core and shows what it returns', async () => {
    vi.mocked(api.setDecision).mockResolvedValue([REJECTED])
    const before = rows()
    const result = await applyDecision('shoot-id', [REJECTED.frame_id], { flag: 'reject' }, before)
    expect(api.setDecision).toHaveBeenCalledTimes(1)
    expect(api.setDecision).toHaveBeenCalledWith('shoot-id', [REJECTED.frame_id], {
      flag: 'reject',
    })
    expect(result.notice).toBeNull()
    expect(result.rows).toEqual(applyChanged(rows(), [REJECTED]))
    expect(result.rows[2].decision).toEqual(REJECTED.decision)
  })

  it('keeps the rows and says why when the journal cannot be written', async () => {
    vi.mocked(api.setDecision).mockRejectedValue({
      code: 'journal_write_failed',
      message: 'the journal could not be written: access is denied',
    })
    const before = rows()
    const result = await applyDecision('shoot-id', [REJECTED.frame_id], { flag: 'reject' }, before)
    expect(api.setDecision).toHaveBeenCalledWith('shoot-id', [REJECTED.frame_id], {
      flag: 'reject',
    })
    expect(result.rows).toEqual(rows())
    expect(result.notice).toBe(
      'Your decision could not be saved: the journal could not be written: access is denied',
    )
  })
})
