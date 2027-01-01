//! hooks.json 兼容子集解析与 Issues。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::identity::{handler_key, hash_handler_definition};
use crate::matcher::Matcher;
use crate::output::DEFAULT_ADDITIONAL_CONTEXT_TOKENS;

/// 14 个 Codex Hook 事件（顺序即管理 UI 的展示顺序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HookEvent {
    SessionStart,
    SessionEnd,
    UserPromptSubmit,
    PreToolUse,
    PermissionRequest,
    PostToolUse,
    PreCompact,
    PostCompact,
    Stop,
    PreModelRequest,
    PostModelRequest,
    Interrupt,
    SubagentStart,
    SubagentStop,
}

/// 所有事件，固定顺序。
pub const HOOK_EVENTS: [HookEvent; 14] = [
    HookEvent::SessionStart,
    HookEvent::SessionEnd,
    HookEvent::UserPromptSubmit,
    HookEvent::PreToolUse,
    HookEvent::PermissionRequest,
    HookEvent::PostToolUse,
    HookEvent::PreCompact,
    HookEvent::PostCompact,
    HookEvent::Stop,
    HookEvent::PreModelRequest,
    HookEvent::PostModelRequest,
    HookEvent::Interrupt,
    HookEvent::SubagentStart,
    HookEvent::SubagentStop,
];

impl HookEvent {
    /// 所有事件。
    pub const ALL: [HookEvent; 14] = HOOK_EVENTS;

    /// 从 Codex 事件名解析（大小写敏感）。
    pub fn from_codex_name(name: &str) -> Option<Self> {
        Some(match name {
            "SessionStart" => Self::SessionStart,
            "SessionEnd" => Self::SessionEnd,
            "UserPromptSubmit" => Self::UserPromptSubmit,
            "PreToolUse" => Self::PreToolUse,
            "PermissionRequest" => Self::PermissionRequest,
            "PostToolUse" => Self::PostToolUse,
            "PreCompact" => Self::PreCompact,
            "PostCompact" => Self::PostCompact,
            "Stop" => Self::Stop,
            "PreModelRequest" => Self::PreModelRequest,
            "PostModelRequest" => Self::PostModelRequest,
            "Interrupt" => Self::Interrupt,
            "SubagentStart" => Self::SubagentStart,
            "SubagentStop" => Self::SubagentStop,
            _ => return None,
        })
    }

    /// Codex 事件名（JSON 与协议中的 `hook_event_name`）。
    pub const fn codex_name(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::SessionEnd => "SessionEnd",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::PreToolUse => "PreToolUse",
            Self::PermissionRequest => "PermissionRequest",
            Self::PostToolUse => "PostToolUse",
            Self::PreCompact => "PreCompact",
            Self::PostCompact => "PostCompact",
            Self::Stop => "Stop",
            Self::PreModelRequest => "PreModelRequest",
            Self::PostModelRequest => "PostModelRequest",
            Self::Interrupt => "Interrupt",
            Self::SubagentStart => "SubagentStart",
            Self::SubagentStop => "SubagentStop",
        }
    }

    /// 身份 key 使用的 snake_case 事件名。
    pub const fn snake_name(self) -> &'static str {
        match self {
            Self::SessionStart => "session_start",
            Self::SessionEnd => "session_end",
            Self::UserPromptSubmit => "user_prompt_submit",
            Self::PreToolUse => "pre_tool_use",
            Self::PermissionRequest => "permission_request",
            Self::PostToolUse => "post_tool_use",
            Self::PreCompact => "pre_compact",
            Self::PostCompact => "post_compact",
            Self::Stop => "stop",
            Self::PreModelRequest => "pre_model_request",
            Self::PostModelRequest => "post_model_request",
            Self::Interrupt => "interrupt",
            Self::SubagentStart => "subagent_start",
            Self::SubagentStop => "subagent_stop",
        }
    }

    /// 事件中文描述（管理视图固定文案）。
    pub const fn description_zh(self) -> &'static str {
        match self {
            Self::SessionStart => "会话开始或恢复时触发，可注入隐藏上下文。",
            Self::SessionEnd => "会话结束时通知（同步，1 秒上限）。",
            Self::UserPromptSubmit => "用户提交提示词后、技能与模板展开前触发。",
            Self::PreToolUse => "工具执行前、权限确认前触发，可阻断或改写输入。",
            Self::PermissionRequest => "需要用户审批前触发，可自动允许或拒绝。",
            Self::PostToolUse => "工具执行完成后触发，可替换或追加结果。",
            Self::PreCompact => "上下文压缩前触发，可取消压缩。",
            Self::PostCompact => "上下文压缩完成后通知。",
            Self::Stop => "代理即将结束回合前触发，可要求继续。",
            Self::PreModelRequest => "每次模型请求前触发（仅诊断）。",
            Self::PostModelRequest => "模型响应后触发（诊断，用量信息尽力补齐）。",
            Self::Interrupt => "用户中断后通知（事后触发，不能阻止）。",
            Self::SubagentStart => "子代理启动前触发，可注入隐藏上下文。",
            Self::SubagentStop => "子代理结束前触发，可要求继续。",
        }
    }

    /// 该事件是否使用 matcher（其余事件忽略 matcher）。
    pub const fn supports_matcher(self) -> bool {
        matches!(
            self,
            Self::PreToolUse
                | Self::PermissionRequest
                | Self::PostToolUse
                | Self::SubagentStart
                | Self::SubagentStop
        )
    }

    /// 是否支持 exit 2 / decision:block 阻断或继续。
    pub const fn is_blockable(self) -> bool {
        matches!(
            self,
            Self::PreToolUse
                | Self::PostToolUse
                | Self::UserPromptSubmit
                | Self::PreCompact
                | Self::Stop
                | Self::SubagentStop
        )
    }

    /// exit 0 时是否允许纯文本 stdout 作为 additionalContext。
    pub const fn allows_plain_text(self) -> bool {
        !matches!(
            self,
            Self::PreToolUse
                | Self::PermissionRequest
                | Self::PostToolUse
                | Self::PreCompact
                | Self::Stop
                | Self::SubagentStop
        )
    }

    /// 默认超时（秒）：SessionEnd/Interrupt 为 1 秒，其余 600 秒。
    pub const fn default_timeout_secs(self) -> u64 {
        match self {
            Self::SessionEnd | Self::Interrupt => 1,
            _ => 600,
        }
    }

    /// 最大超时（秒）：仅 SessionEnd/Interrupt 限制为 3 秒。
    pub const fn max_timeout_secs(self) -> Option<u64> {
        match self {
            Self::SessionEnd | Self::Interrupt => Some(3),
            _ => None,
        }
    }
}

