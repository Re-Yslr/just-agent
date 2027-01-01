//! 原生工具：OpenCode 九工具中除 webfetch 的八个内置/会话工具里，纯本地执行的部分。
//!
//! `skill`、`task`、`todowrite` 需要宿主能力，由会话层装配（定义与描述也在这里统一给出）。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use regex::RegexBuilder;
use serde_json::{Value, json};
use walkdir::WalkDir;

use just_platform_win::{CancellationToken, ExecuteRequest, PwshService};

/// 工具执行模式：只读工具可并行，其余必须串行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolMode {
    ReadOnly,
    Mutating,
}

/// 统一工具定义：系统提示与 API tools 共用这一份。
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub mode: ToolMode,
}

/// 工具执行结果。
#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
    pub metadata: Value,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> Self {
        Self { content: content.into(), is_error: false, metadata: Value::Null }
    }

    pub fn error(content: impl Into<String>) -> Self {
        Self { content: content.into(), is_error: true, metadata: Value::Null }
    }

    pub fn with_metadata(mut self, metadata: Value) -> Self {
        self.metadata = metadata;
        self
    }
}

const MAX_READ_BYTES: u64 = 512 * 1024;
const MAX_GREP_MATCHES: usize = 200;
const MAX_GLOB_RESULTS: usize = 100;
const MAX_LINE_CHARS: usize = 2000;
const IGNORED_DIRS: [&str; 12] = [
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    "coverage",
    ".next",
    ".venv",
    "__pycache__",
    ".idea",
    ".vscode",
];

fn ignored_dir(name: &str) -> bool {
    IGNORED_DIRS.iter().any(|ignored| ignored.eq_ignore_ascii_case(name))
}

fn resolve_path(cwd: &Path, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("path 不能为空".to_owned());
    }
    let path = Path::new(trimmed);
    let joined = if path.is_absolute() { path.to_path_buf() } else { cwd.join(path) };
    Ok(normalize_path(&joined))
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn display_path(cwd: &Path, path: &Path) -> String {
    path.strip_prefix(cwd).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str("…（已截断）");
    out
}

/// 六个纯本地内置工具（read/write/edit/bash/glob/grep）。
pub fn builtin_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "read".to_owned(),
            description: "Read a file from disk with line numbers. Prefer this over shell commands when inspecting code. Relative paths resolve against the workspace root; offset/limit are 1-based lines. Output is capped, and long lines are truncated.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "File path (relative to workspace root or absolute)."},
                    "offset": {"type": "integer", "minimum": 1, "description": "Optional 1-based line to start reading from."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Optional maximum number of lines to read."}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
            mode: ToolMode::ReadOnly,
        },
        ToolSpec {
            name: "write".to_owned(),
            description: "Create a new file or overwrite an existing file with complete content. Parent directories are created automatically. Prefer edit for small changes to existing files. Content is written literally (no newline conversion).".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "File path (relative to workspace root or absolute)."},
                    "content": {"type": "string", "description": "Full content to write."}
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }),
            mode: ToolMode::Mutating,
        },
        ToolSpec {
            name: "edit".to_owned(),
            description: "Edit an existing text file by exact text replacement. Each edits[].oldText must match exactly once in the current file content; edits run in order. Works with CRLF/LF files and preserves the file's line endings and BOM. Read the file first, keep oldText short and unique, and never rewrite a whole file just to change a few lines.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "File path (relative to workspace root or absolute)."},
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "description": "Ordered exact replacements.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "oldText": {"type": "string", "description": "Exact existing text to replace; must be unique in the current content."},
                                "newText": {"type": "string", "description": "Replacement text (may be empty to delete)."}
                            },
                            "required": ["oldText", "newText"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["path", "edits"],
                "additionalProperties": false
            }),
            mode: ToolMode::Mutating,
        },
        ToolSpec {
            name: "bash".to_owned(),
            description: "Run a shell command. On Windows this always runs PowerShell 7 (pwsh) with -NoProfile; missing PowerShell 7 is an error and never falls back to Windows PowerShell 5.1 or Git Bash. Supports workdir and timeout. Use read/edit/write for files; use glob/grep for searching instead of shell pipelines. Output is truncated when large; do not run interactive commands.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "PowerShell 7 command to execute."},
                    "workdir": {"type": "string", "description": "Optional working directory (relative to workspace root or absolute)."},
                    "timeout": {"type": "integer", "minimum": 1, "maximum": 600, "description": "Optional timeout in seconds (default 120, max 600)."},
                    "description": {"type": "string", "description": "Short description of what this command does (for display only)."}
                },
                "required": ["command"],
                "additionalProperties": false
            }),
            mode: ToolMode::Mutating,
        },
        ToolSpec {
            name: "glob".to_owned(),
            description: "Find files by name pattern without shell commands. Supports *, **, and ? wildcards; ** matches any depth (for example src/**/*.rs). Skips .git/node_modules/target and hidden directories by default. Results are sorted and capped.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Glob pattern such as **/*.rs or src/**/mod.rs. A pattern without / matches file names at any depth."},
                    "path": {"type": "string", "description": "Optional root directory to search (default workspace root)."}
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
            mode: ToolMode::ReadOnly,
        },
        ToolSpec {
            name: "grep".to_owned(),
            description: "Search file contents with a regular expression. Returns path:line: text, skips binary files and common build/ignored directories, and caps results. Pass include to filter files (glob such as *.rs or src/**/*.md). Prefer this over Select-String pipelines.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Regular expression to search for."},
                    "path": {"type": "string", "description": "Optional file or directory to search (default workspace root)."},
                    "include": {"type": "string", "description": "Optional glob filter for file paths or names."}
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
            mode: ToolMode::ReadOnly,
        },
    ]
}

