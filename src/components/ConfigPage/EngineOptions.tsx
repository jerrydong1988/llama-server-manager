import { matchesParameter } from './shared'
import type { EngineInfo, InstanceConfig } from '../../store/types'
import { inputs, optionCopy, type Entry } from '../../i18n/engineOptions'
import { SelectInput, TextInput } from '../ui'
import { parseSpeculativeTypes } from '../../speculativeTypes'
import { nativeHipPreferred } from '../../gufo'

type Props = {
  config: InstanceConfig
  engine: EngineInfo | null | undefined
  lang: string
  searchQuery?: string
  change: (next: Record<string, string>) => void
}

export function EngineOptions({ config, engine, lang, change, searchQuery = '' }: Props) {
  const copy = optionCopy(lang)
  const values = config.engine_options ?? {}
  const caps = engine?.capabilities
  const supported = (flag: string) => caps?.status === 'detected' && caps.supportedFlags.includes('--' + flag)
  const pick = (key: string, val: string) => {
    const next = { ...values }
    if (val === '') delete next[key]
    else next[key] = val
    if (key === 'cache-disk' && !val) {
      delete next['cache-disk-max-size']
      delete next['cache-disk-min-tokens']
    }
    change(next)
  }
  const isGufo = config.engine_kind === 'gufo'
  const modes = parseSpeculativeTypes(config.spec_type)
  const adaptive = modes.includes('draft-mtp-adaptive')
  const hasMtp = adaptive || modes.includes('draft-mtp')
  const groups = inputs(lang, isGufo)
  const available = (entry: Entry) => {
    const [key] = entry
    if (key in values) return true
    if (key === 'cache-disk-max-age' && !config.gufo.cache_disk) return false
    if (!isGufo && key.startsWith('cache-disk-') && !values['cache-disk']) return false
    if (key.startsWith('spec-draft-n-') && !adaptive) return false
    if (key.startsWith('spec-draft-') && !hasMtp) return false
    return supported(key)
  }
  const matches = ([key, label]: Entry) => matchesParameter(searchQuery, label, '--' + key, values[key] === 'off' ? '--no-' + key : '')
  const visible = groups.filter(group => group.entries.some(available))
  const known = new Set(groups.flatMap(group => group.entries.map(entry => entry[0])))
  const leftover = Object.keys(values).filter(key => !known.has(key))
  const warn = engine && nativeHipPreferred(engine)
  if (!visible.length && !leftover.length && !warn) return null
  return <div data-engine-options data-config-field="engine_options" className="space-y-3">
    {warn && <p role="note" className="rounded-lg border border-ui-line bg-ui-inset p-3 text-sm text-ui-body">{copy.hip}</p>}
    {visible.map(group => <details key={group.title} open={group.entries.some(entry => available(entry) && matches(entry)) || undefined} className="rounded-xl border border-ui-line bg-ui-surface p-4">
      <summary className="cursor-pointer text-sm font-semibold text-ui-ink">{group.title}</summary>
      <p className="mt-2 text-xs leading-5 text-ui-muted">{group.hint}</p>
      <div className="mt-3 grid gap-4 sm:grid-cols-2">
        {group.entries.filter(available).map(entry => {
          const [key, label, kind, placeholder] = entry
          const v = values[key] ?? ''
          const flagged = v === 'off' && kind === 'dual' ? 'no-' + key : key
          const unavailable = !supported(flagged)
          const toggle = kind === 'toggle' || kind === 'dual' || kind === 'switch'
          return <label key={key} data-config-search-match={matches(entry) || undefined} className="grid min-w-0 gap-1 text-sm text-ui-ink">
            <span>{label}</span>
            <code className="break-all text-xs text-ui-muted">--{flagged}</code>
            {toggle ? <SelectInput value={v} onChange={ev => pick(key, ev.target.value)}>
              <option value="">{copy.inherit}</option>
              <option value="on" disabled={!supported(key)}>{copy.enable}</option>
              {kind !== 'toggle' && <option value="off" disabled={!supported(kind === 'dual' ? 'no-' + key : key)}>{copy.disable}</option>}
            </SelectInput> : <TextInput value={v} type={kind === 'number' ? 'number' : 'text'} min={kind === 'number' ? 0 : undefined}
              onChange={ev => pick(key, ev.target.value)} placeholder={placeholder ?? copy.inherit} />}
            {unavailable && <span role="alert" className="text-xs text-amber-700 dark:text-amber-300">{copy.unsupported}</span>}
          </label>
        })}
      </div>
      {values['cache-disk'] && config.cache_ram === 0 && <p role="alert" className="mt-2 text-sm text-amber-700 dark:text-amber-300">{copy.ram}</p>}
    </details>)}
    {leftover.map(key => <button type="button" key={key} data-config-search-match={matchesParameter(searchQuery, '--' + key) || undefined} onClick={() => pick(key, '')}>{copy.remove} --{key}</button>)}
  </div>
}
