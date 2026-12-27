import { useState } from 'react'
import { useAppStore } from '../../store'
import { invokeApp } from '../../lib/ipc'
import { operationCopy } from '../../i18n/operationCopy'
import { fileFootprint, loadLocal } from '../../servicePlans'
import { defaultInstanceConfig } from '../../store/defaults'
import type { GgufMetadataSummary, InstanceConfig, TelemetrySessionSummary } from '../../store/types'
import { Button } from '../ui'
import { pathsEqual } from '../../utils/path'

const keys = ['gufo','model_path','mmproj_path','embedding','reranking','ctx_size','n_predict','temp','top_p','top_k','min_p','seed','repeat_penalty','repeat_last_n','presence_penalty','frequency_penalty'] as const
type Saved={time:number;engine:string;settings:Partial<InstanceConfig>}
const gib=(bytes:number|null|undefined)=>bytes==null?'—':(bytes/1073741824).toFixed(2)+' GiB'
const changed = (c:InstanceConfig, ref:Partial<InstanceConfig>)=>[
  ...keys.filter(k=>k!=='gufo'&&ref[k]!==undefined&&c[k]!==ref[k]),
  ...Object.keys(c.gufo).filter(k=>{
    const name=k as keyof typeof c.gufo
    return name!=='trace_requests'&&ref.gufo?.[name]!==undefined&&ref.gufo[name]!==c.gufo[name]
  }),
]

export function GufoReview({config:c,edit,lang}:{config:InstanceConfig;edit:(d:Partial<InstanceConfig>)=>void;lang:string}){
  const l=operationCopy(lang)
  const models=useAppStore(s=>s.models)
  const system=useAppStore(s=>s.sysMetrics)
  const [saved]=useState(()=>loadLocal<Saved|null>('ready.'+c.id,null))
  const [details,setDetails]=useState<{path:string;peak:number|null;summary:GgufMetadataSummary}>()
  const [busy,setBusy]=useState(false)
  const [error,setError]=useState('')
  const restore=saved?.settings?.gufo && pathsEqual(c.engine_id,saved.engine)?saved.settings:null
  const differences=restore?changed(c,restore):[]
  const defaults=changed(c,defaultInstanceConfig()).filter(key=>!['model_path','mmproj_path','embedding','reranking'].includes(key))
  const files=fileFootprint(c,models)
  const free=system?.system_memory_total_mb!=null && system.system_memory_used_mb!=null ?
    Math.max(0,system.system_memory_total_mb-system.system_memory_used_mb)*1048576:null
  const active=details?.path===c.model_path?details:null
  const dim=active?.summary.capabilities?.kv_bytes_per_token_f16
  const head=active?.summary.capabilities?.embedded_mtp_tensor
  const stream=c.gufo.stream_experts===true||(['nemochonk_nano','deepseek41'].includes(c.gufo.model_family)&&c.gufo.stream_experts!==false)
  const kv=dim && c.ctx_size>0 ? dim*c.ctx_size*c.gufo.sessions : null
  const estimate=files && kv && !stream ? files+kv : null
  async function inspect(){
    setBusy(true);setError('')
    try{
      const [summary,sessions]=await Promise.all([
        invokeApp<GgufMetadataSummary>('inspect_gufo_model',{path:c.model_path}),
        invokeApp<TelemetrySessionSummary[]>('list_telemetry_sessions',{limit:200}).catch(()=>[] as TelemetrySessionSummary[]),
      ])
      const peak=sessions.filter(r=>r.instance_id===c.id && pathsEqual(r.engine_id,c.engine_id)&&pathsEqual(r.model_path,c.model_path)&&r.peak_vram_mb>0)
        .sort((a,b)=>b.started_at-a.started_at)[0]?.peak_vram_mb
      setDetails({summary,path:c.model_path,peak:peak?peak*1048576:null})
    }catch(e){setError(String(e))}
    finally{setBusy(false)}
  }
  function restoreDraft(){
    if(!restore?.gufo) return
    const patch=Object.fromEntries(keys.filter(k=>k!=='gufo'&&restore[k]!==undefined).map(k=>[k,restore[k]]))
    edit({...patch,gufo:{...c.gufo,...restore.gufo,trace_requests:c.gufo.trace_requests}})
  }
  return <div className="px-5 text-sm sm:px-6">
    <details className="py-3">
      <summary className="cursor-pointer font-medium">{l.edited} · {defaults.length}</summary>
      <p className="mt-2 break-all text-xs text-ui-muted">{defaults.join(' · ')||'—'}</p>
      {restore && saved && <div className="mt-2 space-y-2 border-t border-ui-line pt-2">
        <p>{l.previous} · {new Date(saved.time).toLocaleString(lang)}</p>
        <p className="break-all text-xs text-ui-muted">{differences.join(' · ')||'—'}</p>
        <Button size="sm" disabled={!differences.length} onClick={restoreDraft}>{l.restore}</Button>
      </div>}
    </details>
    {!c.embedding && !c.reranking && <details className="border-t border-ui-line py-3">
      <summary className="cursor-pointer font-medium">{l.memory} · {l.files} {gib(files)} · {l.free} {gib(free)}</summary>
      <p className="my-2 text-xs text-ui-muted">{l.note} {stream && l.stream}</p>
      <Button size="sm" disabled={busy||!c.model_path} onClick={()=>void inspect()}>{busy?l.limit:l.inspectModel}</Button>
      {error&&<p className="break-all text-ui-warn">{error}</p>}
      {active&&<div className="mt-2 space-y-1 text-xs leading-5">
        {head!=null && c.gufo.model_family==='qwen4_35b_a3b' && <p>{head?l.verifiedHead:l.noHead}</p>}
        <p>{l.peak} · {gib(active.peak)}</p>
        <p>{l.approx}</p>
        <p>{l.estimated} · {c.ctx_size.toLocaleString()} × {c.gufo.sessions} · KV {gib(kv)}</p>
        {estimate!=null&&<p className={free!=null&&estimate>free?'text-ui-warn':''}>{l.files} + KV ≈ {gib(estimate)} {free!=null&&estimate>free&&l.under}</p>}
      </div>}
    </details>}
  </div>
}
