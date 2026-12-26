import { expect, test, type Page } from '@playwright/test'
import type { Instance, MonitoringFrame } from '../src/store/types'

async function open(page: Page, tab: string, scenario = 'docs-screenshots', lang = 'zh-CN') {
  await page.clock.setFixedTime(new Date('2026-11-01T12:00:00Z'))
  await page.addInitScript(({ tab, lang }) => {
    localStorage.setItem('lang', lang)
    localStorage.setItem('lastTab', tab)
  }, { tab, lang })
  await page.goto('/?scenario=' + scenario)
  await expect(page.locator('[data-nav-id="' + tab + '"]')).toHaveAttribute('aria-current', 'page')
}

test.afterEach(async ({ page }) => {
  await expect(page.locator('html')).toHaveAttribute('data-tauri-mock-unhandled', '[]')
})

for (const [width, height] of [[1024, 720], [1280, 800], [1920, 1080]]) {
  test(`first screen at ${width} by ${height} shows throughput, host, records and wall`, async ({ page }) => {
    await page.setViewportSize({ width, height })
    await open(page, 'perf')
    await expect(page.locator('[data-reading=speed]')).toContainText('46.6')
    await expect(page.locator('.live-plot .trace-drawing')).toBeInViewport({ ratio: 1 })
    await expect(page.locator('.monitor-records tbody tr')).toHaveCount(3)
    await expect(page.locator('.monitor-records tbody tr').last()).toBeInViewport({ ratio: 1 })
    await expect(page.locator('.host-instruments')).toBeInViewport({ ratio: 1 })
    await page.locator('[data-nav-id=bigscreen]').click()
    await expect(page.locator('[data-wall-rate=live]')).toContainText('46.6')
    await expect(page.locator('.monitor-fleet tbody tr')).toHaveCount(3)
    await expect(page.locator('.wall-footer summary')).toBeInViewport({ ratio: 1 })
    expect(await page.locator('[data-workspace-scroll]').evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1)
  })
}

test('the timeline shares the time cursor, changes range, and returns from a host reading', async ({ page }) => {
  await open(page, 'perf')
  const graph = page.locator('.live-plot .trace-scope')
  await graph.focus()
  await graph.press('End')
  const tip = graph.locator('.trace-tooltip')
  await expect(tip).toContainText('46.60 tok/s')
  await expect(tip).toContainText('预填充速度')
  await graph.press('ArrowLeft')
  await expect(tip).toContainText('44.90 tok/s')
  await graph.press('Escape')
  await expect(tip).toHaveCount(0)
  const bars = page.locator('.trace-bars > i')
  const count = await bars.count()
  expect(count).toBeGreaterThan(1)
  await page.getByRole('button', { name: '1 分钟', exact: true }).click()
  expect(await bars.count()).toBeLessThan(count)
  await page.locator('[data-reading=memory]').click()
  await expect(page.locator('.live-plot [data-trace=memory]')).toBeVisible()
  await page.locator('[data-reading=speed]').click()
  await expect(page.locator('.live-plot [data-trace=speed]')).toBeVisible()
})

test('a missing peer shows a subtotal, never an empty queue, and the selected row opens its own monitor', async ({ page }) => {
  await open(page, 'bigscreen', 'monitoring')
  await expect(page.locator('[data-wall-rate=live]')).toContainText('25.8')
  await page.evaluate(async () => {
    await window.__TAURI_BROWSER_TEST__.emitEvent('server-started', {
      instanceId: 'browser-stopped-instance', pid: 4712, port: 18082, host: '127.0.0.1', command: 'mock',
    })
  })
  await expect(page.locator('[data-wall-rate=partial]')).toContainText('25.8')
  await expect(page.locator('.wall-main-rate')).toContainText('小计')
  await expect(page.locator('.wall-main-rate')).toContainText('1/2')
  await expect(page.locator('[data-wall-queued]')).toHaveText('—')
  await page.locator('[data-fleet-id=browser-stopped-instance] button').click()
  await expect(page.locator('[data-guide=perf-select] select')).toHaveValue('browser-stopped-instance')
  await expect(page.locator('.monitor-state')).toContainText('等待采样')
})

