import { expect, test, type Page } from '@playwright/test'

async function openTab(page: Page, tab: string, scenario?: string) {
  await page.addInitScript(({ activeTab }) => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', activeTab)
  }, { activeTab: tab })
  await page.goto(scenario ? `/?scenario=${scenario}` : '/')
  await expect(page.locator('html')).toHaveAttribute(
    'data-tauri-browser-test',
    '__LLAMA_MANAGER_BROWSER_TEST_BACKEND__',
  )
}

test.afterEach(async ({ page }) => {
  await expect(page.locator('html')).toHaveAttribute('data-tauri-mock-unhandled', '[]')
})

test('referenced engine removal identifies users before mutation', async ({ page }) => {
  await openTab(page, 'engine', 'engine-delete-referenced')
  await page.getByRole('button', { name: '移出列表', exact: true }).last().click()
  await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.some(call => (
    call.command === 'plugin:dialog|message' && String((call.payload as { message?: unknown })?.message).includes('Browser Parameter Regression')
  )))).toBe(true)
  expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.some(c => c.command === 'delete_engine'))).toBe(false)
  await expect(page.getByRole('button', { name: '移出列表', exact: true }).last()).toBeVisible()
})

test('external autostart changes update the open desktop toggle', async ({ page }) => {
  await openTab(page, 'instances')
  const toggle = page.getByRole('switch', { name: '开机自启动', exact: true })
  await expect(toggle).not.toBeChecked()
  await page.evaluate(async () => {
    window.__TAURI_BROWSER_TEST__.osAutoStart = true
    await window.__TAURI_BROWSER_TEST__.emitEvent('management-config-changed', {
      operation: 'system.set_autostart', status: 'succeeded', revision: 0,
    })
  })
  await expect(toggle).toBeChecked()
  await page.evaluate(() => {
    window.__TAURI_BROWSER_TEST__.osAutoStart = false
    window.dispatchEvent(new Event('focus'))
  })
  await expect(toggle).not.toBeChecked()
})

test('portable executables do not request an incompatible installer update', async ({ page }) => {
  await openTab(page, 'instances', 'updater-unbundled')
  await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.some(call => call.command === 'plugin:app|bundle_type'))).toBe(true)
  await page.getByRole('button', { name: '检查更新', exact: true }).click()
  expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.updaterCheckCount)).toBe(0)
})

test('checkpoint hits keep first measurements and separate proxy results from slot samples', async ({ page }, testInfo) => {
  await openTab(page, 'instances', 'checkpoint-observation')
  await expect(page.getByText('检查点状态', { exact: true })).toBeVisible()
  const emit = (measured: boolean) => page.evaluate(measured => window.__TAURI_BROWSER_TEST__.emitEvent('checkpoint-status', {
    instance_id: 'browser-test-instance', phase: 'ready', routable: true, unverified: true,
    expected_pid: 1234, last_operation: 'restore', last_outcome: 'success', prompt_tokens: 8192,
    slot_count: 4, checkpoint_slots: [3], reason_code: 'none', updated_at: Date.now(),
    restore_reuse: {
      restored_slots: [3], measured_responses: measured ? 2 : 0,
      first_response: measured ? { cached_tokens: 0, input_tokens: 20 } : null,
      latest_response: measured ? { cached_tokens: 750, input_tokens: 1000 } : null,
      first_by_slot: measured ? { 3: { slot_id: 3, task_id: 7, cached_tokens: 750, processed_tokens: 250, observed_at: Date.now() } } : {},
    },
  }), measured)
  await emit(false)
  await expect(page.getByText('等待引擎报告请求的缓存用量')).toBeVisible()
  await expect(page.getByText('强制启用 · 未验证')).toBeVisible()
  await emit(true)
  await expect(page.getByText('等待引擎报告请求的缓存用量')).toHaveCount(0)
  const row = (label: string) => page.getByText(label, { exact: true }).locator('..')
  await expect(row('首次有计数的代理响应')).toContainText('0 / 20 · 0%')
  await expect(row('最近有计数的代理响应')).toContainText(/750 \/ 1,?000 · 75%/)
  await expect(row('Slot 3 · 首次观测')).toContainText(/750 \/ 1,?000 · 75%/)
  await page.getByText('检查点状态', { exact: true }).locator('../..').screenshot({ path: testInfo.outputPath('checkpoint-actual-hits.png') })
})

