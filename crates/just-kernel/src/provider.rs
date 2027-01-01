//! Provider 适配器：把统一的 ChatRequest 映射为 OpenAI Chat Completions、
//! OpenAI Responses 或 Anthropic Messages 的流式请求，并把 SSE 增量归一为 ProviderDelta。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::error::KernelError;

/// 上游 API 形态（与 just-contracts 的 ProviderApi 一一对应，由会话层转换）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKind {
    /// OpenAI Chat Completions（`/chat/completions`）。
    OpenAiChat,
    /// OpenAI Responses（`/responses`）。
    OpenAiResponses,
    /// Anthropic Messages（`/v1/messages`）。
    AnthropicMessages,
}

/// 一次模型调用的配置。
#[derive(Debug, Clone)]
pub struct ProviderConfig {
    pub api: ApiKind,
    pub base_url: String,
    pub api_key: String,
    pub model_id: String,
    pub context_window: u32,
    pub max_output_tokens: u32,
    pub thinking_level: Option<String>,
}

/// 用户消息内容块。
#[derive(Debug, Clone)]
pub enum UserPart {
    Text(String),
    Image { media_type: String, data_base64: String },
}

/// 助手消息内容块。
#[derive(Debug, Clone)]
pub enum AssistantPart {
    Text(String),
    Thinking(String),
    ToolUse(ToolUse),
}

