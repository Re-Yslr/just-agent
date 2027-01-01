//! 规范化 SHA-256 身份与稳定 key。

use std::path::Path;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::matcher::Matcher;
use crate::model::{HookEvent, HookHandler};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CanonicalDefinition<'a> {
    event: &'static str,
    matcher: String,
    #[serde(rename = "type")]
    kind: &'static str,
    command: &'a str,
    timeout: u64,
    #[serde(rename = "async")]
    async_: bool,
    status_message: &'a str,
    additional_context_limit: usize,
    on_failure: &'a str,
}

/// 计算规范化定义的 SHA-256（`sha256:` 前缀）。
pub fn hash_handler_definition(event: HookEvent, matcher: &Matcher, handler: &HookHandler) -> String {
    let canonical = CanonicalDefinition {
        event: event.codex_name(),
        matcher: matcher.canonical(),
        kind: "command",
        command: &handler.command,
        timeout: handler.timeout_secs,
        async_: handler.async_,
        status_message: handler.status_message.as_deref().unwrap_or(""),
        additional_context_limit: handler.additional_context_limit,
        on_failure: &handler.on_failure,
    };
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    let mut out = String::with_capacity(7 + digest.len() * 2);
    out.push_str("sha256:");
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// 稳定 key：`file:<绝对路径>:<事件 snake>:<groupIndex>:<handlerIndex>`。
pub fn handler_key(path: &Path, event: HookEvent, group_index: usize, handler_index: usize) -> String {
    format!(
        "file:{}:{}:{group_index}:{handler_index}",
        normalize_absolute_path(path).display(),
        event.snake_name()
    )
}

/// 规范化绝对路径（尽量消解相对段；不要求文件存在）。
pub fn normalize_absolute_path(path: &Path) -> std::path::PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|cwd| cwd.join(path)).unwrap_or_else(|_| path.to_path_buf())
    }
}
