//! 权限预设的工具请求纯函数评估与路径越界判定（不触发任何工具，不访问文件系统）。
//!
//! 策略表：
//!
//! | 预设 | 读取 | 工作区内写入 | 工作区外写入 | 执行命令/联网/其他 |
//! |---|---|---|---|---|
//! | `ReadOnly` | Allow | Deny | Deny | Ask |
//! | `WorkspaceWrite` | Allow | Ask | Deny | Ask |
//! | `FullAccess` | Allow | Allow | Allow | Allow |
//!
//! 路径判定是词法级（不解析符号链接、不访问磁盘）：Windows 盘符与 UNC 根、`.`/`..`、
//! 相对路径按工作区根解析，盘符与组件按 Windows 习惯不区分大小写。为避免 Win32 归一化绕过：
//! 没有盘符的单前导 `/` 或 `\` 路径一律视为无法确定盘符（工作区外）；除精确的 `.`/`..` 外，
//! 任何以点或空格结尾的组件（如 `.. `、`.. .`、`... `、`name.`）一律拒绝（工作区外）。

use just_contracts::{ApprovalDecision, PermissionPreset, ServiceResult};
use serde::{Deserialize, Serialize};

use crate::keys;
use crate::service::{trimmed_non_empty, SettingsService};

/// 工具类别。调用方把具体工具名归类后交给 [evaluate_tool_request]；本 crate 不执行工具。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    /// 读取文件、列目录、搜索等只读查询。
    Read,
    /// 新建或覆盖写入文件。
    Write,
    /// 编辑、补丁、重命名等修改文件的写入。
    Edit,
    /// 删除文件或目录的写入。
    Delete,
    /// 运行 shell / 命令等可能产生副作用的操作。
    Execute,
    /// 网络访问（抓取网页、调用远程接口）。
    Network,
    /// 其他或无法归类的工具。
    Other,
}

impl ToolKind {
    /// 所有工具类别（用于 UI 枚举与测试）。
    pub const ALL: [Self; 7] =
        [Self::Read, Self::Write, Self::Edit, Self::Delete, Self::Execute, Self::Network, Self::Other];

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Read => "读取",
            Self::Write => "写入",
            Self::Edit => "编辑",
            Self::Delete => "删除",
            Self::Execute => "执行命令",
            Self::Network => "网络访问",
            Self::Other => "其他工具",
        }
    }

    /// 是否属于文件写入类工具（Write / Edit / Delete）。
    pub const fn is_file_write(self) -> bool {
        matches!(self, Self::Write | Self::Edit | Self::Delete)
    }

    /// 按常见工具名做最佳努力归类（大小写不敏感，忽略命名空间前缀）。
    ///
    /// 这是给调用方的便捷函数；知道确切语义时应直接传 [ToolKind]。未知名称归为 [ToolKind::Other]
    /// （受限模式下会要求审批，不会被静默放行）。
    pub fn from_tool_name(name: &str) -> Self {
        let lower = name.trim().to_ascii_lowercase();
        let bare = lower.rsplit(['.', ':', '/']).next().unwrap_or(lower.as_str());
        match bare {
            "read" | "read_file" | "ls" | "list" | "list_dir" | "grep" | "find" | "glob" | "search"
            | "view" | "cat" | "stat" => Self::Read,
            "write" | "write_file" | "create" | "create_file" | "save" | "save_file" => Self::Write,
            "edit" | "edit_file" | "patch" | "apply_patch" | "str_replace" | "replace" | "multiedit"
            | "insert" | "rename" | "move" => Self::Edit,
            "delete" | "delete_file" | "remove" | "rm" | "unlink" => Self::Delete,
            "bash" | "shell" | "sh" | "powershell" | "pwsh" | "exec" | "execute" | "run" | "run_command"
            | "terminal" => Self::Execute,
            "fetch" | "http" | "https" | "web_fetch" | "web_search" | "curl" | "network" => Self::Network,
            _ => Self::Other,
        }
    }
}

/// 工具调用的目标，用来判定文件写入是否位于当前工作区内。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolTarget {
    /// 文件路径目标。`workspace_root` 为空表示当前没有工作区（写入一律视为越界）。
    File {
        /// 目标路径（绝对路径，或相对于 `workspace_root` 的路径）。
        path: String,
        /// 当前工作区根目录；`None` 表示没有工作区。
        workspace_root: Option<String>,
    },
    /// 非文件目标（命令、URL 或其他），仅用于说明。
    Other {
        /// 可读的目标说明（例如命令名）；不参与路径判定。
        description: String,
    },
}

impl ToolTarget {
    /// 构造工作区内的文件目标（是否真的在工作区内由词法路径判定）。
    pub fn workspace_file(path: impl Into<String>, workspace_root: impl Into<String>) -> Self {
        Self::File { path: path.into(), workspace_root: Some(workspace_root.into()) }
    }

