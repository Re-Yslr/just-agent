# Just Agent

Just Agent 是一个纯 Rust 原生 Windows 桌面客户端（GPUI），把 **工作区 → 独立对话 → 可执行工作流地图** 放在同一个窗口里。
会话由进程内的原生内核 `just-kernel` 驱动（不再启动 Node/pi 子进程）；工作流用仓库内的确定性 `just-flow-engine` 调度，不依赖 Web、Electron、Tauri、WebView 或其它语言运行时（进程外工作流插件仍可用 Node）。

> **Rust 原生内核 · GPUI 原生界面 · 自定义节点 · 可执行工作流 · 本地优先**

## 为什么是 Just Agent

### Rust 原生，不是 Web 套壳

- **原生 Rust 内核**：`just-kernel` 直接在进程内完成流式 SSE、Agent Loop、工具调度、上下文压缩与持久化，不启动 Node/pi 子进程，也没有 IPC 桥的启动等待。
- **一个原生桌面进程**：界面、会话、SQLite、工作流引擎都在同一个 Rust 进程内，省去 Electron/Tauri/WebView 与多语言运行时的体积和启动开销。
- **本地优先**：工作区、对话、模型配置、工作流地图、Run 检查点都落在本地 SQLite；API Key 支持环境变量或 Windows 凭据管理器引用，不要求云端账号。

### GPUI 原生界面

- **GPU 加速的原生渲染**：聊天、侧栏、设置、任务时间线、工作流地图全部是 GPUI 原生组件，不是网页嵌入；滚动、拖拽、缩放与流式文本刷新都由原生帧驱动。
- **为桌面交互设计**：无边框自绘标题栏、可折叠侧栏、拖拽调整宽度、原生文件选择、系统托盘、任务栏未读角标与系统通知。
- **克制的视觉系统**：暗色/浅色主题、语义化颜色 token、减弱动效；地图点阵与节点连线按视口裁剪，空闲时不常驻重绘。

### 自定义节点，复杂工作流也能管得住

- **7 种内置节点**：Agent、Loader、Relay、Dispatch、Merge、Judge、Plugin。Agent 绑定独立对话；Loader 注入 Prompt/File/Skill/MCP 上下文；Dispatch 按目标 Agent 分发；Merge 汇合批次；Judge 输出 yes/no 条件分支。
- **真实插件节点**：`plugin.json` + 进程入口即可扩展新节点；参数按 JSON Schema 校验并生成 Inspector 表单，宿主负责生命周期与错误诊断。
- **可执行的工作流地图**：拖拽移动、端口连线、右键菜单、搜索面板、Inspector、重命名/删除/屏蔽、分组多选。
- **多选与画布操作**：左键从空白拖动框选，矩形**触碰节点即选中**，支持整组拖动、批量删除；右键拖动空白平移，右键节点打开菜单。
- **复杂编排**：首领广播、目标分发、批量汇合、条件判断、插件节点、模型可配置；运行前严格校验图结构，错误以中文诊断返回。
- **完整的 Run 生命周期**：启动、暂停（安全点）、继续、停止；节点状态、轮次、检查点、等待中的审批/追问和失败恢复都投影回地图。
- **对话与地图双向同步**：新建/重命名/删除对话自动同步 Agent 节点；Agent 与 Judge 的模型/思考强度可用弹窗选择并持久化；运行中的地图自动只读保护。
- **可恢复的持久化**：工作区地图带 revision 乐观并发控制；Run、节点 attempt、检查点、会话历史与界面偏好重启后保留。

### 不只是工作流

- **多提供商聊天**：OpenAI Chat Completions / Responses、Anthropic Messages 流式接口，模型与思考强度按会话切换。
- **完整工具链**：`bash / read / write / edit / glob / grep / skill / task / todowrite`，Windows 上强制 PowerShell 7；只读工具可并行执行。
- **原生 MCP、技能与 Hooks**：目录页统一管理技能与连接器；stdio / streamable-HTTP MCP 工具懒加载；声明式 Hook 支持审批、超时、失败策略与哈希信任。
- **子代理与任务时间线**：独立子会话、父子面包屑、并发与深度控制；任务树、讨论、周期报告和右栏时间线。
- **可测试的工程结构**：纯 Rust 状态机 + GPUI 视图分层；`cargo test --workspace` 覆盖内核、工作流引擎、UI 控制器与存储迁移，release 提供 `--self-check` 无窗口自检。

> 一句话：**Just Agent 把“聊天、Agent、工作流”做成一个原生桌面应用，而不是在浏览器里模拟一个桌面应用。**

## JA-33 更新（当前）

