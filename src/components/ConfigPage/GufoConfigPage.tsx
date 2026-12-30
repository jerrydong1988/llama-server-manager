import { configNumericIssue, validUnsignedSize } from '../../validators'
import { inputFeedback } from '../../i18n/inputFeedback'
import { cancelPlan, planFor, runPlan, useExecution } from '../../servicePlans'
import { operationCopy } from '../../i18n/operationCopy'
import { GufoReview } from './GufoReview'
import { GufoAssets } from './GufoAssets'
import { serviceCopy } from '../../i18n/serviceTools'
import { invokeApp as invoke } from '../../lib/ipc'
import { ConfigInstanceTitle } from './ConfigInstanceTitle'
import { EngineParameterSearch } from './ParameterSearch'
import { useId, useState, type ReactNode } from 'react'
import { ChevronDown, Eye, FolderOpen, LoaderCircle, Save } from 'lucide-react'
import { useAppStore } from '../../store'
import type { GufoConfig, Instance, InstanceConfig } from '../../store/types'
import { useConfigDraft } from './useConfigDraft'
import { useConfigSaveShortcut } from './useConfigSaveShortcut'
import { isEqualValue } from './configWorkspace'
import { getConfigPageLabels } from '../../i18n/configPageCopy'
import { useI18n } from '../../i18n'
import { incompatibleGufoTextModel, gufoFamilyForModel, GUFO_INITIAL_CONTEXT, QWEN4_NATIVE_CONTEXT } from '../../gufo'
import { gufoCopy } from '../../i18n/gufoCopy'
import { resolveEffectiveEngine } from '../../store/engineResolution'
import { Button, SelectInput, Surface, TextInput } from '../ui'
import { EngineOptions } from './EngineOptions'
import { GufoTuningFields } from './GufoTuningFields'
import { ModelAssetPicker } from '../ModelAssetPicker'
import { BackToInstancesButton } from './BackToInstancesButton'

type GufoPathField = 'model_path' | 'mmproj_path' | 'mtp_model' | 'dflash_model' | 'dspark_model'

function GufoSection({ id, title, children }: { id: string; title: string; children: ReactNode }) {
  return <section aria-labelledby={id} className="grid min-w-0 gap-4 p-5 sm:p-6 lg:grid-cols-[10rem_minmax(0,1fr)] lg:gap-8">
    <h3 id={id} className="text-sm font-semibold text-ui-ink lg:pt-1">{title}</h3>
    <div className="min-w-0 space-y-4">{children}</div>
  </section>
}

