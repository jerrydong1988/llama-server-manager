import { LoaderCircle, X } from 'lucide-react'
import { Button } from '../ui'

type ExitStage = 'draining' | 'checkingPrevious' | 'writing' | 'hashing' | 'syncing' | 'verifying'
  | 'publishing' | 'storage' | 'stopping' | 'finishing'

export type ExitProgress = {
  stage: ExitStage
  instanceId?: string
  index?: number
  count?: number
  slot?: number | null
  bytes?: number
  total?: number | null
}

type RuntimeExitCopy = {
  proxyRunning: string
  proxyExitDescription: string
  close: string
  exitFailed: string
  stoppingTitle: string
  stopHint: string
  exitSlot: string
  exitStages: Record<ExitStage | 'starting', string>
  backgroundDetachFailed: string
  keepInTray: string
  openProxySettings: string
  stopProxyAndQuit: string
  backgroundDetachPreparing: string
  enableBackgroundAndExit: string
  backgroundDetachFailureDescription: string
  cancelExit: string
  retryBackgroundDetach: string
}

type RuntimeExitDialogsProps = {
  confirmationOpen: boolean
  confirmationError: string
  detachError: string
  action: 'stop' | 'handoff' | null
  progress: ExitProgress | null
  instanceName?: string
  handoffFailed: boolean
  copy: RuntimeExitCopy
  onCloseConfirmation: () => void
  onKeepInTray: () => void
  onOpenSettingsFromConfirmation: () => void
  onStopAndQuit: () => void
  onEnableBackgroundAndQuit: () => void
  onCloseDetachError: () => void
  onOpenSettingsFromDetachError: () => void
  onRetryDetach: () => void
}

function fileSize(bytes: number) {
  if (bytes >= 2 ** 30) return (bytes / 2 ** 30).toFixed(2) + ' GiB'
  if (bytes >= 2 ** 20) return (bytes / 2 ** 20).toFixed(1) + ' MiB'
  if (bytes >= 1024) return (bytes / 1024).toFixed(1) + ' KiB'
  return bytes + ' B'
}

function Stopping({ progress, copy, instanceName }: Pick<RuntimeExitDialogsProps, 'progress' | 'copy' | 'instanceName'>) {
  const stage = copy.exitStages[progress?.stage ?? 'starting'] || copy.exitStages.starting
  const total = progress?.total
  const bytes = progress?.bytes ?? 0
  const percent = total && total > 0 ? Math.min(100, Math.floor(100 * bytes / total)) : null
  return (
    <>
      <h2 id="proxy-exit-title" className="text-xl font-semibold text-ui-ink">{copy.stoppingTitle}</h2>
      <div className="mt-4 flex items-center gap-2 text-sm font-medium text-ui-ink" role="status">
        <LoaderCircle aria-hidden className="h-4 w-4 shrink-0 motion-safe:animate-spin text-ui-accent" />
        {stage}
      </div>
      {progress?.instanceId && (
        <div className="mt-2 break-words text-sm text-ui-muted">
          {progress.count && progress.count > 1 ? progress.index + ' / ' + progress.count + ' · ' : ''}
          {instanceName || progress.instanceId}
          {progress.slot != null && ' · ' + copy.exitSlot + ' ' + progress.slot}
        </div>
      )}
      {percent !== null && total ? (
        <div className="mt-4">
          <progress className="block h-2 w-full" aria-label={stage} value={Math.min(bytes, total)} max={total} />
          <div className="mt-2 flex justify-between text-xs tabular-nums text-ui-muted">
            <span>{fileSize(bytes)} / {fileSize(total)}</span><span>{percent}%</span>
          </div>
        </div>
      ) : bytes > 0 ? <div className="mt-2 text-sm tabular-nums text-ui-muted">{fileSize(bytes)}</div> : null}
      <p className="mt-5 text-xs leading-5 text-ui-muted">{copy.stopHint}</p>
    </>
  )
}

