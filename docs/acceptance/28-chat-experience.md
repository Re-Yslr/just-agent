# JA-28 验收文档 — 对话体验：极简 Composer、上下文圆环、目标条、回退导航、完整时间线（纯 UI 组件）

- 分支：`ticket/28-chat-experience`；工作树：`D:/Project/just tree/28-chat-experience`；基线：`1a52d15`。
- 允许路径内改动：`crates/just-chat-ui/**`、`crates/just-workbench-ui/src/timeline.rs`、`docs/acceptance/28-chat-experience.md`（本文件）。
- 未改动：`just-app/**`、`just-ui/**`、`just-settings-ui/**`、`just-markdown/**`（尚不存在）、后端 crate、根 `Cargo.toml`、`Cargo.lock`、其它 workbench-ui 文件。

## 1. 改动文件

| 文件 | 内容 |
| --- | --- |
| `crates/just-chat-ui/src/preferences.rs`（新） | `ChatPreferences`、`SendModeUi` |
| `crates/just-chat-ui/src/events.rs`（新） | 附件、`+` 菜单动作、目标条、回退、润色状态、模型菜单视图模型、`ChatViewEvent` |
| `crates/just-chat-ui/src/context.rs`（新） | `ContextUsageView` / 分类 / 精度 / 圆环纯色 SVG / 面板指标行与格式化 |
| `crates/just-chat-ui/src/model.rs` | `ChatUiModel` 新增体验状态与纯逻辑（+ 菜单、附件、润色、收藏/分组/滑条、上下文、目标、回退、平滑流式），旧 API 与旧测试保持 |
| `crates/just-chat-ui/src/input.rs` | `TextInput` 多行自增高（显式换行、8/24 行窗口）、`TextInputEvent::{Submitted,Newline}`、Enter 行为、智能列表续写纯函数与测试 |
| `crates/just-chat-ui/src/view.rs` | 极简 Composer、+ 菜单、权限/电脑操作/发送模式、上下文圆环与面板、模型二级菜单（provider 分组/收藏/思考滑条/目标入口）、附件 chips、润色条、全屏、目标条/编辑框、左侧回退刻度、用户消息回退入口、助手代码块真实复制按钮、右侧 strip 防溢出布局 |
| `crates/just-chat-ui/src/lib.rs` | 模块与公共类型导出 |
| `crates/just-chat-ui/tests/experience_tests.rs`（新） | 12 个纯模型测试 |
| `crates/just-workbench-ui/src/timeline.rs`（仅此文件） | 每行可展开详情、`with_default_expanded(bool)`/`set_default_expanded`、`TimelineActivityKindUi` 与真实字段详情、4 个内联单测；保留旧过滤/折叠/重播/错误状态与 `tests/views.rs` 兼容 |
| `docs/acceptance/28-chat-experience.md`（本文件） | 接线与验证记录 |

## 2. 公共 API（精确签名）

### 2.1 偏好与发送模式（`just_chat_ui::preferences`，顶层重导出）

```rust
pub enum SendModeUi { Steer, FollowUp } // Default = Steer；label_zh / description_zh / toggled
pub struct ChatPreferences {
    pub default_send_mode: SendModeUi, // 默认 Steer（引导）
    pub enter_for_newline: bool,       // 默认 true：Enter 换行 / Shift+Enter 发送
    pub smart_list: bool,              // 默认 true
    pub composer_fullscreen: bool,     // 默认 false
    pub smooth_stream: bool,           // 默认 true（均衡）
    pub favorite_models: Vec<String>,  // ModelSpec.id
}
impl ChatPreferences {
    pub fn new() -> Self;
    pub fn with_default_send_mode(mut self, mode: SendModeUi) -> Self;
    pub fn with_enter_for_newline(mut self, enabled: bool) -> Self;
    pub fn with_smart_list(mut self, enabled: bool) -> Self;
    pub fn with_composer_fullscreen(mut self, fullscreen: bool) -> Self;
    pub fn with_smooth_stream(mut self, enabled: bool) -> Self;
    pub fn with_favorite_models(mut self, models: impl IntoIterator<Item = impl Into<String>>) -> Self;
}
```

### 2.2 上下文（`just_chat_ui::context`）

