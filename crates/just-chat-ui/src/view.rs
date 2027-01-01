//! 主聊天视图（GPUI entity）：流式正文、折叠思考、工具卡、审批/追问面板、极简 Composer（`+` 更多菜单、
//! 权限、电脑操作、上下文圆环/面板、模型二级菜单与思考滑条、发送模式、附件、润色、全屏）、目标条、
//! 左侧回退刻度与错误重试。
//!
//! 主线程边界：本模块所有点击/回车回调只做内存状态更新、`ChatViewEvent` 发出与 `ChatWorker` 无界
//! channel 入队；初始会话加载、发送等待 prompt-ack、停止、回答交互与偏好切换等阻塞 store/pi 操作
//! 全部在后台 worker 线程执行。渲染只读取缓存模型，不访问 SQLite/pi/文件系统。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gpui::{
    Anchor, Animation, AnimationExt, AnyElement, Bounds, ClipboardItem, Context, CursorStyle, Div, Entity,
    EventEmitter, ExternalPaths, FontWeight, IntoElement, KeyDownEvent, MouseDownEvent, MouseMoveEvent,
    Pixels, Render, Rgba, ScrollHandle, SharedString, Stateful, Subscription, Task, Window, anchored, canvas,
    div, linear_color_stop, linear_gradient, point as gpui_point, prelude::*, px, relative, rgba,
};
use just_computer::ComputerUseState;
use just_computer_ui::ComposerComputerUseChip;
use just_contracts::{InputModality, PermissionPreset};
use just_markdown::{MarkdownOptions, parse, render_markdown};
use just_session::{
    EntryStatus, InteractionResponse, NoticeLevel, SessionEventKind, SessionOrchestrator, ToolStatus,
    TranscriptEntry,
};
use just_settings::ApprovalAnswer;
use just_ui::brand;
use just_ui::components::{self, BadgeTone, ButtonVariant};
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::motion::{self, MotionSpeed, RevealSpec};
use just_ui::theme::{Theme, ThemeMode};

use crate::composer::{
    ComposerMenuKey, ComposerMenuState, ComposerSources, ExportFormat, FileCandidate, FileKind, HostCommand,
    MenuGroupKind, MenuItem, MenuKeyOutcome, MenuPosition, MenuValue, TriggerChar, TriggerHit,
    TriggerIdentity, apply_directory_drill, apply_mention_selection, byte_range_to_utf16, derive_tier,
    detect_trigger, file_menu_items, format_dropped_path, insert_mentions, is_known_command,
    resolve_host_command, slash_groups,
};
use crate::context::{ContextPanelTab, ContextRingView, ContextUsageView, format_percent};
use crate::events::{
    AttachmentKind, ChatAttachment, ChatViewEvent, ChatViewHostCommand, GoalActionUi, GoalUiState,
    ModelMenuSection, PlusMenuAction, PolishApply, PolishState, RewindStateView, RoundTick,
};
use crate::hooks_ui::HooksUiState;
use crate::input::{TextInput, TextInputEvent};
use crate::model::{ChatUiModel, ComposerMenu, ComposerMode, friendly_tool_name, tool_status_label_zh};
use crate::preferences::ChatPreferences;
use crate::worker::{ChatCommand, ChatWorker, ChatWorkerNotice};

/// 主聊天视图实体：由 just-app 作为中央栏内容挂载，也可独立嵌入测试/预览。
///
/// 通过 `EventEmitter<ChatViewEvent>` 向宿主发出附件选择、润色、收藏、发送模式、目标动作、回退等请求；
/// 宿主处理完成后调用对应的 setter（`add_attachments` / `apply_polish_result` / `set_goal` 等）。
pub struct ChatView {
    conversation_id: String,
    theme: ThemeMode,
    model: ChatUiModel,
    preferences: ChatPreferences,
    input: Entity<TextInput>,
    goal_input: Entity<TextInput>,
    computer_use_chip: Entity<ComposerComputerUseChip>,
    worker: ChatWorker,
    _input_subscription: Subscription,
    _goal_subscription: Subscription,
    _pump_task: Task<()>,
    loading: bool,
    clear_input_on_render: bool,
    last_placeholder: String,
    had_pending: bool,
    scroll_handle: ScrollHandle,
    last_scrolled_seq: u64,
    last_scrolled_stream: u64,
    follow_tail: bool,
    send_enqueued: bool,
    answer_in_flight: Option<String>,
    settings_in_flight: bool,
    reduce_motion: bool,
    last_input_config: (bool, bool, usize),
    goal_editor_synced: bool,
    /// 输入区外框在窗口中的坐标，用于把弹层锚定在输入区上方（不占布局）。
    composer_shell_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    /// 用户拖动输入区上边界后的固定高度；None 表示随内容自适应。
    composer_height: Option<f32>,
    composer_resize: Option<(f32, f32)>,
    /// 工具栏三个触发按钮的窗口边界（用于把弹层锚定在各自按钮正上方）。
    plus_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    permission_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    model_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    /// 电脑操作芯片按钮的窗口边界。
    chip_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    /// 思考强度滑轨的窗口边界（用于点击/拖动按坐标换算档位）。
    thinking_track_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    /// 思考强度滑条拖动中的连续位置（0..1）；`None` 表示未拖动。
    thinking_drag_ratio: Option<f32>,
    /// 左侧时间轴当前悬停的刻度下标（显示用户消息预览并高亮刻度）。
    rail_hovered: Option<usize>,
    /// 最近复制回答的助手条目 id（用于“已复制”反馈）。
    copied_answer_id: Option<String>,
    /// 上下文圆环按钮的窗口边界（用于把上下文容量浮层锚定在按钮上方）。
    context_ring_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    /// Composer 卡片边界（触发菜单锚定在其上方 4px、同宽）。
    composer_card_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    /// / 菜单与 @ 文件菜单的统一状态机。
    composer_menu: ComposerMenuState,
    /// 当前完整触发命中（用于替换 span 与引号形态）。
    composer_trigger: Option<TriggerHit>,
    /// 技能/模板数据源（由 app 注入）。
    composer_sources: ComposerSources,
    /// 当前会话 cwd（用于把相对 @ 路径转绝对路径）。
    composer_cwd: Option<String>,
    /// 菜单内部滚动句柄（scrollIntoView）。
    composer_menu_scroll: ScrollHandle,
    /// 待应用的输入框替换（在下一帧 render 中有 Window 时执行）。
    pending_composer_edit: Option<(std::ops::Range<usize>, String)>,
    /// 文件候选查询请求序号。
    composer_file_request_seq: u64,
    /// 当前等待返回的文件查询：(request_id, 触发身份, query)。
    composer_pending_file: Option<(u64, TriggerIdentity, String)>,
    /// /help 帮助面板是否打开。
    composer_help_open: bool,
    /// /help 打开时的输入内容锚点；内容变化即退出帮助。
    composer_help_anchor: String,
    /// 输入框内容/光标/IME 状态观察订阅。
    _input_observe_subscription: Subscription,
    /// 模型菜单搜索输入框。
    model_search_input: Entity<TextInput>,
    _model_search_subscription: Subscription,
    /// 模型条目下标 → 滚动容器顶层子元素下标的映射（供时间轴跳转定位）。
    entry_child_indices: RefCell<Vec<usize>>,
    /// Hook 运行状态区与历史（真实 SessionEventKind Hook* 事件驱动）。
    hooks_ui: HooksUiState,
}

impl EventEmitter<ChatViewEvent> for ChatView {}

