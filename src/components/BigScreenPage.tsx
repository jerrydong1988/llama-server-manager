import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { invokeApp as invoke } from '../lib/ipc'
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  Cpu,
  Database,
  Download,
  FastForward,
  Gauge,
  HardDrive,
  Server,
  Terminal,
  Zap,
} from 'lucide-react'
import { useI18n } from '../i18n'
import { getBigScreenLabels, getSpeculativeDecodingLabels } from '../i18n/pageLabels'
import { getInferenceLabels } from '../i18n/inferenceMonitoring'
import { useAppStore } from '../store'
import type {
  DownloadProgress,
  InferenceRequestSummary,
  Instance,
  MonitoringFrame,
  RunningInferenceTask,
  TelemetryOverview,
  TelemetrySessionSummary,
  TelemetrySessionAnalysis,
} from '../store/types'
import { Badge, joinClassNames } from './ui'
import { MiniSparkline, TrendChart } from './monitoring/MonitoringPrimitives'
import { formatBytes, formatBytesPerSecond, formatDuration, formatMs, formatRate, formatTime } from './monitoring/monitoringFormat'
import { DualThroughput, DualThroughputTrends, InferenceTasks, useMonitoringClock } from './monitoring/InferencePanels'
import { currentHost, measuredFrame } from './monitoring/readingModel'
import { WallOverview } from './monitoring/WallOverview'
import './monitoring/workspace.css'
import { fleetInferenceTrend } from './monitoring/inferenceThroughput'
import {
  buildActivityFeed,
  buildFleetThroughputSeries,
  buildRequestPressure,
  formatRequestPressureDetail,
  buildResourceSignals,
  buildServiceStatus,
  downsampleMonitoringPoints,
  type ActivityFeedItem,
  type SignalTone,
} from './monitoring/monitoringViewModel'
import {
  buildSpeculativeDecodingSummary,
  isSpeculativeDecodingConfigured,
  type SpeculativeDecodingSummary,
} from './monitoring/speculativeDecoding'

const emptyOverview: TelemetryOverview = {
  active_sessions: 0,
  sessions_24h: 0,
  avg_tokens_per_sec_24h: 0,
  peak_vram_mb_24h: 0,
  dropped_writes: 0,
  last_write_error: null,
  last_write_error_at: null,
  latest_samples: [],
}

const BIG_SCREEN_TELEMETRY_REFRESH_MS = 10000

