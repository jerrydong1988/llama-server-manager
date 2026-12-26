import { useId, useState, type KeyboardEvent } from 'react'
import { useI18n } from '../../i18n'
import { getMonitorWorkspaceCopy } from '../../i18n/monitorWorkspace'
import { buildChartAxis } from './monitoringViewModel'
import { formatTime } from './monitoringFormat'
import { rateNumber } from './inferenceThroughput'
import { FIVE_MINUTES, numberText, trendSegments, type Reading, type ReadingPoint } from './readingModel'
import './timeline.css'

function nearestIndex(points: ReadingPoint[], ts: number) {
  let a = 0, b = points.length - 1
  while (a < b) {
    const mid = (a + b) >>> 1
    if (points[mid].ts < ts) a = mid + 1
    else b = mid
  }
  return a && ts - points[a - 1].ts < points[a].ts - ts ? a - 1 : a
}

function tickText(n: number) {
  return n >= 1000 ? numberText(n / 1000, 2) + 'k' : numberText(n, Math.abs(n) >= 100 ? 1 : 2)
}

type TraceProps = {
  reading: Reading
  secondary?: Reading
  end: number
  span?: number
  empty: string
  showIdle?: boolean
  compact?: boolean
}

// SVG lines use a normalised viewport, but markers are drawn in screen pixels.
// A partial observation is never connected to a complete rate.
export function MonitorTrace({ reading, secondary, end, span = FIVE_MINUTES, empty, showIdle = false, compact = false }: TraceProps) {
  const { lang } = useI18n()
  const copy = getMonitorWorkspaceCopy(lang)
  const id = useId()
  const [inspection, setInspection] = useState<number | null>(null)
  const start = end - span
  const points = reading.points.filter(p => p.ts >= start && p.ts <= end)
  const inputs = secondary?.points.filter(p => p.ts >= start && p.ts <= end) ?? []
  const gap = reading.id === 'speed' || reading.id === 'input' ? 8000 : 15_000
  const { groups, partial } = trendSegments(points, gap, showIdle)
  const values = [...groups.flat(), ...partial].map(p => p.value!)
  const high = buildChartAxis(values).max
  const low = Math.min(0, ...values)
  const scale = high - low
  const inputBars = inputs.filter(p => p.value != null && p.value > 0 && Number.isFinite(p.value))
  const barMax = buildChartAxis(inputBars.map(p => p.value!)).max
  const x = (p: ReadingPoint) => ((p.ts - start) / span * 100)
  const y = (p: ReadingPoint) => (high - p.value!) / scale * 100
  const current = points[points.length - 1]
  const index = inspection != null && points.length ? nearestIndex(points, inspection) : -1
  const cursor = index >= 0 ? points[index] : null
  const input = cursor && inputs.length ? inputs[nearestIndex(inputs, cursor.ts)] : null
  const showCursor = cursor && inspection != null && inspection >= start &&
    Math.abs(cursor.ts - inspection) <= gap && !compact
  const gaps = (series: ReadingPoint[]) => series.flatMap((p, i) => {
    const next = series[i + 1]
    const until = next?.ts ?? end
    return p.value != null && until - p.ts <= gap ? [] :
      [{ from: x(p), to: next ? x(next) : 100, ts: p.ts }]
  })
  const missing = compact ? [] : gaps(points)
  const missingInput = compact ? [] : gaps(inputs)
  const hasGap = missing.length + missingInput.length > 0
  const aria = [reading.label, reading.unit, formatTime(start), formatTime(end)].join(' · ')
  const text = (p: ReadingPoint, unit: string) =>
    p.value == null ? copy.gaps : (unit === 'tok/s' ? rateNumber(p.value) : numberText(p.value, 2)) + ' ' + unit +
      (p.state === 'partial' ? ' · ' + copy.partial : p.state === 'idle' ? ' · ' + copy.phaseIdle : '')
  const keyDown = (event: KeyboardEvent) => {
    if (!points.length) return
    const next: Record<string, number> = {
      ArrowLeft: index < 0 ? points.length - 1 : Math.max(index - 1, 0),
      ArrowRight: Math.min(index + 1, points.length - 1), Home: 0, End: points.length - 1,
    }
    if (event.key === 'Escape') setInspection(null)
    else if (Object.prototype.hasOwnProperty.call(next, event.key)) {
      event.preventDefault()
      setInspection(points[next[event.key]].ts)
    }
  }

  if (!values.length && !inputBars.length) return (
    <div className="trace-empty" data-compact={compact}>{!compact && empty}</div>
  )

  return (
    <div className="timeline" data-trace={reading.id} data-compact={compact}>
      {!compact && <div className="trace-key">
        <span><i />{reading.label} <small>{reading.unit}</small></span>
        {secondary && <span><i className="bar-key" />{secondary.label} <small>{secondary.unit}</small></span>}
        {(partial.length > 0 || inputBars.some(p => p.state === 'partial')) && <span><i className="partial-key" />{copy.partial}</span>}
        {hasGap && <span className="gap-key"><i />{copy.gaps}</span>}
      </div>}
      <div className="trace-scope" role={compact ? undefined : 'group'}
        aria-label={compact ? undefined : aria + '. ' + copy.chartKeys} tabIndex={compact ? undefined : 0}
        onKeyDown={keyDown} onBlur={() => setInspection(null)}
        onPointerLeave={() => setInspection(null)}
        onPointerMove={compact ? undefined : event => {
          const rect = event.currentTarget.getBoundingClientRect()
          const ts = start + span * Math.max(0, Math.min(1, (event.clientX - rect.left) / rect.width))
          const nearest = points[nearestIndex(points, ts)]
          setInspection(nearest && Math.abs(ts - nearest.ts) <= gap ? nearest.ts : null)
        }}>
        <div className="trace-main">
          {!compact && hasGap && <div className="trace-gaps" aria-hidden="true">
            {missing.map(p => <i key={p.ts} style={{ left: p.from + '%', width: p.to - p.from + '%' }} />)}
          </div>}
          {!compact && [0, 1, 2, 3, 4].map(i => <div key={i} className="trace-level" data-zero={i === 4} style={{ top: i * 25 + '%' }}>
            <span>{tickText(high - i * scale / 4)}</span>
          </div>)}
          <svg className="trace-drawing" width="100%" height="100%" role={compact ? undefined : 'img'}
            aria-hidden={compact || undefined} aria-label={compact ? undefined : aria}>
            <defs>
              <linearGradient id={id} x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" stopColor="currentColor" stopOpacity=".24" />
                <stop offset="100%" stopColor="currentColor" stopOpacity=".015" />
              </linearGradient>
            </defs>
            <svg viewBox="0 0 100 100" preserveAspectRatio="none" overflow="visible">
              {groups.map(group => {
                if (group.length < 2) return null
                const path = group.map(p => x(p).toFixed(3) + ',' + y(p).toFixed(3)).join(' ')
                return <g key={group[0].ts}>
                  <polygon points={x(group[0]) + ',100 ' + path + ' ' + x(group[group.length - 1]) + ',100'} fill={'url(#' + id + ')'} />
                  <polyline points={path} fill="none" stroke="currentColor" strokeLinejoin="round"
                    strokeLinecap="round" vectorEffect="non-scaling-stroke" />
                </g>
              })}
            </svg>
            {groups.map(group => group.length === 1 &&
              <circle key={group[0].ts} cx={x(group[0]) + '%'} cy={y(group[0]) + '%'} r={compact ? 1.5 : 2.4} fill="currentColor" />)}
            {partial.map(p => <circle key={p.ts} data-partial cx={x(p) + '%'} cy={y(p) + '%'} r={compact ? 1.6 : 3}
              fill="var(--ui-surface)" stroke="currentColor" strokeWidth="1.5" />)}
            {!compact && current?.value != null && Number.isFinite(current.value) &&
              current.state !== 'partial' && end - current.ts <= gap &&
              <circle cx={x(current) + '%'} cy={y(current) + '%'} r="4.5" fill="currentColor" stroke="var(--ui-surface)" strokeWidth="2" />}
          </svg>
          {showCursor && cursor.value != null && Number.isFinite(cursor.value) &&
            <i className="trace-dot" style={{ left: x(cursor) + '%', top: y(cursor) + '%' }} />}
        </div>
        {!compact && secondary && <div className="trace-bars" aria-label={secondary.label}>
          {missingInput.length > 0 && <div className="trace-gaps" aria-hidden="true">
            {missingInput.map(p => <i key={p.ts} style={{ left: p.from + '%', width: p.to - p.from + '%' }} />)}
          </div>}
          {inputBars.length ? <>
            <span>{tickText(barMax)}</span>
            {inputBars.map(p => <i key={p.ts} data-partial={p.state === 'partial' || undefined}
              style={{ left: x(p) + '%', height: p.value! * 100 / barMax + '%' }} />)}
          </> : <small>{inputs.some(p => p.value === 0) ? secondary.label + ' · 0 ' + secondary.unit : copy.noData}</small>}
        </div>}
        {!compact && <div className="trace-times" aria-hidden="true">
          {[0, 1, 2, 3, 4].map(i => <span key={i}>{formatTime(start + span / 4 * i)}</span>)}
        </div>}
        {showCursor && <div className="trace-guide" style={{ left: x(cursor) + '%' }}>
          <div role="status" className="trace-tooltip" data-align={x(cursor) > 50 ? 'end' : 'start'}>
            <strong>{formatTime(cursor.ts)}</strong>
            <span>{reading.label}　{text(cursor, reading.unit)}</span>
            {input && cursor.ts === input.ts && secondary && <span>{secondary.label}　{text(input, secondary.unit)}</span>}
          </div>
        </div>}
      </div>
    </div>
  )
}
