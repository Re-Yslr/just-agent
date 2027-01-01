# JA-29 验收证据：设置中心新分类体系与真实页面（纯 UI 组件）

- 分支：`ticket/29-settings-ui`；基线：`1a52d15`；工作树：`D:/Project/just tree/29-settings-ui`
- 允许修改范围：`crates/just-settings-ui/**`、`docs/acceptance/29-settings.md`（新建）
- 结论：**自动验证全部通过**（fmt / test / clippy）；未接线项与未测项在文末如实列出。

## 1. 完成内容速览

| 项 | 结果 | 证据 |
| --- | --- | --- |
| 新 14 分类导航 | 常规、外观、配置、个性化、MCP 服务器、Git 集成、环境、工作树、浏览器使用、电脑操控、已归档对话、通知、技能与插件、关于 | `SettingsSection::ALL`（14 项）；`tests/settings_page.rs::navigation_sections_order_labels_and_legacy_normalization` |
| 配置子页 | 模型与提供商（默认）、Agent 预设、权限、工作流默认项；原渲染函数与确认模态/测试全部保留 | `ConfigSubpage`、`SettingsPage::config_subpage/set_config_subpage`、`render_config_section` |
| 旧 API 兼容 | 保留 `SettingsSection::ModelsProviders / PromptPresets / Permissions / WorkflowDefaults / Other` 隐藏兼容变体，传入即归一化到 `Config` 对应子页或 `Extensions`；`just-app` 现有调用无需改动即可编译 | `is_legacy_hidden/normalized/legacy_config_subpage`；`cargo check --offline -p just-app` 通过 |
| 默认发送行为 | `SendModeUi::Steer`（引导）为默认；`Queue`（排队）可选；全局偏好 + 输入区快捷切换由 app 共享同一字段 | `GeneralPreferences::default_send_mode` |
| Agent 预设 | 原「提示词」页面改名「Agent 预设」，保留只读 Just 默认、新建/编辑/复制/删除/预览/全局与工作区默认；常规页显示默认预设摘要并可跳到配置子页 | `render_prompts.rs`、`render_general`、`prompts.defaults` |
| 个性化 | 个性签名（单行短签、保存回调）、时间线默认展开（外观页）、Enter 换行/Shift+Enter 发送、智能列表续写、输入框全屏/拖高、提示词润色（简洁）、丝滑流式、Codex 推理滑条、模型分组收藏——均为真实偏好字段，默认全部开启 | `PersonalizationPreferences`、`AppearancePreferences::timeline_default_expanded` |
| 通知 | 四事件（完成/出错/权限审批/追问与等待）各自启用开关 + 音效（Alert/Bell/Chime/Fault 中文标签）+ 试听回调；全局音量 0–100（步进 10、f32、夹取）；系统通知、任务栏未读角标、任务栏闪烁、提醒时机（始终/仅后台或最小化/仅其他应用）；默认严格对齐用户 DSH 设置 | `NotificationUiPreferences::default`、`render_notifications_section` |
| 已归档对话 | 宿主传入真实列表条目；支持打开/取消归档/删除（删除二次确认）；空列表诚实空态；不读数据库 | `ArchivedConversationItem`、`request_archived_action`、`ConfirmAction::DeleteArchivedConversation` |
| 诚实空态 | Git / 环境 / 工作树 / 浏览器使用：统一空态（图标+标题+“尚未接入 Just Agent”说明+1–3 条能力范围），无任何假开关/假按钮；环境页额外显示真实只读信息（平台/架构/应用版本） | `unavailable_feature`、`runtime_environment_info`、`render_unavailable_section` |
| 扩展插槽 | 电脑操控通过 `settings.slot.computer-use`；MCP 服务器新增 `settings.slot.mcp-servers`；技能与插件保留 `settings.slot.skill-mcp`/`settings.slot.plugins`；任意扩展可 `with_section` 绑定到指定分类；未注册时显示诚实空态 | `BUILTIN_SLOTS`（5 项）、`slot_section`、`extension_effective_section` |
| 左侧导航 | 14 项超出一屏时可滚动；选中项自动滚动可见（`ScrollHandle::scroll_to_item`，行 `flex_none` 不被压缩） | `render_nav`、`SettingsPage::nav_scroll_offset_y`；布局探针逐分类断言选中项在滚动视口内 |
| 搜索 | 52 条内置项 + 4 条内置 slot 项（默认页共 56 条）+ 动态提供商/模型/预设/工作区/扩展；覆盖全部新分类与新字段；配置类结果带子页并可直达高亮 | `search.rs`、`SettingsSearchItem::config_subpage` |
| 视觉 | 设置页普通文本 ≥12px（`micro` 两处改 `px(12.0)`；行描述下限由 11 改 12）；Lucide 图标；无渐变；无 raw rgb/hex 颜色；沿用 just-ui token；未修改 `just-ui` | grep 审计：`rgb(/`rgba`/`hsla`/`0x` 在 `src` 中 0 命中 |

## 2. 公共 API 清单（新增/变更）

### 2.1 枚举与常量（`types.rs`，均从 crate 根导出）

| 名称 | 变体/值 | 说明 |
| --- | --- | --- |
| `SettingsSection` | 新顺序（`ALL: [Self; 14]`）：`General, Appearance, Config, Personalization, McpServers, Git, Environment, Worktrees, BrowserUse, ComputerUse, ArchivedConversations, Notifications, Extensions, About`；隐藏兼容变体：`ModelsProviders, PromptPresets, Permissions, WorkflowDefaults, Other` | 新方法：`is_legacy_hidden() -> bool`、`normalized() -> SettingsSection`、`legacy_config_subpage() -> Option<ConfigSubpage>`；`index()` 对兼容变体返回归一化分类索引 |
| `ConfigSubpage` | `ModelsProviders, AgentPresets, Permissions, WorkflowDefaults`（`ALL`） | `id() / label_zh() / icon() / from_anchor(&str) -> Option<ConfigSubpage>`（`models.`→ModelsProviders、`prompts.`→AgentPresets、`permissions.`→Permissions、`workflow.`→WorkflowDefaults） |
| `SendModeUi` | `Steer`（默认=引导）、`Queue`（排队）；`ALL=[Steer,Queue]` | `label_zh() / description_zh() / key() -> "steer"\|"queue"` |
| `NotificationEventKind` | `Completed, Failed, PermissionApproval, WaitingForInput`（`ALL`） | `label_zh() / description_zh() / key() -> "completed"\|"failed"\|"permission_approval"\|"waiting_for_input"` |
| `NotificationSound` | `Alert`（默认）、`Bell`、`Chime`、`Fault`（`ALL`） | `label_zh() / key() -> "alert"\|"bell"\|"chime"\|"fault"` |
| `NotificationTiming` | `Always`（默认）、`BackgroundOnly`、`OtherAppsOnly`（`ALL`） | `label_zh() / description_zh() / key() -> "always"\|"background_only"\|"other_apps_only"` |
| `ArchivedConversationAction` | `Open, Unarchive, Delete`（`ALL`） | `label_zh() / key() -> "open"\|"unarchive"\|"delete"` |
| 常量 | `SETTINGS_VIEW_ID = "just-settings-page"`、`SIGNATURE_MAX_CHARS = 80`、`NOTIFICATION_VOLUME_MAX = 100.0`、`NOTIFICATION_VOLUME_STEP = 10.0` | — |

### 2.2 偏好结构体（`types.rs`；全部派生 `Serialize/Deserialize` 并带 `#[serde(default)]`，旧 JSON 缺字段回落默认值）

