# just-app

Just Agent 桌面入口：真实导航根视图 `JustAgentApp` + `just-chat-ui::ChatView` + `just-catalog-ui::CatalogView` + `just-settings-ui::SettingsPage` + `just-workbench-ui` 任务时间线，纯 Rust 原生 GPUI，不使用 Electron/Tauri/WebView。JA-31 把 JA-25/26/27/28/29/30 的后端/UI crate 接入这一真实外壳（详见 `docs/acceptance/31-app-integration.md`）。JA-32 合并四路扩展能力（详见 `docs/acceptance/32-extension-platform.md`）。

## JA-32 集成要点（四路合并后）

- `RuntimeWiring::build(orchestrator, data_dir, plugins_dir, catalog, timeline)`：共享同一 `Catalog`/`TaskTimelineService`，构造 `RuntimeHost` + `SubagentManager`；`AppCatalogPort` 映射 `Catalog::runtime_skill_bindings/runtime_mcp_servers`。注册 10 个工具（5 子代理 + 5 时间线）；`RuntimeSubagentHooks` 接 Start/Stop；50ms 泵在父会话空闲时注入完成通知；60s tick 生成时间线周期报告（隔离一次性 pi runner + snapshot transcript provider）。
- `AppBackend::spawn_with_catalog_and_runtime` 统一后台线程：共享 catalog、runtime、timeline、subagent manager 与事件/通知泵；目录/信任/Hooks/扩展变更后关闭空闲 pi 进程并清空 runtime base 缓存，下一回合按新绑定重建（不打断进行中回合）。
- 目录、子代理、Hooks 管理与环境页视图注入设置页；`/hooks` 打开「钩子与扩展」分类；`/` 菜单按 `runtime_skill_bindings(...).filter(user_invocable)`；`@` 候选来自 `WorkspaceFileIndex`。
- 右栏 `ReviewTab` 5 项，Timeline 挂载 `TaskTimelineHost`/`TaskTimelineView`；子代理显示在会话 tab 与地图幽灵；schema v9（`subagents`、`task_timeline`）。
- JA-33 更新：应用构造改为 `KernelSupervisor::new` + `SessionOrchestrator::new_native`，由进程内 `just-kernel` 驱动（无 Node/pi 子进程）；设置可见分类 11 项；技能与连接器页对齐 `dsh-skill-mcp-panel`（保留跨工作区分组，去掉全局/项目分层三态）。
- 自动验证（JA-33）：`cargo fmt/check/clippy` 通过；`cargo test --workspace --offline` 全绿；`--self-check` 输出 `session_panel_tabs=5 settings_sections=11`。真实模型/真实外部连接器未测（单测用本地 mock SSE 服务）。

## 运行

```powershell
cargo run -p just-app
cargo run -p just-app -- --theme dark
cargo run -p just-app -- --theme smoke          # 默认深色，之后每 1.5 秒在深/浅之间自动切换
cargo run -p just-app -- --data-dir D:/just-data --plugins-dir examples/workflow-plugins
cargo run -p just-app -- --self-check           # 不创建窗口/不需要 GPU，检查根视图与集成结果后退出 0
cargo run -p just-app -- --help
```

- 默认窗口 1280×820，最小 960×600；Windows 上为无边框窗口 + 自绘标题栏（`TitlebarOptions.appears_transparent = true`；拖拽区 / 双击最大化 / 最小化 / 最大化(还原) / 关闭）。应用 ID `Just.Agent`；exe/任务栏/窗口图标由 `build.rs` 嵌入 `assets/just-icon.ico`。
- 默认深色主题；`--theme light` 指定浅色；主题也可在设置→外观或底栏图标切换并持久化。
- 原生内核：默认由 `KernelSupervisor` + `SessionOrchestrator::new_native` 驱动，不再需要 `.runtime/pi` 或 `JUST_AGENT_PI_ROOT`。未配置模型时窗口仍能打开、浏览对话、创建任务、使用设置/目录/目标/回退预览；发送会得到可读错误。
- 依赖：JA-31 新增 `just-catalog-ui`、`just-desktop`、`raw-window-handle = "0.6"`、`just-markdown`；JA-32 新增 `just-hooks`、`just-runtime`、`just-subagents`（`just-catalog`/`just-settings`/`just-ui` 等既有 crate 扩展）。

