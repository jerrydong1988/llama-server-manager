import { useEffect, useState } from 'react'
import './workspace.css'
import { ChevronDown, ChevronRight, ChevronUp, Copy, Terminal } from 'lucide-react'
import type { InstanceConfig } from '../../store'
import type { Translations } from '../../i18n'
import type { getConfigPageLabels } from '../../i18n/configPageCopy'
import { exportShellCommand } from '../../store/commandFormatting'
import { buildCommandPreview } from '../InstanceManager/commandPreview'
import { Button, Surface } from '../ui'
import { fieldLabel } from './configWorkspace'

type Labels = ReturnType<typeof getConfigPageLabels>
type Field = keyof InstanceConfig
export type ParameterView = 'all' | 'common' | 'modified' | 'compatibility' | 'advanced'

export function ParameterViews({ labels, view, onChange }: {
  labels: Labels
  view: ParameterView
  onChange: (next: ParameterView) => void
}) {
  const titles: Record<ParameterView, string> = {
    all: labels.viewAll,
    common: labels.viewCommon,
    modified: labels.viewModified,
    compatibility: labels.viewCompatibility,
    advanced: labels.viewAdvanced,
  }
  return <div className="parameter-views" role="group" aria-label={labels.parameterViews}>
    {(Object.keys(titles) as ParameterView[]).map(key =>
      <button key={key} type="button" className="console-filter" data-parameter-view={key}
        aria-pressed={view === key} onClick={() => onChange(key)}>{titles[key]}</button>)}
  </div>
}

export function OverrideIndex({ fields, title, empty, t, onLocate }: {
  fields: Field[]
  title: string
  empty: string
  t: Translations
  onLocate: (key: Field) => void
}) {
  return <Surface as="section" className="override-index">
    <h3>{title} · {fields.length}</h3>
    {fields.length === 0 ? <p className="text-ui-muted">{empty}</p> : <div>
      {fields.map(key => <button type="button" key={key} onClick={() => onLocate(key)}>
        <span>{fieldLabel(key, t)}</span>
        <code>{key}</code>
        <ChevronRight size={14} />
      </button>)}
    </div>}
  </Surface>
}

// The preview is a read-only consumer of the existing preflight. Never launch a
// second probe or expose the unmasked arguments in the DOM or clipboard.
export function CommandSummary({ command, labels, pending, dock = false }: {
  dock?: boolean
  command?: string[]
  labels: Labels
  pending: boolean
}) {
  const [feedback, setFeedback] = useState('')
  const [expanded, setExpanded] = useState(false)
  const preview = command?.length && !pending ? buildCommandPreview(command) : null
  useEffect(() => {
    setFeedback('')
  }, [command])
  useEffect(() => {
    if (!feedback) return
    const timer = setTimeout(() => setFeedback(''), 2000)
    return () => clearTimeout(timer)
  }, [feedback])

  const copy = async () => {
    if (!preview) return
    try {
      const shell = /win/i.test(navigator.platform) ? 'powershell' : 'posix'
      await navigator.clipboard.writeText(exportShellCommand(preview.maskedCommand, shell))
      setFeedback(labels.previewCopied)
    } catch {
      setFeedback(labels.previewCopyError)
    }
  }
  const heading = <><Terminal size={16} />{labels.previewTitle}</>
  return <Surface as="section" className="config-command" data-testid="config-command" data-expanded={dock && expanded}>
    <header>
      <h3>{dock ? <button type="button" aria-expanded={expanded} onClick={() => setExpanded(value => !value)}>
        {heading}{expanded ? <ChevronDown size={14} /> : <ChevronUp size={14} />}
      </button> : heading}</h3>
      {preview && <Button size="sm" variant="subtle" onClick={() => void copy()} icon={<Copy size={14} />}>{labels.previewCopy}</Button>}
    </header>
    {preview ? <pre tabIndex={0}>{preview.maskedCommand.map(arg => /\s/.test(arg) ? JSON.stringify(arg) : arg).join(' ')}</pre>
      : <p>{pending ? labels.previewPending : labels.previewUnavailable}</p>}
    {preview?.hasSecrets && <p>{labels.previewMasked}</p>}
    {feedback && <p role="status">{feedback}</p>}
  </Surface>
}
