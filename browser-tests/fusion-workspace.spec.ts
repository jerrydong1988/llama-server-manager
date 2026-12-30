import { expect, test, type Page } from '@playwright/test'
import type { Instance } from '../src/store/types'

async function open(page: Page, tab: string, lang = 'zh-CN') {
  await page.clock.setFixedTime(new Date('2026-11-01T12:00:00Z'))
  await page.setViewportSize({ width: 1280, height: 800 })
  await page.addInitScript(({ tab, lang }) => {
    localStorage.setItem('lang', lang)
    localStorage.setItem('lastTab', tab)
  }, { tab, lang })
  await page.goto('/?scenario=docs-screenshots')
  await expect(page.locator('[data-nav-id="' + tab + '"]')).toHaveAttribute('aria-current', 'page')
  // The shell can highlight the tab before the instance list has selected a config target.
  if (tab === 'instances') await expect(page.locator('.instance-inspector h3')).toHaveText('Qwen3 8B Chat')
}

test.afterEach(async ({ page }) => {
  await expect(page.locator('html')).toHaveAttribute('data-tauri-mock-unhandled', '[]')
})

test('explicit instance switching, numeric shortcuts and deep links preserve the draft and target', async ({ page }) => {
  await open(page, 'dashboard')
  await expect(page.getByTestId('fleet-pulse')).toContainText('46.6')
  const host = page.getByTestId('dashboard-resources')
  const meters = await host.locator('[data-resource]').evaluateAll(nodes => nodes.map(node => ({
    key: node.getAttribute('data-resource'), width: node.clientWidth, top: node.getBoundingClientRect().top,
  })))
  expect(meters.map(row => row.key).sort()).toEqual(['cpu', 'gpu', 'memory', 'vram'])
  expect(meters.every((row, i) => row.width === meters[0].width && row.width > 0
    && (!i || row.top > meters[i - 1].top))).toBe(true)
  expect((await host.boundingBox())!.x).toBeGreaterThan((await page.getByTestId('fleet-pulse').boundingBox())!.x)
  await page.getByTestId('dashboard-inspector').getByRole('button', { name: '配置参数' }).click()
  const number = page.locator('[data-config-field=temp] input[type=number]')
  const slider = page.locator('[data-config-field=temp] input[type=range]')
  await number.fill('0.42')
  await slider.press('ArrowRight')
  await expect(number).toHaveValue('0.43')
  await number.fill('0.432189')
  await page.getByRole('button', { name: '切换实例', exact: true }).click()
  await page.locator('[data-target-id=browser-stopped-instance] button').click()
  await expect(page.locator('[data-config-target]')).toHaveAttribute('data-config-target', 'browser-stopped-instance')
  await page.locator('[data-instance-shortcuts=config] button').first().click()
  await expect(page.locator('[data-guide=perf-select] select')).toHaveValue('browser-stopped-instance')
  await page.locator('[data-service-id=browser-test-instance]').click()
  await expect(page.locator('[data-reading=speed]')).toContainText('46.6')
  await page.locator('[data-instance-shortcuts=perf] button').last().click()
  await expect(page.locator('.log-workspace select').first()).toHaveValue('browser-test-instance')
  await page.locator('[data-instance-shortcuts=logs] button').first().click()
  await expect(number).toHaveValue('0.432189')
  await expect(page.locator('[data-config-field="temp"]')).toHaveAttribute('data-config-emitted', 'true')
  await expect(page.getByTestId('config-command')).toBeInViewport()
})

test('parameter index keeps shortcuts from saving drafts or toggling a server', async ({ page }) => {
  await open(page, 'instances')
  await page.locator('[data-nav-id=config]').click()
  const temperature = page.locator('[data-config-field=temp] input[type=number]')
  await temperature.fill('0.8123')
  const actions = () => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls
    .map(call => call.command).filter(command => ['save_config', 'start_server', 'stop_server'].includes(command)))
  const before = await actions()
  await page.locator('.parameter-index-trigger').click()
  const index = page.locator('dialog.parameter-index')
  await index.getByRole('searchbox').press('Control+s')
  await index.getByRole('list').press('Control+Enter')
  await expect(index).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(index).not.toBeVisible()
  await expect(temperature).toHaveValue('0.8123')
  expect(await actions()).toEqual(before)
})