## 数据与边界

- 数据目录默认 `%LOCALAPPDATA%/Just/`：`just-agent.sqlite`（schema v10：工作区、对话元数据、设置、会话/目标/回退/检查点、旧 tasks 与 `subagents`/`task_timeline`、能力目录、`mcp_tool_overrides`、Hooks/扩展状态），`sessions/`（原生内核每对话会话记录与提示词），`temp-workspaces/`（临时工作区），`skills/`（应用技能库），`hooks.json`（声明式 Hook 配置）；外部技能根与项目 Hook 由目录/Hook 服务发现。
- 启动初始化（创建窗口之前）：`SqliteStore::open` → `SettingsService` → `KernelSupervisor::new` → `SessionOrchestrator::new_native`（有 PowerShell 7 时 `with_pwsh7`）→ 创建共享 `Catalog`/`TaskTimelineService` → `RuntimeWiring::build`（注册 SessionRuntimeProvider、子代理 hooks/manager、内核工具后端与周期报告 tick）→ 后台线程 `spawn_with_catalog_and_runtime`。不启动任何外部代理运行时。
- **主线程非阻塞边界（`backend::AppBackend`）**：GPUI 回调与 `render` 只读写内存模型或向无界 channel 入队，所有 SQLite/文件系统/orchestrator/desktop/catalog 调用都在 `just-app-backend` 线程执行。
  - `AppCommand` 覆盖：`SelectWorkspace`、`Refresh`、`CreateWorkspace`、`ToggleWorkspaceTrust`、`UpdateWorkspaceDirectory`、`SetWorkspaceColor`、`SetWorkspaceIcon`、`ResetWorkspaceAppearance`、`SetWorkspacePinned`、`DeleteWorkspace`、`CreateConversation{workspace_id, preset_id}`、`CreateTempConversation{preset_id}`、`RenameConversation`、`SetConversationPinned`、`SetConversationArchived`、`SetConversationUnread`、`MoveConversation`、`ForkConversation`、`DeleteConversation`、地图/工作流全部既有命令、`LoadWorkbench`、`LoadConversationExtras`、`SendWithMode`、`PolishPrompt`、`ExportMarkdown`、`ExportSessionLog`、`RestartSessionProcess`、`LoadNewConversationOptions`、`LoadCatalog`、`SaveUiPreferences`、`SetViewState`、`SetWindowHandle`、`GoalAction`、`RewindPreview`、`RewindExecute`、`Shutdown`。`submit` 只做 mpsc send 并立即返回。
  - `AppStateSnapshot` 同时给出 `all_conversations`（`list_conversations(None)`，侧栏分组用）与按选中工作区过滤的 `conversations`（向后兼容）；设置摘要含默认权限、提供商/模型、提示词预设（含 id）与 `resolved_default_prompt_preset_id`；`UiPreferencesSnapshot` 含 JA-29 全部字段 + 收藏模型/折叠工作区/上次选中，旧 JSON 无损兼容。
  - 通知与未读由后台线程消费真实 `SessionEvent`：回合终态 Completed/Failed/Interrupted/Aborted、审批/追问 `InteractionPending`；按偏好调用真实 `just_desktop::{play_sound,notify_system,flash_window,refresh_taskbar_badge,stop_flash_window,shutdown_notifications}`；`take_activated_session` 轮询系统通知点击并激活到对应会话。
  - 目标/回退：`GoalAction` 读当前 goal → create/edit/pause/resume/clear（带 revision）；`RewindPreview` 只读预览；`RewindExecute` 执行并刷新 extras。`ExportSessionLog` 写 `%USERPROFILE%/Downloads`（冲突自动 `-1..`、不覆盖、失败回滚）；`ExportMarkdown` 结果交 UI 写剪贴板。
  - 时间线：旧工作台活动投影 `build_workbench_snapshot` 优先 `orchestrator.timeline_raw_events()` → `project_timeline`（保留兼容）；右栏「时间线」现由 `TaskTimelineService`/`TaskTimelineView` 驱动，`TimelineChanged` 经 `drain_timeline_events` 刷新，`sync_timeline_running_flags` 同步运行状态；周期报告由 `runtime_wiring` 的 60s tick 通过隔离 runner 生成。
  - 根 pump 每 50ms 非阻塞 drain `SessionEvent`、`AppNotice`、chat 事件与 `shared_prefs`；workbench 刷新节流 ≥500ms；窗口释放只向后台发 `Shutdown`，orchestrator 交给独立 `just-app-shutdown` 线程关闭，不在 UI 线程等待 pi。

