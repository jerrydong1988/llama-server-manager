import { create } from 'zustand'
import { createClusterSlice } from './store/clusterSlice'
import { createCoreSlice } from './store/coreSlice'
import { createDownloadSlice } from './store/downloadSlice'
import { createInstanceSlice } from './store/instanceSlice'
import { createMonitoringSlice } from './store/monitoringSlice'
import { registerGlobalStoreListeners } from './store/runtimeEvents'
import type { AppState, SystemMetrics } from './store/types'

export const _startupTimings: { name: string; ms: number }[] = []

export type {
  ModelInfo,
  ModelDeletionPreview,
  ModelDeletionResult,
  EngineInfo,
  EngineCapabilities,
  EngineCapabilityStatus,
  EngineVersionStatus,
  InstanceConfig,
  Instance,
  InstanceLifecyclePhase,
  CheckpointEligibility,
  CheckpointOutcome,
  CheckpointOperation,
  CheckpointPhase,
  CheckpointStatus,
  KvCheckpointConfig,
  LogEntry,
  MsFileEntry,
  DownloadProgress,
  AppState,
  SystemMetrics,
  WorkerInfo,
  WorkerDevice,
  WorkerStatus,
  Usb4Adapter,
} from './store/types'
export { defaultInstanceConfig } from './store/defaults'
export { formatStartupCommand, maskStartupCommandSecrets } from './store/commandFormatting'

export const useAppStore = create<AppState>((set, get) => ({
  models: [],
  engines: [],
  instances: [],
  instancesHydrated: false,
  instanceLifecycle: {},
  checkpointStatuses: {},
  logs: {},
  recentLogs: [],
  isLoading: false,
  modelScanLoading: false,
  engineScanLoading: false,
  runtimeWarnings: [],
  darkMode: true,
  defaultEngineId: null,
  modelDirs: [],
  engineDirs: [],
  instanceListView: { selectedId: null, search: '', statusFilter: 'all', engineFilter: 'all' },
  activeConfigInstanceId: null,
  monitoringInstanceId: '',
  activeTab: (() => {
    try {
      return localStorage.getItem('lastTab') || 'dashboard'
    } catch {
      return 'dashboard'
    }
  })(),
  workers: [],
  clusterScanning: false,
  downloadTasks: {},
  downloadQueue: [],
  sysMetrics: null as SystemMetrics | null,
  systemMetricsHistory: [],
  monitoringFramesByInstance: {},
  monitoringCurrentByInstance: {},
  runningTasksByInstance: {},
  lastCompletedTaskByInstance: {},
  ...createCoreSlice(set, get),
  ...createInstanceSlice(set, get, _startupTimings),
  ...createDownloadSlice(set, get),
  ...createClusterSlice(set),
  ...createMonitoringSlice(set),
}))

const disposeListeners = registerGlobalStoreListeners(useAppStore, _startupTimings)
if (import.meta.hot) import.meta.hot.dispose(disposeListeners)
