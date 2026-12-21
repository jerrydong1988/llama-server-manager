import {test, expect, type Locator} from '@playwright/test'

async function expectAlignedRow(controls: Locator) {
  await expect(controls).toHaveCount(3)
  const boxes = await controls.evaluateAll(nodes => nodes.map(node => {
    const { top, left, width, height } = node.getBoundingClientRect()
    return { top, left, width, height }
  }))
  for (const box of boxes.slice(1)) {
    expect(Math.abs(box.top - boxes[0].top)).toBeLessThan(1)
    expect(Math.abs(box.height - boxes[0].height)).toBeLessThan(1)
    expect(Math.abs(box.width - boxes[0].width)).toBeLessThan(1)
  }
  return boxes.map(box => box.left)
}

for (const locale of ['zh-CN','en-US']) {
  test('FLM standalone configuration and role filtering '+locale,async({page})=>{
    await page.addInitScript(lang=>{localStorage.setItem('lang',lang);localStorage.setItem('lastTab','instances')},locale)
    await page.goto('/?scenario=flm')
    await page.getByRole('button',{name:/配置参数|configure/i}).last().click()
    const panel=page.getByTestId('fastflowlm-config-page')
    await expect(panel).toBeVisible()
    const primary=panel.locator('select[id$="-primary_tag"]')
    await expect(primary).toHaveValue('llama3.2:1b')
    await expect(panel.getByText(/32,768/)).toBeVisible()
    await expectAlignedRow(panel.locator('input[id$="-ctx"],select[id$="-power"],select[id$="-backend"]'))
    await expect(panel.locator('select[id$="-asr"] option[value="whisper-v3:turbo"]')).toHaveCount(1)
    await expect(primary.locator('option[value="whisper-v3:turbo"]')).toHaveCount(0)
    await panel.locator('select[id$="-embed"]').selectOption('embed-gemma2:740m')
    await panel.getByRole('button',{name:/保存|save/i}).first().click()
    await expect.poll(()=>page.evaluate(()=>window.__TAURI_BROWSER_TEST__.calls.filter(c=>c.command==='save_config').length)).toBeGreaterThan(0)
    const preview=await page.evaluate(()=>window.__TAURI_BROWSER_TEST__.calls.filter(c=>c.command==='generate_server_command').pop()?.payload)
    expect(preview).toMatchObject({config:{engine_kind:'fastflowlm',model_path:'',fastflowlm:{embed:'embed-gemma2:740m'}}})
  })
}

test('FastFlowLM route fields align with scheduling controls and keep the selected role', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'proxy')
  })
  await page.goto('/?scenario=flm')
  await page.getByRole('button', { name: '添加路由' }).click()
  const editor = page.getByRole('region', { name: '编辑路由' })
  await editor.getByRole('textbox', { name: '对外模型名' }).fill('local-embedding')
  await editor.getByRole('combobox', { name: '目标', exact: true }).selectOption('browser-test-instance')
  const firstRow = editor.locator('input[type="text"],input:not([type]),select')
  const secondRow = editor.getByRole('spinbutton')
  expect(await expectAlignedRow(firstRow)).toEqual(await expectAlignedRow(secondRow))
  await editor.getByRole('combobox', { name: /FastFlowLM/ }).selectOption('embedding')
  await page.getByTestId('proxy-floating-save-button').click()
  await expect(page.getByText('代理配置已保存并生效')).toBeVisible()
  const saved = await page.evaluate(() => [...window.__TAURI_BROWSER_TEST__.calls]
    .reverse().find(call => call.command === 'save_proxy_config')?.payload)
  expect(saved).toMatchObject({ config: { routes: [
    { model_alias: 'local-embedding', target_instance_id: 'browser-test-instance', target_role: 'embedding' },
  ] } })
})
