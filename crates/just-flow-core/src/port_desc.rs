//! 端口与节点类型描述协议：内置节点和第三方插件节点共用同一结构。
//!
//! 默认输出可 fan-out、输入可多连；只有显式 `multi = false` 的端口是唯一端口。

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::graph::{
    FlowNode, NODE_TYPE_AGENT, NODE_TYPE_DISPATCH, NODE_TYPE_JUDGE, NODE_TYPE_LOADER, NODE_TYPE_MERGE,
    NODE_TYPE_RELAY, NodeCategory, NodeKind,
};
use crate::ids::NodeTypeId;
use just_contracts::ServiceError;

/// Agent 数据输入口。
pub const PORT_INPUT: &str = "input";
/// Agent 输出口（其它单输出节点也用这个约定名）。
pub const PORT_OUTPUT: &str = "output";
/// Agent 上下文输入口 / Loader 上下文输出口。
pub const PORT_CONTEXT: &str = "context";
/// Judge 的 yes 出口。
pub const PORT_YES: &str = "yes";
/// Judge 的 no 出口。
pub const PORT_NO: &str = "no";

/// 端口数据类型。
///
/// `Flow` 是内置数据端口的通用类型（FlowValue 或 FlowBatch）；`Context` 只用于
/// Loader → Agent.context 的上下文贡献，不参与触发/等待。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortDataType {
    /// 任意类型（插件可声明）。
    Any,
    /// 通用数据流：FlowValue 或 FlowBatch。
    Flow,
    /// 纯文本。
    Text,
    /// 结构化 JSON。
    Json,
    /// FlowBatch（汇合节点输出）。
    Batch,
    /// 上下文贡献（Loader → Agent context）。
    Context,
}

impl PortDataType {
    /// 源端口类型 `self` 能否连接到目标端口类型 `other`。
    ///
    /// - `Any` 与任何类型兼容；
    /// - 相同类型兼容；
    /// - `Flow` 与 `Text`/`Json`/`Batch` 互相兼容（它们都是带值的数据）；
    /// - `Context` 只与 `Context`/`Any` 兼容，不能连到普通数据口，反之亦然。
    pub fn is_compatible_with(self, other: PortDataType) -> bool {
        if self == other || self == Self::Any || other == Self::Any {
            return true;
        }
        matches!(
            (self, other),
            (Self::Flow, Self::Text | Self::Json | Self::Batch)
                | (Self::Text | Self::Json | Self::Batch, Self::Flow)
        )
    }

    /// 中文显示名。
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Any => "任意",
            Self::Flow => "数据",
            Self::Text => "文本",
            Self::Json => "JSON",
            Self::Batch => "批值",
            Self::Context => "上下文",
        }
    }
}

/// 端口描述：名称、数据类型、是否允许多连、说明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortDescriptor {
    pub name: String,
    pub data_type: PortDataType,
    #[serde(default = "default_multi")]
    pub multi: bool,
    #[serde(default)]
    pub description: String,
}

fn default_multi() -> bool {
    true
}

impl PortDescriptor {
    /// 新建端口（默认 `multi = true`，允许 fan-out / 多连）。
    pub fn new(name: impl Into<String>, data_type: PortDataType) -> Self {
        Self { name: name.into(), data_type, multi: true, description: String::new() }
    }

    /// 新建唯一端口（`multi = false`，显式声明只能连一条边）。
    pub fn unique(name: impl Into<String>, data_type: PortDataType) -> Self {
        Self { multi: false, ..Self::new(name, data_type) }
    }

    /// 设置 multi。
    pub fn with_multi(mut self, multi: bool) -> Self {
        self.multi = multi;
        self
    }

    /// 设置说明。
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }
}

/// 一个节点的输入/输出端口集合（Dispatch 的动态口由注册表按目标生成）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodePorts {
    #[serde(default)]
    pub inputs: Vec<PortDescriptor>,
    #[serde(default)]
    pub outputs: Vec<PortDescriptor>,
}

impl NodePorts {
    /// 按名查输入端口。
    pub fn input(&self, name: &str) -> Option<&PortDescriptor> {
        self.inputs.iter().find(|port| port.name == name)
    }

    /// 按名查输出端口。
    pub fn output(&self, name: &str) -> Option<&PortDescriptor> {
        self.outputs.iter().find(|port| port.name == name)
    }
}

/// 节点类型描述。内置节点与第三方插件节点都用这一结构。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeTypeDescriptor {
    /// 类型 ID：内置为 `agent`/`loader`/...，插件为带插件前缀的 ID。
    pub type_id: NodeTypeId,
    /// 中文显示名。
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub category: NodeCategory,
    #[serde(default)]
    pub inputs: Vec<PortDescriptor>,
    #[serde(default)]
    pub outputs: Vec<PortDescriptor>,
    /// 参数 JSON Schema（核心子集，根必须是 object）。
    #[serde(default = "default_params_schema")]
    pub params_schema: serde_json::Value,
    /// 被屏蔽时能否把上游直连下游（需同时满足单入单出且类型兼容）。
    #[serde(default)]
    pub bypassable: bool,
}

