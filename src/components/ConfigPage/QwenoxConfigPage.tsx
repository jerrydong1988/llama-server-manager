import { useState, useEffect, type ReactNode } from 'react'
import { open } from '@tauri-apps/plugin-dialog'
import { Eye, EyeOff, FolderOpen, Save } from 'lucide-react'
import { useAppStore } from '../../store'
import type { Instance, InstanceConfig, QwenoxConfig } from '../../store/types'
import { resolveEffectiveEngine } from '../../store/engineResolution'
import { invokeApp } from '../../lib/ipc'
import { configNumericIssue } from '../../validators'
import { inputFeedback } from '../../i18n/inputFeedback'
import { useI18n } from '../../i18n'
import { qwenoxCopy } from '../../i18n/qwenox'
import { getConfigPageLabels } from '../../i18n/configPageCopy'
import { Button, Surface, TextInput, SelectInput } from '../ui'
import { useQwenoxProfiles, QwenoxSource, QwenoxLive } from '../Qwenox'
import { ConfigInstanceTitle } from './ConfigInstanceTitle'
import { useConfigDraft } from './useConfigDraft'
import { useConfigSaveShortcut } from './useConfigSaveShortcut'
import { isEqualValue } from './configWorkspace'
import { BackToInstancesButton } from './BackToInstancesButton'

