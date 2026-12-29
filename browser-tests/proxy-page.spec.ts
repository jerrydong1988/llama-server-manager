import { expect, test } from '@playwright/test'

test.afterEach(async ({ page }) => {
  await expect(page.locator('html')).toHaveAttribute('data-tauri-mock-unhandled', '[]')
})

test('routing page documents OpenAI and Anthropic endpoints and compatibility boundaries', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'proxy')
  })
  await page.goto('/?scenario=proxy-routing')

  await page.getByRole('tab', { name: '路由设置' }).click()
  await page.locator('summary').filter({ hasText: '监听与 API 入口' }).click()
  await page.getByText('API 兼容入口', {exact:true}).click()
  const compatibility = page.getByRole('region', {name:'API 兼容入口'})
  await expect(compatibility).toContainText('OpenAI')
  await expect(compatibility).toContainText('Anthropic')
  await expect(compatibility).toContainText('/v1/chat/completions')
  await expect(compatibility).toContainText('/v1/responses')
  await expect(compatibility).toContainText('/v1/messages')
  await expect(compatibility).toContainText('/v1/messages/count_tokens')
  await expect(compatibility).toContainText('/v1/models')
  await expect(compatibility).toContainText('/slots')
  await expect(compatibility).toContainText('/ready')
  await expect(compatibility).toContainText('/metrics')
  await expect(compatibility).toContainText('--jinja')
  await expect(compatibility).toContainText('32 MiB')
})

test('route switches expose current state and saving refreshes runtime health', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'proxy')
  })
  await page.goto('/?scenario=proxy-routing')

  const routeSection = page.getByRole('tabpanel', { name: '路由与实例' })
  const healthyMetric = page.getByText('健康路由', { exact: true }).locator('..')
  await expect(healthyMetric.getByRole('definition')).toHaveText('1/1')

  await routeSection.getByRole('button', { name: '添加路由' }).click()
  const priority = routeSection.getByRole('spinbutton', { name: '优先级' })
  await priority.selectText()
  await priority.pressSequentially('-1')
  await expect(priority).toHaveValue('-1')
  await priority.fill('2147483648')
  await expect(routeSection.getByText(/优先级必须/)).toBeVisible()
  await priority.fill('-1')
  for (const [name, invalid, valid] of [['权重', '1.5', '1'], ['目标并发', '100001', '0']] as const) {
    const input = routeSection.getByRole('spinbutton', { name })
    await input.fill(invalid)
    await expect(input).toHaveAttribute('aria-invalid', 'true')
    await expect(page.getByTestId('proxy-header-save')).toBeDisabled()
    await input.fill(valid)
    await expect(input).toHaveAttribute('aria-invalid', 'false')
  }
  const routeSwitch = routeSection.getByRole('switch', { name: '路由启用状态' })
  await expect(routeSwitch).toBeChecked()
  await expect(routeSection.getByText('已启用', { exact: true })).toBeVisible()
  await expect(routeSection.getByText('待保存', { exact: true })).toBeVisible()
  await expect(routeSection.getByRole('combobox', { name: '目标' })).toHaveValue('browser-test-instance')
  await expect(page.getByTestId('proxy-header-save')).toBeDisabled()
  await expect(routeSection.getByRole('button', { name: '测试路由' })).toBeDisabled()

  await routeSwitch.click()
  await expect(routeSwitch).not.toBeChecked()
  await expect(routeSection.getByText('已禁用', { exact: true })).toBeVisible()
  await expect(page.getByTestId('proxy-header-save')).toBeEnabled()

  await routeSwitch.click()
  await routeSection.getByRole('textbox', { name: '对外模型名' }).fill('public-browser-model')
  await expect(page.getByTestId('proxy-header-save')).toBeEnabled()
  await page.getByTestId('proxy-floating-save-button').click()

  await expect(page.getByText('代理配置已保存并生效')).toBeVisible()
  await expect(healthyMetric.getByRole('definition')).toHaveText('1/1')
  await expect(routeSection.getByText('调度池', { exact: true })).toBeVisible()
  await page.getByText('路由匹配说明', {exact:true}).click()
  await expect(page.getByText(/显式规则会遮蔽对应实例的对外别名/)).toBeVisible()

  const savedRoute = await page.evaluate(() => {
    const call = [...window.__TAURI_BROWSER_TEST__.calls].reverse().find(item => item.command === 'save_proxy_config')
    const payload = call?.payload as { config?: { routes?: Array<Record<string, unknown>> } } | undefined
    return payload?.config?.routes?.[0]
  })
  expect(savedRoute).toMatchObject({
    priority: -1,
    enabled: true,
    weight: 1,
    max_concurrent_requests: 0,
    model_alias: 'public-browser-model',
    target_instance_id: 'browser-test-instance',
  })
})

