import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { confirmWorkerRemoval } from './workerRemoval'
import { removalCopy } from '../../i18n/removal'
import { invokeApp as invoke } from '../../lib/ipc'
import { Check, Copy, Play, Plus, Radio, RefreshCw, Server, Square, StopCircle, Trash2, X, Zap } from 'lucide-react'
import { useAppStore, type WorkerInfo } from '../../store'
import { refreshWorkerInventory } from '../../store/workerInventory'
import { useI18n } from '../../i18n'
import { getClusterLabels } from '../../i18n/pageLabels'
import { validPort } from '../../port'
import { WorkerPort } from './WorkerPort'
import { formatPathForDisplay, pathsEqual } from '../../utils/path'
import { Badge, Button, InsetSurface, InstanceEndpoint, MetricCard, SectionHeader, SelectInput, Surface, TextInput } from '../ui'

const errorMessage = (error: unknown) => error instanceof Error ? error.message : String(error)
type RpcLaunchResult = { ok: boolean; host?: string; port?: number; error?: string }
type WorkerTestResult = { ok: boolean }

export default function ClusterPage() {
  const { t, lang } = useI18n()
  const labels = useMemo(() => getClusterLabels(lang), [lang])
  const workers = useAppStore(state => state.workers)
  const clusterScanning = useAppStore(state => state.clusterScanning)
  const setWorkers = useAppStore(state => state.setWorkers)
  const removeWorker = useAppStore(state => state.removeWorker)
  const setClusterScanning = useAppStore(state => state.setClusterScanning)
  const updateWorker = useAppStore(state => state.updateWorker)
  const addRuntimeWarning = useAppStore(state => state.addRuntimeWarning)
  const engines = useAppStore(state => state.engines)
  const defaultEngineId = useAppStore(state => state.defaultEngineId)

  const [expanded, setExpanded] = useState<Set<string>>(new Set())
  const [showAddDialog, setShowAddDialog] = useState(false)
  const [formData, setFormData] = useState({ host: '', port: 50052, name: '' })
  const [adding, setAdding] = useState(false)
  const [addError, setAddError] = useState('')
  const invalidWorkerPort = !validPort(formData.port)
  const canAdd = !adding && !!formData.host.trim() && !invalidWorkerPort
  const [copiedId, setCopiedId] = useState<string | null>(null)
  const [mdnsActive, setMdnsActive] = useState(false)
  const [mdnsBusy, setMdnsBusy] = useState(false)
  const [mdnsError, setMdnsError] = useState('')
  const [showLaunchWizard, setShowLaunchWizard] = useState(false)
  const [launchStep, setLaunchStep] = useState(0)
  const [launchForm, setLaunchForm] = useState({
    host: '',
    user: '',
    keyPath: '',
    port: 50052,
    rpcPath: '',
    sshPort: 22,
    remoteOs: 'auto',
  })

  useEffect(() => {
    let disposed = false
    invoke<boolean>('is_mdns_discovery_active')
      .then(active => {
        if (!disposed) setMdnsActive(active)
      })
      .catch(error => {
        if (!disposed) setMdnsError(errorMessage(error))
      })
    return () => {
      disposed = true
    }
  }, [])
  const [localHosts, setLocalHosts] = useState<Set<string>>(new Set(['127.0.0.1', 'localhost', '::1']))
  const [launching, setLaunching] = useState(false)
  const [launchError, setLaunchError] = useState('')
  const [showLocalLaunch, setShowLocalLaunch] = useState(false)
  const [localPort, setLocalPort] = useState(50052)
  const validRemotePorts = validPort(launchForm.port) && validPort(launchForm.sshPort)
  const [localEngineId, setLocalEngineId] = useState('')
  const [customEngineDir, setCustomEngineDir] = useState('')
  const selectedEngine = engines.find(engine => engine.id === localEngineId)
    ?? engines.find(engine => defaultEngineId && pathsEqual(engine.id, defaultEngineId)) ?? engines[0]
  const [localMode, setLocalMode] = useState<'engine' | 'custom'>('engine')
  const engineDir = localMode === 'custom' ? customEngineDir.trim() : selectedEngine?.dir
  const canLaunchLocal = !launching && validPort(localPort) && (localMode === 'engine' || !!engineDir)
  const scanGenerationRef = useRef(0)
  const dialogRef = useRef<HTMLDivElement>(null)
  // Disabling the focused submit button can leave Escape and Tab on document.body.
  useLayoutEffect(() => {
    if (document.activeElement === document.body) dialogRef.current?.focus()
  }, [launchStep, launching, adding, launchError, addError])

  useEffect(() => () => {
    scanGenerationRef.current += 1
  }, [])

  useEffect(() => {
    if (!showAddDialog && !showLaunchWizard && !showLocalLaunch) return

    const dialog = dialogRef.current
    if (!dialog) return
    const previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null
    const focusableSelector = [
      ':is(button,input,select,textarea):enabled',
      '[href]',
      '[tabindex]:not([tabindex="-1"])',
    ].join(',')

    const closeDialog = () => {
      if (showLocalLaunch) {
        setShowLocalLaunch(false)
      } else if (showLaunchWizard) {
        setShowLaunchWizard(false)
        setLaunchStep(0)
      } else {
        setShowAddDialog(false)
      }
    }

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        closeDialog()
        return
      }
      if (event.key !== 'Tab') return

      const focusable = Array.from(dialog.querySelectorAll<HTMLElement>(focusableSelector))
        .filter(element => element.offsetParent !== null)
      if (focusable.length === 0) {
        event.preventDefault()
        dialog.focus()
        return
      }

      const first = focusable[0]
      const last = focusable[focusable.length - 1]
      const active = document.activeElement
      if (event.shiftKey && (active === first || !dialog.contains(active))) {
        event.preventDefault()
        last.focus()
      } else if (!event.shiftKey && active === last) {
        event.preventDefault()
        first.focus()
      }
    }

    dialog.addEventListener('keydown', handleKeyDown)
    const focusFrame = window.requestAnimationFrame(() => {
      const first = dialog.querySelector<HTMLElement>(focusableSelector)
      ;(first || dialog).focus()
    })

    return () => {
      window.cancelAnimationFrame(focusFrame)
      dialog.removeEventListener('keydown', handleKeyDown)
      if (previousFocus?.isConnected) previousFocus.focus()
    }
  }, [showAddDialog, showLaunchWizard, showLocalLaunch])

  useEffect(() => {
    let active = true
    void refreshWorkerInventory(setWorkers, 'get_workers', () => active)
      .catch(error => {
        console.error('Failed to load workers:', error)
        addRuntimeWarning(`${labels.workerLoadFailed}: ${errorMessage(error)}`)
      })
    return () => { active = false }
  }, [addRuntimeWarning, labels.workerLoadFailed, setWorkers])

  const handleScan = async () => {
    const generation = ++scanGenerationRef.current
    setClusterScanning(true)
    try {
      await refreshWorkerInventory(setWorkers, 'scan_workers_tcp', () => generation === scanGenerationRef.current)
    } catch (error) {
      if (generation === scanGenerationRef.current) {
        console.error('Scan failed:', error)
        addRuntimeWarning(`${labels.workerScanFailed}: ${errorMessage(error)}`)
      }
    } finally {
      if (generation === scanGenerationRef.current) setClusterScanning(false)
    }
  }

  const handleCancelScan = () => {
    scanGenerationRef.current += 1
    setClusterScanning(false)
  }

  const isLocalWorker = (host: string) => localHosts.has(host)

  useEffect(() => {
    const checkLocalHosts = async () => {
      const hosts = new Set(['127.0.0.1', 'localhost', '::1'])
      for (const worker of workers) {
        if (hosts.has(worker.host)) {
          continue
        }
        try {
          const isLocal: boolean = await invoke('is_local_host', { host: worker.host })
          if (isLocal) {
            hosts.add(worker.host)
          }
        } catch {
          // ignore
        }
      }
      setLocalHosts(hosts)
    }

    void checkLocalHosts()
  }, [workers])

  const handleStopWorker = async (worker: WorkerInfo) => {
    try {
      await invoke('stop_worker', { id: worker.id })
      updateWorker(worker.id, { status: 'Offline' })
    } catch (error) {
      console.error('Failed to stop worker:', error)
    }
  }

  const handleLocalLaunch = async () => {
    if (!canLaunchLocal) return
    setLaunching(true)
    setLaunchError('')
    try {
      const result = await invoke<RpcLaunchResult>('start_local_rpc', { engineDir: engineDir || null, port: localPort })
      if (result?.ok) {
        const localHost = '127.0.0.1'
        try {
          await invoke('add_worker', { host: localHost, port: localPort, name: `Local-${localPort}`, origin: 'local' })
        } catch (error) {
          await invoke('stop_local_worker', { port: localPort }).catch(() => {})
          throw error
        }
        await refreshWorkerInventory(setWorkers)
        setShowLocalLaunch(false)
      } else {
        setLaunchError(result?.error || t.clusterPage.launchErrorDefault)
      }
    } catch (error) {
      setLaunchError(errorMessage(error))
    } finally {
      setLaunching(false)
    }
  }

  const handleMdnsToggle = async () => {
    if (mdnsBusy) return
    setMdnsBusy(true)
    setMdnsError('')
    try {
      if (mdnsActive) {
        await invoke('stop_mdns_discovery')
        setMdnsActive(false)
      } else {
        await invoke('start_mdns_discovery')
        setMdnsActive(true)
      }
    } catch (error) {
      const message = errorMessage(error)
      setMdnsError(message)
      addRuntimeWarning(`mDNS discovery failed: ${message}`)
    } finally {
      setMdnsBusy(false)
    }
  }

  const handleSshLaunch = async () => {
    if (launching) return
    if (!validRemotePorts) {
      setLaunchStep(0)
      return
    }
    if (!launchForm.keyPath.trim()) {
      setLaunchError(labels.selectSshKey)
      setLaunchStep(1)
      return
    }
    setLaunching(true)
    setLaunchError('')
    try {
      const result = await invoke<RpcLaunchResult>('ssh_launch_rpc', {
        host: launchForm.host,
        sshUser: launchForm.user,
        sshKeyPath: launchForm.keyPath || null,
        rpcPort: launchForm.port,
        remoteRpcPath: launchForm.rpcPath || null,
        sshPort: launchForm.sshPort,
        remoteOs: launchForm.remoteOs || null,
      })
      if (result?.ok) {
        const tunnelHost = result.host || '127.0.0.1'
        const tunnelPort = result.port
        if (!tunnelPort) {
          throw new Error('SSH tunnel did not return a local port')
        }
        try {
          await invoke('add_worker', { host: tunnelHost, port: tunnelPort, name: launchForm.host, origin: 'ssh' })
        } catch (error) {
          await invoke('stop_ssh_tunnel', { port: tunnelPort }).catch(() => {})
          throw error
        }
        await refreshWorkerInventory(setWorkers)
        setShowLaunchWizard(false)
        setLaunchStep(0)
      } else {
        setLaunchError(result?.error || t.clusterPage.launchErrorDefault)
      }
    } catch (error) {
      setLaunchError(errorMessage(error))
    } finally {
      setLaunching(false)
    }
  }

  const handleTest = async (worker: WorkerInfo) => {
    const { host, port } = worker
    updateWorker(worker.id, { status: 'Testing' })
    try {
      const result = await invoke<WorkerTestResult>('test_worker', { host, port })
      updateWorker(worker.id, { status: result.ok ? 'Online' : 'Offline' })
    } catch {
      updateWorker(worker.id, { status: 'Offline' })
    }
  }

  const handleAdd = async () => {
    if (!canAdd) return
    const host = formData.host.trim()
    setAdding(true)
    setAddError('')
    try {
      await invoke('add_worker', { ...formData, host, origin: 'manual' })
      setShowAddDialog(false)
    } catch (error) {
      setAddError(errorMessage(error))
      return
    } finally {
      setAdding(false)
    }
    try {
      const all = await refreshWorkerInventory(setWorkers)
      const added = all.find(worker => worker.host === host && worker.port === formData.port)
      if (added) await handleTest(added)
    } catch (error) {
      addRuntimeWarning(`${labels.workerLoadFailed}: ${errorMessage(error)}`)
    }
  }

  const handleApprove = async (worker: WorkerInfo) => {
    try {
      await invoke('approve_worker', { id: worker.id })
      await refreshWorkerInventory(setWorkers)
    } catch (error) {
      addRuntimeWarning(`worker approval failed: ${errorMessage(error)}`)
    }
  }

  const handleDelete = async (worker: WorkerInfo) => {
    try {
      if (!await confirmWorkerRemoval(worker, lang, t.clusterPage.confirmDelete)) return
      await invoke('remove_worker', { id: worker.id })
      removeWorker(worker.id)
    } catch {
      addRuntimeWarning(worker.host + ' · ' + removalCopy(lang).workerError)
      return
    }
    await refreshWorkerInventory(setWorkers).catch(() => addRuntimeWarning(labels.workerLoadFailed))
  }

  const handleCopyCmd = async () => {
    try {
      const command: string = await invoke('generate_rpc_launch_cmd', { port: 50052 })
      await navigator.clipboard.writeText(command)
      setCopiedId('cmd')
      setTimeout(() => setCopiedId(null), 2000)
    } catch (error) {
      console.error('Copy failed:', error)
    }
  }

  const toggleExpand = (id: string) => {
    const next = new Set(expanded)
    if (next.has(id)) {
      next.delete(id)
    } else {
      next.add(id)
    }
    setExpanded(next)
  }

  const statusTone = (status: string) => {
    switch (status) {
      case 'Online':
        return 'bg-emerald-400'
      case 'Offline':
        return 'bg-red-400'
      case 'Testing':
        return 'bg-amber-400'
      default:
        return 'bg-ui-control'
    }
  }

  const statusText = (status: string) => {
    switch (status) {
      case 'Online':
        return t.clusterPage.online
      case 'Offline':
        return t.clusterPage.offline
      case 'Testing':
        return t.clusterPage.testing
      default:
        return t.clusterPage.unknown
    }
  }

  const totalVRAM = workers.reduce((sum, worker) => sum + worker.devices.reduce((deviceSum, device) => deviceSum + device.vram_mb, 0), 0)
  const onlineWorkers = workers.filter(worker => worker.status === 'Online').length
  const localWorkers = workers.filter(worker => isLocalWorker(worker.host)).length
  const totalDevices = workers.reduce((sum, worker) => sum + worker.devices.length, 0)
  const workersSorted = useMemo(
    () => [...workers].sort((left, right) => left.name.localeCompare(right.name)),
    [workers],
  )
  return (
    <div className="workbench-page" data-testid="cluster-page">
      <div className="workbench-toolbar">
        <div className="workbench-intro">
          <strong>{workers.length + ' ' + labels.workers}</strong>
          <p>{labels.subtitle}</p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <div className="grid min-w-0 grid-cols-2 gap-2 rounded-lg border border-ui-line bg-ui-inset p-1.5">
            {clusterScanning ? (
              <Button
                onClick={handleCancelScan}
                variant="danger"
                className="min-w-0 whitespace-nowrap"
                icon={<Square className="h-4 w-4" />}
              >
                {t.clusterPage.stopScan}
              </Button>
            ) : (
              <Button
                onClick={handleScan}
                variant="success"
                data-guide="cluster-scan"
                className="min-w-0 whitespace-nowrap"
                icon={<RefreshCw className="h-4 w-4" />}
              >
                {t.clusterPage.scanLan}
              </Button>
            )}

            <Button
              disabled={adding}
              onClick={() => { setAddError(''); setShowAddDialog(true) }}
              className="min-w-0 whitespace-nowrap"
              icon={<Plus className="h-4 w-4" />}
            >
              {t.clusterPage.addWorker}
            </Button>
          </div>

          <div className="grid min-w-0 grid-cols-2 gap-2 rounded-lg border border-ui-line bg-ui-inset p-1.5">
            <Button
              disabled={launching}
              onClick={() => {
                if (!validPort(localPort)) setLocalPort(50052)
                setLaunchError('')
                setShowLocalLaunch(true)
              }}
              variant="cyan"
              className="min-w-0 whitespace-nowrap"
              icon={<Play className="h-4 w-4" />}
            >
              {t.clusterPage.localLaunch}
            </Button>

            <Button
              disabled={launching}
              onClick={() => {
                setLaunchForm(current => ({
                  ...current,
                  port: validPort(current.port) ? current.port : 50052,
                  sshPort: validPort(current.sshPort) ? current.sshPort : 22,
                }))
                setLaunchError('')
                setLaunchStep(0)
                setShowLaunchWizard(true)
              }}
              variant="violet"
              className="min-w-0 whitespace-nowrap"
              icon={<Zap className="h-4 w-4" />}
            >
              {t.clusterPage.oneClickLaunch}
            </Button>
          </div>

          <div className="grid grid-cols-2 gap-2 rounded-lg border border-ui-line bg-ui-inset p-1.5">
            <Button
              onClick={handleCopyCmd}
              size="icon"
              title={t.clusterPage.copyLaunchCmd}
              aria-label={t.clusterPage.copyLaunchCmd}
            >
              {copiedId === 'cmd' ? <Check className="h-4 w-4" /> : <Copy className="h-4 w-4" />}
            </Button>

            <Button
              onClick={handleMdnsToggle}
              disabled={mdnsBusy}
              variant={mdnsActive ? 'primary' : 'secondary'}
              size="icon"
              title={t.clusterPage.discoverMode}
              aria-label={t.clusterPage.discoverMode}
            >
              <Radio className="h-4 w-4" />
            </Button>
          </div>
        </div>
      </div>

      <div className="workbench-totals">
        {[
          { label: t.clusterPage.online, value: onlineWorkers, tone: 'text-ui-positive' },
          { label: t.clusterPage.localWorker, value: localWorkers, tone: 'text-cyan-700 dark:text-cyan-300' },
          { label: t.clusterPage.deviceType, value: totalDevices, tone: 'text-violet-700 dark:text-violet-300' },
          { label: t.clusterPage.totalVRAM, value: `${(totalVRAM / 1024).toFixed(1)} GB`, tone: 'text-ui-warn' },
        ].map(card => (
          <MetricCard key={card.label} label={card.label} value={card.value} tone={card.tone} />
        ))}
      </div>

      <div className="grid gap-4 min-[1320px]:grid-cols-[minmax(0,1fr)_285px]">
        <Surface as="section" className="min-w-0 overflow-hidden">
          <div className="border-b border-ui-line bg-ui-inset px-5 py-4">
            <SectionHeader title={t.clusterPage.workerList} description={labels.workerListDesc} />
          </div>

          {workers.length === 0 && !clusterScanning ? (
            <div className="flex min-h-[420px] flex-col items-center justify-center p-10 text-center">
              <Server className="mb-4 h-12 w-12 text-ui-body" />
              <p className="text-base text-ui-body">{t.clusterPage.noWorkers}</p>
            </div>
          ) : (
            <div className="divide-y divide-ui-line bg-ui-inset">
              {workersSorted.map(worker => (
                <Fragment key={worker.id}>
                  <div className="console-list-row px-5 py-4" data-selected={expanded.has(worker.id)}>
                    <div className="grid gap-4 xl:grid-cols-[minmax(0,1fr)_auto] xl:items-center">
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-2">
                          <div className="flex min-w-0 max-w-full items-center gap-2">
                            <span className={`h-2.5 w-2.5 shrink-0 rounded-full ${statusTone(worker.status)}`} title={statusText(worker.status)} />
                            <p className="min-w-0 truncate text-sm font-medium text-ui-ink" title={worker.name}>{worker.name}</p>
                          </div>
                          <span className="min-w-0 break-all text-xs text-ui-muted">{worker.host}:{worker.port}</span>
                          {worker.auto_discovered && (
                            <Badge tone="slate" className="px-2 py-0.5 text-[11px]">{labels.auto}</Badge>
                          )}
                          {isLocalWorker(worker.host) && (
                            <Badge tone="emerald" className="px-2 py-0.5 text-[11px]">
                              {t.clusterPage.localWorker}
                            </Badge>
                          )}
                        </div>
                        <div className="mt-2 flex flex-wrap items-center gap-4 text-xs text-ui-muted">
                          <span>{statusText(worker.status)}</span>
                          <span>{worker.devices.length} {labels.devices}</span>
                          <span>{(worker.devices.reduce((sum, device) => sum + device.vram_mb, 0) / 1024).toFixed(1)} GB VRAM</span>
                        </div>
                      </div>

                      <div data-worker-actions className="flex min-w-0 flex-wrap items-center justify-end gap-2">
                        {worker.auto_discovered && (
                          <Button
                            onClick={() => void handleApprove(worker)}
                            variant="violet"
                            size="sm"
                            className="w-[108px] shrink-0 whitespace-nowrap"
                          >
                            {t.clusterPage.approveWorker}
                          </Button>
                        )}
                        <Button
                          onClick={() => void handleTest(worker)}
                          variant="primary"
                          size="sm"
                          className="w-[108px] shrink-0 whitespace-nowrap"
                        >
                          {t.clusterPage.testConnection}
                        </Button>
                        <Button
                          onClick={() => toggleExpand(worker.id)}
                          aria-expanded={expanded.has(worker.id)}
                          aria-controls={expanded.has(worker.id) ? `worker-devices-${worker.id}` : undefined}
                          size="sm"
                          className="w-[108px] shrink-0 whitespace-nowrap"
                        >
                          {expanded.has(worker.id) ? labels.hideDetails : labels.showDetails}
                        </Button>
                        <div className="flex w-[88px] shrink-0 items-center justify-end gap-2">
                          {worker.origin === 'local' || worker.origin === 'ssh' ? (
                            <Button
                              onClick={() => void handleStopWorker(worker)}
                              variant="danger"
                              size="icon"
                              className="h-8 w-8"
                              title={t.clusterPage.stopLocalWorker}
                              aria-label={t.clusterPage.stopLocalWorker}
                            >
                              <StopCircle className="h-3.5 w-3.5" />
                            </Button>
                          ) : (
                            <span className="h-8 w-8" aria-hidden="true" />
                          )}
                          <Button
                            onClick={() => void handleDelete(worker)}
                            variant="danger"
                            size="icon"
                            className="h-8 w-8"
                            title={t.clusterPage.deleteWorker}
                            aria-label={t.clusterPage.deleteWorker}
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                          </Button>
                        </div>
                      </div>
                    </div>
                  </div>

                  {expanded.has(worker.id) && (
                    <div id={`worker-devices-${worker.id}`} className="bg-ui-inset px-5 py-4">
                      {worker.devices.length === 0 ? (
                        <span className="text-sm text-ui-muted">{t.clusterPage.noDevices}</span>
                      ) : (
                        <div className="space-y-3">
                          {worker.devices.map((device, index) => {
                            const usedPct = device.vram_mb > 0 ? ((device.vram_mb - device.free_mb) / device.vram_mb) * 100 : 0
                            return (
                              <div key={index} className="rounded-lg border border-ui-line bg-ui-surface p-4">
                                <div className="mb-2 flex items-center justify-between gap-4">
                                  <div>
                                    <p className="text-sm font-medium text-ui-ink">{device.name}</p>
                                    <p className="mt-1 text-xs text-ui-muted">{device.device_type}</p>
                                  </div>
                                  <div className="text-right text-xs text-ui-muted">
                                    {((device.vram_mb - device.free_mb) / 1024).toFixed(1)} / {(device.vram_mb / 1024).toFixed(1)} GB
                                  </div>
                                </div>
                                <div className="h-2 rounded-full bg-ui-inset">
                                  <div className="h-2 rounded-full bg-blue-500" style={{ width: `${usedPct.toFixed(0)}%` }} />
                                </div>
                              </div>
                            )
                          })}
                        </div>
                      )}
                    </div>
                  )}
                </Fragment>
              ))}
            </div>
          )}
        </Surface>

        <Surface as="aside" className="h-fit min-w-0 p-5">
          <div className="mb-5">
            <SectionHeader title={labels.clusterNotes} description={labels.clusterNotesDesc} />
          </div>

          <div className="space-y-4">
            <InsetSurface className="p-4">
              <div className="flex items-center justify-between gap-3">
                <span className="text-sm text-ui-muted">{t.clusterPage.discoverMode}</span>
                <Badge tone={mdnsActive ? 'blue' : 'slate'}>
                  {mdnsActive ? t.clusterPage.online : t.clusterPage.offline}
                </Badge>
              </div>
              {mdnsError ? <p className="mt-2 text-xs text-ui-danger">{mdnsError}</p> : null}
            </InsetSurface>

            <InsetSurface className="p-4">
              <p className="text-sm font-medium text-ui-ink">{t.clusterPage.clusterThroughput}</p>
              <div className="mt-3 space-y-3">
                {workers.length === 0 ? (
                  <div className="text-sm text-ui-muted">{t.clusterPage.noWorkers}</div>
                ) : (
                  workersSorted.slice(0, 5).map(worker => (
                    <div key={worker.id} className="flex items-center justify-between gap-3">
                      <div className="min-w-0">
                        <p title={worker.name} className="truncate text-sm text-ui-body">{worker.name}</p>
                        <InstanceEndpoint host={worker.host} port={worker.port} className="mt-1 text-ui-muted" />
                      </div>
                      <span className={`shrink-0 whitespace-nowrap rounded-full px-2 py-1 text-[11px] ${worker.status === 'Online' ? 'bg-emerald-500/10 text-ui-positive' : worker.status === 'Testing' ? 'bg-amber-500/10 text-ui-warn' : 'bg-ui-inset text-ui-muted'}`}>
                        {statusText(worker.status)}
                      </span>
                    </div>
                  ))
                )}
              </div>
            </InsetSurface>

            <div className="rounded-lg border border-amber-200 bg-amber-50 p-4 text-sm leading-6 text-amber-800 dark:border-amber-500/20 dark:bg-amber-500/10 dark:text-amber-200">
              {t.clusterPage.sshWarning}
            </div>
          </div>
        </Surface>
      </div>

      {showAddDialog && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-ui-scrim p-4"
          onMouseDown={event => { if (event.target === event.currentTarget) setShowAddDialog(false) }}
        >
          <div ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="add-worker-dialog-title" tabIndex={-1} className="w-full max-w-md rounded-lg border border-ui-line bg-ui-surface shadow-[0_30px_80px_rgba(2,6,23,0.7)]">
            <div className="flex items-center justify-between border-b border-ui-line px-6 py-4">
              <h3 id="add-worker-dialog-title" className="font-semibold text-ui-ink">{t.clusterPage.addWorker}</h3>
              <Button onClick={() => setShowAddDialog(false)} variant="subtle" size="icon" aria-label={t.common.cancel}><X className="h-4 w-4" /></Button>
            </div>
            <fieldset disabled={adding} className="space-y-3 p-6" onChange={() => setAddError('')}>
              <div>
                <label htmlFor="worker-host" className="mb-1 block text-xs font-medium text-ui-muted">{labels.host}</label>
                <TextInput id="worker-host" type="text" required value={formData.host} onChange={event => setFormData({ ...formData, host: event.target.value })} placeholder="192.168.x.x" className="h-10" />
              </div>
              <WorkerPort id="worker-port" label={labels.port} value={formData.port}
                onChange={port => setFormData({ ...formData, port })} />
              <div>
                <label className="mb-1 block text-xs font-medium text-ui-muted">{t.clusterPage.editWorker}</label>
                <TextInput type="text" value={formData.name} onChange={event => setFormData({ ...formData, name: event.target.value })} placeholder={formData.host || 'Worker'} className="h-10" />
              </div>
              {addError && <p role="alert" className="break-words text-sm text-ui-danger">{addError}</p>}
            </fieldset>
            <div className="flex justify-end gap-2 border-t border-ui-line px-6 py-4">
              <Button onClick={() => setShowAddDialog(false)} variant="subtle">{t.common.cancel}</Button>
              <Button disabled={!canAdd} onClick={() => void handleAdd()} variant="primary">{t.common.save}</Button>
            </div>
          </div>
        </div>
      )}

      {showLaunchWizard && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-ui-scrim p-4"
          onMouseDown={event => { if (event.target === event.currentTarget) { setShowLaunchWizard(false); setLaunchStep(0) } }}
        >
          <div ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="launch-worker-dialog-title" tabIndex={-1} className="w-full max-w-lg rounded-lg border border-ui-line bg-ui-surface shadow-[0_30px_80px_rgba(2,6,23,0.7)]">
            <div className="flex items-center justify-between border-b border-ui-line px-6 py-4">
              <h3 id="launch-worker-dialog-title" className="font-semibold text-ui-ink">{t.clusterPage.launchWizard}</h3>
              <Button onClick={() => { setShowLaunchWizard(false); setLaunchStep(0) }} variant="subtle" size="icon" aria-label={t.common.cancel}><X className="h-4 w-4" /></Button>
            </div>
            <fieldset disabled={launching} onChange={() => setLaunchError('')} className="min-w-0 space-y-4 p-6">
              {launchStep === 0 && (
                <>
                  <div className="rounded-lg border border-amber-200 bg-amber-50 p-3 text-xs text-amber-800 dark:border-amber-500/20 dark:bg-amber-500/10 dark:text-amber-200">{t.clusterPage.sshWarning}</div>
                  <div>
                    <label className="mb-1 block text-xs font-medium text-ui-muted">{labels.workerHost}</label>
                    <TextInput type="text" value={launchForm.host} onChange={event => setLaunchForm({ ...launchForm, host: event.target.value })} placeholder="192.168.x.x" className="h-10" />
                  </div>
                  <WorkerPort id="remote-rpc-port" label={t.clusterPage.rpcPort} value={launchForm.port}
                    onChange={port => setLaunchForm({ ...launchForm, port })} />
                  <WorkerPort id="ssh-port" label={t.clusterPage.sshPort} value={launchForm.sshPort}
                    onChange={sshPort => setLaunchForm({ ...launchForm, sshPort })} />
                  <div>
                    <label className="mb-1 block text-xs font-medium text-ui-muted">{t.clusterPage.remoteOS}</label>
                    <SelectInput value={launchForm.remoteOs} onChange={event => setLaunchForm({ ...launchForm, remoteOs: event.target.value })} className="h-10 w-full">
                      <option value="auto">{t.clusterPage.autoDetect}</option>
                      <option value="linux">Linux</option>
                      <option value="macos">macOS</option>
                      <option value="windows">Windows</option>
                    </SelectInput>
                  </div>
                  <div>
                    <label className="mb-1 block text-xs font-medium text-ui-muted">{t.clusterPage.remoteRpcPath}</label>
                    <TextInput type="text" value={formatPathForDisplay(launchForm.rpcPath)} onChange={event => setLaunchForm({ ...launchForm, rpcPath: event.target.value })} placeholder={t.clusterPage.rpcPathPlaceholder} className="h-10" />
                  </div>
                </>
              )}

              {launchStep === 1 && (
                <>
                  <div>
                    <label className="mb-1 block text-xs font-medium text-ui-muted">{t.clusterPage.sshUser}</label>
                    <TextInput type="text" value={launchForm.user} onChange={event => setLaunchForm({ ...launchForm, user: event.target.value })} placeholder="root" className="h-10" />
                  </div>
                  <div>
                    <label className="mb-1 block text-xs font-medium text-ui-muted">{t.clusterPage.sshKeyPath}</label>
                    <TextInput type="text" value={formatPathForDisplay(launchForm.keyPath)} onChange={event => setLaunchForm({ ...launchForm, keyPath: event.target.value })} placeholder="~/.ssh/id_rsa" className="h-10" />
                  </div>
                  <div className="text-xs text-ui-muted">
                    {labels.sshKeyNotice}
                  </div>
                </>
              )}

              {launchStep === 2 && (
                <div className="space-y-3 text-sm">
                  <div className="flex justify-between gap-3"><span className="shrink-0 text-ui-muted">Worker</span><span className="min-w-0 break-all text-right text-ui-body">{launchForm.host}:{launchForm.port}</span></div>
                  <div className="flex justify-between gap-3"><span className="shrink-0 text-ui-muted">SSH</span><span className="min-w-0 break-all text-right text-ui-body">{launchForm.user}@{launchForm.host}:{launchForm.sshPort}</span></div>
                  <div className="break-all rounded-lg border border-blue-200 bg-blue-50 p-3 text-xs text-blue-800 dark:border-blue-500/20 dark:bg-blue-500/10 dark:text-blue-200">
                    {t.clusterPage.cmdPreview}: {(launchForm.rpcPath || 'rpc-server')} --host 127.0.0.1 --port {launchForm.port}
                  </div>
                </div>
              )}
              {launchError && <p role="alert" className="whitespace-pre-wrap break-words text-xs text-ui-danger">{launchError}</p>}
            </fieldset>
            <div className="flex justify-between border-t border-ui-line px-6 py-4">
              <div>
                {launchStep > 0 && (
                  <Button disabled={launching} onClick={() => { setLaunchError(''); setLaunchStep(step => step - 1) }} variant="subtle">{t.clusterPage.prevStep}</Button>
                )}
              </div>
              <div className="flex gap-2">
                <Button onClick={() => { setShowLaunchWizard(false); setLaunchStep(0) }} variant="subtle">{t.common.cancel}</Button>
                {launchStep < 2 ? (
                  <Button disabled={!validRemotePorts} onClick={() => { setLaunchError(''); setLaunchStep(step => step + 1) }} variant="primary">{t.clusterPage.nextStep}</Button>
                ) : (
                  <Button onClick={() => void handleSshLaunch()} disabled={launching || !validRemotePorts} variant="violet">
                    {launching ? t.clusterPage.launching : t.clusterPage.launchWorker}
                  </Button>
                )}
              </div>
            </div>
          </div>
        </div>
      )}

      {showLocalLaunch && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-ui-scrim p-4"
          onMouseDown={event => { if (event.target === event.currentTarget) setShowLocalLaunch(false) }}
        >
          <div ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="local-worker-dialog-title" tabIndex={-1} className="w-full max-w-sm rounded-lg border border-ui-line bg-ui-surface shadow-[0_30px_80px_rgba(2,6,23,0.7)]">
            <div className="flex items-center justify-between border-b border-ui-line px-6 py-4">
              <h3 id="local-worker-dialog-title" className="font-semibold text-ui-ink">{t.clusterPage.localLaunchTitle}</h3>
              <Button onClick={() => setShowLocalLaunch(false)} variant="subtle" size="icon" aria-label={t.common.cancel}><X className="h-4 w-4" /></Button>
            </div>
            <fieldset disabled={launching} onChange={() => setLaunchError('')} className="min-w-0 space-y-3 p-6">
              <WorkerPort id="local-rpc-port" label={t.clusterPage.rpcPort} value={localPort} onChange={setLocalPort} />
              <div>
                <label className="mb-1 block text-xs font-medium text-ui-muted">{t.clusterPage.engineDir}</label>
                <div className="mb-2 flex items-center gap-3">
                  <label className={`flex items-center gap-2 text-xs ${localMode === 'engine' ? 'text-ui-info' : 'text-ui-muted'}`}>
                    <input type="radio" name="localMode" checked={localMode === 'engine'} onChange={() => setLocalMode('engine')} className="h-3 w-3" />
                    {t.clusterPage.engineMode}
                  </label>
                  <label className={`flex items-center gap-2 text-xs ${localMode === 'custom' ? 'text-ui-info' : 'text-ui-muted'}`}>
                    <input type="radio" name="localMode" checked={localMode === 'custom'} onChange={() => setLocalMode('custom')} className="h-3 w-3" />
                    {t.clusterPage.customMode}
                  </label>
                </div>
                {localMode === 'engine' ? (
                  <SelectInput value={selectedEngine?.id ?? ''} onChange={event => setLocalEngineId(event.target.value)} className="h-10 w-full">
                    {engines.map(engine => (
                      <option key={engine.id} value={engine.id}>
                        {engine.name}{defaultEngineId && pathsEqual(engine.id, defaultEngineId) ? t.clusterPage.defaultEngineLabel : ''}
                      </option>
                    ))}
                  </SelectInput>
                ) : (
                  <div className="flex gap-2">
                    <TextInput type="text" value={formatPathForDisplay(customEngineDir)} onChange={event => setCustomEngineDir(event.target.value)} placeholder={t.clusterPage.engineDirPlaceholder} className="h-10 flex-1" />
                    <Button
                      onClick={async () => {
                        try {
                          const selected = await invoke<string | null>('pick_authorized_directory', { purpose: 'engine' })
                          if (selected) {
                            setCustomEngineDir(selected)
                          }
                        } catch {
                          // ignore
                        }
                      }}
                      variant="primary"
                      size="sm"
                      title={t.clusterPage.selectEngineDir}
                    >
                      {t.common.browse}
                    </Button>
                  </div>
                )}
              </div>
              {launchError && <p role="alert" className="break-words text-xs text-ui-danger">{launchError}</p>}
            </fieldset>
            <div className="flex justify-end gap-2 border-t border-ui-line px-6 py-4">
              <Button onClick={() => setShowLocalLaunch(false)} variant="subtle">{t.common.cancel}</Button>
              <Button onClick={() => void handleLocalLaunch()} disabled={!canLaunchLocal} variant="cyan">
                {launching ? t.clusterPage.launching : t.instance.start}
              </Button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
