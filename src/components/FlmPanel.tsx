import { useEffect, useState } from 'react'
import { confirm } from '@tauri-apps/plugin-dialog'
import { listen } from '@tauri-apps/api/event'
import { invokeApp } from '../lib/ipc'
import { useAppStore } from '../store'
import { flmPanelCopy } from '../i18n/flmPanelCopy'
import { useI18n } from '../i18n'
import { flmRole, useFlmCatalog } from '../fastflowlm'
import { formatSize } from '../utils/format'
import { Button, SelectInput, Surface, TextInput } from './ui'

type Device={device:string; utilization_percent:number|null; own_utilization_percent:number|null; memory_shared_bytes:number|null}
type Status={
  ready:boolean
  health:{model?:string|null}
  ps:{models?:{name:string}[];slots?:Record<string,unknown>}
  devices?:{devices?:Device[]; system_memory_available_bytes?:number; server?:{accelerator_busy:boolean;queued_requests:number}}
}
const pct=(v:number|null)=>v==null?'—':v.toFixed(1)+'%'

export function FlmLive({id}:{id:string}) {
  const copy=flmPanelCopy(useI18n().lang)
  const [status,setStatus]=useState<Status>()
  const [error,setError]=useState('')
  useEffect(()=>{
    let current=true
    let timer:ReturnType<typeof setTimeout>
    const update=async()=>{
      try {
        const next=await invokeApp<Status>('flm_status_snapshot',{instanceId:id})
        if(current) {
          setStatus(prev=>{
            const slots={...next.ps.slots}
            for (const k of ['embed','rerank']) if (next.ps.slots && !(k in slots) && prev?.ps.slots?.[k]) slots[k]=prev.ps.slots[k]
            return {...next,ps:{...next.ps,slots}}
          })
          setError('')
        }
      } catch(e) { if(current){setError(String(e));setStatus(undefined)} }
      finally { if(current) timer=setTimeout(update,4000) }
    }
    void update()
    return ()=>{current=false;clearTimeout(timer)}
  },[id])
  const tags = new Set((status?.ps.models??[]).map(m=>m.name).filter(m=>m && m!=='model-faker'))
  for(const role of ['asr','embed','decision','rerank']){
    const name=status?.ps.slots?.[role]
    if(typeof name==='string' && name) tags.add(name)
  }
  return <section data-testid="flm-live" className="grid min-w-0 gap-2 rounded-xl border border-ui-line p-3 text-xs text-ui-body">
    <strong>FastFlowLM · {status?.ready ? copy.ready : copy.pending}</strong>
    {error && <span className="break-words text-ui-warn">{error}</span>}
    {status && <>
      <div>{copy.resident} · {tags.size}</div>
      {[...tags].map(tag=><span className="break-all font-mono" key={tag}>{tag}</span>)}
      {(status.devices?.devices??[]).map(d=><div key={d.device} className="border-t border-ui-line pt-2">
        <b>{d.device.toUpperCase()} · {pct(d.utilization_percent)}</b>
        <div>{copy.proc} {pct(d.own_utilization_percent)} · {copy.mem} {d.memory_shared_bytes==null?'—':formatSize(d.memory_shared_bytes)}</div>
      </div>)}
      <div>{copy.queue} {status.devices?.server?.queued_requests??'—'} · {copy.available} {status.devices?.system_memory_available_bytes==null?'—':formatSize(status.devices.system_memory_available_bytes)}</div>
    </>}
  </section>
}

