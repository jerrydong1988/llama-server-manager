import { useState } from 'react'
import { Activity, ArrowLeft, Clock3, Server } from 'lucide-react'
import type {
  InferenceRequestSummary, Instance, ModelWorkload, MonitoringFrame, RecentVectorActivity,
  SystemMetrics, SystemMetricsSample, TelemetrySessionDetail, TelemetrySampleSummary, TelemetrySessionAnalysis,
} from '../../store/types'
import { useAppStore } from '../../store'
import { getMonitorWorkspaceCopy } from '../../i18n/monitorWorkspace'
import { inferenceRateDetail } from '../../i18n/inferenceMonitoring'
import { currentInferenceRate, inferenceTrend, rateNumber } from '../monitoring/inferenceThroughput'
import { currentStreams, liveFor, liveRate, useLiveRates, useLiveUnavailable } from '../monitoring/liveRates'
import {
  FIVE_MINUTES, fraction, hostReadings, instanceActivity, measuredFrame, numberText, observedStats, type Reading,
} from '../monitoring/readingModel'
import { MonitorTrace } from '../monitoring/MonitorReadings'
import { updateInstanceListView } from '../InstanceManager/useInstanceSelection'
import { HostInstruments } from '../monitoring/HostInstruments'
import { completedPrefillRate, PrefillTrends } from './PrefillTrends'
import { RequestRecords } from '../monitoring/MonitorRecords'
import { InstanceSwitchboard } from '../shell/InstanceSwitchboard'
import { formatTime } from '../monitoring/monitoringFormat'

