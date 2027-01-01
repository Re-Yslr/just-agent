//! 应用级后台边界：工作区/对话、设置摘要、工作流地图与真实工作流运行的统一后台队列。
//!
//! GPUI 根视图只做 `submit` 入队与消费 `AppNotice`；所有 SQLite/store/文件系统/插件/工作流引擎
//! 调用都在本模块的专用线程执行。工作流引擎本身不是 `Send`，因此由 `workflow` 模块的专用 runner
//! 线程独占；暂停/停止与取消会话由后台 worker 直接调用引擎快照，不等待长 Agent 回合结束。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use just_catalog::{Catalog, CatalogSnapshot, CatalogWatcher};
use just_chat_ui::composer::{ComposerSkill, ComposerSources, FileCandidate};
use just_contracts::{
    ContextUsage, ConversationMeta, GoalView, PermissionPreset, PromptMode, RewindMode, RewindPreview,
    RewindResult, RewindState, SendMode, TurnOutcome, Workspace,
};
use just_flow_core::{
    ConversationId, EdgeId, FlowEdge, FlowNode, GraphDiagnostic, LoaderConfig, NodeId, NodeKind,
    NodeRunStatus, NodeTypeId, NodeTypeRegistry, Point, PortDataType, PortRef, RunId, RunStatus,
    ServiceError, WorkflowDocument, apply_schema_defaults, validate_graph_with_types, validate_params,
};
use just_flow_engine::{Engine, RunProjection, SystemClock};
use just_flow_ui::{ConversationOption, ConversationSettingsOption, EdgeRunStatus, RunOverlay};
use just_runtime::RuntimeHost;
use just_session::{
    EntryStatus, InteractionResponse, NoticeLevel, SessionEvent, SessionEventKind, SessionOrchestrator,
    ToolStatus, TranscriptEntry,
};
use just_settings::ApprovalAnswer;
use just_settings_ui::{
    AppearanceMode, Density, FontSize, Language, NotificationSound, NotificationTiming,
    NotificationUiPreferences, PersonalizationPreferences, SendModeUi, SettingsUiPreferences,
    StartupBehavior,
};
use just_store::SqliteStore;
use just_subagents::{SubagentManager, SubagentsSnapshot};
use just_workbench::task_timeline::{TaskTimelineService, TimelineChanged, TimelineView};
use just_workbench::{
    Task, TaskService, TimelineActivity, TimelineCounts, TimelineDetails, TimelineEntry, TimelineEventInput,
    TimelinePhase, TimelineStatus, project_timeline,
};
use serde::{Deserialize, Serialize};

use crate::file_index::WorkspaceFileIndex;
use crate::runtime_wiring::save_pwsh7_path;
use crate::workflow::{RunnerNotice, WorkflowRuntime};

pub const UI_PREFERENCES_KEY: &str = "just-app.ui.preferences";

/// 设置页使用的只读模型摘要（由后台线程读取并缓存）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSummary {
    pub name: String,
    pub model_id: String,
    pub enabled: bool,
}

/// 设置页使用的提示词预设摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptPresetSummary {
    pub id: String,
    pub name: String,
    pub mode_label_zh: String,
    pub is_builtin: bool,
}

/// 设置页所需的只读数据摘要（不在 render 中访问 store/settings）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SettingsSummary {
    pub default_permission: PermissionPreset,
    pub provider_count: usize,
    pub models: Vec<ModelSummary>,
    pub prompt_presets: Vec<PromptPresetSummary>,
    /// 无工作区上下文下解析出的默认 Agent 预设（全局默认 > Just 默认）。
    pub resolved_default_prompt_preset_id: Option<String>,
    pub load_error: Option<String>,
}

/// 可持久化的界面偏好投影（对应 just-settings-ui 的 `SettingsUiPreferences` 全部字段 +
/// 应用自有偏好：收藏模型、工作区折叠状态、上次选中工作区/会话）。所有字段带 serde 默认，
/// 旧版本存储（仅外观/语言/启动/密度）可无损读取。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPreferencesSnapshot {
    pub appearance: String,
    pub font_size: String,
    pub reduce_motion: bool,
    pub language: String,
    pub startup: String,
    pub density: String,
    /// 默认发送模式：`steer`（引导，默认）或 `queue`（排队）。
    pub default_send_mode: String,
    /// 时间线默认展开。
    pub timeline_default_expanded: bool,
    /// 关闭主窗口时最小化到系统托盘（默认开启）。
    pub minimize_to_tray: bool,
    /// 左下角个性签名。
    pub signature: String,
    pub enter_for_newline: bool,
    pub smart_list_continuation: bool,
    pub fullscreen_composer: bool,
    /// 旧版本默认开启全屏输入栏；读取到没有该标记的旧存储时关闭一次全屏输入栏，
    /// 之后是否全屏完全由设置页里的显式选择决定。
    pub fullscreen_composer_migrated_v2: bool,
    pub prompt_polish: bool,
    pub smooth_streaming: bool,
    pub codex_reasoning_slider: bool,
    pub model_group_favorites: bool,
    /// 上下文自动压缩开关（默认开启）。
    pub auto_compaction: bool,
    /// 上下文自动压缩阈值（占上下文窗口百分比，默认 80）。
    pub compaction_threshold: u8,
    /// 通知偏好（与设置页同一结构；旧存储缺字段时回落用户 DSH 默认）。
    pub notifications: NotificationUiPreferences,
    /// 收藏的模型引用（`ModelSpec.id`），供 ChatPreferences 使用。
    pub favorite_models: Vec<String>,
    /// 侧栏折叠的工作区 id 列表。
    pub collapsed_workspaces: Vec<String>,
    /// 上次选中的工作区/会话（启动恢复用）。
    pub last_selected_workspace_id: Option<String>,
    pub last_selected_conversation_id: Option<String>,
    /// 右侧会话/审阅面板是否展开（默认收起，保持旧行为）。
    pub review_open: bool,
    /// 右侧当前标签页 id：session / review / files / timeline / sidechat。
    pub review_tab: String,
    /// 右侧面板宽度（应用时 clamp 280..640，默认 336）。
    pub review_width: f32,
}

impl Default for UiPreferencesSnapshot {
    fn default() -> Self {
        let mut snapshot = Self {
            appearance: String::new(),
            font_size: String::new(),
            reduce_motion: false,
            language: String::new(),
            startup: String::new(),
            density: String::new(),
            default_send_mode: "steer".to_owned(),
            timeline_default_expanded: true,
            minimize_to_tray: true,
            signature: String::new(),
            enter_for_newline: true,
            smart_list_continuation: true,
            fullscreen_composer: false,
            fullscreen_composer_migrated_v2: true,
            prompt_polish: true,
            smooth_streaming: true,
            codex_reasoning_slider: true,
            model_group_favorites: true,
            auto_compaction: true,
            compaction_threshold: 80,
            notifications: NotificationUiPreferences::default(),
            favorite_models: Vec::new(),
            collapsed_workspaces: Vec::new(),
            last_selected_workspace_id: None,
            last_selected_conversation_id: None,
            review_open: false,
            review_tab: "session".to_owned(),
            review_width: 336.0,
        };
        snapshot.apply_settings_ui(&SettingsUiPreferences::default());
        // 新版默认使用普通输入栏，不再让输入框占满整个对话区。
        snapshot.fullscreen_composer = false;
        snapshot
    }
}

impl UiPreferencesSnapshot {
    /// 从 SQLite app_settings 读取；缺失/损坏时回退到产品默认（暗色、默认动效）。
    pub fn load(store: &SqliteStore) -> Self {
        let raw =
            store.get_app_setting_optional(UI_PREFERENCES_KEY).ok().flatten().map(|setting| setting.value);
        Self::parse_stored_json(raw.as_deref())
    }

    fn parse_stored_json(raw: Option<&str>) -> Self {
        let Some(raw) = raw else {
            return Self::default();
        };
        // 容器级 serde(default) 会把旧存储缺失的 migrated 字段填成 true，
        // 因此必须先检查原始 JSON 是否真的写入了迁移标记。
        let marker_present = serde_json::from_str::<serde_json::Value>(raw)
            .ok()
            .and_then(|value| {
                value.get("fullscreen_composer_migrated_v2").and_then(serde_json::Value::as_bool)
            })
            .unwrap_or(false);
        let mut snapshot = serde_json::from_str::<Self>(raw).unwrap_or_default();
        if !marker_present {
            snapshot.fullscreen_composer = false;
            snapshot.fullscreen_composer_migrated_v2 = true;
        }
        if !snapshot.fullscreen_composer_migrated_v2 {
            snapshot.fullscreen_composer = false;
            snapshot.fullscreen_composer_migrated_v2 = true;
        }
        snapshot
    }

    /// 写入 SQLite app_settings；失败返回中文可读错误。
    pub fn save(&self, store: &SqliteStore) -> Result<(), String> {
        let value = serde_json::to_string(self).map_err(|err| format!("序列化界面偏好失败：{err}"))?;
        store
            .set_app_setting(UI_PREFERENCES_KEY, &value)
            .map(|_| ())
            .map_err(|err| format!("保存界面偏好失败：{}", err.message()))
    }

    /// 转为设置页的强类型偏好。
    pub fn to_settings_ui(&self) -> SettingsUiPreferences {
        let mut preferences = SettingsUiPreferences::default();
        preferences.appearance.mode = match self.appearance.as_str() {
            "light" => AppearanceMode::Light,
            "dark" => AppearanceMode::Dark,
            "follow_system" => AppearanceMode::FollowSystem,
            _ => AppearanceMode::Dark,
        };
        preferences.appearance.font_size = match self.font_size.as_str() {
            "small" => FontSize::Small,
            "medium" => FontSize::Medium,
            "large" => FontSize::Large,
            _ => FontSize::Medium,
        };
        preferences.appearance.reduce_motion = self.reduce_motion;
        preferences.appearance.timeline_default_expanded = self.timeline_default_expanded;
        preferences.general.language = match self.language.as_str() {
            "simplified_chinese" => Language::SimplifiedChinese,
            _ => Language::SimplifiedChinese,
        };
        preferences.general.startup = match self.startup.as_str() {
            "restore_last_session" => StartupBehavior::RestoreLastSession,
            "new_conversation" => StartupBehavior::NewConversation,
            _ => StartupBehavior::RestoreLastSession,
        };
        preferences.general.density = match self.density.as_str() {
            "compact" => Density::Compact,
            "comfortable" => Density::Comfortable,
            "spacious" => Density::Spacious,
            _ => Density::Comfortable,
        };
        preferences.general.default_send_mode = match self.default_send_mode.as_str() {
            "queue" => SendModeUi::Queue,
            _ => SendModeUi::Steer,
        };
        preferences.general.minimize_to_tray = self.minimize_to_tray;
        preferences.general.auto_compaction = self.auto_compaction;
        preferences.general.compaction_threshold = self.compaction_threshold.clamp(10, 95);
        preferences.personalization = PersonalizationPreferences {
            signature: self.signature.clone(),
            enter_for_newline: self.enter_for_newline,
            smart_list_continuation: self.smart_list_continuation,
            fullscreen_composer: self.fullscreen_composer,
            prompt_polish: self.prompt_polish,
            smooth_streaming: self.smooth_streaming,
            codex_reasoning_slider: self.codex_reasoning_slider,
            model_group_favorites: self.model_group_favorites,
        };
        preferences.notifications = self.notifications.clone().with_clamped_volume();
        preferences
    }

    /// 把设置页偏好写回投影（保留应用自有字段：收藏、折叠、上次选中）。
    pub fn apply_settings_ui(&mut self, preferences: &SettingsUiPreferences) {
        self.appearance = match preferences.appearance.mode {
            AppearanceMode::Light => "light",
            AppearanceMode::Dark => "dark",
            AppearanceMode::FollowSystem => "follow_system",
        }
        .to_owned();
        self.font_size = match preferences.appearance.font_size {
            FontSize::Small => "small",
            FontSize::Medium => "medium",
            FontSize::Large => "large",
        }
        .to_owned();
        self.reduce_motion = preferences.appearance.reduce_motion;
        self.timeline_default_expanded = preferences.appearance.timeline_default_expanded;
        self.language = match preferences.general.language {
            Language::SimplifiedChinese => "simplified_chinese",
        }
        .to_owned();
        self.startup = match preferences.general.startup {
            StartupBehavior::RestoreLastSession => "restore_last_session",
            StartupBehavior::NewConversation => "new_conversation",
        }
        .to_owned();
        self.density = match preferences.general.density {
            Density::Compact => "compact",
            Density::Comfortable => "comfortable",
            Density::Spacious => "spacious",
        }
        .to_owned();
        self.default_send_mode = match preferences.general.default_send_mode {
            SendModeUi::Steer => "steer",
            SendModeUi::Queue => "queue",
        }
        .to_owned();
        self.minimize_to_tray = preferences.general.minimize_to_tray;
        self.auto_compaction = preferences.general.auto_compaction;
        self.compaction_threshold = preferences.general.compaction_threshold.clamp(10, 95);
        self.signature = preferences.personalization.signature.clone();
        self.enter_for_newline = preferences.personalization.enter_for_newline;
        self.smart_list_continuation = preferences.personalization.smart_list_continuation;
        self.fullscreen_composer = preferences.personalization.fullscreen_composer;
        self.prompt_polish = preferences.personalization.prompt_polish;
        self.smooth_streaming = preferences.personalization.smooth_streaming;
        self.codex_reasoning_slider = preferences.personalization.codex_reasoning_slider;
        self.model_group_favorites = preferences.personalization.model_group_favorites;
        self.notifications = preferences.notifications.clone().with_clamped_volume();
    }

    /// 从设置页偏好转为可持久化投影。
    pub fn from_settings_ui(preferences: &SettingsUiPreferences) -> Self {
        let mut snapshot = Self::default();
        snapshot.apply_settings_ui(preferences);
        snapshot
    }

    /// 当前偏好对应的聊天界面偏好（JA-28 ChatPreferences）。
    pub fn chat_preferences(&self) -> just_chat_ui::ChatPreferences {
        use just_chat_ui::{ChatPreferences, SendModeUi as ChatSendModeUi};
        ChatPreferences::default()
            .with_default_send_mode(match self.default_send_mode.as_str() {
                "queue" => ChatSendModeUi::FollowUp,
                _ => ChatSendModeUi::Steer,
            })
            .with_enter_for_newline(self.enter_for_newline)
            .with_smart_list(self.smart_list_continuation)
            .with_composer_fullscreen(self.fullscreen_composer)
            .with_smooth_stream(self.smooth_streaming && !self.reduce_motion)
            .with_favorite_models(if self.model_group_favorites {
                self.favorite_models.clone()
            } else {
                Vec::new()
            })
            .with_auto_compaction(self.auto_compaction)
            .with_compaction_threshold(self.compaction_threshold)
    }

    /// 当前偏好对应的桌面通知偏好（JA-26 just-desktop）。
    pub fn desktop_notifications(&self) -> just_desktop::NotificationPreferences {
        use just_desktop::{EventPreference, NotificationPreferences, SoundKind, SoundTrigger};
        let notifications = &self.notifications;
        let sound = |kind: NotificationSound| match kind {
            NotificationSound::Alert => SoundKind::Alert,
            NotificationSound::Bell => SoundKind::Bell,
            NotificationSound::Chime => SoundKind::Chime,
            NotificationSound::Fault => SoundKind::Fault,
        };
        NotificationPreferences {
            volume: (notifications.volume / 100.0).clamp(0.0, 1.0),
            system_notifications: notifications.system_notifications,
            taskbar_badge: notifications.taskbar_badge,
            taskbar_flash: notifications.flash_taskbar,
            trigger: match notifications.timing {
                NotificationTiming::Always => SoundTrigger::Always,
                NotificationTiming::BackgroundOnly | NotificationTiming::OtherAppsOnly => {
                    SoundTrigger::WhenUnfocused
                }
            },
            turn_completed: EventPreference {
                enabled: notifications.completed.enabled,
                sound: sound(notifications.completed.sound),
            },
            turn_failed: EventPreference {
                enabled: notifications.failed.enabled,
                sound: sound(notifications.failed.sound),
            },
            approval_requested: EventPreference {
                enabled: notifications.permission_approval.enabled,
                sound: sound(notifications.permission_approval.sound),
            },
            question_asked: EventPreference {
                enabled: notifications.waiting_for_input.enabled,
                sound: sound(notifications.waiting_for_input.sound),
            },
        }
    }

    /// 默认发送模式（后端 SendMode）。
    pub fn send_mode(&self) -> SendMode {
        match self.default_send_mode.as_str() {
            "queue" => SendMode::FollowUp,
            _ => SendMode::Steer,
        }
    }
}

/// 设置页通知试听：按设置页的音效名/音量（0–100）播放真实合成音。
pub fn preview_notification_sound(kind: NotificationSound, volume: f32) {
    let sound = match kind {
        NotificationSound::Alert => just_desktop::SoundKind::Alert,
        NotificationSound::Bell => just_desktop::SoundKind::Bell,
        NotificationSound::Chime => just_desktop::SoundKind::Chime,
        NotificationSound::Fault => just_desktop::SoundKind::Fault,
    };
    let _ = just_desktop::play_sound(sound, (volume / 100.0).clamp(0.0, 1.0));
}

/// 一次完整状态快照（workspaces + 当前过滤工作区的 conversations + 设置摘要 + 界面偏好）。
#[derive(Debug, Clone)]
pub struct AppStateSnapshot {
    pub workspaces: Vec<Workspace>,
    /// 当前选中工作区的对话（向后兼容字段）。
    pub conversations: Vec<ConversationMeta>,
    /// 全部主对话（含归档与所有工作区），侧栏分组与已归档列表使用。
    pub all_conversations: Vec<ConversationMeta>,
    /// 该 conversations 列表对应的工作区过滤；None 表示未选工作区。
    pub selected_workspace_id: Option<String>,
    pub settings: SettingsSummary,
    /// 已持久化的界面偏好（设置页/主题/减弱动效/通知/个性化）。
    pub ui_preferences: UiPreferencesSnapshot,
}

/// 工作流地图与当前 Run 的一体化投影，由后台线程组装后发给根视图。
#[derive(Debug, Clone)]
pub struct WorkflowSnapshot {
    pub workspace_id: String,
    pub document: WorkflowDocument,
    pub revision: u64,
    pub registry: NodeTypeRegistry,
    pub conversation_settings: Vec<ConversationSettingsOption>,
    /// Host-enabled models offered to Judge nodes for this workspace.
    pub judge_models: Vec<just_contracts::ModelSpec>,
    pub available_conversations: Vec<ConversationOption>,
    pub run: Option<RunProjection>,
    pub overlay: RunOverlay,
    /// 仅终态（Completed/Stopped/无 Run）允许编辑地图；Paused/Interrupted 也锁定以保持 Run 快照语义。
    pub editable: bool,
    /// 仅与引擎当前等待项 ID 匹配的真实 pi 交互。
    pub pending_interactions: Vec<just_session::PendingInteraction>,
    /// 完整图校验诊断（允许边编辑边显示，StartRun 时严格阻断）。
    pub validation_diagnostics: Vec<String>,
    /// 插件发现/加载诊断。
    pub plugin_diagnostics: Vec<String>,
    /// 已注册的插件工作流节点类型 id。
    pub plugin_node_types: Vec<String>,
}

/// 当前选中对话的真实任务与时间线数据（来自 SQLite tasks 与会话 TranscriptEntry）。
#[derive(Debug, Clone)]
pub struct WorkbenchSnapshot {
    pub conversation_id: Option<String>,
    pub tasks: Vec<Task>,
    pub timeline: Vec<TimelineEntry>,
    pub load_error: Option<String>,
}