impl ChatView {
    /// 创建聊天视图并立即返回：不读取 SQLite/不启动 pi；初始快照与选项由后台 worker 加载后
    /// 经通道回填。加载失败显示可读错误条而不 panic。旧签名保持不变。
    pub fn new(
        orchestrator: SessionOrchestrator,
        conversation_id: impl Into<String>,
        theme: ThemeMode,
        cx: &mut Context<Self>,
    ) -> Self {
        let conversation_id = conversation_id.into();
        let model = ChatUiModel::loading(conversation_id.clone());
        let placeholder = model.composer_placeholder();
        let input = cx.new(|cx| {
            TextInput::new("chat-composer-input", placeholder.clone(), theme, cx)
                .with_framed(false)
                .with_multiline(true)
                .with_enter_for_newline(true)
                .with_smart_list(true)
        });
        let goal_input = cx.new(|cx| {
            TextInput::new("chat-goal-input", "输入目标（例如：完成 JA-31 接线并通过全部测试）", theme, cx)
        });
        let model_search_input =
            cx.new(|cx| TextInput::new("chat-model-search", "搜索模型…", theme, cx).with_framed(false));
        let computer_use_chip = cx.new(|_| {
            ComposerComputerUseChip::new(ComputerUseState::default()).with_theme(theme).with_icon_only(true)
        });
        let input_subscription =
            cx.subscribe(&input, |this, _input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Submitted => this.submit_from_input(cx),
                TextInputEvent::MenuKey(key) => this.handle_composer_menu_key(*key, cx),
                TextInputEvent::Newline => {}
            });
        let input_observe_subscription = cx.observe(&input, |this, input, cx| {
            let (content, cursor, composing) = {
                let input = input.read(cx);
                (input.content().to_owned(), input.cursor_byte_offset(), input.is_composing())
            };
            this.on_composer_input_changed(content, cursor, composing, cx);
        });
        let goal_subscription = cx.subscribe(&goal_input, |this, _input, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Submitted) {
                this.submit_goal_editor(cx);
            }
        });
        let model_search_subscription = cx.observe(&model_search_input, |_this, _input, cx| cx.notify());
        let worker = ChatWorker::spawn(orchestrator, conversation_id.clone());
        let pump_task = cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(30)).await;
                let result = weak.update(cx, |this, cx| {
                    let mut changed = false;
                    while let Some(event) = this.worker.try_recv_event() {
                        if event.conversation_id != this.conversation_id {
                            continue;
                        }
                        this.model.apply_event(&event);
                        this.hooks_ui.apply_event(&event);
                        match &event.kind {
                            SessionEventKind::StatusChanged { .. } | SessionEventKind::TurnChanged { .. } => {
                                this.send_enqueued = false;
                            }
                            SessionEventKind::InteractionResolved { interaction_id, .. } => {
                                if this.answer_in_flight.as_deref() == Some(interaction_id.as_str()) {
                                    this.answer_in_flight = None;
                                }
                            }
                            SessionEventKind::Error { .. } => {
                                this.send_enqueued = false;
                                this.answer_in_flight = None;
                                this.settings_in_flight = false;
                            }
                            _ => {}
                        }
                        changed = true;
                    }
                    while let Some(notice) = this.worker.try_recv_notice() {
                        this.apply_worker_notice(notice, cx);
                        changed = true;
                    }
                    // 平滑流式：沿用现有 30ms pump，不新增永久 ticker。
                    if this.model.advance_stream() {
                        changed = true;
                    }
                    if this.hooks_ui.tick(Instant::now()) {
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                });
                if result.is_err() {
                    break;
                }
            }
        });
        Self {
            conversation_id,
            theme,
            model,
            preferences: ChatPreferences::default(),
            input,
            goal_input,
            computer_use_chip,
            worker,
            _input_subscription: input_subscription,
            _goal_subscription: goal_subscription,
            _pump_task: pump_task,
            loading: true,
            clear_input_on_render: false,
            last_placeholder: placeholder,
            had_pending: false,
            scroll_handle: ScrollHandle::new(),
            last_scrolled_seq: 0,
            last_scrolled_stream: 0,
            follow_tail: true,
            send_enqueued: false,
            answer_in_flight: None,
            settings_in_flight: false,
            reduce_motion: false,
            last_input_config: (true, true, 8),
            goal_editor_synced: false,
            composer_shell_bounds: Rc::new(RefCell::new(None)),
            composer_height: None,
            composer_resize: None,
            plus_bounds: Rc::new(RefCell::new(None)),
            permission_bounds: Rc::new(RefCell::new(None)),
            model_bounds: Rc::new(RefCell::new(None)),
            chip_bounds: Rc::new(RefCell::new(None)),
            thinking_track_bounds: Rc::new(RefCell::new(None)),
            thinking_drag_ratio: None,
            rail_hovered: None,
            copied_answer_id: None,
            context_ring_bounds: Rc::new(RefCell::new(None)),
            composer_card_bounds: Rc::new(RefCell::new(None)),
            composer_menu: ComposerMenuState::default(),
            composer_trigger: None,
            composer_sources: ComposerSources::default(),
            composer_cwd: None,
            composer_menu_scroll: ScrollHandle::new(),
            pending_composer_edit: None,
            composer_file_request_seq: 0,
            composer_pending_file: None,
            composer_help_open: false,
            composer_help_anchor: String::new(),
            _input_observe_subscription: input_observe_subscription,
            model_search_input,
            _model_search_subscription: model_search_subscription,
            entry_child_indices: RefCell::new(Vec::new()),
            hooks_ui: HooksUiState::new(),
        }
    }

    fn apply_worker_notice(&mut self, notice: ChatWorkerNotice, cx: &mut Context<Self>) {
        match notice {
            ChatWorkerNotice::State { snapshot, options } => {
                self.model.reload_from_snapshot(*snapshot, options);
                self.loading = false;
            }
            ChatWorkerNotice::Error { message } => {
                if self.loading {
                    let mut model = ChatUiModel::unavailable(self.conversation_id.clone(), message);
                    model.set_preferences(self.preferences.clone());
                    model.set_reduce_motion(self.reduce_motion);
                    self.model = model;
                    self.loading = false;
                } else {
                    self.model.set_error(message);
                }
                self.model.close_menu();
            }
            ChatWorkerNotice::Compacted { message } => {
                self.model.set_notice(message);
                cx.emit(ChatViewEvent::ConversationCompacted);
            }
        }
        self.send_enqueued = false;
        self.answer_in_flight = None;
        self.settings_in_flight = false;
    }

    /// 只读访问当前 UI 模型（供根视图/测试读取状态与选项）。
    pub fn view_model(&self) -> &ChatUiModel {
        &self.model
    }

    /// 当前对话 id。
    pub fn conversation_id(&self) -> &str {
        &self.conversation_id
    }

    /// 当前界面偏好。
    pub fn preferences(&self) -> &ChatPreferences {
        &self.preferences
    }

    /// Whether local panel/card transitions are disabled for this chat view.
    pub fn reduce_motion(&self) -> bool {
        self.reduce_motion
    }

    /// Disable or re-enable local reveal transitions and smooth streaming; GPUI's app-level
    /// reduce-motion preference is also honored automatically by animation elements.
    pub fn set_reduce_motion(&mut self, reduce_motion: bool, cx: &mut Context<Self>) {
        self.reduce_motion = reduce_motion;
        self.model.set_reduce_motion(reduce_motion);
        cx.notify();
    }

    /// Builder form for embedders that set the preference before mounting the chat view.
    pub fn with_reduce_motion(mut self, reduce_motion: bool) -> Self {
        self.reduce_motion = reduce_motion;
        self.model.set_reduce_motion(reduce_motion);
        self
    }

    /// Builder：传入界面偏好（默认引导、Enter 换行、智能列表、均衡平滑流式、收藏模型等）。
    pub fn with_preferences(mut self, preferences: ChatPreferences) -> Self {
        self.model.set_preferences(preferences.clone());
        self.preferences = preferences;
        self
    }

    /// 更新界面偏好（宿主设置变更时调用）。
    pub fn set_preferences(&mut self, preferences: ChatPreferences, cx: &mut Context<Self>) {
        self.model.set_preferences(preferences.clone());
        self.preferences = preferences;
        cx.notify();
    }

    /// Builder：传入上下文/用量视图（JA-31 从后端 `ContextUsage` 映射）。
    pub fn with_context_usage(mut self, usage: ContextUsageView) -> Self {
        self.model.set_context_usage(Some(usage));
        self
    }

    /// 更新或清空上下文/用量视图。
    pub fn set_context_usage(&mut self, usage: Option<ContextUsageView>, cx: &mut Context<Self>) {
        self.model.set_context_usage(usage);
        cx.notify();
    }

    /// Builder：传入目标条状态。
    pub fn with_goal(mut self, goal: GoalUiState) -> Self {
        self.model.set_goal(Some(goal));
        self
    }

    /// 更新目标条（`None` 隐藏）。
    pub fn set_goal(&mut self, goal: Option<GoalUiState>, cx: &mut Context<Self>) {
        self.model.set_goal(goal);
        cx.notify();
    }

    /// Builder：传入回退状态（已回退条目 / 未加载暗刻度轮次）。
    pub fn with_rewind_state(mut self, state: RewindStateView) -> Self {
        self.model.set_rewind_state(state);
        self
    }

    /// 更新回退状态。
    pub fn set_rewind_state(&mut self, state: RewindStateView, cx: &mut Context<Self>) {
        self.model.set_rewind_state(state);
        cx.notify();
    }

    /// 切换主题（同时更新输入框与电脑操作 chip）。
    pub fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        self.theme = theme;
        self.input.update(cx, |input, cx| input.set_theme(theme, cx));
        self.goal_input.update(cx, |input, cx| input.set_theme(theme, cx));
        self.model_search_input.update(cx, |input, cx| input.set_theme(theme, cx));
        self.computer_use_chip.update(cx, |chip, cx| chip.set_theme(theme, cx));
        cx.notify();
    }

    /// 宿主用原生 picker 选完文件/图片后调用：追加附件 chips。
    pub fn add_attachments(&mut self, attachments: Vec<ChatAttachment>, cx: &mut Context<Self>) {
        self.model.add_attachments(attachments);
        cx.notify();
    }

    /// 外部文件拖入聊天视图：图片进入附件，文本/代码/目录插入 `@绝对路径` 引用（不读内容、不复制）。
    pub fn insert_dropped_paths(&mut self, paths: &[std::path::PathBuf], cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let mut images: Vec<ChatAttachment> = Vec::new();
        let mut mentions: Vec<String> = Vec::new();
        let mut skipped = 0usize;
        for path in paths {
            let absolute = path.to_string_lossy().into_owned();
            let is_dir = std::fs::metadata(path).map(|meta| meta.is_dir()).unwrap_or(false);
            if !is_dir && is_image_path(&absolute) {
                images.push(ChatAttachment::new(absolute, AttachmentKind::Image));
                continue;
            }
            match format_dropped_path(&absolute, if is_dir { FileKind::Directory } else { FileKind::File }) {
                Some(mention) => mentions.push(mention),
                None => skipped += 1,
            }
        }
        let image_count = images.len();
        if image_count > 0 {
            self.model.add_attachments(images);
        }
        let mut inserted_mentions = 0usize;
        if !mentions.is_empty() {
            let content = self.input.read(cx).content().to_owned();
            let caret = self.input.read(cx).cursor_byte_offset();
            if let Some(edit) = insert_mentions(&content, caret, &mentions) {
                let range_utf16 = byte_range_to_utf16(&content, caret..caret);
                self.pending_composer_edit = Some((range_utf16, edit.replacement));
                inserted_mentions = mentions.len();
            } else {
                skipped += mentions.len();
            }
        }
        if inserted_mentions > 0 || image_count > 0 {
            self.model.clear_error();
            let mut parts = Vec::new();
            if inserted_mentions > 0 {
                parts.push(format!("{inserted_mentions} 个文件引用"));
            }
            if image_count > 0 {
                parts.push(format!("{image_count} 张图片"));
            }
            let mut notice = format!("已添加 {}", parts.join("、"));
            if skipped > 0 {
                notice.push_str(&format!("；{skipped} 个路径无法引用已跳过"));
            }
            self.model.set_notice(notice);
        } else if skipped > 0 {
            self.model.set_error("拖入的路径包含无法安全引用的字符，未添加");
        }
        cx.notify();
    }

    /// 移除指定下标的附件。
    pub fn remove_attachment(&mut self, index: usize, cx: &mut Context<Self>) {
        self.model.remove_attachment(index);
        cx.notify();
    }

    /// 宿主完成提示词润色后调用：`Ok(polished)` 替换输入并保留一次撤销；`Err(message)` 显示错误、
    /// 不丢原草稿。
    pub fn apply_polish_result(
        &mut self,
        result: Result<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.model.apply_polish_result(result) {
            PolishApply::Replaced { after, .. } => {
                self.input.update(cx, |input, cx| input.set_content(after, window, cx));
            }
            PolishApply::Failed(_) | PolishApply::Ignored => {}
        }
        cx.notify();
    }

    fn undo_polish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(before) = self.model.take_polish_undo() {
            self.input.update(cx, |input, cx| input.set_content(before, window, cx));
            cx.notify();
        }
    }

    /// 宿主回填输入框草稿（JA-31 回退确认后回填目标用户消息原文）；替换当前草稿并在下一次渲染清错。
    pub fn set_draft(&mut self, text: impl Into<String>, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.into();
        self.input.update(cx, |input, cx| input.set_content(text, window, cx));
        self.model.clear_error();
        self.follow_tail = true;
        cx.notify();
    }

    /// 非阻塞请求重新读取快照与选项（后台 worker 执行，结果经通知回填）。
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if let Err(err) = self.worker.submit(ChatCommand::Reload) {
            self.model.set_error(format!("刷新会话失败：{err}"));
        }
        cx.notify();
    }

    /// 注入 / 菜单的技能与模板数据源；若菜单正打开则立即重建。
    pub fn set_composer_sources(&mut self, sources: ComposerSources, cx: &mut Context<Self>) {
        self.composer_sources = sources;
        if self.composer_help_open {
            self.open_composer_help(cx);
            return;
        }
        if self.composer_menu.open {
            if let Some(hit) = self.composer_trigger.clone() {
                if hit.trigger == TriggerChar::Slash {
                    self.rebuild_slash_menu(&hit, cx);
                }
            }
        }
        cx.notify();
    }

    /// 当前会话工作目录（用于 @ 引用转绝对路径）。
    pub fn set_composer_cwd(&mut self, cwd: Option<String>, cx: &mut Context<Self>) {
        if self.composer_cwd != cwd {
            self.composer_cwd = cwd;
            cx.notify();
        }
    }

    /// 宿主后台返回的文件候选（request_id 过期则丢弃）。
    pub fn apply_file_candidates(
        &mut self,
        request_id: u64,
        candidates: Vec<FileCandidate>,
        cx: &mut Context<Self>,
    ) {
        let Some((pending_id, identity, _query)) = self.composer_pending_file.clone() else {
            return;
        };
        if pending_id != request_id {
            return;
        }
        let Some(hit) = self.composer_trigger.clone() else {
            self.composer_pending_file = None;
            return;
        };
        if hit.trigger != TriggerChar::At
            || (TriggerIdentity { trigger: hit.trigger, span_start: hit.span_start }) != identity
        {
            self.composer_pending_file = None;
            return;
        }
        self.composer_pending_file = None;
        if !self.composer_menu.open {
            return;
        }
        let items = file_menu_items(&candidates);
        self.composer_menu.settle_group(MenuGroupKind::Files, items);
        self.sync_input_menu_active(cx);
        self.scroll_menu_to_highlight();
        cx.notify();
    }

    fn rebuild_slash_menu(&mut self, hit: &TriggerHit, cx: &mut Context<Self>) {
        let identity = TriggerIdentity { trigger: hit.trigger, span_start: hit.span_start };
        if !self.composer_menu.open || self.composer_menu.trigger != Some(identity) {
            self.composer_menu.open_with_groups(
                identity,
                &[MenuGroupKind::Commands, MenuGroupKind::Skills, MenuGroupKind::Templates],
            );
        }
        let groups = slash_groups(&hit.query, &self.composer_sources);
        for (kind, items) in groups {
            self.composer_menu.settle_group(kind, items);
        }
        if self.composer_menu.groups.is_empty() {
            self.composer_menu.close();
        }
        self.sync_input_menu_active(cx);
        self.scroll_menu_to_highlight();
        cx.notify();
    }

    fn open_composer_help(&mut self, cx: &mut Context<Self>) {
        self.composer_menu.clear_dismissed();
        let identity = TriggerIdentity { trigger: TriggerChar::Slash, span_start: 0 };
        self.composer_menu.open_with_groups(
            identity,
            &[MenuGroupKind::Commands, MenuGroupKind::Skills, MenuGroupKind::Templates],
        );
        let groups = slash_groups("", &self.composer_sources);
        for (kind, items) in groups {
            self.composer_menu.settle_group(kind, items);
        }
        self.composer_trigger = None;
        self.composer_pending_file = None;
        self.sync_input_menu_active(cx);
        self.scroll_menu_to_highlight();
        cx.notify();
    }

    fn on_composer_input_changed(
        &mut self,
        content: String,
        cursor: usize,
        composing: bool,
        cx: &mut Context<Self>,
    ) {
        if self.composer_help_open {
            if content == self.composer_help_anchor {
                self.sync_input_menu_active(cx);
                return;
            }
            self.composer_help_open = false;
        }
        let frozen = self.send_enqueued || composing;
        let tier =
            derive_tier(&content, cursor, frozen, |name| is_known_command(name, &self.composer_sources));
        let Some(hit) = detect_trigger(&content, cursor, tier) else {
            self.composer_menu.close();
            self.composer_menu.clear_dismissed();
            self.composer_trigger = None;
            self.composer_pending_file = None;
            self.sync_input_menu_active(cx);
            return;
        };
        let identity = TriggerIdentity { trigger: hit.trigger, span_start: hit.span_start };
        if self.composer_menu.is_dismissed(identity) {
            self.composer_menu.close();
            self.composer_trigger = Some(hit);
            self.composer_pending_file = None;
            self.sync_input_menu_active(cx);
            return;
        }
        self.composer_trigger = Some(hit.clone());
        match hit.trigger {
            TriggerChar::At => {
                let same_trigger = self.composer_menu.open
                    && self.composer_menu.trigger == Some(identity)
                    && self.composer_menu.groups.iter().any(|group| group.kind == MenuGroupKind::Files);
                let pending_same =
                    self.composer_pending_file.as_ref().is_some_and(|(_, pending_identity, query)| {
                        *pending_identity == identity && *query == hit.query
                    });
                if pending_same {
                    self.sync_input_menu_active(cx);
                    return;
                }
                if same_trigger {
                    self.composer_menu.begin_pending();
                } else {
                    self.composer_menu.open_with_groups(identity, &[MenuGroupKind::Files]);
                }
                self.composer_file_request_seq = self.composer_file_request_seq.wrapping_add(1);
                let request_id = self.composer_file_request_seq;
                self.composer_pending_file = Some((request_id, identity, hit.query.clone()));
                cx.emit(ChatViewEvent::RequestFileCandidates { request_id, query: hit.query.clone() });
            }
            TriggerChar::Slash => {
                self.composer_pending_file = None;
                if self.composer_menu.open && self.composer_menu.trigger == Some(identity) {
                    if self.composer_menu.groups.is_empty() {
                        self.composer_menu.open_with_groups(
                            identity,
                            &[MenuGroupKind::Commands, MenuGroupKind::Skills, MenuGroupKind::Templates],
                        );
                    }
                } else {
                    self.composer_menu.open_with_groups(
                        identity,
                        &[MenuGroupKind::Commands, MenuGroupKind::Skills, MenuGroupKind::Templates],
                    );
                }
                let groups = slash_groups(&hit.query, &self.composer_sources);
                for (kind, items) in groups {
                    self.composer_menu.settle_group(kind, items);
                }
                if self.composer_menu.groups.is_empty() {
                    self.composer_menu.close();
                }
            }
        }
        self.sync_input_menu_active(cx);
        self.scroll_menu_to_highlight();
        cx.notify();
    }

    fn sync_input_menu_active(&mut self, cx: &mut Context<Self>) {
        let active = self.composer_menu.has_visible_items();
        self.input.update(cx, |input, cx| input.set_menu_active(active, cx));
    }

    fn scroll_menu_to_highlight(&self) {
        if let Some(index) = self.composer_menu.highlight_visual_index() {
            self.composer_menu_scroll.scroll_to_item(index + usize::from(self.composer_help_open));
        }
    }

    fn close_composer_menu(&mut self, cx: &mut Context<Self>) {
        self.composer_menu.close();
        self.composer_trigger = None;
        self.composer_pending_file = None;
        self.composer_help_open = false;
        self.sync_input_menu_active(cx);
    }

    fn handle_composer_menu_key(&mut self, key: ComposerMenuKey, cx: &mut Context<Self>) {
        let composing = self.input.read(cx).is_composing();
        if composing {
            return;
        }
        let outcome = self.composer_menu.handle_key(key, composing);
        match outcome {
            MenuKeyOutcome::Ignored => {}
            MenuKeyOutcome::Handled => {
                self.scroll_menu_to_highlight();
                self.sync_input_menu_active(cx);
                cx.notify();
            }
            MenuKeyOutcome::Dismissed => {
                if self.composer_help_open {
                    self.composer_help_open = false;
                    self.composer_menu.clear_dismissed();
                }
                self.composer_pending_file = None;
                self.sync_input_menu_active(cx);
                cx.notify();
            }
            MenuKeyOutcome::Selected(item) => self.handle_menu_selected(item, cx),
            MenuKeyOutcome::Drill(item) => self.handle_menu_drill(item, cx),
        }
    }

    fn on_menu_item_mouse_down(&mut self, group: usize, item: usize, cx: &mut Context<Self>) {
        match self.composer_menu.click(group, item) {
            MenuKeyOutcome::Handled => {
                self.sync_input_menu_active(cx);
                cx.notify();
            }
            MenuKeyOutcome::Selected(selected) => self.handle_menu_selected(selected, cx),
            MenuKeyOutcome::Drill(selected) => self.handle_menu_drill(selected, cx),
            MenuKeyOutcome::Ignored | MenuKeyOutcome::Dismissed => {}
        }
    }

    fn handle_menu_selected(&mut self, item: MenuItem, cx: &mut Context<Self>) {
        let content = self.input.read(cx).content().to_owned();
        match item.value {
            MenuValue::File(candidate) => {
                let Some(hit) = self.composer_trigger.clone() else {
                    return;
                };
                if hit.trigger != TriggerChar::At {
                    return;
                }
                let cwd = self.composer_cwd.clone();
                let Some(edit) = apply_mention_selection(
                    &content,
                    hit.span_start,
                    hit.span_end,
                    cwd.as_deref().map(std::path::Path::new),
                    &candidate,
                    hit.quoted,
                ) else {
                    self.model.set_error("该路径包含无法安全引用的字符，未插入");
                    cx.notify();
                    return;
                };
                let range_utf16 = byte_range_to_utf16(&content, hit.span_start..hit.span_end);
                self.pending_composer_edit = Some((range_utf16, edit.replacement));
                let identity = TriggerIdentity { trigger: hit.trigger, span_start: hit.span_start };
                self.composer_menu.dismissed = Some(identity);
                self.close_composer_menu(cx);
                cx.notify();
            }
            MenuValue::Insert { text } => {
                let range_utf16 = match self.composer_trigger.as_ref() {
                    Some(hit) if hit.trigger == TriggerChar::Slash => {
                        byte_range_to_utf16(&content, hit.span_start..hit.span_end)
                    }
                    _ => 0..content.encode_utf16().count(),
                };
                self.pending_composer_edit = Some((range_utf16, text));
                self.close_composer_menu(cx);
                cx.notify();
            }
        }
    }

    fn handle_menu_drill(&mut self, item: MenuItem, cx: &mut Context<Self>) {
        let MenuValue::File(candidate) = item.value else {
            return;
        };
        let content = self.input.read(cx).content().to_owned();
        let Some(hit) = self.composer_trigger.clone() else {
            return;
        };
        let Some(edit) =
            apply_directory_drill(&content, hit.span_start, hit.span_end, &candidate, hit.quoted)
        else {
            return;
        };
        let range_utf16 = byte_range_to_utf16(&content, hit.span_start..hit.span_end);
        self.pending_composer_edit = Some((range_utf16, edit.replacement));
        self.composer_help_open = false;
        self.on_composer_input_changed(edit.text, edit.caret, false, cx);
        cx.notify();
    }

    fn clear_composer_after_host_command(&mut self, cx: &mut Context<Self>) {
        self.clear_input_on_render = true;
        self.close_composer_menu(cx);
        cx.notify();
    }

    fn execute_host_command(&mut self, command: HostCommand, cx: &mut Context<Self>) {
        match command {
            HostCommand::Compact { instructions } => {
                if self.settings_in_flight {
                    return;
                }
                match self.worker.submit(ChatCommand::Compact { instructions }) {
                    Ok(()) => {
                        self.settings_in_flight = true;
                        self.model.clear_error();
                        self.model.clear_notice();
                        self.clear_composer_after_host_command(cx);
                    }
                    Err(err) => {
                        self.model.set_error(format!("压缩上下文失败：{err}"));
                        cx.notify();
                    }
                }
            }
            HostCommand::Model { target } => match target {
                None => {
                    self.model.clear_error();
                    self.model.open_menu = Some(ComposerMenu::Model);
                    self.model.context_panel_open = false;
                    self.clear_composer_after_host_command(cx);
                }
                Some(argument) => {
                    let options = self.model.options.clone();
                    match crate::composer::resolve_model_argument(
                        &options.models,
                        &options.providers,
                        &argument,
                    ) {
                        Ok(model_ref) => {
                            self.clear_composer_after_host_command(cx);
                            self.choose_model(Some(model_ref), cx);
                        }
                        Err(message) => {
                            self.model.set_error(message);
                            cx.notify();
                        }
                    }
                }
            },
            HostCommand::Thinking { level } => match level {
                None => {
                    self.model.clear_error();
                    self.model.open_menu = Some(ComposerMenu::Thinking);
                    self.model.context_panel_open = false;
                    self.clear_composer_after_host_command(cx);
                }
                Some(level) => {
                    self.clear_composer_after_host_command(cx);
                    self.choose_thinking(Some(level), cx);
                }
            },
            HostCommand::Permission { preset } => match preset {
                None => {
                    self.model.clear_error();
                    self.model.open_menu = Some(ComposerMenu::Permission);
                    self.model.context_panel_open = false;
                    self.clear_composer_after_host_command(cx);
                }
                Some(preset) => {
                    let parsed = match preset.as_str() {
                        "read-only" => PermissionPreset::ReadOnly,
                        "workspace-write" => PermissionPreset::WorkspaceWrite,
                        _ => PermissionPreset::FullAccess,
                    };
                    self.clear_composer_after_host_command(cx);
                    self.choose_permission(parsed, cx);
                }
            },
            HostCommand::Export { format } => {
                let command = match format {
                    ExportFormat::Markdown => ChatViewHostCommand::ExportMarkdown,
                    ExportFormat::Jsonl => ChatViewHostCommand::ExportSessionLog,
                };
                self.clear_composer_after_host_command(cx);
                cx.emit(ChatViewEvent::HostCommand { command });
            }
            HostCommand::Restart => {
                self.clear_composer_after_host_command(cx);
                cx.emit(ChatViewEvent::HostCommand { command: ChatViewHostCommand::RestartSession });
            }
            HostCommand::Settings => {
                self.clear_composer_after_host_command(cx);
                cx.emit(ChatViewEvent::HostCommand { command: ChatViewHostCommand::OpenSettings });
            }
            HostCommand::Hooks => {
                self.clear_composer_after_host_command(cx);
                cx.emit(ChatViewEvent::HostCommand { command: ChatViewHostCommand::OpenSettingsHooks });
            }
            HostCommand::Help => {
                self.model.clear_error();
                self.model.clear_notice();
                self.clear_input_on_render = true;
                self.composer_help_open = true;
                self.composer_help_anchor = String::new();
                self.open_composer_help(cx);
                cx.notify();
            }
        }
    }

    fn submit_from_input(&mut self, cx: &mut Context<Self>) {
        let draft = self.input.read(cx).content().to_owned();
        let raw = draft.trim().to_owned();
        match self.model.composer_mode() {
            ComposerMode::Normal => {
                match resolve_host_command(&raw) {
                    Ok(Some(command)) => {
                        self.execute_host_command(command, cx);
                        return;
                    }
                    Err(message) => {
                        self.model.set_error(message);
                        cx.notify();
                        return;
                    }
                    Ok(None) => {}
                }
                let outgoing = self.model.compose_outgoing_text(&raw);
                if outgoing.trim().is_empty() || self.loading || self.send_enqueued {
                    return;
                }
                if outgoing.trim() == "/hooks" {
                    // 01 提供 /hooks 到 Hooks 管理视图的最小路由；03 的宿主命令路由合并后仍复用同一事件。
                    self.clear_input_on_render = true;
                    self.model.clear_error();
                    cx.emit(ChatViewEvent::OpenHooksManager);
                    cx.notify();
                    return;
                }
                match self.worker.submit(ChatCommand::Send { text: outgoing }) {
                    Ok(()) => {
                        self.send_enqueued = true;
                        self.follow_tail = true;
                        self.model.clear_error();
                        self.model.clear_notice();
                        self.model.clear_attachments();
                        self.clear_input_on_render = true;
                        self.close_composer_menu(cx);
                        self.scroll_handle.scroll_to_bottom();
                    }
                    Err(err) => self.model.set_error(format!("发送失败：{err}")),
                }
                cx.notify();
            }
            ComposerMode::AnswerInput => {
                if self.answer_in_flight.is_some() {
                    return;
                }
                let Some(pending) = self.model.active_pending().cloned() else {
                    return;
                };
                let answer = if raw.is_empty() { pending.prefill.clone().unwrap_or_default() } else { raw };
                if answer.trim().is_empty() {
                    self.model.set_error("请输入回答内容后再提交");
                    cx.notify();
                    return;
                }
                match self.worker.submit(ChatCommand::RespondInteraction {
                    interaction_id: pending.interaction_id.clone(),
                    response: InteractionResponse::Value(answer),
                }) {
                    Ok(()) => {
                        self.answer_in_flight = Some(pending.interaction_id);
                        self.model.clear_error();
                        self.clear_input_on_render = true;
                    }
                    Err(err) => self.model.set_error(format!("提交回答失败：{err}")),
                }
                cx.notify();
            }
            ComposerMode::Busy | ComposerMode::InteractionPending => {}
        }
    }

    fn stop_turn(&mut self, cx: &mut Context<Self>) {
        // 停止优先：先把平滑流式游标推进到终态，避免停止瞬间文字倒退。
        self.model.flush_stream();
        match self.worker.submit(ChatCommand::Stop) {
            Ok(()) => self.model.clear_error(),
            Err(err) => self.model.set_error(format!("停止失败：{err}")),
        }
        cx.notify();
    }

    fn retry_turn(&mut self, cx: &mut Context<Self>) {
        if self.send_enqueued {
            return;
        }
        let Some(text) = self.model.retry_text().map(str::to_owned) else {
            return;
        };
        match self.worker.submit(ChatCommand::Retry { text }) {
            Ok(()) => {
                self.send_enqueued = true;
                self.follow_tail = true;
                self.model.clear_error();
            }
            Err(err) => self.model.set_error(format!("重试失败：{err}")),
        }
        cx.notify();
    }

    fn answer_approval(&mut self, answer: ApprovalAnswer, cx: &mut Context<Self>) {
        if self.answer_in_flight.is_some() {
            return;
        }
        let Some(interaction_id) = self
            .model
            .active_pending()
            .filter(|pending| pending.is_approval())
            .map(|pending| pending.interaction_id.clone())
        else {
            return;
        };
        match self
            .worker
            .submit(ChatCommand::AnswerApproval { interaction_id: interaction_id.clone(), answer })
        {
            Ok(()) => {
                self.answer_in_flight = Some(interaction_id);
                self.model.clear_error();
            }
            Err(err) => self.model.set_error(format!("回答审批失败：{err}")),
        }
        cx.notify();
    }

    fn respond_generic(&mut self, response: InteractionResponse, cx: &mut Context<Self>) {
        if self.answer_in_flight.is_some() {
            return;
        }
        let Some(interaction_id) = self.model.active_pending().map(|pending| pending.interaction_id.clone())
        else {
            return;
        };
        match self
            .worker
            .submit(ChatCommand::RespondInteraction { interaction_id: interaction_id.clone(), response })
        {
            Ok(()) => {
                self.answer_in_flight = Some(interaction_id);
                self.model.clear_error();
            }
            Err(err) => self.model.set_error(format!("回答交互失败：{err}")),
        }
        cx.notify();
    }

    fn choose_model(&mut self, model_ref: Option<String>, cx: &mut Context<Self>) {
        self.submit_settings_command(ChatCommand::SetModel { model_ref }, cx);
    }

    fn choose_thinking(&mut self, level: Option<String>, cx: &mut Context<Self>) {
        if self.model.selected_thinking == level {
            cx.notify();
            return;
        }
        // 本地先切换以即时反馈；后台命令串行执行，不阻塞连续交互。
        self.model.selected_thinking = level.clone();
        match self.worker.submit(ChatCommand::SetThinking { level }) {
            Ok(()) => self.model.clear_error(),
            Err(err) => self.model.set_error(format!("切换思考强度失败：{err}")),
        }
        cx.notify();
    }

    fn choose_prompt(&mut self, preset_id: Option<String>, cx: &mut Context<Self>) {
        self.submit_settings_command(ChatCommand::SetPromptPreset { preset_id }, cx);
    }

    fn choose_permission(&mut self, preset: PermissionPreset, cx: &mut Context<Self>) {
        self.submit_settings_command(ChatCommand::SetPermission { permission: preset }, cx);
    }

    fn submit_settings_command(&mut self, command: ChatCommand, cx: &mut Context<Self>) {
        if self.settings_in_flight {
            return;
        }
        let label = command.label_zh();
        match self.worker.submit(command) {
            Ok(()) => {
                self.settings_in_flight = true;
                self.model.close_menu();
                self.model.clear_error();
            }
            Err(err) => {
                self.model.set_error(format!("{label}失败：{err}"));
                self.model.close_menu();
            }
        }
        cx.notify();
    }

    fn handle_plus_action(&mut self, action: PlusMenuAction, cx: &mut Context<Self>) {
        let draft = self.input.read(cx).content().to_owned();
        if !self.model.plus_menu_enabled(action, &draft) {
            return;
        }
        if let Some(event) = self.model.perform_plus_action(action, &draft) {
            cx.emit(event);
        }
        cx.notify();
    }

    fn toggle_favorite(&mut self, model_ref: String, cx: &mut Context<Self>) {
        self.model.toggle_favorite_model(&model_ref);
        cx.emit(ChatViewEvent::ToggleFavoriteModel { model_ref });
        cx.notify();
    }

    fn open_goal_editor(&mut self, cx: &mut Context<Self>) {
        self.model.open_goal_editor();
        self.goal_editor_synced = false;
        cx.notify();
    }

    fn submit_goal_editor(&mut self, cx: &mut Context<Self>) {
        if !self.model.goal_editor_open {
            return;
        }
        let text = self.goal_input.read(cx).content().trim().to_owned();
        self.model.set_goal_editor_text(text);
        match self.model.goal_editor_submit() {
            Some(event) => {
                cx.emit(event);
                cx.notify();
            }
            None => {
                self.model.set_error("请输入目标内容后再提交");
                cx.notify();
            }
        }
    }

    fn emit_goal_action(&mut self, action: GoalActionUi, cx: &mut Context<Self>) {
        let event = self.model.goal_action_event(action);
        cx.emit(event);
        cx.notify();
    }

    fn jump_to_round(&mut self, tick: RoundTick, cx: &mut Context<Self>) {
        let event = self.model.round_selected_event(&tick);
        self.model.active_round = Some(tick.round_index);
        if let Some(entry_index) = self.model.entries.iter().position(|entry| entry.id() == tick.entry_id) {
            let child_index =
                self.entry_child_indices.borrow().get(entry_index).copied().unwrap_or(entry_index);
            self.follow_tail = false;
            self.scroll_handle.scroll_to_item(child_index);
        }
        cx.emit(event);
        cx.notify();
    }

    fn close_transient_panels(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        if self.thinking_drag_ratio.take().is_some() {
            changed = true;
        }
        if self.model.context_panel_open {
            self.model.close_context_panel();
            changed = true;
        }
        if self.model.open_menu.is_some() {
            self.model.close_menu();
            changed = true;
        }
        if self.model.goal_editor_open {
            self.model.close_goal_editor();
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// 点击聊天区空白/页头等外部区域时关闭所有浮层（含电脑操作弹层）。
    fn dismiss_all_popovers(&mut self, cx: &mut Context<Self>) {
        self.close_transient_panels(cx);
        self.close_composer_menu(cx);
        if self.computer_use_chip.read(cx).is_open() {
            self.computer_use_chip.update(cx, |chip, cx| chip.set_open_with_cx(false, cx));
            cx.notify();
        }
    }

    /// 统一的“丢失焦点即关闭”判断：根节点收到任何鼠标按下时，若点击不在这组按钮/弹层内，
    /// 则关闭已打开的弹层；点击电脑操作芯片时同时收起其它 Composer 菜单。
    fn on_root_mouse_down(&mut self, event: &MouseDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let position = event.position;
        let chip_open;
        let chip_popover;
        {
            let chip = self.computer_use_chip.read(cx);
            chip_open = chip.is_open();
            chip_popover = chip.popover_bounds();
        }
        let chip_bounds = self.chip_bounds.borrow().to_owned();
        let inside_chip_button = pointer_in_bounds(chip_bounds, position);
        let inside_chip_popover = pointer_in_bounds(chip_popover, position);
        let mut changed = false;
        if chip_open && !inside_chip_button && !inside_chip_popover {
            self.computer_use_chip.update(cx, |chip, cx| chip.set_open_with_cx(false, cx));
            changed = true;
        }
        if inside_chip_button && self.model.open_menu.is_some() {
            self.model.close_menu();
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    fn thinking_ratio_at(&self, position: gpui::Point<Pixels>) -> Option<f32> {
        let bounds = self.thinking_track_bounds.borrow().to_owned()?;
        let radius = THINKING_KNOB_SIZE / 2.0;
        let left = f32::from(bounds.origin.x) + radius;
        let right = f32::from(bounds.origin.x + bounds.size.width) - radius;
        if right <= left {
            return Some(0.0);
        }
        Some(((f32::from(position.x) - left) / (right - left)).clamp(0.0, 1.0))
    }

    fn update_thinking_drag(&mut self, position: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let Some(ratio) = self.thinking_ratio_at(position) else {
            return;
        };
        let next = snap_thinking_drag_ratio(ratio, self.model.thinking_slider().len());
        if self.thinking_drag_ratio != Some(next) {
            self.thinking_drag_ratio = Some(next);
            cx.notify();
        }
    }

    fn finish_thinking_drag(&mut self, cx: &mut Context<Self>) {
        let Some(ratio) = self.thinking_drag_ratio.take() else {
            return;
        };
        let levels = self.model.thinking_slider();
        let count = levels.len();
        if count == 0 {
            cx.notify();
            return;
        }
        let index =
            if count <= 1 { 0 } else { ((ratio * (count - 1) as f32).round() as usize).min(count - 1) };
        let choice = levels[index].value.clone();
        cx.notify();
        self.choose_thinking(choice, cx);
    }

    fn on_thinking_track_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ratio) = self.thinking_ratio_at(event.position) {
            let count = self.model.thinking_slider().len();
            self.thinking_drag_ratio = Some(snap_thinking_drag_ratio(ratio, count));
            cx.notify();
        }
    }

    fn on_thinking_track_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(gpui::MouseButton::Left) {
            return;
        }
        if self.thinking_drag_ratio.is_some() {
            self.update_thinking_drag(event.position, cx);
        }
    }

    fn sync_input_config(&mut self, cx: &mut Context<Self>) {
        let enter_for_newline = self.model.preferences.enter_for_newline;
        let smart_list = self.model.preferences.smart_list;
        let max_lines = if self.model.composer_fullscreen() { 24 } else { 8 };
        let config = (enter_for_newline, smart_list, max_lines);
        if self.last_input_config != config {
            self.last_input_config = config;
            self.input.update(cx, |input, cx| {
                input.set_enter_for_newline(enter_for_newline, cx);
                input.set_smart_list(smart_list, cx);
                input.set_max_lines(max_lines, cx);
            });
        }
    }

    // -----------------------------------------------------------------------
    // 渲染
    // -----------------------------------------------------------------------

    fn render_transcript(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<gpui::Div> {
        let c = theme.colors;
        let loading = self.loading;
        let is_empty = self.model.entries.is_empty();
        let (empty_title, empty_hint) = self.model.empty_state_copy();
        let entries = self.render_entries(theme, cx);
        let rail_ticks = self.model.round_ticks();
        div()
            .id("chat-transcript")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .when(loading, |el| {
                el.items_center().justify_center().child(
                    div().text_size(theme.typography.sm).text_color(c.text_muted).child("正在打开对话…"),
                )
            })
            .when(!loading && is_empty, |el| {
                el.items_center()
                    .justify_center()
                    .gap(theme.spacing.sm)
                    .px(theme.spacing.xxl)
                    .child(brand::tile(theme, px(36.0), px(27.0)))
                    .child(
                        div()
                            .text_size(theme.typography.lg)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child(empty_title),
                    )
                    .child(
                        div()
                            .max_w(px(440.0))
                            .text_center()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_secondary)
                            .child(empty_hint),
                    )
            })
            .when(!loading && !is_empty, |el| {
                el.child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .w_full()
                        .child(
                            div()
                                .id("chat-transcript-scroll")
                                .flex()
                                .flex_col()
                                .gap(theme.spacing.md)
                                .flex_1()
                                .min_w(px(0.0))
                                .h_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll_handle)
                                .pl(px(54.0))
                                .pr(theme.spacing.xl)
                                .py(theme.spacing.lg)
                                .on_mouse_down(
                                    gpui::MouseButton::Left,
                                    cx.listener(|this, _, _, cx| this.close_transient_panels(cx)),
                                )
                                .children(entries),
                        )
                        .child(self.render_round_rail(theme, &rail_ticks, cx)),
                )
            })
    }

    /// 左侧纵向时间刻度：每轮对话对应一根刻度，垂直居中紧凑排列；鼠标扫过时高亮当前刻度并悬浮预览对应轮次的用户消息。
    fn render_round_rail(
        &self,
        theme: &Theme,
        rail_ticks: &[RoundTick],
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let mut rail = div()
            .id("chat-round-rail")
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(px(72.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(1.0))
            .py(theme.spacing.lg)
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered && this.rail_hovered.is_some() {
                    this.rail_hovered = None;
                    cx.notify();
                }
            }));
        for (index, tick) in rail_ticks.iter().enumerate() {
            let hovered = self.rail_hovered == Some(index);
            let active = self.model.active_round == Some(tick.round_index);
            let bar_width = 12.0 + ((index % 5) as f32) * 1.5 + if hovered || active { 5.0 } else { 0.0 };
            let bar_color = if hovered || active { c.accent } else { c.text_muted };
            let mut tick_el = div()
                .id(SharedString::from(format!("chat-round-tick-{index}")))
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .w(px(36.0))
                .h(px(6.0))
                .flex_none()
                .cursor_pointer()
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    let next = if *hovered {
                        Some(index)
                    } else if this.rail_hovered == Some(index) {
                        None
                    } else {
                        this.rail_hovered
                    };
                    if next != this.rail_hovered {
                        this.rail_hovered = next;
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .h(px(2.0))
                        .w(px(bar_width))
                        .rounded(px(1.0))
                        .bg(bar_color)
                        .when(tick.reverted && !hovered, |el| el.opacity(0.4)),
                );
            let tick_click = tick.clone();
            tick_el = tick_el.on_click(cx.listener(move |this, _, _, cx| {
                this.jump_to_round(tick_click.clone(), cx);
            }));
            if hovered {
                if let Some(text) = self.model.round_user_message(&tick.entry_id).map(str::to_owned) {
                    let snippet = truncate_display(text.trim(), 180);
                    let preview = div()
                        .id("chat-round-preview")
                        .absolute()
                        .left(px(44.0))
                        .top(px(-8.0))
                        .w(px(300.0))
                        .occlude()
                        .flex()
                        .flex_col()
                        .gap(theme.spacing.xs)
                        .p(theme.spacing.md)
                        .rounded(theme.radii.lg)
                        .border_1()
                        .border_color(c.border_strong)
                        .bg(c.elevated)
                        .shadow_lg()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(theme.spacing.sm)
                                .child(icons::icon_sized(Icon::Undo2, px(12.0)).text_color(c.accent))
                                .child(
                                    div()
                                        .text_size(theme.typography.xs)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c.text_primary)
                                        .child(format!("第 {} 轮 · 你", tick.round_index + 1)),
                                )
                                .when(tick.reverted, |el| {
                                    el.child(components::badge(theme, "已回退", BadgeTone::Neutral))
                                }),
                        )
                        .child(
                            div().text_size(theme.typography.sm).text_color(c.text_secondary).child(snippet),
                        )
                        .child(
                            div()
                                .text_size(theme.typography.micro)
                                .text_color(c.text_muted)
                                .child(format!("{} 步 · 点击跳转到这一轮", tick.step_count.max(1))),
                        );
                    tick_el = tick_el.child(preview);
                }
            }
            rail = rail.child(tick_el);
        }
        rail
    }

    /// 渲染对话条目：按用户消息分轮，每轮首次出现助手相关内容前加无图标“Just”标签；
    /// 轮内思考与工具调用聚合为一个可折叠的“执行过程”组（默认收起，回合终态自动收起）。
    /// 同时记录“条目下标 → 滚动容器子元素下标”的映射，供左侧时间轴跳转定位。
    fn render_entries(&self, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let entries = &self.model.entries;
        let mut children: Vec<AnyElement> = Vec::new();
        let mut child_indices = vec![0usize; entries.len()];
        let mut start = 0usize;
        while start < entries.len() {
            let mut end = start + 1;
            while end < entries.len() && !matches!(entries[end], TranscriptEntry::User { .. }) {
                end += 1;
            }
            self.render_round(theme, start, end, entries, &mut children, &mut child_indices, cx);
            start = end;
        }
        *self.entry_child_indices.borrow_mut() = child_indices;
        children
    }

    #[allow(clippy::too_many_arguments)]
    fn render_round(
        &self,
        theme: &Theme,
        start: usize,
        end: usize,
        entries: &[TranscriptEntry],
        children: &mut Vec<AnyElement>,
        child_indices: &mut [usize],
        cx: &mut Context<Self>,
    ) {
        let c = theme.colors;
        let round_key = entries[start].id().to_owned();
        let process_indices: Vec<usize> = (start..end)
            .filter(|&index| {
                matches!(entries[index], TranscriptEntry::Thinking { .. } | TranscriptEntry::ToolCall { .. })
            })
            .collect();
        let mut assistant_label_added = false;
        let mut process_group_emitted = false;
        let mut cursor = start;
        while cursor < end {
            let entry = &entries[cursor];
            match entry {
                TranscriptEntry::User { id, text, at_ms, .. } => {
                    let reverted = self.model.rewind.reverted_entry_ids.iter().any(|entry_id| entry_id == id);
                    child_indices[cursor] = children.len();
                    children.push(
                        self.render_user_entry(theme, id, text, *at_ms, reverted, cx).into_any_element(),
                    );
                    cursor += 1;
                }
                TranscriptEntry::Thinking { .. } | TranscriptEntry::ToolCall { .. } => {
                    if !process_group_emitted {
                        process_group_emitted = true;
                        if !assistant_label_added {
                            assistant_label_added = true;
                            children.push(Self::render_assistant_label(theme));
                        }
                        let group_child_index = children.len();
                        for &index in &process_indices {
                            child_indices[index] = group_child_index;
                        }
                        let steps = process_indices.len();
                        let expanded = self.model.is_process_expanded(&round_key);
                        let toggle_key = round_key.clone();
                        let header = div()
                            .id(SharedString::from(format!("chat-process-toggle-{round_key}")))
                            .flex()
                            .items_center()
                            .gap(theme.spacing.sm)
                            .px(theme.spacing.sm)
                            .py(theme.spacing.xs)
                            .rounded(theme.radii.sm)
                            .cursor_pointer()
                            .hover(move |s| s.bg(c.hover))
                            .child(
                                icons::icon(if expanded { Icon::ChevronDown } else { Icon::ChevronRight })
                                    .text_color(c.text_muted),
                            )
                            .child(
                                div()
                                    .text_size(theme.typography.sm)
                                    .text_color(c.text_secondary)
                                    .child("执行过程"),
                            )
                            .child(components::badge(theme, format!("{steps} 步"), BadgeTone::Neutral))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.model.toggle_process(&toggle_key);
                                cx.notify();
                            }));
                        let mut group = div().flex().flex_col().gap(theme.spacing.xs).w_full().child(header);
                        if expanded {
                            for (step, &index) in process_indices.iter().enumerate() {
                                let step_no = step + 1;
                                let element = match &entries[index] {
                                    TranscriptEntry::Thinking { id, text, status, .. } => self
                                        .render_thinking_entry(theme, id, text, *status, Some(step_no), cx)
                                        .into_any_element(),
                                    TranscriptEntry::ToolCall {
                                        id,
                                        name,
                                        arguments,
                                        summary,
                                        status,
                                        result_text,
                                        error,
                                        duration_ms,
                                        ..
                                    } => self
                                        .render_tool_entry(
                                            theme,
                                            id,
                                            name,
                                            arguments,
                                            summary,
                                            *status,
                                            result_text.as_deref(),
                                            error.as_deref(),
                                            *duration_ms,
                                            Some(step_no),
                                            cx,
                                        )
                                        .into_any_element(),
                                    _ => continue,
                                };
                                group = group.child(element);
                            }
                        }
                        children.push(group.into_any_element());
                    }
                    cursor += 1;
                }
                TranscriptEntry::Assistant { id, text, status, updated_at, .. } => {
                    if !assistant_label_added {
                        assistant_label_added = true;
                        children.push(Self::render_assistant_label(theme));
                    }
                    child_indices[cursor] = children.len();
                    children.push(
                        self.render_assistant_entry(theme, id, text, *status, *updated_at, cx)
                            .into_any_element(),
                    );
                    cursor += 1;
                }
                TranscriptEntry::Notice { id, level, text, .. } => {
                    child_indices[cursor] = children.len();
                    children.push(Self::render_notice(theme, id, *level, text).into_any_element());
                    cursor += 1;
                }
            }
        }
    }

    /// 助手回复前的无图标“Just”标签行。
    fn render_assistant_label(theme: &Theme) -> AnyElement {
        let c = theme.colors;
        div()
            .pt(theme.spacing.xs)
            .text_size(theme.typography.xs)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(c.text_secondary)
            .child("Just")
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_user_entry(
        &self,
        theme: &Theme,
        id: &str,
        text: &str,
        at_ms: i64,
        reverted: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let id_owned = id.to_owned();
        div()
            .id(SharedString::from(format!("chat-user-{id}")))
            .flex()
            .flex_row()
            .items_start()
            .gap(theme.spacing.md)
            .w_full()
            .child(
                div()
                    .w(px(92.0))
                    .flex_none()
                    .pt(px(2.0))
                    .text_size(theme.typography.micro)
                    .text_color(c.text_muted)
                    .child(format!("开始时间 {}", format_local_clock(at_ms))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(theme.spacing.xs)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.sm)
                            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child("你"))
                            .when(reverted, |el| {
                                el.child(components::badge(theme, "已回退", BadgeTone::Neutral))
                            }),
                    )
                    .child(
                        div()
                            .max_w(px(680.0))
                            .rounded(theme.radii.lg)
                            .border_1()
                            .border_color(c.border)
                            .bg(c.surface_muted)
                            .px(theme.spacing.lg)
                            .py(theme.spacing.md)
                            .text_size(theme.typography.base)
                            .text_color(c.text_primary)
                            .when(reverted, |el| el.opacity(0.6))
                            .child(text.to_owned()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("chat-rewind-{id}")))
                            .flex()
                            .items_center()
                            .gap(theme.spacing.xs)
                            .rounded(theme.radii.sm)
                            .px(theme.spacing.xs)
                            .py(px(2.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(c.hover))
                            .child(icons::icon_sized(Icon::Undo2, px(12.0)).text_color(c.text_muted))
                            .child(
                                div()
                                    .text_size(theme.typography.micro)
                                    .text_color(c.text_muted)
                                    .child("回退到此消息"),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let event = this.model.rewind_request_event(&id_owned);
                                cx.emit(event);
                                cx.notify();
                            })),
                    ),
            )
    }

    fn render_assistant_entry(
        &self,
        theme: &Theme,
        entry_id: &str,
        text: &str,
        status: EntryStatus,
        updated_at: i64,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let c = theme.colors;
        let visible = self.model.stream_display_text(entry_id, text);
        let mut body = div().flex().flex_col().gap(theme.spacing.sm).w_full().min_w_0();
        if visible.trim().is_empty() {
            let placeholder = match status {
                EntryStatus::Streaming => "正在思考…",
                EntryStatus::Cancelled => "回复已取消",
                EntryStatus::Interrupted => "回复已中断",
                EntryStatus::Error => "回复出错",
                EntryStatus::Complete => "",
            };
            if !placeholder.is_empty() {
                body = body.child(
                    div().text_size(theme.typography.base).text_color(c.text_muted).child(placeholder),
                );
            }
        } else {
            // JA-27/31：助手正文用 just-markdown 完整 GFM 渲染（标题/列表/任务列表/表格/引用/
            // 代码块+语言+复制/行内代码/链接/分隔线），代码块复制回调真实写入剪贴板。
            let document = parse(&visible);
            let options = MarkdownOptions::new().with_id_prefix(format!("chat-md-{entry_id}")).on_copy_code(
                |code, _window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(code.to_owned()));
                },
            );
            body = body.child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(theme.typography.base)
                    .text_color(c.text_primary)
                    .child(render_markdown(&document, theme, &options)),
            );
        }
        let mut header = div().flex().items_center().gap(theme.spacing.sm);
        match status {
            EntryStatus::Streaming => {
                header = header.child(components::badge(theme, "生成中", BadgeTone::Accent));
            }
            EntryStatus::Cancelled => {
                header = header.child(components::badge(theme, "已取消", BadgeTone::Neutral));
            }
            EntryStatus::Interrupted => {
                header = header.child(components::badge(theme, "已中断", BadgeTone::Danger));
            }
            EntryStatus::Error => {
                header = header.child(components::badge(theme, "出错", BadgeTone::Danger));
            }
            EntryStatus::Complete => {}
        }
        let time_label = if status == EntryStatus::Streaming {
            "生成中…".to_owned()
        } else {
            format!("结束时间 {}", format_local_clock(updated_at))
        };
        let copied = self.copied_answer_id.as_deref() == Some(entry_id);
        let copy_id = entry_id.to_owned();
        let copy_text = text.to_owned();
        let copy_button = footer_action(
            theme,
            SharedString::from(format!("chat-copy-answer-{entry_id}")),
            if copied { Icon::Check } else { Icon::Copy },
            if copied { "已复制" } else { "复制回答" },
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
            this.copied_answer_id = Some(copy_id.clone());
            cx.notify();
        }));
        let branch_id = entry_id.to_owned();
        let branch_button = footer_action(
            theme,
            SharedString::from(format!("chat-create-branch-{entry_id}")),
            Icon::GitFork,
            "创建分支",
        )
        .on_click(cx.listener(move |_this, _, _, cx| {
            cx.emit(ChatViewEvent::CreateBranch { entry_id: branch_id.clone() });
            cx.notify();
        }));
        let footer = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(theme.spacing.xs)
            .w_full()
            .pt(theme.spacing.xxs)
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(time_label))
            .child(copy_button)
            .child(branch_button);
        let mut entry = div()
            .id(SharedString::from(format!("assistant-entry-{entry_id}")))
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .w_full();
        if status != EntryStatus::Complete {
            entry = entry.child(header);
        }
        entry.child(body).child(footer)
    }

    fn render_thinking_entry(
        &self,
        theme: &Theme,
        id: &str,
        text: &str,
        status: EntryStatus,
        step: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let c = theme.colors;
        let expanded = self.model.is_thinking_expanded(id);
        let id_owned = id.to_owned();
        let mut header = div()
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .px(theme.spacing.sm)
            .py(theme.spacing.xs)
            .rounded(theme.radii.sm)
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover));
        if let Some(step) = step {
            header = header.child(
                div()
                    .w(px(18.0))
                    .text_size(theme.typography.micro)
                    .text_color(c.text_muted)
                    .child(format!("{step}")),
            );
        }
        header = header
            .child(icons::icon(Icon::ChevronDown).text_color(if expanded { c.accent } else { c.text_muted }))
            .child(div().text_size(theme.typography.sm).text_color(c.text_secondary).child("思考过程"))
            .child(components::badge(theme, status.label_zh(), BadgeTone::Neutral))
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(if expanded {
                "收起"
            } else {
                "展开"
            }));
        let toggle_id = format!("thinking-toggle-{id}");
        div()
            .id(SharedString::from(format!("thinking-{id}")))
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .w_full()
            .child(div().id(toggle_id).child(header).on_click(cx.listener(move |this, _, _, cx| {
                this.model.toggle_thinking(&id_owned);
                cx.notify();
            })))
            .when(expanded, |el| {
                let details = div()
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface_muted)
                    .px(theme.spacing.md)
                    .py(theme.spacing.sm)
                    .text_size(theme.typography.xs)
                    .text_color(c.text_secondary)
                    .child(text.to_owned());
                el.child(motion::reveal(
                    format!("chat-thinking-details-{id}"),
                    details,
                    chat_reveal_spec(theme, self.reduce_motion, MotionSpeed::Fast, 3.0),
                ))
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn render_tool_entry(
        &self,
        theme: &Theme,
        id: &str,
        name: &str,
        arguments: &serde_json::Value,
        summary: &str,
        status: ToolStatus,
        result_text: Option<&str>,
        error: Option<&str>,
        duration_ms: Option<u64>,
        step: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let c = theme.colors;
        let expanded = self.model.is_tool_expanded(id);
        let tone = match status {
            ToolStatus::Running => BadgeTone::Accent,
            ToolStatus::Failed => BadgeTone::Danger,
            ToolStatus::Succeeded | ToolStatus::Cancelled | ToolStatus::Interrupted => BadgeTone::Neutral,
        };
        let icon = tool_icon(name);
        let friendly = friendly_tool_name(name);
        let id_owned = id.to_owned();
        let mut header_row = div().flex().items_center().gap(theme.spacing.sm);
        if let Some(step) = step {
            header_row = header_row.child(
                div()
                    .w(px(18.0))
                    .text_size(theme.typography.micro)
                    .text_color(c.text_muted)
                    .child(format!("{step}")),
            );
        }
        header_row = header_row
            .child(icons::icon(icon).text_color(c.text_secondary))
            .child(
                div()
                    .text_size(theme.typography.sm)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.text_primary)
                    .child(friendly),
            )
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(name.to_owned()))
            .child(components::badge(theme, tool_status_label_zh(status), tone))
            .child(div().flex_1())
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(if expanded {
                "收起"
            } else {
                "详情"
            }));
        let mut card = div()
            .id(SharedString::from(format!("tool-{id}")))
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .w_full()
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .px(theme.spacing.md)
            .py(theme.spacing.sm)
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover))
            .child(header_row);
        if !summary.trim().is_empty() {
            card = card.child(
                div()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_secondary)
                    .child(truncate_display(summary, 240)),
            );
        }
        if let Some(error) = error.filter(|text| !text.trim().is_empty()) {
            card = card.child(
                div()
                    .text_size(theme.typography.xs)
                    .text_color(c.danger)
                    .child(format!("错误：{}", truncate_display(error, 500))),
            );
        }
        if expanded {
            let mut details = div()
                .flex()
                .flex_col()
                .gap(theme.spacing.xs)
                .border_t_1()
                .border_color(c.border)
                .pt(theme.spacing.sm)
                .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child("参数"))
                .child(
                    div()
                        .rounded(theme.radii.sm)
                        .bg(c.input_background)
                        .px(theme.spacing.sm)
                        .py(theme.spacing.xs)
                        .font(fonts::mono_font())
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child(arguments.to_string()),
                );
            if let Some(result) = result_text.filter(|text| !text.trim().is_empty()) {
                details = details
                    .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child("结果"))
                    .child(
                        div()
                            .rounded(theme.radii.sm)
                            .bg(c.input_background)
                            .px(theme.spacing.sm)
                            .py(theme.spacing.xs)
                            .font(fonts::mono_font())
                            .text_size(theme.typography.xs)
                            .text_color(if status == ToolStatus::Failed { c.danger } else { c.text_primary })
                            .child(truncate_display(result, 8000)),
                    );
            }
            if let Some(ms) = duration_ms {
                details = details.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_muted)
                        .child(format!("耗时 {ms} ms")),
                );
            }
            card = card.child(motion::reveal(
                format!("chat-tool-details-{id}"),
                details,
                chat_reveal_spec(theme, self.reduce_motion, MotionSpeed::Normal, 4.0),
            ));
        }
        card.on_click(cx.listener(move |this, _, _, cx| {
            this.model.toggle_tool(&id_owned);
            cx.notify();
        }))
    }

    fn render_notice(theme: &Theme, id: &str, level: NoticeLevel, text: &str) -> Stateful<gpui::Div> {
        let c = theme.colors;
        let (bg, border, icon_color, text_color) = match level {
            NoticeLevel::Error => (c.danger_soft, c.danger, c.danger, c.text_primary),
            NoticeLevel::Warning => (c.surface_muted, c.border, c.text_secondary, c.text_secondary),
            NoticeLevel::Info => (c.surface_muted, c.border, c.text_muted, c.text_secondary),
        };
        div()
            .id(SharedString::from(format!("chat-notice-{id}")))
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(border)
            .bg(bg)
            .px(theme.spacing.md)
            .py(theme.spacing.sm)
            .child(icons::icon(Icon::Info).text_color(icon_color))
            .child(
                div()
                    .text_size(theme.typography.xs)
                    .text_color(text_color)
                    .child(truncate_display(text, 1200)),
            )
    }

    fn render_error_banner(
        &self,
        theme: &Theme,
        message: String,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let c = theme.colors;
        let show_env_shortcut = message.contains("设置→环境")
            || (message.contains("PowerShell 7") && message.contains("阻止发送"));
        let mut banner = div()
            .id("chat-error-banner")
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.danger)
            .bg(c.danger_soft)
            .px(theme.spacing.md)
            .py(theme.spacing.sm)
            .child(icons::icon(Icon::Info).text_color(c.danger))
            .child(div().flex_1().text_size(theme.typography.sm).text_color(c.text_primary).child(message));
        if show_env_shortcut {
            banner = banner.child(
                components::button(
                    theme,
                    "chat-open-environment-settings",
                    "打开环境设置",
                    ButtonVariant::Secondary,
                )
                .aria_label("打开环境设置")
                .on_click(cx.listener(|_this, _, _, cx| {
                    cx.emit(ChatViewEvent::OpenEnvironmentSettings);
                })),
            );
        }
        if self.model.can_retry() {
            banner = banner.child(
                components::button(theme, "chat-retry", "重试", ButtonVariant::Secondary)
                    .on_click(cx.listener(|this, _, _, cx| this.retry_turn(cx))),
            );
        }
        banner.child(components::icon_button(theme, "chat-error-dismiss", Icon::X).on_click(cx.listener(
            |this, _, _, cx| {
                this.model.clear_error();
                cx.notify();
            },
        )))
    }
    fn render_pending_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.model.active_pending()?.clone();
        let c = theme.colors;
        let extra = self.model.pending_count().saturating_sub(1);
        let border = if pending.is_approval() { c.accent } else { c.border };
        let mut card = div()
            .id(SharedString::from(format!("pending-card-{}", pending.interaction_id)))
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(border)
            .bg(c.surface)
            .p(theme.spacing.lg);
        if let Some(approval) = &pending.approval {
            card = card
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .child(icons::icon(Icon::Shield).text_color(c.accent))
                        .child(
                            div()
                                .text_size(theme.typography.sm)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_primary)
                                .child("需要你的授权"),
                        )
                        .child(components::badge(theme, "待审批", BadgeTone::Accent))
                        .when(extra > 0, |el| {
                            el.child(
                                div()
                                    .text_size(theme.typography.xs)
                                    .text_color(c.text_muted)
                                    .child(format!("另有 {extra} 个待处理")),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .child(div().text_size(theme.typography.sm).text_color(c.text_primary).child(
                            format!("{}（{}）", friendly_tool_name(&approval.tool_name), approval.tool_name),
                        ))
                        .child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_muted)
                                .child(approval.target_summary.clone()),
                        ),
                )
                .child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child(approval.reason_zh.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .child(
                            components::button(
                                theme,
                                "approval-approve-once",
                                "仅此次允许",
                                ButtonVariant::Primary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.answer_approval(ApprovalAnswer::ApproveOnce, cx);
                            })),
                        )
                        .child(
                            components::button(
                                theme,
                                "approval-approve-session",
                                "本会话允许",
                                ButtonVariant::Secondary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.answer_approval(ApprovalAnswer::ApproveForSession, cx);
                            })),
                        )
                        .child(
                            components::button(
                                theme,
                                "approval-approve-always",
                                "始终允许",
                                ButtonVariant::Secondary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.answer_approval(ApprovalAnswer::ApproveAlways, cx);
                            })),
                        )
                        .child(
                            components::button(theme, "approval-deny", "拒绝", ButtonVariant::Danger)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.answer_approval(ApprovalAnswer::Deny, cx);
                                })),
                        ),
                );
        } else {
            let title = pending.display_title();
            let mut header = div()
                .flex()
                .items_center()
                .gap(theme.spacing.sm)
                .child(icons::icon(Icon::Info).text_color(c.text_secondary))
                .child(
                    div()
                        .text_size(theme.typography.sm)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child(title),
                );
            if extra > 0 {
                header = header.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_muted)
                        .child(format!("另有 {extra} 个待处理")),
                );
            }
            card = card.child(header);
            if !pending.message.trim().is_empty() {
                card = card.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child(pending.message.clone()),
                );
            }
            match pending.method.as_str() {
                "confirm" => {
                    card = card.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.sm)
                            .child(
                                components::button(
                                    theme,
                                    "pending-confirm-yes",
                                    "确认",
                                    ButtonVariant::Primary,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.respond_generic(InteractionResponse::Confirmed(true), cx);
                                })),
                            )
                            .child(
                                components::button(
                                    theme,
                                    "pending-confirm-no",
                                    "取消",
                                    ButtonVariant::Secondary,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.respond_generic(InteractionResponse::Confirmed(false), cx);
                                })),
                            ),
                    );
                }
                "select" => {
                    let mut options = div().flex().flex_col().gap(theme.spacing.xs).w_full();
                    for (index, option) in pending.options.iter().enumerate() {
                        let option_for_click = option.clone();
                        options = options.child(
                            components::button(
                                theme,
                                SharedString::from(format!("pending-select-{index}")),
                                option.clone(),
                                ButtonVariant::Secondary,
                            )
                            .w_full()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.respond_generic(
                                    InteractionResponse::Value(option_for_click.clone()),
                                    cx,
                                );
                            })),
                        );
                    }
                    card = card.child(options).child(
                        components::button(theme, "pending-select-cancel", "取消", ButtonVariant::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.respond_generic(InteractionResponse::Cancelled, cx);
                            })),
                    );
                }
                "input" | "editor" => {
                    card = card.child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child("请在下方输入框填写回答，按发送键或点击「提交回答」。"),
                    );
                    if let Some(prefill) = pending.prefill.as_deref().filter(|text| !text.is_empty()) {
                        card = card.child(
                            div()
                                .rounded(theme.radii.sm)
                                .border_1()
                                .border_color(c.border)
                                .bg(c.input_background)
                                .px(theme.spacing.md)
                                .py(theme.spacing.sm)
                                .text_size(theme.typography.xs)
                                .text_color(c.text_secondary)
                                .child(format!("预填：{prefill}")),
                        );
                    }
                    card = card.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.sm)
                            .child(
                                components::button(
                                    theme,
                                    "pending-answer-submit",
                                    "提交回答",
                                    ButtonVariant::Primary,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.submit_from_input(cx))),
                            )
                            .child(
                                components::button(
                                    theme,
                                    "pending-answer-cancel",
                                    "取消",
                                    ButtonVariant::Secondary,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.respond_generic(InteractionResponse::Cancelled, cx);
                                })),
                            ),
                    );
                }
                _ => {
                    card = card.child(
                        components::button(theme, "pending-unknown-cancel", "取消", ButtonVariant::Secondary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.respond_generic(InteractionResponse::Cancelled, cx);
                            })),
                    );
                }
            }
        }
        let panel = div().px(theme.spacing.xl).pb(theme.spacing.sm).child(card);
        Some(motion::reveal(
            ("chat-pending-panel", 0u64),
            panel,
            chat_reveal_spec(theme, self.reduce_motion, MotionSpeed::Normal, 0.0),
        ))
    }

    fn menu_row(
        theme: &Theme,
        id: String,
        label: String,
        description: Option<String>,
        selected: bool,
        cx: &mut Context<Self>,
        on_select: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let c = theme.colors;
        let mut column = div().flex().flex_col().gap(theme.spacing.xxs).child(
            div()
                .text_size(theme.typography.sm)
                .text_color(if selected { c.text_primary } else { c.text_secondary })
                .child(label),
        );
        if let Some(description) = description {
            column = column
                .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(description));
        }
        let mut row = div()
            .id(id)
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.md)
            .px(theme.spacing.md)
            .py(theme.spacing.sm)
            .rounded(theme.radii.sm)
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover))
            .when(selected, |s| s.bg(c.selected))
            .child(column);
        if selected {
            row = row.child(components::badge(theme, "当前", BadgeTone::Accent));
        }
        row.on_click(cx.listener(move |this, _, _, cx| {
            on_select(this, cx);
            cx.notify();
        }))
        .into_any_element()
    }

    fn action_row(
        theme: &Theme,
        id: String,
        icon: Icon,
        label: String,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let c = theme.colors;
        let row = div()
            .id(id)
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .w_full()
            .px(theme.spacing.md)
            .py(theme.spacing.sm)
            .rounded(theme.radii.sm)
            .when(enabled, |el| el.cursor_pointer().hover(move |s| s.bg(c.hover)))
            .child(icons::icon(icon).text_color(if enabled { c.text_secondary } else { c.text_muted }))
            .child(
                div()
                    .text_size(theme.typography.sm)
                    .text_color(if enabled { c.text_primary } else { c.text_muted })
                    .child(label),
            );
        if enabled {
            row.on_click(cx.listener(move |this, _, _, cx| {
                on_click(this, cx);
                cx.notify();
            }))
            .into_any_element()
        } else {
            row.into_any_element()
        }
    }

    fn render_thinking_slider(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let levels = self.model.thinking_slider();
        let count = levels.len();
        let selected_index = levels.iter().position(|level| level.selected).unwrap_or(0);
        let drag_ratio = self.thinking_drag_ratio;
        let active_index =
            drag_ratio
                .map(|ratio| {
                    if count <= 1 {
                        0
                    } else {
                        ((ratio * (count - 1) as f32).round() as usize).min(count - 1)
                    }
                })
                .unwrap_or(selected_index);
        let active_value = levels.get(active_index).and_then(|level| level.value.clone());
        let is_off = is_off_effort(active_value.as_deref());
        let pct = if let Some(ratio) = drag_ratio {
            ratio.clamp(0.0, 1.0)
        } else if count <= 1 {
            0.0
        } else {
            (selected_index as f32 / (count - 1) as f32).clamp(0.0, 1.0)
        };
        let energy = if is_off { 0.0 } else { thinking_energy_for(pct) };
        let stars_enabled = !is_off && pct > 0.05;
        let reduce_motion = self.reduce_motion;
        let rate = thinking_speed_for(pct);
        let far_rate = thinking_far_rate_for(pct).max(0.08);
        let progress = clamp01((pct - 0.15) / 0.85);
        let glow = 0.45 + 0.55 * progress;
        let star_layer_opacity = 0.62 + 0.38 * energy;
        let probe = bounds_probe(self.thinking_track_bounds.clone());

        let mut fill_children: Vec<AnyElement> = Vec::new();

        if energy > 0.01 {
            let mut energy_layer = div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .rounded(theme.radii.pill)
                .overflow_hidden()
                .bg(linear_gradient(
                    90.0,
                    linear_color_stop(rgba(0x3B1178FF), 0.0),
                    linear_color_stop(rgba(0xC084FCFF), 1.0),
                ))
                .opacity(energy);
            if !reduce_motion {
                let sweep = div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(1.0))
                    .w(relative(1.0))
                    .flex()
                    .flex_row()
                    .child(div().flex_1().h_full().bg(linear_gradient(
                        90.0,
                        linear_color_stop(rgba(0xFFFFFF00), 0.0),
                        linear_color_stop(rgba(0xFFFFFF4D), 1.0),
                    )))
                    .child(div().flex_1().h_full().bg(linear_gradient(
                        90.0,
                        linear_color_stop(rgba(0xFFFFFF4D), 0.0),
                        linear_color_stop(rgba(0xFFFFFF00), 1.0),
                    )))
                    .with_animation(
                        SharedString::from("chat-thinking-sweep"),
                        Animation::new(Duration::from_millis(2400)).repeat().with_max_fps(60.0),
                        |el, progress| el.left(relative(1.0 - 2.0 * progress)),
                    )
                    .into_any_element();
                energy_layer = energy_layer.child(sweep);
            }
            fill_children.push(energy_layer.into_any_element());
        }

        if stars_enabled {
            let mut stars_layer = div().absolute().top_0().left_0().size_full().opacity(star_layer_opacity);
            for index in 0..8usize {
                let y = 8.0 + 83.0 * star_hash01(index, 113);
                let phase = star_phase_offset(index);
                let duration = star_duration_for(index) / far_rate;
                let dot = div()
                    .absolute()
                    .top(px(-1.0))
                    .left(px(-1.0))
                    .size(px(2.0))
                    .rounded(theme.radii.pill)
                    .bg(rgba(0xDED9FFFF));
                if reduce_motion {
                    stars_layer = stars_layer.child(
                        div()
                            .absolute()
                            .top(relative(y / 100.0))
                            .left(relative(1.0 - phase))
                            .w(px(0.0))
                            .h(px(0.0))
                            .child(dot),
                    );
                } else {
                    let star = div()
                        .absolute()
                        .top(relative(y / 100.0))
                        .left(relative(1.0))
                        .w(px(0.0))
                        .h(px(0.0))
                        .child(dot)
                        .with_animation(
                            SharedString::from(format!("chat-thinking-far-{index}")),
                            Animation::new(Duration::from_secs_f32(duration.max(0.2)))
                                .repeat()
                                .with_max_fps(30.0),
                            move |el, progress| {
                                let pe = (progress + phase) % 1.0;
                                el.left(relative(1.0 - pe)).opacity(star_envelope(pe))
                            },
                        );
                    stars_layer = stars_layer.child(star);
                }
            }
            for (index, &(y, phase)) in thinking_particles().iter().enumerate() {
                let visibility = clamp01((progress - index as f32 / 22.0) / 0.24);
                if visibility <= 0.0 {
                    continue;
                }
                let base_opacity = star_brightness_for(index) * glow * visibility;
                let phase_offset = (phase + star_hash01(index, 53) * 0.03) % 1.0;
                let duration = star_duration_for(index) / rate.max(0.08);
                let glint = index % 3 == 0;
                let mut inner = div().relative().w(px(0.0)).h(px(0.0)).child(
                    div()
                        .absolute()
                        .top(px(-1.5))
                        .left(px(-1.5))
                        .size(px(3.0))
                        .rounded(theme.radii.pill)
                        .bg(rgba(0xFFFFFFFF)),
                );
                if glint {
                    let glint_period = 1.7 + 1.4 * star_hash01(index, 47);
                    let glint_start = ((3.0 * star_hash01(index, 79)) % glint_period) / glint_period;
                    let glint_icon = div()
                        .absolute()
                        .top(px(-4.5))
                        .left(px(-4.5))
                        .child(icons::icon_sized(Icon::Sparkle, px(9.0)).text_color(rgba(0xFFFFFFFF)));
                    if reduce_motion {
                        inner = inner.child(glint_icon.opacity(0.0));
                    } else {
                        inner = inner.child(
                            glint_icon.opacity(0.0).with_animation(
                                SharedString::from(format!("chat-thinking-glint-{index}")),
                                Animation::new(Duration::from_secs_f32(glint_period.max(0.5)))
                                    .repeat()
                                    .with_max_fps(30.0),
                                move |el, progress| {
                                    let pg = (progress + glint_start) % 1.0;
                                    let opacity = if (0.68..=1.0).contains(&pg) {
                                        let t = (pg - 0.68) / 0.16;
                                        let peak = if t <= 1.0 { t } else { (1.0 - (t - 1.0)).max(0.0) };
                                        0.78 * peak
                                    } else {
                                        0.0
                                    };
                                    el.opacity(opacity)
                                },
                            ),
                        );
                    }
                }
                if reduce_motion {
                    stars_layer = stars_layer.child(
                        div()
                            .absolute()
                            .top(relative(y / 100.0))
                            .left(relative(1.0 - phase_offset))
                            .w(px(0.0))
                            .h(px(0.0))
                            .opacity(base_opacity * 0.85)
                            .child(inner),
                    );
                } else {
                    let star = div()
                        .absolute()
                        .top(relative(y / 100.0))
                        .left(relative(1.0))
                        .w(px(0.0))
                        .h(px(0.0))
                        .child(inner)
                        .with_animation(
                            SharedString::from(format!("chat-thinking-star-{index}")),
                            Animation::new(Duration::from_secs_f32(duration.max(0.2)))
                                .repeat()
                                .with_max_fps(30.0),
                            move |el, progress| {
                                let pe = (progress + phase_offset) % 1.0;
                                el.left(relative(1.0 - pe)).opacity(base_opacity * star_envelope(pe))
                            },
                        );
                    stars_layer = stars_layer.child(star);
                }
            }
            if energy > 0.01 && !reduce_motion {
                let lap = star_duration_for(0) / rate.max(0.08) * 3.0;
                let top = 30.0 + 40.0 * star_hash01(1, 45);
                let meteor = div()
                    .absolute()
                    .top(relative(top / 100.0))
                    .left(relative(1.0))
                    .w(px(0.0))
                    .h(px(0.0))
                    .opacity(0.0)
                    .child(
                        div()
                            .absolute()
                            .top(px(-2.0))
                            .left(px(-2.0))
                            .size(px(4.0))
                            .rounded(theme.radii.pill)
                            .bg(rgba(0xFFF8E9FF)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(-1.5))
                            .left(px(0.0))
                            .w(px(22.0))
                            .h(px(3.0))
                            .rounded(theme.radii.pill)
                            .bg(linear_gradient(
                                90.0,
                                linear_color_stop(rgba(0xFFF9ECFF), 0.0),
                                linear_color_stop(rgba(0xF5CAFF00), 1.0),
                            )),
                    )
                    .with_animation(
                        SharedString::from("chat-thinking-meteor"),
                        Animation::new(Duration::from_secs_f32(lap.max(0.6))).repeat().with_max_fps(60.0),
                        |el, progress| {
                            if progress < 0.13 {
                                let local = progress / 0.13;
                                let env = if local < 0.12 {
                                    local / 0.12
                                } else if local < 0.85 {
                                    1.0
                                } else {
                                    ((1.0 - local) / 0.15).clamp(0.0, 1.0)
                                };
                                el.left(relative(1.0 - local)).opacity(env)
                            } else {
                                el.opacity(0.0)
                            }
                        },
                    );
                stars_layer = stars_layer.child(meteor);
            }
            fill_children.push(stars_layer.into_any_element());
        }

        let fill_end = thinking_fill_end_color(pct);
        let fill = div()
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(relative(pct))
            .rounded(theme.radii.pill)
            .overflow_hidden()
            .bg(linear_gradient(
                90.0,
                linear_color_stop(rgba(0x4D93F8FF), 0.0),
                linear_color_stop(fill_end, 1.0),
            ))
            .children(fill_children);
        let visuals = div().absolute().left_0().top_0().bottom_0().right_0().child(fill);

        let knob_radius = THINKING_KNOB_SIZE / 2.0;
        let mut ticks = div().absolute().left(px(knob_radius)).right(px(knob_radius)).top_0().bottom_0();
        if count > 1 {
            for index in 0..count {
                let tick_pct = index as f32 / (count - 1) as f32;
                if tick_pct <= pct + 0.01 {
                    continue;
                }
                ticks = ticks.child(
                    div()
                        .absolute()
                        .left(relative(tick_pct))
                        .top_0()
                        .bottom_0()
                        .w(px(0.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(px(3.0)).rounded(theme.radii.pill).bg(rgba(0x8080805C))),
                );
            }
        }

        let knob_size = THINKING_KNOB_SIZE;
        let knob = div().w(px(knob_size)).h(px(knob_size)).rounded(px(11.0)).bg(rgba(0xFFFFFFFF)).shadow_md();
        let knob_layer = div()
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .right(px(knob_size))
            .flex()
            .items_center()
            .child(div().w(relative(pct)).h_full().flex_none())
            .child(knob);

        let track = div()
            .id("chat-thinking-track")
            .relative()
            .w_full()
            .h(px(28.0))
            .rounded(theme.radii.pill)
            .bg(rgba(0x20222CDB))
            .cursor_pointer()
            .child(probe)
            .child(visuals)
            .child(ticks)
            .child(knob_layer)
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(Self::on_thinking_track_down))
            .on_mouse_move(cx.listener(Self::on_thinking_track_move))
            // 滑条在浮层内渲染，松手事件必须由轨道自身接收并提交，不能依赖根视图冒泡。
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.finish_thinking_drag(cx);
                }),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.finish_thinking_drag(cx);
                }),
            );
        let track_wrap = div()
            .relative()
            .w_full()
            .when(energy > 0.01, |el| {
                el.child(
                    div()
                        .absolute()
                        .top(px(-3.0))
                        .bottom(px(-3.0))
                        .left(px(-3.0))
                        .right(px(-3.0))
                        .rounded(theme.radii.pill)
                        .bg(rgba(0xA855F7FF))
                        .opacity((energy * 0.55).min(0.55)),
                )
            })
            .child(track);
        let mut labels = div().flex().w_full();
        for (index, level) in levels.iter().enumerate() {
            let selected = index == active_index;
            let label_choice = level.value.clone();
            labels = labels.child(
                div()
                    .id(SharedString::from(format!("chat-thinking-label-{index}")))
                    .flex_1()
                    .flex()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.choose_thinking(label_choice.clone(), cx);
                    }))
                    .child(
                        div()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(theme.radii.sm)
                            .text_size(theme.typography.micro)
                            .font_weight(if selected { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                            .text_color(if selected { c.text_primary } else { c.text_muted })
                            .child(level.label.clone()),
                    ),
            );
        }
        div().flex().flex_col().gap(theme.spacing.xs).w_full().child(track_wrap).child(labels)
    }

    /// 模型选择菜单（问题4）：供应商行悬停/点击展开二级菜单；主面板展示当前供应商模型列表、
    /// 搜索框与思考强度滑条；二级菜单底部提供“管理模型”。
    fn render_model_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let sections = self.model.model_menu_sections();
        let provider_sections: Vec<&ModelMenuSection> =
            sections.iter().filter(|section| section.provider_id.is_some()).collect();
        let active_key = self
            .model
            .hovered_model_provider
            .clone()
            .or_else(|| {
                self.model.selected_model.as_deref().and_then(|selected| {
                    self.model
                        .options
                        .models
                        .iter()
                        .find(|model| model.id == selected)
                        .map(|model| model.provider_id.clone())
                })
            })
            .or_else(|| provider_sections.first().and_then(|section| section.provider_id.clone()));
        let active_section = active_key.as_deref().and_then(|key| {
            provider_sections.iter().find(|section| section.provider_id.as_deref() == Some(key)).copied()
        });
        let list_section = active_section.or_else(|| sections.first());
        let provider_title =
            active_section.map(|section| section.title.clone()).unwrap_or_else(|| "默认".to_owned());
        let flyout_open = self.model.model_menu_flyout_open;
        let hover_key = active_key.clone();
        let trigger = div()
            .id("chat-model-provider-trigger")
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .px(theme.spacing.sm)
            .py(theme.spacing.sm)
            .rounded(theme.radii.md)
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover))
            .child(icons::icon(Icon::Blocks).text_color(c.text_secondary))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(theme.typography.sm)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.text_primary)
                    .child(provider_title),
            )
            .child(components::badge(theme, "API", BadgeTone::Neutral))
            .child(
                icons::icon(if flyout_open { Icon::ChevronDown } else { Icon::ChevronRight })
                    .text_color(c.text_muted),
            )
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    let mut changed = false;
                    if let Some(key) = &hover_key
                        && this.model.hovered_model_provider.as_deref() != Some(key.as_str())
                    {
                        this.model.set_model_menu_provider(Some(key.clone()));
                        changed = true;
                    }
                    if !this.model.model_menu_flyout_open {
                        this.model.set_model_menu_flyout(true);
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                }
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                let open = !this.model.model_menu_flyout_open;
                this.model.set_model_menu_flyout(open);
                cx.notify();
            }));

        let query = self.model_search_input.read(cx).content().trim().to_lowercase();
        let search_box = div()
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .flex_1()
            .min_w(px(0.0))
            .px(theme.spacing.sm)
            .py(px(2.0))
            .rounded(theme.radii.sm)
            .border_1()
            .border_color(c.border)
            .bg(c.input_background)
            .child(icons::icon_sized(Icon::Search, px(13.0)).text_color(c.text_muted))
            .child(div().flex_1().min_w(px(0.0)).child(self.model_search_input.clone()));

        let mut model_rows: Vec<AnyElement> = Vec::new();
        if let Some(section) = list_section {
            for (index, item) in section.items.iter().enumerate() {
                if !query.is_empty() && !item.label.to_lowercase().contains(&query) {
                    continue;
                }
                let selected = item.selected;
                let choice = item.model_ref.clone();
                let has_ref = item.model_ref.is_some();
                let favorite = item.favorite;
                let favorite_ref = item.model_ref.clone().unwrap_or_default();
                let vision = item
                    .model_ref
                    .as_deref()
                    .and_then(|id| self.model.options.models.iter().find(|model| model.id == id))
                    .is_some_and(|model| model.input.contains(&InputModality::Image));
                let mut select = div()
                    .id(SharedString::from(format!("chat-model-item-{index}")))
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .flex_1()
                    .min_w(px(0.0))
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xs)
                    .rounded(theme.radii.sm)
                    .cursor_pointer()
                    .hover(move |s| s.bg(c.hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.choose_model(choice.clone(), cx);
                    }))
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .text_color(if selected { c.text_primary } else { c.text_secondary })
                            .child(item.label.clone()),
                    );
                if vision {
                    select = select.child(components::badge(theme, "视觉", BadgeTone::Neutral));
                }
                select = select.child(div().flex_1());
                if selected {
                    select = select.child(icons::icon_sized(Icon::Check, px(14.0)).text_color(c.accent));
                }
                let mut row = div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .w_full()
                    .rounded(theme.radii.sm)
                    .when(selected, |el| el.bg(c.selected))
                    .child(select);
                if has_ref {
                    row = row.child(
                        div()
                            .id(SharedString::from(format!("chat-model-item-fav-{index}")))
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(24.0))
                            .h(px(24.0))
                            .mr(theme.spacing.xs)
                            .rounded(theme.radii.sm)
                            .cursor_pointer()
                            .hover(move |s| s.bg(c.hover))
                            .child(
                                icons::icon_sized(if favorite { Icon::Pin } else { Icon::PinOff }, px(12.0))
                                    .text_color(if favorite { c.accent } else { c.text_muted }),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_favorite(favorite_ref.clone(), cx);
                            })),
                    );
                }
                model_rows.push(row.into_any_element());
            }
        }
        if model_rows.is_empty() {
            model_rows.push(
                div()
                    .px(theme.spacing.sm)
                    .py(theme.spacing.sm)
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child(if query.is_empty() { "暂无可用模型" } else { "没有匹配的模型" })
                    .into_any_element(),
            );
        }

        let thinking_levels = self.model.thinking_slider();
        let selected_index = thinking_levels.iter().position(|level| level.selected).unwrap_or(0);
        let thinking_index = self
            .thinking_drag_ratio
            .map(|ratio| {
                if thinking_levels.len() <= 1 {
                    0
                } else {
                    ((ratio * (thinking_levels.len() - 1) as f32).round() as usize)
                        .min(thinking_levels.len() - 1)
                }
            })
            .unwrap_or(selected_index);
        let thinking_pct = if thinking_levels.len() <= 1 {
            0.0
        } else {
            thinking_index as f32 / (thinking_levels.len() - 1) as f32
        };
        let thinking_value = thinking_levels.get(thinking_index).and_then(|level| level.value.clone());
        let effort_label = thinking_effort_en(thinking_value.as_deref());
        let effort_color = if is_off_effort(thinking_value.as_deref()) {
            c.text_muted
        } else {
            thinking_effort_color(thinking_pct)
        };
        let main_panel = div()
            .id("chat-composer-menu")
            .occlude()
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .w(px(340.0))
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .shadow_lg()
            .p(theme.spacing.sm)
            .child(trigger)
            .child(div().h(px(1.0)).w_full().bg(c.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xs)
                    .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child("模型"))
                    .child(search_box),
            )
            .child(
                div()
                    .id("chat-model-list")
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .w_full()
                    .max_h(px(220.0))
                    .overflow_y_scroll()
                    .children(model_rows),
            )
            .child(div().h(px(1.0)).w_full().bg(c.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .px(theme.spacing.sm)
                    .pt(theme.spacing.xs)
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .child("推理等级"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(effort_color)
                            .child(effort_label),
                    )
                    .child(icons::icon_sized(Icon::ChevronRight, px(14.0)).text_color(c.text_muted)),
            )
            .child(div().px(theme.spacing.sm).child(self.render_thinking_slider(theme, cx)));

        let mut flyout = div()
            .id("chat-model-provider-flyout")
            .occlude()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .w(px(220.0))
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .shadow_lg()
            .p(theme.spacing.sm);
        for section in &provider_sections {
            let Some(key) = section.provider_id.clone() else {
                continue;
            };
            let active = active_key.as_deref() == Some(key.as_str());
            let hover_key = key.clone();
            let click_key = key.clone();
            flyout = flyout.child(
                div()
                    .id(SharedString::from(format!("chat-model-provider-{key}")))
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xs)
                    .rounded(theme.radii.sm)
                    .cursor_pointer()
                    .hover(move |s| s.bg(c.hover))
                    .when(active, |el| el.bg(c.selected))
                    .child(icons::icon(Icon::Blocks).text_color(c.text_secondary))
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_primary)
                            .child(section.title.clone()),
                    )
                    .child(components::badge(theme, "API", BadgeTone::Neutral))
                    .when(active, |el| {
                        el.child(icons::icon_sized(Icon::Check, px(14.0)).text_color(c.accent))
                    })
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered
                            && this.model.hovered_model_provider.as_deref() != Some(hover_key.as_str())
                        {
                            this.model.set_model_menu_provider(Some(hover_key.clone()));
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model.set_model_menu_provider(Some(click_key.clone()));
                        cx.notify();
                    })),
            );
        }
        flyout = flyout.child(div().h(px(1.0)).w_full().bg(c.border)).child(
            div()
                .id("chat-model-manage")
                .flex()
                .items_center()
                .gap(theme.spacing.sm)
                .px(theme.spacing.sm)
                .py(theme.spacing.xs)
                .rounded(theme.radii.sm)
                .cursor_pointer()
                .hover(move |s| s.bg(c.hover))
                .child(icons::icon(Icon::Settings).text_color(c.text_secondary))
                .child(div().text_size(theme.typography.sm).text_color(c.text_primary).child("管理模型"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.model.close_menu();
                    cx.emit(ChatViewEvent::OpenModelSettings);
                    cx.notify();
                })),
        );

        div().flex().items_start().gap(px(8.0)).when(flyout_open, |el| el.child(flyout)).child(main_panel)
    }

    fn render_open_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.model.open_menu?;
        if menu == ComposerMenu::Model {
            return Some(
                motion::reveal(
                    format!("chat-composer-menu-{}", menu.label_zh()),
                    self.render_model_menu(theme, cx),
                    chat_reveal_spec(theme, self.reduce_motion, MotionSpeed::Fast, 0.0),
                )
                .into_any_element(),
            );
        }
        let c = theme.colors;
        let draft = self.input.read(cx).content().to_owned();
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut header_label = format!("{}：选择后立即应用", menu.label_zh());
        match menu {
            ComposerMenu::More => {
                header_label = "更多".to_owned();
                for action in [PlusMenuAction::AddFile, PlusMenuAction::AddImage] {
                    let icon = match action {
                        PlusMenuAction::AddFile => Icon::FilePlus,
                        PlusMenuAction::AddImage => Icon::Paperclip,
                        PlusMenuAction::Polish => Icon::Sparkles,
                        PlusMenuAction::ToggleFullscreen => Icon::SquarePen,
                        PlusMenuAction::OpenPromptPresets => Icon::Bot,
                    };
                    let label = action.label_zh(self.model.composer_fullscreen()).to_owned();
                    let enabled = self.model.plus_menu_enabled(action, &draft);
                    rows.push(Self::action_row(
                        theme,
                        format!("chat-menu-more-{:?}", action).to_lowercase(),
                        icon,
                        label,
                        enabled,
                        cx,
                        move |this, cx| this.handle_plus_action(action, cx),
                    ));
                }
                rows.push(div().h(px(1.0)).w_full().bg(c.border).into_any_element());
                for action in [PlusMenuAction::Polish, PlusMenuAction::OpenPromptPresets] {
                    let icon = match action {
                        PlusMenuAction::AddFile => Icon::FilePlus,
                        PlusMenuAction::AddImage => Icon::Paperclip,
                        PlusMenuAction::Polish => Icon::Sparkles,
                        PlusMenuAction::ToggleFullscreen => Icon::SquarePen,
                        PlusMenuAction::OpenPromptPresets => Icon::Bot,
                    };
                    let label = action.label_zh(self.model.composer_fullscreen()).to_owned();
                    let enabled = self.model.plus_menu_enabled(action, &draft);
                    rows.push(Self::action_row(
                        theme,
                        format!("chat-menu-more-{:?}", action).to_lowercase(),
                        icon,
                        label,
                        enabled,
                        cx,
                        move |this, cx| this.handle_plus_action(action, cx),
                    ));
                }
            }
            ComposerMenu::Model => {}
            ComposerMenu::Thinking => {
                header_label = "推理等级".to_owned();
                rows.push(
                    div()
                        .px(theme.spacing.md)
                        .py(theme.spacing.xs)
                        .child(self.render_thinking_slider(theme, cx))
                        .into_any_element(),
                );
            }
            ComposerMenu::Prompt => {
                let effective = self.model.effective_prompt_label();
                for (index, (value, label)) in self.model.prompt_options().into_iter().enumerate() {
                    let selected = self.model.selected_prompt_preset == value;
                    let description =
                        if value.is_none() { Some(format!("当前生效：{effective}")) } else { None };
                    let choice = value.clone();
                    rows.push(Self::menu_row(
                        theme,
                        format!("chat-menu-prompt-item-{index}"),
                        label,
                        description,
                        selected,
                        cx,
                        move |this, cx| this.choose_prompt(choice.clone(), cx),
                    ));
                }
            }
            ComposerMenu::Permission => {
                for (index, (preset, label)) in self.model.permission_options().into_iter().enumerate() {
                    let selected = self.model.selected_permission == preset;
                    rows.push(Self::menu_row(
                        theme,
                        format!("chat-menu-permission-item-{index}"),
                        label.to_owned(),
                        Some(preset.description_zh().to_owned()),
                        selected,
                        cx,
                        move |this, cx| this.choose_permission(preset, cx),
                    ));
                }
            }
        }
        let panel = div()
            .id("chat-composer-menu")
            .occlude()
            .flex()
            .flex_col()
            .gap(theme.spacing.xxs)
            .w(px(340.0))
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .shadow_lg()
            .p(theme.spacing.sm)
            .max_h(px(420.0))
            .overflow_y_scroll()
            .child(
                div()
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xs)
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child(header_label),
            )
            .children(rows);
        Some(
            motion::reveal(
                format!("chat-composer-menu-{}", menu.label_zh()),
                panel,
                chat_reveal_spec(theme, self.reduce_motion, MotionSpeed::Fast, 0.0),
            )
            .into_any_element(),
        )
    }

    fn toolbar_chip(
        theme: &Theme,
        id: impl Into<gpui::ElementId>,
        icon: Option<Icon>,
        label: Option<String>,
        active: bool,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let icon_only = label.is_none();
        let mut chip = div()
            .id(id)
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .h(theme.metrics.control)
            .when(icon_only, |el| el.w(theme.metrics.control).justify_center().px(px(0.0)))
            .when(!icon_only, |el| el.px(theme.spacing.md))
            .rounded(theme.radii.pill)
            .border_1()
            .border_color(if active { c.accent } else { rgba(0x00000000) })
            .bg(if active { c.surface_muted } else { rgba(0x00000000) })
            .text_color(c.text_secondary)
            .text_size(theme.typography.xs)
            .font(fonts::ui_font())
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover).border_color(if active { c.accent } else { c.border_strong }));
        if let Some(icon) = icon {
            chip = chip.child(icons::icon(icon).text_color(c.text_secondary));
        }
        if let Some(label) = label {
            chip = chip.child(div().text_size(theme.typography.xs).text_color(c.text_primary).child(label));
        }
        chip
    }

    fn render_context_ring_button(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let ring: ContextRingView = self.model.context_ring(theme);
        let open = self.model.context_panel_open;
        let ring_color = crate::context::ring_fill_color(ring.percent, ring.level, theme);
        // GPUI 的 Svg 是单色 alpha 掩模，按 text_color 整体着色：底环与进度弧分两层渲染。
        let mut ring_icon = div().relative().flex_none().size(px(20.0)).child(
            gpui::svg()
                .data(crate::context::ring_track_svg().as_bytes())
                .size(px(20.0))
                .text_color(c.text_muted),
        );
        if let Some(progress) = crate::context::ring_progress_svg(ring.percent) {
            ring_icon = ring_icon.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .child(gpui::svg().data(progress.as_bytes()).size(px(20.0)).text_color(ring_color)),
            );
        }
        let mut button = div()
            .id("chat-context-ring")
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .h(theme.metrics.control)
            .px(theme.spacing.sm)
            .rounded(theme.radii.pill)
            .border_1()
            .border_color(if open { c.accent } else { rgba(0x00000000) })
            .bg(if open { c.surface_muted } else { rgba(0x00000000) })
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover).border_color(if open { c.accent } else { c.border_strong }))
            .aria_label(ring.label.clone())
            .child(ring_icon);
        if let Some(percent) = ring.percent {
            button = button.child(
                div()
                    .text_size(theme.typography.xs)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ring_color)
                    .child(format!("{:.0}%", percent * 100.0)),
            );
        }
        button.on_click(cx.listener(|this, _, _, cx| {
            this.model.toggle_context_panel();
            cx.notify();
        }))
    }

    /// 上下文容量浮层（问题5）：锚定在上下文圆环上方，紧凑卡片展示占比、进度条、
    /// 分类占用与底部自动压缩开关。
    fn render_context_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let c = theme.colors;
        let usage = self.model.context_view();
        let percent = usage.resolved_percent();
        let percent_label = format_percent(percent);
        let summary = if usage.has_data() {
            format!(
                "{}/{} ({percent_label})",
                compact_tokens(usage.context_tokens),
                compact_tokens(usage.context_window)
            )
        } else {
            "用量未知".to_owned()
        };
        let mut card = div()
            .id("chat-context-panel")
            .occlude()
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .w(px(340.0))
            .max_h(px(430.0))
            .overflow_y_scroll()
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .shadow_lg()
            .p(theme.spacing.lg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.spacing.sm)
                    .child(
                        div()
                            .text_size(theme.typography.base)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("上下文容量"),
                    )
                    .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(summary)),
            );
        let ratio = percent.unwrap_or(0.0).clamp(0.0, 1.0);
        let bar_color =
            if usage.ring_level() == crate::context::RingLevel::Warning { c.danger } else { c.accent };
        let threshold = self.model.preferences.compaction_threshold.clamp(10, 95);
        let threshold_ratio = threshold as f32 / 100.0;
        card = card.child(
            div()
                .relative()
                .w_full()
                .h(px(14.0))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(3.0))
                        .h(px(8.0))
                        .rounded(theme.radii.pill)
                        .bg(c.surface_muted)
                        .overflow_hidden()
                        .child(div().h_full().w(relative(ratio)).rounded(theme.radii.pill).bg(bar_color)),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left(relative(threshold_ratio))
                        .w(px(2.0))
                        .h(px(14.0))
                        .rounded(theme.radii.pill)
                        .bg(rgba(0xFACC15FF)),
                ),
        );
        if !usage.has_data() {
            card = card.child(
                div()
                    .text_size(theme.typography.sm)
                    .text_color(c.text_secondary)
                    .child("暂无可用上下文数据。"),
            );
        } else {
            let mut tabs = div().flex().items_center().gap(px(2.0));
            for tab in ContextPanelTab::ALL {
                let active = self.model.context_panel_tab == tab;
                tabs = tabs.child(
                    div()
                        .id(SharedString::from(format!("chat-context-tab-{}", tab.label_zh())))
                        .px(theme.spacing.sm)
                        .py(px(2.0))
                        .rounded(theme.radii.sm)
                        .cursor_pointer()
                        .hover(move |s| s.bg(c.hover))
                        .when(active, |el| el.bg(c.selected))
                        .text_size(theme.typography.micro)
                        .text_color(if active { c.text_primary } else { c.text_muted })
                        .child(tab.label_zh())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.model.set_context_panel_tab(tab);
                            cx.notify();
                        })),
                );
            }
            let more_open = self.model.context_panel_more_open();
            let tabs_row = div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.sm)
                .w_full()
                .child(tabs)
                .child(
                    div()
                        .id("chat-context-more")
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .px(theme.spacing.xs)
                        .py(px(2.0))
                        .rounded(theme.radii.sm)
                        .cursor_pointer()
                        .hover(move |s| s.bg(c.hover))
                        .text_size(theme.typography.micro)
                        .text_color(c.text_muted)
                        .child(if more_open { "收起" } else { "更多" })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.model.toggle_context_panel_more();
                            cx.notify();
                        })),
                );
            card = card.child(tabs_row);
            let categories = usage.categories_for(self.model.context_panel_tab);
            let mut list = div().flex().flex_col().gap(px(2.0)).w_full();
            if categories.is_empty() {
                list = list.child(
                    div().text_size(theme.typography.xs).text_color(c.text_muted).child("暂无分类占用数据"),
                );
            }
            for (index, category) in categories.iter().enumerate() {
                let share = category_share(&usage, category);
                let dot_alpha = (1.0 - index as f32 * 0.12).max(0.35);
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .w_full()
                        .py(px(3.0))
                        .child(div().size(px(7.0)).rounded(theme.radii.pill).bg(c.accent).opacity(dot_alpha))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(theme.typography.sm)
                                .text_color(c.text_secondary)
                                .child(category.label.clone()),
                        )
                        .child(
                            div()
                                .text_size(theme.typography.sm)
                                .text_color(c.text_primary)
                                .child(format_share(share)),
                        ),
                );
            }
            card = card.child(list);
            if self.model.context_panel_more_open() {
                card = card.child(div().h(px(1.0)).w_full().bg(c.border));
                let mut metrics = div().flex().flex_wrap().gap(theme.spacing.md).w_full();
                for (label, value) in usage.metric_rows() {
                    metrics = metrics.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .min_w(px(92.0))
                            .child(
                                div().text_size(theme.typography.micro).text_color(c.text_muted).child(label),
                            )
                            .child(
                                div().text_size(theme.typography.xs).text_color(c.text_primary).child(value),
                            ),
                    );
                }
                card = card.child(metrics);
            }
        }
        card = card.child(div().h(px(1.0)).w_full().bg(c.border));
        let enabled = self.model.auto_compaction_enabled();
        card = card.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.md)
                .w_full()
                .child(
                    div()
                        .text_size(theme.typography.sm)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text_primary)
                        .child("自动压缩"),
                )
                .child(
                    div()
                        .id("chat-context-auto-compaction")
                        .cursor_pointer()
                        .rounded(theme.radii.pill)
                        .child(components::switch(theme, enabled))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let next = !this.model.auto_compaction_enabled();
                            this.model.set_auto_compaction(next);
                            cx.emit(ChatViewEvent::SetAutoCompaction { enabled: next });
                            cx.notify();
                        })),
                ),
        );
        motion::reveal(
            ("chat-context-panel", if self.model.context_panel_open { 1u64 } else { 0u64 }),
            card,
            chat_reveal_spec(theme, self.reduce_motion, MotionSpeed::Fast, 0.0),
        )
    }

    fn render_goal_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let goal = self.model.goal.as_ref()?;
        let c = theme.colors;
        let phase_tone = match goal.phase {
            crate::events::GoalPhaseUi::Active => BadgeTone::Accent,
            crate::events::GoalPhaseUi::Blocked => BadgeTone::Danger,
            _ => BadgeTone::Neutral,
        };
        let mut title_row = div()
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .w_full()
            .child(icons::icon(Icon::Target).text_color(c.text_secondary))
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child("目标"))
            .child(
                div()
                    .id("chat-goal-text")
                    .flex_1()
                    .min_w(px(0.0))
                    .line_clamp(2)
                    .text_size(theme.typography.sm)
                    .text_color(c.text_primary)
                    .cursor_pointer()
                    .child(goal.text.clone())
                    .on_click(cx.listener(|this, _, _, cx| this.open_goal_editor(cx))),
            )
            .child(components::badge(theme, goal.phase.label_zh(), phase_tone))
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(goal.rounds_label()));
        if let Some(action) = self.model.goal_toggle_action() {
            let label = action.label_zh();
            let action = action.clone();
            title_row = title_row.child(
                components::button(theme, "chat-goal-toggle", label, ButtonVariant::Secondary).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.emit_goal_action(action.clone(), cx);
                    }),
                ),
            );
        }
        title_row = title_row
            .child(
                components::button(theme, "chat-goal-edit", "编辑", ButtonVariant::Ghost)
                    .on_click(cx.listener(|this, _, _, cx| this.open_goal_editor(cx))),
            )
            .child(components::button(theme, "chat-goal-clear", "清空", ButtonVariant::Ghost).on_click(
                cx.listener(|this, _, _, cx| {
                    this.emit_goal_action(GoalActionUi::Clear, cx);
                }),
            ));
        let mut card = div()
            .id("chat-goal-bar")
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .w_full()
            .rounded(theme.radii.md)
            .border_1()
            .border_color(if matches!(goal.phase, crate::events::GoalPhaseUi::Blocked) {
                c.danger
            } else {
                c.border
            })
            .bg(c.surface)
            .px(theme.spacing.md)
            .py(theme.spacing.sm)
            .child(title_row);
        if let Some(error) = goal.error.as_deref().filter(|error| !error.trim().is_empty()) {
            card =
                card.child(div().text_size(theme.typography.xs).text_color(c.danger).child(error.to_owned()));
        }
        Some(div().px(theme.spacing.xl).pb(theme.spacing.sm).child(card).into_any_element())
    }

    fn render_goal_editor(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let is_edit = self.model.goal.is_some();
        div().px(theme.spacing.xl).pb(theme.spacing.sm).child(
            div()
                .id("chat-goal-editor")
                .flex()
                .flex_col()
                .gap(theme.spacing.sm)
                .rounded(theme.radii.lg)
                .border_1()
                .border_color(c.border)
                .bg(c.surface)
                .p(theme.spacing.lg)
                .child(
                    div()
                        .text_size(theme.typography.sm)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child(if is_edit { "编辑目标" } else { "新建目标" }),
                )
                .child(self.goal_input.clone())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .child(
                            components::button(
                                theme,
                                "chat-goal-editor-confirm",
                                if is_edit { "保存" } else { "创建目标" },
                                ButtonVariant::Primary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.submit_goal_editor(cx))),
                        )
                        .child(
                            components::button(
                                theme,
                                "chat-goal-editor-cancel",
                                "取消",
                                ButtonVariant::Secondary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.model.close_goal_editor();
                                cx.notify();
                            })),
                        )
                        .child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_muted)
                                .child("动作只发出事件，由宿主更新真实目标状态"),
                        ),
                ),
        )
    }

    fn render_attachment_chip(
        &self,
        theme: &Theme,
        index: usize,
        attachment: &ChatAttachment,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let name = truncate_display(&attachment.display_name(), 28);
        let label = format!("{} · {}", attachment.kind.label_zh(), name);
        div()
            .id(SharedString::from(format!("chat-attachment-{index}")))
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .h(px(26.0))
            .px(theme.spacing.sm)
            .rounded(theme.radii.pill)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .child(icons::icon(Icon::Paperclip).text_color(c.text_secondary))
            .child(div().text_size(theme.typography.xs).text_color(c.text_secondary).child(label))
            .child(
                div()
                    .id(SharedString::from(format!("chat-attachment-remove-{index}")))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .rounded(theme.radii.pill)
                    .hover(move |s| s.bg(c.hover))
                    .child(icons::icon(Icon::X).text_color(c.text_muted))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model.remove_attachment(index);
                        cx.notify();
                    })),
            )
    }

    fn render_polish_strip(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = theme.colors;
        match &self.model.polish {
            PolishState::InFlight { .. } => Some(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .w_full()
                    .child(icons::icon(Icon::Sparkles).text_color(c.text_secondary))
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child("正在润色输入…（等待宿主返回，可取消）"),
                    )
                    .child(
                        components::button(theme, "chat-polish-cancel", "取消润色", ButtonVariant::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.model.cancel_polish();
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            ),
            PolishState::Failed { message } => Some(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .w_full()
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme.typography.xs)
                            .text_color(c.danger)
                            .child(format!("润色失败：{message}（原草稿已保留）")),
                    )
                    .child(
                        components::button(theme, "chat-polish-fail-dismiss", "知道了", ButtonVariant::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.model.polish = PolishState::Idle;
                                this.model.clear_error();
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            ),
            PolishState::Idle if self.model.polish_undo.is_some() => Some(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .w_full()
                    .child(icons::icon(Icon::Sparkles).text_color(c.text_secondary))
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child("已应用润色结果"),
                    )
                    .child(
                        components::button(theme, "chat-polish-undo", "撤销润色", ButtonVariant::Ghost)
                            .on_click(cx.listener(|this, _, window, cx| this.undo_polish(window, cx))),
                    )
                    .into_any_element(),
            ),
            _ => None,
        }
    }

    fn render_composer_menu(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.composer_menu.has_visible_items() {
            return None;
        }
        let c = theme.colors;
        let bounds = self
            .composer_card_bounds
            .borrow()
            .to_owned()
            .or_else(|| self.composer_shell_bounds.borrow().to_owned())
            .unwrap_or(Bounds { origin: gpui_point(px(0.0), px(0.0)), size: window.viewport_size() });
        let x = bounds.origin.x;
        let y = bounds.origin.y - px(4.0);
        let available = (f32::from(y) - 48.0).max(120.0);
        let max_height = available.clamp(140.0, 400.0);
        let width = bounds.size.width;
        let mut panel = div()
            .id("chat-composer-menu")
            .flex()
            .flex_col()
            .w(width)
            .max_h(px(max_height))
            .overflow_y_scroll()
            .track_scroll(&self.composer_menu_scroll)
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .py(theme.spacing.xs)
            .occlude();
        if self.composer_help_open {
            panel = panel.child(
                div()
                    .flex_none()
                    .px(theme.spacing.md)
                    .py(theme.spacing.xs)
                    .text_size(theme.typography.micro)
                    .text_color(c.text_muted)
                    .child("可用指令、技能与模板"),
            );
        }
        for (group_index, group) in self.composer_menu.groups.iter().enumerate() {
            if group.items.is_empty() {
                continue;
            }
            let pending = group.status == crate::composer::MenuGroupStatus::Pending;
            panel = panel.child(
                div()
                    .id(SharedString::from(format!("chat-composer-menu-group-{group_index}")))
                    .flex_none()
                    .flex()
                    .items_center()
                    .h(px(24.0))
                    .px(theme.spacing.md)
                    .text_size(theme.typography.micro)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.text_muted)
                    .when(pending, |row| row.opacity(0.55))
                    .child(group.kind.title()),
            );
            for (item_index, item) in group.items.iter().enumerate() {
                let highlighted = self.composer_menu.highlight
                    == Some(MenuPosition { group: group_index, item: item_index });
                let active = highlighted && !pending;
                let is_directory = item.is_directory();
                let icon = match group.kind {
                    MenuGroupKind::Files => {
                        if is_directory {
                            Icon::Folder
                        } else {
                            Icon::FileText
                        }
                    }
                    MenuGroupKind::Commands => Icon::Terminal,
                    MenuGroupKind::Skills => Icon::Sparkles,
                    MenuGroupKind::Templates => Icon::FileText,
                };
                let mut row = div()
                    .id(SharedString::from(format!("chat-composer-menu-row-{group_index}-{item_index}")))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .min_h(px(34.0))
                    .px(theme.spacing.md)
                    .py(theme.spacing.xs)
                    .rounded(theme.radii.sm)
                    .when(active, |row| row.bg(c.selected))
                    .when(!active && !pending, |row| row.hover(move |style| style.bg(c.hover)))
                    .when(pending, |row| row.opacity(0.45))
                    .child(icons::icon(icon).flex_none().text_color(c.text_secondary))
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_primary)
                            .child(item.label.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_muted)
                            .child(item.description.clone()),
                    );
                if active && is_directory {
                    row = row.child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .px(px(4.0))
                                    .py(px(1.0))
                                    .rounded(theme.radii.xs)
                                    .border_1()
                                    .border_color(c.border)
                                    .text_size(theme.typography.micro)
                                    .text_color(c.text_secondary)
                                    .child("Tab"),
                            )
                            .child(icons::icon(Icon::ChevronRight).text_color(c.text_muted)),
                    );
                }
                if !pending {
                    row = row
                        .cursor_pointer()
                        .on_mouse_move(cx.listener(move |this, _, _, cx| {
                            if this.composer_menu.hover(group_index, item_index) {
                                this.scroll_menu_to_highlight();
                                cx.notify();
                            }
                        }))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.on_menu_item_mouse_down(group_index, item_index, cx)
                            }),
                        );
                }
                panel = panel.child(row);
            }
        }
        Some(anchored().anchor(Anchor::BottomLeft).position(gpui_point(x, y)).child(panel).into_any_element())
    }
    fn render_composer(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<gpui::Div> {
        let c = theme.colors;
        let mode = self.model.composer_mode();
        let fullscreen = self.model.composer_fullscreen();
        let action_button = match mode {
            ComposerMode::AnswerInput => components::button_with_icon(
                theme,
                "chat-submit-answer",
                "提交回答",
                Icon::ArrowUp,
                ButtonVariant::Primary,
            )
            .on_click(cx.listener(|this, _, _, cx| this.submit_from_input(cx))),
            _ if self.model.show_stop() => {
                components::button_with_icon(theme, "chat-stop", "停止", Icon::X, ButtonVariant::Danger)
                    .on_click(cx.listener(|this, _, _, cx| this.stop_turn(cx)))
            }
            _ => components::button_with_icon(theme, "chat-send", "发送", Icon::Send, ButtonVariant::Primary)
                .on_click(cx.listener(|this, _, _, cx| this.submit_from_input(cx))),
        };
        let mut input_row = div()
            .flex()
            .items_start()
            .gap(theme.spacing.sm)
            .w_full()
            .child(div().flex_1().min_w(px(0.0)).child(self.input.clone()))
            .child(action_button);
        let fixed_height = self.composer_height.is_some();
        if fullscreen || fixed_height {
            input_row = input_row.flex_1().min_h(px(0.0));
        }
        let attachments_row =
            if self.model.attachments.is_empty() {
                None
            } else {
                Some(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(theme.spacing.xs)
                        .w_full()
                        .children(self.model.attachments.iter().enumerate().map(|(index, attachment)| {
                            self.render_attachment_chip(theme, index, attachment, cx)
                        }))
                        .into_any_element(),
                )
            };
        let polish_strip = self.render_polish_strip(theme, cx);
        let plus_active = self.model.open_menu == Some(ComposerMenu::More);
        let permission_active = self.model.open_menu == Some(ComposerMenu::Permission);
        let model_active = self.model.open_menu == Some(ComposerMenu::Model);
        let toolbar = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(theme.spacing.sm)
            .w_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(
                        div().relative().child(bounds_probe(self.plus_bounds.clone())).child(
                            Self::toolbar_chip(
                                theme,
                                "chat-plus-button",
                                Some(Icon::Plus),
                                None,
                                plus_active,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.model.open_plus_menu();
                                cx.notify();
                            })),
                        ),
                    )
                    .child(
                        div().relative().child(bounds_probe(self.permission_bounds.clone())).child(
                            Self::toolbar_chip(
                                theme,
                                "chat-menu-permission",
                                Some(Icon::Shield),
                                None,
                                permission_active,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.model.toggle_menu(ComposerMenu::Permission);
                                cx.notify();
                            })),
                        ),
                    )
                    .child(
                        div()
                            .relative()
                            .child(bounds_probe(self.chip_bounds.clone()))
                            .child(self.computer_use_chip.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(
                        div()
                            .relative()
                            .child(bounds_probe(self.context_ring_bounds.clone()))
                            .child(self.render_context_ring_button(theme, cx)),
                    )
                    .child(
                        div().relative().child(bounds_probe(self.model_bounds.clone())).child(
                            Self::toolbar_chip(
                                theme,
                                "chat-menu-model",
                                None,
                                Some(self.model.model_button_label()),
                                model_active,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.model.toggle_menu(ComposerMenu::Model);
                                cx.notify();
                            })),
                        ),
                    ),
            );
        let mut card = div()
            .id("chat-composer")
            .relative()
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .w_full()
            .rounded(theme.radii.composer)
            .border_1()
            .border_color(c.border)
            .bg(c.input_background)
            .px(theme.spacing.lg)
            .py(theme.spacing.md)
            .when(fullscreen, |el| el.flex_1().min_h(px(0.0)))
            .when_some(self.composer_height, |el, height| el.h(px(height)));
        card = card.child(bounds_probe(self.composer_card_bounds.clone()));
        if let Some(row) = attachments_row {
            card = card.child(row);
        }
        if let Some(strip) = polish_strip {
            card = card.child(strip);
        }
        card = card.child(input_row).child(toolbar);
        let bounds_sink = self.composer_shell_bounds.clone();
        let measure = canvas(
            move |bounds, _window, _cx| {
                *bounds_sink.borrow_mut() = Some(bounds);
                bounds
            },
            |_bounds, _prepaint, _window, _cx| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let mut shell = div()
            .id("chat-composer-shell")
            .relative()
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .w_full()
            .px(theme.spacing.xl)
            .pb(theme.spacing.lg)
            .pt(theme.spacing.sm)
            .when(fullscreen, |el| el.flex_1().min_h(px(0.0)))
            .child(measure)
            .child(card);
        if !fullscreen {
            shell = shell.child(
                div()
                    .id("chat-composer-resize-handle")
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(8.0))
                    .cursor(CursorStyle::ResizeRow)
                    .hover(move |style| style.bg(c.border))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(Self::on_composer_resize_down)),
            );
        }
        shell
    }

    /// composer 上方的 Hook 运行状态区与历史（有输出才进历史）。
    fn render_hooks_area(&self, theme: &Theme) -> Option<AnyElement> {
        let now = Instant::now();
        let rows = self.hooks_ui.running_rows(now);
        let history = self.hooks_ui.history();
        if rows.is_empty() && history.is_empty() {
            return None;
        }
        let c = theme.colors;
        let mut area = div()
            .id("chat-hooks-area")
            .debug_selector(|| "chat-hooks-area".to_string())
            .flex()
            .flex_col()
            .gap(px(2.0))
            .flex_none()
            .w_full()
            .px(theme.spacing.xl)
            .pb(theme.spacing.xs);
        for row in rows {
            area = area.child(
                div()
                    .id(format!("chat-hook-running-{}", row.event))
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .min_w(px(0.0))
                    .child(icons::icon(Icon::Shield).flex_none().text_color(c.text_muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .truncate()
                            .child(row.display()),
                    ),
            );
        }
        if !history.is_empty() {
            let mut list = div()
                .id("chat-hooks-history")
                .debug_selector(|| "chat-hooks-history".to_string())
                .flex()
                .flex_col()
                .gap(px(2.0))
                .w_full()
                .max_h(px(96.0))
                .overflow_y_scroll();
            for (index, item) in history.iter().enumerate() {
                list = list.child(
                    div()
                        .id(format!("chat-hook-history-{index}"))
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child(item.display()),
                );
            }
            area = area.child(list);
        }
        Some(area.into_any_element())
    }
}

