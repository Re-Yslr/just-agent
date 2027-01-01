//! # just-chat-ui
//!
//! Just Agent 主聊天视图（JA-10）：纯 `ChatUiModel` + 基于 GPUI 的 `ChatView` 实体 + 可复用单行 `TextInput`。
//!
//! - 渲染用户气泡、助手流式正文与围栏代码块、折叠思考、工具调用卡（状态/摘要/错误/详情）、
//!   运行状态、空态与错误重试。
//! - 审批/追问以独立卡片显示在 Composer 上方，一次一个；保留输入草稿并在处理完成后归还焦点。
//! - Composer 极简工具栏（`+` 更多菜单、权限、电脑操作、上下文圆环、模型二级菜单含思考滑条、
//!   引导/排队发送模式、附件、润色、全屏输入）；目标条、左侧回退刻度与上下文面板。
//! - 所有颜色/间距来自 just-ui 主题 token，不访问网络、不直接访问 SQLite（通过 `just-session` API）。
//!
//! 公开 API 与挂载方式见 crate README.md。

#![forbid(unsafe_code)]

pub mod composer;
pub mod context;
pub mod events;
pub mod hooks_ui;
pub mod input;
pub mod model;
pub mod preferences;
pub mod view;
pub mod worker;

pub use context::{
    ContextCategoryKind, ContextCategoryView, ContextPanelTab, ContextPrecision, ContextRingView,
    ContextUsageView, RingLevel, format_token_count, ring_svg,
};
pub use events::{
    AttachmentKind, ChatAttachment, ChatViewEvent, ChatViewHostCommand, GoalActionUi, GoalPhaseUi,
    GoalUiState, ModelMenuItem, ModelMenuSection, PlusMenuAction, PolishApply, PolishState, RewindGhostRound,
    RewindModeUi, RewindStateView, RoundTick, ThinkingLevelView,
};
pub use input::{
    EnterAction, TextInput, TextInputEvent, apply_newline_edit, resolve_enter_action, smart_list_newline,
};
pub use model::{
    ChatOptions, ChatUiModel, ComposerMenu, ComposerMode, ContentBlock, advance_stream_cursor,
    code_block_label, friendly_tool_name, parse_code_blocks, thinking_label_zh, tool_status_label_zh,
};
pub use preferences::{ChatPreferences, SendModeUi};
pub use view::ChatView;
pub use worker::{ChatCommand, ChatWorker, ChatWorkerNotice};