/// 根视图发往后台 worker 的命令（只入队，立即返回）。
#[derive(Debug, Clone)]
pub enum AppCommand {
    /// 切换后台列表过滤的工作区并重新读取列表。
    SelectWorkspace { workspace_id: Option<String> },
    /// 按当前后台过滤工作区重新读取全部状态（含工作流地图）。
    Refresh,
    /// 只重新读取侧栏/会话列表等状态；会话事件触发的刷新不重建工作流地图。
    RefreshState,
    /// 新建工作区（目录存在性校验、显示名回退、信任写入均在后台线程完成）。
    CreateWorkspace { path: String, display_name: String, trusted: bool },
    /// 切换工作区信任状态。
    ToggleWorkspaceTrust { workspace_id: String },
    /// 设置工作区项目目录（JA-25 校验存在/目录/重复）。
    UpdateWorkspaceDirectory { workspace_id: String, path: String },
    /// 设置工作区颜色（#RRGGBB，None 重置）。
    SetWorkspaceColor { workspace_id: String, color: Option<String> },
    /// 设置工作区 Lucide 图标名（None 重置）。
    SetWorkspaceIcon { workspace_id: String, icon: Option<String> },
    /// 重置工作区颜色与图标。
    ResetWorkspaceAppearance { workspace_id: String },
    /// 置顶/取消置顶工作区。
    SetWorkspacePinned { workspace_id: String, pinned: bool },
    /// 仅从 Just Agent 移除工作区注册（不删磁盘文件）。
    DeleteWorkspace { workspace_id: String },
    /// 为指定工作区新建主对话（可选 Agent 预设；None 用默认解析）。
    CreateConversation { workspace_id: String, preset_id: Option<String> },
    /// 无工作区时在数据目录创建 isolated 临时工作区并新建对话。
    CreateTempConversation { preset_id: Option<String> },
    /// 重命名对话（同步更新地图 Agent 节点与分发目标）。
    RenameConversation { conversation_id: String, title: String },
    /// 重命名工作区显示名（不改项目目录路径）。
    RenameWorkspace { workspace_id: String, display_name: String },
    /// 置顶/取消置顶。
    SetConversationPinned { conversation_id: String, pinned: bool },
    /// 归档/取消归档。
    SetConversationArchived { conversation_id: String, archived: bool },
    /// 设置会话未读标记。
    SetConversationUnread { conversation_id: String, unread: bool },
    /// 移动会话到另一个工作区。
    MoveConversation { conversation_id: String, target_workspace_id: String },
    /// 分叉会话（新会话同工作区并选中）。
    ForkConversation { conversation_id: String },
    /// 删除对话（运行中拒绝；否则关闭 pi、清理持久状态并同步地图）。
    DeleteConversation { conversation_id: String },
    /// 地图视图发出的全部宿主意图。
    WorkflowIntent(just_flow_ui::WorkflowIntent),
    /// 启动工作流（图校验失败不建 Run）。
    StartRun { workspace_id: String, instruction: String, max_rounds: Option<u32> },
    /// 请求在安全点暂停当前工作区 Run。
    PauseRun { workspace_id: String },
    /// 立即停止 Run 并取消所有活动 Agent 回合。
    StopRun { workspace_id: String },
    /// 继续 Paused/Interrupted Run。
    ContinueRun { workspace_id: String },
    /// 回答工作流 Agent 的权限审批。
    AnswerWorkflowApproval {
        workspace_id: String,
        run_id: RunId,
        interaction_id: String,
        answer: ApprovalAnswer,
    },
    /// 回答工作流 Agent 的扩展交互对话框。
    AnswerWorkflowInteraction {
        workspace_id: String,
        run_id: RunId,
        interaction_id: String,
        response: InteractionResponse,
    },
    /// 重新读取最新地图/对话/Run（revision 冲突后的显式恢复入口）。
    ReloadWorkflowMap,
    /// 读取某个选中对话的真实任务板与时间线数据。
    LoadWorkbench { conversation_id: Option<String> },
    /// 读取会话的上下文用量、目标与回退状态（真实后端数据）。
    LoadConversationExtras { conversation_id: String },
    /// 运行中按引导/排队发送（真实 send_with_mode）。
    SendWithMode { conversation_id: String, text: String, mode: SendMode },
    /// 提示词润色（真实 pi 隔离会话，简洁档）。
    PolishPrompt { conversation_id: String, text: String },
    /// 导出会话 Markdown（结果回传 UI 写剪贴板）。
    ExportMarkdown { conversation_id: String },
    /// 下载真实 pi 会话日志 JSONL 到下载目录。
    ExportSessionLog { conversation_id: String },
    /// 验证并保存 PowerShell 7 路径设置（空 = 恢复自动检测；失败保留旧值）。
    SetPwsh7Path { path: String },
    /// 重启会话进程（关闭并重开，不删历史/元数据）。
    RestartSessionProcess { conversation_id: String },
    /// 读取新建任务弹窗所需的 Agent 预设与默认解析。
    LoadNewConversationOptions { workspace_id: Option<String> },
    /// 读取真实 Skill/MCP 目录快照。
    LoadCatalog { workspace_id: Option<String> },
    /// 持久化界面偏好快照。
    SaveUiPreferences { snapshot: Box<UiPreferencesSnapshot> },
    /// 应用上下文压缩设置到 pi（阈值换算与运行中进程同步）。
    ApplyCompactionSettings { enabled: bool, threshold_percent: u8 },
    /// 通知后台 UI 当前视图状态（用于未读/提醒时机判断）。
    SetViewState { selected_conversation_id: Option<String>, window_active: bool },
    /// 通知后台主窗口 HWND（桌面通知/任务栏 API 用）。
    SetWindowHandle { hwnd: isize },
    /// Goal 动作（创建/编辑/暂停/恢复/清空）。
    GoalAction { conversation_id: String, action: GoalActionRequest },
    /// 回退预览（只读）。
    RewindPreview { conversation_id: String, entry_id: String, mode: RewindMode },
    /// 确认执行回退。
    RewindExecute { conversation_id: String, entry_id: String, mode: RewindMode },
    /// 读取 composer 菜单所需的技能/模板来源（技能按工作区生效解析）。
    LoadComposerSources { conversation_id: String },
    /// @ 引用文件候选查询（空/目录片段实时列目录，其余用后台全树索引）。
    QueryFileCandidates { request_id: u64, conversation_id: String, query: String },
    /// 重新发布当前会话所在树的子代理快照。
    LoadSubagents { conversation_id: String },
    /// 通知后台线程退出（非阻塞）。
    Shutdown,
}

/// Goal 动作的后台请求（由 app 侧从 ChatView 的 GoalActionUi 转换）。
#[derive(Debug, Clone)]
pub enum GoalActionRequest {
    Create(String),
    Edit(String),
    Pause,
    Resume,
    Clear,
}

/// 后台命令对应的操作类别（用于 UI 决定错误展示位置与成功提示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    LoadState,
    CreateWorkspace,
    UpdateWorkspaceDirectory,
    SetWorkspaceColor,
    SetWorkspaceIcon,
    ResetWorkspaceAppearance,
    PinWorkspace,
    DeleteWorkspace,
    ToggleTrust,
    CreateConversation,
    RenameConversation,
    PinConversation,
    ArchiveConversation,
    UnreadConversation,
    ForkConversation,
    MoveConversation,
    DeleteConversation,
    SendWithMode,
    PolishPrompt,
    ExportMarkdown,
    ExportSessionLog,
    RestartSession,
    GoalAction,
    Rewind,
    LoadCatalog,
    LoadNewConversationOptions,
    SavePreferences,
    SetPwsh7Path,
}

/// 后台 worker 发回根视图的通知。
#[derive(Debug)]
pub enum AppNotice {
    /// 最新完整状态（后台线程读取）。
    State(Box<AppStateSnapshot>),
    /// 当前工作区最新工作流地图 + Run 投影。
    WorkflowState(Box<WorkflowSnapshot>),
    /// 工作流相关中文可读错误（写 error_banner）。
    WorkflowError { message: String },
    /// 工作流相关成功/刷新提示（写 toast）。
    WorkflowInfo { message: String },
    /// 请求根视图切到对话视图并打开指定工作流节点对话。
    OpenConversation { node_id: NodeId, conversation_id: String },
    /// 当前选中对话的真实工作台数据（任务 + 时间线）。
    WorkbenchState(Box<WorkbenchSnapshot>),
    /// 任务时间线快照（TimelineChanged 或 LoadWorkbench 触发）。
    TimelineState {
        /// 对话 id。
        conversation_id: String,
        /// 最新只读视图（失败时为 None）。
        view: Option<Box<TimelineView>>,
        /// 读取失败的中文错误。
        error: Option<String>,
    },
    /// 工作区创建成功：`State` 已在此之前发送，根视图据此选中新工作区并关闭模态。
    WorkspaceCreated { workspace_id: String, display_name: String },
    /// 对话创建成功：`State` 已包含该对话，根视图据此打开 ChatView。
    ConversationCreated { conversation_id: String },
    /// 对话已删除：根视图清理当前选择与聊天视图。
    ConversationDeleted { conversation_id: String },
    /// 对话已分叉：根视图打开新会话并提示。
    ConversationForked { conversation_id: String, message: String },
    /// 工作区已移除注册：根视图据此切换选择。
    WorkspaceDeleted { workspace_id: String },
    /// 管理操作成功（提示消息 + 关闭对应模态）。
    ActionSucceeded { action: AppAction, message: String },
    /// 管理操作失败（中文可读错误；模态类操作写 modal_error，其余写 error_banner）。
    ActionFailed { action: AppAction, message: String },
    /// 会话上下文用量（JA-25 真实数据；None + error 表示暂不可用）。
    ContextUsage { conversation_id: String, usage: Option<Box<ContextUsage>>, error: Option<String> },
    /// 会话目标状态（JA-30 GoalView；None 表示无目标）。
    GoalState { conversation_id: String, goal: Option<Box<GoalView>>, error: Option<String> },
    /// 会话回退状态（已回退条目/幽灵轮次）。
    RewindStateNotice { conversation_id: String, state: Box<RewindState>, error: Option<String> },
    /// 提示词润色结果。
    PolishFinished { conversation_id: String, result: Result<String, String> },
    /// 导出 Markdown 完成（UI 写入剪贴板）。
    MarkdownReady { conversation_id: String, markdown: String },
    /// 会话日志已写入下载目录（完整路径）。
    SessionLogSaved { conversation_id: String, path: String },
    /// 新建任务弹窗的预设列表与默认解析结果。
    NewConversationOptions {
        workspace_id: Option<String>,
        presets: Vec<PromptPresetSummary>,
        resolved_default_id: Option<String>,
    },
    /// 目录快照（Skill/MCP 管理页）。
    CatalogSnapshot { workspace_id: Option<String>, snapshot: Box<CatalogSnapshot>, error: Option<String> },
    /// 回退预览就绪（UI 弹确认模态）。
    RewindPreviewReady {
        conversation_id: String,
        entry_id: String,
        mode: RewindMode,
        preview: Option<Box<RewindPreview>>,
        error: Option<String>,
    },
    /// 回退已执行（UI 回填目标文本并刷新）。
    RewindApplied { conversation_id: String, result: Option<Box<RewindResult>>, error: Option<String> },
    /// 后台按通知偏好触发了桌面提醒（UI 可用于轻提示）。
    AlertRaised { conversation_id: String, title: String, body: String },
    /// 环境页保存 PowerShell 7 路径的结果（成功消息或结构化拒绝原因）。
    EnvironmentChanged { message: Option<String>, error: Option<String> },
    /// composer 文件候选（request_id 用于丢弃过期响应）。
    FileCandidates { request_id: u64, conversation_id: String, candidates: Vec<FileCandidate> },
    /// composer 技能/模板来源（真实目录扫描）。
    ComposerSources {
        conversation_id: String,
        workspace_path: Option<String>,
        sources: Box<ComposerSources>,
        error: Option<String>,
    },
    /// 子代理树快照（按请求/选中的会话发布）。
    SubagentSnapshot { conversation_id: String, snapshot: Box<SubagentsSnapshot> },
}

/// 根视图持有的后台 worker 句柄。`submit` 只做无界 channel send；不阻塞 UI 线程。
pub struct AppBackend {
    commands: Option<Sender<AppCommand>>,
    notices: Receiver<AppNotice>,
}

impl AppBackend {
    /// 启动后台线程并立即返回；初始状态加载在线程内完成并通过 `AppNotice::State` 回填。
    pub fn spawn(orchestrator: SessionOrchestrator, data_dir: PathBuf, plugins_dir: PathBuf) -> Self {
        let catalog = Catalog::new(orchestrator.store().clone(), data_dir.join("skills"))
            .with_default_external_skill_roots();
        let timeline = Arc::new(TaskTimelineService::new(orchestrator.store().clone()));
        Self::spawn_with_catalog_and_runtime(
            orchestrator,
            data_dir,
            plugins_dir,
            catalog,
            None,
            timeline,
            None,
        )
    }

    /// 与 [`Self::spawn`] 相同，但复用宿主传入的 [`Catalog`]（共享 MCP 连接状态与技能根配置）。
    pub fn spawn_with_catalog(
        orchestrator: SessionOrchestrator,
        data_dir: PathBuf,
        plugins_dir: PathBuf,
        catalog: Catalog,
    ) -> Self {
        let timeline = Arc::new(TaskTimelineService::new(orchestrator.store().clone()));
        Self::spawn_with_catalog_and_runtime(
            orchestrator,
            data_dir,
            plugins_dir,
            catalog,
            None,
            timeline,
            None,
        )
    }

    /// 集成入口：共享 Catalog、运行时 Host、时间线服务与子代理管理器。
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_catalog_and_runtime(
        orchestrator: SessionOrchestrator,
        data_dir: PathBuf,
        plugins_dir: PathBuf,
        catalog: Catalog,
        runtime: Option<Arc<RuntimeHost>>,
        timeline: Arc<TaskTimelineService>,
        manager: Option<SubagentManager>,
    ) -> Self {
        let (command_sender, command_receiver) = mpsc::channel::<AppCommand>();
        let (notice_sender, notice_receiver) = mpsc::channel::<AppNotice>();
        let startup_error_sender = notice_sender.clone();
        let timeline_events = timeline.subscribe();
        let spawned = thread::Builder::new().name("just-app-backend".to_owned()).spawn(move || {
            run_backend(
                orchestrator,
                data_dir,
                plugins_dir,
                catalog,
                runtime,
                timeline,
                timeline_events,
                manager,
                command_receiver,
                notice_sender,
            )
        });
        match spawned {
            Ok(_handle) => Self { commands: Some(command_sender), notices: notice_receiver },
            Err(err) => {
                let _ = startup_error_sender.send(AppNotice::ActionFailed {
                    action: AppAction::LoadState,
                    message: format!("启动应用后台线程失败：{err}"),
                });
                Self { commands: None, notices: notice_receiver }
            }
        }
    }

    /// 克隆后台命令发送端（供环境页等独立宿主回调非阻塞提交命令）。
    pub fn command_sender(&self) -> Option<Sender<AppCommand>> {
        self.commands.clone()
    }

    /// 非阻塞入队一条命令；后台线程不可用时立即返回中文错误。
    pub fn submit(&self, command: AppCommand) -> Result<(), String> {
        let Some(sender) = &self.commands else {
            return Err("应用后台线程不可用".to_owned());
        };
        sender.send(command).map_err(|_| "应用后台线程已停止".to_owned())
    }

    /// 非阻塞取出后台通知（GPUI pump 每帧轮询）。
    pub fn try_recv_notice(&self) -> Option<AppNotice> {
        self.notices.try_recv().ok()
    }

    /// 阻塞等待下一条通知（仅供非 UI 的验收/端到端测试使用；GPUI 回调禁止调用）。
    pub fn recv_notice_timeout(&self, timeout: Duration) -> Result<AppNotice, RecvTimeoutError> {
        self.notices.recv_timeout(timeout)
    }

    /// 请求后台线程退出（仅入队，不等待线程结束）。
    pub fn shutdown_nonblocking(&self) {
        let _ = self.submit(AppCommand::Shutdown);
    }
}

const STARTUP_PERMISSION_KEY: &str = "settings.permissions.default";
const COMPUTER_USE_SETTING_KEY: &str = "just-app.computer-use";

#[derive(Debug, Default, Serialize, Deserialize)]
struct StartupComputerUseDefaults {
    state: just_computer::ComputerUseState,
    settings: just_computer::ComputerUseSettings,
}

