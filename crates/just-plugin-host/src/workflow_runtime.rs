//! 工作流节点执行适配器：把 PluginNodeRequest 经现有 JSONL 宿主发给插件。
//!
//! 协议（method 默认 workflow.invoke，可由 entry.method 覆盖）：
//!
//! 请求 params：
//! - nodeTypeId、params（已校验并补默认值）、inputs（port/values，values 为 FlowSignal 数组）
//! - runId、nodeId、attemptId、可选 roundId、idempotencyKey（三个原始字符串字段）
//!
//! 响应 result：{ "outputs": [ { "port": "...", "signal": { "kind": "...", ... } } ] }
//! 每个声明的输出端口必须出现一次，不能有未知或重复端口；文本/JSON/批值端口严格校验。
//!
//! 传输级故障（超时、崩溃、超长协议行）由宿主隔离为 unhealthy；本适配器在
//! 下一次调用前只对 unhealthy 的插件显式 reload 一次，让后续健康调用可恢复。
//! 语义级错误（坏输出/路径越界/远端错误）不杀进程，下一次调用仍可直接执行。
//!
//! 幂等硬契约（just-flow-core PluginRuntime）：成功结果按 (runId, nodeId, attemptId)
//! 缓存在有界 LRU 中；重复键（包括并发同键在途请求）直接返回同一结果，不再调用
//! 插件、不产生额外 progress 或副作用。缓存未命中（被淘汰或运行时重启）才会再次
//! 调用，此时幂等键仍原样传给插件，跨进程副作用由插件按同一键保证幂等。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use just_flow_core::{
    validate_params, FlowSignal, PluginNodeRequest, PluginNodeResult, PluginPortOutput, PluginRuntime,
    PortDataType, PortDescriptor, ServiceError,
};
use serde::Serialize;
use serde_json::{json, Value};

use crate::host::{EventSubscription, HostError, HostEvent, PluginHost, PluginState};
use crate::manifest::path_within;
use crate::workflow::{WorkflowNodeDefinition, WorkflowNodeRegistry, WORKFLOW_INVOKE_METHOD};

const STDERR_TAIL_LINES: usize = 5;
/// 单次工作流节点调用的超时上限（24 小时），避免超大毫秒数导致 deadline 溢出。
const MAX_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;
/// 默认的成功结果幂等缓存容量（按 (runId, nodeId, attemptId) 计）。
pub const DEFAULT_IDEMPOTENCY_CACHE_CAPACITY: usize = 256;

/// 工作流节点调用失败的类别；code() 给出稳定 snake_case 字符串。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowNodeErrorKind {
    UnknownNodeType,
    UnknownPlugin,
    InvalidParams,
    InvalidInput,
    Timeout,
    PluginError,
    Crash,
    Protocol,
    InvalidOutput,
    PathEscape,
    Unavailable,
}

impl WorkflowNodeErrorKind {
    /// 稳定机器可读错误码。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownNodeType => "unknown_node_type",
            Self::UnknownPlugin => "unknown_plugin",
            Self::InvalidParams => "invalid_params",
            Self::InvalidInput => "invalid_input",
            Self::Timeout => "timeout",
            Self::PluginError => "plugin_error",
            Self::Crash => "crash",
            Self::Protocol => "protocol",
            Self::InvalidOutput => "invalid_output",
            Self::PathEscape => "path_escape",
            Self::Unavailable => "unavailable",
        }
    }
}

impl std::fmt::Display for WorkflowNodeErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 结构化的中文工作流节点错误：稳定类别 + 上下文 + 有界 stderr 末尾。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowNodeError {
    /// 稳定错误类别。
    pub kind: WorkflowNodeErrorKind,
    /// 所属插件 id（未知节点类型时为空）。
    pub plugin_id: Option<String>,
    /// 请求的节点类型 id。
    pub node_type_id: String,
    /// 中文基础说明（尚不含 stderr 末尾）。
    pub message: String,
    /// 失败时宿主 stderr 环的最后几行（每行已由宿主截断）。
    pub stderr_tail: Vec<String>,
}

