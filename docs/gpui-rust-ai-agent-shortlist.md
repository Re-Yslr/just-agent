# Rust + GPUI 的轻量、可扩展图形化 AI Agent 调研

- **调研日期**：2026-12-29
- **目标环境**：Windows 11
- **范围**：以 Rust + GPUI 为 GUI、可运行 AI 编码 Agent 的桌面项目；重点核验 Agent 运行时语言、内存口径、扩展性、Windows 可用性、许可证与成熟度。
- **范围说明**：GPUI 生态目前以编码 Agent/工作台为主。通用个人助理类项目（如 Wylde：Rust + GPUI + 本地模型）仍是公开 alpha，Windows 暂无可用安装包，因此本文按编码 Agent 评估 [43]。
- **方法**：只采用 GitHub 仓库/README、官方文档、官方发布页、issues、源码等一手来源；未在 Windows 11 实机安装或复测内存。本文的“无公开数据”均指在所列一手来源中未找到可核验数字，不代表作者从未测量。星标数为 2026-12-29 抓取 GitHub 页面所得，会变动。

> **最重要的区分**：GUI 用 Rust/GPUI，不等于 Agent 用 Rust。pi-gpui、Orbit Pi 等运行的是外部 pi（TypeScript/Node）；Quark、Holt 以及 Athas 的内置 Agent 是 Rust；Zed 也有内置 Rust Agent，但它是完整编辑器。

## 1. 结论先行

**没有同时满足“Agent 本身 Rust + 轻量低占用 + GPUI + 插件生态成熟 + Windows 11 稳定”的完美选项。** 最接近“今天就能用、GUI 占用低、扩展方便”的是 **pi-gpui**，但它的 Agent 是 pi（TypeScript/Node），且官方 74 MB 数字不含 pi/Node。若坚持 Agent 本身用 Rust：**Quark** 是最小可读的自改底稿，**Holt** 功能更全但仍属实验性；两者成熟度都不如 pi-gpui。**Athas** 是更成熟的“Rust 内置 Agent + GPUI”应用，但它其实是完整编辑器，不是轻量 Agent 单点工具。

### 三条选择路径

1. **多数人、想立刻用、重视低占用与扩展性 → pi-gpui + 已安装的 pi**
   - 适合：接受 Agent 运行时为 Node/TS；需要原生 GPUI GUI；希望用任意语言插件扩展界面，并沿用 pi 的 extensions、Skills、MCP。
   - 代价：Windows x86_64 仍是 beta、zip 未签名；官方 74 MB 仅是 GUI 自身进程，**不含 pi/Node**；没有 Windows 或含 pi/Node 的总占用公开数据。
2. **需要更完整的 pi 桌面工作台 → Orbit Pi + 已安装的 pi**
   - 适合：要 Git/review/usage/MCP/Skills/plugins 等更多内建页面，愿意自己验收内存。
   - 代价：没有官方 idle 内存基准；issue #228 报过 500 MB→1.4 GB，changelog 称已在 v0.2.29/0.2.30 修复相关扫描问题，但缺少独立复测；Agent 同样是外部 pi。
3. **硬性要求 Agent 本身是 Rust → Quark（极小自改）或 Holt（功能更全的实验版）**
   - **Quark**：Agent 与 GUI 都是 Rust，单二进制，32 MB，134 MB idle（Linux 软件渲染、整棵进程树、作者测量）；但无插件/MCP/Skills/ACP、Windows 只能从源码构建、GPL-3.0-or-later、0★。
   - **Holt**：Agent 与 GUI 都是 Rust，单进程，MCP/Skills/QuickJS 工作流、25+ providers、崩溃恢复；但 README 明确 experimental、无公开内存基准、Windows 安装包未签名、GPL-3.0（core crate MIT）、23★。

**对委托建议方向的复核**：方向基本被证据支持，但应修正三点：
- **Orbit Pi 不是“更成熟”**：它功能面更全，创建更早，但内存没有公开基准，近期还有内存增长反馈及修复记录；更适合称为“功能更全的同类备选”。
- **Quark 的 134 MB 不是 Windows 数字**：它是 Linux、无 GPU 软件渲染、整棵进程树的作者测量；不能直接当作 Windows 11 的预期占用。
- **在更偏专用工具的选项中，Athas 是把内置 Rust Agent 与 GPUI 编辑器结合得较成熟的产品，但它仍是完整编辑器**：88 MB 是 0.19.0-beta.1 在 macOS 上打开项目后的 UI 进程口径，与 pi-gpui 的 74 MB 不可直接比较；Zed 更成熟，但更偏通用完整编辑器。

