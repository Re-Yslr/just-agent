//! 纯聊天 UI 模型：不依赖 GPUI 窗口，可用单元测试验证事件投影、选项标签与围栏代码块解析。

use std::collections::{HashMap, HashSet};

use just_contracts::{
    ConversationMeta, ConversationStatus, GoalPhase, ModelSpec, PermissionPreset, PromptPreset,
    ProviderProfile, ThinkingLevel,
};
use just_session::{
    EntryStatus, PendingInteraction, SessionEvent, SessionEventKind, SessionOptions, SessionSnapshot,
    ToolStatus, TranscriptEntry, TurnOutcome, TurnReport,
};
use just_ui::theme::Theme;

use crate::context::{ContextPanelTab, ContextRingView, ContextUsageView};
use crate::events::{
    AttachmentKind, ChatAttachment, ChatViewEvent, GoalActionUi, GoalPhaseUi, GoalUiState, ModelMenuItem,
    ModelMenuSection, PlusMenuAction, PolishApply, PolishState, RewindGhostRound, RewindStateView, RoundTick,
    ThinkingLevelView,
};
use crate::preferences::{ChatPreferences, SendModeUi};

/// 可供下拉选择的会话选项（来自 `SessionOptions`，去掉 UI 不关心的字段）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatOptions {
    /// 可选模型。
    pub models: Vec<ModelSpec>,
    /// 提供商配置（用于模型菜单显示名称与 API 类型）。
    pub providers: Vec<ProviderProfile>,
    /// 全部提示词预设。
    pub prompt_presets: Vec<PromptPreset>,
    /// 按优先级实际生效的提示词预设 id。
    pub effective_prompt_preset_id: String,
    /// 全局默认权限预设。
    pub default_permission: PermissionPreset,
}

impl Default for ChatOptions {
    fn default() -> Self {
        Self {
            models: Vec::new(),
            providers: Vec::new(),
            prompt_presets: vec![PromptPreset::pi_default()],
            effective_prompt_preset_id: just_contracts::PI_DEFAULT_PROMPT_PRESET_ID.to_owned(),
            default_permission: PermissionPreset::default(),
        }
    }
}

impl ChatOptions {
    /// 从会话服务返回的选项构造。
    pub fn from_session(options: SessionOptions) -> Self {
        Self {
            models: options.models,
            providers: options.providers,
            prompt_presets: options.prompt_presets,
            effective_prompt_preset_id: options.resolved_prompt_preset_id,
            default_permission: options.default_permission,
        }
    }
}

/// Composer 中当前打开的选项菜单。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerMenu {
    Model,
    Thinking,
    Prompt,
    Permission,
    /// `+` 更多菜单（添加文件/图片、润色、全屏、提示词入口）。
    More,
}

impl ComposerMenu {
    /// 中文菜单名。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Model => "模型",
            Self::Thinking => "思考强度",
            Self::Prompt => "提示词",
            Self::Permission => "权限",
            Self::More => "更多",
        }
    }
}

/// Composer 当前的交互模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerMode {
    /// 可输入新消息并发送。
    Normal,
    /// 有待回答的 input/editor 追问：输入框内容作为回答提交。
    AnswerInput,
    /// 回合运行中：输入框保留草稿，可停止。
    Busy,
    /// 有待处理的审批/确认/选择：输入框保留草稿，但不能发送新回合。
    InteractionPending,
}

/// 纯聊天 UI 状态。
#[derive(Debug, Clone, PartialEq)]
pub struct ChatUiModel {
    /// 所属对话 id。
    pub conversation_id: String,
    /// 对话标题。
    pub title: String,
    /// 所属工作区 id。
    pub workspace_id: Option<String>,
    /// 运行状态。
    pub status: ConversationStatus,
    /// 对话条目。
    pub entries: Vec<TranscriptEntry>,
    /// 待回答交互（含审批）。
    pub pending_interactions: Vec<PendingInteraction>,
    /// 最近回合报告。
    pub last_turn: Option<TurnReport>,
    /// 可选项。
    pub options: ChatOptions,
    /// 本地选择的模型引用（ModelSpec.id）。
    pub selected_model: Option<String>,
    /// 本地选择的思考档位字符串。
    pub selected_thinking: Option<String>,
    /// 本地选择的提示词预设 id。
    pub selected_prompt_preset: Option<String>,
    /// 实际生效的提示词预设 id。
    pub effective_prompt_preset_id: String,
    /// 本地选择的权限预设。
    pub selected_permission: PermissionPreset,
    /// 展开的思考条目 id。
    pub expanded_thinking: HashSet<String>,
    /// 展开的工具卡条目 id。
    pub expanded_tools: HashSet<String>,
    /// 展开的“执行过程”分组（key = 该轮用户消息条目 id；默认空 = 收起）。
    pub expanded_process: HashSet<String>,
    /// 模型菜单中当前悬停/选中的提供商分组键（`None` 表示自动）。
    pub hovered_model_provider: Option<String>,
    /// 模型菜单的提供商二级菜单是否展开。
    pub model_menu_flyout_open: bool,
    /// 当前展开的 Composer 菜单。
    pub open_menu: Option<ComposerMenu>,
    /// 错误提示条（可关闭，可由操作失败/会话错误设置）。
    pub error_banner: Option<String>,
    /// 轻量成功/信息提示条（例如压缩上下文完成）。
    pub notice_banner: Option<String>,
    /// 已处理的最大事件序号。
    pub last_event_seq: u64,
    /// pi 子进程是否在运行。
    pub process_running: bool,
    /// 电脑操作是否开启（本票仅展示占位状态，默认关闭）。
    pub computer_use_enabled: bool,
    /// 界面偏好（由宿主通过 `with_preferences` 传入）。
    pub preferences: ChatPreferences,
    /// 当前发送模式（默认来自偏好 `default_send_mode`）。
    pub send_mode: SendModeUi,
    /// 已选附件（草稿）。
    pub attachments: Vec<ChatAttachment>,
    /// 提示词润色状态。
    pub polish: PolishState,
    /// 润色前草稿（一次撤销）。
    pub polish_undo: Option<String>,
    /// 上下文/用量视图（`None` = 未知空态）。
    pub context_usage: Option<ContextUsageView>,
    /// 上下文面板是否展开。
    pub context_panel_open: bool,
    /// 上下文面板当前二级标签。
    pub context_panel_tab: ContextPanelTab,
    /// 上下文面板是否展开“更多”指标（速度、命中率、token 计数等）。
    pub context_panel_more_open: bool,
    /// 目标条状态（`None` = 无目标）。
    pub goal: Option<GoalUiState>,
    /// 目标编辑框是否展开（新建/编辑共用）。
    pub goal_editor_open: bool,
    /// 目标编辑框草稿。
    pub goal_editor_text: String,
    /// 回退状态（宿主传入）。
    pub rewind: RewindStateView,
    /// 左侧导航当前高亮的轮次。
    pub active_round: Option<u32>,
    /// 输入区是否全屏（初始来自偏好，可在 `+` 菜单切换）。
    pub composer_fullscreen: bool,
    /// 减少动态效果（为 `true` 时关闭平滑流式与过渡）。
    pub reduce_motion: bool,
    /// 平滑流式推进计数（视图用于自动跟随滚动）。
    pub stream_revision: u64,
    stream_target_chars: HashMap<String, usize>,
    stream_visible_chars: HashMap<String, usize>,
}

