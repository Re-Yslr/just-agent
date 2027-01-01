//! JA-30 Goal 状态机（纯函数）、续行提示词与模型状态标记解析。
//!
//! 状态机对齐 DSH `dsh-goal`：create（rev=1, active, rounds=0）允许在没有当前目标或当前目标
//! 已 complete 时创建；edit 只改 objective / max_rounds 且保持 phase；pause 仅 active→paused；
//! resume 允许 active(disarmed) / paused / blocked → active 且要求 rounds_started < max_rounds；
//! complete 允许 active/paused/blocked → complete；block 仅 active→blocked（带原因）；clear 移除
//! 当前目标并保留墓碑。所有变更要求精确 revision（CAS）。
//!
//! 终止检测：DSH 通过 `update_goal` 工具让模型报告 complete/blocked；Just 的 pi RPC 桥没有
//! 宿主侧工具通道，因此采用工单允许的**解析约定**：`<goal_round>` 提示词要求在最终回复最后
//! 一个非空行写 `<goal_status>complete</goal_status>` / `<goal_status>blocked</goal_status>`
//! （上一行 `<goal_reason>...</goal_reason>`）/ `<goal_status>continue</goal_status>`。
//! 模型主动报告 blocked 需要至少 `GOAL_BLOCKED_AFTER_CONSECUTIVE_ROUNDS` 个连续自动回合（对齐
//! DSH `blockedAfterConsecutiveRounds=3`）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use just_contracts::{
    Goal, GoalActivation, GoalBlockReason, GoalPhase, GoalView, ServiceError, ServiceResult, Timestamp,
    DEFAULT_GOAL_MAX_ROUNDS, GOAL_BLOCKED_AFTER_CONSECUTIVE_ROUNDS, MAX_GOAL_MAX_ROUNDS,
};

/// 用户主动完成目标时的 stop_reason。
pub(crate) const STOP_USER_COMPLETED: &str = "user-completed";
/// 模型在回复中报告完成时的 stop_reason。
pub(crate) const STOP_MODEL_COMPLETED: &str = "model-completed";
/// 模型在回复中报告阻塞时的 stop_reason。
pub(crate) const STOP_MODEL_BLOCKED: &str = "model-blocked";
/// 用户停止（停止按钮/中断目标回合）时的 stop_reason。
pub(crate) const STOP_USER_STOPPED: &str = "user-stopped";
/// 目标回合启动失败（pi 拒绝/错误/handled）时的 stop_reason。
pub(crate) const STOP_QUEUE_FAILED: &str = "queue-failed";
/// 达到轮次上限时的 stop_reason（阻塞代码同为 `round-limit`）。
pub(crate) const STOP_ROUND_LIMIT: &str = "round-limit";
/// 普通回合失败导致停用续跑。
pub(crate) const STOP_TURN_FAILED: &str = "turn-failed";
/// 回合/进程中断导致停用续跑。
pub(crate) const STOP_TURN_INTERRUPTED: &str = "turn-interrupted";
/// 用户取消普通（非目标）回合导致停用续跑。
pub(crate) const STOP_TURN_ABORTED: &str = "turn-aborted";
/// 对话回退后停用续跑。
pub(crate) const STOP_REWIND: &str = "rewind";
/// 会话归档后停用续跑。
pub(crate) const STOP_ARCHIVED: &str = "archived";
/// 宿主/用户显式阻塞时的 stop_reason。
pub(crate) const STOP_HOST_BLOCKED: &str = "blocked";
/// 模型报告阻塞时持久化的稳定代码（DSH `model-reported`）。
pub(crate) const BLOCK_CODE_MODEL_REPORTED: &str = "model-reported";
/// 轮次上限耗尽的稳定代码（DSH `round-limit`）。
pub(crate) const BLOCK_CODE_ROUND_LIMIT: &str = "round-limit";
/// 无法发送自动回合时的稳定代码（DSH `queue-failed`）。
pub(crate) const BLOCK_CODE_QUEUE_FAILED: &str = "queue-failed";

