//! 参数 JSON Schema 校验的纯实现（内置节点表单与插件节点共用）。
//!
//! 支持的核心子集：
//! - 根 schema 必须是 JSON object；
//! - `type`：`string` / `number` / `integer` / `boolean` / `object` / `array` / `null`，也支持类型数组；
//! - `required`、`properties`、`additionalProperties`；
//! - `default`（由 `validate_params` 在校验前补齐缺失属性）；
//! - `enum`；
//! - 数字 `minimum` / `maximum`；字符串 `minLength` / `maxLength`（按 Unicode 字符数）；
//! - 数组 `items` / `minItems` / `maxItems` / `uniqueItems`；
//! - `anyOf`（至少一项通过）。
//!
//! **未知字段策略**：遵循 JSON Schema 标准——默认允许未知字段；声明
//! `"additionalProperties": false` 时拒绝未知字段；`"additionalProperties": { ... }`
//! 时用该子 schema 校验未知字段的值。插件节点建议在 schema 里写
//! `additionalProperties: false` 以拦截拼错的参数。
//!
//! 错误路径从 `$` 开始：对象字段用 `.field`，数组元素用 `[i]`。
//!
//! 校验分两阶段：先对整棵 schema 做与实例无关的结构/关键字类型预检（即使实例类型不匹配、
//! 属性缺省或数组为空也递归子 schema，报带路径的 `InvalidSchema`），再按实例产生类型/约束诊断。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// 校验错误的类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchemaErrorKind {
    InvalidSchema,
    TypeMismatch,
    RequiredMissing,
    EnumMismatch,
    Minimum,
    Maximum,
    MinLength,
    MaxLength,
    MinItems,
    MaxItems,
    UniqueItems,
    AdditionalProperty,
    AnyOf,
}

/// 一条参数校验诊断：带字段路径、类别和中文说明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaDiagnostic {
    /// 字段路径，例如 `$`、`$.targets`、`$.items[0].name`。
    pub path: String,
    pub kind: SchemaErrorKind,
    pub message: String,
}

fn diagnostic(path: &str, kind: SchemaErrorKind, message: impl Into<String>) -> SchemaDiagnostic {
    SchemaDiagnostic { path: path.to_string(), kind, message: message.into() }
}

fn number_keyword(
    schema_obj: &Map<String, Value>,
    keyword: &str,
    path: &str,
    errors: &mut Vec<SchemaDiagnostic>,
) -> Option<f64> {
    match schema_obj.get(keyword) {
        None => None,
        Some(value) => match value.as_f64() {
            Some(number) => Some(number),
            None => {
                errors.push(diagnostic(
                    path,
                    SchemaErrorKind::InvalidSchema,
                    format!("{keyword} 必须是数字"),
                ));
                None
            }
        },
    }
}

fn nonneg_integer_keyword(
    schema_obj: &Map<String, Value>,
    keyword: &str,
    path: &str,
    errors: &mut Vec<SchemaDiagnostic>,
) -> Option<u64> {
    match schema_obj.get(keyword) {
        None => None,
        Some(value) => match value.as_u64() {
            Some(number) => Some(number),
            None => {
                errors.push(diagnostic(
                    path,
                    SchemaErrorKind::InvalidSchema,
                    format!("{keyword} 必须是非负整数"),
                ));
                None
            }
        },
    }
}

const MAX_DEPTH: usize = 64;

fn child_path(parent: &str, key: &str) -> String {
    format!("{parent}.{key}")
}

fn index_path(parent: &str, index: usize) -> String {
    format!("{parent}[{index}]")
}

fn actual_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                "integer"
            } else {
                "number"
            }
        }
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn type_name_zh(name: &str) -> &'static str {
    match name {
        "string" => "字符串",
        "number" => "数字",
        "integer" => "整数",
        "boolean" => "布尔值",
        "object" => "对象",
        "array" => "数组",
        "null" => "空值",
        _ => "未知类型",
    }
}

