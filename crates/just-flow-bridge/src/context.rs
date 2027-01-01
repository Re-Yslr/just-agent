//! 回合输入格式化、hidden context 快照与 catalog overlay 校验。
//!
//! 这里不直接启动 pi 或读写数据库事务，只把引擎已经提供的输入/上下文贡献变成：
//! - 用户消息正文（保留来源与结构）；
//! - 不冒充用户气泡的隐藏上下文文本；
//! - 可追溯的完整文本快照 + SHA-256 摘要；
//! - 经过 just-catalog 有效 overlay 验证的 Skill/MCP 注入配置。

use std::fs;
use std::path::{Path, PathBuf};

use just_catalog::{
    normalized_server_name, overlay_root_under, CapabilityKind, Catalog, CatalogItem, CatalogSnapshot,
    OverlayManifest,
};
use just_contracts::{ServiceError, ServiceResult};
use just_flow_core::{AgentInput, AgentTurnRequest, AttemptId, FlowBatch, FlowValue, NodeId, RunId};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// 一次激活的唯一键（与引擎的幂等/缓存键一致）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct AttemptKey {
    pub(crate) run_id: RunId,
    pub(crate) node_id: NodeId,
    pub(crate) attempt_id: AttemptId,
}

impl AttemptKey {
    pub(crate) fn from_request(request: &AgentTurnRequest) -> Self {
        Self {
            run_id: request.run_id.clone(),
            node_id: request.node_id.clone(),
            attempt_id: request.attempt_id.clone(),
        }
    }
}

/// 单个上下文贡献的快照摘要（不含敏感配置）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotSummary {
    /// 文本字符数（MCP 元数据记录为引用串长度）。
    pub chars: usize,
    /// 快照文本的 SHA-256 十六进制摘要。
    pub sha256: String,
}

/// 一份隐藏上下文贡献的可追溯记录（落盘到 data_dir/context/）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenContextRecord {
    /// 来源 Loader 节点。
    pub loader_node_id: NodeId,
    /// `prompt` / `file` / `skill` / `mcp`。
    pub kind: String,
    /// File Loader 的快照路径（若有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// catalog capability id（Skill/MCP）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_id: Option<String>,
    /// 可读名（Skill/MCP）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_name: Option<String>,
    /// 本轮是否实际生效（文本注入或启用对应能力/MCP 注册）。
    pub injected: bool,
    /// 完整文本快照（Prompt/File 文本或 Skill 全文）；MCP 不写配置或 schema 文本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 文本/引用摘要。
    pub summary: SnapshotSummary,
}

/// 一个 Agent 回合激活的隐藏上下文快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenContextSnapshot {
    /// Run ID。
    pub run_id: RunId,
    /// Agent 节点 ID。
    pub node_id: NodeId,
    /// 尝试 ID。
    pub attempt_id: AttemptId,
    /// 关联对话 ID。
    pub conversation_id: String,
    /// 是否为中断后的继续回合。
    pub continue_interrupted: bool,
    /// 本轮是否向 pi 注入隐藏自定义消息（继续回合不重复注入旧上下文）。
    pub hidden_text_injected: bool,
    /// 实际注入文本的 SHA-256 摘要（空文本也记录 SHA-256("")）。
    pub combined_digest: String,
    /// 按顺序记录的每一份贡献。
    pub records: Vec<HiddenContextRecord>,
}

/// 通过扩展动态注册给 pi 的一个 MCP 服务器（仅 name + config，不含已解析密钥）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpRegistration {
    /// overlay mcp.json 中 mcpServers 的键，也是传给 pi 的服务器名。
    pub name: String,
    /// pi `mcpServers` 同构配置（环境变量引用保持未解析形式）。
    pub config: Value,
}

