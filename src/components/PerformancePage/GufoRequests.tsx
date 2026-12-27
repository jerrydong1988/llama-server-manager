import { serviceCopy } from '../../i18n/serviceTools'
import type { GufoRequest } from '../../store/types'

export function GufoRequests({ rows, lang }: { rows: GufoRequest[]; lang: string }) {
  const l = serviceCopy(lang)
  const unit = (n: number | null, suffix = '') => n == null ? '—' : n.toLocaleString(lang, { maximumFractionDigits: 2 }) + suffix
  return <section className="console-surface monitor-detail min-w-0" data-testid="gufo-requests">
    <header><h3>{l.requests} · {rows.length}</h3></header>
    <div className="max-h-96 divide-y divide-ui-line overflow-y-auto">
      {rows.map(r => {
        const fields = [
          [l.duration, unit(r.duration_ms, ' ms')], [l.queue, unit(r.queue_ms, ' ms')], ['TTFT', unit(r.ttft_ms,' ms')],
          [l.prompt, unit(r.prompt)], [l.output, unit(r.generated)], [l.prefill, unit(r.prefill)],
          ['Prefill', unit(r.prefill_tps,' tok/s')], ['Decode', unit(r.decode_tps,' tok/s')],
          [l.cached, unit(r.cached)], [l.source, r.cache ? l[r.cache] : l.unknown],
          [l.restore, unit(r.restore_ms,' ms')], [l.reason,r.miss ?? '—'],
          [l.prefix,unit(r.prefix)], [l.nearest,unit(r.nearest)],
          [l.draft, r.proposed && r.accepted != null ? unit(r.accepted) + ' / ' + unit(r.proposed) + ' · ' + unit(r.accepted / r.proposed * 100, '%') : '—'],
        ]
        return <details key={r.request} className="py-2 text-sm">
          <summary className="cursor-pointer tabular-nums">
            <b>{r.request}</b> · {r.status} {l[r.outcome]}　TTFT {unit(r.ttft_ms,' ms')}　{l.cached} {r.prompt && r.cached === r.prompt ? l.hit : unit(r.cached)}
          </summary>
          <dl className="mt-3 grid grid-cols-2 gap-3 rounded-lg bg-ui-inset p-3 sm:grid-cols-3 lg:grid-cols-5">
            {fields.map(([key,value]) => <div key={key}><dt className="text-xs text-ui-muted">{key}</dt><dd className="break-all tabular-nums">{value}</dd></div>)}
          </dl>
        </details>
      })}
    </div>
  </section>
}
