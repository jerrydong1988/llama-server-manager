import { expect, test, type Page } from '@playwright/test'

async function setup(page: Page, flags: string[], gufo = false) {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'instances')
  })
  await page.goto(gufo ? '/?scenario=gufo' : '/')
  await page.getByRole('button', { name: '配置参数', exact: true }).last().click()
  await page.evaluate(async additions => {
    const path = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ path)
    useAppStore.setState({ engines: useAppStore.getState().engines.map((engine: { capabilities: { supportedFlags: string[] } }) => ({
      ...engine, capabilities: { ...engine.capabilities, status: 'detected', versionStatus: 'detected',
        speculativeTypes: ['none', 'draft-mtp', 'draft-mtp-adaptive', 'ngram-mod'],
        reportedDefaultsVersion: 5, supportedFlags: [...engine.capabilities.supportedFlags, ...additions] },
    })) })
  }, flags)
}

test('optional prompt cache controls follow the binary and persist separately from checkpoints', async ({ page }) => {
  await setup(page, ['--cache-disk', '--cache-disk-max-size', '--cache-disk-min-tokens', '--kv-unified-preempt'])
  const options = page.locator('[data-engine-options]')
  await options.locator('summary').filter({ hasText: '提示缓存' }).click()
  await expect(options.getByText('双路预填充', { exact: true })).toHaveCount(0)
  await options.getByRole('combobox', { name: /磁盘提示缓存/ }).selectOption('on')
  await options.getByRole('spinbutton', { name: /磁盘上限/ }).fill('512')
  const pair = options.getByRole('combobox', { name: /统一 KV 抢占/ })
  await expect(pair.locator('option[value=off]')).toHaveJSProperty('disabled', true)
  await page.getByRole('button', { name: '保存配置', exact: true }).click()
  await expect(page.locator('html')).toHaveAttribute('data-tauri-mock-save-count', '1')
  const saved = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.state.instances['browser-test-instance'])
  expect(saved).toMatchObject({ engine_options: { 'cache-disk': 'on', 'cache-disk-max-size': '512' } })
})

test('Gufo adapters remain separate from llama.cpp flags', async ({ page }) => {
  await setup(page, ['--lora', '--steering-addition'], true)
  const options = page.locator('[data-engine-options]')
  await options.locator('summary').filter({ hasText: '文本适配器' }).click()
  await expect(options.getByRole('textbox', { name: /LoRA/ })).toBeVisible()
  await expect(options.getByRole('textbox', { name: /引导向量 · 叠加/ })).toBeVisible()
  await expect(options.getByText('磁盘提示缓存', { exact: true })).toHaveCount(0)
})

test('RDNA adaptive MTP replaces fixed depth and engine switches clear inherited HIP compatibility', async ({ page }) => {
  await setup(page, ['--spec-type', '--spec-draft-n-start'])
  const trigger = page.locator('[data-config-field="spec_type"]').getByRole('button', { name: '推测解码类型 (--spec-type)', exact: true })
  await trigger.click()
  const menu = page.getByRole('listbox', { name: '推测解码类型 (--spec-type)', exact: true })
  const fixed = menu.getByRole('checkbox', { name: 'draft-mtp', exact: true })
  await fixed.check()
  await expect(page.locator('[data-engine-options]').getByText('--spec-draft-n-start')).toHaveCount(0)
  await menu.getByRole('checkbox', { name: 'draft-mtp-adaptive', exact: true }).check()
  await expect(fixed).not.toBeChecked()
  await expect(page.locator('[data-engine-options]').getByText('--spec-draft-n-start')).toHaveCount(1)
  await page.keyboard.press('Escape')
  const flags = await page.evaluate(async () => {
    const path = '/src/gufo.ts'
    const { configForEngine, nativeHipPreferred } = await import(/* @vite-ignore */ path)
    const config = { engine_id: 'old', engine_kind: 'llama_cpp', hip_no_pinned: true }
    const engine = { id: 'rdna-boosts-new', kind: 'llama_cpp', backend: 'HIP', exe: 'llama-server' }
    return [configForEngine(config, engine).hip_no_pinned, nativeHipPreferred(engine),
      configForEngine(config, { ...engine, id: 'old' }).hip_no_pinned]
  })
  expect(flags).toEqual([false, true, true])
})