/// 首次启动时把产品默认值落库，便于验收与后续读取一致：默认 FullAccess、电脑操作关闭且
/// 禁止系统输入。已有用户设置不会被覆盖。
fn ensure_safe_startup_settings(orchestrator: &SessionOrchestrator) {
    let store = orchestrator.store();
    if store.get_app_setting_optional(STARTUP_PERMISSION_KEY).ok().flatten().is_none() {
        let _ = orchestrator.settings().set_default_permission_preset(PermissionPreset::FullAccess);
    }
    if store.get_app_setting_optional(COMPUTER_USE_SETTING_KEY).ok().flatten().is_none() {
        let defaults = StartupComputerUseDefaults::default();
        if let Ok(json) = serde_json::to_string(&defaults) {
            let _ = store.set_app_setting(COMPUTER_USE_SETTING_KEY, &json);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_backend(
    orchestrator: SessionOrchestrator,
    data_dir: PathBuf,
    plugins_dir: PathBuf,
    catalog: Catalog,
    runtime: Option<Arc<RuntimeHost>>,
    timeline: Arc<TaskTimelineService>,
    timeline_events: Receiver<TimelineChanged>,
    manager: Option<SubagentManager>,
    commands: Receiver<AppCommand>,
    notices: Sender<AppNotice>,
) {
    ensure_safe_startup_settings(&orchestrator);
    {
        let preferences = UiPreferencesSnapshot::load(orchestrator.store());
        let _ = orchestrator
            .apply_compaction_settings(preferences.auto_compaction, preferences.compaction_threshold);
    }
    let workflow = WorkflowRuntime::spawn(orchestrator.clone(), &data_dir, &plugins_dir);
    let tasks = TaskService::new(orchestrator.store().clone());
    let manager = manager.unwrap_or_else(|| SubagentManager::with_noop_hooks(orchestrator.clone()));
    let subagent_events = manager.subscribe_changes();
    let events = orchestrator.subscribe();
    let mut context = BackendContext {
        orchestrator,
        catalog,
        tasks,
        timeline,
        timeline_events,
        workflow,
        notices,
        selected_workspace_id: None,
        last_projection: None,
        last_workflow_workspace: None,
        start_pending: false,
        events,
        data_dir,
        window_handle: None,
        selected_conversation_id: None,
        window_active: false,
        alerted_interactions: HashSet::new(),
        notified_turns: HashSet::new(),
        runtime,
        manager,
        subagent_events,
        file_indexes: HashMap::new(),
        catalog_watcher: CatalogWatcher::new(),
        last_catalog_roots_check: Instant::now(),
    };
    context.recover_workflows_after_restart();
    // 启动后台扫描一次全部技能根（全局 + 所有工作区）并写入 DB capability。
    let _ = context.catalog.refresh_all();
    context.reconfigure_catalog_watcher();
    context.publish_state();
    context.refresh_taskbar_badge();
    loop {
        while let Some(notice) = context.workflow.try_recv_notice() {
            context.handle_runner_notice(notice);
        }
        context.drain_session_events();
        context.drain_subagent_events();
        context.drain_timeline_events();
        context.poll_catalog_watcher();
        match commands.recv_timeout(Duration::from_millis(60)) {
            Ok(AppCommand::Shutdown) => break,
            Ok(command) => context.handle_command(command),
            Err(RecvTimeoutError::Timeout) => context.poll_active_projection(),
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    context.manager.shutdown();
    let _ = just_desktop::shutdown_notifications();
    context.workflow.shutdown();
}

struct BackendContext {
    orchestrator: SessionOrchestrator,
    catalog: Catalog,
    tasks: TaskService,
    timeline: Arc<TaskTimelineService>,
    timeline_events: Receiver<TimelineChanged>,
    workflow: WorkflowRuntime,
    notices: Sender<AppNotice>,
    selected_workspace_id: Option<String>,
    last_projection: Option<RunProjection>,
    last_workflow_workspace: Option<String>,
    /// 防止在 runner 尚未写入首个 Run 快照前重复接受启动。
    start_pending: bool,
    /// 全应用会话事件订阅（含未打开会话）：驱动通知/未读/任务栏提醒。
    events: Receiver<SessionEvent>,
    data_dir: PathBuf,
    window_handle: Option<isize>,
    selected_conversation_id: Option<String>,
    window_active: bool,
    /// 已播报过的交互 id（避免同一待回答交互重复提醒）。
    alerted_interactions: HashSet<String>,
    /// 已播报过的回合终态 (conversation, turn, outcome)。
    notified_turns: HashSet<(String, u64, TurnOutcome)>,
    runtime: Option<Arc<RuntimeHost>>,
    /// 子代理管理器（分支内使用 Noop hooks；合并后接 HookRuntime）。
    manager: SubagentManager,
    subagent_events: Receiver<just_subagents::SubagentChanged>,
    /// 每个工作区的文件索引（懒加载）。
    file_indexes: HashMap<String, WorkspaceFileIndex>,
    /// 技能根文件监听（mtime 指纹轮询 + 防抖）。
    catalog_watcher: CatalogWatcher,
    /// 最近一次同步监听根列表的时间（自定义根增删由界面直接写 DB，这里定期对齐）。
    last_catalog_roots_check: Instant,
}

impl BackendContext {
    fn send_notice(&self, notice: AppNotice) {
        let _ = self.notices.send(notice);
    }

    /// 处理 TimelineChanged：重建受影响会话的只读视图并通知 UI（真实服务事件驱动）。
    fn drain_timeline_events(&mut self) {
        let mut changed: Vec<String> = Vec::new();
        while let Ok(event) = self.timeline_events.try_recv() {
            if !changed.contains(&event.conversation_id) {
                changed.push(event.conversation_id);
            }
        }
        for conversation_id in changed {
            self.publish_timeline_state(&conversation_id);
        }
    }

    fn publish_timeline_state(&self, conversation_id: &str) {
        match self.timeline.view(conversation_id) {
            Ok(view) => self.send_notice(AppNotice::TimelineState {
                conversation_id: conversation_id.to_owned(),
                view: Some(Box::new(view)),
                error: None,
            }),
            Err(error) => self.send_notice(AppNotice::TimelineState {
                conversation_id: conversation_id.to_owned(),
                view: None,
                error: Some(error.message().to_owned()),
            }),
        }
    }

    fn reconfigure_catalog_watcher(&mut self) {
        let roots = self.catalog.watched_skill_roots().unwrap_or_default();
        self.catalog_watcher.configure(roots);
    }

    /// 工作区增删/信任/目录变化：重扫全部根、更新监听根，并把选定工作区的新快照推给界面。
    fn after_workspace_catalog_change(&mut self) {
        let _ = self.catalog.refresh_all();
        // 目录（技能/MCP/工作区信任）变化后关闭空闲 pi 进程，下一回合按新绑定重建；进行中的回合不受影响。
        crate::runtime_wiring::invalidate_all_runtime(&self.orchestrator);
        self.reconfigure_catalog_watcher();
        let workspace_id = self.selected_workspace_id.clone();
        if let Ok(snapshot) = self.catalog.snapshot(workspace_id.as_deref()) {
            let _ = self.notices.send(AppNotice::CatalogSnapshot {
                workspace_id,
                snapshot: Box::new(snapshot),
                error: None,
            });
        }
    }

    /// 监听根发生变化（防抖后）：重扫、清孤儿、重建监听基线并推送快照。
    fn poll_catalog_watcher(&mut self) {
        let now = Instant::now();
        if now.duration_since(self.last_catalog_roots_check) >= Duration::from_secs(1) {
            self.last_catalog_roots_check = now;
            let roots = self.catalog.watched_skill_roots().unwrap_or_default();
            if roots != self.catalog_watcher.roots() {
                self.catalog_watcher.configure(roots);
            }
        }
        if !self.catalog_watcher.poll() {
            return;
        }
        self.after_workspace_catalog_change();
    }

    fn workflow_error(&self, message: impl Into<String>) {
        self.send_notice(AppNotice::WorkflowError { message: message.into() });
    }

    fn workflow_info(&self, message: impl Into<String>) {
        self.send_notice(AppNotice::WorkflowInfo { message: message.into() });
    }

    fn fail(&self, action: AppAction, message: String) {
        self.send_notice(AppNotice::ActionFailed { action, message });
    }

    fn conversation_title_of(&self, conversation_id: &str) -> String {
        self.orchestrator
            .get_conversation(conversation_id)
            .map(|meta| {
                let title = meta.title.trim();
                if title.is_empty() { "新对话".to_owned() } else { title.to_owned() }
            })
            .unwrap_or_else(|_| "Just Agent 会话".to_owned())
    }

    fn drain_session_events(&mut self) {
        let mut events = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            events.push(event);
        }
        for event in events {
            self.handle_session_event(event);
        }
    }

    /// 全局会话事件 → 桌面通知/未读/任务栏（覆盖未打开的会话）。
    fn handle_session_event(&mut self, event: SessionEvent) {
        if let SessionEventKind::TurnChanged { turn } = &event.kind {
            if !matches!(turn.outcome, TurnOutcome::Running) {
                self.invalidate_file_index_for_conversation(&event.conversation_id);
            }
        } else if let SessionEventKind::EntryUpserted { entry: TranscriptEntry::ToolCall { status, .. } } =
            &event.kind
        {
            if !matches!(status, ToolStatus::Running) {
                self.invalidate_file_index_for_conversation(&event.conversation_id);
            }
        }
        match &event.kind {
            SessionEventKind::TurnChanged { turn } => {
                let outcome = turn.outcome;
                if !matches!(
                    outcome,
                    TurnOutcome::Completed
                        | TurnOutcome::Failed
                        | TurnOutcome::Interrupted
                        | TurnOutcome::Aborted
                ) {
                    return;
                }
                if !self.notified_turns.insert((event.conversation_id.clone(), turn.turn_id, outcome)) {
                    return;
                }
                let desktop_event = match outcome {
                    TurnOutcome::Completed => Some(just_desktop::DesktopEvent::TurnCompleted),
                    TurnOutcome::Failed | TurnOutcome::Interrupted => {
                        Some(just_desktop::DesktopEvent::TurnFailed)
                    }
                    // 用户主动停止（Aborted）不发出桌面提醒。
                    _ => None,
                };
                if let Some(desktop_event) = desktop_event {
                    let title = self.conversation_title_of(&event.conversation_id);
                    let body = match outcome {
                        TurnOutcome::Completed => {
                            let summary =
                                turn.assistant_text.split_whitespace().collect::<Vec<_>>().join(" ");
                            if summary.is_empty() {
                                "已完成".to_owned()
                            } else {
                                format!("已完成：{}", truncate_chars(&summary, 80))
                            }
                        }
                        TurnOutcome::Failed => match turn.error.as_deref() {
                            Some(error) if !error.trim().is_empty() => {
                                format!("出错：{}", truncate_chars(error.trim(), 80))
                            }
                            _ => "出错：回合失败".to_owned(),
                        },
                        _ => "已中断".to_owned(),
                    };
                    self.raise_alert(&event.conversation_id, desktop_event, title, body);
                }
                if matches!(outcome, TurnOutcome::Completed | TurnOutcome::Failed | TurnOutcome::Interrupted)
                {
                    self.mark_unread_if_background(&event.conversation_id);
                }
                self.push_conversation_extras(&event.conversation_id);
            }
            SessionEventKind::InteractionPending { interaction } => {
                if !self.alerted_interactions.insert(interaction.interaction_id.clone()) {
                    return;
                }
                let (desktop_event, body) = if interaction.is_approval() {
                    (
                        just_desktop::DesktopEvent::ApprovalRequested,
                        format!("等待授权：{}", interaction.display_title()),
                    )
                } else {
                    (
                        just_desktop::DesktopEvent::QuestionAsked,
                        format!("等待回答：{}", interaction.display_title()),
                    )
                };
                let title = self.conversation_title_of(&event.conversation_id);
                self.raise_alert(&event.conversation_id, desktop_event, title, body);
                self.mark_unread_if_background(&event.conversation_id);
            }
            SessionEventKind::GoalChanged { .. }
            | SessionEventKind::RewindApplied { .. }
            | SessionEventKind::StatusChanged { .. } => {
                self.push_conversation_extras(&event.conversation_id);
            }
            _ => {}
        }
    }

    /// 后台会话（未选中或窗口不在前台）结束/等待时标记真实未读；当前前台选中会话不标未读。
    fn mark_unread_if_background(&mut self, conversation_id: &str) {
        let visible = self.window_active && self.selected_conversation_id.as_deref() == Some(conversation_id);
        if visible {
            return;
        }
        let unread =
            self.orchestrator.get_conversation(conversation_id).map(|meta| meta.unread).unwrap_or(false);
        if !unread && self.orchestrator.set_conversation_unread(conversation_id, true).is_ok() {
            self.refresh_taskbar_badge();
        }
    }

    fn raise_alert(
        &mut self,
        conversation_id: &str,
        event: just_desktop::DesktopEvent,
        title: String,
        body: String,
    ) {
        let prefs = UiPreferencesSnapshot::load(self.orchestrator.store()).desktop_notifications();
        let state = if self.window_active {
            just_desktop::AppAlertState::Foreground
        } else {
            just_desktop::AppAlertState::BackgroundVisible
        };
        if !prefs.should_alert(event, state) {
            return;
        }
        let _ = just_desktop::play_sound(prefs.event(event).sound, prefs.effective_volume());
        if prefs.system_notifications {
            let _ = just_desktop::notify_system(&title, &body, conversation_id, event);
        }
        if let Some(hwnd) = self.window_handle {
            if prefs.taskbar_flash {
                let _ = just_desktop::flash_window(hwnd, 6);
            }
        }
        self.refresh_taskbar_badge();
        self.send_notice(AppNotice::AlertRaised { conversation_id: conversation_id.to_owned(), title, body });
    }

    /// 任务栏徽标 = 真实未读会话数；窗口在前台或无未读时清除。
    fn refresh_taskbar_badge(&mut self) {
        let Some(hwnd) = self.window_handle else {
            return;
        };
        let prefs = UiPreferencesSnapshot::load(self.orchestrator.store()).desktop_notifications();
        let unread = self
            .orchestrator
            .list_conversations(None)
            .map(|list| list.into_iter().filter(|meta| meta.unread).count() as u32)
            .unwrap_or(0);
        if prefs.taskbar_badge && unread > 0 && !self.window_active {
            let _ = just_desktop::set_taskbar_badge(hwnd, unread);
        } else {
            let _ = just_desktop::clear_taskbar_badge(hwnd);
        }
    }

    /// 重新读取某会话的上下文/目标/回退状态并发给 UI（真实后端数据）。
    fn push_conversation_extras(&self, conversation_id: &str) {
        match self.orchestrator.context_usage(conversation_id) {
            Ok(usage) => self.send_notice(AppNotice::ContextUsage {
                conversation_id: conversation_id.to_owned(),
                usage: Some(Box::new(usage)),
                error: None,
            }),
            Err(err) => self.send_notice(AppNotice::ContextUsage {
                conversation_id: conversation_id.to_owned(),
                usage: None,
                error: Some(format!("读取上下文用量失败：{err}")),
            }),
        }
        match self.orchestrator.goal(conversation_id) {
            Ok(goal) => self.send_notice(AppNotice::GoalState {
                conversation_id: conversation_id.to_owned(),
                goal: goal.map(Box::new),
                error: None,
            }),
            Err(err) => self.send_notice(AppNotice::GoalState {
                conversation_id: conversation_id.to_owned(),
                goal: None,
                error: Some(format!("读取目标失败：{err}")),
            }),
        }
        match self.orchestrator.rewind_state(conversation_id) {
            Ok(state) => self.send_notice(AppNotice::RewindStateNotice {
                conversation_id: conversation_id.to_owned(),
                state: Box::new(state),
                error: None,
            }),
            Err(err) => self.send_notice(AppNotice::RewindStateNotice {
                conversation_id: conversation_id.to_owned(),
                state: Box::new(RewindState::default()),
                error: Some(format!("读取回退状态失败：{err}")),
            }),
        }
    }

    fn temp_engine(&self) -> Engine {
        Engine::with_node_types(
            Box::new(self.orchestrator.store().clone()),
            Box::new(SystemClock),
            self.workflow.node_types().clone(),
        )
    }

    fn reset_projection_cache(&mut self) {
        self.last_projection = None;
        self.last_workflow_workspace = None;
        self.start_pending = false;
    }

    fn recover_workflows_after_restart(&mut self) {
        let workspaces = match self.orchestrator.store().list_workspaces() {
            Ok(list) => list,
            Err(err) => {
                self.workflow_error(format!("读取工作区列表失败：{}", err.message()));
                return;
            }
        };
        for workspace in workspaces {
            if let Ok(Some(_run)) = self.orchestrator.store().active_run(&workspace.id) {
                let mut engine = self.temp_engine();
                if let Err(err) = engine.recover_active_after_restart(&workspace.id) {
                    self.workflow_error(format!(
                        "恢复工作区「{}」的工作流状态失败：{}",
                        workspace.display_name,
                        err.message()
                    ));
                }
            }
        }
    }

    fn handle_runner_notice(&mut self, notice: RunnerNotice) {
        self.start_pending = false;
        match notice {
            RunnerNotice::Projection(projection) => {
                let projection = *projection;
                if self.selected_workspace_id.as_deref() == Some(projection.run.workspace_id.as_str()) {
                    self.publish_workflow_state();
                }
            }
            RunnerNotice::Error { workspace_id, run_id, message } => {
                let selected_affected = workspace_id
                    .as_deref()
                    .zip(self.selected_workspace_id.as_deref())
                    .is_some_and(|(affected, selected)| affected == selected);
                if selected_affected {
                    self.publish_workflow_state();
                }
                let suppressed = run_id
                    .as_ref()
                    .and_then(|id| self.orchestrator.store().load_run(id).ok().flatten())
                    .is_some_and(|run| matches!(run.status, RunStatus::Stopped | RunStatus::Completed));
                if !suppressed {
                    self.workflow_error(message);
                }
            }
        }
    }

    fn publish_state(&mut self) {
        self.publish_state_inner(true);
    }

    /// 只更新侧栏/会话列表等应用状态，不重建工作流地图快照（置顶、归档、未读等地图无关操作）。
    fn publish_state_only(&mut self) {
        self.publish_state_inner(false);
    }

    fn publish_state_inner(&mut self, include_workflow: bool) {
        let workspaces = match self.orchestrator.store().list_workspaces() {
            Ok(list) => list,
            Err(err) => {
                self.fail(AppAction::LoadState, format!("读取工作区列表失败：{}", err.message()));
                Vec::new()
            }
        };
        let all_conversations = match self.orchestrator.list_conversations(None) {
            Ok(list) => list,
            Err(err) => {
                self.fail(AppAction::LoadState, format!("读取对话列表失败：{}", err.message()));
                Vec::new()
            }
        };
        let conversations: Vec<ConversationMeta> = match self.selected_workspace_id.as_deref() {
            Some(workspace_id) => all_conversations
                .iter()
                .filter(|meta| meta.workspace_id.as_deref() == Some(workspace_id))
                .cloned()
                .collect(),
            None => Vec::new(),
        };
        let settings = load_settings_summary(&self.orchestrator);
        let ui_preferences = UiPreferencesSnapshot::load(self.orchestrator.store());
        self.send_notice(AppNotice::State(Box::new(AppStateSnapshot {
            workspaces,
            conversations,
            all_conversations,
            selected_workspace_id: self.selected_workspace_id.clone(),
            settings,
            ui_preferences,
        })));
        if include_workflow {
            self.publish_workflow_state();
        }
    }

    fn publish_workflow_state(&mut self) {
        let Some(workspace_id) = self.selected_workspace_id.clone() else {
            self.last_projection = None;
            self.last_workflow_workspace = None;
            return;
        };
        match self.build_workflow_snapshot(&workspace_id) {
            Ok(snapshot) => {
                self.last_projection = snapshot.run.clone();
                self.last_workflow_workspace = Some(workspace_id);
                self.send_notice(AppNotice::WorkflowState(Box::new(snapshot)));
            }
            Err(message) => self.workflow_error(message),
        }
    }

    fn build_workflow_snapshot(&mut self, workspace_id: &str) -> Result<WorkflowSnapshot, String> {
        let conversations = self
            .orchestrator
            .list_conversations(Some(workspace_id))
            .map_err(|err| format!("读取工作区对话失败：{}", err.message()))?;
        let (document, revision) = self.load_or_sync_map(workspace_id, &conversations)?;
        let registry = self.workflow.node_types().clone();
        // 可用模型只依赖工作区，一次查询供所有绑定会话复用；避免每个会话重复查询
        // 提供商/预设/权限（旧实现按会话调 session_options，会话多时明显卡顿）。
        let workspace_models =
            self.orchestrator.settings().available_models(Some(workspace_id)).unwrap_or_default();
        let conversation_settings = conversations
            .iter()
            .filter_map(|conversation| {
                if document.nodes.iter().any(|node| {
                    matches!(&node.kind, NodeKind::Agent { conversation_id } if conversation_id.as_str() == conversation.id)
                }) {
                    Some(
                        ConversationSettingsOption::new(
                            conversation.id.clone(),
                            workspace_models.clone(),
                        )
                        .with_selection(
                            conversation.model_ref.clone(),
                            conversation.thinking.clone(),
                        ),
                    )
                } else {
                    None
                }
            })
            .collect();
        let available_conversations = conversations
            .iter()
            .map(|conversation| ConversationOption::new(conversation.id.clone(), conversation.title.clone()))
            .collect();
        let run = self.load_run_projection(workspace_id)?;
        let overlay = build_overlay(&document, run.as_ref());
        let editable = !run.as_ref().is_some_and(|projection| projection.run.status.is_active());
        let waiting_ids: HashSet<&str> = run
            .as_ref()
            .map(|projection| {
                projection
                    .waiting_interactions
                    .iter()
                    .map(|waiting| waiting.interaction_id.as_str())
                    .collect()
            })
            .unwrap_or_default();
        let pending_interactions = self
            .workflow
            .bridge()
            .map(|bridge| {
                bridge
                    .pending_interactions()
                    .into_iter()
                    .filter(|interaction| waiting_ids.contains(interaction.interaction_id.as_str()))
                    .collect()
            })
            .unwrap_or_default();
        let validation_diagnostics = validate_graph_with_types(&document, &registry)
            .diagnostics
            .iter()
            .map(|diagnostic| format!("{}：{}", diagnostic.code.as_str(), diagnostic.message))
            .collect();
        Ok(WorkflowSnapshot {
            workspace_id: workspace_id.to_owned(),
            document,
            revision,
            registry,
            conversation_settings,
            judge_models: workspace_models,
            available_conversations,
            run,
            overlay,
            editable,
            pending_interactions,
            validation_diagnostics,
            plugin_diagnostics: self.workflow.plugin_diagnostics().to_vec(),
            plugin_node_types: self.workflow.plugin_node_types(),
        })
    }

    fn build_workbench_snapshot(&self, conversation_id: Option<String>) -> WorkbenchSnapshot {
        let mut tasks = Vec::new();
        let mut timeline = Vec::new();
        let mut load_error: Option<String> = None;
        if let Some(conversation_id) = conversation_id.as_deref() {
            match self.tasks.list(conversation_id) {
                Ok(list) => tasks = list,
                Err(err) => load_error = Some(format!("读取任务失败：{}", err.message())),
            }
            match self.orchestrator.snapshot(conversation_id) {
                Ok(snapshot) => {
                    // 优先用真实 pi 事件经 TimelineProjector 投影（覆盖压缩/上下文注入/技能/
                    // 子智能体等新活动）；缓冲为空（旧会话/从未启动）时回退到快照转录时间线。
                    let raw_events =
                        self.orchestrator.timeline_raw_events(conversation_id).unwrap_or_default();
                    let transcript_timeline = timeline_from_transcript(conversation_id, &snapshot.entries);
                    if raw_events.is_empty() {
                        timeline = transcript_timeline;
                    } else {
                        let inputs: Vec<TimelineEventInput> = raw_events
                            .into_iter()
                            .map(|(at_ms, raw)| TimelineEventInput::from_raw(at_ms, raw))
                            .collect();
                        let projected = project_timeline(conversation_id, &inputs);
                        if projected.is_empty() {
                            timeline = transcript_timeline;
                        } else {
                            // raw 缓冲是有界窗口（旧会话升级时还可能为空）：把早于投影窗口的更早转录历史
                            // 接在前面并按 id 去重，避免旧历史或溢出部分从时间线消失。
                            let earliest =
                                projected.iter().map(|entry| entry.started_at).filter(|at| *at > 0).min();
                            if let Some(earliest) = earliest {
                                let mut seen: HashSet<String> =
                                    projected.iter().map(|entry| entry.id.clone()).collect();
                                let mut merged: Vec<TimelineEntry> = transcript_timeline
                                    .into_iter()
                                    .filter(|entry| {
                                        entry.started_at > 0
                                            && entry.started_at < earliest
                                            && seen.insert(entry.id.clone())
                                    })
                                    .collect();
                                merged.extend(projected);
                                merged.sort_by_key(|entry| entry.started_at);
                                timeline = merged;
                            } else {
                                timeline = projected;
                            }
                        }
                    }
                }
                Err(err) => {
                    let message = format!("读取时间线失败：{}", err.message());
                    load_error = Some(match load_error {
                        Some(existing) => format!("{existing}；{message}"),
                        None => message,
                    });
                }
            }
        }
        WorkbenchSnapshot { conversation_id, tasks, timeline, load_error }
    }

    fn load_run_projection(&self, workspace_id: &str) -> Result<Option<RunProjection>, String> {
        let store = self.orchestrator.store();
        let run_id = match store
            .active_run(workspace_id)
            .map_err(|err| format!("读取活动工作流 Run 失败：{}", err.message()))?
        {
            Some(run) => Some(run.id),
            None => store
                .list_runs_for_workspace(workspace_id)
                .map_err(|err| format!("读取工作流 Run 列表失败：{}", err.message()))?
                .first()
                .map(|run| run.id.clone()),
        };
        let Some(run_id) = run_id else {
            return Ok(None);
        };
        let engine = self.temp_engine();
        match engine.projection(&run_id) {
            Ok(projection) => Ok(Some(projection)),
            Err(err) => {
                if store.active_run(workspace_id).ok().flatten().is_none() {
                    Ok(None)
                } else {
                    Err(format!("读取工作流运行投影失败：{}", err.message()))
                }
            }
        }
    }

    fn poll_active_projection(&mut self) {
        let Some(workspace_id) = self.selected_workspace_id.clone() else {
            return;
        };
        let active = match self.orchestrator.store().active_run(&workspace_id) {
            Ok(Some(run)) => run,
            _ => return,
        };
        if active.status != RunStatus::Running {
            return;
        }
        let engine = self.temp_engine();
        let Ok(current) = engine.projection(&active.id) else {
            return;
        };
        let changed = match &self.last_projection {
            Some(previous) => previous != &current,
            None => true,
        };
        if changed && self.last_workflow_workspace.as_deref() == Some(workspace_id.as_str()) {
            self.publish_workflow_state();
        }
    }

    fn load_or_sync_map(
        &mut self,
        workspace_id: &str,
        conversations: &[ConversationMeta],
    ) -> Result<(WorkflowDocument, u64), String> {
        let mut store = self.orchestrator.store().clone();
        let record = store
            .load_flow_map(workspace_id)
            .map_err(|err| format!("读取工作流地图失败：{}", err.message()))?;
        let (mut document, revision, existed) = match record {
            Some(record) => (record.document, record.revision, true),
            None => (WorkflowDocument::new(), 0, false),
        };
        let mut changed = sync_document_with_conversations(&mut document, conversations);
        changed |= migrate_document_defaults(&mut document);
        if !existed || changed {
            let new_revision = store
                .save_flow_map(workspace_id, revision, &document)
                .map_err(|err| format!("同步工作流地图失败：{}", err.message()))?;
            document.revision = new_revision;
            return Ok((document, new_revision));
        }
        Ok((document, revision))
    }

    fn save_map(&mut self, workspace_id: &str, document: &mut WorkflowDocument) -> Result<u64, String> {
        let mut store = self.orchestrator.store().clone();
        let revision = document.revision;
        match store.save_flow_map(workspace_id, revision, document) {
            Ok(new_revision) => {
                document.revision = new_revision;
                Ok(new_revision)
            }
            Err(err) => {
                if matches!(err, ServiceError::Conflict { .. }) {
                    let message = format!("地图 revision 冲突：已重新加载最新地图，请重新操作（{err}）");
                    self.publish_state();
                    Err(message)
                } else {
                    Err(format!("保存工作流地图失败：{err}"))
                }
            }
        }
    }

    fn handle_command(&mut self, command: AppCommand) {
        match command {
            AppCommand::SelectWorkspace { workspace_id } => {
                self.selected_workspace_id = workspace_id;
                self.reset_projection_cache();
                self.publish_state();
            }
            AppCommand::Refresh => self.publish_state(),
            AppCommand::RefreshState => self.publish_state_only(),
            AppCommand::CreateWorkspace { path, display_name, trusted } => {
                let action = AppAction::CreateWorkspace;
                let raw_path = path.trim();
                if raw_path.is_empty() {
                    self.fail(action, "请选择或输入工作区目录路径".to_owned());
                    return;
                }
                let path_ref = Path::new(raw_path);
                if !path_ref.is_dir() {
                    self.fail(action, format!("目录不存在或不是文件夹：{raw_path}"));
                    return;
                }
                let name = if display_name.trim().is_empty() {
                    path_ref
                        .file_name()
                        .and_then(|name| name.to_str())
                        .filter(|name| !name.trim().is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| raw_path.to_owned())
                } else {
                    display_name.trim().to_owned()
                };
                match self.orchestrator.store().create_workspace(raw_path, &name, trusted) {
                    Ok(workspace) => {
                        self.selected_workspace_id = Some(workspace.id.clone());
                        self.reset_projection_cache();
                        self.after_workspace_catalog_change();
                        let _ = self.notices.send(AppNotice::WorkspaceCreated {
                            workspace_id: workspace.id,
                            display_name: name,
                        });
                        self.publish_state();
                    }
                    Err(err) => self.fail(action, format!("创建工作区失败：{err}")),
                }
            }
            AppCommand::ToggleWorkspaceTrust { workspace_id } => {
                let action = AppAction::ToggleTrust;
                let trusted = match self.orchestrator.store().get_workspace(&workspace_id) {
                    Ok(workspace) => workspace.trusted,
                    Err(err) => {
                        self.fail(action, format!("读取工作区失败：{err}"));
                        return;
                    }
                };
                match self.orchestrator.store().set_workspace_trusted(&workspace_id, !trusted) {
                    Ok(updated) => {
                        self.after_workspace_catalog_change();
                        self.publish_state();
                        let message = format!(
                            "工作区「{}」已{}",
                            updated.display_name,
                            if updated.trusted { "设为信任" } else { "取消信任" }
                        );
                        let _ = self.notices.send(AppNotice::ActionSucceeded { action, message });
                    }
                    Err(err) => self.fail(action, format!("更新工作区信任状态失败：{err}")),
                }
            }
            AppCommand::CreateConversation { workspace_id, preset_id } => {
                let action = AppAction::CreateConversation;
                match self.create_conversation(&workspace_id, preset_id.as_deref()) {
                    Ok(meta) => {
                        self.selected_workspace_id = Some(workspace_id);
                        self.reset_projection_cache();
                        self.publish_state();
                        let _ =
                            self.notices.send(AppNotice::ConversationCreated { conversation_id: meta.id });
                    }
                    Err(message) => self.fail(action, message),
                }
            }
            AppCommand::CreateTempConversation { preset_id } => {
                let action = AppAction::CreateConversation;
                match self.create_temp_conversation(preset_id.as_deref()) {
                    Ok((workspace, meta)) => {
                        self.selected_workspace_id = Some(workspace.id.clone());
                        self.reset_projection_cache();
                        self.after_workspace_catalog_change();
                        let _ = self.notices.send(AppNotice::WorkspaceCreated {
                            workspace_id: workspace.id,
                            display_name: workspace.display_name,
                        });
                        self.publish_state();
                        let _ =
                            self.notices.send(AppNotice::ConversationCreated { conversation_id: meta.id });
                    }
                    Err(message) => self.fail(action, message),
                }
            }
            AppCommand::UpdateWorkspaceDirectory { workspace_id, path } => {
                let action = AppAction::UpdateWorkspaceDirectory;
                match self.orchestrator.update_workspace_directory(&workspace_id, path.trim()) {
                    Ok(updated) => {
                        self.after_workspace_catalog_change();
                        self.publish_state();
                        let _ = self.notices.send(AppNotice::ActionSucceeded {
                            action,
                            message: format!("已更新项目目录：{}", updated.path),
                        });
                    }
                    Err(err) => self.fail(action, format!("设置项目目录失败：{err}")),
                }
            }
            AppCommand::SetWorkspaceColor { workspace_id, color } => {
                let action = AppAction::SetWorkspaceColor;
                match self.orchestrator.set_workspace_color(&workspace_id, color.as_deref()) {
                    Ok(_) => {
                        self.publish_state_only();
                        let message = if color.is_some() {
                            "已更新工作区颜色".to_owned()
                        } else {
                            "已重置工作区颜色".to_owned()
                        };
                        let _ = self.notices.send(AppNotice::ActionSucceeded { action, message });
                    }
                    Err(err) => self.fail(action, format!("设置工作区颜色失败：{err}")),
                }
            }
            AppCommand::SetWorkspaceIcon { workspace_id, icon } => {
                let action = AppAction::SetWorkspaceIcon;
                match self.orchestrator.set_workspace_icon(&workspace_id, icon.as_deref()) {
                    Ok(_) => {
                        self.publish_state_only();
                        let message = if icon.is_some() {
                            "已更新工作区图标".to_owned()
                        } else {
                            "已重置工作区图标".to_owned()
                        };
                        let _ = self.notices.send(AppNotice::ActionSucceeded { action, message });
                    }
                    Err(err) => self.fail(action, format!("设置工作区图标失败：{err}")),
                }
            }
            AppCommand::ResetWorkspaceAppearance { workspace_id } => {
                let action = AppAction::ResetWorkspaceAppearance;
                match self.orchestrator.reset_workspace_appearance(&workspace_id) {
                    Ok(_) => {
                        self.publish_state_only();
                        let _ = self.notices.send(AppNotice::ActionSucceeded {
                            action,
                            message: "已重置工作区外观".to_owned(),
                        });
                    }
                    Err(err) => self.fail(action, format!("重置工作区外观失败：{err}")),
                }
            }
            AppCommand::SetWorkspacePinned { workspace_id, pinned } => {
                let action = AppAction::PinWorkspace;
                match self.orchestrator.store().set_workspace_pinned(&workspace_id, pinned) {
                    Ok(_) => {
                        self.publish_state_only();
                        let message = if pinned { "已置顶工作区" } else { "已取消置顶工作区" };
                        let _ = self
                            .notices
                            .send(AppNotice::ActionSucceeded { action, message: message.to_owned() });
                    }
                    Err(err) => self.fail(action, format!("置顶工作区失败：{err}")),
                }
            }
            AppCommand::DeleteWorkspace { workspace_id } => {
                let action = AppAction::DeleteWorkspace;
                match self.orchestrator.remove_workspace_registration(&workspace_id) {
                    Ok(()) => {
                        if self.selected_workspace_id.as_deref() == Some(workspace_id.as_str()) {
                            self.selected_workspace_id = None;
                        }
                        self.reset_projection_cache();
                        self.after_workspace_catalog_change();
                        self.publish_state();
                        let _ = self.notices.send(AppNotice::WorkspaceDeleted { workspace_id });
                        let _ = self.notices.send(AppNotice::ActionSucceeded {
                            action,
                            message: "已从 Just Agent 移除工作区（未删除磁盘文件）".to_owned(),
                        });
                    }
                    Err(err) => self.fail(action, format!("移除工作区失败：{err}")),
                }
            }
            AppCommand::RenameConversation { conversation_id, title } => {
                let action = AppAction::RenameConversation;
                match self.rename_conversation(&conversation_id, &title) {
                    Ok(()) => {
                        self.publish_state();
                        let _ = self
                            .notices
                            .send(AppNotice::ActionSucceeded {
                                action, message: "已重命名对话".to_owned()
                            });
                    }
                    Err(message) => self.fail(action, message),
                }
            }
            AppCommand::RenameWorkspace { workspace_id, display_name } => {
                let action = AppAction::RenameConversation;
                match self.orchestrator.rename_workspace(&workspace_id, &display_name) {
                    Ok(workspace) => {
                        self.publish_state_only();
                        let _ = self.notices.send(AppNotice::ActionSucceeded {
                            action,
                            message: format!("已重命名工作区「{}」", workspace.display_name),
                        });
                    }
                    Err(err) => self.fail(action, format!("重命名工作区失败：{err}")),
                }
            }
            AppCommand::SetConversationPinned { conversation_id, pinned } => {
                let action = AppAction::PinConversation;
                match self.orchestrator.set_conversation_pinned(&conversation_id, pinned) {
                    Ok(_) => {
                        self.publish_state_only();
                        let message = if pinned { "已置顶对话" } else { "已取消置顶" };
                        let _ = self
                            .notices
                            .send(AppNotice::ActionSucceeded { action, message: message.to_owned() });
                    }
                    Err(err) => self.fail(action, format!("置顶操作失败：{err}")),
                }
            }
            AppCommand::SetConversationArchived { conversation_id, archived } => {
                let action = AppAction::ArchiveConversation;
                match self.orchestrator.set_conversation_archived(&conversation_id, archived) {
                    Ok(_) => {
                        self.publish_state_only();
                        let message = if archived { "已归档对话" } else { "已取消归档" };
                        let _ = self
                            .notices
                            .send(AppNotice::ActionSucceeded { action, message: message.to_owned() });
                    }
                    Err(err) => self.fail(action, format!("归档操作失败：{err}")),
                }
            }
            AppCommand::SetConversationUnread { conversation_id, unread } => {
                let action = AppAction::UnreadConversation;
                match self.orchestrator.set_conversation_unread(&conversation_id, unread) {
                    Ok(_) => {
                        self.publish_state_only();
                        self.refresh_taskbar_badge();
                        let message = if unread { "已标为未读" } else { "已标为已读" };
                        let _ = self
                            .notices
                            .send(AppNotice::ActionSucceeded { action, message: message.to_owned() });
                    }
                    Err(err) => self.fail(action, format!("更新未读状态失败：{err}")),
                }
            }
            AppCommand::MoveConversation { conversation_id, target_workspace_id } => {
                let action = AppAction::MoveConversation;
                match self.orchestrator.move_conversation_to_workspace(&conversation_id, &target_workspace_id)
                {
                    Ok(_) => {
                        self.publish_state();
                        let name = self
                            .orchestrator
                            .store()
                            .get_workspace(&target_workspace_id)
                            .map(|workspace| workspace.display_name)
                            .unwrap_or_else(|_| target_workspace_id.clone());
                        let _ = self.notices.send(AppNotice::ActionSucceeded {
                            action,
                            message: format!("已移动到工作区「{name}」"),
                        });
                    }
                    Err(err) => self.fail(action, format!("移动会话失败：{err}")),
                }
            }
            AppCommand::ForkConversation { conversation_id } => {
                let action = AppAction::ForkConversation;
                match self.orchestrator.fork_conversation(&conversation_id) {
                    Ok(result) => {
                        self.publish_state();
                        let message = match result.note_zh {
                            Some(note) if !note.trim().is_empty() => format!("已分叉会话：{note}"),
                            _ => "已分叉会话".to_owned(),
                        };
                        let _ = self.notices.send(AppNotice::ConversationForked {
                            conversation_id: result.conversation.id.clone(),
                            message,
                        });
                    }
                    Err(err) => self.fail(action, format!("分叉会话失败：{err}")),
                }
            }
            AppCommand::DeleteConversation { conversation_id } => {
                let action = AppAction::DeleteConversation;
                match self.delete_conversation(&conversation_id) {
                    Ok(()) => {
                        self.publish_state();
                        let _ = self.notices.send(AppNotice::ConversationDeleted { conversation_id });
                        let _ = self
                            .notices
                            .send(AppNotice::ActionSucceeded {
                                action, message: "已删除对话".to_owned()
                            });
                    }
                    Err(message) => self.fail(action, message),
                }
            }
            AppCommand::WorkflowIntent(intent) => self.handle_workflow_intent(intent),
            AppCommand::StartRun { workspace_id, instruction, max_rounds } => {
                self.start_run(&workspace_id, instruction, max_rounds);
            }
            AppCommand::PauseRun { workspace_id } => self.pause_run(&workspace_id),
            AppCommand::StopRun { workspace_id } => self.stop_run(&workspace_id),
            AppCommand::ContinueRun { workspace_id } => self.continue_run(&workspace_id),
            AppCommand::AnswerWorkflowApproval { workspace_id, run_id, interaction_id, answer } => {
                let _ = workspace_id;
                if let Err(message) = self.workflow.deliver_approval(run_id, interaction_id, answer) {
                    self.workflow_error(message);
                }
            }
            AppCommand::AnswerWorkflowInteraction { workspace_id, run_id, interaction_id, response } => {
                let _ = workspace_id;
                if let Err(message) = self.workflow.deliver_interaction(run_id, interaction_id, response) {
                    self.workflow_error(message);
                }
            }
            AppCommand::ReloadWorkflowMap => {
                self.reset_projection_cache();
                self.publish_state();
                self.workflow_info("已重新加载最新地图与运行状态");
            }
            AppCommand::LoadWorkbench { conversation_id } => {
                if let Some(id) = conversation_id.as_deref() {
                    self.selected_conversation_id = Some(id.to_owned());
                }
                let snapshot = self.build_workbench_snapshot(conversation_id.clone());
                self.send_notice(AppNotice::WorkbenchState(Box::new(snapshot)));
                if let Some(id) = conversation_id.as_deref() {
                    self.publish_timeline_state(id);
                }
            }
            AppCommand::LoadConversationExtras { conversation_id } => {
                self.push_conversation_extras(&conversation_id);
            }
            AppCommand::LoadComposerSources { conversation_id } => {
                self.load_composer_sources(&conversation_id);
            }
            AppCommand::QueryFileCandidates { request_id, conversation_id, query } => {
                self.query_file_candidates(request_id, &conversation_id, &query);
            }
            AppCommand::LoadSubagents { conversation_id } => {
                self.publish_subagent_snapshot(&conversation_id);
            }
            AppCommand::SendWithMode { conversation_id, text, mode } => {
                let action = AppAction::SendWithMode;
                let trimmed = text.trim().to_owned();
                if trimmed.is_empty() {
                    self.fail(action, "请输入要发送的内容".to_owned());
                    return;
                }
                match self.orchestrator.send_with_mode(&conversation_id, &trimmed, mode) {
                    Ok(receipt) => {
                        let message = format!("已发送（{}）", receipt.disposition.label_zh());
                        let _ = self.notices.send(AppNotice::ActionSucceeded { action, message });
                        self.publish_state();
                    }
                    Err(err) => self.fail(action, format!("发送失败：{err}")),
                }
            }
            AppCommand::PolishPrompt { conversation_id, text } => {
                let result = if text.trim().is_empty() {
                    Err("请输入要润色的内容".to_owned())
                } else {
                    self.orchestrator
                        .polish_prompt(&conversation_id, &text, "concise")
                        .map_err(|err| format!("提示词润色失败：{err}"))
                };
                let _ = self.notices.send(AppNotice::PolishFinished { conversation_id, result });
            }
            AppCommand::ExportMarkdown { conversation_id } => {
                let action = AppAction::ExportMarkdown;
                match self.orchestrator.export_conversation_markdown(&conversation_id) {
                    Ok(markdown) => {
                        let _ = self.notices.send(AppNotice::MarkdownReady { conversation_id, markdown });
                    }
                    Err(err) => self.fail(action, format!("导出 Markdown 失败：{err}")),
                }
            }
            AppCommand::ExportSessionLog { conversation_id } => {
                let action = AppAction::ExportSessionLog;
                match self.orchestrator.export_session_log(&conversation_id) {
                    Ok(export) => match save_session_log(&export.filename, &export.bytes) {
                        Ok(path) => {
                            let _ = self.notices.send(AppNotice::SessionLogSaved { conversation_id, path });
                        }
                        Err(message) => self.fail(action, message),
                    },
                    Err(err) => self.fail(action, format!("下载 Session 日志失败：{err}")),
                }
            }
            AppCommand::RestartSessionProcess { conversation_id } => {
                let action = AppAction::RestartSession;
                let result = self
                    .orchestrator
                    .close_conversation(&conversation_id)
                    .map_err(|err| format!("关闭会话失败：{err}"))
                    .and_then(|()| {
                        self.orchestrator
                            .open_conversation(&conversation_id)
                            .map_err(|err| format!("重新打开会话失败：{err}"))
                            .map(|_| ())
                    });
                match result {
                    Ok(()) => {
                        self.publish_state();
                        let _ = self.notices.send(AppNotice::ActionSucceeded {
                            action,
                            message: "已重启会话进程（历史与元数据保留）".to_owned(),
                        });
                    }
                    Err(message) => self.fail(action, message),
                }
            }
            AppCommand::LoadNewConversationOptions { workspace_id } => {
                match self.orchestrator.new_conversation_options(workspace_id.as_deref()) {
                    Ok(options) => {
                        let presets = options
                            .prompt_presets
                            .into_iter()
                            .map(|preset| PromptPresetSummary {
                                id: preset.id.clone(),
                                name: preset.name,
                                mode_label_zh: match preset.mode {
                                    PromptMode::Append => "追加".to_owned(),
                                    PromptMode::Replace => "整体替换".to_owned(),
                                },
                                is_builtin: preset.is_builtin,
                            })
                            .collect();
                        let _ = self.notices.send(AppNotice::NewConversationOptions {
                            workspace_id,
                            presets,
                            resolved_default_id: Some(options.resolved_default_prompt_preset_id),
                        });
                    }
                    Err(err) => self
                        .fail(AppAction::LoadNewConversationOptions, format!("读取 Agent 预设失败：{err}")),
                }
            }
            AppCommand::LoadCatalog { workspace_id } => {
                let _ = self.catalog.discover_skills(workspace_id.as_deref());
                crate::runtime_wiring::invalidate_all_runtime(&self.orchestrator);
                let result = self
                    .catalog
                    .snapshot(workspace_id.as_deref())
                    .map_err(|err| format!("读取目录失败：{err}"));
                match result {
                    Ok(snapshot) => {
                        let _ = self.notices.send(AppNotice::CatalogSnapshot {
                            workspace_id,
                            snapshot: Box::new(snapshot),
                            error: None,
                        });
                    }
                    Err(message) => {
                        let _ = self.notices.send(AppNotice::CatalogSnapshot {
                            workspace_id,
                            snapshot: Box::new(CatalogSnapshot::default()),
                            error: Some(message),
                        });
                    }
                }
            }
            AppCommand::SaveUiPreferences { snapshot } => match snapshot.save(self.orchestrator.store()) {
                Ok(()) => {
                    let _ = self
                        .orchestrator
                        .apply_compaction_settings(snapshot.auto_compaction, snapshot.compaction_threshold);
                    self.refresh_taskbar_badge();
                    let _ = self.notices.send(AppNotice::ActionSucceeded {
                        action: AppAction::SavePreferences,
                        message: String::new(),
                    });
                }
                Err(message) => self.fail(AppAction::SavePreferences, message),
            },
            AppCommand::ApplyCompactionSettings { enabled, threshold_percent } => {
                if let Err(err) = self.orchestrator.apply_compaction_settings(enabled, threshold_percent) {
                    self.fail(AppAction::SavePreferences, err.message().to_owned());
                }
            }
            AppCommand::SetViewState { selected_conversation_id, window_active } => {
                let became_active = window_active && !self.window_active;
                let selection_changed = self.selected_conversation_id != selected_conversation_id;
                self.selected_conversation_id = selected_conversation_id;
                self.window_active = window_active;
                if selection_changed {
                    self.publish_subagents_for_selected();
                }
                if became_active {
                    if let Some(hwnd) = self.window_handle {
                        let _ = just_desktop::stop_flash_window(hwnd);
                    }
                    self.refresh_taskbar_badge();
                } else if !window_active {
                    self.refresh_taskbar_badge();
                }
            }
            AppCommand::SetWindowHandle { hwnd } => {
                self.window_handle = Some(hwnd);
                self.refresh_taskbar_badge();
            }
            AppCommand::GoalAction { conversation_id, action } => {
                let action_kind = AppAction::GoalAction;
                let result: Result<Option<GoalView>, String> = match self.orchestrator.goal(&conversation_id)
                {
                    Err(err) => Err(format!("读取目标失败：{err}")),
                    Ok(current) => {
                        let missing = || "当前会话还没有目标".to_owned();
                        match action {
                            GoalActionRequest::Create(objective) => {
                                self.orchestrator.create_goal(&conversation_id, &objective, None).map(Some)
                            }
                            GoalActionRequest::Edit(objective) => match current {
                                Some(view) => self
                                    .orchestrator
                                    .edit_goal(&conversation_id, view.goal.revision, Some(&objective), None)
                                    .map(Some),
                                None => Err(ServiceError::not_found(missing())),
                            },
                            GoalActionRequest::Pause => match current {
                                Some(view) => self
                                    .orchestrator
                                    .pause_goal(&conversation_id, view.goal.revision)
                                    .map(Some),
                                None => Err(ServiceError::not_found(missing())),
                            },
                            GoalActionRequest::Resume => match current {
                                Some(view) => self
                                    .orchestrator
                                    .resume_goal(&conversation_id, view.goal.revision)
                                    .map(Some),
                                None => Err(ServiceError::not_found(missing())),
                            },
                            GoalActionRequest::Clear => match current {
                                Some(view) => self
                                    .orchestrator
                                    .clear_goal(&conversation_id, view.goal.revision)
                                    .map(|_| None),
                                None => Err(ServiceError::not_found(missing())),
                            },
                        }
                        .map_err(|err| format!("目标操作失败：{err}"))
                    }
                };
                match result {
                    Ok(goal) => {
                        self.send_notice(AppNotice::GoalState {
                            conversation_id: conversation_id.clone(),
                            goal: goal.map(Box::new),
                            error: None,
                        });
                        let _ = self.notices.send(AppNotice::ActionSucceeded {
                            action: action_kind,
                            message: "已更新目标".to_owned(),
                        });
                        self.publish_state();
                    }
                    Err(message) => {
                        let goal = self.orchestrator.goal(&conversation_id).ok().flatten().map(Box::new);
                        self.send_notice(AppNotice::GoalState {
                            conversation_id,
                            goal,
                            error: Some(message.clone()),
                        });
                        self.fail(action_kind, message);
                    }
                }
            }
            AppCommand::RewindPreview { conversation_id, entry_id, mode } => {
                match self.orchestrator.rewind_preview(&conversation_id, &entry_id, mode) {
                    Ok(preview) => {
                        let _ = self.notices.send(AppNotice::RewindPreviewReady {
                            conversation_id,
                            entry_id,
                            mode,
                            preview: Some(Box::new(preview)),
                            error: None,
                        });
                    }
                    Err(err) => {
                        let _ = self.notices.send(AppNotice::RewindPreviewReady {
                            conversation_id,
                            entry_id,
                            mode,
                            preview: None,
                            error: Some(format!("回退预览失败：{err}")),
                        });
                    }
                }
            }
            AppCommand::RewindExecute { conversation_id, entry_id, mode } => {
                match self.orchestrator.rewind_conversation(&conversation_id, &entry_id, mode) {
                    Ok(result) => {
                        let _ = self.notices.send(AppNotice::RewindApplied {
                            conversation_id: conversation_id.clone(),
                            result: Some(Box::new(result)),
                            error: None,
                        });
                        self.push_conversation_extras(&conversation_id);
                        self.publish_state();
                    }
                    Err(err) => {
                        let _ = self.notices.send(AppNotice::RewindApplied {
                            conversation_id,
                            result: None,
                            error: Some(format!("回退失败：{err}")),
                        });
                    }
                }
            }
            AppCommand::SetPwsh7Path { path } => {
                let result = match &self.runtime {
                    Some(host) => save_pwsh7_path(&self.orchestrator, host, &path),
                    None => Err("运行时尚未初始化，无法保存 PowerShell 7 路径".to_owned()),
                };
                match result {
                    Ok(message) => {
                        self.send_notice(AppNotice::EnvironmentChanged {
                            message: Some(message),
                            error: None,
                        });
                        self.publish_state();
                    }
                    Err(error) => {
                        self.send_notice(AppNotice::EnvironmentChanged { message: None, error: Some(error) });
                    }
                }
            }
            AppCommand::Shutdown => {}
        }
    }

    fn create_conversation(
        &mut self,
        workspace_id: &str,
        preset_id: Option<&str>,
    ) -> Result<ConversationMeta, String> {
        if self
            .orchestrator
            .store()
            .active_run(workspace_id)
            .map_err(|err| format!("读取工作流状态失败：{}", err.message()))?
            .is_some()
        {
            return Err("工作流运行进行中，不能新增对话（会修改只读地图）；请先停止运行".to_owned());
        }
        let conversations = self
            .orchestrator
            .list_conversations(Some(workspace_id))
            .map_err(|err| format!("读取对话列表失败：{err}"))?;
        let (document, _) = self.load_or_sync_map(workspace_id, &conversations)?;
        let title = unique_conversation_title(&conversations, &document);
        self.orchestrator
            .create_conversation_with_preset(Some(workspace_id), &title, preset_id)
            .map_err(|err| format!("新建对话失败：{err}"))
    }

    /// 无工作区/临时工作区开聊：在应用数据目录下创建 isolated 临时工作区并注册（不删用户目录）。
    fn create_temp_conversation(
        &mut self,
        preset_id: Option<&str>,
    ) -> Result<(Workspace, ConversationMeta), String> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0);
        let root = self.data_dir.join("temp-workspaces").join(format!("task-{stamp}"));
        std::fs::create_dir_all(&root).map_err(|err| format!("创建临时工作区目录失败：{err}"))?;
        let path = root.to_string_lossy().into_owned();
        let workspace = self
            .orchestrator
            .store()
            .create_workspace(&path, "临时工作区", false)
            .map_err(|err| format!("注册临时工作区失败：{err}"))?;
        let meta = self
            .orchestrator
            .create_conversation_with_preset(Some(&workspace.id), "新对话", preset_id)
            .map_err(|err| format!("新建临时任务失败：{err}"))?;
        Ok((workspace, meta))
    }

    fn rename_conversation(&mut self, conversation_id: &str, title: &str) -> Result<(), String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("对话标题不能为空".to_owned());
        }
        let all = self.orchestrator.list_conversations(None).map_err(|err| format!("读取对话失败：{err}"))?;
        let Some(meta) = all.into_iter().find(|meta| meta.id == conversation_id) else {
            return Err("找不到要重命名的对话".to_owned());
        };
        let Some(workspace_id) = meta.workspace_id.clone() else {
            self.orchestrator
                .rename_conversation(conversation_id, title)
                .map_err(|err| format!("重命名失败：{err}"))?;
            return Ok(());
        };
        if self
            .orchestrator
            .store()
            .active_run(&workspace_id)
            .map_err(|err| format!("读取工作流状态失败：{}", err.message()))?
            .is_some()
        {
            return Err("工作流运行进行中，不能重命名对话（会同步修改只读地图节点）；请先停止运行".to_owned());
        }
        let conversations = self
            .orchestrator
            .list_conversations(Some(&workspace_id))
            .map_err(|err| format!("读取对话列表失败：{err}"))?;
        let (document, _) = self.load_or_sync_map(&workspace_id, &conversations)?;
        let conflict = document.nodes.iter().any(|node| {
            let bound =
                matches!(&node.kind, NodeKind::Agent { conversation_id: bound } if bound == conversation_id);
            !bound && node.name.trim() == title
        });
        if conflict {
            return Err(format!("已存在同名节点「{title}」，请换一个对话标题"));
        }
        self.orchestrator
            .rename_conversation(conversation_id, title)
            .map_err(|err| format!("重命名失败：{err}"))?;
        let updated = self
            .orchestrator
            .list_conversations(Some(&workspace_id))
            .map_err(|err| format!("读取对话列表失败：{err}"))?;
        self.load_or_sync_map(&workspace_id, &updated)
            .map(|_| ())
            .map_err(|err| format!("对话已重命名，但同步地图失败：{err}"))
    }

    fn delete_conversation(&mut self, conversation_id: &str) -> Result<(), String> {
        let all = self.orchestrator.list_conversations(None).map_err(|err| format!("读取对话失败：{err}"))?;
        let Some(meta) = all.into_iter().find(|meta| meta.id == conversation_id) else {
            return Err("找不到要删除的对话".to_owned());
        };
        if let Some(workspace_id) = meta.workspace_id.as_deref() {
            let active = self
                .orchestrator
                .store()
                .active_run(workspace_id)
                .map_err(|err| format!("读取工作流状态失败：{}", err.message()))?;
            if active.is_some() {
                return Err("工作流运行进行中，不能删除参与对话；请先停止运行".to_owned());
            }
        }
        self.manager.close_descendants(conversation_id);
        self.orchestrator
            .delete_conversation(conversation_id)
            .map_err(|err| format!("删除对话失败：{err}"))?;
        Ok(())
    }

    fn drain_subagent_events(&mut self) {
        let mut changed = false;
        while self.subagent_events.try_recv().is_ok() {
            changed = true;
        }
        if changed {
            self.publish_subagents_for_selected();
        }
    }

    fn publish_subagents_for_selected(&mut self) {
        if let Some(conversation_id) = self.selected_conversation_id.clone() {
            self.publish_subagent_snapshot(&conversation_id);
        }
    }

    fn publish_subagent_snapshot(&mut self, conversation_id: &str) {
        let snapshot = self.manager.snapshot_for(conversation_id);
        self.send_notice(AppNotice::SubagentSnapshot {
            conversation_id: conversation_id.to_owned(),
            snapshot: Box::new(snapshot),
        });
    }

    fn invalidate_file_index_for_conversation(&mut self, conversation_id: &str) {
        if let Ok(meta) = self.orchestrator.get_conversation(conversation_id) {
            if let Some(workspace_id) = meta.workspace_id.as_deref() {
                if let Some(index) = self.file_indexes.get(workspace_id) {
                    index.invalidate();
                }
            }
        }
    }

    fn load_composer_sources(&mut self, conversation_id: &str) {
        let meta = self.orchestrator.get_conversation(conversation_id).ok();
        let workspace_id = meta.as_ref().and_then(|meta| meta.workspace_id.clone());
        let workspace =
            workspace_id.as_deref().and_then(|id| self.orchestrator.store().get_workspace(id).ok());
        let workspace_path = workspace.as_ref().map(|workspace| workspace.path.clone());
        let trusted = workspace.as_ref().is_some_and(|workspace| workspace.trusted);
        let mut skills: Vec<ComposerSkill> = Vec::new();
        let mut error: Option<String> = None;
        match self.catalog.discover_skills(workspace_id.as_deref()) {
            Ok(_) => match self.catalog.runtime_skill_bindings(workspace_id.as_deref()) {
                Ok(bindings) => {
                    // “/” 只列出用户显式可调用且当前生效的技能；模型可调用性由运行时绑定另行约束。
                    for binding in bindings.into_iter().filter(|binding| binding.user_invocable) {
                        if !skills.iter().any(|skill: &ComposerSkill| skill.name == binding.name) {
                            skills
                                .push(ComposerSkill { name: binding.name, description: binding.description });
                        }
                    }
                }
                Err(err) => error = Some(format!("读取技能目录失败：{}", err.message())),
            },
            Err(err) => error = Some(format!("扫描技能目录失败：{}", err.message())),
        }
        skills.sort_by(|left, right| left.name.cmp(&right.name));
        let templates =
            crate::composer_sources::load_templates(workspace_path.as_deref().map(Path::new), trusted);
        self.send_notice(AppNotice::ComposerSources {
            conversation_id: conversation_id.to_owned(),
            workspace_path,
            sources: Box::new(ComposerSources { skills, templates }),
            error,
        });
    }

    fn query_file_candidates(&mut self, request_id: u64, conversation_id: &str, query: &str) {
        let workspace_id =
            self.orchestrator.get_conversation(conversation_id).ok().and_then(|meta| meta.workspace_id);
        let root = workspace_id
            .as_deref()
            .and_then(|id| self.orchestrator.store().get_workspace(id).ok())
            .map(|workspace| workspace.path);
        let (Some(workspace_id), Some(root)) = (workspace_id, root) else {
            self.send_notice(AppNotice::FileCandidates {
                request_id,
                conversation_id: conversation_id.to_owned(),
                candidates: Vec::new(),
            });
            return;
        };
        let index =
            self.file_indexes.entry(workspace_id).or_insert_with(|| WorkspaceFileIndex::new(root)).clone();
        let notices = self.notices.clone();
        let query = query.to_owned();
        let conversation_id = conversation_id.to_owned();
        let _ = thread::Builder::new().name("just-files-query".to_owned()).spawn(move || {
            let candidates = index.query(&query);
            let _ = notices.send(AppNotice::FileCandidates { request_id, conversation_id, candidates });
        });
    }

    fn start_run(&mut self, workspace_id: &str, instruction: String, max_rounds: Option<u32>) {
        if let Some(err) = self.workflow.init_error() {
            self.workflow_error(format!("无法启动工作流：{err}"));
            return;
        }
        if let Some(max_rounds) = max_rounds {
            if max_rounds == 0 {
                self.workflow_error("无法启动工作流：最大轮次必须大于 0");
                return;
            }
        }
        match self.orchestrator.store().active_run(workspace_id) {
            Ok(Some(_)) => {
                self.workflow_error("当前工作区已有活动的工作流运行；请先停止或等待完成");
                return;
            }
            Err(err) => {
                self.workflow_error(format!("读取工作流状态失败：{}", err.message()));
                return;
            }
            Ok(None) => {}
        }
        if self.start_pending {
            self.workflow_error("工作流正在启动，请稍候");
            return;
        }
        let conversations = match self.orchestrator.list_conversations(Some(workspace_id)) {
            Ok(list) => list,
            Err(err) => {
                self.workflow_error(format!("读取对话列表失败：{}", err.message()));
                return;
            }
        };
        let document = match self.load_or_sync_map(workspace_id, &conversations) {
            Ok((document, _)) => document,
            Err(message) => {
                self.workflow_error(message);
                return;
            }
        };
        let report = validate_graph_with_types(&document, self.workflow.node_types());
        if !report.diagnostics.is_empty() {
            let details = report
                .diagnostics
                .iter()
                .map(|diagnostic| diagnostic.message.clone())
                .collect::<Vec<_>>()
                .join("；");
            self.workflow_error(format!("无法启动工作流：工作流图校验失败：{details}"));
            return;
        }
        let workspace_root = match self.orchestrator.store().get_workspace(workspace_id) {
            Ok(workspace) => Some(PathBuf::from(workspace.path)),
            Err(err) => {
                self.workflow_error(format!("读取工作区失败：{}", err.message()));
                return;
            }
        };
        let instruction = instruction.trim();
        let instruction = if instruction.is_empty() {
            "按已制定的计划开始执行".to_owned()
        } else {
            instruction.to_owned()
        };
        match self.workflow.start(workspace_id.to_owned(), instruction, max_rounds, workspace_root) {
            Ok(()) => {
                self.start_pending = true;
                self.publish_workflow_state();
            }
            Err(message) => self.workflow_error(format!("无法启动工作流：{message}")),
        }
    }

    fn pause_run(&mut self, workspace_id: &str) {
        let run = match self.orchestrator.store().active_run(workspace_id) {
            Ok(Some(run)) => run,
            Ok(None) => {
                self.workflow_error("当前工作区没有可暂停的工作流运行");
                return;
            }
            Err(err) => {
                self.workflow_error(format!("读取工作流状态失败：{}", err.message()));
                return;
            }
        };
        let mut engine = self.temp_engine();
        match engine.pause(&run.id) {
            Ok(_) => self.publish_workflow_state(),
            Err(err) => self.workflow_error(format!("暂停工作流失败：{}", err.message())),
        }
    }

    fn stop_run(&mut self, workspace_id: &str) {
        let run = match self.orchestrator.store().active_run(workspace_id) {
            Ok(Some(run)) => run,
            Ok(None) => {
                self.workflow_error("当前工作区没有可停止的工作流运行");
                return;
            }
            Err(err) => {
                self.workflow_error(format!("读取工作流状态失败：{}", err.message()));
                return;
            }
        };
        let mut engine = self.temp_engine();
        if let Err(err) = engine.stop(&run.id) {
            self.workflow_error(format!("停止工作流失败：{}", err.message()));
            return;
        }
        let mut stopped_conversations: Vec<String> = Vec::new();
        if let (Some(bridge), Ok(Some(stopped))) =
            (self.workflow.bridge(), self.orchestrator.store().load_run(&run.id))
        {
            for node in &stopped.snapshot.nodes {
                if let NodeKind::Agent { conversation_id } = &node.kind {
                    let _ = bridge.cancel_conversation(conversation_id);
                    stopped_conversations.push(conversation_id.as_str().to_owned());
                }
            }
        }
        if !stopped_conversations.is_empty() {
            // 给 pi 一点处理 abort 的窗口，然后关闭这些参与对话的运行时并释放子进程；
            // 会话历史仍保留，下次发送时会按需重建 pi 进程。
            std::thread::sleep(Duration::from_millis(80));
            for conversation_id in &stopped_conversations {
                let _ = self.orchestrator.close_conversation(conversation_id);
            }
        }
        self.publish_workflow_state();
        self.workflow_info("工作流已停止，活动 Agent 回合已取消并释放相关子进程");
    }

    fn continue_run(&mut self, workspace_id: &str) {
        let run = match self.orchestrator.store().active_run(workspace_id) {
            Ok(Some(run)) => run,
            Ok(None) => {
                self.workflow_error("当前工作区没有可继续的工作流运行");
                return;
            }
            Err(err) => {
                self.workflow_error(format!("读取工作流状态失败：{}", err.message()));
                return;
            }
        };
        if !matches!(run.status, RunStatus::Paused | RunStatus::Interrupted) {
            self.workflow_error(format!(
                "当前工作流状态为「{}」，只有已暂停或已中断的 Run 可以继续",
                run.status.label_zh()
            ));
            return;
        }
        match self.workflow.continue_run(run.id) {
            Ok(()) => self.publish_workflow_state(),
            Err(message) => self.workflow_error(format!("继续工作流失败：{message}")),
        }
    }

    fn handle_workflow_intent(&mut self, intent: just_flow_ui::WorkflowIntent) {
        use just_flow_ui::WorkflowIntent;
        let Some(workspace_id) = self.selected_workspace_id.clone() else {
            self.workflow_error("请先选择工作区");
            return;
        };
        match &intent {
            WorkflowIntent::Select { .. } | WorkflowIntent::OpenInspector { .. } => return,
            WorkflowIntent::OpenConversation { node_id, conversation_id } => {
                self.send_notice(AppNotice::OpenConversation {
                    node_id: node_id.clone(),
                    conversation_id: conversation_id.as_str().to_owned(),
                });
                return;
            }
            _ => {}
        }
        if self.orchestrator.store().active_run(&workspace_id).ok().flatten().is_some() {
            self.workflow_error("工作流运行进行中，地图为只读；请先停止运行");
            return;
        }
        let conversations = match self.orchestrator.list_conversations(Some(&workspace_id)) {
            Ok(list) => list,
            Err(err) => {
                self.workflow_error(format!("读取对话列表失败：{}", err.message()));
                return;
            }
        };
        let (mut document, _) = match self.load_or_sync_map(&workspace_id, &conversations) {
            Ok(map) => map,
            Err(message) => {
                self.workflow_error(message);
                return;
            }
        };
        let mut dirty_state = false;
        let mut changed_map = true;
        let mut info: Option<String> = None;
        let mut error: Option<String> = None;
        match intent {
            WorkflowIntent::CreateNode { type_id, position, conversation_id } => {
                if !position.x.is_finite() || !position.y.is_finite() {
                    error = Some("节点坐标无效".to_owned());
                } else if let Some(message) = self.apply_create_node(
                    &workspace_id,
                    &conversations,
                    &mut document,
                    type_id,
                    position,
                    conversation_id,
                ) {
                    error = Some(message);
                }
            }
            WorkflowIntent::MoveNode { node_id, position } => {
                if !position.x.is_finite() || !position.y.is_finite() {
                    error = Some("节点坐标无效".to_owned());
                } else if let Some(node) = document.node_mut(&node_id) {
                    node.position = position;
                } else {
                    error = Some("找不到要移动的节点".to_owned());
                }
            }
            WorkflowIntent::MoveNodes { moves } => {
                let mut moved = false;
                for (node_id, position) in moves {
                    if !position.x.is_finite() || !position.y.is_finite() {
                        error = Some("节点坐标无效".to_owned());
                        break;
                    }
                    match document.node_mut(&node_id) {
                        Some(node) if node.position != position => {
                            node.position = position;
                            moved = true;
                        }
                        Some(_) => {}
                        None => {
                            error = Some("找不到要移动的节点".to_owned());
                            break;
                        }
                    }
                }
                if error.is_none() && !moved {
                    changed_map = false;
                }
            }
            WorkflowIntent::ConnectEdge { from, to } => {
                if let Some(message) = apply_connect_edge(&mut document, self.workflow.node_types(), from, to)
                {
                    error = Some(message);
                }
            }
            WorkflowIntent::RenameNode { node_id, name } => {
                let name = name.trim();
                if name.is_empty() {
                    error = Some("节点名称不能为空".to_owned());
                } else if let Some(index) = document.nodes.iter().position(|node| node.id == node_id) {
                    let conflict = document
                        .nodes
                        .iter()
                        .enumerate()
                        .any(|(other_index, node)| other_index != index && node.name.trim() == name);
                    if conflict {
                        error = Some(format!("已存在同名节点「{name}」"));
                    } else if document.nodes[index].name.trim() == name {
                        changed_map = false;
                    } else {
                        let bound = match &document.nodes[index].kind {
                            NodeKind::Agent { conversation_id } => Some(conversation_id.clone()),
                            _ => None,
                        };
                        if let Some(conversation_id) = bound {
                            if let Err(err) = self.orchestrator.rename_conversation(&conversation_id, name) {
                                error = Some(format!("重命名节点对话失败：{err}"));
                            }
                        }
                        if error.is_none() {
                            rename_node_and_references(&mut document, index, name);
                        }
                    }
                } else {
                    error = Some("找不到要重命名的节点".to_owned());
                }
            }
            WorkflowIntent::UpdateNodeConfig { node_id, kind } => {
                if let Some(node) = document.node_mut(&node_id) {
                    if matches!(node.kind, NodeKind::Agent { .. }) || matches!(kind, NodeKind::Agent { .. }) {
                        error = Some("代理节点通过对话绑定管理，不能直接替换节点配置".to_owned());
                    } else {
                        match &kind {
                            NodeKind::Plugin { type_id, params } => {
                                match self.workflow.node_types().get(type_id) {
                                    Some(descriptor) => {
                                        match validate_params(&descriptor.params_schema, params) {
                                            Ok(normalized) => {
                                                node.kind = NodeKind::plugin(type_id.clone(), normalized);
                                            }
                                            Err(diagnostics) => {
                                                error = Some(format!(
                                                    "节点「{}」参数无效：{}",
                                                    node.name,
                                                    diagnostics
                                                        .iter()
                                                        .map(|diagnostic| format!(
                                                            "{}：{}",
                                                            diagnostic.path, diagnostic.message
                                                        ))
                                                        .collect::<Vec<_>>()
                                                        .join("；")
                                                ));
                                            }
                                        }
                                    }
                                    None => {
                                        error = Some(format!("未注册的插件节点类型「{type_id}」"));
                                    }
                                }
                            }
                            _ => node.kind = kind,
                        }
                    }
                } else {
                    error = Some("找不到要更新配置的节点".to_owned());
                }
            }
            WorkflowIntent::BindConversation { node_id, conversation_id } => {
                if let Some(index) = document.nodes.iter().position(|node| node.id == node_id) {
                    if !matches!(document.nodes[index].kind, NodeKind::Agent { .. }) {
                        error = Some("只有代理节点可以绑定对话".to_owned());
                    } else if let Some(conversation) =
                        conversations.iter().find(|meta| meta.id == conversation_id.as_str())
                    {
                        let bound_elsewhere = document.nodes.iter().enumerate().any(|(other_index, node)| {
                            other_index != index
                                && matches!(&node.kind, NodeKind::Agent { conversation_id: bound } if bound == &conversation_id)
                        });
                        let current = match &document.nodes[index].kind {
                            NodeKind::Agent { conversation_id: current } => current.clone(),
                            _ => ConversationId::default(),
                        };
                        if bound_elsewhere {
                            error = Some("该对话已绑定到另一个代理节点".to_owned());
                        } else if !current.is_empty() && current != conversation_id {
                            error = Some("代理节点已绑定其他对话；请先解除绑定".to_owned());
                        } else if current == conversation_id {
                            changed_map = false;
                        } else {
                            let used: HashSet<String> = document
                                .nodes
                                .iter()
                                .enumerate()
                                .filter(|(other_index, _)| *other_index != index)
                                .map(|(_, node)| node.name.trim().to_owned())
                                .collect();
                            let new_name = unique_name(&conversation_title(conversation), &used);
                            document.nodes[index].kind = NodeKind::agent(conversation_id.clone());
                            rename_node_and_references(&mut document, index, &new_name);
                            if document.leader_node_id.is_none() && document.nodes[index].enabled {
                                document.leader_node_id = Some(document.nodes[index].id.clone());
                            }
                        }
                    } else {
                        error = Some("要绑定的对话不存在".to_owned());
                    }
                } else {
                    error = Some("找不到要绑定对话的节点".to_owned());
                }
            }
            WorkflowIntent::SetAgentModel { node_id, conversation_id, model_id } => {
                if let Some(node) = document.node(&node_id) {
                    if let NodeKind::Agent { conversation_id: bound } = &node.kind {
                        if bound != &conversation_id {
                            error = Some("节点与对话绑定不一致，请刷新地图后重试".to_owned());
                        } else {
                            dirty_state = true;
                            changed_map = false;
                            match self.orchestrator.set_model(&conversation_id, model_id.as_deref()) {
                                Ok(_) => {
                                    info = Some(format!("已更新节点「{}」的模型设置", node.name));
                                }
                                Err(err) => {
                                    error = Some(format!("设置节点「{}」模型失败：{err}", node.name));
                                }
                            }
                        }
                    } else {
                        error = Some("只有代理节点可以设置模型".to_owned());
                    }
                } else {
                    error = Some("找不到要设置模型的节点".to_owned());
                }
            }
            WorkflowIntent::SetAgentThinking { node_id, conversation_id, thinking_level } => {
                if let Some(node) = document.node(&node_id) {
                    if let NodeKind::Agent { conversation_id: bound } = &node.kind {
                        if bound != &conversation_id {
                            error = Some("节点与对话绑定不一致，请刷新地图后重试".to_owned());
                        } else {
                            dirty_state = true;
                            changed_map = false;
                            let raw = thinking_level.map(|level| level.as_str());
                            match self.orchestrator.set_thinking(&conversation_id, raw) {
                                Ok(_) => {
                                    info = Some(format!("已更新节点「{}」的思考设置", node.name));
                                }
                                Err(err) => {
                                    error = Some(format!("设置节点「{}」思考失败：{err}", node.name));
                                }
                            }
                        }
                    } else {
                        error = Some("只有代理节点可以设置思考强度".to_owned());
                    }
                } else {
                    error = Some("找不到要设置思考强度的节点".to_owned());
                }
            }
            WorkflowIntent::SetJudgeModel { node_id, model_id } => {
                if let Some(node) = document.node(&node_id) {
                    if let NodeKind::Judge { model_ref, .. } = &node.kind {
                        if model_ref == &model_id {
                            changed_map = false;
                        } else {
                            let validation = match model_id.as_deref() {
                                Some(id) => self
                                    .orchestrator
                                    .settings()
                                    .resolve_model(Some(&workspace_id), Some(id))
                                    .map(|_| ()),
                                None => Ok(()),
                            };
                            match validation {
                                Ok(()) => {
                                    let name = node.name.clone();
                                    if let Some(node) = document.node_mut(&node_id) {
                                        if let NodeKind::Judge { model_ref, .. } = &mut node.kind {
                                            *model_ref = model_id;
                                        }
                                    }
                                    info = Some(format!("已更新判断节点「{name}」的模型设置"));
                                }
                                Err(err) => {
                                    error = Some(format!("设置判断节点「{}」模型失败：{err}", node.name));
                                }
                            }
                        }
                    } else {
                        error = Some("只有判断节点可以设置判断模型".to_owned());
                    }
                } else {
                    error = Some("找不到要设置模型的判断节点".to_owned());
                }
            }
            WorkflowIntent::SetLeader { node_id } => {
                if let Some(node) = document.node(&node_id) {
                    if !node.enabled {
                        error = Some("已屏蔽的节点不能设为首领".to_owned());
                    } else if !matches!(node.kind, NodeKind::Agent { .. }) {
                        error = Some("首领必须是代理节点".to_owned());
                    } else {
                        document.leader_node_id = Some(node_id);
                        info = Some("已切换首领节点".to_owned());
                    }
                } else {
                    error = Some("找不到要设为首领的节点".to_owned());
                }
            }
            WorkflowIntent::SetNodeEnabled { node_id, enabled } => {
                let is_leader = document.leader_node_id.as_ref().is_some_and(|leader| leader == &node_id);
                if !enabled && is_leader {
                    error = Some("首领节点不能屏蔽，请先切换首领".to_owned());
                } else if let Some(node) = document.node_mut(&node_id) {
                    if node.enabled == enabled {
                        changed_map = false;
                    } else {
                        node.enabled = enabled;
                    }
                } else {
                    error = Some("找不到要屏蔽/启用的节点".to_owned());
                }
            }
            WorkflowIntent::DeleteNode { node_id } => {
                if document.leader_node_id.as_ref() == Some(&node_id) {
                    error = Some("首领节点不能删除，请先切换首领".to_owned());
                } else if let Some(index) = document.nodes.iter().position(|node| node.id == node_id) {
                    let removed = document.nodes.remove(index);
                    document.edges.retain(|edge| edge.from.node_id != node_id && edge.to.node_id != node_id);
                    if let NodeKind::Agent { conversation_id } = &removed.kind {
                        if let Err(err) = self.orchestrator.delete_conversation(conversation_id.as_str()) {
                            error = Some(format!("删除代理对话失败：{err}"));
                        }
                    }
                    if document.leader_node_id.is_none() {
                        choose_first_enabled_agent(&mut document);
                    }
                } else {
                    error = Some("找不到要删除的节点".to_owned());
                }
            }
            WorkflowIntent::DeleteNodes { node_ids } => {
                let ids: HashSet<just_flow_core::NodeId> = node_ids.into_iter().collect();
                if document.leader_node_id.as_ref().is_some_and(|leader| ids.contains(leader)) {
                    error = Some("首领节点不能删除；请先从框选中移除首领节点".to_owned());
                } else {
                    let removed: Vec<_> =
                        document.nodes.iter().filter(|node| ids.contains(&node.id)).cloned().collect();
                    if removed.is_empty() {
                        error = Some("找不到要删除的节点".to_owned());
                    } else {
                        document.nodes.retain(|node| !ids.contains(&node.id));
                        document.edges.retain(|edge| {
                            !ids.contains(&edge.from.node_id) && !ids.contains(&edge.to.node_id)
                        });
                        for node in &removed {
                            if let NodeKind::Agent { conversation_id } = &node.kind {
                                if let Err(err) =
                                    self.orchestrator.delete_conversation(conversation_id.as_str())
                                {
                                    error = Some(format!("删除代理对话失败：{err}"));
                                    break;
                                }
                            }
                        }
                        if document.leader_node_id.is_none() {
                            choose_first_enabled_agent(&mut document);
                        }
                    }
                }
            }
            WorkflowIntent::DeleteEdge { edge_id } => {
                let before = document.edges.len();
                document.edges.retain(|edge| edge.id != edge_id);
                if document.edges.len() == before {
                    error = Some("找不到要删除的连接".to_owned());
                }
            }
            WorkflowIntent::Select { .. }
            | WorkflowIntent::OpenInspector { .. }
            | WorkflowIntent::OpenConversation { .. } => {
                changed_map = false;
            }
        }
        if let Some(message) = error {
            self.workflow_error(message);
            return;
        }
        if changed_map {
            if let Err(message) = self.save_map(&workspace_id, &mut document) {
                self.workflow_error(message);
                return;
            }
        }
        if changed_map || dirty_state {
            self.publish_state();
        }
        if let Some(message) = info {
            self.workflow_info(message);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_create_node(
        &mut self,
        workspace_id: &str,
        conversations: &[ConversationMeta],
        document: &mut WorkflowDocument,
        type_id: NodeTypeId,
        position: Point,
        conversation_id: Option<ConversationId>,
    ) -> Option<String> {
        let mut conversations = conversations.to_vec();
        let mut kind = if type_id.as_str() == "agent" {
            let conversation = if let Some(conversation_id) = conversation_id {
                match conversations.iter().find(|meta| meta.id == conversation_id.as_str()) {
                    Some(meta) => meta.clone(),
                    None => return Some("要绑定的对话不存在".to_owned()),
                }
            } else {
                let title = unique_conversation_title(&conversations, document);
                match self.orchestrator.create_conversation(Some(workspace_id), &title) {
                    Ok(meta) => {
                        conversations.push(meta.clone());
                        meta
                    }
                    Err(err) => return Some(format!("新建代理对话失败：{err}")),
                }
            };
            let already_bound = document.nodes.iter().any(|node| {
                matches!(&node.kind, NodeKind::Agent { conversation_id: bound } if bound.as_str() == conversation.id)
            });
            if already_bound {
                return Some(format!("对话「{}」已经绑定到代理节点", conversation.title));
            }
            NodeKind::agent(conversation.id.clone())
        } else {
            if conversation_id.is_some() {
                // non-agent nodes ignore conversation_id; the view only supplies it for agent nodes.
            }
            match create_default_kind(&type_id, self.workflow.node_types()) {
                Some(kind) => kind,
                None => return Some(format!("未知的节点类型「{type_id}」")),
            }
        };
        if let NodeKind::Dispatch { targets } = &mut kind
            && targets.is_empty()
        {
            *targets = document
                .nodes
                .iter()
                .filter(|node| node.enabled && node.kind.is_agent() && !node.name.trim().is_empty())
                .map(|node| node.name.clone())
                .collect();
        }
        let base_name = match &kind {
            NodeKind::Agent { conversation_id } => conversations
                .iter()
                .find(|meta| meta.id == conversation_id.as_str())
                .map(conversation_title)
                .unwrap_or_else(|| "代理".to_owned()),
            _ => self
                .workflow
                .node_types()
                .get(&type_id)
                .map(|descriptor| descriptor.name.clone())
                .unwrap_or_else(|| type_id.as_str().to_owned()),
        };
        let used_names: HashSet<String> =
            document.nodes.iter().map(|node| node.name.trim().to_owned()).collect();
        let name = unique_name(&base_name, &used_names);
        let base_id = format!("{}-{}", type_id.as_str(), document.nodes.len() + 1);
        let id = unique_node_id(&base_id, document);
        let is_agent = kind.is_agent();
        let new_agent_name = is_agent.then(|| name.clone());
        let node = FlowNode::new(id.clone(), name, kind).with_position(position);
        document.nodes.push(node);
        if document.leader_node_id.is_none() && is_agent {
            choose_first_enabled_agent(document);
        }
        if let Some(agent_name) = new_agent_name {
            for existing in &mut document.nodes {
                if let NodeKind::Dispatch { targets } = &mut existing.kind
                    && targets.is_empty()
                {
                    targets.push(agent_name.clone());
                }
            }
        }
        None
    }
}

fn choose_first_enabled_agent(document: &mut WorkflowDocument) {
    let leader = document
        .nodes
        .iter()
        .find(|node| node.enabled && matches!(node.kind, NodeKind::Agent { .. }))
        .map(|node| node.id.clone());
    document.leader_node_id = leader;
}

fn create_default_kind(type_id: &NodeTypeId, registry: &NodeTypeRegistry) -> Option<NodeKind> {
    match type_id.as_str() {
        "agent" => None,
        "loader" => Some(NodeKind::loader(LoaderConfig::prompt(DEFAULT_LOADER_PROMPT))),
        "relay" => Some(NodeKind::relay()),
        "dispatch" => Some(NodeKind::dispatch(Vec::<String>::new())),
        "merge" => Some(NodeKind::merge()),
        "judge" => Some(NodeKind::judge(DEFAULT_JUDGE_CONDITION)),
        _ => {
            let descriptor = registry.get(type_id)?;
            let params = apply_schema_defaults(&descriptor.params_schema, &serde_json::json!({}));
            Some(NodeKind::plugin(type_id.clone(), params))
        }
    }
}

const DEFAULT_LOADER_PROMPT: &str = "请根据任务上下文完成当前任务。";
const DEFAULT_JUDGE_CONDITION: &str = "判断上游结果是否满足任务完成条件。";

/// 修复由旧版默认值创建的空配置，避免一打开地图就出现 Loader/Dispatch 校验错误。
fn migrate_document_defaults(document: &mut WorkflowDocument) -> bool {
    let agent_names: Vec<String> = document
        .nodes
        .iter()
        .filter(|node| node.enabled && node.kind.is_agent() && !node.name.trim().is_empty())
        .map(|node| node.name.clone())
        .collect();
    let mut changed = false;
    for node in &mut document.nodes {
        match &mut node.kind {
            NodeKind::Loader { config: LoaderConfig::Prompt { text } } if text.trim().is_empty() => {
                *text = DEFAULT_LOADER_PROMPT.to_owned();
                changed = true;
            }
            NodeKind::Dispatch { targets } if targets.is_empty() && !agent_names.is_empty() => {
                *targets = agent_names.clone();
                changed = true;
            }
            NodeKind::Judge { condition, .. } if condition.trim().is_empty() => {
                *condition = DEFAULT_JUDGE_CONDITION.to_owned();
                changed = true;
            }
            _ => {}
        }
    }
    changed
}

fn apply_connect_edge(
    document: &mut WorkflowDocument,
    registry: &NodeTypeRegistry,
    from: PortRef,
    to: PortRef,
) -> Option<String> {
    if from.node_id == to.node_id {
        return Some("不能把节点连接到自身".to_owned());
    }
    if document.edges.iter().any(|edge| {
        edge.from.node_id == from.node_id
            && edge.from.port == from.port
            && edge.to.node_id == to.node_id
            && edge.to.port == to.port
    }) {
        return Some("这两个端口之间已经存在连接".to_owned());
    }
    let Some(source) = document.node(&from.node_id).cloned() else {
        return Some("连接源节点不存在".to_owned());
    };
    let Some(target) = document.node(&to.node_id).cloned() else {
        return Some("连接目标节点不存在".to_owned());
    };
    let source_ports = match registry.ports_for_node(&source) {
        Ok(ports) => ports,
        Err(err) => return Some(format!("读取源节点端口失败：{}", err.message())),
    };
    let target_ports = match registry.ports_for_node(&target) {
        Ok(ports) => ports,
        Err(err) => return Some(format!("读取目标节点端口失败：{}", err.message())),
    };
    let Some(output) = source_ports.output(&from.port).cloned() else {
        return Some(format!("节点「{}」没有输出口「{}」", source.name, from.port));
    };
    let Some(input) = target_ports.input(&to.port).cloned() else {
        return Some(format!("节点「{}」没有输入口「{}」", target.name, to.port));
    };
    if !output.data_type.is_compatible_with(input.data_type) {
        return Some(format!(
            "端口类型不兼容：{}（{}）不能连接到 {}（{}）",
            source.name,
            output.data_type.label_zh(),
            target.name,
            input.data_type.label_zh()
        ));
    }
    if !output.multi
        && document.edges.iter().any(|edge| edge.from.node_id == from.node_id && edge.from.port == from.port)
    {
        return Some(format!("节点「{}」的输出口「{}」只能连接一条边", source.name, from.port));
    }
    if !input.multi
        && document.edges.iter().any(|edge| edge.to.node_id == to.node_id && edge.to.port == to.port)
    {
        return Some(format!("节点「{}」的输入口「{}」只能接收一条边", target.name, to.port));
    }
    if output.data_type == PortDataType::Context && !matches!(source.kind, NodeKind::Loader { .. }) {
        return Some("上下文类型端口只能由加载节点输出".to_owned());
    }
    let edge_id = unique_edge_id(document);
    let candidate = FlowEdge::new(edge_id, from, to);
    let before: HashSet<String> =
        validate_graph_with_types(document, registry).diagnostics.iter().map(diagnostic_key).collect();
    document.edges.push(candidate);
    let report = validate_graph_with_types(document, registry);
    let introduced: Vec<&GraphDiagnostic> = report
        .diagnostics
        .iter()
        .filter(|diagnostic| !before.contains(&diagnostic_key(diagnostic)))
        .collect();
    if !introduced.is_empty() {
        document.edges.pop();
        return Some(format!(
            "无法连接：{}",
            introduced.iter().map(|diagnostic| diagnostic.message.clone()).collect::<Vec<_>>().join("；")
        ));
    }
    None
}

fn diagnostic_key(diagnostic: &GraphDiagnostic) -> String {
    format!(
        "{:?}|{}|{}|{}",
        diagnostic.code,
        diagnostic.message,
        diagnostic.node_id.as_ref().map(NodeId::as_str).unwrap_or_default(),
        diagnostic.edge_id.as_ref().map(EdgeId::as_str).unwrap_or_default()
    )
}

fn build_overlay(document: &WorkflowDocument, run: Option<&RunProjection>) -> RunOverlay {
    let mut overlay = RunOverlay::new();
    let Some(run) = run else {
        return overlay;
    };
    overlay.run_status = Some(run.run.status);
    for state in &run.nodes {
        overlay.nodes.insert(state.node_id.clone(), state.status);
    }
    for edge in &document.edges {
        let from = overlay.node_status(&edge.from.node_id);
        let to = overlay.node_status(&edge.to.node_id);
        let status = if from == NodeRunStatus::Failed || to == NodeRunStatus::Failed {
            EdgeRunStatus::Failed
        } else if from == NodeRunStatus::Interrupted || to == NodeRunStatus::Interrupted {
            EdgeRunStatus::Interrupted
        } else if matches!(from, NodeRunStatus::Bypassed | NodeRunStatus::Skipped)
            || matches!(to, NodeRunStatus::Bypassed | NodeRunStatus::Skipped)
        {
            EdgeRunStatus::Skipped
        } else if from == NodeRunStatus::Running
            || matches!(
                to,
                NodeRunStatus::Running | NodeRunStatus::WaitingForUser | NodeRunStatus::WaitingInput
            )
        {
            EdgeRunStatus::Active
        } else if from == NodeRunStatus::Completed && to == NodeRunStatus::Completed {
            EdgeRunStatus::Completed
        } else {
            EdgeRunStatus::Idle
        };
        overlay.edges.insert(edge.id.clone(), status);
    }
    overlay
}

fn sync_document_with_conversations(
    document: &mut WorkflowDocument,
    conversations: &[ConversationMeta],
) -> bool {
    let mut changed = false;
    let conversation_ids: HashSet<&str> = conversations.iter().map(|meta| meta.id.as_str()).collect();
    let old_len = document.nodes.len();
    document.nodes.retain(|node| match &node.kind {
        NodeKind::Agent { conversation_id } => {
            conversation_id.trim().is_empty() || conversation_ids.contains(conversation_id.as_str())
        }
        _ => true,
    });
    if document.nodes.len() != old_len {
        let ids: HashSet<&str> = document.nodes.iter().map(|node| node.id.as_str()).collect();
        document.edges.retain(|edge| {
            ids.contains(edge.from.node_id.as_str()) && ids.contains(edge.to.node_id.as_str())
        });
        changed = true;
    }
    for conversation in conversations {
        let desired = conversation_title(conversation);
        let existing_index = document.nodes.iter().position(|node| {
            matches!(&node.kind, NodeKind::Agent { conversation_id } if conversation_id.as_str() == conversation.id)
        });
        if let Some(index) = existing_index {
            if document.nodes[index].name.trim() != desired {
                let used: HashSet<String> = document
                    .nodes
                    .iter()
                    .enumerate()
                    .filter(|(other_index, _)| *other_index != index)
                    .map(|(_, node)| node.name.trim().to_owned())
                    .collect();
                let new_name = unique_name(&desired, &used);
                if document.nodes[index].name != new_name {
                    rename_node_and_references(document, index, &new_name);
                    changed = true;
                }
            }
        } else {
            let used: HashSet<String> =
                document.nodes.iter().map(|node| node.name.trim().to_owned()).collect();
            let name = unique_name(&desired, &used);
            let base_id = format!("agent-{}", conversation.id);
            let id = unique_node_id(&base_id, document);
            let position = next_agent_position(document);
            document.nodes.push(
                FlowNode::new(id, name, NodeKind::agent(conversation.id.clone())).with_position(position),
            );
            changed = true;
        }
    }
    let leader_valid = document
        .leader_node_id
        .as_ref()
        .and_then(|leader| document.nodes.iter().find(|node| &node.id == leader))
        .is_some_and(|node| matches!(node.kind, NodeKind::Agent { .. }));
    if !leader_valid && document.leader_node_id.is_some() {
        choose_first_enabled_agent(document);
        changed = true;
    } else if !leader_valid && document.leader_node_id.is_none() {
        let before = document.leader_node_id.clone();
        choose_first_enabled_agent(document);
        if document.leader_node_id != before {
            changed = true;
        }
    }
    changed
}

fn rename_node_and_references(document: &mut WorkflowDocument, index: usize, new_name: &str) {
    let old_name = document.nodes[index].name.clone();
    document.nodes[index].name = new_name.to_owned();
    if old_name == new_name {
        return;
    }
    for node in &mut document.nodes {
        if let NodeKind::Dispatch { targets } = &mut node.kind {
            for target in targets.iter_mut() {
                if target == &old_name {
                    *target = new_name.to_owned();
                }
            }
        }
    }
}

fn conversation_title(meta: &ConversationMeta) -> String {
    let title = meta.title.trim();
    if title.is_empty() { "新对话".to_owned() } else { title.to_owned() }
}

fn unique_conversation_title(conversations: &[ConversationMeta], document: &WorkflowDocument) -> String {
    let mut used: HashSet<String> = conversations.iter().map(|meta| meta.title.trim().to_owned()).collect();
    used.extend(document.nodes.iter().map(|node| node.name.trim().to_owned()));
    unique_name("新对话", &used)
}

fn unique_name(base: &str, used: &HashSet<String>) -> String {
    let base = base.trim();
    let base = if base.is_empty() { "节点" } else { base };
    if !used.contains(base) {
        return base.to_owned();
    }
    for suffix in 2..u32::MAX {
        let candidate = format!("{base} {suffix}");
        if !used.contains(&candidate) {
            return candidate;
        }
    }
    format!("{base}-unique")
}

fn unique_node_id(base: &str, document: &WorkflowDocument) -> NodeId {
    let used: HashSet<&str> = document.nodes.iter().map(|node| node.id.as_str()).collect();
    if !used.contains(base) {
        return NodeId::from(base);
    }
    for suffix in 2..u32::MAX {
        let candidate = format!("{base}-{suffix}");
        if !used.contains(candidate.as_str()) {
            return NodeId::from(candidate);
        }
    }
    NodeId::from(format!("{base}-unique"))
}

fn unique_edge_id(document: &WorkflowDocument) -> EdgeId {
    let used: HashSet<&str> = document.edges.iter().map(|edge| edge.id.as_str()).collect();
    for index in 1..u32::MAX {
        let candidate = format!("e{index}");
        if !used.contains(candidate.as_str()) {
            return EdgeId::from(candidate);
        }
    }
    EdgeId::from("e-unique")
}

fn next_agent_position(document: &WorkflowDocument) -> Point {
    let index = document.nodes.iter().filter(|node| matches!(node.kind, NodeKind::Agent { .. })).count();
    let column = index % 4;
    let row = index / 4;
    Point::new(80.0 + column as f32 * 280.0, 80.0 + row as f32 * 200.0)
}

fn load_settings_summary(orchestrator: &SessionOrchestrator) -> SettingsSummary {
    let mut load_error: Option<String> = None;
    let default_permission = match orchestrator.settings().default_permission_preset() {
        Ok(preset) => preset,
        Err(err) => {
            load_error = Some(format!("读取默认权限失败：{err}"));
            PermissionPreset::default()
        }
    };
    let provider_count = match orchestrator.store().list_providers() {
        Ok(list) => list.len(),
        Err(err) => {
            load_error.get_or_insert(format!("读取提供商失败：{err}"));
            0
        }
    };
    let models = match orchestrator.store().list_models() {
        Ok(list) => list
            .into_iter()
            .map(|model| ModelSummary { name: model.name, model_id: model.model_id, enabled: model.enabled })
            .collect(),
        Err(err) => {
            load_error.get_or_insert(format!("读取模型失败：{err}"));
            Vec::new()
        }
    };
    let prompt_presets = match orchestrator.settings().list_prompt_presets() {
        Ok(list) => list
            .into_iter()
            .map(|preset| PromptPresetSummary {
                id: preset.id.clone(),
                name: preset.name,
                mode_label_zh: match preset.mode {
                    PromptMode::Append => "追加".to_owned(),
                    PromptMode::Replace => "整体替换".to_owned(),
                },
                is_builtin: preset.is_builtin,
            })
            .collect(),
        Err(err) => {
            load_error.get_or_insert(format!("读取提示词预设失败：{err}"));
            Vec::new()
        }
    };
    let resolved_default_prompt_preset_id = orchestrator
        .new_conversation_options(None)
        .ok()
        .map(|options| options.resolved_default_prompt_preset_id);
    SettingsSummary {
        default_permission,
        provider_count,
        models,
        prompt_presets,
        resolved_default_prompt_preset_id,
        load_error,
    }
}

/// 定位用户下载目录（%USERPROFILE%/Downloads，退回 $HOME/Downloads）。
fn downloads_dir() -> Option<PathBuf> {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return Some(PathBuf::from(profile).join("Downloads"));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Downloads"))
}

/// 把导出文件名清理为纯文件名（去掉路径分隔符），不覆盖已有文件。
fn sanitize_file_name(name: &str) -> String {
    let cleaned: String =
        name.chars().map(|ch| if matches!(ch, '/' | '\\' | ':' | '\0') { '_' } else { ch }).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() { "session-log.jsonl".to_owned() } else { trimmed.to_owned() }
}

/// 供 just-app 的任务时间线导出复用同一套下载目录命名冲突策略。
pub(crate) fn save_timeline_export(filename: &str, bytes: &[u8]) -> Result<String, String> {
    let downloads = downloads_dir().ok_or_else(|| "无法定位下载目录（USERPROFILE/Downloads）".to_owned())?;
    save_export_in(&downloads, filename, bytes, "任务树导出")
}

/// 写入用户下载目录：唯一文件名、不覆盖已有文件；返回完整路径。
fn save_session_log(filename: &str, bytes: &[u8]) -> Result<String, String> {
    let downloads = downloads_dir().ok_or_else(|| "无法定位下载目录（USERPROFILE/Downloads）".to_owned())?;
    save_session_log_in(&downloads, filename, bytes)
}

/// 把 Session 日志写入指定目录（下载目录由调用方解析；测试可注入临时目录）。
fn save_session_log_in(downloads: &Path, filename: &str, bytes: &[u8]) -> Result<String, String> {
    save_export_in(downloads, filename, bytes, "Session 日志")
}

fn save_export_in(downloads: &Path, filename: &str, bytes: &[u8], label: &str) -> Result<String, String> {
    use std::io::Write;
    std::fs::create_dir_all(downloads)
        .map_err(|err| format!("创建下载目录失败（{}）：{err}", downloads.display()))?;
    let safe_name = sanitize_file_name(filename);
    let (stem, ext) = match safe_name.rsplit_once('.') {
        Some((stem, ext)) => (stem.to_owned(), Some(ext.to_owned())),
        None => (safe_name.clone(), None),
    };
    for attempt in 0..10_000u32 {
        let candidate_name = if attempt == 0 {
            safe_name.clone()
        } else {
            match &ext {
                Some(ext) => format!("{stem}-{attempt}.{ext}"),
                None => format!("{stem}-{attempt}"),
            }
        };
        let path = downloads.join(&candidate_name);
        if path.exists() {
            continue;
        }
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|_| file.flush()) {
                    let _ = std::fs::remove_file(&path);
                    return Err(format!("写入{label}失败：{err}"));
                }
                return Ok(path.to_string_lossy().into_owned());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(format!("创建{label}文件失败（{}）：{err}", path.display())),
        }
    }
    Err(format!("无法生成唯一的{label}文件名"))
}