impl ChatView {
    fn on_composer_resize_down(
        &mut self,
        event: &gpui::MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start_y = f32::from(event.position.y);
        let start_height = self.composer_height.unwrap_or(128.0);
        self.composer_resize = Some((start_y, start_height));
        cx.notify();
    }

    fn on_composer_resize_move(
        &mut self,
        event: &gpui::MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button == Some(gpui::MouseButton::Left) && self.input.read(cx).is_dragging() {
            self.input.update(cx, |input, cx| input.drag_to_point(event.position, window, cx));
        }
        if event.pressed_button == Some(gpui::MouseButton::Left) && self.thinking_drag_ratio.is_some() {
            self.update_thinking_drag(event.position, cx);
        }
        let Some((start_y, start_height)) = self.composer_resize else {
            return;
        };
        let delta = f32::from(event.position.y) - start_y;
        let next = (start_height - delta).clamp(112.0, 520.0);
        if self.composer_height.is_none_or(|height| (height - next).abs() > 0.1) {
            self.composer_height = Some(next);
            cx.notify();
        }
    }

    fn on_composer_resize_up(
        &mut self,
        _event: &gpui::MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.input.read(cx).is_dragging() {
            self.input.update(cx, |input, cx| input.end_drag(window, cx));
        }
        self.finish_thinking_drag(cx);
        if self.composer_resize.take().is_some() {
            cx.notify();
        }
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_mode(self.theme);
        let c = theme.colors;
        self.sync_input_config(cx);
        if let Some((range, text)) = self.pending_composer_edit.take() {
            self.input.update(cx, |input, cx| input.replace_range(range, &text, window, cx));
        }
        if self.clear_input_on_render {
            self.clear_input_on_render = false;
            self.input.update(cx, |input, cx| input.clear(window, cx));
        }
        let placeholder = self.model.composer_placeholder();
        if self.last_placeholder != placeholder {
            self.last_placeholder = placeholder.clone();
            self.input.update(cx, |input, cx| input.set_placeholder(placeholder, cx));
        }
        let goal_editor_open = self.model.goal_editor_open;
        if goal_editor_open && !self.goal_editor_synced {
            self.goal_editor_synced = true;
            let text = self.model.goal_editor_text.clone();
            self.goal_input.update(cx, |input, cx| {
                input.set_content(text, window, cx);
                input.focus(window, cx);
            });
        } else if !goal_editor_open {
            self.goal_editor_synced = false;
        }
        let pending_now = self.model.pending_count() > 0;
        if self.had_pending && !pending_now {
            self.input.update(cx, |input, cx| input.focus(window, cx));
        }
        self.had_pending = pending_now;
        if self.follow_tail
            && (self.model.last_event_seq != self.last_scrolled_seq
                || self.model.stream_revision != self.last_scrolled_stream)
        {
            self.last_scrolled_seq = self.model.last_event_seq;
            self.last_scrolled_stream = self.model.stream_revision;
            self.scroll_handle.scroll_to_bottom();
        }
        let fullscreen = self.model.composer_fullscreen();
        let error_banner = self.model.error_banner.clone();
        let notice_banner = self.model.notice_banner.clone();
        let drop_entity = cx.entity();
        let mut root = div()
            .id("just-chat-view")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(c.background)
            .text_color(c.text_primary)
            .font(fonts::ui_font())
            .on_drop(move |paths: &ExternalPaths, _window, cx| {
                let paths: Vec<std::path::PathBuf> = paths.paths().to_vec();
                drop_entity.update(cx, |view, cx| view.insert_dropped_paths(&paths, cx));
            })
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                if this.input.read(cx).is_composing() {
                    return;
                }
                if event.keystroke.key.eq_ignore_ascii_case("escape") {
                    this.dismiss_all_popovers(cx);
                }
            }));
        if !fullscreen {
            root = root.child(self.render_transcript(&theme, cx));
        }
        if let Some(panel) = self.render_pending_panel(&theme, cx) {
            root = root.child(panel);
        }
        if self.model.open_menu.is_some() || self.model.context_panel_open {
            // 透明遮罩盖住页头/对话区：点击任一空白处即关闭弹层；输入区与其上弹出的面板绘制在遮罩之上。
            root = root.child(
                div()
                    .id("chat-popover-scrim")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .occlude()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.dismiss_all_popovers(cx)),
                    ),
            );
        }
        // 附加区（错误条 / 上下文面板 / 目标条 / 目标编辑框）：统一限制最大高度并允许内部滚动，
        // 保证 960×600 最小窗口下 transcript 与 composer 始终留在窗口内、不溢出。
        let mut strip: Vec<AnyElement> = Vec::new();
        if let Some(message) = error_banner {
            let banner = div()
                .px(theme.spacing.xl)
                .pb(theme.spacing.sm)
                .child(self.render_error_banner(&theme, message, cx));
            strip.push(motion::reveal(
                ("chat-error-banner", 0u64),
                banner,
                chat_reveal_spec(&theme, self.reduce_motion, MotionSpeed::Fast, 0.0),
            ));
        }
        if let Some(message) = notice_banner {
            let banner = div().px(theme.spacing.xl).pb(theme.spacing.sm).child(
                div()
                    .id("chat-notice-banner")
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .px(theme.spacing.md)
                    .py(theme.spacing.sm)
                    .child(icons::icon(Icon::Info).text_color(c.accent))
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_secondary)
                            .child(message),
                    )
                    .child(
                        components::icon_button(&theme, "chat-notice-dismiss", Icon::X)
                            .aria_label("关闭提示")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.model.clear_notice();
                                cx.notify();
                            })),
                    ),
            );
            strip.push(banner.into_any_element());
        }
        if let Some(bar) = self.render_goal_bar(&theme, cx) {
            strip.push(bar);
        }
        if goal_editor_open {
            strip.push(self.render_goal_editor(&theme, cx).into_any_element());
        }
        if !strip.is_empty() {
            root = root.child(
                div()
                    .id("chat-aux-strip")
                    .flex()
                    .flex_col()
                    .flex_none()
                    .w_full()
                    .max_h(px(300.0))
                    .overflow_y_scroll()
                    .children(strip),
            );
        }
        if let Some(hooks_area) = self.render_hooks_area(&theme) {
            root = root.child(hooks_area);
        }
        root = root.child(self.render_composer(&theme, cx));
        if let Some(menu) = self.render_composer_menu(&theme, window, cx) {
            root = root.child(menu);
        }
        if let Some(panel) = self.render_open_menu(&theme, cx) {
            let bounds = self
                .composer_shell_bounds
                .borrow()
                .unwrap_or(Bounds { origin: gpui_point(px(0.0), px(0.0)), size: window.viewport_size() });
            let menu = self.model.open_menu.unwrap_or(ComposerMenu::Model);
            let fallback_left = (bounds.origin.x + px(40.0), bounds.origin.y - px(6.0));
            let fallback_right = (bounds.origin.x + bounds.size.width - px(24.0), bounds.origin.y - px(6.0));
            let (anchor, x, y) = match menu {
                ComposerMenu::More => self
                    .plus_bounds
                    .borrow()
                    .map(|b| (Anchor::BottomLeft, b.origin.x, b.origin.y - px(6.0)))
                    .unwrap_or((Anchor::BottomLeft, fallback_left.0, fallback_left.1)),
                ComposerMenu::Permission => self
                    .permission_bounds
                    .borrow()
                    .map(|b| (Anchor::BottomLeft, b.origin.x, b.origin.y - px(6.0)))
                    .unwrap_or((Anchor::BottomLeft, fallback_left.0, fallback_left.1)),
                ComposerMenu::Model | ComposerMenu::Thinking | ComposerMenu::Prompt => self
                    .model_bounds
                    .borrow()
                    .map(|b| (Anchor::BottomRight, b.origin.x + b.size.width, b.origin.y - px(6.0)))
                    .unwrap_or((Anchor::BottomRight, fallback_right.0, fallback_right.1)),
            };
            root = root.child(anchored().anchor(anchor).position(gpui_point(x, y)).child(panel));
        }
        if self.model.context_panel_open {
            let bounds = self
                .context_ring_bounds
                .borrow()
                .to_owned()
                .or_else(|| self.composer_shell_bounds.borrow().to_owned());
            let (x, y) = bounds.map(|b| (b.origin.x + b.size.width, b.origin.y - px(6.0))).unwrap_or((
                window.viewport_size().width - px(380.0),
                window.viewport_size().height - px(160.0),
            ));
            root = root.child(
                anchored()
                    .anchor(Anchor::BottomRight)
                    .position(gpui_point(x, y))
                    .child(self.render_context_panel(&theme, cx)),
            );
        }
        root.on_mouse_down(gpui::MouseButton::Left, cx.listener(Self::on_root_mouse_down))
            .on_mouse_move(cx.listener(Self::on_composer_resize_move))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(Self::on_composer_resize_up))
    }
}

