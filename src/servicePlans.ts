import { create } from 'zustand'
import { invokeApp } from './lib/ipc'
import { useAppStore } from './store'
import { resolveEffectiveEngine } from './store/engineResolution'
import type { Instance, InstanceConfig, ModelInfo } from './store/types'
import { operationCopy } from './i18n/operationCopy'
import { pathsEqual } from './utils/path'

export type Choices = Record<string, 'on' | 'off'>
export type Group = { name: string; choices: Choices }
type Step = { id: string; action: 'keep' | 'stay' | 'start' | 'stop' | 'restart' | 'missing'; instance?: Instance }
export interface Reading {
  pid: number; started: number; comparison: string; ready: boolean; busy: boolean | null; guard: unknown | null
  vision: boolean | null; slots: number | null; context: number | null; model: string; engine: string; alias: string
  settings?: Partial<InstanceConfig> | null
}

export function loadLocal<T>(key: string, empty: T): T {
  try { return JSON.parse(localStorage.getItem('lsm.ops.1.' + key) ?? 'null') ?? empty } catch { return empty }
}
export function saveLocal(key: string, data: unknown) {
  localStorage.setItem('lsm.ops.1.' + key, JSON.stringify(data))
}

export function planFor(instances: Instance[], choices: Choices, restart?: string): Step[] {
  return Object.entries(choices).map(([id, wanted]) => {
    const instance = instances.find(i => i.id === id)
    const running = instance?.status === 'running'
    const action = !instance || !['on','off'].includes(wanted) ? 'missing' :
      id === restart && running ? 'restart' : wanted === 'on' ? (running ? 'keep' : 'start') : running ? 'stop' : 'stay'
    return { id, instance, action }
  })
}
export function fileFootprint(c: InstanceConfig, models: ModelInfo[]) {
  if (c.engine_kind !== 'gufo' || c.embedding || c.reranking) return null
  const g = c.gufo
  const extra = g.speculative === 'mtp' ? g.mtp_model : g.speculative === 'dflash2' ? g.dflash_model :
    g.speculative === 'dspark' ? g.dspark_model : ''
  const paths = new Set([c.model_path,c.mmproj_path,extra ?? ''].filter(Boolean))
  let total = 0
  if (!c.model_path) return null
  for (const p of paths) {
    const m = models.find(item => pathsEqual(item.path, p))
    if (!m?.size) return null
    total += m.size
  }
  return total
}

export async function observe(id: string) {
  const result = await invokeApp<Reading>('service_observation', { instanceId: id })
  if (result.ready && result.settings && result.settings.gufo) {
    try { saveLocal('ready.' + id, { engine: result.engine, settings: result.settings, time: Date.now() }) } catch { /* optional */ }
  }
  return result
}
const state = useAppStore.getState
export function selectedEngine(c: InstanceConfig) {
  return resolveEffectiveEngine(c, state().engines, state().defaultEngineId)
}

type Execution = { message: string; busy: boolean; cancel: boolean; steps: string[] }
export const useExecution = create<Execution>(() => ({ message: '', busy: false, cancel: false, steps: [] }))
const update = useExecution.setState
export const cancelPlan = () => update({ cancel: true })
const delay = () => new Promise(resolve => setTimeout(resolve, 1100))
type Labels = ReturnType<typeof operationCopy>
function check(step: Step, labels: Labels, running: boolean) {
  if (useExecution.getState().cancel) throw new Error(labels.cancelled)
  const current = state().instances.find(i => i.id === step.id)
  if (!current || !step.instance || state().instanceLifecycle[step.id] ||
    JSON.stringify(step.instance.config) !== JSON.stringify(current.config) ||
    (current.status === 'running') !== running || (running && current.pid !== step.instance.pid)) throw new Error(labels.conflict)
  return current
}

export function idleProgress(previous: { key: string; since: number; at: number } | null, r: Reading, now: number) {
  if (!r.ready || r.busy !== false || !r.guard) return null
  const key = JSON.stringify(r.guard)
  return { key, since: previous && previous.key === key && now - previous.at < 10_000 ? previous.since : now, at: now }
}