```rust
pub enum ContextPrecision { Exact, Estimated, Unavailable } // label_zh()
pub enum ContextCategoryKind { Tools, Context, Output, Other(String) }
impl ContextCategoryKind { pub fn parse(raw: &str) -> Self; pub fn section_label_zh(&self) -> &str; pub const fn tab(&self) -> ContextPanelTab; }
pub enum ContextPanelTab { All, Tools, Context, Output } // ALL, label_zh()
pub struct ContextCategoryView {
    pub kind: ContextCategoryKind, pub label: String, pub tokens: Option<u64>,
    pub percent: Option<f32>, pub precision: ContextPrecision, pub note: Option<String>,
}
pub struct ContextUsageView {
    pub context_tokens: Option<u64>, pub context_window: Option<u64>, pub remaining_tokens: Option<u64>,
    pub percent_used: Option<f32>, pub input_tokens: Option<u64>, pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>, pub cache_write_tokens: Option<u64>, pub cache_hit_rate: Option<f32>,
    pub rounds: Option<u64>, pub steps: Option<u64>, pub tokens_per_second: Option<f32>,
    pub categories: Vec<ContextCategoryView>,
} // Default = 全部 None / 空分类（空态显示“未知”与灰色空心圆）
impl ContextUsageView {
    pub fn has_data(&self) -> bool;
    pub fn resolved_percent(&self) -> Option<f32>; // percent_used 优先，其次 context_tokens/context_window；0.0..=1.0
    pub fn resolved_remaining(&self) -> Option<u64>;
    pub fn total_tokens(&self) -> Option<u64>; // 输入 + 输出（任一未知则 None）
    pub fn ring_level(&self) -> RingLevel;       // Empty / Normal(<80%) / Warning(>=80%)
    pub fn summary_rows(&self) -> Vec<(&'static str, String)>; // 已用/上下文窗口/剩余/已用比例
    pub fn metric_rows(&self) -> Vec<(&'static str, String)>;  // 缓存命中/缓存读取/缓存写入/轮次/步数/token 总消耗/输入/输出/每秒速度
    pub fn categories_for(&self, tab: ContextPanelTab) -> Vec<&ContextCategoryView>;
    pub fn category_percent(&self, category: &ContextCategoryView) -> Option<f32>;
    pub fn ring_view(&self, theme: &Theme) -> ContextRingView;
}
pub enum RingLevel { Empty, Normal, Warning }
pub struct ContextRingView { pub percent: Option<f32>, pub level: RingLevel, pub svg: String, pub label: String }
pub fn ring_svg(percent: Option<f32>, level: RingLevel, theme: &Theme) -> String; // 纯色 stroke-dasharray，无渐变
pub fn format_token_count(value: Option<u64>) -> String; // “12,345 tokens” / “未知”
```

注意：比例字段均为 `0.0..=1.0`；`rounds/steps/input/output/...` 用 `Option` 而不是 `0`，以便区分“未知”与真实 0（工单请求里的 `rounds: u64` 语义保留为 `Option<u64>`）。

### 2.3 事件与 UI 状态（`just_chat_ui::events`）

```rust
pub enum AttachmentKind { File, Image }
pub struct ChatAttachment { pub path: String, pub kind: AttachmentKind }
impl ChatAttachment { pub fn new(path: impl Into<String>, kind: AttachmentKind) -> Self; pub fn display_name(&self) -> String; }
pub enum PlusMenuAction { AddFile, AddImage, Polish, ToggleFullscreen, OpenPromptPresets } // label_zh(fullscreen)
pub enum GoalPhaseUi { Active, Paused, Blocked, Complete } // label_zh()
pub enum GoalActionUi { Pause, Resume, Edit(String), Clear, Create(String) }
pub struct GoalUiState { pub text: String, pub phase: GoalPhaseUi, pub used_rounds: u32, pub max_rounds: u32, pub error: Option<String> }
impl GoalUiState { pub fn new(text: impl Into<String>, phase: GoalPhaseUi, used_rounds: u32, max_rounds: u32) -> Self; pub fn with_error(mut self, error: impl Into<String>) -> Self; pub fn rounds_label(&self) -> String; }
pub enum RewindModeUi { Conversation, Checkpoint }
pub struct RewindGhostRound { pub round_index: u32, pub entry_id: String, pub step_count: u32 }
pub struct RewindStateView { pub reverted_entry_ids: Vec<String>, pub ghost_rounds: Vec<RewindGhostRound> }
pub struct RoundTick { pub round_index: u32, pub entry_id: String, pub step_count: u32, pub reached: bool, pub reverted: bool }
pub enum PolishState { Idle, InFlight { draft: String }, Failed { message: String } } // is_in_flight()
pub enum PolishApply { Replaced { before: String, after: String }, Failed(String), Ignored }
pub struct ModelMenuItem { pub model_ref: Option<String>, pub label: String, pub provider_id: Option<String>, pub model_id: Option<String>, pub favorite: bool, pub selected: bool }
pub struct ModelMenuSection { pub provider_id: Option<String>, pub title: String, pub items: Vec<ModelMenuItem> }
pub struct ThinkingLevelView { pub value: Option<String>, pub label: String, pub selected: bool }

pub enum ChatViewEvent {
    RequestPickFiles { kind: AttachmentKind },
    RequestPolish { draft: String },
    ToggleFavoriteModel { model_ref: String },
    SendModeChanged { mode: SendModeUi },
    GoalAction { conversation_id: String, action: GoalActionUi },
    RoundSelected { round_index: u32, entry_id: String, reverted: bool },
    RequestRewind { entry_id: String, mode: Option<RewindModeUi> },
}
```

