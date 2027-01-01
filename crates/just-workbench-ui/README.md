# just-workbench-ui

JA-07 的工作台 GPUI 视图：`TaskBoard`（任务）、`Timeline`（时间线）、`SidechatPanel`（侧边对话）。全部中文、仅用 `just-ui` 的 theme token / 字体 / Lucide 图标 / 基础组件；本 crate 不直接修改其他 UI crate，不直接读写数据库、不调用 pi 或网络。JA-22 起默认使用暗色石墨与黑白灰中性强调（仅危险/错误使用低饱和暖色），本 crate 不含 raw rgb/rgba 颜色。

## 嵌入与宿主回调

三个视图都是 GPUI `Render` 实体，可由 JA-12 的右侧 tabs 直接 `cx.new` 并 `.child(...)` 嵌入：

```rust,ignore
use std::sync::Arc;
use gpui::App;
use just_workbench_ui::{SidechatPanel, TaskBoard, Timeline, WorkbenchHost};

let host: Arc<dyn WorkbenchHost> = /* JA-12 用 TaskService/SidechatService 实现 */ todo!();
let board = cx.new(|_| TaskBoard::new("conv-1", tasks).with_theme(theme).with_host(host.clone()));
let timeline = cx.new(|_| Timeline::new(entries).with_theme(theme));
let sidechat = cx.new(|_| SidechatPanel::new("side-1", messages).with_theme(theme).with_host(host.clone()));
```

`WorkbenchHost`（`src/host.rs`）是唯一写入边界，所有方法返回 `just_contracts::ServiceResult`，默认实现返回 `Unavailable("未接入工作台宿主：无法…")`：

| 方法 | 对应服务 |
|---|---|
| `create_task(&NewTask) -> Task` | `TaskService::create` |
| `update_task(id, &TaskPatch) -> Task` | `TaskService::update` |
| `delete_task(id) -> ()` | `TaskService::delete` |
| `reload_tasks(conversation_id) -> Vec<Task>` | `TaskService::list`（或 `list_all` 后过滤） |
| `send_sidechat_message(conversation_id, text) -> ()` | 实际调用 pi 并把用户消息交给 `SidechatService`/会话层 |
| `save_sidechat_as_main(conversation_id) -> ()` | `SidechatService::save_as_main` |

视图只在宿主返回 `Ok` 后更新本地快照并清除错误；失败时保留旧快照、把中文 `message` 存到 `last_error()` 并在底部显示。宿主从服务推回权威快照：`TaskBoard::set_tasks(tasks)`、`SidechatPanel::set_messages(messages)`、`SidechatPanel::set_saved_as_main(bool)`（这些纯 setter 不触发重绘，调用方在 `view.update(cx, |view, cx| { view.set_tasks(tasks); cx.notify(); })` 里刷新）；主题用 `set_theme(theme, cx)`。`NoopWorkbenchHost` 适合无持久化的预览。

## `TaskBoard`（`src/task_board.rs`）

- 构造：`TaskBoard::new(conversation_id, tasks)`；builder `.with_theme(ThemeMode)`、`.with_host(Arc<dyn WorkbenchHost>)`、`.with_mode(TaskBoardMode::{Tree, Board})`。
- 展示：`Tree` 按 `just_workbench::build_task_forest` 的父子关系缩进；`Board` 按 `pending/in_progress/blocked/done` 四列显示。每行/卡片显示状态色胶囊（只用 theme token：待办 `text_secondary/surface_muted`、进行中 `accent/accent_soft`、阻塞 `danger/danger_soft`、完成 `text_primary/selected/border_strong`）、标题、备注、进度条与百分比；顶部显示 `TaskProgress` 汇总。
- 交互：顶部输入框（真实 GPUI 输入，支持中文 IME）+「添加/保存」按钮，树/看板切换按钮、「刷新」按钮；任务行的状态胶囊点击按 `待办 → 进行中 → 阻塞 → 已完成 → 待办` 流转（Blocked 状态在看板和树形视图都可点击到达）；「编辑」/文件图标按钮把标题填入输入框进入编辑态，保存或取消；编辑态行有高亮。状态切到 `Done` 自动把 `done` 设为 `total`，切回 `Pending` 归零 `done`。
- 纯方法（无需 GPUI 上下文，可直接单测）：`tasks()`、`nodes()`、`mode()`、`theme_mode()`、`summary()`、`last_error()`、`structure_error()`、`editing_task_id()`、`set_tasks(tasks)`、`toggle_mode()`、`refresh()`、`add_task(NewTask)`、`add_task_with_title(title, parent_id)`、`update_task(id, TaskPatch)`、`set_task_status(id, TaskStatus)`、`cycle_status(id)`、`edit_task_title(id, title)`、`delete_task(id)`（本地移除整棵子树）、`begin_edit(id)`、`cancel_edit()`、`submit_draft(text)`。`with_theme` 在 GPUI 内更新用 `set_theme(theme, cx)`。
- 本地任务树用 `build_task_forest` 重建；坏快照不清空用户数据，而是 `structure_error()` 返回中文原因并显示错误条（`nodes()` 为空）。