- **原生 Rust 内核**：`crates/just-kernel` 实现 OpenAI Chat Completions / OpenAI Responses / Anthropic Messages 流式 SSE、代理 Loop、上下文压缩与原生 transcript；HTTP 走 `just-platform-win::http_client::post_stream`。桌面应用通过 `SessionOrchestrator::new_native` + `KernelSupervisor` 运行，`--self-check` 与日常发送均不需要 Node 或 `.runtime/pi`。
- **工具归一**：复刻 OpenCode 九工具 `bash / edit / glob / grep / read / skill / task / todowrite / write`（按要求不提供 `webfetch`），`bash` 在 Windows 上强制 PowerShell 7，`task` 取代旧 `subagent`，`todowrite` 是任务时间线的扁平适配器（`todo-` 前缀节点，不触碰计划任务）。Just 专属 4 个子代理管理工具 + 5 个时间线工具拥有真实 JSON Schema 与逐工具描述；所有定义来自 `ToolSpec` 单一来源。
- **原生 MCP 运行时**：内核按目录 `runtime_mcp_tool_bindings` 懒连接 stdio / streamable-HTTP 服务器，工具名 `mcp__<server>__<tool>`；目录页“工具权限”的全局/工作区两层开关会剔除被禁工具。
- **声明式 Hooks**：内核在执行工具前后直接调用 `RuntimeHost::handle_event`（PreToolUse/PostToolUse），审批仍走既有 `ApprovalBroker` 与 `PermissionRequestHooks`。pi TS 扩展不再执行。
- **技能与连接器页**：照 `dsh-skill-mcp-panel@2.4.4` 重做为主从工作台（工作区下拉；跨工作区分组保留；无“全局/项目分层三态”导航）；技能含 Markdown 阅读/源码切换、添加/批量/迁移/删除撤销、筛选与分组管理；MCP 含就地配置、工具权限、源配置 JSON、向导/粘贴 `mcpServers` JSON/创建前草稿测试。store schema v10 新增 `mcp_tool_overrides`。
- **缺陷修复**：`@` 支持中文后直接触发与全角 `＠`、邮箱不误触；ChatView 接收外部拖入（文本/代码/目录插入 `@` 绝对路径引用，图片进附件）；右键菜单 `occlude` + 冒泡修正；侧栏“+”不再误折叠工作区；设置隐藏 Git 集成 / 工作树 / 浏览器使用，可见分类 11 项。
- **清理**：`cargo clean` 删除 53.2 GiB `target/`，移除根目录快捷方式与临时截图，恢复根图标，对比报告移至 `docs/reports/justagent-vs-opencode.html`。

> 迁移说明：`just-pi` crate 仍留在工作区供存量 legacy 集成测试构造旧 RPC 后端（`SessionOrchestrator::new`）；生产应用路径一律使用 `new_native`，不依赖 Node/pi 运行时文件。

## JA-32 集成结果（历史）

> JA-32 在 JA-31 基线上合并四路能力：① 运行时基座、声明式 Hooks 与 TS 扩展治理；② 技能发现、按项目生效的技能/MCP 目录、真实连接器与设置页重做；③ `@` / `/` 输入、手动压缩、异步子代理、会话面板与右栏五 tab；④ DSH 对齐的任务时间线、周期报告与旧任务迁移。设计见 [JA-32 总体方案](<docs/design/ja32-extension-platform.md>)，架构取舍见 [ADR 0003](<docs/adr/0003-hook-platform-and-runtime-bridge.md>) 与 [ADR 0004](<docs/adr/0004-subagents-and-task-timeline.md>)，集成验收与未测项见 [JA-32 验收文档](<docs/acceptance/32-extension-platform.md>)。

### JA-32 新增与变更

