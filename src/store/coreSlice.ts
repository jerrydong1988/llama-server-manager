import { invokeApp as invoke } from '../lib/ipc'
import {
  applyEngineInventory,
  applyModelInventory,
  beginEngineInventoryRequest,
  beginModelInventoryRequest,
  currentEngineInventoryRequest,
  currentModelInventoryRequest,
  isCurrentEngineInventoryRequest,
  isCurrentModelInventoryRequest,
} from './bootstrap'
import type { AppStoreGet, AppStoreSet } from './helpers'
import type { AppState, EngineInfo, GgufMetadataSummary, ModelDeletionResult, ModelInfo } from './types'
import { dedupePaths, pathsEqual } from '../utils/path'

const DEFAULT_MODEL_DIRECTORY = 'models'
const BACKGROUND_RUNTIME_WARNING_PREFIX = 'background runtime:'
const SYSTEM_METRICS_HISTORY_MAX_AGE_MS = 60 * 60 * 1000
const MAX_SYSTEM_METRICS_HISTORY = 1_800

export function createCoreSlice(set: AppStoreSet, get: AppStoreGet): Pick<
  AppState,
  | 'setSysMetrics'
  | 'addRuntimeWarning'
  | 'clearRuntimeWarnings'
  | 'setModels'
  | 'setEngines'
  | 'setModelDirs'
  | 'setEngineDirs'
  | 'setDefaultEngineId'
  | 'setActiveConfigInstanceId'
  | 'setMonitoringInstanceId'
  | 'setActiveTab'
  | 'setDarkMode'
  | 'loadInitialData'
  | 'scanModels'
  | 'deleteModelFile'
  | 'openModelFolder'
  | 'readGgufMetadata'
  | 'scanEngines'
  | 'probeEngineCapabilities'
  | 'deleteEngine'
  | 'renameEngine'
  | 'openEngineFolder'
