import { expect, test, type Page } from '@playwright/test'

async function showDownloads(page: Page) {
  await page.addInitScript(() => { localStorage.setItem('lang', 'zh-CN'); localStorage.setItem('lastTab', 'downloads') })
  await page.goto('/')
  const queue = page.locator('#download-queue')
  await expect(queue).toBeVisible()
  const toggle = queue.locator('button[aria-expanded]')
  if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.click()
  await expect(toggle).toHaveAttribute('aria-expanded', 'true')
  return queue
}

test('removing a waiting batch clears only its acknowledged runs and permits a fresh enqueue', async ({ page }) => {
  await showDownloads(page)
  const result = await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    const { addToDownloadQueue, removeFromDownloadQueue } = useAppStore.getState()
    const entry = {
      repoId: 'diag/models', source: 'modelscope', saveDir: 'models',
      files: [{ name: 'b.gguf', path: 'b.gguf', size: 222, file_type: 'model' }],
    }
    const bridge = (window as unknown as { __TAURI_INTERNALS__: { invoke: (...args: unknown[]) => Promise<unknown> } }).__TAURI_INTERNALS__
    const original = bridge.invoke
    const receipts: unknown[] = []
    try {
      bridge.invoke = async (cmd, payload, ...args) => {
        if (cmd === 'enqueue_download_queue') return null
        if (cmd === 'remove_download_queue_entry') {
          receipts.push(payload)
          return (payload as { expected: unknown[] }).expected
        }
        return original.call(bridge, cmd, payload, ...args)
      }
      await addToDownloadQueue(entry)
      const batch = useAppStore.getState().downloadQueue[0]
      const file = batch.files[0]
      await removeFromDownloadQueue(batch.id)
      const status = useAppStore.getState().downloadTasks[file.task_id]?.status ?? null
      const accepted = await addToDownloadQueue(entry)
      return { status, accepted, receipts, expected: [{ id: batch.id, expected: [
        { taskId: file.task_id, runId: file.run_id, version: file.version },
      ] }] }
    } finally {
      bridge.invoke = original
    }
  })
  expect(result.receipts).toEqual(result.expected)
  expect(result.status).toBeNull()
  expect(result.accepted).toBe(true)
})

test('two batches from a single repository have independent move and remove actions', async ({ page }) => {
  const queue = await showDownloads(page)
  await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    const bridge = (window as unknown as { __TAURI_INTERNALS__: { invoke: (...args: unknown[]) => Promise<unknown> } }).__TAURI_INTERNALS__
    const original = bridge.invoke
    bridge.invoke = async (cmd, payload, ...args) => {
      if (cmd === 'persist_download_queue') return null
      if (cmd === 'remove_download_queue_entry' && (payload as { id: string }).id === 'batch-b') {
        return [{ taskId: 'task-b', runId: 'run-b', version: 1 }]
      }
      return original.call(bridge, cmd, payload, ...args)
    }
    useAppStore.getState().restoreDownloadQueue(['a', 'b'].map(key => ({
      id: 'batch-' + key, repo_id: 'diag/models', source: 'modelscope', status: 'queued',
      save_dir: 'models', added_at: Date.now(),
      files: [{ name: key + '.gguf', path: key + '.gguf', size: 222, file_type: 'model',
        task_id: 'task-' + key, run_id: 'run-' + key, version: 1, downloaded: 0, status: 'queued' }],
    })))
  })
  const rows = queue.locator('[data-queue-entry]')
  await expect(rows).toHaveCount(2)
  await expect(rows.first()).toContainText('a.gguf')
  await queue.getByRole('button', { name: /上移.*b\.gguf/ }).click()
  await expect(rows.first()).toContainText('b.gguf')
  await queue.getByRole('button', { name: /移除.*b\.gguf/ }).click()
  await expect(rows).toHaveCount(1)
  await expect(rows.first()).toContainText('a.gguf')
})