/// 测量自身边界并写入 sink 的透明探针（绝对定位覆盖父容器，不参与布局）。
fn bounds_probe(sink: Rc<RefCell<Option<Bounds<Pixels>>>>) -> impl IntoElement {
    canvas(
        move |bounds, _window, _cx| {
            *sink.borrow_mut() = Some(bounds);
            bounds
        },
        |_bounds, _prepaint, _window, _cx| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn pointer_in_bounds(bounds: Option<Bounds<Pixels>>, position: gpui::Point<Pixels>) -> bool {
    let Some(bounds) = bounds else {
        return false;
    };
    position.x >= bounds.origin.x
        && position.x <= bounds.origin.x + bounds.size.width
        && position.y >= bounds.origin.y
        && position.y <= bounds.origin.y + bounds.size.height
}

fn format_local_clock(at_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(at_ms)
        .map(|utc| utc.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_else(|| "--:--".to_owned())
}

fn compact_tokens(value: Option<u64>) -> String {
    match value {
        Some(value) if value >= 10_000 => {
            let wan = value as f64 / 10_000.0;
            if (wan - wan.round()).abs() < 0.05 { format!("{wan:.0}万") } else { format!("{wan:.1}万") }
        }
        Some(value) => value.to_string(),
        None => "未知".to_owned(),
    }
}

const THINKING_KNOB_SIZE: f32 = 34.0;

fn snap_thinking_drag_ratio(ratio: f32, count: usize) -> f32 {
    let ratio = ratio.clamp(0.0, 1.0);
    if count <= 1 {
        return 0.0;
    }
    let step = 1.0 / (count - 1) as f32;
    let nearest_ratio = (ratio * (count - 1) as f32).round() / (count - 1) as f32;
    if (ratio - nearest_ratio).abs() <= step * 0.28 { nearest_ratio } else { ratio }
}

fn clamp01(value: f32) -> f32 {
    if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 }
}

fn star_hash01(index: usize, salt: u64) -> f32 {
    let value = ((index as u64 + 1) * salt * 2_654_435_761u64) % 4_294_967_296u64;
    (((value >> 8) % 1000) as f32) / 1000.0
}

fn thinking_particles() -> &'static [(f32, f32)] {
    static PARTICLES: OnceLock<Vec<(f32, f32)>> = OnceLock::new();
    PARTICLES.get_or_init(|| {
        const COUNT: usize = 22;
        const GOLDEN_RATIO: f64 = 0.6180339887498949;
        let mut out: Vec<(f32, f32)> =
            (0..COUNT).map(|index| (0.0, (((index as f64 + 1.0) * GOLDEN_RATIO) % 1.0) as f32)).collect();
        let mut by_phase: Vec<usize> = (0..COUNT).collect();
        by_phase.sort_by(|&a, &b| {
            out[a].1.partial_cmp(&out[b].1).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b))
        });
        let mut slots: Option<Vec<usize>> = None;
        for salt in 71u64..4000 {
            let mut cand: Vec<usize> = (0..COUNT).collect();
            cand.sort_by(|&a, &b| {
                let ha = star_hash01(a, salt);
                let hb = star_hash01(b, salt);
                ha.partial_cmp(&hb).unwrap_or(std::cmp::Ordering::Equal).then(a.cmp(&b))
            });
            let mut ok = true;
            for k in 1..COUNT {
                if cand[k].abs_diff(cand[k - 1]) < 3 {
                    ok = false;
                    break;
                }
            }
            if ok {
                slots = Some(cand);
                break;
            }
        }
        let slots = slots.unwrap_or_else(|| (0..COUNT).map(|index| (index * 5) % COUNT).collect());
        for rank in 0..COUNT {
            let index = by_phase[rank];
            out[index].0 = 8.0 + (slots[rank] as f32 / (COUNT - 1) as f32) * 84.0;
        }
        out
    })
}