impl ChatUiModel {
    fn blank(conversation_id: String) -> Self {
        Self {
            conversation_id,
            title: "对话".to_owned(),
            workspace_id: None,
            status: ConversationStatus::Idle,
            entries: Vec::new(),
            pending_interactions: Vec::new(),
            last_turn: None,
            options: ChatOptions::default(),
            selected_model: None,
            selected_thinking: None,
            selected_prompt_preset: None,
            effective_prompt_preset_id: just_contracts::PI_DEFAULT_PROMPT_PRESET_ID.to_owned(),
            selected_permission: PermissionPreset::default(),
            expanded_thinking: HashSet::new(),
            expanded_tools: HashSet::new(),
            expanded_process: HashSet::new(),
            hovered_model_provider: None,
            model_menu_flyout_open: false,
            open_menu: None,
            error_banner: None,
            notice_banner: None,
            last_event_seq: 0,
            process_running: false,
            computer_use_enabled: false,
            preferences: ChatPreferences::default(),
            send_mode: SendModeUi::default(),
            attachments: Vec::new(),
            polish: PolishState::Idle,
            polish_undo: None,
            context_usage: None,
            context_panel_open: false,
            context_panel_tab: ContextPanelTab::default(),
            context_panel_more_open: false,
            goal: None,
            goal_editor_open: false,
            goal_editor_text: String::new(),
            rewind: RewindStateView::default(),
            active_round: None,
            composer_fullscreen: false,
            reduce_motion: false,
            stream_revision: 0,
            stream_target_chars: HashMap::new(),
            stream_visible_chars: HashMap::new(),
        }
    }

    /// 从打开会话的快照与选项构造模型。
    pub fn from_snapshot(snapshot: SessionSnapshot, options: ChatOptions) -> Self {
        let conversation = &snapshot.conversation;
        let mut model = Self::blank(conversation.id.clone());
        model.title = conversation.title.clone();
        model.workspace_id = conversation.workspace_id.clone();
        model.status = snapshot.status;
        model.entries = snapshot.entries;
        model.pending_interactions = snapshot.pending_interactions;
        model.last_turn = snapshot.last_turn;
        model.selected_model = conversation.model_ref.clone();
        model.selected_thinking = conversation.thinking.clone();
        model.selected_prompt_preset = conversation.prompt_preset_id.clone();
        model.effective_prompt_preset_id = options.effective_prompt_preset_id.clone();
        model.selected_permission = conversation.permission;
        model.options = options;
        model.last_event_seq = snapshot.latest_event_seq;
        model.process_running = snapshot.process_running;
        model.computer_use_enabled = conversation.computer_use;
        model.sync_stream_visibility();
        model
    }

    /// 会话无法打开时的可渲染占位模型；错误会进入错误提示条。
    pub fn unavailable(conversation_id: impl Into<String>, error: impl Into<String>) -> Self {
        let mut model = Self::blank(conversation_id.into());
        model.status = ConversationStatus::Error;
        model.error_banner = Some(error.into());
        model
    }

    /// 加载中占位模型：聊天视图创建后立即渲染它；真实快照/选项由后台 worker 线程加载并经通道回填。
    pub fn loading(conversation_id: impl Into<String>) -> Self {
        Self::blank(conversation_id.into())
    }

    /// 用最新快照与选项重载；保留思考/工具卡的展开状态。
    pub fn reload_from_snapshot(&mut self, snapshot: SessionSnapshot, options: ChatOptions) {
        let previous = std::mem::replace(self, Self::from_snapshot(snapshot, options));
        self.expanded_thinking = previous.expanded_thinking;
        self.expanded_tools = previous.expanded_tools;
        self.expanded_process = previous.expanded_process;
        // 保留宿主/AI 体验相关的本地状态（偏好、草稿附件、上下文、目标、回退等）。
        self.preferences = previous.preferences;
        self.send_mode = previous.send_mode;
        self.attachments = previous.attachments;
        self.polish = previous.polish;
        self.polish_undo = previous.polish_undo;
        self.context_usage = previous.context_usage;
        self.context_panel_open = previous.context_panel_open;
        self.context_panel_tab = previous.context_panel_tab;
        self.context_panel_more_open = previous.context_panel_more_open;
        // 设置命令（尤其思考强度滑条）完成后 worker 会回填最新快照；保持已打开的面板不闪烁关闭。
        self.open_menu = previous.open_menu;
        self.hovered_model_provider = previous.hovered_model_provider;
        self.model_menu_flyout_open = previous.model_menu_flyout_open;
        self.goal = previous.goal;
        self.goal_editor_open = previous.goal_editor_open;
        self.goal_editor_text = previous.goal_editor_text;
        self.rewind = previous.rewind;
        self.active_round = previous.active_round;
        self.composer_fullscreen = previous.composer_fullscreen;
        self.reduce_motion = previous.reduce_motion;
        self.notice_banner = previous.notice_banner;
        self.sync_stream_visibility();
    }