### 2.4 `ChatView`（`just_chat_ui::ChatView`，实现 `EventEmitter<ChatViewEvent>`）

```rust
impl ChatView {
    pub fn new(orchestrator: SessionOrchestrator, conversation_id: impl Into<String>, theme: ThemeMode, cx: &mut Context<Self>) -> Self; // 旧签名不变
    pub fn view_model(&self) -> &ChatUiModel;
    pub fn conversation_id(&self) -> &str;
    pub fn preferences(&self) -> &ChatPreferences;
    pub fn reduce_motion(&self) -> bool;
    pub fn set_reduce_motion(&mut self, reduce_motion: bool, cx: &mut Context<Self>);
    pub fn with_reduce_motion(mut self, reduce_motion: bool) -> Self;
    pub fn with_preferences(mut self, preferences: ChatPreferences) -> Self;
    pub fn set_preferences(&mut self, preferences: ChatPreferences, cx: &mut Context<Self>);
    pub fn with_context_usage(mut self, usage: ContextUsageView) -> Self;
    pub fn set_context_usage(&mut self, usage: Option<ContextUsageView>, cx: &mut Context<Self>);
    pub fn with_goal(mut self, goal: GoalUiState) -> Self;
    pub fn set_goal(&mut self, goal: Option<GoalUiState>, cx: &mut Context<Self>);
    pub fn with_rewind_state(mut self, state: RewindStateView) -> Self;
    pub fn set_rewind_state(&mut self, state: RewindStateView, cx: &mut Context<Self>);
    pub fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>);
    pub fn add_attachments(&mut self, attachments: Vec<ChatAttachment>, cx: &mut Context<Self>);
    pub fn remove_attachment(&mut self, index: usize, cx: &mut Context<Self>);
    pub fn apply_polish_result(&mut self, result: Result<String, String>, window: &mut Window, cx: &mut Context<Self>);
    pub fn reload(&mut self, cx: &mut Context<Self>);
}
```

Builder 方法可在 `cx.new(|cx| ChatView::new(...).with_preferences(...).with_context_usage(...).with_goal(...).with_rewind_state(...))` 中链式调用；worker 初始 `State` 回填（`reload_from_snapshot`）会保留这些体验状态、附件、偏好与展开状态。

### 2.5 `TextInput` 与输入事件

```rust
pub enum TextInputEvent { Submitted, Newline } // 旧 Submitted 语义保留
pub enum EnterAction { Submit, Newline }
pub fn resolve_enter_action(multiline: bool, enter_for_newline: bool, shift_enter: bool) -> Option<EnterAction>;
pub fn apply_newline_edit(content: &str, cursor: usize, smart_list: bool) -> (String, usize);
pub fn smart_list_newline(content: &str, cursor: usize) -> Option<(String, usize)>;
impl TextInput {
    pub fn new(element_id: impl Into<SharedString>, placeholder: impl Into<SharedString>, theme: ThemeMode, cx: &mut Context<Self>) -> Self; // 默认单行：Enter→Submitted（just-app 既有对话框不受影响）
    pub fn with_multiline(mut self, multiline: bool) -> Self;
    pub fn with_enter_for_newline(mut self, enter_for_newline: bool) -> Self;
    pub fn with_smart_list(mut self, smart_list: bool) -> Self;
    pub fn set_enter_for_newline(&mut self, enter_for_newline: bool, cx: &mut Context<Self>);
    pub fn set_smart_list(&mut self, smart_list: bool, cx: &mut Context<Self>);
    pub fn set_max_lines(&mut self, max_lines: usize, cx: &mut Context<Self>);
}
```

