# JA-31 验收文档 — just-app 集成（把 JA-25/26/27/28/29/30 接进真实桌面壳）

- 工单：`.scratch/just-agent-uplift/issues/31-app-integration.md`（集成作者视角）
- 分支：`ticket/31-app-integration`；工作树：`D:/Project/just tree/31-app-integration`
- 工作树创建基线：main `063e9c2`。实现前按用户指示等待前置票，随后 `git merge main` 到 `d36a0c5`（含 JA-25/26/27/28/29/30 与 lead 联调提交 `3883a23`、`d36a0c5`）；**实际实现基线 = `d36a0c5`（也是提交时 main 的 HEAD）**。
- 提交：见本分支 HEAD（`feat(app): JA-31 …`，最终 hash 见交付回报与 `git log -1`）。

## 1. 允许路径与实际改动

| 路径 | 性质 | 说明 |
| --- | --- | --- |
| `crates/just-app/src/app.rs` | 允许 | 根视图接入：外壳、侧栏、顶栏、会话面板、设置、目录页、通知接线、模态/菜单、debug 走查场景、单测 |
| `crates/just-app/src/backend.rs` | 允许 | 后台边界 `AppCommand`/`AppNotice`/`AppAction` 扩展、统一调度真实服务、单测 |
| `crates/just-app/src/main.rs` | 允许 | `--self-check` 文案与断言更新到 JA-31 集成结果 |
| `crates/just-app/Cargo.toml` | 允许 | 新增依赖 `just-catalog-ui`、`just-desktop`、`raw-window-handle = \"0.6\"` |
| `crates/just-session/src/orchestrator.rs` | **审查后追加的窄范围联调许可** | 原始 pi 事件环形缓冲（上限 6000）+ `timeline_raw_events()`，让真实 `just-workbench::project_timeline` 有输入 |
| `crates/just-chat-ui/src/view.rs` | **审查后追加的窄范围联调许可** | ① 助手 Markdown 改走 `just-markdown`（GFM 表格/任务列表等）+ 代码块复制回调；② 新增 `ChatView::set_draft()` 供回退确认后回填目标消息 |
| `crates/just-chat-ui/Cargo.toml` | **Markdown 接入必需（说明）** | 增加 `just-markdown = { path = \"../just-markdown\" }`；否则 `view.rs` 的 `use just_markdown::…` 无法编译 |
| `docs/acceptance/31-app-integration.md` | 允许 | 本文件 |
| `README.md`、`crates/just-app/README.md`、`GLOSSARY.md` | 允许 | 当前能力、运行/验证方式、术语更新 |

未改动：其它 crate 源码、`crates/just-app/assets/**`、`build.rs`、根 `Cargo.toml`、`.gitignore`、其它工单文档。
`Cargo.lock` 被 cargo 因新增路径依赖自动改写（4 行），**按约束未 stage / 未提交**；若流水线要求 lock 与 manifest 同步，请由有根 `Cargo.lock` 写权限的集成者补提交。

## 2. 实现结果一览

### 2.1 真实后台边界（`backend.rs`）

- `AppBackend` 仍是唯一后台线程 `just-app-backend`；所有 SQLite / orchestrator / desktop / catalog 调用都在后台，UI 只入队与消费 `AppNotice`。
- `UiPreferencesSnapshot` 扩展为 JA-29 设置页全部字段 + 应用自有字段（收藏模型、折叠工作区、上次选中工作区/会话），全部 `#[serde(default)]`：旧存储（仅外观/字号/减动效/语言/启动/密度）可无损读取。
  - `to_settings_ui()` / `apply_settings_ui()` / `from_settings_ui()`：设置页回写只覆盖设置字段，保留应用自有字段。
  - `chat_preferences()` → `just_chat_ui::ChatPreferences`（默认发送模式、Enter 换行、智能列表、全屏输入、平滑流式 = smooth_streaming && !reduce_motion、受“模型分组收藏”开关约束的收藏模型）；`desktop_notifications()` → `just_desktop::NotificationPreferences`（音量 /100 夹取、事件开关与音效、提醒时机映射）；`send_mode()` → `SendMode::{Steer,FollowUp}`。
  - `preview_notification_sound(kind, volume)` 试听走真实 `just_desktop::play_sound`。
