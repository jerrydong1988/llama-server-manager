import { classifyLogLevel } from '../logLevel'
import { invokeWithQueueRevision as invoke, queueChanged } from './downloadIpc'
import { listen, type Event } from '@tauri-apps/api/event'
import type { StoreApi } from 'zustand'
import { formatStartupCommand } from './commandFormatting'
import { getManagementRevision, hasUnsavedManagementChanges } from './managementRevision'
import { beginEngineInventoryRequest, beginModelInventoryRequest, isCurrentEngineInventoryRequest, isCurrentModelInventoryRequest } from './bootstrap'
import { missingRuns, withoutCancelled } from './downloadCancellation'
import type { DownloadRun } from './types'
import { refreshWorkerInventory } from './workerInventory'
import type {
  AppState,
  CheckpointStatus,
  DownloadProgress,
  DownloadManagerSnapshot,
  InstanceConfig,
  MonitoringFrame,
  PerfUpdateEvent,
  SystemMetrics,
} from './types'

type StoreLike = Pick<StoreApi<AppState>, 'getState' | 'setState'>

type DownloadEventPayload = {
  queueId?: string
  taskId?: string
  runId?: string
  version?: number
  fileName: string
  repoId: string
  source: string
  remotePath?: string
  downloaded?: number
  total?: number
  speed?: number
  path?: string
  error?: string
}

declare global {
  interface Window {
    __lsmDisposeListeners?: () => void
  }
}

const lastProgressUpdate: Record<string, number> = {}
let scanModelDebounce: ReturnType<typeof setTimeout> | null = null
let runtimeManagedIds = new Set<string>()

function reportedHealth(status?: string): 'ok' | 'fail' | 'pending' {
  return status === 'ok' || status === 'fail' ? status : 'pending'
}
let lastReportedRuntimeStatusError: string | null = null
let runtimeBridgeWarnings = new Set<string>()

const runMatches = (payload: { runId?: string }, task: DownloadProgress) => (
  payload.runId ? task.runId === payload.runId : !task.runId
)

const versionMatches = (payload: { version?: number }, task: DownloadProgress) => (
  task.version === undefined
  || (payload.version !== undefined && task.version === payload.version)
)

function taskIdFromEvent(
  payload: DownloadEventPayload,
  tasks: Record<string, DownloadProgress>,
) {
  if (payload.taskId) {
    const task = tasks[payload.taskId]
    if (!task) return undefined
    if (!versionMatches(payload, task)) return undefined
    if (!task.runId || runMatches(payload, task)) return payload.taskId
    return undefined
  }

  return Object.values(tasks).find((task) => (
    task.fileName === payload.fileName
    && task.repoId === payload.repoId
    && task.source === payload.source
    && (!payload.remotePath || task.remotePath === payload.remotePath)
    && versionMatches(payload, task)
    && (!task.runId || runMatches(payload, task))
  ))?.id
}

function applyDownloadPatch(
  store: StoreLike,
  payload: DownloadEventPayload,
  patch: Partial<DownloadProgress>,
) {
  const state = store.getState()
  const taskId = taskIdFromEvent(payload, state.downloadTasks)
  if (!taskId) return undefined

  const prev = state.downloadTasks[taskId]
  // Older hosts may emit cancel-all for every sibling. Preserve final results
  // and ignore in-flight notifications that arrive after a run was cancelled.
  if (prev?.status === 'completed') return undefined
  if (prev?.status === 'error' && patch.status === 'cancelled') return undefined
  if (prev?.status === 'cancelled' && patch.status !== 'completed') return undefined
  const now = Date.now()
  const next: DownloadProgress = {
    ...(prev || {}),
    id: taskId,
    runId: payload.runId || prev?.runId,
    fileName: payload.fileName,
    remotePath: payload.remotePath || prev?.remotePath || payload.fileName,
    fileType: prev?.fileType || 'model',
    saveDir: prev?.saveDir || 'models',
    repoId: payload.repoId,
    source: payload.source,
    downloaded: payload.downloaded ?? prev?.downloaded ?? 0,
    total: payload.total ?? prev?.total ?? 0,
    createdAt: prev?.createdAt ?? now,
    updatedAt: now,
    completedAt: patch.status === 'completed' ? prev?.completedAt ?? now : prev?.completedAt,
    speed: payload.speed ?? prev?.speed ?? 0,
    status: prev?.status || 'queued',
    version: payload.version ?? prev?.version ?? 0,
    ...patch,
  }

  if (next.status === 'completed' && next.total > 0) {
    next.downloaded = next.total
  }

  state.setDownloadTasks({ ...state.downloadTasks, [taskId]: next })
  return next
}

