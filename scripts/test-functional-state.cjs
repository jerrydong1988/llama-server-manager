const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const Module = require('node:module')
const ts = require('typescript')
const root = path.resolve(__dirname, '..')
const handlers = new Map()
let listenFailure = false, retries = 0, removed = 0
let invokeHook = async command => command === 'get_monitoring_series' ? [] : {}
const originalLoad = Module._load
Module._load = function (request) {
  if (request === '../lib/ipc') return { invokeApp: (...args) => invokeHook(...args) }
  if (request === '@tauri-apps/api/event') return { listen: async (name, handler) => { if (listenFailure && name === 'download-removed') { retries++; throw new Error('offline') }
    handlers.set(name, handler)
    return () => { removed++; handlers.delete(name) } } }
  return originalLoad.apply(this, arguments)
}
require.extensions['.ts'] = (mod, filename) => mod._compile(ts.transpileModule(fs.readFileSync(filename, 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, esModuleInterop: true }, fileName: filename,
}).outputText, filename)
global.window = new EventTarget()
global.document = { visibilityState: 'visible' }
global.crypto ||= require('node:crypto').webcrypto
const realSetTimeout = global.setTimeout
global.setTimeout = (fn, ms, ...args) => realSetTimeout(fn, ms, ...args).unref()
const { createDownloadSlice } = require(path.join(root, 'src/store/downloadSlice.ts'))
const { registerGlobalStoreListeners } = require(path.join(root, 'src/store/runtimeEvents.ts'))
let state
const get = () => state
const set = update => { state = { ...state, ...(typeof update === 'function' ? update(state) : update) } }
function reset() {
  state = { downloadTasks: {}, downloadQueue: [], modelDirs: [], runtimeWarnings: [],
    addRuntimeWarning: warning => state.runtimeWarnings.push(warning), setSysMetrics: () => {},
    hydrateMonitoringFrames: () => {}, hydrateCheckpointStatuses: () => {}, scanModels: () => {},
    ...createDownloadSlice(set, get),
  }
}
function emit(name, payload) { handlers.get(name)({ payload }) }
async function enqueue(early) {
  reset()
  let payload
  invokeHook = async (command, args) => {
    if (command === 'enqueue_download_queue') {
      const entry = args.entry, file = entry.files[0]
      payload = { queueId: entry.id, taskId: file.task_id, runId: file.run_id, version: file.version,
        fileName: file.name, remotePath: file.path, repoId: entry.repo_id, source: entry.source, total: 16, downloaded: 16 }
      if (early) { emit('download-started', payload); emit('download-complete', payload) }
    }
    return command === 'get_monitoring_series' ? [] : {}
  }
  await state.addToDownloadQueue({ repoId: 'test/tiny', source: 'huggingface', files: [{ name: 'tiny.gguf', size: 16 }], saveDir: 'models' })
  if (!early) { emit('download-started', payload); emit('download-complete', payload) }
  assert.equal(state.downloadTasks[payload.taskId].status, 'completed')
  assert.equal(state.downloadTasks[payload.taskId].downloaded, 16)
  assert.equal(state.downloadQueue.length, 0)
}
async function resume(all) {
  reset()
  state.downloadTasks.one = { id: 'one', runId: 'old', version: 1, fileName: 'tiny.gguf', remotePath: 'tiny.gguf',
    repoId: 'test/tiny', source: 'huggingface', saveDir: 'models', status: 'paused', downloaded: 8, total: 16 }
  const payload = { taskId: 'one', runId: 'new', version: 2, fileName: 'tiny.gguf', remotePath: 'tiny.gguf', repoId: 'test/tiny', source: 'huggingface', downloaded: 16, total: 16 }
  invokeHook = async command => {
    if (command === (all ? 'resume_all_downloads' : 'resume_download_task')) {
      emit('download-started', payload); emit('download-complete', payload)
      const identity = { taskId: 'one', runId: 'new', version: 2 }
      return all ? [identity] : identity
    }
    if (command === 'get_download_manager_snapshot') return { queue: [{ id: 'queue', repo_id: 'test/tiny', source: 'huggingface', save_dir: 'models', status: 'completed',
      files: [{ name: 'tiny.gguf', path: 'tiny.gguf', task_id: 'one', run_id: 'new', version: 2, status: 'completed', downloaded: 16, size: 16 }] }] }
    return command === 'get_monitoring_series' ? [] : {}
  }
  if (all) await state.resumeAllDownloads()
  else await state.resumeDownloadTask('one')
  assert.equal(state.downloadTasks.one.status, 'completed')
  assert.equal(state.downloadTasks.one.downloaded, 16)
  emit('download-error', { ...payload, runId: 'old', version: 1, error: 'late old run' })
  assert.equal(state.downloadTasks.one.status, 'completed', 'stale run cannot replace completion')
}
async function enqueueFailure() {
  reset()
  invokeHook = async command => { if (command === 'enqueue_download_queue') throw new Error('disk unavailable'); return {} }
  assert.equal(await state.addToDownloadQueue({ repoId: 'test/tiny', source: 'huggingface', files: [{ name: 'tiny.gguf', size: 16 }], saveDir: 'models' }), false)
  assert.deepEqual(state.downloadTasks, {})
  assert.deepEqual(state.downloadQueue, [])
  assert.equal(state.runtimeWarnings.length, 1)
}
async function managementInventoryOrdering() {
  const bootstrap = require(path.join(root, 'src/store/bootstrap.ts'))
  const flush = () => new Promise(resolve => setImmediate(resolve))
  for (const [operation, field, command, beginScan, applyScan] of [
    ['engines.rename', 'engines', 'get_engines', bootstrap.beginEngineInventoryRequest,
      (items, generation) => bootstrap.applyEngineInventory(items, set, {}, generation)],
    ['models.delete', 'models', 'get_models', bootstrap.beginModelInventoryRequest,
      (items, generation) => bootstrap.applyModelInventory(items.map(item => ({ ...item, path: `/models/${item.id}.gguf` })), get, set, {}, generation)],
    ['cluster.remove', 'workers', 'get_workers'],
  ]) {
    reset(); state.instances = []
    const pending = []
    invokeHook = name => name === command
      ? new Promise((resolve, reject) => pending.push({ resolve, reject })) : Promise.resolve({})
    const changed = () => emit('management-config-changed', { operation, revision: 0, status: 'succeeded' })
    const olderScan = beginScan?.()
    changed(); changed()
    assert.equal(pending.length, 2)
    pending[1].resolve([{ id: 'new' }]); await flush()
    pending[0].resolve([{ id: 'old' }]); await flush()
    if (applyScan) applyScan([{ id: 'older-scan' }], olderScan)
    assert.equal(state[field][0].id, 'new', `${field}: stale replies and scans must not overwrite new state`)
    changed(); changed()
    pending[3].resolve([{ id: 'newest' }]); await flush()
    pending[2].reject(new Error('old request failed')); await flush()
    assert.equal(state.runtimeWarnings.length, 0, 'ignore failures from superseded refreshes')
    changed()
    if (beginScan) {
      applyScan([{ id: 'manual-scan' }], beginScan())
      pending[4].resolve([{ id: 'late-management' }]); await flush()
      assert.equal(state[field][0].id, 'manual-scan', 'new scans also supersede management refreshes')
    } else {
      pending[4].reject(new Error('current request failed')); await flush()
      assert.equal(state.runtimeWarnings.length, 1, 'current failures remain visible')
    }
  }
}
async function cancelAllOrdering() {
  const old = { taskId: 'a', runId: 'run-a', version: 1 }
  const tick = () => new Promise(resolve => setImmediate(resolve))
  const file = (id, run = 'run-' + id, version = 1) => ({
    name: id + '.gguf', path: id + '.gguf', file_type: 'model', size: 100,
    task_id: id, run_id: run, version, status: 'queued',
  })
  const group = files => ({ id: 'batch', repo_id: 'test/repo', save_dir: 'models',
    source: 'huggingface', status: 'queued', files })
  const seed = () => {
    reset()
    state.instances = []
    state.restoreDownloadQueue([group([file('a'), file('b')])])
  }
  const queued = () => state.downloadQueue.flatMap(entry => entry.files.map(f => f.task_id)).sort()
  const add = () => state.addToDownloadQueue({ repoId: 'test/repo', source: 'huggingface',
    saveDir: 'models', files: [{ name: 'new.gguf', task_id: 'new', path: 'new.gguf', size: 100 }] })
  const external = effect => emit('management-config-changed',
    { operation: 'downloads.cancel_all', revision: 0, status: 'succeeded', download_effect: effect })

  seed()
  state.restoreDownloadQueue([{ ...group([{ ...file('a'), status: 'active' }, file('b')]), status: 'active' }])
  assert.equal(state.downloadTasks.a.status, 'active')
  assert.equal(state.downloadTasks.b.status, 'queued')
  assert.deepEqual(queued(), [], 'an admitted batch must not return to the waiting list through a queued sibling')

  seed()
  invokeHook = async () => {}
  assert.equal(await add(), true)
  const replacement = state.downloadTasks.new
  state.restoreDownloadQueue([{ ...group([file('new', 'previous', replacement.version)]), status: 'active' }])
  assert.equal(state.downloadTasks.new.runId, replacement.runId)
  assert.equal(state.downloadTasks.new.status, 'queued')
  assert.deepEqual(queued(), ['a', 'b', 'new'], 'an older run in a late snapshot must not hide a newer enqueue')

  seed()
  let finish
  invokeHook = cmd => cmd === 'cancel_all_downloads' ? new Promise(resolve => { finish = resolve }) : Promise.resolve()
  const stopping = state.cancelAllDownloads()
  assert.equal(await add(), true)
  finish({ cancelled: [old] })
  await stopping
  assert.equal(state.downloadTasks.new.status, 'queued', 'a late response cannot cancel a new task')
  assert.equal(state.downloadTasks.a.status, 'cancelled')
  assert.deepEqual(queued(), ['b', 'new'], 'only matching files leave a mixed batch')
  assert.equal(state.downloadTasks.b.status, 'queued')
  invokeHook = async () => ({ cancelled: [] })
  await state.cancelAllDownloads()
  assert.deepEqual(queued(), ['b', 'new'], 'an empty receipt is a no-op')

  for (const [run, version] of [['run-a', 2], ['replacement', 1], ['replacement', 2]]) {
    seed()
    state.downloadTasks.a = { ...state.downloadTasks.a, runId: run, version, status: 'active' }
    invokeHook = async () => ({ queue: [group([file('a'), file('b')])] })
    external({ cancel_all: true, cancelled: [old] })
    await tick()
    assert.equal(state.downloadTasks.a.status, 'active')
    assert.equal(state.downloadTasks.a.runId, run)
    assert.deepEqual(queued(), ['b'])
  }

  seed()
  let enqueued, reads = 0, refreshed = false
  window.addEventListener('lsm-download-settings-changed', () => { refreshed = true }, { once: true })
  invokeHook = async (cmd, args) => {
    if (cmd === 'enqueue_download_queue') enqueued = args.entry
    if (cmd !== 'get_download_manager_snapshot') return
    if (++reads === 1) return new Promise(resolve => { finish = resolve })
    // A revision-aware reader can request a new snapshot after the enqueue.
    return { queue: [group([file('b')]), enqueued] }
  }
  external({ cancel_all: true, cancelled: [old] })
  assert.equal(await add(), true)
  finish({ queue: [group([file('b')])] })
  await tick()
  assert.equal(refreshed, true, 'the delayed management snapshot must finish applying')
  assert.deepEqual(queued(), ['b', 'new'], 'an earlier snapshot must retain a concurrent enqueue')
  const task = state.downloadTasks.new
  emit('download-progress', { taskId: 'new', runId: task.runId, version: task.version, fileName: task.fileName,
    source: task.source, repoId: task.repoId, downloaded: 11, total: 100 })
  assert.equal(state.downloadTasks.new.status, 'active')
  assert.equal(state.downloadTasks.new.downloaded, 11)

  seed()
  invokeHook = async () => ({ queue: [group([file('b')])] })
  external({ cancel_all: true })
  await tick()
  assert.equal(state.downloadTasks.a.status, 'cancelled')
  assert.equal(state.downloadTasks.b.status, 'queued', 'legacy events cannot cancel a live backend task')
  assert.deepEqual(queued(), ['b'])

  seed()
  invokeHook = cmd => cmd === 'cancel_all_downloads' ? new Promise(resolve => { finish = resolve }) :
    Promise.resolve({ queue: [group([file('b')])] })
  const legacy = state.cancelAllDownloads()
  await add()
  finish(null)
  await legacy
  assert.equal(state.downloadTasks.a.status, 'cancelled')
  assert.deepEqual(queued(), ['b', 'new'])
  seed()
  invokeHook = cmd => cmd === 'enqueue_download_queue' ? new Promise(resolve => { finish = resolve }) :
    Promise.resolve({ queue: [] })
  const adding = add()
  external({ cancel_all: true })
  await tick()
  finish()
  await adding
  assert.equal(state.downloadTasks.new.status, 'queued', 'legacy empty snapshot cannot cancel optimistic enqueue')
  assert.deepEqual(queued(), ['new'])

  seed()
  emit('download-batch-cancelled', { cancelled: [old] })
  emit('download-batch-cancelled', { cancelled: [old] })
  assert.equal(state.downloadTasks.a.status, 'cancelled')
  assert.deepEqual(queued(), ['b'])

  seed()
  invokeHook = () => new Promise(resolve => { finish = resolve })
  emit('management-config-changed', { operation: 'downloads.add', revision: 0 })
  emit('download-batch-cancelled', { cancelled: [{ taskId: 'unseen', runId: 'run-unseen', version: 1 }] })
  finish({ queue: [group([file('unseen'), file('b')])] })
  await tick()
  assert.notEqual(state.downloadTasks.unseen?.status, 'queued', 'a stale read cannot import a cancelled task')
  assert.ok(!queued().includes('unseen'))
  assert.ok(queued().includes('b'))

  seed()
  state.downloadTasks.a.status = 'paused'
  let snapshotReply, resumeReply
  invokeHook = cmd => cmd === 'resume_all_downloads'
    ? new Promise(resolve => { resumeReply = resolve })
    : new Promise(resolve => { snapshotReply = resolve })
  const pendingResume = state.resumeAllDownloads()
  emit('management-config-changed', { operation: 'downloads.add', revision: 0 })
  const resumed = { taskId: 'a', runId: 'newer', version: 2 }
  emit('download-batch-cancelled', { cancelled: [resumed] })
  snapshotReply({ queue: [group([{ ...file('a', 'newer', 2), status: 'active' }])] })
  await tick()
  invokeHook = async () => ({ queue: [] })
  resumeReply([resumed])
  await pendingResume
  assert.equal(state.downloadTasks.a.status, 'cancelled', 'a delayed snapshot must not revive the cancelled resume')

  for (const all of [false, true]) for (const cancelVersion of [1, 2]) {
    seed()
    state.downloadTasks.a.status = 'paused'
    const next = { taskId: 'a', runId: 'next', version: 2 }
    invokeHook = cmd => cmd === (all ? 'resume_all_downloads' : 'resume_download_task') ? new Promise(resolve => { finish = resolve }) :
      Promise.resolve({ queue: [group([file('b')])] })
    const resuming = all ? state.resumeAllDownloads() : state.resumeDownloadTask('a')
    external({ cancelled: [cancelVersion === 1 ? old : next] })
    finish(all ? [next] : next)
    await resuming
    assert.equal(state.downloadTasks.a.status, cancelVersion === 1 ? 'queued' : 'cancelled')
  }
}
async function workerPageRefreshOrdering() {
  const { refreshWorkerInventory } = require(path.join(root, 'src/store/workerInventory.ts'))
  reset(); state.instances = []; state.workers = []
  const pending = []
  const flush = () => new Promise(resolve => setImmediate(resolve))
  invokeHook = name => ['get_workers', 'scan_workers_tcp'].includes(name)
    ? new Promise((resolve, reject) => pending.push({ resolve, reject })) : Promise.resolve({})
  const apply = workers => set({ workers })
  const changed = () => emit('management-config-changed', { operation: 'cluster.remove', revision: 0, status: 'succeeded' })
  const pageRead = refreshWorkerInventory(apply)
  changed()
  pending[1].resolve([{ id: 'management' }]); await flush()
  pending[0].reject(new Error('obsolete page read')); await pageRead
  assert.equal(state.workers[0].id, 'management')
  assert.equal(state.runtimeWarnings.length, 0)
  changed()
  const scan = refreshWorkerInventory(apply, 'scan_workers_tcp')
  pending[3].resolve([{ id: 'page-scan' }]); await scan
  pending[2].resolve([{ id: 'obsolete-management' }]); await flush()
  assert.equal(state.workers[0].id, 'page-scan', 'page scans supersede earlier management refreshes')
  const beforeDelete = refreshWorkerInventory(apply)
  apply([])
  const afterDelete = refreshWorkerInventory(apply)
  pending[4].resolve([{ id: 'deleted' }]); await beforeDelete
  assert.deepEqual(state.workers, [], 'local removal invalidates in-flight reads')
  pending[5].resolve([]); await afterDelete
  let active = true
  const cancelled = refreshWorkerInventory(apply, 'scan_workers_tcp', () => active)
  active = false; pending[6].reject(new Error('cancelled scan')); await cancelled
  assert.deepEqual(state.workers, [])
  const current = refreshWorkerInventory(apply)
  pending[7].reject(new Error('current failure'))
  await assert.rejects(current, /current failure/)
}
;(async () => {
  reset()
  const store = { getState: get, setState: set }
  const dispose = registerGlobalStoreListeners(store, [])
  assert.equal(registerGlobalStoreListeners(store, []), dispose)
  await Promise.resolve()
  await enqueue(false)
  await enqueue(true)
  await resume(false)
  await resume(true)
  await enqueueFailure()
  await managementInventoryOrdering()
  await workerPageRefreshOrdering()
  await cancelAllOrdering()
  reset()
  state.instances = []
  const reloads = []
  state.loadConfig = () => new Promise((resolve, reject) => reloads.push({ resolve, reject }))
  const changed = () => emit('management-config-changed', { operation: 'instances.update', revision: 99 })
  changed(); changed(); changed()
  assert.equal(reloads.length, 1)
  reloads[0].reject(new Error('temporary load failure'))
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(reloads.length, 2)
  assert.match(state.runtimeWarnings.at(-1), /temporary load failure/)
  reloads[1].resolve()
  await new Promise(resolve => setImmediate(resolve))
  changed()
  assert.equal(reloads.length, 3)
  reloads[2].resolve()
  await new Promise(resolve => setImmediate(resolve))
  reset()
  for (const id of ['a', 'b']) state.downloadTasks[id] = { id, repoId: id, fileName: 'same.gguf', version: 2 }
  emit('download-removed', { fileName: 'same.gguf', version: 2 })
  emit('download-removed', { taskId: 'a', fileName: 'same.gguf', version: 1 })
  assert.deepEqual(Object.keys(state.downloadTasks), ['a', 'b'])
  emit('download-removed', { taskId: 'a', fileName: 'same.gguf', version: 2 })
  emit('download-removed', { fileName: 'same.gguf', version: 2 })
  assert.deepEqual(state.downloadTasks, {})
  // A delayed batch event must not corrupt retained history for this very run.
  invokeHook = async () => ({ cancelled: [] })
  for (const status of ['completed', 'error', 'paused', 'pausing', 'active', 'queued']) {
    const payload = { taskId: status, runId: 'run-' + status, repoId: 'test/repo',
      fileName: status + '.gguf', version: 7, source: 'huggingface' }
    state.downloadTasks[status] = { ...payload, id: status, status, downloaded: 13, total: 17 }
    emit('download-cancelled', { ...payload, runId: 'stale' })
    assert.equal(state.downloadTasks[status].status, status)
    emit('download-cancelled', payload)
    const expected = ['completed', 'error'].includes(status) ? status : 'cancelled'
    assert.equal(state.downloadTasks[status].status, expected)
    if (expected === 'cancelled') {
      emit('download-started', payload)
      emit('download-progress', { ...payload, downloaded: 14 })
      assert.equal(state.downloadTasks[status].status, 'cancelled')
    }
  }
  await state.cancelAllDownloads()
  assert.equal(state.downloadTasks.completed.status, 'completed')
  assert.equal(state.downloadTasks.error.status, 'error')
  assert.equal(state.downloadTasks.active.status, 'cancelled')
  const count = handlers.size
  dispose()
  dispose()
  assert.equal(removed, count)
  assert.equal(handlers.size, 0)
  listenFailure = true
  const retryDispose = registerGlobalStoreListeners(store, [])
  await new Promise(resolve => setImmediate(resolve))
  retryDispose()
  await new Promise(resolve => realSetTimeout(resolve, 300))
  assert.equal(retries, 1)
  assert.equal(handlers.size, 0)
  listenFailure = false
  registerGlobalStoreListeners(store, [])()
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(handlers.size, 0)
  console.log('Functional state regressions passed: early completion, resume snapshots, stale runs, enqueue rollback, management and page inventory ordering.')
})().catch(error => { console.error(error); process.exitCode = 1 })