fn star_brightness_for(index: usize) -> f32 {
    0.5 + 0.5 * star_hash01(index, 61)
}

fn star_duration_for(index: usize) -> f32 {
    2.0 * (1.0 - 0.08 + 2.0 * 0.08 * star_hash01(index, 29))
}

fn star_phase_offset(index: usize) -> f32 {
    let phase = thinking_particles().get(index).map(|particle| particle.1).unwrap_or(0.0);
    (phase + star_hash01(index, 53) * 0.03) % 1.0
}

fn mix_rgb(from: (u8, u8, u8), to: (u8, u8, u8), t: f32) -> Rgba {
    let k = clamp01(t);
    let mix =
        |a: u8, b: u8| -> u32 { (a as f32 + (b as f32 - a as f32) * k).round().clamp(0.0, 255.0) as u32 };
    rgba((mix(from.0, to.0) << 24) | (mix(from.1, to.1) << 16) | (mix(from.2, to.2) << 8) | 0xFF)
}

fn thinking_fill_end_color(pct: f32) -> Rgba {
    const START: (u8, u8, u8) = (77, 147, 248);
    const MID: (u8, u8, u8) = (147, 51, 234);
    const END: (u8, u8, u8) = (76, 29, 149);
    let t = clamp01(pct);
    if t <= 1.0 / 3.0 {
        mix_rgb(START, START, 0.0)
    } else if t <= 2.0 / 3.0 {
        mix_rgb(START, MID, (t - 1.0 / 3.0) / (1.0 / 3.0))
    } else {
        mix_rgb(MID, END, (t - 2.0 / 3.0) / (1.0 / 3.0))
    }
}

