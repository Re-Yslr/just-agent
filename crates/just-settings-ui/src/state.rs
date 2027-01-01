//! SettingsPage 的状态机与服务调用（纯逻辑核心，不依赖窗口/GPU 即可单测）。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{AppContext, Context, Entity, ScrollAnchor, ScrollHandle, Window};
use just_contracts::{
    Id, ModelSpec, PI_DEFAULT_PROMPT_PRESET_ID, PermissionPreset, PromptPreset, ProviderApi, ProviderProfile,
    ServiceError, ServiceResult, Workspace,
};
use just_settings::{
    ModelInput, PromptPresetPreview, SettingsService, preview_prompt_preset_value, prompt_mode_label_zh,
    provider_api_label_zh, validate_base_url,
};
use just_ui::theme::ThemeMode;

use crate::extension::{BUILTIN_SLOTS, SettingsExtensionView, builtin_slot};
use crate::probe::LayoutProbe;
use crate::search::{
    SettingsSearchItem, SettingsSearchResult, anchors, builtin_search_items, group_search_results,
    search_settings,
};
use crate::text_input::SettingsTextInput;
use crate::types::{
    AppearanceMode, ArchivedConversationAction, ArchivedConversationItem, ConfigSubpage, Density, FontSize,
    Language, NotificationEventKind, NotificationSound, NotificationTiming, NotificationUiPreferences,
    PersonalizationPreferences, SETTINGS_VIEW_ID, SIGNATURE_MAX_CHARS, SendModeUi, SettingsAboutInfo,
    SettingsSection, SettingsToast, SettingsUiPreferences, StartupBehavior,
};
use crate::validation::{ModelDraft, PromptDraft, ProviderDraft, unique_copy_name};

/// 宿主持久化通用/外观/个性化/通知偏好时的回调；返回错误会在页内联显示并保留旧值。
///
/// JA-29 起回调携带 [SettingsUiPreferences] 的全部新增字段（`personalization`、`notifications`、
/// `general.default_send_mode`、`appearance.timeline_default_expanded`）。
pub type PreferencesChangedCallback = Arc<dyn Fn(&SettingsUiPreferences) -> ServiceResult<()> + Send + Sync>;

/// 通知「试听」回调：宿主按事件可选音效与全局音量（0–100）播放内置音效。
///
/// 本 crate 不直接依赖 just-desktop、不自行播放音频；未注入时试听返回中文内联错误且不 panic。
pub type NotificationPreviewCallback =
    Arc<dyn Fn(NotificationEventKind, NotificationSound, f32) + Send + Sync>;

/// 个性签名保存回调（可选）：设置后 `save_signature` 只调用该回调，不再重复调用偏好回调。
///
/// 未设置时签名经 [PreferencesChangedCallback] 随 `personalization.signature` 一起持久化。
pub type SignatureChangedCallback = Arc<dyn Fn(&str) -> ServiceResult<()> + Send + Sync>;

/// 已归档对话动作回调：宿主执行打开/取消归档/删除并负责刷新列表。
///
/// 返回 `Ok(())` 表示宿主已完成该动作；返回 `Err` 时页面内联显示中文错误。
/// 删除动作只会在页面内二次确认后回调。
pub type ArchivedConversationActionCallback =
    Arc<dyn Fn(ArchivedConversationAction, &ArchivedConversationItem) -> ServiceResult<()> + Send + Sync>;

/// 宿主提供的提供商模型拉取回调（参数：Base URL、API 类型、临时 API Key）。
///
/// 设置页本身不发起网络请求；宿主接入回调后，“测试连接”和“获取模型列表”才能工作。
pub type ProviderModelsCallback =
    Arc<dyn Fn(&str, ProviderApi, &str) -> Result<Vec<String>, String> + Send + Sync>;

/// 提供商编辑状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderEditor {
    /// 正在编辑的提供商 id；None 表示新建。
    pub editing_provider_id: Option<Id>,
    /// 可编辑草稿（不持久化明文 API key）。
    pub draft: ProviderDraft,
    /// 本次测试临时输入的 API Key；不写入设置、不进入快照。
    pub api_key: String,
    /// 弹窗中直接填写的模型 ID（可用逗号分隔多个）。
    pub model_id: String,
    /// 获取到的可选模型 ID。
    pub fetched_models: Vec<String>,
    /// 已勾选要随提供商一起添加的模型 ID。
    pub selected_models: Vec<String>,
    /// 最近一次连接测试/拉取模型是否成功。
    pub probe_ok: Option<bool>,
    /// 最近一次连接测试/拉取模型的结果说明。
    pub probe_message: Option<String>,
    /// 正在后台测试连接/获取模型列表；为 true 时按钮显示进行中并禁用重复点击。
    pub probe_in_progress: bool,
}

/// 当前分类变化回调（导航点击或搜索跳转触发）。
pub type SectionChangedCallback = Arc<dyn Fn(SettingsSection) + Send + Sync>;

/// 关闭/返回主界面的回调（可选；未设置时不渲染关闭按钮）。
pub type CloseCallback = Arc<dyn Fn() + Send + Sync>;

/// 模型编辑状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelEditor {
    /// 所属提供商 id（创建/编辑期间固定）。
    pub provider_id: Id,
    /// 正在编辑的模型本地 id；None 表示新建。
    pub editing_model_id: Option<Id>,
    /// 可编辑草稿。
    pub draft: ModelDraft,
}

/// 提示词预设编辑状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptEditor {
    /// 正在编辑的预设 id；None 表示新建或复制。
    pub editing_preset_id: Option<Id>,
    /// 是否是从已有预设复制而来（仅影响标题文案）。
    pub is_copy: bool,
    /// 可编辑草稿。
    pub draft: PromptDraft,
}

/// 需要确认的破坏性/高风险动作（模态确认框内容）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    /// 删除提供商（级联模型与设置引用）。
    DeleteProvider {
        /// 提供商 id。
        id: Id,
        /// 提供商名称（用于文案）。
        name: String,
    },
    /// 删除模型。
    DeleteModel {
        /// 模型本地 id。
        id: Id,
        /// 模型名称。
        name: String,
    },
    /// 删除提示词预设。
    DeletePrompt {
        /// 预设 id。
        id: Id,
        /// 预设名称。
        name: String,
    },
    /// 切换全局默认权限到完全访问。
    SelectFullAccess,
    /// 删除已归档对话（仅二次确认后回调宿主执行）。
    DeleteArchivedConversation {
        /// 对话 id。
        id: Id,
        /// 对话标题（用于文案）。
        title: String,
    },
    /// 批量删除选中的已归档对话（仅二次确认后回调宿主执行）。
    DeleteArchivedConversations {
        /// 选中的对话 id 列表。
        ids: Vec<Id>,
    },
}

impl ConfirmAction {
    /// 确认框标题。
    pub fn title_zh(&self) -> &'static str {
        match self {
            Self::DeleteProvider { .. } => "删除提供商",
            Self::DeleteModel { .. } => "删除模型",
            Self::DeletePrompt { .. } => "删除提示词预设",
            Self::SelectFullAccess => "切换到完全访问？",
            Self::DeleteArchivedConversation { .. } => "删除已归档对话",
            Self::DeleteArchivedConversations { .. } => "批量删除已归档对话",
        }
    }

    /// 确认框说明；强调影响范围与不可撤销性。
    pub fn description_zh(&self) -> String {
        match self {
            Self::DeleteProvider { name, .. } => format!(
                "将删除提供商「{name}」及其全部模型，并清理默认模型、允许列表与提示词中不再有效的引用。此操作不可撤销。"
            ),
            Self::DeleteModel { name, .. } => format!(
                "将删除模型「{name}」，并清理默认模型、允许列表与对话中不再有效的引用。此操作不可撤销。"
            ),
            Self::DeletePrompt { name, .. } => format!(
                "将删除提示词预设「{name}」，并清理引用它的全局/工作区默认设置与对话引用。此操作不可撤销。"
            ),
            Self::SelectFullAccess => {
                "完全访问允许代理读写任意文件、执行命令并访问网络，而且默认不再询问。此更改只影响之后创建的会话，不会追溯修改已有会话；请仅在信任当前任务时选择。".to_owned()
            }
            Self::DeleteArchivedConversation { title, .. } => format!(
                "将从已归档列表中永久删除对话「{title}」及其消息记录，此操作不可撤销。"
            ),
            Self::DeleteArchivedConversations { ids } => format!(
                "将从已归档列表中永久删除选中的 {} 个对话及其消息记录，此操作不可撤销。",
                ids.len()
            ),
        }
    }

    /// 确认按钮文字。
    pub fn confirm_label_zh(&self) -> &'static str {
        match self {
            Self::DeleteProvider { .. } | Self::DeleteModel { .. } | Self::DeletePrompt { .. } => "确认删除",
            Self::SelectFullAccess => "仍要切换为完全访问",
            Self::DeleteArchivedConversation { .. } => "永久删除对话",
            Self::DeleteArchivedConversations { ids } => {
                if ids.len() == 1 {
                    "永久删除对话"
                } else {
                    "永久删除所选对话"
                }
            }
        }
    }
}

/// Codex 式整窗设置页面组件（可嵌入 GPUI 视图）。
///
/// 页面状态全部来自 SettingsService、构造参数与回调；不使用全局单例、不直接发网络请求、
/// 不存储或回显明文 API key。与 GPUI 实体相关的文本输入框延迟到渲染时创建；纯状态方法可在无窗口测试中调用。
pub struct SettingsPage {
    pub(crate) service: SettingsService,
    pub(crate) theme: ThemeMode,
    pub(crate) system_theme: ThemeMode,
    pub(crate) active_section: SettingsSection,
    pub(crate) config_subpage: ConfigSubpage,
    pub(crate) preferences: SettingsUiPreferences,
    pub(crate) on_preferences_changed: Option<PreferencesChangedCallback>,
    pub(crate) on_section_changed: Option<SectionChangedCallback>,
    pub(crate) on_close: Option<CloseCallback>,
    pub(crate) on_preview_sound: Option<NotificationPreviewCallback>,
    pub(crate) on_signature_changed: Option<SignatureChangedCallback>,
    pub(crate) on_archived_action: Option<ArchivedConversationActionCallback>,
    pub(crate) on_provider_models: Option<ProviderModelsCallback>,
    pub(crate) signature_draft: String,
    pub(crate) archived_conversations: Vec<ArchivedConversationItem>,
    pub(crate) archived_selected: HashSet<String>,
    pub(crate) about: SettingsAboutInfo,

    pub(crate) providers: Vec<ProviderProfile>,
    pub(crate) models: Vec<ModelSpec>,
    pub(crate) presets: Vec<PromptPreset>,
    pub(crate) global_default_model: Option<Id>,
    pub(crate) title_default_model: Option<Id>,
    pub(crate) timeline_summary_default_model: Option<Id>,
    pub(crate) global_allowlist: Option<Vec<Id>>,
    pub(crate) global_default_prompt: Option<Id>,
    pub(crate) workspace_default_prompts: HashMap<Id, Option<Id>>,
    pub(crate) default_permission: PermissionPreset,
    pub(crate) workspaces: Vec<Workspace>,
    pub(crate) workspace_allowlists: HashMap<Id, Option<Vec<Id>>>,
    // --- 子代理设置（settings.subagents.* / settings.models.subagent_default） ---
    pub(crate) subagents_enabled: bool,
    pub(crate) subagent_default_model: Option<String>,
    pub(crate) subagent_default_thinking: Option<String>,
    pub(crate) subagents_max_depth: u8,
    pub(crate) subagents_max_concurrent: u8,

    pub(crate) search_query: String,
    pub(crate) highlighted_anchor: Option<String>,
    pub(crate) toast: Option<SettingsToast>,
    pub(crate) load_error: Option<String>,
    pub(crate) section_error: Option<String>,
    pub(crate) form_error: Option<String>,

