import { afterEach, describe, expect, it, vi } from 'vitest'
import { framesPage, setDecision, shootStatus } from './api'

const core = vi.hoisted(() => ({ invoke: vi.fn() }))

vi.mock('@tauri-apps/api/core', () => core)

const SHOOT = 'c88d5fcfffcfe2db1c417d29b322542d'

afterEach(() => {
  vi.clearAllMocks()
})

describe('api errors', () => {
  it('a plain string from the host becomes an internal ApiError', async () => {
    core.invoke.mockRejectedValue('the window could not reach the host')
    await expect(shootStatus(SHOOT)).rejects.toEqual({
      code: 'internal',
      message: 'the window could not reach the host',
    })
  })

  it('an Error becomes an internal ApiError with its message', async () => {
    core.invoke.mockRejectedValue(new Error('invoke is not available'))
    await expect(shootStatus(SHOOT)).rejects.toEqual({
      code: 'internal',
      message: 'invoke is not available',
    })
  })

  it("the core's own {code, message} comes through unchanged", async () => {
    core.invoke.mockRejectedValue({ code: 'shoot_not_open', message: 'no shoot is open' })
    await expect(shootStatus(SHOOT)).rejects.toEqual({
      code: 'shoot_not_open',
      message: 'no shoot is open',
    })
  })
})

describe('api commands', () => {
  it('framesPage calls frames_page with snake_case arguments', async () => {
    const page = { total: 0, frames: 0, picks: 0, rejects: 0, rows: [] }
    core.invoke.mockResolvedValue(page)
    await expect(framesPage(SHOOT, 500, 500, { flag: 'pick' }, true, ['g0001'])).resolves.toBe(page)
    expect(core.invoke).toHaveBeenCalledWith('frames_page', {
      shoot_id: SHOOT,
      offset: 500,
      limit: 500,
      filter: { flag: 'pick' },
      collapse_groups: true,
      expand: ['g0001'],
    })
  })

  it('setDecision calls decision_set with the frames and the change', async () => {
    core.invoke.mockResolvedValue([])
    await setDecision(SHOOT, ['902d29d026115894c09245d116d771ca'], { label: null })
    expect(core.invoke).toHaveBeenCalledWith('decision_set', {
      shoot_id: SHOOT,
      frames: ['902d29d026115894c09245d116d771ca'],
      change: { label: null },
    })
  })
})
