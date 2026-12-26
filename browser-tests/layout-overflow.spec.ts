import { expect, test, type Page } from '@playwright/test'

// Check painted content, not intrinsic select/input text widths. Scrollable
// tables and intentionally truncated labels are allowed to retain their text.
async function expectContainedLayout(page: Page) {
  await expect.poll(() => page.evaluate(() => {
    const issues: string[] = []
    for (const element of document.querySelectorAll<HTMLElement>('main div, main section, main aside, main dl, main dt, main dd, main code, main p, main h2, main h3, main label, main button, main input, main select, main textarea')) {
      const box = element.getBoundingClientRect()
      const style = getComputedStyle(element)
      if (!box.width || !box.height || style.visibility === 'hidden') continue
      const control = element.matches('input,select,textarea')
      if (!control && style.overflowX === 'visible' && element.scrollWidth > element.clientWidth + 2) {
        issues.push(`${element.tagName}: ${element.textContent?.slice(0, 70)}`)
      }
      if ((control || element.matches('[data-worker-actions] > button')) && element.parentElement) {
        const parent = element.parentElement.getBoundingClientRect()
        if (box.left < parent.left - 2 || box.right > parent.right + 2) issues.push(`control: ${element.getAttribute('aria-label') || element.tagName}`)
      }
    }
    return issues
  })).toEqual([])
}

async function openStressLayout(page: Page, language: string) {
  await page.addInitScript(lang => { localStorage.setItem('lang', lang); localStorage.setItem('lastTab', 'instances') }, language)
  await page.goto('/?scenario=docs-screenshots&layout=stress')
  await expect(page.getByRole('button', { name: 'B11046 (ROCm)', exact: true }).first()).toBeVisible()
}

test.afterEach(async ({ page }) => {
  await expect(page.locator('html')).toHaveAttribute('data-tauri-mock-unhandled', '[]')
})

for (const language of ['zh-CN', 'en-US']) {
  const zh = language === 'zh-CN'
  for (const width of [1024, 1280, 1920]) {
    test(`application panels contain long names at ${width}px in ${language}`, async ({ page }) => {
      await page.setViewportSize({ width, height: 900 })
      await openStressLayout(page, language)
      const tabs = await page.locator('[data-nav-id]').evaluateAll(items => items.map(item => item.getAttribute('data-nav-id')!))
      for (const tab of tabs) {
        await page.locator(`[data-nav-id="${tab}"]`).click()
        await page.waitForLoadState('networkidle')
        await expectContainedLayout(page)
        await page.getByRole('button', { name: zh ? '切换到明亮模式' : 'Switch to light mode', exact: true }).click()
        await expectContainedLayout(page)
        await page.getByRole('button', { name: zh ? '切换到深色模式' : 'Switch to dark mode', exact: true }).click()
      }
      await page.locator('[data-nav-id="proxy"]').click()
      const table = page.getByRole('table')
      const widths = await table.evaluate(element => ({ table: element.getBoundingClientRect().width, wrapper: element.parentElement!.clientWidth }))
      expect(Math.abs(widths.table - widths.wrapper)).toBeLessThanOrEqual(1)
      const action = table.getByRole('button', { name: zh ? '测试路由' : 'Test Route', exact: true }).first()
      await action.scrollIntoViewIfNeeded()
      await expect(action).toBeInViewport()
    })
  }

  test(`instance dialogs and expanded configuration contain long content in ${language}`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 1024, height: 900 })
    await openStressLayout(page, language)
    await page.locator('[data-guide="instance-create"]').click()
    const modal = page.locator('.fixed.inset-0.z-50')
    const engine = modal.locator('select')
    for (const value of ['browser-test-engine', 'browser-vulkan-engine', '']) {
      await engine.selectOption(value)
      const selectBox = await engine.boundingBox()
      const portBox = await modal.locator('input[type="number"]').boundingBox()
      expect(Math.abs(selectBox!.width - portBox!.width)).toBeLessThan(1)
      await expectContainedLayout(page)
    }
    await engine.selectOption('browser-test-engine')
    await modal.screenshot({ path: testInfo.outputPath('create-instance.png') })
    await modal.getByRole('button', { name: zh ? '关闭' : 'Close', exact: true }).click()
    await page.getByRole('button', { name: 'B11046 (ROCm)', exact: true }).first().click()
    await expectContainedLayout(page)
    await expect(modal.getByRole('button', { name: zh ? '关闭' : 'Close', exact: true })).toBeInViewport()
    await modal.getByRole('button', { name: zh ? '关闭' : 'Close', exact: true }).click()
    await page.getByRole('button', { name: zh ? '配置参数' : 'Configure', exact: true }).last().click()
    await page.getByRole('textbox', { name: zh ? '参数搜索' : 'Parameter Search', exact: true }).fill('--')
    await expect(page.locator('[data-config-field="rpc_servers"]')).toBeVisible()
    await expectContainedLayout(page)
    await page.locator('[data-nav-id="proxy"]').click()
    await page.getByRole('tab', { name: zh ? '使用统计' : 'Usage statistics', exact: true }).click()
    await expect(page.getByTestId('router-usage-panel')).toBeVisible()
    await expectContainedLayout(page)
  })

  test(`worker launch previews wrap long paths in ${language}`, async ({ page }) => {
    await page.setViewportSize({ width: 1024, height: 900 })
    await openStressLayout(page, language)
    await page.locator('[data-nav-id="cluster"]').click()
    await page.getByRole('button', { name: zh ? '本地启动' : 'Local Launch', exact: true }).click()
    const dialog = page.getByRole('dialog')
    await expectContainedLayout(page)
    await dialog.locator('input[type="radio"]').last().check()
    await dialog.locator('input[type="text"]').fill(`C:\\Models\\${'LongPath'.repeat(35)}`)
    await expectContainedLayout(page)
    await dialog.getByRole('button', { name: zh ? '取消' : 'Cancel', exact: true }).first().click()
    await page.getByRole('button', { name: zh ? '一键启动 Worker' : 'One-Click Launch Worker', exact: true }).click()
    await dialog.locator('input[type="text"]').last().fill(`C:\\Models\\${'LongPath'.repeat(35)}\\rpc-server.exe`)
    await dialog.getByRole('button', { name: zh ? '下一步' : 'Next', exact: true }).click()
    await dialog.getByRole('button', { name: zh ? '下一步' : 'Next', exact: true }).click()
    await expectContainedLayout(page)
  })
}