impl WorkflowNodeError {
    fn new(
        kind: WorkflowNodeErrorKind,
        plugin_id: Option<&str>,
        node_type_id: &str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            plugin_id: plugin_id.map(str::to_string),
            node_type_id: node_type_id.to_string(),
            message: message.into(),
            stderr_tail: Vec::new(),
        }
    }

    fn with_stderr(mut self, stderr_tail: Vec<String>) -> Self {
        self.stderr_tail = stderr_tail;
        self
    }

    /// 稳定机器可读错误码。
    pub fn code(&self) -> &'static str {
        self.kind.as_str()
    }

    /// 完整中文说明；有 stderr 尾部时追加，便于诊断。
    pub fn full_message(&self) -> String {
        if self.stderr_tail.is_empty() {
            self.message.clone()
        } else {
            format!("{}；插件 stderr 末尾：{}", self.message, self.stderr_tail.join(" | "))
        }
    }

    /// 转成共享 ServiceError 供 PluginRuntime 端口返回。
    ///
    /// unknown_* → NotFound；invalid_input/invalid_params → InvalidInput；
    /// timeout → Timeout；path_escape → PermissionDenied；插件/协议/输出/不可用
    /// → Unavailable。更细的类别请直接使用 invoke_node 返回的本类型。
    pub fn into_service_error(self) -> ServiceError {
        let message = self.full_message();
        match self.kind {
            WorkflowNodeErrorKind::UnknownNodeType | WorkflowNodeErrorKind::UnknownPlugin => {
                ServiceError::not_found(message)
            }
            WorkflowNodeErrorKind::InvalidParams | WorkflowNodeErrorKind::InvalidInput => {
                ServiceError::invalid_input(message)
            }
            WorkflowNodeErrorKind::Timeout => ServiceError::timeout(message),
            WorkflowNodeErrorKind::PathEscape => ServiceError::permission_denied(message),
            WorkflowNodeErrorKind::PluginError
            | WorkflowNodeErrorKind::Crash
            | WorkflowNodeErrorKind::Protocol
            | WorkflowNodeErrorKind::InvalidOutput
            | WorkflowNodeErrorKind::Unavailable => ServiceError::unavailable(message),
        }
    }
}

impl std::fmt::Display for WorkflowNodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.full_message())
    }
}

impl std::error::Error for WorkflowNodeError {}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct IdempotencyKey {
    run_id: String,
    node_id: String,
    attempt_id: String,
}

impl IdempotencyKey {
    fn from_request(request: &PluginNodeRequest) -> Self {
        Self {
            run_id: request.run_id.as_str().to_string(),
            node_id: request.node_id.as_str().to_string(),
            attempt_id: request.attempt_id.as_str().to_string(),
        }
    }
}

enum CacheSlot {
    InFlight,
    Ready(PluginNodeResult),
}

struct IdempotencyCacheState {
    capacity: usize,
    entries: HashMap<IdempotencyKey, CacheSlot>,
    order: VecDeque<IdempotencyKey>,
}

struct IdempotencyCache {
    state: Mutex<IdempotencyCacheState>,
    ready: Condvar,
}

impl IdempotencyCache {
    fn new(capacity: usize) -> Arc<Self> {
        let capacity = capacity.max(1);
        Arc::new(Self {
            state: Mutex::new(IdempotencyCacheState {
                capacity,
                entries: HashMap::new(),
                order: VecDeque::new(),
            }),
            ready: Condvar::new(),
        })
    }

    fn begin(self: &Arc<Self>, key: &IdempotencyKey) -> InvocationClaim {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        loop {
            if let Some(CacheSlot::Ready(result)) = state.entries.get(key) {
                let cached = result.clone();
                if let Some(position) = state.order.iter().position(|existing| existing == key) {
                    state.order.remove(position);
                }
                state.order.push_back(key.clone());
                return InvocationClaim::Hit(cached);
            }
            if matches!(state.entries.get(key), Some(CacheSlot::InFlight)) {
                state = self.ready.wait(state).unwrap_or_else(|error| error.into_inner());
                continue;
            }
            state.entries.insert(key.clone(), CacheSlot::InFlight);
            return InvocationClaim::Leader(InFlightGuard {
                cache: Arc::clone(self),
                key: key.clone(),
                active: true,
            });
        }
    }
}

enum InvocationClaim {
    Hit(PluginNodeResult),
    Leader(InFlightGuard),
}

