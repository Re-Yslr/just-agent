#![allow(clippy::cloned_ref_to_slice_refs, clippy::bool_assert_comparison)]

use just_contracts::{EffectiveDecision, EffectiveSource, Group, GroupMember, Override, Scope};
use just_store::{evaluate_override, resolve_effective, validate_scope, OverrideTargetKind, ScopeOverride};

fn group(id: &str, scope: Scope) -> Group {
    Group {
        id: id.to_owned(),
        name: format!("组 {id}"),
        description: String::new(),
        scope,
        created_at: 0,
        updated_at: 0,
    }
}

fn member(group_id: &str, capability_id: &str) -> GroupMember {
    GroupMember { group_id: group_id.to_owned(), capability_id: capability_id.to_owned() }
}

fn ov(scope: Scope, target_kind: OverrideTargetKind, target_id: &str, value: Override) -> ScopeOverride {
    ScopeOverride { scope, target_kind, target_id: target_id.to_owned(), value, updated_at: 0 }
}

fn cap_ov(scope: Scope, capability_id: &str, value: Override) -> ScopeOverride {
    ov(scope, OverrideTargetKind::Capability, capability_id, value)
}

fn grp_ov(group: &Group, value: Override) -> ScopeOverride {
    ov(group.scope.clone(), OverrideTargetKind::Group, &group.id, value)
}

fn ws(id: &str) -> Scope {
    Scope::Workspace(id.to_owned())
}

fn decision(enabled: bool, source: EffectiveSource) -> EffectiveDecision {
    EffectiveDecision { enabled, source }
}

#[test]
fn default_is_disabled_with_default_source() {
    assert_eq!(
        resolve_effective("cap", Some("w1"), &[], &[], &[]),
        decision(false, EffectiveSource::Default)
    );
    assert_eq!(resolve_effective("cap", None, &[], &[], &[]), decision(false, EffectiveSource::Default));
}

#[test]
fn workspace_explicit_on_and_off_win_over_all_lower_layers() {
    let g = group("g1", ws("w1"));
    let members = vec![member("g1", "cap")];
    let top = vec![g.clone(), group("gg", Scope::Global)];
    let with_top_on = vec![grp_ov(&g, Override::On), grp_ov(&top[1], Override::On)];

    let on = resolve_effective(
        "cap",
        Some("w1"),
        &top,
        &members,
        &[
            cap_ov(ws("w1"), "cap", Override::On),
            cap_ov(Scope::Global, "cap", Override::Off),
            grp_ov(&g, Override::On),
        ],
    );
    assert_eq!(on, decision(true, EffectiveSource::WorkspaceExplicit));

    let off = resolve_effective(
        "cap",
        Some("w1"),
        &top,
        &members,
        &[
            cap_ov(ws("w1"), "cap", Override::Off),
            cap_ov(Scope::Global, "cap", Override::On),
            grp_ov(&g, Override::On),
        ],
    );
    assert_eq!(off, decision(false, EffectiveSource::WorkspaceExplicit));
    let _ = with_top_on;
}

#[test]
fn workspace_group_enabled_wins_and_beats_global_explicit_off() {
    let g = group("wg", ws("w1"));
    let out = resolve_effective(
        "cap",
        Some("w1"),
        &[g.clone()],
        &[member("wg", "cap")],
        &[grp_ov(&g, Override::On), cap_ov(Scope::Global, "cap", Override::Off)],
    );
    assert_eq!(out, decision(true, EffectiveSource::WorkspaceGroup("wg".into())));
}

#[test]
fn global_explicit_off_beats_global_group_on_but_workspace_group_still_wins() {
    // 工作区组启但全局显式关 → 开（来自契约的必测例子）
    let wg = group("wg", ws("w1"));
    let gg = group("gg", Scope::Global);
    let members = vec![member("wg", "cap"), member("gg", "cap")];
    let out = resolve_effective(
        "cap",
        Some("w1"),
        &[wg.clone(), gg.clone()],
        &members,
        &[grp_ov(&wg, Override::On), grp_ov(&gg, Override::On), cap_ov(Scope::Global, "cap", Override::Off)],
    );
    assert_eq!(out, decision(true, EffectiveSource::WorkspaceGroup("wg".into())));

    // 若没有工作区组，全局显式关 = 关，即使全局组启
    let out2 = resolve_effective(
        "cap",
        Some("w1"),
        &[gg.clone()],
        &[member("gg", "cap")],
        &[grp_ov(&gg, Override::On), cap_ov(Scope::Global, "cap", Override::Off)],
    );
    assert_eq!(out2, decision(false, EffectiveSource::GlobalExplicit));
}

