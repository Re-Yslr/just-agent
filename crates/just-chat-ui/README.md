# just-chat-ui

JA-10 的主聊天视图（GPUI）：纯 UI 模型 + `ChatView` entity + 可复用单行 `TextInput` + 非阻塞后台 worker。
全部颜色/圆角/间距/字号来自 `just-ui` 主题 token（JA-22 起默认暗色石墨、黑白灰中性强调；仅错误/危险用低饱和暖色），图标使用 `just-ui` 的 Lucide 子集；不直接访问 SQLite/网络，通过 `just-session` API 驱动。本 crate 不含 raw rgb/rgba 颜色字面量。

## 非阻塞后台 worker（主线程边界）

`SessionOrchestrator` 的 `send` / `wait_turn` / `stop` / `respond_*` / `set_*` 以及首次 `snapshot`/`session_options` 都可能同步阻塞（`send` 会等待 pi prompt-ack，最长 `request_timeout` 默认 10 秒）。**GPUI 主线程与任何 UI 回调不得直接调用这些方法。**

- `worker` 模块提供 `ChatWorker`：`ChatWorker::spawn(orchestrator, conversation_id)` 只订阅事件、创建无界 channel 并启动命名后台线程后立即返回；初始 `open_conversation` / `session_options` 在 worker 线程完成，经 `ChatWorkerNotice::State` 回填。
- `ChatWorker::submit(ChatCommand) -> Result<(), String>` 只做 mpsc 入队，立即返回；后台线程串行执行命令并可能在 prompt-ack 处等待。命令包括 `Send{text}`、`Stop`、`Retry{text}`、`AnswerApproval{...}`、`RespondInteraction{...}`、`SetModel`、`SetThinking`、`SetPromptPreset`、`SetPermission`、`Reload`。
- 通知 `ChatWorkerNotice::{State{snapshot, options}, Error{message}}` 与 `SessionEvent` 均由 UI 的 `cx.spawn` pump 每 30ms 非阻塞 drain（`try_recv_event` / `try_recv_notice`）；`recv_event_timeout` / `recv_notice_timeout` 仅供非 UI 测试使用。worker 线程在命令失败时发送 `Error`，不会 panic 到 UI。
- `ChatWorker` 的 Drop 不 join 线程（避免 UI 线程反向阻塞关闭）；channel 关闭后 worker 退出并释放其 orchestrator clone。

## 模块

- `model`：`ChatUiModel`、`ChatOptions`、`ComposerMenu`、`ComposerMode`、`parse_code_blocks`、`ContentBlock`、中文标签 helper；纯 Rust，可无窗口单元测试。
- `input`：`TextInput`（GPUI entity，中文 IME + 选择/剪贴板 + 光标 + Enter 提交事件 `TextInputEvent::Submitted`）。
- `worker`：`ChatWorker`、`ChatCommand`、`ChatWorkerNotice`（纯 std 线程 + mpsc，不依赖 GPUI）。
- `view`：`ChatView`（GPUI entity）。

## 挂载

```rust
use just_chat_ui::ChatView;
use just_session::SessionOrchestrator;
use just_ui::theme::ThemeMode;

let chat = cx.new(|cx| {
    ChatView::new(orchestrator.clone(), conversation_id.clone(), ThemeMode::Dark, cx)
        .with_reduce_motion(false)
});
// 任意 GPUI 容器中：
// .child(chat.clone())
```

`ChatView::new` **立即返回、不读 SQLite、不启动 pi**：先以 `ChatUiModel::loading(conversation_id)`（“正在打开对话…”占位）渲染，同时 `ChatWorker::spawn` 启动后台线程；打开/读取选项失败会转成可读错误条（初始加载失败为 `unavailable` 模型），不会 panic。pump 每 30ms drain `SessionEvent` 与 worker 通知并更新模型；切换会话时由外层重建 `ChatView` 即可。

