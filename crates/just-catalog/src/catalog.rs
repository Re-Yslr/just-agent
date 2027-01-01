//! 目录服务：把 Skill / MCP、分组与作用域规则接到 just-store。

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use just_contracts::{
    Capability, CapabilityKind, Group, Id, Override, Scope, ServiceError, ServiceResult, Timestamp, Workspace,
};
use just_store::{OverrideTargetKind, SqliteStore};
use serde::{Deserialize, Serialize};

use crate::effective::EffectiveResolution;
use crate::mcp::{
    Connector, ConnectorAction, McpConnectionState, McpConnectionStatus, McpServerDraft, ProcessEnvSecrets,
    SecretProvider, normalized_server_name, resolve_mcp_server,
};
use crate::mcp_client::RealMcpConnector;
use crate::skill::{
    DeletedSkill, SkillCatalog, SkillDiagnostic, SkillDiagnosticCode, SkillDiscovery, SkillEntry,
    SkillLocation, SkillSourceKind, pi_agent_dir, user_home_dir,
};

/// MCP 配置在 just-store `app_settings` 中的键前缀（`catalog.mcp.<capability id>`）。
pub const MCP_SETTING_PREFIX: &str = "catalog.mcp.";

/// 自定义全局技能根在 app_settings 中的键。
pub const SKILL_ROOTS_GLOBAL_KEY: &str = "catalog.skill_roots.global";
/// 自定义工作区技能根键前缀（`catalog.skill_roots.workspace.<workspace_id>`）。
pub const SKILL_ROOTS_WORKSPACE_PREFIX: &str = "catalog.skill_roots.workspace.";
/// 首次迁移向导是否已完成的标志键。
pub const CATALOG_MIGRATED_KEY: &str = "just-agent.catalog.migrated";
/// 技能页“显示插件/内置技能”偏好键（值为 `"true"` / `"false"`）。
pub const SHOW_PLUGIN_SKILLS_KEY: &str = "catalog.ui.show_plugin_skills";
/// 删除技能撤销快照在 app_settings 中的键前缀（`catalog.skill_undo.<token>`）。
pub const SKILL_UNDO_PREFIX: &str = "catalog.skill_undo.";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredMcp {
    scope: Scope,
    draft: McpServerDraft,
}

#[derive(Debug, Clone)]
struct StoredMcpRecord {
    id: Id,
    scope: Scope,
    draft: McpServerDraft,
}

/// 诊断所属区域。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticArea {
    /// Skill 发现与导入。
    Skill,
    /// MCP 配置。
    Mcp,
}

/// 目录级诊断（无效项不会影响其他项）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogDiagnostic {
    /// 所属区域。
    pub area: DiagnosticArea,
    /// 稳定的机器可读代码。
    pub code: String,
    /// 相关路径（如有）。
    pub path: Option<PathBuf>,
    /// 中文说明。
    pub message: String,
}

/// 目录条目在界面/overlay 里的来源位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogLocation {
    AppLibrary,
    AppDirectory,
    GlobalAgent,
    PiAgentSkills,
    UserAgentsSkills,
    AncestorAgents,
    CustomGlobal,
    CustomWorkspace,
    ProjectAgents,
    ProjectPi,
    McpGlobal,
    McpWorkspace,
}

impl CatalogLocation {
    /// 中文来源名。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::AppLibrary => "应用技能库",
            Self::AppDirectory => "应用目录技能",
            Self::GlobalAgent => "全局智能体技能",
            Self::PiAgentSkills => "pi 全局技能",
            Self::UserAgentsSkills => "用户级技能目录",
            Self::AncestorAgents => "上级目录技能",
            Self::CustomGlobal => "自定义全局技能根",
            Self::CustomWorkspace => "自定义工作区技能根",
            Self::ProjectAgents => "项目智能体技能",
            Self::ProjectPi => "项目 pi 技能",
            Self::McpGlobal => "全局连接器",
            Self::McpWorkspace => "工作区连接器",
        }
    }
}

impl From<SkillLocation> for CatalogLocation {
    fn from(location: SkillLocation) -> Self {
        match location {
            SkillLocation::Library => Self::AppLibrary,
            SkillLocation::AppDirectory => Self::AppDirectory,
            SkillLocation::GlobalAgent => Self::GlobalAgent,
            SkillLocation::PiAgentSkills => Self::PiAgentSkills,
            SkillLocation::UserAgentsSkills => Self::UserAgentsSkills,
            SkillLocation::AncestorAgents => Self::AncestorAgents,
            SkillLocation::CustomGlobal => Self::CustomGlobal,
            SkillLocation::CustomWorkspace => Self::CustomWorkspace,
            SkillLocation::ProjectAgents => Self::ProjectAgents,
            SkillLocation::ProjectPi => Self::ProjectPi,
        }
    }
}

/// 一个 MCP 服务器的完整记录（配置 + 内存连接状态）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerRecord {
    /// capability id。
    pub id: Id,
    /// 配置归属作用域。
    pub scope: Scope,
    /// 用户配置（只含环境变量引用，不含已解析秘密）。
    pub draft: McpServerDraft,
    /// 连接状态、工具数。
    pub status: McpConnectionStatus,
}

/// 单个 MCP 工具的权限记录（最近一次发现到的工具 + 两层覆盖 + 当前上下文有效值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPermissionRecord {
    /// 工具原始名称。
    pub tool_name: String,
    /// 工具描述。
    pub description: String,
    /// 全局层显式覆盖（无则 Inherit）。
    pub global_override: Override,
    /// 当前工作区层显式覆盖（无则 Inherit）。
    pub workspace_override: Override,
    /// 当前上下文是否启用：工作区显式 > 全局显式 > 默认启用。
    pub effective_enabled: bool,
}

impl ToolPermissionRecord {
    /// 全局层是否启用（全局显式 Off 之外都视为启用）。
    pub fn global_enabled(&self) -> bool {
        self.global_override != Override::Off
    }
}

impl McpServerRecord {
    /// 服务器名。
    pub fn name(&self) -> &str {
        &self.draft.name
    }

    /// 说明。
    pub fn description(&self) -> &str {
        &self.draft.description
    }

    /// 工具数（来自最近一次连接测试/重启）。
    pub fn tool_count(&self) -> usize {
        self.status.tool_count
    }
}

/// 一个分组及其启用状态与成员。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRecord {
    /// store 里的组定义（id/name/description/scope/时间戳）。
    pub group: Group,
    /// 组自身 scope 上的 group override 是否为 On（Inherit/Off/无行都算关）。
    pub enabled: bool,
    /// 成员 capability id（升序）。
    pub members: Vec<Id>,
}

impl GroupRecord {
    /// 组 id。
    pub fn id(&self) -> &str {
        &self.group.id
    }

    /// 组名。
    pub fn name(&self) -> &str {
        &self.group.name
    }

    /// 组所属作用域。
    pub fn scope(&self) -> &Scope {
        &self.group.scope
    }
}

/// 条目所属的组标签（仅当前工作区适用的组）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupTag {
    /// 组 id。
    pub id: Id,
    /// 组名。
    pub name: String,
    /// 组是否已启用。
    pub enabled: bool,
    /// 该组是否为最终生效来源。
    pub winning: bool,
}

/// 目录里的一个条目（Skill 或 MCP）及其生效信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogItem {
    /// capability id（store 唯一标识）。
    pub id: Id,
    /// 种类。
    pub kind: CapabilityKind,
    /// 展示名（Skill frontmatter name / MCP 服务器名）。
    pub name: String,
    /// 描述。
    pub description: String,
    /// 版本（Skill 的 frontmatter version，可为空）。
    pub version: Option<String>,
    /// 资源自身归属作用域。
    pub scope: Scope,
    /// 来源位置分类。
    pub location: CatalogLocation,
    /// 来源路径（Skill 入口文件；MCP 为空串）。
    pub source_path: String,
    /// 中文来源标签。
    pub source_label: String,
    /// 最终生效判定与中文来源说明。
    pub effective: EffectiveResolution,
    /// 当前工作区适用的组标签。
    pub groups: Vec<GroupTag>,
    /// Skill 详情（若是 Skill）。
    pub skill: Option<SkillEntry>,
    /// Skill 全文（若是 Skill 且可读）。
    pub skill_content: Option<String>,
    /// MCP 记录（若是 MCP）。
    pub mcp: Option<McpServerRecord>,
    /// 工作区来源的 Skill 与全局同名：运行时会用它覆盖全局同名技能。
    #[serde(default)]
    pub overrides_global: bool,
    /// 全局来源的 Skill 被当前工作区同名技能覆盖（快照仍同时保留两条）。
    #[serde(default)]
    pub overridden_by_workspace: bool,
    /// MCP 工具权限记录（仅 MCP 项有值）。
    #[serde(default)]
    pub tool_permissions: Vec<ToolPermissionRecord>,
}

impl CatalogItem {
    /// 是否最终生效。
    pub fn enabled(&self) -> bool {
        self.effective.decision.enabled
    }

    /// 是否可以在技能库中删除（仅应用技能库来源的 Skill）。
    pub fn can_delete(&self) -> bool {
        match self.kind {
            CapabilityKind::Skill => self.location == CatalogLocation::AppLibrary,
            CapabilityKind::Mcp => true,
        }
    }
}

/// 某个工作区上下文下的目录快照（纯数据，无 IO）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogSnapshot {
    /// 当前工作区 id；None 表示只看全局层。
    pub workspace_id: Option<Id>,
    /// 工作区显示名。
    pub workspace_name: Option<String>,
    /// 工作区是否受信任。
    pub workspace_trusted: bool,
    /// 工作区根目录。
    pub workspace_path: Option<String>,
    /// 适用条目（Skill 在前、MCP 在后，按名称排序）。
    pub items: Vec<CatalogItem>,
    /// 当前工作区适用的分组（全局组 + 当前工作区组）。
    pub groups: Vec<GroupRecord>,
    /// 诊断。
    pub diagnostics: Vec<CatalogDiagnostic>,
    /// 自定义全局技能根（按添加顺序，绝对路径）。
    #[serde(default)]
    pub custom_global_roots: Vec<String>,
    /// 自定义工作区技能根（仅当前工作区）。
    #[serde(default)]
    pub custom_workspace_roots: Vec<String>,
    /// 最近一次生成本快照的时间（UTC 毫秒）。
    #[serde(default)]
    pub refreshed_at: Option<Timestamp>,
    /// 全部作用域的能力（供跨工作区组成员显示；不随工作区下拉过滤）。
    #[serde(default)]
    pub all_items: Vec<CatalogItem>,
    /// 全部分组（所有作用域，供分组管理/跨工作区筛选）。
    #[serde(default)]
    pub all_groups: Vec<GroupRecord>,
    /// 是否显示插件/内置只读来源的技能（持久化偏好）。
    #[serde(default = "default_true_bool")]
    pub show_plugin_skills: bool,
}

