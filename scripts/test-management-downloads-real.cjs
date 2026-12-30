// Opt-in real network test. All outputs and configurations are owned by --root.
// --bin DIR --root DIR --engine FILE. Does not touch existing user models.
const fs = require('node:fs')
const path = require('node:path')
const crypto = require('node:crypto')
const assert = require('node:assert/strict')
const { managementClient, sleep } = require('./lib/management-client.cjs')
const args = Object.fromEntries(Array.from({ length: (process.argv.length - 2) / 2 }, (_, i) => [process.argv[2 + i * 2].slice(2), process.argv[3 + i * 2]]))
for (const field of ['bin', 'root', 'engine']) assert.ok(args[field] && path.isAbsolute(args[field]), `--${field} must be absolute`)
const extension = process.platform === 'win32' ? '.exe' : ''
const root = args.root, data = path.join(root, 'data')
fs.mkdirSync(root, { recursive: true })
const client = managementClient({ cli: path.join(args.bin, `lsm${extension}`), app: path.join(args.bin, `llama-server-manager${extension}`), data })
const report = { started_at: new Date().toISOString(), kind: 'real-Hugging-Face-CLI-MCP', checks: [], files: [] }
const reportPath = path.join(root, 'download-cli-mcp.json')
const record = (name, details = {}) => { report.checks.push({ name, ...details }); fs.writeFileSync(reportPath, JSON.stringify(report, null, 2)); console.log(JSON.stringify({ name, ...details })) }
const source = 'huggingface', repo = 'ggml-org/models'
const downloadDir = path.join(root, `download-${Date.now()}`)
fs.mkdirSync(downloadDir)
let mcp, started = false
const snapshot = () => client.call('downloads.list')
const files = s => s.queue.flatMap(entry => entry.files)
async function until(label, predicate, timeout = 120000) {
  const end = Date.now() + timeout
  let s
  while (Date.now() < end) { s = await snapshot(); if (predicate(s)) return s; await sleep(250) }
  throw new Error(`${label}: ${JSON.stringify(s)}`)
}
async function main() {
  await client.call('service.start')
  started = true
  await client.mutate('paths.authorize', { purpose: 'download', path: downloadDir })
  await client.mutate('paths.authorize', { purpose: 'model', path: downloadDir })
  await client.mutate('paths.authorize', { purpose: 'engine', path: path.dirname(args.engine) })
  for (const [purpose, directory] of [['model', downloadDir], ['engine', path.dirname(args.engine)]]) {
    await client.mutate('directories.add', { purpose, path: directory, revision: (await client.call('service.status')).revision })
  }
  await client.mutate('engines.refresh')
  const engine = (await client.call('engines.list')).engines.find(e => path.basename(e.exe).toLowerCase() === path.basename(args.engine).toLowerCase())
  assert.ok(engine)
  await client.mutate('engines.probe', { id: engine.id })
  mcp = await client.mcp()
  const catalog = await client.call('downloads.browse', { source, repo })
  const remote = 'tinyllamas/stories15M-q4_0.gguf'
  const tiny = 'tinyllamas/stories260K.gguf'
  assert.ok(catalog.some(f => f.path === remote) && catalog.some(f => f.path === tiny))
  assert.deepEqual((await mcp.tool('downloads.browse', { source, repo })).map(f => f.path), catalog.map(f => f.path))
  record('repository-catalog-equal', { files: catalog.length })
  await client.mutate('downloads.settings', { concurrency: 1, bytes_per_second: 65536, low_priority: false, resume_policy: 'manual' })
  const batch = await mcp.mutate('downloads.add', { source, repo, files: [remote, tiny], directory: downloadDir })
  const first = batch.files[0].task_id
  const s = await until('partial progress', s => files(s).some(f => f.task_id === first && f.downloaded > 65536 && f.status === 'active'))
  assert.ok(files(s).filter(f => f.status === 'active').length <= 1)
  // The scheduler may finish the small file first; array order is not a queue guarantee.
  // Add a separate large transfer only after the first one is observed active.
  const queuedDir = path.join(downloadDir, 'queued-guard')
  fs.mkdirSync(queuedDir)
  const queued = await mcp.mutate('downloads.add', { source, repo, files: [remote], directory: queuedDir })
  const queuedId = queued.files[0].task_id
  await until('separate transfer queued', s => files(s).some(f => f.task_id === queuedId && f.status === 'queued'))
  for (const id of [first, queuedId]) {
    const blocked = await mcp.mutate('downloads.delete_file', { id }, true)
    assert.equal(blocked.status, 'failed')
    assert.match(blocked.error.message, /Pause or cancel/)
  }
  await client.mutate('downloads.cancel', { id: queued.download_id, file: remote })
  await until('queued cancellation acknowledged', s => !files(s).some(f => f.task_id === queuedId && ['active', 'pausing', 'queued'].includes(f.status)))
  record('active-and-queued-output-deletion-refused')
  await mcp.mutate('downloads.pause', { id: batch.download_id, file: remote })
  const paused = await until('pause acknowledgement', s => files(s).some(f => f.task_id === first && f.status === 'paused'))
  const progress = files(paused).find(f => f.task_id === first).downloaded
  await sleep(600)
  assert.equal(files(await snapshot()).find(f => f.task_id === first).downloaded, progress)
  record('multi-file-pause-and-limit', { task_id: first, downloaded: progress })
  await mcp.mutate('downloads.pause_all')
  await until('all paused', s => files(s).every(f => !['active', 'pausing', 'queued'].includes(f.status)))
  await mcp.close(); mcp = null
  const pid = (await client.call('service.status')).pid
  await client.mutate('service.stop'); await sleep(3000)
  const restarted = await client.call('service.start')
  assert.notEqual(restarted.pid, pid)
  const restored = files(await snapshot()).find(f => f.task_id === first)
  assert.equal(restored.status, 'paused'); assert.ok(restored.downloaded >= progress)
  record('host-restart-preserves-resumable-progress', { old_pid: pid, new_pid: restarted.pid, downloaded: restored.downloaded })
  mcp = await client.mcp()
  await mcp.mutate('downloads.settings', { concurrency: 2, bytes_per_second: 0 })
  await client.mutate('downloads.resume_all')
  await until('resume to completed', s => batch.files.every(f => files(s).some(current => current.task_id === f.task_id && current.status === 'completed')), 180000)
  const local = remotePath => path.join(downloadDir, repo, remotePath)
  for (const item of batch.files) {
    const file = local(item.file)
    const stat = fs.statSync(file)
    assert.equal(stat.size, catalog.find(f => f.path === item.file).size)
    report.files.push({ remote: item.file, path: file, size: stat.size, sha256: crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex'), task_id: item.task_id })
  }
  record('resumed-files-complete-and-sized', { files: report.files })
  // A foreign destination causes a recoverable error; retry must not overwrite it.
  const retryRemote = 'tinyllamas/stories260K-infill.gguf'
  const retryPath = local(retryRemote)
  fs.mkdirSync(path.dirname(retryPath), { recursive: true }); fs.writeFileSync(retryPath, 'foreign-owned-sentinel')
  const retry = await client.mutate('downloads.add', { source, repo, files: [retryRemote], directory: downloadDir })
  const retryId = retry.files[0].task_id
  await until('foreign destination rejected', s => files(s).some(f => f.task_id === retryId && f.status === 'error'))
  assert.equal(fs.readFileSync(retryPath, 'utf8'), 'foreign-owned-sentinel')
  fs.unlinkSync(retryPath) // only the sentinel created above
  await mcp.mutate('downloads.retry', { id: retryId })
  await until('retry completed', s => files(s).some(f => f.task_id === retryId && f.status === 'completed'))
  record('foreign-file-preserved-and-error-retry-completes')
  // Cancellation removes owned partials, preserves unrelated files.
  await client.mutate('downloads.settings', { concurrency: 1, bytes_per_second: 65536 })
  const cancelRemote = 'tinyllamas/stories15M-q8_0.gguf'
  const cancel = await mcp.mutate('downloads.add', { source, repo, files: [cancelRemote], directory: downloadDir })
  const cancelId = cancel.files[0].task_id
  await until('cancel partial progress', s => files(s).some(f => f.task_id === cancelId && f.downloaded > 0 && f.status === 'active'))
  const sentinel = path.join(path.dirname(local(cancelRemote)), 'preserve.txt'); fs.writeFileSync(sentinel, 'preserve')
  await client.mutate('downloads.cancel', { id: cancel.download_id, file: cancelRemote })
  await until('cancel acknowledgement', s => !files(s).some(f => f.task_id === cancelId && ['active', 'pausing', 'queued'].includes(f.status)))
  await sleep(500)
  assert.equal(fs.existsSync(local(cancelRemote)), false)
  assert.equal(fs.readFileSync(sentinel, 'utf8'), 'preserve')
  assert.ok(!fs.readdirSync(path.dirname(sentinel)).some(name => name.startsWith(path.basename(cancelRemote)) && name.includes('.part')))
  record('cancel-cleans-owned-partials-only')
  // Keep one large transfer in the only available slot. A paused waiter
  // must acknowledge control before that transfer finishes and claim no file.
  const waitingDir = path.join(downloadDir, 'slot-stop')
  fs.mkdirSync(waitingDir)
  const pair = await client.mutate('downloads.add', { source, repo, files: [remote, cancelRemote], directory: waitingDir })
  const members = state => state.queue.find(entry => entry.id === pair.download_id)?.files || []
  const waiting = await until('active and waiting siblings', state =>
    members(state).some(f => f.status === 'active' && f.downloaded > 0) &&
    members(state).some(f => f.status === 'queued'))
  const waiter = members(waiting).find(f => f.status === 'queued')
  await mcp.mutate('downloads.pause', { id: pair.download_id, file: waiter.path })
  const pausedWaiter = await until('pause waiting sibling before slot release', state =>
    members(state).some(f => f.task_id === waiter.task_id && f.status === 'paused'), 10000)
  assert.ok(members(pausedWaiter).some(f => f.status === 'active'))
  assert.equal(fs.existsSync(path.join(waitingDir, repo, waiter.path + '.part')), false)
  const identities = group => group.map(file => ({
    taskId: file.task_id, runId: file.run_id, version: file.version,
  })).sort((a, b) => a.taskId < b.taskId ? -1 : a.taskId > b.taskId ? 1 : 0)
  const cliReceipt = await client.mutate('downloads.cancel_all')
  assert.deepEqual(cliReceipt.cancelled, identities(members(pausedWaiter)))
  await until('detach waiting batch', state => state.active_count === 0 && !members(state).length)
  record('pause-blocked-sibling-without-starting-a-transfer')

  // A foreign file introduced AFTER claim forces the real retryable final-rename
  // path. Unlike a pre-existing file this leaves the worker in batch backoff.
  const conflictDir = path.join(downloadDir, 'cancel-backoff')
  fs.mkdirSync(conflictDir)
  const conflictFile = path.join(conflictDir, repo, remote)
  await client.mutate('downloads.settings', { concurrency: 1, bytes_per_second: 524288 })
  const backoff = await mcp.mutate('downloads.add', { source, repo, files: [remote], directory: conflictDir })
  const backoffId = backoff.files[0].task_id
  const find = (s, id) => files(s).find(file => file.task_id === id)
  await until('claim before final destination conflict', s => find(s, backoffId)?.downloaded > 0)
  fs.writeFileSync(conflictFile, 'foreign-during-transfer', { flag: 'wx' })
  await mcp.mutate('downloads.settings', { concurrency: 1, bytes_per_second: 0 })
  const failed = await until('retryable publication failure', s =>
    find(s, backoffId)?.status === 'error' && s.active_count > 0)
  assert.match(find(failed, backoffId).error, /Failed to finalize download/)
  const failedReceipt = await client.mutate('downloads.cancel_all')
  assert.deepEqual(failedReceipt, { cancelled: [] })
  await sleep(2600)
  const afterStop = await snapshot()
  assert.equal(afterStop.active_count, 0)
  assert.equal(find(afterStop, backoffId)?.status, 'error')
  assert.ok(afterStop.queue.some(entry => entry.id === backoff.download_id && entry.retries === 0))
  assert.equal(fs.readFileSync(conflictFile, 'utf8'), 'foreign-during-transfer')
  record('cancel-all-during-real-backoff-preserves-error-without-retrying')

  // Cancel a live batch with completed, paused and transferring files.
  const mixedDir = path.join(downloadDir, 'mixed-cancel')
  fs.mkdirSync(mixedDir)
  await client.mutate('downloads.settings', { concurrency: 3, bytes_per_second: 1048576 })
  const mixed = await mcp.mutate('downloads.add', { source, repo, files: [tiny, remote, cancelRemote], directory: mixedDir })
  const [doneId, pauseId, liveId] = mixed.files.map(f => f.task_id)
  await until('mixed transfers', s => find(s, pauseId)?.downloaded > 0 && find(s, liveId)?.status === 'active')
  await client.mutate('downloads.pause', { id: mixed.download_id, file: remote })
  const beforeStop = await until('mixed terminal, paused and active files', s =>
    find(s, doneId)?.status === 'completed' && find(s, pauseId)?.status === 'paused' &&
    find(s, liveId)?.status === 'active')
  const completedPath = path.join(mixedDir, repo, tiny)
  const digest = () => crypto.createHash('sha256').update(fs.readFileSync(completedPath)).digest('hex')
  const original = digest()
  const oldPartial = path.join(mixedDir, repo, remote + '.part')
  const sibling = oldPartial + '.keep'
  assert.ok(fs.statSync(oldPartial).size > 0)
  fs.writeFileSync(sibling, 'unrelated', { flag: 'wx' })
  // Consume the management task result after a replacement has already
  // started. Its scope must remain the original scheduler transaction.
  const stopTask = await mcp.tool('downloads.cancel_all', {})
  const cancelled = await until('mixed batch settled', s => s.active_count === 0 && !find(s, pauseId) && !find(s, liveId))
  assert.equal(find(cancelled, doneId)?.status, 'completed')
  assert.equal(find(cancelled, pauseId), undefined)
  assert.equal(find(cancelled, liveId), undefined)
  assert.equal(digest(), original)
  record('cancel-all-keeps-finished-file-and-removes-paused-sibling', { sha256: original })
  assert.equal(fs.existsSync(oldPartial), false)
  assert.equal(fs.existsSync(oldPartial + '.json'), false)
  assert.equal(fs.readFileSync(sibling, 'utf8'), 'unrelated')
  const replacement = await client.mutate('downloads.add', { source, repo, files: [remote], directory: mixedDir })
  const newId = replacement.files[0].task_id
  assert.notEqual(newId, pauseId)
  await until('new transfer claims the cleaned destination', state => find(state, newId)?.downloaded > 0)
  assert.ok(fs.statSync(oldPartial).size > 0)
  const prior = await mcp.tool('tasks.get', { id: stopTask.task_id })
  assert.equal(prior.status, 'succeeded')
  assert.deepEqual(prior.result.cancelled, identities([find(beforeStop, pauseId), find(beforeStop, liveId)]))
  const live = await snapshot()
  assert.equal(find(live, newId).status, 'active')
  assert.ok(!prior.result.cancelled.some(run => run.taskId === newId))
  const nextReceipt = await mcp.mutate('downloads.cancel_all')
  assert.deepEqual(nextReceipt.cancelled, identities([find(live, newId)]))
  record('late-cancel-receipt-excludes-active-replacement', {
    previous: prior.result.cancelled, replacement: nextReceipt.cancelled,
  })
  await until('replacement drained', state => state.active_count === 0 && !find(state, newId))
  assert.equal(fs.readFileSync(sibling, 'utf8'), 'unrelated')
  record('cleanup-removes-only-owned-partials-and-allows-destination-reuse')

  // Model a process interruption between terminal persistence and inflight
  // cleanup. Only write a new fixture inside this stopped test host's data.
  const old = beforeStop.queue.find(entry => entry.id === mixed.download_id)
  assert.ok(old)
  await mcp.close(); mcp = null
  await client.mutate('service.stop'); await sleep(3000)
  const stale = { ...old, status: 'active', files: old.files.map(file => ({ ...file, status: 'active' })) }
  fs.writeFileSync(path.join(data, 'configs', 'downloads_inflight.json'),
    JSON.stringify({ queue: [stale] }), { flag: 'wx' })
  await client.call('service.start')
  mcp = await client.mcp()
  const recovered = await snapshot()
  assert.equal(find(recovered, doneId)?.status, 'completed')
  assert.equal(find(recovered, backoffId)?.status, 'error')
  assert.equal(find(recovered, pauseId), undefined)
  assert.equal(find(recovered, liveId), undefined)
  assert.equal(digest(), original)
  assert.equal(recovered.active_count, 0)
  record('stale-equal-attempt-inflight-cannot-revive-cancelled-files')
  // Actual multi-file GGUF: every shard is protected by an instance naming shard one.
  await mcp.mutate('downloads.settings', { concurrency: 3, bytes_per_second: 0 })
  const shards = [1, 2, 3].map(i => `tinyllamas/split/stories15M-q8_0-0000${i}-of-00003.gguf`)
  const split = await client.mutate('downloads.add', { source, repo, files: shards, directory: downloadDir })
  await until('shards completed', s => split.files.every(f => files(s).some(current => current.task_id === f.task_id && current.status === 'completed')), 180000)
  await client.mutate('models.refresh')
  const id = 'download-reference-validation'
  await client.mutate('instances.create', { id, revision: (await client.call('service.status')).revision, config: { name: 'Download reference test', engine_id: engine.id, model_path: local(shards[0]), port: 18186, ctx_size: 512, ctx_size_auto: false, gpu_layers: 0, gpu_layers_auto: false, fit_mode: 'off', warmup: false } })
  const preview = await mcp.tool('models.delete_preview', { path: local(shards[0]) })
  assert.equal(preview.artifactCount, 3); assert.equal(preview.referencedBy.length, 1)
  const rejected = await mcp.mutate('downloads.delete_file', { id: split.files[1].task_id }, true)
  assert.equal(rejected.status, 'failed')
  assert.ok(split.files.every(f => fs.existsSync(local(f.file))))
  const libraryRejected = await client.call('models.delete', { path: local(shards[0]) }, { mutate: true, allowFailure: true })
  assert.equal(libraryRejected.ok, false)
  record('shard-reference-protected-through-download-and-model-interfaces', { artifacts: preview.artifactCount, error: rejected.error })
  await mcp.mutate('instances.delete', { id, revision: (await client.call('service.status')).revision })
  const deleted = await client.mutate('models.delete', { path: local(shards[0]) })
  assert.equal(deleted.artifactCount, 3); assert.ok(shards.every(f => !fs.existsSync(local(f))))
  record('unreferenced-shard-group-deleted-together')
  await mcp.mutate('downloads.delete_file', { id: retryId })
  assert.equal(fs.existsSync(retryPath), false)
  await client.mutate('downloads.clear', { statuses: ['completed', 'cancelled', 'error'] })
  assert.ok(report.files.every(f => fs.existsSync(f.path)), 'clearing history must preserve completed files')
  record('owned-file-delete-and-history-clear-have-distinct-effects')
  report.status = 'passed'
}
main().catch(error => { report.status = 'failed'; report.error = error.stack; console.error(error); process.exitCode = 1 })
  .finally(async () => {
    if (mcp) await mcp.close()
    if (started) {
      try { await client.mutate('downloads.pause_all'); await client.mutate('service.stop') }
      catch (error) { report.cleanup_error = error.message; process.exitCode = 1 }
    }
    report.finished_at = new Date().toISOString(); fs.writeFileSync(reportPath, JSON.stringify(report, null, 2))
  })
