use just_flow_core::*;
use serde_json::{Value, json};

fn base_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name", "count", "ratio", "enabled", "mode", "tags"],
        "properties": {
            "name": { "type": "string", "minLength": 2, "maxLength": 6 },
            "count": { "type": "integer", "minimum": 1, "maximum": 10 },
            "ratio": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
            "enabled": { "type": "boolean" },
            "mode": { "type": "string", "enum": ["fast", "safe"] },
            "tags": {
                "type": "array",
                "items": { "type": "string", "minLength": 1 },
                "minItems": 1,
                "maxItems": 3,
                "uniqueItems": true
            },
            "nested": {
                "type": "object",
                "required": ["x"],
                "properties": {
                    "x": { "type": "integer" },
                    "note": { "type": "string", "default": "说明" }
                },
                "additionalProperties": false
            },
            "optional": { "type": "string", "default": "默认值" }
        },
        "additionalProperties": false
    })
}

fn valid_params() -> Value {
    json!({
        "name": "测试",
        "count": 3,
        "ratio": 0.5,
        "enabled": true,
        "mode": "fast",
        "tags": ["a", "b"],
        "nested": { "x": 1 }
    })
}

fn errors_with(schema: &Value, params: &Value) -> Vec<SchemaDiagnostic> {
    validate_params(schema, params).expect_err("should fail validation")
}

#[test]
fn valid_params_pass_and_defaults_are_filled() {
    let schema = base_schema();
    let normalized = validate_params(&schema, &valid_params()).unwrap();
    assert_eq!(normalized["optional"], json!("默认值"));
    assert_eq!(normalized["nested"]["note"], json!("说明"));
    assert_eq!(normalized["name"], json!("测试"));
    // 字符数而不是字节数：两个中文字符满足 minLength=2
    assert_eq!("测试".chars().count(), 2);

    let without_defaults = validate_schema(&schema, &valid_params());
    assert!(without_defaults.is_empty());

    // 默认对象内部还会继续补齐嵌套默认值
    let nested_default = json!({
        "type": "object",
        "properties": {
            "obj": {
                "type": "object",
                "default": {},
                "properties": { "inner": { "type": "string", "default": "补上的" } }
            }
        }
    });
    let normalized = validate_params(&nested_default, &json!({})).unwrap();
    assert_eq!(normalized["obj"]["inner"], json!("补上的"));

    let extra = json!({"a": "x", "b": 1});
    assert!(
        validate_schema(&json!({"type": "object", "properties": {"a": {"type": "string"}}}), &extra)
            .is_empty()
    );
}

#[test]
fn required_fields_report_their_paths() {
    let schema = base_schema();
    let errors = errors_with(&schema, &json!({}));
    let paths: Vec<&str> = errors.iter().map(|error| error.path.as_str()).collect();
    for field in ["name", "count", "ratio", "enabled", "mode", "tags"] {
        let expected = format!("$.{field}");
        assert!(paths.contains(&expected.as_str()), "missing path {expected}: {paths:?}");
        let error = errors.iter().find(|error| error.path == expected).unwrap();
        assert_eq!(error.kind, SchemaErrorKind::RequiredMissing);
        assert!(error.message.contains("缺少必填字段"));
    }
    // 默认值补齐后再校验 required
    let with_default = json!({
        "type": "object",
        "required": ["a"],
        "properties": { "a": { "type": "integer", "default": 7 } }
    });
    assert!(
        validate_schema(&with_default, &json!({}))
            .iter()
            .any(|error| error.kind == SchemaErrorKind::RequiredMissing)
    );
    let normalized = validate_params(&with_default, &json!({})).unwrap();
    assert_eq!(normalized["a"], json!(7));
}

#[test]
fn type_mismatches_report_field_paths_in_chinese() {
    let schema = base_schema();

    let cases: Vec<(Value, &str, &str)> = vec![
        (json!(5), "$.name", "string"),
        (json!(1.5), "$.count", "integer"),
        (json!("3"), "$.count", "integer"),
        (json!(true), "$.ratio", "number"),
        (json!("yes"), "$.enabled", "boolean"),
        (json!(1), "$.mode", "string"),
        (json!("a"), "$.tags", "array"),
        (json!([]), "$.nested", "object"),
    ];
    for (bad_value, expected_path, expected_type) in cases {
        let mut params = valid_params();
        let field = expected_path.trim_start_matches("$.").to_string();
        params[&field] = bad_value;
        let errors = errors_with(&schema, &params);
        let error = errors
            .iter()
            .find(|error| error.path == expected_path && error.kind == SchemaErrorKind::TypeMismatch)
            .unwrap_or_else(|| panic!("expected TypeMismatch at {expected_path}: {errors:?}"));
        assert!(
            error.message.contains(expected_type) && error.message.contains("应为"),
            "message should be Chinese + type: {}",
            error.message
        );
        assert!(error.message.contains("字段"));
    }

    let mut params = valid_params();
    params["tags"] = json!([1]);
    let errors = errors_with(&schema, &params);
    assert!(
        errors.iter().any(|error| error.path == "$.tags[0]" && error.kind == SchemaErrorKind::TypeMismatch)
    );

    let mut params = valid_params();
    params["nested"] = json!({"x": "no"});
    let errors = errors_with(&schema, &params);
    assert!(
        errors.iter().any(|error| error.path == "$.nested.x" && error.kind == SchemaErrorKind::TypeMismatch)
    );

    // integer 接受数学上为整数的浮点数（1.0）
    let mut params = valid_params();
    params["count"] = json!(1.0);
    assert!(validate_schema(&schema, &params).is_empty());
}

