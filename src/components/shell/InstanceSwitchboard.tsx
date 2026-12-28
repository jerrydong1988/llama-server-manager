import { useEffect, useRef } from 'react'
import { Activity, ScrollText, SlidersHorizontal } from 'lucide-react'
import { useI18n } from '../../i18n'
import { getWorkspaceCopy } from '../../i18n/navigation'
import { getMonitorWorkspaceCopy } from '../../i18n/monitorWorkspace'
import { useAppStore, type Instance } from '../../store'
import { dashboardRate } from '../Dashboard/DashboardInspector'
import { updateInstanceListView } from '../InstanceManager/useInstanceSelection'
import { MiniSparkline } from '../monitoring/MonitoringPrimitives'
import { useMonitoringClock } from '../monitoring/InferencePanels'
import { liveFor, useLiveRates } from '../monitoring/liveRates'
import { currentInferenceRate } from '../monitoring/inferenceThroughput'
import { measuredFrame } from '../monitoring/readingModel'
import { IconButton } from '../ui'
import './switchboard.css'

export function selectConfigInstance(id: string) {
  updateInstanceListView({ selectedId: id })
  useAppStore.getState().setActiveConfigInstanceId(id)
}

type View = 'config' | 'perf' | 'logs'

export function InstanceShortcuts({ id, view, disabled }: { id: string; view: View; disabled?: boolean }) {
  const { t } = useI18n()
  const navigate = useAppStore(s => s.setActiveTab)
  const monitor = useAppStore(s => s.setMonitoringInstanceId)
  const exists = useAppStore(s => s.instances.some(i => i.id === id))
  if (!exists) return null
  return <div className="instance-shortcuts" data-instance-shortcuts={view}>
    {view !== 'config' && <IconButton disabled={disabled} icon={<SlidersHorizontal size={16} />} label={t.nav.config}
      onClick={() => { selectConfigInstance(id); navigate('config') }} />}
    {view !== 'perf' && <IconButton disabled={disabled} icon={<Activity size={16} />} label={t.nav.perf}
      onClick={() => { monitor(id); navigate('perf') }} />}
    {view !== 'logs' && <IconButton disabled={disabled} icon={<ScrollText size={16} />} label={t.nav.logs}
      onClick={() => navigate('logs', { logsFor: id })} />}
  </div>
}

function InstanceCard({ instance, selected, now, choose }: {
  instance: Instance
  selected: boolean
  now: number
  choose: (id: string) => void
}) {
  const { t, lang } = useI18n()
  const frame = useAppStore(s => s.monitoringCurrentByInstance[instance.id])
  const frames = useAppStore(s => s.monitoringFramesByInstance[instance.id])
  const phase = useAppStore(s => s.instanceLifecycle[instance.id])
  const active = instance.status === 'running'
  const status = phase === 'starting' ? t.instance.starting : phase === 'stopping' ? t.instance.stopping
    : active ? t.instance.running : instance.status === 'error' ? t.instance.error : t.instance.stopped
  const live = liveFor(useLiveRates(), instance, frame, now)
  const rate = dashboardRate(instance, frame, now, getMonitorWorkspaceCopy(lang).items, live)
  const values = !active || !frame ? [] : (frames ?? []).slice(-36).filter(sample =>
    sample.sessionId === frame.sessionId && sample.workload === frame.workload
    && sample.ts >= Math.max(now - 60_000, instance.startTime ?? 0) && sample.ts <= now
  ).map(sample => {
    if (!measuredFrame(sample, sample.ts)) return null
    if (sample.workload !== 'inference') return sample.itemsPerSecond ?? null
    const point = currentInferenceRate(sample, 'decode', sample.ts)
    return point.state === 'partial' ? null : point.value
  })
  const engine = instance.config.engine_kind
  return <button type="button" className="service-pick" data-service-id={instance.id} aria-pressed={selected}
    title={instance.name} onClick={() => choose(instance.id)}>
    <span className="service-name"><b>{instance.name}</b><code>:{instance.config.port}</code></span>
    <span className="service-state">
      <span className="console-status" data-state={phase ?? instance.status}>{status}</span>
      <strong>{rate}</strong>
    </span>
    <span className="service-engine">
      <span>{engine === 'gufo' ? 'Gufo' : engine === 'fastflowlm' ? 'FastFlowLM' : engine === 'qwenox' ? 'Qwenox' : 'llama.cpp'}</span>
      {values.length > 0 && <MiniSparkline values={values} tone="cyan" />}
    </span>
  </button>
}

export function InstanceSwitchboard({ id, choose }: {
  id: string; choose: (id: string) => void
}) {
  const instances = useAppStore(s => s.instances)
  const { lang } = useI18n()
  const now = useMonitoringClock()
  const track = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const list = track.current
    const selected = list?.querySelector<HTMLElement>('[aria-pressed=true]')
    if (!list || !selected) return
    // Only move this list. Scrolling the entire workspace would shift the editor.
    const parent = list.getBoundingClientRect()
    const target = selected.getBoundingClientRect()
    if (target.left < parent.left) list.scrollLeft += target.left - parent.left
    if (target.right > parent.right) list.scrollLeft += target.right - parent.right
    if (target.top < parent.top) list.scrollTop += target.top - parent.top
    if (target.bottom > parent.bottom) list.scrollTop += target.bottom - parent.bottom
  }, [id, instances.length])
  if (!instances.length) return null
  return <div className="service-switchboard" data-layout="perf" role="group" aria-label={getWorkspaceCopy(lang).switcher}>
    <div className="service-track" ref={track}>
      {instances.map(instance => <InstanceCard key={instance.id} instance={instance} selected={instance.id === id}
        now={now} choose={choose} />)}
    </div>
  </div>
}
