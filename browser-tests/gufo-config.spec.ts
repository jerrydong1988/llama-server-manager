import { expect, test } from '@playwright/test'

test('Flash-Next YaRN presets save the total context and leave the output budget independent', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'instances')
  })
  await page.goto('/?scenario=gufo')
  const configure = page.getByRole('button', { name: '配置参数', exact: true }).last()
  await configure.click()
  const yarn = page.getByRole('checkbox', { name: '启用 YaRN' })
  const family = page.locator('select[id$="-model_family"]')
  const context = page.getByRole('spinbutton', { name: '上下文 Token 数', exact: true })
  const maxTokens = page.getByLabel('最大输出 Token 数', { exact: false })
  const originalMax = await maxTokens.inputValue()
  const lastPreview = () => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls
    .filter(call => call.command === 'generate_server_command').pop()?.payload)
  await expect(yarn).not.toBeChecked()
  for (const [preset, size] of [['384K', 393216], ['512K', 524288]] as const) {
    await page.getByRole('button', { name: preset, exact: true }).click()
    await expect(yarn).toBeChecked()
    await expect(context).toHaveValue(String(size))
    await expect(maxTokens).toHaveValue(originalMax)
    await page.getByRole('button', { name: '预览命令', exact: true }).click()
    await expect.poll(lastPreview).toMatchObject({
      config: { ctx_size: size, gufo: { enable_yarn: true } },
    })
  }
  await page.getByRole('button', { name: '校验并保存', exact: true }).click()
  await expect(page.getByText('配置已保存', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: '返回实例列表', exact: true }).click()
  await configure.click()
  await expect(yarn).toBeChecked()
  await expect(context).toHaveValue('524288')
  await yarn.uncheck()
  await page.getByRole('button', { name: '预览命令', exact: true }).click()
  await expect(page.getByRole('alert')).toContainText('超过此额度时请开启 YaRN')
  await context.fill('32768')
  await page.getByRole('button', { name: '预览命令', exact: true }).click()
  await expect.poll(lastPreview).toMatchObject({
    config: { ctx_size: 32768, gufo: { enable_yarn: false } },
  })
  await page.getByRole('button', { name: '384K', exact: true }).click()
  await family.selectOption('qwen38_27b')
  await expect(yarn).toHaveCount(0)
  await page.getByRole('button', { name: '预览命令', exact: true }).click()
  await expect.poll(lastPreview).toMatchObject({
    config: { gufo: { model_family: 'qwen38_27b', enable_yarn: false } },
  })
  await family.selectOption('qwen38_flash_next')
  await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    useAppStore.setState({ engines: useAppStore.getState().engines.map((engine: { capabilities: object }) => ({
      ...engine, capabilities: { ...engine.capabilities, supportedFlags: ['--context'], reportedDefaultsVersion: 4 },
    })) })
  })
  await expect(yarn).toBeDisabled()
  await expect(page.getByRole('button', { name: '512K', exact: true })).toBeDisabled()
})

