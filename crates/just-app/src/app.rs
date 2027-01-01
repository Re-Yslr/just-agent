//! Just Agent 真实导航根视图（JA-10）：工作区 → 独立对话 → 主聊天视图。
//!
//! - 工作区：原生 GPUI 目录选择（`prompt_for_paths`）或手输路径 + 信任选择；
//! - 对话：新建/打开/重命名/置顶/归档/删除，由 `just-session` 的 SessionOrchestrator 持久化；
//! - 中央：`just-chat-ui::ChatView`（流式正文/思考/工具卡/审批/Composer）；
//! - 右栏：审阅面板默认收起，复用 just-ui 的 6 个审阅分类（真实空态，无工作流按钮）；
//! - 设置：整窗基础设置页（只读概览 + 真实默认权限/预设/数据目录），完整编辑留给后续设置中心。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{
    Animation, AnimationExt, AnyElement, AnyView, App, Context, Div, Entity, FocusHandle, FontWeight,
    KeyBinding, PathPromptOptions, Render, SharedString, Stateful, Subscription, Task, Window,
    WindowControlArea, div, prelude::*, px, rgba,
};
use just_catalog::{Catalog, PiMigrationPlan};
use just_catalog_ui::{
    AddSkillKind, CatalogTab, CatalogUiHost, CatalogView, CatalogWorkspaceItem, DeleteOutcome, HostResult,
    SkillMigrationOutcome, SkillMigrationRequest, ToggleLayer,
};
use just_chat_ui::{
    AttachmentKind, ChatAttachment, ChatPreferences, ChatView, ChatViewEvent, ChatViewHostCommand,
    ContextCategoryKind, ContextCategoryView, ContextPrecision, ContextUsageView, GoalActionUi, GoalPhaseUi,
    GoalUiState, RewindGhostRound, RewindModeUi, RewindStateView, SendModeUi as ChatSendModeUi, TextInput,
    TextInputEvent,
};
use just_computer::{AppGrant, ComputerUseSettings, ComputerUseState};
use just_computer_ui::{ComputerUseHost, ComputerUseSettingsView};
use just_contracts::{
    ContextUsage, ConversationMeta, ConversationStatus, GoalPhase, GoalView, RewindMode, RewindPreview,
    RewindState, SendMode, ServiceError, TurnOutcome, Workspace,
};
use just_flow_core::{NodeKind, NodeRunStatus, RunStatus};
use just_flow_ui::{
    FlowSelection, SubagentActivity, WorkflowIntent, WorkflowMapHost, WorkflowMapProps, WorkflowMapView,
};
use just_platform_win::PwshService;
use just_runtime::{HookCatalog, HookWorkspace, RuntimeHost};
use just_session::{InteractionResponse, KernelSupervisor, SessionEventKind, SessionOrchestrator};
use just_settings::{ApprovalAnswer, SettingsService};
use just_settings_ui::{
    ArchivedConversationAction, ArchivedConversationItem, NotificationEventKind, NotificationSound,
    SettingsAboutInfo, SettingsExtensionView, SettingsPage, SettingsSection, SettingsUiPreferences,
    slots as settings_slots,
};
use just_store::SqliteStore;
use just_subagents::{SubagentEntry, SubagentStatus, SubagentsSnapshot};
use just_ui::brand;
use just_ui::components::{self, BadgeTone, ButtonVariant, ToastKind};
use just_ui::controls;
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::motion::{MotionSpeed, RevealSpec, reveal};
use just_ui::session_panel::{
    SessionPanelState, SessionSubagentItem, SessionSubagentStatus, arrange_subagents, breadcrumb, elapsed_zh,
    relative_time_zh, split_home_display,
};
use just_ui::shell::{REVIEW_PANEL_WIDTH, ReviewTab, SIDEBAR_WIDTH};
use just_ui::theme::{Theme, ThemeMode};
use just_workbench::task_timeline::{
    Annotation, AnnotationTarget, CHECKPOINT_BYTES, ControlAction, TaskPriority, TaskTimelineService,
    TimelineImportOptions, TimelineView,
};
use just_workbench_ui::{TaskTimelineHost, TaskTimelineView};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};

use crate::backend::{
    AppAction, AppBackend, AppCommand, AppNotice, AppStateSnapshot, GoalActionRequest, PromptPresetSummary,
    SettingsSummary, UiPreferencesSnapshot, WorkbenchSnapshot, WorkflowSnapshot,
};
use crate::environment_ui::{EnvironmentHost, EnvironmentSettingsView};
use crate::hooks_ui::{HooksExtensionsView, HooksManagementHost};
use crate::runtime_wiring::{self, EnvironmentSnapshot, RuntimeWiring};

const COMPUTER_USE_SETTING_KEY: &str = "just-app.computer-use";

/// 中央工作区的模式：对话（聊天/空态）、工作流地图与真实 Skill/MCP 目录页。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CenterView {
    #[default]
    Conversation,
    Map,
    /// 真实 Skill / MCP 目录管理页（just-catalog-ui）。
    Catalog(CatalogTab),
}

type TimelineImportPick = (String, Result<Option<String>, String>);

/// 任务时间线 UI 宿主：直接调用真实 TaskTimelineService；保存讨论/导入后把需要送达模型
/// 的用户消息放入队列，由根视图 pump 通过现有 SendWithMode 管线发送（FollowUp）。
struct AppTaskTimelineHost {
    timeline: Arc<TaskTimelineService>,
    pending_messages: Arc<Mutex<Vec<(String, String)>>>,
    picker_slot: Arc<Mutex<Option<TimelineImportPick>>>,
    window_handle: Arc<Mutex<Option<isize>>>,
}

impl AppTaskTimelineHost {
    fn queue_model_message(&self, conversation_id: &str, text: String) {
        if let Ok(mut queue) = self.pending_messages.lock() {
            queue.push((conversation_id.to_owned(), text));
        }
    }
}

impl TaskTimelineHost for AppTaskTimelineHost {
    fn reload(&self, conversation_id: &str) -> Result<TimelineView, ServiceError> {
        self.timeline.view(conversation_id)
    }

    fn select_tree(&self, conversation_id: &str, tree_id: &str) -> Result<(), ServiceError> {
        self.timeline.select_tree(conversation_id, tree_id).map(|_| ())
    }

    fn delete_tree(&self, conversation_id: &str, tree_id: &str) -> Result<(), ServiceError> {
        self.timeline.delete_tree(conversation_id, tree_id).map(|_| ())
    }

    fn set_priority(
        &self,
        conversation_id: &str,
        tree_id: &str,
        task_id: &str,
        priority: Option<TaskPriority>,
    ) -> Result<(), ServiceError> {
        self.timeline.set_priority(conversation_id, tree_id, task_id, priority).map(|_| ())
    }

    fn add_annotation(
        &self,
        conversation_id: &str,
        target: AnnotationTarget,
        text: &str,
    ) -> Result<Annotation, ServiceError> {
        let annotation = self.timeline.add_annotation(conversation_id, target, text)?;
        self.queue_model_message(
            conversation_id,
            format!(
                "用户在任务时间线新增讨论 {}：{}。请用 timeline_read 查看上下文，并在安全检查点用 timeline_reply 回复。",
                annotation.id, annotation.text
            ),
        );
        Ok(annotation)
    }

    fn reply(&self, conversation_id: &str, annotation_id: &str, text: &str) -> Result<(), ServiceError> {
        let (annotation, _) = self.timeline.reply(conversation_id, annotation_id, text)?;
        self.queue_model_message(
            conversation_id,
            format!(
                "用户已回复任务时间线讨论 {}：{}。请用 timeline_read 查看并按需继续处理。",
                annotation.id, text
            ),
        );
        Ok(())
    }

    fn request_control(
        &self,
        conversation_id: &str,
        target: AnnotationTarget,
        action: ControlAction,
        text: &str,
    ) -> Result<Annotation, ServiceError> {
        let annotation = self.timeline.request_control(conversation_id, target, action, text)?;
        let action_label = match action {
            ControlAction::Pause => "暂停",
            ControlAction::Resume => "继续",
        };
        self.queue_model_message(
            conversation_id,
            format!(
                "用户在任务时间线请求{}（{}）：{}。请先更新受影响叶子任务，再用 timeline_reply 确认；确认前请核对计划状态。",
                action_label, annotation.id, annotation.text
            ),
        );
        Ok(annotation)
    }

    fn reconcile_control(&self, conversation_id: &str, annotation_id: &str) -> Result<(), ServiceError> {
        self.timeline.reconcile_control(conversation_id, annotation_id).map(|_| ())
    }

    fn export_checkpoint(
        &self,
        conversation_id: &str,
        tree_id: Option<&str>,
    ) -> Result<String, ServiceError> {
        let export = self.timeline.export_checkpoint(conversation_id, tree_id)?;
        crate::backend::save_timeline_export(&export.filename, export.content.as_bytes())
            .map_err(ServiceError::unavailable)
    }

    fn request_import_file(&self, conversation_id: &str) -> Result<(), ServiceError> {
        let hwnd = self.window_handle.lock().ok().and_then(|guard| *guard).unwrap_or(0);
        let slot = Arc::clone(&self.picker_slot);
        let conversation_id = conversation_id.to_owned();
        let spawned =
            std::thread::Builder::new().name("just-app-timeline-import".to_owned()).spawn(move || {
                let result: Result<Option<String>, String> = (|| {
                    let paths = just_desktop::pick_files(hwnd, false)
                        .map_err(|err| format!("选择任务树文件失败：{err}"))?;
                    let Some(path) = paths.first() else {
                        return Ok(None);
                    };
                    if !path.is_file() {
                        return Err("所选路径不是文件".to_owned());
                    }
                    let metadata =
                        std::fs::metadata(path).map_err(|err| format!("读取任务树文件信息失败：{err}"))?;
                    if metadata.len() > CHECKPOINT_BYTES as u64 {
                        return Err("时间线检查点超过 2 MiB 上限".to_owned());
                    }
                    std::fs::read_to_string(path)
                        .map(Some)
                        .map_err(|err| format!("读取任务树文件失败（需要 UTF-8 JSON）：{err}"))
                })();
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some((conversation_id, result));
                }
            });
        spawned.map(|_| ()).map_err(|err| ServiceError::unavailable(format!("无法启动文件选择线程：{err}")))
    }

    fn import_checkpoint(
        &self,
        conversation_id: &str,
        content: &str,
        options: TimelineImportOptions,
    ) -> Result<(), ServiceError> {
        let outcome = self.timeline.import_checkpoint(conversation_id, content, options.clone())?;
        if options.notify_agent {
            if let Some(text) = outcome.continuation {
                self.queue_model_message(conversation_id, text);
            }
        }
        Ok(())
    }
}

/// 会话面板的小型文本 tooltip（完整路径/工作区名）。
struct SessionPanelTooltip {
    text: SharedString,
    theme: Theme,
}

impl Render for SessionPanelTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.theme.colors;
        div()
            .max_w(px(380.0))
            .rounded(self.theme.radii.md)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .px(self.theme.spacing.sm)
            .py(self.theme.spacing.xs)
            .text_size(self.theme.typography.xs)
            .text_color(c.text_primary)
            .child(self.text.clone())
    }
}

fn session_tooltip(
    theme: &Theme,
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    let theme = theme.clone();
    move |_, cx| cx.new(|_| SessionPanelTooltip { text: text.clone(), theme: theme.clone() }).into()
}

fn current_epoch_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_millis() as i64).unwrap_or(0)
}

/// 工作流地图推送到 UI 线程的意图队列桥接实现。
struct IntentBridge {
    queue: Arc<Mutex<Vec<WorkflowIntent>>>,
}

impl WorkflowMapHost for IntentBridge {
    fn on_intent(&self, intent: &WorkflowIntent) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.push(intent.clone());
        }
    }
}

/// 设置页偏好与关闭请求的 UI 线程共享槽；设置页回调（可能由 GPUI 在 UI 线程调用）写入，
/// pump 每 50ms 读取并应用，避免回调中直接操作根视图。
#[derive(Debug, Clone, Default)]
struct SharedUiState {
    preferences: SettingsUiPreferences,
    close_settings_requested: bool,
    /// 设置页归档动作回调发出的待处理意图（pump 消费）：(动作, 会话 id)。
    pending_archived_action: Option<(ArchivedConversationAction, String)>,
}

/// 根视图弹出的右键/更多菜单目标。
#[derive(Debug, Clone, PartialEq)]
enum MenuKind {
    Workspace { workspace_id: String },
    Conversation { conversation_id: String },
    SessionPanelMore,
}

/// 菜单子页（颜色/图标/在应用中打开/移动到工作区）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuPage {
    Root,
    Color,
    Icon,
    OpenWith,
    MoveTo,
}

#[derive(Debug, Clone)]
struct OpenMenu {
    kind: MenuKind,
    page: MenuPage,
    x: f32,
    y: f32,
}

/// 后台原生文件选择结果槽：(附件类型, 选择结果)。
type PickerSlot = Arc<Mutex<Option<(AttachmentKind, Result<Vec<PathBuf>, String>)>>>;

/// 回退预览确认模态的状态。
#[derive(Debug, Clone)]
struct RewindModalState {
    conversation_id: String,
    entry_id: String,
    preview: RewindPreview,
}

/// 工作区可选的中性/低饱和色板（十六进制 #RRGGBB）。
const WORKSPACE_COLORS: [&str; 12] = [
    "#8A8F98", "#A7ADB5", "#6B7280", "#9AA5B1", "#8C9A93", "#7E8C7A", "#A39A82", "#B0A58C", "#9C8F84",
    "#8F8A9C", "#7F8CA3", "#A08F9A",
];

/// 工作区可选 Lucide 图标（名称 → Icon），统一 Lucide 选择器、不用 emoji。
const WORKSPACE_ICONS: [(&str, Icon); 24] = [
    ("folder", Icon::Folder),
    ("folder-open", Icon::FolderOpen),
    ("folder-tree", Icon::FolderTree),
    ("code", Icon::FileCode),
    ("file-text", Icon::FileText),
    ("terminal", Icon::Terminal),
    ("bot", Icon::Bot),
    ("sparkles", Icon::Sparkles),
    ("wrench", Icon::Wrench),
    ("cpu", Icon::Cpu),
    ("globe", Icon::Globe),
    ("message-square", Icon::MessageSquare),
    ("list-tree", Icon::ListTree),
    ("workflow", Icon::Workflow),
    ("blocks", Icon::Blocks),
    ("plug", Icon::Plug),
    ("monitor", Icon::Monitor),
    ("shield", Icon::Shield),
    ("target", Icon::Target),
    ("history", Icon::History),
    ("flag", Icon::Flag),
    ("zap", Icon::Zap),
    ("palette", Icon::Palette),
    ("search", Icon::Search),
];

fn workspace_icon_for(name: Option<&str>) -> Icon {
    let Some(name) = name else {
        return Icon::Folder;
    };
    WORKSPACE_ICONS.iter().find(|(key, _)| *key == name).map(|(_, icon)| *icon).unwrap_or(Icon::Folder)
}

/// 解析 #RRGGBB 颜色为 GPUI Rgba（无效返回 None）。
fn parse_hex_color(raw: &str) -> Option<gpui::Rgba> {
    let hex = raw.trim().strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    // gpui::rgb 接受 0xRRGGBB（不透明）；不可用 rgba(0xAARRGGBB)，那是 0xRRGGBBAA 打包序。
    Some(gpui::rgb(value))
}

/// 电脑操作设置页的持久化快照。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StoredComputerUse {
    state: ComputerUseState,
    settings: ComputerUseSettings,
}

fn load_computer_use(store: &SqliteStore) -> StoredComputerUse {
    store
        .get_app_setting_optional(COMPUTER_USE_SETTING_KEY)
        .ok()
        .flatten()
        .and_then(|setting| serde_json::from_str::<StoredComputerUse>(&setting.value).ok())
        .unwrap_or_default()
}

fn persist_computer_use(store: &SqliteStore, value: &StoredComputerUse) {
    if let Ok(json) = serde_json::to_string(value) {
        let _ = store.set_app_setting(COMPUTER_USE_SETTING_KEY, &json);
    }
}

/// 将电脑操作设置页回调落到 SQLite app_settings；默认值始终是关闭与禁止系统输入。
struct PersistentComputerUseHost {
    store: SqliteStore,
    state: Arc<Mutex<ComputerUseState>>,
    settings: Arc<Mutex<ComputerUseSettings>>,
}

impl PersistentComputerUseHost {
    fn persist(&self) {
        let state = self.state.lock().map(|value| value.clone()).unwrap_or_default();
        let settings = self.settings.lock().map(|value| value.clone()).unwrap_or_default();
        persist_computer_use(&self.store, &StoredComputerUse { state, settings });
    }
}

impl ComputerUseHost for PersistentComputerUseHost {
    fn session_started(&self, session_id: &str) {
        if let Ok(mut state) = self.state.lock() {
            state.session_id = Some(session_id.to_owned());
        }
        self.persist();
    }

    fn enabled_changed(&self, enabled: bool) {
        if let Ok(mut state) = self.state.lock() {
            state.enabled = enabled;
        }
        self.persist();
    }

    fn grant_changed(&self, app_id: &just_computer::AppId, decision: just_computer::GrantDecision) {
        if let Ok(mut state) = self.state.lock() {
            state.grants.insert(app_id.clone(), AppGrant::new(app_id.clone(), decision));
        }
        self.persist();
    }

    fn settings_changed(&self, settings: &ComputerUseSettings) {
        if let Ok(mut slot) = self.settings.lock() {
            *slot = settings.clone();
        }
        self.persist();
    }
}

mod actions {
    use gpui::actions;

    actions!(just_app, [ToggleSidebar, ToggleTheme, DismissTopLayer]);
}

/// 应用根视图可用的键盘快捷键。
pub fn bind_app_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-b", actions::ToggleSidebar, None),
        KeyBinding::new("ctrl-shift-l", actions::ToggleTheme, None),
        KeyBinding::new("escape", actions::DismissTopLayer, None),
        KeyBinding::new("escape", just_catalog_ui::DismissCatalogOverlay, Some("CatalogOverlay")),
    ]);
}

/// 生产数据目录：`%LOCALAPPDATA%/Just`（缺失时退回临时目录，绝不污染测试真实用户数据）。
pub fn default_data_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local).join("Just")
    } else {
        std::env::temp_dir().join("just-agent-data")
    }
}

/// 初始化本地 SQLite、设置服务与原生内核装配器。不启动任何外部代理运行时。
pub fn build_orchestrator(data_dir: &Path) -> Result<SessionOrchestrator, String> {
    fs::create_dir_all(data_dir)
        .map_err(|err| format!("创建应用数据目录失败（{}）：{err}", data_dir.display()))?;
    let store = SqliteStore::open(data_dir.join("just-agent.sqlite"))
        .map_err(|err| format!("打开本地数据库失败：{err}"))?;
    let settings = SettingsService::new(store.clone());
    let supervisor = KernelSupervisor::new(store.clone(), settings.clone(), data_dir);
    // PowerShell 7 探测在窗口创建后异步执行（见 JustAgentApp::new），不阻塞启动。
    Ok(SessionOrchestrator::new_native(store, settings, supervisor))
}

/// 根视图可关闭/可重命名的模态种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppModalKind {
    NewWorkspace,
    NewTask,
    RenameConversation,
    DeleteConversation,
    StartWorkflow,
    WorkspaceDirectory,
    DeleteWorkspace,
    RestartSession,
    RewindPreview,
    CatalogMigration,
}

impl AppModalKind {
    /// 中文标题。
    pub const fn title_zh(self) -> &'static str {
        match self {
            Self::NewWorkspace => "新建工作区",
            Self::NewTask => "新建任务",
            Self::RenameConversation => "重命名对话",
            Self::DeleteConversation => "删除对话",
            Self::StartWorkflow => "启动工作流",
            Self::WorkspaceDirectory => "设置项目目录",
            Self::DeleteWorkspace => "移除工作区",
            Self::RestartSession => "重启会话进程",
            Self::RewindPreview => "回退确认",
            Self::CatalogMigration => "迁移技能与连接器",
        }
    }
}

/// 启动 Hook 审查模态（存在 Untrusted/Modified hooks 时显示；三选一后本次启动继续）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HooksReviewModal {
    pub pending_review: usize,
    pub issues: usize,
}

/// 首次升级 TS 扩展迁移提示（未受信 TS 扩展不会被静默丢弃或自动加载）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TsMigrationModal {
    pub pending_review: usize,
    pub issues: usize,
    pub names: Vec<String>,
}

/// 设置页/Hooks 管理视图的宿主适配器（直接读写 RuntimeHost 的真实状态）。
struct AppHooksHost {
    host: Arc<RuntimeHost>,
    workspace: Option<Workspace>,
    orchestrator: SessionOrchestrator,
}

impl AppHooksHost {
    fn hook_workspace(&self) -> Option<HookWorkspace> {
        self.workspace.as_ref().map(|workspace| HookWorkspace {
            root: PathBuf::from(&workspace.path),
            trusted: workspace.trusted,
        })
    }

    fn ts_workspace(&self) -> Option<just_runtime::TsWorkspace> {
        self.workspace.as_ref().map(|workspace| just_runtime::TsWorkspace {
            root: PathBuf::from(&workspace.path),
            trusted: workspace.trusted,
        })
    }

    /// TS 扩展的信任/启停会改变 base runtime options（显式 -e 列表）；
    /// 成功写入后必须失效编排器缓存并关闭空闲 pi 进程，下一次发送才会使用新选项。
    fn invalidate_runtime_after_extension_change(&self) {
        runtime_wiring::invalidate_all_runtime(&self.orchestrator);
    }
}

impl HooksManagementHost for AppHooksHost {
    fn workspace_label(&self) -> Option<String> {
        self.workspace.as_ref().map(|workspace| format!("{}（{}）", workspace.display_name, workspace.path))
    }

    fn hook_catalog(&self) -> HookCatalog {
        self.host.hook_catalog(self.hook_workspace().as_ref())
    }

    fn trust_hook(&self, key: &str) -> Result<(), String> {
        self.host.hooks().trust_hook(key, self.hook_workspace().as_ref())
    }

    fn set_hook_enabled(&self, key: &str, enabled: bool) -> Result<(), String> {
        self.host.hooks().set_hook_enabled(key, enabled, self.hook_workspace().as_ref())
    }

    fn trust_all_hooks(&self) -> Result<usize, String> {
        self.host.hooks().trust_all(self.hook_workspace().as_ref())
    }

    fn ts_catalog(&self) -> just_runtime::TsExtensionCatalog {
        runtime_wiring::ts_catalog_for(&self.host, self.workspace.as_ref())
    }

    fn trust_extension(&self, id: &str) -> Result<(), String> {
        let workspace = self.ts_workspace();
        let result = self.host.ts_extensions().trust(id, workspace.as_ref());
        if result.is_ok() {
            self.invalidate_runtime_after_extension_change();
        }
        result
    }

    fn set_extension_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        let workspace = self.ts_workspace();
        let result = self.host.ts_extensions().set_enabled(id, enabled, workspace.as_ref());
        if result.is_ok() {
            self.invalidate_runtime_after_extension_change();
        }
        result
    }

    fn trust_all_extensions(&self) -> Result<usize, String> {
        let workspace = self.ts_workspace();
        let result = self.host.ts_extensions().trust_all(workspace.as_ref());
        if result.is_ok() {
            self.invalidate_runtime_after_extension_change();
        }
        result
    }

    fn mark_extensions_migrated(&self) -> Result<(), String> {
        self.host.ts_extensions().mark_migrated()
    }
}

/// 环境页宿主适配器：同步读取真实状态，保存验证通过后台命令执行。
struct AppEnvironmentBridge {
    orchestrator: SessionOrchestrator,
    commands: Sender<AppCommand>,
}

impl EnvironmentHost for AppEnvironmentBridge {
    fn snapshot(&self) -> EnvironmentSnapshot {
        runtime_wiring::environment_snapshot(&self.orchestrator)
    }

    fn submit_pwsh7_path(&self, path: String) {
        let _ = self.commands.send(AppCommand::SetPwsh7Path { path });
    }
}

/// 根视图的纯导航/外观状态（不依赖 GPUI，可用 self-check 验证）。
#[derive(Debug, Clone, PartialEq)]
pub struct AppUiState {
    /// 主题（默认深色）。
    pub theme: ThemeMode,
    /// 左侧栏是否展开（默认展开）。
    pub sidebar_open: bool,
    /// 右侧审阅面板是否展开（默认收起）。
    pub review_open: bool,
    /// 当前审阅 tab。
    pub review_tab: ReviewTab,
    /// 是否显示设置页。
    pub settings_open: bool,
    /// 当前设置分类。
    pub settings_section: SettingsSection,
    /// 选中的工作区 id。
    pub selected_workspace_id: Option<String>,
    /// 选中的对话 id。
    pub selected_conversation_id: Option<String>,
    /// 当前模态。
    pub modal: Option<AppModalKind>,
    /// 中央工作区显示对话、工作流地图还是目录页。
    pub center_view: CenterView,
    /// 侧栏折叠的工作区 id（持久化到界面偏好）。
    pub collapsed_workspaces: Vec<String>,
}

impl Default for AppUiState {
    fn default() -> Self {
        Self::new(ThemeMode::Dark)
    }
}

impl AppUiState {
    /// 以指定主题创建默认导航状态。
    pub fn new(theme: ThemeMode) -> Self {
        Self {
            theme,
            sidebar_open: true,
            review_open: false,
            review_tab: ReviewTab::Session,
            settings_open: false,
            settings_section: SettingsSection::General,
            selected_workspace_id: None,
            selected_conversation_id: None,
            modal: None,
            center_view: CenterView::Conversation,
            collapsed_workspaces: Vec::new(),
        }
    }

    /// 折叠/展开工作区分组（单击工作区标题只折叠，不清空选中会话）。
    pub fn toggle_workspace_collapsed(&mut self, workspace_id: &str) {
        if let Some(position) = self.collapsed_workspaces.iter().position(|id| id == workspace_id) {
            self.collapsed_workspaces.remove(position);
        } else {
            self.collapsed_workspaces.push(workspace_id.to_owned());
        }
    }

    /// 工作区是否处于折叠状态。
    pub fn is_workspace_collapsed(&self, workspace_id: &str) -> bool {
        self.collapsed_workspaces.iter().any(|id| id == workspace_id)
    }

    /// 切换左侧栏。
    pub fn toggle_sidebar(&mut self) {
        self.sidebar_open = !self.sidebar_open;
    }

    /// 展开/收起审阅面板。
    pub fn toggle_review(&mut self) {
        self.review_open = !self.review_open;
    }

    /// 进入设置页并清掉可能的模态。
    pub fn open_settings(&mut self) {
        self.settings_open = true;
        self.modal = None;
    }

    /// 退出设置页。
    pub fn close_settings(&mut self) {
        self.settings_open = false;
    }

    /// 打开模态。
    pub fn open_modal(&mut self, modal: AppModalKind) {
        self.modal = Some(modal);
    }

    /// 关闭模态。
    pub fn close_modal(&mut self) {
        self.modal = None;
    }

    /// 选择工作区（切换时清空当前对话选择）。
    pub fn select_workspace(&mut self, workspace_id: Option<String>) {
        if self.selected_workspace_id != workspace_id {
            self.selected_workspace_id = workspace_id;
            self.selected_conversation_id = None;
        }
    }

    /// 选择对话。
    pub fn select_conversation(&mut self, conversation_id: Option<String>) {
        self.selected_conversation_id = conversation_id;
    }

    /// 设置中央工作区模式。
    pub fn set_center_view(&mut self, center_view: CenterView) {
        self.center_view = center_view;
    }

    /// Esc 的逐层关闭顺序：模态 → 设置 → 审阅面板。
    pub fn dismiss_top_layer(&mut self) -> bool {
        if self.modal.take().is_some() {
            true
        } else if self.settings_open {
            self.settings_open = false;
            true
        } else if self.review_open {
            self.review_open = false;
            true
        } else {
            false
        }
    }

    /// 中央空态文案（全部真实状态，不虚构数据）。
    pub fn center_empty_copy(
        &self,
        has_workspaces: bool,
        has_conversations: bool,
    ) -> (&'static str, &'static str) {
        if !has_workspaces {
            ("还没有工作区", "添加一个本地目录作为工作区，然后开始新的对话。")
        } else if self.selected_workspace_id.is_none() {
            ("选择一个工作区", "从左侧选择一个工作区，或添加新的工作区。")
        } else if has_conversations {
            ("选择一个对话", "从左侧打开已有对话，或新建一个对话。")
        } else {
            ("这个工作区还没有对话", "新建一个对话，向 Just 描述你想完成的任务。")
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LayoutResizeTarget {
    Sidebar,
    Review,
}

/// 后台异步目录操作的结果（导入技能 / MCP 连接测试 / 单服重启）。
struct PendingCatalogResult {
    workspace_id: Option<String>,
    result: HostResult,
    notice: String,
    failure_label: &'static str,
    toast: Option<String>,
}

/// 首次迁移向导的界面状态。
struct CatalogMigrationUi {
    plan: PiMigrationPlan,
    selected: std::collections::BTreeSet<String>,
    error: Option<String>,
}

/// Just Agent 真实导航根视图。
///
/// 主线程边界：所有 GPUI 回调/render 只更新内存模型或向 `AppBackend` / `ChatWorker` 的 channel
/// 入队；SQLite、文件系统与 pi 调用全部在后台线程执行。`orchestrator` 字段仅用于在创建聊天视图时
/// 克隆句柄，不直接调用；窗口释放时把最后一个 clone 移交给后台关闭线程，避免在 UI 线程等待 pi。
pub struct JustAgentApp {
    orchestrator: Option<SessionOrchestrator>,
    backend: AppBackend,
    store: SqliteStore,
    settings_service: SettingsService,
    ui: AppUiState,
    workspaces: Vec<Workspace>,
    conversations: Vec<ConversationMeta>,
    #[allow(dead_code)]
    settings_summary: SettingsSummary,
    chat_view: Option<Entity<ChatView>>,
    chat_conversation_id: Option<String>,
    workspace_path_input: Entity<TextInput>,
    workspace_name_input: Entity<TextInput>,
    rename_input: Entity<TextInput>,
    start_instruction_input: Entity<TextInput>,
    run_max_rounds_input: Entity<TextInput>,
    workflow_answer_input: Entity<TextInput>,
    trust_workspace: bool,
    modal_error: Option<String>,
    rename_target_id: Option<String>,
    workspace_rename_target: Option<String>,
    last_sidebar_click: Option<(String, Instant)>,
    delete_target_id: Option<String>,
    deferred_workspace_path: Option<String>,
    deferred_modal_text: Option<String>,
    deferred_rename_text: Option<String>,
    deferred_start_instruction: Option<String>,
    deferred_run_max_rounds: Option<String>,
    deferred_workflow_answer: Option<String>,
    clear_workspace_inputs_on_render: bool,
    error_banner: Option<String>,
    toast: Option<String>,
    /// 当前已排定自动清除任务的 toast 文本（相同文本不重复排程）。
    toast_scheduled: Option<String>,
    focus_handle: FocusHandle,
    did_initial_focus: bool,
    modal_action_in_flight: bool,
    conversation_creating: bool,
    workflow: Option<WorkflowSnapshot>,
    map_view: Option<Entity<WorkflowMapView>>,
    map_workspace_id: Option<String>,
    map_selection: FlowSelection,
    intent_queue: Arc<Mutex<Vec<WorkflowIntent>>>,
    drawer_open: bool,
    last_pending_interaction_id: Option<String>,
    settings_page: Option<Entity<SettingsPage>>,
    workbench: Option<WorkbenchSnapshot>,
    timeline_view: Option<Entity<TaskTimelineView>>,
    timeline_conversation_id: Option<String>,
    timeline_host: Arc<dyn TaskTimelineHost>,
    timeline_service: Arc<TaskTimelineService>,
    timeline_loading: bool,
    timeline_auto_opened: HashSet<String>,
    timeline_pending_messages: Arc<Mutex<Vec<(String, String)>>>,
    timeline_import_slot: Arc<Mutex<Option<TimelineImportPick>>>,
    timeline_window_handle: Arc<Mutex<Option<isize>>>,
    shared_ui: Arc<Mutex<SharedUiState>>,
    last_applied_preferences: Option<UiPreferencesSnapshot>,
    last_compaction_sent: Option<(bool, u8)>,
    /// 是否已收到至少一次后台真实状态；在此之前不能把默认偏好当作已加载偏好应用。
    backend_ready: bool,
    reduce_motion: bool,
    /// 视图切换纪元：仅用于让 reveal 动画在切页/切工作区时重播；不影响运行状态。
    view_epoch: u64,
    sidebar_width: f32,
    review_width: f32,
    layout_resize: Option<(LayoutResizeTarget, f32, f32)>,
    // --- JA-31 新增状态 ---
    /// 全部主对话（含归档/其它工作区）。
    all_conversations: Vec<ConversationMeta>,
    /// 内存中的权威界面偏好快照（含应用自有字段）。
    shared_prefs: Arc<Mutex<UiPreferencesSnapshot>>,
    /// 通用模态输入框（项目目录路径等）。
    modal_input: Entity<TextInput>,
    /// 新建任务弹窗：目标工作区（None = 临时工作区）。
    new_task_workspace_id: Option<String>,
    new_task_preset_id: Option<String>,
    new_task_presets: Vec<PromptPresetSummary>,
    new_task_resolved_default: Option<String>,
    workspace_directory_target: Option<String>,
    delete_workspace_target: Option<String>,
    restart_target_id: Option<String>,
    rewind_modal: Option<RewindModalState>,
    menu: Option<OpenMenu>,
    open_with_apps: Option<Vec<just_desktop::OpenWithApp>>,
    context_usage: Option<ContextUsageView>,
    goal_state: Option<GoalUiState>,
    rewind_state: Option<RewindState>,
    catalog_view: Option<Entity<CatalogView>>,
    settings_catalog_views: Vec<Entity<CatalogView>>,
    catalog_snapshot: Option<just_catalog::CatalogSnapshot>,
    catalog_loading: bool,
    catalog_workspace_id: Option<String>,
    picker_result: PickerSlot,
    /// 应用内共享的唯一目录服务（宿主视图、独立目录页与 MCP 连接状态缓存共用）。
    catalog: Catalog,
    /// 异步目录操作（导入技能 / MCP 测试连接 / 重启）的结果槽，由 pump 任务轮询并回写目录视图。
    catalog_import_result: Arc<Mutex<Option<PendingCatalogResult>>>,
    /// 后台扫描 pi 技能/MCP 迁移计划的结果槽。
    catalog_migration_result: Arc<Mutex<Option<Result<PiMigrationPlan, String>>>>,
    /// 首次迁移向导的界面状态（未弹出时为 None）。
    catalog_migration: Option<CatalogMigrationUi>,
    /// 目录视图请求打开“新建工作区”模态。
    catalog_add_workspace_requested: Arc<AtomicBool>,
    /// 本次新建工作区由设置页的目录视图发起：完成后留在设置页并自动选中。
    catalog_workspace_created_in_settings: bool,
    deferred_chat_draft: Option<String>,
    deferred_polish_result: Option<Result<String, String>>,
    steer_input: Entity<TextInput>,
    steer_visible: bool,
    clear_steer_on_render: bool,
    chat_event_subscription: Option<Subscription>,
    chat_prefs_applied: Option<ChatPreferences>,
    window_handle: Option<isize>,
    /// 托盘线程是否已启动/关闭拦截回调是否已安装（仅首次渲染安装）。
    tray_started: bool,
    /// 托盘「退出」置位，关闭拦截回调看到后放行真正关闭窗口。
    tray_force_exit: Arc<AtomicBool>,
    window_active_hint: bool,
    last_view_state_sent: Option<(Option<String>, bool)>,
    last_notification_poll: Instant,
    toast_reveal_path: Option<String>,
    workbench_dirty: bool,
    last_workbench_reload: Instant,
    /// 当前选中会话所在主树的子代理快照（由后台 manager 推送）。
    subagent_snapshot: Option<SubagentsSnapshot>,
    /// 右栏「会话」面板的展开状态（分栏折叠不持久化）。
    session_panel_state: SessionPanelState,
    /// 会话面板分栏标题悬停态（用于悬停才显示折叠箭头）。
    session_panel_hover_section: Option<&'static str>,
    /// 子代理运行耗时每秒刷新节流。
    last_subagent_tick: Instant,
    /// 仅 debug 走查用：一次性动作（回退预览 / 目标创建）已提交标记。
    #[allow(dead_code)]
    dev_action_sent: bool,
    _subscriptions: Vec<Subscription>,
    _pump_task: Task<()>,
    _release_subscription: Subscription,
    /// just-runtime 装配（Host + 回环桥）；必须存活到应用结束。
    runtime: Option<Arc<RuntimeWiring>>,
    /// 设置页注入的 Hooks/TS 管理视图。
    hooks_view: Option<Entity<HooksExtensionsView>>,
    /// 设置页注入的环境检测视图。
    environment_view: Option<Entity<EnvironmentSettingsView>>,
    /// 启动 Hook 审查模态（三选项）。
    startup_hooks_review: Option<HooksReviewModal>,
    /// 首次升级 TS 扩展迁移提示。
    startup_ts_migration: Option<TsMigrationModal>,
    startup_hooks_review_checked: bool,
}

impl JustAgentApp {
    /// 创建根视图并立即返回：工作区/对话/设置摘要由 `AppBackend` 后台加载；不自动选择工作区，
    /// 未选工作区时显示真实空态。
    pub fn new(
        orchestrator: SessionOrchestrator,
        data_dir: PathBuf,
        plugins_dir: PathBuf,
        theme: ThemeMode,
        cx: &mut Context<Self>,
    ) -> Self {
        let workspace_path_input = cx.new(|cx| {
            TextInput::new("workspace-path-input", "输入或粘贴工作区目录路径，或点击「浏览…」选择", theme, cx)
        });
        let workspace_name_input =
            cx.new(|cx| TextInput::new("workspace-name-input", "显示名称（可选）", theme, cx));
        let rename_input =
            cx.new(|cx| TextInput::new("rename-conversation-input", "输入新的对话标题", theme, cx));
        let start_instruction_input = cx.new(|cx| {
            TextInput::new(
                "workflow-start-instruction",
                "启动说明（默认：按已制定的计划开始执行）",
                theme,
                cx,
            )
        });
        let run_max_rounds_input =
            cx.new(|cx| TextInput::new("workflow-max-rounds", "最大轮次（默认 32）", theme, cx));
        let workflow_answer_input =
            cx.new(|cx| TextInput::new("workflow-interaction-answer", "输入你的回答", theme, cx));
        let modal_input = cx.new(|cx| TextInput::new("app-modal-input", "输入路径", theme, cx));
        let steer_input =
            cx.new(|cx| TextInput::new("running-steer-input", "运行中发送（引导/排队）…", theme, cx));
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe(&modal_input, |this, _input, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Submitted) {
                this.confirm_modal_input(cx);
            }
        }));
        subscriptions.push(cx.subscribe(&steer_input, |this, _input, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Submitted) {
                this.submit_steer(cx);
            }
        }));
        subscriptions.push(cx.subscribe(
            &workspace_path_input,
            |this, _input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Submitted) {
                    this.try_create_workspace(cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &workspace_name_input,
            |this, _input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Submitted) {
                    this.try_create_workspace(cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe(&rename_input, |this, _input, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Submitted) {
                this.confirm_rename(cx);
            }
        }));
        subscriptions.push(cx.subscribe(
            &start_instruction_input,
            |this, _input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Submitted) {
                    this.confirm_start_workflow(cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &run_max_rounds_input,
            |this, _input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Submitted) {
                    this.confirm_start_workflow(cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &workflow_answer_input,
            |this, _input, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Submitted) {
                    this.confirm_workflow_answer(cx);
                }
            },
        ));
        let shared_ui = Arc::new(Mutex::new(SharedUiState::default()));
        let intent_queue = Arc::new(Mutex::new(Vec::new()));
        let pump_shared = Arc::clone(&shared_ui);
        let catalog = Catalog::new(orchestrator.store().clone(), data_dir.join("skills"))
            .with_default_external_skill_roots();
        let timeline = Arc::new(TaskTimelineService::new(orchestrator.store().clone()));
        let timeline_pending_messages = Arc::new(Mutex::new(Vec::new()));
        let timeline_import_slot: Arc<Mutex<Option<TimelineImportPick>>> = Arc::new(Mutex::new(None));
        let timeline_window_handle = Arc::new(Mutex::new(None));
        let mut startup_error = None;
        let runtime = match RuntimeWiring::build(
            &orchestrator,
            &data_dir,
            &plugins_dir,
            catalog.clone(),
            Arc::clone(&timeline),
        ) {
            Ok(wiring) => Some(Arc::new(wiring)),
            Err(error) => {
                startup_error = Some(format!("运行时基座初始化失败：{error}"));
                None
            }
        };
        if let Some(wiring) = &runtime {
            let probe_orchestrator = orchestrator.clone();
            let probe_host = wiring.host.clone();
            let spawn_result =
                std::thread::Builder::new().name("just-pwsh7-probe".to_owned()).spawn(move || {
                    let override_path = probe_orchestrator.settings().pwsh7_path_override().ok().flatten();
                    let outcome = match override_path.as_deref() {
                        Some(path) => PwshService::discover(Some(Path::new(path))),
                        None => PwshService::discover(None),
                    };
                    let service = outcome.ok();
                    probe_orchestrator.set_pwsh7(service.clone());
                    probe_host.set_pwsh7(service);
                    runtime_wiring::invalidate_all_runtime(&probe_orchestrator);
                });
            if let Err(error) = spawn_result {
                startup_error = Some(format!("启动 PowerShell 7 探测线程失败：{error}"));
            }
        }
        let backend = AppBackend::spawn_with_catalog_and_runtime(
            orchestrator.clone(),
            data_dir.clone(),
            plugins_dir,
            catalog.clone(),
            runtime.as_ref().map(|wiring| wiring.host.clone()),
            Arc::clone(&timeline),
            runtime.as_ref().map(|wiring| wiring.manager.clone()),
        );
        let receiver = orchestrator.subscribe();
        let pump_task = cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                let result = weak.update(cx, |this, cx| {
                    let mut changed = false;
                    let mut needs_refresh = false;
                    while let Ok(event) = receiver.try_recv() {
                        let selected_matches = this.ui.selected_conversation_id.as_deref()
                            == Some(event.conversation_id.as_str());
                        match &event.kind {
                            SessionEventKind::ConversationDeleted => {
                                if this.ui.selected_conversation_id.as_deref()
                                    == Some(event.conversation_id.as_str())
                                {
                                    this.ui.select_conversation(None);
                                    this.chat_view = None;
                                    this.chat_conversation_id = None;
                                }
                                if this.rename_target_id.as_deref() == Some(event.conversation_id.as_str()) {
                                    this.rename_target_id = None;
                                }
                                needs_refresh = true;
                            }
                            SessionEventKind::ConversationUpdated { .. } => {
                                needs_refresh = true;
                            }
                            SessionEventKind::TurnChanged { .. } => {
                                needs_refresh = true;
                                if selected_matches {
                                    this.workbench_dirty = true;
                                }
                            }
                            SessionEventKind::StatusChanged { .. }
                            | SessionEventKind::ProcessExited { .. }
                            | SessionEventKind::SessionClosed
                            | SessionEventKind::InteractionPending { .. }
                            | SessionEventKind::InteractionResolved { .. }
                            | SessionEventKind::GoalChanged { .. }
                            | SessionEventKind::RewindApplied { .. } => {
                                needs_refresh = true;
                            }
                            SessionEventKind::EntryUpserted { .. }
                            | SessionEventKind::EntryRemoved { .. } => {
                                if selected_matches {
                                    this.workbench_dirty = true;
                                }
                            }
                            SessionEventKind::Error { .. } => {
                                needs_refresh = true;
                            }
                            SessionEventKind::HookStarted { .. }
                            | SessionEventKind::HookCompleted { .. }
                            | SessionEventKind::HookNotice { .. } => {}
                        }
                    }
                    if needs_refresh {
                        if let Err(err) = this.backend.submit(AppCommand::RefreshState) {
                            this.error_banner = Some(err);
                        }
                        changed = true;
                    }
                    // 选中会话的工作台/时间线随真实事件节流刷新（最多 500ms 一次）。
                    if this.drain_picker_result(cx) {
                        changed = true;
                    }
                    if this.drain_catalog_import_result(cx) {
                        changed = true;
                    }
                    if this.drain_catalog_migration_plan(cx) {
                        changed = true;
                    }
                    if this.drain_catalog_add_workspace_request(cx) {
                        changed = true;
                    }
                    if this.workbench_dirty
                        && this.last_workbench_reload.elapsed() >= Duration::from_millis(500)
                    {
                        this.workbench_dirty = false;
                        this.last_workbench_reload = Instant::now();
                        if let Some(conversation_id) = this.ui.selected_conversation_id.clone() {
                            let _ = this
                                .backend
                                .submit(AppCommand::LoadWorkbench { conversation_id: Some(conversation_id) });
                        }
                        changed = true;
                    }
                    while let Some(notice) = this.backend.try_recv_notice() {
                        this.apply_backend_notice(notice, cx);
                        changed = true;
                    }
                    let intents = this
                        .intent_queue
                        .lock()
                        .map(|mut queue| std::mem::take(&mut *queue))
                        .unwrap_or_default();
                    for intent in intents {
                        this.handle_workflow_intent(intent, cx);
                        changed = true;
                    }
                    let timeline_pick =
                        this.timeline_import_slot.lock().ok().and_then(|mut guard| guard.take());
                    if let Some((conversation_id, result)) = timeline_pick {
                        if let Some(view) = &this.timeline_view {
                            if view.read(cx).conversation_id() == conversation_id {
                                view.update(cx, |view, cx| {
                                    view.receive_import_file(&conversation_id, result, cx);
                                });
                                changed = true;
                            }
                        }
                    }
                    let pending_timeline_messages = this
                        .timeline_pending_messages
                        .lock()
                        .map(|mut queue| std::mem::take(&mut *queue))
                        .unwrap_or_default();
                    for (conversation_id, text) in pending_timeline_messages {
                        match this.backend.submit(AppCommand::SendWithMode {
                            conversation_id,
                            text,
                            mode: SendMode::FollowUp,
                        }) {
                            Ok(()) => changed = true,
                            Err(err) => this.error_banner = Some(format!("通知智能体失败：{err}")),
                        }
                    }
                    let (preferences, close_requested, archived_action) = {
                        if let Ok(mut state) = pump_shared.lock() {
                            let close = state.close_settings_requested;
                            state.close_settings_requested = false;
                            let archived = state.pending_archived_action.take();
                            (state.preferences.clone(), close, archived)
                        } else {
                            (SettingsUiPreferences::default(), false, None)
                        }
                    };
                    if close_requested {
                        this.close_settings(cx);
                        changed = true;
                    }
                    if let Some((action, conversation_id)) = archived_action {
                        this.handle_archived_action(action, conversation_id, cx);
                        changed = true;
                    }
                    if this.backend_ready {
                        let snapshot = {
                            let mut guard =
                                this.shared_prefs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                            guard.apply_settings_ui(&preferences);
                            guard.clone()
                        };
                        let compaction = (snapshot.auto_compaction, snapshot.compaction_threshold);
                        if this.last_applied_preferences.as_ref() != Some(&snapshot) {
                            let first_application = this.last_applied_preferences.is_none();
                            this.last_applied_preferences = Some(snapshot.clone());
                            if first_application {
                                this.apply_reduce_motion(snapshot.reduce_motion, cx);
                            } else {
                                this.apply_preferences(snapshot, cx);
                            }
                            changed = true;
                        }
                        if this.last_compaction_sent != Some(compaction) {
                            this.last_compaction_sent = Some(compaction);
                            let _ = this.backend.submit(AppCommand::ApplyCompactionSettings {
                                enabled: compaction.0,
                                threshold_percent: compaction.1,
                            });
                        }
                    }
                    // 系统通知点击队列（2Hz 低成本轮询；视图销毁时 pump 停止）。
                    if this.last_notification_poll.elapsed() >= Duration::from_millis(500) {
                        this.last_notification_poll = Instant::now();
                        if let Some(session_id) = just_desktop::take_activated_session() {
                            this.handle_notification_activation(session_id, cx);
                            changed = true;
                        }
                    }
                    // 把窗口焦点/选中会话同步给后台通知线程（未变化不发命令）。
                    let view_state = (this.ui.selected_conversation_id.clone(), this.window_active_hint);
                    if this.last_view_state_sent.as_ref() != Some(&view_state) {
                        this.last_view_state_sent = Some(view_state.clone());
                        let _ = this.backend.submit(AppCommand::SetViewState {
                            selected_conversation_id: view_state.0,
                            window_active: view_state.1,
                        });
                    }
                    if this.ui.review_open
                        && this.ui.review_tab == ReviewTab::Session
                        && this.last_subagent_tick.elapsed() >= Duration::from_secs(1)
                    {
                        let has_running = this
                            .session_subagent_items()
                            .iter()
                            .any(|item| item.status == SessionSubagentStatus::Running);
                        if has_running {
                            this.last_subagent_tick = Instant::now();
                            changed = true;
                        }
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
        let release_subscription = cx.on_release(|this, _cx| {
            this.backend.shutdown_nonblocking();
            // 把最后一个 orchestrator clone 移交后台线程执行 close_all 与 Drop，
            // 避免在 GPUI 释放回调/主线程上等待 pi 子进程退出。
            if let Some(orchestrator) = this.orchestrator.take() {
                let _ = std::thread::Builder::new().name("just-app-shutdown".to_owned()).spawn(move || {
                    let _ = orchestrator.close_all();
                });
            }
        });
        let focus_handle = cx.focus_handle();
        let store = orchestrator.store().clone();
        let settings_service = SettingsService::new(store.clone());
        let timeline_host: Arc<dyn TaskTimelineHost> = Arc::new(AppTaskTimelineHost {
            timeline: Arc::clone(&timeline),
            pending_messages: Arc::clone(&timeline_pending_messages),
            picker_slot: Arc::clone(&timeline_import_slot),
            window_handle: Arc::clone(&timeline_window_handle),
        });
        let app = Self {
            orchestrator: Some(orchestrator),
            backend,
            store,
            settings_service,
            ui: AppUiState::new(theme),
            workspaces: Vec::new(),
            conversations: Vec::new(),
            settings_summary: SettingsSummary::default(),
            chat_view: None,
            chat_conversation_id: None,
            workspace_path_input,
            workspace_name_input,
            rename_input,
            start_instruction_input,
            run_max_rounds_input,
            workflow_answer_input,
            trust_workspace: false,
            modal_error: None,
            rename_target_id: None,
            workspace_rename_target: None,
            last_sidebar_click: None,
            delete_target_id: None,
            deferred_workspace_path: None,
            deferred_modal_text: None,
            deferred_rename_text: None,
            deferred_start_instruction: None,
            deferred_run_max_rounds: None,
            deferred_workflow_answer: None,
            clear_workspace_inputs_on_render: false,
            error_banner: startup_error,
            toast: None,
            toast_scheduled: None,
            focus_handle,
            did_initial_focus: false,
            modal_action_in_flight: false,
            conversation_creating: false,
            workflow: None,
            map_view: None,
            map_workspace_id: None,
            map_selection: FlowSelection::None,
            intent_queue,
            drawer_open: false,
            last_pending_interaction_id: None,
            settings_page: None,
            workbench: None,
            timeline_view: None,
            timeline_conversation_id: None,
            timeline_host,
            timeline_service: Arc::clone(&timeline),
            timeline_loading: false,
            timeline_auto_opened: HashSet::new(),
            timeline_pending_messages,
            timeline_import_slot,
            timeline_window_handle,
            shared_ui,
            last_applied_preferences: None,
            last_compaction_sent: None,
            backend_ready: false,
            reduce_motion: false,
            view_epoch: 0,
            sidebar_width: SIDEBAR_WIDTH,
            review_width: REVIEW_PANEL_WIDTH,
            layout_resize: None,
            all_conversations: Vec::new(),
            shared_prefs: Arc::new(Mutex::new(UiPreferencesSnapshot::default())),
            tray_started: false,
            tray_force_exit: Arc::new(AtomicBool::new(false)),
            modal_input,
            new_task_workspace_id: None,
            new_task_preset_id: None,
            new_task_presets: Vec::new(),
            new_task_resolved_default: None,
            workspace_directory_target: None,
            delete_workspace_target: None,
            restart_target_id: None,
            rewind_modal: None,
            menu: None,
            open_with_apps: None,
            context_usage: None,
            goal_state: None,
            rewind_state: None,
            catalog_view: None,
            settings_catalog_views: Vec::new(),
            catalog_snapshot: None,
            catalog_loading: false,
            catalog_workspace_id: None,
            picker_result: Arc::new(Mutex::new(None)),
            catalog,
            catalog_import_result: Arc::new(Mutex::new(None)),
            catalog_migration_result: Arc::new(Mutex::new(None)),
            catalog_migration: None,
            catalog_add_workspace_requested: Arc::new(AtomicBool::new(false)),
            catalog_workspace_created_in_settings: false,
            deferred_chat_draft: None,
            deferred_polish_result: None,
            steer_input,
            steer_visible: false,
            clear_steer_on_render: false,
            chat_event_subscription: None,
            chat_prefs_applied: None,
            window_handle: None,
            window_active_hint: false,
            last_view_state_sent: None,
            last_notification_poll: Instant::now(),
            toast_reveal_path: None,
            workbench_dirty: false,
            last_workbench_reload: Instant::now() - Duration::from_secs(10),
            subagent_snapshot: None,
            session_panel_state: SessionPanelState::default(),
            session_panel_hover_section: None,
            last_subagent_tick: Instant::now(),
            dev_action_sent: false,
            _subscriptions: subscriptions,
            _pump_task: pump_task,
            _release_subscription: release_subscription,
            runtime,
            hooks_view: None,
            environment_view: None,
            startup_hooks_review: None,
            startup_ts_migration: None,
            startup_hooks_review_checked: false,
        };
        // 首次启动：标志缺失时后台扫描 pi 当前生效的技能与 MCP，结果到达后弹出迁移向导。
        if !app.catalog.migration_completed().unwrap_or(true) {
            let catalog_for_scan = app.catalog.clone();
            let slot = Arc::clone(&app.catalog_migration_result);
            let _ = std::thread::Builder::new().name("just-app-catalog-migration-scan".to_owned()).spawn(
                move || {
                    let plan =
                        catalog_for_scan.plan_pi_migration().map_err(|error| error.message().to_owned());
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(plan);
                    }
                },
            );
        }
        app
    }

    /// 只读访问导航状态（调试/测试）。
    #[allow(dead_code)]
    pub fn ui_state(&self) -> &AppUiState {
        &self.ui
    }

    // -----------------------------------------------------------------------
    // JA-31：偏好、菜单、模态、ChatView 事件与通知接线
    // -----------------------------------------------------------------------

    /// 当前界面偏好对应的聊天界面偏好（ChatView builder / 热更新）。
    fn current_chat_preferences(&self) -> ChatPreferences {
        let guard = self.shared_prefs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.chat_preferences()
    }

    /// 当前默认发送模式（后端 SendMode）。
    fn current_send_mode(&self) -> SendMode {
        let guard = self.shared_prefs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.send_mode()
    }

    /// 修改并持久化界面偏好（内存即时生效；落库交给后台线程）。
    fn mutate_preferences(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut UiPreferencesSnapshot),
    ) {
        let snapshot = {
            let mut guard = self.shared_prefs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            mutate(&mut guard);
            guard.clone()
        };
        if let Ok(mut state) = self.shared_ui.lock() {
            state.preferences = snapshot.to_settings_ui();
        }
        self.last_applied_preferences = Some(snapshot.clone());
        self.apply_preferences(snapshot.clone(), cx);
        let _ = self.backend.submit(AppCommand::SaveUiPreferences { snapshot: Box::new(snapshot) });
    }

    fn copy_to_clipboard(&mut self, text: String, toast: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.toast = Some(toast.to_owned());
        self.toast_reveal_path = None;
        cx.notify();
    }

    fn catalog_for_app(&self) -> Catalog {
        self.catalog.clone()
    }

    /// 工作区选择/列表/信任变化后：设置页内嵌目录视图跟随应用工作区（或刷新用户自选项目），独立目录页重载快照。
    fn after_app_workspace_state_change(&mut self, cx: &mut Context<Self>) {
        let selected = self.ui.selected_workspace_id.clone();
        let views = self.settings_catalog_views.clone();
        for view in views {
            let selected = selected.clone();
            view.update(cx, |view, cx| {
                if view.follows_app_workspace() {
                    if view.current_workspace_id() == selected.as_deref() {
                        view.refresh();
                    } else {
                        view.follow_app_workspace(selected.clone());
                    }
                } else {
                    view.refresh();
                }
                cx.notify();
            });
        }
        if let Some(view) = self.catalog_view.clone() {
            let selected_for_view = selected.clone();
            view.update(cx, |view, cx| {
                if view.current_workspace_id() != selected_for_view.as_deref() {
                    view.follow_app_workspace(selected_for_view);
                } else {
                    view.refresh();
                }
                cx.notify();
            });
        }
        if matches!(self.ui.center_view, CenterView::Catalog(_)) {
            self.load_catalog_snapshot(selected, cx);
        }
    }

    fn load_catalog_snapshot(&mut self, workspace_id: Option<String>, cx: &mut Context<Self>) {
        self.catalog_loading = true;
        if let Err(err) = self.backend.submit(AppCommand::LoadCatalog { workspace_id }) {
            self.catalog_loading = false;
            self.error_banner = Some(format!("加载目录失败：{err}"));
        }
        cx.notify();
    }

    #[cfg(debug_assertions)]
    fn open_catalog(&mut self, tab: CatalogTab, cx: &mut Context<Self>) {
        self.menu = None;
        self.ui.set_center_view(CenterView::Catalog(tab));
        self.view_epoch = self.view_epoch.wrapping_add(1);
        let theme = self.ui.theme;
        let _ = theme;
        if let Some(view) = self.catalog_view.clone() {
            view.update(cx, |view, cx| {
                view.set_tab(tab);
                cx.notify();
            });
        }
        self.load_catalog_snapshot(self.ui.selected_workspace_id.clone(), cx);
        cx.notify();
    }

    fn open_settings_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.ui.open_settings();
        self.ui.settings_section = section;
        self.menu = None;
        if let Ok(mut state) = self.shared_ui.lock() {
            state.close_settings_requested = false;
        }
        self.error_banner = None;
        self.ensure_settings_page(cx);
        if let Some(page) = &self.settings_page {
            page.update(cx, |page, cx| {
                page.set_active_section(section);
                cx.notify();
            });
        }
        self.sync_settings_archived(cx);
        if matches!(section, SettingsSection::Extensions | SettingsSection::McpServers) {
            self.load_catalog_snapshot(self.ui.selected_workspace_id.clone(), cx);
        }
        cx.notify();
    }

    fn open_new_task_modal(&mut self, cx: &mut Context<Self>) {
        self.ui.open_modal(AppModalKind::NewTask);
        self.modal_error = None;
        self.modal_action_in_flight = false;
        self.menu = None;
        self.new_task_workspace_id = self.ui.selected_workspace_id.clone();
        self.new_task_preset_id = None;
        self.new_task_presets.clear();
        self.new_task_resolved_default = None;
        let workspace_id = self.new_task_workspace_id.clone();
        let _ = self.backend.submit(AppCommand::LoadNewConversationOptions { workspace_id });
        cx.notify();
    }

    fn select_new_task_workspace(&mut self, workspace_id: Option<String>, cx: &mut Context<Self>) {
        self.new_task_workspace_id = workspace_id.clone();
        self.new_task_preset_id = None;
        self.modal_error = None;
        let _ = self.backend.submit(AppCommand::LoadNewConversationOptions { workspace_id });
        cx.notify();
    }

    fn confirm_new_task(&mut self, cx: &mut Context<Self>) {
        if self.modal_action_in_flight || self.conversation_creating {
            return;
        }
        let preset_id = self.new_task_preset_id.clone();
        let result = match self.new_task_workspace_id.clone() {
            Some(workspace_id) => {
                self.backend.submit(AppCommand::CreateConversation { workspace_id, preset_id })
            }
            None => self.backend.submit(AppCommand::CreateTempConversation { preset_id }),
        };
        match result {
            Ok(()) => {
                self.modal_action_in_flight = true;
                self.conversation_creating = true;
                self.modal_error = None;
                self.ui.close_modal();
            }
            Err(err) => {
                self.modal_action_in_flight = false;
                self.conversation_creating = false;
                self.modal_error = Some(format!("新建任务失败：{err}"));
            }
        }
        cx.notify();
    }

    fn open_workspace_directory_modal(&mut self, workspace_id: String, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspaces.iter().find(|workspace| workspace.id == workspace_id).cloned()
        else {
            return;
        };
        self.workspace_directory_target = Some(workspace_id);
        self.modal_error = None;
        self.modal_action_in_flight = false;
        self.menu = None;
        self.deferred_modal_text = Some(workspace.path.clone());
        self.ui.open_modal(AppModalKind::WorkspaceDirectory);
        cx.notify();
    }

    fn confirm_modal_input(&mut self, cx: &mut Context<Self>) {
        if self.ui.modal == Some(AppModalKind::WorkspaceDirectory) {
            self.confirm_workspace_directory(cx);
        }
    }

    fn confirm_workspace_directory(&mut self, cx: &mut Context<Self>) {
        if self.modal_action_in_flight {
            return;
        }
        let Some(workspace_id) = self.workspace_directory_target.clone() else {
            return;
        };
        let path = self.modal_input.read(cx).content().trim().to_owned();
        if path.is_empty() {
            self.modal_error = Some("请输入项目目录路径".to_owned());
            cx.notify();
            return;
        }
        match self.backend.submit(AppCommand::UpdateWorkspaceDirectory { workspace_id, path }) {
            Ok(()) => {
                self.modal_action_in_flight = true;
                self.modal_error = None;
            }
            Err(err) => self.modal_error = Some(format!("提交目录更新失败：{err}")),
        }
        cx.notify();
    }

    fn open_delete_workspace_modal(&mut self, workspace_id: String, cx: &mut Context<Self>) {
        self.delete_workspace_target = Some(workspace_id);
        self.modal_error = None;
        self.modal_action_in_flight = false;
        self.menu = None;
        self.ui.open_modal(AppModalKind::DeleteWorkspace);
        cx.notify();
    }

    fn confirm_delete_workspace(&mut self, cx: &mut Context<Self>) {
        if self.modal_action_in_flight {
            return;
        }
        let Some(workspace_id) = self.delete_workspace_target.clone() else {
            return;
        };
        match self.backend.submit(AppCommand::DeleteWorkspace { workspace_id }) {
            Ok(()) => {
                self.modal_action_in_flight = true;
                self.modal_error = None;
            }
            Err(err) => self.modal_error = Some(format!("移除工作区失败：{err}")),
        }
        cx.notify();
    }

    fn open_restart_modal(&mut self, conversation_id: String, cx: &mut Context<Self>) {
        self.restart_target_id = Some(conversation_id);
        self.modal_error = None;
        self.modal_action_in_flight = false;
        self.menu = None;
        self.ui.open_modal(AppModalKind::RestartSession);
        cx.notify();
    }

    fn confirm_restart_session(&mut self, cx: &mut Context<Self>) {
        if self.modal_action_in_flight {
            return;
        }
        let Some(conversation_id) = self.restart_target_id.clone() else {
            return;
        };
        match self.backend.submit(AppCommand::RestartSessionProcess { conversation_id }) {
            Ok(()) => {
                self.modal_action_in_flight = true;
                self.modal_error = None;
            }
            Err(err) => self.modal_error = Some(format!("重启会话进程失败：{err}")),
        }
        cx.notify();
    }

    /// 确认回退：调用真实 rewind_conversation（文件模式/对话模式）。
    fn confirm_rewind_execute(&mut self, mode: RewindMode, cx: &mut Context<Self>) {
        let Some(state) = self.rewind_modal.clone() else {
            return;
        };
        if self.modal_action_in_flight {
            return;
        }
        match self.backend.submit(AppCommand::RewindExecute {
            conversation_id: state.conversation_id.clone(),
            entry_id: state.entry_id.clone(),
            mode,
        }) {
            Ok(()) => {
                self.modal_action_in_flight = true;
                self.modal_error = None;
            }
            Err(err) => self.modal_error = Some(format!("回退请求提交失败：{err}")),
        }
        cx.notify();
    }

    fn submit_steer(&mut self, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
            return;
        };
        let text = self.steer_input.read(cx).content().trim().to_owned();
        if text.is_empty() {
            self.error_banner = Some("请输入要发送的内容".to_owned());
            cx.notify();
            return;
        }
        let mode = self.current_send_mode();
        match self.backend.submit(AppCommand::SendWithMode { conversation_id, text, mode }) {
            Ok(()) => {
                self.clear_steer_on_render = true;
                self.error_banner = None;
            }
            Err(err) => self.error_banner = Some(format!("发送失败：{err}")),
        }
        cx.notify();
    }

    fn request_pick_files(&mut self, kind: AttachmentKind, cx: &mut Context<Self>) {
        let hwnd = self.window_handle.unwrap_or(0);
        let slot = Arc::clone(&self.picker_result);
        let spawned = std::thread::Builder::new().name("just-app-picker".to_owned()).spawn(move || {
            let result = just_desktop::pick_files(hwnd, true).map_err(|err| format!("{err}"));
            if let Ok(mut guard) = slot.lock() {
                *guard = Some((kind, result));
            }
        });
        if let Err(err) = spawned {
            self.error_banner = Some(format!("无法启动文件选择线程：{err}"));
        }
        cx.notify();
    }

    /// 把后台文件选择结果写入当前 ChatView 附件（文件不存在时提示并跳过）。
    fn drain_picker_result(&mut self, cx: &mut Context<Self>) -> bool {
        let pick = self.picker_result.lock().ok().and_then(|mut guard| guard.take());
        let Some((kind, result)) = pick else {
            return false;
        };
        match result {
            Ok(paths) if paths.is_empty() => {}
            Ok(paths) => {
                let mut attachments = Vec::new();
                let mut missing = Vec::new();
                for path in paths {
                    if path.is_file() {
                        attachments.push(ChatAttachment::new(path.to_string_lossy().into_owned(), kind));
                    } else {
                        missing.push(path.to_string_lossy().into_owned());
                    }
                }
                if !missing.is_empty() {
                    self.error_banner = Some(format!("以下文件不存在，已跳过：{}", missing.join("；")));
                }
                if !attachments.is_empty() {
                    if let Some(chat) = &self.chat_view {
                        chat.update(cx, |chat, cx| chat.add_attachments(attachments, cx));
                    }
                }
            }
            Err(err) => self.error_banner = Some(format!("选择文件失败：{err}")),
        }
        cx.notify();
        true
    }

    /// 回写后台目录操作结果（导入技能 / MCP 测试连接 / 重启）：刷新目录视图，保留用户在设置里选择的其它项目。
    fn drain_catalog_import_result(&mut self, cx: &mut Context<Self>) -> bool {
        let pending = self.catalog_import_result.lock().ok().and_then(|mut guard| guard.take());
        let Some(pending) = pending else {
            return false;
        };
        let PendingCatalogResult { workspace_id, result, notice, failure_label, toast } = pending;
        let outcome: Result<just_catalog::CatalogSnapshot, String> = match result {
            Ok(Some(snapshot)) => Ok(snapshot),
            Ok(None) => return true,
            Err(error) => Err(error.message().to_owned()),
        };
        if let Ok(snapshot) = &outcome {
            if snapshot.workspace_id == self.ui.selected_workspace_id {
                self.catalog_snapshot = Some(snapshot.clone());
            }
            if let Some(view) = self.catalog_view.clone() {
                let snapshot = snapshot.clone();
                view.update(cx, |view, cx| {
                    let same = view.current_workspace_id() == snapshot.workspace_id.as_deref();
                    if same {
                        view.set_snapshot(snapshot);
                    } else {
                        view.follow_app_workspace(snapshot.workspace_id.clone());
                    }
                    cx.notify();
                });
            }
            let views = self.settings_catalog_views.clone();
            for view in views {
                let snapshot = snapshot.clone();
                let notice = notice.clone();
                view.update(cx, |view, cx| {
                    if view.follows_app_workspace() {
                        let same = view.current_workspace_id() == snapshot.workspace_id.as_deref();
                        if same {
                            view.set_snapshot(snapshot);
                        } else {
                            view.follow_app_workspace(snapshot.workspace_id.clone());
                        }
                    } else {
                        view.refresh();
                    }
                    view.show_notice(notice);
                    cx.notify();
                });
            }
        } else if let Err(message) = &outcome {
            let text = format!("{failure_label}：{message}");
            self.error_banner = Some(text.clone());
            let views = self.settings_catalog_views.clone();
            for view in views {
                let text = text.clone();
                view.update(cx, |view, cx| {
                    view.show_notice(text);
                    cx.notify();
                });
            }
            if let Some(view) = self.catalog_view.clone() {
                let text = text.clone();
                view.update(cx, |view, cx| {
                    view.show_notice(text);
                    cx.notify();
                });
            }
        }
        if outcome.is_ok() {
            if let Some(toast) = toast {
                self.toast = Some(toast);
                self.toast_reveal_path = None;
            }
        }
        let _ = workspace_id;
        cx.notify();
        true
    }

    /// 首次迁移扫描完成：标志仍未写时打开迁移向导模态。
    fn drain_catalog_migration_plan(&mut self, cx: &mut Context<Self>) -> bool {
        let plan = self.catalog_migration_result.lock().ok().and_then(|mut guard| guard.take());
        let Some(plan) = plan else {
            return false;
        };
        match plan {
            Ok(plan) => {
                if self.catalog.migration_completed().unwrap_or(true) {
                    return false;
                }
                let selected: std::collections::BTreeSet<String> =
                    plan.default_selection().into_iter().collect();
                self.catalog_migration = Some(CatalogMigrationUi { plan, selected, error: None });
                // 正在设置页里操作时不打断；离开设置页时由 close_settings 补弹迁移向导。
                if !self.ui.settings_open {
                    self.ui.open_modal(AppModalKind::CatalogMigration);
                }
                cx.notify();
                true
            }
            Err(message) => {
                self.error_banner = Some(format!("扫描 pi 技能与连接器配置失败：{message}"));
                cx.notify();
                true
            }
        }
    }

    /// 目录视图请求打开“新建工作区”模态：由设置页发起，添加后留在设置页并自动选中。
    fn drain_catalog_add_workspace_request(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.catalog_add_workspace_requested.swap(false, Ordering::SeqCst) {
            return false;
        }
        if !self.ui.settings_open {
            return false;
        }
        self.open_new_workspace_modal(cx);
        self.catalog_workspace_created_in_settings = true;
        true
    }

    /// 处理 ChatView 发出的全部宿主事件（附件/润色/收藏/发送模式/目标/回退）。
    fn handle_chat_event(&mut self, event: ChatViewEvent, cx: &mut Context<Self>) {
        match event {
            ChatViewEvent::RequestPickFiles { kind } => self.request_pick_files(kind, cx),
            ChatViewEvent::RequestPolish { draft } => {
                let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
                    return;
                };
                let enabled = self.shared_prefs.lock().map(|prefs| prefs.prompt_polish).unwrap_or(true);
                if !enabled {
                    self.deferred_polish_result = Some(Err("提示词润色已在设置-个性化中关闭".to_owned()));
                    cx.notify();
                    return;
                }
                if let Err(err) =
                    self.backend.submit(AppCommand::PolishPrompt { conversation_id, text: draft })
                {
                    self.deferred_polish_result = Some(Err(format!("提示词润色失败：{err}")));
                }
                cx.notify();
            }
            ChatViewEvent::ToggleFavoriteModel { model_ref } => {
                self.mutate_preferences(cx, |prefs| {
                    if let Some(position) = prefs.favorite_models.iter().position(|model| model == &model_ref)
                    {
                        prefs.favorite_models.remove(position);
                    } else {
                        prefs.favorite_models.push(model_ref.clone());
                    }
                });
                cx.notify();
            }
            ChatViewEvent::SendModeChanged { mode } => {
                self.mutate_preferences(cx, |prefs| {
                    prefs.default_send_mode = match mode {
                        ChatSendModeUi::Steer => "steer".to_owned(),
                        ChatSendModeUi::FollowUp => "queue".to_owned(),
                    };
                });
                cx.notify();
            }
            ChatViewEvent::GoalAction { conversation_id, action } => {
                let request = match action {
                    GoalActionUi::Create(text) => GoalActionRequest::Create(text),
                    GoalActionUi::Edit(text) => GoalActionRequest::Edit(text),
                    GoalActionUi::Pause => GoalActionRequest::Pause,
                    GoalActionUi::Resume => GoalActionRequest::Resume,
                    GoalActionUi::Clear => GoalActionRequest::Clear,
                };
                if let Err(err) =
                    self.backend.submit(AppCommand::GoalAction { conversation_id, action: request })
                {
                    self.error_banner = Some(format!("目标操作失败：{err}"));
                }
                cx.notify();
            }
            ChatViewEvent::RoundSelected { round_index, reverted, .. } => {
                if reverted {
                    self.toast = Some(format!("第 {round_index} 轮已被回退（未加载）"));
                    cx.notify();
                }
            }
            ChatViewEvent::RequestRewind { entry_id, mode } => {
                let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
                    return;
                };
                let mode = match mode {
                    Some(RewindModeUi::Conversation) => RewindMode::Conversation,
                    Some(RewindModeUi::Checkpoint) => RewindMode::ConversationAndFiles,
                    None => RewindMode::ConversationAndFiles,
                };
                if let Err(err) =
                    self.backend.submit(AppCommand::RewindPreview { conversation_id, entry_id, mode })
                {
                    self.error_banner = Some(format!("回退预览失败：{err}"));
                }
                cx.notify();
            }
            ChatViewEvent::CreateBranch { .. } => {
                let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
                    return;
                };
                if let Err(err) = self.backend.submit(AppCommand::ForkConversation { conversation_id }) {
                    self.error_banner = Some(format!("创建分支失败：{err}"));
                }
                cx.notify();
            }
            ChatViewEvent::OpenModelSettings => {
                self.open_settings_section(SettingsSection::ModelsProviders, cx);
            }
            ChatViewEvent::OpenHooksManager => {
                self.startup_hooks_review = None;
                self.open_settings_section(SettingsSection::Hooks, cx);
            }
            ChatViewEvent::OpenEnvironmentSettings => {
                self.open_settings_section(SettingsSection::Environment, cx);
            }
            ChatViewEvent::SetAutoCompaction { enabled } => {
                self.mutate_preferences(cx, |prefs| {
                    prefs.auto_compaction = enabled;
                });
                cx.notify();
            }
            ChatViewEvent::RequestFileCandidates { request_id, query } => {
                let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
                    return;
                };
                if let Err(err) = self.backend.submit(AppCommand::QueryFileCandidates {
                    request_id,
                    conversation_id,
                    query,
                }) {
                    self.error_banner = Some(format!("加载文件候选失败：{err}"));
                    if let Some(chat) = &self.chat_view {
                        chat.update(cx, |chat, cx| {
                            chat.apply_file_candidates(request_id, Vec::new(), cx);
                        });
                    }
                }
                cx.notify();
            }
            ChatViewEvent::HostCommand { command } => {
                let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
                    return;
                };
                match command {
                    ChatViewHostCommand::ExportMarkdown => {
                        if let Err(err) = self.backend.submit(AppCommand::ExportMarkdown { conversation_id })
                        {
                            self.error_banner = Some(format!("导出 Markdown 失败：{err}"));
                        }
                    }
                    ChatViewHostCommand::ExportSessionLog => {
                        if let Err(err) =
                            self.backend.submit(AppCommand::ExportSessionLog { conversation_id })
                        {
                            self.error_banner = Some(format!("导出 Session 日志失败：{err}"));
                        }
                    }
                    ChatViewHostCommand::RestartSession => {
                        self.open_restart_modal(conversation_id, cx);
                    }
                    ChatViewHostCommand::OpenSettings => {
                        self.open_settings_section(SettingsSection::General, cx);
                    }
                    ChatViewHostCommand::OpenSettingsHooks => {
                        self.startup_hooks_review = None;
                        self.open_settings_section(SettingsSection::Hooks, cx);
                    }
                }
                cx.notify();
            }
            ChatViewEvent::ConversationCompacted => {
                if let Some(conversation_id) = self.ui.selected_conversation_id.clone() {
                    let _ = self.backend.submit(AppCommand::LoadConversationExtras {
                        conversation_id: conversation_id.clone(),
                    });
                    let _ = self
                        .backend
                        .submit(AppCommand::LoadWorkbench { conversation_id: Some(conversation_id) });
                }
                cx.notify();
            }
        }
    }

    /// 把缓存的上下文/目标/回退状态推给 ChatView（切换会话或刷新后调用）。
    fn apply_chat_extras(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = self.chat_view.clone() else {
            return;
        };
        let usage = self.context_usage.clone();
        let goal = self.goal_state.clone();
        let rewind = self.rewind_state.as_ref().map(map_rewind_state).unwrap_or_default();
        let prefs = self.current_chat_preferences();
        chat.update(cx, |chat, cx| {
            chat.set_preferences(prefs, cx);
            chat.set_context_usage(usage, cx);
            chat.set_goal(goal, cx);
            chat.set_rewind_state(rewind, cx);
        });
    }

    /// 设置页“已归档对话”列表刷新（来自真实 ConversationMeta.archived）。
    fn sync_settings_archived(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.settings_page.clone() else {
            return;
        };
        let items = build_archived_items(&self.workspaces, &self.all_conversations);
        page.update(cx, |page, cx| {
            page.set_archived_conversations(items);
            cx.notify();
        });
    }

    /// 设置页归档动作落在宿主：Open 由 pump 选中会话并关闭设置页。
    fn handle_archived_action(
        &mut self,
        action: ArchivedConversationAction,
        conversation_id: String,
        cx: &mut Context<Self>,
    ) {
        if !matches!(action, ArchivedConversationAction::Open) {
            // 取消归档/删除成功后立即从本地列表移除，避免设置页与侧栏用过期条目“复活”。
            self.all_conversations.retain(|meta| meta.id != conversation_id);
            self.conversations.retain(|meta| meta.id != conversation_id);
        }
        if matches!(action, ArchivedConversationAction::Open) {
            let workspace_id = self
                .all_conversations
                .iter()
                .find(|meta| meta.id == conversation_id)
                .and_then(|meta| meta.workspace_id.clone())
                .or_else(|| self.ui.selected_workspace_id.clone());
            if let Some(workspace_id) = workspace_id {
                if self.ui.selected_workspace_id.as_deref() != Some(workspace_id.as_str()) {
                    self.ui.selected_workspace_id = Some(workspace_id.clone());
                    let _ =
                        self.backend.submit(AppCommand::SelectWorkspace { workspace_id: Some(workspace_id) });
                }
            }
            if self.ui.settings_open {
                self.close_settings(cx);
            }
            self.select_conversation(Some(conversation_id), cx);
        }
        let _ = self.backend.submit(AppCommand::Refresh);
        self.sync_settings_archived(cx);
        cx.notify();
    }

    /// 系统通知被点击：聚焦窗口、切换到对应会话/工作区并清除该会话未读。
    fn handle_notification_activation(&mut self, session_id: String, cx: &mut Context<Self>) {
        if let Some(hwnd) = self.window_handle {
            let _ = just_desktop::focus_window(hwnd);
        }
        let _ = self
            .backend
            .submit(AppCommand::SetConversationUnread { conversation_id: session_id.clone(), unread: false });
        let workspace_id = self
            .all_conversations
            .iter()
            .find(|meta| meta.id == session_id)
            .and_then(|meta| meta.workspace_id.clone());
        if let Some(workspace_id) = workspace_id {
            if self.ui.selected_workspace_id.as_deref() != Some(workspace_id.as_str()) {
                self.ui.selected_workspace_id = Some(workspace_id.clone());
                let _ = self.backend.submit(AppCommand::SelectWorkspace { workspace_id: Some(workspace_id) });
            }
        }
        if self.ui.settings_open {
            self.close_settings(cx);
        }
        if self.ui.center_view != CenterView::Conversation {
            self.ui.set_center_view(CenterView::Conversation);
        }
        self.select_conversation(Some(session_id), cx);
        cx.notify();
    }

    /// 软刷新：重新读取当前会话快照/选项/上下文/任务/时间线/地图，不打断运行、不丢草稿。
    fn refresh_selected_conversation(&mut self, cx: &mut Context<Self>) {
        let _ = self.backend.submit(AppCommand::Refresh);
        if let Some(conversation_id) = self.ui.selected_conversation_id.clone() {
            if let Some(chat) = &self.chat_view {
                chat.update(cx, |chat, cx| chat.reload(cx));
            }
            let _ = self
                .backend
                .submit(AppCommand::LoadWorkbench { conversation_id: Some(conversation_id.clone()) });
            let _ = self.backend.submit(AppCommand::LoadConversationExtras { conversation_id });
        }
        self.toast = Some("已刷新当前会话与视图".to_owned());
        self.toast_reveal_path = None;
        cx.notify();
    }

    /// 切换主题（同步所有输入框、聊天视图、地图视图与设置页）。
    pub fn set_theme_mode(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        self.ui.theme = theme;
        for input in [
            &self.workspace_path_input,
            &self.workspace_name_input,
            &self.rename_input,
            &self.start_instruction_input,
            &self.run_max_rounds_input,
            &self.workflow_answer_input,
            &self.modal_input,
            &self.steer_input,
        ] {
            input.update(cx, |input, cx| input.set_theme(theme, cx));
        }

        if let Some(chat) = &self.chat_view {
            chat.update(cx, |chat, cx| chat.set_theme(theme, cx));
        }
        if let Some(map) = &self.map_view {
            map.update(cx, |map, cx| map.set_theme(theme, cx));
        }
        if let Some(page) = &self.settings_page {
            page.update(cx, |page, cx| page.set_theme(theme, cx));
        }
        if let Some(view) = &self.hooks_view {
            view.update(cx, |view, cx| view.set_theme(theme, cx));
        }
        if let Some(view) = &self.environment_view {
            view.update(cx, |view, cx| view.set_theme(theme, cx));
        }
        if let Some(timeline) = &self.timeline_view {
            timeline.update(cx, |timeline, cx| timeline.set_theme(theme, cx));
        }
        cx.notify();
    }

    fn apply_reduce_motion(&mut self, reduce_motion: bool, cx: &mut Context<Self>) {
        let changed = self.reduce_motion != reduce_motion;
        self.reduce_motion = reduce_motion;
        // 同时设置 GPUI 全局偏好，让尚未单独接线的动画元素直接进入终态。
        cx.set_reduce_motion(reduce_motion);
        if let Some(chat) = &self.chat_view {
            chat.update(cx, |chat, cx| chat.set_reduce_motion(reduce_motion, cx));
        }
        if let Some(map) = &self.map_view {
            map.update(cx, |map, cx| map.set_reduce_motion(reduce_motion, cx));
        }
        if changed {
            if let Some(timeline) = &self.timeline_view {
                timeline.update(cx, |timeline, cx| timeline.set_reduce_motion(reduce_motion, cx));
            }
        }
    }

    fn apply_preferences(&mut self, snapshot: UiPreferencesSnapshot, cx: &mut Context<Self>) {
        // 右栏面板：展开/当前标签/宽度（宽度 clamp 280..640，兼容旧存储默认）。
        self.ui.review_open = snapshot.review_open;
        self.ui.review_tab = ReviewTab::from_id_or_default(&snapshot.review_tab);
        self.review_width = snapshot.review_width.clamp(280.0, 640.0);
        self.apply_reduce_motion(snapshot.reduce_motion, cx);
        let resolved = resolve_theme_from_preferences(&snapshot, self.ui.theme);
        self.set_theme_mode(resolved, cx);
        // 工作区折叠状态（持久化在界面偏好）。
        let collapsed = snapshot.collapsed_workspaces.clone();
        if self.ui.collapsed_workspaces != collapsed {
            self.ui.collapsed_workspaces = collapsed;
        }
        // 聊天偏好热更新（Enter/智能列表/全屏/丝滑流式/收藏模型/默认发送模式）。
        let chat_prefs = snapshot.chat_preferences();
        if self.chat_prefs_applied.as_ref() != Some(&chat_prefs) {
            self.chat_prefs_applied = Some(chat_prefs.clone());
            if let Some(chat) = &self.chat_view {
                chat.update(cx, |chat, cx| chat.set_preferences(chat_prefs, cx));
            }
        }
        // 外部偏好变化（启动加载/另一入口保存）时同步已打开的设置页；
        // 设置页自身发起的变更只在确实不同的时候回填。
        if let Some(page) = &self.settings_page {
            let target = snapshot.to_settings_ui();
            let differs = page.read(cx).preferences() != &target;
            if differs {
                page.update(cx, |page, cx| {
                    let _ = page.set_preferences(target);
                    cx.notify();
                });
            }
        }
        self.sync_settings_archived(cx);
    }

    fn set_review_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.ui.review_open == open {
            return;
        }
        self.ui.review_open = open;
        if open {
            self.request_workbench(self.ui.selected_conversation_id.clone());
            if let Some(conversation_id) = self.ui.selected_conversation_id.clone() {
                let _ = self.backend.submit(AppCommand::LoadConversationExtras { conversation_id });
            }
        } else {
            self.session_panel_state.reset_list_expansion();
        }
        self.mutate_preferences(cx, move |prefs| prefs.review_open = open);
        cx.notify();
    }

    fn toggle_review_panel(&mut self, cx: &mut Context<Self>) {
        self.set_review_open(!self.ui.review_open, cx);
    }

    fn select_review_tab(&mut self, tab: ReviewTab, cx: &mut Context<Self>) {
        if self.ui.review_tab == tab {
            return;
        }
        self.ui.review_tab = tab;
        self.mutate_preferences(cx, move |prefs| prefs.review_tab = tab.as_str().to_owned());
        cx.notify();
    }

    fn subagent_entry(&self, conversation_id: &str) -> Option<&SubagentEntry> {
        self.subagent_snapshot.as_ref()?.items.iter().find(|entry| entry.id == conversation_id)
    }

    fn conversation_title(&self, conversation_id: &str) -> Option<String> {
        if let Some(meta) = self.all_conversations.iter().find(|meta| meta.id == conversation_id) {
            let title = meta.title.trim();
            return Some(if title.is_empty() { "新对话".to_owned() } else { title.to_owned() });
        }
        self.subagent_entry(conversation_id).map(|entry| {
            let label = entry.label().trim();
            if label.is_empty() { "子智能体".to_owned() } else { label.to_owned() }
        })
    }

    fn composer_cwd_for_conversation(&self, conversation_id: &str) -> Option<String> {
        let workspace_id = self
            .all_conversations
            .iter()
            .find(|meta| meta.id == conversation_id)
            .and_then(|meta| meta.workspace_id.clone())
            .or_else(|| self.ui.selected_workspace_id.clone())?;
        self.workspaces
            .iter()
            .find(|workspace| workspace.id == workspace_id)
            .map(|workspace| workspace.path.clone())
    }

    /// 当前会话可达子代理（按父子关系从选中会话向下收集；主会话即整树）。
    fn session_subagent_items(&self) -> Vec<SessionSubagentItem> {
        let Some(snapshot) = &self.subagent_snapshot else {
            return Vec::new();
        };
        let Some(selected) = self.ui.selected_conversation_id.as_deref() else {
            return Vec::new();
        };
        let selected_in_tree = snapshot.root_conversation_id == selected
            || snapshot.items.iter().any(|entry| entry.id == selected);
        if !selected_in_tree {
            return Vec::new();
        }
        let mut reachable: HashSet<String> = HashSet::new();
        reachable.insert(selected.to_owned());
        loop {
            let mut added = false;
            for entry in &snapshot.items {
                if reachable.contains(&entry.parent_id) && reachable.insert(entry.id.clone()) {
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
        snapshot
            .items
            .iter()
            .filter(|entry| reachable.contains(&entry.id))
            .map(|entry| SessionSubagentItem {
                id: entry.id.clone(),
                name: entry.name.clone(),
                description: entry.description.clone(),
                status: match entry.status {
                    SubagentStatus::Running => SessionSubagentStatus::Running,
                    SubagentStatus::Done => SessionSubagentStatus::Done,
                    SubagentStatus::Inactive => SessionSubagentStatus::Inactive,
                },
                parent_id: entry.parent_id.clone(),
                root_id: entry.root_conversation_id.clone(),
                created_at: entry.created_at,
                updated_at: entry.updated_at,
                ended_at: entry.last_turn_ended_at,
                active_started_at: entry.active_started_at,
            })
            .collect()
    }

    /// 地图 Agent 节点幽灵：该节点绑定的会话下正在运行的子代理 label。
    fn subagent_activities(&self) -> Vec<SubagentActivity> {
        let (Some(snapshot), Some(workflow)) = (&self.subagent_snapshot, &self.workflow) else {
            return Vec::new();
        };
        let mut activities = Vec::new();
        for node in &workflow.document.nodes {
            if let NodeKind::Agent { conversation_id } = &node.kind {
                let names: Vec<String> = snapshot
                    .items
                    .iter()
                    .filter(|entry| {
                        entry.status == SubagentStatus::Running && entry.parent_id == conversation_id.as_str()
                    })
                    .map(|entry| entry.label().to_owned())
                    .collect();
                if !names.is_empty() {
                    activities.push(SubagentActivity::new(node.id.clone(), names));
                }
            }
        }
        activities
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        let next = match self.ui.theme {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        };
        self.set_theme_mode(next, cx);
        // 只改外观字段并保留应用自有字段（收藏/折叠/上次选中）；落库交给后台线程。
        self.mutate_preferences(cx, move |preferences| {
            preferences.appearance = match next {
                ThemeMode::Dark => "dark",
                ThemeMode::Light => "light",
            }
            .to_owned();
        });
        self.error_banner = None;
        self.toast = Some(format!("已切换为{}主题", theme_label(next)));
        cx.notify();
    }

    fn on_toggle_sidebar(&mut self, _: &actions::ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.ui.toggle_sidebar();
        cx.notify();
    }

    /// 迁移向导是窗口级模态：Tab / Shift+Tab 在其按钮（以及少量已标记 tab_index 的控件）间移动焦点。
    fn on_root_key_down(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.ui.modal != Some(AppModalKind::CatalogMigration) {
            return;
        }
        let key = event.keystroke.key.to_ascii_lowercase();
        if key == "tab"
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.platform
        {
            if event.keystroke.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
        }
    }

    fn on_toggle_theme(&mut self, _: &actions::ToggleTheme, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_theme(cx);
    }

    fn on_dismiss_top_layer(&mut self, _: &actions::DismissTopLayer, _: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.menu = None;
            cx.notify();
            return;
        }
        if self.ui.modal.is_some() {
            self.close_modal(cx);
        } else if self.ui.settings_open {
            self.close_settings(cx);
        } else if self.ui.review_open {
            self.set_review_open(false, cx);
        } else if self.ui.center_view == CenterView::Map && self.drawer_open {
            self.drawer_open = false;
            cx.notify();
        }
    }

    fn apply_backend_notice(&mut self, notice: AppNotice, cx: &mut Context<Self>) {
        match notice {
            AppNotice::State(snapshot) => {
                let snapshot = *snapshot;
                let previous_selected_conversation = self.ui.selected_conversation_id.clone();
                let AppStateSnapshot {
                    workspaces,
                    conversations,
                    all_conversations,
                    selected_workspace_id,
                    settings,
                    ui_preferences,
                } = snapshot;
                let workspace_changed = selected_workspace_id != self.ui.selected_workspace_id;
                let workspaces_changed = self.workspaces != workspaces;
                self.workspaces = workspaces;
                self.all_conversations = all_conversations;
                self.settings_summary = settings;
                self.backend_ready = true;
                if self.last_applied_preferences.is_none() {
                    // 启动恢复：读取真实库中的界面偏好（主题/折叠/个性化/通知/收藏/上次选中）。
                    if let Ok(mut guard) = self.shared_prefs.lock() {
                        *guard = ui_preferences.clone();
                    }
                    if let Ok(mut state) = self.shared_ui.lock() {
                        state.preferences = ui_preferences.to_settings_ui();
                    }
                    self.last_applied_preferences = Some(ui_preferences.clone());
                    self.apply_preferences(ui_preferences.clone(), cx);
                    self.restore_startup_selection(&ui_preferences, cx);
                }
                self.sync_settings_archived(cx);
                let matches_filter = selected_workspace_id == self.ui.selected_workspace_id;
                if matches_filter {
                    self.conversations = conversations;
                    if let Some(selected) = self.ui.selected_conversation_id.clone() {
                        let selected_is_subagent = self
                            .subagent_snapshot
                            .as_ref()
                            .is_some_and(|snapshot| snapshot.items.iter().any(|entry| entry.id == selected));
                        if !selected_is_subagent && !self.conversations.iter().any(|conv| conv.id == selected)
                        {
                            self.ui.select_conversation(None);
                            self.chat_view = None;
                            self.chat_conversation_id = None;
                            self.drawer_open = false;
                            self.map_selection = FlowSelection::None;
                            self.clear_workbench();
                        }
                    }
                }
                if workspace_changed {
                    self.subagent_snapshot = None;
                    self.session_panel_state = SessionPanelState::default();
                    self.workflow = None;
                    self.map_view = None;
                    self.map_workspace_id = None;
                    self.map_selection = FlowSelection::None;
                    self.drawer_open = false;
                    self.last_pending_interaction_id = None;
                    self.clear_workbench();
                }
                if let Some(selected_workspace) = self.ui.selected_workspace_id.clone() {
                    if !self.workspaces.iter().any(|workspace| workspace.id == selected_workspace) {
                        self.ui.select_workspace(None);
                        self.ui.selected_conversation_id = None;
                        self.chat_view = None;
                        self.chat_conversation_id = None;
                        self.conversations.clear();
                        self.subagent_snapshot = None;
                        self.session_panel_state = SessionPanelState::default();
                        self.workflow = None;
                        self.map_view = None;
                        self.map_workspace_id = None;
                        self.map_selection = FlowSelection::None;
                        self.drawer_open = false;
                        self.clear_workbench();
                        if let Err(err) =
                            self.backend.submit(AppCommand::SelectWorkspace { workspace_id: None })
                        {
                            self.error_banner = Some(err);
                        }
                    }
                }
                if let (Some(conversation_id), Some(view)) =
                    (self.ui.selected_conversation_id.clone(), &self.timeline_view)
                {
                    if self.timeline_conversation_id.as_deref() == Some(conversation_id.as_str()) {
                        let running = self.conversation_is_running(&conversation_id);
                        view.update(cx, |timeline, cx| timeline.set_running(running, cx));
                    }
                }
                self.sync_timeline_running_flags();
                // 只有选中会话/工作区真正变化或尚未加载工作台时才重新请求；
                // 置顶、归档、未读等 State 通知不应触发整份会话快照与时间线重建
                // （否则会占满单线程后端队列，连带拖慢地图交互）。
                let selected_changed = previous_selected_conversation != self.ui.selected_conversation_id;
                if workspace_changed || selected_changed || self.workbench.is_none() {
                    self.request_workbench(self.ui.selected_conversation_id.clone());
                }
                self.maybe_check_startup_hooks();
                if workspace_changed || workspaces_changed {
                    self.after_app_workspace_state_change(cx);
                }
            }
            AppNotice::WorkbenchState(snapshot) => {
                let snapshot = *snapshot;
                if snapshot.conversation_id != self.ui.selected_conversation_id {
                    return;
                }
                self.workbench = Some(snapshot);
            }
            AppNotice::TimelineState { conversation_id, view, error } => {
                if self.ui.selected_conversation_id.as_deref() != Some(conversation_id.as_str()) {
                    return;
                }
                self.timeline_loading = false;
                if let Some(view) = view {
                    let has_tree = !view.trees.is_empty();
                    self.sync_timeline_view(conversation_id.clone(), *view, cx);
                    if has_tree && !self.timeline_auto_opened.contains(&conversation_id) {
                        self.timeline_auto_opened.insert(conversation_id.clone());
                        if !self.ui.review_open {
                            self.ui.review_open = true;
                            self.ui.review_tab = ReviewTab::Timeline;
                        }
                    }
                } else if let Some(error) = error {
                    self.error_banner = Some(format!("加载任务时间线失败：{error}"));
                }
                cx.notify();
            }
            AppNotice::WorkflowState(snapshot) => {
                let snapshot = *snapshot;
                if self.ui.selected_workspace_id.as_deref() != Some(snapshot.workspace_id.as_str()) {
                    return;
                }
                let pending_id =
                    snapshot.pending_interactions.first().map(|pending| pending.interaction_id.clone());
                if pending_id != self.last_pending_interaction_id {
                    let prefill = snapshot
                        .pending_interactions
                        .first()
                        .and_then(|pending| pending.prefill.clone())
                        .unwrap_or_default();
                    self.deferred_workflow_answer = Some(prefill);
                    self.last_pending_interaction_id = pending_id;
                }
                let workspace_id = snapshot.workspace_id.clone();
                self.workflow = Some(snapshot);
                if self.map_workspace_id.as_deref() != Some(workspace_id.as_str()) {
                    self.map_view = None;
                    self.map_workspace_id = None;
                }
                self.sync_map_view(cx);
            }
            AppNotice::WorkflowError { message } => {
                self.error_banner = Some(message);
            }
            AppNotice::WorkflowInfo { message } => {
                self.toast = Some(message);
            }
            AppNotice::OpenConversation { node_id, conversation_id } => {
                self.map_selection = FlowSelection::Node(node_id);
                self.drawer_open = false;
                if self.ui.settings_open {
                    self.close_settings(cx);
                }
                self.ui.set_center_view(CenterView::Conversation);
                self.ui.modal = None;
                self.modal_error = None;
                self.select_conversation(Some(conversation_id), cx);
            }
            AppNotice::WorkspaceCreated { workspace_id, display_name } => {
                let from_settings = self.catalog_workspace_created_in_settings;
                self.catalog_workspace_created_in_settings = false;
                self.ui.close_modal();
                self.modal_error = None;
                self.modal_action_in_flight = false;
                if from_settings && self.ui.settings_open {
                    // 添加工作区后留在设置页并自动选中新工作区（目录视图切换并刷新快照）。
                    self.ui.select_workspace(Some(workspace_id.clone()));
                    self.catalog_workspace_id = Some(workspace_id.clone());
                    self.error_banner = None;
                    self.clear_workspace_inputs_on_render = true;
                    let views = self.settings_catalog_views.clone();
                    for view in views {
                        let ws = workspace_id.clone();
                        view.update(cx, |view, cx| {
                            view.follow_app_workspace(Some(ws.clone()));
                            view.show_notice("已添加工作区并切换到该项目");
                            cx.notify();
                        });
                    }
                    self.load_catalog_snapshot(Some(workspace_id.clone()), cx);
                    self.toast = Some(format!("已添加工作区：{display_name}"));
                } else {
                    self.ui.close_settings();
                    self.settings_page = None;
                    self.settings_catalog_views.clear();
                    self.ui.select_workspace(Some(workspace_id));
                    self.view_epoch = self.view_epoch.wrapping_add(1);
                    self.ui.set_center_view(CenterView::Conversation);
                    self.ui.selected_conversation_id = None;
                    self.conversations.clear();
                    self.chat_view = None;
                    self.chat_conversation_id = None;
                    self.workflow = None;
                    self.map_view = None;
                    self.map_workspace_id = None;
                    self.map_selection = FlowSelection::None;
                    self.drawer_open = false;
                    self.last_pending_interaction_id = None;
                    self.clear_workbench();
                    self.error_banner = None;
                    self.clear_workspace_inputs_on_render = true;
                    self.toast = Some(format!("已添加工作区：{display_name}"));
                }
            }
            AppNotice::ConversationCreated { conversation_id } => {
                self.conversation_creating = false;
                self.modal_action_in_flight = false;
                self.error_banner = None;
                if self.ui.settings_open {
                    self.close_settings(cx);
                }
                self.ui.set_center_view(CenterView::Conversation);
                self.select_conversation(Some(conversation_id), cx);
            }
            AppNotice::ConversationDeleted { conversation_id } => {
                if self.ui.selected_conversation_id.as_deref() == Some(conversation_id.as_str()) {
                    self.ui.select_conversation(None);
                    self.chat_view = None;
                    self.chat_conversation_id = None;
                    self.map_selection = FlowSelection::None;
                    self.drawer_open = false;
                    self.clear_workbench();
                }
                if self.rename_target_id.as_deref() == Some(conversation_id.as_str()) {
                    self.rename_target_id = None;
                }
            }
            AppNotice::ConversationForked { conversation_id, message } => {
                self.ui.set_center_view(CenterView::Conversation);
                self.select_conversation(Some(conversation_id), cx);
                self.toast = Some(message);
                self.toast_reveal_path = None;
            }
            AppNotice::WorkspaceDeleted { workspace_id } => {
                if self.ui.selected_workspace_id.as_deref() == Some(workspace_id.as_str()) {
                    self.ui.select_workspace(None);
                    self.ui.selected_conversation_id = None;
                    self.chat_view = None;
                    self.chat_conversation_id = None;
                    self.chat_event_subscription = None;
                    self.conversations.clear();
                    self.workflow = None;
                    self.map_view = None;
                    self.map_workspace_id = None;
                    self.clear_workbench();
                }
                self.ui.close_modal();
                self.delete_workspace_target = None;
                self.modal_action_in_flight = false;
            }
            AppNotice::ContextUsage { conversation_id, usage, error } => {
                if self.ui.selected_conversation_id.as_deref() == Some(conversation_id.as_str()) {
                    let view = usage.as_ref().map(|usage| map_context_usage(usage));
                    self.context_usage = view.clone();
                    if let Some(chat) = &self.chat_view {
                        chat.update(cx, |chat, cx| chat.set_context_usage(view, cx));
                    }
                    if usage.is_none() {
                        if let Some(error) = error {
                            self.error_banner = Some(error);
                        }
                    }
                }
            }
            AppNotice::GoalState { conversation_id, goal, error } => {
                if self.ui.selected_conversation_id.as_deref() == Some(conversation_id.as_str()) {
                    let mapped = goal.as_ref().map(|view| map_goal_state(view));
                    self.goal_state = mapped.clone();
                    if let Some(chat) = &self.chat_view {
                        chat.update(cx, |chat, cx| chat.set_goal(mapped, cx));
                    }
                    if let Some(error) = error {
                        self.error_banner = Some(error);
                    }
                }
            }
            AppNotice::RewindStateNotice { conversation_id, state, error } => {
                if self.ui.selected_conversation_id.as_deref() == Some(conversation_id.as_str()) {
                    let mapped = map_rewind_state(&state);
                    self.rewind_state = Some(*state);
                    if let Some(chat) = &self.chat_view {
                        chat.update(cx, |chat, cx| chat.set_rewind_state(mapped, cx));
                    }
                    if let Some(error) = error {
                        self.error_banner = Some(error);
                    }
                }
            }
            AppNotice::PolishFinished { conversation_id, result } => {
                if self.ui.selected_conversation_id.as_deref() == Some(conversation_id.as_str()) {
                    self.deferred_polish_result = Some(result);
                }
            }
            AppNotice::MarkdownReady { conversation_id: _, markdown } => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(markdown));
                self.toast = Some("已复制会话 Markdown 到剪贴板".to_owned());
                self.toast_reveal_path = None;
            }
            AppNotice::SessionLogSaved { conversation_id: _, path } => {
                self.toast = Some(format!("已保存 Session 日志：{path}"));
                self.toast_reveal_path = Some(path);
            }
            AppNotice::NewConversationOptions { workspace_id, presets, resolved_default_id } => {
                if self.ui.modal == Some(AppModalKind::NewTask) && self.new_task_workspace_id == workspace_id
                {
                    self.new_task_presets = presets;
                    self.new_task_resolved_default = resolved_default_id.clone();
                    let valid = self
                        .new_task_preset_id
                        .as_ref()
                        .is_some_and(|id| self.new_task_presets.iter().any(|preset| &preset.id == id));
                    if !valid {
                        self.new_task_preset_id = resolved_default_id;
                    }
                }
            }
            AppNotice::CatalogSnapshot { workspace_id, snapshot, error } => {
                self.catalog_loading = false;
                if let Some(error) = error {
                    self.error_banner = Some(error);
                }
                self.catalog_workspace_id = workspace_id.clone();
                let snapshot = *snapshot;
                self.catalog_snapshot = Some(snapshot.clone());
                let theme = self.ui.theme;
                let reduce_motion = self.reduce_motion;
                let tab = match self.ui.center_view {
                    CenterView::Catalog(tab) => Some(tab),
                    _ => None,
                };
                if self.catalog_view.is_none() {
                    let catalog = self.catalog_for_app();
                    let host = Arc::new(AppCatalogHost {
                        catalog,
                        orchestrator: self.orchestrator.clone(),
                        workspace_id: Arc::new(Mutex::new(workspace_id)),
                        window_handle: Arc::new(Mutex::new(self.window_handle)),
                        async_result: Arc::clone(&self.catalog_import_result),
                        add_workspace_requested: Arc::clone(&self.catalog_add_workspace_requested),
                    });
                    let initial = snapshot.clone();
                    let view = cx.new(move |_| {
                        CatalogView::new(initial)
                            .with_theme(theme)
                            .with_reduce_motion(reduce_motion)
                            .with_host(host)
                    });
                    self.catalog_view = Some(view);
                }
                if let Some(view) = self.catalog_view.clone() {
                    view.update(cx, |view, cx| {
                        view.set_snapshot(snapshot.clone());
                        if let Some(tab) = tab {
                            view.set_tab(tab);
                        }
                        cx.notify();
                    });
                }
                // 设置页内嵌视图：跟随应用工作区；用户在项目下拉里选了别的项目时只刷新它自己的作用域。
                let views = self.settings_catalog_views.clone();
                for view in views {
                    let snapshot = snapshot.clone();
                    view.update(cx, |view, cx| {
                        if view.follows_app_workspace() {
                            let same = view.current_workspace_id() == snapshot.workspace_id.as_deref();
                            if same {
                                view.set_snapshot(snapshot);
                            } else {
                                view.follow_app_workspace(snapshot.workspace_id.clone());
                            }
                        } else {
                            view.refresh();
                        }
                        cx.notify();
                    });
                }
            }
            AppNotice::RewindPreviewReady { conversation_id, entry_id, mode: _, preview, error } => {
                // 旧会话的异步预览/错误不得串到当前选中的会话。
                if self.ui.selected_conversation_id.as_deref() == Some(conversation_id.as_str()) {
                    match (preview, error) {
                        (Some(preview), _) => {
                            self.rewind_modal =
                                Some(RewindModalState { conversation_id, entry_id, preview: *preview });
                            self.modal_error = None;
                            self.modal_action_in_flight = false;
                            self.ui.open_modal(AppModalKind::RewindPreview);
                        }
                        (None, error) => {
                            self.error_banner = Some(error.unwrap_or_else(|| "回退预览失败".to_owned()));
                        }
                    }
                }
            }
            AppNotice::RewindApplied { conversation_id, result, error } => {
                self.modal_action_in_flight = false;
                match (result, error) {
                    (Some(result), _) => {
                        self.ui.close_modal();
                        self.rewind_modal = None;
                        if self.ui.selected_conversation_id.as_deref() == Some(conversation_id.as_str()) {
                            self.rewind_state = Some(result.rewind.clone());
                            self.deferred_chat_draft = Some(result.target_text.clone());
                            if let Some(chat) = &self.chat_view {
                                let mapped = map_rewind_state(&result.rewind);
                                chat.update(cx, |chat, cx| {
                                    chat.set_rewind_state(mapped, cx);
                                    chat.reload(cx);
                                });
                            }
                        }
                        self.toast = Some(format!(
                            "已回退到第 {} 轮消息（目标文本已回填输入框）",
                            result.target_round_index
                        ));
                        self.toast_reveal_path = None;
                        let _ = self.backend.submit(AppCommand::LoadWorkbench {
                            conversation_id: Some(conversation_id.clone()),
                        });
                        let _ = self.backend.submit(AppCommand::LoadConversationExtras { conversation_id });
                    }
                    (None, error) => {
                        self.error_banner = Some(error.unwrap_or_else(|| "回退失败".to_owned()));
                    }
                }
            }
            AppNotice::AlertRaised { .. } => {}
            AppNotice::EnvironmentChanged { message, error } => {
                if let Some(view) = &self.environment_view {
                    view.update(cx, |view, cx| {
                        view.apply_result(message.clone(), error.clone(), cx);
                    });
                }
                if let Some(error) = error {
                    self.error_banner = Some(error);
                } else if let Some(message) = message {
                    self.error_banner = None;
                    self.toast = Some(message);
                    self.toast_reveal_path = None;
                }
            }
            AppNotice::FileCandidates { request_id, conversation_id, candidates } => {
                if self.ui.selected_conversation_id.as_deref() == Some(conversation_id.as_str()) {
                    if let Some(chat) = &self.chat_view {
                        chat.update(cx, |chat, cx| {
                            chat.apply_file_candidates(request_id, candidates, cx);
                        });
                    }
                }
            }
            AppNotice::ComposerSources { conversation_id, workspace_path, sources, error } => {
                if self.chat_conversation_id.as_deref() == Some(conversation_id.as_str()) {
                    if let Some(chat) = &self.chat_view {
                        chat.update(cx, |chat, cx| {
                            chat.set_composer_cwd(workspace_path, cx);
                            chat.set_composer_sources(*sources, cx);
                        });
                    }
                    if let Some(error) = error {
                        self.error_banner = Some(error);
                    }
                }
            }
            AppNotice::SubagentSnapshot { conversation_id: _, snapshot } => {
                let snapshot = *snapshot;
                let selected_id = self.ui.selected_conversation_id.clone();
                let selected_is_root = selected_id.as_deref() == Some(snapshot.root_conversation_id.as_str());
                let selected_in_items = selected_id
                    .as_deref()
                    .is_some_and(|selected| snapshot.items.iter().any(|entry| entry.id == selected));
                if selected_is_root {
                    // 被选中的子代理已不存在（删除/关闭后快照回退为 root=自身）：返回其父会话。
                    let old_parent = self.subagent_snapshot.as_ref().and_then(|old| {
                        old.items
                            .iter()
                            .find(|entry| Some(entry.id.as_str()) == selected_id.as_deref())
                            .map(|entry| entry.parent_id.clone())
                    });
                    if let (Some(parent_id), Some(selected)) = (old_parent, selected_id.clone()) {
                        if !snapshot.items.iter().any(|entry| entry.id == selected) {
                            self.subagent_snapshot = Some(snapshot);
                            self.select_conversation(Some(parent_id), cx);
                            return;
                        }
                    }
                }
                if selected_is_root || selected_in_items {
                    self.subagent_snapshot = Some(snapshot);
                    self.sync_map_view(cx);
                }
            }
            AppNotice::ActionSucceeded { action, message } => {
                match action {
                    AppAction::RenameConversation => {
                        self.ui.close_modal();
                        self.rename_target_id = None;
                        self.workspace_rename_target = None;
                        self.modal_action_in_flight = false;
                        self.modal_error = None;
                    }
                    AppAction::DeleteConversation => {
                        self.ui.close_modal();
                        self.delete_target_id = None;
                        self.modal_action_in_flight = false;
                        self.modal_error = None;
                    }
                    AppAction::CreateWorkspace => {
                        self.modal_action_in_flight = false;
                        self.error_banner = None;
                    }
                    AppAction::UpdateWorkspaceDirectory | AppAction::DeleteWorkspace => {
                        self.ui.close_modal();
                        self.workspace_directory_target = None;
                        self.delete_workspace_target = None;
                        self.modal_action_in_flight = false;
                        self.modal_error = None;
                    }
                    AppAction::RestartSession => {
                        self.ui.close_modal();
                        self.restart_target_id = None;
                        self.modal_action_in_flight = false;
                        self.modal_error = None;
                    }
                    AppAction::GoalAction | AppAction::Rewind => {
                        self.modal_action_in_flight = false;
                    }
                    AppAction::SavePreferences => {}
                    AppAction::CreateConversation
                    | AppAction::PinConversation
                    | AppAction::ArchiveConversation
                    | AppAction::UnreadConversation
                    | AppAction::MoveConversation
                    | AppAction::ForkConversation
                    | AppAction::SendWithMode
                    | AppAction::PolishPrompt
                    | AppAction::ExportMarkdown
                    | AppAction::ExportSessionLog
                    | AppAction::SetWorkspaceColor
                    | AppAction::SetWorkspaceIcon
                    | AppAction::ResetWorkspaceAppearance
                    | AppAction::PinWorkspace
                    | AppAction::ToggleTrust
                    | AppAction::LoadCatalog
                    | AppAction::LoadNewConversationOptions
                    | AppAction::SetPwsh7Path => {
                        self.error_banner = None;
                    }
                    AppAction::LoadState => {}
                }
                if action != AppAction::SavePreferences && !message.trim().is_empty() {
                    self.toast = Some(message);
                    self.toast_reveal_path = None;
                }
            }
            AppNotice::ActionFailed { action, message } => match action {
                AppAction::CreateWorkspace
                | AppAction::RenameConversation
                | AppAction::DeleteConversation
                | AppAction::UpdateWorkspaceDirectory
                | AppAction::DeleteWorkspace
                | AppAction::RestartSession => {
                    self.modal_error = Some(message);
                    self.modal_action_in_flight = false;
                }
                AppAction::CreateConversation => {
                    self.conversation_creating = false;
                    self.modal_action_in_flight = false;
                    self.modal_error = Some(message.clone());
                    self.error_banner = Some(message);
                }
                AppAction::PolishPrompt => {
                    self.deferred_polish_result = Some(Err(message));
                }
                AppAction::Rewind => {
                    self.modal_action_in_flight = false;
                    self.rewind_modal = None;
                    self.error_banner = Some(message);
                }
                _ => {
                    self.error_banner = Some(message);
                }
            },
        }
    }

    /// 切换工作区（仅 debug 走查场景直接调用；常态由后台 State 事件驱动）。
    #[cfg(debug_assertions)]
    fn select_workspace(&mut self, workspace_id: Option<String>, cx: &mut Context<Self>) {
        self.ui.select_workspace(workspace_id.clone());
        self.view_epoch = self.view_epoch.wrapping_add(1);
        self.ui.modal = None;
        self.modal_error = None;
        self.ui.selected_conversation_id = None;
        self.chat_view = None;
        self.chat_conversation_id = None;
        self.conversations.clear();
        self.workflow = None;
        self.map_view = None;
        self.map_workspace_id = None;
        self.map_selection = FlowSelection::None;
        self.drawer_open = false;
        self.last_pending_interaction_id = None;
        self.clear_workbench();
        if let Err(err) = self.backend.submit(AppCommand::SelectWorkspace { workspace_id }) {
            self.error_banner = Some(format!("切换工作区失败：{err}"));
        } else {
            self.error_banner = None;
        }
        cx.notify();
    }

    fn ensure_chat_view(&mut self, conversation_id: String, cx: &mut Context<Self>) -> bool {
        if self.chat_conversation_id.as_deref() == Some(conversation_id.as_str()) && self.chat_view.is_some()
        {
            return true;
        }
        let Some(orchestrator) = self.orchestrator.as_ref().cloned() else {
            self.error_banner = Some("会话服务不可用，无法打开对话".to_owned());
            return false;
        };
        let theme = self.ui.theme;
        let reduce_motion = self.reduce_motion;
        let preferences = self.current_chat_preferences();
        self.chat_prefs_applied = Some(preferences.clone());
        let view = cx.new(|cx| {
            ChatView::new(orchestrator, conversation_id.clone(), theme, cx)
                .with_reduce_motion(reduce_motion)
                .with_preferences(preferences)
        });
        let subscription = cx.subscribe(&view, |this: &mut Self, _view, event: &ChatViewEvent, cx| {
            this.handle_chat_event(event.clone(), cx);
        });
        let request_conversation_id = conversation_id.clone();
        self.chat_view = Some(view);
        self.chat_conversation_id = Some(conversation_id);
        self.chat_event_subscription = Some(subscription);
        self.steer_visible = false;
        self.apply_chat_extras(cx);
        let composer_cwd = self.composer_cwd_for_conversation(&request_conversation_id);
        if let Some(chat) = &self.chat_view {
            chat.update(cx, |chat, cx| chat.set_composer_cwd(composer_cwd, cx));
        }
        let _ = self
            .backend
            .submit(AppCommand::LoadComposerSources { conversation_id: request_conversation_id.clone() });
        let _ = self.backend.submit(AppCommand::LoadSubagents { conversation_id: request_conversation_id });
        true
    }

    fn clear_workbench(&mut self) {
        self.workbench = None;
        self.timeline_view = None;
        self.timeline_conversation_id = None;
        self.timeline_loading = false;
    }

    fn request_workbench(&mut self, conversation_id: Option<String>) {
        if conversation_id.is_none() {
            self.clear_workbench();
            return;
        }
        self.timeline_loading = true;
        if let Err(err) = self.backend.submit(AppCommand::LoadWorkbench { conversation_id }) {
            self.error_banner = Some(format!("加载工作台数据失败：{err}"));
        }
    }

    fn status_is_running(status: ConversationStatus) -> bool {
        matches!(
            status,
            ConversationStatus::Starting
                | ConversationStatus::Running
                | ConversationStatus::WaitingApproval
                | ConversationStatus::Stopping
        )
    }

    fn conversation_is_running(&self, conversation_id: &str) -> bool {
        self.conversations
            .iter()
            .chain(self.all_conversations.iter())
            .find(|conversation| conversation.id == conversation_id)
            .is_some_and(|conversation| Self::status_is_running(conversation.status))
    }

    /// 把已加载会话的运行状态同步给时间线服务，服务层据此拒绝运行中的导入/删除。
    fn sync_timeline_running_flags(&self) {
        for conversation in self.conversations.iter().chain(self.all_conversations.iter()) {
            self.timeline_service.set_running(&conversation.id, Self::status_is_running(conversation.status));
        }
    }

    /// 创建/更新右栏「时间线」tab 的 TaskTimelineView（真实 TaskTimelineService 快照驱动）。
    fn sync_timeline_view(&mut self, conversation_id: String, view: TimelineView, cx: &mut Context<Self>) {
        let running = self.conversation_is_running(&conversation_id);
        self.timeline_service.set_running(&conversation_id, running);
        let theme = self.ui.theme;
        let reduce_motion = self.reduce_motion;
        if self.timeline_view.is_none()
            || self.timeline_conversation_id.as_deref() != Some(conversation_id.as_str())
        {
            let host = Arc::clone(&self.timeline_host);
            let id = conversation_id.clone();
            let entity = cx.new(move |cx| {
                TaskTimelineView::new(id, view, running, cx)
                    .with_theme(theme)
                    .with_host(host)
                    .with_reduce_motion(reduce_motion)
            });
            self.timeline_view = Some(entity);
            self.timeline_conversation_id = Some(conversation_id);
        } else if let Some(entity) = &self.timeline_view {
            entity.update(cx, |timeline, cx| {
                timeline.set_view(view, cx);
                timeline.set_running(running, cx);
                timeline.set_theme(theme, cx);
                timeline.set_reduce_motion(reduce_motion, cx);
            });
        }
    }

    fn node_for_conversation(&self, conversation_id: &str) -> Option<just_flow_core::NodeId> {
        self.workflow.as_ref()?.document.nodes.iter().find_map(|node| {
            if matches!(&node.kind, NodeKind::Agent { conversation_id: bound } if bound.as_str() == conversation_id) {
                Some(node.id.clone())
            } else {
                None
            }
        })
    }

    fn focus_conversation_on_map(&mut self, conversation_id: &str, cx: &mut Context<Self>) -> bool {
        let Some(node_id) = self.node_for_conversation(conversation_id) else {
            self.map_selection = FlowSelection::None;
            if let Some(map) = &self.map_view {
                map.update(cx, |map, cx| map.set_selection(FlowSelection::None, cx));
            }
            return false;
        };
        self.map_selection = FlowSelection::Node(node_id.clone());
        if let Some(map) = &self.map_view {
            map.update(cx, |map, cx| {
                map.set_selection(FlowSelection::Node(node_id.clone()), cx);
                map.focus_node(node_id, cx);
            });
        }
        true
    }

    fn sanitize_selection(&self, snapshot: &WorkflowSnapshot) -> FlowSelection {
        match &self.map_selection {
            FlowSelection::Node(node_id) if snapshot.document.node(node_id).is_some() => {
                self.map_selection.clone()
            }
            FlowSelection::Nodes(node_ids) => {
                let valid = node_ids
                    .iter()
                    .filter(|node_id| snapshot.document.node(node_id).is_some())
                    .cloned()
                    .collect::<Vec<_>>();
                FlowSelection::nodes(valid)
            }
            FlowSelection::Edge(edge_id) if snapshot.document.edge(edge_id).is_some() => {
                self.map_selection.clone()
            }
            _ => FlowSelection::None,
        }
    }

    fn ensure_map_view(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.workflow.clone() else {
            return;
        };
        if self.map_view.is_some() && self.map_workspace_id.as_deref() == Some(snapshot.workspace_id.as_str())
        {
            self.sync_map_view(cx);
            return;
        }
        let selection = self.sanitize_selection(&snapshot);
        self.map_selection = selection.clone();
        let props = WorkflowMapProps::new(snapshot.document.clone(), snapshot.registry.clone())
            .with_selection(selection)
            .with_overlay(snapshot.overlay.clone())
            .with_available_conversations(snapshot.available_conversations.clone())
            .with_conversation_settings(snapshot.conversation_settings.clone())
            .with_judge_models(snapshot.judge_models.clone())
            .with_subagent_activities(self.subagent_activities())
            .with_editable(snapshot.editable)
            .with_reduce_motion(self.reduce_motion)
            .with_theme(self.ui.theme);
        let queue = Arc::clone(&self.intent_queue);
        let view = cx.new(|cx| WorkflowMapView::new(props, cx).with_host(Arc::new(IntentBridge { queue })));
        self.map_view = Some(view);
        self.map_workspace_id = Some(snapshot.workspace_id);
    }

    fn sync_map_view(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.workflow.clone() else {
            self.map_view = None;
            self.map_workspace_id = None;
            return;
        };
        if self.map_workspace_id.as_deref() != Some(snapshot.workspace_id.as_str()) || self.map_view.is_none()
        {
            self.map_view = None;
            self.map_workspace_id = None;
            if self.ui.center_view == CenterView::Map {
                self.ensure_map_view(cx);
            }
            return;
        }
        // 地图不可见时不做任何布局/重绘；切回地图时由 set_center_view → ensure_map_view 用最新快照补齐。
        if self.ui.center_view != CenterView::Map {
            return;
        }
        let selection = self.sanitize_selection(&snapshot);
        let selection_changed = selection != self.map_selection;
        self.map_selection = selection.clone();
        let subagent_activities = self.subagent_activities();
        if let Some(view) = self.map_view.clone() {
            let theme = self.ui.theme;
            let reduce_motion = self.reduce_motion;
            let document_changed = view.read(cx).state().document() != &snapshot.document;
            if !document_changed
                && view.read(cx).state().overlay() == &snapshot.overlay
                && view.read(cx).state().props().subagent_activities == subagent_activities
                && view.read(cx).state().props().available_conversations == snapshot.available_conversations
                && view.read(cx).state().props().conversation_settings == snapshot.conversation_settings
                && view.read(cx).state().props().judge_models == snapshot.judge_models
                && view.read(cx).state().editable() == snapshot.editable
                && view.read(cx).state().props().theme == theme
                && view.read(cx).state().props().reduce_motion == reduce_motion
                && !selection_changed
            {
                return;
            }
            view.update(cx, |view, cx| {
                if document_changed {
                    view.set_document(snapshot.document.clone(), cx);
                }
                view.set_overlay(snapshot.overlay.clone(), cx);
                view.set_subagent_activities(subagent_activities, cx);
                view.set_available_conversations(snapshot.available_conversations.clone(), cx);
                view.set_conversation_settings(snapshot.conversation_settings.clone(), cx);
                view.set_judge_models(snapshot.judge_models.clone(), cx);
                view.set_editable(snapshot.editable, cx);
                view.set_theme(theme, cx);
                view.set_reduce_motion(reduce_motion, cx);
                if selection_changed {
                    view.set_selection(selection, cx);
                }
            });
        }
    }

    fn set_center_view(&mut self, view: CenterView, cx: &mut Context<Self>) {
        self.ui.set_center_view(view);
        self.view_epoch = self.view_epoch.wrapping_add(1);
        match view {
            CenterView::Conversation => {
                if let Some(conversation_id) = self.ui.selected_conversation_id.clone() {
                    self.ensure_chat_view(conversation_id, cx);
                }
            }
            CenterView::Map => self.ensure_map_view(cx),
            CenterView::Catalog(tab) => {
                if let Some(view) = self.catalog_view.clone() {
                    view.update(cx, |view, cx| {
                        view.set_tab(tab);
                        cx.notify();
                    });
                }
                self.load_catalog_snapshot(self.ui.selected_workspace_id.clone(), cx);
            }
        }
        cx.notify();
    }

    fn handle_workflow_intent(&mut self, intent: WorkflowIntent, cx: &mut Context<Self>) {
        match intent {
            WorkflowIntent::Select { selection } => {
                self.map_selection = selection.clone();
                if self.ui.center_view == CenterView::Map {
                    if let FlowSelection::Node(node_id) = &selection {
                        let bound = self
                            .workflow
                            .as_ref()
                            .and_then(|workflow| workflow.document.node(node_id))
                            .and_then(|node| node.conversation_id().cloned())
                            .map(|conversation_id| conversation_id.into_string());
                        if let Some(conversation_id) = bound {
                            self.ui.select_conversation(Some(conversation_id));
                            self.drawer_open = true;
                        } else {
                            self.drawer_open = false;
                        }
                    } else {
                        self.drawer_open = false;
                    }
                }
            }
            WorkflowIntent::OpenConversation { node_id, conversation_id } => {
                self.map_selection = FlowSelection::Node(node_id);
                self.drawer_open = false;
                if self.ui.settings_open {
                    self.close_settings(cx);
                }
                self.ui.set_center_view(CenterView::Conversation);
                self.ui.modal = None;
                self.modal_error = None;
                self.select_conversation(Some(conversation_id.into_string()), cx);
            }
            WorkflowIntent::OpenInspector { .. } => {}
            other => {
                if let Err(err) = self.backend.submit(AppCommand::WorkflowIntent(other)) {
                    self.error_banner = Some(format!("提交地图操作失败：{err}"));
                }
            }
        }
        cx.notify();
    }

    fn select_conversation(&mut self, conversation_id: Option<String>, cx: &mut Context<Self>) {
        // 子代理只存在于会话视图；在地图视图点击会话面板子代理时直接切回对话。
        if conversation_id.as_deref().is_some_and(|id| self.subagent_entry(id).is_some())
            && self.ui.center_view == CenterView::Map
        {
            self.ui.set_center_view(CenterView::Conversation);
        }
        if self.ui.center_view == CenterView::Map {
            if self.ui.selected_conversation_id == conversation_id {
                if let Some(id) = conversation_id.as_deref() {
                    self.drawer_open = true;
                    self.focus_conversation_on_map(id, cx);
                }
                self.request_workbench(conversation_id);
                cx.notify();
                return;
            }
            self.ui.select_conversation(conversation_id.clone());
            if let Some(id) = conversation_id.as_ref() {
                let _ = self.backend.submit(AppCommand::LoadSubagents { conversation_id: id.clone() });
            }
            self.view_epoch = self.view_epoch.wrapping_add(1);
            self.ui.modal = None;
            self.modal_error = None;
            match conversation_id.clone() {
                Some(id) => {
                    self.drawer_open = true;
                    self.focus_conversation_on_map(&id, cx);
                }
                None => {
                    self.drawer_open = false;
                    self.map_selection = FlowSelection::None;
                    if let Some(map) = &self.map_view {
                        map.update(cx, |map, cx| map.set_selection(FlowSelection::None, cx));
                    }
                }
            }
            self.request_workbench(conversation_id);
            cx.notify();
            return;
        }
        // 选中行的操作按钮点击可能冒泡到行本身；重复选中同一对话时不要关闭刚打开的模态。
        if self.ui.selected_conversation_id == conversation_id && self.chat_conversation_id == conversation_id
        {
            return;
        }
        self.ui.select_conversation(conversation_id.clone());
        self.view_epoch = self.view_epoch.wrapping_add(1);
        let workbench_target = conversation_id.clone();
        self.ui.close_settings();
        self.settings_page = None;
        self.ui.modal = None;
        self.modal_error = None;
        // 切换会话时重置属于上一会话的上下文/目标/回退状态，避免旧会话事件串台。
        self.context_usage = None;
        self.goal_state = None;
        self.rewind_state = None;
        self.steer_visible = false;
        match conversation_id {
            Some(id) => {
                self.session_panel_state.reset_list_expansion();
                self.ensure_chat_view(id.clone(), cx);
                let _ = self.backend.submit(AppCommand::LoadSubagents { conversation_id: id.clone() });
                self.focus_conversation_on_map(&id, cx);
                // 打开会话即视为已读；请求真实上下文/目标/回退状态。
                if self.all_conversations.iter().find(|meta| meta.id == id).is_some_and(|meta| meta.unread) {
                    let _ = self.backend.submit(AppCommand::SetConversationUnread {
                        conversation_id: id.clone(),
                        unread: false,
                    });
                }
                let _ =
                    self.backend.submit(AppCommand::LoadConversationExtras { conversation_id: id.clone() });
                self.remember_selection(Some(&id));
            }
            None => {
                self.chat_view = None;
                self.chat_conversation_id = None;
                self.chat_event_subscription = None;
                self.map_selection = FlowSelection::None;
                if let Some(map) = &self.map_view {
                    map.update(cx, |map, cx| map.set_selection(FlowSelection::None, cx));
                }
                self.remember_selection(None);
            }
        }
        self.request_workbench(workbench_target);
        cx.notify();
    }

    #[allow(dead_code)]
    fn toggle_workspace_trust(&mut self, cx: &mut Context<Self>) {
        let Some(workspace_id) = self.ui.selected_workspace_id.clone() else {
            return;
        };
        match self.backend.submit(AppCommand::ToggleWorkspaceTrust { workspace_id }) {
            Ok(()) => self.error_banner = None,
            Err(err) => self.error_banner = Some(format!("更新工作区信任状态失败：{err}")),
        }
        cx.notify();
    }

    fn open_new_workspace_modal(&mut self, cx: &mut Context<Self>) {
        self.ui.open_modal(AppModalKind::NewWorkspace);
        self.modal_error = None;
        self.modal_action_in_flight = false;
        self.trust_workspace = false;
        self.clear_workspace_inputs_on_render = true;
        self.error_banner = None;
        cx.notify();
    }

    fn close_modal(&mut self, cx: &mut Context<Self>) {
        self.ui.close_modal();
        self.catalog_workspace_created_in_settings = false;
        self.modal_error = None;
        self.rename_target_id = None;
        self.delete_target_id = None;
        self.workspace_directory_target = None;
        self.delete_workspace_target = None;
        self.restart_target_id = None;
        if self.rewind_modal.is_some() {
            self.rewind_modal = None;
        }
        self.modal_action_in_flight = false;
        cx.notify();
    }

    fn browse_workspace_directory(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |weak, cx| {
            let options = PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some("选择工作区目录".into()),
            };
            let receiver = cx.update(|app| app.prompt_for_paths(options));
            let outcome = receiver.await;
            let resolved: Result<Option<Vec<PathBuf>>, String> = match outcome {
                Ok(Ok(paths)) => Ok(paths),
                Ok(Err(err)) => Err(err.to_string()),
                Err(_) => Ok(None),
            };
            let update = match resolved {
                Ok(Some(paths)) if !paths.is_empty() => {
                    let path = paths[0].display().to_string();
                    Some((Some(path), None))
                }
                Ok(_) => None,
                Err(err) => Some((None, Some(err))),
            };
            if let Some((path, error)) = update {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(path) = path {
                        this.deferred_workspace_path = Some(path);
                        this.modal_error = None;
                    }
                    if let Some(error) = error {
                        this.modal_error = Some(format!("打开目录选择器失败：{error}"));
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn try_create_workspace(&mut self, cx: &mut Context<Self>) {
        if self.modal_action_in_flight {
            return;
        }
        let raw_path = self.workspace_path_input.read(cx).content().trim().to_owned();
        let raw_name = self.workspace_name_input.read(cx).content().trim().to_owned();
        if raw_path.is_empty() {
            self.modal_error = Some("请选择或输入工作区目录路径".to_owned());
            cx.notify();
            return;
        }
        match self.backend.submit(AppCommand::CreateWorkspace {
            path: raw_path,
            display_name: raw_name,
            trusted: self.trust_workspace,
        }) {
            Ok(()) => {
                self.modal_action_in_flight = true;
                self.modal_error = None;
            }
            Err(err) => self.modal_error = Some(format!("创建工作区失败：{err}")),
        }
        cx.notify();
    }

    fn new_conversation(&mut self, cx: &mut Context<Self>) {
        let Some(workspace_id) = self.ui.selected_workspace_id.clone() else {
            self.error_banner = Some("请先选择或添加一个工作区，再新建对话".to_owned());
            cx.notify();
            return;
        };
        if self.conversation_creating {
            return;
        }
        match self.backend.submit(AppCommand::CreateConversation { workspace_id, preset_id: None }) {
            Ok(()) => {
                self.conversation_creating = true;
                self.error_banner = None;
            }
            Err(err) => self.error_banner = Some(format!("新建对话失败：{err}")),
        }
        cx.notify();
    }

    fn open_rename_modal(&mut self, conversation_id: String, cx: &mut Context<Self>) {
        let Some(conversation) = self.conversations.iter().find(|conv| conv.id == conversation_id) else {
            return;
        };
        self.rename_target_id = Some(conversation_id);
        self.workspace_rename_target = None;
        self.deferred_rename_text = Some(conversation.title.clone());
        self.modal_error = None;
        self.modal_action_in_flight = false;
        self.ui.open_modal(AppModalKind::RenameConversation);
        cx.notify();
    }

    fn open_workspace_rename_modal(&mut self, workspace_id: String, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspaces.iter().find(|workspace| workspace.id == workspace_id) else {
            return;
        };
        self.workspace_rename_target = Some(workspace_id);
        self.rename_target_id = None;
        self.deferred_rename_text = Some(workspace.display_name.clone());
        self.modal_error = None;
        self.modal_action_in_flight = false;
        self.ui.open_modal(AppModalKind::RenameConversation);
        cx.notify();
    }

    /// 同一侧栏条目在 450ms 内再次点击视为双击（避免依赖 GPUI click 事件计数）。
    fn consume_sidebar_double_click(&mut self, key: &str) -> bool {
        let is_double = self
            .last_sidebar_click
            .as_ref()
            .is_some_and(|(last_key, at)| last_key == key && at.elapsed() <= Duration::from_millis(450));
        if is_double {
            self.last_sidebar_click = None;
        } else {
            self.last_sidebar_click = Some((key.to_owned(), Instant::now()));
        }
        is_double
    }

    fn confirm_rename(&mut self, cx: &mut Context<Self>) {
        if self.modal_action_in_flight {
            return;
        }
        let title = self.rename_input.read(cx).content().trim().to_owned();
        if let Some(workspace_id) = self.workspace_rename_target.clone() {
            if title.is_empty() {
                self.modal_error = Some("工作区名称不能为空".to_owned());
                cx.notify();
                return;
            }
            match self.backend.submit(AppCommand::RenameWorkspace { workspace_id, display_name: title }) {
                Ok(()) => {
                    self.modal_action_in_flight = true;
                    self.modal_error = None;
                }
                Err(err) => self.modal_error = Some(format!("重命名工作区失败：{err}")),
            }
            cx.notify();
            return;
        }
        let Some(target_id) = self.rename_target_id.clone() else {
            return;
        };
        if title.is_empty() {
            self.modal_error = Some("对话标题不能为空".to_owned());
            cx.notify();
            return;
        }
        match self.backend.submit(AppCommand::RenameConversation { conversation_id: target_id, title }) {
            Ok(()) => {
                self.modal_action_in_flight = true;
                self.modal_error = None;
            }
            Err(err) => self.modal_error = Some(format!("重命名失败：{err}")),
        }
        cx.notify();
    }

    #[allow(dead_code)]
    fn toggle_pin(&mut self, conversation_id: String, cx: &mut Context<Self>) {
        let Some(conversation) = self.conversations.iter().find(|conv| conv.id == conversation_id) else {
            return;
        };
        let pinned = !conversation.pinned;
        match self.backend.submit(AppCommand::SetConversationPinned { conversation_id, pinned }) {
            Ok(()) => self.error_banner = None,
            Err(err) => self.error_banner = Some(format!("置顶操作失败：{err}")),
        }
        cx.notify();
    }

    #[allow(dead_code)]
    fn toggle_archive(&mut self, conversation_id: String, cx: &mut Context<Self>) {
        let Some(conversation) = self.conversations.iter().find(|conv| conv.id == conversation_id) else {
            return;
        };
        let archived = !conversation.archived;
        match self.backend.submit(AppCommand::SetConversationArchived { conversation_id, archived }) {
            Ok(()) => self.error_banner = None,
            Err(err) => self.error_banner = Some(format!("归档操作失败：{err}")),
        }
        cx.notify();
    }

    fn open_delete_modal(&mut self, conversation_id: String, cx: &mut Context<Self>) {
        self.delete_target_id = Some(conversation_id);
        self.modal_error = None;
        self.modal_action_in_flight = false;
        self.ui.open_modal(AppModalKind::DeleteConversation);
        cx.notify();
    }

    fn confirm_delete(&mut self, cx: &mut Context<Self>) {
        if self.modal_action_in_flight {
            return;
        }
        let Some(target_id) = self.delete_target_id.clone() else {
            return;
        };
        match self.backend.submit(AppCommand::DeleteConversation { conversation_id: target_id }) {
            Ok(()) => {
                self.modal_action_in_flight = true;
                self.modal_error = None;
            }
            Err(err) => self.modal_error = Some(format!("删除对话失败：{err}")),
        }
        cx.notify();
    }

    fn open_start_workflow_modal(&mut self, cx: &mut Context<Self>) {
        if self.ui.selected_workspace_id.is_none() {
            self.error_banner = Some("请先选择或添加一个工作区，再启动工作流".to_owned());
            cx.notify();
            return;
        }
        if self
            .workflow
            .as_ref()
            .and_then(|workflow| workflow.run.as_ref())
            .is_some_and(|run| run.run.status.is_active())
        {
            self.error_banner = Some("当前工作区已有活动的工作流运行；请先停止或等待完成".to_owned());
            cx.notify();
            return;
        }
        self.ui.open_modal(AppModalKind::StartWorkflow);
        self.modal_error = None;
        self.modal_action_in_flight = false;
        self.deferred_start_instruction = Some("按已制定的计划开始执行".to_owned());
        self.deferred_run_max_rounds = Some("32".to_owned());
        self.error_banner = None;
        cx.notify();
    }

    fn confirm_start_workflow(&mut self, cx: &mut Context<Self>) {
        if self.ui.modal != Some(AppModalKind::StartWorkflow) || self.modal_action_in_flight {
            return;
        }
        let Some(workspace_id) = self.ui.selected_workspace_id.clone() else {
            self.modal_error = Some("请先选择或添加一个工作区".to_owned());
            cx.notify();
            return;
        };
        let instruction = self.start_instruction_input.read(cx).content().trim().to_owned();
        let raw_max_rounds = self.run_max_rounds_input.read(cx).content().trim().to_owned();
        let max_rounds = if raw_max_rounds.is_empty() {
            None
        } else {
            match raw_max_rounds.parse::<u32>() {
                Ok(value) if value > 0 => Some(value),
                _ => {
                    self.modal_error = Some("最大轮次必须是大于 0 的整数".to_owned());
                    cx.notify();
                    return;
                }
            }
        };
        match self.backend.submit(AppCommand::StartRun { workspace_id, instruction, max_rounds }) {
            Ok(()) => {
                self.close_modal(cx);
                self.error_banner = None;
            }
            Err(err) => {
                self.modal_error = Some(format!("启动工作流失败：{err}"));
                cx.notify();
            }
        }
    }

    fn pause_workflow(&mut self, cx: &mut Context<Self>) {
        let Some(workspace_id) = self.ui.selected_workspace_id.clone() else {
            return;
        };
        if let Err(err) = self.backend.submit(AppCommand::PauseRun { workspace_id }) {
            self.error_banner = Some(format!("暂停工作流失败：{err}"));
        }
        cx.notify();
    }

    fn stop_workflow(&mut self, cx: &mut Context<Self>) {
        let Some(workspace_id) = self.ui.selected_workspace_id.clone() else {
            return;
        };
        if let Err(err) = self.backend.submit(AppCommand::StopRun { workspace_id }) {
            self.error_banner = Some(format!("停止工作流失败：{err}"));
        }
        cx.notify();
    }

    fn continue_workflow(&mut self, cx: &mut Context<Self>) {
        let Some(workspace_id) = self.ui.selected_workspace_id.clone() else {
            return;
        };
        if let Err(err) = self.backend.submit(AppCommand::ContinueRun { workspace_id }) {
            self.error_banner = Some(format!("继续工作流失败：{err}"));
        }
        cx.notify();
    }

    fn reload_workflow_map(&mut self, cx: &mut Context<Self>) {
        match self.backend.submit(AppCommand::ReloadWorkflowMap) {
            Ok(()) => self.error_banner = None,
            Err(err) => self.error_banner = Some(format!("重新加载工作流地图失败：{err}")),
        }
        cx.notify();
    }

    fn open_selected_conversation_view(&mut self, cx: &mut Context<Self>) {
        self.drawer_open = false;
        if let Some(conversation_id) = self.ui.selected_conversation_id.clone() {
            self.ui.set_center_view(CenterView::Conversation);
            self.ensure_chat_view(conversation_id, cx);
            cx.notify();
        }
    }

    fn pending_command_context(&self) -> Option<(String, just_flow_core::RunId, String)> {
        let workflow = self.workflow.as_ref()?;
        let run = workflow.run.as_ref()?;
        let pending = workflow.pending_interactions.first()?;
        Some((workflow.workspace_id.clone(), run.run.id.clone(), pending.interaction_id.clone()))
    }

    fn submit_workflow_approval(&mut self, answer: ApprovalAnswer, cx: &mut Context<Self>) {
        let Some((workspace_id, run_id, interaction_id)) = self.pending_command_context() else {
            self.error_banner = Some("当前没有等待审批的工作流交互".to_owned());
            cx.notify();
            return;
        };
        if let Err(err) = self.backend.submit(AppCommand::AnswerWorkflowApproval {
            workspace_id,
            run_id,
            interaction_id,
            answer,
        }) {
            self.error_banner = Some(format!("提交审批回答失败：{err}"));
        }
        cx.notify();
    }

    fn submit_workflow_interaction(&mut self, response: InteractionResponse, cx: &mut Context<Self>) {
        let Some((workspace_id, run_id, interaction_id)) = self.pending_command_context() else {
            self.error_banner = Some("当前没有等待回答的工作流交互".to_owned());
            cx.notify();
            return;
        };
        if let Err(err) = self.backend.submit(AppCommand::AnswerWorkflowInteraction {
            workspace_id,
            run_id,
            interaction_id,
            response,
        }) {
            self.error_banner = Some(format!("提交工作流回答失败：{err}"));
        }
        cx.notify();
    }

    fn confirm_workflow_answer(&mut self, cx: &mut Context<Self>) {
        if self.pending_command_context().is_none() {
            return;
        }
        let mut text = self.workflow_answer_input.read(cx).content().trim().to_owned();
        if text.is_empty() {
            if let Some(prefill) = self
                .workflow
                .as_ref()
                .and_then(|workflow| workflow.pending_interactions.first())
                .and_then(|pending| pending.prefill.clone())
            {
                text = prefill.trim().to_owned();
            }
        }
        if text.is_empty() {
            self.error_banner = Some("请输入回答后再提交".to_owned());
            cx.notify();
            return;
        }
        self.submit_workflow_interaction(InteractionResponse::Value(text), cx);
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        let was_open = self.ui.settings_open;
        self.ui.close_settings();
        self.settings_page = None;
        self.settings_catalog_views.clear();
        // 若首次迁移向导在设置页打开期间到达，离开设置页时补弹（「稍后」会清空 pending）。
        let pending_migration =
            self.catalog_migration.is_some() && !self.catalog.migration_completed().unwrap_or(true);
        if let Ok(mut state) = self.shared_ui.lock() {
            state.close_settings_requested = false;
        }
        if let Err(err) = self.backend.submit(AppCommand::Refresh) {
            self.error_banner = Some(err);
        }
        if was_open {
            if pending_migration && self.ui.modal.is_none() {
                self.ui.open_modal(AppModalKind::CatalogMigration);
            }
            cx.notify();
        }
    }

    /// 启动 Hook 审查：存在 Untrusted/Modified（全局 + 受信项目）时进入主界面前弹三选项模态。
    fn maybe_check_startup_hooks(&mut self) {
        if self.startup_hooks_review_checked {
            return;
        }
        self.startup_hooks_review_checked = true;
        let Some(runtime) = &self.runtime else { return };
        let catalog = runtime_wiring::merged_hook_catalog(&runtime.host, &self.workspaces);
        if catalog.pending_review > 0 {
            self.startup_hooks_review = Some(HooksReviewModal {
                pending_review: catalog.pending_review,
                issues: catalog.issues.len(),
            });
        }
        let ts_catalog = runtime_wiring::merged_ts_catalog(&runtime.host, &self.workspaces);
        if !ts_catalog.migrated && ts_catalog.pending_review() > 0 {
            let names = ts_catalog
                .entries
                .iter()
                .filter(|entry| !entry.trusted)
                .take(8)
                .map(|entry| format!("{}（{}）", entry.name, entry.source_label()))
                .collect();
            self.startup_ts_migration = Some(TsMigrationModal {
                pending_review: ts_catalog.pending_review(),
                issues: ts_catalog.issues.len(),
                names,
            });
        }
    }

    fn refresh_hooks_views(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = &self.hooks_view {
            view.update(cx, |view, cx| {
                view.refresh();
                cx.notify();
            });
        }
    }

    fn review_hooks_from_modal(&mut self, cx: &mut Context<Self>) {
        self.startup_hooks_review = None;
        self.open_settings_section(SettingsSection::Hooks, cx);
        cx.notify();
    }

    fn review_extensions_from_modal(&mut self, cx: &mut Context<Self>) {
        self.startup_ts_migration = None;
        self.open_settings_section(SettingsSection::Hooks, cx);
        if let Some(view) = &self.hooks_view {
            view.update(cx, |view, cx| {
                view.set_tab(crate::hooks_ui::HooksManagementTab::TsExtensions);
                cx.notify();
            });
        }
        cx.notify();
    }

    fn continue_ts_migration_without_trusting(&mut self, cx: &mut Context<Self>) {
        if let Some(runtime) = &self.runtime {
            // 只记录“已看过首次迁移提示”，绝不自动信任任何扩展。
            if let Err(error) = runtime.host.ts_extensions().mark_migrated() {
                self.error_banner = Some(format!("记录 TS 扩展迁移状态失败：{error}"));
            }
        }
        self.startup_ts_migration = None;
        self.refresh_hooks_views(cx);
        cx.notify();
    }

    fn trust_all_hooks_from_modal(&mut self, cx: &mut Context<Self>) {
        let Some(runtime) = &self.runtime else {
            self.startup_hooks_review = None;
            return;
        };
        let mut result = runtime.host.hooks().trust_all(None);
        if result.is_ok() {
            for workspace in self.workspaces.iter().filter(|workspace| workspace.trusted) {
                let context = HookWorkspace { root: PathBuf::from(&workspace.path), trusted: true };
                match runtime.host.hooks().trust_all(Some(&context)) {
                    Ok(_) => {}
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                }
            }
        }
        match result {
            Ok(count) => {
                self.toast = Some(format!("已信任 {count} 个钩子当前定义。"));
                self.toast_reveal_path = None;
            }
            Err(error) => self.error_banner = Some(format!("信任全部 Hook 失败：{error}")),
        }
        self.startup_hooks_review = None;
        self.refresh_hooks_views(cx);
        cx.notify();
    }

    fn ensure_settings_page(&mut self, cx: &mut Context<Self>) {
        if self.settings_page.is_some() {
            return;
        }
        let theme = self.ui.theme;
        let initial_section = self.ui.settings_section;
        let preferences = {
            let guard = self.shared_prefs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.to_settings_ui()
        };
        let service = self.settings_service.clone();
        let store = self.store.clone();
        let shared = Arc::clone(&self.shared_ui);
        let shared_prefs = Arc::clone(&self.shared_prefs);
        let preferences_callback =
            Arc::new(move |new_preferences: &SettingsUiPreferences| -> Result<(), ServiceError> {
                let snapshot = {
                    let mut guard = shared_prefs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.apply_settings_ui(new_preferences);
                    guard.clone()
                };
                snapshot.save(&store).map_err(ServiceError::internal)?;
                if let Ok(mut state) = shared.lock() {
                    state.preferences = new_preferences.clone();
                }
                Ok(())
            });
        let shared_close = Arc::clone(&self.shared_ui);
        let close_callback = Arc::new(move || {
            if let Ok(mut state) = shared_close.lock() {
                state.close_settings_requested = true;
            }
        });
        let preview_callback =
            Arc::new(move |_kind: NotificationEventKind, sound: NotificationSound, volume: f32| {
                crate::backend::preview_notification_sound(sound, volume);
            });
        let orchestrator_for_archive = self.orchestrator.clone();
        let shared_archive = Arc::clone(&self.shared_ui);
        let archived_callback = Arc::new(
            move |action: ArchivedConversationAction,
                  item: &ArchivedConversationItem|
                  -> Result<(), ServiceError> {
                let Some(orchestrator) = orchestrator_for_archive.clone() else {
                    return Err(ServiceError::internal("会话服务不可用"));
                };
                let result: Result<(), ServiceError> = match action {
                    ArchivedConversationAction::Open | ArchivedConversationAction::Unarchive => {
                        orchestrator.set_conversation_archived(&item.id, false).map(|_| ())
                    }
                    ArchivedConversationAction::Delete => orchestrator.delete_conversation(&item.id),
                };
                result?;
                if let Ok(mut state) = shared_archive.lock() {
                    state.pending_archived_action = Some((action, item.id.clone()));
                }
                Ok(())
            },
        );
        let stored_computer = load_computer_use(&self.store);
        let computer_state = Arc::new(Mutex::new(stored_computer.state.clone()));
        let computer_settings = Arc::new(Mutex::new(stored_computer.settings.clone()));
        let host: Arc<dyn ComputerUseHost> = Arc::new(PersistentComputerUseHost {
            store: self.store.clone(),
            state: Arc::clone(&computer_state),
            settings: Arc::clone(&computer_settings),
        });
        let about = SettingsAboutInfo::default();
        let archived_items = build_archived_items(&self.workspaces, &self.all_conversations);
        let reduce_motion = self.reduce_motion;
        // 同步取一份当前快照作为首帧数据：用户从设置侧栏进入「技能与插件」时无需等待后台 LoadCatalog。
        let initial_workspace = self.ui.selected_workspace_id.clone();
        let catalog_snapshot = self
            .catalog
            .snapshot(initial_workspace.as_deref())
            .unwrap_or_else(|_| self.catalog_snapshot.clone().unwrap_or_default());
        self.catalog_snapshot = Some(catalog_snapshot.clone());
        let catalog = self.catalog_for_app();
        let catalog_workspace = Arc::new(Mutex::new(self.ui.selected_workspace_id.clone()));
        let catalog_async_result = Arc::clone(&self.catalog_import_result);
        let catalog_add_workspace = Arc::clone(&self.catalog_add_workspace_requested);
        let hwnd = Arc::new(Mutex::new(self.window_handle));
        let skill_view = cx.new(|_| {
            CatalogView::new(catalog_snapshot.clone())
                .with_theme(theme)
                .with_reduce_motion(reduce_motion)
                .with_embedded(true)
                .with_host(Arc::new(AppCatalogHost {
                    catalog,
                    orchestrator: self.orchestrator.clone(),
                    workspace_id: catalog_workspace.clone(),
                    window_handle: Arc::clone(&hwnd),
                    async_result: catalog_async_result,
                    add_workspace_requested: catalog_add_workspace,
                }))
        });
        skill_view.update(cx, |view, cx| {
            view.sync_workspaces();
            cx.notify();
        });
        self.settings_catalog_views = vec![skill_view.clone()];
        let selected_workspace_for_hooks = self
            .ui
            .selected_workspace_id
            .as_deref()
            .and_then(|id| self.workspaces.iter().find(|workspace| workspace.id == id).cloned());
        let hooks_view = match (self.runtime.as_ref(), self.orchestrator.clone()) {
            (Some(runtime), Some(orchestrator)) => {
                let host: Arc<dyn HooksManagementHost> = Arc::new(AppHooksHost {
                    host: runtime.host.clone(),
                    workspace: selected_workspace_for_hooks,
                    orchestrator,
                });
                Some(cx.new(|cx| HooksExtensionsView::new(host, theme, cx)))
            }
            _ => None,
        };
        self.hooks_view = hooks_view.clone();
        let environment_view = match (self.orchestrator.clone(), self.backend.command_sender()) {
            (Some(orchestrator), Some(commands)) => {
                let host: Arc<dyn EnvironmentHost> =
                    Arc::new(AppEnvironmentBridge { orchestrator, commands });
                Some(cx.new(|cx| EnvironmentSettingsView::new(host, theme, cx)))
            }
            _ => None,
        };
        self.environment_view = environment_view.clone();
        let page = cx.new(move |cx| {
            let mut page = SettingsPage::new(service)
                .with_theme(theme)
                .with_system_theme(theme)
                .with_preferences(preferences)
                .with_about(about)
                .with_on_preferences_changed(preferences_callback)
                .with_on_preview_sound(preview_callback)
                .with_on_archived_action(archived_callback)
                .with_archived_conversations(archived_items)
                .with_on_provider_models(std::sync::Arc::new(|base_url, api, api_key| {
                    crate::provider_probe::fetch_models(base_url, api, api_key)
                }))
                .with_on_close(close_callback);
            let computer_view = cx.new(|_| {
                ComputerUseSettingsView::new(stored_computer.state, stored_computer.settings)
                    .with_theme(theme)
                    .with_host(host)
            });
            page.register_extension(SettingsExtensionView::new(
                settings_slots::COMPUTER_USE,
                "电脑操控",
                computer_view,
            ));
            page.register_extension(SettingsExtensionView::new(
                settings_slots::SKILL_MCP,
                "技能与连接器",
                skill_view,
            ));
            if let Some(hooks_view) = hooks_view {
                page.register_extension(
                    SettingsExtensionView::new(settings_slots::HOOKS_EXTENSIONS, "钩子与扩展", hooks_view)
                        .with_section(SettingsSection::Hooks),
                );
            }
            if let Some(environment_view) = environment_view {
                page.register_extension(
                    SettingsExtensionView::new("settings.slot.environment.runtime", "环境", environment_view)
                        .with_description("真实检测 PowerShell 7 与 Just；可保存并验证 PowerShell 7 路径。")
                        .with_section(SettingsSection::Environment),
                );
            }
            page.set_active_section(initial_section);
            page
        });
        self.settings_page = Some(page);
    }

    /// 记住上次选中的工作区/会话（启动恢复用）。
    fn remember_selection(&mut self, conversation_id: Option<&str>) {
        // 子代理不进入主会话启动恢复：记住它所属的树根主会话，重启后回到该主会话。
        let persisted_id = conversation_id.map(|id| {
            self.subagent_entry(id)
                .map(|entry| entry.root_conversation_id.clone())
                .unwrap_or_else(|| id.to_owned())
        });
        let snapshot = {
            let mut guard = self.shared_prefs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.last_selected_workspace_id = self.ui.selected_workspace_id.clone();
            guard.last_selected_conversation_id = persisted_id;
            guard.clone()
        };
        self.last_applied_preferences = Some(snapshot.clone());
        let _ = self.backend.submit(AppCommand::SaveUiPreferences { snapshot: Box::new(snapshot) });
    }

    /// 启动恢复：按界面偏好中的上次选中会话恢复选择（启动偏好为“新对话”时不恢复）。
    fn restore_startup_selection(&mut self, prefs: &UiPreferencesSnapshot, cx: &mut Context<Self>) {
        if prefs.startup == "new_conversation" {
            return;
        }
        let Some(conversation_id) = prefs.last_selected_conversation_id.clone() else {
            return;
        };
        let Some(meta) =
            self.all_conversations.iter().find(|meta| meta.id == conversation_id && !meta.archived).cloned()
        else {
            return;
        };
        if let Some(workspace_id) = meta.workspace_id.clone() {
            if self.workspaces.iter().any(|workspace| workspace.id == workspace_id) {
                self.ui.selected_workspace_id = Some(workspace_id.clone());
                let _ = self.backend.submit(AppCommand::SelectWorkspace { workspace_id: Some(workspace_id) });
            }
        }
        self.select_conversation(Some(conversation_id), cx);
    }

    /// 折叠/展开工作区分组（仅切换展开状态，不改变选中会话），并持久化。
    fn toggle_workspace_collapsed(&mut self, workspace_id: String, cx: &mut Context<Self>) {
        self.ui.toggle_workspace_collapsed(&workspace_id);
        let collapsed = self.ui.collapsed_workspaces.clone();
        self.mutate_preferences(cx, move |prefs| {
            prefs.collapsed_workspaces = collapsed;
        });
        cx.notify();
    }

    #[allow(dead_code)]
    fn conversation_workflow_info(&self, conversation_id: &str) -> (bool, Option<NodeRunStatus>) {
        let Some(workflow) = &self.workflow else {
            return (false, None);
        };
        let Some(node) = workflow.document.nodes.iter().find(|node| {
            matches!(&node.kind, NodeKind::Agent { conversation_id: bound } if bound.as_str() == conversation_id)
        }) else {
            return (false, None);
        };
        let is_leader = workflow.document.leader_node_id.as_ref() == Some(&node.id);
        let status = workflow.run.as_ref().and_then(|run| {
            run.nodes.iter().find(|state| state.node_id == node.id).map(|state| state.status)
        });
        (is_leader, status)
    }

    fn conversation_lock_status(&self) -> Option<RunStatus> {
        let workflow = self.workflow.as_ref()?;
        let run = workflow.run.as_ref()?;
        if !matches!(run.run.status, RunStatus::Running | RunStatus::WaitingForUser) {
            return None;
        }
        let selected = self.ui.selected_conversation_id.as_deref()?;
        let participates = run.run.snapshot.nodes.iter().any(|node| {
            matches!(&node.kind, NodeKind::Agent { conversation_id } if conversation_id.as_str() == selected)
        });
        participates.then_some(run.run.status)
    }

    // -----------------------------------------------------------------------
    // 渲染：侧栏 / 顶栏 / 中央 / Review / 设置 / 模态 / Toast
    // -----------------------------------------------------------------------

    #[allow(dead_code)]
    fn action_chip(
        theme: &Theme,
        id: String,
        label: &'static str,
        danger: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let c = theme.colors;
        div()
            .id(id)
            .px(theme.spacing.xs)
            .py(theme.spacing.xxs)
            .rounded(theme.radii.xs)
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover))
            .text_size(theme.typography.micro)
            .text_color(if danger { c.danger } else { c.text_secondary })
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                on_click(this, cx);
                cx.notify();
            }))
    }

    fn selected_conversation_running(&self) -> bool {
        let Some(id) = self.ui.selected_conversation_id.as_deref() else {
            return false;
        };
        self.all_conversations.iter().find(|meta| meta.id == id).is_some_and(|meta| {
            matches!(meta.status, ConversationStatus::Running | ConversationStatus::Starting)
        })
    }

    fn render_running_steer_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let mode = match self.current_send_mode() {
            SendMode::Steer => ChatSendModeUi::Steer,
            SendMode::FollowUp => ChatSendModeUi::FollowUp,
        };
        div()
            .id("running-steer-bar")
            .flex_none()
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .px(theme.spacing.lg)
            .py(theme.spacing.xs)
            .border_b_1()
            .border_color(c.border)
            .bg(c.surface_muted)
            .child(
                div()
                    .flex_none()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_secondary)
                    .child(format!("运行中发送 · 当前：{}", mode.label_zh())),
            )
            .child(div().flex_1().min_w_0().child(self.steer_input.clone()))
            .child(
                components::icon_button(theme, "running-steer-mode", Icon::ArrowRightLeft)
                    .aria_label("切换引导/排队")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let next = match this.current_send_mode() {
                            SendMode::Steer => "queue",
                            SendMode::FollowUp => "steer",
                        };
                        this.mutate_preferences(cx, |prefs| prefs.default_send_mode = next.to_owned());
                        cx.notify();
                    })),
            )
            .child(
                components::icon_button(theme, "running-steer-send", Icon::Send)
                    .aria_label("发送")
                    .on_click(cx.listener(|this, _, _, cx| this.submit_steer(cx))),
            )
    }

    fn render_catalog(&self, theme: &Theme, _cx: &mut Context<Self>) -> AnyElement {
        if let Some(view) = &self.catalog_view {
            return div()
                .id("catalog-page")
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .child(view.clone())
                .into_any_element();
        }
        review_placeholder(
            theme,
            if self.catalog_loading {
                "正在读取技能与连接器目录…"
            } else {
                "正在准备目录页…"
            },
            "目录数据来自 just-catalog（真实 SQLite 与技能库）；未加载时显示此提示。",
        )
        .child(div().flex_none())
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn menu_item(
        &self,
        theme: &Theme,
        id: String,
        label: &str,
        danger: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let c = theme.colors;
        div()
            .id(SharedString::from(id))
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .px(theme.spacing.sm)
            .py(px(6.0))
            .rounded(theme.radii.sm)
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover))
            .text_size(theme.typography.xs)
            .text_color(if danger { c.danger } else { c.text_primary })
            .child(label.to_owned())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                on_click(this, cx);
                cx.notify();
            }))
    }

    fn set_menu_page(&mut self, page: MenuPage) {
        if let Some(menu) = self.menu.as_mut() {
            menu.page = page;
        }
    }

    fn render_menu(
        &self,
        theme: &Theme,
        viewport_width: f32,
        viewport_height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(menu) = self.menu.clone() else {
            return div().into_any_element();
        };
        let c = theme.colors;
        let width = 260.0_f32;
        let x = menu.x.clamp(8.0, (viewport_width - width - 8.0).max(8.0));
        let max_height = 520.0_f32.min((viewport_height - 16.0).max(120.0));
        let y = menu.y.clamp(8.0, (viewport_height - max_height - 8.0).max(8.0));
        let panel = match menu.kind.clone() {
            MenuKind::Workspace { workspace_id } => {
                self.render_workspace_menu(theme, &workspace_id, menu.page, cx)
            }
            MenuKind::Conversation { conversation_id } => {
                self.render_conversation_menu(theme, &conversation_id, menu.page, cx)
            }
            MenuKind::SessionPanelMore => self.render_session_panel_menu(theme, cx),
        };
        div()
            .id("app-context-menu")
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(width))
            .max_h(px(max_height))
            .occlude()
            .overflow_y_scroll()
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .p(px(4.0))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .child(panel)
            .into_any_element()
    }

    fn render_workspace_menu(
        &self,
        theme: &Theme,
        workspace_id: &str,
        page: MenuPage,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = theme.colors;
        let Some(workspace) = self.workspaces.iter().find(|ws| ws.id == workspace_id).cloned() else {
            return div()
                .p(theme.spacing.sm)
                .text_size(theme.typography.xs)
                .text_color(c.text_muted)
                .child("工作区已不存在");
        };
        let id = workspace.id.clone();
        let mut panel = div().flex().flex_col().gap(px(1.0));
        match page {
            MenuPage::Root => {
                let id_dir = id.clone();
                panel = panel
                    .child(self.menu_item(
                        theme,
                        "ws-menu-directory".to_owned(),
                        "设置项目目录…",
                        false,
                        cx,
                        move |this, cx| this.open_workspace_directory_modal(id_dir.clone(), cx),
                    ))
                    .child(self.menu_item(
                        theme,
                        "ws-menu-color".to_owned(),
                        "颜色 ▸",
                        false,
                        cx,
                        |this, _cx| this.set_menu_page(MenuPage::Color),
                    ))
                    .child(self.menu_item(
                        theme,
                        "ws-menu-icon".to_owned(),
                        "图标 ▸",
                        false,
                        cx,
                        |this, _cx| this.set_menu_page(MenuPage::Icon),
                    ))
                    .child(self.menu_item(theme, "ws-menu-copy".to_owned(), "复制目录", false, cx, {
                        let path = workspace.path.clone();
                        move |this, cx| {
                            this.menu = None;
                            this.copy_to_clipboard(path.clone(), "已复制工作区目录路径", cx);
                        }
                    }))
                    .child(self.menu_item(
                        theme,
                        "ws-menu-pin".to_owned(),
                        if workspace.pinned { "取消置顶工作区" } else { "置顶工作区" },
                        false,
                        cx,
                        {
                            let id = id.clone();
                            let pinned = workspace.pinned;
                            move |this, _cx| {
                                this.menu = None;
                                if let Err(err) = this.backend.submit(AppCommand::SetWorkspacePinned {
                                    workspace_id: id.clone(),
                                    pinned: !pinned,
                                }) {
                                    this.error_banner = Some(format!("置顶工作区失败：{err}"));
                                }
                            }
                        },
                    ))
                    .child(self.menu_item(
                        theme,
                        "ws-menu-trust".to_owned(),
                        if workspace.trusted { "取消信任此工作区" } else { "信任此工作区" },
                        false,
                        cx,
                        {
                            let id = id.clone();
                            move |this, _cx| {
                                this.menu = None;
                                if let Err(err) = this
                                    .backend
                                    .submit(AppCommand::ToggleWorkspaceTrust { workspace_id: id.clone() })
                                {
                                    this.error_banner = Some(format!("更新信任状态失败：{err}"));
                                }
                            }
                        },
                    ))
                    .child(components::divider(theme))
                    .child(self.menu_item(
                        theme,
                        "ws-menu-delete".to_owned(),
                        "从 Just Agent 移除…",
                        true,
                        cx,
                        {
                            let id = id.clone();
                            move |this, cx| this.open_delete_workspace_modal(id.clone(), cx)
                        },
                    ));
            }
            MenuPage::Color => {
                panel = panel.child(menu_hint(theme, "工作区颜色（中性/低饱和）"));
                let mut grid = div().flex().flex_wrap().gap(px(6.0)).px(theme.spacing.sm).py(px(4.0));
                for hex in WORKSPACE_COLORS {
                    let id_hex = id.clone();
                    let color = parse_hex_color(hex).unwrap_or(c.text_secondary);
                    grid = grid.child(
                        div()
                            .id(SharedString::from(format!("ws-color-{hex}-{id}")))
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(theme.radii.xs)
                            .cursor_pointer()
                            .border_1()
                            .border_color(c.border)
                            .bg(color)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.menu = None;
                                if let Err(err) = this.backend.submit(AppCommand::SetWorkspaceColor {
                                    workspace_id: id_hex.clone(),
                                    color: Some(hex.to_owned()),
                                }) {
                                    this.error_banner = Some(format!("设置颜色失败：{err}"));
                                }
                                cx.notify();
                            })),
                    );
                }
                panel = panel
                    .child(grid)
                    .child(self.menu_item(theme, "ws-color-reset".to_owned(), "重置颜色", false, cx, {
                        let id = id.clone();
                        move |this, _cx| {
                            this.menu = None;
                            let _ = this.backend.submit(AppCommand::SetWorkspaceColor {
                                workspace_id: id.clone(),
                                color: None,
                            });
                        }
                    }))
                    .child(self.menu_item(
                        theme,
                        "ws-color-back".to_owned(),
                        "‹ 返回",
                        false,
                        cx,
                        |this, _cx| this.set_menu_page(MenuPage::Root),
                    ));
            }
            MenuPage::Icon => {
                panel = panel.child(menu_hint(theme, "工作区 Lucide 图标"));
                let mut grid = div().flex().flex_wrap().gap(px(2.0)).px(theme.spacing.sm).py(px(4.0));
                for (name, icon) in WORKSPACE_ICONS {
                    let id_name = id.clone();
                    let selected = workspace.icon.as_deref() == Some(name);
                    grid = grid.child(
                        div()
                            .id(SharedString::from(format!("ws-icon-{name}-{id}")))
                            .w(px(28.0))
                            .h(px(28.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme.radii.xs)
                            .cursor_pointer()
                            .when(selected, |el| el.bg(c.accent_soft))
                            .hover(move |s| s.bg(c.hover))
                            .child(icons::icon(icon).text_color(if selected {
                                c.accent
                            } else {
                                c.text_secondary
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.menu = None;
                                if let Err(err) = this.backend.submit(AppCommand::SetWorkspaceIcon {
                                    workspace_id: id_name.clone(),
                                    icon: Some(name.to_owned()),
                                }) {
                                    this.error_banner = Some(format!("设置图标失败：{err}"));
                                }
                                cx.notify();
                            })),
                    );
                }
                panel = panel
                    .child(grid)
                    .child(self.menu_item(theme, "ws-icon-reset".to_owned(), "重置图标", false, cx, {
                        let id = id.clone();
                        move |this, _cx| {
                            this.menu = None;
                            let _ = this.backend.submit(AppCommand::SetWorkspaceIcon {
                                workspace_id: id.clone(),
                                icon: None,
                            });
                        }
                    }))
                    .child(self.menu_item(
                        theme,
                        "ws-icon-back".to_owned(),
                        "‹ 返回",
                        false,
                        cx,
                        |this, _cx| this.set_menu_page(MenuPage::Root),
                    ));
            }
            _ => {
                panel = panel.child(self.menu_item(
                    theme,
                    "ws-menu-back".to_owned(),
                    "‹ 返回",
                    false,
                    cx,
                    |this, _cx| this.set_menu_page(MenuPage::Root),
                ));
            }
        }
        panel
    }

    fn render_conversation_menu(
        &self,
        theme: &Theme,
        conversation_id: &str,
        page: MenuPage,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = theme.colors;
        let Some(conversation) =
            self.all_conversations.iter().find(|meta| meta.id == conversation_id).cloned()
        else {
            return div()
                .p(theme.spacing.sm)
                .text_size(theme.typography.xs)
                .text_color(c.text_muted)
                .child("会话已不存在");
        };
        let workspace = conversation
            .workspace_id
            .as_deref()
            .and_then(|id| self.workspaces.iter().find(|ws| ws.id == id))
            .cloned();
        let id = conversation.id.clone();
        let mut panel = div().flex().flex_col().gap(px(1.0));
        match page {
            MenuPage::Root => {
                panel = panel
                    .child(self.menu_item(
                        theme,
                        "conv-menu-pin".to_owned(),
                        if conversation.pinned { "取消置顶" } else { "置顶" },
                        false,
                        cx,
                        {
                            let id = id.clone();
                            let pinned = conversation.pinned;
                            move |this, _cx| {
                                this.menu = None;
                                let _ = this.backend.submit(AppCommand::SetConversationPinned {
                                    conversation_id: id.clone(),
                                    pinned: !pinned,
                                });
                            }
                        },
                    ))
                    .child(self.menu_item(theme, "conv-menu-rename".to_owned(), "重命名…", false, cx, {
                        let id = id.clone();
                        move |this, cx| {
                            this.menu = None;
                            this.open_rename_modal(id.clone(), cx);
                        }
                    }))
                    .child(self.menu_item(
                        theme,
                        "conv-menu-unread".to_owned(),
                        if conversation.unread { "标为已读" } else { "标为未读" },
                        false,
                        cx,
                        {
                            let id = id.clone();
                            let unread = conversation.unread;
                            move |this, _cx| {
                                this.menu = None;
                                let _ = this.backend.submit(AppCommand::SetConversationUnread {
                                    conversation_id: id.clone(),
                                    unread: !unread,
                                });
                            }
                        },
                    ))
                    .child(self.menu_item(theme, "conv-menu-fork".to_owned(), "分叉会话", false, cx, {
                        let id = id.clone();
                        move |this, _cx| {
                            this.menu = None;
                            let _ = this
                                .backend
                                .submit(AppCommand::ForkConversation { conversation_id: id.clone() });
                        }
                    }))
                    .child(self.menu_item(
                        theme,
                        "conv-menu-copy-id".to_owned(),
                        "复制 Session ID",
                        false,
                        cx,
                        {
                            let id = id.clone();
                            move |this, cx| {
                                this.menu = None;
                                this.copy_to_clipboard(id.clone(), "已复制 Session ID", cx);
                            }
                        },
                    ))
                    .child(self.menu_item(
                        theme,
                        "conv-menu-open-with".to_owned(),
                        "在应用中打开 ▸",
                        false,
                        cx,
                        |this, _cx| {
                            this.open_with_apps = Some(just_desktop::discover_open_with_apps());
                            this.set_menu_page(MenuPage::OpenWith);
                        },
                    ))
                    .child(self.menu_item(
                        theme,
                        "conv-menu-move".to_owned(),
                        "移动到工作区 ▸",
                        false,
                        cx,
                        |this, _cx| this.set_menu_page(MenuPage::MoveTo),
                    ))
                    .child(components::divider(theme))
                    .child(self.menu_item(
                        theme,
                        "conv-menu-archive".to_owned(),
                        if conversation.archived { "取消归档" } else { "归档" },
                        false,
                        cx,
                        {
                            let id = id.clone();
                            let archived = conversation.archived;
                            move |this, _cx| {
                                this.menu = None;
                                let _ = this.backend.submit(AppCommand::SetConversationArchived {
                                    conversation_id: id.clone(),
                                    archived: !archived,
                                });
                            }
                        },
                    ))
                    .child(self.menu_item(theme, "conv-menu-delete".to_owned(), "删除…", true, cx, {
                        let id = id.clone();
                        move |this, cx| {
                            this.menu = None;
                            this.open_delete_modal(id.clone(), cx);
                        }
                    }));
            }
            MenuPage::OpenWith => {
                let directory = workspace.as_ref().map(|ws| ws.path.clone());
                let dir_ok = directory.as_deref().is_some_and(|path| Path::new(path).is_dir());
                panel = panel.child(menu_hint(theme, "在应用中打开工作区目录"));
                if directory.is_none() {
                    panel = panel.child(menu_hint(theme, "该会话没有所属工作区"));
                } else if !dir_ok {
                    panel = panel.child(menu_hint(theme, "工作区目录不存在，无法打开"));
                } else {
                    let apps =
                        self.open_with_apps.clone().unwrap_or_else(just_desktop::discover_open_with_apps);
                    if apps.is_empty() {
                        panel = panel.child(menu_hint(theme, "未发现可用应用"));
                    }
                    for app in apps {
                        let app_clone = app.clone();
                        let dir = directory.clone().unwrap_or_default();
                        panel = panel.child(self.menu_item(
                            theme,
                            format!("conv-open-with-{}", app.id),
                            &app.name,
                            false,
                            cx,
                            move |this, _cx| {
                                this.menu = None;
                                match just_desktop::open_in_app(&app_clone, Path::new(&dir)) {
                                    Ok(()) => {
                                        this.toast =
                                            Some(format!("已在 {} 中打开工作区目录", app_clone.name));
                                        this.toast_reveal_path = None;
                                        this.error_banner = None;
                                    }
                                    Err(err) => this.error_banner = Some(format!("打开应用失败：{err}")),
                                }
                            },
                        ));
                    }
                }
                panel = panel.child(self.menu_item(
                    theme,
                    "conv-open-back".to_owned(),
                    "‹ 返回",
                    false,
                    cx,
                    |this, _cx| this.set_menu_page(MenuPage::Root),
                ));
            }
            MenuPage::MoveTo => {
                panel = panel.child(menu_hint(theme, "移动到工作区"));
                let targets: Vec<Workspace> = self
                    .workspaces
                    .iter()
                    .filter(|ws| Some(&ws.id) != conversation.workspace_id.as_ref())
                    .cloned()
                    .collect();
                if targets.is_empty() {
                    panel = panel.child(menu_hint(theme, "没有其他工作区"));
                }
                for ws in targets {
                    let id_conv = id.clone();
                    let ws_id = ws.id.clone();
                    let ws_name = ws.display_name.clone();
                    panel = panel.child(self.menu_item(
                        theme,
                        format!("conv-move-{}", ws.id),
                        &ws_name,
                        false,
                        cx,
                        move |this, _cx| {
                            this.menu = None;
                            if let Err(err) = this.backend.submit(AppCommand::MoveConversation {
                                conversation_id: id_conv.clone(),
                                target_workspace_id: ws_id.clone(),
                            }) {
                                this.error_banner = Some(format!("移动会话失败：{err}"));
                            }
                        },
                    ));
                }
                panel = panel.child(self.menu_item(
                    theme,
                    "conv-move-back".to_owned(),
                    "‹ 返回",
                    false,
                    cx,
                    |this, _cx| this.set_menu_page(MenuPage::Root),
                ));
            }
            _ => {
                panel = panel.child(self.menu_item(
                    theme,
                    "conv-menu-back".to_owned(),
                    "‹ 返回",
                    false,
                    cx,
                    |this, _cx| this.set_menu_page(MenuPage::Root),
                ));
            }
        }
        panel
    }

    fn render_session_panel_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
            return div()
                .p(theme.spacing.sm)
                .text_size(theme.typography.xs)
                .text_color(c.text_muted)
                .child("请先选择一个会话");
        };
        if self.menu.as_ref().is_some_and(|menu| menu.page == MenuPage::OpenWith) {
            return self.render_conversation_menu(theme, &conversation_id, MenuPage::OpenWith, cx);
        }
        let id_md = conversation_id.clone();
        let id_log = conversation_id.clone();
        let id_copy = conversation_id.clone();
        let id_restart = conversation_id.clone();
        let mut panel = div().flex().flex_col().gap(px(1.0));
        panel = panel
            .child(self.menu_item(
                theme,
                "panel-more-copy-md".to_owned(),
                "复制会话为 Markdown",
                false,
                cx,
                move |this, _cx| {
                    this.menu = None;
                    if let Err(err) =
                        this.backend.submit(AppCommand::ExportMarkdown { conversation_id: id_md.clone() })
                    {
                        this.error_banner = Some(format!("导出 Markdown 失败：{err}"));
                    }
                },
            ))
            .child(self.menu_item(
                theme,
                "panel-more-download-log".to_owned(),
                "下载 Session 日志（JSONL）",
                false,
                cx,
                move |this, _cx| {
                    this.menu = None;
                    if let Err(err) =
                        this.backend.submit(AppCommand::ExportSessionLog { conversation_id: id_log.clone() })
                    {
                        this.error_banner = Some(format!("下载 Session 日志失败：{err}"));
                    }
                },
            ))
            .child(self.menu_item(
                theme,
                "panel-more-copy-id".to_owned(),
                "复制 Session ID",
                false,
                cx,
                move |this, cx| {
                    this.menu = None;
                    this.copy_to_clipboard(id_copy.clone(), "已复制 Session ID", cx);
                },
            ))
            .child(self.menu_item(
                theme,
                "panel-more-open-with".to_owned(),
                "在应用中打开 ▸",
                false,
                cx,
                |this, _cx| {
                    this.open_with_apps = Some(just_desktop::discover_open_with_apps());
                    this.set_menu_page(MenuPage::OpenWith);
                },
            ))
            .child(components::divider(theme))
            .child(self.menu_item(
                theme,
                "panel-more-restart".to_owned(),
                "重启会话进程…",
                true,
                cx,
                move |this, cx| this.open_restart_modal(id_restart.clone(), cx),
            ));
        panel
    }

    fn render_review_files(&self, theme: &Theme) -> Div {
        let c = theme.colors;
        if self.ui.selected_conversation_id.is_none() {
            return review_placeholder(
                theme,
                "选择一个对话查看文件",
                "文件变更来自当前会话时间线的工具编辑记录。",
            );
        }
        let Some(workbench) = &self.workbench else {
            return review_placeholder(theme, "正在加载文件变更…", "后台正在读取当前会话的时间线。");
        };
        fn collect(entries: &[just_workbench::TimelineEntry], files: &mut Vec<String>) {
            for entry in entries {
                if let Some(path) = entry.file_path.as_ref() {
                    if !files.contains(path) {
                        files.push(path.clone());
                    }
                }
                for path in &entry.details.files {
                    if !files.contains(path) {
                        files.push(path.clone());
                    }
                }
                collect(&entry.children, files);
            }
        }
        let mut files: Vec<String> = Vec::new();
        collect(&workbench.timeline, &mut files);
        if files.is_empty() {
            return review_placeholder(theme, "暂无文件变更", "当前会话时间线里还没有记录到文件路径。");
        }
        let mut inner = div()
            .id("review-files-body")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .px(theme.spacing.md)
            .py(theme.spacing.sm);
        for path in files {
            inner = inner.child(div().text_size(theme.typography.xs).text_color(c.text_primary).child(path));
        }
        div().flex_1().min_h(px(0.0)).child(inner)
    }

    #[allow(clippy::too_many_arguments)]
    fn session_section_header(
        &self,
        theme: &Theme,
        id: &'static str,
        title: &'static str,
        count: Option<usize>,
        collapsed: bool,
        toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let hovered = self.session_panel_hover_section == Some(id);
        let arrow_visible = collapsed || hovered;
        let arrow = if collapsed { Icon::ChevronRight } else { Icon::ChevronDown };
        let mut header = div()
            .id(id)
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .h(px(28.0))
            .px(theme.spacing.md)
            .rounded(theme.radii.md)
            .cursor_pointer()
            .hover(move |style| style.bg(c.hover))
            .aria_label(format!("{title}，{}", if collapsed { "已折叠" } else { "已展开" }))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let next = if *hovered {
                    Some(id)
                } else if this.session_panel_hover_section == Some(id) {
                    None
                } else {
                    this.session_panel_hover_section
                };
                if this.session_panel_hover_section != next {
                    this.session_panel_hover_section = next;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx)))
            .child(
                div()
                    .flex_none()
                    .size(px(14.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(if arrow_visible { 1.0 } else { 0.0 })
                    .child(icons::icon_sized(arrow, px(12.0)).text_color(c.text_muted)),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(theme.typography.xs)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.text_secondary)
                    .child(title),
            );
        if let Some(count) = count {
            header = header.child(
                div()
                    .flex_none()
                    .h(px(16.0))
                    .px(px(5.0))
                    .rounded(theme.radii.pill)
                    .bg(c.surface_muted)
                    .flex()
                    .items_center()
                    .text_size(theme.typography.micro)
                    .text_color(c.text_muted)
                    .child(count.to_string()),
            );
        }
        header
    }

    /// 右栏「会话」面板：环境（工作区/主目录）+ 子智能体列表（真实状态，无上下文分栏）。
    fn render_session_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let mut panel = div()
            .id("session-panel-body")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .py(theme.spacing.xs);
        let environment_collapsed = !self.session_panel_state.environment_expanded;
        panel = panel.child(self.session_section_header(
            theme,
            "session-section-environment",
            "环境",
            None,
            environment_collapsed,
            |this, _cx| this.session_panel_state.toggle_environment(),
            cx,
        ));
        if self.session_panel_state.environment_expanded {
            let workspace = self
                .ui
                .selected_workspace_id
                .as_deref()
                .and_then(|id| self.workspaces.iter().find(|workspace| workspace.id == id))
                .cloned();
            let mut workspace_row = div()
                .id("session-env-workspace")
                .flex()
                .items_center()
                .gap(theme.spacing.sm)
                .min_h(px(32.0))
                .px(theme.spacing.md)
                .py(theme.spacing.xs)
                .rounded(theme.radii.md)
                .child(icons::icon_sized(Icon::Box, px(14.0)).flex_none().text_color(c.text_muted))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(theme.typography.sm)
                        .text_color(c.text_primary)
                        .child(
                            workspace
                                .as_ref()
                                .map(|workspace| workspace.display_name.clone())
                                .unwrap_or_else(|| "临时工作区".to_owned()),
                        ),
                );
            if let Some(workspace) = workspace.as_ref() {
                let tooltip_text = format!("{} · {}", workspace.display_name, workspace.path);
                let workspace_id = workspace.id.clone();
                workspace_row = workspace_row.tooltip(session_tooltip(theme, tooltip_text)).child(
                    components::icon_button(theme, "session-env-workspace-edit", Icon::Settings)
                        .aria_label("编辑工作区")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_workspace_directory_modal(workspace_id.clone(), cx);
                        })),
                );
            }
            panel = panel.child(workspace_row);
            let conversation_workspace_id = self
                .ui
                .selected_conversation_id
                .as_deref()
                .and_then(|id| self.all_conversations.iter().find(|meta| meta.id == id))
                .and_then(|meta| meta.workspace_id.clone())
                .or_else(|| self.ui.selected_workspace_id.clone());
            let directory_workspace = conversation_workspace_id
                .as_deref()
                .and_then(|id| self.workspaces.iter().find(|workspace| workspace.id == id))
                .or(workspace.as_ref());
            if let Some(directory_workspace) = directory_workspace {
                let path = directory_workspace.path.clone();
                let home = std::env::var("USERPROFILE").ok().or_else(|| std::env::var("HOME").ok());
                let (name, parent_display, full) = split_home_display(&path, home.as_deref());
                let copy_path = full.clone();
                panel = panel.child(
                    div()
                        .id("session-env-directory")
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .min_h(px(32.0))
                        .px(theme.spacing.md)
                        .py(theme.spacing.xs)
                        .rounded(theme.radii.md)
                        .cursor_pointer()
                        .hover(move |style| style.bg(c.hover))
                        .aria_label(format!("复制工作区路径：{full}"))
                        .tooltip(session_tooltip(theme, full.clone()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.copy_to_clipboard(copy_path.clone(), "已复制路径", cx);
                        }))
                        .child(icons::icon_sized(Icon::Folder, px(14.0)).flex_none().text_color(c.text_muted))
                        .child(
                            div()
                                .flex_none()
                                .max_w(px(140.0))
                                .truncate()
                                .text_size(theme.typography.sm)
                                .text_color(c.text_primary)
                                .child(name),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_muted)
                                .child(parent_display),
                        )
                        .child(icons::icon_sized(Icon::Copy, px(12.0)).flex_none().text_color(c.text_muted)),
                );
            }
        }
        let items = self.session_subagent_items();
        if !items.is_empty() {
            let mut section =
                div().flex().flex_col().border_t_1().border_color(c.border).pt(theme.spacing.xs);
            let subagents_collapsed = !self.session_panel_state.subagents_expanded;
            section = section.child(self.session_section_header(
                theme,
                "session-section-subagents",
                "子智能体",
                Some(items.len()),
                subagents_collapsed,
                |this, _cx| this.session_panel_state.toggle_subagents(),
                cx,
            ));
            if self.session_panel_state.subagents_expanded {
                let list = arrange_subagents(&items, self.session_panel_state.subagents_show_all);
                let now_ms = current_epoch_ms();
                let mut rows = div().flex().flex_col().pb(theme.spacing.xs);
                for item in list.visible {
                    let label = {
                        let raw = item.label().trim();
                        if raw.is_empty() { item.name_or_id().to_owned() } else { raw.to_owned() }
                    };
                    let selected = self.ui.selected_conversation_id.as_deref() == Some(item.id.as_str());
                    let icon_element: AnyElement = match item.status {
                        SessionSubagentStatus::Running => {
                            let icon = icons::icon_sized(Icon::LoaderCircle, px(14.0)).text_color(c.info);
                            let wrapper = div()
                                .flex_none()
                                .size(px(14.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon);
                            if self.reduce_motion {
                                wrapper.into_any_element()
                            } else {
                                wrapper
                                    .with_animation(
                                        SharedString::from(format!("subagent-running-{}", item.id)),
                                        Animation::new(Duration::from_millis(1100)).repeat(),
                                        |element, progress| {
                                            let wave = 0.5 - 0.5 * (progress * std::f32::consts::TAU).cos();
                                            element.opacity(0.35 + 0.65 * wave)
                                        },
                                    )
                                    .into_any_element()
                            }
                        }
                        SessionSubagentStatus::Done => div()
                            .flex_none()
                            .size(px(14.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icons::icon_sized(Icon::CircleCheck, px(14.0)).text_color(c.success))
                            .into_any_element(),
                        SessionSubagentStatus::Inactive => div()
                            .flex_none()
                            .size(px(14.0))
                            .rounded(theme.radii.pill)
                            .border_1()
                            .border_color(c.text_muted)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icons::icon_sized(Icon::Minus, px(8.0)).text_color(c.text_muted))
                            .into_any_element(),
                    };
                    let trailing = match item.status {
                        SessionSubagentStatus::Running => {
                            Some(elapsed_zh(item.active_started_at.unwrap_or(item.updated_at), now_ms))
                        }
                        SessionSubagentStatus::Done => {
                            Some(relative_time_zh(now_ms, item.ended_at.unwrap_or(item.updated_at)))
                        }
                        SessionSubagentStatus::Inactive => None,
                    };
                    let row_id = item.id.clone();
                    let click_id = item.id.clone();
                    let tooltip_text = if item.name.trim().is_empty() {
                        label.clone()
                    } else {
                        format!("{} · {}", label, item.name)
                    };
                    let mut row = div()
                        .id(SharedString::from(format!("session-subagent-row-{}", item.id)))
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .min_h(px(32.0))
                        .px(theme.spacing.md)
                        .py(theme.spacing.xs)
                        .rounded(theme.radii.md)
                        .cursor_pointer()
                        .hover(move |style| style.bg(c.hover))
                        .when(selected, |row| row.bg(c.selected))
                        .aria_label(format!("{}，{}", label, item.status.label_zh()))
                        .tooltip(session_tooltip(theme, tooltip_text))
                        .child(icon_element)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_size(theme.typography.sm)
                                .text_color(c.text_primary)
                                .child(label),
                        );
                    if let Some(trailing) = trailing {
                        row = row.child(
                            div()
                                .flex_none()
                                .text_size(theme.typography.micro)
                                .text_color(c.text_muted)
                                .child(trailing),
                        );
                    }
                    row = row
                        .child(
                            icons::icon_sized(Icon::ChevronRight, px(12.0))
                                .flex_none()
                                .text_color(c.text_muted),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_conversation(Some(click_id.clone()), cx);
                        }));
                    let _ = row_id;
                    rows = rows.child(row);
                }
                if list.can_toggle {
                    let collapsed = list.collapsed;
                    let hidden_count = list.hidden_count;
                    let toggle_icon = if collapsed { Icon::ChevronDown } else { Icon::ChevronUp };
                    let mut toggle_row = div()
                        .id("session-subagents-toggle")
                        .flex()
                        .items_center()
                        .gap(theme.spacing.xs)
                        .min_h(px(30.0))
                        .px(theme.spacing.md)
                        .py(theme.spacing.xs)
                        .rounded(theme.radii.md)
                        .cursor_pointer()
                        .hover(move |style| style.bg(c.hover))
                        .aria_label(if collapsed {
                            "展开全部子智能体"
                        } else {
                            "收起子智能体列表"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.session_panel_state.toggle_show_all();
                            cx.notify();
                        }))
                        .child(icons::icon_sized(toggle_icon, px(12.0)).flex_none().text_color(c.text_muted))
                        .child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_secondary)
                                .child(if collapsed { "展开全部" } else { "收起" }),
                        );
                    if collapsed && hidden_count > 0 {
                        toggle_row = toggle_row.child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_size(theme.typography.micro)
                                .text_color(c.text_muted)
                                .child(format!("还有 {hidden_count} 个")),
                        );
                    }
                    rows = rows.child(toggle_row);
                }
                section = section.child(rows);
            }
            panel = panel.child(section);
        }
        panel
    }
    fn render_review(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let current_tab = self.ui.review_tab;
        let mut tabs = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(theme.spacing.xs)
            .px(theme.spacing.md)
            .py(theme.spacing.xs);
        for tab in ReviewTab::ALL {
            let selected = tab == current_tab;
            tabs = tabs.child(
                div()
                    .id(tab.id())
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xxs)
                    .rounded(theme.radii.xs)
                    .cursor_pointer()
                    .text_size(theme.typography.xs)
                    .text_color(if selected { c.text_primary } else { c.text_secondary })
                    .when(selected, |s| s.bg(c.accent_soft))
                    .hover(move |s| s.bg(c.hover))
                    .child(tab.label_zh())
                    .on_click(cx.listener(move |this, _, _, cx| this.select_review_tab(tab, cx))),
            );
        }
        let body: AnyElement = match current_tab {
            ReviewTab::Session => self.render_session_panel(theme, cx).into_any_element(),
            ReviewTab::Timeline => self.render_workbench_timeline(theme).into_any_element(),
            ReviewTab::Files => self.render_review_files(theme).into_any_element(),
            _ => {
                let (empty_title, empty_hint) = current_tab.empty_copy();
                review_placeholder(theme, empty_title, empty_hint).into_any_element()
            }
        };
        div()
            .id("app-session-panel")
            .w(px(self.review_width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(c.background)
            .border_l_1()
            .border_color(c.border)
            .child(div().border_b_1().border_color(c.border).child(tabs))
            .child(body)
    }

    fn sidebar_nav_item(
        &self,
        theme: &Theme,
        id: &'static str,
        label: &'static str,
        icon: Icon,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let c = theme.colors;
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .px(theme.spacing.sm)
            .py(px(6.0))
            .rounded(theme.radii.md)
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover))
            .child(icons::icon(icon).text_color(c.text_secondary))
            .child(div().text_size(theme.typography.sm).text_color(c.text_primary).child(label))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                on_click(this, cx);
                cx.notify();
            }))
    }

    fn sidebar_quick_button(
        &self,
        theme: &Theme,
        id: String,
        icon: Icon,
        aria: &'static str,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let c = theme.colors;
        div()
            .id(id)
            .flex_none()
            .w(px(22.0))
            .h(px(22.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radii.xs)
            .cursor_pointer()
            .aria_label(aria)
            .hover(move |s| s.bg(c.hover))
            .child(icons::icon_sized(icon, px(13.0)).text_color(c.text_muted))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                on_click(this, cx);
                cx.notify();
            }))
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(|_, _, _, cx| cx.stop_propagation()))
    }

    /// 只为需要提醒的异常/等待状态返回灯色；正常完成或从未运行不显示状态灯。
    fn special_status_color(&self, theme: &Theme, conversation: &ConversationMeta) -> Option<gpui::Rgba> {
        let c = theme.colors;
        match conversation.status {
            ConversationStatus::WaitingApproval => return Some(rgba(0xD29922FF)),
            ConversationStatus::Error => return Some(c.danger),
            _ => {}
        }
        match conversation.last_turn_outcome {
            Some(TurnOutcome::WaitingForInteraction) => Some(rgba(0xD29922FF)),
            Some(TurnOutcome::Failed) | Some(TurnOutcome::Interrupted) => Some(c.danger),
            _ => None,
        }
    }

    fn render_sidebar(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let mut workspaces = self.workspaces.clone();
        workspaces.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.last_opened_at.unwrap_or(0).cmp(&a.last_opened_at.unwrap_or(0)))
                .then_with(|| a.display_name.cmp(&b.display_name))
        });
        let mut groups: Vec<AnyElement> = Vec::new();
        for workspace in &workspaces {
            let collapsed = self.ui.is_workspace_collapsed(&workspace.id);
            let selected = self.ui.selected_workspace_id.as_deref() == Some(workspace.id.as_str());
            let mut children: Vec<AnyElement> = Vec::new();
            if !collapsed {
                let mut conversations: Vec<&ConversationMeta> = self
                    .all_conversations
                    .iter()
                    .filter(|meta| {
                        meta.workspace_id.as_deref() == Some(workspace.id.as_str()) && !meta.archived
                    })
                    .collect();
                conversations.sort_by(|a, b| {
                    let running = |meta: &ConversationMeta| {
                        matches!(
                            meta.status,
                            ConversationStatus::Running
                                | ConversationStatus::Starting
                                | ConversationStatus::Stopping
                                | ConversationStatus::WaitingApproval
                        )
                    };
                    b.pinned
                        .cmp(&a.pinned)
                        .then_with(|| running(b).cmp(&running(a)))
                        .then_with(|| b.updated_at.cmp(&a.updated_at))
                });
                if conversations.is_empty() {
                    children.push(
                        div()
                            .pl(px(30.0))
                            .py(px(4.0))
                            .text_size(theme.typography.xs)
                            .text_color(c.text_muted)
                            .child("还没有对话，点击 + 新建")
                            .into_any_element(),
                    );
                } else {
                    for conversation in conversations {
                        let row_selected =
                            self.ui.selected_conversation_id.as_deref() == Some(conversation.id.as_str());
                        children.push(
                            self.render_conversation_row(theme, workspace, conversation, row_selected, cx)
                                .into_any_element(),
                        );
                    }
                }
            }
            groups.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .child(self.render_workspace_row(theme, workspace, selected, collapsed, cx))
                    .children(children)
                    .into_any_element(),
            );
        }
        let mut scroll = div()
            .id("sidebar-scroll")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .px(theme.spacing.sm)
            .pt(theme.spacing.xs)
            .pb(theme.spacing.sm)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(theme.spacing.xs)
                    .pt(theme.spacing.xs)
                    .child(sidebar_section_label(theme, "工作区"))
                    .child(
                        components::icon_button(theme, "add-workspace", Icon::Plus)
                            .aria_label("添加工作区")
                            .on_click(cx.listener(|this, _, _, cx| this.open_new_workspace_modal(cx))),
                    ),
            );
        if groups.is_empty() {
            scroll = scroll.child(
                div()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .px(theme.spacing.xs)
                    .py(theme.spacing.xs)
                    .child("还没有工作区；添加一个本地目录开始，或直接「新建任务」使用临时工作区。"),
            );
        } else {
            scroll = scroll.child(div().flex().flex_col().gap(px(2.0)).children(groups));
        }
        let nav = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .px(theme.spacing.sm)
            .py(theme.spacing.xs)
            .border_b_1()
            .border_color(c.border)
            .child(self.sidebar_nav_item(
                theme,
                "nav-new-task",
                "新建任务",
                Icon::SquarePen,
                cx,
                |this, cx| this.open_new_task_modal(cx),
            ))
            .child(self.sidebar_nav_item(
                theme,
                "nav-extensions",
                "技能与插件",
                Icon::Blocks,
                cx,
                |this, cx| this.open_settings_section(SettingsSection::Extensions, cx),
            ));
        let header = div()
            .flex()
            .items_center()
            .h(theme.metrics.top_bar)
            .px(theme.spacing.md)
            .border_b_1()
            .border_color(c.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(brand::tile(theme, px(26.0), px(18.0)))
                    .child(
                        div()
                            .text_size(theme.typography.base)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("Just Agent"),
                    ),
            );
        let signature = self
            .last_applied_preferences
            .as_ref()
            .map(|prefs| prefs.signature.trim().to_owned())
            .unwrap_or_default();
        let signature_empty = signature.is_empty();
        let signature_label = if signature_empty { "添加个性签名…".to_owned() } else { signature };
        let signature_row =
            div()
                .id("sidebar-signature")
                .flex()
                .items_center()
                .gap(theme.spacing.xs)
                .px(theme.spacing.sm)
                .py(px(5.0))
                .rounded(theme.radii.sm)
                .cursor_pointer()
                .hover(move |s| s.bg(c.hover))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme.typography.xs)
                        .text_color(if signature_empty { c.text_muted } else { c.text_secondary })
                        .child(signature_label),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_settings_section(SettingsSection::Personalization, cx)
                }));
        let footer = div()
            .id("sidebar-tools")
            .flex_none()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(c.border)
            .px(theme.spacing.sm)
            .py(theme.spacing.sm)
            .child(signature_row);
        div()
            .id("app-sidebar")
            .w(px(self.sidebar_width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(c.sidebar)
            .border_r_1()
            .border_color(c.border)
            .child(header)
            .child(nav)
            .child(scroll)
            .child(footer)
    }

    fn render_workspace_row(
        &self,
        theme: &Theme,
        workspace: &Workspace,
        selected: bool,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let ws_id_click = workspace.id.clone();
        let ws_click_key = format!("ws-{}", workspace.id);
        let ws_id_add = workspace.id.clone();
        let ws_id_pin = workspace.id.clone();
        let ws_id_menu_title = workspace.id.clone();
        let icon = workspace_icon_for(workspace.icon.as_deref());
        let color = workspace.color.as_deref().and_then(parse_hex_color);
        let icon_color = color.unwrap_or(if selected { c.accent } else { c.text_secondary });
        let pinned = workspace.pinned;
        // 只有标题区响应折叠与右键：`+` / 置顶按钮是兄弟节点，不会因冒泡折叠工作区。
        let mut title_zone = div()
            .id(SharedString::from(format!("workspace-title-{}", workspace.id)))
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(theme.spacing.sm)
            .cursor_pointer()
            .child(
                icons::icon(if collapsed { Icon::ChevronRight } else { Icon::ChevronDown })
                    .text_color(c.text_muted),
            )
            .child(icons::icon(icon).text_color(icon_color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme.typography.sm)
                    .text_color(c.text_primary)
                    .child(workspace.display_name.clone()),
            );
        if let Some(color) = color {
            title_zone =
                title_zone.child(div().flex_none().w(px(8.0)).h(px(8.0)).rounded(theme.radii.pill).bg(color));
        }
        title_zone = title_zone
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if this.consume_sidebar_double_click(&ws_click_key) {
                    // 第一次单击刚切换过折叠状态，双击改名时恢复，避免顺带折叠工作区。
                    this.toggle_workspace_collapsed(ws_id_click.clone(), cx);
                    this.open_workspace_rename_modal(ws_id_click.clone(), cx);
                } else {
                    this.toggle_workspace_collapsed(ws_id_click.clone(), cx);
                }
            }))
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.menu = Some(OpenMenu {
                        kind: MenuKind::Workspace { workspace_id: ws_id_menu_title.clone() },
                        page: MenuPage::Root,
                        x: f32::from(event.position.x),
                        y: f32::from(event.position.y),
                    });
                    this.open_with_apps = None;
                    cx.notify();
                }),
            );
        div()
            .id(SharedString::from(format!("workspace-row-{}", workspace.id)))
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .px(theme.spacing.sm)
            .py(px(6.0))
            .rounded(theme.radii.md)
            .when(selected, |s| s.bg(c.selected))
            .child(title_zone)
            .child(self.sidebar_quick_button(
                theme,
                format!("workspace-add-{}", workspace.id),
                Icon::Plus,
                "新建该工作区对话",
                cx,
                move |this, _cx| match this.backend.submit(AppCommand::CreateConversation {
                    workspace_id: ws_id_add.clone(),
                    preset_id: None,
                }) {
                    Ok(()) => this.error_banner = None,
                    Err(err) => this.error_banner = Some(format!("新建对话失败：{err}")),
                },
            ))
            .child(self.sidebar_quick_button(
                theme,
                format!("workspace-pin-{}", workspace.id),
                if pinned { Icon::Pin } else { Icon::PinOff },
                if pinned { "取消置顶工作区" } else { "置顶工作区" },
                cx,
                move |this, _cx| {
                    if let Err(err) = this.backend.submit(AppCommand::SetWorkspacePinned {
                        workspace_id: ws_id_pin.clone(),
                        pinned: !pinned,
                    }) {
                        this.error_banner = Some(format!("置顶工作区失败：{err}"));
                    }
                },
            ))
    }

    fn render_conversation_row(
        &self,
        theme: &Theme,
        workspace: &Workspace,
        conversation: &ConversationMeta,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let title = if conversation.title.trim().is_empty() {
            "新对话".to_owned()
        } else {
            conversation.title.clone()
        };
        let running = matches!(
            conversation.status,
            ConversationStatus::Running | ConversationStatus::Starting | ConversationStatus::Stopping
        );
        let special_color = self.special_status_color(theme, conversation);
        let unread = conversation.unread;
        let pinned = conversation.pinned;
        let conv_id_click = conversation.id.clone();
        let conv_click_key = format!("conv-{}", conversation.id);
        let conv_id_menu = conversation.id.clone();
        let ws_id_click = workspace.id.clone();
        let dot_slot = || div().flex_none().w(px(10.0)).h(px(10.0)).flex().items_center().justify_center();
        let dot = if running {
            let green = rgba(0x3FB950FF);
            let animation_id = SharedString::from(format!("running-indicator-{}", conversation.id));
            dot_slot().child(div().size(px(8.0)).rounded(theme.radii.pill).bg(green).with_animation(
                animation_id,
                Animation::new(Duration::from_millis(1100)).repeat(),
                |element, progress| {
                    let wave = 0.5 - 0.5 * (progress * std::f32::consts::TAU).cos();
                    element.opacity(0.25 + 0.75 * wave)
                },
            ))
        } else if let Some(color) = special_color {
            dot_slot().child(div().size(px(8.0)).rounded(theme.radii.pill).bg(color))
        } else {
            dot_slot()
        };
        let mut row = div()
            .id(SharedString::from(format!("conversation-row-{}", conversation.id)))
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .pl(px(24.0))
            .pr(px(4.0))
            .py(px(5.0))
            .rounded(theme.radii.sm)
            .cursor_pointer()
            .when(selected, |s| s.bg(c.selected))
            .hover(move |s| s.bg(c.hover))
            .child(dot)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme.typography.sm)
                    .font_weight(if unread { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                    .text_color(if unread || selected { c.text_primary } else { c.text_secondary })
                    .child(title),
            );
        if unread {
            row = row.child(div().flex_none().w(px(6.0)).h(px(6.0)).rounded(theme.radii.pill).bg(c.accent));
        }
        let pin_id = conversation.id.clone();
        let archive_id = conversation.id.clone();
        row.child(self.sidebar_quick_button(
            theme,
            format!("conv-quick-pin-{}", conversation.id),
            if pinned { Icon::Pin } else { Icon::PinOff },
            if pinned { "取消置顶" } else { "置顶" },
            cx,
            move |this, _cx| {
                let _ = this.backend.submit(AppCommand::SetConversationPinned {
                    conversation_id: pin_id.clone(),
                    pinned: !pinned,
                });
            },
        ))
        .child(self.sidebar_quick_button(
            theme,
            format!("conv-quick-archive-{}", conversation.id),
            Icon::Archive,
            "归档",
            cx,
            move |this, _cx| {
                let _ = this.backend.submit(AppCommand::SetConversationArchived {
                    conversation_id: archive_id.clone(),
                    archived: true,
                });
            },
        ))
        .on_click(cx.listener(move |this, _, _, cx| {
            if this.consume_sidebar_double_click(&conv_click_key) {
                this.open_rename_modal(conv_id_click.clone(), cx);
                return;
            }
            if this.ui.selected_workspace_id.as_deref() != Some(ws_id_click.as_str()) {
                this.ui.selected_workspace_id = Some(ws_id_click.clone());
                let _ = this
                    .backend
                    .submit(AppCommand::SelectWorkspace { workspace_id: Some(ws_id_click.clone()) });
            }
            this.select_conversation(Some(conv_id_click.clone()), cx);
        }))
        .on_mouse_down(
            gpui::MouseButton::Right,
            cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                this.menu = Some(OpenMenu {
                    kind: MenuKind::Conversation { conversation_id: conv_id_menu.clone() },
                    page: MenuPage::Root,
                    x: f32::from(event.position.x),
                    y: f32::from(event.position.y),
                });
                this.open_with_apps = None;
                cx.notify();
            }),
        )
    }

    fn render_top_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let workspace = self
            .workspaces
            .iter()
            .find(|workspace| Some(&workspace.id) == self.ui.selected_workspace_id.as_ref());
        let mut bar = div()
            .id("app-topbar")
            .flex_none()
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .h(theme.metrics.top_bar)
            .px(theme.spacing.lg)
            .border_b_1()
            .border_color(c.border)
            .bg(c.background);
        // 顶栏最左侧的面板切换按钮（与右侧展开/收起按钮同步，并持久化）。
        bar = bar.child(
            components::icon_button(theme, "review-toggle-left", Icon::PanelRight)
                .aria_label(if self.ui.review_open { "收起会话面板" } else { "展开会话面板" })
                .on_click(cx.listener(|this, _, _, cx| this.toggle_review_panel(cx))),
        );
        bar = bar.child(
            // One shrinkable workspace block: the name stays whole, the path truncates
            // with an ellipsis instead of pushing the view switch off the right edge.
            div()
                .flex()
                .items_center()
                .gap(theme.spacing.sm)
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .child(icons::icon(Icon::Folder).text_color(c.text_muted))
                .child(
                    div().flex_none().text_size(theme.typography.sm).text_color(c.text_primary).child(
                        workspace
                            .map(|workspace| workspace.display_name.clone())
                            .unwrap_or_else(|| "未选择工作区".to_owned()),
                    ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_muted)
                        .child(
                            workspace
                                .map(|workspace| workspace.path.clone())
                                .unwrap_or_else(|| "从左侧选择或添加工作区".to_owned()),
                        ),
                ),
        );
        let mut view_switch = div()
            .id("center-view-switch")
            .flex()
            .items_center()
            .gap(px(2.0))
            .p(theme.spacing.xxs)
            .rounded(theme.radii.md)
            .bg(c.surface_muted)
            .border_1()
            .border_color(c.border);
        for (view, label, icon, element_id) in [
            (CenterView::Conversation, "对话", Icon::Sparkles, "center-view-conversation"),
            (CenterView::Map, "地图", Icon::Workflow, "center-view-map"),
        ] {
            let selected = self.ui.center_view == view;
            view_switch = view_switch.child(
                div()
                    .id(element_id)
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xxs)
                    .rounded(theme.radii.sm)
                    .cursor_pointer()
                    .text_size(theme.typography.xs)
                    .when(selected, |element| element.bg(c.selected).text_color(c.text_primary))
                    .when(!selected, |element| element.text_color(c.text_secondary))
                    .hover(move |style| style.bg(c.hover))
                    .child(icons::icon(icon).text_color(if selected { c.accent } else { c.text_secondary }))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_center_view(view, cx))),
            );
        }
        let selected_subagent =
            self.ui.selected_conversation_id.as_deref().and_then(|id| self.subagent_entry(id)).cloned();
        let (selected_title, subagent_parent_title) = if let Some(entry) = selected_subagent.as_ref() {
            let parent_title = self.conversation_title(&entry.parent_id);
            let crumb = breadcrumb(parent_title.as_deref(), entry.label());
            (crumb.child, crumb.parent)
        } else {
            (
                self.ui
                    .selected_conversation_id
                    .as_deref()
                    .and_then(|id| self.conversation_title(id))
                    .unwrap_or_else(|| "未选择会话".to_owned()),
                None,
            )
        };
        let system_prompt_label = self
            .ui
            .selected_conversation_id
            .as_deref()
            .and_then(|id| {
                self.settings_service.resolve_prompt_preset_for_conversation(id).ok().map(|resolved| {
                    let preview = just_settings::preview_prompt_preset_value(&resolved.preset);
                    if resolved.is_override && !preview.text.trim().is_empty() {
                        let text = preview.text.split_whitespace().collect::<Vec<_>>().join(" ");
                        let mut snippet: String = text.chars().take(30).collect();
                        if text.chars().count() > 30 {
                            snippet.push('…');
                        }
                        format!("当前系统提示词：{} · {}", resolved.preset.name, snippet)
                    } else {
                        format!("当前系统提示词：{}（Just 内置，无覆写）", resolved.preset.name)
                    }
                })
            })
            .unwrap_or_else(|| "当前系统提示词：Just 默认".to_owned());
        bar = bar
            .child(
                div()
                    .id("topbar-system-prompt")
                    .flex_initial()
                    .max_w(px(320.0))
                    .min_w(px(64.0))
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .h(px(24.0))
                    .px(theme.spacing.sm)
                    .rounded(theme.radii.pill)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .child(icons::icon(Icon::Bot).text_size(theme.typography.xs).text_color(c.accent))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child(system_prompt_label),
                    ),
            )
            .child(if let Some(parent_title) = subagent_parent_title {
                let parent_id =
                    selected_subagent.as_ref().map(|entry| entry.parent_id.clone()).unwrap_or_default();
                let parent_aria = format!("返回父会话：{parent_title}");
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .min_w(px(0.0))
                    .max_w(px(320.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .id("topbar-subagent-parent")
                            .aria_label(parent_aria)
                            .flex_none()
                            .max_w(px(132.0))
                            .truncate()
                            .cursor_pointer()
                            .rounded(theme.radii.xs)
                            .px(px(2.0))
                            .text_size(theme.typography.sm)
                            .text_color(c.text_secondary)
                            .hover(move |style| style.bg(c.hover).text_color(c.text_primary))
                            .child(parent_title)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_conversation(Some(parent_id.clone()), cx);
                            })),
                    )
                    .child(div().flex_none().text_color(c.text_muted).child("/"))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_primary)
                            .child(selected_title),
                    )
            } else {
                div()
                    .flex_initial()
                    .max_w(px(220.0))
                    .min_w(px(48.0))
                    .truncate()
                    .text_size(theme.typography.sm)
                    .text_color(c.text_secondary)
                    .child(selected_title)
            })
            .child(view_switch)
            .when(self.ui.review_open, |bar| {
                bar.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .child(
                            components::icon_button(theme, "session-panel-more", Icon::MoreHorizontal)
                                .aria_label("更多")
                                .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                                    let position = event.position();
                                    this.menu = Some(OpenMenu {
                                        kind: MenuKind::SessionPanelMore,
                                        page: MenuPage::Root,
                                        x: f32::from(position.x) - 216.0,
                                        y: f32::from(position.y) + 8.0,
                                    });
                                    this.open_with_apps = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            components::icon_button(theme, "session-panel-refresh", Icon::RefreshCw)
                                .aria_label("刷新")
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.refresh_selected_conversation(cx)),
                                ),
                        )
                        .child(
                            components::icon_button(theme, "session-panel-collapse", Icon::PanelRight)
                                .aria_label("收起会话面板")
                                .on_click(cx.listener(|this, _, _, cx| this.set_review_open(false, cx))),
                        ),
                )
            })
            .when(!self.ui.review_open, |bar| {
                bar.child(
                    components::icon_button(theme, "review-toggle", Icon::PanelRight)
                        .aria_label("展开会话面板")
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_review_panel(cx))),
                )
            });
        bar
    }

    fn render_center(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let mut center =
            div().id("app-center").flex_1().min_w_0().h_full().flex().flex_col().bg(c.background);
        match self.ui.center_view {
            CenterView::Conversation => {
                if self.selected_conversation_running() {
                    center = center.child(self.render_running_steer_bar(theme, cx));
                }
                if let Some(view) = &self.chat_view {
                    let mut chat_area =
                        div().flex_1().min_h(px(0.0)).min_w(px(0.0)).relative().child(view.clone());
                    if let Some(status) = self.conversation_lock_status() {
                        chat_area = chat_area.child(self.render_chat_lock_overlay(theme, status, cx));
                    }
                    center = center.child(chat_area);
                    return center;
                }
                center = center.child(self.render_conversation_empty(theme, cx));
            }
            CenterView::Map => {
                center = center.child(self.render_workflow_area(theme, cx));
            }
            CenterView::Catalog(_) => {
                center = center.child(self.render_catalog(theme, cx));
            }
        }
        center
    }

    fn render_conversation_empty(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let has_workspaces = !self.workspaces.is_empty();
        let has_conversations = !self.conversations.is_empty();
        let (title, hint) = self.ui.center_empty_copy(has_workspaces, has_conversations);
        let mut empty = div()
            .id("center-empty")
            .relative()
            .overflow_hidden()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(theme.spacing.md)
            .px(theme.spacing.xxl)
            .child(empty_stage_halo(theme))
            .child(brand::tile(theme, px(48.0), px(36.0)))
            .child(
                div()
                    .mt(theme.spacing.xs)
                    .text_size(theme.typography.xl)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text_primary)
                    .text_center()
                    .child(title),
            )
            .child(
                div()
                    .max_w(px(420.0))
                    .text_center()
                    .text_size(theme.typography.sm)
                    .text_color(c.text_secondary)
                    .child(hint),
            );
        if !has_workspaces || self.ui.selected_workspace_id.is_none() {
            empty = empty.child(
                components::button_with_icon(
                    theme,
                    "empty-add-workspace",
                    "添加工作区",
                    Icon::Plus,
                    ButtonVariant::Primary,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_new_workspace_modal(cx))),
            );
        } else {
            empty = empty.child(
                components::button_with_icon(
                    theme,
                    "empty-new-conversation",
                    "新建对话",
                    Icon::Plus,
                    ButtonVariant::Primary,
                )
                .on_click(cx.listener(|this, _, _, cx| this.new_conversation(cx))),
            );
        }
        // Quiet keyboard hints: they give the empty middle some useful weight without
        // inventing sample content or competing with the single primary action.
        empty.child(
            div()
                .mt(theme.spacing.md)
                .flex()
                .items_center()
                .gap(theme.spacing.lg)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.xs)
                        .child(components::shortcut_chip(theme, "Ctrl+B"))
                        .child(
                            div().text_size(theme.typography.micro).text_color(c.text_muted).child("侧栏"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.xs)
                        .child(components::shortcut_chip(theme, "Ctrl+Shift+L"))
                        .child(
                            div().text_size(theme.typography.micro).text_color(c.text_muted).child("外观"),
                        ),
                ),
        )
    }

    fn render_workflow_area(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let Some(workflow) = &self.workflow else {
            let (title, hint, icon) = if self.ui.selected_workspace_id.is_some() {
                ("正在加载工作流地图…", "地图、插件节点与运行投影由后台线程读取。", Icon::Workflow)
            } else {
                ("请选择一个工作区", "选择左侧工作区后即可查看并编辑该工作区的工作流地图。", Icon::Workflow)
            };
            return div()
                .id("workflow-loading")
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(theme.spacing.sm)
                .px(theme.spacing.xxl)
                .child(icons::icon(icon).text_color(c.accent))
                .child(
                    div()
                        .text_size(theme.typography.lg)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .text_center()
                        .text_size(theme.typography.sm)
                        .text_color(c.text_secondary)
                        .child(hint),
                );
        };
        let run_status = workflow.run.as_ref().map(|run| run.run.status);
        let status_copy = match workflow.run.as_ref() {
            Some(run) => {
                format!("{} · 第 {}/{} 轮", run.run.status.label_zh(), run.run.round, run.run.max_rounds)
            }
            None => "尚未运行".to_owned(),
        };
        let mut controls = div().flex().items_center().gap(theme.spacing.xs).flex_wrap();
        if workflow.editable {
            controls = controls.child(
                components::button_with_icon(
                    theme,
                    "workflow-start-run",
                    "启动工作流",
                    Icon::Sparkles,
                    ButtonVariant::Primary,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_start_workflow_modal(cx))),
            );
        }
        match run_status {
            Some(RunStatus::Running | RunStatus::WaitingForUser) => {
                controls = controls
                    .child(
                        components::button(theme, "workflow-pause-run", "暂停", ButtonVariant::Secondary)
                            .on_click(cx.listener(|this, _, _, cx| this.pause_workflow(cx))),
                    )
                    .child(
                        components::button(theme, "workflow-stop-run", "停止", ButtonVariant::Danger)
                            .on_click(cx.listener(|this, _, _, cx| this.stop_workflow(cx))),
                    );
            }
            Some(RunStatus::Paused | RunStatus::Interrupted) => {
                controls = controls
                    .child(
                        components::button(theme, "workflow-continue-run", "继续", ButtonVariant::Primary)
                            .on_click(cx.listener(|this, _, _, cx| this.continue_workflow(cx))),
                    )
                    .child(
                        components::button(theme, "workflow-stop-run", "停止", ButtonVariant::Danger)
                            .on_click(cx.listener(|this, _, _, cx| this.stop_workflow(cx))),
                    );
            }
            Some(RunStatus::Completed | RunStatus::Stopped) | None => {}
        }
        controls = controls.child(
            components::button(theme, "workflow-reload-map", "重载地图", ButtonVariant::Ghost)
                .on_click(cx.listener(|this, _, _, cx| this.reload_workflow_map(cx))),
        );
        let mut toolbar = div()
            .id("workflow-toolbar")
            .flex_none()
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .flex_wrap()
            .px(theme.spacing.lg)
            .py(theme.spacing.sm)
            .border_b_1()
            .border_color(c.border)
            .bg(c.background)
            .child(icons::icon(Icon::Workflow).text_color(c.accent))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(theme.typography.base)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("工作流地图"),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.micro)
                            .text_color(c.text_muted)
                            .child(status_copy.clone()),
                    ),
            )
            .child(components::badge(theme, format!("地图 rev {}", workflow.revision), BadgeTone::Outline))
            .when(workflow.editable, |row| row.child(components::badge(theme, "可编辑", BadgeTone::Neutral)))
            .when(!workflow.editable, |row| {
                row.child(components::badge(theme, "运行中 · 地图只读", BadgeTone::Accent))
            })
            .child(div().flex_1())
            .child(controls);
        if let Some(reason) = workflow.run.as_ref().and_then(|run| run.run.reason.clone()) {
            toolbar = toolbar.child(
                div()
                    .w_full()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_secondary)
                    .child(format!("运行说明：{reason}")),
            );
        }
        let mut main = div().flex_1().min_w_0().min_h(px(0.0)).flex().flex_col().child(toolbar);
        if !workflow.validation_diagnostics.is_empty() {
            let mut diagnostics = div()
                .flex_none()
                .mx(theme.spacing.lg)
                .mt(theme.spacing.sm)
                .px(theme.spacing.md)
                .py(theme.spacing.sm)
                .rounded(theme.radii.md)
                .border_1()
                .border_color(c.border)
                .bg(c.surface_muted)
                .flex()
                .flex_col()
                .gap(theme.spacing.xxs)
                .child(
                    div()
                        .text_size(theme.typography.xs)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text_primary)
                        .child(format!(
                            "地图待完善（{} 项，启动前必须修复）",
                            workflow.validation_diagnostics.len()
                        )),
                );
            for diagnostic in workflow.validation_diagnostics.iter().take(6) {
                diagnostics = diagnostics.child(
                    div()
                        .text_size(theme.typography.micro)
                        .text_color(c.text_secondary)
                        .child(diagnostic.clone()),
                );
            }
            if workflow.validation_diagnostics.len() > 6 {
                diagnostics = diagnostics.child(
                    div()
                        .text_size(theme.typography.micro)
                        .text_color(c.text_muted)
                        .child(format!("另有 {} 条诊断", workflow.validation_diagnostics.len() - 6)),
                );
            }
            main = main.child(diagnostics);
        }
        if !workflow.plugin_diagnostics.is_empty() {
            let mut diagnostics = div()
                .flex_none()
                .mx(theme.spacing.lg)
                .mt(theme.spacing.xs)
                .px(theme.spacing.md)
                .py(theme.spacing.sm)
                .rounded(theme.radii.md)
                .border_1()
                .border_color(c.border)
                .bg(c.surface)
                .flex()
                .flex_col()
                .gap(theme.spacing.xxs)
                .child(
                    div()
                        .text_size(theme.typography.xs)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text_primary)
                        .child(format!("插件加载诊断（{} 项）", workflow.plugin_diagnostics.len())),
                );
            for diagnostic in workflow.plugin_diagnostics.iter().take(4) {
                diagnostics = diagnostics.child(
                    div()
                        .text_size(theme.typography.micro)
                        .text_color(c.text_secondary)
                        .child(diagnostic.clone()),
                );
            }
            main = main.child(diagnostics);
        } else if !workflow.plugin_node_types.is_empty() {
            main = main.child(
                div()
                    .flex_none()
                    .px(theme.spacing.lg)
                    .pt(theme.spacing.xs)
                    .text_size(theme.typography.micro)
                    .text_color(c.text_muted)
                    .child(format!("已加载插件节点：{}", workflow.plugin_node_types.join("、"))),
            );
        }
        if workflow.run.as_ref().is_some_and(|run| !run.waiting_interactions.is_empty()) {
            main = main.child(
                div()
                    .flex_none()
                    .px(theme.spacing.lg)
                    .pt(theme.spacing.sm)
                    .child(self.render_workflow_interactions(theme, cx)),
            );
        }
        if let Some(map) = &self.map_view {
            main = main.child(div().flex_1().min_h(px(0.0)).w_full().child(map.clone()));
        } else {
            main = main.child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(theme.typography.sm)
                    .text_color(c.text_muted)
                    .child("正在准备地图画布…"),
            );
        }
        let mut area = div().id("workflow-area").flex_1().min_h(px(0.0)).min_w_0().flex().child(main);
        if self.drawer_open && self.ui.selected_conversation_id.is_some() {
            area = area.child(self.render_workflow_drawer(theme, cx));
        }
        area
    }

    fn render_workflow_drawer(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
            return div().id("workflow-drawer-fallback");
        };
        let title = self
            .conversations
            .iter()
            .find(|conversation| conversation.id == conversation_id)
            .map(|conversation| {
                if conversation.title.trim().is_empty() {
                    "新对话".to_owned()
                } else {
                    conversation.title.clone()
                }
            })
            .unwrap_or_else(|| "对话".to_owned());
        let workflow_node = self.workflow.as_ref().and_then(|workflow| {
            workflow.document.nodes.iter().find(|node| {
                matches!(&node.kind, NodeKind::Agent { conversation_id: bound } if bound.as_str() == conversation_id)
            })
        });
        let node_name =
            workflow_node.map(|node| node.name.clone()).unwrap_or_else(|| "未绑定节点".to_owned());
        let is_leader = workflow_node.is_some_and(|node| {
            self.workflow.as_ref().and_then(|workflow| workflow.document.leader_node_id.as_ref())
                == Some(&node.id)
        });
        let node_status = self.workflow.as_ref().and_then(|workflow| workflow.run.as_ref()).and_then(|run| {
            workflow_node.and_then(|node| {
                run.nodes.iter().find(|state| state.node_id == node.id).map(|state| state.status)
            })
        });
        let node_run_state =
            self.workflow.as_ref().and_then(|workflow| workflow.run.as_ref()).and_then(|run| {
                workflow_node.and_then(|node| run.nodes.iter().find(|state| state.node_id == node.id))
            });
        let status_label = node_status.map(NodeRunStatus::label_zh).unwrap_or("待命");
        let node_detail = node_run_state
            .and_then(|state| state.detail.clone())
            .filter(|detail| !detail.trim().is_empty())
            .unwrap_or_else(|| match node_status {
                Some(status) => format!("节点当前状态：{}", status.label_zh()),
                None => "尚无该节点的运行记录；发送消息后将显示真实状态与详情。".to_owned(),
            });
        let terminal_progress = match node_status {
            Some(NodeRunStatus::Completed) => Some((100u32, "节点已完成".to_owned())),
            Some(NodeRunStatus::Skipped) => Some((100u32, "节点已跳过".to_owned())),
            Some(NodeRunStatus::Bypassed) => Some((100u32, "节点已旁路".to_owned())),
            Some(NodeRunStatus::Failed) => Some((100u32, "节点已结束（失败）".to_owned())),
            Some(NodeRunStatus::Interrupted) => Some((100u32, "节点已结束（中断）".to_owned())),
            _ => None,
        };
        let goal_progress = self.goal_state.as_ref().and_then(|goal| {
            if goal.phase == GoalPhaseUi::Complete {
                return Some((100u32, "目标进度：已完成".to_owned()));
            }
            goal.used_rounds.saturating_mul(100).checked_div(goal.max_rounds).map(|percent| {
                (
                    percent.min(100),
                    format!(
                        "目标进度：{} / {} 轮（{}）",
                        goal.used_rounds,
                        goal.max_rounds,
                        goal.phase.label_zh()
                    ),
                )
            })
        });
        let task_progress = self
            .workbench
            .as_ref()
            .filter(|workbench| {
                workbench.conversation_id.as_deref() == Some(conversation_id.as_str())
                    && !workbench.tasks.is_empty()
            })
            .map(|workbench| {
                let done = workbench.tasks.iter().filter(|task| task.is_complete()).count();
                let total = workbench.tasks.len();
                ((done.saturating_mul(100) / total) as u32, format!("任务进度：{done} / {total} 已完成"))
            });
        let workflow_progress = self.workflow.as_ref().and_then(|workflow| {
            workflow.run.as_ref().map(|run| {
                let percent = run
                    .run
                    .round
                    .saturating_mul(100)
                    .checked_div(run.run.max_rounds)
                    .map(|value| value.min(100))
                    .unwrap_or_else(|| if run.run.status == RunStatus::Completed { 100 } else { 0 });
                (percent, format!("工作流轮次：{} / {} 轮", run.run.round, run.run.max_rounds))
            })
        });
        let (progress, progress_source) = terminal_progress
            .or(goal_progress)
            .or(task_progress)
            .or(workflow_progress)
            .unwrap_or((0, "尚无运行进度".to_owned()));
        let mut body = div()
            .flex_1()
            .min_h(px(0.0))
            .px(theme.spacing.lg)
            .py(theme.spacing.md)
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .child(div().text_size(theme.typography.micro).text_color(c.text_muted).child("选中对话"))
            .child(
                div()
                    .text_size(theme.typography.sm)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.text_primary)
                    .child(title),
            )
            .child(div().text_size(theme.typography.micro).text_color(c.text_muted).child("绑定节点"))
            .child(div().text_size(theme.typography.sm).text_color(c.text_secondary).child(node_name))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.spacing.xs)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.xs)
                            .when(is_leader, |row| {
                                row.child(components::badge(theme, "首领", BadgeTone::Accent))
                            })
                            .child(components::badge(
                                theme,
                                status_label,
                                if matches!(
                                    node_status,
                                    Some(NodeRunStatus::Failed | NodeRunStatus::Interrupted)
                                ) {
                                    BadgeTone::Danger
                                } else if node_status.is_some() {
                                    BadgeTone::Neutral
                                } else {
                                    BadgeTone::Outline
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme.typography.lg)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child(format!("{progress}%")),
                    ),
            )
            .child(
                div()
                    .id("workflow-drawer-progress")
                    .w_full()
                    .h(px(6.0))
                    .rounded(theme.radii.pill)
                    .bg(c.surface_muted)
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(progress as f32 / 100.0))
                            .rounded(theme.radii.pill)
                            .bg(
                                if matches!(
                                    node_status,
                                    Some(NodeRunStatus::Failed | NodeRunStatus::Interrupted)
                                ) {
                                    c.danger
                                } else {
                                    c.accent
                                },
                            ),
                    ),
            )
            .child(div().text_size(theme.typography.xs).text_color(c.text_secondary).child(progress_source))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.xxs)
                    .w_full()
                    .p(theme.spacing.sm)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.background)
                    .child(div().text_size(theme.typography.micro).text_color(c.text_muted).child("工作状态"))
                    .child(
                        div().text_size(theme.typography.xs).text_color(c.text_primary).child(node_detail),
                    ),
            )
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(
                "进度由节点终态、目标轮次、任务完成比或工作流轮次推导；完整消息与输入请切到对话视图。",
            ));
        body = body.child(div().flex_1());
        div()
            .id("workflow-conversation-drawer")
            .w(px(320.0))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(c.surface)
            .border_l_1()
            .border_color(c.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(theme.metrics.top_bar)
                    .px(theme.spacing.lg)
                    .border_b_1()
                    .border_color(c.border)
                    .child(
                        div()
                            .text_size(theme.typography.base)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("对话抽屉"),
                    )
                    .child(components::icon_button(theme, "workflow-drawer-close", Icon::X).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.drawer_open = false;
                            cx.notify();
                        }),
                    )),
            )
            .child(body)
            .child(
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(c.border)
                    .px(theme.spacing.lg)
                    .py(theme.spacing.md)
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(
                        components::button(
                            theme,
                            "workflow-drawer-open-chat",
                            "在对话视图打开",
                            ButtonVariant::Primary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_selected_conversation_view(cx))),
                    )
                    .child(
                        components::button(
                            theme,
                            "workflow-drawer-close-button",
                            "关闭",
                            ButtonVariant::Secondary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.drawer_open = false;
                            cx.notify();
                        })),
                    ),
            )
    }

    fn render_workflow_interactions(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let Some(workflow) = &self.workflow else {
            return div().id("workflow-interaction-empty-1");
        };
        let Some(run) = &workflow.run else {
            return div().id("workflow-interaction-empty-2");
        };
        if run.waiting_interactions.is_empty() {
            return div().id("workflow-interaction-empty-3");
        }
        let waiting_count = run.waiting_interactions.len();
        let mut panel = div()
            .id("workflow-interaction-panel")
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.surface)
            .p(theme.spacing.md);
        let Some(pending) = workflow.pending_interactions.first() else {
            return panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(icons::icon(Icon::Info).text_color(c.accent))
                    .child(
                        div().text_size(theme.typography.sm).text_color(c.text_primary).child(format!(
                            "工作流正在等待用户交互（{waiting_count} 项），正在同步交互详情…"
                        )),
                    ),
            );
        };
        let mut header = div()
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .child(icons::icon(Icon::Shield).text_color(c.accent))
            .child(
                div()
                    .flex_1()
                    .text_size(theme.typography.sm)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.text_primary)
                    .child(pending.display_title()),
            );
        if waiting_count > 1 {
            header = header.child(components::badge(
                theme,
                format!("另有 {} 个待处理", waiting_count - 1),
                BadgeTone::Outline,
            ));
        }
        panel = panel.child(header);
        if let Some(approval) = &pending.approval {
            panel = panel
                .child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child(format!("工具：{}", approval.tool_name)),
                )
                .child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child(approval.reason_zh.clone()),
                );
            if !approval.target_summary.trim().is_empty() {
                panel = panel.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_muted)
                        .child(approval.target_summary.clone()),
                );
            }
            let mut buttons = div().flex().items_center().gap(theme.spacing.xs).flex_wrap();
            for (answer, label, variant) in [
                (ApprovalAnswer::ApproveOnce, "仅此次允许", ButtonVariant::Primary),
                (ApprovalAnswer::ApproveForSession, "本会话允许", ButtonVariant::Secondary),
                (ApprovalAnswer::ApproveAlways, "始终允许", ButtonVariant::Secondary),
                (ApprovalAnswer::Deny, "拒绝", ButtonVariant::Danger),
            ] {
                buttons = buttons.child(
                    components::button(theme, format!("workflow-approval-{answer:?}"), label, variant)
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.submit_workflow_approval(answer, cx)),
                        ),
                );
            }
            panel = panel.child(buttons);
        } else {
            if !pending.message.trim().is_empty() && pending.message.trim() != pending.title.trim() {
                panel = panel.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child(pending.message.clone()),
                );
            }
            match pending.method.as_str() {
                "select" => {
                    let mut buttons = div().flex().items_center().gap(theme.spacing.xs).flex_wrap();
                    for (index, option) in pending.options.iter().enumerate() {
                        let value = option.clone();
                        buttons = buttons.child(
                            components::button(
                                theme,
                                format!("workflow-option-{}-{index}", pending.interaction_id),
                                option.clone(),
                                ButtonVariant::Secondary,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.submit_workflow_interaction(
                                    InteractionResponse::Value(value.clone()),
                                    cx,
                                )
                            })),
                        );
                    }
                    if pending.options.is_empty() {
                        buttons = buttons.child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_muted)
                                .child("该交互没有提供可选项"),
                        );
                    }
                    panel = panel.child(buttons);
                }
                "confirm" => {
                    panel = panel.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.xs)
                            .child(
                                components::button(
                                    theme,
                                    "workflow-confirm-yes",
                                    "确认",
                                    ButtonVariant::Primary,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.submit_workflow_interaction(InteractionResponse::Confirmed(true), cx)
                                })),
                            )
                            .child(
                                components::button(
                                    theme,
                                    "workflow-confirm-no",
                                    "取消",
                                    ButtonVariant::Secondary,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.submit_workflow_interaction(
                                        InteractionResponse::Confirmed(false),
                                        cx,
                                    )
                                })),
                            ),
                    );
                }
                _ => {
                    if let Some(placeholder) = &pending.placeholder {
                        panel = panel.child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_muted)
                                .child(placeholder.clone()),
                        );
                    }
                    panel = panel.child(self.workflow_answer_input.clone()).child(
                        div().flex().items_center().justify_end().child(
                            components::button(
                                theme,
                                "workflow-answer-submit",
                                "提交回答",
                                ButtonVariant::Primary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_workflow_answer(cx))),
                        ),
                    );
                }
            }
        }
        panel
    }

    fn render_chat_lock_overlay(
        &self,
        theme: &Theme,
        status: RunStatus,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let top = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(theme.spacing.sm)
            .min_h(theme.metrics.top_bar)
            .py(theme.spacing.xs)
            .px(theme.spacing.lg)
            .bg(c.surface)
            .border_b_1()
            .border_color(c.border)
            .child(icons::icon(Icon::Workflow).text_color(c.accent))
            .child(
                div()
                    .text_size(theme.typography.sm)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.text_primary)
                    .child("协作中 · 输入只读"),
            )
            .child(components::badge(theme, status.label_zh(), BadgeTone::Accent))
            .child(div().flex_1())
            .child(
                components::button(theme, "workflow-chat-pause", "暂停", ButtonVariant::Secondary)
                    .on_click(cx.listener(|this, _, _, cx| this.pause_workflow(cx))),
            )
            .child(
                components::button(theme, "workflow-chat-stop", "停止", ButtonVariant::Danger)
                    .on_click(cx.listener(|this, _, _, cx| this.stop_workflow(cx))),
            );
        let waiting = self
            .workflow
            .as_ref()
            .and_then(|workflow| workflow.run.as_ref())
            .is_some_and(|run| !run.waiting_interactions.is_empty());
        let bottom = if waiting {
            div()
                .px(theme.spacing.lg)
                .pb(theme.spacing.lg)
                .child(self.render_workflow_interactions(theme, cx))
        } else {
            div().px(theme.spacing.lg).pb(theme.spacing.lg).child(
                div()
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .px(theme.spacing.md)
                    .py(theme.spacing.sm)
                    .text_size(theme.typography.xs)
                    .text_color(c.text_secondary)
                    .child("该对话正在参与工作流运行，输入已只读；暂停或停止后可继续聊天。"),
            )
        };
        div()
            .id("workflow-chat-lock")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .flex_col()
            .justify_between()
            .child(top)
            .child(div().flex_1())
            .child(bottom)
    }

    fn render_workbench_timeline(&self, theme: &Theme) -> Div {
        let Some(conversation_id) = self.ui.selected_conversation_id.as_deref() else {
            return review_placeholder(
                theme,
                "选择一个对话查看时间线",
                "任务时间线来自当前对话的真实任务树、讨论与周期报告。",
            );
        };
        let matches_selection = self.timeline_conversation_id.as_deref() == Some(conversation_id);
        let Some(view) = self.timeline_view.as_ref().filter(|_| matches_selection) else {
            return review_placeholder(theme, "加载中…", "正在读取当前对话的任务树、讨论与周期报告。");
        };
        div().flex_1().min_h(px(0.0)).w_full().flex().flex_col().child(view.clone())
    }

    fn render_settings(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        if let Some(page) = &self.settings_page {
            let page_view = reveal(
                "app-settings-view",
                div().size_full().child(page.clone()),
                RevealSpec::fade(theme, MotionSpeed::Fast, self.reduce_motion),
            );
            return div().id("app-settings").size_full().bg(c.background).child(page_view);
        }
        div()
            .id("app-settings-fallback")
            .size_full()
            .bg(c.background)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(theme.spacing.md)
            .child(icons::icon(Icon::Settings).text_color(c.accent))
            .child(
                div()
                    .text_size(theme.typography.lg)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text_primary)
                    .child("设置页正在准备…"),
            )
            .child(
                components::button(theme, "settings-fallback-close", "返回", ButtonVariant::Secondary)
                    .on_click(cx.listener(|this, _, _, cx| this.close_settings(cx))),
            )
    }

    fn render_hooks_review_modal(
        &self,
        theme: &Theme,
        review: &HooksReviewModal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let mut body = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .child(div().text_size(theme.typography.sm).text_color(c.text_primary).child(format!(
                "检测到 {} 个尚未受信或定义已修改的钩子。未信任前它们不会执行。",
                review.pending_review
            )))
            .child(div().text_size(theme.typography.xs).text_color(c.text_secondary).child(
                "项目钩子仅在受信工作区中加载；信任后按当前文件内容记录哈希，文件被修改会再次要求审查。",
            ));
        if review.issues > 0 {
            body = body.child(
                div()
                    .text_size(theme.typography.xs)
                    .text_color(c.danger)
                    .child(format!("另有 {} 个钩子定义问题需要检查。", review.issues)),
            );
        }
        // 三个选项在 440px 模态内横向放不下：纵向铺满，保证 960×600 与高 DPI 下不裁切。
        let footer = div()
            .flex()
            .flex_col()
            .items_stretch()
            .gap(theme.spacing.sm)
            .w_full()
            .child(
                components::button(theme, "hooks-review-open", "审查钩子", ButtonVariant::Secondary)
                    .w_full()
                    .aria_label("审查钩子")
                    .on_click(cx.listener(|this, _, _, cx| this.review_hooks_from_modal(cx))),
            )
            .child(
                components::button(
                    theme,
                    "hooks-review-trust-all",
                    "信任全部并继续",
                    ButtonVariant::Secondary,
                )
                .w_full()
                .aria_label("信任全部钩子并继续")
                .on_click(cx.listener(|this, _, _, cx| this.trust_all_hooks_from_modal(cx))),
            )
            .child(
                components::button(theme, "hooks-review-continue", "不信任并继续", ButtonVariant::Primary)
                    .w_full()
                    .aria_label("不信任并继续")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.startup_hooks_review = None;
                        cx.notify();
                    })),
            );
        components::modal(theme, "审查钩子", "启动前请检查本地钩子定义", body.child(footer)).occlude()
    }

    fn render_ts_migration_modal(
        &self,
        theme: &Theme,
        migration: &TsMigrationModal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let mut body = div().flex().flex_col().gap(theme.spacing.sm)
            .child(
                div().text_size(theme.typography.sm).text_color(c.text_primary)
                    .child(format!("检测到 {} 个尚未受信的 pi TS 扩展。它们不会被自动加载，也不会被静默丢弃。", migration.pending_review)),
            )
            .child(
                div().text_size(theme.typography.xs).text_color(c.text_secondary)
                    .child("请到 钩子与扩展 → TS 扩展 逐项查看来源、路径与内容哈希；只有受信且启用的扩展才会显式传给 pi。"),
            );
        if !migration.names.is_empty() {
            let mut list = div().flex().flex_col().gap(px(2.0)).w_full();
            for name in &migration.names {
                list = list.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_primary)
                        .font(just_ui::fonts::mono_font())
                        .child(name.clone()),
                );
            }
            if migration.pending_review > migration.names.len() {
                list = list.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_muted)
                        .child(format!("…以及其余 {} 项", migration.pending_review - migration.names.len())),
                );
            }
            body = body.child(list);
        }
        if migration.issues > 0 {
            body = body.child(
                div()
                    .text_size(theme.typography.xs)
                    .text_color(c.danger)
                    .child(format!("另有 {} 个扫描问题需要检查。", migration.issues)),
            );
        }
        let footer = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(theme.spacing.sm)
            .child(
                components::button(theme, "ts-migration-review", "审查扩展", ButtonVariant::Primary)
                    .aria_label("审查 TS 扩展")
                    .on_click(cx.listener(|this, _, _, cx| this.review_extensions_from_modal(cx))),
            )
            .child(
                components::button(theme, "ts-migration-continue", "不信任并继续", ButtonVariant::Secondary)
                    .aria_label("不信任 TS 扩展并继续")
                    .on_click(cx.listener(|this, _, _, cx| this.continue_ts_migration_without_trusting(cx))),
            );
        components::modal(theme, "迁移 TS 扩展", "首次升级需要审查 pi TS 扩展", body.child(footer)).occlude()
    }

    /// 首次迁移向导：列出 pi 技能与 MCP，默认勾选可迁移项，可稍后/跳过/应用。
    fn render_catalog_migration_modal(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let Some(ui) = &self.catalog_migration else {
            return div().id("app-migration-empty");
        };
        let plan = &ui.plan;
        let skill_selected = plan.skills.iter().filter(|skill| ui.selected.contains(&skill.id)).count();
        let mcp_selected = plan.mcp_servers.iter().filter(|mcp| ui.selected.contains(&mcp.id)).count();
        let mut body = div()
            .id("app-migration-body")
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .max_h(px(320.0))
            .overflow_y_scroll()
            .pr(theme.spacing.xs);
        if plan.is_empty() {
            body = body.child(
                div()
                    .text_size(theme.typography.sm)
                    .text_color(c.text_secondary)
                    .child("没有发现可迁移的 pi 技能或连接器配置。"),
            );
        }
        if !plan.skills.is_empty() {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.spacing.sm)
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child(format!("技能 · {}", plan.skills.len())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.xs)
                            .child(
                                controls::action_button(
                                    theme,
                                    "migration-select-all",
                                    "全选",
                                    ButtonVariant::Ghost,
                                    false,
                                    "全选所有技能与连接器",
                                    cx,
                                    |this, _cx| this.set_catalog_migration_all(true),
                                )
                                .h(px(24.0)),
                            )
                            .child(
                                controls::action_button(
                                    theme,
                                    "migration-clear-all",
                                    "清空",
                                    ButtonVariant::Ghost,
                                    false,
                                    "清空所有选择",
                                    cx,
                                    |this, _cx| this.set_catalog_migration_all(false),
                                )
                                .h(px(24.0)),
                            ),
                    ),
            );
            for skill in &plan.skills {
                let id_toggle = skill.id.clone();
                let checked = ui.selected.contains(&skill.id);
                let key = migration_item_key(&skill.id);
                let mut title_row = div().flex().items_center().gap(theme.spacing.xs).min_w(px(0.0)).child(
                    div()
                        .text_size(theme.typography.sm)
                        .text_color(c.text_primary)
                        .truncate()
                        .child(skill.name.clone()),
                );
                if !skill.model_invocable {
                    title_row = title_row.child(components::badge(theme, "仅显式调用", BadgeTone::Outline));
                }
                if skill.workspace_id.is_some() {
                    title_row = title_row.child(components::badge(theme, "项目", BadgeTone::Outline));
                }
                body = body.child(
                    div()
                        .id(format!("app-migration-skill-{key}"))
                        .flex()
                        .items_start()
                        .gap(theme.spacing.sm)
                        .py(px(3.0))
                        .child(just_ui::controls::checkbox(
                            theme,
                            format!("app-migration-check-skill-{key}"),
                            checked,
                            false,
                            false,
                            format!("迁移技能 {}", skill.name),
                            cx,
                            move |this, _cx| {
                                this.toggle_catalog_migration_item(&id_toggle);
                            },
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .flex_1()
                                .min_w(px(0.0))
                                .child(title_row)
                                .child(
                                    div()
                                        .text_size(theme.typography.micro)
                                        .text_color(c.text_muted)
                                        .truncate()
                                        .child(skill.source_label.clone()),
                                ),
                        ),
                );
            }
        }
        if !plan.mcp_servers.is_empty() {
            body = body.child(
                div()
                    .text_size(theme.typography.sm)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text_primary)
                    .child(format!("连接器 · {}", plan.mcp_servers.len())),
            );
            for mcp in &plan.mcp_servers {
                let id_toggle = mcp.id.clone();
                let checked = ui.selected.contains(&mcp.id);
                let key = migration_item_key(&mcp.id);
                let mut title_row = div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_primary)
                            .truncate()
                            .child(mcp.name.clone()),
                    )
                    .child(components::badge(
                        theme,
                        if matches!(mcp.draft.transport, just_catalog::McpTransport::Stdio(_)) {
                            "本地进程"
                        } else {
                            "网络端点"
                        },
                        BadgeTone::Outline,
                    ));
                if !mcp.enabled_in_pi {
                    title_row = title_row.child(components::badge(theme, "pi 中已停用", BadgeTone::Outline));
                }
                if mcp.workspace_id.is_some() {
                    title_row = title_row.child(components::badge(theme, "项目", BadgeTone::Outline));
                }
                body = body.child(
                    div()
                        .id(format!("app-migration-mcp-{key}"))
                        .flex()
                        .items_start()
                        .gap(theme.spacing.sm)
                        .py(px(3.0))
                        .child(just_ui::controls::checkbox(
                            theme,
                            format!("app-migration-check-mcp-{key}"),
                            checked,
                            false,
                            false,
                            format!("导入连接器 {}", mcp.name),
                            cx,
                            move |this, _cx| {
                                this.toggle_catalog_migration_item(&id_toggle);
                            },
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .flex_1()
                                .min_w(px(0.0))
                                .child(title_row)
                                .child(
                                    div()
                                        .text_size(theme.typography.micro)
                                        .text_color(c.text_muted)
                                        .truncate()
                                        .child(mcp.source_label.clone()),
                                ),
                        ),
                );
            }
        }
        if !plan.diagnostics.is_empty() {
            let mut diag = div().flex().flex_col().gap(px(2.0));
            for message in &plan.diagnostics {
                diag = diag.child(
                    div()
                        .text_size(theme.typography.micro)
                        .text_color(c.text_secondary)
                        .child(format!("· {message}")),
                );
            }
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.xs)
                    .p(theme.spacing.sm)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface_muted)
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .child(format!("未迁移的配置 · {}", plan.diagnostics.len())),
                    )
                    .child(diag),
            );
        }
        body = body.child(div().text_size(theme.typography.micro).text_color(c.text_muted).child(format!(
            "已选择 {skill_selected} 个技能、{mcp_selected} 个连接器。迁移后写入标志，不再重复提示。"
        )));
        let mut left = div().flex().flex_col().gap(px(2.0)).min_w(px(0.0)).flex_1();
        if let Some(error) = &ui.error {
            left = left.child(div().text_size(theme.typography.xs).text_color(c.danger).child(error.clone()));
        } else {
            left = left.child(
                div()
                    .text_size(theme.typography.micro)
                    .text_color(c.text_muted)
                    .child("不会删除或修改 pi 原文件；之后可随时在「技能与插件」调整。"),
            );
        }
        let footer = div().flex().items_center().justify_between().gap(theme.spacing.sm).child(left).child(
            div()
                .flex()
                .items_center()
                .gap(theme.spacing.xs)
                .flex_none()
                .child(controls::action_button(
                    theme,
                    "migration-cancel",
                    "稍后",
                    ButtonVariant::Secondary,
                    false,
                    "稍后处理迁移向导",
                    cx,
                    |this, cx| this.cancel_catalog_migration(cx),
                ))
                .child(controls::action_button(
                    theme,
                    "migration-skip",
                    "跳过",
                    ButtonVariant::Secondary,
                    false,
                    "跳过迁移向导，不再提示",
                    cx,
                    |this, cx| this.skip_catalog_migration(cx),
                ))
                .child(controls::action_button(
                    theme,
                    "migration-apply",
                    "迁移所选",
                    ButtonVariant::Primary,
                    ui.selected.is_empty(),
                    "迁移所选技能与连接器",
                    cx,
                    |this, cx| this.apply_catalog_migration(cx),
                )),
        );
        div()
            .id("app-modal-catalog-migration")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(c.overlay)
            .child(
                div()
                    .id("app-migration-panel")
                    .w(px(620.0))
                    .max_w_full()
                    .max_h(px(560.0))
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.md)
                    .p(theme.spacing.xxl)
                    .rounded(theme.radii.xl)
                    .border_1()
                    .border_color(c.border_strong)
                    .bg(c.elevated)
                    .shadow_lg()
                    .child(
                        div()
                            .text_size(theme.typography.lg)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                .child("迁移 pi 的技能与连接器"),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_secondary)
                .child("首次启动向导：把 pi 当前加载的技能与连接器接入 Just。勾选的技能写为 Just 全局显式启用，勾选的连接器导入 Just 目录并全局启用；原文件保持不变。"),
                    )
                    .child(body)
                    .child(footer),
            )
    }

    fn toggle_catalog_migration_item(&mut self, id: &str) {
        if let Some(ui) = &mut self.catalog_migration {
            if !ui.selected.remove(id) {
                ui.selected.insert(id.to_string());
            }
            ui.error = None;
        }
    }

    fn set_catalog_migration_all(&mut self, select: bool) {
        if let Some(ui) = &mut self.catalog_migration {
            ui.selected.clear();
            if select {
                for skill in &ui.plan.skills {
                    ui.selected.insert(skill.id.clone());
                }
                for mcp in &ui.plan.mcp_servers {
                    ui.selected.insert(mcp.id.clone());
                }
            }
            ui.error = None;
        }
    }

    fn apply_catalog_migration(&mut self, cx: &mut Context<Self>) {
        let Some(ui) = self.catalog_migration.as_ref() else {
            return;
        };
        if ui.selected.is_empty() {
            if let Some(ui) = &mut self.catalog_migration {
                ui.error = Some("请至少勾选一个技能或连接器，或点击「跳过」。".to_owned());
            }
            cx.notify();
            return;
        }
        let selected: Vec<String> = ui.selected.iter().cloned().collect();
        let plan = ui.plan.clone();
        match self.catalog.apply_pi_migration(&plan, &selected) {
            Ok(report) => {
                if let Some(orchestrator) = &self.orchestrator {
                    crate::runtime_wiring::invalidate_all_runtime(orchestrator);
                }
                self.catalog_migration = None;
                self.ui.close_modal();
                let message = format!(
                    "已迁移 {} 个技能、导入 {} 个连接器",
                    report.skills_enabled.len(),
                    report.mcp_imported.len()
                );
                self.toast = Some(message.clone());
                self.toast_reveal_path = None;
                if report.errors.is_empty() {
                    self.error_banner = None;
                } else {
                    self.error_banner = Some(format!("部分条目迁移失败：{}", report.errors.join("；")));
                }
                let selected_ws = self.ui.selected_workspace_id.clone();
                for view in self.settings_catalog_views.clone() {
                    let ws = selected_ws.clone();
                    let message = message.clone();
                    view.update(cx, |view, cx| {
                        if view.follows_app_workspace() {
                            view.follow_app_workspace(ws);
                        } else {
                            view.refresh();
                        }
                        view.show_notice(message);
                        cx.notify();
                    });
                }
                if let Some(view) = self.catalog_view.clone() {
                    view.update(cx, |view, cx| {
                        view.refresh();
                        cx.notify();
                    });
                }
                if matches!(self.ui.center_view, CenterView::Catalog(_)) {
                    self.load_catalog_snapshot(selected_ws, cx);
                }
            }
            Err(error) => {
                if let Some(ui) = &mut self.catalog_migration {
                    ui.error = Some(error.message().to_owned());
                }
            }
        }
        cx.notify();
    }

    fn skip_catalog_migration(&mut self, cx: &mut Context<Self>) {
        match self.catalog.skip_pi_migration() {
            Ok(()) => {
                self.catalog_migration = None;
                self.ui.close_modal();
                self.toast = Some("已跳过迁移，之后可在「技能与插件」手动启用".to_owned());
                self.toast_reveal_path = None;
            }
            Err(error) => {
                if let Some(ui) = &mut self.catalog_migration {
                    ui.error = Some(error.message().to_owned());
                }
            }
        }
        cx.notify();
    }

    fn cancel_catalog_migration(&mut self, cx: &mut Context<Self>) {
        self.catalog_migration = None;
        self.ui.close_modal();
        cx.notify();
    }

    fn render_modal(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let kind = self.ui.modal.unwrap_or(AppModalKind::NewWorkspace);
        match kind {
            AppModalKind::CatalogMigration => self.render_catalog_migration_modal(theme, cx),
            AppModalKind::NewWorkspace => {
                let mut footer = div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.md)
                    .child(
                        div().text_size(theme.typography.xs).text_color(c.text_secondary).child("工作区目录"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.sm)
                            .child(div().flex_1().child(self.workspace_path_input.clone()))
                            .child(
                                components::button(
                                    theme,
                                    "workspace-browse",
                                    "浏览…",
                                    ButtonVariant::Secondary,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.browse_workspace_directory(cx))),
                            ),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child("显示名称（可选）"),
                    )
                    .child(self.workspace_name_input.clone())
                    .child(
                        div()
                            .id("workspace-trust-row")
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(theme.spacing.sm)
                            .cursor_pointer()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(theme.spacing.xxs)
                                    .child(
                                        div()
                                            .text_size(theme.typography.sm)
                                            .text_color(c.text_primary)
                                            .child("信任此工作区"),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.typography.micro)
                                            .text_color(c.text_muted)
                                            .child("信任后允许 Just 加载该工作区的项目资源与扩展。"),
                                    ),
                            )
                            .child(components::switch(theme, self.trust_workspace))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.trust_workspace = !this.trust_workspace;
                                cx.notify();
                            })),
                    );
                if let Some(error) = &self.modal_error {
                    footer = footer.child(
                        div().text_size(theme.typography.xs).text_color(c.danger).child(error.clone()),
                    );
                }
                footer = footer.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(theme.spacing.sm)
                        .child(
                            components::button(theme, "workspace-cancel", "取消", ButtonVariant::Secondary)
                                .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                        )
                        .child(
                            components::button(
                                theme,
                                "workspace-create",
                                "添加工作区",
                                ButtonVariant::Primary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.try_create_workspace(cx))),
                        ),
                );
                components::modal(
                    theme,
                    kind.title_zh(),
                    "选择一个本地目录作为工作区，并决定是否信任该目录。",
                    footer,
                )
            }
            AppModalKind::RenameConversation => {
                let is_workspace = self.workspace_rename_target.is_some();
                let mut footer = div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.md)
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child(if is_workspace { "工作区名称" } else { "对话标题" }),
                    )
                    .child(self.rename_input.clone());
                if let Some(error) = &self.modal_error {
                    footer = footer.child(
                        div().text_size(theme.typography.xs).text_color(c.danger).child(error.clone()),
                    );
                }
                footer = footer.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(theme.spacing.sm)
                        .child(
                            components::button(theme, "rename-cancel", "取消", ButtonVariant::Secondary)
                                .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                        )
                        .child(
                            components::button(theme, "rename-save", "保存", ButtonVariant::Primary)
                                .on_click(cx.listener(|this, _, _, cx| this.confirm_rename(cx))),
                        ),
                );
                components::modal(
                    theme,
                    if is_workspace { "重命名工作区" } else { kind.title_zh() },
                    if is_workspace {
                        "输入新的工作区名称（最多 200 字）。"
                    } else {
                        "输入新的对话标题（最多 200 字）。"
                    },
                    footer,
                )
            }
            AppModalKind::DeleteConversation => {
                let title = self
                    .delete_target_id
                    .as_ref()
                    .and_then(|id| self.conversations.iter().find(|conv| &conv.id == id))
                    .map(|conv| {
                        if conv.title.trim().is_empty() { "新对话".to_owned() } else { conv.title.clone() }
                    })
                    .unwrap_or_else(|| "该对话".to_owned());
                let mut footer = div().flex().flex_col().gap(theme.spacing.md).child(
                    div().text_size(theme.typography.sm).text_color(c.text_secondary).child(format!(
                        "确定删除「{title}」吗？这会关闭该对话的内核会话并移除本地会话历史，无法恢复。"
                    )),
                );
                if let Some(error) = &self.modal_error {
                    footer = footer.child(
                        div().text_size(theme.typography.xs).text_color(c.danger).child(error.clone()),
                    );
                }
                footer = footer.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(theme.spacing.sm)
                        .child(
                            components::button(theme, "delete-cancel", "取消", ButtonVariant::Secondary)
                                .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                        )
                        .child(
                            components::button(theme, "delete-confirm", "删除", ButtonVariant::Danger)
                                .on_click(cx.listener(|this, _, _, cx| this.confirm_delete(cx))),
                        ),
                );
                components::modal(theme, kind.title_zh(), "删除后无法恢复。", footer)
            }
            AppModalKind::StartWorkflow => {
                let mut footer = div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.md)
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child("启动说明（首领将收到这条用户消息；留空使用默认说明）"),
                    )
                    .child(self.start_instruction_input.clone())
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child("最大轮次（默认 32；达到上限会在安全点暂停）"),
                    )
                    .child(self.run_max_rounds_input.clone());
                if let Some(workflow) = &self.workflow {
                    if !workflow.validation_diagnostics.is_empty() {
                        footer = footer
                            .child(
                                div()
                                    .text_size(theme.typography.xs)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.danger)
                                    .child("当前地图尚未通过校验，启动会被拒绝："),
                            )
                            .child(
                                div()
                                    .text_size(theme.typography.micro)
                                    .text_color(c.text_secondary)
                                    .child(workflow.validation_diagnostics.join("；")),
                            );
                    }
                }
                if let Some(error) = &self.modal_error {
                    footer = footer.child(
                        div().text_size(theme.typography.xs).text_color(c.danger).child(error.clone()),
                    );
                }
                footer = footer.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(theme.spacing.sm)
                        .child(
                            components::button(
                                theme,
                                "workflow-start-cancel",
                                "取消",
                                ButtonVariant::Secondary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                        )
                        .child(
                            components::button(
                                theme,
                                "workflow-start-confirm",
                                "启动",
                                ButtonVariant::Primary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_start_workflow(cx))),
                        ),
                );
                components::modal(
                    theme,
                    kind.title_zh(),
                    "校验通过后会创建新的 Run；运行期间地图只读，可在安全点暂停或继续。",
                    footer,
                )
            }
            AppModalKind::NewTask => {
                let mut footer = div().flex().flex_col().gap(theme.spacing.md);
                footer = footer
                    .child(div().text_size(theme.typography.xs).text_color(c.text_secondary).child("工作区"));
                let mut choices = div()
                    .id("new-task-workspaces")
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .max_h(px(130.0))
                    .overflow_y_scroll();
                for workspace in &self.workspaces {
                    let selected = self.new_task_workspace_id.as_deref() == Some(workspace.id.as_str());
                    let id = workspace.id.clone();
                    choices = choices.child(
                        div()
                            .id(SharedString::from(format!("new-task-workspace-{}", workspace.id)))
                            .flex()
                            .items_center()
                            .gap(theme.spacing.sm)
                            .px(theme.spacing.sm)
                            .py(px(5.0))
                            .rounded(theme.radii.sm)
                            .cursor_pointer()
                            .when(selected, |el| el.bg(c.selected))
                            .hover(move |s| s.bg(c.hover))
                            .child(
                                icons::icon(workspace_icon_for(workspace.icon.as_deref()))
                                    .text_color(if selected { c.accent } else { c.text_secondary }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(theme.typography.sm)
                                    .text_color(c.text_primary)
                                    .child(workspace.display_name.clone()),
                            )
                            .when(selected, |el| el.child(icons::icon(Icon::Check).text_color(c.accent)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_new_task_workspace(Some(id.clone()), cx)
                            })),
                    );
                }
                let temp_selected = self.new_task_workspace_id.is_none();
                choices = choices.child(
                    div()
                        .id("new-task-workspace-temp")
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .px(theme.spacing.sm)
                        .py(px(5.0))
                        .rounded(theme.radii.sm)
                        .cursor_pointer()
                        .when(temp_selected, |el| el.bg(c.selected))
                        .hover(move |s| s.bg(c.hover))
                        .child(icons::icon(Icon::FolderTree).text_color(if temp_selected {
                            c.accent
                        } else {
                            c.text_secondary
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(theme.typography.sm)
                                .text_color(c.text_primary)
                                .child("临时工作区（不绑定项目，建在应用数据目录）"),
                        )
                        .when(temp_selected, |el| el.child(icons::icon(Icon::Check).text_color(c.accent)))
                        .on_click(cx.listener(|this, _, _, cx| this.select_new_task_workspace(None, cx))),
                );
                footer = footer.child(choices);
                footer = footer.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child("Agent 预设（系统提示词；默认沿用工作区/全局默认）"),
                );
                let mut presets = div().flex().flex_col().gap(px(2.0));
                if self.new_task_presets.is_empty() {
                    presets = presets.child(
                        div().text_size(theme.typography.xs).text_color(c.text_muted).child("正在读取预设…"),
                    );
                } else {
                    for preset in &self.new_task_presets {
                        let selected = self.new_task_preset_id.as_deref() == Some(preset.id.as_str());
                        let is_default =
                            self.new_task_resolved_default.as_deref() == Some(preset.id.as_str());
                        let id = preset.id.clone();
                        let label = preset.name.clone();
                        let mode_label = preset.mode_label_zh.clone();
                        let mut row = div()
                            .id(SharedString::from(format!("new-task-preset-{}", preset.id)))
                            .flex()
                            .items_center()
                            .gap(theme.spacing.sm)
                            .px(theme.spacing.sm)
                            .py(px(5.0))
                            .rounded(theme.radii.sm)
                            .cursor_pointer()
                            .when(selected, |el| el.bg(c.selected))
                            .hover(move |s| s.bg(c.hover))
                            .child(icons::icon(Icon::Bot).text_color(if selected {
                                c.accent
                            } else {
                                c.text_secondary
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(theme.typography.sm)
                                    .text_color(c.text_primary)
                                    .child(label),
                            )
                            .child(
                                div()
                                    .text_size(theme.typography.xs)
                                    .text_color(c.text_muted)
                                    .child(mode_label),
                            );
                        if is_default {
                            row = row.child(components::badge(theme, "默认", BadgeTone::Outline));
                        }
                        if selected {
                            row = row.child(icons::icon(Icon::Check).text_color(c.accent));
                        }
                        presets = presets.child(row.on_click(cx.listener(move |this, _, _, cx| {
                            this.new_task_preset_id = Some(id.clone());
                            cx.notify();
                        })));
                    }
                }
                footer = footer
                    .child(div().id("new-task-presets").max_h(px(170.0)).overflow_y_scroll().child(presets));
                if let Some(error) = &self.modal_error {
                    footer = footer.child(
                        div().text_size(theme.typography.xs).text_color(c.danger).child(error.clone()),
                    );
                }
                footer = footer.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(theme.spacing.sm)
                        .child(
                            components::button(theme, "new-task-cancel", "取消", ButtonVariant::Secondary)
                                .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                        )
                        .child(
                            components::button(theme, "new-task-create", "创建任务", ButtonVariant::Primary)
                                .on_click(cx.listener(|this, _, _, cx| this.confirm_new_task(cx))),
                        ),
                );
                components::modal(
                    theme,
                    kind.title_zh(),
                    "选择工作区与 Agent 预设后创建普通主对话（不是工作台任务）。",
                    footer,
                )
            }
            AppModalKind::WorkspaceDirectory => {
                let target_name = self
                    .workspace_directory_target
                    .as_deref()
                    .and_then(|id| self.workspaces.iter().find(|ws| ws.id == id))
                    .map(|ws| ws.display_name.clone())
                    .unwrap_or_default();
                let mut footer = div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.md)
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child(format!(
                                "工作区「{target_name}」的项目目录（必须是已存在的文件夹；仅更新 Just Agent 的项目目录，不移动或删除任何文件）"
                            )),
                    )
                    .child(self.modal_input.clone());
                if let Some(error) = &self.modal_error {
                    footer = footer.child(
                        div().text_size(theme.typography.xs).text_color(c.danger).child(error.clone()),
                    );
                }
                footer = footer.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(theme.spacing.sm)
                        .child(
                            components::button(theme, "ws-dir-cancel", "取消", ButtonVariant::Secondary)
                                .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                        )
                        .child(
                            components::button(theme, "ws-dir-save", "保存目录", ButtonVariant::Primary)
                                .on_click(cx.listener(|this, _, _, cx| this.confirm_workspace_directory(cx))),
                        ),
                );
                components::modal(
                    theme,
                    kind.title_zh(),
                    "校验目录存在且不与另一个已注册工作区重复后保存。",
                    footer,
                )
            }
            AppModalKind::DeleteWorkspace => {
                let name = self
                    .delete_workspace_target
                    .as_deref()
                    .and_then(|id| self.workspaces.iter().find(|ws| ws.id == id))
                    .map(|ws| ws.display_name.clone())
                    .unwrap_or_else(|| "该工作区".to_owned());
                let mut footer = div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.md)
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_secondary)
                            .child(format!(
                                "确定将工作区「{name}」从 Just Agent 移除吗？仅从 Just Agent 移除注册及其数据库记录，不删除磁盘上的任何文件或目录。"
                            )),
                    );
                if let Some(error) = &self.modal_error {
                    footer = footer.child(
                        div().text_size(theme.typography.xs).text_color(c.danger).child(error.clone()),
                    );
                }
                footer = footer.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(theme.spacing.sm)
                        .child(
                            components::button(theme, "ws-delete-cancel", "取消", ButtonVariant::Secondary)
                                .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                        )
                        .child(
                            components::button(
                                theme,
                                "ws-delete-confirm",
                                "仅移除注册",
                                ButtonVariant::Danger,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_delete_workspace(cx))),
                        ),
                );
                components::modal(theme, kind.title_zh(), "不会删除磁盘文件。", footer)
            }
            AppModalKind::RestartSession => {
                let title = self
                    .restart_target_id
                    .as_deref()
                    .and_then(|id| self.all_conversations.iter().find(|meta| meta.id == id))
                    .map(|meta| {
                        if meta.title.trim().is_empty() { "新对话".to_owned() } else { meta.title.clone() }
                    })
                    .unwrap_or_else(|| "当前会话".to_owned());
                let mut footer = div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.md)
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_secondary)
                            .child(format!(
        "重启会话「{title}」的内核执行？会重建执行上下文并重新打开会话；历史、元数据与输入草稿保留。"
                            )),
                    );
                if let Some(error) = &self.modal_error {
                    footer = footer.child(
                        div().text_size(theme.typography.xs).text_color(c.danger).child(error.clone()),
                    );
                }
                footer = footer.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(theme.spacing.sm)
                        .child(
                            components::button(theme, "restart-cancel", "取消", ButtonVariant::Secondary)
                                .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                        )
                        .child(
                            components::button(
                                theme,
                                "restart-confirm",
                                "重启会话进程",
                                ButtonVariant::Primary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_restart_session(cx))),
                        ),
                );
                components::modal(
                    theme,
                    kind.title_zh(),
                    "仅用于会话卡死的恢复；普通刷新请用会话面板的刷新按钮。",
                    footer,
                )
            }
            AppModalKind::RewindPreview => {
                let Some(state) = self.rewind_modal.clone() else {
                    return components::modal(
                        theme,
                        "回退确认",
                        "回退预览不可用。",
                        div().child(
                            components::button(theme, "rewind-close", "关闭", ButtonVariant::Secondary)
                                .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                        ),
                    );
                };
                let preview = &state.preview;
                let mut footer = div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.sm)
                    .child(div().text_size(theme.typography.sm).text_color(c.text_primary).child(format!(
                        "回退到第 {} 轮用户消息；将撤回 {} 个条目（目标消息及其后的所有内容）。",
                        preview.target_round_index, preview.hidden_count
                    )))
                    .child(
                        div()
                            .id("rewind-target-text")
                            .max_h(px(72.0))
                            .overflow_y_scroll()
                            .rounded(theme.radii.sm)
                            .bg(c.surface_muted)
                            .px(theme.spacing.sm)
                            .py(px(4.0))
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child(preview.target_text.clone()),
                    );
                if preview.is_running {
                    footer = footer.child(
                        div().text_size(theme.typography.xs).text_color(c.danger).child(format!(
                            "会话正在运行/等待交互（{} 个待回答）→ 确认回退会先中断当前回合；目标文本将回填输入框。",
                            preview.pending_interaction_count
                        )),
                    );
                }
                if let Some(note) = &preview.note_zh {
                    footer = footer.child(
                        div().text_size(theme.typography.xs).text_color(c.text_secondary).child(note.clone()),
                    );
                }
                footer = footer.child(
                    div().text_size(theme.typography.xs).text_color(c.text_secondary).child("文件检查点"),
                );
                if !preview.files.available {
                    footer = footer.child(
                        div().text_size(theme.typography.xs).text_color(c.text_muted).child(
                            preview
                                .files
                                .reason_zh
                                .clone()
                                .unwrap_or_else(|| "当前目标没有可用文件检查点".to_owned()),
                        ),
                    );
                } else {
                    let mut files = div()
                        .id("rewind-files")
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .max_h(px(140.0))
                        .overflow_y_scroll();
                    if preview.files.changes.is_empty() {
                        files = files.child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_muted)
                                .child("没有与检查点不一致的文件需要恢复。"),
                        );
                    }
                    for change in &preview.files.changes {
                        files = files.child(
                            div().text_size(theme.typography.xs).text_color(c.text_primary).child(format!(
                                "{} · {} · {}",
                                change.action.label_zh(),
                                change.path,
                                change.description_zh
                            )),
                        );
                    }
                    for skipped in &preview.files.skipped {
                        files = files.child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_muted)
                                .child(format!("跳过 {}：{}", skipped.path, skipped.reason_zh)),
                        );
                    }
                    footer = footer.child(files);
                }
                if let Some(error) = &self.modal_error {
                    footer = footer.child(
                        div().text_size(theme.typography.xs).text_color(c.danger).child(error.clone()),
                    );
                }
                footer = footer.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(theme.spacing.sm)
                        .child(
                            components::button(theme, "rewind-cancel", "取消", ButtonVariant::Secondary)
                                .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                        )
                        .child(
                            components::button(
                                theme,
                                "rewind-conversation",
                                "仅回退对话",
                                ButtonVariant::Secondary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_rewind_execute(RewindMode::Conversation, cx)
                            })),
                        )
                        .when(preview.files.available, |row| {
                            row.child(
                                components::button(
                                    theme,
                                    "rewind-both",
                                    "回退对话和文件",
                                    ButtonVariant::Danger,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_rewind_execute(RewindMode::ConversationAndFiles, cx)
                                })),
                            )
                        }),
                );
                components::modal(
                    theme,
                    kind.title_zh(),
                    "确认后才会执行回退；取消不产生任何副作用。",
                    footer,
                )
            }
        }
    }

    /// 自绘无边框标题栏：品牌 + 可拖拽区域 + 最小化/最大化(还原)/关闭。
    ///
    /// 拖拽与双击最大化由 Windows 的 `HTCAPTION` 行为原生处理（`window_control_area(Drag)`），
    /// 三个窗口按钮同样声明原生命中区（Min/Max/Close），因此最大化按钮在已最大化时会
    /// 自动还原，并保留 Windows 11 的贴靠布局与窗口缩放/最小尺寸。标题栏是静态的，
    /// 不新增动画；在 reduce_motion 下表现完全一致。
    fn render_titlebar(&self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let maximized = window.is_maximized();
        let (sidebar_icon, sidebar_hint) = if self.ui.sidebar_open {
            (Icon::PanelLeftClose, "收起侧栏")
        } else {
            (Icon::PanelLeftOpen, "展开侧栏")
        };
        let control = |id: &'static str, icon: Icon, area: WindowControlArea| {
            div()
                .id(id)
                .w(px(46.0))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .window_control_area(area)
                .hover(move |style| style.bg(c.hover))
                .child(icons::icon(icon).text_color(c.text_secondary))
        };
        div()
            .id("app-titlebar")
            .flex_none()
            .h(px(36.0))
            .w_full()
            .flex()
            .items_center()
            .bg(c.sidebar)
            .border_b_1()
            .border_color(c.border)
            .when(!self.ui.settings_open, |el| {
                el.child(
                    div()
                        .id("titlebar-sidebar-toggle")
                        .w(px(46.0))
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .aria_label(sidebar_hint)
                        .hover(move |style| style.bg(c.hover))
                        .child(icons::icon(sidebar_icon).text_color(c.text_secondary))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.ui.toggle_sidebar();
                            cx.notify();
                        })),
                )
            })
            .child(
                div().id("app-titlebar-drag").flex_1().h_full().window_control_area(WindowControlArea::Drag),
            )
            .child(control("window-minimize", Icon::Minus, WindowControlArea::Min))
            .child(control(
                "window-maximize",
                if maximized { Icon::Copy } else { Icon::Square },
                WindowControlArea::Max,
            ))
            .child(control("window-close", Icon::X, WindowControlArea::Close))
    }
    fn render_toast(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let message = self.toast.clone().unwrap_or_default();
        let reveal = self.toast_reveal_path.clone();
        // In the conversation view the composer owns the bottom of the window: lift the
        // toast above it (including a wrapped two-row composer toolbar) so it never covers
        // the model / permission chips or the send button.
        let lift = !self.ui.settings_open && self.chat_view.is_some();
        let bottom = if lift { 176.0 } else { 24.0 };
        let mut row = div().flex().items_center().gap(theme.spacing.sm).child(components::toast(
            theme,
            message,
            ToastKind::Success,
        ));
        if let Some(path) = reveal {
            row = row.child(
                components::button(theme, "toast-reveal", "在资源管理器中显示", ButtonVariant::Secondary)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(dir) = Path::new(&path).parent() {
                            let apps = just_desktop::discover_open_with_apps();
                            if let Some(explorer) = apps.into_iter().find(|app| app.id == "explorer") {
                                if let Err(err) = just_desktop::open_in_app(&explorer, dir) {
                                    this.error_banner = Some(format!("在资源管理器中显示失败：{err}"));
                                }
                            } else {
                                this.error_banner = Some("未找到资源管理器".to_owned());
                            }
                        }
                        cx.notify();
                    })),
            );
        }
        div()
            .id("just-app-toast")
            .absolute()
            .bottom(px(bottom))
            .left_0()
            .w_full()
            .px(theme.spacing.xl)
            .flex()
            .justify_center()
            .child(row)
            .on_click(cx.listener(|this, _, _, cx| {
                this.toast = None;
                this.toast_reveal_path = None;
                cx.notify();
            }))
    }

    /// 让底部悬浮提示在几秒后自动消失；用户点击提示仍可立即关闭。
    fn schedule_toast_auto_dismiss(&mut self, cx: &mut Context<Self>) {
        let Some(message) = self.toast.clone() else {
            self.toast_scheduled = None;
            return;
        };
        if self.toast_scheduled.as_deref() == Some(message.as_str()) {
            return;
        }
        self.toast_scheduled = Some(message.clone());
        let expected = message;
        cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(Duration::from_millis(4200)).await;
            let _ = weak.update(cx, |this, cx| {
                if this.toast.as_deref() == Some(expected.as_str()) {
                    this.toast = None;
                    this.toast_reveal_path = None;
                    this.toast_scheduled = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// 开发 / 视觉走查辅助：只在 debug 构建中编译，由 `main.rs` 读取
/// `JUST_AGENT_UI_SCENARIO` 后周期调用，把真实窗口推进到指定界面。它只调用现有的
/// UI 导航方法（选择、切页、打开面板），不改业务契约，也不写入额外数据。
#[cfg(debug_assertions)]
impl JustAgentApp {
    /// 返回 true 表示场景已就绪（调用方可停止轮询）。
    pub fn dev_scenario_step(&mut self, scenario: &str, cx: &mut Context<Self>) -> bool {
        let done = self.dev_scenario_inner(scenario, cx);
        // 驱动从任务里改 UI 状态，不在点击回调中，必须自己请求重绘，否则截图仍是旧帧。
        cx.notify();
        done
    }

    fn dev_scenario_inner(&mut self, scenario: &str, cx: &mut Context<Self>) -> bool {
        let scenario = scenario.trim();
        match scenario {
            "" | "empty" => true,
            "chat" => self.dev_chat("工作流地图", cx),
            "chat-empty" => self.dev_chat("修复会话恢复", cx),
            "sidebar-selected" => {
                self.dev_chat("工作流地图", cx);
                self.ensure_sidebar_visible();
                true
            }
            "map" => self.dev_map(None, cx),
            "map-inspector" => self.dev_map(Some("inspector"), cx),
            "map-context" => self.dev_map(Some("context"), cx),
            "map-palette" => self.dev_map(Some("palette"), cx),
            "review-session" | "review-tasks" => self.dev_review(ReviewTab::Session, cx),
            "review-timeline" => self.dev_review(ReviewTab::Timeline, cx),
            "review" => self.dev_review(ReviewTab::Review, cx),
            "settings" => self.dev_settings(None, cx),
            "settings-general" => self.dev_settings(Some(just_settings_ui::SettingsSection::General), cx),
            "settings-appearance" => {
                self.dev_settings(Some(just_settings_ui::SettingsSection::Appearance), cx)
            }
            "settings-models" => {
                self.dev_settings(Some(just_settings_ui::SettingsSection::ModelsProviders), cx)
            }
            "settings-prompts" => {
                self.dev_settings(Some(just_settings_ui::SettingsSection::PromptPresets), cx)
            }
            "settings-permissions" => {
                self.dev_settings(Some(just_settings_ui::SettingsSection::Permissions), cx)
            }
            "settings-workflow" => {
                self.dev_settings(Some(just_settings_ui::SettingsSection::WorkflowDefaults), cx)
            }
            "settings-other" => self.dev_settings(Some(just_settings_ui::SettingsSection::Other), cx),
            "settings-about" => self.dev_settings(Some(just_settings_ui::SettingsSection::About), cx),
            "modal-new-workspace" => {
                if self.ui.modal != Some(AppModalKind::NewWorkspace) {
                    self.open_new_workspace_modal(cx);
                }
                self.ui.modal == Some(AppModalKind::NewWorkspace)
            }
            "modal-start-workflow" => {
                if !self.dev_map(None, cx) {
                    return false;
                }
                if self.ui.modal != Some(AppModalKind::StartWorkflow) {
                    self.open_start_workflow_modal(cx);
                }
                self.ui.modal == Some(AppModalKind::StartWorkflow)
            }
            "modal-delete" => self.dev_conversation_action("delete", cx),
            "modal-rename" => self.dev_conversation_action("rename", cx),
            "toast" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                if self.toast.is_none() {
                    self.toast = Some("已保存偏好设置".to_owned());
                    cx.notify();
                }
                true
            }
            "error" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                if self.error_banner.is_none() {
                    self.error_banner = Some(
                        "发送失败：请先在设置中配置可用的模型提供商与模型，或检查网络/凭据后重试。"
                            .to_owned(),
                    );
                    cx.notify();
                }
                true
            }
            "ja31-workspace-menu" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                self.dev_open_menu(
                    MenuKind::Workspace { workspace_id: self.dev_workspace_id() },
                    MenuPage::Root,
                    250.0,
                    300.0,
                );
                true
            }
            "ja31-workspace-color" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                self.dev_open_menu(
                    MenuKind::Workspace { workspace_id: self.dev_workspace_id() },
                    MenuPage::Color,
                    250.0,
                    300.0,
                );
                true
            }
            "ja31-workspace-icon" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                self.dev_open_menu(
                    MenuKind::Workspace { workspace_id: self.dev_workspace_id() },
                    MenuPage::Icon,
                    250.0,
                    300.0,
                );
                true
            }
            "ja31-conversation-menu" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
                    return false;
                };
                self.dev_open_menu(MenuKind::Conversation { conversation_id }, MenuPage::Root, 250.0, 380.0);
                true
            }
            "ja31-conversation-openwith" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
                    return false;
                };
                if self.open_with_apps.is_none() {
                    self.open_with_apps = Some(just_desktop::discover_open_with_apps());
                }
                self.dev_open_menu(
                    MenuKind::Conversation { conversation_id },
                    MenuPage::OpenWith,
                    250.0,
                    380.0,
                );
                true
            }
            "ja31-showcase-menu" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                self.dev_open_menu(
                    MenuKind::Workspace { workspace_id: self.dev_workspace_id() },
                    MenuPage::Root,
                    250.0,
                    300.0,
                );
                true
            }
            "ja31-new-task" => {
                if self.ui.modal != Some(AppModalKind::NewTask) {
                    self.open_new_task_modal(cx);
                }
                !self.new_task_presets.is_empty()
            }
            "ja31-workspace-directory" => {
                if self.ui.modal != Some(AppModalKind::WorkspaceDirectory) {
                    self.open_workspace_directory_modal(self.dev_workspace_id(), cx);
                }
                self.ui.modal == Some(AppModalKind::WorkspaceDirectory)
            }
            "ja31-delete-workspace" => {
                if self.ui.modal != Some(AppModalKind::DeleteWorkspace) {
                    self.open_delete_workspace_modal(self.dev_workspace_id(), cx);
                }
                self.ui.modal == Some(AppModalKind::DeleteWorkspace)
            }
            "ja31-restart-session" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
                    return false;
                };
                if self.ui.modal != Some(AppModalKind::RestartSession) {
                    self.open_restart_modal(conversation_id, cx);
                }
                self.ui.modal == Some(AppModalKind::RestartSession)
            }
            "ja31-rewind" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                if self.dev_action_sent {
                    return self.ui.modal == Some(AppModalKind::RewindPreview);
                }
                let entry_id = self.chat_view.as_ref().and_then(|chat| {
                    let view = chat.read(cx);
                    view.view_model().entries.iter().find_map(|entry| match entry {
                        just_session::TranscriptEntry::User { id, .. } => Some(id.clone()),
                        _ => None,
                    })
                });
                let Some(entry_id) = entry_id else {
                    return false;
                };
                let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
                    return false;
                };
                self.dev_action_sent = true;
                let _ = self.backend.submit(AppCommand::RewindPreview {
                    conversation_id,
                    entry_id,
                    mode: RewindMode::ConversationAndFiles,
                });
                false
            }
            "ja31-goal" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                if self.goal_state.is_some() || self.dev_action_sent {
                    return self.goal_state.is_some();
                }
                let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
                    return false;
                };
                self.dev_action_sent = true;
                let _ = self.backend.submit(AppCommand::GoalAction {
                    conversation_id,
                    action: GoalActionRequest::Create(
                        "整理当前工作区状态并给出下一步可执行的验证步骤".to_owned(),
                    ),
                });
                false
            }
            "ja31-session-panel-more" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                self.ui.review_open = true;
                self.dev_open_menu(MenuKind::SessionPanelMore, MenuPage::Root, 900.0, 120.0);
                true
            }
            "ja31-session-panel-context" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                self.ui.review_open = true;
                self.ui.review_tab = ReviewTab::Session;
                self.context_usage.is_some()
            }
            "ja31-catalog-mcp" => {
                if !matches!(self.ui.center_view, CenterView::Catalog(CatalogTab::Mcp)) {
                    self.open_catalog(CatalogTab::Mcp, cx);
                    return false;
                }
                self.catalog_view.is_some() && !self.catalog_loading && self.catalog_snapshot.is_some()
            }
            "ja31-catalog-skill" => {
                if !matches!(self.ui.center_view, CenterView::Catalog(CatalogTab::Skill)) {
                    self.open_catalog(CatalogTab::Skill, cx);
                    return false;
                }
                self.catalog_view.is_some() && !self.catalog_loading && self.catalog_snapshot.is_some()
            }
            "ja31-settings-notifications" => self.dev_settings(Some(SettingsSection::Notifications), cx),
            "ja31-settings-personalization" => self.dev_settings(Some(SettingsSection::Personalization), cx),
            "ja31-settings-archived" => {
                let done = self.dev_settings(Some(SettingsSection::ArchivedConversations), cx);
                if done {
                    self.sync_settings_archived(cx);
                }
                done
            }
            "ja31-settings-mcp" => {
                if !self.dev_settings(Some(SettingsSection::McpServers), cx) {
                    return false;
                }
                if self.catalog_snapshot.is_none() && !self.catalog_loading {
                    self.load_catalog_snapshot(self.ui.selected_workspace_id.clone(), cx);
                }
                !self.settings_catalog_views.is_empty()
            }
            "ja31-settings-extensions" => self.dev_settings(Some(SettingsSection::Extensions), cx),
            "ja31-settings-config" => self.dev_settings(Some(SettingsSection::Config), cx),
            "settings-subagent" => {
                if !self.dev_settings(Some(SettingsSection::Config), cx) {
                    return false;
                }
                if let Some(page) = self.settings_page.clone() {
                    page.update(cx, |page, cx| {
                        page.set_config_subpage(just_settings_ui::ConfigSubpage::Subagent);
                        cx.notify();
                    });
                }
                true
            }
            "ja31-chat-light" => {
                if !self.dev_chat("工作流地图", cx) {
                    return false;
                }
                if self.ui.theme != ThemeMode::Light {
                    self.set_theme_mode(ThemeMode::Light, cx);
                    cx.notify();
                    return false;
                }
                true
            }
            "ja31-small-window" => self.dev_chat("工作流地图", cx),
            _ => false,
        }
    }

    fn dev_workspace_id(&self) -> String {
        self.workspaces
            .iter()
            .find(|workspace| workspace.display_name == "Just Agent")
            .or_else(|| self.workspaces.first())
            .map(|workspace| workspace.id.clone())
            .unwrap_or_default()
    }

    fn dev_open_menu(&mut self, kind: MenuKind, page: MenuPage, x: f32, y: f32) {
        self.menu = Some(OpenMenu { kind, page, x, y });
    }

    fn ensure_sidebar_visible(&mut self) {
        self.ui.sidebar_open = true;
    }

    fn dev_chat(&mut self, needle: &str, cx: &mut Context<Self>) -> bool {
        if !self.dev_workspace_ready(cx) {
            return false;
        }
        let Some(conversation_id) = self
            .conversations
            .iter()
            .find(|conversation| conversation.title.contains(needle))
            .map(|conversation| conversation.id.clone())
            .or_else(|| {
                self.conversations
                    .iter()
                    .find(|conversation| !conversation.archived)
                    .map(|conversation| conversation.id.clone())
            })
        else {
            return false;
        };
        if self.ui.center_view != CenterView::Conversation {
            self.set_center_view(CenterView::Conversation, cx);
            return false;
        }
        if self.ui.selected_conversation_id.as_deref() != Some(conversation_id.as_str())
            || self.chat_conversation_id.as_deref() != Some(conversation_id.as_str())
        {
            self.select_conversation(Some(conversation_id), cx);
            return false;
        }
        self.chat_view.is_some()
    }

    fn dev_workspace_ready(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(workspace_id) = self
            .workspaces
            .iter()
            .find(|workspace| workspace.display_name == "Just Agent")
            .map(|workspace| workspace.id.clone())
            .or_else(|| self.workspaces.first().map(|workspace| workspace.id.clone()))
        else {
            return false;
        };
        if self.ui.selected_workspace_id.as_deref() != Some(workspace_id.as_str()) {
            self.select_workspace(Some(workspace_id), cx);
            return false;
        }
        !self.conversations.is_empty()
    }

    fn dev_map(&mut self, overlay: Option<&str>, cx: &mut Context<Self>) -> bool {
        if !self.dev_workspace_ready(cx) {
            return false;
        }
        if self.ui.center_view != CenterView::Map {
            self.set_center_view(CenterView::Map, cx);
            return false;
        }
        let (Some(workflow), Some(map)) = (&self.workflow, self.map_view.clone()) else {
            return false;
        };
        let Some(overlay) = overlay else {
            return true;
        };
        let Some(node_id) = workflow
            .document
            .nodes
            .iter()
            .find(|node| matches!(node.kind, NodeKind::Agent { .. }))
            .map(|node| node.id.clone())
            .or_else(|| workflow.document.nodes.first().map(|node| node.id.clone()))
        else {
            return true;
        };
        match overlay {
            "inspector" => {
                let id = node_id.clone();
                map.update(cx, |map, cx| {
                    map.set_selection(FlowSelection::Node(id.clone()), cx);
                    map.focus_node(id.clone(), cx);
                    map.open_inspector_for(&id);
                    cx.notify();
                });
                true
            }
            "context" => {
                let id = node_id.clone();
                map.update(cx, |map, cx| {
                    map.set_selection(FlowSelection::Node(id.clone()), cx);
                    map.focus_node(id.clone(), cx);
                    map.open_context_menu(id, just_flow_core::Point { x: 320.0, y: 240.0 });
                    cx.notify();
                });
                true
            }
            "palette" => {
                map.update(cx, |map, cx| {
                    map.open_palette(
                        just_flow_core::Point { x: 240.0, y: 180.0 },
                        just_flow_core::Point { x: 320.0, y: 200.0 },
                    );
                    cx.notify();
                });
                true
            }
            _ => false,
        }
    }

    fn dev_review(&mut self, tab: ReviewTab, cx: &mut Context<Self>) -> bool {
        if !self.dev_chat("工作流地图", cx) {
            return false;
        }
        self.ui.review_open = true;
        self.ui.review_tab = tab;
        let selected = self.ui.selected_conversation_id.clone();
        if self.workbench.as_ref().and_then(|workbench| workbench.conversation_id.clone()) != selected {
            self.request_workbench(selected);
            return false;
        }
        match tab {
            ReviewTab::Timeline => self.timeline_view.is_some(),
            _ => true,
        }
    }

    fn dev_settings(
        &mut self,
        section: Option<just_settings_ui::SettingsSection>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.ui.settings_open {
            let section = section.unwrap_or(self.ui.settings_section);
            self.open_settings_section(section, cx);
            return false;
        }
        let Some(page) = self.settings_page.clone() else {
            return false;
        };
        if let Some(section) = section {
            page.update(cx, |page, cx| {
                page.set_active_section(section);
                cx.notify();
            });
        }
        true
    }

    fn dev_conversation_action(&mut self, action: &str, cx: &mut Context<Self>) -> bool {
        if !self.dev_chat("工作流地图", cx) {
            return false;
        }
        let Some(conversation_id) = self.ui.selected_conversation_id.clone() else {
            return false;
        };
        match action {
            "delete" => {
                if self.ui.modal != Some(AppModalKind::DeleteConversation) {
                    self.open_delete_modal(conversation_id, cx);
                }
                self.ui.modal == Some(AppModalKind::DeleteConversation)
            }
            "rename" => {
                if self.ui.modal != Some(AppModalKind::RenameConversation) {
                    self.open_rename_modal(conversation_id, cx);
                }
                self.ui.modal == Some(AppModalKind::RenameConversation)
            }
            _ => false,
        }
    }
}

impl JustAgentApp {
    fn begin_layout_resize(
        &mut self,
        target: LayoutResizeTarget,
        event: &gpui::MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        let start_width = match target {
            LayoutResizeTarget::Sidebar => self.sidebar_width,
            LayoutResizeTarget::Review => self.review_width,
        };
        self.layout_resize = Some((target, f32::from(event.position.x), start_width));
        cx.stop_propagation();
        cx.notify();
    }

    fn on_layout_resize_move(
        &mut self,
        event: &gpui::MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((target, start_x, start_width)) = self.layout_resize else {
            return;
        };
        let delta = f32::from(event.position.x) - start_x;
        let viewport_width = f32::from(window.viewport_size().width);
        let max_width = (viewport_width - 420.0).max(260.0);
        match target {
            LayoutResizeTarget::Sidebar => {
                self.sidebar_width = (start_width + delta).clamp(200.0, max_width.min(420.0));
            }
            LayoutResizeTarget::Review => {
                let review_max = (viewport_width - 420.0).clamp(280.0, 640.0);
                self.review_width = (start_width - delta).clamp(280.0, review_max);
            }
        }
        cx.notify();
    }

    fn end_layout_resize(
        &mut self,
        _event: &gpui::MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((target, _, _)) = self.layout_resize.take() {
            if target == LayoutResizeTarget::Review {
                let width = self.review_width.clamp(280.0, 640.0);
                self.review_width = width;
                self.mutate_preferences(cx, move |prefs| prefs.review_width = width);
            }
            cx.notify();
        }
    }
}

impl Render for JustAgentApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.schedule_toast_auto_dismiss(cx);
        if !self.did_initial_focus {
            window.focus(&self.focus_handle, cx);
            self.did_initial_focus = true;
        }
        if self.clear_workspace_inputs_on_render {
            self.clear_workspace_inputs_on_render = false;
            self.workspace_path_input.update(cx, |input, cx| input.clear(window, cx));
            self.workspace_name_input.update(cx, |input, cx| input.clear(window, cx));
        }
        if let Some(path) = self.deferred_workspace_path.take() {
            self.workspace_path_input.update(cx, |input, cx| input.set_content(path, window, cx));
        }
        if let Some(text) = self.deferred_rename_text.take() {
            let placeholder = if self.workspace_rename_target.is_some() {
                "输入新的工作区名称"
            } else {
                "输入新的对话标题"
            };
            self.rename_input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, cx);
                input.set_content(text, window, cx);
                input.focus(window, cx);
            });
        }
        if let Some(text) = self.deferred_start_instruction.take() {
            self.start_instruction_input.update(cx, |input, cx| input.set_content(text, window, cx));
        }
        if let Some(text) = self.deferred_run_max_rounds.take() {
            self.run_max_rounds_input.update(cx, |input, cx| input.set_content(text, window, cx));
        }
        if let Some(text) = self.deferred_workflow_answer.take() {
            self.workflow_answer_input.update(cx, |input, cx| input.set_content(text, window, cx));
        }
        if let Some(text) = self.deferred_modal_text.take() {
            self.modal_input.update(cx, |input, cx| input.set_content(text, window, cx));
        }
        if self.clear_steer_on_render {
            self.clear_steer_on_render = false;
            self.steer_input.update(cx, |input, cx| input.set_content(String::new(), window, cx));
        }
        if let Some(text) = self.deferred_chat_draft.take() {
            if let Some(chat) = &self.chat_view {
                chat.update(cx, |chat, cx| chat.set_draft(text, window, cx));
            }
        }
        if let Some(result) = self.deferred_polish_result.take() {
            if let Some(chat) = &self.chat_view {
                chat.update(cx, |chat, cx| chat.apply_polish_result(result, window, cx));
            }
        }
        if self.window_handle.is_none() {
            if let Ok(handle) = window.window_handle() {
                if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                    let hwnd = win32.hwnd.get();
                    self.window_handle = Some(hwnd);
                    if let Ok(mut shared) = self.timeline_window_handle.lock() {
                        *shared = Some(hwnd);
                    }
                    let _ = self.backend.submit(AppCommand::SetWindowHandle { hwnd });
                }
            }
        }
        if let Some(hwnd) = self.window_handle
            && !self.tray_started
        {
            self.tray_started = true;
            let force_exit = Arc::clone(&self.tray_force_exit);
            let shared_prefs = Arc::clone(&self.shared_prefs);
            if let Err(err) = just_platform_win::start_tray(hwnd, Arc::clone(&self.tray_force_exit)) {
                eprintln!("Just Agent 托盘启动失败：{err}");
            }
            // 关闭拦截：默认隐藏到托盘并取消本次关闭；托盘「退出」或设置中关闭该行为时放行真正关闭。
            window.on_window_should_close(cx, move |_window, _cx| {
                if force_exit.load(Ordering::SeqCst) {
                    return true;
                }
                let minimize = shared_prefs.lock().map(|prefs| prefs.minimize_to_tray).unwrap_or(true);
                if minimize {
                    just_platform_win::hide_main_window(hwnd);
                    false
                } else {
                    true
                }
            });
        }
        self.window_active_hint = window.is_window_active();
        let theme = Theme::for_mode(self.ui.theme);
        let c = theme.colors;
        let mut root = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(c.background)
            .text_color(c.text_primary)
            .font(fonts::ui_font())
            .text_size(theme.typography.base)
            .track_focus(&self.focus_handle)
            .key_context("JustApp")
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_toggle_theme))
            .on_action(cx.listener(Self::on_dismiss_top_layer))
            .on_key_down(cx.listener(Self::on_root_key_down))
            .child(self.render_titlebar(&theme, window, cx));
        // Everything below the custom titlebar: one horizontal row (sidebar · centre ·
        // review) or the full-window settings page, taking the remaining height.
        let mut body = div().relative().flex_1().min_h(px(0.0)).min_w_0().w_full().flex().bg(c.background);
        if self.ui.settings_open {
            body = body.child(self.render_settings(&theme, cx));
        } else {
            if self.ui.sidebar_open {
                let sidebar = reveal(
                    "app-sidebar-view",
                    self.render_sidebar(&theme, cx),
                    RevealSpec::fade(&theme, MotionSpeed::Fast, self.reduce_motion),
                );
                body = body.child(sidebar);
                body = body.child(
                    div()
                        .id("sidebar-resize-handle")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(self.sidebar_width - 3.0))
                        .w(px(6.0))
                        .cursor(gpui::CursorStyle::ResizeColumn)
                        .hover(move |style| style.bg(c.accent))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|this, event, _, cx| {
                                this.begin_layout_resize(LayoutResizeTarget::Sidebar, event, cx)
                            }),
                        ),
                );
            }
            // 顶栏只覆盖右侧主区域（对话 + 会话面板），会话面板从顶栏分隔线下方开始，
            // 不再伸进顶栏行里挤占标题/提示词文字。
            let main_column = div()
                .id("app-main-column")
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .child(self.render_top_bar(&theme, cx));
            let mut content_row = div()
                .id("app-main-content-row")
                .relative()
                .flex()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .w_full();
            let center = reveal(
                ("center-view-content", self.view_epoch),
                self.render_center(&theme, cx),
                RevealSpec::rise(&theme, MotionSpeed::Fast, self.reduce_motion, 2.0),
            );
            content_row = content_row.child(center);
            if self.ui.review_open {
                let review = reveal(
                    "app-review-panel-view",
                    self.render_review(&theme, cx),
                    RevealSpec::fade(&theme, MotionSpeed::Fast, self.reduce_motion),
                );
                content_row = content_row.child(review);
                content_row = content_row.child(
                    div()
                        .id("review-resize-handle")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(self.review_width - 3.0))
                        .w(px(6.0))
                        .cursor(gpui::CursorStyle::ResizeColumn)
                        .hover(move |style| style.bg(c.accent))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|this, event, _, cx| {
                                this.begin_layout_resize(LayoutResizeTarget::Review, event, cx)
                            }),
                        ),
                );
            }
            body = body.child(main_column.child(content_row));
        }
        root = root.child(body);
        if let Some(error) = &self.error_banner {
            // Error strip in normal flow at the bottom of the window: it pushes content up
            // instead of covering the composer input or the titlebar controls. App-level
            // failures are not animated, so reduce_motion behaves identically.
            let message = error.clone();
            let theme_for_banner = theme.clone();
            root = root.child(
                div()
                    .id("app-error-banner")
                    .flex_none()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .px(theme.spacing.lg)
                    .py(theme.spacing.sm)
                    .bg(c.danger_soft)
                    .border_b_1()
                    .border_color(c.danger)
                    .child(icons::icon(Icon::Info).text_color(c.danger))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_primary)
                            .child(message),
                    )
                    .child(
                        components::icon_button(&theme_for_banner, "app-error-dismiss", Icon::X).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.error_banner = None;
                                cx.notify();
                            }),
                        ),
                    ),
            );
        }
        if self.ui.modal.is_some() {
            let modal_id = match self.ui.modal {
                Some(AppModalKind::NewWorkspace) => "app-modal-new-workspace",
                Some(AppModalKind::NewTask) => "app-modal-new-task",
                Some(AppModalKind::RenameConversation) => "app-modal-rename",
                Some(AppModalKind::DeleteConversation) => "app-modal-delete",
                Some(AppModalKind::StartWorkflow) => "app-modal-start-workflow",
                Some(AppModalKind::WorkspaceDirectory) => "app-modal-workspace-directory",
                Some(AppModalKind::DeleteWorkspace) => "app-modal-delete-workspace",
                Some(AppModalKind::RestartSession) => "app-modal-restart-session",
                Some(AppModalKind::RewindPreview) => "app-modal-rewind",
                Some(AppModalKind::CatalogMigration) => "app-modal-catalog-migration",
                None => "app-modal-none",
            };
            let modal = reveal(
                modal_id,
                self.render_modal(&theme, cx),
                RevealSpec::fade(&theme, MotionSpeed::Normal, self.reduce_motion),
            );
            root = root.child(modal);
        }
        if let Some(review) = self.startup_hooks_review.clone() {
            root = root.child(self.render_hooks_review_modal(&theme, &review, cx));
        }
        if let Some(migration) = self.startup_ts_migration.clone() {
            root = root.child(self.render_ts_migration_modal(&theme, &migration, cx));
        }
        if self.menu.is_some() {
            let dismiss =
                div().id("app-menu-scrim").absolute().top_0().left_0().right_0().bottom_0().on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.menu = None;
                        cx.notify();
                    }),
                );
            root = root.child(dismiss);
            let viewport_width: f32 = f32::from(window.viewport_size().width);
            let viewport_height: f32 = f32::from(window.viewport_size().height);
            root = root.child(self.render_menu(&theme, viewport_width, viewport_height, cx));
        }
        if self.toast.is_some() {
            root = root.child(self.render_toast(&theme, cx));
        }
        root.on_mouse_move(cx.listener(Self::on_layout_resize_move))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(Self::end_layout_resize))
    }
}

fn theme_label(theme: ThemeMode) -> &'static str {
    match theme {
        ThemeMode::Dark => "深色",
        ThemeMode::Light => "浅色",
    }
}

fn resolve_theme_from_preferences(snapshot: &UiPreferencesSnapshot, current: ThemeMode) -> ThemeMode {
    match snapshot.appearance.as_str() {
        "light" => ThemeMode::Light,
        "dark" => ThemeMode::Dark,
        // FollowSystem 的系统主题由宿主提供；当前复用界面已有主题，避免引入平台 API。
        _ => current,
    }
}

/// 迁移向导列表项的稳定短键（仅用于 GPUI 元素 id）。
fn migration_item_key(value: &str) -> String {
    let mut hash: u64 = 1469598103934665603;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(1099511628211);
    }
    format!("{hash:x}")
}

fn review_placeholder(theme: &Theme, title: &'static str, hint: &'static str) -> Div {
    div()
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(theme.spacing.sm)
        .px(theme.spacing.xl)
        .child(icons::icon(Icon::Info).text_color(theme.colors.text_muted))
        .child(
            div()
                .text_size(theme.typography.sm)
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.colors.text_primary)
                .child(title),
        )
        .child(
            div()
                .text_center()
                .text_size(theme.typography.xs)
                .text_color(theme.colors.text_muted)
                .child(hint),
        )
}

/// Quiet circular stage behind empty states: a barely-lifted disc with a hairline ring
/// so large empty areas gain depth without color, texture noise or animation.
fn empty_stage_halo(theme: &Theme) -> Div {
    div().absolute().top_0().left_0().right_0().bottom_0().flex().items_center().justify_center().child(
        div()
            .w(px(360.0))
            .h(px(360.0))
            .rounded(theme.radii.pill)
            .border_1()
            .border_color(theme.colors.border)
            .bg(theme.colors.background_top)
            .opacity(0.75),
    )
}

fn sidebar_section_label(theme: &Theme, text: &'static str) -> Div {
    div()
        .px(theme.spacing.xs)
        .text_size(theme.typography.micro)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.colors.text_muted)
        .child(text)
}

/// 菜单内的说明/禁用提示文本。
fn menu_hint(theme: &Theme, text: &str) -> Div {
    div()
        .px(theme.spacing.sm)
        .py(px(4.0))
        .text_size(theme.typography.xs)
        .text_color(theme.colors.text_muted)
        .child(text.to_owned())
}

/// 把真实归档会话映射为设置页“已归档对话”条目（标题/工作区/状态）。
fn build_archived_items(
    workspaces: &[Workspace],
    conversations: &[ConversationMeta],
) -> Vec<ArchivedConversationItem> {
    conversations
        .iter()
        .filter(|meta| meta.archived)
        .map(|meta| {
            let title =
                if meta.title.trim().is_empty() { "新对话".to_owned() } else { meta.title.clone() };
            let workspace_name = meta
                .workspace_id
                .as_deref()
                .and_then(|id| workspaces.iter().find(|workspace| workspace.id == id))
                .map(|workspace| workspace.display_name.clone());
            let mut item = ArchivedConversationItem::new(meta.id.clone(), title);
            if let Some(name) = workspace_name {
                item = item.with_workspace_name(name);
            }
            if let Some(outcome) = meta.last_turn_outcome {
                item = item.with_status_label(outcome.label_zh().to_owned());
            }
            item
        })
        .collect()
}

/// JA-25 ContextUsage → JA-28 ContextUsageView（真实数据；缺字段保持未知/不可用）。
fn map_context_usage(usage: &ContextUsage) -> ContextUsageView {
    use just_contracts::{ContextCategory as ContractCategory, UsagePrecision};
    let category_kind = |category: ContractCategory| -> ContextCategoryKind {
        match category {
            ContractCategory::SystemPrompt
            | ContractCategory::InjectedContext
            | ContractCategory::SkillInjection
            | ContractCategory::UserMessages => ContextCategoryKind::Context,
            ContractCategory::ToolDefinitions
            | ContractCategory::ToolCalls
            | ContractCategory::ToolResults => ContextCategoryKind::Tools,
            ContractCategory::Reasoning | ContractCategory::AssistantOutput => ContextCategoryKind::Output,
            ContractCategory::Other => ContextCategoryKind::Other("other".to_owned()),
        }
    };
    let precision = |precision: UsagePrecision| -> ContextPrecision {
        match precision {
            UsagePrecision::Exact => ContextPrecision::Exact,
            UsagePrecision::Estimated => ContextPrecision::Estimated,
            UsagePrecision::Unavailable => ContextPrecision::Unavailable,
        }
    };
    let categories = usage
        .categories
        .iter()
        .map(|category| ContextCategoryView {
            kind: category_kind(category.category),
            label: category.category.label_zh().to_owned(),
            tokens: category.tokens,
            percent: category.percent_of_used.map(|value| (value / 100.0) as f32),
            precision: precision(category.precision),
            note: if category.note_zh.trim().is_empty() { None } else { Some(category.note_zh.clone()) },
        })
        .collect();
    ContextUsageView {
        context_tokens: usage.used_tokens,
        context_window: usage.context_window,
        remaining_tokens: usage.remaining_tokens,
        percent_used: usage.used_percent.map(|value| (value / 100.0) as f32),
        input_tokens: usage.totals.input,
        output_tokens: usage.totals.output,
        cache_read_tokens: usage.totals.cache_read,
        cache_write_tokens: usage.totals.cache_write,
        cache_hit_rate: usage.cache_hit_rate.map(|value| value as f32),
        rounds: Some(usage.turns),
        steps: Some(usage.steps),
        tokens_per_second: usage.tokens_per_second.map(|value| value as f32),
        categories,
    }
}

/// JA-30 GoalView → JA-28 GoalUiState（阻塞原因优先，其次最近错误）。
fn map_goal_state(view: &GoalView) -> GoalUiState {
    let phase = match view.goal.phase {
        GoalPhase::Active => GoalPhaseUi::Active,
        GoalPhase::Paused => GoalPhaseUi::Paused,
        GoalPhase::Blocked => GoalPhaseUi::Blocked,
        GoalPhase::Complete => GoalPhaseUi::Complete,
    };
    let mut state =
        GoalUiState::new(view.goal.objective.clone(), phase, view.goal.rounds_started, view.goal.max_rounds);
    if let Some(reason) = &view.goal.blocked_reason {
        state = state.with_error(reason.message.clone());
    } else if let Some(error) = &view.goal.last_error {
        state = state.with_error(error.clone());
    }
    state
}

/// JA-30 RewindState → JA-28 RewindStateView。
fn map_rewind_state(state: &RewindState) -> RewindStateView {
    RewindStateView {
        reverted_entry_ids: state.reverted_entry_ids.clone(),
        ghost_rounds: state
            .ghost_rounds
            .iter()
            .map(|round| RewindGhostRound {
                round_index: round.round_index,
                entry_id: round.entry_id.clone(),
                step_count: round.step_count,
            })
            .collect(),
    }
}

/// just-catalog-ui 的宿主回调：直接调用 just-catalog 做真实持久化/扫描/真实 MCP 探测并返回权威快照。
/// 工作区放在共享槽里，随视图「项目」下拉与设置页当前选择变化，不再在创建时冻结。
struct AppCatalogHost {
    catalog: Catalog,
    orchestrator: Option<SessionOrchestrator>,
    workspace_id: Arc<Mutex<Option<String>>>,
    window_handle: Arc<Mutex<Option<isize>>>,
    async_result: Arc<Mutex<Option<PendingCatalogResult>>>,
    add_workspace_requested: Arc<AtomicBool>,
}

impl AppCatalogHost {
    /// 技能/MCP 变更后关闭空闲 pi 进程，让下一次会话按新目录重建运行时（不打断进行中的回合）。
    fn invalidate_runtime(&self) {
        if let Some(orchestrator) = &self.orchestrator {
            crate::runtime_wiring::invalidate_all_runtime(orchestrator);
        }
    }

    fn current_workspace(&self) -> Option<String> {
        self.workspace_id.lock().ok().and_then(|guard| guard.clone())
    }

    fn snapshot_for(&self, workspace_id: Option<&str>) -> HostResult {
        Ok(Some(self.catalog.snapshot(workspace_id)?))
    }

    fn snapshot(&self) -> HostResult {
        let workspace_id = self.current_workspace();
        self.snapshot_for(workspace_id.as_deref())
    }

    fn workspace_has_config(&self, workspace_id: &str) -> bool {
        let scope = just_catalog::Scope::Workspace(workspace_id.to_string());
        if let Ok(overrides) = self.catalog.store().list_scope_overrides()
            && overrides.iter().any(|record| record.scope == scope)
        {
            return true;
        }
        if let Ok(groups) = self.catalog.all_groups()
            && groups.iter().any(|group| group.scope() == &scope)
        {
            return true;
        }
        if let Ok(servers) = self.catalog.list_mcp_servers(Some(workspace_id))
            && servers.iter().any(|record| record.scope == scope)
        {
            return true;
        }
        false
    }

    /// 后台选择并导入技能到应用技能库（模态文件框不能在 UI 线程同步打开）。
    fn spawn_import(&self) -> HostResult {
        let hwnd = self.window_handle.lock().ok().and_then(|guard| *guard).unwrap_or(0);
        let catalog = self.catalog.clone();
        let orchestrator = self.orchestrator.clone();
        let workspace_id = self.current_workspace();
        let slot = Arc::clone(&self.async_result);
        let spawned =
            std::thread::Builder::new().name("just-app-catalog-import".to_owned()).spawn(move || {
                let result: HostResult = (|| -> HostResult {
                    let paths = just_desktop::pick_files(hwnd, false).map_err(|err| {
                        just_catalog::ServiceError::internal(format!("选择技能文件失败：{err}"))
                    })?;
                    let Some(path) = paths.first() else {
                        return Ok(None);
                    };
                    let lower = path.to_string_lossy().to_ascii_lowercase();
                    if path.is_dir() {
                        catalog.add_skill_directory(path)?;
                    } else if lower.ends_with(".zip") {
                        catalog.add_skill_zip(path)?;
                    } else if lower.ends_with(".md") || lower.ends_with(".markdown") {
                        catalog.add_skill_markdown(path)?;
                    } else {
                        return Err(just_catalog::ServiceError::invalid_input(
                            "仅支持导入技能目录、技能说明文档或压缩包",
                        ));
                    }
                    catalog.discover_skills(workspace_id.as_deref())?;
                    if let Some(orchestrator) = &orchestrator {
                        crate::runtime_wiring::invalidate_all_runtime(orchestrator);
                    }
                    Ok(Some(catalog.snapshot(workspace_id.as_deref())?))
                })();
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(PendingCatalogResult {
                        workspace_id,
                        result,
                        notice: "已导入技能并刷新目录".to_owned(),
                        failure_label: "导入技能失败",
                        toast: Some("已导入技能".to_owned()),
                    });
                }
            });
        match spawned {
            Ok(_) => Ok(None),
            Err(err) => Err(just_catalog::ServiceError::unavailable(format!("无法启动技能导入线程：{err}"))),
        }
    }

    /// 后台真实探测 MCP（测试连接 / 重启），避免 20 秒超时阻塞 UI 线程。
    fn spawn_connection_probe(&self, capability_id: &str, restart: bool) -> HostResult {
        let catalog = self.catalog.clone();
        let workspace_id = self.current_workspace();
        let slot = Arc::clone(&self.async_result);
        let capability_id = capability_id.to_string();
        let spawned =
            std::thread::Builder::new().name("just-app-catalog-mcp-probe".to_owned()).spawn(move || {
                let failure_label: &'static str =
                    if restart { "连接器重启失败" } else { "连接器连接测试失败" };
                let attempt = if restart {
                    catalog.restart_mcp_server(&capability_id)
                } else {
                    catalog.test_mcp_connection(&capability_id)
                };
                let (result, notice): (HostResult, String) = match attempt {
                    Ok(status) => {
                        let notice = if let Some(error) = &status.last_error {
                            format!("{failure_label}：{error}")
                        } else {
                            format!(
                                "{} · 已连接 {} 个工具",
                                if restart { "已重启连接器" } else { "连接器测试完成" },
                                status.tool_count
                            )
                        };
                        (catalog.snapshot(workspace_id.as_deref()).map(Some), notice)
                    }
                    Err(error) => {
                        let notice = format!("{failure_label}：{}", error.message());
                        (Err(error), notice)
                    }
                };
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(PendingCatalogResult {
                        workspace_id,
                        result,
                        notice,
                        failure_label,
                        toast: None,
                    });
                }
            });
        match spawned {
            Ok(_) => Ok(None),
            Err(err) => {
                Err(just_catalog::ServiceError::unavailable(format!("无法启动连接器探测线程：{err}")))
            }
        }
    }

    /// 把一个本地路径（.md / 目录 / .zip）安装到目标作用域。
    fn install_path(
        &self,
        source: &std::path::Path,
        scope: &just_catalog::Scope,
    ) -> Result<(), just_catalog::ServiceError> {
        let lower = source.to_string_lossy().to_ascii_lowercase();
        if source.is_dir() {
            self.catalog.install_skill_directory(source, scope)?;
        } else if lower.ends_with(".zip") {
            self.catalog.install_skill_zip(source, scope)?;
        } else if lower.ends_with(".md") || lower.ends_with(".markdown") {
            self.catalog.install_skill_markdown(source, scope)?;
        } else {
            return Err(just_catalog::ServiceError::invalid_input(
                "仅支持导入技能目录、Markdown 技能文件或 zip 压缩包",
            ));
        }
        let workspace = self.current_workspace();
        self.catalog.discover_skills(workspace.as_deref())?;
        self.invalidate_runtime();
        Ok(())
    }
}

fn catalog_scope_label_zh(scope: &just_catalog::Scope) -> String {
    match scope {
        just_catalog::Scope::Global => "全局".to_owned(),
        just_catalog::Scope::Workspace(workspace_id) => format!("工作区 {workspace_id}"),
    }
}

impl CatalogUiHost for AppCatalogHost {
    fn set_capability_enabled_at(
        &self,
        capability_id: &str,
        scope: &just_catalog::Scope,
        enabled: Option<bool>,
    ) -> HostResult {
        self.catalog.set_capability_enabled_at(capability_id, scope, enabled)?;
        self.invalidate_runtime();
        self.snapshot()
    }

    fn set_capability_enabled(
        &self,
        capability_id: &str,
        layer: ToggleLayer,
        enabled: Option<bool>,
    ) -> HostResult {
        let scope = match layer {
            ToggleLayer::Workspace => match self.current_workspace() {
                Some(workspace_id) => just_catalog::Scope::Workspace(workspace_id),
                None => {
                    return Err(just_catalog::ServiceError::invalid_input(
                        "当前没有选中的工作区，不能设置工作区层开关",
                    ));
                }
            },
            ToggleLayer::Global => just_catalog::Scope::Global,
        };
        self.catalog.set_capability_enabled_at(capability_id, &scope, enabled)?;
        self.invalidate_runtime();
        self.snapshot()
    }

    fn set_group_enabled(&self, group_id: &str, enabled: bool) -> HostResult {
        self.catalog.set_group_enabled(group_id, enabled)?;
        self.invalidate_runtime();
        self.snapshot()
    }

    fn create_group(&self, name: &str, scope: just_catalog::Scope) -> HostResult {
        self.catalog.create_group(name, "", scope)?;
        self.invalidate_runtime();
        self.snapshot()
    }

    fn rename_group(&self, group_id: &str, new_name: &str) -> HostResult {
        self.catalog.rename_group(group_id, new_name)?;
        self.invalidate_runtime();
        self.snapshot()
    }

    fn replace_group_members(&self, group_id: &str, capability_ids: Vec<just_catalog::Id>) -> HostResult {
        self.catalog.replace_group_members(group_id, &capability_ids)?;
        self.invalidate_runtime();
        self.snapshot()
    }

    fn delete_group(&self, group_id: &str) -> HostResult {
        self.catalog.delete_group(group_id)?;
        self.invalidate_runtime();
        self.snapshot()
    }

    fn save_mcp_server(&self, server_id: Option<&str>, draft: &just_catalog::McpServerDraft) -> HostResult {
        match server_id {
            Some(id) => {
                self.catalog.update_mcp_server(id, draft.clone())?;
            }
            None => {
                let workspace_id = self.current_workspace();
                self.catalog.add_mcp_server(workspace_id.as_deref(), draft.clone())?;
            }
        }
        self.invalidate_runtime();
        self.snapshot()
    }

    fn save_mcp_server_at(
        &self,
        server_id: Option<&str>,
        draft: &just_catalog::McpServerDraft,
        scope: &just_catalog::Scope,
    ) -> HostResult {
        match server_id {
            Some(id) => {
                self.catalog.update_mcp_server(id, draft.clone())?;
            }
            None => {
                let workspace_id = match scope {
                    just_catalog::Scope::Global => None,
                    just_catalog::Scope::Workspace(workspace_id) => Some(workspace_id.as_str()),
                };
                self.catalog.add_mcp_server(workspace_id, draft.clone())?;
            }
        }
        self.invalidate_runtime();
        self.snapshot()
    }

    fn delete_capability(&self, capability_id: &str) -> HostResult {
        let workspace_id = self.current_workspace();
        let snapshot = self.catalog.snapshot(workspace_id.as_deref())?;
        let Some(item) = snapshot.item(capability_id) else {
            return Err(just_catalog::ServiceError::not_found(format!("找不到目录条目 {capability_id}")));
        };
        match item.kind {
            just_catalog::CapabilityKind::Skill => self.catalog.delete_skill(capability_id)?,
            just_catalog::CapabilityKind::Mcp => self.catalog.delete_mcp_server(capability_id)?,
        }
        self.invalidate_runtime();
        self.snapshot()
    }

    fn delete_skill_with_undo(&self, capability_id: &str) -> Result<DeleteOutcome, ServiceError> {
        let deleted = self.catalog.delete_skill_with_undo(capability_id)?;
        self.invalidate_runtime();
        let snapshot = self.catalog.snapshot(self.current_workspace().as_deref()).ok();
        Ok(DeleteOutcome {
            snapshot,
            undo_token: Some(deleted.token),
            message: Some(format!("已删除技能「{}」，可在提示条中撤销", deleted.name)),
        })
    }

    fn restore_deleted_skill(&self, token: &str) -> HostResult {
        self.catalog.restore_deleted_skill(token)?;
        let workspace = self.current_workspace();
        let _ = self.catalog.discover_skills(workspace.as_deref());
        self.invalidate_runtime();
        self.snapshot()
    }

    fn import_skill(&self) -> HostResult {
        self.spawn_import()
    }

    fn install_skill_from_path(&self, source_path: &str, target_scope: &just_catalog::Scope) -> HostResult {
        self.install_path(std::path::Path::new(source_path), target_scope)?;
        self.snapshot()
    }

    fn pick_and_install_skill(&self, kind: AddSkillKind, target_scope: &just_catalog::Scope) -> HostResult {
        let hwnd = self.window_handle.lock().ok().and_then(|guard| *guard).unwrap_or(0);
        let catalog = self.catalog.clone();
        let orchestrator = self.orchestrator.clone();
        let workspace_id = self.current_workspace();
        let slot = Arc::clone(&self.async_result);
        let scope = target_scope.clone();
        let spawned =
            std::thread::Builder::new().name("just-app-catalog-pick-skill".to_owned()).spawn(move || {
                let result: (HostResult, Option<String>) = (|| -> (HostResult, Option<String>) {
                    let paths = match just_desktop::pick_files(hwnd, false) {
                        Ok(paths) => paths,
                        Err(err) => {
                            return (
                                Err(just_catalog::ServiceError::internal(format!("选择技能来源失败：{err}"))),
                                None,
                            );
                        }
                    };
                    let Some(path) = paths.first() else {
                        return (Ok(None), None);
                    };
                    let lower = path.to_string_lossy().to_ascii_lowercase();
                    let installed = match kind {
                        AddSkillKind::Markdown if lower.ends_with(".md") || lower.ends_with(".markdown") => {
                            catalog.install_skill_markdown(path, &scope).map(|_| ())
                        }
                        AddSkillKind::Zip if lower.ends_with(".zip") => {
                            catalog.install_skill_zip(path, &scope).map(|_| ())
                        }
                        AddSkillKind::Directory if path.is_dir() => {
                            catalog.install_skill_directory(path, &scope).map(|_| ())
                        }
                        _ => Err(just_catalog::ServiceError::invalid_input("所选路径与添加类型不匹配")),
                    };
                    match installed {
                        Ok(()) => {
                            let _ = catalog.discover_skills(workspace_id.as_deref());
                            if let Some(orchestrator) = &orchestrator {
                                crate::runtime_wiring::invalidate_all_runtime(orchestrator);
                            }
                            (
                                catalog.snapshot(workspace_id.as_deref()).map(Some),
                                Some(format!("已添加技能到「{}」", catalog_scope_label_zh(&scope))),
                            )
                        }
                        Err(error) => (Err(error), None),
                    }
                })();
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(PendingCatalogResult {
                        workspace_id,
                        result: result.0,
                        notice: "已添加技能并刷新目录".to_owned(),
                        failure_label: "添加技能失败",
                        toast: result.1,
                    });
                }
            });
        match spawned {
            Ok(_) => Ok(None),
            Err(err) => Err(just_catalog::ServiceError::unavailable(format!("无法启动技能选择线程：{err}"))),
        }
    }

    fn migrate_skills(
        &self,
        requests: &[SkillMigrationRequest],
    ) -> Result<Vec<SkillMigrationOutcome>, ServiceError> {
        let snapshot = self.catalog.snapshot(self.current_workspace().as_deref())?;
        let mut outcomes = Vec::with_capacity(requests.len());
        for request in requests {
            let skill_name = snapshot
                .all_items
                .iter()
                .find(|item| item.id == request.capability_id)
                .map(|item| item.name.clone())
                .unwrap_or_else(|| request.capability_id.clone());
            match self.catalog.migrate_skill(
                &request.capability_id,
                &request.target_scope,
                request.move_source,
            ) {
                Ok(entry) => outcomes.push(SkillMigrationOutcome {
                    skill_name,
                    source_capability_id: request.capability_id.clone(),
                    target_scope: request.target_scope.clone(),
                    ok: true,
                    error: None,
                    new_capability_id: Some(entry.capability_key()),
                }),
                Err(error) => outcomes.push(SkillMigrationOutcome {
                    skill_name,
                    source_capability_id: request.capability_id.clone(),
                    target_scope: request.target_scope.clone(),
                    ok: false,
                    error: Some(error.message().to_owned()),
                    new_capability_id: None,
                }),
            }
        }
        let workspace = self.current_workspace();
        let _ = self.catalog.discover_skills(workspace.as_deref());
        self.invalidate_runtime();
        Ok(outcomes)
    }

    fn test_connection(&self, capability_id: &str) -> HostResult {
        self.spawn_connection_probe(capability_id, false)
    }

    fn test_mcp_draft(
        &self,
        draft: &just_catalog::McpServerDraft,
    ) -> Result<just_catalog::McpConnectionStatus, ServiceError> {
        self.catalog.test_mcp_draft(draft)
    }

    fn restart_server(&self, capability_id: &str) -> HostResult {
        self.spawn_connection_probe(capability_id, true)
    }

    fn set_mcp_tool_enabled(
        &self,
        capability_id: &str,
        scope: &just_catalog::Scope,
        tool_name: &str,
        enabled: Option<bool>,
    ) -> HostResult {
        self.catalog.set_mcp_tool_enabled(capability_id, scope, tool_name, enabled)?;
        self.invalidate_runtime();
        self.snapshot()
    }

    fn mcp_tool_permissions(
        &self,
        capability_id: &str,
        workspace_id: Option<&str>,
    ) -> Result<Vec<just_catalog::ToolPermissionRecord>, ServiceError> {
        self.catalog.mcp_tool_permissions(capability_id, workspace_id)
    }

    fn list_workspaces(&self) -> Vec<CatalogWorkspaceItem> {
        let mut workspaces = self.catalog.store().list_workspaces().unwrap_or_default();
        workspaces.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
        });
        workspaces
            .into_iter()
            .map(|workspace| CatalogWorkspaceItem {
                has_workspace_config: self.workspace_has_config(&workspace.id),
                id: workspace.id,
                name: workspace.display_name,
                path: workspace.path,
                trusted: workspace.trusted,
            })
            .collect()
    }

    fn switch_workspace(&self, workspace_id: Option<String>) -> HostResult {
        if let Ok(mut guard) = self.workspace_id.lock() {
            *guard = workspace_id.clone();
        }
        self.snapshot_for(workspace_id.as_deref())
    }

    fn request_add_workspace(&self) -> HostResult {
        self.add_workspace_requested.store(true, Ordering::SeqCst);
        Ok(None)
    }

    fn refresh(&self, workspace_id: Option<String>) -> HostResult {
        self.catalog.refresh_all()?;
        self.invalidate_runtime();
        self.snapshot_for(workspace_id.as_deref())
    }

    fn set_show_plugin_skills(&self, show: bool) -> HostResult {
        self.catalog.set_show_plugin_skills(show)?;
        self.snapshot()
    }

    fn open_directory(&self, path: &str) {
        let target = std::path::Path::new(path);
        if !target.exists() {
            return;
        }
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("explorer").arg(target).spawn();
        }
        #[cfg(not(windows))]
        {
            let _ = target;
        }
    }

    fn add_skill_root(&self, workspace_id: Option<String>, path: &str) -> HostResult {
        self.catalog.add_skill_root(workspace_id.as_deref(), path)?;
        self.catalog.discover_skills(workspace_id.as_deref())?;
        self.invalidate_runtime();
        self.snapshot_for(workspace_id.as_deref())
    }

    fn remove_skill_root(&self, workspace_id: Option<String>, path: &str) -> HostResult {
        self.catalog.remove_skill_root(workspace_id.as_deref(), path)?;
        self.catalog.discover_skills(workspace_id.as_deref())?;
        self.invalidate_runtime();
        self.snapshot_for(workspace_id.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use just_contracts::{
        ContextCategory as ContractContextCategory, ContextCategoryUsage, Goal, GoalActivation,
        GoalBlockReason, GoalPhase, RewindGhostRound as ContractGhostRound, RewindState, TokenTotals,
        UsagePrecision,
    };

    #[test]
    fn parse_hex_color_returns_opaque_rgb_channels() {
        let color = parse_hex_color("#8A8F98").expect("valid color");
        assert!((color.r - 0x8A as f32 / 255.0).abs() < 1e-6, "r={}", color.r);
        assert!((color.g - 0x8F as f32 / 255.0).abs() < 1e-6, "g={}", color.g);
        assert!((color.b - 0x98 as f32 / 255.0).abs() < 1e-6, "b={}", color.b);
        assert!((color.a - 1.0).abs() < 1e-6, "a={}", color.a);
        // 小写与首尾空白同样接受。
        assert!(parse_hex_color("  #ffffff  ").is_some());
        assert!(parse_hex_color("8A8F98").is_none());
        assert!(parse_hex_color("#8A8F9").is_none());
        assert!(parse_hex_color("#GGGGGG").is_none());
        // 每个内置色板项都能解析且为不透明。
        for hex in WORKSPACE_COLORS {
            let color = parse_hex_color(hex).unwrap_or_else(|| panic!("color {hex}"));
            assert!((color.a - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn catalog_migration_modal_and_keys_are_stable() {
        assert_eq!(AppModalKind::CatalogMigration.title_zh(), "迁移技能与连接器");
        let first = migration_item_key("skill:C:\\skills\\alpha\\SKILL.md");
        let second = migration_item_key("skill:C:\\skills\\alpha\\SKILL.md");
        let other = migration_item_key("mcp:global:docs");
        assert_eq!(first, second);
        assert_ne!(first, other);
        assert!(!first.is_empty() && !other.is_empty());
    }

    #[test]
    fn workspace_collapse_toggle_and_icon_lookup() {
        let mut state = AppUiState::default();
        assert!(!state.is_workspace_collapsed("ws-1"));
        state.toggle_workspace_collapsed("ws-1");
        assert!(state.is_workspace_collapsed("ws-1"));
        assert!(!state.is_workspace_collapsed("ws-2"));
        state.toggle_workspace_collapsed("ws-2");
        assert_eq!(state.collapsed_workspaces, vec!["ws-1".to_owned(), "ws-2".to_owned()]);
        state.toggle_workspace_collapsed("ws-1");
        assert_eq!(state.collapsed_workspaces, vec!["ws-2".to_owned()]);
        assert!(!state.is_workspace_collapsed("ws-1"));

        assert_eq!(workspace_icon_for(Some("palette")), Icon::Palette);
        assert_eq!(workspace_icon_for(Some("plug")), Icon::Plug);
        // 未知名与 None 都回落到默认文件夹图标。
        assert_eq!(workspace_icon_for(Some("not-a-real-icon")), Icon::Folder);
        assert_eq!(workspace_icon_for(None), Icon::Folder);
        // 所有可选图标名唯一，避免选择器出现重复项。
        let mut names: Vec<&str> = WORKSPACE_ICONS.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), WORKSPACE_ICONS.len());
    }

    #[test]
    fn theme_resolution_follows_saved_appearance() {
        let mut snapshot = UiPreferencesSnapshot { appearance: "light".to_owned(), ..Default::default() };
        assert_eq!(resolve_theme_from_preferences(&snapshot, ThemeMode::Dark), ThemeMode::Light);
        snapshot.appearance = "dark".to_owned();
        assert_eq!(resolve_theme_from_preferences(&snapshot, ThemeMode::Light), ThemeMode::Dark);
        snapshot.appearance = "follow_system".to_owned();
        assert_eq!(resolve_theme_from_preferences(&snapshot, ThemeMode::Light), ThemeMode::Light);
        assert_eq!(resolve_theme_from_preferences(&snapshot, ThemeMode::Dark), ThemeMode::Dark);
        assert_eq!(theme_label(ThemeMode::Dark), "深色");
        assert_eq!(theme_label(ThemeMode::Light), "浅色");
    }

    fn meta(id: &str, title: &str, workspace_id: Option<&str>, archived: bool) -> ConversationMeta {
        ConversationMeta {
            id: id.to_owned(),
            workspace_id: workspace_id.map(str::to_owned),
            title: title.to_owned(),
            archived,
            ..ConversationMeta::default()
        }
    }

    #[test]
    fn archived_items_project_only_archived_conversations() {
        let workspaces = vec![Workspace {
            id: "ws-1".to_owned(),
            display_name: "工作区甲".to_owned(),
            ..Workspace::default()
        }];
        let mut done = meta("conv-1", "整理发布清单", Some("ws-1"), true);
        done.last_turn_outcome = Some(TurnOutcome::Completed);
        let empty_title = meta("conv-2", "   ", None, true);
        let failed = meta("conv-3", "失败的回退", Some("ws-missing"), true);
        let active = meta("conv-4", "活跃会话", Some("ws-1"), false);
        let items = build_archived_items(&workspaces, &[done, empty_title, failed, active]);
        assert_eq!(items.len(), 3);
        assert!(items.iter().all(|item| item.id != "conv-4"));
        assert_eq!(items[0].id, "conv-1");
        assert_eq!(items[0].title, "整理发布清单");
        assert_eq!(items[0].workspace_name.as_deref(), Some("工作区甲"));
        assert_eq!(items[0].status_label.as_deref(), Some(TurnOutcome::Completed.label_zh()));
        // 空白标题回落“新对话”；无工作区/工作区缺失不显示工作区名；无终态不显示状态。
        assert_eq!(items[1].title, "新对话");
        assert_eq!(items[1].workspace_name, None);
        assert_eq!(items[1].status_label, None);
        assert_eq!(items[2].workspace_name, None);
    }

    #[test]
    fn context_usage_maps_ratios_categories_and_optional_fields() {
        let usage = ContextUsage {
            conversation_id: "conv-1".to_owned(),
            session_id: Some("sess-1".to_owned()),
            model_name: Some("model".to_owned()),
            context_window: Some(8_000),
            max_output_tokens: Some(1_000),
            used_tokens: Some(4_000),
            remaining_tokens: Some(4_000),
            used_percent: Some(50.0),
            remaining_percent: Some(50.0),
            used_precision: UsagePrecision::Estimated,
            totals: TokenTotals {
                input: Some(100),
                output: Some(20),
                cache_read: Some(30),
                cache_write: Some(5),
                total: Some(155),
            },
            totals_precision: UsagePrecision::Exact,
            cache_hit_rate: Some(0.25),
            turns: 3,
            steps: 7,
            elapsed_ms: Some(1_000),
            tokens_per_second: Some(12.5),
            categories: vec![
                ContextCategoryUsage {
                    category: ContractContextCategory::SystemPrompt,
                    tokens: Some(100),
                    percent_of_window: Some(1.25),
                    percent_of_used: Some(10.0),
                    precision: UsagePrecision::Exact,
                    note_zh: "精确统计".to_owned(),
                },
                ContextCategoryUsage {
                    category: ContractContextCategory::ToolCalls,
                    tokens: Some(50),
                    percent_of_window: None,
                    percent_of_used: Some(5.0),
                    precision: UsagePrecision::Estimated,
                    note_zh: String::new(),
                },
                ContextCategoryUsage {
                    category: ContractContextCategory::Reasoning,
                    tokens: None,
                    percent_of_window: None,
                    percent_of_used: None,
                    precision: UsagePrecision::Unavailable,
                    note_zh: "模型未上报".to_owned(),
                },
                ContextCategoryUsage {
                    category: ContractContextCategory::Other,
                    tokens: Some(1),
                    percent_of_window: None,
                    percent_of_used: None,
                    precision: UsagePrecision::Estimated,
                    note_zh: String::new(),
                },
            ],
            notes: Vec::new(),
            refreshed_at: 42,
        };
        let view = map_context_usage(&usage);
        assert_eq!(view.context_tokens, Some(4_000));
        assert_eq!(view.context_window, Some(8_000));
        assert_eq!(view.remaining_tokens, Some(4_000));
        assert_eq!(view.rounds, Some(3));
        assert_eq!(view.steps, Some(7));
        assert_eq!(view.input_tokens, Some(100));
        assert_eq!(view.output_tokens, Some(20));
        assert_eq!(view.cache_read_tokens, Some(30));
        assert_eq!(view.cache_write_tokens, Some(5));
        assert!((view.percent_used.expect("percent") - 0.5).abs() < 1e-6);
        assert!((view.cache_hit_rate.expect("hit") - 0.25).abs() < 1e-6);
        assert!((view.tokens_per_second.expect("tps") - 12.5).abs() < 1e-6);
        assert!(view.has_data());
        assert_eq!(view.categories.len(), 4);
        assert_eq!(view.categories[0].kind, ContextCategoryKind::Context);
        assert_eq!(view.categories[0].label, ContractContextCategory::SystemPrompt.label_zh());
        assert_eq!(view.categories[0].tokens, Some(100));
        assert!((view.categories[0].percent.expect("category percent") - 0.10).abs() < 1e-6);
        assert_eq!(view.categories[0].precision, ContextPrecision::Exact);
        assert_eq!(view.categories[0].note.as_deref(), Some("精确统计"));
        // 工具调用归入工具组；百分比 0..100 归一为 0..1；空 note 映射为 None。
        assert_eq!(view.categories[1].kind, ContextCategoryKind::Tools);
        assert_eq!(view.categories[1].label, ContractContextCategory::ToolCalls.label_zh());
        assert!((view.categories[1].percent.expect("tool percent") - 0.05).abs() < 1e-6);
        assert_eq!(view.categories[1].precision, ContextPrecision::Estimated);
        assert_eq!(view.categories[1].note, None);
        // 不可用分类保留条目但 token/百分比为 None。
        assert_eq!(view.categories[2].kind, ContextCategoryKind::Output);
        assert_eq!(view.categories[2].tokens, None);
        assert_eq!(view.categories[2].percent, None);
        assert_eq!(view.categories[2].precision, ContextPrecision::Unavailable);
        assert_eq!(view.categories[2].note.as_deref(), Some("模型未上报"));
        assert_eq!(view.categories[3].kind, ContextCategoryKind::Other("other".to_owned()));

        // 全 None 的用量快照：保持未知，不伪造 0。
        let unknown = ContextUsage {
            used_tokens: None,
            used_percent: None,
            context_window: None,
            remaining_tokens: None,
            tokens_per_second: None,
            cache_hit_rate: None,
            turns: 0,
            steps: 0,
            categories: Vec::new(),
            totals: TokenTotals::default(),
            ..usage
        };
        let view = map_context_usage(&unknown);
        assert_eq!(view.percent_used, None);
        assert_eq!(view.context_tokens, None);
        assert_eq!(view.context_window, None);
        assert_eq!(view.remaining_tokens, None);
        assert_eq!(view.tokens_per_second, None);
        // 轮次/步数是已知计数（0），token 仍保持未知而不是伪造 0。
        assert_eq!(view.rounds, Some(0));
        assert_eq!(view.steps, Some(0));
        assert!(view.categories.is_empty());
    }

    fn goal_fixture(
        phase: GoalPhase,
        blocked: Option<&str>,
        last_error: Option<&str>,
        rounds: u32,
        max: u32,
    ) -> GoalView {
        GoalView {
            goal: Goal {
                id: "goal-1".to_owned(),
                conversation_id: "conv-1".to_owned(),
                objective: "完成集成验收".to_owned(),
                phase,
                revision: 4,
                rounds_started: rounds,
                max_rounds: max,
                blocked_reason: blocked.map(|message| GoalBlockReason {
                    code: "round-limit".to_owned(),
                    message: message.to_owned(),
                }),
                last_error: last_error.map(str::to_owned),
                stop_reason: None,
                created_at: 1,
                updated_at: 2,
            },
            activation: GoalActivation::Disarmed,
            remaining_rounds: max.saturating_sub(rounds),
            can_resume: false,
        }
    }

    #[test]
    fn goal_state_maps_phase_rounds_and_error_priority() {
        let blocked =
            map_goal_state(&goal_fixture(GoalPhase::Blocked, Some("达到轮次上限"), Some("最近错误"), 3, 8));
        assert_eq!(blocked.text, "完成集成验收");
        assert_eq!(blocked.phase, GoalPhaseUi::Blocked);
        assert_eq!(blocked.used_rounds, 3);
        assert_eq!(blocked.max_rounds, 8);
        assert_eq!(blocked.rounds_label(), "轮次 3/8");
        // 阻塞原因优先于最近错误。
        assert_eq!(blocked.error.as_deref(), Some("达到轮次上限"));

        let active = map_goal_state(&goal_fixture(GoalPhase::Active, None, Some("最近错误"), 1, 32));
        assert_eq!(active.phase, GoalPhaseUi::Active);
        assert_eq!(active.error.as_deref(), Some("最近错误"));
        let paused = map_goal_state(&goal_fixture(GoalPhase::Paused, None, None, 0, 4));
        assert_eq!(paused.phase, GoalPhaseUi::Paused);
        assert_eq!(paused.error, None);
        let complete = map_goal_state(&goal_fixture(GoalPhase::Complete, None, None, 4, 4));
        assert_eq!(complete.phase, GoalPhaseUi::Complete);
        assert_eq!(complete.rounds_label(), "轮次 4/4");
    }

    #[test]
    fn rewind_state_maps_reverted_entries_and_ghost_rounds() {
        let state = RewindState {
            reverted_entry_ids: vec!["u1".to_owned(), "a2".to_owned()],
            ghost_rounds: vec![ContractGhostRound {
                round_index: 1,
                entry_id: "u1".to_owned(),
                step_count: 3,
            }],
            marker_count: 1,
            full_history_available: true,
        };
        let view = map_rewind_state(&state);
        assert_eq!(
            view,
            RewindStateView {
                reverted_entry_ids: vec!["u1".to_owned(), "a2".to_owned()],
                ghost_rounds: vec![RewindGhostRound {
                    round_index: 1,
                    entry_id: "u1".to_owned(),
                    step_count: 3,
                }],
            }
        );
        let empty = map_rewind_state(&RewindState::default());
        assert!(empty.reverted_entry_ids.is_empty());
        assert!(empty.ghost_rounds.is_empty());
    }

    #[test]
    fn hooks_host_invalidates_cached_runtime_on_ts_extension_trust_and_toggle() {
        use just_hooks::{HookCommandRequest, HookCommandResult, HookCommandRunner};
        use just_runtime::{
            EmptyCatalogPort, HookRuntime, MemoryKeyValueStore, NotificationQueue, NullHookEventSink,
            OrchestratorSessionPort, RuntimeHostConfig, TsExtensionManager,
        };

        struct NoopRunner;
        impl HookCommandRunner for NoopRunner {
            fn run(&self, _request: &HookCommandRequest) -> Result<HookCommandResult, String> {
                Err("unused in TS invalidation test".to_owned())
            }
        }

        let temp = tempfile::tempdir().expect("tempdir");
        let data_dir = temp.path().join("data");
        let workspace_dir = temp.path().join("workspace");
        let plugins_dir = temp.path().join("plugins");
        let user_dir = temp.path().join("user-agent");
        let extensions_dir = user_dir.join("extensions");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&workspace_dir).unwrap();
        fs::create_dir_all(&plugins_dir).unwrap();
        fs::create_dir_all(&extensions_dir).unwrap();
        let ts_path = extensions_dir.join("demo.ts");
        fs::write(&ts_path, "export default function demo() {}\n").unwrap();
        let ts_path_normalized = just_hooks::normalize_absolute_path(&ts_path);

        let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).unwrap();
        let settings = SettingsService::new(store.clone());
        let supervisor = KernelSupervisor::new(store.clone(), settings.clone(), &data_dir);
        let orchestrator = SessionOrchestrator::new_native(store, settings, supervisor);
        let workspace = orchestrator
            .store()
            .create_workspace(workspace_dir.to_string_lossy().as_ref(), "扩展缓存失效测试", true)
            .expect("workspace");
        let conversation =
            orchestrator.create_conversation(Some(&workspace.id), "扩展会话").expect("conversation").id;

        let kv = Arc::new(MemoryKeyValueStore::new());
        let notifications = Arc::new(NotificationQueue::new());
        let hooks = Arc::new(HookRuntime::new(
            Arc::new(NoopRunner),
            kv.clone(),
            &data_dir,
            Arc::new(NullHookEventSink),
            notifications.clone(),
        ));
        let ts_extensions =
            Arc::new(TsExtensionManager::new(kv.clone(), &plugins_dir).with_user_agent_dir(&user_dir));
        let extension = runtime_wiring::resolve_runtime_extension().expect("runtime extension");
        let config = RuntimeHostConfig::new(&data_dir, extension).with_plugins_dir(&plugins_dir);
        let host = Arc::new(RuntimeHost::new(
            config,
            Arc::new(OrchestratorSessionPort::new(orchestrator.clone())),
            Arc::new(EmptyCatalogPort),
            kv,
            hooks,
            ts_extensions,
            notifications,
        ));
        host.set_bridge_endpoint("http://127.0.0.1:1", "test-token");
        orchestrator.set_runtime_provider(host.clone());

        // Populate the orchestrator base cache before the extension is trusted.
        let initial = orchestrator.conversation_runtime_options(&conversation).expect("initial options");
        assert!(
            !initial.extensions.iter().any(|path| path == &ts_path_normalized),
            "untrusted TS extension must not be loaded initially: {:?}",
            initial.extensions
        );

        let adapter = AppHooksHost {
            host: host.clone(),
            workspace: Some(workspace.clone()),
            orchestrator: orchestrator.clone(),
        };
        let entry = host
            .ts_extensions()
            .scan(None)
            .entries
            .into_iter()
            .find(|entry| entry.path == ts_path_normalized)
            .expect("scanned TS extension");
        adapter.trust_extension(&entry.id).expect("trust extension");
        let after_trust = orchestrator.conversation_runtime_options(&conversation).expect("after trust");
        assert!(
            after_trust.extensions.iter().any(|path| path == &ts_path_normalized),
            "trust must invalidate cached base options and include -e path: {:?}",
            after_trust.extensions
        );

        adapter.set_extension_enabled(&entry.id, false).expect("disable extension");
        let after_disable = orchestrator.conversation_runtime_options(&conversation).expect("after disable");
        assert!(
            !after_disable.extensions.iter().any(|path| path == &ts_path_normalized),
            "disable must invalidate cached base options: {:?}",
            after_disable.extensions
        );

        adapter.set_extension_enabled(&entry.id, true).expect("enable extension");
        let after_enable = orchestrator.conversation_runtime_options(&conversation).expect("after enable");
        assert!(
            after_enable.extensions.iter().any(|path| path == &ts_path_normalized),
            "enable must invalidate cached base options: {:?}",
            after_enable.extensions
        );

        // A newly discovered extension is untrusted; trust_all must invalidate the cached base options.
        let second_path = extensions_dir.join("second.ts");
        fs::write(&second_path, "export default function second() {}\n").unwrap();
        let second_path_normalized = just_hooks::normalize_absolute_path(&second_path);
        assert!(
            host.ts_extensions().scan(None).entries.iter().any(|entry| entry.path == second_path_normalized),
            "second TS extension must be discovered"
        );
        let cached = orchestrator.conversation_runtime_options(&conversation).expect("cached options");
        assert!(!cached.extensions.iter().any(|path| path == &second_path_normalized));
        adapter.trust_all_extensions().expect("trust all extensions");
        let after_trust_all =
            orchestrator.conversation_runtime_options(&conversation).expect("after trust all");
        assert!(
            after_trust_all.extensions.iter().any(|path| path == &second_path_normalized),
            "trust_all must invalidate cached base options: {:?}",
            after_trust_all.extensions
        );
        assert!(after_trust_all.extensions.iter().any(|path| path == &ts_path_normalized));
    }
}
