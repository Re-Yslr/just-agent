//! 工作流地图文档：节点、边、节点配置与视口。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::ids::{ConversationId, EdgeId, NodeId, NodeTypeId};

/// 当前图文档 schema 版本。
pub const SCHEMA_VERSION: u32 = 1;

/// 内置节点类型 ID。
pub const NODE_TYPE_AGENT: &str = "agent";
/// 见 [`NODE_TYPE_AGENT`]。
pub const NODE_TYPE_LOADER: &str = "loader";
/// 见 [`NODE_TYPE_AGENT`]。
pub const NODE_TYPE_RELAY: &str = "relay";
/// 见 [`NODE_TYPE_AGENT`]。
pub const NODE_TYPE_DISPATCH: &str = "dispatch";
/// 见 [`NODE_TYPE_AGENT`]。
pub const NODE_TYPE_MERGE: &str = "merge";
/// 见 [`NODE_TYPE_AGENT`]。
pub const NODE_TYPE_JUDGE: &str = "judge";
/// 见 [`NODE_TYPE_AGENT`]。
pub const NODE_TYPE_PLUGIN: &str = "plugin";

/// 画布坐标。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    /// 构造坐标。
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// 地图视口（供 UI 保存/恢复；领域层不解释其含义）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Viewport {
    pub x: f32,
    pub y: f32,
    pub zoom: f32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self { x: 0.0, y: 0.0, zoom: 1.0 }
    }
}

/// Loader 的四种上下文来源类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoaderType {
    /// 配置文本。
    Prompt,
    /// 文件路径（每次激活读取当前文本）。
    File,
    /// 技能引用。
    Skill,
    /// MCP 引用。
    Mcp,
}

impl LoaderType {
    /// 中文名。
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Prompt => "提示词",
            Self::File => "文件",
            Self::Skill => "技能",
            Self::Mcp => "MCP",
        }
    }
}

/// Loader 节点的类型配置（四种互斥子类型）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "loader_type", rename_all = "snake_case")]
pub enum LoaderConfig {
    /// 固定提示词文本。
    Prompt { text: String },
    /// 文件路径（相对 Workspace 或绝对路径）。
    File { path: String },
    /// 技能引用。
    Skill { skill_id: String },
    /// MCP 引用。
    Mcp { mcp_id: String },
}

impl LoaderConfig {
    /// 提示词 Loader。
    pub fn prompt(text: impl Into<String>) -> Self {
        Self::Prompt { text: text.into() }
    }

    /// 文件 Loader。
    pub fn file(path: impl Into<String>) -> Self {
        Self::File { path: path.into() }
    }

    /// Skill Loader。
    pub fn skill(skill_id: impl Into<String>) -> Self {
        Self::Skill { skill_id: skill_id.into() }
    }

    /// MCP Loader。
    pub fn mcp(mcp_id: impl Into<String>) -> Self {
        Self::Mcp { mcp_id: mcp_id.into() }
    }

    /// 四种子类型之一。
    pub fn loader_type(&self) -> LoaderType {
        match self {
            Self::Prompt { .. } => LoaderType::Prompt,
            Self::File { .. } => LoaderType::File,
            Self::Skill { .. } => LoaderType::Skill,
            Self::Mcp { .. } => LoaderType::Mcp,
        }
    }
}

/// 节点类别（内置类型与插件节点共用；UI 用它分类/配色）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeCategory {
    Agent,
    Loader,
    Relay,
    Dispatch,
    Merge,
    Judge,
    Plugin,
}

impl NodeCategory {
    /// 中文名。
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Agent => "代理",
            Self::Loader => "加载",
            Self::Relay => "中转",
            Self::Dispatch => "分发",
            Self::Merge => "汇合",
            Self::Judge => "判断",
            Self::Plugin => "插件",
        }
    }
}

