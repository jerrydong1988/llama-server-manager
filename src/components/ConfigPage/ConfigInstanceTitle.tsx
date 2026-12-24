import { ChevronDown } from 'lucide-react'
import { useAppStore, type Instance } from '../../store'
import { useI18n } from '../../i18n'
import { useGuideTourStore } from '../guide/guideTourStore'
import { updateInstanceListView } from '../InstanceManager/useInstanceSelection'

export function ConfigInstanceTitle({ instance, disabled, title }: {
  instance: Instance
  disabled: boolean
  title?: string
}) {
  const { t } = useI18n()
  const instances = useAppStore(state => state.instances)
  const setTarget = useAppStore(state => state.setActiveConfigInstanceId)
  const guided = useGuideTourStore(state => state.session?.mode === 'setup')
  return <div className="config-instance-title">
    <h2 className="console-title truncate" title={instance.name} aria-label={title}>{instance.name}</h2>
    {!guided && instances.length > 1 && <>
      <ChevronDown size={16} aria-hidden="true" />
      <select value={instance.id} title={instance.name} aria-label={t.instanceWorkspace.operationTarget} disabled={disabled} onChange={event => {
        const id = event.target.value
        updateInstanceListView({ selectedId: id })
        setTarget(id)
      }}>
        {instances.map(item => <option key={item.id} value={item.id}>{item.name} · {item.config.port}</option>)}
      </select>
    </>}
  </div>
}