struct InFlightGuard {
    cache: Arc<IdempotencyCache>,
    key: IdempotencyKey,
    active: bool,
}

impl InFlightGuard {
    fn complete(mut self, result: PluginNodeResult) {
        if !self.active {
            return;
        }
        let mut state = self.cache.state.lock().unwrap_or_else(|error| error.into_inner());
        state.entries.insert(self.key.clone(), CacheSlot::Ready(result));
        state.order.retain(|existing| existing != &self.key);
        state.order.push_back(self.key.clone());
        while state.order.len() > state.capacity {
            let Some(oldest) = state.order.pop_front() else {
                break;
            };
            if matches!(state.entries.get(&oldest), Some(CacheSlot::Ready(_))) {
                state.entries.remove(&oldest);
            }
        }
        drop(state);
        self.active = false;
        self.cache.ready.notify_all();
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut state = self.cache.state.lock().unwrap_or_else(|error| error.into_inner());
        if matches!(state.entries.get(&self.key), Some(CacheSlot::InFlight)) {
            state.entries.remove(&self.key);
        }
        drop(state);
        self.cache.ready.notify_all();
    }
}

/// 进程外工作流节点运行时：持有 PluginHost（可克隆的共享句柄）、节点注册表与
/// 成功结果的有界幂等缓存。
///
/// 直接实现 just-flow-core 的 PluginRuntime；引擎只需依赖该 trait 或调用
/// invoke_node 获取更细的 WorkflowNodeErrorKind。Clone 出来的运行时共享同一份
/// 幂等缓存，便于并发同键调用只执行一次。
#[derive(Clone)]
pub struct WorkflowNodeRuntime {
    host: PluginHost,
    registry: WorkflowNodeRegistry,
    cache: Arc<IdempotencyCache>,
}

impl WorkflowNodeRuntime {
    /// 用已装配插件的宿主与注册表构造运行时；默认幂等缓存容量为
    /// [DEFAULT_IDEMPOTENCY_CACHE_CAPACITY]。
    pub fn new(host: PluginHost, registry: WorkflowNodeRegistry) -> Self {
        Self { host, registry, cache: IdempotencyCache::new(DEFAULT_IDEMPOTENCY_CACHE_CAPACITY) }
    }

    /// 设置成功结果的幂等缓存容量（至少保留 1 条；默认 256）。
    pub fn with_idempotency_cache_capacity(mut self, capacity: usize) -> Self {
        self.cache = IdempotencyCache::new(capacity);
        self
    }

    /// 底层插件宿主句柄（用于订阅事件、stderr 或显式关闭/重载）。
    pub fn host(&self) -> &PluginHost {
        &self.host
    }

    /// 当前节点注册表。
    pub fn registry(&self) -> &WorkflowNodeRegistry {
        &self.registry
    }

    /// 执行一次工作流节点调用，返回细粒度结构化错误。
    ///
    /// 成功结果按 (run_id, node_id, attempt_id) 缓存；同键重复调用直接返回缓存的
    /// 同一结果，不再调用插件（也不产生额外事件/副作用）。并发同键若命中在途请求，
    /// 等待首个调用完成后直接复用其结果；失败不缓存，等待者或后续调用可重试。
    pub fn invoke_node(
        &mut self,
        request: &PluginNodeRequest,
    ) -> Result<PluginNodeResult, WorkflowNodeError> {
        let requested_type = request.type_id.as_str().to_string();
        validate_identity(request)
            .map_err(|(kind, message)| WorkflowNodeError::new(kind, None, &requested_type, message))?;

        let key = IdempotencyKey::from_request(request);
        match self.cache.begin(&key) {
            InvocationClaim::Hit(result) => Ok(result),
            InvocationClaim::Leader(flight) => {
                let outcome = self.invoke_uncached(request);
                if let Ok(result) = &outcome {
                    flight.complete(result.clone());
                }
                outcome
            }
        }
    }