export default function BigScreenPage() {
  const { lang } = useI18n()
  const labels = useMemo(() => getBigScreenLabels(lang), [lang])
  const speculativeLabels = useMemo(() => getSpeculativeDecodingLabels(lang), [lang])
  const instances = useAppStore(state => state.instances)
  const models = useAppStore(state => state.models)
  const engines = useAppStore(state => state.engines)
  const recentLogs = useAppStore(state => state.recentLogs)
  const sysMetrics = useAppStore(state => state.sysMetrics)
  const systemMetricsHistory = useAppStore(state => state.systemMetricsHistory)
  const downloadTasks = useAppStore(state => state.downloadTasks)
  const downloadQueue = useAppStore(state => state.downloadQueue)
  const monitoringFramesByInstance = useAppStore(state => state.monitoringFramesByInstance)
  const monitoringCurrentByInstance = useAppStore(state => state.monitoringCurrentByInstance)
  const runningTasksByInstance = useAppStore(state => state.runningTasksByInstance)
  const lastCompletedTaskByInstance = useAppStore(state => state.lastCompletedTaskByInstance)

  const [hasOverview, setHasOverview] = useState(false)
  const [overview, setOverview] = useState<TelemetryOverview>(emptyOverview)
  const [sessions, setSessions] = useState<TelemetrySessionSummary[]>([])
  const [requests, setRequests] = useState<InferenceRequestSummary[]>([])
  const [speculativeRequests, setSpeculativeRequests] = useState<InferenceRequestSummary[]>([])
  const [lastUpdatedAt, setLastUpdatedAt] = useState(Date.now())
  const [specAnalysis, setSpecAnalysis] = useState<TelemetrySessionAnalysis | null>(null)
  const [telemetryError, setTelemetryError] = useState<string | null>(null)
  const telemetryInFlightRef = useRef(false)

  const refreshTelemetry = useCallback(async () => {
    if (telemetryInFlightRef.current) return
    telemetryInFlightRef.current = true
    try {
      const [nextOverview, nextSessions] = await Promise.all([
        invoke<TelemetryOverview>('get_telemetry_overview'),
        invoke<TelemetrySessionSummary[]>('list_telemetry_sessions', { limit: 12 }),
      ])
      setOverview(nextOverview)
      setHasOverview(true)
      setSessions(nextSessions)

      const inferenceSessionId = nextSessions.find(session => session.workload === 'inference')?.id
      const speculativeRequestsPromise = inferenceSessionId
        ? invoke<InferenceRequestSummary[]>('list_inference_requests', { sessionId: inferenceSessionId, limit: 32 })
        : Promise.resolve([])
      const recentRequestsPromise = speculativeRequestsPromise.then(items => items.slice(0, 8))
      const [nextRequests, nextSpeculativeRequests, nextAnalysis] = await Promise.all([
        recentRequestsPromise,
        speculativeRequestsPromise,
        inferenceSessionId ? invoke<TelemetrySessionAnalysis>('get_telemetry_session_analysis', {sessionId: inferenceSessionId}) : Promise.resolve(null),
      ])
      setSpecAnalysis(nextAnalysis)
      setRequests(nextRequests)
      setSpeculativeRequests(nextSpeculativeRequests)
      setTelemetryError(null)
      setLastUpdatedAt(Date.now())
    } catch (error) {
      setTelemetryError(error instanceof Error ? error.message : String(error))
    } finally {
      telemetryInFlightRef.current = false
    }
  }, [])

  useEffect(() => {
    void refreshTelemetry()
    const timer = window.setInterval(() => void refreshTelemetry(), BIG_SCREEN_TELEMETRY_REFRESH_MS)
    return () => window.clearInterval(timer)
  }, [refreshTelemetry])

  const allDownloads = useMemo(() => Object.values(downloadTasks), [downloadTasks])
  const runningInstances = useMemo(() => instances.filter(instance => instance.status === 'running'), [instances])
  const stoppedCount = instances.filter(instance => instance.status === 'stopped').length
  const errorCount = instances.filter(instance => instance.status === 'error').length
  const runningInstanceIds = useMemo(
    () => runningInstances.map(instance => instance.id),
    [runningInstances],
  )
  const trendEnd = useMonitoringClock()
  const trendStart = trendEnd - 5 * 60 * 1000
  const inferenceIds = runningInstances.filter(instance =>
    (monitoringCurrentByInstance[instance.id]?.workload || (instance.config.embedding || instance.config.reranking ? 'embedding' : 'inference')) === 'inference',
  ).map(instance => instance.id)
  const hasInference = inferenceIds.length > 0 || runningInstances.length === 0
  const dualFrames = inferenceIds.map(id => monitoringCurrentByInstance[id])
  const prefillTrend = fleetInferenceTrend(monitoringFramesByInstance, inferenceIds, 'prefill', trendStart)
  const decodeTrend = fleetInferenceTrend(monitoringFramesByInstance, inferenceIds, 'decode', trendStart)
  const fleetThroughput = useMemo(
    () => buildFleetThroughputSeries(
      monitoringFramesByInstance,
      monitoringCurrentByInstance,
      runningInstanceIds,
      trendStart,
      'items',
      trendEnd,
    ),
    [monitoringCurrentByInstance, monitoringFramesByInstance, runningInstanceIds, trendStart, trendEnd],
  )
  const trendPoints = downsampleMonitoringPoints(
    fleetThroughput.points.filter(point => point.ts >= trendStart),
    240,
  )
  const trendValues = trendPoints
    .map(point => point.value)
    .filter((value): value is number => value != null && Number.isFinite(value))
  const currentTps = fleetThroughput.current
  const vectorActivityDetail = fleetThroughput.vectorItemsPerSecond > 0
    ? `${labels.vectorActivity} ${formatRate(fleetThroughput.vectorItemsPerSecond, labels.itemsPerSecondShort)}`
    : ''
  const currentThroughputDetail = fleetThroughput.mode === 'mixed'
    ? [labels.mixedWorkloads, vectorActivityDetail].filter(Boolean).join(' · ')
    : fleetThroughput.mode === 'vector'
      ? vectorActivityDetail || labels.idleVectorThroughput
      : runningInstanceIds.some(instanceId => monitoringCurrentByInstance[instanceId]?.source === 'task')
        ? labels.fromLiveTasks
        : runningInstanceIds.some(instanceId => monitoringCurrentByInstance[instanceId]?.source === 'llama')
          ? labels.fromLlamaMetrics
          : labels.idleThroughput
  const peakTps = Math.max(...trendValues, currentTps ?? 0, 0)
  const avgTps = averageThroughput(trendValues)
  const currentFrames = useMemo(
    () => runningInstanceIds
      .map(instanceId => measuredFrame(monitoringCurrentByInstance[instanceId], trendEnd))
      .filter((frame): frame is MonitoringFrame => Boolean(frame)),
    [monitoringCurrentByInstance, runningInstanceIds, trendEnd],
  )
  const inferenceFrames = currentFrames.filter(frame => frame.workload === 'inference')
  const pressureFrames = inferenceFrames.length > 0 ? inferenceFrames : currentFrames
  const allReporting = currentFrames.length === runningInstanceIds.length && currentFrames.length > 0
  const pressure = buildRequestPressure(
    pressureFrames.reduce((total, frame) => total + frame.activeRequests, 0),
    pressureFrames.reduce((total, frame) => total + frame.queuedRequests, 0),
    inferenceFrames.length > 0 && inferenceFrames.every(frame => frame.slotCapacity != null)
      ? inferenceFrames.reduce((total, frame) => total + (frame.slotCapacity || 0), 0)
      : null,
  )
  const activeRequestCount = allReporting ? currentFrames.reduce((total, frame) => total + frame.activeRequests, 0) : '—'
  const latestMonitoringTs = Math.max(0, ...currentFrames.map(frame => frame.ts))
  const latestSystemMetricsTs = systemMetricsHistory[systemMetricsHistory.length - 1]?.ts || 0

  useEffect(() => {
    const latestRealtimeTs = Math.max(latestMonitoringTs, latestSystemMetricsTs)
    if (latestRealtimeTs > 0) setLastUpdatedAt(latestRealtimeTs)
  }, [latestMonitoringTs, latestSystemMetricsTs])

  const flatLogs = useMemo(
    () => {
      const instanceNames = new Map(instances.map(instance => [instance.id, instance.name]))
      return recentLogs
        .filter(entry => !entry.replayed)
        .reverse()
        .map(entry => ({
          ...entry,
          instanceName: instanceNames.get(entry.instanceId) || entry.instanceId,
        }))
    },
    [instances, recentLogs],
  )

  const serviceStatus = useMemo(
    () => buildServiceStatus({
      instances,
      downloads: allDownloads,
      logs: flatLogs,
      now: trendEnd,
      telemetryError,
      droppedWrites: overview.dropped_writes,
      lastWriteError: overview.last_write_error,
    }),
    [instances, allDownloads, flatLogs, trendEnd, telemetryError, overview.dropped_writes, overview.last_write_error],
  )

  const activeRequestTasks = useMemo(
    () => runningInstances
      .flatMap(instance => {
        const tasks = runningTasksByInstance[instance.id] || []
        const frame = monitoringCurrentByInstance[instance.id]
        const workload = frame?.workload
          || (instance.config.reranking ? 'reranker' : instance.config.embedding ? 'embedding' : 'inference')
        return tasks.filter(task => !task.completed).map(task => ({
          ...task,
          instanceName: instance.name,
          workload,
        }))
      })
      .sort((left, right) => right.updated_at_ms - left.updated_at_ms)
      .slice(0, 4),
    [monitoringCurrentByInstance, runningInstances, runningTasksByInstance],
  )
  const activeInferenceTasks = useMemo(
    () => runningInstances.flatMap(instance => {
      const workload = monitoringCurrentByInstance[instance.id]?.workload
        || (instance.config.reranking ? 'reranker' : instance.config.embedding ? 'embedding' : 'inference')
      return workload === 'inference'
        ? (runningTasksByInstance[instance.id] || []).filter(task => !task.completed)
        : []
    }),
    [monitoringCurrentByInstance, runningInstances, runningTasksByInstance],
  )
  const lastCompletedInferenceTasks = useMemo(
    () => runningInstances.flatMap(instance => {
      const workload = monitoringCurrentByInstance[instance.id]?.workload
        || (instance.config.reranking ? 'reranker' : instance.config.embedding ? 'embedding' : 'inference')
      const task = lastCompletedTaskByInstance[instance.id]
      const sessionId = monitoringCurrentByInstance[instance.id]?.sessionId
        || sessions.find(session => session.instance_id === instance.id && !session.stopped_at)?.id
        || null
      return workload === 'inference' && task ? [{ ...task, session_id: sessionId }] : []
    }),
    [lastCompletedTaskByInstance, monitoringCurrentByInstance, runningInstances, sessions],
  )
  const speculativeSummary = buildSpeculativeDecodingSummary({
    configured: runningInstances.some(instance => (
      !instance.config.embedding
      && !instance.config.reranking
      && isSpeculativeDecodingConfigured(instance.config)
    )),
    analysis: specAnalysis?.speculative_analysis,
    requests: speculativeRequests,
    activeTasks: activeInferenceTasks,
    lastCompletedTasks: lastCompletedInferenceTasks,
  })

  const downloadStats = useMemo(() => {
    const active = allDownloads.filter(task => task.status === 'active')
    const failed = allDownloads.filter(task => task.status === 'error')
    const completed = allDownloads.filter(task => task.status === 'completed')
    const queuedTasks = allDownloads.filter(task => task.status === 'queued').length
    const queueFilesWithoutTask = downloadQueue.reduce((sum, entry) => (
      sum + entry.files.filter(file => !file.task_id || !downloadTasks[file.task_id]).length
    ), 0)
    return {
      active: active.length,
      failed: failed.length,
      completed: completed.length,
      queued: queuedTasks + queueFilesWithoutTask,
      speed: active.reduce((sum, task) => sum + (task.speed || 0), 0),
    }
  }, [allDownloads, downloadQueue, downloadTasks])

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
    return [...allDownloads]
      .sort((left, right) => (priority[left.status] ?? 9) - (priority[right.status] ?? 9))
      .slice(0, 3)
  }, [allDownloads])

  const sysSnapshot = currentHost(sysMetrics, systemMetricsHistory, trendEnd)
  const resourceSignals = useMemo(
    () => buildResourceSignals({
      system: sysSnapshot,
      history: systemMetricsHistory,
      labels,
    }),
    [sysSnapshot, systemMetricsHistory, labels],
  )

  const activityFeed = useMemo(
    () => buildActivityFeed({
      requests,
      activeTasks: activeRequestTasks,
      downloads: recentDownloads,
      logs: flatLogs.slice(0, 8),
      labels: {
        request: labels.request,
        download: labels.download,
        log: labels.log,
        active: labels.active,
        failed: labels.failed,
        completed: labels.completed,
      },
      limit: 8,
    }),
    [requests, activeRequestTasks, recentDownloads, flatLogs, labels],
  )

  const modelCount = models.filter(model => !model.is_shard && model.file_type === 'model').length
  const healthLabels = getInferenceLabels(lang)
  const healthy = runningInstances.filter(instance => instance.healthCheck === 'ok').length
  const failed = errorCount > 0 || runningInstances.some(instance => instance.healthCheck === 'fail')
  const statusLabel = failed ? labels.abnormal : !runningInstances.length ? healthLabels.noInstances
    : healthy < runningInstances.length ? healthLabels.pending : labels.normal
  const statusTone: SignalTone = failed ? 'red' : !runningInstances.length ? 'slate' : healthy < runningInstances.length ? 'amber' : 'emerald'
  const telemetryIssue = telemetryError || overview.last_write_error || (overview.dropped_writes > 0 ? healthLabels.telemetryIssue : null)

  return (
    <WallOverview instances={instances} frames={monitoringCurrentByInstance} system={sysMetrics} history={systemMetricsHistory}
      now={trendEnd} inferenceIds={inferenceIds} decode={decodeTrend} prefill={prefillTrend} fleet={fleetThroughput}
      issue={!!telemetryIssue} overview={hasOverview && !telemetryError ? overview : null}>
      <div className="space-y-3 pt-3">
      <section className="grid gap-3 md:grid-cols-2 xl:grid-cols-5">
        <WallKpi label={labels.serviceStatus} value={statusLabel} detail={`${healthLabels.healthChecks} · ${healthy}/${runningInstances.length}`} tone={statusTone} icon={failed ? <AlertTriangle className="h-8 w-8" /> : <Server className="h-8 w-8" />} />
        <WallKpi label={labels.runningInstances} value={`${runningInstances.length} / ${instances.length}`} detail={`${labels.stopped} ${stoppedCount}`} tone="blue" icon={<Server className="h-8 w-8" />} />
        {hasInference ? <div className="rounded-2xl border border-ui-line bg-ui-surface p-4"><DualThroughput frames={dualFrames} lang={lang} compact wall /></div>
          : <WallKpi label={labels.currentThroughput} value={formatRate(currentTps, fleetThroughput.unit)} detail={`${currentThroughputDetail} · ${labels.peak} ${formatRate(peakTps, fleetThroughput.unit)}`} tone="cyan" icon={<Gauge className="h-8 w-8" />} />}
        <WallKpi label={labels.requestPressure} value={!allReporting || pressure.percent == null ? '--' : `${pressure.percent}%`} detail={allReporting ? formatRequestPressureDetail(pressure, labels) : healthLabels.unknown} tone={pressure.level === 'high' ? 'amber' : pressure.level === 'medium' ? 'cyan' : pressure.level === 'unknown' ? 'blue' : 'emerald'} icon={<Zap className="h-8 w-8" />} />
        <WallKpi label={labels.alerts} value={serviceStatus.alertCount} detail={`${labels.error} ${errorCount} · ${labels.failed} ${downloadStats.failed}`} tone={serviceStatus.alertCount > 0 ? 'red' : 'emerald'} icon={<AlertTriangle className="h-8 w-8" />} />
      </section>

      <section className="grid gap-3 xl:grid-cols-[minmax(0,1.08fr)_minmax(420px,0.92fr)]">
        <WallPanel title={labels.realtimeThroughput} icon={<Activity className="h-5 w-5" />} action={<Badge tone="blue">{labels.range5m}</Badge>}>
          {hasInference ? <DualThroughputTrends prefill={prefillTrend} decode={decodeTrend} start={trendStart} end={trendEnd} lang={lang} wall /> : <div className="grid gap-4 lg:grid-cols-[190px_minmax(0,1fr)]">
            <div className="space-y-4">
              <div>
                <div className="text-xs text-ui-muted">{labels.currentThroughput}</div>
                <div className="mt-2 text-5xl font-semibold text-blue-700 dark:text-blue-300">{formatRate(currentTps, fleetThroughput.unit).replace(` ${fleetThroughput.unit}`, '')}</div>
                <div className="mt-1 text-sm text-blue-600 dark:text-blue-200">{fleetThroughput.unit}</div>
                <div className="mt-1 truncate text-xs text-ui-muted" title={currentThroughputDetail}>{currentThroughputDetail}</div>
              </div>
              <div className="grid gap-2">
                <MiniWallStat label={labels.peak} value={formatRate(peakTps, fleetThroughput.unit)} />
                <MiniWallStat label={labels.avg5m} value={formatRate(avgTps, fleetThroughput.unit)} />
              </div>
            </div>
            <TrendChart points={trendPoints} rangeStart={trendStart} rangeEnd={trendEnd} emptyText={labels.noSamples} unit={fleetThroughput.unit} className="border-ui-line bg-ui-surface" />
          </div>}
          <div className="mt-4 rounded-lg border border-ui-line bg-ui-surface p-3">
            <div className="mb-2 flex items-center justify-between gap-3">
              <div className="text-sm font-semibold text-ui-ink">{labels.activeRequests}</div>
              <Badge tone={typeof activeRequestCount === 'number' && activeRequestCount > 0 ? 'emerald' : 'slate'}>{activeRequestCount}</Badge>
            </div>
            {hasInference ? <InferenceTasks entries={inferenceIds.map(id => ({ frame: monitoringCurrentByInstance[id], name: instances.find(instance => instance.id === id)?.name }))} lang={lang} /> : null}
            {!hasInference && activeRequestTasks.length === 0 ? (
              <EmptyDark text={labels.noActiveRequests} />
            ) : (
              <div className="space-y-2">
                {activeRequestTasks.filter(task => task.workload !== 'inference').map(task => (
                  <ActiveWallRequest key={`${task.instanceName}-${task.task_id}`} task={task} />
                ))}
              </div>
            )}
          </div>
          {speculativeSummary.configured || speculativeSummary.hasData ? (
            <WallSpeculativeSummary
              summary={speculativeSummary}
              labels={speculativeLabels}
            />
          ) : null}
        </WallPanel>

        <WallPanel title={labels.resourcePressure} icon={<Cpu className="h-5 w-5" />} action={<Badge tone="blue">{labels.range5m}</Badge>}>
          <div className="space-y-3">
            {resourceSignals.map(signal => (
              <ResourcePressureRow
                key={signal.id}
                label={signal.label}
                value={signal.value}
                detail={signal.detail}
                tone={signal.tone}
                sparkline={signal.sparkline}
                icon={signal.id === 'cpu' ? <Cpu className="h-5 w-5" /> : signal.id === 'gpu' ? <Gauge className="h-5 w-5" /> : signal.id === 'memory' ? <Database className="h-5 w-5" /> : <HardDrive className="h-5 w-5" />}
              />
            ))}
          </div>
        </WallPanel>
      </section>

      <section className="grid gap-3 xl:grid-cols-3">
        <WallPanel
          title={labels.instanceStatus}
          icon={<Server className="h-5 w-5" />}
          action={<div className="flex gap-3 text-sm"><span className="text-emerald-700 dark:text-emerald-300">{labels.running} {runningInstances.length}</span><span className="text-ui-muted">{labels.stopped} {stoppedCount}</span><span className="text-red-700 dark:text-red-300">{labels.error} {errorCount}</span></div>}
        >
          <div className="space-y-2">
            {instances.length === 0 ? (
              <EmptyDark text={labels.noInstances} />
            ) : instances.slice(0, 5).map(instance => (
              <InstanceWallRow key={instance.id} instance={instance} labels={labels} lang={lang} sessions={sessions} currentFrame={monitoringCurrentByInstance[instance.id]} />
            ))}
          </div>
        </WallPanel>

        <WallPanel
          title={labels.downloadQueue}
          icon={<Download className="h-5 w-5" />}
          action={<div className="flex gap-3 text-sm"><span className="text-blue-700 dark:text-blue-300">{labels.active} {downloadStats.active}</span><span className="text-amber-700 dark:text-amber-300">{labels.queued} {downloadStats.queued}</span><span className="text-red-700 dark:text-red-300">{labels.failed} {downloadStats.failed}</span></div>}
        >
          <div className="space-y-3">
            <div className="rounded-lg border border-ui-line bg-ui-surface p-3">
              <div className="text-xs text-ui-muted">{labels.totalSpeed}</div>
              <div className="mt-1 text-2xl font-semibold text-blue-700 dark:text-blue-300">{formatBytesPerSecond(downloadStats.speed)}</div>
            </div>
            {recentDownloads.length === 0 ? (
              <EmptyDark text={labels.noDownloads} />
            ) : recentDownloads.map(task => (
              <DownloadWallRow key={task.id} task={task} labels={labels} />
            ))}
          </div>
        </WallPanel>

        <WallPanel title={labels.activityFeed} icon={<Terminal className="h-5 w-5" />} action={<Badge tone="slate">{labels.all}</Badge>}>
          {activityFeed.length === 0 ? (
            <EmptyDark text={labels.noActivity} />
          ) : (
            <div className="space-y-1">
              {activityFeed.map(item => (
                <ActivityWallRow key={item.id} item={item} />
              ))}
            </div>
          )}
        </WallPanel>
      </section>

      <footer className="grid gap-3 rounded-lg border border-ui-line bg-ui-surface px-4 py-3 text-xs text-ui-muted md:grid-cols-[minmax(0,1fr)_auto]">
        <div className="flex min-w-0 flex-wrap gap-5">
          <span>{labels.models}: {modelCount}</span>
          <span>{labels.engines}: {engines.length}</span>
          <span>{labels.sessions24h}: {overview.sessions_24h}</span>
          <span>{labels.lastUpdated}: {formatTime(lastUpdatedAt)}</span>
        </div>
        <div className={!telemetryIssue ? 'text-emerald-700 dark:text-emerald-300' : 'text-amber-700 dark:text-amber-300'}>
          {telemetryIssue || labels.dataLinkNormal}
        </div>
      </footer>
      </div>
    </WallOverview>
  )
}