for (const lang of ['zh-CN', 'en-US']) {
  test('the pinned target and switch dialog distinguish shared prefixes and ports in ' + lang, async ({ page }) => {
    await open(page, 'instances', lang)
    await expect(page.locator('.instance-inspector')).toBeVisible()
    const prefix = 'Local-Q4_K_XL-' + 'same-prefix-'.repeat(8)
    await page.evaluate(async label => {
      const module = '/src/store.ts'
      const { useAppStore } = await import(/* @vite-ignore */ module)
      const items: Instance[] = useAppStore.getState().instances
      useAppStore.setState({ instances: items.map((item, i) => ({
        ...item, name: label + ['HIP', 'Vulkan', 'Embedding'][i],
        config: { ...item.config, port: i === 2 ? 18083 : 18081 },
      })) })
    }, prefix)
    await page.locator('[data-nav-id=config]').click()
    const target = page.locator('[data-config-target]')
    const trigger = target.getByRole('button', { name: lang === 'zh-CN' ? '切换实例' : 'Switch instance', exact: true })
    const modal = page.locator('dialog.target-dialog')
    await expect(target.locator('h2.target-name')).toHaveText(prefix + 'HIP')
    await expect(page.locator('.service-switchboard')).toHaveCount(0)
    const savesBefore = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.filter(c => c.command === 'save_config').length)
    await page.locator('[data-config-field=temp] input[type=number]').fill('0.8123')
    for (const width of [1024, 1280, 1946]) {
      await page.setViewportSize({ width, height: 800 })
      const scroller = page.locator('[data-workspace-scroll]')
      await scroller.evaluate(el => { el.scrollTop = el.scrollHeight })
      await expect(target).toBeInViewport({ ratio: 1 })
      expect((await target.boundingBox())!.y + (await target.boundingBox())!.height)
        .toBeLessThanOrEqual((await scroller.boundingBox())!.y + 1)
      await trigger.click()
      await modal.getByRole('searchbox').fill('18081')
      await expect(modal.locator('[data-target-id]')).toHaveCount(2)
      await expect(modal.locator('[aria-current=true] .target-name')).toHaveText(prefix + 'HIP')
      await page.keyboard.press('Control+s')
      await modal.locator('[data-target-id=browser-stopped-instance] button').focus()
      await page.keyboard.press('Control+Enter')
      await expect(modal).toBeVisible()
      expect(await page.locator('.target-name').evaluateAll(labels => labels.every(el =>
        el.scrollWidth <= el.clientWidth + 1 && el.scrollHeight <= el.clientHeight + 1))).toBe(true)
      await page.keyboard.press('Escape')
      await expect(modal).not.toBeVisible()
      await expect(target).toHaveAttribute('data-config-target', 'browser-test-instance')
    }
    await trigger.click()
    await modal.getByRole('searchbox').fill('Vulkan 18081')
    await modal.locator('[data-target-id=browser-stopped-instance] button').click()
    await expect(target.locator('h2.target-name')).toHaveText(prefix + 'Vulkan')
    await expect(target).toHaveAttribute('data-config-target', 'browser-stopped-instance')
    await expect(page.locator('#config-page-actions')).toBeInViewport()
    expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.filter(c => c.command === 'save_config').length)).toBe(savesBefore)
    await trigger.click()
    await modal.locator('[data-target-id=browser-test-instance] button').click()
    await expect(page.locator('[data-config-field=temp] input[type=number]')).toHaveValue('0.8123')
  })

  test('directory searches all engines without reading draft values in ' + lang, async ({ page }) => {
    await open(page, 'instances', lang)
    await page.locator('[data-nav-id=config]').click()
    await page.locator('.parameter-index-trigger').click()
    const index = page.locator('dialog.parameter-index')
    await expect(index).toBeVisible()
    const rows = index.locator('li[data-field-key]')
    const fields = await rows.evaluateAll(elements => elements.map(el => el.getAttribute('data-field-key')))
    expect(fields.length).toBeGreaterThanOrEqual(318)
    expect(new Set(fields).size).toBe(fields.length)
    expect(await index.innerText()).not.toContain('Qwen3-8B-Q4_K_M.gguf')
    for (const [term, field] of [
      ['--ctx-size', 'ctx_size'], ['上下文长度', 'ctx_size'], ['Temperature', 'temp'],
      ['gufo.think', 'gufo.think'], ['fastflowlm.backend', 'fastflowlm.backend'],
      ['key.dailyTokenLimit', 'key.dailyTokenLimit'], ['kv_checkpoint.enabled', 'kv_checkpoint.enabled'],
    ]) {
      await index.getByRole('searchbox').fill(term)
      await expect(index.locator('[data-field-key="' + field + '"]')).toBeVisible()
    }
    await page.keyboard.press('Escape')
    await expect(index).not.toBeVisible()
  })

  test('resizing keeps time labels and text outside stretched plot coordinates in ' + lang, async ({ page }) => {
    await open(page, 'dashboard', lang)
    for (const tab of ['dashboard', 'perf']) {
      await page.locator('[data-nav-id=' + tab + ']').click()
      const plot = page.locator(tab === 'dashboard' ? '.fleet-pulse' : '.live-plot')
      const label = plot.locator('.trace-times span').last()
      // Tick anchors intentionally have zero width. Measure painted text,
      // not the anchor or the responsive container around it.
      await expect(plot.locator('.trace-times')).toBeVisible()
      const widths: number[] = []
      const heights: number[] = []
      for (const width of [1280, 1140, 1139, 1024, 1280, 1600, 1920, 1280]) {
        await page.setViewportSize({ width, height: 800 })
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
        const glyphs = await label.evaluate(el => {
          const range = document.createRange()
          range.selectNodeContents(el)
          const box = range.getBoundingClientRect()
          return [box.width, box.height]
        })
        widths.push(glyphs[0])
        heights.push(glyphs[1])
        await expect(plot.locator('svg[preserveAspectRatio="none"] text')).toHaveCount(0)
        expect(await page.locator('[data-workspace-scroll]').evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1)
      }
      expect(Math.min(...widths)).toBeGreaterThan(0)
      expect(Math.min(...heights)).toBeGreaterThan(0)
      expect(Math.max(...widths) - Math.min(...widths)).toBeLessThan(1)
      expect(Math.max(...heights) - Math.min(...heights)).toBeLessThan(1)
    }
  })
}
