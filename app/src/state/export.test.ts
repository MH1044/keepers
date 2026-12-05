// docs/modules/07-export.md, Window, `state/export.ts` (acceptance 17, window part): the options
// object the export dialog builds from its form, the form's problem, the move confirmation and
// the report sentence. Expected objects and strings are the specification's, written out here.
import { describe, expect, it } from 'vitest'
import type { ExportOptions, ExportReport } from '../types'
import {
  DEFAULT_FORM,
  buildOptions,
  formProblem,
  moveConfirmation,
  reportText,
  type ExportForm,
} from './export'

// The defaults: every key of ExportOptions present, reject_as and sidecars null.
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

function form(changes: Partial<ExportForm>): ExportForm {
  return { ...DEFAULT_FORM, ...changes }
}

describe('DEFAULT_FORM', () => {
  it('is lightroom, picks, 3, 1, null, none, empty, empty, null', () => {
    expect(DEFAULT_FORM).toEqual({
      target: 'lightroom',
      frames: 'picks',
      minStars: 3,
      unratedPickStars: 1,
      rejectAs: null,
      transfer: 'none',
      destination: '',
      rejectsFolder: '',
      sidecars: null,
    })
  })
})

describe('buildOptions', () => {
  it('builds the default options from the default form', () => {
    expect(buildOptions(DEFAULT_FORM)).toEqual(DEFAULT_OPTIONS)
  })

  it('darktable with "Picks and rejects" builds the options object exactly', () => {
    expect(buildOptions(form({ target: 'darktable', frames: 'picks-and-rejects' }))).toEqual({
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

  it('all frames, and stars:N from the minimum stars', () => {
    expect(buildOptions(form({ frames: 'all' })).selection).toBe('all')
    expect(buildOptions(form({ frames: 'stars', minStars: 4 }))).toEqual({
      ...DEFAULT_OPTIONS,
      selection: 'stars:4',
    })
    expect(buildOptions(form({ frames: 'stars', minStars: 1 })).selection).toBe('stars:1')
  })

  it('copies reject_as and unrated_pick_stars from the form', () => {
    expect(
      buildOptions(form({ target: 'captureone', rejectAs: 'rating', unratedPickStars: 0 })),
    ).toEqual({
      ...DEFAULT_OPTIONS,
      target: 'captureone',
      reject_as: 'rating',
      unrated_pick_stars: 0,
    })
    expect(buildOptions(form({ rejectAs: 'none' })).reject_as).toBe('none')
    expect(buildOptions(form({ rejectAs: 'red' })).reject_as).toBe('red')
  })

  it('a copy sends the trimmed destination as copy_to, the rejects folder and the sidecars', () => {
    expect(
      buildOptions(
        form({
          transfer: 'copy',
          destination: '  /photos/keepers  ',
          rejectsFolder: ' /photos/rejects ',
          sidecars: 'both',
        }),
      ),
    ).toEqual({
      ...DEFAULT_OPTIONS,
      copy_to: '/photos/keepers',
      rejects_to: '/photos/rejects',
      sidecars: 'both',
    })
  })

  it('a move sends move_to; an empty rejects folder is null', () => {
    expect(
      buildOptions(form({ transfer: 'move', destination: '/photos/moved', sidecars: 'source' })),
    ).toEqual({
      ...DEFAULT_OPTIONS,
      move_to: '/photos/moved',
      sidecars: 'source',
    })
  })

  it('without a transfer there is no destination, rejects folder or sidecars place', () => {
    expect(
      buildOptions(
        form({
          transfer: 'none',
          destination: '/photos/keepers',
          rejectsFolder: '/photos/rejects',
          sidecars: 'destination',
        }),
      ),
    ).toEqual(DEFAULT_OPTIONS)
  })
})

describe('formProblem', () => {
  it('asks for a destination when copying or moving without one', () => {
    expect(formProblem(form({ transfer: 'copy', destination: '' }))).toBe(
      'Choose a destination folder.',
    )
    expect(formProblem(form({ transfer: 'move', destination: '' }))).toBe(
      'Choose a destination folder.',
    )
  })

  it('is null without a transfer, or with a destination', () => {
    expect(formProblem(DEFAULT_FORM)).toBeNull()
    expect(formProblem(form({ transfer: 'copy', destination: '/photos/keepers' }))).toBeNull()
    expect(formProblem(form({ transfer: 'move', destination: '/photos/moved' }))).toBeNull()
  })
})

describe('moveConfirmation', () => {
  it('is the move confirmation sentence', () => {
    expect(moveConfirmation(3)).toBe(
      'Move 3 files? They will be removed from the shoot folder after each copy is verified.',
    )
  })
})

describe('reportText', () => {
  it('counts what was written, updated, copied and moved', () => {
    const report: ExportReport = {
      export_id: '5c1f0e9a-0001',
      written: 1,
      merged: 2,
      backed_up: 2,
      copied: 4,
      moved: 0,
      skipped: [],
      errors: [],
      cancelled: false,
    }
    expect(reportText(report)).toBe(
      'Wrote 1 new sidecars, updated 2, copied 4 files, moved 0 files.',
    )
    expect(reportText({ ...report, written: 0, merged: 0, copied: 0, moved: 6 })).toBe(
      'Wrote 0 new sidecars, updated 0, copied 0 files, moved 6 files.',
    )
  })
})