```rust
pub struct GeneralPreferences {              // Eq + Default(derive)
    pub language: Language,                  // 既有
    pub startup: StartupBehavior,            // 既有
    pub density: Density,                    // 既有
    pub default_send_mode: SendModeUi,       // 新增；默认 Steer(引导)
}

pub struct AppearancePreferences {           // Eq + 手写 Default
    pub mode: AppearanceMode,                // 既有；默认 Dark
    pub font_size: FontSize,                 // 既有；默认 Medium
    pub reduce_motion: bool,                 // 既有；默认 false
    pub timeline_default_expanded: bool,     // 新增；默认 true（展开）
}

pub struct PersonalizationPreferences {      // PartialEq + Default
    pub signature: String,                   // 默认 ""；单行短签 ≤ SIGNATURE_MAX_CHARS
    pub enter_for_newline: bool,             // 默认 true = Enter 换行 / Shift+Enter 发送
    pub smart_list_continuation: bool,       // 默认 true
    pub fullscreen_composer: bool,           // 默认 true
    pub prompt_polish: bool,                 // 默认 true（简洁档）
    pub smooth_streaming: bool,              // 默认 true
    pub codex_reasoning_slider: bool,        // 默认 true
    pub model_group_favorites: bool,         // 默认 true
}

pub struct NotificationEventPreferences {    // Copy + Eq；Default = { enabled: true, sound: Alert }
    pub enabled: bool,
    pub sound: NotificationSound,
}

pub struct NotificationUiPreferences {       // PartialEq（含 f32，不做 Eq）；手写 Default
    pub completed: NotificationEventPreferences,          // enabled true, Alert
    pub failed: NotificationEventPreferences,             // enabled true, Fault
    pub permission_approval: NotificationEventPreferences,// enabled true, Bell
    pub waiting_for_input: NotificationEventPreferences,  // enabled true, Bell
    pub volume: f32,                                      // 100.0
    pub system_notifications: bool,                       // true
    pub taskbar_badge: bool,                              // true
    pub flash_taskbar: bool,                              // true
    pub timing: NotificationTiming,                       // Always（始终提醒，当前会话也提醒）
}
impl NotificationUiPreferences {
    pub fn clamp_volume(volume: f32) -> f32;              // 0–100；NaN→0
    pub const fn event(&self, kind: NotificationEventKind) -> &NotificationEventPreferences;
    pub fn event_mut(&mut self, kind: NotificationEventKind) -> &mut NotificationEventPreferences;
    pub fn with_clamped_volume(self) -> Self;
}

pub struct SettingsUiPreferences {           // PartialEq（不是 Eq）+ Default(derive)
    pub general: GeneralPreferences,
    pub appearance: AppearancePreferences,
    pub personalization: PersonalizationPreferences,
    pub notifications: NotificationUiPreferences,
}
impl SettingsUiPreferences { pub fn new() -> Self; }
```

