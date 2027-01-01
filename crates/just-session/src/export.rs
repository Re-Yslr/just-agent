//! 会话导出：可见条目 → 确定性 GFM Markdown；pi 会话日志文件名的安全规范化。

use just_contracts::{ConversationMeta, Timestamp, Workspace};

use crate::types::{EntryStatus, NoticeLevel, TranscriptEntry};

/// 把会话元数据与可见条目导出为确定性 GFM Markdown。
///
/// - 只包含可见条目（用户/助手/思考/工具卡/通知）；绝不包含系统提示词、凭据引用或设置项；
/// - 工具参数/结果使用动态长度的代码围栏，正文里的反引号不会破坏 Markdown；
/// - 相同输入（元数据 + 条目）总是产生相同输出。
pub(crate) fn render_markdown(
    meta: &ConversationMeta,
    workspace: Option<&Workspace>,
    entries: &[TranscriptEntry],
) -> String {
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("session_id: {}\n", yaml_string(&meta.id)));
    out.push_str(&format!("title: {}\n", yaml_string(&meta.title)));
    match workspace {
        Some(ws) => {
            out.push_str(&format!("workspace: {}\n", yaml_string(&ws.display_name)));
            out.push_str(&format!("workspace_id: {}\n", yaml_string(&ws.id)));
        }
        None => {
            out.push_str("workspace: null\n");
            if let Some(workspace_id) = &meta.workspace_id {
                out.push_str(&format!("workspace_id: {}\n", yaml_string(workspace_id)));
            }
        }
    }
    push_optional_yaml(&mut out, "model_ref", meta.model_ref.as_deref());
    push_optional_yaml(&mut out, "prompt_preset_id", meta.prompt_preset_id.as_deref());
    push_optional_yaml(&mut out, "thinking", meta.thinking.as_deref());
    out.push_str(&format!("permission: {}\n", yaml_string(permission_key(meta))));
    out.push_str(&format!("computer_use: {}\n", meta.computer_use));
    out.push_str(&format!("created_at: {}\n", yaml_string(&format_utc(meta.created_at))));
    out.push_str(&format!("updated_at: {}\n", yaml_string(&format_utc(meta.updated_at))));
    out.push_str("---\n\n");

    let title = if meta.title.trim().is_empty() { "未命名会话" } else { meta.title.trim() };
    out.push_str(&format!("# {title}\n\n"));
    out.push_str(&format!("- Session ID：{}\n", inline_code(&meta.id)));
    match workspace {
        Some(ws) => out.push_str(&format!("- 工作区：{}（{}）\n", ws.display_name, inline_code(&ws.path))),
        None => out.push_str("- 工作区：未绑定\n"),
    }
    out.push_str(&format!("- 模型：{}\n", meta.model_ref.as_deref().unwrap_or("默认（未指定）")));
    out.push_str(&format!(
        "- Agent 预设：{}\n",
        meta.prompt_preset_id.as_deref().unwrap_or("默认（未指定）")
    ));
    out.push_str(&format!("- 权限：{}\n", meta.permission.label_zh()));
    out.push_str(&format!("- 电脑操作：{}\n", if meta.computer_use { "开启" } else { "关闭" }));
    out.push_str(&format!("- 创建时间：{}\n", format_utc(meta.created_at)));
    out.push_str(&format!("- 更新时间：{}\n", format_utc(meta.updated_at)));
    out.push_str(&format!("- 可见条目数：{}\n\n", entries.len()));
    out.push_str("## 对话\n\n");
    if entries.is_empty() {
        out.push_str("_（暂无可见对话内容）_\n");
        return out;
    }
    for entry in entries {
        match entry {
            TranscriptEntry::User { text, .. } => {
                out.push_str("### 用户\n\n");
                push_block(&mut out, text);
                out.push_str("\n\n");
            }
            TranscriptEntry::Assistant { text, status, .. } => {
                out.push_str("### 助手\n\n");
                push_block(&mut out, text);
                if *status != EntryStatus::Complete {
                    out.push_str(&format!("\n\n> 状态：{}", status.label_zh()));
                }
                out.push_str("\n\n");
            }
            TranscriptEntry::Thinking { text, status, .. } => {
                out.push_str("<details>\n");
                out.push_str(&format!("<summary>思考（{}）</summary>\n\n", status.label_zh()));
                push_block(&mut out, text);
                out.push_str("\n\n</details>\n\n");
            }
            TranscriptEntry::ToolCall {
                name,
                arguments,
                summary,
                status,
                result_text,
                error,
                duration_ms,
                ..
            } => {
                let duration = duration_ms.map(|ms| format!(" · {ms} ms")).unwrap_or_default();
                out.push_str("<details>\n");
                out.push_str(&format!(
                    "<summary>工具：{}（{}）{}</summary>\n\n",
                    name,
                    status.label_zh(),
                    duration
                ));
                if !summary.trim().is_empty() {
                    out.push_str(&format!("- 摘要：{}\n", summary.replace('\n', " ")));
                }
                out.push_str("- 参数：\n\n");
                let args_pretty =
                    serde_json::to_string_pretty(arguments).unwrap_or_else(|_| arguments.to_string());
                push_fenced(&mut out, "json", &args_pretty);
                out.push_str("\n\n");
                if let Some(result) = result_text.as_deref().filter(|text| !text.trim().is_empty()) {
                    out.push_str("- 结果：\n\n");
                    push_fenced(&mut out, "text", result);
                    out.push_str("\n\n");
                }
                if let Some(err) = error.as_deref().filter(|text| !text.trim().is_empty()) {
                    out.push_str("- 错误：\n\n");
                    push_fenced(&mut out, "text", err);
                    out.push_str("\n\n");
                }
                out.push_str("</details>\n\n");
            }
            TranscriptEntry::Notice { level, text, .. } => {
                let label = match level {
                    NoticeLevel::Info => "信息",
                    NoticeLevel::Warning => "警告",
                    NoticeLevel::Error => "错误",
                };
                out.push_str(&format!("> **通知（{}）**：{}\n\n", label, text.replace('\n', " ")));
            }
        }
    }
    out.trim_end().to_owned() + "\n"
}