test('Qwen4 native 1M can be selected at creation and restored from the Gufo settings page', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'instances')
  })
  await page.goto('/?scenario=gufo')
  await page.locator('[data-guide="instance-create"]').waitFor()
  await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    const { models } = useAppStore.getState()
    const file = 'Qwen4-35B-A3B-Q4.gguf'
    const model = models[0]
    useAppStore.setState({ models: [...models, { ...model, id: 'native-qwen4', name: file,
      path: model.path.replace(/[^\\\\/]+$/, file), context_length: 1_048_576 }] })
  })
  await page.locator('[data-guide="instance-create"]').click()
  const modal = page.getByRole('dialog', { name: '创建新实例' })
  await modal.getByRole('textbox').first().fill('Qwen4 native test')
  await modal.getByRole('combobox').selectOption({ label: 'Gufo' })
  const quick = modal.getByRole('button', { name: '原生 1M', exact: true })
  await expect(quick).toHaveCount(0)
  await modal.getByRole('button', { name: '从模型仓库选择' }).click()
  await page.getByRole('button', { name: /Qwen4-35B-A3B-Q4.gguf/ }).click()
  await expect(quick).toHaveAttribute('aria-pressed', 'false')
  await quick.click()
  await expect(quick).toHaveAttribute('aria-pressed', 'true')
  await modal.getByRole('button', { name: '创建实例', exact: true }).click()
  await expect(modal).toHaveCount(0)
  const configure = page.getByRole('button', { name: '配置参数', exact: true }).last()
  await configure.click()
  const context = page.getByRole('spinbutton', { name: '上下文 Token 数', exact: true })
  const preset = page.getByRole('button', { name: '原生 1M', exact: true })
  await expect(context).toHaveValue('1048576')
  await expect(page.getByRole('checkbox', { name: '启用 YaRN' })).toHaveCount(0)
  const output = page.getByLabel('最大输出 Token 数', { exact: false })
  await output.fill('2048')
  await page.getByLabel('并发会话数').selectOption('2')
  await context.fill('65536')
  await expect(preset).toHaveAttribute('aria-pressed', 'false')
  await preset.click()
  await expect(preset).toHaveAttribute('aria-pressed', 'true')
  await page.getByRole('button', { name: '预览命令', exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls
    .filter(call => call.command === 'generate_server_command').pop()?.payload)).toMatchObject({
      config: { ctx_size: 1048576, ctx_size_auto: false, n_predict: 2048,
        gufo: { model_family: 'qwen4_35b_a3b', sessions: 2, enable_yarn: false } },
    })
  await page.getByRole('button', { name: '校验并保存', exact: true }).click()
  await expect(page.getByText('配置已保存', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: '返回实例列表', exact: true }).click()
  await configure.click()
  await expect(context).toHaveValue('1048576')
  await expect(output).toHaveValue('2048')
  await expect(page.getByLabel('并发会话数')).toHaveValue('2')
  await page.locator('select[id$="-model_family"]').selectOption('qwen38_flash_next')
  await expect(preset).toHaveCount(0)
  await expect(page.getByRole('button', { name: '384K', exact: true })).toBeVisible()
})

test('an inherited Gufo engine key can be cleared before saving an official build', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'en-US')
    localStorage.setItem('lastTab', 'instances')
  })
  await page.goto('/?scenario=gufo')
  await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    const store = useAppStore.getState()
    const instance = store.instances.find((item: { id: string }) => item.id === 'browser-test-instance')
    store.updateInstance(instance.id, { config: { ...instance.config, api_key: 'legacy-test-key' } })
    useAppStore.setState({ engines: store.engines.map((engine: { capabilities: object }) => ({ ...engine,
      capabilities: { ...engine.capabilities, supportedFlags: ['--model'], reportedDefaultsVersion: 4 } })) })
  })
  await page.getByRole('button', { name: 'Configure', exact: true }).last().click()
  const field = page.getByLabel('Engine API key', { exact: true })
  await expect(field).toHaveAttribute('type', 'password')
  await field.fill('')
  await expect(field).toBeVisible()
  await page.getByRole('button', { name: 'Validate and save' }).click()
  await expect(page.getByRole('status').filter({ hasText: 'Configuration saved' })).toBeVisible()
  await expect(field).toHaveCount(0)
})