/// `skill` 工具定义（执行在会话层完成）。
pub fn skill_spec() -> ToolSpec {
    ToolSpec {
        name: "skill".to_owned(),
        description: "Load a skill's full instructions by name when the task matches its description. Available skills are listed in the system prompt. Returns the SKILL.md content and its base directory; call it before following skill-specific steps.".to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "Exact skill name from the available skills list."}
            },
            "required": ["name"],
            "additionalProperties": false
        }),
        mode: ToolMode::ReadOnly,
    }
}

/// `task` 工具定义（派生子代理；执行在会话层完成）。
pub fn task_spec() -> ToolSpec {
    ToolSpec {
        name: "task".to_owned(),
        description: "Delegate a well-scoped subtask to a background subagent with its own conversation. Use for independent research or implementation that can run in parallel, not for trivial work or when you need the result immediately in the same reasoning step. The call returns an agent id; collect results with wait_agent and manage with send_message/interrupt_agent.".to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "description": {"type": "string", "description": "Short (3-8 word) task description shown to the user."},
                "prompt": {"type": "string", "description": "Complete self-contained instructions for the subagent, including context, constraints, and what to report back."},
                "subagent_type": {"type": "string", "description": "Optional subagent role; omit for the default general subagent."}
            },
            "required": ["description", "prompt"],
            "additionalProperties": false
        }),
        mode: ToolMode::Mutating,
    }
}

/// `todowrite` 工具定义（写入会话待办；与任务时间线共用存储）。
pub fn todowrite_spec() -> ToolSpec {
    ToolSpec {
        name: "todowrite".to_owned(),
        description: "Replace the conversation's simple todo list. Use for multi-step work (usually 3+ steps). Keep exactly one item in_progress while working, mark completed only after verification, and do not use it for single-step tasks. This is a flat view over the Just task timeline; timeline tools manage the same store, so do not duplicate the same task in both.".to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "todos": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "content": {"type": "string", "description": "What needs to be done."},
                            "status": {"type": "string", "enum": ["pending", "in_progress", "completed", "cancelled"]},
                            "priority": {"type": "string", "enum": ["high", "medium", "low"], "description": "Optional priority."}
                        },
                        "required": ["content", "status"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["todos"],
            "additionalProperties": false
        }),
        mode: ToolMode::Mutating,
    }
}

