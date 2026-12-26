const childProcess = require('node:child_process')
const crypto = require('node:crypto')
const fs = require('node:fs')
const http = require('node:http')
const net = require('node:net')
const os = require('node:os')
const path = require('node:path')
const assert = require('node:assert/strict')

const sleep = (milliseconds) => new Promise(resolve => setTimeout(resolve, milliseconds))

function stablePathHash(value) {
  let hash = 0xcbf29ce484222325n
  for (const byte of Buffer.from(value, 'utf8')) {
    hash ^= BigInt(byte)
    hash = BigInt.asUintN(64, hash * 0x100000001b3n)
  }
  return hash.toString(16).padStart(16, '0')
}

function endpointSuffix(token) {
  return crypto.createHash('sha256').update(token, 'utf8').digest('hex').slice(0, 32)
}

function unixSocketPathFits(endpoint) {
  return Buffer.byteLength(endpoint, 'utf8') <= 90
}

function runtimeEndpoint(dataDir, token) {
  const suffix = endpointSuffix(token)
  if (process.platform === 'win32') {
    return `\\\\.\\pipe\\llama-server-manager-runtime-${suffix}`
  }
  const preferred = path.join(dataDir, 'runtime', `control-${suffix}.sock`)
  const dataHash = stablePathHash(dataDir)
  if (unixSocketPathFits(preferred)) return preferred
  const fallback = path.join(
    os.tmpdir(),
    `llama-server-manager-${dataHash}`,
    `control-${suffix}.sock`,
  )
  return unixSocketPathFits(fallback)
    ? fallback
    : path.join('/tmp', `llama-server-manager-${dataHash}`, `control-${suffix}.sock`)
}

function debugExecutable() {
  const executable = process.platform === 'win32'
    ? 'llama-server-manager.exe'
    : 'llama-server-manager'
  const target = process.env.CARGO_TARGET_DIR || path.resolve(__dirname, '..', 'src-tauri', 'target')
  return path.resolve(target, 'debug', executable)
}

async function readToken(dataDir) {
  const tokenPath = path.join(dataDir, 'runtime', 'control-token')
  for (let attempt = 0; attempt < 160; attempt += 1) {
    try {
      // The host creates the file before writing it. An empty read would
      // permanently select the wrong endpoint for the rest of this test.
      const token = fs.readFileSync(tokenPath, 'utf8').trim()
      if (token.length >= 32) return token
    } catch {
      // The runtime may still be starting.
    }
    await sleep(50)
  }
  throw new Error(`runtime control token was not ready at ${tokenPath}`)
}

async function request(endpoint, token, command, requestId) {
  const body = Buffer.from(JSON.stringify({
    protocol_version: 1,
    request_id: requestId,
    token,
    command,
  }))
  const frame = Buffer.allocUnsafe(body.length + 4)
  frame.writeUInt32LE(body.length, 0)
  body.copy(frame, 4)

  for (let attempt = 0; attempt < 80; attempt += 1) {
    try {
      return await new Promise((resolve, reject) => {
        const socket = net.createConnection(endpoint)
        const chunks = []
        socket.once('connect', () => socket.write(frame))
        socket.on('data', chunk => chunks.push(chunk))
        socket.once('error', reject)
        socket.once('end', () => {
          const response = Buffer.concat(chunks)
          if (response.length < 4) {
            reject(new Error('runtime service returned a truncated response'))
            return
          }
          const length = response.readUInt32LE(0)
          if (response.length < length + 4) {
            reject(new Error('runtime service returned an incomplete response frame'))
            return
          }
          resolve(JSON.parse(response.subarray(4, length + 4).toString('utf8')))
        })
      })
    } catch (error) {
      if (attempt === 79) {
        throw new Error(`runtime request ${requestId} (${command.command}) failed after 80 attempts`, { cause: error })
      }
      await sleep(50)
    }
  }
  throw new Error('runtime request retry loop exhausted')
}

async function waitForExit(child, timeoutMs) {
  if (child.exitCode !== null) return child.exitCode
  return Promise.race([
    new Promise(resolve => child.once('exit', code => resolve(code))),
    sleep(timeoutMs).then(() => null),
  ])
}

function spawnRuntime(executable, dataDir) {
  const child = childProcess.spawn(
    executable,
    ['--runtime-service', '--runtime-data-dir', dataDir],
    {
      stdio: ['ignore', 'ignore', 'pipe'],
      windowsHide: true,
      env: { ...process.env, LSM_RUNTIME_TEST_LOGIN_REGISTERED: '1' },
    },
  )
  const stderr = []
  child.stderr.on('data', chunk => stderr.push(chunk))
  child.runtimeStderr = () => Buffer.concat(stderr).toString('utf8').trim()
  return child
}

function testLaunchSpec(dataDir, backendPort) {
  const command = process.platform === 'win32'
    ? [process.env.ComSpec || 'C:\\Windows\\System32\\cmd.exe', '/D', '/S', '/C', 'ping -n 120 127.0.0.1 >NUL']
    : ['/bin/sleep', '120']
  command[0] = fs.realpathSync(command[0])
  return {
    instance_id: 'runtime-smoke-instance',
    config: {
      name: 'Runtime IPC smoke instance',
      alias: 'runtime-smoke-model',
      host: '127.0.0.1',
      port: backendPort,
    },
    engine_backend: 'test',
    command,
    command_display: command.join(' '),
    executable_sha256: crypto.createHash('sha256').update(fs.readFileSync(command[0])).digest('hex'),
    workload: 'inference',
    working_directory: dataDir,
  }
}

