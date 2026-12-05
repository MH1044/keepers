import { useVirtualizer } from '@tanstack/react-virtual'
import { useEffect, useRef } from 'react'
import { imageUrl } from '../api'
import { EMPTY_FILTER_UI, isFiltered, type FilterUi } from '../state/filters'
import type { Flag, FrameRow, Label } from '../types'

// A cell is 168 x 204 px (a thumbnail box and a line for label, stars and reason) with 8 px
// gaps; theme.css draws them.
const CELL_WIDTH = 176
const CELL_HEIGHT = 212
const LINE_PADDING = 8

/** A grid of the shoot's rows, virtualised by lines of `columns` cells. Rows not fetched yet are
 * grey cells until their page arrives. */
export function Grid(props: {
  shootId: string
  total: number
  columns: number
  cursor: number
  selection: number[]
  rowAt: (position: number) => FrameRow | null
  onRange: (first: number, last: number) => void
  onColumns: (columns: number) => void
  onSelect: (position: number) => void
  onOpen: (position: number) => void
}) {
  const { shootId, total, cursor, rowAt, onRange, onColumns } = props
  const columns = Math.max(1, props.columns)
  const scroller = useRef<HTMLDivElement>(null)
  const lines = Math.ceil(total / columns)

  // TanStack Virtual keeps its own measurements; it is read, not memoised.
  // eslint-disable-next-line react-hooks/incompatible-library
  const virtualizer = useVirtualizer({
    count: lines,
    getScrollElement: () => scroller.current,
    estimateSize: () => CELL_HEIGHT,
    overscan: 2,
  })
  const visible = virtualizer.getVirtualItems()
  const first = visible.length > 0 ? visible[0].index * columns : 0
  const last =
    visible.length > 0
      ? Math.min(total - 1, (visible[visible.length - 1].index + 1) * columns - 1)
      : 0

  useEffect(() => {
    onRange(first, Math.max(first, last))
  }, [first, last, onRange])

  useEffect(() => {
    const element = scroller.current
    if (!element) return
    const measure = () => {
      const width = element.clientWidth - LINE_PADDING
      if (width > 0) onColumns(Math.max(1, Math.floor(width / CELL_WIDTH)))
    }
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(measure)
    observer.observe(element)
    return () => observer.disconnect()
  }, [onColumns])

  const cursorLine = Math.floor(cursor / columns)
  useEffect(() => {
    if (lines > 0) virtualizer.scrollToIndex(Math.min(cursorLine, lines - 1), { align: 'auto' })
  }, [cursorLine, lines, virtualizer])

  const selected = new Set(props.selection)

  return (
    <div className="grid-scroller" ref={scroller} role="grid" aria-label="Frames">
      <div className="grid-canvas" style={{ height: virtualizer.getTotalSize() }}>
        {visible.map((line) => {
          const cells = []
          for (let c = 0; c < columns; c++) {
            const position = line.index * columns + c
            if (position >= total) break
            cells.push(
              <Cell
                key={position}
                shootId={shootId}
                position={position}
                row={rowAt(position)}
                current={position === cursor}
                selected={selected.has(position)}
                onSelect={props.onSelect}
                onOpen={props.onOpen}
              />,
            )
          }
          return (
            <div
              key={line.key}
              className="grid-line"
              role="row"
              style={{ transform: `translateY(${line.start}px)`, height: CELL_HEIGHT }}
            >
              {cells}
            </div>
          )
        })}
      </div>
    </div>
  )
}

function Cell(props: {
  shootId: string
  position: number
  row: FrameRow | null
  current: boolean
  selected: boolean
  onSelect: (position: number) => void
  onOpen: (position: number) => void
}) {
  const { row, position } = props
  const classes = ['cell', props.current ? 'current' : '', props.selected ? 'selected' : '']
  if (!row) return <div className={[...classes, 'pending'].join(' ')} role="gridcell" />
  const decision = row.decision
  return (
    <div
      className={classes.join(' ')}
      role="gridcell"
      aria-selected={props.current || props.selected}
      data-testid={`cell-${row.index}`}
      title={row.path}
      onClick={() => props.onSelect(position)}
      onDoubleClick={() => props.onOpen(position)}
    >
      <div className="thumb">
        {row.thumb && (
          <img
            src={imageUrl('thumb', props.shootId, row.frame_id)}
            alt=""
            loading="lazy"
            draggable={false}
          />
        )}
        {decision.flag !== 'none' && <FlagChip flag={decision.flag} />}
        {row.group_size !== null && <span className="group-badge">{`×${row.group_size}`}</span>}
      </div>
      <div className="cell-meta">
        {decision.label && <LabelDot label={decision.label} />}
        {decision.stars > 0 && <Stars n={decision.stars} />}
        {row.reason && <span className="reason-chip">{row.reason.text}</span>}
      </div>
    </div>
  )
}