### 2.3 归档、空态与环境信息（`types.rs`）

```rust
pub struct ArchivedConversationItem {        // PartialEq + Eq + Serialize/Deserialize
    pub id: String,
    pub title: String,
    pub workspace_name: Option<String>,
    pub archived_at_label: Option<String>,
    pub status_label: Option<String>,
}
impl ArchivedConversationItem {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self;
    pub fn with_workspace_name(self, workspace_name: impl Into<String>) -> Self;
    pub fn with_archived_at_label(self, archived_at_label: impl Into<String>) -> Self;
    pub fn with_status_label(self, status_label: impl Into<String>) -> Self;
}

pub struct UnavailableFeatureInfo {          // Copy
    pub section: SettingsSection,
    pub icon: Icon,
    pub title: &'static str,
    pub summary: &'static str,
    pub capabilities: &'static [&'static str],
}
pub const fn unavailable_feature(section: SettingsSection) -> Option<UnavailableFeatureInfo>;
// Some 仅用于 Git / Environment / Worktrees / BrowserUse；其余分类返回 None。

pub struct RuntimeEnvironmentInfo {          // Copy
    pub os: &'static str,                    // std::env::consts::OS
    pub arch: &'static str,                  // std::env::consts::ARCH
    pub family: &'static str,                // std::env::consts::FAMILY
    pub app_version: &'static str,           // env!("CARGO_PKG_VERSION")
}
pub const fn runtime_environment_info() -> RuntimeEnvironmentInfo;
```

`ConfirmAction` 新增变体：`DeleteArchivedConversation { id: String, title: String }`（标题「删除已归档对话」、确认按钮「永久删除对话」）。

### 2.4 回调签名（`state.rs`，crate 根导出）

```rust
pub type PreferencesChangedCallback =
    Arc<dyn Fn(&SettingsUiPreferences) -> ServiceResult<()> + Send + Sync>;        // 沿用；现携带全部新字段
pub type NotificationPreviewCallback =
    Arc<dyn Fn(NotificationEventKind, NotificationSound, f32) + Send + Sync>;       // 新增：试听（事件、音效、音量 0–100）
pub type SignatureChangedCallback =
    Arc<dyn Fn(&str) -> ServiceResult<()> + Send + Sync>;                           // 新增：个性签名保存（规整后的文本）
pub type ArchivedConversationActionCallback =
    Arc<dyn Fn(ArchivedConversationAction, &ArchivedConversationItem) -> ServiceResult<()>
        + Send + Sync>;                                                             // 新增：归档动作，Ok 表示宿主已执行
```