    /// 应用一条会话事件；其他对话的事件会被忽略。
    pub fn apply_event(&mut self, event: &SessionEvent) {
        if event.conversation_id != self.conversation_id {
            return;
        }
        if event.seq > 0 {
            self.last_event_seq = self.last_event_seq.max(event.seq);
        }
        match &event.kind {
            SessionEventKind::ConversationUpdated { conversation } => {
                self.apply_conversation_meta(conversation);
            }
            SessionEventKind::EntryUpserted { entry } => {
                if let Some(existing) = self.entries.iter_mut().find(|current| current.id() == entry.id()) {
                    *existing = entry.clone();
                } else {
                    self.entries.push(entry.clone());
                }
                self.on_entry_upserted(entry);
            }
            SessionEventKind::EntryRemoved { entry_id } => {
                self.entries.retain(|entry| entry.id() != entry_id);
                self.expanded_thinking.remove(entry_id);
                self.expanded_tools.remove(entry_id);
                self.expanded_process.remove(entry_id);
                self.drop_stream_entry(entry_id);
            }
            SessionEventKind::TurnChanged { turn } => {
                self.pending_interactions = turn.pending_interactions.clone();
                match turn.outcome {
                    TurnOutcome::WaitingForInteraction => {
                        self.status = ConversationStatus::WaitingApproval;
                        self.flush_stream();
                        // 审批/追问优先：收起上下文面板、菜单与目标编辑框。
                        self.context_panel_open = false;
                        self.open_menu = None;
                        self.goal_editor_open = false;
                    }
                    TurnOutcome::Running => {
                        if self.status != ConversationStatus::Stopping {
                            self.status = ConversationStatus::Running;
                        }
                    }
                    TurnOutcome::Completed | TurnOutcome::Aborted => {
                        self.status = ConversationStatus::Idle;
                        self.flush_stream();
                        self.expanded_process.clear();
                    }
                    TurnOutcome::Interrupted | TurnOutcome::Failed => {
                        self.status = ConversationStatus::Error;
                        self.flush_stream();
                        self.expanded_process.clear();
                    }
                }
                self.last_turn = Some(turn.clone());
            }
            SessionEventKind::InteractionPending { interaction } => {
                self.flush_stream();
                self.context_panel_open = false;
                self.open_menu = None;
                self.goal_editor_open = false;
                if !self
                    .pending_interactions
                    .iter()
                    .any(|pending| pending.interaction_id == interaction.interaction_id)
                {
                    self.pending_interactions.push(interaction.clone());
                }
                if let Some(turn) = self.last_turn.as_mut() {
                    if !turn.outcome.is_terminal() && turn.pending_interactions.is_empty() {
                        turn.pending_interactions = self.pending_interactions.clone();
                    }
                }
            }
            SessionEventKind::InteractionResolved { interaction_id, .. } => {
                self.pending_interactions.retain(|pending| &pending.interaction_id != interaction_id);
                if let Some(turn) = self.last_turn.as_mut() {
                    turn.pending_interactions.retain(|pending| &pending.interaction_id != interaction_id);
                }
                if self.pending_interactions.is_empty() && self.status == ConversationStatus::WaitingApproval
                {
                    let active = self.last_turn.as_ref().is_some_and(|turn| !turn.outcome.is_terminal());
                    self.status = if active { ConversationStatus::Running } else { ConversationStatus::Idle };
                }
            }
            SessionEventKind::StatusChanged { status } => {
                self.status = *status;
                if !matches!(status, ConversationStatus::Running | ConversationStatus::Starting) {
                    self.flush_stream();
                    self.expanded_process.clear();
                }
            }
            SessionEventKind::ProcessExited { .. } => {
                self.process_running = false;
            }
            SessionEventKind::Error { message } => {
                self.error_banner = Some(message.clone());
                self.flush_stream();
            }
            SessionEventKind::SessionClosed => {
                self.process_running = false;
            }
            SessionEventKind::ConversationDeleted => {
                self.process_running = false;
                self.status = ConversationStatus::Idle;
            }
            SessionEventKind::GoalChanged { goal, .. } => {
                self.goal = goal.as_ref().map(|view| {
                    let phase = match view.goal.phase {
                        GoalPhase::Active => GoalPhaseUi::Active,
                        GoalPhase::Paused => GoalPhaseUi::Paused,
                        GoalPhase::Blocked => GoalPhaseUi::Blocked,
                        GoalPhase::Complete => GoalPhaseUi::Complete,
                    };
                    let mut state = GoalUiState::new(
                        view.goal.objective.clone(),
                        phase,
                        view.goal.rounds_started,
                        view.goal.max_rounds,
                    );
                    if let Some(reason) = &view.goal.blocked_reason {
                        state = state.with_error(reason.message.clone());
                    } else if let Some(error) = &view.goal.last_error {
                        state = state.with_error(error.clone());
                    }
                    state
                });
                if self.goal.is_none() {
                    self.goal_editor_open = false;
                }
            }
            SessionEventKind::RewindApplied { result } => {
                self.rewind = RewindStateView {
                    reverted_entry_ids: result.rewind.reverted_entry_ids.clone(),
                    ghost_rounds: result
                        .rewind
                        .ghost_rounds
                        .iter()
                        .map(|round| RewindGhostRound {
                            round_index: round.round_index,
                            entry_id: round.entry_id.clone(),
                            step_count: round.step_count,
                        })
                        .collect(),
                };
                self.goal_editor_open = false;
                self.open_menu = None;
            }
            // Hook 运行状态/历史由 ChatView 的 hooks_ui 状态区渲染；模型只保持会话条目不变。
            SessionEventKind::HookStarted { .. }
            | SessionEventKind::HookCompleted { .. }
            | SessionEventKind::HookNotice { .. } => {}
        }
    }

    fn apply_conversation_meta(&mut self, conversation: &ConversationMeta) {
        self.title = conversation.title.clone();
        self.workspace_id = conversation.workspace_id.clone();
        self.selected_model = conversation.model_ref.clone();
        self.selected_thinking = conversation.thinking.clone();
        self.selected_prompt_preset = conversation.prompt_preset_id.clone();
        self.selected_permission = conversation.permission;
        self.computer_use_enabled = conversation.computer_use;
    }

    /// 设置/清除错误提示条。
    pub fn set_error(&mut self, message: impl Into<String>) {
        self.error_banner = Some(message.into());
    }

    /// 关闭错误提示条。
    pub fn clear_error(&mut self) {
        self.error_banner = None;
    }

    /// 设置/清除轻量信息提示条。
    pub fn set_notice(&mut self, message: impl Into<String>) {
        self.notice_banner = Some(message.into());
    }

    /// 关闭轻量信息提示条。
    pub fn clear_notice(&mut self) {
        self.notice_banner = None;
    }

    /// 切换思考条目展开。
    pub fn toggle_thinking(&mut self, entry_id: &str) {
        if !self.expanded_thinking.remove(entry_id) {
            self.expanded_thinking.insert(entry_id.to_owned());
        }
    }

    /// 思考条目是否展开。
    pub fn is_thinking_expanded(&self, entry_id: &str) -> bool {
        self.expanded_thinking.contains(entry_id)
    }

    /// 切换工具卡展开。
    pub fn toggle_tool(&mut self, entry_id: &str) {
        if !self.expanded_tools.remove(entry_id) {
            self.expanded_tools.insert(entry_id.to_owned());
        }
    }

    /// 工具卡是否展开。
    pub fn is_tool_expanded(&self, entry_id: &str) -> bool {
        self.expanded_tools.contains(entry_id)
    }

    /// 切换某轮“执行过程”分组展开/收起。
    pub fn toggle_process(&mut self, key: &str) {
        if !self.expanded_process.remove(key) {
            self.expanded_process.insert(key.to_owned());
        }
    }

    /// 某轮“执行过程”分组是否展开。
    pub fn is_process_expanded(&self, key: &str) -> bool {
        self.expanded_process.contains(key)
    }

    /// 设置模型菜单当前悬停/选中的提供商分组键。
    pub fn set_model_menu_provider(&mut self, key: Option<String>) {
        self.hovered_model_provider = key;
    }

    /// 展开/收起模型菜单的提供商二级菜单。
    pub fn set_model_menu_flyout(&mut self, open: bool) {
        self.model_menu_flyout_open = open;
    }

    /// 上下文自动压缩当前是否开启。
    pub fn auto_compaction_enabled(&self) -> bool {
        self.preferences.auto_compaction
    }

    /// 本地切换自动压缩开关（调用方同时发出 `SetAutoCompaction` 供宿主持久化）。
    pub fn set_auto_compaction(&mut self, enabled: bool) {
        self.preferences.auto_compaction = enabled;
    }