## `Timeline`（`src/timeline.rs`）

- 构造：`Timeline::new(entries: Vec<TimelineEntry>)`；builder `.with_theme(ThemeMode)`；方法 `set_entries(entries)`、`set_filter(TimelineFilter)`、`filtered_entries()`、`toggle_collapsed(id)`、`is_collapsed(id)`、`collapse_all()`、`expand_all()`、`set_theme(theme, cx)`、`entries()`、`filter()`、`theme_mode()`。
- 展示：顶部「时间线」标题与「全部/错误/文件」筛选按钮（来自 `TimelineFilter::ALL`）；`Turn` 条目显示「第 N 轮」、状态胶囊与 `counts` 摘要（总项/工具/文件/错误），点击头部折叠/展开轮次子项；`Thinking` 条目默认折叠（显示「思考」折叠标签），点击展开显示带预览的标题；其他阶段按图标（用户/助手/思考/工具/文件/错误/轮次，全部来自 `just-ui::icons::Icon`）+ 标题 + 状态 + 详情行（工具摘要、文件路径、错误、耗时）渲染。
- 状态胶囊与图标颜色全部取 theme token：`Running` accent、`Succeeded` selected/border_strong、`Failed` danger、`Cancelled` border_strong、`Info/Pending` muted。筛选使用 `just_workbench::filter_timeline`（轮次仅在有匹配子项时保留）；`set_entries` 保留已有折叠选择、只把新出现的 `Thinking` 默认折叠。
- 不持有时钟/定时器/IO；直接渲染 `just_workbench::project_timeline` 的输出，时间线可随时丢弃重建。

## `SidechatPanel`（`src/sidechat_panel.rs`）

- 类型：`SidechatRole::{User, Assistant}`（`label_zh()` → 你/助手）、`SidechatMessage { role, text }`（`user`/`assistant` 构造）。
- 构造：`SidechatPanel::new(conversation_id, messages)`；builder `.with_theme(ThemeMode)`、`.with_host(Arc<dyn WorkbenchHost>)`、`.with_saved_as_main(bool)`。
- 展示：标题「侧边对话」、状态徽标（`侧边` / `已保存为主会话`）、右上「保存为主会话」按钮；消息区为左右气泡（用户右侧 accent_soft/accent 边框，助手左侧 surface/border，带角色标签），空态文案「侧边对话还没有消息，从一个问题开始」；底部为真实可输入的单行 GPUI 文本框（`WorkbenchTextInput`，代码实现中文输入法组合处理、选择、复制粘贴与基本编辑键；真实窗口/IME 尚未人工验收，见下方已知限制）+ 带 Lucide `ArrowUp` 的「发送」按钮。
- 方法：`messages()`、`conversation_id()`、`is_saved_as_main()`、`theme_mode()`、`last_error()`、`set_messages(messages)`、`set_saved_as_main(bool)`、`receive_message(role, text)`、`send_message(text)`（去空白；空白返回 `InvalidInput` 且不调用宿主；成功后追加本地用户气泡）、`save_as_main()`（成功后 `is_saved_as_main()` 为 true，重复调用幂等，不再调用宿主）、`set_theme(theme, cx)`。
- 输入框提交只走「发送」按钮（点击时读取输入框、成功后清空）；助手气泡由宿主通过 `receive_message`/`set_messages` 推回，本视图不伪造助手回复。

## JA-32 任务时间线视图（`TaskTimelineView`，`src/task_timeline.rs`）

