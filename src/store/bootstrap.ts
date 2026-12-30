import { withoutCancelled } from './downloadCancellation'
import { startTransition } from 'react'
import { hasUnsavedManagementChanges, managementSignature, markManagementSaved, setManagementRevision } from './managementRevision'
import { invokeWithQueueRevision as invoke } from './downloadIpc'
import { ensureManagedPublicModelAlias, normalizeInstanceConfig } from '../modelPolicy'
import { migrateParameterIntent } from '../parameterIntent'
import { dedupePaths, pathBasename, pathComparisonKey } from '../utils/path'
import { resolveHydratedHealth } from './bootstrapHealth'
import { restoredDownloadStatus, restoredDownloadTimestamp } from './downloadMerge'
import type { AppStoreGet, AppStoreSet } from './helpers'
import { synchronizeInstanceSummary } from './instanceSummary'
import type {
  AppState,
  DownloadManagerSnapshot,
  EngineInfo,
  Instance,
  InstanceConfig,
  ModelInfo,
  PersistedQueueEntry,
} from './types'

const errorMessage = (error: unknown) => error instanceof Error ? error.message : String(error)

export type GlobalConfigShape = {
  management_revision?: number
  config_load_warning?: string | null
  instances: Record<string, InstanceConfig>
  model_dirs: string[]
  engine_dirs: string[]
  default_engine_id: string
  running: Record<string, { instance_id: string; pid: number; port: number; host: string; start_time?: number }>
  instance_order: string[]
  last_tab: string
  dark_mode: boolean
  download_bandwidth_limit_bytes_per_sec?: number
  download_low_priority_throttle?: boolean
}

declare global {
  interface Window {
    __INITIAL_CONFIG__?: GlobalConfigShape | null
    __downloadSnapshotMeta?: {
      active_count: number
      max_concurrent: number
      resume_policy: string
      bandwidth_limit_bytes_per_sec: number
      low_priority_throttle: boolean
    }
  }
}

let modelInventoryRequestGeneration = 0
let engineInventoryRequestGeneration = 0

export function beginModelInventoryRequest(): number {
  modelInventoryRequestGeneration += 1
  return modelInventoryRequestGeneration
}

export function currentModelInventoryRequest(): number {
  return modelInventoryRequestGeneration
}

export function isCurrentModelInventoryRequest(requestGeneration: number): boolean {
  return requestGeneration === modelInventoryRequestGeneration
}

export function beginEngineInventoryRequest(): number {
  engineInventoryRequestGeneration += 1
  return engineInventoryRequestGeneration
}

export function currentEngineInventoryRequest(): number {
  return engineInventoryRequestGeneration
}

export function isCurrentEngineInventoryRequest(requestGeneration: number): boolean {
  return requestGeneration === engineInventoryRequestGeneration
}

export function normalizeModelPath(value: string): string {
  return pathComparisonKey(value)
}

export function normalizeStoredConfig(config: InstanceConfig, models: ModelInfo[]) {
  const migrated = migrateParameterIntent(config)
  if (migrated.launch_mode === 'manual') {
    return { config: migrated, workload: 'inference' as const, vectorMode: false, changes: [] }
  }
  const modelPath = normalizeModelPath(migrated.model_path)
  const model = modelPath
    ? models.find(item => normalizeModelPath(item.path) === modelPath)
    : undefined
  return normalizeInstanceConfig(migrated, model)
}

export function reconcileInstancesWithModels(instances: Instance[], models: ModelInfo[]) {
  const modelsByPath = new Map<string, ModelInfo>()
  for (const model of models) {
    const modelPath = normalizeModelPath(model.path)
    if (modelPath) modelsByPath.set(modelPath, model)
  }

  let changed = false
  const next = instances.map((instance) => {
    if (instance.config.launch_mode === 'manual') return instance
    const modelPath = normalizeModelPath(instance.config.model_path)
    const normalized = normalizeInstanceConfig(
      instance.config,
      modelPath ? modelsByPath.get(modelPath) : undefined,
    )
    const normalizedInstance = normalized.changes.length === 0
      ? instance
      : { ...instance, config: normalized.config }
    const synchronized = synchronizeInstanceSummary(normalizedInstance)
    if (synchronized === instance) return instance

    changed = true
    return synchronized
  })

  return { instances: changed ? next : instances, changed }
}

export function applyModelInventory(
  models: ModelInfo[],
  get: AppStoreGet,
  set: AppStoreSet,
  additionalState: Partial<AppState> = {},
  requestGeneration?: number,
): boolean {
  if (requestGeneration !== undefined && !isCurrentModelInventoryRequest(requestGeneration)) {
    return false
  }

  const reconciled = reconcileInstancesWithModels(get().instances, models)
  set({
    ...additionalState,
    models,
    ...(reconciled.changed ? { instances: reconciled.instances } : {}),
  })

  if (reconciled.changed) void get().saveConfig().catch(() => {})
  return reconciled.changed
}

