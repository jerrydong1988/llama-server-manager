// Real CLI and stdio MCP transports for opt-in desktop/engine validation.
const cp = require('node:child_process')
const readline = require('node:readline')
const assert = require('node:assert/strict')
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms))

// Even a valid JSON envelope may be followed by a native crash. Validate the
// transport first, including when callers explicitly allow a service failure.
function parseCliResponse(operation, { code, signal = null, killed = false, stdout = '', stderr = '' }) {
  const meta = `code=${code} signal=${signal} killed=${killed} stdout_bytes=${Buffer.byteLength(stdout)} stderr_bytes=${Buffer.byteLength(stderr)}`
  const failure = reason => new Error(`${operation}: ${reason}; ${meta}`)
  if (killed || signal !== null || ![0, 1, 2].includes(code)) throw failure('abnormal CLI exit')
  const fromStdout = stdout.toString().trim().length > 0
  let response
  try { response = JSON.parse((fromStdout ? stdout : stderr).toString()) } catch {
    // The command line, parse error and output can all contain sensitive data.
    throw failure('invalid or absent CLI JSON')
  }
  if (typeof response?.ok !== 'boolean' || (!fromStdout && response.ok)) {
    throw failure('invalid CLI envelope or channel')
  }
  const expected = fromStdout ? (response.ok ? 0 : 2) : 1
  if (code !== expected) throw failure(`unexpected CLI exit (expected ${expected})`)
  return response
}

function managementClient({ cli, app, data, timeout = 240000 }) {
  const prefix = ['--app', app, '--data-dir', data]
  async function call(op, args = {}, { mutate = false, allowFailure = false } = {}) {
    const started = Date.now()
    const requestTimeout = mutate ? timeout + 5000 : (op === 'service.start' ? 120000 : 90000)
    const cliArgs = [
      ...prefix,
      ...op.split('.'),
      '--args',
      JSON.stringify(args),
      ...(mutate ? ['--wait', '--timeout', String(Math.ceil(timeout / 1000))] : []),
    ]
    const response = await new Promise((resolve, reject) => {
      cp.execFile(
        cli,
        cliArgs,
        { windowsHide: true, timeout: requestTimeout, maxBuffer: 8 * 1024 * 1024 },
        (error, stdout, stderr) => {
          const code = error ? (error.code || null) : 0
          const { signal, killed } = error ?? {}
          try {
            resolve(parseCliResponse(op, { code, signal, killed, stdout, stderr }))
          } catch (failure) {
            reject(new Error(`${failure.message} elapsed=${Date.now() - started}ms`))
          }
        },
      )
    })
    if (allowFailure) return response
    if (!response.ok) {
      const rawCode = response.error?.code || response.data?.status || 'CLI_FAILURE'
      const errorCode = /^[A-Za-z0-9_.:-]{1,64}$/.test(String(rawCode)) ? String(rawCode) : 'CLI_FAILURE'
      throw new Error(`${op}: CLI operation failed (${errorCode})`)
    }
    if (mutate) {
      if (!response.data || typeof response.data !== 'object') {
        throw new Error(`${op}: missing CLI mutation data`)
      }
      return response.data.result
    }
    return response.data
  }
  async function mcp(permissions = ['--allow-write', '--allow-delete']) {
    const child = cp.spawn(cli, [...prefix, 'mcp', ...permissions], { windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] })
    const pending = new Map()
    let sequence = 0, stderrBytes = 0, ended
    child.stderr.on('data', chunk => { stderrBytes += chunk.length })
    const rejectPending = error => {
      for (const entry of pending.values()) { clearTimeout(entry.timer); entry.reject(error) }
      pending.clear()
    }
    child.on('error', rejectPending)
    child.stdin.on('error', rejectPending)
    const closed = new Promise(resolve => child.once('close', (code, signal) => {
      ended = new Error(`MCP closed code=${code} signal=${signal} stderr_bytes=${stderrBytes}`)
      rejectPending(ended)
      resolve({ code, signal })
    }))
    const lines = readline.createInterface({ input: child.stdout })
    lines.on('line', line => {
      try {
        const response = JSON.parse(line)
        const entry = pending.get(response.id)
        if (entry) { pending.delete(response.id); clearTimeout(entry.timer); entry.resolve(response) }
      } catch (error) { rejectPending(error) }
    })
    const request = (method, params) => new Promise((resolve, reject) => {
      if (ended) return reject(ended)
      const id = ++sequence
      const timer = setTimeout(() => { pending.delete(id); reject(new Error(`MCP ${method} timed out`)) }, timeout)
      pending.set(id, { resolve, reject, timer })
      child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, ...(params ? { params } : {}) }) + '\n')
    })
    async function close() {
      child.stdin.end()
      const timer = setTimeout(() => {
        if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL')
        child.stdout.destroy()
        child.stderr.destroy()
      }, 3000)
      try {
        const { code, signal } = await closed
        if (code !== 0 || signal) throw ended
      } finally {
        clearTimeout(timer)
        lines.close()
      }
    }
    try {
      await request('initialize', { protocolVersion: '2025-11-25', capabilities: {}, clientInfo: { name: 'lsm-cross-validation', version: '1' } })
      child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) + '\n')
    } catch (error) {
      await close().catch(() => {})
      throw error
    }
    const tool = async (op, args = {}, allowFailure = false) => {
      const response = await request('tools/call', { name: op.replaceAll('.', '_'), arguments: args })
      if (allowFailure) return response
      assert.equal(response.error, undefined, JSON.stringify(response))
      assert.equal(response.result?.structuredContent?.ok, true, JSON.stringify(response))
      return response.result.structuredContent.data
    }
    return {
      request, tool,
      mutate: async (op, args = {}, allowFailure = false) => {
        const task = await tool(op, args)
        assert.ok(task.task_id, JSON.stringify(task))
        const deadline = Date.now() + timeout
        for (;;) {
          const result = await tool('tasks.get', { id: task.task_id })
          if (!['queued', 'running'].includes(result.status)) {
            if (!allowFailure) assert.equal(result.status, 'succeeded', JSON.stringify(result))
            return allowFailure ? result : result.result
          }
          if (Date.now() >= deadline) throw new Error(`MCP task ${task.task_id} did not complete`)
          await sleep(100)
        }
      },
      close,
    }
  }
  return {
    call,
    mutate: (op, args) => call(op, args, { mutate: true }),
    mcp,
  }
}
module.exports = { managementClient, parseCliResponse, sleep }
