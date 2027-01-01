//! Pure inspector/form model generated from node kinds and plugin JSON Schema.

use just_flow_core::{
    ConversationId, FlowNode, LoaderConfig, LoaderType, NodeId, NodeKind, NodeTypeRegistry, SchemaDiagnostic,
    WorkflowDocument, apply_schema_defaults, validate_params,
};
use serde_json::{Map, Value};

use crate::model::ConversationOption;

/// Stable keys for editable inspector fields.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum InspectorFieldKey {
    Name,
    LoaderType,
    LoaderValue,
    JudgeCondition,
    JudgeModelRef,
    PluginParam(Vec<String>),
    PluginRawJson,
}

/// How a text field should be parsed before being applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextValueKind {
    Text,
    Number,
    Integer,
    Json,
}

/// One choice option in a Choice field.
#[derive(Debug, Clone, PartialEq)]
pub struct ChoiceOption {
    pub label: String,
    pub value: Value,
}

impl ChoiceOption {
    pub fn new(label: impl Into<String>, value: Value) -> Self {
        Self { label: label.into(), value }
    }
}

/// Rendered form field descriptor.
#[derive(Debug, Clone, PartialEq)]
pub enum InspectorField {
    Text {
        key: InspectorFieldKey,
        label: String,
        value: String,
        placeholder: String,
        kind: TextValueKind,
        required: bool,
        hint: String,
    },
    Bool {
        key: InspectorFieldKey,
        label: String,
        value: bool,
        hint: String,
    },
    Choice {
        key: InspectorFieldKey,
        label: String,
        value: Value,
        options: Vec<ChoiceOption>,
        hint: String,
    },
}

/// One validation error shown in the inspector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectorError {
    pub path: String,
    pub message: String,
}

impl InspectorError {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self { path: path.into(), message: message.into() }
    }
}

impl From<SchemaDiagnostic> for InspectorError {
    fn from(diagnostic: SchemaDiagnostic) -> Self {
        Self { path: diagnostic.path, message: diagnostic.message }
    }
}

/// Read-only label/value pair shown by an inspector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectorInfo {
    pub label: String,
    pub value: String,
}

impl InspectorInfo {
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self { label: label.into(), value: value.into() }
    }
}

/// Complete presentation model for the selected node inspector.
#[derive(Debug, Clone, PartialEq)]
pub struct InspectorModel {
    pub node_id: NodeId,
    pub title: String,
    pub kind_label: String,
    pub fields: Vec<InspectorField>,
    pub info: Vec<InspectorInfo>,
    pub errors: Vec<InspectorError>,
    pub dispatch_targets: Vec<String>,
    pub dispatch_target_choices: Vec<String>,
    pub conversations: Vec<ConversationOption>,
    pub bound_conversation: Option<ConversationId>,
    pub can_edit: bool,
    pub read_only_reason: Option<String>,
}

/// Build the inspector model for a node, or None when the node is not in the document.
pub fn inspector_model(
    document: &WorkflowDocument,
    node_id: &NodeId,
    registry: &NodeTypeRegistry,
    available_conversations: &[ConversationOption],
    can_edit: bool,
) -> Option<InspectorModel> {
    inspector_model_with_loader_type(document, node_id, registry, available_conversations, can_edit, None)
}