test('mixed workloads keep independent units and drill through to the selected instance', async ({ page }) => {
  await open(page, 'bigscreen')
  await expect(page.locator('[data-wall-rate=live]')).toContainText('46.6')
  await page.evaluate(async () => {
    const module = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ module)
    const { instances, monitoringCurrentByInstance, hydrateMonitoringFrames } = useAppStore.getState()
    const frame: MonitoringFrame = monitoringCurrentByInstance['browser-test-instance']
    useAppStore.setState({ instances: instances.map((i: Instance) => ({ ...i, status: 'running' })) })
    hydrateMonitoringFrames([
      { ...frame, instanceId: 'browser-stopped-instance', sessionId: 'second',
        inference: { ...frame.inference!, decode: { ...frame.inference!.decode, value: 28.5 } }, queuedRequests: 3 },
      { ...frame, instanceId: 'browser-embedding-instance', sessionId: 'vector', workload: 'embedding',
        inference: null, itemsPerSecond: 145, inputTokensPerSecond: 3000, queuedRequests: 2 },
    ])
  })
  await expect(page.locator('[data-wall-rate=live]')).toContainText('75.1')
  await expect(page.locator('[data-wall-input]')).toHaveText('0.00tok/s')
  await expect(page.locator('[data-wall-queued]')).toHaveText('5')
  await expect(page.locator('.wall-stats')).toContainText('145 条/s')
  await page.locator('[data-fleet-id=browser-embedding-instance] button').click()
  await expect(page.locator('[data-guide=perf-select] select')).toHaveValue('browser-embedding-instance')
  await expect(page.locator('[data-reading=speed]')).toContainText('145条/s')
})

test('a stale wall clears current readings but retains measured history', async ({ page }) => {
  await open(page, 'bigscreen')
  await expect(page.locator('[data-wall-rate=live]')).toContainText('46.6')
  await page.clock.setFixedTime(new Date('2026-11-01T12:00:09Z'))
  await expect(page.locator('[data-wall-rate]')).toHaveText('—')
  await expect(page.locator('[data-wall-active]')).toHaveText('—')
  await expect(page.locator('.wall-performance .trace-drawing')).toBeVisible()
  await expect(page.locator('[data-fleet-id=browser-test-instance]')).toContainText('等待采样')
})

test('the wall can be entered full screen and left through a row without losing selection', async ({ page }) => {
  await open(page, 'bigscreen')
  await page.getByRole('button', { name: '全屏显示', exact: true }).click()
  await expect(page.getByRole('button', { name: '退出全屏', exact: true })).toBeVisible()
  await page.locator('[data-fleet-id=browser-stopped-instance] button').click()
  await expect(page.locator('[data-guide=perf-select] select')).toHaveValue('browser-stopped-instance')
  await expect(page.locator('.monitor-state')).toContainText('已停止')
  expect(await page.evaluate(() => Boolean(document.fullscreenElement))).toBe(false)
})

test('navigation density survives a reload and a round trip through the wall', async ({ page }) => {
  await page.setViewportSize({width: 1280, height: 800})
  await open(page, 'instances')
  await page.getByRole('button', { name: '收起导航' }).click()
  await page.reload()
  await expect(page.getByRole('button', { name: '展开导航' })).toBeVisible()
  await page.locator('[data-instance-monitor]').click()
  await expect(page.locator('[data-guide=perf-select] select')).toHaveValue('browser-test-instance')
  await page.locator('[data-nav-id=bigscreen]').click()
  await page.getByRole('button', { name: '返回监控', exact: true }).click()
  await expect(page.getByRole('button', { name: '展开导航' })).toBeVisible()
  await page.getByRole('button', { name: '展开导航' }).click()
  await expect(page.locator('[data-nav-id=perf] .shell-nav-name')).toBeVisible()
})

test('transfer totals open and focus the right section without operating on files', async ({ page }) => {
  await open(page, 'downloads')
  const target = page.locator('#download-paused button').first()
  await target.click()
  await expect(target).toHaveAttribute('aria-expanded','false')
  await page.locator('.download-counter').filter({ hasText: '已暂停' }).click()
  await expect(target).toHaveAttribute('aria-expanded','true')
  await expect(target).toBeFocused()
  await expect(target).toBeInViewport()
})