/// 节点类型配置。节点种类覆盖 agent/loader/relay/dispatch/merge/judge/plugin。
///
/// Agent 节点只保存 `conversation_id`，模型/思考/权限/提示词来自该独立对话，
/// 不在这里复制模型设置。Dispatch 的目标是地图内唯一的 Agent 显示名。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NodeKind {
    /// 代理节点：绑定一条独立普通对话。
    Agent { conversation_id: ConversationId },
    /// 加载节点：把上下文贡献注入相连 Agent。
    Loader { config: LoaderConfig },
    /// 中转节点：纯布线透传。
    Relay,
    /// 分发节点：有序且去重的目标 Agent 名列表；每个目标对应一个动态输出口。
    Dispatch {
        #[serde(default)]
        targets: Vec<String>,
    },
    /// 汇合节点：等待同轮全部有效入边，输出 FlowBatch。
    Merge,
    /// 判断节点：自然语言条件 + 可选模型引用。
    Judge {
        condition: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_ref: Option<String>,
    },
    /// 插件节点：自定义类型 ID 与参数 JSON。
    Plugin {
        #[serde(default)]
        type_id: NodeTypeId,
        #[serde(default = "empty_object")]
        params: Value,
    },
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

impl NodeKind {
    /// 代理节点配置。
    pub fn agent(conversation_id: impl Into<ConversationId>) -> Self {
        Self::Agent { conversation_id: conversation_id.into() }
    }

    /// 加载节点配置。
    pub fn loader(config: LoaderConfig) -> Self {
        Self::Loader { config }
    }

    /// 中转节点。
    pub fn relay() -> Self {
        Self::Relay
    }

    /// 分发节点；目标按给定顺序保存。
    pub fn dispatch(targets: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::Dispatch { targets: targets.into_iter().map(Into::into).collect() }
    }

    /// 汇合节点。
    pub fn merge() -> Self {
        Self::Merge
    }

    /// 判断节点（不指定模型引用）。
    pub fn judge(condition: impl Into<String>) -> Self {
        Self::Judge { condition: condition.into(), model_ref: None }
    }

    /// 插件节点。
    pub fn plugin(type_id: impl Into<NodeTypeId>, params: Value) -> Self {
        Self::Plugin { type_id: type_id.into(), params }
    }

    /// 节点类别。
    pub fn category(&self) -> NodeCategory {
        match self {
            Self::Agent { .. } => NodeCategory::Agent,
            Self::Loader { .. } => NodeCategory::Loader,
            Self::Relay => NodeCategory::Relay,
            Self::Dispatch { .. } => NodeCategory::Dispatch,
            Self::Merge => NodeCategory::Merge,
            Self::Judge { .. } => NodeCategory::Judge,
            Self::Plugin { .. } => NodeCategory::Plugin,
        }
    }

    /// 用于查询节点描述协议的 type id：内置类型为固定名，插件为贡献的 type_id。
    pub fn type_id(&self) -> NodeTypeId {
        match self {
            Self::Agent { .. } => NodeTypeId::from(NODE_TYPE_AGENT),
            Self::Loader { .. } => NodeTypeId::from(NODE_TYPE_LOADER),
            Self::Relay => NodeTypeId::from(NODE_TYPE_RELAY),
            Self::Dispatch { .. } => NodeTypeId::from(NODE_TYPE_DISPATCH),
            Self::Merge => NodeTypeId::from(NODE_TYPE_MERGE),
            Self::Judge { .. } => NodeTypeId::from(NODE_TYPE_JUDGE),
            Self::Plugin { type_id, .. } => type_id.clone(),
        }
    }

    /// 是否是 Agent 节点。
    pub fn is_agent(&self) -> bool {
        matches!(self, Self::Agent { .. })
    }
}

/// 图上的一条边：从源节点的输出口连到目标节点的输入口。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PortRef {
    pub node_id: NodeId,
    pub port: String,
}

impl PortRef {
    /// 构造端口引用。
    pub fn new(node_id: impl Into<NodeId>, port: impl Into<String>) -> Self {
        Self { node_id: node_id.into(), port: port.into() }
    }
}

