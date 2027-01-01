//! 工作流节点贡献：清单校验、节点类型注册与查询。
//!
//! plugin.json 的 contributes.workflowNodes 每一项声明一个带插件前缀的节点类型；
//! 校验后转换成 just-flow-core 的 NodeTypeDescriptor，内置与第三方节点共享同一份
//! 端口描述与参数 Schema 校验子集。清单贡献保留原始 JSON 值，逐项校验：坏项只
//! 产生诊断并被跳过，同插件其它贡献和合法节点仍然可用。
//!
//! 设计取舍参考了 pi 包清单的显式资源声明、pi-gpui 的延迟加载/稳定 id 与
//! OpenCode 的“无效更新保留旧有效定义”思路，但不引入宿主外部运行时。

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use just_flow_core::{
    is_builtin_type_id, validate_schema, NodeCategory, NodeTypeDescriptor, NodeTypeId, NodeTypeRegistry,
    PortDataType, PortDescriptor, SchemaErrorKind, ServiceError,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::manifest::{Diagnostic, DiagnosticKind, PluginCatalog, PluginManifest};

/// 工作流节点调用的默认 JSONL 方法名；可由每一项的 entry.method 覆盖。
pub const WORKFLOW_INVOKE_METHOD: &str = "workflow.invoke";
/// 保留给内置语义的端口名：Context 语义（context）与 Judge 分支（yes/no）。
///
/// input/output 是通用数据口的常规命名，允许插件节点使用（与 just-flow-core
/// 内置测试插件的惯例一致）。
pub const RESERVED_WORKFLOW_PORT_NAMES: [&str; 3] = ["context", "yes", "no"];

const ENTRY_METHOD_MAX_CHARS: usize = 128;
const NODE_KEYS: [&str; 8] =
    ["id", "name", "description", "inputs", "outputs", "paramsSchema", "entry", "bypassable"];
const PORT_KEYS: [&str; 4] = ["name", "dataType", "multi", "description"];

fn default_multi() -> bool {
    true
}

fn default_params_schema() -> Value {
    json!({ "type": "object" })
}

/// 工作流端口声明（plugin.json 的 workflowNodes[].inputs/outputs[]）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowPort {
    /// 端口名；同方向内唯一、非空。
    pub name: String,
    /// 数据类型，取 core 的 any/flow/text/json/batch（context 仅内置使用）。
    pub data_type: PortDataType,
    /// 是否允许多条边连接；缺省 true，与 core 的 PortDescriptor 一致。
    #[serde(default = "default_multi")]
    pub multi: bool,
    /// 可读说明。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// 工作流节点的可选入口信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowNodeEntry {
    /// 宿主向插件发 JSONL request 时使用的 method。
    #[serde(default = "default_entry_method")]
    pub method: String,
}

fn default_entry_method() -> String {
    WORKFLOW_INVOKE_METHOD.to_string()
}

/// 一个已校验通过的工作流节点定义：节点描述 + 所属插件 + 入口方法。
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowNodeDefinition {
    /// 声明它的插件 id。
    pub plugin_id: String,
    /// 可直接交给 just-flow-core 的节点描述（category 固定为 Plugin）。
    pub descriptor: NodeTypeDescriptor,
    /// 调用插件时使用的 JSONL method。
    pub entry_method: String,
}

impl WorkflowNodeDefinition {
    /// 节点类型 id（带插件前缀）。
    pub fn node_type_id(&self) -> &NodeTypeId {
        &self.descriptor.type_id
    }

    /// 入口方法名。
    pub fn entry_method(&self) -> &str {
        &self.entry_method
    }
}

/// 节点类型注册表：只保存校验通过的第三方工作流节点，按 type id 排序。
///
/// 与 ContributionRegistry 分开：workflowNodes 是节点类型描述而非界面贡献，
/// 也不参与旧的 action 路由；UI/引擎通过 list/get 查询，再按需 register_into
/// 注入 just-flow-core 的 NodeTypeRegistry。
#[derive(Debug, Clone, Default)]
pub struct WorkflowNodeRegistry {
    entries: BTreeMap<NodeTypeId, WorkflowNodeDefinition>,
}

impl WorkflowNodeRegistry {
    /// 空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 已注册节点数量。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 按 type id 查询节点详情。
    pub fn get(&self, type_id: &str) -> Option<&WorkflowNodeDefinition> {
        self.entries.get(&NodeTypeId::from(type_id))
    }

