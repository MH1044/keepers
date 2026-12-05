// The keyboard map as a pure reducer: (state, key) → {state, commands}. Commands are what the
// store then asks the core to do; the reducer itself never calls anything.
import type { DecisionChange, Flag, Label } from '../types'
import { range, targets as targetPositions } from './selection'

export type View = 'grid' | 'loupe' | 'compare'

export interface GridItem {
  index: number
  frameId: string
  label: Label | null
  group: string | null
  faces: number
}

export interface ViewState {
  view: View
  items: GridItem[] // the grid's rows in order; positions index this array
  columns: number // cells per grid row, at least 1
  cursor: number // position of the current frame
  anchor: number | null // where a Shift selection started
  selection: number[] // selected positions, ascending; [] when none
  compare: GridItem[] // the frames in compare, 2 to 4
  compareCursor: number // the active compare pane
  zoom: 'fit' | '100'
  face: number | null // the face Shift+Z centres on, 0-based
  advance: boolean // Advance after flag
  overlay: boolean // the shortcut overlay
  expanded: string[] // groups shown in full in the grid
  notice: string | null // e.g. "Compare shows up to 4 frames."
}

export interface KeyInput {
  key: string
  shift?: boolean
  ctrl?: boolean
  meta?: boolean
  alt?: boolean
}

export type Command =
  | { type: 'setDecision'; frames: string[]; change: DecisionChange }
  | { type: 'undo' }
  | { type: 'redo' }
  | { type: 'compareGroup'; group: string }
  | { type: 'toggleGroup'; group: string }
  | { type: 'openFolder' }
  | { type: 'openExport' }

export const COMPARE_LIMIT = 4
export const COMPARE_LIMIT_NOTICE = 'Compare shows up to 4 frames.'

const FLAG_KEYS: Partial<Record<string, Flag>> = { p: 'pick', x: 'reject', u: 'none' }
const LABEL_KEYS: Partial<Record<string, Label>> = {
  '6': 'red',
  '7': 'yellow',
  '8': 'green',
  '9': 'blue',
}
const STAR_KEYS = ['0', '1', '2', '3', '4', '5']

export function initialViewState(items: GridItem[], columns: number, advance: boolean): ViewState {
  return {
    view: 'grid',
    items,
    columns: Math.max(1, columns),
    cursor: 0,
    anchor: null,
    selection: [],
    compare: [],
    compareCursor: 0,
    zoom: 'fit',
    face: null,
    advance,
    overlay: false,
    expanded: [],
    notice: null,
  }
}

/** Compare with the first four of `items`, from the first pane, fitted. */
export function openCompare(state: ViewState, items: GridItem[]): ViewState {
  return {
    ...state,
    view: 'compare',
    compare: items.slice(0, COMPARE_LIMIT),
    compareCursor: 0,
    zoom: 'fit',
    face: null,
  }
}

function clamp(value: number, low: number, high: number): number {
  return Math.min(Math.max(value, low), high)
}

// The frames a decision key acts on: the selection or the cursor in the grid, the cursor in the
// loupe, the active pane in compare.
function targetItems(state: ViewState): GridItem[] {
  if (state.view === 'compare') {
    const item = state.compare[state.compareCursor]
    return item ? [item] : []
  }
  const positions =
    state.view === 'grid' ? targetPositions(state.selection, state.cursor) : [state.cursor]
  return positions.map((p) => state.items[p]).filter((item) => item !== undefined)
}

function decide(state: ViewState, change: DecisionChange): Command[] {
  const items = targetItems(state)
  if (items.length === 0) return []
  return [{ type: 'setDecision', frames: items.map((item) => item.frameId), change }]
}

function moveArrow(state: ViewState, key: string, shift: boolean): ViewState {
  const back = key === 'ArrowLeft' || key === 'ArrowUp'
  if (state.view === 'compare') {
    const compareCursor = clamp(state.compareCursor + (back ? -1 : 1), 0, state.compare.length - 1)
    return { ...state, compareCursor: Math.max(0, compareCursor) }
  }
  const last = state.items.length - 1
  if (state.view === 'loupe') {
    return { ...state, cursor: clamp(state.cursor + (back ? -1 : 1), 0, last), face: null }
  }
  const columns = Math.max(1, state.columns)
  const step =
    key === 'ArrowLeft' ? -1 : key === 'ArrowRight' ? 1 : key === 'ArrowUp' ? -columns : columns
  const cursor = clamp(state.cursor + step, 0, last)
  if (!shift) return { ...state, cursor, anchor: null, selection: [] }
  const anchor = state.anchor ?? state.cursor
  return { ...state, cursor, anchor, selection: range(anchor, cursor) }
}