fn thinking_energy_for(pct: f32) -> f32 {
    clamp01((clamp01(pct) - 1.0 / 3.0) / (2.0 / 3.0))
}

fn thinking_speed_for(pct: f32) -> f32 {
    (3.0 * clamp01(pct) - 1.0).clamp(0.55, 2.0)
}

fn thinking_far_rate_for(pct: f32) -> f32 {
    let rate = thinking_speed_for(pct);
    let t_far = clamp01((clamp01(pct) - 2.0 / 3.0) / (1.0 / 3.0));
    let smooth = t_far * t_far * (3.0 - 2.0 * t_far);
    rate * (0.32 + 0.28 * smooth)
}

fn star_envelope(progress: f32) -> f32 {
    let p = clamp01(progress);
    if p < 0.06 {
        p / 0.06
    } else if p > 0.94 {
        (1.0 - p) / 0.06
    } else {
        1.0
    }
}

fn is_off_effort(value: Option<&str>) -> bool {
    matches!(value.map(|v| v.trim().to_ascii_lowercase()).as_deref(), Some("off" | "none" | "disabled"))
}

fn thinking_effort_en(value: Option<&str>) -> &'static str {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("off") => "Off",
        Some("minimal") => "Minimal",
        Some("low") => "Low",
        Some("medium") => "Medium",
        Some("high") => "High",
        Some("xhigh") => "XHigh",
        Some("max") => "Max",
        _ => "Default",
    }
}