function crashingLaunchSpec(dataDir, backendPort) {
  const command = process.platform === 'win32'
    ? [process.env.ComSpec || 'C:\\Windows\\System32\\cmd.exe', '/D', '/S', '/C', 'ping -n 2 127.0.0.1 >NUL & exit /B 1']
    : ['/bin/sh', '-c', 'sleep 0.2; exit 1']
  command[0] = fs.realpathSync(command[0])
  return {
    ...testLaunchSpec(dataDir, backendPort),
    command,
    command_display: command.join(' '),
    executable_sha256: crypto.createHash('sha256').update(fs.readFileSync(command[0])).digest('hex'),
  }
}

async function waitForRuntimeError(endpoint, token, expectedError, requestPrefix) {
  let status
  for (let attempt = 0; attempt < 120; attempt += 1) {
    status = await request(
      endpoint,
      token,
      { command: 'get_status' },
      `${requestPrefix}-${attempt}`,
    )
    if (status.reply?.payload?.last_error === expectedError) return status
    await sleep(50)
  }
  throw new Error(`runtime did not report ${expectedError}: ${JSON.stringify(status)}`)
}

function listen(server, port = 0) {
  return new Promise((resolve, reject) => {
    server.once('error', reject)
    server.listen(port, '127.0.0.1', () => {
      server.removeListener('error', reject)
      resolve(server.address().port)
    })
  })
}

function closeServer(server) {
  if (!server.listening) return Promise.resolve()
  return new Promise(resolve => server.close(resolve))
}

function assertPersistedRouterUsage(dataDir) {
  const database = path.join(dataDir, 'router-usage.db')
  assert.equal(fs.readFileSync(database).subarray(0, 16).toString('utf8'), 'SQLite format 3\0')
  // A clean process handoff may leave committed pages in WAL. Check both files;
  // the storage unit tests separately verify the relational totals and replay.
  const pages = Buffer.concat([database, `${database}-wal`]
    .filter(file => fs.existsSync(file)).map(file => fs.readFileSync(file)))
  assert.ok(pages.includes(Buffer.from('"keyId":"runtime-smoke-client"')), 'background routing must persist caller identity')
  assert.ok(pages.includes(Buffer.from('"input":10,"output":2')), 'background routing must persist reported usage')
  assert.equal(pages.includes(Buffer.from('runtime-smoke-proxy-key')), false, 'usage must not contain API key secrets')
}

async function reserveLoopbackPort() {
  const server = net.createServer()
  const port = await listen(server)
  await closeServer(server)
  return port
}

async function httpRequest(port, pathname, { method = 'GET', headers = {}, body = '' } = {}) {
  let lastError
  for (let attempt = 0; attempt < 80; attempt += 1) {
    try {
      return await new Promise((resolve, reject) => {
        const request = http.request({
          host: '127.0.0.1',
          port,
          path: pathname,
          method,
          headers,
        }, response => {
          const chunks = []
          response.on('data', chunk => chunks.push(chunk))
          response.once('end', () => resolve({
            status: response.statusCode,
            body: Buffer.concat(chunks).toString('utf8'),
          }))
        })
        request.setTimeout(2_000, () => request.destroy(new Error('HTTP request timed out')))
        request.once('error', reject)
        if (body) request.write(body)
        request.end()
      })
    } catch (error) {
      lastError = error
      await sleep(50)
    }
  }
  throw lastError || new Error('HTTP request retry loop exhausted')
}

function pidIsAlive(pid) {
  try {
    process.kill(pid, 0)
    return true
  } catch {
    return false
  }
}

function terminatePid(pid) {
  if (!pidIsAlive(pid)) return
  if (process.platform === 'win32') {
    childProcess.spawnSync('taskkill', ['/F', '/T', '/PID', String(pid)], {
      stdio: 'ignore',
      windowsHide: true,
    })
    return
  }
  try {
    process.kill(pid, 'SIGKILL')
  } catch {
    // The process may have exited between the liveness check and the signal.
  }
}

