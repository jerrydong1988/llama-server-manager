import { AppInvokeError, invokeApp as invoke } from '../lib/ipc'
import { generateServerCommand, resolveDefaultInstanceEngine, startServer, stopServer } from '../lib/instanceIpc'
import { message } from '@tauri-apps/plugin-dialog'
import {
  loadAppBootstrap,
  normalizeStoredConfig,
  reconcileInstancesWithModels,
} from './bootstrap'
import { createLatestSaveCoordinator } from './configSaveCoordinator'
import { getManagementRevision, hasUnsavedManagementChanges, managementSignature, markManagementSaved, setManagementRevision } from './managementRevision'
import type { AppStoreGet, AppStoreSet } from './helpers'
import { runInstanceStart, runInstanceStop } from './instanceLifecycleCoordinator'
import { synchronizeInstanceSummary } from './instanceSummary'
import type { AppState, CheckpointStatus, InstanceConfig, LogEntry } from './types'
import { resolveEffectiveEngine } from './engineResolution'
import { pathsEqual } from '../utils/path'
import { beginOperationTiming, type OperationOutcome } from '../operationTiming'

const MAX_LOG_ENTRIES = 1000
const MAX_RECENT_LOG_ENTRIES = 2000

// A large replay from a restored instance must not evict current events
// from other instances before their alert window has elapsed.
const logOrder = (left: LogEntry, right: LogEntry) =>
  Number(!!right.replayed) - Number(!!left.replayed) || left.timestamp - right.timestamp

const mergeRecentLogs = (existing: LogEntry[], incoming: LogEntry[]) => {
  const sortedIncoming = incoming.length > 1
    ? [...incoming].sort(logOrder)
    : incoming
  const merged: LogEntry[] = []
  let existingIndex = 0
  let incomingIndex = 0
  while (existingIndex < existing.length && incomingIndex < sortedIncoming.length) {
    if (logOrder(existing[existingIndex], sortedIncoming[incomingIndex]) <= 0) {
      merged.push(existing[existingIndex++])
    } else {
      merged.push(sortedIncoming[incomingIndex++])
    }
  }
  merged.push(...existing.slice(existingIndex), ...sortedIncoming.slice(incomingIndex))
  return merged.slice(-MAX_RECENT_LOG_ENTRIES)
}

const isStaleEngineCapabilityError = (error: unknown) => (
  Boolean(error && typeof error === 'object' && (error as { code?: string }).code === 'ENGINE_CAPABILITIES_STALE')
)

const invalidateEngineCapabilities = (set: AppStoreSet, engineExe: string) => {
  set(state => ({
    engines: state.engines.map(engine => pathsEqual(engine.exe, engineExe)
      ? {
          ...engine,
          version: '',
          capabilities: {
            status: 'unprobed',
            versionStatus: 'unprobed',
            supportedFlags: [],
            helpHash: '',
            executableFingerprint: '',
            error: 'Engine executable changed; compatibility probe required.',
          },
        }
      : engine),
  }))
}
type ConfigSaveSnapshot = {
  expectedManagementRevision: number
  revision: number
  instances: Record<string, InstanceConfig>
  modelDirs: string[]
  engineDirs: string[]
  defaultEngineId: string
  instanceOrder: string[]
  lastTab: string
  darkMode: boolean
}

type PersistedConfigResult = {
  revision: number
  instances: Record<string, InstanceConfig>
}

let latestConfigSaveRevision = 0
let latestAppliedConfigSaveRevision = 0

const configSaveCoordinator = createLatestSaveCoordinator<ConfigSaveSnapshot, PersistedConfigResult>(
  async ({ revision, ...snapshot }) => {
    const instances = await invoke<Record<string, InstanceConfig>>('save_config', snapshot)
    // The saved baseline must include backend normalization (notably f32
    // precision and managed aliases), or later MCP events look like conflicts.
    markManagementSaved(managementSignature({
      instances: snapshot.instanceOrder.map(id => ({ id, config: instances[id] ?? snapshot.instances[id] })),
      modelDirs: snapshot.modelDirs,
      engineDirs: snapshot.engineDirs,
      defaultEngineId: snapshot.defaultEngineId,
    }))
    return { revision, instances }
  },
)