fn matches_type(type_name: &str, instance: &Value) -> Option<bool> {
    let matched = match type_name {
        "string" => matches!(instance, Value::String(_)),
        "number" => matches!(instance, Value::Number(_)),
        "integer" => match instance {
            Value::Number(number) => {
                number.is_i64() || number.is_u64() || number.as_f64().is_some_and(|v| v.fract() == 0.0)
            }
            _ => false,
        },
        "boolean" => matches!(instance, Value::Bool(_)),
        "object" => matches!(instance, Value::Object(_)),
        "array" => matches!(instance, Value::Array(_)),
        "null" => matches!(instance, Value::Null),
        _ => return None,
    };
    Some(matched)
}

/// 对实例执行 schema 校验；先独立预检整个 schema 的结构/关键字类型，再遍历实例。
pub fn validate_schema(schema: &Value, instance: &Value) -> Vec<SchemaDiagnostic> {
    let mut errors = Vec::new();
    let Some(schema_obj) = schema.as_object() else {
        errors.push(diagnostic("$", SchemaErrorKind::InvalidSchema, "schema 根必须是 JSON 对象"));
        return errors;
    };
    precheck_schema_object(schema_obj, "$", 0, &mut errors);
    validate_at(schema, instance, "$", 0, &mut errors);
    errors
}

fn is_known_type_name(type_name: &str) -> bool {
    matches!(type_name, "string" | "number" | "integer" | "boolean" | "object" | "array" | "null")
}

/// 与实例无关的 schema 结构预检：递归访问所有子 schema（含缺省属性/无元素 items/anyOf 分支）。
fn precheck_schema(schema: &Value, path: &str, depth: usize, errors: &mut Vec<SchemaDiagnostic>) {
    if depth > MAX_DEPTH {
        errors.push(diagnostic(path, SchemaErrorKind::InvalidSchema, "schema 嵌套过深"));
        return;
    }
    let Some(schema_obj) = schema.as_object() else {
        errors.push(diagnostic(path, SchemaErrorKind::InvalidSchema, "schema 节点必须是 JSON 对象"));
        return;
    };
    precheck_schema_object(schema_obj, path, depth, errors);
}