/// Like [`inspector_model`], with an optional pending Loader type that is displayed as the
/// target form before the user supplies a non-empty value. A pending type is purely a UI
/// preview: it never changes the persisted node config until a valid value is applied.
pub fn inspector_model_with_loader_type(
    document: &WorkflowDocument,
    node_id: &NodeId,
    registry: &NodeTypeRegistry,
    available_conversations: &[ConversationOption],
    can_edit: bool,
    loader_type_override: Option<LoaderType>,
) -> Option<InspectorModel> {
    let node = document.node(node_id)?;
    let descriptor = registry.descriptor_for_node(node);
    let kind_label = descriptor
        .map(|descriptor| descriptor.name.clone())
        .unwrap_or_else(|| node.kind.category().label_zh().to_string());
    let mut fields = vec![InspectorField::Text {
        key: InspectorFieldKey::Name,
        label: "名称".to_string(),
        value: node.name.clone(),
        placeholder: "节点名称".to_string(),
        kind: TextValueKind::Text,
        required: true,
        hint: "地图内唯一，不能为空".to_string(),
    }];
    let mut info = Vec::new();
    let mut errors = Vec::new();
    let mut dispatch_targets = Vec::new();
    let mut dispatch_target_choices = Vec::new();
    let mut conversations = Vec::new();
    let mut bound_conversation = None;

    match &node.kind {
        NodeKind::Agent { conversation_id } => {
            bound_conversation = Some(conversation_id.clone());
            info.push(InspectorInfo::new("绑定对话", conversation_id.as_str()));
            conversations = available_conversations
                .iter()
                .filter(|conversation| &conversation.id != conversation_id)
                .cloned()
                .collect();
            if conversations.is_empty() {
                info.push(InspectorInfo::new("已有对话", "宿主未提供其他可选对话"));
            }
        }
        NodeKind::Loader { config } => {
            let current_type = config.loader_type();
            let pending_type = loader_type_override.filter(|candidate| *candidate != current_type);
            let display_type = pending_type.unwrap_or(current_type);
            let pending = pending_type.is_some();
            fields.push(InspectorField::Choice {
                key: InspectorFieldKey::LoaderType,
                label: "加载类型".to_string(),
                value: Value::String(loader_type_slug(display_type).to_string()),
                options: loader_type_options(),
                hint: String::new(),
            });
            let (label, placeholder) = match display_type {
                LoaderType::Prompt => ("提示词文本", "输入要注入 Agent 的提示词"),
                LoaderType::File => ("文件路径", "Workspace 相对路径或绝对路径"),
                LoaderType::Skill => ("Skill ID", "输入技能引用 ID"),
                LoaderType::Mcp => ("MCP ID", "输入 MCP 引用 ID"),
            };
            let value = if pending {
                String::new()
            } else {
                match config {
                    LoaderConfig::Prompt { text } => text.clone(),
                    LoaderConfig::File { path } => path.clone(),
                    LoaderConfig::Skill { skill_id } => skill_id.clone(),
                    LoaderConfig::Mcp { mcp_id } => mcp_id.clone(),
                }
            };
            fields.push(InspectorField::Text {
                key: InspectorFieldKey::LoaderValue,
                label: label.to_string(),
                value,
                placeholder: placeholder.to_string(),
                kind: TextValueKind::Text,
                required: true,
                hint: if pending {
                    format!("待保存为「{}」；输入非空值后应用", display_type.label_zh())
                } else {
                    format!("当前类型：{}", current_type.label_zh())
                },
            });
        }
        NodeKind::Relay | NodeKind::Merge => {
            if let Some(descriptor) = descriptor {
                info.push(InspectorInfo::new("说明", descriptor.description.as_str()));
            }
        }
        NodeKind::Dispatch { targets } => {
            dispatch_targets = targets.clone();
            dispatch_target_choices = document
                .nodes
                .iter()
                .filter(|candidate| candidate.kind.is_agent() && !targets.contains(&candidate.name))
                .map(|candidate| candidate.name.clone())
                .collect();
            info.push(InspectorInfo::new(
                "分发目标",
                if targets.is_empty() { "尚未选择".to_string() } else { targets.join("、") },
            ));
        }
        NodeKind::Judge { condition, model_ref } => {
            fields.push(InspectorField::Text {
                key: InspectorFieldKey::JudgeCondition,
                label: "判断条件".to_string(),
                value: condition.clone(),
                placeholder: "例如：结果包含已验证的测试结论".to_string(),
                kind: TextValueKind::Text,
                required: true,
                hint: "必须表达为可判断的自然语言条件".to_string(),
            });
            fields.push(InspectorField::Text {
                key: InspectorFieldKey::JudgeModelRef,
                label: "模型".to_string(),
                value: model_ref.clone().unwrap_or_default(),
                placeholder: "跟随全局默认模型".to_string(),
                kind: TextValueKind::Text,
                required: false,
                hint: "点击选择模型；与代理节点的模型菜单一致".to_string(),
            });
        }
        NodeKind::Plugin { type_id, params } => {
            info.push(InspectorInfo::new("类型", type_id.as_str()));
            if let Some(descriptor) = descriptor {
                let schema = &descriptor.params_schema;
                let effective = apply_schema_defaults(schema, params);
                let mut generated = Vec::new();
                flatten_schema_fields(schema, &effective, &mut Vec::new(), false, &mut generated);
                if generated.is_empty() {
                    fields.push(InspectorField::Text {
                        key: InspectorFieldKey::PluginRawJson,
                        label: "参数 JSON".to_string(),
                        value: compact_json(&effective),
                        placeholder: "{}".to_string(),
                        kind: TextValueKind::Json,
                        required: false,
                        hint: "输入 JSON 对象；按节点参数 Schema 校验".to_string(),
                    });
                } else {
                    fields.extend(generated);
                }
                if let Err(diagnostics) = validate_params(schema, params) {
                    errors.extend(diagnostics.into_iter().map(InspectorError::from));
                }
            } else {
                errors.push(InspectorError::new("$", format!("未注册的节点类型 `{type_id}`")));
                fields.push(InspectorField::Text {
                    key: InspectorFieldKey::PluginRawJson,
                    label: "参数 JSON".to_string(),
                    value: compact_json(params),
                    placeholder: "{}".to_string(),
                    kind: TextValueKind::Json,
                    required: false,
                    hint: "缺少类型描述，只能编辑原始 JSON".to_string(),
                });
            }
        }
    }

    Some(InspectorModel {
        node_id: node.id.clone(),
        title: node.name.clone(),
        kind_label,
        fields,
        info,
        errors,
        dispatch_targets,
        dispatch_target_choices,
        conversations,
        bound_conversation,
        can_edit,
        read_only_reason: if can_edit { None } else { Some("当前为只读模式".to_string()) },
    })
}

