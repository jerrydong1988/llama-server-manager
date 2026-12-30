# 依赖安全审计说明

> 2026-12-27 复核了 Rust 和 Tauri 依赖。

## npm / GitHub Actions 供应链

CI 在每次 `npm ci` **之前**运行 `scripts/check-npm-supply-chain.cjs`：

- 从 `package-lock.json` 提取所有精确的 npm 包名和版本，查询 OSV 的 npm 恶意软件通告；任何 `MAL-*` 命中都会阻止构建，OSV 不可用或响应异常时也会失败关闭。
- 内置 [Aikido ChainDrop 披露](https://www.aikido.dev/blog/keyv-and-friends-compromised-in-npm-supply-chain-attack)中首批恶意版本的本地拒绝列表，避免仅依赖在线通告。
- 审核所有 `hasInstallScript` 锁文件条目。CI 使用 `npm ci --ignore-scripts`，随后只显式重建已复核的 `esbuild`；可选的 `fsevents` 安装脚本保持禁用。
- 安装完成后、构建开始前扫描 `node_modules`，阻断 ChainDrop 已披露的恶意脚本文件名和下载域名 IOC。
- Pull Request 通过固定提交 SHA 的 GitHub Dependency Review 检查新增依赖风险；所有工作流 Action 同样固定到完整提交 SHA，checkout 不持久化凭据。

平台编译任务只拥有 `contents: read` 权限，不能直接修改 GitHub Release。受保护的更新发布任务不再安装完整 npm 依赖树；它只从 npm 官方注册表下载锁文件指定的 Tauri CLI 包和当前平台二进制包，校验锁文件中的 SHA-512 完整性后用于签名。

本地发布检查 `npm run check:release` 也包含同一 npm 供应链门禁。更新任何带生命周期脚本的依赖时，必须单独复核并同步更新门禁白名单，不能用宽泛的脚本放行替代。

## Rust / Tauri 依赖

CI 通过 `--locked` 安装固定版本的 `cargo-audit 0.22.2`，执行 `cargo audit --file src-tauri/Cargo.lock`，检查所有平台并保留非零退出码。当前没有豁免项。`npm run check:rustsec-policy` 会拒绝审计命令中的忽略参数、跳过条件或错误吞并。

Tauri 2.13 使用 GTK 0.19、GLib 0.22、Tao 0.38 和 URLPattern 0.6。上游版本已取代四份本地补丁，覆盖 [GLib 迭代器](https://rustsec.org/advisories/RUSTSEC-2024-0429.html) 和 [Tao 的 X11 显示连接](https://rustsec.org/advisories/RUSTSEC-2026-0717.html) 问题。Linux 两种架构继续在优化构建中验证迭代器行为。各平台保留宏的正常展开、错误诊断和 URL 匹配边界测试。

Linux 单实例插件仍使用 [本地副本](../src-tauri/vendor/README.md)，保留隔离配置目录的兼容修复。为修复 [RUSTSEC-2026-0740](https://rustsec.org/advisories/RUSTSEC-2026-0740.html)，zbus 6.x 的最低版本为 6.10.0。文件选择插件与 GTK 绑定需要配套升级，源码构建要求 Rust 1.94 或更高版本。
