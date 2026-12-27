import { useState, type ReactNode } from 'react'
import { invokeApp } from '../../lib/ipc'
import { serviceCopy } from '../../i18n/serviceTools'
import { useAppStore } from '../../store'
import type { EngineInfo } from '../../store/types'
import { Button, SelectInput, TextInput } from '../ui'

export type GufoService = 'llm' | 'embedding' | 'rerank'
export function GufoCreateSource({engine,lang,role,model,change,children}:{
  engine?:EngineInfo;lang:string;role:GufoService;model:string;change:(role:GufoService,path:string)=>void;children:ReactNode
}){
  const l=serviceCopy(lang)
  const [error,setError]=useState('')
  const [busy,setBusy]=useState(false)
  if (engine?.kind!=='gufo') return <>{children}</>
  const flags=engine.capabilities?.gufoServiceFlags
  const check=async()=>{
    setBusy(true);setError('')
    try {await useAppStore.getState().probeEngineCapabilities(engine.id)}
    catch(e){setError(String(e))}
    finally{setBusy(false)}
  }
  return <div className="space-y-2">
    {(flags?.embedding || flags?.rerank || role!=='llm') && <label className="grid gap-1 text-sm">{l.role}
      <SelectInput value={role} onChange={e=>change(e.target.value as GufoService,'')}>
        <option value="llm">{l.text}</option>
        {(['embedding','rerank'] as const).map(key=><option value={key} disabled={!flags?.[key]} key={key}>{l[key]}</option>)}
      </SelectInput>
    </label>}
    {!flags?.embedding && !flags?.rerank && <Button size="sm" disabled={busy} onClick={()=>void check()}>{l.needProbe}</Button>}
    {role==='llm'?children:<>
      <p className="text-xs text-ui-muted">{l.vectorHint}</p>
      <div className="flex flex-wrap gap-2">
        <TextInput className="min-w-0 flex-1" aria-label={l.dir} value={model} onChange={e=>change(role,e.target.value)} />
        <Button size="sm" onClick={async()=>{
          try{
            const dir=await invokeApp<string|null>('pick_authorized_directory',{purpose:'model'})
            if(dir)change(role,dir)
          }catch(e){setError(String(e))}
        }}>{l.browse}</Button>
      </div>
    </>}
    {error&&<p role="alert" className="text-ui-danger">{error}</p>}
  </div>
}
