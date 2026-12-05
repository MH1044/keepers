import { useEffect, useRef, useState, type CSSProperties } from 'react'
import * as api from '../api'
import { formatExif } from '../format'
import type { GridItem } from '../state/keyboard'
import type { EyeState, FrameDecision, FrameDetail } from '../types'
import { FlagChip, LabelDot, Stars } from './Grid'

// EXIF orientation → the CSS transform that shows the stored preview upright. The preview bytes
// are served as stored; the thumbnail is already upright.
const ORIENT: Record<number, string> = {
  1: '',
  2: 'scaleX(-1)',
  3: 'rotate(180deg)',
  4: 'scaleY(-1)',
  5: 'rotate(270deg) scaleX(-1)',
  6: 'rotate(90deg)',
  7: 'rotate(90deg) scaleX(-1)',
  8: 'rotate(270deg)',
}

const EYES: Record<EyeState, string> = {
  open: 'eyes open',
  closed: 'eyes closed',
  uncertain: 'eyes uncertain',
  too_small: 'too small to judge',
}

/** A frame's detail from the core. The previous answer for the same frame stays on screen while
 * a newer one (after an analysis or a cull change) is on its way. */
export function useFrameDetail(
  shootId: string,
  index: number,
  revision: number,
): { detail: FrameDetail | null; error: string | null } {
  const frame = `${shootId}/${index}`
  const [loaded, setLoaded] = useState<{
    frame: string
    detail: FrameDetail | null
    error: string | null
  } | null>(null)

  useEffect(() => {
    if (index < 0) return
    let live = true
    Promise.resolve(api.frameDetail(shootId, index))
      .then((detail) => live && setLoaded({ frame, detail: detail ?? null, error: null }))
      .catch((err: unknown) => {
        const message = String((err as { message?: unknown })?.message ?? err)
        if (live) setLoaded({ frame, detail: null, error: message })
      })
    return () => {
      live = false
    }
  }, [frame, shootId, index, revision])

  if (!loaded || loaded.frame !== frame) return { detail: null, error: null }
  return { detail: loaded.detail, error: loaded.error }
}

/** The upright frame: its thumbnail first, then the embedded preview turned by its orientation,
 * fitted or at 100%, with the face boxes on top when asked. */
export function FrameView(props: {
  shootId: string
  frameId: string
  detail: FrameDetail | null
  zoom: 'fit' | '100'
  face: number | null
  showFaces: boolean
  stageRef?: (element: HTMLDivElement | null) => void
  onScroll?: () => void
}) {
  const { shootId, frameId, detail, zoom, face } = props
  const thumb = api.imageUrl('thumb', shootId, frameId)
  const preview = api.imageUrl('preview', shootId, frameId)
  const [state, setState] = useState<{ url: string; status: 'loaded' | 'failed' } | null>(null)
  const status = state?.url === preview ? state.status : 'loading'
  const stage = useRef<HTMLDivElement | null>(null)

  const width = detail?.preview_width ?? 0
  const height = detail?.preview_height ?? 0
  const sized = width > 0 && height > 0

  // At 100% the stage scrolls to centre the face Shift+Z chose.
  const faces = detail?.faces ?? []
  const box = face !== null && sized && faces.length > 0 ? faces[face % faces.length] : undefined
  useEffect(() => {
    const element = stage.current
    if (!element || zoom !== '100' || !box) return
    element.scrollTo({
      left: (box.x + box.w / 2) * width - element.clientWidth / 2,
      top: (box.y + box.h / 2) * height - element.clientHeight / 2,
    })
  }, [box, zoom, width, height])

  const setStage = (element: HTMLDivElement | null) => {
    stage.current = element
    props.stageRef?.(element)
  }

  if (!detail || !sized) {
    return (
      <div className="stage" ref={setStage}>
        <img className="thumb-only" src={thumb} alt="" draggable={false} />
      </div>
    )
  }

  const ratio = width / height
  const frameStyle: CSSProperties =
    zoom === '100'
      ? { width: `${width}px`, height: `${height}px` }
      : { width: `min(100cqw, calc(100cqh * ${ratio}))`, aspectRatio: `${width} / ${height}` }
  // For a quarter turn the stored image is the box turned on its side.
  const turned = detail.orientation >= 5 && detail.orientation <= 8
  const imageStyle: CSSProperties = {
    width: turned ? `${(height / width) * 100}%` : '100%',
    height: turned ? `${(width / height) * 100}%` : '100%',
    transform: `translate(-50%, -50%) ${ORIENT[detail.orientation] ?? ''}`,
    opacity: status === 'loaded' ? 1 : 0,
  }

  return (
    <div className={`stage zoom-${zoom}`} ref={setStage} onScroll={props.onScroll}>
      <div className="frame" style={frameStyle}>
        <img className="frame-thumb" src={thumb} alt="" draggable={false} />
        {status !== 'failed' && (
          <img
            className="frame-preview"
            src={preview}
            alt=""
            draggable={false}
            style={imageStyle}
            onLoad={() => setState({ url: preview, status: 'loaded' })}
            onError={() => setState({ url: preview, status: 'failed' })}
          />
        )}
        {props.showFaces &&
          faces.map((f) => (
            <div
              key={f.n}
              className={`face-box eyes-${f.eyes}${box === f ? ' active' : ''}`}
              style={{
                left: `${f.x * 100}%`,
                top: `${f.y * 100}%`,
                width: `${f.w * 100}%`,
                height: `${f.h * 100}%`,
              }}
            >
              <span className="face-label">{EYES[f.eyes]}</span>
            </div>
          ))}
      </div>
      {status === 'failed' && (
        <p className="preview-error" role="alert">
          The preview of this frame could not be read.
        </p>
      )}
    </div>
  )
}