公开方法：`view_model() -> &ChatUiModel`、`conversation_id()`、`set_theme(mode, cx)`、`reload(cx)`（通过 worker 入队 `ChatCommand::Reload`）、`reduce_motion()`、`set_reduce_motion(bool, cx)` 与 builder `with_reduce_motion(bool)`（默认 false，本地偏好；GPUI 全局 `App::reduce_motion` 也会自动生效）。

## 交互与渲染

- **顶栏**：会话标题（空标题显示“新对话”）、状态中文 badge（空闲/运行中/等待审批/停止中/出错等）、当前生效提示词预设名。
- **消息区**（空态显示“开始新的对话”与提示）：
  - 用户：右对齐气泡（`surface_muted`）；
  - 助手：`Just` 标签 + 流式正文；围栏代码块以等宽字体卡片展示（代码头部“代码 · rust”或“代码”）；流式/取消/中断/出错有状态 badge；
  - 思考：可折叠行“思考过程 + 状态”，展开显示次要文本；
  - 工具卡：友好中文名 + 原始工具名 + 状态 badge（运行中/已完成/失败/已取消/已中断）+ 有界摘要；失败错误始终在卡内显示；点击展开参数 JSON/结果文本/耗时；
  - 通知：info/warning/error 行或 danger 框；
  - 新事件到来时自动滚动到底部。
- **交互面板**（位于 transcript 与 Composer 之间，一次只显示最早创建的 `PendingInteraction`，其余提示“另有 N 个待处理”）：
  - 权限审批：Shield 标题 + 工具友好名/原始名/目标摘要 + 中文策略原因 + 「仅此次允许 / 本会话允许 / 始终允许 / 拒绝」四按钮；
  - 普通 confirm / select / input / editor：分别渲染确认/取消、选项按钮、输入提示（下方 Composer 输入作为回答，Enter 或「提交回答」提交）/取消；editor 预填内容在输入为空时使用；
  - 审批/追问显示期间 Composer 草稿保留不清空；处理完最后一个 Pending 后自动把焦点还给输入框。
- **错误条**：会话打开/发送/切换失败或会话级错误时显示；若 `last_turn` 为 Failed/Interrupted 且当前空闲，提供「重试」（重新发送该回合的用户消息；Failed 时 orchestrator 已回滚用户气泡，不会重复）。
- **细微过渡（JA-22）**：思考展开正文、工具卡展开详情（参数/结果/耗时）、Composer 选项菜单、待处理交互面板与错误条使用 GPUI one-shot `with_animation` 淡入（120–180ms ease-out；展开卡 3–4px 轻位移），不改点击/提交/worker 时序。`reduce_motion == true` 时直接渲染终态、不挂动画元素；动画由 GPUI 调度并在结束后停止，无新增线程/ticker。
- **Composer**：
  - 输入框 `TextInput`（单行，Enter 提交）；右侧按钮随状态变化：“发送”（空闲）/“停止”（运行中或等待审批/选择/确认）/“提交回答”（等待 input/editor 回答时）；
  - 工具行：嵌入 `ComposerComputerUseChip`（默认关闭，占位入口）+ 权限/模型/思考/提示词四组中文菜单；选择后只向 worker 入队 `SetModel` / `SetThinking` / `SetPromptPreset` / `SetPermission`，成功才由 worker 通知的最新快照刷新标签（失败显示错误条且不污染本地选择）；思考选项按当前模型 `reasoning_levels` 过滤；in-flight 标记防止重复提交，由事件/通知重置；
  - 菜单渲染在 Composer 卡片内，选择后立即应用并收起。
- **主线程非阻塞**：发送/停止/重试/审批/追问应答/设置菜单全部只入队，不等待 prompt-ack；输入框发送成功入队后按现有规则延迟清空草稿并保留交互面板中的草稿。

## 纯模型 API 摘要

