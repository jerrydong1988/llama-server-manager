export function inputFeedback(lang: string) {
  const zh = lang.startsWith('zh')
  return {
    qwenoxContext: zh ? '单槽上下文必须是 1024 到 1048576 之间的整数。' : 'Tokens per slot must be an integer from 1024 to 1048576.',
    enginePort: zh ? '推理端口必须是 0 到 65535 之间的整数，0 表示自动选择。' : 'Engine port must be an integer from 0 to 65535. Use 0 for automatic selection.',
    batchRange: zh ? '批大小和微批大小必须是 1 到 4294967295 之间的整数。' : 'Batch and micro-batch sizes must be integers from 1 to 4294967295.',
    context: zh ? '上下文大小必须是 0 到 4294967295 之间的整数。' : 'Context size must be an integer from 0 to 4294967295.',
    batch: (size: number) => zh ? '向量服务的批大小不能超过微批大小，保存时批大小将调整为 ' + size : 'Vector batch size cannot exceed micro-batch size. Saving will set batch size to ' + size,
    gufo: zh ? '向量或重排序模型不能用于 Gufo 文本生成。请选择文本模型或切换到引擎支持的服务。' : 'Gufo text generation requires a text model. Select a text model or switch to a supported vector service.',
    weight: zh ? '权重必须是 1 到 1000 之间的整数。' : 'Weight must be an integer from 1 to 1000.',
    maxConcurrentRequests: zh ? '目标并发必须是 0 到 100000 之间的整数。' : 'Target concurrency must be an integer from 0 to 100000.',
    priority: zh ? '优先级必须是 −2147483648 到 2147483647 之间的整数。' : 'Priority must be an integer from −2147483648 to 2147483647.',
  }
}