test('checkpoint file verification does not invent request cache hits', async ({ page }) => {
  await openTab(page, 'instances', 'checkpoint-observation')
  await expect(page.getByText('检查点状态', { exact: true })).toBeVisible()
  const emit = async (phase: string, cachedTokens?: number) => page.evaluate(({ phase, cachedTokens }) => {
    window.__TAURI_BROWSER_TEST__.emitEvent('checkpoint-status', {
      instance_id: 'browser-test-instance', phase, routable: phase === 'ready',
      expected_pid: 1234, last_operation: 'restore', last_outcome: 'success',
      slot_count: 4, checkpoint_slots: [3],
      reason_code: 'none', reasons: [], updated_at: Date.now(),
      reuse_observation: cachedTokens === undefined ? undefined : {
        slot_id: 3, task_id: 7, cached_tokens: cachedTokens, processed_tokens: 512, observed_at: Date.now(),
      },
    })
  }, { phase, cachedTokens })

  await emit('ready')
  await expect(page.getByText('已就绪（文件已验证）', { exact: true })).toBeVisible()
  await expect(page.getByText('1 / 4 · Slot 3', { exact: true })).toBeVisible()
  await expect(page.getByText('最近观测请求复用 token: --', { exact: true })).toBeVisible()
  await emit('ready', 0)
  await expect(page.getByText('Slot 3', { exact: true })).toBeVisible()
  await expect(page.getByText('最近观测请求复用 token: 0', { exact: true })).toBeVisible()
  await expect(page.getByText('最近观测请求预填充 token: 512', { exact: true })).toBeVisible()
  await expect(page.getByText('该请求预填充耗时: --', { exact: true })).toBeVisible()
  await emit('restart_required', 0)
  await expect(page.getByText('恢复失败，等待新进程隔离', { exact: true })).toBeVisible()
  await expect(page.getByText('最近观测请求复用 token: 0', { exact: true })).toBeHidden()
  await expect(page.getByRole('button', { name: '清除检查点', exact: true })).toBeDisabled()
})

test('instance rename recovers after Escape and waits for IME composition', async ({ page }) => {
  await openTab(page, 'instances')

  const renameButton = page.getByTitle('重命名').first()
  await renameButton.click()
  await page.getByRole('textbox', { name: '重命名' }).press('Escape')
  await expect(page.getByRole('textbox', { name: '重命名' })).toBeHidden()

  await renameButton.click()
  const input = page.getByRole('textbox', { name: '重命名' })
  await input.fill('中文实例')
  await input.dispatchEvent('keydown', { key: 'Enter', code: 'Enter', isComposing: true })
  await expect(input).toBeVisible()
  expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.saveCount)).toBe(0)

  await input.press('Enter')
  await expect(page.getByText('中文实例', { exact: true }).first()).toBeVisible()
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.state.instances['browser-test-instance']?.name
  ))).toBe('中文实例')
})

test('completed download import merges and persists existing model roots', async ({ page }) => {
  const consoleErrors: string[] = []
  page.on('console', message => {
    if (message.type() === 'error') consoleErrors.push(message.text())
  })
  await openTab(page, 'downloads', 'download-resume')

  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('download-complete', {
    taskId: 'browser-download-task',
    runId: 'browser-download-run',
    version: 1,
    fileName: 'browser-model.gguf',
    repoId: 'browser/model',
    source: 'huggingface',
    remotePath: 'browser-model.gguf',
    downloaded: 1_024,
    total: 1_024,
    path: 'C:\\browser-test\\downloads\\browser\\model\\browser-model.gguf',
  }))
  await page.getByTitle('入库扫描').first().click()

  await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.state.model_dirs))
    .toEqual(['C:\\browser-test\\models', 'C:\\browser-test\\downloads'])
  await expect.poll(() => page.evaluate(() => {
    const calls = window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'scan_models')
    return calls[calls.length - 1]?.payload
  })).toEqual({ paths: ['C:\\browser-test\\models', 'C:\\browser-test\\downloads'] })
  expect(consoleErrors.filter(message => message.includes('validateDOMNesting'))).toEqual([])
})