export function reduce(prev: ViewState, key: KeyInput): { state: ViewState; commands: Command[] } {
  const state: ViewState = { ...prev, notice: null }
  const nothing = { state, commands: [] as Command[] }
  if (key.alt) return nothing

  const k = key.key.length === 1 ? key.key.toLowerCase() : key.key
  const shift = key.shift === true
  const ctrl = key.ctrl === true || key.meta === true

  // Any view.
  if (ctrl) {
    if (k === 'z') return { state, commands: [shift ? { type: 'redo' } : { type: 'undo' }] }
    if (k === 'o') return { state, commands: [{ type: 'openFolder' }] }
    if (k === 'e') return { state, commands: [{ type: 'openExport' }] }
    return nothing
  }
  if (k === '?') return { state: { ...state, overlay: !state.overlay }, commands: [] }
  if (k === 'Escape') {
    if (state.overlay) return { state: { ...state, overlay: false }, commands: [] }
    if (state.view === 'grid')
      return { state: { ...state, selection: [], anchor: null }, commands: [] }
    return { state: { ...state, view: 'grid', zoom: 'fit', face: null }, commands: [] }
  }

  if (state.items.length === 0) return nothing
  const cursorItem: GridItem | undefined = state.items[state.cursor]

  const flag = FLAG_KEYS[k]
  if (flag !== undefined) {
    const commands = decide(state, { flag })
    const advances =
      state.advance &&
      (state.view === 'loupe' || (state.view === 'grid' && state.selection.length === 0))
    if (commands.length === 0 || !advances) return { state, commands }
    const cursor = Math.min(state.cursor + 1, state.items.length - 1)
    return { state: { ...state, cursor, face: null }, commands }
  }

  if (STAR_KEYS.includes(k)) return { state, commands: decide(state, { stars: Number(k) }) }

  const label = LABEL_KEYS[k]
  if (label !== undefined) {
    const items = targetItems(state)
    const clears = items.length > 0 && items.every((item) => item.label === label)
    return { state, commands: decide(state, { label: clears ? null : label }) }
  }

  switch (k) {
    case 'ArrowLeft':
    case 'ArrowRight':
    case 'ArrowUp':
    case 'ArrowDown':
      return { state: moveArrow(state, k, shift), commands: [] }

    case ' ':
      if (state.view === 'grid') {
        return { state: { ...state, view: 'loupe', zoom: 'fit', face: null }, commands: [] }
      }
      return { state: { ...state, view: 'grid' }, commands: [] }

    case 'z':
      if (shift) {
        if (state.view !== 'loupe' || !cursorItem || cursorItem.faces <= 0) return nothing
        const face = state.face === null ? 0 : (state.face + 1) % cursorItem.faces
        return { state: { ...state, zoom: '100', face }, commands: [] }
      }
      if (state.view === 'grid') return nothing
      return {
        state: { ...state, zoom: state.zoom === 'fit' ? '100' : 'fit', face: null },
        commands: [],
      }

    case 'c': {
      if (state.view === 'compare') return nothing
      if (state.view === 'grid') {
        const selected = state.selection.length
        if (selected > COMPARE_LIMIT)
          return { state: { ...state, notice: COMPARE_LIMIT_NOTICE }, commands: [] }
        if (selected >= 2) {
          const items = state.selection.map((p) => state.items[p]).filter((i) => i !== undefined)
          return { state: openCompare(state, items), commands: [] }
        }
      }
      if (!cursorItem || cursorItem.group === null) return nothing
      return { state, commands: [{ type: 'compareGroup', group: cursorItem.group }] }
    }

    case 'g': {
      if (state.view === 'compare') return nothing
      if (!cursorItem || cursorItem.group === null) return nothing
      const group = cursorItem.group
      const expanded = state.expanded.includes(group)
        ? state.expanded.filter((g) => g !== group)
        : [...state.expanded, group]
      return { state: { ...state, expanded }, commands: [{ type: 'toggleGroup', group }] }
    }

    default:
      return nothing
  }
}
