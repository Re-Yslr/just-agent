# Just Agent 阶段 0–1 共享契约与接口边界

本文件是阶段 0–1 与工作流新增工单的共同口径。状态：2026-12-29 已把用户确认的工作流模型补入；代码级唯一真源是各 owner crate 的 rustdoc/README（服务 API）与新共享 crate `just-flow-core` 的公共类型。**工作流语义以 [WORKFLOW-CONTRACT.md](WORKFLOW-CONTRACT.md) 与本文件新增的 §9 为准。** 如本文件与已合并代码冲突：停止并按已合并的公共 API 为准，同时报告 lead 修文档；不得擅自改别人 crate。

## 1. 必须一致的产品语义

- 默认权限：完全权限（FullAccess）+ 默认不询问（never）。本机单人本地应用，用户明确选择；仍允许在设置中降低权限。
- 电脑操作：默认关闭；按应用逐次授权；只有当前会话开启且应用被允许时才允许。默认不启用系统级鼠标键盘。
- PowerShell：只找 PowerShell 7；找不到就返回结构化错误给 UI，不静默退到 Windows PowerShell 5.1。
- 配置：首次启动从空白开始，不导入 DSH 配置，不复制宿主的用户配置。
- Skill/MCP 优先级（固定，不能改顺序）：工作区对单品的显式 On/Off > 工作区已启用且含此品的组 > 全局对单品的显式 On/Off > 全局已启用且含此品的组 > 默认关。组是“加入”的 OR；组关闭不能抹掉另一层的直接启用。EffectiveDecision 必须带来源。
- 所有 ID 为不透明 UTF-8 字符串；时间戳 UTC 毫秒；用 Result<T, ServiceError>。所有用户可见文案简体中文。
- 无 remote、无 push；main 唯一集成分支。

## 2. 共享代码边界

根 Cargo.toml 由 JA-01 建立，members = ["crates/*"]，后续新目录自动成为 workspace 成员。根 Cargo.lock 永远由 lead 单独提交，实现票不 stage、不提交。

| crate | owner | 职责 | 只读消费者 |
|---|---|---|---|
| just-contracts | JA-01 | 共享 DTO、枚举、ServiceError，纯数据无 IO | 所有人 |
| just-ui | JA-01 | 主题 token、基础控件、CodexShell | UI 票 |
| just-app | JA-01 → JA-10 → JA-12 | 最终桌面壳和装配 | lead |
| just-store | JA-02 | SQLite、migration、范围优先级、CRUD | 05/06/07/10/11/12 |
| just-pi | JA-03 | pi RPC JSONL 桥、事件、会话进程生命周期 | 07/10/12 |
| just-platform-win | JA-04 | pwsh7 发现校验执行、Job Object | 10/12 |
| just-settings | JA-05 | Provider/Model/PromptPreset/Permission/审批状态机 | 10/11/12 |
| just-catalog、just-catalog-ui | JA-06 | Skill/MCP 目录、组/覆盖、overlay、管理页 | 12 |
| just-workbench、just-workbench-ui、extensions/just-tasks | JA-07 | 任务、时间线、侧边对话 | 12 |
| just-plugin-host | JA-08 | plugin.json、JSONL host、贡献点、隔离 | 12 |
| just-computer、just-computer-ui | JA-09 | 电脑操作状态机、只读窗口枚举/截图、入口和设置 UI | 10 可引用 UI 类型 / 12 |
| just-session、just-chat-ui | JA-10 | 会话编排、真实对话纵切与聊天 UI | 12 |
| just-settings-ui | JA-11 | 整窗设置页组件 | 12 |

依赖只能按依赖图向下读：不许反向依赖，不许改别家。每个 owner 至少在其 crate 的 README 或 rustdoc 写公共 API 和示例；其他票按实际合并 API 适配，不能凭这份概念文档假设方法签名。

## 3. 核心共享类型（JA-01 的 crates/just-contracts）

最少要有以下类型和变体。它可以增加辅助类型，但不得删掉这些语义。字段命名风格可统一为 snake_case，以下是字段语义而非强制语法：

- Workspace{id, path, display_name, trusted, pinned, last_opened_at}
- ConversationMeta{id, workspace_id: Option<Id>, title, session_path: Option<String>, prompt_preset_id: Option<Id>, model_ref: Option<String>, thinking: Option<String>, permission: PermissionPreset, computer_use: bool, origin: ConversationOrigin, pinned, archived, status: ConversationStatus, created_at, updated_at}
- ConversationOrigin: Main | Side{origin_conversation_id, after_entry_id: Option<String>} | Subagent
- ConversationStatus: Idle | Starting | Running | WaitingApproval | Stopping | Error | Suspended
- CapabilityKind: Skill | Mcp；Capability 至少含 id、kind、name、description、source_path、enabled?（单品的显式状态由 override/scope 表示）
- Scope: Global | Workspace(Id)
- Override: Inherit | On | Off
- Group{id,name,description}；GroupMember 或等价的 group/capability 关系
- EffectiveDecision{enabled: bool, source: EffectiveSource}；EffectiveSource 至少 WorkspaceExplicit、WorkspaceGroup(Id)、GlobalExplicit、GlobalGroup(Id)、Default
- PromptPreset{id,name,text,mode: Append|Replace,is_builtin,...}
- ProviderProfile / ModelSpec / ThinkingLevel / CredentialRef
- PermissionPreset: ReadOnly | WorkspaceWrite | FullAccess
- Task{id, conversation_id, parent_id: Option<Id>, title, status: TaskStatus, done: usize, total: usize, note, details, created_at, updated_at}；TaskStatus: Pending | InProgress | Blocked | Done
- ServiceError: InvalidInput | NotFound | Conflict | Unavailable | Timeout | PermissionDenied | Internal（可带 message）
- 视需要：ApprovalRequest/ApprovalDecision、TimelineEntry（归 just-workbench 也可以，无须放入 contracts）、AppSetting。