export function GufoConfigPage({ instance }: { instance: Instance }) {
  const { lang, t } = useI18n()
  const copy = gufoCopy(lang)
  const service = serviceCopy(lang)
  const labels = getConfigPageLabels(lang)
  const saveShortcut = useConfigSaveShortcut()
  const id = useId()
  const draft = useConfigDraft(instance.id)
  const local = draft.local ?? instance.config
  const setLocal = draft.setLocal
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [saved, setSaved] = useState(false)
  const [command, setCommand] = useState('')
  const [pickerTarget, setPickerTarget] = useState<GufoPathField | null>(null)
  const [pickerCollapsed, setPickerCollapsed] = useState<Set<string>>(new Set())
  const saving = draft.saveInFlightRef
  const models = useAppStore(state => state.models)
  const modelDirs = useAppStore(state => state.modelDirs)
  const engines = useAppStore(state => state.engines)
  const defaultEngineId = useAppStore(state => state.defaultEngineId)
  const engine = resolveEffectiveEngine(local, engines, defaultEngineId)
  const draftTokensIgnored = engine?.capabilities?.status === 'detected'
    ? engine.capabilities.gufoDraftTokensIgnored ?? undefined : undefined
  const providers = engine?.capabilities?.gufoProviders ?? []
  const role = local.reranking ? 'rerank' : local.embedding ? 'embedding' : 'llm'
  const vector = role !== 'llm'
  const incompatible = !vector && incompatibleGufoTextModel(local.model_path, models)
  const feedback = inputFeedback(lang)
  const issue = configNumericIssue(local)
  const blockingError = incompatible ? feedback.gufo : issue === 'invalidPort' ? t.instanceWorkspace.invalidPort : issue ? feedback[issue] : ''
  const flags = engine?.capabilities?.gufoServiceFlags
  const family = local.gufo.model_family
  const families: Array<[string, string]> = [['qwen38_flash_next', 'Qwen3.8-Flash-Next'], ['qwen38_27b', 'Qwen3.8-27B']]
  for (const [key, provider, title] of [
    ['qwen4_35b_a3b', 'qwen4-35b-a3b-q4', 'Qwen4-35B-A3B'],
    ['inkling2', 'inkling2', 'Inkling 2 Mini'],
    ['deepseek41', 'deepseek41', 'DeepSeek V4.1 Flash'],
    ['nemochonk_nano', 'nemochonk-nano', 'NemoChonk Nano 95B-A7B'],
  ]) if (family === key || providers.includes(provider)) families.push([key, title])
  const modes: Array<[string, string]> = [['off', copy.off]]
  if (family === 'nemochonk_nano') modes.push(['mtp', 'MTP'])
  else if (family === 'deepseek41') modes.push(['dspark', 'DSpark'])
  else {
    if (family === 'qwen38_flash_next' || family === 'qwen4_35b_a3b') modes.push(['mtp', 'MTP'])
    modes.push(['dflash2', 'DFlash2'])
  }
  const active = instance.status === 'running'
  const [editingPid,setEditingPid] = useState<string>()
  const generation = instance.id + '/' + instance.pid + '/' + instance.startTime
  const operation = operationCopy(lang)
  const execution = useExecution()
  const running = active && editingPid !== generation
  const reasoningBudget = local.gufo.reasoning_budget ?? -1
  const flashNext = local.gufo.model_family === 'qwen38_flash_next'
  const nativeContext = flashNext ? models.find(model => model.path === local.model_path)?.context_length : undefined
  const yarnUnsupported = engine?.capabilities?.status === 'detected'
    && (engine.capabilities.reportedDefaultsVersion ?? 0) >= 4
    && !engine.capabilities.supportedFlags.includes('--enable-yarn')
  const edit = (changes: Partial<InstanceConfig>) => {
    setSaved(false); setCommand(''); setError('')
    draft.editRevisionRef.current += 1
    setLocal(current => current ? ({ ...current, ...changes, explicit_overrides: [] }) : current)
  }
  const set = <K extends keyof InstanceConfig>(key: K, value: InstanceConfig[K]) => edit({ [key]: value })
  const gufo = <K extends keyof GufoConfig>(key: K, value: GufoConfig[K]) => set('gufo', { ...local.gufo, [key]: value })
  const pathLabels: Record<GufoPathField, string> = {
    model_path: copy.model, mmproj_path: copy.projector, mtp_model: local.gufo.model_family === 'qwen4_35b_a3b' ? copy.embeddedMtp : copy.mtp, dflash_model: copy.dflash, dspark_model: 'DSpark GGUF',
  }
  const setPath = (key: GufoPathField, value: string) => {
    if (key === 'model_path') {
      if (value !== local.model_path) edit({ model_path: value, mmproj_path: '', gufo: {
        ...local.gufo, model_family: gufoFamilyForModel(value), speculative: 'off',
        mtp_model: '', dflash_model: '', dspark_model: '', enable_yarn: false,
        sessions: 1, stream_experts: null, expert_cache_mib: null,
      } })
    } else if (key === 'mmproj_path') set(key, value)
    else gufo(key, value)
  }
  const getPath = (key: GufoPathField) => key === 'model_path' || key === 'mmproj_path' ? local[key] : local.gufo[key] ?? ''
  const pathField = (key: GufoPathField) => {
    const value = getPath(key)
    const label = pathLabels[key]
    const chooseLabel = `${copy.chooseFile}: ${label}`
    return <div className="min-w-0 space-y-2 text-sm">
      <label htmlFor={`${id}-${key}`} className="block font-medium leading-5">{label}</label>
      <div className="flex min-w-0 items-center gap-2">
        <TextInput id={`${id}-${key}`} value={value} title={value} onChange={event => setPath(key, event.target.value)} />
        <Button size="icon" className="h-11 w-11 shrink-0" title={chooseLabel} aria-label={chooseLabel}
          disabled={busy || running} onClick={() => setPickerTarget(key)}><FolderOpen className="h-4 w-4" aria-hidden="true" /></Button>
      </div>
    </div>
  }
  const field = (key: keyof InstanceConfig, label: string, numeric = false) => (
    <label key={key} htmlFor={`${id}-${key}`} className="flex min-w-0 flex-col gap-2 text-sm">
      <span className="font-medium leading-5">{label}</span>
      <TextInput id={`${id}-${key}`} type={numeric ? 'number' : 'text'} step={numeric ? 'any' : undefined}
        title={numeric ? undefined : String(local[key] ?? '')}
        value={Number.isNaN(local[key]) ? '' : String(local[key] ?? '')}
        onChange={event => {
          if (key === 'port' || key === 'ctx_size') set(key, event.target.valueAsNumber)
          else set(key, (numeric ? Number(event.target.value) : event.target.value) as never)
        }} />
    </label>
  )
  const gufoField = (key: keyof GufoConfig, label: string, numeric = false) => (
    <label key={key} htmlFor={`${id}-${key}`} className="flex min-w-0 flex-col gap-2 text-sm">
      <span className="font-medium leading-5">{label}</span>
      <TextInput id={`${id}-${key}`} type={numeric ? 'number' : 'text'} min={numeric ? 1 : undefined}
        title={numeric ? undefined : String(local.gufo[key])}
        value={String(local.gufo[key])} onChange={event => gufo(key, (numeric ? Number(event.target.value) : event.target.value) as never)} />
    </label>
  )
  const select = (key: keyof GufoConfig, label: string, options: Array<[string, string]>) => (
    <label htmlFor={`${id}-${key}`} className="flex min-w-0 flex-col gap-2 text-sm">
      <span className="font-medium leading-5">{label}</span>
      <SelectInput id={`${id}-${key}`} value={String(local.gufo[key])} onChange={event => {
        const value = event.target.value
        set('gufo', { ...local.gufo, [key]: value, ...(key === 'model_family' ? { speculative: 'off', enable_yarn: false, sessions: 1, stream_experts: null, expert_cache_mib: null } : {}) })
      }} className="w-full">
        {options.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
      </SelectInput>
    </label>
  )
  const checkbox = (key: 'preserve_thinking' | 'cache_disk' | 'enable_yarn', label: string, disabled = false, hintId?: string) => (
    <label className="flex min-h-11 cursor-pointer items-center gap-2.5 text-sm font-medium">
      <input type="checkbox" className="h-4 w-4 shrink-0 accent-ui-positive focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ui-focus"
        checked={local.gufo[key] ?? false} disabled={disabled} aria-describedby={hintId}
        onChange={event => gufo(key, event.target.checked)} />{label}
    </label>
  )
  const probeDraftPolicy = async () => {
    if (!engine || busy || running) return
    setBusy(true); setError('')
    try { await useAppStore.getState().probeEngineCapabilities(engine.id) }
    catch (cause) { setError(String(cause)) }
    finally { setBusy(false) }
  }
  const validate = async (persist: boolean) => {
    if (saving.current || running) return
    if (blockingError) return
    if (!engine) { setError(copy.missing); return }
    if (!vector && nativeContext && engine.capabilities?.status === 'detected' && engine.capabilities.supportedFlags.includes('--enable-yarn')
      && Boolean(local.gufo.enable_yarn) !== (local.ctx_size > nativeContext)) {
      setError(copy.yarnContextInvalid(nativeContext)); return
    }
    if (!vector && (!Number.isSafeInteger(reasoningBudget) || reasoningBudget < -1)) { setError(copy.reasoningBudgetInvalid); return }
    saving.current = true; draft.setSaveStage('validating'); setBusy(true); setError(''); setSaved(false)
    const store = useAppStore.getState()
    const previous = store.instances.find(item => item.id === instance.id)?.config
    try {
      if (draftTokensIgnored === undefined || (engine.capabilities?.reportedDefaultsVersion ?? 0) < 6) await store.probeEngineCapabilities(engine.id)
      const preview = await store.generateCommand(local, engine.exe)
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
  async function reloadWhenIdle(){
    if (blockingError || !active || running || execution.busy || saving.current) return
    setBusy(true); saving.current=true; draft.setSaveStage('validating'); setError('')
    try {
      const steps=planFor(useAppStore.getState().instances,{[instance.id]:'on'},instance.id)
      const ok=await runPlan(steps,lang,0,{
        config:local, saved:c=>draft.setBaseline(c,local),
      })
      if(ok){setSaved(true);setEditingPid(undefined)}
      else setError(useExecution.getState().message)
    }finally{saving.current=false;draft.setSaveStage(null);setBusy(false)}
  }
  saveShortcut.current = () => validate(!active)
  const changed = !isEqualValue(local, draft.baseline ?? instance.config)
  const sampling: Array<[keyof InstanceConfig, string]> = [
    ['temp', copy.temperature], ['top_k', copy.topK], ['top_p', copy.topP], ['min_p', copy.minP],
    ['seed', copy.seed], ['repeat_penalty', copy.repeatPenalty], ['repeat_last_n', copy.repeatLast],
    ['frequency_penalty', copy.frequency], ['presence_penalty', copy.presence],
  ]
  return <div className="config-bench">
  <div className="console-page min-w-0 space-y-4" data-workspace="config" data-testid="gufo-config-page">
    <header className="console-heading-row gufo-actions">
      <div className="min-w-0">
        <ConfigInstanceTitle instance={instance} disabled={busy} title={`${copy.title} · ${instance.name}`} />
        <p className="mt-1 text-sm text-ui-muted">{copy.title}{!engine && ` · ${copy.missing}`}</p>
      </div>
      <div className="console-action-row">
        {changed && <span role="status" className="text-xs text-ui-warn">{labels.unsavedChanges}</span>}
        <BackToInstancesButton disabled={busy} />
        <Button size="toolbar" icon={<Eye size={16}/>} disabled={busy || running || !engine || !!blockingError} onClick={() => void validate(false)}>{copy.preview}</Button>
        {active && !running ? <Button size="toolbar" variant="primary" disabled={busy || execution.busy || !changed || !engine || !!blockingError}
          onClick={() => void reloadWhenIdle()}>{operation.schedule}</Button> :
        <Button size="toolbar" variant="primary" icon={busy ? <LoaderCircle size={16} className="animate-spin"/> : <Save size={16}/>}
          disabled={busy || running || !engine || !!blockingError} onClick={() => void validate(true)}>{busy ? copy.busy : copy.save}</Button>}
      </div>
    </header>
    <EngineParameterSearch labels={labels} />
    {blockingError && <p role="alert" className="text-sm text-ui-danger">{blockingError}</p>}
    {error && <p role="alert" className="break-words text-sm text-ui-danger">{error}</p>}
    {saved && <p role="status" className="text-sm text-ui-positive">{copy.saved}</p>}
    {command && <pre className="max-h-64 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-ui-inset p-4 text-xs text-ui-ink">{command}</pre>}
    {running && <div className="flex flex-wrap items-center gap-3 text-sm text-ui-warn"><p role="status">{copy.running}</p>
      {!vector && <Button size="sm" disabled={busy || execution.busy} onClick={()=>setEditingPid(generation)}>{operation.editRunning}</Button>}</div>}
    {active && !running && <p className="text-sm text-ui-warn">{operation.draftRunning}</p>}
    {execution.busy && <div role="status" className="flex items-center gap-2 text-xs">{execution.message}
      <Button size="sm" onClick={cancelPlan}>{operation.cancel}</Button></div>}
    <Surface>
      <fieldset data-engine-editor disabled={busy || running || execution.busy} className="min-w-0 divide-y divide-ui-line disabled:opacity-60">
        <GufoSection id={`${id}-role`} title={service.role}>
          <div className="flex flex-wrap items-center gap-3">
            <SelectInput aria-label={service.role} value={role} onChange={e => {
              const next = e.target.value
              if (next !== 'llm' && local.api_key) { setError(service.clearKey); return }
              // Vector services hide the context input. Keep a valid choice, but
              // don't let an incomplete text draft block a different service.
              const previousContext = (draft.baseline ?? instance.config).ctx_size
              const context = validUnsignedSize(local.ctx_size) ? local.ctx_size
                : validUnsignedSize(previousContext) ? previousContext : GUFO_INITIAL_CONTEXT
              edit({ embedding: next !== 'llm', reranking: next === 'rerank', model_path: '', mmproj_path: '',
                ctx_size: context,
                gufo: { ...local.gufo, speculative: 'off', enable_yarn: false, sessions: 1 } })
            }}>
              <option value="llm">{service.text}</option>
              {(['embedding', 'rerank'] as const).map(r => <option key={r} disabled={!flags?.[r]} value={r}>{service[r]}</option>)}
            </SelectInput>
            <Button size="sm" onClick={() => void probeDraftPolicy()} disabled={!engine || busy}>{service.needProbe}</Button>
          </div>
        </GufoSection>
        <div hidden={!Number.isFinite(local.ctx_size)}><GufoReview config={local} edit={edit} lang={lang} /></div>
        {vector ? <GufoSection id={`${id}-directory`} title={service.dir}>
          <p className="text-sm text-ui-muted">{service.vectorHint}</p>
          {!flags?.[role] && <p className="text-sm text-ui-warn">{service.noEvidence}</p>}
          <div className="flex flex-wrap items-center gap-2">
            <TextInput className="min-w-0 flex-1" aria-label={service.dir} value={local.model_path} onChange={e => set('model_path',e.target.value)} />
            <Button size="sm" onClick={async () => {
              try {
                const dir = await invoke<string | null>('pick_authorized_directory', { purpose: 'model' })
                if (dir && !saving.current) set('model_path', dir)
              } catch (cause) { setError(String(cause)) }
            }}>{service.browse}</Button>
          </div>
          <div className="grid gap-4 sm:grid-cols-3">{field('alias', copy.alias)}{field('port', copy.port, true)}{gufoField('startup_timeout_seconds', copy.timeout, true)}</div>
        </GufoSection> : <>
        <GufoSection id={`${id}-files`} title={copy.filesSection}>
          {pathField('model_path')}{pathField('mmproj_path')}
          <GufoAssets config={local} models={models} lang={lang} edit={edit} />
        </GufoSection>
        <GufoSection id={`${id}-service`} title={copy.serviceSection}>
          <div className="grid items-end gap-4 sm:grid-cols-3">
            <div className="min-w-0 sm:col-span-2">{field('alias', copy.alias)}</div>
            {field('port', copy.port, true)}
            <label className="grid gap-2 text-sm">{copy.sessions}
              <SelectInput value={String(local.gufo.sessions)} onChange={e => gufo('sessions', Number(e.target.value))}>
                <option value="1">1</option>{(flashNext || ['qwen4_35b_a3b','qwen38_27b','inkling2'].includes(family)) && <option value="2">2</option>}
              </SelectInput>
            </label>
            {field('ctx_size', copy.context, true)}{field('n_predict', copy.maxTokens, true)}
            {gufoField('startup_timeout_seconds', copy.timeout, true)}
          </div>
          {local.gufo.sessions === 2 && ['qwen38_27b','inkling2'].includes(family) && <p className="text-xs text-ui-warn">{service.experimental}</p>}
          {family === 'qwen4_35b_a3b' && <Button size="sm" variant="secondary" title={copy.native1MHint}
            className="min-h-9 aria-pressed:border-ui-focus"
            aria-pressed={local.ctx_size === QWEN4_NATIVE_CONTEXT && !local.gufo.enable_yarn}
            onClick={() => edit({ ctx_size: QWEN4_NATIVE_CONTEXT, ctx_size_auto: false, gufo: { ...local.gufo, enable_yarn: false } })}>
            {copy.native1M}
          </Button>}
          {flashNext && <div className="space-y-1">
            <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
              {checkbox('enable_yarn', copy.enableYarn, yarnUnsupported && !local.gufo.enable_yarn, `${id}-yarn-hint`)}
              <div role="group" aria-label={copy.contextPresets} className="flex gap-2">
                {[384, 512].map(k => <Button key={k} size="sm" variant="secondary" disabled={yarnUnsupported}
                  className="min-h-9 aria-pressed:border-ui-focus"
                  aria-pressed={local.gufo.enable_yarn === true && local.ctx_size === k * 1024}
                  onClick={() => edit({ ctx_size: k * 1024, gufo: { ...local.gufo, enable_yarn: true } })}>{k}K</Button>)}
              </div>
            </div>
            <p id={`${id}-yarn-hint`} className="text-sm leading-6 text-ui-muted">{copy.yarnHint(nativeContext || 262_144)}{yarnUnsupported && ` ${copy.yarnUnsupported}`}</p>
          </div>}
          {(local.api_key || instance.config.api_key || engine?.capabilities?.supportedFlags.includes('--api-key')) && <div className="grid gap-2 text-sm">
            <label htmlFor={`${id}-engine-key`} className="font-medium">{copy.engineKey}</label>
            <TextInput id={`${id}-engine-key`} type="password" autoComplete="off" aria-describedby={`${id}-engine-key-hint`}
              value={local.api_key} onChange={event => set('api_key', event.target.value)} />
            <span id={`${id}-engine-key-hint`} className="text-ui-muted">{copy.engineKeyHint}</span>
          </div>}
        </GufoSection>
        <GufoSection id={`${id}-speculation`} title={copy.speculationSection}>
          <div className={`grid items-end gap-4 ${local.gufo.speculative === 'off' ? 'sm:grid-cols-2' : 'sm:grid-cols-3'}`}>
            {select('model_family', copy.family, families)}
            {select('speculative', copy.speculative, modes)}
            {local.gufo.speculative !== 'off' && (draftTokensIgnored === false
              ? gufoField('draft_tokens', copy.drafts, true)
              : <div className="flex min-w-0 flex-col gap-2 text-sm">
                <label htmlFor={`${id}-draft-policy`} className="font-medium leading-5">{copy.drafts}</label>
                <TextInput id={`${id}-draft-policy`} readOnly aria-describedby={`${id}-draft-policy-hint`}
                  value={draftTokensIgnored ? copy.modelOwnedDrafts : copy.draftPolicyUnknown} />
              </div>)}
          </div>
          {local.gufo.speculative !== 'off' && draftTokensIgnored !== false && <div className="space-y-2">
            <p id={`${id}-draft-policy-hint`} className="max-w-3xl text-sm leading-6 text-ui-muted">
              {draftTokensIgnored ? copy.modelOwnedDraftsHint : copy.draftPolicyUnknownHint}
            </p>
            {draftTokensIgnored === undefined && <Button variant="secondary" disabled={busy || running || !engine}
              onClick={() => void probeDraftPolicy()}>{busy ? copy.busy : copy.probeEngine}</Button>}
          </div>}
          {local.gufo.speculative === 'dspark' && pathField('dspark_model')}
          {local.gufo.speculative === 'mtp' && pathField('mtp_model')}
          {local.gufo.speculative === 'dflash2' && pathField('dflash_model')}
        </GufoSection>
        <GufoSection id={`${id}-thinking`} title={copy.thinkingSection}>
          <div className="grid items-end gap-4 sm:grid-cols-3">
            {select('think', copy.think, [['auto', copy.auto], ['on', copy.on], ['off', copy.off]])}
            {select('reasoning_effort', copy.effort, ['auto', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'].map(value => [value, value]))}
            <div className="flex min-w-0 flex-col gap-2 text-sm">
              <label htmlFor={`${id}-reasoning-budget`} className="font-medium leading-5">{copy.reasoningBudget}</label>
              <TextInput id={`${id}-reasoning-budget`} type="number" min={-1} max={Number.MAX_SAFE_INTEGER} step={1}
                aria-invalid={!Number.isSafeInteger(reasoningBudget) || reasoningBudget < -1}
                aria-describedby={`${id}-reasoning-budget-hint`} value={Number.isNaN(reasoningBudget) ? '' : reasoningBudget}
                onChange={event => gufo('reasoning_budget', event.target.value === '' ? Number.NaN : Number(event.target.value))} />
            </div>
          </div>
          <p id={`${id}-reasoning-budget-hint`} className="max-w-3xl text-sm leading-6 text-ui-muted">{copy.reasoningBudgetHint}</p>
          <label className="grid gap-2 text-sm">{copy.preserve}
            <SelectInput value={local.gufo.preserve_thinking_auto ? 'auto' : local.gufo.preserve_thinking ? 'on' : 'off'}
              onChange={e => set('gufo', { ...local.gufo, preserve_thinking_auto: e.target.value === 'auto', preserve_thinking: e.target.value === 'on' })}>
              <option value="auto">{copy.auto}</option><option value="on">{copy.on}</option><option value="off">{copy.off}</option>
            </SelectInput>
          </label>
        </GufoSection>
        <GufoSection id={`${id}-cache`} title={copy.cache}>
          <div className="grid items-start gap-6 sm:grid-cols-2">
            <div className={`grid items-end gap-4 ${local.gufo.cache_ram_mode === 'limit' ? 'grid-cols-[minmax(0,1fr)_8rem]' : ''}`}>
              {select('cache_ram_mode', copy.ram, [['auto', copy.auto], ['off', copy.off], ['limit', copy.limit]])}
              {local.gufo.cache_ram_mode === 'limit' && gufoField('cache_ram_gib', copy.ramGiB, true)}
            </div>
            <div className={`grid items-end gap-4 sm:self-end ${local.gufo.cache_disk ? 'grid-cols-[minmax(0,1fr)_8rem]' : ''}`}>
              {checkbox('cache_disk', copy.disk)}
              {local.gufo.cache_disk && gufoField('cache_disk_gib', copy.diskGiB, true)}
            </div>
          </div>
          <p className="max-w-3xl text-sm leading-6 text-ui-muted">{copy.cacheHint}</p>
        </GufoSection>
        <EngineOptions config={local} lang={lang} engine={engine} change={value => set('engine_options', value)} />
        <GufoTuningFields config={local.gufo} capabilities={engine?.capabilities} lang={lang} onChange={gufo} />
        <details className="group p-5 sm:p-6">
          <summary className="flex min-h-11 cursor-pointer list-none items-center justify-between gap-3 pr-1 text-sm font-semibold focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-ui-focus">
            {copy.sampling}<ChevronDown size={18} aria-hidden="true" className="shrink-0 text-ui-muted transition-transform group-open:rotate-180" />
          </summary>
          <div className="grid items-end gap-4 pt-5 sm:grid-cols-2 lg:grid-cols-3"><label className="flex gap-2"><input type="checkbox" checked={!!local.gufo.inherit_sampling}
            onChange={e => gufo('inherit_sampling', e.target.checked)} />{copy.inheritSampling}</label>
            {!local.gufo.inherit_sampling && sampling.map(([key, label]) => field(key, label, true))}</div>
        </details>
        </>}
      </fieldset>
      <p className="border-t border-ui-line px-5 py-3 text-xs leading-5 text-ui-muted">{copy.scope}</p>
    </Surface>
    {pickerTarget && <ModelAssetPicker
      target={pickerTarget === 'model_path' ? 'model' : pickerTarget === 'mmproj_path' ? 'mmproj' : 'draft'}
      models={models.filter(model => !model.is_shard && /\.gguf$/i.test(model.path))}
      modelDirs={modelDirs} collapsed={pickerCollapsed} onCollapsedChange={setPickerCollapsed}
      selectedPath={getPath(pickerTarget)}
      description={pathLabels[pickerTarget]} emptyLabel={copy.noFiles}
      onPick={model => {
        setPickerTarget(null)
        const current = useAppStore.getState().instances.find(item => item.id === instance.id)
        if (saving.current) return
        if (!current || (current.status === 'running' && editingPid !== current.id + '/' + current.pid + '/' + current.startTime)) { setError(copy.running); return }
        setPath(pickerTarget, model.path)
      }}
      onClose={() => setPickerTarget(null)}
    />}
  </div>
  </div>
}
