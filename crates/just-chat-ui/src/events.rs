//! 对话体验相关纯 UI 类型与视图事件（由宿主/JA-31 监听并接线真实后端）。

/// 附件类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttachmentKind {
    /// 普通文件。
    File,
    /// 图片。
    Image,
}

impl AttachmentKind {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::File => "文件",
            Self::Image => "图片",
        }
    }
}

/// 用户通过原生 picker 选择后交给 ChatView 的附件（绝对路径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatAttachment {
    /// 绝对路径。
    pub path: String,
    /// 类型。
    pub kind: AttachmentKind,
}

impl ChatAttachment {
    /// 构造附件。
    pub fn new(path: impl Into<String>, kind: AttachmentKind) -> Self {
        Self { path: path.into(), kind }
    }

    /// 展示名（路径最后一段；没有则原样返回）。
    pub fn display_name(&self) -> String {
        let trimmed = self.path.trim_end_matches(['/', '\\']);
        trimmed.rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or(&self.path).to_owned()
    }
}

/// `+` 更多菜单条目。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlusMenuAction {
    /// 添加文件。
    AddFile,
    /// 添加图片。
    AddImage,
    /// 提示词润色。
    Polish,
    /// 全屏输入 / 还原。
    ToggleFullscreen,
    /// 打开提示词 / Agent 预设菜单。
    OpenPromptPresets,
}

impl PlusMenuAction {
    /// 全部条目（固定顺序）。
    pub const ALL: [Self; 5] =
        [Self::AddFile, Self::AddImage, Self::Polish, Self::ToggleFullscreen, Self::OpenPromptPresets];

    /// 中文标签；全屏条目依当前状态显示“全屏输入”/“还原输入”。
    pub fn label_zh(self, composer_fullscreen: bool) -> &'static str {
        match self {
            Self::AddFile => "添加文件",
            Self::AddImage => "添加图片",
            Self::Polish => "润色输入",
            Self::ToggleFullscreen => {
                if composer_fullscreen {
                    "还原输入"
                } else {
                    "全屏输入"
                }
            }
            Self::OpenPromptPresets => "提示词 / Agent 预设",
        }
    }
}

/// 目标阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GoalPhaseUi {
    /// 进行中。
    Active,
    /// 已暂停。
    Paused,
    /// 阻塞。
    Blocked,
    /// 已完成。
    Complete,
}

impl GoalPhaseUi {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Active => "进行中",
            Self::Paused => "已暂停",
            Self::Blocked => "阻塞",
            Self::Complete => "已完成",
        }
    }
}

/// 目标条上的动作（只作为事件发出，由宿主/JA-31 调后端并回写状态）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalActionUi {
    /// 暂停。
    Pause,
    /// 继续。
    Resume,
    /// 编辑目标文本。
    Edit(String),
    /// 清空目标。
    Clear,
    /// 新建目标。
    Create(String),
}

impl GoalActionUi {
    /// 中文动作名。
    pub fn label_zh(&self) -> &'static str {
        match self {
            Self::Pause => "暂停",
            Self::Resume => "继续",
            Self::Edit(_) => "编辑",
            Self::Clear => "清空",
            Self::Create(_) => "创建目标",
        }
    }
}

/// 输入区上方目标条的 UI 状态（由宿主通过 `with_goal` / `set_goal` 传入）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalUiState {
    /// 目标文本。
    pub text: String,
    /// 阶段。
    pub phase: GoalPhaseUi,
    /// 已用轮次。
    pub used_rounds: u32,
    /// 最大轮次（0 表示未知/不显示上限）。
    pub max_rounds: u32,
    /// 阻塞/失败说明。
    pub error: Option<String>,
}

impl GoalUiState {
    /// 构造目标状态。
    pub fn new(text: impl Into<String>, phase: GoalPhaseUi, used_rounds: u32, max_rounds: u32) -> Self {
        Self { text: text.into(), phase, used_rounds, max_rounds, error: None }
    }

    /// 附带错误/阻塞说明。
    pub fn with_error(mut self, error: impl Into<String>) -> Self {
        self.error = Some(error.into());
        self
    }

    /// 轮次进度文本（`已用/最大`；最大为 0 时只显示已用）。
    pub fn rounds_label(&self) -> String {
        if self.max_rounds == 0 {
            format!("轮次 {}/{}", self.used_rounds, "—")
        } else {
            format!("轮次 {}/{}", self.used_rounds, self.max_rounds)
        }
    }
}

/// 回退模式（宿主决定确认方式；按钮默认发 `None` 让宿主选择）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RewindModeUi {
    /// 只回退对话分支。
    Conversation,
    /// 同时回退文件检查点。
    Checkpoint,
}

/// 已回退、但当前未加载的轮次（暗刻度）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindGhostRound {
    /// 原始轮次序号（0 起）。
    pub round_index: u32,
    /// 该轮用户消息条目 id。
    pub entry_id: String,
    /// 该轮步数（用于刻度长度）。
    pub step_count: u32,
}

/// 由宿主传入的回退状态。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RewindStateView {
    /// 仍在 entries 中但已回退的条目 id（暗色显示）。
    pub reverted_entry_ids: Vec<String>,
    /// 已回退且未加载的轮次（在 rail 上保留暗刻度）。
    pub ghost_rounds: Vec<RewindGhostRound>,
}

/// 左侧回退导航的轮次刻度。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundTick {
    /// 轮次序号（0 起）。
    pub round_index: u32,
    /// 该轮用户消息条目 id（也作为定位键）。
    pub entry_id: String,
    /// 该轮步数（轮内非用户条目数量）。
    pub step_count: u32,
    /// 该轮内容是否已加载/可达。
    pub reached: bool,
    /// 是否已回退（暗刻度、未加载）。
    pub reverted: bool,
}