#[test]
fn global_group_on_is_overridden_by_workspace_explicit_off() {
    // 全局组启但工作区显式关 → 关
    let wg = group("wg", ws("w1"));
    let gg = group("gg", Scope::Global);
    let out = resolve_effective(
        "cap",
        Some("w1"),
        &[wg.clone(), gg.clone()],
        &[member("wg", "cap"), member("gg", "cap")],
        &[grp_ov(&wg, Override::On), grp_ov(&gg, Override::On), cap_ov(ws("w1"), "cap", Override::Off)],
    );
    assert_eq!(out, decision(false, EffectiveSource::WorkspaceExplicit));
}

#[test]
fn global_explicit_and_global_group_layers() {
    let gg = group("gg", Scope::Global);
    let members = vec![member("gg", "cap")];

    assert_eq!(
        resolve_effective("cap", None, &[], &[], &[cap_ov(Scope::Global, "cap", Override::On)]),
        decision(true, EffectiveSource::GlobalExplicit)
    );
    assert_eq!(
        resolve_effective("cap", None, &[], &[], &[cap_ov(Scope::Global, "cap", Override::Off)]),
        decision(false, EffectiveSource::GlobalExplicit)
    );
    assert_eq!(
        resolve_effective("cap", None, &[gg.clone()], &members, &[grp_ov(&gg, Override::On)]),
        decision(true, EffectiveSource::GlobalGroup("gg".into()))
    );
}

#[test]
fn group_must_be_enabled_by_its_own_scope_override() {
    let g = group("g1", ws("w1"));
    let members = vec![member("g1", "cap")];

    // no group override: 未启用
    assert_eq!(
        resolve_effective("cap", Some("w1"), &[g.clone()], &members, &[]),
        decision(false, EffectiveSource::Default)
    );
    // explicit off: 未启用
    assert_eq!(
        resolve_effective("cap", Some("w1"), &[g.clone()], &members, &[grp_ov(&g, Override::Off)]),
        decision(false, EffectiveSource::Default)
    );
    // Inherit: 未启用
    assert_eq!(
        resolve_effective("cap", Some("w1"), &[g.clone()], &members, &[grp_ov(&g, Override::Inherit)]),
        decision(false, EffectiveSource::Default)
    );
    // 写错 scope 的 group override（global）不生效
    assert_eq!(
        resolve_effective(
            "cap",
            Some("w1"),
            &[g.clone()],
            &members,
            &[ov(Scope::Global, OverrideTargetKind::Group, "g1", Override::On)]
        ),
        decision(false, EffectiveSource::Default)
    );
}

#[test]
fn multiple_groups_or_and_stable_first_id() {
    let ga = group("g-a", ws("w1"));
    let gb = group("g-b", ws("w1"));
    let members = vec![member("g-a", "cap"), member("g-b", "cap")];
    let out = resolve_effective(
        "cap",
        Some("w1"),
        &[gb.clone(), ga.clone()],
        &members,
        &[grp_ov(&ga, Override::On), grp_ov(&gb, Override::On)],
    );
    assert_eq!(out, decision(true, EffectiveSource::WorkspaceGroup("g-a".into())));

    // 最小 id 的组没启用，次小启用也满足该层，来源取第一个启用组
    let out2 = resolve_effective(
        "cap",
        Some("w1"),
        &[gb.clone(), ga.clone()],
        &members,
        &[grp_ov(&gb, Override::On)],
    );
    assert_eq!(out2, decision(true, EffectiveSource::WorkspaceGroup("g-b".into())));
}

#[test]
fn other_workspace_data_never_applies() {
    let other_group = group("other-g", ws("w2"));
    let members = vec![member("other-g", "cap")];
    let overrides = vec![cap_ov(ws("w2"), "cap", Override::On), grp_ov(&other_group, Override::On)];
    assert_eq!(
        resolve_effective("cap", Some("w1"), &[other_group.clone()], &members, &overrides),
        decision(false, EffectiveSource::Default)
    );
    // 但 w2 自己生效
    assert_eq!(
        resolve_effective("cap", Some("w2"), &[other_group], &members, &overrides),
        decision(true, EffectiveSource::WorkspaceExplicit)
    );
}

#[test]
fn inherit_direct_override_is_skipped_not_off() {
    let g = group("g1", Scope::Global);
    let out = resolve_effective(
        "cap",
        Some("w1"),
        &[g.clone()],
        &[member("g1", "cap")],
        &[
            cap_ov(ws("w1"), "cap", Override::Inherit),
            cap_ov(Scope::Global, "cap", Override::On),
            grp_ov(&g, Override::On),
        ],
    );
    assert_eq!(out, decision(true, EffectiveSource::GlobalExplicit));
}

