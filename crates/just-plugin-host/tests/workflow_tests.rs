mod common;

use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use just_flow_core::{
    FlowSignal, FlowValue, NodeTypeRegistry, PluginNodeRequest, PluginPortInput, PluginRuntime, RoundId,
    ServiceError,
};
use just_plugin_host::{
    DiagnosticKind, HostConfig, HostEvent, PluginHost, PluginState, WorkflowNodeErrorKind,
    WorkflowNodeRegistry, WorkflowNodeRuntime,
};
use serde_json::{json, Value};

fn runtime_with(config: HostConfig) -> (WorkflowNodeRuntime, PluginHost, WorkflowNodeRegistry) {
    let catalog = just_plugin_host::discover_plugins(&common::fixtures_root());
    let mut registry = WorkflowNodeRegistry::new();
    let diagnostics = registry.register_catalog(&catalog);
    assert!(
        diagnostics.iter().any(|diagnostic| diagnostic.kind == DiagnosticKind::InvalidParamSchema),
        "fixture bad schema should surface as a registry diagnostic"
    );
    let host = PluginHost::new(config);
    host.add_plugins(catalog.plugins).expect("add fixture plugins");
    let runtime = WorkflowNodeRuntime::new(host.clone(), registry.clone());
    (runtime, host, registry)
}

fn default_runtime() -> (WorkflowNodeRuntime, PluginHost, WorkflowNodeRegistry) {
    runtime_with(HostConfig::default().with_request_timeout(Duration::from_secs(3)))
}

fn plugin_request(type_id: &str, params: Value) -> PluginNodeRequest {
    let mut request = PluginNodeRequest::new("run-1", "node-1", "attempt-1", type_id, params);
    request.round_id = Some(RoundId::from("round-1"));
    request
}

fn text_input(port: &str, text: &str) -> PluginPortInput {
    PluginPortInput { port: port.to_string(), values: vec![FlowSignal::Value(FlowValue::text(text))] }
}

static NEXT_FAULT: AtomicU64 = AtomicU64::new(1);

fn fault_request(mode: &str, size: Option<u64>, timeout_ms: Option<u64>) -> PluginNodeRequest {
    let mut params = json!({"mode": mode});
    if let Some(size) = size {
        params["size"] = json!(size);
    }
    let sequence = NEXT_FAULT.fetch_add(1, Ordering::SeqCst);
    let mut request = PluginNodeRequest::new(
        "run-fault",
        format!("node-fault-{sequence}"),
        format!("attempt-fault-{sequence}"),
        "workflow-fixture.fault",
        params,
    );
    request.inputs = vec![text_input("input", "原始输入")];
    request.timeout_ms = timeout_ms;
    request
}

fn drain_progress(subscription: &just_plugin_host::EventSubscription) -> usize {
    let mut count = 0;
    while let Ok(event) = subscription.try_recv() {
        if let HostEvent::Notification { method, .. } = event {
            if method == "workflow.progress" {
                count += 1;
            }
        }
    }
    count
}

#[test]
fn registry_exposes_node_types_and_injects_core_descriptors() {
    let (_runtime, _host, registry) = default_runtime();
    assert!(registry.len() >= 3, "fixture nodes should be registered");
    let echo = registry.get("workflow-fixture.echo").expect("echo node registered");
    assert_eq!(echo.plugin_id, "workflow-fixture");
    assert_eq!(echo.entry_method(), "workflow.invoke");
    assert_eq!(echo.descriptor.name, "工作流回显");
    assert_eq!(echo.descriptor.inputs[0].name, "text");
    assert_eq!(echo.descriptor.inputs[0].data_type, just_flow_core::PortDataType::Text);
    assert!(!echo.descriptor.inputs[0].multi);
    assert_eq!(echo.descriptor.outputs.len(), 2);
    assert!(echo.descriptor.outputs[0].multi, "multi defaults to true");
    assert!(registry.get("workflow-invalid.nope").is_none());
    assert_eq!(registry.list_by_plugin("workflow-fixture").len(), 3);

    let mut core = NodeTypeRegistry::builtin();
    registry.register_into(&mut core).expect("inject into core registry");
    let core_echo = core.get_by_str("workflow-fixture.echo").expect("core sees plugin node");
    assert_eq!(core_echo.category, just_flow_core::NodeCategory::Plugin);
    assert_eq!(core_echo.params_schema["type"], json!("object"));
    assert!(registry.get("workflow-invalid.ok").is_some());
}

