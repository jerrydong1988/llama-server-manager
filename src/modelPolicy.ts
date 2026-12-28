import { defaultInstanceConfig } from './store/defaults'
import type { InstanceConfig, ModelInfo } from './store/types'

export type ModelWorkload = 'inference' | 'embedding' | 'reranker'

export interface VectorCleanupChange {
  key: keyof InstanceConfig
  group: 'speculative' | 'generation' | 'chat' | 'multimodal' | 'custom' | 'runtime'
  before: unknown
  after: unknown
}

export interface NormalizeInstanceConfigOptions {
  context?: 'create' | 'update'
}

type VectorCleanupGroup = VectorCleanupChange['group']

const EMBEDDING_HINTS = [
  'embed', 'embedding', 'bge', 'gte', 'e5', 'text-embedding',
  'sentence-bert', 'sentence-t5', 'instructor', 'bert', 'nomic', 'jina',
]

const RERANKER_HINTS = ['rerank', 'reranker', 'cross-encoder']

export const VECTOR_ALLOWED_FIELDS = new Set<keyof InstanceConfig>([
  'launch_mode', 'manual_command', 'explicit_overrides',
  'id', 'name', 'engine_id', 'model_path', 'alias', 'auto_start',
  'ctx_size', 'ctx_size_auto', 'gpu_layers_auto', 'gpu_layers', 'threads',
  'threads_batch', 'threads_http', 'batch_size', 'ubatch_size', 'parallel',
  'cont_batching', 'warmup',
  'rope_scaling', 'rope_scale', 'rope_freq_base', 'rope_freq_scale',
  'yarn_ext_factor', 'yarn_attn_factor', 'yarn_beta_slow', 'yarn_beta_fast',
  'yarn_orig_ctx', 'flash_attn', 'moe_cpu_layers', 'cpu_moe', 'load_mode', 'lazy_mode',
  'moe_cache_mib',
  'no_repack', 'numa', 'numa_mode', 'perf', 'check_tensors',
  'fit', 'fit_mode', 'fit_target', 'fit_ctx', 'cache_type_k', 'cache_type_v',
  'kv_unified', 'kv_unified_mode', 'cache_idle_slots', 'no_kv_offload', 'device', 'split_mode',
  'tensor_split', 'main_gpu', 'override_kv',
  'host', 'port', 'api_key', 'api_key_file', 'ssl_key_file', 'ssl_cert_file',
  'path_prefix', 'api_prefix', 'cors_origins', 'cors_methods', 'cors_headers',
  'cors_credentials', 'no_ui', 'offline', 'metrics', 'props',
  'slots_enabled', 'timeout', 'sleep_idle', 'verbose', 'rpc_servers',
  'sse_ping_interval', 'reuse_port',
  'embedding', 'pooling', 'embd_normalize', 'reranking', 'custom_args',
])

export const VECTOR_INCOMPATIBLE_FIELDS = Object.keys(defaultInstanceConfig())
  .filter((key): key is keyof InstanceConfig => !VECTOR_ALLOWED_FIELDS.has(key as keyof InstanceConfig))

export const VECTOR_CLASSIFIED_FIELDS = new Set<keyof InstanceConfig>([
  ...VECTOR_ALLOWED_FIELDS,
  ...VECTOR_INCOMPATIBLE_FIELDS,
])

const MODEL_WORKLOAD_FIELDS = new Set<keyof InstanceConfig>([
  'embedding',
  'pooling',
  'reranking',
])

const SPECULATIVE_FIELDS = new Set<keyof InstanceConfig>([
  'cache_type_draft_k', 'cache_type_draft_v', 'draft_model_path',
  'draft_gpu_layers', 'draft_tokens', 'spec_draft_n_min', 'spec_type',
  'spec_draft_p_min', 'spec_draft_p_split', 'spec_draft_device',
  'lookup_cache_static', 'lookup_cache_dynamic', 'lookup_cache_managed', 'spec_default',
  'spec_draft_backend_sampling', 'spec_draft_threads', 'spec_draft_threads_batch',
  'spec_draft_n_ubatch', 'spec_draft_sampling',
])

const CHAT_FIELDS = new Set<keyof InstanceConfig>([
  'lora_path', 'lora_init_without_apply', 'lora_scaled', 'chat_template',
  'chat_template_file', 'skip_chat_parsing', 'reasoning_format',
  'reasoning_effort', 'reasoning', 'reasoning_preserve', 'jinja', 'reasoning_budget',
  'reasoning_budget_message', 'grammar_file', 'grammar', 'prefill_assistant',
])