- `ChatUiModel::from_snapshot(SessionSnapshot, ChatOptions)` / `unavailable(id, error)` / `reload_from_snapshot(snapshot, options)`（保留思考/工具展开状态）；
- `apply_event(&SessionEvent)`：忽略其他对话事件，更新条目、待回答交互、回合、状态、标题/权限/模型等选项；
- `active_pending()`（按 `created_at` + id 取最早）、`composer_mode()`（`Normal/AnswerInput/Busy/InteractionPending`）、`composer_placeholder()`、`show_stop()`、`is_busy()`、`can_submit_text()`；
- `retry_text()` / `can_retry()`、`status_label_zh()`、`empty_state_copy()`；
- `model_options()/thinking_options()/prompt_options()/permission_options()`、`selected_*_label()`、`available_thinking_levels()`、`effective_prompt_label()`；提示词默认选项与缺失选项 fallback 均显示 `Just 默认`（稳定 id 仍为 `pi-default`）；
- `parse_code_blocks(&str) -> Vec<ContentBlock>`：支持 ``` 围栏（语言标记可选）、多个代码块、前后普通文本、未闭合围栏（流式中保留为代码块），不依赖 Markdown 库；
- `friendly_tool_name`（bash→执行命令、write→写入文件、edit→编辑文件、grep→搜索文件、未知保留原名）、`tool_status_label_zh`、`thinking_label_zh`、`code_block_label`。

## 测试

```powershell
cargo test --offline -p just-chat-ui
```

`tests/model_tests.rs` 覆盖：围栏代码块（普通/多块/未闭合/语言标签）、中文标签、快照选项与标签、流式条目 upsert、思考/工具折叠、审批与追问 Pending 排序与 Composer 模式切换、中断/失败/重试规则、错误条与状态事件、其他对话事件隔离、快照重载保留展开状态、`ChatUiModel::loading` 占位。

`tests/worker_tests.rs` 是非阻塞回归：用 fake pi 的 `slow-ack`（延迟 1200ms 才回 prompt response）验证 `ChatWorker::submit(Send)` 在 UI 调用侧 <250ms 立即返回、真正的 prompt-ack 等待发生在 worker（从入队到 Completed 总时长 ≥900ms，助手正文为 `回复：slow-ack`）；并验证切换模型失败以 `ChatWorkerNotice::Error` 异步回传而不是阻塞/panic。

`view.rs` 新增 1 个单元测试覆盖 `RevealSpec` 的 120/180ms 时长、初始/中间/终态曲线，以及本地 `reduce_motion` 下返回 `None`；当前合计 1 个 view 单元测试 + 8 个 model 集成测试 + 1 个 worker 集成测试 = 10 个测试（doc-test 0）。未做真窗口逐帧视觉或帧率测量。

## 借鉴来源与取舍

- **Codex App SDK – Conversation pane integration**：审批/问答临时占用 Composer 区域、一次一个、草稿与光标保留、处理后归还焦点；在本仓库实现为独立面板卡片 + 保留输入实体。
- **Codemux Agent Chat**：安静药丸形 Composer 选项、工具卡状态/摘要/可展开输出、审批四档按钮、可操作内容在工作日志之外。
- **DSH `ui-conversation` / `ui-tool` / `ui-user-questions`**：折叠思考、工具卡运行/失败状态与错误摘要、问题卡靠近输入框；保持纯 GPUI + `just-ui` token。
- **codex-webui**：本地立即插入用户消息（由 orchestrator 持久化投影）、历史/工具连续过程折叠、按会话持久选项。
- 取舍：不引入 Markdown/高亮/富文本大依赖，使用轻量围栏解析 + 等宽卡片；输入框为单行（满足当前文本/中文 IME 输入，多行编辑留给后续）；不实现附件/图片、语音或工作流界面；电脑操作只嵌入已合并的占位 chip，不执行系统输入。

## 非目标

- 不访问网络、不直接读写数据库、不启动 pi（全部通过 `just-session`）。
- 不做工作流/地图/节点/审阅内容生成；Review 面板由 `just-app` 负责。
- 不改 `just-ui` / `just-computer-ui`，只复用其公开组件与 token。
