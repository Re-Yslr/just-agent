# 异步子代理与任务时间线：宿主编排、父会话归属与周期报告门禁

子代理与任务时间线建立在已有会话/存储之上：子代理是父会话的子树会话，时间线是每个主会话的任务树，两者都不是地图节点或工作流 Run。此决策记录 JA-32 集成时确认的数据归属、工具边界与报告生成约束。

**Decision**

- **子代理**：`just-subagents::SubagentManager` 经 `SessionOrchestrator` 创建带 `ConversationOrigin::Subagent` 的持久化子会话（`subagents` 表，集成后 schema v9），由每个子代理自己的 pi 进程执行。模型只能通过 `subagent` / `list_agents` / `send_message` / `wait_agent` / `interrupt_agent` 五个宿主工具操作；工具经 `just-runtime` 回环桥路由到宿主，`wait_agent` 支持停止信号，完成通知由后端轮询并注入父会话的待处理通知，只有父会话空闲时才注入。
- **子代理边界**：管理器强制名称唯一、嵌套深度（默认 1，可设 0–3）、根会话并发上限（默认 8，可设 1–32）；子代理继承父会话的模型、思考强度、Agent 预设、权限、技能/MCP 与工作区，并叠加子代理默认模型/思考设置。子代理内审批自动拒绝，不能提权；不进入主会话列表、归档、工作流可选对话、Goal 与文件检查点。父会话停止、关闭、删除或应用退出时级联取消并关闭子代理会话；管理器在 `send` 与关闭竞态中重新检查 closing 并关闭重建的会话，避免泄漏空闲 pi 进程。`SubagentStart`/`Stop` 通过 `just-runtime` HookRuntime 触发，`PermissionRequest` 由编排器统一评估一次，避免双重执行。
- **任务时间线**：`TaskTimelineService`（`just-workbench`）把任务树、任务（六态、权重、note、优先级、history）、讨论与周期报告持久化到 `just-store` 的 `task_timeline` 表（集成后 schema v9）。模型通过 `timeline_tree` / `timeline_tasks` / `timeline_pull` / `timeline_read` / `timeline_reply` 操作；子代理会话隐藏这五个工具与时间线提示，不生成自己的时间线。旧任务板与旧活动时间线源码保留但不再挂载，右栏 `Timeline` tab 使用 `TaskTimelineView`；旧 `tasks` 数据在迁移中保留并转入旧任务迁移路径。
- **周期报告**：宿主每 60 秒扫描带有活动时间线树的主会话，先记录活动水位再调用 `generate_due_reports`。报告必须同时满足：从时间线专用默认模型或全局默认解析到模型、注入 `SummaryModelRunner`、提供非空的 `TranscriptProvider` 会话片段；`SummaryInput.model` 显式携带解析结果。历史水位按累计工具调用数与上次 `covered` 求差，区间与 `(start, now]` 有正交集才算活动，任务 `updated_at`/history 更新也算活动；无活动只推进水位并跳过模型调用。`NoModel`、未注入 runner 属于跳过并写独立 notice 键，不写 failure；真正解析/格式/片段/写入错误才写 `failure` 键，成功写入后清理旧失败与提示。
- **数据与迁移**：03 的 `subagents` 迁移为 v8；04 的 `task_timeline` 迁移重编号为集成后的 v9，`SCHEMA_VERSION = 9`。`delete_tree` 在事务内校验树属于当前会话，讨论清理按 `target_tree_id` 匹配；运行中拒绝删除树和导入计划。计划导入始终创建新树（活动叶子变 `paused` 并附 note），不做幂等复用；`notify_agent` 只生成 continuation 文本由宿主以 FollowUp 发送。
- **目录与运行时**：`just-catalog` 是普通聊天、工作流与子代理共同的能力权威源；`Catalog::runtime_skill_bindings` / `runtime_mcp_servers` 是运行时唯一绑定入口，保留 `user_invocable` / `model_invocable`。技能/MCP/工作区信任、Hooks 与 TS 扩展启停变化后，宿主关闭空闲 pi 进程并清空 base 缓存，使下一回合按新绑定重建，但不打断进行中的回合。`/` 菜单按 `user_invocable` 过滤技能，`@` 只引用文件/文件夹并转为绝对路径引用、不读取文件内容。

**Considered Options**: 让子代理共享父 pi 进程（难以并发取消与权限隔离）；为时间线单独建数据库而不复用会话归属（树/讨论/报告难以与回退、归档和工作区一致）；在报告调度中直接调用模型而不经过 runner/片段门禁（无模型时静默产生空报告或伪造摘要）；保留旧任务板与时间线并排显示（信息重复、右栏超出五 tab 布局）。

**Consequences**: 每个子代理占用一个 pi 进程，长对话与高并发受用户配置及本机资源约束；时间线报告会增加模型调用，当前默认周期由宿主 60s tick 驱动、无可配置 UI 开关，模型不可用时只显示中文跳过提示；MCP 网络端点仅支持 WinHTTP JSON POST 与基础事件流，暂不支持授权登录/OAuth；真实模型与真实外部 MCP 服务未纳入自动验收，需在具备凭据的环境手工验证。
