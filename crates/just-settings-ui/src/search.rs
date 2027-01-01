//! 全设置搜索：索引项、纯匹配函数与按分类分组。

use crate::types::{ConfigSubpage, SettingsSection};

pub(crate) mod anchors {
    // 常规
    pub(crate) const GENERAL_LANGUAGE: &str = "general.language";
    pub(crate) const GENERAL_STARTUP: &str = "general.startup";
    pub(crate) const GENERAL_DEFAULT_PERMISSION: &str = "general.default-permission";
    pub(crate) const GENERAL_DENSITY: &str = "general.density";
    pub(crate) const GENERAL_DEFAULT_SEND_MODE: &str = "general.default-send-mode";
    pub(crate) const GENERAL_DEFAULT_PROMPT: &str = "general.default-prompt";
    pub(crate) const GENERAL_MINIMIZE_TO_TRAY: &str = "general.minimize-to-tray";
    pub(crate) const GENERAL_AUTO_COMPACTION: &str = "general.auto-compaction";
    pub(crate) const GENERAL_COMPACTION_THRESHOLD: &str = "general.compaction-threshold";
    // 外观
    pub(crate) const APPEARANCE_THEME: &str = "appearance.theme";
    pub(crate) const APPEARANCE_FONT_SIZE: &str = "appearance.font-size";
    pub(crate) const APPEARANCE_REDUCE_MOTION: &str = "appearance.reduce-motion";
    pub(crate) const APPEARANCE_TIMELINE_DEFAULT_EXPANDED: &str = "appearance.timeline-default-expanded";
    // 配置：模型与提供商
    pub(crate) const MODELS_PROVIDERS: &str = "models.providers";
    pub(crate) const MODELS_ADD_PROVIDER: &str = "models.add-provider";
    pub(crate) const MODELS_DEFAULT_MODEL: &str = "models.default-model";
    pub(crate) const MODELS_ALLOWLIST: &str = "models.allowlist";
    pub(crate) const DEFAULTS_TITLE_MODEL: &str = "defaults.title-model";
    pub(crate) const DEFAULTS_TIMELINE_SUMMARY_MODEL: &str = "defaults.timeline-summary-model";
    pub(crate) const MODELS_PROVIDER_PREFIX: &str = "models.provider.";
    pub(crate) const MODELS_MODEL_PREFIX: &str = "models.model.";
    // 配置：Agent 预设（系统提示词）
    pub(crate) const PROMPTS_LIST: &str = "prompts.list";
    pub(crate) const PROMPTS_MODE: &str = "prompts.mode";
    pub(crate) const PROMPTS_PREVIEW: &str = "prompts.preview";
    pub(crate) const PROMPTS_DEFAULTS: &str = "prompts.defaults";
    pub(crate) const PROMPTS_PRESET_PREFIX: &str = "prompts.preset.";
    // 配置：权限
    pub(crate) const PERMISSIONS_DEFAULT: &str = "permissions.default";
    pub(crate) const PERMISSIONS_READ_ONLY: &str = "permissions.read-only";
    pub(crate) const PERMISSIONS_WORKSPACE_WRITE: &str = "permissions.workspace-write";
    pub(crate) const PERMISSIONS_FULL_ACCESS: &str = "permissions.full-access";
    pub(crate) const PERMISSIONS_WORKSPACE_ALLOWLISTS: &str = "permissions.workspace-allowlists";
    pub(crate) const PERMISSIONS_WORKSPACE_PREFIX: &str = "permissions.workspace.";
    // 配置：工作流默认项
    pub(crate) const WORKFLOW_DEFAULTS: &str = "workflow.defaults";
    // 配置：子代理
    pub(crate) const SUBAGENTS_ENABLED: &str = "subagents.enabled";
    pub(crate) const SUBAGENTS_DEFAULT_MODEL: &str = "subagents.default-model";
    pub(crate) const SUBAGENTS_DEFAULT_THINKING: &str = "subagents.default-thinking";
    pub(crate) const SUBAGENTS_MAX_DEPTH: &str = "subagents.max-depth";
    pub(crate) const SUBAGENTS_MAX_CONCURRENCY: &str = "subagents.max-concurrency";
    // 个性化
    pub(crate) const PERSONALIZATION_SIGNATURE: &str = "personalization.signature";
    pub(crate) const PERSONALIZATION_ENTER_FOR_NEWLINE: &str = "personalization.enter-for-newline";
    pub(crate) const PERSONALIZATION_SMART_LIST: &str = "personalization.smart-list";
    pub(crate) const PERSONALIZATION_FULLSCREEN_COMPOSER: &str = "personalization.fullscreen-composer";
    pub(crate) const PERSONALIZATION_PROMPT_POLISH: &str = "personalization.prompt-polish";
    pub(crate) const PERSONALIZATION_SMOOTH_STREAMING: &str = "personalization.smooth-streaming";
    pub(crate) const PERSONALIZATION_REASONING_SLIDER: &str = "personalization.reasoning-slider";
    pub(crate) const PERSONALIZATION_MODEL_FAVORITES: &str = "personalization.model-favorites";
    // MCP 服务器（保留旧锚点以兼容扩展插槽视图）
    pub(crate) const MCP_SERVERS: &str = "mcp.servers";
    // Git / 环境 / 工作树 / 浏览器使用
    pub(crate) const GIT: &str = "git.integration";
    pub(crate) const ENVIRONMENT: &str = "environment.overview";
    pub(crate) const ENVIRONMENT_TOOLCHAIN: &str = "environment.toolchain";
    pub(crate) const ENVIRONMENT_PWSH7_PATH: &str = "environment.pwsh7-path";
    pub(crate) const WORKTREES: &str = "worktrees.management";
    pub(crate) const BROWSER_USE: &str = "browser-use.settings";
    // 电脑操控
    pub(crate) const COMPUTER_USE: &str = "computer-use.settings";
    // 已归档对话
    pub(crate) const ARCHIVED_CONVERSATIONS: &str = "archived.conversations";
    // 通知
    pub(crate) const NOTIFICATIONS_COMPLETED: &str = "notifications.completed";
    pub(crate) const NOTIFICATIONS_FAILED: &str = "notifications.failed";
    pub(crate) const NOTIFICATIONS_PERMISSION_APPROVAL: &str = "notifications.permission-approval";
    pub(crate) const NOTIFICATIONS_WAITING_FOR_INPUT: &str = "notifications.waiting-for-input";
    pub(crate) const NOTIFICATIONS_VOLUME: &str = "notifications.volume";
    pub(crate) const NOTIFICATIONS_SYSTEM: &str = "notifications.system";
    pub(crate) const NOTIFICATIONS_TASKBAR_BADGE: &str = "notifications.taskbar-badge";
    pub(crate) const NOTIFICATIONS_FLASH: &str = "notifications.flash";
    pub(crate) const NOTIFICATIONS_TIMING: &str = "notifications.timing";
    // 技能与插件 / 扩展
    pub(crate) const SKILLS_DISCOVER: &str = "skills.discover";
    pub(crate) const SKILLS_GLOBAL: &str = "skills.global";
    pub(crate) const SKILLS_PROJECT: &str = "skills.project";
    pub(crate) const SKILLS_GROUPS: &str = "skills.groups";
    pub(crate) const MCP_CONNECTION: &str = "mcp.connection";
    pub(crate) const EXTENSIONS: &str = "extensions.overview";
    // Hooks 与扩展
    pub(crate) const HOOKS_LIST: &str = "hooks.list";
    pub(crate) const HOOKS_TRUST: &str = "hooks.trust";
    pub(crate) const EXTENSIONS_LIST: &str = "extensions.list";
    // 关于
    pub(crate) const ABOUT_VERSION: &str = "about.version";
    pub(crate) const ABOUT_LICENSE: &str = "about.license";
    pub(crate) const ABOUT_BUILD: &str = "about.build";
}

