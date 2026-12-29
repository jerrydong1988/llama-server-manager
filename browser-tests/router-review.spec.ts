import { expect, test, type Page } from '@playwright/test'

async function settings(page: Page, scenario: string) {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'proxy')
  })
  await page.goto('/?scenario=' + scenario)
  await page.getByRole('tab', { name: '路由设置' }).click()
  await page.locator('summary').filter({ hasText: '监听与 API 入口' }).click()
  return page.getByRole('spinbutton', { name: '端口', exact: true })
}

for (const fail of [false, true]) {
  test('stopping the background runtime preserves unsaved settings on ' + (fail ? 'failure' : 'success'), async ({ page }) => {
    const port = await settings(page, 'background-runtime-active')
    await port.fill('24031')
    await page.locator('summary').filter({ hasText: '独立后台运行时' }).click()
    if (fail) {
      await page.evaluate(() => {
        const api = (window as any).__TAURI_INTERNALS__
        const original = api.invoke
        api.invoke = async (command: string, ...args: unknown[]) => {
          if (command === 'stop_background_runtime') throw new Error('Background stop rejected')
          return original(command, ...args)
        }
      })
    }
    await page.getByRole('button', { name: '停止后台实例与路由' }).click()
    await page.getByRole('alertdialog').getByRole('button', { name: '确认停止全部' }).click()
    await expect(page.getByText(fail ? 'Background stop rejected' : '独立后台运行、托管实例和路由已停止。')).toBeVisible()
    await expect(port).toHaveValue('24031')
    await expect(page.getByRole('switch', { name: '独立后台运行时' })).toBeChecked({ checked: fail })
    expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.some(c => c.command === 'save_proxy_config'))).toBe(false)
    await page.getByTestId('proxy-header-save').click()
    await expect(page.getByText('代理配置已保存并生效')).toBeVisible()
    const saved = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.find(c => c.command === 'save_proxy_config')?.payload)
    expect(saved).toMatchObject({ config: { port: 24031, enabled: fail, runtime_service_enabled: fail } })
  })
}

test('invalid router integers prevent save and implicit start, without blocking independent key changes', async ({ page }) => {
  const port = await settings(page, 'proxy-routing&usageManagement=layout-stopped')
  const start = page.locator('[data-guide=proxy-overview]').getByRole('button', { name: '启动', exact: true })
  await expect(start).toBeEnabled()
  for (const input of ['', '0', '-1', '1.5', '65536']) {
    await port.fill(input)
    await expect(port).toHaveValue(input)
    await expect(page.getByText(/端口必须.*65535/)).toBeVisible()
    await expect(page.getByTestId('proxy-header-save')).toBeDisabled()
    await expect(page.getByTestId('proxy-floating-save-button')).toBeDisabled()
    await expect(start).toBeDisabled()
  }
  expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.some(c =>
    c.command === 'save_proxy_config' || c.command === 'start_proxy'))).toBe(false)
  await page.getByRole('tab', { name: 'API Key', exact: true }).click()
  await page.getByRole('button', { name: '添加 API Key' }).click()
  await page.getByRole('button', { name: '保存此 Key' }).click()
  await expect(page.getByText('此 Key 已保存并生效')).toBeVisible()
  const keyOnly = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.find(c => c.command === 'save_proxy_config')?.payload)
  expect(keyOnly).toMatchObject({ config: { port: 11435 } })
  await page.getByRole('tab', { name: '路由设置' }).click()
  await expect(port).toHaveValue('65536')
  await port.fill('65535')
  await expect(start).toBeEnabled()
  await page.locator('summary').filter({ hasText: '流量治理与健康检查' }).click()
  const concurrency = page.getByRole('spinbutton', { name: '全局最大并发' })
  await concurrency.fill('100001')
  await expect(concurrency).toHaveAttribute('aria-invalid', 'true')
  await expect(start).toBeDisabled()
  await concurrency.fill('100000')
  const interval = page.getByRole('spinbutton', { name: '健康检查间隔（毫秒）' })
  const timeout = page.getByRole('spinbutton', { name: '健康检查超时（毫秒）' })
  await interval.fill('1000')
  await expect(timeout).toHaveAttribute('aria-invalid', 'true')
  await expect(start).toBeDisabled()
  await timeout.fill('1000')
  await start.click()
  await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.some(c => c.command === 'start_proxy'))).toBe(true)
  const saved = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.filter(c => c.command === 'save_proxy_config').pop()?.payload)
  expect(saved).toMatchObject({ config: { port: 65535, max_concurrent_requests: 100000, health_check_timeout_ms: 1000 } })
})