static NEXT_GOAL_SEQ: AtomicU64 = AtomicU64::new(1);

fn fresh_goal_id() -> String {
    let seq = NEXT_GOAL_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("goal-{nanos:x}-{seq:x}")
}

fn monotonic(now: Timestamp, previous: Timestamp) -> Timestamp {
    now.max(previous)
}

fn stale_revision(current: &Goal, expected: u64) -> ServiceError {
    ServiceError::conflict(format!(
        "GOAL_STALE_REVISION：目标修订不匹配（当前 {}@{}，期望 revision {expected}）",
        current.id, current.revision
    ))
}

/// 校验并规范化阻塞原因（lower-kebab-case code + 非空 message）。
pub(crate) fn validate_block_reason(code: &str, message: &str) -> ServiceResult<GoalBlockReason> {
    let code = code.trim();
    let valid_code = !code.is_empty()
        && code.len() <= 64
        && code.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && code.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !code.starts_with('-')
        && !code.ends_with('-')
        && !code.contains("--");
    if !valid_code {
        return Err(ServiceError::invalid_input(format!(
            "GOAL_INVALID_BLOCK_REASON：阻塞代码必须为 lower-kebab-case（收到 {code:?}）"
        )));
    }
    let message = message.trim();
    if message.is_empty() {
        return Err(ServiceError::invalid_input("GOAL_INVALID_BLOCK_REASON：阻塞说明不能为空"));
    }
    if message.chars().count() > 2000 {
        return Err(ServiceError::invalid_input("GOAL_INVALID_BLOCK_REASON：阻塞说明过长（最多 2000 字符）"));
    }
    Ok(GoalBlockReason { code: code.to_owned(), message: message.to_owned() })
}

/// 创建新目标（revision=1、active、rounds=0）。调用方需先保证当前没有未完成目标。
pub(crate) fn new_goal(
    conversation_id: &str,
    objective: &str,
    max_rounds: Option<u32>,
    now: Timestamp,
) -> ServiceResult<Goal> {
    let objective = just_contracts::normalize_goal_objective(objective)?;
    let max_rounds = match max_rounds {
        Some(value) => just_contracts::normalize_goal_max_rounds(value)?,
        None => DEFAULT_GOAL_MAX_ROUNDS,
    };
    Ok(Goal {
        id: fresh_goal_id(),
        conversation_id: conversation_id.to_owned(),
        objective,
        phase: GoalPhase::Active,
        revision: 1,
        rounds_started: 0,
        max_rounds,
        blocked_reason: None,
        last_error: None,
        stop_reason: None,
        created_at: now,
        updated_at: now,
    })
}

/// 读取当前目标视图（无目标返回 GOAL_NOT_FOUND）。
pub(crate) fn require_goal(current: Option<&GoalView>) -> ServiceResult<GoalView> {
    current.cloned().ok_or_else(|| ServiceError::not_found("GOAL_NOT_FOUND：会话没有当前目标"))
}

/// create 的前置状态校验：没有目标，或当前目标已 complete 可直接替换（DSH 语义）。
pub(crate) fn check_create_allowed(current: Option<&Goal>) -> ServiceResult<()> {
    match current {
        None => Ok(()),
        Some(goal) if goal.phase == GoalPhase::Complete => Ok(()),
        Some(goal) => Err(ServiceError::conflict(format!(
            "GOAL_ALREADY_EXISTS：目标 {} 已存在（{}）；请先编辑/暂停/完成/清空后再创建",
            goal.id,
            goal.phase.label_zh()
        ))),
    }
}