async function verifyCheckpointRecovery(endpoint, token, dataDir, launchedPids) {
  const instanceId = 'checkpoint-recovery-fixture'
  const port = await reserveLoopbackPort()
  const instanceRoot = path.join(dataDir, 'kv-checkpoints', instanceId)
  const scratch = path.join(instanceRoot, 'scratch')
  const eventsPath = path.join(dataDir, 'checkpoint-fixture-events.jsonl')
  const fixturePath = path.join(dataDir, 'checkpoint-fixture.cjs')
  fs.writeFileSync(fixturePath, `
const fs = require('node:fs')
const http = require('node:http')
const [port, eventsPath] = process.argv.slice(2)
const log = event => fs.appendFileSync(eventsPath, JSON.stringify({ pid: process.pid, event }) + '\\n')
let poisoned = false
log('start')
http.createServer((request, response) => {
  request.resume()
  request.on('end', () => {
    response.setHeader('content-type', 'application/json')
    const url = new URL(request.url, 'http://localhost')
    if (url.searchParams.get('action') === 'restore') {
      poisoned = true
      log('restore')
      response.statusCode = 400
      response.end('{"error":"partial state load failed"}')
    } else if (url.searchParams.has('action')) {
      log(url.searchParams.get('action'))
      response.end('{}') // erase would succeed without fixing poisoned state
    } else if (url.pathname === '/slots') {
      response.end('[{"id":0,"n_ctx":4096,"is_processing":false}]')
    } else if (url.pathname === '/health') {
      response.end('{"status":"ok"}')
    } else if (url.pathname === '/completion') {
      response.end(JSON.stringify({ content: poisoned ? '' : 'clean response', pid: process.pid }))
    } else {
      response.end('{}')
    }
  })
}).listen(Number(port), '127.0.0.1')
`, 'utf8')
  const modelPath = path.join(dataDir, 'checkpoint-fixture-model.gguf')
  fs.writeFileSync(modelPath, 'isolated fixture model identity', { mode: 0o600, flag: 'wx' })
  const inputSpec = {
    ...testLaunchSpec(dataDir, port), instance_id: instanceId,
    config: {
      ...testLaunchSpec(dataDir, port).config,
      parallel: 1,
      model_path: modelPath,
      kv_checkpoint: { enabled: true, auto_save: true, auto_restore: true,
        storage_limit_gib: 1, minimum_prompt_tokens: 1 },
    },
    command: [fs.realpathSync(process.execPath), fixturePath, String(port), eventsPath, '--slot-save-path', scratch],
  }
  inputSpec.executable_sha256 = crypto.createHash('sha256').update(fs.readFileSync(inputSpec.command[0])).digest('hex')
  inputSpec.command_display = inputSpec.command.join(' ')
  fs.writeFileSync(path.join(dataDir, 'checkpoint-spec-input.json'), JSON.stringify(inputSpec), { mode: 0o600, flag: 'wx' })
  // Generate the current contract with production Rust serialization/hashing.
  // The exporter exists only in the test binary, never in the shipped runtime.
  await new Promise((resolve, reject) => childProcess.execFile('cargo', [
    'test', '--manifest-path', 'src-tauri/Cargo.toml', '--locked', '--bin', 'llama-server-manager',
    'runtime_service::supervisor::tests::export_checkpoint_recovery_fixture', '--', '--ignored', '--exact',
  ], {
    cwd: path.resolve(__dirname, '..'), windowsHide: true, timeout: 180_000, maxBuffer: 8 * 1024 * 1024,
    env: { ...process.env, LSM_CHECKPOINT_FIXTURE_DIRECTORY: dataDir },
  }, (error, stdout, stderr) => error
    ? reject(new Error(`checkpoint fixture export failed: ${stdout}\n${stderr}`, { cause: error })) : resolve()))
  const spec = JSON.parse(fs.readFileSync(path.join(dataDir, 'checkpoint-spec-output.json'), 'utf8'))
  const fingerprint = spec.checkpoint.fingerprint
  const generationId = crypto.randomUUID()
  const generation = path.join(instanceRoot, fingerprint.digest, 'generations', generationId)
  fs.mkdirSync(generation, { recursive: true, mode: 0o700 })
  const payload = Buffer.from('a valid file whose restore poisons the engine')
  fs.writeFileSync(path.join(generation, 'slot-0.bin'), payload, { mode: 0o600 })
  fs.writeFileSync(path.join(generation, 'manifest.json'), JSON.stringify({
    schemaVersion: 1, stateFormat: 'llama.cpp-slot-state', generationId, instanceId,
    fingerprint, createdAt: new Date().toISOString(),
    slots: [{ id: 0, filename: 'slot-0.bin', promptTokens: 512, bytes: payload.length,
      sha256: crypto.createHash('sha256').update(payload).digest('hex') }],
  }), { mode: 0o600 })
  const started = await request(endpoint, token, { command: 'start_instance', payload: { spec } }, 'checkpoint-start')
  assert.equal(started.reply?.result, 'instance', JSON.stringify(started))
  const oldPid = started.reply.payload.pid
  launchedPids.add(oldPid)
  let recovered
  for (let attempt = 0; attempt < 160; attempt += 1) {
    const reply = await request(endpoint, token, { command: 'get_status' }, `checkpoint-status-${attempt}`)
    const state = reply.reply?.payload
    const running = state?.running?.[instanceId]
    if (running) launchedPids.add(running.pid)
    const checkpoint = state?.checkpoints?.[instanceId]
    if (running?.pid === oldPid) assert.equal(checkpoint?.routable, false,
      `restore candidate PID became routable: ${JSON.stringify(checkpoint)}`)
    if (running?.pid !== oldPid && checkpoint?.phase === 'ready_cold') {
      recovered = { running, checkpoint }
      break
    }
    await sleep(100)
  }
  assert.ok(recovered?.running, 'failed restore did not recover into a fresh process')
  assert.equal(pidIsAlive(oldPid), false, 'old process survived recovery')
  assert.equal(recovered.checkpoint.reason_code, 'cold_after_restore_failure')
  assert.equal(recovered.checkpoint.routable, true)
  const result = await httpRequest(port, '/completion', { method: 'POST', body: '{}' })
  assert.equal(JSON.parse(result.body).content, 'clean response')
  const events = fs.readFileSync(eventsPath, 'utf8').trim().split('\n').map(line => JSON.parse(line))
  assert.deepEqual(events.map(value => value.event), ['start', 'restore', 'start'], 'recovery must not erase, save poisoned state, or restore twice')
  assert.ok(fs.existsSync(path.join(generation, 'restore-rejected.json')))
  const persisted = JSON.parse(fs.readFileSync(path.join(dataDir, 'runtime', 'runtime-state.json'), 'utf8'))
  assert.equal(persisted.desired_instances[instanceId].config.kv_checkpoint.auto_restore, true)
  // Ordinary stop still follows the user's save policy; make this fixture ineligible
  // for saving by leaving its idle slot below the minimum prompt threshold.
  const stopped = await request(endpoint, token, { command: 'stop_instance', payload: { instance_id: instanceId } }, 'checkpoint-stop')
  assert.equal(stopped.reply?.result, 'ack', JSON.stringify(stopped))
  assert.equal(pidIsAlive(recovered.running.pid), false)
  launchedPids.delete(oldPid)
  launchedPids.delete(recovered.running.pid)
  console.log('Checkpoint recovery replaced the poisoned PID before routing and preserved auto-restore policy.')
}

