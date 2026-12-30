import { expect, test, type Page } from '@playwright/test'

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'cluster')
  })
  await page.goto('/?scenario=cluster-add-worker')
  await page.getByRole('button', { name: '添加 Worker' }).click()
})

test('manual worker registration validates the entire port and trims the endpoint before testing', async ({ page }) => {
  const dialog = page.getByRole('dialog', { name: '添加 Worker' })
  const save = dialog.getByRole('button', { name: '保存' })
  const host = dialog.getByPlaceholder('192.168.x.x')
  const port = dialog.getByRole('spinbutton')
  await host.fill('   ')
  await expect(save).toBeDisabled()
  await host.fill('  192.168.50.20  ')
  for (const value of ['', '0', '-1', '12.5', '65536']) {
    await port.fill(value)
    await expect(port).toHaveValue(value)
    await expect(dialog.getByRole('alert')).toContainText('65535')
    await expect(save).toBeDisabled()
  }
  expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.some(c => c.command === 'add_worker'))).toBe(false)
  await port.fill('1')
  await expect(save).toBeEnabled()
  await port.fill('65535')
  await expect(dialog.getByRole('alert')).toHaveCount(0)
  await save.click()
  await expect(dialog).toBeHidden()
  const endpoint = { host: '192.168.50.20', port: 65535 }
  await expect.poll(() => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls
    .filter(c => c.command === 'add_worker' || c.command === 'test_worker')
    .map(c => c.payload))).toMatchObject([endpoint, endpoint])
})

test('registration failure leaves the Worker editable and explains the failure', async ({ page }) => {
  await page.evaluate(() => {
    const api = (window as any).__TAURI_INTERNALS__
    const original = api.invoke
    api.invoke = async (command: string, ...args: unknown[]) => {
      if (command === 'add_worker') throw new Error('Worker enrollment was not approved')
      return original(command, ...args)
    }
  })
  const dialog = page.getByRole('dialog', { name: '添加 Worker' })
  await dialog.getByPlaceholder('192.168.x.x').fill('192.168.50.20')
  await dialog.getByRole('button', { name: '保存' }).click()
  await expect(dialog.getByRole('alert')).toHaveText('Worker enrollment was not approved')
  await dialog.getByRole('spinbutton').fill('50053')
  await expect(dialog.getByRole('alert')).toHaveCount(0)
  await expect(dialog.getByRole('button', { name: '保存' })).toBeEnabled()
})

async function mockLaunch(page: Page) {
  await page.getByRole('dialog', { name: '添加 Worker' }).getByRole('button', { name: '取消' }).first().click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.evaluate(() => {
    const api = (window as any).__TAURI_INTERNALS__
    const original = api.invoke
    let count = 0
    api.invoke = async (command: string, payload: Record<string, unknown>, ...args: unknown[]) => {
      if (command === 'start_local_rpc' || command === 'ssh_launch_rpc') {
        if (++count === 1) return { ok: false, error: 'RPC unavailable' }
        return { ok: true, port: payload.rpcPort ?? payload.port }
      }
      return original(command, payload, ...args)
    }
  })
}

test('local RPC validates the entire port, clears stale failures and retries using the corrected port', async ({ page }) => {
  await mockLaunch(page)
  const open = page.getByRole('button', { name: '本地启动', exact: true })
  await open.click()
  const dialog = page.getByRole('dialog')
  const port = dialog.getByRole('spinbutton', { name: 'RPC 端口' })
  const launch = dialog.getByRole('button', { name: '启动', exact: true })
  for (const value of ['', '0', '-1', '12.5', '65536']) {
    await port.fill(value)
    await expect(port).toHaveValue(value)
    await expect(dialog.getByRole('alert')).toContainText('65535')
    await expect(launch).toBeDisabled()
  }
  await page.keyboard.press('Escape')
  await open.click()
  await expect(port).toHaveValue('50052')
  await port.fill('1')
  await launch.click()
  await expect(dialog.getByRole('alert')).toHaveText('RPC unavailable')
  await port.fill('65535')
  await expect(dialog.getByRole('alert')).toHaveCount(0)
  await launch.click()
  await expect(dialog).toBeHidden()
  expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.find(c => c.command === 'add_worker')?.payload))
    .toMatchObject({ origin: 'local', port: 65535 })
})