fn thinking_effort_color(pct: f32) -> Rgba {
    if pct < 0.34 {
        rgba(0x4F46E5FF)
    } else if pct < 0.67 {
        rgba(0x7C3AEDFF)
    } else {
        rgba(0xA855F7FF)
    }
}

fn category_share(usage: &ContextUsageView, category: &crate::context::ContextCategoryView) -> Option<f32> {
    if let (Some(tokens), Some(total)) = (category.tokens, usage.context_tokens)
        && total > 0
    {
        return Some((tokens as f32 / total as f32).clamp(0.0, 1.0));
    }
    usage.category_percent(category)
}

fn format_share(share: Option<f32>) -> String {
    match share {
        Some(value) if value <= 0.0005 => "0%".to_owned(),
        Some(value) => format!("{:.1}%", value * 100.0),
        None => "未知".to_owned(),
    }
}

fn footer_action(theme: &Theme, id: SharedString, icon: Icon, label: &str) -> Stateful<Div> {
    let c = theme.colors;
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(theme.spacing.xs)
        .h(px(26.0))
        .px(theme.spacing.sm)
        .rounded(theme.radii.sm)
        .cursor_pointer()
        .hover(move |s| s.bg(c.hover))
        .child(icons::icon_sized(icon, px(13.0)).text_color(c.text_muted))
        .child(div().text_size(theme.typography.xs).text_color(c.text_secondary).child(label.to_owned()))
}