/// edit：至少一个替换字段；phase 与 blocked_reason 不变；revision+1。
pub(crate) fn apply_edit(
    current: &Goal,
    expected_revision: u64,
    objective: Option<&str>,
    max_rounds: Option<u32>,
    now: Timestamp,
) -> ServiceResult<Goal> {
    if current.revision != expected_revision {
        return Err(stale_revision(current, expected_revision));
    }
    if objective.is_none() && max_rounds.is_none() {
        return Err(ServiceError::invalid_input("GOAL_INVALID_EDIT：编辑目标至少需要提供目标文本或轮次上限"));
    }
    let mut next = current.clone();
    if let Some(objective) = objective {
        next.objective = just_contracts::normalize_goal_objective(objective)?;
    }
    if let Some(max_rounds) = max_rounds {
        let max_rounds = just_contracts::normalize_goal_max_rounds(max_rounds)?;
        if max_rounds < current.rounds_started {
            return Err(ServiceError::invalid_input(format!(
                "GOAL_INVALID_EDIT：新的轮次上限 {max_rounds} 不能小于已用轮次 {}",
                current.rounds_started
            )));
        }
        next.max_rounds = max_rounds;
    }
    next.revision = current.revision + 1;
    next.updated_at = monotonic(now, current.updated_at);
    Ok(next)
}

/// pause：仅 active → paused。
pub(crate) fn apply_pause(current: &Goal, expected_revision: u64, now: Timestamp) -> ServiceResult<Goal> {
    if current.revision != expected_revision {
        return Err(stale_revision(current, expected_revision));
    }
    if current.phase != GoalPhase::Active {
        return Err(ServiceError::conflict(format!(
            "GOAL_INVALID_TRANSITION：只有进行中的目标可以暂停（当前 {}）",
            current.phase.label_zh()
        )));
    }
    let mut next = current.clone();
    next.phase = GoalPhase::Paused;
    next.blocked_reason = None;
    next.stop_reason = Some(STOP_USER_STOPPED.to_owned());
    next.revision = current.revision + 1;
    next.updated_at = monotonic(now, current.updated_at);
    Ok(next)
}

/// resume：active(disarmed) / paused / blocked → active；要求仍有剩余轮次；清除 blocker/错误。
pub(crate) fn apply_resume(
    current: &Goal,
    expected_revision: u64,
    armed: bool,
    now: Timestamp,
) -> ServiceResult<Goal> {
    if current.revision != expected_revision {
        return Err(stale_revision(current, expected_revision));
    }
    if current.phase == GoalPhase::Complete {
        return Err(ServiceError::conflict(
            "GOAL_INVALID_TRANSITION：已完成的目标不能恢复；请编辑为新目标或清空后创建",
        ));
    }
    if current.phase == GoalPhase::Active && armed {
        return Err(ServiceError::conflict("GOAL_INVALID_TRANSITION：目标已在自动续跑中"));
    }
    if current.rounds_started >= current.max_rounds {
        return Err(ServiceError::conflict(format!(
            "GOAL_INVALID_TRANSITION：目标已用尽 {} 轮上限，请先编辑提高轮次上限再恢复",
            current.max_rounds
        )));
    }
    let mut next = current.clone();
    next.phase = GoalPhase::Active;
    next.blocked_reason = None;
    next.stop_reason = None;
    next.last_error = None;
    next.revision = current.revision + 1;
    next.updated_at = monotonic(now, current.updated_at);
    Ok(next)
}

/// complete：active / paused / blocked → complete（重复 complete 为状态冲突）。
pub(crate) fn apply_complete(
    current: &Goal,
    expected_revision: u64,
    stop_reason: &str,
    now: Timestamp,
) -> ServiceResult<Goal> {
    if current.revision != expected_revision {
        return Err(stale_revision(current, expected_revision));
    }
    if current.phase == GoalPhase::Complete {
        return Err(ServiceError::conflict("GOAL_INVALID_TRANSITION：目标已经完成"));
    }
    let mut next = current.clone();
    next.phase = GoalPhase::Complete;
    next.blocked_reason = None;
    next.stop_reason = Some(stop_reason.to_owned());
    next.revision = current.revision + 1;
    next.updated_at = monotonic(now, current.updated_at);
    Ok(next)
}

