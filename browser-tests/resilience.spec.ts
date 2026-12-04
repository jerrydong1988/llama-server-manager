import { expect, test, type Page } from '@playwright/test'

async function openEngineManager(page: Page, scenario?: string) {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'engine')
  })
  await page.goto(scenario ? `/?scenario=${scenario}` : '/')
  await expect(page.locator('html')).toHaveAttribute(
    'data-tauri-browser-test',
    '__LLAMA_MANAGER_BROWSER_TEST_BACKEND__',
  )
}

test.afterEach(async ({ page }) => {
  await expect(page.locator('html')).toHaveAttribute('data-tauri-mock-unhandled', '[]')
})

test('engine rename commits after a prior Escape cancellation', async ({ page }) => {
  await openEngineManager(page)

  const renameButton = page.getByTitle('重命名引擎')
  await renameButton.click()
  await page.getByRole('textbox', { name: '重命名引擎' }).press('Escape')
  await expect(page.getByRole('textbox', { name: '重命名引擎' })).toBeHidden()

  await renameButton.click()
  const input = page.getByRole('textbox', { name: '重命名引擎' })
  await input.fill('Linux Engine Renamed')
  await page.getByText('Vulkan', { exact: true }).last().click()

  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls
      .filter(call => call.command === 'rename_engine')
      .map(call => call.payload)
  ))).toEqual([{ id: 'browser-test-engine', name: 'Linux Engine Renamed' }])
  await expect(page.getByText('Linux Engine Renamed', { exact: true }).first()).toBeVisible()
})

test('engine rename waits for Linux IME composition before Enter commits', async ({ page }) => {
  await openEngineManager(page)

  await page.getByTitle('重命名引擎').click()
  const input = page.getByRole('textbox', { name: '重命名引擎' })
  await input.fill('中文引擎')
  await input.dispatchEvent('keydown', { key: 'Enter', code: 'Enter', isComposing: true })

  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'rename_engine').length
  ))).toBe(0)
  await expect(input).toBeVisible()

  await input.press('Enter')
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls
      .filter(call => call.command === 'rename_engine')
      .map(call => call.payload)
  ))).toEqual([{ id: 'browser-test-engine', name: '中文引擎' }])
  await expect(page.getByText('中文引擎', { exact: true }).first()).toBeVisible()
})

test('batch engine probing covers the full inventory with bounded concurrency', async ({ page }) => {
  await openEngineManager(page, 'engine-probe-batch')

  const probeAll = page.getByTitle('探测全部已登记引擎，不受当前搜索与后端筛选影响。')
  await expect(probeAll).toHaveAttribute('title', /全部已登记引擎/)
  await probeAll.click()
  await expect(probeAll).toContainText(/探测中 \d\/3/)

  await expect(page.getByText('全部 3 个引擎探测完成。', { exact: true })).toBeVisible()
  const evidence = await page.evaluate(() => ({
    ids: window.__TAURI_BROWSER_TEST__.calls
      .filter(call => call.command === 'probe_engine_capabilities')
      .map(call => (call.payload as { engineId: string }).engineId)
      .sort(),
    active: window.__TAURI_BROWSER_TEST__.activeProbeCount,
    peak: window.__TAURI_BROWSER_TEST__.peakProbeCount,
  }))
  expect(evidence.ids).toEqual(['browser-rocm-engine', 'browser-test-engine', 'browser-vulkan-engine'])
  expect(evidence.active).toBe(0)
  expect(evidence.peak).toBe(2)
})

test('a failed engine does not stop the remaining batch probes', async ({ page }) => {
  await openEngineManager(page, 'engine-probe-batch-failure')

  await page.getByRole('button', { name: '一键探测全部' }).click()
  await expect(page.getByText('批量探测完成：2 成功，1 失败。', { exact: true })).toBeVisible()
  await expect(page.getByText('失败引擎：Browser Vulkan Engine', { exact: true })).toBeVisible()
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'probe_engine_capabilities').length
  ))).toBe(3)
})

test('automatic instance startup preserves the configured stagger without duplicates', async ({ page }) => {
  await page.goto('/?scenario=auto-start-stagger')

  await expect.poll(async () => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'start_server').length
  )), { timeout: 10_000 }).toBe(2)

  const starts = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls
    .filter(call => call.command === 'start_server')
    .map(call => ({ at: call.at, payload: call.payload as { instanceId?: string } })))
  expect(starts.map(call => call.payload.instanceId)).toEqual([
    'browser-test-instance',
    'browser-auto-start-second',
  ])
  expect(starts[1].at - starts[0].at).toBeGreaterThanOrEqual(2_900)
})

