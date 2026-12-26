import { useCallback, useMemo, useState } from 'react'
import {
  Activity,
  AlertTriangle,
  ArrowUpRight,
  BarChart3,
  CheckCircle2,
  Cpu,
  Database,
  Download,
  Gauge,
  HardDrive,
  Package,
  Play,
  LoaderCircle,
  RefreshCw,
  Search,
  Server,
  Settings2,
  Square,
  Wrench,
  Plus,
} from 'lucide-react'
import './dashboard.css'
import { FleetPulse } from './FleetPulse'
import { liveFor, useLiveRates } from '../monitoring/liveRates'
import { RecentActivity } from './RecentActivity'
import { DashboardInspector, dashboardRate } from './DashboardInspector'
import { useMonitoringClock } from '../monitoring/InferencePanels'
import { updateInstanceListView } from '../InstanceManager/useInstanceSelection'
import RouterOverview from '../routerUsage/RouterOverview'
import { useAppStore } from '../../store'
import { pathsEqual } from '../../utils/path'
import type { DownloadProgress, Instance } from '../../store'
import { useI18n } from '../../i18n'
import { getDashboardLabels } from '../../i18n/pageLabels'
import { Badge, Button, InsetSurface, InstanceEndpoint, SectionHeader, SelectInput, Surface, TextInput } from '../ui'

type StatusScope = 'running' | 'stopped' | 'all' | 'error'
type SortMode = 'name' | 'port' | 'uptime'
type MeterTone = 'cpu' | 'gpu' | 'memory' | 'vram'

function clampPercent(value?: number | null) {
  return Math.max(0, Math.min(100, Math.round(value ?? 0)))
}

function formatUptime(startTime?: number) {
  if (!startTime) return '--'
  const ms = Date.now() - startTime
  if (ms <= 0) return '--'
  const totalMinutes = Math.floor(ms / 60000)
  const hours = Math.floor(totalMinutes / 60)
  const minutes = totalMinutes % 60
  if (hours <= 0) return `${minutes}m`
  if (hours < 24) return `${hours}h ${minutes}m`
  const days = Math.floor(hours / 24)
  return `${days}d ${hours % 24}h`
}

function formatMb(value?: number | null) {
  const mb = value ?? 0
  if (mb <= 0) return '--'
  if (mb >= 1024) return `${(mb / 1024).toFixed(1)} GB`
  return `${Math.round(mb)} MB`
}

function formatBytes(value?: number | null) {
  const bytes = value ?? 0
  if (bytes <= 0) return '--'
  const gb = bytes / 1024 / 1024 / 1024
  if (gb >= 1) return `${gb.toFixed(1)} GB`
  return `${(bytes / 1024 / 1024).toFixed(0)} MB`
}

function formatRate(value?: number | null) {
  const bytes = value ?? 0
  if (bytes <= 0) return '--'
  return `${formatBytes(bytes)}/s`
}

function statusTone(instance: Instance): 'slate' | 'emerald' | 'red' {
  if (instance.status === 'running') return 'emerald'
  if (instance.status === 'error') return 'red'
  return 'slate'
}

function healthDotClass(instance: Instance) {
  if (instance.status === 'stopped') return 'bg-ui-control'
  if (instance.status === 'error' || instance.healthCheck === 'fail') return 'bg-rose-500'
  if (instance.healthCheck === 'ok') return 'bg-emerald-500'
  return 'bg-amber-500'
}

function downloadTone(status: DownloadProgress['status']): 'slate' | 'blue' | 'emerald' | 'amber' | 'red' | 'violet' {
  if (status === 'active') return 'blue'
  if (status === 'completed') return 'emerald'
  if (status === 'error') return 'red'
  if (status === 'paused' || status === 'pausing') return 'amber'
  if (status === 'queued') return 'violet'
  return 'slate'
}

function MiniStat({
  label,
  value,
  tone = 'text-ui-ink',
}: {
  label: string
  value: string | number
  tone?: string
}) {
  return (
    <div className="flex min-w-0 flex-col justify-center rounded-md border border-ui-line bg-ui-inset px-3 py-2">
      <div className="truncate text-[11px] uppercase tracking-wide text-ui-muted" title={label}>{label}</div>
      <div className={`mt-1 truncate text-lg font-semibold ${tone}`} title={String(value)}>{value}</div>
    </div>
  )
}

