// Acceptance 1, 2 and 3: the keyboard map of docs/modules/06-culling-ui.md as a pure reducer,
// table-driven from a grid state, a loupe state and a compare state, with the reducer rules of
// the specification as the reference.
import { describe, expect, it } from 'vitest'
import {
  initialViewState,
  openCompare,
  reduce,
  type Command,
  type GridItem,
  type KeyInput,
  type ViewState,
} from './keyboard'

// Twelve frames in a grid of four columns: rows hold positions 0–3, 4–7 and 8–11.
const COLUMNS = 4
const COMPARE_NOTICE = 'Compare shows up to 4 frames.'

function item(position: number, over: Partial<GridItem> = {}): GridItem {
  return { index: position, frameId: `f${position}`, label: null, group: null, faces: 0, ...over }
}

function makeItems(count: number, over: Record<number, Partial<GridItem>> = {}): GridItem[] {
  return Array.from({ length: count }, (_, position) => item(position, over[position]))
}

// Positions 5 and 6 are one group; 5 has three faces; 6 is yellow, 7 green, 9 and 10 blue.
const ITEMS = makeItems(12, {
  5: { group: 'g0002', faces: 3 },
  6: { group: 'g0002', label: 'yellow' },
  7: { label: 'green' },
  9: { label: 'blue' },
  10: { label: 'blue' },
})

// Every base state carries a notice, so every case also checks that a key clears it.
function grid(over: Partial<ViewState> = {}): ViewState {
  return { ...initialViewState(ITEMS, COLUMNS, true), notice: COMPARE_NOTICE, ...over }
}

function loupe(over: Partial<ViewState> = {}): ViewState {
  return grid({ view: 'loupe', ...over })
}

function compare(over: Partial<ViewState> = {}): ViewState {
  return grid({
    view: 'compare',
    cursor: 5,
    compare: [ITEMS[2], ITEMS[3], ITEMS[4]],
    compareCursor: 1,
    ...over,
  })
}

const key = (k: string, mods: Omit<KeyInput, 'key'> = {}): KeyInput => ({ key: k, ...mods })
const shift = (k: string): KeyInput => ({ key: k, shift: true })
const ctrl = (k: string, mods: Omit<KeyInput, 'key' | 'ctrl'> = {}): KeyInput => ({
  key: k,
  ctrl: true,
  ...mods,
})
const meta = (k: string, mods: Omit<KeyInput, 'key' | 'meta'> = {}): KeyInput => ({
  key: k,
  meta: true,
  ...mods,
})

type Change = Extract<Command, { type: 'setDecision' }>['change']

function decide(positions: number[], change: Change): Command {
  return { type: 'setDecision', frames: positions.map((p) => `f${p}`), change }
}

const UNDO: Command = { type: 'undo' }
const REDO: Command = { type: 'redo' }
const OPEN_FOLDER: Command = { type: 'openFolder' }
const OPEN_EXPORT: Command = { type: 'openExport' }

interface Case {
  name: string
  from: ViewState
  key: KeyInput
  // The fields the key sets; with `exact`, the whole next state.
  state: Partial<ViewState>
  commands: Command[]
  exact?: boolean
}

// A key that does nothing: the same state with the notice cleared, and no command.
function nothing(name: string, from: ViewState, k: KeyInput): Case {
  return { name, from, key: k, state: { ...from, notice: null }, commands: [], exact: true }
}

// A key that only emits commands: the same state with the notice cleared.
function only(name: string, from: ViewState, k: KeyInput, commands: Command[]): Case {
  return { name, from, key: k, state: { ...from, notice: null }, commands, exact: true }
}

function check(c: Case) {
  const out = reduce(c.from, c.key)
  if (c.exact) {
    expect(out.state).toEqual(c.state)
  } else {
    expect(out.state).toMatchObject({ notice: null, ...c.state })
  }
  expect(out.commands).toEqual(c.commands)
}

function run(cases: Case[]) {
  for (const c of cases) {
    it(c.name, () => check(c))
  }
}