    fn invoke_uncached(&self, request: &PluginNodeRequest) -> Result<PluginNodeResult, WorkflowNodeError> {
        let requested_type = request.type_id.as_str().to_string();
        let Some(definition) = self.registry.get(request.type_id.as_str()).cloned() else {
            return Err(WorkflowNodeError::new(
                WorkflowNodeErrorKind::UnknownNodeType,
                None,
                &requested_type,
                format!("未注册的工作流节点类型 {requested_type}；请检查插件清单是否通过校验"),
            ));
        };
        let plugin_id = definition.plugin_id.clone();
        let type_id = definition.descriptor.type_id.as_str().to_string();

        let Some(state) = self.host.state(&plugin_id) else {
            return Err(WorkflowNodeError::new(
                WorkflowNodeErrorKind::UnknownPlugin,
                Some(&plugin_id),
                &type_id,
                format!("插件 {plugin_id} 未加载到当前宿主；请先加入插件清单"),
            ));
        };

        if matches!(state, PluginState::Unhealthy { .. }) {
            if let Err(error) = self.host.reload(&plugin_id) {
                return Err(host_error(&self.host, &plugin_id, &type_id, error));
            }
        }

        let params = match validate_params(&definition.descriptor.params_schema, &request.params) {
            Ok(params) => params,
            Err(diagnostics) => {
                let detail = diagnostics
                    .iter()
                    .map(|diagnostic| format!("{}：{}", diagnostic.path, diagnostic.message))
                    .collect::<Vec<_>>()
                    .join("；");
                return Err(WorkflowNodeError::new(
                    WorkflowNodeErrorKind::InvalidParams,
                    Some(&plugin_id),
                    &type_id,
                    format!("节点类型 {type_id} 的参数无效：{detail}"),
                ));
            }
        };

        validate_inputs(&definition, &request.inputs).map_err(|message| {
            WorkflowNodeError::new(
                WorkflowNodeErrorKind::InvalidInput,
                Some(&plugin_id),
                &type_id,
                format!("节点类型 {type_id} 的输入无效：{message}"),
            )
        })?;

        let timeout = match request.timeout_ms {
            None => None,
            Some(0) => {
                return Err(WorkflowNodeError::new(
                    WorkflowNodeErrorKind::InvalidInput,
                    Some(&plugin_id),
                    &type_id,
                    "timeout_ms 必须大于 0 毫秒",
                ));
            }
            Some(milliseconds) if milliseconds > MAX_TIMEOUT_MS => {
                return Err(WorkflowNodeError::new(
                    WorkflowNodeErrorKind::InvalidInput,
                    Some(&plugin_id),
                    &type_id,
                    format!("timeout_ms 不能超过 {MAX_TIMEOUT_MS} 毫秒（24 小时）"),
                ));
            }
            Some(milliseconds) => Some(Duration::from_millis(milliseconds)),
        };

        let plugin_dir = self.host.plugin_dir(&plugin_id).unwrap_or_default();
        let payload = invoke_payload(&type_id, &params, request);
        let subscription = match self.host.subscribe(&plugin_id) {
            Ok(subscription) => subscription,
            Err(error) => return Err(host_error(&self.host, &plugin_id, &type_id, error)),
        };
        let _ = protocol_errors(&subscription);

        let method = entry_method(&definition);
        let call_timeout = timeout.unwrap_or_else(|| self.host.default_request_timeout());
        let pending = match self.host.request_async(&plugin_id, method, payload, call_timeout) {
            Ok(pending) => pending,
            Err(error) => return Err(host_error(&self.host, &plugin_id, &type_id, error)),
        };
        let mut seen_protocol_errors = Vec::new();
        let outcome = loop {
            let new_errors = protocol_errors(&subscription);
            if !new_errors.is_empty() {
                seen_protocol_errors.extend(new_errors);
                drop(pending);
                // 协议污染时隔离该插件的当前代际；下一次调用会 lazy 启动新进程。
                let _ = self.host.stop(&plugin_id);
                return Err(protocol_error(&self.host, &plugin_id, &type_id, &seen_protocol_errors));
            }
            match pending.try_recv() {
                Ok(Some(outcome)) => break outcome,
                Ok(None) => std::thread::sleep(Duration::from_millis(2)),
                Err(_) => {
                    break Err(HostError::Unhealthy {
                        plugin_id: plugin_id.clone(),
                        reason: "等待插件响应时通道已关闭".to_string(),
                    });
                }
            }
        };
        seen_protocol_errors.extend(protocol_errors(&subscription));
        if !seen_protocol_errors.is_empty() {
            let _ = self.host.stop(&plugin_id);
            return Err(protocol_error(&self.host, &plugin_id, &type_id, &seen_protocol_errors));
        }

        let value = match outcome {
            Ok(value) => value,
            Err(error) => return Err(host_error(&self.host, &plugin_id, &type_id, error)),
        };

        match parse_outputs(&definition, value, &plugin_dir) {
            Ok(outputs) => Ok(outputs),
            Err((kind, message)) => Err(error_with_stderr(
                &self.host,
                kind,
                &plugin_id,
                &type_id,
                format!("工作流节点 {type_id} 输出无效：{message}"),
            )),
        }
    }
}

