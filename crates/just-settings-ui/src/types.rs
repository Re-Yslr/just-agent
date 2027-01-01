//! 设置页的纯 UI 类型、分区、偏好与关于信息。
//!
//! 这些类型不访问服务、不持有全局状态；[crate::SettingsPage] 把它们与服务快照组合起来。
//! 偏好类型实现 `serde::Serialize` / `Deserialize`（缺失字段回落到 `Default`）以便宿主持久化；
//! 所有偏好都是纯数据，不由本 crate 直接读写数据库。

use just_contracts::PermissionPreset;
use just_ui::components::ToastKind;
use just_ui::icons::Icon;
use just_ui::theme::ThemeMode;
use serde::{Deserialize, Serialize};

/// 设置页的固定 GPUI 视图 id（宿主嵌入/测试定位使用）。
pub const SETTINGS_VIEW_ID: &str = "just-settings-page";

/// 个性签名允许的最大字符数（单行短签名）。
pub const SIGNATURE_MAX_CHARS: usize = 80;

/// 通知音量的合法上限（百分比）。
pub const NOTIFICATION_VOLUME_MAX: f32 = 100.0;

/// 通知音量步进（百分比）。
pub const NOTIFICATION_VOLUME_STEP: f32 = 10.0;

/// 内置设置分类，顺序即左侧导航顺序。
///
/// JA-29 起导航采用新的 14 分类体系；旧的 `ModelsProviders` / `PromptPresets` / `Permissions` /
/// `WorkflowDefaults` / `Other` 变体仅为公共 API 兼容而保留，不再出现在 `ALL` 中，
/// 传入 [crate::SettingsPage::set_active_section] 时会被归一化到 `Config` 的对应子页或 `Extensions`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsSection {
    /// 常规（语言、启动行为、信息密度、默认发送行为与默认 Agent 预设）。
    #[default]
    General,
    /// 外观（主题模式、字号、减少动态效果、时间线默认展开）。
    Appearance,
    /// 配置：内部子页承载模型与提供商、Agent 预设、权限、工作流默认项。
    Config,
    /// 个性化（个性签名、时间线与输入交互偏好）。
    Personalization,
    /// MCP 服务器（扩展插槽视图或诚实空态）。
    McpServers,
    /// Git（尚未接入，诚实空态）。
    Git,
    /// 环境（只读环境信息；可编辑环境尚未接入）。
    Environment,
    /// 工作树（尚未接入，诚实空态）。
    Worktrees,
    /// 浏览器使用（尚未接入，诚实空态）。
    BrowserUse,
    /// 电脑操控（现有电脑操作设置扩展插槽）。
    ComputerUse,
    /// 已归档对话（宿主传入真实列表并执行动作）。
    ArchivedConversations,
    /// 通知（四事件开关、音效、音量、系统通知、任务栏徽标/闪烁与提醒时机）。
    Notifications,
    /// 技能与插件 / 扩展（原其他分组：Skill 与 MCP、插件及其它扩展插槽）。
    Extensions,
    /// Hooks 与扩展（声明式 Hooks + pi TS 扩展治理；与 /hooks 共用管理视图）。
    Hooks,
    /// 关于（版本、许可证、构建信息）。
    About,
    /// 兼容变体：旧「模型与提供商」分类，归一化到 [ConfigSubpage::ModelsProviders]。
    ModelsProviders,
    /// 兼容变体：旧「提示词」分类，归一化到 [ConfigSubpage::AgentPresets]。
    PromptPresets,
    /// 兼容变体：旧「权限」分类，归一化到 [ConfigSubpage::Permissions]。
    Permissions,
    /// 兼容变体：旧「工作流默认项」分类，归一化到 [ConfigSubpage::WorkflowDefaults]。
    WorkflowDefaults,
    /// 兼容变体：旧「其他」分类，归一化到 [Self::Extensions]。
    Other,
}

impl SettingsSection {
    /// 全部内置可导航分类（顺序即导航顺序；不含仅为兼容保留的旧变体）。
    ///
    /// 暂时舍弃 Git 集成 / 工作树 / 浏览器使用三个入口（按用户要求注释隐藏）；
    /// 枚举变体保留用于旧偏好反序列化，`normalized()` 会把它们落到「常规」。
    pub const ALL: [Self; 11] = [
        Self::General,
        Self::Appearance,
        Self::Config,
        Self::Personalization,
        // Self::Git, // 暂时舍弃：Git 集成入口隐藏
        Self::Environment,
        // Self::Worktrees, // 暂时舍弃：工作树入口隐藏
        // Self::BrowserUse, // 暂时舍弃：浏览器使用入口隐藏
        Self::ComputerUse,
        Self::ArchivedConversations,
        Self::Notifications,
        Self::Extensions,
        Self::Hooks,
        Self::About,
    ];

