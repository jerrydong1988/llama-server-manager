import { useState } from 'react'
import { open } from '@tauri-apps/plugin-dialog'
import { X } from 'lucide-react'
import { useI18n } from '../../i18n'
import { useAppStore } from '../../store'
import { formatSize } from '../../utils/format'
import { formatPathForDisplay, pathsEqual } from '../../utils/path'
import { Button, SelectInput } from '../ui'
import { SearchTarget } from './shared'

export function ModelAttachments({ files, onChange }: { files: string[]; onChange: (files: string[]) => void }) {
  const { t } = useI18n()
  const models = useAppStore(state => state.models)
  const [error, setError] = useState('')
  const candidates = models.filter(model => model.file_type === 'engram' && !model.is_shard)
  const table = candidates.find(model => files.some(path => pathsEqual(path, model.path)))
  const hasUnindexedFiles = files.some(path => !models.some(model => pathsEqual(path, model.path)))
  const chooseFiles = async () => {
    try {
      const picked = await open({ multiple: true, filters: [{ name: 'GGUF', extensions: ['gguf', 'gguf_file'] }] })
      setError('')
      if (picked) {
        const next = files.slice()
        for (const path of picked) if (!next.some(value => pathsEqual(value, path))) next.push(path)
        onChange(next)
      }
    } catch (reason) {
      setError(String(reason))
    }
  }
  return <SearchTarget fieldKey="model_extra_files" label={t.configPage.engramTable}>
    <SelectInput aria-label={t.configPage.engramTable} value={table?.path ?? ''} onChange={e => {
      const others = files.filter(path => !table || !pathsEqual(path, table.path))
      onChange(e.target.value ? [e.target.value, ...others] : others)
    }}>
      <option value="">{hasUnindexedFiles ? t.configPage.selectedFiles : t.configPage.bundledTable}</option>
      {candidates.map(model => <option key={model.path} value={model.path}>
        {model.quant_type} · {formatSize(model.size)} · {formatPathForDisplay(model.path)}
      </option>)}
    </SelectInput>
    <details className="mt-2 text-sm text-ui-body" open={files.some(path => !table || !pathsEqual(path, table.path)) || undefined}>
      <summary className="cursor-pointer">{t.configPage.attachments}</summary>
      {files.map(path => <div key={path} className="mt-1 flex min-w-0 items-center gap-2">
        <span className="min-w-0 flex-1 break-all">{formatPathForDisplay(path)}</span>
        <Button variant="subtle" size="icon" aria-label={t.configPage.removeAttachment + ' ' + path}
          onClick={() => onChange(files.filter(value => value !== path))}><X size={16} /></Button>
      </div>)}
      <Button className="mt-2" variant="secondary" onClick={chooseFiles}>{t.configPage.chooseAttachments}</Button>
      {error && <p role="alert" className="text-ui-danger">{error}</p>}
    </details>
  </SearchTarget>
}