> 如果你本来就需要一个完整编辑器，并接受 AGPL，Athas 可单独作为“编辑器 + 内置 Rust Agent”路线；Zed 同样是成熟的 Rust + GPUI 完整编辑器，有内置 Agent 与 ACP 外部 Agent，但第三方内存口径约 110–420 MB、且不是轻量专用 Agent [40][41][44][45]。如果只是要一个轻量 Agent 窗口，它们都功能面偏大。

## 2. 先分清：谁才是 Rust Agent

| 类别 | 项目 | 谁在运行 Agent | 说明 |
|---|---|---|---|
| GUI 是 Rust，Agent 是外部 pi/CLI | pi-gpui、Orbit Pi、Waku、Ghostex、Herdr | pi 或 Claude Code/Codex 等外部 CLI | GUI/工作台用 Rust + GPUI；Agent 仍是 Node/TS/其他 CLI。Herdr 甚至不内置 Agent，只运行终端里的 Agent。 |
| Agent 与 GUI 都是 Rust | Quark、Holt、Athas（内置 Agent） | 内置 Rust Agent | Quark/Holt 为单进程/单二进制；Athas 内置 Agent 在进程内以 ACP server 形式运行，但它同时也能接 ACP 外部 Agent。 |

- **pi** 是 Node/TypeScript 的编码 Agent：官方要求 Node.js 22.19+，提供 RPC 模式、TypeScript SDK、extensions、Skills、MCP 等 [6][7][8]。
- **pi-gpui / Orbit Pi** 都通过每会话 <code>pi --mode rpc</code> 子进程驱动 pi [1][9]；因此它们不是 Rust Agent。
- **Zed** 是完整编辑器，既有内置 Agent，也可通过 ACP 接外部 Agent；本报告把它作为“完整编辑器”对照，不属于轻量专用 Agent [40][41]。

## 3. 总对比表

| 项目（版本 / 星标） | Agent 运行时 | GUI / 架构 | 公开内存口径 | 扩展性 | Windows 11 | 许可证 / 成熟度 |
|---|---|---|---|---|---|---|
| **pi-gpui** v0.3.6 / 316★ | pi（TypeScript/Node，外部安装） | Rust + GPUI；每会话 <code>pi --mode rpc</code> 子进程 | **74 MB**：0.1.11，M1 Pro/macOS 27，无项目打开，app 自身 1 进程，10 秒后；**不含 pi/Node**（README 约 75 MB） | GUI 插件 v1（任意语言、独立进程、JSONL）；继承 pi extensions/Skills/MCP；MIT | Win10+ x64 **beta**；zip **未签名**；无安装器 | MIT；316★；2026-11 创建；更新快；Windows 仅启动过、未完整走查 |
| **Orbit Pi** v0.2.34 / 209★ | pi（TypeScript/Node，外部安装） | Rust + GPUI；每会话 pi 子进程 | **无官方 idle 基准**；#228 报 500MB→1.4GB；changelog 称 v0.2.29/0.2.30 修复大目录/会话库扫描；无独立复测 | pi Plugins/Skills/MCP 管理；未发现独立 UI 插件协议；Apache-2.0 | 官方 .exe/.zip（x64）；README 称签名发布；本次未验签 | Apache-2.0；209★；2026-09 创建；功能更全；内存需自测 |
| **Quark** v0.2.0 / 0★ | Rust（内置，7 工具） | Rust + GPUI；单二进制，Agent 与 UI 同进程 | **134 MB**：0.2.0，Linux 4C/32GB，无 GPU 软件渲染，整棵进程树，8 秒未发送，3 次中位数；脚本采 PSS/RSS 未注明取哪个 | 未提供插件/MCP/Skills/ACP；加工具/UI 需改源码；GPL-3.0-or-later | **无 Release/tag**；需 Cargo + VS Build Tools C++ 工作负载自行构建；无签名 | GPL-3.0-or-later；0★；2026-11-28 创建；单人；极早期 |
| **Holt** v0.11.3 / 23★ | Rust（内置 <code>holt-core</code>） | Rust + GPUI；单进程，内存 RPC | **无公开数据**（README/官网/发布页未找到统一基准） | MCP stdio/HTTP；Skills；QuickJS 工作流；未找到通用第三方 UI/工具插件或 ACP；GPL-3.0（core crate MIT） | x64/ARM64 Setup 或便携 ZIP；**未签名**；v0.11.3 | GPL-3.0（core MIT）；23★；2026-09 创建；明确 experimental；17 个 open issues |
| **Athas** v0.21.3 / 3,380★ | 内置 Athas Agent：Rust（进程内 ACP）；外部 Agent：CLI | Rust + GPUI 完整编辑器；内置 Agent 与 UI 同进程；外部 Agent 经 ACP | **88 MB**：0.19.0-beta.1，M4/macOS 27，打开 1,370 文件项目后 idle，UI 绘制进程（1 个）物理占用，6 秒后；**不含** git/LSP/Codex helper 等；0.21.3 无新公开数 | <code>extension.json</code> 清单 + 受限 JS 集成；MCP stdio/HTTP/SSE；ACP 外部 Agent；Skills（Athas 维护/个人设置）；公开发布需向主仓库 PR；AGPL-3.0-or-later | 稳定版 v0.21.3；Windows x64 setup.exe/MSI 等；README PowerShell 安装 | AGPL-3.0-or-later；3,380★；成熟的内置 Rust Agent + GPUI 编辑器（比 Zed 更聚焦） |
| **Zed** / 约 9.78 万★ | 内置 Zed Agent + ACP 外部 Agent（CLI） | Rust + GPUI 完整编辑器；外部 Agent 经 ACP 独立进程 | **第三方口径约 110–420 MB**（版本/测量不同；见 4.6）；无统一官方基准，不列入轻量排名 | 内置 Agent + ACP 外部 Agent；完整编辑器扩展体系；GPL-3.0-or-later + Apache-2.0 组件 | 官方支持 Windows 11 22H2+ / Windows 10 1903+；winget/安装页 | GPL-3.0-or-later（部分 Apache-2.0）；约 9.78 万★；成熟完整 IDE/编辑器，非轻量专用 Agent |

