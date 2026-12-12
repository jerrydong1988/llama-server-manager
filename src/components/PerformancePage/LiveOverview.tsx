import { useState } from 'react'
import { Activity, ArrowLeft, Clock3, Server } from 'lucide-react'
import type {
  InferenceRequestSummary, Instance, ModelWorkload, MonitoringFrame, RecentVectorActivity,
  SystemMetrics, SystemMetricsSample, TelemetrySessionDetail, TelemetrySampleSummary, TelemetrySessionAnalysis,
} from '../../store/types'
import { useAppStore } from '../../store'
import { getMonitorWorkspaceCopy } from '../../i18n/monitorWorkspace'
import { inferenceRateDetail } from '../../i18n/inferenceMonitoring'
import { currentInferenceRate, inferenceTrend } from '../monitoring/inferenceThroughput'
import {
  FIVE_MINUTES, fraction, hostReadings, instanceActivity, measuredFrame, numberText, observedStats, type Reading,
} from '../monitoring/readingModel'
import { MonitorTrace } from '../monitoring/MonitorReadings'
import { updateInstanceListView } from '../InstanceManager/useInstanceSelection'
import { HostInstruments } from '../monitoring/HostInstruments'
import { completedPrefillRate, PrefillTrends } from './PrefillTrends'
import { RequestRecords } from '../monitoring/MonitorRecords'
import { formatTime } from '../monitoring/monitoringFormat'