/// 提示词润色状态。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PolishState {
    /// 空闲。
    #[default]
    Idle,
    /// 已发出 RequestPolish，等待宿主调用 `apply_polish_result`。
    InFlight {
        /// 发出请求时的草稿（成功后用于撤销）。
        draft: String,
    },
    /// 润色失败；原草稿保留。
    Failed {
        /// 可读错误。
        message: String,
    },
}

impl PolishState {
    /// 是否润色中。
    pub fn is_in_flight(&self) -> bool {
        matches!(self, Self::InFlight { .. })
    }
}

/// `apply_polish_result` 的结果指示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolishApply {
    /// 成功：把输入框内容替换为 `after`。
    Replaced {
        /// 润色前草稿（已存入撤销槽）。
        before: String,
        /// 润色后文本。
        after: String,
    },
    /// 失败：错误已写入 `error_banner`，原草稿保留。
    Failed(String),
    /// 当前没有进行中的润色请求（已忽略）。
    Ignored,
}

/// 模型菜单里的单个模型行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelMenuItem {
    /// 模型引用（`None` = 默认模型）。
    pub model_ref: Option<String>,
    /// 展示名。
    pub label: String,
    /// provider id（默认模型为 `None`）。
    pub provider_id: Option<String>,
    /// 上游模型 id。
    pub model_id: Option<String>,
    /// 是否收藏。
    pub favorite: bool,
    /// 是否当前选择。
    pub selected: bool,
}

/// 模型菜单分组（按 provider）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelMenuSection {
    /// provider id（`None` 表示“默认”分组）。
    pub provider_id: Option<String>,
    /// 分组标题。
    pub title: String,
    /// 该分组下的模型行。
    pub items: Vec<ModelMenuItem>,
}

/// 推理强度滑条的一个档位。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThinkingLevelView {
    /// 档位值（`None` = 默认）。
    pub value: Option<String>,
    /// 中文标签。
    pub label: String,
    /// 是否当前档位。
    pub selected: bool,
}

/// 对话体验相关的视图事件。宿主可 `cx.subscribe(&chat_view, ...)` 监听。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatViewEvent {
    /// 请求宿主打开原生文件/图片选择器；选完后调用 `ChatView::add_attachments`。
    RequestPickFiles {
        /// 文件或图片。
        kind: AttachmentKind,
    },
    /// 请求润色当前草稿；宿主完成后调用 `ChatView::apply_polish_result(Ok(polished))`。
    RequestPolish {
        /// 当前草稿。
        draft: String,
    },
    /// 收藏/取消收藏模型（宿主持久化到偏好，并通过 `set_preferences` 回传）。
    ToggleFavoriteModel {
        /// `ModelSpec.id`。
        model_ref: String,
    },
    /// 发送模式切换（引导/排队）。
    SendModeChanged {
        /// 新模式的 UI 枚举。
        mode: SendModeUi,
    },
    /// 目标条动作。
    GoalAction {
        /// 对话 id。
        conversation_id: String,
        /// 动作。
        action: GoalActionUi,
    },
    /// 点击了左侧回退刻度。回退轮次（reverted）可借此让宿主重新加载。
    RoundSelected {
        /// 轮次序号。
        round_index: u32,
        /// 该轮用户消息条目 id。
        entry_id: String,
        /// 是否已回退的暗刻度。
        reverted: bool,
    },
    /// 用户消息上的“回退到此消息”。模式由宿主决定/确认。
    RequestRewind {
        /// 用户消息条目 id。
        entry_id: String,
        /// 回退模式（默认 `None`，由宿主决定）。
        mode: Option<RewindModeUi>,
    },
    /// 助手消息脚下的“创建分支”：以当前会话为源分叉出一个新会话。
    CreateBranch {
        /// 触发分支的助手消息条目 id（用于区分点击来源）。
        entry_id: String,
    },
    /// 模型菜单底部“管理模型”：宿主打开设置中心的模型与提供商页。
    OpenModelSettings,
    /// 上下文容量面板切换“自动压缩”。
    SetAutoCompaction {
        /// 是否开启自动压缩。
        enabled: bool,
    },
    /// `/hooks`：宿主打开 Hooks 管理视图（设置→Hooks 与扩展；与 /hooks 共用）。
    OpenHooksManager,
    /// 打开设置→环境（缺失 PowerShell 7 阻止发送时的快捷入口）。
    OpenEnvironmentSettings,
    /// Composer @ 查询：请求宿主在后台用当前会话工作区索引返回候选。
    RequestFileCandidates {
        /// 递增请求 id（回填时校验，丢弃过期结果）。
        request_id: u64,
        /// @ 触发后的查询文本（可为空或含 /）。
        query: String,
    },
    /// 宿主命令（已知斜杠命令，不发给模型）。
    HostCommand {
        /// 交给 app 执行的动作。
        command: ChatViewHostCommand,
    },
    /// 压缩成功，宿主应刷新上下文/工作台等派生数据。
    ConversationCompacted,
}

/// 由 ChatView 路由给 app 的宿主动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChatViewHostCommand {
    /// 导出 Markdown（复制到剪贴板）。
    ExportMarkdown,
    /// 下载 JSONL 会话日志。
    ExportSessionLog,
    /// 打开重启会话进程确认模态。
    RestartSession,
    /// 打开设置。
    OpenSettings,
    /// 打开 Hooks 与扩展管理（分支内先打开设置；合并时由 01 视图接）。
    OpenSettingsHooks,
}

use crate::preferences::SendModeUi;