- `ChatView` 的 Composer 使用 `with_multiline(true)`；`Render` 中根据 `ChatPreferences` 同步 `enter_for_newline` / `smart_list` / 最大行数（普通 8 行、全屏 24 行）。
- Enter 行为：默认 `enter_for_newline = true` → Enter 插入换行（并发出 `Newline`，触发智能列表续写），Shift+Enter 发出 `Submitted` 发送；`false` 时相反。单行 `TextInput::new` 保持 Enter→`Submitted`、Shift+Enter 忽略。
- 智能列表：`- ` / `* ` / `+ `、`1. ` / `1) `（数字递增、分隔符保留）、`- [ ] ` / `- [x] `；仅在光标位于列表项行末时续写；空项再按换行移除标记退出列表；普通文本不受影响。

### 2.6 `ChatUiModel` 新增纯方法（可单测，`view_model()` 可读）

```rust
// 偏好/模式/全屏/平滑
pub fn set_preferences(&mut self, preferences: ChatPreferences);
pub fn with_preferences(mut self, preferences: ChatPreferences) -> Self;
pub fn set_reduce_motion(&mut self, reduce_motion: bool);
pub fn smooth_stream_active(&self) -> bool;
pub fn flush_stream(&mut self);
pub fn advance_stream(&mut self) -> bool;
pub fn stream_display_text(&self, entry_id: &str, text: &str) -> String;
pub fn send_mode_label(&self) -> &'static str;
pub fn set_send_mode(&mut self, mode: SendModeUi);
pub fn toggle_send_mode(&mut self) -> ChatViewEvent;
pub fn composer_fullscreen(&self) -> bool;
pub fn toggle_composer_fullscreen(&mut self);
// + 菜单 / 附件 / 润色
pub fn plus_menu_enabled(&self, action: PlusMenuAction, draft: &str) -> bool;
pub fn perform_plus_action(&mut self, action: PlusMenuAction, draft: &str) -> Option<ChatViewEvent>;
pub fn open_plus_menu(&mut self);
pub fn add_attachments(&mut self, attachments: impl IntoIterator<Item = ChatAttachment>);
pub fn remove_attachment(&mut self, index: usize) -> Option<ChatAttachment>;
pub fn clear_attachments(&mut self);
pub fn attachment_reference_text(&self) -> String;
pub fn compose_outgoing_text(&self, draft: &str) -> String;
pub fn polish_in_flight(&self) -> bool;
pub fn start_polish(&mut self, draft: &str) -> Option<ChatViewEvent>;
pub fn cancel_polish(&mut self);
pub fn apply_polish_result(&mut self, result: Result<String, String>) -> PolishApply;
pub fn take_polish_undo(&mut self) -> Option<String>;
// 模型菜单 / 收藏 / 思考滑条
pub fn model_menu_sections(&self) -> Vec<ModelMenuSection>;
pub fn is_favorite_model(&self, model_ref: &str) -> bool;
pub fn toggle_favorite_model(&mut self, model_ref: &str) -> bool;
pub fn thinking_slider(&self) -> Vec<ThinkingLevelView>;
pub fn model_button_label(&self) -> String;
// 上下文
pub fn set_context_usage(&mut self, usage: Option<ContextUsageView>);
pub fn with_context_usage(mut self, usage: ContextUsageView) -> Self;
pub fn context_view(&self) -> ContextUsageView;
pub fn has_context_data(&self) -> bool;
pub fn toggle_context_panel(&mut self);
pub fn close_context_panel(&mut self);
pub fn set_context_panel_tab(&mut self, tab: ContextPanelTab);
pub fn context_ring(&self, theme: &Theme) -> ContextRingView;
// 目标
pub fn set_goal(&mut self, goal: Option<GoalUiState>);
pub fn with_goal(mut self, goal: GoalUiState) -> Self;
pub fn open_goal_editor(&mut self);
pub fn close_goal_editor(&mut self);
pub fn set_goal_editor_text(&mut self, text: impl Into<String>);
pub fn goal_editor_submit(&mut self) -> Option<ChatViewEvent>;
pub fn goal_action_event(&self, action: GoalActionUi) -> ChatViewEvent;
pub fn goal_toggle_action(&self) -> Option<GoalActionUi>;
// 回退
pub fn set_rewind_state(&mut self, state: RewindStateView);
pub fn with_rewind_state(mut self, state: RewindStateView) -> Self;
pub fn round_ticks(&self) -> Vec<RoundTick>;
pub fn select_round(&mut self, round_index: u32) -> Option<usize>;
pub fn round_selected_event(&self, tick: &RoundTick) -> ChatViewEvent;
pub fn rewind_request_event(&self, entry_id: &str) -> ChatViewEvent;
pub fn advance_stream_cursor(visible: usize, total: usize) -> usize; // 自由函数
```