    /// 稳定的英文 id，用于元素 id、导航键与宿主日志。
    pub const fn id(self) -> &'static str {
        match self {
            Self::General => "settings-general",
            Self::Appearance => "settings-appearance",
            Self::Config => "settings-config",
            Self::Personalization => "settings-personalization",
            Self::McpServers => "settings-mcp-servers",
            Self::Git => "settings-git",
            Self::Environment => "settings-environment",
            Self::Worktrees => "settings-worktrees",
            Self::BrowserUse => "settings-browser-use",
            Self::ComputerUse => "settings-computer-use",
            Self::ArchivedConversations => "settings-archived-conversations",
            Self::Notifications => "settings-notifications",
            Self::Extensions => "settings-extensions",
            Self::Hooks => "settings-hooks",
            Self::About => "settings-about",
            Self::ModelsProviders => "settings-models",
            Self::PromptPresets => "settings-prompts",
            Self::Permissions => "settings-permissions",
            Self::WorkflowDefaults => "settings-workflow-defaults",
            Self::Other => "settings-other",
        }
    }

    /// 左侧导航显示的中文分类名。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::General => "常规",
            Self::Appearance => "外观",
            Self::Config => "配置",
            Self::Personalization => "个性化",
            Self::McpServers => "MCP 服务器",
            Self::Git => "Git 集成",
            Self::Environment => "环境",
            Self::Worktrees => "工作树",
            Self::BrowserUse => "浏览器使用",
            Self::ComputerUse => "电脑操控",
            Self::ArchivedConversations => "已归档对话",
            Self::Notifications => "通知",
            Self::Extensions => "技能与插件",
            Self::Hooks => "钩子与扩展",
            Self::About => "关于",
            Self::ModelsProviders => "模型与提供商",
            Self::PromptPresets => "Agent 预设",
            Self::Permissions => "权限",
            Self::WorkflowDefaults => "工作流默认项",
            Self::Other => "其他",
        }
    }

    /// 导航与搜索分类使用的 Lucide 图标。
    pub const fn icon(self) -> Icon {
        match self {
            Self::General => Icon::SlidersHorizontal,
            Self::Appearance => Icon::Palette,
            Self::Config => Icon::Settings,
            Self::Personalization => Icon::Paintbrush,
            Self::McpServers => Icon::Plug,
            Self::Git => Icon::GitFork,
            Self::Environment => Icon::Terminal,
            Self::Worktrees => Icon::FolderTree,
            Self::BrowserUse => Icon::Globe,
            Self::ComputerUse => Icon::Monitor,
            Self::ArchivedConversations => Icon::Archive,
            Self::Notifications => Icon::Bell,
            Self::Extensions => Icon::Blocks,
            Self::Hooks => Icon::Shield,
            Self::About => Icon::CircleHelp,
            Self::ModelsProviders => Icon::Cpu,
            Self::PromptPresets => Icon::FileText,
            Self::Permissions => Icon::Shield,
            Self::WorkflowDefaults => Icon::Workflow,
            Self::Other => Icon::Blocks,
        }
    }

    /// 分类在顺序中的索引（分组排序使用；兼容变体映射到其归一化分类的索引）。
    pub const fn index(self) -> usize {
        match self {
            Self::General => 0,
            Self::Appearance => 1,
            Self::Config | Self::ModelsProviders | Self::PromptPresets | Self::Permissions => 2,
            Self::WorkflowDefaults => 2,
            Self::Personalization => 3,
            Self::Environment => 4,
            Self::ComputerUse => 5,
            Self::ArchivedConversations => 6,
            Self::Notifications => 7,
            Self::Extensions | Self::Other | Self::McpServers => 8,
            Self::Hooks => 9,
            Self::About => 10,
            // 暂时舍弃的三类不在导航中；旧值经 normalized() 已落到 General。
            Self::Git | Self::Worktrees | Self::BrowserUse => 0,
        }
    }

    /// 分类下的一行说明，用于搜索与无结果提示。
    pub const fn description_zh(self) -> &'static str {
        match self {
            Self::General => "语言、启动行为、信息密度、默认发送行为与默认 Agent 预设",
            Self::Appearance => "浅色、深色、跟随系统、字号、减少动态效果与时间线默认展开",
            Self::Config => "模型与提供商、Agent 预设（系统提示词）、权限与工作流默认项",
            Self::Personalization => "个性签名、时间线与输入交互偏好",
            Self::McpServers => "MCP 服务器连接与工具视图（扩展插槽或诚实空态）",
            Self::Git => "Git 集成（尚未接入 Just Agent，本阶段不可用）",
            Self::Environment => "工具链检测与 PowerShell 7 路径（按工作区环境变量尚未接入）",
            Self::Worktrees => "工作树管理（尚未接入 Just Agent，本阶段不可用）",
            Self::BrowserUse => "浏览器使用设置（尚未接入 Just Agent，本阶段不可用）",
            Self::ComputerUse => "电脑操作权限与行为设置",
            Self::ArchivedConversations => "查看已归档对话，并取消归档、打开或删除",
            Self::Notifications => "完成、出错、权限审批与追问提醒的通知偏好",
            Self::Extensions => "技能与插件（Skill/MCP、插件）及其他扩展插槽",
            Self::Hooks => "声明式钩子与 pi TS 扩展的信任、启停、问题与管理",
            Self::About => "版本、许可证与构建信息",
            Self::ModelsProviders => "提供商、模型能力与默认模型",
            Self::PromptPresets => "Agent 预设（系统提示词）文本预览与默认范围",
            Self::Permissions => "全局默认权限与工作区模型允许列表",
            Self::WorkflowDefaults => "工作流默认模型、权限与节点行为占位",
            Self::Other => "电脑操作、Skill/MCP、插件等扩展插槽",
        }
    }

    /// 是否为仅为公共 API 兼容保留、不出现在导航中的旧分类。
    pub const fn is_legacy_hidden(self) -> bool {
        matches!(
            self,
            Self::McpServers
                | Self::ModelsProviders
                | Self::PromptPresets
                | Self::Permissions
                | Self::WorkflowDefaults
                | Self::Other
                | Self::Git
                | Self::Worktrees
                | Self::BrowserUse
        )
    }

    /// 把旧分类归一化为新导航分类：旧配置类变体落到 [Self::Config]，`Other` 落到 [Self::Extensions]。
    pub const fn normalized(self) -> Self {
        match self {
            Self::ModelsProviders | Self::PromptPresets | Self::Permissions | Self::WorkflowDefaults => {
                Self::Config
            }
            Self::Other | Self::McpServers => Self::Extensions,
            // 暂时舍弃的三个入口：旧偏好落到「常规」，不显示空态页。
            Self::Git | Self::Worktrees | Self::BrowserUse => Self::General,
            other => other,
        }
    }

    /// 旧分类对应的配置子页；旧 `Other` 返回 None（归一化为 Extensions）。
    pub const fn legacy_config_subpage(self) -> Option<ConfigSubpage> {
        match self {
            Self::ModelsProviders => Some(ConfigSubpage::ModelsProviders),
            Self::PromptPresets => Some(ConfigSubpage::AgentPresets),
            Self::Permissions => Some(ConfigSubpage::Permissions),
            Self::WorkflowDefaults => Some(ConfigSubpage::WorkflowDefaults),
            _ => None,
        }
    }
}

