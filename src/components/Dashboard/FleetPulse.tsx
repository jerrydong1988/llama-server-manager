import { useMemo } from 'react'
import { useI18n } from '../../i18n'
import { getDashboardLabels } from '../../i18n/pageLabels'
import { getMonitorWorkspaceCopy } from '../../i18n/monitorWorkspace'
import { useAppStore } from '../../store'
import type { MonitoringFrame } from '../../store/types'
import { MonitorTrace } from '../monitoring/MonitorReadings'
import { liveFor, liveRate, useLiveRates } from '../monitoring/liveRates'
import { rateNumber } from '../monitoring/inferenceThroughput'
import { measuredFrame, numberText, type Reading } from '../monitoring/readingModel'
import { aggregateInferenceRates, currentInferenceRate, fleetInferenceTrend } from '../monitoring/inferenceThroughput'
import { buildFleetThroughputSeries } from '../monitoring/monitoringViewModel'
import { Surface } from '../ui'

const windowMs = 60_000

// Read the same sampled sessions as the wallboard. A previous process must
// never contribute to the new instance's first minute.
export function FleetPulse({ now }: { now: number }) {
  const { lang } = useI18n()
  const copy = getMonitorWorkspaceCopy(lang)
  const labels = getDashboardLabels(lang)
  const instances = useAppStore(s => s.instances)
  const latest = useAppStore(s => s.monitoringCurrentByInstance)
  const history = useAppStore(s => s.monitoringFramesByInstance)
  const start = now - windowMs
  const fast = useLiveRates()
  const { text, vector, reading } = useMemo(() => {
    const frames: Record<string, MonitoringFrame[]> = {}
    const textIds: string[] = []
    const vectorIds: string[] = []
    for (const instance of instances) {
      if (instance.status !== 'running') continue
      const { id, config, startTime = 0 } = instance
      const frame = latest[id]
      const workload = frame?.workload ?? (config.embedding || config.reranking ? 'embedding' : 'inference')
      if (workload === 'inference') textIds.push(id)
      else vectorIds.push(id)
      frames[id] = (history[id] ?? []).filter(p => p.ts >= Math.max(start, startTime) && p.ts <= now
        && p.sessionId === frame?.sessionId && p.workload === workload)
    }
    const live = (id: string) => {
      const frame = measuredFrame(latest[id], now)
      const since = instances.find(i => i.id === id)?.startTime ?? 0
      return frame && frame.ts >= since ? frame : undefined
    }
    const text = instances.filter(i => textIds.includes(i.id))
    const rates = vectorIds.map(id => live(id)?.itemsPerSecond)
    const items = rates.length && rates.every(v => v != null && Number.isFinite(v) && v >= 0)
      ? rates.reduce<number>((sum, v) => sum + (v ?? 0), 0) : null
    const vectorOnly = !textIds.length && !!vectorIds.length
    const trend: Reading = vectorOnly
      ? { id: 'speed', label: copy.totalVector, unit: copy.items, value: items, detail: '',
        points: buildFleetThroughputSeries(frames, latest, vectorIds, start, 'items', now).points }
      : { id: 'speed', label: copy.totalSpeed, unit: 'tok/s', value: null, detail: '',
        points: fleetInferenceTrend(frames, textIds, 'decode', start) }
    return { text, vector: !vectorOnly && vectorIds.length ? numberText(items) : null, reading: trend }
  }, [start, now, latest, history, instances, copy.totalSpeed, copy.totalVector, copy.items])
  const output = aggregateInferenceRates(text.map(i => {
    const frame = latest[i.id]
    const fallback = currentInferenceRate(frame?.ts >= (i.startTime ?? 0) ? frame : undefined, 'decode', now)
    return liveRate(liveFor(fast, i, frame, now), 'decode', fallback, now)
  }))
  const isVector = reading.unit === copy.items

  return <Surface as="section" className="fleet-pulse" data-testid="fleet-pulse" data-workload={reading.unit === copy.items ? 'vector' : 'inference'}>
    <header>
      <h2>{reading.label}</h2>
      <span>{labels.lastMinute}</span>
      <strong>{output.state === 'partial' && <small>{copy.partial}</small>} {!isVector && output.estimated && '≈'}{isVector ? numberText(reading.value) : rateNumber(output.value)} <small>{reading.unit}</small></strong>
      {vector != null && <span className="fleet-vector">{copy.totalVector} <b>{vector} {copy.items}</b></span>}
    </header>
    <MonitorTrace reading={isVector ? reading : { ...reading, value: output.value }} end={now} span={windowMs} showIdle empty={labels.noMetrics} />
  </Surface>
}