### 其他相关项目（非核心短名单）

| 项目 | 定位与关键事实 | 为什么未列入核心 |
|---|---|---|
| **Waku** 1,644★ | Rust + GPUI 原生桌面 + <code>waku-daemon</code>/<code>waku-core</code>；支持 Amp、Claude Code、Codex CLI、Cursor CLI、Fx、Grok Build、Kimi Code、OpenCode、Pi 等外部 Agent CLI；GPL-3.0；Windows 提供 Setup.exe 和便携 zip [37] | 不是内置 Rust Agent；本次未找到官方 idle 内存基准 |
| **Ghostex** 1,962★ | “Native Agents Workspace”，Rust + GPUI，20+ agents，Coordinator/Inbox/多端；MIT；最新 14.3.0（2026-12-27）提供 Windows x64/ARM64 安装包，发布说明仍提醒可能触发 SmartScreen [38][39] | 不是 Agent 本身；功能面大；本次未找到统一 idle 内存基准 |
| **Herdr** 4,432★ | Rust + GPUI 终端/Agent 工作台（<code>gpui-pre</code>），不是 Agent；布局 JSON + JS mods 高自定义；Windows 10 1803+ x64 PowerShell 安装；Apache-2.0；无官方 idle 基准，#560 报忙终端 1.9–2.7GB（维护者称 0.1.21 修复），#1953 报 mod <code>exec()</code> 输出不释放、约 +37MB/分钟 [30][31][32][33][34][35] | 不是 Agent；内存敏感场景不适合作为首选 |
| **Wu** 约 970★ | Zed fork，Rust + GPUI 编辑器；通过外部 CLI 接 Claude Code/Codex/OpenCode/Antigravity；Zed 扩展可直接用；Windows 安装包未签名；GPL-3.0-or-later；作者基准 383 MiB idle（同页 Zed 420 MiB、VS Code 744 MiB）[45] | 完整编辑器，Agent 是外部 CLI，占用高于专用 Agent |
| **FluxCode** 171★ | Rust + GPUI 编辑器 + ACP 外部 Agent（OpenCode/Claude/Codex/Gemini/Copilot）；Windows/macOS/Linux；GPL-3.0；pre-release；作者基准：无文件打开时工作集 3.2 MiB、私有提交 106.1 MiB，宣称可回收空闲 Agent 内存 [46] | v0.0.1-pre.6 极早期；Agent 外部；“3.2 MiB”不是私有提交口径 |
| **VTCode** 约 940★ | Rust Agent harness + GPUI 桌面（gpui-kit）；桌面端目前仅 macOS 15+ [47] | 对 Windows 11 不适用，因此不列入核心短名单 |

**未入选（极早期/未深挖）**：Abbiirr/autocode、hando2000/moon、Sailry 等未纳入推荐；本次没有把它们作为证据基础，也不对它们的质量下结论。

