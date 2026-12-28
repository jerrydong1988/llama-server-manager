import { chromium } from '@playwright/test'
import { spawn } from 'node:child_process'
import { readFile, mkdir, mkdtemp, copyFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

const projectRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const publishedDir = path.join(projectRoot, 'public', 'docs', 'guide')
// Capture outside Vite's watched public directory to avoid reloads and file races.
const temporaryRoot = path.resolve(tmpdir())
const outputDir = await mkdtemp(path.join(temporaryRoot, 'lsm-guide-capture-'))
const baseUrl = 'http://127.0.0.1:4173'
const appUrl = `${baseUrl}/?scenario=docs-screenshots&tree=branches`
const packageJson = JSON.parse(await readFile(path.join(projectRoot, 'package.json'), 'utf8'))
const version = packageJson.version

const pageShots = [
  { id: 'dashboard', file: '01-dashboard.png', target: '[data-guide="dashboard"]' },
  { id: 'model-repo', file: '02-model-repository.png', target: '[data-guide="model-search"]' },
  { id: 'downloads', file: '03-download-manager.png', target: '[data-guide="download-source"]' },
  { id: 'engine', file: '04-engine-manager.png', target: '[data-guide="engine-scan"]' },
  { id: 'instances', file: '05-instance-manager.png', target: '[data-guide="instance-create"]' },
  { id: 'config', file: '06-configuration.png', target: '[data-guide="config-save"]', scenario: 'docs-screenshots' },
  { id: 'cluster', file: '07-cluster-manager.png', target: '[data-guide="cluster-scan"]' },
  { id: 'proxy', file: '08-instance-routing.png', target: '[data-guide="proxy-overview"]' },
  { id: 'perf', file: '09-performance.png', target: '[data-guide="perf-select"]' },
  { id: 'bigscreen', file: '10-monitoring-wall.png', target: '[data-guide="monitoring-wall"]' },
  { id: 'logs', file: '11-server-logs.png', target: '[data-guide="logs-clear"]' },
  { id: 'config', file: '12-gufo-configuration.png', target: '[data-testid="gufo-config-page"]', scenario: 'gufo' },
  { id: 'instances', file: '13-background-tasks.png', target: '[data-testid="background-tasks"]', scenario: 'default', tasks: true },
  { id: 'storage', file: '14-storage-maintenance.png', target: '[data-storage-group="private-scratch"]', scenario: 'storage-maintenance' },
  { id: 'proxy', file: '15-routing-api-keys.png', target: '[role="tabpanel"][aria-labelledby="router-tab-keys"]', scenario: 'docs-screenshots', detail: 'keys' },
  { id: 'instances', file: '16-model-picker.png', target: 'dialog.model-picker-dialog[open]', scenario: 'docs-screenshots', detail: 'picker' },
  { id: 'config', file: '17-qwenox-configuration.png', target: '[data-testid="qwenox-config-page"]', scenario: 'qwenox' },
  { id: 'perf', file: '18-qwenox-monitoring.png', target: '[data-guide="perf-select"]', scenario: 'docs-screenshots&engine=qwenox' },
  { id: 'proxy', file: '19-checkpoint-exit.png', target: '[data-guide="proxy-overview"]', scenario: 'docs-screenshots', detail: 'exit',
    clip: { x: 400, y: 250, width: 800, height: 500 } },
  { id: 'config', file: '20-fastflowlm-configuration.png', target: '[data-testid="fastflowlm-config-page"]', scenario: 'flm&guide' },
]

const flows = [
  {
    file: 'flow-01-first-run.png',
    title: '首次运行',
    englishTitle: 'First Run',
    subtitle: '从本地模型到可启动实例的完整准备流程',
    steps: [
      { image: '02-model-repository.png', title: '扫描模型', description: 'Scan local GGUF models', position: 'left top' },
      { image: '04-engine-manager.png', title: '识别引擎', description: 'Discover llama-server engines', position: 'left top' },
      { image: '05-instance-manager.png', title: '创建实例', description: 'Create a reusable instance', position: 'left top' },
    ],
  },
  {
    file: 'flow-02-start-and-diagnose.png',
    title: '启动与诊断',
    englishTitle: 'Start and Diagnose',
    subtitle: '启动服务后观察资源状态，并用日志定位异常',
    steps: [
      { image: '05-instance-manager.png', title: '启动实例', description: 'Start the selected instance', position: 'left top' },
      { image: '09-performance.png', title: '观察性能', description: 'Review utilization and throughput', position: 'left top' },
      { image: '11-server-logs.png', title: '检查日志', description: 'Inspect server output and errors', position: 'left top' },
    ],
  },
  {
    file: 'flow-03-route-requests.png',
    title: '统一路由',
    englishTitle: 'Route Requests',
    subtitle: '把可用实例纳入规则，再通过 OpenAI / Anthropic 兼容端点访问',
    steps: [
      { image: '05-instance-manager.png', title: '准备实例', description: 'Keep target instances available', position: 'left top' },
      { image: '08-instance-routing.png', title: '配置路由', description: 'Set aliases and routing policy', position: 'left top' },
      { image: '08-instance-routing.png', title: '调用统一端点', description: 'Use one compatible API endpoint', position: '37% top' },
    ],
  },
]

const delay = (ms) => new Promise(resolve => setTimeout(resolve, ms))

async function serverResponds() {
  try {
    const response = await fetch(baseUrl, { signal: AbortSignal.timeout(1_000) })
    return response.ok
  } catch {
    return false
  }
}

async function waitForServer(serverProcess) {
  const deadline = Date.now() + 120_000
  while (Date.now() < deadline) {
    if (await serverResponds()) return
    if (serverProcess?.exitCode != null) {
      throw new Error(`browser-test server exited with code ${serverProcess.exitCode}`)
    }
    await delay(250)
  }
  throw new Error(`browser-test server did not become ready at ${baseUrl}`)
}

function startServer() {
  const viteCli = path.join(projectRoot, 'node_modules', 'vite', 'bin', 'vite.js')
  const child = spawn(process.execPath, [viteCli, '--config', 'vite.browser-test.config.ts'], {
    cwd: projectRoot,
    env: process.env,
    stdio: ['ignore', 'pipe', 'pipe'],
    windowsHide: true,
  })
  child.stdout.on('data', chunk => process.stdout.write(chunk))
  child.stderr.on('data', chunk => process.stderr.write(chunk))
  return child
}

async function waitForStableLayout(page) {
  await page.evaluate(async () => {
    await document.fonts.ready
    document.querySelectorAll('main > div').forEach(element => {
      if (element instanceof HTMLElement && getComputedStyle(element).overflowY === 'auto') {
        element.scrollTop = 0
      }
    })
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
  })
  await page.waitForTimeout(180)
  await page.mouse.move(6, 6)
  await page.waitForTimeout(120)
}

async function assertCaptureState(page, expectedId) {
  const state = await page.evaluate(() => ({
    version: document.querySelector('.shell-brand-copy small')?.textContent,
    marker: document.documentElement.dataset.tauriBrowserTest,
    unhandled: document.documentElement.dataset.tauriMockUnhandled,
    activeIds: [...document.querySelectorAll('[data-nav-id][aria-current="page"]')]
      .map(element => element.getAttribute('data-nav-id')),
    hoveredIds: [...document.querySelectorAll('[data-nav-id]:hover')]
      .map(element => element.getAttribute('data-nav-id')),
  }))
  if (state.marker !== '__LLAMA_MANAGER_BROWSER_TEST_BACKEND__') {
    throw new Error('documentation capture did not load the isolated browser-test backend')
  }
  if (state.version !== `v${version}`) throw new Error(`Expected v${version} in the captured application, saw ${state.version}`)
  if (state.unhandled !== '[]') {
    throw new Error(`documentation capture has unhandled Tauri calls: ${state.unhandled}`)
  }
  if (state.activeIds.length !== 1 || state.activeIds[0] !== expectedId) {
    throw new Error(`expected one active navigation item (${expectedId}), received ${state.activeIds.join(', ')}`)
  }
  if (state.hoveredIds.length > 0) {
    throw new Error(`navigation hover residue detected: ${state.hoveredIds.join(', ')}`)
  }
}

async function openExampleKey(page) {
  const refresh = page.locator('[data-guide="proxy-overview"]').getByRole('button', { name: '刷新' })
  await refresh.waitFor()
  await page.evaluate(async () => {
    if (!window.__TAURI_BROWSER_TEST__) throw new Error('Expected the isolated documentation fixture')
    const api = window.__TAURI_INTERNALS__
    const config = await api.invoke('get_proxy_config')
    const callers = ['桌面助手', '文档检索', '开发环境', '自动化测试', '编辑器', '团队应用', '数据分析', '临时演示', '归档任务', '移动客户端']
    config.api_keys = callers.map((name, index) => ({
      id: `guide-caller-${index}`, name, key: `sha256:${'a'.repeat(43)}`,
      enabled: index !== 3 && index !== 7, scopes: ['inference', 'discovery'],
      requests_per_minute: index % 2 ? 30 : 60, max_concurrent_requests: index % 2 ? 1 : 2,
      daily_token_budget: 0, monthly_token_budget: 0, daily_token_limit: 0, monthly_token_limit: 0,
      quota_default_output_tokens: 32768,
    }))
    await api.invoke('save_proxy_config', { config })
  })
  await refresh.click()
  await page.getByRole('tab', { name: 'API Key', exact: true }).click()
  await page.getByRole('button', { name: '编辑 桌面助手', exact: true }).click()
  await page.getByRole('heading', { name: '编辑 API Key' }).waitFor()
}

async function openExampleModelTree(page) {
  await page.locator('[data-guide=instance-create]').click()
  const open = page.locator('[data-guide-dialog=create-instance]').getByRole('button', { name: '从模型仓库选择' })
  await open.click()
  const dialog = page.getByRole('dialog', { name: '从模型仓库选择' })
  await dialog.getByText('Qwen3 VL 7B · Q5_K_M', { exact: true }).click()
  await open.click()
  await dialog.locator('[aria-pressed=true]').waitFor()
}

async function seedLogs(page) {
  await page.evaluate(async () => {
    const lines = [
      'main: build = b10042 (6d2f8e1) with CUDA 12.4',
      'load_tensors: loading model tensors, this can take a moment...',
      'load_tensors: offloaded 33/33 layers to GPU',
      'llama_context: n_ctx = 32768, n_batch = 2048, flash_attn = enabled',
      'server: model loaded successfully',
      'server: listening on http://127.0.0.1:18081',
      'slot update_slots: id 0 | task 18 | prompt processing progress 100%',
      'slot update_slots: id 0 | task 18 | generated 256 tokens at 47.6 tok/s',
    ]
    await window.__TAURI_BROWSER_TEST__.emitEvent('server-log-batch', {
      instanceId: 'browser-test-instance',
      lines,
    })
    await window.__TAURI_BROWSER_TEST__.emitEvent('health-status', {
      instanceId: 'browser-test-instance',
      status: 'ok',
    })
    await window.__TAURI_BROWSER_TEST__.emitEvent('download-progress', {
      queueId: 'docs-download-active',
      taskId: 'docs-download-task-active',
      runId: 'docs-download-run-active',
      version: 3,
      fileName: 'Qwen3-14B-Q4_K_M.gguf',
      repoId: 'Qwen/Qwen3-14B-GGUF',
      source: 'huggingface',
      remotePath: 'Qwen3-14B-Q4_K_M.gguf',
      downloaded: 5_368_709_120,
      total: 9_124_839_936,
      speed: 18_874_368,
    })
  })
}

function flowMarkup(flow, images) {
  const cards = flow.steps.map((step, index) => `
    <article class="card">
      <img src="${images.get(step.image)}" style="object-position:${step.position}" alt="" />
      <div class="shade"></div>
      <div class="step">${index + 1}</div>
      <div class="caption">
        <div class="stepTitle">${step.title}</div>
        <div class="description">${step.description}</div>
      </div>
    </article>`).join('')

  return `<!doctype html>
  <html lang="zh-CN"><head><meta charset="utf-8"><style>
    *{box-sizing:border-box} html,body{margin:0;width:3840px;height:2400px;overflow:hidden}
    body{font-family:"Microsoft YaHei UI","Noto Sans SC","Segoe UI",sans-serif;color:#f8fafc;background:
      radial-gradient(circle at 84% 8%,rgba(37,99,235,.2),transparent 30%),
      radial-gradient(circle at 12% 90%,rgba(14,165,233,.11),transparent 32%),#07101f}
    .header{height:330px;padding:102px 112px 0;position:relative}
    h1{font-size:84px;line-height:1.05;letter-spacing:-2px;margin:0;font-weight:800}
    h1 span{color:#94a3b8;font-weight:700}.subtitle{font-size:34px;color:#94a3b8;margin-top:28px}
    .version{position:absolute;right:112px;top:154px;font-size:28px;color:#93c5fd}
    .grid{display:grid;grid-template-columns:repeat(3,1fr);gap:40px;height:1950px;padding:0 112px 112px}
    .card{position:relative;overflow:hidden;border-radius:28px;border:2px solid rgba(100,116,139,.72);background:#020617;box-shadow:0 34px 90px rgba(0,0,0,.34)}
    .card img{width:100%;height:100%;object-fit:cover;display:block}
    .shade{position:absolute;inset:0;background:linear-gradient(to bottom,rgba(2,6,23,.04) 36%,rgba(2,6,23,.28) 58%,rgba(2,6,23,.98) 100%)}
    .step{position:absolute;top:44px;left:44px;width:112px;height:112px;border-radius:999px;display:grid;place-items:center;font-size:54px;font-weight:800;background:#2563eb;border:10px solid rgba(147,197,253,.2);box-shadow:0 14px 44px rgba(37,99,235,.5)}
    .caption{position:absolute;left:58px;right:58px;bottom:64px}.stepTitle{font-size:54px;line-height:1.2;font-weight:800;letter-spacing:-1px}.description{font-size:28px;color:#cbd5e1;margin-top:18px}
  </style></head><body>
    <header class="header"><h1>${flow.title} <span>/ ${flow.englishTitle}</span></h1><div class="subtitle">${flow.subtitle}</div><div class="version">Llama Server Manager v${version}</div></header>
    <main class="grid">${cards}</main>
  </body></html>`
}

async function validatePng(filePath, expectedWidth, expectedHeight) {
  const bytes = await readFile(filePath)
  if (bytes.length < (expectedWidth < 3200 ? 40_000 : 150_000)) throw new Error(`${path.basename(filePath)} is unexpectedly small (${bytes.length} bytes)`)
  const width = bytes.readUInt32BE(16)
  const height = bytes.readUInt32BE(20)
  if (width !== expectedWidth || height !== expectedHeight) {
    throw new Error(`${path.basename(filePath)} has ${width}x${height}, expected ${expectedWidth}x${expectedHeight}`)
  }
  return bytes.length
}

await mkdir(publishedDir, { recursive: true })
let serverProcess = null
let browser
let complete = false

async function stopOwnedServer() {
  const child = serverProcess
  serverProcess = null
  if (!child || child.exitCode != null || child.signalCode != null) return
  await new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(new Error('documentation server did not exit')), 5_000)
    child.once('exit', () => { clearTimeout(timeout); resolve() })
    child.kill()
  })
}