for (const language of ['zh-CN', 'en-US']) {
  test(`Gufo model-controlled drafts preserve legacy values in ${language}`, async ({ page }, testInfo) => {
    await page.addInitScript(lang => {
      localStorage.setItem('lang', lang)
      localStorage.setItem('lastTab', 'instances')
    }, language)
    await page.goto('/?scenario=gufo')
    await page.evaluate(async () => {
      const modulePath = '/src/store.ts'
      const { useAppStore } = await import(/* @vite-ignore */ modulePath)
      const store = useAppStore.getState()
      const instance = store.instances.find((item: { id: string }) => item.id === 'browser-test-instance')
      store.updateInstance(instance.id, { config: { ...instance.config,
        gufo: { ...instance.config.gufo, speculative: 'mtp', draft_tokens: 3 } } })
      useAppStore.setState({ engines: store.engines.map((engine: object) => ({ ...engine,
        version: 'gufo version development (unknown)',
        capabilities: { status: 'detected', gufoDraftTokensIgnored: true, supportedFlags: ['--draft-tokens'] } })) })
    })
    await page.getByRole('button', { name: language === 'zh-CN' ? '配置参数' : 'Configure', exact: true }).last().click()
    const form = page.getByTestId('gufo-config-page')
    const drafts = page.getByLabel(language === 'zh-CN' ? '草稿 Token 数' : 'Draft tokens', { exact: true })
    await expect(drafts).toHaveValue(language === 'zh-CN' ? '由模型决定' : 'Model controlled')
    await expect(drafts).toHaveAttribute('readonly', '')
    await expect(form.locator('input[id$="-draft_tokens"]')).toHaveCount(0)
    const speculation = form.locator('section').filter({ has: page.getByRole('heading', {
      name: language === 'zh-CN' ? '推测解码' : 'Speculative decoding', exact: true,
    }) })
    for (const width of [560, 1280]) {
      await page.setViewportSize({ width, height: 1100 })
      await expect(drafts).toBeVisible()
      expect(await form.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true)
      await speculation.scrollIntoViewIfNeeded()
      await speculation.screenshot({ path: testInfo.outputPath(`gufo-model-owned-${width}.png`), animations: 'disabled' })
    }
    await form.locator('select[id$="-model_family"]').selectOption('qwen38_27b')
    await expect(drafts).toHaveCount(0)
    await form.locator('select[id$="-speculative"]').selectOption('dflash2')
    await expect(drafts).toHaveValue(language === 'zh-CN' ? '由模型决定' : 'Model controlled')
    await page.getByRole('button', { name: language === 'zh-CN' ? '校验并保存' : 'Validate and save', exact: true }).click()
    await expect(page.getByRole('status')).toHaveText(language === 'zh-CN' ? '配置已保存' : 'Configuration saved')
    expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.state.instances['browser-test-instance'].gufo.draft_tokens)).toBe(3)
    await page.evaluate(async () => {
      const modulePath = '/src/store.ts'
      const { useAppStore } = await import(/* @vite-ignore */ modulePath)
      useAppStore.setState((state: { engines: Array<{ capabilities: object }> }) => ({ engines: state.engines.map(engine => ({ ...engine,
        capabilities: { ...engine.capabilities, gufoDraftTokensIgnored: false } })) }))
    })
    await expect(drafts).toHaveValue('3')
    await expect(drafts).toBeEditable()
    await drafts.fill('5')
    await page.getByRole('button', { name: language === 'zh-CN' ? '校验并保存' : 'Validate and save', exact: true }).click()
    await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.state.instances['browser-test-instance'].gufo.draft_tokens)).toBe(5)
  })
}

test('Gufo unknown draft policy can be probed without editing the saved value', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'instances')
  })
  await page.goto('/?scenario=gufo')
  await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    const store = useAppStore.getState()
    const instance = store.instances.find((item: { id: string }) => item.id === 'browser-test-instance')
    store.updateInstance(instance.id, { config: { ...instance.config,
      gufo: { ...instance.config.gufo, speculative: 'mtp', draft_tokens: 4 } } })
    useAppStore.setState({ engines: store.engines.map((engine: { capabilities: object }) => ({ ...engine,
      capabilities: { ...engine.capabilities, gufoDraftTokensIgnored: undefined } })) })
  })
  await page.getByRole('button', { name: '配置参数', exact: true }).last().click()
  const drafts = page.getByLabel('草稿 Token 数', { exact: true })
  await expect(drafts).toHaveValue('尚未检测')
  await expect(drafts).toHaveAttribute('readonly', '')
  await page.getByRole('button', { name: '检测引擎', exact: true }).click()
  await expect(drafts).toHaveValue('4')
  await expect(drafts).toBeEditable()
})