test('filtered instance reordering swaps adjacent visible instances', async ({ page }) => {
  await openTab(page, 'instances', 'instance-order-filter')

  await page.locator('input[placeholder*="搜索实例"]').fill('Group')
  await page.getByText('Group Beta', { exact: true }).click()
  const inspector = page.locator('.instance-inspector')
  await inspector.locator('details').filter({ has: page.getByText('更多', { exact: true }) }).locator('summary').click()
  await inspector.getByRole('button', { name: '上移', exact: true }).click()

  await expect.poll(() => page.evaluate(() => {
    const calls = window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'save_config')
    return (calls[calls.length - 1]?.payload as { instanceOrder?: string[] } | undefined)?.instanceOrder
  })).toEqual(['browser-group-beta', 'browser-hidden-instance', 'browser-test-instance'])
})

test('external download cleanup updates visible history only after success', async ({ page }) => {
  await openTab(page, 'downloads', 'download-resume')
  await expect(page.getByTitle('▶ 继续')).toBeVisible()
  await page.evaluate(async () => {
    const backend = window.__TAURI_BROWSER_TEST__
    await backend.emitEvent('download-complete', {
      taskId: 'browser-download-task', runId: 'browser-download-run', version: 1,
      fileName: 'browser-model.gguf', repoId: 'browser/model', source: 'huggingface',
      remotePath: 'browser-model.gguf', downloaded: 1024, total: 1024,
      path: 'C:\\browser-test\\downloads\\browser\\model\\browser-model.gguf',
    })
    backend.downloadQueueOverride = []
    await backend.emitEvent('management-config-changed', { operation: 'downloads.clear', revision: 0, download_effect: null })
  })
  await expect(page.getByTitle('入库扫描').first()).toBeVisible()
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('management-config-changed', {
    operation: 'downloads.clear', revision: 0, download_effect: { clear_statuses: ['completed'] },
  }))
  await expect(page.getByText('browser-model.gguf', { exact: true })).toBeHidden()
})

test('cancel all keeps a new download queued while the old IPC call finishes', async ({ page }) => {
  await openTab(page, 'downloads', 'download-resume')
  await expect(page.getByTitle('▶ 继续')).toBeVisible()
  await page.getByRole('button', { name: '全部取消', exact: true }).click()
  await expect.poll(() => page.evaluate(() => !!window.__TAURI_BROWSER_TEST__.finishCancelAll)).toBe(true)
  await page.evaluate(async () => {
    const file = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ file)
    const ok = await useAppStore.getState().addToDownloadQueue({
      repoId: 'test/another', source: 'huggingface', saveDir: 'models',
      files: [{ task_id: 'new-task', name: 'new.gguf', path: 'new.gguf', size: 2048, file_type: 'model' }],
    })
    if (!ok) throw new Error('enqueue rejected')
    window.__TAURI_BROWSER_TEST__.finishCancelAll!()
  })
  await expect.poll(() => page.evaluate(async () => {
    const file = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ file)
    const { downloadTasks, downloadQueue } = useAppStore.getState()
    return [downloadTasks['browser-download-task'].status, downloadTasks['new-task'].status,
      downloadQueue.length, downloadQueue[0]?.files[0]?.task_id]
  })).toEqual(['cancelled', 'queued', 1, 'new-task'])
})