describe('initialViewState and openCompare', () => {
  it('starts in the grid at the first frame with nothing selected', () => {
    expect(initialViewState(ITEMS, COLUMNS, false)).toEqual({
      view: 'grid',
      items: ITEMS,
      columns: COLUMNS,
      cursor: 0,
      anchor: null,
      selection: [],
      compare: [],
      compareCursor: 0,
      zoom: 'fit',
      face: null,
      advance: false,
      overlay: false,
      expanded: [],
      notice: null,
    })
    expect(initialViewState(ITEMS, COLUMNS, true).advance).toBe(true)
  })

  it('openCompare shows the first four items at fit, first pane active', () => {
    const six = makeItems(6)
    const out = openCompare(grid({ cursor: 3, zoom: '100', face: 2, compareCursor: 2 }), six)
    expect(out).toMatchObject({
      view: 'compare',
      compare: six.slice(0, 4),
      compareCursor: 0,
      zoom: 'fit',
      face: null,
    })
  })

  it('openCompare with fewer than four items shows them all', () => {
    const out = openCompare(grid(), [ITEMS[5], ITEMS[6]])
    expect(out).toMatchObject({ view: 'compare', compare: [ITEMS[5], ITEMS[6]], compareCursor: 0 })
  })
})

describe('every key from a grid state (acceptance 1)', () => {
  const G = grid({ cursor: 5 })
  run([
    {
      name: '→ moves the cursor by 1',
      from: G,
      key: key('ArrowRight'),
      state: { cursor: 6 },
      commands: [],
    },
    {
      name: '← moves the cursor by 1',
      from: G,
      key: key('ArrowLeft'),
      state: { cursor: 4 },
      commands: [],
    },
    {
      name: '↓ moves the cursor by the columns',
      from: G,
      key: key('ArrowDown'),
      state: { cursor: 9 },
      commands: [],
    },
    {
      name: '↑ moves the cursor by the columns',
      from: G,
      key: key('ArrowUp'),
      state: { cursor: 1 },
      commands: [],
    },
    {
      name: 'Shift+→ starts a selection at the cursor',
      from: G,
      key: shift('ArrowRight'),
      state: { cursor: 6, anchor: 5, selection: [5, 6] },
      commands: [],
    },
    {
      name: 'Shift+← selects backwards',
      from: G,
      key: shift('ArrowLeft'),
      state: { cursor: 4, anchor: 5, selection: [4, 5] },
      commands: [],
    },
    {
      name: 'Shift+↓ selects every position up to the new cursor',
      from: G,
      key: shift('ArrowDown'),
      state: { cursor: 9, anchor: 5, selection: [5, 6, 7, 8, 9] },
      commands: [],
    },
    {
      name: 'Shift+↑ selects every position back to the new cursor',
      from: G,
      key: shift('ArrowUp'),
      state: { cursor: 1, anchor: 5, selection: [1, 2, 3, 4, 5] },
      commands: [],
    },
    {
      name: 'Space opens the loupe at fit',
      from: grid({ cursor: 5, zoom: '100', face: 2 }),
      key: key(' '),
      state: { view: 'loupe', cursor: 5, zoom: 'fit', face: null },
      commands: [],
    },
    {
      name: 'P picks the cursor and advances',
      from: G,
      key: key('P'),
      state: { cursor: 6, face: null },
      commands: [decide([5], { flag: 'pick' })],
    },
    {
      name: 'p (lower case) picks too',
      from: G,
      key: key('p'),
      state: { cursor: 6 },
      commands: [decide([5], { flag: 'pick' })],
    },
    {
      name: 'Shift+P acts as P',
      from: G,
      key: shift('P'),
      state: { cursor: 6 },
      commands: [decide([5], { flag: 'pick' })],
    },
    {
      name: 'X rejects the cursor and advances',
      from: G,
      key: key('x'),
      state: { cursor: 6 },
      commands: [decide([5], { flag: 'reject' })],
    },
    {
      name: 'U unflags the cursor and advances',
      from: G,
      key: key('U'),
      state: { cursor: 6 },
      commands: [decide([5], { flag: 'none' })],
    },
    ...[0, 1, 2, 3, 4, 5].map((stars): Case => ({
      name: `${stars} rates the cursor ${stars} stars without advancing`,
      from: G,
      key: key(String(stars)),
      state: { cursor: 5 },
      commands: [decide([5], { stars })],
    })),
    {
      name: '6 labels the cursor red',
      from: G,
      key: key('6'),
      state: { cursor: 5 },
      commands: [decide([5], { label: 'red' })],
    },
    {
      name: '7 labels the cursor yellow',
      from: G,
      key: key('7'),
      state: { cursor: 5 },
      commands: [decide([5], { label: 'yellow' })],
    },
    {
      name: '8 labels the cursor green',
      from: G,
      key: key('8'),
      state: { cursor: 5 },
      commands: [decide([5], { label: 'green' })],
    },
    {
      name: '9 labels the cursor blue',
      from: G,
      key: key('9'),
      state: { cursor: 5 },
      commands: [decide([5], { label: 'blue' })],
    },
    nothing('Z does nothing in the grid', G, key('z')),
    nothing('Shift+Z does nothing in the grid', G, shift('Z')),
    only('C with no selection compares the cursor frame’s group', G, key('c'), [
      { type: 'compareGroup', group: 'g0002' },
    ]),
    {
      name: 'G expands the cursor frame’s group',
      from: G,
      key: key('g'),
      state: { expanded: ['g0002'], cursor: 5, view: 'grid' },
      commands: [{ type: 'toggleGroup', group: 'g0002' }],
    },
    only('Ctrl+Z undoes', G, ctrl('z'), [UNDO]),
    only('Ctrl+Shift+Z redoes', G, ctrl('Z', { shift: true }), [REDO]),
    only('Ctrl+O opens a folder', G, ctrl('o'), [OPEN_FOLDER]),
    only('Ctrl+E opens the export dialog', G, ctrl('e'), [OPEN_EXPORT]),
    {
      name: '? opens the shortcut overlay',
      from: G,
      key: key('?', { shift: true }),
      state: { overlay: true, view: 'grid', cursor: 5 },
      commands: [],
    },
    {
      name: 'Escape clears the selection and the anchor',
      from: grid({ cursor: 6, anchor: 4, selection: [4, 5, 6] }),
      key: key('Escape'),
      state: { view: 'grid', cursor: 6, anchor: null, selection: [] },
      commands: [],
    },
    nothing('a key not in the map does nothing', G, key('q')),
    nothing('Enter does nothing', G, key('Enter')),
  ])
})

