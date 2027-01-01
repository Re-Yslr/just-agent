//! 首次迁移：把 pi 当前默认加载的技能与 MCP 配置列出，并按用户选择迁移为 Just 全局启用。
//!
//! 纯逻辑分为：扫描来源（[`PiMigrationSources`]）→ 生成计划（[`plan_pi_migration_from_sources`]）→
//! 应用计划（[`Catalog::apply_pi_migration`]）。迁移不删除也不改写任何 pi 原文件。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use just_contracts::{CapabilityKind, Override, Scope, ServiceError, ServiceResult, Workspace};
use serde_json::Value;

use crate::catalog::{CATALOG_MIGRATED_KEY, Catalog};
use crate::mcp::{
    HttpServerConfig, McpServerDraft, McpTransport, OAuthConfig, ProviderAuthConfig, StdioServerConfig,
    normalized_server_name, validate_server_name,
};
use crate::skill::{SkillCatalog, SkillLocation, pi_agent_dir, user_home_dir};

/// 一个待迁移的技能。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiMigrationSkill {
    /// 稳定选择 id（`skill:<entry_path>`）。
    pub id: String,
    /// 技能名。
    pub name: String,
    /// 技能描述。
    pub description: String,
    /// 版本（可选）。
    pub version: Option<String>,
    /// `SKILL.md` 或独立 Markdown 的绝对路径。
    pub entry_path: PathBuf,
    /// 来源中文标签。
    pub source_label: String,
    /// 所属工作区（项目来源）；None 为全局。
    pub workspace_id: Option<String>,
    /// 在 Just store 中登记的 capability 键（全局 `name`；工作区 `name@workspace_id`）。
    pub capability_key: String,
    /// 是否允许模型自动调用。
    pub model_invocable: bool,
    /// 是否允许用户显式调用。
    pub user_invocable: bool,
}

/// 一个待导入的 MCP 服务器（来自 pi `mcp.json`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiMigrationMcp {
    /// 稳定选择 id（`mcp:<scope>:<normalized name>`）。
    pub id: String,
    /// 服务器名（pi mcp.json 中的键）。
    pub name: String,
    /// 描述。
    pub description: String,
    /// 已校验的 Just 草稿（保留 `$VAR` 引用）。
    pub draft: McpServerDraft,
    /// 来源文件路径。
    pub source_path: PathBuf,
    /// 导入作用域：项目 `.pi/mcp.json` 为对应工作区；用户级 `mcp.json` 为全局。
    pub workspace_id: Option<String>,
    /// pi 中是否启用（`enabled: false` 时为 false，仅作展示）。
    pub enabled_in_pi: bool,
    /// 来源中文标签。
    pub source_label: String,
}

/// 迁移计划（纯数据，供向导 UI 列出来源与勾选）。
#[derive(Debug, Clone, Default)]
pub struct PiMigrationPlan {
    /// 扫描到的全局技能根（用于在 UI 列出来源）。
    pub global_skill_roots: Vec<String>,
    /// 待迁移技能。
    pub skills: Vec<PiMigrationSkill>,
    /// 待导入 MCP 服务器。
    pub mcp_servers: Vec<PiMigrationMcp>,
    /// 读取/解析 pi 配置时的诊断（中文；不影响其他条目）。
    pub diagnostics: Vec<String>,
}

impl PiMigrationPlan {
    /// 是否没有任何可迁移条目。
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty() && self.mcp_servers.is_empty()
    }

    /// 默认勾选全部可迁移技能与 pi 中启用的 MCP（导入即全局启用）；pi 中 `enabled: false`
    /// 的 MCP 仍列出，但默认不勾选。
    pub fn default_selection(&self) -> Vec<String> {
        self.skills
            .iter()
            .map(|skill| skill.id.clone())
            .chain(self.mcp_servers.iter().filter(|mcp| mcp.enabled_in_pi).map(|mcp| mcp.id.clone()))
            .collect()
    }
}