旧 `ChatUiModel` 字段/方法（`composer_mode`、`can_submit_text`、`show_stop`、`retry_text`、`model_options`、`thinking_options`、`prompt_options`、`permission_options`、`set_selected_*`、`toggle_menu` 等）全部保留；`ComposerMenu` 仅新增 `More`。`ChatCommand`/`ChatWorker` 未改。

### 2.7 `Timeline`（`just_workbench_ui::Timeline`，仅 `src/timeline.rs`）

```rust
pub enum TimelineActivityKindUi { Thinking, Subagent, Compaction, Edit, Read, Write, ToolCall, ShellCommand, ContextInjection, Skill, ComputerUse, FileChange, UserMessage, AssistantMessage, Error, Turn, Other }
pub fn activity_kind_for(entry: &TimelineEntry) -> TimelineActivityKindUi;
pub fn activity_detail_rows(entry: &TimelineEntry) -> Vec<(&'static str, String)>;
pub fn format_clock(timestamp_ms: i64) -> String;
impl Timeline {
    pub fn new(entries: Vec<TimelineEntry>) -> Self; // 旧签名不变；历史默认：轮次展开、思考折叠
    pub fn with_theme(mut self, theme: ThemeMode) -> Self;
    pub fn with_reduce_motion(mut self, reduce_motion: bool) -> Self;
    pub fn with_default_expanded(mut self, expanded: bool) -> Self; // true=全部默认展开；false=全部默认收起
    pub fn set_default_expanded(&mut self, expanded: bool); // 运行时切换并应用到当前条目
    pub fn default_expanded(&self) -> Option<bool>; // None=历史默认
    // 其余旧方法（entries/filter/set_entries/set_filter/filtered_entries/toggle_collapsed/is_collapsed/collapse_all/expand_all/set_theme/reveal_spec/transition_epoch/motion_enabled）保持
}
```

## 3. JA-31 接线清单

### 3.1 订阅 `ChatViewEvent`（`cx.subscribe(&chat_view, ...)`）

| 事件 | JA-31 需要做 | 完成后回写 |
| --- | --- | --- |
| `RequestPickFiles { kind }` | 打开原生文件/图片选择器；真实绝对路径包装为 `ChatAttachment::new(path, kind)` | `chat_view.update(cx, \|v, cx\| v.add_attachments(atts, cx))` |
| `RequestPolish { draft }` | 调后端真实润色（JA-25 `polish_prompt`，需在 worker/后台线程，不在 UI 线程阻塞）；成功 `Ok(polished)`、失败 `Err(message)` | `chat_view.update(cx, \|v, cx\| v.apply_polish_result(result, window, cx))` |
| `ToggleFavoriteModel { model_ref }` | 持久化到用户偏好并重算 `ChatPreferences.favorite_models` | `chat_view.update(cx, \|v, cx\| v.set_preferences(prefs, cx))`（可选：模型层已本地切换以便即时反馈） |
| `SendModeChanged { mode }` | 持久化发送模式；发送时将其映射到后端 `SendMode`（Steer/FollowUp） | 无需即时回写；如需外部重置再 `set_preferences` |
| `GoalAction { conversation_id, action }` | 调 JA-30 后端 Goal：Pause/Resume/Edit(text)/Clear/Create(text)；处理确认/错误 | 成功后 `chat_view.update(cx, \|v, cx\| v.set_goal(state, cx))`（`None` 隐藏目标条）；失败可 `set_goal` 带 `error` |
| `RoundSelected { round_index, entry_id, reverted }` | 已加载轮次 UI 已用 `ScrollHandle::scroll_to_item` 真实滚动；`reverted` 暗刻度可按需让宿主重新加载该轮数据 | 若重载条目则 `set_rewind_state` 更新 |
| `RequestRewind { entry_id, mode }` | 弹确认/选择模式（对话分支/文件检查点），调 JA-30 回退接口；UI 不会自行改会话 | 回退后用 `with_rewind_state`/`set_rewind_state(RewindStateView { reverted_entry_ids, ghost_rounds })` 传入已回退条目与未加载轮次 |