    pub(crate) provider_editor: Option<ProviderEditor>,
    pub(crate) model_editor: Option<ModelEditor>,
    pub(crate) prompt_editor: Option<PromptEditor>,
    pub(crate) confirm: Option<ConfirmAction>,
    pub(crate) selected_prompt_id: Option<Id>,
    pub(crate) extensions: Vec<SettingsExtensionView>,
    pub(crate) inputs: HashMap<String, Entity<SettingsTextInput>>,
    pub(crate) content_scroll: ScrollHandle,
    pub(crate) search_scroll: ScrollHandle,
    pub(crate) nav_scroll: ScrollHandle,
    pub(crate) content_anchors: RefCell<HashMap<String, ScrollAnchor>>,
    pub(crate) pending_scroll_anchor: Option<String>,
    pub(crate) pending_nav_scroll: Option<SettingsSection>,
    pub(crate) layout_probe: Option<LayoutProbe>,
    /// Monotonic key for short section / anchor-highlight transitions. It changes only on
    /// navigation or search-panel entry, never on ordinary typing or business state edits.
    pub(crate) motion_epoch: u64,
}

impl SettingsPage {
    /// 基于已打开存储的 SettingsService 创建设置页；立即读取一次快照。
    /// 读取失败会记录到 load_error 供页内联显示，不 panic。
    pub fn new(service: SettingsService) -> Self {
        let mut page = Self {
            service,
            theme: ThemeMode::Dark,
            system_theme: ThemeMode::Dark,
            active_section: SettingsSection::General,
            config_subpage: ConfigSubpage::default(),
            preferences: SettingsUiPreferences::default(),
            on_preferences_changed: None,
            on_section_changed: None,
            on_close: None,
            on_preview_sound: None,
            on_signature_changed: None,
            on_archived_action: None,
            on_provider_models: None,
            signature_draft: String::new(),
            archived_conversations: Vec::new(),
            archived_selected: HashSet::new(),
            about: SettingsAboutInfo::default(),
            providers: Vec::new(),
            models: Vec::new(),
            presets: Vec::new(),
            global_default_model: None,
            title_default_model: None,
            timeline_summary_default_model: None,
            global_allowlist: None,
            global_default_prompt: None,
            workspace_default_prompts: HashMap::new(),
            default_permission: PermissionPreset::default(),
            workspaces: Vec::new(),
            workspace_allowlists: HashMap::new(),
            subagents_enabled: true,
            subagent_default_model: None,
            subagent_default_thinking: None,
            subagents_max_depth: 1,
            subagents_max_concurrent: 8,
            search_query: String::new(),
            highlighted_anchor: None,
            toast: None,
            load_error: None,
            section_error: None,
            form_error: None,
            provider_editor: None,
            model_editor: None,
            prompt_editor: None,
            confirm: None,
            selected_prompt_id: None,
            extensions: Vec::new(),
            inputs: HashMap::new(),
            content_scroll: ScrollHandle::new(),
            search_scroll: ScrollHandle::new(),
            nav_scroll: ScrollHandle::new(),
            content_anchors: RefCell::new(HashMap::new()),
            pending_scroll_anchor: None,
            pending_nav_scroll: None,
            layout_probe: None,
            motion_epoch: 0,
        };
        let _ = page.reload();
        page
    }

    /// 设置初始/当前主题（构建器）。
    pub fn with_theme(mut self, theme: ThemeMode) -> Self {
        self.theme = theme;
        self.system_theme = theme;
        self
    }

    /// 设置宿主提供的系统主题（构建器）；仅当外观模式为跟随系统时影响当前主题。
    pub fn with_system_theme(mut self, system_theme: ThemeMode) -> Self {
        self.system_theme = system_theme;
        if self.preferences.appearance.mode == AppearanceMode::FollowSystem {
            self.theme = self.system_theme;
        }
        self
    }

    /// 设置初始通用/外观偏好（构建器；偏好由调用方参数传入而非全局单例）。
    pub fn with_preferences(mut self, preferences: SettingsUiPreferences) -> Self {
        let mut preferences = preferences;
        preferences.notifications = preferences.notifications.with_clamped_volume();
        self.signature_draft = preferences.personalization.signature.clone();
        self.preferences = preferences;
        self
    }

    /// 设置初始「配置」子页（构建器；仅在进入「配置」时生效，默认打开第一个子页）。
    pub fn with_config_subpage(mut self, subpage: ConfigSubpage) -> Self {
        self.config_subpage = subpage;
        self
    }

    /// 注入已归档对话列表（构建器；宿主从后端快照读取后传入，本页不访问存储）。
    pub fn with_archived_conversations(mut self, items: Vec<ArchivedConversationItem>) -> Self {
        self.archived_conversations = items;
        self
    }

    /// 注入已归档对话动作回调（打开/取消归档/删除由宿主执行并刷新列表）。
    pub fn with_on_archived_action(mut self, callback: ArchivedConversationActionCallback) -> Self {
        self.on_archived_action = Some(callback);
        self
    }

    /// 注入提供商模型拉取回调（测试连接 / 获取模型列表由宿主执行真实网络请求）。
    pub fn with_on_provider_models(mut self, callback: ProviderModelsCallback) -> Self {
        self.on_provider_models = Some(callback);
        self
    }

    /// 注入通知「试听」回调（参数：事件、内置音效、全局音量 0–100）。
    pub fn with_on_preview_sound(mut self, callback: NotificationPreviewCallback) -> Self {
        self.on_preview_sound = Some(callback);
        self
    }

    /// 注入个性签名保存回调（设置后签名保存只调用该回调；未设置时走偏好回调）。
    pub fn with_on_signature_changed(mut self, callback: SignatureChangedCallback) -> Self {
        self.on_signature_changed = Some(callback);
        self
    }

    /// 覆盖关于页信息（构建器）。
    pub fn with_about(mut self, about: SettingsAboutInfo) -> Self {
        self.about = about;
        self
    }

    /// 注入偏好持久化回调。
    pub fn with_on_preferences_changed(mut self, callback: PreferencesChangedCallback) -> Self {
        self.on_preferences_changed = Some(callback);
        self
    }

    /// 注入分类切换回调。
    pub fn with_on_section_changed(mut self, callback: SectionChangedCallback) -> Self {
        self.on_section_changed = Some(callback);
        self
    }

    /// 注入关闭/返回回调。
    pub fn with_on_close(mut self, callback: CloseCallback) -> Self {
        self.on_close = Some(callback);
        self
    }

    /// 安装可选布局探针（仅用于真实 headless 布局验证程序）。
    pub fn with_layout_probe(mut self, probe: LayoutProbe) -> Self {
        self.layout_probe = Some(probe);
        self
    }