/// 迁移应用结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PiMigrationReport {
    /// 已写全局显式 On 的技能名。
    pub skills_enabled: Vec<String>,
    /// 新导入并全局启用的 MCP 服务器名。
    pub mcp_imported: Vec<String>,
    /// Just 中已存在同名 MCP：未覆盖配置，仅写全局显式 On。
    pub mcp_enabled_existing: Vec<String>,
    /// 单项失败原因（中文）。
    pub errors: Vec<String>,
}

/// 迁移来源根。
#[derive(Debug, Clone, Default)]
pub struct PiMigrationSources {
    /// 全局技能根（路径 + 中文来源标签）。
    pub global_skill_roots: Vec<(PathBuf, String)>,
    /// pi 用户级 `mcp.json`（`~/.pi/agent/mcp.json` 或 `PI_CODING_AGENT_DIR/mcp.json`）。
    pub global_mcp_json: Option<PathBuf>,
    /// 受信任工作区（仅扫描 `.pi/skills` / `.agents/skills` 与 `.pi/mcp.json`）。
    pub workspaces: Vec<Workspace>,
}

impl PiMigrationSources {
    /// 按当前环境与受信任工作区构建默认来源。
    pub fn from_environment_and_workspaces(workspaces: &[Workspace]) -> Self {
        let mut sources = Self::default();
        if let Some(pi_dir) = pi_agent_dir() {
            sources.global_skill_roots.push((pi_dir.join("skills"), "pi 全局技能".to_string()));
            sources.global_mcp_json = Some(pi_dir.join("mcp.json"));
        }
        if let Some(home) = user_home_dir() {
            sources.global_skill_roots.push((home.join(".agents").join("skills"), "用户级技能".to_string()));
        }
        sources.workspaces = workspaces.iter().filter(|workspace| workspace.trusted).cloned().collect();
        sources
    }
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn path_starts_with(path: &Path, root: &Path) -> bool {
    let path_text = absolute(path).to_string_lossy().replace('/', "\\").to_lowercase();
    let root_text = absolute(root).to_string_lossy().replace('/', "\\").to_lowercase();
    let root_text = root_text.trim_end_matches('\\').to_string();
    path_text == root_text || path_text.starts_with(&format!("{root_text}\\"))
}

/// 扫描来源并生成迁移计划（只读文件与扫描技能根；不写数据库、不改 pi 文件）。
pub fn plan_pi_migration_from_sources(sources: &PiMigrationSources) -> PiMigrationPlan {
    let mut plan = PiMigrationPlan::default();
    let catalog = SkillCatalog::empty();
    let global_paths: Vec<PathBuf> =
        sources.global_skill_roots.iter().map(|(path, _)| path.clone()).collect();
    for (path, _) in &sources.global_skill_roots {
        plan.global_skill_roots.push(path.to_string_lossy().to_string());
    }
    let discovery = catalog.discover_with_roots(None, &global_paths, &[]);
    let mut global_seen: BTreeSet<String> = BTreeSet::new();
    for entry in discovery.skills.iter().filter(|entry| matches!(entry.scope, Scope::Global)) {
        let label = sources
            .global_skill_roots
            .iter()
            .find(|(root, _)| path_starts_with(&entry.entry_path, root))
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| "pi 全局技能".to_string());
        if !global_seen.insert(entry.name.clone()) {
            continue;
        }
        plan.skills.push(PiMigrationSkill {
            id: format!("skill:{}", entry.entry_path.to_string_lossy()),
            name: entry.name.clone(),
            description: entry.description.clone(),
            version: entry.version.clone(),
            entry_path: absolute(&entry.entry_path),
            source_label: label,
            workspace_id: None,
            capability_key: entry.capability_key(),
            model_invocable: entry.model_invocable,
            user_invocable: entry.user_invocable,
        });
    }
    for workspace in &sources.workspaces {
        if !workspace.trusted {
            continue;
        }
        let discovery = catalog.discover_with_roots(Some(workspace), &[], &[]);
        let mut project_seen: BTreeSet<String> = BTreeSet::new();
        for entry in discovery.skills.iter().filter(|entry| {
            matches!(entry.location, SkillLocation::ProjectAgents | SkillLocation::ProjectPi)
                && matches!(entry.scope, Scope::Workspace(_))
        }) {
            if !project_seen.insert(entry.name.clone()) {
                continue;
            }
            let relative =
                if entry.location == SkillLocation::ProjectPi { ".pi/skills" } else { ".agents/skills" };
            plan.skills.push(PiMigrationSkill {
                id: format!("skill:{}", entry.entry_path.to_string_lossy()),
                name: entry.name.clone(),
                description: entry.description.clone(),
                version: entry.version.clone(),
                entry_path: absolute(&entry.entry_path),
                source_label: format!("项目「{}」的 {relative}", workspace.display_name),
                workspace_id: Some(workspace.id.clone()),
                capability_key: entry.capability_key(),
                model_invocable: entry.model_invocable,
                user_invocable: entry.user_invocable,
            });
        }
    }
    if let Some(path) = &sources.global_mcp_json {
        parse_pi_mcp_file(path, None, "pi 用户级连接器配置", &mut plan);
    }
    for workspace in &sources.workspaces {
        if !workspace.trusted {
            continue;
        }
        let path = PathBuf::from(&workspace.path).join(".pi").join("mcp.json");
        let label = format!("项目「{}」的连接器配置", workspace.display_name);
        parse_pi_mcp_file(&path, Some(workspace), &label, &mut plan);
    }
    plan
}