test('instance start reports an immediate transient state while the backend is pending', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'instances')
  })
  await page.goto('/?scenario=delayed-instance-start')

  const start = page.getByRole('button', { name: '启动', exact: true }).first()
  const status = page.locator('.instance-list-row .instance-process-status').first()
  await start.click()
  await expect(page.getByRole('button', { name: '启动中...', exact: true }).first()).toBeDisabled()
  await expect(status).toHaveAttribute('data-state', 'starting')
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'start_server').length
  ))).toBe(1)

  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releaseStart())
  await expect(page.getByRole('button', { name: '停止', exact: true }).first()).toBeEnabled()
  await expect(status).toHaveAttribute('data-state', 'running')
})

test('legacy unbound instances persist the host-selected engine before starting', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'instances')
  })
  await page.goto('/?scenario=unbound-instance')
  await page.getByRole('button', { name: '启动', exact: true }).first().click()
  await expect(page.getByRole('button', { name: '停止', exact: true }).first()).toBeEnabled()
  const calls = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.filter(call =>
    ['resolve_default_instance_engine', 'save_config', 'start_server'].includes(call.command)))
  expect(calls.map(call => call.command)).toEqual(['resolve_default_instance_engine', 'save_config', 'start_server'])
  expect(calls[2].payload).toMatchObject({ config: { engine_id: 'browser-test-engine' } })
})

test('runtime snapshots retire remembered daemon owners and leave a foreground replacement alone', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'instances')
  })
  await page.goto('/')
  const row = page.locator('.instance-list-row').first()
  await expect(row.getByRole('button', { name: '启动', exact: true })).toBeVisible()
  await page.evaluate(async () => {
    const id = 'browser-test-instance'
    await window.__TAURI_BROWSER_TEST__.emitEvent('runtime-service-status', {
      running: { [id]: { pid: 42, host: '127.0.0.1', port: 8080, startTime: 100 } }, previouslyManaged: [id], health: { [id]: 'ok' },
    })
  })
  await expect(row.getByRole('button', { name: '停止', exact: true })).toBeVisible()
  await expect(row.getByText('正常', { exact: true })).toBeVisible()
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('runtime-service-status', {
    running: { 'browser-test-instance': { pid: 42, host: '127.0.0.1', port: 8080, startTime: 200 } }, health: {},
  }))
  await expect(row.getByText('正常', { exact: true })).toHaveCount(0)
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('runtime-service-status', { running: {}, previouslyManaged: [] }))
  await expect(row.getByRole('button', { name: '停止', exact: true })).toBeVisible()
  // Even without a server-stopped event, a later authoritative tombstone converges.
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('runtime-service-status', {
    running: {}, previouslyManaged: ['browser-test-instance'],
  }))
  await expect(row.getByRole('button', { name: '启动', exact: true })).toBeVisible()
})

test('a transient updater failure is visible and a manual retry discovers the update', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('lang', 'zh-CN'))
  await page.goto('/?scenario=updater-retry')

  await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.updaterCheckCount)).toBe(1)
  const retry = page.getByRole('button', { name: '检查更新' })
  await expect(retry).toHaveAttribute('title', /temporarily unavailable/)
  await retry.click()

  await expect(page.getByRole('button', { name: '安装可用更新' })).toContainText('v2.9.37')
  await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.updaterCheckCount)).toBe(2)
})

test('updater downloads before quiescing the runtime and installs before relaunch', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('lang', 'zh-CN'))
  await page.goto('/?scenario=updater-install')

  await page.getByRole('button', { name: '安装可用更新' }).click()
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.some(call => call.command === 'plugin:process|restart')
  ))).toBe(true)
  const commands = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.map(call => call.command))
  expect(commands.filter(command => [
    'download_app_update', 'prepare_app_update', 'install_downloaded_app_update', 'plugin:process|restart',
  ].includes(command))).toEqual([
    'download_app_update', 'prepare_app_update', 'install_downloaded_app_update', 'plugin:process|restart',
  ])
  expect(commands).not.toContain('resume_app_after_update')
})

test('current MSI desktops check the direct MSI feed', async ({ page }) => {
  await page.goto('/?scenario=updater-direct-msi')
  await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls
    .find(call => call.command === 'plugin:updater|check')?.payload)).toMatchObject({ target: 'windows-x86_64-msi-direct' })
})