export function RuntimeExitDialogs({
  confirmationOpen,
  confirmationError,
  detachError,
  action,
  progress,
  instanceName,
  handoffFailed,
  copy,
  onCloseConfirmation,
  onKeepInTray,
  onOpenSettingsFromConfirmation,
  onStopAndQuit,
  onEnableBackgroundAndQuit,
  onCloseDetachError,
  onOpenSettingsFromDetachError,
  onRetryDetach,
}: RuntimeExitDialogsProps) {
  const busy = action !== null
  return (
    <>
      {confirmationOpen ? (
        <div className="console-overlay fixed inset-0 z-[120] flex items-center justify-center bg-ui-scrim px-4 backdrop-blur-sm" role="presentation">
          <div className="w-full max-w-lg rounded-xl border border-ui-line bg-ui-surface p-6 shadow-2xl" role="dialog" aria-modal="true" aria-labelledby="proxy-exit-title">
            {action === 'stop' ? (
              <Stopping progress={progress} copy={copy} instanceName={instanceName} />
            ) : <>
              <div className="flex items-start justify-between gap-4">
                <div>
                  <h2 id="proxy-exit-title" className="text-xl font-semibold text-ui-ink">
                    {copy.proxyRunning}
                  </h2>
                  <p className="mt-3 text-sm leading-6 text-ui-muted">
                    {copy.proxyExitDescription}
                  </p>
                </div>
                <button
                  type="button"
                  onClick={onCloseConfirmation}
                  disabled={busy}
                  className="rounded-lg border border-ui-line p-2 text-ui-muted transition hover:bg-ui-hover hover:text-ui-ink disabled:cursor-not-allowed disabled:opacity-50"
                  aria-label={copy.close}
                >
                  <X className="h-4 w-4" />
                </button>
              </div>
              {confirmationError ? (
                <div className="mt-4 rounded-lg border border-ui-line bg-ui-danger-bg px-3 py-2 text-sm text-ui-danger" role="alert">
                  <div className="font-semibold">{handoffFailed ? copy.backgroundDetachFailed : copy.exitFailed}</div>
                  <div className="mt-1 break-words text-xs leading-5">{confirmationError}</div>
                </div>
              ) : null}
              <div className="mt-6 flex flex-col-reverse gap-3 sm:flex-row sm:flex-wrap sm:justify-end">
                <Button disabled={busy} onClick={onKeepInTray}>{copy.keepInTray}</Button>
                <Button disabled={busy} onClick={onOpenSettingsFromConfirmation}>{copy.openProxySettings}</Button>
                <Button disabled={busy} variant="danger" onClick={onStopAndQuit}>{copy.stopProxyAndQuit}</Button>
                <Button disabled={busy} variant="primary" onClick={onEnableBackgroundAndQuit}>
                  {action === 'handoff' ? copy.backgroundDetachPreparing : copy.enableBackgroundAndExit}
                </Button>
              </div>
            </>}
          </div>
        </div>
      ) : null}
      {detachError ? (
        <div className="console-overlay fixed inset-0 z-[130] flex items-center justify-center bg-ui-scrim px-4 backdrop-blur-sm" role="presentation">
          <div className="w-full max-w-lg rounded-xl border border-ui-line bg-ui-surface p-6 shadow-2xl" role="alertdialog" aria-modal="true" aria-labelledby="background-detach-error-title">
            <div className="flex items-start justify-between gap-4">
              <div>
                <h2 id="background-detach-error-title" className="text-xl font-semibold text-ui-ink">
                  {copy.backgroundDetachFailed}
                </h2>
                <p className="mt-3 text-sm leading-6 text-ui-muted">
                  {copy.backgroundDetachFailureDescription}
                </p>
              </div>
              <button
                type="button"
                onClick={onCloseDetachError}
                disabled={busy}
                className="rounded-lg border border-ui-line p-2 text-ui-muted transition hover:bg-ui-hover hover:text-ui-ink disabled:cursor-not-allowed disabled:opacity-50"
                aria-label={copy.close}
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="mt-4 rounded-lg border border-ui-line bg-ui-danger-bg px-3 py-2 text-xs leading-5 text-ui-danger">
              {detachError}
            </div>
            <div className="mt-6 flex flex-col-reverse gap-3 sm:flex-row sm:justify-end">
              <Button disabled={busy} onClick={onCloseDetachError}>{copy.cancelExit}</Button>
              <Button disabled={busy} onClick={onOpenSettingsFromDetachError}>{copy.openProxySettings}</Button>
              <Button disabled={busy} variant="primary" onClick={onRetryDetach}>
                {busy ? copy.backgroundDetachPreparing : copy.retryBackgroundDetach}
              </Button>
            </div>
          </div>
        </div>
      ) : null}
    </>
  )
}
