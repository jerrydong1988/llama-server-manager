import { test, expect, type Page } from '@playwright/test'

async function openReview(page: Page, mode = 'all') {
  await page.addInitScript(() => {localStorage.setItem('lang', 'zh-CN'); localStorage.setItem('lastTab', 'instances')})
  await page.goto('/?scenario=docs-screenshots')
  const row = page.locator('.instance-list-row').filter({hasText:'Embedding Mini'})
  await expect(row).toBeVisible()
  await page.evaluate(async mode => {
    const api = (window as any).__TAURI_INTERNALS__
    const config = await api.invoke('get_proxy_config')
    delete config.config_revision
    config.default_instance_id = 'browser-embedding-instance'
    const rule = config.routes.find((r: any) => r.model_alias === 'embedding-mini')
    config.routes.push({...rule, id:'disabled', model_alias:'other', enabled:false})
    config.routes.push({...rule, id:'same-name', target_instance_id:'browser-test-instance'})
    if (mode === 'default') config.routes = []
    await api.invoke('save_proxy_config', {config})
    const original = api.invoke
    api.invoke = async (cmd:string,...args:unknown[]) => {
      if (mode === 'error' && cmd === 'get_proxy_config') throw new Error('offline')
      if (mode === 'write' && cmd === 'delete_instance_config') throw new Error('write failed')
      if (mode === 'cleanup' && cmd === 'clear_checkpoint') throw new Error('locked')
      return original(cmd,...args)
    }
  }, mode)
  await row.locator('summary').click()
  await row.getByRole('button',{name:'删除实例'}).click()
  return page.getByRole('dialog', {name:'此实例仍被路由引用'})
}

const effects = (page:Page) => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.filter(c =>
  ['stop_server','delete_instance_config','clear_checkpoint','delete_instance_log'].includes(c.command)).map(c => c.command))
const state = (page: Page) => page.evaluate(async () => {
  const c = await (window as any).__TAURI_INTERNALS__.invoke('get_proxy_config')
  return { exists: !!window.__TAURI_BROWSER_TEST__.state.instances['browser-embedding-instance'],
    target: c.default_instance_id, routes:c.routes.map((r:any) => r.id) }
})

test('review shows disabled rules and default, and cancel or navigation never stops a service', async ({page}) => {
  const dialog = await openReview(page)
  await expect(dialog).toContainText('默认路由目标')
  await expect(dialog).toContainText('已禁用')
  await expect(dialog.getByRole('listitem')).toHaveCount(3)
  await dialog.getByRole('button',{name:'取消'}).click()
  await expect(dialog).toBeHidden()
  expect(await effects(page)).toEqual([])
  const row = page.locator('.instance-list-row').filter({hasText:'Embedding Mini'})
  if (!await row.getByRole('button',{name:'删除实例'}).isVisible()) await row.locator('summary').click()
  await row.getByRole('button',{name:'删除实例'}).click()
  await dialog.getByRole('button',{name:'前往路由管理'}).click()
  await expect(page.getByRole('tab',{name:'路由与实例'})).toBeVisible()
  expect(await effects(page)).toEqual([])
})

for (const mode of ['all','default','write','cleanup','changed','error']) {
  test('reviewed removal handles '+mode, async ({page}) => {
    const dialog = await openReview(page,mode)
    if (mode === 'error') {
      await expect(page.getByText(/无法核实路由引用/)).toBeVisible()
      expect(await effects(page)).toEqual([])
      return
    }
    await expect(dialog).toBeVisible()
    const before = await state(page)
    if (mode === 'changed') await page.evaluate(async () => {
      const api=(window as any).__TAURI_INTERNALS__
      const config=await api.invoke('get_proxy_config')
      config.default_instance_id=''
      await api.invoke('save_proxy_config',{config})
    })
    await dialog.getByRole('button',{name:'解除关联并删除实例'}).click()
    if(mode==='changed'||mode==='write'){
      await expect(page.getByText(mode==='changed'?/配置或路由已变化/:/实例未删除/)).toBeVisible()
      expect(await state(page)).toEqual(mode==='changed'?{...before,target:''}:before)
      expect(await effects(page)).toEqual(mode==='changed'?[]:['stop_server'])
      return
    }
    await expect.poll(()=>effects(page)).toContain('delete_instance_log')
    expect(await state(page)).toEqual({exists:false,target:'',routes: mode==='default'?[]:['docs-chat-route','docs-vision-route','same-name']})
    if(mode==='cleanup') await expect(page.getByText(/实例已删除.*检查点/)).toBeVisible()
  })
}

