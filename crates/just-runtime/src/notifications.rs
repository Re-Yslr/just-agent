//! /runtime/poll 通知队列（长轮询 ≤25s、stop-aware）。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// 通知类型（扩展按 kind 注入用户可见消息）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuntimeNotification {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
}

impl RuntimeNotification {
    pub fn new(kind: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind: kind.into(),
            text: None,
            event: None,
            run_id: None,
            agent_id: None,
            name: None,
            status: None,
            result_text: None,
            payload: None,
        }
    }

    pub fn hook_context(
        event: impl Into<String>,
        run_id: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            event: Some(event.into()),
            run_id: Some(run_id.into()),
            text: Some(text.into()),
            ..Self::new("hook_context", uuid::Uuid::new_v4().to_string())
        }
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[derive(Default)]
struct QueueState {
    by_conversation: HashMap<String, VecDeque<RuntimeNotification>>,
}

/// 每会话通知队列；poll 可等待至 wait_ms（上限 25s）或被 stop 唤醒。
#[derive(Default)]
pub struct NotificationQueue {
    state: Mutex<QueueState>,
    cv: Condvar,
}

impl NotificationQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, conversation_id: &str, notification: RuntimeNotification) {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.by_conversation.entry(conversation_id.to_owned()).or_default().push_back(notification);
        self.cv.notify_all();
    }

    pub fn push_json(&self, conversation_id: &str, notification: Value) {
        if let Ok(notification) = serde_json::from_value::<RuntimeNotification>(notification) {
            self.push(conversation_id, notification);
        }
    }

    /// 立即取走当前全部通知。
    pub fn take(&self, conversation_id: &str) -> Vec<RuntimeNotification> {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state
            .by_conversation
            .remove(conversation_id)
            .map(|queue| queue.into_iter().collect())
            .unwrap_or_default()
    }

    /// 长轮询：最多等待 `wait_ms`（限制到 25s），每 50ms 检查 stop；stop 时返回当前已有通知（通常为空）。
    pub fn poll(
        &self,
        conversation_id: &str,
        wait_ms: u64,
        stop: &Arc<AtomicBool>,
    ) -> Vec<RuntimeNotification> {
        let capped = wait_ms.min(25_000);
        let deadline = Instant::now() + Duration::from_millis(capped);
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if let Some(queue) = state.by_conversation.get_mut(conversation_id) {
                if !queue.is_empty() {
                    let queue = state.by_conversation.remove(conversation_id).unwrap_or_default();
                    return queue.into_iter().collect();
                }
            }
            if stop.load(Ordering::SeqCst) || Instant::now() >= deadline {
                return Vec::new();
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let wait = remaining.min(Duration::from_millis(50));
            let (next_state, _) =
                self.cv.wait_timeout(state, wait).unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next_state;
        }
    }

    /// 队列总长度（测试/诊断）。
    pub fn len(&self, conversation_id: &str) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .by_conversation
            .get(conversation_id)
            .map(VecDeque::len)
            .unwrap_or(0)
    }

    pub fn is_empty(&self, conversation_id: &str) -> bool {
        self.len(conversation_id) == 0
    }
}

/// 通知负载的宽松读取（测试/适配器使用）。
pub fn notification_fields(notification: &RuntimeNotification) -> Map<String, Value> {
    match serde_json::to_value(notification) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}