test('a delayed management cancellation preserves a newer run and its progress events', async ({ page }) => {
  await openTab(page, 'downloads', 'download-resume')
  await expect(page.getByTitle('▶ 继续')).toBeVisible()
  await page.evaluate(async () => {
    const backend = window.__TAURI_BROWSER_TEST__
    const identity = { taskId: 'browser-download-task', runId: 'browser-download-run', version: 1 }
    const file = { name: 'browser-model.gguf', path: 'browser-model.gguf', file_type: 'model', size: 1024,
      task_id: identity.taskId, run_id: 'new-run', version: 2, status: 'active', downloaded: 64 }
    backend.downloadQueueOverride = [{ id: 'new-batch', repo_id: 'browser/model', source: 'huggingface',
      save_dir: 'models', added_at: 10, status: 'active', files: [file] }]
    await backend.emitEvent('management-config-changed', { operation: 'downloads.resume', revision: 0 })
  })
  await expect(page.getByTitle('▶ 继续')).toBeHidden()
  await page.evaluate(async () => {
    const backend = window.__TAURI_BROWSER_TEST__
    const old = { taskId: 'browser-download-task', runId: 'browser-download-run', version: 1 }
    await backend.emitEvent('management-config-changed', { operation: 'downloads.cancel_all', revision: 0,
      status: 'succeeded', download_effect: { cancel_all: true, cancelled: [old] } })
    await backend.emitEvent('download-progress', { ...old, runId: 'new-run', version: 2, fileName: 'browser-model.gguf',
      repoId: 'browser/model', source: 'huggingface', remotePath: 'browser-model.gguf', downloaded: 768, total: 1024 })
  })
  await expect.poll(() => page.evaluate(async () => {
    const file = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ file)
    const task = useAppStore.getState().downloadTasks['browser-download-task']
    return [task.runId, task.status, task.downloaded]
  })).toEqual(['new-run', 'active', 768])
  await page.evaluate(async () => {
    const backend = window.__TAURI_BROWSER_TEST__
    await backend.emitEvent('download-complete', { taskId: 'browser-download-task', runId: 'new-run', version: 2, fileName: 'browser-model.gguf',
      repoId: 'browser/model', source: 'huggingface', remotePath: 'browser-model.gguf', downloaded: 1024, total: 1024,
      path: 'C:/browser-test/downloads/browser/model/browser-model.gguf' })
  })
  await expect(page.getByTitle('入库扫描').first()).toBeVisible()
  await expect(page.getByText('已取消', { exact: true })).toHaveCount(0)
})

test('external cancel all updates paused download cards', async ({ page }) => {
  await openTab(page, 'downloads', 'download-resume')
  await expect(page.getByTitle('▶ 继续')).toBeVisible()
  await page.evaluate(async () => {
    const backend = window.__TAURI_BROWSER_TEST__
    backend.downloadQueueOverride = []
    await backend.emitEvent('management-config-changed', {
      operation: 'downloads.cancel_all', revision: 0, download_effect: { cancel_all: true },
    })
  })
  await expect(page.getByTitle('▶ 继续')).toBeHidden()
  await expect(page.getByText('已取消', { exact: true }).first()).toBeVisible()
})

test('external owned file deletion removes the matching download card', async ({ page }) => {
  await openTab(page, 'downloads', 'download-resume')
  await expect(page.getByRole('button', { name: '已暂停 browser-model.gguf' })).toBeVisible()
  await page.evaluate(async () => {
    const backend = window.__TAURI_BROWSER_TEST__
    backend.downloadQueueOverride = []
    await backend.emitEvent('management-config-changed', {
      operation: 'downloads.delete_file', revision: 0, status: 'succeeded',
      download_effect: { deleted_file: 'browser-download-task' },
    })
  })
  await expect(page.getByText('browser-model.gguf', { exact: true })).toHaveCount(0)
})

test('external download settings refresh open policy controls', async ({ page }) => {
  await openTab(page, 'downloads', 'download-resume')
  await expect(page.getByRole('slider')).toHaveValue('3')
  await page.evaluate(async () => {
    const backend = window.__TAURI_BROWSER_TEST__
    backend.downloadQueueOverride = []
    backend.downloadSettingsOverride = { max_concurrent: 6, bandwidth_limit_bytes_per_sec: 2048,
      resume_policy: 'auto_on_launch', low_priority_throttle: true }
    await backend.emitEvent('management-config-changed', { operation: 'downloads.settings', revision: 0 })
  })
  await expect(page.getByRole('slider')).toHaveValue('6')
  await expect(page.getByRole('button', { name: '启动时自动恢复', exact: true })).toHaveClass(/shadow-sm/)
  await expect(page.getByRole('switch').last()).toHaveAttribute('aria-checked', 'true')
  await expect(page.getByRole('spinbutton').last()).toHaveValue('2')
})