test('production scheduling and scoped API keys round-trip through the settings UI', async ({ page }) => {
  await page.clock.install()
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'proxy')
  })
  await page.goto('/?scenario=proxy-routing')

  await page.getByRole('tab', { name:'路由设置' }).click()
  await page.locator('summary').filter({hasText:'模型调度'}).click()
  await page.getByRole('combobox', { name:'调度策略' }).selectOption('weighted')
  await expect(page.getByRole('switch', {name:'严格模型路由'})).toBeChecked()
  await page.locator('summary').filter({hasText:'浏览器来源（CORS）'}).click()
  const origins = page.locator('details').filter({has:page.getByRole('textbox', {name:'允许的 CORS Origin'})})
  await expect(origins).toContainText('当前不支持“一个 Key 只能调用某个模型”的逐路由授权')
  await expect(origins).toContainText('全部禁用会拒绝调用')
  await expect(origins).toContainText('http://localhost:3000')
  await page.getByRole('textbox', {name:'允许的 CORS Origin'}).fill('https://app.example.com')
  await page.getByRole('tab', {name:'API Key', exact:true}).click()
  await page.getByRole('button', {name:'添加 API Key'}).click()
  const keyInput = page.getByRole('textbox', { name: 'API Key（至少 16 字符）' })
  await expect(keyInput).toHaveAttribute('type', 'password')
  const generatedKey = await keyInput.inputValue()
  expect(generatedKey).toMatch(/^lsm_[0-9a-f]{32}$/)
  await page.getByRole('button', { name: '显示新 API Key（10 秒）' }).click()
  await expect(keyInput).toHaveAttribute('type', 'text')
  await expect(keyInput).toHaveValue(generatedKey)
  await page.clock.fastForward(10_000)
  await expect(keyInput).toHaveAttribute('type', 'password')
  await expect(page.getByRole('button', { name: '显示新 API Key（10 秒）' })).toBeVisible()
  await expect(page.getByRole('button', { name: '复制新 API Key' })).toBeVisible()
  const rpmInput = page.getByRole('spinbutton', { name: '每分钟请求数', exact: true })
  await expect(rpmInput).toHaveValue('0')

  await page.getByRole('button', {name:'保存此 Key'}).click()
  await expect(page.getByText('此 Key 已保存并生效')).toBeVisible()
  const keyOnly = await page.evaluate(() => [...window.__TAURI_BROWSER_TEST__.calls].reverse().find(call => call.command === 'save_proxy_config')?.payload)
  expect(keyOnly).toMatchObject({config:{routing_strategy:'priorityFailover', cors_allowed_origins:[],api_keys:[{name:'API Key 1'}]}})
  await page.getByRole('button', {name:'编辑 API Key 1', exact:true}).click()
  await page.getByRole('button', {name:'密钥', exact:true}).click()
  await expect(page.getByText('已不可逆哈希保存，无法显示原文；如已遗失，请输入新值轮换。')).toBeVisible()
  await expect(page.getByRole('button', {name:'显示新 API Key（10 秒）'})).toHaveCount(0)
  await expect(page.getByRole('button', {name:'复制新 API Key'})).toHaveCount(0)
  await page.getByRole('tab', {name:'路由设置'}).click()
  await expect(page.getByRole('combobox', {name:'调度策略'})).toHaveValue('weighted')
  await page.getByTestId('proxy-floating-save-button').click()
  await expect(page.getByText('代理配置已保存并生效')).toBeVisible()
  const savedConfig = await page.evaluate(() => {
    const call = [...window.__TAURI_BROWSER_TEST__.calls].reverse().find(item => item.command === 'save_proxy_config')
    return (call?.payload as { config?: Record<string, unknown> } | undefined)?.config
  })
  expect(savedConfig).toMatchObject({
    routing_strategy: 'weighted',
    strict_model_routing: true,
    max_concurrent_requests: 64,
    queue_timeout_ms: 1000,
    cors_allowed_origins: ['https://app.example.com'],
    api_keys: [{
      name: 'API Key 1',
      scopes: ['inference', 'discovery'],
      requests_per_minute: 0,
    }],
  })
})