fn parse_pi_mcp_file(path: &Path, workspace: Option<&Workspace>, label: &str, plan: &mut PiMigrationPlan) {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            plan.diagnostics.push(format!("无法读取 {}：{error}", path.display()));
            return;
        }
    };
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            plan.diagnostics.push(format!("{} 不是有效的数据格式：{error}", path.display()));
            return;
        }
    };
    let Some(servers) = value.get("mcpServers").and_then(Value::as_object) else {
        plan.diagnostics.push(format!("{} 缺少服务器列表（mcpServers 字段）", path.display()));
        return;
    };
    for (raw_name, spec) in servers {
        match parse_pi_mcp_entry(raw_name, spec, workspace) {
            Ok(Some(candidate)) => {
                let scope_key = workspace.map(|ws| ws.id.as_str()).unwrap_or("global");
                let id = format!("mcp:{scope_key}:{}", normalized_server_name(&candidate.name));
                plan.mcp_servers.push(PiMigrationMcp {
                    id,
                    name: candidate.name,
                    description: candidate.description,
                    draft: candidate.draft,
                    source_path: path.to_path_buf(),
                    workspace_id: workspace.map(|ws| ws.id.clone()),
                    enabled_in_pi: candidate.enabled_in_pi,
                    source_label: label.to_string(),
                });
            }
            Ok(None) => {}
            Err(message) => plan.diagnostics.push(format!("{raw_name}：{message}（{}）", path.display())),
        }
    }
}

struct ParsedEntry {
    name: String,
    description: String,
    draft: McpServerDraft,
    enabled_in_pi: bool,
}

fn string_map(
    value: Option<&Value>,
    label: &str,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let Some(value) = value else {
        return Ok(std::collections::BTreeMap::new());
    };
    if value.is_null() {
        return Ok(std::collections::BTreeMap::new());
    }
    let Some(object) = value.as_object() else {
        return Err(format!("{label} 必须是字符串键值对象"));
    };
    let mut out = std::collections::BTreeMap::new();
    for (key, raw) in object {
        let Some(text) = raw.as_str() else {
            return Err(format!("{label} 的值必须是字符串（{key}）"));
        };
        out.insert(key.clone(), text.to_string());
    }
    Ok(out)
}