type Estimate={available:boolean;allowed:boolean;within_arena_budget:boolean;backend:string;device:string;required_gib:number;budget_gib:number;weights_gib:number;kv_gib:number;workspace_gib:number;reserve_gib:number;error?:string}
function Group({title,children}:{title:string;children:ReactNode}){
  return <section className="grid min-w-0 gap-4 p-5 sm:p-6 xl:grid-cols-[9rem_minmax(0,1fr)]">
    <h3 className="text-sm font-semibold text-ui-ink">{title}</h3>
    <div className="grid min-w-0 gap-4 sm:grid-cols-2 lg:grid-cols-3">{children}</div>
  </section>
}
const field='grid content-start gap-1.5 min-w-0 text-sm text-ui-body'
export function QwenoxConfigPage({instance}:{instance:Instance}){
  const {lang,t:translations}=useI18n()
  const t=qwenoxCopy(lang)
  const draft=useConfigDraft(instance.id)
  const save=useConfigSaveShortcut()
  const local=draft.local??instance.config
  const q=local.qwenox
  const issue=configNumericIssue(local)
  const inputError=issue==='invalidPort'?translations.instanceWorkspace.invalidPort:issue?inputFeedback(lang)[issue]:''
  const engines=useAppStore(s=>s.engines)
  const defaultId=useAppStore(s=>s.defaultEngineId)
  const engine=resolveEffectiveEngine(local,engines,defaultId)
  const list=useQwenoxProfiles(engine?.id??'')
  const running=instance.status==='running'
  const [busy,setBusy]=useState(false)
  const [reveal,setReveal]=useState(false)
  const [error,setError]=useState('')
  const [saved,setSaved]=useState(false)
  const [commands,setCommands]=useState<string[]>([])
  const [result,setResult]=useState<{config:InstanceConfig;estimate?:Estimate;error?:string}>()
  const current=result?.config===local?result:undefined
  const estimate=current?.estimate
  const gguf=local.model_path.toLowerCase().endsWith('.gguf')
  const total=q.kv_pool_mode==='auto'?local.ctx_size*local.parallel:q.kv_pool_tokens
  const change=(v:Partial<InstanceConfig>)=>{
    draft.editRevisionRef.current++
    setError('');setSaved(false);setCommands([])
    draft.setLocal(old=>old?{...old,...v,explicit_overrides:[]}:old)
  }
  const options=(v:Partial<QwenoxConfig>)=>change({qwenox:{...q,...v}})
  useEffect(()=>{
    if(inputError||!local.model_path||!engine||running)return
    let valid=true
    const timer=window.setTimeout(()=>{
      void invokeApp<Estimate>('qwenox_estimate',{config:local}).then(estimate=>{
        if(valid)setResult({config:local,estimate})
      }).catch(err=>{if(valid)setResult({config:local,error:String(err)})})
    },450)
    return ()=>{valid=false;window.clearTimeout(timer)}
  },[local,engine,running,inputError])
  const validate=async(persist:boolean)=>{
    if(inputError||running||draft.saveInFlightRef.current)return
    if(!engine){setError(t('missing'));return}
    setBusy(true);setSaved(false);setError('');draft.saveInFlightRef.current=true
    draft.setSaveStage('validating')
    const store=useAppStore.getState()
    const previous=store.instances.find(i=>i.id===instance.id)?.config
    try{
      const preview=await store.generateCommand(local,engine.exe,true)
      const split=preview.command.indexOf('--lsm-qwenox-api')
      if(split<=0)throw new Error(t('missing'))
      const quote=(parts:string[])=>parts.map(v=>JSON.stringify(v)).join(' ')
      setCommands([quote(preview.command.slice(0,split)),quote(preview.command.slice(split+1))])
      if(!persist)return
      const plan=estimate??await invokeApp<Estimate>('qwenox_estimate',{config:local})
      if(!plan.allowed||!plan.available)throw new Error(plan.error||t('unknown'))
      if(!plan.within_arena_budget&&!q.allow_over_budget)throw new Error(t('over'))
      const snapshot=useAppStore.getState().instances.find(i=>i.id===instance.id)
      if(!snapshot||snapshot.status==='running'||snapshot.config!==previous)throw new Error(t('failed'))
      draft.setSaveStage('persisting')
      store.updateInstance(instance.id,{config:local,port:local.port,model:local.model_path.split(/[\\/]/).pop()||local.alias})
      const promise=store.saveConfig()
      const submitted=useAppStore.getState().instances.find(i=>i.id===instance.id)?.config
      try{await promise}catch(err){
        const latest=useAppStore.getState().instances.find(i=>i.id===instance.id)?.config
        if(previous&&latest===submitted)store.updateInstance(instance.id,{config:previous,port:snapshot.port,model:snapshot.model})
        else if(previous&&latest)draft.setBaseline(latest,previous)
        throw err
      }
      draft.setBaseline(useAppStore.getState().instances.find(i=>i.id===instance.id)?.config??local,local)
      setSaved(true)
    }catch(err){setError(String(err))}
    finally{draft.saveInFlightRef.current=false;draft.setSaveStage(null);setBusy(false)}
  }
  save.current=()=>validate(true)
  const number=(label:string,value:number,set:(n:number)=>void,min=0,max=16777216)=>
    <label className={field}>{label}<TextInput type="number" min={min} max={max} value={value} onChange={e=>set(Number(e.target.value))}/></label>
  const checkedNumber=(label:string,value:number,set:(n:number)=>void,min:number,max:number)=>
    <label className={field}>{label}<TextInput type="number" min={min} max={max}
      value={Number.isNaN(value)?'':value} onChange={e=>set(e.target.valueAsNumber)}/></label>
  const flag=(label:string,value:boolean,set:(n:boolean)=>void)=>
    <label className="flex items-center gap-2 text-sm text-ui-body"><input type="checkbox" checked={value} onChange={e=>set(e.target.checked)}/>{label}</label>
  const select=(label:string,value:string,set:(s:string)=>void,choices:string[][])=>
    <label className={field}>{label}<SelectInput value={value} onChange={ev=>set(ev.target.value)}>{choices.map(([k,v])=><option key={k} value={k}>{v||k}</option>)}</SelectInput></label>
  const file=(label:string,value:string,set:(path:string)=>void,directory=false)=>{
    const pick=async()=>{try{
      const picked=await open({directory,multiple:false,filters:directory?undefined:[{name:'HGN / GGUF',extensions:['hgn','gguf']}]})
      if(typeof picked==='string')set(picked)
    }catch(err){setError(String(err))}}
    return <div className={field+' col-span-full'}><label>{label}
      <span className="mt-1 flex min-w-0 gap-2"><TextInput aria-label={label} className="min-w-0 flex-1" value={value} title={value} placeholder={t('optional')} onChange={event=>set(event.target.value)}/>
        <Button variant="secondary" size="icon" aria-label={t('browse')+' '+label} onClick={()=>void pick()}><FolderOpen size={16}/></Button>
      </span></label></div>
  }
  return <div className="config-bench"><div className="console-page min-w-0 space-y-4" data-workspace="config" data-testid="qwenox-config-page">
    <header className="console-heading-row">
      <div className="min-w-0">
        <ConfigInstanceTitle instance={instance} disabled={busy} title={t('title')+' · '+instance.name}/>
        <p className="mt-1 truncate text-sm text-ui-muted">{engine?engine.name+' · '+engine.version:t('missing')}</p>
      </div>
      <div className="console-action-row">
        {!isEqualValue(local,draft.baseline??instance.config)&&<span className="text-xs text-ui-warn">{getConfigPageLabels(lang).unsavedChanges}</span>}
        <BackToInstancesButton disabled={busy}/>
        <Button size="toolbar" disabled={!engine||busy||running||!!inputError} onClick={()=>void validate(false)} icon={<Eye size={16}/>}>{t('preview')}</Button>
        <Button size="toolbar" variant="primary" disabled={!engine||busy||running||!!inputError} onClick={()=>void validate(true)} icon={<Save size={16}/>}>{t('save')}</Button>
      </div>
    </header>
    {running&&<Surface className="p-4"><p className="mb-3 text-sm text-ui-warn">{t('run')}</p><QwenoxLive id={instance.id}/></Surface>}
    {(inputError||error)&&<p className="break-words text-sm text-ui-danger" role="alert">{inputError||error}</p>}
    {saved&&<p className="text-sm text-ui-positive" role="status">{t('saved')}</p>}
    {commands.map((command,i)=><div key={i} className="min-w-0 space-y-1"><h3 className="text-xs text-ui-muted">{i?t('http'):t('process')}</h3><pre className="max-h-40 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-ui-inset p-3 text-xs text-ui-ink">{command}</pre></div>)}
    <Surface><fieldset data-engine-editor className="min-w-0 divide-y divide-ui-line disabled:opacity-60" disabled={running||busy}>
      <Group title={t('source')}>
        <div className="col-span-full"><QwenoxSource catalog={list} model={local.model_path} value={list.profiles.find(p=>p.model_path===local.model_path)?.name??''}
          change={(name,path)=>{
            const p=list.profiles.find(v=>v.name===name)
            if(p)change({...p,name:local.name,alias:local.alias||p.alias})
            else change({model_path:path,mmproj_path:'',qwenox:{...q,tokenizer_path:'',mtp_path:'',ngram_path:'',overlay_path:'',allow_over_budget:false}})
          }}/></div>
        {select(t('family'),q.family,v=>options({family:v,rope_factor:1}),[['35b','Qwen4-35B-A3B'],['flash','Qwen3.8 Flash Next']])}
        <label className={field}>{t('apiModel')}<TextInput value={q.api_model} placeholder={t('fallback')} onChange={ev=>options({api_model:ev.target.value})}/></label>
        <label className={field}>{t('alias')}<TextInput value={local.alias} onChange={ev=>change({alias:ev.target.value})}/></label>
        {!gguf&&file(t('tokenizer'),q.tokenizer_path,v=>options({tokenizer_path:v}),true)}
        {!gguf&&file(t('ngram'),q.ngram_path,v=>options({ngram_path:v}))}
        {!gguf&&file(t('overlay'),q.overlay_path,v=>options({overlay_path:v}))}
        {file(t('draft'),q.mtp_path,v=>options({mtp_path:v}))}
        {file(t('vision'),local.mmproj_path,v=>change({mmproj_path:v}))}
      </Group>
      <Group title={t('capacity')}>
        {checkedNumber(t('ctx'),local.ctx_size,v=>change({ctx_size:v}),1024,1048576)}
        {number(t('parallel'),local.parallel,v=>change({parallel:v}),1,8)}
        {number(t('chunk'),q.prefill_chunk,v=>options({prefill_chunk:v}))}
        {select(t('mode'),q.kv_pool_mode,v=>options({kv_pool_mode:v,kv_pool_tokens:Number.isFinite(total)?total:q.kv_pool_tokens}),[['auto',t('auto')],['shared',t('share')]])}
        {q.kv_pool_mode==='shared'?number(t('pool'),total,v=>options({kv_pool_tokens:v}),Number.isFinite(local.ctx_size)?local.ctx_size:1024):<div className={field}>{t('pool')}<span className="py-2 tabular-nums text-ui-ink">{Number.isFinite(total)?total.toLocaleString():'—'} tokens</span></div>}
        {q.family==='flash'&&number(t('scale'),q.rope_factor,v=>options({rope_factor:v}),1,16)}
        {!running&&!inputError&&<div aria-live="polite" className="col-span-full space-y-2 text-sm text-ui-body">
          {estimate?.available?<><div className="flex flex-wrap items-baseline justify-between gap-2"><strong className="text-ui-ink">{t('estimate')} · {estimate.device}</strong>
            <span className="tabular-nums">{estimate.required_gib.toFixed(2)} / {estimate.budget_gib.toFixed(2)} GiB</span></div>
            <progress className="block h-2 w-full" aria-label={t('estimate')} max={estimate.budget_gib} value={Math.min(estimate.budget_gib,estimate.required_gib)}/>
            <div className="flex flex-wrap gap-x-5 gap-y-1 text-xs tabular-nums text-ui-muted">{[t('weights'),'KV',t('work'),t('reserve')].map((v,i)=><span key={v}>{v} {[estimate.weights_gib,estimate.kv_gib,estimate.workspace_gib,estimate.reserve_gib][i].toFixed(2)} GiB</span>)}</div>
            {!estimate.allowed&&<p className="text-ui-danger">{estimate.error}</p>}
            {!estimate.within_arena_budget&&<p className="text-ui-warn">{t('over')}</p>}
          </>:<p className="break-words text-ui-muted">{current?.error||estimate?.error||(!engine?t('missing'):t('loading'))}</p>}
          {(!estimate?.within_arena_budget||q.allow_over_budget)&&flag(t('authorize'),q.allow_over_budget,v=>options({allow_over_budget:v}))}
        </div>}
      </Group>
      <Group title={t('cache')}>
        {select(t('drafter'),q.drafter,v=>options({drafter:v}),[['auto',t('autoEngine')],['chain'],['mtp','MTP']])}
        {number(t('mtp'),q.mtp_gamma,v=>options({mtp_gamma:v}),0,8)}
        {number(t('maxImages'),q.max_images,v=>options({max_images:v}),1,64)}
        {number(t('ram'),q.ram_checkpoints,v=>options({ram_checkpoints:v}))}
        {number(t('disk'),q.disk_cache_gib,v=>options({disk_cache_gib:v}))}
        {flag(t('token'),q.token_cache,v=>options({token_cache:v}))}
        {gguf&&select(t('native'),q.gguf_native,v=>options({gguf_native:v}),[['bf16','BF16'],['1','Mixed'],['0','Q8G32']])}
        {gguf&&flag(t('router'),q.router_q8,v=>options({router_q8:v}))}
      </Group>
      <Group title={t('address')}>
        {checkedNumber(t('apiPort'),local.port,v=>change({port:v}),1,65535)}
        {checkedNumber(t('enginePort'),q.engine_port,v=>options({engine_port:v}),0,65535)}
        {number(t('timeout'),q.startup_timeout_seconds,v=>options({startup_timeout_seconds:v}),30,86400)}
        <div className={field+' col-span-full'}><label>{t('key')}<span className="mt-1 flex gap-2">
          <TextInput type={reveal?'text':'password'} autoComplete="new-password" className="min-w-0 flex-1" value={local.api_key} onChange={ev=>change({api_key:ev.target.value})}/>
          <Button size="icon" variant="subtle" aria-label={reveal?t('hide'):t('reveal')} onClick={()=>setReveal(!reveal)}>{reveal?<EyeOff size={16}/>:<Eye size={16}/>}</Button>
        </span></label><p className="text-xs text-ui-muted">{t('private')}</p></div>
      </Group>
    </fieldset></Surface>
  </div></div>
}
