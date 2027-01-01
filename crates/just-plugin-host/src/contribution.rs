//! 贡献模型：插件在 `plugin.json` 的 `contributes` 里声明，或经 `get_contributions` 动态回报。
//!
//! 本票只定义数据模型和注册表，不负责渲染 UI。所有贡献的 `id` 都是
//! `<plugin_id>.<local_id>` 形式的不透明字符串，在注册表内全局唯一。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 贡献的类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContributionKind {
    /// 命令面板里的命令。
    Command,
    /// 左侧栏的入口。
    SidebarItem,
    /// 右侧 Review 面板的标签页。
    RightPanelTab,
    /// 设置页里的一段设置。
    SettingsSection,
    /// 消息输入区的动作按钮。
    ComposerAction,
    /// 键盘快捷方式。
    Keybinding,
    /// 状态栏条目。
    StatusItem,
    /// 工具调用行里的实时视图。
    ToolView,
    /// 对 pi extension 文件的引用（不是本宿主执行的 JavaScript）。
    PiExtension,
}

impl ContributionKind {
    /// 所有类别，稳定的展示顺序。
    pub const ALL: [ContributionKind; 9] = [
        Self::Command,
        Self::SidebarItem,
        Self::RightPanelTab,
        Self::SettingsSection,
        Self::ComposerAction,
        Self::Keybinding,
        Self::StatusItem,
        Self::ToolView,
        Self::PiExtension,
    ];

    /// 与 serde 的 `snake_case` 名字一致的稳定字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::SidebarItem => "sidebar_item",
            Self::RightPanelTab => "right_panel_tab",
            Self::SettingsSection => "settings_section",
            Self::ComposerAction => "composer_action",
            Self::Keybinding => "keybinding",
            Self::StatusItem => "status_item",
            Self::ToolView => "tool_view",
            Self::PiExtension => "pi_extension",
        }
    }
}

impl std::fmt::Display for ContributionKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 一条已声明的贡献。序列化时是带 `kind` 判别字段的扁平对象，
/// 例如 `{"kind":"command","id":"echo.echo","title":"Echo"}`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Contribution {
    Command(CommandContribution),
    SidebarItem(SidebarItemContribution),
    RightPanelTab(RightPanelTabContribution),
    SettingsSection(SettingsSectionContribution),
    ComposerAction(ComposerActionContribution),
    Keybinding(KeybindingContribution),
    StatusItem(StatusItemContribution),
    ToolView(ToolViewContribution),
    PiExtension(PiExtensionContribution),
}

impl Contribution {
    /// 这条贡献的全局唯一 id（必须带所属插件的 id 前缀）。
    pub fn id(&self) -> &str {
        match self {
            Self::Command(c) => &c.id,
            Self::SidebarItem(c) => &c.id,
            Self::RightPanelTab(c) => &c.id,
            Self::SettingsSection(c) => &c.id,
            Self::ComposerAction(c) => &c.id,
            Self::Keybinding(c) => &c.id,
            Self::StatusItem(c) => &c.id,
            Self::ToolView(c) => &c.id,
            Self::PiExtension(c) => &c.id,
        }
    }

    /// 这条贡献的类别。
    pub fn kind(&self) -> ContributionKind {
        match self {
            Self::Command(_) => ContributionKind::Command,
            Self::SidebarItem(_) => ContributionKind::SidebarItem,
            Self::RightPanelTab(_) => ContributionKind::RightPanelTab,
            Self::SettingsSection(_) => ContributionKind::SettingsSection,
            Self::ComposerAction(_) => ContributionKind::ComposerAction,
            Self::Keybinding(_) => ContributionKind::Keybinding,
            Self::StatusItem(_) => ContributionKind::StatusItem,
            Self::ToolView(_) => ContributionKind::ToolView,
            Self::PiExtension(_) => ContributionKind::PiExtension,
        }
    }

    /// 展示用的标题。
    pub fn title(&self) -> &str {
        match self {
            Self::Command(c) => &c.title,
            Self::SidebarItem(c) => &c.title,
            Self::RightPanelTab(c) => &c.title,
            Self::SettingsSection(c) => &c.title,
            Self::ComposerAction(c) => &c.title,
            Self::Keybinding(c) => &c.title,
            Self::StatusItem(c) => &c.title,
            Self::ToolView(c) => c.title.as_deref().unwrap_or(&c.tool),
            Self::PiExtension(c) => c.path.as_str(),
        }
    }
}

/// 命令面板命令。沿用 pi-gpui protocol 1 的 `contributes.commands` 字段命名。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandContribution {
    /// 必须形如 `<plugin_id>.<local_id>`。
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keybinding: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub placement: Vec<String>,
}

/// 左侧栏入口。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarItemContribution {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<i32>,
}

/// 右侧 Review 面板的标签页。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RightPanelTabContribution {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// 设置页的一段设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSectionContribution {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<SettingField>,
}

/// 一个设置的声明（字段命名沿用 pi-gpui protocol 1 的 `contributes.settings`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingField {
    pub key: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "type", default = "default_setting_type")]
    pub field_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<SettingOption>,
}

fn default_setting_type() -> String {
    "string".to_string()
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// `select` 设置的一个选项：纯文本值，或带显示文案的对象。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SettingOption {
    Text(String),
    Labelled {
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
}

/// 消息输入区的动作按钮。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerActionContribution {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// 键盘快捷方式。命令自带的 `keybinding` 字段同样会被宿主识别。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeybindingContribution {
    pub id: String,
    pub title: String,
    pub keys: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

/// 状态栏条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusItemContribution {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// 工具调用行里的实时视图声明（pi-gpui `contributes.toolViews`）。
/// `id` 是本宿主扩展的可选字段；缺省时由插件 id 与序号派生。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolViewContribution {
    #[serde(default)]
    pub id: String,
    pub tool: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// 对 pi extension 文件的引用（相对插件目录的路径）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiExtensionContribution {
    #[serde(default)]
    pub id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// `contributes.piExtensions` 的宽容输入形式：字符串，或 `{path, description?}`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PiExtensionRef {
    Path(String),
    Detailed {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
}

impl PiExtensionRef {
    /// 相对插件目录的路径。
    pub fn path(&self) -> &str {
        match self {
            Self::Path(path) => path,
            Self::Detailed { path, .. } => path,
        }
    }

    /// 可选的说明文案。
    pub fn description(&self) -> Option<&str> {
        match self {
            Self::Path(_) => None,
            Self::Detailed { description, .. } => description.as_deref(),
        }
    }
}

/// pi-gpui `contributes.sessionLinks` 的声明（仅保存数据，本票不实现打开会话）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionLinkContribution {
    pub tool: String,
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}