function WallPanel({ title, icon, action, children }: { title: string; icon: ReactNode; action?: ReactNode; children: ReactNode }) {
  return (
    <section className="min-w-0 overflow-hidden rounded-lg border border-ui-line bg-ui-surface text-ui-ink shadow-[0_18px_54px_rgba(15,23,42,0.08)] dark:shadow-[0_18px_54px_rgba(2,6,23,0.32)]">
      <div className="flex h-12 items-center justify-between gap-3 border-b border-ui-line px-4">
        <div className="flex min-w-0 items-center gap-2">
          <span className="text-blue-700 dark:text-blue-300">{icon}</span>
          <h3 className="truncate text-base font-semibold">{title}</h3>
        </div>
        {action ? <div className="shrink-0">{action}</div> : null}
      </div>
      <div className="p-4">{children}</div>
    </section>
  )
}

function WallKpi({ label, value, detail, tone, icon }: { label: string; value: ReactNode; detail: string; tone: SignalTone; icon: ReactNode }) {
  const toneClass = wallTone(tone)
  return (
    <div className="min-w-0 rounded-lg border border-ui-line bg-ui-surface px-5 py-4 shadow-[0_12px_42px_rgba(15,23,42,0.08)] dark:shadow-[0_12px_42px_rgba(2,6,23,0.22)]">
      <div className="flex min-w-0 items-center gap-4">
        <div className={joinClassNames('flex h-14 w-14 shrink-0 items-center justify-center rounded-lg border', toneClass.box)}>
          {icon}
        </div>
        <div className="min-w-0">
          <div className="truncate text-sm text-ui-muted">{label}</div>
          <div className={joinClassNames('mt-1 truncate text-3xl font-semibold', toneClass.text)} title={String(value)}>{value}</div>
          <div className="mt-1 truncate text-xs text-ui-muted" title={detail}>{detail}</div>
        </div>
      </div>
    </div>
  )
}