test('route target pickers show running instances first and retain the selection across status updates', async ({ page }) => {
  await page.clock.install()
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'proxy')
  })
  await page.goto('/?scenario=proxy-route-health')

  await page.getByRole('button', { name: '编辑 public-browser-model' }).first().click()
  const target = page.getByRole('combobox', { name: '目标', exact: true })
  const groups = target.locator('optgroup')
  await expect(groups).toHaveCount(2)
  await expect(groups.first()).toHaveAttribute('label', '运行中 (1)')
  await expect(groups.last()).toHaveAttribute('label', '已停止 (1)')
  await expect(target.locator('option')).toHaveText(['请选择目标', 'Browser Parameter Regression · 运行中', 'Stopped Primary · 已停止'])
  await expect(target).toHaveValue('browser-stopped-instance')

  await target.press('b')
  await expect(target).toHaveValue('browser-test-instance')
  await page.evaluate(() => { window.__TAURI_BROWSER_TEST__.failProxyTargets = true })
  await page.clock.fastForward(5_000)
  await expect(groups).toHaveCount(1)
  await expect(groups).toHaveAttribute('label', '未知 (2)')
  await expect(target).toHaveValue('browser-test-instance')

  await page.evaluate(() => { window.__TAURI_BROWSER_TEST__.failProxyTargets = false })
  await page.clock.fastForward(5_000)
  await expect(groups.first()).toHaveAttribute('label', '运行中 (1)')
  await expect(target).toHaveValue('browser-test-instance')
  await target.selectOption('browser-stopped-instance')
  await expect(target).toHaveValue('browser-stopped-instance')

  await page.getByRole('tab', { name: '路由设置' }).click()
  await page.locator('summary').filter({ hasText: '模型调度' }).click()
  const defaultTarget = page.getByRole('combobox', { name: '默认实例' })
  await expect(defaultTarget).toHaveValue('')
  await expect(defaultTarget.locator('optgroup').first()).toHaveAttribute('label', '运行中 (1)')
})