test('a failed Gufo save does not roll back a newer instance update', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'instances')
  })
  await page.goto('/?scenario=gufo-delayed-config-save')
  await page.getByRole('button', { name: '配置参数', exact: true }).last().click()
  await page.getByLabel('启动等待上限（秒）').fill('900')
  await expect(page.getByLabel('思考预算（Token 数）', { exact: true })).toHaveValue('-1')
  await page.getByLabel('思考预算（Token 数）', { exact: true }).fill('4096')
  await page.getByRole('button', { name: '校验并保存' }).click()
  await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'save_config').length)).toBe(1)
  await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    const store = useAppStore.getState()
    const instance = store.instances.find((item: { id: string }) => item.id === 'browser-test-instance')
    store.updateInstance(instance.id, { config: { ...instance.config, alias: 'newer-alias' } })
    window.__TAURI_BROWSER_TEST__.releaseSave(true)
  })
  await expect(page.getByRole('alert')).toHaveText('Simulated configuration write failure')
  expect(await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    return useAppStore.getState().instances.find((item: { id: string }) => item.id === 'browser-test-instance').config.alias
  })).toBe('newer-alias')
  await expect(page.getByLabel('API 模型名称')).toHaveValue('newer-alias')
  await expect(page.getByLabel('启动等待上限（秒）')).toHaveValue('900')
  await expect(page.getByLabel('思考预算（Token 数）', { exact: true })).toHaveValue('4096')
})

test('Gufo config exposes supported fields, persists the draft, and separates cache policy', async ({ page }, testInfo) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'instances')
  })
  await page.goto('/?scenario=gufo')
  await expect(page.getByRole('button', { name: '配置参数', exact: true }).last()).toBeVisible()
  await expect(page.getByRole('button', { name: '清除检查点', exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: '配置参数', exact: true }).last().click()
  await expect(page.getByRole('heading', { name: /Gufo 参数配置/ })).toBeVisible()
  const search = page.getByRole('textbox', { name: '参数搜索' })
  await search.fill('思考预算')
  await search.press('Enter')
  await expect(page.getByLabel('思考预算（Token 数）', { exact: true })).toBeFocused()
  await expect(page.locator('[data-config-field="gpu_layers"]')).toHaveCount(0)
  await search.clear()
  await page.getByLabel('模型家族').selectOption('qwen38_27b')
  await page.getByRole('combobox', { name: '推测解码', exact: true }).selectOption('dflash2')
  await page.getByLabel('匹配的 DFlash2 草稿', { exact: true }).fill('C:\\models\\draft.gguf')
  await page.getByRole('combobox', { name: '内存缓存', exact: true }).selectOption('off')
  await page.getByLabel('启用磁盘缓存').check()
  await page.getByLabel('启动等待上限（秒）').fill('900')
  await page.getByLabel('思考预算（Token 数）', { exact: true }).fill('4096')
  await page.getByRole('button', { name: '校验并保存' }).click()
  await expect(page.getByRole('status')).toContainText('配置已保存')
  const saved = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.state.instances['browser-test-instance'])
  expect(saved.engine_kind).toBe('gufo')
  expect(saved.gufo).toMatchObject({ model_family: 'qwen38_27b', speculative: 'dflash2', cache_ram_mode: 'off', cache_disk: true, startup_timeout_seconds: 900, reasoning_budget: 4096 })
  const preview = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.find(call => call.command === 'generate_server_command'))
  expect(preview?.payload).toMatchObject({ config: { gufo: { reasoning_budget: 4096 } } })
  await page.getByRole('button', { name: '返回实例列表', exact: true }).click()
  await page.getByRole('button', { name: '配置参数', exact: true }).last().click()
  await expect(page.getByLabel('思考预算（Token 数）', { exact: true })).toHaveValue('4096')
  await page.setViewportSize({ width: 900, height: 900 })
  await expect(page.getByLabel('主模型 GGUF（第一分片）', { exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('gufo-config.png'), fullPage: true })
  await expect(page.locator('html')).toHaveAttribute('data-tauri-mock-unhandled', '[]')
})