/// 「配置」分类内部子页（本地 state `config_subpage`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSubpage {
    /// 模型与提供商（默认打开的第一个子页）。
    #[default]
    ModelsProviders,
    /// 默认模型：全局默认、标题生成、时间线总结与全局模型允许列表。
    DefaultModels,
    /// Agent 预设（原提示词预设 / 系统提示词）。
    AgentPresets,
    /// 权限。
    Permissions,
    /// 工作流默认项。
    WorkflowDefaults,
    /// 子代理：默认模型/思考强度/嵌套深度/并发与启用开关。
    Subagent,
}

impl ConfigSubpage {
    /// 全部子页（顺序即标签顺序）。
    pub const ALL: [Self; 6] = [
        Self::ModelsProviders,
        Self::DefaultModels,
        Self::AgentPresets,
        Self::Permissions,
        Self::WorkflowDefaults,
        Self::Subagent,
    ];

    /// 稳定英文 id（元素 id 与测试定位）。
    pub const fn id(self) -> &'static str {
        match self {
            Self::ModelsProviders => "config-models",
            Self::DefaultModels => "config-default-models",
            Self::AgentPresets => "config-presets",
            Self::Permissions => "config-permissions",
            Self::WorkflowDefaults => "config-workflow",
            Self::Subagent => "config-subagent",
        }
    }

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::ModelsProviders => "模型与提供商",
            Self::DefaultModels => "默认模型",
            Self::AgentPresets => "Agent 预设",
            Self::Permissions => "权限",
            Self::WorkflowDefaults => "工作流默认项",
            Self::Subagent => "子代理",
        }
    }

    /// Lucide 图标。
    pub const fn icon(self) -> Icon {
        match self {
            Self::ModelsProviders => Icon::Cpu,
            Self::DefaultModels => Icon::SlidersHorizontal,
            Self::AgentPresets => Icon::FileText,
            Self::Permissions => Icon::Shield,
            Self::WorkflowDefaults => Icon::Workflow,
            Self::Subagent => Icon::Bot,
        }
    }

    /// 按搜索锚点前缀推断子页（`models.*` / `defaults.*` / `prompts.*` / `permissions.*` / `workflow.*`）。
    pub fn from_anchor(anchor: &str) -> Option<Self> {
        if anchor == "models.default-model" || anchor == "models.allowlist" || anchor.starts_with("defaults.")
        {
            Some(Self::DefaultModels)
        } else if anchor.starts_with("models.") {
            Some(Self::ModelsProviders)
        } else if anchor.starts_with("prompts.") {
            Some(Self::AgentPresets)
        } else if anchor.starts_with("permissions.") {
            Some(Self::Permissions)
        } else if anchor.starts_with("workflow.") {
            Some(Self::WorkflowDefaults)
        } else if anchor.starts_with("subagents.") {
            Some(Self::Subagent)
        } else {
            None
        }
    }
}