    /// 固定 GPUI 视图 id。
    pub fn view_id(&self) -> &'static str {
        SETTINGS_VIEW_ID
    }

    /// 底层只读服务引用。
    pub fn service(&self) -> &SettingsService {
        &self.service
    }

    /// 当前主题模式。
    pub fn theme_mode(&self) -> ThemeMode {
        self.theme
    }

    /// 宿主提供的系统主题（跟随系统时用于解析实际主题）。
    pub fn system_theme(&self) -> ThemeMode {
        self.system_theme
    }

    /// 当前分类（始终是 `SettingsSection::ALL` 中的新分类；旧变体传入会被归一化）。
    pub fn active_section(&self) -> SettingsSection {
        self.active_section
    }

    /// 当前「配置」子页（仅 `active_section() == SettingsSection::Config` 时有意义）。
    pub fn config_subpage(&self) -> ConfigSubpage {
        self.config_subpage
    }

    /// 切换「配置」子页（若当前不在「配置」则同时进入「配置」并触发分类回调）。
    pub fn set_config_subpage(&mut self, subpage: ConfigSubpage) {
        let section_changed = self.active_section != SettingsSection::Config;
        let subpage_changed = self.config_subpage != subpage;
        if !section_changed && !subpage_changed {
            return;
        }
        self.active_section = SettingsSection::Config;
        self.config_subpage = subpage;
        self.motion_epoch = self.motion_epoch.wrapping_add(1);
        self.highlighted_anchor = None;
        self.section_error = None;
        self.form_error = None;
        self.provider_editor = None;
        self.model_editor = None;
        self.prompt_editor = None;
        self.confirm = None;
        self.pending_scroll_anchor = None;
        self.pending_nav_scroll = Some(SettingsSection::Config);
        if section_changed {
            if let Some(callback) = self.on_section_changed.as_ref() {
                callback(SettingsSection::Config);
            }
        }
    }

    /// 宿主传入的已归档对话列表（本页不读 store）。
    pub fn archived_conversations(&self) -> &[ArchivedConversationItem] {
        &self.archived_conversations
    }

    /// 更新已归档对话列表（宿主在动作后或快照刷新时调用）。
    pub fn set_archived_conversations(&mut self, items: Vec<ArchivedConversationItem>) {
        let valid: HashSet<String> = items.iter().map(|item| item.id.clone()).collect();
        self.archived_selected.retain(|id| valid.contains(id));
        self.archived_conversations = items;
    }

    /// 切换一个已归档对话的勾选状态。
    pub fn toggle_archived_selected(&mut self, conversation_id: &str) {
        if !self.archived_selected.remove(conversation_id)
            && self.archived_conversations.iter().any(|item| item.id == conversation_id)
        {
            self.archived_selected.insert(conversation_id.to_owned());
        }
    }

    /// 当前已勾选的已归档对话数量。
    pub fn archived_selected_count(&self) -> usize {
        self.archived_selected.len()
    }

    /// 是否已勾选全部已归档对话（空列表不算全选）。
    pub fn all_archived_selected(&self) -> bool {
        !self.archived_conversations.is_empty()
            && self.archived_conversations.iter().all(|item| self.archived_selected.contains(&item.id))
    }

    /// 全选/取消全选已归档对话。
    pub fn set_all_archived_selected(&mut self, selected: bool) {
        self.archived_selected.clear();
        if selected {
            self.archived_selected = self.archived_conversations.iter().map(|item| item.id.clone()).collect();
        }
    }

    /// 批量删除选中的已归档对话：先进入二次确认，确认后逐项回调宿主。
    pub fn request_delete_selected_archived(&mut self) -> ServiceResult<()> {
        self.section_error = None;
        let ids: Vec<Id> = self
            .archived_conversations
            .iter()
            .filter(|item| self.archived_selected.contains(&item.id))
            .map(|item| item.id.clone())
            .collect();
        if ids.is_empty() {
            return self.fail_section(ServiceError::invalid_input("请先勾选要删除的已归档对话"));
        }
        if self.on_archived_action.is_none() {
            return self.fail_section(ServiceError::unavailable("宿主尚未接入已归档对话操作"));
        }
        self.confirm = Some(ConfirmAction::DeleteArchivedConversations { ids });
        self.form_error = None;
        Ok(())
    }

    /// 当前个性签名草稿（输入框正在编辑/已保存的文本）。
    pub fn signature_draft(&self) -> &str {
        &self.signature_draft
    }

    /// 更新个性签名草稿（不持久化；点击保存或调用 [Self::save_signature] 才写回调）。
    pub fn set_signature_draft(&mut self, text: impl Into<String>) {
        self.signature_draft = text.into();
    }

    /// 导航左侧滚动偏移（逻辑像素 y；用于验证选中项滚动可见）。
    pub fn nav_scroll_offset_y(&self) -> f32 {
        self.nav_scroll.offset().y.as_f32()
    }

    /// 导航左侧最大可滚动偏移（逻辑像素 y）。
    pub fn nav_scroll_max_offset_y(&self) -> f32 {
        self.nav_scroll.max_offset().y.as_f32()
    }

    /// 取出待执行的导航滚动分类（由 Render 在下一帧用 `ScrollHandle::scroll_to_item` 应用）。
    pub(crate) fn take_pending_nav_scroll(&mut self) -> Option<SettingsSection> {
        self.pending_nav_scroll.take()
    }

    /// 导航滚动目标子项索引：跟踪容器直接子项 0 为「分类」标签，之后按 [SettingsSection::ALL] 顺序。
    pub(crate) fn nav_scroll_item_index(section: SettingsSection) -> Option<usize> {
        if section.is_legacy_hidden() {
            return None;
        }
        SettingsSection::ALL.iter().position(|item| *item == section).map(|index| index + 1)
    }

    /// 某扩展视图实际渲染的分类（显式绑定 > 内置 slot 分类 > 技能与插件）。
    pub fn extension_section(&self, extension: &SettingsExtensionView) -> SettingsSection {
        extension.effective_section()
    }

    /// Monotonic transition key for section and search-highlight enter animations.
    pub fn motion_epoch(&self) -> u64 {
        self.motion_epoch
    }

    /// 当前通用/外观偏好。
    pub fn preferences(&self) -> &SettingsUiPreferences {
        &self.preferences
    }

    /// 关于信息。
    pub fn about(&self) -> &SettingsAboutInfo {
        &self.about
    }

    /// 当前提供商快照（服务顺序）。
    pub fn providers(&self) -> &[ProviderProfile] {
        &self.providers
    }

    /// 当前模型快照。
    pub fn models(&self) -> &[ModelSpec] {
        &self.models
    }

    /// 当前提示词预设快照（含内置 Just 默认）。
    pub fn presets(&self) -> &[PromptPreset] {
        &self.presets
    }

    /// 工作区快照（直接使用契约类型，不复制字段）。
    pub fn workspaces(&self) -> &[Workspace] {
        &self.workspaces
    }

    /// 全局默认模型 id（仅存在且有效时）。
    pub fn global_default_model(&self) -> Option<&str> {
        self.global_default_model.as_deref()
    }

    /// 标题取名默认模型；未设置返回 None（调用方回退全局默认）。
    pub fn title_default_model(&self) -> Option<&str> {
        self.title_default_model.as_deref()
    }

    /// 时间线总结默认模型；未设置返回 None（调用方回退全局默认）。
    pub fn timeline_summary_default_model(&self) -> Option<&str> {
        self.timeline_summary_default_model.as_deref()
    }

    /// 全局模型允许列表；None 表示不限制。
    pub fn global_allowlist(&self) -> Option<&[Id]> {
        self.global_allowlist.as_deref()
    }

    /// 全局默认提示词预设 id（None 表示回退 Just 默认）。
    pub fn global_default_prompt(&self) -> Option<&str> {
        self.global_default_prompt.as_deref()
    }

    /// 指定工作区的默认提示词预设；None 表示继承全局。
    pub fn workspace_default_prompt(&self, workspace_id: &str) -> Option<&str> {
        self.workspace_default_prompts.get(workspace_id).and_then(|value| value.as_deref())
    }

    /// 全局默认权限预设。
    pub fn default_permission(&self) -> PermissionPreset {
        self.default_permission
    }

    /// 子代理总开关。
    pub fn subagents_enabled(&self) -> bool {
        self.subagents_enabled
    }

    /// 子代理默认模型 id；None 继承。
    pub fn subagent_default_model(&self) -> Option<&str> {
        self.subagent_default_model.as_deref()
    }

    /// 子代理默认思考强度；None 继承。
    pub fn subagent_default_thinking(&self) -> Option<&str> {
        self.subagent_default_thinking.as_deref()
    }

    /// 最大嵌套深度（0..=3）。
    pub fn subagents_max_depth(&self) -> u8 {
        self.subagents_max_depth
    }

    /// 最大并发子代理数（1..=32）。
    pub fn subagents_max_concurrent(&self) -> u8 {
        self.subagents_max_concurrent
    }

    /// 指定工作区的模型允许列表；None 表示继承全局。
    pub fn workspace_allowlist(&self, workspace_id: &str) -> Option<&[Id]> {
        self.workspace_allowlists.get(workspace_id).and_then(|value| value.as_deref())
    }

    /// 当前搜索词。
    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    /// 当前高亮锚点（搜索跳转后）。
    pub fn highlighted_anchor(&self) -> Option<&str> {
        self.highlighted_anchor.as_deref()
    }

    /// 最近一次 Toast。
    pub fn toast(&self) -> Option<&SettingsToast> {
        self.toast.as_ref()
    }

    /// 最近一次快照读取错误（中文）；成功重载后清除。
    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    /// 非表单动作的内联错误（中文）。
    pub fn section_error(&self) -> Option<&str> {
        self.section_error.as_deref()
    }

    /// 表单/确认框的内联错误（中文）。
    pub fn form_error(&self) -> Option<&str> {
        self.form_error.as_deref()
    }

    /// 当前提供商编辑状态。
    pub fn provider_editor(&self) -> Option<&ProviderEditor> {
        self.provider_editor.as_ref()
    }

    /// 可变提供商编辑状态（供渲染层绑定输入）。
    pub fn provider_editor_mut(&mut self) -> Option<&mut ProviderEditor> {
        self.provider_editor.as_mut()
    }

    /// 当前模型编辑状态。
    pub fn model_editor(&self) -> Option<&ModelEditor> {
        self.model_editor.as_ref()
    }

    /// 可变模型编辑状态。
    pub fn model_editor_mut(&mut self) -> Option<&mut ModelEditor> {
        self.model_editor.as_mut()
    }

    /// 当前提示词编辑状态。
    pub fn prompt_editor(&self) -> Option<&PromptEditor> {
        self.prompt_editor.as_ref()
    }

    /// 可变提示词编辑状态。
    pub fn prompt_editor_mut(&mut self) -> Option<&mut PromptEditor> {
        self.prompt_editor.as_mut()
    }

    /// 当前待确认动作。
    pub fn pending_confirmation(&self) -> Option<&ConfirmAction> {
        self.confirm.as_ref()
    }

    /// 当前选中的提示词预设 id。
    pub fn selected_prompt_id(&self) -> Option<&str> {
        self.selected_prompt_id.as_deref()
    }

    /// 当前选中的提示词预设。
    pub fn selected_prompt(&self) -> Option<&PromptPreset> {
        let id = self.selected_prompt_id.as_deref()?;
        self.presets.iter().find(|preset| preset.id == id)
    }

    /// 当前选中提示词预设的只读预览（Just 默认为空覆写预览）。
    pub fn selected_prompt_preview(&self) -> Option<PromptPresetPreview> {
        self.selected_prompt().map(preview_prompt_preset_value)
    }

    /// 已注册扩展视图列表。
    pub fn extensions(&self) -> &[SettingsExtensionView] {
        &self.extensions
    }

    /// 按 slot 查找已注册扩展视图。
    pub fn extension_for_slot(&self, slot: &str) -> Option<&SettingsExtensionView> {
        self.extensions.iter().find(|extension| extension.slot() == slot)
    }

    /// 取得（必要时创建）与内容滚动句柄绑定的锚点，用于把定位项滚动进视口。
    pub(crate) fn anchor_scroll(&self, anchor: &str) -> Option<ScrollAnchor> {
        let anchor = self
            .content_anchors
            .borrow_mut()
            .entry(anchor.to_owned())
            .or_insert_with(|| ScrollAnchor::for_handle(self.content_scroll.clone()))
            .clone();
        Some(anchor)
    }

    /// 取出待执行的锚点滚动（由 Render 在帧后调度，确保目标已完成布局）。
    pub(crate) fn take_pending_scroll_anchor(&mut self) -> Option<ScrollAnchor> {
        let anchor = self.pending_scroll_anchor.take()?;
        self.anchor_scroll(&anchor)
    }

    /// 重新读取 SettingsService 快照；失败时保留旧快照并写入 load_error。
    pub fn reload(&mut self) -> ServiceResult<()> {
        let fetched = (|| -> ServiceResult<_> {
            let providers = self.service.list_providers()?;
            let models = self.service.list_models()?;
            let presets = self.service.list_prompt_presets()?;
            let global_default_model = self.service.global_default_model()?;
            let title_default_model = self.service.title_default_model()?;
            let timeline_summary_default_model = self.service.timeline_summary_default_model()?;
            let global_allowlist = self.service.global_model_allowlist()?;
            let global_default_prompt = self.service.global_default_prompt_preset()?;
            let default_permission = self.service.default_permission_preset()?;
            let workspaces = self.service.store().list_workspaces()?;
            let mut workspace_allowlists = HashMap::new();
            let mut workspace_default_prompts = HashMap::new();
            for workspace in &workspaces {
                workspace_allowlists
                    .insert(workspace.id.clone(), self.service.workspace_model_allowlist(&workspace.id)?);
                workspace_default_prompts.insert(
                    workspace.id.clone(),
                    self.service.workspace_default_prompt_preset(&workspace.id)?,
                );
            }
            let subagents_enabled = self.service.subagents_enabled()?;
            let subagent_default_model = self.service.subagent_default_model()?;
            let subagent_default_thinking = self.service.subagent_default_thinking()?;
            let subagents_max_depth = self.service.subagents_max_depth()?;
            let subagents_max_concurrent = self.service.subagents_max_concurrent()?;
            Ok((
                providers,
                models,
                presets,
                global_default_model,
                title_default_model,
                timeline_summary_default_model,
                global_allowlist,
                global_default_prompt,
                default_permission,
                workspaces,
                workspace_allowlists,
                workspace_default_prompts,
                subagents_enabled,
                subagent_default_model,
                subagent_default_thinking,
                subagents_max_depth,
                subagents_max_concurrent,
            ))
        })();
        match fetched {
            Ok((
                providers,
                models,
                presets,
                global_default_model,
                title_default_model,
                timeline_summary_default_model,
                global_allowlist,
                global_default_prompt,
                default_permission,
                workspaces,
                workspace_allowlists,
                workspace_default_prompts,
                subagents_enabled,
                subagent_default_model,
                subagent_default_thinking,
                subagents_max_depth,
                subagents_max_concurrent,
            )) => {
                self.providers = providers;
                self.models = models;
                self.presets = presets;
                self.global_default_model = global_default_model;
                self.title_default_model = title_default_model;
                self.timeline_summary_default_model = timeline_summary_default_model;
                self.global_allowlist = global_allowlist;
                self.global_default_prompt = global_default_prompt;
                self.default_permission = default_permission;
                self.workspaces = workspaces;
                self.workspace_allowlists = workspace_allowlists;
                self.workspace_default_prompts = workspace_default_prompts;
                self.subagents_enabled = subagents_enabled;
                self.subagent_default_model = subagent_default_model;
                self.subagent_default_thinking = subagent_default_thinking;
                self.subagents_max_depth = subagents_max_depth;
                self.subagents_max_concurrent = subagents_max_concurrent;
                self.load_error = None;
                let selection_valid = self
                    .selected_prompt_id
                    .as_ref()
                    .is_some_and(|id| self.presets.iter().any(|preset| &preset.id == id));
                if !selection_valid {
                    self.selected_prompt_id = self
                        .presets
                        .iter()
                        .find(|preset| preset.id == PI_DEFAULT_PROMPT_PRESET_ID)
                        .or_else(|| self.presets.first())
                        .map(|preset| preset.id.clone());
                }
                Ok(())
            }
            Err(error) => {
                self.load_error = Some(error.message().to_owned());
                Err(error)
            }
        }
    }

    fn refresh_snapshot(&mut self) {
        let _ = self.reload();
    }

    fn fail_form<T>(&mut self, error: ServiceError) -> ServiceResult<T> {
        self.form_error = Some(error.message().to_owned());
        Err(error)
    }

    fn fail_section<T>(&mut self, error: ServiceError) -> ServiceResult<T> {
        self.section_error = Some(error.message().to_owned());
        Err(error)
    }

    fn success_toast(&mut self, message: impl Into<String>) {
        self.toast = Some(SettingsToast::success(message));
        self.section_error = None;
    }

    /// 清除 Toast。
    pub fn dismiss_toast(&mut self) {
        self.toast = None;
    }

    /// 清除表单/确认框错误。
    pub fn clear_form_error(&mut self) {
        self.form_error = None;
    }

    fn apply_theme_to_inputs(&mut self, cx: &mut Context<Self>) {
        let theme = self.theme;
        for input in self.inputs.values() {
            input.update(cx, |input, cx| input.set_theme(theme, cx));
        }
        cx.notify();
    }

    /// 更新主题模式（宿主切换浅/深/跟随系统时调用；同时通知已创建的输入框）。
    pub fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        self.theme = theme;
        self.apply_theme_to_inputs(cx);
    }

    /// 更新宿主系统主题并解析实际主题（不涉及 GPUI 输入框实体；供纯状态调用方与测试使用）。
    pub fn update_system_theme(&mut self, system_theme: ThemeMode) -> ThemeMode {
        self.system_theme = system_theme;
        if self.preferences.appearance.mode == AppearanceMode::FollowSystem {
            self.theme = self.preferences.appearance.mode.resolve(self.system_theme);
        }
        self.theme
    }

    /// 由宿主推送系统主题。跟随系统模式会立即解析、同步输入框并请求重绘。
    pub fn set_system_theme(&mut self, system_theme: ThemeMode, cx: &mut Context<Self>) {
        let _ = self.update_system_theme(system_theme);
        self.apply_theme_to_inputs(cx);
    }

    /// 切换分类（导航点击或宿主设置）；关闭模态并清除表单错误，触发 active section 回调。
    ///
    /// 旧兼容变体（`ModelsProviders` / `PromptPresets` / `Permissions` / `WorkflowDefaults` /
    /// `Other`）会被归一化：前四个进入 `Config` 并切到对应子页，`Other` 进入 `Extensions`。
    /// 同一分类重复设置不会重播动效或触发回调；但旧变体带来的子页变化会生效。
    pub fn set_active_section(&mut self, section: SettingsSection) {
        let legacy_subpage = section.legacy_config_subpage();
        let section = section.normalized();
        if self.active_section == section {
            if let Some(subpage) = legacy_subpage {
                if self.config_subpage != subpage {
                    self.config_subpage = subpage;
                    self.motion_epoch = self.motion_epoch.wrapping_add(1);
                    self.highlighted_anchor = None;
                    self.pending_scroll_anchor = None;
                    self.pending_nav_scroll = Some(section);
                }
            }
            return;
        }
        self.active_section = section;
        if let Some(subpage) = legacy_subpage {
            self.config_subpage = subpage;
        }
        self.motion_epoch = self.motion_epoch.wrapping_add(1);
        self.highlighted_anchor = None;
        self.section_error = None;
        self.form_error = None;
        self.provider_editor = None;
        self.model_editor = None;
        self.prompt_editor = None;
        self.confirm = None;
        self.pending_scroll_anchor = None;
        self.pending_nav_scroll = Some(section);
        if let Some(callback) = self.on_section_changed.as_ref() {
            callback(section);
        }
    }

    /// 更新搜索词（清空时结果为空；不改变高亮）。
    pub fn set_search_query(&mut self, query: impl Into<String>) {
        let query = query.into();
        let was_empty = self.search_query.trim().is_empty();
        let is_empty = query.trim().is_empty();
        self.search_query = query;
        if was_empty != is_empty {
            self.motion_epoch = self.motion_epoch.wrapping_add(1);
        }
    }

    /// 清空搜索词（保留高亮时由调用方决定）。
    pub fn clear_search(&mut self) {
        if !self.search_query.is_empty() {
            self.motion_epoch = self.motion_epoch.wrapping_add(1);
        }
        self.search_query.clear();
    }

    /// 构造全设置搜索索引（内置静态项 + 动态提供商/模型/预设/工作区/扩展插槽）。
    ///
    /// 模型/提供商/Agent 预设/权限/工作流项统一归到 `Config`，并带上各自 `config_subpage`；
    /// 内置扩展插槽归到其新分类（MCP 服务器 / 电脑操控 / 技能与插件），自定义扩展按
    /// `effective_section()`（显式绑定 > 内置 slot 分类 > 技能与插件）归类。
    pub fn search_index(&self) -> Vec<SettingsSearchItem> {
        let mut items = builtin_search_items();
        for slot in BUILTIN_SLOTS {
            if slot.section.is_legacy_hidden() {
                continue;
            }
            // 插件扩展管理并入「Hooks 与扩展」；技能与插件页不再显示插件占位卡与对应搜索项。
            if slot.id == crate::extension::slots::PLUGINS {
                continue;
            }
            let registered = self.extensions.iter().find(|extension| extension.slot() == slot.id);
            let section = registered
                .map(|extension| extension.effective_section())
                .unwrap_or_else(|| slot.section.normalized());
            if section == SettingsSection::Config {
                // 工作流默认项已有静态搜索项 `workflow.defaults`；不再重复添加 slot 项。
                continue;
            }
            let title = registered
                .map(|extension| extension.title().to_owned())
                .unwrap_or_else(|| slot.title.to_owned());
            let description = registered
                .and_then(|extension| extension.description())
                .map(str::to_owned)
                .unwrap_or_else(|| slot.description.to_owned());
            items.push(SettingsSearchItem::new(
                slot.id,
                section,
                title,
                description,
                // 中文标题优先；保留 MCP / Skill 作为隐藏搜索别名，方便沿用旧称的用户找到该页。
                &[slot.title, "扩展", "插槽", "扩展视图", "连接器", "技能", "MCP", "Skill"],
            ));
        }
        for provider in &self.providers {
            items.push(
                SettingsSearchItem::new(
                    format!("{}{}", anchors::MODELS_PROVIDER_PREFIX, provider.id),
                    SettingsSection::Config,
                    format!("提供商：{}", provider.name),
                    format!(
                        "{} · {} · {}",
                        provider.base_url,
                        provider_api_label_zh(provider.api),
                        if provider.enabled { "已启用" } else { "已停用" }
                    ),
                    &["提供商", "provider", &provider.name, &provider.base_url, provider.api.as_str()],
                )
                .with_config_subpage(ConfigSubpage::ModelsProviders),
            );
        }
        for model in &self.models {
            let provider_name = self
                .providers
                .iter()
                .find(|provider| provider.id == model.provider_id)
                .map(|provider| provider.name.as_str())
                .unwrap_or("未知提供商");
            items.push(
                SettingsSearchItem::new(
                    format!("{}{}", anchors::MODELS_MODEL_PREFIX, model.id),
                    SettingsSection::Config,
                    format!("模型：{}", model.name),
                    format!(
                        "{} · {} · 上下文 {} · 输出 {} · {}",
                        model.model_id,
                        provider_name,
                        model.context_window,
                        model.max_output_tokens,
                        if model.enabled { "已启用" } else { "已停用" }
                    ),
                    &["模型", "model", &model.name, &model.model_id, provider_name],
                )
                .with_config_subpage(ConfigSubpage::ModelsProviders),
            );
        }
        for preset in &self.presets {
            let description = if preset.is_builtin {
                "内置只读 · 使用 Just 自带系统提示词，不做覆写。".to_owned()
            } else {
                format!("{} · {} 字", prompt_mode_label_zh(preset.mode), preset.text.chars().count())
            };
            items.push(
                SettingsSearchItem::new(
                    format!("{}{}", anchors::PROMPTS_PRESET_PREFIX, preset.id),
                    SettingsSection::Config,
                    format!("Agent 预设：{}", preset.name),
                    description,
                    &["Agent 预设", "提示词预设", "prompt", "preset", &preset.name, &preset.description],
                )
                .with_config_subpage(ConfigSubpage::AgentPresets),
            );
        }
        for workspace in &self.workspaces {
            items.push(
                SettingsSearchItem::new(
                    format!("{}{}", anchors::PERMISSIONS_WORKSPACE_PREFIX, workspace.id),
                    SettingsSection::Config,
                    format!("工作区模型允许列表：{}", workspace.display_name),
                    format!("{} · 继承全局允许列表，或进一步收窄可用模型", workspace.path),
                    &["工作区", "模型允许列表", "allowlist", &workspace.display_name, &workspace.path],
                )
                .with_config_subpage(ConfigSubpage::Permissions),
            );
        }
        for extension in &self.extensions {
            if builtin_slot(extension.slot()).is_some() {
                continue;
            }
            items.push(SettingsSearchItem::new(
                extension.slot(),
                extension.effective_section(),
                extension.title(),
                extension.description().unwrap_or("由扩展提供的设置视图。"),
                &["扩展", "插件", "插槽", extension.title()],
            ));
        }
        items
    }

    /// 当前搜索词命中的结果（按得分排序；空查询返回空结果）。
    pub fn search_results(&self) -> Vec<SettingsSearchResult> {
        let index = self.search_index();
        search_settings(&index, &self.search_query)
    }

    /// 当前搜索结果按分类分组的视图（分类顺序固定）。
    pub fn grouped_search_results(&self) -> Vec<(SettingsSection, Vec<SettingsSearchResult>)> {
        let results = self.search_results();
        group_search_results(&results)
    }

    /// 跳转到指定分类并高亮定位点；清空搜索词与表单错误，触发分类回调。
    ///
    /// 对 `Config` 分类会根据锚点前缀（`models.` / `prompts.` / `permissions.` / `workflow.`）
    /// 自动切换到对应配置子页；旧兼容变体同样归一化到新分类与子页。
    pub fn navigate_to_anchor(&mut self, section: SettingsSection, anchor_id: impl Into<String>) {
        self.navigate_to_with_subpage(section, anchor_id.into(), None);
    }

    /// 点击搜索结果直达并高亮（配置类结果同时切到 `config_subpage`）。
    pub fn navigate_to_search_result(&mut self, result: &SettingsSearchResult) {
        self.navigate_to_with_subpage(
            result.item.section,
            result.item.id.clone(),
            result.item.config_subpage,
        );
    }

    fn navigate_to_with_subpage(
        &mut self,
        section: SettingsSection,
        anchor_id: String,
        forced_subpage: Option<ConfigSubpage>,
    ) {
        let legacy_subpage = section.legacy_config_subpage();
        let section = section.normalized();
        let changed = self.active_section != section;
        self.active_section = section;
        if section == SettingsSection::Config {
            if let Some(subpage) =
                forced_subpage.or(legacy_subpage).or_else(|| ConfigSubpage::from_anchor(&anchor_id))
            {
                self.config_subpage = subpage;
            }
        }
        self.motion_epoch = self.motion_epoch.wrapping_add(1);
        self.highlighted_anchor = Some(anchor_id.clone());
        self.pending_scroll_anchor = Some(anchor_id);
        self.pending_nav_scroll = Some(section);
        self.search_query.clear();
        self.section_error = None;
        self.form_error = None;
        self.provider_editor = None;
        self.model_editor = None;
        self.prompt_editor = None;
        self.confirm = None;
        if changed {
            if let Some(callback) = self.on_section_changed.as_ref() {
                callback(section);
            }
        }
    }

    fn update_preferences(&mut self, next: SettingsUiPreferences) -> ServiceResult<()> {
        self.section_error = None;
        let mut next = next;
        next.notifications = next.notifications.with_clamped_volume();
        let has_callback = if let Some(callback) = self.on_preferences_changed.as_ref() {
            if let Err(error) = callback(&next) {
                return self.fail_section(error);
            }
            true
        } else {
            false
        };
        self.preferences = next;
        self.theme = self.preferences.appearance.mode.resolve(self.system_theme);
        if has_callback {
            self.success_toast("已保存偏好设置");
        } else {
            self.toast = None;
        }
        Ok(())
    }

    /// 输入框实体存在时，把当前解析后的主题同步给它们并请求重绘。
    pub fn sync_theme_to_inputs(&mut self, cx: &mut Context<Self>) {
        self.apply_theme_to_inputs(cx);
    }

    /// 更新全部通用/外观/个性化/通知偏好（通知音量自动夹取 0–100）。
    pub fn set_preferences(&mut self, preferences: SettingsUiPreferences) -> ServiceResult<()> {
        self.signature_draft = preferences.personalization.signature.clone();
        self.update_preferences(preferences)
    }

    /// 重试保存当前偏好（回调失败后的重试入口，不重复写入本地成功状态）。
    pub fn retry_preferences(&mut self) -> ServiceResult<()> {
        let current = self.preferences.clone();
        self.update_preferences(current)
    }

    /// 设置语言（首版仅简体中文）。
    pub fn set_language(&mut self, language: Language) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.general.language = language;
        self.update_preferences(next)
    }

    /// 设置启动行为。
    pub fn set_startup_behavior(&mut self, startup: StartupBehavior) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.general.startup = startup;
        self.update_preferences(next)
    }

    /// 设置界面密度。
    pub fn set_density(&mut self, density: Density) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.general.density = density;
        self.update_preferences(next)
    }

    /// 设置外观主题模式。
    pub fn set_appearance_mode(&mut self, mode: AppearanceMode) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.appearance.mode = mode;
        self.update_preferences(next)
    }

    /// GPUI 事件入口：设置外观模式后同步已创建输入框并通知页面重绘。
    pub fn set_appearance_mode_in(
        &mut self,
        mode: AppearanceMode,
        cx: &mut Context<Self>,
    ) -> ServiceResult<()> {
        let result = self.set_appearance_mode(mode);
        if result.is_ok() {
            self.apply_theme_to_inputs(cx);
        }
        result
    }

    /// 设置字号档位。
    pub fn set_font_size(&mut self, size: FontSize) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.appearance.font_size = size;
        self.update_preferences(next)
    }

    /// 设置减少动态效果。
    pub fn set_reduce_motion(&mut self, reduce_motion: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.appearance.reduce_motion = reduce_motion;
        self.update_preferences(next)
    }

    /// 设置时间线默认展开（true = 展开，false = 收起）。
    pub fn set_timeline_default_expanded(&mut self, expanded: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.appearance.timeline_default_expanded = expanded;
        self.update_preferences(next)
    }

    /// 设置默认发送行为（引导 / 排队；默认引导）。
    pub fn set_default_send_mode(&mut self, mode: SendModeUi) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.general.default_send_mode = mode;
        self.update_preferences(next)
    }

    /// 设置关闭主窗口时是否最小化到系统托盘（默认开启）。
    pub fn set_minimize_to_tray(&mut self, enabled: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.general.minimize_to_tray = enabled;
        self.update_preferences(next)
    }

    /// 设置上下文自动压缩开关。
    pub fn set_auto_compaction(&mut self, enabled: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.general.auto_compaction = enabled;
        self.update_preferences(next)
    }

    /// 设置上下文自动压缩阈值（百分比，夹取到 10–95）。
    pub fn set_compaction_threshold(&mut self, percent: u8) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.general.compaction_threshold = percent.clamp(10, 95);
        self.update_preferences(next)
    }

    /// 整体更新个性化偏好。
    pub fn set_personalization(&mut self, personalization: PersonalizationPreferences) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.personalization = personalization;
        self.update_preferences(next)
    }

    /// 设置 Enter 换行（true，默认）/ Enter 发送（false）。
    pub fn set_enter_for_newline(&mut self, enabled: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.personalization.enter_for_newline = enabled;
        self.update_preferences(next)
    }

    /// 设置智能列表续写。
    pub fn set_smart_list_continuation(&mut self, enabled: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.personalization.smart_list_continuation = enabled;
        self.update_preferences(next)
    }

    /// 设置输入框全屏 / 拖高。
    pub fn set_fullscreen_composer(&mut self, enabled: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.personalization.fullscreen_composer = enabled;
        self.update_preferences(next)
    }

    /// 设置提示词润色（简洁档）。
    pub fn set_prompt_polish(&mut self, enabled: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.personalization.prompt_polish = enabled;
        self.update_preferences(next)
    }

    /// 设置丝滑流式。
    pub fn set_smooth_streaming(&mut self, enabled: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.personalization.smooth_streaming = enabled;
        self.update_preferences(next)
    }

    /// 设置 Codex 推理滑条。
    pub fn set_codex_reasoning_slider(&mut self, enabled: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.personalization.codex_reasoning_slider = enabled;
        self.update_preferences(next)
    }

    /// 设置模型分组收藏。
    pub fn set_model_group_favorites(&mut self, enabled: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.personalization.model_group_favorites = enabled;
        self.update_preferences(next)
    }

    /// 保存个性签名（把当前草稿单行化、去首尾空白并截断到 [SIGNATURE_MAX_CHARS] 字符）。
    ///
    /// 注入 [SignatureChangedCallback] 时只调用该回调；否则经 [PreferencesChangedCallback]
    /// 随 `personalization.signature` 持久化。失败时保留旧偏好与草稿并内联报错。
    pub fn save_signature(&mut self) -> ServiceResult<()> {
        self.section_error = None;
        let normalized = normalize_signature(&self.signature_draft);
        let mut next = self.preferences.clone();
        next.personalization.signature = normalized.clone();
        if let Some(callback) = self.on_signature_changed.clone() {
            if let Err(error) = callback(&normalized) {
                return self.fail_section(error);
            }
            self.preferences = next;
            self.signature_draft = normalized;
            self.toast = Some(SettingsToast::success("已保存个性签名"));
            return Ok(());
        }
        let has_callback = if let Some(callback) = self.on_preferences_changed.as_ref() {
            if let Err(error) = callback(&next) {
                return self.fail_section(error);
            }
            true
        } else {
            false
        };
        self.preferences = next;
        self.signature_draft = normalized;
        self.theme = self.preferences.appearance.mode.resolve(self.system_theme);
        if has_callback {
            self.toast = Some(SettingsToast::success("已保存个性签名"));
        } else {
            self.toast = None;
        }
        Ok(())
    }

    /// 直接设置并保存个性签名（先更新草稿，再走 [Self::save_signature]）。
    pub fn set_signature(&mut self, signature: impl Into<String>) -> ServiceResult<()> {
        self.signature_draft = signature.into();
        self.save_signature()
    }

    /// 整体更新通知偏好（音量自动夹取 0–100）。
    pub fn set_notifications(&mut self, notifications: NotificationUiPreferences) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.notifications = notifications.with_clamped_volume();
        self.update_preferences(next)
    }

    /// 开启/关闭某事件的提醒。
    pub fn set_notification_enabled(
        &mut self,
        event: NotificationEventKind,
        enabled: bool,
    ) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.notifications.event_mut(event).enabled = enabled;
        self.update_preferences(next)
    }

    /// 设置某事件使用的内置音效。
    pub fn set_notification_sound(
        &mut self,
        event: NotificationEventKind,
        sound: NotificationSound,
    ) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.notifications.event_mut(event).sound = sound;
        self.update_preferences(next)
    }

    /// 设置全局通知音量（0–100，越界夹取；NaN 视为 0）。
    pub fn set_notification_volume(&mut self, volume: f32) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.notifications.volume = NotificationUiPreferences::clamp_volume(volume);
        self.update_preferences(next)
    }

    /// 按步进（默认 [NOTIFICATION_VOLUME_STEP]）增减全局通知音量并夹取到 0–100。
    pub fn adjust_notification_volume(&mut self, delta: f32) -> ServiceResult<()> {
        let current = self.preferences.notifications.volume;
        self.set_notification_volume(current + delta)
    }

    /// 设置系统通知开关。
    pub fn set_notification_system_notifications(&mut self, enabled: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.notifications.system_notifications = enabled;
        self.update_preferences(next)
    }

    /// 设置任务栏未读角标开关。
    pub fn set_notification_taskbar_badge(&mut self, enabled: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.notifications.taskbar_badge = enabled;
        self.update_preferences(next)
    }

    /// 设置任务栏闪烁开关。
    pub fn set_notification_flash(&mut self, enabled: bool) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.notifications.flash_taskbar = enabled;
        self.update_preferences(next)
    }

    /// 设置提醒时机（始终 / 仅后台或最小化时 / 仅其他应用时）。
    pub fn set_notification_timing(&mut self, timing: NotificationTiming) -> ServiceResult<()> {
        let mut next = self.preferences.clone();
        next.notifications.timing = timing;
        self.update_preferences(next)
    }

    /// 试听某事件当前的音效：调用宿主注入的 [NotificationPreviewCallback]。
    ///
    /// 参数为（事件、该事件当前音效、全局音量 0–100）。未注入回调时返回中文内联错误
    /// [ServiceError::Unavailable]，不播放任何声音、不 panic。
    pub fn preview_notification_sound(&mut self, event: NotificationEventKind) -> ServiceResult<()> {
        self.section_error = None;
        let sound = self.preferences.notifications.event(event).sound;
        let volume = self.preferences.notifications.volume;
        if let Some(callback) = self.on_preview_sound.clone() {
            callback(event, sound, volume);
            Ok(())
        } else {
            self.fail_section(ServiceError::unavailable("宿主尚未接入通知音效试听"))
        }
    }

    /// 对已归档对话发起动作：打开 / 取消归档立即回调宿主；删除先打开确认框。
    ///
    /// 未注入 [ArchivedConversationActionCallback] 或找不到对话 id 时返回错误并内联显示，
    /// 不 panic、不访问任何存储。回调成功后宿主负责刷新列表（可再调用
    /// [Self::set_archived_conversations]）。
    pub fn request_archived_action(
        &mut self,
        action: ArchivedConversationAction,
        conversation_id: &str,
    ) -> ServiceResult<()> {
        self.section_error = None;
        let Some(item) = self.archived_conversations.iter().find(|item| item.id == conversation_id).cloned()
        else {
            return self.fail_section(ServiceError::not_found(format!("找不到已归档对话 {conversation_id}")));
        };
        if self.on_archived_action.is_none() {
            return self.fail_section(ServiceError::unavailable("宿主尚未接入已归档对话操作"));
        }
        if action == ArchivedConversationAction::Delete {
            self.confirm = Some(ConfirmAction::DeleteArchivedConversation {
                id: item.id.clone(),
                title: item.title.clone(),
            });
            self.form_error = None;
            return Ok(());
        }
        self.invoke_archived_action(action, &item)?;
        match action {
            ArchivedConversationAction::Unarchive => {
                self.success_toast(format!("已取消归档：{}", item.title));
            }
            ArchivedConversationAction::Open => {}
            ArchivedConversationAction::Delete => {}
        }
        Ok(())
    }

    fn invoke_archived_action(
        &mut self,
        action: ArchivedConversationAction,
        item: &ArchivedConversationItem,
    ) -> ServiceResult<()> {
        let Some(callback) = self.on_archived_action.clone() else {
            return self.fail_section(ServiceError::unavailable("宿主尚未接入已归档对话操作"));
        };
        match callback(action, item) {
            Ok(()) => Ok(()),
            Err(error) => self.fail_section(error),
        }
    }

    /// 打开新建提供商表单。
    pub fn start_add_provider(&mut self) {
        self.provider_editor = Some(ProviderEditor {
            editing_provider_id: None,
            draft: ProviderDraft::default(),
            api_key: String::new(),
            model_id: String::new(),
            fetched_models: Vec::new(),
            selected_models: Vec::new(),
            probe_ok: None,
            probe_message: None,
            probe_in_progress: false,
        });
        self.form_error = None;
        self.section_error = None;
    }

    /// 打开编辑提供商表单；提供商不存在返回 false。
    pub fn start_edit_provider(&mut self, provider_id: &str) -> bool {
        let Some(profile) = self.providers.iter().find(|provider| provider.id == provider_id).cloned() else {
            self.section_error = Some(format!("找不到提供商 {provider_id}"));
            return false;
        };
        self.provider_editor = Some(ProviderEditor {
            editing_provider_id: Some(profile.id.clone()),
            draft: ProviderDraft::from_profile(&profile),
            api_key: String::new(),
            model_id: String::new(),
            fetched_models: Vec::new(),
            selected_models: Vec::new(),
            probe_ok: None,
            probe_message: None,
            probe_in_progress: false,
        });
        self.form_error = None;
        self.section_error = None;
        true
    }

    /// 关闭提供商表单。
    pub fn cancel_provider_editor(&mut self) {
        self.provider_editor = None;
        self.form_error = None;
    }

    fn run_provider_models_probe(&mut self) -> Result<Vec<String>, String> {
        let Some(editor) = self.provider_editor.as_ref() else {
            return Err("没有打开的提供商表单".to_owned());
        };
        let base_url = match validate_base_url(&editor.draft.base_url) {
            Ok(url) => url,
            Err(error) => {
                let message = error.message().to_owned();
                if let Some(editor) = self.provider_editor.as_mut() {
                    editor.probe_ok = Some(false);
                    editor.probe_message = Some(message.clone());
                }
                return Err(message);
            }
        };
        let api = editor.draft.api;
        let api_key = editor.api_key.trim().to_owned();
        let Some(callback) = self.on_provider_models.clone() else {
            let message = "当前宿主未接入连接测试".to_owned();
            if let Some(editor) = self.provider_editor.as_mut() {
                editor.probe_ok = Some(false);
                editor.probe_message = Some(message.clone());
            }
            return Err(message);
        };
        match callback(&base_url, api, &api_key) {
            Ok(models) => {
                if let Some(editor) = self.provider_editor.as_mut() {
                    editor.fetched_models = models.clone();
                    editor.probe_ok = Some(true);
                }
                Ok(models)
            }
            Err(error) => {
                if let Some(editor) = self.provider_editor.as_mut() {
                    editor.probe_ok = Some(false);
                    editor.probe_message = Some(error.clone());
                }
                Err(error)
            }
        }
    }

    /// 用当前表单的 Base URL / API 类型 / 临时 API Key 测试连接并探测可用模型。
    pub fn test_provider_connection(&mut self) -> Result<Vec<String>, String> {
        self.form_error = None;
        let result = self.run_provider_models_probe();
        if let Some(editor) = self.provider_editor.as_mut() {
            match &result {
                Ok(models) => {
                    editor.probe_message = Some(format!("连接成功，可用模型 {} 个", models.len()));
                }
                Err(error) => editor.probe_message = Some(error.clone()),
            }
        }
        result
    }

    /// 获取模型列表供弹窗内直接勾选；成功时保留列表并提示数量。
    pub fn fetch_provider_models(&mut self) -> Result<Vec<String>, String> {
        self.form_error = None;
        let result = self.run_provider_models_probe();
        if let Some(editor) = self.provider_editor.as_mut() {
            match &result {
                Ok(models) => {
                    editor.probe_message =
                        Some(format!("已获取 {} 个模型，点击选择要添加的模型", models.len()));
                }
                Err(error) => editor.probe_message = Some(error.clone()),
            }
        }
        result
    }

    /// 为后台探测准备请求并立刻进入可见的“测试中”状态；校验失败或宿主未接入回调时返回 None。
    pub(crate) fn begin_provider_probe(
        &mut self,
        fetch_models: bool,
    ) -> Option<(String, ProviderApi, String)> {
        self.form_error = None;
        let editor = self.provider_editor.as_ref()?;
        if editor.probe_in_progress {
            return None;
        }
        let base_url = match validate_base_url(&editor.draft.base_url) {
            Ok(url) => url,
            Err(error) => {
                let message = error.message().to_owned();
                if let Some(editor) = self.provider_editor.as_mut() {
                    editor.probe_ok = Some(false);
                    editor.probe_message = Some(message);
                }
                return None;
            }
        };
        if self.on_provider_models.is_none() {
            if let Some(editor) = self.provider_editor.as_mut() {
                editor.probe_ok = Some(false);
                editor.probe_message = Some("当前宿主未接入连接测试".to_owned());
            }
            return None;
        }
        let api = editor.draft.api;
        let api_key = editor.api_key.trim().to_owned();
        if let Some(editor) = self.provider_editor.as_mut() {
            editor.probe_in_progress = true;
            editor.probe_ok = None;
            editor.probe_message = Some(if fetch_models {
                "正在获取模型列表…".to_owned()
            } else {
                "正在测试连接…".to_owned()
            });
        }
        Some((base_url, api, api_key))
    }

    /// 应用后台探测结果：更新状态 banner、模型列表并结束进行中标记。
    pub(crate) fn finish_provider_probe(&mut self, fetch_models: bool, result: Result<Vec<String>, String>) {
        let Some(editor) = self.provider_editor.as_mut() else {
            return;
        };
        editor.probe_in_progress = false;
        match result {
            Ok(models) => {
                editor.probe_ok = Some(true);
                if fetch_models {
                    let count = models.len();
                    editor.selected_models = models.clone();
                    editor.fetched_models = models;
                    editor.probe_message = Some(if count == 0 {
                        "连接成功，但接口没有返回模型；可在下方直接填写模型 ID".to_owned()
                    } else {
                        format!("连接成功，已获取 {count} 个模型（默认全选，可取消不需要的模型）")
                    });
                } else {
                    editor.probe_message = Some(format!("连接成功，接口返回 {} 个可用模型", models.len()));
                }
            }
            Err(error) => {
                editor.probe_ok = Some(false);
                editor.probe_message = Some(format!("连接失败：{error}"));
            }
        }
    }

    /// 保存当前提供商表单（名称唯一与字段校验在本地先做，服务仍为权威校验）。
    pub fn save_provider(&mut self) -> ServiceResult<ProviderProfile> {
        self.form_error = None;
        let Some(editor) = self.provider_editor.clone() else {
            return self.fail_form(ServiceError::invalid_input("没有打开的提供商表单"));
        };
        let input = match editor.draft.validate_unique(&self.providers, editor.editing_provider_id.as_deref())
        {
            Ok(input) => input,
            Err(error) => return self.fail_form(error),
        };
        let result = match editor.editing_provider_id.as_deref() {
            Some(id) => self.service.update_provider(id, input),
            None => self.service.create_provider(input),
        };
        match result {
            Ok(profile) => {
                let existing_ids: HashSet<String> = self
                    .models
                    .iter()
                    .filter(|model| model.provider_id == profile.id)
                    .map(|model| model.model_id.to_ascii_lowercase())
                    .collect();
                let mut model_ids: Vec<String> = editor.selected_models.clone();
                for part in editor.model_id.split([',', '，', ';', '；', '\n', '\r']) {
                    let trimmed = part.trim();
                    if !trimmed.is_empty() {
                        model_ids.push(trimmed.to_owned());
                    }
                }
                let mut seen: HashSet<String> = HashSet::new();
                let mut created_ids = Vec::new();
                let mut failures = Vec::new();
                for model_id in model_ids {
                    let lowered = model_id.to_ascii_lowercase();
                    if existing_ids.contains(&lowered) || !seen.insert(lowered) {
                        continue;
                    }
                    let input = ModelInput::new(model_id.clone(), model_id.clone(), 128_000, 16_000);
                    match self.service.create_model(&profile.id, input) {
                        Ok(spec) => created_ids.push(spec.id),
                        Err(error) => failures.push(format!("{model_id}：{}", error.message())),
                    }
                }
                if let Some(first_id) = created_ids.first() {
                    let _ = self.service.set_provider_default_model(&profile.id, Some(first_id.as_str()));
                    if self.service.global_default_model().ok().flatten().is_none() {
                        let _ = self.service.set_global_default_model(Some(first_id.as_str()));
                    }
                }
                self.provider_editor = None;
                self.form_error = None;
                self.refresh_snapshot();
                if failures.is_empty() {
                    let suffix = if created_ids.is_empty() {
                        String::new()
                    } else {
                        format!("，新增 {} 个模型", created_ids.len())
                    };
                    self.success_toast(format!("已保存提供商：{}{}", profile.name, suffix));
                } else {
                    self.section_error =
                        Some(format!("提供商已保存，但部分模型未添加：{}", failures.join("；")));
                    self.success_toast(format!("已保存提供商：{}", profile.name));
                }
                Ok(profile)
            }
            Err(error) => self.fail_form(error),
        }
    }

    /// 请求删除提供商（打开确认框，不立即写入）。
    pub fn request_delete_provider(&mut self, provider_id: &str) {
        let Some(provider) = self.providers.iter().find(|provider| provider.id == provider_id) else {
            self.section_error = Some(format!("找不到提供商 {provider_id}"));
            return;
        };
        self.confirm =
            Some(ConfirmAction::DeleteProvider { id: provider.id.clone(), name: provider.name.clone() });
        self.form_error = None;
        self.section_error = None;
    }

    /// 打开新建模型表单；提供商不存在返回 false。
    pub fn start_add_model(&mut self, provider_id: &str) -> bool {
        if !self.providers.iter().any(|provider| provider.id == provider_id) {
            self.section_error = Some(format!("找不到提供商 {provider_id}"));
            return false;
        }
        self.model_editor = Some(ModelEditor {
            provider_id: provider_id.to_owned(),
            editing_model_id: None,
            draft: ModelDraft::default(),
        });
        self.form_error = None;
        self.section_error = None;
        true
    }

    /// 打开编辑模型表单；模型不存在返回 false。
    pub fn start_edit_model(&mut self, model_id: &str) -> bool {
        let Some(spec) = self.models.iter().find(|model| model.id == model_id).cloned() else {
            self.section_error = Some(format!("找不到模型 {model_id}"));
            return false;
        };
        self.model_editor = Some(ModelEditor {
            provider_id: spec.provider_id.clone(),
            editing_model_id: Some(spec.id.clone()),
            draft: ModelDraft::from_spec(&spec),
        });
        self.form_error = None;
        self.section_error = None;
        true
    }

    /// 关闭模型表单。
    pub fn cancel_model_editor(&mut self) {
        self.model_editor = None;
        self.form_error = None;
    }

    /// 保存当前模型表单（校验空、容量与同提供商重复模型 ID/名称）。
    pub fn save_model(&mut self) -> ServiceResult<ModelSpec> {
        self.form_error = None;
        let Some(editor) = self.model_editor.clone() else {
            return self.fail_form(ServiceError::invalid_input("没有打开的模型表单"));
        };
        let existing: Vec<ModelSpec> =
            self.models.iter().filter(|model| model.provider_id == editor.provider_id).cloned().collect();
        let input = match editor.draft.validate_for_provider(&existing, editor.editing_model_id.as_deref()) {
            Ok(input) => input,
            Err(error) => return self.fail_form(error),
        };
        let result = match editor.editing_model_id.as_deref() {
            Some(model_id) => self.service.update_model(model_id, input),
            None => self.service.create_model(&editor.provider_id, input),
        };
        match result {
            Ok(spec) => {
                self.model_editor = None;
                self.form_error = None;
                self.refresh_snapshot();
                self.success_toast(format!("已保存模型：{}", spec.name));
                Ok(spec)
            }
            Err(error) => self.fail_form(error),
        }
    }

    /// 请求删除模型（打开确认框）。
    pub fn request_delete_model(&mut self, model_id: &str) {
        let Some(model) = self.models.iter().find(|model| model.id == model_id) else {
            self.section_error = Some(format!("找不到模型 {model_id}"));
            return;
        };
        self.confirm = Some(ConfirmAction::DeleteModel { id: model.id.clone(), name: model.name.clone() });
        self.form_error = None;
        self.section_error = None;
    }

    /// 子代理总开关（settings.subagents.enabled）。
    pub fn set_subagents_enabled(&mut self, enabled: bool) -> ServiceResult<bool> {
        self.section_error = None;
        match self.service.set_subagents_enabled(enabled) {
            Ok(saved) => {
                self.refresh_snapshot();
                self.success_toast(if saved { "已启用子代理" } else { "已关闭子代理" });
                Ok(saved)
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 子代理默认模型；None 表示继承当前会话模型。
    pub fn set_subagent_default_model(&mut self, model_id: Option<&str>) -> ServiceResult<Option<String>> {
        self.section_error = None;
        match self.service.set_subagent_default_model(model_id) {
            Ok(saved) => {
                let message =
                    match saved.as_deref().and_then(|id| self.models.iter().find(|model| model.id == id)) {
                        Some(model) => format!("已设置子代理默认模型：{}", model.name),
                        None if saved.is_some() => {
                            format!("已设置子代理默认模型：{}", saved.as_deref().unwrap_or_default())
                        }
                        None => "已清除子代理默认模型（继承当前会话）".to_owned(),
                    };
                self.refresh_snapshot();
                self.success_toast(message);
                Ok(saved)
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 子代理默认思考强度；None 表示继承。
    pub fn set_subagent_default_thinking(&mut self, level: Option<&str>) -> ServiceResult<Option<String>> {
        self.section_error = None;
        match self.service.set_subagent_default_thinking(level) {
            Ok(saved) => {
                let message = match saved.as_deref() {
                    Some(level) => format!("已设置子代理默认思考强度：{}", thinking_level_label_zh(level)),
                    None => "已清除子代理默认思考强度（继承）".to_owned(),
                };
                self.refresh_snapshot();
                self.success_toast(message);
                Ok(saved)
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 子代理最大嵌套深度（0..=3；0 禁用派生）。
    pub fn set_subagents_max_depth(&mut self, depth: u8) -> ServiceResult<u8> {
        self.section_error = None;
        match self.service.set_subagents_max_depth(depth) {
            Ok(saved) => {
                self.refresh_snapshot();
                self.success_toast(format!("已设置最大嵌套深度：{saved} 层"));
                Ok(saved)
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 子代理最大并发数（1..=32）。
    pub fn set_subagents_max_concurrent(&mut self, value: u8) -> ServiceResult<u8> {
        self.section_error = None;
        match self.service.set_subagents_max_concurrent(value) {
            Ok(saved) => {
                self.refresh_snapshot();
                self.success_toast(format!("已设置最大并发子代理：{saved}"));
                Ok(saved)
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 选择/取消全局默认模型；None 清除默认并回退自动。
    pub fn set_global_default_model(&mut self, model_id: Option<&str>) -> ServiceResult<Option<Id>> {
        self.section_error = None;
        match self.service.set_global_default_model(model_id) {
            Ok(saved) => {
                let message =
                    match self.models.iter().find(|model| Some(model.id.as_str()) == saved.as_deref()) {
                        Some(model) => format!("已设置全局默认模型：{}", model.name),
                        None => "已清除全局默认模型（自动回退）".to_owned(),
                    };
                self.refresh_snapshot();
                self.success_toast(message);
                Ok(saved)
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 选择/取消标题取名默认模型；None 清除并回退全局默认。
    pub fn set_title_default_model(&mut self, model_id: Option<&str>) -> ServiceResult<Option<Id>> {
        self.section_error = None;
        match self.service.set_title_default_model(model_id) {
            Ok(saved) => {
                let message =
                    match self.models.iter().find(|model| Some(model.id.as_str()) == saved.as_deref()) {
                        Some(model) => format!("已设置标题取名默认模型：{}", model.name),
                        None => "已清除标题取名默认模型（回退全局默认）".to_owned(),
                    };
                self.refresh_snapshot();
                self.success_toast(message);
                Ok(saved)
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 选择/取消时间线总结默认模型；None 清除并回退全局默认。
    pub fn set_timeline_summary_default_model(
        &mut self,
        model_id: Option<&str>,
    ) -> ServiceResult<Option<Id>> {
        self.section_error = None;
        match self.service.set_timeline_summary_default_model(model_id) {
            Ok(saved) => {
                let message =
                    match self.models.iter().find(|model| Some(model.id.as_str()) == saved.as_deref()) {
                        Some(model) => format!("已设置时间线总结默认模型：{}", model.name),
                        None => "已清除时间线总结默认模型（回退全局默认）".to_owned(),
                    };
                self.refresh_snapshot();
                self.success_toast(message);
                Ok(saved)
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 设置/清除某提供商的默认模型。
    pub fn set_provider_default_model(
        &mut self,
        provider_id: &str,
        model_id: Option<&str>,
    ) -> ServiceResult<ProviderProfile> {
        self.section_error = None;
        match self.service.set_provider_default_model(provider_id, model_id) {
            Ok(profile) => {
                self.refresh_snapshot();
                self.success_toast(format!("已更新提供商默认模型：{}", profile.name));
                Ok(profile)
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 全部模型 id（按当前快照顺序）。
    pub fn all_model_ids(&self) -> Vec<Id> {
        self.models.iter().map(|model| model.id.clone()).collect()
    }

    /// 切换全局模型允许列表模式：false = 不限制（None），true = 自定义（若当前为 None 则先全选）。
    pub fn set_global_allowlist_mode(&mut self, custom: bool) -> ServiceResult<()> {
        self.section_error = None;
        let result = if custom {
            let ids = self.global_allowlist.clone().unwrap_or_else(|| self.all_model_ids());
            self.service.set_global_model_allowlist(Some(&ids)).map(|_| ())
        } else {
            self.service.set_global_model_allowlist(None).map(|_| ())
        };
        match result {
            Ok(()) => {
                self.refresh_snapshot();
                self.success_toast(if custom {
                    "已启用自定义全局模型允许列表"
                } else {
                    "已允许全部模型（不限制全局列表）"
                });
                Ok(())
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 自定义全局允许列表中切换某个模型（不在自定义模式时返回 InvalidInput）。
    pub fn toggle_global_allowed_model(&mut self, model_id: &str) -> ServiceResult<()> {
        self.section_error = None;
        let Some(current) = self.global_allowlist.clone() else {
            return self
                .fail_section(ServiceError::invalid_input("当前为允许全部模型，请先切换为自定义允许列表"));
        };
        let mut ids = current;
        if let Some(index) = ids.iter().position(|id| id == model_id) {
            ids.remove(index);
        } else {
            if !self.models.iter().any(|model| model.id == model_id) {
                return self.fail_section(ServiceError::invalid_input(format!("找不到模型 {model_id}")));
            }
            ids.push(model_id.to_owned());
        }
        match self.service.set_global_model_allowlist(Some(&ids)) {
            Ok(_) => {
                self.refresh_snapshot();
                self.success_toast("已更新全局模型允许列表");
                Ok(())
            }
            Err(error) => self.fail_section(error),
        }
    }

    fn global_allowed_ids(&self) -> Vec<Id> {
        match &self.global_allowlist {
            Some(list) => {
                list.iter().filter(|id| self.models.iter().any(|model| &model.id == *id)).cloned().collect()
            }
            None => self.all_model_ids(),
        }
    }

    /// 某一工作区可勾选的模型 id 顺序（全局允许列表与现有模型的交集；继承时等同全局允许）。
    pub fn workspace_selectable_model_ids(&self, workspace_id: &str) -> Vec<Id> {
        let global_ids = self.global_allowed_ids();
        match self.workspace_allowlist(workspace_id) {
            None => global_ids,
            Some(current) => {
                global_ids.into_iter().filter(|id| current.iter().any(|item| item == id)).collect()
            }
        }
    }

    /// 让某工作区继承全局模型允许列表（None）。
    pub fn set_workspace_allowlist_inherit(&mut self, workspace_id: &str) -> ServiceResult<()> {
        self.section_error = None;
        let Some(workspace) = self.workspaces.iter().find(|workspace| workspace.id == workspace_id).cloned()
        else {
            return self.fail_section(ServiceError::invalid_input(format!("找不到工作区 {workspace_id}")));
        };
        match self.service.set_workspace_model_allowlist(&workspace.id, None) {
            Ok(_) => {
                self.refresh_snapshot();
                self.success_toast(format!("已让工作区「{}」继承全局模型允许列表", workspace.display_name));
                Ok(())
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 把某工作区切换为自定义模型允许列表（初始为当前全局可用模型）。
    pub fn set_workspace_allowlist_custom(&mut self, workspace_id: &str) -> ServiceResult<()> {
        self.section_error = None;
        let Some(workspace) = self.workspaces.iter().find(|workspace| workspace.id == workspace_id).cloned()
        else {
            return self.fail_section(ServiceError::invalid_input(format!("找不到工作区 {workspace_id}")));
        };
        let ids = self.global_allowed_ids();
        match self.service.set_workspace_model_allowlist(&workspace.id, Some(&ids)) {
            Ok(_) => {
                self.refresh_snapshot();
                self.success_toast(format!("已为工作区「{}」启用自定义模型允许列表", workspace.display_name));
                Ok(())
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 在自定义列表模式下切换某工作区的模型；继承模式返回 InvalidInput。
    pub fn toggle_workspace_allowed_model(
        &mut self,
        workspace_id: &str,
        model_id: &str,
    ) -> ServiceResult<()> {
        self.section_error = None;
        let Some(Some(current)) = self.workspace_allowlists.get(workspace_id).cloned() else {
            return self.fail_section(ServiceError::invalid_input(
                "该工作区当前继承全局允许列表，请先切换为自定义允许列表",
            ));
        };
        let Some(workspace) = self.workspaces.iter().find(|workspace| workspace.id == workspace_id).cloned()
        else {
            return self.fail_section(ServiceError::invalid_input(format!("找不到工作区 {workspace_id}")));
        };
        let mut ids = current;
        if let Some(index) = ids.iter().position(|id| id == model_id) {
            ids.remove(index);
        } else {
            if !self.models.iter().any(|model| model.id == model_id) {
                return self.fail_section(ServiceError::invalid_input(format!("找不到模型 {model_id}")));
            }
            ids.push(model_id.to_owned());
        }
        match self.service.set_workspace_model_allowlist(&workspace.id, Some(&ids)) {
            Ok(_) => {
                self.refresh_snapshot();
                self.success_toast(format!("已更新工作区「{}」的模型允许列表", workspace.display_name));
                Ok(())
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 打开新建提示词预设表单。
    pub fn start_new_prompt(&mut self) {
        self.prompt_editor =
            Some(PromptEditor { editing_preset_id: None, is_copy: false, draft: PromptDraft::default() });
        self.form_error = None;
        self.section_error = None;
    }

    /// 打开编辑提示词预设表单；内置 Just 默认只读返回 false 并给出中文说明。
    pub fn start_edit_prompt(&mut self, preset_id: &str) -> bool {
        let Some(preset) = self.presets.iter().find(|preset| preset.id == preset_id).cloned() else {
            self.section_error = Some(format!("找不到提示词预设 {preset_id}"));
            return false;
        };
        if preset.is_builtin {
            self.section_error =
                Some("Just 默认提示词预设为只读，不能编辑；请使用复制创建可编辑的副本。".to_owned());
            return false;
        }
        self.prompt_editor = Some(PromptEditor {
            editing_preset_id: Some(preset.id.clone()),
            is_copy: false,
            draft: PromptDraft::from_preset(&preset),
        });
        self.form_error = None;
        self.section_error = None;
        true
    }

    /// 打开复制提示词预设表单（复制正文/模式/说明，生成唯一副本名称）。
    pub fn start_copy_prompt(&mut self, preset_id: &str) -> bool {
        let Some(preset) = self.presets.iter().find(|preset| preset.id == preset_id).cloned() else {
            self.section_error = Some(format!("找不到提示词预设 {preset_id}"));
            return false;
        };
        let names: Vec<&str> = self.presets.iter().map(|preset| preset.name.as_str()).collect();
        let mut draft = PromptDraft::from_preset(&preset);
        draft.name = unique_copy_name(&preset.name, &names);
        self.prompt_editor = Some(PromptEditor { editing_preset_id: None, is_copy: true, draft });
        self.form_error = None;
        self.section_error = None;
        true
    }

    /// 关闭提示词预设表单。
    pub fn cancel_prompt_editor(&mut self) {
        self.prompt_editor = None;
        self.form_error = None;
    }

    /// 保存当前提示词预设表单（自定义预设；内置 Just 默认不会进入编辑态）。
    pub fn save_prompt(&mut self) -> ServiceResult<PromptPreset> {
        self.form_error = None;
        let Some(editor) = self.prompt_editor.clone() else {
            return self.fail_form(ServiceError::invalid_input("没有打开的提示词预设表单"));
        };
        let input = match editor.draft.validate_unique(&self.presets, editor.editing_preset_id.as_deref()) {
            Ok(input) => input,
            Err(error) => return self.fail_form(error),
        };
        let result = match editor.editing_preset_id.as_deref() {
            Some(preset_id) => self.service.update_prompt_preset(preset_id, input),
            None => self.service.create_prompt_preset(input),
        };
        match result {
            Ok(preset) => {
                self.prompt_editor = None;
                self.form_error = None;
                self.selected_prompt_id = Some(preset.id.clone());
                self.refresh_snapshot();
                self.success_toast(format!("已保存提示词预设：{}", preset.name));
                Ok(preset)
            }
            Err(error) => self.fail_form(error),
        }
    }

    /// 选择用于预览的提示词预设；不存在返回 false。
    pub fn select_prompt(&mut self, preset_id: &str) -> bool {
        if self.presets.iter().any(|preset| preset.id == preset_id) {
            self.selected_prompt_id = Some(preset_id.to_owned());
            true
        } else {
            false
        }
    }

    /// 请求删除提示词预设（内置预设不可删除并给出中文说明）。
    pub fn request_delete_prompt(&mut self, preset_id: &str) {
        let Some(preset) = self.presets.iter().find(|preset| preset.id == preset_id) else {
            self.section_error = Some(format!("找不到提示词预设 {preset_id}"));
            return;
        };
        if preset.is_builtin {
            self.section_error = Some("Just 默认提示词预设为只读，不能删除。".to_owned());
            return;
        }
        self.confirm = Some(ConfirmAction::DeletePrompt { id: preset.id.clone(), name: preset.name.clone() });
        self.form_error = None;
        self.section_error = None;
    }

    /// 设置/清除全局默认提示词预设（None 表示回退 Just 默认）。
    pub fn set_global_default_prompt(&mut self, preset_id: Option<&str>) -> ServiceResult<Option<Id>> {
        self.section_error = None;
        match self.service.set_global_default_prompt_preset(preset_id) {
            Ok(saved) => {
                let name = saved
                    .as_deref()
                    .and_then(|id| self.presets.iter().find(|preset| preset.id == id))
                    .map(|preset| preset.name.clone());
                self.refresh_snapshot();
                let message = match name {
                    Some(name) => format!("已设置全局默认提示词预设：{name}"),
                    None => "已清除全局默认提示词预设（回退 Just 默认）".to_owned(),
                };
                self.success_toast(message);
                Ok(saved)
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 设置/清除某工作区的默认提示词预设（None 表示继承全局）。
    pub fn set_workspace_default_prompt(
        &mut self,
        workspace_id: &str,
        preset_id: Option<&str>,
    ) -> ServiceResult<Option<Id>> {
        self.section_error = None;
        let Some(workspace) = self.workspaces.iter().find(|workspace| workspace.id == workspace_id).cloned()
        else {
            return self.fail_section(ServiceError::invalid_input(format!("找不到工作区 {workspace_id}")));
        };
        match self.service.set_workspace_default_prompt_preset(&workspace.id, preset_id) {
            Ok(saved) => {
                self.refresh_snapshot();
                let message = match saved {
                    Some(_) => format!("已更新工作区「{}」的默认提示词预设", workspace.display_name),
                    None => format!("已让工作区「{}」继承全局提示词预设", workspace.display_name),
                };
                self.success_toast(message);
                Ok(saved)
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 直接调用服务切换全局默认权限（用于测试或宿主确认后的动作）。
    pub fn select_permission_preset(&mut self, preset: PermissionPreset) -> ServiceResult<PermissionPreset> {
        self.section_error = None;
        match self.service.set_default_permission_preset(preset) {
            Ok(saved) => {
                self.default_permission = saved;
                self.refresh_snapshot();
                self.success_toast(format!("已切换全局默认权限：{}", saved.label_zh()));
                Ok(saved)
            }
            Err(error) => self.fail_section(error),
        }
    }

    /// 处理权限选择：切到完全访问需要确认；其余预设直接写入服务。
    pub fn request_permission_preset(&mut self, preset: PermissionPreset) {
        self.section_error = None;
        self.form_error = None;
        if preset == PermissionPreset::FullAccess && self.default_permission != PermissionPreset::FullAccess {
            self.confirm = Some(ConfirmAction::SelectFullAccess);
        } else {
            let _ = self.select_permission_preset(preset);
        }
    }

    /// 注册/替换扩展视图；同一 slot 后注册者覆盖前一个，保持原有顺序。
    pub fn register_extension(&mut self, extension: SettingsExtensionView) {
        if let Some(existing) = self.extensions.iter_mut().find(|item| item.slot() == extension.slot()) {
            *existing = extension;
        } else {
            self.extensions.push(extension);
        }
    }

    /// 取消确认框。
    pub fn cancel_confirmation(&mut self) {
        self.confirm = None;
        self.form_error = None;
    }

    /// 确认当前待处理动作并执行服务写入；失败时保留确认框并内联错误。
    pub fn confirm_pending(&mut self) -> ServiceResult<()> {
        let Some(action) = self.confirm.clone() else {
            return Ok(());
        };
        self.form_error = None;
        match action {
            ConfirmAction::DeleteProvider { id, name } => match self.service.delete_provider(&id) {
                Ok(()) => {
                    self.confirm = None;
                    self.refresh_snapshot();
                    self.success_toast(format!("已删除提供商：{name}"));
                    Ok(())
                }
                Err(error) => self.fail_form(error),
            },
            ConfirmAction::DeleteModel { id, name } => match self.service.delete_model(&id) {
                Ok(()) => {
                    self.confirm = None;
                    self.refresh_snapshot();
                    self.success_toast(format!("已删除模型：{name}"));
                    Ok(())
                }
                Err(error) => self.fail_form(error),
            },
            ConfirmAction::DeletePrompt { id, name } => match self.service.delete_prompt_preset(&id) {
                Ok(()) => {
                    self.confirm = None;
                    self.refresh_snapshot();
                    self.success_toast(format!("已删除提示词预设：{name}"));
                    Ok(())
                }
                Err(error) => self.fail_form(error),
            },
            ConfirmAction::SelectFullAccess => {
                match self.service.set_default_permission_preset(PermissionPreset::FullAccess) {
                    Ok(saved) => {
                        self.default_permission = saved;
                        self.confirm = None;
                        self.form_error = None;
                        self.refresh_snapshot();
                        self.success_toast(format!("已切换全局默认权限：{}", saved.label_zh()));
                        Ok(())
                    }
                    Err(error) => self.fail_form(error),
                }
            }
            ConfirmAction::DeleteArchivedConversation { id, title } => {
                let item = self.archived_conversations.iter().find(|item| item.id == id).cloned();
                let Some(item) = item else {
                    return self.fail_form(ServiceError::not_found(format!("找不到已归档对话 {id}")));
                };
                let Some(callback) = self.on_archived_action.clone() else {
                    return self.fail_form(ServiceError::unavailable("宿主尚未接入已归档对话操作"));
                };
                match callback(ArchivedConversationAction::Delete, &item) {
                    Ok(()) => {
                        self.confirm = None;
                        self.form_error = None;
                        self.toast = Some(SettingsToast::success(format!("已删除已归档对话：{title}")));
                        self.section_error = None;
                        Ok(())
                    }
                    Err(error) => self.fail_form(error),
                }
            }
            ConfirmAction::DeleteArchivedConversations { ids } => {
                let Some(callback) = self.on_archived_action.clone() else {
                    return self.fail_form(ServiceError::unavailable("宿主尚未接入已归档对话操作"));
                };
                let mut deleted = 0usize;
                for id in &ids {
                    let Some(item) = self.archived_conversations.iter().find(|item| &item.id == id).cloned()
                    else {
                        continue;
                    };
                    if let Err(error) = callback(ArchivedConversationAction::Delete, &item) {
                        return self.fail_form(error);
                    }
                    deleted += 1;
                    self.archived_selected.remove(id);
                }
                self.archived_conversations.retain(|item| !ids.contains(&item.id));
                self.confirm = None;
                self.form_error = None;
                self.section_error = None;
                self.toast = Some(SettingsToast::success(format!("已删除 {deleted} 个已归档对话")));
                Ok(())
            }
        }
    }

    /// 分发输入框回调：把用户编辑同步到搜索词或当前表单草稿（并清除过期表单错误）。
    pub(crate) fn on_input_changed(&mut self, key: &str, text: &str) {
        match key {
            "search" => self.search_query = text.to_owned(),
            "provider.name" => {
                if let Some(editor) = self.provider_editor.as_mut() {
                    editor.draft.name = text.to_owned();
                }
                self.form_error = None;
            }
            "provider.base_url" => {
                if let Some(editor) = self.provider_editor.as_mut() {
                    editor.draft.base_url = text.to_owned();
                    editor.probe_ok = None;
                    editor.probe_message = None;
                }
                self.form_error = None;
            }
            "provider.api_key" => {
                if let Some(editor) = self.provider_editor.as_mut() {
                    editor.api_key = text.to_owned();
                    editor.probe_ok = None;
                    editor.probe_message = None;
                }
                self.form_error = None;
            }
            "provider.model_id" => {
                if let Some(editor) = self.provider_editor.as_mut() {
                    editor.model_id = text.to_owned();
                }
                self.form_error = None;
            }
            "provider.credential_name" => {
                if let Some(editor) = self.provider_editor.as_mut() {
                    editor.draft.credential_name = text.to_owned();
                }
                self.form_error = None;
            }
            "model.name" => {
                if let Some(editor) = self.model_editor.as_mut() {
                    editor.draft.name = text.to_owned();
                }
                self.form_error = None;
            }
            "model.model_id" => {
                if let Some(editor) = self.model_editor.as_mut() {
                    editor.draft.model_id = text.to_owned();
                }
                self.form_error = None;
            }
            "model.context_window" => {
                if let Some(editor) = self.model_editor.as_mut() {
                    editor.draft.context_window = text.to_owned();
                }
                self.form_error = None;
            }
            "model.max_output_tokens" => {
                if let Some(editor) = self.model_editor.as_mut() {
                    editor.draft.max_output_tokens = text.to_owned();
                }
                self.form_error = None;
            }
            "prompt.name" => {
                if let Some(editor) = self.prompt_editor.as_mut() {
                    editor.draft.name = text.to_owned();
                }
                self.form_error = None;
            }
            "prompt.description" => {
                if let Some(editor) = self.prompt_editor.as_mut() {
                    editor.draft.description = text.to_owned();
                }
                self.form_error = None;
            }
            "prompt.text" => {
                if let Some(editor) = self.prompt_editor.as_mut() {
                    editor.draft.text = text.to_owned();
                }
                self.form_error = None;
            }
            "personalization.signature" => {
                self.signature_draft = text.to_owned();
            }
            _ => {}
        }
    }

    pub(crate) fn sync_input_value(
        &mut self,
        key: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(input) = self.inputs.get(key).cloned() {
            input.update(cx, |input, cx| input.set_content(value, window, cx));
        }
    }

    pub(crate) fn ensure_input(
        &mut self,
        key: &str,
        placeholder: &str,
        cx: &mut Context<Self>,
    ) -> Entity<SettingsTextInput> {
        if let Some(input) = self.inputs.get(key) {
            return input.clone();
        }
        let theme = self.theme;
        let multiline = key == "prompt.text";
        let page = cx.entity();
        let key_owned = key.to_owned();
        let placeholder = placeholder.to_owned();
        let input = cx.new(|cx| {
            let mut input = SettingsTextInput::new(placeholder, theme, multiline, cx);
            let page = page.clone();
            let key = key_owned.clone();
            input.set_on_change(Arc::new(move |text, _window, cx| {
                page.update(cx, |page, cx| {
                    page.on_input_changed(&key, text);
                    cx.notify();
                });
            }));
            input
        });
        self.inputs.insert(key.to_owned(), input.clone());
        input
    }

    pub(crate) fn sync_provider_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.provider_editor.clone() else { return };
        let fields = [
            ("provider.name", editor.draft.name.clone(), "例如：DeepSeek 或本地兼容服务"),
            ("provider.base_url", editor.draft.base_url.clone(), "例如：https://api.example.com/v1"),
            ("provider.api_key", editor.api_key.clone(), "sk-...（仅用于本次测试，不会保存）"),
            (
                "provider.credential_name",
                editor.draft.credential_name.clone(),
                "环境变量名或 Windows 凭据管理器条目名（不是密钥）",
            ),
            ("provider.model_id", editor.model_id.clone(), "模型 ID，例如 deepseek-chat（可逗号分隔多个）"),
        ];
        for (key, value, placeholder) in fields {
            self.ensure_input(key, placeholder, cx);
            self.sync_input_value(key, &value, window, cx);
        }
    }

    pub(crate) fn sync_model_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.model_editor.clone() else { return };
        let fields = [
            ("model.name", editor.draft.name.clone(), "例如：DeepSeek Chat"),
            ("model.model_id", editor.draft.model_id.clone(), "例如：deepseek-chat"),
            ("model.context_window", editor.draft.context_window.clone(), "例如：128000"),
            ("model.max_output_tokens", editor.draft.max_output_tokens.clone(), "例如：16000"),
        ];
        for (key, value, placeholder) in fields {
            self.ensure_input(key, placeholder, cx);
            self.sync_input_value(key, &value, window, cx);
        }
    }

    pub(crate) fn sync_prompt_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.prompt_editor.clone() else { return };
        let fields = [
            ("prompt.name", editor.draft.name.clone(), "预设名称"),
            ("prompt.description", editor.draft.description.clone(), "可选说明：何时使用这个预设"),
            ("prompt.text", editor.draft.text.clone(), "在这里编辑系统提示词正文"),
        ];
        for (key, value, placeholder) in fields {
            self.ensure_input(key, placeholder, cx);
            self.sync_input_value(key, &value, window, cx);
        }
    }

    pub(crate) fn sync_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.search_query.clone();
        self.ensure_input("search", "搜索所有设置（标题、说明、关键词）", cx);
        self.sync_input_value("search", &value, window, cx);
    }
}

/// 子代理思考强度英文值的中文展示（继承由调用方单独显示）。
pub(crate) fn thinking_level_label_zh(level: &str) -> &'static str {
    match level {
        "off" => "关闭",
        "minimal" => "极简",
        "low" => "低",
        "medium" => "中",
        "high" => "高",
        "xhigh" => "极高",
        "max" => "最高",
        _ => "未知强度",
    }
}

/// 把个性签名规整为单行短文本：去掉换行、去首尾空白，并按字符截断到 [SIGNATURE_MAX_CHARS]。
pub(crate) fn normalize_signature(raw: &str) -> String {
    let single: String = raw.chars().filter(|character| *character != '\n' && *character != '\r').collect();
    single.trim().chars().take(SIGNATURE_MAX_CHARS).collect()
}