test('the first dashboard action opens the creator once and the rate opens monitoring', async ({ page }) => {
  await open(page, 'dashboard')
  const meters = page.locator('.dashboard-meter')
  await expect(meters).toHaveCount(4)
  const widths = await meters.evaluateAll(nodes => nodes.map(n => n.getBoundingClientRect().width))
  expect(new Set(widths).size).toBe(1)
  await page.getByRole('button', { name: '新建实例', exact: true }).click()
  const dialog = page.locator('[data-guide-dialog=create-instance]')
  await expect(dialog).toBeVisible()
  await dialog.getByRole('button', { name: '关闭', exact: true }).click()
  await page.locator('[data-nav-id=dashboard]').click()
  await page.locator('[data-nav-id=instances]').click()
  await expect(page.locator('.instance-inspector')).toBeVisible()
  await expect(dialog).toHaveCount(0)
  await page.locator('[data-nav-id=dashboard]').click()
  await page.locator('.dashboard-instance').first().click()
  await expect(page.locator('[data-guide=perf-select] select')).toHaveValue('browser-test-instance')
})

test('log level and text filters intersect without clearing the original events', async ({ page }) => {
  await open(page, 'logs')
  const output = page.locator('[data-log-console]')
  await expect(output).toBeVisible()
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('server-log-batch', {
    instanceId: 'browser-test-instance', lines: ['info OK', 'error one', 'warning two', 'error three'],
  }))
  await expect(output).toContainText('warning two')
  await page.locator('[data-log-filter=error]').click()
  await expect(output).not.toContainText('warning two')
  await expect(output).toContainText('error one')
  await page.locator('.log-workspace input').fill('three')
  await expect(output).toContainText('error three')
  await expect(output).not.toContainText('error one')
  await page.locator('.log-workspace input').clear()
  await page.locator('[data-log-filter=all]').click()
  await expect(output).toContainText('info OK')
  await expect(output).toContainText('warning two')
})

test('guide chapter search jumps from the keyboard and resets', async ({ page }) => {
  await open(page, 'guide')
  const field = page.getByRole('searchbox', { name: '搜索章节' })
  await field.fill('Monitoring Wall')
  await expect(page.locator('[data-guide-toc] button')).toHaveCount(1)
  await field.press('Enter')
  await expect(page.locator('.guide-content h2').filter({hasText:'监控大屏'})).toBeInViewport()
  await field.press('Escape')
  expect(await page.locator('[data-guide-toc] button').count()).toBeGreaterThan(10)
})

test('the live tab follows a restarted instance even while its last stored session is stopped', async ({ page }) => {
  await open(page, 'perf', 'monitoring')
  await page.locator('[data-guide=perf-select] select').selectOption('browser-stopped-instance')
  await expect(page.locator('.monitor-state')).toContainText('已停止')
  await page.evaluate(async () => {
    const id = 'browser-stopped-instance'
    await window.__TAURI_BROWSER_TEST__.emitEvent('server-started', {
      instanceId: id, pid: 4712, port: 18082, host: '127.0.0.1', command: 'mock',
    })
    const module = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ module)
    const { monitoringCurrentByInstance, hydrateMonitoringFrames } = useAppStore.getState()
    const frame: MonitoringFrame = monitoringCurrentByInstance['browser-test-instance']
    hydrateMonitoringFrames([{ ...frame, instanceId: id, sessionId: 'fresh-after-restart', queuedRequests: 7 }])
  })
  await expect(page.locator('.monitor-state')).toContainText('排队 7')
  await expect(page.locator('[data-reading=speed]')).toContainText('25.8')
  await expect(page.locator('.monitor-records tbody')).toHaveCount(0)
})

