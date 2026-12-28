import { pathBasename } from '../utils/path'
import type { Instance } from './types'

export function synchronizeInstanceSummary(instance: Instance): Instance {
  const name = instance.config.name || instance.name
  const f = instance.config.fastflowlm
  const model = instance.config.engine_kind==='fastflowlm' && f
    ? f.primary_tag || pathBasename(f.local_dir) || f.asr || f.embed || f.decision || 'auto'
    : pathBasename(instance.config.model_path)
  const port = instance.config.port

  if (instance.name === name && instance.model === model && instance.port === port) {
    return instance
  }

  return { ...instance, name, model, port }
}

export const formatUptime = (startTime?: number) => {
  if (!startTime) return '--'
  const ms = Date.now() - startTime
  if (ms < 0) return '--'
  const hours = Math.floor(ms / 3600000)
  const minutes = Math.floor((ms % 3600000) / 60000)
  if (hours > 24) {
    const days = Math.floor(hours / 24)
    return `${days}d ${hours % 24}h`
  }
  return hours > 0 ? `${hours}h ${minutes}m` : `${minutes}m`
}
