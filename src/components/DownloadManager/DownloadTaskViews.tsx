import {
  AlertTriangle,
  Database,
  Download,
  FolderOpen,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  Square,
  Trash2,
  X,
} from 'lucide-react'
import { useI18n } from '../../i18n'
import type { DownloadProgress, MsFileEntry } from '../../store/types'
import { formatETA, formatSize, formatSpeed } from '../../utils/format'
import { pathJoin } from '../../utils/path'
import { PathText, surfaceClassName } from '../ui'
import { StatusBadge } from './DownloadPrimitives'

export function downloadSourceName(value: string): string {
  return value === 'modelscope' ? 'ModelScope' : 'HuggingFace'
}

export function downloadTaskLocalPath(task: DownloadProgress): string {
  return task.path || pathJoin(task.saveDir, task.repoId, task.remotePath || task.fileName)
}

function downloadProgressPct(downloaded: number, total: number): number {
  return total > 0 ? Math.max(0, Math.min(100, (downloaded / total) * 100)) : 0
}

function modelTypeColor(fileType: string): string {
  switch (fileType) {
    case 'mmproj':
      return 'bg-purple-100 text-purple-700 dark:bg-purple-950/40 dark:text-purple-300'
    case 'attachment':
    case 'imatrix':
      return 'bg-ui-inset text-ui-body'
    default:
      return 'bg-blue-100 text-blue-700 dark:bg-blue-950/40 dark:text-blue-300'
  }
}

export function useDownloadTaskHelpers(queuedTaskIds: string[]) {
  const { t } = useI18n()
  const ui = t.downloadWorkspace

  const taskStatusLabel = (task: DownloadProgress) => ({
    active: t.downloadPage.active,
    paused: t.downloadPage.paused,
    pausing: ui.pausing,
    queued: t.downloadPage.queued,
    completed: t.modelRepo.done,
    cancelled: t.modelRepo.cancelled,
    error: t.downloadPage.failed,
  }[task.status] || task.status)

  const taskEtaText = (task: DownloadProgress) => {
    const eta = formatETA(task.downloaded, task.total, task.speed || 0)
    return eta || ui.etaPending
  }

  const queueStateDetail = (task: DownloadProgress) => {
    const index = queuedTaskIds.indexOf(task.id)
    if (index >= 0) return `${ui.queuePosition} ${index + 1} / ${queuedTaskIds.length}`
    if (task.status === 'active') return ui.runningNow
    if (task.status === 'queued') return t.downloadPage.queued
    return ui.notQueued
  }

  const retrySuggestion = (task: DownloadProgress) => {
    const message = (task.error || '').toLowerCase()
    if (task.remoteChanged || message.includes('corrupt') || message.includes('does not support resume') || message.includes('larger than expected')) {
      return ui.retryAdviceRedownload
    }
    if (message.includes('403') || message.includes('404') || message.includes('access denied') || message.includes('not found')) {
      return ui.retryAdvicePermission
    }
    if (message.includes('429') || message.includes('timeout') || message.includes('network') || message.includes('connection') || message.includes('http 5')) {
      return ui.retryAdviceNetwork
    }
    return ui.retryAdviceGeneric
  }

  return {
    taskStatusLabel,
    taskEtaText,
    queueStateDetail,
    retrySuggestion,
  }
}

export interface DownloadTaskCardProps {
  task: DownloadProgress
  isSelected: boolean
  modelImportStatus: string
  statusLabel: string
  etaText: string
  queueDetail: string
  retryAdvice: string
  onSelect: (taskId: string) => void
  onPause: (task: DownloadProgress) => void
  onCancelActive: (task: DownloadProgress) => void
  onResume: (task: DownloadProgress) => void
  onCancelPersisted: (task: DownloadProgress) => void
  onImportCompleted: (task: DownloadProgress) => void
  onOpenLocation: (task: DownloadProgress) => void
  onDeleteCompleted: (task: DownloadProgress) => void
  onRetry: (taskId: string) => void
  onRedownload: (taskId: string) => void
}

