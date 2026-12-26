export function getNavigationCopy(lang: string) {
  return lang === 'zh-CN'
    ? { services: '服务与路由', monitoring: '监控与日志', assets: '本地资源', expand: '展开导航', collapse: '收起导航' }
    : { services: 'Services', monitoring: 'Observability', assets: 'Local assets', expand: 'Expand navigation', collapse: 'Collapse navigation' }
}

export function getWorkspaceCopy(lang: string) {
  return lang === 'zh-CN'
    ? { activity: '最近活动', empty: '暂无实例活动', target: '当前实例', switcher: '切换实例', adjust: '快捷调节',
      logEvent: '日志更新', logWarn: '警告', logError: '错误', openReview: '查看参数变更', returnToEditor: '返回编辑' }
    : { activity: 'Recent activity', empty: 'No recent instance activity', target: 'Selected instance', switcher: 'Switch instance', adjust: 'Quick adjust',
      logEvent: 'Log update', logWarn: 'Warning', logError: 'Error', openReview: 'Review changes', returnToEditor: 'Back to editor' }
}

export function getConfigTargetCopy(lang: string) {
  return lang === 'zh-CN' ? {
    editing: '正在编辑', current: '当前实例', change: '切换实例', choose: '切换',
    search: '搜索实例名、端口或引擎', empty: '没有匹配的实例', close: '关闭',
    missing: '未找到引擎', port: '端口', drafts: '切换后，未保存的更改会保留在原实例的草稿中。',
  } : {
    editing: 'Editing', current: 'Current', change: 'Switch instance', choose: 'Switch',
    search: 'Search by name, port or engine', empty: 'No matching instances', close: 'Close',
    missing: 'Engine unavailable', port: 'Port', drafts: 'Unsaved changes stay with the original instance when you switch.',
  }
}
