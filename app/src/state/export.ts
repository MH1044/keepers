// The export dialog's logic, kept pure so it is tested without a window: the form a person fills
// in, the options object the core plans from, what stops a preview, and the sentences the dialog
// shows. Every count in those sentences is one the core returned.
import type { ExportOptions, ExportReport, ExportTarget } from '../types'

export type FramesChoice = 'picks' | 'picks-and-rejects' | 'all' | 'stars'
export type Transfer = 'none' | 'copy' | 'move'

export interface ExportForm {
  target: ExportTarget
  frames: FramesChoice
  minStars: number
  unratedPickStars: number
  rejectAs: 'rating' | 'red' | 'none' | null
  transfer: Transfer
  destination: string
  rejectsFolder: string
  sidecars: 'source' | 'destination' | 'both' | null
}

export const DEFAULT_FORM: ExportForm = {
  target: 'lightroom',
  frames: 'picks',
  minStars: 3,
  unratedPickStars: 1,
  rejectAs: null,
  transfer: 'none',
  destination: '',
  rejectsFolder: '',
  sidecars: null,
}

/** The editors, each with the line that says how it reads the sidecars. */
export const TARGETS: readonly { value: ExportTarget; text: string; help: string }[] = [
  {
    value: 'lightroom',
    text: 'Lightroom Classic',
    help: 'Lightroom Classic and LightCraft read these sidecars. Rejects get the red label unless you choose Rating −1.',
  },
  {
    value: 'captureone',
    text: 'Capture One',
    help: 'Capture One reads these sidecars when its sidecar sync is set to Load or Full Sync, or with Load Metadata.',
  },
  {
    value: 'darktable',
    text: 'darktable',
    help: 'darktable reads these sidecars when it imports the photos.',
  },
]

/** The options object of a form: the selection, the trimmed destination of a copy or a move,
 * the rejects folder only with a transfer and when given, and the sidecars' place only with a
 * transfer. */
export function buildOptions(form: ExportForm): ExportOptions {
  const transferring = form.transfer !== 'none'
  const destination = form.destination.trim()
  const rejects = form.rejectsFolder.trim()
  return {
    target: form.target,
    selection: form.frames === 'stars' ? `stars:${form.minStars}` : form.frames,
    unrated_pick_stars: form.unratedPickStars,
    reject_as: form.rejectAs,
    copy_to: form.transfer === 'copy' ? destination : null,
    move_to: form.transfer === 'move' ? destination : null,
    rejects_to: transferring && rejects !== '' ? rejects : null,
    sidecars: transferring ? form.sidecars : null,
  }
}

/** Why the form cannot be previewed yet, or null. */
export function formProblem(form: ExportForm): string | null {
  if (form.transfer !== 'none' && form.destination.trim() === '') {
    return 'Choose a destination folder.'
  }
  return null
}

/** The question asked before a move. */
export function moveConfirmation(n: number): string {
  return `Move ${n} files? They will be removed from the shoot folder after each copy is verified.`
}

/** What an export did, in one sentence. */
export function reportText(report: ExportReport): string {
  return `Wrote ${report.written} new sidecars, updated ${report.merged}, copied ${report.copied} files, moved ${report.moved} files.`
}