function startSysMetricsPolling(store: StoreLike) {
  let stopped = false
  let sysMetricsTimer: ReturnType<typeof setTimeout>

  const fetchSysMetrics = async () => {
    if (stopped) return
    try {
      const metrics = await invoke<SystemMetrics>('get_system_health')
      if (!stopped) store.getState().setSysMetrics(metrics)
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      if (!stopped) store.getState().addRuntimeWarning(`system metrics polling failed: ${message}`)
    } finally {
      const delay = document.visibilityState === 'hidden' ? 10_000 : 2_000
      if (!stopped) sysMetricsTimer = setTimeout(fetchSysMetrics, delay)
    }
  }

  sysMetricsTimer = setTimeout(fetchSysMetrics, 0)
  return () => {
    stopped = true
    clearTimeout(sysMetricsTimer)
  }
}

function warnListenerFailure(store: StoreLike, eventName: string, error: unknown) {
  const message = error instanceof Error ? error.message : String(error)
  store.getState().addRuntimeWarning(`listener "${eventName}" failed to register: ${message}`)
}

const LISTENER_RETRY_DELAYS = [250, 1_000, 3_000, 10_000, 30_000]

type ListenerGroup = {
  store: StoreLike
  registerListener: <T>(owner: StoreLike, eventName: string, handler: (event: Event<T>) => void) => void
  isDisposed: () => boolean
}

function registerManagementListeners({ store, registerListener, isDisposed }: ListenerGroup) {
  let managementDownloadRefresh = 0
  let managementReloadPending = false
  let managementReloadAgain = false
  registerListener<{ cancelled: DownloadRun[] }>(store, 'download-batch-cancelled', event => {
    store.getState().applyDownloadCancellation(event.payload.cancelled)
  })
  registerListener<{ operation: string; revision: number; status?: string; resource_id?: string; download_effect?: { clear_statuses?: string[]; cancel_all?: boolean; cancelled?: DownloadRun[]; deleted_file?: string } | null }>(store, 'management-config-changed', (event) => {
    const operation = event.payload.operation
    const report = (error: unknown) => !isDisposed() && store.getState().addRuntimeWarning(`管理状态同步失败：${String(error)}`)
    if (event.payload.status === 'succeeded') {
      window.dispatchEvent(new CustomEvent('lsm-management-resource-changed', { detail: { operation } }))
      if (operation === 'instances.clear_log' && event.payload.resource_id) {
        const id = event.payload.resource_id
        store.setState(state => ({ logs: { ...state.logs, [id]: [] }, recentLogs: state.recentLogs.filter(entry => entry.instanceId !== id) }))
      }
    }
    if (operation.startsWith('engines.')) {
      const generation = beginEngineInventoryRequest()
      void invoke<AppState['engines']>('get_engines').then(engines => {
        if (!isDisposed() && isCurrentEngineInventoryRequest(generation)) store.setState({ engines })
      }).catch(error => { if (isCurrentEngineInventoryRequest(generation)) report(error) })
    }
    if (operation.startsWith('models.')) {
      const generation = beginModelInventoryRequest()
      void invoke<AppState['models']>('get_models').then(models => {
        if (!isDisposed() && isCurrentModelInventoryRequest(generation)) store.setState({ models })
      }).catch(error => { if (isCurrentModelInventoryRequest(generation)) report(error) })
    }
    if (operation.startsWith('cluster.')) {
      void refreshWorkerInventory(workers => { if (!isDisposed()) store.setState({ workers }) }).catch(report)
    }
    if (operation.startsWith('downloads.')) {
      queueChanged()
      const refresh = ++managementDownloadRefresh
      const effect = event.payload.download_effect
      const legacy = effect?.cancel_all && effect.cancelled == null
        ? store.getState().legacyCancellationCandidates()
        : null
      if (effect?.cancelled) store.getState().applyDownloadCancellation(effect.cancelled)
      if (effect?.deleted_file || effect?.clear_statuses) {
        store.setState(state => {
          const tasks = { ...state.downloadTasks }
          for (const [id, task] of Object.entries(tasks)) {
            if (effect.deleted_file === id || effect.clear_statuses?.includes(task.status)) delete tasks[id]
          }
          return { downloadTasks: tasks }
        })
      }
      const read = store.getState().beginDownloadRead()
      void invoke<DownloadManagerSnapshot>('get_download_manager_snapshot')
        .then(snapshot => {
          if (isDisposed() || refresh !== managementDownloadRefresh) return
          if (legacy) store.getState().applyDownloadCancellation(missingRuns(legacy, snapshot.queue))
          const queue = withoutCancelled(snapshot.queue, read.cancelled)
          store.getState().restoreDownloadQueue(queue)
          window.__downloadSnapshotMeta = snapshot
          window.dispatchEvent(new Event('lsm-download-settings-changed'))
        }).catch(report).finally(read.finish)
    }
    if (event.payload.revision === getManagementRevision()) return
    if (hasUnsavedManagementChanges(store.getState())) {
      store.getState().addRuntimeWarning('外部管理客户端已修改配置。本窗口尚有未保存编辑，已保留编辑内容并阻止覆盖；请备份编辑后重新加载配置。')
      return
    }
    if (managementReloadPending) { managementReloadAgain = true; return }
    managementReloadPending = true
    const reload = async () => {
      try {
        do {
          managementReloadAgain = false
          try {
            await store.getState().loadConfig()
          } catch (error) {
            report(error)
          }
        } while (!isDisposed() && managementReloadAgain && !hasUnsavedManagementChanges(store.getState()))
      } finally {
        managementReloadAgain = false
        managementReloadPending = false
      }
    }
    void reload().catch(report)
  })
}