test('Gufo reasoning budget rejects invalid input and preserves zero and unlimited', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'instances')
  })
  await page.goto('/?scenario=gufo')
  await page.getByRole('button', { name: '配置参数', exact: true }).last().click()
  const budget = page.getByLabel('思考预算（Token 数）', { exact: true })
  await expect(budget).toHaveValue('-1')
  for (const value of ['', '-2', '1.5', '9007199254740992']) {
    await budget.fill(value)
    for (const button of ['预览命令', '校验并保存']) {
      await page.getByRole('button', { name: button, exact: true }).click()
      await expect(page.getByRole('alert')).toContainText('思考预算请输入')
    }
  }
  expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.filter(call => ['save_config', 'generate_server_command'].includes(call.command)).length)).toBe(0)
  for (const value of ['0', '-1']) {
    await budget.fill(value)
    await page.getByRole('button', { name: '校验并保存' }).click()
    await expect(page.getByRole('status')).toContainText('配置已保存')
    expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.state.instances['browser-test-instance'].gufo.reasoning_budget)).toBe(Number(value))
  }
})

for (const language of ['zh-CN', 'en-US']) {
  test(`Gufo grouped layout contains long paths and conditional controls in ${language}`, async ({ page }, testInfo) => {
    await page.addInitScript(lang => {
      localStorage.setItem('lang', lang)
      localStorage.setItem('lastTab', 'instances')
    }, language)
    await page.goto('/?scenario=gufo')
    await page.evaluate(async () => {
      const modulePath = '/src/store.ts'
      const { useAppStore } = await import(/* @vite-ignore */ modulePath)
      const store = useAppStore.getState()
      const instance = store.instances.find((item: { id: string }) => item.id === 'browser-test-instance')
      const name = 'Gufo · Qwen3.8-Flash-Next · MTP'
      store.updateInstance(instance.id, { name, config: { ...instance.config, name } })
    })
    await page.getByRole('button', { name: language === 'zh-CN' ? '配置参数' : 'Configure', exact: true }).last().click()
    const form = page.getByTestId('gufo-config-page')
    const longPath = 'C:\\模型目录 with spaces\\' + 'Qwen3.8-Flash-Next-long-directory\\'.repeat(5) + 'Qwen3.8-Flash-Next-UD-Q4_K_XL-00001-of-00004.gguf'
    const model = form.locator('input[id$="-model_path"]')
    await model.fill(longPath)
    await expect(model).toHaveAttribute('title', longPath)
    await model.focus()
    await page.keyboard.press('Tab')
    await expect(form.getByRole('button', { name: language === 'zh-CN' ? '选择文件: 主模型 GGUF（第一分片）' : 'Select file: Model GGUF (first shard)', exact: true })).toBeFocused()
    await page.keyboard.press('Tab')
    await expect(form.locator('input[id$="-mmproj_path"]')).toBeFocused()
    await form.locator('select[id$="-speculative"]').selectOption('mtp')
    await form.locator('input[id$="-mtp_model"]').fill(longPath)
    await form.locator('select[id$="-cache_ram_mode"]').selectOption('limit')
    await form.getByRole('checkbox', { name: language === 'zh-CN' ? '启用磁盘缓存' : 'Enable disk cache' }).check()
    await form.locator('summary').filter({ hasText: language === 'zh-CN' ? '采样设置' : 'Sampling' }).click()
    for (const width of [560, 1024, 1920]) {
      await page.setViewportSize({ width, height: width === 1920 ? 1800 : 1000 })
      for (const dark of [true, false]) {
        const themeButton = page.getByRole('button', { name: language === 'zh-CN'
          ? dark ? '切换到深色模式' : '切换到明亮模式'
          : dark ? 'Switch to dark mode' : 'Switch to light mode', exact: true })
        if (await themeButton.count()) await themeButton.click()
        const issues = await form.evaluate(root => Array.from(root.querySelectorAll<HTMLElement>('section, p, label, input, select, summary, button')).flatMap(element => {
          const box = element.getBoundingClientRect()
          if (!box.width || !box.height) return []
          const parent = element.parentElement!.getBoundingClientRect()
          const outsideParent = box.left < parent.left - 2 || box.right > parent.right + 2
          const style = getComputedStyle(element)
          const overflows = !element.matches('input,select') && style.overflowX === 'visible' && element.scrollWidth > element.clientWidth + 2
          return outsideParent || overflows ? [element.id || element.tagName + ': ' + element.textContent?.slice(0, 50)] : []
        }))
        expect(issues).toEqual([])
        if (width === 1920) {
          await form.locator('summary').filter({ hasText: language === 'zh-CN' ? '采样设置' : 'Sampling' }).click()
          await form.screenshot({ path: testInfo.outputPath(`gufo-layout-${dark ? 'dark' : 'light'}.png`), animations: 'disabled' })
          await form.locator('summary').filter({ hasText: language === 'zh-CN' ? '采样设置' : 'Sampling' }).click()
        }
      }
    }
    await form.locator('select[id$="-model_family"]').selectOption('qwen38_27b')
    await expect(form.locator('input[id$="-mtp_model"]')).toHaveCount(0)
    await expect(form.locator('input[id$="-draft_tokens"]')).toHaveCount(0)
    await form.locator('select[id$="-speculative"]').selectOption('dflash2')
    await expect(form.locator('input[id$="-dflash_model"]')).toBeVisible()
    await form.getByRole('checkbox', { name: language === 'zh-CN' ? '启用磁盘缓存' : 'Enable disk cache' }).uncheck()
    await expect(form.locator('input[id$="-cache_disk_gib"]')).toHaveCount(0)
    await expect(page.locator('html')).toHaveAttribute('data-tauri-mock-unhandled', '[]')
  })
}