export function LiveOverview({
  lang, now, instance, workload, frame, frames, samples, system, history, requests, prefillWindow, batches, context, analysis, choose,
}: {
  choose: (id: string) => void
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
  const live = liveFor(useLiveRates(), instance, frame, now)
  const unavailable = useLiveUnavailable()
  const decode = liveRate(live, 'decode', currentInferenceRate(available ?? undefined, 'decode', now), now)
  const prefill = liveRate(live, 'prefill', currentInferenceRate(available ?? undefined, 'prefill', now), now)
  const tasks = live?.inference.tasks ?? available?.inference?.tasks ?? []
  const streams = currentStreams(live)
  const flm = live?.flm
  const task = tasks[0]
  const taskCount = Math.max(tasks.length, decode.expected, prefill.expected, streams.length, flm ? 1 : 0)
  const active = live ? !!(flm || tasks.length || streams.length || decode.state === 'live' || prefill.state === 'live')
    : available?.state === 'active'
  const title = flm ? (flm.generating ? copy.generating : copy.prefilling) : live && active
    ? (prefill.value && decode.value ? copy.parallel : prefill.value || task?.phase === 'prefill'
      ? copy.prefilling : decode.value || task?.phase === 'decode' ? copy.generating : copy.processing)
    : live && decode.state === 'idle' ? copy.idle : instanceActivity(copy, instance, available, workload, now)
  const host = hostReadings(system, history, now, copy)
  const lastTimed = requests.find(r => r.source === 'log' && (r.prompt_tps ?? 0) > 0)
  const lastPrefill = live?.last?.prefill ?? completedPrefillRate(prefillWindow?.latest) ?? lastTimed?.prompt_tps
  const lastDecode = live?.last?.decode ?? requests.find(r => r.source === 'log' && (r.generation_tps ?? 0) > 0)?.generation_tps
  const previous = !active && lastDecode != null && decode.state !== 'live'
  // Select each clock independently. A prompt-only event must not hide a
  // slot's decode average, and a missing decode interval is not a zero.
  const routed = streams.length === 1 && streams[0].decodeAverage != null &&
    (decode.source === 'stream' || task?.decodeAverage == null || task.decodeAverageEstimated === true)
  const gpuOutput = decode.source === 'flm' && decode.state === 'live' ? flm?.output : undefined
  const average = previous ? lastDecode : gpuOutput?.average ?? (routed ? streams[0]?.decodeAverage : task?.decodeAverage)
  const estimated = !previous && average != null && (gpuOutput != null || (routed ? streams[0]?.estimated : task?.decodeAverageEstimated))
  const outputHint = gpuOutput ? copy.gpuOutput : copy.observedOutput
  const concurrent = active && taskCount > 1
  const completedInput = !active && lastPrefill != null && (live?.last?.prefill != null || prefill.value == null)
  const decoding = flm?.generating || task?.phase === 'decode' || routed
  const timedInput = routed ? streams[0]?.prefillAverage : null
  const inputAverage = timedInput ?? task?.prefillAverage ?? flm?.prefillEstimate
  const showInputAverage = active && !concurrent && inputAverage != null && decoding
  const estimatedInput = showInputAverage && timedInput == null && (task?.prefillAverageEstimated || flm?.prefillEstimate != null)
  const processed = active && !concurrent && !showInputAverage
    ? flm?.promptTokens ?? (decoding && live ? task?.processedTokens : null) : null
  const inputLabel = completedInput ? copy.previousInput : showInputAverage ? copy.requestInput
    : processed != null ? flm && !flm.generating ? copy.uncachedInput : copy.processedInput : copy.liveInput
  const inputValue = completedInput ? lastPrefill : showInputAverage ? inputAverage : prefill.value
  const speed: Reading = {
    id: 'speed',
    label: vector ? (workload === 'reranker' ? copy.documents : copy.vector) : copy.speed,
    value: vector ? available?.itemsPerSecond ?? null : decode.value,
    unit: vector ? copy.items : 'tok/s',
    points: vector ? frames.filter(f => f.workload === workload && f.ts >= now - span).map(f => ({
      ts: f.ts, value: measuredFrame(f, f.ts)?.itemsPerSecond ?? null, state: f.state,
    })) : inferenceTrend(frames, samples, 'decode', now - span),
    detail: vector ? (workload === 'reranker' ? copy.documents : copy.vector) : flm && live
      ? copy.phaseClock + ' ' + Math.floor(Math.max(0, live.ts - flm.since) / 1000) + ' s'
      : live && active
      ? inferenceRateDetail(prefill.value && !decode.value || task?.phase === 'prefill' ? prefill : decode, lang)
      : lastPrefill != null
      ? copy.lastPrefill + ' ' + rateNumber(lastPrefill) + ' tok/s'
      : available?.state === 'idle' && requests[0]?.generation_tps != null
        ? copy.lastRequest + ' ' + rateNumber(requests[0].generation_tps) + ' tok/s'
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
    (decode.state === 'partial' || decode.state === 'sampling' || decode.state === 'stale' || decode.state === 'unavailable')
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
          <span>{copy.active} <b>{numberText(live && (active || decode.state === 'idle') ? active ? taskCount : 0 : available?.activeRequests, 0)}</b></span>
          <span data-queued={!!available?.queuedRequests}>{copy.queued} <b>{numberText(available?.queuedRequests, 0)}</b></span>
          {!vector && available?.slotCapacity != null && available.slotCapacity > 0 &&
            <span>{copy.slots} <b>{numberText(available.busySlots, 0)} / {numberText(available.slotCapacity, 0)}</b></span>}
        </div>
        <span className="state-sample" title={copy.instanceSample}>
          {(live || frame) && <><Clock3 size={13} />{formatTime(live?.ts ?? frame!.ts)}</>}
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
                <b>{!vector && (decode.state === 'partial' || decode.estimated) && '≈'}{vector ? numberText(speed.value) : rateNumber(speed.value)}</b>{speed.value != null && <small>{speed.unit}</small>}
                {!vector && <small>{copy.instant}</small>}
              </span> : <strong>{vector ? numberText(speed.value) : rateNumber(speed.value)} <small>{speed.value != null && speed.unit}</small></strong>}
              <span className="monitor-note">{sensorView || vector ? speed.label : speed.detail}</span>
            </button>
            {showOutput && !vector && <div className="live-stat request-mean" data-request-average
              title={estimated ? gpuOutput || routed ? outputHint : copy.estimateHint : routed ? copy.routedRates : undefined}>
              <strong>{concurrent ? taskCount : <>{estimated && '≈'}{rateNumber(average)}{average != null && <small> tok/s</small>}</>}</strong>
              <span>{concurrent ? copy.concurrentRates : previous ? copy.previousAverage : copy.requestAverage}</span>
            </div>}
            {showOutput && (vector ?
              <div className="live-stat">
                <strong>{numberText(available?.averageLatencyMs, 0)} <small>{available?.averageLatencyMs != null && 'ms'}</small></strong>
                <span>{copy.taskLatency}</span>
              </div> :
              <div className="live-stat current-input" title={estimatedInput ? copy.estimatedInput : completedInput ? copy.lastPrefill : showInputAverage || processed != null ? inputLabel : input.detail}>
                {processed != null ? <strong>{numberText(processed, 0)} <small>tokens</small></strong> :
                  <strong>{(estimatedInput || !completedInput && !showInputAverage && prefill.state === 'partial') && '≈'}{rateNumber(inputValue)} <small>{inputValue != null && input.unit}</small></strong>}
                <span>{inputLabel}</span>
              </div>)}
            {showOutput && !vector ? <div className="live-stat speed-stats" title={copy.sampleExplanation}>
              <strong>{rateNumber(stats.mean)} / {rateNumber(stats.peak)}</strong><span>{copy.meanAndPeak}</span>
            </div> : <>
            <div className="live-stat" title={sensorView ? selected.label : copy.sampleExplanation}>
              <strong>{numberText(stats.mean)}</strong><span>{sensorView ? copy.sampleMean : copy.activeMean}</span>
            </div>
            <div className="live-stat">
              <strong>{numberText(stats.peak)}</strong><span>{copy.peak}</span>
            </div>
            </>}
          </div>}
          {running && !vector && showOutput && (concurrent || (streams.length > 0 && tasks.length > 0)) &&
            <div className="live-request-list" data-live-requests>
              {tasks.map(t => <span key={t.slotId + '-' + t.taskId} title={t.decodeAverageEstimated ? copy.estimateHint : undefined}>
                #{t.taskId} · {copy.instant} {rateNumber(t.decode.value)} · {copy.requestAverage} {t.decodeAverageEstimated && '≈'}{rateNumber(t.decodeAverage)} · Prefill {rateNumber(t.prefill.value)} tok/s
              </span>)}
              {streams.map(row => <span key={'stream-' + row.id}>
                {copy.routedRates} #{row.id} · {copy.instant} {row.estimated && '≈'}{rateNumber(row.decode)} · {copy.requestAverage} {row.estimated && '≈'}{rateNumber(row.decodeAverage)} · Prefill {rateNumber(row.prefill)} tok/s
              </span>)}
            </div>}
          {running && !vector && showOutput && unavailable && <p className="monitor-warning">{copy.runtimeLegacy}</p>}
          {rateNotice && <p className="monitor-warning">{instance?.config.engine_kind === 'fastflowlm' && !streams.length
            ? flm && !flm.generating ? copy.waitingTiming : copy.completionOnly : inferenceRateDetail(decode, lang)}</p>}
          {running && !vector && showOutput && decode.estimated && <p className="monitor-note">{outputHint}</p>}
          {prefillView ? <PrefillTrends lang={lang} now={now} frame={available} frames={frames} samples={samples} taskRate={prefill}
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
      <InstanceSwitchboard id={instance?.id ?? ''} choose={choose} />
      <RequestRecords copy={copy} requests={requests} batches={batches} workload={workload} analysis={analysis} stopped={!running} />
    </div>
  )
}