fn precheck_schema_object(
    schema_obj: &Map<String, Value>,
    path: &str,
    depth: usize,
    errors: &mut Vec<SchemaDiagnostic>,
) {
    // type（支持字符串或类型数组）
    if let Some(type_value) = schema_obj.get("type") {
        match type_value {
            Value::String(type_name) => {
                if !is_known_type_name(type_name) {
                    errors.push(diagnostic(
                        path,
                        SchemaErrorKind::InvalidSchema,
                        format!("schema 使用了未知的 type `{type_name}`"),
                    ));
                }
            }
            Value::Array(type_names) => {
                if type_names.is_empty() {
                    errors.push(diagnostic(path, SchemaErrorKind::InvalidSchema, "type 数组不能为空"));
                } else {
                    for type_value in type_names {
                        match type_value.as_str() {
                            Some(type_name) => {
                                if !is_known_type_name(type_name) {
                                    errors.push(diagnostic(
                                        path,
                                        SchemaErrorKind::InvalidSchema,
                                        format!("schema 使用了未知的 type `{type_name}`"),
                                    ));
                                }
                            }
                            None => errors.push(diagnostic(
                                path,
                                SchemaErrorKind::InvalidSchema,
                                "type 数组的元素必须是字符串",
                            )),
                        }
                    }
                }
            }
            _ => {
                errors.push(diagnostic(path, SchemaErrorKind::InvalidSchema, "type 必须是字符串或字符串数组"))
            }
        }
    }

    // enum
    if let Some(enum_value) = schema_obj.get("enum")
        && !enum_value.is_array()
    {
        errors.push(diagnostic(path, SchemaErrorKind::InvalidSchema, "enum 必须是数组"));
    }

    // 数值/长度/数组关键字类型（与实例类型无关）
    let _ = number_keyword(schema_obj, "minimum", path, errors);
    let _ = number_keyword(schema_obj, "maximum", path, errors);
    let _ = nonneg_integer_keyword(schema_obj, "minLength", path, errors);
    let _ = nonneg_integer_keyword(schema_obj, "maxLength", path, errors);
    let _ = nonneg_integer_keyword(schema_obj, "minItems", path, errors);
    let _ = nonneg_integer_keyword(schema_obj, "maxItems", path, errors);
    if let Some(unique_items) = schema_obj.get("uniqueItems")
        && !unique_items.is_boolean()
    {
        errors.push(diagnostic(path, SchemaErrorKind::InvalidSchema, "uniqueItems 必须是布尔值"));
    }

    // items 子 schema：即使实例不是数组或数组为空也要预检
    if let Some(items_schema) = schema_obj.get("items") {
        if items_schema.is_object() {
            precheck_schema(items_schema, &index_path(path, 0), depth + 1, errors);
        } else {
            errors.push(diagnostic(path, SchemaErrorKind::InvalidSchema, "items 必须是 schema 对象"));
        }
    }

    // properties 子 schema：即使属性在实例中缺省也要逐个预检
    let properties_obj = match schema_obj.get("properties") {
        None => None,
        Some(Value::Object(map)) => Some(map),
        Some(_) => {
            errors.push(diagnostic(path, SchemaErrorKind::InvalidSchema, "properties 必须是对象"));
            None
        }
    };
    if let Some(properties_obj) = properties_obj {
        for (key, property_schema) in properties_obj {
            precheck_schema(property_schema, &child_path(path, key), depth + 1, errors);
        }
    }

    // required
    if let Some(required) = schema_obj.get("required") {
        if let Some(names) = required.as_array() {
            for name in names {
                if !name.is_string() {
                    errors.push(diagnostic(
                        path,
                        SchemaErrorKind::InvalidSchema,
                        "required 的元素必须是字符串",
                    ));
                }
            }
        } else {
            errors.push(diagnostic(path, SchemaErrorKind::InvalidSchema, "required 必须是字符串数组"));
        }
    }

    // additionalProperties 子 schema：用 $.* 代表任意未知字段路径预检
    match schema_obj.get("additionalProperties") {
        None | Some(Value::Bool(_)) => {}
        Some(additional_schema @ Value::Object(_)) => {
            precheck_schema(additional_schema, &format!("{path}.*"), depth + 1, errors);
        }
        Some(_) => errors.push(diagnostic(
            path,
            SchemaErrorKind::InvalidSchema,
            "additionalProperties 必须是布尔值或 schema 对象",
        )),
    }

    // anyOf 分支
    if let Some(any_of) = schema_obj.get("anyOf") {
        if let Some(branches) = any_of.as_array() {
            if branches.is_empty() {
                errors.push(diagnostic(path, SchemaErrorKind::InvalidSchema, "anyOf 不能为空数组"));
            } else {
                for branch in branches {
                    precheck_schema(branch, path, depth + 1, errors);
                }
            }
        } else {
            errors.push(diagnostic(path, SchemaErrorKind::InvalidSchema, "anyOf 必须是数组"));
        }
    }
}

/// 递归补齐 schema 中声明了 `default` 的缺失对象属性；不修改输入，返回新值。
pub fn apply_schema_defaults(schema: &Value, instance: &Value) -> Value {
    let mut cloned = instance.clone();
    apply_defaults_at(schema, &mut cloned, 0);
    cloned
}

/// 校验参数并返回补齐默认值后的值；失败返回带字段路径的中文诊断列表。
pub fn validate_params(schema: &Value, params: &Value) -> Result<Value, Vec<SchemaDiagnostic>> {
    let normalized = apply_schema_defaults(schema, params);
    let errors = validate_schema(schema, &normalized);
    if errors.is_empty() { Ok(normalized) } else { Err(errors) }
}

