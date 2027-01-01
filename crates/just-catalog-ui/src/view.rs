//! 技能与 MCP 管理页的状态与公开方法（参照 dsh-skill-mcp-panel 的交互重做）。
//!
//! 新布局不再有“发现技能 / 全局 / 项目”左侧导航，也没有显式三态层覆盖控件：
//! - 技能页左栏是工作区下拉（默认全局）+ 工具行 + 搜索 + 分组 chips + 列表；右栏是单列工作区
//!   （详情阅读器 / 添加 / 分组管理 / 迁移）。
//! - MCP 页左栏是服务器列表（聚合全局与所有工作区，不按工作区筛选）；右栏是配置 / 工具权限 /
//!   源配置（只读标准 mcpServers JSON）或新增向导 / MCP 分组管理。
//! - 窄容器（≤ 1000px）下列表与右栏单栏切换，右栏带“返回列表”。

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui::{ClipboardItem, Context, FocusHandle, KeyDownEvent, Window};
use just_catalog::{
    CapabilityKind, CatalogItem, CatalogLocation, CatalogSnapshot, GroupRecord, HttpServerConfig, Id,
    McpConnectionState, McpConnectionStatus, McpServerDraft, McpServerRecord, McpTransport, OAuthConfig,
    Override, ProviderAuthConfig, Scope, StdioServerConfig, ToolPermissionRecord,
};
use just_ui::motion::{MotionSpeed, RevealSpec};
use just_ui::theme::{Theme, ThemeMode};

use crate::host::{
    AddSkillKind, CatalogUiHost, CatalogWorkspaceItem, DeleteOutcome, HostResult, SkillMigrationOutcome,
    SkillMigrationRequest, ToggleLayer,
};

/// 顶部分段的页签：技能 / MCP。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CatalogTab {
    /// 技能页签。
    Skill,
    /// MCP 页签。
    Mcp,
}

impl CatalogTab {
    /// 页签中文名。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Skill => "技能",
            Self::Mcp => "MCP",
        }
    }

    /// 对应 capability 种类。
    pub const fn kind(self) -> CapabilityKind {
        match self {
            Self::Skill => CapabilityKind::Skill,
            Self::Mcp => CapabilityKind::Mcp,
        }
    }
}

/// 旧版左侧导航枚举（仅保留公开 API 兼容；新界面不再渲染“发现技能/全局/项目”导航）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CatalogPane {
    /// 旧：发现技能（兼容返回值，不渲染）。
    Discover,
    /// 旧：服务器（兼容返回值，不渲染）。
    Servers,
    /// 旧：全局（已移除，不渲染）。
    Global,
    /// 旧：项目（已移除，不渲染）。
    Project,
}

impl CatalogPane {
    /// 旧导航项标题（兼容）。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Discover => "发现技能",
            Self::Servers => "服务器",
            Self::Global => "全局",
            Self::Project => "项目",
        }
    }

    /// 某页签的默认（兼容）导航项。
    pub const fn default_for(tab: CatalogTab) -> Self {
        match tab {
            CatalogTab::Skill => Self::Discover,
            CatalogTab::Mcp => Self::Servers,
        }
    }

    /// 该导航项是否属于某页签（兼容）。
    pub const fn is_valid_for(self, tab: CatalogTab) -> bool {
        match tab {
            CatalogTab::Skill => !matches!(self, Self::Servers),
            CatalogTab::Mcp => !matches!(self, Self::Discover),
        }
    }
}

/// 旧版新建分组作用域选择（兼容；新分组默认全局）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum GroupScopeChoice {
    /// 全局分组。
    #[default]
    Global,
    /// 当前工作区分组。
    Workspace,
}

impl GroupScopeChoice {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Global => "全局分组",
            Self::Workspace => "当前工作区分组",
        }
    }
}

/// 旧版 MCP 表单字段（兼容 `set_mcp_field`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum McpField {
    /// 服务器名。
    Name,
    /// 描述。
    Description,
    /// stdio 命令。
    Command,
    /// stdio 参数（JSON 字符串数组）。
    Args,
    /// 环境变量（JSON 对象）。
    Env,
    /// 工作目录。
    Cwd,
    /// HTTP URL。
    Url,
    /// 请求头（JSON 对象）。
    Headers,
    /// OAuth JSON。
    OAuth,
    /// auth.provider。
    AuthProvider,
}

/// 技能页右栏模式（非弹窗）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SkillRightMode {
    /// 详情阅读器。
    #[default]
    Inspect,
    /// 添加技能（目标作用域 + 单文件/文件夹/zip）。
    Add,
    /// 分组管理（跨工作区成员）。
    Groups,
    /// 迁移/复制（单选或批量）。
    Migrate,
}

/// MCP 页右栏模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum McpRightMode {
    /// 详情（配置 / 工具权限 / 源配置）。
    #[default]
    Inspect,
    /// 新增向导（表单 + 粘贴 JSON）。
    Create,
    /// MCP 分组管理（新建/重命名/删除/勾选服务器）。
    Groups,
}

/// MCP 详情子页签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum McpDetailTab {
    /// 配置。
    #[default]
    Configure,
    /// 工具权限。
    Tools,
    /// 源配置（只读标准 mcpServers JSON）。
    Source,
}

/// 新增向导的输入方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum McpCreateInput {
    /// 向导表单。
    #[default]
    Form,
    /// 粘贴 JSON 导入。
    Json,
}

/// 技能来源筛选（“筛选与操作”浮层）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SkillSourceFilter {
    /// 全部来源。
    #[default]
    All,
    /// 本地文件（应用技能库 / 工作区技能）。
    Local,
    /// 子目录技能（上级目录 / 自定义根）。
    Nested,
    /// 插件/内置只读来源。
    Plugin,
}

impl SkillSourceFilter {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::All => "全部来源",
            Self::Local => "本地文件",
            Self::Nested => "子目录技能",
            Self::Plugin => "插件自带",
        }
    }
}

/// 一个分组 chip 的展示数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupChip {
    /// 分组 id；`None` 表示“全部”，`Some("__ungrouped__")` 表示“未分组”。
    pub id: Option<String>,
    /// 标签。
    pub label: String,
    /// 当前工作区/列表可见成员数。
    pub count: usize,
    /// 是否可点击（0 置灰）。
    pub enabled: bool,
    /// 是否选中。
    pub active: bool,
}

/// 页面布局模式（窄容器 ≤ 1000px 单栏切换）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CatalogLayout {
    /// 宽容器：左栏 + 右栏并排。
    Wide,
    /// 窄容器：列表 / 右栏单栏切换。
    Compact,
}

/// 当前键盘输入写入的目标。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum EditTarget {
    #[default]
    None,
    Search,
    McpSearch,
    AddSkillPath,
    GroupMgrNew,
    GroupMgrRename(Id),
    McpGroupNew,
    McpGroupRename(Id),
    McpName,
    McpDescription,
    McpCommand,
    McpCwd,
    McpUrl,
    McpArg(usize),
    McpEnvKey(usize),
    McpEnvValue(usize),
    McpHeaderKey(usize),
    McpHeaderValue(usize),
    McpOAuth,
    McpAuthProvider,
    McpJsonInput,
}

/// 分组管理右栏状态。
#[derive(Debug, Clone, Default)]
pub(crate) struct GroupManagerState {
    pub(crate) new_name: String,
    pub(crate) rename_group: Option<Id>,
    pub(crate) rename_buffer: String,
    pub(crate) confirm_delete: Option<Id>,
    pub(crate) add_open: Option<Id>,
}

/// 删除后待撤销的 toast 状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UndoDeleteState {
    pub(crate) token: Option<String>,
    pub(crate) capability_id: Id,
    pub(crate) name: String,
}

/// 键值行（环境变量/请求头）。敏感键的已保存值不显示在界面上，留空保存时保留旧值。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct KvRow {
    pub(crate) key: String,
    pub(crate) value: String,
    pub(crate) original_value: Option<String>,
}

impl KvRow {
    pub(crate) fn from_saved(key: String, value: String) -> Self {
        if key_is_sensitive(&key) {
            Self { key, value: String::new(), original_value: Some(value) }
        } else {
            Self { key, value, original_value: None }
        }
    }

    pub(crate) fn sensitive(&self) -> bool {
        key_is_sensitive(&self.key)
    }

    pub(crate) fn saved_hidden(&self) -> bool {
        self.sensitive() && self.original_value.is_some() && self.value.is_empty()
    }

    pub(crate) fn resolved_value(&self) -> Option<String> {
        let key = self.key.trim();
        if key.is_empty() {
            return None;
        }
        if self.value.is_empty() {
            if let Some(original) = &self.original_value {
                return Some(original.clone());
            }
            if self.sensitive() {
                return None;
            }
        }
        Some(self.value.clone())
    }
}

/// 敏感键判定（与 just-catalog 的校验口径一致；仅用于界面脱敏显示）。
pub(crate) fn key_is_sensitive(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    const NEEDLES: [&str; 10] =
        ["token", "secret", "password", "passwd", "pwd", "api-key", "apikey", "auth", "cookie", "credential"];
    NEEDLES.iter().any(|needle| lower.contains(needle))
        || lower == "key"
        || lower.ends_with("_key")
        || lower.ends_with("-key")
        || lower.contains("private")
}

/// MCP 表单草稿（就地表单；参数与环境变量/请求头为逐项行，保证无损往返）。
#[derive(Debug, Clone, Default)]
pub(crate) struct McpEditorState {
    pub(crate) editing_id: Option<Id>,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) is_http: bool,
    pub(crate) command: String,
    pub(crate) args: Vec<String>,
    pub(crate) cwd: String,
    pub(crate) env_rows: Vec<KvRow>,
    pub(crate) url: String,
    pub(crate) header_rows: Vec<KvRow>,
    pub(crate) oauth: String,
    pub(crate) auth_provider: String,
    pub(crate) legacy_error: Option<String>,
}

impl McpEditorState {
    pub(crate) fn from_record(record: &McpServerRecord) -> Self {
        Self::from_draft(&record.draft, Some(record.id.clone()))
    }

    pub(crate) fn from_draft(draft: &McpServerDraft, editing_id: Option<Id>) -> Self {
        let mut state = Self {
            editing_id,
            name: draft.name.clone(),
            description: draft.description.clone(),
            ..Self::default()
        };
        match &draft.transport {
            McpTransport::Stdio(config) => {
                state.is_http = false;
                state.command = config.command.clone();
                state.args = config.args.clone();
                state.cwd = config.cwd.clone().unwrap_or_default();
                state.env_rows =
                    config.env.iter().map(|(k, v)| KvRow::from_saved(k.clone(), v.clone())).collect();
            }
            McpTransport::Http(config) => {
                state.is_http = true;
                state.url = config.url.clone();
                state.header_rows =
                    config.headers.iter().map(|(k, v)| KvRow::from_saved(k.clone(), v.clone())).collect();
                state.oauth = config
                    .oauth
                    .as_ref()
                    .and_then(|oauth| serde_json::to_string(oauth).ok())
                    .unwrap_or_default();
                state.auth_provider =
                    config.auth.as_ref().map(|auth| auth.provider.clone()).unwrap_or_default();
            }
        }
        state
    }

    pub(crate) fn field_mut(&mut self, field: McpField) -> Option<&mut String> {
        match field {
            McpField::Name => Some(&mut self.name),
            McpField::Description => Some(&mut self.description),
            McpField::Command => Some(&mut self.command),
            McpField::Cwd => Some(&mut self.cwd),
            McpField::Url => Some(&mut self.url),
            McpField::OAuth => Some(&mut self.oauth),
            McpField::AuthProvider => Some(&mut self.auth_provider),
            McpField::Args | McpField::Env | McpField::Headers => None,
        }
    }

    pub(crate) fn set_field(&mut self, field: McpField, value: String) {
        match field {
            McpField::Args => match serde_json::from_str::<Vec<String>>(value.trim()) {
                Ok(list) if value.trim().is_empty() || value.trim().starts_with('[') => {
                    self.args = list;
                    self.legacy_error = None;
                }
                _ => {
                    self.legacy_error =
                        Some("参数必须是字符串数组（例如 [\"-y\", \"示例参数\"]）".to_string())
                }
            },
            McpField::Env => match parse_json_map(&value, "环境变量") {
                Ok(map) => {
                    self.env_rows = map.into_iter().map(|(k, v)| KvRow::from_saved(k, v)).collect();
                    self.legacy_error = None;
                }
                Err(error) => self.legacy_error = Some(error),
            },
            McpField::Headers => match parse_json_map(&value, "请求头") {
                Ok(map) => {
                    self.header_rows = map.into_iter().map(|(k, v)| KvRow::from_saved(k, v)).collect();
                    self.legacy_error = None;
                }
                Err(error) => self.legacy_error = Some(error),
            },
            other => {
                if let Some(buffer) = self.field_mut(other) {
                    *buffer = value;
                }
            }
        }
    }

    fn collect_rows(rows: &[KvRow], label: &str) -> Result<BTreeMap<String, String>, String> {
        let mut map = BTreeMap::new();
        for row in rows {
            let key = row.key.trim();
            if key.is_empty() {
                continue;
            }
            if row.sensitive() && row.value.trim().is_empty() && row.original_value.is_none() {
                return Err(format!(
                    "{label} {key} 可能包含秘密，只接受纯环境变量引用（写成 $变量名 或 ${{变量名}}），不能为空"
                ));
            }
            if let Some(value) = row.resolved_value() {
                map.insert(key.to_string(), value);
            }
        }
        Ok(map)
    }

    pub(crate) fn to_draft(&self) -> Result<McpServerDraft, String> {
        if let Some(error) = &self.legacy_error {
            return Err(error.clone());
        }
        let transport = if self.is_http {
            let headers = Self::collect_rows(&self.header_rows, "请求头")?;
            let oauth = if self.oauth.trim().is_empty() {
                None
            } else {
                Some(
                    serde_json::from_str::<OAuthConfig>(self.oauth.trim())
                        .map_err(|error| format!("授权配置不是有效的数据格式：{error}"))?,
                )
            };
            let auth = if self.auth_provider.trim().is_empty() {
                None
            } else {
                Some(ProviderAuthConfig { provider: self.auth_provider.trim().to_string() })
            };
            McpTransport::Http(HttpServerConfig { url: self.url.clone(), headers, oauth, auth })
        } else {
            let env = Self::collect_rows(&self.env_rows, "环境变量")?;
            let cwd = if self.cwd.trim().is_empty() { None } else { Some(self.cwd.clone()) };
            McpTransport::Stdio(StdioServerConfig {
                command: self.command.clone(),
                args: self.args.iter().filter(|arg| !arg.is_empty()).cloned().collect(),
                env,
                cwd,
            })
        };
        let draft =
            McpServerDraft { name: self.name.clone(), description: self.description.clone(), transport };
        draft.validate().map_err(|error| error.message().to_string())?;
        Ok(draft)
    }

