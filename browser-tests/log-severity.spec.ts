import { expect, test } from '@playwright/test'
import { classifyLogLevel } from '../src/logLevel'
import { rateNumber } from '../src/components/monitoring/inferenceThroughput'

test('structured levels win over message text and unstructured logs retain their fallback', () => {
  expect(classifyLogLevel('[WARN] request failed')).toBe('warning')
  expect(classifyLogLevel('level=ERROR event=load_failed')).toBe('error')
  expect(classifyLogLevel('event=load_failed kind=text')).toBe('error')
  expect(classifyLogLevel('event=load_failed_test')).toBe('info')
  expect(classifyLogLevel('log_level=error')).toBe('info')
  expect(classifyLogLevel('failed=0')).toBe('info')
  expect(classifyLogLevel('model load failed')).toBe('error')
  expect(classifyLogLevel('Telemetry warning: unavailable')).toBe('warning')
  expect(classifyLogLevel('模型加载失败')).toBe('error')
  expect(rateNumber(-0)).toBe(rateNumber(0))
  expect(rateNumber(-1)).toBe('—')
})

test('mixed engine log totals, filters and row colors follow explicit severity', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('lastTab', 'logs'))
  await page.goto('/')
  await expect(page.locator('[data-log-console]')).toBeVisible()
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('server-log-batch', {
    instanceId: 'browser-test-instance',
    lines: [
      '0.01.332.630 W resolve_fused_ops: Flash Attention not supported',
      '2026-12-30 04:15:01 [WARN] [cache] event=restore_failed reason=error',
      '2026-12-30 04:15:02 [ERROR] [loader] event=load_failed kind=text',
      '2026-12-30 04:15:03 [INFO] [tp] event=tp_goodbye_failed reason=error',
    ],
  }))
  await expect(page.locator('[data-log-filter=warn] strong')).toHaveText('2')
  await expect(page.locator('[data-log-filter=error] strong')).toHaveText('1')
  await expect(page.locator('[data-log-filter=info] strong')).toHaveText('1')
  await page.locator('[data-log-filter=warn]').click()
  await expect(page.locator('[data-log-row] .text-ui-warn')).toHaveCount(2)
  await expect(page.locator('[data-log-row]')).toHaveCount(2)
})

test('the dashboard and its inspector display idle vector throughput without a minus sign', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'en-US')
    localStorage.setItem('lastTab', 'dashboard')
  })
  await page.goto('/?scenario=monitoring&workload=vector')
  const row = page.locator('.dashboard-instance').first()
  await expect(row).toHaveText('12 items/s')
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('monitoring-frame', {
    instanceId: 'browser-test-instance', sessionId: 'browser-monitoring-session',
    sessionStartedAt: Date.now() - 120000, ts: Date.now(), workload: 'embedding', state: 'idle',
    itemsPerSecond: -0, throughput: 0, activeRequests: 0, queuedRequests: 0,
  }))
  await expect(row).toHaveText('0 items/s')
  await expect(page.getByTestId('dashboard-inspector').locator('.dashboard-live strong')).toHaveText('0 items/s')
})

test('reconnecting shows historical errors in logs without new alerts, while startup errors still count', async ({ page }) => {
  await page.addInitScript(() => { localStorage.setItem('lastTab', 'logs'); localStorage.setItem('lang', 'zh-CN') })
  await page.goto('/')
  await expect(page.locator('[data-log-console]')).toBeVisible()
  const statuses = await page.evaluate(async () => {
    const storePath = '/src/store.ts'
    const modelPath = '/src/components/monitoring/monitoringViewModel.ts'
    const { useAppStore } = await import(/* @vite-ignore */ storePath)
    const { buildServiceStatus } = await import(/* @vite-ignore */ modelPath)
    const status = (now = Date.now()) => buildServiceStatus({
      instances: [], downloads: [], logs: useAppStore.getState().recentLogs, now,
    })
    const instanceId = 'browser-test-instance'
    const emit = (lines: string[], replayed?: boolean) =>
      window.__TAURI_BROWSER_TEST__.emitEvent('server-log-batch', { instanceId, lines, replayed })
    await emit(['E restored failure', 'W restored warning'], true)
    await emit(['2001-03-04 11:16:00 [ERROR] legacy history'])
    const history = status()
    await emit(['E startup error'], false)
    const startup = status()
    await emit(['W live warning'])
    return [history, startup, status(), status(Date.now() + 301000)]
  })
  expect(statuses).toEqual([
    { status: 'healthy', alertCount: 0 }, { status: 'critical', alertCount: 1 },
    { status: 'critical', alertCount: 2 }, { status: 'healthy', alertCount: 0 },
  ])
  await expect(page.locator('[data-log-row]').filter({ hasText: '历史回放' })).toHaveCount(2)
  await expect(page.locator('[data-log-filter=error] strong')).toHaveText('3')
  await expect(page.locator('[data-log-filter=warn] strong')).toHaveText('2')
})

test('a large replay cannot evict a live alert from the global buffer', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('lastTab', 'logs'))
  await page.goto('/')
  await expect(page.locator('[data-log-console]')).toBeVisible()
  const kept = await page.evaluate(async () => {
    const storePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ storePath)
    const instanceId = 'browser-test-instance'
    await window.__TAURI_BROWSER_TEST__.emitEvent('server-log-batch', { instanceId, lines: ['E live failure'], replayed: false })
    await window.__TAURI_BROWSER_TEST__.emitEvent('server-log-batch', {
      instanceId, lines: Array(2000).fill('I history'), replayed: true,
    })
    return useAppStore.getState().recentLogs.at(-1).text
  })
  expect(kept).toBe('E live failure')
})

test('equal-time log rows keep unique activity IDs and show the newest live event first', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('lastTab', 'dashboard'))
  await page.goto('/')
  const recent = page.locator('.dashboard-activity')
  await expect(recent).toBeVisible()
  const ids = await page.evaluate(async () => {
    const storePath = '/src/store.ts'
    const modelPath = '/src/components/monitoring/monitoringViewModel.ts'
    const { useAppStore } = await import(/* @vite-ignore */ storePath)
    const { buildActivityFeed } = await import(/* @vite-ignore */ modelPath)
    const instanceId = 'browser-test-instance'
    const prefix = '2026-12-30 04:15:01 '
    const lines = [...Array(4).fill(prefix + '[INFO] started'), prefix + '[ERROR] failed']
    await window.__TAURI_BROWSER_TEST__.emitEvent('server-log-batch', { instanceId, lines, replayed: false })
    await window.__TAURI_BROWSER_TEST__.emitEvent('server-log-batch', { instanceId, lines: ['W old'], replayed: true })
    const logs = useAppStore.getState().recentLogs.filter((entry: {replayed?:boolean}) => !entry.replayed)
    return buildActivityFeed({ logs, requests: [], downloads: [], activeTasks: [], labels: {} }).map((item: {id:string}) => item.id)
  })
  expect(new Set(ids).size).toBe(5)
  await expect(recent.locator('[data-level]').first()).toHaveAttribute('data-level', 'error')
  await expect(recent.locator('[data-level]')).toHaveCount(4)
})
