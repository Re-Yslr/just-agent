//! 会话 overlay：把当前工作区/全局最终启用的 Skill 与 MCP 物化成 pi 可读文件。
//!
//! 生成物（都在调用方指定的 overlay 目录中）：
//! - `settings.json`：只包含 `skills` 绝对路径数组（pi `--agent-dir` 的用户设置）。
//! - `mcp.json`：`mcpServers` 只含最终启用的服务器，环境变量引用保持未解析。
//! - `enabled-skills.json`：供测试/宿主检查的已启用技能指针清单。
//! - `APPEND_SYSTEM.md`：非空时列出本次会话启用的能力名；空集合时为空文件。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use just_contracts::{CapabilityKind, Id, Scope, ServiceError, ServiceResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::catalog::Catalog;
use crate::mcp::normalized_server_name;

/// `settings.json` 文件名。
pub const OVERLAY_SETTINGS_FILE: &str = "settings.json";
/// `mcp.json` 文件名。
pub const OVERLAY_MCP_FILE: &str = "mcp.json";
/// 已启用技能指针清单文件名。
pub const OVERLAY_SKILLS_FILE: &str = "enabled-skills.json";
/// `APPEND_SYSTEM.md` 文件名。
pub const OVERLAY_APPEND_SYSTEM_FILE: &str = "APPEND_SYSTEM.md";

static OVERLAY_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct OverlaySettings {
    skills: Vec<String>,
}

/// overlay 里一个已启用 Skill 的指针。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlaySkillRef {
    /// capability id。
    pub capability_id: Id,
    /// 展示名。
    pub name: String,
    /// 技能入口的绝对路径（`SKILL.md` 或独立 `.md`），pi 只读加载。
    pub path: PathBuf,
    /// 资源归属作用域。
    pub scope: Scope,
}

/// overlay 里一个已启用 MCP 服务器的引用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayMcpRef {
    /// capability id。
    pub capability_id: Id,
    /// 写入 `mcpServers` 的服务器名。
    pub name: String,
    /// 配置归属作用域。
    pub scope: Scope,
    /// `stdio` 或 `streamable-http`。
    pub transport: String,
}

/// 一个本应生效但未写入 overlay 的资源及原因。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlaySkip {
    /// capability id。
    pub capability_id: Id,
    /// 展示名。
    pub name: String,
    /// 中文原因。
    pub reason: String,
}

/// `materialize_overlay` 的返回值，便于测试与宿主核对。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayManifest {
    /// 原始对话 id（opaque UTF-8，原样保留）。
    pub conversation_id: Id,
    /// 由 `conversation_id` 稳定派生的安全目录名（`conv-<slug>-<sha256>`）。
    pub directory_name: String,
    /// 工作区 id（None 表示仅全局）。
    pub workspace_id: Option<Id>,
    /// overlay 目录（绝对路径）。
    pub root: PathBuf,
    /// `settings.json` 的绝对路径。
    pub settings_path: PathBuf,
    /// `mcp.json` 的绝对路径。
    pub mcp_path: PathBuf,
    /// `enabled-skills.json` 的绝对路径。
    pub enabled_skills_path: PathBuf,
    /// `APPEND_SYSTEM.md` 的绝对路径。
    pub append_system_path: PathBuf,
    /// 已写入的技能指针（按名称排序）。
    pub skills: Vec<OverlaySkillRef>,
    /// 已写入的 MCP 服务器（按名称排序）。
    pub mcp_servers: Vec<OverlayMcpRef>,
    /// 被跳过的资源。
    pub skipped: Vec<OverlaySkip>,
}

impl OverlayManifest {
    /// 已写入文件的绝对路径列表（按固定顺序）。
    pub fn written_files(&self) -> [&PathBuf; 4] {
        [&self.settings_path, &self.mcp_path, &self.enabled_skills_path, &self.append_system_path]
    }
}

/// 校验 conversation id 非空；Id 是不透明 UTF-8，不限制字符集、空格或长度。
pub fn validate_conversation_id(id: &str) -> ServiceResult<()> {
    if id.is_empty() {
        return Err(ServiceError::invalid_input("conversation_id 不能为空"));
    }
    Ok(())
}

