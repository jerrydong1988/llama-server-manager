import { useState } from 'react'
import { useAppStore } from '../../store'
import { useI18n } from '../../i18n'
import { operationCopy } from '../../i18n/operationCopy'
import { cancelPlan, fileFootprint, loadLocal, observe, planFor, runPlan, saveLocal, useExecution, type Choices, type Group, type Reading } from '../../servicePlans'
import type { Instance } from '../../store/types'
import { Button, SelectInput, TextInput } from '../ui'

export function ServicePlans({ selected }: {selected?: Instance | null}) {
  const {lang}=useI18n()
  const l=operationCopy(lang)
  const instances=useAppStore(s=>s.instances)
  const models=useAppStore(s=>s.models)
  const [groups,setGroups]=useState<Group[]>(()=> {
    const all=loadLocal<Group[]>('groups',[])
    return Array.isArray(all) ? all.filter(g=>g?.name && g.choices && typeof g.choices==='object') : []
  })
  const [name,setName]=useState('')
  const [choices,setChoices]=useState<Choices>({})
  const [minutes,setMinutes]=useState(30)
  const [problem,setProblem]=useState('')
  const exec=useExecution()
  const [preview,setPreview]=useState<{ steps: ReturnType<typeof planFor>; delay: number }>()
  const steps=planFor(instances,choices)
  const changed=steps.some(s=>s.action==='start'||s.action==='stop')
  const save=(next:Group[])=>{
    try {saveLocal('groups',next);setGroups(next);setProblem('')}
    catch {setProblem(l.saveFailed)}
  }
  function choose(value:string) {
    setName(value)
    setChoices(groups.find(g=>g.name===value)?.choices??{})
    setPreview(undefined)
  }
  const control = selected?.status==='running' && !['fastflowlm','qwenox'].includes(selected.config.engine_kind) && selected.config.launch_mode==='managed'
  return <details className="console-surface rounded-xl border border-ui-line px-4 text-sm" data-testid="service-plans">
    <summary className="cursor-pointer py-3 font-medium text-ui-ink">{l.plans} {exec.busy && ' · '+exec.message}</summary>
    <div className="space-y-3 pb-4">
      <p className="text-xs leading-5 text-ui-muted">{l.explanation}</p>
      <fieldset disabled={exec.busy} className="flex min-w-0 flex-wrap items-center gap-2">
        <SelectInput aria-label={l.plan} value={groups.some(g=>g.name===name)?name:''} onChange={e=>choose(e.target.value)}>
          <option value="">{l.create}</option>{groups.map(g=><option value={g.name} key={g.name}>{g.name}</option>)}
        </SelectInput>
        <TextInput aria-label={l.name} placeholder={l.name} value={name} maxLength={64} onChange={e=>setName(e.target.value)} />
        <Button size="sm" disabled={!name.trim()||!steps.length||steps.some(s=>s.action==='missing')} onClick={()=>save([...groups.filter(g=>g.name!==name.trim()),{name:name.trim(),choices}])}>{l.save}</Button>
        <Button size="sm" disabled={!groups.some(g=>g.name===name)} onClick={()=>{save(groups.filter(g=>g.name!==name));choose('')}}>{l.remove}</Button>
        <Button size="sm" onClick={()=>choose('')}>{l.create}</Button>
      </fieldset>
      <div className="grid max-h-60 gap-2 overflow-y-auto sm:grid-cols-2 lg:grid-cols-3">
        {instances.map(inst=><label key={inst.id} className="flex min-w-0 items-center justify-between gap-2 rounded-lg bg-ui-inset p-2">
          <span className="min-w-0 truncate" title={inst.name}>{inst.name} · {inst.config.port}</span>
          <SelectInput aria-label={inst.name} disabled={exec.busy} value={choices[inst.id]??'ignore'} onChange={e=>{
            const next={...choices}
            if(e.target.value==='ignore') delete next[inst.id]
            else next[inst.id]=e.target.value==='on'?'on':'off'
            setChoices(next);setPreview(undefined)
          }}>
            <option value="ignore">{l.ignore}</option><option value="on">{l.on}</option><option value="off">{l.off}</option>
          </SelectInput>
        </label>)}
      </div>
      {steps.filter(s=>s.action==='missing').map(s=><Button key={s.id} size="sm" onClick={()=>{const n={...choices};delete n[s.id];setChoices(n);setPreview(undefined)}}>{l.missing} · {s.id} ×</Button>)}
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" disabled={!changed || exec.busy || steps.some(s=>s.action==='missing')} onClick={()=>setPreview({steps,delay:0})}>{l.preview}</Button>
        {selected && control && <>
          <span className="max-w-48 truncate font-semibold">{selected.name}</span>
          <Button size="sm" disabled={exec.busy} onClick={()=>setPreview({steps:planFor(instances,{[selected.id]:'on'},selected.id),delay:0})}>{l.restart}</Button>
          <TextInput type="number" min={1} max={1440} value={minutes} className="w-24" aria-label={l.minutes} onChange={e=>setMinutes(Number(e.target.value))} />
          <span className="text-xs">{l.minutes}</span>
          <Button size="sm" disabled={exec.busy||!Number.isInteger(minutes)||minutes<1||minutes>1440}
            onClick={()=>setPreview({steps:planFor(instances,{[selected.id]:'off'}),delay:minutes})}>{l.release}</Button>
        </>}
      </div>
      {preview && <div className="space-y-2 rounded-lg border border-ui-line p-3">
        {preview.steps.map(s=>{
          const bytes=s.instance && fileFootprint(s.instance.config,models)
          return <div key={s.id} className="break-words"><b>{l[s.action]}</b> · {s.instance?.name??s.id}
            {preview.delay>0 && ' · '+preview.delay+' min'}
            {(s.action==='start'||s.action==='restart') && <span className="ml-3 text-xs text-ui-muted">{l.files} {bytes?(bytes/1073741824).toFixed(1)+' GiB':l.unknown}</span>}
          </div>
        })}
        <Button size="sm" variant="primary" disabled={exec.busy} onClick={()=>{void runPlan(preview.steps,lang,preview.delay);setPreview(undefined)}}>{l.execute}</Button>
        <Button size="sm" className="ml-2" onClick={()=>setPreview(undefined)}>{l.cancel}</Button>
      </div>}
      {problem && <p role="alert">{problem}</p>}
      {exec.steps.length>0 && <p className="text-ui-muted">{exec.steps.join('　')}</p>}
      {exec.message && <div role="status" className="flex flex-wrap items-center gap-3 break-all">{exec.message}
        {exec.busy && <Button size="sm" onClick={cancelPlan} disabled={exec.cancel}>{l.cancel}</Button>}</div>}
    </div>
  </details>
}

