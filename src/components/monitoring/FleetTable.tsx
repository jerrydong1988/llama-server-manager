import { useEffect, useState } from 'react'
import { ChevronLeft, ChevronRight, Pause, Play, Server } from 'lucide-react'
import type { MonitorCopy } from '../../i18n/monitorWorkspace'
import { useAppStore } from '../../store'
import type { Instance, MonitoringFrame } from '../../store/types'
import { workloadLabel, type PerformanceLocale } from '../PerformancePage/vectorPerformance'
import { currentInferenceRate, inferenceTrend } from './inferenceThroughput'
import { FIVE_MINUTES, instanceActivity, measuredFrame, numberText, type Reading } from './readingModel'
import { MonitorTrace } from './MonitorReadings'
import { liveFor, liveRate, useLiveRates } from './liveRates'
import { rateNumber } from './inferenceThroughput'

function FleetRow({ instance, raw, now, copy, lang, open }: {
  instance: Instance
  raw?: MonitoringFrame
  now: number
  copy: MonitorCopy
  lang: PerformanceLocale
  open: (id: string) => void
}) {
  const frames = useAppStore(s => s.monitoringFramesByInstance[instance.id])
  const running = instance.status === 'running'
  const current = running ? measuredFrame(raw, now) : null
  const workload = (running && raw?.workload) || (instance.config.reranking ? 'reranker' : instance.config.embedding ? 'embedding' : 'inference')
  const vector = workload !== 'inference'
  const live = liveFor(useLiveRates(), instance, raw, now)
  const rate = liveRate(live, 'decode', currentInferenceRate(current ?? undefined, 'decode', now), now)
  const input = liveRate(live, 'prefill', currentInferenceRate(current ?? undefined, 'prefill', now), now)
  const failed = instance.status === 'error' || (running && instance.healthCheck === 'fail')
  const state = failed ? 'error' : current?.state === 'active' ? 'running' : running && !current ? 'busy' : 'stopped'
  const trend: Reading = {
    id: 'speed', label: copy.rate, unit: vector ? copy.items : 'tok/s', detail: '',
    value: vector ? current?.itemsPerSecond ?? null : rate.value,
    points: !running ? [] : vector
      ? (frames ?? []).filter(f => f.workload === workload && f.ts >= now - FIVE_MINUTES)
        .map(f => ({ ts: f.ts, value: measuredFrame(f, f.ts)?.itemsPerSecond ?? null }))
      : inferenceTrend(frames ?? [], [], 'decode', now - FIVE_MINUTES),
  }
  const inputValue = vector ? current?.inputTokensPerSecond : input.value
  return <tr data-fleet-id={instance.id} data-workload={vector ? 'vector' : 'inference'} data-state={state}>
    <th scope="row">
      <button type="button" className="fleet-link" title={copy.openInstance + ' · ' + instance.name}
        onClick={() => open(instance.id)}>
        <span>{instance.name}</span><ChevronRight size={16} />
      </button>
      <small>{instance.config.engine_kind === 'gufo' ? 'Gufo' : instance.config.engine_kind === 'fastflowlm' ? 'FastFlowLM' : instance.config.engine_kind === 'qwenox' ? 'Qwenox' : 'llama.cpp'} · {workloadLabel(workload, lang)} · {instance.port}</small>
    </th>
    <td><span className="console-status" data-state={state}>
      {running && failed ? copy.healthFailed : instanceActivity(copy, instance, current, workload, now)}
    </span></td>
    <td className="fleet-trend">{running && <MonitorTrace reading={trend} end={now} showIdle compact empty="" />}</td>
    <td className="fleet-rate">{!vector && rate.estimated && '≈'}{vector ? numberText(trend.value) : rateNumber(trend.value)}{trend.value != null && <small>{trend.unit}</small>}
      {!vector && rate.state === 'partial' && <small className="monitor-warning">{copy.partial}</small>}</td>
    <td>{vector ? numberText(inputValue) : rateNumber(inputValue)}{inputValue != null && <small>tok/s</small>}
      {!vector && input.state === 'partial' && <small className="monitor-warning">{copy.partial}</small>}</td>
    <td>{numberText(current?.activeRequests, 0)}</td>
    <td data-queued={!!current?.queuedRequests}>{numberText(current?.queuedRequests, 0)}</td>
  </tr>
}

