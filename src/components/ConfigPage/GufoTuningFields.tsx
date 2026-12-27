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
        if (key === 'expert_cache_mib' && !['deepseek41','nemochonk_nano'].includes(config.model_family)) return null
        if (key === 'cache_disk_staging_mib' && !config.cache_disk) return null
        if (key === 'cache_ram_reserve_mib' && config.cache_ram_mode === 'off') return null
        return <label key={key} className="grid gap-1 text-sm">{label}
          <TextInput type="number" min={0} max={['max_connections', 'max_request_bytes', 'max_output_bytes', 'max_buffered_output_bytes', 'max_buffered_output_total'].some(field => field === key) ? Number.MAX_SAFE_INTEGER : 4294967295} step={1}
            placeholder={copy.inherit} value={config[key] ?? ''}
            onChange={e => onChange(key, e.target.value === '' ? null : Number(e.target.value))} />
        </label>
      })}
      {supports('--log-level') && <label className="grid gap-1 text-sm">{copy.level}
        <SelectInput value={config.log_level ?? ''} onChange={e => onChange('log_level', e.target.value || null)}>
          <option value="">{copy.inherit}</option>
          {['error', 'warn', 'info', 'debug'].map(level => <option key={level} value={level}>{level}</option>)}
        </SelectInput>
      </label>}
      {supports('--log-progress') && <label className="flex items-center gap-2 text-sm">
        <input type="checkbox" checked={!!config.log_progress} onChange={e => onChange('log_progress',e.target.checked)} />{copy.progress}
      </label>}
      {supports('--trace') && <label className="flex items-center gap-2 text-sm">
        <input type="checkbox" checked={!!config.trace_requests} onChange={e => onChange('trace_requests',e.target.checked)} />{copy.trace}
      </label>}
      {['deepseek41','nemochonk_nano'].includes(config.model_family) && supports('--stream-experts') && <label className="grid gap-1 text-sm">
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