function ResourcePressureRow({ label, value, detail, tone, sparkline, icon }: { label: string; value: number | null; detail: string; tone: SignalTone; sparkline: Array<number | null>; icon: ReactNode }) {
  const available = value != null && Number.isFinite(value)
  const safe = Math.max(0, Math.min(100, Math.round(available ? value : 0)))
  const toneClass = wallTone(tone)
  return (
    <div className="grid min-w-0 grid-cols-[40px_minmax(0,1fr)_64px] items-center gap-3 rounded-lg border border-ui-line bg-ui-inset px-4 py-3 2xl:grid-cols-[48px_minmax(160px,0.8fr)_78px_minmax(80px,1fr)_110px]">
      <div className={joinClassNames('flex h-10 w-10 items-center justify-center rounded-lg border', toneClass.box)}>{icon}</div>
      <div className="min-w-0">
        <div className="truncate text-base font-semibold text-ui-ink">{label}</div>
        <div className="break-words text-xs leading-4 text-ui-muted" title={detail}>{detail}</div>
      </div>
      <div className="text-3xl font-semibold text-ui-ink">{available ? `${safe}%` : '--'}</div>
      <div className="hidden h-2 overflow-hidden rounded-full bg-ui-line 2xl:block">
        <div className={joinClassNames('h-full rounded-full', toneClass.bar)} style={{ width: `${safe}%` }} />
      </div>
      <div className="hidden 2xl:block">
        <MiniSparkline values={sparkline} tone={tone} />
      </div>
    </div>
  )
}