fn default_params_schema() -> serde_json::Value {
    json!({ "type": "object" })
}

/// 判断一个 type id 是否是内置保留节点类型名。
pub fn is_builtin_type_id(type_id: &str) -> bool {
    matches!(
        type_id,
        NODE_TYPE_AGENT
            | NODE_TYPE_LOADER
            | NODE_TYPE_RELAY
            | NODE_TYPE_DISPATCH
            | NODE_TYPE_MERGE
            | NODE_TYPE_JUDGE
    )
}

/// 节点类型注册表：内置描述 + 动态注入的插件节点描述。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NodeTypeRegistry {
    entries: BTreeMap<NodeTypeId, NodeTypeDescriptor>,
}

impl NodeTypeRegistry {
    /// 空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 只含内置节点类型的注册表。
    pub fn builtin() -> Self {
        let mut registry = Self::new();
        for descriptor in builtin_node_types() {
            registry.entries.insert(descriptor.type_id.clone(), descriptor);
        }
        registry
    }

    /// 注册一个插件/自定义节点类型描述。
    ///
    /// 校验：type id 非空且不是内置保留名、不重复；显示名非空；输入/输出端口名非空且
    /// 各自不重复；参数 schema 根必须是 object。
    pub fn register(&mut self, descriptor: NodeTypeDescriptor) -> Result<(), ServiceError> {
        let id = descriptor.type_id.as_str().to_string();
        if id.trim().is_empty() {
            return Err(ServiceError::invalid_input("节点类型 id 不能为空"));
        }
        if is_builtin_type_id(&id) {
            return Err(ServiceError::conflict(format!("节点类型 id `{id}` 是内置保留名")));
        }
        if self.entries.contains_key(&descriptor.type_id) {
            return Err(ServiceError::conflict(format!("节点类型 id `{id}` 已注册")));
        }
        if descriptor.name.trim().is_empty() {
            return Err(ServiceError::invalid_input(format!("节点类型 `{id}` 缺少显示名")));
        }
        for (direction, ports) in [("输入", &descriptor.inputs), ("输出", &descriptor.outputs)] {
            let mut seen: HashSet<&str> = HashSet::new();
            for port in ports {
                if port.name.trim().is_empty() {
                    return Err(ServiceError::invalid_input(format!(
                        "节点类型 `{id}` 的{direction}口名不能为空"
                    )));
                }
                if !seen.insert(port.name.as_str()) {
                    return Err(ServiceError::invalid_input(format!(
                        "节点类型 `{id}` 的{direction}口 `{}` 重复",
                        port.name
                    )));
                }
            }
        }
        if !descriptor.params_schema.is_object() {
            return Err(ServiceError::invalid_input(format!(
                "参数 Schema 无效：节点类型 `{id}` 的 params_schema 根必须是 object"
            )));
        }
        self.entries.insert(descriptor.type_id.clone(), descriptor);
        Ok(())
    }

    /// 按 type id 查找（原生 ID 类型）。
    pub fn get(&self, type_id: &NodeTypeId) -> Option<&NodeTypeDescriptor> {
        self.entries.get(type_id)
    }

    /// 按字符串 type id 查找。
    pub fn get_by_str(&self, type_id: &str) -> Option<&NodeTypeDescriptor> {
        self.entries.get(&NodeTypeId::from(type_id))
    }

    /// 是否包含某个 type id。
    pub fn contains(&self, type_id: &str) -> bool {
        self.get_by_str(type_id).is_some()
    }

    /// 所有描述（按 type id 排序）。
    pub fn list(&self) -> Vec<&NodeTypeDescriptor> {
        self.entries.values().collect()
    }

    /// 解析节点对应的描述；插件节点按配置里的 `type_id` 查找。
    pub fn descriptor_for_node(&self, node: &FlowNode) -> Option<&NodeTypeDescriptor> {
        self.get(&node.kind.type_id())
    }

    /// 计算节点的实际端口：
    /// - 内置的 Dispatch 按 `targets` 顺序生成每个目标一个输出口（端口名 = 目标 Agent 名）；
    /// - 其余节点使用描述的静态输入/输出口。
    pub fn ports_for_node(&self, node: &FlowNode) -> Result<NodePorts, ServiceError> {
        let type_id = node.kind.type_id();
        let descriptor = self
            .get(&type_id)
            .ok_or_else(|| ServiceError::not_found(format!("未注册的节点类型 `{type_id}`")))?;
        if let NodeKind::Dispatch { targets } = &node.kind {
            let outputs = targets
                .iter()
                .map(|target| {
                    PortDescriptor::new(target.clone(), PortDataType::Flow)
                        .with_description(format!("分发给目标 `{target}`"))
                })
                .collect();
            return Ok(NodePorts { inputs: descriptor.inputs.clone(), outputs });
        }
        Ok(NodePorts { inputs: descriptor.inputs.clone(), outputs: descriptor.outputs.clone() })
    }
}

