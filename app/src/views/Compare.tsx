import { useRef } from 'react'
import type { GridItem } from '../state/keyboard'
import type { FrameDecision } from '../types'
import { DecisionLine, FrameView, useFrameDetail } from './Loupe'

/** Two to four frames side by side, zoomed together; at 100% panning one pans them all. */
export function Compare(props: {
  shootId: string
  items: GridItem[]
  active: number
  zoom: 'fit' | '100'
  revision: number
  decisionOf: (frameId: string) => FrameDecision | null
}) {
  const stages = useRef<(HTMLDivElement | null)[]>([])
  const syncing = useRef(false)

  // The other panes follow at the same relative position, as their frames may differ in size.
  const follow = (from: number) => {
    if (syncing.current) return
    const source = stages.current[from]
    if (!source) return
    const x = source.scrollLeft / Math.max(1, source.scrollWidth - source.clientWidth)
    const y = source.scrollTop / Math.max(1, source.scrollHeight - source.clientHeight)
    syncing.current = true
    stages.current.forEach((stage, i) => {
      if (!stage || i === from) return
      stage.scrollLeft = x * (stage.scrollWidth - stage.clientWidth)
      stage.scrollTop = y * (stage.scrollHeight - stage.clientHeight)
    })
    requestAnimationFrame(() => {
      syncing.current = false
    })
  }

  return (
    <div className={`compare panes-${props.items.length}`}>
      {props.items.map((item, i) => (
        <ComparePane
          key={item.frameId}
          shootId={props.shootId}
          item={item}
          active={i === props.active}
          zoom={props.zoom}
          revision={props.revision}
          decision={props.decisionOf(item.frameId)}
          stageRef={(element) => {
            stages.current[i] = element
          }}
          onScroll={() => follow(i)}
        />
      ))}
    </div>
  )
}

function ComparePane(props: {
  shootId: string
  item: GridItem
  active: boolean
  zoom: 'fit' | '100'
  revision: number
  decision: FrameDecision | null
  stageRef: (element: HTMLDivElement | null) => void
  onScroll: () => void
}) {
  const { detail, error } = useFrameDetail(props.shootId, props.item.index, props.revision)
  const decision = props.decision ?? detail?.decision ?? null
  return (
    <section className={`compare-pane${props.active ? ' active' : ''}`} aria-current={props.active}>
      <FrameView
        shootId={props.shootId}
        frameId={props.item.frameId}
        detail={detail}
        zoom={props.zoom}
        face={null}
        showFaces={false}
        stageRef={props.stageRef}
        onScroll={props.onScroll}
      />
      <div className="pane-info">
        {error && (
          <p className="error" role="alert">
            {error}
          </p>
        )}
        {detail && <p className="frame-path">{detail.path}</p>}
        {decision && <DecisionLine decision={decision} />}
        {detail && detail.composite !== null && (
          <p className="composite">{`Score ${detail.composite.toFixed(2)}`}</p>
        )}
        {detail?.auto && (
          <ul className="reasons">
            {detail.auto.reasons.map((reason, i) => (
              <li key={`${reason.code}-${i}`}>{reason.text}</li>
            ))}
          </ul>
        )}
      </div>
    </section>
  )
}