/// 一个回合的上下文构建结果（仅 crate 内部使用）。
pub(crate) struct TurnContextPlan {
    pub(crate) hidden_text: String,
    pub(crate) hidden_digest: String,
    pub(crate) snapshot: HiddenContextSnapshot,
    pub(crate) extra_args: Vec<String>,
    pub(crate) mcp_servers: Vec<McpRegistration>,
}

/// 把引擎给出的 AgentInput 转成用户消息正文（保留 FlowValue/FlowBatch 的全部字段与来源）。
pub(crate) fn format_agent_input(input: Option<&AgentInput>) -> ServiceResult<String> {
    let Some(input) = input else {
        return Err(ServiceError::invalid_input("正常代理回合缺少输入"));
    };
    let text = match input {
        AgentInput::StartInstruction { text } => {
            if text.trim().is_empty() {
                return Err(ServiceError::invalid_input("启动说明不能为空"));
            }
            text.clone()
        }
        AgentInput::DispatchPrompt { prompt } => {
            if prompt.trim().is_empty() {
                return Err(ServiceError::invalid_input("分发给角色的提示词不能为空"));
            }
            prompt.clone()
        }
        AgentInput::Value { value } => format_flow_value(value)?,
        AgentInput::Batch { batch } => format_batch(batch)?,
    };
    if text.trim().is_empty() {
        return Err(ServiceError::invalid_input("代理回合的用户消息正文不能为空"));
    }
    Ok(text)
}

fn pretty(value: &impl Serialize, what: &str) -> ServiceResult<String> {
    serde_json::to_string_pretty(value)
        .map_err(|error| ServiceError::internal(format!("无法序列化{what}：{error}")))
}

fn format_flow_value(value: &FlowValue) -> ServiceResult<String> {
    if value.is_empty() {
        return Err(ServiceError::invalid_input("FlowValue 输入没有任何内容"));
    }
    let simple = value.json.is_none()
        && value.attachments.is_empty()
        && value.skill_refs.is_empty()
        && value.mcp_refs.is_empty();
    if simple && !value.text.trim().is_empty() {
        return Ok(value.text.clone());
    }
    let body = pretty(value, " FlowValue")?;
    Ok(format!("工作流传入的值（完整字段 JSON，保留 text/json/attachments/skill_refs/mcp_refs）：\n{body}"))
}

fn format_batch(batch: &FlowBatch) -> ServiceResult<String> {
    if batch.entries.is_empty() {
        return Err(ServiceError::invalid_input("FlowBatch 输入没有条目"));
    }
    let mut out = String::from("以下是汇合节点收到的批值（按来源顺序；每条保留来源节点与端口）：\n");
    for (index, entry) in batch.entries.iter().enumerate() {
        out.push_str(&format!(
            "\n### {}. 来源节点：{}（id={}），来源端口：{}\n",
            index + 1,
            if entry.source_node_name.trim().is_empty() {
                entry.source_node_id.as_str()
            } else {
                entry.source_node_name.as_str()
            },
            entry.source_node_id,
            entry.source_port
        ));
        if entry.value.is_empty() {
            out.push_str("（空值）\n");
            continue;
        }
        let simple = entry.value.json.is_none()
            && entry.value.attachments.is_empty()
            && entry.value.skill_refs.is_empty()
            && entry.value.mcp_refs.is_empty();
        if simple && !entry.value.text.trim().is_empty() {
            out.push_str(&entry.value.text);
            out.push('\n');
        } else {
            out.push_str(&pretty(&entry.value, "批值条目")?);
            out.push('\n');
        }
    }
    Ok(out)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn summarize(text: &str) -> SnapshotSummary {
    SnapshotSummary { chars: text.chars().count(), sha256: sha256_hex(text.as_bytes()) }
}

pub(crate) fn snapshot_file_path(
    data_dir: &Path,
    run_id: &RunId,
    node_id: &NodeId,
    attempt_id: &AttemptId,
) -> PathBuf {
    let name = format!(
        "{}-{}-{}.json",
        hex_encode(run_id.as_bytes()),
        hex_encode(node_id.as_bytes()),
        hex_encode(attempt_id.as_bytes())
    );
    data_dir.join("context").join(name)
}

pub(crate) fn write_snapshot(data_dir: &Path, snapshot: &HiddenContextSnapshot) -> ServiceResult<PathBuf> {
    let path = snapshot_file_path(data_dir, &snapshot.run_id, &snapshot.node_id, &snapshot.attempt_id);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            ServiceError::unavailable(format!("创建上下文快照目录失败（{}）：{error}", parent.display()))
        })?;
    }
    let body = serde_json::to_string_pretty(snapshot)
        .map_err(|error| ServiceError::internal(format!("序列化上下文快照失败：{error}")))?;
    fs::write(&path, body.as_bytes()).map_err(|error| {
        ServiceError::unavailable(format!("写入上下文快照失败（{}）：{error}", path.display()))
    })?;
    Ok(path)
}