默认构造必须安全：PermissionPreset 的全局默认是 FullAccess；ComputerUse 状态的 enabled 是 false；capability 的默认是关（无显式无组时）。

## 4. resolve_effective 的判定算法（唯一版本）

1. 若工作区作用域存在该 capability 的直接 override：On 返回 enabled=true, source=WorkspaceExplicit；Off 返回 false, source=WorkspaceExplicit。
2. 若至少一个在 Workspace(当前) 已启用的组包含该 capability：enabled=true, source=WorkspaceGroup(第一个的 id，稳定顺序)。
3. 若全局直接 override 是 On：true, source=GlobalExplicit；是 Off：false, source=GlobalExplicit。
4. 若至少一个在 Global 已启用的组包含该 capability：true, source=GlobalGroup(id)。
5. 否则 enabled=false, source=Default。

注意层间不是“后一个布尔值覆盖前一个”：组只贡献 true，不能压过上一层的显式 false。判断某个组是否 enabled 用 group 的 scope override（Inherit 视为关，无行视为关）。对该工作区不存在的别的 workspace 数据绝不生效。单品的 Override 为 Inherit 时跳过该层。来源展示要可读中文。该算法只用纯函数和数据层单测覆盖。

## 5. 权限与审批语义

| Preset | 文件写入 | 其他工具 | 默认审批 |
|---|---|---|---|
| ReadOnly | 禁止（仅只读） | 只读/查询 | ask 当不确定 |
| WorkspaceWrite | 限工作区 | 工作区命令 | ask |
| FullAccess | 允许（danger-full-access） | 允许 | never（不询问） |

- evaluate_tool_request(preset, tool, target) -> Allow | Ask | Deny 是纯函数；受限时必须不能放行越界写入。
- 审批状态：None → Pending → ApprovedOnce | ApprovedForSession | ApprovedAlways | Denied | Expired。Pending 的请求有唯一 id，只可回答一次；过期即为拒绝；新的请求重新询问。默认 FullAccess 的普通操作不弹审批。降低 preset 不得继承更高授权，也不自动升级原授权。
- credential 只存 CredentialRef（环境变量或 Windows 凭据管理器条目名），绝不存入 SQLite 明文或在日志/Debug 显示。
- Settings UI 的所有权限更改是用户动作；任何 worker 都不得在测试或 fixtures 中修改真实用户设置。

## 6. 会话状态与 pi 协议边界

- ConversationStatus 的合法主线：Idle → Starting → Running → （有工具需审批时 WaitingApproval → Running）→ Stopping → Idle；异常：Error；挂起/恢复：Suspended → Starting。agent_end 不是结束信号，只有归一事件中的 agent_settled 才是回合终态。
- just-pi 的 PiEvent 是它自己的类型（无需硬塞进 contracts）。必须有：MessageDelta(文本/思考)、ToolStart、ToolUpdate、ToolEnd、RunState、Error、InteractionRequest（来自扩展 UI request）。上层可稳定 match。
- 每个会话一个 pi 进程；不共享会话状态；关闭会话 3 秒内整棵子进程树释放。spawn lazy；启动后不要求 UI 线程阻塞。
- just-store 是唯一持久化入口。UI 不得直接 SQL。just-app 只通过服务 API 装配。
- 模型/思考/提示词/权限是会话级可覆盖、工作区/全局有默认。切换模型只在成功响应后写有效状态。
- 每次会话的 Skill/MCP 生效集合由 store.resolve_effective 得到，just-catalog 生成 conversation-specific overlay，不改源文件。
- 外部扩展两条轨：pi extension（Node，使用已装 @earendil-works/pi-coding-agent 的公开 API）与进程外 JSONL 界面插件（plugin.json protocol=1）。不要假装运行 DSH Cordis/React 插件。

## 7. 目录与环境口径

- 工作目录/仓库链接用正斜线；源码内路径分隔用 std::path。不要硬编码某台机器的用户目录到源码（脚本可接受参数）。
- 本地开发 staging 目录 .runtime/ 被 .gitignore 忽略；不提交任何二进制/node_modules。third_party/pi-runtime.lock.json 是文本锁信息可以提交。
- 生产应用数据在 %LOCALAPPDATA%/Just/（数据库、转录、overlay）；源技能和项目始终只读。测试全部用临时目录，不碰真实用户数据。
- 无网络前提：优先只用本机已缓存的 Rust crate 与已安装的 Node 24.13 / pwsh 7.6.7 / pi 1.12.0。不要为了获取依赖长时间重试网络；确有缺失时报告 lead。