    /// 全部节点定义，按 type id 稳定排序。
    pub fn list(&self) -> Vec<&WorkflowNodeDefinition> {
        self.entries.values().collect()
    }

    /// 某个插件声明的全部节点定义，按 type id 稳定排序。
    pub fn list_by_plugin(&self, plugin_id: &str) -> Vec<&WorkflowNodeDefinition> {
        self.entries.values().filter(|entry| entry.plugin_id == plugin_id).collect()
    }

    /// 全部节点描述副本，便于直接展示或交给引擎。
    pub fn descriptors(&self) -> Vec<NodeTypeDescriptor> {
        self.entries.values().map(|entry| entry.descriptor.clone()).collect()
    }

    /// 注册/替换一个清单的合法节点，返回逐项诊断。
    ///
    /// - 同一插件重复注册是幂等的：先移除该插件的旧节点，再写入本次合法节点；
    /// - 单个节点无效只产生诊断并跳过，其他合法节点仍然注册；
    /// - 与其它插件（或本清单内前面的合法节点）重复的 type id 产生
    ///   DuplicateWorkflowNode 诊断，保留先注册者。
    pub fn register_manifest(&mut self, manifest: &PluginManifest) -> Vec<Diagnostic> {
        let path = manifest_diagnostic_path(manifest);
        let (definitions, mut diagnostics) = parse_manifest_workflow_nodes(manifest);
        self.remove_plugin(&manifest.id);
        let mut core_check = NodeTypeRegistry::new();
        for definition in definitions {
            let type_id = definition.descriptor.type_id.as_str().to_string();
            if let Err(error) = core_check.register(definition.descriptor.clone()) {
                diagnostics.push(Diagnostic::new(
                    path.clone(),
                    DiagnosticKind::InvalidWorkflowNode,
                    format!("工作流节点类型 {type_id} 未被核心描述协议接受：{}", error.message()),
                ));
                continue;
            }
            if let Some(existing) = self.entries.get(&definition.descriptor.type_id) {
                diagnostics.push(Diagnostic::new(
                    path.clone(),
                    DiagnosticKind::DuplicateWorkflowNode,
                    format!(
                        "工作流节点类型 id {} 已被插件 {} 注册，插件 {} 的该项已跳过",
                        type_id, existing.plugin_id, definition.plugin_id
                    ),
                ));
                continue;
            }
            self.entries.insert(definition.descriptor.type_id.clone(), definition);
        }
        diagnostics
    }

    /// 按 catalog.plugins（已按插件 id 排序）依次注册，合并全部诊断。
    pub fn register_catalog(&mut self, catalog: &PluginCatalog) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        for manifest in &catalog.plugins {
            diagnostics.extend(self.register_manifest(manifest));
        }
        diagnostics
    }

    /// 移除某个插件的全部节点，返回移除数量。
    pub fn remove_plugin(&mut self, plugin_id: &str) -> usize {
        let before = self.entries.len();
        self.entries.retain(|_, definition| definition.plugin_id != plugin_id);
        before - self.entries.len()
    }

    /// 把全部节点原子注入 just-flow-core 的 NodeTypeRegistry。
    ///
    /// 先写入克隆再替换，任何一项与目标注册表冲突都不会留下半注册状态。
    pub fn register_into(&self, target: &mut NodeTypeRegistry) -> Result<(), ServiceError> {
        let mut next = target.clone();
        for definition in self.entries.values() {
            next.register(definition.descriptor.clone())?;
        }
        *target = next;
        Ok(())
    }
}