/// Just 专属的 9 个工具（4 个子代理管理 + 5 个任务时间线），与原生工具共用同一注册表。
pub fn just_tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "list_agents".to_owned(),
            description: "List the subagents spawned by the current conversation, with id, name, description, status, depth and parent id. Use it to discover agents before send_message, wait_agent or interrupt_agent.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            mode: ToolMode::ReadOnly,
        },
        ToolSpec {
            name: "send_message".to_owned(),
            description: "Send a follow-up message to an existing subagent by id or name. Use it to steer or add context to a running or finished subagent; returns a message id and delivery status.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "description": "Target subagent id or name."},
                    "message": {"type": "string", "description": "Message to deliver to the subagent."}
                },
                "required": ["agent", "message"],
                "additionalProperties": false
            }),
            mode: ToolMode::Mutating,
        },
        ToolSpec {
            name: "wait_agent".to_owned(),
            description: "Wait until one of the current conversation's subagents finishes, fails, or the optional timeout_ms elapses. Returns {timedOut, notifications[]} with each notification's agent_id, name, status and result_text. Prefer doing useful work and waiting once at the end, not polling after every spawn.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "timeout_ms": {"type": "integer", "minimum": 0, "description": "Optional maximum wait in milliseconds; omit to wait until the next completion notification."}
                },
                "additionalProperties": false
            }),
            mode: ToolMode::Mutating,
        },
        ToolSpec {
            name: "interrupt_agent".to_owned(),
            description: "Interrupt a running subagent by id or name. Use it when its work is no longer needed or is going in the wrong direction; returns {accepted:true} once the interrupt is delivered.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "description": "Target subagent id or name."}
                },
                "required": ["agent"],
                "additionalProperties": false
            }),
            mode: ToolMode::Mutating,
        },
        ToolSpec {
            name: "timeline_tree".to_owned(),
            description: "Start a new task timeline tree or select an existing tree as the conversation's active tree. Use action=start with title (1-120 chars) and optional description; use action=select with an existing tree id. Returns the active tree id and the list of trees.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["start", "select"], "description": "start creates a new tree; select switches to an existing tree."},
                    "title": {"type": "string", "description": "Required for action=start; 1-120 characters."},
                    "description": {"type": "string", "description": "Optional tree description."},
                    "id": {"type": "string", "description": "Required for action=select; existing tree id. Do not pass for start."}
                },
                "required": ["action"],
                "additionalProperties": false
            }),
            mode: ToolMode::Mutating,
        },
        ToolSpec {
            name: "timeline_tasks".to_owned(),
            description: "Create or patch tasks in the active (or specified tree) task timeline in one call. Each tasks[] item needs id; new ids need title. Existing ids only patch provided fields. Supported fields: parent, title, description, status(pending|active|paused|blocked|done|retired), done([completed,total]), weight(>0), note, details, subtree(bool, patch only). Returns tree, progress, priorities and receipt.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "tree": {"type": "string", "description": "Optional tree id; defaults to the active tree."},
                    "tasks": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string", "description": "Task id (max 80 chars); also the patch key."},
                                "parent": {"type": ["string", "null"], "description": "Parent task id, or null to move to root."},
                                "title": {"type": "string", "description": "1-120 chars; required for new tasks."},
                                "description": {"type": "string", "description": "Up to 320 chars."},
                                "status": {"type": "string", "enum": ["pending", "active", "paused", "blocked", "done", "retired"]},
                                "done": {"type": "array", "prefixItems": [{"type": "integer", "minimum": 0}, {"type": "integer", "minimum": 0}], "minItems": 2, "maxItems": 2, "description": "[completed,total]."},
                                "weight": {"type": "number", "exclusiveMinimum": 0},
                                "note": {"type": "string", "description": "Short current-state note."},
                                "details": {"type": "string", "description": "Longer details for the task."},
                                "subtree": {"type": "boolean", "description": "Patch only: also apply selected fields to descendants."}
                            },
                            "required": ["id"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["tasks"],
                "additionalProperties": false
            }),
            mode: ToolMode::Mutating,
        },
        ToolSpec {
            name: "timeline_pull".to_owned(),
            description: "Read the next batch of actionable tasks (pending/active/blocked) from the active tree, ordered by priority and blocked state. Options: tree (default active), limit(1-500). Call it before deciding what to work on next and before a final answer to make sure nothing is left open.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "tree": {"type": "string", "description": "Optional tree id; defaults to the active tree."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum number of tasks to return."}
                },
                "additionalProperties": false
            }),
            mode: ToolMode::ReadOnly,
        },
        ToolSpec {
            name: "timeline_read".to_owned(),
            description: "Read detailed timeline information: the tree/tasks, a specific task, a report, an annotation/discussion, or task history. All fields are optional filters; use annotation to inspect a discussion before replying. status accepts unfinished or one of the six task states; limit is 1-50.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "tree": {"type": "string"},
                    "task": {"type": "string", "description": "Task id to inspect."},
                    "report": {"type": "string", "description": "Report id to read."},
                    "annotation": {"type": "string", "description": "Discussion/annotation id to read."},
                    "status": {"type": "string", "description": "unfinished or pending|active|paused|blocked|done|retired."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50}
                },
                "additionalProperties": false
            }),
            mode: ToolMode::ReadOnly,
        },
        ToolSpec {
            name: "timeline_reply".to_owned(),
            description: "Reply to an open timeline discussion/annotation by id with text. Use it after reading the annotation with timeline_read and confirming any affected task updates; returns the reply outcome.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "Annotation/discussion id."},
                    "text": {"type": "string", "description": "Reply text."}
                },
                "required": ["id", "text"],
                "additionalProperties": false
            }),
            mode: ToolMode::Mutating,
        },
    ]
}

