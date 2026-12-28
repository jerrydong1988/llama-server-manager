import { expect, test } from '@playwright/test'

test.afterEach(async ({ page }) => {
  await expect(page.locator('html')).toHaveAttribute('data-tauri-mock-unhandled', '[]')
})

test('runtime recovery clears bridge warnings while retaining workload failures', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('lang', 'zh-CN'))
  await page.goto('/')
  const connectionError = 'runtime lock is held but the authenticated service is unavailable'
  const workloadError = 'instance test exited unexpectedly (code 1)'
  await page.evaluate(({ connectionError, workloadError }) => {
    window.__TAURI_BROWSER_TEST__.emitEvent('runtime-service-status', { running: {}, lastError: workloadError })
    window.__TAURI_BROWSER_TEST__.emitEvent('runtime-service-error', { error: connectionError })
  }, { connectionError, workloadError })
  await expect(page.getByText(`background runtime: ${connectionError}`, { exact: true })).toBeVisible()
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent(
    'runtime-service-status', { running: {}, lastError: null },
  ))
  await expect(page.getByText(`background runtime: ${connectionError}`, { exact: true })).toHaveCount(0)
  await expect(page.getByText(`background runtime: ${workloadError}`, { exact: true })).toBeVisible()
  expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.some(
    call => call.command === 'clear_runtime_service_error',
  ))).toBe(false)

  // A new outage must still be visible; matching active errors must not vanish.
  await page.evaluate(({ connectionError }) => {
    window.__TAURI_BROWSER_TEST__.emitEvent('runtime-service-error', { error: connectionError })
    window.__TAURI_BROWSER_TEST__.emitEvent('runtime-service-status', { running: {}, lastError: connectionError })
  }, { connectionError })
  await expect(page.getByText(`background runtime: ${connectionError}`, { exact: true })).toBeVisible()
})

test('cleared runtime exit warnings stay dismissed until a new failure occurs', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
  })
  await page.goto('/')

  const instanceId = 'runtime-warning-instance'
  const runtimeError = `instance ${instanceId} exited unexpectedly (code 1)`
  const warningText = `background runtime: ${runtimeError}`
  await page.evaluate(({ runtimeError }) => window.__TAURI_BROWSER_TEST__.emitEvent(
    'runtime-service-status',
    { running: {}, lastError: runtimeError },
  ), { runtimeError })

  const warning = page.getByText(warningText, { exact: true })
  await expect(warning).toBeVisible()
  const banner = page.getByText('运行警告', { exact: true }).locator('../..')
  await banner.getByRole('button', { name: '清除', exact: true }).click()
  await expect(warning).toHaveCount(0)
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.some(call => call.command === 'clear_runtime_service_error')
  ))).toBe(true)

  await page.evaluate(({ runtimeError }) => window.__TAURI_BROWSER_TEST__.emitEvent(
    'runtime-service-status',
    { running: {}, lastError: runtimeError },
  ), { runtimeError })
  await expect(warning).toHaveCount(0)

  await page.evaluate(({ instanceId }) => window.__TAURI_BROWSER_TEST__.emitEvent(
    'server-started',
    { instanceId, pid: 4244, port: 18080, host: '127.0.0.1', command: 'llama-server' },
  ), { instanceId })
  await page.evaluate(({ runtimeError }) => window.__TAURI_BROWSER_TEST__.emitEvent(
    'runtime-service-status',
    { running: {}, lastError: runtimeError },
  ), { runtimeError })
  await expect(warning).toBeVisible()
})

test('active workloads offer verified background handoff as the primary exit action', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
  })
  await page.goto('/')
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent(
    'proxy-exit-confirmation-requested',
    { backgroundServiceMode: false },
  ))

  const dialog = page.getByRole('dialog', { name: '后台实例或路由仍在运行' })
  await expect(dialog).toBeVisible()
  await expect(dialog.getByRole('button', { name: '启用后台并退出' })).toBeVisible()
  await expect(dialog.getByRole('button', { name: '保持托盘运行' })).toBeVisible()
  await expect(dialog.getByRole('button', { name: '停止实例与路由并退出' })).toBeVisible()

  await dialog.getByRole('button', { name: '启用后台并退出' }).click()
  await expect(dialog.getByRole('button', { name: '正在验证后台接管…' })).toBeDisabled()
  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.some(call => call.command === 'enable_background_and_quit')
  ))).toBe(true)
})