/// 技能与插件页内部的搜索定位点（都落在 `settings.slot.skill-mcp` 扩展视图卡片上）。
pub(crate) fn is_skill_mcp_anchor(anchor: &str) -> bool {
    matches!(
        anchor,
        anchors::SKILLS_DISCOVER
            | anchors::SKILLS_GLOBAL
            | anchors::SKILLS_PROJECT
            | anchors::SKILLS_GROUPS
            | anchors::MCP_CONNECTION
    )
}

/// 一条可供全设置搜索索引的设置项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsSearchItem {
    /// 稳定定位点 id；点击搜索结果后用于高亮对应行/卡片。
    pub id: String,
    /// 所属分类（新 14 分类体系之一；配置类统一为 `Config`）。
    pub section: SettingsSection,
    /// 设置项标题。
    pub title: String,
    /// 设置项说明（也参与搜索）。
    pub description: String,
    /// 额外关键词（中英文同义词、别名等）。
    pub keywords: Vec<String>,
    /// 当 `section == Config` 时直达的配置子页；其它分类为 None。
    pub config_subpage: Option<ConfigSubpage>,
}

impl SettingsSearchItem {
    /// 用静态字段构造索引项（`config_subpage` 为 None）。
    pub fn new(
        id: impl Into<String>,
        section: SettingsSection,
        title: impl Into<String>,
        description: impl Into<String>,
        keywords: &[&str],
    ) -> Self {
        Self {
            id: id.into(),
            section,
            title: title.into(),
            description: description.into(),
            keywords: keywords.iter().map(|value| (*value).to_owned()).collect(),
            config_subpage: None,
        }
    }