export function applyEngineInventory(
  engines: EngineInfo[],
  set: AppStoreSet,
  additionalState: Partial<AppState> = {},
  requestGeneration?: number,
): boolean {
  if (requestGeneration !== undefined && !isCurrentEngineInventoryRequest(requestGeneration)) {
    return false
  }
  set({ ...additionalState, engines })
  return true
}

function hydrateDownloadTasksFromSnapshot(
  snapshot: DownloadManagerSnapshot,
  get: AppStoreGet,
  set: AppStoreSet,
) {
  if (snapshot.queue.length > 0) {
    const existing = { ...get().downloadTasks }
    for (const entry of snapshot.queue) {
      const source = entry.source as 'modelscope' | 'huggingface'
      const saveDir = entry.save_dir || 'models'
      for (const file of entry.files) {
        // Restore assigns identities to legacy waiting entries. Hydrating an
        // earlier anonymous copy would leave an unremovable duplicate.
        if ((!entry.status || entry.status === 'queued') && (!file.task_id || !file.run_id)
          && restoredDownloadStatus(file.status ?? undefined, entry.status) === 'queued') continue
        const taskId = file.task_id || crypto.randomUUID()
        if (existing[taskId]) continue

        existing[taskId] = {
          id: taskId,
          fileName: file.name,
          remotePath: file.path || file.name,
          fileType: file.file_type,
          saveDir,
          repoId: entry.repo_id,
          source,
          runId: file.run_id ?? undefined,
          downloaded: file.downloaded ?? 0,
          total: file.size,
          speed: 0,
          status: restoredDownloadStatus(file.status ?? undefined, entry.status),
          version: file.version ?? 0,
          error: file.error ?? undefined,
          createdAt: restoredDownloadTimestamp(entry.added_at),
          updatedAt: restoredDownloadTimestamp(entry.added_at),
        }
      }
    }

    startTransition(() => {
      set({ downloadTasks: existing })
    })
  }

  window.__downloadSnapshotMeta = {
    active_count: snapshot.active_count,
    max_concurrent: snapshot.max_concurrent,
    resume_policy: snapshot.resume_policy,
    bandwidth_limit_bytes_per_sec: snapshot.bandwidth_limit_bytes_per_sec,
    low_priority_throttle: snapshot.low_priority_throttle,
  }
}

async function processConfig(
  global: GlobalConfigShape,
  get: AppStoreGet,
  set: AppStoreSet,
) {
  if (global.config_load_warning) {
    get().addRuntimeWarning(global.config_load_warning)
  }
  setManagementRevision(global.management_revision)
  const modelScanRequest = beginModelInventoryRequest()
  const engineScanRequest = beginEngineInventoryRequest()
  const runningIds = new Set(Object.keys(global.running || {}))
  const order = global.instance_order || Object.keys(global.instances)
  const orderIndex = new Map(order.map((id, index) => [id, index]))
  const existingInstances = get().instances

  const instances: Instance[] = Object.entries(global.instances).map(([id, config]) => {
    const migratedConfig = ensureManagedPublicModelAlias(migrateParameterIntent(config))
    const startedAt = global.running?.[id]?.start_time ?? 0
    const status: Instance['status'] = runningIds.has(id) ? 'running' : 'stopped'
    return {
      id,
      name: migratedConfig.name || 'Unnamed instance',
      status,
      model: pathBasename(migratedConfig.model_path),
      port: migratedConfig.port,
      healthCheck: resolveHydratedHealth(id, status, existingInstances),
      config: migratedConfig,
      pid: global.running?.[id]?.pid,
      startTime: startedAt > 0 ? startedAt * 1000 : undefined,
    }
  })

  instances.sort((left, right) => (
    (orderIndex.get(left.id) ?? Number.MAX_SAFE_INTEGER)
    - (orderIndex.get(right.id) ?? Number.MAX_SAFE_INTEGER)
  ))

  startTransition(() => {
    set(state => {
      const ids = new Set(instances.map(instance => instance.id))
      const retained = <T,>(items: Record<string, T>) => Object.fromEntries(
        Object.entries(items).filter(([id]) => ids.has(id)),
      )
      return {
        instances,
        instancesHydrated: true,
        logs: retained(state.logs),
        recentLogs: state.recentLogs.filter(entry => ids.has(entry.instanceId)),
        checkpointStatuses: retained(state.checkpointStatuses),
        monitoringFramesByInstance: retained(state.monitoringFramesByInstance),
        monitoringCurrentByInstance: retained(state.monitoringCurrentByInstance),
        runningTasksByInstance: retained(state.runningTasksByInstance),
        lastCompletedTaskByInstance: retained(state.lastCompletedTaskByInstance),
        modelDirs: dedupePaths(global.model_dirs || []),
        engineDirs: dedupePaths(global.engine_dirs || []),
        defaultEngineId: global.default_engine_id || null,
      }
    })
  })

  markManagementSaved(managementSignature(get()))
  if (global.dark_mode !== undefined) {
    document.documentElement.classList.toggle('dark', global.dark_mode)
    startTransition(() => {
      set({ darkMode: !!global.dark_mode })
    })
  }

  const snapshotRead = get().beginDownloadRead()
  invoke<DownloadManagerSnapshot>('get_download_manager_snapshot')
    .then((snapshot) => {
      if (snapshot) {
        const queue = withoutCancelled(snapshot.queue, snapshotRead.cancelled)
        hydrateDownloadTasksFromSnapshot({ ...snapshot, queue }, get, set)
      }
    })
    .catch((error) => {
      get().addRuntimeWarning(`download snapshot failed: ${errorMessage(error)}`)
    })
    .finally(snapshotRead.finish)

  const queueRead = get().beginDownloadRead()
  invoke<PersistedQueueEntry[]>('restore_download_queue', {})
    .then((queue) => {
      if (queue?.length > 0) {
        startTransition(() => {
          get().restoreDownloadQueue(withoutCancelled(queue, queueRead.cancelled))
        })
      }
    })
    .catch((error) => {
      get().addRuntimeWarning(`download queue restore failed: ${errorMessage(error)}`)
    })
    .finally(queueRead.finish)

  invoke<ModelInfo[]>('scan_models', { paths: global.model_dirs || [] })
    .then((models) => {
      startTransition(() => {
        applyModelInventory(models, get, set, {}, modelScanRequest)
      })
    })
    .catch((error) => {
      get().addRuntimeWarning(`model scan failed: ${errorMessage(error)}`)
    })

  invoke<EngineInfo[]>('scan_engines', { paths: global.engine_dirs || [] })
    .then((engines) => {
      startTransition(() => {
        applyEngineInventory(engines, set, {}, engineScanRequest)
      })
    })
    .catch((error) => {
      get().addRuntimeWarning(`engine scan failed: ${errorMessage(error)}`)
    })
}

