import type { AppState, DownloadProgress, DownloadRun, MsFileEntry, PersistedQueueEntry } from './types'

export const runKey = ({ taskId, runId, version }: DownloadRun) =>
  JSON.stringify([taskId, runId, version])

export const taskRun = (task: DownloadProgress): DownloadRun => ({
  taskId: task.id, runId: task.runId ?? null, version: task.version ?? 0,
})

export const fileRun = (file: MsFileEntry): DownloadRun => ({
  taskId: file.task_id ?? '', runId: file.run_id ?? null, version: file.version ?? 0,
})

export const canCancel = (task: DownloadProgress) =>
  ['active', 'queued', 'paused', 'pausing'].includes(task.status)

// For older hosts without a receipt, compare only the runs visible before
// the request with a subsequent authoritative snapshot. Never guess on error.
export function missingRuns(before: DownloadRun[], entries: PersistedQueueEntry[]) {
  const present = new Set(entries.flatMap(entry => entry.files.map(file => file.task_id)))
  return before.filter(run => !present.has(run.taskId))
}

export function cancellationPatch(state: AppState, keys: Set<string>) {
  const tasks = { ...state.downloadTasks }
  for (const task of Object.values(tasks)) {
    if (canCancel(task) && keys.has(runKey(taskRun(task)))) {
      tasks[task.id] = { ...task, status: 'cancelled', speed: 0 }
    }
  }

  const queue = state.downloadQueue.flatMap(entry => {
    const files = entry.files.filter(file => !keys.has(runKey(fileRun(file))))
    return files.length ? [{ ...entry, files }] : []
  })
  return { downloadTasks: tasks, downloadQueue: queue }
}

export function staleFile(task: DownloadProgress | undefined, file: MsFileEntry) {
  if (!task) return false
  const version = file.version ?? 0
  const current = task.version ?? 0
  return version < current || (version === current && !!task.runId && task.runId !== file.run_id)
}

// An IPC snapshot may have been taken before a concurrent enqueue. Retain
// unsuperseded local queue members without bringing back old run identities.
export function mergePendingQueue(
  state: AppState,
  restored: AppState['downloadQueue'],
  tasks: AppState['downloadTasks'],
  snapshot: PersistedQueueEntry[],
) {
  // An admitted batch is absent from the waiting list, but its runs are
  // still accounted for. An older run cannot account for a newer enqueue.
  const seen = new Set(snapshot.flatMap(entry => entry.files.map(file => runKey(fileRun(file)))))
  const batches = new Map(restored.map(entry => [entry.id, entry]))
  for (const entry of state.downloadQueue) {
    const files = entry.files.filter(file => {
      if (!file.task_id) return false
      const key = runKey(fileRun(file))
      const task = tasks[file.task_id]
      return !seen.has(key) && task?.status === 'queued' && key === runKey(taskRun(task))
    })
    if (!files.length) continue
    const previous = batches.get(entry.id)
    batches.set(entry.id, previous ? { ...previous, files: [...previous.files, ...files] } : { ...entry, files })
  }
  return [...batches.values()]
}

// A read started before a cancellation can contain tasks not yet in the UI.
// Keep these keys scoped to pending IPC requests, never to the whole session.
export function withoutCancelled(entries: PersistedQueueEntry[], cancelled: ReadonlySet<string>) {
  if (!cancelled.size) return entries
  return entries.flatMap(entry => {
    const files = entry.files.filter(file => !cancelled.has(runKey(fileRun(file))))
    return files.length ? [{ ...entry, files }] : []
  })
}