/// 从 opaque conversation id 稳定派生安全目录名：`conv-<slug>-<sha256 hex>`。
///
/// `slug` 取 id 中最多 24 个 ASCII 字母/数字/连字符/下划线并转小写（为空则用 `id`）；
/// 总长最多 94 个字符，不含路径分隔符、盘符、空格、点或 Windows 保留设备名。
/// 完整 SHA-256 十六进制保证不同 opaque id（含非 ASCII、空格、超长 id）映射到不同目录。
pub fn overlay_dir_name(conversation_id: &str) -> ServiceResult<String> {
    validate_conversation_id(conversation_id)?;
    let digest = Sha256::digest(conversation_id.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    let slug: String = conversation_id
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        .take(24)
        .collect::<String>()
        .to_ascii_lowercase();
    let slug = if slug.is_empty() { "id".to_string() } else { slug };
    Ok(format!("conv-{slug}-{hex}"))
}

/// 给定应用数据根目录（生产为 `%LOCALAPPDATA%/Just`）求对话 overlay 目录。
pub fn overlay_root_under(app_data_root: &Path, conversation_id: &str) -> ServiceResult<PathBuf> {
    Ok(app_data_root.join("overlays").join(overlay_dir_name(conversation_id)?))
}

/// 生产 overlay 目录：`%LOCALAPPDATA%/Just/overlays/<安全派生目录名>`（不创建任何目录）。
pub fn default_overlay_root(conversation_id: &str) -> ServiceResult<PathBuf> {
    let directory_name = overlay_dir_name(conversation_id)?;
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ServiceError::unavailable("无法确定 %LOCALAPPDATA% 目录，不能计算 overlay 路径"))?;
    Ok(PathBuf::from(local_app_data).join("Just").join("overlays").join(directory_name))
}

fn render_append_system(skills: &[OverlaySkillRef], mcp_servers: &[OverlayMcpRef]) -> String {
    if skills.is_empty() && mcp_servers.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "# Just Agent 会话能力\n\n本会话仅启用以下由 Just Agent 目录判定的能力；未列出者不要假设可用。\n\n",
    );
    if !skills.is_empty() {
        out.push_str("## 已启用 Skill\n\n");
        for skill in skills {
            out.push_str(&format!("- `{}`\n", skill.name));
        }
        out.push('\n');
    }
    if !mcp_servers.is_empty() {
        out.push_str("## 已启用 MCP\n\n");
        for server in mcp_servers {
            out.push_str(&format!("- `{}`\n", server.name));
        }
        out.push('\n');
    }
    out
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

fn write_atomic(root: &Path, name: &str, bytes: &[u8]) -> ServiceResult<PathBuf> {
    let target = root.join(name);
    let seq = OVERLAY_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = root.join(format!(".{name}.tmp-{}-{}-{seq}", std::process::id(), now_nanos()));
    fs::write(&temp, bytes).map_err(|error| {
        ServiceError::unavailable(format!("无法写入临时文件 {}：{error}", temp.display()))
    })?;
    match fs::rename(&temp, &target) {
        Ok(()) => Ok(target),
        Err(first_error) => {
            if target.exists() {
                if let Err(remove_error) = fs::remove_file(&target) {
                    let _ = fs::remove_file(&temp);
                    return Err(ServiceError::unavailable(format!(
                        "无法覆盖 {}：{first_error}；{remove_error}",
                        target.display()
                    )));
                }
                match fs::rename(&temp, &target) {
                    Ok(()) => Ok(target),
                    Err(error) => {
                        let _ = fs::remove_file(&temp);
                        Err(ServiceError::unavailable(format!("无法写入 {}：{error}", target.display())))
                    }
                }
            } else {
                let _ = fs::remove_file(&temp);
                Err(ServiceError::unavailable(format!("无法写入 {}：{first_error}", target.display())))
            }
        }
    }
}

impl Catalog {
    /// 在默认生产目录（`%LOCALAPPDATA%/Just/overlays/<由 id 派生的安全目录名>`）物化本会话 overlay。
    pub fn materialize_overlay(
        &self,
        workspace_id: Option<&str>,
        conversation_id: &str,
    ) -> ServiceResult<OverlayManifest> {
        let root = default_overlay_root(conversation_id)?;
        self.materialize_overlay_at(workspace_id, conversation_id, &root)
    }

