import {test, expect} from '@playwright/test'

for (const locale of ['zh-CN','en-US']) {
  test('FLM standalone configuration and role filtering '+locale,async({page})=>{
    await page.addInitScript(lang=>{localStorage.setItem('lang',lang);localStorage.setItem('lastTab','instances')},locale)
    await page.goto('/?scenario=flm')
    await page.getByRole('button',{name:/配置参数|configure/i}).last().click()
    const panel=page.getByTestId('fastflowlm-config-page')
    await expect(panel).toBeVisible()
    const primary=panel.locator('select[id$="-primary_tag"]')
    await expect(primary).toHaveValue('llama3.2:1b')
    await expect(panel.locator('select[id$="-asr"] option[value="whisper-v3:turbo"]')).toHaveCount(1)
    await expect(primary.locator('option[value="whisper-v3:turbo"]')).toHaveCount(0)
    await panel.locator('select[id$="-embed"]').selectOption('embed-gemma2:740m')
    await panel.getByRole('button',{name:/保存|save/i}).first().click()
    await expect.poll(()=>page.evaluate(()=>window.__TAURI_BROWSER_TEST__.calls.filter(c=>c.command==='save_config').length)).toBeGreaterThan(0)
    const preview=await page.evaluate(()=>window.__TAURI_BROWSER_TEST__.calls.filter(c=>c.command==='generate_server_command').pop()?.payload)
    expect(preview).toMatchObject({config:{engine_kind:'fastflowlm',model_path:'',fastflowlm:{embed:'embed-gemma2:740m'}}})
  })
}