fn yaml_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}

fn push_optional_yaml(out: &mut String, key: &str, value: Option<&str>) {
    match value {
        Some(value) => out.push_str(&format!("{key}: {}\n", yaml_string(value))),
        None => out.push_str(&format!("{key}: null\n")),
    }
}

fn permission_key(meta: &ConversationMeta) -> &'static str {
    match meta.permission {
        just_contracts::PermissionPreset::ReadOnly => "read_only",
        just_contracts::PermissionPreset::WorkspaceWrite => "workspace_write",
        just_contracts::PermissionPreset::FullAccess => "full_access",
    }
}

fn push_block(out: &mut String, text: &str) {
    out.push_str(text.trim_end());
}

fn inline_code(value: &str) -> String {
    let mut longest = 0usize;
    let mut run = 0usize;
    for ch in value.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let ticks = "`".repeat(longest.max(1) + 1);
    format!("{ticks}{value}{ticks}")
}

fn push_fenced(out: &mut String, lang: &str, content: &str) {
    let mut longest = 0usize;
    let mut run = 0usize;
    for ch in content.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat((longest + 1).max(3));
    out.push_str(&fence);
    out.push_str(lang);
    out.push('\n');
    out.push_str(content);
    if !content.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&fence);
}

/// 安全文件名：`session-<conversation id>-<safe title>.jsonl`。
///
/// id/title 中只保留字母数字（含 CJK）、`-`、`_`；其余字符（包括 `/` `\\` `:` `.`）替换为 `_`，
/// 因此结果绝不包含路径分隔符或 `..`，不可能造成路径穿越。标题为空时用 `untitled`。
pub(crate) fn session_log_filename(conversation_id: &str, title: &str) -> String {
    let id = sanitize_component(conversation_id, 64).unwrap_or_else(|| "session".to_owned());
    let safe_title = sanitize_component(title, 60).unwrap_or_else(|| "untitled".to_owned());
    format!("session-{id}-{safe_title}.jsonl")
}