    /// 展开/收起 Composer 菜单。
    pub fn toggle_menu(&mut self, menu: ComposerMenu) {
        self.open_menu = if self.open_menu == Some(menu) { None } else { Some(menu) };
        if self.open_menu.is_some() {
            self.context_panel_open = false;
        }
        if self.open_menu != Some(ComposerMenu::Model) {
            self.model_menu_flyout_open = false;
        }
    }

    /// 关闭 Composer 菜单。
    pub fn close_menu(&mut self) {
        self.open_menu = None;
        self.model_menu_flyout_open = false;
    }

    /// 本地确认模型选择并关闭菜单（调用方应在会话服务成功后使用）。
    pub fn set_selected_model(&mut self, model: Option<String>) {
        self.selected_model = model;
        self.open_menu = None;
    }

    /// 本地确认思考档位并关闭菜单。
    pub fn set_selected_thinking(&mut self, thinking: Option<String>) {
        self.selected_thinking = thinking;
        self.open_menu = None;
    }

    /// 本地确认提示词预设并关闭菜单。
    pub fn set_selected_prompt_preset(&mut self, preset_id: Option<String>) {
        self.selected_prompt_preset = preset_id;
        self.open_menu = None;
    }

    /// 本地确认权限预设并关闭菜单。
    pub fn set_selected_permission(&mut self, permission: PermissionPreset) {
        self.selected_permission = permission;
        self.open_menu = None;
    }

    /// 当前活跃回合或等待审批状态。
    pub fn is_busy(&self) -> bool {
        matches!(
            self.status,
            ConversationStatus::Starting
                | ConversationStatus::Running
                | ConversationStatus::WaitingApproval
                | ConversationStatus::Stopping
        ) || self.last_turn.as_ref().is_some_and(|turn| {
            matches!(turn.outcome, TurnOutcome::Running | TurnOutcome::WaitingForInteraction)
        })
    }

    /// 按创建顺序返回当前应当展示的第一个待回答交互（一次一个）。
    pub fn active_pending(&self) -> Option<&PendingInteraction> {
        self.pending_interactions.iter().min_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.interaction_id.cmp(&right.interaction_id))
        })
    }

    /// 待回答交互数量（UI 可提示“N 个待处理”）。
    pub fn pending_count(&self) -> usize {
        self.pending_interactions.len()
    }

    /// Composer 当前模式。
    pub fn composer_mode(&self) -> ComposerMode {
        if let Some(pending) = self.active_pending() {
            if pending.approval.is_none() && matches!(pending.method.as_str(), "input" | "editor") {
                return ComposerMode::AnswerInput;
            }
            return ComposerMode::InteractionPending;
        }
        if self.is_busy() { ComposerMode::Busy } else { ComposerMode::Normal }
    }

    /// Composer 输入框中文占位文案。
    pub fn composer_placeholder(&self) -> String {
        match self.composer_mode() {
            ComposerMode::Normal => {
                if self.preferences.enter_for_newline {
                    "输入消息，Enter 换行 · Shift+Enter 发送…".to_owned()
                } else {
                    "输入消息，Enter 发送 · Shift+Enter 换行…".to_owned()
                }
            }
            ComposerMode::AnswerInput => {
                let pending = self.active_pending();
                pending
                    .and_then(|item| item.placeholder.clone())
                    .filter(|text| !text.trim().is_empty())
                    .or_else(|| pending.map(|item| format!("回答：{}", item.display_title())))
                    .unwrap_or_else(|| "输入回答，按 Enter 提交…".to_owned())
            }
            ComposerMode::Busy => "Just 正在处理中，可点击「停止」取消…".to_owned(),
            ComposerMode::InteractionPending => "请先处理上方的审批或问题…".to_owned(),
        }
    }

    /// 输入框内容是否可以作为新消息/回答提交。
    pub fn can_submit_text(&self) -> bool {
        matches!(self.composer_mode(), ComposerMode::Normal | ComposerMode::AnswerInput)
    }

    /// 是否显示“停止”按钮。
    pub fn show_stop(&self) -> bool {
        self.is_busy()
    }

    /// 当前运行状态中文标签。
    pub fn status_label_zh(&self) -> &'static str {
        self.status.label_zh()
    }

    /// 空态标题与提示文案（仅在没有任何条目时显示）。
    pub fn empty_state_copy(&self) -> (&'static str, &'static str) {
        ("开始新的对话", "发送一条消息，Just 会在当前工作区里动手完成任务。")
    }

    /// 失败/中断后可一键重试的原始用户消息（发送失败 rollback 时不会重复用户气泡）。
    pub fn retry_text(&self) -> Option<&str> {
        if self.is_busy() || !self.pending_interactions.is_empty() {
            return None;
        }
        let turn = self.last_turn.as_ref()?;
        if matches!(turn.outcome, TurnOutcome::Failed | TurnOutcome::Interrupted)
            && !turn.user_text.trim().is_empty()
        {
            Some(turn.user_text.as_str())
        } else {
            None
        }
    }

    /// 错误条旁是否显示“重试”按钮。
    pub fn can_retry(&self) -> bool {
        self.retry_text().is_some()
    }

    /// 模型下拉选项（None = 默认模型）。
    pub fn model_options(&self) -> Vec<(Option<String>, String)> {
        let mut options = vec![(None, "默认模型".to_owned())];
        for model in &self.options.models {
            let label =
                if model.name.trim().is_empty() { model.model_id.clone() } else { model.name.clone() };
            options.push((Some(model.id.clone()), label));
        }
        options
    }

    /// 当前模型可选的思考档位：模型显式声明了 `reasoning_levels` 时用声明值；声明为空
    /// （如自动路由模型或仅填了模型 ID 的供应商模型）时回退到全部标准档位，避免只剩“默认”
    /// 导致滑条无法切换。
    pub fn available_thinking_levels(&self) -> Vec<ThinkingLevel> {
        let declared = match self.selected_model.as_deref() {
            Some(model_id) => self
                .options
                .models
                .iter()
                .find(|model| model.id == model_id)
                .map(|model| model.reasoning_levels.clone())
                .unwrap_or_else(|| ThinkingLevel::ALL.to_vec()),
            None => ThinkingLevel::ALL.to_vec(),
        };
        if declared.is_empty() { ThinkingLevel::ALL.to_vec() } else { declared }
    }

    /// 思考强度下拉选项（None = 默认）。
    pub fn thinking_options(&self) -> Vec<(Option<String>, String)> {
        let mut options = vec![(None, "默认".to_owned())];
        for level in self.available_thinking_levels() {
            options.push((Some(level.as_str().to_owned()), level.label_zh().to_owned()));
        }
        options
    }

    /// 提示词下拉选项（None = 跟随默认）。
    pub fn prompt_options(&self) -> Vec<(Option<String>, String)> {
        let mut options = vec![(None, "跟随默认".to_owned())];
        for preset in &self.options.prompt_presets {
            options.push((Some(preset.id.clone()), preset.name.clone()));
        }
        options
    }

    /// 权限下拉选项。
    pub fn permission_options(&self) -> Vec<(PermissionPreset, &'static str)> {
        [PermissionPreset::FullAccess, PermissionPreset::WorkspaceWrite, PermissionPreset::ReadOnly]
            .into_iter()
            .map(|preset| (preset, preset.label_zh()))
            .collect()
    }

    /// 当前模型标签。
    pub fn selected_model_label(&self) -> String {
        match self.selected_model.as_deref() {
            None => "默认模型".to_owned(),
            Some(id) => {
                self.options
                    .models
                    .iter()
                    .find(|model| model.id == id)
                    .map(|model| {
                        if model.name.trim().is_empty() { model.model_id.clone() } else { model.name.clone() }
                    })
                    .unwrap_or_else(|| id.to_owned())
            }
        }
    }

    /// 当前思考档位标签。
    pub fn selected_thinking_label(&self) -> String {
        match self.selected_thinking.as_deref() {
            None => "默认".to_owned(),
            Some(raw) => thinking_label_zh(raw),
        }
    }

    /// 当前提示词预设标签（显式预设名，否则“跟随默认”）。
    pub fn selected_prompt_label(&self) -> String {
        match self.selected_prompt_preset.as_deref() {
            None => "跟随默认".to_owned(),
            Some(id) => self
                .options
                .prompt_presets
                .iter()
                .find(|preset| preset.id == id)
                .map(|preset| preset.name.clone())
                .unwrap_or_else(|| id.to_owned()),
        }
    }

    /// 实际生效的提示词预设名称。
    pub fn effective_prompt_label(&self) -> String {
        self.options
            .prompt_presets
            .iter()
            .find(|preset| preset.id == self.effective_prompt_preset_id)
            .map(|preset| preset.name.clone())
            .unwrap_or_else(|| "Just 默认".to_owned())
    }

    /// 当前权限标签。
    pub fn selected_permission_label(&self) -> &'static str {
        self.selected_permission.label_zh()
    }

    /// 当前权限说明。
    pub fn selected_permission_description(&self) -> &'static str {
        self.selected_permission.description_zh()
    }
}

