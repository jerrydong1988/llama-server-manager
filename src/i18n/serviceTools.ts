// Copy for engine-aware operations, shared by configuration and monitoring.
export const serviceCopy = (lang: string) => {
  const t = (cn: string, en: string) => lang.startsWith('zh') ? cn : en
  return {
    role: t('服务类型', 'Service type'), text: t('文本生成', 'Text generation'), embedding: t('向量嵌入', 'Embeddings'),
    rerank: t('重排序', 'Reranking'), dir: t('本地模型目录', 'Local model directory'), browse: t('选择目录', 'Select directory'),
    vectorHint: t('选择与当前 Gufo 构建匹配的本地模型目录。不会自动下载权重。切换服务时请先确认模型路径。','Choose a local model directory for this Gufo build. Downloads are disabled. Check the path after switching services.'),
    clearKey: t('切换向量服务前，请先明确清空实例原生密钥，客户端鉴权由统一路由管理。','Clear the native key explicitly before switching to vector services. Use router authentication.'),
    needProbe: t('重新探测以检查可用的服务类型', 'Probe again to check available services'),
    attachments: t('配套文件建议', 'Suggested companions'), apply: t('使用此文件', 'Use file'),
    sizeMismatch: t('与已知版本大小不同，请手动核对', 'Unexpected size. Verify manually.'),
    fileEvidence: t('按模型库中的路径、文件名和大小筛选。选择后仅修改草稿，不代表已校验内容。', 'Based on scanned paths, names and sizes. Selection edits the draft only. Contents have not been verified.'),
    mtpMeta: t('检测到 MTP 元数据，实际预测头由引擎加载时确认。','MTP metadata present. The engine must confirm the prediction head at load time.'),
    mtpUnknown: t('内置 MTP 未确认。缺少预测头时需指定独立 MTP 文件。','Embedded MTP unconfirmed. Select a separate MTP file if the weights lack the prediction head.'),
    visionHint: t('Gufo 可能自动加载邻近目录的视觉投影。留空不能保证关闭视觉。','Gufo may discover a nearby projector even with an empty path.'),
    mismatch: t('文件名与所选家族不一致，请先检查主模型和配套文件。','Filename and selected family differ. Check the model and companions.'),
    requests: t('Gufo 原生请求', 'Native Gufo requests'), source: t('缓存来源', 'Cache source'),
    prefill: t('实际预填', 'Prefill work'), prompt: t('输入', 'Prompt'), output: t('输出', 'Output'), cached: t('复用', 'Cached'),
    restore: t('恢复耗时', 'Restore time'), queue: t('排队', 'Queue'), duration: t('总耗时', 'Duration'), draft: t('接受 / 提议', 'Accepted / proposed'),
    reason: t('未命中原因', 'Miss reason'), prefix: t('公共前缀', 'Shared prefix'), nearest: t('最近检查点', 'Nearest checkpoint'),
    unknown: t('未知', 'Unknown'), hit: t('全量复用', 'Fully cached'), disk: t('磁盘', 'Disk'), memory: t('内存', 'Memory'), miss: t('未命中', 'Miss'),
    completed: t('完成', 'Completed'), failed: t('失败', 'Failed'), cancelled: t('已取消', 'Cancelled'),
    experimental: t('此组合请先在本机验证', 'Verify this combination locally'),
    noEvidence: t('当前探测没有确认此服务可用，请重新探测。','This service is not confirmed by the probe. Probe again.'),
  }
}