describe('every key from a loupe state (acceptance 1)', () => {
  const L = loupe({ cursor: 5, zoom: '100', face: 1 })
  run([
    {
      name: '← goes to the previous frame, zoom kept, face cleared',
      from: L,
      key: key('ArrowLeft'),
      state: { view: 'loupe', cursor: 4, zoom: '100', face: null },
      commands: [],
    },
    {
      name: '↑ goes to the previous frame',
      from: L,
      key: key('ArrowUp'),
      state: { view: 'loupe', cursor: 4, zoom: '100', face: null },
      commands: [],
    },
    {
      name: '→ goes to the next frame',
      from: L,
      key: key('ArrowRight'),
      state: { view: 'loupe', cursor: 6, zoom: '100', face: null },
      commands: [],
    },
    {
      name: '↓ goes to the next frame',
      from: L,
      key: key('ArrowDown'),
      state: { view: 'loupe', cursor: 6, zoom: '100', face: null },
      commands: [],
    },
    {
      name: 'Space goes back to the grid',
      from: L,
      key: key(' '),
      state: { view: 'grid', cursor: 5 },
      commands: [],
    },
    {
      name: 'P picks the frame and advances (advance on)',
      from: L,
      key: key('p'),
      state: { view: 'loupe', cursor: 6, face: null },
      commands: [decide([5], { flag: 'pick' })],
    },
    {
      name: 'X rejects the frame and advances',
      from: L,
      key: key('X'),
      state: { view: 'loupe', cursor: 6, face: null },
      commands: [decide([5], { flag: 'reject' })],
    },
    {
      name: 'U unflags the frame and advances',
      from: L,
      key: key('u'),
      state: { view: 'loupe', cursor: 6, face: null },
      commands: [decide([5], { flag: 'none' })],
    },
    {
      name: 'P acts on the loupe frame, not the grid selection',
      from: loupe({ cursor: 5, selection: [1, 2], anchor: 1 }),
      key: key('p'),
      state: { cursor: 6 },
      commands: [decide([5], { flag: 'pick' })],
    },
    ...[0, 1, 2, 3, 4, 5].map((stars): Case => ({
      name: `${stars} rates the frame ${stars} stars without advancing`,
      from: L,
      key: key(String(stars)),
      state: { view: 'loupe', cursor: 5 },
      commands: [decide([5], { stars })],
    })),
    {
      name: '6 labels the frame red',
      from: L,
      key: key('6'),
      state: { cursor: 5 },
      commands: [decide([5], { label: 'red' })],
    },
    {
      name: '7 labels the frame yellow',
      from: L,
      key: key('7'),
      state: { cursor: 5 },
      commands: [decide([5], { label: 'yellow' })],
    },
    {
      name: '8 labels the frame green',
      from: L,
      key: key('8'),
      state: { cursor: 5 },
      commands: [decide([5], { label: 'green' })],
    },
    {
      name: '9 labels the frame blue',
      from: L,
      key: key('9'),
      state: { cursor: 5 },
      commands: [decide([5], { label: 'blue' })],
    },
    {
      name: 'Z toggles from 100% to fit and clears the face',
      from: L,
      key: key('z'),
      state: { view: 'loupe', zoom: 'fit', face: null, cursor: 5 },
      commands: [],
    },
    {
      name: 'Z toggles from fit to 100%',
      from: loupe({ cursor: 5, zoom: 'fit', face: null }),
      key: key('Z'),
      state: { view: 'loupe', zoom: '100', face: null },
      commands: [],
    },
    {
      name: 'Shift+Z steps to the next face',
      from: L,
      key: shift('Z'),
      state: { view: 'loupe', zoom: '100', face: 2, cursor: 5 },
      commands: [],
    },
    {
      name: 'Shift+Z from no face goes to face 0 at 100%',
      from: loupe({ cursor: 5, zoom: 'fit', face: null }),
      key: shift('Z'),
      state: { zoom: '100', face: 0 },
      commands: [],
    },
    only('C compares the frame’s group', L, key('C'), [{ type: 'compareGroup', group: 'g0002' }]),
    {
      name: 'G expands the frame’s group',
      from: L,
      key: key('G'),
      state: { view: 'loupe', expanded: ['g0002'] },
      commands: [{ type: 'toggleGroup', group: 'g0002' }],
    },
    only('Ctrl+Z undoes', L, ctrl('z'), [UNDO]),
    only('Ctrl+Shift+Z redoes', L, ctrl('z', { shift: true }), [REDO]),
    only('Ctrl+O opens a folder', L, ctrl('O'), [OPEN_FOLDER]),
    only('Ctrl+E opens the export dialog', L, ctrl('E'), [OPEN_EXPORT]),
    {
      name: '? opens the shortcut overlay',
      from: L,
      key: key('?'),
      state: { overlay: true, view: 'loupe' },
      commands: [],
    },
    {
      name: 'Escape goes back to the grid at fit',
      from: L,
      key: key('Escape'),
      state: { view: 'grid', zoom: 'fit', face: null, cursor: 5 },
      commands: [],
    },
    nothing('a key not in the map does nothing', L, key('q')),
  ])

  it('Shift is ignored by the arrows', () => {
    for (const arrow of ['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown']) {
      expect(reduce(L, shift(arrow))).toEqual(reduce(L, key(arrow)))
    }
  })
})