function registerServiceListeners({ store, registerListener, isDisposed }: ListenerGroup, startupTimings: { name: string; ms: number }[]) {
  let checkpointSnapshotReceived = false
  let checkpointHydrationWarning: string | null = null
  registerListener<{ name: string; ms: number }>(store, 'startup-timing', (event) => {
    startupTimings.push({ name: event.payload.name, ms: event.payload.ms })
  })

  registerListener<{
    running: Record<string, { pid: number; host: string; port: number; startTime: number }>
    health?: Record<string, string>
    previouslyManaged?: string[]
    lastError?: string | null
    checkpoints?: Record<string, CheckpointStatus>
  }>(store, 'runtime-service-status', (event) => {
    const nextRuntimeError = event.payload.lastError?.trim() || null
    const activeRuntimeWarning = nextRuntimeError ? `background runtime: ${nextRuntimeError}` : null
    const hasCheckpointSnapshot = event.payload.checkpoints != null
    const recoveredCheckpointWarning = hasCheckpointSnapshot ? checkpointHydrationWarning : null
    if (hasCheckpointSnapshot) checkpointSnapshotReceived = true
    const running = event.payload.running || {}
    const nextManagedIds = new Set(Object.keys(running))
    // Current hosts explicitly report remembered daemon owners, excluding any
    // replacement now owned by the foreground. Older payloads omit this list.
    const previousManagedIds = new Set(event.payload.previouslyManaged ?? runtimeManagedIds)
    runtimeManagedIds = nextManagedIds
    store.setState(state => ({
      runtimeWarnings: runtimeBridgeWarnings.size > 0 || recoveredCheckpointWarning !== null
        ? state.runtimeWarnings.filter(warning => (
          warning !== recoveredCheckpointWarning
          && (!runtimeBridgeWarnings.has(warning) || warning === activeRuntimeWarning)
        ))
        : state.runtimeWarnings,
      instances: state.instances.map(instance => {
        const runtime = running[instance.id]
        if (runtime) {
          return {
            ...instance,
            status: 'running',
            pid: runtime.pid,
            startTime: runtime.startTime > 0 ? runtime.startTime * 1000 : instance.startTime,
            healthCheck: event.payload.health ? reportedHealth(event.payload.health[instance.id]) : instance.healthCheck,
          }
        }
        if (previousManagedIds.has(instance.id)) {
          return {
            ...instance,
            status: 'stopped',
            pid: undefined,
            healthCheck: 'pending',
          }
        }
        return instance
      }),
      checkpointStatuses: {
        ...state.checkpointStatuses,
        ...(event.payload.checkpoints || {}),
      },
    }))
    runtimeBridgeWarnings.clear()
    if (hasCheckpointSnapshot) checkpointHydrationWarning = null
    if (nextRuntimeError && nextRuntimeError !== lastReportedRuntimeStatusError) {
      store.getState().addRuntimeWarning(`background runtime: ${nextRuntimeError}`)
    }
    lastReportedRuntimeStatusError = nextRuntimeError
  })

  registerListener<{ error: string }>(store, 'runtime-service-error', (event) => {
    const warning = `background runtime: ${event.payload.error}`
    runtimeBridgeWarnings.add(warning)
    store.getState().addRuntimeWarning(warning)
    runtimeBridgeWarnings = new Set(store.getState().runtimeWarnings.filter(item => runtimeBridgeWarnings.has(item)))
  })

  registerListener<CheckpointStatus>(store, 'checkpoint-status', (event) => {
    store.getState().setCheckpointStatus(event.payload)
  })

  invoke<Record<string, CheckpointStatus>>('list_checkpoint_statuses')
    .then(statuses => {
      if (!isDisposed() && !checkpointSnapshotReceived) store.getState().hydrateCheckpointStatuses(statuses)
    })
    .catch(error => {
      // A full authenticated snapshot may arrive before this older request
      // settles. Do not reintroduce an already recovered startup warning.
      if (isDisposed() || checkpointSnapshotReceived) return
      checkpointHydrationWarning = `checkpoint status hydration failed: ${error?.message || String(error)}`
      store.getState().addRuntimeWarning(checkpointHydrationWarning)
    })
}

