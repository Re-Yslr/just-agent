//! 上下文/用量快照构建：优先 pi `get_session_stats` 真实字段；分类占用按当前活动分支真实原文估算并明确标注。
//!
//! 口径（与 pi 1.12.0 对齐）：
//! - 上下文已用 `contextUsage.tokens` 是 pi 的估算值（最近一次真实 usage + 尾部 chars/4 估算）→ `Estimated`；
//! - 累计 tokens（input/output/cacheRead/cacheWrite/total）是 pi 对 session 真实 usage 的求和 → `Exact`；
//! - 分类占用：从 `get_entries` 的当前活动分支提取原文，按 pi 的 `estimateTokens` 启发式（UTF-16 字符数 / 4，图片 4800 字符）估算 → `Estimated`；
//! - 系统提示词与工具定义 token 未由 pi RPC 暴露 → `Unavailable`（不伪造数字）。

use std::collections::HashMap;

use just_contracts::{
    ContextCategory, ContextCategoryUsage, ContextUsage, ConversationMeta, ModelSpec, Timestamp, TokenTotals,
    UsagePrecision,
};
use serde_json::Value;

const ESTIMATED_IMAGE_CHARS: usize = 4800;
const CATEGORY_COUNT: usize = 10;

const ORDER: [ContextCategory; CATEGORY_COUNT] = [
    ContextCategory::SystemPrompt,
    ContextCategory::ToolDefinitions,
    ContextCategory::UserMessages,
    ContextCategory::InjectedContext,
    ContextCategory::SkillInjection,
    ContextCategory::ToolCalls,
    ContextCategory::ToolResults,
    ContextCategory::Reasoning,
    ContextCategory::AssistantOutput,
    ContextCategory::Other,
];

fn category_index(category: ContextCategory) -> usize {
    match category {
        ContextCategory::SystemPrompt => 0,
        ContextCategory::ToolDefinitions => 1,
        ContextCategory::UserMessages => 2,
        ContextCategory::InjectedContext => 3,
        ContextCategory::SkillInjection => 4,
        ContextCategory::ToolCalls => 5,
        ContextCategory::ToolResults => 6,
        ContextCategory::Reasoning => 7,
        ContextCategory::AssistantOutput => 8,
        ContextCategory::Other => 9,
    }
}

fn estimated_tokens(chars: usize) -> u64 {
    (chars as u64).div_ceil(4)
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

fn content_chars(content: Option<&Value>) -> usize {
    match content {
        Some(Value::String(text)) => utf16_len(text),
        Some(Value::Array(items)) => items.iter().map(block_chars).sum(),
        Some(Value::Object(_)) => block_chars(content.expect("object")),
        _ => 0,
    }
}

fn block_chars(block: &Value) -> usize {
    match block {
        Value::String(text) => utf16_len(text),
        _ => {
            let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
            match kind {
                "text" => block.get("text").and_then(Value::as_str).map(utf16_len).unwrap_or(0),
                "thinking" => block.get("thinking").and_then(Value::as_str).map(utf16_len).unwrap_or(0),
                "image" => ESTIMATED_IMAGE_CHARS,
                _ => block.get("text").and_then(Value::as_str).map(utf16_len).unwrap_or(0),
            }
        }
    }
}

fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| {
                (item.get("type").and_then(Value::as_str) == Some("text"))
                    .then(|| item.get("text").and_then(Value::as_str).map(str::to_owned))
                    .flatten()
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Object(map)) => map.get("text").and_then(Value::as_str).unwrap_or("").to_owned(),
        _ => String::new(),
    }
}