describe('every key from a compare state', () => {
  const C = compare()
  run([
    {
      name: '→ makes the next pane active',
      from: C,
      key: key('ArrowRight'),
      state: { view: 'compare', compareCursor: 2 },
      commands: [],
    },
    {
      name: '← makes the previous pane active',
      from: C,
      key: key('ArrowLeft'),
      state: { view: 'compare', compareCursor: 0 },
      commands: [],
    },
    {
      name: '↓ makes the next pane active',
      from: C,
      key: key('ArrowDown'),
      state: { compareCursor: 2 },
      commands: [],
    },
    {
      name: '↑ makes the previous pane active',
      from: C,
      key: key('ArrowUp'),
      state: { compareCursor: 0 },
      commands: [],
    },
    {
      name: '→ stays on the last pane',
      from: compare({ compareCursor: 2 }),
      key: key('ArrowRight'),
      state: { compareCursor: 2 },
      commands: [],
    },
    {
      name: '← stays on the first pane',
      from: compare({ compareCursor: 0 }),
      key: key('ArrowLeft'),
      state: { compareCursor: 0 },
      commands: [],
    },
    {
      name: 'P picks the active pane’s frame and never advances',
      from: C,
      key: key('p'),
      state: { view: 'compare', compareCursor: 1, cursor: 5 },
      commands: [decide([3], { flag: 'pick' })],
    },
    {
      name: 'X rejects the active pane’s frame',
      from: C,
      key: key('x'),
      state: { compareCursor: 1 },
      commands: [decide([3], { flag: 'reject' })],
    },
    {
      name: '4 rates the active pane’s frame',
      from: C,
      key: key('4'),
      state: { compareCursor: 1 },
      commands: [decide([3], { stars: 4 })],
    },
    {
      name: '9 labels the active pane’s frame blue',
      from: C,
      key: key('9'),
      state: { compareCursor: 1 },
      commands: [decide([3], { label: 'blue' })],
    },
    {
      name: 'Z toggles the zoom',
      from: C,
      key: key('z'),
      state: { view: 'compare', zoom: '100', face: null },
      commands: [],
    },
    nothing('Shift+Z does nothing in compare', C, shift('Z')),
    nothing('C does nothing in compare', C, key('c')),
    nothing('G does nothing in compare', C, key('g')),
    {
      name: 'Space goes back to the grid',
      from: C,
      key: key(' '),
      state: { view: 'grid' },
      commands: [],
    },
    {
      name: 'Escape goes back to the grid at fit',
      from: compare({ zoom: '100' }),
      key: key('Escape'),
      state: { view: 'grid', zoom: 'fit', face: null },
      commands: [],
    },
    only('Ctrl+Z undoes', C, ctrl('z'), [UNDO]),
    {
      name: '? opens the shortcut overlay',
      from: C,
      key: key('?'),
      state: { overlay: true, view: 'compare' },
      commands: [],
    },
  ])
})