- **运行时与 Hooks**：普通聊天、工作流 Agent 与子代理共用 `just-runtime` 基座；内置 `extensions/just-runtime` 经带随机 token 的 127.0.0.1 回环桥注册 10 个宿主工具、转发 14 类生命周期事件并同步 MCP/技能/通知。声明式 Hook 读取 `hooks.json` 与受信项目 `.just/hooks.json`，支持 matcher、并发/async、超时、输出落盘与规范化 SHA-256 信任；启动审查模态可“审查/信任全部并继续/不信任并继续”，`/hooks` 打开设置中的「钩子与扩展」。TS 扩展不再自动加载，只有受信且启用的扩展显式 `-e` 传入。
- **pwsh7 强制与环境页**：Windows 上模型命令工具使用 pi 内置 `powershell`，基座传入 `--tools +powershell,-bash` 并把已验证的 PowerShell 7 目录前置到 PATH；缺失时发送前阻止并给中文提示，绝不回退 5.1 或 Git Bash。设置 →「环境」显示真实 pwsh7/Node/pi/Just 版本与命令工具状态，可保存/恢复 pwsh7 路径。
- **技能发现与连接器（MCP）**：修复固定根、用户/pi 全局根、祖先 `.agents`、自定义根与受信项目的技能发现，跟随符号链接/junction 并防环；同名技能按工作区覆盖全局，保留 `disable-model-invocation` / `user-invocable`。Just 目录是运行时权威源；`runtime_skill_bindings` / `runtime_mcp_servers` 只导出 effective 启用项。连接器本地进程实现真实握手、工具清单分页与超时清理，网络端点走 WinHTTP JSON POST/基础事件流（暂无 OAuth 登录）。设置 →「技能与插件」顶部为“技能｜连接器”两页签，支持发现/全局/项目、分组三态开关、导入、根管理、测试连接/重启及首次 pi 迁移向导；首次启动缺标志时后台扫描并让用户勾选迁移，不修改 pi 原文件。
- **`@` / `/` 输入与手动压缩**：`@` 仅弹出文件/文件夹候选（支持引号路径、目录下钻并转为绝对路径引用，不读取内容）；`/` 菜单分“指令/技能/模板”，技能按 `user_invocable` 过滤，模板扫描 pi 与受信项目 prompts，未知 `/xxx` 作为普通消息发送。内置 `/compact`（仅在空闲时手动压缩）、`/model`、`/thinking`、`/permission`、`/export`、`/restart`、`/settings`、`/hooks`、`/help`。
- **异步子代理**：`just-subagents` 提供 `subagent`、`list_agents`、`send_message`、`wait_agent`、`interrupt_agent` 五个宿主工具与 `SubagentManager`；子代理是持久化的子会话（`schema v9` 的 `subagents` 表），继承父会话模型/思考/预设/权限/技能/MCP/工作区，可配默认模型/思考、最大深度（0–3，默认 1）与并发（默认 8）。子代理内审批自动拒绝、不能提权，不进入主列表/归档/Goal/文件检查点；父停止/关闭/删除时级联关闭。完成通知经轮询注入父会话，父会话运行中暂缓注入。右栏“会话”tab 展示环境与可达子智能体，点击进入子会话，顶栏显示“父 / 子”面包屑，地图显示运行中子代理幽灵。
- **任务时间线**：每个主会话一棵持久化任务树（六态、权重、note、优先级、history），配合讨论、时间脉络与周期报告；模型工具为 `timeline_tree`、`timeline_tasks`、`timeline_pull`、`timeline_read`、`timeline_reply`。后台 60s tick 在解析到时间线总结模型、注入隔离模型运行器并取得主会话片段时生成周期报告，按活动水位跳过无活动周期，失败/跳过提示分键；右栏“时间线”tab 挂载 `TaskTimelineView`，旧任务板/旧活动时间线不再显示，旧任务数据由迁移保留。
- **设置与右栏**：设置仍为 14 个可见分类，新增「钩子与扩展」，顺序为 常规 / 外观 / 配置（含子代理子页）/ 个性化 / Git 集成 / 环境 / 工作树 / 浏览器使用 / 电脑操控 / 已归档对话 / 通知 / 技能与插件 / 钩子与扩展 / 关于；Git/工作树/浏览器使用/工作流默认项等未实装项保持诚实空态或兼容入口。右栏 `ReviewTab` 为 会话 / 审阅 / 文件 / 时间线 / 侧边对话 5 项（默认会话，审阅与侧边对话仍为占位）；上下文仅在聊天输入区圆环浮层查看，顶栏左/右面板开关与宽度/当前 tab 持久化。

### JA-31 及更早基线能力（仍有效，已按 JA-32 更新）

> JA-31 把 JA-25（会话平台/上下文/时间线/导出）、JA-26（桌面通知/任务栏）、JA-27（Markdown）、JA-28（聊天体验/会话面板）、JA-29（设置中心 14 分类）与 JA-30（Goal 目标 / DSH 式回退 / 文件检查点）接入 `just-app` 真实桌面壳。JA-31 的 API 映射与历史实测见 `docs/acceptance/31-app-integration.md`。