## 4. 重点候选详评

### 4.1 pi-gpui — GUI 层最贴合，但 Agent 是 pi（Node/TS）

- **语言与架构**：原生 GUI 用 Rust + GPUI；每个会话以 <code>pi --mode rpc</code> 启动用户已安装的 pi，经 stdin/stdout 交换 JSONL，应用不内嵌 pi [1][5]。pi 是 Node/TypeScript Agent，官方要求 Node.js 22.19+ [6]。因此它是“Rust GUI 的 pi 客户端”，不是 Rust Agent。
- **内存口径**：官方基准表给 **74 MB**（0.1.11，macOS 27.0.1，M1 Pro/16GB，pi 1.5.0，空 HOME 启动 6 次取后 5 次中位数，启动后 10 秒统计 app 自身进程的 physical footprint，**明确不计 pi 与 node**）[2]。README 写约 75 MB，口径为无项目打开、统计 app 自身进程 [1]。**没有 Windows 或含 pi/Node 的总内存公开数据。**
- **扩展性**：GUI 插件协议 v1：插件目录含 <code>plugin.json</code>，程序可用任意语言，作为独立进程通过 stdin/stdout JSONL 通信；可贡献命令/按钮/快捷键、pi 扩展、工具事件与实时视图 [3]。tools/commands/models/context 等 Agent 能力由 pi extension 提供 [3]。MIT 允许修改和商用 [1]。
- **Agent 生态继承**：pi 自身支持 TypeScript extensions、Skills、MCP（stdio 与 streamable HTTP）[7][8]；pi-gpui 运行现有 pi，扩展、技能、提示模板随 pi 加载 [1][5]。当前仍不显示扩展的 status line、widgets 和 window title [1]。
- **Windows 可用性**：Windows 10+ x86_64 **beta**；下载 zip 解压后运行 <code>pi-gpui.app\bin\pi-gpui.exe</code>，**未代码签名**，SmartScreen 会提示 [1]。README 称只在 Windows 10/11 启动过，尚未走遍所有面板，自更新也未针对真实发布验证 [1]。最新版 v0.3.6（2026-12-27）[4]。
- **成熟度与风险**：316★，2026-11-04 创建，发布节奏快 [1][4]。插件文档（PLUGINS.md）目前只列 macOS/Linux 插件目录；README 只明确 Windows 设置目录为 <code>%APPDATA%\pi-gpui</code>，Windows 插件目录未见明确说明，建议实测 [1][3]。**结论**：GUI 层最贴合“轻量 + 扩展”，前提是接受 Agent 为 Node/TS 的 pi，以及 Windows beta/未签名。

### 4.2 Orbit Pi — 功能更全的 pi 工作台，内存需自测

- **语言与架构**：Rust + GPUI 原生工作台；每个打开的会话启动 <code>pi --mode rpc</code> 子进程；Agent runtime 是 pi，不是 Rust；首次运行检查 pi、Node、Git [9][10]。它与终端共享 <code>~/.pi/agent/sessions/</code> [9]。
- **内存口径**：本次未找到官方 idle 或整树内存基准 [9][10]。issue #228（Windows 11，pi 1.10，main/cargo run）报告只开一个会话提问后内存从约 500 MB 持续涨到 1.4 GB；页面抓取时仍为 open [13]。官方 changelog 在 v0.2.29/0.2.30 记录修复大目录空闲扫描、整个 pi 会话库扫描导致的增长，并引用 #228 [12]。这是“有修复记录、缺独立复测”，不能当作已证实的低占用。
- **扩展性**：有 pi Plugins、Skills、MCP 管理页；可从 npm/git/本地安装 pi packages 并启停，MCP 支持全局/项目级配置 [9]。本次未找到独立于 pi 的通用 GUI 插件协议；新增界面功能预计需改 Rust 源码。Apache-2.0 允许修改和商用 [9]。
- **Windows 可用性**：v0.2.34（2026-12-25）发布 Windows x64 <code>.exe</code>（93.4 MB）和 <code>.zip</code>（38.4 MB）[11]。README 称提供签名发布与签名自动更新 [9]；本次未下载验证 Authenticode。官方安装页列出 Windows <code>.exe</code>/<code>.zip</code> [10]。
- **成熟度与风险**：209★，2026-09-03 创建，持续发版，22 个 open issues [9][11]。相比 pi-gpui，Git/review/usage/MCP/Skills/plugins 等内建工作台功能更全，但功能面更大，且没有公开内存基线。
- **结论**：适合需要更完整 pi 桌面工作台、愿意自行做内存验收的人；不能把它当成“已证明更省内存”的 pi-gpui 升级版。