export function RuntimeReading({instance}:{instance:Instance}) {
  const {lang}=useI18n()
  const l=operationCopy(lang)
  const [data,setData]=useState<Reading>()
  const [busy,setBusy]=useState(false)
  const [error,setError]=useState('')
  const mismatch=data && ((data.vision===false && !!instance.config.mmproj_path) ||
    (data.context!=null && instance.config.ctx_size>0 && data.context!==instance.config.ctx_size) ||
    (data.slots!=null && data.slots!==instance.config.gufo.sessions) || data.model!==instance.config.model_path)
  return <div className="space-y-1 text-xs">
    <Button size="sm" disabled={busy} onClick={async()=>{
      setError('');setBusy(true);setData(undefined)
      try {setData(await observe(instance.id))} catch(e){setError(String(e))}finally{setBusy(false)}
    }}>{l.inspect}</Button>
    {error && <p className="break-all text-ui-danger">{error}</p>}
    {data && <p className="break-all leading-5 text-ui-muted" role="status">
      {data.ready?l.ready:l.load} · {data.alias} · PID {data.pid}<br/>
      {l.vision} {data.vision==null?l.unknown:data.vision?l.yes:l.no} · {l.context} {data.context??'—'} · {l.slots} {data.slots??'—'}
      {mismatch && <span className="text-ui-warn"> · {l.diff}</span>}
    </p>}
  </div>
}
