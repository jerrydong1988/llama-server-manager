import { useState, useEffect, useMemo, useRef, useCallback, lazy, Suspense, Component, ReactNode } from 'react'
import { useShallow } from 'zustand/react/shallow'
import { Activity, BarChart3, BookOpen, Cpu, Database, Download, HardDrive, Monitor, Network, Route, Server, Settings, Terminal } from 'lucide-react'
import { version } from '../package.json'
import { invokeApp as invoke } from './lib/ipc'
import { useLiveSampling } from './components/monitoring/liveRates'
import { listen } from '@tauri-apps/api/event'
const ModelRepo = lazy(() => import('./components/ModelRepo'))
const EngineManager = lazy(() => import('./components/EngineManager'))
const InstanceManager = lazy(() => import('./components/InstanceManager'))
const LogsViewer = lazy(() => import('./components/LogsViewer'))
const ConfigPage = lazy(() => import('./components/ConfigPage'))
const PerformancePage = lazy(() => import('./components/PerformancePage/PerformancePage'))
const ClusterPage = lazy(() => import('./components/ClusterPage/ClusterPage'))
const DownloadManager = lazy(() => import('./components/DownloadManager'))
const ProxyPage = lazy(() => import('./components/ProxyPage'))
const BigScreenPage = lazy(() => import('./components/BigScreenPage'))
const Dashboard = lazy(() => import('./components/Dashboard/Dashboard'))
const GuidePage = lazy(() => import('./components/GuidePage'))
const StorageMaintenance = lazy(() => import('./components/StorageMaintenance'))
import { _startupTimings } from './store'
import { useAppStore } from './store'
import type { WorkerInfo } from './store'
import { I18nProvider, nextLanguage, useI18n } from './i18n'
import { Button } from './components/ui'
import { AppShell, type ShellNavigationItem, type ShellStatusChip } from './components/shell/AppShell'
import { CommandCenter } from './components/shell/CommandCenter'
import { RuntimeExitDialogs, type ExitProgress } from './components/shell/RuntimeExitDialogs'
import { useCommandCenterModel } from './components/shell/useCommandCenterModel'
import { useAppUpdater } from './hooks/useAppUpdater'
import { useOsAutoStart } from './hooks/useOsAutoStart'
import { runAutoStartSequence } from './autoStartCoordinator'
import { GuideTourPanel } from './components/guide/GuideTourPanel'

type ErrorBoundaryCopy = { title: string; description: string; unknown: string; reload: string }

class ErrorBoundaryCore extends Component<{ children: ReactNode; copy: ErrorBoundaryCopy }, { hasError: boolean; error: Error | null }> {
  constructor(props: { children: ReactNode; copy: ErrorBoundaryCopy }) {
    super(props)
    this.state = { hasError: false, error: null }
  }

  static getDerivedStateFromError(error: Error) {
    return { hasError: true, error }
  }

  render() {
    if (this.state.hasError) {
      return (
        <div className="flex h-screen items-center justify-center bg-ui-inset px-6 text-ui-ink">
          <div className="w-full max-w-md rounded-lg border border-ui-line bg-ui-surface p-6 shadow-sm">
            <div className="mb-4 flex items-center gap-3">
              <div className="flex h-10 w-10 items-center justify-center rounded-lg bg-rose-100 text-rose-600 dark:bg-rose-950/50 dark:text-rose-300">
                <Terminal className="h-5 w-5" />
              </div>
              <div>
                <h2 className="text-lg font-semibold">{this.props.copy.title}</h2>
                <p className="text-sm text-ui-muted">{this.props.copy.description}</p>
              </div>
            </div>
            <div className="mb-5 rounded-lg border border-ui-line bg-ui-inset px-3 py-2 text-sm text-ui-body">
              {this.state.error?.message || this.props.copy.unknown}
            </div>
            <Button
              onClick={() => this.setState({ hasError: false, error: null })}
              variant="primary"
            >
              {this.props.copy.reload}
            </Button>
          </div>
        </div>
      )
    }

    return this.props.children
  }
}

function ErrorBoundary({ children }: { children: ReactNode }) {
  const { t } = useI18n()
  return <ErrorBoundaryCore copy={t.appShell.crash}>{children}</ErrorBoundaryCore>
}

const TAB_CONTENT: Record<string, () => React.ReactElement> = {
  instances: () => <InstanceManager />,
  'model-repo': () => <ModelRepo />,
  dashboard: () => <Dashboard />,
  engine: () => <EngineManager />,
  config: () => <ConfigPage />,
  perf: () => <PerformancePage />,
  logs: () => <LogsViewer />,
  cluster: () => <ClusterPage />,
  proxy: () => <ProxyPage />,
  downloads: () => <DownloadManager />,
  bigscreen: () => <BigScreenPage />,
  guide: () => <GuidePage />,
  storage: () => <StorageMaintenance />,
}