fn accumulate_message(message: &Value, chars: &mut [usize; CATEGORY_COUNT]) {
    let role = message.get("role").and_then(Value::as_str).unwrap_or("");
    match role {
        "user" => {
            let content = message.get("content");
            let text = content_text(content);
            if text.trim_start().starts_with("<skill name=") {
                chars[category_index(ContextCategory::SkillInjection)] += utf16_len(&text);
            } else {
                chars[category_index(ContextCategory::UserMessages)] += content_chars(content);
            }
        }
        "assistant" => match message.get("content") {
            Some(Value::Array(blocks)) => {
                for block in blocks {
                    let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
                    match kind {
                        "text" => {
                            chars[category_index(ContextCategory::AssistantOutput)] +=
                                block.get("text").and_then(Value::as_str).map(utf16_len).unwrap_or(0);
                        }
                        "thinking" => {
                            let text = block
                                .get("thinking")
                                .and_then(Value::as_str)
                                .or_else(|| block.get("text").and_then(Value::as_str))
                                .unwrap_or("");
                            chars[category_index(ContextCategory::Reasoning)] += utf16_len(text);
                        }
                        "toolCall" => {
                            let name_len =
                                block.get("name").and_then(Value::as_str).map(utf16_len).unwrap_or(0);
                            let args_len = block
                                .get("arguments")
                                .map(|args| serde_json::to_string(args).map(|s| utf16_len(&s)).unwrap_or(0))
                                .unwrap_or(0);
                            chars[category_index(ContextCategory::ToolCalls)] += name_len + args_len;
                        }
                        "image" => {
                            chars[category_index(ContextCategory::AssistantOutput)] += ESTIMATED_IMAGE_CHARS;
                        }
                        _ => {}
                    }
                }
            }
            Some(Value::String(text)) => {
                chars[category_index(ContextCategory::AssistantOutput)] += utf16_len(text);
            }
            _ => {}
        },
        "toolResult" => {
            chars[category_index(ContextCategory::ToolResults)] += content_chars(message.get("content"));
        }
        "custom" => {
            chars[category_index(ContextCategory::InjectedContext)] += content_chars(message.get("content"));
        }
        "bashExecution" => {
            if message.get("excludeFromContext").and_then(Value::as_bool) == Some(true) {
                return;
            }
            let command = message.get("command").and_then(Value::as_str).map(utf16_len).unwrap_or(0);
            let output = message.get("output").and_then(Value::as_str).map(utf16_len).unwrap_or(0);
            chars[category_index(ContextCategory::ToolResults)] += command + output;
        }
        "branchSummary" | "compactionSummary" => {
            chars[category_index(ContextCategory::InjectedContext)] +=
                message.get("summary").and_then(Value::as_str).map(utf16_len).unwrap_or(0);
        }
        _ => {
            chars[category_index(ContextCategory::Other)] += content_chars(message.get("content"));
        }
    }
}

fn accumulate_entry(entry: &Value, chars: &mut [usize; CATEGORY_COUNT]) {
    let kind = entry.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "message" => {
            if let Some(message) = entry.get("message") {
                accumulate_message(message, chars);
            }
        }
        "custom_message" => {
            chars[category_index(ContextCategory::InjectedContext)] += content_chars(entry.get("content"));
        }
        "compaction" | "branch_summary" => {
            chars[category_index(ContextCategory::InjectedContext)] +=
                entry.get("summary").and_then(Value::as_str).map(utf16_len).unwrap_or(0);
        }
        _ => {}
    }
}