/// 工具名的中文友好名称；未知工具保留原名。
pub fn friendly_tool_name(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    let bare = lower.rsplit(['.', ':', '/']).next().unwrap_or(lower.as_str());
    match bare {
        "read" | "read_file" | "view" | "cat" | "stat" => "读取文件".to_owned(),
        "write" | "write_file" | "create_file" | "save_file" => "写入文件".to_owned(),
        "edit" | "edit_file" | "patch" | "apply_patch" | "str_replace" | "multiedit" => "编辑文件".to_owned(),
        "delete" | "delete_file" | "remove" | "unlink" => "删除文件".to_owned(),
        "bash" | "shell" | "sh" | "powershell" | "pwsh" | "exec" | "execute" | "run" | "run_command"
        | "terminal" => "执行命令".to_owned(),
        "grep" | "search" | "find" | "glob" | "ls" | "list" | "list_dir" => "搜索文件".to_owned(),
        "web_fetch" | "fetch" | "http" | "https" | "web_search" | "network" | "curl" => "联网获取".to_owned(),
        _ => name.to_owned(),
    }
}

/// 思考档位字符串的中文标签；未知值原样返回。
pub fn thinking_label_zh(raw: &str) -> String {
    ThinkingLevel::ALL
        .iter()
        .find(|level| level.as_str() == raw)
        .map(|level| level.label_zh().to_owned())
        .unwrap_or_else(|| raw.to_owned())
}

/// 工具状态中文标签。
pub fn tool_status_label_zh(status: ToolStatus) -> &'static str {
    status.label_zh()
}

/// 助手流式正文中的一个内容块（普通文本或围栏代码块）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentBlock {
    /// 普通 Markdown 文本（不含围栏围起的代码）。
    Text(String),
    /// 围栏代码块。
    Code {
        /// 围栏后的语言标记（如 `rust`）。
        language: Option<String>,
        /// 代码正文（去掉围栏行，保留内部换行）。
        code: String,
    },
}

/// 轻量围栏代码块解析：不引第三方 Markdown 渲染依赖；未闭合围栏也保留为代码块。
pub fn parse_code_blocks(text: &str) -> Vec<ContentBlock> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut blocks = Vec::new();
    let mut text_buf = String::new();
    let mut in_code = false;
    let mut language: Option<String> = None;
    let mut code_buf = String::new();
    for segment in text.split_inclusive('\n') {
        let line = segment.strip_suffix('\n').unwrap_or(segment);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !in_code {
            let trimmed = line.trim_start();
            if let Some(info) = trimmed.strip_prefix("```") {
                if !text_buf.is_empty() {
                    blocks.push(ContentBlock::Text(std::mem::take(&mut text_buf)));
                }
                in_code = true;
                language = info.split_whitespace().next().map(str::to_owned);
                code_buf.clear();
                continue;
            }
            text_buf.push_str(segment);
        } else if line.trim() == "```" {
            let code = code_buf.strip_suffix('\n').unwrap_or(&code_buf).to_owned();
            blocks.push(ContentBlock::Code { language: language.take(), code });
            code_buf.clear();
            in_code = false;
        } else {
            code_buf.push_str(segment);
        }
    }
    if in_code {
        let code = code_buf.strip_suffix('\n').unwrap_or(&code_buf).to_owned();
        blocks.push(ContentBlock::Code { language, code });
    } else if !text_buf.is_empty() {
        blocks.push(ContentBlock::Text(text_buf));
    }
    blocks
}

/// 代码块头部标签（“代码”或“代码 · rust”）。
pub fn code_block_label(language: Option<&str>) -> String {
    match language.map(str::trim).filter(|value| !value.is_empty()) {
        Some(language) => format!("代码 · {language}"),
        None => "代码".to_owned(),
    }
}

/// 一次平滑流式推进：均衡节奏（剩余越多步长越大，每次 2–24 字符）。
pub fn advance_stream_cursor(visible: usize, total: usize) -> usize {
    if visible >= total {
        return total;
    }
    let remaining = total - visible;
    let step = (remaining / 4).clamp(2, 24);
    (visible + step).min(total)
}

impl ChatUiModel {
    // -------------------------------------------------------------------
    // 偏好 / 发送模式 / 全屏 / 平滑流式
    // -------------------------------------------------------------------

    /// 应用偏好（覆盖发送模式与全屏默认值；收藏列表随之替换）。
    pub fn set_preferences(&mut self, preferences: ChatPreferences) {
        self.send_mode = preferences.default_send_mode;
        self.composer_fullscreen = preferences.composer_fullscreen;
        self.preferences = preferences;
        self.sync_stream_visibility();
    }

    /// Builder 形式设置偏好。
    pub fn with_preferences(mut self, preferences: ChatPreferences) -> Self {
        self.set_preferences(preferences);
        self
    }

    /// 设置减少动态效果；开启时直接终态（关闭平滑流式与过渡）。
    pub fn set_reduce_motion(&mut self, reduce_motion: bool) {
        self.reduce_motion = reduce_motion;
        self.sync_stream_visibility();
    }

