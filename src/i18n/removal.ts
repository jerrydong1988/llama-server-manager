export function removalCopy(lang: string) {
  const zh = lang.startsWith('zh')
  return {
    title: zh ? '此实例仍被路由引用' : 'Routing still uses this instance',
    explain: zh ? '删除前需要处理以下引用，包括已禁用的规则。可前往实例路由改用其他目标。' : 'Review these references, including disabled rules. Open routing to assign another target.',
    defaultTarget: zh ? '默认路由目标' : 'Default routing target',
    priority: zh ? '优先级' : 'Priority',
    disabled: zh ? '已禁用' : 'Disabled',
    open: zh ? '前往路由管理' : 'Open routing',
    detach: zh ? '解除关联并删除实例' : 'Remove references and delete instance',
    effect: zh ? '继续将停止并删除此实例，删除上列规则，清除指向它的默认目标及其检查点和日志。模型文件和其他实例的规则将保留。' : 'Continuing stops and deletes this instance, removes the listed rules and any default pointing to it, and clears its checkpoints and logs. Model files and other instances’ rules are kept.',
    plain: zh ? '将停止该实例并清理检查点和日志，保留模型文件。' : 'This stops the instance and clears checkpoints and logs. Model files are kept.',
    conflict: zh ? '配置或路由已变化，请重新检查后再删除。' : 'Configuration or routes changed. Review them before retrying.',
    check: zh ? '无法核实路由引用，已取消删除。' : 'Could not check route references. Deletion cancelled.',
    failure: zh ? '实例未删除，请检查配置和服务状态。' : 'Instance not deleted. Check the configuration and service status.',
    partial: zh ? '实例已删除，但以下项目清理失败' : 'Instance deleted, but cleanup failed for',
    checkpoint: zh ? '检查点' : 'Checkpoints',
    log: zh ? '日志' : 'Logs',
    engine: zh ? '请先更换默认引擎，或将下列实例切换到其他引擎并停止相关进程。' : 'Change the default engine or reassign the listed instances and stop any affected processes first.',
    defaultEngine: zh ? '当前默认引擎' : 'Current default engine',
    checkEngine: zh ? '无法核实引擎引用，暂不移除。请刷新引擎清单。' : 'Could not verify engine usage. Refresh the inventory before removing.',
    failedEngine: zh ? '引擎未移除，请重新检查默认引擎和实例引用。' : 'Engine not removed. Recheck the default and instance references.',
    download: zh ? '确定删除这个本地文件？此操作无法撤销。' : 'Delete this local file? This cannot be undone.',
    downloadError: zh ? '未能删除本地文件。请检查下载状态、文件归属和实例引用。' : 'File not deleted. Check download status, ownership and instance references.',
    worker: zh ? '以下实例使用此 Worker，请先在参数配置中调整 RPC 服务器。' : 'These instances use this Worker. Update their RPC servers first.',
    workerError: zh ? '移除 Worker 失败，请检查服务状态。' : 'Worker removal failed. Check service status.',
  }
}
