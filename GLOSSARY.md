# Just Agent 领域术语

Just Agent 是 Windows 上 Rust + GPUI 的本地中文 AI 工作台。本表固定工作流、系统与工单里的说法；Round 1–3 已由用户确认。

## Language

**Harness**：
模型无关的执行底座，承载会话、模型调用、工具、权限、上下文、Skill/MCP 与扩展。
_Avoid_: “框架”“运行时”作为架构层的称呼

**Loop**：
一个**代理节点**内部从输入、思考、调工具到给出结果的最小循环。
_Avoid_: Agent 循环、主循环（指整张图时）

**Team**：
由工作流引擎组织和调度的多个**代理节点**的协作关系。
_Avoid_: Group（本仓库的 **Group** 已是 Skill/MCP 分组）

**Workspace**：
用户打开的项目文件夹，也是一张**工作流地图**的归属范围。
_Avoid_: 在架构语境把 Workspace 叫作“工作”

**Workflow Map（工作流地图）**：
属于一个 **Workspace** 的唯一一张长期可编辑图；节点与左侧对话列表是同一批对象的不同视图。
_Avoid_: 画布（仅指视图时可用）、每个对话一张图

**Agent Node（代理节点）**：
工作流地图上的一个代理；每个 Agent Node 对应左侧工作区的一条独立普通对话，拥有自己的完整会话历史，彼此通过图连线沟通。
_Avoid_: 把代理当成没有独立对话的步骤、每个主对话独立一张地图

**Leader（首领）**：
一次工作流运行中负责与用户沟通、制定计划并通过**分发节点**派发任务的 **Agent Node**；其余 Agent Node 是承担具体任务的角色。每张地图同一时刻只能指定一个首领。
_Avoid_: 把首领当成特殊模型或独立于对话之外的对象

**FlowValue**：
在连线间流动的统一值：文本为主，可附带结构化 JSON、文件或附件引用，以及 Skill/MCP 引用。

**FlowBatch（批值）**：
按输入顺序组织、每一项带来源节点/端口标签的一组 **FlowValue**；**汇合节点**的标准输出。
_Avoid_: 无来源的字符串拼接

**Round（轮次）**：
首领调用一次**分发节点**、所有目标角色返回并被**汇合节点**收齐的完整过程。轮次由引擎内部对账，用户不需要画回路或配置轮次 ID。

**Run（运行）**：
用户在地图界面点击「启动」后开始的一次工作流执行；按启动时的图快照运行，同一张地图同时最多一个活跃 Run。对话界面里的普通聊天不触发工作流。
_Avoid_: 把每次节点触发叫 Run、在对话界面自动启动工作流

**Checkpoint（检查点）**：
一次成功代理回合、分发、汇合或判断结果连同节点/轮次状态持久化后的恢复点。

**Continue（继续）**：
从检查点恢复被暂停或中断的 Run：已完成的对话保持不变；被中断的代理对话收到用户消息「继续」后接着做，其他未完成步骤从最后检查点续上。**Stop（停止）** 结束本次 Run，不自动续跑。

**Dispatch Node（分发节点）**：
把首领产生的多份提示词按地图内唯一的 Agent 名称分给固定目标名单的节点；它向上游代理暴露分发工具，只有全部目标恰好各收到一条时才触发。

**Merge Node（汇合节点）**：
等待同一轮全部有效入边到齐，把带来源标签的结果作为 **FlowBatch** 输出的节点。

**Judge Node（判断节点）**：
按用户填写的自然语言条件，由模型输出结构化“是/否 + 理由”，只把原值送往对应出口并向另一出口发“跳过”信号的节点。

**Loader Node（加载节点）**：
把提示词、文件、Skill 或 MCP 作为上下文贡献，在相连 **Agent Node** 每次触发前注入的节点；它不是用户聊天消息。

**Bypass（旁路）**：
被右键屏蔽的节点不执行；对单入单出或兼容端口的节点，上游值原样透传给下游；多入多出、条件、分发等无法一一对应的节点被屏蔽时不产生输出，也不计入下游等待。