impl PluginRuntime for WorkflowNodeRuntime {
    fn invoke(&mut self, request: &PluginNodeRequest) -> Result<PluginNodeResult, ServiceError> {
        self.invoke_node(request).map_err(WorkflowNodeError::into_service_error)
    }
}

fn entry_method(definition: &WorkflowNodeDefinition) -> &str {
    let method = definition.entry_method();
    if method.is_empty() {
        WORKFLOW_INVOKE_METHOD
    } else {
        method
    }
}

fn validate_identity(request: &PluginNodeRequest) -> Result<(), (WorkflowNodeErrorKind, String)> {
    if request.run_id.as_str().trim().is_empty() {
        return Err((WorkflowNodeErrorKind::InvalidInput, "run_id 不能为空".to_string()));
    }
    if request.node_id.as_str().trim().is_empty() {
        return Err((WorkflowNodeErrorKind::InvalidInput, "node_id 不能为空".to_string()));
    }
    if request.attempt_id.as_str().trim().is_empty() {
        return Err((WorkflowNodeErrorKind::InvalidInput, "attempt_id 不能为空".to_string()));
    }
    if let Some(round_id) = &request.round_id {
        if round_id.as_str().trim().is_empty() {
            return Err((WorkflowNodeErrorKind::InvalidInput, "round_id 不能为空字符串".to_string()));
        }
    }
    Ok(())
}

fn invoke_payload(type_id: &str, params: &Value, request: &PluginNodeRequest) -> Value {
    let idempotency_key = json!({
        "runId": request.run_id.as_str(),
        "nodeId": request.node_id.as_str(),
        "attemptId": request.attempt_id.as_str(),
    });
    let mut payload = json!({
        "nodeTypeId": type_id,
        "params": params,
        "inputs": request.inputs,
        "runId": request.run_id.as_str(),
        "nodeId": request.node_id.as_str(),
        "attemptId": request.attempt_id.as_str(),
        "idempotencyKey": idempotency_key,
    });
    if let Some(round_id) = &request.round_id {
        payload["roundId"] = json!(round_id.as_str());
    }
    payload
}

fn validate_inputs(
    definition: &WorkflowNodeDefinition,
    inputs: &[just_flow_core::PluginPortInput],
) -> Result<(), String> {
    let mut seen = HashSet::new();
    for input in inputs {
        if input.port.trim().is_empty() {
            return Err("输入端口名不能为空".to_string());
        }
        if !seen.insert(input.port.as_str()) {
            return Err(format!("输入端口 {} 重复提供", input.port));
        }
        let Some(port) = definition.descriptor.inputs.iter().find(|port| port.name == input.port) else {
            return Err(format!(
                "输入端口 {} 未在节点类型 {} 中声明",
                input.port, definition.descriptor.type_id
            ));
        };
        if input.values.is_empty() {
            return Err(format!("输入端口 {} 至少需要一个信号", input.port));
        }
        if !port.multi && input.values.len() > 1 {
            return Err(format!(
                "输入端口 {} 声明为唯一端口（multi=false），但收到 {} 个信号",
                input.port,
                input.values.len()
            ));
        }
        for signal in &input.values {
            validate_signal_for_port(port, signal)
                .map_err(|reason| format!("输入端口 {}：{reason}", input.port))?;
        }
    }
    Ok(())
}