### 3.2 调用方式

```rust
let prefs = ChatPreferences::default()
    .with_default_send_mode(SendModeUi::Steer)
    .with_enter_for_newline(true)
    .with_smart_list(true)
    .with_smooth_stream(true)
    .with_favorite_models(favorites);
let view = cx.new(|cx| {
    ChatView::new(orchestrator, conversation_id.clone(), theme, cx)
        .with_reduce_motion(reduce_motion)
        .with_preferences(prefs)
        .with_context_usage(context_usage_view)   // 由后端 ContextUsage 映射，缺数据不调用或传 None 版本
        .with_goal(goal_ui_state)                 // 无目标不调用
        .with_rewind_state(rewind_state)
});
// 会话事件/回合结束后刷新上下文与目标：
view.update(cx, |view, cx| {
    view.set_context_usage(Some(mapped_usage), cx);
    view.set_goal(mapped_goal, cx);
    view.set_rewind_state(mapped_rewind, cx);
});
```

### 3.3 仍需 JA-31/其它票接线的真实能力（本票未接）

1. **附件 picker 与多模态**：`RequestPickFiles` 由宿主打开原生 picker；发送时目前把真实绝对路径以 `附件：<路径>` 追加到用户消息文本（`compose_outgoing_text`），不假装后端已读取内容。后端提供附件 API 后可在 worker 改造。
2. **提示词润色**：仅 UI 事件与状态（`RequestPolish` → `apply_polish_result`）；不调用模型/pi；无宿主时需要用户点击“取消润色”，不自动超时。
3. **目标/回退**：仅 `GoalAction`/`RequestRewind` 事件与本地展示；不调用后端、不本地伪造目标状态/会话分支。
4. **上下文用量**：`ContextUsageView` 由 JA-31 从后端 `context_usage` 映射；未传入时圆环为灰色空心、“未知”，不填假百分比。
5. **发送模式后端**：`ChatWorker`/`ChatCommand` 未改（保持 `Send { text }`）；空闲发送仍走现有 `orchestrator.send`。运行中“引导/排队”需 JA-31 在 worker/宿主层接入后端 `send_with_mode`（当前 baseline orchestrator 没有该 API，运行中 `send` 会 Conflict；因此运行中 Composer 仍不提交，发送模式目前是 UI 状态/事件与偏好，不是已接通的运行中插话）。
6. **模型 provider 显示名**：`ModelSpec` 只有 `provider_id`、没有 provider 名称字段；模型菜单按 `provider_id` 分组并用它作组标题，真实名称需后续在选项类型/contracts 补充。
7. **收藏/发送模式/偏好持久化**：由宿主持久化后通过 `set_preferences` 回传；模型层本地状态仅做即时反馈。
8. **`ChatPreferences` 接入 `just-settings`**：本票未改 `just-settings`/`just-app`，JA-31 读取 tweakeroo 设置后构造 `ChatPreferences` 传入。

### 3.4 Markdown（JA-27）接入状态

- 本票开始时 `just-markdown` crate 尚不存在（未合并），按工单要求**未改 Cargo.toml/Cargo.lock、未复制解析器**。
- 助手正文仍用既有 `parse_code_blocks`：普通文本 + 代码块卡片；本票为旧代码块卡片增加了真实剪贴板复制按钮（`Icon::Copy` → `Context::write_to_clipboard`）。
- 待 lead 通知 JA-27 合并后再 merge main，并在 `ChatView::render_assistant_entry` / `render_code_card` 替换为 `just-markdown` GFM 渲染入口（标题/列表/任务列表/表格/引用/代码块+语言+复制/行内代码/链接/分隔线）；思考/工具卡/错误/流式保持不动。