- **外壳**：Windows 无边框窗口（默认 1280×820，最小 960×600）+ 自绘标题栏（品牌像素标、拖拽、双击最大化、最小化/最大化(还原)/关闭）。
- **左侧栏**：固定导航（新建任务 / 插件 / MCP / Skill）+ 工作区分组（折叠、自定义中性低饱和色与 24 个 Lucide 图标、置顶、+ 新建对话）+ 会话行（运行中/等待审批/终态状态点、未读点+加粗、Pin 与归档快捷按钮）+ 底栏个性签名/设置/主题。右键菜单：工作区（设置项目目录 / 颜色 ▸ / 图标 ▸ / 复制目录 / 置顶 / 信任 / 从 Just Agent 移除…）；会话（置顶 / 重命名 / 标为未读 / 分叉会话 / 复制 Session ID / 在应用中打开 ▸ / 移动到工作区 ▸ / 归档 / 删除…）。
- **新建任务**：选择工作区或“临时工作区（建在应用数据目录，不绑定项目）”+ Agent 预设（内置/追加/默认解析），真实调用 `create_conversation_with_preset`。
- **对话视图**：`just-chat-ui::ChatView` 接入真实偏好（默认发送模式 / Enter 换行 / 智能列表 / 全屏输入 / 平滑流式 / 收藏模型）、提示词润色、附件、上下文/目标/回退状态；助手消息由 `just-markdown` 渲染 GFM（表格/任务列表等），代码块可复制；运行中在输入区上方显示“运行中发送”条，走真实 `send_with_mode`（引导 / 排队）。
- **目标与回退**：ChatView 顶部目标条（进行中/已暂停/已阻塞/已完成、轮次、暂停/继续/编辑/清空）；会话面板“更多”提供复制 Markdown、下载 Session 日志 (JSONL)、复制 Session ID、在应用中打开、重启会话进程…；回退预览模态展示轮次、目标原文、运行中警告与文件检查点 changes/skipped，可“仅回退对话”或“回退对话和文件”，确认后目标消息回填输入框。后端来自 JA-30 Goal 引擎与回退/文件检查点服务。
- **会话面板**（右栏，默认收起）：5 tabs — 会话 / 审阅 / 文件 / 时间线 / 侧边对话（任务/上下文不再占右栏标签；上下文仍可在聊天输入区圆环浮层查看）。会话页显示当前工作区/目录与可达子智能体（状态、耗时、自动折叠、点击打开、顶栏父级面包屑返回）；时间线页挂载 `TaskTimelineView`（任务、时间脉络、报告与导入导出）；审阅与侧边对话为诚实占位；右栏开关/当前 tab/宽度持久化，拖动结束保存。
- **技能与连接器目录**：固定导航入口与设置中心「技能与插件」内嵌同一个 `just-catalog-ui::CatalogView`（顶部“技能｜连接器”分段）；`AppCatalogHost` 与后台共享同一 `Catalog`，完成发现/导入/自定义根/分组三态开关/连接器增删改/真实测试连接与重启/迁移向导；`runtime_skill_bindings` / `runtime_mcp_servers` 是运行时绑定入口，目录或信任变化后关闭空闲 pi 进程使下一回合生效。
- **设置中心**：整窗 `SettingsPage` 14 个可见分类（常规 / 外观 / 配置[含子代理子页] / 个性化 / Git 集成 / 环境 / 工作树 / 浏览器使用 / 电脑操控 / 已归档对话 / 通知 / 技能与插件 / 钩子与扩展 / 关于；旧兼容变体归一化到新分类）；偏好写回保留应用自有字段（收藏模型 / 折叠工作区 / 上次选中），主题与聊天偏好热更新；环境页真实检测工具链，钩子与扩展页管理声明式 Hook/TS 扩展，“已归档对话”列出真实归档并支持打开 / 取消归档 / 删除。
- **通知与任务栏**：后台消费真实 `SessionEvent` — 回合完成/失败、权限审批、追问或等待；按设置页偏好触发真实合成音（可试听）、系统通知、任务栏闪烁与未读角标；当前会话在前台时不标未读；前台切换清除闪烁并刷新角标；点击系统通知可激活并切到对应会话。
- **启动恢复与持久化**：上次工作区/会话、折叠工作区、收藏模型、个性签名、全部设置偏好与已归档列表均持久化在本地 SQLite；启动按 `restore_last_session` / `new_conversation` 恢复。
- **工作流地图与运行控制**（JA-12/24 保留）：`对话 | 地图` 切换；新建/移动/连接/重命名/删除节点与边、Inspector、右键、Bind Conversation；启动/暂停/继续/停止、真实 Run 状态/轮次/诊断、插件进程、地图↔对话同步与 optimistic revision 全部保留。

## 早期实现记录（JA-12 / JA-24 交付原文；部分界面已被 JA-31 更新，以上节与验收文档为准）

- **外壳与标题栏（JA-24 UI 打磨）**：Windows 无边框窗口 + 自绘标题栏（左侧品牌像素标、可拖拽区域、双击最大化、右侧最小化/最大化(还原)/关闭；保留窗口缩放与 960×600 最小尺寸，不再显示系统紫色标题栏）。侧栏底部改为一条紧凑工具行（设置/主题小图标按钮 + 右侧安静的状态说明），原先全宽的“主题：深色”和“设置”大块已移除；`Ctrl+Shift+L` 与 设置 → 外观 仍可切换主题。
- **主题与品牌（JA-24）**：暗色重做为分层中性 graphite（背景 #191919 / 侧栏 #151515 / 面板 #212121 / elevated #282828 / 边框 #303030 / 输入 #1B1B1B），以细边线、静态极轻渐变、阴影与地图点阵做层次；浅色改为暖瓷暖灰（背景 #F2F0EB、面板 #FBFAF7），不再是死白。强调色只用黑白灰及相近中性色，低饱和 danger 只用于真实错误/破坏性操作。图标分两套：exe/任务栏/窗口图标用白底 `Just.png`（256 PNG + 多尺寸 ICO，`crates/just-app/build.rs` 调用 Windows SDK `rc.exe` 嵌入资源 id 1，缺 rc 时给出 warning 并跳过）；应用内标题栏、侧栏品牌与空态用透明底 `Just-a.png` 的 9×9 像素表按整格绘制（`crates/just-ui/src/brand_pixels.rs`，不拉伸模糊）。
- **左侧栏**：本地工作区（目录、信任状态、创建/切换）、对话列表（新建、重命名、置顶、归档、删除）；Agent 对话显示“首领”和真实 Run 节点状态徽标。
- **顶栏模式切换**：`对话 | 地图`。切换、设置、审阅、模态与侧栏挂载使用细微的一次性淡入/上浮转场；开启“减弱动效”后直接进入终态、不排帧。
- **对话视图**：嵌入 `just-chat-ui::ChatView`，流式正文/思考/工具卡/审批与真实的 `SessionOrchestrator` 会话。工作流运行期间，参与当前 Run 的对话输入被只读遮罩覆盖，底部显示真实等待交互（审批/选择/确认/输入）。
- **工作流地图**：嵌入 `just-flow-ui::WorkflowMapView`。支持新建/移动/连接/重命名/删除节点与边、Inspector、右键菜单、Bind Conversation、模型/思考强度投影（只写会话元数据，绝不写图）。
- **真实运行控制**：启动（说明 + 最大轮次，默认 32 轮）、暂停（安全点）、继续、停止（立即取消活动 pi 回合，并在宽限后关闭参与会话以释放 pi 子进程）；工具栏显示真实 Run 状态/轮次/原因、校验诊断、插件诊断；地图在活动 Run 期间只读。
- **设置中心**：整窗嵌入 `SettingsPage`。模型、提供商、提示词预设、权限与 allowlist 通过 `SettingsService` 写 SQLite；通用/外观偏好（主题、字号、密度、reduce_motion 等）经宿主回调持久化到 `app_settings`；“其他”分类挂载真实的电脑操作设置（默认关闭，默认禁止系统输入，可持久化授权与开关）。
- **审阅 / 工作台**（历史记录）：JA-31 时右侧审阅面板的「任务」「时间线」接入旧 `TaskBoard` 与活动时间线；JA-32 起旧任务 tab 已由任务时间线与五 tab 布局替换，旧任务板代码保留但不再挂载。
- **地图 ↔ 对话同步**：每个主对话自动对应一个 Agent 节点；重命名会同步节点名与 Dispatch targets；删除对话会移除节点/边并补选首领；新建对话自动生成唯一节点。活动 Run 期间新增/重命名/删除对话等会改图的修改被拒绝，停止后恢复。
- **持久化**：每个工作区一张地图（optimistic revision）；Run、节点状态、轮次、检查点、会话与偏好都在本地 SQLite；关闭后重启保留。

