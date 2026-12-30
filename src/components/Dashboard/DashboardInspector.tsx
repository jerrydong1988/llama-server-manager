import { useMemo } from 'react'
import { Activity, ScrollText, Settings2 } from 'lucide-react'
import type { Instance, LiveInference, MonitoringFrame } from '../../store/types'
import { liveFor, liveRate, useLiveRates } from '../monitoring/liveRates'
import { useAppStore } from '../../store'
import { useI18n } from '../../i18n'
import { getDashboardLabels } from '../../i18n/pageLabels'
import { getWorkspaceCopy } from '../../i18n/navigation'
import { getInferenceLabels, inferenceRateDetail } from '../../i18n/inferenceMonitoring'
import { Badge, Button, InstanceEndpoint, Surface } from '../ui'
import { currentInferenceRate, formatInferenceRate, inferenceTrend } from '../monitoring/inferenceThroughput'
import { TrendChart } from '../monitoring/MonitoringPrimitives'
import { numberText } from '../monitoring/readingModel'

function isCurrent(instance: Instance, frame?: MonitoringFrame) {
  return instance.status === 'running' && frame?.instanceId === instance.id
    && (!instance.startTime || frame.ts >= instance.startTime)
}

export function dashboardRate(instance: Instance, frame: MonitoringFrame | undefined, now: number, itemsUnit: string, live?: LiveInference) {
  if (live) {
    const rate = liveRate(live, 'decode', currentInferenceRate(frame, 'decode', now), now)
    return (rate.state === 'partial' ? '≈ ' : '') + formatInferenceRate(rate)
  }
  if (!frame || !isCurrent(instance, frame)) return '—'
  if (frame.workload === 'inference') {
    const rate = currentInferenceRate(frame, 'decode', now)
    return (rate.state === 'partial' ? '≈ ' : '') + formatInferenceRate(rate)
  }
  if (frame.state === 'unavailable' || frame.state === 'warming' || frame.ts > now + 1000 || now - frame.ts > 8000
    || frame.itemsPerSecond == null || !Number.isFinite(frame.itemsPerSecond) || frame.itemsPerSecond < 0) return '—'
  return numberText(frame.itemsPerSecond) + ' ' + itemsUnit
}

export function DashboardInspector({ instance, now, engine, health, uptime, openConfig }: {
  instance: Instance
  now: number
  engine: string
  health: string
  uptime: string
  openConfig: (id: string) => void
}) {
  const { lang, t } = useI18n()
  const labels = getDashboardLabels(lang)
  const frame = useAppStore(state => state.monitoringCurrentByInstance[instance.id])
  const history = useAppStore(state => state.monitoringFramesByInstance[instance.id])
  const phase = useAppStore(state => state.instanceLifecycle[instance.id])
  const setTab = useAppStore(state => state.setActiveTab)
  const monitor = useAppStore(state => state.setMonitoringInstanceId)
  const running = instance.status === 'running'
  const inference = frame?.workload === 'inference'
  const start = now - 60_000
  const trend = useMemo(() => {
    if (!frame || !running) return []
    const recent = (history ?? []).filter(item => item.ts >= start && item.ts <= now && item.ts >= (instance.startTime ?? 0)
      && item.sessionId === frame.sessionId && item.workload === frame.workload)
    if (frame.workload === 'inference') return inferenceTrend(recent, [], 'decode', start)
    return recent.flatMap((item, index) => {
      const point = { ts: item.ts, value: item.state === 'active' || item.state === 'idle' ? item.itemsPerSecond : null }
      return index && item.ts - recent[index - 1].ts > 8000 ? [{ ts: item.ts - 1000, value: null }, point] : [point]
    })
  }, [history, running, frame, start, now, instance.startTime])
  const state = phase === 'starting' ? t.instance.starting : phase === 'stopping' ? t.instance.stopping
    : running ? t.instance.running : instance.status === 'error' ? t.instance.error : t.instance.stopped
  const metrics = getInferenceLabels(lang)
  const live = liveFor(useLiveRates(), instance, frame, now)
  const rate = dashboardRate(instance, frame, now, labels.itemsRate, live)
  const details = [
    [labels.engine, engine],
    [labels.model, instance.model || instance.config.fastflowlm?.primary_tag || '—'],
    [labels.health, health],
    [labels.uptime, running ? uptime : '—'],
  ]
  return <Surface as="aside" data-testid="dashboard-inspector" className="dashboard-inspector">
    <header>
      <h2>{getWorkspaceCopy(lang).target}</h2>
      <h3 title={instance.name}>{instance.name}</h3>
      <Badge tone={phase ? 'blue' : running ? 'emerald' : instance.status === 'error' ? 'red' : 'slate'}>{state}</Badge>
      <InstanceEndpoint host={instance.config.host} port={instance.config.port} />
    </header>
    <details>
      <summary>{labels.inspector}</summary>
    {running && <div className="dashboard-live">
      <div title={inference && isCurrent(instance, frame) ? inferenceRateDetail(currentInferenceRate(frame, 'decode', now), lang) : undefined}>
        <span>{labels.lastMinute}</span><strong>{rate}</strong>
      </div>
      <TrendChart points={trend} rangeStart={start} rangeEnd={now} emptyText={labels.noMetrics}
        partialLabel={metrics.partial} tone="cyan" sharedTimeAxis />
    </div>}
    <dl>{details.map(([label, value]) => <div key={label}><dt>{label}</dt><dd title={value}>{value}</dd></div>)}</dl>
    </details>
    <div className="dashboard-detail-actions">
      <Button size="sm" icon={<Settings2 size={14} />} onClick={() => openConfig(instance.id)}>{t.instance.configParams}</Button>
      <Button size="sm" icon={<ScrollText size={14} />} onClick={() => setTab('logs', { logsFor: instance.id })}>{labels.openLogs}</Button>
      <Button size="sm" variant="subtle" icon={<Activity size={15} />} onClick={() => { monitor(instance.id); setTab('perf') }}>{labels.openPerformance}</Button>
    </div>
  </Surface>
}