try {
  if (!(await serverResponds())) serverProcess = startServer()
  await waitForServer(serverProcess)

  browser = await chromium.launch({ headless: true })
  const context = await browser.newContext({
    viewport: { width: 1600, height: 1000 },
    deviceScaleFactor: 2,
    colorScheme: 'dark',
    locale: 'zh-CN',
    timezoneId: 'Asia/Shanghai',
    reducedMotion: 'reduce',
  })
  await context.addInitScript(() => {
    localStorage.setItem('lang', 'zh-CN')
    localStorage.setItem('lastTab', 'dashboard')
  })
  const page = await context.newPage()
  // The sample series and the monitoring clock must describe the same instant
  // even when capturing earlier chapters takes longer than the live-rate window.
  const sampleTime = new Date()
  sampleTime.setUTCHours(2, 30, 0, 0)
  await page.clock.setFixedTime(sampleTime)
  await page.goto(appUrl + '&engineGallery', { waitUntil: 'domcontentloaded' })
  await page.waitForFunction(() => document.documentElement.dataset.tauriBrowserTest === '__LLAMA_MANAGER_BROWSER_TEST_BACKEND__')
  await page.locator('[data-guide="dashboard"]').waitFor({ state: 'visible' })
  await seedLogs(page)

  for (const shot of pageShots) {
    if (shot.scenario) {
      await page.goto(shot.scenario === 'docs-screenshots' ? appUrl : `${baseUrl}/?scenario=${shot.scenario}`, { waitUntil: 'domcontentloaded' })
      if (shot.id !== 'perf') await page.locator('[data-nav-id="instances"]').click()
    }
    if (shot.id === 'config') {
      const configureButton = page.getByRole('button', { name: '配置参数', exact: true })
      await configureButton.first().waitFor({ state: 'visible' })
      if (shot.scenario === 'docs-screenshots') await seedLogs(page)
      if (shot.scenario === 'gufo') {
        await page.evaluate(async () => {
          const { useAppStore } = await import('/src/store.ts')
          const store = useAppStore.getState()
          const instance = store.instances.find(item => item.id === 'browser-test-instance')
          store.updateInstance(instance.id, { name: 'Gufo Qwen3.8 示例', config: {
            ...instance.config, name: 'Gufo Qwen3.8 示例', alias: 'qwen38-flash-next',
            model_path: 'C:\\Models\\Qwen3.8-Flash-Next-Q4_K_M-00001-of-00002.gguf',
          } })
        })
      }
      if (await configureButton.count() !== 1) {
        throw new Error(`expected one configuration shortcut for ${shot.file}, found ${await configureButton.count()}`)
      }
      await configureButton.click()
      if (shot.scenario === 'qwenox') {
        await page.getByTestId('qwenox-config-page').getByText(/68[.]04.*95[.]00/).waitFor()
        if (await page.getByText('example-local-api', { exact: true }).count()) throw new Error('Unexpected sample credential')
      }
    } else {
      const navigation = page.locator(`[data-nav-id="${shot.id}"]`)
      if (await navigation.getAttribute('aria-current') !== 'page') await navigation.click()
    }
    if (shot.scenario === 'gufo') {
      await page.getByRole('button', { name: '384K', exact: true }).click()
      await page.getByLabel('思考预算（Token 数）', { exact: true }).fill('4096')
      await page.getByRole('combobox', { name: '推测解码', exact: true }).selectOption('mtp')
      await page.getByLabel('匹配的 MTP 模型', { exact: true }).fill('C:\\Models\\Qwen3.8-Flash-Next-MTP-Q4_0.gguf')
    }
    if (shot.scenario === 'flm&guide') {
      const panel = page.getByTestId('fastflowlm-config-page')
      await panel.locator('select[id$="-embed"]').selectOption('embed-gemma2:740m')
      await panel.locator('select[id$="-asr"]').selectOption('whisper-v3:turbo')
    }
    if (shot.detail) {
      if (await page.locator('html').evaluate(el => el.classList.contains('dark'))) {
        await page.getByRole('button', { name: '切换到明亮模式' }).click()
      }
      if (shot.detail === 'exit') {
        await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('proxy-exit-confirmation-requested', {}))
        await page.getByRole('button', { name: '停止实例与路由并退出' }).click()
        await page.getByRole('dialog', { name: '正在停止服务并退出' }).waitFor()
        await page.evaluate(() => window.__TAURI_BROWSER_TEST__.emitEvent('runtime-exit-progress', {
          stage: 'verifying', instanceId: 'browser-test-instance', index: 1, count: 1,
          slot: 0, bytes: 3543348019, total: 7036504380,
        }))
        await page.getByRole('progressbar', { name: '正在校验已写入的 KV 缓存' }).waitFor()
      }
      if (shot.detail === 'keys') await openExampleKey(page)
      if (shot.detail === 'picker') await openExampleModelTree(page)
    }
    if (shot.tasks) {
      await page.evaluate(() => {
        const task = window.__MANAGEMENT_TASK_TEST__.tasks.find(item => item.id === 'task-succeeded')
        task.result = { scanned_models: 28, added_models: 2, updated_models: 1 }
      })
      await page.getByRole('button', { name: '任务中心', exact: true }).click()
      await page.getByRole('tab', { name: '后台任务', exact: true }).click()
      await page.getByTestId('task-task-succeeded').click()
    }
    await page.waitForFunction(id => document.querySelector(`[data-nav-id="${id}"]`)?.getAttribute('aria-current') === 'page', shot.id)
    await page.locator(shot.target).waitFor({ state: 'visible' })
    if (shot.id === 'model-repo') {
      await page.locator('[data-guide="model-search"]').getByText('Qwen3 VL 7B · Q5_K_M', { exact: true }).click()
    }
    if (shot.id === 'perf') {
      await page.locator('.live-plot [data-trace="speed"] .trace-drawing').waitFor()
      await page.locator('.monitor-records tbody tr').first().waitFor()
      if (shot.scenario?.includes('engine=qwenox')) {
        await page.locator('.monitor-records tbody tr').first().getByRole('button').click()
        await page.locator('.monitor-record-detail').filter({ hasText: '实际预填充 264' }).waitFor()
      }
    }
    if (shot.id === 'bigscreen') await page.locator('[data-wall-rate="live"]').waitFor()
    await waitForStableLayout(page)
    await assertCaptureState(page, shot.id)
    await page.screenshot({ path: path.join(outputDir, shot.file), animations: 'disabled', clip: shot.clip })
    process.stdout.write(`captured ${shot.file}\n`)
  }
  await context.close()

  const images = new Map()
  for (const shot of pageShots) {
    const bytes = await readFile(path.join(outputDir, shot.file))
    images.set(shot.file, `data:image/png;base64,${bytes.toString('base64')}`)
  }

  const posterContext = await browser.newContext({
    viewport: { width: 3840, height: 2400 },
    deviceScaleFactor: 1,
    colorScheme: 'dark',
    locale: 'zh-CN',
    reducedMotion: 'reduce',
  })
  const posterPage = await posterContext.newPage()
  for (const flow of flows) {
    await posterPage.setContent(flowMarkup(flow, images), { waitUntil: 'load' })
    await posterPage.evaluate(() => document.fonts.ready)
    await posterPage.screenshot({ path: path.join(outputDir, flow.file), animations: 'disabled' })
    process.stdout.write(`composed ${flow.file}\n`)
  }
  await posterContext.close()

  const validation = []
  for (const shot of pageShots) {
    const { width, height } = shot.clip ?? { width: 1600, height: 1000 }
    validation.push({ file: shot.file, bytes: await validatePng(path.join(outputDir, shot.file), width * 2, height * 2) })
  }
  for (const flow of flows) {
    validation.push({ file: flow.file, bytes: await validatePng(path.join(outputDir, flow.file), 3840, 2400) })
  }
  process.stdout.write(`${JSON.stringify(validation, null, 2)}\n`)
  await browser.close()
  browser = null
  await stopOwnedServer()
  for (const { file } of validation) {
    await copyFile(path.join(outputDir, file), path.join(publishedDir, file))
  }
  complete = true
} finally {
  await browser?.close()
  await stopOwnedServer()
  if (complete) {
    if (path.dirname(path.resolve(outputDir)) !== temporaryRoot || !path.basename(outputDir).startsWith('lsm-guide-capture-')) {
      throw new Error('Refusing to remove an unexpected capture directory')
    }
    await rm(outputDir, { recursive: true, force: true })
  } else {
    process.stderr.write(`Unfinished captures preserved at ${outputDir}\n`)
  }
}