    /// 指定配置子页（用于 `Config` 下的设置项定位）。
    pub fn with_config_subpage(mut self, subpage: ConfigSubpage) -> Self {
        self.config_subpage = Some(subpage);
        self
    }
}

/// 一条搜索命中及得分。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsSearchResult {
    /// 命中的索引项。
    pub item: SettingsSearchItem,
    /// 得分（越高越相关；仅用于排序展示，不展示给用户）。
    pub score: u32,
}

/// 按查询词搜索设置索引；空查询返回空结果。
///
/// 规则：查询按空白分词，所有词都必须在标题、关键词、说明或分类名中出现（AND）；
/// 标题命中权重最高，其次是关键词、说明、分类名；标题完全相等/前缀有额外加分；
/// 结果按得分降序、分类顺序、原始索引顺序稳定排序。
pub fn search_settings(items: &[SettingsSearchItem], query: &str) -> Vec<SettingsSearchResult> {
    let normalized = query.trim().to_lowercase();
    if normalized.is_empty() {
        return Vec::new();
    }
    let terms: Vec<&str> = normalized.split_whitespace().filter(|term| !term.is_empty()).collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let mut results: Vec<(usize, SettingsSearchResult)> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let title = item.title.to_lowercase();
        let keywords: Vec<String> = item.keywords.iter().map(|value| value.to_lowercase()).collect();
        let description = item.description.to_lowercase();
        let section = item.section.label_zh().to_lowercase();
        let mut score = 0u32;
        let mut matched_all = true;
        for term in &terms {
            let mut term_score = 0u32;
            if title == *term {
                term_score = term_score.max(60);
            } else if title.starts_with(term) {
                term_score = term_score.max(45);
            } else if title.contains(term) {
                term_score = term_score.max(35);
            }
            if keywords.iter().any(|keyword| keyword == term) {
                term_score = term_score.max(28);
            } else if keywords.iter().any(|keyword| keyword.contains(term)) {
                term_score = term_score.max(20);
            }
            if description.contains(term) {
                term_score = term_score.max(10);
            }
            if section.contains(term) {
                term_score = term_score.max(6);
            }
            if term_score == 0 {
                matched_all = false;
                break;
            }
            score = score.saturating_add(term_score);
        }
        if matched_all {
            if title.contains(&normalized) {
                score = score.saturating_add(15);
            }
            results.push((index, SettingsSearchResult { item: item.clone(), score }));
        }
    }
    results.sort_by(|(left_index, left), (right_index, right)| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.item.section.index().cmp(&right.item.section.index()))
            .then_with(|| left_index.cmp(right_index))
    });
    results.into_iter().map(|(_, result)| result).collect()
}

/// 把搜索结果按“分类 > 设置项”分组。
///
/// 分组顺序固定为 SettingsSection::ALL 的顺序；组内保持搜索得分顺序。
pub fn group_search_results(
    results: &[SettingsSearchResult],
) -> Vec<(SettingsSection, Vec<SettingsSearchResult>)> {
    let mut grouped: Vec<(SettingsSection, Vec<SettingsSearchResult>)> = Vec::new();
    for section in SettingsSection::ALL {
        let entries: Vec<SettingsSearchResult> =
            results.iter().filter(|result| result.item.section == section).cloned().collect();
        if !entries.is_empty() {
            grouped.push((section, entries));
        }
    }
    grouped
}

fn builtin_item(
    id: &str,
    section: SettingsSection,
    subpage: Option<ConfigSubpage>,
    title: &str,
    description: &str,
    keywords: &[&str],
) -> SettingsSearchItem {
    let item = SettingsSearchItem::new(id, section, title, description, keywords);
    match subpage {
        Some(subpage) => item.with_config_subpage(subpage),
        None => item,
    }
}