export async function loadAppBootstrap(
  set: AppStoreSet,
  get: AppStoreGet,
  startupTimings: { name: string; ms: number }[],
) {
  const startedAt = performance.now()
  const alreadyHydrated = get().instancesHydrated
  set({ isLoading: true })

  try {
    invoke<number>('get_startup_elapsed')
      .then((ms) => {
        startupTimings.push({ name: 'native-init', ms })
      })
      .catch((error) => {
        get().addRuntimeWarning(`startup timing failed: ${errorMessage(error)}`)
      })

    const cachedModelScanRequest = beginModelInventoryRequest()
    const cachedEngineScanRequest = beginEngineInventoryRequest()
    const cachedScanPromise = invoke<[ModelInfo[], EngineInfo[]] | null>('get_cached_scan')
      .catch((error) => {
        get().addRuntimeWarning(`cached scan failed: ${errorMessage(error)}`)
        return null
      })

    // A WebView initialization script is replayed on every document reload.
    // Its window-creation snapshot may predate GUI, CLI or MCP writes, so always
    // read the host's current configuration before publishing editable state.
    window.__INITIAL_CONFIG__ = null
    const ipcStartedAt = performance.now()
    const configPromise = invoke<GlobalConfigShape>('load_config').then((global) => {
      startupTimings.push({ name: 'config-source', ms: Math.round(performance.now() - ipcStartedAt) })
      return global
    })

    // Read the config and cached inventory concurrently, but always hydrate the cache before
    // processConfig starts its newer background scans. Otherwise the scan generation can advance
    // first and discard a perfectly valid cache response, leaving the UI blank until the scan ends.
    const [cachedScan, global] = await Promise.all([cachedScanPromise, configPromise])
    if (cachedScan) {
      startTransition(() => {
        applyModelInventory(cachedScan[0], get, set, {}, cachedModelScanRequest)
        applyEngineInventory(cachedScan[1], set, {}, cachedEngineScanRequest)
      })
    }
    if (alreadyHydrated && hasUnsavedManagementChanges(get())) {
      get().addRuntimeWarning('外部配置加载期间出现未保存编辑，已保留草稿；请备份编辑后重新打开窗口。')
    } else {
      await processConfig(global, get, set)
    }
  } catch (error) {
    console.error('load_config error:', error)
    get().addRuntimeWarning(`bootstrap failed: ${errorMessage(error)}`)
  }

  set({ isLoading: false })
  startupTimings.push({ name: 'loadConfig', ms: Math.round(performance.now() - startedAt) })
}
