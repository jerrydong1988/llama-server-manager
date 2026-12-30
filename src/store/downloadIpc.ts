import { invokeApp } from '../lib/ipc'
import type { DownloadManagerSnapshot } from './types'

// All store readers use the same revision, including bootstrap, resume and
// management events. Never repeat restore_download_queue: it mutates state.
let queueRevision = 0

export function queueChanged() {
  queueRevision++
}

export function invokeWithQueueRevision<T>(...args: Parameters<typeof invokeApp>): Promise<T> {
  const [command] = args
  if (command !== 'get_download_manager_snapshot' && command !== 'restore_download_queue') {
    return invokeApp<T>(...args)
  }
  return readCurrentQueue<T>(command, args)
}

async function readCurrentQueue<T>(
  command: 'get_download_manager_snapshot' | 'restore_download_queue',
  args: Parameters<typeof invokeApp>,
): Promise<T> {
  let revision = queueRevision
  const initial = await invokeApp<T>(...args)
  if (revision === queueRevision) return initial
  let snapshot: DownloadManagerSnapshot
  do {
    revision = queueRevision
    snapshot = await invokeApp<DownloadManagerSnapshot>('get_download_manager_snapshot')
  } while (revision !== queueRevision)
  return (command === 'restore_download_queue' ? snapshot.queue : snapshot) as T
}