## 构建与运行

### 前置条件

- Windows x64；Rust 工具链见 `rust-toolchain.toml`（需要 1.85+）。
- 聊天/模型调用只需要在设置中配置可用的提供商与模型（API Key 可用环境变量或 Windows 凭据管理器引用）；不再需要 Node 或 `.runtime/pi`。
- 仅进程外工作流插件与 legacy 测试 fixture 需要 Node（验收环境为 Node 24）。
- PowerShell 7（`pwsh`）是模型命令工具与声明式 Hook 的必需前置：Windows 发送前会预检并阻止缺失，绝不回退 PowerShell 5.1 或 Git Bash；一次性验收脚本同样需要 `pwsh`。

### 常用命令

```powershell
# 运行桌面应用
cargo run -p just-app -- --theme dark

# 指定数据目录与工作流插件目录
cargo run -p just-app -- --data-dir D:\JustData --plugins-dir examples\workflow-plugins

# 无窗口自检（主题 token、默认状态、空态文案、聊天纯模型）
cargo run -p just-app -- --self-check

# 全量验收（fmt/check/clippy/workspace tests/release/E2E/自检/GUI smoke）
pwsh -NoProfile -File scripts/acceptance.ps1
```

`--theme` 支持 `dark`（默认）、`light`、`smoke`（每 1.5 秒切换，仅用于动效观察）。`--self-check` 不创建窗口。

### 环境变量

- `JUST_AGENT_PLUGIN_DIR`：工作流插件目录；命令行 `--plugins-dir` 优先，默认 `<data-dir>/plugins`。
- `JUST_AGENT_FLOW_TOOLS_EXTENSION`：进程外工作流工具的覆盖路径。
- `JUST_RUNTIME_EXTENSION`：legacy pi 运行桥接扩展路径（原生内核不使用）。

## 数据目录

默认数据目录为 `%LOCALAPPDATA%/Just`（可用 `--data-dir` 覆盖）：

- `just-agent.sqlite`：schema v10 — 工作区、对话元数据、消息、地图（每工作区一张，带 revision）、Run/轮次/检查点、会话记录、模型/提供商/提示词/权限、`subagents`、`task_timeline`（任务/讨论/报告/旧任务迁移）、能力目录、`mcp_tool_overrides`（连接器工具级权限）、`app_settings`（含 `just-app.ui.preferences`、`just-app.computer-use`、Hooks/扩展信任与运行时开关）。
- `sessions/`：原生内核的每对话会话记录（`session-<hex>.jsonl`）与提示词文件。
- `bridge/`：工作流桥接 IPC 临时文件与 Loader overlay（技能/MCP 配置，只在该次运行上下文生效）。
- `plugins/`：工作流插件目录；每个子目录放一个 `plugin.json` 与其入口脚本。
- `skills/`：应用技能库（用户导入的技能）；此外会扫描应用内置技能、pi/智能体全局技能、自定义根、祖先 `.agents`（受信项目）以及受信项目的 `.agents` / `.pi` 技能。
- `hooks.json`：声明式 Hook 配置（应用数据目录）；受信项目可另放 `<workspace>/.just/hooks.json`。定义变化会要求重新审查，未受信定义不执行。原生内核不再执行 pi TS 扩展（仅保留声明式 Hooks）。
- `temp-workspaces/`：不绑定项目的“临时工作区”（每次新建任务创建 `task-<millis>` 子目录）。
- 导出：Session 日志写到 `%USERPROFILE%/Downloads`（退回 `$HOME/Downloads`），冲突自动追加 `-1..`，不覆盖已有文件；提示词润色与发送均在后台调用真实 orchestrator，不阻塞 UI 线程。