test('a delayed removal response protects active, resumed and unacknowledged files', async ({ page }) => {
  await showDownloads(page)
  const result = await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    const bridge = (window as unknown as { __TAURI_INTERNALS__: { invoke: (...args: unknown[]) => Promise<unknown> } }).__TAURI_INTERNALS__
    const original = bridge.invoke
    const batch = {
      id: 'waiting', repo_id: 'diag/models', source: 'modelscope', status: 'queued', save_dir: 'models', added_at: Date.now(),
      files: ['active', 'resumed', 'untouched'].map(name => ({
        name, path: name, size: 222, file_type: 'model', task_id: name, run_id: name, version: 1, status: 'queued',
      })),
    }
    useAppStore.getState().restoreDownloadQueue([batch])
    try {
      bridge.invoke = async (cmd, payload, ...args) => {
        if (cmd !== 'remove_download_queue_entry') return original.call(bridge, cmd, payload, ...args)
        const files = batch.files.map(file => file.task_id === 'resumed' ? { ...file, run_id: 'new', version: 2 }
          : file.task_id === 'active' ? { ...file, status: 'active' } : file)
        useAppStore.getState().restoreDownloadQueue([{ ...batch, files }])
        return [{ taskId: 'resumed', runId: 'resumed', version: 1 }]
      }
      await useAppStore.getState().removeFromDownloadQueue('waiting')
      const { downloadTasks, downloadQueue } = useAppStore.getState()
      return { downloadTasks, files: downloadQueue[0].files }
    } finally {
      bridge.invoke = original
    }
  })
  expect(result.downloadTasks).toMatchObject({
    active: { status: 'active' }, resumed: { runId: 'new', version: 2 }, untouched: { status: 'queued' },
  })
  expect(result.files).toEqual(expect.arrayContaining([expect.objectContaining({ task_id: 'resumed', run_id: 'new' })]))
  expect(result.files).not.toContainEqual(expect.objectContaining({ task_id: 'active' }))
})

test('an admitted batch retains task progress but has no waiting-queue actions', async ({ page }) => {
  const queue = await showDownloads(page)
  const statuses = await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    useAppStore.getState().restoreDownloadQueue([{
      id: 'admitted', repo_id: 'diag/models', source: 'modelscope', status: 'active', save_dir: 'models',
      files: ['active', 'queued'].map(status => ({
        name: status, path: status, task_id: status, run_id: status, status, version: 1, size: 42,
      })),
    }])
    const { downloadTasks } = useAppStore.getState()
    return [downloadTasks.active.status, downloadTasks.queued.status]
  })
  expect(statuses).toEqual(['active', 'queued'])
  await expect(queue.locator('[data-queue-entry]')).toHaveCount(0)
})

test('a delayed move cannot resurrect a removed batch or hide an external enqueue', async ({ page }) => {
  const queue = await showDownloads(page)
  const requests = await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    const bridge = (window as unknown as { __TAURI_INTERNALS__: { invoke: (...args: unknown[]) => Promise<unknown> } }).__TAURI_INTERNALS__
    const original = bridge.invoke
    const batch = (id: string) => ({
      id, repo_id: 'diag/models', source: 'modelscope', status: 'queued', save_dir: 'models', added_at: Date.now(),
      files: [{ name: id, path: id, task_id: id, run_id: id, status: 'queued', version: 1, size: 42 }],
    })
    const { restoreDownloadQueue, moveQueueEntry, removeFromDownloadQueue, persistQueue } = useAppStore.getState()
    restoreDownloadQueue(['a', 'b'].map(batch))
    const orders: string[][] = []
    try {
      bridge.invoke = async (cmd, payload, ...args) => {
        if (cmd === 'remove_download_queue_entry') return (payload as { expected: unknown[] }).expected
        if (cmd !== 'persist_download_queue') return original.call(bridge, cmd, payload, ...args)
        orders.push((payload as { queue: Array<{ id: string }> }).queue.map(entry => entry.id))
        if (orders.length === 1) {
          await removeFromDownloadQueue('a')
          restoreDownloadQueue(['b', 'external'].map(batch))
        }
        return null
      }
      moveQueueEntry('b', 'up')
      await persistQueue()
      return orders
    } finally {
      bridge.invoke = original
    }
  })
  expect(requests).toEqual([['b', 'a'], ['b', 'external']])
  await expect(queue.locator('[data-queue-entry]')).toHaveCount(2)
  await expect(queue.locator('[data-queue-entry=a]')).toHaveCount(0)
  await expect(queue.locator('[data-queue-entry=external]')).toHaveCount(1)
})