**Subagent（子代理）**：
由某个 **Agent Node** 在其普通 Loop 内自行派生的临时下属；不是地图节点、不参加工作流轮次，只在父节点附近以周期性渐显渐隐的视觉反馈出现。

## JA-31 集成新增术语

**Agent Preset（Agent 预设）**：
应用在创建普通主对话时可选的一组系统提示词预设（内置“Just 默认”与用户预设）；解析顺序为工作区默认 > 全局默认 > 内置默认，新建任务弹窗中的“追加/默认”标记来自真实设置服务。
_Avoid_: 把 Agent 预设叫作“模型”或“权限”（模型/权限是会话的独立字段）

**Session Panel（会话面板）**：
右侧可收起的面板，JA-32 起含 **会话 / 审阅 / 文件 / 时间线 / 侧边对话** 5 个 tab；默认“会话”页展示环境与当前会话可达的子智能体（点击进入子会话、顶栏父级面包屑返回），“时间线”页挂载任务时间线；任务与上下文不再占 tab（聊天输入区上下文圆环保留）。“更多”菜单提供复制 Markdown、下载 Session 日志、复制 Session ID、在应用中打开、重启会话进程。
_Avoid_: 把它叫作“工作台”（工作台指 just-workbench 的任务板/时间线数据层），或把旧任务板/上下文页当作当前右栏 tab

**Goal（目标）**：
一个主对话的持久目标（objective）及其自动续跑状态：阶段 active/paused/blocked/complete、轮次 `rounds_started/max_rounds`、阻塞原因与最近错误；清空目标保留审计墓碑。
_Avoid_: 把 Goal 与工作流 Run 混用（Goal 驱动的是单个普通对话的自动回合）

**Goal Round（目标回合）**：
目标处于 active 且被授权自动续跑时，为推进目标而自动发出的一轮用户提示；仅真正发出的目标回合计入 `rounds_started`，达到 `max_rounds` 以 `round-limit` 阻塞。
_Avoid_: 把用户手动发的消息计作目标回合

**Rewind（回退）**：
把会话就地回退到某条更早的用户消息：目标消息及其后的条目被隐藏（不回退历史、不新建分支），目标原文回填输入框；可只回退对话，或同时把工作区文件恢复到该轮的用户消息边界**文件检查点**。
_Avoid_: 把回退说成“删除历史”或“分叉会话”（分叉会新建对话，回退不会）

**Ghost Round（已回退轮次）**：
已被回退但仍在完整存储中的历史轮次；界面在轮次刻度上以暗色/未加载显示，供用户从回退点继续之前的参考。

**File Checkpoint（文件检查点）**：
与某条用户消息边界绑定的文件状态快照（每会话保留最近若干个）；回退时报告可恢复、跳过或不可用的原因，并逐文件应用，单文件失败不中止整轮。与工作流 **Checkpoint**（Run 的恢复点）不是同一概念。

**Steer（引导） / Queue（排队）**：
会话运行中提交消息的两种真实发送模式：引导（Steer）立即注入当前回合作为方向提示；排队（FollowUp）等当前回合结束后再发送。用户可在设置里选默认，也可在运行中的“运行中发送”条临时切换。
_Avoid_: 把二者叫作“打断”或“重试”

**Unread（未读）**：
会话元数据中的未读标记。只有会话不在前台（非当前选中，或窗口不在前台）且有真实新活动/终态时才由后台置位；选中该会话时自动清除，并同步通知设置里的“已归档对话/通知”偏好。

**Workspace Appearance（工作区外观）**：
工作区的可选自定义中性低饱和颜色（`#RRGGBB`）与 Lucide 图标名；仅影响侧栏显示，不改变工作区路径/信任状态。