function ActiveWallRequest({ task }: { task: RunningInferenceTask & { instanceName: string; workload: MonitoringFrame['workload'] } }) {
  const total = Math.max(task.total_tokens || 8192, task.n_decoded || 1)
  const progress = Math.max(4, Math.min(100, ((task.n_decoded || 0) / total) * 100))
  const isVector = task.workload !== 'inference'
  return (
    <div className="grid min-w-0 grid-cols-[72px_minmax(0,1fr)_110px_82px] items-center gap-3 text-sm">
      <span className="text-emerald-700 dark:text-emerald-300">#{task.task_id}</span>
      <div className="min-w-0">
        <div className="truncate text-ui-body" title={task.instanceName}>{task.instanceName}</div>
        <div className="mt-1 h-1.5 overflow-hidden rounded-full bg-ui-line">
          <div className="h-full rounded-full bg-blue-400" style={{ width: `${isVector ? 100 : progress}%` }} />
        </div>
      </div>
      <span className="text-blue-700 dark:text-blue-200">{isVector ? task.workload : formatRate(task.tg_3s ?? task.tg)}</span>
      <span className="text-ui-muted">{formatDuration((Date.now() - task.started_at_ms) / 1000)}</span>
    </div>
  )
}

function WallSpeculativeSummary({
  summary,
  labels,
}: {
  summary: SpeculativeDecodingSummary
  labels: ReturnType<typeof getSpeculativeDecodingLabels>
}) {
  const sourceLabel = summary.source === 'live'
    ? labels.liveSource
    : summary.source === 'mixed'
      ? labels.mixedSource
      : summary.source === 'history'
        ? labels.recentSessionSource
        : labels.configured
  return (
    <div data-wall-speculative-analysis className="mt-4 border-t border-ui-line pt-4">
      <div className="mb-3 flex min-w-0 items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-2 text-sm font-semibold text-ui-ink">
          <FastForward className="h-4 w-4 shrink-0 text-ui-accent" />
          <span className="truncate">{labels.title}</span>
        </div>
        <Badge tone={summary.hasData ? 'violet' : 'slate'}>{sourceLabel}</Badge>
      </div>
      {summary.hasData ? (
        <div className="grid min-w-0 gap-4 sm:grid-cols-2 xl:grid-cols-[150px_repeat(3,minmax(0,1fr))] xl:items-end">
          <div className="min-w-0 xl:border-r xl:border-ui-line xl:pr-4">
            <div className="text-xs text-ui-muted">{labels.acceptanceRate}</div>
            <div className="mt-1 text-3xl font-semibold text-ui-ink">{formatPercent(summary.acceptanceRate)}</div>
            <div className="mt-2 h-1.5 overflow-hidden rounded-full bg-ui-line">
              <div className="h-full rounded-full bg-ui-accent" style={{ width: `${Math.round((summary.acceptanceRate || 0) * 100)}%` }} />
            </div>
          </div>
          <WallInlineStat label={labels.acceptedTokens} value={summary.acceptedTokens.toLocaleString()} />
          <WallInlineStat label={labels.observedRequests} value={summary.requestCount.toLocaleString()} />
          <WallInlineStat label={labels.avgDraftTime} value={formatMs(summary.avgGenerationTimeMs)} />
        </div>
      ) : (
        <div className="py-2 text-xs text-ui-muted">{labels.waiting}</div>
      )}
    </div>
  )
}