#[test]
fn valid_invocation_applies_defaults_preserves_unicode_and_passes_idempotency_key() {
    let (mut runtime, host, _registry) = default_runtime();
    let tricky = "  甲\u{2028}乙\u{2029}丙\n第二行  ";
    let subscription = host.subscribe("workflow-fixture").expect("subscribe");
    let mut request = plugin_request("workflow-fixture.echo", json!({}));
    request.inputs = vec![text_input("text", tricky)];
    request.round_id = Some(RoundId::from("round-7"));

    let result = runtime.invoke_node(&request).expect("valid workflow call");
    let text = result.output("text").expect("text output").as_value().expect("value signal");
    assert_eq!(text.text, format!("默认:{tricky}"));
    let meta = result
        .output("meta")
        .expect("meta output")
        .as_value()
        .and_then(|value| value.json.as_ref())
        .expect("meta json");
    assert_eq!(meta["params"], json!({"tag": "默认"}), "default applied before plugin call");
    assert_eq!(meta["inputs"][0]["values"][0]["text"], json!(tricky));
    assert_eq!(meta["inputs"][0]["values"][0]["kind"], json!("value"));
    assert_eq!(meta["runId"], json!("run-1"));
    assert_eq!(meta["nodeId"], json!("node-1"));
    assert_eq!(meta["attemptId"], json!("attempt-1"));
    assert_eq!(meta["roundId"], json!("round-7"));
    assert_eq!(
        meta["idempotencyKey"],
        json!({"runId": "run-1", "nodeId": "node-1", "attemptId": "attempt-1"}),
        "idempotency components must be passed through verbatim"
    );

    let mut saw_progress = false;
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        match subscription.try_recv() {
            Ok(HostEvent::Notification { method, params, .. }) if method == "workflow.progress" => {
                assert_eq!(params["message"], json!("正在回显"));
                assert_eq!(params["nodeId"], json!("node-1"));
                saw_progress = true;
                break;
            }
            Ok(_) => {}
            Err(_) => thread::sleep(Duration::from_millis(5)),
        }
    }
    assert!(saw_progress, "workflow.progress notification should reach subscribers");

    // Explicit param value wins over the schema default; use a new logical attempt.
    let mut custom = plugin_request("workflow-fixture.echo", json!({"tag": "自定义"}));
    custom.attempt_id = "attempt-2".into();
    custom.inputs = vec![text_input("text", "你好")];
    let result = runtime.invoke_node(&custom).expect("custom tag");
    assert_eq!(result.output("text").unwrap().as_value().unwrap().text, "自定义:你好");

    host.shutdown();
}

#[test]
fn runtime_implements_plugin_runtime_port_for_engine_use() {
    let (runtime, host, _registry) = default_runtime();
    let mut request = plugin_request("workflow-fixture.echo", json!({}));
    request.inputs = vec![text_input("text", "端口测试")];
    let mut erased: Box<dyn PluginRuntime> = Box::new(runtime);
    let result = erased.invoke(&request).expect("through PluginRuntime trait");
    assert_eq!(result.output("text").unwrap().as_value().unwrap().text, "默认:端口测试");

    let mut unknown = plugin_request("workflow-fixture.missing", json!({}));
    unknown.attempt_id = "attempt-unknown".into();
    let error: ServiceError = erased.invoke(&unknown).unwrap_err();
    assert_eq!(error.code(), "not_found");
    assert!(error.message().contains("未注册"), "got: {}", error.message());

    let mut bad_params = plugin_request("workflow-fixture.echo", json!({"tag": 123}));
    bad_params.attempt_id = "attempt-bad-params".into();
    let error = erased.invoke(&bad_params).unwrap_err();
    assert_eq!(error.code(), "invalid_input");
    assert!(error.message().contains("参数无效"), "got: {}", error.message());
    host.shutdown();
}

