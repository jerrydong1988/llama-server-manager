// No display server or GUI host needed. Use the actual CLI and a private
// protocol fixture over a Windows named pipe or an owner-only Unix socket.
const assert = require('node:assert/strict')
const cp = require('node:child_process')
const crypto = require('node:crypto')
const fs = require('node:fs')
const net = require('node:net')
const os = require('node:os')
const path = require('node:path')
const { managementClient, parseCliResponse } = require('./lib/management-client.cjs')
const { execute, managementEndpoint, waitForProcesses } = require('./lib/management-fixture.cjs')

async function checkExitContract() {
  const ok = JSON.stringify({ ok: true, data: { result: 'test-payload' } })
  const failed = JSON.stringify({ ok: false, error: { code: 'CONFIG_CONFLICT' } })
  assert.equal(parseCliResponse('get', { code: 0, stdout: ok, stderr: '' }).ok, true)
  assert.equal(parseCliResponse('update', { code: 2, stdout: failed, stderr: '' }).ok, false)
  const clientError = JSON.stringify({ ok: false, error: { code: 'CLIENT_ERROR' } })
  assert.equal(parseCliResponse('update', { code: 1, stdout: '', stderr: clientError }).ok, false)
  for (const [code, stdout] of [[0, failed], [2, ok], [0, '{}'], [0, ''], [2, '{']]) {
    assert.throws(() => parseCliResponse('update', { code, stdout, stderr: '' }))
  }
  const original = cp.execFile
  try {
    for (const failure of [{ code: 3221226356 }, { code: 0, signal: 'SIGTERM' },
      { code: 0, killed: true }, { code: 'ENOENT' }]) {
      cp.execFile = (_file, _args, _opts, done) => done(Object.assign(new Error('test-secret'), failure), ok, '')
      const client = managementClient({ cli: 'mock', app: 'mock', data: 'mock' })
      for (const allowFailure of [false, true]) {
        await assert.rejects(client.call('instances.update', {}, { mutate: true, allowFailure }), error => {
          assert.match(error.message, /abnormal CLI exit/)
          assert.doesNotMatch(error.message, /test-payload|test-secret/)
          return true
        })
      }
    }
  } finally { cp.execFile = original }
}

async function checkTimeoutCleanup() {
  let pid
  await assert.rejects(
    execute(process.execPath, ['-e', 'setTimeout(() => {}, 30000)', 'private-argument'], { timeout: 250 }),
    error => {
      assert.match(error.message, /timed out.*stdout_bytes=.*stderr_bytes=/)
      assert.doesNotMatch(error.message, /private-argument/)
      pid = Number(/pid=(\d+)/.exec(error.message)[1])
      return true
    },
  )
  await waitForProcesses([pid], 1000)
}