/// 执行内置工具（read/write/edit/bash/glob/grep）。未知工具返回 `None`。
pub fn execute_builtin(
    name: &str,
    input: &Value,
    cwd: &Path,
    pwsh: Option<&PwshService>,
    cancel: &Arc<AtomicBool>,
) -> Option<ToolOutput> {
    Some(match name {
        "read" => tool_read(input, cwd),
        "write" => tool_write(input, cwd),
        "edit" => tool_edit(input, cwd),
        "bash" => tool_bash(input, cwd, pwsh, cancel),
        "glob" => tool_glob(input, cwd),
        "grep" => tool_grep(input, cwd),
        _ => return None,
    })
}

fn string_arg<'a>(input: &'a Value, key: &str) -> Result<&'a str, String> {
    input.get(key).and_then(Value::as_str).ok_or_else(|| format!("缺少字符串参数 {key}"))
}

fn tool_read(input: &Value, cwd: &Path) -> ToolOutput {
    let result = (|| -> Result<String, String> {
        let path = resolve_path(cwd, string_arg(input, "path")?)?;
        let meta = fs::metadata(&path).map_err(|err| format!("无法读取 {}：{err}", path.display()))?;
        if !meta.is_file() {
            return Err(format!("{} 不是文件", path.display()));
        }
        if meta.len() > MAX_READ_BYTES {
            return Err(format!(
                "文件过大（{} 字节，上限 {MAX_READ_BYTES}）；请用 grep 或 bash 分段读取",
                meta.len()
            ));
        }
        let bytes = fs::read(&path).map_err(|err| format!("读取失败：{err}"))?;
        if bytes.iter().take(8192).any(|byte| *byte == 0) {
            return Err("文件看起来是二进制文件，无法按文本读取".to_owned());
        }
        let text = String::from_utf8(bytes).map_err(|_| "文件不是有效的 UTF-8 文本".to_owned())?;
        let offset = input.get("offset").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
        let limit = input.get("limit").and_then(Value::as_u64).map(|value| value.max(1) as usize);
        let lines: Vec<&str> = text.lines().collect();
        if lines.is_empty() {
            return Ok(format!("({} 为空文件)", display_path(cwd, &path)));
        }
        if offset > lines.len() {
            return Err(format!("offset {offset} 超出文件行数（共 {} 行）", lines.len()));
        }
        let end = limit.map(|limit| (offset + limit - 1).min(lines.len())).unwrap_or(lines.len());
        let mut out = String::new();
        for (index, line) in lines.iter().enumerate().take(end).skip(offset - 1) {
            let rendered = truncate_chars(line, MAX_LINE_CHARS);
            out.push_str(&format!("{:>6}: {}\n", index + 1, rendered));
        }
        if end < lines.len() || limit.is_some() {
            out.push_str(&format!("(显示第 {offset}-{end} 行，共 {} 行)", lines.len()));
        }
        Ok(out)
    })();
    match result {
        Ok(content) => ToolOutput::ok(content),
        Err(message) => ToolOutput::error(message),
    }
}

