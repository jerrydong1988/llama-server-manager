import { SelectInput, TextInput } from '../ui'
import type { EngineCapabilities, GufoConfig } from '../../store/types'

import { gufoTuningCopy } from '../../i18n/gufoCopy'

export function GufoTuningFields({ config, capabilities, lang, onChange }: {
  config: GufoConfig
  capabilities?: EngineCapabilities | null
  lang: string
  onChange: <K extends keyof GufoConfig>(key: K, value: GufoConfig[K]) => void
}) {
  const copy = gufoTuningCopy(lang)
  const supports = (flag: string) => capabilities?.supportedFlags.includes(flag)
  return <details className="p-5">
    <summary className="cursor-pointer text-sm font-semibold">{copy.title}</summary>
    <div className="grid gap-4 pt-4 sm:grid-cols-2">
      {copy.options.map(([key, flag, label]) => {
        if (!supports(flag) && config[key] == null) return null
        if (key === 'expert_cache_mib' && config.model_family !== 'deepseek41') return null
        if (key === 'cache_disk_staging_mib' && !config.cache_disk) return null
        if (key === 'cache_ram_reserve_mib' && config.cache_ram_mode === 'off') return null
        return <label key={key} className="grid gap-1 text-sm">{label}
          <TextInput type="number" min={0} max={4294967295} step={1}
            placeholder={copy.inherit} value={config[key] ?? ''}
            onChange={e => onChange(key, e.target.value === '' ? null : Number(e.target.value))} />
        </label>
      })}
      {config.model_family === 'deepseek41' && supports('--stream-experts') && <label className="grid gap-1 text-sm">
        {copy.stream}
        <SelectInput value={String(config.stream_experts ?? 'auto')} onChange={e =>
          onChange('stream_experts', e.target.value === 'auto' ? null : e.target.value === 'true')}>
          <option value="auto">{copy.inherit}</option>
          <option value="true">{copy.on}</option><option value="false">{copy.off}</option>
        </SelectInput>
      </label>}
    </div>
  </details>
}