fn parse_pi_mcp_entry(
    raw_name: &str,
    spec: &Value,
    _workspace: Option<&Workspace>,
) -> Result<Option<ParsedEntry>, String> {
    let name = raw_name.trim().to_string();
    validate_server_name(&name).map_err(|error| error.message().to_string())?;
    let Some(object) = spec.as_object() else {
        return Err("配置必须是对象".to_string());
    };
    let enabled_in_pi = object.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let description = object.get("description").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if let Some(command) =
        object.get("command").and_then(Value::as_str).filter(|text| !text.trim().is_empty())
    {
        let args = match object.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => {
                let mut args = Vec::new();
                for item in items {
                    let Some(text) = item.as_str() else {
                        return Err("args 必须是字符串数组".to_string());
                    };
                    args.push(text.to_string());
                }
                args
            }
            Some(_) => return Err("args 必须是字符串数组".to_string()),
        };
        let env = string_map(object.get("env"), "env")?;
        let cwd = match object.get("cwd") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if !text.trim().is_empty() => Some(text.clone()),
            Some(Value::String(_)) => None,
            Some(_) => return Err("cwd 必须是字符串".to_string()),
        };
        let draft = McpServerDraft {
            name,
            description,
            transport: McpTransport::Stdio(StdioServerConfig {
                command: command.to_string(),
                args,
                env,
                cwd,
            }),
        };
        draft.validate().map_err(|error| error.message().to_string())?;
        return Ok(Some(ParsedEntry {
            name: draft.name.clone(),
            description: draft.description.clone(),
            draft,
            enabled_in_pi,
        }));
    }
    if let Some(url) = object.get("url").and_then(Value::as_str).filter(|text| !text.trim().is_empty()) {
        let headers = string_map(object.get("headers"), "headers")?;
        let oauth = match object.get("oauth") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                serde_json::from_value::<OAuthConfig>(value.clone())
                    .map_err(|error| format!("授权配置格式无效：{error}"))?,
            ),
        };
        let auth = match object.get("auth") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let provider = value.get("provider").and_then(Value::as_str).unwrap_or("").trim().to_string();
                if provider.is_empty() {
                    return Err("auth.provider 不能为空".to_string());
                }
                Some(ProviderAuthConfig { provider })
            }
        };
        let draft = McpServerDraft {
            name,
            description,
            transport: McpTransport::Http(HttpServerConfig { url: url.to_string(), headers, oauth, auth }),
        };
        draft.validate().map_err(|error| error.message().to_string())?;
        return Ok(Some(ParsedEntry {
            name: draft.name.clone(),
            description: draft.description.clone(),
            draft,
            enabled_in_pi,
        }));
    }
    // 只有 enabled/exposure/toolExposure 的项目覆盖条目：不是独立服务器，跳过。
    Ok(None)
}

impl Catalog {
    /// 首次迁移向导是否已完成（`just-agent.catalog.migrated` 存在）。
    pub fn migration_completed(&self) -> ServiceResult<bool> {
        Ok(self.store.get_app_setting_optional(CATALOG_MIGRATED_KEY)?.is_some())
    }

    /// 标记迁移向导已完成（应用或跳过都写；取消不写）。
    pub fn mark_migration_completed(&self) -> ServiceResult<()> {
        let now = SystemTimeNow::now_ms();
        let value = serde_json::json!({ "completed_at": now, "version": 1 }).to_string();
        self.store.set_app_setting(CATALOG_MIGRATED_KEY, &value)?;
        Ok(())
    }

    /// 当前环境的迁移来源（pi 全局根 + pi mcp.json + 受信任工作区）。
    pub fn catalog_migration_sources(&self) -> ServiceResult<PiMigrationSources> {
        let workspaces = self.store.list_workspaces()?;
        Ok(PiMigrationSources::from_environment_and_workspaces(&workspaces))
    }

    /// 扫描 pi 当前默认加载的技能与 MCP 配置，生成待迁移清单（只读）。
    pub fn plan_pi_migration(&self) -> ServiceResult<PiMigrationPlan> {
        let sources = self.catalog_migration_sources()?;
        Ok(plan_pi_migration_from_sources(&sources))
    }