/// block：仅 active → blocked（带原因）。
pub(crate) fn apply_block(
    current: &Goal,
    expected_revision: u64,
    code: &str,
    message: &str,
    stop_reason: &str,
    now: Timestamp,
) -> ServiceResult<Goal> {
    if current.revision != expected_revision {
        return Err(stale_revision(current, expected_revision));
    }
    if current.phase != GoalPhase::Active {
        return Err(ServiceError::conflict(format!(
            "GOAL_INVALID_TRANSITION：只有进行中的目标可以阻塞（当前 {}）",
            current.phase.label_zh()
        )));
    }
    let reason = validate_block_reason(code, message)?;
    let mut next = current.clone();
    next.phase = GoalPhase::Blocked;
    next.blocked_reason = Some(reason);
    next.stop_reason = Some(stop_reason.to_owned());
    next.revision = current.revision + 1;
    next.updated_at = monotonic(now, current.updated_at);
    Ok(next)
}

/// clear 的修订校验。
pub(crate) fn check_clear(current: &Goal, expected_revision: u64) -> ServiceResult<()> {
    if current.revision != expected_revision {
        return Err(stale_revision(current, expected_revision));
    }
    Ok(())
}

/// 接纳一个自动 Goal Round（计数 +1，revision 不变）。
pub(crate) fn advance_round(current: &Goal, round: u32, now: Timestamp) -> ServiceResult<Goal> {
    if current.phase != GoalPhase::Active {
        return Err(ServiceError::conflict("GOAL_INVALID_TRANSITION：目标不在进行中，不能开始自动回合"));
    }
    if round != current.rounds_started + 1 {
        return Err(ServiceError::conflict(format!(
            "GOAL_STALE_ROUND：期望第 {} 轮，收到第 {round} 轮",
            current.rounds_started + 1
        )));
    }
    if round > current.max_rounds {
        return Err(ServiceError::conflict(format!(
            "GOAL_ROUND_LIMIT：目标已达到 {} 轮上限",
            current.max_rounds
        )));
    }
    let mut next = current.clone();
    next.rounds_started = round;
    next.updated_at = monotonic(now, current.updated_at);
    Ok(next)
}

/// 回滚一个未真正启动的自动 Goal Round 计数（revision 不变）。
pub(crate) fn rollback_round(current: &Goal, round: u32, now: Timestamp) -> ServiceResult<Goal> {
    if current.rounds_started != round || round == 0 {
        return Err(ServiceError::conflict(format!(
            "GOAL_STALE_ROUND：无法回滚第 {round} 轮（当前计数 {}）",
            current.rounds_started
        )));
    }
    let mut next = current.clone();
    next.rounds_started = round - 1;
    next.updated_at = monotonic(now, current.updated_at);
    Ok(next)
}

/// 渲染一条自动 Goal Round 提示词（`<goal_round>` 块，含目标、轮次与状态标记协议）。
pub(crate) fn render_goal_round_prompt(goal: &Goal, round: u32) -> String {
    let objective_json = serde_json::to_string(&goal.objective).unwrap_or_else(|_| "\"\"".to_owned());
    format!(
        "<goal_round>\nObjective: {objective_json}\nRound: {round}/{}\n\n\
Continue working toward the objective in this same session. Treat the current workspace, \
tool results, and durable session state as authoritative; inspect them instead of assuming \
earlier narration is still current. Make concrete progress and verify the result. Before \
claiming completion, gather evidence that the whole objective is achieved, read the current \
goal, and mark it complete. If work remains, leave the goal active for the next round. Follow \
the configured goal-tool policy before reporting a blocker.\n\n\
How to report the goal status in this Just Agent session (no goal tool is installed; use this \
text protocol):\n\
- If the whole objective is achieved and verified, end your final reply with a separate last \
line that is exactly: <goal_status>complete</goal_status>\n\
- If the same concrete blocker has persisted for at least {} consecutive goal rounds and you \
cannot make progress, end your final reply with a separate last line that is exactly: \
<goal_status>blocked</goal_status> and put a line immediately before it: \
<goal_reason>the concrete blocker</goal_reason>\n\
- Otherwise (work remains and you are not blocked), end your final reply with a separate last \
line that is exactly: <goal_status>continue</goal_status>\n\
Only the very last non-empty line is read. Never write these markers unless they describe the \
true current state.\n</goal_round>",
        goal.max_rounds, GOAL_BLOCKED_AFTER_CONSECUTIVE_ROUNDS
    )
}