export function DownloadTaskCard({
  task,
  isSelected,
  modelImportStatus,
  statusLabel,
  etaText,
  queueDetail,
  retryAdvice,
  onSelect,
  onPause,
  onCancelActive,
  onResume,
  onCancelPersisted,
  onImportCompleted,
  onOpenLocation,
  onDeleteCompleted,
  onRetry,
  onRedownload,
}: DownloadTaskCardProps) {
  const { t } = useI18n()
  const ui = t.downloadWorkspace
  const pct = downloadProgressPct(task.downloaded, task.total)
  const barColor = task.status === 'active'
    ? 'bg-blue-500'
    : (task.status === 'paused' || task.status === 'pausing')
      ? 'bg-amber-500'
      : task.status === 'error'
        ? 'bg-rose-500'
        : 'bg-emerald-500'

  return (
    <div
      role="button"
      tabIndex={0}
      aria-pressed={isSelected}
      data-selected={isSelected}
      onClick={() => onSelect(task.id)}
      onKeyDown={event => {
        if (event.target === event.currentTarget && (event.key === 'Enter' || event.key === ' ')) {
          event.preventDefault()
          onSelect(task.id)
        }
      }}
      className="console-list-row min-w-0 border-b border-ui-line px-4 py-4 text-left last:border-b-0"
    >
      <div className="flex min-w-0 flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <StatusBadge status={task.status} label={statusLabel} />
            {task.remoteChanged && (
              <span title={t.downloadPage.remoteChangedTip}>
                <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-500" />
              </span>
            )}
          </div>
          <div className="mt-2 truncate text-sm font-medium text-ui-ink" title={task.fileName}>
            {task.fileName}
          </div>
          <div className="mt-1 flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-xs text-ui-muted">
            <span className="shrink-0">{downloadSourceName(task.source)}</span>
            <span className="min-w-0 max-w-full truncate" title={task.repoId}>{task.repoId}</span>
          </div>
          {task.remotePath && task.remotePath !== task.fileName && (
            <PathText value={task.remotePath} maxLength={88} className="mt-1 max-w-full text-ui-muted" />
          )}
        </div>

        <div className="flex shrink-0 flex-wrap items-center gap-1 sm:justify-end">
          {task.status === 'active' && (
            <>
              <button
                onClick={() => onPause(task)}
                className="rounded-lg p-2 text-amber-600 transition hover:bg-amber-50 dark:hover:bg-amber-950/30"
                title={t.modelRepo.pause}
              >
                <Pause className="h-4 w-4" />
              </button>
              <button
                onClick={() => onCancelActive(task)}
                className="rounded-lg p-2 text-rose-500 transition hover:bg-rose-50 dark:hover:bg-rose-950/30"
                title={t.modelRepo.cancel}
              >
                <Square className="h-4 w-4" />
              </button>
            </>
          )}

          {task.status === 'paused' && (
            <>
              <button
                onClick={() => onResume(task)}
                className="rounded-lg p-2 text-emerald-600 transition hover:bg-emerald-50 dark:hover:bg-emerald-950/30"
                title={t.modelRepo.resume}
              >
                <Play className="h-4 w-4" />
              </button>
              <button
                onClick={() => onCancelPersisted(task)}
                className="rounded-lg p-2 text-rose-500 transition hover:bg-rose-50 dark:hover:bg-rose-950/30"
                title={t.modelRepo.cancel}
              >
                <X className="h-4 w-4" />
              </button>
            </>
          )}

          {task.status === 'completed' && (
            <>
              <button
                onClick={() => onImportCompleted(task)}
                className="inline-flex items-center gap-1 rounded-lg bg-emerald-50 px-2.5 py-2 text-xs font-medium text-emerald-700 transition hover:bg-emerald-100 dark:bg-emerald-950/40 dark:text-emerald-300 dark:hover:bg-emerald-950/70"
                title={ui.addToModelRepo}
              >
                <Database className="h-3.5 w-3.5" />
                <span>{ui.addToModelRepo}</span>
              </button>
              <button
                onClick={() => onOpenLocation(task)}
                className="inline-flex items-center gap-1 rounded-lg bg-ui-inset px-2.5 py-2 text-xs font-medium text-ui-body transition hover:bg-ui-hover"
                title={ui.openLocation}
              >
                <FolderOpen className="h-3.5 w-3.5" />
                <span>{ui.openLocation}</span>
              </button>
            </>
          )}

          {(task.status === 'completed' || task.status === 'cancelled') && task.path && (
            <button
              onClick={() => onDeleteCompleted(task)}
              className="rounded-lg p-2 text-ui-muted transition hover:bg-ui-hover hover:text-rose-500"
              title={t.common.delete}
            >
              <Trash2 className="h-4 w-4" />
            </button>
          )}

          {task.status === 'error' && (
            <>
              <button
                onClick={() => onRetry(task.id)}
                className="inline-flex items-center gap-1 rounded-lg bg-ui-action px-2.5 py-2 text-xs font-medium text-ui-action-ink transition hover:bg-ui-action-hover"
                title={t.downloadPage.retry}
              >
                <RotateCcw className="h-3.5 w-3.5" />
                <span>{t.downloadPage.retry}</span>
              </button>
              <button
                onClick={() => onRedownload(task.id)}
                className="inline-flex items-center gap-1 rounded-lg bg-amber-50 px-2.5 py-2 text-xs font-medium text-amber-700 transition hover:bg-amber-100 dark:bg-amber-950/40 dark:text-amber-300 dark:hover:bg-amber-950/70"
                title={t.downloadPage.redownload}
              >
                <RefreshCw className="h-3.5 w-3.5" />
                <span>{t.downloadPage.redownload}</span>
              </button>
            </>
          )}
        </div>
      </div>

      <div className="mt-3 h-1.5 overflow-hidden rounded-full bg-ui-line">
        <div className={`h-full rounded-full ${barColor} transition-all duration-300`} style={{ width: `${pct}%` }} />
      </div>

      <div className="mt-3 grid min-w-0 grid-cols-2 gap-2 text-xs sm:grid-cols-4">
        <div className="min-w-0">
          <div className="text-ui-muted">{ui.progress}</div>
          <div className="mt-0.5 truncate text-ui-body">{pct.toFixed(1)}%</div>
        </div>
        <div className="min-w-0">
          <div className="text-ui-muted">{ui.downloaded}</div>
          <div className="mt-0.5 truncate text-ui-body">{formatSize(task.downloaded)} / {formatSize(task.total)}</div>
        </div>
        <div className="min-w-0">
          <div className="text-ui-muted">{ui.speed}</div>
          <div className="mt-0.5 truncate text-ui-body">{task.status === 'active' ? formatSpeed(task.speed || 0) : '-'}</div>
        </div>
        <div className="min-w-0">
          <div className="text-ui-muted">{ui.eta}</div>
          <div className="mt-0.5 truncate text-ui-body">{task.status === 'active' ? etaText : queueDetail}</div>
        </div>
      </div>

      {task.status === 'error' && (
        <div className="mt-3 rounded-lg border border-rose-200 bg-rose-50 px-3 py-2 text-xs leading-5 text-rose-700 dark:border-rose-900/60 dark:bg-rose-950/25 dark:text-rose-300">
          <div className="truncate font-medium" title={task.error || t.modelRepo.failed}>{task.error || t.modelRepo.failed}</div>
          <div className="mt-1 text-rose-600 dark:text-rose-300">{retryAdvice}</div>
        </div>
      )}

      {task.status === 'completed' && (
        <PathText value={downloadTaskLocalPath(task)} maxLength={110} className="mt-3 max-w-full text-xs text-ui-muted" />
      )}

      {modelImportStatus && isSelected && (
        <div className="mt-3 truncate rounded-lg border border-ui-line bg-ui-surface px-3 py-2 text-xs text-ui-muted" title={modelImportStatus}>
          {modelImportStatus}
        </div>
      )}
    </div>
  )
}