- `AppStateSnapshot` 增加 `all_conversations`：`publish_state` 用 `list_conversations(None)` 一次取全量，`conversations` 仍按当前工作区过滤（向后兼容）。
- 新 `AppCommand`：`UpdateWorkspaceDirectory`、`SetWorkspaceColor`、`SetWorkspaceIcon`、`ResetWorkspaceAppearance`、`SetWorkspacePinned`、`DeleteWorkspace`、`CreateConversation{workspace_id, preset_id}`、`CreateTempConversation{preset_id}`、`SetConversationUnread`、`MoveConversation`、`ForkConversation`、`LoadConversationExtras`、`SendWithMode`、`PolishPrompt`、`ExportMarkdown`、`ExportSessionLog`、`RestartSessionProcess`、`LoadNewConversationOptions`、`LoadCatalog`、`SaveUiPreferences`、`SetViewState`、`SetWindowHandle`、`GoalAction`、`RewindPreview`、`RewindExecute`。
- 新 `AppNotice`：`ConversationForked`、`WorkspaceDeleted`、`ContextUsage`、`GoalState`、`RewindStateNotice`、`PolishFinished`、`MarkdownReady`、`SessionLogSaved`、`NewConversationOptions`、`CatalogSnapshot`、`RewindPreviewReady`、`RewindApplied`、`AlertRaised`。
- 后台会话事件接线：`run_backend` 订阅 `orchestrator.subscribe()`，每轮循环 `drain_session_events()`：
  - `TurnChanged`：终态 `Completed` → `TurnCompleted`、`Failed/Interrupted` → `TurnFailed`、`Aborted` 不提醒；按 `(conversation_id, turn_id, outcome)` 去重。
  - `InteractionPending`：审批 → `ApprovalRequested`，其它（追问/等待）→ `QuestionAsked`；按 `interaction_id` 去重。
  - 未读：只在“非当前选中会话，或窗口不在前台”时调用真实 `set_conversation_unread(true)`；当前选中且前台不标未读。
  - 提醒：读 store 中真实通知偏好 → `prefs.should_alert(...)` → `play_sound` / `notify_system` / `flash_window` / `refresh_taskbar_badge(未读会话数)`；并发 `AlertRaised` 供 UI toast。
  - `StatusChanged` / `GoalChanged` / `RewindApplied` 触发 `push_conversation_extras`：重读 `context_usage` / `goal` / `rewind_state` 发 notice。
- `build_workbench_snapshot`：优先 `orchestrator.timeline_raw_events()` → `TimelineEventInput::from_raw` → `project_timeline`（JA-25 真实项目器）；无原始事件/空结果时回退 `timeline_from_transcript`（已补 `activity` / `details` / `expandable` / `turn` / `default_expanded`，工具名用 `timeline_activity_for_tool` 归类）。
- 新建对话：`create_conversation(workspace_id, preset_id)` 调 `create_conversation_with_preset`；`CreateTempConversation` 在 `<data-dir>/temp-workspaces/task-<millis>` 创建并注册“临时工作区”（`trusted=false`）后建会话。
- Goal：`GoalAction` 先读当前 `orchestrator.goal` 再按 `Create/Edit/Pause/Resume/Clear` 调 `create_goal/edit_goal/pause_goal/resume_goal/clear_goal`（携带当前 revision）；成功发 `GoalState` + `ActionSucceeded(GoalAction)`，失败回读并带 `error`。
- 回退：`RewindPreview` → `orchestrator.rewind_preview` → `RewindPreviewReady`；`RewindExecute` → `orchestrator.rewind_conversation` → `RewindApplied` + extras + publish。
- 导出：`ExportMarkdown` → `orchestrator.export_markdown` → `MarkdownReady`（UI 写剪贴板）；`ExportSessionLog` → `orchestrator.export_session_log`，写 `%USERPROFILE%/Downloads`（退回 `$HOME/Downloads`），`create_new` + 冲突追加 `-1..-N`，失败回滚删除已写文件，文件名经 `sanitize_file_name` 去掉路径分隔符，不覆盖已有文件。
- `RestartSessionProcess`：`close_conversation` + `open_conversation`（不删历史/元数据）。
- `SetViewState` / `SetWindowHandle`：前台切换时 `stop_flash_window` + 刷新任务栏徽标；保存 HWND 供通知/任务栏/闪烁 API 使用。
- `LoadCatalog`：真实 `Catalog::discover_skills` + `snapshot` → `CatalogSnapshot`；`LoadNewConversationOptions` → prompt preset 列表 + 默认解析（`resolved_default_prompt_preset_id`）。

### 2.2 根视图（`app.rs`）

