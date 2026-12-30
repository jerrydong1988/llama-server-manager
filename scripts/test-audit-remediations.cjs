const assert = require('node:assert/strict')
const fs = require('node:fs')
const Module = require('node:module')
const path = require('node:path')
const esbuild = require('esbuild')

const entry = `
  import assert from 'node:assert/strict'
  import { maskStartupCommandSecrets } from './src/store/commandFormatting'
  import { forEachConcurrent } from './src/utils/async'
  import { runAutoStartSequence } from './src/autoStartCoordinator'

  async function run() {
    assert.equal(
      maskStartupCommandSecrets('llama-server --api-key secret-value --port 8080'),
      'llama-server --api-key ******** --port 8080',
    )
    assert.equal(
      maskStartupCommandSecrets('llama-server --api-key="secret value" --api-key-file key.txt'),
      'llama-server --api-key=******** --api-key-file key.txt',
    )

    let active = 0
    let peak = 0
    const processed = []
    await forEachConcurrent([1, 2, 3, 4, 5, 6, 7], 3, async value => {
      active += 1
      peak = Math.max(peak, active)
      await new Promise(resolve => setTimeout(resolve, 5))
      processed.push(value)
      active -= 1
    })
    assert.equal(peak, 3)
    assert.deepEqual(processed.sort((left, right) => left - right), [1, 2, 3, 4, 5, 6, 7])

    const clusterInstance = {
      id: 'cluster-instance',
      status: 'stopped',
      config: { auto_start: true, rpc_servers: '10.0.0.2:50052' },
    }
    let workers = []
    const started = []
    const firstAutoStart = await runAutoStartSequence({
      instanceIds: [clusterInstance.id],
      getInstance: () => clusterInstance,
      getWorkers: async () => workers,
      startInstance: async id => { started.push(id) },
      delayMs: 0,
    })
    assert.deepEqual(firstAutoStart.missingWorkerIds, [clusterInstance.id])
    assert.deepEqual(started, [])

    workers = [{ host: '10.0.0.2', port: 50052, status: 'Online' }]
    const retriedAutoStart = await runAutoStartSequence({
      instanceIds: [clusterInstance.id],
      getInstance: () => clusterInstance,
      getWorkers: async () => workers,
      startInstance: async id => { started.push(id) },
      delayMs: 0,
    })
    assert.deepEqual(retriedAutoStart.missingWorkerIds, [])
    assert.deepEqual(started, [clusterInstance.id])
  }

  run()
    .then(() => console.log('audit remediation regression tests passed'))
    .catch(error => {
      console.error(error)
      process.exitCode = 1
    })
`

const bundled = esbuild.buildSync({
  bundle: true,
  format: 'cjs',
  platform: 'node',
  packages: 'external',
  write: false,
  stdin: {
    contents: entry,
    resolveDir: process.cwd(),
    sourcefile: 'audit-remediations.test.ts',
    loader: 'ts',
  },
})

const testModule = new Module(path.join(process.cwd(), 'audit-remediations.test.cjs'))
testModule.filename = path.join(process.cwd(), 'audit-remediations.test.cjs')
testModule.paths = Module._nodeModulePaths(process.cwd())
testModule._compile(bundled.outputFiles[0].text, testModule.filename)

const { checkCommands } = require('./check-ipc-boundary.cjs')
const ipcFindings = []
const ipcCounts = checkCommands([
  '#[tauri::command] fn private_cmd() -> Result<(), String> {}',
  '#[tauri::command(rename_all = "snake_case")] pub(crate) async fn scoped() -> Result <u32, String> {}',
  '#[tauri::command] pub fn valid() -> crate::error::AppResult <()> {}',
  '#[tauri::command] fn no_result() {}',
].join('\n'), 'fixture.rs', ipcFindings)
assert.deepEqual(ipcCounts, { commandCount: 4, fallibleCount: 3 })
assert.equal(ipcFindings.length, 2)
assert.match(ipcFindings[0], /private_cmd returns/)
assert.match(ipcFindings[1], /scoped returns/)