async function waitStop(step: Step, l: Labels, minutes: number, initial: Reading) {
  let since: ReturnType<typeof idleProgress> = null
  const deadline = performance.now() + (minutes ? minutes + 1440 : 15) * 60000
  for (;;) {
    check(step,l,true)
    const r = await observe(step.id)
    const now = performance.now()
    if (r.pid !== initial.pid || r.started !== initial.started) throw new Error(l.conflict)
    if (now > deadline) throw new Error(l.timeout)
    if (r.busy == null || (r.busy === false && !r.guard)) throw new Error(l.unsampled)
    since = idleProgress(since,r,now)
    const remaining = Math.max(0, Math.max(minutes*60000,1000) - (since ? now - since.since : 0))
    update({ message: l.wait + ' · ' + step.instance!.name + (since ? ' · ' + Math.ceil(remaining/1000) + ' s' : '') })
    if (since && !remaining) {
      check(step,l,true)
      await invokeApp('stop_idle_service',{ instanceId:step.id,guard:r.guard })
      const latest = state().instances.find(i=>i.id===step.id)
      if (latest?.status==='running' && latest.pid===step.instance?.pid) {
        state().updateInstance(step.id,{status:'stopped',pid:undefined,healthCheck:'pending'})
      }
      return
    }
    await delay()
  }
}

export async function runPlan(steps: Step[], lang: string, minutes = 0, pending?: {
  config: InstanceConfig; saved: (config:InstanceConfig)=>void
}) {
  if (useExecution.getState().busy) return
  const l = operationCopy(lang)
  const append = (s:string) => update(v=>({steps:[...v.steps,s]}))
  update({ busy:true, message:l.preview, steps:[], cancel:false })
  try {
    if (steps.some(s=>s.action==='missing')) throw new Error(l.missing)
    const stops=steps.filter(s=>s.action==='stop'||s.action==='restart')
    const starts=steps.filter(s=>s.action==='start'||s.action==='restart')
    const ports = new Set(state().instances.filter(i=>i.status==='running' && !stops.some(s=>s.id===i.id)).map(i=>i.config.port))
    const checked = new Map<string, Reading>()
    for(const s of starts) {
      const original=check(s,l,s.action==='restart').config
      const c=pending?.config??original
      if(pending && (steps.length!==1 || s.action!=='restart' || c.id!==s.id || c.engine_id!==original.engine_id)) throw new Error(l.conflict)
      const engine=selectedEngine(c)
      if (!engine || ports.has(c.port)) throw new Error(l.conflict)
      if (!stops.some(item=>item.instance?.config.port===c.port) &&
          !await invokeApp<boolean>('check_port',{port:c.port,host:c.host})) throw new Error(l.conflict)
      ports.add(c.port)
      const cmd=await state().generateCommand(c,engine.exe,true)
      if(cmd.unavailableModel || cmd.unsupportedFlags?.length) throw new Error(l.blocked)
    }
    for (const s of steps) {
      if (s.action==='keep'||s.action==='stay') check(s,l,s.action==='keep')
    }
    for (const s of stops) {
      check(s,l,true)
      const r=await observe(s.id)
      if (r.busy == null || (s.instance?.pid != null && s.instance.pid!==r.pid)) throw new Error(l.unsampled)
      checked.set(s.id,r)
    }
    for(const s of stops) {
      await waitStop(s,l,minutes,checked.get(s.id)!)
      append(l.stop+' · '+s.instance!.name)
    }
    for(const s of starts) {
      let inst=check(s,l,false)
      if (pending) {
        const before=inst.config
        state().updateInstance(s.id,{config:pending.config})
        const submitted=state().instances.find(i=>i.id===s.id)?.config
        try {await state().saveConfig()} catch(e) {
          if (state().instances.find(i=>i.id===s.id)?.config===submitted) state().updateInstance(s.id,{config:before})
          throw e
        }
        const persisted=state().instances.find(i=>i.id===s.id)
        if(!persisted || JSON.stringify(persisted.config)!==JSON.stringify(pending.config)) throw new Error(l.conflict)
        pending.saved(persisted.config)
        inst=persisted
      }
      update({message:l.load+' · '+inst.name})
      if (useExecution.getState().cancel) throw new Error(l.cancelled)
      await state().startInstance(s.id)
      const until=performance.now()+1000*(inst.config.engine_kind==='gufo' ? inst.config.gufo.startup_timeout_seconds ?? 300 : 300)
      while(true) {
        if(useExecution.getState().cancel) throw new Error(l.cancelled)
        if(performance.now()>until) throw new Error(l.timeout)
        if(state().instances.find(i=>i.id===s.id)?.status!=='running') throw new Error(l.failed)
        const result=await observe(s.id)
        if(result.ready) break
        await delay()
      }
      append(l.ready+' · '+inst.name)
    }
    update({message:l.finish})
    return true
  } catch (error) {
    update({message:useExecution.getState().cancel ? l.cancelled : l.failed+' '+String(error)})
    return false
  } finally { update({busy:false}) }
}
