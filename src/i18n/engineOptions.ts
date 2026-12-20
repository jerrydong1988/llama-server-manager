export type Entry = [string, string, 'toggle' | 'switch' | 'dual' | 'number' | 'text', string?]
type Group = { title: string; hint: string; entries: Entry[] }

export function optionCopy(lang: string) {
  const zh = lang.startsWith('zh')
  return {
    inherit: zh ? '由引擎决定' : 'Engine default',
    enable: zh ? '开启' : 'On',
    disable: zh ? '关闭' : 'Off',
    remove: zh ? '移除' : 'Remove',
    unsupported: zh ? '当前引擎未声明支持，请清空此项或更换引擎。' : 'Not advertised. Clear this option or switch engines.',
    ram: zh ? '磁盘提示缓存需要启用内存缓存。' : 'Disk prompt caching requires the RAM cache.',
    hip: zh ? '建议保留引擎默认的锁页内存方式。部分 RDNA Boosts 和 ROCmFPX 构建在开启 HIP 兼容开关后推理失败。' : 'Prefer the native pinned memory policy. Some RDNA Boosts and ROCmFPX builds fail with HIP compatibility enabled.',
  }
}

export function inputs(lang: string, gufo: boolean): Group[] {
  const zh = lang.startsWith('zh')
  if (gufo) return [{
    title: zh ? '缓存保留与文本适配器' : 'Cache retention and text adapters',
    hint: zh ? '保留期限从最后一次存取开始计算。适配器请填写已授权模型目录中的 GGUF 完整路径，每类一个。保存后重启实例生效。' : 'Retention starts at the last access. Enter one absolute GGUF path per adapter type in an authorized model directory. Restart to apply.',
    entries: [
      ['cache-disk-max-age', zh ? '磁盘检查点保留期限' : 'Checkpoint retention', 'text', '24h / 7d'],
      ['lora', 'LoRA', 'text', 'GGUF'],
      ['steering-ablation', zh ? '引导向量 · 消融' : 'Steering · ablation', 'text', 'model.gguf:1.0'],
      ['steering-addition', zh ? '引导向量 · 叠加' : 'Steering · addition', 'text', 'model.gguf:1.0'],
    ],
  }]
  return [{
    title: zh ? '提示缓存与请求调度' : 'Prompt cache and request scheduling',
    hint: zh ? '实验性磁盘缓存按实例隔离，可能跨重启保留提示数据。它依赖内存缓存，与手动 KV 检查点分开。抢占要求统一 KV，容量不足时可暂停并重新计算新请求。' : 'Experimental per-instance disk caching may retain prompts across restarts. It requires RAM caching and is separate from KV checkpoints. Preemption pauses and recomputes requests when unified KV fills.',
    entries: [
      ['cache-disk', zh ? '磁盘提示缓存' : 'Disk prompt cache', 'toggle'],
      ['cache-disk-max-size', zh ? '磁盘上限（MiB）' : 'Disk limit (MiB)', 'number'],
      ['cache-disk-min-tokens', zh ? '最少缓存 token' : 'Minimum tokens', 'number'],
      ['kv-unified-preempt', zh ? '统一 KV 抢占' : 'Unified KV preemption', 'dual'],
      ['chat-input-special', zh ? '聊天输入解析特殊标记' : 'Parse special tokens in chat input', 'dual'],
      ['model-scan', zh ? '加载前扫描模型' : 'Scan model before loading', 'toggle'],
    ],
  },{
    title: zh ? '专家内存与预填充' : 'Expert memory and prefill',
    hint: zh ? '自动分配只补全未指定的参数。双路预填充要求多设备分层拆分，单设备不会获得双路加速。' : 'Auto-fit fills unspecified options. Two-lane prefill requires layer splitting across multiple devices.',
    entries: [
      ['moe-cache-fit', zh ? '自动分配 MoE 缓存' : 'Auto-fit MoE cache', 'toggle'],
      ['limit-host-experts', zh ? '主机专家内存上限（GiB）' : 'Host expert limit (GiB)', 'text', 'auto / mirror / GiB'],
      ['interactive-batch-size', zh ? '交互批次大小' : 'Interactive batch size', 'number'],
      ['two-lane-prefill', zh ? '双路预填充' : 'Two-lane prefill', 'toggle'],
    ],
  },{
    title: zh ? 'KV 驻留与自适应 MTP' : 'KV residency and adaptive MTP',
    hint: zh ? '驻留窗口与区域池择一使用。草稿窗口会截断草稿上下文。选择 draft-mtp-adaptive 后可设置深度。自适应下限不得超过起始深度，二者均不得超过草稿上限。' : 'Choose a resident window or a KV pool. Draft windows truncate draft context. Select draft-mtp-adaptive for depth controls. Keep minimum ≤ start ≤ maximum draft depth.',
    entries: [
      ['kv-window', zh ? '显存驻留窗口' : 'Resident KV window', 'text', 'auto / 0 / N'],
      ['kv-region-pool', zh ? 'KV 区域池' : 'KV region pool', 'switch'],
      ['spec-draft-kv-window', zh ? '草稿窗口' : 'Draft window', 'text', 'auto / 0 / N'],
      ['spec-draft-n-min-adaptive', zh ? '自适应最小深度' : 'Minimum adaptive depth', 'number'],
      ['spec-draft-n-start', zh ? '起始深度' : 'Starting depth', 'number'],
      ['spec-draft-mtp-vocab', zh ? 'MTP 草稿词表上限' : 'MTP draft vocabulary limit', 'number'],
    ],
  }]
}