describe('P, X and U with Advance after flag', () => {
  run([
    {
      name: 'grid, advance off: the cursor stays',
      from: grid({ cursor: 5, advance: false }),
      key: key('p'),
      state: { cursor: 5 },
      commands: [decide([5], { flag: 'pick' })],
    },
    {
      name: 'loupe, advance off: the frame stays',
      from: loupe({ cursor: 5, advance: false }),
      key: key('p'),
      state: { view: 'loupe', cursor: 5 },
      commands: [decide([5], { flag: 'pick' })],
    },
    {
      name: 'grid with a selection: every selected frame, the cursor stays',
      from: grid({ cursor: 4, anchor: 2, selection: [2, 3, 4] }),
      key: key('x'),
      state: { cursor: 4 },
      commands: [decide([2, 3, 4], { flag: 'reject' })],
    },
    {
      name: 'grid at the last frame: no advance past it',
      from: grid({ cursor: 11 }),
      key: key('p'),
      state: { cursor: 11 },
      commands: [decide([11], { flag: 'pick' })],
    },
    {
      name: 'loupe at the last frame: no advance past it',
      from: loupe({ cursor: 11 }),
      key: key('u'),
      state: { view: 'loupe', cursor: 11 },
      commands: [decide([11], { flag: 'none' })],
    },
    {
      name: 'compare with advance off is the same as on',
      from: compare({ advance: false }),
      key: key('p'),
      state: { compareCursor: 1 },
      commands: [decide([3], { flag: 'pick' })],
    },
    {
      name: 'stars on a selection rate every selected frame',
      from: grid({ cursor: 4, anchor: 2, selection: [2, 3, 4] }),
      key: key('5'),
      state: { cursor: 4 },
      commands: [decide([2, 3, 4], { stars: 5 })],
    },
  ])
})