/// 界面语言；首版仅提供简体中文，保持类型可扩展。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    /// 简体中文（默认）。
    #[default]
    SimplifiedChinese,
}

impl Language {
    /// 显示名称。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::SimplifiedChinese => "简体中文（默认）",
        }
    }
}

/// 启动时的行为偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupBehavior {
    /// 恢复上次工作区与对话（默认）。
    #[default]
    RestoreLastSession,
    /// 每次启动进入空白新对话。
    NewConversation,
}

impl StartupBehavior {
    /// 全部可选值。
    pub const ALL: [Self; 2] = [Self::RestoreLastSession, Self::NewConversation];

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::RestoreLastSession => "恢复上次工作区与对话",
            Self::NewConversation => "打开新的空白对话",
        }
    }

    /// 行内说明。
    pub const fn description_zh(self) -> &'static str {
        match self {
            Self::RestoreLastSession => "启动后回到上次使用的工作区与对话，减少重复打开。",
            Self::NewConversation => "启动后直接进入新的空白对话，不自动打开历史记录。",
        }
    }
}

/// 默认发送行为：引导（Steer）或排队（Queue）。用户已确认默认引导。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendModeUi {
    /// 引导：立即并入当前运行中的回复（默认）。
    #[default]
    Steer,
    /// 排队：等当前回合结束后再发送。
    Queue,
}

impl SendModeUi {
    /// 全部可选值（顺序：引导、排队）。
    pub const ALL: [Self; 2] = [Self::Steer, Self::Queue];

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Steer => "引导",
            Self::Queue => "排队",
        }
    }

    /// 行内说明。
    pub const fn description_zh(self) -> &'static str {
        match self {
            Self::Steer => "发送后立即引导当前进行中的回复，不必等它结束。",
            Self::Queue => "把消息排入队列，等当前回合结束后再按顺序发送。",
        }
    }

    /// 稳定英文键（宿主映射使用）。
    pub const fn key(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::Queue => "queue",
        }
    }
}

/// 设置页的信息密度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    /// 紧凑。
    Compact,
    /// 标准（默认）。
    #[default]
    Comfortable,
    /// 宽松。
    Spacious,
}

impl Density {
    /// 全部可选值。
    pub const ALL: [Self; 3] = [Self::Compact, Self::Comfortable, Self::Spacious];

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Compact => "紧凑",
            Self::Comfortable => "标准",
            Self::Spacious => "宽松",
        }
    }

    /// 界面说明。
    pub const fn description_zh(self) -> &'static str {
        match self {
            Self::Compact => "更少的留白，一屏显示更多设置行。",
            Self::Comfortable => "平衡留白与信息密度，适合日常使用。",
            Self::Spacious => "更宽松的行距与分组间距，阅读更轻松。",
        }
    }
}

/// 外观主题模式（对应 just-ui 浅/深/跟随系统）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppearanceMode {
    /// 浅色。
    Light,
    /// 深色（默认，与现有壳层一致）。
    #[default]
    Dark,
    /// 跟随系统；由调用方传入系统当前主题解析。
    FollowSystem,
}

impl AppearanceMode {
    /// 全部可选值。
    pub const ALL: [Self; 3] = [Self::Light, Self::Dark, Self::FollowSystem];

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Light => "浅色",
            Self::Dark => "深色",
            Self::FollowSystem => "跟随系统",
        }
    }

    /// 解析为 just-ui 的具体主题模式。
    pub const fn resolve(self, system_theme: ThemeMode) -> ThemeMode {
        match self {
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
            Self::FollowSystem => system_theme,
        }
    }
}

/// 设置页字号档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontSize {
    /// 小号（基础 13px）。
    Small,
    /// 标准（基础 14px，默认）。
    #[default]
    Medium,
    /// 大号（基础 16px）。
    Large,
}

impl FontSize {
    /// 全部可选值。
    pub const ALL: [Self; 3] = [Self::Small, Self::Medium, Self::Large];

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Small => "小",
            Self::Medium => "标准",
            Self::Large => "大",
        }
    }

    /// 基础字号（像素）。
    pub const fn base_px(self) -> f32 {
        match self {
            Self::Small => 13.0,
            Self::Medium => 14.0,
            Self::Large => 16.0,
        }
    }
}