export function FlagChip(props: { flag: Flag }) {
  if (props.flag === 'none') return null
  return (
    <span className={`flag-chip flag-${props.flag}`} data-testid="flag-chip">
      {props.flag}
    </span>
  )
}

export function LabelDot(props: { label: Label }) {
  return (
    <span
      className={`label-dot label-${props.label}`}
      role="img"
      aria-label={`${props.label} label`}
    />
  )
}

export function Stars(props: { n: number }) {
  return (
    <span className="stars" role="img" aria-label={props.n === 1 ? '1 star' : `${props.n} stars`}>
      {'★'.repeat(props.n)}
    </span>
  )
}

/** The grid when the filters leave nothing. */
export function NoMatches(props: { onClear: () => void }) {
  return (
    <div className="no-matches">
      <p>No frames match these filters.</p>
      <button type="button" onClick={props.onClear}>
        Clear filters
      </button>
    </div>
  )
}

const FLAGS: [FilterUi['flag'], string][] = [
  ['any', 'Any'],
  ['pick', 'Picks'],
  ['reject', 'Rejects'],
  ['none', 'Unflagged'],
]

const LABELS: [FilterUi['label'], string][] = [
  ['any', 'Any'],
  ['red', 'Red'],
  ['yellow', 'Yellow'],
  ['green', 'Green'],
  ['blue', 'Blue'],
  ['purple', 'Purple'],
]

// The reason codes the core gives (module 05); the core does the matching.
const REASONS: [string, string][] = [
  ['', 'Any'],
  ['motion_blur', 'motion blur'],
  ['out_of_focus', 'out of focus'],
  ['subject_out_of_focus', 'face out of focus'],
  ['eyes_closed', 'eyes closed'],
  ['overexposed', 'overexposed'],
  ['underexposed', 'underexposed'],
  ['not_best_in_group', 'a better frame of the burst was kept'],
  ['best_in_group', 'best of a burst'],
  ['top_percent', 'in the keep target'],
  ['below_keep_target', 'below the keep target'],
  ['above_threshold', 'above the threshold'],
  ['below_threshold', 'below the threshold'],
  ['not_analysed', 'could not be analysed'],
]

/** Flag, stars, label, reason, group, faces and eyes closed, combined with AND. */
export function FilterBar(props: { value: FilterUi; onChange: (value: FilterUi) => void }) {
  const { value, onChange } = props
  const set = <K extends keyof FilterUi>(key: K, v: FilterUi[K]) => onChange({ ...value, [key]: v })
  return (
    <div className="filter-bar" role="toolbar" aria-label="Filters">
      <label>
        Flag
        <select
          value={value.flag}
          onChange={(e) => set('flag', e.target.value as FilterUi['flag'])}
        >
          {FLAGS.map(([v, text]) => (
            <option key={v} value={v}>
              {text}
            </option>
          ))}
        </select>
      </label>
      <label>
        Stars
        <select value={value.minStars} onChange={(e) => set('minStars', Number(e.target.value))}>
          <option value={0}>Any</option>
          {[1, 2, 3, 4, 5].map((n) => (
            <option key={n} value={n}>
              {`${n} or more`}
            </option>
          ))}
        </select>
      </label>
      <label>
        Label
        <select
          value={value.label}
          onChange={(e) => set('label', e.target.value as FilterUi['label'])}
        >
          {LABELS.map(([v, text]) => (
            <option key={v} value={v}>
              {text}
            </option>
          ))}
        </select>
      </label>
      <label>
        Reason
        <select value={value.reason} onChange={(e) => set('reason', e.target.value)}>
          {REASONS.map(([v, text]) => (
            <option key={v} value={v}>
              {text}
            </option>
          ))}
        </select>
      </label>
      <label className="check">
        <input
          type="checkbox"
          checked={value.groupOnly}
          onChange={(e) => set('groupOnly', e.target.checked)}
        />
        In a group
      </label>
      <label className="check">
        <input
          type="checkbox"
          checked={value.hasFaces}
          onChange={(e) => set('hasFaces', e.target.checked)}
        />
        Has faces
      </label>
      <label className="check">
        <input
          type="checkbox"
          checked={value.eyesClosed}
          onChange={(e) => set('eyesClosed', e.target.checked)}
        />
        Eyes closed
      </label>
      {isFiltered(value) && (
        <button type="button" className="link-button" onClick={() => onChange(EMPTY_FILTER_UI)}>
          Clear filters
        </button>
      )}
    </div>
  )
}
