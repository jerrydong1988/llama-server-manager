import { useEffect, useState, type KeyboardEvent } from 'react'
import { ChevronDown, ChevronUp, Search, X } from 'lucide-react'
import type { getConfigPageLabels } from '../../i18n/configPageCopy'
import { Button, TextInput } from '../ui'

type Labels = ReturnType<typeof getConfigPageLabels>

const matchedFields = () => Array.from(
  document.querySelectorAll<HTMLElement>('[data-config-search-match="true"]'),
)

const clearCurrentResult = () => {
  document.querySelectorAll<HTMLElement>('[data-config-search-current="true"]')
    .forEach(element => element.removeAttribute('data-config-search-current'))
}

const focusResult = (element: HTMLElement) => {
  clearCurrentResult()
  let details = element.closest('details')
  while (details) {
    details.open = true
    details = details.parentElement?.closest('details') ?? null
  }
  element.dataset.configSearchCurrent = 'true'
  element.scrollIntoView({ behavior: 'smooth', block: 'center' })
  requestAnimationFrame(() => {
    const primaryControl = (element instanceof HTMLLabelElement && element.control) || element.querySelector<HTMLElement>('input:not([type="hidden"], [type="range"]), select, textarea, button[role="switch"]')
    const fallbackControl = element.querySelector<HTMLElement>('button')
    ;(primaryControl ?? fallbackControl)?.focus({ preventScroll: true })
  })
}

// Dedicated engine editors use native labelled inputs, not llama.cpp field keys.
// Search the labels and stable control ids, never input values or credentials.
const engineMatches = (query: string) => {
  const term = query.trim().toLowerCase().replace(/^--/, '').replace(/-/g, '_')
  if (!term) return []
  return Array.from(document.querySelectorAll<HTMLElement>('[data-engine-editor] :is(label, h3, summary, [role=radiogroup])'))
    .filter(element => {
      const control = element instanceof HTMLLabelElement ? element.control : null
      const copy = element.cloneNode(true) as HTMLElement
      copy.querySelectorAll('input, select, textarea, button').forEach(node => node.remove())
      return [copy.textContent, element.getAttribute('aria-label'), control?.id, control?.getAttribute('aria-label')]
        .some(value => value?.toLowerCase().replace(/-/g, '_').includes(term))
    })
}

export function EngineParameterSearch({ labels }: { labels: Labels }) {
  const [query, setQuery] = useState('')
  return <ParameterSearch labels={labels} query={query} onQueryChange={setQuery} engineEditor />
}

export function ParameterSearch({ query, onQueryChange, labels, engineEditor }: {
  query: string; onQueryChange: (value: string) => void; labels: Labels; engineEditor?: boolean
}) {
  const [matchCount, setMatchCount] = useState(0)
  const [activeIndex, setActiveIndex] = useState(-1)

  useEffect(() => {
    clearCurrentResult()
    setActiveIndex(-1)
    if (!query.trim()) {
      setMatchCount(0)
      return
    }
    let secondFrame = 0
    const firstFrame = requestAnimationFrame(() => {
      secondFrame = requestAnimationFrame(() => setMatchCount((engineEditor ? engineMatches(query) : matchedFields()).length))
    })
    return () => {
      cancelAnimationFrame(firstFrame)
      if (secondFrame) cancelAnimationFrame(secondFrame)
    }
  }, [query, engineEditor])

  const navigate = (direction: 1 | -1) => {
    const matches = engineEditor ? engineMatches(query) : matchedFields()
    setMatchCount(matches.length)
    if (matches.length === 0) return
    const nextIndex = activeIndex < 0
      ? (direction === 1 ? 0 : matches.length - 1)
      : (activeIndex + direction + matches.length) % matches.length
    setActiveIndex(nextIndex)
    focusResult(matches[nextIndex])
  }

  const clear = () => {
    clearCurrentResult()
    onQueryChange('')
  }

  const handleKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing) return
    if (event.key === 'Enter') {
      event.preventDefault()
      navigate(event.shiftKey ? -1 : 1)
    } else if (event.key === 'Escape') {
      event.preventDefault()
      clear()
    }
  }

  return (
    <div className="flex min-w-0 flex-wrap items-center gap-2" title={labels.parameterSearchKeys}>
        <TextInput
          type="text"
          value={query}
          onChange={event => onQueryChange(event.target.value)}
          onKeyDown={handleKeyDown}
          placeholder={labels.parameterSearchPlaceholder}
          leadingIcon={<Search className="h-4 w-4" />}
          aria-label={labels.parameterSearch}
          className="min-w-0 flex-1"
        />
        {query && (
          <>
            <span className={`min-w-[76px] text-center text-xs ${matchCount > 0 ? 'text-ui-muted' : 'text-ui-warn'}`}>
              {matchCount > 0
                ? `${activeIndex >= 0 ? activeIndex + 1 : 0} / ${matchCount}`
                : labels.parameterSearchNoResults}
            </span>
            <Button type="button" onClick={() => navigate(-1)} disabled={matchCount === 0} variant="secondary" size="icon" title={labels.parameterSearchPrevious} aria-label={labels.parameterSearchPrevious}>
              <ChevronUp className="h-4 w-4" />
            </Button>
            <Button type="button" onClick={() => navigate(1)} disabled={matchCount === 0} variant="secondary" size="icon" title={labels.parameterSearchNext} aria-label={labels.parameterSearchNext}>
              <ChevronDown className="h-4 w-4" />
            </Button>
            <Button type="button" onClick={clear} variant="subtle" size="icon" title={labels.parameterSearchClear} aria-label={labels.parameterSearchClear}>
              <X className="h-4 w-4" />
            </Button>
          </>
        )}
    </div>
  )
}
