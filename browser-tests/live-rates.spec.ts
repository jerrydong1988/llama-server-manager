import { test, expect, type Page } from '@playwright/test'

async function live(page: Page, lang = 'zh-CN') {
  await page.clock.setFixedTime(new Date('2026-11-01T12:00:00Z'))
  await page.setViewportSize({ width: 1280, height: 800 })
  await page.addInitScript(language => {
    localStorage.setItem('lang', language)
    localStorage.setItem('lastTab', 'perf')
  }, lang)
  await page.goto('/?scenario=docs-screenshots')
  await expect(page.locator('[data-reading=speed]')).toContainText('46.60')
}

async function fixture(page: Page, mode: string) {
  await page.evaluate(async mode => {
    const module = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ module)
    const state = useAppStore.getState()
    const id = 'browser-test-instance'
    const instance = state.instances.find((i: { id: string }) => i.id === id)
    const frame = state.monitoringCurrentByInstance[id]
    const now = Date.now()
    const rate = (value: number) => ({
      value, state: value ? 'live' : 'idle', source: value ? 'slots' : 'none', sampledAt: now,
      windowMs: 1000, covered: 1, expected: value ? 1 : 0,
    })
    window.__TAURI_BROWSER_TEST__.liveRates = () => {
      if (mode === 'offline') return null
      const prefill = rate(mode === 'input' ? 1211.247 : 0)
      const decode = rate(mode === 'input' || mode.startsWith('flm') || mode === 'routed' ? 0
        : mode === 'two' ? 46.95 : mode === 'first' ? 21.021 : mode === 'second' ? 32.455 : 31.091)
      const task = { slotId: 0, taskId: 7, phase: mode === 'input' ? 'prefill' : 'decode',
        prefillAverage: 1243.45, decodeAverage: mode === 'input' ? null : 27.249, decodeAverageEstimated: mode === 'estimate', decode, prefill }
      const tasks = mode.startsWith('flm') || mode === 'routed' ? [] : mode === 'two'
        ? [{ ...task, decode: rate(31.091) }, { ...task, slotId: 1, taskId: 8, decodeAverage: 15.005, decode: rate(15.859) }] : [task]
      return [{
        instanceId: id, sessionId: mode === 'prior' ? 'another-session' : frame.sessionId,
        pid: instance.pid, ts: now - (mode === 'old' ? 8000 : 0),
        inference: { prefill, decode: mode === 'flm-gpu' || mode === 'flm-npu' ? { ...rate(mode === 'flm-gpu' ? 40.448 : 12.041), source: 'flm' }
          : mode === 'gufo-engine' ? { ...rate(81.929), source: 'engine', windowMs: 1020 } : decode, tasks },
        flm: mode === 'flm-npu'
          ? { generating: true, since: now - 5000, promptTokens: 5151, prefillEstimate: 1275.6315,
            output: { ts: now, windowMs: 1245, rate: 12.041, average: 12.082 } }
          : mode === 'flm-gpu'
          ? { generating: true, since: now - 5000, promptTokens: 5155, prefillEstimate: 1835.173,
            output: { ts: now, windowMs: 1020, rate: 40.448, average: 39.704 } }
          : mode === 'flm-active' || mode === 'flm-estimate'
          ? { generating: true, since: now - 5000, promptTokens: 5151, prefillEstimate: 1308.689 } : undefined,
        streams: mode === 'gufo-transition'
          ? [{ id: 67, ts: now - 200, decode: null, prefill: 2491.8, decodeAverage: null, prefillAverage: 3010.5 }]
          : mode === 'flm-estimate'
          ? [{ id: 12, ts: now, estimated: true, decode: 12.02567, prefill: null, decodeAverage: 12.0043, prefillAverage: null }]
          : mode === 'routed' || mode === 'dup' || mode === 'gufo-engine'
          ? [{ id: 67, ts: now, decode: 29.25, prefill: null, decodeAverage: 28.806, prefillAverage: null }] : [],
        last: mode.startsWith('flm') ? { ts: now, decode: 25.004, prefill: 117.046 } : null,
      }]
    }
  }, mode)
}

test('live samples update independently of the canonical chart, retain precision and reject stale sessions', async ({ page }) => {
  await live(page)
  const speed = page.locator('[data-reading=speed]')
  const mean = page.locator('[data-request-average]')
  await fixture(page, 'first')
  await expect(speed).toContainText('21.02')
  await expect(speed).toContainText('槽位采样 · 近 1.00 秒')
  await fixture(page, 'second')
  await expect(speed).toContainText('32.46')
  await expect(mean).toContainText('27.25')
  await expect(mean).toContainText('本次请求平均')
  await expect(page.locator('.current-input')).toContainText('本次预填充平均')
  await expect(page.locator('.current-input')).toContainText('1,243.45')
  const last = await page.evaluate(async () => {
    const path = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ path)
    return useAppStore.getState().monitoringCurrentByInstance['browser-test-instance'].inference.decode.value
  })
  expect(last).toBeCloseTo(46.6)
  await fixture(page, 'estimate')
  await expect(mean).toContainText('≈27.25')
  await fixture(page, 'old')
  await expect(speed).toContainText('46.60')
  await fixture(page, 'prior')
  await expect(speed).toContainText('46.60')
  await fixture(page, 'input')
  await expect(page.locator('.current-input')).toContainText('1,211.25')
  await expect(speed).toContainText('0.00')
  await page.getByRole('button', { name: '预填充速度', exact: true }).click()
  await expect(page.locator('.prefill-metrics .current-input')).toContainText('1,211.25')
  await page.getByRole('button', { name: '任务实时', exact: true }).click()
  await expect(page.locator('.prefill-metrics .live-speed')).toContainText('1,211.25')
})

