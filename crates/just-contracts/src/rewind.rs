//! JA-30 对话回退（Rewind）的公共数据契约：就地回退到更早的用户消息，可同时恢复工作区文件。
//!
//! 语义对齐本机 `dsh-rewind-plugin`：目标用户消息及其后所有内容在**同一会话**内从模型上下文与
//! 渲染对话撤回；日志只追加遮蔽标记，不删改历史；目标原文返回供输入框回填；不新建侧栏分支。

use serde::{Deserialize, Serialize};

use crate::{Id, Timestamp};

/// 每个会话保留的最近文件检查点数（对齐 DSH：100）。
pub const MAX_REWIND_FILE_CHECKPOINTS: usize = 100;
/// 单个文件检查点内容上限：8 MiB（DSH `maxFileBytes` 默认值）。超过的文件不备份、不恢复并在预览中跳过。
pub const MAX_CHECKPOINT_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// 回退模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RewindMode {
    /// 仅回退对话（模型上下文 + 渲染对话），不动工作区文件。
    Conversation,
    /// 回退对话并恢复文件到目标用户消息发送之前的检查点状态。
    ConversationAndFiles,
}

impl RewindMode {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Conversation => "仅回退对话",
            Self::ConversationAndFiles => "回退对话和文件",
        }
    }

    /// 是否包含文件恢复。
    pub const fn includes_files(self) -> bool {
        matches!(self, Self::ConversationAndFiles)
    }
}

/// 单个文件在恢复时执行的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RewindFileAction {
    /// 写回检查点内容（当前可能被修改或已删除）。
    Restore,
    /// 删除该文件（检查点时不存在，由编辑工具在目标回合或之后创建）。
    Delete,
}

impl RewindFileAction {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Restore => "恢复内容",
            Self::Delete => "删除新建文件",
        }
    }
}

/// 文件预览中的一项变更（路径 + 变更类型/恢复说明）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindFileChange {
    /// 相对工作区根的规范路径（`/` 分隔）。
    pub path: String,
    /// 规范绝对路径（去掉 Windows `\\?\` 前缀；仅供显示/诊断）。
    pub absolute_path: String,
    /// 恢复动作。
    pub action: RewindFileAction,
    /// 检查点时该文件是否存在。
    pub checkpoint_exists: bool,
    /// 当前磁盘上该文件是否存在。
    pub current_exists: bool,
    /// 检查点内容字节数（检查点时不存在为 None）。
    #[serde(default)]
    pub checkpoint_bytes: Option<u64>,
    /// 当前磁盘字节数（当前不存在为 None）。
    #[serde(default)]
    pub current_bytes: Option<u64>,
    /// 中文恢复说明。
    pub description_zh: String,
}

/// 被跳过的文件及原因（越出工作区、符号链接、超大、无工作区、检查点无内容等）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindFileSkip {
    /// 原始或相对路径（尽力而为）。
    pub path: String,
    /// 稳定原因代码：`outside_workspace` / `symlink` / `too_large` / `no_workspace` /
    /// `invalid_path` / `not_a_file` / `no_backup`。
    pub code: String,
    /// 中文原因说明。
    pub reason_zh: String,
}

/// 文件恢复预览（`rewind_preview(..., ConversationAndFiles)` 的 `files` 字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RewindFilePreview {
    /// 是否有可用于该目标用户消息的检查点。
    #[serde(default)]
    pub available: bool,
    /// 对应的检查点 id（若有）。
    #[serde(default)]
    pub checkpoint_id: Option<u64>,
    /// 不可用原因（中文）。
    #[serde(default)]
    pub reason_zh: Option<String>,
    /// 需要恢复/删除的文件清单（只列真正不一致的文件）。
    #[serde(default)]
    pub changes: Vec<RewindFileChange>,
    /// 被跳过的文件。
    #[serde(default)]
    pub skipped: Vec<RewindFileSkip>,
}

/// 单个文件恢复失败。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindFileFailure {
    /// 相对路径。
    pub path: String,
    /// 中文失败原因。
    pub message_zh: String,
}

/// 文件恢复执行报告（单个文件失败不中止整轮恢复）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RewindFileReport {
    /// 是否执行了文件恢复（只在此模式且找到检查点时 true）。
    #[serde(default)]
    pub applied: bool,
    /// 检查点是否可用。
    #[serde(default)]
    pub available: bool,
    /// 未执行/不可用原因（中文）。
    #[serde(default)]
    pub reason_zh: Option<String>,
    /// 已写回（恢复/重建）的路径。
    #[serde(default)]
    pub restored: Vec<String>,
    /// 已删除的路径。
    #[serde(default)]
    pub deleted: Vec<String>,
    /// 与检查点一致无需改动的路径。
    #[serde(default)]
    pub unchanged: Vec<String>,
    /// 被跳过的路径。
    #[serde(default)]
    pub skipped: Vec<RewindFileSkip>,
    /// 失败的路径。
    #[serde(default)]
    pub failed: Vec<RewindFileFailure>,
}