#[test]
fn unknown_node_type_bad_params_and_bad_inputs_are_structured_chinese_errors() {
    let (mut runtime, host, _registry) = default_runtime();
    let unknown = plugin_request("workflow-fixture.missing", json!({}));
    let error = runtime.invoke_node(&unknown).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::UnknownNodeType);
    assert_eq!(error.code(), "unknown_node_type");
    assert!(error.plugin_id.is_none());
    assert!(error.message.contains("未注册"), "got: {}", error.message);
    assert_eq!(error.into_service_error().code(), "not_found");

    let bad_type = plugin_request("workflow-fixture.echo", json!({"tag": 5}));
    let error = runtime.invoke_node(&bad_type).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::InvalidParams);
    assert!(error.message.contains("$.tag"), "got: {}", error.message);
    assert!(error.message.contains("参数无效"), "got: {}", error.message);

    let extra_param = plugin_request("workflow-fixture.echo", json!({"unknown": true}));
    let error = runtime.invoke_node(&extra_param).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::InvalidParams);
    assert!(error.message.contains("未知字段") || error.message.contains("额外"), "got: {}", error.message);

    let mut wrong_port = plugin_request("workflow-fixture.echo", json!({}));
    wrong_port.inputs = vec![text_input("missing", "x")];
    let error = runtime.invoke_node(&wrong_port).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::InvalidInput);
    assert!(error.message.contains("未在节点类型"), "got: {}", error.message);

    let mut unique_violation = plugin_request("workflow-fixture.echo", json!({}));
    unique_violation.inputs = vec![text_input("text", "a"), text_input("text", "b")];
    let error = runtime.invoke_node(&unique_violation).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::InvalidInput);
    assert!(error.message.contains("重复提供"), "got: {}", error.message);
    unique_violation.inputs = vec![PluginPortInput {
        port: "text".to_string(),
        values: vec![FlowSignal::Skipped, FlowSignal::Skipped],
    }];
    let error = runtime.invoke_node(&unique_violation).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::InvalidInput);
    assert!(error.message.contains("唯一"), "got: {}", error.message);

    let mut wrong_type = plugin_request("workflow-fixture.echo", json!({}));
    wrong_type.inputs = vec![PluginPortInput {
        port: "text".to_string(),
        values: vec![FlowSignal::Value(FlowValue::text("x").with_json(json!({"a": 1})))],
    }];
    let error = runtime.invoke_node(&wrong_type).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::InvalidInput);
    assert!(error.message.contains("文本"), "got: {}", error.message);

    let mut zero_timeout = plugin_request("workflow-fixture.fault", json!({"mode": "ok"}));
    zero_timeout.timeout_ms = Some(0);
    let error = runtime.invoke_node(&zero_timeout).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::InvalidInput);
    assert!(error.message.contains("timeout_ms"), "got: {}", error.message);

    let mut huge_timeout = plugin_request("workflow-fixture.fault", json!({"mode": "ok"}));
    huge_timeout.timeout_ms = Some(u64::MAX);
    let error = runtime.invoke_node(&huge_timeout).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::InvalidInput);
    assert!(
        error.message.contains("24 小时") || error.message.contains("不能超过"),
        "got: {}",
        error.message
    );

    let mut empty_id = plugin_request("workflow-fixture.echo", json!({}));
    empty_id.run_id = "   ".into();
    let error = runtime.invoke_node(&empty_id).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::InvalidInput);
    assert!(error.message.contains("run_id"), "got: {}", error.message);

    // UnknownPlugin: registry has the node but the host was created without adding that plugin.
    let catalog = just_plugin_host::discover_plugins(&common::fixtures_root());
    let lone = catalog.find("workflow-fixture").unwrap().clone();
    let mut registry = WorkflowNodeRegistry::new();
    registry.register_manifest(&lone);
    let empty_host = PluginHost::new(HostConfig::default());
    let mut orphan = WorkflowNodeRuntime::new(empty_host, registry);
    let error = orphan.invoke_node(&plugin_request("workflow-fixture.echo", json!({}))).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::UnknownPlugin);
    assert!(error.message.contains("未加载"), "got: {}", error.message);

    assert_eq!(
        host.state("workflow-fixture"),
        Some(PluginState::NotStarted),
        "validation failures must not start the plugin process"
    );
    host.shutdown();
}

