const assert = require('node:assert/strict')
require('./test-inference-throughput.cjs')
const fs = require('node:fs')
const Module = require('node:module')
const path = require('node:path')
const esbuild = require('esbuild')

const entry = `
  import assert from 'node:assert/strict'
  import {
    aggregateLiveThroughput,
    appendThroughputPoint,
    buildChartAxis,
    buildFleetThroughputSeries,
    buildLiveThroughput,
    buildRequestPressure,
    buildResourceSignals,
    buildServiceStatus,
    formatRequestPressureDetail,
    buildTelemetryThroughputPoints,
    mergeThroughputPoints,
    monitoringFramePoints,
  } from './src/components/monitoring/monitoringViewModel'
  import {
    appendMonitoringFrame,
    mergeMonitoringFrames,
  } from './src/store/monitoringSlice'

  import { observedStats, trendSegments, measuredFrame, currentHost } from './src/components/monitoring/readingModel'
  const points = [
    { ts: 1000, value: 200, state: 'live' }, { ts: 2000, value: 0, state: 'idle' },
    { ts: 3000, value: 40, state: 'live' }, { ts: 4000, value: 500, state: 'partial' },
    { ts: 5000, value: 20, state: 'live' }, { ts: 6000, value: null, state: 'unavailable' },
    { ts: 17000, value: 30, state: 'live' }, { ts: 28000, value: 800, state: 'live' },
  ]
  assert.deepEqual(observedStats(points, 2000, 17000), { samples: 3, mean: 30, peak: 40 })
  assert.deepEqual(observedStats(points, 6000, 16000), { samples: 0, mean: null, peak: null })
  const segmented = trendSegments(points, 8000, true)
  assert.deepEqual(segmented.groups.map(group => group.map(p => p.value)), [[200, 0, 40], [20], [30], [800]])
  assert.deepEqual(segmented.partial.map(p => p.value), [500])
  assert.equal(measuredFrame({ts: 0, state:'active'}, 8001), null)
  assert.equal(measuredFrame({ts: 12000, state:'active'}, 10000), null)
  assert.equal(measuredFrame({ts: 10000, state:'warming'}, 10000), null)
  assert.equal(currentHost({gpu_name: 'A'}, [{ts: 0, gpu_name: 'A'}], 15001), null)
  assert.equal(currentHost({gpu_name: 'B'}, [{ts: 0, gpu_name: 'A'}], 100), null)

  const task = (overrides = {}) => ({
    slot_id: 0,
    task_id: 1,
    started_at_ms: 1000,
    updated_at_ms: 1500,
    n_decoded: 10,
    tg: 20,
    tg_3s: null,
    history: [],
    prompt_tokens: null,
    prompt_time_ms: null,
    prompt_tps: null,
    gen_tokens: null,
    gen_time_ms: null,
    gen_tps: null,
    total_tokens: null,
    total_time_ms: null,
    spec_accept_rate: null,
    spec_accepted: null,
    spec_generated: null,
    spec_gen_time_ms: null,
    completed: false,
    ...overrides,
  })

  assert.deepEqual(
    buildLiveThroughput([
      task({ task_id: 1, tg: 30, tg_3s: 42 }),
      task({ task_id: 2, tg: 11, tg_3s: null }),
      task({ task_id: 3, tg: 99, tg_3s: 99, completed: true }),
    ], 200, 3),
    { value: 53, source: 'active-tasks', activeCount: 2 },
  )
  assert.deepEqual(
    buildLiveThroughput([task({ tg: 50, tg_3s: 0 })], 80, 1),
    { value: 0, source: 'active-tasks', activeCount: 1 },
  )
  assert.deepEqual(
    buildLiveThroughput([], 36, 2),
    { value: 36, source: 'llama-metrics', activeCount: 2 },
  )
  assert.deepEqual(
    buildLiveThroughput([], 36, 0),
    { value: 0, source: 'idle', activeCount: 0 },
  )
  assert.deepEqual(
    buildLiveThroughput([], 36, 2, true),
    { value: 0, source: 'idle', activeCount: 0 },
  )
  assert.deepEqual(
    aggregateLiveThroughput([
      { value: 42, source: 'active-tasks', activeCount: 1 },
      { value: 18, source: 'llama-metrics', activeCount: 2 },
      { value: 0, source: 'idle', activeCount: 0 },
    ]),
    { value: 60, source: 'mixed', activeCount: 3 },
  )

  assert.deepEqual(
    appendThroughputPoint(
      [{ ts: 80, value: 1 }, { ts: 95, value: 2 }, { ts: 100, value: 3 }],
      { ts: 100, value: 4 },
      10,
      3,
    ),
    [{ ts: 95, value: 2 }, { ts: 100, value: 4 }],
  )
  assert.deepEqual(
    buildTelemetryThroughputPoints([
      { ts: 1, tokens_per_sec: 72.6, requests_processing: 0 },
      { ts: 2, tokens_per_sec: 45, requests_processing: 1 },
      { ts: 3, tokens_per_sec: 30, requests_processing: null },
      { ts: 4, tokens_per_sec: null, requests_processing: 1 },
    ]),
    [
      { ts: 1, value: 0 },
      { ts: 2, value: 45 },
      { ts: 3, value: 30 },
      { ts: 4, value: 0 },
    ],
  )
  assert.deepEqual(
    mergeThroughputPoints(
      [{ ts: 1, value: 1 }, { ts: 2, value: 2 }],
      [{ ts: 2, value: 20 }, { ts: 3, value: 3 }],
    ),
    [{ ts: 1, value: 1 }, { ts: 2, value: 20 }, { ts: 3, value: 3 }],
  )
  assert.deepEqual(
    mergeThroughputPoints(
      [{ ts: 1, value: 70 }, { ts: 4, value: 72 }],
      [{ ts: 2, value: 0 }, { ts: 5, value: 0 }],
    ),
    [{ ts: 1, value: 70 }, { ts: 2, value: 0 }, { ts: 5, value: 0 }],
  )
  assert.deepEqual(
    mergeThroughputPoints(
      Array.from({ length: 10 }, (_, index) => ({ ts: index, value: index })),
      [],
      0,
      3,
    ),
    [{ ts: 0, value: 0 }, { ts: 5, value: 5 }, { ts: 9, value: 9 }],
  )

  const axis = buildChartAxis([0, 73])
  assert.equal(axis.min, 0)
  assert.equal(axis.max, 80)
  assert.equal(axis.step, 20)
  assert.deepEqual(axis.ticks, [0, 20, 40, 60, 80])

  const frame = (overrides = {}) => ({
    instanceId: 'a',
    sessionId: 'session-a',
    sessionStartedAt: 1000,
    ts: 1000,
    workload: 'inference',
    state: 'active',
    throughput: 50,
    throughputUnit: 'tok/s',
    outputTokensPerSecond: 50,
    inputTokensPerSecond: 0,
    itemsPerSecond: null,
    activeRequests: 1,
    queuedRequests: 0,
    slotCapacity: 4,
    busySlots: 1,
    averageLatencyMs: null,
    successRate: null,
    source: 'task',
    dataAgeMs: 0,
    system: null,
    ...overrides,
  })

  const instanceFrames = [frame({ ts: 1000, throughput: 40 }), frame({ ts: 2000, throughput: 50 })]
  assert.deepEqual(monitoringFramePoints(instanceFrames, 'inference'), [
    { ts: 1000, value: 40 },
    { ts: 2000, value: 50 },
  ])
  assert.deepEqual(
    buildFleetThroughputSeries(
      { a: instanceFrames },
      { a: instanceFrames[1] },
      ['a'],
    ).points,
    monitoringFramePoints(instanceFrames, 'inference'),
    'one-instance wallboard and performance view must share the exact same points',
  )

  const incompleteFleet = buildFleetThroughputSeries(
    { a: instanceFrames },
    { a: instanceFrames[1] },
    ['a', 'missing'],
  )
  assert.deepEqual(incompleteFleet.points, [], 'fleet history must omit buckets missing an expected instance')
  assert.equal(incompleteFleet.current, null, 'fleet current value must be unavailable when an expected instance is missing')

  const completeFleet = buildFleetThroughputSeries(
    {
      a: [frame({ instanceId: 'a', ts: 5000, throughput: 10 }), frame({ instanceId: 'a', ts: 6000, throughput: 12 })],
      b: [frame({ instanceId: 'b', ts: 5500, throughput: 20 })],
    },
    {
      a: frame({ instanceId: 'a', ts: 6000, throughput: 12 }),
      b: frame({ instanceId: 'b', ts: 5500, throughput: 20 }),
    },
    ['a', 'b'],
  )
  assert.deepEqual(completeFleet.points, [{ ts: 6000, value: 32 }], 'a fleet bucket must count each instance once')

  const vectorFrame = frame({
    instanceId: 'v',
    sessionId: 'session-v',
    workload: 'embedding',
    throughput: 300,
    throughputUnit: 'input tok/s',
    outputTokensPerSecond: null,
    inputTokensPerSecond: 300,
    itemsPerSecond: 2,
    source: 'llama',
  })
  const mixed = buildFleetThroughputSeries(
    { a: [instanceFrames[1]], v: [vectorFrame] },
    { a: instanceFrames[1], v: vectorFrame },
    ['a', 'v'],
  )
  assert.equal(mixed.mode, 'mixed')
  assert.equal(mixed.unit, 'tok/s')
  assert.equal(mixed.current, 50, 'input token throughput must not be added to generation throughput')
  assert.equal(mixed.vectorItemsPerSecond, 2)

  const taskFrame = (ts) => frame({ ts, inference: { tasks: [{ taskId: 42 }] } })
  const compacted = appendMonitoringFrame([taskFrame(1000)], taskFrame(2000))
  assert.equal(compacted[0].inference.tasks.length, 0, 'history must not duplicate active task payloads')
  assert.equal(compacted[1].inference.tasks.length, 1, 'current task details must survive hydration')
  const delayed = appendMonitoringFrame(compacted, taskFrame(1500))
  assert.deepEqual(delayed.map(point => point.inference.tasks.length), [0, 0, 1], 'an out-of-order frame must not clear current task details')

  assert.deepEqual(
    appendMonitoringFrame(instanceFrames, frame({ ts: 2000, throughput: 55 })),
    [instanceFrames[0], frame({ ts: 2000, throughput: 55 })],
    'same-bucket updates must replace instead of adding duplicate points',
  )
  assert.deepEqual(
    appendMonitoringFrame(instanceFrames, frame({ sessionId: 'session-b', sessionStartedAt: 3000, ts: 3000 })),
    [frame({ sessionId: 'session-b', sessionStartedAt: 3000, ts: 3000 })],
    'a newer run must clear the previous in-memory session timeline',
  )
  assert.deepEqual(
    mergeMonitoringFrames(
      [frame({ ts: 3000 })],
      [frame({ ts: 1000 }), frame({ ts: 2000 })],
    ).map(point => point.ts),
    [1000, 2000, 3000],
    'hydration must merge and order frames in one batch',
  )
  assert.equal(
    mergeMonitoringFrames(
      [frame({ sessionId: 'session-a', sessionStartedAt: 1000, ts: 3000 })],
      [frame({ sessionId: 'session-b', sessionStartedAt: 3000, ts: 3000 })],
    )[0].sessionId,
    'session-b',
    'a new session in the same one-second bucket must win hydration races',
  )
  assert.deepEqual(
    appendMonitoringFrame(
      [frame({ sessionId: 'session-b', sessionStartedAt: 3000, ts: 4000 })],
      frame({ sessionId: 'session-a', sessionStartedAt: 1000, ts: 5000 }),
    ).map(point => point.sessionId),
    ['session-b'],
    'a delayed frame from an older session must not replace the current session',
  )
  assert.deepEqual(
    appendMonitoringFrame(
      [frame({ sessionId: null, sessionStartedAt: 1000, ts: 2000 })],
      frame({ sessionId: null, sessionStartedAt: 3000, ts: 3000 }),
    ).map(point => point.sessionStartedAt),
    [3000],
    'session start time must separate runs when an older backend omitted session IDs',
  )

  assert.deepEqual(buildRequestPressure(1, 0, 4), {
    active: 1,
    queued: 0,
    capacity: 4,
    percent: 25,
    level: 'normal',
  })
  assert.equal(buildRequestPressure(1, 0).percent, null)
  assert.equal(buildRequestPressure(1, 0).level, 'unknown')
  assert.equal(buildRequestPressure(1, 1, 4).level, 'high')
  assert.equal(
    formatRequestPressureDetail(
      buildRequestPressure(0, 0, 1),
      { processing: '处理中', capacity: '总容量', queued: '排队' },
    ),
    '处理中 0 · 总容量 1 · 排队 0',
    'capacity must not be visually confused with the queued request count',
  )
  assert.equal(
    formatRequestPressureDetail(
      buildRequestPressure(2, 1),
      { processing: 'Processing', capacity: 'Capacity', queued: 'Queued' },
    ),
    'Processing 2 · Queued 1',
  )

  const globalSignals = buildResourceSignals({
    system: {
      cpu_percent: 8,
      memory_mb: 14 * 1024,
      uptime_secs: 0,
      gpu_percent: 12,
      vram_used_mb: 24 * 1024,
      vram_total_mb: 32 * 1024,
      system_cpu_percent: 9,
      system_memory_used_mb: 14 * 1024,
      system_memory_total_mb: 32 * 1024,
      gpu_vendor: 'AMD',
      gpu_name: 'AMD Radeon(TM) 8060S Graphics',
    },
    history: [
      {
        ts: 1,
        cpu_percent: 7,
        memory_mb: 13 * 1024,
        uptime_secs: 0,
        gpu_percent: 10,
        vram_used_mb: 20 * 1024,
        vram_total_mb: 32 * 1024,
        system_cpu_percent: 8,
        system_memory_used_mb: 13 * 1024,
        system_memory_total_mb: 32 * 1024,
        gpu_vendor: 'AMD',
        gpu_name: 'AMD Radeon(TM) 8060S Graphics',
      },
    ],
    labels: {
      system: '系统',
      memory: '内存',
      vram: '显存',
      gpuUnavailable: '未检测到 GPU',
    },
  })
  assert.equal(globalSignals[0].value, 9)
  assert.equal(globalSignals[0].detail, '系统 9%')
  assert.deepEqual(globalSignals[0].sparkline, [8])
  assert.equal(globalSignals[1].value, 12)
  assert.equal(
    globalSignals[1].detail,
    'AMD Radeon(TM) 8060S Graphics',
    'global resources must display the live GPU model name',
  )
  assert.equal(globalSignals[2].value, 43.75)
  assert.equal(globalSignals[3].value, 75)

  const unavailableGpu = buildResourceSignals({
    system: {
      cpu_percent: 0,
      memory_mb: 1024,
      uptime_secs: 0,
      gpu_percent: null,
      vram_used_mb: null,
      vram_total_mb: null,
      system_cpu_percent: 0,
      system_memory_used_mb: 1024,
      system_memory_total_mb: 2048,
      gpu_vendor: null,
      gpu_name: null,
    },
    history: [],
    labels: {
      system: 'System',
      memory: 'Memory',
      vram: 'VRAM',
      gpuUnavailable: 'GPU unavailable',
    },
  })[1]
  assert.equal(unavailableGpu.value, null, 'missing GPU telemetry must not be rendered as zero utilization')
  assert.equal(unavailableGpu.detail, 'GPU unavailable')

  const boundedFleet = buildFleetThroughputSeries(
    { a: [frame({ ts: 1000, throughput: 99 }), frame({ ts: 5000, throughput: 10 })] },
    { a: frame({ ts: 5000, throughput: 10 }) },
    ['a'],
    4000,
  )
  assert.deepEqual(boundedFleet.points.map(point => point.ts), [5000])

  assert.deepEqual(
    buildServiceStatus({
      instances: [],
      downloads: [],
      logs: [{ id: 'old', instanceId: 'a', timestamp: 1000, text: 'fatal error' }],
      now: 10 * 60 * 1000,
    }),
    { status: 'healthy', alertCount: 0 },
    'old log history must not keep the current service state critical forever',
  )
  assert.equal(
    buildServiceStatus({
      instances: [{ id: 'a', status: 'running', healthCheck: 'fail' }],
      downloads: [],
      logs: [],
    }).status,
    'critical',
    'a running process with a failed health check must not appear healthy',
  )
  assert.equal(
    buildServiceStatus({ instances: [], downloads: [], logs: [], droppedWrites: 1 }).status,
    'critical',
    'lost telemetry writes must degrade the service status',
  )
  assert.equal(
    buildServiceStatus({
      instances: [],
      downloads: [],
      logs: [{ id: 'ok', instanceId: 'a', timestamp: Date.now(), text: 'no errors', level: 'info' }],
    }).status,
    'healthy',
    'structured info logs containing error-like words must not trigger an alert',
  )
`