## 工作流架构与用法

1. `AppBackend` 在后台线程负责所有 SQLite/对话/文件操作；`AppNotice` 把状态、地图/运行投影、错误与提示送回 UI。
2. `WorkflowRuntime` 在独立的 `just-app-workflow` 线程中独占非 `Send` 的 `Engine` 与 `WorkflowNodeRuntime`；`FlowSessionDriver::drive_with_plugin` 用真实的 pi 对话会话执行 Agent/Judge 节点，并用真实的 `PluginHost` 启动工作流插件进程。
3. 启动 Run 前严格校验地图；校验失败不会创建 Run，错误以中文诊断返回。
4. 暂停在安全点生效：已发起的回合完成并落检查点后 Run 变为 Paused，继续不会重发已完成的用户提示或已提交的分发。停止是终态，立即取消 Run 快照中所有 Agent 对话的活动 pi 回合。
5. 普通 Agent 输出广播下游；Dispatch 按目标 Agent 名生成动态输出口；Merge 汇合为带来源的 FlowBatch；Judge 只从 yes/no 出口推送；Loader（Prompt/File/Skill/MCP）把上下文注入目标 Agent 的隐藏上下文，不进入用户气泡。MCP 配置只以覆盖文件方式交给 pi，不把 schema 或 token 文本灌进提示词。
6. 文件 Loader 在每次 Agent 激活的回合开始前重读，因此下一轮能看到新内容。

### 安装示例自定义节点（真实进程插件）

仓库自带 `examples/workflow-plugins/text-stats`（文本统计，纯 Node 标准库）：

```powershell
# 方式 A：直接把示例目录作为插件目录
cargo run -p just-app -- --plugins-dir examples\workflow-plugins
# 方式 B：复制到默认插件目录
mkdir "$env:LOCALAPPDATA\Just\plugins" -Force
Copy-Item -Recurse examples\workflow-plugins\text-stats "$env:LOCALAPPDATA\Just\plugins\text-stats"
```

启动后地图工具栏会显示已加载插件节点（例如 `text-stats.summarize`）；从地图新建该类型节点，连接到 Agent 的输出与下游输入即可。非法参数会在 Inspector 提交时得到中文诊断并被拒绝，且不会改写地图。

## 安全说明

- **新会话默认权限为完全访问（FullAccess）**：这是产品契约（`PermissionPreset::default()`），意味着会话内工具调用默认不逐次询问。可在设置中心的权限页更改默认权限，或按会话在聊天输入区切换。首次启动在设置缺失时会把默认权限与电脑操作默认值落库，之后不覆盖用户设置。
- **电脑操作默认关闭**：`ComputerUseState::default().enabled == false`，`ComputerUseSettings::default().allow_system_input == false`；开启需要用户在设置页显式切换并逐项授权。默认状态在首次启动即落库（`just-app.computer-use`）。
- **工作流插件与 MCP 是本地可执行代码**：插件按 `plugin.json` 声明的 `node` 命令运行；MCP stdio 配置会启动配置的命令。只安装/配置你信任的插件和 MCP。
- 不信任的工作区会阻止其项目技能、Hook、TS 扩展、提示词模板与其他项目资源被发现/加载；添加工作区时默认不信任，需要显式打开“信任此工作区”。
- 声明式 Hook 是由 `PwshService` 执行的本地命令：未受信或定义哈希变化后不会执行，启动时要求“审查/信任全部并继续/不信任并继续”。TS 扩展默认不加载，只有逐项受信且启用的扩展才显式 `-e`；不写 `~/.pi`。
- 子代理不能提权：子代理会话中的权限审批自动拒绝；父会话停止/关闭/删除会级联关闭其子代理 pi 进程。连接器配置会启动本地进程或访问网络端点，凭据通过 `$变量` 引用而不是在目录中保存明文，请只添加可信服务器。
- 设置页只回显脱敏/只写凭据，不展示明文 API key；凭据仍保存在本地 SQLite 中，请保护好数据目录的访问权限。
- 本项目不内置 Electron/WebView/浏览器内核；工作流地图与所有界面均为原生 GPUI 绘制。

## 设置与减弱动效

- 设置 → 通用/外观：语言、启动行为、信息密度、主题模式（暗色/浅色/跟随系统）、字号、减弱动效。偏好写入 SQLite `app_settings`（键 `just-app.ui.preferences`）。
- `reduce_motion` 已接线到全部已挂载视图：
  - `ChatView::with_reduce_motion` / `set_reduce_motion`
  - `SettingsPage::with_preferences`（内部转场读取 `preferences.appearance.reduce_motion`）与 `set_preferences` 同步
  - `WorkflowMapView` 的 `WorkflowMapProps::with_reduce_motion` / `set_reduce_motion`（ghost ticker 与内部转场）
  - 任务时间线 `TaskTimelineView::with_reduce_motion`（偏好变化时宿主重建/同步视图；旧 TaskBoard/活动时间线不再挂载）
  - GPUI 全局 `App::set_reduce_motion`
  - just-app 自己的设置页/侧栏/中央视图/审阅/模态转场统一走 `just_ui::motion::reveal`，`RevealSpec` 在 reduce_motion=true 时返回 None，不排帧、直接进入终态。