export function createInstanceSlice(
  set: AppStoreSet,
  get: AppStoreGet,
  startupTimings: { name: string; ms: number }[],
): Pick<
  AppState,
  | 'addInstance'
  | 'updateInstance'
  | 'deleteInstance'
  | 'moveInstance'
  | 'renameInstance'
  | 'addLog'
  | 'addLogs'
  | 'clearLogs'
  | 'setCheckpointStatus'
  | 'hydrateCheckpointStatuses'
  | 'clearCheckpoint'
  | 'generateCommand'
  | 'startInstance'
  | 'stopInstance'
  | 'openBrowser'
  | 'saveConfig'
  | 'loadConfig'
> {
  return {
    addInstance: (instance) => {
      set((state) => ({ instances: [...state.instances, instance] }))
      void get().saveConfig().catch(() => {})
    },
    updateInstance: (id, partial) => set((state) => ({
      instances: state.instances.map((instance) => {
        if (instance.id !== id) return instance
        return synchronizeInstanceSummary({ ...instance, ...partial })
      }),
    })),
    deleteInstance: async (id, detachProxyRevision, reviewedConfig) => {
      await configSaveCoordinator.waitForIdle()
      const before = get()
      if (reviewedConfig && before.instances.find(item => item.id === id)?.config !== reviewedConfig) {
        throw new Error('CONFIG_CONFLICT')
      }
      const baseline = managementSignature({ ...before, instances: before.instances.filter(instance => instance.id !== id) })
      const result = await invoke<{ management_revision: number }>('delete_instance_config', {
        instanceId: id, expectedManagementRevision: getManagementRevision(), detachProxyRevision,
      })
      setManagementRevision(result.management_revision)
      if (!hasUnsavedManagementChanges(before)) markManagementSaved(baseline)
      set((state) => {
        const withoutInstance = <T,>(items: Record<string, T>) => {
          const next = { ...items }
          delete next[id]
          return next
        }
        return {
          instances: state.instances.filter((instance) => instance.id !== id),
          instancesHydrated: true,
          checkpointStatuses: withoutInstance(state.checkpointStatuses),
          logs: withoutInstance(state.logs),
          recentLogs: state.recentLogs.filter(entry => entry.instanceId !== id),
          monitoringFramesByInstance: withoutInstance(state.monitoringFramesByInstance),
          monitoringCurrentByInstance: withoutInstance(state.monitoringCurrentByInstance),
          runningTasksByInstance: withoutInstance(state.runningTasksByInstance),
          lastCompletedTaskByInstance: withoutInstance(state.lastCompletedTaskByInstance),
          instanceLifecycle: withoutInstance(state.instanceLifecycle),
        }
      })
    },
    moveInstance: (id, direction, orderedIds) => {
      const state = get()
      const index = state.instances.findIndex((instance) => instance.id === id)
      if (index < 0) return

      const order = orderedIds?.filter(candidateId => state.instances.some(instance => instance.id === candidateId))
        ?? state.instances.map(instance => instance.id)
      const visibleIndex = order.indexOf(id)
      if (visibleIndex < 0) return
      const targetId = order[direction === 'up' ? visibleIndex - 1 : visibleIndex + 1]
      const target = state.instances.findIndex(instance => instance.id === targetId)
      if (target < 0 || target >= state.instances.length) return

      const next = [...state.instances]
      ;[next[index], next[target]] = [next[target], next[index]]
      set({ instances: next })
      void get().saveConfig().catch(() => {})
    },
    renameInstance: (id, name) => {
      const state = get()
      const instance = state.instances.find((item) => item.id === id)
      if (!instance) return

      const config = { ...instance.config, name }
      set({
        instances: state.instances.map((item) => (
          item.id === id ? { ...item, name, config } : item
        )),
      })
      void get().saveConfig().catch(() => {})
    },
    addLog: (entry: LogEntry) => get().addLogs([entry]),
    addLogs: (entries: LogEntry[]) => set((state) => {
      if (entries.length === 0) return state
      const activeIds = new Set(state.instances.map(instance => instance.id))
      const normalizedEntries = entries.filter(entry => !state.instancesHydrated || activeIds.has(entry.instanceId)).map(entry => ({
        ...entry,
        timestamp: entry.timestamp || Date.now(),
      }))
      const grouped = new Map<string, LogEntry[]>()
      for (const entry of normalizedEntries) {
        const group = grouped.get(entry.instanceId) || []
        group.push(entry)
        grouped.set(entry.instanceId, group)
      }
      const logs = { ...state.logs }
      for (const [instanceId, group] of grouped) {
        const existing = logs[instanceId] || []
        logs[instanceId] = [...existing, ...group].slice(-MAX_LOG_ENTRIES)
      }
      return {
        logs,
        recentLogs: mergeRecentLogs(state.recentLogs, normalizedEntries),
      }
    }),
    clearLogs: (instanceId) => set((state) => ({
      logs: { ...state.logs, [instanceId]: [] },
      recentLogs: state.recentLogs.filter(entry => entry.instanceId !== instanceId),
    })),
    setCheckpointStatus: (status: CheckpointStatus) => set(state => (!state.instancesHydrated || state.instances.some(instance => instance.id === status.instance_id)) ? ({
      checkpointStatuses: {
        ...state.checkpointStatuses,
        [status.instance_id]: status,
      },
    }) : state),
    hydrateCheckpointStatuses: (statuses: Record<string, CheckpointStatus>) => set(state => ({
      checkpointStatuses: { ...state.checkpointStatuses, ...Object.fromEntries(Object.entries(statuses)
        .filter(([id]) => !state.instancesHydrated || state.instances.some(instance => instance.id === id))) },
    })),
    clearCheckpoint: async (instanceId: string) => {
      const status = await invoke<CheckpointStatus>('clear_checkpoint', { instanceId })
      get().setCheckpointStatus(status)
      return status
    },
    generateCommand: async (config: InstanceConfig, engineExe: string, requireCompleteProbe = false) => {
      const normalized = normalizeStoredConfig(config, get().models)
      const matchingEngine = get().engines.find(engine => pathsEqual(engine.exe, engineExe))
      const generate = async () => {
        try {
          return await generateServerCommand({ config: normalized.config, engineExe, requireCompleteProbe })
        } catch (error) {
          if (isStaleEngineCapabilityError(error)) invalidateEngineCapabilities(set, engineExe)
          throw error
        }
      }
      try {
        return await generate()
      } catch (error) {
        const code = error && typeof error === 'object' && 'code' in error ? error.code : undefined
        if (!requireCompleteProbe || !matchingEngine || (normalized.config.engine_id && !pathsEqual(matchingEngine.id, normalized.config.engine_id))
          || !['ENGINE_PREVIEW_PROBE_REQUIRED', 'GUFO_PROBE_REQUIRED', 'QWENOX_PROBE_REQUIRED', 'FLM_PROBE_REQUIRED', 'ENGINE_CAPABILITIES_STALE'].includes(String(code))) throw error
        const probed = await get().probeEngineCapabilities(matchingEngine.id)
        if (probed.capabilities?.status !== 'detected' || ((probed.kind === 'gufo' || probed.kind === 'qwenox' || probed.kind === 'fastflowlm') && probed.capabilities.versionStatus !== 'detected')) {
          if (probed.capabilities?.error) throw new Error(probed.capabilities.error)
          throw error
        }
        return generate()
      }
    },
    startInstance: (id) => runInstanceStart(id, async () => {
      const timing = beginOperationTiming('instance.start')
      let outcome: OperationOutcome = 'failure'
      set(state => ({
        instanceLifecycle: { ...state.instanceLifecycle, [id]: 'starting' },
      }))
      try {
        const { instances, models } = get()
        const instance = instances.find((item) => item.id === id)
        if (!instance) {
          message('Instance not found.', { title: 'Error', kind: 'error' })
          outcome = 'cancelled'
          return
        }

        const normalized = normalizeStoredConfig(instance.config, models)
        timing.mark('prepare')
        if (!normalized.config.engine_id) {
          const engineId = await resolveDefaultInstanceEngine(normalized.config.engine_kind)
          if (get().instances.find(item => item.id === id)?.config !== instance.config) {
            throw new AppInvokeError({ code: 'CONFLICT', message: 'Instance settings changed while selecting the engine. Retry starting the instance.', retryable: true })
          }
          normalized.config = { ...normalized.config, engine_id: engineId }
        }
        if (normalized.changes.length > 0 || !pathsEqual(normalized.config.engine_id, instance.config.engine_id)) {
          set((state) => ({
            instances: state.instances.map((item) => (
              item.id === id ? { ...item, config: normalized.config } : item
            )),
          }))
          await get().saveConfig()
        }
        timing.mark('normalize-and-save')
        await configSaveCoordinator.waitForIdle()
        timing.mark('save-queue')

        await startServer({ instanceId: id, config: normalized.config })
        timing.mark('backend-start')
        get().updateInstance(id, { status: 'running', healthCheck: 'pending' })
        outcome = 'success'
      } catch (error) {
        if (error instanceof AppInvokeError && ['CONFIGURED_ENGINE_REQUIRED', 'CONFIGURED_ENGINE_NOT_FOUND'].includes(error.code)) {
          message(error.message, { title: 'Error', kind: 'error' })
          outcome = 'cancelled'
          return
        }
        if (isStaleEngineCapabilityError(error)) {
          const state = get()
          const instance = state.instances.find(item => item.id === id)
          const engine = instance
            ? resolveEffectiveEngine(instance.config, state.engines, state.defaultEngineId)
            : null
          if (engine) invalidateEngineCapabilities(set, engine.exe)
        }
        console.error('start_server error:', error)
        get().addRuntimeWarning(`\u5b9e\u4f8b\u542f\u52a8\u5931\u8d25\uff1a${String(error)}`)
        throw error
      } finally {
        set(state => {
          if (state.instanceLifecycle[id] !== 'starting') return state
          const instanceLifecycle = { ...state.instanceLifecycle }
          delete instanceLifecycle[id]
          return { instanceLifecycle }
        })
        timing.finish(outcome)
      }
    }),
    stopInstance: (id) => runInstanceStop(id, async () => {
      const timing = beginOperationTiming('instance.stop')
      let outcome: OperationOutcome = 'failure'
      set(state => ({
        instanceLifecycle: { ...state.instanceLifecycle, [id]: 'stopping' },
      }))
      try {
        await stopServer(id)
        timing.mark('backend-stop')
        get().updateInstance(id, { status: 'stopped', healthCheck: 'pending', pid: undefined })
        outcome = 'success'
      } catch (error) {
        console.error('stop_server error:', error)
        get().addRuntimeWarning(`\u5b9e\u4f8b\u505c\u6b62\u5931\u8d25\uff1a${String(error)}`)
        throw error
      } finally {
        set(state => {
          if (state.instanceLifecycle[id] !== 'stopping') return state
          const instanceLifecycle = { ...state.instanceLifecycle }
          delete instanceLifecycle[id]
          return { instanceLifecycle }
        })
        timing.finish(outcome)
      }
    }),
    openBrowser: async (instanceId, host, port, useTls = false, apiPrefix = '') => {
      await invoke('open_browser', { instanceId, host, port, useTls, apiPrefix })
    },
    saveConfig: async () => {
      const state = get()
      const reconciled = reconcileInstancesWithModels(state.instances, state.models)
      if (reconciled.changed) set({ instances: reconciled.instances })

      const instancesById: Record<string, InstanceConfig> = {}
      const order: string[] = []

      reconciled.instances.forEach((instance) => {
        instancesById[instance.id] = instance.config
        order.push(instance.id)
      })

      const revision = ++latestConfigSaveRevision
      const operation = configSaveCoordinator.save({
        expectedManagementRevision: getManagementRevision(),
        revision,
        instances: instancesById,
        modelDirs: state.modelDirs,
        engineDirs: state.engineDirs,
        defaultEngineId: state.defaultEngineId || '',
        instanceOrder: order,
        lastTab: state.activeTab,
        darkMode: state.darkMode,
      }).then((result) => {
        if (
          result.revision === latestConfigSaveRevision
          && result.revision > latestAppliedConfigSaveRevision
          && Object.keys(result.instances).length > 0
        ) {
          latestAppliedConfigSaveRevision = result.revision
          set((current) => ({
            instances: current.instances.map((instance) => {
              const persistedConfig = result.instances[instance.id]
              return persistedConfig
                ? synchronizeInstanceSummary({ ...instance, config: persistedConfig })
                : instance
            }),
          }))
        }
      }).catch((error) => {
        if (revision === latestConfigSaveRevision) {
          get().addRuntimeWarning(`配置保存失败：${String(error)}`)
        }
        throw error
      })
      return operation
    },
    loadConfig: async () => {
      await loadAppBootstrap(
        (partial) => set(partial),
        () => get(),
        startupTimings,
      )
    },
  }
}
