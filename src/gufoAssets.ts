import type { InstanceConfig, ModelInfo } from './store/types'
type Field = 'mmproj_path' | 'mtp_model' | 'dflash_model' | 'dspark_model'
type Rule = [string, number?]
// Hints from the v0.45.0 lock. Never use names as proof of tensor compatibility.
const rules: Record<string, Partial<Record<Field, Rule>>> = {
  qwen4_35b_a3b: { dflash_model: ['Qwen4-35B-A3B-DFlash2-Q4_K_M.gguf', 240356608], mtp_model: ['mtp-Qwen4-35B-A3B-Q8_0.gguf', 2006805984] },
  qwen38_flash_next: { dflash_model: ['Qwen3.8-Flash-Next-DFlash2-Q4_K_M.gguf', 362124704], mtp_model: ['mtp-Qwen3.8-Flash-Next-shared-Q8_0.gguf', 2786568256] },
  qwen38_27b: { dflash_model: ['Qwen3.8-27B-DFlash2-Q4_K_M.gguf', 1143006816] },
  inkling2: { dflash_model: ['Inkling-2-Mini-DFlash2-Q4_K_M.gguf', 300207584] },
  nemochonk_nano: { mtp_model: ['mtp-NemoChonk-Nano-95B-A7B-Preview-Q8_0.gguf', 3530492736] },
}
function key(path: string) { return path.replace(/\\/g, '/').replace(/^\/\/\?\//, '').toLowerCase() }
export function gufoAssets(config: InstanceConfig, models: ModelInfo[]) {
  const main = key(config.model_path)
  const dir = main.slice(0, main.lastIndexOf('/'))
  const root = dir.replace(/\/(?:ud[-_])?[iqt]+\d[\w.-]*$/i, '')
  const folders = new Set([dir, root, root + '/mmproj', root + '/mtp', root + '/dflash2', dir + '/mtp', dir + '/dflash2'])
  const names: Partial<Record<Field, Rule>> = { ...rules[config.gufo.model_family], mmproj_path: ['mmproj-BF16.gguf'] }
  const matches: { model: ModelInfo; field: Field; unexpected: boolean }[] = []
  const seen = new Set<string>()
  for (const model of models) {
    const path = key(model.path)
    if (!dir || path === main || model.is_shard || seen.has(path)) continue
    const file = path.slice(path.lastIndexOf('/') + 1)
    for (const [field, [name, size]] of Object.entries(names) as [Field, Rule][]) {
      if (file !== name.toLowerCase()) continue
      // Named drafters can live under their own repository. A generic mmproj cannot.
      if (field === 'mmproj_path' && !folders.has(path.slice(0, path.lastIndexOf('/')))) continue
      seen.add(path)
      matches.push({ model, field, unexpected: model.size <= 0 || (size != null && size !== model.size) })
    }
  }
  const summary = models.find(m => key(m.path) === main)
  return { matches, embedded: summary?.capabilities?.has_builtin_mtp ?? summary?.has_mtp_head }
}
