//! Dispatch 草稿槽校验：未知/重复/缺失/成功。
//!
//! Agent 在同一回合里多次调用分发工具；每次提交都先查草稿：
//! 未知目标、重复填槽、空提示词立即返回可纠正错误；回合结束时必须全部目标
//! 恰好各有一条非空提示词，否则本次 Run 进入可继续的中断/错误。
//!
//! 所有对外错误统一用 `just_contracts::ServiceError`（`code()` / `message()`）；
//! 多错误 API 返回 `Vec<ServiceError>`。

use std::collections::HashSet;

use just_contracts::ServiceError;
use serde::{Deserialize, Serialize};

/// 一条已填入的分发槽。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchSlot {
    pub target: String,
    pub prompt: String,
}

impl DispatchSlot {
    /// 构造槽。
    pub fn new(target: impl Into<String>, prompt: impl Into<String>) -> Self {
        Self { target: target.into(), prompt: prompt.into() }
    }
}

fn unknown_target(target: &str) -> ServiceError {
    ServiceError::invalid_input(format!("未知的分发目标 `{target}`"))
}

fn duplicate_slot(target: &str) -> ServiceError {
    ServiceError::conflict(format!("分发目标 `{target}` 已经填过，不能重复"))
}

fn duplicate_fixed_target(target: &str) -> ServiceError {
    ServiceError::conflict(format!("分发节点固定目标 `{target}` 重复"))
}

fn empty_prompt(target: &str) -> ServiceError {
    ServiceError::invalid_input(format!("分发目标 `{target}` 的提示词不能为空"))
}

fn missing_target(target: &str) -> ServiceError {
    ServiceError::invalid_input(format!("分发目标 `{target}` 还没有收到提示词"))
}

/// 一个分发节点的草稿：固定目标名单 + 已填槽（提交顺序）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DispatchDraft {
    /// 有序目标名单（来自 Dispatch 节点配置；必须唯一）。
    pub targets: Vec<String>,
    /// 已填槽（按提交顺序；完成校验后按 targets 顺序交付）。
    pub slots: Vec<DispatchSlot>,
}

impl DispatchDraft {
    /// 用固定目标名单新建空草稿。
    ///
    /// 为兼容反序列化/构造便利，`new` 不返回 Result；重复 targets 会在
    /// `validate_targets` / `validate_complete` / `submit` / `is_complete` 中被拒绝。
    /// 需要立即拒绝时用 [`Self::try_new`]。
    pub fn new(targets: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self { targets: targets.into_iter().map(Into::into).collect(), slots: Vec::new() }
    }

    /// 新建并立即校验固定目标名单（重复目标返回全部错误）。
    pub fn try_new(targets: impl IntoIterator<Item = impl Into<String>>) -> Result<Self, Vec<ServiceError>> {
        let draft = Self::new(targets);
        draft.validate_targets()?;
        Ok(draft)
    }

    /// 校验固定目标名单自身：重复目标返回错误。
    pub fn validate_targets(&self) -> Result<(), Vec<ServiceError>> {
        validate_dispatch_targets(&self.targets)
    }

    /// 从目标名单与已有槽恢复草稿（例如从检查点继续；完成时再校验）。
    pub fn from_parts(targets: Vec<String>, slots: Vec<DispatchSlot>) -> Self {
        Self { targets, slots }
    }

    /// 尚未填写的目标（按 targets 顺序）。
    pub fn missing_targets(&self) -> Vec<String> {
        self.targets
            .iter()
            .filter(|target| !self.slots.iter().any(|slot| &slot.target == *target))
            .cloned()
            .collect()
    }

    /// 是否存在某个目标的槽。
    pub fn has_target(&self, target: &str) -> bool {
        self.slots.iter().any(|slot| slot.target == target)
    }

    /// 提交一条 (target, prompt)。
    ///
    /// 未知目标、固定 targets 重复、重复填槽、空提示词**一次返回全部错误**且不修改草稿。
    pub fn submit(
        &mut self,
        target: impl Into<String>,
        prompt: impl Into<String>,
    ) -> Result<(), Vec<ServiceError>> {
        let target = target.into();
        let prompt = prompt.into();
        let mut errors = Vec::new();
        if let Err(target_errors) = self.validate_targets() {
            extend_unique(&mut errors, target_errors);
        }
        if !self.targets.iter().any(|candidate| candidate == &target) {
            push_unique(&mut errors, unknown_target(&target));
        }
        if self.has_target(&target) {
            push_unique(&mut errors, duplicate_slot(&target));
        }
        if prompt.trim().is_empty() {
            push_unique(&mut errors, empty_prompt(&target));
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        self.slots.push(DispatchSlot { target, prompt });
        Ok(())
    }

    /// 草稿是否已经全部填齐且合法。
    pub fn is_complete(&self) -> bool {
        self.validate_complete().is_ok()
    }

    /// 完成校验：成功返回按 targets 顺序排好的槽；否则返回全部错误（含缺失目标）。
    pub fn validate_complete(&self) -> Result<Vec<DispatchSlot>, Vec<ServiceError>> {
        validate_dispatch_slots(&self.targets, &self.slots)
    }
}

fn push_unique(errors: &mut Vec<ServiceError>, error: ServiceError) {
    if !errors.contains(&error) {
        errors.push(error);
    }
}

fn extend_unique(errors: &mut Vec<ServiceError>, more: Vec<ServiceError>) {
    for error in more {
        push_unique(errors, error);
    }
}

/// 校验固定目标名单自身：重复目标返回全部错误。
pub fn validate_dispatch_targets(targets: &[String]) -> Result<(), Vec<ServiceError>> {
    let mut errors = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for target in targets {
        if !seen.insert(target.as_str()) {
            push_unique(&mut errors, duplicate_fixed_target(target));
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

/// 纯函数：校验一组槽能否完成分发。
///
/// 成功时返回**按 targets 顺序**排列的槽（不受提交顺序影响）；
/// 失败时返回固定目标重复、未知目标、重复目标、空提示词与缺失目标的全部错误。
/// 未知目标的槽如果提示词为空，也会同时返回 EmptyPrompt（`invalid_input`）。
pub fn validate_dispatch_slots(
    targets: &[String],
    slots: &[DispatchSlot],
) -> Result<Vec<DispatchSlot>, Vec<ServiceError>> {
    let mut errors = Vec::new();
    if let Err(target_errors) = validate_dispatch_targets(targets) {
        extend_unique(&mut errors, target_errors);
    }

    let mut seen: HashSet<&str> = HashSet::new();
    for slot in slots {
        let known = targets.iter().any(|target| target == &slot.target);
        if !known {
            push_unique(&mut errors, unknown_target(&slot.target));
        } else if !seen.insert(slot.target.as_str()) {
            push_unique(&mut errors, duplicate_slot(&slot.target));
        }
        if slot.prompt.trim().is_empty() {
            push_unique(&mut errors, empty_prompt(&slot.target));
        }
    }

    let mut missing_reported: HashSet<&str> = HashSet::new();
    for target in targets {
        if !seen.contains(target.as_str()) && missing_reported.insert(target.as_str()) {
            push_unique(&mut errors, missing_target(target));
        }
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    let mut ordered = Vec::with_capacity(targets.len());
    for target in targets {
        if let Some(slot) = slots.iter().find(|slot| &slot.target == target) {
            ordered.push(slot.clone());
        }
    }
    Ok(ordered)
}