// The displayed filename is derived from the instance model path. Changing
// model inventory names alone does not exercise a long inspector value.
for (const lang of ['zh-CN', 'en-US']) {
  test(`long model metadata stays inside the inspector and preserves ports in ${lang}`, async ({ page }) => {
    await page.addInitScript(locale => {
      localStorage.setItem('lang', locale)
      localStorage.setItem('lastTab', 'dashboard')
    }, lang)
    await page.goto('/?scenario=docs-screenshots')
    const inspector = page.getByTestId('dashboard-inspector')
    await expect(inspector).toBeVisible()
    const filename = 'Local-Flash-Next-Multilingual-Q4_K_M-00001-of-00003.gguf'
    const longName = 'MultilingualModel'.repeat(16)
    const host = '2001:0db8:0000:1234:5678:0000:abcd:ef12'
    await page.evaluate(async ({ filename, longName, host }) => {
      const path = '/src/store.ts'
      const { useAppStore } = await import(/* @vite-ignore */ path)
      const state = useAppStore.getState()
      useAppStore.setState({
        instances: state.instances.map((row: {config: object}, i: number) => ({
          ...row, name: i ? longName + i : 'Local Flash', model: i ? longName + '.gguf' : filename,
          status: 'stopped', healthCheck: 'pending', config: { ...row.config, host, port: 18081 + i },
        })),
        engines: state.engines.map((engine: object) => ({ ...engine, name: longName })),
        downloadTasks: {}, downloadQueue: [],
      })
    }, { filename, longName, host })
    await expect(page.getByTestId('dashboard-actions')).toContainText(lang === 'zh-CN' ? '当前没有运行中的实例' : 'No running instances')
    const checkPorts = async () => {
      const endpoints = page.locator('.instance-endpoint')
      await expect(endpoints.first()).toBeVisible()
      expect(await endpoints.evaluateAll(elements => elements.every(el => {
        const port = el.lastElementChild!
        const rect = port.getBoundingClientRect()
        const container = el.getBoundingClientRect()
        return rect.right <= container.right + 1 && rect.left >= container.left - 1
          && port.scrollWidth <= port.clientWidth + 1 && /^:1808\d$/.test(port.textContent ?? '')
      }))).toBe(true)
    }
    for (const [width, height] of [[2560, 1363], [1024, 720], [1280, 800], [1536, 864]]) {
      await page.setViewportSize({ width, height })
      for (const index of [0, 1]) {
        await page.locator('.dashboard-select').nth(index).click()
        await expect(inspector.locator('dd').nth(1)).toHaveAttribute('title', index ? longName + '.gguf' : filename)
        await expectContainedLayout(page)
        await checkPorts()
        const bounds = await inspector.evaluate(el => {
          const list = el.querySelector('dl')!.getBoundingClientRect()
          const rows = Array.from(el.querySelectorAll('dl > div, dt, dd'))
          const values = Array.from(el.querySelectorAll('dd'))
          return {
            inside: rows.every(row => {
              const box = row.getBoundingClientRect()
              return box.left >= list.left - 1 && box.right <= list.right + 1
            }),
            aligned: values.every(value => Math.abs(value.getBoundingClientRect().right - list.right) < 1),
            modelVisible: values[1].scrollHeight <= values[1].clientHeight + 1,
          }
        })
        expect(bounds.inside).toBe(true)
        expect(bounds.aligned).toBe(true)
        if (!index) expect(bounds.modelVisible).toBe(true)
      }
    }
    await page.locator('[data-nav-id=instances]').click()
    await expect(page.locator('.instance-inspector')).toBeVisible()
    await checkPorts()
    await expectContainedLayout(page)
    await page.locator('.instance-inspector').getByRole('button', { name: lang === 'zh-CN' ? '配置参数' : 'Configure', exact: true }).click()
    const heading = page.locator('[data-config-target] [title="' + longName + '"]')
    await expect(heading).toBeVisible()
    expect(await heading.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && el.scrollHeight <= el.clientHeight + 1)).toBe(true)
    await expect(page.locator('[data-guide=config-save]')).toBeInViewport()
    await expectContainedLayout(page)
  })
}