function WallInlineStat({ label, value }: { label: string; value: string }) {
  return (
    <div className="min-w-0">
      <div className="truncate text-xs text-ui-muted" title={label}>{label}</div>
      <div className="mt-1 truncate text-lg font-semibold text-ui-ink" title={value}>{value}</div>
    </div>
  )
}

function InstanceWallRow({
  lang,
  instance,
  labels,
  sessions,
  currentFrame,
}: {
  lang: string
  instance: Instance
  labels: ReturnType<typeof getBigScreenLabels>
  sessions: TelemetrySessionSummary[]
  currentFrame?: MonitoringFrame
}) {
  const isRunning = instance.status === 'running'
  const latestSession = sessions.find(session => session.instance_id === instance.id)
  const tone = instance.status === 'error' ? 'red' : isRunning ? 'emerald' : 'slate'
  return (
    <div className="grid min-w-0 grid-cols-[84px_minmax(0,1fr)_112px] items-center gap-3 rounded-lg border border-ui-line bg-ui-inset px-3 py-2">
      <Badge tone={tone}>{isRunning ? labels.running : instance.status === 'error' ? labels.error : labels.stopped}</Badge>
      <div className="min-w-0">
        <div className="truncate text-sm font-semibold text-ui-ink" title={instance.name}>{instance.name}</div>
        <div className="truncate font-mono text-xs text-ui-muted">{instance.config.host}:{instance.config.port}</div>
      </div>
      <div className="text-right text-sm text-blue-700 dark:text-blue-200">
        {isRunning && (currentFrame?.workload || (instance.config.embedding || instance.config.reranking ? 'embedding' : 'inference')) === 'inference'
          ? <DualThroughput frames={[currentFrame]} lang={lang} compact />
          : isRunning && currentFrame
          ? formatRate(currentFrame.throughput, currentFrame.throughputUnit)
          : latestSession?.workload === 'inference'
            ? <div>{formatRate(latestSession.avg_tokens_per_sec)}<div className="text-xs text-ui-body">{getInferenceLabels(lang).sessionDecodeAverage}</div></div>
            : '--'}
      </div>
    </div>
  )
}