export function LiveOverview({
  lang, now, instance, workload, frame, frames, samples, system, history, requests, prefillWindow, batches, context, analysis,
}: {
  lang: string
  now: number
  instance: Instance | null
  workload: ModelWorkload
  frame: MonitoringFrame | null
  frames: MonitoringFrame[]
  samples: TelemetrySampleSummary[]
  system: SystemMetrics | null
  history: SystemMetricsSample[]
  prefillWindow?: TelemetrySessionDetail['request_prefill']
  requests: InferenceRequestSummary[]
  batches: RecentVectorActivity[]
  context?: TelemetrySessionDetail['context_usage']
  analysis: TelemetrySessionAnalysis | null
}) {
  const copy = getMonitorWorkspaceCopy(lang)
  const navigate = useAppStore(s => s.setActiveTab)
  const [detail, setDetail] = useState<Reading['id']>('speed')
  const [span, setSpan] = useState(FIVE_MINUTES)
  const running = instance?.status === 'running'
  const available = running ? measuredFrame(frame, now) : null
  const vector = workload !== 'inference'
  const active = available?.state === 'active'
  const title = instanceActivity(copy, instance, available, workload, now)
  const decode = currentInferenceRate(available ?? undefined, 'decode', now)
  const prefill = currentInferenceRate(available ?? undefined, 'prefill', now)
  const host = hostReadings(system, history, now, copy)
  const lastTimed = requests.find(r => r.source === 'log' && (r.prompt_tps ?? 0) > 0)
  const lastPrefill = completedPrefillRate(prefillWindow?.latest) ?? lastTimed?.prompt_tps
  const task = available?.inference?.tasks[0]
  const speed: Reading = {
    id: 'speed',
    label: vector ? (workload === 'reranker' ? copy.documents : copy.vector) : copy.speed,
    value: vector ? available?.itemsPerSecond ?? null : decode.value,
    unit: vector ? copy.items : 'tok/s',
    points: vector ? frames.filter(f => f.workload === workload && f.ts >= now - span).map(f => ({
      ts: f.ts, value: measuredFrame(f, f.ts)?.itemsPerSecond ?? null, state: f.state,
    })) : inferenceTrend(frames, samples, 'decode', now - span),
    detail: vector ? (workload === 'reranker' ? copy.documents : copy.vector) : lastPrefill != null
      ? copy.lastPrefill + ' ' + numberText(lastPrefill) + ' tok/s'
      : available?.state === 'idle' && requests[0]?.generation_tps != null
        ? copy.lastRequest + ' ' + numberText(requests[0].generation_tps) + ' tok/s'
        : inferenceRateDetail(decode, lang),
  }
  const input: Reading = {
    id: 'input', label: vector ? copy.vectorInput : copy.prefill, unit: 'tok/s',
    value: vector ? available?.inputTokensPerSecond ?? null : prefill.value,
    detail: vector ? copy.vectorInput : inferenceRateDetail(prefill, lang),
    points: vector ? frames.filter(f => f.workload === workload && f.ts >= now - span).map(f => ({
      ts: f.ts, value: measuredFrame(f, f.ts)?.inputTokensPerSecond ?? null, state: f.state,
    })) : inferenceTrend(frames, samples, 'prefill', now - span),
  }
  const usage = available && context && context.ts <= now + 1000 && now - context.ts <= 15_000 &&
    context.capacity > 0 ? context : null
  const capacity = !instance?.config.ctx_size_auto && instance?.config.ctx_size ? instance.config.ctx_size : null
  const percent = fraction(usage?.used, usage?.capacity)
  const selected = detail === 'speed' ? speed : detail === 'input' ? input : host[detail]
  const stats = observedStats(selected.points, now - span, now)
  const showOutput = detail === 'speed'
  const prefillView = !vector && detail === 'input'
  const sensorView = detail !== 'speed' && detail !== 'input'
  const focusSpeed = () => setDetail('speed')
  const rateNotice = !vector && showOutput && running &&
    (decode.state === 'partial' || decode.state === 'sampling' || decode.state === 'stale' || decode.state === 'unavailable' || !available)
  return (
    <div className="live-overview" data-workload={vector ? 'vector' : 'inference'}>
      <section className="monitor-state" aria-label={copy.status}>
        <div className="monitor-phase">
          <strong className="console-status" data-state={instance?.status === 'error' ? 'error' : active ? 'running' : 'stopped'}>
            {instance ? title : copy.noInstances}
          </strong>
          {task && <span>#{task.taskId}</span>}
        </div>
        <div className="state-counts">
          <span>{copy.active} <b>{numberText(available?.activeRequests, 0)}</b></span>
          <span data-queued={!!available?.queuedRequests}>{copy.queued} <b>{numberText(available?.queuedRequests, 0)}</b></span>
          {!vector && available?.slotCapacity != null && available.slotCapacity > 0 &&
            <span>{copy.slots} <b>{numberText(available.busySlots, 0)} / {numberText(available.slotCapacity, 0)}</b></span>}
        </div>
        <span className="state-sample" title={copy.instanceSample}>
          {frame && <><Clock3 size={13} />{formatTime(frame.ts)}</>}
        </span>
        <div className="state-context">
          <div className="monitor-pair">
            <span>{vector ? copy.batch : usage ? copy.context : copy.limit}</span>
            <b>{vector
              ? batches[0] ? numberText(batches[0].item_count, 0) + ' ' + copy.batchItems : '—'
              : usage ? numberText(usage.used, 0) + ' / ' + numberText(usage.capacity, 0) + ' · ' + numberText(percent, 0) + '%'
              : numberText(capacity, 0)}</b>
          </div>
          {percent != null && !vector && <progress max={100} value={percent} aria-label={copy.context} />}
        </div>
      </section>
      <div className="monitor-grid">
        <section className="console-surface monitor-detail live-plot">
          <header>
            <h3><Activity size={17} />{prefillView || sensorView ? selected.label : copy.combined}</h3>
            <div className="monitor-actions">
              {sensorView ? <button className="monitor-link" type="button" onClick={focusSpeed}>
                <ArrowLeft size={15} />{copy.combined}</button> :
                <div className="monitor-switch">
                  <button type="button" aria-pressed={showOutput} onClick={focusSpeed}
                    data-reading={!running && showOutput ? 'speed' : undefined}>{speed.label}</button>
                  <button type="button" aria-pressed={detail === 'input'} onClick={() => setDetail('input')}>{input.label}</button>
                </div>}
              {!prefillView && <div className="monitor-switch" role="group" aria-label={copy.range}>
                {[60_000, FIVE_MINUTES].map(ms => <button type="button" key={ms}
                  aria-pressed={span === ms} onClick={() => setSpan(ms)}>{ms === FIVE_MINUTES ? copy.fiveMinutes : copy.oneMinute}</button>)}
              </div>}
            </div>
          </header>
          {!prefillView && (running || sensorView) && <div className="live-readings">
            {!showOutput && <div className="live-speed">
              <span><b>{numberText(selected.value, selected.digits)}</b>{selected.value != null && <small>{selected.unit}</small>}</span>
              <span className="monitor-note">{sensorView
                ? selected.id === 'memory' ? copy.memory : selected.detail
                : copy.current + ' · ' + input.label}</span>
            </div>}
            <button type="button" data-reading="speed" className={'monitor-tile ' + (showOutput ? 'live-speed' : 'live-stat')}
              onClick={focusSpeed} title={speed.label} aria-pressed={showOutput}>
              {showOutput ? <span>
                <b>{numberText(speed.value)}</b>{speed.value != null && <small>{speed.unit}</small>}
                {!vector && <small>{copy.outputRate}</small>}
              </span> : <strong>{numberText(speed.value)} <small>{speed.value != null && speed.unit}</small></strong>}
              <span className="monitor-note">{sensorView || vector ? speed.label : speed.detail}</span>
            </button>
            {showOutput && (vector ?
              <div className="live-stat">
                <strong>{numberText(available?.averageLatencyMs, 0)} <small>{available?.averageLatencyMs != null && 'ms'}</small></strong>
                <span>{copy.taskLatency}</span>
              </div> :
              <div className="live-stat" title={input.detail}>
                <strong>{numberText(input.value)} <small>{input.value != null && input.unit}</small></strong>
                <span>{copy.current} {copy.inputRate}</span>
              </div>)}
            <div className="live-stat" title={sensorView ? selected.label : copy.sampleExplanation}>
              <strong>{numberText(stats.mean)}</strong><span>{sensorView ? copy.sampleMean : copy.activeMean}</span>
            </div>
            <div className="live-stat">
              <strong>{numberText(stats.peak)}</strong><span>{copy.peak}</span>
            </div>
          </div>}
          {rateNotice && <p className="monitor-warning">{inferenceRateDetail(decode, lang)}</p>}
          {prefillView ? <PrefillTrends lang={lang} now={now} frame={available} frames={frames} samples={samples}
            window={prefillWindow} speed={speed} onDecode={focusSpeed} gufo={instance?.config.engine_kind === 'gufo'} /> :
            !running && !sensorView ? <div className="stopped-overview">
              <Server size={23} /><p>{instance ? copy.stoppedHint : copy.offlineHint}</p>
              <button className="monitor-link" type="button" onClick={() => {
                if (instance) updateInstanceListView({ selectedId: instance.id })
                navigate('instances')
              }}>{copy.manage}</button>
            </div> :
            <MonitorTrace key={detail} reading={selected} secondary={detail === 'speed' && !vector ? input : undefined}
              end={now} span={span} showIdle empty={sensorView ? copy.noData : copy.noMeasured} />}
        </section>
        <HostInstruments host={host} copy={copy} name={system?.gpu_name} ts={history[history.length - 1]?.ts}
          selected={detail} onSelect={id => setDetail(detail === id ? 'speed' : id)} />
      </div>
      <RequestRecords copy={copy} requests={requests} batches={batches} workload={workload} analysis={analysis} stopped={!running} />
    </div>
  )
}
