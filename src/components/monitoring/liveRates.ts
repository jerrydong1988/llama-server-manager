import { useEffect, useSyncExternalStore } from 'react'
import { invokeApp } from '../../lib/ipc'
import { useAppStore } from '../../store'
import type { InferenceRate, Instance, LiveInference, MonitoringFrame } from '../../store/types'
import { freshInferenceRate, unavailableRate } from './inferenceThroughput'

// Keep sub-second updates out of the global timeline reducer and SQLite.
// Only components showing a live number subscribe to this small latest-value cache.
export type LiveSnapshot = ReadonlyMap<string, LiveInference>
const empty: LiveSnapshot = new Map()
let current: LiveSnapshot = empty
let unavailable = false
const listeners = new Set<() => void>()
const subscribe = (fn: () => void) => {
  listeners.add(fn)
  return () => { listeners.delete(fn) }
}
const notify = (next: LiveSnapshot, offline = false) => {
  if (current === next && unavailable === offline) return
  current = next
  unavailable = offline
  listeners.forEach(fn => fn())
}
export const useLiveRates = () => useSyncExternalStore(subscribe, () => current)
export const useLiveUnavailable = () => useSyncExternalStore(subscribe, () => unavailable)

export function useLiveSampling(enabled: boolean) {
  useEffect(() => {
    if (!enabled) return
    let disposed = false
    let busy = false
    let timer: number | undefined
    const poll = async () => {
      if (disposed || busy || document.hidden) return
      busy = true
      let interval = 3000
      try {
        const rows = await invokeApp<LiveInference[] | null>('get_live_inference')
        if (disposed || document.hidden) return
        if (!Array.isArray(rows)) {
          notify(empty, true)
          return
        }
        const state = useAppStore.getState()
        const active = rows.filter(row => {
          const instance = state.instances.find(item => item.id === row.instanceId)
          return !!instance && matches(instance, state.monitoringCurrentByInstance[row.instanceId], row, Date.now())
        })
        const fast = active.some(row => row.inference.decode.source === 'engine' || row.inference.prefill.source === 'engine'
          || (row.inference.tasks.length > 0 && state.instances.some(i => i.id === row.instanceId && i.config.engine_kind === 'llama_cpp')))
        interval = fast ? 220 : active.some(row => row.inference.tasks.length || row.streams.length || row.flm) ? 300 : 900
        notify(active.length ? new Map(active.map(row => [row.instanceId, row])) : empty)
      } catch {
        if (!disposed) notify(empty, true)
      } finally {
        busy = false
        if (!disposed && !document.hidden) timer = window.setTimeout(poll, interval)
      }
    }
    const visibility = () => {
      window.clearTimeout(timer)
      if (document.hidden) notify(empty)
      else void poll()
    }
    document.addEventListener('visibilitychange', visibility)
    void poll()
    return () => {
      disposed = true
      window.clearTimeout(timer)
      document.removeEventListener('visibilitychange', visibility)
      notify(empty)
    }
  }, [enabled])
}

function matches(instance: Instance, frame: MonitoringFrame | undefined, row: LiveInference, now: number) {
  if (instance.status !== 'running' || (instance.pid && instance.pid !== row.pid)
    || row.ts < (instance.startTime ?? 0) || row.ts > now + 1000 || now - row.ts > 2000) return false
  if (frame?.sessionId && row.sessionId && frame.sessionId !== row.sessionId) return false
  return (!frame || frame.workload === 'inference') && !instance.config.embedding && !instance.config.reranking
}

export function liveFor(data: LiveSnapshot, instance: Instance | null | undefined, frame: MonitoringFrame | null | undefined, now: number) {
  const row = instance && data.get(instance.id)
  return row && matches(instance, frame ?? undefined, row, now) ? row : undefined
}

// A Gufo progress-only stream may linger for a short time after a slot
// begins decoding. Don't combine that old phase with the new one.
export function currentStreams(view?: LiveInference) {
  if (!view) return []
  const { tasks } = view.inference
  if (tasks.length === 1 && view.streams.length === 1 && tasks[0].phase === 'decode'
    && view.streams[0].decode == null && view.streams[0].decodeAverage == null) return []
  return view.streams
}

// The component clock ticks once per second. Use the newer sample's own clock
// when validating the short-lived snapshot, never advance historical buckets.
export function liveRate(view: LiveInference | undefined, phase: 'decode' | 'prefill', fallback: InferenceRate, now: number): InferenceRate {
  if (!view) return fallback
  const native = freshInferenceRate(view.inference[phase], Math.max(now, view.ts))
  if (native.source === 'engine' && native.state === 'live') return native
  if (phase === 'decode' && native.source === 'flm' && view.flm?.generating && view.flm.output
    && native.state === 'live' && view.ts - view.flm.output.ts <= 1750) {
    return { ...native, estimated: true }
  }
  const streams = currentStreams(view)
  if (!streams.length) return native
  const known = streams.filter(row => row[phase] != null && Number.isFinite(row[phase]) && row[phase]! >= 0)
  // Routed and slot observations may refer to the same work. Never sum them.
  const expected = Math.max(streams.length, native.expected)
  // Prefer the engine clock when one request supplies fresh streaming deltas.
  // When concurrent, the native view covers direct and routed work together.
  if ((native.state === 'live' || native.state === 'partial')
    && (expected > 1 || !known.length || view.ts - known[0].ts > 750)) return native
  if (!known.length) {
    const other = phase === 'decode' ? 'prefill' : 'decode'
    if (native.state !== 'idle' || streams.every(row => row[other] != null)) return native
    return { ...unavailableRate(), state: 'sampling' }
  }
  return {
    source: 'stream', value: known.reduce((sum, row) => sum + row[phase]!, 0),
    estimated: known.some(row => row.estimated),
    covered: known.length, expected, state: known.length === expected ? 'live' : 'partial',
    sampledAt: Math.min(...known.map(row => row.ts)), windowMs: null,
  }
}
