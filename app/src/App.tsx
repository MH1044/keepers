import { useEffect, useState, useSyncExternalStore } from 'react'
import { isFiltered } from './state/filters'
import { rowAt, rowOf, Store, type StoreState } from './state/store'
import { Compare } from './views/Compare'
import { CullPanel } from './views/CullPanel'
import { ExportDialog } from './views/ExportDialog'
import { FilterBar, Grid, NoMatches } from './views/Grid'
import { Home } from './views/Home'
import { Loupe } from './views/Loupe'
import { ModelsBanner, ModelsSetup } from './views/ModelsSetup'
import { Settings } from './views/Settings'
import { StatusBar } from './views/StatusBar'

const MODIFIERS = new Set(['Shift', 'Control', 'Alt', 'Meta', 'AltGraph', 'CapsLock'])

// Keys read while focus is in a form control belong to that control.
function typing(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false
  return (
    target.tagName === 'INPUT' ||
    target.tagName === 'SELECT' ||
    target.tagName === 'TEXTAREA' ||
    target.isContentEditable
  )
}

function onButton(target: EventTarget | null): boolean {
  return target instanceof HTMLElement && (target.tagName === 'BUTTON' || target.tagName === 'A')
}

const MAC = typeof navigator !== 'undefined' && /Mac/.test(navigator.userAgent)
const CTRL = MAC ? 'Cmd' : 'Ctrl'

const SHORTCUTS: [string, string][] = [
  ['← → ↑ ↓', 'move (grid); previous / next (loupe, compare)'],
  ['Space', 'grid ↔ loupe'],
  ['P / X / U', 'pick / reject / unflag'],
  ['0–5', 'stars'],
  ['6 / 7 / 8 / 9', 'red / yellow / green / blue label (same key again clears)'],
  ['Z, Shift+Z', 'zoom 100%; next face'],
  ['C', 'compare the selection or the group'],
  ['G', 'expand or collapse the group'],
  ['Shift+arrows', 'extend the selection (grid)'],
  [`${CTRL}+Z / ${CTRL}+Shift+Z`, 'undo / redo'],
  ['Esc', 'back to grid; clear selection'],
  ['?', 'shortcut overlay'],
  [`${CTRL}+E`, 'export'],
  [`${CTRL}+O`, 'open folder'],
]

