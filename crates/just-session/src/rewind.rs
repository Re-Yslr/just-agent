//! JA-30 Rewind 纯逻辑：可见条目过滤、遮蔽计划、回退状态重建与 pi 活动分支用户消息解析。

use std::collections::{BTreeSet, HashMap, HashSet};

use just_contracts::{RewindGhostRound, RewindMarker, RewindState};
use serde_json::Value;

use crate::types::TranscriptEntry;

/// 对某个目标用户条目的遮蔽计划。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HiddenPlan {
    /// 目标在全部用户消息中的 1 起序号。
    pub target_round_index: u32,
    /// 目标在当前**可见**用户消息中的 1 起序号（用于与 pi 活动分支对齐；
    /// 回退后 pi 分支只保留可见前缀，不能拿含已隐藏项的总序号当下标）。
    pub visible_target_index: u32,
    /// 目标用户消息原文。
    pub target_text: String,
    /// 目标及之后所有当前可见条目的 id。
    pub hidden_entry_ids: Vec<String>,
    /// 被隐藏条目所属回合 id（升序去重）。
    pub hidden_turn_ids: Vec<u64>,
    /// 目标之前最后一个可见条目 id。
    pub last_visible_entry_id: Option<String>,
}

/// 遮蔽计划失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlanError {
    /// 条目不存在。
    NotFound,
    /// 条目存在但不是用户消息。
    NotUser,
    /// 条目已被回退隐藏。
    AlreadyHidden,
}

/// 全部回退标记隐藏的条目 id 集合。
pub(crate) fn hidden_set(markers: &[RewindMarker]) -> BTreeSet<String> {
    let mut hidden = BTreeSet::new();
    for marker in markers {
        hidden.extend(marker.hidden_entry_ids.iter().cloned());
    }
    hidden
}

/// 过滤出当前可见条目（保持 append 顺序）。
pub(crate) fn visible_entries(
    entries: &[TranscriptEntry],
    hidden: &BTreeSet<String>,
) -> Vec<TranscriptEntry> {
    entries.iter().filter(|entry| !hidden.contains(entry.id())).cloned().collect()
}

/// 全部用户消息中的 1 起序号（包含已隐藏条目，保证回退后轮次序号稳定）。
pub(crate) fn user_round_index(entries: &[TranscriptEntry], target_id: &str) -> Option<u32> {
    let mut index = 0u32;
    for entry in entries {
        if let TranscriptEntry::User { id, .. } = entry {
            index += 1;
            if id == target_id {
                return Some(index);
            }
        }
    }
    None
}