for (const trigger of ['manual', 'discard', 'external']) {
  test('settings edited during ' + trigger + ' refresh survive the delayed reply', async ({ page }) => {
    const port = await settings(page, 'proxy-routing')
    const refresh = page.locator('[data-guide="proxy-overview"]').getByRole('button', { name: '刷新' })
    await expect(refresh).toBeEnabled()
    await expect(port).toHaveValue('11435')
    if (trigger === 'discard') {
      await page.locator('summary').filter({ hasText: '流量治理与健康检查' }).click()
      await page.getByRole('spinbutton', { name: '全局最大并发' }).fill('55555')
    }
    await page.evaluate(() => {
      const bridge = (window as any).__TAURI_INTERNALS__
      const original = bridge.invoke
      const gate = new Promise<void>(resolve => { bridge.releaseConfig = resolve })
      bridge.invoke = async (command: string, ...args: unknown[]) => {
        if (command === 'get_proxy_config') await gate
        return original(command, ...args)
      }
    })
    if (trigger === 'external') {
      await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('management-config-changed', {
        operation: 'routes.update', revision: 0,
      }))
    } else {
      await refresh.click()
      if (trigger === 'discard') await page.getByRole('alert').getByRole('button', { name: '刷新' }).click()
    }
    await expect(refresh).toBeDisabled()
    await port.fill('24031')
    await page.getByRole('tab', { name: '路由与实例' }).click()
    await expect(page.getByRole('button', { name: '添加路由' })).toBeDisabled()
    await page.evaluate(() => (window as any).__TAURI_INTERNALS__.releaseConfig())
    await expect(refresh).toBeEnabled()
    await expect(page.getByRole('button', { name: '添加路由' })).toBeEnabled()
    await page.getByRole('tab', { name: '路由设置' }).click()
    await expect(port).toHaveValue('24031')
    if (trigger === 'discard') await expect(page.getByRole('spinbutton', { name: '全局最大并发' })).not.toHaveValue('55555')
    await page.getByTestId('proxy-header-save').click()
    await expect(page.getByText('代理配置已保存并生效')).toBeVisible()
    const saved = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.find(c => c.command === 'save_proxy_config')?.payload)
    expect(saved).toMatchObject({ config: { port: 24031 } })
  })
}

test('editing a route invalidates the outstanding result for its previous alias', async ({ page }) => {
  await page.addInitScript(() => { localStorage.setItem('lang', 'zh-CN'); localStorage.setItem('lastTab', 'proxy') })
  await page.goto('/?scenario=proxy-route-health')
  const row = page.getByRole('tabpanel', { name: '路由与实例' }).locator('tbody tr').nth(1)
  await row.getByText('public-browser-model', { exact: true }).click()
  await page.evaluate(() => {
    const bridge = (window as any).__TAURI_INTERNALS__
    const original = bridge.invoke
    const gate = new Promise<void>(resolve => { bridge.releaseRoute = resolve })
    bridge.invoke = async (command: string, ...args: unknown[]) => {
      if (command === 'test_proxy_route') await gate
      return original(command, ...args)
    }
  })
  await row.getByRole('button', { name: '测试路由' }).click()
  await expect(row).toContainText('测试中')
  await page.getByRole('textbox', { name: '对外模型名' }).fill('changed-alias')
  await page.evaluate(() => (window as any).__TAURI_INTERNALS__.releaseRoute())
  await expect(row.getByRole('button', { name: '测试路由' })).toBeDisabled()
  await expect(row).toContainText('changed-alias')
  await expect(row).not.toContainText('测试通过')
})