语义：
- `PreferencesChangedCallback`：所有偏好 setter 走此回调；回调返回 `Err` 时页面保留旧值并内联显示错误（`section_error()`）；未注入回调时只更新页内状态，不显示「已保存」Toast。
- `NotificationPreviewCallback`：页面只调用回调，不自行播放声音；未注入时 `preview_notification_sound` 返回 `Err(Unavailable("宿主尚未接入通知音效试听"))` 并写入 `section_error()`，不 panic。
- `SignatureChangedCallback`：注入后 `save_signature` **只**调用该回调（不再重复调用偏好回调）；未注入时签名随 `PreferencesChangedCallback` 的 `personalization.signature` 持久化。两种路径失败都保留旧偏好与草稿。
- `ArchivedConversationActionCallback`：打开/取消归档立即回调；删除先在页内打开确认框（`pending_confirmation() == Some(ConfirmAction::DeleteArchivedConversation{..})`），`confirm_pending()` 后才回调。回调失败保留确认框并写入 `form_error()`；宿主负责在动作成功后调用 `set_archived_conversations` 刷新列表。

### 2.5 `SettingsPage` 新增/更新方法（`state.rs`）

| 方法 | 签名 | 说明 |
| --- | --- | --- |
| 构建器 | `with_config_subpage(self, ConfigSubpage) -> Self` | 初始配置子页（默认 ModelsProviders） |
| 构建器 | `with_archived_conversations(self, Vec<ArchivedConversationItem>) -> Self` | 注入真实归档列表 |
| 构建器 | `with_on_archived_action(self, ArchivedConversationActionCallback) -> Self` | 归档动作回调 |
| 构建器 | `with_on_preview_sound(self, NotificationPreviewCallback) -> Self` | 通知试听回调 |
| 构建器 | `with_on_signature_changed(self, SignatureChangedCallback) -> Self` | 个性签名保存回调 |
| 配置子页 | `config_subpage(&self) -> ConfigSubpage`；`set_config_subpage(&mut self, ConfigSubpage)` | 切子页；若当前不在 Config 会同时进入 Config 并触发分类回调 |
| 归档 | `archived_conversations(&self) -> &[ArchivedConversationItem]`；`set_archived_conversations(&mut self, Vec<ArchivedConversationItem>)` | 读取/刷新宿主传入列表，不读 store |
| 归档动作 | `request_archived_action(&mut self, ArchivedConversationAction, conversation_id: &str) -> ServiceResult<()>` | 打开/取消归档立即回调；删除打开确认框；找不到 id 或未注入回调返回错误 |
| 签名 | `signature_draft(&self) -> &str`；`set_signature_draft(&mut self, impl Into<String>)`；`save_signature(&mut self) -> ServiceResult<()>`；`set_signature(&mut self, impl Into<String>) -> ServiceResult<()>` | 草稿输入不落库；保存时去换行、去首尾空白、按字符截断到 80 |
| 导航滚动 | `nav_scroll_offset_y(&self) -> f32`；`nav_scroll_max_offset_y(&self) -> f32` | 验证/诊断用 |
| 扩展 | `extension_section(&self, &SettingsExtensionView) -> SettingsSection` | 扩展实际归类（同 `effective_section`） |
| 通用偏好 | `set_default_send_mode(SendModeUi)`；`set_timeline_default_expanded(bool)` | 经偏好回调持久化 |
| 个性化 | `set_personalization(PersonalizationPreferences)`；`set_enter_for_newline(bool)`；`set_smart_list_continuation(bool)`；`set_fullscreen_composer(bool)`；`set_prompt_polish(bool)`；`set_smooth_streaming(bool)`；`set_codex_reasoning_slider(bool)`；`set_model_group_favorites(bool)` | 全部返回 `ServiceResult<()>` |
| 通知 | `set_notifications(NotificationUiPreferences)`；`set_notification_enabled(NotificationEventKind, bool)`；`set_notification_sound(NotificationEventKind, NotificationSound)`；`set_notification_volume(f32)`（夹取 0–100、NaN→0）；`adjust_notification_volume(f32)`（按传入增量，UI 用 ±10）；`set_notification_system_notifications(bool)`；`set_notification_taskbar_badge(bool)`；`set_notification_flash(bool)`；`set_notification_timing(NotificationTiming)`；`preview_notification_sound(NotificationEventKind) -> ServiceResult<()>` | 全部返回 `ServiceResult<()>` |
| 旧变体归一化 | `set_active_section(SettingsSection)` 对旧变体归一化到 `Config`+子页或 `Extensions`，同一 Config 内切子页不重复触发分类回调；`navigate_to_anchor` 按锚点前缀切子页 | `just-app` 现有 `SettingsSection::ModelsProviders` 等调用保持可编译、运行效果落在配置子页 |

