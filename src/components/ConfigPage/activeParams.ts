import type { InstanceConfig } from '../../store'
import { VECTOR_ALLOWED_FIELDS } from '../../modelPolicy'
import {
  draftContextEnabled,
  draftSamplingEnabled,
  llamaUiEnabled,
  effectiveMmprojMode,
  ngramCacheEnabled,
  projectorEnabled,
  speculativeEnabled,
} from '../../configSemantics'
import { canonicalConfigFields } from './configWorkspace'

type ConfigKey = keyof InstanceConfig
type ParamContext = { config: InstanceConfig; isEmbedding: boolean; specActive: boolean }
type ParamRule = [ConfigKey, (ctx: ParamContext) => boolean]

const approxNeq = (value: number, target: number) => Math.abs(value - target) > 0.001

function filterVectorFields(active: Set<ConfigKey>, isEmbedding: boolean): Set<ConfigKey> {
  if (!isEmbedding) return active
  for (const key of active) {
    if (!VECTOR_ALLOWED_FIELDS.has(key)) active.delete(key)
  }
  return active
}

function getExplicitOverrideParams(config: InstanceConfig, isEmbedding: boolean): Set<ConfigKey> {
  const a = new Set<ConfigKey>(canonicalConfigFields(config.explicit_overrides as ConfigKey[]))
  const remove = (keys: ConfigKey[]) => keys.forEach(key => a.delete(key))

  a.add('model_path')
  a.add('host')
  a.add('port')
  if (config.metrics) a.add('metrics')
  if (config.props) a.add('props')
  a.add('slots_enabled')
  if (config.embedding) a.add('embedding')
  if (config.embedding && config.pooling) a.add('pooling')
  if (config.reranking) a.add('reranking')

  if (!config.ui_agent || !llamaUiEnabled(config)) a.delete('ui_agent')
  const specActive = speculativeEnabled(config, isEmbedding) && a.has('spec_type')
  if (!specActive) {
    remove([
      'draft_model_path', 'draft_gpu_layers', 'draft_tokens', 'spec_draft_n_min',
      'spec_draft_p_min', 'spec_draft_p_split', 'spec_draft_device',
      'lookup_cache_static', 'lookup_cache_dynamic', 'lookup_cache_managed', 'spec_default',
      'spec_draft_backend_sampling', 'spec_draft_threads', 'spec_draft_threads_batch',
      'cache_type_draft_k', 'cache_type_draft_v',
      'spec_draft_n_ubatch', 'spec_draft_sampling',
    ])
  }
  if (!draftContextEnabled(config, isEmbedding)) remove(['spec_draft_n_ubatch', 'spec_draft_sampling'])
  if (!config.spec_draft_sampling || !draftSamplingEnabled(config, isEmbedding)) a.delete('spec_draft_sampling')
  if (!ngramCacheEnabled(config, isEmbedding)) {
    remove(['lookup_cache_static', 'lookup_cache_dynamic', 'lookup_cache_managed'])
  }
  if (effectiveMmprojMode(config) === 'off') {
    remove(['mmproj_path', 'mmproj_url', 'no_mmproj_offload'])
  } else if (!(
    a.has('mmproj_path')
    || a.has('mmproj_url')
    || (a.has('mmproj_mode') && effectiveMmprojMode(config) === 'on')
  )) {
    remove(['no_mmproj_offload'])
  }
  if (config.fit_mode === 'off') remove(['fit_target', 'fit_ctx'])
  if (!(config.mirostat > 0 && a.has('mirostat'))) remove(['mirostat_lr', 'mirostat_ent'])
  if (!(config.xtc_probability > 0 && a.has('xtc_probability'))) remove(['xtc_threshold'])
  if (!(config.dynatemp_range > 0 && a.has('dynatemp_range'))) remove(['dynatemp_exp'])
  if (!(config.dry_multiplier > 0 && a.has('dry_multiplier'))) {
    remove(['dry_base', 'dry_allowed_length', 'dry_penalty_last_n', 'dry_sequence_breaker'])
  }
  if (!(config.adaptive_target >= 0 && a.has('adaptive_target'))) remove(['adaptive_decay'])

  return filterVectorFields(a, isEmbedding)
}