test('Gufo file buttons choose the correct asset without replacing other configuration', async ({ page }) => {
  await page.addInitScript(() => { localStorage.setItem('lang', 'zh-CN'); localStorage.setItem('lastTab', 'instances') })
  await page.goto('/?scenario=gufo')
  await page.getByRole('button', { name: '配置参数', exact: true }).last().click()
  const paths = await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    const base = useAppStore.getState().models[0]
    const root = 'C:\\browser-test\\models\\Gufo 模型'
    const files = [
      { name: 'Qwen-00001-of-00002.gguf', relative: 'Flash\\Qwen-00001-of-00002.gguf', file_type: 'model' },
      { name: 'mmproj-BF16.gguf', relative: 'Flash\\mmproj-BF16.gguf', file_type: 'mmproj' },
      { name: 'mtp-Q8_0.gguf', relative: 'Flash\\MTP\\mtp-Q8_0.gguf', file_type: 'model' },
      { name: 'DFlash2-Q4_K_M.gguf', relative: '27B\\DFlash2-Q4_K_M.gguf', file_type: 'model' },
      { name: 'Qwen-00002-of-00002.gguf', relative: 'Flash\\Qwen-00002-of-00002.gguf', file_type: 'model', is_shard: true },
      { name: 'notes.txt', relative: 'notes.txt', file_type: 'model' },
    ].map((file, index) => ({ ...base, is_shard: false, ...file, id: 'gufo-asset-' + index, path: root + '\\' + file.relative }))
    useAppStore.setState({ models: files, modelDirs: [root] })
    return files.map(file => file.path)
  })
  await page.getByLabel('API 模型名称', { exact: true }).fill('keep-custom-alias')
  await page.getByLabel('思考预算（Token 数）', { exact: true }).fill('8192')
  const picker = page.getByRole('dialog', { name: '从模型仓库选择' })
  await page.getByRole('button', { name: '选择文件: 主模型 GGUF（第一分片）', exact: true }).click()
  await expect(picker.getByRole('button', { name: /Qwen-00002/ })).toHaveCount(0)
  await expect(picker.getByRole('button', { name: /notes.txt/ })).toHaveCount(0)
  await expect(picker.getByRole('button', { name: /mmproj-BF16/ })).toHaveCount(0)
  await picker.getByRole('button', { name: /Qwen-00001/ }).click()
  await expect(page.getByLabel('主模型 GGUF（第一分片）', { exact: true })).toHaveValue(paths[0])
  await page.getByRole('button', { name: '选择文件: 视觉投影 GGUF', exact: true }).click()
  await expect(picker.getByRole('button', { name: /Qwen-00001/ })).toHaveCount(0)
  await picker.getByRole('button', { name: /mmproj-BF16/ }).click()
  await expect(page.getByLabel('视觉投影 GGUF', { exact: true })).toHaveValue(paths[1])
  await page.getByRole('combobox', { name: '推测解码', exact: true }).selectOption('mtp')
  await page.getByRole('button', { name: '选择文件: 匹配的 MTP 模型', exact: true }).click()
  await picker.getByRole('button', { name: 'MTP', exact: true }).click()
  await expect(picker.getByRole('button', { name: /mtp-Q8_0/ })).toHaveCount(0)
  await picker.getByRole('button', { name: 'MTP', exact: true }).click()
  await picker.getByRole('button', { name: /mtp-Q8_0/ }).click()
  await expect(page.getByLabel('匹配的 MTP 模型', { exact: true })).toHaveValue(paths[2])
  await page.getByLabel('模型家族').selectOption('qwen38_27b')
  await page.getByRole('combobox', { name: '推测解码', exact: true }).selectOption('dflash2')
  await page.getByRole('button', { name: '选择文件: 匹配的 DFlash2 草稿', exact: true }).click()
  await picker.getByRole('button', { name: /DFlash2-Q4_K_M/ }).click()
  await expect(page.getByLabel('匹配的 DFlash2 草稿', { exact: true })).toHaveValue(paths[3])
  await page.getByRole('button', { name: '校验并保存', exact: true }).click()
  await expect(page.getByRole('status')).toContainText('配置已保存')
  const saved = await page.evaluate(() => window.__TAURI_BROWSER_TEST__.state.instances['browser-test-instance'])
  expect(saved).toMatchObject({ model_path: paths[0], mmproj_path: paths[1], alias: 'keep-custom-alias',
    gufo: { mtp_model: paths[2], dflash_model: paths[3], reasoning_budget: 8192 } })
})

