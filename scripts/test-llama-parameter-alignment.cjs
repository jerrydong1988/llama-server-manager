const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')

const root = path.join(__dirname, '..')
const read = (...segments) => fs.readFileSync(path.join(root, ...segments), 'utf8')
const baseline = JSON.parse(read('scripts', 'llama-parameter-baseline.json'))
const server = read('src-tauri', 'src', 'commands', 'server.rs')
const rustDefaults = read('src-tauri', 'src', 'models.rs')
const frontendDefaults = read('src', 'store', 'defaults.ts')
const validators = read('src', 'validators.ts')
const shared = read('src', 'components', 'ConfigPage', 'shared.tsx')
const english = read('src', 'i18n', 'en-US.ts')
const configPage = read('src', 'components', 'ConfigPage.tsx')
const compatibilityHook = read('src', 'components', 'ConfigPage', 'useEngineCompatibility.ts')
const upstreamWatcher = read('scripts', 'check-llama-upstream.cjs')
const upstreamWorkflow = read('.github', 'workflows', 'llama-upstream-watch.yml')

assert.match(baseline.upstreamCommit, /^[0-9a-f]{40}$/)
assert.match(baseline.upstreamMasterChecked, /^[0-9a-f]{40}$/)
assert.equal(baseline.source, 'https://github.com/ggml-org/llama.cpp')
assert.equal(baseline.schemaVersion, 2)
assert.ok(baseline.releaseSnapshot.parameterCount >= 100)
assert.equal(baseline.releaseSnapshot.parameters.length, baseline.releaseSnapshot.parameterCount)

