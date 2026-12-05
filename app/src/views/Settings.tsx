import { useEffect, useState } from 'react'
import * as api from '../api'
import type { Settings as AppSettings } from '../types'
import { ModelsSetup } from './ModelsSetup'

function messageOf(err: unknown): string {
  return String((err as { message?: unknown })?.message ?? err)
}

/** Settings: General (threads, advance after flag, update check) and Models. Every change is
 * written by the core, which checks it. */
export function Settings(props: { onClose: () => void; onSaved: (settings: AppSettings) => void }) {
  const { onSaved } = props
  const [tab, setTab] = useState<'general' | 'models'>('general')
  const [settings, setSettings] = useState<AppSettings | null>(null)
  const [threads, setThreads] = useState('')
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    let live = true
    Promise.resolve(api.settingsGet())
      .then((loaded) => {
        if (!live || !loaded) return
        setSettings(loaded)
        setThreads(String(loaded.threads))
      })
      .catch((err) => live && setError(messageOf(err)))
    return () => {
      live = false
    }
  }, [])

  const save = (next: AppSettings) => {
    Promise.resolve(api.settingsSet(next))
      .then((saved) => {
        if (!saved) return
        setSettings(saved)
        setThreads(String(saved.threads))
        setError(null)
        onSaved(saved)
      })
      .catch((err) => setError(messageOf(err)))
  }

  const saveThreads = () => {
    if (!settings) return
    const value = Number(threads)
    if (threads.trim() === '' || !Number.isInteger(value)) {
      setThreads(String(settings.threads))
      return
    }
    if (value !== settings.threads) save({ ...settings, threads: value })
  }

  return (
    <div className="panel settings" role="dialog" aria-label="Settings">
      <div className="tabs" role="tablist">
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'general'}
          onClick={() => setTab('general')}
        >
          General
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === 'models'}
          onClick={() => setTab('models')}
        >
          Models
        </button>
      </div>
      {tab === 'general' ? (
        <div role="tabpanel" className="settings-general">
          {settings && (
            <>
              <div className="control">
                <label htmlFor="settings-threads">Threads</label>
                <input
                  id="settings-threads"
                  type="number"
                  min={0}
                  max={64}
                  step={1}
                  value={threads}
                  onChange={(e) => setThreads(e.target.value)}
                  onBlur={saveThreads}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') saveThreads()
                  }}
                />
                <span className="muted">0 = automatic</span>
              </div>
              <label className="check">
                <input
                  type="checkbox"
                  checked={settings.advance_after_flag}
                  onChange={(e) => save({ ...settings, advance_after_flag: e.target.checked })}
                />
                Advance after flag
              </label>
              <label className="check">
                <input
                  type="checkbox"
                  checked={settings.update_check}
                  onChange={(e) => save({ ...settings, update_check: e.target.checked })}
                />
                Check for updates
              </label>
            </>
          )}
          {error && (
            <p className="error" role="alert">
              {error}
            </p>
          )}
        </div>
      ) : (
        <div role="tabpanel">
          <ModelsSetup onDone={props.onClose} />
        </div>
      )}
      <button type="button" className="secondary close" onClick={props.onClose}>
        Close
      </button>
    </div>
  )
}