function DownloadWallRow({ task, labels }: { task: DownloadProgress; labels: ReturnType<typeof getBigScreenLabels> }) {
  const progress = task.total > 0 ? Math.max(0, Math.min(100, (task.downloaded / task.total) * 100)) : 0
  return (
    <div className="rounded-lg border border-ui-line bg-ui-inset px-3 py-2">
      <div className="flex min-w-0 items-center justify-between gap-3">
        <div className="min-w-0 truncate text-sm font-semibold text-ui-ink" title={task.fileName}>{task.fileName}</div>
        <Badge tone={downloadTone(task.status)}>{downloadStatusText(task.status, labels)}</Badge>
      </div>
      <div className="mt-2 grid grid-cols-[minmax(0,1fr)_54px] items-center gap-3">
        <div className="h-2 overflow-hidden rounded-full bg-ui-line">
          <div className="h-full rounded-full bg-blue-400" style={{ width: `${progress}%` }} />
        </div>
        <span className="text-right text-xs text-ui-muted">{Math.round(progress)}%</span>
      </div>
      <div className="mt-1 flex justify-between gap-3 text-xs text-ui-muted">
        <span>{formatBytes(task.downloaded)} / {formatBytes(task.total)}</span>
        <span>{formatBytesPerSecond(task.speed)}</span>
      </div>
    </div>
  )
}

