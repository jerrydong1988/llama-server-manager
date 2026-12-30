import { useEffect, useRef, useState } from 'react'
import { confirm } from '@tauri-apps/plugin-dialog'
import { useAppStore, type Instance } from '../../store'
import { getManagementRevision } from '../../store/managementRevision'
import { useI18n } from '../../i18n'
import { removalCopy } from '../../i18n/removal'
import { invokeApp as invoke } from '../../lib/ipc'
import { Button } from '../ui'

type Rule = { model_alias: string; target_instance_id: string; enabled: boolean; priority: number; target_role?: string }
type Review = Pick<Instance, 'id' | 'name' | 'config'> & { management: number; routes: Rule[]; isDefault: boolean; revision: string }

async function review(target: Instance): Promise<Review> {
  const { id, name } = target
  const management = getManagementRevision()
  const config = await invoke<{ config_revision: string; default_instance_id: string; routes: Rule[] }>('get_proxy_config')
  if (!config.config_revision || !Array.isArray(config.routes)) throw new Error('Invalid route snapshot')
  return { id, name, management, config: target.config, routes: config.routes.filter(route => route.target_instance_id === id),
    isDefault: config.default_instance_id === id, revision: config.config_revision }
}

export function useInstanceRemoval() {
  const { t, lang } = useI18n()
  const copy = removalCopy(lang)
  const [pending, setPending] = useState<Review | null>(null)
  const dialog = useRef<HTMLDialogElement>(null)
  const locked = useRef(false)
  const mounted = useRef(false)
  useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])
  useEffect(() => {
    const node = dialog.current
    if (pending && node) node.showModal()
    return () => node?.close()
  }, [pending])

  const handleDelete = async (id: string, approved?: Review) => {
    const { instances, stopInstance, deleteInstance, addRuntimeWarning } = useAppStore.getState()
    const target = instances.find(item => item.id === id)
    if (locked.current) return
    if (!target) {
      setPending(null)
      if (approved) addRuntimeWarning(approved.name + ' · ' + copy.conflict)
      return
    }
    locked.current = true
    let checking = true
    try {
      const initial = approved ?? await review(target)
      if (!mounted.current) return
      if (!approved && (initial.isDefault || initial.routes.length)) {
        setPending(initial)
        return
      }
      if (!approved && !await confirm([t.instance.confirmDelete, target.name + ' (' + id + ')', copy.plain].join('\n'),
        { title: t.instance.delete, kind: 'warning' })) return
      setPending(null)
      const latest = await review(target)
      const current = useAppStore.getState().instances.find(item => item.id === id)
      if (!mounted.current) return
      if (!current || current.name !== initial.name || current.config !== initial.config
        || initial.management !== getManagementRevision() || latest.revision !== initial.revision) {
        addRuntimeWarning(initial.name + ' · ' + copy.conflict)
        return
      }
      checking = false
      await stopInstance(id)
      await deleteInstance(id, approved?.revision, initial.config)
      const failed: string[] = []
      try { await useAppStore.getState().clearCheckpoint(id) } catch { failed.push(copy.checkpoint) }
      try { await invoke('delete_instance_log', { instanceId: id }) } catch { failed.push(copy.log) }
      if (failed.length) addRuntimeWarning(target.name + ' · ' + copy.partial + ' · ' + failed.join(', '))
    } catch (error) {
      setPending(null)
      const changed = /INSTANCE_REFERENCED|CONFIG_CONFLICT/.test(String(error))
      addRuntimeWarning(target.name + ' · ' + (checking ? copy.check : changed ? copy.conflict : copy.failure))
    } finally {
      locked.current = false
    }
  }

  const removalDialog = pending && (
    <dialog ref={dialog} aria-labelledby="instance-removal-title" onCancel={() => setPending(null)}
      className="m-auto w-[min(34rem,92vw)] rounded-xl border border-ui-line bg-ui-surface p-5 text-ui-body shadow-xl backdrop:bg-ui-scrim">
      <h2 id="instance-removal-title" className="text-lg font-semibold text-ui-ink">{copy.title}</h2>
      <p className="mt-3 break-all font-semibold">{pending.name}</p>
      <p className="break-all text-xs text-ui-muted">{pending.id}</p>
      <p className="my-3 text-sm">{copy.explain}</p>
      <ul className="max-h-[35vh] overflow-auto rounded-lg border border-ui-line text-sm">
        {pending.isDefault && <li className="bg-ui-inset p-2 font-medium">{copy.defaultTarget}</li>}
        {pending.routes.map((route, index) => (
          <li key={index} className="flex flex-wrap justify-between gap-2 border-t border-ui-line p-2">
            <strong className="break-all">{route.model_alias || '—'}</strong>
            <span>{[route.target_role, copy.priority + ' ' + route.priority, !route.enabled && copy.disabled].filter(Boolean).join(' · ')}</span>
          </li>
        ))}
      </ul>
      <p className="my-4 text-sm text-ui-warn">{copy.effect}</p>
      <div className="flex flex-wrap justify-end gap-2">
        <Button variant="subtle" onClick={() => setPending(null)}>{t.common.cancel}</Button>
        <Button variant="primary" onClick={() => { setPending(null); useAppStore.getState().setActiveTab('proxy') }}>{copy.open}</Button>
        <Button variant="danger" onClick={() => void handleDelete(pending.id, pending)}>{copy.detach}</Button>
      </div>
    </dialog>
  )
  return { handleDelete, removalDialog }
}