const MULTIMODAL_FIELDS = new Set<keyof InstanceConfig>([
  'mmproj_path', 'mmproj_url', 'mmproj_auto', 'mmproj_mode', 'no_mmproj',
  'no_mmproj_offload', 'image_min_tokens', 'image_max_tokens',
  'mtmd_batch_max_tokens', 'tags', 'media_path',
])

const GENERATION_FIELDS = new Set<keyof InstanceConfig>([
  'n_predict', 'ignore_eos', 'json_schema', 'json_schema_file', 'temp',
  'top_k', 'top_p', 'repeat_penalty', 'seed', 'min_p', 'presence_penalty',
  'frequency_penalty', 'repeat_last_n', 'reverse_prompt', 'special',
  'spm_infill', 'backend_sampling', 'mirostat', 'mirostat_lr', 'mirostat_ent',
  'xtc_probability', 'xtc_threshold', 'dynatemp_range', 'dynatemp_exp',
  'typical_p', 'dry_multiplier', 'dry_base', 'dry_allowed_length',
  'dry_penalty_last_n', 'dry_sequence_breaker', 'adaptive_target',
  'adaptive_decay', 'top_n_sigma', 'logit_bias', 'samplers', 'sampler_seq',
])

function hasHint(value: string, hints: string[]): boolean {
  const normalized = value.toLowerCase()
  return hints.some(hint => normalized.includes(hint))
}

function modelBasename(value: string | undefined): string {
  return value?.split(/[\\/]/).pop() ?? ''
}

function safeModelStem(value: string | undefined): string {
  return modelBasename(value).trim().replace(/\.gguf$/i, '')
}

export function derivePublicModelId(
  config: Pick<InstanceConfig, 'alias' | 'name' | 'model_path'>,
): string {
  const alias = config.alias.trim()
  if (alias) return alias

  const name = config.name.trim()
  if (name) return /[\\/]/.test(name) ? (safeModelStem(name) || 'model') : name

  return safeModelStem(config.model_path) || 'model'
}

export function ensureManagedPublicModelAlias(config: InstanceConfig): InstanceConfig {
  if (config.launch_mode.toLowerCase() === 'manual') return config
  if (!config.alias.trim() && !config.name.trim() && !safeModelStem(config.model_path)) return config

  const alias = derivePublicModelId(config)
  const overrides = Array.isArray(config.explicit_overrides)
    && !config.explicit_overrides.includes('alias')
    ? [...config.explicit_overrides, 'alias']
    : config.explicit_overrides
  if (config.alias === alias && overrides === config.explicit_overrides) return config
  return { ...config, alias, explicit_overrides: overrides }
}

export function detectModelWorkload(
  model?: ModelInfo | null,
  modelPath = '',
  config?: Pick<InstanceConfig, 'embedding' | 'reranking'>,
): ModelWorkload {
  const capabilities = model?.capabilities
  if (capabilities?.is_reranker_model) return 'reranker'
  if (capabilities?.is_embedding_model) return 'embedding'

  const fallback = [
    model?.architecture ?? '',
    modelBasename(model?.name),
    modelBasename(modelPath),
    modelBasename(model?.path),
  ].join(' ')
  if (hasHint(fallback, RERANKER_HINTS)) return 'reranker'
  if (hasHint(fallback, EMBEDDING_HINTS)) return 'embedding'

  if (config?.reranking) return 'reranker'
  if (config?.embedding) return 'embedding'
  return 'inference'
}

export function isModelWorkloadLocked(
  model?: ModelInfo | null,
  modelPath = '',
): boolean {
  return detectModelWorkload(model, modelPath) !== 'inference'
}

export function getResettableFields(
  fields: Array<keyof InstanceConfig>,
  vectorMode: boolean,
  modelWorkloadLocked: boolean,
): Array<keyof InstanceConfig> {
  return fields.filter(key =>
    (!vectorMode || VECTOR_ALLOWED_FIELDS.has(key)) &&
    (!modelWorkloadLocked || !MODEL_WORKLOAD_FIELDS.has(key)),
  )
}

function cleanupGroup(key: keyof InstanceConfig): VectorCleanupGroup {
  if (SPECULATIVE_FIELDS.has(key)) return 'speculative'
  if (GENERATION_FIELDS.has(key)) return 'generation'
  if (CHAT_FIELDS.has(key)) return 'chat'
  if (MULTIMODAL_FIELDS.has(key)) return 'multimodal'
  if (key === 'custom_args') return 'custom'
  return 'runtime'
}