describe('labels: the same key again clears (acceptance 2)', () => {
  run([
    {
      name: '7 on a frame labelled yellow gives label null',
      from: grid({ cursor: 6 }),
      key: key('7'),
      state: { cursor: 6 },
      commands: [decide([6], { label: null })],
    },
    {
      name: '7 on a green frame gives label yellow',
      from: grid({ cursor: 7 }),
      key: key('7'),
      state: { cursor: 7 },
      commands: [decide([7], { label: 'yellow' })],
    },
    {
      name: '7 on a yellow frame in the loupe gives label null',
      from: loupe({ cursor: 6 }),
      key: key('7'),
      state: { cursor: 6 },
      commands: [decide([6], { label: null })],
    },
    {
      name: '9 on a selection that is all blue clears it',
      from: grid({ cursor: 10, anchor: 9, selection: [9, 10] }),
      key: key('9'),
      state: { cursor: 10 },
      commands: [decide([9, 10], { label: null })],
    },
    {
      name: '9 on a selection that is partly blue makes it all blue',
      from: grid({ cursor: 9, anchor: 8, selection: [8, 9] }),
      key: key('9'),
      state: { cursor: 9 },
      commands: [decide([8, 9], { label: 'blue' })],
    },
    {
      name: '9 on a blue pane in compare clears it',
      from: compare({ compare: [ITEMS[9], ITEMS[3]], compareCursor: 0 }),
      key: key('9'),
      state: { compareCursor: 0 },
      commands: [decide([9], { label: null })],
    },
  ])
})

describe('selection and compare (acceptance 3)', () => {
  it('Shift+→ three times from position 4 selects 4–7, and C opens compare with those 4', () => {
    let state = grid({ cursor: 4 })
    for (let i = 0; i < 3; i++) {
      const out = reduce(state, shift('ArrowRight'))
      expect(out.commands).toEqual([])
      state = out.state
    }
    expect(state).toMatchObject({ cursor: 7, anchor: 4, selection: [4, 5, 6, 7] })

    const out = reduce(state, key('c'))
    expect(out.commands).toEqual([])
    expect(out.state).toMatchObject({
      view: 'compare',
      compare: [ITEMS[4], ITEMS[5], ITEMS[6], ITEMS[7]],
      compareCursor: 0,
      zoom: 'fit',
      notice: null,
    })
  })

  run([
    {
      name: 'C with 2 selected opens compare with those 2',
      from: grid({ cursor: 2, anchor: 1, selection: [1, 2] }),
      key: key('c'),
      state: { view: 'compare', compare: [ITEMS[1], ITEMS[2]], compareCursor: 0, zoom: 'fit' },
      commands: [],
    },
    {
      name: 'C with 3 selected opens compare with those 3',
      from: grid({ cursor: 10, anchor: 8, selection: [8, 9, 10], zoom: '100' }),
      key: key('C'),
      state: {
        view: 'compare',
        compare: [ITEMS[8], ITEMS[9], ITEMS[10]],
        compareCursor: 0,
        zoom: 'fit',
      },
      commands: [],
    },
    {
      name: 'C with 5 selected sets the notice and stays in the grid',
      from: grid({ cursor: 4, anchor: 0, selection: [0, 1, 2, 3, 4], notice: null }),
      key: key('c'),
      state: { view: 'grid', notice: COMPARE_NOTICE, selection: [0, 1, 2, 3, 4] },
      commands: [],
    },
    only(
      'C with 1 selected compares the cursor frame’s group',
      grid({ cursor: 5, anchor: 5, selection: [5] }),
      key('c'),
      [{ type: 'compareGroup', group: 'g0002' }],
    ),
    nothing('C with no selection and no group does nothing', grid({ cursor: 0 }), key('c')),
    nothing('C in the loupe with no group does nothing', loupe({ cursor: 0 }), key('c')),
    only(
      'C in the loupe compares the group whatever the grid selection',
      loupe({ cursor: 5, anchor: 1, selection: [1, 2, 3] }),
      key('c'),
      [{ type: 'compareGroup', group: 'g0002' }],
    ),
  ])

  it('the notice is set only by C and cleared by the next key', () => {
    const five = grid({ cursor: 4, anchor: 0, selection: [0, 1, 2, 3, 4], notice: null })
    const shown = reduce(five, key('c')).state
    expect(shown.notice).toBe(COMPARE_NOTICE)
    expect(reduce(shown, key('q')).state.notice).toBeNull()
  })
})