**Skill / MCP Catalog（能力目录）**：
由 `just-catalog` 持久化的 Skill 与 MCP 能力清单及分组；可按全局/工作区作用域与分组开关，目录页展示真实生效来源，不提供假开关或假数据。JA-32 起“MCP”在界面统一称“连接器”，技能来源扩展为应用技能库、全局智能体/pi 技能、用户级/自定义根、受信项目与祖先目录（跟随符号链接并防环），同名技能项目覆盖全局。

## JA-32 集成新增术语

**Hook（声明式 Hook）**：
宿主按 14 个生命周期事件（会话、用户提示、工具调用前后、权限请求、停止、压缩等）评估的 Codex 风格 hooks.json 处理器；读取应用数据目录与受信项目 `.just/hooks.json`，以规范化 SHA-256 身份绑定信任，未受信或定义已修改的处理器不执行，命令由 `PwshService` 执行，支持 matcher、超时、并发/async、输出解析与大输出落盘。
_Avoid_: 把 pi 的 TS 扩展自动加载说成 Hook；TS 扩展是显式受信、可启停的第二层扩展治理

**Runtime Bridge（运行时桥）**：
`just-runtime` 提供的 std-only 回环 HTTP 桥（127.0.0.1 随机端口、随机 token、会话绑定，路由 `/runtime/config|event|tool|poll`），由内置 `extensions/just-runtime` 扩展调用：宿主下发运行时配置与技能/MCP/工具开关，扩展上报 Hook 生命周期事件并调用 10 个宿主工具（5 个子代理 + 5 个时间线）。普通聊天、工作流 Agent 与子代理共用同一 base 运行时，flow 只叠加 overlay。
_Avoid_: 把它叫作工作流桥（工作流桥是 `just-flow-bridge` 的 flow 专用 HTTP 服务）或外部网络 API

**Subagent Management Tools（子代理管理工具）**：
`subagent`、`list_agents`、`send_message`、`wait_agent`、`interrupt_agent` 五个宿主工具。它们操作由 `SubagentManager` 管理的持久化子会话（`ConversationOrigin::Subagent`），不是地图节点；子代理内审批自动拒绝，不由模型提权。
_Avoid_: 把子代理说成独立工作流 Agent 节点，或说它能进入左侧主会话列表

**Connector（连接器）**：
目录中对应于 MCP 服务器的用户可见中文术语；支持本地进程（stdio 握手、工具清单分页、超时杀进程树）与网络端点（WinHTTP JSON POST/基础事件流）。配置中的凭据以 `$变量` 引用、不在目录中存明文；当前不支持授权登录/OAuth。
_Avoid_: 界面里把 MCP 服务器叫作“插件”；把本地进程连接器说成已支持 OAuth

**Runtime Binding（运行时绑定）**：
Just 目录向运行时导出的有效能力集合：`runtime_skill_bindings` 只返回 effective 启用且胜出的技能（绝对入口路径、`model_invocable` / `user_invocable`），`runtime_mcp_servers` 只返回 effective 启用的连接器配置。目录/信任/Hooks/扩展变化后宿主关闭空闲 pi 进程，使下一回合按新绑定重建。
_Avoid_: 把目录里“已安装”当作“已启用”，或直接读取 pi 的 `~/.pi` 配置作为普通会话权威源

**Task Timeline（任务时间线）**：
每个主会话一棵的持久化任务树（`task_timeline`，schema v9）：任务六态、权重、note、优先级与 history，配合讨论与周期报告；模型通过 `timeline_tree` / `timeline_tasks` / `timeline_pull` / `timeline_read` / `timeline_reply` 5 个宿主工具读写，右栏“时间线”tab 展示任务与时间脉络。导入计划总是创建新树（活动叶子暂停并附 note），不做幂等复用；运行中拒绝导入或删除树。
_Avoid_: 把它与旧 `TaskBoard` 任务板、工作流地图或 Session 的回合时间线混为一谈

**Task Board（旧任务板）**：
`just-workbench` 旧的扁平任务板与旧活动时间线；JA-32 起源码保留但不再挂载，右栏任务 tab 移除，旧 `tasks` 数据在存储迁移后保留为历史来源。