const root = path.join(__dirname, '..')
const downloadSource = fs.readFileSync(path.join(root, 'src-tauri', 'src', 'commands', 'download.rs'), 'utf8')
const proxySource = fs.readFileSync(path.join(root, 'src-tauri', 'src', 'commands', 'proxy.rs'), 'utf8')
const serverSource = fs.readFileSync(path.join(root, 'src-tauri', 'src', 'commands', 'server.rs'), 'utf8')
const scannerSource = fs.readFileSync(path.join(root, 'src-tauri', 'src', 'commands', 'scanner.rs'), 'utf8')
const telemetrySource = fs.readFileSync(path.join(root, 'src-tauri', 'src', 'commands', 'telemetry.rs'), 'utf8')
const downloadManagerSource = fs.readFileSync(path.join(root, 'src', 'components', 'DownloadManager.tsx'), 'utf8')
const downloadBrowseSource = fs.readFileSync(path.join(root, 'src', 'components', 'DownloadManager', 'useDownloadBrowse.ts'), 'utf8')
const bigScreenSource = fs.readFileSync(path.join(root, 'src', 'components', 'BigScreenPage.tsx'), 'utf8')
const mainSource = fs.readFileSync(path.join(root, 'src-tauri', 'src', 'main.rs'), 'utf8')
const downloadSliceSource = fs.readFileSync(path.join(root, 'src', 'store', 'downloadSlice.ts'), 'utf8')
const runtimeEventsSource = fs.readFileSync(path.join(root, 'src', 'store', 'runtimeEvents.ts'), 'utf8')
const clusterPageSource = fs.readFileSync(path.join(root, 'src', 'components', 'ClusterPage', 'ClusterPage.tsx'), 'utf8')
const instanceManagerSource = fs.readFileSync(path.join(root, 'src', 'components', 'InstanceManager.tsx'), 'utf8')
const coreSliceSource = fs.readFileSync(path.join(root, 'src', 'store', 'coreSlice.ts'), 'utf8')
const appSource = fs.readFileSync(path.join(root, 'src', 'App.tsx'), 'utf8')
const osAutoStartSource = fs.readFileSync(path.join(root, 'src', 'hooks', 'useOsAutoStart.ts'), 'utf8')
const autostartSource = fs.readFileSync(path.join(root, 'src-tauri', 'src', 'commands', 'autostart.rs'), 'utf8')
const clusterMdnsSource = fs.readFileSync(path.join(root, 'src-tauri', 'src', 'commands', 'cluster_mdns.rs'), 'utf8')

