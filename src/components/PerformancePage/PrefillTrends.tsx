import { useState } from 'react'
import { inferenceRateDetail } from '../../i18n/inferenceMonitoring'
import { getMonitorWorkspaceCopy } from '../../i18n/monitorWorkspace'
import type {
  CompletedPrefill,
  InferenceRate,
  InstancePrefillInterval,
  MonitoringFrame,
  RequestPrefillWindow,
  TelemetrySampleSummary,
} from '../../store/types'
import { inferenceTrend, rateNumber } from '../monitoring/inferenceThroughput'
import { FIVE_MINUTES, numberText, type Reading } from '../monitoring/readingModel'
import { MonitorTrace } from '../monitoring/MonitorReadings'
import { TrendChart } from '../monitoring/MonitoringPrimitives'
import { formatTime } from '../monitoring/monitoringFormat'

export function completedPrefillRate(point?: CompletedPrefill | null) {
  if (!point || point.tokens <= 0 || !(point.elapsedMs > 0)) return null
  const value = (point.tokens * 1000) / point.elapsedMs
  return Number.isFinite(value) ? value : null
}

function instanceIntervals(
  frame: MonitoringFrame | null,
  frames: MonitoringFrame[],
  samples: TelemetrySampleSummary[],
  start: number,
  end: number,
) {
  const unique = new Map<number, InstancePrefillInterval>()
  const add = (entries?: InstancePrefillInterval[]) => {
    for (const entry of entries ?? []) if (entry.ts > start && entry.ts <= end) unique.set(entry.ts, entry)
  }
  for (const sample of samples) if (sample.ts >= start) add(sample.inference?.instancePrefill)
  for (const item of frames) if (item.ts >= start) add(item.inference?.instancePrefill)
  add(frame?.inference?.instancePrefill)
  return [...unique.values()].sort((a, b) => a.ts - b.ts)
}