test('a six-instance wall pages without pushing monitoring controls below the window', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 720 })
  await open(page, 'bigscreen')
  await expect(page.locator('.monitor-fleet tbody tr')).toHaveCount(3)
  await page.evaluate(async () => {
    const module = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ module)
    const { instances } = useAppStore.getState()
    const extra = instances.map((i: Instance) => ({ ...i, id: 'more-' + i.id, name: 'More ' + i.name, status: 'stopped' }))
    useAppStore.setState({ instances: [...instances, ...extra] })
  })
  const fleet = page.locator('.monitor-fleet')
  await fleet.getByRole('button', {name:'自动翻页'}).click()
  await expect(fleet.getByRole('button', {name:'暂停翻页'})).toBeVisible()
  await fleet.getByRole('button', {name:'下一页'}).click()
  await expect(fleet).toContainText('More Qwen')
  await expect(fleet.getByRole('button', {name:'自动翻页'})).toBeVisible()
  await expect(page.locator('.wall-footer summary')).toBeInViewport({ratio:1})
  await fleet.getByRole('button', {name:'展开全部'}).click()
  await expect(fleet.locator('tbody tr')).toHaveCount(6)
  await fleet.getByRole('button', {name:'收起', exact:true}).click()
  await page.setViewportSize({width:1920,height:1080})
  await fleet.getByRole('button', {name:'上一页'}).click()
  await expect(fleet.locator('tbody tr')).toHaveCount(4)
  await expect(page.locator('.wall-footer summary')).toBeInViewport({ratio:1})
})


test('history compares only earlier matching runs and labels the source', async ({ page }) => {
  await open(page, 'instances')
  await expect(page.locator('.instance-inspector')).toBeVisible()
  await page.evaluate(() => {
    const mock = (window as any).__TAURI_INTERNALS__
    const invoke = mock.invoke.bind(mock)
    mock.invoke = async (command: string, args: unknown) => {
      const result = await invoke(command, args)
      if (command !== 'list_telemetry_sessions') return result
      const previous = { ...result[0], id: 'comparison-run', started_at: Date.now() - 900000,
        stopped_at: Date.now() - 600000, avg_tokens_per_sec: 34, duration_secs: 300 }
      return [...result, previous,
        { ...previous, id: 'other-model', model_path: 'other.gguf', avg_tokens_per_sec: 900 },
        { ...previous, id: 'other-backend', backend: 'other', avg_tokens_per_sec: 700 },
        { ...previous, id: 'later', stopped_at: Date.now(), avg_tokens_per_sec: 600 },
        { ...previous, id: 'other-config', config_hash: 'other', avg_tokens_per_sec: 500 }]
    }
  })
  await page.locator('[data-nav-id=perf]').click()
  await page.locator('.monitor-tabs').getByText('历史会话').click()
  const report = page.locator('.session-report')
  await expect(report).toContainText('历史会话 · 1 次')
  await expect(report.getByRole('columnheader', {name:'基线均值'})).toBeVisible()
  await expect(report.locator('tbody tr').first()).toContainText('34.00 tok/s')
  await expect(report.locator('tbody tr').first()).toContainText('+40%')
})

test('vector diagnostics preserve the session P95 while live mean latency changes', async ({ page }) => {
  await open(page, 'instances', 'monitoring&workload=vector')
  await expect(page.locator('.instance-inspector')).toBeVisible()
  await page.evaluate(async () => {
    const mock = (window as any).__TAURI_INTERNALS__
    const invoke = mock.invoke.bind(mock)
    mock.invoke = async (command: string, args: unknown) => {
      const result = await invoke(command, args)
      if (command === 'get_telemetry_session_detail') {
        result.analysis.vector_analysis = {
          workload: 'embedding', taskDurationP95Ms: 780, taskDurationP50Ms: 86,
          averageItemsPerSecond: 12, averageInputTokensPerSecond: 120, logAvailable: true,
          proxyAvailable: false, trend: [],
        }
      }
      return result
    }
    const module = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ module)
    const { monitoringCurrentByInstance: current, hydrateMonitoringFrames } = useAppStore.getState()
    hydrateMonitoringFrames([{ ...current['browser-test-instance'], averageLatencyMs: 110 }])
  })
  await page.locator('[data-nav-id=perf]').click()
  await expect(page.locator('.live-readings')).toContainText('110 ms')
  await expect(page.locator('.monitor-records .records-summary')).toContainText('780 ms')
  await page.locator('.monitor-tabs button').nth(2).click()
  await page.locator('[data-monitor-diagnostics] summary').click()
  const p95 = page.getByText('任务 P95', { exact: true }).first().locator('..').locator('..')
  await expect(p95).toContainText('780 ms')
  await expect(p95).not.toContainText('110 ms')
})