describe('arrows and selection in the grid', () => {
  run([
    {
      name: '← at the first frame stays',
      from: grid({ cursor: 0 }),
      key: key('ArrowLeft'),
      state: { cursor: 0 },
      commands: [],
    },
    {
      name: '↑ in the first row stays',
      from: grid({ cursor: 0 }),
      key: key('ArrowUp'),
      state: { cursor: 0 },
      commands: [],
    },
    {
      name: '↑ from the first row clamps to the first frame',
      from: grid({ cursor: 1 }),
      key: key('ArrowUp'),
      state: { cursor: 0 },
      commands: [],
    },
    {
      name: '→ at the last frame stays',
      from: grid({ cursor: 11 }),
      key: key('ArrowRight'),
      state: { cursor: 11 },
      commands: [],
    },
    {
      name: '↓ past the last row clamps to the last frame',
      from: grid({ cursor: 10 }),
      key: key('ArrowDown'),
      state: { cursor: 11 },
      commands: [],
    },
    {
      name: 'an arrow without Shift clears the selection and the anchor',
      from: grid({ cursor: 6, anchor: 4, selection: [4, 5, 6] }),
      key: key('ArrowRight'),
      state: { cursor: 7, anchor: null, selection: [] },
      commands: [],
    },
    {
      name: 'Shift keeps the anchor where the selection started',
      from: grid({ cursor: 6, anchor: 4, selection: [4, 5, 6] }),
      key: shift('ArrowLeft'),
      state: { cursor: 5, anchor: 4, selection: [4, 5] },
      commands: [],
    },
    {
      name: 'Shift across the anchor selects from the new cursor up to it',
      from: grid({ cursor: 4, anchor: 4, selection: [4] }),
      key: shift('ArrowUp'),
      state: { cursor: 0, anchor: 4, selection: [0, 1, 2, 3, 4] },
      commands: [],
    },
    {
      name: 'Shift+← at the first frame selects it',
      from: grid({ cursor: 0 }),
      key: shift('ArrowLeft'),
      state: { cursor: 0, anchor: 0, selection: [0] },
      commands: [],
    },
  ])
})

describe('Z and Shift+Z', () => {
  it('Shift+Z steps through the faces and wraps around', () => {
    let state = loupe({ cursor: 5, zoom: 'fit', face: null })
    const seen: (number | null)[] = []
    for (let i = 0; i < 4; i++) {
      const out = reduce(state, shift('Z'))
      expect(out.commands).toEqual([])
      expect(out.state.zoom).toBe('100')
      seen.push(out.state.face)
      state = out.state
    }
    expect(seen).toEqual([0, 1, 2, 0])
  })

  run([
    nothing(
      'Shift+Z on a frame with no faces does nothing',
      loupe({ cursor: 0, zoom: 'fit' }),
      shift('Z'),
    ),
    {
      name: 'z with Shift is Shift+Z (letters match either case)',
      from: loupe({ cursor: 5, zoom: 'fit', face: null }),
      key: shift('z'),
      state: { zoom: '100', face: 0 },
      commands: [],
    },
  ])
})

describe('G', () => {
  run([
    {
      name: 'G again collapses the group',
      from: grid({ cursor: 5, expanded: ['g0002'] }),
      key: key('g'),
      state: { expanded: [] },
      commands: [{ type: 'toggleGroup', group: 'g0002' }],
    },
    {
      name: 'G removes only the cursor frame’s group',
      from: grid({ cursor: 6, expanded: ['g0001', 'g0002'] }),
      key: key('g'),
      state: { expanded: ['g0001'] },
      commands: [{ type: 'toggleGroup', group: 'g0002' }],
    },
    nothing('G on a frame with no group does nothing', grid({ cursor: 0 }), key('g')),
  ])
})