### 4.3 Quark — 真正 Rust Agent + GPUI 的极小底稿

- **语言与架构**：Agent 与 GPUI GUI 都用 Rust，单二进制 32 MB；Agent core 1,337 行（不含测试）、7 个工具、UI 2,461 行，整个项目 8 个文件 [14]。内置 Agent 在应用内，不是 pi/Node 子进程 [14]。这是短名单里最明确的“Agent 本身 Rust”。
- **内存口径**：作者表给 **134 MB**（Quark 0.2.0；Linux 4 核/32GB；无 GPU、软件渲染；整棵进程树；启动后 8 秒、未发送任何内容；3 次运行中位数）[14]。<code>docs/bench.sh</code> 同时汇总 PSS 和 RSS，但 README 未说明 134 MB 取哪个指标 [17]；没有 Windows/GPU 数据，也没有模型调用后的数据。
- **扩展性**：README、安装页和架构说明只列内置 7 工具及 CLI/JSON/RPC 模式，公开文档未提供插件协议、MCP、Skills 或 ACP；增加工具或 UI 需要改 Rust 源码并重新编译 [14][15]。GPL-3.0-or-later 允许商用和修改，但分发衍生作品需履行 GPL 义务 [14]。
- **Windows 可用性**：GitHub 没有 Release 或 tag [16]；安装页 Windows 路径要求 Rust stable、Git、Visual Studio Build Tools 的 “Desktop development with C++” 工作负载，然后 <code>cargo install --git ... --locked</code> [15]。没有官方预编译安装包/签名。
- **成熟度与风险**：0★，2026-11-28 创建，v0.2.0，单一主要贡献者；极早期 [14]。“小、可读、可自改”是真实卖点，但生态和用户验证几乎为零。
- **结论**：如果硬性要求 Agent Rust、且愿意读代码和改代码，它是最小、最可读的底稿；不适合想开箱即用或靠插件扩展的人。

### 4.4 Holt — Rust Agent + GPUI，功能更全但实验性

- **语言与架构**：Rust + GPUI；单进程，UI 通过内存 RPC（ndjson）连 <code>LocalEngine + holt-core</code>；没有 daemon/CLI [18][19]。Agent 循环在 Rust <code>holt-core</code> 内，因此 Agent 本身是 Rust。
- **内存口径**：README、官网、发布页和本次检索未找到按统一口径公开的 idle/整树内存数字 [18][20][21]；不能因为“单进程”就推断内存低，必须本地实测。
- **扩展性**：提供 MCP（stdio/HTTP）、Skills（<code>.agents/skills</code>、<code>~/.agents/skills</code>、<code>~/.holt/skills</code>）、QuickJS 工作流/子代理、可插拔 web search 等 [18]。本次未在 README/ARCHITECTURE 找到通用第三方工具/UI 插件协议或 ACP 入口；新增原生工具/界面仍需改 Rust 源码（基于公开文档，不是断言绝对不存在）[18][19]。
- **Windows 可用性**：Windows x64/ARM64 提供 Setup 安装器和便携 ZIP，但 README 明确写 “currently unsigned” [18]；最新 v0.11.3（2026-12-23）[20]。可从源码构建 [18]。
- **许可证**：仓库 GPL-3.0；<code>crates/core</code>（<code>holt-core</code>）单独标注 MIT [18][19]。商用允许，但 GPL 部分分发需开源义务；混合许可下若要闭源分发，需先做法律核查。
- **成熟度与风险**：23★、17 个 open issues、主要贡献者仅 Onion-L，README 明确 experimental、会有 breaking changes [18]；功能比 Quark 丰富，但验证面小。
- **结论**：想要 Rust Agent + MCP/Skills/QuickJS、愿意做早期采用者，可试 Holt；它还不适合推荐给大多数追求稳定省心的用户。

### 4.5 Athas — Rust 内置 Agent + GPUI，但它是完整编辑器