## 8. 变更控制和 Definition of Done

- 只有 JA-01 可改 just-contracts 与 just-ui。其他 owner 需要新字段/枚举：在回报中写 exact missing type，不越界改，等 lead 决定是否开修订票。不得偷偷复制共享 DTO 到自己的 crate 来绕过（独立的内部 service 类型可以，但跨 crate 公共边界必须用 contracts）。
- 每张票 DoD 的固定项：cargo fmt --all -- --check；cargo test -p 本票 crate；cargo clippy -p 本票 crate --all-targets -- -D warnings；git diff --name-only main...HEAD 只允许路径；提交里不包含 Cargo.lock/构建产物；回报真实输出。
- 所有验收标准未实际验证就不能写通过；不通过保留失败输出给 lead。
- 审阅、rebase、--no-ff merge 仅 lead 做，记录在 REVIEW-AND-MERGE.md。任何人不得宣称已合并，除非记录里有 merge commit。
## 9. 工作流（节点地图）补充契约 — 2026-12-29 用户确认

完整语义、节点输入输出与继续规则见 [WORKFLOW-CONTRACT.md](WORKFLOW-CONTRACT.md)。实现票必须直接读该文件；这里是跨工单最小约束。

- 每 Workspace 一张地图；每个 Agent Node 绑定左侧一条独立普通对话；Side/Subagent 不是节点。每图恰有一个 Leader。只有在地图点「启动」开始 Run，普通聊天不触发图。
- 新共享 crate 所有权：`crates/just-flow-core/**` 仅 JA-13（纯协议/模型/校验/端口 trait，无 IO/UI）；`crates/just-flow-engine/**` 仅 JA-15；`crates/just-flow-ui/**` 仅 JA-14；`crates/just-flow-bridge/**`、`extensions/just-flow-tools/**`、`crates/just-session/**` 的后续修订仅 JA-18；`crates/just-store/**` 工作流表扩展仅 JA-16（JA-02 合并后）；`crates/just-plugin-host/**`、`fixtures/workflows/**` 节点扩展仅 JA-17（JA-08 合并后）。
- `just-flow-core` 是节点文档、FlowValue/FlowBatch、分发/判断/加载/轮次/运行状态、检查点类型、插件节点描述与 `FlowRepository`/`AgentRuntime`/`JudgeRuntime`/`PluginRuntime` 等端口 trait 的唯一跨 crate 真源。其他 crate 发现缺公共类型时停并报告 lead，不得复制一套近似 DTO。
- Agent 对话输入输出通过 `just-session` 与 pi 的公开扩展/RPC 能力接入；不 fork pi、不修改已安装 pi 源文件。未完成回合的继续是向同一会话发送用户消息「继续」，不是重发原提示。完成后必须对真实或高保真 fake pi 有可重复测试。
- 插件节点使用 `just-plugin-host` 的进程外 JSONL 宿主；第一版交付至少一个 Node 第三方示例节点与故障隔离测试。任意 Rust dylib 不加载。
- 工单边界升级：JA-10 可在其既有路径外加 `crates/just-flow-bridge/**` 吗？**不可以**；JA-10 只保留聊天/会话，工作流桥与工具扩展统一由 JA-18 做。`just-app` 在 JA-10 合并后只由 JA-12 接手。JA-12 合并后写路径按新清单。
- 每票 DoD 不变：cargo fmt --all -- --check；对应 crate 测试与 clippy；无越界路径；不提交 Cargo.lock；回报真实输出。Workflow 相关票必须至少有一个可运行 fake/集成测试覆盖其任务卡内“必须测试”的场景，不能只做类型/文档。

## 10. 后续波次工程要求（2026-12-30 用户指示，下一轮派发生效）

本轮已派发且正在进行的 JA-05/06/07/13 不追发、不打断；从下一轮派发（JA-14 起）开始，每份提示词必须把以下要求放在开头醒目位置：

- **先借鉴，不造轮子**：实现模块、协议、交互或 UI 前，从已有项目（pi、Codex、DSH、OpenCode 等）寻找灵感，优先复用经过验证的概念/边界/交互；只吸收适配本仓库的精华，不照搬无关复杂度。完成回报用几句话注明参考来源与取舍，不写冗长综述。
- **纯 Rust 原生**：产品主路径坚持纯 Rust 原生实现，UI 使用 GPUI；不引入 Electron/Tauri/WebView 等壳层或把外部语言运行时带入主路径。Node 仅限既有 pi 与进程外插件（JSONL/第三方 Node 示例）边界；不得用外部进程代替本应原生的模块。
- **优雅且克制**：复用现有 just-ui 主题/控件与 just-contracts 共享类型，边界清楚、命名和用户文案一致，避免复制基础设施、临时堆叠与过度设计。质量优先于速度，禁止为省事牺牲正确性、验证或中文体验。
- 依赖/离线限制不变；新增 crate 或外部依赖必须先确认本机缓存并报告 lead。
