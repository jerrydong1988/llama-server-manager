import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { confirm } from '@tauri-apps/plugin-dialog'
import { useVirtualizer } from '@tanstack/react-virtual'
import { Activity, ChevronDown, Pause, Play, Search, Trash2 } from 'lucide-react'
import { useAppStore } from '../store'
import { InstanceShortcuts } from './shell/InstanceSwitchboard'
import { useI18n } from '../i18n'
import { getLogsLabels } from '../i18n/pageLabels'
import { useLogSelection } from '../hooks/useLogSelection'
import { Button, InsetSurface, SelectInput, Surface, TextInput } from './ui'

const ERROR_LOG_PATTERN = /error|fail|panic|fatal|\u9519\u8bef|\u5931\u8d25|\u5f02\u5e38|\u81f4\u547d/i
const WARNING_LOG_PATTERN = /warn|warning|\u8b66\u544a|\u8b66\u793a/i
const EMPTY_LOGS: never[] = []

function logLevel(text: string) {
  return ERROR_LOG_PATTERN.test(text) ? 'error' : WARNING_LOG_PATTERN.test(text) ? 'warn' : 'info'
}

const LogsViewer = () => {
  const [selectedInstanceId, setSelectedInstanceId] = useState(() => useAppStore.getState().logInstanceId ?? '')
  const instances = useAppStore(state => state.instances)
  const instanceLogs = useAppStore(state => (
    selectedInstanceId ? (state.logs[selectedInstanceId] || EMPTY_LOGS) : EMPTY_LOGS
  ))
  const allLogs = useAppStore(state => (
    selectedInstanceId ? EMPTY_LOGS : state.recentLogs
  ))
  const clearLogs = useAppStore(state => state.clearLogs)
  const { t, lang } = useI18n()
  const [autoScroll, setAutoScroll] = useState(true)
  const [filterText, setFilterText] = useState('')
  const [level, setLevel] = useState<'all' | ReturnType<typeof logLevel>>('all')
  const scrollRef = useRef<HTMLDivElement>(null)
  const labels = useMemo(() => getLogsLabels(lang), [lang])

  const sourceLogs = selectedInstanceId ? instanceLogs : allLogs
  const instanceNames = useMemo(
    () => new Map(instances.map(instance => [instance.id, instance.name])),
    [instances],
  )

  const filteredLogs = useMemo(() => {
    const query = filterText.trim().toLowerCase()
    if (!query && level === 'all') return sourceLogs
    return sourceLogs.filter(entry => {
      if (level !== 'all' && logLevel(entry.text) !== level) return false
      if (!query) return true
      const instanceName = instanceNames.get(entry.instanceId) || entry.instanceId
      return (
        entry.text.toLowerCase().includes(query) ||
        instanceName.toLowerCase().includes(query)
      )
    })
  }, [filterText, instanceNames, sourceLogs, level])

  const {
    selectedLogs: displayLogs, selectionActive, beginSelection, clearSelection, rangeExtractor,
  } = useLogSelection(filteredLogs, scrollRef)

  const logVirtualizer = useVirtualizer({
    count: displayLogs.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 36,
    overscan: 16,
    rangeExtractor,
    getItemKey: index => {
      const entry = displayLogs[index]
      return entry ? `${entry.instanceId}-${entry.timestamp}-${index}` : index
    },
  })

  const hasLogs = displayLogs.length > 0
  const latestLogTimestamp = displayLogs[displayLogs.length - 1]?.timestamp || 0
  const hasRunningInstance = selectedInstanceId
    ? instances.some(instance => instance.id === selectedInstanceId && instance.status === 'running')
    : instances.some(instance => instance.status === 'running')

  const stats = useMemo(() => {
    const counts = { error: 0, warn: 0, info: 0 }
    for (const entry of sourceLogs) counts[logLevel(entry.text)] += 1
    return counts
  }, [sourceLogs])

  useEffect(() => {
    if (autoScroll && !selectionActive && scrollRef.current) {
      const frame = requestAnimationFrame(() => {
        if (displayLogs.length > 0) logVirtualizer.scrollToIndex(displayLogs.length - 1, { align: 'end' })
      })
      return () => cancelAnimationFrame(frame)
    }
  }, [displayLogs.length, latestLogTimestamp, autoScroll, selectionActive, selectedInstanceId, filterText, logVirtualizer])

  const handleInstanceChange = (id: string) => {
    clearSelection()
    setSelectedInstanceId(id)
    setAutoScroll(true)
    setFilterText('')
  }

  const handleScroll = useCallback(() => {
    const element = scrollRef.current
    if (!element || selectionActive) {
      return
    }
    const atBottom = element.scrollHeight - element.scrollTop - element.clientHeight < 80
    if (!atBottom && autoScroll) {
      setAutoScroll(false)
    }
    if (atBottom && !autoScroll) {
      setAutoScroll(true)
    }
  }, [autoScroll, selectionActive])

  const scrollToBottom = () => {
    clearSelection()
    if (displayLogs.length > 0) logVirtualizer.scrollToIndex(displayLogs.length - 1, { align: 'end' })
    setAutoScroll(true)
  }

  const toggleAutoScroll = () => {
    if (autoScroll) {
      setAutoScroll(false)
    } else {
      scrollToBottom()
    }
  }

  const handleClear = async () => {
    if (selectedInstanceId) {
      const confirmed = await confirm(t.logs.clearConfirm, { title: t.logs.clear, kind: 'warning' })
      if (!confirmed) {
        return
      }
      clearLogs(selectedInstanceId)
    } else {
      const confirmed = await confirm(t.logs.clearAllConfirm || t.logs.clearConfirm, { title: t.logs.clear, kind: 'warning' })
      if (!confirmed) {
        return
      }
      for (const id of Object.keys(useAppStore.getState().logs)) {
        clearLogs(id)
      }
    }
    clearSelection()
    setAutoScroll(true)
  }

  return (
    <div className="workbench-page">
      <div className="workbench-toolbar">
        <div className="workbench-intro">
          <strong>{sourceLogs.length + ' ' + t.logs.entries}</strong>
          <p>{labels.subtitle}</p>
        </div>
        <div className="flex flex-wrap items-center gap-3" data-guide="logs-clear">
          {selectedInstanceId && <InstanceShortcuts id={selectedInstanceId} view="logs" />}
          <Button
            onClick={toggleAutoScroll}
            variant={autoScroll ? 'success' : 'secondary'}
            icon={autoScroll ? <Play className="h-4 w-4" /> : <Pause className="h-4 w-4" />}
          >
            {autoScroll ? t.logs.following : t.logs.paused}
          </Button>
          <Button
            onClick={handleClear}
            variant="danger"
            icon={<Trash2 className="h-4 w-4" />}
          >
            {t.logs.clear}
          </Button>
        </div>
      </div>

      <div className="workbench-totals log-filters" role="group" aria-label={labels.filterLevel}>
        {(['all', 'error', 'warn', 'info'] as const).map(key => (
          <button key={key} type="button" className="console-metric" data-log-filter={key}
            aria-pressed={level === key} onClick={() => {
              clearSelection()
              setLevel(level === key ? 'all' : key)
            }}>
            <span>{{ all: labels.allLevels, error: labels.errors, warn: labels.warnings, info: labels.info }[key]}</span>
            <strong>{key === 'all' ? sourceLogs.length : stats[key]}</strong>
          </button>
        ))}
      </div>

      <div className="log-workspace">
        <Surface as="aside" className="h-fit p-5">
          <div className="mb-4">
            <h2 className="text-lg font-semibold text-ui-ink">{labels.logScope}</h2>
            <p className="mt-1 text-sm text-ui-muted">{labels.logScopeDesc}</p>
          </div>

          <label className="mb-4 block">
            <span className="mb-2 block text-xs font-medium text-ui-muted">{t.logs.selectInstance}</span>
            <SelectInput
              value={selectedInstanceId}
              onChange={event => handleInstanceChange(event.target.value)}
              className="w-full"
            >
              <option value="">{t.logs.allInstances}</option>
              {instances.map(instance => (
                <option key={instance.id} value={instance.id}>
                  {instance.name} {instance.status === 'running' ? t.logs.runningTag : ''}
                </option>
              ))}
            </SelectInput>
          </label>

          <TextInput
            value={filterText}
            onChange={event => { clearSelection(); setFilterText(event.target.value) }}
            placeholder={labels.filterPlaceholder}
            leadingIcon={<Search className="h-4 w-4" />}
          />

          <InsetSurface className="mt-5 space-y-3 p-4">
            {[
              [labels.scope, selectedInstanceId ? instances.find(instance => instance.id === selectedInstanceId)?.name || selectedInstanceId : t.logs.allInstances],
              [labels.liveTail, autoScroll ? t.logs.following : t.logs.paused],
              [labels.runningSource, hasRunningInstance ? labels.yes : labels.no],
            ].map(([label, value]) => (
              <div key={label} className="flex items-center justify-between gap-3">
                <span className="text-sm text-ui-muted">{label}</span>
                <span className="max-w-[160px] truncate text-right text-sm text-ui-body" title={value}>
                  {value}
                </span>
              </div>
            ))}
          </InsetSurface>

          <p className="mt-4 text-xs leading-6 text-ui-muted">{t.logs.hint}</p>
        </Surface>

        <Surface as="section" className="overflow-hidden">
          <div className="flex items-center justify-between gap-3 border-b border-ui-line bg-ui-inset px-5 py-3">
            <div className="min-w-0 flex-1">
              <h2 className="text-lg font-semibold text-ui-ink">{labels.liveConsole}
                <small className="ml-3 text-xs font-normal text-ui-muted">{labels.visible} {displayLogs.length}</small>
              </h2>
              <p className="mt-1 truncate text-sm text-ui-muted" title={selectionActive ? t.logs.selectionHint : undefined}>
                {selectionActive ? t.logs.selectionHint : selectedInstanceId ? labels.focusedStream : labels.mergedTimeline}
              </p>
            </div>
            {!autoScroll && hasLogs && (
              <Button
                onClick={scrollToBottom}
                variant="primary"
                size="sm"
                icon={<ChevronDown className="h-4 w-4" />}
              >
                {t.logs.scrollToBottom}
              </Button>
            )}
          </div>

          <div
            ref={scrollRef}
            data-log-console
            onScroll={handleScroll}
            onMouseDownCapture={event => { if (beginSelection(event)) setAutoScroll(false) }}
            className="relative h-[max(340px,calc(100vh-330px))] overflow-y-auto bg-ui-inset text-ui-body px-5 py-4 font-mono text-sm leading-7"
          >
            {!hasLogs ? (
              <div className="flex h-full flex-col items-center justify-center text-center">
                <Activity className="mb-4 h-10 w-10 text-ui-body" />
                <p className="text-ui-muted">
                  {instances.length === 0 ? t.logs.noInstances : selectedInstanceId ? t.logs.noLogsForInstance : t.logs.noLogs}
                </p>
              </div>
            ) : (
              <div
                className="relative w-full"
                style={{ height: `${logVirtualizer.getTotalSize()}px` }}
              >
                {logVirtualizer.getVirtualItems().map(virtualRow => {
                  const entry = displayLogs[virtualRow.index]
                  const time = new Date(entry.timestamp).toLocaleTimeString()
                  const instanceName = instanceNames.get(entry.instanceId) || entry.instanceId
                  const text = entry.text
                  const lower = text.toLowerCase()

                  let tone = 'text-ui-body'
                  if (ERROR_LOG_PATTERN.test(text)) {
                    tone = 'text-ui-danger'
                  } else if (WARNING_LOG_PATTERN.test(text)) {
                    tone = 'text-ui-warn'
                  } else if (/listening|ready|ok|success|loaded/.test(lower)) {
                    tone = 'text-ui-positive'
                  } else if (/token|speed|t\/s/.test(lower)) {
                    tone = 'text-ui-info'
                  }

                  return (
                    <div
                      key={virtualRow.key}
                      ref={logVirtualizer.measureElement}
                      data-index={virtualRow.index}
                      data-log-row={virtualRow.index}
                      className="absolute left-0 top-0 w-full pb-1"
                      style={{ transform: `translateY(${virtualRow.start}px)` }}
                    >
                      <div className="grid grid-cols-[84px,minmax(120px,180px),minmax(0,1fr)] gap-4 rounded-lg px-2 py-1 hover:bg-ui-hover">
                        <span className="text-xs text-ui-muted">{time}</span>
                        <span className="truncate text-xs text-ui-muted">{instanceName}</span>
                        <span className={`${tone} whitespace-pre-wrap break-all`}>{text}</span>
                      </div>
                    </div>
                  )
                })}
              </div>
            )}

            {autoScroll && hasLogs && hasRunningInstance && (
              <div className="absolute bottom-3 left-4 inline-flex items-center gap-2 rounded-full border border-emerald-500/20 bg-emerald-500/10 px-3 py-1 text-xs text-ui-positive">
                <Play className="h-3 w-3" />
                {t.logs.following}
              </div>
            )}
          </div>
        </Surface>
      </div>
    </div>
  )
}

export default LogsViewer