/// 从 `get_entries` 响应中取出当前活动分支的条目（按时间顺序）。
///
/// `get_entries` 返回整棵会话树的全部条目与 `leafId`；上下文只由 leaf 向上的父链组成。
/// 如果没有 leafId 或链路不完整，回退为按返回顺序的全部条目（仍能给出估算，不会报错）。
fn active_branch_entries(entries: &[Value], leaf_id: Option<&str>) -> Vec<Value> {
    let Some(leaf_id) = leaf_id.filter(|id| !id.is_empty()) else {
        return entries.to_vec();
    };
    let mut by_id: HashMap<&str, &Value> = HashMap::new();
    for entry in entries {
        if let Some(id) = entry.get("id").and_then(Value::as_str) {
            by_id.insert(id, entry);
        }
    }
    if !by_id.contains_key(leaf_id) {
        return entries.to_vec();
    }
    let mut chain: Vec<Value> = Vec::new();
    let mut seen: HashMap<&str, bool> = HashMap::new();
    let mut cursor = Some(leaf_id.to_owned());
    while let Some(id) = cursor {
        if seen
            .insert(
                by_id.get(id.as_str()).and_then(|e| e.get("id")).and_then(Value::as_str).unwrap_or(""),
                true,
            )
            .is_some()
        {
            break;
        }
        let Some(entry) = by_id.get(id.as_str()) else {
            break;
        };
        chain.push((*entry).clone());
        cursor = entry.get("parentId").and_then(Value::as_str).map(str::to_owned);
        if chain.len() > entries.len() + 1 {
            break;
        }
    }
    chain.reverse();
    chain
}

fn empty_categories(precision: UsagePrecision, note: &str) -> Vec<ContextCategoryUsage> {
    ORDER
        .iter()
        .map(|category| ContextCategoryUsage {
            category: *category,
            tokens: None,
            percent_of_window: None,
            percent_of_used: None,
            precision,
            note_zh: note.to_owned(),
        })
        .collect()
}

fn category_note(category: ContextCategory) -> &'static str {
    match category {
        ContextCategory::SystemPrompt => "pi 1.12.0 RPC 未暴露当前系统提示词文本/token，无法拆分",
        ContextCategory::ToolDefinitions => "pi 1.12.0 RPC 未暴露工具定义/工具 schema 的 token，无法拆分",
        ContextCategory::UserMessages => "按 pi 1.12.0 estimateTokens 的 chars/4 启发式从活动分支真实用户消息原文估算（UTF-16 字符，图片按 4800 字符）",
        ContextCategory::InjectedContext => "按活动分支真实原文（custom_message/compaction/branch_summary 等注入内容）的 chars/4 估算",
        ContextCategory::SkillInjection => "检测到 /skill: 展开块（<skill name=...>）时按原文 chars/4 估算；其他技能注入方式无法区分",
        ContextCategory::ToolCalls => "assistant toolCall 块的 name + arguments JSON 字符数 /4 估算",
        ContextCategory::ToolResults => "toolResult/bashExecution 输出原文 /4 估算（已排除 excludeFromContext 的 bash 输出）",
        ContextCategory::Reasoning => "thinking 块原文 /4 估算",
        ContextCategory::AssistantOutput => "text 块原文 /4 估算",
        ContextCategory::Other => "其他消息原文 /4 估算",
    }
}

/// 无法读取 pi 统计时的结构化快照：窗口/轮次/耗时给出可得值，其余明确 `Unavailable` 并说明原因。
#[allow(clippy::too_many_arguments)]
pub(crate) fn unavailable_snapshot(
    conversation: &ConversationMeta,
    model: Option<&ModelSpec>,
    turns: u64,
    local_steps: u64,
    elapsed_ms: Option<u64>,
    reason: &str,
    now: Timestamp,
) -> ContextUsage {
    let context_window = model.map(|m| u64::from(m.context_window)).filter(|w| *w > 0);
    let note = format!("无法读取 pi 实时用量：{reason}");
    ContextUsage {
        conversation_id: conversation.id.clone(),
        session_id: None,
        model_name: model.map(|m| m.name.clone()),
        context_window,
        max_output_tokens: model.map(|m| u64::from(m.max_output_tokens)),
        used_tokens: None,
        remaining_tokens: None,
        used_percent: None,
        remaining_percent: None,
        used_precision: UsagePrecision::Unavailable,
        totals: TokenTotals::default(),
        totals_precision: UsagePrecision::Unavailable,
        cache_hit_rate: None,
        turns,
        steps: local_steps,
        elapsed_ms,
        tokens_per_second: None,
        categories: empty_categories(UsagePrecision::Unavailable, &note),
        notes: vec![
            note,
            "上下文窗口来自项目模型规格；实时用量需该会话的 pi 进程运行后通过 get_session_stats 读取"
                .to_owned(),
            "缓存命中率、累计 token 与速度在无 pi 统计时保持 None（未知），不填假数据".to_owned(),
        ],
        refreshed_at: now,
    }
}