// Older emitters gave no origin. Only use absolute dates, never llama.cpp's
// elapsed clock. A tagged live batch always uses the receipt time.
function legacyLogTimestamp(text: string, received: number) {
  const stamp = /^\[?(\d{4}-\d\d-\d\d[ T]\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)?)(?=[\]\s]|$)/.exec(text)?.[1]
  const parsed = stamp ? Date.parse(stamp.replace(' ', 'T')) : NaN
  return Number.isFinite(parsed) && parsed > 0 && parsed <= received ? parsed : received
}

function registerServerListeners({ store, registerListener }: ListenerGroup) {
  registerListener<{ instanceId: string; text: string }>(store, 'server-log', (event) => {
    store.getState().addLog({
      instanceId: event.payload.instanceId,
      text: event.payload.text,
      timestamp: Date.now(),
      level: classifyLogLevel(event.payload.text),
    })
  })

  registerListener<{ instanceId: string; lines: string[]; replayed?: boolean }>(store, 'server-log-batch', (event) => {
    const timestamp = Date.now()
    const { instanceId, lines, replayed } = event.payload
    store.getState().addLogs(lines.map(text => ({
      instanceId,
      text,
      replayed,
      timestamp: replayed == null ? legacyLogTimestamp(text, timestamp) : timestamp,
      level: classifyLogLevel(text),
    })))
  })

  registerListener<{
    instanceId: string
    pid: number
    port: number
    host: string
    command: string
    effectiveConfig?: Partial<InstanceConfig> | null
  }>(store, 'server-started', (event) => {
    lastReportedRuntimeStatusError = null
    const state = store.getState()
    const instance = state.instances.find(item => item.id === event.payload.instanceId)
    store.setState(current => ({
      runningTasksByInstance: {
        ...current.runningTasksByInstance,
        [event.payload.instanceId]: [],
      },
      lastCompletedTaskByInstance: {
        ...current.lastCompletedTaskByInstance,
        [event.payload.instanceId]: null,
      },
    }))
    state.updateInstance(event.payload.instanceId, {
      status: 'running',
      healthCheck: 'pending',
      pid: event.payload.pid,
      startTime: Date.now(),
      ...(instance && event.payload.effectiveConfig
        ? { config: { ...instance.config, ...event.payload.effectiveConfig } }
        : {}),
    })
    state.addLog({
      instanceId: event.payload.instanceId,
      text: `${formatStartupCommand(event.payload.command)}\n-- PID: ${event.payload.pid} | Port: ${event.payload.port}`,
      timestamp: Date.now(),
    })
  })

  registerListener<{ instanceId: string; expected?: boolean; reason?: string; exitCode?: number | null }>(store, 'server-stopped', (event) => {
    const state = store.getState()
    const instance = state.instances.find((item) => item.id === event.payload.instanceId)
    if (instance) {
      const isError = event.payload.expected !== true
      state.updateInstance(event.payload.instanceId, {
        status: isError ? 'error' : 'stopped',
        pid: undefined,
        healthCheck: isError ? 'fail' : 'pending',
      })
    }
    if (event.payload.expected !== true) {
      state.addRuntimeWarning(`Instance exited unexpectedly (${event.payload.reason || 'process-exited'}, code ${event.payload.exitCode ?? 'unknown'})`)
    }
  })

  registerListener<{ instanceId: string; error: string }>(store, 'server-error', (event) => {
    const state = store.getState()
    state.updateInstance(event.payload.instanceId, {
      status: 'error',
      pid: undefined,
      healthCheck: 'fail',
    })
  })

  registerListener<{ instanceId: string; status: string }>(store, 'health-status', (event) => {
    store.getState().updateInstance(event.payload.instanceId, {
      healthCheck: reportedHealth(event.payload.status),
    })
  })
}

