import { expect, test, type Page } from '@playwright/test'

async function openDraft(page: Page) {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'instances')
  })
  await page.goto('/?scenario=port-check-race')
  const open = page.locator('[data-guide="instance-create"]')
  await open.click()
  const modal = page.locator('[data-guide-dialog="create-instance"]')
  const name = modal.getByRole('textbox').first()
  await name.fill('Creation review')
  await modal.getByRole('button', { name: '从模型仓库选择' }).click()
  await page.getByRole('button', { name: /Qwen Browser Test Q8_0.gguf/ }).click()
  const submit = modal.getByRole('button', { name: '创建实例', exact: true })
  await expect(submit).toBeEnabled()
  return { open, modal, name, submit, port: modal.getByRole('spinbutton') }
}

const checkedPorts = (page: Page) => page.evaluate(() => window.__TAURI_BROWSER_TEST__.calls
  .filter(call => call.command === 'check_port').map(call => (call.payload as { port: number }).port))

const created = (page: Page) => page.evaluate(() => Object.values(window.__TAURI_BROWSER_TEST__.state.instances)
  .filter(instance => instance.name.startsWith('Creation review')).map(instance => [instance.name, instance.port]))

test('cancel invalidates an in-flight create even after the dialog is reopened', async ({ page }) => {
  const { open, modal, name, submit } = await openDraft(page)
  await submit.click()
  await expect.poll(() => checkedPorts(page)).toEqual([8080])
  await modal.getByRole('button', { name: '取消', exact: true }).click()
  await expect(modal).toHaveCount(0)
  await open.click()
  await name.fill('Creation review replacement')
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releasePortCheck(8080, true))
  await expect(name).toHaveValue('Creation review replacement')
  await expect(submit).toBeEnabled()
  expect(await created(page)).toEqual([])
})

test('only one create can run, and a failed check unlocks the draft for edits', async ({ page }) => {
  const { modal, name, port, submit } = await openDraft(page)
  await submit.click()
  await expect.poll(() => checkedPorts(page)).toEqual([8080])
  await expect(submit).toBeDisabled()
  await expect(name).toBeDisabled()
  await expect(port).toBeDisabled()
  await submit.evaluate(button => (button as HTMLButtonElement).click())
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releasePortCheck(8080, false))
  await expect(modal.getByText('端口已被占用', { exact: true })).toBeVisible()
  await expect(submit).toBeEnabled()
  expect(await created(page)).toEqual([])
  await name.fill('Creation review revised')
  await submit.click()
  await expect.poll(() => checkedPorts(page)).toEqual([8080, 8080])
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releasePortCheck(8080, true))
  await expect(modal).toHaveCount(0)
  await expect.poll(() => created(page)).toEqual([['Creation review revised', 8080]])
})

test('out-of-range and fractional ports never reach IPC, and 65535 does not overflow the next draft', async ({ page }) => {
  const { open, modal, port, submit } = await openDraft(page)
  for (const value of ['0', '1.5', '65536']) {
    await port.fill(value)
    await expect(modal.getByText(/端口必须.*65535/)).toBeVisible()
    await expect(submit).toBeDisabled()
  }
  await modal.getByRole('button', { name: '取消', exact: true }).click()
  await open.click()
  await expect(port).toHaveValue('65536')
  await expect(modal.getByText(/端口必须.*65535/)).toBeVisible()
  await expect(submit).toBeDisabled()
  await port.fill('65535')
  await expect.poll(() => checkedPorts(page)).toEqual([65535])
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releasePortCheck(65535, true))
  await expect(modal.getByText('端口可用', { exact: true })).toBeVisible()
  await expect(modal.getByText(/端口必须/)).toHaveCount(0)
  await submit.click()
  await expect.poll(() => checkedPorts(page)).toEqual([65535, 65535])
  await page.evaluate(() => window.__TAURI_BROWSER_TEST__.releasePortCheck(65535, true))
  await expect(modal).toHaveCount(0)
  await expect.poll(() => created(page)).toEqual([['Creation review', 65535]])
  await open.click()
  const next = Number(await port.inputValue())
  expect(next).toBeGreaterThanOrEqual(1)
  expect(next).toBeLessThanOrEqual(65535)
})
