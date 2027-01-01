//! # just-catalog
//!
//! Just Agent 的 Skill / MCP 目录、分组、作用域规则封装与会话 overlay（JA-06）。
//!
//! - [`skill::SkillCatalog`]：扫描应用技能库与受信任工作区的 `.agents/skills` / `.pi/skills`，
//!   解析 `SKILL.md` frontmatter，支持添加目录/Markdown/ZIP、读取全文、搜索与删除；
//!   无效项只进入 diagnostics。
//! - [`mcp`]：stdio / streamable HTTP 配置模型与校验、脱敏摘要、可注入 [`mcp::Connector`]
//!   与离线 [`mcp::StubConnector`]；敏感值只允许纯环境变量引用（`$VAR` / `${VAR}`），
//!   `Authorization` 额外允许固定 `Bearer ` 前缀加纯引用。
//! - [`Catalog`]：把 Skill/MCP、分组、组成员与 scope override 写入 just-store；
//!   [`Catalog::effective_resolution`] 直接复用 just-store 的纯函数并附带中文来源说明；
//!   [`Catalog::materialize_overlay_at`] 生成 pi 可读的会话 overlay。
//!
//! 本 crate 不发起网络请求、不启动 MCP 进程、不写 `~/.pi` 或 DSH 配置；overlay 只写调用方
//! 指定目录，源技能文件永远只读。

#![forbid(unsafe_code)]

pub mod catalog;
pub mod effective;
mod frontmatter;
pub mod mcp;
pub mod mcp_client;
pub mod migration;
pub mod overlay;
pub mod skill;
pub mod watch;
mod zip;

pub use catalog::{
    CATALOG_MIGRATED_KEY, Catalog, CatalogDiagnostic, CatalogItem, CatalogLocation, CatalogSnapshot,
    DeletedSkillUndo, DiagnosticArea, GroupRecord, GroupTag, MCP_SETTING_PREFIX, McpServerRecord,
    RuntimeMcpBinding, RuntimeMcpToolBinding, RuntimeSkillBinding, SHOW_PLUGIN_SKILLS_KEY,
    SKILL_ROOTS_GLOBAL_KEY, SKILL_ROOTS_WORKSPACE_PREFIX, SKILL_UNDO_PREFIX, ToolPermissionRecord,
};
pub use effective::{EffectiveResolution, describe_source_zh, explain_resolution_zh};
pub use mcp::*;
pub use mcp_client::{DEFAULT_MCP_TIMEOUT, MCP_PROTOCOL_VERSION, RealMcpConnector};
pub use migration::{
    PiMigrationMcp, PiMigrationPlan, PiMigrationReport, PiMigrationSkill, PiMigrationSources,
    plan_pi_migration_from_sources,
};
pub use overlay::*;
pub use skill::{
    DeletedSkill, SKILL_FILE_NAME, SkillCatalog, SkillDiagnostic, SkillDiagnosticCode, SkillDiscovery,
    SkillEntry, SkillLocation, SkillSourceKind, pi_agent_dir, user_home_dir,
};
pub use watch::{CatalogWatcher, DEFAULT_WATCH_DEBOUNCE};

pub use just_contracts::{
    Capability, CapabilityKind, EffectiveDecision, EffectiveSource, Group, GroupMember, Id, Override, Scope,
    ServiceError, ServiceResult, Timestamp, Workspace,
};