impl RewindFileReport {
    /// 仅回退对话（未请求文件恢复）时使用的空报告。
    pub fn not_requested() -> Self {
        Self { applied: false, available: false, reason_zh: None, ..Self::default() }
    }
}

/// 被回退（隐藏）的一轮：左侧刻度「未加载」标记用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindGhostRound {
    /// 该用户消息在全部用户消息中的 1 起序号（回退后仍保留，不重排）。
    pub round_index: u32,
    /// 被回退的用户条目标识（Just TranscriptEntry id）。
    pub entry_id: String,
    /// 该回合内被隐藏的其它条目数（不含用户条目本身）。
    pub step_count: u32,
}

/// 会话的回退状态（供快照/事件/UI）：已撤回条目与未加载轮次。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindState {
    /// 所有已回退（隐藏）的条目 id（append 顺序）。
    #[serde(default)]
    pub reverted_entry_ids: Vec<String>,
    /// 已回退轮次（按原轮次序号升序）。
    #[serde(default)]
    pub ghost_rounds: Vec<RewindGhostRound>,
    /// 已应用的回退标记数。
    #[serde(default)]
    pub marker_count: u32,
    /// 完整历史（含被撤回内容）是否可读取（本实现恒为 true）。
    #[serde(default)]
    pub full_history_available: bool,
}

impl Default for RewindState {
    fn default() -> Self {
        Self {
            reverted_entry_ids: Vec::new(),
            ghost_rounds: Vec::new(),
            marker_count: 0,
            full_history_available: true,
        }
    }
}

/// 回退预览（只读、无副作用）：UI 先拿预览再确认。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindPreview {
    /// 所属对话。
    pub conversation_id: Id,
    /// 目标用户条目标识。
    pub target_user_entry_id: String,
    /// 目标在全部用户消息中的 1 起序号。
    pub target_round_index: u32,
    /// 目标消息原文（确认后可回填输入框）。
    pub target_text: String,
    /// 请求的模式。
    pub mode: RewindMode,
    /// 将被隐藏的条目 id（目标及之后所有当前可见条目）。
    pub hidden_entry_ids: Vec<String>,
    /// 将被隐藏的条目所属回合 id（升序去重）。
    pub hidden_turn_ids: Vec<u64>,
    /// 将被隐藏的条目数。
    pub hidden_count: u32,
    /// 目标之前最后一个可见条目 id（无则为 None）。
    #[serde(default)]
    pub last_visible_entry_id: Option<String>,
    /// 会话当前是否在运行（活动回合或等待交互）。
    pub is_running: bool,
    /// 当前活动回合 id（若有）。
    #[serde(default)]
    pub active_turn_id: Option<u64>,
    /// 当前待回答交互数。
    #[serde(default)]
    pub pending_interaction_count: u32,
    /// 执行时是否需要中断正在运行的回合/清理 pending。
    pub requires_interrupt: bool,
    /// 是否需要二次确认（文件模式为 true：预览文件清单后确认）。
    pub requires_confirmation: bool,
    /// 文件变更预览。
    pub files: RewindFilePreview,
    /// 中文说明（限制/提示）。
    #[serde(default)]
    pub note_zh: Option<String>,
}

/// 回退持久标记（append-only 审计事件；也用于重建隐藏集合）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindMarker {
    /// 自增 id。
    pub id: u64,
    /// 所属对话。
    pub conversation_id: Id,
    /// 目标用户条目 id。
    pub target_user_entry_id: String,
    /// 目标在 pi 会话树中的 user message entry id（真实上下文撤回证据）。
    #[serde(default)]
    pub target_pi_entry_id: Option<String>,
    /// 目标轮次序号（1 起，全部用户消息计）。
    pub target_round_index: u32,
    /// 目标原文。
    pub target_text: String,
    /// 回退模式。
    pub mode: RewindMode,
    /// 本次隐藏的条目 id 列表。
    pub hidden_entry_ids: Vec<String>,
    /// 本次隐藏的回合 id 列表。
    #[serde(default)]
    pub hidden_turn_ids: Vec<u64>,
    /// 文件恢复报告。
    #[serde(default)]
    pub files: RewindFileReport,
    /// 回退前 pi 会话文件路径（保留为完整历史归档，不删除）。
    #[serde(default)]
    pub session_path_before: Option<String>,
    /// 回退后 pi 会话文件路径（同一 ConversationMeta.id 的新 session_path）。
    #[serde(default)]
    pub session_path_after: Option<String>,
    /// 记录时间（UTC 毫秒）。
    pub created_at: Timestamp,
}