/// 一次工具调用。
#[derive(Debug, Clone, PartialEq)]
pub struct ToolUse {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// 归一后的对话消息。
#[derive(Debug, Clone)]
pub enum ChatMessage {
    User { parts: Vec<UserPart> },
    Assistant { parts: Vec<AssistantPart> },
    Tool { tool_use_id: String, content: String, is_error: bool },
}

/// 暴露给模型的工具定义（name/description/parameters 均来自同一份 ToolSpec）。
#[derive(Debug, Clone)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// 流式增量。
#[derive(Debug, Clone)]
pub enum ProviderDelta {
    Text(String),
    Thinking(String),
    ToolUseStart { index: usize, id: String, name: String },
    ToolUseArgs { index: usize, delta: String },
}

/// 用量统计。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

/// 一次完整模型回合的结果。
#[derive(Debug, Clone)]
pub struct AssistantTurn {
    pub parts: Vec<AssistantPart>,
    pub usage: Usage,
    pub stop_reason: Option<String>,
}

/// 发起一次流式模型调用；自动重试最多 3 次（网络错误 / 429 / 5xx）。
pub fn stream_chat(
    config: &ProviderConfig,
    system: &str,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    cancel: &AtomicBool,
    mut on_delta: impl FnMut(ProviderDelta),
) -> Result<AssistantTurn, KernelError> {
    let mut last_error: Option<KernelError> = None;
    for attempt in 0..3u32 {
        if cancel.load(Ordering::SeqCst) {
            return Err(KernelError::Cancelled);
        }
        match stream_once(config, system, messages, tools, cancel, &mut on_delta) {
            Ok(turn) => return Ok(turn),
            Err(error) if error.is_retryable() && attempt < 2 => {
                let delay_ms = 400u64 * (1u64 << attempt);
                if !sleep_cancellable(delay_ms, cancel) {
                    return Err(KernelError::Cancelled);
                }
                last_error = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(last_error.unwrap_or_else(|| KernelError::Provider("模型调用失败".to_owned())))
}

fn sleep_cancellable(ms: u64, cancel: &AtomicBool) -> bool {
    let mut remaining = ms;
    while remaining > 0 {
        if cancel.load(Ordering::SeqCst) {
            return false;
        }
        let step = remaining.min(50);
        thread::sleep(Duration::from_millis(step));
        remaining -= step;
    }
    !cancel.load(Ordering::SeqCst)
}

fn stream_once(
    config: &ProviderConfig,
    system: &str,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
    cancel: &AtomicBool,
    on_delta: &mut impl FnMut(ProviderDelta),
) -> Result<AssistantTurn, KernelError> {
    let base = config.base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(KernelError::Config("提供商未配置 API 地址".to_owned()));
    }
    let mut headers: Vec<(String, String)> = vec![("User-Agent".to_owned(), "JustAgent/1.0".to_owned())];
    let (url, body) = match config.api {
        ApiKind::OpenAiChat => {
            if !config.api_key.is_empty() {
                headers.push(("Authorization".to_owned(), format!("Bearer {}", config.api_key)));
            }
            (join_url(base, "/chat/completions"), build_openai_chat(config, system, messages, tools))
        }
        ApiKind::OpenAiResponses => {
            if !config.api_key.is_empty() {
                headers.push(("Authorization".to_owned(), format!("Bearer {}", config.api_key)));
            }
            (join_url(base, "/responses"), build_openai_responses(config, system, messages, tools))
        }
        ApiKind::AnthropicMessages => {
            if !config.api_key.is_empty() {
                headers.push(("x-api-key".to_owned(), config.api_key.clone()));
            }
            headers.push(("anthropic-version".to_owned(), "2023-06-01".to_owned()));
            (anthropic_url(base), build_anthropic(config, system, messages, tools))
        }
    };
    let payload = serde_json::to_string(&body)
        .map_err(|err| KernelError::Provider(format!("请求序列化失败：{err}")))?;
    let mut decoder = SseDecoder::default();
    let mut state = StreamState::default();
    let response = just_platform_win::post_stream(&url, &headers, &payload, 600_000, cancel, |chunk| {
        for frame in decoder.push(chunk) {
            if state.is_done() {
                continue;
            }
            state.handle_frame(config.api, &frame, on_delta)?;
        }
        Ok(())
    });
    let response = match response {
        Ok(response) => response,
        Err(message) => {
            if message == "已取消" || cancel.load(Ordering::SeqCst) {
                return Err(KernelError::Cancelled);
            }
            return Err(KernelError::Transport(message));
        }
    };
    if !(200..300).contains(&response.status) {
        let message = extract_error_message(&response.body);
        return Err(if response.status == 429 {
            KernelError::Retryable(format!("模型服务限流（HTTP 429）：{message}"))
        } else if response.status >= 500 {
            KernelError::Retryable(format!("模型服务错误（HTTP {}）：{message}", response.status))
        } else {
            KernelError::Http { status: response.status, message }
        });
    }
    // 处理末尾没有空行终止的最后一个事件。
    for frame in decoder.finish() {
        state.handle_frame(config.api, &frame, on_delta).map_err(KernelError::Provider)?;
    }
    state.finish_check()?;
    Ok(state.finish(on_delta))
}

fn join_url(base: &str, suffix: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    if trimmed.ends_with(suffix) { trimmed.to_owned() } else { format!("{trimmed}{suffix}") }
}

fn anthropic_url(base: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    if trimmed.ends_with("/v1/messages") {
        trimmed.to_owned()
    } else if trimmed.ends_with("/v1") {
        format!("{trimmed}/messages")
    } else {
        format!("{trimmed}/v1/messages")
    }
}

fn extract_error_message(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        if let Some(message) = value.pointer("/error/message").and_then(Value::as_str) {
            return message.to_owned();
        }
        if let Some(message) = value.get("message").and_then(Value::as_str) {
            return message.to_owned();
        }
        if let Some(message) = value.pointer("/error").and_then(Value::as_str) {
            return message.to_owned();
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() { "（无错误详情）".to_owned() } else { trimmed.chars().take(500).collect() }
}

fn reasoning_effort(level: Option<&str>) -> Option<&'static str> {
    let raw = level?.trim().to_ascii_lowercase();
    match raw.as_str() {
        "minimal" => Some("minimal"),
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" | "xhigh" | "max" => Some("high"),
        _ => None,
    }
}

fn anthropic_thinking_budget(level: Option<&str>) -> Option<u64> {
    let raw = level?.trim().to_ascii_lowercase();
    match raw.as_str() {
        "minimal" | "low" => Some(1024),
        "medium" => Some(4096),
        "high" => Some(8192),
        "xhigh" | "max" => Some(16000),
        _ => None,
    }
}

fn build_openai_chat(
    config: &ProviderConfig,
    system: &str,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Value {
    let mut out_messages: Vec<Value> = Vec::new();
    if !system.trim().is_empty() {
        out_messages.push(json!({"role": "system", "content": system}));
    }
    for message in messages {
        match message {
            ChatMessage::User { parts } => {
                let has_image = parts.iter().any(|part| matches!(part, UserPart::Image { .. }));
                if has_image {
                    let mut content = Vec::new();
                    for part in parts {
                        match part {
                            UserPart::Text(text) => content.push(json!({"type": "text", "text": text})),
                            UserPart::Image { media_type, data_base64 } => content.push(json!({
                                "type": "image_url",
                                "image_url": {"url": format!("data:{media_type};base64,{data_base64}")}
                            })),
                        }
                    }
                    out_messages.push(json!({"role": "user", "content": content}));
                } else {
                    let text = parts
                        .iter()
                        .filter_map(|part| match part {
                            UserPart::Text(text) => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    out_messages.push(json!({"role": "user", "content": text}));
                }
            }
            ChatMessage::Assistant { parts } => {
                let text = parts
                    .iter()
                    .filter_map(|part| match part {
                        AssistantPart::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("");
                let calls: Vec<Value> = parts
                    .iter()
                    .filter_map(|part| match part {
                        AssistantPart::ToolUse(call) => Some(json!({
                            "id": call.id,
                            "type": "function",
                            "function": {"name": call.name, "arguments": call.input.to_string()}
                        })),
                        _ => None,
                    })
                    .collect();
                if calls.is_empty() {
                    out_messages.push(json!({"role": "assistant", "content": text}));
                } else {
                    out_messages.push(json!({"role": "assistant", "content": if text.is_empty() { Value::Null } else { json!(text) }, "tool_calls": calls}));
                }
            }
            ChatMessage::Tool { tool_use_id, content, .. } => {
                out_messages.push(json!({"role": "tool", "tool_call_id": tool_use_id, "content": content}));
            }
        }
    }
    let mut body = json!({
        "model": config.model_id,
        "messages": out_messages,
        "stream": true,
    });
    if config.max_output_tokens > 0 {
        body["max_tokens"] = json!(config.max_output_tokens);
    }
    if let Some(effort) = reasoning_effort(config.thinking_level.as_deref()) {
        body["reasoning_effort"] = json!(effort);
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(
            tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.parameters
                        }
                    })
                })
                .collect(),
        );
    }
    body
}

fn build_openai_responses(
    config: &ProviderConfig,
    system: &str,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Value {
    let mut input: Vec<Value> = Vec::new();
    for message in messages {
        match message {
            ChatMessage::User { parts } => {
                let content: Vec<Value> = parts
                    .iter()
                    .map(|part| match part {
                        UserPart::Text(text) => json!({"type": "input_text", "text": text}),
                        UserPart::Image { media_type, data_base64 } => json!({
                            "type": "input_image",
                            "image_url": format!("data:{media_type};base64,{data_base64}")
                        }),
                    })
                    .collect();
                input.push(json!({"role": "user", "content": content}));
            }
            ChatMessage::Assistant { parts } => {
                for part in parts {
                    match part {
                        AssistantPart::Text(text) => {
                            if !text.is_empty() {
                                input.push(json!({"role": "assistant", "content": [{"type": "output_text", "text": text}]}));
                            }
                        }
                        AssistantPart::ToolUse(call) => {
                            input.push(json!({
                                "type": "function_call",
                                "call_id": call.id,
                                "name": call.name,
                                "arguments": call.input.to_string()
                            }));
                        }
                        AssistantPart::Thinking(_) => {}
                    }
                }
            }
            ChatMessage::Tool { tool_use_id, content, .. } => {
                input
                    .push(json!({"type": "function_call_output", "call_id": tool_use_id, "output": content}));
            }
        }
    }
    let mut body = json!({
        "model": config.model_id,
        "instructions": system,
        "input": input,
        "stream": true,
        "store": false,
    });
    if config.max_output_tokens > 0 {
        body["max_output_tokens"] = json!(config.max_output_tokens);
    }
    if let Some(effort) = reasoning_effort(config.thinking_level.as_deref()) {
        body["reasoning"] = json!({"effort": effort, "summary": "auto"});
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(
            tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters
                    })
                })
                .collect(),
        );
    }
    body
}