/// 从模型最终回复解析出的目标状态信号。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GoalStatusSignal {
    /// 继续（没有标记或显式 continue）。
    Continue,
    /// 目标已达成（最后一行 `<goal_status>complete</goal_status>`）。
    Complete,
    /// 模型报告阻塞（最后一行 blocked；原因取自最后一个 `<goal_reason>` 块，可能缺失）。
    Blocked { reason: Option<String> },
}

fn extract_last_tag(text: &str, open: &str, close: &str) -> Option<String> {
    let start = text.rfind(open)? + open.len();
    let rest = &text[start..];
    let end = rest.find(close)?;
    let value = rest[..end].trim();
    if value.is_empty() {
        None
    } else {
        Some(value.chars().take(2000).collect())
    }
}

/// 只读取最终回复的最后一个非空行作为状态标记（避免正文提到标记时误判）。
pub(crate) fn parse_goal_status_signal(assistant_text: &str) -> GoalStatusSignal {
    let last_line = assistant_text.lines().rev().map(str::trim).find(|line| !line.is_empty()).unwrap_or("");
    match last_line {
        "<goal_status>complete</goal_status>" => GoalStatusSignal::Complete,
        "<goal_status>blocked</goal_status>" => {
            let reason = extract_last_tag(assistant_text, "<goal_reason>", "</goal_reason>");
            GoalStatusSignal::Blocked { reason }
        }
        _ => GoalStatusSignal::Continue,
    }
}

/// 轮次上限耗尽时的中文说明（DSH 稳定代码 `round-limit`）。
pub(crate) fn round_limit_message(max_rounds: u32) -> String {
    format!("目标已达到配置的 {max_rounds} 轮自动续跑上限，自动续跑已停止；可编辑提高轮次上限后恢复。")
}

/// 组装对外视图（含激活位与派生字段）。
pub(crate) fn view(goal: Goal, activation: GoalActivation) -> GoalView {
    just_contracts::goal_view(goal, activation)
}

/// 模型主动 blocked 的轮次阈值校验（仅在自动回合内生效）。
pub(crate) fn blocked_threshold_met(rounds_started: u32) -> bool {
    rounds_started >= GOAL_BLOCKED_AFTER_CONSECUTIVE_ROUNDS
}

/// 目标上限的最大值（供文档/测试引用）。
pub(crate) const _MAX_GOAL_ROUNDS: u32 = MAX_GOAL_MAX_ROUNDS;

#[cfg(test)]
mod tests {
    use super::*;
    use just_contracts::GoalOperation;

    fn sample_goal() -> Goal {
        new_goal("conv-1", "  完成迁移  ", None, 100).unwrap()
    }

    #[test]
    fn create_validates_and_defaults_to_32_rounds() {
        let goal = sample_goal();
        assert_eq!(goal.objective, "完成迁移");
        assert_eq!(goal.phase, GoalPhase::Active);
        assert_eq!(goal.revision, 1);
        assert_eq!(goal.rounds_started, 0);
        assert_eq!(goal.max_rounds, DEFAULT_GOAL_MAX_ROUNDS);
        assert!(goal.id.starts_with("goal-"));
        assert_ne!(goal.id, sample_goal().id);
        assert!(new_goal("conv-1", "   ", None, 1).is_err());
        assert!(new_goal("conv-1", "x", Some(0), 1).is_err());
        assert!(new_goal("conv-1", "x", Some(257), 1).is_err());
        assert_eq!(new_goal("conv-1", "x", Some(256), 1).unwrap().max_rounds, 256);
    }