/// 通用偏好。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralPreferences {
    /// 界面语言，默认简体中文。
    pub language: Language,
    /// 启动行为。
    pub startup: StartupBehavior,
    /// 信息密度。
    pub density: Density,
    /// 默认发送行为：引导（Steer，默认）或排队（Queue）。
    pub default_send_mode: SendModeUi,
    /// 点击关闭按钮时最小化到系统托盘而不是退出应用；默认开启。
    pub minimize_to_tray: bool,
    /// 上下文自动压缩开关；默认开启。
    pub auto_compaction: bool,
    /// 上下文自动压缩阈值（占上下文窗口百分比，默认 80，范围 10–95）。
    pub compaction_threshold: u8,
}

impl Default for GeneralPreferences {
    fn default() -> Self {
        Self {
            language: Language::default(),
            startup: StartupBehavior::default(),
            density: Density::default(),
            default_send_mode: SendModeUi::default(),
            minimize_to_tray: true,
            auto_compaction: true,
            compaction_threshold: 80,
        }
    }
}

/// 外观偏好。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearancePreferences {
    /// 主题模式，默认深色。
    pub mode: AppearanceMode,
    /// 字号档位，默认标准。
    pub font_size: FontSize,
    /// 是否减少动态效果；默认 false。
    pub reduce_motion: bool,
    /// 时间线默认展开；默认 true（展开）。关闭后时间线默认收起。
    pub timeline_default_expanded: bool,
}

impl Default for AppearancePreferences {
    fn default() -> Self {
        Self {
            mode: AppearanceMode::default(),
            font_size: FontSize::default(),
            reduce_motion: false,
            timeline_default_expanded: true,
        }
    }
}

/// 个性化偏好：个性签名与输入/交互偏好（对应 tweakeroo 已启用的开关，默认全部开启）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersonalizationPreferences {
    /// 左下角显示的个性签名（单行短文本，最多 [SIGNATURE_MAX_CHARS] 字符）。
    pub signature: String,
    /// true = Enter 换行、Shift+Enter 发送（默认，与 tweakeroo 已启用设置一致）；false 反过来。
    pub enter_for_newline: bool,
    /// 智能列表续写（有序/无序列表自动续写）。
    pub smart_list_continuation: bool,
    /// 输入框全屏 / 可拖高。
    pub fullscreen_composer: bool,
    /// 提示词润色（简洁档）。
    pub prompt_polish: bool,
    /// 丝滑流式输出。
    pub smooth_streaming: bool,
    /// Codex 风格推理滑条。
    pub codex_reasoning_slider: bool,
    /// 模型分组收藏。
    pub model_group_favorites: bool,
}

impl Default for PersonalizationPreferences {
    fn default() -> Self {
        Self {
            signature: String::new(),
            enter_for_newline: true,
            smart_list_continuation: true,
            fullscreen_composer: true,
            prompt_polish: true,
            smooth_streaming: true,
            codex_reasoning_slider: true,
            model_group_favorites: true,
        }
    }
}

/// 通知事件种类（跟随 DSH 四个事件）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationEventKind {
    /// 任务完成。
    Completed,
    /// 任务出错（失败）。
    Failed,
    /// 权限审批。
    PermissionApproval,
    /// 追问或等待操作（需要用户输入）。
    WaitingForInput,
}

impl NotificationEventKind {
    /// 全部事件（顺序：完成、出错、权限审批、追问与等待）。
    pub const ALL: [Self; 4] =
        [Self::Completed, Self::Failed, Self::PermissionApproval, Self::WaitingForInput];

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Completed => "完成",
            Self::Failed => "出错（失败）",
            Self::PermissionApproval => "权限审批",
            Self::WaitingForInput => "追问或等待操作",
        }
    }

    /// 行内说明。
    pub const fn description_zh(self) -> &'static str {
        match self {
            Self::Completed => "任务/回合正常结束时提醒。",
            Self::Failed => "任务/回合出错或失败时提醒，默认使用 Fault 音效。",
            Self::PermissionApproval => "代理请求权限审批（需要允许或拒绝）时提醒。",
            Self::WaitingForInput => "代理追问用户或等待操作时提醒。",
        }
    }

    /// 稳定英文键（宿主映射使用）。
    pub const fn key(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::PermissionApproval => "permission_approval",
            Self::WaitingForInput => "waiting_for_input",
        }
    }
}

/// 通知内置音效（中文标签；对应 DSH 的 alert / bell / chime / fault 等内置名）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationSound {
    /// Alert（提醒）。
    #[default]
    Alert,
    /// Bell（铃音）。
    Bell,
    /// Chime（和弦）。
    Chime,
    /// Fault（故障）。
    Fault,
}