test('external newer download attempt replaces completed card state', async ({ page }) => {
  await openTab(page, 'downloads', 'download-resume')
  await expect(page.getByTitle('▶ 继续')).toBeVisible()
  await page.evaluate(async () => {
    const backend = window.__TAURI_BROWSER_TEST__
    await backend.emitEvent('download-complete', {
      taskId: 'browser-download-task', runId: 'browser-download-run', version: 1,
      fileName: 'browser-model.gguf', repoId: 'browser/model', source: 'huggingface',
      remotePath: 'browser-model.gguf', downloaded: 1024, total: 1024,
      path: 'C:\\browser-test\\downloads\\browser\\model\\browser-model.gguf',
    })
  })
  await expect(page.getByTitle('入库扫描').first()).toBeVisible()
  await page.evaluate(async () => {
    const backend = window.__TAURI_BROWSER_TEST__
    backend.downloadQueueOverride = [{ id: 'new-entry', repo_id: 'browser/model', source: 'huggingface',
      save_dir: 'C:\\browser-test\\downloads', added_at: Date.now(), status: 'paused',
      files: [{ name: 'browser-model.gguf', path: 'browser-model.gguf', size: 1024, file_type: 'model',
        task_id: 'browser-download-task', run_id: 'new-run', version: 2, downloaded: 0, status: 'paused' }],
    }]
    await backend.emitEvent('management-config-changed', { operation: 'downloads.retry', revision: 0 })
  })
  await expect(page.getByTitle('入库扫描')).toBeHidden()
  await expect(page.getByTitle('▶ 继续')).toBeVisible()
})

test('StrictMode keeps instance connection results mounted', async ({ page }) => {
  await openTab(page, 'instances', 'instance-connection')

  await page.getByRole('button', { name: '测试连接', exact: true }).last().click()
  await expect(page.getByText('HTTP 200', { exact: true }).first()).toBeVisible()
})

test('only the latest port availability response updates the create dialog', async ({ page }) => {
  await openTab(page, 'instances', 'port-check-race')

  await page.getByRole('button', { name: '创建实例', exact: true }).first().click()
  const portInput = page.locator('input[type="number"]').last()
  await portInput.fill('65536')
  await expect(page.getByText(/端口必须.*65535/)).toBeVisible()
  await expect(page.getByRole('dialog').getByRole('button', { name: '创建实例' })).toBeDisabled()
  await portInput.fill('18090')
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'check_port').length
  ))).toBe(1)
  await portInput.fill('18091')
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'check_port').length
  ))).toBe(2)

  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releasePortCheck(18091, true))
  await expect(page.getByText('端口可用', { exact: true })).toBeVisible()
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releasePortCheck(18090, false))
  await expect(page.getByText('端口可用', { exact: true })).toBeVisible()
  await expect(page.getByText('端口已被占用', { exact: true })).toHaveCount(0)
})

test('a cancelled cluster scan cannot overwrite or stop its replacement', async ({ page }) => {
  await openTab(page, 'cluster', 'cluster-scan-race')

  await page.getByRole('button', { name: '扫描局域网', exact: true }).click()
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'scan_workers_tcp').length
  ))).toBe(1)
  await page.getByRole('button', { name: '停止扫描', exact: true }).click()
  await page.getByRole('button', { name: '扫描局域网', exact: true }).click()
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'scan_workers_tcp').length
  ))).toBe(2)

  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releaseWorkerScan([{
    id: 'old-worker', host: '192.168.1.10', port: 50052, name: 'Old Worker', origin: 'manual',
    devices: [], status: 'Offline', auto_discovered: false,
  }]))
  await expect(page.getByRole('button', { name: '停止扫描', exact: true })).toBeVisible()
  await expect(page.getByText('Old Worker', { exact: true })).toHaveCount(0)

  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releaseWorkerScan([{
    id: 'new-worker', host: '192.168.1.11', port: 50052, name: 'New Worker', origin: 'manual',
    devices: [], status: 'Online', auto_discovered: false,
  }]))
  await expect(page.getByText('New Worker', { exact: true }).first()).toBeVisible()
  await expect(page.getByRole('button', { name: '扫描局域网', exact: true })).toBeVisible()
})