/// 内置设置项的静态索引（动态提供商/模型/预设/扩展项由页面状态追加）。
pub(crate) fn builtin_search_items() -> Vec<SettingsSearchItem> {
    use SettingsSection::*;
    use anchors::*;
    let models = Some(ConfigSubpage::ModelsProviders);
    let defaults = Some(ConfigSubpage::DefaultModels);
    let presets = Some(ConfigSubpage::AgentPresets);
    let permissions = Some(ConfigSubpage::Permissions);
    let workflow = Some(ConfigSubpage::WorkflowDefaults);
    let subagent = Some(ConfigSubpage::Subagent);
    vec![
        // ---------- 常规 ----------
        builtin_item(
            GENERAL_LANGUAGE,
            General,
            None,
            "语言",
            "界面语言，首版固定为简体中文（默认）。",
            &["语言", "language", "lang", "中文", "简体中文", "locale"],
        ),
        builtin_item(
            GENERAL_STARTUP,
            General,
            None,
            "启动行为",
            "选择启动时恢复上次工作区与对话，或打开新的空白对话。",
            &["启动", "startup", "恢复", "工作区", "空白", "对话", "启动行为"],
        ),
        builtin_item(
            GENERAL_DENSITY,
            General,
            None,
            "界面密度",
            "选择紧凑、标准或宽松的界面信息密度。",
            &["密度", "density", "紧凑", "标准", "宽松", "间距"],
        ),
        builtin_item(
            GENERAL_DEFAULT_SEND_MODE,
            General,
            None,
            "默认发送行为",
            "全局默认的发送方式：引导（立即加入当前回复，默认）或排队（等当前回合结束后发送）。输入区可快捷切换。",
            &["发送", "引导", "排队", "steer", "queue", "默认发送", "send", "消息", "发送行为"],
        ),
        builtin_item(
            GENERAL_DEFAULT_PROMPT,
            General,
            None,
            "默认 Agent 预设",
            "显示新对话默认使用的 Agent 预设（系统提示词），可前往配置里的 Agent 预设子页设置全局默认。",
            &["Agent 预设", "默认", "预设", "prompt", "提示词", "系统提示词", "新对话"],
        ),
        builtin_item(
            GENERAL_MINIMIZE_TO_TRAY,
            General,
            None,
            "关闭窗口时最小化到托盘",
            "开启后点击关闭按钮或 Alt+F4 仅隐藏主窗口到系统托盘，右键托盘图标可选择「打开」或「退出」；关闭后点关闭按钮直接退出应用。",
            &["托盘", "最小化", "关闭", "退出", "tray", "minimize", "后台"],
        ),
        builtin_item(
            GENERAL_AUTO_COMPACTION,
            General,
            None,
            "自动压缩",
            "上下文占用达到压缩阈值时自动压缩较早的历史消息；可在上下文容量面板中快速切换。",
            &["压缩", "自动压缩", "上下文", "compaction", "compact", "压缩阈值"],
        ),
        builtin_item(
            GENERAL_COMPACTION_THRESHOLD,
            General,
            None,
            "压缩阈值",
            "设置触发上下文自动压缩的占用比例；阈值越低越早压缩。",
            &["压缩阈值", "阈值", "上下文", "compaction", "threshold", "百分比"],
        ),
        builtin_item(
            GENERAL_DEFAULT_PERMISSION,
            General,
            None,
            "默认权限说明",
            "展示全局默认权限预设及其对文件与工具的约束；更改请前往配置 > 权限。",
            &["权限", "permission", "默认", "安全", "审批", "工具", "只读", "完全访问"],
        ),
        // ---------- 外观 ----------
        builtin_item(
            APPEARANCE_THEME,
            Appearance,
            None,
            "主题模式",
            "浅色、深色或跟随系统外观。",
            &["外观", "主题", "theme", "浅色", "深色", "跟随系统", "系统", "暗色"],
        ),
        builtin_item(
            APPEARANCE_FONT_SIZE,
            Appearance,
            None,
            "字号",
            "设置页基础字号：小、标准或大。",
            &["字号", "字体", "font", "font size", "大小", "文字"],
        ),
        builtin_item(
            APPEARANCE_REDUCE_MOTION,
            Appearance,
            None,
            "减少动态效果",
            "关闭非必要动画与过渡效果。",
            &["动态", "动画", "motion", "reduce motion", "减少", "无障碍"],
        ),
        builtin_item(
            APPEARANCE_TIMELINE_DEFAULT_EXPANDED,
            Appearance,
            None,
            "时间线默认展开",
            "控制时间线在打开对话时默认展开还是收起。",
            &["时间线", "时间轴", "默认展开", "默认收起", "timeline", "展开", "收起"],
        ),
        // ---------- 配置：模型与提供商 ----------
        builtin_item(
            MODELS_PROVIDERS,
            Config,
            models,
            "提供商与模型",
            "查看已配置的模型提供商与可用模型。",
            &["模型", "提供商", "provider", "model", "API", "baseURL", "base url"],
        ),
        builtin_item(
            MODELS_ADD_PROVIDER,
            Config,
            models,
            "添加模型提供商",
            "填写名称、Base URL、API 类型与凭据引用；只保存凭据引用名，不保存或回显 API Key 明文。",
            &[
                "添加",
                "新建",
                "提供商",
                "provider",
                "模型",
                "API",
                "baseURL",
                "base url",
                "密钥",
                "key",
                "凭据",
                "credential",
                "endpoint",
            ],
        ),
        builtin_item(
            MODELS_DEFAULT_MODEL,
            Config,
            defaults,
            "全局默认模型",
            "选择新会话默认使用的模型，或保持自动回退。",
            &["默认模型", "default", "model", "全局", "默认", "回退"],
        ),
        builtin_item(
            MODELS_ALLOWLIST,
            Config,
            defaults,
            "全局模型允许列表",
            "限制全局可用模型；工作区允许列表只能在此基础上进一步收窄。",
            &["允许列表", "allowlist", "模型", "全局", "限制", "授权", "可用"],
        ),
        builtin_item(
            DEFAULTS_TITLE_MODEL,
            Config,
            defaults,
            "标题取名默认模型",
            "选择对话标题取名时默认使用的模型；未设置时回退到全局默认模型。",
            &["标题", "取名", "标题取名", "标题生成", "默认模型", "title", "summarize", "摘要"],
        ),
        builtin_item(
            DEFAULTS_TIMELINE_SUMMARY_MODEL,
            Config,
            defaults,
            "时间线总结默认模型",
            "为任务时间线的周期报告生成摘要时使用的模型；未设置时回退到全局默认模型。",
            &[
                "时间线",
                "任务时间线",
                "周期报告",
                "报告",
                "总结",
                "摘要",
                "默认模型",
                "timeline",
                "summary",
                "report",
            ],
        ),
        // ---------- 配置：Agent 预设（原提示词预设） ----------
        builtin_item(
            PROMPTS_LIST,
            Config,
            presets,
            "Agent 预设",
            "管理系统提示词预设（Agent 预设）；Just 默认内置只读，其余可新建、改名、复制或删除。",
            &[
                "Agent 预设",
                "提示词",
                "预设",
                "prompt",
                "preset",
                "系统提示词",
                "Just 默认",
                "pi-default",
                "新建",
                "复制",
                "删除",
            ],
        ),
        builtin_item(
            PROMPTS_MODE,
            Config,
            presets,
            "追加与整体替换",
            "追加模式在 Just 默认提示词末尾追加；整体替换会覆盖 Just 默认并显示警告。",
            &["追加", "append", "替换", "replace", "警告", "系统提示词", "模式"],
        ),
        builtin_item(
            PROMPTS_PREVIEW,
            Config,
            presets,
            "文本编辑与预览",
            "编辑预设正文并查看字符数、模式警告与最终预览。",
            &["文本", "编辑", "预览", "preview", "字符数", "正文", "系统提示词"],
        ),
        builtin_item(
            PROMPTS_DEFAULTS,
            Config,
            presets,
            "默认与范围",
            "设置全局默认与各工作区默认 Agent 预设；工作区默认会覆盖全局默认。",
            &["默认", "范围", "scope", "工作区", "全局", "继承", "提示词预设", "Agent 预设"],
        ),
        // ---------- 配置：权限 ----------
        builtin_item(
            PERMISSIONS_DEFAULT,
            Config,
            permissions,
            "全局默认权限",
            "选择只读、工作区可写或完全访问；只影响之后创建的会话，不追溯已有会话。",
            &["权限", "permission", "默认", "只读", "工作区可写", "完全访问", "安全", "审批", "预设"],
        ),
        builtin_item(
            PERMISSIONS_READ_ONLY,
            Config,
            permissions,
            "只读",
            "读取与查询允许；禁止写入工作区；命令等需审批。",
            &["只读", "read-only", "read only", "权限", "安全", "禁止写入"],
        ),
        builtin_item(
            PERMISSIONS_WORKSPACE_WRITE,
            Config,
            permissions,
            "工作区可写",
            "工作区内写入与命令需审批；工作区外写入直接拒绝。",
            &["工作区可写", "workspace-write", "workspace write", "权限", "安全", "审批"],
        ),
        builtin_item(
            PERMISSIONS_FULL_ACCESS,
            Config,
            permissions,
            "完全访问",
            "允许读写任意位置、执行命令与网络，默认不询问；切换需要确认。",
            &["完全访问", "full access", "danger-full-access", "权限", "风险", "不询问"],
        ),
        builtin_item(
            PERMISSIONS_WORKSPACE_ALLOWLISTS,
            Config,
            permissions,
            "工作区模型允许列表",
            "为每个工作区继承全局允许列表，或进一步收窄可用模型。",
            &["工作区", "允许列表", "allowlist", "模型", "授权", "权限", "收窄"],
        ),
        // ---------- 配置：工作流默认项 ----------
        builtin_item(
            WORKFLOW_DEFAULTS,
            Config,
            workflow,
            "工作流默认项",
            "工作流默认模型、权限与节点行为的稳定占位；当前由占位视图呈现，不提供假开关。",
            &["工作流", "workflow", "默认", "节点", "占位", "模型", "权限"],
        ),
        // ---------- 配置：子代理 ----------
        builtin_item(
            SUBAGENTS_ENABLED,
            Config,
            subagent,
            "启用子代理",
            "允许会话派生并行子智能体；关闭后不再接受新的子代理任务。",
            &["子代理", "子智能体", "subagent", "subagents", "并行", "启用", "开关"],
        ),
        builtin_item(
            SUBAGENTS_DEFAULT_MODEL,
            Config,
            subagent,
            "子代理默认模型",
            "选择子代理默认使用的模型，或继承当前会话模型。",
            &["子代理", "默认模型", "subagent", "model", "继承", "并行"],
        ),
        builtin_item(
            SUBAGENTS_DEFAULT_THINKING,
            Config,
            subagent,
            "子代理默认思考强度",
            "选择子代理默认的思考强度，或继承当前会话设置。",
            &["子代理", "思考强度", "thinking", "subagent", "继承", "推理"],
        ),
        builtin_item(
            SUBAGENTS_MAX_DEPTH,
            Config,
            subagent,
            "子代理最大嵌套深度",
            "限制子代理继续派生子代理的层数（0 到 3；0 表示禁用派生）。",
            &["子代理", "嵌套深度", "深度", "depth", "subagent", "嵌套", "派生"],
        ),
        builtin_item(
            SUBAGENTS_MAX_CONCURRENCY,
            Config,
            subagent,
            "子代理最大并发数",
            "限制同一会话树中同时运行的子代理数量（1 到 32）。",
            &["子代理", "并发", "并发数", "concurrent", "concurrency", "subagent", "并行"],
        ),
        // ---------- 个性化 ----------
        builtin_item(
            PERSONALIZATION_SIGNATURE,
            Personalization,
            None,
            "个性签名",
            "自定义左下角显示的个性签名（单行短文本，最多 80 字符）。",
            &["个性签名", "签名", "signature", "左下角", "昵称", "签名档"],
        ),
        builtin_item(
            PERSONALIZATION_ENTER_FOR_NEWLINE,
            Personalization,
            None,
            "Enter 换行 / Shift+Enter 发送",
            "开启时 Enter 换行、Shift+Enter 发送（默认）；关闭时 Enter 发送、Shift+Enter 换行。",
            &["Enter", "换行", "发送", "Shift+Enter", "快捷键", "enter_for_newline", "回车"],
        ),
        builtin_item(
            PERSONALIZATION_SMART_LIST,
            Personalization,
            None,
            "智能列表续写",
            "在有序/无序列表中回车自动续写下一项。",
            &["智能列表", "列表续写", "markdown", "列表", "续写"],
        ),
        builtin_item(
            PERSONALIZATION_FULLSCREEN_COMPOSER,
            Personalization,
            None,
            "输入框全屏 / 拖高",
            "允许把输入框全屏展开或拖动调整高度。",
            &["输入框", "全屏", "拖高", "composer", "高度"],
        ),
        builtin_item(
            PERSONALIZATION_PROMPT_POLISH,
            Personalization,
            None,
            "提示词润色（简洁）",
            "启用简洁档的提示词润色。",
            &["润色", "提示词", "prompt", "polish", "简洁"],
        ),
        builtin_item(
            PERSONALIZATION_SMOOTH_STREAMING,
            Personalization,
            None,
            "丝滑流式",
            "启用丝滑的流式输出显示。",
            &["流式", "丝滑", "streaming", "smooth", "输出"],
        ),
        builtin_item(
            PERSONALIZATION_REASONING_SLIDER,
            Personalization,
            None,
            "Codex 推理滑条",
            "启用 Codex 风格的推理强度滑条。",
            &["推理", "滑条", "Codex", "reasoning", "slider", "思考"],
        ),
        builtin_item(
            PERSONALIZATION_MODEL_FAVORITES,
            Personalization,
            None,
            "模型分组收藏",
            "在模型选择器里按分组收藏常用模型。",
            &["模型", "收藏", "分组", "favorites", "收藏夹"],
        ),
        // ---------- 环境（Git / 工作树 / 浏览器使用入口暂时隐藏） ----------
        // builtin_item(
        //     GIT,
        //     Git,
        //     None,
        //     "Git 集成",
        //     "Git 集成尚未接入 Just Agent，本阶段不可用；当前不提供任何 Git 开关或操作。",
        //     &["Git", "git", "仓库", "分支", "提交", "差异", "尚未接入"],
        // ),
        builtin_item(
            ENVIRONMENT,
            Environment,
            None,
            "环境信息",
            "检测 PowerShell 7、Node、pi 与 Just 工具链，配置 PowerShell 7 路径；按工作区环境变量配置尚未接入 Just Agent。",
            &["环境", "environment", "平台", "架构", "系统", "版本", "工具链", "只读"],
        ),
        builtin_item(
            ENVIRONMENT_TOOLCHAIN,
            Environment,
            None,
            "工具链检测",
            "真实检测 PowerShell 7、Node、pi 与 Just 版本；缺失 PowerShell 7 时阻止模型命令工具发送，不回退旧版或 Git Bash。",
            &["工具链", "toolchain", "PowerShell", "pwsh7", "Node", "pi", "版本", "环境"],
        ),
        builtin_item(
            ENVIRONMENT_PWSH7_PATH,
            Environment,
            None,
            "PowerShell 7 路径",
            "指定 pwsh.exe 路径并验证主版本必须为 7；留空恢复自动发现，验证失败保留旧值。",
            &["pwsh7", "pwsh", "PowerShell 7", "路径", "path", "自动检测", "环境"],
        ),
        // builtin_item(
        //     WORKTREES,
        //     Worktrees,
        //     None,
        //     "工作树管理",
        //     "工作树管理尚未接入 Just Agent，本阶段不可用；当前不提供任何工作树开关或操作。",
        //     &["工作树", "worktree", "git", "分支", "尚未接入"],
        // ),
        // builtin_item(
        //     BROWSER_USE,
        //     BrowserUse,
        //     None,
        //     "浏览器使用",
        //     "浏览器连接与使用设置尚未接入 Just Agent，本阶段不可用；当前不提供任何浏览器开关。",
        //     &["浏览器", "browser", "browser use", "标签页", "尚未接入"],
        // ),
        // ---------- 电脑操控 ----------
        builtin_item(
            COMPUTER_USE,
            ComputerUse,
            None,
            "电脑操控",
            "电脑操作权限与行为设置：总开关、已授权应用与行为选项。",
            &["电脑操控", "电脑操作", "computer use", "桌面", "鼠标", "键盘", "扩展", "插槽"],
        ),
        // ---------- 已归档对话 ----------
        builtin_item(
            ARCHIVED_CONVERSATIONS,
            ArchivedConversations,
            None,
            "已归档对话",
            "查看宿主传入的已归档对话列表，并取消归档、打开或删除；删除前有二次确认。",
            &["归档", "归档对话", "已归档", "archive", "archived", "取消归档", "删除", "打开", "对话"],
        ),
        // ---------- 通知 ----------
        builtin_item(
            NOTIFICATIONS_COMPLETED,
            Notifications,
            None,
            "完成提醒",
            "任务完成时提醒：启用开关、音效选择与试听。",
            &["通知", "完成", "完成提醒", "notification", "completed", "alert", "音效", "声音", "试听"],
        ),
        builtin_item(
            NOTIFICATIONS_FAILED,
            Notifications,
            None,
            "出错提醒",
            "任务出错（失败）时提醒：启用开关、音效选择与试听。",
            &["通知", "出错", "失败", "error", "failed", "fault", "音效", "声音", "试听"],
        ),
        builtin_item(
            NOTIFICATIONS_PERMISSION_APPROVAL,
            Notifications,
            None,
            "权限审批提醒",
            "权限审批请求时提醒：启用开关、音效选择与试听。",
            &["通知", "权限", "审批", "approval", "permission", "bell", "音效", "试听"],
        ),
        builtin_item(
            NOTIFICATIONS_WAITING_FOR_INPUT,
            Notifications,
            None,
            "追问/等待操作提醒",
            "代理追问或等待操作时提醒：启用开关、音效选择与试听。",
            &["通知", "追问", "等待", "提问", "waiting", "input", "bell", "音效", "试听"],
        ),
        builtin_item(
            NOTIFICATIONS_VOLUME,
            Notifications,
            None,
            "通知音量",
            "全局通知音量（0–100，步进 10），默认 100%。",
            &["通知", "音量", "volume", "声音", "大小", "百分比"],
        ),
        builtin_item(
            NOTIFICATIONS_SYSTEM,
            Notifications,
            None,
            "系统通知",
            "是否发送系统通知；系统通知的点击聚焦与会话切换由 app 接线。",
            &["系统通知", "桌面通知", "system", "notification", "弹窗"],
        ),
        builtin_item(
            NOTIFICATIONS_TASKBAR_BADGE,
            Notifications,
            None,
            "任务栏未读角标",
            "在任务栏显示未读角标。",
            &["任务栏", "角标", "徽标", "badge", "未读", "taskbar"],
        ),
        builtin_item(
            NOTIFICATIONS_FLASH,
            Notifications,
            None,
            "任务栏闪烁",
            "有提醒时闪烁任务栏。",
            &["任务栏", "闪烁", "flash", "taskbar", "提示"],
        ),
        builtin_item(
            NOTIFICATIONS_TIMING,
            Notifications,
            None,
            "提醒时机",
            "始终提醒（默认，当前会话也提醒）、仅后台或最小化时、仅其他应用时。",
            &["提醒时机", "时机", "始终", "后台", "最小化", "其他应用", "timing", "干扰"],
        ),
        // ---------- 技能与插件 / 扩展 ----------
        builtin_item(
            EXTENSIONS,
            Extensions,
            None,
            "技能与插件",
            "管理技能与连接器：发现技能、全局/项目启用与分组、自定义技能根、真实连接状态与工具。",
            &["技能", "插件", "扩展", "连接器", "Skill", "MCP", "plugin", "extension", "插槽", "技能与插件"],
        ),
        builtin_item(
            SKILLS_DISCOVER,
            Extensions,
            None,
            "发现技能",
            "列出全部扫描到的技能（全局与项目，含未启用）；行首复选框写全局显式开关，可添加技能文件夹、导入技能、搜索、刷新并查看诊断。",
            &[
                "技能",
                "Skill",
                "发现",
                "扫描",
                "添加技能文件夹",
                "自定义根",
                "诊断",
                "刷新",
                "搜索",
                "skills",
            ],
        ),
        builtin_item(
            SKILLS_GLOBAL,
            Extensions,
            None,
            "全局启用与分组",
            "全局作用域显式三态（继承/开启/关闭）与分组区；勾选组即启用整组，可同时包含技能与连接器。",
            &["全局", "启用", "三态", "继承", "开启", "关闭", "分组", "连接器", "group", "global"],
        ),
        builtin_item(
            SKILLS_PROJECT,
            Extensions,
            None,
            "项目作用域",
            "按工作区覆盖启用与项目分组；悬停「项目」选择已设置或全部工作区，或添加工作区并留在设置页。",
            &["项目", "工作区", "作用域", "覆盖", "workspace", "project", "添加工作区"],
        ),
        builtin_item(
            SKILLS_GROUPS,
            Extensions,
            None,
            "分组管理",
            "新建/改名/编辑成员/删除分组；组可跨技能与连接器，勾选组写组自身作用域开关，两个页签同步。",
            &["分组", "组", "成员", "连接器", "group", "分组管理", "整组启用"],
        ),
        builtin_item(
            MCP_CONNECTION,
            Extensions,
            None,
            "连接器连接状态与工具",
            "新增、编辑、删除连接器，测试连接与重启使用真实连接（本地进程或网络端点），显示连接状态、工具数与失败原因。",
            &[
                "连接器",
                "MCP",
                "服务器",
                "连接",
                "测试连接",
                "重启",
                "工具",
                "stdio",
                "HTTP",
                "streamable",
                "mcp",
            ],
        ),
        // ---------- Hooks 与扩展 ----------
        builtin_item(
            HOOKS_LIST,
            Hooks,
            None,
            "钩子管理",
            "声明式钩子的 14 个事件总表、处理程序详情、信任状态、自动保存启停与解析问题。",
            &["Hooks", "hooks", "hook", "PreToolUse", "PermissionRequest", "Stop", "管理", "审查"],
        ),
        builtin_item(
            HOOKS_TRUST,
            Hooks,
            None,
            "钩子信任审查",
            "按定义规范化 SHA-256 信任当前处理程序；修改定义后自动变为已修改并停止执行，未受信不运行。",
            &["信任", "trust", "审查", "review", "哈希", "hash", "Hooks", "未受信"],
        ),
        builtin_item(
            EXTENSIONS_LIST,
            Hooks,
            None,
            "TS 扩展治理",
            "扫描用户、受信项目与插件声明的 pi TS 扩展；仅受信且启用才显式加载。",
            &["TS 扩展", "pi 扩展", "extension", "extensions", "治理", "信任", "插件", "启用"],
        ),
        // ---------- 关于 ----------
        builtin_item(
            ABOUT_VERSION,
            About,
            None,
            "版本",
            "Just Agent 当前版本信息。",
            &["版本", "version", "关于", "about"],
        ),
        builtin_item(
            ABOUT_LICENSE,
            About,
            None,
            "许可证",
            "应用许可证与界面图标许可说明。",
            &["许可证", "license", "开源", "Lucide", "Apache"],
        ),
        builtin_item(
            ABOUT_BUILD,
            About,
            None,
            "构建信息",
            "当前构建目标与原生 GPUI 技术栈说明。",
            &["构建", "build", "GPUI", "Rust", "Windows", "关于", "about"],
        ),
    ]
}