fn tool_icon(name: &str) -> Icon {
    let lower = name.trim().to_ascii_lowercase();
    let bare = lower.rsplit(['.', ':', '/']).next().unwrap_or(lower.as_str());
    match bare {
        "read" | "read_file" | "write" | "write_file" | "edit" | "edit_file" | "patch" | "apply_patch" => {
            Icon::FileText
        }
        "bash" | "shell" | "powershell" | "pwsh" | "exec" | "execute" | "run_command" => {
            Icon::SlidersHorizontal
        }
        "grep" | "search" | "find" | "glob" | "ls" => Icon::Search,
        "web_fetch" | "fetch" | "web_search" | "http" => Icon::CircleHelp,
        _ => Icon::Plug,
    }
}

/// 拖入的文件类型是否为当前附件管线支持的图片。
fn is_image_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"].iter().any(|ext| lower.ends_with(ext))
}

fn truncate_display(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Policy used by all chat reveals: short fade with a small rise for expanded cards,
/// disabled entirely when the local reduce-motion preference is on.
fn chat_reveal_spec(
    theme: &Theme,
    reduce_motion: bool,
    speed: MotionSpeed,
    offset_y: f32,
) -> Option<RevealSpec> {
    RevealSpec::rise(theme, speed, reduce_motion, offset_y)
}

#[cfg(test)]
mod motion_tests {
    use super::*;

    #[test]
    fn chat_reveal_specs_are_short_with_initial_and_final_states_and_respect_reduce_motion() {
        let theme = Theme::dark();
        let details = chat_reveal_spec(&theme, false, MotionSpeed::Normal, 4.0).expect("motion enabled");
        assert_eq!(details.duration_ms, 180);
        assert_eq!(details.opacity_at(0.0), 0.0);
        assert_eq!(details.offset_y_at(0.0), 4.0);
        assert!(details.opacity_at(0.5) > 0.5 && details.opacity_at(0.5) < 1.0);
        assert_eq!(details.opacity_at(1.0), 1.0);
        assert_eq!(details.offset_y_at(1.0), 0.0);
        let menu = chat_reveal_spec(&theme, false, MotionSpeed::Fast, 0.0).expect("motion enabled");
        assert_eq!(menu.duration_ms, 120);
        assert_eq!(menu.opacity_at(1.0), 1.0);
        assert!(chat_reveal_spec(&theme, true, MotionSpeed::Normal, 4.0).is_none());
        assert!(chat_reveal_spec(&Theme::light(), true, MotionSpeed::Fast, 0.0).is_none());
    }

    #[test]
    fn thinking_slider_speed_energy_and_starfield_scale_with_effort() {
        assert_eq!(thinking_speed_for(0.0), 0.55);
        assert!(thinking_speed_for(0.4) < thinking_speed_for(0.8));
        assert!(thinking_speed_for(0.8) < thinking_speed_for(1.0));
        assert_eq!(thinking_speed_for(1.0), 2.0);
        assert_eq!(thinking_energy_for(0.0), 0.0);
        assert!(thinking_energy_for(0.5) > 0.0);
        assert!((thinking_energy_for(1.0) - 1.0).abs() < 1e-5);
        let particles = thinking_particles();
        assert_eq!(particles.len(), 22);
        assert!(particles.iter().all(|&(y, phase)| (8.0..=92.0).contains(&y) && (0.0..1.0).contains(&phase)));
    }

    #[test]
    fn thinking_drag_ratio_magnet_snaps_near_levels() {
        assert_eq!(snap_thinking_drag_ratio(0.0, 5), 0.0);
        assert_eq!(snap_thinking_drag_ratio(0.24, 5), 0.25);
        assert!((snap_thinking_drag_ratio(0.12, 5) - 0.12).abs() < 1e-6);
        assert_eq!(snap_thinking_drag_ratio(1.0, 5), 1.0);
    }
}