- **外壳**：无边框自绘标题栏保留；捕获 `window.window_handle()` → `RawWindowHandle::Win32(hwnd)` 发 `SetWindowHandle`；每 tick 依据 `is_window_active()` 与选中会话发 `SetViewState`。
- **左侧栏**：
  - 顶部固定导航：新建任务 / 插件（→设置·技能与插件）/ MCP（→目录·MCP）/ Skill（→目录·Skill）。
  - 工作区按 pinned → `last_opened_at` → 名称排序；行含折叠箭头、自定义 Lucide 图标 + 颜色点、+ 新建对话、Pin/PinOff；点击工作区标题折叠/展开（不丢选中会话）；右键菜单：设置项目目录… / 颜色 ▸（12 个中性低饱和色板 + 重置）/ 图标 ▸（24 个 Lucide 图标 + 重置）/ 复制目录 / 置顶(取消置顶)工作区 / 信任(取消信任) / 从 Just Agent 移除…（仅移除注册，不删磁盘文件）。
  - 会话行：缩进、状态点（运行中 LoaderCircle、等待审批、失败/完成/空闲）、未读加粗 + accent 点、Pin/Archive 快捷按钮（hover 语义由组件提供）、右键菜单：置顶/取消置顶、重命名…、标为未读、分叉会话、复制 Session ID、在应用中打开 ▸、移动到工作区 ▸、归档、删除…。
  - 底栏：个性签名（空显示“添加个性签名…”，点击进入设置·个性化）+ 设置/主题紧凑图标。
- **顶栏**：工作区标题/路径 + 选中会话标题 + `对话 | 地图` 切换 + “会话面板 / 收起会话面板”。
- **中央**：会话视图在运行中于输入框上方显示“运行中发送”条：展示当前默认模式、`steer_input` 输入、切换模式、发送；发送走真实 `AppCommand::SendWithMode → orchestrator.send_with_mode`。目录页 `CenterView::Catalog(CatalogTab::{Skill,Mcp})` 嵌入 `just-catalog-ui::CatalogView`，`AppCatalogHost` 实现 `CatalogUiHost` 全部能力（开关/分组/增删改名/成员替换/保存 MCP/删除/导入技能/测试连接/重启服务器），直接调真实 `Catalog` 并返回权威快照。
- **会话面板**（右栏，默认收起）：标题含选中会话名 + 更多（复制会话为 Markdown / 下载 Session 日志 (JSONL) / 复制 Session ID / 在应用中打开 ▸ / 重启会话进程…）、刷新、收起；5 tabs（JA-32 03 改版）：会话 / 审阅 / 文件 / 时间线 / 侧边对话（旧 JA-31 验收时为 6 tabs；任务/上下文已按 03 需求移除，上下文保留在聊天输入区浮层）。
  - 审阅/文件：真实 workbench 快照；无文件改动显示中文空态。时间线：真实 `just-workbench-ui::Timeline`；任务：真实 `TaskBoard` + `TaskService`。
  - 上下文：由真实 `orchestrator.context_usage` 映射（0..100 → 0..1，`ContextCategory::{SystemPrompt,…}` → `ContextCategoryKind::{Context,Tools,Output,Other}`，`UsagePrecision` 映射，缺失保持未知不伪造 0）。
  - 侧边对话：沿用 just-ui/chat-ui 既有占位（“宿主未接入”），不在本票伪造数据。
- **设置页**：`ensure_settings_page` 重写；14 个分类由 `just-settings-ui` 提供（常规/外观/配置/个性化/MCP 服务器/Git 集成/环境/工作树/浏览器使用/电脑操控/已归档对话/通知/技能与插件/关于）。
  - 偏好回调先 `shared_prefs.apply_settings_ui(...)`（保留应用自有字段）再持久化；试听回调 `preview_notification_sound`。
  - 已归档对话：真实归档记录（`build_archived_items`：标题空白回落“新对话”、工作区名解析、终态标签），打开/取消归档/删除回调直接调 orchestrator；`shared_ui.pending_archived_action` 由 root pump 处理并同步设置页列表。
  - 扩展视图：电脑操控（`ComputerUseSettingsView`）、MCP 服务器与技能（`CatalogView` 两个实体实例存于 `settings_catalog_views`）；目录快照同时更新独立目录页与设置页内嵌视图。
  - 主题切换时已打开的 `CatalogView` 不会换肤（该 crate 无 `set_theme`），重新进入即正确。