**TranscriptProvider（会话片段提供者）**：
任务时间线周期报告的门禁输入：按 conversation 与时间窗口返回主会话消息/工具摘要的文本片段；缺失、返回空串或报错都记为 failure、不调用模型。`SummaryModelRunner` 则是一次性隔离模型调用（无工具、无扩展、无会话）。

**Report Failure / Report Skip Notice（报告失败/跳过提示）**：
时间线报告状态分开持久化：`failure` 记录真正解析/格式/片段/写入错误；`notice` 记录无可解析模型或未接入运行器等跳过原因。二者使用不同 notice 键；成功写入报告后清理旧提示。

## 原生内核（JA-33）新增术语

**Kernel（内核）**：
`just-kernel` 提供的进程内 Rust 执行核心：负责 Provider 适配、Loop、原生工具注册与执行、上下文压缩和会话 transcript。原生内核不启动 Node/pi 子进程，也不再把模型循环委托给外部代理运行时。
_Avoid_: 把 pi/Node 子进程、工作流引擎或 UI 的聊天视图叫内核

**Provider Adapter（提供商适配器）**：
把 `just-settings` 中的 Provider/Model/Credential 解析成 OpenAI Chat Completions、OpenAI Responses 或 Anthropic Messages 的流式请求，并把 SSE 增量归一为文本/思考/工具调用事件；只使用 WinHTTP（`just-platform-win::http_client::post_stream`）。
_Avoid_: 把 Provider Adapter 叫作“模型”；模型是 Provider 下的 `ModelSpec`

**Tool Spec（工具定义）**：
一个工具的 name、description、JSON Schema、执行模式（只读可并行 / 写类串行）的唯一来源；系统提示的 `<tools>` 摘要与发送给模型的 tools 数组都由同一份 Tool Spec 生成。
_Avoid_: 在提示词里手写与 schema 不一致的工具说明

**Native Tool（原生工具）**：
由内核直接执行的工具。当前包括 `read`、`write`、`edit`、`bash`、`glob`、`grep`、`skill`、`task`、`todowrite`；不提供 `webfetch`。`bash` 是 Windows 上唯一 shell（内部强制 PowerShell 7），`task` 是唯一子代理派生入口（取代旧 `subagent`）。
_Avoid_: 同时暴露 `powershell` 与 `bash`、`subagent` 与 `task` 等重复工具

**Just Extra Tools（Just 专属工具）**：
内核注册的 4 个子代理管理工具（`list_agents` / `send_message` / `wait_agent` / `interrupt_agent`）与 5 个任务时间线工具（`timeline_tree` / `timeline_tasks` / `timeline_pull` / `timeline_read` / `timeline_reply`），全部有精确 JSON Schema 与逐工具描述。
_Avoid_: 把这些工具写成空 schema 或统一占位描述

**Todo Adapter（待办适配器）**：
`todowrite` 写入的扁平待办是任务时间线的视图：节点 id 以 `todo-` 为前缀，状态映射为 pending→pending、in_progress→active、completed→done、cancelled→retired；只增删改 `todo-` 前缀节点，不触碰计划任务。**Task Timeline** 仍是唯一任务真相源。
_Avoid_: 另建一套 todo 表或让 `todowrite` 覆盖时间线计划节点

**MCP Session（连接器会话）**：见上（JA-32 术语）；原生内核的 MCP 运行时会话与目录页的“测试连接”共用连接器配置，但生命周期独立。

**Kernel Transcript（内核会话记录）**：
内核原生写入 `sessions/session-<hex>.jsonl` 的线性消息记录（id/parentId/message；压缩记录为 `type=compaction`），用于重启恢复、导出与回退分支；`get_entries` 仍返回与 UI 回退逻辑兼容的 `{leafId, entries}` 形状。
_Avoid_: 把旧 pi 的 session JSONL 当作原生 transcript 的直接格式
