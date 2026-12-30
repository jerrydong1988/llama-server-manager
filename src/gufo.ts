import { detectModelWorkload } from './modelPolicy'
import { pathsEqual } from './utils/path'
import { defaultInstanceConfig } from './store/defaults'
import type { EngineInfo, InstanceConfig, ModelInfo } from './store/types'

export const QWEN4_NATIVE_CONTEXT = 1_048_576
export const GUFO_INITIAL_CONTEXT = 32_768

const families = [
  [/nemo[-_]?chonk[-_]nano/i, 'nemochonk_nano'],
  [/qwen4[-_]35b/i, 'qwen4_35b_a3b'], [/inkling[-_]2/i, 'inkling2'],
  [/deepseek[-_]v4\.1/i, 'deepseek41'], [/qwen3\.8[-_]27b/i, 'qwen38_27b'],
] as const

export function gufoFamilyForModel(modelPath: string) {
  return families.find(([pattern]) => pattern.test(modelPath))?.[1] ?? 'qwen38_flash_next'
}

export function incompatibleGufoTextModel(path: string, models: ModelInfo[]) {
  if (!path) return false
  return detectModelWorkload(models.find(model => pathsEqual(model.path, path)), path) !== 'inference'
}

export function nativeHipPreferred(engine: EngineInfo): boolean {
  const flags = engine.capabilities?.supportedFlags ?? []
  return /^(hip|rocm)$/i.test(engine.backend) && (
    (flags.includes('--two-lane-prefill') && flags.includes('--kv-region-pool')) ||
    /rdna[-_ ]?boosts|rocmfpx/i.test(engine.id + ' ' + engine.exe)
  )
}

/** Engine changes never reinterpret one engine's tuning as another engine's flags. */
export function configForEngine(config: InstanceConfig, engine: EngineInfo): InstanceConfig {
  const kind = engine.kind ?? 'llama_cpp'
  if ((config.engine_kind ?? 'llama_cpp') === kind) return { ...config, engine_id: engine.id, hip_no_pinned: /^(hip|rocm)$/i.test(engine.backend) && config.hip_no_pinned && config.engine_id === engine.id }
  const next = { ...defaultInstanceConfig(), id: config.id, name: config.name,
    model_path: config.model_path, mmproj_path: config.mmproj_path, alias: config.alias,
    port: config.port, api_key: config.api_key, engine_id: engine.id, engine_kind: kind }
  if (kind === 'qwenox') {
    return { ...next, host: '127.0.0.1', parallel: 1, ctx_size: 32768, ctx_size_auto: false,
      qwenox: { ...next.qwenox, family: /flash/i.test(config.model_path) ? 'flash' : '35b' } }
  }
  if (kind === 'fastflowlm') {
    return { ...next, model_path: '', mmproj_path: '', host: '127.0.0.1', api_key: '', ctx_size: 0, parallel: 1 }
  }
  if (kind === 'gufo') {
    next.ctx_size = GUFO_INITIAL_CONTEXT
    next.parallel = 1
    next.temp = 1
    next.top_k = 20
    next.min_p = 0
    next.gufo.inherit_sampling = true
    next.gufo.preserve_thinking_auto = true
    next.gufo.think = 'auto'
    next.gufo.model_family = gufoFamilyForModel(config.model_path)
  }
  return next
}
