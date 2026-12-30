import { invokeApp } from '../../lib/ipc'
import { ask, message } from '@tauri-apps/plugin-dialog'
import { useAppStore, type WorkerInfo } from '../../store'
import { formatHostPort, parseHostPort } from '../../utils/network'
import { removalCopy } from '../../i18n/removal'

export async function confirmWorkerRemoval(worker: WorkerInfo, lang: string, prompt: string) {
  const endpoint = formatHostPort(worker.host, worker.port)
  const check = async () => {
    const users = new Set(await invokeApp<string[]>('preview_worker_removal', { id: worker.id }))
    const { instances, workers } = useAppStore.getState()
    if (!workers.some(item => item.id === worker.id && item.host === worker.host && item.port === worker.port)) {
      await message(removalCopy(lang).conflict, {kind: 'warning'})
      return false
    }
    for (const instance of instances.filter(instance =>
      instance.config.rpc_servers.split(/[,\s]+/).filter(Boolean).some(raw => {
        const { host, port } = parseHostPort(raw, 50052)
        return port === worker.port && host.toLowerCase() === worker.host.toLowerCase()
      }))) users.add(instance.id)
    const names = [...users].map(id => instances.find(item => item.id === id)?.name || id)
    if (!names.length) return true
    await message([endpoint, removalCopy(lang).worker, ...names].join('\n'), {kind: 'warning'})
    return false
  }
  return await check() && await ask([prompt, worker.name, endpoint].join('\n'), {kind: 'warning'}) && await check()
}