test('a late management snapshot cannot restore a removed run', async ({page})=>{
  await page.addInitScript(()=>{localStorage.setItem('lang','zh-CN');localStorage.setItem('lastTab','downloads')})
  await page.goto('/')
  await expect(page.locator('#download-queue')).toBeVisible()
  const result = await page.evaluate(async () => {
    const modulePath = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ modulePath)
    const { removeFromDownloadQueue, restoreDownloadQueue } = useAppStore.getState()
    const old = {id:'late',repo_id:'audit/test',source:'modelscope',save_dir:'models',added_at:1,status:'queued',
      files:[{task_id:'old',run_id:'waiting',version:2,status:'queued',file_type:'model',name:'old.gguf',path:'old.gguf',size:2}]}
    restoreDownloadQueue([old])
    const api = (window as any).__TAURI_INTERNALS__
    const original = api.invoke
    let release!: () => void, started!: () => void
    const gate = new Promise<void>(resolve=>{release=resolve})
    const pending = new Promise<void>(resolve=>{started=resolve})
    let reads=0
    const refreshed = new Promise<void>(resolve=>window.addEventListener('lsm-download-settings-changed',()=>resolve(),{once:true}))
    try {
      api.invoke = async (cmd:string,args:any,...rest:unknown[])=>{
        if(cmd==='get_download_manager_snapshot') {
          if(++reads===1){started(); await gate; return {queue:[old]}}
          return {queue:[]}
        }
        if(cmd==='remove_download_queue_entry')return args.expected
        return original.call(api,cmd,args,...rest)
      }
      await window.__TAURI_BROWSER_TEST__.emitEvent('management-config-changed',{operation:'downloads.settings',revision:0})
      await pending
      await removeFromDownloadQueue('late')
      release()
      await refreshed
      return {tasks:!!useAppStore.getState().downloadTasks.old, entries:useAppStore.getState().downloadQueue.length}
    } finally {api.invoke=original}
  })
  expect(result).toEqual({tasks:false,entries:0})
})

test('startup restoration does not keep a duplicate before legacy run identities are assigned', async ({ page }) => {
  await page.addInitScript(() => { localStorage.setItem('lastTab', 'downloads') })
  await page.goto('/')
  await expect(page.locator('#download-queue')).toBeVisible()
  const result = await page.evaluate(async () => {
    const path = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ path)
    const files = ['first', 'second'].map((name, index) => ({
      name, path: name, status: 'queued', file_type: 'model', size: 1, task_id: index ? name : undefined,
    }))
    const entry = { id: 'legacy', repo_id: 'diag/test', source: 'modelscope', status: 'queued', save_dir: 'models', files }
    const api = (window as any).__TAURI_INTERNALS__
    const original = api.invoke
    let release!: () => void
    const gate = new Promise<void>(resolve => { release = resolve })
    try {
      api.invoke = async (cmd: string, ...args: unknown[]) => {
        if (cmd === 'get_download_manager_snapshot') return { queue: [entry] }
        if (cmd === 'restore_download_queue') {
          await gate
          return [{ ...entry, files: files.map(file => ({ ...file, task_id: file.name, run_id: 'current-' + file.name })) }]
        }
        return original.call(api, cmd, ...args)
      }
      await useAppStore.getState().loadConfig()
      release()
      await new Promise(resolve => setTimeout(resolve, 0))
      const { downloadQueue, downloadTasks } = useAppStore.getState()
      return {
        tasks: Object.keys(downloadTasks).sort(),
        runs: downloadQueue.flatMap((item: {files: Array<{run_id: string}>}) => item.files.map(file => file.run_id)),
      }
    } finally { api.invoke = original }
  })
  expect(result).toEqual({ tasks: ['first', 'second'], runs: ['current-first', 'current-second'] })
})