/// Hook 来源范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HookScope {
    Global,
    Project,
}

impl HookScope {
    /// 中文来源标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Global => "全局",
            Self::Project => "项目",
        }
    }
}

/// 解析后的单个 command handler。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookHandler {
    pub command: String,
    pub timeout_secs: u64,
    pub async_: bool,
    pub status_message: Option<String>,
    /// 省略时默认 2500；0 表示不限。
    pub additional_context_limit: usize,
    /// `continue`（默认，fail-open）或 `block`（仅同步可阻断事件生效）。
    pub on_failure: String,
}

impl HookHandler {
    /// 是否 fail-closed（仅同步可阻断事件由运行时应用）。
    pub fn blocks_on_failure(&self) -> bool {
        self.on_failure == "block"
    }
}

/// 一个已解析且已计算身份的 hook。
#[derive(Debug, Clone)]
pub struct HookDefinition {
    pub path: PathBuf,
    pub scope: HookScope,
    pub event: HookEvent,
    pub group_index: usize,
    pub handler_index: usize,
    pub matcher_raw: Option<String>,
    pub matcher: Matcher,
    pub handler: HookHandler,
    /// `file:<abs>:<event snake>:<g>:<h>`
    pub key: String,
    /// `sha256:<hex>`
    pub hash: String,
}

/// 一条解析/校验问题。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookIssue {
    pub path: PathBuf,
    pub event: Option<HookEvent>,
    pub severity: HookIssueSeverity,
    pub message: String,
}

impl HookIssue {
    /// 是否错误（否则为 warning）。
    pub fn is_error(&self) -> bool {
        self.severity == HookIssueSeverity::Error
    }
}

/// Issue 级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HookIssueSeverity {
    Warning,
    Error,
}

/// 解析结果：有效 hook + 非阻断 Issues。
#[derive(Debug, Clone, Default)]
pub struct ParsedHooksFile {
    pub path: PathBuf,
    pub description: Option<String>,
    pub hooks: Vec<HookDefinition>,
    pub issues: Vec<HookIssue>,
}

impl ParsedHooksFile {
    fn issue(&mut self, event: Option<HookEvent>, severity: HookIssueSeverity, message: impl Into<String>) {
        self.issues.push(HookIssue { path: self.path.clone(), event, severity, message: message.into() });
    }
}