#[test]
fn semantic_faults_are_isolated_without_killing_process_and_next_call_succeeds() {
    let (mut runtime, host, _registry) = default_runtime();
    let ok = runtime.invoke_node(&fault_request("ok", None, None)).expect("baseline ok");
    assert_eq!(ok.output("output").unwrap().as_value().unwrap().text, "ok");
    let pid = host.pid("workflow-fixture").expect("running");

    let error = runtime.invoke_node(&fault_request("bad-output", None, None)).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::InvalidOutput);
    assert!(
        error.message.contains("缺少输出端口") || error.message.contains("output"),
        "got: {}",
        error.message
    );
    assert_eq!(host.state("workflow-fixture"), Some(PluginState::Running));
    assert_eq!(host.pid("workflow-fixture"), Some(pid), "semantic error should not restart");
    runtime.invoke_node(&fault_request("ok", None, None)).expect("healthy call after bad output");

    let error = runtime.invoke_node(&fault_request("bad-type", None, None)).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::InvalidOutput);
    assert!(error.message.contains("批值") && error.message.contains("文本"), "got: {}", error.message);
    runtime.invoke_node(&fault_request("ok", None, None)).expect("healthy call after bad type");

    let error = runtime.invoke_node(&fault_request("error", None, None)).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::PluginError);
    assert!(error.message.contains("fixture_error"), "got: {}", error.message);
    assert!(error.message.contains("夹具按请求返回错误"), "got: {}", error.message);
    runtime.invoke_node(&fault_request("ok", None, None)).expect("healthy call after remote error");

    let error = runtime.invoke_node(&fault_request("path-escape", None, None)).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::PathEscape);
    assert!(error.message.contains("越界"), "got: {}", error.message);
    assert_eq!(error.clone().into_service_error().code(), "permission_denied");
    runtime.invoke_node(&fault_request("ok", None, None)).expect("healthy call after path escape");

    let error = runtime.invoke_node(&fault_request("bad-json", None, None)).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::Protocol, "got: {error:?}");
    assert!(error.message.contains("非协议"), "got: {}", error.message);
    assert_eq!(
        host.state("workflow-fixture"),
        Some(PluginState::Stopped),
        "protocol contamination must stop the current plugin generation immediately"
    );
    runtime.invoke_node(&fault_request("ok", None, None)).expect("healthy call after bad json");

    let before_protocol = Instant::now();
    let error = runtime.invoke_node(&fault_request("bad-json-hang", None, Some(1500))).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::Protocol, "got: {error:?}");
    assert!(error.message.contains("非协议"), "got: {}", error.message);
    assert!(
        before_protocol.elapsed() < Duration::from_millis(1000),
        "bad stdout must fail fast instead of waiting for timeout: {:?}",
        before_protocol.elapsed()
    );
    assert_eq!(host.state("workflow-fixture"), Some(PluginState::Stopped));
    runtime.invoke_node(&fault_request("ok", None, None)).expect("healthy call after hanging bad json");

    let error = runtime.invoke_node(&fault_request("crash", None, None)).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::Crash);
    assert!(error.message.contains("崩溃"), "got: {}", error.message);
    assert!(error.message.contains("7"), "exit code should be included, got: {}", error.message);
    assert!(host.state("workflow-fixture").unwrap().is_unhealthy());
    let recovered = runtime.invoke_node(&fault_request("ok", None, None)).expect("healthy call after crash");
    assert_eq!(recovered.output("output").unwrap().as_value().unwrap().text, "ok");
    assert_eq!(host.state("workflow-fixture"), Some(PluginState::Running));
    assert_ne!(host.pid("workflow-fixture"), Some(pid), "crash recovery must restart process");

    let before = Instant::now();
    let error = runtime.invoke_node(&fault_request("timeout", None, Some(250))).unwrap_err();
    let elapsed = before.elapsed();
    assert_eq!(error.kind, WorkflowNodeErrorKind::Timeout);
    assert!(error.message.contains("超时"), "got: {}", error.message);
    assert!(
        elapsed >= Duration::from_millis(200) && elapsed < Duration::from_secs(3),
        "elapsed: {elapsed:?}"
    );
    assert!(host.state("workflow-fixture").unwrap().is_unhealthy());
    let recovered =
        runtime.invoke_node(&fault_request("ok", None, None)).expect("healthy call after timeout");
    assert_eq!(recovered.output("output").unwrap().as_value().unwrap().text, "ok");

    // The port adapter maps timeouts to ServiceError::Timeout.
    let timeout_error =
        runtime.invoke_node(&fault_request("timeout", None, Some(200))).unwrap_err().into_service_error();
    assert_eq!(timeout_error.code(), "timeout");
    runtime.invoke_node(&fault_request("ok", None, None)).expect("healthy call after final timeout");
    host.shutdown();
}