fn find_item<'a>(
    snapshot: &'a CatalogSnapshot,
    kind: CapabilityKind,
    reference: &str,
) -> Option<&'a CatalogItem> {
    let needle = reference.trim();
    snapshot
        .items
        .iter()
        .find(|item| item.kind == kind && (item.id == needle || item.name.eq_ignore_ascii_case(needle)))
}

fn disabled_error(kind_label: &str, reference: &str, item: &CatalogItem) -> ServiceError {
    ServiceError::permission_denied(format!(
        "Loader 引用的 {kind_label} `{reference}`（{}）未经 just-catalog 有效 overlay 启用，不能注入",
        item.name
    ))
}

fn skipped_reason(manifest: &OverlayManifest, capability_id: &str) -> Option<String> {
    manifest.skipped.iter().find(|skip| skip.capability_id == capability_id).map(|skip| skip.reason.clone())
}

struct OverlayResources<'a> {
    catalog: &'a Catalog,
    workspace_id: &'a str,
    snapshot: CatalogSnapshot,
    manifest: OverlayManifest,
    mcp_json: Option<Value>,
}

impl OverlayResources<'_> {
    fn find_skill(
        &self,
        reference: &str,
        loader_node_id: &NodeId,
    ) -> ServiceResult<(&CatalogItem, String, PathBuf)> {
        let Some(item) = find_item(&self.snapshot, CapabilityKind::Skill, reference) else {
            return Err(ServiceError::not_found(format!(
                "Loader 节点 {loader_node_id} 引用的 Skill `{reference}` 不在 just-catalog 中"
            )));
        };
        if !item.enabled() {
            return Err(disabled_error("Skill", reference, item));
        }
        let Some(reference_ref) = self.manifest.skills.iter().find(|entry| entry.capability_id == item.id)
        else {
            let reason = skipped_reason(&self.manifest, &item.id)
                .unwrap_or_else(|| "未出现在 overlay 的已启用技能清单中".to_owned());
            return Err(ServiceError::unavailable(format!(
                "Skill `{reference}`（{}）不能注入：{reason}",
                item.name
            )));
        };
        if !reference_ref.path.is_file() {
            return Err(ServiceError::unavailable(format!(
                "Skill `{reference}` 的入口文件不存在：{}",
                reference_ref.path.display()
            )));
        }
        let text = self.catalog.read_skill_text(Some(self.workspace_id), &item.id)?;
        Ok((item, text, reference_ref.path.clone()))
    }

    fn find_mcp(
        &self,
        reference: &str,
        loader_node_id: &NodeId,
    ) -> ServiceResult<(&CatalogItem, McpRegistration)> {
        let Some(item) = find_item(&self.snapshot, CapabilityKind::Mcp, reference) else {
            return Err(ServiceError::not_found(format!(
                "Loader 节点 {loader_node_id} 引用的 MCP `{reference}` 不在 just-catalog 中"
            )));
        };
        if !item.enabled() {
            return Err(disabled_error("MCP", reference, item));
        }
        let Some(reference_ref) =
            self.manifest.mcp_servers.iter().find(|entry| entry.capability_id == item.id)
        else {
            let reason = skipped_reason(&self.manifest, &item.id)
                .unwrap_or_else(|| "未出现在 overlay 的已启用 MCP 清单中".to_owned());
            return Err(ServiceError::unavailable(format!(
                "MCP `{reference}`（{}）不能注入：{reason}",
                item.name
            )));
        };
        let Some(mcp_json) = &self.mcp_json else {
            return Err(ServiceError::unavailable(format!(
                "MCP `{reference}` 不能注入：无法读取 overlay 的 mcp.json"
            )));
        };
        let servers = mcp_json.get("mcpServers").and_then(Value::as_object).ok_or_else(|| {
            ServiceError::unavailable(format!(
                "MCP `{reference}` 不能注入：overlay mcp.json 缺少 mcpServers 对象"
            ))
        })?;
        let config = servers
            .iter()
            .find(|(name, _)| {
                *name == &reference_ref.name
                    || normalized_server_name(name) == normalized_server_name(&reference_ref.name)
            })
            .map(|(_, value)| value.clone())
            .ok_or_else(|| {
                ServiceError::unavailable(format!(
                    "MCP `{reference}`（{}）不能注入：overlay mcp.json 中找不到配置 `{}`",
                    item.name, reference_ref.name
                ))
            })?;
        if !config.is_object() {
            return Err(ServiceError::unavailable(format!(
                "MCP `{reference}` 的 overlay 配置不是 JSON 对象，拒绝注册"
            )));
        }
        Ok((item, McpRegistration { name: reference_ref.name.clone(), config }))
    }
}