## 界面与操作

- **左栏**：固定导航（新建任务/插件/MCP/Skill）+ 工作区分组（折叠、自定义颜色/图标、置顶、+ 新建对话、右键：设置项目目录/颜色/图标/复制目录/置顶/信任/移除注册）+ 会话行（状态点/未读点/Pin/归档按钮/右键：置顶/重命名/标为未读/分叉/复制 Session ID/在应用中打开/移动到工作区/归档/删除）+ 底栏个性签名/Settings/主题。
- **中央**：未选工作区的真实空态；选中会话的 `ChatView`（Markdown/代码复制、偏好热更新、润色、附件、上下文/目标/回退状态、运行中发送条）；`CenterView::Catalog` 承载 Skill/MCP 独立目录页；地图视图保留。
- **会话面板**（右栏）：顶栏最左与右侧同步的展开/收起按钮；更多/刷新/收起；5 tabs（会话/审阅/文件/时间线/侧边对话）；会话页显示环境（工作区/主目录）与当前会话可达子智能体（状态/实时耗时/自动折叠/点击打开/父级面包屑）；更多菜单：复制 Markdown、下载 Session 日志 (JSONL)、复制 Session ID、在应用中打开 ▸、重启会话进程…；展开状态、当前 tab 与宽度持久化。
- **模态**：新建任务（工作区 + 临时工作区 + Agent 预设）、设置项目目录、移除工作区确认（仅移除注册）、重启会话进程确认、回退预览确认；既有新建/重命名/删除/启动工作流模态保留。
- **设置页**（整窗）：11 个可见分类（常规/外观/配置[含子代理子页]/个性化/环境/电脑操控/已归档对话/通知/技能与插件/钩子与扩展/关于；Git 集成/工作树/浏览器使用入口已注释隐藏，旧值归一到常规）；环境页真实工具链与 pwsh7 路径，钩子与扩展页管理声明式 Hook；偏好写回保留应用自有字段并热更新；通知可试听；已归档对话真实列表；电脑操控注入真实视图，技能与插件内嵌共享 `CatalogView`。
- **通知/未读**：仅后台会话或窗口不在前台时标未读并提醒；前台交互不打扰；点击系统通知回到对应会话并清除未读。
- **快捷键**：`Ctrl+B` 折叠/展开侧栏；`Ctrl+Shift+L` 切换深浅；`Esc` 逐层关闭菜单→模态→设置→审阅。

## --self-check

不调用 `gpui_platform::application()`、不创建窗口/GPU、不启动任何代理运行时、不读写真实用户数据：检查 `AppUiState` 默认值、主题 token、空态文案、窗口常量、设置分类 11 项中文标签、会话面板 5 tabs、Composer 4 组选项、Markdown 引擎标识后退出 0。实际输出示例：

```text
just-app self-check: OK
  app: theme=dark sidebar=expanded review=collapsed settings=closed workspace=unselected
  chat-ui: composer_options=4 markdown=just-markdown session_panel_tabs=5 settings_sections=11
  window=1280x820 min=960x600
```

`tests/self_check.rs` 真正启动二进制执行 `--self-check` 与 `--help`。

## 验证

```powershell
cargo fmt --all -- --check
cargo clippy --offline --all-targets -- -D warnings
cargo test --offline -p just-app
cargo test --offline
cargo build --release --offline -p just-app --bin just-app
./target/release/just-app.exe --self-check
```