    /// 跳过迁移（不再提示），不修改任何技能/MCP 配置。
    pub fn skip_pi_migration(&self) -> ServiceResult<()> {
        self.mark_migration_completed()
    }

    fn upsert_migration_skill(&self, skill: &PiMigrationSkill) -> ServiceResult<just_contracts::Capability> {
        let source_path = skill.entry_path.to_string_lossy().to_string();
        let existing = self.store.list_capabilities_by_kind(CapabilityKind::Skill)?;
        if let Some(mut capability) = existing.into_iter().find(|item| item.name == skill.capability_key) {
            if capability.description != skill.description
                || capability.source_path != source_path
                || capability.version != skill.version
            {
                capability.description = skill.description.clone();
                capability.source_path = source_path;
                capability.version = skill.version.clone();
                return self.store.update_capability(&capability);
            }
            return Ok(capability);
        }
        self.store.create_capability(
            CapabilityKind::Skill,
            &skill.capability_key,
            &skill.description,
            &source_path,
            skill.version.as_deref(),
        )
    }

    /// 应用迁移：为选中的技能 upsert capability 并写全局显式 On；为选中的 MCP 导入 Just 目录（保留 `$VAR`）
    /// 并写全局显式 On。不删除也不修改 pi 原文件。完成后写入迁移标志。
    pub fn apply_pi_migration(
        &self,
        plan: &PiMigrationPlan,
        selected_ids: &[String],
    ) -> ServiceResult<PiMigrationReport> {
        let selected: BTreeSet<&str> = selected_ids.iter().map(String::as_str).collect();
        let mut report = PiMigrationReport::default();
        for skill in &plan.skills {
            if !selected.contains(skill.id.as_str()) {
                continue;
            }
            match self.upsert_migration_skill(skill) {
                Ok(capability) => {
                    match self.store.set_capability_override(&Scope::Global, &capability.id, Override::On) {
                        Ok(_) => report.skills_enabled.push(skill.name.clone()),
                        Err(error) => report.errors.push(format!("技能 {}：{}", skill.name, error.message())),
                    }
                }
                Err(error) => report.errors.push(format!("技能 {}：{}", skill.name, error.message())),
            }
        }
        for mcp in &plan.mcp_servers {
            if !selected.contains(mcp.id.as_str()) {
                continue;
            }
            match self.add_mcp_server(mcp.workspace_id.as_deref(), mcp.draft.clone()) {
                Ok(record) => {
                    let _ = self.store.set_capability_override(&Scope::Global, &record.id, Override::On);
                    report.mcp_imported.push(record.draft.name.clone());
                }
                Err(ServiceError::Conflict { .. }) => {
                    let expected_scope = match &mcp.workspace_id {
                        Some(id) => Scope::Workspace(id.clone()),
                        None => Scope::Global,
                    };
                    let normalized = normalized_server_name(&mcp.name);
                    let existing =
                        self.list_mcp_servers(mcp.workspace_id.as_deref()).ok().and_then(|records| {
                            records.into_iter().find(|record| {
                                record.scope == expected_scope
                                    && normalized_server_name(&record.draft.name) == normalized
                            })
                        });
                    match existing {
                        Some(record) => {
                            let _ =
                                self.store.set_capability_override(&Scope::Global, &record.id, Override::On);
                            report.mcp_enabled_existing.push(record.draft.name.clone());
                        }
                        None => {
                            report.errors.push(format!("连接器 {}：Just 中已有同名配置但无法定位", mcp.name))
                        }
                    }
                }
                Err(error) => report.errors.push(format!("MCP {}：{}", mcp.name, error.message())),
            }
        }
        self.mark_migration_completed()?;
        Ok(report)
    }
}

struct SystemTimeNow;

impl SystemTimeNow {
    fn now_ms() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }
}