- **新建任务 / 临时工作区**：`NewTask` 模态列出信任/不信任全部工作区（含“临时工作区（不绑定项目，建在应用数据目录）”选项）与 Agent 预设单选（默认项用 `resolved_default_prompt_preset_id` 标 “默认”，内置/用户预设分别标注“追加/默认”）；确认后 `CreateConversation{workspace_id: Option, preset_id}` 或 `CreateTempConversation`。
- **模态**：`NewTask`、`WorkspaceDirectory`、`DeleteWorkspace`（明确“仅移除注册不删磁盘文件”）、`RestartSession`、`RewindPreview`（轮次/目标原文/运行中警告/文件检查点 changes+skipped；`files.available == false` 时不显示“回退对话和文件”，只留“仅回退对话”）。其余既有模态保留。
- **Toast**：错误/成功/通知提醒；Session 日志保存成功后 toast 带“在资源管理器中显示”（`just_desktop::open_in_app` 打开父目录）。
- **统一会话事件处理**：`chat_event_subscription` 订阅 ChatView；`ChatViewEvent` 中偏好/润色/回退/目标/附件/停止等转成 `AppCommand` 或本地状态；`deferred_chat_draft` / `deferred_polish_result` / `deferred_modal_text` 在 render 中应用到真实 widget；`apply_chat_extras` 把上下文/目标/回退状态灌入 ChatView。
- **启动恢复**：首次 `State` 到达时把 `ui_preferences` 灌入 `shared_prefs` → `apply_preferences`（主题/动效/时间线默认展开/聊天偏好/设置页/已归档）→ `restore_startup_selection` 按偏好恢复上次工作区/会话（`restore_last_session` 时；`new_conversation` 不恢复会话），之后每次选择变化 `remember_selection` 持久化。
- **偏好热更新**：pump 每 tick 从 `shared_prefs`（设置页/侧栏/主题按钮共享的 `Arc<Mutex<UiPreferencesSnapshot>>`）读回，与 `last_applied_preferences` 比较后 `apply_preferences`，无需重启。

### 2.3 窄范围上游适配

- `just-session/src/orchestrator.rs`：`RawPiTimelineEvent { at_ms, raw }` + `TIMELINE_EVENT_LIMIT = 6000`；`RuntimeState`/`PersistedState` 加 `timeline_events`（serde default）；`handle_pi_event` 对非空且非 `MessageDelta` 的原始 pi 事件做有界记录并置 `persist=true`；新增 `SessionOrchestrator::timeline_raw_events(&self, conversation_id)`。加载/分叉/持久化均带上该缓冲。
- `just-chat-ui/src/view.rs`：助手条目改 `just_markdown::{parse, render_markdown, MarkdownOptions}`，`id_prefix = chat-md-<entry_id>`，代码块复制走 `cx.write_to_clipboard`；删除旧的简化代码卡渲染；新增 `ChatView::set_draft(text, window, cx)`（替换草稿、清错、跟随尾部）。
- `just-chat-ui/Cargo.toml`：新增 `just-markdown` 路径依赖。

### 2.4 `main.rs`

- `SettingsSection` 改为 `just_settings_ui::SettingsSection`；`--self-check` 断言 14 个设置分类中文标签、6 个会话面板 tab、Markdown 引擎标识；输出 `markdown=just-markdown session_panel_tabs=6 settings_sections=14`。

## 3. 走查证据（真实桌面）

环境：Windows，屏幕 1920×1080 物理 @150%（PowerShell 进程 DPI-aware 后窗口 RECT = 1942×1241，即 1280×820 逻辑 + 边框；960×600 逻辑 → 1462×911）。截图用 `PrintWindow(flag=2)`（DPI-aware PowerShell 脚本，见 `.scratch/ja31-copy.ps1`），与 `CopyFromScreen` 结果逐像素一致。截图与隔离数据目录在 `D:/Project/12.29 Just Agent/.scratch/ja31-{shots,data,data2,data-release}`，**全部未入库**。

### 3.1 debug 场景截图（隔离 SQLite 演示数据，`JUST_AGENT_UI_SCENARIO` / `JUST_AGENT_UI_SIZE`，仅 debug 构建存在）