- **语言与架构**：完整 Rust + GPUI 代码编辑器；0.19 起原生重写，内置 Athas Agent 在进程内以 ACP agent 形式运行，模型请求和文件/终端工具在 Rust 侧；外部 Agent 通过 ACP 运行 [22][23][29]。所以内置 Agent 是 Rust，外部 Agent 不是。
- **内存口径**：官方博客给 **88 MB**：0.19.0-beta.1，Apple M4/16GB/macOS 27，空 profile，打开同一个 1,370 文件 Next.js 项目后 idle；取 UI 稳定后 6 秒、绘制 UI 的进程（新 app 1 个进程）的 macOS physical footprint；不含 git、Codex helper、语言服务器等 helper [23]。0.19.0 发布说明另称打开 Rust workspace 约 120 MB；本次未找到 0.21.3 的新公开数字 [23][24]。不能和 pi-gpui 的 74 MB 直接比较。
- **扩展性**：<code>extension.json</code> 声明语言、主题、图标、数据库、agents、commands、managed tools 等；集成扩展可带受限 JavaScript 入口；明确不执行任意 VS Code 扩展代码 [25]。公开扩展目录流程是向 <code>athasdev/athas</code> 提交 PR、CI 合并后部署；Integrations 目录由 Athas 团队维护，没有第三方发布市场 [25][28]。MCP 支持 stdio/HTTP/SSE；外部 Agent 支持 ACP；Skills 在 Integrations 中为 Athas 维护的指令集，个人可在设置中定制 [26][27][28]。
- **Windows 可用性**：稳定版 v0.21.3（2026-12-14）发布 x64 <code>setup.exe</code>（28.1 MB）、x64 MSI（42.1 MB）、ARM64 安装包等；README 提供 PowerShell 安装命令 [22][24]。本次未实机验证安装/签名。
- **许可证**：AGPL-3.0-or-later；允许商用与修改，但分发或提供网络服务时需注意 AGPL 的源码提供义务；贡献者协议允许项目对较新贡献另作商业授权，不改变用户获得的 AGPL 条款 [22]。
- **成熟度与定位**：3,380★、286 forks，持续活跃；是名单中把内置 Rust Agent 与 GPUI 编辑器结合得较成熟的产品（Zed 更成熟但更通用），但本质是完整编辑器，不是轻量单点 Agent [22]。
- **结论**：适合“我本来就要一个 GPUI 编辑器，并希望 Agent 内置 Rust”的人；如果核心诉求是低占用、轻量，应优先考虑 pi-gpui 并自行实测总进程树。

### 4.6 Zed — 成熟 Rust + GPUI 编辑器，但不是轻量 Agent

- **语言与架构**：Rust + GPUI 的完整协作编辑器，2021 年创建，约 9.78 万★、约 1.2 万 forks；功能面远大于专用 Agent [40]。
- **Agent 路径**：有 Zed 托管的内置 Agent；也可通过 ACP 接外部 Agent（Claude、Codex、OpenCode、Copilot、Cursor、Pi 等）。外部 Agent 独立进程运行，通常自带运行时、认证、模型与工具配置；Zed Skills 不适用于外部 Agent 线程 [41]。
- **内存**：本次未找到官方统一基准；第三方公开数字差异较大——Lumide 的 2026-12-13 基准测得 macOS 上空窗口 109 MiB、三文件项目 164 MiB（Zed 1.32.0）；Wu 官网称 Zed 420 MiB idle [44][45]。口径、版本、项目状态不同，不能与 pi-gpui 的 74 MB 直接比较，但可说明它不是 100 MB 以下的专用 Agent；需要按整棵进程树在 Windows 11 上实测。
- **Windows**：官方支持 Windows 11 22H2+ 和 Windows 10 1903+，要求 64 位 x64/Arm64 与支持 DirectX 11 的 GPU；可用安装页或 winget [42]。
- **许可证与成熟度**：主要 GPL-3.0-or-later，部分组件 Apache-2.0；约 9.78 万★，成熟但范围是完整编辑器 [40]。
- **结论**：若你本来就想要一个 Rust + GPUI 的完整编辑器，Zed 是成熟选择；但它不是“轻量 Agent 窗口”，不符合本报告对低占用、单一 Agent 工具的优先诉求。

## 5. 为什么没有完美选项