impl NotificationSound {
    /// 全部内置音效。
    pub const ALL: [Self; 4] = [Self::Alert, Self::Bell, Self::Chime, Self::Fault];

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Alert => "提醒（Alert）",
            Self::Bell => "铃音（Bell）",
            Self::Chime => "和弦（Chime）",
            Self::Fault => "故障（Fault）",
        }
    }

    /// 稳定英文键（宿主映射到 just-desktop 内置音频名）。
    pub const fn key(self) -> &'static str {
        match self {
            Self::Alert => "alert",
            Self::Bell => "bell",
            Self::Chime => "chime",
            Self::Fault => "fault",
        }
    }
}

/// 提醒时机。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationTiming {
    /// 始终提醒（当前会话也提醒；默认，对应用户 DSH 设置）。
    #[default]
    Always,
    /// 仅后台或最小化时提醒。
    BackgroundOnly,
    /// 仅其他应用处于前台时提醒。
    OtherAppsOnly,
}

impl NotificationTiming {
    /// 全部可选值。
    pub const ALL: [Self; 3] = [Self::Always, Self::BackgroundOnly, Self::OtherAppsOnly];

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Always => "始终提醒",
            Self::BackgroundOnly => "仅后台或最小化时",
            Self::OtherAppsOnly => "仅其他应用时",
        }
    }

    /// 行内说明。
    pub const fn description_zh(self) -> &'static str {
        match self {
            Self::Always => "无论 Just Agent 是否在前台、是否当前会话，都发出提醒。",
            Self::BackgroundOnly => "仅当 Just Agent 在后台或窗口最小化时提醒；当前前台会话不打扰。",
            Self::OtherAppsOnly => "仅当其他应用处于前台时提醒；正在使用 Just Agent 时不打扰。",
        }
    }

    /// 稳定英文键。
    pub const fn key(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::BackgroundOnly => "background_only",
            Self::OtherAppsOnly => "other_apps_only",
        }
    }
}

/// 单个通知事件的偏好：启用开关 + 音效。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationEventPreferences {
    /// 是否启用该事件的通知。
    pub enabled: bool,
    /// 该事件使用的内置音效。
    pub sound: NotificationSound,
}

impl Default for NotificationEventPreferences {
    fn default() -> Self {
        Self { enabled: true, sound: NotificationSound::default() }
    }
}

/// 通知页偏好（纯 UI 偏好；不直接依赖 just-desktop，由 app 映射到系统通知/任务栏）。
///
/// 默认值严格对应用户已确认的 DSH 设置：四个事件全部启用；始终提醒（当前会话也提醒）；
/// 任务栏未读角标 + 闪烁开启；全局音量 100%；完成 `alert`、权限审批 `bell`、追问/等待 `bell`、失败 `fault`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationUiPreferences {
    /// 完成事件。
    pub completed: NotificationEventPreferences,
    /// 出错（失败）事件。
    pub failed: NotificationEventPreferences,
    /// 权限审批事件。
    pub permission_approval: NotificationEventPreferences,
    /// 追问或等待操作事件。
    pub waiting_for_input: NotificationEventPreferences,
    /// 全局音量（0–100，百分比），默认 100。f32 仅 PartialEq，不做 Eq。
    pub volume: f32,
    /// 系统通知开关，默认 true。
    pub system_notifications: bool,
    /// 任务栏未读角标开关，默认 true。
    pub taskbar_badge: bool,
    /// 任务栏闪烁开关，默认 true。
    pub flash_taskbar: bool,
    /// 提醒时机，默认始终。
    pub timing: NotificationTiming,
}

impl Default for NotificationUiPreferences {
    fn default() -> Self {
        Self {
            completed: NotificationEventPreferences { enabled: true, sound: NotificationSound::Alert },
            failed: NotificationEventPreferences { enabled: true, sound: NotificationSound::Fault },
            permission_approval: NotificationEventPreferences {
                enabled: true,
                sound: NotificationSound::Bell,
            },
            waiting_for_input: NotificationEventPreferences { enabled: true, sound: NotificationSound::Bell },
            volume: NOTIFICATION_VOLUME_MAX,
            system_notifications: true,
            taskbar_badge: true,
            flash_taskbar: true,
            timing: NotificationTiming::Always,
        }
    }
}

impl NotificationUiPreferences {
    /// 把音量夹取到合法范围 0–100（并归一化 NaN 为 0）。
    pub fn clamp_volume(volume: f32) -> f32 {
        if volume.is_nan() || volume < 0.0 {
            0.0
        } else if volume > NOTIFICATION_VOLUME_MAX {
            NOTIFICATION_VOLUME_MAX
        } else {
            volume
        }
    }