const generationStart = server.indexOf('fn append_basic_flags')
const generationEnd = server.indexOf('fn prepare_launch')
assert.ok(generationStart >= 0 && generationEnd > generationStart, 'could not isolate Rust command generation')
const optionalControls = read('src-tauri', 'src', 'engine_options.rs')
const upstreamRegistry = optionalControls.match(/fn upstream_flag\([\s\S]*?\n\}/)
assert.ok(upstreamRegistry, 'missing upstream controls registry')
const commandGeneration = server.slice(generationStart, generationEnd) + '\n' + upstreamRegistry[0]
const emittedFlags = [...new Set(
  [...commandGeneration.matchAll(/["'](-{1,2}[a-zA-Z][a-zA-Z0-9-]*)["']/g)].map(match => match[1]),
)].sort()
const officialAliases = new Set(baseline.releaseSnapshot.parameters.flatMap(parameter => parameter.aliases))
const masterAliases = new Set(baseline.masterSnapshot.parameters.flatMap(parameter => parameter.aliases))
const previewFlags = new Set(baseline.masterPreviewFlags)
// Retired by v0.4.1, but still needed for engines whose probed --help lacks --load-mode.
// This exception applies only inside the capability adapter, never ordinary generation.
const legacyFlags = new Set(['--direct-io', '--mlock', '--mmap', '--no-mmap'])
const adapterStart = commandGeneration.indexOf('fn adapt_load_mode_for_capabilities(')
const adapterEnd = commandGeneration.indexOf('fn adapt_reasoning_effort_for_capabilities(')
assert.ok(adapterStart >= 0 && adapterEnd > adapterStart)
const loadAdapter = commandGeneration.slice(adapterStart, adapterEnd)
const modernGeneration = commandGeneration.slice(0, adapterStart) + commandGeneration.slice(adapterEnd)
for (const flag of legacyFlags) {
  assert.ok(loadAdapter.includes(`"${flag}"`), `unused legacy compatibility exception: ${flag}`)
  assert.ok(!modernGeneration.includes(`"${flag}"`), `legacy flag escaped capability adaptation: ${flag}`)
}
assert.match(loadAdapter, /supported\.contains\(legacy\)/)
assert.match(loadAdapter, /supported\.contains\("--mmap"\) && supported\.contains\("--mlock"\)/)
const guide = read('GUIDE.md')
assert.ok(guide.includes(`${baseline.releaseSnapshot.parameterCount} 个参数条目`), 'Chinese guide parameter count is stale')
assert.ok(guide.includes(`${baseline.releaseSnapshot.parameterCount} parameter entries`), 'English guide parameter count is stale')
for (const group of ['advancedSlotSizing', 'denseFfnPlacement', 'syntheticBenchmarks', 'videoInput', 'routerMemoryBudget', 'moeCacheCpuShare', 'speechGeneration']) {
  const flags = baseline.intentionalCustomArgsOnly[group]
  assert.ok(flags?.length, `missing reviewed custom-only group: ${group}`)
  for (const flag of flags) {
    assert.ok(officialAliases.has(flag), `reviewed custom-only flag is absent from stable: ${flag}`)
  }
}
for (const flag of Object.values(baseline.intentionalManualCommandOnly).flat()) {
  assert.ok(officialAliases.has(flag), `reviewed manual-only flag is absent from stable: ${flag}`)
  assert.ok(guide.includes(flag), `manual-only flag is undocumented: ${flag}`)
}
assert.ok(!officialAliases.has('--defrag-thold') && !officialAliases.has('-dt'), 'removed defrag aliases must not remain in the stable baseline')
assert.match(upstreamWatcher, /intentionalManualCommandOnly: baseline\.intentionalManualCommandOnly/, 'baseline refresh must preserve manual-only review decisions')
assert.ok(emittedFlags.length >= 80, `expected a substantial command registry, found ${emittedFlags.length}`)
for (const flag of emittedFlags) {
  assert.ok(
    officialAliases.has(flag) || previewFlags.has(flag) || legacyFlags.has(flag),
    `Rust command generation emits a flag absent from ${baseline.upstreamRelease} and the reviewed master preview list: ${flag}`,
  )
  assert.ok(validators.includes(`'${flag}'`), `custom-argument conflict registry is missing generated flag ${flag}`)
}
for (const flag of previewFlags) {
  assert.ok(emittedFlags.includes(flag), `reviewed master preview flag is no longer generated: ${flag}`)
  assert.ok(masterAliases.has(flag), `reviewed preview flag is absent from the master snapshot: ${flag}`)
  assert.ok(!officialAliases.has(flag), `preview flag has reached stable and should be removed from masterPreviewFlags: ${flag}`)
}

for (const flag of [...baseline.structuredFlagsAdded, ...baseline.defaultTrueNegativeFlags]) {
  assert.ok(server.includes(`"${flag}"`), `Rust command generation is missing ${flag}`)
  assert.ok(validators.includes(`'${flag}'`), `custom-argument conflict registry is missing ${flag}`)
}

assert.match(rustDefaults, /checkpoint_min_step:\s*8192/)
assert.match(frontendDefaults, /checkpoint_min_step:\s*8192/)
assert.match(server, /"-cram"\.into\(\), config\.cache_ram\.to_string\(\)/)
assert.match(server, /"-cms"\.into\(\), config\.checkpoint_min_step\.to_string\(\)/)
assert.match(server, /"--keep"\.into\(\), config\.keep\.to_string\(\)/)
assert.match(server, /"-ngld"\.into\(\), config\.draft_gpu_layers\.to_string\(\)/)
assert.match(server, /cmd\.push\(if config\.jinja[\s\S]*"--jinja"/)
assert.match(
  upstreamWatcher,
  /const repository = 'ggml-org\/llama\.cpp'/,
  'the upstream watcher must use the canonical llama.cpp repository',
)
assert.match(
  upstreamWatcher,
  /raw\.githubusercontent\.com\/\$\{repository\}\/\$\{encodeURIComponent\(commit\)\}/,
  'upstream README snapshots must be fetched by the resolved immutable commit',
)
assert.match(
  upstreamWatcher,
  /const releaseDrift = hasChanges\(releaseDiff\)/,
  'a stable tag advance must only block when the parameter contract changes',
)
assert.match(
  upstreamWatcher,
  /writeOutput\('release_advanced', releaseAdvanced\)/,
  'tag-only stable advances must remain visible as informational workflow output',
)
assert.match(
  upstreamWorkflow,
  /RELEASE_ADVANCED: \$\{\{ steps\.drift\.outputs\.release_advanced \}\}/,
  'the upstream workflow must consume stable tag advances',
)
assert.match(
  upstreamWorkflow,
  /"\$RELEASE_ADVANCED" == 'true'/,
  'stable tag advances must create a non-blocking maintenance reminder',
)
assert.match(
  upstreamWorkflow,
  /if: steps\.drift\.outputs\.release_drift == 'true' \|\| steps\.drift\.outputs\.error == 'true'/,
  'tag-only stable advances must not fail the compatibility gate',
)
assert.doesNotMatch(shared, /['"]mistral['"]/, 'removed built-in template must not remain selectable')
assert.doesNotMatch(english, /apply_diff/, 'removed upstream built-in tool must not be advertised')
assert.match(read('src-tauri', 'src', 'commands', 'server', 'launch_plan.rs'), /ENGINE_PARAMETER_UNSUPPORTED/, 'server launch must enforce detected engine capabilities')
assert.match(configPage, /useEngineCompatibility/, 'the configuration page must use engine capability negotiation')
assert.match(compatibilityHook, /probeEngineCapabilities/, 'selected configured engines must be capability-probed')
assert.match(configPage, /unsupportedEngineFlags\.length > 0/, 'unsupported active flags must block configuration save')

console.log(`llama.cpp parameter baseline ${baseline.upstreamRelease} alignment tests passed`)