    /// 构造没有工作区的文件目标。
    pub fn outside_file(path: impl Into<String>) -> Self {
        Self::File { path: path.into(), workspace_root: None }
    }

    /// 构造非文件目标。
    pub fn other(description: impl Into<String>) -> Self {
        Self::Other { description: description.into() }
    }
}

/// 一次工具请求的完整策略解释；[ToolPolicyDecision::decision] 是纯判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPolicyDecision {
    /// 允许 / 需要审批 / 拒绝。
    pub decision: ApprovalDecision,
    /// 供 UI 与日志使用的中文原因。
    pub reason_zh: String,
    /// 文件目标的路径是否位于工作区内；非文件目标为 `None`。
    pub inside_workspace: Option<bool>,
}

/// 纯函数：按权限预设评估一次工具请求，返回 `Allow` / `Ask` / `Deny`。
///
/// 不会触发工具、不会读写文件，也不含任何审批状态；审批流程见 [crate::ApprovalBroker]。
pub fn evaluate_tool_request(
    preset: PermissionPreset,
    tool: ToolKind,
    target: &ToolTarget,
) -> ApprovalDecision {
    explain_tool_request(preset, tool, target).decision
}

/// 与 [evaluate_tool_request] 相同的判定，同时附带中文原因与路径是否在工作区内。
pub fn explain_tool_request(
    preset: PermissionPreset,
    tool: ToolKind,
    target: &ToolTarget,
) -> ToolPolicyDecision {
    let inside_workspace = match target {
        ToolTarget::File { path, workspace_root } => {
            Some(workspace_root.as_deref().is_some_and(|root| path_is_within_workspace(path, root)))
        }
        ToolTarget::Other { .. } => None,
    };
    let (decision, reason_zh) = match preset {
        PermissionPreset::FullAccess => (ApprovalDecision::Allow, "完全访问：允许全部工具，默认不询问。"),
        PermissionPreset::ReadOnly => match tool {
            ToolKind::Read => (ApprovalDecision::Allow, "只读模式：允许读取与查询。"),
            ToolKind::Write | ToolKind::Edit | ToolKind::Delete => (
                ApprovalDecision::Deny,
                "只读模式禁止写入、修改或删除文件；如需写入请切换为“工作区可写”或“完全访问”。",
            ),
            ToolKind::Execute | ToolKind::Network | ToolKind::Other => {
                (ApprovalDecision::Ask, "只读模式下该操作可能产生副作用，需要你确认。")
            }
        },
        PermissionPreset::WorkspaceWrite => match tool {
            ToolKind::Read => (ApprovalDecision::Allow, "工作区可写：允许读取与查询。"),
            ToolKind::Write | ToolKind::Edit | ToolKind::Delete => {
                if inside_workspace == Some(true) {
                    (ApprovalDecision::Ask, "工作区可写：写入当前工作区需要你确认。")
                } else if matches!(target, ToolTarget::File { .. }) {
                    (ApprovalDecision::Deny, "工作区可写仅允许写入当前工作区；该路径在工作区之外。")
                } else {
                    (ApprovalDecision::Deny, "工作区可写无法确认该写入目标位于当前工作区内。")
                }
            }
            ToolKind::Execute | ToolKind::Network | ToolKind::Other => {
                (ApprovalDecision::Ask, "工作区可写：该操作可能影响工作区之外，需要你确认。")
            }
        },
    };
    ToolPolicyDecision { decision, reason_zh: reason_zh.to_owned(), inside_workspace }
}

