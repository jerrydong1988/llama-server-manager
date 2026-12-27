import { useMemo } from 'react'
import { serviceCopy } from '../../i18n/serviceTools'
import { gufoAssets } from '../../gufoAssets'
import { gufoFamilyForModel } from '../../gufo'
import type { InstanceConfig, ModelInfo } from '../../store/types'
import { Button } from '../ui'

export function GufoAssets({ config, models, lang, edit }: {
  config: InstanceConfig; models: ModelInfo[]; lang: string; edit: (change: Partial<InstanceConfig>) => void
}) {
  const l = serviceCopy(lang)
  const { matches, embedded } = useMemo(() => gufoAssets(config, models), [config, models])
  const g = config.gufo
  const file = config.model_path.split(/[\\/]/).pop() ?? ''
  const mismatch = /Qwen4[-_]35B|Qwen3\.8[-_](Flash|27B)|Nemo[-_]?Chonk|Inkling[-_]2|DeepSeek[-_]V4\.1/i.test(file)
    && gufoFamilyForModel(file) !== g.model_family
  if (!config.model_path) return null
  return <div className="space-y-2 text-xs leading-5 text-ui-muted" data-testid="gufo-assets">
    {mismatch && <p className="text-ui-warn">{l.mismatch}</p>}
    {!config.mmproj_path && matches.some(x => x.field === 'mmproj_path') && <p>{l.visionHint}</p>}
    {g.model_family === 'qwen4_35b_a3b' && g.speculative === 'mtp' && !g.mtp_model &&
      <p className={embedded ? '' : 'text-ui-warn'}>{embedded ? l.mtpMeta : l.mtpUnknown}</p>}
    {!mismatch && matches.length > 0 && <details className="rounded-lg border border-ui-line px-3">
      <summary className="cursor-pointer py-2 font-semibold text-ui-ink">{l.attachments} · {matches.length}</summary>
      <p>{l.fileEvidence}</p>
      {matches.map(({ model, field, unexpected }) => <div key={model.path} className="my-2 flex flex-wrap items-center justify-between gap-2 border-t border-ui-line pt-2">
        <span className="min-w-0 flex-1 break-all">{model.path} · {(model.size / 1048576).toFixed(1)} MiB</span>
        {unexpected ? <span className="text-ui-warn">{l.sizeMismatch}</span> :
          <Button size="sm" onClick={() => edit(field === 'mmproj_path' ? { mmproj_path: model.path } :
            { gufo: { ...g, [field]: model.path, speculative: field === 'dflash_model' ? 'dflash2' : 'mtp' } })}>{l.apply}</Button>}
      </div>)}
    </details>}
  </div>
}