#[test]
fn enum_ranges_lengths_and_array_constraints_are_reported() {
    let schema = base_schema();
    let cases: Vec<(Value, &str, SchemaErrorKind)> = vec![
        (json!({"count": 0}), "$.count", SchemaErrorKind::Minimum),
        (json!({"count": 11}), "$.count", SchemaErrorKind::Maximum),
        (json!({"ratio": -0.1}), "$.ratio", SchemaErrorKind::Minimum),
        (json!({"ratio": 1.1}), "$.ratio", SchemaErrorKind::Maximum),
        (json!({"name": "a"}), "$.name", SchemaErrorKind::MinLength),
        (json!({"name": "1234567"}), "$.name", SchemaErrorKind::MaxLength),
        (json!({"mode": "turbo"}), "$.mode", SchemaErrorKind::EnumMismatch),
        (json!({"tags": []}), "$.tags", SchemaErrorKind::MinItems),
        (json!({"tags": ["a", "b", "c", "d"]}), "$.tags", SchemaErrorKind::MaxItems),
        (json!({"tags": ["a", "a"]}), "$.tags[1]", SchemaErrorKind::UniqueItems),
    ];
    for (change, expected_path, expected_kind) in cases {
        let mut params = valid_params();
        for (key, value) in change.as_object().unwrap() {
            params[key] = value.clone();
        }
        let errors = errors_with(&schema, &params);
        assert!(
            errors.iter().any(|error| error.path == expected_path && error.kind == expected_kind),
            "expected {expected_kind:?} at {expected_path}, got {errors:?}"
        );
        assert!(errors.iter().any(|error| error.message.contains("字段")));
    }
}

#[test]
fn unknown_field_policy_is_documented_and_configurable() {
    let schema = base_schema();
    let mut params = valid_params();
    params["extra"] = json!(true);
    let errors = errors_with(&schema, &params);
    let error = errors.iter().find(|error| error.kind == SchemaErrorKind::AdditionalProperty).unwrap();
    assert_eq!(error.path, "$.extra");
    assert!(error.message.contains("不允许未知字段"));

    let mut params = valid_params();
    params["nested"]["extra"] = json!(1);
    let errors = errors_with(&schema, &params);
    assert!(
        errors
            .iter()
            .any(|error| error.path == "$.nested.extra" && error.kind == SchemaErrorKind::AdditionalProperty)
    );

    // 默认（没有 additionalProperties）允许未知字段
    let permissive = json!({
        "type": "object",
        "properties": { "a": { "type": "string" } }
    });
    assert!(validate_schema(&permissive, &json!({"a": "x", "extra": 1})).is_empty());

    // additionalProperties 为 schema 时按 schema 校验未知字段
    let typed = json!({
        "type": "object",
        "properties": { "a": { "type": "string" } },
        "additionalProperties": { "type": "integer" }
    });
    assert!(validate_schema(&typed, &json!({"a": "x", "b": 2})).is_empty());
    let errors = validate_schema(&typed, &json!({"a": "x", "b": "no"}));
    assert!(errors.iter().any(|error| error.path == "$.b" && error.kind == SchemaErrorKind::TypeMismatch));
}