test('Gufo file selection can be cancelled and cannot change a running instance', async ({ page }) => {
  await page.addInitScript(() => { localStorage.setItem('lang', 'zh-CN'); localStorage.setItem('lastTab', 'instances') })
  await page.goto('/?scenario=gufo')
  await page.getByRole('button', { name: '配置参数', exact: true }).last().click()
  const model = page.getByLabel('主模型 GGUF（第一分片）', { exact: true })
  await model.fill('C:\\模型目录 with spaces\\keep.gguf')
  const choose = page.getByRole('button', { name: '选择文件: 主模型 GGUF（第一分片）', exact: true })
  const picker = page.getByRole('dialog', { name: '从模型仓库选择' })
  await choose.click()
  await picker.getByRole('button', { name: '关闭', exact: true }).click()
  await expect(model).toHaveValue('C:\\模型目录 with spaces\\keep.gguf')
  await choose.click()
  await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    useAppStore.getState().updateInstance('browser-test-instance', { status: 'running' })
  })
  await picker.getByRole('button', { name: /Qwen Browser Test Q8_0/ }).click()
  await expect(picker).toHaveCount(0)
  await expect(model).toHaveValue('C:\\模型目录 with spaces\\keep.gguf')
  await expect(choose).toBeDisabled()
  await expect(page.getByRole('alert')).toContainText('请先停止实例')
  expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.filter(call => call.command === 'save_config').length)).toBe(0)
  await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    useAppStore.getState().updateInstance('browser-test-instance', { status: 'stopped' })
    useAppStore.setState({ models: [] })
  })
  await choose.click()
  await expect(picker).toContainText('没有匹配的 GGUF 文件')
  await picker.getByRole('button', { name: '关闭', exact: true }).click()
  await expect(model).toHaveValue('C:\\模型目录 with spaces\\keep.gguf')
})
