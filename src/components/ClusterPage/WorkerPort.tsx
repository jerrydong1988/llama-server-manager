import { useI18n } from '../../i18n'
import { validPort } from '../../port'
import { TextInput } from '../ui'

export function WorkerPort({ id, label, value, onChange }: {
  id: string; label: string; value: number; onChange: (port: number) => void
}) {
  const { t } = useI18n()
  const invalid = !validPort(value)
  return (
    <div>
      <label htmlFor={id} className="mb-1 block text-xs font-medium text-ui-muted">{label}</label>
      <TextInput id={id} type="number" required min={1} max={65535} step={1}
        aria-invalid={invalid} aria-describedby={invalid ? id + '-error' : undefined}
        value={Number.isNaN(value) ? '' : value}
        onChange={event => onChange(event.target.valueAsNumber)} className="h-10" />
      {invalid && <p id={id + '-error'} role="alert" className="text-xs text-ui-danger">{t.instanceWorkspace.invalidPort}</p>}
    </div>
  )
}