fn build_anthropic(
    config: &ProviderConfig,
    system: &str,
    messages: &[ChatMessage],
    tools: &[ToolSchema],
) -> Value {
    let mut out_messages: Vec<Value> = Vec::new();
    for message in messages {
        match message {
            ChatMessage::User { parts } => {
                let content: Vec<Value> = parts
                    .iter()
                    .map(|part| match part {
                        UserPart::Text(text) => json!({"type": "text", "text": text}),
                        UserPart::Image { media_type, data_base64 } => json!({
                            "type": "image",
                            "source": {"type": "base64", "media_type": media_type, "data": data_base64}
                        }),
                    })
                    .collect();
                out_messages.push(json!({"role": "user", "content": content}));
            }
            ChatMessage::Assistant { parts } => {
                let content: Vec<Value> = parts
                    .iter()
                    .filter_map(|part| match part {
                        AssistantPart::Text(text) if !text.is_empty() => {
                            Some(json!({"type": "text", "text": text}))
                        }
                        AssistantPart::Thinking(text) if !text.is_empty() => {
                            Some(json!({"type": "thinking", "thinking": text}))
                        }
                        AssistantPart::ToolUse(call) => Some(json!({
                            "type": "tool_use", "id": call.id, "name": call.name, "input": call.input
                        })),
                        _ => None,
                    })
                    .collect();
                if !content.is_empty() {
                    out_messages.push(json!({"role": "assistant", "content": content}));
                }
            }
            ChatMessage::Tool { tool_use_id, content, is_error } => {
                out_messages.push(json!({
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": tool_use_id,
                        "content": content,
                        "is_error": is_error
                    }]
                }));
            }
        }
    }
    let mut max_tokens = config.max_output_tokens.max(1024);
    let budget = anthropic_thinking_budget(config.thinking_level.as_deref());
    if let Some(budget) = budget {
        max_tokens = max_tokens.max((budget + 1024).min(u32::MAX as u64) as u32);
    }
    let mut body = json!({
        "model": config.model_id,
        "max_tokens": max_tokens,
        "messages": out_messages,
        "stream": true,
    });
    if !system.trim().is_empty() {
        body["system"] = json!(system);
    }
    if let Some(budget) = budget {
        body["thinking"] = json!({"type": "enabled", "budget_tokens": budget});
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(
            tools
                .iter()
                .map(|tool| json!({"name": tool.name, "description": tool.description, "input_schema": tool.parameters}))
                .collect(),
        );
    }
    body
}