### 2.6 搜索与插槽（`search.rs` / `extension.rs`）

```rust
pub struct SettingsSearchItem {
    pub id: String,
    pub section: SettingsSection,
    pub title: String,
    pub description: String,
    pub keywords: Vec<String>,
    pub config_subpage: Option<ConfigSubpage>,   // 新增；section == Config 时必有，其余为 None
}
impl SettingsSearchItem { pub fn with_config_subpage(self, ConfigSubpage) -> Self; }

// extension.rs
pub mod slots {
    pub const COMPUTER_USE: &str = "settings.slot.computer-use";      // → ComputerUse
    pub const MCP_SERVERS: &str = "settings.slot.mcp-servers";        // 新增 → McpServers
    pub const SKILL_MCP: &str = "settings.slot.skill-mcp";            // → Extensions
    pub const PLUGINS: &str = "settings.slot.plugins";                // → Extensions
    pub const WORKFLOW_DEFAULTS: &str = "settings.slot.workflow-defaults"; // → Config（工作流默认项子页）
}
pub fn slot_section(slot_id: &str) -> Option<SettingsSection>;        // 新增
pub fn extension_effective_section(slot_id: &str, bound: Option<SettingsSection>) -> SettingsSection; // 新增纯函数
impl SettingsExtensionView {
    pub fn with_section(self, section: SettingsSection) -> Self;      // 新增：通用 slot 绑定
    pub fn section(&self) -> Option<SettingsSection>;                 // 新增
    pub fn effective_section(&self) -> SettingsSection;               // 新增
}
```

## 3. JA-31 接线映射（宿主 `just-app` / `just-desktop`）

> 本节是 JA-31 的唯一接线依据；本票未修改 `just-app`/`just-ui`/`just-chat-ui`/`just-desktop`/后端 crate。

### 3.1 偏好字段映射（`SettingsUiPreferences` ↔ `UiPreferencesSnapshot` ↔ `just-desktop`）

| `SettingsUiPreferences` 字段 | 默认值 | app 端持久化/映射（建议键） | 消费方 |
| --- | --- | --- | --- |
| `general.language` | `SimplifiedChinese` | 现有 `language = "simplified_chinese"` | 既有 |
| `general.startup` | `RestoreLastSession` | 现有 `startup` | 既有 |
| `general.density` | `Comfortable` | 现有 `density` | 既有 |
| `general.default_send_mode` | `Steer` | 新增 `default_send_mode: "steer"\|"queue"` | 聊天输入区发送按钮行为；输入区快捷切换与设置页共用此字段（app 监听回调同步） |
| `appearance.mode` | `Dark` | 现有 `appearance` | 既有主题接线 |
| `appearance.font_size` | `Medium` | 现有 `font_size` | 既有 |
| `appearance.reduce_motion` | `false` | 现有 `reduce_motion` | 既有 |
| `appearance.timeline_default_expanded` | `true` | 新增 `timeline_default_expanded: bool` | 时间线/时间轴默认展开状态（打开对话时） |
| `personalization.signature` | `""` | 新增 `signature: String` | 侧栏左下角签名显示；点击签名进入设置页（app 侧）；上限 80 字符（页面已规整） |
| `personalization.enter_for_newline` | `true` | 新增 bool | 输入框按键：true = Enter 换行/Shift+Enter 发送；false 相反 |
| `personalization.smart_list_continuation` | `true` | 新增 bool | 输入框列表续写 |
| `personalization.fullscreen_composer` | `true` | 新增 bool | 输入框全屏/拖高 |
| `personalization.prompt_polish` | `true` | 新增 bool | 提示词润色（简洁档） |
| `personalization.smooth_streaming` | `true` | 新增 bool | 丝滑流式输出 |
| `personalization.codex_reasoning_slider` | `true` | 新增 bool | Codex 推理滑条样式 |
| `personalization.model_group_favorites` | `true` | 新增 bool | 模型分组收藏 |
| `notifications.completed` | `{enabled:true, sound:Alert}` | 新增 `notifications` 对象；键沿用 `key()`：`completed|failed|permission_approval|waiting_for_input`，值 `{ "enabled": bool, "sound": "alert"\|"bell"\|"chime"\|"fault" }` | just-desktop 事件完成通知 |
| `notifications.failed` | `{enabled:true, sound:Fault}` | 同上 | 事件失败/出错通知 |
| `notifications.permission_approval` | `{enabled:true, sound:Bell}` | 同上 | 权限审批请求通知 |
| `notifications.waiting_for_input` | `{enabled:true, sound:Bell}` | 同上 | 追问/等待操作通知 |
| `notifications.volume` | `100.0` | 新增 `volume: f32`（0–100） | just-desktop 音量（若 API 为 0.0–1.0 则除以 100） |
| `notifications.system_notifications` | `true` | 新增 bool | 是否发送系统通知；点击聚焦窗口/切会话由 app 接系统通知回调 |
| `notifications.taskbar_badge` | `true` | 新增 bool | 任务栏未读角标 |
| `notifications.flash_taskbar` | `true` | 新增 bool | 任务栏闪烁 |
| `notifications.timing` | `Always` | 新增 `timing: "always"\|"background_only"\|"other_apps_only"` | just-desktop 提醒时机门控（始终含当前会话/仅后台或最小化/仅其他应用） |

