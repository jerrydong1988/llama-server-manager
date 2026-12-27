import {expect, test} from '@playwright/test'

test('plan boundaries, independent draft directories and quiet intervals',async({page})=>{
  await page.addInitScript(()=>localStorage.setItem('lastTab','instances'))
  await page.goto('/?scenario=gufo&services=1')
  await page.getByTestId('service-plans').waitFor()
  const observed=await page.evaluate(async()=>{
    const from = async (file:string)=>import(/* @vite-ignore */ file)
    const plans=await from('/src/servicePlans.ts')
    const {gufoAssets}=await from('/src/gufoAssets.ts')
    const {useAppStore}=await from('/src/store.ts')
    const instance=useAppStore.getState().instances[0]
    const scopes=plans.planFor([instance,{...instance,id:'keep',status:'running'},{...instance,id:'untouched',status:'running'}],{
      [instance.id]:'on',keep:'on',gone:'off'
    })
    const guard={pid:123,generated:4}
    const idle={guard,ready:true,busy:false}
    const begin=plans.idleProgress(null,idle,100)
    const after=plans.idleProgress(begin,{...idle,guard:{pid:123,generated:5}},1500)
    const main='D:/weights/unsloth/Qwen3.8-27B/target.gguf'
    const draft='D:/weights/z-lab/Qwen3.8-27B-DFlash2-Q4_K_M.gguf'
    const model=instance.config
    const found=gufoAssets({...model,model_path:main,gufo:{...model.gufo,model_family:'qwen38_27b'}},[
      {path:main,size:30},{path:draft,size:1143006816},{path:draft,size:1143006816},
      {path:'D:/weights/z-lab/mmproj-BF16.gguf',size:900},
      {path:'D:/weights/unsloth/Qwen3.8-27B/mmproj-BF16.gguf',size:900},
      {path:'D:/other/Qwen3.8-27B-DFlash2-Q4_K_M.gguf',size:250}
    ])
    return {actions:scopes.map((s:{action:string})=>s.action),timer:after.since,
      unknown:plans.idleProgress(after,{...idle,busy:null},1800),stale:plans.idleProgress(after,idle,19000).since,
      matched:found.matches.map((x:{field:string;unexpected:boolean})=>[x.field,x.unexpected])}
  })
  expect(observed).toEqual({actions:['start','keep','missing'],timer:1500,unknown:null,stale:19000,
    matched:[['dflash_model',false],['mmproj_path',false],['dflash_model',true]]})
})

test('vector creation picks a directory without a placeholder GGUF',async({page})=>{
  await page.addInitScript(()=>{localStorage.setItem('lang','zh-CN');localStorage.setItem('lastTab','instances')})
  await page.goto('/?scenario=gufo&services=1')
  await page.locator('[data-guide="instance-create"]').click()
  const dialog=page.getByRole('dialog',{name:'创建新实例'})
  const engine=dialog.locator('select').filter({has:page.locator('option',{hasText:'Gufo'})})
  await engine.selectOption({label:'Gufo'})
  await dialog.getByRole('combobox',{name:'服务类型'}).selectOption('embedding')
  await dialog.getByRole('textbox',{name:'本地模型目录'}).fill('D:\\Fixture\\Vector')
  await dialog.getByRole('button',{name:'创建实例',exact:true}).click()
  await expect(dialog).toBeHidden()
  const made=await page.evaluate(async()=>{
    const p='/src/store.ts'
    const {useAppStore}=await import(/* @vite-ignore */ p)
    return useAppStore.getState().instances.at(-1).config
  })
  expect(made).toMatchObject({engine_kind:'gufo',embedding:true,reranking:false,model_path:'D:\\Fixture\\Vector'})
})

test('benchmark excludes warmup, keeps two runs and clears saved data', async ({page})=>{
  await page.addInitScript(()=>{localStorage.setItem('lang','zh-CN');localStorage.setItem('lastTab','perf')})
  await page.goto('/?scenario=monitoring&services=1')
  await page.locator('.monitor-tabs button').nth(2).click()
  const panel=page.getByTestId('service-bench')
  await panel.locator('summary').click()
  await panel.getByRole('checkbox').check()
  for(let i=1;i<=2;i++) {
    await panel.getByText('采集当前版本',{exact:true}).click()
    await expect(panel.locator('tbody tr')).toHaveCount(i*4)
  }
  expect(await page.evaluate(()=>window.__TAURI_BROWSER_TEST__.calls.filter(c=>c.command==='service_benchmark').length)).toBe(8)
  await panel.getByText('清除结果',{exact:true}).click()
  await expect(panel.locator('tbody')).toHaveCount(0)
})

test('proposed engine change never writes the selected configuration',async({page})=>{
  await page.addInitScript(()=>{localStorage.setItem('lang','zh-CN');localStorage.setItem('lastTab','engine')})
  await page.goto('/?scenario=gufo&services=1')
  await page.locator('[data-guide="engine-scan"]').waitFor()
  await page.evaluate(async()=>{
    const name='/src/store.ts'
    const {useAppStore}=await import(/* @vite-ignore */ name)
    const engine=useAppStore.getState().engines[0]
    useAppStore.setState({engines:[engine,{...engine,id:'candidate',exe:'C:\\fixture\\gufo.exe',version:'0.45.0'}]})
  })
  const panel=page.getByTestId('engine-impact')
  await panel.locator('summary').click()
  await panel.locator('select').first().selectOption({index:1})
  await panel.locator('select').last().selectOption('candidate')
  const count=()=>page.evaluate(()=>window.__TAURI_BROWSER_TEST__.calls.filter(c=>['save_config','start_server','stop_server'].includes(c.command)).length)
  const initial=await count()
  await panel.getByRole('button',{name:'检查受影响的实例'}).click()
  await expect(panel.getByRole('status')).not.toBeEmpty()
  expect(await count()).toBe(initial)
})
