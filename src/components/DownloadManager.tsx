import { confirm, message } from '@tauri-apps/plugin-dialog'
import { removalCopy } from '../i18n/removal'
import { useState, useMemo, useEffect, useRef } from 'react'
import { Trash2, FolderOpen, Download, ChevronDown, ChevronUp, Pause, Play, Square } from 'lucide-react'
import { useAppStore, type MsFileEntry } from '../store'
import type { DownloadProgress } from '../store/types'
import { formatMessage, useI18n } from '../i18n'
import { invokeApp as invoke } from '../lib/ipc'
import { dedupePaths, formatPathForDisplay, pathJoin } from '../utils/path'
import { formatSize, formatSpeed } from '../utils/format'
import { PathText, surfaceClassName } from './ui'
import { MetricTile, SectionPanel } from './DownloadManager/DownloadPrimitives'
import {
  DownloadBrowseFileRow,
  DownloadTaskCard,
  SelectedDownloadTaskSummary,
  downloadSourceName,
  downloadTaskLocalPath,
  useDownloadTaskHelpers,
} from './DownloadManager/DownloadTaskViews'
import { DEFAULT_BANDWIDTH_LIMIT, DEFAULT_BANDWIDTH_UNIT, DEFAULT_SAVE_DIR, bandwidthToBytes, bytesToBandwidth, clampConcurrency, downloadFileKey, normalizeResumePolicy, preferredBandwidthDisplay } from './DownloadManager/downloadPolicy'
import { useDownloadBrowse } from './DownloadManager/useDownloadBrowse'
import {
  DownloadSettingsPanel,
  type DownloadBandwidthUnit as BandwidthUnit,
  type DownloadResumePolicy as ResumePolicy,
} from './DownloadManager/DownloadSettingsPanel'
type Section = 'queue' | 'active' | 'paused' | 'failed' | 'completed'
export default function DownloadManager() {
  const { t, lang } = useI18n()
  const downloadTasks = useAppStore(s => s.downloadTasks)
  const downloadQueue = useAppStore(s => s.downloadQueue)
  const setDownloadTasks = useAppStore(s => s.setDownloadTasks)
  const cancelFileDownload = useAppStore(s => s.cancelFileDownload)
  const cancelAndCleanupDownload = useAppStore(s => s.cancelAndCleanupDownload)
  const removeFromDownloadQueue = useAppStore(s => s.removeFromDownloadQueue)
  const addToDownloadQueue = useAppStore(s => s.addToDownloadQueue)
  const pauseFileDownload = useAppStore(s => s.pauseFileDownload)
  const resumeDownloadTask = useAppStore(s => s.resumeDownloadTask)
  const resumeAllDownloads = useAppStore(s => s.resumeAllDownloads)
  const pauseAllDownloads = useAppStore(s => s.pauseAllDownloads)
  const cancelAllDownloads = useAppStore(s => s.cancelAllDownloads)
  const clearCompletedDownloadTasks = useAppStore(s => s.clearCompletedDownloadTasks)
  const clearFailedDownloadTasks = useAppStore(s => s.clearFailedDownloadTasks)
  const retryFailedDownload = useAppStore(s => s.retryFailedDownload)
  const redownloadFile = useAppStore(s => s.redownloadFile)
  const moveQueueEntry = useAppStore(s => s.moveQueueEntry)
  const scanModels = useAppStore(s => s.scanModels)
  const openModelFolder = useAppStore(s => s.openModelFolder)
  const [collapsed, setCollapsed] = useState<Record<Section, boolean>>({
    queue: false,
    active: false,
    paused: false,
    failed: false,
    completed: false,
  })
  const [saveDir, setSaveDir] = useState(() => {
    try {
      return localStorage.getItem('downloadSaveDir') || DEFAULT_SAVE_DIR
    } catch {
      return DEFAULT_SAVE_DIR
    }
  })
  const committedSaveDirRef = useRef(saveDir)
  const {
    source, repoId, files, status, browsing, browsedRepoId,
    selectSource: handleSourceChange,
    changeRepoId: handleRepoIdChange,
    invalidateBrowse,
    resetBrowse,
    browse: handleBrowse,
  } = useDownloadBrowse(saveDir)
  const [initialLoading, setInitialLoading] = useState(true)
  const [dlSettingsOpen, setDlSettingsOpen] = useState(true)
  const [resumePolicy, setResumePolicy] = useState<ResumePolicy>('manual')
  const [concurrency, setConcurrency] = useState(1)
  const [selectedTaskId, setSelectedTaskId] = useState<string | null>(null)
  const [modelImportStatuses, setModelImportStatuses] = useState<Record<string, string>>({})
  const [bandwidthLimit, setBandwidthLimit] = useState(DEFAULT_BANDWIDTH_LIMIT)
  const [bandwidthUnit, setBandwidthUnit] = useState<BandwidthUnit>(() => {
    try {
      const saved = localStorage.getItem('downloadBandwidthUnit')
      return saved === 'KiB/s' ? 'KiB/s' : DEFAULT_BANDWIDTH_UNIT
    } catch {
      return DEFAULT_BANDWIDTH_UNIT
    }
  })
  const [lowPriorityThrottle, setLowPriorityThrottle] = useState(false)
  const [settingsError, setSettingsError] = useState('')
  const ui = t.downloadWorkspace
  const initialBandwidthUnitRef = useRef(bandwidthUnit)
  const settingsLoadFailedRef = useRef(ui.settingsLoadFailed)
  const settingsFailureText = (prefix: string, error: unknown) => {
    const message = error instanceof Error ? error.message : String(error)
    return `${prefix}: ${message}`
  }
  useEffect(() => {
    let active = true
    let externallyUpdated = false
    const applyMeta = (meta: NonNullable<Window['__downloadSnapshotMeta']>) => {
      setResumePolicy(normalizeResumePolicy(meta.resume_policy || 'manual'))
      setConcurrency(clampConcurrency(meta.max_concurrent || 1))
      const bandwidth = preferredBandwidthDisplay(meta.bandwidth_limit_bytes_per_sec || 0, initialBandwidthUnitRef.current)
      setBandwidthLimit(bandwidth.limit)
      setBandwidthUnit(bandwidth.unit)
      setLowPriorityThrottle(!!meta.low_priority_throttle)
      setSettingsError('')
    }
    const refreshSettings = () => {
      externallyUpdated = true
      if (window.__downloadSnapshotMeta) applyMeta(window.__downloadSnapshotMeta)
    }
    window.addEventListener('lsm-download-settings-changed', refreshSettings)
    const meta = window.__downloadSnapshotMeta
    if (meta) {
      applyMeta(meta)
    } else {
      void Promise.all([
        invoke<string>('get_download_resume_policy'),
        invoke<number>('get_download_concurrency'),
        invoke<number>('get_download_bandwidth_limit'),
        invoke<boolean>('get_download_low_priority_throttle'),
      ])
        .then(([policy, concurrent, bytes, throttle]) => {
          if (!active || externallyUpdated) return
          setResumePolicy(normalizeResumePolicy(policy || 'manual'))
          setConcurrency(clampConcurrency(concurrent || 1))
          const bandwidth = preferredBandwidthDisplay(bytes || 0, initialBandwidthUnitRef.current)
          setBandwidthLimit(bandwidth.limit)
          setBandwidthUnit(bandwidth.unit)
          setLowPriorityThrottle(!!throttle)
          setSettingsError('')
        })
        .catch((error) => {
          if (!active || externallyUpdated) return
          setSettingsError(settingsFailureText(settingsLoadFailedRef.current, error))
        })
    }
    const loadingTimer = setTimeout(() => setInitialLoading(false), 300)
    return () => {
      active = false
      clearTimeout(loadingTimer)
      window.removeEventListener('lsm-download-settings-changed', refreshSettings)
    }
  }, [])
  useEffect(() => {
    try {
      localStorage.setItem('downloadBandwidthUnit', bandwidthUnit)
    } catch {
      // ignore
    }
  }, [bandwidthUnit])
  const handleResumePolicyChange = async (policy: ResumePolicy) => {
    const previous = resumePolicy
    setResumePolicy(policy)
    try {
      await invoke('set_download_resume_policy', { policy })
      setSettingsError('')
    } catch (error) {
      setResumePolicy(previous)
      setSettingsError(settingsFailureText(ui.settingsSaveFailed, error))
    }
  }
  const handleConcurrencyChange = async (n: number) => {
    const previous = concurrency
    const next = clampConcurrency(n)
    setConcurrency(next)
    try {
      await invoke('set_download_concurrency', { n: next })
      setSettingsError('')
    } catch (error) {
      setConcurrency(previous)
      setSettingsError(settingsFailureText(ui.settingsSaveFailed, error))
    }
  }
  const handleBandwidthLimitChange = async (value: number) => {
    const previous = bandwidthLimit
    const next = Math.max(0, Number.isFinite(value) ? value : 0)
    setBandwidthLimit(next)
    try {
      await invoke('set_download_bandwidth_limit', { bytesPerSec: bandwidthToBytes(next, bandwidthUnit) })
      setSettingsError('')
    } catch (error) {
      setBandwidthLimit(previous)
      setSettingsError(settingsFailureText(ui.settingsSaveFailed, error))
    }
  }
  const handleBandwidthUnitChange = (unit: BandwidthUnit) => {
    const bytes = bandwidthToBytes(bandwidthLimit, bandwidthUnit)
    setBandwidthUnit(unit)
    setBandwidthLimit(bytesToBandwidth(bytes, unit))
  }
  const handleLowPriorityThrottleChange = async (enabled: boolean) => {
    const previous = lowPriorityThrottle
    setLowPriorityThrottle(enabled)
    try {
      await invoke('set_download_low_priority_throttle', { enabled })
      setSettingsError('')
    } catch (error) {
      setLowPriorityThrottle(previous)
      setSettingsError(settingsFailureText(ui.settingsSaveFailed, error))
    }
  }
  const resetStrategyDefaults = async () => {
    await handleResumePolicyChange('manual')
    await handleConcurrencyChange(1)
    setBandwidthUnit(DEFAULT_BANDWIDTH_UNIT)
    await handleBandwidthLimitChange(DEFAULT_BANDWIDTH_LIMIT)
    await handleLowPriorityThrottleChange(false)
  }
  const toggleSection = (section: Section) => setCollapsed(prev => ({ ...prev, [section]: !prev[section] }))
  const tasksByFile = useMemo(() => new Map(
    Object.values(downloadTasks).map(task => [
      downloadFileKey(task.source, task.repoId, task.remotePath, task.saveDir),
      task,
    ]),
  ), [downloadTasks])
  const taskForFile = (file: MsFileEntry) => tasksByFile.get(
    downloadFileKey(source, browsedRepoId, file.path || file.name, saveDir),
  )

  const commitSaveDir = (dir: string) => {
    if (dir !== committedSaveDirRef.current) resetBrowse()
    committedSaveDirRef.current = dir
    setSaveDir(dir)
    try {
      localStorage.setItem('downloadSaveDir', dir)
    } catch {
      // ignore
    }
  }

  const handleBrowseSaveDir = async () => {
    try {
      const dir = await invoke<string | null>('pick_authorized_directory', { purpose: 'download' })
      if (dir) commitSaveDir(dir)
    } catch {
      // ignore
    }
  }

  const handleDownloadFile = (file: MsFileEntry) => {
    addToDownloadQueue({ repoId: browsedRepoId, source, files: [file], saveDir })
  }

  const handleDownloadAll = () => {
    const pending = files.filter(file => taskForFile(file)?.status !== 'completed')
    if (pending.length > 0) {
      addToDownloadQueue({ repoId: browsedRepoId, source, files: pending, saveDir })
    }
  }

  const handlePause = (file: MsFileEntry) => {
    const task = taskForFile(file)
    if (!task) return
    const state = useAppStore.getState()
    setDownloadTasks({ ...state.downloadTasks, [task.id]: { ...task, status: 'pausing' } })
    pauseFileDownload(task.id, task.runId)
  }

  const handleCancel = (file: MsFileEntry) => {
    const task = taskForFile(file)
    if (!task) return
    cancelAndCleanupDownload(task.id, file.name, task.runId, task.version)
  }

  const handleResumePersisted = (task: DownloadProgress) => {
    resumeDownloadTask(task.id)
  }

  const handleCancelPersisted = (task: DownloadProgress) => {
    void cancelAndCleanupDownload(task.id, task.fileName, task.runId, task.version)
  }

  const handleDeleteCompleted = async (task: DownloadProgress) => {
    try {
      const preview = await invoke<{ path: string; referencedBy: string[] }>('preview_download_removal', { taskId: task.id })
      if (preview.referencedBy.length) {
        await message(formatMessage(t.modelRepo.deleteBlocked, { instances: preview.referencedBy.join(', ') }),
          { title: t.modelRepo.deleteBlockedTitle, kind: 'warning' })
        return
      }
      if (!await confirm(removalCopy(lang).download + '\n' + preview.path, { title: t.common.delete, kind: 'warning' })) return
      const current = useAppStore.getState().downloadTasks[task.id]
      if (!current || current.runId !== task.runId || current.version !== task.version || current.status !== task.status) return
      await invoke('delete_managed_local_file', {
        taskId: task.id, expectedPath: preview.path,
      })
      useAppStore.setState(state => {
        const latest = state.downloadTasks[task.id]
        if (!latest || latest.runId !== task.runId || latest.version !== task.version) return {}
        const tasks = { ...state.downloadTasks }
        delete tasks[task.id]
        return { downloadTasks: tasks }
      })
    } catch {
      useAppStore.getState().addRuntimeWarning(task.fileName + ' · ' + removalCopy(lang).downloadError)
    }
  }

  const handleOpenTaskLocation = async (task: DownloadProgress) => {
    try {
      await openModelFolder(downloadTaskLocalPath(task))
      setModelImportStatuses(statuses => ({ ...statuses, [task.id]: '' }))
    } catch (error) {
      const message = typeof error === 'string'
        ? error
        : error instanceof Error
          ? error.message
          : String(error || ui.importFailed)
      setModelImportStatuses(statuses => ({ ...statuses, [task.id]: message }))
    }
  }

  const handleImportCompletedTask = async (task: DownloadProgress) => {
    const { modelDirs: currentModelDirs, setModelDirs } = useAppStore.getState()
    const nextModelDirs = dedupePaths([...currentModelDirs, task.saveDir])
    setModelDirs(nextModelDirs)
    const error = await scanModels(nextModelDirs)
    const message = error ? `${ui.importFailed}: ${error}` : ui.importedToRepo
    setModelImportStatuses(statuses => ({ ...statuses, [task.id]: message }))
  }

  const allTasks = useMemo(() => Object.values(downloadTasks), [downloadTasks])
  const activeTasks = useMemo(() => allTasks.filter(task => task.status === 'active'), [allTasks])
  const pausedTasks = useMemo(() => allTasks.filter(task => task.status === 'paused' || task.status === 'pausing'), [allTasks])
  const failedTasks = useMemo(() => allTasks.filter(task => task.status === 'error'), [allTasks])
  const completedTasks = useMemo(() => allTasks.filter(task => task.status === 'completed' || task.status === 'cancelled'), [allTasks])
  const selectedTask = useMemo(() => {
    if (selectedTaskId && downloadTasks[selectedTaskId]) return downloadTasks[selectedTaskId]
    return activeTasks[0] || failedTasks[0] || completedTasks.find(task => task.status === 'completed') || pausedTasks[0] || null
  }, [activeTasks, completedTasks, downloadTasks, failedTasks, pausedTasks, selectedTaskId])

  const hasActive = activeTasks.length > 0
  const hasPaused = pausedTasks.length > 0
  const queueFileCount = downloadQueue.reduce((sum, entry) => sum + entry.files.length, 0)
  const hasAnyActionable = hasActive || hasPaused || queueFileCount > 0
  const activeSpeed = activeTasks.reduce((sum, task) => sum + (task.speed || 0), 0)
  const actionableCount = activeTasks.length + pausedTasks.length + queueFileCount
  const resumePolicyLabel = resumePolicy === 'auto_on_launch' ? ui.autoShort : ui.manualShort
  const bandwidthSummary = bandwidthLimit > 0 ? `${bandwidthLimit} ${bandwidthUnit}` : ui.unlimited
  const completedBytes = completedTasks
    .filter(task => task.status === 'completed')
    .reduce((sum, task) => sum + task.total, 0)

  const queuedTaskIds = useMemo(() => downloadQueue.flatMap(entry => entry.files.map(file => file.task_id).filter(Boolean) as string[]), [downloadQueue])

  const storagePreview = useMemo(() => {
    const repo = browsedRepoId || repoId.trim() || '<repo>'
    return pathJoin(saveDir || DEFAULT_SAVE_DIR, repo, '<file>')
  }, [browsedRepoId, repoId, saveDir])

  const { taskStatusLabel, taskEtaText, queueStateDetail, retrySuggestion } = useDownloadTaskHelpers(queuedTaskIds)

  const renderTaskCard = (task: DownloadProgress) => (
    <DownloadTaskCard
      key={task.id}
      task={task}
      isSelected={selectedTask?.id === task.id}
      modelImportStatus={modelImportStatuses[task.id] || ''}
      statusLabel={taskStatusLabel(task)}
      etaText={taskEtaText(task)}
      queueDetail={queueStateDetail(task)}
      retryAdvice={retrySuggestion(task)}
      onSelect={setSelectedTaskId}
      onPause={item => {
        const state = useAppStore.getState()
        setDownloadTasks({ ...state.downloadTasks, [item.id]: { ...item, status: 'pausing' } })
        pauseFileDownload(item.id, item.runId)
      }}
      onCancelActive={item => cancelFileDownload(item.id, item.runId)}
      onResume={handleResumePersisted}
      onCancelPersisted={handleCancelPersisted}
      onImportCompleted={item => void handleImportCompletedTask(item)}
      onOpenLocation={item => void handleOpenTaskLocation(item)}
      onDeleteCompleted={item => void handleDeleteCompleted(item)}
      onRetry={retryFailedDownload}
      onRedownload={redownloadFile}
    />
  )

  const renderFileRow = (file: MsFileEntry) => (
    <DownloadBrowseFileRow
      key={file.path}
      file={file}
      task={taskForFile(file)}
      onDownload={handleDownloadFile}
      onPause={handlePause}
      onCancel={handleCancel}
      onResume={handleResumePersisted}
    />
  )

  const renderSelectedTaskSummary = () => (
    <SelectedDownloadTaskSummary
      task={selectedTask}
      modelImportStatus={selectedTask ? (modelImportStatuses[selectedTask.id] || '') : ''}
      statusLabel={selectedTask ? taskStatusLabel(selectedTask) : ''}
      etaText={selectedTask ? taskEtaText(selectedTask) : ''}
      queueDetail={selectedTask ? queueStateDetail(selectedTask) : ''}
      retryAdvice={selectedTask ? retrySuggestion(selectedTask) : ''}
      onImportCompleted={item => void handleImportCompletedTask(item)}
      onOpenLocation={item => void handleOpenTaskLocation(item)}
    />
  )

  if (initialLoading) {
    return (
      <div className="space-y-5">
        <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
          {[1, 2, 3, 4].map(i => (
            <div key={i} className={`${surfaceClassName} animate-pulse px-4 py-4`}>
              <div className="h-6 w-24 rounded bg-ui-line" />
              <div className="mt-4 h-8 w-16 rounded bg-ui-line" />
              <div className="mt-2 h-4 w-28 rounded bg-ui-line" />
            </div>
          ))}
        </div>
        <div className="grid gap-5 2xl:grid-cols-[minmax(0,1.65fr)_380px]">
          <div className={`${surfaceClassName} h-[520px] animate-pulse bg-ui-inset`} />
          <div className="space-y-5">
            <div className={`${surfaceClassName} h-[220px] animate-pulse bg-ui-inset`} />
            <div className={`${surfaceClassName} h-[275px] animate-pulse bg-ui-inset`} />
          </div>
        </div>
      </div>
    )
  }

  function revealSection(section: Section) {
    setCollapsed(previous => ({ ...previous, [section]: false }))
    requestAnimationFrame(() => {
      const target = document.getElementById('download-' + section)
      target?.querySelector('button')?.focus({ preventScroll: true })
      target?.scrollIntoView({ block: 'start' })
    })
  }

  return (
    <div className="workbench-page download-workspace">
      <div className="download-index console-surface">
        <MetricTile onClick={() => revealSection('queue')} label={t.downloadPage.queue} value={queueFileCount} detail={downloadQueue.length > 0 ? `${downloadQueue.length} ${ui.batches}` : t.downloadPage.noQueue} tone="slate" />
        <MetricTile onClick={() => revealSection('active')} label={t.downloadPage.active} value={activeTasks.length} detail={hasActive ? formatSpeed(activeTasks.reduce((sum, task) => sum + task.speed, 0)) : t.downloadPage.noActive} tone="blue" />
        <MetricTile onClick={() => revealSection('paused')} label={t.downloadPage.paused} value={pausedTasks.length} detail={hasPaused ? `${pausedTasks.filter(task => task.status === 'paused').length} ${ui.resumable}` : t.downloadPage.noPaused} tone="amber" />
        <MetricTile onClick={() => revealSection('failed')} label={t.downloadPage.failed} value={failedTasks.length} detail={failedTasks.length ? failedTasks[0].fileName : t.downloadPage.noFailed} tone="red" />
        <MetricTile onClick={() => revealSection('completed')} label={t.downloadPage.completed} value={completedTasks.length} detail={completedBytes > 0 ? formatSize(completedBytes) : t.downloadPage.noCompleted} tone="emerald" />
      </div>

      <div className={`${surfaceClassName} min-w-0 overflow-hidden`}>
        <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-sm font-semibold text-ui-ink">{ui.batchTools}</span>
              <span className="rounded-full bg-ui-inset px-2 py-0.5 text-[11px] text-ui-muted">
                {hasAnyActionable ? `${actionableCount} ${ui.controllable}` : ui.noActionable}
              </span>
            </div>
            <div className="mt-1 flex flex-wrap gap-x-3 gap-y-1 text-xs text-ui-muted">
              <span>{ui.totalSpeed}: {formatSpeed(activeSpeed)}</span>
              <span>{ui.strategy}: {resumePolicyLabel}</span>
              <span>{ui.concurrencyShort}: {concurrency}</span>
              <span>{ui.bandwidth}: {bandwidthSummary}</span>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2 2xl:justify-end">
            <button
              onClick={() => pauseAllDownloads()}
              disabled={!hasActive}
              className="inline-flex items-center gap-1 rounded-lg bg-amber-50 px-3 py-2 text-xs font-medium text-amber-700 transition hover:bg-amber-100 disabled:cursor-not-allowed disabled:opacity-40 dark:bg-amber-950/40 dark:text-amber-300 dark:hover:bg-amber-950/70"
            >
              <Pause className="h-3.5 w-3.5" />
              <span>{t.downloadPage.pauseAll}</span>
            </button>
            <button
              onClick={() => resumeAllDownloads()}
              disabled={!hasPaused}
              className="inline-flex items-center gap-1 rounded-lg bg-emerald-50 px-3 py-2 text-xs font-medium text-emerald-700 transition hover:bg-emerald-100 disabled:cursor-not-allowed disabled:opacity-40 dark:bg-emerald-950/40 dark:text-emerald-300 dark:hover:bg-emerald-950/70"
            >
              <Play className="h-3.5 w-3.5" />
              <span>{t.downloadPage.resumeAll}</span>
            </button>
            <button
              onClick={() => cancelAllDownloads()}
              disabled={!hasActive && !hasPaused && queueFileCount === 0}
              className="inline-flex items-center gap-1 rounded-lg bg-rose-50 px-3 py-2 text-xs font-medium text-rose-700 transition hover:bg-rose-100 disabled:cursor-not-allowed disabled:opacity-40 dark:bg-rose-950/40 dark:text-rose-300 dark:hover:bg-rose-950/70"
            >
              <Square className="h-3.5 w-3.5" />
              <span>{t.downloadPage.cancelAll}</span>
            </button>
          </div>
        </div>
      </div>

      <div className="download-columns">
        <div className="min-w-0 space-y-4">
          <section className={`${surfaceClassName} min-w-0 overflow-hidden`}>
            <div className="flex flex-wrap items-center justify-between gap-3 border-b border-ui-line px-4 py-4">
              <div className="min-w-0">
                <div className="text-sm font-semibold text-ui-ink">{ui.addTaskTitle}</div>
                <div className="mt-1 truncate text-xs text-ui-muted" title={browsedRepoId || status || t.downloadPage.repoLabel}>
                  {browsedRepoId ? `${downloadSourceName(source)} · ${browsedRepoId}` : ui.addTaskSub}
                </div>
              </div>
              {files.length > 0 && (
                <button
                  onClick={handleDownloadAll}
                  className="inline-flex items-center gap-1 rounded-lg bg-ui-action px-3 py-2 text-xs font-medium text-ui-action-ink transition hover:bg-ui-action-hover"
                >
                  <Download className="h-3.5 w-3.5" />
                  <span>{t.downloadPage.downloadAll} ({files.filter(file => taskForFile(file)?.status !== 'completed').length})</span>
                </button>
              )}
            </div>

            <div className="space-y-4 px-4 py-4">
              <div className="download-source-fields">
                <div className="min-w-0 rounded-lg border border-ui-line bg-ui-inset p-3">
                  <div className="mb-3 flex flex-wrap items-start justify-between gap-3">
                    <div className="min-w-0">
                      <div className="text-xs font-semibold text-ui-ink">{ui.sourceSection}</div>
                      <div className="mt-1 text-[11px] leading-5 text-ui-muted">{ui.sourceHelp}</div>
                    </div>
                    <div className="inline-flex max-w-full shrink-0 rounded-lg bg-ui-line p-1" data-guide="download-source">
                      <button
                        onClick={() => handleSourceChange('modelscope')}
                        className={`rounded-md px-3 py-1.5 text-xs font-medium transition ${source === 'modelscope' ? 'bg-ui-action text-ui-action-ink' : 'text-ui-muted hover:text-ui-ink'}`}
                      >
                        ModelScope
                      </button>
                      <button
                        onClick={() => handleSourceChange('huggingface')}
                        className={`rounded-md px-3 py-1.5 text-xs font-medium transition ${source === 'huggingface' ? 'bg-ui-action text-ui-action-ink' : 'text-ui-muted hover:text-ui-ink'}`}
                      >
                        HuggingFace
                      </button>
                    </div>
                  </div>

                  <div className="flex min-w-0 flex-col gap-2 sm:flex-row">
                    <input
                      type="text"
                      value={repoId}
                      onChange={e => handleRepoIdChange(e.target.value)}
                      onKeyDown={e => {
                        if (e.nativeEvent.isComposing) return
                        if (e.key === 'Enter') void handleBrowse()
                      }}
                      placeholder={source === 'modelscope' ? t.modelRepo.repoIdPlaceholder : t.modelRepo.hfRepoIdPlaceholder}
                      className="min-w-0 flex-1 rounded-lg border border-ui-line bg-ui-surface px-3 py-2.5 text-sm text-ui-ink outline-none transition placeholder:text-ui-muted focus:border-ui-focus"
                    />
                    <button
                      onClick={handleBrowse}
                      disabled={browsing}
                      className="inline-flex shrink-0 items-center gap-1 rounded-lg bg-ui-action px-4 py-2.5 text-sm font-medium text-ui-action-ink transition hover:bg-ui-action-hover disabled:cursor-not-allowed disabled:opacity-50"
                    >
                      <Download className="h-4 w-4" />
                      <span>{t.modelRepo.browseFiles}</span>
                    </button>
                  </div>
                </div>

                <div className="min-w-0 rounded-lg border border-ui-line bg-ui-inset p-3">
                  <div className="mb-3 min-w-0">
                    <div className="text-xs font-semibold text-ui-ink">{ui.storageSection}</div>
                    <div className="mt-1 text-[11px] leading-5 text-ui-muted">{ui.storageHelp}</div>
                  </div>

                  <div className="flex min-w-0 gap-2" data-guide="download-save-dir">
                    <input
                      type="text"
                      value={formatPathForDisplay(saveDir)}
                      onChange={e => {
                        invalidateBrowse()
                        setSaveDir(e.target.value)
                      }}
                      onBlur={() => commitSaveDir(saveDir)}
                      onKeyDown={event => {
                        if (event.key === 'Enter') commitSaveDir(saveDir)
                      }}
                      placeholder={ui.storageSection}
                      aria-label={ui.storageSection}
                      className="min-w-0 flex-1 rounded-lg border border-ui-line bg-ui-surface px-3 py-2.5 text-sm text-ui-ink outline-none transition placeholder:text-ui-muted focus:border-ui-focus"
                    />
                    <button
                      onClick={handleBrowseSaveDir}
                      title={ui.chooseFolder}
                      aria-label={ui.chooseFolder}
                      className="inline-flex h-[42px] w-[42px] shrink-0 items-center justify-center rounded-lg border border-ui-line bg-ui-surface text-ui-body transition hover:bg-ui-hover hover:text-ui-ink"
                    >
                      <FolderOpen className="h-4 w-4" />
                    </button>
                  </div>

                  <div className="mt-3 rounded-lg border border-ui-line bg-ui-surface px-3 py-2">
                    <div className="text-[11px] font-medium text-ui-muted">{ui.storagePreview}</div>
                    <PathText value={storagePreview} maxLength={96} className="mt-1 max-w-full text-xs text-ui-body" />
                  </div>

                  {status && (
                    <div className="mt-3 truncate rounded-lg border border-ui-line bg-ui-surface px-3 py-2 text-xs text-ui-muted" title={status}>
                      {status}
                    </div>
                  )}
                </div>
              </div>
            </div>

            {(browsing || files.length > 0) && <div className="max-h-[560px] overflow-y-auto border-t border-ui-line">
              {files.length ? files.map(renderFileRow) : <p className="px-4 py-5 text-center text-sm text-ui-muted">{t.downloadPage.loading}</p>}
            </div>}
          </section>
          <div className="space-y-4">
            <SectionPanel
              sectionId="download-active" title={t.downloadPage.active}
              count={activeTasks.length}
              collapsed={collapsed.active}
              onToggle={() => toggleSection('active')}
            >
              <div className="max-h-[520px] overflow-y-auto">
                {activeTasks.length === 0 ? (
                  <div className="px-4 py-8 text-center text-sm text-ui-muted">{t.downloadPage.noActive}</div>
                ) : (
                  activeTasks.map(renderTaskCard)
                )}
              </div>
            </SectionPanel>

            <SectionPanel
              sectionId="download-paused" title={t.downloadPage.paused}
              count={pausedTasks.length}
              collapsed={collapsed.paused}
              onToggle={() => toggleSection('paused')}
            >
              <div className="max-h-[520px] overflow-y-auto">
                {pausedTasks.length === 0 ? (
                  <div className="px-4 py-8 text-center text-sm text-ui-muted">{t.downloadPage.noPaused}</div>
                ) : (
                  pausedTasks.map(renderTaskCard)
                )}
              </div>
            </SectionPanel>
          </div>

          <div className="space-y-4">
            <SectionPanel
              sectionId="download-failed" title={t.downloadPage.failed}
              count={failedTasks.length}
              collapsed={collapsed.failed}
              onToggle={() => toggleSection('failed')}
              extra={failedTasks.length > 0 ? (
                <button
                  onClick={() => clearFailedDownloadTasks()}
                  className="rounded-lg px-2.5 py-1 text-[11px] text-ui-muted transition hover:bg-ui-hover hover:text-ui-ink"
                >
                  {t.downloadPage.clearFailed}
                </button>
              ) : undefined}
            >
              <div className="max-h-[420px] overflow-y-auto">
                {failedTasks.length === 0 ? (
                  <div className="px-4 py-8 text-center text-sm text-ui-muted">{t.downloadPage.noFailed}</div>
                ) : (
                  failedTasks.map(renderTaskCard)
                )}
              </div>
            </SectionPanel>

            <SectionPanel
              sectionId="download-completed" title={t.downloadPage.completed}
              count={completedTasks.length}
              collapsed={collapsed.completed}
              onToggle={() => toggleSection('completed')}
              extra={completedTasks.length > 0 ? (
                <button
                  onClick={() => clearCompletedDownloadTasks()}
                  className="rounded-lg px-2.5 py-1 text-[11px] text-ui-muted transition hover:bg-ui-hover hover:text-ui-ink"
                >
                  {t.downloadPage.clearCompleted}
                </button>
              ) : undefined}
            >
              <div className="max-h-[420px] overflow-y-auto">
                {completedTasks.length === 0 ? (
                  <div className="px-4 py-8 text-center text-sm text-ui-muted">{t.downloadPage.noCompleted}</div>
                ) : (
                  completedTasks.map(renderTaskCard)
                )}
              </div>
            </SectionPanel>
          </div>
        </div>
        <div className="min-w-0 space-y-4">
          {renderSelectedTaskSummary()}

          <DownloadSettingsPanel
            open={dlSettingsOpen}
            onToggle={() => setDlSettingsOpen(!dlSettingsOpen)}
            copy={ui}
            labels={{
              resumePolicy: t.downloadPage.resumePolicy,
              resumeManual: t.downloadPage.resumeManual,
              resumeAuto: t.downloadPage.resumeAuto,
              maxConcurrent: t.downloadPage.maxConcurrent,
            }}
            settingsError={settingsError}
            resumePolicy={resumePolicy}
            resumePolicyLabel={resumePolicyLabel}
            bandwidthSummary={bandwidthSummary}
            concurrency={concurrency}
            bandwidthLimit={bandwidthLimit}
            bandwidthUnit={bandwidthUnit}
            lowPriorityThrottle={lowPriorityThrottle}
            onResumePolicyChange={policy => void handleResumePolicyChange(policy)}
            onConcurrencyChange={value => void handleConcurrencyChange(value)}
            onBandwidthLimitChange={value => void handleBandwidthLimitChange(value)}
            onBandwidthUnitChange={handleBandwidthUnitChange}
            onLowPriorityThrottleChange={enabled => void handleLowPriorityThrottleChange(enabled)}
            onResetDefaults={() => void resetStrategyDefaults()}
          />

          <SectionPanel
            sectionId="download-queue" title={t.downloadPage.queue}
            count={queueFileCount}
            collapsed={collapsed.queue}
            onToggle={() => toggleSection('queue')}
          >
            <div className="max-h-[440px] overflow-y-auto">
              {downloadQueue.length === 0 ? (
                <div className="px-4 py-8 text-center text-sm text-ui-muted">{t.downloadPage.noQueue}</div>
              ) : (
                downloadQueue.map((entry, index) => (
                  <div key={entry.id} data-queue-entry={entry.id} className="border-b border-ui-line px-4 py-4 last:border-b-0">
                    <div className="flex items-start justify-between gap-3">
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="rounded-full bg-ui-inset px-2 py-1 text-[11px] text-ui-body">
                            {downloadSourceName(entry.source)}
                          </span>
                          <span className="min-w-0 max-w-full truncate text-sm font-medium text-ui-ink" title={entry.repoId}>{entry.repoId}</span>
                        </div>
                        <div className="mt-2 text-xs text-ui-muted">
                          <PathText value={entry.saveDir} maxLength={56} />
                          {entry.files.length} {t.downloadPage.files} &middot; {formatSize(entry.files.reduce((sum, file) => sum + file.size, 0))}
                        </div>
                      </div>
                      <div className="flex shrink-0 items-center gap-1">
                        <button
                          aria-label={t.instanceWorkspace.moveUp + ' ' + entry.repoId + ' · ' + entry.files[0]?.name}
                          onClick={() => moveQueueEntry(entry.id, 'up')}
                          disabled={index === 0}
                          className="rounded-lg p-2 text-ui-muted transition hover:bg-ui-hover hover:text-ui-ink disabled:cursor-not-allowed disabled:opacity-30"
                        >
                          <ChevronUp className="h-4 w-4" />
                        </button>
                        <button
                          aria-label={t.instanceWorkspace.moveDown + ' ' + entry.repoId + ' · ' + entry.files[0]?.name}
                          onClick={() => moveQueueEntry(entry.id, 'down')}
                          disabled={index === downloadQueue.length - 1}
                          className="rounded-lg p-2 text-ui-muted transition hover:bg-ui-hover hover:text-ui-ink disabled:cursor-not-allowed disabled:opacity-30"
                        >
                          <ChevronDown className="h-4 w-4" />
                        </button>
                        <button
                          aria-label={t.modelRepo.remove + ' ' + entry.repoId + ' · ' + entry.files[0]?.name}
                          onClick={() => removeFromDownloadQueue(entry.id)}
                          className="rounded-lg p-2 text-ui-muted transition hover:bg-ui-hover hover:text-rose-500"
                        >
                          <Trash2 className="h-4 w-4" />
                        </button>
                      </div>
                    </div>
                    <div className="mt-3 space-y-1 text-xs text-ui-muted">
                      {entry.files.slice(0, 4).map(file => (
                        <div key={file.task_id || file.name} className="truncate" title={formatPathForDisplay(file.path || file.name)}>{file.name}</div>
                      ))}
                      {entry.files.length > 4 && (
                        <div>{formatMessage(ui.moreFiles, { count: entry.files.length - 4 })}</div>
                      )}
                    </div>
                  </div>
                ))
              )}
            </div>
          </SectionPanel>
        </div>
      </div>
    </div>
  )
}