/// 从 pi `get_session_stats` + `get_entries` 构建快照。
#[allow(clippy::too_many_arguments)]
pub(crate) fn snapshot_from_pi(
    conversation: &ConversationMeta,
    model: Option<&ModelSpec>,
    turns: u64,
    local_steps: u64,
    elapsed_ms: Option<u64>,
    stats: &Value,
    entries_response: Option<&Value>,
    entries_error: Option<&str>,
    now: Timestamp,
) -> ContextUsage {
    let tokens = stats.get("tokens");
    let totals = TokenTotals {
        input: tokens.and_then(|t| t.get("input")).and_then(Value::as_u64),
        output: tokens.and_then(|t| t.get("output")).and_then(Value::as_u64),
        cache_read: tokens.and_then(|t| t.get("cacheRead")).and_then(Value::as_u64),
        cache_write: tokens.and_then(|t| t.get("cacheWrite")).and_then(Value::as_u64),
        total: tokens.and_then(|t| t.get("total")).and_then(Value::as_u64),
    };
    let totals_present = totals.input.is_some()
        || totals.output.is_some()
        || totals.cache_read.is_some()
        || totals.cache_write.is_some()
        || totals.total.is_some();
    let totals_precision = if totals_present { UsagePrecision::Exact } else { UsagePrecision::Unavailable };
    let total_tokens = totals.total.or_else(|| {
        let parts = [totals.input, totals.output, totals.cache_read, totals.cache_write];
        if parts.iter().all(Option::is_none) {
            None
        } else {
            Some(parts.iter().flatten().sum())
        }
    });

    let context_usage = stats.get("contextUsage");
    let pi_tokens = context_usage.and_then(|c| c.get("tokens")).and_then(Value::as_u64);
    let pi_window =
        context_usage.and_then(|c| c.get("contextWindow")).and_then(Value::as_u64).filter(|w| *w > 0);
    let context_window = pi_window.or_else(|| model.map(|m| u64::from(m.context_window)).filter(|w| *w > 0));
    let used_tokens = pi_tokens;
    let used_precision =
        if used_tokens.is_some() { UsagePrecision::Estimated } else { UsagePrecision::Unavailable };
    let used_percent = match (used_tokens, context_window) {
        (Some(used), Some(window)) if window > 0 => Some(used as f64 / window as f64 * 100.0),
        _ => None,
    };
    let remaining_tokens = match (used_tokens, context_window) {
        (Some(used), Some(window)) => Some(window.saturating_sub(used)),
        _ => None,
    };
    let remaining_percent = match (remaining_tokens, context_window) {
        (Some(remaining), Some(window)) if window > 0 => Some(remaining as f64 / window as f64 * 100.0),
        _ => None,
    };
    let cache_denominator =
        totals.input.unwrap_or(0) + totals.cache_read.unwrap_or(0) + totals.cache_write.unwrap_or(0);
    let cache_hit_rate = match (totals_present, totals.cache_read) {
        (true, Some(cache_read)) if cache_denominator > 0 => {
            Some(cache_read as f64 / cache_denominator as f64)
        }
        _ => None,
    };
    let steps = stats.get("assistantMessages").and_then(Value::as_u64).unwrap_or(local_steps);
    let tokens_per_second = match (total_tokens, elapsed_ms) {
        (Some(total), Some(elapsed)) if elapsed > 0 => Some(total as f64 / (elapsed as f64 / 1000.0)),
        _ => None,
    };

    let mut notes: Vec<String> = Vec::new();
    if used_tokens.is_none() {
        notes.push(
            "pi 未返回上下文占用（contextUsage.tokens 为 null 或缺失）：当前已用/剩余/百分比未知".to_owned(),
        );
    } else {
        notes.push(
            "上下文已用 token 来自 pi get_session_stats.contextUsage（pi 的估算值，精度标记为“估算”）"
                .to_owned(),
        );
    }
    if cache_hit_rate.is_none() {
        notes.push("无真实缓存读取数据：缓存命中率未知（None）".to_owned());
    }
    if total_tokens.is_none() {
        notes.push("pi 未返回累计 tokens：累计用量未知".to_owned());
    }

    let categories = match entries_response {
        Some(response) => {
            let entries = response.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
            let leaf_id = response.get("leafId").and_then(Value::as_str);
            let branch = active_branch_entries(&entries, leaf_id);
            let mut chars = [0usize; CATEGORY_COUNT];
            for entry in &branch {
                accumulate_entry(entry, &mut chars);
            }
            notes.push("分类占用按当前活动分支（leaf 向上父链）真实原文估算，精度标记为“估算”；系统提示词/工具定义不可用".to_owned());
            ORDER
                .iter()
                .map(|category| {
                    let tokens = match category {
                        ContextCategory::SystemPrompt | ContextCategory::ToolDefinitions => None,
                        _ => Some(estimated_tokens(chars[category_index(*category)])),
                    };
                    let percent_of_window = match (tokens, context_window) {
                        (Some(tokens), Some(window)) if window > 0 => {
                            Some(tokens as f64 / window as f64 * 100.0)
                        }
                        _ => None,
                    };
                    let percent_of_used = match (tokens, used_tokens) {
                        (Some(tokens), Some(used)) if used > 0 => Some(tokens as f64 / used as f64 * 100.0),
                        _ => None,
                    };
                    let precision = if tokens.is_some() {
                        UsagePrecision::Estimated
                    } else {
                        UsagePrecision::Unavailable
                    };
                    ContextCategoryUsage {
                        category: *category,
                        tokens,
                        percent_of_window,
                        percent_of_used,
                        precision,
                        note_zh: category_note(*category).to_owned(),
                    }
                })
                .collect()
        }
        None => {
            let reason = entries_error.unwrap_or("pi 未返回 get_entries 结果");
            notes.push(format!("分类占用不可用：{reason}"));
            empty_categories(UsagePrecision::Unavailable, &format!("无法读取会话条目：{reason}"))
        }
    };

    ContextUsage {
        conversation_id: conversation.id.clone(),
        session_id: stats.get("sessionId").and_then(Value::as_str).map(str::to_owned),
        model_name: model
            .map(|m| m.name.clone())
            .or_else(|| stats.get("model").and_then(Value::as_str).map(str::to_owned)),
        context_window,
        max_output_tokens: model.map(|m| u64::from(m.max_output_tokens)),
        used_tokens,
        remaining_tokens,
        used_percent,
        remaining_percent,
        used_precision,
        totals,
        totals_precision,
        cache_hit_rate,
        turns,
        steps,
        elapsed_ms,
        tokens_per_second,
        categories,
        notes,
        refreshed_at: now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use just_contracts::{ConversationOrigin, PermissionPreset};
    use serde_json::json;

    fn conversation() -> ConversationMeta {
        ConversationMeta {
            id: "conv-ctx".into(),
            workspace_id: None,
            title: "上下文".into(),
            session_path: None,
            prompt_preset_id: None,
            model_ref: None,
            thinking: None,
            permission: PermissionPreset::FullAccess,
            computer_use: false,
            origin: ConversationOrigin::Main,
            pinned: false,
            archived: false,
            status: Default::default(),
            created_at: 0,
            updated_at: 0,
            unread: false,
            last_turn_outcome: None,
        }
    }

    fn model() -> ModelSpec {
        ModelSpec {
            name: "Demo".into(),
            context_window: 1000,
            max_output_tokens: 200,
            ..ModelSpec::default()
        }
    }

    #[test]
    fn snapshot_uses_pi_exact_totals_and_estimated_context() {
        let stats = json!({
            "sessionId": "sess-1",
            "userMessages": 2,
            "assistantMessages": 3,
            "toolCalls": 1,
            "toolResults": 1,
            "totalMessages": 6,
            "tokens": { "input": 1000, "output": 500, "cacheRead": 300, "cacheWrite": 100, "total": 1900 },
            "cost": 0.01,
            "contextUsage": { "tokens": 400, "contextWindow": 1000, "percent": 40.0 }
        });
        let entries = json!({
            "leafId": "e4",
            "entries": [
                { "type": "message", "id": "e1", "parentId": null, "message": { "role": "user", "content": "abcd" } },
                { "type": "message", "id": "e2", "parentId": "e1", "message": { "role": "assistant", "content": [
                    { "type": "thinking", "thinking": "12345678" },
                    { "type": "toolCall", "id": "c1", "name": "bash", "arguments": { "command": "x" } }
                ] } },
                { "type": "message", "id": "e3", "parentId": "e2", "message": { "role": "toolResult", "content": [{ "type": "text", "text": "123456789012" }] } },
                { "type": "message", "id": "e4", "parentId": "e3", "message": { "role": "assistant", "content": [{ "type": "text", "text": "完成" }] } },
                { "type": "custom_message", "id": "e5", "parentId": "e1", "customType": "ctx", "content": "injected-context" }
            ]
        });
        let usage = snapshot_from_pi(
            &conversation(),
            Some(&model()),
            2,
            9,
            Some(2000),
            &stats,
            Some(&entries),
            None,
            123,
        );
        assert_eq!(usage.totals.input, Some(1000));
        assert_eq!(usage.totals.output, Some(500));
        assert_eq!(usage.totals.cache_read, Some(300));
        assert_eq!(usage.totals.cache_write, Some(100));
        assert_eq!(usage.totals.total, Some(1900));
        assert_eq!(usage.totals_precision, UsagePrecision::Exact);
        assert_eq!(usage.used_tokens, Some(400));
        assert_eq!(usage.used_precision, UsagePrecision::Estimated);
        assert_eq!(usage.context_window, Some(1000));
        assert_eq!(usage.remaining_tokens, Some(600));
        assert!((usage.used_percent.unwrap() - 40.0).abs() < 1e-9);
        assert!((usage.remaining_percent.unwrap() - 60.0).abs() < 1e-9);
        assert!((usage.cache_hit_rate.unwrap() - 300.0 / 1400.0).abs() < 1e-9);
        assert_eq!(usage.steps, 3, "steps 来自 pi assistantMessages");
        assert_eq!(usage.turns, 2);
        assert!((usage.tokens_per_second.unwrap() - 950.0).abs() < 1e-9);
        assert_eq!(usage.session_id.as_deref(), Some("sess-1"));

        let find = |c: ContextCategory| usage.categories.iter().find(|u| u.category == c).unwrap();
        // 活动分支只包含 e1..e4；e5（custom_message）挂在别的分支，不应计数。
        let user = find(ContextCategory::UserMessages);
        assert_eq!(user.tokens, Some(1), "4 chars / 4 = 1");
        assert_eq!(user.precision, UsagePrecision::Estimated);
        assert!(user.note_zh.contains("chars/4"));
        let reasoning = find(ContextCategory::Reasoning);
        assert_eq!(reasoning.tokens, Some(2), "8 chars / 4 = 2");
        let tool_calls = find(ContextCategory::ToolCalls);
        assert!(tool_calls.tokens.unwrap() >= 1);
        let tool_results = find(ContextCategory::ToolResults);
        assert_eq!(tool_results.tokens, Some(3), "12 chars / 4 = 3");
        let assistant = find(ContextCategory::AssistantOutput);
        assert_eq!(assistant.tokens, Some(1), "2 CJK chars = 2 UTF-16 units / 4 → 1");
        let injected = find(ContextCategory::InjectedContext);
        assert_eq!(injected.tokens, Some(0));
        assert_eq!(find(ContextCategory::SystemPrompt).precision, UsagePrecision::Unavailable);
        assert_eq!(find(ContextCategory::SystemPrompt).tokens, None);
        assert_eq!(find(ContextCategory::ToolDefinitions).tokens, None);
        let _ = find(ContextCategory::SkillInjection);
    }

    #[test]
    fn skill_block_and_images_are_classified_and_counted() {
        let stats = json!({ "sessionId": "s", "tokens": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 } });
        let entries = json!({ "leafId": "e2", "entries": [
            { "type": "message", "id": "e1", "parentId": null, "message": { "role": "user", "content": "<skill name=\"x\" location=\"/x\">body</skill>\n\nargs" } },
            { "type": "messages-ignored", "id": "e9", "parentId": null },
            { "type": "message", "id": "e2", "parentId": "e1", "message": { "role": "user", "content": [
                { "type": "text", "text": "hello" }, { "type": "image", "data": "xx" } ] } }
        ] });
        let usage = snapshot_from_pi(&conversation(), None, 1, 1, None, &stats, Some(&entries), None, 1);
        let find = |c: ContextCategory| usage.categories.iter().find(|u| u.category == c).unwrap();
        assert!(find(ContextCategory::SkillInjection).tokens.unwrap() > 0);
        let user_tokens = find(ContextCategory::UserMessages).tokens.unwrap();
        assert!(user_tokens >= 1200, "image counts 4800 chars → 1200 tokens; got {user_tokens}");
        assert_eq!(usage.cache_hit_rate, None, "无缓存数据不造 0");
        assert!(usage.notes.iter().any(|n| n.contains("缓存命中率未知")));
    }

    #[test]
    fn missing_context_usage_is_unknown_and_does_not_fake_numbers() {
        let stats = json!({ "sessionId": "s", "assistantMessages": 2, "tokens": { "input": 5, "output": 6, "cacheRead": 0, "cacheWrite": 0, "total": 11 }, "contextUsage": { "tokens": null, "contextWindow": 1000, "percent": null } });
        let usage = snapshot_from_pi(
            &conversation(),
            Some(&model()),
            1,
            0,
            None,
            &stats,
            None,
            Some("get_entries 超时"),
            1,
        );
        assert_eq!(usage.used_tokens, None);
        assert_eq!(usage.used_percent, None);
        assert_eq!(usage.remaining_tokens, None);
        assert_eq!(usage.used_precision, UsagePrecision::Unavailable);
        assert_eq!(usage.context_window, Some(1000));
        assert_eq!(usage.steps, 2);
        assert_eq!(usage.totals.total, Some(11));
        assert!(usage
            .categories
            .iter()
            .all(|c| c.precision == UsagePrecision::Unavailable && c.tokens.is_none()));
        assert!(usage.notes.iter().any(|n| n.contains("get_entries 超时")));
    }

    #[test]
    fn unavailable_snapshot_is_explicit() {
        let usage = unavailable_snapshot(
            &conversation(),
            Some(&model()),
            0,
            0,
            None,
            "会话未启动或 pi 进程未运行",
            9,
        );
        assert_eq!(usage.used_tokens, None);
        assert_eq!(usage.used_precision, UsagePrecision::Unavailable);
        assert_eq!(usage.totals_precision, UsagePrecision::Unavailable);
        assert_eq!(usage.cache_hit_rate, None);
        assert_eq!(usage.context_window, Some(1000));
        assert_eq!(usage.max_output_tokens, Some(200));
        assert!(usage.notes[0].contains("会话未启动或 pi 进程未运行"));
        assert_eq!(usage.categories.len(), 10);
        assert_eq!(usage.refreshed_at, 9);
    }
}
