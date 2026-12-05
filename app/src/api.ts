// The only file that calls invoke or listen: every command and event the window uses goes
// through here, so the boundary to the core stays typed and in one place. Arguments are passed
// in snake_case, exactly as the host's commands name them. Every function returns a promise that
// rejects with an ApiError {code, message}.
import { invoke, type InvokeArgs } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { open } from '@tauri-apps/plugin-dialog'
import type {
  ApiError,
  AppInfo,
  ChangedFrame,
  CullSettings,
  CullUpdate,
  DecisionChange,
  ExportOptions,
  ExportPlan,
  Filter,
  FrameDetail,
  FramesPage,
  GroupDetail,
  JobDone,
  JobStarted,
  ModelStatus,
  ProgressEvent,
  RecentShoot,
  Settings,
  ShootOpened,
  ShootStatus,
  UndoReport,
} from './types'

function toApiError(err: unknown): ApiError {
  if (typeof err === 'object' && err !== null && 'code' in err && 'message' in err) {
    return { code: String(err.code), message: String(err.message) }
  }
  if (err instanceof Error) return { code: 'internal', message: err.message }
  return { code: 'internal', message: String(err) }
}

async function call<T>(command: string, args?: InvokeArgs): Promise<T> {
  try {
    return await invoke<T>(command, args)
  } catch (err) {
    throw toApiError(err)
  }
}

export function appInfo(): Promise<AppInfo> {
  return call<AppInfo>('app_info')
}

/** The system's folder picker; null when it is closed without a choice. */
export async function pickFolder(): Promise<string | null> {
  try {
    return await open({ directory: true, multiple: false })
  } catch (err) {
    throw toApiError(err)
  }
}

export function openShoot(path: string): Promise<ShootOpened> {
  return call<ShootOpened>('shoot_open', { path })
}

export function recentShoots(): Promise<RecentShoot[]> {
  return call<RecentShoot[]>('shoot_recent')
}

export async function forgetShoot(shootId: string): Promise<void> {
  await call<null>('shoot_forget', { shoot_id: shootId })
}

export function shootStatus(shootId: string): Promise<ShootStatus> {
  return call<ShootStatus>('shoot_status', { shoot_id: shootId })
}

export function startAnalysis(shootId: string): Promise<JobStarted> {
  return call<JobStarted>('analysis_start', { shoot_id: shootId })
}

export async function cancelJob(jobId: string): Promise<void> {
  await call<null>('job_cancel', { job_id: jobId })
}

export function framesPage(
  shootId: string,
  offset: number,
  limit: number,
  filter: Filter,
  collapseGroups: boolean,
  expand: string[],
): Promise<FramesPage> {
  return call<FramesPage>('frames_page', {
    shoot_id: shootId,
    offset,
    limit,
    filter,
    collapse_groups: collapseGroups,
    expand,
  })
}

export function frameDetail(shootId: string, index: number): Promise<FrameDetail> {
  return call<FrameDetail>('frame_detail', { shoot_id: shootId, index })
}

export function groupDetail(shootId: string, groupId: string): Promise<GroupDetail> {
  return call<GroupDetail>('group_detail', { shoot_id: shootId, group_id: groupId })
}

export function setDecision(
  shootId: string,
  frames: string[],
  change: DecisionChange,
): Promise<ChangedFrame[]> {
  return call<ChangedFrame[]>('decision_set', { shoot_id: shootId, frames, change })
}

export function undo(shootId: string): Promise<ChangedFrame[]> {
  return call<ChangedFrame[]>('decision_undo', { shoot_id: shootId })
}

export function redo(shootId: string): Promise<ChangedFrame[]> {
  return call<ChangedFrame[]>('decision_redo', { shoot_id: shootId })
}

export function cullGet(shootId: string): Promise<CullSettings> {
  return call<CullSettings>('cull_get', { shoot_id: shootId })
}

export function cullSet(shootId: string, settings: CullSettings): Promise<CullUpdate> {
  return call<CullUpdate>('cull_set', { shoot_id: shootId, settings })
}

/** Plans an export of an open shoot; nothing is written. The host keeps the plan for exportRun. */
export function exportPlan(shootId: string, options: ExportOptions): Promise<ExportPlan> {
  return call<ExportPlan>('export_plan', { shoot_id: shootId, options })
}

/** Runs a planned export as a job; its job-done event carries the report. */
export function exportRun(planId: string): Promise<JobStarted> {
  return call<JobStarted>('export_run', { plan_id: planId })
}

export function exportUndo(exportId: string): Promise<UndoReport> {
  return call<UndoReport>('export_undo', { export_id: exportId })
}

export function modelsStatus(): Promise<ModelStatus[]> {
  return call<ModelStatus[]>('models_status')
}

export function modelsDownload(ids: string[]): Promise<JobStarted> {
  return call<JobStarted>('models_download', { ids })
}

export function settingsGet(): Promise<Settings> {
  return call<Settings>('settings_get')
}

export function settingsSet(settings: Settings): Promise<Settings> {
  return call<Settings>('settings_set', { settings })
}

/** `keepers://progress`; resolves to the function that stops listening. */
export async function onProgress(handler: (e: ProgressEvent) => void): Promise<() => void> {
  try {
    return await listen<ProgressEvent>('keepers://progress', (event) => handler(event.payload))
  } catch (err) {
    throw toApiError(err)
  }
}

/** `keepers://job-done`; resolves to the function that stops listening. */
export async function onJobDone(handler: (e: JobDone) => void): Promise<() => void> {
  try {
    return await listen<JobDone>('keepers://job-done', (event) => handler(event.payload))
  } catch (err) {
    throw toApiError(err)
  }
}

/** A folder dropped on the window: the first dropped path. */
export async function onDropFolder(handler: (path: string) => void): Promise<() => void> {
  try {
    return await getCurrentWebview().onDragDropEvent((event) => {
      if (event.payload.type === 'drop' && event.payload.paths.length > 0) {
        handler(event.payload.paths[0])
      }
    })
  } catch (err) {
    throw toApiError(err)
  }
}

// Custom schemes are served as http://<scheme>.localhost/ by WebView2 on Windows and as
// <scheme>://localhost/ by the other platforms' webviews.
function schemeBase(): string {
  const windows = typeof navigator !== 'undefined' && /Windows/.test(navigator.userAgent)
  return windows ? 'http://keepers.localhost/' : 'keepers://localhost/'
}

/** The thumbnail (upright) or the embedded preview (as stored, not rotated) of a frame. */
export function imageUrl(kind: 'thumb' | 'preview', shootId: string, frameId: string): string {
  return `${schemeBase()}${kind}/${shootId}/${frameId}`
}

/** The 512 px crop of face `n` of a frame. */
export function faceUrl(shootId: string, frameId: string, n: number): string {
  return `${schemeBase()}face/${shootId}/${frameId}/${n}`
}