## 4. 设计说明与限制

- **上下文圆环**：22px 纯色 SVG（轨道 `colors.border`，<80% `colors.text_secondary`，≥80% `colors.danger`），`stroke-dasharray` 表示比例，无渐变；无数据仅画轨道、不画进度弧。
- **上下文面板**：为保证 960×600 不溢出，面板作为内联卡片渲染在 Composer 上方（圆环正上方），与其他附加区一起放进 `max_h(300px)` 的可滚动 `chat-aux-strip`；不是绝对定位浮层。关闭：再次点圆环 / 右上 X / Esc / 点击 transcript 空白或消息区；审批/追问出现时自动收起。
- **溢出约束**：根 `size_full().flex().flex_col()`；transcript `flex_1().min_h(0)`；附加区 `max_h(300px).overflow_y_scroll()`；Composer 自身内容可换行；全屏时隐藏 transcript、Composer `flex_1().min_h(0)`。这些是代码约束，未做真实窗口截图验证。
- **目标条**：显示目标文本（`line_clamp(2)`，点击文本或“编辑”打开编辑框即可看/改全文；未做 hover tooltip）、阶段徽标、`轮次 used/max`、暂停/继续（按阶段）、编辑、清空；无目标时从模型菜单“新建目标”进入并在编辑框内输入。错误/阻塞说明用 `danger` 语义色显示。
- **回退刻度**：rail 宽 34px，每轮一个刻度组（最多 6 条细横条，条数=轮内步数 clamp，宽度随步数增长）+ 轮次号；已回退/未加载暗刻度显示“未”并降低透明度；点击已加载轮次用 `ScrollHandle::scroll_to_item` 滚动并暂停自动跟随（再次发送/重试恢复跟随）；点击暗刻度只高亮并发出 `RoundSelected { reverted: true }`。无用户消息的孤立刻度不生成。
- **平滑流式**：纯模型层短队列游标（`advance_stream_cursor`：每次 2–24 字符，均衡节奏）；由现有 30ms pump 驱动，不新增 ticker；终态/停止/错误/审批/状态离开 Running 时 `flush_stream` 直接终态；`reduce_motion` 或 `smooth_stream=false` 时不做平滑。原始 `entries` 文本不被修改，`stream_display_text` 仅影响渲染。
- **多行输入**：按显式换行自增高，普通最多显示 8 行、全屏 24 行，超出后按光标所在行滚动窗口；**未实现超长单行软换行**（沿用原单行实现，超长单行可能裁剪）；鼠标点击光标定位仍为行尾（沿用原实现）。
- **单行输入兼容**：`TextInput::new` 默认单行，Enter→`Submitted`、Shift+Enter 忽略；`just-app` 其它对话框无需修改。
- **时间线**：现有 `TimelineEntry` 只有单一 `tool_summary` 字段（后台已截断到 120 字），无法区分“输入参数/输出/来源/技能名”等独立字段；UI 展开详情显示 `activity_detail_rows` 中所有真实存在的字段（类别、状态、开始/结束、耗时、工具名、摘要/参数（shell 标为命令/摘要）、文件、错误、子项计数），缺字段不显示、开始时间 ≤0 显示“未知”。活动类别由 phase + tool_name（取最后一段）+ 标题关键词（压缩/子智能体/技能/操作电脑/上下文注入）推导，不伪造条目；若 JA-25 后续给 `TimelineEntry` 增加结构化字段，只需扩展 `activity_kind_for`/`activity_detail_rows`。`with_default_expanded(true/false)` 对所有条目生效并保留用户手动切换；`Timeline::new` 旧默认（轮次展开、思考折叠）保持不变以兼容既有测试。
- **模型菜单图标**：共享 `Icon` 没有 Star，收藏使用 `Pin`/`PinOff`；思考强度滑条为自绘分段轨道 + 圆点 + 标签（纯色、无渐变、无第三方库），档位含“默认”且来自 `available_thinking_levels()`；选择走现有 `ChatCommand::SetModel/SetThinking`，忙碌/失败语义不变。
- **字号/颜色**：新增及本轮修改的 view/timeline 文本均使用 `theme.typography.xs`（12.5px）及以上（在改动文件里 `grep 'typography.micro\|text_size(px(10\|text_size(px(11'` 无结果，`Timeline` 状态徽标为 xs 12.5px）；只用主题语义色（偶发 `danger`/`accent`/`border`）；无新增渐变；环 SVG 为纯色；图标全部为现有 `just_ui::icons::Icon` variant（未新增图标）。
- **润色错误条**：`apply_polish_result` 失败会写入 `error_banner` 并保留 `PolishState::Failed`（Composer 内可“知道了”关闭）；成功清空 `error_banner` 并保留一次撤销。