| 截图（ja31-shots/） | 场景 | 实测结论 |
| --- | --- | --- |
| `smoke-chat2-dpi.png` | `chat`（1280×820 逻辑，暗色） | 侧栏新布局（品牌/固定导航/工作区折叠/图标点/状态点/快捷 Pin/归档/签名/设置·主题）；顶栏工作区 + 选中会话 + 对话/地图 + 会话面板；ChatView 含目标之前的新输入区（+ / 完全访问 / 电脑操作开关 / 引导 / 默认模型·默认 / 发送）；底部提示与骨架正常，无裁切 |
| `1280-workspace-menu.png` | `ja31-workspace-menu` | 工作区右键菜单 7 项正确渲染（设置项目目录/颜色▸/图标▸/复制目录/置顶/取消信任/移除…），危险项 danger 色 |
| `1280-workspace-color.png` | `ja31-workspace-color` | 颜色子页：12 个中性低饱和色块 + 重置颜色 + ‹返回；**修复 hex 解析后色块为真实灰/蓝/绿低饱和色** |
| `1280-workspace-icon.png` | `ja31-workspace-icon` | 图标子页：“工作区 Lucide 图标”4×6 网格 + 重置图标 + ‹返回 |
| `1280-conversation-menu.png` | `ja31-conversation-menu` | 会话右键菜单：取消置顶/重命名…/标为未读/分叉会话/复制 Session ID/在应用中打开▸/移动到工作区▸/归档/删除… |
| `1280-new-task.png` | `ja31-new-task` | 新建任务模态：3 个真实工作区 + 临时工作区选项；Agent 预设 “Just 默认（追加/默认 ✓）”“发布检查助手（追加）”；取消/创建任务 |
| `1280-rewind-preview.png` | `ja31-rewind`（真实 `rewind_preview` 后端） | 回退确认模态：第 1 轮 / 撤回 7 个条目 / 目标原文 / 文件检查点不可用原因；修复后无检查点时不再显示危险按钮 |
| `1280-goal.png` | `ja31-goal`（真实 `GoalAction::Create`） | ChatView 出现目标条“◎ 目标 … 进行中 轮次 0/32 暂停 编辑 清空”+ toast “已更新目标”；目标写入 SQLite |
| `1280-session-panel-more.png` | `ja31-session-panel-more` | 会话面板展开：标题含会话名、更多/刷新/收起、5 tabs（JA-32 03 改版）；更多菜单 5 项（复制 Markdown / 下载 Session 日志 (JSONL) / 复制 Session ID / 在应用中打开▸ / 重启会话进程…） |
| `1280-settings-notifications.png` | `ja31-settings-notifications` | 整窗设置页 14 分类；通知页四类事件开关 + 音效/试听 + 音量 + 系统通知/角标/闪烁 |
| `1280-settings-personalization.png` | `ja31-settings-personalization` | 个性化：个性签名输入保存、Enter 行为、智能列表、全屏输入、提示词润色、平滑流式、Codex 推理滑条、模型分组收藏（真实设置页字段） |
| `1280-settings-archived.png` | `ja31-settings-archived` | 已归档对话列出真实归档记录“整理发布前的验收清单 · 工作区: Just Agent”并提供打开/取消归档/删除 |
| `1280-catalog-mcp.png` | `ja31-catalog-mcp` | 独立目录页嵌入 `CatalogView`：返回 / 技能与 MCP / 工作区徽标已信任 / Skill·MCP 分段与计数 / 搜索 / 作用域 / 分组筛选 / 新增 MCP / 分组管理 / 列表与详情三栏（隔离数据无配置故为空态，非假数据） |
| `960-chat-dark.png` | `chat` @960×600 | 最小窗口无横向溢出：顶栏压缩截断路径仍容纳标题与三按钮；输入区工具行完整；底栏签名/设置/主题可见 |
| `1280-chat-light.png` | `ja31-chat-light`（真实偏好持久化后读取） | 浅色主题整窗一致（侧栏/顶栏/目标条/输入区/底栏）；在 `ja31-data` 上重启后目标条仍在，说明目标状态由后端 extras 恢复 |
| `release-start.png` 等（见 3.2） | release 实机 | 见下 |

较早的 `smoke-chat.png` / `smoke-chat2.png` 为未 DPI-aware 的半幅图，仅作废片保留，不作为证据。

### 3.2 release 构建真实鼠标点击（`target/release/just-app.exe`，全新隔离数据 `ja31-data-release`）

用 `SetCursorPos + mouse_event` 在真实窗口上发送左键点击（`.scratch/ja31-click.ps1`）：