/// 一个 SSE 帧（event 名可选，data 为多行 data: 拼接）。
#[derive(Debug, Clone)]
struct SseFrame {
    #[allow(dead_code)]
    event: Option<String>,
    data: String,
}

#[derive(Default)]
struct SseDecoder {
    buffer: Vec<u8>,
    event: Option<String>,
    data_lines: Vec<String>,
}

impl SseDecoder {
    fn push(&mut self, chunk: &[u8]) -> Vec<SseFrame> {
        self.buffer.extend_from_slice(chunk);
        let mut frames = Vec::new();
        while let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let mut line_bytes: Vec<u8> = self.buffer.drain(..=position).collect();
            line_bytes.pop();
            if line_bytes.last() == Some(&b'\r') {
                line_bytes.pop();
            }
            let line = String::from_utf8_lossy(&line_bytes).into_owned();
            self.handle_line(&line, &mut frames);
        }
        frames
    }

    fn finish(&mut self) -> Vec<SseFrame> {
        let mut frames = Vec::new();
        if !self.buffer.is_empty() {
            let line = String::from_utf8_lossy(&self.buffer).into_owned();
            self.buffer.clear();
            self.handle_line(&line, &mut frames);
        }
        self.flush(&mut frames);
        frames
    }

    fn handle_line(&mut self, line: &str, frames: &mut Vec<SseFrame>) {
        if line.is_empty() {
            self.flush(frames);
            return;
        }
        if line.starts_with(':') {
            return;
        }
        if let Some(rest) = line.strip_prefix("event:") {
            self.event = Some(rest.trim().to_owned());
        } else if let Some(rest) = line.strip_prefix("data:") {
            self.data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
        }
    }

    fn flush(&mut self, frames: &mut Vec<SseFrame>) {
        if self.data_lines.is_empty() {
            self.event = None;
            return;
        }
        let data = self.data_lines.join("\n");
        let event = self.event.take();
        self.data_lines.clear();
        frames.push(SseFrame { event, data });
    }
}