fn validate_signal_for_port(port: &PortDescriptor, signal: &FlowSignal) -> Result<(), String> {
    let label = match port.data_type {
        PortDataType::Any => "任意",
        PortDataType::Flow => "数据",
        PortDataType::Text => "文本",
        PortDataType::Json => "JSON",
        PortDataType::Batch => "批值",
        PortDataType::Context => "上下文",
    };
    match signal {
        FlowSignal::Skipped | FlowSignal::Failure(_) => Ok(()),
        FlowSignal::Value(value) => match port.data_type {
            PortDataType::Any | PortDataType::Flow => Ok(()),
            PortDataType::Text => {
                if value.json.is_none()
                    && value.attachments.is_empty()
                    && value.skill_refs.is_empty()
                    && value.mcp_refs.is_empty()
                {
                    Ok(())
                } else {
                    Err(format!("声明为{label}端口，但值包含 JSON、附件或能力引用"))
                }
            }
            PortDataType::Json => {
                if value.json.is_some() {
                    Ok(())
                } else {
                    Err(format!("声明为{label}端口，但值缺少 json 字段"))
                }
            }
            PortDataType::Batch => Err(format!("声明为{label}端口，但收到普通值")),
            PortDataType::Context => Err("不支持 context 数据类型的插件端口".to_string()),
        },
        FlowSignal::Batch(_) => match port.data_type {
            PortDataType::Any | PortDataType::Flow | PortDataType::Batch => Ok(()),
            _ => Err(format!("声明为{label}端口，但收到批值")),
        },
    }
}

fn parse_outputs(
    definition: &WorkflowNodeDefinition,
    result: Value,
    plugin_dir: &Path,
) -> Result<PluginNodeResult, (WorkflowNodeErrorKind, String)> {
    let invalid = |message: String| (WorkflowNodeErrorKind::InvalidOutput, message);
    let object = result.as_object().ok_or_else(|| invalid("result 必须是 JSON 对象".to_string()))?;
    let outputs_value =
        object.get("outputs").ok_or_else(|| invalid("result 缺少 outputs 数组".to_string()))?;
    let items = outputs_value.as_array().ok_or_else(|| invalid("result.outputs 必须是数组".to_string()))?;

    let mut parsed: HashMap<String, FlowSignal> = HashMap::new();
    for (index, item) in items.iter().enumerate() {
        let item_object = item.as_object().ok_or_else(|| invalid(format!("outputs[{index}] 必须是对象")))?;
        let port_name = item_object
            .get("port")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .ok_or_else(|| invalid(format!("outputs[{index}] 缺少非空字符串 port")))?;
        if parsed.contains_key(port_name) {
            return Err(invalid(format!("输出端口 {port_name} 重复出现")));
        }
        let Some(declared) = definition.descriptor.outputs.iter().find(|port| port.name == port_name) else {
            let declared_names = definition
                .descriptor
                .outputs
                .iter()
                .map(|port| port.name.as_str())
                .collect::<Vec<_>>()
                .join("、");
            return Err(invalid(if declared_names.is_empty() {
                format!("返回了未声明的输出端口 {port_name}（该节点没有声明输出端口）")
            } else {
                format!("返回了未声明的输出端口 {port_name}（已声明：{declared_names}）")
            }));
        };
        let signal_value =
            item_object.get("signal").ok_or_else(|| invalid(format!("输出端口 {port_name} 缺少 signal")))?;
        let signal: FlowSignal = serde_json::from_value(signal_value.clone()).map_err(|_| {
            invalid(format!(
                "输出端口 {port_name} 的 signal 格式不符合 FlowSignal（kind 须为 value/batch/skipped/failure 且字段类型正确）"
            ))
        })?;
        validate_output_paths(port_name, &signal, plugin_dir)
            .map_err(|message| (WorkflowNodeErrorKind::PathEscape, message))?;
        validate_signal_for_port(declared, &signal)
            .map_err(|reason| invalid(format!("输出端口 {port_name} {reason}")))?;
        parsed.insert(port_name.to_string(), signal);
    }

    let missing: Vec<&str> = definition
        .descriptor
        .outputs
        .iter()
        .filter(|port| !parsed.contains_key(&port.name))
        .map(|port| port.name.as_str())
        .collect();
    if !missing.is_empty() {
        return Err(invalid(format!("缺少输出端口：{}", missing.join("、"))));
    }

    let outputs = definition
        .descriptor
        .outputs
        .iter()
        .map(|port| {
            let signal = parsed
                .remove(&port.name)
                .expect("missing outputs were checked before constructing the result");
            PluginPortOutput { port: port.name.clone(), signal }
        })
        .collect();
    Ok(PluginNodeResult { outputs })
}