test('route health separates enabled rules from currently healthy failover targets', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'proxy')
  })
  await page.goto('/?scenario=proxy-route-health')

  const healthyMetric = page.getByText('健康路由', { exact: true }).locator('..')
  await expect(healthyMetric.getByRole('definition')).toHaveText('1/2')

  const routeSection = page.getByRole('tabpanel', { name: '路由与实例' })
  const rows = routeSection.locator('tbody tr')
  await expect(rows).toHaveCount(2)
  await expect(rows.nth(0)).toContainText('目标已停止')
  await expect(rows.nth(1)).toContainText('调度池')

  await rows.nth(0).getByRole('button', { name: '测试路由' }).click()
  await expect(rows.nth(0)).toContainText('当前实际命中: Browser Parameter Regression')

  await rows.nth(1).getByRole('button', { name: '测试路由' }).click()
  await expect(rows.nth(1)).toContainText('测试通过，命中: Browser Parameter Regression')

  await page.evaluate(() => {
    window.__TAURI_BROWSER_TEST__.failProxyStatus = true
    window.__TAURI_BROWSER_TEST__.failProxyTargets = true
    window.__TAURI_BROWSER_TEST__.failRuntimeStatus = true
  })
  await expect(healthyMetric.getByRole('definition')).toHaveText('—', { timeout: 7_000 })
  await expect(rows.nth(0)).toContainText('目标状态未知')
  await expect(rows.nth(1)).toContainText('目标状态未知')
  const overview = page.locator('[data-guide="proxy-overview"]')
  await expect(overview.getByText('未知', { exact: true })).toBeVisible()

  await page.evaluate(() => {
    window.__TAURI_BROWSER_TEST__.failProxyStatus = false
    window.__TAURI_BROWSER_TEST__.failProxyTargets = false
    window.__TAURI_BROWSER_TEST__.failRuntimeStatus = false
  })
  await expect(healthyMetric.getByRole('definition')).toHaveText('1/2', { timeout: 7_000 })
  await expect(rows.nth(1)).toContainText('调度池')
  await expect(overview.getByText('运行中', { exact: true })).toBeVisible()
})

test('legacy empty route ids are repaired before row operations and save', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'proxy')
  })
  await page.goto('/?scenario=proxy-route-legacy-ids')

  const routeSection = page.getByRole('tabpanel', { name: '路由与实例' })
  const rows = routeSection.locator('tbody tr')
  await expect(rows).toHaveCount(2)
  await rows.nth(0).getByRole('button').first().click()
  const enabled = routeSection.getByRole('switch', {name:'路由启用状态'})
  await expect(enabled).toBeChecked()
  await enabled.click()
  await expect(enabled).not.toBeChecked()
  await rows.nth(1).getByRole('button').first().click()
  await expect(enabled).toBeChecked()
  await page.getByTestId('proxy-floating-save-button').click()

  const ids = await page.evaluate(() => {
    const call = [...window.__TAURI_BROWSER_TEST__.calls].reverse().find(item => item.command === 'save_proxy_config')
    const payload = call?.payload as { config?: { routes?: Array<{ id?: string }> } } | undefined
    return payload?.config?.routes?.map(route => route.id) ?? []
  })
  expect(ids).toHaveLength(2)
  expect(ids.every(Boolean)).toBe(true)
  expect(new Set(ids).size).toBe(2)
})

test('long routing edits keep a stable visible save action without relying on a repaint notice', async ({ page }) => {
  await page.clock.install()
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'proxy')
  })
  await page.goto('/?scenario=proxy-routing')

  const overview = page.locator('[data-guide="proxy-overview"]')
  await expect(overview).toContainText('路由服务')
  expect(await overview.evaluate(element => getComputedStyle(element).backdropFilter)).toBe('none')
  await page.getByRole('tab', {name:'路由设置'}).click()
  await page.locator('summary').filter({hasText:'流量治理与健康检查'}).click()
  await page.getByRole('checkbox', {name:'按 Key 轮转安排入场队列'}).check()

  const floatingSave = page.getByTestId('proxy-floating-save')
  await expect(floatingSave).toBeVisible()
  await expect(floatingSave).toContainText('未保存')
  await expect(page.getByTestId('proxy-floating-save-button')).toBeEnabled()

  await page.clock.fastForward(120_000)
  await expect(floatingSave).toBeVisible()
  await expect(page.getByTestId('proxy-floating-save-button')).toBeEnabled()

  await overview.scrollIntoViewIfNeeded()
  await expect(overview).toContainText('路由服务')
  await expect(overview.getByTestId('proxy-header-save')).toBeVisible()

  await page.getByTestId('proxy-floating-save-button').click()
  await expect(page.getByText('代理配置已保存并生效')).toBeVisible()
  await expect(floatingSave).toHaveCount(0)
})