async function checkTransport(cli, data) {
  const token = crypto.randomBytes(32).toString('hex')
  const endpoint = managementEndpoint(data, token)
  const client = managementClient({ cli, app: process.execPath, data, timeout: 10000 })
  const operations = []
  let scenario, fault, socketDir
  const server = net.createServer(socket => {
    socket.setTimeout(10000, () => socket.destroy())
    socket.on('error', error => {
      if (!['EPIPE', 'ECONNRESET', 'ECONNABORTED', 'ENOTCONN'].includes(error.code)) fault = error
    })
    let frame = Buffer.alloc(0)
    socket.on('data', chunk => {
      frame = Buffer.concat([frame, chunk])
      if (frame.length < 4 || frame.length < 4 + frame.readUInt32LE()) return
      try {
        const request = JSON.parse(frame.subarray(4))
        assert.ok(request.token === token)
        operations.push(request.operation)
        const submit = request.operation === 'instances.update'
        if (submit) assert.equal(request.idempotency_key, 'once')
        if (submit && scenario === 'disconnect') return socket.destroy()
        if (request.operation === 'tasks.get') {
          assert.equal(request.arguments.id, 'deadline-task')
          assert.equal(request.idempotency_key, null)
        }
        const running = scenario === 'long' && operations.length === 2
        const payload = submit ? { task_id: 'deadline-task' } :
          { id: 'deadline-task', status: running ? 'running' : 'succeeded' }
        const bytes = Buffer.from(JSON.stringify({ version: 1, id: request.id, ok: true, data: payload }))
        const header = Buffer.alloc(4)
        header.writeUInt32LE(bytes.length)
        let ms = 0
        if (scenario === 'submit') ms = 3000
        if (scenario === 'split') ms = submit ? 800 : 1600
        if (scenario === 'immediate') ms = 1500 // --timeout 1 without --wait is ignored
        if (scenario === 'long' && !submit) ms = 1200
        const timer = setTimeout(() => socket.end(Buffer.concat([header, bytes])), ms)
        socket.once('close', () => clearTimeout(timer))
      } catch (error) { fault = error; socket.destroy() }
    })
  })
  const mcp = await client.mcp([])
  try {
    const offline = await mcp.tool('service.status', {}, true)
    assert.equal(offline.result.structuredContent.error.code, 'MANAGEMENT_CONNECTION_FAILED')
    assert.deepEqual(fs.readdirSync(data), [])
    fs.mkdirSync(path.join(data, 'management'), { mode: 0o700 })
    fs.writeFileSync(path.join(data, 'management', 'control-token'), token, { mode: 0o600, flag: 'wx' })
    if (process.platform !== 'win32') {
      fs.mkdirSync(path.dirname(endpoint), { mode: 0o700 })
      socketDir = path.dirname(endpoint)
    }
    await new Promise((resolve, reject) => {
      server.once('error', reject)
      server.listen(endpoint, resolve)
    })
    if (socketDir) fs.chmodSync(endpoint, 0o600)
    assert.equal((await mcp.tool('service.status')).status, 'succeeded')
    const args = ['--app', process.execPath, '--data-dir', data, 'instances', 'update',
      '--args', JSON.stringify({ id: 'test', revision: 'r1', patch: { name: 'new' } }), '--idempotency-key', 'once']
    for (scenario of ['submit', 'split', 'disconnect', 'immediate', 'success', 'long']) {
      operations.length = 0
      const wait = scenario === 'immediate' ? ['--timeout', '1'] :
        ['--wait', '--timeout', scenario === 'long' ? '8' : '2']
      const result = await execute(cli, [...args, ...wait], { timeout: 12000 })
      if (fault) throw fault
      const reply = parseCliResponse('instances.update', result)
      const polls = scenario === 'long' ? 2 : Number(scenario === 'split' || scenario === 'success')
      assert.deepEqual(operations, ['instances.update', ...Array(polls).fill('tasks.get')], scenario)
      if (scenario === 'success' || scenario === 'long') assert.equal(reply.data.status, 'succeeded')
      else if (scenario === 'immediate') assert.equal(reply.data.task_id, 'deadline-task')
      else {
        assert.equal(result.code, 1)
        assert.equal(reply.error.code, 'CLIENT_ERROR')
        if (scenario !== 'disconnect') assert.match(reply.error.message, /timed out/)
        if (scenario === 'split') assert.match(reply.error.message, /deadline-task/)
      }
    }
  } finally {
    try { await mcp.close() } finally {
      if (server.listening) await new Promise(resolve => server.close(resolve))
      if (socketDir) fs.rmdirSync(socketDir)
    }
  }
}

async function run() {
  await checkExitContract()
  await checkTimeoutCleanup()
  const cli = path.resolve(__dirname, '../src-tauri/target', process.env.LSM_TEST_PROFILE || 'debug',
    process.platform === 'win32' ? 'lsm.exe' : 'lsm')
  const data = fs.mkdtempSync(path.join(os.tmpdir(), 'lsm-cli-'))
  try { await checkTransport(cli, data) } finally {
    fs.rmSync(data, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 })
  }
  console.log('CLI exit, one-shot submission, deadline and MCP connection tests passed.')
}

run().catch(error => { console.error(error); process.exitCode = 1 })
