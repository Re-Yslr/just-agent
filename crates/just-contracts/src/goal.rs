//! JA-30 目标模式（Goal）的公共数据契约：同一会话至多一个持久目标。
//!
//! 字段与状态机语义对齐本机 DSH `@deepseek-ai/dsh-goal`：create / edit / pause /
//! resume / complete / block / clear，四个持久 phase（active / paused / blocked /
//! complete）加一个**进程本地**的续跑激活位（armed / disarmed，不持久化，重启/恢复后
//! 一律 disarmed，必须由用户显式 resume 才继续自动回合）。

use serde::{Deserialize, Serialize};

use crate::{Id, Timestamp};

/// 创建目标时未显式给出上限的默认自动继续轮次上限（工单 JA-30：默认 32）。
pub const DEFAULT_GOAL_MAX_ROUNDS: u32 = 32;
/// `max_rounds` 允许的最小值。
pub const MIN_GOAL_MAX_ROUNDS: u32 = 1;
/// `max_rounds` 允许的最大值。
pub const MAX_GOAL_MAX_ROUNDS: u32 = 256;
/// 模型主动报告 blocked 前要求的连续自动 Goal Round 下限（对齐 DSH `dsh-tool-goal` 默认值 3）。
pub const GOAL_BLOCKED_AFTER_CONSECUTIVE_ROUNDS: u32 = 3;

/// 持久化的目标阶段（DSH `GoalPhase`）。中文标签由 UI 映射。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalPhase {
    /// 进行中，可自动继续（需同时 armed）。
    Active,
    /// 已暂停（用户暂停、用户停止目标回合、或目标回合被中止）；可 resume。
    Paused,
    /// 已阻塞（轮次上限、队列失败、模型报告阻塞），带 `blocked_reason`。
    Blocked,
    /// 已完成。
    Complete,
}

impl GoalPhase {
    /// 中文阶段名（供 UI 直接显示）。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Active => "进行中",
            Self::Paused => "已暂停",
            Self::Blocked => "已阻塞",
            Self::Complete => "已完成",
        }
    }
}

/// 进程本地的自动续跑激活位（DSH `GoalActivation`）；**不持久化**。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GoalActivation {
    /// 允许自动续跑（create/resume/edit 之后，或 active 且已 resume）。
    Armed,
    /// 不允许自动续跑（默认；pause/complete/block/clear、用户停止、失败/中断、重启恢复之后）。
    #[default]
    Disarmed,
}

impl GoalActivation {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Armed => "自动续跑中",
            Self::Disarmed => "已停止续跑",
        }
    }
}

/// 机器可路由 + 人可读的阻塞原因（DSH `GoalBlockReason`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GoalBlockReason {
    /// 稳定的 lower-kebab-case 策略代码：`round-limit` / `queue-failed` / `model-reported` 等。
    pub code: String,
    /// 非空的人类可读说明。
    pub message: String,
}

/// 目标状态变更动词（持久化 / 事件用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalOperation {
    /// 创建（revision=1，active，rounds=0）。
    Create,
    /// 编辑目标文本/上限（phase 不变，revision+1）。
    Edit,
    /// 暂停（active → paused）。
    Pause,
    /// 恢复并 arm（active/paused/blocked → active）。
    Resume,
    /// 完成（active/paused/blocked → complete）。
    Complete,
    /// 阻塞（active → blocked，带原因）。
    Block,
    /// 清空（当前目标移除，保留审计墓碑）。
    Clear,
    /// 一个自动 Goal Round 被接纳（rounds_started + 1，revision 不变）。
    RoundStarted,
    /// 一个刚预留的自动 Goal Round 未能启动而被回滚计数（revision 不变）。
    RoundRolledBack,
    /// 仅撤回进程本地续跑授权（phase / revision 不变），例如用户停止普通回合、失败、中断、归档、回退。
    Disarm,
}

