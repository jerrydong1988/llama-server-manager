# Llama Server Manager 使用说明 / User Guide

> v3.2.0 · Windows / macOS / Linux

本说明介绍 llama.cpp 以及 Windows 上的 Gufo、FastFlowLM 和 Qwenox 的模型、引擎、实例、路由、监控、后台任务和存储维护。应用内“使用说明”随安装包离线提供本文件和图片；更新应用后才会获得新版内置手册。截图使用隔离的演示数据。

This guide covers llama.cpp and, on Windows, Gufo, FastFlowLM, and Qwenox, including models, engines, instances, routing, monitoring, background tasks, and storage maintenance. The in-app Guide ships this file and its images offline; updating the app updates the bundled manual. Screenshots use isolated demonstration data.

在线最新版本请访问[文档主站](https://docs.cnzone.net/docs)，正式安装包请从[下载中心](https://download.cnzone.net/)获取。

Visit the [documentation site](https://docs.cnzone.net/docs) for the latest online version and the [Download Center](https://download.cnzone.net/) for official installers.

---

## 目录 / Table of Contents

1. [快速开始 / Quick Start](#快速开始-quick-start)
2. [系统总览 / Dashboard](#系统总览-dashboard)
3. [模型仓库 / Model Repository](#模型仓库-model-repository)
4. [下载管理 / Download Manager](#下载管理-download-manager)
5. [引擎管理 / Engine Management](#引擎管理-engine-management)
6. [实例管理 / Instance Management](#实例管理-instance-management)
7. [Qwenox 实例 / Qwenox Instances](#qwenox-实例-qwenox-instances)
8. [FastFlowLM 实例 / FastFlowLM instances](#fastflowlm-实例-fastflowlm-instances)
9. [Gufo 实例 / Gufo Instances](#gufo-实例-gufo-instances)
10. [参数配置 / Parameter Configuration](#参数配置-parameter-configuration)
11. [集群管理 / Cluster Management](#集群管理-cluster-management)
12. [实例路由 / Instance Routing](#实例路由-instance-routing)
13. [路由使用统计 / Router Usage Statistics](#路由使用统计-router-usage-statistics)
14. [性能监控 / Performance Monitoring](#性能监控-performance-monitoring)
15. [监控大屏 / Monitoring Wall](#监控大屏-monitoring-wall)
16. [服务器日志 / Server Logs](#服务器日志-server-logs)
17. [后台任务 / Background Tasks](#后台任务-background-tasks)
18. [存储维护 / Storage Maintenance](#存储维护-storage-maintenance)
19. [CLI 与 MCP / CLI and MCP](#cli-与-mcp-cli-and-mcp)
20. [常见问题 / FAQ](#常见问题-faq)
21. [帮助与反馈 / Guide and Support](#帮助与反馈-guide-and-support)

---

## 快速开始 / Quick Start

### 安装 / Install

1. 从[下载中心](https://download.cnzone.net/)下载对应平台安装包；无法访问时可使用 [GitHub Releases](https://github.com/jerrydong1988/llama-server-manager/releases/latest) 备用源。
2. Windows 使用 MSI 或 NSIS 安装包；macOS 使用 DMG；Linux 使用 DEB。自 `v2.9.43` 起暂停发布 AppImage，以避免旧版内置 GLib/Wayland 与新系统图形栈混用造成空白窗口。
3. 准备与本机后端匹配的 `llama-server`，例如 CUDA、ROCm、Vulkan 或 CPU 构建；Windows 也可准备与模型兼容的 Gufo 安装目录。
4. 准备本地 GGUF 模型，或稍后从 ModelScope / HuggingFace 下载。

1. Download the package for your platform from the [Download Center](https://download.cnzone.net/), with [GitHub Releases](https://github.com/jerrydong1988/llama-server-manager/releases/latest) available as an alternative source.
2. Use MSI or NSIS on Windows, DMG on macOS, and DEB on Linux. AppImage distribution is suspended starting with `v2.9.43` because mixing older bundled GLib/Wayland libraries with newer system graphics stacks can produce a blank window.
3. Prepare a `llama-server` build for your backend, such as CUDA, ROCm, Vulkan, or CPU, or a compatible Gufo installation on Windows.
4. Prepare a local GGUF model, or download one later from ModelScope or HuggingFace.

Linux DEB 安装后可正常配置“开机自启动”，版本更新需要从下载中心或 GitHub Releases 手动安装。正式标签构建在配置证书时执行 Windows 签名与 macOS 签名和公证；未配置时仍会发布文件名带 `-unsigned` 的 Windows 安装包和带 `-adhoc` 的 macOS DMG。普通 CI 产物仅用于测试。

Linux DEB installations can use autostart normally, while version updates must be installed manually from the Download Center or GitHub Releases. Tagged builds use formal Windows signing and macOS signing or notarization only when credentials are configured; otherwise the release publishes clearly labeled `-unsigned` Windows installers and `-adhoc` macOS DMGs. Regular CI artifacts are for testing only.

### 应用更新 / Application Updates

应用启动后会通过项目的 Cloudflare R2 更新服务检查新版本。点击顶部版本按钮并确认后，应用会下载经过 Tauri 签名校验的更新包。Windows 从 v2.9.63 起支持升级交接。后续兼容版本之间使用应用内更新或手动覆盖安装 MSI 时，原后台继续托管模型和路由，新版界面连回同一进程，正在输出的请求可以继续。首次从 v2.9.62 或更早版本迁入时，请在任务空闲时升级。

The app checks the project's Cloudflare R2 update service at startup. Confirm the version button to download and install a Tauri-signed update. Live handoff on Windows starts with v2.9.63. Subsequent compatible in-app updates and manual MSI upgrades keep models and routed streams on the same supervisor. The new desktop reconnects to that supervisor. Schedule the initial migration from v2.9.62 or earlier when requests are idle.

从 v2.9.64 起，默认源下载失败，或连续两个 10 秒窗口的平均速度均低于 128 KiB/s 时，应用会从 GitHub 重新下载同一版本的安装包。顶部按钮显示 GitHub 和新进度。两个来源共用同一份更新签名，校验通过后才进入安装交接。

Starting with v2.9.64, if the primary download fails or averages less than 128 KiB/s in each of two consecutive 10-second windows, the app restarts the same package download from GitHub. The top button shows GitHub and the new progress. Both sources use the same update signature. Installation handoff starts after verification.

从 v2.9.62 或更早版本手动升级时，若 MSI 提示旧程序仍在运行，请等当前回答结束，从系统托盘选择“退出”，再点击“重试”。关闭窗口只会隐藏到托盘。兼容版本升级时，如果 Windows 无法关闭旧界面，也可以取消安装，回到旧界面使用应用内更新以保留正在运行的模型和回答。

When installing over v2.9.62 or earlier, if the MSI reports that the manager is still running, let active answers finish, choose Quit from the system tray, then select Retry. Closing the window hides it in the tray. For compatible versions, if Windows cannot close the desktop, you can cancel and use the in-app update to keep active models and answers.

安装在 Program Files 的 v2.9.63 至 v2.9.65 MSI 需要一次管理员授权来移除旧安装记录。从旧界面点更新会自动下载经过更新签名校验的 MSI 升级助手。允许 Windows 授权后，助手安装同版本的原生 MSI，并以桌面用户身份重新打开管理器。手动迁移可使用同一助手，或从管理员终端运行原生 MSI。从 v2.9.66 发起的后续更新使用原生 MSI。

Per-machine MSI installations of v2.9.63 through v2.9.65 need one administrator approval to remove the old package. The in-app updater downloads the signed MSI upgrade helper. After Windows approval, it installs the native MSI and reopens the manager as the desktop user. For manual migration, use the same helper or run the MSI from an elevated terminal. Updates initiated by v2.9.66 and later use the native MSI.

`v2.9.35` 及更早版本没有内置 Tauri Updater，因此必须先手动安装 `v2.9.36` 或更新版本；之后 Windows 与 macOS 才能使用应用内更新。Linux 当前仅发布 DEB，暂不提供应用内更新，请从下载中心或 GitHub Releases 手动安装。

`v2.9.35` and earlier do not contain Tauri Updater, so `v2.9.36` or later must first be installed manually before Windows and macOS can use in-app updates. Linux currently ships only DEB packages and does not provide in-app updates; install updates manually from the Download Center or GitHub Releases.

### 交互式引导 / Interactive Guide

六步基础引导当前面向 llama.cpp 的结构化参数页。Gufo 请按下方“Gufo 实例”章节配置；两种引擎的参数与缓存策略分别管理。

The six-step setup walkthrough currently targets the structured llama.cpp configuration page. Follow the Gufo Instances chapter for Gufo; its parameters and cache policy are managed separately.

应用内“使用说明 → 开始交互式引导”提供六步基础流程：准备模型、确认引擎、创建或选择实例、检查参数、启动、测试连接。底部引导栏显示真实进度，支持上一步、稍后继续和退出；页面和表单仍可正常操作。已有模型、引擎和运行实例可以复用，下载是可选分支。引导不会自动保存配置或启动服务，只有连接测试成功后才会显示基础流程完成。

Use Guide → Start Interactive Tour for six steps: model, engine, instance, configuration, startup, and connection testing. The bottom guide bar preserves progress across pages and supports Previous, Pause, and Exit without blocking forms. Reuse existing resources or take the optional download branch. The guide never automatically saves configuration or starts a service; completion requires a successful connection test.

检查参数时，底部引导栏整合保存、返回顶部和步骤导航，滚动页面也能直接操作。收起引导只隐藏详细说明；保存成功后可点击“已检查配置，继续”。后续步骤显示当前实例名称，需要更换时点击“切换实例”；存在未保存修改时需先保存或撤销。

During configuration review, the bottom guide bar combines Save, Back to top, and step navigation so actions remain available while scrolling. Collapsing the guide hides the detailed instructions. After saving, select Configuration reviewed, continue. Later steps show the current instance with a Switch instance action; save or revert pending edits before switching.

“进阶功能导览”单独介绍总览、下载、集群、实例路由和监控。暂停进度只保留在本次应用会话内；退出会恢复进入引导前的上下文。如果正在填写创建表单或有未保存的配置，退出只关闭引导并保留编辑页面。

Explore Advanced Features separately covers the dashboard, downloads, clusters, routing, and monitoring. Paused progress lasts for the current application session. Exit restores the original context, except when a creation form or unsaved configuration needs to stay open to preserve your input.

### 首次运行的五个步骤 / Five First-Run Steps

1. 在“模型仓库”添加 GGUF 模型目录并完成扫描。
2. 在“引擎管理”添加包含 `llama-server` 的目录，并设置默认引擎。
3. 在“实例管理”创建实例，选择模型、引擎和可用端口。
4. 在“参数配置”检查模型路径、上下文、GPU 层数和服务参数，然后保存。
5. 回到“实例管理”启动实例，通过“性能监控”和“服务器日志”确认运行状态。

1. Add and scan a GGUF directory in Model Repository.
2. Add a directory containing `llama-server` in Engine Management and choose the default engine.
3. Create an instance with a model, engine, and free port.
4. Review the model path, context, GPU layers, and service options in Configuration, then save.
5. Start the instance and verify it in Performance Monitoring and Server Logs.

![首次运行：模型、引擎和实例的设置顺序 / First run: model, engine, and instance setup](public/docs/guide/flow-01-first-run.png)

### 界面导航 / Navigation

左侧导航分为「服务与路由」「监控与日志」「本地资源」。点击标题旁的侧栏按钮可收起导航，窄窗口会自动切为图标模式。实例管理和下载管理旁的数字分别表示正在运行的实例数和正在传输的文件数。Ctrl+K 打开任务中心。在使用说明的目录框输入中英文关键词，按 Enter 跳到首个匹配章节，按 Esc 清空搜索。

The sidebar groups services, observability and local assets. Collapse it with the button beside the page title. Narrow windows switch to icons automatically. The counters show running instances and active transfers. Ctrl+K opens Command Center. Search the guide by chapter name in either language, press Enter for the first result or Escape to clear.

按 `Ctrl+K` 打开任务中心，在“常用操作”中跳转页面或操作资源，在“后台任务”中查看管理任务的进度与结果。`Ctrl+Enter` 启动或停止一个实例，`Ctrl+S` 保存配置。

Press `Ctrl+K` for Quick actions and Background tasks. `Ctrl+Enter` starts or stops an instance, and `Ctrl+S` saves configuration.

---

## 系统总览 / Dashboard

系统总览是启动后的运行控制台。即使没有实例运行，也会显示系统 CPU、内存以及可用的 GPU / 显存信息；同时汇总实例、模型、引擎、下载和需要处理的问题。

Dashboard is the launch-time control surface. It shows system CPU, memory, and available GPU or VRAM signals even before an instance is running, together with instance, model, engine, download, and attention summaries.

![系统总览展示资源、实例和运行状态 / Dashboard with resources, instances, and service health](public/docs/guide/01-dashboard.png)

### 主要区域 / Main Areas

- 资源总览显示 CPU、内存、GPU 和显存读数，以及运行实例、传输和排队数量。
- 资源下方会列出可处理的问题。选择「新建实例」直接打开表单。列表支持搜索、按引擎筛选和启停。点击实例名称可查看速览与最近一分钟的速率，点击速率可进入性能监控。速览中的「查看日志」会定位到对应实例。
- “今日路由概览”按 UTC 展示请求结果。底部的“资源统计”和“近期下载”汇总本地资源与传输进展。

- Resource Overview shows CPU, RAM, GPU and VRAM readings with running instance, transfer and queue counts.
- Follow the suggested actions below the resource meters. New Instance opens the creation form. Select a name for a one-minute overview, select its rate to inspect performance, or open its logs from the detail panel.
- Today's routing summary uses UTC. Resource counts and recent downloads appear together at the bottom.

如果总览提示“未登记运行引擎”或“模型仓库为空”，先按提示按钮跳转并完成资源扫描，不要直接在实例页反复启动。

When Dashboard reports a missing engine or empty model inventory, follow the action to register the resource before retrying an instance start.

---

## 模型仓库 / Model Repository

模型仓库递归扫描本地目录，识别 GGUF 模型、分片、`mmproj` 投影器和 imatrix 文件，并从 GGUF 头读取架构、上下文长度、量化类型和能力摘要。

Model Repository recursively scans local folders for GGUF models, shards, `mmproj` projectors, and imatrix files, and reads architecture, context length, quantization, and capability metadata from GGUF headers.

![模型仓库的目录树、搜索和元信息 / Model repository tree, search, and metadata](public/docs/guide/02-model-repository.png)

### 添加和扫描目录 / Add and Scan Directories

1. 点击“添加模型目录”。
2. 选择包含一个或多个模型子目录的根目录。
3. 等待递归扫描完成；后续重新扫描会复用未变化目录的缓存。
4. 使用搜索框按文件名、架构或量化类型过滤。
5. 展开目录树查看模型、投影器和分片关系。

1. Select Add Model Directory.
2. Choose a root containing one or more model subfolders.
3. Wait for recursive scanning; later scans reuse unchanged directory results.
4. Filter by file name, architecture, or quantization.
5. Expand the tree to inspect models, projectors, and shards.

创建实例和配置参数时，“从模型仓库选择”使用同一棵目录树。搜索可以展开匹配文件所在的目录，清除搜索会恢复原来的折叠状态。点击可选文件即可填入当前字段。

The file picker in Instance Management and Configuration uses the same repository tree. Searching expands matching branches. Clearing the search restores the previous folder layout. Choose a file to fill the current field.

![浅色主题中的模型文件选择器、目录分支及当前选项 / Model picker in light mode with branches and the current selection](public/docs/guide/16-model-picker.png)

### 管理操作 / Management

- “在资源管理器中打开”定位文件。
- 删除操作会显示原生确认框；确认后从磁盘永久删除，请先确认没有实例正在使用该文件。
- 分片模型按一组展示，统计时不会把每个分片重复算作独立模型。
- 视觉模型通常需要匹配的 `mmproj`；在实例或参数页选择主模型时可自动关联同目录投影器。

- Open in Explorer or Finder locates the file.
- Delete uses a native confirmation and permanently removes the file; make sure no instance is using it.
- Sharded models are grouped and not double-counted as separate models.
- Vision models commonly need a matching `mmproj`, which can be associated from the same directory.

---

## 下载管理 / Download Manager

下载管理支持 ModelScope 和 HuggingFace，可浏览仓库文件、选择单文件或批量下载，并在应用重启后恢复队列状态。

Downloads supports ModelScope and HuggingFace repository browsing, single or batch downloads, and persistent queue restoration after an app restart.

![下载队列、传输策略和仓库浏览 / Download queue, transfer policy, and repository browser](public/docs/guide/03-download-manager.png)

顶部各项计数可以直接展开对应任务组并将焦点移到组标题。批量暂停、恢复与取消操作位于下方的批量工具栏。

Select a count to expand that group and focus its heading. Bulk pause, resume and cancel are separate controls in the toolbar below.

### 浏览与下载 / Browse and Download

1. 选择 ModelScope 或 HuggingFace。
2. 输入仓库 ID，例如 `Qwen/Qwen3-8B-GGUF`。
3. 选择保存目录并点击“浏览”。
4. 在文件列表中选择单文件下载，或批量加入队列。
5. 使用任务卡片暂停、继续、重试或取消。

1. Select ModelScope or HuggingFace.
2. Enter a repository ID such as `Qwen/Qwen3-8B-GGUF`.
3. Choose a save directory and browse the repository.
4. Download one file or enqueue a batch.
5. Pause, resume, retry, or cancel from task cards.

### 传输策略 / Transfer Policy

- 默认恢复策略为“手动”：应用重启后保留队列，由用户决定何时恢复。
- “启动时自动恢复”会在应用启动后恢复可继续的任务。
- 默认并发数为 1，可在策略面板调整；增加并发会提高带宽和磁盘压力。
- 带宽限制为 0 时不限速，可按所选单位设置全局上限。
- 低优先级节流适合边下载边推理，代价是下载时间增加。
- 服务端支持 Range 时会使用断点续传；已存在且大小匹配的文件会标记完成，避免重复下载。

- Manual resume is the default: queues persist across restarts and resume only when requested.
- Auto on launch resumes eligible tasks after startup.
- Concurrency defaults to 1 and can be raised at the cost of bandwidth and disk pressure.
- A bandwidth limit of 0 means unlimited.
- Low-priority throttling reduces interference with inference but extends download time.
- Range-capable servers support resume, and matching local files are detected to avoid duplicate downloads.

下载失败时先展开错误信息；鉴权失败检查仓库权限，空间不足清理目标磁盘，网络中断则保留任务后重试。取消任务会停止传输；删除最终文件前会确认目标路径属于该下载任务。

For failed downloads, inspect the error details. Check repository access for authorization failures, free disk space for write failures, and retry retained tasks after a network interruption.

---

## 引擎管理 / Engine Management

引擎管理扫描 `llama-server` 可执行文件，识别 CUDA、ROCm、Vulkan 或 CPU 后端，并允许多个版本并存。Windows 还支持兼容的 Gufo 引擎；创建实例时检查引擎类型，配置页会随类型切换。

Engine Management scans `llama-server` executables, detects CUDA, ROCm, Vulkan, or CPU backends, and supports multiple installed versions. Windows also recognizes compatible Gufo engines. Check the engine type when creating an instance; configuration follows that type.

![引擎扫描、后端识别和默认引擎 / Engine scanning, backend detection, and default selection](public/docs/guide/04-engine-manager.png)

### 登记引擎 / Register Engines

1. 点击“添加引擎根目录”。
2. 选择包含一个或多个 `llama-server` 构建目录的父目录。
3. 扫描后检查可执行路径和后端标签。
4. 为常用版本设置易识别名称，并设为默认引擎。

1. Select Add Engine Root.
2. Choose a parent folder containing one or more `llama-server` builds.
3. Verify executable paths and backend labels after scanning.
4. Name the common version and set it as default.

新实例优先使用默认引擎；每个实例仍可覆盖为不同版本。升级 llama.cpp 后重新扫描即可保留多个版本并逐实例切换。

New instances prefer the default engine, while each instance can override it. Rescan after a llama.cpp upgrade to keep versions side by side.

---

## 实例管理 / Instance Management

实例把模型、引擎、端口和独立参数组合成一个可启动服务。多个实例可以同时运行，但必须使用不同端口，并考虑显存和内存总量。

An instance combines a model, engine, port, and independent configuration into a runnable service. Multiple instances may run together with unique ports and sufficient memory.

![实例列表、创建入口和运行控制 / Instance list, creation, and runtime controls](public/docs/guide/05-instance-manager.png)

### 创建实例 / Create an Instance

1. 点击“创建实例”。
2. 输入实例名称。
3. 点击“从模型仓库选择”，在目录树中选择主模型。应用会尝试匹配同目录投影器，可在参数配置中核对或更换 `mmproj`。
4. 选择引擎；留空时使用默认引擎。
5. 输入端口并等待端口可用性检查。
6. 创建后进入参数配置检查详细参数。

1. Select Create Instance.
2. Enter an instance name.
3. Open the repository picker and choose the main model. The app looks for a matching projector in the same folder. Review or change the `mmproj` in Configuration.
4. Select an engine or use the default.
5. Enter a port and wait for availability validation.
6. Open Configuration to review detailed parameters.

### 运行控制 / Runtime Controls

- 启动前会生成命令、检查端口和必要路径。
- 状态列的实心“运行中”标签标记活跃进程。运行时上报进程号后，端口列会显示 PID。健康检查结果单独显示，整行底色表示当前操作对象。启动或停止期间，标签会显示相应进度。
- 在参数配置中点击“返回实例列表”，可回到之前选中的行。搜索、状态和引擎筛选会随列表恢复。若刚修改的端口或引擎使该行被隐藏，应用会清除冲突的筛选条件。
- “测试连接”使用实例鉴权设置检查健康或模型接口。
- 「生成预览」按已保存配置生成脱敏命令。修改参数时，参数配置页的预览随草稿更新。
- “打开 API 页面”会把通配监听地址转换为本机可访问地址。
- 实例管理的“生成命令”按组展示实际启动参数。已保存的引擎能力缺失或过期时，会先重新检测该引擎；无法完整检测时显示错误，不把保守模式的最小命令当作完整预览。继承的默认值不会被强行写入命令。
- 可重命名、排序或删除实例；删除前会原生确认。

- Startup generates the command and validates ports and required paths.
- The status column identifies a running process. The port column includes the PID when available. Its health check appears separately, and the row background marks the current selection. The label also shows when a start or stop is in progress.
- Choose Back to instances in Configuration to reveal the selected row again. Search, status and engine filters are restored. A filter that would hide the row after an edit is cleared.
- Test Connection checks health or model endpoints using the instance authentication settings.
- Generate preview uses the saved configuration and masks sensitive arguments. The Configuration preview follows the active draft.
- Open API maps wildcard bind hosts to a local browser address.
- In Instances, Command Preview groups actual launch arguments. If engine capability evidence is missing or stale, the manager probes the selected engine first. Incomplete detection produces an error rather than a misleading minimal command. Inherited defaults are not added to the command.
- Instances can be renamed, reordered, or deleted with confirmation.

桌面、CLI 和 MCP 使用同一套引擎选择和启动参数规则。如果启动过程中又修改了配置，新值会保留到下次启动。桌面重新连接后台服务时，会按进程身份恢复实例状态和日志连接。

The desktop, CLI and MCP share engine selection and launch argument handling. An edit made during startup is retained for the next launch. When reconnecting to the background runtime, the desktop matches each process before reattaching its status and logs.

![启动、健康检查、性能和日志诊断流程 / Start, health, performance, and log diagnosis](public/docs/guide/flow-02-start-and-diagnose.png)

启动失败时不要只重复点击启动。先看实例错误状态，再打开服务器日志检查完整命令和 stderr；常见原因是端口占用、路径不存在、后端与硬件不匹配或显存不足。

When startup fails, inspect the instance state and server logs instead of repeatedly retrying. Common causes are port conflicts, missing paths, backend mismatch, or insufficient VRAM.

---

## Qwenox 实例 / Qwenox Instances

Windows x64 的 Qwenox 适配器面向 AMD gfx1151。请先准备独立的版本化安装。MSI 仅安装管理器，引擎、模型与两套定制 API 需单独准备。

On Windows x64, use a versioned Qwenox installation for AMD gfx1151. The MSI installs the manager. Supply the engine, weights and matching Flash and 35B APIs separately.

1. 在引擎管理中添加含 `runtime.json`、`build/runtime` 和 `build/qwenox-memory-probe.exe` 的根目录。扫描并探测 Qwenox。旧的单文件入口及没有对应清单的程序不会自动启动。
2. 在实例管理中新建实例，先选 Qwenox，再从启动预设导入，或选择 GGUF 首分片或 HGN 主权重。导入只读 `data/launcher-profiles.json`，不会改写外部启动器。HGN 需要词表，按模型补齐 PLE、草稿和视觉附件。
3. 在参数配置中核对 API 模型 ID、路由别名、端口和密钥。两个端口都只监听本机。内部端口设为 0 时默认使用 API 端口减一。新实例使用独立的密钥，路由客户端仍使用路由密钥。
4. 查看显存估算。自动页池按每槽上下文乘以并发数规划，共享模式允许显式设定总容量。超预算时先缩短上下文或减少槽位。允许超预算不会绕过引擎的图片准入保护。Flash 的大窗口文本可用并不保证图片可用。
5. 校验并保存后启动。服务只有在推理进程、API、模型身份和 KV 都符合预期时才接收路由流量。实例详情显示进程、槽位、吞吐和页池数据。切换预设前先停机。同一安装一次启动一个实例，可使用多槽并发。
6. 快照、RAM 检查点和分词缓存由 Qwenox 单独管理。不要使用 llama.cpp 槽位恢复文件。仅在确认支持精确计数的接口上使用硬 token 配额。CLI 和 MCP 可用 `qwenox.profiles` 查询引擎预设，用 `qwenox.estimate` 和 `qwenox.status` 查询实例容量及实时状态。

1. Register the root containing `runtime.json`, `build/runtime` and `build/qwenox-memory-probe.exe`. Scan and probe Qwenox. Unrecognized launchers are not executed during discovery.
2. Create an instance and select Qwenox. Import a read-only profile from `data/launcher-profiles.json` or choose the first GGUF shard or HGN weights. HGN requires a tokenizer. Add the matching PLE, draft and vision files when needed.
3. Review the API model ID, public alias, ports and key. Both listeners are loopback only. Port zero selects the port immediately below the API port for the engine. New instances have a separate key. Router clients use the router key.
4. Review estimated VRAM before starting. Automatic pooling multiplies context per slot by concurrency. Shared mode sets a total limit. Prefer fewer slots or a shorter context when over budget. Vision admission still applies.
5. Validate, save and start. The router waits for both processes, the expected model and a live KV response. Check the process pair, throughput and KV slots in instance details. Stop before switching profiles. Each installation supports one active instance with multiple slots.
6. Keep Qwenox snapshots and token caches separate from llama.cpp checkpoints. Hard token quotas require a supported exact counter. CLI and MCP expose `qwenox.profiles` by engine ID and `qwenox.estimate` and `qwenox.status` by instance ID.

![Qwenox 配置与显存估算 / Qwenox configuration and VRAM estimate](public/docs/guide/17-qwenox-configuration.png)

## FastFlowLM 实例 / FastFlowLM instances

Windows x64 可直接使用独立安装的 FastFlowLM。已验证的接口基线是 FastFlowLM-GUI 1.0.17.3 配套的 flm.exe 1.0.17。其他发行版可能缺少槽位、下载进度和退出事件接口。管理器不会安装或卸载独立程序。

1. 在引擎管理页添加包含 flm.exe 的可信目录（常见位置为 C:\Program Files\flm），刷新并探测。选择 flm.exe 所在目录，不要选择 FastFlowLM.exe。使用模型仓库中的 FastFlowLM 目录查看本机可用模型。共享目录的模型写入仍由原客户端负责；管理器专用目录可单独下载、校验、更新和移除模型。
2. 创建实例时先选该引擎，再选已安装模型与空闲端口，例如 52626。保留 52625 给独立 GUI。空的模型根目录沿用引擎环境，手选时应指定包含 models 的父目录。本地模型需要已授权的根目录、包路径和模型家族。GGUF 不可直接用作 FLM 权重。
3. 配置聊天主模型及按需使用的语音、向量、决策模型。自动路由需要显式选中已安装聊天标签。用上下文 0 继承引擎默认值。高级参数按引擎实际支持范围校验。KV 落盘只在该服务运行期间有效，不提供跨重启恢复。高上下文和多个伴生模型共享设备与内存，请先用默认参数测试。
4. 在实例路由中为每项能力建立独立的公开名称并选定目标角色。例如 npu-chat 指向 chat，npu-embed 指向 embedding，npu-asr 指向 asr，npu-judge 指向 decision。使用另一个按需启动的实例接入 rerank。多条路由共用同一进程的并发额度。网关不允许任意标签换模。转写采用带 model 与 file 字段的 multipart，决策请求用 model 选择公开目标，网关移除该字段后交给固定决策引擎。
5. 只有经过统一路由的调用才纳入网关的权限和使用统计。当前 FLM 不支持管理器依赖的精确 Token 预检端点，因此硬预算 Key 不可用于这些路由。不要向不可信客户端直接开放服务。停止实例后再更新引擎；重新探测并确认实例健康。降级前先移除新增 FLM 实例及其路由，或在管理器和后台服务退出后恢复升级前备份，不要让多个版本同时写同一配置。

On Windows x64, add and probe a trusted FastFlowLM directory. Choose the CLI engine before selecting an installed tag. Use a separate loopback port from the standalone GUI. The shared catalog is for browsing; downloads and mutations use a Manager-owned store. Local packages need an authorized parent root and a model family. Define one explicit public alias per role. Chat, ASR, embedding and decision bindings can share a process. Use a rerank primary for reranking. Auto routing requires an explicit list of installed chat tags. Hard token quotas fail closed without an exact counter. Stop managed services before updating binaries. Back up settings before upgrading or downgrading.

![FastFlowLM 后端和伴生模型 / FastFlowLM backend and companion models](public/docs/guide/20-fastflowlm-configuration.png)

## Gufo 实例 / Gufo Instances

Windows 上的 Gufo 支持 Qwen4 内置 MTP 和外置 DFlash2、Flash-Next MTP / DFlash2、Qwen3.8-27B DFlash2。创建或配置 Qwen4 实例时，点击「原生 1M」可将每会话上下文设为 1,048,576 Token。Qwen4 和 Flash-Next 可选两个并发会话，上下文按每会话计。系统内存预留留空表示采用引擎原有自动预算，显式指定后预算采用预留量以上的可用内存。

Windows Gufo supports embedded Qwen4 MTP, external DFlash2 and Flash-Next MTP. Choose Native 1M when creating or configuring Qwen4 for 1,048,576 tokens per session. Flash-Next and Qwen4 support one or two sessions with a per-session context limit. Leave the RAM reserve blank for the native automatic budget.

### 创建与配置 / Create and Configure

1. 在模型仓库扫描主模型、视觉投影和需要的草稿 GGUF，在引擎管理扫描兼容的 Gufo 安装目录。
2. 创建实例时选择 Gufo 引擎，确认模型与空闲端口，再进入“配置参数”。
3. 在“模型文件”选择主模型第一分片和可选视觉投影；文件按钮使用模型仓库目录树，隐藏后续分片。缺少文件时先扫描目录，也可手工填写路径。
4. 在“服务与容量”设置 API 模型名称、上下文、最大输出 Token 数与启动等待时间。在“推测解码”选择模型家族、算法和匹配的 MTP 或 DFlash2 文件。
5. 在“思考控制”设置思考模式、推理强度、思考预算和保留思考内容；缓存和采样使用下方各自的分组。
6. 点击“预览命令”检查参数，使用“校验并保存”持久化，然后返回实例管理启动并测试连接。实例运行期间先停止，再修改配置。

Scan model assets and the Gufo installation, create an instance with that engine and a free port, then open Configuration. File buttons select the model's first shard, optional projector, MTP sidecar, or DFlash2 draft from the model repository. Service & limits controls the API model name, context, output limit, and startup timeout. Choose the matching family and speculation files, review Thinking controls, Cache, and Sampling, then preview, validate, and save. Start and test the instance from Instance Management; stop it before editing.

![Gufo 模型文件、上下文与 YaRN 设置 / Gufo model files, context and YaRN settings](public/docs/guide/12-gufo-configuration.png)

官方 Gufo 在回环地址提供免密服务。若从其他引擎继承了密钥，可在“服务与限制”中清空引擎密钥，再到统一路由设置客户端密钥。“测试连接”会核对 `/ready` 返回的模型名称与实例的 API 模型名。

Official Gufo serves locally without a native API key. Clear an inherited engine key under Service & limits and configure client keys in the unified router. Test Connection checks that `/ready` identifies the configured API model.

Gufo 的 Flash-Next 实例在“服务与容量”中提供 **启用 YaRN** 开关。选择 **384K** 会生成 `--context 393216 --enable-yarn`，选择 **512K** 会生成 `--context 524288 --enable-yarn`。输入与输出共用所选额度。也可以手动输入总长度。使用原生 262,144 Token 或更短上下文时关闭 YaRN。

For Gufo Flash-Next, choose **384K** or **512K** under **Service & limits** to set the context and enable YaRN. Input and generated output share that total. You can also enter a custom total and use **Enable YaRN**. Leave it off for the native 262,144-token context or a shorter one.

### 思考预算与缓存 / Reasoning Budget and Cache

- 思考预算为 `−1` 时不限，`0` 时不生成思考，正整数限制思考 Token 数；最大输出 Token 数仍约束思考与最终回答的总长度。旧配置默认保留 `−1`，Gufo 与 llama.cpp 的预算字段独立。
- 每个 Gufo 实例使用 Manager 数据目录中的独立缓存，可设置 RAM 缓存与磁盘缓存容量。llama.cpp 的 slot 检查点、本机资格验证和清除检查点操作不适用于 Gufo。
- 将运行中的 Gufo 实例加入统一路由后，按引擎实际能力使用 Chat Completions、Responses 或 Anthropic Messages。配置预览成功、模型加载就绪与请求推理成功是不同状态，启动后仍需测试实际请求。

A reasoning budget of `−1` is unlimited, `0` disables reasoning, and a positive integer caps reasoning tokens. The maximum output limit still includes reasoning and the final answer together. Old configurations retain `−1`, independently of the llama.cpp budget. Gufo owns a separate per-instance RAM/disk cache under Manager's data directory; llama.cpp checkpoint operations do not apply. Add a running Gufo instance to unified routing for its supported native protocols, and verify a real request after startup.

---

## 参数配置 / Parameter Configuration

本节适用于 llama.cpp 实例；Gufo 使用上一节的独立配置页。

This section applies to llama.cpp instances; Gufo uses the separate configuration described above.

参数配置按当前实例保存，覆盖模型、生成、采样、性能、上下文、网络、鉴权、缓存、推测解码和多模型路由等结构化选项。程序会读取所选 `llama-server --help` 协商实际能力。当前上游稳定版 v1.2.0 基线跟踪 270 个参数条目。实例的主机字段填写单个监听地址。

Configuration is stored per instance and covers structured options for models, generation, sampling, performance, context, networking, authentication, cache, speculative decoding, and routing. The app negotiates actual capabilities from the selected `llama-server --help`. The current stable upstream v1.2.0 baseline tracks 270 parameter entries. The host field accepts one listen address per instance.

**按引擎能力配置**。保存前先探测当前可执行文件。切换引擎时，重新确认 HIP 锁页内存选项。已保存的同一引擎设置沿用原值。不同引擎的可选参数如未获支持，会保留并提示清除。推测解码类型 `draft-dspine` 需要引擎明确声明。

- `--chat-input-special` 控制聊天输入的特殊标记。路由器的 `--service-sock` 仅供手动命令使用。
- 支持时可启用 `--cache-disk`。磁盘提示缓存按实例隔离，可能跨重启保留提示数据。它要求开启内存缓存，和 KV 检查点分开管理。`--cache-disk-max-size` 以 MiB 为单位，`--cache-disk-min-tokens` 设置最小长度。统一 KV 抢占 `--kv-unified-preempt` 在空间不足时暂停并重算新请求。
- `--moe-cache-fit` 自动补全未设置的专家缓存、加载和批次参数。RDNA Boosts 的自适应 MTP、草稿窗口、区域池及双路预填充取决于具体构建，默认继承引擎设置。双路预填充需要多设备。在推测解码中选择 draft-mtp-adaptive 后可设置起始深度和自适应最小深度。它与固定深度的 draft-mtp 互斥。
- Gufo 的 `--cache-disk-max-age` 使用 24h、7d 等时长。LoRA 与引导向量只接受已授权模型目录中的 GGUF，向量可附带比例。引擎报告相应数据时，性能页与大屏显示每个活动槽的上下文、提示缓存复用和草稿接受率。没有草稿时不显示接受率。

**Engine-specific controls.** Probe the selected binary first. Recheck the HIP pinned memory policy after changing engines. Optional flags require advertised support. Experimental disk prompt caching is per instance, needs RAM caching and may retain prompts across restarts. It is separate from KV checkpoints. Unified KV preemption, automatic MoE cache sizing and adaptive draft settings depend on the engine. Gufo adapters require authorized GGUF paths. Live slots show context usage, cache reuse and draft acceptance when available. Use `--service-sock` only in manual mode.

v1.1.0 增加了“浏览器智能体”开关 `--ui-agent`，可单独开启 Llama Chat 的浏览器工具。b13145 已默认提供浏览器工具，管理器按所选构建的帮助省略失效开关。MCP 代理访问私网地址需在手动启动命令中显式指定 `--ui-mcp-proxy-allow-private-urls` 并启用代理。推测解码新增 `draft-dflash2` 和 `draft-lilicorr`，需要匹配的草稿模型，且所选引擎须明确列出该类型。Inkling2、Inkling2 Loop、Raon1、Zaya1 和 Zonos3 按混合内存架构处理，启动时使用冷缓存。

In v1.1.0, Browser agent (`--ui-agent`) enables browser tools in Llama Chat. Builds such as b13145 now provide these by default, and Manager omits the deprecated switch. Private MCP destinations require an enabled proxy and the explicit manual option `--ui-mcp-proxy-allow-private-urls`. The new `draft-dflash2` and `draft-lilicorr` modes require a matching draft model and a selected engine that advertises the mode. Managed checkpoint recovery uses a cold start for the newly classified Inkling2, Inkling2 Loop, Raon1, Zaya1 and Zonos3 hybrid architectures.

v1.0.0 适配：主模型与草稿 KV 类型可选择 `f8_e4m3`，但所选引擎的完整能力探测必须明确列出该值；这不代表所有 GPU 后端或检查点组合已获验证。推理保留在继承状态下跟随引擎；v0.9.0 与 v1.0.0 源码均默认开启，本次仅补正旧 README 的过时说明。`--defrag-thold` / `-dt` 已移除，旧自定义命令在不支持它的引擎上会被阻止，不会自动删除配置。新增 `kimi-k31` hybrid 分类已受现有检查点限制覆盖。

The v1.0.0 adaptation adds `f8_e4m3` for target and draft KV caches only when a complete probe of the selected engine explicitly advertises it. This is not GPU backend or checkpoint qualification. Inherited reasoning preservation follows the engine. Both v0.9.0 and v1.0.0 source code default to enabled; this change corrects stale README wording. Removed `--defrag-thold` / `-dt` custom arguments are rejected by engines that do not advertise them; saved configuration is not silently rewritten. The new `kimi-k31` hybrid classification is already covered by checkpoint restrictions.

`--moe-cache-cpu-share`（0 到 1，默认 0）、`--tts-lang`、`--tts-voice` 可使用经能力检测的用户自定义参数；后两者依赖具体语音模型。在普通参数模式的「Engram 表」中选择自带表或已扫描的外置表。「其他 GGUF 附件」可从已授权的模型目录添加文件，所选引擎须支持 `--ple` 或 `--shard`。更换附件后使用新的缓存身份，磁盘检查点恢复需要匹配的新进程验证记录。HIP 兼容模式为当前推理进程设置 `GGML_CUDA_NO_PINNED=1`。`--allow-unauthenticated-tools`、`--media-allow-private-urls` 同样只允许手动命令显式填写，不会自动启用；管理器仍要求非本机监听配置 API 密钥。手动命令需自行核对所选引擎支持情况，不能使用托管检查点复用。

Use capability-checked custom arguments for `--moe-cache-cpu-share` (0 to 1, default 0), `--tts-lang` and `--tts-voice`; speech options depend on the model. In managed mode, choose a bundled or external Engram table, or add GGUF files from authorized model directories. The selected engine must support `--ple` or `--shard`. Changing attachments selects a new cache identity. Disk checkpoint reuse requires a matching fresh-process validation receipt. HIP compatibility mode sets `GGML_CUDA_NO_PINNED=1` for the inference process. `--allow-unauthenticated-tools` and `--media-allow-private-urls` also require explicit manual commands and are never added automatically; the manager still requires an API key for non-loopback listeners. Check the selected engine manually in this mode; managed checkpoint reuse is unavailable.

v1.0.0 的 `--cors-origins localhost` 表示同源，不再允许所有本机端口。`--ui-mcp-proxy` 仅代理公网 MCP 地址，默认切换为同源 CORS；它不是管理器的 stdio MCP。HTTP(S) 媒体 URL 默认拒绝私网地址。升级引擎时需核对跨端口前端、局域网图片和本地 MCP 服务的连接方式。

In v1.0.0, `--cors-origins localhost` means same-origin, not every localhost port. `--ui-mcp-proxy` only proxies public MCP destinations and defaults to same-origin CORS; it is unrelated to the manager stdio MCP. HTTP(S) media URLs reject private addresses by default. Review cross-port frontends, LAN images and local MCP connections when upgrading the engine.

v0.9.0 的参数数量保持不变，新增 Clover MoE（`clover_moe`）与 Metis 1.6（`metis16`）的混合架构分类。未经验证的混合架构仍受检查点资格限制；升级后会重新评估已有资格。下面保留旧版适配说明，便于使用不同引擎版本时核对默认行为。

v0.9.0 keeps the parameter count unchanged and adds hybrid classifications for Clover MoE (`clover_moe`) and Metis 1.6 (`metis16`). Unverified hybrid configurations remain subject to checkpoint restrictions, and persisted eligibility is reassessed after upgrading. The older-version notes below explain defaults when using different engine builds.

v0.8.0 适配：保留推理轨迹的“继承”不传入开关，遵循聊天模板默认值（v0.7.0 默认开启）；显式开启或关闭仍需模板支持。上游 llama.cpp 多模型路由可通过自定义参数 `--models-memory-margin 1024` 为每个设备保留 1024 MiB，按最近最少使用顺序卸载模型以腾出空间；默认 0 禁用，此选项不控制管理器的 API 路由器。实验性 `--connect` 和 `--connect-code CODE` 仅允许在手动命令模式使用：前者打开点对点隧道，后者指定 40 字符连接码，不指定则每次生成新码。隧道可能使本机服务可被远端访问，管理器不会自动开启；命令展示和管理接口回执会隐藏显式连接码，原始配置仍保存用户输入。托管模式会根据所选引擎的能力检测检查内存参数；手动命令不做参数能力拦截，使用隧道前需核对该引擎的 `--help`。`lfm3` 和 `deepseek41` 作为未经跨进程复用验证的混合架构，禁用受管检查点复用。

For v0.8.0, inherited reasoning preservation emits neither flag and follows the chat template default (v0.7.0 defaulted to enabled); explicit on/off still requires template support. In the upstream llama.cpp multi-model router, custom arguments such as `--models-memory-margin 1024` reserve 1024 MiB per device and unload least recently used models to make room. Zero disables this policy; it does not control the manager's API router. Experimental `--connect` and `--connect-code CODE` are restricted to manual command mode: the first opens a peer-to-peer tunnel, and the second supplies a 40-character connection code, otherwise generated on each run. A tunnel can expose a local service to remote peers and is never enabled automatically. Command displays and management responses mask explicit connection codes; the original configuration retains user input. Managed mode checks the memory flag against detected engine capabilities. Manual commands bypass parameter capability checks; verify the selected engine's `--help` before using the tunnel. Managed checkpoint reuse remains disabled for the unverified hybrid architectures `lfm3` and `deepseek41`.

v0.7.0 适配：在“硬件配置”设置 MoE 专家 GPU 缓存（`--moe-cache-mib`），在“推测解码”设置草稿物理批大小（`--spec-draft-n-ubatch`）和采样方式（`--spec-draft-sampling`）。新字段默认继承引擎；数值 0 分别表示禁用 MoE 缓存、草稿批大小跟随主模型。草稿批大小适用于草稿类或自动推测模式；采样方式仅用于 draft-simple、draft-mtp，以及 auto 选中这两种实现的情况。旧引擎不支持的显式参数会提示并阻止启动。`--cache-ram` 对 decision 模型默认禁用，保持继承即可遵循此策略。`--slot-save-path` 新增环境变量支持，显式路径优先；受管检查点仍使用管理器控制的目录。

The v0.7.0 controls add MoE expert GPU cache under Hardware, and draft physical batch size and sampling under Speculative Decoding. All inherit engine defaults until pinned. Zero disables the MoE cache or makes the draft batch follow the main model. Draft batch size applies to draft or automatic speculation; sampling applies only to draft-simple, draft-mtp, or auto when it selects either implementation. Unsupported explicit flags are reported and block startup on older engines. Inherited cache RAM respects the new decision-model default of disabled. Slot save paths now support an upstream environment variable; explicit paths take priority and managed checkpoints retain manager-controlled directories.

实例端口由管理器显式传入，新实例仍默认 8080。上游 v0.7.0 自身默认端口为 9931；手动命令省略 `--port` 时，管理器会补入参数页中的实例端口，确保监听与健康监测一致。命令中显式提供的端口优先。

The manager passes the instance port explicitly; new instances still default to 8080. Upstream v0.7.0 itself defaults to 9931. When a manual command omits `--port`, the manager appends the instance port shown on the configuration page so listening and health monitoring agree. An explicit port in the command takes priority.

![参数搜索、预设、分组和校验提示 / Configuration search, presets, groups, and validation](public/docs/guide/06-configuration.png)

### 参数视图 / Parameter Views

llama.cpp 的托管配置默认打开「全部参数」。选择「常用参数」集中编辑基础、推理和性能设置。选择「高级参数」查看当前模型和引擎可用的扩展选项、KV 缓存、推测解码、自定义参数与检查点。「已修改参数」区分未保存改动和明确指定的参数，「兼容性检查」列出校验提示和未生效的指定参数。

在任何视图搜索都会回到完整表单。按 Enter 跳到下一项，Shift+Enter 跳到上一项，Esc 清空。可通过顶部实例名称切换目标，各实例分别保留本次会话的草稿。Gufo 和 FastFlowLM 在各自的专属表单中搜索。

Managed llama.cpp configurations open in All parameters. Common groups basic, inference and performance settings. Advanced includes engine-specific options, KV cache, speculative decoding, custom arguments and checkpoints when applicable. Modified distinguishes draft changes from explicit overrides. Compatibility shows validation findings and inactive overrides.

Search returns to the full form. Enter moves forward, Shift+Enter moves back and Esc clears the search. Switching instances from the heading retains a separate draft for each instance in this session. Gufo and FastFlowLM search their own editors.

### 推荐操作 / Recommended Workflow

1. 在页面顶部确认当前实例。
2. 先使用场景预设作为起点，再按硬件调整。
3. 使用搜索框输入参数名或 CLI 标志，例如 `ctx`、`gpu-layers` 或 `api-key-file`。
4. 查看参数悬停提示和右侧活动参数摘要。
5. 点击保存并处理红、黄、蓝三级校验提示。

1. Confirm the selected instance.
2. Start from a scenario preset, then tune for the hardware.
3. Search by option name or CLI flag such as `ctx`, `gpu-layers`, or `api-key-file`.
4. Review tooltips and the active-parameter summary.
5. Save and address red, amber, or blue validation findings.

### 关键配置 / Important Settings

- 上下文越大，KV 缓存占用越高；显存紧张时优先降低上下文、批大小或 GPU 层数。
- API Key 可以直接填写，也可以通过 API Key 文件提供；健康检查、测试连接、指标读取和实例路由会使用有效密钥。
- 非本机监听会扩大访问范围，应配置鉴权并检查防火墙。
- 向量模型会锁定不适用的生成参数。
- `--spec-type` 支持从当前引擎能力生成逗号分隔的多选组合；llama.cpp 使用固定运行优先级，勾选顺序不代表执行顺序。含 `draft-*` 的组合仍需匹配的内置或外部草稿能力。
- 自定义参数会原样追加，使用前核对当前 `llama-server --help`。

- Larger context increases KV cache usage; reduce context, batch size, or GPU layers when memory is tight.
- API keys may be inline or file-based; health, connection tests, metrics, and routing use the effective key.
- Non-local binding increases exposure and should use authentication and firewall controls.
- Embedding models lock irrelevant generation options.
- `--spec-type` supports comma-separated multi-selection from the current engine's reported capabilities. llama.cpp uses a fixed runtime priority; selection order is not execution order. Any `draft-*` choice still requires compatible built-in or external draft support.
- Custom arguments are appended as entered and should be checked against the current `llama-server --help`.

### KV / Prefill 缓存检查点 / Cache Checkpoint

从托盘选择「停止实例与路由并退出」后，管理器会先等待活动请求结束。启用自动保存的实例在写入时显示当前文件大小，校验时显示当前步骤的字节数和百分比。计算校验值和复核落盘文件是两个独立步骤，进度会分别计数。请等窗口自动关闭。选择「启用后台并退出」则会验证后台接管并保留服务。

When you choose to stop instances and routing from the tray, the manager first waits for active requests. With automatic saving enabled, the dialog shows the current file size during writing. Computing the checksum and verifying the saved file each have their own byte count and percentage. Wait for the window to close. Choosing to enable background mode and exit instead verifies the handoff and keeps services running.

![校验正在保存的 KV 缓存 / Verifying saved KV cache](public/docs/guide/19-checkpoint-exit.png)

实验性 KV / Prefill Cache Checkpoint 默认关闭，适用于获得资格的本机 llama.cpp 文本生成实例。它保存已获资格的 slot 集合，而非全部 Cache RAM 历史前缀。相同模型、引擎、配置和环境下重启时，先完整恢复并验证各 slot，再开放管理器代理路由。Gufo 使用自身缓存。

The experimental KV / Prefill Cache Checkpoint is off by default for qualified local llama.cpp text-generation instances. It saves the qualified slot set rather than all historical Cache RAM prefixes. Every slot is restored and verified before manager routing opens, with matching model, engine, configuration, and environment identity. Gufo uses its own cache.

启用检查点后，在“检查点兼容性策略”选择“仅标准支持（推荐）”“允许本机验证的组合”或“强制启用（风险自负）”。第三档需确认风险并保存实例配置。它跳过兼容性验证，可能出现缓存无效、输出异常、额外磁盘占用或引擎崩溃。切回前两档时不会读取强制模式的检查点。

Select standard support, local validation, or force enable for this instance. Confirm the warning and save the configuration to use unverified checkpoints. These can cause cache misses, incorrect output, higher disk usage or crashes. Switching back keeps unverified files out of standard and locally validated restores.

| 状态 / State | 处理方式 / Action |
|---|---|
| 标准支持范围 / Standard supported scope | 按页面要求配置，资格绑定具体模型、构建和参数。 / Follow the displayed requirements for the exact model, build, and configuration. |
| 兼容候选，尚需本机验证 / Local validation required | 开启本机验证选项并运行隔离验证，通过前持久化保持禁用。 / Opt in and run isolated validation before enabling persistence. |
| 本机自检通过（实验性） / Locally validated | 仅适用于此次验证记录的机器和组合。 / Applies only to the machine and tuple recorded by the test. |
| 当前组合不支持本机验证 / Unsupported | 按资格原因调整配置，保持冷启动。 / Follow the reported reasons and use a cold start. |
| 未验证模式 · 独立存储 / Unverified | 允许试用范围外的架构、推测模式和本地投影器。文件和关键参数仍需匹配。 / Try additional architectures, speculation modes and local projectors. Files and key settings must still match. |
| 缺少检查点必需条件 / Blocked | 按提示处理缺失的接口或文件等问题。 / Address the listed missing capabilities or files. |

- 单 slot 默认要求 prompt cache、slots、idle-slot cache，以及正数或 `-1` 的 Cache RAM。多 slot 要关闭 idle-slot cache，并完整保存、恢复整组 slot。
- 本机验证面向满足条件的 Windows/ROCm 组合，可评估 1、2 或 4 个 slot。验证使用独立目录、端口和真实 GPU 推理，需预留内存与显存；仅打开开关或通过 HTTP 健康检查不会取得资格。
- 前两档的 `draft-*` 要求 target/draft context 持久化能力、正数 `ctx_checkpoints`，以及内置支持范围或本机验证凭据。强制模式也要求引擎支持所选推测方式。
- 使用完整文本 GGUF 文件集和本机受管 loopback HTTP 引擎。多模态、LoRA、RPC、向量业务、未知参数或未验证的混合架构仍可能阻止准入；具体原因以当前页面为准。
- 修改模型、运行库、配置、驱动或 `LLAMA_KV_ROWS_DISABLE` 的存在与值后，原资格可能失效。该变量即使为空或 `0` 也会禁用 KV rows；旧版未绑定此环境的凭据需重新验证。
- 启动时必须先完成全组恢复，管理器代理才开放流量。restore 发送后失败会隔离旧进程并用新进程冷启动；重建失败时保持不可路由。客户端直连实例端口不受此路由保护。
- 在实例页查看“恢复后实际缓存命中”。例如 100 / 101 表示本次 101 个输入 token 中复用了 100 个。首次和最近一次有计数的代理响应与各恢复 slot 的首次采样分开显示，不能相加。等待计数表示暂无数据，0 表示实测未命中。后续请求也可能命中进程内缓存。只有实例完全停止时才能清除检查点。

One slot normally needs prompt caching, slots, idle-slot caching, and positive or unlimited Cache RAM. Multiple slots require idle-slot caching disabled and complete-set save/restore. The Windows/ROCm validator can evaluate eligible one-, two-, or four-slot candidates using isolated directories, ports, and real GPU inference. Reserve memory before running it. In the first two policies draft modes require target/draft context persistence, positive `ctx_checkpoints`, and reviewed or locally validated evidence. After restore the instance panel shows cached tokens divided by input tokens. The first and latest measured proxy responses and the first sample per restored slot can overlap. A pending measurement differs from an explicit zero. Hits may include in-process reuse.

Receipts bind model files, runtime libraries, configuration, drivers, and environment. Changes to `LLAMA_KV_ROWS_DISABLE`, including absence versus an empty value or `0`, invalidate the recorded environment; legacy receipts must be revalidated. Failed restores require a fresh healthy process before routing. File verification and observed request reuse are separate. Checkpoint files contain prompt-derived state and are not portable conversation backups. See [检查点使用与排障 / Checkpoint guide](https://github.com/jerrydong1988/llama-server-manager/blob/master/docs/KV_CACHE_CHECKPOINT.md) and [本机验证范围 / Local qualification](https://github.com/jerrydong1988/llama-server-manager/blob/master/docs/CHECKPOINT_ADMISSION_POLICY.md) for exact requirements.

---

## 集群管理 / Cluster Management

集群管理用于发现和维护 llama.cpp RPC Worker，并把 Worker 地址写入实例的 RPC 配置。支持局域网发现、TCP 扫描、本机启动和 SSH 远程启动。

Cluster Management discovers and maintains llama.cpp RPC workers and feeds worker addresses into instance RPC configuration. It supports LAN discovery, TCP scanning, local launch, and SSH launch.

![Worker 发现、网络信息和启动方式 / Worker discovery, network details, and launch methods](public/docs/guide/07-cluster-manager.png)

### 使用步骤 / Workflow

1. 扫描局域网 Worker，或手动添加主机和端口。
2. 测试连接并检查设备、内存和在线状态。
3. 本机 Worker 可选择引擎后启动；远程 Worker 需填写 SSH 连接与远端可执行路径。
4. 在实例参数配置中选择 Worker，生成 `rpc_servers`。
5. 启动实例后从日志确认 RPC 设备已连接。

1. Scan the LAN or manually add a worker host and port.
2. Test connectivity and review device, memory, and online state.
3. Launch a local worker from an engine, or provide SSH and remote executable details.
4. Select workers in instance configuration to generate `rpc_servers`.
5. Confirm RPC devices in logs after starting the instance.

USB4 适配器信息用于识别高速直连网络，但不会替代操作系统网络配置。扫描不到 Worker 时检查同网段、防火墙、RPC 端口和远端进程。

USB4 adapter details help identify high-speed direct links but do not replace OS network configuration. Check subnet, firewall, RPC port, and remote process when discovery fails.

Worker 地址支持 IPv4、主机名和 IPv6。手动填写带端口的 IPv6 地址时使用 `[::1]:50052` 形式，避免与 IPv6 地址自身的冒号混淆。

Worker addresses support IPv4, hostnames, and IPv6. When entering an IPv6 address with a port manually, use `[::1]:50052` so the port is unambiguous.

---

## 实例路由 / Instance Routing

实例路由在同一监听地址提供 OpenAI 与 Anthropic 原生 API 格式，根据精确公开模型名把流量转发到 `llama-server`。默认监听 `127.0.0.1:11435`，并集成严格模型边界、主动健康探测、熔断、调度、并发/限流和 Prometheus 指标。

Instance Routing exposes native OpenAI and Anthropic formats on one listener, routing exact public model IDs to `llama-server` with active probes, circuit breaking, scheduling, concurrency/rate controls, and Prometheus metrics. The default listener is `127.0.0.1:11435`.

![统一端点、路由规则和后端目标 / Unified endpoint, route rules, and backend targets](public/docs/guide/08-instance-routing.png)

### 配置和启动 / Configure and Start

1. 先启动至少一个后端实例。
2. 在「路由设置」展开「监听与 API 入口」设置主机和端口。在「模型调度」选择调度策略，按需调整流量治理、健康检查和浏览器来源。
3. 在「路由与实例」添加公开模型名和目标实例。要修改已有规则，在路由表中点击对应行的对外模型名，在「编辑路由」中更换目标、调整优先级或选择「删除路由」。同名规则按行编辑，点击页首「保存」使变更生效。「测试路由」可演练当前会命中的实例。
4. 在「API Key」添加或搜索调用方，可按启用状态筛选。列表每页显示 8 个 Key。点击名称编辑权限、请求频率、并发和 Token 额度。「保存此 Key」仅提交本次密钥修改。
5. 新增或轮换密钥时，请在保存前复制原文。临时显示持续 10 秒，保存后只保留不可逆摘要。可在「使用统计」查看调用量。
6. 保存并启动路由，然后用 `/ready`、`/v1/models`、`/slots?model=<公开模型名>`、OpenAI 或 Anthropic 客户端验证。

1. Start at least one backend instance.
2. In Router settings, open Listener & API endpoints to set the host and port. Use Model scheduling for the scheduling policy and expand the traffic, health or browser origin sections as needed.
3. In Routes & instances, add a public model ID and target. To change an existing rule, select the public model name in its row. In Edit route, change the target or priority, or choose Delete route. Rules sharing a name are edited individually. Select Save in the header to apply the change, then Test route to preview target selection.
4. In API Key, search by name or filter by status. Each page shows eight keys. Select a caller to edit its permissions, rate limits, concurrency or token quotas. Save this key applies only that credential’s changes.
5. Copy newly created or rotated credentials before saving. Temporary reveal lasts ten seconds. Only a non-recoverable digest is stored. Usage statistics shows recorded traffic.
6. Start routing and validate `/ready`, `/v1/models`, `/slots?model=<public-model>`, and the native OpenAI or Anthropic client path.

「编辑路由」中的「目标」和「模型调度」中的「默认实例」按实例状态分组。运行中的实例置顶并标绿，组名旁显示数量。状态刷新时，已选的实例保持选中。

The Target and Default Instance lists group instances by status and show the count in each group. Running instances appear first in green. The selected instance stays selected when its status changes.

![实例、别名和统一 API 的请求路径 / Request path from instances and aliases to the unified API](public/docs/guide/flow-03-route-requests.png)

![API Key 分页列表与单个调用方编辑器 / API Key workspace with pagination and the selected caller](public/docs/guide/15-routing-api-keys.png)

### API 格式与 Claude Code / API Formats and Claude Code

| 客户端能力 / Client capability | 端点 / Endpoint |
|---|---|
| OpenAI 模型发现 / Model discovery | `GET /v1/models`、`GET /v1/models/:model_id` |
| OpenAI Chat Completions | `POST /v1/chat/completions` |
| OpenAI Responses | `POST /v1/responses` |
| OpenAI 输入 Token 计数 / Input token counting | `POST /v1/chat/completions/input_tokens`、`POST /v1/responses/input_tokens` |
| OpenAI Embeddings / Rerank | `POST /v1/embeddings`、`POST /v1/rerank` |
| Anthropic Messages，同步与 SSE 流式 / Messages, sync and SSE | `POST /v1/messages` |
| Anthropic 输入 Token 计数 / Input token counting | `POST /v1/messages/count_tokens` |
| 上下文与槽位发现 / Context and slots | `GET /props?model=...`、`GET /slots?model=...` |
| 存活、就绪与指标 / Liveness, readiness, metrics | `GET /live`、`GET /ready`、`GET /metrics` |

Anthropic 路径支持文本、图片、thinking、工具调用、工具结果和流式事件。工具调用要求目标实例启用 `--jinja`。Claude Code 应把 `ANTHROPIC_BASE_URL` 指向统一路由根地址（不要附加 `/v1`），并将 `ANTHROPIC_MODEL` 设为已配置的公开模型名；配置代理密钥时同时设置 `ANTHROPIC_AUTH_TOKEN`。

从 llama.cpp `b10354` 起，可在实例参数的服务扩展区域配置 `--tools-runtime`，把内置工具放入 Docker、Podman、已有容器或 SSH 目标中执行；留空时工具直接使用主机环境。该隔离能力仍为实验性功能，配置远程或容器运行时时仍需限制监听地址、CORS Origin 和 API Key。

`/v1/messages` 与 `/v1/messages/count_tokens` 必须携带 `anthropic-version: 2023-06-01`。官方 Anthropic SDK 会自动发送；自定义 HTTP 客户端缺失或发送其他版本时，路由器返回 `400 invalid_request_error`。

Anthropic routes support text, images, thinking, tool calls, tool results, and streaming events. Tool use requires `--jinja` on the target instance. Point Claude Code's `ANTHROPIC_BASE_URL` at the routing root without `/v1`, set `ANTHROPIC_MODEL` to a configured public model name, and set `ANTHROPIC_AUTH_TOKEN` when the proxy uses authentication.

Starting with llama.cpp `b10354`, configure `--tools-runtime` in the instance server-extension parameters to run built-in tools in Docker, Podman, an existing container, or an SSH target. An empty value uses the host environment. This isolation remains experimental, and remote/container runtimes still require restricted bind addresses, CORS origins, and API keys.

`/v1/messages` and `/v1/messages/count_tokens` require `anthropic-version: 2023-06-01`. Official Anthropic SDKs send it automatically; custom HTTP clients receive `400 invalid_request_error` when the header is missing or unsupported.

代理不会在 OpenAI 与 Anthropic 请求体之间互相转换；两种客户端调用各自的协议端点，但共享同一套路由规则、公开模型名和鉴权配置。`/props` 与 `/slots` 会透传必要的上下文和负载信息，同时移除模型路径、模板正文、提示词和 Token。prompt caching、服务端工具等云端专属能力不会由管理器模拟，最终能力取决于目标 `llama-server` 与模型。

`/v1/models` 会把后端运行时 `n_ctx` 同时公开为 `context_length`、`context_window` 和 vLLM 兼容的 `max_model_len`；首次探测前可使用明确的非自动 `ctx_size` 配置，故障转移目标不一致时采用安全最小值，任一目标未知时不猜测。对于 Chat Completions、Responses、Legacy Completions 和 Anthropic Messages，路由会优先调用目标原生 Token 计数接口，比较输入与最大输出之和；超出上下文时在进入推理前返回 `400`，OpenAI 使用 `context_length_exceeded`，Anthropic 使用 `invalid_request_error`。旧版目标缺少计数接口时继续转发，由目标执行最终校验，不使用字符数估算。

The proxy does not translate request bodies between OpenAI and Anthropic formats. Each client uses native endpoints while sharing exact public model IDs and authentication. `/props` and `/slots` preserve context/capacity discovery while removing paths, templates, prompts, and tokens. Cloud-only capabilities are not emulated by the manager.

`/v1/models` publishes the runtime `n_ctx` as `context_length`, `context_window`, and vLLM-compatible `max_model_len`, with an explicit non-auto `ctx_size` fallback before the first probe, the safe minimum across failover targets, and no guessed value when any target is unknown. Chat Completions, Responses, small Legacy Completions batches, and Anthropic Messages use the target's native token counter before inference; oversized requests receive an OpenAI `400 context_length_exceeded` or Anthropic `400 invalid_request_error`. Older targets without a compatible counter fail open to their own final validation rather than using an inaccurate character estimate.

完整端点、调度、错误格式、超时、权限与部署边界见[生产级模型路由器说明](https://github.com/jerrydong1988/llama-server-manager/blob/master/docs/ROUTER_API_COMPATIBILITY.md)。

### 安全与后台保活 / Security and Background Keep-Alive

- 内置路由只允许监听回环地址；远程访问必须使用提供 TLS 的可信反向代理、Tunnel、VPN 或 SSH 隧道。
- CORS Origin 只决定“哪个网页可跨域调用”，API Key 决定“谁在调用”，路由决定“公开模型名去哪个实例”；三者互相独立，不需要绑定。
- Key 不绑定某个 Origin 或某条路由；拥有“推理”权限的 Key 可调用所有已发布路由。允许的 Origin 仍须携带有效 Key，桌面与 CLI 客户端则不受 CORS 限制。
- Origin 填浏览器地址栏中的“协议 + 主机 + 端口”，不含路径，例如 `http://localhost:3000`；多个值用逗号分隔并精确匹配。
- 路由依据实际 `/health` 探测和熔断状态选择目标，网络错误、`5xx` 或 `429` 会推动后续请求切换到健康层级。
- 未开启独立后台运行时，实例与路由仍由隔离的运行时进程托管，但主程序退出后会自动停止；仅关闭窗口则仍可继续在托盘运行。
- CLI/MCP 连接不会自动启动或重启桌面宿主。MCP 初始化和工具枚举可离线完成；实际管理操作需先打开应用或显式执行 `lsm service start`。该命令启动的管理服务不显示窗口和托盘，`lsm service show --wait` 才恢复桌面界面。主动退出后，MCP 重连或工具调用不会再次唤醒宿主。
- 开启“独立后台运行时”后，退出管理界面不会中断已托管实例或统一端点，并会注册当前用户登录后的自动恢复。Windows 使用当前用户启动项，macOS 使用用户 LaunchAgent，Linux 优先使用 systemd 用户服务并在不可用时回退到 XDG Autostart；第一阶段不安装需要管理员权限的系统级服务。
- 退出应用时可以选择保持后台运行，或停止实例和路由再退出。兼容升级期间原后台保持实例、路由、日志和监控。所有实例停止且路由请求处理完毕后，新界面会切换到新版后台。遇到不兼容版本时，请等待回答完成，再停止工作负载并安排升级。
- 登录恢复使用当前图形用户会话的标准环境，不会保存临时 Shell 环境变量；依赖自定义环境变量的引擎应改用稳定的系统/用户环境设置。
- 移动便携版程序或卸载前，请先关闭“独立后台运行时”，让程序清理当前用户的登录启动项。
- 第一阶段保证正常退出管理界面后持续运行，并在当前用户再次登录时恢复；它不是机器级高可用服务。管理界面打开时会自动拉起异常退出的运行时；界面已退出后若本次运行时自身崩溃，需要重新打开管理器或重新登录。macOS/Linux 在登录启动器接管后可继续使用其失败重启策略，Windows 登录项只负责登录恢复。
- 修改未保存的路由草稿后直接启动时，应用会先保存有效配置，避免界面与后台状态不一致。

- The built-in listener is loopback-only; use a trusted TLS reverse proxy, tunnel, VPN, or SSH tunnel for remote access.
- CORS Origin answers which web page may call across origins, an API key identifies the caller, and a route maps a public model to an instance. These layers are independent and need no binding.
- A key is not bound to an origin or one route. Inference-scoped keys may call every published route; allowed browser origins still need a valid key, while desktop and CLI clients that omit `Origin` are unaffected by CORS.
- Enter only the browser address bar's scheme, host, and port, such as `http://localhost:3000`. Separate multiple exact origins with commas and omit paths.
- Active `/health` probes and circuit state drive selection; network errors, `5xx`, and `429` move subsequent traffic to a healthy tier.
- Without the independent runtime option, an isolated runtime still supervises instances and routing while the app is open, but stops them after the main process exits; closing only the window keeps the tray session alive.
- CLI/MCP connections never automatically start or restart the desktop host. MCP initialization and tool discovery work offline; management operations require opening the app or explicitly running `lsm service start`. That service creates neither a window nor a tray icon; `lsm service show --wait` restores the desktop interface. After an explicit exit, MCP reconnects and tool calls do not wake the host.
- Enabling the independent background runtime preserves managed instances and the unified endpoint after the management UI exits and registers per-user login recovery. Windows uses the current-user startup entry, macOS a user LaunchAgent, and Linux a systemd user service with XDG Autostart fallback. Phase one does not install an administrator-managed system service.
- Exit confirmation lets you keep the runtime or stop instances and routing. Compatible upgrades retain the supervisor, model processes, routed streams, logs and monitoring. The new desktop switches the supervisor once instances have stopped and requests have drained. For an incompatible update, finish outstanding requests and stop the workloads before upgrading.
- Login recovery uses the standard graphical user-session environment and does not capture temporary shell variables. Engines that depend on custom variables should use stable system or user environment settings.
- Before moving a portable installation or uninstalling, disable the independent runtime so the app can remove its per-user login entry.
- Phase one guarantees continuity after a normal UI exit and recovery at the next user login; it is not a machine-level high-availability service. The open UI relaunches a failed runtime. If a directly spawned runtime itself crashes after the UI has exited, reopen the manager or sign in again. A login-started macOS/Linux runtime can then use its launcher restart policy; the Windows login entry provides login recovery only.
- Starting with a valid unsaved draft persists it before launch.

---

## 路由使用统计 / Router Usage Statistics

在 **实例路由 → 使用统计** 中查看每个 API Key 的请求数、输入和输出 Token、缓存读取量、完整用量覆盖率、最近调用及每日趋势。可按 UTC 日期、Key、公开模型、实际实例、接口和业务类型筛选，并导出当前维度的完整汇总 CSV。日期按请求结束时间归集，最近调用时间按本地时区显示。

- 每个客户端建议使用独立 Key。改名、删除 Key 或重启实例不会删除历史归属；共享 Key 只能得到合计。直连实例、健康检查和模型发现不计入业务用量，输入计数接口需单独选择。
- 输入包括本次完整上下文；缓存命中是输入的子集。总量为输入加输出，不能再加一次缓存或思考 Token。Anthropic 输入字段会加回协议单独报告的缓存读取及创建量。
- 流式请求采集引擎最终 usage，累计事件不会重复相加。完整、部分、未知、不适用分别展示；取消、异常断流和失败可能已有消耗，缺失用量不能视为零。部分请求报告的数量也计入已报告总量。
- 完整用量覆盖率的分母为应计量的已转发请求；缓存比例只使用同时有输入和缓存计数的请求。首个有效输出不包含角色事件和心跳；流式输出正文和工具参数都可触发该时间点。计数不能用于推断实际 GPU 时间或正式计费。
- 数据保存在独立 `router-usage.db` 中，明细保留 90 天、日汇总保留 365 天。请求检索每页 50 条，支持翻页、精确 UTC 时间、结果、错误类型和关联请求 ID 筛选；这些明细筛选不改变上方汇总与导出。刷新明细后才纳入新记录。后台路由不依赖界面保持打开。统计从新版本开始，不追溯旧数据。
- 点击“查看详情”可以查看失败环节、错误代码、处理建议、实例和接口、用量来源、完整性及各项耗时，并复制诊断摘要。用响应头 `x-lsm-request-id`、`x-request-id` 或 `request-id` 查找对应请求；可用的上游请求 ID 也可精确匹配。客户端自己生成且未传给路由的 Trace ID 无法关联。
- 上下文预检预算与实际消耗分开显示。例如输入 91,675、预留输出 65,536，超过 131,072 的窗口 26,139 Token，应降低客户端输出上限或缩短历史。这类预检拒绝不计生成消耗。未执行或未成功的精确计数保持未知；未设置输出上限时，预检仅按至少 1 Token 预留，不代表引擎最终输出上限。旧记录缺少的诊断字段显示为“—”。
- 按接口查看完整用量覆盖率；写入健康信息覆盖全部调用，不随 Key 和日期筛选变化。待写入数约每 2 秒采样，写入延迟是最近成功批次中从请求完成到落盘的最大延迟。异常结束的采集会话会保留提示，表示可能存在缺口，不能据此推算准确丢失数量。正常退出会刷新记录并标记收尾；首次启用前的异常无法补记。
- 不保存提示词、回答正文或密钥。写入失败／丢失会显示历史提示；突然断电或进程崩溃仍可能丢失尚未落盘的记录。清除所选日期会清除该日期内所有 Key、模型与接口的数据，需要再次确认；运行中随后完成的新请求仍会产生新记录。

Open **Instance Routing → Usage statistics** for per-key requests, reported input/output/cache tokens, accounting coverage, recent calls and daily trends. Filters use completion dates in UTC; displayed call timestamps use your local timezone. Summaries and CSV exports cover the full selected range. Details are retained for 90 days, paginated in groups of 50, and support exact time, outcome, error category and correlated request ID filters independently of summaries. Daily summaries are retained for 365 days. View and copy a request's failure stage, safe category, suggested action and context budget. The `x-lsm-request-id` response header identifies the accounting record; response and upstream IDs can also be searched when available. Preflight budgets are separate from consumption, and a preflight rejection adds no generation tokens. Unmeasured counts and diagnostics missing from older records remain unknown. Per-endpoint coverage and global writer health expose delays and possible gaps after an abnormal recorder exit. Gap counts cannot be reconstructed. Background recording continues without the UI. Cache reads are part of input; partial or unknown usage is never assumed to be zero. Direct instance calls are excluded. No prompts, response content or API secrets are stored.

---

### Key 预算与强制额度 / Key Budgets and Hard Quotas

在 **API Key → 选择调用方 → Token 额度 → 强制 Token 额度** 设置每日／每月上限；默认均为 0（关闭）。软预算只提醒，硬额度不足会在转发前拒绝请求，返回 `token_quota_exceeded`。Chat、Responses、Messages 与 Completions 请求省略输出上限、传 `null`、`-1` 或 `-2` 时，使用该 Key 的“客户端未指定时的输出上限”（默认 32768，可修改）；自动补齐的上限会根据实际输入和剩余上下文缩小。支持 `max_tokens`、`max_completion_tokens`、`max_output_tokens`、`n_predict`、`max_new_tokens` 别名及整数字符串，统一转为接口支持的单个参数；多个有效上限取较小值，不让别名绕过预留。显式有效上限不会因默认值被降低；0 保留客户端原值；因部分引擎仍报告首个采样 Token，额度至少预留 1 个输出 Token，最终按实际报告结算。多份生成和多条 Completions prompt 仍需拆成独立请求；错误响应以 `code` 和 `param` 指明原因。无法获得可靠输入计数或额度账不可写时，请求不会转发。

硬额度使用独立 `router-quota.db`，仅记录硬额度启用期间的调用，不追溯历史；按获得预留时的 UTC 日／月归属，跨日完成仍结算原周期。使用统计中的“已结算”与“待结算／保守占用”分别显示实际结算和预留占用。完整成功响应释放多余预留；取消、断流、错误、未知用量以及崩溃遗留不自动当作零退款。清除使用统计、关闭再开启额度都不重置额度账；未结算占用不带入新周期，可通过提高相应额度继续调用。

向量与重排序最多接受 4096 条输入，按引擎公布的上下文上限乘条数保守预留，再按完整 usage 结算；即使输入很短，也可能需要较大的可预留额度。重排序按全部文档计算，不能按 `top_n` 少算。推荐使用返回 usage 的 `/v1/embeddings` 和 `documents` 格式重排序；llama.cpp 原生 `/embedding`、`/embeddings` 与 TEI `texts` 格式未返回用量时，保持未知并保留额度占用。计数接口不扣额度，直连实例不受路由额度约束。

Configure **API Key → select a caller → Token quotas → Hard token quotas**. Zero disables a limit; soft budgets remain advisory. Enabled quotas require a durable reservation before forwarding. Chat, Responses, Messages and Completions use the per-key default output cap (32768, configurable) for omitted, null, -1 or -2 limits, reduced to fit remaining context. Standard output-limit aliases, n_predict, max_new_tokens and integer strings are normalized to one supported field; conflicting finite limits use the minimum. Explicit finite limits are preserved independently of the default; zero is forwarded unchanged, with a one-token reservation floor because some engines still report a first sampled token. Multiple generations and completion prompt batches still require separate requests; errors identify code and param. Missing reliable metering or an unavailable ledger fails closed. Quota accounting starts when enabled, uses the UTC reservation period, and survives toggling limits, restarts and statistics deletion. Successful complete usage releases excess reservations; interrupted, failed or unknown usage remains held. Held tokens do not carry into a new period. Vector/rerank batches reserve the engine context bound per input (up to 4096 inputs), including documents omitted by `top_n`. Prefer formats returning usage; native embedding and TEI responses without usage retain their reservation. Count-only calls are exempt, and direct instance access is outside router enforcement.

## 性能监控 / Performance Monitoring

性能监控结合系统指标、实例指标、slots、日志时序和 SQLite 遥测，并按会话锁定生成、Embedding 或 Reranker 工作负载，展示与当前服务类型匹配的运行吞吐、历史基线和诊断建议。

Performance Monitoring combines system signals, instance metrics, slots, log timing, and SQLite telemetry. Each session is pinned to its generation, Embedding, or Reranker workload so throughput, history, and diagnostics keep the correct meaning after configuration changes.

![实例选择、资源指标、吞吐和诊断 / Instance selection, resource metrics, throughput, and diagnostics](public/docs/guide/09-performance.png)

### 查看指标 / Read the Metrics

1. 在页首选择实例。「实时概览」默认显示近 5 分钟，可切换为 1 分钟。生成实例的解码折线与预填充短柱共用时间轴，刻度分别计算。鼠标指向图表，或聚焦后用方向键、Home、End 查读采样，按 Esc 退出查读。点击 GPU 负载、显存、温度或功率可切换主图。
2. 「历史会话」按启动时间列出会话。选择一行查看该会话的均值、历史对比和最近请求。请求区默认列出最近三条，展开后点击完成时间可查看来源、任务号和错误。「硬件与诊断」显示主机读数和诊断结果，可展开推理详情。
3. 生成模型查看输出 tokens/s、提示处理速度、排队深度和忙碌槽位。
4. Embedding：输入 tokens/s、向量项/s 使用最近 60 秒工作窗口，并显示任务耗时 P50 / P95 和整段会话已完成向量项数。
5. Reranker：输入 tokens/s、文档项/s 使用最近 60 秒工作窗口，并显示任务耗时 P50 / P95 和整段会话已完成文档项数。
6. 任务日志覆盖应用内代理请求和绕过代理的直连请求，用于统计任务吞吐与耗时；代理请求统计仅覆盖经过实例路由的 HTTP 请求，并补充请求数、失败率及请求耗时。
7. 页面会分别标明日志来源和代理来源。某个来源没有可确认的数据时显示“不可用”或 `--`，不会用 `0` 冒充已测量结果；已测量时间桶内确实空闲时才显示零值。
8. 生成会话的对比基线取自最近加载的 200 次会话。在所选会话启动之前已结束，且模型路径、配置、引擎和后端相同的生成会话才参与比较。没有可比会话时不显示涨跌。向量任务的耗时 P95 来自会话分位统计，和实时平均任务耗时分别显示。

1. Select an instance at the top. Live overview opens with a five-minute window and can switch to one minute. Decode lines and prefill bars use separate scales on the same time axis. Point at the plot or focus it and use the arrow keys, Home or End to inspect samples. Escape clears the cursor. Select a host metric to view its trend.
2. Session history lists runs by start time. Select a run for its measurements, comparison and recent records. Open a completion time to inspect its source, task ID and errors. Hardware & diagnostics shows current host readings and findings, with detailed diagnostics below.
3. Generation workloads show output tokens/s, prompt processing speed, queue depth, and busy slots.
4. Embedding: input tokens/s and vector items/s over the latest 60-second work window, plus task P50/P95 latency and session-wide completed vector items.
5. Reranker: input tokens/s and document items/s over the latest 60-second work window, plus task P50/P95 latency and session-wide completed document items.
6. Task logs cover both proxied requests and direct requests that bypass the app proxy, providing task throughput and latency. Proxied request telemetry covers only HTTP traffic routed by the app and adds request count, failure rate, and request latency.
7. Log and proxy source availability are shown separately. Missing evidence is labeled unavailable or `--`, never presented as a measured zero; zero is used only for an observed idle bucket.
8. The generation baseline considers the latest 200 loaded sessions. Only earlier, completed runs matching the model path, configuration, engine and backend qualify. Without a match, no change is shown. Vector task P95 comes from the session distribution and is separate from the live mean task time.

AMD 指标优先使用 ADLX，NVIDIA 使用 NVML，无法取得 GPU 指标时会回退到系统指标。页面没有实例时不会保留上一个实例的过期实时数据。

AMD signals prefer ADLX and NVIDIA uses NVML; the app falls back to system metrics when GPU telemetry is unavailable. Stale live instance metrics are cleared when no instance is selected.

升级至 v2.9.60 后，应用会在首次打开时补齐遥测库的 Prefill 字段，原有请求和采样继续可查。早期记录缺少的计算耗时及缺采时段在图中保留为空。

On first use, v2.9.60 upgrades the telemetry database for Prefill measurements. Existing requests and samples remain available. Older records without a measured duration and intervals without samples appear as gaps.

### Prefill / Decode 双指标 / Dual Throughput

在实时概览里选择「预填充速度」可切换三种口径。

- **按请求**按完成时间画点。五分钟加权均速等于实际处理的输入 Token 总数除以这些请求的 Prefill 耗时之和。超过 300 笔时按秒合并，所有有效计时都计入。Gufo 的 HTTP 完成日志提供实际处理量和舍入速度，使用这些值反推的耗时标为 ≈。
- **实例实时**使用同一引擎进程的相邻计数器。llama.cpp 按新增输入 Token 与新增预填充计算秒数的比值显示。支持实时计数的 Gufo 每个预填充块完成后增加输入计数，管理器约每秒读取一次，按实际采样间隔计算实例吞吐。窗口覆盖该实例的所有请求，缓存复用量单列。
- **任务实时**使用 INFO 日志或槽位连续计数。短请求完成后可以在「按请求」中查看。断连、进程更换或计数器回退后重新建立基线。

Select Prefill speed in Live overview. **By request** plots completed engine work, weighted by processed tokens and phase duration across the five-minute window. Busy windows group more than 300 records by second. **Live instance** uses consecutive engine counters. llama.cpp uses the change in prefill compute seconds. Gufo counts new tokens per chunk and uses elapsed polling time across all requests, normally about one second. **Live tasks** uses consecutive log or slot observations. A ≈ marks a duration inferred from a rounded completion rate. A new process, broken sample chain or counter reset establishes a new baseline.

「硬件与诊断」的推理详情用短柱表示任务 Prefill，用折线表示 Decode。孤立样本显示为点，两图与请求活动带共用时间轴。大屏的主图显示最近五分钟的汇总吞吐，旁边列出本机 GPU 读数。

**实时解码**用最近一段时间生成的 Token 数除以该段耗时。**本次请求平均**只计算当前请求的解码阶段，排除排队和预填充。优先使用引擎计时，只有连续计数时显示带 ≈ 的估算值。多个请求同时运行时，实时速度展示实例吞吐，各请求均速分行显示。结束后显示「上次请求平均」。速度保留两位小数，单位为 tok/s。

**实时预填充**只计算新处理的输入 Token，排除缓存复用。分批提交时，短窗口内可能出现零值和峰值。从「预填充速度」进入「任务实时」可核对连续采样。进入解码后优先显示引擎给出的本次预填充均速。llama.cpp 直连时，可用任务起点、引擎时间戳和累计解码计时推算预填充均速。估算值带 ≈，计时不足时先显示已处理的 Token 数。Gufo 等待首个有效解码区间，避免首个 Token 的极短计时放大均速。

**Qwenox** 按请求关联槽位进度和 API 输出计数。展开「最近请求」中的完成时间，可查看缓存命中和实际预填充量。预填充速度只计新处理的输入。请求过短时，实时曲线可能没有足够的采样点，请查看完成记录。

![Qwenox 请求均速、缓存命中与实际预填充 / Qwenox average rate, cache hits and prefilled tokens](public/docs/guide/18-qwenox-monitoring.png)

**FastFlowLM NPU 和 GPU** 在 Windows 托管的固定单模型聊天实例上，支持输出时间戳的引擎可在流式生成期间显示实时解码速度和本次请求平均速度。直连和路由都可使用，无需开启 `logprobs`。管理器仅为这类实例的子进程请求时间戳，随读随算，不把它们写进服务器日志。空输出和部分特殊 Token 不产生时间戳，因此估算带 ≈。自动选模、多模型、非流式或未提供时间戳的版本可能只显示阶段和完成计时。

根据预填充开始到生成开始的时间，管理器对至少一秒且有明确计数的输入估算 Prefill，累加同一提示的追加批次并排除已有前缀。短提示仅显示已处理的输入量。支持的路由响应若已包含连续的逐 Token 概率记录，仍可据此估算。管理器不会自行开启该参数。请求完成后以引擎最终计时为准。

“采样中”表示尚未形成连续观测；“等待更新”表示旧样本已过期。确认两个阶段均空闲时，活动带显示“已确认空闲”；斜纹表示缺少观测，不代表服务停止。空心点是已上报部分的小计，不与完整吞吐连线。旧历史记录不补零。Embedding/Reranker 输入吞吐不混入生成实例的 Prefill。

**Gufo 任务实时速度** 优先用各槽位新增的 Token 数除以该任务对应阶段的引擎耗时增量，再汇总并发吞吐。只有计时有效时才标注「引擎计时」。显示的秒数是计算窗口，通常约 1 秒。计时缺失或回退时改用槽位观测间隔，重新建立基线。按请求完成均速和实例累计计数仍分别显示。

**llama.cpp 直连**在 `/slots` 提供与当前任务计数一致的 `timings` 时，使用引擎计时差计算近期速度，并优先显示引擎报告的本次解码均速和预填充均速。缺少计时时，近期速度按槽位计数和观测间隔计算，标为「槽位采样」。

总览、性能监控或大屏可见时，llama.cpp 和 Gufo 活跃槽位最快约每 250 毫秒采一次。响应变慢时退至 500 毫秒或暂缓加采。可分别设置管理器进程环境变量 `LSM_LLAMA_LIVE_INTERVAL_MS=500` 或 `LSM_GUFO_LIVE_INTERVAL_MS=500`，在实例停止时重启后台以限制采样频率。历史曲线仍使用约 3 秒的常规窗口，GPU 采样和 SQLite 写入周期保持不变。

In Hardware & diagnostics, inference details plot task Prefill as bars and Decode as a line. Isolated observations appear as points. The two series share a timeline with the request activity strip. The wall’s main chart shows five minutes of fleet throughput beside the host GPU readings.

**Live decode** measures recent output. **Request avg** covers the current request’s decode phase, excluding queue and prefill time. Concurrent requests have separate averages. After completion the label changes to **Last request avg**. **Live prefill** excludes cached tokens. Batched work can cause brief peaks and zeros. Direct llama.cpp connections can use task timestamps and cumulative decode timings to estimate the completed prefill phase. While timing is unavailable, the display can show the processed input count. Gufo waits for a meaningful decode interval after the first token. Rates use two decimal places in tok/s. The ≈ symbol marks estimates.

**Qwenox** matches slot progress with API output counts for each request. Select a completion time under Recent requests to see cached and newly processed input tokens. Prefill speed counts only newly processed tokens. Short requests may finish between samples, so check the completed record for timings.

**FastFlowLM NPU and GPU** can show live and average decode speed for direct and routed streaming chat without `logprobs`. On Windows, the manager requests output timestamps from supported fixed single-model chat child processes and consumes them in memory before server log storage. Silent special tokens can affect these estimates, marked ≈. Automatic model selection, multiple models, non-streaming requests and builds without timestamps may only report phases and final rates.

Prefill estimates use phase boundaries at least a second apart and new input tokens, adding chunks within a prompt and excluding previously cached prefixes. Short prompts can show processed input counts. Continuous token log probabilities already present in routed responses can also provide estimates. The manager never enables `logprobs` itself. Completed requests use engine timings.

**Gufo live tasks** use token and engine time differences for each phase before summing concurrent rates. The calculation window is typically one second. Missing or reset clocks fall back to observation intervals.

**Direct llama.cpp** uses engine time differences when `/slots` includes `timings` matching the task counters. The engine also supplies request decode and prefill averages. Without these clocks, recent rates use slot counters and observation intervals, labeled “Slot sampling”.

Visible monitoring views can sample active llama.cpp and Gufo slots about every 250 ms. Slow probes back off to 500 ms or pause. To cap the rate, set `LSM_LLAMA_LIVE_INTERVAL_MS=500` or `LSM_GUFO_LIVE_INTERVAL_MS=500` in the manager environment and restart the idle runtime. Charts retain the regular window of about three seconds. GPU sampling and SQLite writes keep their existing cadence.

---

## 监控大屏 / Monitoring Wall

监控大屏把实例、吞吐、请求压力、下载、日志和告警压缩到一页，适合持续观察，不用于修改配置。

Monitoring Wall condenses instances, throughput, request pressure, downloads, logs, and alerts into one read-only operational view.

![监控大屏的服务健康、吞吐、压力和活动 / Monitoring wall with health, throughput, pressure, and activity](public/docs/guide/10-monitoring-wall.png)

- 顶部显示时钟和在线实例数，可进入全屏或返回监控。
- 上方按实例汇总生成速度、预填充、活跃和排队请求。生成与向量任务并存时，向量与重排吞吐单列，单位为条/s。解码活跃均值和峰值来自完整上报的活跃采样点。部分上报标为小计，缺少实时帧时不将缺失的队列计成零。
- 右侧仪表展示本机 GPU 负载和显存使用率。温度、功率、CPU 和内存也来自主机采样。底部 24 小时统计分别表示该时段内启动的会话数和遥测样本中的显存峰值。
- 点击实例名可直接进入该实例的性能监控。实例较多时可手动翻页、展开全部或开启每 12 秒自动翻页。指向表格主体、聚焦实例链接或手动翻页会停止轮播。展开「运行详情」可查看告警、下载和日志。
- 实例吞吐按实例聚合，避免把同一请求或排队数重复计算。
- 下载和日志区域用于发现近期失败，不替代下载页或日志页的详细操作。
- 数据不可用时显示真实空状态或降级信息，不填充模拟指标。

- The header shows the clock and online instance count, with controls for fullscreen and returning to monitoring.
- The chart aligns decode with prefill. Vector and reranking traffic uses its own items/s subtotal. The active mean and peak use only complete active samples. Incomplete rates are labeled as subtotals, and an unknown queue stays unknown.
- GPU load and memory gauges, temperature, power, CPU and RAM reflect the host. The 24-hour totals count sessions started during the period and peak observed GPU memory.
- Select an instance name to open its monitor. For longer lists, page manually, show all or enable 12-second rotation. Pointing into the table body, focusing an instance link or paging manually stops rotation. Operational details includes alerts, downloads and logs.
- Throughput is aggregated per instance without double-counting request or queue data.
- Download and log summaries surface recent failures but do not replace detailed pages.
- Unavailable data remains an honest empty or degraded state.

---

## 服务器日志 / Server Logs

服务器日志集中显示实例 stdout / stderr、启动命令、PID、健康检查和性能时序。日志按实例写入文件，应用重启后可恢复查看。

Server Logs collects instance stdout and stderr, startup commands, PIDs, health checks, and timing output. Per-instance logs persist and can be restored after restart.

实时控制台支持按住鼠标跨屏选择并复制日志。选择期间固定当前显示内容，避免新日志或缓存轮换破坏选区；取消选择后继续显示新日志，点击“最新”恢复自动跟随。

Drag across multiple console screens to select and copy logs. Displayed entries stay fixed while selected so incoming logs and buffer eviction cannot destroy the selection. Clear the selection to show new entries, or choose Latest to resume automatic following.

![实时日志、实例筛选和自动跟随 / Live logs, instance filtering, and tail follow](public/docs/guide/11-server-logs.png)

### 使用方法 / Usage

- 选择实例或全部实例。点击顶部的错误、警告或信息计数可叠加级别筛选，再次点击可恢复全部级别。文本搜索只在选中的范围内显示匹配项。
- 自动跟随开启时保持在最新日志；向上滚动会暂停跟随，返回底部后可恢复。
- 错误、警告、就绪和性能关键词使用不同颜色。
- 清空日志会清理所选实例的完整日志。选中全部实例时会清理全部日志。级别和文本筛选只影响显示。
- 启动失败先查完整命令，再查紧随其后的 stderr。

- Select one instance or all. Select an error, warning or info count to filter that level, and select again to clear it. Text search narrows the selection.
- Tail follow stays on the newest line; scrolling up pauses it until returning to the bottom.
- Errors, warnings, readiness, and performance terms use distinct colors.
- Clear removes all entries for the selected instance, or every instance when All is selected. Level and text filters only change what is shown.
- For startup failures, inspect the full command and the following stderr lines.

常见信号：`address already in use` 表示端口冲突；模型文件打开失败表示路径或权限问题；GPU 分配失败通常需要降低 GPU 层数、上下文或批大小；健康接口暂时返回错误但模型接口可用时，连接测试会使用兼容回退判断。

Common signals include port conflicts, model path or permission errors, GPU allocation failures, and transient health endpoint errors. Connection tests can use compatible model endpoint fallback when appropriate.

---

## 后台任务 / Background Tasks

点击顶部“任务中心”或按 `Ctrl+K`，切到“后台任务”。这里显示提交到管理宿主的操作，与 CLI/MCP 共用任务 ID、状态和结果。下载传输详情和模型加载状态仍在对应资源页面查看。

- 按操作名或任务 ID 搜索，按排队、执行中、成功、失败、取消或中断筛选；选中记录查看结果、错误和可重试状态。
- 任务面板可取消排队任务。运行中的普通操作需到资源页停止或暂停；检查点隔离验证在其配置面板提供专门的取消入口。
- “删除记录”只处理已结束的单项；“清理全部已结束任务”也包括当前筛选隐藏的记录，两者均需确认。删除历史不撤销操作，排队或执行中的任务会保留。
- 任务成功表示管理操作完成；启动任务成功后还要确认模型就绪，下载入队成功后还要等待传输完成。宿主异常退出后的中断任务应先核对实际资源再重试。

Open the header's task center (`Ctrl+K`) and select Background Tasks. It shares IDs, state, and results with CLI/MCP management operations. Search or filter records and inspect results or errors. The panel cancels queued work; use the resource page for running operations, or the checkpoint configuration panel for isolated-validation cancellation. Delete individual finished records or clear all finished history, including filtered-out records, after confirmation. History deletion does not undo work. A successful start or enqueue task still requires checking model readiness or download completion.

![后台任务状态与结果 / Background task status and results](public/docs/guide/13-background-tasks.png)

---

## 存储维护 / Storage Maintenance

在左侧“存储维护”查看管理器暂存、平台缓存、崩溃转储、遥测占用、目录授权和外部输出引用。先刷新清单，再按每个分组显示的可处理数量与操作说明选择动作。

- 暂存清理会显示处理数量、跳过项和失败原因。正在使用、不安全或不满足清理条件的项目会保留。
- WebView 缓存清理安排在下次重启执行，并可取消安排；范围包括 Cookie、Local Storage、IndexedDB，可能重置界面偏好或网页登录状态。
- 撤销目录访问权只撤销管理授权。外部模型、引擎、自定义 slot 目录等输出引用用于盘点，不提供任意文件批量删除。
- 遥测整理、检查点清除和模型删除各有自己的条件与入口；清理前核对页面显示的对象和影响。

Storage Maintenance lists Manager staging files, platform caches, crash dumps, telemetry storage, directory permissions, and external output references. Refresh first and review eligible items. Cleanup reports removed, skipped, and failed items. WebView cleanup is scheduled for the next restart and includes cookies, Local Storage, and IndexedDB, which can reset UI preferences or web logins. Revoking directory access changes authorization; external references are inventory-only. Telemetry maintenance, checkpoints, and model deletion retain their own requirements and controls.

![存储清单与维护操作 / Storage inventory and maintenance](public/docs/guide/14-storage-maintenance.png)

---

## CLI 与 MCP / CLI and MCP

GUI、`lsm` CLI 和 MCP 共用本机当前账户的管理状态。管理操作前先打开桌面应用，或显式执行 `lsm service start`；该命令启动无窗口、无托盘的管理宿主。`lsm service show --wait` 可显示桌面界面。CLI/MCP 连接不会自动唤醒已退出的宿主；MCP 初始化和工具枚举可以离线完成。

GUI, the `lsm` CLI, and MCP share local management state for the current OS account. Open the desktop app or explicitly run `lsm service start` before management operations. This starts a host without a window or tray icon; `lsm service show --wait` displays the desktop. Connecting does not wake an exited host, while MCP initialization and tool discovery can work offline.

以下命令在已有兼容 `lsm` 可执行文件的终端运行；以该版本 `lsm help` 展示的操作与参数为准：

Windows 安装目录包含 `lsm.exe`。PowerShell 可在该目录使用 `.\lsm.exe`，或填写完整可执行路径；命令示例假定 `lsm` 已可从当前终端找到。使用与应用匹配的版本和数据目录。

Run these commands with a compatible `lsm` executable available; its `lsm help` output defines supported operations and arguments:

The Windows installation includes `lsm.exe`. Use `.\lsm.exe` from that directory in PowerShell, or its full path. The examples assume `lsm` is already available to the terminal. Match the app version and data directory.

```text
lsm help
lsm service status
lsm service start
lsm service show --wait
```

修改、删除和远程集群权限按客户端启动选项分别开放。操作返回任务 ID 时，可在后台任务面板追踪。后台推理运行时的保活选项与管理宿主启停分别控制；退出界面时按确认框选择保留后台或停止服务。更多接口与配置示例见[CLI/MCP 管理说明](https://github.com/jerrydong1988/llama-server-manager/blob/master/docs/agent-management-exploration.md)。

Mutation, deletion, and remote-cluster permissions are enabled separately by client startup options. Track returned task IDs in Background Tasks. Inference keep-alive and management-host lifecycle are separate controls; choose the intended background/stop action when exiting. See the linked management reference for detailed client configuration.

---

## 常见问题 / FAQ

### 为什么没有检测到引擎？ / Why is no engine detected?

进入“引擎管理”，添加包含实际 `llama-server` 可执行文件的根目录并重新扫描。若只选择了源码目录而没有构建产物，不会识别为引擎。

Add and rescan a root containing the actual `llama-server` executable. A source-only directory is not an engine.

### 为什么实例端口不可用？ / Why is the instance port unavailable?

该端口正在被其他实例或进程监听。选择新端口，或停止占用端口的进程后等待检查刷新。实例路由端口也不能与后端实例端口重复。

Another process is listening on the port. Choose another port or stop the owner. The routing listener also needs a unique port.

### 为什么实例立即进入错误状态？ / Why does an instance fail immediately?

打开服务器日志，检查启动命令后的第一条错误。依次核对模型路径、引擎路径、后端类型、端口、GPU 层数、上下文和可用内存。

Open Server Logs and inspect the first error after the startup command. Check model and engine paths, backend, port, GPU layers, context, and memory.

### API 返回未授权怎么办？ / What if the API returns unauthorized?

确认客户端使用的是实例 API Key 或实例路由的代理 API Key。若实例通过 `api_key_file` 提供密钥，检查文件存在、可读，并确认第一条非空内容正确。

Use the instance key or the routing proxy key as appropriate. For `api_key_file`, verify the file and its first non-empty line.

### 为什么非本机路由无法启动？ / Why can routing not bind publicly?

内置实例路由有意只接受 `127.0.0.1`、`localhost` 或 `::1`。请恢复回环监听，并通过本机 TLS 反向代理、Cloudflare Tunnel、VPN 或 SSH 隧道向其他设备提供服务。

The built-in router intentionally accepts loopback hosts only. Restore a loopback listener and expose it through a local TLS reverse proxy, Cloudflare Tunnel, VPN, or SSH tunnel.

### 应用重启后下载怎么办？ / What happens to downloads after restart?

队列和断点状态会保存。默认“手动”策略等待你点击恢复；选择“启动时自动恢复”后，符合条件的任务会自动继续。

Queue and partial state persist. Manual policy waits for user action; Auto on Launch resumes eligible tasks.

### 性能页为什么没有 GPU 数据？ / Why is GPU telemetry missing?

确认驱动正常并且当前平台可使用 ADLX 或 NVML。采集失败时应用会回退系统指标；这不一定表示实例未使用 GPU，应结合服务器日志确认后端加载。

Verify the driver and ADLX or NVML availability. System fallback does not by itself mean the server is not using a GPU; confirm backend loading in logs.

macOS 当前没有 ADLX 或 NVML 数据源，因此 Apple GPU/统一内存不会显示为独立显存指标；CPU、系统内存、吞吐、slots 和日志遥测仍可使用。

macOS currently has no ADLX or NVML source, so Apple GPU and unified memory are not reported as separate VRAM metrics. CPU, system memory, throughput, slots, and log telemetry remain available.

### 主配置损坏怎么办？ / What if the main configuration is corrupt?

应用会自动尝试 `instances.json.bak`。仍无法启动时，先备份整个配置目录，再检查两个 JSON 文件；不要直接删除日志、下载状态或遥测数据库来猜测修复。

The app automatically tries `instances.json.bak`. If recovery still fails, back up the full configuration directory before inspecting both JSON files.

### 应用内图片是否需要联网？ / Do in-app guide images require a network connection?

不需要。说明截图位于安装包的 `docs/guide` 资源目录中；GitHub README 和手册也引用仓库内同一批文件。

No. Guide images ship under `docs/guide` in the frontend bundle and are shared with repository documentation.

---

## 帮助与反馈 / Guide and Support

- [在线文档 / Online documentation](https://docs.cnzone.net/docs)
- [下载中心 / Download Center](https://download.cnzone.net/)
- [当前版本说明 / Release notes](https://docs.cnzone.net/release-notes)
- [GitHub Releases](https://github.com/jerrydong1988/llama-server-manager/releases/latest)
- [问题反馈 / Report an issue](https://github.com/jerrydong1988/llama-server-manager/issues)

内置手册随应用版本固定，仓库中的最新手册可能包含尚未安装的更新。反馈问题时附上应用版本、平台、引擎类型与构建、复现步骤和已脱敏日志；API Key、连接码、私有路径等敏感信息请先移除。

The bundled manual is fixed to the installed application version; the repository guide may describe updates you have not installed yet. Include the app version, platform, engine type/build, reproduction steps, and redacted logs when reporting issues. Remove API keys, connection codes, and private paths first.
