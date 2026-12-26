import { useMemo, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { BookOpen, X } from 'lucide-react'
import { useI18n } from '../../i18n'
import { directoryCopy, directoryEntries } from '../../i18n/parameterIndex'
import { IconButton, SelectInput, TextInput } from '../ui'
import { handleConfigDialogKeyDown } from './useConfigSaveShortcut'

// Only schema names and captions are passed to the lookup. In particular,
// indexing a different engine never probes it or reads any instance values.
export function ParameterIndex() {
  const { lang } = useI18n()
  const copy = directoryCopy(lang)
  const dialog = useRef<HTMLDialogElement>(null)
  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState('')
  const [category, setCategory] = useState('')
  const entries = useMemo(() => open ? directoryEntries(lang) : [], [lang, open])
  const terms = query.trim().toLowerCase().split(/\s+/)
  const matches = entries.filter(entry => (!category || String(entry.group) === category)
    && terms.every(term => entry.terms.includes(term)))
  return <>
    <IconButton label={copy.title} icon={<BookOpen size={16} />} className="parameter-index-trigger" onClick={() => {
      setOpen(true)
      dialog.current?.showModal()
      dialog.current?.querySelector('input')?.focus()
    }} />
    {createPortal(<dialog className="parameter-index console-overlay" ref={dialog} aria-label={copy.title}
      onKeyDown={handleConfigDialogKeyDown}
      onClose={() => { setQuery(''); setCategory(''); setOpen(false) }}>
      <header>
        <h2>{copy.title}</h2><span role="status">{matches.length} {copy.count}</span>
        <IconButton label={copy.close} icon={<X size={16} />} onClick={() => dialog.current?.close()} />
      </header>
      <p>{copy.help}</p>
      <div className="parameter-index-filters">
        <TextInput type="search" value={query} aria-label={copy.search} placeholder={copy.search}
          onChange={event => setQuery(event.target.value)} />
        <SelectInput value={category} aria-label={copy.all} onChange={event => setCategory(event.target.value)}>
          <option value="">{copy.all}</option>
          {copy.groups.map((name, i) => <option key={name} value={i}>{name}</option>)}
        </SelectInput>
      </div>
      <ul key={category + query} tabIndex={0}>
        {matches.map(row => <li key={row.key} data-field-key={row.key}>
          <span>{copy.groups[row.group]}</span><b>{row.label}</b>
          <code>{row.key}</code><code>{row.flags}</code>
        </li>)}
        {!matches.length && <li>{copy.empty}</li>}
      </ul>
    </dialog>, document.body)}
  </>
}