/// 读取并解析一个 hooks.json；文件不存在返回空结果。
pub fn load_hooks_file(path: &Path, scope: HookScope) -> ParsedHooksFile {
    match fs::read_to_string(path) {
        Ok(text) => parse_hooks_file(path, &text, scope),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            ParsedHooksFile { path: path.to_path_buf(), ..ParsedHooksFile::default() }
        }
        Err(error) => {
            let mut parsed = ParsedHooksFile { path: path.to_path_buf(), ..ParsedHooksFile::default() };
            parsed.issue(None, HookIssueSeverity::Error, format!("无法读取 hooks 文件：{error}"));
            parsed
        }
    }
}

/// 从文本解析 hooks.json。
pub fn parse_hooks_file(path: &Path, text: &str, scope: HookScope) -> ParsedHooksFile {
    let mut parsed = ParsedHooksFile { path: path.to_path_buf(), ..ParsedHooksFile::default() };
    let root: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            parsed.issue(None, HookIssueSeverity::Error, format!("hooks.json 不是合法 JSON：{error}"));
            return parsed;
        }
    };
    let Some(root) = root.as_object() else {
        parsed.issue(None, HookIssueSeverity::Error, "hooks.json 顶层必须是对象");
        return parsed;
    };
    warn_unknown_fields(&mut parsed, None, root, &["description", "hooks"]);
    if let Some(description) = root.get("description") {
        if let Some(description) = description.as_str() {
            parsed.description = Some(description.to_owned());
        } else if !description.is_null() {
            parsed.issue(None, HookIssueSeverity::Warning, "description 必须是字符串，已忽略");
        }
    }
    let Some(hooks_value) = root.get("hooks") else {
        parsed.issue(None, HookIssueSeverity::Error, "缺少 hooks 对象");
        return parsed;
    };
    let Some(hooks_map) = hooks_value.as_object() else {
        parsed.issue(None, HookIssueSeverity::Error, "hooks 必须是对象");
        return parsed;
    };

    for (event_name, groups_value) in hooks_map {
        let Some(event) = HookEvent::from_codex_name(event_name) else {
            parsed.issue(None, HookIssueSeverity::Warning, format!("未知 Hook 事件「{event_name}」，已忽略"));
            continue;
        };
        let Some(groups) = groups_value.as_array() else {
            parsed.issue(Some(event), HookIssueSeverity::Error, format!("事件 {event_name} 的值必须是数组"));
            continue;
        };
        for (group_index, group_value) in groups.iter().enumerate() {
            let Some(group) = group_value.as_object() else {
                parsed.issue(
                    Some(event),
                    HookIssueSeverity::Error,
                    format!("{event_name}[{group_index}] 必须是对象"),
                );
                continue;
            };
            warn_unknown_fields(&mut parsed, Some(event), group, &["matcher", "hooks"]);
            let matcher_raw = match group.get("matcher") {
                None | Some(Value::Null) => None,
                Some(Value::String(text)) => Some(text.clone()),
                Some(_) => {
                    parsed.issue(
                        Some(event),
                        HookIssueSeverity::Warning,
                        format!("{event_name}[{group_index}].matcher 必须是字符串，已按全匹配处理"),
                    );
                    None
                }
            };
            let matcher = if event.supports_matcher() {
                match Matcher::parse(matcher_raw.as_deref()) {
                    Ok(matcher) => matcher,
                    Err(error) => {
                        parsed.issue(
                            Some(event),
                            HookIssueSeverity::Error,
                            format!("{event_name}[{group_index}].matcher 无效：{error}"),
                        );
                        continue;
                    }
                }
            } else {
                Matcher::All
            };
            let Some(handlers) = group.get("hooks").and_then(Value::as_array) else {
                parsed.issue(
                    Some(event),
                    HookIssueSeverity::Error,
                    format!("{event_name}[{group_index}] 缺少 hooks 数组"),
                );
                continue;
            };
            for (handler_index, handler_value) in handlers.iter().enumerate() {
                let Some(handler_obj) = handler_value.as_object() else {
                    parsed.issue(
                        Some(event),
                        HookIssueSeverity::Error,
                        format!("{event_name}[{group_index}].hooks[{handler_index}] 必须是对象"),
                    );
                    continue;
                };
                if let Some(handler) =
                    parse_handler(&mut parsed, event, group_index, handler_index, handler_obj)
                {
                    let key = handler_key(path, event, group_index, handler_index);
                    let hash = hash_handler_definition(event, &matcher, &handler);
                    parsed.hooks.push(HookDefinition {
                        path: path.to_path_buf(),
                        scope,
                        event,
                        group_index,
                        handler_index,
                        matcher_raw: matcher_raw.clone(),
                        matcher: matcher.clone(),
                        handler,
                        key,
                        hash,
                    });
                }
            }
        }
    }
    parsed
}