function registerMonitoringListeners({ store, registerListener, isDisposed }: ListenerGroup) {
  registerListener<MonitoringFrame>(store, 'monitoring-frame', (event) => {
    store.getState().ingestMonitoringFrame(event.payload)
  })

  registerListener<PerfUpdateEvent>(store, 'perf-update', (event) => {
    store.getState().applyPerfUpdate(event.payload)
  })

  invoke<MonitoringFrame[]>('get_monitoring_series', { rangeMs: 3_600_000 })
    .then((frames) => { if (!isDisposed()) store.getState().hydrateMonitoringFrames(frames) })
    .catch((error) => {
      if (isDisposed()) return
      store.getState().addRuntimeWarning(
        `monitoring timeline hydration failed: ${error?.message || String(error)}`,
      )
    })
}

function registerDownloadListeners({ store, registerListener }: ListenerGroup) {
  registerListener<DownloadEventPayload>(store, 'download-started', (event) => {
    const applied = applyDownloadPatch(store, event.payload, {
      status: 'active',
      downloaded: event.payload.downloaded ?? 0,
      total: event.payload.total ?? 0,
      speed: 0,
      remoteChanged: false,
      error: undefined,
    })
    if (!applied) return

    const state = store.getState()
    const queue = event.payload.queueId
      ? state.downloadQueue.filter((entry) => entry.id !== event.payload.queueId)
      : state.downloadQueue.filter((entry) => !entry.files.some((file) => file.task_id === event.payload.taskId))
    queueChanged()
    store.setState({ downloadQueue: queue })
  })

  registerListener<DownloadEventPayload>(store, 'download-progress', (event) => {
    const state = store.getState()
    const taskId = taskIdFromEvent(event.payload, state.downloadTasks)
    if (!taskId) return

    const now = Date.now()
    if (now - (lastProgressUpdate[taskId] || 0) < 200) return
    lastProgressUpdate[taskId] = now

    applyDownloadPatch(store, event.payload, {
      status: 'active',
      downloaded: event.payload.downloaded ?? 0,
      total: event.payload.total ?? 0,
      speed: event.payload.speed ?? 0,
    })
  })

  registerListener<DownloadEventPayload>(store, 'download-complete', (event) => {
    const taskId = taskIdFromEvent(event.payload, store.getState().downloadTasks)
    const applied = applyDownloadPatch(store, event.payload, {
      status: 'completed',
      path: event.payload.path,
      speed: 0,
    })
    if (!applied) return
    if (taskId) delete lastProgressUpdate[taskId]

    const state = store.getState()
    void state.processDownloadQueue()
    scanModelDebounce ||= setTimeout(() => {
      scanModelDebounce = null
      const nextState = store.getState()
      nextState.scanModels(nextState.modelDirs)
    }, 2000)
  })

  registerListener<DownloadEventPayload>(store, 'download-cancelled', (event) => {
    const taskId = taskIdFromEvent(event.payload, store.getState().downloadTasks)
    const applied = applyDownloadPatch(store, event.payload, { status: 'cancelled', speed: 0 })
    if (!applied) return
    if (taskId) delete lastProgressUpdate[taskId]

    void store.getState().processDownloadQueue()
  })

  registerListener<DownloadEventPayload>(store, 'download-paused', (event) => {
    applyDownloadPatch(store, event.payload, {
      status: 'paused',
      downloaded: event.payload.downloaded ?? 0,
      total: event.payload.total ?? 0,
      speed: 0,
    })
  })

  registerListener<DownloadEventPayload>(store, 'download-error', (event) => {
    const taskId = taskIdFromEvent(event.payload, store.getState().downloadTasks)
    const applied = applyDownloadPatch(store, event.payload, {
      status: 'error',
      error: event.payload.error,
      speed: 0,
    })
    if (!applied) return
    if (taskId) delete lastProgressUpdate[taskId]

    void store.getState().processDownloadQueue()
  })

  registerListener<DownloadEventPayload>(store, 'download-restarted', (event) => {
    applyDownloadPatch(store, event.payload, {
      downloaded: 0,
      speed: 0,
      remoteChanged: false,
    })
  })

  registerListener<DownloadEventPayload>(store, 'download-remote-changed', (event) => {
    const state = store.getState()
    const taskId = event.payload.taskId || Object.values(state.downloadTasks).find((task) => (
      task.fileName === event.payload.fileName
      && task.repoId === event.payload.repoId
      && task.source === event.payload.source
      && versionMatches(event.payload, task)
    ))?.id
    if (!taskId) return

    const prev = state.downloadTasks[taskId]
    if (!prev) return
    if (!versionMatches(event.payload, prev)) return
    if (prev.runId && !runMatches(event.payload, prev)) return

    state.setDownloadTasks({
      ...state.downloadTasks,
      [taskId]: {
        ...prev,
        downloaded: 0,
        speed: 0,
        remoteChanged: true,
      },
    })
  })

  registerListener<{ taskId?: string; fileName: string; version?: number }>(store, 'download-removed', (event) => {
    const state = store.getState()
    let taskId = event.payload.taskId
    if (!taskId) {
      const matches = Object.values(state.downloadTasks).filter(task =>
        task.fileName === event.payload.fileName && versionMatches(event.payload, task))
      if (matches.length !== 1) return
      taskId = matches[0].id
    }
    const current = state.downloadTasks[taskId]
    if (!current || (event.payload.version !== undefined && !versionMatches(event.payload, current))) return

    const tasks = { ...state.downloadTasks }
    delete tasks[taskId]
    delete lastProgressUpdate[taskId]
    queueChanged()
    state.setDownloadTasks(tasks)
  })
}

