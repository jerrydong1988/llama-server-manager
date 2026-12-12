export function getNavigationCopy(lang: string) {
  return lang === 'zh-CN'
    ? { services: '服务与路由', monitoring: '监控与日志', assets: '本地资源', expand: '展开导航', collapse: '收起导航' }
    : { services: 'Services', monitoring: 'Observability', assets: 'Local assets', expand: 'Expand navigation', collapse: 'Collapse navigation' }
}