async function main() {
  const builtExecutable = debugExecutable()
  // Optionally exercise an actual upgrade. Only the old daemon uses this
  // binary; the replacement always runs the newly built Manager.
  const previous = process.env.LSM_TEST_PREVIOUS_RUNTIME_EXE
  if (previous && (!path.isAbsolute(previous) || !fs.statSync(previous).isFile())) {
    throw new Error('LSM_TEST_PREVIOUS_RUNTIME_EXE must name an existing absolute executable')
  }
  if (!fs.existsSync(builtExecutable)) {
    throw new Error(`debug runtime executable is missing: ${builtExecutable}; run cargo build first`)
  }
  const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'lsm-runtime-smoke-'))
  let executable = builtExecutable
  if (process.platform === 'win32') {
    executable = path.join(dataDir, 'runtime-hosts', 'slot-0', 'lsm-runtime-host.exe')
    fs.mkdirSync(path.dirname(executable), { recursive: true })
    fs.copyFileSync(builtExecutable, executable)
  }
  let finishStream
  let forwardedRequests = 0
  let inferenceStage = 'idle'
  let inferenceStageStarted = Date.now()
  const backend = http.createServer((request, response) => {
    const chunks = []
    request.on('data', chunk => chunks.push(chunk))
    request.once('end', () => {
      response.setHeader('content-type', 'application/json')
      if (request.url === '/health') {
        response.end('{"status":"ok"}')
      } else if (request.url === '/v1/models') {
        response.end('{"object":"list","data":[{"id":"runtime-smoke-model"}]}')
      } else if (request.url === '/metrics') {
        response.setHeader('content-type', 'text/plain')
        response.end('')
      } else if (request.url === '/slots') {
        const elapsed = Math.max(0, Date.now() - inferenceStageStarted) / 1000
        response.end(JSON.stringify(inferenceStage === 'idle' ? [] : [{
          id: 0, id_task: 42, is_processing: true, n_ctx: 131072,
          n_prompt_tokens_processed: inferenceStage === 'prefill' ? Math.floor(elapsed * 1000) + 1 : 50000,
          n_prompt_tokens_cache: 60000,
          next_token: [{ n_decoded: inferenceStage === 'decode' ? Math.floor(elapsed * 20) + 1 : 0 }],
        }]))
      } else if (request.url === '/v1/chat/completions') {
        forwardedRequests += 1
        if (JSON.parse(Buffer.concat(chunks).toString()).stream) {
          response.setHeader('content-type', 'text/event-stream')
          response.write('data: {"id":"live-handoff","choices":[{"delta":{"content":"before"}}]}\n\n')
          finishStream = () => response.end('data: {"id":"live-handoff","choices":[{"delta":{"content":"after"}}]}\n\ndata: [DONE]\n\n')
          return
        }
        response.end('{"id":"runtime-smoke-response","model":"runtime-smoke-model","choices":[],"usage":{"prompt_tokens":10,"completion_tokens":2}}')
      } else {
        response.statusCode = 404
        response.end('{"error":"not found"}')
      }
    })
  })
  const grantDir = path.join(dataDir, 'configs')
  fs.mkdirSync(grantDir, { recursive: true })
  // Resolve the executable before its parent: /bin/sleep may link outside /bin.
  const engineRoots = [...new Set([
    process.execPath,
    testLaunchSpec(dataDir, 0).command[0],
    crashingLaunchSpec(dataDir, 0).command[0],
  ].map(executable => path.dirname(fs.realpathSync(executable))))]
  fs.writeFileSync(path.join(grantDir, 'authorized-paths.json'), JSON.stringify({ engine_roots: engineRoots }))
  const backendPort = await listen(backend)
  const proxyPort = await reserveLoopbackPort()
  const proxyBlocker = net.createServer()
  const launchedPids = new Set()
  const contenders = Array.from({ length: 4 }, () => spawnRuntime(previous || executable, dataDir))
  const serviceProcesses = new Set(contenders)
  let service = contenders[0]

  try {
    const token = await readToken(dataDir)
    const endpoint = runtimeEndpoint(dataDir, token)
    const unauthorized = await request(
      endpoint,
      'invalid-runtime-token-value',
      { command: 'ping' },
      'unauthorized',
    )
    if (unauthorized.error !== 'unauthorized') {
      throw new Error(`runtime authentication was not enforced: ${JSON.stringify(unauthorized)}`)
    }

    const status = await request(endpoint, token, { command: 'get_status' }, 'status')
    if (status.reply?.result !== 'status'
      || status.reply.payload?.protocol_version !== 1
      || status.reply.payload?.service_pid <= 0
      || !status.reply.payload?.capabilities?.includes('background_detach_v1')
      || !status.reply.payload?.capabilities?.includes('config_sync_ack_v1')
      || !status.reply.payload?.capabilities?.includes('runtime_error_ack_v1')
      || !status.reply.payload?.capabilities?.includes('kv_checkpoint_v5_unverified_reuse')
      || !status.reply.payload?.capabilities?.includes('router_usage_v6')
      || !status.reply.payload?.capabilities?.includes('router_listener_no_inherit_v2_authorized_replay')
      || typeof status.reply.payload?.checkpoints !== 'object') {
      throw new Error(`runtime status is invalid: ${JSON.stringify(status)}`)
    }
    service = contenders.find(candidate => candidate.pid === status.reply.payload.service_pid)
    if (!service) {
      throw new Error('neither simultaneous runtime contender owns the control endpoint')
    }
    const duplicates = contenders.filter(candidate => candidate !== service)
    const duplicateExitCodes = await Promise.all(
      duplicates.map(candidate => waitForExit(candidate, 10_000)),
    )
    const failedDuplicateIndex = duplicateExitCodes.findIndex(code => code !== 0)
    if (failedDuplicateIndex !== -1) {
      const duplicate = duplicates[failedDuplicateIndex]
      throw new Error(`duplicate runtime contender exited with code ${duplicateExitCodes[failedDuplicateIndex]}: ${duplicate.runtimeStderr()}`)
    }

    const launchSpec = testLaunchSpec(dataDir, backendPort)
    const proxyConfig = {
      enabled: true,
      host: '127.0.0.1',
      port: proxyPort,
      api_keys: [{
        id: 'runtime-smoke-client',
        name: 'Runtime smoke client',
        key: 'runtime-smoke-proxy-key',
        enabled: true,
        scopes: ['inference', 'discovery'],
        requests_per_minute: 0,
      }],
      default_instance_id: launchSpec.instance_id,
      routes: [{
        id: 'runtime-smoke-route',
        enabled: true,
        model_alias: 'runtime-smoke-model',
        target_instance_id: launchSpec.instance_id,
        priority: 0,
      }],
      runtime_service_enabled: true,
    }
    const initialRevision = Date.now()
    const synced = await request(
      endpoint,
      token,
      {
        command: 'sync_config',
        payload: {
          revision: initialRevision,
          proxy_config: proxyConfig,
          instances: { [launchSpec.instance_id]: launchSpec.config },
        },
      },
      'sync-config',
    )
    if (synced.reply?.result !== 'ack') {
      throw new Error(`runtime configuration sync failed: ${JSON.stringify(synced)}`)
    }

    // Start the listener before spawning a managed process: on Windows an
    // inheritable listener survives router stop for as long as that child lives.
    const proxyStarted = await request(endpoint, token, { command: 'start_proxy' }, 'start-proxy')
    assert.equal(proxyStarted.reply?.payload?.running, true, JSON.stringify(proxyStarted))
    assert.equal((await httpRequest(proxyPort, '/health')).status, 401)

    const started = await request(
      endpoint,
      token,
      { command: 'start_instance', payload: { spec: launchSpec } },
      'start-instance',
    )
    if (started.reply?.result !== 'instance' || started.reply.payload?.pid <= 0) {
      throw new Error(`runtime instance start failed: ${JSON.stringify(started)}`)
    }
    const firstInstancePid = started.reply.payload.pid
    launchedPids.add(firstInstancePid)
    const legacyCheckpointStatus = await request(
      endpoint,
      token,
      { command: 'get_status' },
      'legacy-checkpoint-status',
    )
    if (legacyCheckpointStatus.reply?.payload?.checkpoints?.[launchSpec.instance_id]?.phase !== 'disabled') {
      throw new Error(`legacy launch did not fail open with checkpoints disabled: ${JSON.stringify(legacyCheckpointStatus)}`)
    }

    const waitForInference = async (predicate, label) => {
      let observed
      for (let attempt = 0; attempt < 100; attempt += 1) {
        const response = await request(endpoint, token, { command: 'get_status' }, `inference-${label}-${attempt}`)
        observed = response.reply?.payload?.monitoring?.[launchSpec.instance_id]?.inference
        if (observed && predicate(observed)) return observed
        await sleep(200)
      }
      throw new Error(`Inference ${label} did not converge: ${JSON.stringify(observed)}`)
    }
    inferenceStage = 'prefill'
    inferenceStageStarted = Date.now()
    const prefill = await waitForInference(value => value.prefill.state === 'live', 'prefill')
    assert.ok(prefill.prefill.value > 700 && prefill.prefill.value < 1300, JSON.stringify(prefill))
    assert.equal(prefill.decode.value, 0)
    assert.equal(prefill.tasks[0].prefillAverage, null, 'slot observations cannot invent phase averages')
    assert.equal(prefill.tasks[0].cachedTokens, 60000)

    // The display path must work without polling full status or a session DB.
    // A fresh slot observation should cross the bridge in less than a second.
    const checkLive = async (phase, low, high) => {
      const ticks = []
      let hasAverage = phase !== 'decode'
      let hasFreshPair = false
      for (let i = 0; i < 28; i++) {
        const packet = await request(endpoint, token, { command: 'live_rates' }, 'pulse-' + phase + i)
        assert.equal(packet.reply?.result, 'live_rates')
        const row = packet.reply.payload.find(v => v.instanceId === launchSpec.instance_id)
        const rate = row?.inference?.[phase]
        if (rate?.source === 'slots' && rate.value > low && rate.value < high) {
          assert.equal(row.pid, firstInstancePid)
          assert.ok(!('system' in row), 'no system sampler or full status on the rapid path')
          if (phase === 'decode') {
            const task = row.inference.tasks[0]
            // Slot deltas are available before the cumulative estimate has
            // its required 950 ms of decode history. Require both by the deadline.
            if (task.decodeAverage != null) {
              assert.equal(task.decodeAverageEstimated, true)
              assert.ok(task.decodeAverage > low && task.decodeAverage < high)
              hasAverage = true
            } else {
              assert.ok(!task.decodeAverageEstimated && !hasAverage, 'decode estimate disappeared')
            }
          }
          const prior = ticks.at(-1)
          if (prior != null && rate.sampledAt > prior && rate.sampledAt - prior < 900) hasFreshPair = true
          if (rate.sampledAt !== prior) ticks.push(rate.sampledAt)
          if (hasFreshPair && hasAverage) break
        }
        await sleep(180)
      }
      assert.ok(hasFreshPair, phase + ' did not get fresh subsecond samples: ' + ticks)
      assert.ok(hasAverage, 'decode did not report a cumulative estimate: ' + ticks)
    }
    if (!previous) {
      assert.ok(status.reply.payload.capabilities.includes('live_rates_v5'))
      await checkLive('prefill', 700, 1300)
    }

    for (let cycle = 0; cycle < 5; cycle += 1) {
      const stopped = await request(endpoint, token, { command: 'stop_proxy' }, `stop-proxy-${cycle}`)
      assert.equal(stopped.reply?.payload?.running, false, JSON.stringify(stopped))
      assert.equal(pidIsAlive(firstInstancePid), true, 'router stop must keep its managed instance alive')

      // No delay or retry: a successful stop must release the actual TCP port,
      // rather than just change the reported status. This failed with EADDRINUSE.
      const releasedPort = net.createServer()
      try {
        await listen(releasedPort, proxyPort)
      } finally {
        await closeServer(releasedPort)
      }
      const restarted = await request(endpoint, token, { command: 'start_proxy' }, `restart-proxy-${cycle}`)
      assert.equal(restarted.reply?.payload?.running, true, JSON.stringify(restarted))
      assert.equal((await httpRequest(proxyPort, '/health')).status, 401)
      const liveStatus = await request(endpoint, token, { command: 'get_status' }, `restart-status-${cycle}`)
      assert.equal(liveStatus.reply?.payload?.running?.[launchSpec.instance_id]?.pid, firstInstancePid,
        'router restart must not restart the managed instance')
    }
    const unauthorizedProxy = await httpRequest(proxyPort, '/health')
    if (unauthorizedProxy.status !== 401) {
      throw new Error(`runtime routing authentication was not enforced: ${JSON.stringify(unauthorizedProxy)}`)
    }
    const routedBeforeUpgrade = await httpRequest(proxyPort, '/v1/chat/completions', {
      method: 'POST',
      headers: {
        authorization: 'Bearer runtime-smoke-proxy-key',
        'content-type': 'application/json',
      },
      body: JSON.stringify({ model: 'runtime-smoke-model', messages: [] }),
    })
    if (routedBeforeUpgrade.status !== 200 || !routedBeforeUpgrade.body.includes('runtime-smoke-response')) {
      throw new Error(`runtime did not forward the pre-upgrade request: ${JSON.stringify(routedBeforeUpgrade)}`)
    }

    const beforeMismatch = (await request(endpoint, token, { command: 'get_status' }, 'before-mismatch')).reply.payload
    const rejectedDetach = await request(endpoint, token, {
      command: 'prepare_background_detach',
      payload: {
        revision: initialRevision + 1, proxy_config: proxyConfig, instances: { [launchSpec.instance_id]: launchSpec.config },
        expected_running: { [launchSpec.instance_id]: { ...started.reply.payload, start_time: started.reply.payload.start_time + 1 } },
      },
    }, 'detach-with-obsolete-process-identity')
    assert.ok(rejectedDetach.error)
    const afterMismatch = (await request(endpoint, token, { command: 'get_status' }, 'after-mismatch')).reply.payload
    assert.equal(afterMismatch.background_enabled, beforeMismatch.background_enabled)
    assert.equal(afterMismatch.running[launchSpec.instance_id].pid, firstInstancePid)
    assert.equal(afterMismatch.proxy.running, true)

    const detached = await request(
      endpoint,
      token,
      {
        command: 'prepare_background_detach',
        payload: {
          revision: initialRevision + 1,
          proxy_config: proxyConfig,
          instances: { [launchSpec.instance_id]: launchSpec.config },
          expected_running: { [launchSpec.instance_id]: started.reply.payload },
        },
      },
      'prepare-background-detach',
    )
    if (detached.reply?.result !== 'status'
      || detached.reply.payload?.background_enabled !== true
      || detached.reply.payload?.registered_for_login !== true
      || detached.reply.payload?.proxy?.running !== true
      || detached.reply.payload?.running?.[launchSpec.instance_id]?.pid !== firstInstancePid) {
      throw new Error(`runtime background handoff verification failed: ${JSON.stringify(detached)}`)
    }

    // No GUI process sends a heartbeat in this phase. Surviving a watchdog
    // interval proves that the verified detach flag, not the tray process,
    // owns the runtime lifetime.
    await sleep(21_500)
    const detachedStatus = await request(endpoint, token, { command: 'get_status' }, 'detached-status')
    if (!pidIsAlive(service.pid)
      || detachedStatus.reply?.payload?.running?.[launchSpec.instance_id]?.pid !== firstInstancePid
      || detachedStatus.reply?.payload?.proxy?.running !== true) {
      throw new Error(`runtime did not survive GUI heartbeat expiry: ${JSON.stringify(detachedStatus)}`)
    }
    const routedWhileDetached = await httpRequest(proxyPort, '/v1/chat/completions', {
      method: 'POST',
      headers: {
        authorization: 'Bearer runtime-smoke-proxy-key',
        'content-type': 'application/json',
      },
      body: JSON.stringify({ model: 'runtime-smoke-model', messages: [] }),
    })
    if (routedWhileDetached.status !== 200 || !routedWhileDetached.body.includes('runtime-smoke-response')) {
      throw new Error(`detached runtime stopped forwarding requests: ${JSON.stringify(routedWhileDetached)}`)
    }
    const detachedInference = await waitForInference(value => value.prefill.state === 'live', 'detached-prefill')
    assert.ok(detachedInference.prefill.value > 700)
    inferenceStage = 'decode'
    inferenceStageStarted = Date.now()
    const decode = await waitForInference(value => value.decode.state === 'live' && value.decode.value > 0, 'decode')
    assert.equal(decode.prefill.value, 0, 'prefill must end before the delayed n_gen log arrives')
    assert.equal(decode.tasks[0].phase, 'decode')
    if (!previous) await checkLive('decode', 12, 28)

    const liveHandoff = (status.reply.payload.capabilities || []).includes('live_desktop_upgrade_v1')
    if (!previous) assert.ok(liveHandoff, 'current runtime must advertise live upgrades')
    if (liveHandoff) {
      const response = await fetch(`http://127.0.0.1:${proxyPort}/v1/chat/completions`, {
        method: 'POST',
        headers: { authorization: 'Bearer runtime-smoke-proxy-key', 'content-type': 'application/json' },
        body: JSON.stringify({ model: 'runtime-smoke-model', messages: [{ role: 'user', content: 'handoff' }], stream: true }),
        signal: AbortSignal.timeout(15000),
      })
      assert.equal(response.status, 200)
      const reader = response.body.getReader()
      let text = ''
      while (!text.includes('before')) {
        const part = await reader.read()
        assert.equal(part.done, false, 'upstream stream ended before handoff')
        text += Buffer.from(part.value).toString()
      }
      assert.equal((await request(endpoint, token, { command: 'prepare_live_upgrade' }, 'live-prepare')).reply.result, 'ack')
      const retained = (await request(endpoint, token, { command: 'retire_if_idle' }, 'live-retire')).reply.payload
      assert.equal(retained.running[launchSpec.instance_id].pid, firstInstancePid)
      assert.equal(retained.live_upgrade_pending, true)
      assert.equal(retained.service_pid, service.pid)
      finishStream()
      finishStream = undefined
      for (;;) {
        const part = await reader.read()
        if (part.done) break
        text += Buffer.from(part.value).toString()
      }
      assert.match(text, /after[\s\S]*\[DONE\]/)
      assert.equal((await request(endpoint, token, { command: 'cancel_live_upgrade' }, 'live-cancel')).reply.result, 'ack')
      assert.equal((await request(endpoint, token, { command: 'get_status' }, 'live-cancelled')).reply.payload.live_upgrade_pending, false)
    }
    const upgradeShutdown = await request(
      endpoint,
      token,
      { command: 'shutdown', payload: { stop_instances: false } },
      'upgrade-shutdown',
    )
    if (upgradeShutdown.reply?.result !== 'ack') {
      throw new Error(`runtime upgrade shutdown failed: ${JSON.stringify(upgradeShutdown)}`)
    }
    const firstExitCode = await waitForExit(service, 10_000)
    if (firstExitCode !== 0) {
      throw new Error(`first runtime service exited with code ${firstExitCode}`)
    }
    assertPersistedRouterUsage(dataDir)
    if (pidIsAlive(firstInstancePid)) {
      throw new Error('runtime upgrade left the old supervised child process alive')
    }
    launchedPids.delete(firstInstancePid)

    await listen(proxyBlocker, proxyPort)
    const runtimeStatePath = path.join(dataDir, 'runtime', 'runtime-state.json')
    fs.writeFileSync(runtimeStatePath, '{corrupt-runtime-state', 'utf8')
    service = spawnRuntime(executable, dataDir)
    serviceProcesses.add(service)
    let restored = await request(endpoint, token, { command: 'get_status' }, 'restored-status')
    const restoredInstance = restored.reply?.payload?.running?.['runtime-smoke-instance']
    if (!restoredInstance?.pid || restoredInstance.pid === firstInstancePid) {
      throw new Error(`runtime did not restore the desired instance under fresh supervision: ${JSON.stringify(restored)}`)
    }
    JSON.parse(fs.readFileSync(runtimeStatePath, 'utf8'))
    launchedPids.add(restoredInstance.pid)
    const restoredInference = await waitForInference(value => value.decode.state === 'live' && value.decode.value > 0, 'restored-decode')
    assert.ok(restoredInference.decode.value < 30, 'restoration must not count previously generated tokens as new work')
    inferenceStage = 'idle'
    const idleInference = await waitForInference(value => value.decode.state === 'idle', 'idle')
    assert.equal(idleInference.prefill.value, 0)
    assert.equal(idleInference.decode.value, 0)
    if (restored.reply?.payload?.proxy?.running !== false) {
      throw new Error(`runtime ignored the occupied routing port during recovery: ${JSON.stringify(restored)}`)
    }
    assert.match(restored.reply.payload.last_error, /failed to (restore|restart) routing service:/)
    assert.equal(restored.reply.payload.proxy.last_error, restored.reply.payload.last_error)
    await closeServer(proxyBlocker)
    for (let attempt = 0; attempt < 80; attempt += 1) {
      restored = await request(
        endpoint,
        token,
        { command: 'get_status' },
        `restored-proxy-status-${attempt}`,
      )
      if (restored.reply?.payload?.proxy?.running === true) break
      await sleep(100)
    }
    if (restored.reply?.payload?.proxy?.running !== true) {
      throw new Error(`runtime did not retry routing after the occupied port was released: ${JSON.stringify(restored)}`)
    }
    if (restored.reply?.payload?.last_error) {
      throw new Error(`runtime retained a stale routing recovery error: ${JSON.stringify(restored)}`)
    }
    assert.equal(restored.reply.payload.proxy.last_error, null)
    const routedAfterUpgrade = await httpRequest(proxyPort, '/v1/chat/completions', {
      method: 'POST',
      headers: {
        authorization: 'Bearer runtime-smoke-proxy-key',
        'content-type': 'application/json',
      },
      body: JSON.stringify({ model: 'runtime-smoke-model', messages: [] }),
    })
    if (routedAfterUpgrade.status !== 200 || !routedAfterUpgrade.body.includes('runtime-smoke-response')) {
      throw new Error(`runtime did not forward the post-upgrade request: ${JSON.stringify(routedAfterUpgrade)}`)
    }
    if (forwardedRequests !== (liveHandoff ? 4 : 3)) {
      throw new Error(`runtime routed an unexpected number of requests: ${forwardedRequests}`)
    }
    const stopped = await request(
      endpoint,
      token,
      { command: 'stop_instance', payload: { instance_id: 'runtime-smoke-instance' } },
      'stop-instance',
    )
    if (stopped.reply?.result !== 'ack') {
      throw new Error(`runtime instance stop failed: ${JSON.stringify(stopped)}`)
    }
    launchedPids.delete(restoredInstance.pid)

    const expectedExitError = `instance ${launchSpec.instance_id} exited unexpectedly (code 1)`
    const firstCrash = await request(
      endpoint,
      token,
      { command: 'start_instance', payload: { spec: crashingLaunchSpec(dataDir, backendPort) } },
      'start-first-crash',
    )
    if (firstCrash.reply?.result !== 'instance' || firstCrash.reply.payload?.pid <= 0) {
      throw new Error(`runtime crash fixture did not start: ${JSON.stringify(firstCrash)}`)
    }
    launchedPids.add(firstCrash.reply.payload.pid)
    await waitForRuntimeError(endpoint, token, expectedExitError, 'first-crash-status')
    launchedPids.delete(firstCrash.reply.payload.pid)

    const restarted = await request(
      endpoint,
      token,
      { command: 'start_instance', payload: { spec: launchSpec } },
      'restart-after-crash',
    )
    if (restarted.reply?.result !== 'instance' || restarted.reply.payload?.pid <= 0) {
      throw new Error(`runtime instance retry failed: ${JSON.stringify(restarted)}`)
    }
    launchedPids.add(restarted.reply.payload.pid)
    const restartedStatus = await request(
      endpoint,
      token,
      { command: 'get_status' },
      'status-after-successful-retry',
    )
    if (restartedStatus.reply?.payload?.last_error) {
      throw new Error(`runtime retained a stale instance exit error after retry: ${JSON.stringify(restartedStatus)}`)
    }
    const restopped = await request(
      endpoint,
      token,
      { command: 'stop_instance', payload: { instance_id: launchSpec.instance_id } },
      'stop-retried-instance',
    )
    if (restopped.reply?.result !== 'ack') {
      throw new Error(`retried runtime instance stop failed: ${JSON.stringify(restopped)}`)
    }
    launchedPids.delete(restarted.reply.payload.pid)

    const secondCrash = await request(
      endpoint,
      token,
      { command: 'start_instance', payload: { spec: crashingLaunchSpec(dataDir, backendPort) } },
      'start-second-crash',
    )
    if (secondCrash.reply?.result !== 'instance' || secondCrash.reply.payload?.pid <= 0) {
      throw new Error(`second runtime crash fixture did not start: ${JSON.stringify(secondCrash)}`)
    }
    launchedPids.add(secondCrash.reply.payload.pid)
    await waitForRuntimeError(endpoint, token, expectedExitError, 'second-crash-status')
    launchedPids.delete(secondCrash.reply.payload.pid)

    const cleared = await request(
      endpoint,
      token,
      { command: 'clear_last_error' },
      'clear-last-error',
    )
    if (cleared.reply?.result !== 'ack') {
      throw new Error(`runtime error acknowledgement failed: ${JSON.stringify(cleared)}`)
    }
    const clearedStatus = await request(
      endpoint,
      token,
      { command: 'get_status' },
      'status-after-error-clear',
    )
    if (clearedStatus.reply?.payload?.last_error) {
      throw new Error(`runtime retained an acknowledged error: ${JSON.stringify(clearedStatus)}`)
    }

    const enabled = await request(
      endpoint,
      token,
      { command: 'set_background_enabled', payload: { enabled: true } },
      'enable',
    )
    if (enabled.reply?.payload?.background_enabled !== true) {
      throw new Error('runtime did not persist background enablement')
    }
    // Switching back to foreground ownership requires a live GUI owner. Without
    // this handshake, slow runners let the watchdog exit during checkpoint tests.
    const reattached = await request(
      endpoint,
      token,
      { command: 'heartbeat', payload: { gui_pid: process.pid } },
      'reattach-gui-owner',
    )
    assert.equal(reattached.reply?.result, 'status', JSON.stringify(reattached))
    const disabled = await request(
      endpoint,
      token,
      { command: 'set_background_enabled', payload: { enabled: false } },
      'disable',
    )
    if (disabled.reply?.payload?.background_enabled !== false) {
      throw new Error('runtime did not persist background disablement')
    }

    // Cross the 20-second heartbeat deadline and a full 5-second watchdog tick.
    // The verified live owner must keep the foreground runtime alive even when
    // no additional heartbeat is sent while a long operation is in progress.
    await sleep(26_000)
    assert.equal(pidIsAlive(service.pid), true, 'foreground runtime exited despite its live GUI owner')
    const foregroundStatus = await request(endpoint, token, { command: 'get_status' }, 'foreground-owner-status')
    assert.equal(foregroundStatus.reply?.payload?.service_pid, service.pid)
    assert.equal(foregroundStatus.reply?.payload?.background_enabled, false)

    await verifyCheckpointRecovery(endpoint, token, dataDir, launchedPids)

    const shutdown = await request(
      endpoint,
      token,
      { command: 'shutdown', payload: { stop_instances: true } },
      'shutdown',
    )
    if (shutdown.reply?.result !== 'ack') {
      throw new Error(`runtime shutdown failed: ${JSON.stringify(shutdown)}`)
    }
    const exitCode = await waitForExit(service, 8_000)
    if (exitCode === null) throw new Error('runtime service did not exit after shutdown')
    if (exitCode !== 0) throw new Error(`runtime service exited with code ${exitCode}`)
    assertPersistedRouterUsage(dataDir)
    console.log(`Runtime service IPC smoke test passed (PID ${status.reply.payload.service_pid}).`)
  } catch (error) {
    for (const child of serviceProcesses) console.error(`runtime ${child.pid} exit=${child.exitCode}: ${child.runtimeStderr().slice(-8192)}`)
    throw error
  } finally {
    finishStream?.()
    for (const process of serviceProcesses) {
      if (process.exitCode === null) {
        process.kill()
        await waitForExit(process, 2_000)
      }
    }
    for (const pid of launchedPids) terminatePid(pid)
    await closeServer(proxyBlocker)
    await closeServer(backend)
    fs.rmSync(dataDir, { recursive: true, force: true })
  }
}

module.exports = { debugExecutable, spawnRuntime, readToken, runtimeEndpoint, request, reserveLoopbackPort, waitForExit }

if (require.main === module) main().catch(error => {
  console.error(error)
  process.exitCode = 1
})
