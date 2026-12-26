import { useEffect, useRef, useState, type ReactNode } from 'react'
import { Activity, ArrowLeft, Expand, Moon, Shrink, Sun, Timer } from 'lucide-react'
import { useI18n } from '../../i18n'
import { getMonitorWorkspaceCopy } from '../../i18n/monitorWorkspace'
import { getInferenceLabels } from '../../i18n/inferenceMonitoring'
import { useAppStore } from '../../store'
import type { Instance, MonitoringFrame, SystemMetrics, SystemMetricsSample, TelemetryOverview } from '../../store/types'
import { Button, IconButton } from '../ui'
import { aggregateInferenceRates, currentInferenceRate, type PhasePoint } from './inferenceThroughput'
import { FIVE_MINUTES, hostReadings, measuredFrame, numberText, observedStats, type Reading } from './readingModel'
import { MonitorTrace } from './MonitorReadings'
import { liveFor, liveRate, useLiveRates } from './liveRates'
import { rateNumber } from './inferenceThroughput'
import { WallInstruments } from './HostInstruments'
import { FleetTable } from './FleetTable'
import { formatTime } from './monitoringFormat'
import type { FleetThroughputSeries } from './monitoringViewModel'
import './wall.css'

export function WallOverview({
  instances, frames, system, history, now, inferenceIds, decode, prefill, fleet, overview, issue, children,
}: {
  instances: Instance[]
  frames: Record<string, MonitoringFrame>
  system: SystemMetrics | null
  history: SystemMetricsSample[]
  now: number
  inferenceIds: string[]
  decode: PhasePoint[]
  prefill: PhasePoint[]
  fleet: FleetThroughputSeries
  overview: TelemetryOverview | null
  issue: boolean
  children: ReactNode
}) {
  const { lang, t } = useI18n()
  const copy = getMonitorWorkspaceCopy(lang)
  const labels = getInferenceLabels(lang)
  const dark = useAppStore(s => s.darkMode)
  const setDark = useAppStore(s => s.setDarkMode)
  const navigate = useAppStore(s => s.setActiveTab)
  const select = useAppStore(s => s.setMonitoringInstanceId)
  const [full, setFull] = useState(false)
  const [fullError, setFullError] = useState(false)
  const [detailsOpen, setDetailsOpen] = useState(false)
  const wall = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const sync = () => setFull(document.fullscreenElement === wall.current)
    document.addEventListener('fullscreenchange', sync)
    return () => document.removeEventListener('fullscreenchange', sync)
  }, [])
  async function openMonitor(id?: string) {
    if (document.fullscreenElement === wall.current) {
      try { await document.exitFullscreen() } catch { setFullError(true); return }
    }
    if (id) select(id)
    navigate('perf')
  }
  const running = instances.filter(i => i.status === 'running')
  const fresh = running.flatMap(i => {
    const frame = measuredFrame(frames[i.id], now)
    return frame ? [frame] : []
  })
  const count = (key: 'activeRequests' | 'queuedRequests') =>
    fresh.length > 0 && fresh.length === running.length ? fresh.reduce((sum, f) => sum + f[key], 0) : null
  const vector = !inferenceIds.length && running.length > 0
  const vectorInstances = running.filter(i => !inferenceIds.includes(i.id))
  const fast = useLiveRates()
  const aggregate = (phase: 'decode' | 'prefill') => aggregateInferenceRates(
    inferenceIds.map(id => liveRate(liveFor(fast, running.find(i => i.id === id), frames[id], now), phase,
      currentInferenceRate(measuredFrame(frames[id], now) ?? undefined, phase, now), now)))
  const output = aggregate('decode')
  const input = aggregate('prefill')
  const vectorSum = (key: 'itemsPerSecond' | 'inputTokensPerSecond') => {
    const rates = vectorInstances.map(i => measuredFrame(frames[i.id], now)?.[key])
    return rates.length && rates.every(v => v != null && Number.isFinite(v) && v >= 0)
      ? rates.reduce<number>((sum, v) => sum + v!, 0) : null
  }
  const main: Reading = {
    id: 'speed', label: vector ? copy.totalVector : copy.totalSpeed, unit: vector ? copy.items : 'tok/s',
    value: vector ? vectorSum('itemsPerSecond') : output.value, detail: '',
    points: vector ? fleet.points : decode,
  }
  const secondary: Reading = {
    id: 'input', label: vector ? copy.vectorInput : copy.prefill, unit: 'tok/s',
    value: vector ? vectorSum('inputTokensPerSecond') : input.value, detail: '', points: prefill,
  }
  const host = hostReadings(system, history, now, copy)
  const stats = observedStats(main.points, now - FIVE_MINUTES, now)
  const partial = !vector && output.state === 'partial'
  const missing = running.length !== fresh.length
  const failed = instances.filter(i => i.status === 'error' || (i.status === 'running' && i.healthCheck === 'fail')).length
  const themeLabel = dark ? t.appShell.switchToLight : t.appShell.switchToDark

  return (
    <div className="monitor-wall" ref={wall} data-guide="monitoring-wall" data-workload={vector ? 'vector' : 'inference'}>
      <header className="monitor-wall-head" data-guide="monitoring-header">
        <div className="monitor-wall-brand">
          <Activity aria-hidden="true" />
          <h1>{copy.wall}</h1>
          <span className="console-status" data-state={running.length ? 'running' : 'stopped'}>{copy.online(running.length)}</span>
          {!!failed && <span className="console-status" data-state="error">{copy.failed} {failed}</span>}
          {running.length > 0 && <span className="wall-coverage" data-warning={missing}>
            {copy.report} {fresh.length}/{running.length}
          </span>}
          {issue && <span className="monitor-warning">{labels.telemetryIssue}</span>}
        </div>
        <div className="monitor-actions">
          <time>{formatTime(now)}</time>
          <IconButton label={themeLabel} icon={dark ? <Sun size={17} /> : <Moon size={17} />} onClick={() => setDark(!dark)} />
          {document.fullscreenEnabled && <IconButton
            label={full ? copy.exitFullscreen : copy.fullscreen}
            icon={full ? <Shrink size={17} /> : <Expand size={17} />}
            onClick={async () => {
              try {
                setFullError(false)
                if (full) await document.exitFullscreen()
                else await wall.current?.requestFullscreen()
              } catch { setFullError(true) }
            }} />}
          <Button size="sm" icon={<ArrowLeft size={16} />} onClick={() => void openMonitor()}>{copy.back}</Button>
        </div>
      </header>
      {fullError && <p role="alert">{copy.fullscreenError}</p>}
      <div className="monitor-wall-grid">
        <section className="console-surface wall-performance">
          {running.length > 0 && <div className="wall-kpis">
            <div className="wall-main-rate">
              <h2>{partial ? copy.outputRate + ' · ' + copy.subtotal : main.label}</h2>
              <strong data-wall-rate={vector ? 'items' : output.state}>
                {!vector && output.estimated && '≈'}{vector ? numberText(main.value) : rateNumber(main.value)}{main.value != null && <small>{main.unit}</small>}
              </strong>
              {partial && <span className="monitor-warning">{labels.coverage} {output.covered}/{output.expected}</span>}
            </div>
            <div>
              <span>{secondary.label}</span>
              <strong data-wall-input>{vector ? numberText(secondary.value) : rateNumber(secondary.value)}{secondary.value != null && <small>tok/s</small>}</strong>
              {!vector && input.state === 'partial' && <small className="monitor-warning">{copy.subtotal} {input.covered}/{input.expected}</small>}
            </div>
            <div><span>{copy.requests}</span><strong data-wall-active>{numberText(count('activeRequests'), 0)}</strong></div>
            <div data-queued={!!count('queuedRequests')}><span>{copy.queue}</span><strong data-wall-queued>{numberText(count('queuedRequests'), 0)}</strong></div>
          </div>}
          <MonitorTrace reading={main} secondary={vector ? undefined : secondary} end={now} showIdle
            empty={running.length ? copy.noMeasured : copy.noLive} />
          {running.length > 0 && <div className="wall-stats">
            <span><Timer size={16} />{copy.five}</span>
            <span title={vector ? undefined : copy.sampleExplanation}>{vector ? copy.sampleMean : copy.activeMean} <b>{numberText(stats.mean)}</b> {main.unit}</span>
            <span>{copy.peak} <b>{numberText(stats.peak)}</b> {main.unit}</span>
            {!vector && vectorInstances.length > 0 && <span>{copy.vectorTotal} <b>{numberText(vectorSum('itemsPerSecond'))}</b> {copy.items}</span>}
          </div>}
        </section>
        <WallInstruments host={host} name={system?.gpu_name} copy={copy} />
      </div>
      <FleetTable instances={instances} frames={frames} now={now} copy={copy} lang={lang} open={openMonitor} />
      <footer className="wall-footer">
        <details className="monitor-disclosure" data-monitor-operations open={detailsOpen}
          onToggle={e => setDetailsOpen(e.currentTarget.open)}>
          <summary>{copy.detail}</summary>
          {detailsOpen && children}
        </details>
        <div className="wall-footnotes">
          <span>{copy.latestRuns} <b>{numberText(overview?.sessions_24h, 0)}</b> {copy.sessionsUnit}</span>
          <span>{copy.peakDay} <b>{overview?.peak_vram_mb_24h ? numberText(overview.peak_vram_mb_24h / 1024) + ' GB' : '—'}</b></span>
          <span>{copy.hostSample} {formatTime(history[history.length - 1]?.ts)}</span>
        </div>
      </footer>
    </div>
  )
}