    pub(crate) fn signature(&self) -> String {
        match self.to_draft() {
            Ok(draft) => serde_json::to_string(&draft).unwrap_or_default(),
            Err(error) => format!("ERR:{error}:{:?}", self),
        }
    }
}

fn parse_json_map(input: &str, label: &str) -> Result<BTreeMap<String, String>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(BTreeMap::new());
    }
    serde_json::from_str::<BTreeMap<String, String>>(trimmed).map_err(|error| {
        format!("{label}必须是键值对象（键和值都是字符串，例如 {{\"键\": \"值\"}}）：{error}")
    })
}

/// 解析粘贴的标准 MCP JSON（兼容 `mcpServers` / `servers` / 单服务器对象 / 裸映射）。
///
/// 返回 `(显示用原始名, 草稿)`；不落库，只用于填充新增向导表单。
pub fn parse_mcp_json(raw: &str) -> Result<Vec<(String, McpServerDraft)>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请先粘贴 JSON 配置内容。".to_string());
    }
    let parsed: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|error| format!("JSON 解析失败：{error}"))?;
    let Some(object) = parsed.as_object() else {
        return Err("未识别到有效的 MCP 服务器配置（需包含 command 或 url 字段）。".to_string());
    };
    let mut entries: Vec<(String, &serde_json::Map<String, serde_json::Value>)> = Vec::new();
    let map_source = object
        .get("mcpServers")
        .and_then(|v| v.as_object())
        .or_else(|| object.get("servers").and_then(|v| v.as_object()));
    if let Some(map) = map_source {
        for (key, value) in map {
            if let Some(cfg) = value.as_object() {
                entries.push((key.clone(), cfg));
            }
        }
    } else if object.contains_key("command") || object.contains_key("url") || object.contains_key("serverUrl")
    {
        let name = object
            .get("serverName")
            .and_then(|v| v.as_str())
            .or_else(|| object.get("name").and_then(|v| v.as_str()))
            .unwrap_or("")
            .to_string();
        entries.push((name, object));
    } else {
        for (key, value) in object {
            if let Some(cfg) = value.as_object() {
                if cfg.contains_key("command") || cfg.contains_key("url") || cfg.contains_key("serverUrl") {
                    entries.push((key.clone(), cfg));
                }
            }
        }
    }
    let mut results = Vec::new();
    for (raw_name, cfg) in entries {
        let url = cfg
            .get("url")
            .and_then(|v| v.as_str())
            .or_else(|| cfg.get("serverUrl").and_then(|v| v.as_str()))
            .unwrap_or("")
            .to_string();
        let command = cfg.get("command").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if url.is_empty() && command.is_empty() {
            continue;
        }
        let transport_tag = cfg.get("transport").and_then(|v| v.as_str()).unwrap_or("");
        let type_tag = cfg.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let is_http = !url.is_empty()
            && (matches!(transport_tag, "streamable-http" | "http")
                || matches!(type_tag, "http" | "streamable-http")
                || command.is_empty());
        let declared_name = cfg
            .get("serverName")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| cfg.get("name").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()))
            .unwrap_or(raw_name.as_str());
        let name = sanitize_mcp_slug(declared_name);
        let description = cfg.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let mut env = BTreeMap::new();
        if let Some(map) = cfg.get("env").and_then(|v| v.as_object()) {
            for (key, value) in map {
                env.insert(key.clone(), json_scalar_to_string(value));
            }
        }
        let mut headers = BTreeMap::new();
        if let Some(map) = cfg.get("headers").and_then(|v| v.as_object()) {
            for (key, value) in map {
                headers.insert(key.clone(), json_scalar_to_string(value));
            }
        }
        let args: Vec<String> = cfg
            .get("args")
            .and_then(|v| v.as_array())
            .map(|items| items.iter().map(json_scalar_to_string).collect())
            .unwrap_or_default();
        let cwd = cfg.get("cwd").and_then(|v| v.as_str()).map(str::to_string);
        let oauth = cfg
            .get("oauth")
            .and_then(|v| v.as_object())
            .and_then(|_| serde_json::from_value::<OAuthConfig>(cfg.get("oauth")?.clone()).ok());
        let auth = cfg
            .get("auth")
            .and_then(|v| v.as_object())
            .and_then(|auth| auth.get("provider").and_then(|v| v.as_str()))
            .map(|provider| ProviderAuthConfig { provider: provider.to_string() });
        let transport = if is_http {
            McpTransport::Http(HttpServerConfig { url, headers, oauth, auth })
        } else {
            McpTransport::Stdio(StdioServerConfig { command, args, env, cwd })
        };
        results.push((raw_name, McpServerDraft { name, description, transport }));
    }
    if results.is_empty() {
        return Err("未识别到有效的 MCP 服务器配置（需包含 command 或 url 字段）。".to_string());
    }
    Ok(results)
}