function ResourceMeter({
  label,
  percent,
  primary,
  secondary,
  tone,
  icon,
}: {
  label: string
  percent: number | null | undefined
  primary: string
  secondary: string
  tone: MeterTone
  icon: React.ReactNode
}) {
  const available = percent != null && Number.isFinite(percent)
  const safePercent = clampPercent(available ? percent : 0)

  return (
    <div className="dashboard-meter" data-resource={tone}>
      <div><span>{icon}{label}</span><strong>{available ? safePercent + '%' : '—'}</strong></div>
      {available ? <progress value={safePercent} max={100} aria-label={label} /> : <div className="dashboard-no-meter" />}
      <p title={secondary}>{primary}</p>
    </div>
  )
}

function ActionIconButton({
  title,
  children,
  onClick,
  disabled = false,
}: {
  title: string
  children: React.ReactNode
  onClick: () => void
  disabled?: boolean
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      title={title}
      aria-label={title}
      className="inline-flex h-8 w-8 items-center justify-center rounded-md border border-ui-line bg-ui-surface text-ui-body transition hover:border-ui-control hover:bg-ui-hover disabled:cursor-not-allowed disabled:opacity-35"
    >
      {children}
    </button>
  )
}

export default function Dashboard() {
  const { t, lang } = useI18n()
  const instances = useAppStore(state => state.instances)
  const models = useAppStore(state => state.models)
  const engines = useAppStore(state => state.engines)
  const sysMetrics = useAppStore(state => state.sysMetrics)
  const defaultEngineId = useAppStore(state => state.defaultEngineId)
  const loadInitialData = useAppStore(state => state.loadInitialData)
  const setActiveTab = useAppStore(state => state.setActiveTab)
  const monitor = useAppStore(state => state.setMonitoringInstanceId)
  const startInstance = useAppStore(state => state.startInstance)
  const stopInstance = useAppStore(state => state.stopInstance)
  const instanceLifecycle = useAppStore(state => state.instanceLifecycle)
  const openBrowser = useAppStore(state => state.openBrowser)
  const setActiveConfigInstanceId = useAppStore(state => state.setActiveConfigInstanceId)
  const downloadTasks = useAppStore(state => state.downloadTasks)
  const downloadQueue = useAppStore(state => state.downloadQueue)

  const now = useMonitoringClock()
  const current = useAppStore(state => state.monitoringCurrentByInstance)
  const live = useLiveRates()
  const [selectedId, select] = useState<string | null>(null)
  const [statusScope, setStatusScope] = useState<StatusScope>('all')
  const [search, setSearch] = useState('')
  const [engineFilter, setEngineFilter] = useState('all')
  const [sortMode, setSortMode] = useState<SortMode>('port')

  const labels = getDashboardLabels(lang, t.dashboard?.title)

  const runningCount = instances.filter(instance => instance.status === 'running').length
  const stoppedCount = instances.filter(instance => instance.status === 'stopped').length
  const erroredCount = instances.filter(instance => instance.status === 'error').length
  const healthyCount = instances.filter(instance => instance.status === 'running' && instance.healthCheck === 'ok').length
  const attentionCount = instances.filter(instance => instance.status === 'error' || (instance.status === 'running' && instance.healthCheck === 'fail')).length
  const autoStartCount = instances.filter(instance => instance.config.auto_start).length
  const modelCount = models.filter(model => !model.is_shard && model.file_type === 'model').length
  const downloadItems = Object.values(downloadTasks)
  const activeDownloadCount = downloadItems.filter(task => task.status === 'active').length
  const queuedDownloadCount = downloadItems.filter(task => task.status === 'queued').length
  const failedDownloadCount = downloadItems.filter(task => task.status === 'error').length
  const transferBytes = downloadItems.reduce((total, task) => total + (task.speed || 0), 0)

  const engineNameFor = useCallback((instance: Instance) =>
    engines.find(engine => pathsEqual(engine.id, instance.config.engine_id || defaultEngineId || ''))?.name
    || engines.find(engine => defaultEngineId && pathsEqual(engine.id, defaultEngineId))?.name
    || engines[0]?.name
    || labels.noEngine, [defaultEngineId, engines, labels.noEngine])

  const healthText = (instance: Instance) => {
    if (instance.status === 'stopped') return labels.offline
    if (instance.status === 'error') return t.instance.error
    if (instance.healthCheck === 'ok') return labels.healthy
    if (instance.healthCheck === 'fail') return labels.fail
    return labels.pending
  }

  const filteredInstances = useMemo(() => {
    const normalizedSearch = search.trim().toLowerCase()
    const scoped = instances.filter(instance => {
      return statusScope === 'all' || statusScope === instance.status
    })

    const byEngine = engineFilter === 'all'
      ? scoped
      : scoped.filter(instance => pathsEqual(instance.config.engine_id || defaultEngineId || '', engineFilter))

    const bySearch = normalizedSearch
      ? byEngine.filter(instance => {
          const engineName = engineNameFor(instance).toLowerCase()
          return instance.name.toLowerCase().includes(normalizedSearch)
            || instance.model.toLowerCase().includes(normalizedSearch)
            || engineName.includes(normalizedSearch)
            || String(instance.config.port).includes(normalizedSearch)
        })
      : byEngine

    return [...bySearch].sort((left, right) => {
      if (sortMode === 'port') return left.config.port - right.config.port
      if (sortMode === 'uptime') return (right.startTime || 0) - (left.startTime || 0)
      return left.name.localeCompare(right.name)
    })
  }, [instances, statusScope, engineFilter, search, sortMode, defaultEngineId, engineNameFor])

  const selected = filteredInstances.find(instance => instance.id === selectedId) ?? filteredInstances[0]

  const recentDownloads = useMemo(() => {
    const priority: Record<DownloadProgress['status'], number> = {
      active: 0,
      error: 1,
      paused: 2,
      pausing: 2,
      queued: 3,
      completed: 4,
      cancelled: 5,
    }

    return [...downloadItems]
      .sort((left, right) => (priority[left.status] ?? 9) - (priority[right.status] ?? 9))
      .slice(0, 4)
  }, [downloadItems])

  const memoryPercent = sysMetrics?.system_memory_total_mb && sysMetrics.system_memory_used_mb != null
    ? ((sysMetrics.system_memory_used_mb) / sysMetrics.system_memory_total_mb) * 100
    : null
  const vramPercent = sysMetrics?.vram_total_mb && sysMetrics.vram_used_mb != null
    ? (sysMetrics.vram_used_mb / sysMetrics.vram_total_mb) * 100
    : null

  const resourceMeters = [
    {
      label: 'CPU',
      percent: sysMetrics?.system_cpu_percent,
      primary: labels.system,
      secondary: labels.system,
      tone: 'cpu' as const,
      icon: <Cpu className="h-4 w-4" />,
    },
    {
      label: 'GPU',
      percent: sysMetrics?.gpu_percent,
      primary: sysMetrics?.gpu_name || labels.noMetrics,
      secondary: sysMetrics?.gpu_name || sysMetrics?.gpu_vendor || 'N/A',
      tone: 'gpu' as const,
      icon: <Gauge className="h-4 w-4" />,
    },
    {
      label: labels.memory,
      percent: memoryPercent,
      primary: sysMetrics?.system_memory_total_mb && sysMetrics.system_memory_used_mb != null
        ? `${formatMb(sysMetrics.system_memory_used_mb)} / ${formatMb(sysMetrics.system_memory_total_mb)}`
        : '--',
      secondary: sysMetrics?.system_memory_total_mb ? labels.system : labels.noMetrics,
      tone: 'memory' as const,
      icon: <HardDrive className="h-4 w-4" />,
    },
    {
      label: labels.vram,
      percent: vramPercent,
      primary: sysMetrics?.vram_total_mb && sysMetrics.vram_used_mb != null
        ? `${formatMb(sysMetrics.vram_used_mb)} / ${formatMb(sysMetrics.vram_total_mb)}`
        : '--',
      secondary: sysMetrics?.gpu_name || sysMetrics?.gpu_vendor || labels.noMetrics,
      tone: 'vram' as const,
      icon: <Database className="h-4 w-4" />,
    },
  ]

  const cockpitActions = useMemo(() => {
    const actions: Array<{
      id: string
      title: string
      description: string
      tone: 'blue' | 'emerald' | 'amber' | 'red' | 'violet'
      icon: React.ReactNode
      action: () => void
    }> = []

    if (engines.length === 0) {
      actions.push({
        id: 'setup-engine',
        title: labels.setupEngineTitle,
        description: labels.setupEngineDesc,
        tone: 'red',
        icon: <Wrench className="h-4 w-4" />,
        action: () => setActiveTab('engine'),
      })
    }

    if (modelCount === 0) {
      actions.push({
        id: 'setup-model',
        title: labels.setupModelTitle,
        description: labels.setupModelDesc,
        tone: 'amber',
        icon: <Package className="h-4 w-4" />,
        action: () => setActiveTab('model-repo'),
      })
    }

    if (instances.length === 0) {
      actions.push({
        id: 'create-instance',
        title: labels.createInstanceTitle,
        description: labels.createInstanceDesc,
        tone: 'blue',
        icon: <Server className="h-4 w-4" />,
        action: () => setActiveTab('instances'),
      })
    }

    if (attentionCount > 0) {
      actions.push({
        id: 'inspect-health',
        title: labels.inspectHealthTitle,
        description: labels.inspectHealthDesc,
        tone: 'red',
        icon: <AlertTriangle className="h-4 w-4" />,
        action: () => setActiveTab('instances'),
      })
    }

    if (failedDownloadCount > 0) {
      actions.push({
        id: 'retry-download',
        title: labels.retryDownloadTitle,
        description: labels.retryDownloadDesc,
        tone: 'amber',
        icon: <Download className="h-4 w-4" />,
        action: () => setActiveTab('downloads'),
      })
    }

    if (activeDownloadCount > 0) {
      actions.push({
        id: 'monitor-transfer',
        title: labels.monitorTransferTitle,
        description: labels.monitorTransferDesc,
        tone: 'blue',
        icon: <Download className="h-4 w-4" />,
        action: () => setActiveTab('downloads'),
      })
    }

    if (!actions.length && runningCount === 0) {
      actions.push({
        id: 'idle-instances',
        title: labels.noRunning,
        description: labels.startFromList,
        tone: 'blue',
        icon: <Server className="h-4 w-4" />,
        action: () => setActiveTab('instances'),
      })
    }

    if (actions.length === 0) {
      actions.push({
        id: 'review-performance',
        title: labels.reviewPerfTitle,
        description: labels.reviewPerfDesc,
        tone: 'emerald',
        icon: <CheckCircle2 className="h-4 w-4" />,
        action: () => setActiveTab('perf'),
      })
    }

    return actions.slice(0, 3)
  }, [activeDownloadCount, attentionCount, engines.length, failedDownloadCount, instances.length, labels, modelCount, runningCount, setActiveTab])

  const createInstance = () => {
    updateInstanceListView({ createRequested: true })
    setActiveTab('instances')
  }

  const openConfig = (instanceId: string) => {
    select(instanceId)
    setActiveConfigInstanceId(instanceId)
    setActiveTab('config')
  }

  return (
    <div className="dashboard-home" data-guide="dashboard">
      <section className="dashboard-toolbar" data-testid="dashboard-header" data-guide="dashboard-overview">
        <div>
          <h2>{labels.workspace}</h2>
          <span className="console-status" data-state={attentionCount ? 'error' : runningCount ? 'running' : 'stopped'}>
            {labels.running} {runningCount} / {instances.length}
          </span>
          {attentionCount > 0 && <span className="text-ui-danger">{labels.attention} {attentionCount}</span>}
        </div>
        <div>
          <div className="dashboard-transfer">
            <span>{labels.transfer} <b>{formatRate(transferBytes)}</b></span>
            <span>{labels.queue} <b>{downloadQueue.length}</b></span>
            <button type="button" onClick={() => setActiveTab('bigscreen')}>{t.nav.bigScreen}<ArrowUpRight size={14} /></button>
          </div>
          <Button onClick={createInstance} variant="primary" icon={<Plus size={16} />}>{labels.create}</Button>
          <Button onClick={() => loadInitialData()} icon={<RefreshCw size={15} />}>{labels.refresh}</Button>
        </div>
      </section>
      <div className="dashboard-telemetry">
        <FleetPulse now={now} />
        <Surface as="section" className="dashboard-resources" data-testid="dashboard-resources">
          <h2>{labels.resources}</h2>
          <div className="dashboard-meters">{resourceMeters.map(meter => <ResourceMeter key={meter.label} {...meter} />)}</div>
        </Surface>
      </div>
      <div className="dashboard-workspace">
        <div className="dashboard-primary">
          <section className="dashboard-next" data-routine={cockpitActions.every(item => item.tone === 'blue' || item.tone === 'emerald') && instances.length > 0} data-testid="dashboard-actions" aria-label={labels.actionCenter}>
            {cockpitActions.map(action => <button key={action.id} type="button" data-tone={action.tone}
              title={action.description} onClick={action.action}>
              {action.icon}<strong>{action.title}</strong>
              {cockpitActions.length === 1 && <span>{action.description}</span>}
              <ArrowUpRight size={15} />
            </button>)}
          </section>
          <Surface as="section" className="min-w-0 overflow-hidden" data-testid="dashboard-instances">
            <div className="dashboard-filters">
              <header>
                <h2>{labels.instances} <small>{filteredInstances.length} / {instances.length}</small></h2>
                <div className="flex flex-wrap gap-1">
                  {(['all', 'running', 'stopped', 'error'] as const).map(scope => (
                    <button key={scope} type="button" className="console-filter" aria-pressed={statusScope === scope}
                      onClick={() => setStatusScope(scope)}>
                      {scope === 'running' ? labels.running : scope === 'stopped' ? labels.stopped : scope === 'error' ? t.instance.error : labels.all}
                      <span className="console-filter-count">{scope === 'running' ? runningCount : scope === 'stopped' ? stoppedCount : scope === 'error' ? erroredCount : instances.length}</span>
                    </button>
                  ))}
                </div>
                <span className="dashboard-counts">
                  {labels.autoStart} {autoStartCount}
                </span>
              </header>
              <div className="grid gap-2 sm:grid-cols-[minmax(0,1fr)_minmax(0,180px)_minmax(0,150px)]">
                  <TextInput
                    value={search}
                    onChange={event => setSearch(event.target.value)}
                    aria-label={labels.searchPlaceholder}
                    placeholder={labels.searchPlaceholder}
                    leadingIcon={<Search className="h-4 w-4" />}
                  />
                  <SelectInput aria-label={labels.allEngines} value={engineFilter} onChange={event => setEngineFilter(event.target.value)}>
                    <option value="all">{labels.allEngines}</option>
                    {engines.map(engine => (
                      <option key={engine.id} value={engine.id}>{engine.name}</option>
                    ))}
                  </SelectInput>
                  <SelectInput aria-label={labels.sortInstances} value={sortMode} onChange={event => setSortMode(event.target.value as SortMode)}>
                    <option value="name">{labels.sortName}</option>
                    <option value="port">{labels.sortPort}</option>
                    <option value="uptime">{labels.sortUptime}</option>
                  </SelectInput>
              </div>
            </div>

            {filteredInstances.length === 0 ? (
              <div className="px-5 py-12 text-center">
                <Server className="mx-auto h-10 w-10 text-ui-body" />
                <div className="mt-3 text-sm text-ui-muted">{instances.length === 0 ? t.instance.noInstances : !runningCount && statusScope === 'running' ? labels.noRunning : labels.noMatches}</div>
                {instances.length > 0 && (statusScope !== 'all' || search || engineFilter !== 'all') &&
                  <Button size="sm" className="mt-3" onClick={() => { setStatusScope('all'); setEngineFilter('all'); setSearch('') }}>{labels.all} ({instances.length})</Button>}
              </div>
            ) : (
              <div className="overflow-x-auto">
                <table className="dashboard-table">
                  <colgroup>
                    <col /><col className="endpoint-col" /><col className="rate-col" /><col className="state-col" /><col className="actions-col" />
                  </colgroup>
                  <thead className="bg-ui-inset">
                    <tr className="text-left text-xs text-ui-muted">
                      <th>{labels.name} / {labels.engine}</th>
                      <th>{labels.endpoint}</th>
                      <th className="text-right">{labels.rate}</th>
                      <th className="text-center">{labels.status}</th>
                      <th className="text-right">{labels.actions}</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-ui-line">
                    {filteredInstances.map(instance => {
                      const isRunning = instance.status === 'running'
                      const lifecyclePhase = instanceLifecycle[instance.id]
                      const isLifecycleBusy = Boolean(lifecyclePhase)
                      const engineName = engineNameFor(instance)

                      return (
                        <tr key={instance.id} aria-selected={instance.id === selected?.id}
                          onClick={event => { if (!(event.target as Element).closest('button')) select(instance.id) }}>
                          <td className="align-middle">
                            <div className="dashboard-identity">
                              <span aria-hidden="true" data-engine={instance.config.engine_kind}>
                                {instance.config.embedding || instance.config.reranking ? <Database size={17} /> : <Package size={18} />}
                              </span>
                              <div className="min-w-0">
                              <button type="button" className="dashboard-select" aria-pressed={instance.id === selected?.id}
                                title={instance.name} onClick={() => select(instance.id)}>{instance.name}</button>
                              <div className="truncate text-xs text-ui-muted" title={engineName}>{engineName}</div>
                              </div>
                            </div>
                          </td>
                          <td>
                            <InstanceEndpoint host={instance.config.host} port={instance.config.port} />
                            {isRunning && <span className="text-xs text-ui-muted">{formatUptime(instance.startTime)}</span>}
                          </td>
                          <td className="text-right">
                            <button type="button" className="dashboard-instance" title={instance.name + ' · ' + labels.openPerformance}
                              onClick={() => { monitor(instance.id); setActiveTab('perf') }}>
                              <span>{dashboardRate(instance, current[instance.id], now, labels.itemsRate, liveFor(live, instance, current[instance.id], now))}</span><Activity size={13} />
                            </button>
                          </td>
                          <td className="text-center">
                            <Badge tone={isLifecycleBusy ? 'blue' : statusTone(instance)}>
                              {lifecyclePhase === 'starting'
                                ? t.instance.starting
                                : lifecyclePhase === 'stopping'
                                  ? t.instance.stopping
                                  : isRunning ? t.instance.running : instance.status === 'stopped' ? t.instance.stopped : t.instance.error}
                            </Badge>
                            {isRunning && <div className="dashboard-health">
                              <span className={healthDotClass(instance)} />{healthText(instance)}
                            </div>}
                          </td>
                          <td>
                            <div className="dashboard-row-actions">
                              {isRunning ? (
                                <Button
                                  onClick={() => void stopInstance(instance.id).catch(() => {})}
                                  disabled={isLifecycleBusy}
                                  variant="danger"
                                  size="sm"
                                  className="h-8 whitespace-nowrap px-2"
                                  icon={isLifecycleBusy ? <LoaderCircle className="h-3.5 w-3.5 animate-spin" /> : <Square className="h-3.5 w-3.5" />}
                                >
                                  {lifecyclePhase === 'stopping' ? t.instance.stopping : t.instance.stop}
                                </Button>
                              ) : (
                                <Button
                                  onClick={() => void startInstance(instance.id).catch(() => {})}
                                  disabled={isLifecycleBusy}
                                  variant="primary"
                                  size="sm"
                                  className="h-8 whitespace-nowrap px-2"
                                  icon={isLifecycleBusy ? <LoaderCircle className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
                                >
                                  {lifecyclePhase === 'starting' ? t.instance.starting : t.instance.start}
                                </Button>
                              )}
                              <ActionIconButton
                                title={labels.open}
                                onClick={() => openBrowser(instance.id, instance.config.host, instance.config.port, Boolean(instance.config.ssl_key_file && instance.config.ssl_cert_file), instance.config.api_prefix)}
                                disabled={!isRunning}
                              >
                                <ArrowUpRight className="h-4 w-4" />
                              </ActionIconButton>
                              <ActionIconButton title={labels.config} onClick={() => openConfig(instance.id)}>
                                <Settings2 className="h-4 w-4" />
                              </ActionIconButton>
                            </div>
                          </td>
                        </tr>
                      )
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </Surface>

          {selected && <DashboardInspector instance={selected} now={now} engine={engineNameFor(selected)}
            health={healthText(selected)} uptime={formatUptime(selected.startTime)} openConfig={openConfig} />}
          <Surface as="aside" className="dashboard-operations">
            <SectionHeader title={labels.operations} />
            <InsetSurface className="grid grid-cols-3 gap-2 p-3 text-xs">
              <div className="flex flex-col items-center gap-1 text-center">
                <span className="text-ui-muted">{labels.healthy}</span>
                <span className="font-medium text-ui-positive">{healthyCount}</span>
              </div>
              <div className="flex flex-col items-center gap-1 text-center">
                <span className="text-ui-muted">{labels.attention}</span>
                <span className={attentionCount > 0 ? 'font-medium text-amber-600 dark:text-amber-300' : 'font-medium text-ui-body'}>{attentionCount}</span>
              </div>
              <div className="flex flex-col items-center gap-1 text-center">
                <span className="text-ui-muted">{labels.autoStart}</span>
                <span className="font-medium text-blue-600 dark:text-blue-300">{autoStartCount}</span>
              </div>
            </InsetSurface>

            <div className="dashboard-operation-buttons">
              <Button onClick={() => setActiveTab('downloads')} icon={<Download className="h-4 w-4" />}>{labels.openDownloads}</Button>
              <Button onClick={() => setActiveTab('perf')} icon={<Activity className="h-4 w-4" />}>{labels.openPerformance}</Button>
              <Button onClick={() => setActiveTab('logs')} icon={<BarChart3 className="h-4 w-4" />}>{labels.openLogs}</Button>
            </div>
          </Surface>

        </div>
        <div className="dashboard-secondary" data-testid="dashboard-secondary">
          <RecentActivity />
          <RouterOverview onOpen={() => setActiveTab('proxy')} />

        </div>
      </div>

      <div data-testid="dashboard-footer" className="grid items-stretch gap-4 lg:grid-cols-2 2xl:grid-cols-[minmax(0,1fr)_320px]">
        <Surface as="aside" className="flex min-w-0 flex-col gap-3 p-4">
          <div className="flex items-center justify-between gap-3">
            <SectionHeader title={labels.recentDownloads} />
            <Badge tone="blue">{formatRate(transferBytes)}</Badge>
          </div>
          <InsetSurface className="grid grid-cols-3 gap-2 p-3 text-center text-xs">
            <div>
              <div className="font-semibold text-blue-600 dark:text-blue-300">{activeDownloadCount}</div>
              <div className="mt-1 truncate text-ui-muted">{labels.activeDownloads}</div>
            </div>
            <div>
              <div className="font-semibold text-violet-600 dark:text-violet-300">{queuedDownloadCount}</div>
              <div className="mt-1 truncate text-ui-muted">{labels.queuedDownloads}</div>
            </div>
            <div>
              <div className="font-semibold text-ui-danger">{failedDownloadCount}</div>
              <div className="mt-1 truncate text-ui-muted">{labels.failedDownloads}</div>
            </div>
          </InsetSurface>
          {recentDownloads.length === 0 ? (
            <div className="grid flex-1 place-items-center rounded-md border border-ui-line bg-ui-inset px-3 py-4 text-center text-xs text-ui-muted">
              {labels.noDownloads}
            </div>
          ) : (
            <div className="grid flex-1 auto-rows-fr gap-2">
              {recentDownloads.map(task => {
                const progress = task.total > 0 ? Math.min(100, Math.max(0, (task.downloaded / task.total) * 100)) : 0
                return (
                  <div key={task.id} className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-3 rounded-md border border-ui-line bg-ui-inset px-3 py-2 text-xs">
                    <div className="min-w-0">
                      <div className="truncate text-ui-body" title={task.fileName}>{task.fileName}</div>
                      <div className="mt-1 h-1.5 overflow-hidden rounded-full bg-ui-line">
                        <div className="h-full rounded-full bg-blue-500" style={{ width: `${progress}%` }} />
                      </div>
                    </div>
                    <Badge tone={downloadTone(task.status)}>{task.status}</Badge>
                  </div>
                )
              })}
            </div>
          )}
        </Surface>
        <Surface as="aside" className="flex min-w-0 flex-col gap-3 p-4">
          <SectionHeader title={labels.inventory} />
          <div className="grid flex-1 auto-rows-fr grid-cols-2 gap-2">
            <MiniStat label={labels.instances} value={instances.length} />
            <MiniStat label={labels.models} value={modelCount} />
            <MiniStat label={labels.engines} value={engines.length} />
            <MiniStat label={labels.downloads} value={downloadItems.length} />
          </div>
        </Surface>
      </div>
    </div>
  )
}