/// 纯词法判定：`path` 是否位于 `workspace_root` 之内（含根目录本身）。
///
/// 规则：
/// - 盘符绝对路径（`D:/...`、`\\?\D:\...`）与 UNC 路径（`\\server\share\...`）按自身根解析；
///   相对路径按 `workspace_root` 解析；盘符、UNC 服务器/共享名与路径组件按 Windows 习惯不区分大小写。
/// - `.` 忽略，`..` 回退上一级；绝对路径越过根时停在根。
/// - **没有盘符的单前导 `/` 或 `\` 路径（如 `\work\proj\a`、`/work/proj/a`）无法确定盘符，
///   一律视为不在工作区内**；工作区根自身也是这种写法时同样返回 `false`。
/// - **除精确的 `.` 与 `..` 外，任何以点或空格结尾的组件（`.. `、`.. .`、`... `、`name.`、`name `）
///   一律按无效路径拒绝（返回 `false`）**：Win32 会去掉组件尾部的空格与点，若按普通名字处理可能被
///   归一为 `..` 或与工作区内名称合并，从而绕过前缀检查。
/// - 空/纯空白路径、含 NUL、`C:foo` 这类驱动器相对路径、无法解析的 UNC 路径一律视为不在工作区内。
/// - 不解析符号链接/重解析点；需要防符号链接逃逸时调用方应先做真实路径校验。
pub fn path_is_within_workspace(path: &str, workspace_root: &str) -> bool {
    if path.trim().is_empty() || workspace_root.trim().is_empty() {
        return false;
    }
    let Some(root) = normalize_path(workspace_root, None) else {
        return false;
    };
    let Some(target) = normalize_path(path, Some(&root)) else {
        return false;
    };
    if target.root != root.root || target.components.len() < root.components.len() {
        return false;
    }
    target.components[..root.components.len()] == root.components[..]
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NormalizedPath {
    root: String,
    components: Vec<String>,
}

fn is_sep(c: char) -> bool {
    c == '/' || c == '\\'
}

fn normalize_path(raw: &str, base: Option<&NormalizedPath>) -> Option<NormalizedPath> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let stripped: String;
    let mut s = raw;
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if rest.get(..4).is_some_and(|prefix| prefix.eq_ignore_ascii_case("UNC\\")) {
            stripped = format!(r"\\{}", &rest[4..]);
            s = &stripped;
        } else if rest.len() >= 3 && rest.as_bytes()[1] == b':' && is_sep(rest.as_bytes()[2] as char) {
            s = rest;
        } else {
            return None;
        }
    }
    let mut root = String::new();
    let mut absolute = false;
    let raw_components: Vec<&str>;
    let mut chars = s.chars();
    let first = chars.next()?;
    let second = chars.next();
    if second == Some(':') && first.is_ascii_alphabetic() {
        let third = chars.next();
        if !third.is_some_and(is_sep) {
            // `C:` 或 `C:foo` 是驱动器相对路径，含义依赖进程当前目录，按不在工作区内处理。
            return None;
        }
        absolute = true;
        root = format!("{}:", first.to_ascii_lowercase());
        raw_components = s[3..].split(is_sep).collect();
    } else if s.starts_with("\\\\") || s.starts_with("//") {
        absolute = true;
        let mut parts = s[2..].split(is_sep).filter(|part| !part.is_empty());
        let server = parts.next()?;
        let share = parts.next()?;
        root = format!("//{}/{}", server.to_lowercase(), share.to_lowercase());
        raw_components = parts.collect();
    } else if first == '/' || first == '\\' {
        // 单个前导 `/` 或 `\` 是“当前盘根相对路径”，没有盘符就无法确定它属于哪个卷；
        // 不能把它当成 `/` 根（或与任意盘符的工作区比较），一律按无法确定盘符处理（fail-closed）。
        return None;
    } else {
        raw_components = s.split(is_sep).collect();
    }
    let mut components: Vec<String> = if absolute {
        Vec::new()
    } else if let Some(base) = base {
        root = base.root.clone();
        base.components.clone()
    } else {
        Vec::new()
    };
    for component in raw_components {
        match component {
            "" | "." => {}
            ".." => {
                if let Some(last) = components.last() {
                    if last == ".." {
                        if root.is_empty() {
                            components.push("..".to_owned());
                        }
                    } else {
                        components.pop();
                    }
                } else if root.is_empty() {
                    components.push("..".to_owned());
                }
            }
            other => {
                // Win32 会去掉每个组件尾部的空格与点。除精确的 `.`/`..` 外，任何以点或空格结尾的
                // 组件都可能被 Win32 归一成 `.`/`..` 或另一个名字；这里一律拒绝整条路径（fail-closed）。
                if other.ends_with([' ', '.']) {
                    return None;
                }
                components.push(other.to_lowercase());
            }
        }
    }
    Some(NormalizedPath { root, components })
}

impl SettingsService {
    /// 全局默认权限预设（新会话的默认值）。未设置时返回 [PermissionPreset::default]（`FullAccess`，默认不询问）。
    pub fn default_permission_preset(&self) -> ServiceResult<PermissionPreset> {
        let Some(preset) =
            self.read_json::<PermissionPreset>(keys::KEY_DEFAULT_PERMISSION, "默认权限预设")?
        else {
            return Ok(PermissionPreset::default());
        };
        Ok(preset)
    }

    /// 设置全局默认权限预设（用户动作）。返回保存后的预设。
    ///
    /// 已经存在的对话保留各自的 `ConversationMeta::permission`；降低默认值不会放宽任何会话，
    /// 已有的审批授权也不会因此自动升级。
    pub fn set_default_permission_preset(&self, preset: PermissionPreset) -> ServiceResult<PermissionPreset> {
        self.write_json(keys::KEY_DEFAULT_PERMISSION, &preset, "默认权限预设")?;
        Ok(preset)
    }

    /// 读取某对话当前生效的权限预设（以 `ConversationMeta::permission` 为单一事实源）。
    pub fn effective_permission_for_conversation(
        &self,
        conversation_id: &str,
    ) -> ServiceResult<PermissionPreset> {
        let id = trimmed_non_empty("对话 ID", conversation_id)?;
        Ok(self.store.get_conversation(&id)?.permission)
    }
}