/// 根据请求构造隐藏上下文、快照、额外 CLI 参数与 MCP 注册列表。
///
/// 没有 Skill/MCP 引用时不会触碰 catalog/overlay；存在引用时先按 just-catalog 对当前工作区的
/// 有效启用集合物化 overlay，再逐项验证，缺失/禁用/无法读取一律返回明确错误。
pub(crate) fn build_turn_context(
    catalog: &Catalog,
    data_dir: &Path,
    workspace_id: &str,
    conversation_id: &str,
    request: &AgentTurnRequest,
) -> ServiceResult<TurnContextPlan> {
    let needs_overlay = request.hidden_context.iter().any(|contribution| {
        matches!(
            contribution,
            just_flow_core::ContextContribution::Skill { .. }
                | just_flow_core::ContextContribution::Mcp { .. }
        )
    });

    let mut resources = if needs_overlay {
        let root = overlay_root_under(data_dir, conversation_id)?;
        let manifest = catalog.materialize_overlay_at(Some(workspace_id), conversation_id, &root)?;
        let snapshot = catalog.snapshot(Some(workspace_id))?;
        let mcp_json = match fs::read_to_string(&manifest.mcp_path) {
            Ok(text) => Some(serde_json::from_str::<Value>(&text).map_err(|error| {
                ServiceError::unavailable(format!("overlay mcp.json 不是合法 JSON：{error}"))
            })?),
            Err(error) => {
                return Err(ServiceError::unavailable(format!(
                    "无法读取 overlay mcp.json（{}）：{error}",
                    manifest.mcp_path.display()
                )));
            }
        };
        Some(OverlayResources { catalog, workspace_id, snapshot, manifest, mcp_json })
    } else {
        None
    };

    let mut records = Vec::new();
    let mut sections: Vec<String> = Vec::new();
    // 技能/MCP 的运行时参数已移到 just-runtime 的 base 选项；flow overlay 不再生成
    // --no-skills/--skill，避免覆盖普通聊天与工作流共用的 base 配置。
    let extra_args: Vec<String> = Vec::new();
    let mut mcp_servers: Vec<McpRegistration> = Vec::new();

    for contribution in &request.hidden_context {
        match contribution {
            just_flow_core::ContextContribution::Prompt { loader_node_id, text } => {
                let injected = !request.continue_interrupted;
                if injected {
                    sections.push(format!("## 隐藏上下文（Loader {loader_node_id} / Prompt）\n{text}"));
                }
                records.push(HiddenContextRecord {
                    loader_node_id: loader_node_id.clone(),
                    kind: "prompt".to_owned(),
                    path: None,
                    capability_id: None,
                    capability_name: None,
                    injected,
                    text: Some(text.clone()),
                    summary: summarize(text),
                });
            }
            just_flow_core::ContextContribution::File { loader_node_id, path, text } => {
                let injected = !request.continue_interrupted;
                if injected {
                    sections.push(format!("## 隐藏上下文（Loader {loader_node_id} / File {path}）\n{text}"));
                }
                records.push(HiddenContextRecord {
                    loader_node_id: loader_node_id.clone(),
                    kind: "file".to_owned(),
                    path: Some(path.clone()),
                    capability_id: None,
                    capability_name: None,
                    injected,
                    text: Some(text.clone()),
                    summary: summarize(text),
                });
            }
            just_flow_core::ContextContribution::Skill { loader_node_id, skill_id } => {
                let resources = resources
                    .as_mut()
                    .ok_or_else(|| ServiceError::internal("存在 Skill 引用但没有构建 overlay 资源"))?;
                let (item, text, path) = resources.find_skill(skill_id, loader_node_id)?;
                let injected = !request.continue_interrupted;
                if injected {
                    sections.push(format!(
                        "## 启用技能：{}（Loader {loader_node_id} / Skill {skill_id}）\n{text}",
                        item.name
                    ));
                }
                let _ = path;
                records.push(HiddenContextRecord {
                    loader_node_id: loader_node_id.clone(),
                    kind: "skill".to_owned(),
                    path: None,
                    capability_id: Some(item.id.clone()),
                    capability_name: Some(item.name.clone()),
                    injected: true,
                    text: Some(text.clone()),
                    summary: summarize(&text),
                });
            }
            just_flow_core::ContextContribution::Mcp { loader_node_id, mcp_id } => {
                let resources = resources
                    .as_mut()
                    .ok_or_else(|| ServiceError::internal("存在 MCP 引用但没有构建 overlay 资源"))?;
                let (item, registration) = resources.find_mcp(mcp_id, loader_node_id)?;
                if !mcp_servers.iter().any(|existing| existing.name == registration.name) {
                    mcp_servers.push(registration);
                }
                let reference_text = format!("{}:{}", item.id, item.name);
                records.push(HiddenContextRecord {
                    loader_node_id: loader_node_id.clone(),
                    kind: "mcp".to_owned(),
                    path: None,
                    capability_id: Some(item.id.clone()),
                    capability_name: Some(item.name.clone()),
                    injected: true,
                    text: None,
                    summary: summarize(&reference_text),
                });
            }
        }
    }

    let computed_text = sections.join("\n\n");
    let hidden_text = if request.continue_interrupted { String::new() } else { computed_text };
    let hidden_digest = sha256_hex(hidden_text.as_bytes());
    let snapshot = HiddenContextSnapshot {
        run_id: request.run_id.clone(),
        node_id: request.node_id.clone(),
        attempt_id: request.attempt_id.clone(),
        conversation_id: conversation_id.to_owned(),
        continue_interrupted: request.continue_interrupted,
        hidden_text_injected: !hidden_text.is_empty(),
        combined_digest: hidden_digest.clone(),
        records,
    };
    write_snapshot(data_dir, &snapshot)?;
    Ok(TurnContextPlan { hidden_text, hidden_digest, snapshot, extra_args, mcp_servers })
}

/// 把错误数组转成扩展可读的 JSON（结构与 just-flow-tools 约定一致）。
pub(crate) fn error_json(error: &ServiceError) -> Value {
    json!({"code": error.code(), "message": error.message()})
}