/// 一个会话的持久目标（每会话至多一行；`conversation_id` 唯一）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goal {
    /// 稳定目标 ID（`goal-<hex>`，跨修订不变；清空后新建目标使用新 ID）。
    pub id: Id,
    /// 所属主对话 ID（= Session ID）。
    pub conversation_id: Id,
    /// 目标文本（已 trim，非空）。
    pub objective: String,
    /// 持久阶段。
    pub phase: GoalPhase,
    /// 修订号：每次 create/edit/pause/resume/complete/block/clear 递增 1；回合计数与激活位变化不递增。
    pub revision: u64,
    /// 已接纳的自动 Goal Round 数（只在自动回合真正发出并计数后递增；回退对话不重置）。
    pub rounds_started: u32,
    /// 自动继续轮次上限（1..=256，默认 32）。
    pub max_rounds: u32,
    /// 仅 `phase == Blocked` 时存在的原因。
    #[serde(default)]
    pub blocked_reason: Option<GoalBlockReason>,
    /// 最近一次自动续跑/回合错误（结构化错误的中文消息）。
    #[serde(default)]
    pub last_error: Option<String>,
    /// 最近一次停止自动链条的原因（稳定代码：`user-stopped` / `turn-failed` / `turn-interrupted` /
    /// `round-limit` / `queue-failed` / `model-completed` / `model-blocked` / `rewind` / `archived`）。
    #[serde(default)]
    pub stop_reason: Option<String>,
    /// 创建时间（UTC 毫秒）。
    pub created_at: Timestamp,
    /// 最后更新时间（UTC 毫秒，不限操作）。
    pub updated_at: Timestamp,
}

/// 目标的活动视图：持久目标 + 进程本地激活位 + UI 派生字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalView {
    /// 持久目标快照。
    pub goal: Goal,
    /// 进程本地续跑激活位（不持久化；重启/重新打开会话后一律 disarmed）。
    pub activation: GoalActivation,
    /// 剩余自动回合数 = `max_rounds.saturating_sub(rounds_started)`。
    #[serde(default)]
    pub remaining_rounds: u32,
    /// 当前 phase 且有剩余轮次时是否可 resume（未耗尽上限；active 时还要求当前 disarmed）。
    #[serde(default)]
    pub can_resume: bool,
}

impl GoalView {
    /// 目标文本。
    pub fn objective(&self) -> &str {
        &self.goal.objective
    }

    /// 持久阶段。
    pub const fn phase(&self) -> GoalPhase {
        self.goal.phase
    }

    /// `used/max` 轮次标签（例如 `3/32`）。
    pub fn rounds_label(&self) -> String {
        format!("{}/{}", self.goal.rounds_started, self.goal.max_rounds)
    }

    /// 是否可被自动续跑驱动（active 且 armed；上限在驱动时另行检查）。
    pub const fn is_drivable(&self) -> bool {
        matches!(self.goal.phase, GoalPhase::Active) && matches!(self.activation, GoalActivation::Armed)
    }
}

/// 一条目标审计记录（`goal_history` 表；append-only）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalHistoryEntry {
    /// 自增主键。
    pub id: i64,
    /// 所属会话。
    pub conversation_id: Id,
    /// 目标 ID（clear 墓碑记录被清除的目标 ID）。
    pub goal_id: Id,
    /// 本次操作后的修订号（clear 为被清除修订 + 1，create 为 1）。
    pub revision: u64,
    /// 操作。
    pub operation: GoalOperation,
    /// 操作后的完整快照；`Clear` 时为空（墓碑）。
    #[serde(default)]
    pub goal: Option<Goal>,
    /// 记录时间（UTC 毫秒）。
    pub created_at: Timestamp,
}

/// 校验并规范化目标文本：非空、trim、最多 4000 字符。
pub fn normalize_goal_objective(raw: &str) -> crate::ServiceResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(crate::ServiceError::invalid_input("GOAL_INVALID_OBJECTIVE：目标文本不能为空"));
    }
    if trimmed.chars().count() > 4000 {
        return Err(crate::ServiceError::invalid_input(
            "GOAL_INVALID_OBJECTIVE：目标文本过长（最多 4000 字符）",
        ));
    }
    Ok(trimmed.to_owned())
}

/// 校验轮次上限：必须在 1..=256。
pub fn normalize_goal_max_rounds(value: u32) -> crate::ServiceResult<u32> {
    if !(MIN_GOAL_MAX_ROUNDS..=MAX_GOAL_MAX_ROUNDS).contains(&value) {
        return Err(crate::ServiceError::invalid_input(format!(
            "GOAL_INVALID_MAX_ROUNDS：轮次上限必须在 {MIN_GOAL_MAX_ROUNDS}..={MAX_GOAL_MAX_ROUNDS} 之间（收到 {value}）"
        )));
    }
    Ok(value)
}