/// 截断到最多 `max_chars` 个字符（超出加省略号）。
fn truncate_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn timeline_preview(text: &str, max_chars: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return "（空内容）".to_owned();
    }
    let count = normalized.chars().count();
    if count <= max_chars {
        normalized
    } else {
        let mut out: String = normalized.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn timeline_status_from_entry(status: EntryStatus) -> TimelineStatus {
    match status {
        EntryStatus::Streaming => TimelineStatus::Running,
        EntryStatus::Complete => TimelineStatus::Succeeded,
        EntryStatus::Cancelled | EntryStatus::Interrupted => TimelineStatus::Cancelled,
        EntryStatus::Error => TimelineStatus::Failed,
    }
}

fn timeline_status_from_tool(status: ToolStatus) -> TimelineStatus {
    match status {
        ToolStatus::Running => TimelineStatus::Running,
        ToolStatus::Succeeded => TimelineStatus::Succeeded,
        ToolStatus::Failed => TimelineStatus::Failed,
        ToolStatus::Cancelled | ToolStatus::Interrupted => TimelineStatus::Cancelled,
    }
}

/// 由工具名推断活动类别（与 JA-25 TimelineProjector 的口径一致，用于快照回退时间线）。
fn timeline_activity_for_tool(name: &str) -> TimelineActivity {
    let lowered = name.rsplit('/').next().unwrap_or(name).trim().to_ascii_lowercase();
    let tool = lowered.strip_prefix("functions.").unwrap_or(lowered.as_str());
    if matches!(
        tool,
        "edit"
            | "edit_file"
            | "patch"
            | "apply_patch"
            | "str_replace"
            | "multiedit"
            | "replace"
            | "replace_file_content"
            | "multi_edit"
            | "delete_file"
            | "move_file"
    ) {
        TimelineActivity::Edit
    } else if matches!(tool, "write" | "write_file" | "create_file" | "save_file" | "create") {
        TimelineActivity::Write
    } else if matches!(
        tool,
        "read"
            | "read_file"
            | "view"
            | "cat"
            | "stat"
            | "grep"
            | "find"
            | "ls"
            | "glob"
            | "search"
            | "list_dir"
    ) || tool.starts_with("read_")
        || tool.starts_with("list_")
    {
        TimelineActivity::Read
    } else if matches!(
        tool,
        "bash"
            | "shell"
            | "sh"
            | "powershell"
            | "pwsh"
            | "exec"
            | "execute"
            | "run"
            | "run_command"
            | "terminal"
            | "run_shell"
            | "command"
    ) {
        TimelineActivity::Shell
    } else if tool == "task"
        || tool.starts_with("subagent")
        || matches!(tool, "spawn_agent" | "agent" | "delegate" | "dispatch_agent")
    {
        TimelineActivity::Subagent
    } else if tool.contains("computer")
        || tool.contains("screenshot")
        || matches!(tool, "click" | "type_text" | "key_press" | "mouse_move" | "scroll" | "drag")
    {
        TimelineActivity::ComputerUse
    } else if matches!(tool, "skill" | "use_skill" | "load_skill") {
        TimelineActivity::Skill
    } else {
        TimelineActivity::ToolCall
    }
}

fn timeline_entry_from_transcript(conversation_id: &str, entry: &TranscriptEntry) -> Option<TimelineEntry> {
    let conversation_id = conversation_id.to_owned();
    match entry {
        TranscriptEntry::User { id, text, at_ms, .. } => Some(TimelineEntry {
            id: id.clone(),
            conversation_id,
            phase: TimelinePhase::UserMessage,
            title: timeline_preview(text, 80),
            status: TimelineStatus::Info,
            started_at: *at_ms,
            ended_at: None,
            tool_name: None,
            tool_summary: None,
            file_path: None,
            error: None,
            counts: None,
            children: Vec::new(),
            activity: Some(TimelineActivity::UserMessage),
            turn: None,
            details: TimelineDetails { output: Some(truncate_chars(text, 4000)), ..Default::default() },
            expandable: !text.is_empty(),
            default_expanded: false,
        }),
        TranscriptEntry::Assistant { id, text, status, at_ms, updated_at, .. } => Some(TimelineEntry {
            id: id.clone(),
            conversation_id,
            phase: TimelinePhase::AssistantMessage,
            title: timeline_preview(text, 80),
            status: timeline_status_from_entry(*status),
            started_at: *at_ms,
            ended_at: if matches!(status, EntryStatus::Streaming) { None } else { Some(*updated_at) },
            tool_name: None,
            tool_summary: None,
            file_path: None,
            error: None,
            counts: None,
            children: Vec::new(),
            activity: Some(TimelineActivity::AssistantMessage),
            turn: None,
            details: TimelineDetails { output: Some(truncate_chars(text, 4000)), ..Default::default() },
            expandable: !text.is_empty(),
            default_expanded: false,
        }),
        TranscriptEntry::Thinking { id, text, status, at_ms, updated_at, .. } => Some(TimelineEntry {
            id: id.clone(),
            conversation_id,
            phase: TimelinePhase::Thinking,
            title: timeline_preview(text, 80),
            status: timeline_status_from_entry(*status),
            started_at: *at_ms,
            ended_at: if matches!(status, EntryStatus::Streaming) { None } else { Some(*updated_at) },
            tool_name: None,
            tool_summary: None,
            file_path: None,
            error: None,
            counts: None,
            children: Vec::new(),
            activity: Some(TimelineActivity::Thinking),
            turn: None,
            details: TimelineDetails { output: Some(truncate_chars(text, 4000)), ..Default::default() },
            expandable: !text.is_empty(),
            default_expanded: false,
        }),
        TranscriptEntry::ToolCall {
            id,
            name,
            arguments,
            summary,
            status,
            result_text,
            error,
            at_ms,
            updated_at,
            ..
        } => {
            let mut details = TimelineDetails {
                input: Some(arguments.clone()),
                output: result_text.as_deref().map(|text| truncate_chars(text, 4000)),
                error: error.as_deref().map(|value| truncate_chars(value, 4000)),
                source: Some(name.clone()),
                ..Default::default()
            };
            details.command = arguments
                .get("command")
                .or_else(|| arguments.get("cmd"))
                .or_else(|| arguments.get("script"))
                .and_then(serde_json::Value::as_str)
                .map(|command| truncate_chars(command, 2000));
            for key in ["file_path", "path", "file", "target"] {
                if let Some(path) = arguments.get(key).and_then(serde_json::Value::as_str) {
                    if !path.trim().is_empty() && !details.files.iter().any(|existing| existing == path) {
                        details.files.push(path.to_owned());
                    }
                }
            }
            let expandable = !details.is_empty() || details.input.is_some();
            let activity = timeline_activity_for_tool(name);
            Some(TimelineEntry {
                id: id.clone(),
                conversation_id,
                phase: TimelinePhase::ToolCall,
                title: format!("工具调用：{name}"),
                status: timeline_status_from_tool(*status),
                started_at: *at_ms,
                ended_at: if matches!(status, ToolStatus::Running) { None } else { Some(*updated_at) },
                tool_name: Some(name.clone()),
                tool_summary: Some(timeline_preview(summary, 120)),
                file_path: None,
                error: error.as_deref().map(|value| timeline_preview(value, 240)),
                counts: None,
                children: Vec::new(),
                activity: Some(activity),
                turn: None,
                details,
                expandable,
                default_expanded: false,
            })
        }
        TranscriptEntry::Notice { id, level, text, at_ms, .. } => {
            if matches!(level, NoticeLevel::Error) {
                Some(TimelineEntry {
                    id: id.clone(),
                    conversation_id,
                    phase: TimelinePhase::Error,
                    title: format!("错误：{}", timeline_preview(text, 240)),
                    status: TimelineStatus::Failed,
                    started_at: *at_ms,
                    ended_at: None,
                    tool_name: None,
                    tool_summary: None,
                    file_path: None,
                    error: Some(timeline_preview(text, 480)),
                    counts: None,
                    children: Vec::new(),
                    activity: Some(TimelineActivity::Error),
                    turn: None,
                    details: TimelineDetails {
                        error: Some(truncate_chars(text, 4000)),
                        ..Default::default()
                    },
                    expandable: true,
                    default_expanded: true,
                })
            } else {
                None
            }
        }
    }
}

fn aggregate_timeline_status(children: &[TimelineEntry]) -> TimelineStatus {
    if children.iter().any(|child| child.status == TimelineStatus::Failed) {
        TimelineStatus::Failed
    } else if children.iter().any(|child| child.status == TimelineStatus::Running) {
        TimelineStatus::Running
    } else if children.iter().any(|child| child.status == TimelineStatus::Cancelled) {
        TimelineStatus::Cancelled
    } else if children.iter().any(|child| child.status == TimelineStatus::Pending) {
        TimelineStatus::Pending
    } else {
        TimelineStatus::Succeeded
    }
}

/// 从 just-session 的真实 TranscriptEntry 构造 just-workbench-ui::Timeline 可消费的条目。
///
/// 这里不伪造 pi 事件：时间线字段全部来自当前会话快照（消息/思考/工具/错误与真实时间戳）。
fn timeline_from_transcript(conversation_id: &str, entries: &[TranscriptEntry]) -> Vec<TimelineEntry> {
    let mut timeline = Vec::new();
    let mut turn_order: Vec<u64> = Vec::new();
    let mut turns: HashMap<u64, Vec<TimelineEntry>> = HashMap::new();
    for entry in entries {
        if let Some(turn_id) = entry.turn_id() {
            if !turns.contains_key(&turn_id) {
                turn_order.push(turn_id);
            }
            if let Some(converted) = timeline_entry_from_transcript(conversation_id, entry) {
                turns.entry(turn_id).or_default().push(converted);
            }
        } else if let Some(single) = timeline_entry_from_transcript(conversation_id, entry) {
            timeline.push(single);
        }
    }
    for (index, turn_id) in turn_order.into_iter().enumerate() {
        let children = turns.remove(&turn_id).unwrap_or_default();
        if children.is_empty() {
            continue;
        }
        let status = aggregate_timeline_status(&children);
        let started_at = children.iter().map(|child| child.started_at).min().unwrap_or(0);
        let ended_at = if children.iter().any(|child| child.ended_at.is_none()) {
            None
        } else {
            children.iter().filter_map(|child| child.ended_at).max()
        };
        let counts = TimelineCounts {
            total: children.len(),
            tools: children.iter().filter(|child| child.phase == TimelinePhase::ToolCall).count(),
            errors: children
                .iter()
                .filter(|child| {
                    child.phase == TimelinePhase::Error
                        || child.status == TimelineStatus::Failed
                        || child.error.is_some()
                })
                .count(),
            files: children
                .iter()
                .filter(|child| child.phase == TimelinePhase::FileChange || child.file_path.is_some())
                .count(),
        };
        timeline.push(TimelineEntry {
            id: format!("turn-{turn_id}"),
            conversation_id: conversation_id.to_owned(),
            phase: TimelinePhase::Turn,
            title: format!("第 {} 轮", index + 1),
            status,
            started_at,
            ended_at,
            tool_name: None,
            tool_summary: None,
            file_path: None,
            error: None,
            counts: Some(counts),
            children,
            activity: Some(TimelineActivity::Turn),
            turn: Some((index + 1) as u64),
            details: Default::default(),
            expandable: true,
            default_expanded: false,
        });
    }
    timeline.sort_by_key(|entry| entry.started_at);
    timeline
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_preferences_roundtrip_and_legacy_storage_compat() {
        let snapshot = UiPreferencesSnapshot::default();
        let json = serde_json::to_string(&snapshot).expect("serialize preferences");
        let parsed: UiPreferencesSnapshot = serde_json::from_str(&json).expect("deserialize preferences");
        assert_eq!(parsed, snapshot);
        assert_eq!(snapshot.default_send_mode, "steer");
        assert_eq!(snapshot.send_mode(), SendMode::Steer);
        assert!(snapshot.timeline_default_expanded);
        assert!(snapshot.enter_for_newline);
        assert!(snapshot.minimize_to_tray);
        let ui = snapshot.to_settings_ui();
        assert!(ui.general.minimize_to_tray);

        // 旧版仅 6 个字段的存储（外观/字号/减动效/语言/启动/密度）可无损读取，新字段回落默认。
        let legacy = r#"{"appearance":"light","font_size":"large","reduce_motion":true,"language":"simplified_chinese","startup":"new_conversation","density":"compact"}"#;
        let parsed: UiPreferencesSnapshot = serde_json::from_str(legacy).expect("legacy json");
        assert_eq!(parsed.appearance, "light");
        assert_eq!(parsed.font_size, "large");
        assert!(parsed.reduce_motion);
        assert_eq!(parsed.startup, "new_conversation");
        assert_eq!(parsed.density, "compact");
        assert_eq!(parsed.default_send_mode, "steer");
        assert!(parsed.timeline_default_expanded);
        assert!(parsed.minimize_to_tray);
        assert_eq!(parsed.signature, "");
        assert!(parsed.enter_for_newline);
        assert!(parsed.smart_list_continuation);
        assert!(!parsed.fullscreen_composer);
        assert!(parsed.prompt_polish);
        assert!(parsed.smooth_streaming);
        assert!(parsed.model_group_favorites);
        assert!(parsed.favorite_models.is_empty());
        assert!(parsed.collapsed_workspaces.is_empty());
        assert_eq!(parsed.last_selected_workspace_id, None);
        assert_eq!(parsed.last_selected_conversation_id, None);
        assert_eq!(parsed.notifications, NotificationUiPreferences::default());

        // 旧版曾显式写入 fullscreen_composer=true，但没有迁移标记；首次读取应关闭全屏输入栏。
        let old_fullscreen = r#"{"fullscreen_composer":true,"appearance":"dark"}"#;
        let migrated = UiPreferencesSnapshot::parse_stored_json(Some(old_fullscreen));
        assert!(!migrated.fullscreen_composer);
        assert!(migrated.fullscreen_composer_migrated_v2);
        // 用户迁移后主动再次开启全屏时，带标记的新存储必须被尊重。
        let explicit = r#"{"fullscreen_composer":true,"fullscreen_composer_migrated_v2":true}"#;
        let kept = UiPreferencesSnapshot::parse_stored_json(Some(explicit));
        assert!(kept.fullscreen_composer);

        // 空对象、以及未知字段都按默认值宽容读取。
        let empty: UiPreferencesSnapshot = serde_json::from_str("{}").expect("empty json");
        assert_eq!(empty.send_mode(), SendMode::Steer);
        assert_eq!(empty.appearance, snapshot.appearance);
        let future: UiPreferencesSnapshot =
            serde_json::from_str(r#"{"appearance":"dark","future_flag":true}"#)
                .expect("unknown field ignored");
        assert_eq!(future.appearance, "dark");
    }

    #[test]
    fn review_panel_preferences_default_roundtrip_and_legacy_compat() {
        let defaults = UiPreferencesSnapshot::default();
        assert!(!defaults.review_open);
        assert_eq!(defaults.review_tab, "session");
        assert!((defaults.review_width - 336.0).abs() < f32::EPSILON);

        let legacy = UiPreferencesSnapshot::parse_stored_json(Some(r#"{"appearance":"dark"}"#));
        assert!(!legacy.review_open);
        assert_eq!(legacy.review_tab, "session");
        assert!((legacy.review_width - 336.0).abs() < f32::EPSILON);

        let stored = r#"{"review_open":true,"review_tab":"sidechat","review_width":512.0}"#;
        let parsed: UiPreferencesSnapshot = serde_json::from_str(stored).expect("review fields");
        assert!(parsed.review_open);
        assert_eq!(parsed.review_tab, "sidechat");
        assert!((parsed.review_width - 512.0).abs() < f32::EPSILON);

        let mut snapshot = UiPreferencesSnapshot {
            review_open: true,
            review_tab: "files".to_owned(),
            review_width: 480.0,
            ..UiPreferencesSnapshot::default()
        };
        let mut settings = SettingsUiPreferences::default();
        settings.appearance.mode = AppearanceMode::Light;
        snapshot.apply_settings_ui(&settings);
        assert!(snapshot.review_open);
        assert_eq!(snapshot.review_tab, "files");
        assert!((snapshot.review_width - 480.0).abs() < f32::EPSILON);

        let json = serde_json::to_string(&snapshot).expect("serialize");
        let back: UiPreferencesSnapshot = serde_json::from_str(&json).expect("roundtrip");
        assert_eq!(back, snapshot);
    }

    #[test]
    fn ui_preferences_apply_settings_ui_preserves_app_fields_and_maps_chat_and_desktop() {
        let mut snapshot = UiPreferencesSnapshot {
            favorite_models: vec!["model-a".to_owned()],
            collapsed_workspaces: vec!["ws-1".to_owned()],
            last_selected_workspace_id: Some("ws-1".to_owned()),
            last_selected_conversation_id: Some("conv-1".to_owned()),
            ..UiPreferencesSnapshot::default()
        };

        let mut prefs = SettingsUiPreferences::default();
        prefs.appearance.mode = AppearanceMode::Light;
        prefs.appearance.font_size = FontSize::Large;
        prefs.appearance.reduce_motion = true;
        prefs.appearance.timeline_default_expanded = false;
        prefs.general.startup = StartupBehavior::NewConversation;
        prefs.general.density = Density::Compact;
        prefs.general.default_send_mode = SendModeUi::Queue;
        prefs.personalization.signature = "保持专注".to_owned();
        prefs.personalization.enter_for_newline = false;
        prefs.personalization.smart_list_continuation = false;
        prefs.personalization.fullscreen_composer = false;
        prefs.personalization.prompt_polish = false;
        prefs.personalization.smooth_streaming = false;
        prefs.personalization.codex_reasoning_slider = false;
        prefs.personalization.model_group_favorites = false;
        prefs.notifications.volume = 150.0;
        prefs.notifications.timing = NotificationTiming::BackgroundOnly;
        prefs.notifications.completed.enabled = false;
        prefs.notifications.completed.sound = NotificationSound::Chime;
        prefs.notifications.failed.sound = NotificationSound::Bell;
        snapshot.apply_settings_ui(&prefs);

        // 设置页写回只覆盖设置字段；应用自有字段（收藏/折叠/上次选中）必须保留。
        assert_eq!(snapshot.favorite_models, vec!["model-a".to_owned()]);
        assert_eq!(snapshot.collapsed_workspaces, vec!["ws-1".to_owned()]);
        assert_eq!(snapshot.last_selected_workspace_id.as_deref(), Some("ws-1"));
        assert_eq!(snapshot.last_selected_conversation_id.as_deref(), Some("conv-1"));
        assert_eq!(snapshot.appearance, "light");
        assert_eq!(snapshot.font_size, "large");
        assert!(snapshot.reduce_motion);
        assert!(!snapshot.timeline_default_expanded);
        assert_eq!(snapshot.startup, "new_conversation");
        assert_eq!(snapshot.density, "compact");
        assert_eq!(snapshot.default_send_mode, "queue");
        assert_eq!(snapshot.signature, "保持专注");
        assert!(!snapshot.enter_for_newline);
        assert!(!snapshot.smart_list_continuation);
        assert!(!snapshot.fullscreen_composer);
        assert!(!snapshot.prompt_polish);
        assert!(!snapshot.smooth_streaming);
        assert!(!snapshot.codex_reasoning_slider);
        assert!(!snapshot.model_group_favorites);
        // 音量越界在写回时夹到 100。
        assert_eq!(snapshot.notifications.volume, 100.0);
        assert_eq!(snapshot.send_mode(), SendMode::FollowUp);

        // 设置页读回一致（音量已夹取）。
        let back = snapshot.to_settings_ui();
        assert_eq!(back.appearance.mode, AppearanceMode::Light);
        assert_eq!(back.appearance.font_size, FontSize::Large);
        assert!(back.appearance.reduce_motion);
        assert!(!back.appearance.timeline_default_expanded);
        assert_eq!(back.general.startup, StartupBehavior::NewConversation);
        assert_eq!(back.general.density, Density::Compact);
        assert_eq!(back.general.default_send_mode, SendModeUi::Queue);
        assert_eq!(back.personalization, snapshot_prefs_personalization(&snapshot));
        assert_eq!(back.notifications, snapshot.notifications);

        // ChatPreferences：发送模式/Enter/列表/全屏/收藏开关与减动效对平滑流式的影响。
        let chat = snapshot.chat_preferences();
        assert_eq!(chat.default_send_mode, just_chat_ui::SendModeUi::FollowUp);
        assert!(!chat.enter_for_newline);
        assert!(!chat.smart_list);
        assert!(!chat.composer_fullscreen);
        assert!(!chat.smooth_stream); // smooth_streaming=false 且 reduce_motion=true
        assert!(chat.favorite_models.is_empty()); // 模型分组收藏关闭 → 不下发收藏
        snapshot.model_group_favorites = true;
        snapshot.smooth_streaming = true;
        let chat = snapshot.chat_preferences();
        assert_eq!(chat.favorite_models, vec!["model-a".to_owned()]);
        assert!(!chat.smooth_stream); // reduce_motion 仍为 true
        snapshot.reduce_motion = false;
        let chat = snapshot.chat_preferences();
        assert!(chat.smooth_stream);
        assert_eq!(chat.default_send_mode, just_chat_ui::SendModeUi::FollowUp);

        // 桌面通知映射：音量归一化、时机映射、事件开关与音效一一对应。
        let desktop = snapshot.desktop_notifications();
        assert!((desktop.volume - 1.0).abs() < 1e-6);
        assert_eq!(desktop.trigger, just_desktop::SoundTrigger::WhenUnfocused);
        assert!(!desktop.turn_completed.enabled);
        assert_eq!(desktop.turn_completed.sound, just_desktop::SoundKind::Chime);
        assert!(desktop.turn_failed.enabled);
        assert_eq!(desktop.turn_failed.sound, just_desktop::SoundKind::Bell);
        assert!(desktop.approval_requested.enabled);
        assert_eq!(desktop.approval_requested.sound, just_desktop::SoundKind::Bell);
        assert_eq!(desktop.question_asked.sound, just_desktop::SoundKind::Bell);
        snapshot.notifications.volume = 30.0;
        snapshot.notifications.timing = NotificationTiming::Always;
        let desktop = snapshot.desktop_notifications();
        assert!((desktop.volume - 0.3).abs() < 1e-6);
        assert_eq!(desktop.trigger, just_desktop::SoundTrigger::Always);
        snapshot.notifications.timing = NotificationTiming::OtherAppsOnly;
        assert_eq!(snapshot.desktop_notifications().trigger, just_desktop::SoundTrigger::WhenUnfocused);

        // from_settings_ui：应用自有字段回到默认值。
        let mut fresh = SettingsUiPreferences::default();
        fresh.personalization.signature = "新签名".to_owned();
        let built = UiPreferencesSnapshot::from_settings_ui(&fresh);
        assert_eq!(built.signature, "新签名");
        assert!(built.favorite_models.is_empty());
        assert!(built.collapsed_workspaces.is_empty());
        assert_eq!(built.last_selected_conversation_id, None);
    }

    fn snapshot_prefs_personalization(snapshot: &UiPreferencesSnapshot) -> PersonalizationPreferences {
        PersonalizationPreferences {
            signature: snapshot.signature.clone(),
            enter_for_newline: snapshot.enter_for_newline,
            smart_list_continuation: snapshot.smart_list_continuation,
            fullscreen_composer: snapshot.fullscreen_composer,
            prompt_polish: snapshot.prompt_polish,
            smooth_streaming: snapshot.smooth_streaming,
            codex_reasoning_slider: snapshot.codex_reasoning_slider,
            model_group_favorites: snapshot.model_group_favorites,
        }
    }

    #[test]
    fn sanitize_and_save_session_log_never_escape_or_overwrite() {
        assert_eq!(sanitize_file_name(r"..\..\escape.jsonl"), ".._.._escape.jsonl");
        assert_eq!(sanitize_file_name("a/b:c.jsonl"), "a_b_c.jsonl");
        assert_eq!(sanitize_file_name("   "), "session-log.jsonl");
        assert_eq!(sanitize_file_name("\u{0}bad"), "_bad");

        let dir = std::env::temp_dir().join(format!(
            "ja31-export-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let first = save_session_log_in(
            &dir,
            "session-abc-测试.jsonl",
            b"line1
",
        )
        .expect("first write");
        let second = save_session_log_in(
            &dir,
            "session-abc-测试.jsonl",
            b"line2
",
        )
        .expect("second write");
        assert_ne!(first, second);
        assert!(second.ends_with("session-abc-测试-1.jsonl"), "{second}");
        assert_eq!(
            std::fs::read(&first).expect("read first"),
            b"line1
"
        );
        assert_eq!(
            std::fs::read(&second).expect("read second"),
            b"line2
"
        );
        // 路径分隔符被替换，最终文件仍落在注入目录内。
        let escaped = save_session_log_in(&dir, r"..\..\escape.jsonl", b"safe").expect("traversal attempt");
        let escaped_path = Path::new(&escaped);
        assert_eq!(escaped_path.parent(), Some(dir.as_path()));
        assert_eq!(std::fs::read(&escaped).expect("read escaped"), b"safe");
        // 无扩展名文件冲突时追加序号；空文件名回落默认名。
        let noext1 = save_session_log_in(&dir, "trace", b"1").expect("noext first");
        let noext2 = save_session_log_in(&dir, "trace", b"2").expect("noext second");
        assert!(noext2.ends_with("trace-1"), "{noext2}");
        assert!(Path::new(&noext1).exists());
        let fallback = save_session_log_in(&dir, "  ", b"fb").expect("fallback name");
        assert!(fallback.ends_with("session-log.jsonl"), "{fallback}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timeline_activity_for_tool_matches_known_tool_families() {
        assert_eq!(timeline_activity_for_tool("functions.apply_patch"), TimelineActivity::Edit);
        assert_eq!(timeline_activity_for_tool("Edit"), TimelineActivity::Edit);
        assert_eq!(timeline_activity_for_tool("fs/edit_file"), TimelineActivity::Edit);
        assert_eq!(timeline_activity_for_tool("write_file"), TimelineActivity::Write);
        assert_eq!(timeline_activity_for_tool("functions.create_file"), TimelineActivity::Write);
        assert_eq!(timeline_activity_for_tool("read_file"), TimelineActivity::Read);
        assert_eq!(timeline_activity_for_tool("functions.read_document"), TimelineActivity::Read);
        assert_eq!(timeline_activity_for_tool("fs/grep"), TimelineActivity::Read);
        assert_eq!(timeline_activity_for_tool("bash"), TimelineActivity::Shell);
        assert_eq!(timeline_activity_for_tool("functions.powershell"), TimelineActivity::Shell);
        assert_eq!(timeline_activity_for_tool("subagent_run"), TimelineActivity::Subagent);
        assert_eq!(timeline_activity_for_tool("task"), TimelineActivity::Subagent);
        assert_eq!(timeline_activity_for_tool("computer_click"), TimelineActivity::ComputerUse);
        assert_eq!(timeline_activity_for_tool("functions.screenshot"), TimelineActivity::ComputerUse);
        assert_eq!(timeline_activity_for_tool("skill"), TimelineActivity::Skill);
        assert_eq!(timeline_activity_for_tool("totally_unknown_tool"), TimelineActivity::ToolCall);
    }
}
