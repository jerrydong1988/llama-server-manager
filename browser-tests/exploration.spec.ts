import { expect, test } from '@playwright/test'
import { classifyLogLevel } from '../src/logLevel'
import { numberText } from '../src/components/monitoring/readingModel'

test('engine severity markers override message keywords and idle rates have no negative zero', () => {
  expect(classifyLogLevel('0.01.332.630 W resolve_fused_ops: Flash Attention not supported')).toBe('warning')
  expect(classifyLogLevel('0.01.332.630 W n_batch > n_ubatch: failed to use requested size')).toBe('warning')
  expect(classifyLogLevel('0.01.332.630 E load')).toBe('error')
  expect(classifyLogLevel('no errors')).toBe('info')
  expect(numberText(-0)).toBe('0')
  expect(numberText(-0.01, 1)).toBe('0')
})

test('a search with no assets hides file actions', async ({ page }) => {
  await page.addInitScript(() => { localStorage.setItem('lang', 'zh-CN'); localStorage.setItem('lastTab', 'model-repo') })
  await page.goto('/?scenario=model-tree-layout')
  const remove = page.getByRole('button', { name: '删除', exact: true })
  await expect(remove).toBeVisible()
  await page.locator('[data-guide=model-search] input').first().fill('xyz-no-such-model-qa')
  await expect(remove).toHaveCount(0)
})

test('engine filters hide stale details and distinguish no matches', async ({ page }) => {
  await page.addInitScript(() => { localStorage.setItem('lang', 'zh-CN'); localStorage.setItem('lastTab', 'engine') })
  await page.goto('/?scenario=windows-path-aliases')
  const name = page.getByText('Browser Test Engine', { exact: true })
  await expect(name.first()).toBeVisible()
  await page.locator('.engine-search input').fill('xyz-no-such-engine-qa')
  await expect(page.getByText(/没有匹配的引擎/)).toBeVisible()
  await expect(name).toHaveCount(0)
})

test('Worker save requires a nonblank host', async ({ page }) => {
  await page.addInitScript(() => { localStorage.setItem('lang', 'zh-CN'); localStorage.setItem('lastTab', 'cluster') })
  await page.goto('/?scenario=cluster-worker')
  await page.getByRole('button', { name: '添加 Worker' }).click()
  const save = page.getByRole('dialog').getByRole('button', { name: '保存' })
  await expect(save).toBeDisabled()
  await page.getByPlaceholder('192.168.x.x').first().fill('127.0.0.1')
  await expect(save).toBeEnabled()
})

test('Gufo clears model attachments and blocks a vector model in text mode', async ({ page }) => {
  await page.addInitScript(() => { localStorage.setItem('lang', 'zh-CN'); localStorage.setItem('lastTab', 'instances') })
  await page.goto('/?scenario=gufo')
  await page.getByRole('button', { name: '配置参数', exact: true }).last().click()
  const model = page.locator('input[id$="-model_path"]')
  const projector = page.locator('input[id$="-mmproj_path"]')
  await model.fill('Qwen4-35B-A3B-Q8_0.gguf')
  await projector.fill('Qwen4-mmproj.gguf')
  await model.fill('Qwen3-Embedding-0.6B-f16.gguf')
  await expect(projector).toHaveValue('')
  await expect(page.getByText(/不能用于 Gufo/)).toBeVisible()
  await expect(page.getByRole('button', { name: '校验并保存' })).toBeDisabled()
})

test('embedding preview explains the effective batch before save', async ({ page }) => {
  await page.addInitScript(() => { localStorage.setItem('lang', 'zh-CN'); localStorage.setItem('lastTab', 'instances') })
  await page.goto('/?scenario=docs-screenshots')
  await page.locator('.instance-list-row').filter({ hasText: 'Embedding Mini' }).click()
  await page.getByRole('button', { name: '配置参数', exact: true }).last().click()
  const search = page.getByRole('textbox', { name: '参数搜索' })
  await search.fill('--batch-size')
  await page.locator('[data-config-field="batch_size"] input[type=number]').fill('256')
  await search.fill('--ubatch-size')
  await page.locator('[data-config-field="ubatch_size"] input[type=number]').fill('128')
  await expect(page.getByText(/保存时批大小将调整为 128/).first()).toBeVisible()
  await page.getByRole('button', { name: '保存配置', exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.state.instances['browser-embedding-instance'].batch_size)).toBe(128)
})

test('row delete confirmation names its own instance', async ({ page }) => {
  await page.addInitScript(() => { localStorage.setItem('lang', 'zh-CN'); localStorage.setItem('lastTab', 'instances') })
  await page.goto('/?scenario=docs-screenshots')
  await page.locator('.instance-list-row').filter({ hasText: 'Qwen3 8B Chat' }).click()
  const row = page.locator('.instance-list-row').filter({ hasText: 'Embedding Mini' })
  await row.locator('summary').click()
  await row.getByRole('button', { name: '删除实例' }).click()
  await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls
    .find(call => call.command === 'plugin:dialog|message')?.payload)).toMatchObject({ message: expect.stringContaining('Embedding Mini') })
})

test('switching an existing embedding instance to a Gufo text profile cannot save the wrong model', async ({ page }) => {
  await page.addInitScript(() => { localStorage.setItem('lang', 'zh-CN'); localStorage.setItem('lastTab', 'instances') })
  await page.goto('/?scenario=docs-screenshots')
  const row = page.locator('.instance-list-row').filter({ hasText: 'Embedding Mini' })
  await expect(row).toBeVisible()
  const before = await page.evaluate(async () => {
    const path = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ path)
    const { engines } = useAppStore.getState()
    useAppStore.setState({ engines: [...engines, { ...engines[0], name: 'Gufo Test', id: 'gufo-test', kind: 'gufo' }] })
    return window.__TAURI_BROWSER_TEST__.calls.filter(c => c.command === 'save_config').length
  })
  await row.locator('button[title]').filter({ hasText: /CUDA|Vulkan|ROCm|CPU/i }).first().click()
  const picker = page.getByRole('dialog')
  await picker.getByRole('button', { name: /Gufo Test/ }).click()
  await expect(picker.getByRole('alert')).toContainText('不能用于 Gufo')
  expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.filter(c => c.command === 'save_config').length)).toBe(before)
  await expect(row).not.toContainText('Gufo Test')
})