export interface DownloadBrowseFileRowProps {
  file: MsFileEntry
  task: DownloadProgress | undefined
  onDownload: (file: MsFileEntry) => void
  onPause: (file: MsFileEntry) => void
  onCancel: (file: MsFileEntry) => void
  onResume: (task: DownloadProgress) => void
}

export function DownloadBrowseFileRow({
  file,
  task,
  onDownload,
  onPause,
  onCancel,
  onResume,
}: DownloadBrowseFileRowProps) {
  const { t } = useI18n()
  const ui = t.downloadWorkspace
  const pending = task?.status === 'active' || task?.status === 'pausing' || task?.status === 'queued'
  const pct = task ? downloadProgressPct(task.downloaded, task.total) : 0
  const typeLabel = {
    mmproj: t.modelRepo.typeMmproj,
    imatrix: t.modelRepo.typeImatrix,
    attachment: t.modelRepo.typeAttachment,
  }[file.file_type] || t.modelRepo.typeModel

  return (
    <div className="min-w-0 border-b border-ui-line px-4 py-4 last:border-b-0">
      <div className="flex min-w-0 flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
        <div className="min-w-0 flex-1">
          <div className="truncate text-sm font-medium text-ui-ink" title={file.name}>{file.name}</div>
          <div className="mt-2 flex flex-wrap items-center gap-2 text-xs text-ui-muted">
            <span className={`rounded-full px-2 py-1 ${modelTypeColor(file.file_type)}`}>{typeLabel}</span>
            <span>{formatSize(file.size)}</span>
          </div>
          {file.path && file.path !== file.name && (
            <PathText value={file.path} maxLength={88} className="mt-1 max-w-full text-ui-muted" />
          )}
        </div>

        <div className="flex shrink-0 flex-wrap items-center gap-2 sm:justify-end">
          {!task && (
            <button
              onClick={() => onDownload(file)}
              className="inline-flex items-center gap-1 rounded-lg bg-ui-action px-3 py-2 text-xs font-medium text-ui-action-ink transition hover:bg-ui-action-hover"
            >
              <Download className="h-3.5 w-3.5" />
              <span>{t.modelRepo.downloadBtn}</span>
            </button>
          )}

          {(task?.status === 'active' || task?.status === 'pausing') && (
            <>
              {task.status === 'active' ? (
                <button
                  onClick={() => onPause(file)}
                  className="rounded-lg p-2 text-amber-600 transition hover:bg-amber-50 dark:hover:bg-amber-950/30"
                  title={t.modelRepo.pause}
                >
                  <Pause className="h-4 w-4" />
                </button>
              ) : (
                <span className="rounded-lg bg-amber-50 px-3 py-2 text-xs text-amber-700 dark:bg-amber-950/40 dark:text-amber-300">
                  {ui.pausing}
                </span>
              )}
              <button
                onClick={() => onCancel(file)}
                className="rounded-lg p-2 text-rose-500 transition hover:bg-rose-50 dark:hover:bg-rose-950/30"
                title={t.modelRepo.cancel}
              >
                <Square className="h-4 w-4" />
              </button>
            </>
          )}

          {task?.status === 'paused' && (
            <>
              <button
                onClick={() => onResume(task)}
                className="rounded-lg p-2 text-emerald-600 transition hover:bg-emerald-50 dark:hover:bg-emerald-950/30"
                title={t.modelRepo.resume}
              >
                <Play className="h-4 w-4" />
              </button>
              <button
                onClick={() => onCancel(file)}
                className="rounded-lg p-2 text-rose-500 transition hover:bg-rose-50 dark:hover:bg-rose-950/30"
                title={t.modelRepo.cancel}
              >
                <X className="h-4 w-4" />
              </button>
            </>
          )}

          {task?.status === 'error' && (
            <button
              onClick={() => onDownload(file)}
              className="inline-flex items-center gap-1 rounded-lg bg-ui-action px-3 py-2 text-xs font-medium text-ui-action-ink transition hover:bg-ui-action-hover"
            >
              <RotateCcw className="h-3.5 w-3.5" />
              <span>{t.modelRepo.retry}</span>
            </button>
          )}
        </div>
      </div>

      {pending && (
        <div className="mt-3 h-1.5 overflow-hidden rounded-full bg-ui-line">
          <div className="h-full rounded-full bg-blue-500" style={{ width: `${pct}%` }} />
        </div>
      )}

      {task && (
        <div className="mt-3 flex min-w-0 flex-wrap items-center justify-between gap-2 text-xs text-ui-muted">
          {task.status === 'active' || task.status === 'pausing' ? (
            <span className="truncate">{formatSize(task.downloaded)} / {formatSize(task.total)} &middot; {formatSpeed(task.speed || 0)} &middot; {formatETA(task.downloaded, task.total, task.speed || 0)}</span>
          ) : task.status === 'paused' ? (
            <span>{formatSize(task.downloaded)} / {formatSize(task.total)}</span>
          ) : task.status === 'completed' ? (
            <span className="text-emerald-600 dark:text-emerald-400">{t.modelRepo.done}</span>
          ) : task.status === 'queued' ? (
            <span>{t.downloadPage.queued}</span>
          ) : task.status === 'error' ? (
            <span className="max-w-[280px] truncate text-rose-500" title={task.error}>{task.error || t.modelRepo.failed}</span>
          ) : null}
        </div>
      )}
    </div>
  )
}