    /// 在调用方指定目录物化 overlay（测试必须用此方法并传临时目录）。
    ///
    /// 只写入调用方目录；源技能文件只读；重建幂等（内容只由当前生效集合决定）。
    pub fn materialize_overlay_at(
        &self,
        workspace_id: Option<&str>,
        conversation_id: &str,
        root: impl AsRef<Path>,
    ) -> ServiceResult<OverlayManifest> {
        let directory_name = overlay_dir_name(conversation_id)?;
        let root = root.as_ref();
        if root.as_os_str().is_empty() {
            return Err(ServiceError::invalid_input("overlay 根目录不能为空"));
        }
        let snapshot = self.snapshot(workspace_id)?;
        let mut skipped: Vec<OverlaySkip> = Vec::new();

        // ---- Skills：只列最终启用且入口文件存在的技能（绝对路径指针） ----
        let mut skill_refs: Vec<OverlaySkillRef> = Vec::new();
        let mut seen_skill_names: BTreeSet<String> = BTreeSet::new();
        for item in &snapshot.items {
            if item.kind != CapabilityKind::Skill || !item.enabled() {
                continue;
            }
            let Some(skill) = &item.skill else {
                skipped.push(OverlaySkip {
                    capability_id: item.id.clone(),
                    name: item.name.clone(),
                    reason: "缺少技能来源信息".to_string(),
                });
                continue;
            };
            if !seen_skill_names.insert(item.name.to_ascii_lowercase()) {
                skipped.push(OverlaySkip {
                    capability_id: item.id.clone(),
                    name: item.name.clone(),
                    reason: "与已写入的技能重名".to_string(),
                });
                continue;
            }
            let absolute = match std::path::absolute(&skill.entry_path) {
                Ok(path) => path,
                Err(error) => {
                    skipped.push(OverlaySkip {
                        capability_id: item.id.clone(),
                        name: item.name.clone(),
                        reason: format!("无法解析技能路径：{error}"),
                    });
                    continue;
                }
            };
            if !absolute.is_file() {
                skipped.push(OverlaySkip {
                    capability_id: item.id.clone(),
                    name: item.name.clone(),
                    reason: "技能入口文件不存在".to_string(),
                });
                continue;
            }
            skill_refs.push(OverlaySkillRef {
                capability_id: item.id.clone(),
                name: item.name.clone(),
                path: absolute,
                scope: item.scope.clone(),
            });
        }
        skill_refs.sort_by(|a, b| {
            a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()).then_with(|| a.path.cmp(&b.path))
        });

        // ---- MCP：只写最终启用的服务器；同名的当前工作区配置覆盖全局配置 ----
        let mut chosen: BTreeMap<String, (OverlayMcpRef, Value)> = BTreeMap::new();
        for workspace_pass in [false, true] {
            for item in &snapshot.items {
                if item.kind != CapabilityKind::Mcp || !item.enabled() {
                    continue;
                }
                let Some(record) = &item.mcp else {
                    skipped.push(OverlaySkip {
                        capability_id: item.id.clone(),
                        name: item.name.clone(),
                        reason: "缺少 MCP 配置".to_string(),
                    });
                    continue;
                };
                let scope_applicable = match &record.scope {
                    Scope::Global => true,
                    Scope::Workspace(id) => workspace_id == Some(id.as_str()),
                };
                if !scope_applicable {
                    continue;
                }
                let is_workspace = matches!(record.scope, Scope::Workspace(_));
                if is_workspace != workspace_pass {
                    continue;
                }
                if let Err(error) = record.draft.validate() {
                    skipped.push(OverlaySkip {
                        capability_id: item.id.clone(),
                        name: item.name.clone(),
                        reason: format!("配置无效：{}", error.message()),
                    });
                    continue;
                }
                // pi 按 normalized_server_name（忽略大小写与 -/_ 差异）判重；用归一化名作为合并键，
                // 工作区命中时覆盖全局并保留胜出项的展示名（写入 mcpServers 的键）。
                let normalized = normalized_server_name(&record.draft.name);
                if workspace_pass
                    && chosen
                        .get(&normalized)
                        .is_some_and(|(existing, _)| matches!(existing.scope, Scope::Workspace(_)))
                {
                    skipped.push(OverlaySkip {
                        capability_id: item.id.clone(),
                        name: item.name.clone(),
                        reason: "与已写入的工作区 MCP 服务器归一化重名".to_string(),
                    });
                    continue;
                }
                chosen.insert(
                    normalized,
                    (
                        OverlayMcpRef {
                            capability_id: item.id.clone(),
                            name: record.draft.name.clone(),
                            scope: record.scope.clone(),
                            transport: record.draft.transport_label().to_string(),
                        },
                        record.draft.to_pi_json(),
                    ),
                );
            }
        }
        let mut mcp_servers_json = serde_json::Map::new();
        let mut mcp_refs: Vec<OverlayMcpRef> = Vec::new();
        for (_normalized, (reference, value)) in chosen {
            mcp_servers_json.insert(reference.name.clone(), value);
            mcp_refs.push(reference);
        }
        mcp_refs.sort_by(|a, b| a.name.cmp(&b.name));

