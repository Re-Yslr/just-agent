//! 扩展插槽：外部插件、just-computer-ui、MCP 服务器与工作流设置区块的稳定定位点。
//!
//! 本 crate 只提供稳定 slot id、诚实空态说明与可渲染的 SettingsExtensionView 容器；
//! 不实现电脑操作、Skill/MCP、插件或工作流的实际设置视图，也不启动任何扩展进程。
//! 宿主可通过 [SettingsExtensionView::with_section] 把任意扩展视图绑定到指定设置分类
//! （例如把 `slots::SKILL_MCP` 的视图放到 MCP 服务器页）。

use gpui::AnyView;
use just_ui::icons::Icon;

use crate::types::SettingsSection;

/// 稳定 slot id 常量；外部集成使用这些字符串注册/查找定位点。
pub mod slots {
    /// 电脑操作设置插槽（由 just-computer-ui 的 ComputerUseSettingsView 接入）。
    pub const COMPUTER_USE: &str = "settings.slot.computer-use";
    /// Skill 与 MCP 设置插槽（默认位于「技能与插件」扩展页）。
    pub const SKILL_MCP: &str = "settings.slot.skill-mcp";
    /// MCP 服务器专用设置插槽（位于「MCP 服务器」页；宿主提供真实 MCP 视图）。
    pub const MCP_SERVERS: &str = "settings.slot.mcp-servers";
    /// 插件管理设置插槽。
    pub const PLUGINS: &str = "settings.slot.plugins";
    /// 工作流默认项/工作流设置插槽（位于「配置 > 工作流默认项」）。
    pub const WORKFLOW_DEFAULTS: &str = "settings.slot.workflow-defaults";
    /// 钩子与 TS 扩展管理插槽（位于「钩子与扩展」分类；与 /hooks 共用视图）。
    pub const HOOKS_EXTENSIONS: &str = "settings.slot.hooks-extensions";
}

/// 一个内置扩展插槽的说明元数据（不依赖 GPUI 实体，可纯测试）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsSlotInfo {
    /// 稳定 slot id。
    pub id: &'static str,
    /// 所属分类（扩展插槽会渲染在该分类下）。
    pub section: SettingsSection,
    /// 中文标题。
    pub title: &'static str,
    /// 占位说明。
    pub description: &'static str,
    /// Lucide 图标。
    pub icon: Icon,
}

/// 内置扩展插槽的稳定顺序与元数据。
pub const BUILTIN_SLOTS: [SettingsSlotInfo; 6] = [
    SettingsSlotInfo {
        id: slots::COMPUTER_USE,
        section: SettingsSection::ComputerUse,
        title: "电脑操控",
        description: "电脑操作权限与行为设置。",
        icon: Icon::Monitor,
    },
    SettingsSlotInfo {
        id: slots::MCP_SERVERS,
        section: SettingsSection::McpServers,
        title: "连接器服务器",
        description: "连接器服务器列表、真实连接状态与工具发现；旧分类保持隐藏，入口位于「技能与插件」的连接器页签。",
        icon: Icon::Plug,
    },
    SettingsSlotInfo {
        id: slots::SKILL_MCP,
        section: SettingsSection::Extensions,
        title: "技能与连接器",
        description: "管理技能与连接器：发现技能、全局/项目启用与分组、自定义技能根、真实连接状态与工具。",
        icon: Icon::Sparkles,
    },
    SettingsSlotInfo {
        id: slots::PLUGINS,
        section: SettingsSection::Extensions,
        title: "插件",
        description: "插件与 TS 扩展治理并入「Hooks 与扩展」分类，此处不再显示占位卡。",
        icon: Icon::Blocks,
    },
    SettingsSlotInfo {
        id: slots::WORKFLOW_DEFAULTS,
        section: SettingsSection::Config,
        title: "工作流默认项",
        description: "工作流默认模型、权限与节点行为的设置区块；当前为稳定占位点，由工作流设置扩展接入。",
        icon: Icon::Workflow,
    },
    SettingsSlotInfo {
        id: slots::HOOKS_EXTENSIONS,
        section: SettingsSection::Hooks,
        title: "钩子与扩展",
        description: "声明式钩子与 pi TS 扩展的信任审查、启停、解析问题与运行治理。",
        icon: Icon::Shield,
    },
];

/// 按 slot id 查找内置插槽元数据。
pub fn builtin_slot(slot_id: &str) -> Option<&'static SettingsSlotInfo> {
    BUILTIN_SLOTS.iter().find(|slot| slot.id == slot_id)
}

/// 按 slot id 查找内置插槽所属分类（未注册/非内置返回 None）。
pub fn slot_section(slot_id: &str) -> Option<SettingsSection> {
    builtin_slot(slot_id).map(|slot| slot.section)
}

/// 纯函数：计算扩展视图实际渲染的分类（显式绑定 > 内置 slot 所属分类 > 技能与插件）。
pub fn extension_effective_section(slot_id: &str, bound: Option<SettingsSection>) -> SettingsSection {
    bound.or_else(|| slot_section(slot_id)).unwrap_or(SettingsSection::Extensions).normalized()
}

/// 可嵌入设置页的扩展视图。
///
/// 外部集成先创建自己的 GPUI 视图实体（例如 ComputerUseSettingsView），再用
/// SettingsExtensionView::new(slot_id, 标题, entity) 包装并注册到 SettingsPage。
/// 默认渲染在 slot 的内置分类下（非内置 slot 渲染在「技能与插件」页）；
/// 可用 [SettingsExtensionView::with_section] 覆盖目标分类（通用 slot 绑定）。
#[derive(Clone, Debug)]
pub struct SettingsExtensionView {
    slot: String,
    title: String,
    description: Option<String>,
    icon: Option<Icon>,
    section: Option<SettingsSection>,
    view: AnyView,
}

impl SettingsExtensionView {
    /// 用稳定 slot id、标题与任意 GPUI 视图实体构造扩展视图。
    pub fn new(slot: impl Into<String>, title: impl Into<String>, view: impl Into<AnyView>) -> Self {
        Self {
            slot: slot.into(),
            title: title.into(),
            description: None,
            icon: None,
            section: None,
            view: view.into(),
        }
    }

    /// 覆盖占位说明（为空时使用内置插槽说明）。
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// 覆盖内置插槽图标。
    pub fn with_icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// 把该扩展视图绑定到指定设置分类（覆盖内置 slot 的默认分类）。
    pub fn with_section(mut self, section: SettingsSection) -> Self {
        self.section = Some(section);
        self
    }

    /// 稳定 slot id。
    pub fn slot(&self) -> &str {
        &self.slot
    }

    /// 显示标题。
    pub fn title(&self) -> &str {
        &self.title
    }

    /// 覆盖后的说明（未覆盖时为 None）。
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// 覆盖后的图标（未覆盖时为 None）。
    pub fn icon(&self) -> Option<Icon> {
        self.icon
    }

    /// 显式绑定的分类（未覆盖时为 None）。
    pub fn section(&self) -> Option<SettingsSection> {
        self.section
    }

    /// 该扩展实际渲染的分类：显式绑定 > 内置 slot 所属分类 > 「技能与插件」。
    pub fn effective_section(&self) -> SettingsSection {
        extension_effective_section(&self.slot, self.section)
    }

    /// 取得可嵌入的 GPUI 视图句柄。
    pub fn view(&self) -> AnyView {
        self.view.clone()
    }
}
