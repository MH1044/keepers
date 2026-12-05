// The filter bar's controls, and the `frames_page` filter object they make. The core does the
// filtering; this only says which keys narrow the list.
import type { Filter, Flag, Label } from '../types'

export interface FilterUi {
  flag: Flag | 'any'
  minStars: number
  label: Label | 'any'
  reason: string // '' = any reason
  groupOnly: boolean
  hasFaces: boolean
  eyesClosed: boolean
}

export const EMPTY_FILTER_UI: FilterUi = {
  flag: 'any',
  minStars: 0,
  label: 'any',
  reason: '',
  groupOnly: false,
  hasFaces: false,
  eyesClosed: false,
}

/** Only the keys that narrow the list; every key combines with the others by AND. */
export function buildFilter(ui: FilterUi): Filter {
  const filter: Filter = {}
  if (ui.flag !== 'any') filter.flag = ui.flag
  if (ui.minStars > 0) filter.min_stars = ui.minStars
  if (ui.label !== 'any') filter.label = ui.label
  if (ui.reason !== '') filter.reason = ui.reason
  if (ui.groupOnly) filter.group_only = true
  if (ui.hasFaces) filter.has_faces = true
  if (ui.eyesClosed) filter.eyes_closed = true
  return filter
}

export function isFiltered(ui: FilterUi): boolean {
  return Object.keys(buildFilter(ui)).length > 0
}