fn loader_type_options() -> Vec<ChoiceOption> {
    [LoaderType::Prompt, LoaderType::File, LoaderType::Skill, LoaderType::Mcp]
        .into_iter()
        .map(|loader_type| {
            ChoiceOption::new(
                loader_type.label_zh(),
                Value::String(loader_type_slug(loader_type).to_string()),
            )
        })
        .collect()
}

fn loader_type_slug(loader_type: LoaderType) -> &'static str {
    match loader_type {
        LoaderType::Prompt => "prompt",
        LoaderType::File => "file",
        LoaderType::Skill => "skill",
        LoaderType::Mcp => "mcp",
    }
}

fn flatten_schema_fields(
    schema: &Value,
    value: &Value,
    path: &mut Vec<String>,
    required: bool,
    fields: &mut Vec<InspectorField>,
) {
    let Some(schema_object) = schema.as_object() else {
        fields.push(json_field(path.clone(), "参数 JSON", value, "", required));
        return;
    };
    if let Some(enum_values) = schema_object.get("enum").and_then(Value::as_array) {
        let options =
            enum_values.iter().map(|option| ChoiceOption::new(value_label(option), option.clone())).collect();
        let label = schema_label(schema_object, path.last().map(String::as_str).unwrap_or("参数"));
        let hint = schema_object.get("description").and_then(Value::as_str).unwrap_or("").to_string();
        fields.push(InspectorField::Choice {
            key: InspectorFieldKey::PluginParam(path.clone()),
            label,
            value: value.clone(),
            options,
            hint,
        });
        return;
    }
    if schema_object.contains_key("properties") && (value.is_object() || value.is_null()) {
        if let Some(properties) = schema_object.get("properties").and_then(Value::as_object) {
            let required_names: Vec<&str> = schema_object
                .get("required")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            for (name, property_schema) in properties {
                let Some(property_object) = property_schema.as_object() else {
                    continue;
                };
                path.push(name.clone());
                let child = value.get(name).cloned().unwrap_or(Value::Null);
                let child_required = required || required_names.contains(&name.as_str());
                let child_type = property_object.get("type").and_then(Value::as_str);
                let child_has_properties = property_object.contains_key("properties");
                let nested = property_object.contains_key("enum")
                    || child_type == Some("boolean")
                    || (child_has_properties && (child.is_object() || child.is_null()));
                if nested {
                    flatten_schema_fields(property_schema, &child, path, child_required, fields);
                } else {
                    let child_path = path.clone();
                    push_leaf_field(property_object, &child_path, &child, child_required, fields);
                }
                path.pop();
            }
        }
        return;
    }
    let current_path = path.clone();
    push_leaf_field(schema_object, &current_path, value, required, fields);
}

