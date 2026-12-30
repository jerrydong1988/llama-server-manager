import { ConfigInstanceTitle } from './ConfigInstanceTitle'
import { EngineParameterSearch } from './ParameterSearch'
import { useId, useState, type ReactNode } from 'react'
import { Eye, LoaderCircle, Plus, RefreshCw, Save, Trash2 } from 'lucide-react'
import { useAppStore } from '../../store'
import type { FastFlowConfig, Instance, InstanceConfig } from '../../store/types'
import { useConfigDraft } from './useConfigDraft'
import { useConfigSaveShortcut } from './useConfigSaveShortcut'
import { isEqualValue } from './configWorkspace'
import { getConfigPageLabels } from '../../i18n/configPageCopy'
import { configNumericIssue } from '../../validators'
import { inputFeedback } from '../../i18n/inputFeedback'
import { useI18n } from '../../i18n'
import { fastFlowCopy } from '../../i18n/fastFlowCopy'
import { invokeApp } from '../../lib/ipc'
import { flmRole, useFlmCatalog } from '../../fastflowlm'
import { resolveEffectiveEngine } from '../../store/engineResolution'
import { Button, SelectInput, Surface, TextInput } from '../ui'
import { BackToInstancesButton } from './BackToInstancesButton'

const ROLES = ['chat', 'embedding', 'rerank', 'on_demand', 'local'] as const
const POWER_MODES = ['balanced', 'performance', 'turbo', 'powersaver']
const OPTION_HINTS = ['socket','q-len','prefix-slots','prefix-cache-mb','prefix-min-gain','prefix-min-boundary','kv-spill-dir','kv-spill-max-gb','kv-cache-bits','prefill-chunk-len','max-raw-mb','max-raw-frames','img-pre-resize','idle-timeout','read-timeout','write-timeout','max-requests-per-connection','think','tools','preemption','cors']
type Row = { id: number; key: string; value: string }

function Section({ id, title, children }: { id: string; title: string; children: ReactNode }) {
  return <section aria-labelledby={id} className="grid min-w-0 gap-4 p-5 sm:p-6 lg:grid-cols-[10rem_minmax(0,1fr)] lg:gap-8">
    <h3 id={id} className="text-sm font-semibold text-ui-ink lg:pt-1">{title}</h3>
    <div className="min-w-0 space-y-4">{children}</div>
  </section>
}

const Badge = ({ tone, children }: { tone?: 'ok' | 'warn'; children: ReactNode }) =>
  <span className={`rounded-full border border-ui-line px-2 py-0.5 text-xs ${tone === 'ok' ? 'text-ui-positive' : tone === 'warn' ? 'text-ui-warn' : 'text-ui-muted'}`}>{children}</span>

