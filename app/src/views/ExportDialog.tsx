import { useCallback, useEffect, useId, useRef, useState } from 'react'
import * as api from '../api'
import {
  buildOptions,
  DEFAULT_FORM,
  formProblem,
  moveConfirmation,
  reportText,
  TARGETS,
  type ExportForm,
  type FramesChoice,
  type Transfer,
} from '../state/export'
import type { ExportPlan, ExportReport, JobDone, ProgressEvent, UndoReport } from '../types'

const FRAMES: readonly { value: FramesChoice; text: string }[] = [
  { value: 'picks', text: 'Picks' },
  { value: 'picks-and-rejects', text: 'Picks and rejects' },
  { value: 'all', text: 'All frames' },
  { value: 'stars', text: 'Rated at least…' },
]

// '' stands for null: the editor's default, or the default place for the sidecars.
const REJECT_AS = [
  { value: '', text: 'Default for this editor' },
  { value: 'rating', text: 'Rating −1' },
  { value: 'red', text: 'Red label' },
  { value: 'none', text: 'Not written' },
] as const

const TRANSFER: readonly { value: Transfer; text: string }[] = [
  { value: 'none', text: 'Leave the files where they are' },
  { value: 'copy', text: 'Copy to a folder' },
  { value: 'move', text: 'Move to a folder' },
]

const SIDECARS = [
  { value: '', text: 'Default' },
  { value: 'source', text: 'Beside the originals' },
  { value: 'destination', text: 'At the destination' },
  { value: 'both', text: 'Both' },
] as const

function messageOf(err: unknown): string {
  return String((err as { message?: unknown })?.message ?? err)
}

type Phase =
  | { kind: 'form' }
  | { kind: 'confirm' }
  | { kind: 'running'; done: number; total: number }
  | { kind: 'done'; report: ExportReport | null; undone: UndoReport | null }

/** The export dialog: the editor and the options, a dry-run summary from the core, a
 * confirmation before a move, progress with Cancel, and the result with "Undo this export".
 * Every number and sentence about the files comes from the core. */