1. `release-start.png`：冷启动只加载数据、恢复不到上次选择 → 顶栏“未选择工作区 / 未选择会话”，中央真实空态“选择一个工作区 / 添加工作区 / Ctrl+B 侧栏 / Ctrl+Shift+L 外观”，侧栏仍列出全部工作区及其会话（来自 `all_conversations`）。
2. 点击侧栏会话“修复会话恢复后输入框丢失草稿” → `release-click-conv.png`：该行高亮，顶栏与 ChatView 标题切换为该会话，输入区更新为“演示模型 · 默认”（**真实 on_click → 选中 → LoadConversationExtras/State 驱动**）。
3. 点击固定导航“新建任务” → `release-click-newtask.png`：模态打开并已加载真实预设。
4. 点击“创建任务” → `release-created-task.png`：模态关闭；侧栏在位图工作区下新增并选中“新对话”；顶部标题/输入区切换到新会话（模型解析为“演示模型 · 默认”）。**真实 `CreateConversation` 全链路通过**。
5. 点击顶栏“会话面板” → `release-panel-open.png`：右栏展开为会话面板（JA-32 03 起默认“会话”tab，5 tabs），按钮变为“收起会话面板”。
6. 点击固定导航“插件” → `release-extensions-settings.png`：进入整窗设置并定位到“技能与插件”（左侧 14 分类高亮正确），内嵌 `CatalogView`（Skill·MCP 0 项，真实空态）与“插件（等待宿主接入）”占位。

### 3.3 走查中发现并已修复的问题

1. **工作区颜色色板全变粉红**（`1280-workspace-color` 首拍）：`parse_hex_color` 误用 `rgba(0xff000000 | value)`（gpui 的 `rgba` 是 `0xRRGGBBAA` 打包序），导致 R 恒为 0xFF。改为 `gpui::rgb(value)`（0xRRGGBB 不透明）；新增单测按通道断言 `#8A8F98` → R=0x8A/G=0x8F/B=0x98/A=1，并遍历全部 12 色板。重拍确认色块为中性色。
2. **无文件检查点时仍显示“回退对话和文件”**：预览里 `files.available == false` 时隐藏该按钮，只保留“仅回退对话 / 取消”。
3. **release 下 `JustAgentApp::select_workspace` 未被使用**（仅 debug 走查场景调用）：加 `#[cfg(debug_assertions)]`；release 构建 `just-app` 零 warning。

## 4. 验证命令与实测结果

均为本工作树、离线执行：

| 命令 | 退出码 | 结果 |
| --- | --- | --- |
| `cargo fmt --all -- --check` | 0 | 无 diff（`cargo fmt --all` 后复查） |
| `cargo check --offline --all-targets -p just-app` | 0 | 无 error/warning（仅其它 crate 既有 manifest lint 提示） |
| `cargo clippy --offline --all-targets -- -D warnings` | 0 | 全工作区通过；仅 `just-plugin-host`/`just-platform-win`/`just-pi` 既有 `missing [lints]` manifest 提示（非代码告警） |
| `cargo test --offline`（全工作区） | 0 | **106 个 test result 分组：773 passed / 0 failed / 4 ignored**（含 `just-session` session_platform 9 项 ~121s，全部通过） |
| `cargo test --offline -p just-app` | 0 | **19 passed**：lib 11 项（全部为本次新增：app 7 + backend 4）+ bin 6 项（既有）+ 集成 2 项（`--self-check` / `--help` 真实进程） |
| `cargo build --release --offline -p just-app --bin just-app` | 0 | 产出 `target/release/just-app.exe`（33,041,408 B）；完成后仅 3 个既有 manifest lint 提示，`just-app` 零告警 |
| `target/release/just-app.exe --self-check` | 0 | `just-app self-check: OK` / `app: theme=dark sidebar=expanded review=collapsed settings=closed workspace=unselected` / `chat-ui: composer_options=4 markdown=just-markdown session_panel_tabs=6 settings_sections=14` / `window=1280x820 min=960x600` |
| debug `cargo build --offline -p just-app` + `seed_ui_demo` + 逐场景截图 | 0 | 见 §3.1 |
| release 启动 + 6 次真实点击 + 截图 | 0 | 见 §3.2（日志无 panic / error） |

新增单测覆盖：

