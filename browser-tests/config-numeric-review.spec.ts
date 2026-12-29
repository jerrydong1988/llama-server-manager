import { expect, test, type Locator, type Page } from '@playwright/test'

async function openConfig(page: Page, scenario: string) {
  await page.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'instances')
  })
  await page.goto('/?scenario=' + scenario)
  await page.getByRole('button', { name: '配置参数', exact: true }).last().click()
}

test('managed and manual ports and batch sizes block invalid previews and saves', async ({ page }) => {
  await openConfig(page, 'v070-parameters')
  const search = page.getByRole('textbox', { name: '参数搜索' })
  const save = page.getByRole('button', { name: '保存配置', exact: true })
  for (const [field, value, valid, message] of [
    ['port', '65536', '18081', /端口必须.*65535/],
    ['batch_size', '-1', '256', /批大小和微批大小必须/],
    ['ubatch_size', '4294967296', '128', /批大小和微批大小必须/],
  ] as const) {
    await search.fill('--' + field.replace('_', '-'))
    const input = page.locator(`[data-config-field="${field}"] input[type=number]`)
    await input.fill(value)
    await expect(page.getByText(message).first()).toBeVisible()
    await expect(save).toBeDisabled()
    await input.fill(valid)
    await expect(save).toBeEnabled()
  }
  await search.clear()
  await page.getByRole('button', { name: /手动启动命令/ }).click()
  const port = page.locator('[data-config-field="port"] input')
  await port.fill('0')
  await expect(save).toBeDisabled()
  await port.fill('65535')
  await expect(save).toBeEnabled()
})

for (const scenario of ['gufo', 'flm', 'qwenox']) {
  test(scenario + ' validates port and context before preview and persistence', async ({ page }) => {
    await openConfig(page, scenario)
    const qwenox = scenario === 'qwenox'
    const save = page.getByRole('button', { name: '校验并保存' })
    const preview = page.getByRole('button', { name: /预览命令/ })
    const checkTypedNegative = async (input: Locator) => {
      await input.selectText()
      await input.pressSequentially('-1234')
      await expect(input).toHaveValue('-1234')
      await expect(save).toBeDisabled()
      await expect(preview).toBeDisabled()
    }
    const port = page.getByRole('spinbutton', { name: qwenox ? 'API 端口' : '本地端口' })
    await checkTypedNegative(port)
    await port.fill('65536')
    await expect(save).toBeDisabled()
    await expect(preview).toBeDisabled()
    await expect(page.getByText(/端口必须.*65535/)).toBeVisible()
    await port.fill('18081')
    const context = page.getByRole('spinbutton', { name: qwenox ? /单槽上下文/ : /上下文 Token 数/ })
    await checkTypedNegative(context)
    await context.fill(qwenox ? '1023' : '4294967296')
    await expect(save).toBeDisabled()
    await expect(preview).toBeDisabled()
    await context.fill(qwenox ? '1024' : '0')
    if (qwenox) {
      const internal = page.getByRole('spinbutton', { name: '推理端口' })
      await checkTypedNegative(internal)
      await internal.fill('65536')
      await expect(save).toBeDisabled()
      await internal.fill('0')
    }
    await expect(save).toBeEnabled()
  })
}