/// 计算把 `target_user_entry_id` 及其之后所有当前可见条目隐藏的计划。
pub(crate) fn plan_hidden(
    entries: &[TranscriptEntry],
    hidden: &BTreeSet<String>,
    target_user_entry_id: &str,
) -> Result<HiddenPlan, PlanError> {
    let Some(target_pos) = entries.iter().position(|entry| entry.id() == target_user_entry_id) else {
        return Err(PlanError::NotFound);
    };
    if hidden.contains(target_user_entry_id) {
        return Err(PlanError::AlreadyHidden);
    }
    let target_text = match &entries[target_pos] {
        TranscriptEntry::User { text, .. } => text.clone(),
        _ => return Err(PlanError::NotUser),
    };
    let visible: Vec<&TranscriptEntry> =
        entries.iter().filter(|entry| !hidden.contains(entry.id())).collect();
    let Some(visible_pos) = visible.iter().position(|entry| entry.id() == target_user_entry_id) else {
        return Err(PlanError::NotFound);
    };
    let hidden_entry_ids: Vec<String> =
        visible[visible_pos..].iter().map(|entry| entry.id().to_owned()).collect();
    let mut hidden_turn_ids: Vec<u64> = hidden_entry_ids
        .iter()
        .filter_map(|id| visible.iter().find(|entry| entry.id() == id).and_then(|entry| entry.turn_id()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    hidden_turn_ids.sort_unstable();
    let last_visible_entry_id = visible_pos.checked_sub(1).map(|idx| visible[idx].id().to_owned());
    let target_round_index = user_round_index(entries, target_user_entry_id).ok_or(PlanError::NotFound)?;
    let visible_target_index = visible
        .iter()
        .filter(|entry| matches!(entry, TranscriptEntry::User { .. }))
        .position(|entry| entry.id() == target_user_entry_id)
        .map(|index| index as u32 + 1)
        .ok_or(PlanError::NotFound)?;
    Ok(HiddenPlan {
        target_round_index,
        visible_target_index,
        target_text,
        hidden_entry_ids,
        hidden_turn_ids,
        last_visible_entry_id,
    })
}

/// 由 append-only 标记与完整条目重建回退状态（已撤回条目 + 未加载轮次）。
pub(crate) fn rewind_state(entries: &[TranscriptEntry], markers: &[RewindMarker]) -> RewindState {
    let mut reverted_entry_ids = Vec::new();
    let mut seen = HashSet::new();
    let mut ghost_rounds: Vec<RewindGhostRound> = Vec::new();
    for marker in markers {
        let mut round_entries: Vec<(&TranscriptEntry, u32)> = Vec::new();
        for id in &marker.hidden_entry_ids {
            if let Some(entry) = entries.iter().find(|entry| entry.id() == id) {
                if seen.insert(id.clone()) {
                    reverted_entry_ids.push(id.clone());
                }
                if let TranscriptEntry::User { id: user_id, turn_id, .. } = entry {
                    if let Some(round_index) = user_round_index(entries, user_id) {
                        let step_count = marker
                            .hidden_entry_ids
                            .iter()
                            .filter(|other| *other != user_id)
                            .filter_map(|other| entries.iter().find(|entry| entry.id() == other))
                            .filter(|entry| entry.turn_id() == Some(*turn_id))
                            .count() as u32;
                        round_entries.push((entry, round_index));
                        ghost_rounds.push(RewindGhostRound {
                            round_index,
                            entry_id: user_id.clone(),
                            step_count,
                        });
                    }
                }
            }
        }
        let _ = round_entries;
    }
    ghost_rounds.sort_by_key(|round| round.round_index);
    ghost_rounds.dedup_by(|left, right| left.entry_id == right.entry_id);
    RewindState {
        reverted_entry_ids,
        ghost_rounds,
        marker_count: markers.len() as u32,
        full_history_available: true,
    }
}

/// pi 会话活动分支上的一个用户消息条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PiUserEntry {
    /// pi session entry id。
    pub entry_id: String,
    /// 用户消息文本（pi 存储的原文）。
    pub text: String,
}

fn pi_message_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| {
                item.as_str().map(str::to_owned).or_else(|| {
                    (item.get("type").and_then(Value::as_str) == Some("text"))
                        .then(|| item.get("text").and_then(Value::as_str).map(str::to_owned))
                        .flatten()
                })
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// 解析 pi `get_entries` 响应 data：沿 `leafId` 的 parentId 链重建活动分支，按顺序返回用户消息。
pub(crate) fn pi_user_entries(data: &Value) -> Result<Vec<PiUserEntry>, String> {
    let entries = data
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| "pi get_entries 响应缺少 entries 数组".to_owned())?;
    let mut by_id: HashMap<&str, &Value> = HashMap::new();
    for entry in entries {
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            return Err("pi get_entries 条目缺少 id".to_owned());
        };
        by_id.insert(id, entry);
    }
    let leaf = data.get("leafId").and_then(Value::as_str);
    let Some(mut current) = leaf else {
        return Ok(Vec::new());
    };
    let mut chain: Vec<&Value> = Vec::new();
    let mut visited: HashSet<&str> = HashSet::new();
    loop {
        let Some(entry) = by_id.get(current).copied() else {
            return Err(format!("pi get_entries 的 leafId/父链引用了不存在的条目：{current}"));
        };
        if !visited.insert(current) {
            return Err("pi 会话树存在环".to_owned());
        }
        chain.push(entry);
        match entry.get("parentId").and_then(Value::as_str) {
            Some(parent) if !parent.is_empty() => current = parent,
            _ => break,
        }
    }
    chain.reverse();
    let mut out = Vec::new();
    for entry in chain {
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(message) = entry.get("message") else { continue };
        if message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let entry_id = entry.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        out.push(PiUserEntry { entry_id, text: pi_message_text(message) });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::EntryStatus;
    use just_contracts::{RewindFileReport, RewindMode};

    fn user(id: &str, turn: u64, text: &str) -> TranscriptEntry {
        TranscriptEntry::User { id: id.into(), turn_id: turn, text: text.into(), at_ms: 1 }
    }

    fn assistant(id: &str, turn: u64, text: &str) -> TranscriptEntry {
        TranscriptEntry::Assistant {
            id: id.into(),
            turn_id: turn,
            text: text.into(),
            status: EntryStatus::Complete,
            at_ms: 1,
            updated_at: 1,
        }
    }

    fn marker(id: u64, target: &str, hidden: &[&str], round: u32) -> RewindMarker {
        RewindMarker {
            id,
            conversation_id: "c".into(),
            target_user_entry_id: target.into(),
            target_pi_entry_id: None,
            target_round_index: round,
            target_text: String::new(),
            mode: RewindMode::Conversation,
            hidden_entry_ids: hidden.iter().map(|id| (*id).to_owned()).collect(),
            hidden_turn_ids: Vec::new(),
            files: RewindFileReport::not_requested(),
            session_path_before: None,
            session_path_after: None,
            created_at: 1,
        }
    }

    #[test]
    fn plan_hidden_hides_target_and_everything_after_visible() {
        let entries = vec![
            user("u1", 1, "第一问"),
            assistant("a1", 1, "第一答"),
            user("u2", 2, "第二问"),
            assistant("a2", 2, "第二答"),
            user("u3", 3, "第三问"),
        ];
        let hidden = BTreeSet::new();
        let plan = plan_hidden(&entries, &hidden, "u2").unwrap();
        assert_eq!(plan.target_round_index, 2);
        assert_eq!(plan.visible_target_index, 2);
        assert_eq!(plan.target_text, "第二问");
        assert_eq!(plan.hidden_entry_ids, vec!["u2", "a2", "u3"]);
        assert_eq!(plan.hidden_turn_ids, vec![2, 3]);
        assert_eq!(plan.last_visible_entry_id.as_deref(), Some("a1"));
        assert_eq!(plan_hidden(&entries, &hidden, "u1").unwrap().last_visible_entry_id, None);
        assert_eq!(plan_hidden(&entries, &hidden, "a1"), Err(PlanError::NotUser));
        assert_eq!(plan_hidden(&entries, &hidden, "missing"), Err(PlanError::NotFound));
        let hidden: BTreeSet<String> = ["u2".to_owned()].into_iter().collect();
        assert_eq!(plan_hidden(&entries, &hidden, "u2"), Err(PlanError::AlreadyHidden));
        assert_eq!(visible_entries(&entries, &hidden).len(), 4);
    }

    #[test]
    fn plan_hidden_maps_visible_target_after_rewind_and_new_message() {
        // u1,u2,u3 → 回退到 u2（隐藏 u2,a2,u3,a3）→ 新增 u4,a4 → 再回退到 u4。
        let entries = vec![
            user("u1", 1, "一"),
            assistant("a1", 1, "答一"),
            user("u2", 2, "二"),
            assistant("a2", 2, "答二"),
            user("u3", 3, "三"),
            assistant("a3", 3, "答三"),
            user("u4", 4, "回退后新增"),
            assistant("a4", 4, "新答"),
        ];
        let hidden: BTreeSet<String> = ["u2", "a2", "u3", "a3"].into_iter().map(str::to_owned).collect();
        let plan = plan_hidden(&entries, &hidden, "u4").unwrap();
        // 对外轮次序号保持稳定（含历史隐藏项）：u4 是第 4 条用户消息。
        assert_eq!(plan.target_round_index, 4);
        // pi 活动分支只有可见前缀 [u1, u4]：u4 是第 2 条可见用户消息。
        assert_eq!(plan.visible_target_index, 2);
        assert_eq!(plan.hidden_entry_ids, vec!["u4", "a4"]);
        assert_eq!(plan.hidden_turn_ids, vec![4]);
        assert_eq!(plan.last_visible_entry_id.as_deref(), Some("a1"));

        let plan_u1 = plan_hidden(&entries, &hidden, "u1").unwrap();
        assert_eq!(plan_u1.target_round_index, 1);
        assert_eq!(plan_u1.visible_target_index, 1);
        let plan_u2 = plan_hidden(&entries, &hidden, "u2");
        assert_eq!(plan_u2, Err(PlanError::AlreadyHidden));
    }

    #[test]
    fn plan_hidden_second_rewind_includes_entries_added_after_first_rewind() {
        let entries = vec![
            user("u1", 1, "一"),
            assistant("a1", 1, "答一"),
            user("u2", 2, "二"),
            assistant("a2", 2, "答二"),
            user("u3", 3, "回退后新增"),
            assistant("a3", 3, "新答"),
        ];
        let markers = vec![marker(1, "u2", &["u2", "a2"], 2)];
        let hidden = hidden_set(&markers);
        // u3/a3 在第一次回退后追加，仍可见；回退到 u1 时应一并隐藏。
        let plan = plan_hidden(&entries, &hidden, "u1").unwrap();
        assert_eq!(plan.hidden_entry_ids, vec!["u1", "a1", "u3", "a3"]);
        assert_eq!(plan.hidden_turn_ids, vec![1, 3]);
        let mut markers = markers;
        markers.push(marker(2, "u1", &["u1", "a1", "u3", "a3"], 1));
        let state = rewind_state(&entries, &markers);
        assert_eq!(state.reverted_entry_ids, vec!["u2", "a2", "u1", "a1", "u3", "a3"]);
        assert_eq!(state.marker_count, 2);
        assert!(state.full_history_available);
        assert_eq!(state.ghost_rounds.len(), 3);
        let r1 = state.ghost_rounds.iter().find(|r| r.entry_id == "u1").unwrap();
        assert_eq!((r1.round_index, r1.step_count), (1, 1));
        let r2 = state.ghost_rounds.iter().find(|r| r.entry_id == "u2").unwrap();
        assert_eq!((r2.round_index, r2.step_count), (2, 1));
        let r3 = state.ghost_rounds.iter().find(|r| r.entry_id == "u3").unwrap();
        assert_eq!((r3.round_index, r3.step_count), (3, 1));
    }

    #[test]
    fn pi_user_entries_follow_active_leaf_branch_only() {
        let data = serde_json::json!({
            "leafId": "e4",
            "entries": [
                {"type": "message", "id": "e1", "parentId": null, "message": {"role": "user", "content": "第一问"}},
                {"type": "message", "id": "e2", "parentId": "e1", "message": {"role": "assistant", "content": [{"type": "text", "text": "答"}]}},
                {"type": "message", "id": "e3", "parentId": "e2", "message": {"role": "user", "content": [{"type": "text", "text": "第二问"}]}},
                {"type": "message", "id": "e4", "parentId": "e3", "message": {"role": "assistant", "content": "答二"}},
                {"type": "message", "id": "e-abandoned", "parentId": "e2", "message": {"role": "user", "content": "废弃分支"}},
                {"type": "custom", "id": "c1", "parentId": "e4"}
            ]
        });
        let users = pi_user_entries(&data).unwrap();
        assert_eq!(users.len(), 2);
        assert_eq!(users[0].entry_id, "e1");
        assert_eq!(users[0].text, "第一问");
        assert_eq!(users[1].entry_id, "e3");
        assert_eq!(users[1].text, "第二问");
        let empty = serde_json::json!({"leafId": null, "entries": []});
        assert!(pi_user_entries(&empty).unwrap().is_empty());
        let bad = serde_json::json!({"leafId": "nope", "entries": []});
        assert!(pi_user_entries(&bad).is_err());
        let cyclic = serde_json::json!({"leafId": "a", "entries": [
            {"type": "message", "id": "a", "parentId": "b"},
            {"type": "message", "id": "b", "parentId": "a"}
        ]});
        assert!(pi_user_entries(&cyclic).is_err());
        assert!(pi_user_entries(&serde_json::json!({"leafId": null})).is_err());
    }
}
