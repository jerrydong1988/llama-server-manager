import { defaultInstanceConfig } from './store/defaults'
import type { EngineInfo, InstanceConfig } from './store/types'

/** Engine changes never reinterpret one engine's tuning as another engine's flags. */
export function configForEngine(config: InstanceConfig, engine: EngineInfo): InstanceConfig {
  const kind = engine.kind ?? 'llama_cpp'
  if ((config.engine_kind ?? 'llama_cpp') === kind) return { ...config, engine_id: engine.id, hip_no_pinned: /^(hip|rocm)$/i.test(engine.backend) && config.hip_no_pinned }
  const next = { ...defaultInstanceConfig(), id: config.id, name: config.name,
    model_path: config.model_path, mmproj_path: config.mmproj_path, alias: config.alias,
    port: config.port, api_key: config.api_key, engine_id: engine.id, engine_kind: kind }
  if (kind === 'gufo') {
    next.ctx_size = 32768
    next.parallel = 1
    next.temp = 1
    next.top_k = 20
    next.min_p = 0
    next.gufo.inherit_sampling = true
    next.gufo.preserve_thinking_auto = true
    next.gufo.think = 'auto'
    const families = [
      [/qwen4[-_]35b/i, 'qwen4_35b_a3b'], [/inkling[-_]2/i, 'inkling2'],
      [/deepseek[-_]v4\.1/i, 'deepseek41'], [/qwen3\.8[-_]27b/i, 'qwen38_27b'],
    ] as const
    next.gufo.model_family = families.find(([pattern]) => pattern.test(config.model_path))?.[1] ?? next.gufo.model_family
  }
  return next
}