fn push_leaf_field(
    schema_object: &Map<String, Value>,
    path: &[String],
    value: &Value,
    required: bool,
    fields: &mut Vec<InspectorField>,
) {
    let label = schema_label(schema_object, path.last().map(String::as_str).unwrap_or("参数"));
    let hint = schema_object.get("description").and_then(Value::as_str).unwrap_or("").to_string();
    let field_type = schema_object.get("type").and_then(Value::as_str);
    if field_type == Some("boolean") {
        fields.push(InspectorField::Bool {
            key: InspectorFieldKey::PluginParam(path.to_vec()),
            label,
            value: value.as_bool().unwrap_or(false),
            hint,
        });
        return;
    }
    let (kind, text, placeholder) = match field_type {
        Some("string") => (TextValueKind::Text, value_as_text(value), "输入文本".to_string()),
        Some("number") => (TextValueKind::Number, value_as_text(value), "输入数字".to_string()),
        Some("integer") => (TextValueKind::Integer, value_as_text(value), "输入整数".to_string()),
        _ => (TextValueKind::Json, compact_json(value), "输入 JSON".to_string()),
    };
    if path.is_empty() {
        fields.push(InspectorField::Text {
            key: InspectorFieldKey::PluginRawJson,
            label: "参数 JSON".to_string(),
            value: text,
            placeholder,
            kind: TextValueKind::Json,
            required,
            hint: if hint.is_empty() { "按节点参数 Schema 校验".to_string() } else { hint },
        });
    } else {
        fields.push(InspectorField::Text {
            key: InspectorFieldKey::PluginParam(path.to_vec()),
            label,
            value: text,
            placeholder,
            kind,
            required,
            hint,
        });
    }
}

fn json_field(path: Vec<String>, label: &str, value: &Value, hint: &str, required: bool) -> InspectorField {
    InspectorField::Text {
        key: if path.is_empty() {
            InspectorFieldKey::PluginRawJson
        } else {
            InspectorFieldKey::PluginParam(path)
        },
        label: label.to_string(),
        value: compact_json(value),
        placeholder: "输入 JSON".to_string(),
        kind: TextValueKind::Json,
        required,
        hint: hint.to_string(),
    }
}

fn schema_label(schema_object: &Map<String, Value>, fallback: &str) -> String {
    schema_object.get("title").and_then(Value::as_str).unwrap_or(fallback).to_string()
}

pub fn compact_json(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

fn value_as_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub fn value_label(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Set a nested JSON object path, creating missing intermediate objects.
pub fn set_json_path(root: &mut Value, path: &[String], value: Value) {
    if !root.is_object() {
        *root = Value::Object(Map::new());
    }
    if path.is_empty() {
        *root = value;
        return;
    }
    let mut current = root;
    for segment in &path[..path.len() - 1] {
        if !current.is_object() {
            *current = Value::Object(Map::new());
        }
        let Some(object) = current.as_object_mut() else {
            return;
        };
        current = object.entry(segment.clone()).or_insert_with(|| Value::Object(Map::new()));
    }
    if !current.is_object() {
        *current = Value::Object(Map::new());
    }
    if let Some(object) = current.as_object_mut() {
        object.insert(path[path.len() - 1].clone(), value);
    }
}

/// Parse one text field into JSON according to its inspector value kind.
pub fn parse_text_value(kind: TextValueKind, text: &str) -> Result<Value, InspectorError> {
    match kind {
        TextValueKind::Text => Ok(Value::String(text.to_string())),
        TextValueKind::Json => serde_json::from_str(text.trim())
            .map_err(|error| InspectorError::new("$", format!("JSON 无效：{error}"))),
        TextValueKind::Number => {
            let parsed = serde_json::from_str::<Value>(text.trim())
                .map_err(|_| InspectorError::new("$", "请输入有效数字"))?;
            if parsed.is_number() {
                Ok(parsed)
            } else {
                Err(InspectorError::new("$", "请输入有效数字"))
            }
        }
        TextValueKind::Integer => {
            let parsed = serde_json::from_str::<Value>(text.trim())
                .map_err(|_| InspectorError::new("$", "请输入有效整数"))?;
            if parsed.as_i64().is_some() || parsed.as_u64().is_some() {
                Ok(parsed)
            } else {
                Err(InspectorError::new("$", "请输入有效整数"))
            }
        }
    }
}

/// Update one plugin parameter, apply defaults, and validate against the node schema.
pub fn update_plugin_value(
    schema: &Value,
    params: &Value,
    path: &[String],
    value: Value,
) -> Result<Value, Vec<InspectorError>> {
    let mut next = apply_schema_defaults(schema, params);
    set_json_path(&mut next, path, value);
    validate_params(schema, &next)
        .map_err(|diagnostics| diagnostics.into_iter().map(InspectorError::from).collect())
}

/// Update one plugin text field using the field kind and validate.
pub fn update_plugin_text_field(
    schema: &Value,
    params: &Value,
    path: &[String],
    kind: TextValueKind,
    text: &str,
) -> Result<Value, Vec<InspectorError>> {
    match parse_text_value(kind, text) {
        Ok(value) => update_plugin_value(schema, params, path, value),
        Err(error) => Err(vec![error]),
    }
}

/// Add one dispatch target, preserving order and uniqueness.
pub fn add_dispatch_target(targets: &[String], name: &str) -> Result<Vec<String>, InspectorError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(InspectorError::new("$.targets", "分发目标不能为空"));
    }
    if targets.iter().any(|target| target == name) {
        return Err(InspectorError::new("$.targets", format!("分发目标 `{name}` 已存在")));
    }
    let mut next = targets.to_vec();
    next.push(name.to_string());
    Ok(next)
}