export function FlmLibrary(){
  const engines=useAppStore(s=>s.engines)
  const flm=engines.filter(e=>e.kind==='fastflowlm')
  const copy=flmPanelCopy(useI18n().lang)
  const [engine,setEngine]=useState('')
  const [open,setOpen]=useState(false)
  const [root,setRoot]=useState('')
  const [q,setQ]=useState('')
  const [mirror,setMirror]=useState(false)
  const [busy,setBusy]=useState('')
  const [notice,setNotice]=useState('')
  const [progress,setProgress]=useState<number>()
  const engineId=flm.find(e=>e.id===engine)?.id ?? flm[0]?.id ?? ''
  const catalog=useFlmCatalog(open?engineId:'',root)
  useEffect(()=>{
    if(!busy)return
    const unlisten=listen<{percent:number}>('flm-progress',event=>setProgress(event.payload.percent))
    return ()=>{void unlisten.then(f=>f())}
  },[busy])
  if(!flm.length)return null
  const act=async(action:string,tag='')=>{
    if(busy)return
    if(['remove','check','update','pull'].includes(action) && !await confirm(
      (copy.noticeConfirm)+'\n'+tag,
      {title:'FastFlowLM · '+action,kind:'warning'}))return
    setBusy(action);setNotice('');setProgress(undefined)
    try{
      const result=await invokeApp<{preview?:string;models?:{name:string;update?:{status?:string}}[]}>('flm_model_action',{action,tag,engineId,mirror,managed:!!root})
      setNotice(result.preview ?? (result.models?.length===0 ? (copy.empty) : result.models?.map(m=>m.name+' · '+m.update?.status).join('\n')) ?? (copy.done))
    }catch(error){setNotice(String(error))}
    finally{setBusy('');catalog.refresh()}
  }
  const filtered=catalog.models.filter(m=>(m.name+' '+flmRole(m)).toLowerCase().includes(q.toLowerCase()))
  return <Surface className="mb-4 p-4">
    <div className="flex flex-wrap items-center justify-between gap-3">
      <Button variant="secondary" onClick={()=>setOpen(!open)} aria-expanded={open}>FastFlowLM · {copy.catalog} {open?'−':'+'}</Button>
      {open && <span className="text-xs text-ui-muted">{catalog.loading?'…':filtered.length+' / '+catalog.models.length}</span>}
    </div>
    {open && <div className="mt-3 grid min-w-0 gap-3 text-sm text-ui-body">
      <div className="flex flex-wrap gap-2">
        <SelectInput aria-label="FastFlowLM" value={engineId} disabled={!!busy} onChange={ev=>{setEngine(ev.target.value);setRoot('')}}>{flm.map(en=><option key={en.id} value={en.id}>{en.name}</option>)}</SelectInput>
        <Button variant="secondary" disabled={!!busy||(!root&&!catalog.managedRoot)} onClick={()=>{setRoot(root?'':catalog.managedRoot??'');setNotice('')}}>{root?(copy.useShared):(copy.useOwned)}</Button>
        <Button variant="secondary" disabled={!!busy} onClick={()=>void act('updates')}>{copy.updates}</Button>
        {busy && <Button variant="danger" onClick={()=>void invokeApp('flm_cancel')}>{copy.cancel}</Button>}
      </div>
      <p className="break-all text-xs text-ui-muted">{root || (copy.shared)}</p>
      <div className="flex flex-wrap items-center gap-3">
        <TextInput value={q} onChange={ev=>setQ(ev.target.value)} placeholder={copy.search} />
        <label><input type="checkbox" disabled={!!busy} checked={mirror} onChange={ev=>setMirror(ev.target.checked)}/> ModelScope</label>
      </div>
      {busy && <span>{busy} · {progress==null?'…':progress.toFixed(1)+'%'}</span>}
      {(catalog.error||notice) && <pre role="status" className="max-h-36 overflow-auto whitespace-pre-wrap break-all text-xs">{catalog.error||notice}</pre>}
      <div className="max-h-80 overflow-auto">
      {filtered.map(m=><div key={m.name} className="flex flex-wrap items-center justify-between gap-2 border-t border-ui-line py-3">
        <div><strong>{m.name}</strong><div className="text-xs text-ui-muted">{flmRole(m)} · {m.backend || 'FLM'} · {m.size?formatSize(m.size):'—'} {m.base_model?' + '+m.base_model:''} {m.installed?'✓':''}</div></div>
        <div className="flex flex-wrap gap-2">
        <Button size="sm" variant="subtle" disabled={!!busy} onClick={()=>void act('preview',m.name)}>{copy.preview}</Button>
        {root && <>
          {!m.installed && <Button size="sm" disabled={!!busy} onClick={()=>void act('pull',m.name)}>{copy.pull}</Button>}
          {m.installed && m.can_update && <Button size="sm" disabled={!!busy||mirror} onClick={()=>void act('update',m.name)}>{copy.update}</Button>}
          {m.installed && <Button size="sm" variant="secondary" disabled={!!busy} onClick={()=>void act('check',m.name)}>{copy.check}</Button>}
          {m.installed && <Button size="sm" variant="danger" disabled={!!busy} onClick={()=>void act('remove',m.name)}>{copy.remove}</Button>}
        </>}
        </div>
      </div>)}
      </div>
    </div>}
  </Surface>
}