#[derive(Default)]
struct PendingToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct StreamState {
    text: String,
    thinking: String,
    tool_calls: BTreeMap<usize, PendingToolCall>,
    tool_index_by_item: BTreeMap<String, usize>,
    usage: Usage,
    stop_reason: Option<String>,
    error: Option<KernelError>,
    done: bool,
}

impl StreamState {
    fn is_done(&self) -> bool {
        self.done || self.error.is_some()
    }

    fn finish_check(&self) -> Result<(), KernelError> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        Ok(())
    }

    fn handle_frame(
        &mut self,
        api: ApiKind,
        frame: &SseFrame,
        on_delta: &mut impl FnMut(ProviderDelta),
    ) -> Result<(), String> {
        let data = frame.data.trim();
        if data.is_empty() || self.is_done() {
            return Ok(());
        }
        if data == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        let value: Value = match serde_json::from_str(data) {
            Ok(value) => value,
            Err(_) => return Ok(()),
        };
        match api {
            ApiKind::OpenAiChat => self.handle_openai_chat(&value, on_delta),
            ApiKind::OpenAiResponses => self.handle_openai_responses(&value, on_delta),
            ApiKind::AnthropicMessages => self.handle_anthropic(&value, on_delta),
        }
    }

    fn handle_openai_chat(
        &mut self,
        value: &Value,
        on_delta: &mut impl FnMut(ProviderDelta),
    ) -> Result<(), String> {
        if let Some(error) = value.get("error") {
            let message =
                error.get("message").and_then(Value::as_str).unwrap_or("模型服务返回错误").to_owned();
            self.error = Some(KernelError::Retryable(message));
            return Ok(());
        }
        if let Some(usage) = value.get("usage") {
            self.read_openai_usage(usage);
        }
        let Some(choice) = value.get("choices").and_then(Value::as_array).and_then(|choices| choices.first())
        else {
            return Ok(());
        };
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.stop_reason = Some(reason.to_owned());
        }
        let Some(delta) = choice.get("delta") else { return Ok(()) };
        if let Some(reasoning) = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            self.thinking.push_str(reasoning);
            on_delta(ProviderDelta::Thinking(reasoning.to_owned()));
        }
        if let Some(content) = delta.get("content").and_then(Value::as_str).filter(|text| !text.is_empty()) {
            self.text.push_str(content);
            on_delta(ProviderDelta::Text(content.to_owned()));
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let index = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let pending = self.tool_calls.entry(index).or_default();
                if let Some(id) = call.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                    pending.id = id.to_owned();
                }
                if let Some(name) =
                    call.pointer("/function/name").and_then(Value::as_str).filter(|name| !name.is_empty())
                {
                    pending.name = name.to_owned();
                    on_delta(ProviderDelta::ToolUseStart {
                        index,
                        id: pending.id.clone(),
                        name: pending.name.clone(),
                    });
                }
                if let Some(arguments) = call.pointer("/function/arguments").and_then(Value::as_str) {
                    pending.arguments.push_str(arguments);
                    on_delta(ProviderDelta::ToolUseArgs { index, delta: arguments.to_owned() });
                }
            }
        }
        Ok(())
    }

    fn read_openai_usage(&mut self, usage: &Value) {
        self.usage.input_tokens =
            usage.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(self.usage.input_tokens);
        self.usage.output_tokens =
            usage.get("completion_tokens").and_then(Value::as_u64).unwrap_or(self.usage.output_tokens);
        if let Some(details) = usage.get("prompt_tokens_details") {
            self.usage.cache_read_tokens =
                details.get("cached_tokens").and_then(Value::as_u64).unwrap_or(self.usage.cache_read_tokens);
        }
    }

    fn handle_openai_responses(
        &mut self,
        value: &Value,
        on_delta: &mut impl FnMut(ProviderDelta),
    ) -> Result<(), String> {
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "response.output_text.delta" => {
                if let Some(delta) =
                    value.get("delta").and_then(Value::as_str).filter(|text| !text.is_empty())
                {
                    self.text.push_str(delta);
                    on_delta(ProviderDelta::Text(delta.to_owned()));
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                if let Some(delta) =
                    value.get("delta").and_then(Value::as_str).filter(|text| !text.is_empty())
                {
                    self.thinking.push_str(delta);
                    on_delta(ProviderDelta::Thinking(delta.to_owned()));
                }
            }
            "response.output_item.added" => {
                let item = value.get("item").cloned().unwrap_or(Value::Null);
                if item.get("type").and_then(Value::as_str) == Some("function_call") {
                    let index = value
                        .get("output_index")
                        .and_then(Value::as_u64)
                        .map(|index| index as usize)
                        .or_else(|| {
                            self.tool_index_by_item
                                .get(item.get("id").and_then(Value::as_str).unwrap_or(""))
                                .copied()
                        })
                        .unwrap_or(self.tool_calls.len());
                    let pending = self.tool_calls.entry(index).or_default();
                    if let Some(call_id) = item.get("call_id").and_then(Value::as_str) {
                        pending.id = call_id.to_owned();
                    }
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        pending.name = name.to_owned();
                    }
                    if let Some(item_id) = item.get("id").and_then(Value::as_str) {
                        self.tool_index_by_item.insert(item_id.to_owned(), index);
                    }
                    if !pending.name.is_empty() {
                        on_delta(ProviderDelta::ToolUseStart {
                            index,
                            id: pending.id.clone(),
                            name: pending.name.clone(),
                        });
                    }
                }
            }
            "response.function_call_arguments.delta" => {
                let index = value
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .map(|index| index as usize)
                    .or_else(|| {
                        self.tool_index_by_item
                            .get(value.get("item_id").and_then(Value::as_str).unwrap_or(""))
                            .copied()
                    })
                    .unwrap_or(0);
                if let Some(delta) = value.get("delta").and_then(Value::as_str) {
                    let pending = self.tool_calls.entry(index).or_default();
                    pending.arguments.push_str(delta);
                    on_delta(ProviderDelta::ToolUseArgs { index, delta: delta.to_owned() });
                }
            }
            "response.output_item.done" => {
                let item = value.get("item").cloned().unwrap_or(Value::Null);
                if item.get("type").and_then(Value::as_str) == Some("function_call") {
                    let index = value
                        .get("output_index")
                        .and_then(Value::as_u64)
                        .map(|index| index as usize)
                        .or_else(|| {
                            self.tool_index_by_item
                                .get(item.get("id").and_then(Value::as_str).unwrap_or(""))
                                .copied()
                        })
                        .unwrap_or(self.tool_calls.len());
                    let pending = self.tool_calls.entry(index).or_default();
                    if let Some(call_id) = item.get("call_id").and_then(Value::as_str) {
                        pending.id = call_id.to_owned();
                    }
                    if pending.name.is_empty() {
                        if let Some(name) = item.get("name").and_then(Value::as_str) {
                            pending.name = name.to_owned();
                            on_delta(ProviderDelta::ToolUseStart {
                                index,
                                id: pending.id.clone(),
                                name: pending.name.clone(),
                            });
                        }
                    }
                    if let Some(arguments) = item.get("arguments").and_then(Value::as_str) {
                        if pending.arguments.is_empty() || !pending.arguments.ends_with(arguments) {
                            pending.arguments = arguments.to_owned();
                        }
                    }
                }
            }
            "response.completed" => {
                if let Some(response) = value.get("response") {
                    if let Some(usage) = response.get("usage") {
                        self.usage.input_tokens = usage
                            .get("input_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(self.usage.input_tokens);
                        self.usage.output_tokens = usage
                            .get("output_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(self.usage.output_tokens);
                        if let Some(details) = usage.get("input_tokens_details") {
                            self.usage.cache_read_tokens = details
                                .get("cached_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(self.usage.cache_read_tokens);
                        }
                    }
                    if let Some(status) = response.get("status").and_then(Value::as_str) {
                        self.stop_reason = Some(status.to_owned());
                    }
                }
                self.done = true;
            }
            "response.failed" | "error" => {
                let message = value
                    .pointer("/response/error/message")
                    .or_else(|| value.pointer("/error/message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Responses 流返回错误")
                    .to_owned();
                self.error = Some(KernelError::Retryable(message));
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_anthropic(
        &mut self,
        value: &Value,
        on_delta: &mut impl FnMut(ProviderDelta),
    ) -> Result<(), String> {
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "message_start" => {
                if let Some(usage) = value.pointer("/message/usage") {
                    self.usage.input_tokens = usage.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    self.usage.cache_read_tokens =
                        usage.get("cache_read_input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    self.usage.cache_write_tokens =
                        usage.get("cache_creation_input_tokens").and_then(Value::as_u64).unwrap_or(0);
                }
            }
            "content_block_start" => {
                let index = value.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(block) = value.get("content_block") {
                    if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                        let pending = self.tool_calls.entry(index).or_default();
                        pending.id = block.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                        pending.name = block.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                        on_delta(ProviderDelta::ToolUseStart {
                            index,
                            id: pending.id.clone(),
                            name: pending.name.clone(),
                        });
                    }
                }
            }
            "content_block_delta" => {
                let index = value.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let delta = value.get("delta").cloned().unwrap_or(Value::Null);
                match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text_delta" => {
                        if let Some(text) =
                            delta.get("text").and_then(Value::as_str).filter(|text| !text.is_empty())
                        {
                            self.text.push_str(text);
                            on_delta(ProviderDelta::Text(text.to_owned()));
                        }
                    }
                    "thinking_delta" => {
                        if let Some(text) =
                            delta.get("thinking").and_then(Value::as_str).filter(|text| !text.is_empty())
                        {
                            self.thinking.push_str(text);
                            on_delta(ProviderDelta::Thinking(text.to_owned()));
                        }
                    }
                    "input_json_delta" => {
                        if let Some(text) = delta.get("partial_json").and_then(Value::as_str) {
                            let pending = self.tool_calls.entry(index).or_default();
                            pending.arguments.push_str(text);
                            on_delta(ProviderDelta::ToolUseArgs { index, delta: text.to_owned() });
                        }
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(usage) = value.get("usage") {
                    self.usage.output_tokens = usage
                        .get("output_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(self.usage.output_tokens);
                }
                if let Some(reason) = value.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.stop_reason = Some(reason.to_owned());
                }
            }
            "message_stop" => self.done = true,
            "error" => {
                let message = value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("Anthropic 流返回错误")
                    .to_owned();
                let overloaded = value
                    .pointer("/error/type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| kind == "overloaded_error");
                self.error = Some(if overloaded {
                    KernelError::Retryable(message)
                } else {
                    KernelError::Provider(message)
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn finish(&mut self, on_delta: &mut impl FnMut(ProviderDelta)) -> AssistantTurn {
        let mut parts = Vec::new();
        if !self.thinking.trim().is_empty() {
            parts.push(AssistantPart::Thinking(std::mem::take(&mut self.thinking)));
        }
        if !self.text.is_empty() {
            parts.push(AssistantPart::Text(std::mem::take(&mut self.text)));
        }
        for (_index, call) in std::mem::take(&mut self.tool_calls) {
            if call.name.is_empty() {
                continue;
            }
            let input = if call.arguments.trim().is_empty() {
                json!({})
            } else {
                match serde_json::from_str::<Value>(&call.arguments) {
                    Ok(value) => value,
                    Err(_) => {
                        let message = format!("工具 {} 的参数不是有效 JSON", call.name);
                        self.error.get_or_insert(KernelError::Provider(message.clone()));
                        on_delta(ProviderDelta::Text(String::new()));
                        continue;
                    }
                }
            };
            parts.push(AssistantPart::ToolUse(ToolUse { id: call.id, name: call.name, input }));
        }
        AssistantTurn { parts, usage: self.usage.clone(), stop_reason: self.stop_reason.clone() }
    }
}
