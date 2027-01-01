//! 纯逻辑的范围 / 覆盖规则：resolve_effective 与 evaluate_override。
//!
//! 严格优先级（CONTRACTS.md 的唯一版本）：
//! 1. 工作区对该 capability 的显式 override（On/Off）
//! 2. 该工作区任一已启用组包含此 capability
//! 3. 全局对该 capability 的显式 override
//! 4. 任一全局已启用组包含此 capability
//! 5. 默认关
//!
//! 组只是“加入”的 OR，不会压过同层及更高层的显式 Off；组的启用状态来自它自己
//! scope 上的 group override（Override::On 才算启用，Inherit/无行/Off 都算没启用）。

use std::collections::HashSet;

use just_contracts::{
    EffectiveDecision, EffectiveSource, Group, GroupMember, Id, Override, Scope, ServiceError, ServiceResult,
    Timestamp,
};
use serde::{Deserialize, Serialize};

/// scope_overrides.target_kind：覆盖对象是单个 capability 还是 group 的启用开关。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverrideTargetKind {
    /// 覆盖对象是某个 capability 的直接开关。
    Capability,
    /// 覆盖对象是某个组的启用开关。
    Group,
}

impl OverrideTargetKind {
    /// 数据库里的字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Capability => "capability",
            Self::Group => "group",
        }
    }

    /// 从数据库字符串解析；无效值返回 None（调用方转成可读的 InvalidInput）。
    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw {
            "capability" => Some(Self::Capability),
            "group" => Some(Self::Group),
            _ => None,
        }
    }
}

/// scope_overrides 的一个已解析记录（service 类型，不进入 just-contracts）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeOverride {
    /// 这条覆盖的作用域：Global 或 Workspace(id)。
    pub scope: Scope,
    /// 覆盖对象类型：某个 capability 的直接开关，或某个 group 的启用开关。
    pub target_kind: OverrideTargetKind,
    /// capability id 或 group id。
    pub target_id: Id,
    /// Inherit = 没有决定（等同缺行）；On/Off = 显式。
    pub value: Override,
    /// 最近更新 UTC 毫秒。
    pub updated_at: Timestamp,
}

/// 给上层显示“为什么这个能力生效”的说明（evaluate_override 的返回值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverrideEvaluation {
    /// 被评估的 capability id。
    pub capability_id: Id,
    /// 评估时使用的 workspace（None 表示只看全局层）。
    pub workspace_id: Option<Id>,
    /// 最终命中结果（与 resolve_effective 完全一致）。
    pub decision: EffectiveDecision,
    /// 工作区层显式 override 的原值（无则 Inherit）。
    pub workspace_explicit: Override,
    /// 全局层显式 override 的原值（无则 Inherit）。
    pub global_explicit: Override,
    /// 包含该 capability 的全部组（按 group_id 升序），便于解释组为什么生效或不生效。
    pub groups: Vec<GroupEvaluation>,
}

impl OverrideEvaluation {
    /// 一条可读中文说明：例如“工作区显式设置”“全局显式设置”
    /// “工作区组：前端（g-1）”“全局组：后端（g-2）”“默认关闭”。
    pub fn explanation_zh(&self) -> String {
        match &self.decision.source {
            EffectiveSource::WorkspaceGroup(id) => match self.groups.iter().find(|g| &g.group_id == id) {
                Some(group) => format!("工作区组：{}（{}）", group.name, id),
                None => self.decision.source.label_zh(),
            },
            EffectiveSource::GlobalGroup(id) => match self.groups.iter().find(|g| &g.group_id == id) {
                Some(group) => format!("全局组：{}（{}）", group.name, id),
                None => self.decision.source.label_zh(),
            },
            other => other.label_zh(),
        }
    }
}

/// 一个包含该 capability 的组的启用情况。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupEvaluation {
    /// 组 id。
    pub group_id: Id,
    /// 组显示名。
    pub name: String,
    /// 组自身所属 scope。
    pub scope: Scope,
    /// 组的 scope override 原值（无行/Inherit 都为 Inherit）。
    pub group_override: Override,
    /// 组是否启用：只有 group_override == On 才为 true（Inherit 视为关）。
    pub enabled: bool,
    /// 该组是否作用于当前 workspace 上下文（Global 或同一 workspace；无 workspace 时只有 Global）。
    pub applicable: bool,
    /// 是否最终获胜（它的 id 就是 decision.source 的 group id）。
    pub winning: bool,
}

fn latest_capability_override(scope: &Scope, capability_id: &str, overrides: &[ScopeOverride]) -> Override {
    overrides
        .iter()
        .filter(|o| {
            o.target_kind == OverrideTargetKind::Capability
                && o.target_id == capability_id
                && &o.scope == scope
        })
        .max_by_key(|o| o.updated_at)
        .map_or(Override::Inherit, |o| o.value)
}

fn group_override(group: &Group, overrides: &[ScopeOverride]) -> Override {
    overrides
        .iter()
        .filter(|o| {
            o.target_kind == OverrideTargetKind::Group && o.target_id == group.id && o.scope == group.scope
        })
        .max_by_key(|o| o.updated_at)
        .map_or(Override::Inherit, |o| o.value)
}

fn group_contains(group_id: &str, capability_id: &str, members: &[GroupMember]) -> bool {
    members.iter().any(|m| m.group_id == group_id && m.capability_id == capability_id)
}

/// 该组是否在给定的 workspace 上下文里可参与比较。
fn group_applicable(group: &Group, workspace_id: Option<&str>) -> bool {
    match &group.scope {
        Scope::Global => true,
        Scope::Workspace(id) => workspace_id.is_some_and(|ws| id == ws),
    }
}