/// 把持久目标 + 激活位组合为对外视图。
pub fn goal_view(goal: Goal, activation: GoalActivation) -> GoalView {
    let remaining_rounds = goal.max_rounds.saturating_sub(goal.rounds_started);
    let can_resume = match goal.phase {
        GoalPhase::Active => matches!(activation, GoalActivation::Disarmed) && remaining_rounds > 0,
        GoalPhase::Paused | GoalPhase::Blocked => remaining_rounds > 0,
        GoalPhase::Complete => false,
    };
    GoalView { goal, activation, remaining_rounds, can_resume }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Goal {
        Goal {
            id: "goal-1".into(),
            conversation_id: "conv-1".into(),
            objective: "完成迁移".into(),
            phase: GoalPhase::Active,
            revision: 1,
            rounds_started: 0,
            max_rounds: DEFAULT_GOAL_MAX_ROUNDS,
            blocked_reason: None,
            last_error: None,
            stop_reason: None,
            created_at: 1,
            updated_at: 1,
        }
    }

    #[test]
    fn goal_defaults_and_view_helpers_are_stable() {
        assert_eq!(DEFAULT_GOAL_MAX_ROUNDS, 32);
        assert_eq!(MAX_GOAL_MAX_ROUNDS, 256);
        assert_eq!(GoalPhase::Active.label_zh(), "进行中");
        assert_eq!(GoalPhase::Paused.label_zh(), "已暂停");
        assert_eq!(GoalPhase::Blocked.label_zh(), "已阻塞");
        assert_eq!(GoalPhase::Complete.label_zh(), "已完成");
        assert_eq!(GoalActivation::default(), GoalActivation::Disarmed);
        let view = goal_view(sample(), GoalActivation::Armed);
        assert_eq!(view.rounds_label(), "0/32");
        assert!(view.is_drivable());
        assert!(!view.can_resume);
        let disarmed = goal_view(sample(), GoalActivation::Disarmed);
        assert!(!disarmed.is_drivable());
        assert!(disarmed.can_resume);
        let mut done = sample();
        done.phase = GoalPhase::Complete;
        assert!(!goal_view(done, GoalActivation::Disarmed).can_resume);
        let mut exhausted = sample();
        exhausted.rounds_started = exhausted.max_rounds;
        assert_eq!(goal_view(exhausted.clone(), GoalActivation::Disarmed).remaining_rounds, 0);
        assert!(!goal_view(exhausted, GoalActivation::Disarmed).can_resume);
    }

    #[test]
    fn objective_and_round_limits_are_validated() {
        assert!(normalize_goal_objective("   ").is_err());
        assert!(normalize_goal_objective(&"x".repeat(4001)).is_err());
        assert_eq!(normalize_goal_objective("  abc  ").unwrap(), "abc");
        assert!(normalize_goal_max_rounds(0).is_err());
        assert!(normalize_goal_max_rounds(257).is_err());
        assert_eq!(normalize_goal_max_rounds(1).unwrap(), 1);
        assert_eq!(normalize_goal_max_rounds(256).unwrap(), 256);
        assert!(normalize_goal_max_rounds(DEFAULT_GOAL_MAX_ROUNDS).is_ok());
    }

    #[test]
    fn goal_and_view_round_trip_json_with_backward_defaults() {
        let goal = sample();
        let json = serde_json::to_string(&goal).unwrap();
        assert_eq!(serde_json::from_str::<Goal>(&json).unwrap(), goal);
        // 旧 JSON 缺少可选字段时按 serde 默认解析（None）。
        let legacy = serde_json::json!({
            "id": "goal-legacy",
            "conversation_id": "conv-legacy",
            "objective": "旧目标",
            "phase": "paused",
            "revision": 2,
            "rounds_started": 1,
            "max_rounds": 8,
            "created_at": 10,
            "updated_at": 20
        });
        let parsed: Goal = serde_json::from_value(legacy).unwrap();
        assert_eq!(parsed.phase, GoalPhase::Paused);
        assert!(parsed.blocked_reason.is_none() && parsed.last_error.is_none());
        let view = goal_view(parsed, GoalActivation::Disarmed);
        let json = serde_json::to_string(&view).unwrap();
        assert_eq!(serde_json::from_str::<GoalView>(&json).unwrap(), view);
        assert_eq!(serde_json::from_str::<GoalPhase>("\"blocked\"").unwrap(), GoalPhase::Blocked);
        assert_eq!(serde_json::from_str::<GoalActivation>("\"armed\"").unwrap(), GoalActivation::Armed);
    }
}