export function PrefillTrends({
  lang,
  now,
  frame,
  frames,
  samples,
  window,
  gufo,
  taskRate,
  speed,
  onDecode,
}: {
  lang: string
  now: number
  frame: MonitoringFrame | null
  frames: MonitoringFrame[]
  samples: TelemetrySampleSummary[]
  window?: RequestPrefillWindow
  gufo: boolean
  taskRate: InferenceRate
  speed: Reading
  onDecode: () => void
}) {
  const c = getMonitorWorkspaceCopy(lang)
  const [mode, setMode] = useState<'requests' | 'instance' | 'tasks'>('requests')
  const start = now - FIVE_MINUTES
  const requestEnd = window?.asOf || now
  const events = (window?.points ?? []).filter((p) => p.ts > requestEnd - FIVE_MINUTES && p.ts <= requestEnd && completedPrefillRate(p) != null)
  const intervals = instanceIntervals(frame, frames, samples, start, now)
  const latest = intervals[intervals.length - 1]
  const newest = latest && now - latest.ts <= (latest.basis === 'wall_time' ? 5000 : 12000) ? latest : null
  const basis = newest?.basis ?? latest?.basis ?? (gufo ? 'wall_time' : 'engine_time')
  const rate = taskRate
  const live: Reading = {
    id: 'input',
    label: c.prefill,
    unit: 'tok/s',
    value: mode === 'tasks' ? rate.value : (newest?.rate ?? null),
    detail:
      mode === 'tasks'
        ? inferenceRateDetail(rate, lang)
        : basis === 'wall_time'
          ? c.wallElapsed
          : c.engineElapsed,
    points:
      mode === 'tasks'
        ? inferenceTrend(frames, samples, 'prefill', start)
        : intervals.map((p) => ({ ts: p.ts, value: p.rate })),
  }
  const count = events.reduce((n, p) => n + p.count, 0)
  const totalTokens = events.reduce((n, p) => n + p.tokens, 0)
  const totalMs = events.reduce((n, p) => n + p.elapsedMs, 0)
  const approx = events.some((p) => p.estimated)
  const eventLabel = (p: CompletedPrefill) =>
    [
      formatTime(p.ts),
      p.request ?? p.count + ' ' + c.finishedRequests,
      numberText(p.tokens, 0) + ' ' + c.workTokens,
      (p.estimated ? '≈' : '') + numberText(p.elapsedMs, 2) + ' ms',
      rateNumber(completedPrefillRate(p)) + ' tok/s',
    ].join(' · ')
  const value = mode === 'requests' ? totalMs > 0 ? totalTokens * 1000 / totalMs : null : live.value
  const modes = { requests: c.requestMode, instance: c.instanceMode, tasks: c.taskMode }
  return (
    <div className="space-y-2" data-prefill-mode={mode}>
      <div className="monitor-actions" role="group" aria-label={c.prefillMeasure}>
        {(Object.keys(modes) as Array<keyof typeof modes>).map((key) => (
          <button
            type="button"
            key={key}
            className="console-filter"
            aria-pressed={mode === key}
            onClick={() => setMode(key)}
          >
            {modes[key]}
          </button>
        ))}
      </div>
      <div className="live-readings prefill-metrics">
        <div className="live-speed" data-prefill-summary={mode === 'requests' && count > 0 ? true : undefined}>
          <span><b>{mode === 'requests' && approx && '≈'}{rateNumber(value)}</b>{value != null && <small> tok/s</small>}</span>
          <span className="monitor-note">
            {mode === 'requests' ? c.weighted : modes[mode]}
            {mode === 'requests' && count > 0 && <> · {count} {c.finishedRequests} · {numberText(totalTokens, 0)} {c.workTokens}</>}
          </span>
        </div>
        {mode !== 'tasks' && (rate.state === 'live' || rate.state === 'partial') &&
          <div className="live-stat current-input" title={inferenceRateDetail(rate, lang)}>
            <strong>{rate.state === 'partial' && '≈'}{rateNumber(rate.value)} <small>tok/s</small></strong>
            <span>{c.liveInput}</span>
          </div>}
        <button type="button" className="monitor-tile live-stat" data-reading="speed" onClick={onDecode}
          title={c.speed}>
          <strong>{c.outputRate} {rateNumber(speed.value)} {speed.value != null && <small>tok/s</small>}</strong>
          <span>{speed.detail}</span>
        </button>
      </div>
      {mode === 'requests' ? (
        <>
          <p className="monitor-note">{c.five} · {c.asOf} {formatTime(requestEnd)}{window?.bucketed && ' · ' + c.perSecond}</p>
          {count === 0 && newest?.rate != null && (
            <p className="monitor-note">
              {c.instanceMode} <strong className="text-ui-ink">{rateNumber(newest.rate)} tok/s</strong> ·{' '}
              {basis === 'wall_time' ? c.wallElapsed : c.engineElapsed}
            </p>
          )}
          <TrendChart
            kind="points"
            tone="amber"
            points={events.map((p) => ({ ts: p.ts, value: completedPrefillRate(p), label: eventLabel(p) }))}
            rangeStart={requestEnd - FIVE_MINUTES}
            rangeEnd={requestEnd}
            unit="tok/s"
            emptyText={c.noCompleted}
          />
          {count > 0 && (
            <details className="monitor-disclosure">
              <summary>{c.timingDetails}</summary>
              {approx && <p className="monitor-note">{c.estimatedTime}</p>}
              <ul className="max-h-48 overflow-y-auto text-xs leading-6 text-ui-body">
                {[...events].reverse().map((p) => (
                  <li key={p.ts + ':' + (p.request ?? '')}>{eventLabel(p)}</li>
                ))}
              </ul>
            </details>
          )}
        </>
      ) : (
        <>
          <p className="monitor-note">
            {live.detail}
            {mode === 'instance' &&
              ' · ' +
                (newest?.rate != null
                  ? c.pollInterval +
                    ' ' +
                    numberText(newest.wallMs / 1000, 2) +
                    ' s'
                  : newest?.tokens === 0
                    ? c.noNewWork
                    : c.noWindow)}
          </p>
          <MonitorTrace reading={live} end={now} empty={c.noData} />
        </>
      )}
    </div>
  )
}
