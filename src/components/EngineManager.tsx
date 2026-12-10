import { useEffect, useMemo, useRef, useState } from 'react'
import { AlertTriangle, Cpu, FolderOpen, LoaderCircle, Pencil, Plus, RefreshCw, Search, ShieldCheck, Star, Trash2 } from 'lucide-react'
import { confirm, message } from '@tauri-apps/plugin-dialog'
import { invokeApp as invoke } from '../lib/ipc'
import { useAppStore, type EngineInfo } from '../store'
import { formatMessage, useI18n } from '../i18n'
import { getEngineLabels } from '../i18n/pageLabels'
import {
  localizeEngineCapabilityError,
  normalizeEngineCapabilityStatus,
  normalizeEngineVersionStatus,
} from '../engineCapabilities'
import {
  probeEngineBatch,
  type EngineProbeBatchProgress,
  type EngineProbeBatchResult,
} from '../engineProbeBatch'
import { dedupePaths, isPathWithinRoot, pathsEqual } from '../utils/path'
import { Button, InsetSurface, MetricCard, PathText, SelectInput, Surface, TextInput } from './ui'

const backendTone = (backend: string) => {
  switch (backend) {
    case 'CUDA':
      return 'border-emerald-500/20 bg-emerald-500/10 text-ui-positive'
    case 'ROCm':
      return 'border-rose-500/20 bg-rose-500/10 text-ui-danger'
    case 'Vulkan':
      return 'border-violet-500/20 bg-violet-500/10 text-violet-700 dark:text-violet-300'
    default:
      return 'border-ui-line bg-ui-inset text-ui-body'
  }
}

const capabilityTone = (status: string) => {
  if (status === 'detected') return 'border-ui-line bg-ui-selected text-ui-positive'
  if (status === 'unprobed') return 'border-ui-line bg-ui-inset text-ui-muted'
  return 'border-ui-line bg-ui-warn-bg text-ui-warn'
}