fn parse_handler(
    parsed: &mut ParsedHooksFile,
    event: HookEvent,
    group_index: usize,
    handler_index: usize,
    object: &Map<String, Value>,
) -> Option<HookHandler> {
    let where_ = format!("{}[{group_index}].hooks[{handler_index}]", event.codex_name());
    warn_unknown_fields(
        parsed,
        Some(event),
        object,
        &[
            "type",
            "command",
            "commandWindows",
            "timeout",
            "async",
            "statusMessage",
            "additionalContextLimit",
            "onFailure",
        ],
    );
    match object.get("type") {
        Some(Value::String(kind)) if kind == "command" => {}
        Some(Value::String(kind)) => {
            parsed.issue(
                Some(event),
                HookIssueSeverity::Error,
                format!("{where_}.type 不支持「{kind}」，仅支持 command"),
            );
            return None;
        }
        _ => {
            parsed.issue(Some(event), HookIssueSeverity::Error, format!("{where_}.type 必须为 command"));
            return None;
        }
    }
    let command = match (object.get("command"), object.get("commandWindows")) {
        (Some(Value::String(command)), _) if !command.trim().is_empty() => command.clone(),
        (_, Some(Value::String(command))) if !command.trim().is_empty() => command.clone(),
        (Some(Value::String(_)), Some(Value::String(_))) => {
            parsed.issue(Some(event), HookIssueSeverity::Error, format!("{where_}.command 为空"));
            return None;
        }
        _ => {
            parsed.issue(Some(event), HookIssueSeverity::Error, format!("{where_}.command 缺失或为空"));
            return None;
        }
    };
    let mut timeout_secs = event.default_timeout_secs();
    match object.get("timeout") {
        None | Some(Value::Null) => {}
        Some(value) => match value.as_u64() {
            Some(0) => {
                parsed.issue(
                    Some(event),
                    HookIssueSeverity::Warning,
                    format!("{where_}.timeout 为 0，已使用默认值 {timeout_secs}"),
                );
            }
            Some(mut seconds) => {
                if let Some(max) = event.max_timeout_secs() {
                    if seconds > max {
                        parsed.issue(
                            Some(event),
                            HookIssueSeverity::Warning,
                            format!("{where_}.timeout={seconds} 超过上限 {max} 秒，已限制为 {max} 秒"),
                        );
                        seconds = max;
                    }
                }
                timeout_secs = seconds;
            }
            None => {
                parsed.issue(
                    Some(event),
                    HookIssueSeverity::Warning,
                    format!("{where_}.timeout 必须是非负整数，已使用默认值"),
                );
            }
        },
    }
    let async_ = match object.get("async") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            parsed.issue(
                Some(event),
                HookIssueSeverity::Warning,
                format!("{where_}.async 必须是布尔值，已按 false 处理"),
            );
            false
        }
    };
    let status_message = match object.get("statusMessage") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if !value.trim().is_empty() => Some(value.clone()),
        Some(Value::String(_)) => None,
        Some(_) => {
            parsed.issue(
                Some(event),
                HookIssueSeverity::Warning,
                format!("{where_}.statusMessage 必须是字符串，已忽略"),
            );
            None
        }
    };
    let additional_context_limit = match object.get("additionalContextLimit") {
        None | Some(Value::Null) => DEFAULT_ADDITIONAL_CONTEXT_TOKENS,
        Some(value) => match value.as_u64() {
            Some(0) => 0,
            Some(limit) => usize::try_from(limit).unwrap_or(usize::MAX),
            None => {
                parsed.issue(
                    Some(event),
                    HookIssueSeverity::Warning,
                    format!("{where_}.additionalContextLimit 必须是非负整数，已使用默认值"),
                );
                DEFAULT_ADDITIONAL_CONTEXT_TOKENS
            }
        },
    };
    let on_failure = match object.get("onFailure") {
        None | Some(Value::Null) => "continue".to_owned(),
        Some(Value::String(value)) if value == "continue" || value == "block" => value.clone(),
        Some(_) => {
            parsed.issue(
                Some(event),
                HookIssueSeverity::Warning,
                format!("{where_}.onFailure 只能是 continue 或 block，已按 continue 处理"),
            );
            "continue".to_owned()
        }
    };
    Some(HookHandler { command, timeout_secs, async_, status_message, additional_context_limit, on_failure })
}

fn warn_unknown_fields(
    parsed: &mut ParsedHooksFile,
    event: Option<HookEvent>,
    object: &Map<String, Value>,
    known: &[&str],
) {
    let known: BTreeSet<&str> = known.iter().copied().collect();
    for key in object.keys() {
        if !known.contains(key.as_str()) {
            parsed.issue(event, HookIssueSeverity::Warning, format!("未知字段「{key}」，已忽略"));
        }
    }
}