#[test]
fn invalid_schemas_are_reported_instead_of_panicking() {
    let root_not_object = validate_schema(&json!("not-a-schema"), &json!({}));
    assert_eq!(root_not_object[0].kind, SchemaErrorKind::InvalidSchema);
    assert_eq!(root_not_object[0].path, "$");

    let unknown_type = validate_schema(&json!({"type": "weird"}), &json!("x"));
    assert!(unknown_type.iter().any(|error| error.kind == SchemaErrorKind::InvalidSchema));

    let bad_properties = validate_schema(&json!({"type": "object", "properties": []}), &json!({}));
    assert!(bad_properties.iter().any(|error| error.kind == SchemaErrorKind::InvalidSchema));

    let bad_required = validate_schema(&json!({"type": "object", "required": "x"}), &json!({}));
    assert!(bad_required.iter().any(|error| error.kind == SchemaErrorKind::InvalidSchema));

    let bad_length = validate_schema(
        &json!({"type": "object", "properties": {"a": {"type": "string", "minLength": "2"}}}),
        &json!({"a": "x"}),
    );
    assert!(bad_length.iter().any(|error| error.path == "$.a"
        && error.kind == SchemaErrorKind::InvalidSchema
        && error.message.contains("minLength")));
}

#[test]
fn any_of_and_type_arrays_are_supported() {
    let schema = json!({
        "type": "object",
        "properties": {
            "v": { "anyOf": [ { "type": "string" }, { "type": "integer", "minimum": 5 } ] }
        }
    });
    assert!(validate_schema(&schema, &json!({"v": "x"})).is_empty());
    assert!(validate_schema(&schema, &json!({"v": 6})).is_empty());
    let errors = validate_schema(&schema, &json!({"v": 2}));
    assert!(errors.iter().any(|error| error.path == "$.v" && error.kind == SchemaErrorKind::AnyOf));
    let errors = validate_schema(&schema, &json!({"v": true}));
    assert!(errors.iter().any(|error| error.kind == SchemaErrorKind::AnyOf));

    let nullable = json!({"type": ["string", "null"]});
    assert!(validate_schema(&nullable, &json!("x")).is_empty());
    assert!(validate_schema(&nullable, &json!(null)).is_empty());
    let errors = validate_schema(&nullable, &json!(1));
    assert!(
        errors
            .iter()
            .any(|error| error.kind == SchemaErrorKind::TypeMismatch && error.message.contains("string"))
    );
}

#[test]
fn schema_validation_is_deterministic_and_does_not_mutate_inputs() {
    let schema = base_schema();
    let params = valid_params();
    let before = params.clone();
    let first = validate_params(&schema, &params).unwrap();
    let second = validate_params(&schema, &params).unwrap();
    assert_eq!(first, second);
    assert_eq!(params, before);
    assert_eq!(first["optional"], json!("默认值"));
}

#[test]
fn bad_schema_keyword_types_are_reported_for_any_instance_type() {
    let cases: Vec<(Value, Value, &str)> = vec![
        (json!({"minimum": "bad"}), json!("text"), "minimum"),
        (json!({"maximum": true}), json!({"a": 1}), "maximum"),
        (json!({"minLength": "2"}), json!({"a": 1}), "minLength"),
        (json!({"maxLength": -1}), json!([1, 2]), "maxLength"),
        (json!({"minItems": "1"}), json!({"a": 1}), "minItems"),
        (json!({"maxItems": 1.5}), json!("x"), "maxItems"),
        (json!({"uniqueItems": "yes"}), json!("x"), "uniqueItems"),
        (json!({"items": "nope"}), json!({"a": 1}), "items"),
        (json!({"properties": []}), json!("x"), "properties"),
        (json!({"required": "name"}), json!("x"), "required"),
        (json!({"required": ["a", 1]}), json!({"a": 1}), "required 的元素"),
        (json!({"additionalProperties": "no"}), json!("x"), "additionalProperties"),
        (json!({"enum": "not-array"}), json!(1), "enum"),
        (json!({"anyOf": "not-array"}), json!(1), "anyOf"),
    ];
    for (schema, instance, needle) in cases {
        let errors = validate_schema(&schema, &instance);
        assert!(
            errors.iter().any(|error| error.kind == SchemaErrorKind::InvalidSchema
                && error.path == "$"
                && error.message.contains(needle)),
            "schema {schema} with instance {instance} should report InvalidSchema({needle}): {errors:?}"
        );
    }

    // 合法关键字只约束匹配的实例类型，对其它实例类型应静默忽略而不是报错
    assert!(validate_schema(&json!({"minimum": 1}), &json!("text")).is_empty());
    assert!(validate_schema(&json!({"minLength": 2}), &json!({"a": 1})).is_empty());
    assert!(validate_schema(&json!({"minItems": 1}), &json!("x")).is_empty());
    assert!(validate_schema(&json!({"properties": {"a": {"type": "string"}}}), &json!("x")).is_empty());
    assert!(validate_schema(&json!({"required": ["a"]}), &json!(1)).is_empty());

    // 嵌套字段上的坏关键字也要带字段路径
    let nested = json!({
        "type": "object",
        "properties": { "field": { "minimum": "bad" } }
    });
    let errors = validate_schema(&nested, &json!({"field": "text"}));
    assert!(
        errors.iter().any(|error| error.path == "$.field"
            && error.kind == SchemaErrorKind::InvalidSchema
            && error.message.contains("minimum")),
        "got: {errors:?}"
    );
}

