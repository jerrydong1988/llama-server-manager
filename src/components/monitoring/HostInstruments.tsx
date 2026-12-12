import { ChevronRight, Cpu, MemoryStick, Thermometer, Zap } from 'lucide-react'
import type { MonitorCopy } from '../../i18n/monitorWorkspace'
import { fraction, numberText, type HostReadings, type Reading } from './readingModel'
import { formatTime } from './monitoringFormat'

function Meter({ value, label }: { value: number | null; label: string }) {
  return value == null ? <div className="meter-missing" /> :
    <progress max={100} value={value} aria-label={label} />
}

export function HostInstruments({ host, copy, name, ts, selected, onSelect }: {
  host: HostReadings
  copy: MonitorCopy
  name?: string | null
  ts?: number
  selected?: Reading['id']
  onSelect: (id: Reading['id']) => void
}) {
  const { current, gpu, memory, temperature, power } = host
  const ram = fraction(current?.system_memory_used_mb, current?.system_memory_total_mb)
  const vram = fraction(current?.vram_used_mb, current?.vram_total_mb)
  const memoryUnit = memory.value == null ? '' : memory.detail
  return (
    <section className="host-instruments console-surface" aria-label={copy.host}>
      <header>
        <div><Cpu size={17} /><h3>{copy.host}</h3></div>
        <time title={copy.hostSample}>{formatTime(ts)}</time>
      </header>
      <div className="host-name" title={name ?? undefined}>{name || copy.missing}</div>
      <div className="host-capacity">
        <button type="button" data-reading="gpu" className="host-meter"
          onClick={() => onSelect('gpu')} aria-pressed={selected === 'gpu'} title={copy.selected}>
          <span className="monitor-pair"><span>{gpu.label}</span>
            <strong>{numberText(gpu.value, 0)}{gpu.value != null && '%'}</strong>
          </span>
          <Meter value={gpu.value} label={gpu.label} />
        </button>
        <button type="button" data-reading="memory" className="monitor-tile host-meter"
          onClick={() => onSelect('memory')} aria-pressed={selected === 'memory'} title={copy.selected}>
          <span className="monitor-pair"><span>{memory.label}</span>
            <strong>{numberText(memory.value)} <small>{memoryUnit}</small></strong>
          </span>
          <Meter value={vram} label={memory.label} />
        </button>
      </div>
      <div className="host-sensors">
        {[temperature, power].map(r => <button key={r.id} type="button" className="monitor-tile host-sensor"
          data-reading={r.id} aria-pressed={selected === r.id} title={r.detail + ' · ' + copy.selected}
          onClick={() => onSelect(r.id)}>
          <span>{r.id === 'temperature' ? <Thermometer size={15} /> : <Zap size={15} />}{r.label}<ChevronRight size={13} /></span>
          {r.value == null ? <span className="sensor-empty">— {current ? copy.missing : copy.waiting}</span> :
            <strong>{numberText(r.value, r.digits)}<small>{r.unit}</small></strong>}
        </button>)}
      </div>
      <div className="host-system">
        <span><Cpu size={14} />CPU <b>{numberText(current?.system_cpu_percent, 0)}{current?.system_cpu_percent != null && '%'}</b></span>
        <span title={current?.system_memory_used_mb != null && current.system_memory_total_mb ?
          numberText(current.system_memory_used_mb / 1024) + ' / ' + numberText(current.system_memory_total_mb / 1024) + ' GB' : undefined}>
          <MemoryStick size={15} />{copy.ram} <b>{numberText(ram, 0)}{ram != null && '%'}</b>
        </span>
      </div>
    </section>
  )
}

// An open scale leaves the centre available for the exact reading at a distance.
function Dial({ label, value, detail }: { label: string; value: number | null; detail?: string }) {
  return <div className="host-dial">
    <svg viewBox="0 0 160 100" aria-hidden="true">
      <path d="M 12,82 A 68,68 0 0,1 148,82" className="dial-track" />
      {value != null && value > 0 && <path d="M 12,82 A 68,68 0 0,1 148,82" pathLength="100"
        strokeDasharray={Math.max(0, Math.min(100, value)) + ' 100'} />}
      {Array.from({ length: 21 }, (_, i) => <line key={i} x1="80" x2="80" y1="3" y2={i % 5 ? 6 : 8}
        transform={'rotate(' + (i * 9 - 90) + ' 80 82)'} />)}
    </svg>
    <strong>{numberText(value, 0)}{value != null && <small>%</small>}</strong>
    <span>{label}</span>
    {detail && <small>{detail}</small>}
  </div>
}

export function WallInstruments({ host, name, copy }: { host: HostReadings; name?: string | null; copy: MonitorCopy }) {
  const { current, memory, gpu, temperature, power } = host
  const ram = fraction(current?.system_memory_used_mb, current?.system_memory_total_mb)
  return <section className="wall-host console-surface">
    <header><Cpu size={19} /><h2>{copy.host}</h2><span title={name || undefined}>{name || copy.missing}</span></header>
    <div className="wall-dials">
      <Dial label={gpu.label} value={gpu.value} />
      <Dial label={memory.label} value={fraction(current?.vram_used_mb, current?.vram_total_mb)}
        detail={memory.value != null ? numberText(memory.value) + ' ' + memory.detail : undefined} />
    </div>
    <div className="wall-thermal">
      {[temperature, power].map(r => <div key={r.id} data-wall-sensor={r.id} title={r.detail}>
        <span>{r.id === 'temperature' ? <Thermometer size={17} /> : <Zap size={17} />}{r.label}</span>
        <strong>{numberText(r.value, r.digits)}<small>{r.value == null ? current ? copy.missing : copy.waiting : r.unit}</small></strong>
      </div>)}
    </div>
    <div className="wall-host-bars">
      <div><span>{copy.cpu}</span><Meter label={copy.cpu} value={current?.system_cpu_percent ?? null} />
        <strong>{numberText(current?.system_cpu_percent, 0)}{current?.system_cpu_percent != null && '%'}</strong></div>
      <div><span>{copy.ram}</span><Meter label={copy.ram} value={ram} />
        <strong>{numberText(ram, 0)}{ram != null && '%'}</strong></div>
    </div>
  </section>
}