export function FleetTable({ instances, frames, now, copy, lang, open }: {
  instances: Instance[]
  frames: Record<string, MonitoringFrame>
  now: number
  copy: MonitorCopy
  lang: PerformanceLocale
  open: (id: string) => void
}) {
  const [page, setPage] = useState(0)
  const [all, setAll] = useState(false)
  const [rotate, setRotate] = useState(false)
  // Keep order stable during sampling. A live change to the queue should not
  // move the drill-down button while someone is about to click it.
  const ordered = [...instances].sort((a, b) => Number(a.status === 'stopped') - Number(b.status === 'stopped'))
  const [perPage, setPerPage] = useState(() => window.innerHeight < 950 ? 3 : 4)
  useEffect(() => {
    const resize = () => setPerPage(window.innerHeight < 950 ? 3 : 4)
    window.addEventListener('resize', resize)
    return () => window.removeEventListener('resize', resize)
  }, [])
  const last = Math.max(0, Math.ceil(ordered.length / perPage) - 1)
  useEffect(() => {
    if (!rotate || all || last === 0) return
    const timer = window.setInterval(() => {
      if (!document.hidden) setPage(current => (Math.min(current, last) + 1) % (last + 1))
    }, 12_000)
    return () => window.clearInterval(timer)
  }, [rotate, last, all])
  const index = Math.min(page, last)
  const shown = all ? ordered : ordered.slice(index * perPage, (index + 1) * perPage)
  return <section className="monitor-fleet console-surface">
    <header>
      <h2><Server size={18} />{copy.instances} <span>{instances.length}</span></h2>
      {last > 0 && <div className="monitor-actions">
        {!all && <>
          <button type="button" className="monitor-link" aria-pressed={rotate}
            title={copy.rotateHint} onClick={() => setRotate(!rotate)}>
            {rotate ? <Pause size={15} /> : <Play size={15} />}{rotate ? copy.stopRotation : copy.rotating}
          </button>
          <button type="button" className="console-btn" disabled={index === 0}
            aria-label={copy.previous} onClick={() => { setRotate(false); setPage(index - 1) }}><ChevronLeft size={17} /></button>
          <span>{index + 1} / {last + 1}</span>
          <button type="button" className="console-btn" disabled={index === last}
            aria-label={copy.next} onClick={() => { setRotate(false); setPage(index + 1) }}><ChevronRight size={17} /></button>
        </>}
        <button type="button" className="monitor-link" aria-expanded={all}
          onClick={() => { setRotate(false); setAll(!all) }}>{all ? copy.less : copy.more}</button>
      </div>}
    </header>
    {instances.length ? <div className="monitor-table-wrap">
      <table>
        <thead><tr>
          <th scope="col">{copy.instance}</th><th scope="col">{copy.service}</th>
          <th className="fleet-trend" scope="col">{copy.five}</th>
          <th scope="col">{copy.rate}</th><th scope="col">{copy.vectorInput}</th>
          <th scope="col">{copy.active}</th><th scope="col">{copy.queued}</th>
        </tr></thead>
        <tbody onFocus={() => setRotate(false)} onPointerEnter={() => setRotate(false)}>{shown.map(instance => <FleetRow key={instance.id} instance={instance} raw={frames[instance.id]}
          now={now} copy={copy} lang={lang} open={open} />)}</tbody>
      </table>
    </div> : <p className="monitor-empty">{copy.noInstances}</p>}
  </section>
}