test('multiple slots, routed timings and completion-only rates never masquerade as one another', async ({ page }) => {
  await live(page, 'en-US')
  const speed = page.locator('[data-reading=speed]')
  await fixture(page, 'two')
  await expect(speed).toContainText('46.95')
  await expect(page.locator('[data-live-requests]')).toContainText('27.25')
  await expect(page.locator('[data-live-requests]')).toContainText('15.01')
  await fixture(page, 'dup')
  await expect(speed).toContainText('29.25')
  await expect(page.locator('[data-request-average]')).toContainText('28.81')
  await expect(page.locator('[data-live-requests]')).toContainText('31.09')
  await expect(page.locator('[data-live-requests]')).toContainText('29.25')
  await fixture(page, 'routed')
  await expect(page.locator('[data-live-requests]')).toHaveCount(0)
  await expect(speed).toContainText('29.25')
  await expect(page.locator('[data-request-average]')).toContainText('28.81')
  await fixture(page, 'flm')
  await expect(page.locator('[data-request-average]')).toContainText('Last request avg')
  await expect(page.locator('[data-request-average]')).toContainText('25.00')
  await expect(speed).not.toContainText('25.00')
  await fixture(page, 'offline')
  await expect(page.locator('.monitor-warning').first()).toContainText('Live channel unavailable')
})

test('old prompt-only stream cannot hide the active slot or overwrite its final input rate', async ({ page }) => {
  await live(page)
  await fixture(page, 'gufo-transition')
  await expect(page.locator('[data-reading=speed]')).toContainText('31.09')
  await expect(page.locator('[data-request-average]')).toContainText('27.25')
  await expect(page.locator('.current-input')).toContainText('1,243.45')
  await expect(page.locator('.monitor-phase')).toContainText('正在生成')
  await expect(page.locator('[data-live-requests]')).toHaveCount(0)
})

test('FLM distinguishes observed phases, optional token timings and completion', async ({ page }) => {
  await live(page)
  await fixture(page, 'flm-active')
  await expect(page.locator('.current-input')).toContainText('≈1,308.69')
  await expect(page.locator('[data-request-average]')).toContainText('—')
  await expect(page.locator('[data-reading=speed]')).toContainText('阶段用时 5 s')
  await fixture(page, 'flm-estimate')
  await expect(page.locator('[data-reading=speed]')).toContainText('≈12.03')
  await expect(page.locator('[data-request-average]')).toContainText('≈12.00')
  await fixture(page, 'flm')
  await expect(page.locator('[data-request-average]')).toContainText('25.00')
  await expect(page.locator('.current-input')).toContainText('117.05')
})

test('FLM GPU without routed logprobs displays estimates until engine completion', async ({ page }) => {
  await live(page)
  await fixture(page, 'flm-gpu')
  await expect(page.locator('[data-reading=speed]')).toContainText('≈40.45')
  await expect(page.locator('[data-request-average]')).toContainText('≈39.70')
  await expect(page.locator('.current-input')).toContainText('≈1,835.17')
  await expect(page.locator('.live-plot')).toContainText('按引擎输出时间戳估算')
  await fixture(page, 'flm')
  await expect(page.locator('[data-request-average]')).toContainText('25.00')
  await expect(page.locator('.current-input')).toContainText('117.05')
  await expect(page.locator('[data-request-average]')).not.toContainText('≈')
})

test('Gufo prefers its task clock and FLM NPU uses producer time without logprobs', async ({ page }) => {
  await live(page)
  await fixture(page, 'gufo-engine')
  await expect(page.locator('[data-reading=speed]')).toContainText('81.93')
  await expect(page.locator('[data-reading=speed]')).toContainText('引擎计时 · 近 1.02 秒')
  await expect(page.locator('[data-request-average]')).toContainText('27.25')
  await fixture(page, 'flm-npu')
  await expect(page.locator('[data-reading=speed]')).toContainText('≈12.04')
  await expect(page.locator('[data-request-average]')).toContainText('≈12.08')
  await expect(page.locator('.current-input')).toContainText('≈1,275.63')
})

test('the live source follows dashboard and wall and stops on non-monitoring pages', async ({ page }) => {
  await live(page)
  await fixture(page, 'live')
  await expect(page.locator('[data-reading=speed]')).toContainText('31.09')
  await page.locator('[data-nav-id=dashboard]').click()
  await expect(page.locator('.fleet-pulse')).toContainText('31.09')
  await expect(page.locator('.dashboard-instance').first()).toContainText('31.09')
  await page.locator('[data-nav-id=bigscreen]').click()
  await expect(page.locator('[data-wall-rate]')).toContainText('31.09')
  await page.locator('[data-nav-id=instances]').click()
  const reads = () => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.filter(i => i.command === 'get_live_inference').length)
  await expect(page.locator('.instance-inspector')).toBeVisible()
  const count = await reads()
  await page.waitForTimeout(1150)
  expect(await reads()).toBe(count)
  await expect(page.locator('html')).toHaveAttribute('data-tauri-mock-unhandled','[]')
})