fn tool_write(input: &Value, cwd: &Path) -> ToolOutput {
    let result = (|| -> Result<String, String> {
        let path = resolve_path(cwd, string_arg(input, "path")?)?;
        let content = string_arg(input, "content")?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("创建目录失败：{err}"))?;
        }
        let existed = path.exists();
        let temp = path.with_extension(format!(
            "{}just-tmp-{}",
            path.extension().and_then(|ext| ext.to_str()).map(|ext| format!("{ext}.")).unwrap_or_default(),
            std::process::id()
        ));
        fs::write(&temp, content.as_bytes()).map_err(|err| format!("写入临时文件失败：{err}"))?;
        if let Err(err) = fs::rename(&temp, &path) {
            let _ = fs::remove_file(&temp);
            return Err(format!("替换目标文件失败：{err}"));
        }
        Ok(format!(
            "{} {}（{} 字节）",
            if existed { "已覆盖" } else { "已创建" },
            display_path(cwd, &path),
            content.len()
        ))
    })();
    match result {
        Ok(content) => ToolOutput::ok(content),
        Err(message) => ToolOutput::error(message),
    }
}

fn tool_edit(input: &Value, cwd: &Path) -> ToolOutput {
    let result = (|| -> Result<String, String> {
        let path = resolve_path(cwd, string_arg(input, "path")?)?;
        let edits =
            input.get("edits").and_then(Value::as_array).ok_or_else(|| "缺少 edits 数组".to_owned())?;
        if edits.is_empty() {
            return Err("edits 不能为空".to_owned());
        }
        let raw = fs::read_to_string(&path).map_err(|err| format!("读取 {} 失败：{err}", path.display()))?;
        let has_bom = raw.starts_with('\u{feff}');
        let without_bom = if has_bom { &raw[3..] } else { raw.as_str() };
        let crlf_count = without_bom.matches("\r\n").count();
        let lf_count = without_bom.matches('\n').count().saturating_sub(crlf_count);
        let use_crlf = crlf_count > lf_count;
        let mut working = without_bom.replace("\r\n", "\n");
        let original = working.clone();
        let mut applied = 0usize;
        for (index, edit) in edits.iter().enumerate() {
            let old_text = edit
                .get("oldText")
                .or_else(|| edit.get("old_string"))
                .and_then(Value::as_str)
                .ok_or_else(|| format!("edits[{index}] 缺少 oldText"))?;
            let new_text = edit
                .get("newText")
                .or_else(|| edit.get("new_string"))
                .and_then(Value::as_str)
                .ok_or_else(|| format!("edits[{index}] 缺少 newText"))?;
            if old_text.is_empty() {
                return Err(format!("edits[{index}].oldText 不能为空"));
            }
            let needle = old_text.replace("\r\n", "\n");
            let replacement = new_text.replace("\r\n", "\n");
            let count = working.matches(&needle).count();
            if count == 0 {
                return Err(format!("edits[{index}].oldText 在文件中找不到；请先 read 确认精确文本"));
            }
            if count > 1 {
                return Err(format!("edits[{index}].oldText 匹配到 {count} 处，不唯一；请提供更长的上下文"));
            }
            working = working.replacen(&needle, &replacement, 1);
            applied += 1;
        }
        if working == original {
            return Err("编辑没有产生任何变化".to_owned());
        }
        let final_text = if use_crlf { working.replace('\n', "\r\n") } else { working };
        let mut output = String::new();
        if has_bom {
            output.push('\u{feff}');
        }
        output.push_str(&final_text);
        fs::write(&path, output.as_bytes()).map_err(|err| format!("写回失败：{err}"))?;
        Ok(format!("已应用 {applied} 处编辑到 {}", display_path(cwd, &path)))
    })();
    match result {
        Ok(content) => ToolOutput::ok(content),
        Err(message) => ToolOutput::error(message),
    }
}

