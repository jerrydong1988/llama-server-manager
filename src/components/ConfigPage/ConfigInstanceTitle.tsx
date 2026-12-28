import { useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { ArrowLeftRight, Check, Search, X } from 'lucide-react'
import { useAppStore, type Instance } from '../../store'
import { resolveEffectiveEngine } from '../../store/engineResolution'
import { useI18n } from '../../i18n'
import { getConfigTargetCopy } from '../../i18n/navigation'
import { useGuideTourStore } from '../guide/guideTourStore'
import { InstanceShortcuts, selectConfigInstance } from '../shell/InstanceSwitchboard'
import { useWorkspaceActions } from '../shell/WorkspaceActions'
import { Button, IconButton, TextInput } from '../ui'
import { ParameterIndex } from './ParameterIndex'
import { handleConfigDialogKeyDown } from './useConfigSaveShortcut'

type EngineLabel = { text: string; name?: string }

function useEngineLabel() {
  const { lang } = useI18n()
  const engines = useAppStore(state => state.engines)
  const defaultId = useAppStore(state => state.defaultEngineId)
  return (item: Instance): EngineLabel => {
    const engine = resolveEffectiveEngine(item.config, engines, defaultId)
    const kind = item.config.engine_kind
    const family = kind === 'gufo' ? 'Gufo' : kind === 'fastflowlm' ? 'FastFlowLM' : kind === 'qwenox' ? 'Qwenox' : 'llama.cpp'
    if (!engine) return { text: family + ' · ' + getConfigTargetCopy(lang).missing }
    const name = engine.custom_name?.trim() || engine.name
    const backend = engine.backend?.trim()
    const parts = [family]
    if (name && name !== family) parts.push(name)
    if (backend && !parts.some(part => part.toLowerCase().includes(backend.toLowerCase()))) parts.push(backend)
    return { text: parts.join(' · '), name: engine.name }
  }
}

function Identity({ item, engine, title }: { item: Instance; engine: EngineLabel; title?: string }) {
  const { t, lang } = useI18n()
  const copy = getConfigTargetCopy(lang)
  const phase = useAppStore(state => state.instanceLifecycle[item.id])
  const status = phase === 'starting' ? t.instance.starting : phase === 'stopping' ? t.instance.stopping
    : item.status === 'running' ? t.instance.running : item.status === 'error' ? t.instance.error : t.instance.stopped
  return <div className="target-identity">
    {title ? <h2 className="target-name" title={item.name} aria-label={title}>{item.name}</h2>
      : <strong className="target-name">{item.name}</strong>}
    <div className="target-meta">
      <span className="target-port">{copy.port} <code>{item.config.port}</code></span>
      <span className="target-engine" title={engine.name}>{engine.text}</span>
      <span className="console-status" data-state={phase ?? item.status}>{status}</span>
    </div>
  </div>
}

function InstanceDialog({ id, disabled }: { id: string; disabled: boolean }) {
  const dialog = useRef<HTMLDialogElement>(null)
  const { lang } = useI18n()
  const copy = getConfigTargetCopy(lang)
  const instances = useAppStore(state => state.instances)
  const describe = useEngineLabel()
  const [query, setQuery] = useState('')
  const [open, setOpen] = useState(false)
  if (instances.length < 2) return null
  const terms = query.trim().toLowerCase().split(/\s+/)
  const rows = open ? instances.map(item => ({ item, engine: describe(item) })).filter(({ item, engine }) => {
    const text = [item.name, ':' + item.config.port, engine.text, engine.name].join(' ').toLowerCase()
    return terms.every(term => text.includes(term))
  }) : []
  return <>
    <Button size="sm" icon={<ArrowLeftRight size={15} />} aria-haspopup="dialog"
      disabled={disabled} onClick={() => {
        setOpen(true)
        dialog.current?.showModal()
        dialog.current?.querySelector('input')?.focus()
      }}>{copy.change}</Button>
    <dialog ref={dialog} aria-label={copy.change} className="target-dialog console-overlay"
      onKeyDown={handleConfigDialogKeyDown}
      onClose={() => { setOpen(false); setQuery('') }}>
      <header>
        <h2>{copy.change}</h2><span>{rows.length} / {instances.length}</span>
        <IconButton label={copy.close} icon={<X size={17} />} onClick={() => dialog.current?.close()} />
      </header>
      <TextInput type="search" leadingIcon={<Search size={15} />} placeholder={copy.search} aria-label={copy.search}
        value={query} onChange={event => setQuery(event.target.value)} />
      <ul key={query} tabIndex={0}>
        {rows.map(({ item, engine }) => {
          const active = item.id === id
          return <li key={item.id} data-target-id={item.id} aria-current={active ? 'true' : undefined}>
            <Identity item={item} engine={engine} />
            {active ? <span className="target-current"><Check size={15} />{copy.current}</span>
              : <Button size="sm" disabled={disabled} aria-label={[copy.choose, item.name, engine.text, item.config.port].join(' · ')}
                onClick={() => {
                  dialog.current?.close()
                  selectConfigInstance(item.id)
                  document.querySelector('[data-workspace-scroll]')?.scrollTo({ top: 0 })
                }}>{copy.choose}</Button>}
          </li>
        })}
        {!rows.length && <li>{copy.empty}</li>}
      </ul>
      <p>{copy.drafts}</p>
    </dialog>
  </>
}

export function ConfigInstanceTitle({ instance, disabled, title }: {
  instance: Instance
  disabled: boolean
  title?: string
}) {
  const { lang } = useI18n()
  const copy = getConfigTargetCopy(lang)
  const { identityTarget } = useWorkspaceActions()
  const guided = useGuideTourStore(state => state.session?.mode === 'setup')
  const describe = useEngineLabel()
  if (!identityTarget) return null
  return createPortal(
    <section className="config-target console-chrome" data-config-target={instance.id} aria-label={copy.editing}>
      <div className="config-target-inner">
        <span className="target-editing">{copy.editing}</span>
        <Identity item={instance} engine={describe(instance)} title={title ?? instance.name} />
        <div className="target-tools">
          {!guided && <InstanceDialog id={instance.id} disabled={disabled} />}
          {!guided && <InstanceShortcuts id={instance.id} view="config" disabled={disabled} />}
          <ParameterIndex />
        </div>
      </div>
    </section>, identityTarget)
}