- `backend::tests::ui_preferences_roundtrip_and_legacy_storage_compat`：默认序列化回环；仅 6 字段的旧 JSON 兼容（新字段回落默认）；空对象/未知字段宽容读取。
- `backend::tests::ui_preferences_apply_settings_ui_preserves_app_fields_and_maps_chat_and_desktop`：设置页回写保留收藏/折叠/上次选中；字符串枚举与设置页读回一致；音量 150 → 夹到 100；`ChatPreferences` 的发送模式/Enter/列表/全屏/平滑流式与 reduce_motion、收藏开关；`NotificationPreferences` 卷映射、时机映射（Always / BackgroundOnly / OtherAppsOnly→WhenUnfocused）、事件开关与音效。
- `backend::tests::sanitize_and_save_session_log_never_escape_or_overwrite`：路径分隔符/空名清理；注入临时目录写入同名文件自动 `-1`、内容不覆盖、`..\..\` 不逃逸、无扩展名冲突、空文件名回落。
- `backend::tests::timeline_activity_for_tool_matches_known_tool_families`：edit/write/read/shell/subagent/computer/skill/unknown 归类（含 `functions.` 前缀与 `fs/` 命名空间）。
- `app::tests::parse_hex_color_returns_opaque_rgb_channels`、`workspace_collapse_toggle_and_icon_lookup`、`theme_resolution_follows_saved_appearance`、`archived_items_project_only_archived_conversations`、`context_usage_maps_ratios_categories_and_optional_fields`、`goal_state_maps_phase_rounds_and_error_priority`、`rewind_state_maps_reverted_entries_and_ghost_rounds`。

## 5. 未测项、范围与已知限制（如实）

- **真实 pi 运行时 / 真实模型未测**：本机未暂存 `.runtime/pi`，没有真实 pi 可驱动。因此以下路径只验证到“编译 + 后端契约/假数据（演示 SQLite）+ 空 pi 下可开窗”的层级：真实流式回复、真实思考/工具卡/Markdown 长文、真实 `polish_prompt` 结果、真实 `export_session_log` JSONL 落盘（逻辑与文件名/唯一性有单测）、`export_markdown` 剪贴板结果、以及 Goal 的自动续跑驱动（截图目标为“进行中 0/32”，未产生真实自动回合；JA-30 后端测试用 fake pi 覆盖）。
- **通知的听/看与激活未人工验证**：`play_sound`/`notify_system`/`flash_window`/`refresh_taskbar_badge`/`take_activated_session` 已接线并产 `AlertRaised`，但自动走查无法听音或点系统通知；单测只覆盖偏好映射。最小化与“其他应用覆盖”不可区分：GPUI 只暴露 `is_window_active()`，非前台统一按 BackgroundVisible；设置页 `BackgroundOnly` 与 `OtherAppsOnly` 都映射 `SoundTrigger::WhenUnfocused`。
- **ChatView 自身发送路径仍未接 `send_with_mode`**（上游 ChatWorker 限制）：运行中发送/引导/排队通过输入区上方“运行中发送”条走真实 `AppCommand::SendWithMode → orchestrator.send_with_mode`；Busy 状态下 ChatView 草稿不会直接调用该模式。
- **润色开关关闭**时宿主拒绝 `PolishPrompt` 并回错误；ChatView 既有润色触发按钮的显隐未改（仍由宿主裁决）。`codex_reasoning_slider` 已持久化并映射进快照，但 ChatView 既有推理档位下拉未改成滑条控件（JA-28 未提供对应 API）。
- **`CatalogView` 无 `set_theme`**：主题切换时已打开的目录页不换肤，重新进入正确；设置在窄窗口（1280 逻辑、内容区约 1040px 再嵌三栏）时右侧详情列显得很窄，可改用独立目录页全宽查看。
- **会话面板“侧边对话”** 仍是既有占位（未发送/保存侧边消息）；此外面板里的审阅/文件/时间线/任务内容依赖当前会话的 workbench 数据，本次 seed 会话无真实文件改动/时间线事件，故只看到真实空态与 tab 骨架（时间线投影器接线由 JA-25 单测与本票后端路径复用保证，未在 GUI 里看到真实工具时间线条目）。
- **未逐个真实点击的交互**：工作区颜色/图标选择、取消信任、移除工作区、移动/分叉/归档/删除会话、通知开关与试听、回退执行按钮（只验证了预览模态与展示；“执行回退”由 JA-30 后端测试覆盖）、导出 Markdown / 下载日志按钮、重启会话进程。这些处理函数已接线、共享已单测/已跑通的命令路径，但本次 release 手点只覆盖 §3.2 的 6 步。
- **未跑**：`tests/e2e` 独立 crate 与 `scripts/acceptance.ps1`（不在本票允许改动范围内，且需要更长运行/可能写 docs 生成物）；未做 CPU/内存/GPU 帧率基准。
- **`Cargo.lock`**：cargo 自动更新但按约束未提交；若 CI 使用 `--locked`，需要集成者补 lock。
- **走查脚本/数据/截图**位于主仓库工作区未跟踪目录 `.scratch/ja31-*`，不属于本分支提交。

## 6. 上游 API 观察与后续建议

- `just-session`：建议把原始 pi 事件（或归一化投影）纳入 `SessionEvent` 公共流，替代本票新增的 `timeline_raw_events()` 旁路，避免每个消费者各自轮询。
- `just-chat-ui`：建议官方暴露 `set_draft`（或 `ComposerController`）供回退回填/模板插入；`ChatWorker` 增加按 `SendMode` 发送的能力，让运行中引导/排队统一走 ChatView 自身；`ChatPreferences` 增加 `prompt_polish_enabled` / `reasoning_slider` 字段。
- `just-catalog-ui`：`CatalogView` 增加 `set_theme` 与响应式三栏阈值（窄容器改为可折叠详情）。
- `just-desktop`：若可拿到窗口最小化/被其它窗口遮挡状态（不只 `is_window_active`），可让 `BackgroundOnly` 与 `OtherAppsOnly` 真正区分。
- `just-settings-ui`：内嵌扩展视图在窄宽下的布局可提供 compact 模式。

## 7. 复现（隔离环境）

```powershell
# 1) 生成演示数据（真实 SQLite；目录必须不存在或为空）
cargo run -p just-app --example seed_ui_demo -- D:/JustUiDemo