export function DecisionLine(props: { decision: FrameDecision }) {
  const { decision } = props
  return (
    <p className="decision-line">
      <FlagChip flag={decision.flag} />
      {decision.flag === 'none' && <span className="muted">unflagged</span>}
      {decision.stars > 0 && <Stars n={decision.stars} />}
      {decision.label && <LabelDot label={decision.label} />}
      <span className="muted">{decision.source === 'user' ? 'your decision' : 'automatic'}</span>
    </p>
  )
}

/** One frame, large: the preview, its faces, every reason and the EXIF line. */
export function Loupe(props: {
  shootId: string
  item: GridItem
  decision: FrameDecision | null
  zoom: 'fit' | '100'
  face: number | null
  revision: number
  onKey: (key: string) => void
}) {
  const { shootId, item } = props
  const { detail, error } = useFrameDetail(shootId, item.index, props.revision)
  const decision = props.decision ?? detail?.decision ?? null
  const camera = detail
    ? [detail.exif.model, detail.exif.lens].filter((part) => part !== null).join(' · ')
    : ''

  if (item.index < 0) return <div className="loupe loading" aria-busy="true" />

  return (
    <div className="loupe">
      <FrameView
        shootId={shootId}
        frameId={item.frameId}
        detail={detail}
        zoom={props.zoom}
        face={props.face}
        showFaces
      />
      <aside className="loupe-info">
        {error && (
          <p className="error" role="alert">
            {error}
          </p>
        )}
        {detail && (
          <>
            <h2 className="frame-path">{detail.path}</h2>
            <p className="exif">{formatExif(detail.exif)}</p>
            {camera && <p className="muted">{camera}</p>}
          </>
        )}
        {decision && <DecisionLine decision={decision} />}
        <div className="decision-buttons">
          <button type="button" onClick={() => props.onKey('p')}>
            Pick
          </button>
          <button type="button" onClick={() => props.onKey('x')}>
            Reject
          </button>
          <button type="button" onClick={() => props.onKey('u')}>
            Unflag
          </button>
        </div>
        {detail?.auto && (
          <ul className="reasons">
            {detail.auto.reasons.map((reason, i) => (
              <li key={`${reason.code}-${i}`}>{reason.text}</li>
            ))}
          </ul>
        )}
      </aside>
    </div>
  )
}