- 逐条源码行号、默认值断言与真实应用 smoke 见 `docs/acceptance/reduce-motion-evidence.md`。

## 主题与动效原则（JA-22 基线）

- 默认暗色；只用 `just-ui::theme` 的语义 token（`background/surface/surface_muted/border/text_primary/text_secondary/text_muted/accent/accent_soft/danger/danger_soft/hover/selected` 等），just-app 内没有硬编码的蓝/彩色强调；当前主调为黑白灰中性强调。
- JA-24 在 JA-22 基线之上重做了色阶：`background_top/elevated` 等新 token 与 `canvas_wash()/sidebar_wash()` 静态渐变只读取语义角色；小字对比度提高（`text_muted` 在画布与侧栏上均 ≥ 4.5:1），控制高度/顶栏上调到 32/48 px，空态用品牌像素标 + 细环舞台增加呼吸感。地图画布的点阵随视口平移缩放绘制（每帧最多 120×120 个点），空闲时不排帧。
- 转场短而克制：设置/侧栏/审阅/模态按 `RevealSpec::fade`，中央视图按 2px `rise`，均一次性且结束即停；没有常驻背景动画。开启减弱动效后全部直接终态。
- 界面图标仍只使用 `just-ui` 的 Lucide 图标集（JA-24 新增 `minus/square/copy` 三个 Lucide 源，用于自绘标题栏的窗口控制）；品牌像素标来自用户提供的 `Just-a.png`（9×9 像素表，`crates/just-ui/src/brand_pixels.rs` 由 `crates/just-app/assets/generate_icons.py` 生成），没有新增图标字体或第三方图片依赖。

## 测试与验收

```powershell
cargo fmt --all -- --check
cargo check --workspace --offline
cargo clippy --workspace --all-targets --offline -- -D warnings
cargo test --workspace --offline
cargo build --release --offline
cargo test --manifest-path tests/e2e/Cargo.toml --offline -- --test-threads=1
pwsh -NoProfile -File scripts/acceptance.ps1
```