fn default_true_bool() -> bool {
    true
}

impl Default for CatalogSnapshot {
    fn default() -> Self {
        Self {
            workspace_id: None,
            workspace_name: None,
            workspace_trusted: false,
            workspace_path: None,
            items: Vec::new(),
            groups: Vec::new(),
            diagnostics: Vec::new(),
            custom_global_roots: Vec::new(),
            custom_workspace_roots: Vec::new(),
            refreshed_at: None,
            all_items: Vec::new(),
            all_groups: Vec::new(),
            show_plugin_skills: true,
        }
    }
}

impl CatalogSnapshot {
    /// 按 capability id 查找条目。
    pub fn item(&self, id: &str) -> Option<&CatalogItem> {
        self.items.iter().find(|item| item.id == id)
    }

    /// 按 id 查找分组。
    pub fn group(&self, id: &str) -> Option<&GroupRecord> {
        self.groups.iter().find(|group| group.id() == id)
    }

    /// 某一类的全部条目。
    pub fn items_of(&self, kind: CapabilityKind) -> Vec<&CatalogItem> {
        self.items.iter().filter(|item| item.kind == kind).collect()
    }

    /// 最终生效的条目数。
    pub fn enabled_count(&self) -> usize {
        self.items.iter().filter(|item| item.enabled()).count()
    }
}

fn now_ms() -> Timestamp {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn non_empty_workspace(workspace_id: Option<&str>) -> ServiceResult<Option<&str>> {
    match workspace_id {
        Some(id) if id.trim().is_empty() => Err(ServiceError::invalid_input("workspace_id 不能为空字符串")),
        other => Ok(other),
    }
}

fn scope_applies(scope: &Scope, workspace_id: Option<&str>) -> bool {
    match scope {
        Scope::Global => true,
        Scope::Workspace(id) => workspace_id == Some(id.as_str()),
    }
}

fn scope_rank(scope: &Scope) -> u8 {
    match scope {
        Scope::Global => 0,
        Scope::Workspace(_) => 1,
    }
}

fn mcp_setting_key(capability_id: &str) -> String {
    format!("{MCP_SETTING_PREFIX}{capability_id}")
}

fn mcp_store_key(name: &str, scope: &Scope) -> String {
    match scope {
        Scope::Global => name.to_string(),
        Scope::Workspace(workspace_id) => format!("{name}@{workspace_id}"),
    }
}

/// 两个技能根是否指向同一目录（canonical 优先；Windows 路径忽略大小写）。
fn same_root(left: &Path, right: &Path) -> bool {
    let normalize = |path: &Path| -> String {
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let text = resolved.to_string_lossy().to_string();
        #[cfg(windows)]
        {
            text.to_lowercase()
        }
        #[cfg(not(windows))]
        {
            text
        }
    };
    normalize(left) == normalize(right)
}

fn absolute_path_buf(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// 词法判断 `path` 是否位于 `root` 之下（绝对路径、忽略大小写与分隔符差异）。
fn path_within(path: &Path, root: &Path) -> bool {
    let normalize = |value: &Path| -> String {
        absolute_path_buf(value).to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
    };
    let path_text = normalize(path);
    let root_text = normalize(root);
    path_text == root_text || path_text.starts_with(&format!("{root_text}\\"))
}

/// 运行时技能绑定（契约 §5.2；供 just-runtime 生成 `--skill <entry_path>` 与 `/` 技能命令）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSkillBinding {
    /// 技能展示名（frontmatter `name`）。
    pub name: String,
    /// 技能描述。
    pub description: String,
    /// 技能入口文件（`SKILL.md` 或独立 Markdown）的绝对路径。
    pub entry_path: PathBuf,
    /// 是否允许模型自动调用（`disable-model-invocation: true` 时为 false）。
    pub model_invocable: bool,
    /// 是否允许用户显式调用（默认 true）。
    pub user_invocable: bool,
}

/// 运行时 MCP 绑定（契约 §5.2；config 为 pi `registerMcpServer` 形态，保留 `$VAR` 引用）。
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeMcpBinding {
    /// 归一化后的 pi 安全服务器名。
    pub name: String,
    /// pi `registerMcpServer(name, config)` 的配置对象；不含明文密钥。
    pub config: serde_json::Value,
}

/// 带工具权限策略的运行时 MCP 绑定：被禁工具不出现在 `allowed_tools` 中。
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeMcpToolBinding {
    /// 归一化后的 pi 安全服务器名。
    pub name: String,
    /// pi 配置对象；不含明文密钥。
    pub config: serde_json::Value,
    /// 允许暴露给模型的工具名（服务器尚未发现工具时为 None，表示不限制/未知）。
    pub allowed_tools: Option<Vec<String>>,
    /// 被两层规则显式禁用的工具名。
    pub disabled_tools: Vec<String>,
}

/// 单个技能删除后的撤销快照（公开字段只暴露 token / 名称 / 原 capability id）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedSkillUndo {
    /// 暂存 token。
    pub token: String,
    /// 技能展示名。
    pub name: String,
    /// 删除前的 capability id。
    pub capability_id: Id,
    capability: Capability,
    #[serde(default)]
    group_ids: Vec<Id>,
    #[serde(default)]
    overrides: Vec<UndoOverride>,
    deleted: DeletedSkill,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct UndoOverride {
    scope: Scope,
    value: Override,
}

fn skill_code_slug(code: SkillDiagnosticCode) -> &'static str {
    match code {
        SkillDiagnosticCode::MissingFrontmatter => "missing_frontmatter",
        SkillDiagnosticCode::UnterminatedFrontmatter => "unterminated_frontmatter",
        SkillDiagnosticCode::MissingName => "missing_name",
        SkillDiagnosticCode::InvalidName => "invalid_name",
        SkillDiagnosticCode::MissingDescription => "missing_description",
        SkillDiagnosticCode::DescriptionTooLong => "description_too_long",
        SkillDiagnosticCode::InvalidFrontmatter => "invalid_frontmatter",
        SkillDiagnosticCode::DuplicateName => "duplicate_name",
        SkillDiagnosticCode::UntrustedWorkspace => "untrusted_workspace",
        SkillDiagnosticCode::Io => "io",
        SkillDiagnosticCode::InvalidZip => "invalid_zip",
        SkillDiagnosticCode::ZipSlip => "zip_slip",
        SkillDiagnosticCode::ZipTooLarge => "zip_too_large",
        SkillDiagnosticCode::BrokenLink => "broken_link",
        SkillDiagnosticCode::SymlinkLoop => "symlink_loop",
    }
}

fn skill_diagnostic_to_catalog(diagnostic: &SkillDiagnostic) -> CatalogDiagnostic {
    CatalogDiagnostic {
        area: DiagnosticArea::Skill,
        code: skill_code_slug(diagnostic.code).to_string(),
        path: Some(diagnostic.path.clone()),
        message: diagnostic.message.clone(),
    }
}

fn group_tags(effective: &EffectiveResolution) -> Vec<GroupTag> {
    effective
        .groups
        .iter()
        .filter(|group| group.applicable)
        .map(|group| GroupTag {
            id: group.group_id.clone(),
            name: group.name.clone(),
            enabled: group.enabled,
            winning: group.winning,
        })
        .collect()
}

fn catalog_item_order(a: &CatalogItem, b: &CatalogItem) -> std::cmp::Ordering {
    let rank = |kind: CapabilityKind| match kind {
        CapabilityKind::Skill => 0u8,
        CapabilityKind::Mcp => 1u8,
    };
    rank(a.kind)
        .cmp(&rank(b.kind))
        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        .then_with(|| a.id.cmp(&b.id))
}

/// Skill / MCP 目录服务（just-store 持久化 + overlay 生成）。
#[derive(Clone)]
pub struct Catalog {
    pub(crate) store: SqliteStore,
    pub(crate) skill_catalog: SkillCatalog,
    pub(crate) connector: Arc<dyn Connector>,
    pub(crate) secrets: Arc<dyn SecretProvider>,
    pub(crate) mcp_statuses: Arc<Mutex<HashMap<Id, McpConnectionStatus>>>,
}

impl std::fmt::Debug for Catalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Catalog")
            .field("store", &self.store)
            .field("library_root", &self.skill_catalog.library_root())
            .finish()
    }
}

impl Catalog {
    /// 用 store、应用技能库目录与真实 MCP 连接器（stdio / streamable HTTP）构造。
    pub fn new(store: SqliteStore, library_root: impl Into<PathBuf>) -> Self {
        Self::with_dependencies(
            store,
            library_root,
            Arc::new(RealMcpConnector::new()),
            Arc::new(ProcessEnvSecrets),
        )
    }

    /// 注入连接器（测试可用 [`StubConnector`] 预置工具/失败）。
    pub fn with_connector(
        store: SqliteStore,
        library_root: impl Into<PathBuf>,
        connector: Arc<dyn Connector>,
    ) -> Self {
        Self::with_dependencies(store, library_root, connector, Arc::new(ProcessEnvSecrets))
    }