- **“GUI 用 Rust”比“Agent 用 Rust”成熟得多**：pi-gpui、Orbit Pi、Waku、Ghostex、Herdr 的 GUI/工作台都是 Rust + GPUI，但真正执行模型循环和工具的仍是 pi/Node 或外部 CLI [1][9][30][37][38]。这些 GUI 可以很轻，但用户最终要付的是“GUI + Agent + Node/工具子进程”的总账；目前只有 pi-gpui 给出了明确排除 pi/Node 的 GUI 数字，Orbit/Waku/Ghostex 没有公开 idle 基准，Zed 只有第三方口径约 110–420 MB 的数字。
- **真正 Rust Agent 的项目太新**：Quark（2026-11-28 创建、0★）与 Holt（2026-09 创建、23★、明确 experimental）都还处于单人主导/早期阶段；一个缺插件生态和 Windows 构建包，另一个缺内存基准、Windows 包未签名且无通用插件协议 [14][18]。它们适合自改或试点，不适合被推荐为大多数人的“马上用”方案。
- **成熟度与轻量不可兼得**：Athas（3,380★）是短名单中把内置 Rust Agent 与 GPUI 编辑器结合得最紧密、且比 Zed 更聚焦的产品，但它是完整编辑器，88 MB 是项目打开后的 UI 进程口径，且 AGPL [22][23]；Zed（约 9.78 万★）更成熟，但同样是完整编辑器，第三方内存口径约 110–420 MB [40][44][45]；Herdr（4,432★）是高自定义终端工作台，却有内存增长 issue，且本身不是 Agent [30][34][35]。
- **内存数字无法横向排名**：pi-gpui 统计 app 自身进程、排除 pi/node [2]；Quark 统计整棵进程树、Linux 软件渲染 [14]；Athas 只统计绘制 UI 的进程、打开项目、macOS [23]；Orbit/Holt/Waku/Ghostex 没有统一基准；Zed 只有第三方口径（约 110–420 MB）；Herdr 的 issue 是特定负载下的增长报告。**本次没有找到任何候选在 Windows 11 上按统一口径公开的 idle 内存数字**，所以“哪个最省内存”在 Windows 上必须实测，不能靠跨平台数字下结论。
- **Windows 交付仍不统一**：pi-gpui 是 beta + 未签名 zip [1]；Holt 未签名 [18]；Quark 只能源码构建 [15]；Herdr 签名取决于发布配置 [36]；Orbit 声称签名但本次未验签 [9]；Athas 有稳定安装包但 AGPL [24]。
- **许可证不是“能不能商用”这么简单**：MIT/Apache-2.0 允许商用和修改；GPL/AGPL 也允许商用，但分发（AGPL 还包括网络使用）会触发源码与许可义务；Athas 的 CLA 只影响贡献者授权，不会把用户的 AGPL 义务变成宽松许可 [1][9][14][18][22]。这不是法律意见，商业分发前应让法务确认。

## 6. 选购/试用建议

1. **先定“轻量”的验收口径**：不要只看任务管理器里的一个进程名。建议对同一 Windows 11 机器、同一项目，记录：
   - 空闲无项目、打开真实项目、运行 30 分钟/长会话后的内存；
   - **整棵进程树**，明确包含 GUI、pi、Node、工具/LSP 等子进程；
   - 记录版本、是否 GPU 渲染、是否打开项目、统计时刻。
   否则 74 MB、134 MB、88 MB 这些数字会被误读成同一个指标。
2. **接受 Agent 为 pi（Node/TS）**：优先试 **pi-gpui 0.3.6** + pi 1.x（pi 1.12 已在 0.3.6 中测试 [4]）。重点验证：Windows SmartScreen/未签名、Windows 下插件目录与加载（PLUGINS.md 尚未明确）、扩展 status line/widgets 的缺失是否影响你，以及包含 pi/Node 的总内存。
3. **需要更完整工作台**：再试 **Orbit Pi 0.2.34**。重点验证：Windows 签名/SmartScreen、打开大目录与大 session store 后的内存、长时间空闲是否增长；不要因为功能多就默认它更省内存。
4. **硬性要求 Agent 本身 Rust**：
   - 想读源码、做最小自改 → **Quark 0.2.0**；先接受没有插件/MCP/Skills/ACP、GPL、Windows 需自建，且 134 MB 不能当 Windows 预期。
   - 想要 MCP/Skills/QuickJS/崩溃恢复 → **Holt 0.11.3**；先接受 experimental、未签名 Windows 包、无公开内存数据、GPL，并自测长期稳定性。
5. **编辑器优先**：如果本来就想要 GPUI 编辑器 + 内置 Rust Agent，**Athas 0.21.3** 比 Zed 更聚焦；Zed 更成熟但更重。但要接受 Athas 是完整编辑器、AGPL、扩展公开发布需走主仓库 PR，并在当前版本上重新测内存。
6. **不建议作为首选**：以“低内存”为首要目标时，不建议把 Herdr 当 Agent 替代品（它不是 Agent，且存在 mod 内存增长 issue [34][35]）；Waku/Ghostex 更适合“多 Agent 工作台”需求，Zed 更适合完整编辑器需求，而不是轻量单 Agent。