    /// 读取某事件的偏好。
    pub const fn event(&self, kind: NotificationEventKind) -> &NotificationEventPreferences {
        match kind {
            NotificationEventKind::Completed => &self.completed,
            NotificationEventKind::Failed => &self.failed,
            NotificationEventKind::PermissionApproval => &self.permission_approval,
            NotificationEventKind::WaitingForInput => &self.waiting_for_input,
        }
    }

    /// 可变读取某事件的偏好。
    pub fn event_mut(&mut self, kind: NotificationEventKind) -> &mut NotificationEventPreferences {
        match kind {
            NotificationEventKind::Completed => &mut self.completed,
            NotificationEventKind::Failed => &mut self.failed,
            NotificationEventKind::PermissionApproval => &mut self.permission_approval,
            NotificationEventKind::WaitingForInput => &mut self.waiting_for_input,
        }
    }

    /// 把音量（可能越界/NaN）夹取回 0–100 并返回新的偏好（不修改其他字段）。
    pub fn with_clamped_volume(mut self) -> Self {
        self.volume = Self::clamp_volume(self.volume);
        self
    }
}

/// 设置页承载的全部通用/外观/个性化/通知偏好（不写数据库，由宿主回调持久化）。
///
/// 含 [PersonalizationPreferences]（String）与 [NotificationUiPreferences]（f32），
/// 因此只实现 `PartialEq` 而不是 `Eq`。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsUiPreferences {
    /// 通用偏好。
    pub general: GeneralPreferences,
    /// 外观偏好。
    pub appearance: AppearancePreferences,
    /// 个性化偏好（个性签名与输入/交互开关）。
    pub personalization: PersonalizationPreferences,
    /// 通知偏好（四事件、音量、系统通知、任务栏徽标/闪烁、提醒时机）。
    pub notifications: NotificationUiPreferences,
}

impl SettingsUiPreferences {
    /// 以默认值创建。
    pub fn new() -> Self {
        Self::default()
    }
}

/// 关于页的版本/许可证/构建信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsAboutInfo {
    /// 应用名。
    pub app_name: String,
    /// 当前版本。
    pub version: String,
    /// 许可证说明。
    pub license: String,
    /// 构建信息（不虚构 commit，可由宿主覆盖）。
    pub build: String,
}

impl Default for SettingsAboutInfo {
    fn default() -> Self {
        Self {
            app_name: "Just Agent".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            license: "Apache-2.0 · 界面图标 Lucide（ISC）".to_owned(),
            build: "Windows x64 · Rust 原生 GPUI 本地构建".to_owned(),
        }
    }
}

/// 已归档对话列表条目（由宿主通过 [crate::SettingsPage::set_archived_conversations] 传入；本 crate 不读存储）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedConversationItem {
    /// 对话 id（宿主标识，用于回调）。
    pub id: String,
    /// 对话标题。
    pub title: String,
    /// 所属工作区名称（可选）。
    #[serde(default)]
    pub workspace_name: Option<String>,
    /// 归档时间显示文案（可选，已格式化）。
    #[serde(default)]
    pub archived_at_label: Option<String>,
    /// 状态显示文案（可选，例如“已归档”）。
    #[serde(default)]
    pub status_label: Option<String>,
}

impl ArchivedConversationItem {
    /// 用 id 与标题创建条目。
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            workspace_name: None,
            archived_at_label: None,
            status_label: None,
        }
    }

    /// 设置工作区名称。
    pub fn with_workspace_name(mut self, workspace_name: impl Into<String>) -> Self {
        self.workspace_name = Some(workspace_name.into());
        self
    }

    /// 设置归档时间显示文案。
    pub fn with_archived_at_label(mut self, archived_at_label: impl Into<String>) -> Self {
        self.archived_at_label = Some(archived_at_label.into());
        self
    }

    /// 设置状态显示文案。
    pub fn with_status_label(mut self, status_label: impl Into<String>) -> Self {
        self.status_label = Some(status_label.into());
        self
    }
}

/// 已归档对话页面可发出的动作（由宿主回调执行并刷新列表）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArchivedConversationAction {
    /// 打开该对话（切换到对话视图）。
    Open,
    /// 取消归档。
    Unarchive,
    /// 删除（页面内需二次确认后才回调宿主）。
    Delete,
}

impl ArchivedConversationAction {
    /// 全部动作。
    pub const ALL: [Self; 3] = [Self::Open, Self::Unarchive, Self::Delete];

    /// 中文标签（按钮文字）。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Open => "打开",
            Self::Unarchive => "取消归档",
            Self::Delete => "删除",
        }
    }

    /// 稳定英文键。
    pub const fn key(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Unarchive => "unarchive",
            Self::Delete => "delete",
        }
    }
}

