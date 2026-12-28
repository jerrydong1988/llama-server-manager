import { useEffect, useState } from 'react'
import { open } from '@tauri-apps/plugin-dialog'
import { FolderOpen, RefreshCw } from 'lucide-react'
import { useAppStore } from '../store'
import type { InstanceConfig } from '../store/types'
import { useI18n } from '../i18n'
import { qwenoxCopy } from '../i18n/qwenox'
import { invokeApp } from '../lib/ipc'
import { Button, SelectInput } from './ui'

export type QxProfile = Pick<InstanceConfig,'name'|'model_path'|'mmproj_path'|'alias'|'qwenox'|'ctx_size'|'parallel'>
type ProfileList = { id: string; profiles: QxProfile[]; error: string }

export async function prepareQwenox(config:InstanceConfig, profile:QxProfile|undefined,missing:string){
  const probed=await useAppStore.getState().probeEngineCapabilities(config.engine_id)
  if(probed.capabilities?.status!=='detected') throw new Error(probed.capabilities?.error || missing)
  return { ...config, ...(profile??{alias:config.name}), name:config.name, api_key:crypto.randomUUID() }
}

export function useQwenoxProfiles(id: string) {
  const [count, setCount] = useState(0)
  const [state, setState] = useState<ProfileList>({ id:'',profiles:[],error:'' })
  useEffect(() => {
    if (!id) return
    let active = true
    void invokeApp<QxProfile[]>('qwenox_profiles',{engineId:id}).then(profiles=>{
      if (active) setState({id,profiles,error:''})
    }).catch(err=>{ if(active)setState({id,profiles:[],error:String(err)}) })
    return ()=>{ active=false }
  },[id,count])
  return { profiles: state.id===id?state.profiles:[], loading: !!id && state.id!==id,
    error:state.id===id?state.error:'',refresh:()=>setCount(n=>n+1) }
}

export function QwenoxSource({catalog,value,model,change}:{
  catalog: ReturnType<typeof useQwenoxProfiles>; value: string; model: string
  change: (name:string,model:string)=>void
}) {
  const {lang}=useI18n()
  const t=qwenoxCopy(lang)
  const [error,setError]=useState('')
  const browse=async()=>{
    try {
      const file=await open({multiple:false,filters:[{name:'GGUF / HGN',extensions:['hgn','gguf']}]})
      if(typeof file==='string') { setError('');change('',file) }
    } catch(e) { setError(String(e)) }
  }
  return <div className="grid min-w-0 gap-2">
    <div className="flex min-w-0 gap-2">
      <SelectInput aria-label={t('preset')} className="min-w-0 flex-1" value={value} onChange={e=>{
        const profile=catalog.profiles.find(p=>p.name===e.target.value)
        if(profile)change(profile.name,profile.model_path)
      }}>
        <option value="">{catalog.loading?'…':model&&!value?t('manualPath'):t('pick')}</option>
        {catalog.profiles.map(p=><option key={p.name} value={p.name}>{p.name}</option>)}
      </SelectInput>
      <Button size="icon" variant="subtle" title={t('refresh')} aria-label={t('refresh')} onClick={catalog.refresh}><RefreshCw size={16}/></Button>
      <Button size="icon" variant="secondary" title={t('manual')} aria-label={t('manual')} onClick={()=>void browse()}><FolderOpen size={16}/></Button>
    </div>
    {model && <span className="truncate text-xs text-ui-body" title={model}>{model}</span>}
    <span className="text-xs text-ui-muted">{catalog.profiles.length?t('copy'):t('noProfiles')}</span>
    {(error||catalog.error) && <span role="alert" className="break-words text-xs text-ui-danger">{error||catalog.error}</span>}
  </div>
}

export interface QxLive {
  engine_pid:number; api_pid:number; engine_port:number; api_port:number
  live?:{session:string; sample_ms:number; output_tokens_total:number; prefill_completed_tokens_total:number; observed_prefill_tokens_total?:number}
  totals?:{requests:number;cache_hit_rate:number|null}
  kv:{pool_tokens:number;used_tokens:number;slots:Array<{slot:number;busy:boolean;stage:string;tokens:number}>}
}
function fmt(x?:number){return x==null?'—':x.toLocaleString()}
export function QwenoxLive({id}:{id:string}){
  const {lang}=useI18n()
  const t=qwenoxCopy(lang)
  const [status,setStatus]=useState<QxLive>()
  const [rates,setRates]=useState<[number,number]>()
  useEffect(()=>{
    let active=true, timer:number|undefined, prior: QxLive['live']
    async function refresh(){
      try {
        const data=await invokeApp<QxLive>('qwenox_status',{instanceId:id})
        if(!active)return
        const live=data.live
        const seconds=live&&prior?(live.sample_ms-prior.sample_ms)/1000:0
        const input = live?.observed_prefill_tokens_total ?? live?.prefill_completed_tokens_total
        const previous = prior?.observed_prefill_tokens_total ?? prior?.prefill_completed_tokens_total
        if(live&&prior&&prior.session===live.session&&seconds>0&&seconds<6&&live.output_tokens_total>=prior.output_tokens_total&&input!=null&&previous!=null&&input>=previous)
          setRates([(input-previous)/seconds,(live.output_tokens_total-prior.output_tokens_total)/seconds])
        else setRates(undefined)
        prior=live
        setStatus(data)
      } catch { if(active){prior=undefined;setStatus(undefined);setRates(undefined)} }
      finally{if(active)timer=window.setTimeout(()=>void refresh(),1500)}
    }
    void refresh()
    return ()=>{active=false;window.clearTimeout(timer)}
  },[id])
  if(!status)return <p role="status" className="text-xs text-ui-muted">{t('wait')}</p>
  const {kv,totals}=status
  return <section className="space-y-2 text-xs text-ui-body tabular-nums" data-testid="qwenox-live">
    <h3 className="text-sm font-semibold text-ui-ink">Qwenox · {t('live')}</h3>
    <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-2 gap-y-1">
      {[[t('process'),'PID '+status.engine_pid+' · '+status.engine_port],[t('http'),'PID '+status.api_pid+' · '+status.api_port],
        [t('used'),fmt(kv.used_tokens)+' / '+fmt(kv.pool_tokens)],
        [t('inputSpeed'),rates?rates[0].toFixed(1)+' tok/s':'—'],[t('outputSpeed'),rates?rates[1].toFixed(1)+' tok/s':'—'],
        [t('total'),fmt(totals?.requests)],[t('cached'),totals?.cache_hit_rate==null?'—':(totals.cache_hit_rate*100).toFixed(1)+'%']
      ].map(([label,value])=><div className="contents" key={label}><dt>{label}</dt><dd className="break-words text-right text-ui-ink">{value}</dd></div>)}
    </dl>
    <progress className="block h-1.5 w-full" value={kv.used_tokens} max={kv.pool_tokens||1} aria-label={t('used')}/>
    {kv.slots.map(slot=><div key={slot.slot} className="flex justify-between gap-1"><span>{t('slot')} {slot.slot} · {slot.busy?slot.stage||t('busy'):t('idle')}</span><span>{fmt(slot.tokens)} tokens</span></div>)}
    <p className="text-ui-muted">{t('viewUsage')}</p>
  </section>
}