test('a management refresh supersedes an older cluster page scan', async ({ page }) => {
  await openTab(page, 'cluster', 'cluster-scan-race')
  await page.getByRole('button', { name: '扫描局域网', exact: true }).click()
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'scan_workers_tcp').length
  ))).toBe(1)
  const reads = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'get_workers').length)
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('management-config-changed', {
    operation: 'cluster.remove', revision: 0, status: 'succeeded',
  }))
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'get_workers').length
  ))).toBe(reads + 1)
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releaseWorkerScan([{
    id: 'removed-worker', host: '192.168.1.10', port: 50052, name: 'Removed Worker', origin: 'manual',
    devices: [], status: 'Offline', auto_discovered: false,
  }]))
  await expect(page.getByRole('button', { name: '扫描局域网', exact: true })).toBeVisible()
  await expect(page.getByText('Removed Worker', { exact: true })).toHaveCount(0)
})

test('a newly added cluster worker is immediately connection-tested', async ({ page }) => {
  await openTab(page, 'cluster', 'cluster-add-worker')

  await page.getByRole('button', { name: '添加 Worker', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: '添加 Worker' })
  const inputs = dialog.locator('input')
  await inputs.nth(0).fill('192.168.50.20')
  await inputs.nth(1).fill('50053')
  await inputs.nth(2).fill('Added Worker')
  await dialog.getByRole('button', { name: '保存', exact: true }).click()

  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'test_worker').length
  ))).toBe(1)
  await expect(page.getByText('Added Worker', { exact: true }).first()).toBeVisible()
  await expect(page.getByText('在线', { exact: true }).first()).toBeVisible()
})

test('download browsing ignores stale responses and composing Enter', async ({ page }) => {
  await openTab(page, 'downloads', 'download-browse-race')

  const browseButton = page.getByRole('button', { name: '浏览文件', exact: true })
  const repoInput = browseButton.locator('xpath=..').locator('input')
  await repoInput.fill('ime/repo')
  await repoInput.dispatchEvent('keydown', { key: 'Enter', code: 'Enter', isComposing: true })
  expect(await page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'browse_modelscope').length
  ))).toBe(0)

  await repoInput.fill('old/repo')
  await repoInput.press('Enter')
  await repoInput.fill('new/repo')
  await repoInput.press('Enter')
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'browse_modelscope').length
  ))).toBe(2)

  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releaseBrowse('new/repo', [{
    name: 'new-model.gguf', path: 'new-model.gguf', size: 1_024, file_type: 'model',
  }]))
  await expect(page.getByText('new-model.gguf', { exact: true })).toBeVisible()
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'check_local_files').length
  ))).toBe(1)
  expect(await page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'check_local_file').length
  ))).toBe(0)
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releaseBrowse('old/repo', [{
    name: 'old-model.gguf', path: 'old-model.gguf', size: 1_024, file_type: 'model',
  }]))
  await expect(page.getByText('new-model.gguf', { exact: true })).toBeVisible()
  await expect(page.getByText('old-model.gguf', { exact: true })).toHaveCount(0)

  await repoInput.fill('save-dir/repo')
  await repoInput.press('Enter')
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'browse_modelscope').length
  ))).toBe(3)
  await page.locator('[data-guide="download-save-dir"] input').fill('C:\\browser-test\\new-downloads')
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releaseBrowse('save-dir/repo', [{
    name: 'stale-directory-model.gguf', path: 'stale-directory-model.gguf', size: 1_024, file_type: 'model',
  }]))
  await expect(page.getByText('stale-directory-model.gguf', { exact: true })).toHaveCount(0)
})

test('engine scan failures are visible and do not borrow model scan loading state', async ({ page }) => {
  await openTab(page, 'engine', 'engine-scan-error')

  const scanButton = page.locator('[data-guide="engine-scan"] button').first()
  await scanButton.click()
  await expect(page.getByText('engine directory unavailable', { exact: true })).toBeVisible()
  await expect(scanButton).toBeEnabled()
})