fn tool_bash(input: &Value, cwd: &Path, pwsh: Option<&PwshService>, cancel: &Arc<AtomicBool>) -> ToolOutput {
    let result = (|| -> Result<ToolOutput, String> {
        let command = string_arg(input, "command")?;
        let Some(pwsh) = pwsh else {
            return Err(
                "PowerShell 7 不可用：bash 工具强制使用 pwsh7，不回退 Windows PowerShell 5.1 或 Git Bash"
                    .to_owned(),
            );
        };
        let workdir = match input.get("workdir").and_then(Value::as_str).filter(|dir| !dir.trim().is_empty())
        {
            Some(dir) => resolve_path(cwd, dir)?,
            None => cwd.to_path_buf(),
        };
        if !workdir.is_dir() {
            return Err(format!("workdir 不存在或不是目录：{}", workdir.display()));
        }
        let timeout_secs = input.get("timeout").and_then(Value::as_u64).unwrap_or(120).clamp(1, 600);
        let token = CancellationToken::new();
        let finished = Arc::new(AtomicBool::new(false));
        let watcher = {
            let token = token.clone();
            let finished = finished.clone();
            let cancel = cancel.clone();
            thread::spawn(move || {
                while !finished.load(Ordering::SeqCst) {
                    if cancel.load(Ordering::SeqCst) {
                        token.cancel();
                        break;
                    }
                    thread::sleep(Duration::from_millis(40));
                }
            })
        };
        let started = Instant::now();
        let request = ExecuteRequest::new(command)
            .with_working_directory(&workdir)
            .with_timeout(Duration::from_secs(timeout_secs))
            .with_cancellation(token)
            .with_max_output_bytes(256 * 1024);
        let result = pwsh.execute(&request);
        finished.store(true, Ordering::SeqCst);
        let _ = watcher.join();
        match result {
            Ok(result) => {
                let mut content = String::new();
                let exit = result.exit_code.map(|code| code.to_string()).unwrap_or_else(|| "无".to_owned());
                content.push_str(&format!(
                    "[exit_code={exit} duration_ms={} {}]\n",
                    result.duration.as_millis(),
                    if result.success() { "ok" } else { "failed" }
                ));
                if !result.stdout.text.is_empty() {
                    content.push_str(&result.stdout.text);
                    if !content.ends_with('\n') {
                        content.push('\n');
                    }
                }
                if !result.stderr.text.is_empty() {
                    content.push_str("[stderr]\n");
                    content.push_str(&result.stderr.text);
                    if !content.ends_with('\n') {
                        content.push('\n');
                    }
                }
                if result.stdout.truncated || result.stderr.truncated {
                    content.push_str("（输出超过上限已截断）\n");
                }
                if content.lines().count() <= 1 {
                    content.push_str("(无输出)\n");
                }
                let is_error = !result.success();
                let _ = started;
                Ok(ToolOutput {
                    content,
                    is_error,
                    metadata: json!({"exit_code": result.exit_code, "duration_ms": result.duration.as_millis()}),
                })
            }
            Err(error) => Err(format!("执行命令失败：{error}")),
        }
    })();
    match result {
        Ok(output) => output,
        Err(message) => ToolOutput::error(message),
    }
}

/// 简单 glob 匹配：支持 `*`、`**`、`?`；按 `/` 分隔的路径段匹配。
fn glob_match_pattern(pattern: &str, text: &str) -> bool {
    let normalized = pattern.replace('\\', "/");
    let pattern: Vec<&str> = normalized.split('/').filter(|part| !part.is_empty()).collect();
    let text: Vec<&str> = text.split('/').filter(|part| !part.is_empty()).collect();
    fn seg_match(pattern: &str, text: &str) -> bool {
        let p: Vec<char> = pattern.chars().collect();
        let t: Vec<char> = text.chars().collect();
        let mut dp = vec![vec![false; t.len() + 1]; p.len() + 1];
        dp[0][0] = true;
        for i in 1..=p.len() {
            if p[i - 1] == '*' {
                dp[i][0] = dp[i - 1][0];
            }
        }
        for i in 1..=p.len() {
            for j in 1..=t.len() {
                dp[i][j] = match p[i - 1] {
                    '*' => dp[i - 1][j] || dp[i][j - 1],
                    '?' => dp[i - 1][j - 1],
                    ch => ch == t[j - 1] && dp[i - 1][j - 1],
                };
            }
        }
        dp[p.len()][t.len()]
    }
    fn paths_match(p: &[&str], t: &[&str]) -> bool {
        if p.is_empty() {
            return t.is_empty();
        }
        if p[0] == "**" {
            if paths_match(&p[1..], t) {
                return true;
            }
            return !t.is_empty() && paths_match(p, &t[1..]);
        }
        if t.is_empty() {
            return false;
        }
        seg_match(p[0], t[0]) && paths_match(&p[1..], &t[1..])
    }
    paths_match(&pattern, &text)
}

