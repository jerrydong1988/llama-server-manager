import { test, expect } from '@playwright/test'

test.beforeEach(async ({page})=>{
  await page.addInitScript(()=>{
    localStorage.setItem('lang','zh-CN')
    localStorage.setItem('lastTab','instances')
  })
})

test('Gufo roles and model-specific limits stay isolated',async({page})=>{
  await page.goto('/?scenario=gufo&services=1')
  await page.getByRole('button',{name:'配置参数',exact:true}).last().click()
  const family=page.locator('[id$="-model_family"]')
  await family.selectOption('qwen38_27b')
  await page.getByLabel('并发会话数').selectOption('2')
  await expect(page.getByText('此组合请先在本机验证')).toBeVisible()
  await family.selectOption('nemochonk_nano')
  await expect(page.locator('input[id$="-mmproj_path"]')).toBeVisible()
  await page.getByText('缓存与高级调度',{exact:true}).click()
  await expect(page.getByRole('combobox',{name:'专家流式加载'})).toBeVisible()
  const role=page.getByRole('combobox',{name:'服务类型',exact:true})
  for(const value of ['embedding','rerank']){
    await role.selectOption(value)
    await page.getByRole('textbox',{name:'本地模型目录'}).fill('D:\\Fixture\\Vector')
    await expect(family).toHaveCount(0)
    await page.getByRole('button',{name:'预览命令',exact:true}).click()
    await expect.poll(()=>page.evaluate(()=>window.__TAURI_BROWSER_TEST__.calls.filter(c=>c.command==='generate_server_command').pop()?.payload)).toMatchObject({
      config:{model_path:'D:\\Fixture\\Vector',embedding:true,reranking:value==='rerank',gufo:{speculative:'off'}},
    })
  }
})

test('task group previews and cancellation never start an instance by themselves',async({page})=>{
  await page.goto('/?scenario=gufo&services=1')
  const panel=page.getByTestId('service-plans')
  await panel.locator('summary').click()
  await panel.getByRole('textbox').fill('Development')
  await panel.locator('select').last().selectOption('on')
  await panel.getByText('保存组合',{exact:true}).click()
  await panel.getByText('预览变更',{exact:true}).click()
  await expect(panel.getByText('确认并执行')).toBeVisible()
  await panel.getByText('取消等待').click()
  await expect(panel.getByText('确认并执行')).toHaveCount(0)
  expect(await page.evaluate(()=>window.__TAURI_BROWSER_TEST__.calls.filter(c=>['stop_server','start_server','stop_idle_service'].includes(c.command)))).toEqual([])
})

test('Gufo details preserve a full hit, unknown TTFT and draft ratio',async({page})=>{
  await page.goto('/?scenario=monitoring&services=1')
  await page.locator('[data-instance-monitor]').first().click()
  const panel=page.getByTestId('gufo-requests')
  await expect(panel).toContainText('全量复用')
  await panel.locator('summary').first().click()
  await expect(panel).toContainText('TTFT —')
  await expect(panel).toContainText('21.5 ms')
  await expect(panel).toContainText('75%')
})

test('switching to Gufo embedding clears an invalid hidden context while keeping port checks',async({page})=>{
  await page.addInitScript(()=>{localStorage.setItem('lang','zh-CN');localStorage.setItem('lastTab','instances')})
  await page.goto('/?scenario=gufo&services=1')
  await page.getByRole('button',{name:'配置参数',exact:true}).last().click()
  await page.getByRole('spinbutton',{name:/上下文 Token 数/}).clear()
  await page.getByRole('combobox',{name:'服务类型',exact:true}).selectOption('embedding')
  await page.getByRole('textbox',{name:'本地模型目录'}).fill('D:\\Fixture\\Vector')
  const preview=page.getByRole('button',{name:'预览命令',exact:true})
  await expect(preview).toBeEnabled()
  const port=page.getByRole('spinbutton',{name:'本地端口'})
  await port.fill('65536')
  await expect(preview).toBeDisabled()
  await port.fill('19080')
  await expect(preview).toBeEnabled()
})
