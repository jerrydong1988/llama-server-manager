export function flmPanelCopy(lang:string) {
  const cn=lang.startsWith('zh')
  return {
  ready: cn ? '已就绪' : 'Ready',
  pending: cn ? '等待就绪' : 'Pending',
  resident: cn ? '已确认驻留' : 'Confirmed resident',
  proc: cn ? '进程' : 'Process',
  mem: cn ? '共享内存' : 'Shared',
  queue: cn ? '队列' : 'Queued',
  available: cn ? '可用内存' : 'Available',
  noticeConfirm: cn ? '仅操作 Manager 专用模型库。校验可能清除损坏文件。' : 'Only the Manager store is modified. Check can remove damaged files.',
  empty: cn ? '没有符合更新条件的已安装模型' : 'No eligible installed packages',
  done: cn ? '操作已完成' : 'Completed',
  catalog: cn ? '模型目录' : 'Model catalog',
  useShared: cn ? '切换至共享目录' : 'Use shared catalog',
  useOwned: cn ? '切换至独立目录' : 'Use dedicated store',
  updates: cn ? '检查更新' : 'Check updates',
  cancel: cn ? '取消' : 'Cancel',
  shared: cn ? '共享目录只读。下载和删除仅限 Manager 专用目录。' : 'Shared catalog is read-only. Changes require a dedicated Manager store.',
  search: cn ? '搜索标签或能力' : 'Search tags or roles',
  preview: cn ? '预览' : 'Preview',
  pull: cn ? '下载' : 'Pull',
  update: cn ? '更新' : 'Update',
  check: cn ? '校验' : 'Check',
  remove: cn ? '删除' : 'Remove',
  }
}
