import { useId, useRef, useState } from 'react'
import * as api from '../api'
import type { CullSettings, CullUpdate } from '../types'

const FOCUS = [
  { value: 'lenient', text: 'Lenient' },
  { value: 'normal', text: 'Normal' },
  { value: 'strict', text: 'Strict' },
] as const

const GROUPING = [
  { value: 'loose', text: 'Loose' },
  { value: 'normal', text: 'Normal' },
  { value: 'strict', text: 'Strict' },
] as const

function changedText(n: number): string {
  return n === 1 ? '1 decision changed' : `${n} decisions changed`
}

function sameSettings(a: CullSettings, b: CullSettings | null): boolean {
  return b !== null && (Object.keys(b) as (keyof CullSettings)[]).every((key) => a[key] === b[key])
}

/** The controls that steer the automatic cull. Each change runs the cull again in the core, which
 * says how many decisions changed. */
export function CullPanel(props: {
  shootId: string
  settings: CullSettings
  enabled: boolean
  onUpdated: (u: CullUpdate) => void
}) {
  const { shootId, enabled, onUpdated } = props
  // The settings shown: the ones given, or the ones last sent since they were given.
  const [shown, setShown] = useState({ from: props.settings, settings: props.settings })
  const [pending, setPending] = useState(false)
  const [result, setResult] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)
  const latest = useRef(0) // the number of the newest request
  const outstanding = useRef(0)
  const newest = useRef<CullSettings | null>(null)

  let settings = shown.settings
  if (shown.from !== props.settings) {
    settings = props.settings
    setShown({ from: props.settings, settings })
  }

  // Every change is sent at once (a dragged slider sends each step); only the newest answer is
  // shown. When an older request finishes last, the newest settings are sent again, so the cull
  // always ends where the controls are.
  const send = (next: CullSettings) => {
    const mine = ++latest.current
    newest.current = next
    outstanding.current++
    setPending(true)
    setError(null)
    let again = false
    Promise.resolve(api.cullSet(shootId, next))
      .then((update) => {
        if (!update) return
        if (mine === latest.current) {
          setResult(changedText(update.changed))
          onUpdated(update)
        } else if (outstanding.current === 1 && !sameSettings(update.settings, newest.current)) {
          again = true
        }
      })
      .catch((err: unknown) => {
        if (mine !== latest.current) return
        setResult(null)
        setError(String((err as { message?: unknown })?.message ?? err))
      })
      .finally(() => {
        outstanding.current--
        if (again && newest.current) send(newest.current)
        else if (outstanding.current === 0) setPending(false)
      })
  }

  const change = <K extends keyof CullSettings>(key: K, value: CullSettings[K]) => {
    const next = { ...props.settings, [key]: value }
    setShown({ from: props.settings, settings: next })
    send(next)
  }

  const disabled = !enabled
  const id = useId()

  return (
    <section className="cull-panel" aria-label="Cull">
      <div className="control">
        <label htmlFor={`${id}-keep`}>Keep about</label>
        <input
          id={`${id}-keep`}
          type="range"
          min={5}
          max={80}
          step={5}
          value={settings.keep_percent}
          disabled={disabled}
          onChange={(e) => change('keep_percent', Number(e.target.value))}
        />
        <output htmlFor={`${id}-keep`}>{`${settings.keep_percent}%`}</output>
      </div>

      <div className="control" role="radiogroup" aria-label="Per scene or whole shoot">
        <label>
          <input
            type="radio"
            name={`${id}-per`}
            checked={settings.per === 'scene'}
            disabled={disabled}
            onChange={() => change('per', 'scene')}
          />
          Per scene
        </label>
        <label>
          <input
            type="radio"
            name={`${id}-per`}
            checked={settings.per === 'shoot'}
            disabled={disabled}
            onChange={() => change('per', 'shoot')}
          />
          Whole shoot
        </label>
      </div>

      <div className="control">
        <label htmlFor={`${id}-focus`}>Focus</label>
        <select
          id={`${id}-focus`}
          value={settings.focus}
          disabled={disabled}
          onChange={(e) => change('focus', e.target.value as CullSettings['focus'])}
        >
          {FOCUS.map((o) => (
            <option key={o.value} value={o.value}>
              {o.text}
            </option>
          ))}
        </select>
      </div>

      <div className="control">
        <label>
          <input
            type="checkbox"
            checked={settings.reject_closed_eyes}
            disabled={disabled}
            onChange={(e) => change('reject_closed_eyes', e.target.checked)}
          />
          Reject closed eyes
        </label>
      </div>

      <div className="control">
        <label>
          <input
            type="checkbox"
            checked={settings.one_per_group}
            disabled={disabled}
            onChange={(e) => change('one_per_group', e.target.checked)}
          />
          One per burst
        </label>
      </div>

      <div className="control">
        <label htmlFor={`${id}-grouping`}>Grouping</label>
        <select
          id={`${id}-grouping`}
          value={settings.strictness}
          disabled={disabled}
          onChange={(e) => change('strictness', e.target.value as CullSettings['strictness'])}
        >
          {GROUPING.map((o) => (
            <option key={o.value} value={o.value}>
              {o.text}
            </option>
          ))}
        </select>
      </div>

      <p className="cull-state" role="status">
        {disabled
          ? 'Available when analysis finishes.'
          : pending
            ? 'Updating the cull…'
            : (error ?? result ?? '')}
      </p>
    </section>
  )
}
