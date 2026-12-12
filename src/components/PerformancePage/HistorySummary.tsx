import { BarChart3 } from 'lucide-react'
import type { MonitorCopy } from '../../i18n/monitorWorkspace'
import type { InferenceRequestSummary, RecentVectorActivity, TelemetrySessionAnalysis, TelemetrySessionSummary } from '../../store/types'
import { ComparisonTable } from '../monitoring/MonitoringPrimitives'
import { RequestRecords } from '../monitoring/MonitorRecords'
import { numberText } from '../monitoring/readingModel'
import { formatDate, formatDuration, formatMs, formatRate } from '../monitoring/monitoringFormat'
import type { SignalTone } from '../monitoring/monitoringViewModel'

export function HistorySummary({ copy, session, now, analysis, requests, batches, baselineLabel, rows }: {
  copy: MonitorCopy
  session: TelemetrySessionSummary
  now: number
  analysis: TelemetrySessionAnalysis | null
  requests: InferenceRequestSummary[]
  batches: RecentVectorActivity[]
  baselineLabel: string
  rows: Array<{ metric: string; current: string; baseline: string; delta?: string; tone?: SignalTone }>
}) {
  const v = analysis?.vector_analysis
  const inference = session.workload === 'inference'
  const positive = (n?: number) => n != null && n > 0 ? n : null
  // A page of records is not a session total. If no aggregate arrived, expose
  // the size and scope of the loaded log sample instead of claiming zero work.
  const timed = requests.filter(request => request.source === 'log')
  const recentOnly = !analysis?.request_count && timed.length > 0
  const mean = (key: 'prompt_tokens' | 'generated_tokens' | 'total_time_ms') => {
    const values = timed.flatMap(r => r[key] != null && Number.isFinite(r[key]) ? [r[key]] : [])
    return values.length ? values.reduce((sum, n) => sum + n, 0) / values.length : null
  }
  const metrics = inference ? [
    [recentOnly ? copy.recentLogs : copy.sessionRequests, numberText(recentOnly ? timed.length : analysis?.request_count, 0)],
    [copy.inputTokens, numberText(recentOnly ? mean('prompt_tokens') : positive(analysis?.avg_prompt_tokens), 0)],
    [copy.outputTokens, numberText(recentOnly ? mean('generated_tokens') : positive(analysis?.avg_generated_tokens), 0)],
    [copy.latencyMean, formatMs(recentOnly ? mean('total_time_ms') : positive(analysis?.avg_total_time_ms))],
  ] : [
    [copy.count, numberText(v?.completedItems, 0)],
    [copy.vectorInput, formatRate(v?.averageInputTokensPerSecond)],
    ['P50', formatMs(v?.taskDurationP50Ms)],
    ['P95', formatMs(v?.taskDurationP95Ms)],
  ]
  return <>
    <section className="console-surface monitor-detail session-report">
      <header>
        <h3><BarChart3 size={18} />{session.model_name || session.instance_name}</h3>
        <span>{session.backend} · {formatDate(session.started_at)} · {formatDuration(
          session.duration_secs ?? ((session.stopped_at ?? now) - session.started_at) / 1000,
        )}</span>
      </header>
      <dl>
        {metrics.map(([label, value]) => <div key={label}>
          <dt>{label}</dt><dd>{value}</dd>
        </div>)}
      </dl>
      <p className="monitor-note">{baselineLabel}</p>
      {rows.some(row => row.baseline && !['--', '—'].includes(row.baseline)) && <ComparisonTable rows={rows} />}
    </section>
    {(inference ? requests.length > 0 : batches.length > 0) &&
      <RequestRecords copy={copy} requests={requests} workload={session.workload} batches={batches}
        stopped={false} analysis={null} />}
  </>
}