#[test]
fn schema_precheck_is_independent_of_instance_type_and_missing_properties() {
    // 带 type 且实例类型不匹配时，坏关键字仍要被预检（同时保留正常 TypeMismatch）
    let cases: Vec<(Value, Value, &str)> = vec![
        (json!({"type": "integer", "minimum": "bad"}), json!("text"), "minimum"),
        (json!({"type": "object", "properties": []}), json!("x"), "properties"),
        (json!({"type": "string", "uniqueItems": "bad"}), json!(123), "uniqueItems"),
        (json!({"type": "string", "enum": "bad"}), json!(1), "enum"),
        (json!({"type": "array", "items": "bad"}), json!("x"), "items"),
    ];
    for (schema, instance, needle) in cases {
        let errors = validate_schema(&schema, &instance);
        assert!(
            errors.iter().any(|error| error.kind == SchemaErrorKind::TypeMismatch && error.path == "$"),
            "schema {schema} with instance {instance} must keep TypeMismatch: {errors:?}"
        );
        assert!(
            errors.iter().any(|error| error.kind == SchemaErrorKind::InvalidSchema
                && error.path == "$"
                && error.message.contains(needle)),
            "schema {schema} with instance {instance} must report InvalidSchema({needle}): {errors:?}"
        );
    }

    // 属性缺省时仍然预检该属性 schema（即使父实例是对象且没有该属性）
    let missing_property = json!({
        "type": "object",
        "properties": { "a": { "type": "string", "minLength": "bad" } }
    });
    let errors = validate_schema(&missing_property, &json!({}));
    assert_eq!(errors.len(), 1, "unexpected errors: {errors:?}");
    assert_eq!(errors[0].path, "$.a");
    assert_eq!(errors[0].kind, SchemaErrorKind::InvalidSchema);
    assert!(errors[0].message.contains("minLength"));

    // 嵌套缺省父属性也要递归到底
    let nested_missing = json!({
        "type": "object",
        "properties": {
            "outer": {
                "type": "object",
                "properties": { "inner": { "type": "array", "minItems": "bad" } }
            }
        }
    });
    let errors = validate_schema(&nested_missing, &json!({}));
    assert!(
        errors.iter().any(|error| error.path == "$.outer.inner"
            && error.kind == SchemaErrorKind::InvalidSchema
            && error.message.contains("minItems")),
        "got: {errors:?}"
    );

    // 无元素的数组也要预检 items 子 schema
    let empty_array_bad_items = json!({
        "type": "array",
        "items": { "type": "string", "minLength": "bad" }
    });
    let errors = validate_schema(&empty_array_bad_items, &json!([]));
    assert!(
        errors.iter().any(|error| error.path == "$[0]"
            && error.kind == SchemaErrorKind::InvalidSchema
            && error.message.contains("minLength")),
        "got: {errors:?}"
    );

    // 没有未知字段时也要预检 additionalProperties 子 schema；用 $.* 占位
    let bad_additional = json!({
        "type": "object",
        "additionalProperties": { "type": "string", "maxLength": "bad" }
    });
    let errors = validate_schema(&bad_additional, &json!({}));
    assert!(
        errors.iter().any(|error| error.path == "$.*"
            && error.kind == SchemaErrorKind::InvalidSchema
            && error.message.contains("maxLength")),
        "got: {errors:?}"
    );

    // anyOf 的每个分支都预检，即使前面的分支已通过
    let bad_any_of = json!({
        "anyOf": [
            { "type": "string" },
            { "type": "integer", "minimum": "bad" }
        ]
    });
    let errors = validate_schema(&bad_any_of, &json!("ok"));
    assert!(
        errors.iter().any(|error| error.path == "$"
            && error.kind == SchemaErrorKind::InvalidSchema
            && error.message.contains("minimum")),
        "got: {errors:?}"
    );

    // 正常实例的类型/约束诊断仍保留
    let mismatch = validate_schema(&json!({"type": "integer", "minimum": 5}), &json!("text"));
    assert_eq!(mismatch.len(), 1);
    assert_eq!(mismatch[0].kind, SchemaErrorKind::TypeMismatch);
    let constraint = validate_schema(&json!({"type": "string", "minLength": 2}), &json!("x"));
    assert_eq!(constraint.len(), 1);
    assert_eq!(constraint[0].kind, SchemaErrorKind::MinLength);
}