function ShortcutOverlay() {
  return (
    <div className="overlay" role="dialog" aria-label="Keyboard shortcuts">
      <table className="shortcuts">
        <tbody>
          {SHORTCUTS.map(([keys, action]) => (
            <tr key={keys}>
              <th scope="row">
                <kbd>{keys}</kbd>
              </th>
              <td>{action}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  )
}

function Problems(props: { state: StoreState; onClose: () => void }) {
  const errors = props.state.status?.errors ?? []
  return (
    <div className="panel problems" role="dialog" aria-label="Files that could not be read">
      <ul>
        {errors.map((problem) => (
          <li key={`${problem.path}-${problem.code}`}>
            <span className="problem-path">{problem.path}</span>
            <span className="muted">{problem.message}</span>
          </li>
        ))}
      </ul>
      <button type="button" className="secondary close" onClick={props.onClose}>
        Close
      </button>
    </div>
  )
}

function ShootScreen(props: { store: Store; state: StoreState }) {
  const { store, state } = props
  const { shoot, status, view } = state
  if (!shoot) return null
  const shootId = shoot.shoot_id
  const downloading = state.job?.stage === 'download'
  const empty = state.counts !== null && state.total === 0 && isFiltered(state.filter)
  const current = view.items[view.cursor]
  const notice = view.notice ?? state.notice

  return (
    <>
      {!downloading && <ModelsBanner models={state.models} onDownload={store.downloadFaceModels} />}
      <FilterBar value={state.filter} onChange={store.setFilter} />
      <div className="workspace">
        <main className="view">
          {view.view === 'grid' &&
            (empty ? (
              <NoMatches onClear={store.clearFilters} />
            ) : (
              <Grid
                shootId={shootId}
                total={state.total}
                columns={view.columns}
                cursor={view.cursor}
                selection={view.selection}
                rowAt={(position) => rowAt(state, position)}
                onRange={store.setVisibleRange}
                onColumns={store.setColumns}
                onSelect={store.setCursor}
                onOpen={store.openLoupe}
              />
            ))}
          {view.view === 'loupe' && current && (
            <Loupe
              shootId={shootId}
              item={current}
              decision={rowAt(state, view.cursor)?.decision ?? null}
              zoom={view.zoom}
              face={view.face}
              revision={state.revision}
              onKey={(key) => store.keyDown({ key })}
            />
          )}
          {view.view === 'compare' && (
            <Compare
              shootId={shootId}
              items={view.compare}
              active={view.compareCursor}
              zoom={view.zoom}
              revision={state.revision}
              decisionOf={(frameId) => rowOf(state, frameId)?.decision ?? null}
            />
          )}
        </main>
        <aside className="side">
          <h2 className="shoot-name">{shoot.name}</h2>
          {status && (
            <CullPanel
              key={shootId}
              shootId={shootId}
              settings={status.settings}
              enabled={status.analysed && state.analysisJob === null}
              onUpdated={store.cullUpdated}
            />
          )}
        </aside>
      </div>
      {notice && (
        <p className="notice" role="alert">
          {notice}
        </p>
      )}
      <StatusBar
        page={state.counts}
        job={state.job}
        problems={status?.errors.length ?? 0}
        onCancel={store.cancelJob}
        onShowProblems={() => store.openPanel('problems')}
      />
    </>
  )
}

export default function App() {
  const [store] = useState(() => new Store())
  const state = useSyncExternalStore(store.subscribe, store.getState)

  useEffect(() => {
    store.start()
    return store.stop
  }, [store])

  // The one keyboard listener: every key goes through the reducer in the store.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (typing(event.target) || MODIFIERS.has(event.key)) return
      if ((event.key === ' ' || event.key === 'Enter') && onButton(event.target)) return
      const panel = store.getState().panel
      if (panel !== 'none') {
        // The export dialog decides itself: Escape does not close it while an export runs.
        if (event.key === 'Escape' && panel !== 'export') store.closePanel()
        return
      }
      const ctrl = event.ctrlKey || event.metaKey
      const lower = event.key.toLowerCase()
      if (event.key === ' ' || event.key.startsWith('Arrow') || (ctrl && 'zoe'.includes(lower))) {
        event.preventDefault()
      }
      store.keyDown({
        key: event.key,
        shift: event.shiftKey,
        ctrl: event.ctrlKey,
        meta: event.metaKey,
        alt: event.altKey,
      })
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [store])

  const facesMissing = state.models.some((m) => m.group === 'faces' && !m.installed)
  const firstRun =
    state.recentLoaded && state.recent.length === 0 && facesMissing && !state.setupDismissed

  return (
    <div className="app">
      <header className="toolbar">
        <span className="brand">Keepers</span>
        <span className="spacer" />
        {state.screen === 'shoot' && (
          <>
            <button type="button" className="secondary" onClick={store.goHome}>
              Home
            </button>
            <button type="button" className="secondary" onClick={store.openFolder}>
              Open folder…
            </button>
          </>
        )}
        <button type="button" className="secondary" onClick={() => store.openPanel('settings')}>
          Settings
        </button>
      </header>

      {state.screen === 'home' ? (
        <Home
          recent={state.recent}
          opening={state.opening}
          notice={state.notice}
          onOpenFolder={store.openFolder}
          onOpenRecent={store.openPath}
          onForget={store.forget}
        >
          {firstRun && <ModelsSetup onDone={store.dismissSetup} />}
        </Home>
      ) : (
        <ShootScreen store={store} state={state} />
      )}

      {state.view.overlay && <ShortcutOverlay />}
      {state.panel === 'settings' && (
        <Settings onClose={store.closePanel} onSaved={store.settingsSaved} />
      )}
      {state.panel === 'problems' && <Problems state={state} onClose={store.closePanel} />}
      {state.panel === 'export' && state.shoot && (
        <ExportDialog shootId={state.shoot.shoot_id} onClose={store.closePanel} />
      )}
    </div>
  )
}
