//! 在连线间流动的值、批值、边信封与信号。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ids::{EdgeId, NodeId, RoundId, RunId};
use just_contracts::ServiceError;

/// 附件/文件引用。领域层不读文件，只保存可定位引用。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AttachmentRef {
    /// 稳定引用 ID（本地附件 ID 或路径摘要）。
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

impl AttachmentRef {
    /// 用引用 ID 构造。
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into(), ..Self::default() }
    }

    /// 设置显示名。
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// 设置路径。
    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }
}

/// Skill 或 MCP 能力的引用。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CapabilityRef {
    /// 能力 ID（与 just-catalog 的能力 ID 对齐）。
    pub id: String,
    /// 可读名称；可为空。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl CapabilityRef {
    /// 用能力 ID 构造。
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into(), name: None }
    }

    /// 设置可读名称。
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }
}

/// 统一流动值：文本为主，可附带结构化 JSON、附件引用、Skill/MCP 引用。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowValue {
    /// 主要文本。
    pub text: String,
    /// 可选结构化 JSON。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json: Option<Value>,
    /// 附件/文件引用。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentRef>,
    /// Skill 引用。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skill_refs: Vec<CapabilityRef>,
    /// MCP 引用。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mcp_refs: Vec<CapabilityRef>,
}

impl FlowValue {
    /// 纯文本值。
    pub fn text(text: impl Into<String>) -> Self {
        Self { text: text.into(), ..Self::default() }
    }

    /// 附加结构化 JSON。
    pub fn with_json(mut self, json: Value) -> Self {
        self.json = Some(json);
        self
    }

    /// 附加一个附件引用。
    pub fn with_attachment(mut self, attachment: AttachmentRef) -> Self {
        self.attachments.push(attachment);
        self
    }

    /// 附加一个 Skill 引用。
    pub fn with_skill(mut self, skill: CapabilityRef) -> Self {
        self.skill_refs.push(skill);
        self
    }

    /// 附加一个 MCP 引用。
    pub fn with_mcp(mut self, mcp: CapabilityRef) -> Self {
        self.mcp_refs.push(mcp);
        self
    }

    /// 是否没有任何内容。
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
            && self.json.is_none()
            && self.attachments.is_empty()
            && self.skill_refs.is_empty()
            && self.mcp_refs.is_empty()
    }
}

/// FlowBatch 的一个条目：带来源的值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowBatchEntry {
    /// 来源节点 ID。
    pub source_node_id: NodeId,
    /// 来源节点名（快照，方便 UI/日志直接显示）。
    #[serde(default)]
    pub source_node_name: String,
    /// 来源端口名。
    pub source_port: String,
    /// 值。
    pub value: FlowValue,
}

impl FlowBatchEntry {
    /// 构造一个带来源的条目。
    pub fn new(
        source_node_id: impl Into<NodeId>,
        source_node_name: impl Into<String>,
        source_port: impl Into<String>,
        value: FlowValue,
    ) -> Self {
        Self {
            source_node_id: source_node_id.into(),
            source_node_name: source_node_name.into(),
            source_port: source_port.into(),
            value,
        }
    }
}

/// 汇合节点的标准输出：按输入顺序组织、每项带来源的批值。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowBatch {
    pub entries: Vec<FlowBatchEntry>,
}

impl FlowBatch {
    /// 空批值。
    pub fn new() -> Self {
        Self::default()
    }

    /// 从条目构造。
    pub fn from_entries(entries: Vec<FlowBatchEntry>) -> Self {
        Self { entries }
    }

    /// 追加一个条目。
    pub fn push(&mut self, entry: FlowBatchEntry) {
        self.entries.push(entry);
    }

    /// 条目数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 按顺序迭代条目。
    pub fn iter(&self) -> impl Iterator<Item = &FlowBatchEntry> {
        self.entries.iter()
    }

    /// 只取条目里的值（保持顺序）。
    pub fn values(&self) -> Vec<FlowValue> {
        self.entries.iter().map(|entry| entry.value.clone()).collect()
    }
}

/// 失败信号的结构化载荷。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowFailure {
    /// 稳定的机器可读错误码。
    pub code: String,
    /// 中文可读说明。
    pub message: String,
    /// 是否可重试。
    #[serde(default)]
    pub retryable: bool,
    /// 附加细节（JSON）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

impl FlowFailure {
    /// 构造失败载荷。
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into(), retryable: false, detail: None }
    }

    /// 标记可重试。
    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    /// 附加细节。
    pub fn with_detail(mut self, detail: Value) -> Self {
        self.detail = Some(detail);
        self
    }
}

impl From<ServiceError> for FlowFailure {
    fn from(error: ServiceError) -> Self {
        Self::new(error.code(), error.message())
    }
}

/// 跨边传递的信号：值、批值、跳过或失败。
///
/// 契约里的 Value / Skipped / Failure 是核心三态；`Batch` 用于汇合节点输出
/// （FlowBatch）这类批量值，同样属于“有值”的载荷。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FlowSignal {
    /// 普通流值。
    Value(FlowValue),
    /// 批值（汇合节点的输出）。
    Batch(FlowBatch),
    /// 确定不产生值，但下游无需等待（例如判断节点未选中的出口）。
    Skipped,
    /// 失败；依赖它的下游被阻塞。
    Failure(FlowFailure),
}

impl FlowSignal {
    /// 是否是跳过信号。
    pub fn is_skipped(&self) -> bool {
        matches!(self, Self::Skipped)
    }

    /// 是否是失败信号。
    pub fn is_failure(&self) -> bool {
        matches!(self, Self::Failure(_))
    }

    /// 取出普通流值（不消费自身）。
    pub fn as_value(&self) -> Option<&FlowValue> {
        match self {
            Self::Value(value) => Some(value),
            _ => None,
        }
    }

    /// 取出批值。
    pub fn as_batch(&self) -> Option<&FlowBatch> {
        match self {
            Self::Batch(batch) => Some(batch),
            _ => None,
        }
    }
}

/// 一次跨边投递的信封。
///
/// 至少包含 `run_id`、可选 `round_id`、源节点/端口、序号与载荷；
/// `edge_id` 是可选扩展，便于引擎把投递回连到具体边。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EdgeEnvelope {
    /// 所属 Run。
    pub run_id: RunId,
    /// 可选轮次（初始/根数据可以为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_id: Option<RoundId>,
    /// 源节点。
    pub source_node_id: NodeId,
    /// 源端口。
    pub source_port: String,
    /// 稳定序号（同一源端口多次投递时递增）。
    #[serde(default)]
    pub sequence: u64,
    /// 可选：对应的原始边 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_id: Option<EdgeId>,
    /// 载荷。
    pub payload: FlowSignal,
}

impl EdgeEnvelope {
    /// 构造信封。
    pub fn new(
        run_id: impl Into<RunId>,
        source_node_id: impl Into<NodeId>,
        source_port: impl Into<String>,
        sequence: u64,
        payload: FlowSignal,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            round_id: None,
            source_node_id: source_node_id.into(),
            source_port: source_port.into(),
            sequence,
            edge_id: None,
            payload,
        }
    }

    /// 附上轮次。
    pub fn with_round_id(mut self, round_id: Option<RoundId>) -> Self {
        self.round_id = round_id;
        self
    }

    /// 附上原始边 ID。
    pub fn with_edge_id(mut self, edge_id: impl Into<EdgeId>) -> Self {
        self.edge_id = Some(edge_id.into());
        self
    }
}