/// 统一空态组件的数据：无底层能力的页面（Git/环境/工作树/浏览器使用）使用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnavailableFeatureInfo {
    /// 所属分类。
    pub section: SettingsSection,
    /// Lucide 图标。
    pub icon: Icon,
    /// 标题。
    pub title: &'static str,
    /// 简短中文说明（含“尚未接入 Just Agent；本阶段不可用”）。
    pub summary: &'static str,
    /// 未来能力范围（1–3 条）。
    pub capabilities: &'static [&'static str],
}

/// 返回无底层能力分类的诚实空态说明；有真实页面的分类返回 None。
pub const fn unavailable_feature(section: SettingsSection) -> Option<UnavailableFeatureInfo> {
    match section {
        SettingsSection::Git => Some(UnavailableFeatureInfo {
            section: SettingsSection::Git,
            icon: Icon::GitFork,
            title: "Git 集成",
            summary: "Git 集成尚未接入 Just Agent，本阶段不可用；当前不提供任何 Git 开关或操作。",
            capabilities: &[
                "读取工作区仓库状态、分支与差异",
                "提交前审阅与授权：提交、暂存、放弃更改",
                "与工作树联动的分支创建与切换",
            ],
        }),
        SettingsSection::Environment => Some(UnavailableFeatureInfo {
            section: SettingsSection::Environment,
            icon: Icon::Terminal,
            title: "环境管理",
            summary: "可编辑的环境与工具链管理尚未接入 Just Agent，本阶段不可用；下方仅显示真实的只读运行信息。",
            capabilities: &[
                "查看 Just Agent 运行平台、架构与应用版本（只读，已提供）",
                "后续：检测本机工具链与运行时版本",
                "后续：按工作区配置环境变量（不展示密钥）",
            ],
        }),
        SettingsSection::Worktrees => Some(UnavailableFeatureInfo {
            section: SettingsSection::Worktrees,
            icon: Icon::FolderTree,
            title: "工作树管理",
            summary: "工作树管理尚未接入 Just Agent，本阶段不可用；当前不提供任何工作树开关或操作。",
            capabilities: &["列出与创建 Git 工作树", "按工作树绑定会话与分支", "清理或恢复工作树"],
        }),
        SettingsSection::BrowserUse => Some(UnavailableFeatureInfo {
            section: SettingsSection::BrowserUse,
            icon: Icon::Globe,
            title: "浏览器使用",
            summary: "浏览器连接与使用设置尚未接入 Just Agent，本阶段不可用；当前不提供任何浏览器开关。",
            capabilities: &["浏览器连接方式与配置文件", "标签页与页面访问授权", "站点与数据权限范围"],
        }),
        _ => None,
    }
}

/// 环境页显示的真实只读运行信息（仅来自 std 常量与编译期版本；不读取环境变量值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeEnvironmentInfo {
    /// 操作系统（`std::env::consts::OS`）。
    pub os: &'static str,
    /// CPU 架构（`std::env::consts::ARCH`）。
    pub arch: &'static str,
    /// 平台家族（`std::env::consts::FAMILY`）。
    pub family: &'static str,
    /// Just Agent 版本（`CARGO_PKG_VERSION`）。
    pub app_version: &'static str,
}

/// 读取真实只读运行信息（平台/架构/版本）。
pub const fn runtime_environment_info() -> RuntimeEnvironmentInfo {
    RuntimeEnvironmentInfo {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        family: std::env::consts::FAMILY,
        app_version: env!("CARGO_PKG_VERSION"),
    }
}

/// 保存成功/信息/失败的 Toast 数据（由调用方决定显示时机，不做阻塞弹窗）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsToast {
    /// 中文消息。
    pub message: String,
    /// 视觉级别。
    pub kind: ToastKind,
}

impl SettingsToast {
    /// 成功 Toast。
    pub fn success(message: impl Into<String>) -> Self {
        Self { message: message.into(), kind: ToastKind::Success }
    }

    /// 信息 Toast。
    pub fn info(message: impl Into<String>) -> Self {
        Self { message: message.into(), kind: ToastKind::Info }
    }

    /// 失败 Toast（通常与内联错误同时出现）。
    pub fn danger(message: impl Into<String>) -> Self {
        Self { message: message.into(), kind: ToastKind::Danger }
    }
}

/// 权限预设的辅助说明文案（不替代 just-contracts 的 label/description）。
pub const fn permission_preset_behavior_zh(preset: PermissionPreset) -> &'static str {
    match preset {
        PermissionPreset::ReadOnly => {
            "读取与查询允许；写入工作区被禁止；执行命令、网络与其他工具仍需逐次审批。"
        }
        PermissionPreset::WorkspaceWrite => {
            "允许读取；工作区内写入与命令/网络等需审批；工作区外写入直接拒绝。"
        }
        PermissionPreset::FullAccess => {
            "允许读写任意位置、执行命令与访问网络，默认不询问；仅在你信任当前任务时使用。"
        }
    }
}