## 5. 验证记录（实际运行）

基线（`1a52d15`，改动前）：`cargo test --offline -p just-chat-ui -p just-workbench-ui` → 15 passed（chat-ui 10 = lib 1 + model_tests 8 + worker_tests 1；workbench-ui 5 = views 5），1 ignored doctest。

改动后：

- `cargo test --offline -p just-chat-ui -p just-workbench-ui`：
  - `just-chat-ui` lib: **5 passed**（input 4 + view motion 1）
  - `just-chat-ui` `tests/experience_tests.rs`: **12 passed**（+ 菜单/附件/润色/发送模式/模型分组与收藏与滑条/上下文空态与面板/目标条/回退刻度/平滑流式/重载保留/事件一致）
  - `just-chat-ui` `tests/model_tests.rs`: **8 passed**（既有全部保留）
  - `just-chat-ui` `tests/worker_tests.rs`: **1 passed**
  - `just-workbench-ui` lib（timeline 内联）: **4 passed**
  - `just-workbench-ui` `tests/views.rs`: **5 passed**（既有全部保留）
  - 合计 **35 passed, 0 failed, 0 measured, 1 ignored**（ignored 为既有 lib.rs doctest）。
- `cargo clippy --offline --all-targets -p just-chat-ui -p just-workbench-ui -- -D warnings`：**通过**（仅 workspace 其它 crate 的既有 `missing_lints` manifest 警告，`-D warnings` 下目标 crate 无 warning/error）。
- `cargo fmt --all -- --check`：**通过**（先 `cargo fmt --all`）。
- `cargo check --offline -p just-app`：**通过**（只验证未修改的宿主仍可编译；未提交其任何改动）。
- 未运行真实 GUI 窗口（无 GPUI test-support 依赖，且不引入 Cargo.lock 外依赖）。

### 未测项

- 真实窗口渲染、960×600 / 1280×820 截图与像素级布局（仅通过代码约束与纯模型测试保障；`ui` 实际视觉需 lead/JA-31 启动应用验收）。
- 真实键盘事件路由：Enter/Shift+Enter/IME 组合、Esc 冒泡关闭面板、焦点切换、鼠标点击定位（`resolve_enter_action`、`apply_newline_edit`、`smart_list_newline` 纯逻辑已测）。
- `ScrollHandle::scroll_to_item` 的真实滚动像素与自动跟随交互（模型返回条目下标已测）。
- 多行 `TextElement` 实际 shaping/光标/选区绘制与滚动窗口（无窗口无法执行 `prepaint`/`paint`）；未实现软换行。
- 平滑流式在真实 30ms pump 下的视觉节奏（游标推进/终态/停止/错误/审批优先级纯模型已测）。
- 代码块复制按钮实际写入系统剪贴板（调用 GPUI `write_to_clipboard`；无窗口未实测系统剪贴板）。
- 附件原生 picker、润色真实模型调用、目标/回退后端与 `send_with_mode` 运行中插话（本票按工单只做 UI 事件/状态，未接真实后端）。
- JA-27 `just-markdown` GFM 渲染接入（crate 尚未合并）。
- 上下文真实数值映射正确性（由 JA-31 映射后端；本票只测视图模型与未知/空态/阈值/格式化）。

## 6. 兼容性说明（旧行为保留）

- `ChatView::new` 签名、`view_model`、`conversation_id`、`set_theme`、`reduce_motion`、`with_reduce_motion`、`reload` 不变；审批/追问面板、错误条+重试、停止按钮、忙碌/待交互禁用规则、模型/思考/权限/提示词 worker 命令均保留。
- `just-app` 未改且通过 `cargo check`；`ChatCommand`/`ChatWorker` 未改。
- 既有 `tests/model_tests.rs`（8）与 `tests/views.rs`（5）未删除或弱化任何断言，全部通过。
