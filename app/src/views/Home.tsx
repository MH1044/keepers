import type { ReactNode } from 'react'
import { formatCount } from '../format'
import type { RecentShoot } from '../types'

function openedAt(timestamp: string): string {
  const date = new Date(timestamp)
  if (Number.isNaN(date.getTime())) return timestamp
  return date.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
}

/** Open a folder (button, drop or a recent shoot). Dropping works anywhere on the window; the
 * zone shows where. */
export function Home(props: {
  recent: RecentShoot[]
  opening: boolean
  notice: string | null
  onOpenFolder: () => void
  onOpenRecent: (path: string) => void
  onForget: (shootId: string) => void
  children?: ReactNode
}) {
  return (
    <main className="home" aria-busy={props.opening}>
      <p className="home-intro">
        Open a folder of photos to start. Keepers never changes your original files.
      </p>
      <button
        type="button"
        className="primary"
        onClick={props.onOpenFolder}
        disabled={props.opening}
      >
        Open folder…
      </button>
      <div className="drop-zone">Drop a folder here</div>
      {props.notice && (
        <p className="error" role="alert">
          {props.notice}
        </p>
      )}
      {props.recent.length > 0 && (
        <section className="recent" aria-labelledby="recent-title">
          <h2 id="recent-title">Recent shoots</h2>
          <ul>
            {props.recent.map((shoot) => {
              const path = shoot.root_path
              const openable = shoot.folder_found && path !== null && !props.opening
              return (
                <li key={shoot.shoot_id} className="recent-row">
                  <button
                    type="button"
                    className="recent-open"
                    disabled={!openable}
                    title={path ?? undefined}
                    onClick={() => path !== null && props.onOpenRecent(path)}
                  >
                    <span className="recent-name">{shoot.name}</span>
                    <span className="muted">{`${formatCount(shoot.frame_count)} frames`}</span>
                    <span className="muted">{openedAt(shoot.last_opened)}</span>
                  </button>
                  {!shoot.folder_found && <span className="badge missing">folder not found</span>}
                  <button
                    type="button"
                    className="link-button"
                    title={`Forget ${shoot.name}`}
                    onClick={() => props.onForget(shoot.shoot_id)}
                  >
                    Forget
                  </button>
                </li>
              )
            })}
          </ul>
        </section>
      )}
      {props.children}
    </main>
  )
}