/// 节点：稳定 ID、唯一显示名、画布坐标、启用/旁路状态和类型配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowNode {
    pub id: NodeId,
    pub name: String,
    #[serde(default)]
    pub position: Point,
    /// false 表示在该节点的右键菜单里被屏蔽（Bypass/旁路）；Run 快照求值时处理。
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(flatten)]
    pub kind: NodeKind,
}

fn default_enabled() -> bool {
    true
}

impl FlowNode {
    /// 新建一个启用节点（位置 0,0）。
    pub fn new(id: impl Into<NodeId>, name: impl Into<String>, kind: NodeKind) -> Self {
        Self { id: id.into(), name: name.into(), position: Point::default(), enabled: true, kind }
    }

    /// 设置位置。
    pub fn with_position(mut self, position: Point) -> Self {
        self.position = position;
        self
    }

    /// 设置是否启用。
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// 是否是启用的 Agent 节点。
    pub fn is_enabled_agent(&self) -> bool {
        self.enabled && self.kind.is_agent()
    }

    /// 若为 Agent 节点，返回其绑定的对话 ID。
    pub fn conversation_id(&self) -> Option<&ConversationId> {
        match &self.kind {
            NodeKind::Agent { conversation_id } => Some(conversation_id),
            _ => None,
        }
    }
}

/// 边：从输出口 `from` 到输入口 `to`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowEdge {
    pub id: EdgeId,
    pub from: PortRef,
    pub to: PortRef,
}

impl FlowEdge {
    /// 构造边。
    pub fn new(id: impl Into<EdgeId>, from: PortRef, to: PortRef) -> Self {
        Self { id: id.into(), from, to }
    }
}

/// 工作流地图文档。
///
/// 每个 Workspace 一张；`leader_node_id` 指向启用的 Agent 节点。
/// 文档是纯数据，保存/加载与 revision 并发控制由 repository 实现。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkflowDocument {
    pub schema_version: u32,
    pub revision: u64,
    /// 唯一首领节点；未指定时为 None（validate_graph 会报 LeaderMissing）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leader_node_id: Option<NodeId>,
    pub nodes: Vec<FlowNode>,
    pub edges: Vec<FlowEdge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewport: Option<Viewport>,
}

impl Default for WorkflowDocument {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            revision: 0,
            leader_node_id: None,
            nodes: Vec::new(),
            edges: Vec::new(),
            viewport: None,
        }
    }
}

impl WorkflowDocument {
    /// 新建空地图（schema_version=1，revision=0）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 按节点 ID 查找（返回第一个匹配）。
    pub fn node(&self, id: &NodeId) -> Option<&FlowNode> {
        self.nodes.iter().find(|node| &node.id == id)
    }

    /// 按节点 ID 可变查找。
    pub fn node_mut(&mut self, id: &NodeId) -> Option<&mut FlowNode> {
        self.nodes.iter_mut().find(|node| &node.id == id)
    }

    /// 按显示名精确查找。
    pub fn node_by_name(&self, name: &str) -> Option<&FlowNode> {
        self.nodes.iter().find(|node| node.name == name)
    }

    /// 按边 ID 查找。
    pub fn edge(&self, id: &EdgeId) -> Option<&FlowEdge> {
        self.edges.iter().find(|edge| &edge.id == id)
    }

    /// 追加节点（不校验重复；保存前调用 validate_graph）。
    pub fn push_node(&mut self, node: FlowNode) -> &mut Self {
        self.nodes.push(node);
        self
    }

    /// 追加边（不校验重复；保存前调用 validate_graph）。
    pub fn push_edge(&mut self, edge: FlowEdge) -> &mut Self {
        self.edges.push(edge);
        self
    }

    /// 设置首领节点 ID（不校验目标是否存在）。
    pub fn set_leader(&mut self, leader: impl Into<NodeId>) -> &mut Self {
        self.leader_node_id = Some(leader.into());
        self
    }
}