const EngineManager = () => {
  const engines = useAppStore(state => state.engines)
  const scanEngines = useAppStore(state => state.scanEngines)
  const probeEngineCapabilities = useAppStore(state => state.probeEngineCapabilities)
  const addRuntimeWarning = useAppStore(state => state.addRuntimeWarning)
  const loadInitialData = useAppStore(state => state.loadInitialData)
  const engineScanLoading = useAppStore(state => state.engineScanLoading)
  const deleteEngine = useAppStore(state => state.deleteEngine)
  const renameEngine = useAppStore(state => state.renameEngine)
  const openEngineFolder = useAppStore(state => state.openEngineFolder)
  const defaultEngineId = useAppStore(state => state.defaultEngineId)
  const setDefaultEngineId = useAppStore(state => state.setDefaultEngineId)
  const engineDirs = useAppStore(state => state.engineDirs)
  const setEngineDirs = useAppStore(state => state.setEngineDirs)
  const { t, lang } = useI18n()

  const [editingId, setEditingId] = useState<string | null>(null)
  const [editName, setEditName] = useState('')
  const [selectedEngineId, setSelectedEngineId] = useState<string | null>(null)
  const [searchQuery, setSearchQuery] = useState('')
  const [backendFilter, setBackendFilter] = useState('all')
  const [probingEngineIds, setProbingEngineIds] = useState<Set<string>>(() => new Set())
  const [probeBatchProgress, setProbeBatchProgress] = useState<EngineProbeBatchProgress | null>(null)
  const [lastProbeBatchResult, setLastProbeBatchResult] = useState<EngineProbeBatchResult | null>(null)
  const [scanError, setScanError] = useState('')
  const editingCanceledRef = useRef(false)
  const probeOperationRef = useRef(false)

  const labels = useMemo(() => getEngineLabels(lang), [lang])
  const probeBusy = probingEngineIds.size > 0 || probeBatchProgress !== null

  useEffect(() => {
    loadInitialData()
  }, [loadInitialData])

  const validDefault = engines.find(engine => defaultEngineId && pathsEqual(engine.id, defaultEngineId))?.id
  useEffect(() => {
    if (!selectedEngineId && engines.length > 0) {
      setSelectedEngineId(validDefault ?? engines[0].id)
      return
    }
    if (selectedEngineId && !engines.some(engine => pathsEqual(engine.id, selectedEngineId))) {
      setSelectedEngineId(validDefault ?? engines[0]?.id ?? null)
    }
  }, [validDefault, engines, selectedEngineId])

  const backendCounts = useMemo(() => {
    const counts = new Map<string, number>()
    for (const engine of engines) {
      counts.set(engine.backend, (counts.get(engine.backend) ?? 0) + 1)
    }
    return counts
  }, [engines])

  const filteredEngines = useMemo(() => {
    const query = searchQuery.trim().toLowerCase()
    return engines.filter(engine => {
      const matchesBackend = backendFilter === 'all' || engine.backend === backendFilter
      const matchesQuery =
        query.length === 0 ||
        engine.name.toLowerCase().includes(query) ||
        engine.version.toLowerCase().includes(query) ||
        engine.backend.toLowerCase().includes(query) ||
        engine.dir.toLowerCase().includes(query)

      return matchesBackend && matchesQuery
    })
  }, [backendFilter, engines, searchQuery])

  const selectedEngine = useMemo(
    () => engines.find(engine => selectedEngineId && pathsEqual(engine.id, selectedEngineId)) ?? null,
    [engines, selectedEngineId],
  )

  const handleScan = async () => {
    if (probeOperationRef.current) return
    setScanError((await scanEngines(engineDirs)) ?? '')
  }

  const handleAddDirectory = async () => {
    if (probeOperationRef.current) return
    try {
      const dir = await invoke<string | null>('pick_authorized_directory', { purpose: 'engine' })
      if (!dir) return

      const nextDirs = dedupePaths([...engineDirs, dir])
      setEngineDirs(nextDirs)
      setScanError((await scanEngines(nextDirs)) ?? '')
    } catch {
      setScanError((await scanEngines(engineDirs)) ?? '')
    }
  }

  const handleRemoveDir = async (dir: string) => {
    if (probeOperationRef.current) return
    const removedEngines = engines.filter(engine => isPathWithinRoot(engine.dir, dir))
    const referenced = useAppStore.getState().instances.filter(instance => (
      removedEngines.some(engine => pathsEqual(engine.id, instance.config.engine_id))
    ))
    if (referenced.length > 0) {
      await message(formatMessage(t.engineMgr.removeDirInUse, { count: referenced.length }), { title: t.engineMgr.removeDirInUseTitle, kind: 'warning' })
      return
    }
    const confirmed = await confirm(t.engineMgr.removeDirConfirm, { title: t.engineMgr.remove, kind: 'warning' })
    if (!confirmed) return

    const nextDirs = engineDirs.filter(item => !pathsEqual(item, dir))
    setEngineDirs(nextDirs)
    setScanError((await scanEngines(nextDirs)) ?? '')
  }

  const handleDelete = async (id: string) => {
    if (probeOperationRef.current) return
    const engine = engines.find(item => item.id === id)
    if (!engine) return

    const confirmed = await confirm(t.engineMgr.removeConfirm, { title: t.engineMgr.remove, kind: 'warning' })
    if (!confirmed) return

    try {
      await deleteEngine(id)
      if (defaultEngineId && pathsEqual(defaultEngineId, id)) {
        setDefaultEngineId(null)
      }
    } catch (error) {
      const detail = String(error)
      addRuntimeWarning(detail)
      await message(detail, { title: t.engineMgr.remove, kind: 'error' })
    }
  }

  const commitRename = (id: string) => {
    const trimmed = editName.trim()
    if (trimmed) {
      renameEngine(id, trimmed)
    }
    setEditingId(null)
  }

  const startRename = (engine: EngineInfo) => {
    // A focused input may be removed before WebKit emits blur after Escape. Always clear the
    // cancellation guard when a new edit begins so it cannot swallow the next blur commit.
    editingCanceledRef.current = false
    setEditingId(engine.id)
    setEditName(engine.name)
  }

  const handleProbe = async (id: string) => {
    if (probeOperationRef.current || engineScanLoading) return
    probeOperationRef.current = true
    setLastProbeBatchResult(null)
    setProbingEngineIds(new Set([id]))
    try {
      await probeEngineCapabilities(id)
    } catch (error) {
      addRuntimeWarning(formatMessage(labels.probeFailed, { error: String(error) }))
    } finally {
      probeOperationRef.current = false
      setProbingEngineIds(new Set())
    }
  }

  const handleProbeAll = async () => {
    if (probeOperationRef.current || engineScanLoading || engines.length === 0) return
    probeOperationRef.current = true
    setLastProbeBatchResult(null)
    try {
      const result = await probeEngineBatch(engines, probeEngineCapabilities, {
        onProgress: setProbeBatchProgress,
        onActiveChange: (id, active) => {
          setProbingEngineIds(current => {
            const next = new Set(current)
            if (active) next.add(id)
            else next.delete(id)
            return next
          })
        },
      })
      setLastProbeBatchResult(result)
      if (result.failed > 0) {
        const summary = formatMessage(labels.probeAllSummary, {
          succeeded: result.succeeded,
          failed: result.failed,
        })
        const failureDetails = result.failures
          .map(failure => `${failure.name}: ${failure.error}`)
          .join('; ')
        addRuntimeWarning(`${summary} ${formatMessage(labels.probeAllFailedEngines, { names: failureDetails })}`)
      }
    } catch (error) {
      addRuntimeWarning(formatMessage(labels.probeFailed, { error: String(error) }))
    } finally {
      probeOperationRef.current = false
      setProbingEngineIds(new Set())
      setProbeBatchProgress(null)
    }
  }

  const capabilityLabel = (status: string) => {
    if (status === 'detected') return labels.capabilityDetected
    if (status === 'partial') return labels.capabilityPartial
    if (status === 'timeout') return labels.capabilityTimeout
    if (status === 'failed') return labels.capabilityFailed
    return labels.capabilityUnprobed
  }

  const versionStatusLabel = (engine: EngineInfo) => {
    const status = normalizeEngineVersionStatus(engine.capabilities)
    if (status === 'detected') return labels.versionDetected
    if (status === 'unknown') return labels.versionUnknown
    return labels.versionUnprobed
  }

  const versionLabel = (engine: EngineInfo) => (
    normalizeEngineVersionStatus(engine.capabilities) === 'detected' && engine.version.trim()
      ? engine.version
      : versionStatusLabel(engine)
  )

  return (
    <div className="space-y-5">
      <div className="mb-6 flex flex-col gap-5 xl:flex-row xl:items-end xl:justify-between">
        <div className="space-y-3">
          <div className="flex items-center gap-3">
            <div className="rounded-2xl border border-violet-500/20 bg-violet-500/10 p-3 text-violet-700 dark:text-violet-300">
              <Cpu className="h-5 w-5" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h1 className="text-3xl font-semibold tracking-tight text-ui-ink">{t.nav.engine}</h1>
                <span className="rounded-full border border-ui-line bg-ui-surface px-2.5 py-1 text-xs text-ui-muted">
                  {formatMessage(labels.engineCount, { count: engines.length })}
                </span>
              </div>
              <p className="text-sm text-ui-muted">
                {labels.subtitle}
              </p>
            </div>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-3" data-guide="engine-scan">
          {engines.length > 1 && (
            <Button
              onClick={() => void handleProbeAll()}
              disabled={engineScanLoading || probeBusy}
              title={labels.probeAllDescription}
              icon={probeBatchProgress
                ? <LoaderCircle className="h-4 w-4 animate-spin" />
                : <ShieldCheck className="h-4 w-4" />}
            >
              {probeBatchProgress
                ? formatMessage(labels.probeAllProgress, {
                    completed: probeBatchProgress.completed,
                    total: probeBatchProgress.total,
                  })
                : labels.probeAll}
            </Button>
          )}
          <Button
            onClick={handleScan}
            disabled={engineScanLoading || probeBusy}
            icon={<RefreshCw className={`h-4 w-4 ${engineScanLoading ? 'animate-spin' : ''}`} />}
          >
            {t.engineMgr.scan}
          </Button>
          <Button
            onClick={handleAddDirectory}
            disabled={engineScanLoading || probeBusy}
            variant="primary"
            icon={<Plus className="h-4 w-4" />}
          >
            {t.engineMgr.addDir}
          </Button>
        </div>
      </div>

      {scanError && (
        <div className="flex items-start gap-3 rounded-2xl border border-amber-500/30 bg-amber-500/10 px-4 py-3 text-sm text-ui-warn">
          <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
          <span>{scanError}</span>
        </div>
      )}

      {lastProbeBatchResult && (
        <div
          role="status"
          className={`flex items-start gap-3 rounded-2xl border px-4 py-3 text-sm ${
            lastProbeBatchResult.failed > 0
              ? 'border-amber-500/30 bg-amber-500/10 text-ui-warn'
              : 'border-emerald-500/30 bg-emerald-500/10 text-ui-positive'
          }`}
        >
          {lastProbeBatchResult.failed > 0
            ? <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
            : <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0" />}
          <div className="min-w-0">
            <p>
              {lastProbeBatchResult.failed > 0
                ? formatMessage(labels.probeAllSummary, {
                    succeeded: lastProbeBatchResult.succeeded,
                    failed: lastProbeBatchResult.failed,
                  })
                : formatMessage(labels.probeAllSuccess, { total: lastProbeBatchResult.total })}
            </p>
            {lastProbeBatchResult.failed > 0 && (
              <p className="mt-1 break-words text-xs opacity-80">
                {formatMessage(labels.probeAllFailedEngines, {
                  names: lastProbeBatchResult.failures.map(failure => failure.name).join(', '),
                })}
              </p>
            )}
          </div>
        </div>
      )}

      {defaultEngineId && !validDefault && engines.length > 0 && <p role="status" className="mb-3 text-sm text-ui-warn">
        {labels.missingDefault}
      </p>}
      <div className="mb-6 grid gap-4 md:grid-cols-2 xl:grid-cols-4">
        {[
          { label: labels.registered, value: engines.length, icon: Cpu, tone: 'text-ui-info bg-sky-500/10 border-sky-500/20' },
          { label: labels.default, value: validDefault ? 1 : 0, icon: Star, tone: 'text-ui-warn bg-amber-500/10 border-amber-500/20' },
          { label: labels.backends, value: backendCounts.size, icon: RefreshCw, tone: 'text-violet-700 dark:text-violet-300 bg-violet-500/10 border-violet-500/20' },
          { label: labels.scanRoots, value: engineDirs.length, icon: FolderOpen, tone: 'text-ui-positive bg-emerald-500/10 border-emerald-500/20' },
        ].map(card => (
          <MetricCard key={card.label} label={card.label} value={card.value} icon={<card.icon className="h-5 w-5" />} tone={card.tone} />
        ))}
      </div>

      <div className="grid gap-6 2xl:grid-cols-[280px,minmax(0,1.45fr),280px]">
        <Surface as="aside" className="p-5">
          <div className="mb-4">
            <h2 className="text-lg font-semibold text-ui-ink">{labels.scanRoots}</h2>
            <p className="mt-1 text-sm text-ui-muted">
              {labels.scanRootsDescription}
            </p>
          </div>

          <div className="space-y-3">
            {engineDirs.length === 0 ? (
              <div className="rounded-2xl border border-dashed border-ui-line px-4 py-8 text-center text-sm text-ui-muted">
                {t.engineMgr.noEngines}
              </div>
            ) : (
              engineDirs.map(dir => (
                <InsetSurface key={dir} className="p-4">
                  <div className="flex items-start justify-between gap-3">
                    <div className="min-w-0">
                      <PathText value={dir} maxLength={38} className="text-sm font-medium text-ui-ink" />
                      <p className="mt-1 text-xs text-ui-muted">
                        {engines.filter(engine => isPathWithinRoot(engine.dir, dir)).length} {labels.discovered}
                      </p>
                    </div>
                    <button
                      onClick={() => handleRemoveDir(dir)}
                      disabled={probeBusy}
                      className="rounded-lg p-2 text-ui-muted transition hover:bg-red-500/10 hover:text-ui-danger disabled:cursor-not-allowed disabled:opacity-50"
                      title={t.engineMgr.remove}
                    >
                      <Trash2 className="h-4 w-4" />
                    </button>
                  </div>
                </InsetSurface>
              ))
            )}
          </div>

          {backendCounts.size > 0 && (
            <InsetSurface className="mt-5 p-4">
              <p className="text-sm font-medium text-ui-ink">{labels.backendMix}</p>
              <div className="mt-3 flex flex-wrap gap-2">
                {[...backendCounts.entries()].map(([backend, count]) => (
                  <span key={backend} className={`rounded-full border px-2.5 py-1 text-xs ${backendTone(backend)}`}>
                    {backend} {labels.backendUnit} {count}
                  </span>
                ))}
              </div>
            </InsetSurface>
          )}
        </Surface>

        <Surface as="section" className="min-h-[620px] p-5">
          <div className="mb-5 flex flex-col gap-4 lg:flex-row lg:items-center lg:justify-between">
            <div>
              <h2 className="text-lg font-semibold text-ui-ink">{labels.inventory}</h2>
              <p className="mt-1 text-sm text-ui-muted">
                {labels.inventoryDescription}
              </p>
            </div>
            <div className="flex w-full flex-col gap-3 lg:max-w-xl lg:flex-row">
              <TextInput
                value={searchQuery}
                onChange={event => setSearchQuery(event.target.value)}
                placeholder={labels.search}
                leadingIcon={<Search className="h-4 w-4" />}
                className="flex-1"
              />
              <SelectInput
                value={backendFilter}
                onChange={event => setBackendFilter(event.target.value)}
              >
                <option value="all">{labels.allBackends}</option>
                {[...backendCounts.keys()].sort().map(backend => (
                  <option key={backend} value={backend}>
                    {backend}
                  </option>
                ))}
              </SelectInput>
            </div>
          </div>

          {filteredEngines.length === 0 ? (
            <div className="flex min-h-[420px] flex-col items-center justify-center rounded-2xl border border-dashed border-ui-line text-center">
              <Cpu className="mb-4 h-12 w-12 text-ui-body" />
              <p className="text-base text-ui-body">{t.engineMgr.noEngines}</p>
              <p className="mt-2 max-w-md text-sm text-ui-muted">
                {labels.emptyDescription}
              </p>
            </div>
          ) : (
            <div className="overflow-hidden rounded-2xl border border-ui-line">
              <div className="grid grid-cols-[minmax(0,2.1fr)_120px_140px_180px] gap-4 border-b border-ui-line bg-ui-inset px-4 py-3 text-xs uppercase tracking-[0.14em] text-ui-muted">
                <span>{labels.engine}</span>
                <span>{labels.backend}</span>
                <span>{labels.version}</span>
                <span className="text-right">{labels.actions}</span>
              </div>
              <div className="divide-y divide-ui-line bg-ui-inset">
                {filteredEngines.map(engine => {
                  const isSelected = Boolean(selectedEngineId && pathsEqual(selectedEngineId, engine.id))
                  const isDefault = Boolean(defaultEngineId && pathsEqual(defaultEngineId, engine.id))
                  return (
                    <div
                      key={engine.id}
                      data-selected={isSelected}
                      className="console-list-row grid cursor-pointer grid-cols-[minmax(0,2.1fr)_120px_140px_180px] gap-4 px-4 py-4"
                      onClick={() => setSelectedEngineId(engine.id)}
                    >
                      <div className="min-w-0">
                        <div className="flex items-center gap-2">
                          {editingId === engine.id ? (
                            <input
                              type="text"
                              value={editName}
                              onChange={event => setEditName(event.target.value)}
                              onClick={event => event.stopPropagation()}
                              onKeyDown={event => {
                                // Enter confirms an active IME composition on Linux. Let the IME
                                // finish updating the controlled input before treating Enter as save.
                                if (event.nativeEvent.isComposing) return
                                if (event.key === 'Enter') commitRename(engine.id)
                                if (event.key === 'Escape') {
                                  editingCanceledRef.current = true
                                  setEditingId(null)
                                }
                              }}
                              onBlur={() => {
                                if (editingCanceledRef.current) {
                                  editingCanceledRef.current = false
                                  return
                                }
                                commitRename(engine.id)
                              }}
                              autoFocus
                              aria-label={labels.rename}
                              className="h-8 w-full rounded-lg border border-ui-control bg-ui-surface px-3 text-sm text-ui-ink outline-none"
                            />
                          ) : (
                            <>
                              <button type="button" aria-pressed={isSelected} title={engine.name}
                                className="min-w-0 flex-1 truncate text-left text-sm font-medium text-ui-ink"
                                onClick={event => { event.stopPropagation(); setSelectedEngineId(engine.id) }}>
                                {engine.name}
                              </button>
                              <button
                                onClick={event => {
                                  event.stopPropagation()
                                  startRename(engine)
                                }}
                                className="shrink-0 rounded-md p-1 text-ui-muted transition hover:bg-ui-hover hover:text-ui-body"
                                title={labels.rename}
                              >
                                <Pencil className="h-3.5 w-3.5" />
                              </button>
                              {isDefault && (
                                <span
                                  className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-full border border-ui-line bg-ui-warn-bg text-ui-warn"
                                  aria-label={t.engineMgr.defaultEngine}
                                  title={t.engineMgr.defaultEngine}
                                >
                                  <Star className="h-3.5 w-3.5" aria-hidden="true" />
                                </span>
                              )}
                            </>
                          )}
                        </div>
                        <PathText value={engine.dir} maxLength={64} className="mt-1 text-xs text-ui-muted" />
                      </div>
                      <div className="flex items-center">
                        <span className="rounded-full border border-ui-line bg-ui-inset px-2.5 py-1 text-xs text-ui-body">
                          {engine.backend}
                        </span>
                      </div>
                      <div className="min-w-0 self-center">
                        <p className="truncate text-sm text-ui-body" title={versionLabel(engine)}>{versionLabel(engine)}</p>
                        <span className={`mt-1 inline-flex rounded-full border px-2 py-0.5 text-[11px] ${capabilityTone(normalizeEngineCapabilityStatus(engine.capabilities))}`}>
                          {capabilityLabel(normalizeEngineCapabilityStatus(engine.capabilities))}
                        </span>
                      </div>
                      <div className="flex items-center justify-end gap-2">
                        <button
                          onClick={event => {
                            event.stopPropagation()
                            setDefaultEngineId(engine.id)
                          }}
                          className={`whitespace-nowrap rounded-lg px-3 py-1.5 text-xs transition ${
                            isDefault
                              ? 'border border-ui-line bg-ui-inset text-ui-body'
                              : 'console-btn'
                          }`}
                        >
                          {isDefault ? t.engineMgr.defaultEngine : t.engineMgr.setDefault}
                        </button>
                        <button
                          onClick={event => {
                            event.stopPropagation()
                            openEngineFolder(engine.dir)
                          }}
                          className="rounded-lg p-2 text-ui-muted transition hover:bg-ui-hover hover:text-ui-ink"
                          title={t.engineMgr.openFolder}
                        >
                          <FolderOpen className="h-4 w-4" />
                        </button>
                        <button
                          onClick={event => {
                            event.stopPropagation()
                            void handleDelete(engine.id)
                          }}
                          disabled={probeBusy}
                          className="rounded-lg p-2 text-ui-muted transition hover:bg-red-500/10 hover:text-ui-danger disabled:cursor-not-allowed disabled:opacity-50"
                          title={t.engineMgr.remove}
                        >
                          <Trash2 className="h-4 w-4" />
                        </button>
                      </div>
                    </div>
                  )
                })}
              </div>
            </div>
          )}
        </Surface>

        <Surface as="aside" className="p-5">
          <div className="mb-4">
            <h2 className="text-lg font-semibold text-ui-ink">{labels.details}</h2>
            <p className="mt-1 text-sm text-ui-muted">
              {labels.detailsDescription}
            </p>
          </div>

          {!selectedEngine ? (
            <div className="flex min-h-[280px] flex-col items-center justify-center rounded-2xl border border-dashed border-ui-line text-center">
              <Cpu className="mb-4 h-10 w-10 text-ui-body" />
              <p className="text-sm text-ui-muted">
                {labels.noSelection}
              </p>
            </div>
          ) : (
            <div className="space-y-5">
              <InsetSurface className="p-4">
                <div className="flex items-start gap-3">
                  <div className={`rounded-2xl border p-3 ${backendTone(selectedEngine.backend)}`}>
                    <Cpu className="h-5 w-5" />
                  </div>
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-medium text-ui-ink">{selectedEngine.name}</p>
                    <PathText value={selectedEngine.dir} maxLength={58} className="mt-1 text-ui-muted" />
                  </div>
                </div>
              </InsetSurface>

              <InsetSurface className="space-y-3 p-4">
                {[
                  [labels.backend, selectedEngine.backend],
                  [labels.version, versionLabel(selectedEngine)],
                  [labels.versionRecognition, versionStatusLabel(selectedEngine)],
                  [labels.compatibility, capabilityLabel(normalizeEngineCapabilityStatus(selectedEngine.capabilities))],
                  [labels.supportedFlags, selectedEngine.capabilities?.supportedFlags?.length ?? 0],
                  [labels.lastProbe, selectedEngine.capabilities?.probedAt
                    ? new Date(selectedEngine.capabilities.probedAt * 1000).toLocaleString(lang)
                    : labels.never],
                  [labels.default, defaultEngineId && pathsEqual(defaultEngineId, selectedEngine.id) ? labels.yes : labels.no],
                  [labels.scanRoot, engineDirs.find(dir => isPathWithinRoot(selectedEngine.dir, dir)) || '--'],
                ].map(([label, value]) => (
                  <div key={label} className="grid min-w-0 grid-cols-2 items-start gap-3">
                    <span className="min-w-0 break-words text-sm text-ui-muted">{label}</span>
                    <span className="min-w-0 break-words text-right text-sm text-ui-body">
                      {label === (labels.scanRoot) && value !== '--'
                        ? <PathText value={String(value)} maxLength={32} className="justify-end text-ui-body" />
                        : value}
                    </span>
                  </div>
                ))}
              </InsetSurface>

              {selectedEngine.capabilities?.error && (
                <div className="rounded-lg border border-amber-500/20 bg-amber-500/10 px-3 py-2 text-xs leading-5 text-ui-warn">
                  {localizeEngineCapabilityError(selectedEngine.capabilities.error, labels)}
                </div>
              )}

              {normalizeEngineVersionStatus(selectedEngine.capabilities) === 'unknown' && (
                <div className="rounded-lg border border-amber-500/20 bg-amber-500/10 px-3 py-2 text-xs leading-5 text-ui-warn">
                  {labels.versionUnknownWarning}
                </div>
              )}

              <div className="grid gap-3">
                <Button
                  onClick={() => void handleProbe(selectedEngine.id)}
                  disabled={engineScanLoading || probeBusy}
                  icon={probingEngineIds.has(selectedEngine.id)
                    ? <LoaderCircle className="h-4 w-4 animate-spin" />
                    : <ShieldCheck className="h-4 w-4" />}
                >
                  {probingEngineIds.has(selectedEngine.id) ? labels.probing : labels.probeNow}
                </Button>
                <Button
                  onClick={() => setDefaultEngineId(selectedEngine.id)}
                  variant="primary"
                  icon={<Star className="h-4 w-4" />}
                >
                  {defaultEngineId && pathsEqual(defaultEngineId, selectedEngine.id) ? t.engineMgr.defaultEngine : t.engineMgr.setDefault}
                </Button>
                <Button
                  onClick={() => openEngineFolder(selectedEngine.dir)}
                  icon={<FolderOpen className="h-4 w-4" />}
                >
                  {t.engineMgr.openFolder}
                </Button>
                <Button
                  onClick={() => void handleDelete(selectedEngine.id)}
                  disabled={probeBusy}
                  variant="danger"
                  icon={<Trash2 className="h-4 w-4" />}
                >
                  {t.engineMgr.remove}
                </Button>
              </div>
            </div>
          )}
        </Surface>
      </div>
    </div>
  )
}

export default EngineManager