        let settings = OverlaySettings {
            skills: skill_refs.iter().map(|skill| skill.path.to_string_lossy().to_string()).collect(),
        };
        let settings_text = format!(
            "{}\n",
            serde_json::to_string_pretty(&settings)
                .map_err(|error| ServiceError::internal(format!("无法序列化 settings.json：{error}")))?
        );
        let mcp_document = json!({
            "$schema": "https://pi.dev/schemas/mcp.schema.json",
            "mcpServers": Value::Object(mcp_servers_json),
        });
        let mcp_text = format!(
            "{}\n",
            serde_json::to_string_pretty(&mcp_document)
                .map_err(|error| ServiceError::internal(format!("无法序列化 mcp.json：{error}")))?
        );
        let skills_text = format!(
            "{}\n",
            serde_json::to_string_pretty(&skill_refs).map_err(|error| ServiceError::internal(format!(
                "无法序列化 enabled-skills.json：{error}"
            )))?
        );
        let append_system_text = render_append_system(&skill_refs, &mcp_refs);

        fs::create_dir_all(root).map_err(|error| {
            ServiceError::unavailable(format!("无法创建 overlay 目录 {}：{error}", root.display()))
        })?;
        write_atomic(root, OVERLAY_SETTINGS_FILE, settings_text.as_bytes())?;
        write_atomic(root, OVERLAY_MCP_FILE, mcp_text.as_bytes())?;
        write_atomic(root, OVERLAY_SKILLS_FILE, skills_text.as_bytes())?;
        write_atomic(root, OVERLAY_APPEND_SYSTEM_FILE, append_system_text.as_bytes())?;

        let absolute_root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
        Ok(OverlayManifest {
            conversation_id: conversation_id.to_string(),
            directory_name,
            workspace_id: snapshot.workspace_id.clone(),
            root: absolute_root.clone(),
            settings_path: absolute_root.join(OVERLAY_SETTINGS_FILE),
            mcp_path: absolute_root.join(OVERLAY_MCP_FILE),
            enabled_skills_path: absolute_root.join(OVERLAY_SKILLS_FILE),
            append_system_path: absolute_root.join(OVERLAY_APPEND_SYSTEM_FILE),
            skills: skill_refs,
            mcp_servers: mcp_refs,
            skipped,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_conversation_ids_map_to_safe_stable_directory_names() {
        assert!(validate_conversation_id("").is_err());
        let long_id = format!("长对话-{}", "x".repeat(300));
        let ids = ["conv-1", "会话-1", "with spaces", "a/b\\c", "..", "CON", "nul.txt", long_id.as_str()];
        let mut names = BTreeSet::new();
        for id in ids {
            assert!(validate_conversation_id(id).is_ok(), "opaque id must be accepted: {id:?}");
            let name = overlay_dir_name(id).unwrap();
            assert_eq!(name, overlay_dir_name(id).unwrap(), "derivation must be stable");
            assert!(name.starts_with("conv-"), "{name}");
            assert!(name.len() <= 94, "derived name too long: {}", name.len());
            assert!(
                name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'),
                "unsafe derived name: {name}"
            );
            assert_ne!(name, "CON");
            assert!(names.insert(name), "distinct opaque ids must not collide");
        }
        let root = overlay_root_under(Path::new("C:/data/Just"), "会话-1").unwrap();
        assert_eq!(
            root,
            PathBuf::from("C:/data/Just").join("overlays").join(overlay_dir_name("会话-1").unwrap())
        );
        assert!(root.starts_with(Path::new("C:/data/Just").join("overlays")));
    }

    #[test]
    fn append_system_is_empty_for_empty_set() {
        assert_eq!(render_append_system(&[], &[]), "");
        let skills = vec![OverlaySkillRef {
            capability_id: "cap-1".to_string(),
            name: "frontend".to_string(),
            path: PathBuf::from("C:/skills/frontend/SKILL.md"),
            scope: Scope::Global,
        }];
        let text = render_append_system(&skills, &[]);
        assert!(text.contains("frontend"));
    }
}