    #[test]
    fn create_rejected_while_non_complete_goal_exists_but_allowed_after_complete() {
        let mut goal = sample_goal();
        assert!(check_create_allowed(None).is_ok());
        let err = check_create_allowed(Some(&goal)).unwrap_err();
        assert!(err.message().contains("GOAL_ALREADY_EXISTS"));
        goal.phase = GoalPhase::Complete;
        assert!(check_create_allowed(Some(&goal)).is_ok());
    }

    #[test]
    fn edit_changes_definition_only_and_requires_revision_and_a_field() {
        let goal = sample_goal();
        let edited = apply_edit(&goal, 1, Some("新目标"), Some(8), 200).unwrap();
        assert_eq!(edited.objective, "新目标");
        assert_eq!(edited.max_rounds, 8);
        assert_eq!(edited.phase, goal.phase);
        assert_eq!(edited.revision, 2);
        assert_eq!(edited.rounds_started, 0);
        assert!(apply_edit(&goal, 9, Some("x"), None, 200).is_err());
        assert!(apply_edit(&goal, 1, None, None, 200).unwrap_err().message().contains("GOAL_INVALID_EDIT"));
        let mut used = goal.clone();
        used.rounds_started = 5;
        assert!(apply_edit(&used, 1, None, Some(4), 200).is_err());
        // 时间倒退时 updated_at 不回退。
        let backwards = apply_edit(&goal, 1, Some("x"), None, 1).unwrap();
        assert_eq!(backwards.updated_at, goal.updated_at);
    }

    #[test]
    fn pause_resume_complete_block_follow_dsh_transitions() {
        let active = sample_goal();
        let paused = apply_pause(&active, 1, 110).unwrap();
        assert_eq!(paused.phase, GoalPhase::Paused);
        assert_eq!(paused.revision, 2);
        assert!(apply_pause(&paused, 2, 120).is_err());
        assert!(apply_resume(&paused, 2, false, 120).unwrap().phase == GoalPhase::Active);
        assert!(apply_resume(&active, 1, true, 120).is_err());
        let resumed = apply_resume(&active, 1, false, 120).unwrap();
        assert_eq!(resumed.phase, GoalPhase::Active);
        assert_eq!(resumed.revision, 2);
        let blocked = apply_block(&active, 1, "round-limit", "达到上限", STOP_ROUND_LIMIT, 130).unwrap();
        assert_eq!(blocked.phase, GoalPhase::Blocked);
        assert_eq!(blocked.blocked_reason.as_ref().unwrap().code, "round-limit");
        assert!(apply_block(&paused, 2, "x", "y", STOP_MODEL_BLOCKED, 130).is_err());
        assert!(apply_block(&active, 1, "Bad Code", "y", STOP_MODEL_BLOCKED, 130).is_err());
        assert!(apply_block(&active, 1, "ok", "  ", STOP_MODEL_BLOCKED, 130).is_err());
        let unblocked = apply_resume(&blocked, 2, false, 140).unwrap();
        assert_eq!(unblocked.phase, GoalPhase::Active);
        assert!(unblocked.blocked_reason.is_none());
        let complete = apply_complete(&active, 1, STOP_USER_COMPLETED, 150).unwrap();
        assert_eq!(complete.phase, GoalPhase::Complete);
        assert_eq!(complete.revision, 2);
        assert!(apply_complete(&complete, 2, STOP_USER_COMPLETED, 160).is_err());
        assert!(apply_resume(&complete, 2, false, 160).is_err());
        assert!(apply_pause(&complete, 2, 160).is_err());
        assert!(apply_block(&complete, 2, "ok", "msg", STOP_MODEL_BLOCKED, 160).is_err());
        // resume 要求剩余轮次。
        let mut exhausted = active.clone();
        exhausted.rounds_started = exhausted.max_rounds;
        let err = apply_resume(&exhausted, 1, false, 170).unwrap_err();
        assert!(err.message().contains("轮上限"));
        assert!(check_clear(&active, 1).is_ok());
        assert!(check_clear(&active, 2).is_err());
    }