/// Remove a dispatch target by index.
pub fn remove_dispatch_target(targets: &[String], index: usize) -> Result<Vec<String>, InspectorError> {
    if index >= targets.len() {
        return Err(InspectorError::new("$.targets", "分发目标不存在"));
    }
    let mut next = targets.to_vec();
    next.remove(index);
    Ok(next)
}

/// Move a dispatch target by one step (`delta` is -1 or +1).
pub fn move_dispatch_target(
    targets: &[String],
    index: usize,
    delta: isize,
) -> Result<Vec<String>, InspectorError> {
    let Some(destination) = index.checked_add_signed(delta) else {
        return Err(InspectorError::new("$.targets", "已到边界"));
    };
    if index >= targets.len() || destination >= targets.len() {
        return Err(InspectorError::new("$.targets", "已到边界"));
    }
    let mut next = targets.to_vec();
    next.swap(index, destination);
    Ok(next)
}

/// Convert a loader value string into a typed loader config for a loader type.
pub fn loader_config_from_value(loader_type: &str, value: &str) -> Result<LoaderConfig, InspectorError> {
    if value.trim().is_empty() {
        return Err(InspectorError::new("$", "加载配置不能为空"));
    }
    Ok(match loader_type {
        "prompt" => LoaderConfig::Prompt { text: value.to_string() },
        "file" => LoaderConfig::File { path: value.to_string() },
        "skill" => LoaderConfig::Skill { skill_id: value.to_string() },
        "mcp" => LoaderConfig::Mcp { mcp_id: value.to_string() },
        other => return Err(InspectorError::new("$.loader_type", format!("未知的加载类型 `{other}`"))),
    })
}

/// Extract the editable value from a loader config.
pub fn loader_value(config: &LoaderConfig) -> &str {
    match config {
        LoaderConfig::Prompt { text } => text,
        LoaderConfig::File { path } => path,
        LoaderConfig::Skill { skill_id } => skill_id,
        LoaderConfig::Mcp { mcp_id } => mcp_id,
    }
}

/// Validate a rename request against the current document (empty/duplicate names rejected).
pub fn validate_node_name(
    document: &WorkflowDocument,
    node_id: &NodeId,
    name: &str,
) -> Result<String, InspectorError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(InspectorError::new("$.name", "节点名称不能为空"));
    }
    if document.nodes.iter().any(|node| &node.id != node_id && node.name.trim() == trimmed) {
        return Err(InspectorError::new("$.name", format!("节点名称 `{trimmed}` 已存在")));
    }
    Ok(trimmed.to_string())
}

/// Build a typed LoaderConfig for a loader type with an empty initial value (used by UI choices).
pub fn empty_loader_config(loader_type: &str) -> LoaderConfig {
    match loader_type {
        "file" => LoaderConfig::File { path: String::new() },
        "skill" => LoaderConfig::Skill { skill_id: String::new() },
        "mcp" => LoaderConfig::Mcp { mcp_id: String::new() },
        _ => LoaderConfig::Prompt { text: String::new() },
    }
}

/// Convenience helper for tests/UI: inspect one node.
pub fn node_inspector(
    document: &WorkflowDocument,
    node: &FlowNode,
    registry: &NodeTypeRegistry,
    available: &[ConversationOption],
    can_edit: bool,
) -> Option<InspectorModel> {
    inspector_model(document, &node.id, registry, available, can_edit)
}
