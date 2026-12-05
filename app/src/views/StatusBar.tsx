import { formatCount, formatMegabytes } from '../format'
import type { ProgressEvent } from '../types'

function jobText(job: ProgressEvent): string {
  if (job.stage === 'download') {
    return `downloading ${formatMegabytes(job.done)} of ${formatMegabytes(job.total)}`
  }
  return `analysing ${job.stage} ${formatCount(job.done)} of ${formatCount(job.total)}`
}

/** The counts of the latest page, the running job with Cancel, and the files that could not be
 * read. */
export function StatusBar(props: {
  page: { frames: number; picks: number; rejects: number } | null
  job: ProgressEvent | null
  problems: number
  onCancel: () => void
  onShowProblems: () => void
}) {
  const { page, job, problems } = props
  const parts: string[] = []
  if (page) {
    parts.push(
      `${formatCount(page.frames)} frames · ${formatCount(page.picks)} picks · ${formatCount(page.rejects)} rejects`,
    )
  }
  if (job) parts.push(jobText(job))

  return (
    <footer className="status-bar" data-testid="status-bar">
      <span className="status-text">{parts.join(' · ')}</span>
      {job && (
        <button type="button" className="link-button" onClick={props.onCancel}>
          Cancel
        </button>
      )}
      {problems > 0 && (
        <button type="button" className="link-button problems" onClick={props.onShowProblems}>
          {problems === 1
            ? '1 file could not be read'
            : `${formatCount(problems)} files could not be read`}
        </button>
      )}
    </footer>
  )
}