const bundled = esbuild.buildSync({
  bundle: true,
  format: 'cjs',
  platform: 'node',
  packages: 'external',
  write: false,
  stdin: {
    contents: entry,
    resolveDir: process.cwd(),
    sourcefile: 'live-throughput.test.ts',
    loader: 'ts',
  },
})

const testModule = new Module(path.join(process.cwd(), 'live-throughput.test.cjs'))
testModule.filename = path.join(process.cwd(), 'live-throughput.test.cjs')
testModule.paths = Module._nodeModulePaths(process.cwd())
testModule._compile(bundled.outputFiles[0].text, testModule.filename)

const root = path.join(__dirname, '..')
const rustSource = fs.readFileSync(path.join(root, 'src-tauri', 'src', 'commands', 'server.rs'), 'utf8')
const performanceSource = fs.readFileSync(path.join(root, 'src', 'components', 'PerformancePage', 'PerformancePage.tsx'), 'utf8')
const bigScreenSource = fs.readFileSync(path.join(root, 'src', 'components', 'BigScreenPage.tsx'), 'utf8')
const dashboardSource = fs.readFileSync(path.join(root, 'src', 'components', 'Dashboard', 'Dashboard.tsx'), 'utf8')
const primitiveSource = fs.readFileSync(path.join(root, 'src', 'components', 'monitoring', 'MonitoringPrimitives.tsx'), 'utf8')
const monitoringSource = fs.readFileSync(path.join(root, 'src-tauri', 'src', 'commands', 'monitoring.rs'), 'utf8')
const runtimeEventsSource = fs.readFileSync(path.join(root, 'src', 'store', 'runtimeEvents.ts'), 'utf8')
const coreSliceSource = fs.readFileSync(path.join(root, 'src', 'store', 'coreSlice.ts'), 'utf8')

