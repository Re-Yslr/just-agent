//! Just Agent 的中文设置中心 GPUI 组件（JA-11 / JA-29）。
//!
//! 提供可嵌入的 Codex 式整窗设置页：左侧分类导航、顶部全设置搜索、右侧 max-width 行式分组表单。
//! JA-29 起导航采用 14 个新分类：常规、外观、配置（内部子页：模型与提供商 / Agent 预设 / 权限 /
//! 工作流默认项）、个性化（个性签名与输入交互偏好）、MCP 服务器、Git、环境、工作树、浏览器使用、
//! 电脑操控、已归档对话、通知、技能与插件、关于；无底层能力的页面显示诚实空态，不提供假开关。
//!
//! 设计边界：
//! - 只读依赖 just-contracts、just-settings、just-ui 的公开 API；不访问网络、不写凭据明文、不使用全局单例；
//! - 模型/提供商/Agent 预设（提示词预设）/权限/allowlist 的写入全部经 SettingsService；
//!   通用/外观/个性化/通知偏好通过构造参数和回调由宿主持久化；
//! - 已归档对话列表由宿主通过 `set_archived_conversations` 传入，动作通过回调由宿主执行；
//! - 通知试听、个性签名回调均由宿主通过 builder 注入；未注入时不 panic，显示诚实提示。
//!
//! 嵌入示例（JA-12 把 SettingsPage 作为右侧整窗页面挂载）：
//!
//! ```ignore
//! use just_settings::SettingsService;
//! use just_settings_ui::SettingsPage;
//! use just_store::SqliteStore;
//!
//! let service = SettingsService::new(SqliteStore::open(":memory:")?);
//! let page = cx.new(|_| SettingsPage::new(service));
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod extension;
mod probe;
mod render;
mod render_models;
mod render_permissions;
mod render_prompts;
mod render_sections;
mod render_subagents;
mod search;
mod state;
mod text_input;
mod types;
mod validation;

pub use extension::{
    BUILTIN_SLOTS, SettingsExtensionView, SettingsSlotInfo, builtin_slot, extension_effective_section,
    slot_section, slots,
};
pub use probe::LayoutProbe;
pub use search::{SettingsSearchItem, SettingsSearchResult, group_search_results, search_settings};
pub use state::{
    ArchivedConversationActionCallback, CloseCallback, ConfirmAction, ModelEditor,
    NotificationPreviewCallback, PreferencesChangedCallback, PromptEditor, ProviderEditor,
    ProviderModelsCallback, SectionChangedCallback, SettingsPage, SignatureChangedCallback,
};
pub use types::{
    AppearanceMode, AppearancePreferences, ArchivedConversationAction, ArchivedConversationItem,
    ConfigSubpage, Density, FontSize, GeneralPreferences, Language, NOTIFICATION_VOLUME_MAX,
    NOTIFICATION_VOLUME_STEP, NotificationEventKind, NotificationEventPreferences, NotificationSound,
    NotificationTiming, NotificationUiPreferences, PersonalizationPreferences, RuntimeEnvironmentInfo,
    SETTINGS_VIEW_ID, SIGNATURE_MAX_CHARS, SendModeUi, SettingsAboutInfo, SettingsSection, SettingsToast,
    SettingsUiPreferences, StartupBehavior, UnavailableFeatureInfo, permission_preset_behavior_zh,
    runtime_environment_info, unavailable_feature,
};
pub use validation::{CredentialChoice, ModelDraft, PromptDraft, ProviderDraft, unique_copy_name};