实现提示：`just-app` 现有 `UiPreferencesSnapshot` 为 JSON 持久化；在其结构体新增字段时请同时加 `#[serde(default)]`（或手写默认），以兼容旧记录。`SettingsUiPreferences` 本身已可 `serde_json` 往返（测试覆盖），也可直接把 `to_settings_ui()/from_settings_ui()` 扩展到新字段。

### 3.2 必须注入的回调 / 数据

1. `with_on_preferences_changed`：已有注入保留；把新增字段一并序列化。签名若走此路径则自动包含 `personalization.signature`；若另接 `with_on_signature_changed`，签名只走专用回调。
2. `with_on_preview_sound`：接 just-desktop 播放内置音效（`NotificationKind` + `NotificationSound::key()` + `volume`）；建议用于设置页「试听」按钮。
3. 已归档对话：
   - 快照：`page.set_archived_conversations(items)` 或 `.with_archived_conversations(items)`，`ArchivedConversationItem` 由 app 从后端归档快照映射（`id/title/workspace_name/archived_at_label/status_label`，后三项可选）。
   - 动作：`.with_on_archived_action(Arc::new(|action, item| { ... }))` 执行 Open / Unarchive / Delete；Delete 已在页面内二次确认；成功后 app 刷新快照并再次 `set_archived_conversations`。
4. 扩展视图：
   - 电脑操控保持现有 `SettingsExtensionView::new(slots::COMPUTER_USE, ...)` 注册即可，会自动出现在「电脑操控」页。
   - MCP 服务器：在 MCP 页注册 `slots::MCP_SERVERS`，或用 `SettingsExtensionView::new(任意slot或自定义id, ...).with_section(SettingsSection::McpServers)` 显式绑定（例如把 `slots::SKILL_MCP` 的视图放到 MCP 页）。
   - 技能与插件：`slots::SKILL_MCP` / `slots::PLUGINS` 仍渲染在「技能与插件」页。
   - 未注册的内置 slot 渲染诚实空态（等待宿主接入），不提供假开关。
5. 通知点击聚焦/切会话（系统通知 onclick）由 app / just-desktop 接线，本 crate 不实现。
6. 输入区「引导/排队」快捷切换、左下角个性签名显示与点击进入设置由 app 侧实现，读写同一个 `SettingsUiPreferences`。

### 3.3 旧 dev 工具 / 导航兼容

`just-app` 中 `dev_settings(Some(SettingsSection::ModelsProviders))` 等旧调用无需修改即可编译（`cargo check -p just-app` 通过），运行时会归一化到 `Config` 对应子页 / `Extensions`。建议后续迁移为：

```rust
page.set_active_section(SettingsSection::Config);
page.set_config_subpage(ConfigSubpage::ModelsProviders);
// 或直达并高亮：
page.navigate_to_anchor(SettingsSection::Config, "prompts.defaults");
```

## 4. 诚实空态与未接入边界