fn winning_group<'a>(
    groups: &'a [Group],
    members: &[GroupMember],
    overrides: &[ScopeOverride],
    capability_id: &str,
    workspace_id: Option<&str>,
    global: bool,
) -> Option<&'a Group> {
    // 稳定顺序：按 group.id 的 Unicode 码点字典序取第一个。只取已启用的组。
    groups
        .iter()
        .filter(|g| {
            let is_global = matches!(g.scope, Scope::Global);
            let is_workspace = workspace_id.is_some_and(|ws| g.scope == Scope::Workspace(ws.to_owned()));
            let in_layer = if global { is_global } else { is_workspace };
            in_layer
                && group_override(g, overrides) == Override::On
                && group_contains(&g.id, capability_id, members)
        })
        .min_by(|a, b| a.id.cmp(&b.id))
}

/// 纯函数：按固定优先级求一个 capability 在某 workspace 下的生效决定。
///
/// workspace_id 为 None 时只计算全局层（工作区层跳过）。groups、members、
/// overrides 可以是全量快照；函数会自行过滤属性和归属，不会让别的工作区的
/// 数据生效。悬空 member（group 不在 groups 里）自然被忽略。
pub fn resolve_effective(
    capability_id: &str,
    workspace_id: Option<&str>,
    groups: &[Group],
    members: &[GroupMember],
    overrides: &[ScopeOverride],
) -> EffectiveDecision {
    // ① 工作区显式 override
    if let Some(ws) = workspace_id.filter(|s| !s.is_empty()) {
        let value = latest_capability_override(&Scope::Workspace(ws.to_owned()), capability_id, overrides);
        match value {
            Override::On => {
                return EffectiveDecision { enabled: true, source: EffectiveSource::WorkspaceExplicit }
            }
            Override::Off => {
                return EffectiveDecision { enabled: false, source: EffectiveSource::WorkspaceExplicit }
            }
            Override::Inherit => {}
        }
        // ② 该工作区任一已启用的组包含此 capability
        if let Some(group) = winning_group(groups, members, overrides, capability_id, Some(ws), false) {
            return EffectiveDecision {
                enabled: true,
                source: EffectiveSource::WorkspaceGroup(group.id.clone()),
            };
        }
    }

    // ③ 全局显式 override
    match latest_capability_override(&Scope::Global, capability_id, overrides) {
        Override::On => return EffectiveDecision { enabled: true, source: EffectiveSource::GlobalExplicit },
        Override::Off => {
            return EffectiveDecision { enabled: false, source: EffectiveSource::GlobalExplicit }
        }
        Override::Inherit => {}
    }

    // ④ 任一全局已启用的组包含此 capability
    if let Some(group) = winning_group(groups, members, overrides, capability_id, workspace_id, true) {
        return EffectiveDecision { enabled: true, source: EffectiveSource::GlobalGroup(group.id.clone()) };
    }

    // ⑤ 默认关
    EffectiveDecision { enabled: false, source: EffectiveSource::Default }
}

/// 纯函数：给出和 resolve_effective 同样的 decision，同时返回逐层原因供 UI 显示。
///
/// 会列出包含该 capability 的所有组：group_override 是原值，enabled 只在有
/// group 的 On override 时为 true，applicable 表示是否在当前 workspace 上下文，
/// winning 标出最终获胜来源。也容忍快照里的悬空 member（不在 groups 里的 group id 被忽略）。
pub fn evaluate_override(
    capability_id: &str,
    workspace_id: Option<&str>,
    groups: &[Group],
    members: &[GroupMember],
    overrides: &[ScopeOverride],
) -> OverrideEvaluation {
    let decision = resolve_effective(capability_id, workspace_id, groups, members, overrides);
    let workspace_explicit = workspace_id.filter(|s| !s.is_empty()).map_or(Override::Inherit, |ws| {
        latest_capability_override(&Scope::Workspace(ws.to_owned()), capability_id, overrides)
    });
    let global_explicit = latest_capability_override(&Scope::Global, capability_id, overrides);

    let mut seen: HashSet<&str> = HashSet::new();
    let mut evals: Vec<GroupEvaluation> = Vec::new();
    for group in groups {
        if !group_contains(&group.id, capability_id, members) || !seen.insert(group.id.as_str()) {
            continue;
        }
        let value = group_override(group, overrides);
        let enabled = value == Override::On;
        let winning = match &decision.source {
            EffectiveSource::WorkspaceGroup(id) | EffectiveSource::GlobalGroup(id) => id == &group.id,
            _ => false,
        };
        evals.push(GroupEvaluation {
            group_id: group.id.clone(),
            name: group.name.clone(),
            scope: group.scope.clone(),
            group_override: value,
            enabled,
            applicable: group_applicable(group, workspace_id),
            winning,
        });
    }
    evals.sort_by(|a, b| a.group_id.cmp(&b.group_id));

    OverrideEvaluation {
        capability_id: capability_id.to_owned(),
        workspace_id: workspace_id.map(str::to_owned),
        decision,
        workspace_explicit,
        global_explicit,
        groups: evals,
    }
}

/// 校验一个 Scope 是否结构合法（Workspace id 不能为空）。
pub fn validate_scope(scope: &Scope) -> ServiceResult<()> {
    match scope {
        Scope::Global => Ok(()),
        Scope::Workspace(id) if id.trim().is_empty() => {
            Err(ServiceError::invalid_input("工作区作用域的 workspace_id 不能为空"))
        }
        Scope::Workspace(_) => Ok(()),
    }
}
