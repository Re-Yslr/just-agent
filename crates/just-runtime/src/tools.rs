//! 工具路由注册表（03/04 业务处理器合并时注册；01 用测试桩验证）。

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde_json::Value;

/// 工具处理器错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeToolError {
    pub code: String,
    pub message: String,
}

impl RuntimeToolError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into() }
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new("invalid_input", message)
    }

    pub fn not_allowed(message: impl Into<String>) -> Self {
        Self::new("not_allowed", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message)
    }
}

/// 一次工具调用的宿主上下文。
#[derive(Clone)]
pub struct RuntimeToolContext {
    pub conversation_id: String,
    pub tool_call_id: String,
    /// 服务器停止标志（wait_agent 等长阻塞处理器应每 50ms 检查）。
    pub stop: Arc<AtomicBool>,
}

/// 工具处理器接口（返回 JSON 数据）。
pub trait RuntimeToolHandler: Send + Sync {
    fn handle(&self, context: &RuntimeToolContext, params: &Value) -> Result<Value, RuntimeToolError>;
}

/// 工具名 → 处理器。
#[derive(Default)]
pub struct ToolRegistry {
    handlers: BTreeMap<String, Arc<dyn RuntimeToolHandler>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, name: impl Into<String>, handler: Arc<dyn RuntimeToolHandler>) {
        self.handlers.insert(name.into(), handler);
    }

    pub fn remove(&mut self, name: &str) -> Option<Arc<dyn RuntimeToolHandler>> {
        self.handlers.remove(name)
    }

    pub fn get(&self, name: &str) -> Option<&Arc<dyn RuntimeToolHandler>> {
        self.handlers.get(name)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.handlers.contains_key(name)
    }

    pub fn names(&self) -> Vec<String> {
        self.handlers.keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.handlers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.handlers.is_empty()
    }
}