for (const source of ['configured', 'running']) test(source + ' Worker reference is identified before removal', async ({page}) => {
  await page.addInitScript(() => {localStorage.setItem('lang','zh-CN');localStorage.setItem('lastTab','cluster')})
  await page.goto('/?scenario=cluster-worker')
  const button = page.getByRole('button',{name:'删除 Worker'}).first()
  await expect(button).toBeVisible()
  await page.evaluate(async source=>{
    const path='/src/store.ts'
    const {useAppStore}=await import(/* @vite-ignore */ path)
    const store=useAppStore.getState()
    const i=store.instances[0]
    if (source === 'configured') {
      store.updateInstance(i.id,{config:{...i.config,rpc_servers:'192.168.50.10:50052'}})
    } else {
      const bridge = (window as any).__TAURI_INTERNALS__
      const original = bridge.invoke
      bridge.invoke = async (cmd: string, ...args: unknown[]) =>
        cmd === 'preview_worker_removal' ? [i.id] : original(cmd, ...args)
    }
  }, source)
  await button.click()
  await expect.poll(()=>page.evaluate(()=>window.__TAURI_BROWSER_TEST__.calls.some(c=>c.command==='plugin:dialog|message' &&
    String((c.payload as any).message).includes('Browser Parameter Regression')))).toBe(true)
  expect(await page.evaluate(()=>window.__TAURI_BROWSER_TEST__.calls.some(c=>c.command==='remove_worker'))).toBe(false)
})

test('download file removal shows instance references and cancellation leaves the file alone', async ({page}) => {
  await page.addInitScript(()=>{localStorage.setItem('lang','zh-CN');localStorage.setItem('lastTab','downloads')})
  await page.goto('/?scenario=download-resume')
  await expect(page.getByTitle('▶ 继续')).toBeVisible()
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('download-complete', {
    taskId: 'browser-download-task',
    runId: 'browser-download-run',
    version: 1,
    fileName: 'browser-model.gguf',
    repoId: 'browser/model',
    source: 'huggingface',
    remotePath: 'browser-model.gguf',
    downloaded: 1_024,
    total: 1_024,
    path: 'C:\\browser-test\\downloads\\browser\\model\\browser-model.gguf',
  }))
  await page.evaluate(() => {
    const api = (window as any).__TAURI_INTERNALS__
    const original = api.invoke
    let used = true
    api.invoke = async (cmd:string, ...args:unknown[]) => {
      if (cmd === 'preview_download_removal') {
        const referencedBy = used ? ['GPU instance'] : []
        used = false
        return { path: 'fixture-dir/browser-model.gguf', referencedBy }
      }
      if (cmd === 'plugin:dialog|message') {
        ;(window as any).lastPrompt = (args[0] as any).message
        return 'Cancel'
      }
      return original(cmd, ...args)
    }
  })
  const remove = page.getByTitle('删除',{exact:true}).first()
  await remove.click()
  await expect.poll(() => page.evaluate(() => (window as any).lastPrompt)).toContain('GPU instance')
  await remove.click()
  await expect.poll(() => page.evaluate(() => (window as any).lastPrompt)).toContain('fixture-dir/browser-model.gguf')
  expect(await page.evaluate(()=>window.__TAURI_BROWSER_TEST__.calls.some(c=>c.command==='delete_managed_local_file'))).toBe(false)
})

test('the same instance name cannot authorize deletion after a configuration change', async ({ page }) => {
  const dialog = await openReview(page)
  await expect(dialog).toBeVisible()
  await page.evaluate(async () => {
    const path = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ path)
    const store = useAppStore.getState()
    const target = store.instances.find((i: {id: string}) => i.id === 'browser-embedding-instance')
    store.updateInstance(target.id, {config: {...target.config, port: 19433}})
  })
  await dialog.getByRole('button', { name: '解除关联并删除实例' }).click()
  await expect(page.getByText(/配置或路由已变化/)).toBeVisible()
  expect(await effects(page)).toEqual([])
  expect((await state(page)).exists).toBe(true)
})