export function FastFlowLmConfigPage({ instance }: { instance: Instance }) {
  const { lang, t } = useI18n()
  const copy = fastFlowCopy(lang)
  const labels = getConfigPageLabels(lang)
  const saveShortcut = useConfigSaveShortcut()
  const id = useId()
  const draft = useConfigDraft(instance.id)
  const local = draft.local ?? instance.config
  const setLocal = draft.setLocal
  const flm = local.fastflowlm
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [saved, setSaved] = useState(false)
  const [command, setCommand] = useState('')
  const [rows, setRows] = useState<Row[]>(() => Object.entries(flm.advanced ?? {}).map(([key, value], index) => ({ id: index, key, value })))
  const [nextRow, setNextRow] = useState(rows.length)
  const saving = draft.saveInFlightRef
  const engines = useAppStore(state => state.engines)
  const defaultEngineId = useAppStore(state => state.defaultEngineId)
  const engine = resolveEffectiveEngine(local, engines, defaultEngineId)
  const catalog = useFlmCatalog(engine?.id ?? '', flm.model_root)
  const running = instance.status === 'running'
  const role = flm.primary_role || 'chat'
  const installed = catalog.models.filter(model => model.installed)
  const selected = catalog.models.find(model => model.name === flm.primary_tag)
  const backends = selected?.available_backends ?? []
  const nativeContext = selected?.default_context_length

  const edit = (changes: Partial<InstanceConfig>) => {
    setSaved(false); setCommand(''); setError('')
    draft.editRevisionRef.current += 1
    setLocal(current => current ? ({ ...current, ...changes, explicit_overrides: [] }) : current)
  }
  const set = <K extends keyof InstanceConfig>(key: K, value: InstanceConfig[K]) => edit({ [key]: value })
  const patch = (changes: Partial<FastFlowConfig>) => set('fastflowlm', { ...flm, ...changes })
  const text = (key: keyof FastFlowConfig, label: string, hint?: string) => (
    <label key={key} htmlFor={`${id}-${key}`} className="flex min-w-0 flex-col gap-2 text-sm">
      <span className="font-medium leading-5">{label}</span>
      <TextInput id={`${id}-${key}`} value={String(flm[key] ?? '')} title={String(flm[key] ?? '')} aria-describedby={hint ? `${id}-${key}-hint` : undefined}
        onChange={event => patch({ [key]: event.target.value })} />
      {hint && <span id={`${id}-${key}-hint`} className="text-ui-muted">{hint}</span>}
    </label>
  )
  const modelBadges = (model?: typeof catalog.models[number]) => model && <div className="flex flex-wrap gap-1.5">
    <Badge tone={model.installed ? 'ok' : 'warn'}>{model.installed ? copy.installed : copy.notInstalled}</Badge>
    {model.model_kind && <Badge>{model.model_kind}</Badge>}
    {model.details?.family && <Badge>{model.details.family}</Badge>}
    {model.platform && <Badge>{model.platform}</Badge>}
    {model.label?.map(item => <Badge key={item}>{item}</Badge>)}
  </div>
  const modelSelect = (key: 'primary_tag' | 'asr' | 'embed' | 'decision', label: string, kind: ReturnType<typeof flmRole>, allowNone: boolean) => {
    const options = installed.filter(model => flmRole(model) === kind)
    const value = flm[key]
    const known = !value || options.some(model => model.name === value)
    return <label key={key} htmlFor={`${id}-${key}`} className="flex min-w-0 flex-col gap-2 text-sm">
      <span className="font-medium leading-5">{label}</span>
      <SelectInput id={`${id}-${key}`} value={value} className="w-full" onChange={event => {
        const tag = event.target.value
        const model = catalog.models.find(item => item.name === tag)
        patch(key === 'primary_tag'
          ? { primary_tag: tag, backend: model?.available_backends?.includes(flm.backend) ? flm.backend : '' }
          : { [key]: tag })
      }}>
        {allowNone && <option value="">{copy.none}</option>}
        {!allowNone && !value && <option value="" disabled>—</option>}
        {!known && <option value={value}>{value}</option>}
        {options.map(model => <option key={model.name} value={model.name}>{model.name}</option>)}
      </SelectInput>
      {!known && <span className="text-ui-warn">{copy.missingModel}</span>}
      {options.length === 0 && !catalog.loading && <span className="text-ui-muted">{copy.noModels}</span>}
    </label>
  }
  const changeRole = (next: FastFlowConfig['primary_role']) => {
    const chat = next === 'chat' || next === 'on_demand' || next === 'local'
    patch({
      primary_role: next,
      primary_tag: next === role ? flm.primary_tag : '', xclbin_folder: next === 'local' ? flm.xclbin_folder : '',
      backend: next === 'chat' || next === 'embedding' || next === 'rerank' ? flm.backend : '',
      local_dir: next === 'local' ? flm.local_dir : '', family: next === 'local' ? flm.family : '',
      asr: chat ? flm.asr : '', embed: chat ? flm.embed : '', decision: chat ? flm.decision : '',
      auto_model: next === 'on_demand' ? true : next === 'chat' || next === 'local' ? flm.auto_model : false,
      auto_models: next === 'on_demand' || next === 'chat' || next === 'local' ? flm.auto_models : [],
    })
  }
  const syncRows = (next: Row[]) => {
    setRows(next)
    patch({ advanced: Object.fromEntries(next.filter(row => row.key.trim()).map(row => [row.key.trim(), row.value])) })
  }
  const rowError = () => {
    const keys = rows.map(row => row.key.trim())
    return rows.some(row => !row.key.trim() && row.value) || keys.some(key => key.startsWith('-') || /\s/.test(key))
      || new Set(keys.filter(Boolean)).size !== keys.filter(Boolean).length
  }
  const issue = configNumericIssue(local)
  const inputError = issue === 'invalidPort' ? t.instanceWorkspace.invalidPort : issue ? inputFeedback(lang)[issue] : ''
  const problem = () => {
    if (!engine) return copy.missing
    if (rowError()) return copy.badOption
    if ((role === 'chat' || role === 'embedding' || role === 'rerank') && !flm.primary_tag) return copy.needModel
    if (role === 'local' && (!flm.local_dir.trim() || !flm.family.trim())) return copy.needLocal
    return ''
  }
  const validate = async (persist: boolean) => {
    if (saving.current || running || inputError) return
    const issue = problem()
    if (issue) { setError(issue); return }
    saving.current = true; draft.setSaveStage('validating'); setBusy(true); setError(''); setSaved(false)
    const store = useAppStore.getState()
    const previous = store.instances.find(item => item.id === instance.id)?.config
    try {
      const preview = await store.generateCommand(local, engine!.exe, true)
      setCommand(preview.command.map((arg, index, all) => all[index - 1] === '--api-key' ? '"***"' : JSON.stringify(arg)).join(' '))
      if (!persist) return
      const current = useAppStore.getState().instances.find(item => item.id === instance.id)
      if (!current || current.status === 'running' || current.config !== previous) throw new Error(copy.running)
      draft.setSaveStage('persisting')
      store.updateInstance(instance.id, { config: local })
      const pendingSave = store.saveConfig()
      const submitted = useAppStore.getState().instances.find(item => item.id === instance.id)?.config
      try { await pendingSave } catch (cause) {
        const latest = useAppStore.getState().instances.find(item => item.id === instance.id)?.config
        if (previous && latest === submitted) store.updateInstance(instance.id, { config: previous })
        else if (previous && latest) draft.setBaseline(latest, previous)
        throw cause
      }
      const persisted = useAppStore.getState().instances.find(item => item.id === instance.id)?.config ?? local
      draft.setBaseline(persisted, local)
      setSaved(true)
    } catch (cause) { setError(String(cause)) }
    finally { saving.current = false; draft.setSaveStage(null); setBusy(false) }
  }
  saveShortcut.current = () => validate(true)
  const changed = !isEqualValue(local, draft.baseline ?? instance.config)
  const routing = role === 'chat' || role === 'on_demand' || role === 'local'
  const routable = installed.filter(model => flmRole(model) === 'chat')
  const toggleAuto = (name: string, on: boolean) =>
    patch({ auto_models: on ? [...flm.auto_models, name] : flm.auto_models.filter(item => item !== name) })

  return <div className="config-bench">
  <div className="console-page min-w-0 space-y-4" data-workspace="config" data-testid="fastflowlm-config-page">
    <header className="console-heading-row">
      <div className="min-w-0">
        <ConfigInstanceTitle instance={instance} disabled={busy} title={`${copy.title} · ${instance.name}`} />
        <p className="mt-1 text-sm text-ui-muted">{copy.title}{!engine && ` · ${copy.missing}`}</p>
      </div>
      <div className="console-action-row">
        {changed && <span role="status" className="text-xs text-ui-warn">{labels.unsavedChanges}</span>}
        <BackToInstancesButton disabled={busy} />
        <Button size="toolbar" icon={<Eye size={16}/>} disabled={busy || running || !engine || !!inputError} onClick={() => void validate(false)}>{copy.preview}</Button>
        <Button size="toolbar" variant="primary" icon={busy ? <LoaderCircle size={16} className="animate-spin"/> : <Save size={16}/>}
          disabled={busy || running || !engine || !!inputError} onClick={() => void validate(true)}>{busy ? copy.busy : copy.save}</Button>
      </div>
    </header>
    <EngineParameterSearch labels={labels} />
    {(inputError || error) && <p role="alert" className="break-words text-sm text-ui-danger">{inputError || error}</p>}
    {saved && <p role="status" className="text-sm text-ui-positive">{copy.saved}</p>}
    {running && <p role="status" className="text-sm text-ui-warn">{copy.running}</p>}
    {command && <pre className="max-h-64 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-ui-inset p-4 text-xs text-ui-ink">{command}</pre>}
    <Surface>
      <fieldset data-engine-editor disabled={busy || running} className="min-w-0 divide-y divide-ui-line disabled:opacity-60">
        <Section id={`${id}-role`} title={copy.roleSection}>
          <div role="radiogroup" aria-label={copy.role} className="grid gap-2 sm:grid-cols-2 lg:grid-cols-5">
            {ROLES.map(item => <Button key={item} variant="secondary" role="radio" aria-checked={role === item}
              className="min-h-11 aria-checked:border-ui-focus" onClick={() => changeRole(item)}>{copy.roles[item]}</Button>)}
          </div>
          <p className="text-sm leading-6 text-ui-muted">{copy.roleHints[role]}</p>
        </Section>
        <Section id={`${id}-model`} title={copy.modelSection}>
          {text('model_root', copy.modelRoot, copy.modelRootHint)}
          <div className="flex flex-wrap gap-2">
            <Button size="sm" variant="secondary" onClick={()=>patch({model_root:''})}>FastFlowLM</Button>
            <Button size="sm" variant="secondary" disabled={!catalog.managedRoot} onClick={()=>patch({model_root:catalog.managedRoot??''})}>Manager</Button>
            <Button size="sm" variant="secondary" onClick={async()=>{try{
              const path=await invokeApp<string|null>('pick_authorized_directory',{purpose:'model'})
              if(path) patch({model_root:path})
            }catch(e){setError(String(e))}}}>{copy.modelRoot}…</Button>
          </div>
          <div className="flex flex-wrap items-center gap-2 text-sm">
            <Button size="sm" variant="secondary" icon={catalog.loading ? <LoaderCircle size={14} className="animate-spin"/> : <RefreshCw size={14}/>}
              disabled={!engine || catalog.loading} onClick={catalog.refresh}>{copy.refresh}</Button>
            {catalog.loading && <span className="text-ui-muted">{copy.loading}</span>}
            {catalog.validation?.npu_platform && <Badge tone={catalog.validation.ready === false ? 'warn' : 'ok'}>{copy.npu(catalog.validation.npu_platform)}</Badge>}
            {catalog.validation?.ready === false && <span className="text-ui-warn">{copy.notReady}</span>}
            {catalog.error && <span role="alert" className="text-ui-danger">{copy.catalogError}: {catalog.error}</span>}
          </div>
          {(role === 'chat' || role === 'embedding' || role === 'rerank') && <>
            {modelSelect('primary_tag', copy.primaryTag, role === 'chat' ? 'chat' : role, false)}
            {modelBadges(selected)}
          </>}
          {role === 'local' && <div className="grid gap-4 sm:grid-cols-[minmax(0,1fr)_14rem]">
            {text('local_dir', copy.localDir, copy.localDirHint)}{text('family', copy.family, copy.familyHint)}
          </div>}
          {role === 'local' && text('xclbin_folder', copy.xclbin, copy.xclbinHint)}
        </Section>
        {routing && <Section id={`${id}-companions`} title={copy.companionSection}>
          <div className="grid gap-4 sm:grid-cols-3">
            {modelSelect('asr', copy.asr, 'asr', true)}
            {modelSelect('embed', copy.embed, 'embedding', true)}
            {modelSelect('decision', copy.decision, 'decision', true)}
          </div>
        </Section>}
        <Section id={`${id}-service`} title={copy.serviceSection}>
          <div className="grid items-end gap-4 sm:grid-cols-3">
            <label htmlFor={`${id}-alias`} className="flex min-w-0 flex-col gap-2 text-sm sm:col-span-2">
              <span className="font-medium leading-5">{copy.alias}</span>
              <TextInput id={`${id}-alias`} value={local.alias} title={local.alias} onChange={event => set('alias', event.target.value)} />
            </label>
            <label htmlFor={`${id}-port`} className="flex min-w-0 flex-col gap-2 text-sm">
              <span className="font-medium leading-5">{copy.port}</span>
              <TextInput id={`${id}-port`} type="number" min={1} max={65535} step={1} value={Number.isNaN(local.port) ? '' : local.port}
                onChange={event => set('port', event.target.valueAsNumber)} />
            </label>
          </div>
          <div className={`grid items-end gap-x-4 gap-y-2 ${backends.length ? 'sm:grid-cols-3' : 'sm:grid-cols-2'}`}>
            <label htmlFor={`${id}-ctx`} className="flex min-w-0 flex-col gap-2 text-sm">
              <span className="font-medium leading-5">{copy.context}</span>
              <TextInput id={`${id}-ctx`} type="number" min={0} step={1} value={Number.isNaN(local.ctx_size) ? '' : local.ctx_size}
                aria-describedby={nativeContext ? `${id}-ctx-default` : undefined}
                onChange={event => edit({ ctx_size: event.target.valueAsNumber, ctx_size_auto: false })} />
            </label>
            {nativeContext ? <p id={`${id}-ctx-default`} className="text-sm text-ui-muted sm:col-span-full sm:row-start-2">
              {copy.contextDefault(nativeContext)}
            </p> : null}
            <label htmlFor={`${id}-power`} className="flex min-w-0 flex-col gap-2 text-sm">
              <span className="font-medium leading-5">{copy.power}</span>
              <SelectInput id={`${id}-power`} value={flm.power_mode || 'balanced'} className="w-full" onChange={event => patch({ power_mode: event.target.value })}>
                {POWER_MODES.map(mode => <option key={mode} value={mode}>{copy.powers[mode]}</option>)}
              </SelectInput>
            </label>
            {backends.length > 0 && <label htmlFor={`${id}-backend`} className="flex min-w-0 flex-col gap-2 text-sm">
              <span className="font-medium leading-5">{copy.backend}</span>
              <SelectInput id={`${id}-backend`} value={flm.backend} className="w-full" onChange={event => patch({ backend: event.target.value })}>
                <option value="">{copy.backendAuto}</option>
                {backends.map(item => <option key={item} value={item}>{item}</option>)}
              </SelectInput>
            </label>}
          </div>
        </Section>
        {routing && <Section id={`${id}-routing`} title={copy.routingSection}>
          <label className="flex min-h-11 cursor-pointer items-center gap-2.5 text-sm font-medium">
            <input type="checkbox" className="h-4 w-4 shrink-0 accent-ui-positive focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ui-focus"
              checked={flm.auto_model} onChange={event => patch({ auto_model: event.target.checked, auto_models:event.target.checked ? flm.auto_models : [] })} />{copy.autoModel}
          </label>
          {flm.auto_model && <>
            <fieldset className="min-w-0 space-y-2">
              <legend className="text-sm font-medium">{copy.autoModels}</legend>
              <div className="grid gap-x-4 sm:grid-cols-2">
                {routable.map(model => <label key={model.name} className="flex min-h-11 cursor-pointer items-center gap-2.5 break-all text-sm">
                  <input type="checkbox" className="h-4 w-4 shrink-0 accent-ui-positive" checked={flm.auto_models.includes(model.name)}
                    onChange={event => toggleAuto(model.name, event.target.checked)} />{model.name}
                </label>)}
              </div>
              <p className="text-sm text-ui-muted">{copy.autoModelsHint}</p>
            </fieldset>
            <label htmlFor={`${id}-max-loaded`} className="flex max-w-40 flex-col gap-2 text-sm">
              <span className="font-medium leading-5">{copy.maxLoaded}</span>
              <TextInput id={`${id}-max-loaded`} type="number" min={1} max={2} step={1} value={String(flm.max_loaded_models)}
                onChange={event => patch({ max_loaded_models: Math.min(2, Math.max(1, Math.trunc(Number(event.target.value)) || 1)) })} />
            </label>
          </>}
        </Section>}
        <Section id={`${id}-advanced`} title={copy.advancedSection}>
          <p className="max-w-3xl text-sm leading-6 text-ui-muted">{copy.advancedHint}</p>
          <datalist id={`${id}-hints`}>{OPTION_HINTS.map(item => <option key={item} value={item} />)}</datalist>
          {rows.map(row => <div key={row.id} className="grid items-end gap-2 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto]">
            <label className="flex min-w-0 flex-col gap-2 text-sm"><span className="font-medium">{copy.optionName}</span>
              <TextInput list={`${id}-hints`} value={row.key} aria-invalid={!row.key.trim() && !!row.value}
                onChange={event => syncRows(rows.map(item => item.id === row.id ? { ...item, key: event.target.value } : item))} /></label>
            <label className="flex min-w-0 flex-col gap-2 text-sm"><span className="font-medium">{copy.optionValue}</span>
              <TextInput value={row.value}
                onChange={event => syncRows(rows.map(item => item.id === row.id ? { ...item, value: event.target.value } : item))} /></label>
            <Button size="icon" className="h-11 w-11" title={copy.removeOption} aria-label={copy.removeOption}
              onClick={() => syncRows(rows.filter(item => item.id !== row.id))}><Trash2 className="h-4 w-4" aria-hidden="true" /></Button>
          </div>)}
          <Button size="sm" variant="secondary" icon={<Plus size={14}/>}
            onClick={() => { setRows([...rows, { id: nextRow, key: '', value: '' }]); setNextRow(nextRow + 1) }}>{copy.addOption}</Button>
        </Section>
      </fieldset>
      <p className="border-t border-ui-line px-5 py-3 text-xs leading-5 text-ui-muted">{copy.scope}</p>
    </Surface>
  </div>
  </div>
}