fn validate_output_paths(port_name: &str, signal: &FlowSignal, plugin_dir: &Path) -> Result<(), String> {
    match signal {
        FlowSignal::Value(value) => validate_value_attachments(port_name, value, plugin_dir),
        FlowSignal::Batch(batch) => {
            for entry in &batch.entries {
                validate_value_attachments(port_name, &entry.value, plugin_dir)?;
            }
            Ok(())
        }
        FlowSignal::Skipped | FlowSignal::Failure(_) => Ok(()),
    }
}

fn validate_value_attachments(
    port_name: &str,
    value: &just_flow_core::FlowValue,
    plugin_dir: &Path,
) -> Result<(), String> {
    for attachment in &value.attachments {
        if let Some(path) = &attachment.path {
            validate_attachment_path(plugin_dir, path)
                .map_err(|reason| format!("输出端口 {port_name} 的附件路径 {path} 越界：{reason}"))?;
        }
    }
    Ok(())
}

fn validate_attachment_path(plugin_dir: &Path, path: &str) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("附件路径不能为空".to_string());
    }
    let candidate = Path::new(path);
    for component in candidate.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                return Err("不能使用绝对路径或盘符路径".to_string());
            }
            Component::ParentDir => {
                return Err("不能包含 .. 上级目录组件".to_string());
            }
            Component::CurDir => {}
            Component::Normal(part) => {
                let text = part.to_string_lossy();
                if text.contains(':') {
                    return Err("不能包含冒号（避免 Windows 盘符或备用数据流）".to_string());
                }
                if is_reserved_windows_name(&text) {
                    return Err("不能使用 Windows 保留设备名".to_string());
                }
            }
        }
    }
    if !path_within(plugin_dir, candidate) {
        return Err(format!("路径必须留在插件目录 {} 内", plugin_dir.display()));
    }
    ensure_existing_ancestor_is_within(plugin_dir, candidate)?;
    Ok(())
}

fn ensure_existing_ancestor_is_within(plugin_dir: &Path, candidate: &Path) -> Result<(), String> {
    let canonical_base = std::fs::canonicalize(plugin_dir)
        .map_err(|error| format!("无法解析插件目录 {}：{error}", plugin_dir.display()))?;
    let mut probe = plugin_dir.to_path_buf();
    probe.push(candidate);
    loop {
        if probe.exists() {
            let canonical =
                std::fs::canonicalize(&probe).map_err(|error| format!("无法解析附件路径：{error}"))?;
            if canonical.starts_with(&canonical_base) {
                return Ok(());
            }
            return Err("路径通过符号链接或联接点逃出了插件目录".to_string());
        }
        if !probe.pop() {
            return Err("无法确认附件路径位于插件目录内".to_string());
        }
    }
}

fn is_reserved_windows_name(name: &str) -> bool {
    let trimmed = name.trim_end_matches(['.', ' ']);
    let stem = trimmed.split('.').next().unwrap_or(trimmed);
    let stem = stem.to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let bytes = stem.as_bytes();
    bytes.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && bytes[3].is_ascii_digit()
        && bytes[3] != b'0'
}

fn protocol_errors(subscription: &EventSubscription) -> Vec<String> {
    let mut errors = Vec::new();
    while let Ok(event) = subscription.try_recv() {
        if let HostEvent::ProtocolError { message, .. } = event {
            errors.push(message);
        }
    }
    errors
}

fn protocol_error(host: &PluginHost, plugin_id: &str, type_id: &str, errors: &[String]) -> WorkflowNodeError {
    error_with_stderr(
        host,
        WorkflowNodeErrorKind::Protocol,
        plugin_id,
        type_id,
        format!(
            "插件 {plugin_id} 在调用工作流节点 {type_id} 时向 stdout 输出了非协议内容：{}",
            errors.join("；")
        ),
    )
}