#[test]
fn full_priority_truth_table() {
    // 3*2*3*2 = 36 个组合的参考真值表（工作区显式、工作区组、全局显式、全局组）。
    let wg = group("wg", ws("w1"));
    let gg = group("gg", Scope::Global);
    let groups = vec![wg.clone(), gg.clone()];
    let members = vec![member("wg", "cap"), member("gg", "cap")];

    for ws_explicit in [None, Some(Override::On), Some(Override::Off)] {
        for ws_group_on in [false, true] {
            for global_explicit in [None, Some(Override::On), Some(Override::Off)] {
                for global_group_on in [false, true] {
                    let mut overrides = Vec::new();
                    if let Some(v) = ws_explicit {
                        overrides.push(cap_ov(ws("w1"), "cap", v));
                    }
                    if let Some(v) = global_explicit {
                        overrides.push(cap_ov(Scope::Global, "cap", v));
                    }
                    if ws_group_on {
                        overrides.push(grp_ov(&wg, Override::On));
                    }
                    if global_group_on {
                        overrides.push(grp_ov(&gg, Override::On));
                    }
                    let got = resolve_effective("cap", Some("w1"), &groups, &members, &overrides);
                    let expected = match ws_explicit {
                        Some(Override::On) => decision(true, EffectiveSource::WorkspaceExplicit),
                        Some(Override::Off) => decision(false, EffectiveSource::WorkspaceExplicit),
                        _ if ws_group_on => decision(true, EffectiveSource::WorkspaceGroup("wg".into())),
                        _ => match global_explicit {
                            Some(Override::On) => decision(true, EffectiveSource::GlobalExplicit),
                            Some(Override::Off) => decision(false, EffectiveSource::GlobalExplicit),
                            _ if global_group_on => decision(true, EffectiveSource::GlobalGroup("gg".into())),
                            _ => decision(false, EffectiveSource::Default),
                        },
                    };
                    assert_eq!(got, expected, "ws_explicit={ws_explicit:?} ws_group={ws_group_on} global_explicit={global_explicit:?} global_group={global_group_on}");
                }
            }
        }
    }
}

#[test]
fn evaluate_override_explains_winning_workspace_group() {
    let g1 = group("g1", ws("w1"));
    let g2 = group("g2", ws("w1"));
    let groups = vec![g2.clone(), g1.clone()];
    let members = vec![member("g1", "cap"), member("g2", "cap")];
    let ev = evaluate_override(
        "cap",
        Some("w1"),
        &groups,
        &members,
        &[grp_ov(&g1, Override::On), grp_ov(&g2, Override::Off), cap_ov(Scope::Global, "cap", Override::Off)],
    );
    assert_eq!(ev.decision, decision(true, EffectiveSource::WorkspaceGroup("g1".into())));
    assert_eq!(ev.workspace_explicit, Override::Inherit);
    assert_eq!(ev.global_explicit, Override::Off);
    assert_eq!(ev.groups.len(), 2);
    assert_eq!(ev.groups[0].group_id, "g1"); // 按 id 排序
    assert!(ev.groups[0].enabled && ev.groups[0].winning && ev.groups[0].applicable);
    assert_eq!(ev.groups[0].group_override, Override::On);
    assert!(!ev.groups[1].enabled && !ev.groups[1].winning);
    assert_eq!(ev.explanation_zh(), "工作区组：组 g1（g1）");
}

#[test]
fn explanation_zh_labels_match_source_variants() {
    let ws_explicit =
        evaluate_override("cap", Some("w1"), &[], &[], &[cap_ov(ws("w1"), "cap", Override::On)]);
    assert_eq!(ws_explicit.explanation_zh(), "工作区显式设置");

    let global_explicit =
        evaluate_override("cap", None, &[], &[], &[cap_ov(Scope::Global, "cap", Override::On)]);
    assert_eq!(global_explicit.explanation_zh(), "全局显式设置");

    let default = evaluate_override("cap", Some("w1"), &[], &[], &[]);
    assert_eq!(default.explanation_zh(), "默认关闭");

    let gg = group("gg", Scope::Global);
    let global_group =
        evaluate_override("cap", None, &[gg.clone()], &[member("gg", "cap")], &[grp_ov(&gg, Override::On)]);
    assert_eq!(global_group.explanation_zh(), "全局组：组 gg（gg）");
}

#[test]
fn evaluate_override_ignores_dangling_member_and_wrong_scope() {
    let g = group("g1", ws("w1"));
    // 悬空成员（group id 不存在）
    let ev = evaluate_override(
        "cap",
        Some("w1"),
        &[g.clone()],
        &[member("missing-group", "cap"), member("g1", "cap")],
        &[grp_ov(&g, Override::On)],
    );
    assert_eq!(ev.decision.enabled, true); // 正常成员仍生效
    assert_eq!(ev.groups.len(), 1);

    let ev_default = evaluate_override("cap", Some("w1"), &[], &[member("missing-group", "cap")], &[]);
    assert_eq!(ev_default.decision, decision(false, EffectiveSource::Default));
    assert!(ev_default.groups.is_empty());
}

#[test]
fn validate_scope_rejects_empty_workspace_id() {
    assert!(validate_scope(&Scope::Global).is_ok());
    assert!(validate_scope(&ws("w1")).is_ok());
    assert!(validate_scope(&ws(" ")).is_err());
    assert!(validate_scope(&ws("")).is_err());
}