describe('Ctrl, Meta and Alt', () => {
  const G = grid({ cursor: 5 })
  run([
    only('Meta+Z undoes (macOS)', G, meta('z'), [UNDO]),
    only('Meta+Shift+Z redoes (macOS)', G, meta('z', { shift: true }), [REDO]),
    only('Meta+O opens a folder (macOS)', G, meta('o'), [OPEN_FOLDER]),
    only('Meta+E opens the export dialog (macOS)', G, meta('e'), [OPEN_EXPORT]),
    only('Ctrl+Shift+O still opens a folder', G, ctrl('O', { shift: true }), [OPEN_FOLDER]),
    nothing('Ctrl+P does nothing', G, ctrl('p')),
    nothing('Ctrl+3 does nothing', G, ctrl('3')),
    nothing('Ctrl+→ does nothing', G, ctrl('ArrowRight')),
    nothing('Alt+P does nothing', G, key('p', { alt: true })),
    nothing('Alt+→ does nothing', G, key('ArrowRight', { alt: true })),
    nothing('Ctrl+Alt+Z does nothing', G, ctrl('z', { alt: true })),
  ])
})

describe('the overlay and Escape', () => {
  run([
    {
      name: '? again closes the overlay',
      from: grid({ overlay: true }),
      key: key('?'),
      state: { overlay: false },
      commands: [],
    },
    {
      name: 'Escape closes an open overlay and does nothing else (loupe)',
      from: loupe({ cursor: 5, zoom: '100', face: 1, overlay: true }),
      key: key('Escape'),
      state: { ...loupe({ cursor: 5, zoom: '100', face: 1 }), overlay: false, notice: null },
      commands: [],
      exact: true,
    },
    {
      name: 'Escape closes an open overlay and keeps the selection (grid)',
      from: grid({ cursor: 6, anchor: 4, selection: [4, 5, 6], overlay: true }),
      key: key('Escape'),
      state: {
        ...grid({ cursor: 6, anchor: 4, selection: [4, 5, 6] }),
        overlay: false,
        notice: null,
      },
      commands: [],
      exact: true,
    },
  ])
})

describe('with no items', () => {
  const E: ViewState = { ...initialViewState([], COLUMNS, true), notice: COMPARE_NOTICE }
  run([
    nothing('→ does nothing', E, key('ArrowRight')),
    nothing('Shift+→ does nothing', E, shift('ArrowRight')),
    nothing('Space does nothing', E, key(' ')),
    nothing('P does nothing', E, key('p')),
    nothing('3 does nothing', E, key('3')),
    nothing('7 does nothing', E, key('7')),
    nothing('Z does nothing', E, key('z')),
    nothing('C does nothing', E, key('c')),
    nothing('G does nothing', E, key('g')),
    nothing('Escape does nothing', E, key('Escape')),
    only('Ctrl+O still opens a folder', E, ctrl('o'), [OPEN_FOLDER]),
    only('Ctrl+Z still undoes', E, ctrl('z'), [UNDO]),
    {
      name: '? still opens the overlay',
      from: E,
      key: key('?'),
      state: { ...E, overlay: true, notice: null },
      commands: [],
      exact: true,
    },
  ])
})

describe('purity', () => {
  it('reduce never changes the state it is given', () => {
    const from = grid({ cursor: 5, anchor: 4, selection: [4, 5], expanded: ['g0001'] })
    const copy = JSON.parse(JSON.stringify(from)) as ViewState
    for (const k of [
      shift('ArrowRight'),
      key('ArrowDown'),
      key('g'),
      key('p'),
      key('7'),
      key('c'),
      key(' '),
      key('Escape'),
      key('?'),
    ]) {
      reduce(from, k)
    }
    expect(from).toEqual(copy)
  })
})