fn stderr_tail(host: &PluginHost, plugin_id: &str) -> Vec<String> {
    let mut lines: Vec<String> = host
        .stderr_lines(plugin_id)
        .into_iter()
        .rev()
        .filter(|line| !line.trim().is_empty())
        .take(STDERR_TAIL_LINES)
        .collect();
    lines.reverse();
    lines
}

fn error_with_stderr(
    host: &PluginHost,
    kind: WorkflowNodeErrorKind,
    plugin_id: &str,
    type_id: &str,
    message: String,
) -> WorkflowNodeError {
    WorkflowNodeError::new(kind, Some(plugin_id), type_id, message).with_stderr(stderr_tail(host, plugin_id))
}

fn host_error(host: &PluginHost, plugin_id: &str, type_id: &str, error: HostError) -> WorkflowNodeError {
    let (kind, message) = match &error {
        HostError::UnknownPlugin { .. } => (
            WorkflowNodeErrorKind::UnknownPlugin,
            format!("插件 {plugin_id} 未加载到当前宿主"),
        ),
        HostError::Timeout { method, timeout_ms, .. } => (
            WorkflowNodeErrorKind::Timeout,
            format!(
                "工作流节点 {type_id} 调用插件 {plugin_id} 超时（{timeout_ms} ms；方法 {method}）；下一次调用会尝试重新启动插件"
            ),
        ),
        HostError::Crashed { code, .. } => (
            WorkflowNodeErrorKind::Crash,
            format!(
                "插件 {plugin_id} 在工作流节点 {type_id} 调用期间崩溃（退出码 {code:?}）；已隔离该插件进程"
            ),
        ),
        HostError::Protocol { message, .. } => (
            WorkflowNodeErrorKind::Protocol,
            format!("插件 {plugin_id} 协议错误：{message}"),
        ),
        HostError::Remote { code, message, .. } => (
            WorkflowNodeErrorKind::PluginError,
            format!("插件 {plugin_id} 返回错误 [{code}]：{message}"),
        ),
        HostError::Stopped { .. } => (
            WorkflowNodeErrorKind::Unavailable,
            format!("插件 {plugin_id} 已停止，请先重新加载插件"),
        ),
        HostError::NoRun { .. } => (
            WorkflowNodeErrorKind::Unavailable,
            format!("插件 {plugin_id} 没有可执行的 run 命令"),
        ),
        HostError::Spawn { message, .. } => (
            WorkflowNodeErrorKind::Unavailable,
            format!("插件 {plugin_id} 启动失败：{message}"),
        ),
        HostError::Unhealthy { reason, .. } => (
            WorkflowNodeErrorKind::Unavailable,
            format!("插件 {plugin_id} 当前不可用：{reason}"),
        ),
        HostError::Io { message, .. } => (
            WorkflowNodeErrorKind::Unavailable,
            format!("宿主与插件 {plugin_id} 通信失败：{message}"),
        ),
        HostError::UnsupportedProtocol { .. }
        | HostError::InvalidManifest { .. }
        | HostError::DuplicatePlugin { .. }
        | HostError::Registry(_) => (
            WorkflowNodeErrorKind::Unavailable,
            format!("宿主错误：{error}"),
        ),
    };
    error_with_stderr(host, kind, plugin_id, type_id, message)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn attachment_paths_are_confined_and_reject_windows_traps() {
        let base = std::env::temp_dir().join(format!("just-plugin-path-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("data")).expect("create test dir");
        fs::write(base.join("report.txt"), "ok").expect("write test file");

        assert!(validate_attachment_path(&base, "report.txt").is_ok());
        assert!(validate_attachment_path(&base, "./data/out.txt").is_ok());
        for bad in [
            "",
            "../outside.txt",
            "data/../../outside.txt",
            "/etc/passwd",
            "C:\\Windows\\win.ini",
            "data\\..\\outside.txt",
            "report.txt:stream",
            "CON",
            "sub/NUL.txt",
            "sub/COM1.log",
        ] {
            assert!(validate_attachment_path(&base, bad).is_err(), "should reject {bad:?}");
        }
        let missing_base = base.join("missing-plugin-dir");
        let error = validate_attachment_path(&missing_base, "report.txt").unwrap_err();
        assert!(error.contains("无法解析插件目录"), "got: {error}");
        let _ = fs::remove_dir_all(&base);
    }
}