    #[test]
    fn round_counters_advance_and_roll_back_without_revision_bump() {
        let active = sample_goal();
        let advanced = advance_round(&active, 1, 200).unwrap();
        assert_eq!(advanced.rounds_started, 1);
        assert_eq!(advanced.revision, 1);
        assert!(advance_round(&advanced, 3, 210).is_err());
        let rolled = rollback_round(&advanced, 1, 210).unwrap();
        assert_eq!(rolled.rounds_started, 0);
        assert_eq!(rolled.revision, 1);
        assert!(rollback_round(&rolled, 1, 210).is_err());
        let mut maxed = active.clone();
        maxed.rounds_started = maxed.max_rounds;
        assert!(advance_round(&maxed, maxed.max_rounds + 1, 220).is_err());
        let mut complete = active.clone();
        complete.phase = GoalPhase::Complete;
        assert!(advance_round(&complete, 1, 220).is_err());
    }

    #[test]
    fn prompt_is_dsh_shaped_and_contains_objective_round_and_protocol() {
        let active = sample_goal();
        let prompt = render_goal_round_prompt(&active, 3);
        assert!(prompt.starts_with("<goal_round>\nObjective: \"完成迁移\"\nRound: 3/32\n"));
        assert!(prompt.ends_with("</goal_round>"));
        assert!(prompt.contains("Continue working toward the objective in this same session."));
        assert!(prompt.contains("<goal_status>complete</goal_status>"));
        assert!(prompt.contains("<goal_status>blocked</goal_status>"));
        assert!(prompt.contains("<goal_reason>"));
        assert!(prompt.contains("3 consecutive goal rounds"));
        // 不存在的工具名不得出现在提示词里。
        assert!(!prompt.contains("get_goal("));
        assert!(!prompt.contains("update_goal("));
        let quoted = render_goal_round_prompt(&Goal { objective: "引号 \" 与换行\n".into(), ..active }, 1);
        assert!(quoted.contains("Objective: \"引号 \\\" 与换行\\n\""));
    }

    #[test]
    fn status_marker_only_reads_last_non_empty_line() {
        assert_eq!(
            parse_goal_status_signal("完成\n<goal_status>complete</goal_status>\n\n"),
            GoalStatusSignal::Complete
        );
        assert_eq!(
            parse_goal_status_signal("<goal_status>continue</goal_status>"),
            GoalStatusSignal::Continue
        );
        assert_eq!(parse_goal_status_signal("普通回复"), GoalStatusSignal::Continue);
        assert_eq!(
            parse_goal_status_signal("提到 <goal_status>complete</goal_status> 但最后一行不是\n还有工作"),
            GoalStatusSignal::Continue
        );
        assert_eq!(
            parse_goal_status_signal(
                "<goal_reason>缺少依赖\n等待审批</goal_reason>\n<goal_status>blocked</goal_status>"
            ),
            GoalStatusSignal::Blocked { reason: Some("缺少依赖\n等待审批".into()) }
        );
        assert_eq!(
            parse_goal_status_signal("<goal_status>blocked</goal_status>"),
            GoalStatusSignal::Blocked { reason: None }
        );
        assert!(blocked_threshold_met(3));
        assert!(!blocked_threshold_met(2));
        assert!(round_limit_message(32).contains("32 轮"));
        assert!(validate_block_reason("model-reported", "阻塞").is_ok());
        assert!(validate_block_reason("-bad", "x").is_err());
        assert!(validate_block_reason("a--b", "x").is_err());
        let _ = GoalOperation::Create;
    }
}