/// 执行回退的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindResult {
    /// 所属对话（仍是同一个会话 ID，不新建侧栏条目）。
    pub conversation_id: Id,
    /// 新写入的持久标记 id。
    pub marker_id: u64,
    /// 目标用户条目 id。
    pub target_user_entry_id: String,
    /// 目标在 pi 会话树中的 user message entry id。
    #[serde(default)]
    pub target_pi_entry_id: Option<String>,
    /// 目标轮次序号（1 起）。
    pub target_round_index: u32,
    /// 目标原文（返回给 UI 回填输入框）。
    pub target_text: String,
    /// 模式。
    pub mode: RewindMode,
    /// 已隐藏的条目 id。
    pub hidden_entry_ids: Vec<String>,
    /// 已隐藏的回合 id。
    pub hidden_turn_ids: Vec<u64>,
    /// 已隐藏条目数。
    pub hidden_count: u32,
    /// 若运行中被中断，被中断的回合 id。
    #[serde(default)]
    pub interrupted_turn_id: Option<u64>,
    /// 回退前 pi 会话文件路径（归档，保留）。
    #[serde(default)]
    pub session_path_before: Option<String>,
    /// 回退后 pi 会话文件路径（会话元数据已切换）。
    #[serde(default)]
    pub session_path_after: Option<String>,
    /// 文件恢复报告。
    pub files: RewindFileReport,
    /// 回退后的会话回退状态。
    pub rewind: RewindState,
    /// 中文说明/限制。
    #[serde(default)]
    pub note_zh: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewind_mode_and_limits_are_documented_values() {
        assert_eq!(MAX_REWIND_FILE_CHECKPOINTS, 100);
        assert_eq!(MAX_CHECKPOINT_FILE_BYTES, 8 * 1024 * 1024);
        assert_eq!(RewindMode::Conversation.label_zh(), "仅回退对话");
        assert_eq!(RewindMode::ConversationAndFiles.label_zh(), "回退对话和文件");
        assert!(!RewindMode::Conversation.includes_files());
        assert!(RewindMode::ConversationAndFiles.includes_files());
        assert_eq!(RewindFileAction::Restore.label_zh(), "恢复内容");
        assert_eq!(RewindFileAction::Delete.label_zh(), "删除新建文件");
        let state = RewindState::default();
        assert!(state.reverted_entry_ids.is_empty());
        assert!(state.full_history_available);
        assert!(!RewindFileReport::not_requested().applied);
    }

    #[test]
    fn rewind_types_round_trip_json() {
        let change = RewindFileChange {
            path: "src/main.rs".into(),
            absolute_path: "D:/work/src/main.rs".into(),
            action: RewindFileAction::Restore,
            checkpoint_exists: true,
            current_exists: true,
            checkpoint_bytes: Some(10),
            current_bytes: Some(12),
            description_zh: "恢复为检查点内容（10 字节）".into(),
        };
        let preview = RewindPreview {
            conversation_id: "c1".into(),
            target_user_entry_id: "user-2".into(),
            target_round_index: 2,
            target_text: "改一下".into(),
            mode: RewindMode::ConversationAndFiles,
            hidden_entry_ids: vec!["user-2".into(), "assistant-3".into()],
            hidden_turn_ids: vec![2],
            hidden_count: 2,
            last_visible_entry_id: Some("assistant-1".into()),
            is_running: false,
            active_turn_id: None,
            pending_interaction_count: 0,
            requires_interrupt: false,
            requires_confirmation: true,
            files: RewindFilePreview {
                available: true,
                checkpoint_id: Some(2),
                reason_zh: None,
                changes: vec![change],
                skipped: vec![RewindFileSkip {
                    path: "../secret.txt".into(),
                    code: "outside_workspace".into(),
                    reason_zh: "路径越出工作区".into(),
                }],
            },
            note_zh: None,
        };
        let json = serde_json::to_string(&preview).unwrap();
        assert_eq!(serde_json::from_str::<RewindPreview>(&json).unwrap(), preview);
        let marker = RewindMarker {
            id: 1,
            conversation_id: "c1".into(),
            target_user_entry_id: "user-2".into(),
            target_pi_entry_id: Some("e2".into()),
            target_round_index: 2,
            target_text: "改一下".into(),
            mode: RewindMode::Conversation,
            hidden_entry_ids: vec!["user-2".into()],
            hidden_turn_ids: vec![2],
            files: RewindFileReport::not_requested(),
            session_path_before: Some("a.jsonl".into()),
            session_path_after: Some("b.jsonl".into()),
            created_at: 5,
        };
        let json = serde_json::to_string(&marker).unwrap();
        assert_eq!(serde_json::from_str::<RewindMarker>(&json).unwrap(), marker);
        let state = RewindState {
            reverted_entry_ids: vec!["user-2".into()],
            ghost_rounds: vec![RewindGhostRound { round_index: 2, entry_id: "user-2".into(), step_count: 3 }],
            marker_count: 1,
            full_history_available: true,
        };
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<RewindState>(&json).unwrap(), state);
        // 旧 JSON 缺少默认字段仍可解析。
        let legacy: RewindState = serde_json::from_str("{}").unwrap();
        assert!(legacy.reverted_entry_ids.is_empty() && legacy.ghost_rounds.is_empty());
        let legacy_marker: RewindMarker = serde_json::from_value(serde_json::json!({
            "id": 2, "conversation_id": "c1", "target_user_entry_id": "u", "target_round_index": 1,
            "target_text": "t", "mode": "conversation", "hidden_entry_ids": ["u"], "created_at": 1
        }))
        .unwrap();
        assert!(legacy_marker.target_pi_entry_id.is_none());
        assert!(legacy_marker.hidden_turn_ids.is_empty());
    }
}