for (const lang of ['zh-CN', 'en-US']) {
  test('stop and quit reports backend stages without handoff or invented progress ' + lang, async ({ page }) => {
    const zh = lang === 'zh-CN'
    await page.addInitScript(locale => localStorage.setItem('lang', locale), lang)
    await page.goto('/')
    await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('proxy-exit-confirmation-requested', {}))
    await page.getByRole('button', { name: zh ? '停止实例与路由并退出' : 'Stop instances, routing, and exit' }).click()
    const dialog = page.getByRole('dialog', { name: zh ? '正在停止服务并退出' : 'Stopping services and exiting' })
    await expect(dialog).toBeVisible()
    await expect(dialog).not.toContainText(zh ? '后台接管' : 'handoff')
    await expect(dialog.getByRole('progressbar')).toHaveCount(0)
    const progress = async (stage: string, bytes?: number, total?: number) => page.evaluate(payload =>
      window.__TAURI_BROWSER_TEST__.emitEvent('runtime-exit-progress', payload),
      { stage, bytes, total, slot: 0, instanceId: 'browser-test-instance', index: 1, count: 2 })
    await progress('writing', 2 ** 30)
    await expect(dialog).toContainText(zh ? '正在保存 KV 缓存' : 'Saving KV cache')
    await expect(dialog).toContainText('1.00 GiB')
    await expect(dialog).toContainText('1 / 2')
    await expect(dialog.getByRole('progressbar')).toHaveCount(0)
    await progress('verifying', 2 ** 31, 2 ** 33)
    await expect(dialog.getByRole('progressbar')).toHaveAccessibleName(zh ? '正在校验已写入的 KV 缓存' : 'Verifying saved KV cache')
    await expect(dialog).toContainText('2.00 GiB / 8.00 GiB')
    await expect(dialog).toContainText('25%')
    await progress('stopping')
    await expect(dialog).toContainText(zh ? '正在关闭推理引擎' : 'Stopping inference engine')
    await expect(dialog.getByRole('progressbar')).toHaveCount(0)
    await progress('finishing')
    await expect(dialog).toContainText(zh ? '正在保存设置并关闭窗口' : 'Saving settings and closing the window')
    expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.filter(
      c => ['quit_app', 'enable_background_and_quit'].includes(c.command)).map(c => c.command))).toEqual(['quit_app'])
  })
}

test('a failed stop restores actions and never reports a handoff failure', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('lang', 'zh-CN'))
  await page.goto('/?scenario=stop-exit-error')
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('proxy-exit-confirmation-requested', {}))
  const button = page.getByRole('button', { name: '停止实例与路由并退出' })
  await button.click()
  await expect(page.getByRole('alert')).toContainText('退出失败')
  await expect(page.getByRole('alert')).not.toContainText('后台接管失败')
  await expect(button).toBeEnabled()
})

test('failed handoff keeps the UI open and exposes the backend error', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
  })
  await page.goto('/?scenario=background-detach-error')
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent(
    'proxy-exit-confirmation-requested',
    { backgroundServiceMode: false },
  ))

  const dialog = page.getByRole('dialog', { name: '后台实例或路由仍在运行' })
  await dialog.getByRole('button', { name: '启用后台并退出' }).click()
  await expect(dialog.getByRole('alert')).toContainText('Browser test background handoff failed')
  await expect(dialog.getByRole('button', { name: '启用后台并退出' })).toBeEnabled()
})

test('tray handoff failures reopen a recoverable error dialog', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
  })
  await page.goto('/?scenario=background-detach-error')
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent(
    'background-detach-failed',
    { error: 'Runtime receipt mismatch' },
  ))

  const dialog = page.getByRole('alertdialog', { name: '后台接管失败' })
  await expect(dialog).toContainText('Runtime receipt mismatch')
  await dialog.getByRole('button', { name: '重新验证并退出' }).click()
  await expect(dialog).toContainText('Browser test background handoff failed')
})

test('destructive background shutdown stays in routing settings behind confirmation', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'proxy')
  })
  await page.goto('/?scenario=background-runtime-active')

  await page.getByRole('tab', {name:'路由设置'}).click()
  await page.locator('summary').filter({hasText:'独立后台运行时'}).click()
  await page.getByRole('button', { name: '停止后台实例与路由' }).click()
  const dialog = page.getByRole('alertdialog', { name: '确认停止全部后台工作负载？' })
  await expect(dialog).toBeVisible()
  await dialog.getByRole('button', { name: '确认停止全部' }).click()

  await expect.poll(() => page.evaluate(() => (
    window.__TAURI_BROWSER_TEST__.calls.some(call => call.command === 'stop_background_runtime')
  ))).toBe(true)
  await expect(page.getByText('独立后台运行、托管实例和路由已停止。')).toBeVisible()
})