    /// 同时注入连接器与环境变量来源（测试不读真实进程环境）。
    pub fn with_dependencies(
        store: SqliteStore,
        library_root: impl Into<PathBuf>,
        connector: Arc<dyn Connector>,
        secrets: Arc<dyn SecretProvider>,
    ) -> Self {
        Self {
            store,
            skill_catalog: SkillCatalog::new(library_root),
            connector,
            secrets,
            mcp_statuses: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 默认读取：应用可执行文件所在文件夹的 `skills` 与用户主目录的全局 `.agent` 技能（只读、全局）。
    ///
    /// 这些目录都不存在时静默跳过，不产生诊断；测试/嵌入方可直接使用 `Catalog::new` 保持隔离。
    pub fn with_default_external_skill_roots(mut self) -> Self {
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            self.skill_catalog = self
                .skill_catalog
                .clone()
                .with_external_root(dir.join("skills"), SkillLocation::AppDirectory);
        }
        if let Some(home) = user_home_dir() {
            self.skill_catalog = self
                .skill_catalog
                .clone()
                .with_external_root(home.join(".agent"), SkillLocation::GlobalAgent);
        }
        if let Some(pi_dir) = pi_agent_dir() {
            self.skill_catalog = self
                .skill_catalog
                .clone()
                .with_external_root(pi_dir.join("skills"), SkillLocation::PiAgentSkills);
        }
        if let Some(home) = user_home_dir() {
            self.skill_catalog = self
                .skill_catalog
                .clone()
                .with_external_root(home.join(".agents").join("skills"), SkillLocation::UserAgentsSkills);
        }
        self
    }

    /// 追加一个只读外部技能根（嵌入方/测试用；生产默认根由 [`Self::with_default_external_skill_roots`] 提供）。
    pub fn with_external_skill_root(mut self, root: impl Into<PathBuf>, location: SkillLocation) -> Self {
        self.skill_catalog = self.skill_catalog.clone().with_external_root(root, location);
        self
    }

    /// 底层 just-store。
    pub fn store(&self) -> &SqliteStore {
        &self.store
    }

    /// 纯文件层的 Skill 目录（扫描/添加/读取/删除）。
    pub fn skill_catalog(&self) -> &SkillCatalog {
        &self.skill_catalog
    }

    /// 应用技能库目录。
    pub fn library_root(&self) -> &Path {
        self.skill_catalog.library_root()
    }

    // ------------------------------------------------------------------
    // 自定义技能根（app_settings：catalog.skill_roots.global / .workspace.<id>）
    // ------------------------------------------------------------------

    fn read_skill_roots_setting(&self, key: &str) -> (Vec<PathBuf>, Option<String>) {
        match self.store.get_app_setting_optional(key) {
            Ok(Some(setting)) => match serde_json::from_str::<Vec<String>>(&setting.value) {
                Ok(list) => {
                    let mut out: Vec<PathBuf> = Vec::new();
                    for raw in list {
                        let trimmed = raw.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let path = std::path::absolute(Path::new(trimmed))
                            .unwrap_or_else(|_| PathBuf::from(trimmed));
                        if !out.iter().any(|existing| same_root(existing, &path)) {
                            out.push(path);
                        }
                    }
                    (out, None)
                }
                Err(error) => (Vec::new(), Some(format!("自定义技能根设置 {key} 不是字符串数组：{error}"))),
            },
            Ok(None) => (Vec::new(), None),
            Err(error) => (Vec::new(), Some(format!("读取自定义技能根设置 {key} 失败：{}", error.message()))),
        }
    }

    fn write_skill_roots(&self, key: &str, roots: &[PathBuf]) -> ServiceResult<()> {
        let list: Vec<String> = roots.iter().map(|path| path.to_string_lossy().to_string()).collect();
        let json = serde_json::to_string(&list)
            .map_err(|error| ServiceError::internal(format!("无法序列化自定义技能根：{error}")))?;
        self.store.set_app_setting(key, &json)?;
        Ok(())
    }

    fn custom_roots_with_diagnostics(
        &self,
        workspace_id: Option<&str>,
    ) -> (Vec<PathBuf>, Vec<PathBuf>, Vec<CatalogDiagnostic>) {
        let mut diagnostics = Vec::new();
        let mut push = |code: &str, message: String| {
            diagnostics.push(CatalogDiagnostic {
                area: DiagnosticArea::Skill,
                code: code.to_string(),
                path: None,
                message,
            });
        };
        let (global_roots, global_error) = self.read_skill_roots_setting(SKILL_ROOTS_GLOBAL_KEY);
        if let Some(message) = global_error {
            push("invalid_skill_roots", message);
        }
        let mut workspace_roots = Vec::new();
        if let Some(workspace_id) = workspace_id {
            let key = format!("{SKILL_ROOTS_WORKSPACE_PREFIX}{workspace_id}");
            let (roots, error) = self.read_skill_roots_setting(&key);
            workspace_roots = roots;
            if let Some(message) = error {
                push("invalid_skill_roots", message);
            }
        }
        (global_roots, workspace_roots, diagnostics)
    }

    /// 自定义技能根（`None` = 全局，`Some(ws)` = 该工作区）；按添加顺序返回绝对路径。
    pub fn custom_skill_roots(&self, workspace_id: Option<&str>) -> ServiceResult<Vec<PathBuf>> {
        let workspace_id = non_empty_workspace(workspace_id)?;
        let key = match workspace_id {
            Some(id) => format!("{SKILL_ROOTS_WORKSPACE_PREFIX}{id}"),
            None => SKILL_ROOTS_GLOBAL_KEY.to_string(),
        };
        let (roots, error) = self.read_skill_roots_setting(&key);
        if let Some(message) = error {
            return Err(ServiceError::invalid_input(message));
        }
        Ok(roots)
    }

    /// 添加自定义技能根（必须是不存在的目录时返回 InvalidInput；已存在则幂等）。
    pub fn add_skill_root(
        &self,
        workspace_id: Option<&str>,
        root: impl AsRef<Path>,
    ) -> ServiceResult<Vec<PathBuf>> {
        let workspace_id = non_empty_workspace(workspace_id)?;
        if let Some(workspace_id) = workspace_id {
            self.store.get_workspace(workspace_id)?;
        }
        let raw = root.as_ref();
        let trimmed = raw.to_string_lossy().trim().to_string();
        if trimmed.is_empty() {
            return Err(ServiceError::invalid_input("技能文件夹路径不能为空"));
        }
        let path = std::path::absolute(Path::new(&trimmed))
            .map_err(|error| ServiceError::invalid_input(format!("技能文件夹路径无效：{error}")))?;
        if !path.is_dir() {
            return Err(ServiceError::invalid_input(format!(
                "技能文件夹不存在或不是目录：{}",
                path.display()
            )));
        }
        let key = match workspace_id {
            Some(id) => format!("{SKILL_ROOTS_WORKSPACE_PREFIX}{id}"),
            None => SKILL_ROOTS_GLOBAL_KEY.to_string(),
        };
        let mut roots = self.custom_skill_roots(workspace_id)?;
        if !roots.iter().any(|existing| same_root(existing, &path)) {
            roots.push(path);
            self.write_skill_roots(&key, &roots)?;
        }
        Ok(roots)
    }

    /// 移除自定义技能根，返回剩余列表。
    pub fn remove_skill_root(
        &self,
        workspace_id: Option<&str>,
        root: impl AsRef<Path>,
    ) -> ServiceResult<Vec<PathBuf>> {
        let workspace_id = non_empty_workspace(workspace_id)?;
        let raw = root.as_ref();
        let path = std::path::absolute(raw).unwrap_or_else(|_| raw.to_path_buf());
        let key = match workspace_id {
            Some(id) => format!("{SKILL_ROOTS_WORKSPACE_PREFIX}{id}"),
            None => SKILL_ROOTS_GLOBAL_KEY.to_string(),
        };
        let roots = self.custom_skill_roots(workspace_id)?;
        let remaining: Vec<PathBuf> =
            roots.into_iter().filter(|existing| !same_root(existing, &path)).collect();
        self.write_skill_roots(&key, &remaining)?;
        Ok(remaining)
    }

    fn statuses(&self) -> MutexGuard<'_, HashMap<Id, McpConnectionStatus>> {
        self.mcp_statuses.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn status_for(&self, capability_id: &str) -> McpConnectionStatus {
        self.statuses().get(capability_id).cloned().unwrap_or_default()
    }

    fn set_status(&self, capability_id: &str, status: McpConnectionStatus) {
        self.statuses().insert(capability_id.to_string(), status);
    }

    // ------------------------------------------------------------------
    // Skill
    // ------------------------------------------------------------------

    fn sync_skill_capability(&self, entry: &SkillEntry) -> ServiceResult<Capability> {
        let key = entry.capability_key();
        let source_path = entry.entry_path.to_string_lossy().to_string();
        let existing = self.store.list_capabilities_by_kind(CapabilityKind::Skill)?;
        if let Some(mut capability) = existing.into_iter().find(|item| item.name == key) {
            if capability.description != entry.description
                || capability.source_path != source_path
                || capability.version != entry.version
            {
                capability.description = entry.description.clone();
                capability.source_path = source_path;
                capability.version = entry.version.clone();
                return self.store.update_capability(&capability);
            }
            return Ok(capability);
        }
        self.store.create_capability(
            CapabilityKind::Skill,
            &key,
            &entry.description,
            &source_path,
            entry.version.as_deref(),
        )
    }

    fn workspace_for(&self, workspace_id: Option<&str>) -> ServiceResult<Option<Workspace>> {
        match workspace_id {
            Some(id) => self.store.get_workspace(id).map(Some),
            None => Ok(None),
        }
    }

    /// 发现技能并把有效项同步为 store capability（不返回快照）。
    pub fn discover_skills(&self, workspace_id: Option<&str>) -> ServiceResult<SkillDiscovery> {
        let workspace_id = non_empty_workspace(workspace_id)?;
        let workspace = self.workspace_for(workspace_id)?;
        let (global_roots, workspace_roots, _) = self.custom_roots_with_diagnostics(workspace_id);
        let discovery =
            self.skill_catalog.discover_with_roots(workspace.as_ref(), &global_roots, &workspace_roots);
        for entry in &discovery.skills {
            self.sync_skill_capability(entry)?;
        }
        self.prune_orphan_skill_capabilities()?;
        Ok(discovery)
    }

    /// 用关键词搜索技能（name / description / 全文）。
    pub fn search_skills(&self, workspace_id: Option<&str>, query: &str) -> ServiceResult<SkillDiscovery> {
        let workspace_id = non_empty_workspace(workspace_id)?;
        let workspace = self.workspace_for(workspace_id)?;
        let (global_roots, workspace_roots, _) = self.custom_roots_with_diagnostics(workspace_id);
        Ok(self.skill_catalog.search_with_roots(workspace.as_ref(), &global_roots, &workspace_roots, query))
    }

    /// 读取某技能全文（按当前工作区上下文解析 capability id）。
    pub fn read_skill_text(&self, workspace_id: Option<&str>, capability_id: &str) -> ServiceResult<String> {
        let snapshot = self.snapshot(workspace_id)?;
        let item = snapshot
            .item(capability_id)
            .ok_or_else(|| ServiceError::not_found(format!("找不到技能 {capability_id}")))?;
        if item.kind != CapabilityKind::Skill {
            return Err(ServiceError::invalid_input(format!("{capability_id} 不是技能")));
        }
        item.skill_content
            .clone()
            .ok_or_else(|| ServiceError::unavailable(format!("无法读取技能 {} 的全文", item.name)))
    }

    /// 导入一个技能目录（复制到应用技能库）。
    pub fn add_skill_directory(&self, source: &Path) -> ServiceResult<SkillEntry> {
        let entry = self.skill_catalog.add_directory(source)?;
        self.sync_skill_capability(&entry)?;
        Ok(entry)
    }

    /// 导入一个独立 Markdown 技能。
    pub fn add_skill_markdown(&self, source: &Path) -> ServiceResult<SkillEntry> {
        let entry = self.skill_catalog.add_markdown(source)?;
        self.sync_skill_capability(&entry)?;
        Ok(entry)
    }

    /// 导入一个 ZIP 中的 Skill。
    pub fn add_skill_zip(&self, source: &Path) -> ServiceResult<Vec<SkillEntry>> {
        let entries = self.skill_catalog.add_zip(source)?;
        for entry in &entries {
            self.sync_skill_capability(entry)?;
        }
        Ok(entries)
    }

    fn skill_target_root(&self, target: &Scope) -> ServiceResult<(PathBuf, SkillLocation)> {
        match target {
            Scope::Global => Ok((self.skill_catalog.library_root().to_path_buf(), SkillLocation::Library)),
            Scope::Workspace(workspace_id) => {
                let workspace = self.store.get_workspace(workspace_id)?;
                if !workspace.trusted {
                    return Err(ServiceError::permission_denied(format!(
                        "工作区「{}」尚未受信任，不能向其中安装技能",
                        workspace.display_name
                    )));
                }
                Ok((
                    PathBuf::from(&workspace.path).join(".agents").join("skills"),
                    SkillLocation::ProjectAgents,
                ))
            }
        }
    }

    /// 安装独立 Markdown 技能到目标作用域（全局技能库或受信工作区的 `.agents/skills`）。
    pub fn install_skill_markdown(&self, source: &Path, target: &Scope) -> ServiceResult<SkillEntry> {
        let (root, location) = self.skill_target_root(target)?;
        let entry = self.skill_catalog.add_markdown_to(source, &root, target, location)?;
        self.sync_skill_capability(&entry)?;
        Ok(entry)
    }

    /// 安装技能目录到目标作用域（沿用目录复制的文件数/大小/符号链接限制）。
    pub fn install_skill_directory(&self, source: &Path, target: &Scope) -> ServiceResult<SkillEntry> {
        let (root, location) = self.skill_target_root(target)?;
        let entry = self.skill_catalog.add_directory_to(source, &root, target, location)?;
        self.sync_skill_capability(&entry)?;
        Ok(entry)
    }

    /// 安装 ZIP 技能包到目标作用域（沿用 ZIP 安全限制与整包原子性）。
    pub fn install_skill_zip(&self, source: &Path, target: &Scope) -> ServiceResult<Vec<SkillEntry>> {
        let (root, location) = self.skill_target_root(target)?;
        let entries = self.skill_catalog.add_zip_to(source, &root, target, location)?;
        for entry in &entries {
            self.sync_skill_capability(entry)?;
        }
        Ok(entries)
    }

    fn find_skill_entry_for_capability(
        &self,
        capability: &Capability,
    ) -> ServiceResult<(SkillEntry, Option<Workspace>)> {
        if capability.kind != CapabilityKind::Skill {
            return Err(ServiceError::not_found(format!("找不到技能 {}", capability.id)));
        }
        let workspace_id = capability.name.rsplit_once('@').map(|(_, id)| id.to_string());
        let workspace = match &workspace_id {
            Some(id) => Some(self.store.get_workspace(id)?),
            None => None,
        };
        let (global_roots, workspace_roots, _) = self.custom_roots_with_diagnostics(workspace_id.as_deref());
        let discovery =
            self.skill_catalog.discover_with_roots(workspace.as_ref(), &global_roots, &workspace_roots);
        let entry = discovery
            .skills
            .into_iter()
            .find(|entry| entry.capability_key() == capability.name)
            .ok_or_else(|| ServiceError::not_found(format!("找不到技能 {} 的源文件", capability.name)))?;
        Ok((entry, workspace))
    }

    fn skill_writable_root(
        &self,
        entry: &SkillEntry,
        workspace: Option<&Workspace>,
    ) -> ServiceResult<PathBuf> {
        match entry.location {
            SkillLocation::Library => Ok(self.skill_catalog.library_root().to_path_buf()),
            SkillLocation::ProjectAgents | SkillLocation::ProjectPi => {
                let Some(workspace) = workspace else {
                    return Err(ServiceError::permission_denied("项目技能为只读来源，不能修改"));
                };
                if !workspace.trusted {
                    return Err(ServiceError::permission_denied(format!(
                        "工作区「{}」尚未受信任，不能修改其中的技能",
                        workspace.display_name
                    )));
                }
                Ok(PathBuf::from(&workspace.path))
            }
            _ => Err(ServiceError::permission_denied("只读来源的技能不能删除、迁移或复制")),
        }
    }

    /// 删除技能并暂存删除前快照（文件 + capability + 组成员 + scope 覆盖），可用返回的 token 撤销。
    pub fn delete_skill_with_undo(&self, capability_id: &str) -> ServiceResult<DeletedSkillUndo> {
        let capability = self.store.get_capability(capability_id)?;
        let (entry, workspace) = self.find_skill_entry_for_capability(&capability)?;
        let allowed_root = self.skill_writable_root(&entry, workspace.as_ref())?;
        let deleted = self.skill_catalog.delete_with_undo(&entry, &allowed_root)?;
        let group_ids: Vec<Id> = self
            .store
            .list_all_group_members()?
            .into_iter()
            .filter(|member| member.capability_id == capability_id)
            .map(|member| member.group_id)
            .collect();
        let overrides: Vec<UndoOverride> = self
            .store
            .list_scope_overrides()?
            .into_iter()
            .filter(|record| {
                record.target_kind == OverrideTargetKind::Capability && record.target_id == capability_id
            })
            .map(|record| UndoOverride { scope: record.scope, value: record.value })
            .collect();
        let undo = DeletedSkillUndo {
            token: deleted.token.clone(),
            name: entry.name.clone(),
            capability_id: capability_id.to_string(),
            capability,
            group_ids,
            overrides,
            deleted,
        };
        let json = serde_json::to_string(&undo)
            .map_err(|error| ServiceError::internal(format!("无法保存删除快照：{error}")))?;
        let key = format!("{SKILL_UNDO_PREFIX}{}", undo.token);
        if let Err(error) = self.store.set_app_setting(&key, &json) {
            let _ = self.skill_catalog.restore_deleted(&undo.deleted);
            return Err(error);
        }
        if let Err(error) = self.store.delete_capability(capability_id) {
            let _ = self.skill_catalog.restore_deleted(&undo.deleted);
            let _ = self.store.delete_app_setting(&key);
            return Err(error);
        }
        Ok(undo)
    }

    /// 撤销一次技能删除：恢复文件、capability（保留原 id）、组成员与 scope 覆盖。
    pub fn restore_deleted_skill(&self, token: &str) -> ServiceResult<()> {
        let key = format!("{SKILL_UNDO_PREFIX}{token}");
        let setting = self
            .store
            .get_app_setting_optional(&key)?
            .ok_or_else(|| ServiceError::not_found(format!("找不到删除撤销记录 {token}")))?;
        let undo: DeletedSkillUndo = serde_json::from_str(&setting.value)
            .map_err(|error| ServiceError::invalid_input(format!("删除撤销记录损坏：{error}")))?;
        self.store.restore_capability(&undo.capability).map_err(|error| {
            if matches!(error, ServiceError::Conflict { .. }) {
                ServiceError::conflict(format!(
                    "还原失败：已存在同名技能或条目「{}」（{}）",
                    undo.name,
                    error.message()
                ))
            } else {
                error
            }
        })?;
        if let Err(error) = self.skill_catalog.restore_deleted(&undo.deleted) {
            let _ = self.store.delete_capability(&undo.capability_id);
            return Err(error);
        }
        for group_id in &undo.group_ids {
            if self.store.get_group(group_id).is_ok() {
                let _ = self.store.add_group_member(group_id, &undo.capability_id);
            }
        }
        for record in &undo.overrides {
            let _ = self.store.set_scope_override(
                &record.scope,
                OverrideTargetKind::Capability,
                &undo.capability_id,
                record.value,
            );
        }
        self.store.delete_app_setting(&key)?;
        Ok(())
    }

    /// 删除可写来源的技能及其 capability（应用技能库或受信工作区技能）；删除前快照可撤销。
    pub fn delete_skill(&self, capability_id: &str) -> ServiceResult<()> {
        self.delete_skill_with_undo(capability_id).map(|_| ())
    }

    /// 迁移/复制技能到目标作用域（仅可写来源：应用技能库或受信工作区 `.agents/skills`/`.pi/skills`）。
    pub fn migrate_skill(
        &self,
        capability_id: &str,
        target_scope: &Scope,
        move_source: bool,
    ) -> ServiceResult<SkillEntry> {
        let capability = self.store.get_capability(capability_id)?;
        let (entry, source_workspace) = self.find_skill_entry_for_capability(&capability)?;
        let _allowed_root = self.skill_writable_root(&entry, source_workspace.as_ref())?;
        if &entry.scope == target_scope {
            return Err(ServiceError::invalid_input("目标作用域不能与源作用域相同"));
        }
        let _ = self.skill_target_root(target_scope)?;
        let source_path = match entry.source_kind {
            SkillSourceKind::Directory => entry.source_dir.clone(),
            SkillSourceKind::Markdown => entry.entry_path.clone(),
        };
        let new_entry = match entry.source_kind {
            SkillSourceKind::Directory => self.install_skill_directory(&source_path, target_scope)?,
            SkillSourceKind::Markdown => self.install_skill_markdown(&source_path, target_scope)?,
        };
        if move_source {
            let allowed_root = self.skill_writable_root(&entry, source_workspace.as_ref())?;
            if let Err(error) = self.skill_catalog.delete_with_undo(&entry, &allowed_root) {
                let new_capability = self.sync_skill_capability(&new_entry)?;
                let _ = self.delete_skill(&new_capability.id);
                return Err(error);
            }
            let source_workspace_id = match &entry.scope {
                Scope::Workspace(id) => Some(id.clone()),
                Scope::Global => None,
            };
            self.discover_skills(source_workspace_id.as_deref())?;
        }
        self.sync_skill_capability(&new_entry)?;
        Ok(new_entry)
    }

    /// 某作用域可打开的技能目录（全局技能库或工作区 `.agents/skills`）。
    pub fn skill_directory_for(&self, scope: &Scope) -> ServiceResult<PathBuf> {
        self.skill_target_root(scope).map(|(root, _)| root)
    }

    // ------------------------------------------------------------------
    // MCP
    // ------------------------------------------------------------------

    fn load_stored_mcp_all(&self) -> ServiceResult<(Vec<StoredMcpRecord>, Vec<CatalogDiagnostic>)> {
        let mut records = Vec::new();
        let mut diagnostics = Vec::new();
        for setting in self.store.list_app_settings()? {
            let Some(capability_id) = setting.key.strip_prefix(MCP_SETTING_PREFIX) else {
                continue;
            };
            let mut push_diag = |code: &str, message: String| {
                diagnostics.push(CatalogDiagnostic {
                    area: DiagnosticArea::Mcp,
                    code: code.to_string(),
                    path: None,
                    message,
                });
            };
            if capability_id.is_empty() {
                push_diag("invalid_mcp_setting", "连接器配置的标识为空".to_string());
                continue;
            }
            let stored: StoredMcp = match serde_json::from_str(&setting.value) {
                Ok(stored) => stored,
                Err(error) => {
                    push_diag("invalid_mcp_setting", format!("连接器配置 {capability_id} 无法解析：{error}"));
                    continue;
                }
            };
            if let Err(error) = stored.draft.validate() {
                push_diag(
                    "invalid_mcp_config",
                    format!("连接器配置 {capability_id} 无效：{}", error.message()),
                );
                continue;
            }
            match self.store.get_capability(capability_id) {
                Ok(capability) if capability.kind == CapabilityKind::Mcp => records.push(StoredMcpRecord {
                    id: capability_id.to_string(),
                    scope: stored.scope,
                    draft: stored.draft,
                }),
                Ok(_) => push_diag(
                    "orphan_mcp_setting",
                    format!("连接器配置 {capability_id} 指向的不是连接器条目"),
                ),
                Err(ServiceError::NotFound { .. }) => {
                    push_diag("orphan_mcp_setting", format!("连接器配置 {capability_id} 缺少对应的目录条目"));
                }
                Err(error) => return Err(error),
            }
        }
        Ok((records, diagnostics))
    }

    fn load_stored_mcp(&self, capability_id: &str) -> ServiceResult<StoredMcpRecord> {
        let capability = self.store.get_capability(capability_id)?;
        if capability.kind != CapabilityKind::Mcp {
            return Err(ServiceError::not_found(format!("找不到连接器 {capability_id}")));
        }
        let setting = self
            .store
            .get_app_setting_optional(&mcp_setting_key(capability_id))?
            .ok_or_else(|| ServiceError::not_found(format!("找不到连接器配置 {capability_id}")))?;
        let stored: StoredMcp = serde_json::from_str(&setting.value).map_err(|error| {
            ServiceError::invalid_input(format!("连接器配置 {capability_id} 损坏：{error}"))
        })?;
        stored.draft.validate().map_err(|error| {
            ServiceError::invalid_input(format!("连接器配置 {capability_id} 无效：{}", error.message()))
        })?;
        Ok(StoredMcpRecord { id: capability_id.to_string(), scope: stored.scope, draft: stored.draft })
    }

    fn default_mcp_description(draft: &McpServerDraft) -> String {
        if !draft.description.trim().is_empty() {
            return draft.description.trim().to_string();
        }
        match &draft.transport {
            crate::mcp::McpTransport::Stdio(_) => "本地工具连接器".to_string(),
            crate::mcp::McpTransport::Http(_) => "网络工具连接器".to_string(),
        }
    }

    fn normalize_draft(mut draft: McpServerDraft) -> ServiceResult<McpServerDraft> {
        draft.name = draft.name.trim().to_string();
        draft.description = draft.description.trim().to_string();
        draft.validate()?;
        Ok(draft)
    }

    /// 新增 MCP 服务器（scope 由 workspace_id 决定）；配置只保存引用，不保存已解析秘密。
    pub fn add_mcp_server(
        &self,
        workspace_id: Option<&str>,
        draft: McpServerDraft,
    ) -> ServiceResult<McpServerRecord> {
        let workspace_id = non_empty_workspace(workspace_id)?;
        let draft = Self::normalize_draft(draft)?;
        let scope = match workspace_id {
            Some(workspace_id) => {
                self.store.get_workspace(workspace_id)?;
                Scope::Workspace(workspace_id.to_string())
            }
            None => Scope::Global,
        };
        let (records, _) = self.load_stored_mcp_all()?;
        let normalized = normalized_server_name(&draft.name);
        for record in records.iter().filter(|record| record.scope == scope) {
            if normalized_server_name(&record.draft.name) == normalized {
                return Err(ServiceError::conflict(format!(
                    "同一作用域已存在连接器「{}」（名称不能只差大小写或 - / _）",
                    record.draft.name
                )));
            }
        }
        let store_key = mcp_store_key(&draft.name, &scope);
        let existing = self.store.list_capabilities_by_kind(CapabilityKind::Mcp)?;
        if existing.iter().any(|capability| capability.name == store_key) {
            return Err(ServiceError::conflict(format!("已存在连接器「{}」", draft.name)));
        }
        let description = Self::default_mcp_description(&draft);
        let capability =
            self.store.create_capability(CapabilityKind::Mcp, &store_key, &description, "", None)?;
        let stored = StoredMcp { scope: scope.clone(), draft: draft.clone() };
        let json = serde_json::to_string(&stored)
            .map_err(|error| ServiceError::internal(format!("无法保存连接器配置：{error}")))?;
        if let Err(error) = self.store.set_app_setting(&mcp_setting_key(&capability.id), &json) {
            let _ = self.store.delete_capability(&capability.id);
            return Err(error);
        }
        let status = McpConnectionStatus::default();
        self.set_status(&capability.id, status.clone());
        Ok(McpServerRecord { id: capability.id, scope, draft, status })
    }

    /// 编辑 MCP 服务器（作用域保持不变）。
    pub fn update_mcp_server(
        &self,
        capability_id: &str,
        draft: McpServerDraft,
    ) -> ServiceResult<McpServerRecord> {
        let existing = self.load_stored_mcp(capability_id)?;
        let draft = Self::normalize_draft(draft)?;
        let scope = existing.scope.clone();
        let (records, _) = self.load_stored_mcp_all()?;
        let normalized = normalized_server_name(&draft.name);
        for record in records.iter().filter(|record| record.id != capability_id && record.scope == scope) {
            if normalized_server_name(&record.draft.name) == normalized {
                return Err(ServiceError::conflict(format!(
                    "同一作用域已存在连接器「{}」（名称不能只差大小写或 - / _）",
                    record.draft.name
                )));
            }
        }
        let store_key = mcp_store_key(&draft.name, &scope);
        let old_capability = self.store.get_capability(capability_id)?;
        if old_capability.name != store_key {
            let others = self.store.list_capabilities_by_kind(CapabilityKind::Mcp)?;
            if others.iter().any(|capability| capability.id != capability_id && capability.name == store_key)
            {
                return Err(ServiceError::conflict(format!("已存在连接器「{}」", draft.name)));
            }
        }
        let mut capability = old_capability.clone();
        capability.name = store_key;
        capability.description = Self::default_mcp_description(&draft);
        capability.source_path = String::new();
        let updated_capability = self.store.update_capability(&capability)?;
        let stored = StoredMcp { scope: scope.clone(), draft: draft.clone() };
        let json = serde_json::to_string(&stored)
            .map_err(|error| ServiceError::internal(format!("无法保存连接器配置：{error}")))?;
        if let Err(error) = self.store.set_app_setting(&mcp_setting_key(capability_id), &json) {
            let _ = self.store.update_capability(&old_capability);
            if let Ok(previous) =
                serde_json::to_string(&StoredMcp { scope: scope.clone(), draft: existing.draft.clone() })
            {
                let _ = self.store.set_app_setting(&mcp_setting_key(capability_id), &previous);
            }
            return Err(error);
        }
        let status = McpConnectionStatus::default();
        self.set_status(capability_id, status.clone());
        let _ = updated_capability;
        Ok(McpServerRecord { id: capability_id.to_string(), scope: stored.scope, draft, status })
    }

    /// 删除 MCP 服务器（配置与 capability 一起删除，组成员/覆盖随 store 级联清理）。
    pub fn delete_mcp_server(&self, capability_id: &str) -> ServiceResult<()> {
        let capability = self.store.get_capability(capability_id)?;
        if capability.kind != CapabilityKind::Mcp {
            return Err(ServiceError::not_found(format!("找不到连接器 {capability_id}")));
        }
        match self.store.delete_app_setting(&mcp_setting_key(capability_id)) {
            Ok(()) | Err(ServiceError::NotFound { .. }) => {}
            Err(error) => return Err(error),
        }
        self.store.delete_capability(capability_id)?;
        self.statuses().remove(capability_id);
        Ok(())
    }

    fn mcp_record_for_workspace(&self, workspace_id: Option<&str>) -> ServiceResult<Vec<McpServerRecord>> {
        let workspace_id = non_empty_workspace(workspace_id)?;
        if let Some(workspace_id) = workspace_id {
            self.store.get_workspace(workspace_id)?;
        }
        let (records, _diagnostics) = self.load_stored_mcp_all()?;
        let mut out: Vec<McpServerRecord> = records
            .into_iter()
            .filter(|record| scope_applies(&record.scope, workspace_id))
            .map(|record| {
                let status = self.status_for(&record.id);
                McpServerRecord { id: record.id, scope: record.scope, draft: record.draft, status }
            })
            .collect();
        out.sort_by(|a, b| {
            a.draft.name.to_lowercase().cmp(&b.draft.name.to_lowercase()).then_with(|| a.id.cmp(&b.id))
        });
        Ok(out)
    }

    /// 列出当前工作区可见的 MCP 服务器（全局 + 当前工作区）及其连接状态/工具数。
    pub fn list_mcp_servers(&self, workspace_id: Option<&str>) -> ServiceResult<Vec<McpServerRecord>> {
        self.mcp_record_for_workspace(workspace_id)
    }

    /// 按 capability id 读取 MCP 服务器。
    pub fn get_mcp_server(&self, capability_id: &str) -> ServiceResult<McpServerRecord> {
        let record = self.load_stored_mcp(capability_id)?;
        let status = self.status_for(capability_id);
        Ok(McpServerRecord { id: record.id, scope: record.scope, draft: record.draft, status })
    }

    /// 在当前工作区可见的 MCP 中搜索（名称/描述/命令/URL/工具名；不搜索秘密值）。
    pub fn search_mcp_servers(
        &self,
        workspace_id: Option<&str>,
        query: &str,
    ) -> ServiceResult<Vec<McpServerRecord>> {
        let servers = self.list_mcp_servers(workspace_id)?;
        let terms: Vec<String> = query.split_whitespace().map(|term| term.to_lowercase()).collect();
        if terms.is_empty() {
            return Ok(servers);
        }
        Ok(servers
            .into_iter()
            .filter(|record| {
                let mut parts = vec![record.draft.name.clone(), record.draft.description.clone()];
                parts.push(record.draft.transport_label().to_string());
                for (label, value) in record.draft.summary_lines() {
                    parts.push(label);
                    parts.push(value);
                }
                for tool in &record.status.tools {
                    parts.push(tool.name.clone());
                    parts.push(tool.description.clone());
                }
                let haystack = parts.join("\n").to_lowercase();
                terms.iter().all(|term| haystack.contains(term))
            })
            .collect())
    }

    fn exercise_connection(
        &self,
        capability_id: &str,
        action: ConnectorAction,
    ) -> ServiceResult<McpConnectionStatus> {
        let record = self.get_mcp_server(capability_id)?;
        let status = match resolve_mcp_server(&record.draft, self.secrets.as_ref()) {
            Ok(resolved) => {
                let result = match action {
                    ConnectorAction::Connect => self.connector.connect(&resolved),
                    ConnectorAction::Restart => self.connector.restart(&resolved),
                };
                match result {
                    Ok(report) => McpConnectionStatus {
                        state: McpConnectionState::Connected,
                        tool_count: report.tools.len(),
                        tools: report.tools,
                        last_error: None,
                        checked_at: Some(now_ms()),
                    },
                    Err(error) => McpConnectionStatus {
                        state: McpConnectionState::Failed,
                        tool_count: 0,
                        tools: Vec::new(),
                        last_error: Some(error.message().to_string()),
                        checked_at: Some(now_ms()),
                    },
                }
            }
            Err(error) => McpConnectionStatus {
                state: McpConnectionState::Failed,
                tool_count: 0,
                tools: Vec::new(),
                last_error: Some(error.message().to_string()),
                checked_at: Some(now_ms()),
            },
        };
        self.set_status(capability_id, status.clone());
        Ok(status)
    }

    /// 测试连接（不发起真实网络请求；使用注入的连接器）。失败原因落在状态里而不抛错。
    pub fn test_mcp_connection(&self, capability_id: &str) -> ServiceResult<McpConnectionStatus> {
        self.exercise_connection(capability_id, ConnectorAction::Connect)
    }

    /// 单服重启（调用连接器的 restart 并更新状态与工具数）。
    pub fn restart_mcp_server(&self, capability_id: &str) -> ServiceResult<McpConnectionStatus> {
        self.exercise_connection(capability_id, ConnectorAction::Restart)
    }

    /// 用当前草稿测试 MCP 连接，不落库、不改变已保存服务器状态。
    ///
    /// 校验失败返回 `Err`；连接失败如实落在返回状态的 `last_error` 中。
    pub fn test_mcp_draft(&self, draft: &McpServerDraft) -> ServiceResult<McpConnectionStatus> {
        let draft = Self::normalize_draft(draft.clone())?;
        let failed = |message: String| McpConnectionStatus {
            state: McpConnectionState::Failed,
            tool_count: 0,
            tools: Vec::new(),
            last_error: Some(message),
            checked_at: Some(now_ms()),
        };
        let status = match resolve_mcp_server(&draft, self.secrets.as_ref()) {
            Ok(resolved) => match self.connector.connect(&resolved) {
                Ok(report) => McpConnectionStatus {
                    state: McpConnectionState::Connected,
                    tool_count: report.tools.len(),
                    tools: report.tools,
                    last_error: None,
                    checked_at: Some(now_ms()),
                },
                Err(error) => failed(error.message().to_string()),
            },
            Err(error) => failed(error.message().to_string()),
        };
        Ok(status)
    }

    /// 某 MCP 服务器最近发现工具的两层权限记录（`workspace_id = None` 时工作区层为 Inherit）。
    pub fn mcp_tool_permissions(
        &self,
        capability_id: &str,
        workspace_id: Option<&str>,
    ) -> ServiceResult<Vec<ToolPermissionRecord>> {
        let workspace_id = non_empty_workspace(workspace_id)?;
        if let Some(workspace_id) = workspace_id {
            self.store.get_workspace(workspace_id)?;
        }
        let capability = self.store.get_capability(capability_id)?;
        if capability.kind != CapabilityKind::Mcp {
            return Err(ServiceError::not_found(format!("找不到连接器 {capability_id}")));
        }
        let status = self.status_for(capability_id);
        let overrides = self.store.list_mcp_tool_overrides(capability_id)?;
        let override_value = |scope: &Scope, tool_name: &str| -> Override {
            overrides
                .iter()
                .find(|record| &record.scope == scope && record.tool_name == tool_name)
                .map(|record| if record.enabled { Override::On } else { Override::Off })
                .unwrap_or(Override::Inherit)
        };
        let workspace_scope = workspace_id.map(|id| Scope::Workspace(id.to_string()));
        let mut out = Vec::new();
        for tool in &status.tools {
            let global_override = override_value(&Scope::Global, &tool.name);
            let workspace_override = workspace_scope
                .as_ref()
                .map(|scope| override_value(scope, &tool.name))
                .unwrap_or(Override::Inherit);
            let effective_enabled = match workspace_override {
                Override::On => true,
                Override::Off => false,
                Override::Inherit => match global_override {
                    Override::On => true,
                    Override::Off => false,
                    Override::Inherit => true,
                },
            };
            out.push(ToolPermissionRecord {
                tool_name: tool.name.clone(),
                description: tool.description.clone(),
                global_override,
                workspace_override,
                effective_enabled,
            });
        }
        Ok(out)
    }

    /// 设置/清除某 MCP 工具在指定层的显式开关（`None` 清除该层覆盖）。
    pub fn set_mcp_tool_enabled(
        &self,
        capability_id: &str,
        scope: &Scope,
        tool_name: &str,
        enabled: Option<bool>,
    ) -> ServiceResult<()> {
        let capability = self.store.get_capability(capability_id)?;
        if capability.kind != CapabilityKind::Mcp {
            return Err(ServiceError::not_found(format!("找不到连接器 {capability_id}")));
        }
        self.store.set_mcp_tool_override(scope, capability_id, tool_name, enabled)
    }

    /// 某 MCP 工具在指定上下文的最终开关：工作区显式 > 全局显式 > 默认启用。
    pub fn effective_mcp_tool_enabled(
        &self,
        capability_id: &str,
        tool_name: &str,
        workspace_id: Option<&str>,
    ) -> ServiceResult<bool> {
        let workspace_id = non_empty_workspace(workspace_id)?;
        self.store.effective_mcp_tool_enabled(capability_id, tool_name, workspace_id)
    }

    /// 技能页“显示插件/内置技能”偏好（默认 true）。
    pub fn show_plugin_skills(&self) -> bool {
        self.store
            .get_app_setting_optional(SHOW_PLUGIN_SKILLS_KEY)
            .ok()
            .flatten()
            .map(|setting| setting.value != "false")
            .unwrap_or(true)
    }

    /// 持久化“显示插件/内置技能”偏好。
    pub fn set_show_plugin_skills(&self, show: bool) -> ServiceResult<()> {
        self.store.set_app_setting(SHOW_PLUGIN_SKILLS_KEY, if show { "true" } else { "false" })?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // 分组与 scope
    // ------------------------------------------------------------------

    fn group_record_from(&self, group: Group) -> ServiceResult<GroupRecord> {
        let members = self
            .store
            .list_group_members(&group.id)?
            .into_iter()
            .map(|member| member.capability_id)
            .collect();
        let enabled = self
            .store
            .get_scope_override(&group.scope, OverrideTargetKind::Group, &group.id)?
            .map(|record| record.value == Override::On)
            .unwrap_or(false);
        Ok(GroupRecord { group, enabled, members })
    }

    /// 新建分组（全局或某工作区）。
    pub fn create_group(&self, name: &str, description: &str, scope: Scope) -> ServiceResult<GroupRecord> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ServiceError::invalid_input("组名不能为空"));
        }
        let group = self.store.create_group(name, description.trim(), scope)?;
        self.group_record_from(group)
    }

    /// 给分组改名（保留 scope、成员与启用状态）。
    pub fn rename_group(&self, group_id: &str, new_name: &str) -> ServiceResult<GroupRecord> {
        let new_name = new_name.trim();
        if new_name.is_empty() {
            return Err(ServiceError::invalid_input("组名不能为空"));
        }
        let mut group = self.store.get_group(group_id)?;
        group.name = new_name.to_string();
        let updated = self.store.update_group(&group)?;
        self.group_record_from(updated)
    }

    /// 删除分组。
    pub fn delete_group(&self, group_id: &str) -> ServiceResult<()> {
        self.store.delete_group(group_id)
    }

    /// 启用/停用分组（写入该组自身 scope 的 group override）。
    pub fn set_group_enabled(&self, group_id: &str, enabled: bool) -> ServiceResult<GroupRecord> {
        let group = self.store.get_group(group_id)?;
        self.store.set_group_enabled(group_id, enabled)?;
        self.group_record_from(group)
    }

    /// 批量设置组成员（本地勾选集 → store；移除未勾选、添加新勾选，成员可跨 Skill/MCP）。
    pub fn replace_group_members(&self, group_id: &str, capability_ids: &[Id]) -> ServiceResult<GroupRecord> {
        let group = self.store.get_group(group_id)?;
        let mut desired: BTreeSet<String> = BTreeSet::new();
        for capability_id in capability_ids {
            self.store.get_capability(capability_id)?;
            desired.insert(capability_id.clone());
        }
        let existing: BTreeSet<String> =
            self.store.list_group_members(group_id)?.into_iter().map(|member| member.capability_id).collect();
        for removed in existing.difference(&desired) {
            self.store.remove_group_member(group_id, removed)?;
        }
        for added in desired.difference(&existing) {
            self.store.add_group_member(group_id, added)?;
        }
        self.group_record_from(group)
    }

    /// `replace_group_members` 的别名。
    pub fn set_group_members(&self, group_id: &str, capability_ids: &[Id]) -> ServiceResult<GroupRecord> {
        self.replace_group_members(group_id, capability_ids)
    }

    /// 向组内添加单个成员。
    pub fn add_group_member(&self, group_id: &str, capability_id: &str) -> ServiceResult<GroupRecord> {
        self.store.add_group_member(group_id, capability_id)?;
        let group = self.store.get_group(group_id)?;
        self.group_record_from(group)
    }

    /// 从组内移除单个成员。
    pub fn remove_group_member(&self, group_id: &str, capability_id: &str) -> ServiceResult<GroupRecord> {
        self.store.remove_group_member(group_id, capability_id)?;
        let group = self.store.get_group(group_id)?;
        self.group_record_from(group)
    }

    /// 列出全部分组（所有作用域，含适用性过滤前的原始集合）。
    pub fn all_groups(&self) -> ServiceResult<Vec<GroupRecord>> {
        let mut out = Vec::new();
        for group in self.store.list_groups()? {
            out.push(self.group_record_from(group)?);
        }
        out.sort_by(|a, b| {
            scope_rank(&a.group.scope)
                .cmp(&scope_rank(&b.group.scope))
                .then_with(|| a.group.name.to_lowercase().cmp(&b.group.name.to_lowercase()))
                .then_with(|| a.group.id.cmp(&b.group.id))
        });
        Ok(out)
    }

    /// 列出当前工作区适用的分组（全局组 + 当前工作区组；None 仅全局组）。
    pub fn groups_for_workspace(&self, workspace_id: Option<&str>) -> ServiceResult<Vec<GroupRecord>> {
        let workspace_id = non_empty_workspace(workspace_id)?;
        if let Some(workspace_id) = workspace_id {
            self.store.get_workspace(workspace_id)?;
        }
        let mut out = Vec::new();
        for group in self.store.list_groups()? {
            if scope_applies(&group.scope, workspace_id) {
                out.push(self.group_record_from(group)?);
            }
        }
        out.sort_by(|a, b| {
            scope_rank(&a.group.scope)
                .cmp(&scope_rank(&b.group.scope))
                .then_with(|| a.group.name.to_lowercase().cmp(&b.group.name.to_lowercase()))
                .then_with(|| a.group.id.cmp(&b.group.id))
        });
        Ok(out)
    }

    // ------------------------------------------------------------------
    // 生效判定
    // ------------------------------------------------------------------

    /// 返回与 just-store 纯函数完全一致的生效判定，并附带中文来源说明。
    pub fn effective_resolution(
        &self,
        capability_id: &str,
        workspace_id: Option<&str>,
    ) -> ServiceResult<EffectiveResolution> {
        let workspace_id = non_empty_workspace(workspace_id)?;
        let evaluation = self.store.evaluate_override(capability_id, workspace_id)?;
        Ok(EffectiveResolution::from_evaluation(evaluation))
    }

    /// [`Self::effective_resolution`] 的别名（与 store 的 resolve_effective 对应）。
    pub fn resolve_effective(
        &self,
        capability_id: &str,
        workspace_id: Option<&str>,
    ) -> ServiceResult<EffectiveResolution> {
        self.effective_resolution(capability_id, workspace_id)
    }

    /// 在指定 scope 层设置单品的显式开关：`Some(true)` = On，`Some(false)` = Off，`None` = 清除（继承）。
    pub fn set_capability_enabled_at(
        &self,
        capability_id: &str,
        scope: &Scope,
        enabled: Option<bool>,
    ) -> ServiceResult<()> {
        match enabled {
            None => {
                if self
                    .store
                    .get_scope_override(scope, OverrideTargetKind::Capability, capability_id)?
                    .is_some()
                {
                    self.store.clear_scope_override(scope, OverrideTargetKind::Capability, capability_id)?;
                }
                Ok(())
            }
            Some(enabled) => {
                self.store.set_capability_override(
                    scope,
                    capability_id,
                    if enabled { Override::On } else { Override::Off },
                )?;
                Ok(())
            }
        }
    }

    /// 在当前上下文设置开关并返回最新生效判定。
    ///
    /// `workspace_id = Some(ws)` 写工作区层；None 写全局层。`None` 值表示清除该层显式覆盖。
    pub fn set_capability_enabled(
        &self,
        capability_id: &str,
        workspace_id: Option<&str>,
        enabled: Option<bool>,
    ) -> ServiceResult<EffectiveResolution> {
        let workspace_id = non_empty_workspace(workspace_id)?;
        let scope = match workspace_id {
            Some(workspace_id) => Scope::Workspace(workspace_id.to_string()),
            None => Scope::Global,
        };
        self.set_capability_enabled_at(capability_id, &scope, enabled)?;
        self.effective_resolution(capability_id, workspace_id)
    }

    /// 读取某层显式覆盖（无则 Inherit）。
    pub fn explicit_override(&self, capability_id: &str, scope: &Scope) -> ServiceResult<Override> {
        Ok(self
            .store
            .get_scope_override(scope, OverrideTargetKind::Capability, capability_id)?
            .map(|record| record.value)
            .unwrap_or(Override::Inherit))
    }

    // ------------------------------------------------------------------
    // 快照
    // ------------------------------------------------------------------

    /// 清理孤儿 Skill capability（来源文件已不存在、不在任何已配置技能根下、或所属工作区已删除），
    /// 连同其 scope override 与组成员引用一并删除。
    pub fn prune_orphan_skill_capabilities(&self) -> ServiceResult<usize> {
        let workspaces = self.store.list_workspaces()?;
        let workspace_ids: BTreeSet<String> =
            workspaces.iter().map(|workspace| workspace.id.clone()).collect();
        let mut global_roots: Vec<PathBuf> = vec![absolute_path_buf(self.skill_catalog.library_root())];
        global_roots
            .extend(self.skill_catalog.external_roots().iter().map(|(root, _)| absolute_path_buf(root)));
        let (custom_global, _, _) = self.custom_roots_with_diagnostics(None);
        global_roots.extend(custom_global.into_iter().map(|root| absolute_path_buf(&root)));
        let mut workspace_roots: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for workspace in &workspaces {
            let base = PathBuf::from(&workspace.path);
            let mut roots = vec![base.join(".agents").join("skills"), base.join(".pi").join("skills")];
            roots.extend(self.skill_catalog.ancestor_agent_roots(&base));
            let (_, custom_workspace, _) = self.custom_roots_with_diagnostics(Some(&workspace.id));
            roots.extend(custom_workspace);
            workspace_roots
                .insert(workspace.id.clone(), roots.iter().map(|root| absolute_path_buf(root)).collect());
        }
        let mut removed = 0usize;
        for capability in self.store.list_capabilities_by_kind(CapabilityKind::Skill)? {
            let source = PathBuf::from(&capability.source_path);
            let orphan = if capability.source_path.trim().is_empty() || !source.exists() {
                true
            } else if let Some((_, workspace_id)) = capability.name.rsplit_once('@') {
                if !workspace_ids.contains(workspace_id) {
                    true
                } else {
                    let roots = workspace_roots.get(workspace_id).map(Vec::as_slice).unwrap_or(&[]);
                    !roots.iter().any(|root| path_within(&source, root))
                }
            } else {
                !global_roots.iter().any(|root| path_within(&source, root))
            };
            if orphan && self.store.delete_capability(&capability.id).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// 重扫全局与所有工作区（启动后台扫描 / 文件监听触发）；返回工作区数量。
    pub fn refresh_all(&self) -> ServiceResult<usize> {
        self.discover_skills(None)?;
        let workspaces = self.store.list_workspaces()?;
        for workspace in &workspaces {
            self.discover_skills(Some(&workspace.id))?;
        }
        Ok(workspaces.len())
    }

    /// 需要监听的技能根（库、默认全局根、自定义根、受信任工作区的项目/祖先根）。
    pub fn watched_skill_roots(&self) -> ServiceResult<Vec<PathBuf>> {
        let mut roots: Vec<PathBuf> = vec![self.skill_catalog.library_root().to_path_buf()];
        roots.extend(self.skill_catalog.external_roots().iter().map(|(root, _)| root.clone()));
        let (global_custom, _, _) = self.custom_roots_with_diagnostics(None);
        roots.extend(global_custom);
        for workspace in self.store.list_workspaces()? {
            let (_, workspace_custom, _) = self.custom_roots_with_diagnostics(Some(&workspace.id));
            roots.extend(workspace_custom);
            if workspace.trusted {
                let base = PathBuf::from(&workspace.path);
                roots.push(base.join(".agents").join("skills"));
                roots.push(base.join(".pi").join("skills"));
                roots.extend(self.skill_catalog.ancestor_agent_roots(&base));
            }
        }
        let mut deduped: Vec<PathBuf> = Vec::new();
        for root in roots {
            if !deduped.iter().any(|existing| same_root(existing, &root)) {
                deduped.push(root);
            }
        }
        Ok(deduped)
    }

    /// 计算某工作区（或仅全局）的完整目录快照：Skill 发现 + MCP 配置 + 生效判定。
    ///
    /// MCP 列表聚合所有作用域（不按工作区筛选）；`all_items` 包含全部工作区/全局能力，
    /// `all_groups` 包含全部作用域分组，供跨工作区分组与成员显示。
    pub fn snapshot(&self, workspace_id: Option<&str>) -> ServiceResult<CatalogSnapshot> {
        self.snapshot_inner(workspace_id, true)
    }

    fn snapshot_inner(
        &self,
        workspace_id: Option<&str>,
        include_all: bool,
    ) -> ServiceResult<CatalogSnapshot> {
        let workspace_id = non_empty_workspace(workspace_id)?;
        let workspace = self.workspace_for(workspace_id)?;
        let mut diagnostics: Vec<CatalogDiagnostic> = Vec::new();
        let mut items: Vec<CatalogItem> = Vec::new();
        let (global_roots, workspace_roots, root_diagnostics) =
            self.custom_roots_with_diagnostics(workspace_id);
        diagnostics.extend(root_diagnostics);
        let discovery =
            self.skill_catalog.discover_with_roots(workspace.as_ref(), &global_roots, &workspace_roots);
        diagnostics.extend(discovery.diagnostics.iter().map(skill_diagnostic_to_catalog));
        let global_names: BTreeSet<String> = discovery
            .skills
            .iter()
            .filter(|entry| matches!(entry.scope, Scope::Global))
            .map(|entry| entry.name.clone())
            .collect();
        let workspace_names: BTreeSet<String> = discovery
            .skills
            .iter()
            .filter(|entry| matches!(entry.scope, Scope::Workspace(_)))
            .map(|entry| entry.name.clone())
            .collect();
        for entry in &discovery.skills {
            let capability = self.sync_skill_capability(entry)?;
            let effective = self.effective_resolution(&capability.id, workspace_id)?;
            let content = match entry.read_full_text() {
                Ok(text) => Some(text),
                Err(error) => {
                    diagnostics.push(CatalogDiagnostic {
                        area: DiagnosticArea::Skill,
                        code: "io".to_string(),
                        path: Some(entry.entry_path.clone()),
                        message: error.message().to_string(),
                    });
                    None
                }
            };
            let overrides_global =
                matches!(entry.scope, Scope::Workspace(_)) && global_names.contains(&entry.name);
            let overridden_by_workspace =
                matches!(entry.scope, Scope::Global) && workspace_names.contains(&entry.name);
            items.push(CatalogItem {
                id: capability.id.clone(),
                kind: CapabilityKind::Skill,
                name: entry.name.clone(),
                description: entry.description.clone(),
                version: entry.version.clone(),
                scope: entry.scope.clone(),
                location: entry.location.into(),
                source_path: entry.entry_path.to_string_lossy().to_string(),
                source_label: entry.location.label_zh().to_string(),
                groups: group_tags(&effective),
                effective,
                skill: Some(entry.clone()),
                skill_content: content,
                mcp: None,
                overrides_global,
                overridden_by_workspace,
                tool_permissions: Vec::new(),
            });
        }
        // 先同步完再清理来源已不存在的孤儿 capability。
        self.prune_orphan_skill_capabilities()?;
        let (mcp_records, mcp_diagnostics) = self.load_stored_mcp_all()?;
        diagnostics.extend(mcp_diagnostics);
        for record in mcp_records {
            let effective = self.effective_resolution(&record.id, workspace_id)?;
            let status = self.status_for(&record.id);
            let tool_permissions = self.mcp_tool_permissions(&record.id, workspace_id)?;
            let location = match &record.scope {
                Scope::Global => CatalogLocation::McpGlobal,
                Scope::Workspace(_) => CatalogLocation::McpWorkspace,
            };
            let name = record.draft.name.clone();
            let description = record.draft.description.clone();
            let scope = record.scope.clone();
            items.push(CatalogItem {
                id: record.id.clone(),
                kind: CapabilityKind::Mcp,
                name,
                description,
                version: None,
                scope,
                location,
                source_path: String::new(),
                source_label: location.label_zh().to_string(),
                groups: group_tags(&effective),
                effective,
                skill: None,
                skill_content: None,
                mcp: Some(McpServerRecord {
                    id: record.id,
                    scope: record.scope,
                    draft: record.draft,
                    status,
                }),
                overrides_global: false,
                overridden_by_workspace: false,
                tool_permissions,
            });
        }
        items.sort_by(catalog_item_order);
        let groups = self.groups_for_workspace(workspace_id)?;
        let all_groups = self.all_groups()?;
        let mut all_items = if include_all {
            let mut merged = items.clone();
            let mut seen: BTreeSet<String> = merged.iter().map(|item| item.id.clone()).collect();
            for workspace in self.store.list_workspaces()? {
                if workspace_id == Some(workspace.id.as_str()) {
                    continue;
                }
                let other = self.snapshot_inner(Some(&workspace.id), false)?;
                for item in other.items {
                    if item.kind == CapabilityKind::Skill && seen.insert(item.id.clone()) {
                        merged.push(item);
                    }
                }
            }
            if workspace_id.is_some() {
                let global = self.snapshot_inner(None, false)?;
                for item in global.items {
                    if item.kind == CapabilityKind::Skill && seen.insert(item.id.clone()) {
                        merged.push(item);
                    }
                }
            }
            merged.sort_by(catalog_item_order);
            merged
        } else {
            Vec::new()
        };
        if !include_all {
            all_items.clear();
        }
        Ok(CatalogSnapshot {
            workspace_id: workspace.as_ref().map(|item| item.id.clone()),
            workspace_name: workspace.as_ref().map(|item| item.display_name.clone()),
            workspace_trusted: workspace.as_ref().map(|item| item.trusted).unwrap_or(false),
            workspace_path: workspace.as_ref().map(|item| item.path.clone()),
            items,
            groups,
            diagnostics,
            custom_global_roots: global_roots.iter().map(|path| path.to_string_lossy().to_string()).collect(),
            custom_workspace_roots: workspace_roots
                .iter()
                .map(|path| path.to_string_lossy().to_string())
                .collect(),
            refreshed_at: Some(now_ms()),
            all_items,
            all_groups,
            show_plugin_skills: self.show_plugin_skills(),
        })
    }

    // ------------------------------------------------------------------
    // 运行时绑定（契约 §5.2：只返回 effective 启用且胜出的项）
    // ------------------------------------------------------------------

    /// 有效且胜出的技能（工作区同名覆盖全局；禁用项不返回）。供 just-runtime 生成启动参数与 `/` 技能命令。
    pub fn runtime_skill_bindings(
        &self,
        workspace_id: Option<&str>,
    ) -> ServiceResult<Vec<RuntimeSkillBinding>> {
        let snapshot = self.snapshot(workspace_id)?;
        let mut winners: std::collections::BTreeMap<String, &CatalogItem> = std::collections::BTreeMap::new();
        for item in snapshot.items.iter().filter(|item| item.kind == CapabilityKind::Skill) {
            let replace = match winners.get(&item.name) {
                None => true,
                Some(existing) => {
                    matches!(existing.scope, Scope::Global) && matches!(item.scope, Scope::Workspace(_))
                }
            };
            if replace {
                winners.insert(item.name.clone(), item);
            }
        }
        let mut out = Vec::new();
        for item in winners.values() {
            if !item.effective.enabled() {
                continue;
            }
            let Some(skill) = &item.skill else {
                continue;
            };
            let entry_path =
                std::path::absolute(&skill.entry_path).unwrap_or_else(|_| skill.entry_path.clone());
            out.push(RuntimeSkillBinding {
                name: skill.name.clone(),
                description: skill.description.clone(),
                entry_path,
                model_invocable: skill.model_invocable,
                user_invocable: skill.user_invocable,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// 有效且胜出的 MCP 服务器（工作区按归一化名覆盖全局；config 由 to_pi_json 生成并保留 $VAR）。
    pub fn runtime_mcp_servers(&self, workspace_id: Option<&str>) -> ServiceResult<Vec<RuntimeMcpBinding>> {
        let snapshot = self.snapshot(workspace_id)?;
        let mut winners: std::collections::BTreeMap<String, &CatalogItem> = std::collections::BTreeMap::new();
        for item in snapshot
            .items
            .iter()
            .filter(|item| item.kind == CapabilityKind::Mcp && scope_applies(&item.scope, workspace_id))
        {
            let Some(mcp) = &item.mcp else {
                continue;
            };
            let normalized = normalized_server_name(&mcp.draft.name);
            let replace = match winners.get(&normalized) {
                None => true,
                Some(existing) => {
                    matches!(existing.scope, Scope::Global) && matches!(item.scope, Scope::Workspace(_))
                }
            };
            if replace {
                winners.insert(normalized, item);
            }
        }
        let mut out = Vec::new();
        for (name, item) in winners {
            if !item.effective.enabled() {
                continue;
            }
            let Some(mcp) = &item.mcp else {
                continue;
            };
            out.push(RuntimeMcpBinding { name, config: mcp.draft.to_pi_json() });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// 带工具权限的运行时 MCP 绑定：被两层规则禁用的工具从 `allowed_tools` 中剔除。
    ///
    /// `allowed_tools` 为 `None` 表示服务器尚未发现任何工具（无工具清单可过滤）。
    pub fn runtime_mcp_tool_bindings(
        &self,
        workspace_id: Option<&str>,
    ) -> ServiceResult<Vec<RuntimeMcpToolBinding>> {
        let snapshot = self.snapshot(workspace_id)?;
        let mut winners: std::collections::BTreeMap<String, &CatalogItem> = std::collections::BTreeMap::new();
        for item in snapshot
            .items
            .iter()
            .filter(|item| item.kind == CapabilityKind::Mcp && scope_applies(&item.scope, workspace_id))
        {
            let Some(mcp) = &item.mcp else {
                continue;
            };
            let normalized = normalized_server_name(&mcp.draft.name);
            let replace = match winners.get(&normalized) {
                None => true,
                Some(existing) => {
                    matches!(existing.scope, Scope::Global) && matches!(item.scope, Scope::Workspace(_))
                }
            };
            if replace {
                winners.insert(normalized, item);
            }
        }
        let mut out = Vec::new();
        for (name, item) in winners {
            if !item.effective.enabled() {
                continue;
            }
            let Some(mcp) = &item.mcp else {
                continue;
            };
            let status = self.status_for(&item.id);
            let mut allowed_tools = Vec::new();
            let mut disabled_tools = Vec::new();
            for tool in &status.tools {
                if self.store.effective_mcp_tool_enabled(&item.id, &tool.name, workspace_id)? {
                    allowed_tools.push(tool.name.clone());
                } else {
                    disabled_tools.push(tool.name.clone());
                }
            }
            out.push(RuntimeMcpToolBinding {
                name,
                config: mcp.draft.to_pi_json(),
                allowed_tools: if status.tools.is_empty() { None } else { Some(allowed_tools) },
                disabled_tools,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }
}
