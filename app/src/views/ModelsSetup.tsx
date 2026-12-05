import { useEffect, useRef, useState } from 'react'
import * as api from '../api'
import { formatMegabytes } from '../format'
import type { ModelStatus } from '../types'

const GROUPS = [
  { group: 'faces', title: 'Face and eye checks' },
  { group: 'similarity', title: 'Similarity grouping' },
] as const

const OFFLINE_TEXT =
  'Models need a connection to download. Keepers works without them: faces will not be checked.'

function totalSize(models: ModelStatus[]): number {
  return models.reduce((sum, model) => sum + model.size_bytes, 0)
}

function errorText(err: unknown): string {
  const { code, message } = (err ?? {}) as { code?: string; message?: string }
  return code === 'offline' ? OFFLINE_TEXT : String(message ?? err)
}

interface Download {
  jobId: string | null
  done: number
  total: number
}

/** One row per model group with its size, licence and status; downloads on request, with
 * progress, Cancel and Try again. */
export function ModelsSetup(props: { onDone?: () => void }) {
  const [models, setModels] = useState<ModelStatus[] | null>(null)
  const [download, setDownload] = useState<Download | null>(null)
  const [error, setError] = useState<{ text: string; ids: string[] } | null>(null)
  const jobId = useRef<string | null>(null)
  const lastIds = useRef<string[]>([])
  const cancelAsked = useRef(false)

  useEffect(() => {
    let live = true
    const refresh = () => {
      Promise.resolve(api.modelsStatus())
        .then((list) => live && setModels(list ?? []))
        .catch((err) => live && setError({ text: errorText(err), ids: [] }))
    }
    refresh()
    // One model download runs at a time, so every download event is the one to show, whether
    // it started here or from the banner.
    const listening = [
      api.onProgress((event) => {
        if (!live || event.stage !== 'download') return
        jobId.current = event.job_id
        setDownload({ jobId: event.job_id, done: event.done, total: event.total })
      }),
      api.onJobDone((event) => {
        if (!live || event.job_id !== jobId.current) return
        jobId.current = null
        setDownload(null)
        if (!event.ok) setError({ text: errorText(event.error), ids: lastIds.current })
        refresh()
      }),
    ]
    return () => {
      live = false
      listening.forEach((pending) =>
        Promise.resolve(pending)
          .then((stop) => stop?.())
          .catch(() => {}),
      )
    }
  }, [])

  const cancelJob = (id: string) => {
    Promise.resolve(api.cancelJob(id)).catch((err) => setError({ text: errorText(err), ids: [] }))
  }

  const start = (ids: string[], total: number) => {
    lastIds.current = ids
    cancelAsked.current = false
    setError(null)
    setDownload({ jobId: null, done: 0, total })
    Promise.resolve(api.modelsDownload(ids))
      .then((started) => {
        if (!started) return
        jobId.current = started.job_id
        setDownload((current) => (current ? { ...current, jobId: started.job_id } : current))
        if (cancelAsked.current) cancelJob(started.job_id)
      })
      .catch((err) => {
        setDownload(null)
        setError({ text: errorText(err), ids })
      })
  }

  // Cancel before the job has its id cancels it as soon as it has one.
  const cancel = () => {
    const id = download?.jobId ?? jobId.current
    if (id) cancelJob(id)
    else cancelAsked.current = true
  }

  const list = models ?? []
  const faces = list.filter((m) => m.group === 'faces')
  const retryIds = error && error.ids.length > 0 ? error.ids : faces.map((m) => m.id)
  const retrySize = totalSize(list.filter((m) => retryIds.includes(m.id)))

  return (
    <section className="models-setup" aria-labelledby="models-title">
      <h2 id="models-title">Models</h2>
      <ul className="model-rows">
        {GROUPS.map(({ group, title }) => {
          const members = list.filter((m) => m.group === group)
          if (members.length === 0) return null
          const installed = members.every((m) => m.installed)
          const licences = [...new Set(members.map((m) => m.licence))].join(', ')
          return (
            <li key={group} className="model-row">
              <span className="model-title">{title}</span>
              <span className="model-size">{formatMegabytes(totalSize(members))}</span>
              <span className="model-licence">{licences}</span>
              <span className="model-state">{installed ? 'Installed' : 'Not installed'}</span>
              {!installed && (
                <button
                  type="button"
                  disabled={download !== null}
                  onClick={() =>
                    start(
                      members.map((m) => m.id),
                      totalSize(members),
                    )
                  }
                >
                  Download
                </button>
              )}
            </li>
          )
        })}
      </ul>
      {download && (
        <div className="download">
          <div
            role="progressbar"
            aria-label="Download progress"
            aria-valuemin={0}
            aria-valuenow={download.done}
            aria-valuemax={download.total}
            className="progress"
          >
            <div
              className="progress-fill"
              style={{
                width: `${download.total > 0 ? Math.min(100, (download.done / download.total) * 100) : 0}%`,
              }}
            />
          </div>
          <span>{`${formatMegabytes(download.done)} of ${formatMegabytes(download.total)}`}</span>
          <button type="button" onClick={cancel}>
            Cancel
          </button>
        </div>
      )}
      {error && (
        <p className="error" role="alert">
          <span>{error.text}</span>{' '}
          <button type="button" onClick={() => start(retryIds, retrySize)}>
            Try again
          </button>
        </p>
      )}
      <button type="button" className="secondary" onClick={() => props.onDone?.()}>
        Skip for now
      </button>
    </section>
  )
}

/** Shown over the grid while a face model is not installed. */
export function ModelsBanner(props: { models: ModelStatus[]; onDownload: () => void }) {
  const faces = props.models.filter((m) => m.group === 'faces')
  if (faces.length === 0 || faces.every((m) => m.installed)) return null
  return (
    <div className="banner" role="status">
      <span>Face and eye checks are off: the face models are not installed.</span>
      <button type="button" onClick={props.onDownload}>
        {`Download (${formatMegabytes(totalSize(faces))})`}
      </button>
    </div>
  )
}