/// 全部内置节点类型描述（agent/loader/relay/dispatch/merge/judge）。
pub fn builtin_node_types() -> Vec<NodeTypeDescriptor> {
    vec![
        NodeTypeDescriptor {
            type_id: NodeTypeId::from(NODE_TYPE_AGENT),
            name: "代理".to_string(),
            description: "对应一条独立普通对话；在自身 Loop 中完成任务并输出结果".to_string(),
            category: NodeCategory::Agent,
            inputs: vec![
                PortDescriptor::new(PORT_INPUT, PortDataType::Flow)
                    .with_description("数据输入；按全部入边到齐触发"),
                PortDescriptor::new(PORT_CONTEXT, PortDataType::Context)
                    .with_description("上下文输入；只接 Loader，不参与触发/等待"),
            ],
            outputs: vec![
                PortDescriptor::new(PORT_OUTPUT, PortDataType::Flow).with_description("结果广播到全部下游"),
            ],
            params_schema: json!({
                "type": "object",
                "required": ["conversation_id"],
                "properties": {
                    "conversation_id": { "type": "string", "minLength": 1 }
                },
                "additionalProperties": false
            }),
            bypassable: false,
        },
        NodeTypeDescriptor {
            type_id: NodeTypeId::from(NODE_TYPE_LOADER),
            name: "加载".to_string(),
            description: "把提示词、文件、Skill 或 MCP 作为上下文贡献在 Agent 激活前注入".to_string(),
            category: NodeCategory::Loader,
            inputs: vec![],
            outputs: vec![
                PortDescriptor::new(PORT_CONTEXT, PortDataType::Context)
                    .with_description("上下文贡献；只接 Agent.context"),
            ],
            params_schema: json!({
                "type": "object",
                "required": ["loader_type"],
                "properties": {
                    "loader_type": { "type": "string", "enum": ["prompt", "file", "skill", "mcp"] },
                    "text": { "type": "string" },
                    "path": { "type": "string" },
                    "skill_id": { "type": "string" },
                    "mcp_id": { "type": "string" }
                },
                "additionalProperties": false
            }),
            bypassable: false,
        },
        NodeTypeDescriptor {
            type_id: NodeTypeId::from(NODE_TYPE_RELAY),
            name: "中转".to_string(),
            description: "纯布线中转，原样透传".to_string(),
            category: NodeCategory::Relay,
            inputs: vec![
                PortDescriptor::new(PORT_INPUT, PortDataType::Flow)
                    .with_description("输入；多条入边时按边序组成 FlowBatch"),
            ],
            outputs: vec![PortDescriptor::new(PORT_OUTPUT, PortDataType::Flow).with_description("原样透传")],
            params_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            bypassable: true,
        },
        NodeTypeDescriptor {
            type_id: NodeTypeId::from(NODE_TYPE_DISPATCH),
            name: "分发".to_string(),
            description: "把首领的提示词按目标 Agent 名派发；每个目标一个动态输出口".to_string(),
            category: NodeCategory::Dispatch,
            inputs: vec![
                PortDescriptor::new(PORT_INPUT, PortDataType::Flow).with_description("首领回合输入"),
            ],
            outputs: vec![],
            params_schema: json!({
                "type": "object",
                "required": ["targets"],
                "properties": {
                    "targets": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 }
                    }
                },
                "additionalProperties": false
            }),
            bypassable: false,
        },
        NodeTypeDescriptor {
            type_id: NodeTypeId::from(NODE_TYPE_MERGE),
            name: "汇合".to_string(),
            description: "等待同一轮全部有效入边到齐，按输入顺序输出带来源的 FlowBatch".to_string(),
            category: NodeCategory::Merge,
            inputs: vec![
                PortDescriptor::new(PORT_INPUT, PortDataType::Flow)
                    .with_description("多入边；按输入边的稳定顺序汇合"),
            ],
            outputs: vec![
                PortDescriptor::new(PORT_OUTPUT, PortDataType::Batch).with_description("FlowBatch"),
            ],
            params_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            bypassable: false,
        },
        NodeTypeDescriptor {
            type_id: NodeTypeId::from(NODE_TYPE_JUDGE),
            name: "判断".to_string(),
            description: "按自然语言条件输出结构化 yes/no + reason；只向对应出口发送原值".to_string(),
            category: NodeCategory::Judge,
            inputs: vec![
                PortDescriptor::new(PORT_INPUT, PortDataType::Flow).with_description("待判断的值/批值"),
            ],
            outputs: vec![
                PortDescriptor::new(PORT_YES, PortDataType::Flow).with_description("条件成立"),
                PortDescriptor::new(PORT_NO, PortDataType::Flow)
                    .with_description("条件不成立；另一出口收到 Skipped"),
            ],
            params_schema: json!({
                "type": "object",
                "required": ["condition"],
                "properties": {
                    "condition": { "type": "string", "minLength": 1 },
                    "model_ref": { "type": "string" }
                },
                "additionalProperties": false
            }),
            bypassable: false,
        },
    ]
}
