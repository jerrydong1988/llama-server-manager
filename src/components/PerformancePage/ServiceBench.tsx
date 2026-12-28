import { useRef, useState } from 'react'
import { invokeApp } from '../../lib/ipc'
import { operationCopy } from '../../i18n/operationCopy'
import { loadLocal, observe, saveLocal, selectedEngine, useExecution } from '../../servicePlans'
import type { Instance } from '../../store/types'
import { Button } from '../ui'

type Case = 'short' | 'long' | 'pair'
type Measurement = {elapsed_ms:number;input:number|null;output:number|null;cached:number|null;decode:number|null;prefill:number|null;ttft_ms:number|null;accepted:number|null;proposed:number|null}
type Result = {key:string; stamp:number; build:string; gpu:number|null; rows:{kind:Case; sample:Measurement}[]}
const fmt=(x:number|null|undefined)=>x==null?'—':x.toFixed(1)
const historyKey='bench.1'
function history(){
  const previous=loadLocal<Result[]>(historyKey,[])
  return Array.isArray(previous)?previous.filter(r=>r && Array.isArray(r.rows)).slice(-2):[]
}
function comparable(a:Result,b:Result){
  return !!a.key && a.key===b.key && a.rows.length===b.rows.length && a.rows.every((r,i)=>{
    const y=b.rows[i]
    return r.kind===y.kind && r.sample.input!=null && r.sample.input===y.sample.input && r.sample.cached!=null && r.sample.cached===y.sample.cached && r.sample.output===y.sample.output
  })
}

export function ServiceBench({instance,lang}:{instance:Instance|null;lang:string}) {
  const l=operationCopy(lang)
  const [runs,setRuns]=useState(history)
  const [phase,setPhase]=useState('')
  const [error,setError]=useState('')
  const [parallel,setParallel]=useState(false)
  const cancelled=useRef(false)
  const executing=useExecution(s=>s.busy)
  const valid=instance?.status==='running' && !['fastflowlm','qwenox'].includes(instance.config.engine_kind) &&
    !instance.config.embedding && !instance.config.reranking && instance.config.launch_mode==='managed'
  async function measure(){
    if(phase || !instance || !valid || executing || useExecution.getState().busy)return
    cancelled.current=false
    setPhase(l.warm);setError('')
    try {
      const source=await observe(instance.id)
      if(!source.ready || source.busy===true || cancelled.current) throw new Error(l.conflict)
      if(source.model!==instance.config.model_path || (instance.pid!=null&&source.pid!==instance.pid)) throw new Error(l.conflict)
      const engine=selectedEngine(instance.config)
      const measureCase=(scenario:Case|'warm')=>invokeApp<Measurement[]>('service_benchmark',{
        instanceId:instance.id,pid:source.pid,started:source.started,scenario,
      })
      await measureCase('warm')
      const rows:Result['rows']=[]
      const cases:Case[]=parallel?['short','long','pair']:['short','long']
      let peak:number|null=null
      for(const kind of cases) {
        if(cancelled.current||useExecution.getState().busy)throw new Error(l.cancelled)
        setPhase(l[kind])
        const samples=await measureCase(kind)
        for(const sample of samples) rows.push({kind,sample})
        const gpu=await invokeApp<{vram_used_mb?: number|null}>('get_system_metrics',{instanceId:instance.id}).catch(()=>null)
        if(gpu?.vram_used_mb!=null)peak=Math.max(peak??0,gpu.vram_used_mb)
      }
      if(cancelled.current)throw new Error(l.cancelled)
      const build=[engine?.version,engine?.capabilities?.executableFingerprint?.slice(0,12)].filter(Boolean).join(' · ') || l.unknown
      const next=[...history(),{build,stamp:Date.now(),key:source.comparison,rows,gpu:peak}].slice(-2)
      saveLocal(historyKey,next)
      setRuns(next)
    }catch(e){setError(String(e))}
    finally{setPhase('')}
  }
  const matched=runs.length===2 && comparable(runs[0],runs[1])
  return <details className="console-surface rounded-lg border border-ui-line px-4 text-sm" data-testid="service-bench">
    <summary className="cursor-pointer py-3 font-medium">{l.bench} · {l.recent}</summary>
    <p className="text-xs text-ui-muted">{l.benchHint}</p>
    <div className="my-3 flex flex-wrap items-center gap-3">
      <label><input type="checkbox" checked={parallel} disabled={!!phase} onChange={e=>setParallel(e.target.checked)}/> {l.pair}</label>
      <Button size="sm" disabled={!!phase||!valid||executing} onClick={()=>void measure()}>{phase||l.sample}</Button>
      {!valid && <span className="text-xs text-ui-muted">{l.invalid}</span>}
      {phase && <Button size="sm" onClick={()=>{cancelled.current=true}}>{l.cancel}</Button>}
      {!!runs.length&&<Button size="sm" disabled={!!phase} onClick={()=>{try{saveLocal(historyKey,[]);setRuns([])}catch{setError(l.saveFailed)}}}>{l.clear}</Button>}
    </div>
    {error && <p className="pb-2 text-ui-danger" role="alert">{error}</p>}
    {runs.length===2 && <p className="mb-3 text-xs text-ui-warn">{matched?l.comparable:l.different}</p>}
    {runs.map((r,j)=><div key={r.stamp} className="mb-3 overflow-x-auto text-xs">
      <b>{new Date(r.stamp).toLocaleString(lang)} · {r.build} · GPU {fmt(r.gpu)} MiB</b>
      <table className="mt-2 w-full whitespace-nowrap text-left tabular-nums"><thead><tr>
        {['',l.wall+' ms','TTFT ms','In / Out','Cache','Prefill tok/s','Decode tok/s','Draft','Δ ms'].map(k=><th key={k} className="p-1">{k}</th>)}
      </tr></thead><tbody>{r.rows.map(({kind,sample:m},i)=><tr key={i} className="border-t border-ui-line">
        {[l[kind],m.elapsed_ms,fmt(m.ttft_ms),(m.input??'—')+' / '+(m.output??'—'),m.cached??'—',fmt(m.prefill),fmt(m.decode),
          m.proposed && m.accepted!=null ? m.accepted+'/'+m.proposed : '—',
          matched && j===1 ? m.elapsed_ms-runs[0].rows[i].sample.elapsed_ms : '—'].map((v,n)=><td className="p-1" key={n}>{v}</td>)}
      </tr>)}</tbody></table>
    </div>)}
  </details>
}
