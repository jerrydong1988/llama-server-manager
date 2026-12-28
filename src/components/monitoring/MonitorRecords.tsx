import { useState } from 'react'
import { ChevronDown, ChevronRight, ListChecks } from 'lucide-react'
import type { MonitorCopy } from '../../i18n/monitorWorkspace'
import type {
  ModelWorkload,
  InferenceRequestSummary,
  RecentVectorActivity,
  TelemetrySessionAnalysis,
  TelemetrySessionSummary,
} from '../../store/types'
import { formatDate, formatDuration, formatMemory, formatMs, formatTime } from './monitoringFormat'
import { numberText } from './readingModel'
import { rateNumber } from './inferenceThroughput'

export function RequestRecords({
  copy,
  requests,
  batches,
  workload,
  analysis,
  stopped,
}: {
  copy: MonitorCopy
  requests: InferenceRequestSummary[]
  batches: RecentVectorActivity[]
  workload: ModelWorkload
  analysis: TelemetrySessionAnalysis | null
  stopped: boolean
}) {
  const vector = workload !== 'inference'
  const [expanded, setExpanded] = useState(false)
  const [selected, setSelected] = useState<string | null>(null)
  const rows = vector
    ? batches.map((r) => ({
        id: String(r.id),
        identity: 'b-' + r.id, prefill: null,
        ts: r.completed_at,
        input: r.input_tokens,
        output: r.item_count,
        rate: !r.error_text && (r.http_status ?? 200) < 400 && r.duration_ms > 0 ? (r.item_count * 1000) / r.duration_ms : null,
        duration: r.duration_ms,
        http: r.http_status,
        error: r.error_text,
        detail: r.source === 'proxy' ? 'API' : copy.engine,
      }))
    : requests.map((r) => ({
        id: String(r.task_id),
        identity: [r.session_id, r.source, r.task_id, r.slot_id, r.completed_at].join('-'),
        prefill: r.prompt_tps,
        ts: r.completed_at,
        input: r.prompt_tokens,
        output: r.generated_tokens,
        rate: r.generation_tps,
        duration: r.total_time_ms,
        http: r.http_status,
        error: r.error_text,
        detail: [
          r.model, r.source === 'proxy' ? 'API' : copy.engine,
          r.slot_id >= 0 ? copy.slot + ' ' + r.slot_id : null,
          r.api_format,
          r.cached_tokens != null ? copy.cachedInput + ' ' + numberText(r.cached_tokens, 0) : null,
          r.cached_tokens != null && r.prompt_tokens != null ? copy.prefillWork + ' ' + numberText(Math.max(0, r.prompt_tokens - r.cached_tokens), 0) : null,
          r.prompt_tps != null ? copy.prefill + ' ' + rateNumber(r.prompt_tps) + ' tok/s' : null,
        ]
          .filter(Boolean)
          .join(' · '),
      }))
  const shown = expanded ? rows : rows.slice(0, 3)
  const detail = shown.find((r) => r.identity === selected)
  const maxDuration = Math.max(1, ...rows.map(row => row.duration ?? 0))
  const sessionCount = analysis?.request_count ?? 0
  return (
    <section className="console-surface monitor-records">
      <header>
        <h3 title={copy.latestRequests}><ListChecks size={17} />{vector ? copy.batches : copy.recent}</h3>
        <div className="records-summary">
          {stopped && rows.length > 0 && <span>{copy.lastSession}</span>}
          {!vector && sessionCount > 0 && <>
            <span>{copy.sessionRequests} <b>{numberText(sessionCount, 0)}</b></span>
            {(analysis?.avg_total_time_ms ?? 0) > 0 && <span>{copy.latencyMean} <b>{formatMs(analysis?.avg_total_time_ms)}</b></span>}
          </>}
          {vector && analysis?.vector_analysis?.taskDurationP95Ms != null &&
            <span>P95 <b>{formatMs(analysis.vector_analysis.taskDurationP95Ms)}</b></span>}
        </div>
        {rows.length > 3 && (
          <button
            type="button"
            className="monitor-link"
            aria-expanded={expanded}
            onClick={() => setExpanded(!expanded)}
          >
            {expanded ? copy.less : copy.more + ' (' + rows.length + ')'} <ChevronDown size={14} />
          </button>
        )}
      </header>
      {rows.length === 0 ? (
        <p className="monitor-empty">{copy.empty}</p>
      ) : (
        <div className="monitor-table-wrap">
          <table>
            <thead>
              <tr>
                {[
                  copy.time,
                  copy.status,
                  copy.input,
                  vector ? copy.count : copy.output,
                  ...(!vector ? [copy.prefill] : []),
                  vector ? (workload === 'reranker' ? copy.documents : copy.vector) : copy.speed,
                  copy.latency,
                ].map((label) => (
                  <th key={label} scope="col">
                    {label}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {shown.map((r) => (
                <tr key={r.identity} className="console-list-row" data-selected={selected === r.identity}>
                  <td>
                    <button
                      type="button"
                      aria-expanded={selected === r.identity}
                      className="monitor-link"
                      onClick={() => setSelected(selected === r.identity ? null : r.identity)}
                    >
                      <ChevronRight size={13} />{formatTime(r.ts)}
                    </button>
                  </td>
                  <td>
                    <span
                      className="console-status"
                      data-state={r.error || (r.http != null && r.http >= 400) ? 'error' : 'running'}
                    >
                      {r.error || (r.http != null && r.http >= 400) ? copy.failed : copy.done}
                    </span>
                  </td>
                  <td>{numberText(r.input, 0)}</td>
                  <td>{numberText(r.output, 0)}</td>
                  {!vector && <td>{rateNumber(r.prefill)}{r.prefill != null && ' tok/s'}</td>}
                  <td>
                    {vector ? numberText(r.rate) : rateNumber(r.rate)}
                    {r.rate != null && ' ' + (vector ? copy.items : 'tok/s')}
                  </td>
                  <td><span className="request-duration" title={r.duration != null ? numberText(r.duration, 2) + ' ms' : undefined}>
                    {r.duration != null && <i aria-hidden="true"><i style={{ width: Math.min(100, Math.max(0, r.duration / maxDuration * 100)) + '%' }} /></i>}
                    {formatMs(r.duration)}
                  </span></td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {detail && (
        <div className="monitor-record-detail">
          <strong>#{detail.id}</strong> {detail.detail} {detail.http && 'HTTP ' + detail.http} {detail.error}
        </div>
      )}
    </section>
  )
}

export function SessionRecords({
  copy,
  sessions,
  selected,
  analysis,
  choose,
  children,
}: {
  copy: MonitorCopy
  sessions: TelemetrySessionSummary[]
  selected?: TelemetrySessionSummary
  analysis: TelemetrySessionAnalysis | null
  choose: (session: TelemetrySessionSummary) => void
  children: React.ReactNode
}) {
  return (
    <>
      <section className="console-surface monitor-records session-history">
        <header>
          <h3>{copy.session}</h3>
          <span className="monitor-note">{selected?.instance_name}</span>
        </header>
        {sessions.length === 0 ? (
          <p className="monitor-empty">{copy.noSessions}</p>
        ) : (
          <div className="monitor-table-wrap">
            <table>
              <thead>
                <tr>
                  {[copy.sessionStart, copy.status, copy.duration, copy.samples, copy.average, copy.maxMemory].map((label) => (
                    <th key={label} scope="col">
                      {label}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {sessions.map((s) => {
                  const value =
                    s.workload === 'inference'
                      ? s.avg_tokens_per_sec > 0
                        ? s.avg_tokens_per_sec
                        : null
                      : (s.avg_items_per_sec ??
                        (s.id === selected?.id ? analysis?.vector_analysis?.averageItemsPerSecond : null))
                  return (
                    <tr key={s.id} className="console-list-row" data-selected={s.id === selected?.id}>
                      <td>
                        <button
                          type="button"
                          className="monitor-link"
                          aria-pressed={s.id === selected?.id}
                          onClick={() => choose(s)}
                        >
                          {formatDate(s.started_at)}
                        </button>
                      </td>
                      <td><span className="console-status" data-state={s.stopped_at ? 'stopped' : 'running'}>
                        {s.stopped_at ? copy.closed : copy.openSession}
                      </span></td>
                      <td>{formatDuration(s.duration_secs ?? (Date.now() - s.started_at) / 1000)}</td>
                      <td>{numberText(s.sample_count, 0)}</td>
                      <td>
                        {numberText(value)}
                        {value != null && ' ' + (s.workload === 'inference' ? 'tok/s' : copy.items)}
                      </td>
                      <td>{formatMemory(s.peak_vram_mb)}</td>
                    </tr>
                  )
                })}
              </tbody>
            </table>
          </div>
        )}
      </section>
      {children}
    </>
  )
}