- 右栏 `ReviewTab::Timeline` 由 `just-app` 挂载 `TaskTimelineView`（真实任务时间线）；旧的 `TaskBoard` 与活动 `Timeline` 源码/API 保留但不再由应用挂载，仅作为历史与兼容视图。
- 视图覆盖：任务树六态（含折叠/已完成分组/手动折叠与 All 筛选联动）、权重/note/优先级/详情、时间脉络（任务演进 + 周期报告 + 讨论）、待操作、导入预览与确认、导出 `.timeline.json`；报告卡展示模型解析/跳过/失败提示，运行中拒绝导入并显示中文提示。
- 宿主接口与数据：`TaskTimelineView` 通过构建参数/setter 接收 `TaskTimelineService` 的快照（树、任务、讨论、报告、活动、本期/下期时间戳与 error），由 `just-app` 的 `AppTaskTimelineHost` 驱动命令（保存树、patch 任务、讨论、切换活动树、导入/导出等）。时间线提示与模型工具由 `just-runtime` 处理，视图不直接访问模型或网络。
- 动效与可达性：`.with_reduce_motion(bool)` 已接入；计划标题、帮助问号、关联任务、下级汇总、展开其余/收起、详情讨论项、导入勾选行等补了 aria_label/focus_visible/hover；active 图标保持静态（可选旋转/shimmer 未实现），overlay 无严格 focus trap。
- 测试：本 crate lib 单测覆盖布局/筛选/折叠/时间估算/报告裁剪展示等（含 `non_all_filters_force_expand_manually_collapsed_groups`）；真实窗口走查证据见 `D:/Project/just tree/04-task-timeline/handoff.md`。

## 测试

`tests/views.rs` 用 `FakeHost`（内存 `WorkbenchHost`）覆盖：任务板添加/编辑/待办→进行中→阻塞→已完成→待办流转/刷新/删除/错误提示/坏树；时间线 fixture 的筛选、折叠默认值、刷新保持选择、空态；侧边对话气泡、空白拒绝、宿主发送、幂等保存为主会话、无宿主错误；新增动效回归验证三个视图的 `RevealSpec` 初始/终态、`transition_epoch` 随模式/编辑/筛选/折叠推进、气泡新增终态以及 `reduce_motion` 禁用（共 5 个集成测试）。测试直接实例化视图的纯方法，不需要 GPU/窗口；GPUI 渲染部分由 `cargo check`/`clippy --all-targets` 保证编译。

**已知限制（未在真实窗口/IME 验收）**：本工单没有启动真实 GPUI 窗口，也没有在真实输入法上做 IME 人工验收；`WorkbenchTextInput` 实现单行编辑、中文 IME 组合、基础选择/复制粘贴/方向键，但不支持多行、富文本或复杂 Unicode 选区，需 JA-12 接入右侧 tabs 后做联合窗口验收。

## 单色主题与细微过渡（JA-22）

- **主题**：全部颜色继续取 `just-ui::ThemeColors` token；状态色（任务/时间线）在暗色下为白灰/暖灰层级，进行中/成功使用中性 accent 或 selected，不再使用任何彩色强调；danger 仅用于失败/阻塞/错误且为低饱和暖色。
- **接口**：三个视图均新增 builder `.with_reduce_motion(bool)`（默认 false）、只读 `motion_enabled()`、`reveal_spec(speed, rise_px)`；`TaskBoard`/`Timeline` 还提供 `transition_epoch()`。旧构造/设置方法与 host 契约保持不变。
- **TaskBoard**：树形/看板切换后正文按 `("task-board-body", epoch)` 做 180ms 淡入 + 3px 轻位移，切换按钮按模式做 120ms 淡入；`toggle_mode` / 进入或退出编辑推进 epoch。
- **Timeline**：筛选按钮选中态、筛选正文按筛选 key 做 120ms 淡入；轮次展开内容按 `timeline-turn-children-{id}-{epoch}` 做 180ms 淡入 + 3px 轻位移；`set_filter` / 折叠切换 / 全折叠/全展开 / 条目数量变化推进 epoch。
- **SidechatPanel**：新增用户/助手气泡按索引 key 做 120ms 淡入 + 2px 轻位移；不阻塞输入或发送。
- **reduce_motion 与性能**：本地 `with_reduce_motion(true)` 时 `reveal_spec` 返回 `None`，视图直接渲染终态；GPUI 全局 `App::reduce_motion` 也自动生效。动画用 GPUI one-shot `Animation::new(...).with_max_fps(60)`，无新线程/常驻 ticker，结束后停止。测试只验证策略/状态/编译与既有业务回归，**未做真实窗口像素/帧率验证**。

```powershell
cargo test -p just-workbench -p just-workbench-ui
cargo clippy -p just-workbench -p just-workbench-ui --all-targets -- -D warnings
```