> {
  return {
    setSysMetrics: (metrics) => set((state) => {
      if (!metrics) return { sysMetrics: null }
      const ts = Date.now()
      const cutoff = ts - SYSTEM_METRICS_HISTORY_MAX_AGE_MS
      const systemMetricsHistory = state.systemMetricsHistory
        .filter(sample => sample.ts >= cutoff && sample.ts !== ts)
      systemMetricsHistory.push({ ...metrics, ts })
      return {
        sysMetrics: metrics,
        systemMetricsHistory: systemMetricsHistory.slice(-MAX_SYSTEM_METRICS_HISTORY),
      }
    }),
    addRuntimeWarning: (message) => {
      const trimmed = String(message || '').trim()
      if (!trimmed) return
      set((state) => ({
        runtimeWarnings: [trimmed, ...state.runtimeWarnings.filter(item => item !== trimmed)].slice(0, 8),
      }))
    },
    clearRuntimeWarnings: () => {
      const acknowledgeRuntimeError = get().runtimeWarnings.some(warning => (
        warning.startsWith(BACKGROUND_RUNTIME_WARNING_PREFIX)
      ))
      set({ runtimeWarnings: [] })
      if (acknowledgeRuntimeError) {
        void invoke('clear_runtime_service_error').catch(error => {
          console.warn('Failed to acknowledge the background runtime error:', error)
        })
      }
    },
    setModels: (models) => {
      const requestGeneration = beginModelInventoryRequest()
      applyModelInventory(models, get, set, { modelScanLoading: false }, requestGeneration)
    },
    setEngines: (engines) => set({ engines }),
    setModelDirs: (dirs) => {
      set({ modelDirs: dedupePaths(dirs) })
      void get().saveConfig().catch(() => {})
    },
    setEngineDirs: (dirs) => {
      set({ engineDirs: dedupePaths(dirs) })
      void get().saveConfig().catch(() => {})
    },
    setDefaultEngineId: (id) => {
      set({ defaultEngineId: id })
      void get().saveConfig().catch(() => {})
    },
    setMonitoringInstanceId: id => set({ monitoringInstanceId: id }),
    setActiveConfigInstanceId: (id) => set({ activeConfigInstanceId: id }),
    setActiveTab: (tab, context) => {
      const { activeConfigInstanceId, instanceListView } = get()
      if (tab === 'config' && activeConfigInstanceId && activeConfigInstanceId !== instanceListView.selectedId) {
        set({ activeTab: tab, instanceListView: { ...instanceListView, selectedId: activeConfigInstanceId } })
      } else {
        set({ activeTab: tab, logInstanceId: tab === 'logs' ? context?.logsFor : undefined })
      }
      try {
        localStorage.setItem('lastTab', tab)
      } catch {}
    },
    setDarkMode: (darkMode) => {
      set({ darkMode })
      document.documentElement.classList.toggle('dark', darkMode)
      void get().saveConfig().catch(() => {})
    },
    loadInitialData: async () => {
      set({ isLoading: true })
      const modelRequestGeneration = currentModelInventoryRequest()
      const engineRequestGeneration = currentEngineInventoryRequest()
      try {
        const [models, engines] = await Promise.all([
          invoke<ModelInfo[]>('get_models'),
          invoke<EngineInfo[]>('get_engines'),
        ])
        applyModelInventory(models, get, set, {}, modelRequestGeneration)
        applyEngineInventory(engines, set, {}, engineRequestGeneration)
        if (
          isCurrentModelInventoryRequest(modelRequestGeneration)
          && isCurrentEngineInventoryRequest(engineRequestGeneration)
        ) set({ isLoading: false })
      } catch (error) {
        get().addRuntimeWarning(`inventory load failed: ${String(error)}`)
        if (
          isCurrentModelInventoryRequest(modelRequestGeneration)
          && isCurrentEngineInventoryRequest(engineRequestGeneration)
        ) set({ isLoading: false })
      }
    },
    scanModels: async (paths) => {
      set({ modelScanLoading: true })
      const requestGeneration = beginModelInventoryRequest()
      try {
        const configuredPaths = dedupePaths(paths)
        const effectivePaths = configuredPaths.length > 0
          ? configuredPaths
          : [await invoke<string>('resolve_path', { path: DEFAULT_MODEL_DIRECTORY })]
        const pathsChanged = effectivePaths.length !== paths.length
          || effectivePaths.some((path, index) => !pathsEqual(path, paths[index] ?? ''))
        const models = await invoke<ModelInfo[]>('scan_models', { paths: effectivePaths })
        if (!isCurrentModelInventoryRequest(requestGeneration)) return null
        applyModelInventory(
          models,
          get,
          set,
          { modelDirs: effectivePaths, modelScanLoading: false },
          requestGeneration,
        )
        if (pathsChanged) {
          await get().saveConfig()
        }
        return null
      } catch (error: any) {
        console.error('scan_models error:', error)
        if (isCurrentModelInventoryRequest(requestGeneration)) set({ modelScanLoading: false })
        return error?.message || error?.toString() || 'Scan failed'
      }
    },
    deleteModelFile: async (path) => {
      const result = await invoke<ModelDeletionResult>('delete_model_file', { path })
      set((state) => ({
        models: state.models.filter((model) => (
          !result.artifactPaths.some(artifactPath => pathsEqual(model.path, artifactPath))
        )),
      }))
      return result
    },
    openModelFolder: async (path) => {
      await invoke('open_model_folder', { path })
    },
    readGgufMetadata: async (path) => invoke<GgufMetadataSummary>('read_gguf_metadata', { path }),
    scanEngines: async (paths) => {
      set({ engineScanLoading: true })
      const requestGeneration = beginEngineInventoryRequest()
      try {
        const engines = await invoke<EngineInfo[]>('scan_engines', { paths })
        applyEngineInventory(engines, set, { engineDirs: paths, engineScanLoading: false }, requestGeneration)
        return null
      } catch (error: any) {
        console.error('scan_engines error:', error)
        const message = error?.message || error?.toString() || 'Engine scan failed'
        if (isCurrentEngineInventoryRequest(requestGeneration)) {
          set({ engineScanLoading: false })
          get().addRuntimeWarning(`engine scan failed: ${message}`)
        }
        return message
      }
    },
    probeEngineCapabilities: async (id) => {
      const engine = await invoke<EngineInfo>('probe_engine_capabilities', { engineId: id })
      set((state) => ({
        engines: state.engines.map((item) => pathsEqual(item.id, engine.id) ? engine : item),
      }))
      return engine
    },
    deleteEngine: async (id) => {
      await invoke('delete_engine', { id })
      set((state) => ({ engines: state.engines.filter((engine) => !pathsEqual(engine.id, id)) }))
    },
    renameEngine: (id, name) => {
      const previous = get().engines.find((engine) => pathsEqual(engine.id, id))
      set((state) => ({
        engines: state.engines.map((engine) => (
          pathsEqual(engine.id, id) ? { ...engine, name, custom_name: name } : engine
        )),
      }))
      void invoke('rename_engine', { id, name }).catch((error) => {
        if (previous) {
          set((state) => ({
            engines: state.engines.map((engine) => (
              pathsEqual(engine.id, id) && engine.name === name && engine.custom_name === name
                ? previous
                : engine
            )),
          }))
        }
        get().addRuntimeWarning(`Engine rename failed: ${String(error)}`)
      })
    },
    openEngineFolder: async (dir) => {
      await invoke('open_engine_folder', { dir })
    },
  }
}
