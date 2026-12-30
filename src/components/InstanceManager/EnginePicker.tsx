import { useState } from 'react'
import { X } from 'lucide-react'
import { useAppStore } from '../../store'
import type { EngineInfo } from '../../store/types'
import { pathsEqual } from '../../utils/path'
import { useI18n } from '../../i18n'
import { inputFeedback } from '../../i18n/inputFeedback'
import { configForEngine, incompatibleGufoTextModel } from '../../gufo'
import { Button, Surface } from '../ui'

export function EnginePicker({ id, close }: { id: string; close: () => void }) {
  const { t, lang } = useI18n()
  const inst = useAppStore(s => s.instances.find(item => item.id === id))
  const engines = useAppStore(s => s.engines)
  const defaultEngineId = useAppStore(s => s.defaultEngineId)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  if (!inst) return null

  const choose = async (engine: EngineInfo) => {
    const state = useAppStore.getState()
    const previous = state.instances.find(item => item.id === id)?.config
    if (!previous || saving) return
    const config = configForEngine(previous, engine)
    if (config.engine_kind === 'gufo' && !config.embedding && !config.reranking &&
      incompatibleGufoTextModel(config.model_path, state.models)) {
      setError(inputFeedback(lang).gufo)
      return
    }
    setSaving(true)
    setError('')
    state.updateInstance(id, { config })
    try {
      await state.saveConfig()
      close()
    } catch (cause) {
      // A subsequent edit takes precedence over this failed switch.
      const latest = useAppStore.getState()
      if (latest.instances.find(item => item.id === id)?.config === config) {
        latest.updateInstance(id, { config: previous })
      }
      setError(String(cause))
      setSaving(false)
    }
  }

  return (
    <div role="dialog" aria-modal="true" aria-labelledby="engine-picker-title" className="fixed inset-0 z-50 flex items-center justify-center bg-ui-scrim p-4">
      <Surface className="w-full max-w-sm overflow-hidden">
        <div className="flex items-center justify-between border-b border-ui-line bg-ui-inset px-6 py-4">
          <h3 id="engine-picker-title" className="min-w-0 truncate text-lg font-semibold text-ui-ink" title={`${t.instance.selectEngine} - ${inst.name}`}>{t.instance.selectEngine} - {inst.name}</h3>
          <Button disabled={saving} onClick={close} variant="subtle" size="icon" className="shrink-0" aria-label={t.appShell.close}><X className="h-5 w-5" /></Button>
        </div>
        {error && <p role="alert" className="px-4 py-2 text-sm text-ui-danger">{error}</p>}
        <div className="max-h-64 overflow-y-auto p-2">
          {engines.map(engine => (
            <button
              key={engine.id}
              disabled={saving}
              onClick={() => void choose(engine)}
              className={`w-full break-all rounded px-4 py-2 text-left text-sm hover:bg-ui-hover ${pathsEqual(inst.config.engine_id || defaultEngineId || '', engine.id) ? 'bg-ui-selected text-ui-action-ink' : ''}`}
            >
              {engine.name} <span className="text-xs text-ui-muted">({engine.backend})</span>
            </button>
          ))}
        </div>
      </Surface>
    </div>
  )
}
