//! 模型可见输出阈值与落盘预览。

use std::fs;
use std::path::{Path, PathBuf};

/// 默认 additionalContext 阈值（约 2500 tokens）。
pub const DEFAULT_ADDITIONAL_CONTEXT_TOKENS: usize = 2500;
/// `%TEMP%` 下的输出目录名。
pub const HOOK_OUTPUT_DIR_NAME: &str = "just-hook-outputs";

/// 截断后的模型可见文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitedText {
    pub text: String,
    pub spill_path: Option<PathBuf>,
    pub original_chars: usize,
    pub original_tokens: usize,
    pub truncated: bool,
}

/// 粗略 token 估算：ASCII 约 4 字符/token，非 ASCII 约 1 字符/token。
pub fn estimate_tokens(text: &str) -> usize {
    let mut ascii = 0usize;
    let mut other = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            other += 1;
        }
    }
    ascii.div_ceil(4) + other
}

fn take_prefix_units(text: &str, budget_units: usize) -> &str {
    let mut used = 0usize;
    let mut end = 0usize;
    for (index, ch) in text.char_indices() {
        let cost = if ch.is_ascii() { 1 } else { 4 };
        if used + cost > budget_units {
            break;
        }
        used += cost;
        end = index + ch.len_utf8();
    }
    &text[..end]
}

fn take_suffix_units(text: &str, budget_units: usize) -> &str {
    let mut used = 0usize;
    let mut start = text.len();
    for (index, ch) in text.char_indices().rev() {
        let cost = if ch.is_ascii() { 1 } else { 4 };
        if used + cost > budget_units {
            break;
        }
        used += cost;
        start = index;
    }
    &text[start..]
}

/// 若超过阈值，完整写入 `%TEMP%/just-hook-outputs/<session>/<uuid>.txt` 并返回头尾预览。
///
/// `limit_tokens == 0` 表示不限。
pub fn apply_output_limit(text: &str, limit_tokens: usize, session_id: &str) -> LimitedText {
    let original_chars = text.chars().count();
    let original_tokens = estimate_tokens(text);
    if limit_tokens == 0 || original_tokens <= limit_tokens {
        return LimitedText {
            text: text.to_owned(),
            spill_path: None,
            original_chars,
            original_tokens,
            truncated: false,
        };
    }
    let spill_path = write_spill(session_id, text).ok();
    let notice = match &spill_path {
        Some(path) => format!(
            "[输出超过 {limit_tokens} tokens，已保存完整内容：{}]
",
            path.display()
        ),
        None => format!(
            "[输出超过 {limit_tokens} tokens，完整内容落盘失败]
"
        ),
    };
    // 通知与路径是定位信息，不挤占头尾预览预算（阈值按“约”计）。
    let budget_units = limit_tokens.saturating_mul(4);
    let head_budget = budget_units.saturating_mul(3) / 5;
    let tail_budget = budget_units.saturating_sub(head_budget);
    let head = take_prefix_units(text, head_budget);
    let tail = take_suffix_units(text, tail_budget);
    let preview = format!(
        "{notice}--- 开头 ---
{head}
--- 结尾 ---
{tail}"
    );
    LimitedText { text: preview, spill_path, original_chars, original_tokens, truncated: true }
}

fn write_spill(session_id: &str, text: &str) -> std::io::Result<PathBuf> {
    let safe_session: String = session_id
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' { ch } else { '_' })
        .collect();
    let safe_session = if safe_session.is_empty() { "session".to_owned() } else { safe_session };
    let dir = std::env::temp_dir().join(HOOK_OUTPUT_DIR_NAME).join(safe_session);
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.txt", uuid::Uuid::new_v4()));
    fs::write(&path, text)?;
    Ok(path)
}

/// 把文本按阈值处理；若发生截断则返回预览与落盘路径。
pub fn limit_model_text(text: &str, limit_tokens: usize, session_id: &str) -> LimitedText {
    apply_output_limit(text, limit_tokens, session_id)
}

/// 当前临时输出根目录（测试/诊断用）。
pub fn output_root() -> PathBuf {
    std::env::temp_dir().join(HOOK_OUTPUT_DIR_NAME)
}

/// 读取已落盘输出（诊断用）。
pub fn read_spill(path: &Path) -> std::io::Result<String> {
    fs::read_to_string(path)
}