fn collect_files(root: &Path, limit: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in WalkDir::new(root).follow_links(false).into_iter().filter_entry(|entry| {
        if entry.depth() == 0 {
            return true;
        }
        let name = entry.file_name().to_string_lossy();
        !ignored_dir(&name) && !(entry.file_type().is_dir() && name.starts_with('.'))
    }) {
        let Ok(entry) = entry else { continue };
        if entry.file_type().is_file() {
            out.push(entry.path().to_path_buf());
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

fn tool_glob(input: &Value, cwd: &Path) -> ToolOutput {
    let result = (|| -> Result<String, String> {
        let pattern = string_arg(input, "pattern")?;
        if pattern.trim().is_empty() {
            return Err("pattern 不能为空".to_owned());
        }
        let root = match input.get("path").and_then(Value::as_str).filter(|path| !path.trim().is_empty()) {
            Some(path) => resolve_path(cwd, path)?,
            None => cwd.to_path_buf(),
        };
        if !root.is_dir() {
            return Err(format!("搜索根目录不存在：{}", root.display()));
        }
        let files = collect_files(&root, 5000);
        let mut matches: Vec<String> = Vec::new();
        for file in files {
            let relative = display_path(&root, &file);
            let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let hit = if pattern.contains('/') {
                glob_match_pattern(pattern, &relative)
            } else {
                glob_match_pattern(pattern, &name) || glob_match_pattern(pattern, &relative)
            };
            if hit {
                matches.push(display_path(cwd, &file));
            }
        }
        matches.sort();
        let total = matches.len();
        matches.truncate(MAX_GLOB_RESULTS);
        if matches.is_empty() {
            return Ok("No files matched".to_owned());
        }
        let mut out = matches.join("\n");
        if total > matches.len() {
            out.push_str(&format!("\n… 共 {total} 个匹配，仅显示前 {} 个", matches.len()));
        }
        Ok(out)
    })();
    match result {
        Ok(content) => ToolOutput::ok(content),
        Err(message) => ToolOutput::error(message),
    }
}

fn tool_grep(input: &Value, cwd: &Path) -> ToolOutput {
    let result = (|| -> Result<String, String> {
        let pattern = string_arg(input, "pattern")?;
        let regex = RegexBuilder::new(pattern)
            .size_limit(4 * 1024 * 1024)
            .build()
            .map_err(|err| format!("正则表达式无效：{err}"))?;
        let root = match input.get("path").and_then(Value::as_str).filter(|path| !path.trim().is_empty()) {
            Some(path) => resolve_path(cwd, path)?,
            None => cwd.to_path_buf(),
        };
        let include = input.get("include").and_then(Value::as_str).filter(|value| !value.trim().is_empty());
        if !root.exists() {
            return Err(format!("搜索路径不存在：{}", root.display()));
        }
        let files: Vec<PathBuf> =
            if root.is_file() { vec![root.clone()] } else { collect_files(&root, 5000) };
        let mut out = String::new();
        let mut matches = 0usize;
        let mut files_with_matches = 0usize;
        for file in files {
            let relative = display_path(&root, &file);
            let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            if let Some(include) = include {
                let included = if include.contains('/') {
                    glob_match_pattern(include, &relative)
                } else {
                    glob_match_pattern(include, &name) || glob_match_pattern(include, &relative)
                };
                if !included {
                    continue;
                }
            }
            let Ok(bytes) = fs::read(&file) else { continue };
            if bytes.iter().take(8192).any(|byte| *byte == 0) {
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            let mut file_matched = false;
            for (line_index, line) in text.lines().enumerate() {
                if regex.is_match(line) {
                    if !file_matched {
                        files_with_matches += 1;
                        file_matched = true;
                    }
                    out.push_str(&format!(
                        "{}:{}: {}\n",
                        display_path(cwd, &file),
                        line_index + 1,
                        truncate_chars(line, 500)
                    ));
                    matches += 1;
                    if matches >= MAX_GREP_MATCHES {
                        out.push_str(&format!("… 已达到 {MAX_GREP_MATCHES} 条上限"));
                        return Ok(out);
                    }
                }
            }
        }
        if matches == 0 {
            return Ok("No matches found".to_owned());
        }
        out.push_str(&format!("({files_with_matches} 个文件，{matches} 处匹配)"));
        Ok(out)
    })();
    match result {
        Ok(content) => ToolOutput::ok(content),
        Err(message) => ToolOutput::error(message),
    }
}

/// 将 base64 工具结果辅助：目前用于未来图片工具，保留统一编码入口。
pub fn base64_encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