fn json_scalar_to_string(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn sanitize_mcp_slug(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() { "mcp".to_string() } else { trimmed.chars().take(64).collect() }
}

/// 可嵌入设置页的 Skill / MCP 视图。
pub struct CatalogView {
    pub(crate) theme: ThemeMode,
    pub(crate) snapshot: CatalogSnapshot,
    pub(crate) host: Option<Arc<dyn CatalogUiHost>>,
    pub(crate) tab: CatalogTab,
    pub(crate) pane: CatalogPane,
    pub(crate) search: String,
    pub(crate) mcp_search: String,
    pub(crate) group_filter: Option<String>,
    pub(crate) mcp_group_filter: Option<String>,
    pub(crate) selected_id: Option<Id>,
    pub(crate) selection_by_user: bool,
    pub(crate) focus_handle: Option<FocusHandle>,
    pub(crate) edit_target: EditTarget,
    pub(crate) notice: Option<String>,
    pub(crate) reduce_motion: bool,
    pub(crate) transition_epoch: u64,
    pub(crate) embedded: bool,
    pub(crate) loading: bool,
    pub(crate) workspaces: Vec<CatalogWorkspaceItem>,
    pub(crate) workspace_follows_app: bool,
    pub(crate) workspace_menu_open: bool,
    pub(crate) tools_menu_open: bool,
    pub(crate) show_plugin_skills: bool,
    pub(crate) source_filter: SkillSourceFilter,
    pub(crate) skill_mode: SkillRightMode,
    pub(crate) doc_rendered: bool,
    pub(crate) frontmatter_open: bool,
    pub(crate) group_tag_menu_open: bool,
    pub(crate) add_target_scope: Scope,
    pub(crate) add_source_path: String,
    pub(crate) add_kind: AddSkillKind,
    pub(crate) batch_mode: bool,
    pub(crate) batch_selected: Vec<Id>,
    pub(crate) batch_group_menu_open: bool,
    pub(crate) group_mgr: GroupManagerState,
    pub(crate) migrate_ids: Vec<Id>,
    pub(crate) migrate_source: Option<Scope>,
    pub(crate) migrate_targets: Vec<Scope>,
    pub(crate) migrate_move: bool,
    pub(crate) migration_results: Vec<SkillMigrationOutcome>,
    pub(crate) undo_delete: Option<UndoDeleteState>,
    pub(crate) mcp_mode: McpRightMode,
    pub(crate) mcp_tab: McpDetailTab,
    pub(crate) mcp_editor: Option<McpEditorState>,
    pub(crate) mcp_editor_baseline: Option<McpServerDraft>,
    pub(crate) mcp_create_scope: Scope,
    pub(crate) mcp_create_input: McpCreateInput,
    pub(crate) mcp_json_input: String,
    pub(crate) mcp_json_candidates: Vec<(String, McpServerDraft)>,
    pub(crate) mcp_json_error: Option<String>,
    pub(crate) draft_test_status: Option<McpConnectionStatus>,
    pub(crate) confirm_delete_mcp: bool,
    pub(crate) tool_ws: Option<Id>,
    pub(crate) tool_permissions: Vec<ToolPermissionRecord>,
    pub(crate) mcp_group_mgr: GroupManagerState,
}

impl CatalogView {
    /// 用初始目录快照构造视图。
    pub fn new(snapshot: CatalogSnapshot) -> Self {
        let show_plugin_skills = snapshot.show_plugin_skills;
        let tool_ws = snapshot.workspace_id.clone();
        let mut view = Self {
            theme: ThemeMode::default(),
            snapshot,
            host: None,
            tab: CatalogTab::Skill,
            pane: CatalogPane::Discover,
            search: String::new(),
            mcp_search: String::new(),
            group_filter: None,
            mcp_group_filter: None,
            selected_id: None,
            selection_by_user: false,
            focus_handle: None,
            edit_target: EditTarget::None,
            notice: None,
            reduce_motion: false,
            transition_epoch: 0,
            embedded: false,
            loading: false,
            workspaces: Vec::new(),
            workspace_follows_app: true,
            workspace_menu_open: false,
            tools_menu_open: false,
            show_plugin_skills,
            source_filter: SkillSourceFilter::All,
            skill_mode: SkillRightMode::Inspect,
            doc_rendered: true,
            frontmatter_open: false,
            group_tag_menu_open: false,
            add_target_scope: Scope::Global,
            add_source_path: String::new(),
            add_kind: AddSkillKind::Markdown,
            batch_mode: false,
            batch_selected: Vec::new(),
            batch_group_menu_open: false,
            group_mgr: GroupManagerState::default(),
            migrate_ids: Vec::new(),
            migrate_source: None,
            migrate_targets: Vec::new(),
            migrate_move: false,
            migration_results: Vec::new(),
            undo_delete: None,
            mcp_mode: McpRightMode::Inspect,
            mcp_tab: McpDetailTab::Configure,
            mcp_editor: None,
            mcp_editor_baseline: None,
            mcp_create_scope: Scope::Global,
            mcp_create_input: McpCreateInput::Form,
            mcp_json_input: String::new(),
            mcp_json_candidates: Vec::new(),
            mcp_json_error: None,
            draft_test_status: None,
            confirm_delete_mcp: false,
            tool_ws,
            tool_permissions: Vec::new(),
            mcp_group_mgr: GroupManagerState::default(),
        };
        view.ensure_selection();
        view
    }

    /// 设置浅色/深色主题。
    pub fn with_theme(mut self, theme: ThemeMode) -> Self {
        self.theme = theme;
        self
    }

    /// 关闭/开启本地短动效（默认开启）。
    pub fn with_reduce_motion(mut self, reduce_motion: bool) -> Self {
        self.reduce_motion = reduce_motion;
        self
    }

    /// 作为设置页扩展嵌入时使用（不重复渲染返回按钮与大标题）。
    pub fn with_embedded(mut self, embedded: bool) -> Self {
        if embedded && !self.embedded {
            self.selected_id = None;
            self.selection_by_user = false;
        }
        self.embedded = embedded;
        self.ensure_selection();
        self
    }

    /// 设置加载态。
    pub fn with_loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    /// 当前是否处于加载态。
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// 设置加载态。
    pub fn set_loading(&mut self, loading: bool) {
        self.loading = loading;
    }

    /// 是否嵌入设置页。
    pub fn is_embedded(&self) -> bool {
        self.embedded
    }

    /// 是否启用短动效。
    pub fn motion_enabled(&self) -> bool {
        !self.reduce_motion
    }

    /// 用于切换动效重放的单调序号。
    pub fn transition_epoch(&self) -> u64 {
        self.transition_epoch
    }

    /// 短促 eased reveal；`reduce_motion` 为 true 时返回 None。
    pub fn reveal_spec(&self, speed: MotionSpeed, rise_px: f32) -> Option<RevealSpec> {
        RevealSpec::rise(&Theme::for_mode(self.theme), speed, self.reduce_motion, rise_px)
    }

    pub(crate) fn bump_transition(&mut self) {
        self.transition_epoch = self.transition_epoch.wrapping_add(1);
    }

    /// 注入宿主回调。
    pub fn with_host(mut self, host: Arc<dyn CatalogUiHost>) -> Self {
        self.host = Some(host);
        self.sync_workspaces();
        self
    }

    /// 当前主题模式。
    pub fn theme_mode(&self) -> ThemeMode {
        self.theme
    }

    /// 取得（必要时创建）视图根焦点句柄。
    pub fn focus_handle(&mut self, cx: &mut Context<Self>) -> gpui::FocusHandle {
        self.focus_handle.get_or_insert_with(|| cx.focus_handle()).clone()
    }

    /// 当前目录快照。
    pub fn snapshot(&self) -> &CatalogSnapshot {
        &self.snapshot
    }

    /// 重新从宿主读取工作区列表。
    pub fn sync_workspaces(&mut self) {
        if let Some(host) = &self.host {
            self.workspaces = host.list_workspaces();
        }
    }

    /// 用宿主/外部推送的权威快照刷新视图；保留仍然有效的筛选与选择。
    pub fn set_snapshot(&mut self, snapshot: CatalogSnapshot) {
        self.snapshot = snapshot;
        self.loading = false;
        self.show_plugin_skills = self.snapshot.show_plugin_skills;
        let valid_groups: Vec<String> = self.groups_all().iter().map(|g| g.id().to_string()).collect();
        if let Some(filter) = &self.group_filter {
            if filter != "__ungrouped__" && !valid_groups.contains(filter) {
                self.group_filter = None;
            }
        }
        if let Some(filter) = &self.mcp_group_filter {
            if filter != "__ungrouped__" && !valid_groups.contains(filter) {
                self.mcp_group_filter = None;
            }
        }
        let batch_ids: Vec<Id> = self.batch_selected.clone();
        self.batch_selected.retain(|id| {
            self.snapshot.items.iter().any(|item| &item.id == id && item.kind == CapabilityKind::Skill)
                && batch_ids.contains(id)
        });
        let selected_gone = match &self.selected_id {
            Some(id) => match self.snapshot.item(id) {
                Some(item) => item.kind != self.tab.kind(),
                None => true,
            },
            None => false,
        };
        if selected_gone {
            self.selected_id = None;
            self.selection_by_user = false;
            if self.tab == CatalogTab::Mcp && self.mcp_mode == McpRightMode::Inspect {
                self.mcp_editor = None;
                self.mcp_editor_baseline = None;
            }
        }
        if self.tab == CatalogTab::Mcp && self.mcp_mode == McpRightMode::Inspect {
            if let Some(id) = self.selected_id.clone() {
                if let Some(item) = self.snapshot.item(&id) {
                    if let Some(record) = &item.mcp {
                        let same_editing = self.mcp_editor.as_ref().and_then(|e| e.editing_id.as_deref())
                            == Some(id.as_str());
                        if !same_editing || !self.mcp_editor_dirty() {
                            let baseline = record.draft.clone();
                            let editor = McpEditorState::from_record(record);
                            self.mcp_editor = Some(editor);
                            self.mcp_editor_baseline = Some(baseline);
                        }
                    }
                }
            }
        }
        if self.tool_ws.is_none() {
            self.tool_ws = self.snapshot.workspace_id.clone();
        }
        if let Some(id) = self.selected_id.clone() {
            if let Some(item) = self.snapshot.item(&id) {
                if item.kind == CapabilityKind::Mcp && self.tool_ws == self.snapshot.workspace_id {
                    self.tool_permissions = item.tool_permissions.clone();
                }
            }
        }
        self.ensure_selection();
    }

    /// 当前页签。
    pub fn tab(&self) -> CatalogTab {
        self.tab
    }

    /// 切换页签。
    pub fn set_tab(&mut self, tab: CatalogTab) {
        if self.tab != tab {
            self.bump_transition();
            self.group_filter = None;
            self.mcp_group_filter = None;
            self.workspace_menu_open = false;
            self.tools_menu_open = false;
            self.edit_target = EditTarget::None;
        }
        self.tab = tab;
        self.pane = CatalogPane::default_for(tab);
        if let Some(id) = self.selected_id.clone() {
            if self.snapshot.item(&id).map(|item| item.kind != tab.kind()).unwrap_or(true) {
                self.selected_id = None;
                self.selection_by_user = false;
            }
        }
        if tab == CatalogTab::Skill {
            self.mcp_mode = McpRightMode::Inspect;
        } else {
            self.skill_mode = SkillRightMode::Inspect;
            if let Some(id) = self.selected_id.clone() {
                self.hydrate_mcp_editor_for(&id);
            }
        }
        self.ensure_selection();
    }

    /// 旧版导航项（始终返回当前页签默认值；新界面不渲染旧导航）。
    pub fn pane(&self) -> CatalogPane {
        self.pane
    }

    /// 旧版导航切换（已移除，忽略；保留公开 API 兼容）。
    pub fn set_pane(&mut self, _pane: CatalogPane) {}

    /// 当前页签搜索词。
    pub fn search_query(&self) -> &str {
        match self.tab {
            CatalogTab::Skill => &self.search,
            CatalogTab::Mcp => &self.mcp_search,
        }
    }

    /// 设置当前页签搜索词。
    pub fn set_search(&mut self, query: impl Into<String>) {
        match self.tab {
            CatalogTab::Skill => self.search = query.into(),
            CatalogTab::Mcp => self.mcp_search = query.into(),
        }
        self.ensure_selection();
    }

    /// 设置技能搜索词。
    pub fn set_skill_search(&mut self, query: impl Into<String>) {
        self.search = query.into();
        self.ensure_selection();
    }

    /// 设置 MCP 搜索词。
    pub fn set_mcp_search(&mut self, query: impl Into<String>) {
        self.mcp_search = query.into();
        self.ensure_selection();
    }

    /// 当前分组筛选（None = 全部；`Some("__ungrouped__")` = 未分组）。
    pub fn group_filter(&self) -> Option<&str> {
        match self.tab {
            CatalogTab::Skill => self.group_filter.as_deref(),
            CatalogTab::Mcp => self.mcp_group_filter.as_deref(),
        }
    }

    /// 设置分组筛选；取消传 None。
    pub fn set_group_filter(&mut self, group_id: Option<impl Into<String>>) {
        let value = group_id.map(Into::into);
        match self.tab {
            CatalogTab::Skill => self.group_filter = value,
            CatalogTab::Mcp => self.mcp_group_filter = value,
        }
        self.ensure_selection();
    }

    /// 当前选中条目的 id。
    pub fn selected_id(&self) -> Option<&str> {
        self.selected_id.as_deref()
    }

    /// 当前选中条目（仍须存在于快照中）。
    pub fn selected_item(&self) -> Option<&CatalogItem> {
        self.selected_id.as_deref().and_then(|id| self.snapshot.item(id))
    }

    /// 选中一个存在的条目。
    pub fn select(&mut self, capability_id: &str) {
        let Some(item) = self.snapshot.item(capability_id).cloned() else {
            return;
        };
        if item.kind != self.tab.kind() {
            return;
        }
        if self.selected_id.as_deref() != Some(capability_id) {
            self.bump_transition();
        }
        self.selected_id = Some(capability_id.to_string());
        self.selection_by_user = true;
        self.edit_target = EditTarget::None;
        self.notice = None;
        if self.tab == CatalogTab::Skill {
            self.skill_mode = SkillRightMode::Inspect;
            self.group_tag_menu_open = false;
            self.mcp_mode = McpRightMode::Inspect;
        } else {
            self.mcp_mode = McpRightMode::Inspect;
            self.mcp_tab = McpDetailTab::Configure;
            self.confirm_delete_mcp = false;
            self.draft_test_status = None;
            self.tool_ws = self.snapshot.workspace_id.clone();
            self.tool_permissions = item.tool_permissions.clone();
            self.hydrate_mcp_editor_for(capability_id);
        }
    }

    /// 清除选中项（返回列表）。
    pub fn clear_selection(&mut self) {
        self.selection_by_user = false;
        if self.selected_id.take().is_some() {
            self.bump_transition();
        }
        self.skill_mode = SkillRightMode::Inspect;
        self.mcp_mode = McpRightMode::Inspect;
        self.mcp_editor = None;
        self.mcp_editor_baseline = None;
        self.edit_target = EditTarget::None;
        self.group_tag_menu_open = false;
        self.confirm_delete_mcp = false;
    }

    /// 当前提示信息。
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// 异步宿主操作完成后直接显示结果提示。
    pub fn show_notice(&mut self, message: impl Into<String>) {
        self.notice = Some(message.into());
    }

    /// 宿主提供的工作区列表。
    pub fn workspaces(&self) -> &[CatalogWorkspaceItem] {
        &self.workspaces
    }

    /// 当前项目作用域（快照的 workspace_id）。
    pub fn current_workspace_id(&self) -> Option<&str> {
        self.snapshot.workspace_id.as_deref()
    }

    /// 当前项目显示名。
    pub fn current_workspace_name(&self) -> Option<&str> {
        self.snapshot.workspace_name.as_deref()
    }

    /// 当前技能页左栏作用域（全局或当前工作区）。
    pub fn current_scope(&self) -> Scope {
        match &self.snapshot.workspace_id {
            Some(id) => Scope::Workspace(id.clone()),
            None => Scope::Global,
        }
    }

    /// 存在工作区级设置的工作区。
    pub fn workspaces_with_config(&self) -> Vec<&CatalogWorkspaceItem> {
        self.workspaces.iter().filter(|workspace| workspace.has_workspace_config).collect()
    }

    // ------------------------------------------------------------------
    // 布局与旧导航兼容
    // ------------------------------------------------------------------

    /// 按窗口宽度决定布局：≤ 1000px 单栏切换。
    pub fn layout_mode(&self, width: f32) -> CatalogLayout {
        if width <= 1000.0 { CatalogLayout::Compact } else { CatalogLayout::Wide }
    }

    /// 左栏固定宽度（技能 320px / MCP 304px）。
    pub fn list_column_width(&self) -> f32 {
        match self.tab {
            CatalogTab::Skill => 320.0,
            CatalogTab::Mcp => 304.0,
        }
    }

    /// 右栏单列工作区最大宽度（技能 840px / MCP 760px）。
    pub fn detail_max_width(&self) -> f32 {
        match self.tab {
            CatalogTab::Skill => 840.0,
            CatalogTab::Mcp => 760.0,
        }
    }

    /// 新界面不再渲染旧“发现技能/全局/项目”导航。
    pub fn shows_legacy_scope_nav(&self) -> bool {
        false
    }

    /// 当前是否显示右栏（宽容器始终显示；窄容器仅用户进入详情/右栏模式时显示）。
    pub fn shows_right_panel(&self, width: f32) -> bool {
        if self.layout_mode(width) == CatalogLayout::Wide {
            return true;
        }
        match self.tab {
            CatalogTab::Skill => {
                self.skill_mode != SkillRightMode::Inspect
                    || (self.selection_by_user && self.selected_item().is_some())
            }
            CatalogTab::Mcp => {
                self.mcp_mode != McpRightMode::Inspect
                    || (self.selection_by_user && self.selected_item().is_some())
            }
        }
    }

    /// 当前是否显示左栏列表。
    pub fn shows_list_column(&self, width: f32) -> bool {
        self.layout_mode(width) == CatalogLayout::Wide || !self.shows_right_panel(width)
    }

    // ------------------------------------------------------------------
    // 分类 / 过滤
    // ------------------------------------------------------------------

    fn groups_all(&self) -> Vec<&GroupRecord> {
        if self.snapshot.all_groups.is_empty() {
            self.snapshot.groups.iter().collect()
        } else {
            self.snapshot.all_groups.iter().collect()
        }
    }

    fn item_any(&self, id: &str) -> Option<&CatalogItem> {
        self.snapshot.all_items.iter().find(|item| item.id == id).or_else(|| self.snapshot.item(id))
    }

    /// 技能是否来自可写来源（应用技能库或受信工作区技能目录）。
    pub fn is_writable_skill(item: &CatalogItem) -> bool {
        match item.location {
            CatalogLocation::AppLibrary => true,
            CatalogLocation::ProjectAgents | CatalogLocation::ProjectPi => {
                matches!(item.scope, Scope::Workspace(_))
            }
            _ => false,
        }
    }

    /// 来源分类。
    pub fn skill_source_category(location: CatalogLocation) -> SkillSourceFilter {
        match location {
            CatalogLocation::AppLibrary
            | CatalogLocation::ProjectAgents
            | CatalogLocation::ProjectPi
            | CatalogLocation::CustomWorkspace => SkillSourceFilter::Local,
            CatalogLocation::AncestorAgents | CatalogLocation::CustomGlobal => SkillSourceFilter::Nested,
            CatalogLocation::AppDirectory
            | CatalogLocation::GlobalAgent
            | CatalogLocation::PiAgentSkills
            | CatalogLocation::UserAgentsSkills => SkillSourceFilter::Plugin,
            CatalogLocation::McpGlobal | CatalogLocation::McpWorkspace => SkillSourceFilter::Local,
        }
    }

    fn skill_source_visible(&self, item: &CatalogItem) -> bool {
        let category = Self::skill_source_category(item.location);
        if !self.show_plugin_skills && category == SkillSourceFilter::Plugin {
            return false;
        }
        self.source_filter == SkillSourceFilter::All || self.source_filter == category
    }

    fn terms_match(item: &CatalogItem, terms: &[String], include_content: bool) -> bool {
        if terms.is_empty() {
            return true;
        }
        let mut parts = vec![item.name.clone(), item.description.clone(), item.source_label.clone()];
        if include_content {
            if let Some(content) = &item.skill_content {
                parts.push(content.clone());
            }
            if let Some(record) = &item.mcp {
                parts.push(record.draft.transport_label().to_string());
                for (label, value) in record.draft.summary_lines() {
                    parts.push(label);
                    parts.push(value);
                }
                for tool in &record.status.tools {
                    parts.push(tool.name.clone());
                    parts.push(tool.description.clone());
                }
            }
        }
        let haystack = parts.join("\n").to_lowercase();
        terms.iter().all(|term| haystack.contains(term))
    }

    fn visible_skill_items_pre_group(&self) -> Vec<&CatalogItem> {
        let terms: Vec<String> = self.search.split_whitespace().map(|t| t.to_lowercase()).collect();
        self.snapshot
            .items
            .iter()
            .filter(|item| {
                item.kind == CapabilityKind::Skill
                    && self.skill_source_visible(item)
                    && Self::terms_match(item, &terms, false)
            })
            .collect()
    }

    fn visible_mcp_items_pre_group(&self) -> Vec<&CatalogItem> {
        let terms: Vec<String> = self.mcp_search.split_whitespace().map(|t| t.to_lowercase()).collect();
        self.snapshot
            .items
            .iter()
            .filter(|item| item.kind == CapabilityKind::Mcp && Self::terms_match(item, &terms, true))
            .collect()
    }

    fn matches_group_filter(&self, item: &CatalogItem, filter: Option<&str>) -> bool {
        let groups = self.groups_all();
        match filter {
            None => true,
            Some("__ungrouped__") => !groups.iter().any(|group| group.members.contains(&item.id)),
            Some(group_id) => groups
                .iter()
                .find(|group| group.id() == group_id)
                .map(|group| group.members.contains(&item.id))
                .unwrap_or(false),
        }
    }

    /// 当前页签按搜索/来源/分组筛选后的条目（保持快照稳定顺序）。
    pub fn filtered_items(&self) -> Vec<&CatalogItem> {
        match self.tab {
            CatalogTab::Skill => self
                .visible_skill_items_pre_group()
                .into_iter()
                .filter(|item| self.matches_group_filter(item, self.group_filter.as_deref()))
                .collect(),
            CatalogTab::Mcp => self
                .visible_mcp_items_pre_group()
                .into_iter()
                .filter(|item| self.matches_group_filter(item, self.mcp_group_filter.as_deref()))
                .collect(),
        }
    }

    /// 当前页签的可见条目（供 MCP 分组管理等使用）。
    pub fn visible_items(&self) -> Vec<&CatalogItem> {
        self.filtered_items()
    }

    /// 分组 chips 数据（全部 + 各组 + 未分组），计数为当前可见成员数（搜索/来源筛选后、分组筛选前）。
    pub fn group_chips(&self, kind: CapabilityKind) -> Vec<GroupChip> {
        let pre: Vec<&CatalogItem> = match kind {
            CapabilityKind::Skill => self.visible_skill_items_pre_group(),
            CapabilityKind::Mcp => self.visible_mcp_items_pre_group(),
        };
        let groups = self.groups_all();
        let active_filter = match kind {
            CapabilityKind::Skill => self.group_filter.as_deref(),
            CapabilityKind::Mcp => self.mcp_group_filter.as_deref(),
        };
        let mut chips = vec![GroupChip {
            id: None,
            label: "全部".to_string(),
            count: pre.len(),
            enabled: true,
            active: active_filter.is_none(),
        }];
        for group in &groups {
            let count = pre.iter().filter(|item| group.members.contains(&item.id)).count();
            chips.push(GroupChip {
                id: Some(group.id().to_string()),
                label: group.name().to_string(),
                count,
                enabled: count > 0,
                active: active_filter == Some(group.id()),
            });
        }
        let ungrouped =
            pre.iter().filter(|item| !groups.iter().any(|group| group.members.contains(&item.id))).count();
        if ungrouped > 0 && ungrouped < pre.len() {
            chips.push(GroupChip {
                id: Some("__ungrouped__".to_string()),
                label: "未分组".to_string(),
                count: ungrouped,
                enabled: true,
                active: active_filter == Some("__ungrouped__"),
            });
        }
        chips
    }

    /// 某分组当前可见成员数（供测试/渲染）。
    pub fn group_visible_count(&self, group_id: &str, kind: CapabilityKind) -> usize {
        let pre: Vec<&CatalogItem> = match kind {
            CapabilityKind::Skill => self.visible_skill_items_pre_group(),
            CapabilityKind::Mcp => self.visible_mcp_items_pre_group(),
        };
        let Some(group) = self.groups_all().into_iter().find(|group| group.id() == group_id) else {
            return 0;
        };
        pre.iter().filter(|item| group.members.contains(&item.id)).count()
    }

    /// 按 id 找全部作用域里的条目（跨工作区组成员显示）。
    pub fn item_by_id(&self, id: &str) -> Option<&CatalogItem> {
        self.item_any(id)
    }

    /// 全部分组（所有作用域）。
    pub fn all_groups(&self) -> Vec<&GroupRecord> {
        self.groups_all()
    }

    pub(crate) fn ensure_selection(&mut self) {
        let filtered: Vec<Id> = self.filtered_items().iter().map(|item| item.id.clone()).collect();
        if let Some(selected) = &self.selected_id {
            if filtered.iter().any(|id| id == selected) {
                return;
            }
        }
        self.selected_id = None;
        self.selection_by_user = false;
        if self.embedded {
            return;
        }
        if let Some(first) = filtered.first().cloned() {
            self.selected_id = Some(first.clone());
            if self.tab == CatalogTab::Mcp {
                self.hydrate_mcp_editor_for(&first);
            }
        }
    }

    // ------------------------------------------------------------------
    // 宿主动作
    // ------------------------------------------------------------------

    pub(crate) fn dispatch(&mut self, result: HostResult) -> bool {
        match result {
            Ok(Some(snapshot)) => {
                self.notice = None;
                self.set_snapshot(snapshot);
                self.sync_workspaces();
                true
            }
            Ok(None) => {
                self.notice = Some("操作已提交，等待宿主刷新目录快照。".to_string());
                false
            }
            Err(error) => {
                self.notice = Some(error.message().to_string());
                false
            }
        }
    }

    pub(crate) fn no_host(&mut self) {
        self.notice = Some("未接入宿主：当前仅预览，更改不会保存。".to_string());
    }

    /// 返回按钮。
    pub fn back(&mut self) {
        if let Some(host) = self.host.clone() {
            host.back();
        }
    }

    /// 在精确作用域设置/清除某项显式开关（None = 清除）。
    pub fn set_capability_enabled_at(&mut self, capability_id: &str, scope: &Scope, enabled: Option<bool>) {
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.set_capability_enabled_at(capability_id, scope, enabled);
        self.dispatch(result);
    }

    /// 设置某层显式开关（None = 继承；旧 API）。
    pub fn set_capability_enabled(&mut self, capability_id: &str, layer: ToggleLayer, enabled: Option<bool>) {
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.set_capability_enabled(capability_id, layer, enabled);
        self.dispatch(result);
    }

    /// 旧 API：切换全局显式开关。
    pub fn toggle_global_explicit(&mut self, capability_id: &str) {
        let Some(item) = self.snapshot.item(capability_id) else {
            return;
        };
        let checked = matches!(item.effective.global_explicit, Override::On);
        self.set_capability_enabled(capability_id, ToggleLayer::Global, Some(!checked));
    }

    /// 旧 API：设置某层三态覆盖（新界面不渲染三态控件，保留兼容）。
    pub fn set_explicit_at(&mut self, capability_id: &str, layer: ToggleLayer, choice: Override) {
        let enabled = match choice {
            Override::On => Some(true),
            Override::Off => Some(false),
            Override::Inherit => None,
        };
        if layer == ToggleLayer::Workspace && self.snapshot.workspace_id.is_none() {
            self.notice = Some("当前没有选中的工作区，不能设置工作区层开关。".to_string());
            return;
        }
        self.set_capability_enabled(capability_id, layer, enabled);
    }

    /// 切换技能行尾开关（只读来源禁用并提示）。
    pub fn toggle_skill_enabled(&mut self, capability_id: &str) {
        let Some(item) = self.snapshot.item(capability_id).cloned() else {
            return;
        };
        if item.kind != CapabilityKind::Skill {
            return;
        }
        if !Self::is_writable_skill(&item) {
            self.notice = Some(format!("技能「{}」来自只读来源，不能停用或启用。", item.name));
            return;
        }
        let scope = self.current_scope();
        self.set_capability_enabled_at(capability_id, &scope, Some(!item.enabled()));
    }

    /// 切换 MCP 行尾/hero 开关（写入该服务器自身作用域）。
    pub fn toggle_mcp_enabled(&mut self, capability_id: &str) {
        let Some(item) = self.snapshot.item(capability_id).cloned() else {
            return;
        };
        if item.kind != CapabilityKind::Mcp {
            return;
        }
        let scope = item.scope.clone();
        self.set_capability_enabled_at(capability_id, &scope, Some(!item.enabled()));
    }

    /// 旧 API：启用/停用分组。
    pub fn set_group_enabled(&mut self, group_id: &str, enabled: bool) {
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.set_group_enabled(group_id, enabled);
        self.dispatch(result);
    }

    /// 旧 API：切换整组启用。
    pub fn toggle_group_checked(&mut self, group_id: &str) {
        let Some(group) = self.groups_all().into_iter().find(|group| group.id() == group_id) else {
            return;
        };
        let enabled = group.enabled;
        self.set_group_enabled(group_id, !enabled);
    }

    /// 旧 API：宿主导入技能到应用技能库。
    pub fn import_skill(&mut self) {
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.import_skill();
        self.dispatch(result);
    }

    /// 测试连接（宿主使用真实 Connector）。
    pub fn test_connection(&mut self, capability_id: &str) {
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.test_connection(capability_id);
        self.dispatch(result);
    }

    /// 单服重启（宿主使用真实 Connector）。
    pub fn restart_server(&mut self, capability_id: &str) {
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.restart_server(capability_id);
        self.dispatch(result);
    }

    /// 删除任意目录条目（旧 API，无撤销）。
    pub fn delete_capability(&mut self, capability_id: &str) {
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.delete_capability(capability_id);
        if self.dispatch(result) && self.selected_id.as_deref() == Some(capability_id) {
            self.clear_selection();
        }
    }

    /// 删除选中的技能（带撤销 toast；只读来源拒绝）。
    pub fn delete_selected_skill(&mut self) {
        let Some(item) = self.selected_item().cloned() else {
            return;
        };
        if item.kind != CapabilityKind::Skill {
            return;
        }
        if !Self::is_writable_skill(&item) {
            self.notice = Some(format!("技能「{}」来自只读来源，不能删除。", item.name));
            return;
        }
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        match host.delete_skill_with_undo(&item.id) {
            Ok(DeleteOutcome { snapshot, undo_token, message }) => {
                if let Some(snapshot) = snapshot {
                    self.set_snapshot(snapshot);
                }
                self.undo_delete = Some(UndoDeleteState {
                    token: undo_token.clone(),
                    capability_id: item.id.clone(),
                    name: item.name.clone(),
                });
                self.selected_id = None;
                self.selection_by_user = false;
                self.skill_mode = SkillRightMode::Inspect;
                self.bump_transition();
                self.notice = Some(match message {
                    Some(message) => message,
                    None if undo_token.is_some() => format!("已删除 {}", item.name),
                    None => format!("已删除 {}（当前宿主不支持撤销）", item.name),
                });
            }
            Err(error) => self.notice = Some(error.message().to_string()),
        }
    }

    /// 撤销最近一次技能删除（还原失败如实显示原因并保留重试机会）。
    pub fn undo_delete_skill(&mut self) {
        let Some(state) = self.undo_delete.clone() else {
            return;
        };
        let Some(token) = state.token.clone() else {
            self.notice = Some("当前宿主不支持撤销删除。".to_string());
            return;
        };
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        match host.restore_deleted_skill(&token) {
            Ok(Some(snapshot)) => {
                self.set_snapshot(snapshot);
                self.undo_delete = None;
                self.notice = Some(format!("已还原 {}", state.name));
            }
            Ok(None) => {
                self.notice = Some("已提交还原，等待宿主刷新目录快照。".to_string());
            }
            Err(error) => {
                self.notice = Some(format!("还原失败：{}", error.message()));
            }
        }
    }

    /// 当前待撤销删除状态（供渲染 toast）。
    pub fn undo_delete(&self) -> Option<(&str, bool)> {
        self.undo_delete.as_ref().map(|state| (state.name.as_str(), state.token.is_some()))
    }

    /// 关闭撤销 toast。
    pub fn dismiss_undo(&mut self) {
        self.undo_delete = None;
    }

    // ------------------------------------------------------------------
    // 工作区下拉 / 刷新 / 偏好
    // ------------------------------------------------------------------

    /// 技能页工作区下拉是否展开。
    pub fn workspace_menu_open(&self) -> bool {
        self.workspace_menu_open
    }

    /// 切换工作区下拉。
    pub fn toggle_workspace_menu(&mut self) {
        self.workspace_menu_open = !self.workspace_menu_open;
        self.tools_menu_open = false;
    }

    /// 关闭工作区下拉。
    pub fn close_workspace_menu(&mut self) {
        self.workspace_menu_open = false;
    }

    /// 选择技能页左栏工作区（宿主加载该工作区快照）；None = 全局。
    pub fn switch_workspace(&mut self, workspace_id: Option<String>) {
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        self.workspace_follows_app = false;
        let result = host.switch_workspace(workspace_id);
        self.close_workspace_menu();
        self.batch_selected.clear();
        self.batch_mode = false;
        if self.dispatch(result) {
            self.add_target_scope = self.current_scope();
        }
    }

    /// 是否仍在跟随应用当前选中的工作区。
    pub fn follows_app_workspace(&self) -> bool {
        self.workspace_follows_app
    }

    /// 应用级工作区选择变化时调用：切换宿主作用域并恢复跟随。
    pub fn follow_app_workspace(&mut self, workspace_id: Option<String>) {
        self.workspace_follows_app = true;
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.switch_workspace(workspace_id);
        self.dispatch(result);
    }

    /// 请求宿主打开“新建工作区”模态。
    pub fn request_add_workspace(&mut self) {
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        match host.request_add_workspace() {
            Ok(Some(snapshot)) => {
                self.notice = None;
                self.set_snapshot(snapshot);
                self.sync_workspaces();
            }
            Ok(None) => self.notice = None,
            Err(error) => self.notice = Some(error.message().to_string()),
        }
        self.close_workspace_menu();
    }

    /// 重新扫描技能根与 MCP 配置并刷新快照。
    pub fn refresh(&mut self) {
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.refresh(self.snapshot.workspace_id.clone());
        if self.dispatch(result) {
            self.notice = None;
        }
        self.sync_workspaces();
    }

    /// “筛选与操作”浮层是否展开。
    pub fn tools_menu_open(&self) -> bool {
        self.tools_menu_open
    }

    /// 切换“筛选与操作”浮层。
    pub fn toggle_tools_menu(&mut self) {
        self.tools_menu_open = !self.tools_menu_open;
        self.workspace_menu_open = false;
    }

    /// 关闭“筛选与操作”浮层。
    pub fn close_tools_menu(&mut self) {
        self.tools_menu_open = false;
    }

    /// 是否显示插件/内置技能。
    pub fn show_plugin_skills(&self) -> bool {
        self.show_plugin_skills
    }

    /// 切换“显示插件/内置技能”偏好（持久化到宿主）。
    pub fn set_show_plugin_skills(&mut self, show: bool) {
        self.show_plugin_skills = show;
        let Some(host) = self.host.clone() else {
            return;
        };
        let result = host.set_show_plugin_skills(show);
        match result {
            Ok(Some(snapshot)) => self.set_snapshot(snapshot),
            Ok(None) => {}
            Err(error) => self.notice = Some(error.message().to_string()),
        }
        self.ensure_selection();
    }

    /// 当前来源筛选。
    pub fn source_filter(&self) -> SkillSourceFilter {
        self.source_filter
    }

    /// 设置来源筛选。
    pub fn set_source_filter(&mut self, filter: SkillSourceFilter) {
        self.source_filter = filter;
        self.ensure_selection();
    }

    /// 启用/停用当前筛选下的全部可见技能（只读来源跳过并如实提示）。
    pub fn set_all_visible_enabled(&mut self, enabled: bool) {
        let ids: Vec<Id> = self.filtered_items().into_iter().map(|item| item.id.clone()).collect();
        if ids.is_empty() {
            self.notice = Some("当前没有可见技能。".to_string());
            return;
        }
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let scope = self.current_scope();
        let mut ok = 0usize;
        let mut skipped = 0usize;
        let mut failed = Vec::new();
        for id in ids {
            let Some(item) = self.snapshot.item(&id).cloned() else {
                continue;
            };
            if !Self::is_writable_skill(&item) {
                skipped += 1;
                continue;
            }
            match host.set_capability_enabled_at(&id, &scope, Some(enabled)) {
                Ok(Some(snapshot)) => {
                    self.set_snapshot(snapshot);
                    ok += 1;
                }
                Ok(None) => ok += 1,
                Err(error) => failed.push(format!("{}：{}", item.name, error.message())),
            }
        }
        let action = if enabled { "启用" } else { "停用" };
        let mut message = format!("已{action} {ok} 项");
        if skipped > 0 {
            message.push_str(&format!("；跳过 {skipped} 个只读技能"));
        }
        if !failed.is_empty() {
            message.push_str(&format!("；失败 {} 项：{}", failed.len(), failed.join("；")));
        }
        self.notice = Some(message);
    }

    /// 打开某技能目录（宿主实现资源管理器打开）。
    pub fn open_directory_for_selected(&mut self) {
        let Some(item) = self.selected_item().cloned() else {
            return;
        };
        let path = if item.source_path.trim().is_empty() {
            String::new()
        } else {
            std::path::Path::new(&item.source_path)
                .parent()
                .map(|parent| parent.to_string_lossy().to_string())
                .unwrap_or_else(|| item.source_path.clone())
        };
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        host.open_directory(&path);
        self.notice = Some(format!("已请求打开目录：{path}"));
    }

    // ------------------------------------------------------------------
    // 技能右栏：添加
    // ------------------------------------------------------------------

    /// 当前技能右栏模式。
    pub fn skill_mode(&self) -> SkillRightMode {
        self.skill_mode
    }

    /// 进入“添加技能”右栏模式。
    pub fn open_add_mode(&mut self) {
        self.skill_mode = SkillRightMode::Add;
        self.selected_id = None;
        self.selection_by_user = false;
        self.notice = None;
        self.edit_target = EditTarget::None;
        self.add_source_path.clear();
        self.add_target_scope = self.current_scope();
        self.group_tag_menu_open = false;
        self.bump_transition();
    }

    /// 返回技能浏览（关闭右栏非详情模式）。
    pub fn close_right_mode(&mut self) {
        self.skill_mode = SkillRightMode::Inspect;
        self.mcp_mode = McpRightMode::Inspect;
        self.edit_target = EditTarget::None;
        self.notice = None;
        self.bump_transition();
        self.ensure_selection();
    }

    /// 添加目标作用域。
    pub fn add_target_scope(&self) -> &Scope {
        &self.add_target_scope
    }

    /// 设置添加目标作用域。
    pub fn set_add_target_scope(&mut self, scope: Scope) {
        self.add_target_scope = scope;
    }

    /// 当前添加类型。
    pub fn add_kind(&self) -> AddSkillKind {
        self.add_kind
    }

    /// 设置添加类型。
    pub fn set_add_kind(&mut self, kind: AddSkillKind) {
        self.add_kind = kind;
    }

    /// 当前添加路径草稿。
    pub fn add_source_path(&self) -> &str {
        &self.add_source_path
    }

    /// 设置添加路径草稿。
    pub fn set_add_source_path(&mut self, path: impl Into<String>) {
        self.add_source_path = path.into();
    }

    /// 从填写的路径安装技能到目标作用域。
    pub fn submit_add_skill(&mut self) {
        let path = self.add_source_path.trim().to_string();
        if path.is_empty() {
            self.notice = Some("请输入技能文件或文件夹路径。".to_string());
            return;
        }
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let scope = self.add_target_scope.clone();
        let result = host.install_skill_from_path(&path, &scope);
        if self.dispatch(result) {
            self.add_source_path.clear();
            self.edit_target = EditTarget::None;
            self.notice = Some("已添加技能并刷新目录".to_string());
        }
    }

    /// 请求宿主弹出选择器并安装（单文件/文件夹/zip）。
    pub fn pick_and_install(&mut self, kind: AddSkillKind) {
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        self.add_kind = kind;
        let scope = self.add_target_scope.clone();
        let result = host.pick_and_install_skill(kind, &scope);
        if self.dispatch(result) {
            self.notice = Some("已导入技能并刷新目录".to_string());
        }
    }

    // ------------------------------------------------------------------
    // 技能右栏：分组管理
    // ------------------------------------------------------------------

    /// 进入“分组管理”右栏模式。
    pub fn open_group_mode(&mut self) {
        self.skill_mode = SkillRightMode::Groups;
        self.mcp_mode = McpRightMode::Inspect;
        self.selected_id = None;
        self.selection_by_user = false;
        self.notice = None;
        self.edit_target = EditTarget::None;
        self.group_tag_menu_open = false;
        self.group_mgr = GroupManagerState::default();
        self.bump_transition();
    }

    /// 旧 API：打开分组编辑器（映射到右栏分组管理）。
    pub fn open_group_editor(&mut self) {
        self.open_group_mode();
    }

    /// 关闭分组管理。
    pub fn close_group_editor(&mut self) {
        if self.skill_mode == SkillRightMode::Groups || self.mcp_mode == McpRightMode::Groups {
            self.skill_mode = SkillRightMode::Inspect;
            self.mcp_mode = McpRightMode::Inspect;
            self.edit_target = EditTarget::None;
            self.notice = None;
            self.bump_transition();
            self.ensure_selection();
        }
    }

    /// 分组管理是否打开（技能或 MCP）。
    pub fn group_editor_is_open(&self) -> bool {
        self.skill_mode == SkillRightMode::Groups || self.mcp_mode == McpRightMode::Groups
    }

    /// 正在重命名的分组 id。
    pub fn editing_group_id(&self) -> Option<&str> {
        let mgr = if self.mcp_mode == McpRightMode::Groups { &self.mcp_group_mgr } else { &self.group_mgr };
        mgr.rename_group.as_deref()
    }

    /// 技能分组删除是否处于二次确认。
    pub fn group_delete_confirm_pending(&self) -> bool {
        self.group_mgr.confirm_delete.is_some()
    }

    /// 新建分组名称草稿。
    pub fn set_group_new_name(&mut self, name: impl Into<String>) {
        self.group_mgr.new_name = name.into();
    }

    /// 从分组管理输入框创建分组（默认全局作用域）。
    pub fn create_group_from_manager(&mut self) {
        let name = self.group_mgr.new_name.trim().to_string();
        if name.is_empty() {
            self.notice = Some("请填写分组名称".to_string());
            return;
        }
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.create_group(&name, Scope::Global);
        if self.dispatch(result) {
            self.group_mgr.new_name.clear();
            self.edit_target = EditTarget::None;
            self.notice = Some(format!("已创建分组「{name}」"));
        }
    }

    /// 旧 API：从编辑器创建分组。
    pub fn create_group_from_editor(&mut self) {
        self.create_group_from_manager();
    }

    /// 开始重命名分组。
    pub fn begin_rename_group(&mut self, group_id: &str) {
        let Some(name) = self
            .groups_all()
            .into_iter()
            .find(|group| group.id() == group_id)
            .map(|group| group.name().to_string())
        else {
            return;
        };
        self.group_mgr.rename_group = Some(group_id.to_string());
        self.group_mgr.rename_buffer = name;
        self.group_mgr.confirm_delete = None;
        self.edit_target = EditTarget::GroupMgrRename(group_id.to_string());
    }

    /// 设置重命名草稿。
    pub fn set_group_rename_buffer(&mut self, name: impl Into<String>) {
        self.group_mgr.rename_buffer = name.into();
    }

    /// 保存重命名。
    pub fn rename_group_from_manager(&mut self) {
        let Some(group_id) = self.group_mgr.rename_group.clone() else {
            return;
        };
        let new_name = self.group_mgr.rename_buffer.trim().to_string();
        if new_name.is_empty() {
            self.notice = Some("请填写分组名称".to_string());
            return;
        }
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.rename_group(&group_id, &new_name);
        if self.dispatch(result) {
            self.group_mgr.rename_group = None;
            self.group_mgr.rename_buffer.clear();
            self.edit_target = EditTarget::None;
            self.notice = Some(format!("已重命名为「{new_name}」"));
        }
    }

    /// 请求删除分组（第一次点击，进入二次确认）。
    pub fn request_delete_group(&mut self, group_id: &str) {
        self.group_mgr.confirm_delete = Some(group_id.to_string());
    }

    /// 确认删除分组。
    pub fn confirm_delete_group(&mut self, group_id: &str) {
        if self.group_mgr.confirm_delete.as_deref() != Some(group_id) {
            return;
        }
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let name = self
            .groups_all()
            .into_iter()
            .find(|group| group.id() == group_id)
            .map(|group| group.name().to_string())
            .unwrap_or_default();
        let result = host.delete_group(group_id);
        if self.dispatch(result) {
            self.group_mgr.confirm_delete = None;
            self.group_mgr.rename_group = None;
            self.notice = Some(format!("已删除分组「{name}」"));
        }
    }

    /// 取消删除分组确认。
    pub fn cancel_delete_group(&mut self) {
        self.group_mgr.confirm_delete = None;
    }

    /// 展开/收起“从当前工作区添加”列表。
    pub fn toggle_group_add_panel(&mut self, group_id: &str) {
        if self.group_mgr.add_open.as_deref() == Some(group_id) {
            self.group_mgr.add_open = None;
        } else {
            self.group_mgr.add_open = Some(group_id.to_string());
        }
    }

    /// 把某能力加入分组（跨工作区/跨 Skill/MCP 均可）。
    pub fn add_member_to_group(&mut self, group_id: &str, capability_id: &str) {
        let Some(group) = self.groups_all().into_iter().find(|group| group.id() == group_id).cloned() else {
            return;
        };
        if group.members.iter().any(|member| member == capability_id) {
            return;
        }
        let mut members = group.members.clone();
        members.push(capability_id.to_string());
        self.replace_group_members(group_id, members);
    }

    /// 从分组移出成员。
    pub fn remove_member_from_group(&mut self, group_id: &str, capability_id: &str) {
        let Some(group) = self.groups_all().into_iter().find(|group| group.id() == group_id).cloned() else {
            return;
        };
        let members: Vec<Id> = group.members.into_iter().filter(|member| member != capability_id).collect();
        self.replace_group_members(group_id, members);
    }

    fn replace_group_members(&mut self, group_id: &str, members: Vec<Id>) {
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.replace_group_members(group_id, members);
        self.dispatch(result);
    }

    /// 旧 API：给分组改名（作用于 group_mgr 正在编辑的分组）。
    pub fn rename_selected_group(&mut self) {
        self.rename_group_from_manager();
    }

    // ------------------------------------------------------------------
    // 技能右栏：批量与迁移
    // ------------------------------------------------------------------

    /// 是否处于批量模式。
    pub fn batch_mode(&self) -> bool {
        self.batch_mode
    }

    /// 切换批量模式。
    pub fn toggle_batch_mode(&mut self) {
        self.batch_mode = !self.batch_mode;
        if !self.batch_mode {
            self.batch_selected.clear();
            self.batch_group_menu_open = false;
            if self.skill_mode == SkillRightMode::Migrate {
                self.skill_mode = SkillRightMode::Inspect;
            }
        } else {
            self.skill_mode = SkillRightMode::Inspect;
        }
        self.edit_target = EditTarget::None;
    }

    /// 批量模式已选 id。
    pub fn batch_selected(&self) -> &[Id] {
        &self.batch_selected
    }

    /// 批量模式下切换某行勾选。
    pub fn toggle_batch_select(&mut self, capability_id: &str) {
        if let Some(index) = self.batch_selected.iter().position(|id| id == capability_id) {
            self.batch_selected.remove(index);
        } else if self
            .snapshot
            .items
            .iter()
            .any(|item| item.id == capability_id && item.kind == CapabilityKind::Skill)
        {
            self.batch_selected.push(capability_id.to_string());
        }
    }

    /// 全选当前可见技能。
    pub fn batch_select_all(&mut self) {
        self.batch_selected = self.filtered_items().into_iter().map(|item| item.id.clone()).collect();
    }

    /// 取消全选。
    pub fn batch_clear_selection(&mut self) {
        self.batch_selected.clear();
    }

    /// 批量启用/停用已选技能（只读来源跳过并如实提示）。
    pub fn batch_set_enabled(&mut self, enabled: bool) {
        let ids = self.batch_selected.clone();
        if ids.is_empty() {
            self.notice = Some("请先选择技能。".to_string());
            return;
        }
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let scope = self.current_scope();
        let mut ok = 0usize;
        let mut skipped = 0usize;
        let mut failed = Vec::new();
        for id in ids {
            let Some(item) = self.snapshot.item(&id).cloned() else {
                continue;
            };
            if !Self::is_writable_skill(&item) {
                skipped += 1;
                continue;
            }
            match host.set_capability_enabled_at(&id, &scope, Some(enabled)) {
                Ok(Some(snapshot)) => {
                    self.set_snapshot(snapshot);
                    ok += 1;
                }
                Ok(None) => {
                    ok += 1;
                }
                Err(error) => failed.push(format!("{}：{}", item.name, error.message())),
            }
        }
        let action = if enabled { "启用" } else { "停用" };
        let mut message = format!("已{action} {ok} 项");
        if skipped > 0 {
            message.push_str(&format!("；跳过 {skipped} 个只读技能"));
        }
        if !failed.is_empty() {
            message.push_str(&format!("；失败 {} 项：{}", failed.len(), failed.join("；")));
        }
        self.notice = Some(message);
    }

    /// 批量添加到分组（下拉菜单开关）。
    pub fn batch_group_menu_open(&self) -> bool {
        self.batch_group_menu_open
    }

    /// 切换“添加到分组…”菜单。
    pub fn toggle_batch_group_menu(&mut self) {
        self.batch_group_menu_open = !self.batch_group_menu_open;
    }

    /// 把已选技能加入分组。
    pub fn batch_add_to_group(&mut self, group_id: &str) {
        let Some(group) = self.groups_all().into_iter().find(|group| group.id() == group_id).cloned() else {
            return;
        };
        if self.batch_selected.is_empty() {
            self.notice = Some("请先选择技能。".to_string());
            return;
        }
        let mut members = group.members.clone();
        let added: Vec<Id> = self.batch_selected.iter().filter(|id| !members.contains(id)).cloned().collect();
        members.extend(added.iter().cloned());
        members.sort();
        members.dedup();
        self.replace_group_members(group_id, members);
        if self.notice.is_none() {
            self.notice = Some(format!("已将 {} 项添加到「{}」", added.len(), group.name()));
        }
    }

    /// 当前迁移面板的源作用域。
    pub fn migrate_source(&self) -> Option<&Scope> {
        self.migrate_source.as_ref()
    }

    /// 当前迁移目标作用域列表。
    pub fn migrate_targets(&self) -> &[Scope] {
        &self.migrate_targets
    }

    /// 当前迁移方式是否为移动。
    pub fn migrate_move(&self) -> bool {
        self.migrate_move
    }

    /// 当前迁移/复制涉及的能力 id。
    pub fn migrate_ids(&self) -> &[Id] {
        &self.migrate_ids
    }

    /// 最近一次迁移的逐项结果。
    pub fn migration_results(&self) -> &[SkillMigrationOutcome] {
        &self.migration_results
    }

    /// 打开选中技能的“移动 / 复制”面板。
    pub fn open_migrate_for_selected(&mut self) {
        let Some(item) = self.selected_item().cloned() else {
            return;
        };
        if item.kind != CapabilityKind::Skill {
            return;
        }
        if !Self::is_writable_skill(&item) {
            self.notice = Some("只读来源的技能不能迁移或复制。".to_string());
            return;
        }
        self.skill_mode = SkillRightMode::Migrate;
        self.migrate_ids = vec![item.id.clone()];
        self.migrate_source = Some(item.scope.clone());
        self.migrate_targets.clear();
        self.migrate_move = false;
        self.migration_results.clear();
        self.notice = None;
        self.edit_target = EditTarget::None;
        self.bump_transition();
    }

    /// 从批量模式打开“批量迁移”面板。
    pub fn open_batch_migrate(&mut self) {
        if self.batch_selected.is_empty() {
            self.notice = Some("请至少选择一个技能".to_string());
            return;
        }
        self.skill_mode = SkillRightMode::Migrate;
        self.migrate_ids = self.batch_selected.clone();
        self.migrate_source = Some(self.current_scope());
        self.migrate_targets.clear();
        self.migrate_move = false;
        self.migration_results.clear();
        self.notice = None;
        self.edit_target = EditTarget::None;
        self.bump_transition();
    }

    /// 切换迁移目标作用域（多选）。
    pub fn toggle_migrate_target(&mut self, scope: Scope) {
        if self.migrate_targets.iter().any(|existing| existing == &scope) {
            self.migrate_targets.retain(|existing| existing != &scope);
        } else {
            self.migrate_targets.push(scope);
        }
    }

    /// 设置迁移方式（false = 复制，true = 移动）。
    pub fn set_migrate_move(&mut self, move_source: bool) {
        self.migrate_move = move_source;
    }

    /// 开始迁移：校验后调用宿主并记录成功/失败明细。
    pub fn submit_migration(&mut self) {
        if self.migrate_ids.is_empty() {
            self.notice = Some("请至少选择一个技能".to_string());
            return;
        }
        if self.migrate_targets.is_empty() {
            self.notice = Some("请至少选择一个目标工作区".to_string());
            return;
        }
        if let Some(source) = &self.migrate_source {
            if self.migrate_targets.iter().any(|target| target == source) {
                self.notice = Some("目标工作区不能与源工作区相同".to_string());
                return;
            }
        }
        if self.migrate_move && self.migrate_targets.len() > 1 {
            self.notice = Some("移动模式只能选择一个目标工作区（多目标请改用复制）".to_string());
            return;
        }
        let mut requests = Vec::new();
        for id in &self.migrate_ids {
            for target in &self.migrate_targets {
                requests.push(SkillMigrationRequest {
                    capability_id: id.clone(),
                    target_scope: target.clone(),
                    move_source: self.migrate_move,
                });
            }
        }
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        match host.migrate_skills(&requests) {
            Ok(results) => {
                let ok = results.iter().filter(|item| item.ok).count();
                let failed = results.len().saturating_sub(ok);
                self.migration_results = results;
                let workspace = self.snapshot.workspace_id.clone();
                if let Ok(Some(snapshot)) = host.refresh(workspace) {
                    self.set_snapshot(snapshot);
                }
                self.notice = Some(format!("迁移完成：成功 {ok}，失败 {failed}"));
            }
            Err(error) => self.notice = Some(format!("迁移失败：{}", error.message())),
        }
    }

    // ------------------------------------------------------------------
    // MCP 右栏 / 编辑器
    // ------------------------------------------------------------------

    /// 当前 MCP 右栏模式。
    pub fn mcp_mode(&self) -> McpRightMode {
        self.mcp_mode
    }

    /// 当前 MCP 详情子页签。
    pub fn mcp_detail_tab(&self) -> McpDetailTab {
        self.mcp_tab
    }

    /// 切换 MCP 详情子页签；切到工具权限时按需加载权限记录。
    pub fn set_mcp_detail_tab(&mut self, tab: McpDetailTab) {
        self.mcp_tab = tab;
        if tab == McpDetailTab::Tools {
            self.load_tool_permissions();
        }
    }

    fn hydrate_mcp_editor_for(&mut self, capability_id: &str) {
        let Some(record) = self.snapshot.item(capability_id).and_then(|item| item.mcp.as_ref()).cloned()
        else {
            return;
        };
        let baseline = record.draft.clone();
        self.mcp_editor = Some(McpEditorState::from_record(&record));
        self.mcp_editor_baseline = Some(baseline);
    }

    /// 打开新增 MCP 向导。
    pub fn open_mcp_create(&mut self) {
        self.tab = CatalogTab::Mcp;
        self.pane = CatalogPane::Servers;
        self.mcp_mode = McpRightMode::Create;
        self.selected_id = None;
        self.selection_by_user = false;
        self.mcp_tab = McpDetailTab::Configure;
        self.mcp_editor = Some(McpEditorState::default());
        self.mcp_editor_baseline = Some(McpServerDraft::default());
        self.mcp_create_scope = Scope::Global;
        self.mcp_create_input = McpCreateInput::Form;
        self.mcp_json_input.clear();
        self.mcp_json_candidates.clear();
        self.mcp_json_error = None;
        self.draft_test_status = None;
        self.confirm_delete_mcp = false;
        self.notice = None;
        self.edit_target = EditTarget::None;
        self.bump_transition();
    }

    /// 关闭新增向导（回到详情/空状态）。
    pub fn close_mcp_create(&mut self) {
        if self.mcp_mode == McpRightMode::Create {
            self.mcp_mode = McpRightMode::Inspect;
            self.mcp_editor = None;
            self.mcp_editor_baseline = None;
            self.mcp_json_candidates.clear();
            self.mcp_json_error = None;
            self.draft_test_status = None;
            self.edit_target = EditTarget::None;
            self.notice = None;
            self.bump_transition();
            self.ensure_selection();
        }
    }

    /// 旧 API：打开新增 MCP 表单。
    pub fn open_mcp_editor_new(&mut self) {
        self.open_mcp_create();
    }

    /// 旧 API：打开编辑现有 MCP 的表单（即选中并进入详情配置页）。
    pub fn open_mcp_editor_for(&mut self, capability_id: &str) {
        self.tab = CatalogTab::Mcp;
        self.select(capability_id);
        self.mcp_mode = McpRightMode::Inspect;
        self.mcp_tab = McpDetailTab::Configure;
    }

    /// 旧 API：关闭 MCP 表单。
    pub fn close_mcp_editor(&mut self) {
        self.close_mcp_create();
    }

    /// MCP 编辑器（详情或新增向导）是否打开。
    pub fn mcp_editor_is_open(&self) -> bool {
        self.mcp_mode == McpRightMode::Create
            || (self.mcp_mode == McpRightMode::Inspect && self.mcp_editor.is_some())
    }

    /// 新增向导输入方式。
    pub fn mcp_create_input(&self) -> McpCreateInput {
        self.mcp_create_input
    }

    /// 切换新增向导输入方式。
    pub fn set_mcp_create_input(&mut self, input: McpCreateInput) {
        self.mcp_create_input = input;
    }

    /// 新增 MCP 的目标作用域。
    pub fn mcp_create_scope(&self) -> &Scope {
        &self.mcp_create_scope
    }

    /// 设置新增 MCP 的目标作用域。
    pub fn set_mcp_create_scope(&mut self, scope: Scope) {
        self.mcp_create_scope = scope;
    }

    /// JSON 粘贴框内容。
    pub fn mcp_json_input(&self) -> &str {
        &self.mcp_json_input
    }

    /// 设置 JSON 粘贴框内容。
    pub fn set_mcp_json_input(&mut self, value: impl Into<String>) {
        self.mcp_json_input = value.into();
    }

    /// 解析粘贴的 JSON 并填充向导（多台服务器时等待选择）。
    pub fn parse_mcp_json_input(&mut self) {
        match parse_mcp_json(&self.mcp_json_input) {
            Ok(list) if list.len() == 1 => {
                let (_, draft) = list.into_iter().next().unwrap();
                self.apply_mcp_candidate(draft);
            }
            Ok(list) => {
                self.mcp_json_error = None;
                self.mcp_json_candidates = list;
                self.notice = Some("检测到多台服务器，选择要导入的一项：".to_string());
            }
            Err(error) => {
                self.mcp_json_error = Some(error.clone());
                self.notice = Some(error);
            }
        }
    }

    /// 多台候选中选择一项填充表单。
    pub fn pick_mcp_json_candidate(&mut self, index: usize) {
        let Some((_, draft)) = self.mcp_json_candidates.get(index).cloned() else {
            return;
        };
        self.apply_mcp_candidate(draft);
    }

    /// 当前 JSON 解析候选（显示用）。
    pub fn mcp_json_candidates(&self) -> &[(String, McpServerDraft)] {
        &self.mcp_json_candidates
    }

    /// JSON 解析错误。
    pub fn mcp_json_error(&self) -> Option<&str> {
        self.mcp_json_error.as_deref()
    }

    fn apply_mcp_candidate(&mut self, draft: McpServerDraft) {
        self.mcp_json_error = None;
        self.mcp_json_candidates.clear();
        self.mcp_create_input = McpCreateInput::Form;
        self.draft_test_status = None;
        self.mcp_editor_baseline = Some(draft.clone());
        self.mcp_editor = Some(McpEditorState::from_draft(&draft, None));
        self.edit_target = EditTarget::None;
        self.notice = Some(format!("已解析「{}」并填入向导表单，核对后点击下方按钮即可创建。", draft.name));
    }

    /// 切换 MCP 表单的传输类型（false = stdio，true = streamable HTTP）。
    pub fn set_mcp_editor_transport(&mut self, is_http: bool) {
        if let Some(editor) = &mut self.mcp_editor {
            editor.is_http = is_http;
        }
    }

    /// 旧 API：设置 MCP 字段（Args/Env/Headers 解析 JSON 后填入对应行）。
    pub fn set_mcp_field(&mut self, field: McpField, value: impl Into<String>) {
        if let Some(editor) = &mut self.mcp_editor {
            editor.set_field(field, value.into());
        }
    }

    pub(crate) fn editor_mut(&mut self) -> Option<&mut McpEditorState> {
        self.mcp_editor.as_mut()
    }

    /// 设置服务器名。
    pub fn set_mcp_name(&mut self, value: impl Into<String>) {
        if let Some(editor) = self.editor_mut() {
            editor.name = value.into();
        }
    }

    /// 设置描述。
    pub fn set_mcp_description(&mut self, value: impl Into<String>) {
        if let Some(editor) = self.editor_mut() {
            editor.description = value.into();
        }
    }

    /// 设置 stdio 命令。
    pub fn set_mcp_command(&mut self, value: impl Into<String>) {
        if let Some(editor) = self.editor_mut() {
            editor.command = value.into();
        }
    }

    /// 设置工作目录。
    pub fn set_mcp_cwd(&mut self, value: impl Into<String>) {
        if let Some(editor) = self.editor_mut() {
            editor.cwd = value.into();
        }
    }

    /// 设置 HTTP URL。
    pub fn set_mcp_url(&mut self, value: impl Into<String>) {
        if let Some(editor) = self.editor_mut() {
            editor.url = value.into();
        }
    }

    /// 设置 OAuth JSON。
    pub fn set_mcp_oauth(&mut self, value: impl Into<String>) {
        if let Some(editor) = self.editor_mut() {
            editor.oauth = value.into();
        }
    }

    /// 设置认证提供商。
    pub fn set_mcp_auth_provider(&mut self, value: impl Into<String>) {
        if let Some(editor) = self.editor_mut() {
            editor.auth_provider = value.into();
        }
    }

    /// 添加一个空参数行。
    pub fn add_mcp_arg(&mut self) {
        if let Some(editor) = self.editor_mut() {
            editor.args.push(String::new());
        }
    }

    /// 设置第 index 个参数。
    pub fn set_mcp_arg(&mut self, index: usize, value: impl Into<String>) {
        if let Some(editor) = self.editor_mut() {
            if let Some(arg) = editor.args.get_mut(index) {
                *arg = value.into();
            }
        }
    }

    /// 删除第 index 个参数。
    pub fn remove_mcp_arg(&mut self, index: usize) {
        if let Some(editor) = self.editor_mut() {
            if index < editor.args.len() {
                editor.args.remove(index);
            }
        }
    }

    /// 添加环境变量行。
    pub fn add_mcp_env_row(&mut self) {
        if let Some(editor) = self.editor_mut() {
            editor.env_rows.push(KvRow::default());
        }
    }

    /// 删除环境变量行。
    pub fn remove_mcp_env_row(&mut self, index: usize) {
        if let Some(editor) = self.editor_mut() {
            if index < editor.env_rows.len() {
                editor.env_rows.remove(index);
            }
        }
    }

    /// 设置环境变量名。
    pub fn set_mcp_env_key(&mut self, index: usize, value: impl Into<String>) {
        if let Some(editor) = self.editor_mut() {
            if let Some(row) = editor.env_rows.get_mut(index) {
                row.key = value.into();
            }
        }
    }

    /// 设置环境变量值。
    pub fn set_mcp_env_value(&mut self, index: usize, value: impl Into<String>) {
        if let Some(editor) = self.editor_mut() {
            if let Some(row) = editor.env_rows.get_mut(index) {
                row.value = value.into();
            }
        }
    }

    /// 添加请求头行。
    pub fn add_mcp_header_row(&mut self) {
        if let Some(editor) = self.editor_mut() {
            editor.header_rows.push(KvRow::default());
        }
    }

    /// 删除请求头行。
    pub fn remove_mcp_header_row(&mut self, index: usize) {
        if let Some(editor) = self.editor_mut() {
            if index < editor.header_rows.len() {
                editor.header_rows.remove(index);
            }
        }
    }

    /// 设置请求头名。
    pub fn set_mcp_header_key(&mut self, index: usize, value: impl Into<String>) {
        if let Some(editor) = self.editor_mut() {
            if let Some(row) = editor.header_rows.get_mut(index) {
                row.key = value.into();
            }
        }
    }

    /// 设置请求头值。
    pub fn set_mcp_header_value(&mut self, index: usize, value: impl Into<String>) {
        if let Some(editor) = self.editor_mut() {
            if let Some(row) = editor.header_rows.get_mut(index) {
                row.value = value.into();
            }
        }
    }

    /// 当前编辑器草稿是否与基线不同（dirty）。
    pub fn mcp_editor_dirty(&self) -> bool {
        let Some(editor) = &self.mcp_editor else {
            return false;
        };
        match &self.mcp_editor_baseline {
            Some(baseline) => {
                editor.signature()
                    != McpEditorState::from_draft(baseline, editor.editing_id.clone()).signature()
            }
            None => editor.signature() != McpEditorState::default().signature(),
        }
    }

    /// 当前编辑草稿转换结果（供测试/渲染校验）。
    pub fn mcp_editor_draft(&self) -> Result<McpServerDraft, String> {
        self.mcp_editor.as_ref().ok_or_else(|| "没有打开的 MCP 表单".to_string())?.to_draft()
    }

    /// 当前编辑中的服务器名。
    pub fn mcp_editor_name(&self) -> Option<&str> {
        self.mcp_editor.as_ref().map(|editor| editor.name.as_str())
    }

    /// 当前编辑中的传输是否为 HTTP。
    pub fn mcp_editor_is_http(&self) -> Option<bool> {
        self.mcp_editor.as_ref().map(|editor| editor.is_http)
    }

    /// 当前编辑中的命令参数。
    pub fn mcp_editor_args(&self) -> &[String] {
        self.mcp_editor.as_ref().map(|editor| editor.args.as_slice()).unwrap_or(&[])
    }

    /// 当前编辑中的环境变量行：(键, 显示值, 已保存原值, 是否脱敏隐藏)。
    pub fn mcp_editor_env_rows(&self) -> Vec<(String, String, Option<String>, bool)> {
        self.mcp_editor
            .as_ref()
            .map(|editor| {
                editor
                    .env_rows
                    .iter()
                    .map(|row| {
                        (row.key.clone(), row.value.clone(), row.original_value.clone(), row.saved_hidden())
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 当前编辑中的请求头行：(键, 显示值, 已保存原值, 是否脱敏隐藏)。
    pub fn mcp_editor_header_rows(&self) -> Vec<(String, String, Option<String>, bool)> {
        self.mcp_editor
            .as_ref()
            .map(|editor| {
                editor
                    .header_rows
                    .iter()
                    .map(|row| {
                        (row.key.clone(), row.value.clone(), row.original_value.clone(), row.saved_hidden())
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 还原未保存的更改。
    pub fn revert_mcp_editor(&mut self) {
        let editing_id = self.mcp_editor.as_ref().and_then(|editor| editor.editing_id.clone());
        if let Some(id) = editing_id {
            self.hydrate_mcp_editor_for(&id);
        } else if let Some(baseline) = self.mcp_editor_baseline.clone() {
            self.mcp_editor = Some(McpEditorState::from_draft(&baseline, None));
        }
        self.edit_target = EditTarget::None;
        self.notice = Some("已还原未保存的更改。".to_string());
    }

    /// 用当前草稿测试连接（不落库）。
    pub fn test_mcp_draft(&mut self) {
        let draft = match self.mcp_editor_draft() {
            Ok(draft) => draft,
            Err(message) => {
                self.notice = Some(message);
                return;
            }
        };
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        match host.test_mcp_draft(&draft) {
            Ok(status) => {
                self.draft_test_status = Some(status.clone());
                match status.state {
                    McpConnectionState::Connected => {
                        self.notice = Some(format!("连接成功 · 发现 {} 个工具", status.tool_count));
                    }
                    _ => {
                        let reason = status.last_error.clone().unwrap_or_else(|| "未知原因".to_string());
                        self.notice = Some(format!("连接失败：{reason}"));
                    }
                }
            }
            Err(error) => {
                self.draft_test_status = None;
                self.notice = Some(format!("连接测试失败：{}", error.message()));
            }
        }
    }

    /// 最近一次草稿测试结果。
    pub fn draft_test_status(&self) -> Option<&McpConnectionStatus> {
        self.draft_test_status.as_ref()
    }

    /// 校验并保存 MCP 表单（新增按目标作用域；编辑保持原作用域）。
    pub fn save_mcp_editor(&mut self) {
        let Some(editor) = self.mcp_editor.as_ref() else {
            return;
        };
        let draft = match editor.to_draft() {
            Ok(draft) => draft,
            Err(message) => {
                self.notice = Some(message);
                return;
            }
        };
        let editing_id = editor.editing_id.clone();
        let create_scope = self.mcp_create_scope.clone();
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = match &editing_id {
            Some(id) => host.save_mcp_server(Some(id), &draft),
            None => host.save_mcp_server_at(None, &draft, &create_scope),
        };
        if self.dispatch(result) {
            self.edit_target = EditTarget::None;
            if let Some(id) = editing_id {
                if let Some(item) = self.snapshot.item(&id) {
                    if let Some(record) = &item.mcp {
                        self.mcp_editor_baseline = Some(record.draft.clone());
                        self.mcp_editor = Some(McpEditorState::from_record(record));
                    }
                }
                self.notice = Some("已保存并热加载。".to_string());
            } else {
                let created = self
                    .snapshot
                    .items
                    .iter()
                    .filter(|item| item.kind == CapabilityKind::Mcp && item.name == draft.name)
                    .find(|item| item.scope == create_scope)
                    .or_else(|| {
                        self.snapshot
                            .items
                            .iter()
                            .find(|item| item.kind == CapabilityKind::Mcp && item.name == draft.name)
                    })
                    .cloned();
                self.mcp_mode = McpRightMode::Inspect;
                self.mcp_tab = McpDetailTab::Configure;
                self.draft_test_status = None;
                if let Some(item) = created {
                    self.selected_id = Some(item.id.clone());
                    self.selection_by_user = true;
                    self.tool_ws = self.snapshot.workspace_id.clone();
                    self.tool_permissions = item.tool_permissions.clone();
                    self.hydrate_mcp_editor_for(&item.id);
                    self.notice = Some(format!("已创建服务器「{}」", item.name));
                } else {
                    self.mcp_editor = None;
                    self.mcp_editor_baseline = None;
                    self.notice = Some(format!("已创建服务器「{}」", draft.name));
                }
            }
        }
    }

    /// 请求删除当前编辑的 MCP 服务器（进入二次确认）。
    pub fn request_delete_mcp(&mut self) {
        if self.mcp_editor.as_ref().and_then(|editor| editor.editing_id.as_ref()).is_some() {
            self.confirm_delete_mcp = true;
        }
    }

    /// 取消删除 MCP 确认。
    pub fn cancel_delete_mcp(&mut self) {
        self.confirm_delete_mcp = false;
    }

    /// 删除确认状态。
    pub fn confirm_delete_mcp_pending(&self) -> bool {
        self.confirm_delete_mcp
    }

    /// 确认删除当前 MCP 服务器。
    pub fn confirm_delete_mcp(&mut self) {
        if !self.confirm_delete_mcp {
            return;
        }
        let Some(id) = self.mcp_editor.as_ref().and_then(|editor| editor.editing_id.clone()) else {
            return;
        };
        let name = self.snapshot.item(&id).map(|item| item.name.clone()).unwrap_or_else(|| id.clone());
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.delete_capability(&id);
        if self.dispatch(result) {
            self.selected_id = None;
            self.selection_by_user = false;
            self.mcp_mode = McpRightMode::Inspect;
            self.mcp_editor = None;
            self.mcp_editor_baseline = None;
            self.confirm_delete_mcp = false;
            self.notice = Some(format!("已删除服务器「{name}」"));
        }
    }

    /// 旧 API：删除当前正在编辑的 MCP 服务器。
    pub fn delete_mcp_from_editor(&mut self) {
        if self.confirm_delete_mcp {
            self.confirm_delete_mcp();
        } else {
            self.request_delete_mcp();
        }
    }

    /// 当前工具权限记录。
    pub fn tool_permissions(&self) -> &[ToolPermissionRecord] {
        &self.tool_permissions
    }

    /// 工具权限的工作区层上下文。
    pub fn tool_workspace(&self) -> Option<&str> {
        self.tool_ws.as_deref()
    }

    /// 切换工具权限工作区层上下文并重新加载。
    pub fn set_tool_workspace(&mut self, workspace_id: Option<String>) {
        self.tool_ws = workspace_id;
        self.load_tool_permissions();
    }

    /// 从宿主或快照加载当前 MCP 的工具权限记录。
    pub fn load_tool_permissions(&mut self) {
        let Some(id) = self.selected_id.clone() else {
            return;
        };
        let Some(host) = self.host.clone() else {
            return;
        };
        match host.mcp_tool_permissions(&id, self.tool_ws.as_deref()) {
            Ok(list) if !list.is_empty() => {
                self.tool_permissions = list;
            }
            Ok(_) => {
                if self.tool_ws == self.snapshot.workspace_id {
                    if let Some(item) = self.snapshot.item(&id) {
                        self.tool_permissions = item.tool_permissions.clone();
                    }
                } else {
                    self.tool_permissions.clear();
                }
            }
            Err(_) => {
                if self.tool_ws == self.snapshot.workspace_id {
                    if let Some(item) = self.snapshot.item(&id) {
                        self.tool_permissions = item.tool_permissions.clone();
                    }
                }
            }
        }
    }

    fn refresh_tool_permissions(&mut self) {
        let Some(id) = self.selected_id.clone() else {
            return;
        };
        if self.tool_ws == self.snapshot.workspace_id {
            if let Some(item) = self.snapshot.item(&id) {
                self.tool_permissions = item.tool_permissions.clone();
                return;
            }
        }
        self.load_tool_permissions();
    }

    /// 全局层工具开关。
    pub fn toggle_tool_global(&mut self, tool_name: &str) {
        let Some(record) = self.tool_permissions.iter().find(|record| record.tool_name == tool_name).cloned()
        else {
            return;
        };
        let Some(id) = self.selected_id.clone() else {
            return;
        };
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result =
            host.set_mcp_tool_enabled(&id, &Scope::Global, tool_name, Some(!record.global_enabled()));
        if self.dispatch(result) {
            self.refresh_tool_permissions();
        }
    }

    /// 工作区层工具开关。
    pub fn toggle_tool_workspace(&mut self, tool_name: &str) {
        let Some(workspace_id) = self.tool_ws.clone() else {
            self.notice = Some("请先选择工作区层要作用的工作区。".to_string());
            return;
        };
        let Some(record) = self.tool_permissions.iter().find(|record| record.tool_name == tool_name).cloned()
        else {
            return;
        };
        let Some(id) = self.selected_id.clone() else {
            return;
        };
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.set_mcp_tool_enabled(
            &id,
            &Scope::Workspace(workspace_id),
            tool_name,
            Some(!record.effective_enabled),
        );
        if self.dispatch(result) {
            self.refresh_tool_permissions();
        }
    }

    /// 清除某工具的两层显式覆盖（恢复默认启用）。
    pub fn clear_tool_overrides(&mut self, tool_name: &str) {
        let Some(id) = self.selected_id.clone() else {
            return;
        };
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let _ = host.set_mcp_tool_enabled(&id, &Scope::Global, tool_name, None);
        if let Some(ws) = self.tool_ws.clone() {
            let _ = host.set_mcp_tool_enabled(&id, &Scope::Workspace(ws), tool_name, None);
        }
        self.refresh_tool_permissions();
    }

    // ------------------------------------------------------------------
    // MCP 分组管理（右栏简单模式）
    // ------------------------------------------------------------------

    /// 打开 MCP 分组管理。
    pub fn open_mcp_groups(&mut self) {
        self.tab = CatalogTab::Mcp;
        self.mcp_mode = McpRightMode::Groups;
        self.selected_id = None;
        self.selection_by_user = false;
        self.mcp_group_mgr = GroupManagerState::default();
        self.edit_target = EditTarget::None;
        self.notice = None;
        self.bump_transition();
    }

    /// 关闭 MCP 分组管理。
    pub fn close_mcp_groups(&mut self) {
        if self.mcp_mode == McpRightMode::Groups {
            self.mcp_mode = McpRightMode::Inspect;
            self.edit_target = EditTarget::None;
            self.notice = None;
            self.bump_transition();
            self.ensure_selection();
        }
    }

    /// MCP 分组新建名称草稿。
    pub fn set_mcp_group_new_name(&mut self, name: impl Into<String>) {
        self.mcp_group_mgr.new_name = name.into();
    }

    /// 创建 MCP 分组（默认全局作用域）。
    pub fn create_mcp_group(&mut self) {
        let name = self.mcp_group_mgr.new_name.trim().to_string();
        if name.is_empty() {
            self.notice = Some("请填写分组名称".to_string());
            return;
        }
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.create_group(&name, Scope::Global);
        if self.dispatch(result) {
            self.mcp_group_mgr.new_name.clear();
            self.edit_target = EditTarget::None;
            self.notice = Some(format!("已创建分组「{name}」"));
        }
    }

    /// 开始重命名 MCP 分组。
    pub fn begin_rename_mcp_group(&mut self, group_id: &str) {
        let Some(name) = self
            .groups_all()
            .into_iter()
            .find(|group| group.id() == group_id)
            .map(|group| group.name().to_string())
        else {
            return;
        };
        self.mcp_group_mgr.rename_group = Some(group_id.to_string());
        self.mcp_group_mgr.rename_buffer = name;
        self.mcp_group_mgr.confirm_delete = None;
        self.edit_target = EditTarget::McpGroupRename(group_id.to_string());
    }

    /// 设置 MCP 分组重命名草稿。
    pub fn set_mcp_group_rename_buffer(&mut self, name: impl Into<String>) {
        self.mcp_group_mgr.rename_buffer = name.into();
    }

    /// 保存 MCP 分组重命名。
    pub fn rename_mcp_group(&mut self) {
        let Some(group_id) = self.mcp_group_mgr.rename_group.clone() else {
            return;
        };
        let new_name = self.mcp_group_mgr.rename_buffer.trim().to_string();
        if new_name.is_empty() {
            self.notice = Some("请填写分组名称".to_string());
            return;
        }
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.rename_group(&group_id, &new_name);
        if self.dispatch(result) {
            self.mcp_group_mgr.rename_group = None;
            self.mcp_group_mgr.rename_buffer.clear();
            self.edit_target = EditTarget::None;
            self.notice = Some(format!("已重命名为「{new_name}」"));
        }
    }

    /// 请求删除 MCP 分组（二次确认）。
    pub fn request_delete_mcp_group(&mut self, group_id: &str) {
        self.mcp_group_mgr.confirm_delete = Some(group_id.to_string());
    }

    /// 确认删除 MCP 分组。
    pub fn confirm_delete_mcp_group(&mut self, group_id: &str) {
        if self.mcp_group_mgr.confirm_delete.as_deref() != Some(group_id) {
            return;
        }
        let Some(host) = self.host.clone() else {
            self.no_host();
            return;
        };
        let result = host.delete_group(group_id);
        if self.dispatch(result) {
            self.mcp_group_mgr.confirm_delete = None;
            self.mcp_group_mgr.rename_group = None;
            self.notice = Some("已删除分组".to_string());
        }
    }

    /// 切换某 MCP 服务器在分组中的成员关系。
    pub fn toggle_mcp_group_member(&mut self, group_id: &str, capability_id: &str) {
        let Some(group) = self.groups_all().into_iter().find(|group| group.id() == group_id).cloned() else {
            return;
        };
        let mut members = group.members.clone();
        if let Some(index) = members.iter().position(|member| member == capability_id) {
            members.remove(index);
        } else {
            members.push(capability_id.to_string());
            members.sort();
        }
        self.replace_group_members(group_id, members);
    }

    // ------------------------------------------------------------------
    // 文本输入（单行自绘缓冲；JSON 粘贴时把换行折叠为空格，仍是合法 JSON 空白）
    // ------------------------------------------------------------------

    pub(crate) fn edit_buffer_mut(&mut self) -> Option<&mut String> {
        match self.edit_target.clone() {
            EditTarget::None => None,
            EditTarget::Search => Some(&mut self.search),
            EditTarget::McpSearch => Some(&mut self.mcp_search),
            EditTarget::AddSkillPath => Some(&mut self.add_source_path),
            EditTarget::GroupMgrNew => Some(&mut self.group_mgr.new_name),
            EditTarget::GroupMgrRename(id) => {
                if self.group_mgr.rename_group.as_deref() == Some(id.as_str()) {
                    Some(&mut self.group_mgr.rename_buffer)
                } else {
                    None
                }
            }
            EditTarget::McpGroupNew => Some(&mut self.mcp_group_mgr.new_name),
            EditTarget::McpGroupRename(id) => {
                if self.mcp_group_mgr.rename_group.as_deref() == Some(id.as_str()) {
                    Some(&mut self.mcp_group_mgr.rename_buffer)
                } else {
                    None
                }
            }
            EditTarget::McpJsonInput => Some(&mut self.mcp_json_input),
            EditTarget::McpName => self.mcp_editor.as_mut().map(|editor| &mut editor.name),
            EditTarget::McpDescription => self.mcp_editor.as_mut().map(|editor| &mut editor.description),
            EditTarget::McpCommand => self.mcp_editor.as_mut().map(|editor| &mut editor.command),
            EditTarget::McpCwd => self.mcp_editor.as_mut().map(|editor| &mut editor.cwd),
            EditTarget::McpUrl => self.mcp_editor.as_mut().map(|editor| &mut editor.url),
            EditTarget::McpOAuth => self.mcp_editor.as_mut().map(|editor| &mut editor.oauth),
            EditTarget::McpAuthProvider => self.mcp_editor.as_mut().map(|editor| &mut editor.auth_provider),
            EditTarget::McpArg(index) => {
                self.mcp_editor.as_mut().and_then(|editor| editor.args.get_mut(index))
            }
            EditTarget::McpEnvKey(index) => self
                .mcp_editor
                .as_mut()
                .and_then(|editor| editor.env_rows.get_mut(index))
                .map(|row| &mut row.key),
            EditTarget::McpEnvValue(index) => self
                .mcp_editor
                .as_mut()
                .and_then(|editor| editor.env_rows.get_mut(index))
                .map(|row| &mut row.value),
            EditTarget::McpHeaderKey(index) => self
                .mcp_editor
                .as_mut()
                .and_then(|editor| editor.header_rows.get_mut(index))
                .map(|row| &mut row.key),
            EditTarget::McpHeaderValue(index) => self
                .mcp_editor
                .as_mut()
                .and_then(|editor| editor.header_rows.get_mut(index))
                .map(|row| &mut row.value),
        }
    }

    pub(crate) fn push_edit_text(&mut self, text: &str) {
        let target = self.edit_target.clone();
        let Some(buffer) = self.edit_buffer_mut() else {
            return;
        };
        if buffer.chars().count() + text.chars().count() > 32768 {
            return;
        }
        buffer.push_str(text);
        if matches!(target, EditTarget::Search | EditTarget::McpSearch) {
            self.ensure_selection();
        }
    }

    pub(crate) fn backspace_edit(&mut self) {
        let target = self.edit_target.clone();
        let Some(buffer) = self.edit_buffer_mut() else {
            return;
        };
        buffer.pop();
        if matches!(target, EditTarget::Search | EditTarget::McpSearch) {
            self.ensure_selection();
        }
    }

    pub(crate) fn commit_edit_target(&mut self) {
        match self.edit_target.clone() {
            EditTarget::GroupMgrNew => self.create_group_from_manager(),
            EditTarget::GroupMgrRename(_) => self.rename_group_from_manager(),
            EditTarget::McpGroupNew => self.create_mcp_group(),
            EditTarget::McpGroupRename(_) => self.rename_mcp_group(),
            EditTarget::McpJsonInput => self.parse_mcp_json_input(),
            _ => self.edit_target = EditTarget::None,
        }
    }

    pub(crate) fn begin_edit(&mut self, target: EditTarget) {
        self.edit_target = target;
    }

    pub(crate) fn begin_edit_from_key(
        &mut self,
        target: EditTarget,
        key: &str,
        key_char: Option<&str>,
    ) -> bool {
        if self.edit_target == target {
            return false;
        }
        match key.to_ascii_lowercase().as_str() {
            "enter" => {
                self.begin_edit(target);
                true
            }
            "backspace" => {
                self.begin_edit(target);
                self.backspace_edit();
                true
            }
            "escape" | "tab" => false,
            _ => {
                if let Some(ch) = key_char {
                    if !ch.chars().any(char::is_control) {
                        self.begin_edit(target);
                        self.push_edit_text(ch);
                        return true;
                    }
                }
                false
            }
        }
    }

    pub(crate) fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let key = keystroke.key.to_ascii_lowercase();
        if key == "tab"
            && !keystroke.modifiers.control
            && !keystroke.modifiers.alt
            && !keystroke.modifiers.platform
        {
            self.edit_target = EditTarget::None;
            if keystroke.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.edit_target == EditTarget::None {
            if key == "escape" {
                if self.mcp_mode == McpRightMode::Create {
                    self.close_mcp_create();
                    cx.notify();
                    cx.stop_propagation();
                } else if self.mcp_mode == McpRightMode::Groups {
                    self.close_mcp_groups();
                    cx.notify();
                    cx.stop_propagation();
                } else if self.skill_mode != SkillRightMode::Inspect {
                    self.close_right_mode();
                    cx.notify();
                    cx.stop_propagation();
                } else if self.workspace_menu_open || self.tools_menu_open {
                    self.close_workspace_menu();
                    self.close_tools_menu();
                    cx.notify();
                    cx.stop_propagation();
                }
            }
            return;
        }
        if keystroke.modifiers.control && key == "v" {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let single_line = text.replace(['\r', '\n'], " ");
                self.push_edit_text(&single_line);
                cx.notify();
            }
            return;
        }
        if keystroke.modifiers.control || keystroke.modifiers.alt || keystroke.modifiers.platform {
            return;
        }
        match key.as_str() {
            "backspace" => {
                self.backspace_edit();
                cx.notify();
            }
            "escape" => {
                self.edit_target = EditTarget::None;
                cx.notify();
            }
            "enter" => {
                self.commit_edit_target();
                cx.notify();
            }
            _ => {
                if let Some(ch) = &keystroke.key_char {
                    if !ch.chars().any(char::is_control) {
                        self.push_edit_text(ch);
                        cx.notify();
                    }
                }
            }
        }
    }

    pub(crate) fn on_dismiss_catalog_overlay(
        &mut self,
        _: &crate::DismissCatalogOverlay,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit_target != EditTarget::None {
            self.edit_target = EditTarget::None;
        } else if self.mcp_mode == McpRightMode::Create {
            self.close_mcp_create();
        } else if self.mcp_mode == McpRightMode::Groups {
            self.close_mcp_groups();
        } else if self.skill_mode != SkillRightMode::Inspect {
            self.close_right_mode();
        } else if self.workspace_menu_open || self.tools_menu_open {
            self.close_workspace_menu();
            self.close_tools_menu();
        }
        cx.notify();
    }

    /// 复制文本到剪贴板（渲染层复制按钮共用）。
    pub(crate) fn copy_to_clipboard(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.notice = Some("已复制".to_string());
    }
}

/// 视图构造函数（集成方可直接使用）。
pub fn view(snapshot: CatalogSnapshot) -> CatalogView {
    CatalogView::new(snapshot)
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn keyboard_start_editing_on_focused_input_accepts_enter_printable_and_backspace() {
        let mut view = CatalogView::new(CatalogSnapshot::default());
        assert!(!view.begin_edit_from_key(EditTarget::Search, "tab", None));
        assert!(!view.begin_edit_from_key(EditTarget::Search, "escape", None));
        assert_eq!(view.edit_target, EditTarget::None);
        assert!(view.begin_edit_from_key(EditTarget::Search, "enter", None));
        assert_eq!(view.edit_target, EditTarget::Search);
        view.edit_target = EditTarget::None;
        assert!(view.begin_edit_from_key(EditTarget::Search, "p", Some("p")));
        assert_eq!(view.search_query(), "p");
        assert_eq!(view.edit_target, EditTarget::Search);
        assert!(!view.begin_edit_from_key(EditTarget::Search, "d", Some("d")));
        assert!(view.begin_edit_from_key(EditTarget::AddSkillPath, "c", Some("c")));
        assert_eq!(view.add_source_path(), "c");
        assert_eq!(view.search_query(), "p");
        view.edit_target = EditTarget::None;
        assert!(view.begin_edit_from_key(EditTarget::GroupMgrNew, "backspace", None));
        assert_eq!(view.edit_target, EditTarget::GroupMgrNew);
        view.edit_target = EditTarget::None;
        assert!(!view.begin_edit_from_key(EditTarget::Search, "", Some("\u{7f}")));
    }

    #[test]
    fn json_parser_accepts_mcp_servers_servers_single_and_bare_map() {
        let raw = r#"{
            "mcpServers": {
                "github": {"command":"npx","args":["-y","@modelcontextprotocol/server-github"],"env":{"GITHUB_TOKEN":"${GITHUB_TOKEN}"}},
                "remote": {"url":"https://mcp.example.com/mcp","headers":{"Authorization":"Bearer ${TOKEN}"}}
            }
        }"#;
        let parsed = parse_mcp_json(raw).unwrap();
        assert_eq!(parsed.len(), 2);
        let github = &parsed[0].1;
        assert_eq!(github.name, "github");
        assert!(matches!(github.transport, McpTransport::Stdio(_)));
        let remote = &parsed[1].1;
        assert_eq!(remote.name, "remote");
        match &remote.transport {
            McpTransport::Http(http) => {
                assert_eq!(http.url, "https://mcp.example.com/mcp");
                assert_eq!(http.headers.get("Authorization").map(String::as_str), Some("Bearer ${TOKEN}"));
            }
            other => panic!("unexpected {other:?}"),
        }
        let single =
            parse_mcp_json(r#"{"serverName":"local-fs","command":"node","args":["srv.js"]}"#).unwrap();
        assert_eq!(single[0].1.name, "local-fs");
        let servers =
            parse_mcp_json(r#"{"servers":{"docs":{"url":"https://docs.example.com/mcp"}}}"#).unwrap();
        assert_eq!(servers[0].1.name, "docs");
        let bare = parse_mcp_json(r#"{"notes":{"command":"uvx","args":["notes-mcp"]}}"#).unwrap();
        assert_eq!(bare[0].1.name, "notes");
        assert!(parse_mcp_json("").unwrap_err().contains("请先粘贴"));
        assert!(parse_mcp_json("not json").unwrap_err().contains("JSON 解析失败"));
        assert!(parse_mcp_json(r#"{"mcpServers":{}}"#).unwrap_err().contains("未识别到"));
    }

    #[test]
    fn sensitive_rows_hide_saved_value_and_keep_it_when_blank() {
        let draft = McpServerDraft {
            name: "docs".into(),
            description: String::new(),
            transport: McpTransport::Stdio(StdioServerConfig {
                command: "npx".into(),
                args: vec!["-y".into(), "docs-mcp".into()],
                env: [("DOCS_TOKEN".to_string(), "$DOCS_TOKEN".to_string())].into_iter().collect(),
                cwd: None,
            }),
        };
        let mut editor = McpEditorState::from_draft(&draft, None);
        let row = &editor.env_rows[0];
        assert!(row.sensitive());
        assert_eq!(row.value, "", "saved secret value is not shown in the editor");
        assert_eq!(row.original_value.as_deref(), Some("$DOCS_TOKEN"));
        editor.description = "new description".into();
        let rebuilt = editor.to_draft().unwrap();
        match &rebuilt.transport {
            McpTransport::Stdio(config) => {
                assert_eq!(config.env.get("DOCS_TOKEN").map(String::as_str), Some("$DOCS_TOKEN"))
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