- 近期实测（JA-32 集成）：全工作区 `cargo test --offline` **124 个 test result 分组 / 957 passed / 0 failed / 4 ignored**；`cargo fmt/check/clippy` 通过；`--self-check` 与 `layout_probe`（80 anchors / 209 lines）通过；`tests/e2e` 独立 crate 编译检查通过。详见 `docs/acceptance/32-extension-platform.md`。
- `app::tests`：`parse_hex_color_returns_opaque_rgb_channels`、`workspace_collapse_toggle_and_icon_lookup`、`theme_resolution_follows_saved_appearance`、`archived_items_project_only_archived_conversations`、`context_usage_maps_ratios_categories_and_optional_fields`、`goal_state_maps_phase_rounds_and_error_priority`、`rewind_state_maps_reverted_entries_and_ghost_rounds`。
- `backend::tests`：`ui_preferences_roundtrip_and_legacy_storage_compat`、`ui_preferences_apply_settings_ui_preserves_app_fields_and_maps_chat_and_desktop`、`sanitize_and_save_session_log_never_escape_or_overwrite`、`timeline_activity_for_tool_matches_known_tool_families`。
- 真实模型网络请求、真实通知声音/系统通知点击不在自动化单测内；真实 pi 未暂存时相关往返只到可读错误层（见验收文档未测项）。

## 视觉走查（debug 构建专用场景；release 已编译掉）

```powershell
# 1) 生成隔离数据目录（必须为空；写入真实 SQLite：工作区/对话/持久化 transcript/任务/设置/归档/预设/模型）
cargo run -p just-app --example seed_ui_demo -- D:/JustUiDemo
# 2) 启动到指定界面（环境变量只在 debug 构建存在）
$env:JUST_AGENT_UI_SCENARIO='ja31-goal'; $env:JUST_AGENT_UI_SIZE='1280x820'
cargo run -p just-app -- --data-dir D:\JustUiDemo --plugins-dir examples\workflow-plugins
```

- 既有场景：`empty`、`chat`、`chat-empty`、`map`、`map-inspector`、`map-context`、`map-palette`、`review`、`review-tasks`（JA-32 起映射会话 tab）、`review-timeline`（JA-32 起渲染真实 `TaskTimelineView`）、`settings-*`、`modal-*`、`toast`、`error`。
- JA-31 场景：`ja31-workspace-menu` / `ja31-workspace-color` / `ja31-workspace-icon`、`ja31-conversation-menu` / `ja31-conversation-openwith`、`ja31-new-task`、`ja31-workspace-directory`、`ja31-delete-workspace`、`ja31-restart-session`、`ja31-rewind`、`ja31-goal`、`ja31-session-panel-more` / `ja31-session-panel-context`、`ja31-catalog-mcp` / `ja31-catalog-skill`、`ja31-settings-notifications` / `ja31-settings-personalization` / `ja31-settings-archived` / `ja31-settings-mcp` / `ja31-settings-extensions` / `ja31-settings-config`、`ja31-chat-light`、`ja31-small-window`、`ja31-showcase-menu`。驱动只调用现有 UI 导航方法或提交真实 `AppCommand`（如 `RewindPreview`、`GoalAction::Create`），不旁路业务、不向视图注入假数据；release 不编译。
- 结论、截图清单、release 真实点击记录与未测项见 `docs/acceptance/31-app-integration.md`；JA-24 的逐项截图与 DPI 说明见 `docs/acceptance/24-ui-polish-review.md`。

## 借用与取舍

- 沿用 Codex 风格三栏/安静深色底、默认收起的右会话面板，以及 `just-ui` 既有 token/图标/组件；`just-app/app.rs` 是真实根视图，不再是静态演示 `CodexShell`。
- 参考 DSH/Codex 的“批准/提问优先、一次一个、保留草稿”交互，由 `just-chat-ui` 承担，根视图只负责导航/工作区/对话元数据/集成。
- 目录选择复用 GPUI 0.3 在 Windows 上的原生 `prompt_for_paths`；通知/任务栏/系统提示音复用 `just-desktop` 原生实现，不引入 Electron/WebView 或额外 GUI 运行时。
- 运行中发送因 ChatWorker 尚不支持 `send_with_mode`，由输入区上方“运行中发送”条直接提交真实后端命令；不伪造排队/引导状态。