test('GitHub fallback resets progress and keeps the runtime serving until the mirrored package verifies', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('lang', 'zh-CN'))
  await page.goto('/?scenario=updater-mirror')
  await page.getByRole('button', { name: '安装可用更新' }).click()
  await expect(page.getByRole('button', { name: '正在下载并安装更新' })).toHaveText('75%')
  await page.evaluate(() => window.dispatchEvent(new Event('test-updater-switch')))
  const mirror = page.getByRole('button', { name: '正在从 GitHub 下载更新' })
  await expect(mirror).toHaveText('GitHub 0%')
  await page.evaluate(() => window.dispatchEvent(new Event('test-updater-progress')))
  await expect(mirror).toHaveText('GitHub 12%')
  const commands = () => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.map(call => call.command))
  expect(await commands()).not.toContain('prepare_app_update')
  await page.evaluate(() => window.dispatchEvent(new Event('test-updater-verified')))
  await expect.poll(commands).toContain('plugin:process|restart')
  expect((await commands()).filter(command => command === 'install_downloaded_app_update')).toHaveLength(1)
})

for (const choice of ['defer', 'confirm']) {
  test(`incompatible update requires an explicit maintenance decision: ${choice}`, async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('lang', 'zh-CN'))
    await page.goto(`/?scenario=updater-maintenance-${choice}`)
    const install = page.getByRole('button', { name: '安装可用更新' })
    await install.click()
    await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.some(call =>
      call.command === 'plugin:dialog|message' && (call.payload as { title?: string })?.title === '现在重启运行中的任务？'
    ))).toBe(true)
    if (choice === 'defer') await expect(install).toBeEnabled()
    else await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.some(call => call.command === 'plugin:process|restart'))).toBe(true)
    const calls = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls)
    expect(calls.filter(call => call.command === 'prepare_app_update').map(call => call.payload)).toEqual(
      (choice === 'defer' ? [false] : [false, true]).map(allowRestart => ({ targetContract: 'contract-0123456789abcdef', allowRestart }))
    )
    expect(calls.some(call => call.command === 'install_downloaded_app_update')).toBe(choice === 'confirm')
  })
}

test('updater installation failure remains recoverable and reports the error', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('lang', 'zh-CN'))
  await page.goto('/?scenario=updater-install-failure')

  const install = page.getByRole('button', { name: '安装可用更新' })
  await install.click()
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.some(call => (
      call.command === 'plugin:dialog|message'
      && JSON.stringify(call.payload).includes('browser test updater download failed')
    ))
  ))).toBe(true)
  await expect(install).toBeEnabled()
  const commands = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.map(call => call.command))
  expect(commands).not.toContain('prepare_app_update')
  expect(commands).not.toContain('install_downloaded_app_update')
  expect(commands).not.toContain('plugin:process|restart')
})

for (const scenario of ['updater-prepare-failure', 'updater-installer-failure']) {
  test(`${scenario} resumes runtime operations and allows a safe retry`, async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('lang', 'zh-CN'))
    await page.goto(`/?scenario=${scenario}`)
    const install = page.getByRole('button', { name: '安装可用更新' })
    await install.click()
    await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls
      .filter(call => call.command === 'resume_app_after_update').length)).toBe(1)
    await expect(install).toBeEnabled()
    await install.click()
    await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls
      .filter(call => call.command === 'resume_app_after_update').length)).toBe(2)
    const commands = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.map(call => call.command))
    expect(commands.filter(command => command === 'download_app_update')).toHaveLength(1)
    expect(commands.filter(command => command === 'prepare_app_update')).toHaveLength(2)
    expect(commands.filter(command => command === 'install_downloaded_app_update'))
      .toHaveLength(scenario === 'updater-prepare-failure' ? 0 : 2)
    expect(commands).not.toContain('plugin:process|restart')
  })
}

test('paused downloads restore from the backend snapshot and can resume', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'downloads')
  })
  await page.goto('/?scenario=download-resume')

  await expect(page.getByText('browser-model.gguf', { exact: true }).first()).toBeVisible()
  await page.getByTitle('▶ 继续').click()
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.some(call => call.command === 'resume_download_task')
  ))).toBe(true)
})

test('cluster workers load from persistence and a connection test refreshes their status', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'cluster')
  })
  await page.goto('/?scenario=cluster-worker')

  await expect(page.getByText('Browser Cluster Worker', { exact: true }).first()).toBeVisible()
  await page.getByRole('button', { name: '测试连接' }).click()
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.some(call => call.command === 'test_worker')
  ))).toBe(true)
  await expect(page.getByText('在线', { exact: true }).first()).toBeVisible()
})