    /// 平滑流式当前是否生效（偏好开启且未 reduce_motion）。
    pub fn smooth_stream_active(&self) -> bool {
        self.preferences.smooth_stream && !self.reduce_motion
    }

    fn sync_stream_visibility(&mut self) {
        self.stream_target_chars.clear();
        self.stream_visible_chars.clear();
        if !self.smooth_stream_active() {
            return;
        }
        for entry in &self.entries {
            if let TranscriptEntry::Assistant { id, text, status: EntryStatus::Streaming, .. } = entry {
                self.stream_target_chars.insert(id.clone(), text.chars().count());
                self.stream_visible_chars.insert(id.clone(), 0);
            }
        }
    }

    fn on_entry_upserted(&mut self, entry: &TranscriptEntry) {
        let id = entry.id().to_owned();
        match entry {
            TranscriptEntry::Assistant { text, status: EntryStatus::Streaming, .. }
                if self.smooth_stream_active() =>
            {
                let target = text.chars().count();
                let visible = self.stream_visible_chars.get(&id).copied().unwrap_or(0).min(target);
                self.stream_target_chars.insert(id.clone(), target);
                self.stream_visible_chars.insert(id, visible);
            }
            _ => self.drop_stream_entry(&id),
        }
    }

    fn drop_stream_entry(&mut self, entry_id: &str) {
        self.stream_target_chars.remove(entry_id);
        self.stream_visible_chars.remove(entry_id);
    }

    /// 把所有平滑流式游标立即推进到终态（停止/错误/审批/完成/关闭平滑时调用）。
    pub fn flush_stream(&mut self) {
        let mut changed = false;
        let ids: Vec<String> = self.stream_target_chars.keys().cloned().collect();
        for id in ids {
            let target = self.stream_target_chars.get(&id).copied().unwrap_or(0);
            let visible = self.stream_visible_chars.entry(id).or_insert(0);
            if *visible != target {
                *visible = target;
                changed = true;
            }
        }
        if changed {
            self.stream_revision = self.stream_revision.wrapping_add(1);
        }
    }

    /// 由现有 30ms pump 调用：推进一步平滑显示，返回是否有变化。
    pub fn advance_stream(&mut self) -> bool {
        if !self.smooth_stream_active() {
            return false;
        }
        let mut changed = false;
        let ids: Vec<String> = self.stream_target_chars.keys().cloned().collect();
        for id in ids {
            let target = self.stream_target_chars.get(&id).copied().unwrap_or(0);
            let visible = self.stream_visible_chars.get(&id).copied().unwrap_or(0);
            if visible < target {
                let next = advance_stream_cursor(visible, target);
                self.stream_visible_chars.insert(id, next);
                changed = true;
            }
        }
        if changed {
            self.stream_revision = self.stream_revision.wrapping_add(1);
        }
        changed
    }

    /// 渲染用助手正文：平滑流式时只返回已显示前缀；其他情况/终态返回完整文本。
    pub fn stream_display_text(&self, entry_id: &str, text: &str) -> String {
        if let (Some(visible), Some(target)) =
            (self.stream_visible_chars.get(entry_id), self.stream_target_chars.get(entry_id))
        {
            if visible < target {
                return text.chars().take(*visible).collect();
            }
        }
        text.to_owned()
    }