const DEFAULT_ACTIVE_RULES: ParamRule[] = [
  // Always active
  ['model_path', () => true],
  ['host', () => true],
  ['port', () => true],

  // Basic
  ['alias', ({ config }) => Boolean(config.alias)],
  ['lora_path', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.lora_path)],
  ['lora_init_without_apply', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.lora_init_without_apply)],
  ['lora_scaled', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.lora_scaled)],
  ['mmproj_path', ({ config, isEmbedding }) => !isEmbedding && effectiveMmprojMode(config) !== 'off' && Boolean(config.mmproj_path)],
  ['mmproj_url', ({ config, isEmbedding }) => !isEmbedding && effectiveMmprojMode(config) !== 'off' && Boolean(config.mmproj_url)],
  ['mmproj_mode', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.mmproj_mode || config.mmproj_auto || config.no_mmproj)],
  ['no_mmproj_offload', ({ config, isEmbedding }) => !isEmbedding && projectorEnabled(config, isEmbedding) && Boolean(config.no_mmproj_offload)],
  ['chat_template', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.chat_template)],
  ['chat_template_file', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.chat_template_file)],
  ['skip_chat_parsing', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.skip_chat_parsing)],
  ['reasoning_format', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.reasoning_format)],
  ['reasoning', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.reasoning)],
  ['reasoning_preserve', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.reasoning_preserve)],
  ['reasoning_budget', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.reasoning_budget)],
  ['reasoning_budget_message', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.reasoning_budget_message)],
  ['reasoning_effort', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.reasoning_effort)],
  ['jinja', ({ config, isEmbedding }) => !isEmbedding && !config.jinja],
  ['grammar_file', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.grammar_file)],
  ['grammar', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.grammar)],

  // Performance & Context
  ['ctx_size', ({ config }) => !config.ctx_size_auto],
  ['gpu_layers', ({ config }) => !config.gpu_layers_auto],
  ['threads', ({ config }) => config.threads > 0],
  ['batch_size', ({ config }) => config.batch_size > 0],
  ['ubatch_size', ({ config }) => config.ubatch_size > 0],
  ['parallel', ({ config }) => config.parallel > 0 || config.parallel === -1],
  ['cont_batching', ({ config }) => !config.cont_batching],
  ['cache_prompt', ({ config }) => !config.cache_prompt],
  ['threads_batch', ({ config }) => config.threads_batch > 0],
  ['threads_http', ({ config }) => config.threads_http >= 0],
  ['keep', ({ config }) => config.keep !== 0],
  ['cache_reuse', ({ config }) => config.cache_reuse > 0],
  ['cache_ram', ({ config }) => config.cache_ram !== 8192],
  ['warmup', ({ config }) => !config.warmup],
  ['ctx_checkpoints', ({ config }) => config.ctx_checkpoints !== 32],
  ['checkpoint_min_step', ({ config }) => config.checkpoint_min_step !== 8192],
  ['swa_full', ({ config }) => Boolean(config.swa_full)],

  // RoPE / YaRN
  ['rope_scaling', ({ config }) => Boolean(config.rope_scaling)],
  ['rope_scale', ({ config }) => config.rope_scale > 0],
  ['rope_freq_base', ({ config }) => config.rope_freq_base > 0],
  ['rope_freq_scale', ({ config }) => config.rope_freq_scale > 0],
  ['yarn_ext_factor', ({ config }) => config.yarn_ext_factor >= 0],
  ['yarn_attn_factor', ({ config }) => config.yarn_attn_factor !== -1],
  ['yarn_beta_slow', ({ config }) => config.yarn_beta_slow > 0],
  ['yarn_beta_fast', ({ config }) => config.yarn_beta_fast !== -1],
  ['yarn_orig_ctx', ({ config }) => config.yarn_orig_ctx > 0],

  // Flash Attention
  ['flash_attn', ({ config }) => config.flash_attn !== 'auto' && config.flash_attn !== ''],

  // Memory & Loading
  ['moe_cpu_layers', ({ config }) => config.moe_cpu_layers > 0],
  ['moe_cache_mib', ({ config }) => config.moe_cache_mib > 0],
  ['cpu_moe', ({ config }) => Boolean(config.cpu_moe)],
  ['load_mode', ({ config }) => Boolean(config.load_mode)],
  ['lazy_mode', ({ config }) => Boolean(config.lazy_mode)],
  ['no_repack', ({ config }) => Boolean(config.no_repack)],
  ['numa_mode', ({ config }) => Boolean(config.numa_mode || config.numa)],
  ['perf', ({ config }) => Boolean(config.perf)],
  ['check_tensors', ({ config }) => Boolean(config.check_tensors)],
  ['fit_mode', ({ config }) => Boolean(config.fit_mode || config.fit)],
  ['fit_target', ({ config }) => config.fit_mode !== 'off' && Boolean(config.fit_target)],
  ['fit_ctx', ({ config }) => config.fit_mode !== 'off' && config.fit_ctx !== 4096],

  // KV Cache
  ['cache_type_k', ({ config }) => Boolean(config.cache_type_k)],
  ['cache_type_v', ({ config }) => Boolean(config.cache_type_v)],
  ['cache_type_draft_k', ({ config }) => Boolean(config.cache_type_draft_k)],
  ['cache_type_draft_v', ({ config }) => Boolean(config.cache_type_draft_v)],
  ['kv_unified_mode', ({ config }) => Boolean(config.kv_unified_mode || config.kv_unified)],
  ['cache_idle_slots', ({ config }) => !config.cache_idle_slots],
  ['no_kv_offload', ({ config }) => Boolean(config.no_kv_offload)],

  // GPU & Device
  ['device', ({ config }) => Boolean(config.device)],
  ['split_mode', ({ config }) => Boolean(config.split_mode)],
  ['tensor_split', ({ config }) => Boolean(config.tensor_split)],
  ['main_gpu', ({ config }) => config.main_gpu > 0],
  ['override_kv', ({ config }) => Boolean(config.override_kv)],

  // Speculative Decoding
  ['spec_type', ({ specActive }) => specActive],
  ['draft_model_path', ({ config, specActive }) => specActive && Boolean(config.draft_model_path)],
  ['draft_gpu_layers', ({ config, specActive }) => specActive && config.draft_gpu_layers !== 99],
  ['draft_tokens', ({ config, specActive }) => specActive && config.draft_tokens > 0],
  ['spec_draft_n_min', ({ config, specActive }) => specActive && config.spec_draft_n_min > 0],
  ['spec_draft_p_min', ({ config, specActive }) => specActive && config.spec_draft_p_min > 0],
  ['spec_draft_p_split', ({ config, specActive }) => specActive && approxNeq(config.spec_draft_p_split, 0.1)],
  ['spec_draft_device', ({ config, specActive }) => specActive && Boolean(config.spec_draft_device)],
  ['lookup_cache_static', ({ config, isEmbedding, specActive }) => specActive && ngramCacheEnabled(config, isEmbedding) && Boolean(config.lookup_cache_static)],
  ['lookup_cache_dynamic', ({ config, isEmbedding, specActive }) => specActive && ngramCacheEnabled(config, isEmbedding) && Boolean(config.lookup_cache_dynamic)],
  ['lookup_cache_managed', ({ config, isEmbedding, specActive }) => specActive && ngramCacheEnabled(config, isEmbedding) && Boolean(config.lookup_cache_managed)],
  ['spec_default', ({ config, specActive }) => specActive && Boolean(config.spec_default)],
  ['spec_draft_backend_sampling', ({ config, specActive }) => specActive && !config.spec_draft_backend_sampling],
  ['spec_draft_threads', ({ config, specActive }) => specActive && config.spec_draft_threads > 0],
  ['spec_draft_threads_batch', ({ config, specActive }) => specActive && config.spec_draft_threads_batch > 0],
  ['spec_draft_n_ubatch', ({ config, isEmbedding, specActive }) => specActive && draftContextEnabled(config, isEmbedding) && config.spec_draft_n_ubatch > 0],
  ['spec_draft_sampling', ({ config, isEmbedding, specActive }) => specActive && draftContextEnabled(config, isEmbedding) && Boolean(config.spec_draft_sampling && draftSamplingEnabled(config, isEmbedding))],

  // Network
  ['api_key', ({ config }) => Boolean(config.api_key)],
  ['api_key_file', ({ config }) => Boolean(config.api_key_file)],
  ['ssl_key_file', ({ config }) => Boolean(config.ssl_key_file)],
  ['ssl_cert_file', ({ config }) => Boolean(config.ssl_cert_file)],
  ['no_ui', ({ config }) => Boolean(config.no_ui)],
  ['offline', ({ config }) => Boolean(config.offline)],
  ['path_prefix', ({ config }) => Boolean(config.path_prefix)],
  ['api_prefix', ({ config }) => Boolean(config.api_prefix)],
  ['cors_origins', ({ config }) => Boolean(config.cors_origins)],
  ['cors_methods', ({ config }) => Boolean(config.cors_methods)],
  ['cors_headers', ({ config }) => Boolean(config.cors_headers)],
  ['cors_credentials', ({ config }) => Boolean(config.cors_credentials)],
  ['ui_config_file', ({ config }) => Boolean(config.ui_config_file)],
  ['ui_config', ({ config }) => Boolean(config.ui_config)],
  ['ui_agent', ({ config }) => Boolean(config.ui_agent && llamaUiEnabled(config))],
  ['ui_mcp_proxy', ({ config }) => Boolean(config.ui_mcp_proxy)],
  ['agent', ({ config }) => Boolean(config.agent)],
  ['tools_runtime', ({ config }) => Boolean(config.tools_runtime)],
  ['mcp_servers_config', ({ config }) => Boolean(config.mcp_servers_config)],
  ['mcp_servers_json', ({ config }) => Boolean(config.mcp_servers_json)],
  ['rpc_servers', ({ config }) => Boolean(config.rpc_servers)],
  ['sse_ping_interval', ({ config }) => approxNeq(config.sse_ping_interval, 30)],
  ['reuse_port', ({ config }) => Boolean(config.reuse_port)],

  // Embedding
  ['embedding', ({ config }) => Boolean(config.embedding)],
  ['pooling', ({ config }) => Boolean(config.embedding && config.pooling)],
  ['embd_normalize', ({ config }) => Boolean(config.embedding && config.embd_normalize !== 2)],
  ['reranking', ({ config }) => Boolean(config.embedding && config.reranking)],

  // Generation (gated by !isEmbedding)
  ['n_predict', ({ config, isEmbedding }) => !isEmbedding && config.n_predict !== -1],
  ['ignore_eos', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.ignore_eos)],
  ['json_schema', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.json_schema)],
  ['json_schema_file', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.json_schema_file)],
  ['temp', ({ config, isEmbedding }) => !isEmbedding && approxNeq(config.temp, 0.8)],
  ['top_k', ({ config, isEmbedding }) => !isEmbedding && config.top_k !== 40],
  ['top_p', ({ config, isEmbedding }) => !isEmbedding && approxNeq(config.top_p, 0.95)],
  ['repeat_penalty', ({ config, isEmbedding }) => !isEmbedding && approxNeq(config.repeat_penalty, 1)],
  ['seed', ({ config, isEmbedding }) => !isEmbedding && config.seed !== -1],
  ['min_p', ({ config, isEmbedding }) => !isEmbedding && approxNeq(config.min_p, 0.05)],
  ['presence_penalty', ({ config, isEmbedding }) => !isEmbedding && approxNeq(config.presence_penalty, 0)],
  ['frequency_penalty', ({ config, isEmbedding }) => !isEmbedding && approxNeq(config.frequency_penalty, 0)],
  ['repeat_last_n', ({ config, isEmbedding }) => !isEmbedding && config.repeat_last_n !== 64],
  ['reverse_prompt', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.reverse_prompt)],
  ['special', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.special)],
  ['spm_infill', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.spm_infill)],
  ['backend_sampling', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.backend_sampling)],
  ['mirostat', ({ config, isEmbedding }) => !isEmbedding && config.mirostat > 0],
  ['mirostat_lr', ({ config, isEmbedding }) => !isEmbedding && config.mirostat > 0 && approxNeq(config.mirostat_lr, 0.1)],
  ['mirostat_ent', ({ config, isEmbedding }) => !isEmbedding && config.mirostat > 0 && approxNeq(config.mirostat_ent, 5)],
  ['xtc_probability', ({ config, isEmbedding }) => !isEmbedding && config.xtc_probability > 0],
  ['xtc_threshold', ({ config, isEmbedding }) => !isEmbedding && config.xtc_probability > 0 && approxNeq(config.xtc_threshold, 0.1)],
  ['dynatemp_range', ({ config, isEmbedding }) => !isEmbedding && config.dynatemp_range > 0],
  ['dynatemp_exp', ({ config, isEmbedding }) => !isEmbedding && config.dynatemp_range > 0 && approxNeq(config.dynatemp_exp, 1)],
  ['typical_p', ({ config, isEmbedding }) => !isEmbedding && approxNeq(config.typical_p, 1)],
  ['dry_multiplier', ({ config, isEmbedding }) => !isEmbedding && config.dry_multiplier > 0],
  ['dry_base', ({ config, isEmbedding }) => !isEmbedding && config.dry_multiplier > 0 && approxNeq(config.dry_base, 1.75)],
  ['dry_allowed_length', ({ config, isEmbedding }) => !isEmbedding && config.dry_multiplier > 0 && config.dry_allowed_length !== 2],
  ['dry_penalty_last_n', ({ config, isEmbedding }) => !isEmbedding && config.dry_multiplier > 0 && config.dry_penalty_last_n !== -1],
  ['dry_sequence_breaker', ({ config, isEmbedding }) => !isEmbedding && config.dry_multiplier > 0 && Boolean(config.dry_sequence_breaker)],
  ['adaptive_target', ({ config, isEmbedding }) => !isEmbedding && approxNeq(config.adaptive_target, -1)],
  ['adaptive_decay', ({ config, isEmbedding }) => !isEmbedding && approxNeq(config.adaptive_target, -1) && approxNeq(config.adaptive_decay, 0.9)],
  ['top_n_sigma', ({ config, isEmbedding }) => !isEmbedding && config.top_n_sigma >= 0],
  ['logit_bias', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.logit_bias)],
  ['samplers', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.samplers)],
  ['sampler_seq', ({ config, isEmbedding }) => !isEmbedding && Boolean(config.sampler_seq)],

  // Server features
  ['timeout', ({ config }) => config.timeout > 0],
  ['sleep_idle', ({ config }) => config.sleep_idle >= 0],
  ['context_shift', ({ config }) => Boolean(config.context_shift)],
  ['verbose', ({ config }) => Boolean(config.verbose)],
  ['metrics', ({ config }) => Boolean(config.metrics)],
  ['props', ({ config }) => Boolean(config.props)],
  ['slots_enabled', ({ config }) => !config.slots_enabled],
  ['slot_prompt_similarity', ({ config }) => approxNeq(config.slot_prompt_similarity, 0.1)],
  ['slot_save_path', ({ config }) => Boolean(config.slot_save_path)],
  ['log_prompts_dir', ({ config }) => Boolean(config.log_prompts_dir)],
  ['prefill_assistant', ({ config }) => !config.prefill_assistant],

  // Multi-Model & Media
  ['models_dir', ({ config }) => Boolean(config.models_dir)],
  ['models_preset', ({ config }) => Boolean(config.models_preset)],
  ['models_max', ({ config }) => config.models_max !== 4],
  ['models_autoload', ({ config }) => !config.models_autoload],
  ['image_min_tokens', ({ config }) => config.image_min_tokens > 0],
  ['image_max_tokens', ({ config }) => config.image_max_tokens > 0],
  ['tags', ({ config }) => Boolean(config.tags)],
  ['media_path', ({ config }) => Boolean(config.media_path)],
  ['tools', ({ config }) => Boolean(config.tools)],

  // Custom args
  ['custom_args', ({ config }) => config.custom_args.length > 0],
]

/**
 * Mirror of server.rs generate_command() conditions.
 * Returns the set of config fields that would produce a CLI flag
 * in the generated command (given the current config + isEmbedding state).
 */
export function getActiveParams(config: InstanceConfig, isEmbedding: boolean): Set<ConfigKey> {
  if (config.launch_mode === 'manual') {
    return new Set(config.manual_command.trim() ? ['manual_command'] : [])
  }
  if (Array.isArray(config.explicit_overrides)) {
    return getExplicitOverrideParams(config, isEmbedding)
  }

  const ctx: ParamContext = {
    config,
    isEmbedding,
    specActive: speculativeEnabled(config, isEmbedding),
  }
  const active = new Set<ConfigKey>()
  for (const [key, predicate] of DEFAULT_ACTIVE_RULES) {
    if (predicate(ctx)) active.add(key)
  }
  return filterVectorFields(active, isEmbedding)
}