function ActivityWallRow({ item }: { item: ActivityFeedItem }) {
  const tone = item.severity === 'critical' ? 'red' : item.severity === 'warning' ? 'amber' : item.severity === 'success' ? 'emerald' : 'blue'
  return (
    <div className="grid min-w-0 grid-cols-[58px_70px_minmax(0,1fr)] items-center gap-3 border-b border-ui-line px-1 py-2 last:border-b-0">
      <span className="text-xs text-ui-muted">{formatTime(item.ts).slice(0, 5)}</span>
      <Badge tone={tone}>{item.label}</Badge>
      <div className="min-w-0">
        <div className="truncate text-sm text-ui-body" title={item.title}>{item.title}</div>
        <div className="truncate text-xs text-ui-muted" title={item.detail}>{item.detail}</div>
      </div>
    </div>
  )
}

function MiniWallStat({ label, value }: { label: string; value: string }) {
  return (
    <div className="rounded-lg border border-ui-line bg-ui-inset p-3">
      <div className="text-xs text-ui-muted">{label}</div>
      <div className="mt-1 text-lg font-semibold text-ui-ink">{value}</div>
    </div>
  )
}

function EmptyDark({ text }: { text: string }) {
  return (
    <div className="flex min-h-[88px] items-center justify-center rounded-lg border border-dashed border-ui-line bg-ui-inset px-4 text-center text-sm text-ui-muted">
      <CheckCircle2 className="mr-2 h-4 w-4 text-ui-muted" />
      {text}
    </div>
  )
}

function downloadTone(status: DownloadProgress['status']) {
  if (status === 'active') return 'blue'
  if (status === 'completed') return 'emerald'
  if (status === 'error') return 'red'
  if (status === 'paused' || status === 'pausing') return 'amber'
  if (status === 'queued') return 'violet'
  return 'slate'
}

function downloadStatusText(status: DownloadProgress['status'], labels: ReturnType<typeof getBigScreenLabels>) {
  if (status === 'active') return labels.active
  if (status === 'completed') return labels.completed
  if (status === 'error') return labels.failed
  if (status === 'paused' || status === 'pausing') return labels.paused
  if (status === 'queued') return labels.queued
  return labels.cancelled
}

function wallTone(tone: SignalTone) {
  const map: Record<SignalTone, { text: string; box: string; bar: string }> = {
    blue: { text: 'text-blue-700 dark:text-blue-300', box: 'border-blue-200 bg-blue-50 text-blue-700 dark:border-blue-300/25 dark:bg-blue-400/10 dark:text-blue-200', bar: 'bg-blue-500 dark:bg-blue-400' },
    emerald: { text: 'text-emerald-700 dark:text-emerald-300', box: 'border-emerald-200 bg-emerald-50 text-emerald-700 dark:border-emerald-300/25 dark:bg-emerald-400/10 dark:text-emerald-200', bar: 'bg-emerald-500 dark:bg-emerald-400' },
    amber: { text: 'text-amber-700 dark:text-amber-300', box: 'border-amber-200 bg-amber-50 text-amber-700 dark:border-amber-300/25 dark:bg-amber-400/10 dark:text-amber-200', bar: 'bg-amber-500 dark:bg-amber-400' },
    red: { text: 'text-red-700 dark:text-red-300', box: 'border-red-200 bg-red-50 text-red-700 dark:border-red-300/25 dark:bg-red-400/10 dark:text-red-200', bar: 'bg-red-500 dark:bg-red-400' },
    violet: { text: 'text-violet-700 dark:text-violet-300', box: 'border-violet-200 bg-violet-50 text-violet-700 dark:border-violet-300/25 dark:bg-violet-400/10 dark:text-violet-200', bar: 'bg-violet-500 dark:bg-violet-400' },
    cyan: { text: 'text-cyan-700 dark:text-cyan-300', box: 'border-cyan-200 bg-cyan-50 text-cyan-700 dark:border-cyan-300/25 dark:bg-cyan-400/10 dark:text-cyan-200', bar: 'bg-cyan-500 dark:bg-cyan-400' },
    slate: { text: 'text-ui-body', box: 'border-ui-line bg-ui-inset text-ui-body', bar: 'bg-ui-control' },
  }
  return map[tone]
}

function averageThroughput(values: number[]) {
  const valid = values.filter(value => Number.isFinite(value) && value >= 0)
  if (valid.length === 0) return 0
  return valid.reduce((sum, value) => sum + value, 0) / valid.length
}

function formatPercent(value: number | null): string {
  return value == null || !Number.isFinite(value) ? '--' : `${(value * 100).toFixed(1)}%`
}