/// 解析清单的全部 workflowNodes，返回合法定义与逐项诊断。
pub(crate) fn parse_manifest_workflow_nodes(
    manifest: &PluginManifest,
) -> (Vec<WorkflowNodeDefinition>, Vec<Diagnostic>) {
    let path = manifest_diagnostic_path(manifest);
    let raw_items = match &manifest.contributes.workflow_nodes {
        None => return (Vec::new(), Vec::new()),
        Some(Value::Array(items)) => items,
        Some(other) => {
            return (
                Vec::new(),
                vec![Diagnostic::new(
                    path,
                    DiagnosticKind::InvalidWorkflowNode,
                    format!(
                        "workflowNodes 必须是数组，收到{}；该插件的其它贡献和合法节点仍然可用",
                        json_type_name(other)
                    ),
                )],
            );
        }
    };
    if raw_items.is_empty() {
        return (Vec::new(), Vec::new());
    }
    if !manifest.is_startable() {
        return (
            Vec::new(),
            vec![Diagnostic::new(
                path,
                DiagnosticKind::InvalidWorkflowNode,
                "插件声明了 workflowNodes，但缺少可执行的 run 命令".to_string(),
            )],
        );
    }
    let mut definitions = Vec::new();
    let mut diagnostics = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (index, raw) in raw_items.iter().enumerate() {
        let position = index + 1;
        match parse_workflow_node(&manifest.id, raw) {
            Ok(definition) => {
                let type_id = definition.descriptor.type_id.as_str().to_string();
                if seen.insert(type_id.clone()) {
                    definitions.push(definition);
                } else {
                    diagnostics.push(Diagnostic::new(
                        path.clone(),
                        DiagnosticKind::DuplicateWorkflowNode,
                        format!("第 {position} 个工作流节点的类型 id {type_id} 在同一插件内重复，已跳过"),
                    ));
                }
            }
            Err((kind, message)) => diagnostics.push(Diagnostic::new(
                path.clone(),
                kind,
                format!("第 {position} 个工作流节点无效：{message}"),
            )),
        }
    }
    (definitions, diagnostics)
}

/// 校验单个 workflowNodes 项并转换为节点定义。
///
/// 失败返回 (DiagnosticKind, 中文原因)；不 panic、不访问文件系统。
pub fn parse_workflow_node(
    plugin_id: &str,
    raw: &Value,
) -> Result<WorkflowNodeDefinition, (DiagnosticKind, String)> {
    let object = raw.as_object().ok_or_else(|| invalid("节点声明必须是 JSON 对象"))?;
    reject_unknown_keys(object, &NODE_KEYS, "节点声明")?;

    let id = required_string(object, "id")?;
    if id.trim().is_empty() {
        return Err(invalid("缺少节点类型 id"));
    }
    if id != id.trim() {
        return Err(invalid(format!("节点类型 id {id} 不能包含首尾空白")));
    }
    let prefix = format!("{plugin_id}.");
    if !id.starts_with(&prefix) || id.len() == prefix.len() {
        return Err((
            DiagnosticKind::IdPrefixViolation,
            format!("节点类型 id {id} 必须以插件 id 前缀 {prefix} 开头，且前缀后还要有内容"),
        ));
    }
    if is_builtin_type_id(&id) {
        return Err(invalid(format!("节点类型 id {id} 是内置保留名，不能用于工作流插件节点")));
    }

    let name = required_string(object, "name")?;
    if name.trim().is_empty() {
        return Err(invalid("缺少显示名 name"));
    }
    let description = optional_string(object, "description")?.unwrap_or_default();
    let inputs = parse_ports(object.get("inputs"), "inputs")?;
    let outputs = parse_ports(object.get("outputs"), "outputs")?;
    let params_schema = parse_params_schema(object.get("paramsSchema"))?;
    let entry_method = parse_entry(object.get("entry"))?;
    let bypassable = parse_optional_bool(object, "bypassable")?.unwrap_or(false);

    let descriptor = NodeTypeDescriptor {
        type_id: NodeTypeId::from(id.as_str()),
        name,
        description,
        category: NodeCategory::Plugin,
        inputs: inputs.into_iter().map(to_core_port).collect(),
        outputs: outputs.into_iter().map(to_core_port).collect(),
        params_schema,
        bypassable,
    };
    let mut core_check = NodeTypeRegistry::new();
    core_check
        .register(descriptor.clone())
        .map_err(|error| invalid(format!("节点类型 {id} 的描述无效：{}", error.message())))?;
    Ok(WorkflowNodeDefinition { plugin_id: plugin_id.to_string(), descriptor, entry_method })
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "布尔值",
        Value::Number(_) => "数字",
        Value::String(_) => "字符串",
        Value::Array(_) => "数组",
        Value::Object(_) => "对象",
    }
}

fn manifest_diagnostic_path(manifest: &PluginManifest) -> PathBuf {
    let dir = manifest.dir();
    if dir.as_os_str().is_empty() {
        PathBuf::from("plugin.json")
    } else {
        dir.join("plugin.json")
    }
}

fn invalid(message: impl Into<String>) -> (DiagnosticKind, String) {
    (DiagnosticKind::InvalidWorkflowNode, message.into())
}

fn reject_unknown_keys(
    object: &Map<String, Value>,
    allowed: &[&str],
    context: &str,
) -> Result<(), (DiagnosticKind, String)> {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(invalid(format!("{context}包含未知字段 {key}")));
        }
    }
    Ok(())
}

