import { useState } from 'react'
import { serviceCopy } from '../i18n/serviceTools'
import { operationCopy } from '../i18n/operationCopy'
import { useI18n } from '../i18n'
import { useAppStore } from '../store'
import type { EngineInfo, Instance } from '../store/types'
import { resolveEffectiveEngine } from '../store/engineResolution'
import { Button, SelectInput } from './ui'

const capabilities = (e: EngineInfo) => [
  ...(e.capabilities?.supportedFlags ?? []),
  ...(e.capabilities?.gufoProviders ?? []),
  ...Object.entries(e.capabilities?.gufoServiceFlags ?? {}).flatMap(([role,flags])=>flags.map(flag=>role+' '+flag)),
]

async function impact(inst:Instance,a:EngineInfo,b:EngineInfo,lang:string) {
  const l=operationCopy(lang)
  const preview=useAppStore.getState().generateCommand
  if (inst.config.launch_mode==='manual') return l.unverified
  const run=(engine:EngineInfo)=>preview({...inst.config,engine_id:engine.id},engine.exe,true)
  let left
  try {left=await run(a)} catch {return l.unverified}
  if(left.unavailableModel || left.unsupportedFlags.length) return l.unverified
  try {
    const right=await run(b)
    if(right.unavailableModel) return l.unverified
    if(right.unsupportedFlags.length) return l.blocked+' · '+right.unsupportedFlags.join(', ')
    if (JSON.stringify(left.command.slice(1))!==JSON.stringify(right.command.slice(1)) ||
        a.capabilities?.helpHash!==b.capabilities?.helpHash ||
        a.capabilities?.gufoDraftTokensIgnored!==b.capabilities?.gufoDraftTokensIgnored) return l.changed
    return l.safe
  } catch(e) {
    const code=String((e as {code?: string})?.code ?? '')
    return (/PROBE|STALE|TIMEOUT/.test(code)?l.unverified:l.blocked)+(code?' · '+code:'')
  }
}
export function EngineImpact() {
  const {lang}=useI18n()
  const l=operationCopy(lang)
  const engines=useAppStore(s=>s.engines)
  const [ids,pick]=useState(['',''])
  const [rows,setRows]=useState<string[]>([])
  const [busy,setBusy]=useState(false)
  const [a,b]=ids.map(id=>engines.find(e=>e.id===id))
  const checked=!!a && !!b && a.capabilities?.status==='detected' && b.capabilities?.status==='detected'
  async function compare(){
    if(!a||!b||busy)return
    setBusy(true);setRows([])
    try {
      const state=useAppStore.getState()
      const refs=state.instances.filter(i=>resolveEffectiveEngine(i.config,engines,state.defaultEngineId)?.id===a.id)
      const results=[]
      for(const i of refs) results.push(i.name+' · '+await impact(i,a,b,lang))
      setRows(results.length?results:[l.noRefs])
    } finally {setBusy(false)}
  }
  if (engines.length<2) return null
  return <details className="console-surface min-w-0 rounded-xl border border-ui-line px-4 text-sm" data-testid="engine-impact">
    <summary className="cursor-pointer py-3 font-medium">{l.impact}</summary>
    <p className="text-xs text-ui-muted">{l.scope}</p>
    <div className="my-3 flex flex-wrap items-end gap-2">
      {[l.before,l.after].map((label,n)=><label className="grid min-w-0 flex-1 gap-1" key={label}>{label}
        <SelectInput value={ids[n]} disabled={busy||(!a&&n===1)} onChange={e=>{pick(n?[ids[0],e.target.value]:[e.target.value,'']);setRows([])}}>
          <option value="">—</option>
          {engines.filter(e=>!n||(e.id!==a?.id&&(e.kind??'llama_cpp')===(a?.kind??'llama_cpp'))).map(e=>
            <option key={e.id} value={e.id}>{e.custom_name||e.name} · {e.version||e.backend}</option>)}
        </SelectInput>
      </label>)}
      <Button size="sm" disabled={busy||!a||!b} onClick={()=>void compare()}>{busy?l.limit:l.scan}</Button>
    </div>
    {a&&b&&checked&&<div className="mb-3 space-y-1 break-words text-xs text-ui-muted">
      <p>{l.added}　{capabilities(b).filter(x=>!capabilities(a).includes(x)).join(' · ')||'—'}</p>
      <p>{l.lost}　{capabilities(a).filter(x=>!capabilities(b).includes(x)).join(' · ')||'—'}</p>
    </div>}
    {a&&b&&!checked&&<p className="mb-2 text-ui-warn">{serviceCopy(lang).needProbe}</p>}
    <div role="status">{rows.map((r,i)=><p key={i} className="break-all border-t border-ui-line py-2">{r}</p>)}</div>
  </details>
}