    /// 当前发送模式标签。
    pub fn send_mode_label(&self) -> &'static str {
        self.send_mode.label_zh()
    }

    /// 设置发送模式（不发出事件；用于宿主回写偏好）。
    pub fn set_send_mode(&mut self, mode: SendModeUi) {
        self.send_mode = mode;
    }

    /// 快速切换发送模式并返回要发出的 `SendModeChanged` 事件。
    pub fn toggle_send_mode(&mut self) -> ChatViewEvent {
        self.send_mode = self.send_mode.toggled();
        ChatViewEvent::SendModeChanged { mode: self.send_mode }
    }

    /// 输入区当前是否全屏。
    pub fn composer_fullscreen(&self) -> bool {
        self.composer_fullscreen
    }

    /// 切换输入区全屏/还原。
    pub fn toggle_composer_fullscreen(&mut self) {
        self.composer_fullscreen = !self.composer_fullscreen;
    }

    // -------------------------------------------------------------------
    // + 菜单 / 附件 / 润色
    // -------------------------------------------------------------------

    /// `+` 菜单某个条目当前是否可用（润色要求草稿非空且不在润色中）。
    pub fn plus_menu_enabled(&self, action: PlusMenuAction, draft: &str) -> bool {
        match action {
            PlusMenuAction::Polish => !draft.trim().is_empty() && !self.polish.is_in_flight(),
            _ => true,
        }
    }

    /// 执行 `+` 菜单动作：更新本地状态并返回要发出的视图事件（无事件返回 `None`）。
    pub fn perform_plus_action(&mut self, action: PlusMenuAction, draft: &str) -> Option<ChatViewEvent> {
        match action {
            PlusMenuAction::AddFile => {
                self.open_menu = None;
                Some(ChatViewEvent::RequestPickFiles { kind: AttachmentKind::File })
            }
            PlusMenuAction::AddImage => {
                self.open_menu = None;
                Some(ChatViewEvent::RequestPickFiles { kind: AttachmentKind::Image })
            }
            PlusMenuAction::Polish => {
                let event = self.start_polish(draft);
                if event.is_some() {
                    self.open_menu = None;
                }
                event
            }
            PlusMenuAction::ToggleFullscreen => {
                self.toggle_composer_fullscreen();
                self.open_menu = None;
                None
            }
            PlusMenuAction::OpenPromptPresets => {
                self.open_menu = Some(ComposerMenu::Prompt);
                None
            }
        }
    }

    /// 打开 `+` 更多菜单。
    pub fn open_plus_menu(&mut self) {
        if self.open_menu == Some(ComposerMenu::More) {
            self.open_menu = None;
        } else {
            self.open_menu = Some(ComposerMenu::More);
            self.context_panel_open = false;
        }
    }

    /// 追加附件（忽略空路径与重复路径）。
    pub fn add_attachments(&mut self, attachments: impl IntoIterator<Item = ChatAttachment>) {
        for attachment in attachments {
            if attachment.path.trim().is_empty() {
                continue;
            }
            if self.attachments.iter().any(|existing| existing.path == attachment.path) {
                continue;
            }
            self.attachments.push(attachment);
        }
    }

    /// 按索引移除附件并返回被移除项。
    pub fn remove_attachment(&mut self, index: usize) -> Option<ChatAttachment> {
        if index < self.attachments.len() { Some(self.attachments.remove(index)) } else { None }
    }

    /// 清空附件草稿。
    pub fn clear_attachments(&mut self) {
        self.attachments.clear();
    }

    /// 发送时追加到用户消息末尾的附件引用文本（后端暂不支持多模态时只传真实路径，不假装读取内容）。
    pub fn attachment_reference_text(&self) -> String {
        self.attachments
            .iter()
            .map(|attachment| format!("附件：{}", attachment.path))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// 组合实际发送文本：草稿 + 空行 + 附件路径引用行。
    pub fn compose_outgoing_text(&self, draft: &str) -> String {
        let draft = draft.trim();
        if self.attachments.is_empty() {
            return draft.to_owned();
        }
        let references = self.attachment_reference_text();
        if draft.is_empty() { references } else { format!("{draft}\n\n{references}") }
    }

    /// 是否正在进行提示词润色。
    pub fn polish_in_flight(&self) -> bool {
        self.polish.is_in_flight()
    }

    /// 开始润色：草稿非空且不在润色中时进入 InFlight 并返回 RequestPolish 事件。
    pub fn start_polish(&mut self, draft: &str) -> Option<ChatViewEvent> {
        if draft.trim().is_empty() || self.polish.is_in_flight() {
            return None;
        }
        self.polish = PolishState::InFlight { draft: draft.to_owned() };
        Some(ChatViewEvent::RequestPolish { draft: draft.to_owned() })
    }

    /// 取消进行中的润色（保持原草稿）。
    pub fn cancel_polish(&mut self) {
        if self.polish.is_in_flight() {
            self.polish = PolishState::Idle;
        }
    }

    /// 宿主完成润色后调用：成功替换输入并保留一次撤销；失败写入错误条且不丢草稿。
    pub fn apply_polish_result(&mut self, result: Result<String, String>) -> PolishApply {
        let PolishState::InFlight { draft } = std::mem::take(&mut self.polish) else {
            return PolishApply::Ignored;
        };
        match result {
            Ok(polished) if !polished.trim().is_empty() => {
                self.polish_undo = Some(draft.clone());
                self.polish = PolishState::Idle;
                self.error_banner = None;
                PolishApply::Replaced { before: draft, after: polished }
            }
            Ok(_) => self.fail_polish("润色结果为空，已保留原草稿"),
            Err(message) => {
                let message = if message.trim().is_empty() { "未知错误" } else { message.as_str() };
                self.fail_polish(message)
            }
        }
    }

    fn fail_polish(&mut self, message: &str) -> PolishApply {
        let message = message.to_owned();
        self.polish = PolishState::Failed { message: message.clone() };
        self.error_banner = Some(format!("润色失败：{message}"));
        PolishApply::Failed(message)
    }

    /// 取出一次撤销草稿（润色前文本）；没有则 `None`。
    pub fn take_polish_undo(&mut self) -> Option<String> {
        self.polish_undo.take()
    }

    // -------------------------------------------------------------------
    // 模型菜单 / 收藏 / 思考滑条
    // -------------------------------------------------------------------

    /// 模型二级菜单分组：默认 → 收藏（若有）→ 按 provider_id 分组。
    ///
    /// `ModelSpec` 只有 `provider_id` 没有 provider 显示名，所以分组标题目前就是 `provider_id`
    /// （真实显示名需宿主/JA-25 后续在选项里提供）。
    pub fn model_menu_sections(&self) -> Vec<ModelMenuSection> {
        let to_item = |model: &ModelSpec| ModelMenuItem {
            model_ref: Some(model.id.clone()),
            label: if model.name.trim().is_empty() { model.model_id.clone() } else { model.name.clone() },
            provider_id: Some(model.provider_id.clone()),
            model_id: Some(model.model_id.clone()),
            favorite: self.preferences.favorite_models.iter().any(|favorite| favorite == &model.id),
            selected: self.selected_model.as_deref() == Some(model.id.as_str()),
        };
        let mut sections = vec![ModelMenuSection {
            provider_id: None,
            title: "默认".to_owned(),
            items: vec![ModelMenuItem {
                model_ref: None,
                label: "默认模型".to_owned(),
                provider_id: None,
                model_id: None,
                favorite: false,
                selected: self.selected_model.is_none(),
            }],
        }];
        let favorites: Vec<ModelMenuItem> = self
            .options
            .models
            .iter()
            .filter(|model| self.preferences.favorite_models.iter().any(|favorite| favorite == &model.id))
            .map(to_item)
            .collect();
        if !favorites.is_empty() {
            sections
                .push(ModelMenuSection { provider_id: None, title: "收藏".to_owned(), items: favorites });
        }
        let mut providers: Vec<String> = Vec::new();
        for model in &self.options.models {
            if !providers.iter().any(|provider| provider == &model.provider_id) {
                providers.push(model.provider_id.clone());
            }
        }
        for provider in providers {
            let items: Vec<ModelMenuItem> = self
                .options
                .models
                .iter()
                .filter(|model| model.provider_id == provider)
                .map(to_item)
                .collect();
            let title = self
                .options
                .providers
                .iter()
                .find(|profile| profile.id == provider)
                .map(|profile| profile.name.clone())
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| provider.clone());
            sections.push(ModelMenuSection { provider_id: Some(provider), title, items });
        }
        sections
    }

    /// 该模型是否已收藏。
    pub fn is_favorite_model(&self, model_ref: &str) -> bool {
        self.preferences.favorite_models.iter().any(|favorite| favorite == model_ref)
    }

    /// 切换收藏状态并返回切换后的状态（视图同时发出 `ToggleFavoriteModel` 供宿主持久化）。
    pub fn toggle_favorite_model(&mut self, model_ref: &str) -> bool {
        if let Some(index) =
            self.preferences.favorite_models.iter().position(|favorite| favorite == model_ref)
        {
            self.preferences.favorite_models.remove(index);
            false
        } else {
            self.preferences.favorite_models.push(model_ref.to_owned());
            true
        }
    }

    /// 模型菜单内的推理强度滑条档位（含“默认”，可选档位来自 `available_thinking_levels`）。
    pub fn thinking_slider(&self) -> Vec<ThinkingLevelView> {
        self.thinking_options()
            .into_iter()
            .map(|(value, label)| ThinkingLevelView {
                selected: self.selected_thinking == value,
                value,
                label,
            })
            .collect()
    }

    /// 模型按钮摘要（模型名 · 思考档位）。
    pub fn model_button_label(&self) -> String {
        format!("{} · {}", self.selected_model_label(), self.selected_thinking_label())
    }

    // -------------------------------------------------------------------
    // 上下文圆环与面板
    // -------------------------------------------------------------------

    /// 设置/清除上下文用量视图；清空时同时关闭面板。
    pub fn set_context_usage(&mut self, usage: Option<ContextUsageView>) {
        if usage.is_none() {
            self.context_panel_open = false;
            self.context_panel_more_open = false;
        }
        self.context_usage = usage;
    }

    /// Builder 形式设置上下文用量视图。
    pub fn with_context_usage(mut self, usage: ContextUsageView) -> Self {
        self.set_context_usage(Some(usage));
        self
    }

    /// 当前上下文视图（空态返回全 `None` 的默认值，不填假数）。
    pub fn context_view(&self) -> ContextUsageView {
        self.context_usage.clone().unwrap_or_default()
    }

    /// 是否有可用上下文数据。
    pub fn has_context_data(&self) -> bool {
        self.context_usage.as_ref().is_some_and(ContextUsageView::has_data)
    }

    /// 切换上下文面板（展开时关闭其他菜单）。
    pub fn toggle_context_panel(&mut self) {
        self.context_panel_open = !self.context_panel_open;
        if self.context_panel_open {
            self.open_menu = None;
            self.goal_editor_open = false;
        } else {
            self.context_panel_more_open = false;
        }
    }

    /// 关闭上下文面板。
    pub fn close_context_panel(&mut self) {
        self.context_panel_open = false;
        self.context_panel_more_open = false;
    }

    /// 切换上下文面板二级标签。
    pub fn set_context_panel_tab(&mut self, tab: ContextPanelTab) {
        self.context_panel_tab = tab;
    }

    /// 切换上下文面板“更多”指标展开状态。
    pub fn toggle_context_panel_more(&mut self) {
        self.context_panel_more_open = !self.context_panel_more_open;
    }

    /// 上下文面板“更多”指标是否展开。
    pub fn context_panel_more_open(&self) -> bool {
        self.context_panel_more_open
    }

    /// 圆环按钮渲染数据（无数据时为灰色空心圆与“上下文用量未知”）。
    pub fn context_ring(&self, theme: &Theme) -> ContextRingView {
        self.context_view().ring_view(theme)
    }

    // -------------------------------------------------------------------
    // 目标条
    // -------------------------------------------------------------------

    /// 设置/清除目标条状态（由宿主根据后端 Goal 状态回写）。
    pub fn set_goal(&mut self, goal: Option<GoalUiState>) {
        self.goal = goal;
    }

    /// Builder 形式设置目标条。
    pub fn with_goal(mut self, goal: GoalUiState) -> Self {
        self.goal = Some(goal);
        self
    }

    /// 打开目标编辑框（编辑用当前目标文本预填；无目标则空白新建）。
    pub fn open_goal_editor(&mut self) {
        self.goal_editor_text = self.goal.as_ref().map(|goal| goal.text.clone()).unwrap_or_default();
        self.goal_editor_open = true;
        self.open_menu = None;
        self.context_panel_open = false;
    }

    /// 关闭目标编辑框（保留草稿文本）。
    pub fn close_goal_editor(&mut self) {
        self.goal_editor_open = false;
    }

    /// 更新目标编辑框草稿。
    pub fn set_goal_editor_text(&mut self, text: impl Into<String>) {
        self.goal_editor_text = text.into();
    }

    /// 提交目标编辑框：有目标→Edit，无目标→Create；空文本不提交。
    /// 只返回事件，不本地伪造后端状态。
    pub fn goal_editor_submit(&mut self) -> Option<ChatViewEvent> {
        let text = self.goal_editor_text.trim().to_owned();
        if text.is_empty() {
            return None;
        }
        let action = if self.goal.is_some() { GoalActionUi::Edit(text) } else { GoalActionUi::Create(text) };
        self.goal_editor_open = false;
        Some(self.goal_action_event(action))
    }

    /// 构造目标动作事件。
    pub fn goal_action_event(&self, action: GoalActionUi) -> ChatViewEvent {
        ChatViewEvent::GoalAction { conversation_id: self.conversation_id.clone(), action }
    }

    /// 目标条动作（暂停/继续/清空/编辑入口）对应的动作；当前阶段适用与否。
    pub fn goal_toggle_action(&self) -> Option<GoalActionUi> {
        let goal = self.goal.as_ref()?;
        match goal.phase {
            GoalPhaseUi::Active => Some(GoalActionUi::Pause),
            GoalPhaseUi::Paused | GoalPhaseUi::Blocked => Some(GoalActionUi::Resume),
            GoalPhaseUi::Complete => None,
        }
    }

    // -------------------------------------------------------------------
    // 回退导航
    // -------------------------------------------------------------------

    /// 设置回退状态（仍在 entries 中但已回退的条目 + 未加载暗刻度轮次）。
    pub fn set_rewind_state(&mut self, state: RewindStateView) {
        self.rewind = state;
    }

    /// Builder 形式设置回退状态。
    pub fn with_rewind_state(mut self, state: RewindStateView) -> Self {
        self.rewind = state;
        self
    }

    /// 由 entries（按用户消息分轮）与 reap 状态推导左侧轮次刻度。
    pub fn round_ticks(&self) -> Vec<RoundTick> {
        let mut ticks: Vec<RoundTick> = Vec::new();
        let mut current: Option<RoundTick> = None;
        for entry in &self.entries {
            match entry {
                TranscriptEntry::User { id, .. } => {
                    if let Some(tick) = current.take() {
                        ticks.push(tick);
                    }
                    let reverted = self.rewind.reverted_entry_ids.iter().any(|entry_id| entry_id == id);
                    current = Some(RoundTick {
                        round_index: ticks.len() as u32,
                        entry_id: id.clone(),
                        step_count: 0,
                        reached: !reverted,
                        reverted,
                    });
                }
                _ => {
                    if let Some(tick) = current.as_mut() {
                        tick.step_count += 1;
                    }
                }
            }
        }
        if let Some(tick) = current.take() {
            ticks.push(tick);
        }
        for ghost in &self.rewind.ghost_rounds {
            if ticks
                .iter()
                .any(|tick| tick.entry_id == ghost.entry_id || tick.round_index == ghost.round_index)
            {
                continue;
            }
            ticks.push(RoundTick {
                round_index: ghost.round_index,
                entry_id: ghost.entry_id.clone(),
                step_count: ghost.step_count,
                reached: false,
                reverted: true,
            });
        }
        ticks.sort_by_key(|tick| tick.round_index);
        ticks
    }

    /// 点击轮次刻度：记录高亮轮次并返回对应条目下标（未加载暗刻度返回 `None`）。
    pub fn select_round(&mut self, round_index: u32) -> Option<usize> {
        let ticks = self.round_ticks();
        let tick = ticks.iter().find(|tick| tick.round_index == round_index)?;
        self.active_round = Some(round_index);
        self.entries.iter().position(|entry| entry.id() == tick.entry_id)
    }

    /// 点击刻度时要发出的视图事件。
    pub fn round_selected_event(&self, tick: &RoundTick) -> ChatViewEvent {
        ChatViewEvent::RoundSelected {
            round_index: tick.round_index,
            entry_id: tick.entry_id.clone(),
            reverted: tick.reverted,
        }
    }

    /// 某轮刻度的用户消息原文（用于左侧时间轴悬停预览）。
    pub fn round_user_message(&self, entry_id: &str) -> Option<&str> {
        self.entries.iter().find_map(|entry| match entry {
            TranscriptEntry::User { id, text, .. } if id == entry_id => Some(text.as_str()),
            _ => None,
        })
    }

    /// 用户消息“回退到此消息”要发出的事件（`mode = None` 由宿主决定/确认）。
    pub fn rewind_request_event(&self, entry_id: &str) -> ChatViewEvent {
        ChatViewEvent::RequestRewind { entry_id: entry_id.to_owned(), mode: None }
    }
}