export interface SelectedDownloadTaskSummaryProps {
  task: DownloadProgress | null
  modelImportStatus: string
  statusLabel: string
  etaText: string
  queueDetail: string
  retryAdvice: string
  onImportCompleted: (task: DownloadProgress) => void
  onOpenLocation: (task: DownloadProgress) => void
}

export function SelectedDownloadTaskSummary({
  task,
  modelImportStatus,
  statusLabel,
  etaText,
  queueDetail,
  retryAdvice,
  onImportCompleted,
  onOpenLocation,
}: SelectedDownloadTaskSummaryProps) {
  const { t } = useI18n()
  const ui = t.downloadWorkspace

  if (!task) {
    return (
      <section className={`${surfaceClassName} min-w-0 overflow-hidden`}>
        <div className="border-b border-ui-line px-4 py-4">
          <div className="text-sm font-semibold text-ui-ink">{ui.taskSummary}</div>
        </div>
        <div className="px-4 py-8 text-sm text-ui-muted">{ui.noSelectedTask}</div>
      </section>
    )
  }

  const pct = downloadProgressPct(task.downloaded, task.total)
  const isCompleted = task.status === 'completed'
  const isFailed = task.status === 'error'

  return (
    <section className={`${surfaceClassName} min-w-0 overflow-hidden`}>
      <div className="border-b border-ui-line px-4 py-4">
        <div className="flex items-start justify-between gap-3">
          <div className="min-w-0">
            <div className="text-sm font-semibold text-ui-ink">{ui.taskSummary}</div>
            <div className="mt-1 truncate text-xs text-ui-muted" title={task.fileName}>{task.fileName}</div>
          </div>
          <StatusBadge status={task.status} label={statusLabel} />
        </div>
      </div>

      <div className="space-y-4 px-4 py-4">
        <div>
          <div className="mb-2 flex items-center justify-between gap-2 text-xs">
            <span className="font-medium text-ui-muted">{ui.progress}</span>
            <span className="text-ui-body">{pct.toFixed(1)}%</span>
          </div>
          <div className="h-2 overflow-hidden rounded-full bg-ui-line">
            <div className="h-full rounded-full bg-blue-500 transition-all duration-300" style={{ width: `${pct}%` }} />
          </div>
        </div>

        <div className="grid grid-cols-2 gap-3 text-xs">
          <div className="min-w-0 rounded-lg border border-ui-line px-3 py-2.5">
            <div className="text-ui-muted">{ui.downloaded}</div>
            <div className="mt-1 truncate font-medium text-ui-body">{formatSize(task.downloaded)} / {formatSize(task.total)}</div>
          </div>
          <div className="min-w-0 rounded-lg border border-ui-line px-3 py-2.5">
            <div className="text-ui-muted">{ui.speed}</div>
            <div className="mt-1 truncate font-medium text-ui-body">{task.status === 'active' ? formatSpeed(task.speed || 0) : '-'}</div>
          </div>
          <div className="min-w-0 rounded-lg border border-ui-line px-3 py-2.5">
            <div className="text-ui-muted">{ui.eta}</div>
            <div className="mt-1 truncate font-medium text-ui-body">{task.status === 'active' ? etaText : '-'}</div>
          </div>
          <div className="min-w-0 rounded-lg border border-ui-line px-3 py-2.5">
            <div className="text-ui-muted">{ui.queueState}</div>
            <div className="mt-1 truncate font-medium text-ui-body">{queueDetail}</div>
          </div>
        </div>

        <div className="space-y-2 text-xs">
          <div className="text-ui-muted">{ui.localPath}</div>
          <PathText value={downloadTaskLocalPath(task)} maxLength={120} className="max-w-full text-ui-body" />
        </div>

        {isFailed && (
          <div className="rounded-lg border border-rose-200 bg-rose-50 px-3 py-2 text-xs leading-5 text-rose-700 dark:border-rose-900/60 dark:bg-rose-950/25 dark:text-rose-300">
            <div className="font-medium">{ui.failedReason}</div>
            <div className="mt-1 break-words">{task.error || t.modelRepo.failed}</div>
            <div className="mt-2 font-medium">{ui.retryAdvice}</div>
            <div className="mt-1">{retryAdvice}</div>
          </div>
        )}

        {isCompleted && (
          <div className="grid grid-cols-2 gap-2">
            <button
              type="button"
              onClick={() => onImportCompleted(task)}
              className="inline-flex items-center justify-center gap-1 rounded-lg bg-emerald-50 px-3 py-2 text-xs font-medium text-emerald-700 transition hover:bg-emerald-100 dark:bg-emerald-950/40 dark:text-emerald-300 dark:hover:bg-emerald-950/70"
            >
              <Database className="h-3.5 w-3.5" />
              <span>{ui.addToModelRepo}</span>
            </button>
            <button
              type="button"
              onClick={() => onOpenLocation(task)}
              className="inline-flex items-center justify-center gap-1 rounded-lg bg-ui-inset px-3 py-2 text-xs font-medium text-ui-body transition hover:bg-ui-hover"
            >
              <FolderOpen className="h-3.5 w-3.5" />
              <span>{ui.openLocation}</span>
            </button>
          </div>
        )}

        {modelImportStatus && (
          <div className="truncate rounded-lg border border-ui-line bg-ui-inset px-3 py-2 text-xs text-ui-muted" title={modelImportStatus}>
            {modelImportStatus}
          </div>
        )}
      </div>
    </section>
  )
}