export function registerGlobalStoreListeners(
  store: StoreLike,
  startupTimings: { name: string; ms: number }[],
) {
  if (window.__lsmDisposeListeners) return window.__lsmDisposeListeners
  let disposed = false
  const subscriptions = new Set<() => void>()
  const retries = new Set<ReturnType<typeof setTimeout>>()
  function registerListener<T>(
    owner: StoreLike,
    eventName: string,
    handler: (event: Event<T>) => void,
    attempt = 0,
  ) {
    if (disposed) return
    void listen<T>(eventName, event => {
      if (!disposed) handler(event)
    }).then(unlisten => {
      if (disposed) unlisten()
      else subscriptions.add(unlisten)
    }).catch(error => {
      if (disposed) return
      warnListenerFailure(owner, eventName, error)
      if (attempt >= LISTENER_RETRY_DELAYS.length) return
      const timer = setTimeout(() => {
        retries.delete(timer)
        registerListener(owner, eventName, handler, attempt + 1)
      }, LISTENER_RETRY_DELAYS[attempt])
      retries.add(timer)
    })
  }
  const group = { store, registerListener, isDisposed: () => disposed }
  registerManagementListeners(group)
  registerServiceListeners(group, startupTimings)
  registerServerListeners(group)
  registerMonitoringListeners(group)
  registerDownloadListeners(group)
  const stopPolling = startSysMetricsPolling(store)
  const dispose = () => {
    if (disposed) return
    disposed = true
    delete window.__lsmDisposeListeners
    stopPolling()
    for (const timer of retries) clearTimeout(timer)
    if (scanModelDebounce) clearTimeout(scanModelDebounce)
    scanModelDebounce = null
    runtimeManagedIds.clear()
    runtimeBridgeWarnings.clear()
    lastReportedRuntimeStatusError = null
    for (const id of Object.keys(lastProgressUpdate)) delete lastProgressUpdate[id]
    for (const unsubscribe of subscriptions) {
      try { unsubscribe() } catch (error) { warnListenerFailure(store, 'cleanup', error) }
    }
    subscriptions.clear()
    retries.clear()
  }
  window.__lsmDisposeListeners = dispose
  return dispose
}