| 分类 | 当前内容 | 是否有可操作开关 |
| --- | --- | --- |
| Git 集成 | 统一空态：标题/说明（尚未接入 Just Agent，本阶段不可用）/3 条未来能力范围 | 无（无假开关/假按钮） |
| 环境 | 统一空态 + 真实只读运行信息卡（平台/架构/Just Agent 版本，来自 `std::env::consts` 与 `CARGO_PKG_VERSION`，不读取环境变量值） | 无 |
| 工作树 | 统一空态 + 3 条未来能力范围 | 无 |
| 浏览器使用 | 统一空态 + 3 条未来能力范围 | 无 |
| MCP 服务器 | 注册了 `slots::MCP_SERVERS` 或 `with_section(McpServers)` 扩展时渲染真实视图；否则“等待宿主接入”空态卡（说明 slot id 与注册方式） | 未注册时无 |
| 电脑操控 | 注册 `slots::COMPUTER_USE`（现有 just-computer-ui 视图）时渲染真实视图；否则“等待宿主接入”空态卡 | 未注册时无 |
| 技能与插件 | `SKILL_MCP`/`PLUGINS` 插槽 + 自定义扩展；未注册显示空态卡 | 未注册时无 |
| 已归档对话 | 宿主传入列表则渲染；空列表显示“暂无已归档对话”；动作仅经回调，不触达数据库 | 列表存在时提供打开/取消归档/删除 |

## 5. 实际验证命令与数字（本工作树）

| 命令 | 结果 | 数字/关键输出 |
| --- | --- | --- |
| `cargo fmt --all` | 通过 | 仅格式化 `crates/just-settings-ui/**`；随后 `cargo fmt --all -- --check` 无差异 |
| `cargo test --offline -p just-settings-ui` | 通过 | lib 单测 **3 passed**；`settings_page` **20 passed**；`layout_probe` **1 passed**；doctest 0 passed / 1 ignored（嵌入示例为 `ignore`）。合计 **24 passed, 0 failed, 1 ignored** |
| `cargo clippy --offline --all-targets -p just-settings-ui -- -D warnings` | 通过 | 0 warning / 0 error（其他 crate 的 manifest 警告为基线既有，不在 `-p just-settings-ui -D warnings` 内） |
| `cargo check --offline -p just-app` | 通过 | 既有 `just-app` 调用与 `SettingsUiPreferences` 字段用法未破坏 |
| 真实 GPUI 960×600 布局探针 | 通过 | `LAYOUT_PROBE_OK: 191 lines recorded at 960x600`；遍历 14 分类页面；62 个搜索锚点逐一导航均高亮且滚动可见；搜索页无横向溢出；提供商/模型/Agent 预设编辑器与确认模态（含错误态）均在视口内；14 分类选中导航项均在 `nav-scroll` 视口内（About 自动滚动 offset=-33.33 / max 41.33）；探针注入真实 `COMPUTER_USE` 扩展视图、绑定到 `McpServers` 的 `probe.mcp` 扩展视图并验证 anchor；同时注入 2 条已归档对话（含长标题与工作区/时间/状态）验证列表行不横向溢出 |

新增/更新测试清单（`tests/settings_page.rs`，20 项 = 既有 12 项 + 新增 8 项）：
- 既有 12 项更新后全绿：smoke（遍历新 `ALL`）、搜索跨分类/分组/跳转、通用/外观默认与回调回滚、主题跟随系统、提供商/模型/提示词/权限/allowlist 表单与确认、扩展 slot/关于/中文文案完整性、motion_epoch 规则、工作区交集。
- 新增 8 项：`navigation_sections_order_labels_and_legacy_normalization`、`search_covers_new_sections_fields_and_config_subpage_navigation`、`preferences_defaults_roundtrip_and_new_setters`（含 serde JSON 往返、旧 JSON 缺字段回落、回调携带新字段）、`personalization_signature_save_callbacks_and_normalization`、`notifications_four_events_volume_sound_preview_and_clamp`、`archived_conversations_actions_confirmation_and_empty_state`、`extension_slot_binding_places_views_in_new_sections`、`unavailable_sections_are_honest_empty_states_and_environment_info_is_real`。

## 6. 未测项、偏离与限制