**一句话**：想马上用且 GUI 轻，选 pi-gpui，但请记住 Agent 是 pi（Node/TS）；想 Agent 也是 Rust，选 Quark 做自改底稿或 Holt 做早期试点，别期待它们现在就有 pi-gpui 的成熟度。

## 7. 参考来源

1. [pi-gpui — GitHub](https://github.com/bytesbay/pi-gpui)
2. [pi-gpui — BENCHMARKS.md](https://github.com/bytesbay/pi-gpui/blob/main/docs/BENCHMARKS.md)
3. [pi-gpui — PLUGINS.md](https://github.com/bytesbay/pi-gpui/blob/main/docs/PLUGINS.md)
4. [pi-gpui — Releases](https://github.com/bytesbay/pi-gpui/releases)
5. [pi-gpui — 官网](https://pi-gpui.dev/)
6. [pi — GitHub](https://github.com/earendil-works/pi)
7. [pi — MCP Servers](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/mcp.md)
8. [pi — Extensions](https://docs.earendil.com/pi/latest/extensions)
9. [Orbit Pi — GitHub](https://github.com/imrj05/orbit-pi)
10. [Orbit Pi — Install](https://orbitpi.app/docs/getting-started)
11. [Orbit Pi — Releases](https://github.com/imrj05/orbit-pi/releases)
12. [Orbit Pi — Changelog](https://orbitpi.app/changelog)
13. [Orbit Pi — issue #228](https://github.com/imrj05/orbit-pi/issues/228)
14. [Quark — GitHub](https://github.com/anxkhn/quark)
15. [Quark — Install](https://labs.anaskhan.me/quark/docs/install/)
16. [Quark — Releases](https://github.com/anxkhn/quark/releases)
17. [Quark — docs/bench.sh](https://github.com/anxkhn/quark/blob/main/docs/bench.sh)
18. [Holt — GitHub](https://github.com/Onion-L/holt)
19. [Holt — ARCHITECTURE.md](https://github.com/Onion-L/holt/blob/main/ARCHITECTURE.md)
20. [Holt — Releases](https://github.com/Onion-L/holt/releases)
21. [Holt — 官网](https://holtagent.cc/)
22. [Athas — GitHub](https://github.com/athasdev/athas)
23. [Athas — Athas is now a native app](https://athas.dev/blog/athas-on-gpui)
24. [Athas — v0.21.3 release](https://github.com/athasdev/athas/releases/tag/v0.21.3)
25. [Athas — Extensions](https://athas.dev/docs/extensions)
26. [Athas — External agents](https://athas.dev/docs/external-agents)
27. [Athas — MCP servers](https://athas.dev/docs/mcp)
28. [Athas — Integrations](https://athas.dev/docs/integrations)
29. [Athas — builtin/server.rs](https://github.com/athasdev/athas/blob/main/crates/agent_ui/src/builtin/server.rs)
30. [Herdr — GitHub](https://github.com/herdrdev/herdr-app)
31. [Herdr — Cargo.toml](https://github.com/herdrdev/herdr-app/blob/master/Cargo.toml)
32. [Herdr — defaults/AGENTS.md](https://github.com/herdrdev/herdr-app/blob/master/defaults/AGENTS.md)
33. [Herdr — Releases](https://github.com/herdrdev/herdr-app/releases)
34. [Herdr — issue #560](https://github.com/herdrdev/herdr-app/issues/560)
35. [Herdr — issue #1953](https://github.com/herdrdev/herdr-app/issues/1953)
36. [Herdr — release workflow](https://github.com/herdrdev/herdr-app/blob/master/.github/workflows/release.yml)
37. [Waku — GitHub](https://github.com/egoist/waku)
38. [Ghostex — GitHub](https://github.com/maddada/Ghostex)
39. [Ghostex — Releases](https://github.com/maddada/Ghostex/releases)
40. [Zed — GitHub](https://github.com/zed-industries/zed)
41. [Zed — External Agents](https://zed.dev/docs/ai/external-agents)
42. [Zed — Installation](https://zed.dev/docs/installation)
43. [Wylde — GitHub](https://github.com/PeopleWonder/wylde)
44. [Lumide — Benchmarks](https://lumide.dev/benchmarks)
45. [Wu — 官网](https://wu.dstrml.org/) / [GitHub](https://github.com/dstrml/wu)
46. [FluxCode — GitHub](https://github.com/MuaraAI/FluxCode) / [官网](https://fluxcode.muaraai.com/)
47. [VTCode — 桌面工作区文档](https://github.com/vinhnx/VTCode/blob/main/docs/development/desktop-workspace.md)