fn required_string(object: &Map<String, Value>, key: &str) -> Result<String, (DiagnosticKind, String)> {
    optional_string(object, key)?.ok_or_else(|| invalid(format!("缺少字符串字段 {key}")))
}

fn optional_string(
    object: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, (DiagnosticKind, String)> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(invalid(format!("字段 {key} 必须是字符串"))),
    }
}

fn parse_optional_bool(
    object: &Map<String, Value>,
    key: &str,
) -> Result<Option<bool>, (DiagnosticKind, String)> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(invalid(format!("字段 {key} 必须是布尔值"))),
    }
}

fn parse_ports(value: Option<&Value>, field: &str) -> Result<Vec<WorkflowPort>, (DiagnosticKind, String)> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let items = value.as_array().ok_or_else(|| invalid(format!("字段 {field} 必须是数组")))?;
    let mut ports = Vec::new();
    let mut seen = HashSet::new();
    for (index, item) in items.iter().enumerate() {
        let position = index + 1;
        let object =
            item.as_object().ok_or_else(|| invalid(format!("{field} 第 {position} 项必须是 JSON 对象")))?;
        reject_unknown_keys(object, &PORT_KEYS, &format!("{field} 第 {position} 项"))?;
        let name = required_string(object, "name")
            .map_err(|(_, message)| invalid(format!("{field} 第 {position} 项：{message}")))?;
        if name.trim().is_empty() {
            return Err(invalid(format!("{field} 第 {position} 项的端口名不能为空")));
        }
        if name != name.trim() {
            return Err(invalid(format!("{field} 第 {position} 项的端口名 {name} 不能包含首尾空白")));
        }
        if RESERVED_WORKFLOW_PORT_NAMES.iter().any(|reserved| reserved.eq_ignore_ascii_case(&name)) {
            return Err(invalid(format!(
                "{field} 第 {position} 项的端口名 {name} 与保留端口名冲突（context/yes/no 为内置语义保留）"
            )));
        }
        if !seen.insert(name.clone()) {
            return Err(invalid(format!("{field} 中的端口名 {name} 重复")));
        }
        let data_type = match object.get("dataType") {
            None => return Err(invalid(format!("{field} 第 {position} 项缺少 dataType"))),
            Some(Value::String(raw_type)) => match raw_type.as_str() {
                "any" => PortDataType::Any,
                "flow" => PortDataType::Flow,
                "text" => PortDataType::Text,
                "json" => PortDataType::Json,
                "batch" => PortDataType::Batch,
                "context" => {
                    return Err(invalid(format!(
                        "{field} 第 {position} 项的 dataType 不能是 context：上下文端口保留给内置 Loader/Agent"
                    )));
                }
                other => {
                    return Err(invalid(format!(
                        "{field} 第 {position} 项的 dataType={other} 不受支持（可用 any/flow/text/json/batch）"
                    )));
                }
            },
            Some(_) => return Err(invalid(format!("{field} 第 {position} 项的 dataType 必须是字符串"))),
        };
        let multi = parse_optional_bool(object, "multi")
            .map_err(|(_, message)| invalid(format!("{field} 第 {position} 项：{message}")))?
            .unwrap_or(true);
        let description = optional_string(object, "description")
            .map_err(|(_, message)| invalid(format!("{field} 第 {position} 项：{message}")))?
            .unwrap_or_default();
        ports.push(WorkflowPort { name, data_type, multi, description });
    }
    Ok(ports)
}

fn parse_params_schema(value: Option<&Value>) -> Result<Value, (DiagnosticKind, String)> {
    let Some(value) = value else {
        return Ok(default_params_schema());
    };
    let schema_invalid =
        |message: String| (DiagnosticKind::InvalidParamSchema, format!("参数 Schema 无效：{message}"));
    if !value.is_object() {
        return Err(schema_invalid("paramsSchema 的根必须是 JSON 对象".to_string()));
    }
    let diagnostics = validate_schema(value, &Value::Null);
    let structure_errors: Vec<String> = diagnostics
        .into_iter()
        .filter(|diagnostic| diagnostic.kind == SchemaErrorKind::InvalidSchema)
        .map(|diagnostic| format!("{}：{}", diagnostic.path, diagnostic.message))
        .collect();
    if !structure_errors.is_empty() {
        return Err(schema_invalid(structure_errors.join("；")));
    }
    match value.get("type") {
        Some(Value::String(kind)) if kind == "object" => {}
        Some(Value::String(kind)) => {
            return Err(schema_invalid(format!("paramsSchema 根 type 必须是 object，收到 {kind}")));
        }
        Some(_) => {
            return Err(schema_invalid("paramsSchema 根 type 必须是字符串 object".to_string()));
        }
        None => {
            return Err(schema_invalid("paramsSchema 根必须声明 type 为 object".to_string()));
        }
    }
    Ok(value.clone())
}