export function ExportDialog(props: { shootId: string; onClose: () => void }) {
  const { shootId, onClose } = props
  const id = useId()
  const [form, setForm] = useState<ExportForm>(DEFAULT_FORM)
  const [plan, setPlan] = useState<ExportPlan | null>(null)
  const [phase, setPhase] = useState<Phase>({ kind: 'form' })
  const [error, setError] = useState<string | null>(null)
  const revision = useRef(0) // grows with every change of the form; older plans are dropped
  const jobId = useRef<string | null>(null)
  const cancelAsked = useRef(false)
  const early = useRef(new Map<string, JobDone>()) // job ends that arrived before the job's id
  const stops = useRef<(() => void)[]>([])
  const live = useRef(true)

  const running = phase.kind === 'running'

  const finish = useCallback((event: JobDone) => {
    jobId.current = null
    if (!event.ok && event.error && event.error.code !== 'cancelled') setError(event.error.message)
    if (event.export) {
      setPhase({ kind: 'done', report: event.export, undone: null })
    } else {
      setPlan(null)
      setPhase({ kind: 'form' })
    }
  }, [])

  // Job events are listened to from the first run on, until the dialog closes.
  const listen = useCallback(async () => {
    if (stops.current.length > 0) return
    const onProgress = (event: ProgressEvent) => {
      if (!live.current || event.job_id !== jobId.current) return
      setPhase({ kind: 'running', done: event.done, total: event.total })
    }
    const onDone = (event: JobDone) => {
      if (!live.current) return
      if (event.job_id === jobId.current) finish(event)
      else early.current.set(event.job_id, event)
    }
    const subscriptions = [() => api.onProgress(onProgress), () => api.onJobDone(onDone)]
    for (const subscribe of subscriptions) {
      try {
        const stop = await subscribe()
        if (typeof stop === 'function') stops.current.push(stop)
      } catch {
        // Without events the job still runs; its result is not shown here.
      }
    }
  }, [finish])

  useEffect(() => {
    live.current = true
    const stopping = stops
    return () => {
      live.current = false
      stopping.current.forEach((stop) => stop())
      stopping.current = []
    }
  }, [])

  const update = (patch: Partial<ExportForm>) => {
    revision.current++
    setForm((current) => ({ ...current, ...patch }))
    setPlan(null)
    setError(null)
  }

  const preview = () => {
    const asked = revision.current
    setError(null)
    Promise.resolve(api.exportPlan(shootId, buildOptions(form)))
      .then((planned) => {
        if (live.current && planned && asked === revision.current) setPlan(planned)
      })
      .catch((err) => live.current && setError(messageOf(err)))
  }

  const cancelJob = (job: string) => {
    Promise.resolve(api.cancelJob(job)).catch((err) => live.current && setError(messageOf(err)))
  }

  const run = async (planned: ExportPlan) => {
    setError(null)
    cancelAsked.current = false
    setPhase({ kind: 'running', done: 0, total: 0 })
    await listen()
    try {
      const started = await api.exportRun(planned.plan_id)
      if (!live.current || !started) return
      jobId.current = started.job_id
      const ended = early.current.get(started.job_id)
      if (ended) finish(ended)
      else if (cancelAsked.current) cancelJob(started.job_id)
    } catch (err) {
      if (!live.current) return
      // A stale plan, or one the host no longer has: preview again.
      setPlan(null)
      setPhase({ kind: 'form' })
      setError(messageOf(err))
    }
  }

  const startExport = () => {
    if (!plan) return
    if (plan.moves > 0) setPhase({ kind: 'confirm' })
    else void run(plan)
  }

  const cancel = () => {
    if (!running) {
      onClose()
    } else if (jobId.current) {
      cancelJob(jobId.current)
    } else {
      cancelAsked.current = true
    }
  }

  const undo = (report: ExportReport) => {
    setError(null)
    Promise.resolve(api.exportUndo(report.export_id))
      .then((undone) => {
        if (live.current && undone) setPhase({ kind: 'done', report, undone })
      })
      .catch((err) => live.current && setError(messageOf(err)))
  }

  // Escape closes the dialog when nothing runs; with the move question open it answers no.
  const kind = phase.kind
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || kind === 'running') return
      if (kind === 'confirm') setPhase({ kind: 'form' })
      else onClose()
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [kind, onClose])

  const transferring = form.transfer !== 'none'
  const problem = formProblem(form)
  const editing = phase.kind === 'form' || phase.kind === 'confirm'
  const help = TARGETS.find((t) => t.value === form.target)?.help ?? ''

  return (
    <div className="panel export-dialog" role="dialog" aria-label="Export">
      {editing && (
        <div className="export-form">
          <div className="control export-targets" role="radiogroup" aria-label="Editor">
            {TARGETS.map((t) => (
              <label key={t.value}>
                <input
                  type="radio"
                  name={`${id}-target`}
                  value={t.value}
                  checked={form.target === t.value}
                  onChange={() => update({ target: t.value })}
                />
                {t.text}
              </label>
            ))}
          </div>
          <p className="muted target-help" data-testid="target-help">
            {help}
          </p>

          <div className="control">
            <label htmlFor={`${id}-frames`}>Which frames</label>
            <select
              id={`${id}-frames`}
              value={form.frames}
              onChange={(e) => update({ frames: e.target.value as FramesChoice })}
            >
              {FRAMES.map((o) => (
                <option key={o.value} value={o.value}>
                  {o.text}
                </option>
              ))}
            </select>
            {form.frames === 'stars' && (
              <>
                <label htmlFor={`${id}-min-stars`}>Minimum stars</label>
                <input
                  id={`${id}-min-stars`}
                  type="number"
                  min={1}
                  max={5}
                  step={1}
                  value={form.minStars}
                  onChange={(e) => update({ minStars: Number(e.target.value) })}
                />
              </>
            )}
          </div>

          <div className="control">
            <label htmlFor={`${id}-unrated`}>Stars for a pick without stars</label>
            <input
              id={`${id}-unrated`}
              type="number"
              min={0}
              max={5}
              step={1}
              value={form.unratedPickStars}
              onChange={(e) => update({ unratedPickStars: Number(e.target.value) })}
            />
          </div>

          <div className="control">
            <label htmlFor={`${id}-reject-as`}>Write rejects as</label>
            <select
              id={`${id}-reject-as`}
              value={form.rejectAs ?? ''}
              onChange={(e) =>
                update({
                  rejectAs:
                    e.target.value === '' ? null : (e.target.value as ExportForm['rejectAs']),
                })
              }
            >
              {REJECT_AS.map((o) => (
                <option key={o.value} value={o.value}>
                  {o.text}
                </option>
              ))}
            </select>
          </div>

          <div className="control">
            <label htmlFor={`${id}-transfer`}>Copy or move</label>
            <select
              id={`${id}-transfer`}
              value={form.transfer}
              onChange={(e) => update({ transfer: e.target.value as Transfer })}
            >
              {TRANSFER.map((o) => (
                <option key={o.value} value={o.value}>
                  {o.text}
                </option>
              ))}
            </select>
          </div>

          {transferring && (
            <>
              <div className="control">
                <label htmlFor={`${id}-destination`}>Destination folder</label>
                <input
                  id={`${id}-destination`}
                  type="text"
                  className="folder"
                  value={form.destination}
                  onChange={(e) => update({ destination: e.target.value })}
                />
                <button
                  type="button"
                  className="secondary"
                  onClick={() => {
                    Promise.resolve(api.pickFolder())
                      .then((folder) => {
                        if (live.current && folder) update({ destination: folder })
                      })
                      .catch((err) => live.current && setError(messageOf(err)))
                  }}
                >
                  Choose{'…'}
                </button>
              </div>
              <div className="control">
                <label htmlFor={`${id}-rejects`}>Rejects folder (optional)</label>
                <input
                  id={`${id}-rejects`}
                  type="text"
                  className="folder"
                  value={form.rejectsFolder}
                  onChange={(e) => update({ rejectsFolder: e.target.value })}
                />
              </div>
              <div className="control">
                <label htmlFor={`${id}-sidecars`}>Sidecars</label>
                <select
                  id={`${id}-sidecars`}
                  value={form.sidecars ?? ''}
                  onChange={(e) =>
                    update({
                      sidecars:
                        e.target.value === '' ? null : (e.target.value as ExportForm['sidecars']),
                    })
                  }
                >
                  {SIDECARS.map((o) => (
                    <option key={o.value} value={o.value}>
                      {o.text}
                    </option>
                  ))}
                </select>
              </div>
            </>
          )}

          {plan && (
            <div className="export-plan">
              <p data-testid="export-summary">{plan.summary}</p>
              <ul className="export-conflicts" data-testid="export-conflicts">
                {plan.conflicts.map((c) => (
                  <li key={`${c.path}-${c.code}-${c.message}`}>{c.message}</li>
                ))}
              </ul>
            </div>
          )}

          <div className="export-buttons">
            <button
              type="button"
              className="secondary"
              disabled={problem !== null}
              onClick={preview}
            >
              Preview
            </button>
            <button
              type="button"
              className="primary"
              disabled={plan === null || phase.kind === 'confirm'}
              onClick={startExport}
            >
              Export
            </button>
            <button type="button" className="secondary" onClick={cancel}>
              Cancel
            </button>
          </div>
        </div>
      )}

      {phase.kind === 'confirm' && plan && (
        <div className="export-confirm" role="alertdialog" aria-label="Confirm move">
          <p>{moveConfirmation(plan.moves)}</p>
          <button type="button" className="primary" onClick={() => void run(plan)}>
            Move
          </button>
          <button type="button" className="secondary" onClick={() => setPhase({ kind: 'form' })}>
            {"Don't move"}
          </button>
        </div>
      )}

      {phase.kind === 'running' && (
        <div className="export-running">
          <p>Exporting{'…'}</p>
          <div
            role="progressbar"
            aria-label="Export progress"
            aria-valuemin={0}
            aria-valuenow={phase.done}
            aria-valuemax={phase.total}
            className="progress"
          >
            <div
              className="progress-fill"
              style={{
                width: `${phase.total > 0 ? Math.min(100, (phase.done / phase.total) * 100) : 0}%`,
              }}
            />
          </div>
          <span className="muted">{`${phase.done} of ${phase.total}`}</span>
          <button type="button" className="secondary" onClick={cancel}>
            Cancel
          </button>
        </div>
      )}

      {phase.kind === 'done' && (
        <div className="export-result">
          {phase.report && (
            <>
              {phase.report.cancelled && (
                <p className="muted">The export was cancelled before it finished.</p>
              )}
              <p data-testid="export-report">{reportText(phase.report)}</p>
              {phase.report.errors.length > 0 && (
                <ul className="export-errors">
                  {phase.report.errors.map((e) => (
                    <li key={`${e.path}-${e.code}-${e.message}`}>{e.message}</li>
                  ))}
                </ul>
              )}
            </>
          )}
          {phase.undone && (
            <>
              <p role="status">Export undone.</p>
              {phase.undone.errors.length > 0 && (
                <ul className="export-errors">
                  {phase.undone.errors.map((e) => (
                    <li key={`${e.path}-${e.code}`}>{e.message}</li>
                  ))}
                </ul>
              )}
            </>
          )}
          <div className="export-buttons">
            {phase.report && !phase.undone && (
              <button
                type="button"
                className="secondary"
                onClick={() => phase.report && undo(phase.report)}
              >
                Undo this export
              </button>
            )}
            <button type="button" className="primary" onClick={onClose}>
              Close
            </button>
          </div>
        </div>
      )}

      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
    </div>
  )
}
