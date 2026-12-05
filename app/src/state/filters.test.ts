// Acceptance 4 (filter part): the filter panel's state becomes the frames_page filter object
// with only the keys that narrow the page; an empty panel gives {}.
import { describe, expect, it } from 'vitest'
import { EMPTY_FILTER_UI, buildFilter, isFiltered, type FilterUi } from './filters'

// Each narrowing control on its own, and the filter object it must give.
const SINGLE: [string, Partial<FilterUi>, Record<string, unknown>][] = [
  ['flag pick', { flag: 'pick' }, { flag: 'pick' }],
  ['flag reject', { flag: 'reject' }, { flag: 'reject' }],
  ['flag none', { flag: 'none' }, { flag: 'none' }],
  ['stars at least 1', { minStars: 1 }, { min_stars: 1 }],
  ['stars at least 5', { minStars: 5 }, { min_stars: 5 }],
  ['label green', { label: 'green' }, { label: 'green' }],
  ['label red', { label: 'red' }, { label: 'red' }],
  ['reason out_of_focus', { reason: 'out_of_focus' }, { reason: 'out_of_focus' }],
  ['group only', { groupOnly: true }, { group_only: true }],
  ['has faces', { hasFaces: true }, { has_faces: true }],
  ['eyes closed', { eyesClosed: true }, { eyes_closed: true }],
]

function keys(value: object): string[] {
  return Object.keys(value).sort()
}

describe('EMPTY_FILTER_UI', () => {
  it('narrows nothing', () => {
    expect(EMPTY_FILTER_UI).toEqual({
      flag: 'any',
      minStars: 0,
      label: 'any',
      reason: '',
      groupOnly: false,
      hasFaces: false,
      eyesClosed: false,
    })
  })
})

describe('buildFilter', () => {
  it('flag pick + eyes closed + stars at least 2 give {flag, eyes_closed, min_stars}', () => {
    const filter = buildFilter({ ...EMPTY_FILTER_UI, flag: 'pick', eyesClosed: true, minStars: 2 })
    expect(filter).toEqual({ flag: 'pick', eyes_closed: true, min_stars: 2 })
    expect(keys(filter)).toEqual(['eyes_closed', 'flag', 'min_stars'])
  })

  it('clearing gives {}', () => {
    const filter = buildFilter(EMPTY_FILTER_UI)
    expect(filter).toEqual({})
    expect(keys(filter)).toEqual([])
  })

  for (const [name, change, expected] of SINGLE) {
    it(`${name} gives only its own key`, () => {
      const filter = buildFilter({ ...EMPTY_FILTER_UI, ...change })
      expect(filter).toEqual(expected)
      expect(keys(filter)).toEqual(keys(expected))
    })
  }

  it('combines every control (the core joins them with AND)', () => {
    const filter = buildFilter({
      flag: 'reject',
      minStars: 3,
      label: 'blue',
      reason: 'not_best_in_group',
      groupOnly: true,
      hasFaces: true,
      eyesClosed: true,
    })
    expect(filter).toEqual({
      flag: 'reject',
      min_stars: 3,
      label: 'blue',
      reason: 'not_best_in_group',
      group_only: true,
      has_faces: true,
      eyes_closed: true,
    })
  })

  it('leaves out stars of 0, "any" and false', () => {
    const filter = buildFilter({
      flag: 'any',
      minStars: 0,
      label: 'any',
      reason: '',
      groupOnly: false,
      hasFaces: false,
      eyesClosed: false,
    })
    expect(keys(filter)).toEqual([])
  })

  it('does not change the panel state', () => {
    const ui: FilterUi = { ...EMPTY_FILTER_UI, flag: 'pick', minStars: 2 }
    const copy = { ...ui }
    buildFilter(ui)
    expect(ui).toEqual(copy)
  })
})

describe('isFiltered', () => {
  it('is false for the empty panel', () => {
    expect(isFiltered(EMPTY_FILTER_UI)).toBe(false)
  })

  for (const [name, change] of SINGLE) {
    it(`is true with ${name}`, () => {
      expect(isFiltered({ ...EMPTY_FILTER_UI, ...change })).toBe(true)
    })
  }
})