#[test]
fn oversized_stdout_line_is_a_protocol_error_and_next_call_recovers() {
    let config =
        HostConfig::default().with_request_timeout(Duration::from_secs(3)).with_max_protocol_line_bytes(1536);
    let (mut runtime, host, _registry) = runtime_with(config);
    let error = runtime.invoke_node(&fault_request("oversized", Some(3000), None)).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::Protocol, "got: {error:?}");
    assert!(error.message.contains("超过上限"), "got: {}", error.message);
    assert!(host.state("workflow-fixture").unwrap().is_unhealthy());
    let recovered =
        runtime.invoke_node(&fault_request("ok", None, None)).expect("recovers after oversized line");
    assert_eq!(recovered.output("output").unwrap().as_value().unwrap().text, "ok");
    host.shutdown();
}

#[test]
fn stderr_lines_are_truncated_in_ring_and_in_error_context() {
    let config =
        HostConfig::default().with_request_timeout(Duration::from_secs(3)).with_max_stderr_line_bytes(64);
    let (mut runtime, host, _registry) = runtime_with(config);
    let result = runtime
        .invoke_node(&fault_request("stderr", Some(3000), None))
        .expect("stderr mode still returns a result");
    assert_eq!(result.output("output").unwrap().as_value().unwrap().text, "after-stderr");

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut truncated = false;
    while Instant::now() < deadline {
        if host.stderr_lines("workflow-fixture").iter().any(|line| line.ends_with("…[已截断]")) {
            truncated = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(truncated, "stderr ring should retain a truncated line");
    let line = host
        .stderr_lines("workflow-fixture")
        .into_iter()
        .find(|line| line.ends_with("…[已截断]"))
        .expect("truncated stderr line");
    assert!(line.starts_with("xxxxxxxx"));
    assert_eq!(line.matches('x').count(), 64, "content prefix is capped to max bytes");
    assert!(line.len() <= 64 + "…[已截断]".len() + 8);

    let error = runtime.invoke_node(&fault_request("error", None, None)).unwrap_err();
    assert_eq!(error.kind, WorkflowNodeErrorKind::PluginError);
    assert!(
        error.stderr_tail.iter().any(|line| line.ends_with("…[已截断]")),
        "tail: {:?}",
        error.stderr_tail
    );
    assert!(error.full_message().contains("stderr"), "got: {}", error.full_message());
    host.shutdown();
}

#[test]
fn text_stats_example_runs_end_to_end_through_host() {
    let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples")
        .join("workflow-plugins");
    let catalog = just_plugin_host::discover_plugins(&examples);
    assert!(catalog.diagnostics.is_empty(), "example plugin must be valid: {:?}", catalog.diagnostics);
    let manifest = catalog.find("text-stats").expect("text-stats example discovered").clone();
    let mut registry = WorkflowNodeRegistry::new();
    assert!(registry.register_manifest(&manifest).is_empty());
    let host = PluginHost::new(HostConfig::default().with_request_timeout(Duration::from_secs(3)));
    host.add_plugins(catalog.plugins).expect("add example plugin");
    let mut runtime = WorkflowNodeRuntime::new(host.clone(), registry);

    let tricky = "你好 世界
第二行";
    let mut request = plugin_request(
        "text-stats.summarize",
        json!({"label": "示例", "includeWhitespace": false, "previewLength": 20}),
    );
    request.inputs = vec![text_input("input", tricky)];
    let result = runtime.invoke_node(&request).expect("example node invocation");
    assert_eq!(result.outputs.len(), 2);
    assert_eq!(result.outputs[0].port, "summary");
    assert_eq!(result.outputs[1].port, "stats");
    let summary = result.output("summary").unwrap().as_value().unwrap();
    assert!(summary.text.starts_with("示例：7 个有效字符"), "got: {}", summary.text);
    assert!(summary.text.contains(tricky), "U+2028 must survive LF-only framing");
    let stats = result.output("stats").unwrap().as_value().unwrap().json.as_ref().unwrap();
    assert_eq!(stats["label"], json!("示例"));
    assert_eq!(stats["totalCharacters"], json!(9));
    assert_eq!(stats["countedCharacters"], json!(7));
    assert_eq!(stats["preview"], json!(tricky));
    assert_eq!(stats["truncated"], json!(false));
    host.shutdown();
}

#[test]
fn optional_entry_method_override_is_used_for_invocation() {
    let (mut runtime, host, _registry) = default_runtime();
    let mut request = plugin_request("workflow-fixture.custom-entry", json!({}));
    request.inputs = vec![text_input("input", "入口")];
    let result = runtime.invoke_node(&request).expect("custom entry node");
    let output = result.output("output").expect("custom output port");
    assert_eq!(output.as_value().unwrap().text, "入口!", "defaults + custom entry method applied");
    let mut custom_request = plugin_request("workflow-fixture.custom-entry", json!({"suffix": "?"}));
    custom_request.attempt_id = "attempt-2".into();
    custom_request.inputs = vec![text_input("input", "入口")];
    let custom = runtime.invoke_node(&custom_request).expect("explicit suffix");
    assert_eq!(custom.output("output").unwrap().as_value().unwrap().text, "入口?");
    host.shutdown();
}

#[test]
fn idempotency_cache_replays_success_without_reexecution_or_progress() {
    let (mut runtime, host, _registry) = default_runtime();
    let subscription = host.subscribe("workflow-fixture").expect("subscribe");
    let mut request = plugin_request("workflow-fixture.echo", json!({"tag": "幂等"}));
    request.inputs = vec![text_input("text", "你好")];

    let first = runtime.invoke_node(&request).expect("first invocation");
    assert_eq!(drain_progress(&subscription), 1, "first key executes plugin once");
    let pid = host.pid("workflow-fixture").expect("plugin running");

    let second = runtime.invoke_node(&request).expect("cached replay");
    assert_eq!(second, first, "duplicate key must return the identical logical result");
    assert_eq!(drain_progress(&subscription), 0, "cache hit must not call plugin or emit progress");
    assert_eq!(host.pid("workflow-fixture"), Some(pid), "cache hit must not restart plugin");

    let mut other_key = request.clone();
    other_key.attempt_id = "attempt-2".into();
    let third = runtime.invoke_node(&other_key).expect("different attempt executes");
    assert_eq!(drain_progress(&subscription), 1, "different key still executes once");
    assert_ne!(third, first, "different attempt key produces its own result metadata");
    let meta = third.output("meta").unwrap().as_value().unwrap().json.as_ref().unwrap();
    assert_eq!(meta["idempotencyKey"]["attemptId"], json!("attempt-2"));
    host.shutdown();
}

#[test]
fn idempotency_cache_is_bounded_and_evicts_least_recent() {
    let (runtime, host, _registry) = default_runtime();
    let mut runtime = runtime.with_idempotency_cache_capacity(2);
    let subscription = host.subscribe("workflow-fixture").expect("subscribe");
    let request_for = |attempt: &str| {
        let mut request = plugin_request("workflow-fixture.echo", json!({"tag": attempt}));
        request.attempt_id = attempt.into();
        request.inputs = vec![text_input("text", "缓存内容")];
        request
    };
    let k1 = request_for("cache-k1");
    let k2 = request_for("cache-k2");
    let k3 = request_for("cache-k3");

    let r1 = runtime.invoke_node(&k1).expect("k1");
    assert_eq!(drain_progress(&subscription), 1);
    runtime.invoke_node(&k2).expect("k2");
    assert_eq!(drain_progress(&subscription), 1);

    // k1 hit refreshes recency: order becomes [k2, k1].
    let r1_hit = runtime.invoke_node(&k1).expect("k1 hit");
    assert_eq!(r1_hit, r1);
    assert_eq!(drain_progress(&subscription), 0, "k1 cache hit must not execute");

    runtime.invoke_node(&k3).expect("k3");
    assert_eq!(drain_progress(&subscription), 1, "k3 evicts least-recent k2, not k1");

    let r1_again = runtime.invoke_node(&k1).expect("k1 remains cached");
    assert_eq!(r1_again, r1);
    assert_eq!(drain_progress(&subscription), 0, "k1 remained cached after k3 insertion");

    runtime.invoke_node(&k2).expect("k2 was evicted");
    assert_eq!(drain_progress(&subscription), 1, "evicted k2 executes again");
    host.shutdown();
}

#[test]
fn concurrent_same_key_in_flight_executes_once() {
    let (runtime, host, _registry) = default_runtime();
    let subscription = host.subscribe("workflow-fixture").expect("subscribe");
    let mut request = plugin_request("workflow-fixture.echo", json!({"tag": "并发", "delayMs": 150}));
    request.inputs = vec![text_input("text", "并发")];

    let mut first_runtime = runtime.clone();
    let mut second_runtime = runtime.clone();
    let first_request = request.clone();
    let second_request = request;
    let first =
        thread::spawn(move || first_runtime.invoke_node(&first_request).expect("first concurrent caller"));
    let second =
        thread::spawn(move || second_runtime.invoke_node(&second_request).expect("second concurrent caller"));
    let first = first.join().expect("first thread");
    let second = second.join().expect("second thread");
    assert_eq!(first, second, "both concurrent callers receive the same result");
    assert_eq!(drain_progress(&subscription), 1, "in-flight same-key must execute the plugin exactly once");
    host.shutdown();
}

#[test]
fn non_array_workflow_nodes_keep_manifest_commands_and_emit_diagnostic() {
    let dir = common::TempDir::new("workflow-non-array");
    let cases = [
        ("object-case", json!({}), "对象"),
        ("string-case", json!("oops"), "字符串"),
        ("null-case", Value::Null, "null"),
    ];
    for (id, raw, _) in &cases {
        dir.write(
            &format!("{id}/plugin.json"),
            &json!({
                "id": id,
                "name": id,
                "version": "1.0.0",
                "protocol": 1,
                "contributes": {
                    "commands": [{"id": format!("{id}.cmd"), "title": "保留命令"}],
                    "workflowNodes": raw,
                }
            })
            .to_string(),
        );
    }

    let catalog = just_plugin_host::discover_plugins(dir.path());
    for (id, _, type_name) in &cases {
        let manifest = catalog.find(id).expect("manifest must stay discoverable");
        assert_eq!(manifest.contributes.commands.len(), 1, "{id} commands preserved");
        assert_eq!(manifest.contributes.commands[0].id, format!("{id}.cmd"));
        assert!(manifest.contributions().iter().any(|c| c.id() == format!("{id}.cmd")));

        let (nodes, diagnostics) = manifest.workflow_nodes();
        assert!(nodes.is_empty(), "{id} has no valid workflow nodes");
        let diagnostic = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.kind == DiagnosticKind::InvalidWorkflowNode)
            .unwrap_or_else(|| panic!("{id} must produce InvalidWorkflowNode diagnostic"));
        assert!(diagnostic.message.contains("workflowNodes 必须是数组"), "got: {}", diagnostic.message);
        assert!(diagnostic.message.contains(type_name), "got: {}", diagnostic.message);
        assert!(diagnostic.path.to_string_lossy().contains(id));
        assert!(catalog.diagnostics.iter().any(|item| {
            item.kind == DiagnosticKind::InvalidWorkflowNode
                && item.path.to_string_lossy().contains(id)
                && item.message.contains("workflowNodes 必须是数组")
        }));
    }

    let host = PluginHost::new(HostConfig::default());
    host.add_plugins(catalog.plugins).expect("bad workflowNodes must not drop the plugin");
    host.shutdown();
}

#[test]
fn cross_plugin_duplicate_ids_isolation_and_no_run_diagnostics() {
    let dir = common::TempDir::new("workflow-registry-dupes");
    dir.write(
        "alpha/plugin.json",
        &json!({
            "id": "alpha", "name": "Alpha", "version": "1.0.0", "protocol": 1,
            "run": ["node", "plugin.mjs"],
            "contributes": {"workflowNodes": [{
                "id": "alpha.beta.node", "name": "节点甲", "inputs": [], "outputs": []
            }]}
        })
        .to_string(),
    );
    dir.write(
        "alpha.beta/plugin.json",
        &json!({
            "id": "alpha.beta", "name": "Alpha Beta", "version": "1.0.0", "protocol": 1,
            "run": ["node", "plugin.mjs"],
            "contributes": {"workflowNodes": [{
                "id": "alpha.beta.node", "name": "节点乙", "inputs": [], "outputs": []
            }]}
        })
        .to_string(),
    );
    dir.write(
        "norun/plugin.json",
        &json!({
            "id": "norun", "name": "No Run", "version": "1.0.0", "protocol": 1,
            "contributes": {"workflowNodes": [{
                "id": "norun.node", "name": "无入口", "inputs": [], "outputs": []
            }]}
        })
        .to_string(),
    );

    let catalog = just_plugin_host::discover_plugins(dir.path());
    assert!(catalog.find("alpha").is_some());
    assert!(catalog.find("alpha.beta").is_some(), "plugin with duplicate node still keeps its manifest");
    assert!(catalog.find("norun").is_some(), "no-run plugin manifest stays discoverable");
    assert!(catalog.diagnostics.iter().any(|diagnostic| {
        diagnostic.path.to_string_lossy().contains("norun")
            && diagnostic.kind == DiagnosticKind::InvalidWorkflowNode
            && diagnostic.message.contains("run")
    }));

    let mut registry = WorkflowNodeRegistry::new();
    assert!(registry.register_manifest(catalog.find("alpha").unwrap()).is_empty());
    let diagnostics = registry.register_manifest(catalog.find("alpha.beta").unwrap());
    assert!(diagnostics.iter().any(|diagnostic| diagnostic.kind == DiagnosticKind::DuplicateWorkflowNode));
    assert_eq!(registry.get("alpha.beta.node").unwrap().plugin_id, "alpha");
    assert_eq!(registry.list_by_plugin("alpha.beta").len(), 0);
    assert_eq!(registry.list_by_plugin("alpha").len(), 1);

    // Re-registering the same plugin is idempotent and does not create duplicates.
    assert!(registry.register_manifest(catalog.find("alpha").unwrap()).is_empty());
    assert_eq!(registry.len(), 1);

    let no_run_manifest = catalog.find("norun").unwrap();
    let before = registry.len();
    let diagnostics = registry.register_manifest(no_run_manifest);
    assert_eq!(diagnostics[0].kind, DiagnosticKind::InvalidWorkflowNode);
    assert_eq!(registry.len(), before);
    assert_eq!(registry.remove_plugin("alpha"), 1);
    assert!(registry.is_empty());
}