assert.match(downloadSource, /fn verified_managed_cleanup_path/, 'cleanup must canonicalize managed download paths')
assert.match(downloadSource, /download_shutting_down\.load\(Ordering::SeqCst\)/, 'the scheduler must stop admitting work during shutdown')
assert.match(downloadSource, /let terminal_persisted = if let Some\((?:mut )?entry\)/, 'inflight recovery must remain until terminal state is durable')
assert.match(downloadSource, /fn quarantine_corrupt_state/, 'a corrupt queue must be preserved before creating replacement state')
assert.match(downloadSource, /Some\("completed" \| "cancelled"\)/, 'cancelled files must be terminal and excluded from retries')
assert.match(downloadSource, /MAX_HUGGINGFACE_TREE_PAGES/, 'Hugging Face browse must follow bounded pagination')
assert.match(downloadSource, /read_bounded_json/, 'repository browse responses must be bounded')
assert.match(downloadSource, /tokio::fs::File::from_std/, 'download writes must use Tokio file IO')
assert.match(downloadSource, /INFLIGHT_SNAPSHOT_WORKER\.schedule/, 'hot-path inflight snapshots must be delegated to the background writer')
assert.match(downloadSource, /let resume_from = save_path\s*\.metadata\(&temp_path\)/, 'resume offsets must use the real partial file length')
// Pin each failure policy to its own branch. A flag in an unrelated handler
// must not make a changed retry policy pass this regression check.
const transferStage = name => {
  const start = downloadSource.indexOf('async fn ' + name + '(')
  assert.notEqual(start, -1)
  return downloadSource.slice(start, downloadSource.indexOf('\nasync fn ', start + 1))
}
assert.match(transferStage('open_partial_download_file'), /record_failure\([^;]*RetryPolicy::BatchOnly/)
assert.match(transferStage('finalize_download_file'), /Failed to finalize download:[^;]*RetryPolicy::BatchOnly/)
assert.match(transferStage('stream_download_body'), /File create\/write failed:[^;]*RetryPolicy::Never/, 'disk write failures must not be retried')
const emitBody = downloadSource.slice(downloadSource.indexOf('fn emit(&self'), downloadSource.indexOf('let _ = app.emit(event,'))
assert.ok(emitBody.length > 0)
assert.doesNotMatch(emitBody, /update_manager_file_state|patch_state/, 'notification must not repeat failure persistence')
assert.match(downloadSource, /let \(generation, inflight\)[\s\S]*download_active_entries\.lock[\s\S]*INFLIGHT_SNAPSHOT_GENERATION\.fetch_add/, 'inflight snapshot state and generation must be captured under one lock')
assert.match(downloadBrowseSource, /'check_local_files'/, 'local file discovery must use one batched IPC request')
assert.doesNotMatch(downloadBrowseSource, /'check_local_file'/, 'repository browse must not issue one IPC request per file')
assert.match(proxySource, /proxy_lifecycle_lock\.lock\(\)\.await/, 'proxy lifecycle transitions must be serialized')
assert.match(proxySource, /MAX_PROXY_HTTP_CLIENTS/, 'proxy HTTP clients must use a bounded cache')
assert.match(proxySource, /exact_context_preflight_required/, 'context preflight must avoid exact tokenization far from the limit')
assert.match(scannerSource, /MODEL_SCAN_LOCK\.lock\(\)\.await/, 'model scans must serialize inventory commits')
assert.match(scannerSource, /ENGINE_SCAN_LOCK\.lock\(\)\.await/, 'engine scans must serialize inventory commits')
assert.match(scannerSource, /running_instance\.launch_config/, 'model deletion must protect running launch snapshots')
assert.match(scannerSource, /inspect_model_tree/, 'model scans must inspect each directory tree once')
assert.match(scannerSource, /resolves outside the authorized model root/, 'model scans must reject directory links outside the scan root')
assert.match(coreSliceSource, /engine scan failed:/, 'engine scan failures must be visible to the user')
assert.match(serverSource, /stdout_pump\.join\(\)/, 'server exit must drain stdout before final telemetry parsing')
assert.match(serverSource, /stderr_pump\.join\(\)/, 'server exit must drain stderr before final telemetry parsing')
assert.match(serverSource, /ENGINE_PREVIEW_MATCH_CACHE_TTL/, 'command previews must reuse a short-lived executable verification result')
assert.match(serverSource, /LaunchPlan::resolve\(state\.inner\(\), config, &engine_exe, LaunchPurpose::Start, &mut timing\)/, 'real launches must request start-time identity verification')
assert.doesNotMatch(serverSource, /"metrics-update"/, 'the backend must not emit an event without a frontend consumer')
assert.match(mainSource, /terminate_all_servers_for_exit/, 'application exit must terminate managed server processes')
assert.match(telemetrySource, /TELEMETRY_DROPPED_WRITES\.fetch_add/, 'telemetry queue pressure must be observable')
assert.match(telemetrySource, /TELEMETRY_LAST_WRITE_ERROR\.lock\(\)\.unwrap\(\) = None/, 'a successful telemetry batch must clear stale write errors')
assert.match(appSource, /missingWorkerIds[\s\S]*autoStartAttemptedIdsRef\.current\.delete/, 'cluster auto-start must become retryable when its worker is unavailable')
assert.match(osAutoStartSource, /mutationRef\.current = mutationRef\.current/, 'OS autostart mutations must be serialized')
assert.match(osAutoStartSource, /catch\(async \(\) =>[\s\S]*is_autostart_enabled/, 'failed OS autostart mutations must reconcile with the backend state')
assert.match(autostartSource, /'\\\\' => quoted\.push_str\("\\\\\\\\\\\\\\\\"\)/, 'Linux desktop Exec values must apply both string and argument escaping')
assert.match(clusterMdnsSource, /is_mdns_discovery_active/, 'the cluster UI must be able to restore the backend discovery state')
assert.match(downloadSliceSource, /resumeAllDownloads:[\s\S]*error: undefined[\s\S]*completedAt: undefined/, 'bulk resume must clear stale terminal state')
for (const operation of [
  'download cancellation failed',
  'download pause failed',
  'download resume failed',
  'resume all downloads failed',
  'pause all downloads failed',
  'cancel all downloads failed',
]) {
  assert.match(downloadSliceSource, new RegExp(operation), `${operation} must be visible to the user`)
}
assert.match(
  downloadSliceSource,
  /task\.status !== 'pausing'[\s\S]*status: 'active'/,
  'a rejected pause request must roll an optimistic pausing state back to active',
)
assert.match(clusterPageSource, /labels\.workerLoadFailed/, 'worker load failures must be visible to the user')
assert.match(clusterPageSource, /labels\.workerScanFailed/, 'worker scan failures must be visible to the user')
assert.match(
  instanceManagerSource,
  /if \(!await confirmPort\(newInst\.port\)\) return/,
  'instance creation must stop if the final port check fails',
)
const portSource = fs.readFileSync(path.join(root, 'src/components/InstanceManager/usePortAvailability.ts'), 'utf8')
assert.match(portSource, /return checkPort\(port, \+\+generationRef\.current\)/, 'creation must use the guarded port check')
assert.match(
  portSource,
  /catch \(error\) \{[\s\S]*setPortStatus\(labels\.portCheckFailed\)[\s\S]*addRuntimeWarning[\s\S]*return false/,
  'instance creation must stop and warn when port validation cannot run',
)
assert.match(runtimeEventsSource, /delete lastProgressUpdate\[taskId\]/, 'terminal download events must clear progress throttling state')
const removeManagerFileSource = downloadSource.slice(
  downloadSource.indexOf('fn remove_manager_file'),
  downloadSource.indexOf('fn cleanup_requested'),
)
assert.match(removeManagerFileSource, /update_download_state/, 'paused task cancellation must remove persisted queue state')
assert.match(removeManagerFileSource, /update_inflight_state/, 'paused task cancellation must remove crash-recovery state')
assert.match(
  downloadSource,
  /remove_manager_file\(&state, &task_id\)\?;[\s\S]*emit\("download-removed"/,
  'the backend must emit removal only after durable task cleanup succeeds',
)
const cancelCleanupSource = downloadSource.slice(
  downloadSource.indexOf('pub async fn cancel_and_cleanup_download'),
  downloadSource.indexOf('// HuggingFace data structures and browse.'),
)
assert.doesNotMatch(
  cancelCleanupSource,
  /file_path|frontend_path/,
  'paused task cancellation must derive cleanup paths from registered backend state',
)
assert.doesNotMatch(
  downloadSliceSource,
  /cancel_and_cleanup_download'[^]*filePath/,
  'the frontend must not submit a locally reconstructed path for paused task cancellation',
)
const cancelPersistedSource = downloadManagerSource.slice(
  downloadManagerSource.indexOf('const handleCancelPersisted'),
  downloadManagerSource.indexOf('const taskLocalPath'),
)
assert.doesNotMatch(cancelPersistedSource, /status: 'cancelled'/, 'the frontend must not hide a paused task before backend confirmation')
assert.match(telemetrySource, /completed_at = inference_requests\.completed_at/, 'log replay must preserve the original completion time')
assert.match(downloadBrowseSource, /useAppStore\.setState\(state =>/, 'local file discovery must merge into the latest download state')
assert.match(downloadBrowseSource, /latest\.updatedAt[\s\S]*browseStartedAt/, 'local discovery must not overwrite concurrent progress')
assert.doesNotMatch(bigScreenSource, /const loadInitialData = useAppStore/, 'wallboard must not start a duplicate bootstrap scan')