fn parse_entry(value: Option<&Value>) -> Result<String, (DiagnosticKind, String)> {
    let method = match value {
        None | Some(Value::Null) => return Ok(default_entry_method()),
        Some(Value::String(method)) => method.clone(),
        Some(Value::Object(object)) => {
            for key in object.keys() {
                if key != "method" {
                    return Err(invalid(format!("entry 包含未知字段 {key}")));
                }
            }
            match object.get("method") {
                None => return Ok(default_entry_method()),
                Some(Value::String(method)) => method.clone(),
                Some(_) => return Err(invalid("entry.method 必须是字符串")),
            }
        }
        Some(_) => {
            return Err(invalid("entry 必须是对象（例如 {\"method\":\"workflow.invoke\"}）或方法字符串"))
        }
    };
    if method.trim().is_empty() {
        return Err(invalid("入口方法 method 不能为空"));
    }
    if method != method.trim() {
        return Err(invalid(format!("入口方法 {method} 不能包含首尾空白")));
    }
    if method.chars().count() > ENTRY_METHOD_MAX_CHARS {
        return Err(invalid(format!("入口方法长度不能超过 {ENTRY_METHOD_MAX_CHARS} 个字符")));
    }
    if method.chars().any(char::is_control) {
        return Err(invalid("入口方法 method 不能包含控制字符"));
    }
    Ok(method)
}

