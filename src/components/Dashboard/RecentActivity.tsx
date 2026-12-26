import { ChevronRight } from 'lucide-react'
import { useI18n } from '../../i18n'
import { getWorkspaceCopy } from '../../i18n/navigation'
import { useAppStore } from '../../store'
import { formatTime } from '../monitoring/monitoringFormat'
import { Surface } from '../ui'

// Keep log bodies in the log viewer. The overview only needs occurrence,
// service and severity, never prompt text or command-line arguments.
export function RecentActivity() {
  const { lang, t } = useI18n()
  const copy = getWorkspaceCopy(lang)
  const logs = useAppStore(s => s.recentLogs)
  const instances = useAppStore(s => s.instances)
  const navigate = useAppStore(s => s.setActiveTab)
  const names = new Map(instances.map(item => [item.id, item.name]))
  const recent = logs.filter(entry => names.has(entry.instanceId))
    .sort((a, b) => b.timestamp - a.timestamp).slice(0, 4)
  return <Surface as="section" className="dashboard-activity">
    <header>
      <h2>{copy.activity}</h2>
      <button type="button" onClick={() => navigate('logs')}>{t.nav.logs}<ChevronRight size={14} /></button>
    </header>
    {recent.length ? recent.map((entry, index) =>
      <button type="button" key={entry.instanceId + '-' + entry.timestamp + '-' + index}
        onClick={() => navigate('logs', { logsFor: entry.instanceId })}>
        <time>{formatTime(entry.timestamp)}</time>
        <strong className="truncate">{names.get(entry.instanceId)}</strong>
        <span data-level={entry.level}>{entry.level === 'error' ? copy.logError : entry.level === 'warning' ? copy.logWarn : copy.logEvent}</span>
      </button>) : <p>{copy.empty}</p>}
  </Surface>
}