# 2) debug 场景走查（环境变量仅 debug 生效）
$env:JUST_AGENT_UI_SCENARIO='ja31-goal'; $env:JUST_AGENT_UI_SIZE='1280x820'
cargo run -p just-app -- --data-dir D:\JustUiDemo --plugins-dir examples\workflow-plugins

# 3) 自检（release 或 debug 均可）
cargo run --release -p just-app -- --self-check

# 4) 全量验证
cargo fmt --all -- --check
cargo clippy --offline --all-targets -- -D warnings
cargo test --offline
cargo build --release --offline -p just-app --bin just-app
```

JA-31 新增 debug 场景：`ja31-workspace-menu`、`ja31-workspace-color`、`ja31-workspace-icon`、`ja31-conversation-menu`、`ja31-conversation-openwith`、`ja31-showcase-menu`、`ja31-new-task`、`ja31-workspace-directory`、`ja31-delete-workspace`、`ja31-restart-session`、`ja31-rewind`、`ja31-goal`、`ja31-session-panel-more`、`ja31-session-panel-context`、`ja31-catalog-mcp`、`ja31-catalog-skill`、`ja31-settings-notifications`、`ja31-settings-personalization`、`ja31-settings-archived`、`ja31-settings-mcp`、`ja31-settings-extensions`、`ja31-settings-config`、`ja31-chat-light`、`ja31-small-window`（另有既有 `chat`、`review-*`、`settings-*` 等）。仅用于把真实后端状态带到指定视图后截图，不做业务旁路；release 构建不编译。

## 8. JA-32 后续变更（集成后更新）

> 以上为 JA-31 当时验收记录；JA-32 合并后以下条目已被替换或扩展，最新集成验收见 [JA-32 验收文档](<32-extension-platform.md>)。

- 右栏 `ReviewTab` 由 6 项改为 **5 项**：会话 / 审阅 / 文件 / 时间线 / 侧边对话（默认会话）；任务/上下文不再占 tab，上下文仅在聊天输入区圆环浮层保留；旧任务板与旧活动时间线不再挂载，时间线 tab 由 `TaskTimelineView` 提供任务/时间脉络/报告。`review-tasks` dev 场景现在映射到会话 tab。
- 设置仍为 **14 个可见分类**，但顺序/名称更新为：常规 / 外观 / 配置 / 个性化 / Git 集成 / 环境 / 工作树 / 浏览器使用 / 电脑操控 / 已归档对话 / 通知 / 技能与插件 / 钩子与扩展 / 关于（`McpServers` 保留隐藏兼容变体）；配置新增子代理子页（`ConfigSubpage::ALL` 6 项）；环境页改为真实 pwsh7/Node/pi/Just 工具链检测，不再显示旧空态卡。
- `CatalogView` 重做为“技能｜连接器”共享面板并支持嵌入设置页、窄布局覆盖层、键盘可达与悬停浮层；`AppCatalogHost` 与后台共享同一 `Catalog`，运行时绑定经 `runtime_skill_bindings`/`runtime_mcp_servers` 并带失效机制。
- `/hooks` 打开真实 Hooks 与扩展设置；聊天输入区新增 `@`/`/` 菜单、手动 `/compact` 与 Hook 运行状态；子代理与会话面板、右栏开关持久化已接入（详见 03 handoff）。
- 集成后自检：`session_panel_tabs=5 settings_sections=14`；本仓库 JA-32 集成实测见 [验收 32 §2](<32-extension-platform.md#2-自动验证命令与实测结果集成-worktree离线>)。
