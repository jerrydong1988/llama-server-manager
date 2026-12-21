// Process lifecycle helpers for the isolated management acceptance tests.
const crypto = require('node:crypto')
const fs = require('node:fs')
const cp = require('node:child_process')
const path = require('node:path')
const { setTimeout: sleep } = require('node:timers/promises')

function execute(file, args, { input, timeout = 90000, operation, ...options } = {}) {
  return new Promise((resolve, reject) => {
    const child = cp.spawn(file, args, { windowsHide: true, ...options })
    const start = performance.now()
    const stdout = [], stderr = []
    const bytes = chunks => chunks.reduce((sum, chunk) => sum + chunk.length, 0)
    let failure, grace, exitAt
    child.stdout?.on('data', chunk => stdout.push(chunk))
    child.stderr?.on('data', chunk => stderr.push(chunk))
    child.once('exit', () => { exitAt = Math.round(performance.now() - start) })
    child.on('error', error => { failure ??= error })
    child.stdin?.on('error', error => { failure ??= error })
    const timer = setTimeout(() => {
      // A descendant can keep a stream open after the original process exited.
      // Keep the pre-kill state and never print argv, tokens or response payloads.
      failure ??= new Error(`${operation || path.basename(file)} timed out after ${timeout}ms` +
        ` pid=${child.pid} exit=${child.exitCode} signal=${child.signalCode} exit_ms=${exitAt ?? 'pending'}` +
        ` stdout_bytes=${bytes(stdout)} stderr_bytes=${bytes(stderr)}`)
      if (exitAt === undefined) child.kill()
      grace = setTimeout(() => {
        if (exitAt === undefined) child.kill('SIGKILL')
        child.stdout?.destroy()
        child.stderr?.destroy()
        child.stdin?.destroy()
      }, 2000)
    }, timeout)
    child.once('close', (code, signal) => {
      clearTimeout(timer)
      clearTimeout(grace)
      if (failure) return reject(failure)
      resolve({ code, signal, stdout: Buffer.concat(stdout).toString(), stderr: Buffer.concat(stderr).toString() })
    })
    if (input !== undefined) child.stdin.end(input)
  })
}

// Do not use a remembered PID as permission to kill an unrelated, recycled process.
async function waitForProcesses(pids, timeout = 15000) {
  const deadline = performance.now() + timeout
  const alive = pid => {
    try { process.kill(pid, 0); return true } catch (error) {
      if (error.code === 'ESRCH') return false
      throw error
    }
  }
  const ids = pids.filter(pid => Number.isInteger(pid) && pid > 0)
  while (ids.some(alive)) {
    if (performance.now() >= deadline) throw new Error(`fixture processes still alive: ${ids.filter(alive).join(', ')}`)
    await sleep(150)
  }
}

async function drain(requests, label) {
  const results = await Promise.allSettled(requests)
  const errors = results.filter(r => r.status === 'rejected').map(r => r.reason)
  if (errors.length) throw new AggregateError(errors, label)
  return results.map(r => r.value)
}

function managementEndpoint(directory, token) {
  const canonical = fs.realpathSync.native(directory)
  const identity = process.platform === 'win32' ? canonical.replace(/^\\\\\?\\/, '').toLowerCase() : canonical
  const suffix = crypto.createHash('sha256').update(`${identity}:${token}`).digest('hex').slice(0, 32)
  return process.platform === 'win32' ? `\\\\.\\pipe\\llama-server-manager-management-${suffix}` : `/tmp/lsm-mgmt-${suffix}/control.sock`
}

module.exports = { execute, waitForProcesses, drain, managementEndpoint }