fn sanitize_component(raw: &str, max_chars: usize) -> Option<String> {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let cleaned: String = out.trim_matches(|c| c == '_' || c == '.').chars().take(max_chars).collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// 把 UTC 毫秒格式化为 `YYYY-MM-DDTHH:MM:SS.mmmZ`（不依赖外部时间库，确定性）。
pub(crate) fn format_utc(ms: Timestamp) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    // Howard Hinnant 的 civil_from_days 算法（days since 1970-01-01）。
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ToolStatus;
    use just_contracts::{ConversationOrigin, PermissionPreset};

    fn meta() -> ConversationMeta {
        ConversationMeta {
            id: "conv-1".into(),
            workspace_id: Some("ws-1".into()),
            title: "修复 Markdown 导出".into(),
            session_path: Some("x.jsonl".into()),
            prompt_preset_id: Some("pi-default".into()),
            model_ref: Some("model-a".into()),
            thinking: Some("low".into()),
            permission: PermissionPreset::WorkspaceWrite,
            computer_use: true,
            origin: ConversationOrigin::Main,
            pinned: false,
            archived: false,
            status: Default::default(),
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_005_000,
            unread: false,
            last_turn_outcome: None,
        }
    }

    #[test]
    fn utc_formatter_matches_known_and_pre_epoch_values() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_utc(1_700_000_000_000), "2023-11-14T22:13:20.000Z");
        assert_eq!(format_utc(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
        assert_eq!(format_utc(-1_000), "1969-12-31T23:59:59.000Z");
        assert_eq!(format_utc(951_782_400_000), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn filename_is_safe_and_never_contains_path_separators() {
        let name = session_log_filename("conv-1", "修复 / 导出: ..\\evil\u{0}name");
        assert!(name.starts_with("session-conv-1-"));
        assert!(name.ends_with(".jsonl"));
        assert!(!name.contains('/') && !name.contains('\\') && !name.contains(':') && !name.contains('\0'));
        assert!(!name.contains(".."));
        assert_eq!(session_log_filename("conv/a", "   "), "session-conv_a-untitled.jsonl");
        let long_title = "长".repeat(200);
        let long = session_log_filename("c", &long_title);
        assert!(long.chars().count() <= "session-c-".len() + 60 + ".jsonl".len());
        assert!(long.ends_with(".jsonl"));
    }

    #[test]
    fn markdown_contains_metadata_entries_and_dynamic_fences() {
        let ws = Workspace {
            id: "ws-1".into(),
            path: "D:/work/demo".into(),
            display_name: "演示项目".into(),
            ..Workspace::default()
        };
        let entries = vec![
            TranscriptEntry::User { id: "u1".into(), turn_id: 1, text: "请检查 README".into(), at_ms: 1 },
            TranscriptEntry::Thinking {
                id: "t1".into(),
                turn_id: 1,
                text: "先读文件".into(),
                status: EntryStatus::Complete,
                at_ms: 2,
                updated_at: 3,
            },
            TranscriptEntry::ToolCall {
                id: "tool1".into(),
                turn_id: 1,
                tool_call_id: "call-1".into(),
                name: "bash".into(),
                arguments: serde_json::json!({"command": "echo ```hi```"}),
                summary: "echo ```hi```".into(),
                status: ToolStatus::Succeeded,
                result_text: Some("输出含 ``` 三重反引号".into()),
                error: None,
                duration_ms: Some(12),
                at_ms: 4,
                updated_at: 5,
            },
            TranscriptEntry::Assistant {
                id: "a1".into(),
                turn_id: 1,
                text: "已修复。".into(),
                status: EntryStatus::Complete,
                at_ms: 6,
                updated_at: 7,
            },
            TranscriptEntry::Notice {
                id: "n1".into(),
                turn_id: Some(1),
                level: NoticeLevel::Warning,
                text: "注意保留".into(),
                at_ms: 8,
            },
        ];
        let md = render_markdown(&meta(), Some(&ws), &entries);
        assert!(md.starts_with("---\n"));
        assert!(md.contains("session_id: \"conv-1\""));
        assert!(md.contains("# 修复 Markdown 导出"));
        assert!(md.contains("演示项目"));
        assert!(md.contains("2023-11-14T22:13:20.000Z"));
        assert!(md.contains("### 用户"));
        assert!(md.contains("请检查 README"));
        assert!(md.contains("<summary>思考（已完成）</summary>"));
        assert!(md.contains("<summary>工具：bash（已完成） · 12 ms</summary>"));
        assert!(md.contains("已修复。"));
        assert!(md.contains("通知（警告）"));
        assert!(!md.contains("system prompt"));
        // 围栏必须比内容里最长的反引号串更长，不能破坏 Markdown。
        assert!(md.contains("````json\n"));
        assert!(md.contains("````text\n"));
        // 确定性：相同输入重复渲染完全一致。
        assert_eq!(md, render_markdown(&meta(), Some(&ws), &entries));
        let empty = render_markdown(&meta(), None, &[]);
        assert!(empty.contains("_（暂无可见对话内容）_"));
        assert!(empty.contains("workspace: null"));
    }
}