- `tests/e2e` 是**独立 crate/workspace**（因为根 `Cargo.toml` 的成员列表不在本次可写范围），使用 `just_app::backend` 的真实装配：真实 SQLite、真实 `Engine`、真实 `FlowSessionBridge`、真实 `PluginHost` 进程与 fixture fake pi（`tests/e2e/fixtures/fake-pi-e2e.mjs`）。
- E2E 覆盖（JA-12/31 时 21 项全过；JA-32 集成复跑 20 passed / 1 failed，详见下方）：两轮 Dispatch+Merge 与最终答复、审批/追问回答继续同一回合、Pause/Continue 安全点、Stop 取消与地图只读、四类 Loader 隐藏上下文与 File 重读、真实 `text-stats` 插件进程与非法参数、模型/思考投影不写图、重启持久化、默认安全值与 reduce_motion 合约、100 节点/200 边布局 CPU 基准；审查返修补齐重启恢复仅继续被中断对话、Judge yes/no 与被跳过分支不阻塞、无分发角色输出目标、屏蔽 relay 旁路与 disabled dispatch/merge、漏发/未知目标/重复分发纠正或拒绝且不重复执行、普通聊天历史与 Workbench 任务/时间线持久化、归档/删除同步图与运行中修改拒绝、深色中文空态 UI smoke、错误 run/无效交互不消费答案与合法重试、启动安全默认落库、停止 Run 与关闭会话分别释放 pi 子进程。
- 验收脚本生成 `docs/acceptance/latest-run.md`；日志在 `target/acceptance/`（不入库）。脚本默认空闲采样 30s，归一化空闲 CPU 必须 ≤5% 才 PASS；脚本首行 `#requires -Version 7.0`，低于 7（如 Windows PowerShell 5.1）会直接报需要 PowerShell 7.0 并失败退出，不再执行验收步骤。启动默认落库与停止/关闭进程释放各有单独步骤。本次手工摘要见 `docs/acceptance/ja-12-summary.md`，接线证据见 `docs/acceptance/reduce-motion-evidence.md`，模板见 `docs/acceptance/acceptance-template.md`。
- 未测项会如实标为“未测”：真实 pi 运行时未暂存（真实模型/凭据/网络未测）、真实 GPU 帧率无帧计时采集（CPU 布局基准不等价）、右键菜单/拖拽/Inspector/模型菜单未做人工像素级走查。JA-31 集成时实测（2026-02，本机离线）：`cargo test --offline` 全工作区 106 个 test result 分组 / **773 passed / 0 failed / 4 ignored**；`cargo test --offline -p just-app` **19 passed**；`cargo clippy --offline --all-targets -- -D warnings` 退出码 0；`cargo build --release --offline -p just-app --bin just-app` 成功；`target/release/just-app.exe --self-check` 退出码 0。
- **JA-32 集成实测（离线）**：`cargo fmt --all -- --check`、`cargo check --workspace --all-targets --offline`、`cargo clippy --workspace --all-targets --offline -- -D warnings` 退出码 0（仅基线 manifest `[lints]` 提示）；`cargo test --workspace --offline` **124 个 test result 分组 / 959 passed / 0 failed / 4 ignored**；`just-app --self-check --data-dir <隔离目录>` 输出 `session_panel_tabs=5 settings_sections=14`、`composer_options=4 markdown=just-markdown`；`layout_probe` 1 passed、`anchor cases: 80`、`LAYOUT_PROBE_OK: 209 lines recorded at 960x600`；`node extensions/just-runtime/test.mjs` 与 `node extensions/just-flow-tools/test.mjs` 通过；`cargo build --release --offline -p just-app --bin just-app` 成功，release 二进制 `--self-check` 与真实窗口启动（隔离数据；窗口标题 `Just Agent`）通过——收尾时发现并修复了两处启动阻断：① 03 遗留的 GPUI 菜单键位上下文语法错误（`just-chat-ui/src/input.rs`：Element KeyContext 空格语法误作 KeyBinding 谓词，导致 GUI 启动 panic；改为 `&&` 谓词并加回归测试）；② 旧版工单 04 过渡 v8 时间线数据库升级冲突（`just-store/src/migrations.rs`：已存在 `active_timeline_tree_id` 导致 `duplicate column name` 且缺 `subagents` 表；迁移改为幂等/归一化并加回归测试）。重建 release 后，真实默认数据目录下通过 `just-app.exe.lnk` 实际启动成功（窗口标题 `Just Agent`，窗口响应）；`tests/e2e` 独立 crate 编译检查通过，21 项中 20 passed / 1 failed——失败项 `invalid_graph_rejects_start_and_running_map_is_locked` 为基线既有（`ja32/base` 仅补 e2e 编译修正后同样失败：dispatch 自动填充 targets 使该图被校验器视为合法），非 JA-32 引入。`scripts/acceptance.ps1` 本次未重跑；真实模型/真实 pi/真实外部 MCP 未测；真实窗口工单级证据与集成限制详见 [JA-32 验收文档](<docs/acceptance/32-extension-platform.md>)。
- **视觉走查（JA-24，debug 构建专用）**：`JUST_AGENT_UI_SCENARIO` 与 `JUST_AGENT_UI_SIZE` 只在 debug 构建存在（release 中编译掉），由 `main.rs` 周期调用 `JustAgentApp::dev_scenario_step`，只走现有 UI 导航方法：`empty/chat/chat-empty/map/map-inspector/map-context/map-palette/review-tasks/review-timeline/settings-*/modal-*/toast/error`；JA-31 追加 `ja31-workspace-{menu,color,icon}`、`ja31-conversation-{menu,openwith}`、`ja31-new-task`、`ja31-workspace-directory`、`ja31-delete-workspace`、`ja31-restart-session`、`ja31-rewind`、`ja31-goal`、`ja31-session-panel-{more,context}`、`ja31-catalog-{mcp,skill}`、`ja31-settings-{notifications,personalization,archived,mcp,extensions,config}`、`ja31-chat-light`、`ja31-small-window`。配合 `cargo run -p just-app --example seed_ui_demo -- <隔离数据目录>` 生成真实 SQLite 的演示内容。JA-32 起 `review-tasks` 映射到会话 tab，`review-timeline` 渲染真实 `TaskTimelineView`；工单级新增真实截图/走查见各工单 `evidence/` 与 `docs/acceptance/32-extension-platform.md`。逐项截图与结论见 `docs/acceptance/24-ui-polish-review.md` 与 `docs/acceptance/31-app-integration.md`（含 DPI-aware PrintWindow 截图、release 真实点击与未测项）。

## 借鉴来源与取舍

设计前调研了以下公开参考（详见工单记录）：

- **Codex app**（<https://openai.com/index/introducing-the-codex-app/>）：多 agent 在独立线程中按项目组织、可并行/切换/审查——启发了把每个 Agent 节点绑定独立对话、首领汇合后再审查的交互；未引入其云端/Web 架构。
- **codex-talk-map**（<https://github.com/Akimiya-z/codex-talk-map>）与 **DSH talk-map**（<https://github.com/Da0Mine/dsh-talk-map>）：空间白板卡片固定位置、状态灯、双击/右键、持久空间记忆——启发了地图节点的稳定坐标、状态投影与克制菜单；未采用 React/XYFlow，画布由仓库自带 GPUI `WorkflowMapView` 实现。
- **pi RPC 文档**（<https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/rpc.md>）：长驻 JSONL 子进程、按 ID 关联响应、`agent_settled` 为回合终态、显式恢复与中止——会话层和桥接层继续以真实 pi 回合/终态为准，而不是把 RPC response 当作完成。
- **OpenCode agents / desktop sidebar PRs**（<https://opencode.ai/docs/agents/>、<https://github.com/anomalyco/opencode/pull/71934>、<https://github.com/anomalyco/opencode/pull/73477>）：primary/subagent 分层、sessions-first 侧栏、状态点与克制动效——启发了侧栏信息和“对话/地图”主从切换；未照搬其 Web 运行时。

取舍：保留仓库确定性 `Engine` 与真实 pi 会话，不引入额外桌面/前端运行时；地图空间稳定、状态只来自真实 Run 投影；动效短且默认尊重系统/用户 `reduce_motion`；单色语义 token 优先于彩色强调。
