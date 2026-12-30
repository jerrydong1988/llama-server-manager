import { currentInferenceRate } from './inferenceThroughput'
import type { MonitorCopy } from '../../i18n/monitorWorkspace'
import type { Instance, ModelWorkload, MonitoringFrame, SystemMetrics, SystemMetricsSample } from '../../store/types'

export const FIVE_MINUTES = 300_000
export type ReadingPoint = { ts: number; value: number | null; state?: string }
export type Reading = {
  id: 'speed' | 'memory' | 'temperature' | 'power' | 'gpu' | 'input'
  label: string
  value: number | null
  unit: string
  detail: string
  points: ReadingPoint[]
  digits?: number
}

const decimal = [0, 1, 2].map(maximumFractionDigits => new Intl.NumberFormat(undefined, { maximumFractionDigits }))
export function numberText(value: number | null | undefined, digits = 1) {
  if (value == null || !Number.isFinite(value)) return '—'
  const precision = decimal[digits] ? digits : 1
  return decimal[precision].format(Math.abs(value) < 0.5 * 10 ** -precision ? 0 : value)
}

export function fraction(used?: number | null, total?: number | null) {
  return used != null && Number.isFinite(used) && used >= 0 && total && Number.isFinite(total) && total > 0
    ? Math.min(100, used * 100 / total) : null
}

export function measuredFrame(frame: MonitoringFrame | null | undefined, now: number) {
  return frame && frame.ts <= now + 1000 && now - frame.ts <= 8000 &&
    frame.state !== 'unavailable' && frame.state !== 'warming' ? frame : null
}

export function instanceActivity(copy: MonitorCopy, instance: Instance | null, frame: MonitoringFrame | null, workload: ModelWorkload, now: number) {
  if (instance?.status === 'error') return copy.failed
  if (instance?.status === 'stopped') return copy.stopped
  if (!frame) return copy.unknown
  if (frame.state === 'idle') return copy.idle
  if (workload === 'embedding') return copy.embedding
  if (workload === 'reranker') return copy.reranking
  const prefill = currentInferenceRate(frame, 'prefill', now)
  const decode = currentInferenceRate(frame, 'decode', now)
  if ((prefill?.value ?? 0) > 0 && (decode?.value ?? 0) > 0) return copy.parallel
  if ((prefill?.value ?? 0) > 0 || (frame.inference?.tasks.length &&
      frame.inference.tasks.every(task => task.phase === 'prefill'))) return copy.prefilling
  return (decode?.value ?? 0) > 0 || frame.inference?.tasks.some(task => task.phase === 'decode')
    ? copy.generating : copy.processing
}

export function currentHost(system: SystemMetrics | null, history: SystemMetricsSample[], now: number) {
  const last = history[history.length - 1]
  return last && last.ts <= now + 1000 && now - last.ts <= 15_000 &&
    last.gpu_name === system?.gpu_name && last.gpu_vendor === system?.gpu_vendor ? system : null
}

export function hostReadings(system: SystemMetrics | null, history: SystemMetricsSample[], now: number, copy: MonitorCopy) {
  const current = currentHost(system, history, now)
  const recent = history.filter(s => s.ts >= now - FIVE_MINUTES && s.ts <= now &&
    s.gpu_name === system?.gpu_name && s.gpu_vendor === system?.gpu_vendor)
  const sources = (read: (s: SystemMetrics) => number | null | undefined) =>
    recent.map(s => ({ ts: s.ts, value: read(s) ?? null }))
  const tempPoints = sources(s => s.gpu_temperature_c)
  const temps = tempPoints.flatMap(p => p.value == null ? [] : [p.value])
  const used = current?.vram_used_mb
  const temp = current?.gpu_temperature_c
  const power = current?.gpu_power_w
  const memory: Reading = {
    id: 'memory', label: copy.memory, value: used == null ? null : used / 1024, unit: 'GB',
    detail: current?.vram_total_mb ? '/ ' + numberText(current.vram_total_mb / 1024) + ' GB' : 'GB',
    points: sources(s => s.vram_used_mb == null ? null : s.vram_used_mb / 1024),
  }
  const temperature: Reading = {
    id: 'temperature', label: copy.temperature, value: temp ?? null, unit: '°C', digits: 0,
    detail: temp == null || !temps.length ? copy.missing : copy.peak + ' ' + numberText(Math.max(...temps), 0) + ' °C',
    points: tempPoints,
  }
  const wattage: Reading = {
    id: 'power', label: copy.power, value: power ?? null, unit: 'W',
    detail: power == null ? copy.missing : current?.gpu_vendor === 'NVIDIA' ? copy.nvmlPower :
      current?.gpu_vendor === 'AMD' ? 'AMD ADLX · GPUPower' : copy.driver,
    points: sources(s => s.gpu_power_w),
  }
  const gpu: Reading = {
    id: 'gpu', label: copy.gpuLoad, value: current?.gpu_percent ?? null, unit: '%', digits: 0,
    detail: system?.gpu_name || copy.missing, points: sources(s => s.gpu_percent),
  }
  return { current, memory, temperature, power: wattage, gpu }
}

export type HostReadings = ReturnType<typeof hostReadings>

// A lower bound (partial coverage), an idle phase and a sampling gap all have
// different meanings. Only measured, complete points contribute to statistics.
export function observedStats(points: ReadingPoint[], start: number, end: number) {
  let samples = 0, peak = -Infinity, sum = 0
  for (const p of points) {
    if (p.ts < start || p.ts > end || p.value == null || !Number.isFinite(p.value) ||
        (p.state && p.state !== 'live' && p.state !== 'active')) continue
    samples++
    sum += p.value
    peak = Math.max(peak, p.value)
  }
  return { samples, mean: samples ? sum / samples : null, peak: samples ? peak : null }
}

export function trendSegments(points: ReadingPoint[], maxGap: number, showIdle: boolean) {
  const groups: ReadingPoint[][] = []
  const partial: ReadingPoint[] = []
  let segment: ReadingPoint[] = []
  for (const p of points) {
    const last = segment[segment.length - 1]
    const valid = p.value != null && Number.isFinite(p.value) &&
      (!p.state || p.state === 'live' || p.state === 'active' || (showIdle && p.state === 'idle'))
    if (!valid || (last && p.ts - last.ts > maxGap)) {
      if (segment.length) groups.push(segment)
      segment = []
    }
    if (valid) segment.push(p)
    else if (p.state === 'partial' && p.value != null && Number.isFinite(p.value)) partial.push(p)
  }
  if (segment.length) groups.push(segment)
  return { groups, partial }
}