const renderTabContent = (tabId: string) => {
  const Renderer = TAB_CONTENT[tabId]
  return Renderer ? <Renderer /> : <div className="p-6 text-center text-ui-muted">...</div>
}

function PageFallback({ label }: { label: string }) {
  return (
    <div className="flex min-h-[280px] items-center justify-center">
      <div className="inline-flex items-center gap-3 rounded-lg border border-ui-line bg-ui-surface px-4 py-3 text-sm text-ui-muted shadow-sm">
        <div className="h-4 w-4 animate-spin rounded-full border-2 border-blue-500 border-t-transparent" />
        <span>{label}</span>
      </div>
    </div>
  )
}

function AppInner() {
  const activeTab = useAppStore(s => s.activeTab)
  const setActiveTab = useAppStore(s => s.setActiveTab)
  const loadConfig = useAppStore(s => s.loadConfig)
  const instances = useAppStore(s => s.instances)
  useLiveSampling(['dashboard', 'perf', 'bigscreen'].includes(activeTab) && instances.some(i => i.status === 'running'))
  const engines = useAppStore(s => s.engines)
  const workers = useAppStore(s => s.workers)
  const startInstance = useAppStore(s => s.startInstance)
  const darkMode = useAppStore(s => s.darkMode)
  const setDarkMode = useAppStore(s => s.setDarkMode)
  const runtimeWarnings = useAppStore(s => s.runtimeWarnings)
  const addRuntimeWarning = useAppStore(s => s.addRuntimeWarning)
  const clearRuntimeWarnings = useAppStore(s => s.clearRuntimeWarnings)
  const { t, lang, setLang } = useI18n()
  const shellCopy = t.appShell
  const { enabled: autoStartEnabled, updateEnabled: handleAutoStartChange } = useOsAutoStart()
  const autoStartAttemptedIdsRef = useRef(new Set<string>())
  const autoStartMissingWarningIdsRef = useRef(new Set<string>())
  const autoStartRetryTimerRef = useRef<number | null>(null)
  const autoStartRetryDelayRef = useRef(3_000)
  const [autoStartRetryGeneration, setAutoStartRetryGeneration] = useState(0)
  const appDisposedRef = useRef(false)
  const [commandCenterOpen, setCommandCenterOpen] = useState(false)
  const closeCommandCenter = useCallback(() => setCommandCenterOpen(false), [])
  const [proxyExitConfirmOpen, setProxyExitConfirmOpen] = useState(false)
  const [exitAction, setExitAction] = useState<'stop' | 'handoff' | null>(null)
  const [exitProgress, setExitProgress] = useState<ExitProgress | null>(null)
  const [handoffFailed, setHandoffFailed] = useState(false)
  const [proxyExitError, setProxyExitError] = useState('')
  const [backgroundDetachError, setBackgroundDetachError] = useState('')

  const upCount = useMemo(() => instances.filter(i => i.status === 'running').length, [instances])
  const downCount = useMemo(() => instances.filter(i => i.status !== 'running').length, [instances])
  const [transferringCount, downloadTaskCount] = useAppStore(useShallow(state => {
    let transferring = 0
    let paused = 0
    for (const task of Object.values(state.downloadTasks)) {
      if (task.status === 'active') transferring++
      else if (task.status === 'paused' || task.status === 'pausing') paused++
    }
    return [transferring, transferring + paused] as const
  }))

  const navigation = useMemo<ShellNavigationItem[]>(() => [
    { id: 'dashboard', name: t.nav.dashboard, icon: BarChart3 },
    { id: 'instances', name: t.nav.instances, icon: Server, badge: { value: upCount, label: t.instance.running }, group: 'services' },
    { id: 'config', name: t.nav.config, icon: Settings },
    { id: 'proxy', name: t.nav.proxy, icon: Route },
    { id: 'cluster', name: t.nav.cluster, icon: Network },
    { id: 'perf', name: t.nav.perf, icon: Activity, group: 'monitoring' },
    { id: 'bigscreen', name: t.nav.bigScreen, icon: Monitor },
    { id: 'logs', name: t.nav.logs, icon: Terminal },
    { id: 'model-repo', name: t.nav.modelRepo, icon: Database, group: 'assets' },
    { id: 'downloads', name: t.nav.downloads, icon: Download, badge: { value: transferringCount, label: t.downloadPage.active } },
    { id: 'engine', name: t.nav.engine, icon: Cpu },
    { id: 'storage', name: t.nav.storage, icon: HardDrive },
    { id: 'guide', name: t.nav.guide, icon: BookOpen, separator: true },
  ], [t, transferringCount, upCount])

  const { productIssues, commandActions } = useCommandCenterModel()

  const mountTimeRef = useRef(performance.now())
  const [configLoaded, setConfigLoaded] = useState(false)
  const windowShownRef = useRef(false)

  useEffect(() => {
    _startupTimings.push({ name: 'app-mount', ms: Math.round(performance.now() - mountTimeRef.current) })
    if (!windowShownRef.current) {
      windowShownRef.current = true
      invoke('show_window').catch(() => {})
    }
    loadConfig().then(() => setConfigLoaded(true)).catch(() => setConfigLoaded(true))
  }, [loadConfig])

  useEffect(() => {
    let disposed = false
    let unlistenConfirmation: (() => void) | undefined
    let unlistenFailure: (() => void) | undefined

    const progress = listen<ExitProgress>('runtime-exit-progress', event => {
      if (!disposed) setExitProgress(event.payload)
    }).catch(() => undefined)
    listen('proxy-exit-confirmation-requested', () => {
      setProxyExitError('')
      setProxyExitConfirmOpen(true)
    }).then(cleanup => {
      if (disposed) cleanup()
      else unlistenConfirmation = cleanup
    }).catch(() => {})

    listen('background-detach-failed', event => {
      const payload = event.payload && typeof event.payload === 'object'
        ? event.payload as Record<string, unknown>
        : {}
      setBackgroundDetachError(typeof payload.error === 'string'
        ? payload.error
        : shellCopy.backgroundDetachUnknownError)
    }).then(cleanup => {
      if (disposed) cleanup()
      else unlistenFailure = cleanup
    }).catch(() => {})

    return () => {
      disposed = true
      void progress.then(cleanup => cleanup?.())
      if (unlistenConfirmation) unlistenConfirmation()
      if (unlistenFailure) unlistenFailure()
    }
  }, [shellCopy.backgroundDetachUnknownError])

  useEffect(() => {
    appDisposedRef.current = false
    return () => {
      appDisposedRef.current = true
      if (autoStartRetryTimerRef.current !== null) {
        window.clearTimeout(autoStartRetryTimerRef.current)
        autoStartRetryTimerRef.current = null
      }
    }
  }, [])

  useEffect(() => {
    if (!configLoaded) return
    if (instances.length === 0) return
    const toBoot = instances.filter(instance => (
      instance.config.auto_start
      && instance.status !== 'running'
      && !autoStartAttemptedIdsRef.current.has(instance.id)
    ))
    if (toBoot.length === 0) return
    if (engines.length === 0) return

    for (const instance of toBoot) autoStartAttemptedIdsRef.current.add(instance.id)
    void runAutoStartSequence({
      instanceIds: toBoot.map(instance => instance.id),
      getInstance: id => useAppStore.getState().instances.find(instance => instance.id === id),
      getWorkers: async () => {
        const currentWorkers = useAppStore.getState().workers
        return currentWorkers.length > 0
          ? currentWorkers
          : invoke<WorkerInfo[]>('get_workers').catch(() => [])
      },
      startInstance,
      shouldCancel: () => appDisposedRef.current,
      onMissingWorker: instance => {
        if (!autoStartMissingWarningIdsRef.current.has(instance.id)) {
          autoStartMissingWarningIdsRef.current.add(instance.id)
          addRuntimeWarning(
            `实例“${instance.name}”正在等待匹配的在线集群 Worker；Worker 上线后将自动重试启动。`,
          )
        }
      },
    }).then(({ missingWorkerIds }) => {
      for (const instanceId of missingWorkerIds) {
        autoStartAttemptedIdsRef.current.delete(instanceId)
      }
      for (const instance of toBoot) {
        if (!missingWorkerIds.includes(instance.id)) {
          autoStartMissingWarningIdsRef.current.delete(instance.id)
        }
      }
      if (missingWorkerIds.length > 0 && autoStartRetryTimerRef.current === null) {
        const delay = autoStartRetryDelayRef.current
        autoStartRetryDelayRef.current = Math.min(delay * 2, 30_000)
        autoStartRetryTimerRef.current = window.setTimeout(() => {
          autoStartRetryTimerRef.current = null
          setAutoStartRetryGeneration(generation => generation + 1)
        }, delay)
      } else if (missingWorkerIds.length === 0) {
        autoStartRetryDelayRef.current = 3_000
        if (autoStartRetryTimerRef.current !== null) {
          window.clearTimeout(autoStartRetryTimerRef.current)
          autoStartRetryTimerRef.current = null
        }
      }
    }).catch(() => {
      for (const instance of toBoot) autoStartAttemptedIdsRef.current.delete(instance.id)
    })
  }, [addRuntimeWarning, autoStartRetryGeneration, configLoaded, engines, instances, startInstance, workers])

  const { updateInfo, installUpdate, checkForUpdate, checking: updateChecking, checkError: updateCheckError } = useAppUpdater(
    instances.some(instance => instance.status === 'running'),
    shellCopy,
  )

  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if (!e.ctrlKey) return
      if (e.key === 'Enter') {
        if (e.isComposing) return
        const target = e.target
        if (
          target instanceof HTMLInputElement
          || target instanceof HTMLTextAreaElement
          || target instanceof HTMLSelectElement
          || (target instanceof HTMLElement && target.isContentEditable)
        ) return
        e.preventDefault()
        const { instances, instanceLifecycle, startInstance, stopInstance } = useAppStore.getState()
        if (instances.length > 0) {
          const running = instances.find(i => i.status === 'running' && !instanceLifecycle[i.id])
          const stopped = instances.find(i => i.status !== 'running' && !instanceLifecycle[i.id])
          if (running) void stopInstance(running.id).catch(() => {})
          else if (stopped) void startInstance(stopped.id).catch(() => {})
        }
      }
      if (e.key === 's' || e.key === 'S') {
        if (e.isComposing) return
        if (useAppStore.getState().activeTab === 'config') return
        e.preventDefault()
        void useAppStore.getState().saveConfig().catch(() => {})
      }
      if (e.key === 'k' || e.key === 'K') {
        e.preventDefault()
        setCommandCenterOpen(true)
      }
    }

    window.addEventListener('keydown', handler)
    return () => window.removeEventListener('keydown', handler)
  }, [])

  const immersiveContent = activeTab === 'bigscreen'
  const layoutWide = activeTab === 'logs' || activeTab === 'guide' || activeTab === 'storage' || immersiveContent || activeTab === 'proxy'
  const statusChips: ShellStatusChip[] = [
    { label: t.nav.up, value: upCount },
    { label: t.nav.down, value: downCount },
    { label: t.appShell.downloadTasks, value: downloadTaskCount },
  ]
  const pageContext: Record<string, string> = {
    dashboard: shellCopy.pageDescriptions.dashboard,
    'model-repo': shellCopy.pageDescriptions.modelRepo,
    downloads: shellCopy.pageDescriptions.downloads,
    engine: shellCopy.pageDescriptions.engine,
    instances: shellCopy.pageDescriptions.instances,
    config: shellCopy.pageDescriptions.config,
    cluster: shellCopy.pageDescriptions.cluster,
    proxy: shellCopy.pageDescriptions.proxy,
    perf: shellCopy.pageDescriptions.perf,
    logs: shellCopy.pageDescriptions.logs,
    storage: shellCopy.pageDescriptions.storage,
    guide: shellCopy.pageDescriptions.guide,
  }
  const handleQuit = async (action: 'stop' | 'handoff') => {
    setExitAction(action)
    setExitProgress(null)
    setProxyExitError('')
    try {
      if (action === 'stop') await invoke('quit_app')
      else await invoke('enable_background_and_quit')
    } catch (error) {
      setHandoffFailed(action === 'handoff')
      setProxyExitError(error instanceof Error ? error.message : String(error))
      setExitAction(null)
    }
  }
  const handleKeepInTray = async () => {
    setProxyExitConfirmOpen(false)
    setProxyExitError('')
    await invoke('hide_window').catch(error => {
      setHandoffFailed(false)
      setProxyExitError(error instanceof Error ? error.message : String(error))
      setProxyExitConfirmOpen(true)
    })
  }
  const handleRetryBackgroundDetach = async () => {
    setExitAction('handoff')
    try {
      await invoke('quit_keep_runtime')
    } catch (error) {
      setBackgroundDetachError(error instanceof Error ? error.message : String(error))
      setExitAction(null)
    }
  }

  return (
    <AppShell
      appTitle={t.common.appTitle}
      version={version}
      navigation={navigation}
      navigationLabel={shellCopy.navigation}
      activeId={activeTab}
      onNavigate={tab => {
        const { instanceListView, setActiveConfigInstanceId } = useAppStore.getState()
        if (activeTab === 'instances' && tab === 'config' && instanceListView.selectedId) {
          setActiveConfigInstanceId(instanceListView.selectedId)
        }
        setActiveTab(tab)
      }}
      pageDescription={pageContext[activeTab] || shellCopy.pageDescriptions.fallback}
      statusChips={statusChips}
      updateInfo={updateInfo}
      updateButtonTitle={updateInfo?.busy && updateInfo.source === 'github' && updateInfo.progress !== 100
        ? shellCopy.updateDownloadingGithub : updateInfo?.busy ? shellCopy.updateInstalling : shellCopy.updateAvailable}
      onInstallUpdate={() => void installUpdate()}
      updateChecking={updateChecking}
      updateCheckError={updateCheckError}
      updateCheckButtonTitle={updateChecking ? shellCopy.updateChecking : shellCopy.updateCheck}
      onCheckUpdate={() => void checkForUpdate()}
      autoStartLabel={t.common.autoStart || 'Auto Start'}
      autoStartEnabled={autoStartEnabled}
      onAutoStartChange={handleAutoStartChange}
      darkMode={darkMode}
      onToggleDarkMode={() => setDarkMode(!darkMode)}
      darkModeTitle={darkMode ? shellCopy.switchToLight : shellCopy.switchToDark}
      languageLabel={shellCopy.languageLabel}
      languageTitle={shellCopy.languageTitle}
      onToggleLanguage={() => setLang(nextLanguage(lang))}
      commandLabel={shellCopy.commandCenter}
      attentionLabel={shellCopy.attentionCenter}
      attentionCount={productIssues.length}
      onOpenCommandCenter={() => setCommandCenterOpen(true)}
      wideContent={layoutWide}
      immersiveContent={immersiveContent}
      constrainContent={activeTab === 'guide'}
      guidePanel={<GuideTourPanel />}
    >
      {!immersiveContent && runtimeWarnings.length > 0 && (
        <div className="mx-auto mb-4 flex w-full max-w-7xl items-start justify-between gap-4 rounded-lg border border-amber-300 bg-amber-50 px-4 py-3 text-sm text-amber-900 shadow-sm dark:border-amber-500/40 dark:bg-amber-500/10 dark:text-amber-100">
          <div className="min-w-0">
            <div className="font-semibold">{shellCopy.runtimeWarnings}</div>
            <div className="mt-1 truncate text-xs opacity-90" title={runtimeWarnings[0]}>{runtimeWarnings[0]}</div>
          </div>
          <button
            type="button"
            onClick={clearRuntimeWarnings}
            className="shrink-0 rounded-md border border-amber-300 px-2 py-1 text-xs font-medium transition hover:bg-amber-100 dark:border-amber-400/40 dark:hover:bg-amber-500/20"
          >
            {shellCopy.clear}
          </button>
        </div>
      )}
      {!configLoaded ? (
        <div className="flex min-h-[calc(100vh-160px)] items-center justify-center px-6">
          <PageFallback label={t.common?.loading || 'Loading...'} />
        </div>
      ) : (
        <Suspense key={activeTab} fallback={<PageFallback label={t.common?.loading || 'Loading...'} />}>
          {renderTabContent(activeTab)}
        </Suspense>
      )}
      <CommandCenter
        open={commandCenterOpen}
        issues={productIssues}
        commands={commandActions}
        onClose={closeCommandCenter}
      />
      <RuntimeExitDialogs
        confirmationOpen={proxyExitConfirmOpen}
        confirmationError={proxyExitError}
        detachError={backgroundDetachError}
        action={exitAction} progress={exitProgress} handoffFailed={handoffFailed}
        instanceName={instances.find(i => i.id === exitProgress?.instanceId)?.name}
        copy={shellCopy}
        onCloseConfirmation={() => {
          setProxyExitConfirmOpen(false)
          setProxyExitError('')
        }}
        onKeepInTray={() => void handleKeepInTray()}
        onOpenSettingsFromConfirmation={() => {
          setActiveTab('proxy')
          setProxyExitConfirmOpen(false)
          setProxyExitError('')
        }}
        onStopAndQuit={() => void handleQuit('stop')}
        onEnableBackgroundAndQuit={() => void handleQuit('handoff')}
        onCloseDetachError={() => setBackgroundDetachError('')}
        onOpenSettingsFromDetachError={() => {
          setActiveTab('proxy')
          setBackgroundDetachError('')
        }}
        onRetryDetach={() => void handleRetryBackgroundDetach()}
      />
    </AppShell>
  )
}

function App() {
  return <I18nProvider><ErrorBoundary><AppInner /></ErrorBoundary></I18nProvider>
}

export default App
