//! 生效判定的中文来源说明（严格复用 just-store 的 `evaluate_override` / `resolve_effective` 结果）。

use just_contracts::{EffectiveDecision, EffectiveSource, Override};
use just_store::OverrideEvaluation;
use serde::{Deserialize, Serialize};

/// 生效判定 + 中文来源说明 + 各层原始覆盖值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveResolution {
    /// store 纯函数给出的最终决定（enabled + source）。
    pub decision: EffectiveDecision,
    /// 徽标用中文来源，例如“工作区显式开启”“全局组 前端”“默认关闭”。
    pub source_label_zh: String,
    /// 更完整的中文解释。
    pub explanation_zh: String,
    /// 工作区层显式覆盖原值（无则 Inherit）。
    pub workspace_explicit: Override,
    /// 全局层显式覆盖原值（无则 Inherit）。
    pub global_explicit: Override,
    /// 包含该 capability 的所有组（含不适用或未启用的组，便于解释）。
    pub groups: Vec<just_store::GroupEvaluation>,
}

impl EffectiveResolution {
    /// 从 store 的 `OverrideEvaluation` 构造，不改变任何判定。
    pub fn from_evaluation(evaluation: OverrideEvaluation) -> Self {
        let source_label_zh = describe_source_zh(&evaluation.decision, &evaluation.groups);
        let explanation_zh = explain_resolution_zh(&evaluation.decision, &evaluation.groups);
        Self {
            decision: evaluation.decision,
            source_label_zh,
            explanation_zh,
            workspace_explicit: evaluation.workspace_explicit,
            global_explicit: evaluation.global_explicit,
            groups: evaluation.groups,
        }
    }

    /// 是否最终生效。
    pub fn enabled(&self) -> bool {
        self.decision.enabled
    }
}

fn group_name_zh(groups: &[just_store::GroupEvaluation], group_id: &str) -> String {
    groups
        .iter()
        .find(|group| group.group_id == group_id)
        .map(|group| group.name.clone())
        .unwrap_or_else(|| group_id.to_string())
}

/// 把 `EffectiveDecision` 转成中文来源徽标文案。
///
/// 优先级（just-store 纯函数，唯一真源）：
/// 工作区显式 > 工作区已启用组 > 全局显式 > 全局已启用组 > 默认关。
pub fn describe_source_zh(decision: &EffectiveDecision, groups: &[just_store::GroupEvaluation]) -> String {
    match &decision.source {
        EffectiveSource::WorkspaceExplicit => {
            if decision.enabled {
                "工作区显式开启".to_string()
            } else {
                "工作区显式关闭".to_string()
            }
        }
        EffectiveSource::GlobalExplicit => {
            if decision.enabled {
                "全局显式开启".to_string()
            } else {
                "全局显式关闭".to_string()
            }
        }
        EffectiveSource::WorkspaceGroup(group_id) => {
            format!("工作区组 {}", group_name_zh(groups, group_id))
        }
        EffectiveSource::GlobalGroup(group_id) => {
            format!("全局组 {}", group_name_zh(groups, group_id))
        }
        EffectiveSource::Default => "默认关闭".to_string(),
    }
}

/// 生成“为什么生效/不生效”的中文说明。
pub fn explain_resolution_zh(decision: &EffectiveDecision, groups: &[just_store::GroupEvaluation]) -> String {
    let label = describe_source_zh(decision, groups);
    let reason = match &decision.source {
        EffectiveSource::WorkspaceExplicit => {
            if decision.enabled {
                "工作区对该项设置了显式开启，优先于工作区组、全局设置与默认值。"
            } else {
                "工作区对该项设置了显式关闭，优先于工作区组、全局设置与默认值。"
            }
        }
        EffectiveSource::WorkspaceGroup(group_id) => {
            return format!("{label}：工作区已启用的组「{}」包含此项。", group_name_zh(groups, group_id));
        }
        EffectiveSource::GlobalExplicit => {
            if decision.enabled {
                "工作区层没有显式开关，也没有已启用的工作区组包含此项；全局显式开启生效。"
            } else {
                "工作区层没有显式开关，也没有已启用的工作区组包含此项；全局显式关闭生效。"
            }
        }
        EffectiveSource::GlobalGroup(group_id) => {
            return format!("{label}：全局已启用的组「{}」包含此项。", group_name_zh(groups, group_id));
        }
        EffectiveSource::Default => "没有显式开启，也没有已启用的适用组包含此项。",
    };
    format!("{label}：{reason}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use just_contracts::EffectiveSource;
    use just_store::GroupEvaluation;

    fn group(id: &str, name: &str) -> GroupEvaluation {
        GroupEvaluation {
            group_id: id.to_string(),
            name: name.to_string(),
            scope: just_contracts::Scope::Global,
            group_override: Override::On,
            enabled: true,
            applicable: true,
            winning: true,
        }
    }

    #[test]
    fn chinese_labels_cover_every_source() {
        let groups = vec![group("g-1", "前端")];
        let decision = |enabled, source| EffectiveDecision { enabled, source };
        assert_eq!(
            describe_source_zh(&decision(true, EffectiveSource::WorkspaceExplicit), &groups),
            "工作区显式开启"
        );
        assert_eq!(
            describe_source_zh(&decision(false, EffectiveSource::WorkspaceExplicit), &groups),
            "工作区显式关闭"
        );
        assert_eq!(
            describe_source_zh(&decision(true, EffectiveSource::WorkspaceGroup("g-1".into())), &groups),
            "工作区组 前端"
        );
        assert_eq!(
            describe_source_zh(&decision(true, EffectiveSource::GlobalExplicit), &groups),
            "全局显式开启"
        );
        assert_eq!(
            describe_source_zh(&decision(true, EffectiveSource::GlobalGroup("g-1".into())), &groups),
            "全局组 前端"
        );
        assert_eq!(describe_source_zh(&decision(false, EffectiveSource::Default), &groups), "默认关闭");
        assert!(
            explain_resolution_zh(&decision(true, EffectiveSource::GlobalGroup("g-1".into())), &groups)
                .contains("全局组 前端")
        );
    }
}