- **未做像素/截图或人工视觉验收**：无 960×600 或 1280×800 真机截图基线；仅以真实 GPUI 布局探针验证几何边界与滚动可见性，字体渲染细节、暗/亮两套主题的观感与对比度未做像素级断言（颜色全部取 just-ui token，无 raw 颜色）。
- **未做真实音频播放 / 系统通知 / 任务栏角标与闪烁**：本 crate 只提供偏好与回调；just-desktop 的播放与系统集成由 JA-31 接线后验证，本票未运行任何真实外网调用或声音播放。
- **未接线到 just-app**：按工单禁止修改 `just-app`/`just-chat-ui`/`just-ui`/`just-desktop`/后端；所以「左下角签名显示」「输入区引导/排队快捷切换」「通知点击聚焦/切会话」「真实归档列表与动作」「真实 MCP 视图」「真实电脑操控视图」目前只在组件测试/探针中用注入回调和探针扩展验证，端到端待 JA-31。
- **归档/通知/签名的真实持久化未测**：本 crate 不写数据库；测试只验证回调参数、失败回滚与内联错误。
- **MCP / 电脑操控的真实扩展视图**：布局探针注入的是最小 `ProbeDummyView`（36px 占位视图），验证了 slot 归属/绑定/锚点渲染；just-computer-ui 真实 `ComputerUseSettingsView` 的嵌入表现与真实 MCP 页视图待 JA-31 挂载验证。
- **未做交互级 UI 自动化**（点击导航/按钮/输入框打字）：GPUI 测试为状态机单测 + 真实布局探针；按键/IME 与焦点行为沿用既有 `SettingsTextInput` 单测（3 项 lib 测试中包含 20,000 字 / 200 行滚动测试）。
- **Cargo.lock 不提交**：为偏好类型新增 `serde`（workspace 已有版本）依赖与 `serde_json`（dev-dependency，workspace 已有版本）；按工单 `Cargo.lock` 不 stage/commit，工作树中本地 `Cargo.lock` 的变动不会进入提交，后续集成时由主线重新生成。
- **设计取舍**：配置内子页用本地 state `config_subpage`（不新增导航项）；「密度」保留在常规页（外观描述里提及），「时间线默认展开」放在外观页并在搜索与个性化页脚注中可发现；丝滑流式/模型分组收藏以真实 bool 字段落位（未做「均衡/丝滑」多档枚举）；主题/图标全部沿用 just-ui 既有 token 与 Lucide 集合，未新增/改名图标。
- **DSH 参考**：仅按工单中用户已确认的 DSH 通知默认值建模（四事件、始终提醒、任务栏角标+闪烁、音量 100%、alert/bell/fault 映射），未从本机 DSH 安装包复制代码、密钥或配置。

## 7. JA-32 后续变更（集成后更新）

> 以上 JA-29 记录保留为当时基线；JA-32 四路合并后设置页的增量如下，最新集成验证见 [JA-32 验收文档](<32-extension-platform.md>)。

- `SettingsSection::ALL` 仍为 **14 项**，当前顺序/标签：常规 / 外观 / 配置 / 个性化 / Git 集成 / 环境 / 工作树 / 浏览器使用 / 电脑操控 / 已归档对话 / 通知 / 技能与插件 / 钩子与扩展 / 关于。新增「钩子与扩展」（`SettingsSection::Hooks`，`/hooks` 与启动审查模态进入同一视图）；`McpServers` 保留为隐藏兼容变体（搜索仍保留旧别名）。
- `ConfigSubpage::ALL` 由 4 项扩为 **6 项**：模型与提供商 / 默认模型 / Agent 预设 / 权限 / 工作流默认项 / 子代理（默认模型/思考、启用、最大深度 0–3、最大并发默认 8/上限 32，真实读写 `SettingsService`）。
- 环境页不再是空态：真实显示 PowerShell 7（路径/版本/来源/状态/覆盖路径）、Node、pi、Just 版本与当前模型命令工具状态，支持保存/恢复 pwsh7 路径并做版本校验；Python/OS 等未实装项仍诚实说明。
- 技能与插件页由真实目录视图替换：顶部“技能｜连接器”分段、发现/全局/项目（连接器为服务器/全局/项目）、三态组开关、自定义根、导入、迁移向导与真实连接状态/工具列表；`BUILTIN_SLOTS` 扩为 **6 项**（含连接器服务器与 Hooks 相关插槽），旧占位卡/占位文案移除。
- 新增 `just-ui::controls` 可复用控件（提示条、工具提示、三态复选框、分段页签、悬停浮层与键盘激活按钮）；设置搜索锚点与内置项随新页面更新，真实 960×600 `layout_probe` 现覆盖 **80 个 anchor case**、`209 lines`（原 62 anchors / 191 lines），`settings_page` 测试保留并合并 01/02/03/04 的断言（`settings_sections=14`）。