fn to_core_port(port: WorkflowPort) -> PortDescriptor {
    PortDescriptor {
        name: port.name,
        data_type: port.data_type,
        multi: port.multi,
        description: port.description,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{discover_plugins, DiagnosticKind};
    use serde_json::json;

    fn raw_node(plugin_id: &str) -> Value {
        json!({
            "id": format!("{plugin_id}.demo"),
            "name": "演示节点",
            "description": "测试用",
            "inputs": [{"name": "text", "dataType": "text", "multi": false}],
            "outputs": [{"name": "summary", "dataType": "text"}],
            "paramsSchema": {
                "type": "object",
                "properties": {"limit": {"type": "integer", "default": 10, "minimum": 1}},
                "additionalProperties": false
            },
            "entry": {"method": "text.demo"}
        })
    }

    #[test]
    fn parses_workflow_node_into_core_descriptor_and_entry() {
        let raw = raw_node("demo");
        let definition = parse_workflow_node("demo", &raw).expect("valid node");
        assert_eq!(definition.plugin_id, "demo");
        assert_eq!(definition.node_type_id().as_str(), "demo.demo");
        assert_eq!(definition.entry_method(), "text.demo");
        assert_eq!(definition.descriptor.category, NodeCategory::Plugin);
        assert_eq!(definition.descriptor.inputs.len(), 1);
        assert!(!definition.descriptor.inputs[0].multi);
        assert!(definition.descriptor.outputs[0].multi, "multi defaults to true");
        assert_eq!(definition.descriptor.params_schema["type"], json!("object"));
        let mut registry = NodeTypeRegistry::builtin();
        registry.register(definition.descriptor.clone()).expect("core accepts descriptor");
        assert!(registry.contains("demo.demo"));
    }

    #[test]
    fn entry_defaults_and_string_shorthand_are_supported() {
        let mut raw = raw_node("demo");
        raw.as_object_mut().unwrap().remove("entry");
        let definition = parse_workflow_node("demo", &raw).expect("default entry");
        assert_eq!(definition.entry_method(), WORKFLOW_INVOKE_METHOD);

        raw["entry"] = json!("custom.run");
        assert_eq!(parse_workflow_node("demo", &raw).unwrap().entry_method(), "custom.run");

        raw["entry"] = json!({});
        assert_eq!(parse_workflow_node("demo", &raw).unwrap().entry_method(), WORKFLOW_INVOKE_METHOD);
    }

    #[test]
    fn rejects_bad_prefix_ports_entries_and_unknown_fields_in_chinese() {
        let mut raw = raw_node("demo");
        raw["id"] = json!("other.demo");
        let (kind, message) = parse_workflow_node("demo", &raw).unwrap_err();
        assert_eq!(kind, DiagnosticKind::IdPrefixViolation);
        assert!(message.contains("插件 id 前缀"), "got: {message}");

        let mut raw = raw_node("demo");
        raw["inputs"] = json!([{"name": "", "dataType": "text"}]);
        let (kind, message) = parse_workflow_node("demo", &raw).unwrap_err();
        assert_eq!(kind, DiagnosticKind::InvalidWorkflowNode);
        assert!(message.contains("端口名不能为空"), "got: {message}");

        for reserved in RESERVED_WORKFLOW_PORT_NAMES {
            let mut raw = raw_node("demo");
            raw["outputs"] = json!([{"name": reserved, "dataType": "text"}]);
            let (_, message) = parse_workflow_node("demo", &raw).unwrap_err();
            assert!(message.contains("保留端口名"), "got: {message}");
        }

        let mut raw = raw_node("demo");
        raw["inputs"] = json!([
            {"name": "text", "dataType": "text"},
            {"name": "text", "dataType": "text"}
        ]);
        assert!(parse_workflow_node("demo", &raw).is_err());

        let mut raw = raw_node("demo");
        raw["entry"] = json!({"method": ""});
        assert!(parse_workflow_node("demo", &raw).unwrap_err().1.contains("不能为空"));

        let mut raw = raw_node("demo");
        raw["unknownField"] = json!(true);
        assert!(parse_workflow_node("demo", &raw).unwrap_err().1.contains("未知字段"));

        let mut raw = raw_node("demo");
        raw["inputs"] = json!([{"name": "data", "dataType": "context"}]);
        assert!(parse_workflow_node("demo", &raw).unwrap_err().1.contains("不能是 context"));
    }

    #[test]
    fn validates_schema_structure_before_instance_and_reports_path() {
        let mut raw = raw_node("demo");
        raw["paramsSchema"] = json!({
            "type": "object",
            "properties": {"count": {"type": "integer", "minimum": "bad"}}
        });
        let (kind, message) = parse_workflow_node("demo", &raw).unwrap_err();
        assert_eq!(kind, DiagnosticKind::InvalidParamSchema);
        assert!(message.contains("$.count"), "got: {message}");
        assert!(message.contains("参数 Schema 无效"), "got: {message}");

        raw["paramsSchema"] = json!("not-an-object");
        let (_, message) = parse_workflow_node("demo", &raw).unwrap_err();
        assert!(message.contains("根必须是 JSON 对象"), "got: {message}");

        for (schema, expected) in [
            (json!({"type": "array"}), "type 必须是 object"),
            (json!({"type": "string"}), "type 必须是 object"),
            (json!({"properties": {}}), "必须声明 type"),
            (json!({}), "必须声明 type"),
            (json!({"type": ["object"]}), "必须是字符串 object"),
        ] {
            raw["paramsSchema"] = schema;
            let (kind, message) = parse_workflow_node("demo", &raw).unwrap_err();
            assert_eq!(kind, DiagnosticKind::InvalidParamSchema, "got: {message}");
            assert!(message.contains(expected), "expected {expected:?} in {message}");
        }

        raw["paramsSchema"] = json!({"type": "object"});
        assert!(parse_workflow_node("demo", &raw).is_ok());
    }

    #[test]
    fn discovery_keeps_valid_siblings_and_reports_bad_workflow_contributions() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("fixtures")
            .join("plugins");
        let catalog = discover_plugins(&root);
        let plugin = catalog.find("workflow-invalid").expect("mixed fixture still listed");
        let (definitions, diagnostics) = plugin.workflow_nodes();
        assert_eq!(definitions.len(), 1, "only the valid sibling should remain");
        assert_eq!(definitions[0].node_type_id().as_str(), "workflow-invalid.ok");
        assert!(catalog.diagnostics.iter().any(|d| d.kind == DiagnosticKind::InvalidParamSchema));
        assert!(diagnostics.iter().any(|d| d.kind == DiagnosticKind::InvalidParamSchema));
        assert!(diagnostics.iter().any(|d| d.kind == DiagnosticKind::IdPrefixViolation));
        assert!(diagnostics.iter().any(|d| d.kind == DiagnosticKind::DuplicateWorkflowNode));
        assert!(diagnostics.iter().any(|d| d.kind == DiagnosticKind::InvalidWorkflowNode));
        assert!(catalog.diagnostics.iter().any(|d| {
            d.path.to_string_lossy().contains("workflow-invalid")
                && d.kind == DiagnosticKind::InvalidWorkflowNode
        }));
    }
}