test('SSH launch validates both ports before advancing and clears errors on reopen', async ({ page }) => {
  await mockLaunch(page)
  const open = page.getByRole('button', { name: '一键启动 Worker' })
  await open.click()
  const dialog = page.getByRole('dialog')
  const next = dialog.getByRole('button', { name: '下一步' })
  const rpc = dialog.getByRole('spinbutton', { name: 'RPC 端口' })
  const ssh = dialog.getByRole('spinbutton', { name: 'SSH 端口' })
  for (const port of [rpc, ssh]) {
    for (const value of ['', '0', '-1', '12.5', '65536']) {
      await port.fill(value)
      await expect(port).toHaveValue(value)
      await expect(port).toHaveAttribute('aria-invalid', 'true')
      await expect(dialog.getByRole('alert')).toContainText('65535')
      await expect(next).toBeDisabled()
    }
    await port.fill(port === rpc ? '1' : '65535')
    await expect(next).toBeEnabled()
  }
  await dialog.getByPlaceholder('192.168.x.x').fill('192.168.50.30')
  await next.click()
  await dialog.getByPlaceholder('root').fill('test')
  await dialog.getByPlaceholder('~/.ssh/id_rsa').fill('dummy-key')
  await next.click()
  await expect(dialog.getByText('test@192.168.50.30:65535')).toBeVisible()
  const launch = dialog.getByRole('button', { name: '启动 Worker', exact: true })
  await launch.click()
  await expect(dialog.getByRole('alert')).toHaveText('RPC unavailable')
  await page.keyboard.press('Escape')
  await expect(dialog).toBeHidden()
  await open.click()
  await expect(rpc).toHaveValue('1')
  await next.click()
  await next.click()
  await expect(dialog.getByRole('alert')).toHaveCount(0)
  await launch.click()
  await expect(dialog).toBeHidden()
  expect(await page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls.find(c => c.command === 'add_worker')?.payload))
    .toMatchObject({ origin: 'ssh', port: 1 })
})

test('switching local RPC modes sends exactly the displayed engine', async ({ page }) => {
  await mockLaunch(page)
  await page.evaluate(async () => {
    const path = '/src/store.ts'
    const { useAppStore } = await import(/* @vite-ignore */ path)
    const engine = useAppStore.getState().engines[0]
    useAppStore.setState({
      defaultEngineId: 'preferred',
      engines: [{ ...engine, id: 'first', dir: 'first-dir' }, { ...engine, id: 'preferred', dir: 'preferred-dir' }],
    })
    const api = (window as any).__TAURI_INTERNALS__
    const original = api.invoke
    api.invoke = async (cmd: string, args: { engineDir: string }) =>
      cmd === 'start_local_rpc' ? {ok: false, error: 'Selected ' + args.engineDir} : original(cmd, args)
  })
  await page.getByRole('button', {name: '本地启动', exact: true}).click()
  const dialog = page.getByRole('dialog')
  const launch = dialog.getByRole('button', {name: '启动', exact: true})
  const list = dialog.getByRole('combobox')
  await expect(list).toHaveValue('preferred')
  await launch.click()
  await expect(dialog.getByRole('alert')).toHaveText('Selected preferred-dir')
  await list.selectOption('first')
  await dialog.getByRole('radio', {name: '自定义'}).check()
  await expect(launch).toBeDisabled()
  await dialog.getByRole('textbox').fill('other-dir')
  await dialog.getByRole('radio', {name: '引擎'}).check()
  await expect(list).toHaveValue('first')
  await launch.click()
  await expect(dialog.getByRole('alert')).toHaveText('Selected first-dir')
  await dialog.getByRole('radio', {name: '自定义'}).check()
  await launch.click()
  await expect(dialog.getByRole('alert')).toHaveText('Selected other-dir')
})