assert.match(rustSource, /tg_3s: Option<f64>/, 'task events must expose llama-server rolling throughput')
assert.match(rustSource, /re_tg_3s/, 'the log parser must parse rolling throughput')
for (const source of [performanceSource, bigScreenSource]) {
  assert.match(source, /monitoringFramesByInstance/, 'monitoring views must consume the global authoritative timeline')
  assert.match(source, /monitoringCurrentByInstance/, 'monitoring views must consume the same current frame')
  assert.doesNotMatch(source, /listen<MetricsEvent>/, 'views must not register page-local metrics listeners')
  assert.doesNotMatch(source, /listen<PerfUpdateEvent>/, 'views must not register page-local task listeners')
}
assert.match(performanceSource, /inferenceTrend/, 'performance view must project phase-specific rates from selected-instance frames')
assert.match(performanceSource, /DualThroughputTrends/, 'performance view must render separate Prefill and Decode axes')
assert.match(performanceSource, /sysSnapshot = currentHost\(sysMetrics, systemMetricsHistory, [^)]+\)[\s\S]*system: sysSnapshot,[\s\S]*history: systemMetricsHistory/, 'performance resources must use the global realtime sampler')
assert.doesNotMatch(performanceSource, /system: currentFrame\?\.system/, 'performance resource cards must not follow the selected session')
assert.match(performanceSource, /const detailReady = Boolean\(selectedSessionId\) && detailSessionId === selectedSessionId/, 'telemetry detail state must be bound to the selected session before rendering')
assert.match(performanceSource, /sample\.session_id === selectedSession\.id/, 'historical fallback samples must belong to the selected session')
assert.match(bigScreenSource, /buildFleetThroughputSeries/, 'wallboard must use workload-aware fleet aggregation')
assert.match(bigScreenSource, /fleetInferenceTrend/, 'wallboard must aggregate phase-specific rates with fleet coverage')
assert.match(bigScreenSource, /sysSnapshot = currentHost\(sysMetrics, systemMetricsHistory, [^)]+\)[\s\S]*system: sysSnapshot,[\s\S]*history: systemMetricsHistory/, 'wallboard resources must use the same global realtime sampler')
assert.doesNotMatch(bigScreenSource, /latest: latestSample/, 'wallboard resource trends must not mix unrelated session samples')
assert.match(bigScreenSource, /const pressureFrames = inferenceFrames\.length > 0 \? inferenceFrames : currentFrames/, 'mixed workload pressure must use one consistent numerator and capacity population')
assert.match(dashboardSource, /label: labels\.vram/, 'dashboard must expose VRAM as its own global resource')
assert.match(dashboardSource, /className="dashboard-meters".*resourceMeters\.map/, 'dashboard resource meters must share the resource grid')
const dashboardStyles = fs.readFileSync(path.join(root, 'src', 'components', 'Dashboard', 'dashboard.css'), 'utf8')
assert.match(dashboardStyles, /\.dashboard-telemetry\s*\{[^}]*grid-template-columns:\s*minmax\(0,1fr\)\s+clamp\(/, 'the fleet trend must leave a dedicated column for host resources')
assert.match(dashboardStyles, /\.dashboard-meters\s*\{[^}]*flex-direction:\s*column/, 'desktop resource meters share the width of the host panel')
assert.match(runtimeEventsSource, /registerListener<MonitoringFrame>\(store, 'monitoring-frame'/, 'monitoring frames must be registered once at application scope')
assert.match(runtimeEventsSource, /get_monitoring_series/, 'the global store must hydrate the backend timeline')
assert.match(runtimeEventsSource, /hidden' \? 10_000 : 2_000/, 'visible global resource polling must stay realtime')
assert.match(coreSliceSource, /systemMetricsHistory/, 'global resource history must be retained independently of telemetry sessions')
assert.match(monitoringSource, /FRAME_INTERVAL_MS: i64 = 1_000/, 'backend monitoring must use one-second canonical buckets')
assert.match(monitoringSource, /TASK_FRESHNESS_MS: i64 = 5_000/, 'task throughput must survive the detached runtime bridge cadence')
assert.match(monitoringSource, /items_per_second/, 'backend frames must expose vector item throughput')
assert.match(monitoringSource, /input_tokens_per_second/, 'backend frames must expose vector input throughput')
assert.match(primitiveSource, /buildChartAxis/, 'trend charts must render a numeric axis')
assert.match(primitiveSource, /unit\?: string/, 'trend charts must expose their measurement unit')
assert.match(primitiveSource, /point\.ts - domainStart/, 'trend charts must position points by real timestamps')
assert.match(performanceSource, /grid gap-3 sm:grid-cols-2/, 'resource cards must retain enough width for complete details')
assert.match(primitiveSource, /min-h-8 break-words text-xs/, 'resource details must wrap instead of truncating')
assert.match(bigScreenSource, /minmax\(160px,0\.8fr\)/, 'wallboard resource rows must reserve space for GPU model names')

console.log('live throughput view-model tests passed')