fn apply_defaults_at(schema: &Value, instance: &mut Value, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let Some(schema_obj) = schema.as_object() else {
        return;
    };
    let properties = schema_obj.get("properties").and_then(Value::as_object);
    if let Value::Object(instance_obj) = instance
        && let Some(properties) = properties
    {
        for (key, property_schema) in properties {
            if let Some(existing) = instance_obj.get_mut(key) {
                apply_defaults_at(property_schema, existing, depth + 1);
            } else if let Some(default) = property_schema.get("default") {
                let mut value = default.clone();
                apply_defaults_at(property_schema, &mut value, depth + 1);
                instance_obj.insert(key.clone(), value);
            }
        }
    }
    if let Some(items_schema) = schema_obj.get("items")
        && items_schema.is_object()
        && let Value::Array(items) = instance
    {
        for item in items {
            apply_defaults_at(items_schema, item, depth + 1);
        }
    }
}

fn validate_at(
    schema: &Value,
    instance: &Value,
    path: &str,
    depth: usize,
    errors: &mut Vec<SchemaDiagnostic>,
) {
    // 结构/关键字类型错误已由 precheck_schema 统一报告；这里只产生与实例有关的诊断。
    if depth > MAX_DEPTH {
        return;
    }
    let Some(schema_obj) = schema.as_object() else {
        return;
    };

    // type（支持字符串或类型数组）
    if let Some(type_value) = schema_obj.get("type") {
        match type_value {
            Value::String(type_name) => match matches_type(type_name, instance) {
                Some(true) => {}
                Some(false) => {
                    errors.push(diagnostic(
                        path,
                        SchemaErrorKind::TypeMismatch,
                        format!(
                            "字段 `{path}` 类型不匹配：应为 {type_name}（{}），实际为 {}",
                            type_name_zh(type_name),
                            actual_type_name(instance)
                        ),
                    ));
                    return;
                }
                None => return,
            },
            Value::Array(type_names) => {
                if type_names.is_empty() {
                    return;
                }
                let mut matched = false;
                let mut names = Vec::new();
                for type_value in type_names {
                    let Some(type_name) = type_value.as_str() else {
                        return;
                    };
                    match matches_type(type_name, instance) {
                        Some(true) => matched = true,
                        Some(false) => {}
                        None => return,
                    }
                    names.push(type_name);
                }
                if !matched {
                    errors.push(diagnostic(
                        path,
                        SchemaErrorKind::TypeMismatch,
                        format!(
                            "字段 `{path}` 类型不匹配：应为 {} 之一，实际为 {}",
                            names.join(" / "),
                            actual_type_name(instance)
                        ),
                    ));
                    return;
                }
            }
            _ => return,
        }
    }

    // enum
    if let Some(options) = schema_obj.get("enum").and_then(Value::as_array)
        && !options.iter().any(|option| option == instance)
    {
        let allowed = options.iter().map(|option| option.to_string()).collect::<Vec<_>>().join("、");
        errors.push(diagnostic(
            path,
            SchemaErrorKind::EnumMismatch,
            format!("字段 `{path}` 的值不在允许的枚举中（允许：{allowed}）"),
        ));
    }

    // 数值范围（只在实例是数字时比较）
    if let Value::Number(number) = instance {
        let value = number.as_f64().unwrap_or(0.0);
        if let Some(min) = schema_obj.get("minimum").and_then(Value::as_f64)
            && value < min
        {
            errors.push(diagnostic(
                path,
                SchemaErrorKind::Minimum,
                format!("字段 `{path}` 不能小于 {min}（当前 {value}）"),
            ));
        }
        if let Some(max) = schema_obj.get("maximum").and_then(Value::as_f64)
            && value > max
        {
            errors.push(diagnostic(
                path,
                SchemaErrorKind::Maximum,
                format!("字段 `{path}` 不能大于 {max}（当前 {value}）"),
            ));
        }
    }

    // 字符串长度（按 Unicode 字符数；只在实例是字符串时比较）
    if let Value::String(text) = instance {
        let length = text.chars().count() as u64;
        if let Some(min) = schema_obj.get("minLength").and_then(Value::as_u64)
            && length < min
        {
            errors.push(diagnostic(
                path,
                SchemaErrorKind::MinLength,
                format!("字段 `{path}` 长度不能小于 {min}（当前 {length}）"),
            ));
        }
        if let Some(max) = schema_obj.get("maxLength").and_then(Value::as_u64)
            && length > max
        {
            errors.push(diagnostic(
                path,
                SchemaErrorKind::MaxLength,
                format!("字段 `{path}` 长度不能大于 {max}（当前 {length}）"),
            ));
        }
    }

    // 数组约束（只在实例是数组时比较）
    if let Value::Array(items) = instance {
        let length = items.len() as u64;
        if let Some(min) = schema_obj.get("minItems").and_then(Value::as_u64)
            && length < min
        {
            errors.push(diagnostic(
                path,
                SchemaErrorKind::MinItems,
                format!("字段 `{path}` 至少需要 {min} 项（当前 {length}）"),
            ));
        }
        if let Some(max) = schema_obj.get("maxItems").and_then(Value::as_u64)
            && length > max
        {
            errors.push(diagnostic(
                path,
                SchemaErrorKind::MaxItems,
                format!("字段 `{path}` 最多允许 {max} 项（当前 {length}）"),
            ));
        }
        if schema_obj.get("uniqueItems").and_then(Value::as_bool) == Some(true) {
            let mut seen: HashSet<String> = HashSet::new();
            for (index, item) in items.iter().enumerate() {
                if !seen.insert(item.to_string()) {
                    errors.push(diagnostic(
                        &index_path(path, index),
                        SchemaErrorKind::UniqueItems,
                        format!("字段 `{path}` 的数组项必须互不重复（第 {index} 项重复）"),
                    ));
                }
            }
        }
        if let Some(items_schema) = schema_obj.get("items")
            && items_schema.is_object()
        {
            for (index, item) in items.iter().enumerate() {
                validate_at(items_schema, item, &index_path(path, index), depth + 1, errors);
            }
        }
    }

    // 对象约束（只在实例是对象时比较）
    if let Value::Object(instance_obj) = instance {
        let required_names: Vec<&str> = schema_obj
            .get("required")
            .and_then(Value::as_array)
            .map(|names| names.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        for name in required_names {
            if !instance_obj.contains_key(name) {
                let field_path = child_path(path, name);
                errors.push(diagnostic(
                    &field_path,
                    SchemaErrorKind::RequiredMissing,
                    format!("缺少必填字段 `{field_path}`"),
                ));
            }
        }

        let properties_obj = schema_obj.get("properties").and_then(Value::as_object);
        if let Some(properties_obj) = properties_obj {
            for (key, property_schema) in properties_obj {
                if let Some(value) = instance_obj.get(key) {
                    validate_at(property_schema, value, &child_path(path, key), depth + 1, errors);
                }
            }
        }

        let additional = schema_obj.get("additionalProperties");
        let defined_properties: HashSet<&str> =
            properties_obj.map(|map| map.keys().map(String::as_str).collect()).unwrap_or_default();
        for (key, value) in instance_obj {
            if defined_properties.contains(key.as_str()) {
                continue;
            }
            match additional {
                None | Some(Value::Bool(true)) => {}
                Some(Value::Bool(false)) => {
                    let field_path = child_path(path, key);
                    errors.push(diagnostic(
                        &field_path,
                        SchemaErrorKind::AdditionalProperty,
                        format!("不允许未知字段 `{field_path}`（additionalProperties=false）"),
                    ));
                }
                Some(additional_schema @ Value::Object(_)) => {
                    validate_at(additional_schema, value, &child_path(path, key), depth + 1, errors);
                }
                Some(_) => {}
            }
        }
    }

    // anyOf（至少一项通过）
    if let Some(branches) = schema_obj.get("anyOf").and_then(Value::as_array)
        && !branches.is_empty()
    {
        let mut any_ok = false;
        for branch in branches {
            let mut branch_errors = Vec::new();
            validate_at(branch, instance, path, depth + 1, &mut branch_errors);
            if branch_errors.is_empty() {
                any_ok = true;
                break;
            }
        }
        if !any_ok {
            errors.push(diagnostic(
                path,
                SchemaErrorKind::AnyOf,
                format!("字段 `{path}` 不满足 anyOf 中任何一个分支"),
            ));
        }
    }
}