function sameValue(left: unknown, right: unknown): boolean {
  if (Array.isArray(left) && Array.isArray(right)) {
    return left.length === right.length && left.every((value, index) => value === right[index])
  }
  if (left && right && typeof left === 'object' && typeof right === 'object') {
    const leftRecord = left as Record<string, unknown>
    const rightRecord = right as Record<string, unknown>
    const keys = new Set([...Object.keys(leftRecord), ...Object.keys(rightRecord)])
    return [...keys].every(key => sameValue(leftRecord[key], rightRecord[key]))
  }
  return Object.is(left, right)
}

function diffVectorCleanup(before: InstanceConfig, after: InstanceConfig): VectorCleanupChange[] {
  return (Object.keys(after) as Array<keyof InstanceConfig>)
    .filter(key => key !== 'explicit_overrides')
    .filter(key => !sameValue(before[key], after[key]))
    .map(key => ({ key, group: cleanupGroup(key), before: before[key], after: after[key] }))
}

export function normalizeInstanceConfig(
  config: InstanceConfig,
  model?: ModelInfo | null,
  options: NormalizeInstanceConfigOptions = {},
) {
  if (config.engine_kind === 'qwenox') {
    return { config: { ...config }, workload: 'inference' as const, vectorMode: false, changes: [] as VectorCleanupChange[] }
  }
  if (config.engine_kind === 'fastflowlm') {
    const role = config.fastflowlm?.primary_role
    const workload: 'embedding' | 'reranker' | 'inference' = role === 'embedding' ? 'embedding' : role === 'rerank' ? 'reranker' : 'inference'
    return { config: { ...config, embedding: workload !== 'inference', reranking: workload === 'reranker' }, workload, vectorMode: workload !== 'inference', changes: [] as VectorCleanupChange[] }
  }
  if (config.engine_kind === 'gufo') {
    const workload = config.reranking ? 'reranker' as const : config.embedding ? 'embedding' as const : 'inference' as const
    return { config: { ...config }, workload, vectorMode: workload !== 'inference', changes: [] as VectorCleanupChange[] }
  }
  const publicConfig = ensureManagedPublicModelAlias(config)
  const workload = detectModelWorkload(model, publicConfig.model_path, publicConfig)
  if (workload === 'inference') {
    const next: InstanceConfig = { ...publicConfig }
    return {
      config: next,
      workload,
      vectorMode: false,
      changes: options.context === 'create' ? [] : diffVectorCleanup(config, next),
    }
  }

  const defaults = defaultInstanceConfig()
  const next: InstanceConfig = { ...publicConfig, embedding: true }
  for (const key of VECTOR_INCOMPATIBLE_FIELDS) next[key] = defaults[key] as never
  if (Array.isArray(publicConfig.explicit_overrides)) {
    next.explicit_overrides = publicConfig.explicit_overrides.filter(key => VECTOR_ALLOWED_FIELDS.has(key as keyof InstanceConfig))
  }

  if (workload === 'reranker') {
    next.reranking = true
    next.pooling = 'rank'
  } else {
    next.reranking = false
    if (next.pooling === 'rank') next.pooling = defaults.pooling
  }

  if (next.batch_size > next.ubatch_size) {
    next.batch_size = next.ubatch_size
    if (Array.isArray(next.explicit_overrides) && !next.explicit_overrides.includes('batch_size')) {
      next.explicit_overrides = [...next.explicit_overrides, 'batch_size']
    }
  }

  return {
    config: next,
    workload,
    vectorMode: true,
    changes: options.context === 'create' ? [] : diffVectorCleanup(config, next),
  }
}

export function normalizeConfigForSelectedModel(
  config: InstanceConfig,
  model?: ModelInfo | null,
  options: NormalizeInstanceConfigOptions = {},
) {
  const defaults = defaultInstanceConfig()
  const candidate: InstanceConfig = {
    ...config,
    explicit_overrides: Array.isArray(config.explicit_overrides)
      ? config.explicit_overrides.filter(key => !['embedding', 'pooling', 'reranking'].includes(key))
      : config.explicit_overrides,
    embedding: defaults.embedding,
    pooling: defaults.pooling,
    reranking: defaults.reranking,
  }
  const normalized = normalizeInstanceConfig(candidate, model, options)

  return {
    ...normalized,
    changes: options.context === 'create' ? [] : diffVectorCleanup(config, normalized.config),
  }
}
