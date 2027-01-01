mod common;

use common::TestEnv;
use just_contracts::{
    ApprovalDecision, ApprovalStatus, ConversationOrigin, CredentialRef, InputModality, PermissionPreset,
    ProviderApi,
};
use just_settings::{
    approval_decision_label_zh, approval_status_label_zh, credential_ref_kind_label_zh,
    evaluate_tool_request, explain_tool_request, input_modality_label_zh, path_is_within_workspace,
    provider_api_label_zh, ApprovalAnswer, ApprovalBroker, GrantKind, PromptSource, RequestOutcome,
    TargetClass, ToolKind, ToolTarget,
};

fn inside() -> ToolTarget {
    ToolTarget::workspace_file("D:/work/proj/src/main.rs", "D:/work/proj")
}

fn other_inside() -> ToolTarget {
    ToolTarget::workspace_file("D:/work/proj/tests/a.rs", "D:/work/proj")
}

fn outside() -> ToolTarget {
    ToolTarget::workspace_file("D:/work/other/main.rs", "D:/work/proj")
}

#[test]
fn default_permission_is_full_access_and_persists() {
    assert_eq!(PermissionPreset::default(), PermissionPreset::FullAccess);
    assert_eq!(PermissionPreset::ReadOnly.pi_permission(), "read-only");
    assert_eq!(PermissionPreset::WorkspaceWrite.pi_permission(), "workspace-write");
    assert_eq!(PermissionPreset::FullAccess.pi_permission(), "danger-full-access");
    assert!(PermissionPreset::ReadOnly.asks_by_default());
    assert!(PermissionPreset::WorkspaceWrite.asks_by_default());
    assert!(!PermissionPreset::FullAccess.asks_by_default());
    for preset in [PermissionPreset::ReadOnly, PermissionPreset::WorkspaceWrite, PermissionPreset::FullAccess]
    {
        assert!(!preset.label_zh().is_empty());
        assert!(!preset.description_zh().is_empty());
    }

    let env = TestEnv::new();
    let service = &env.service;
    assert_eq!(service.default_permission_preset().unwrap(), PermissionPreset::FullAccess);
    assert_eq!(service.default_permission_preset().unwrap(), PermissionPreset::default());

    // 新对话默认 FullAccess；对话自身字段是生效权限的单一事实源。
    let conv = service.store().new_conversation(None, "默认权限", ConversationOrigin::Main).unwrap();
    assert_eq!(conv.permission, PermissionPreset::FullAccess);
    assert_eq!(
        service.effective_permission_for_conversation(&conv.id).unwrap(),
        PermissionPreset::FullAccess
    );

    assert_eq!(
        service.set_default_permission_preset(PermissionPreset::WorkspaceWrite).unwrap(),
        PermissionPreset::WorkspaceWrite
    );
    assert_eq!(service.default_permission_preset().unwrap(), PermissionPreset::WorkspaceWrite);
    // 修改全局默认不会追溯放宽已有对话的显式权限。
    assert_eq!(
        service.effective_permission_for_conversation(&conv.id).unwrap(),
        PermissionPreset::FullAccess
    );
    let mut downgraded = conv.clone();
    downgraded.permission = PermissionPreset::ReadOnly;
    service.store().update_conversation(&downgraded).unwrap();
    assert_eq!(service.effective_permission_for_conversation(&conv.id).unwrap(), PermissionPreset::ReadOnly);

    // 全局默认权限持久化。
    assert_eq!(env.reopen().default_permission_preset().unwrap(), PermissionPreset::WorkspaceWrite);
    assert_eq!(
        service.set_default_permission_preset(PermissionPreset::FullAccess).unwrap(),
        PermissionPreset::FullAccess
    );
    assert_eq!(env.reopen().default_permission_preset().unwrap(), PermissionPreset::FullAccess);

    assert_eq!(
        service.effective_permission_for_conversation("conv-missing").unwrap_err().code(),
        "not_found"
    );
    assert_eq!(service.effective_permission_for_conversation("   ").unwrap_err().code(), "invalid_input");
    service.store().set_app_setting("settings.permissions.default", "\"root\"").unwrap();
    let bad = service.default_permission_preset().unwrap_err();
    assert_eq!(bad.code(), "invalid_input", "{bad}");
    assert!(bad.message().contains("无法解析"), "{bad}");
}

#[test]
fn policy_matrix_for_three_presets() {
    use PermissionPreset::{FullAccess, ReadOnly, WorkspaceWrite};
    let inside = inside();
    let outside = outside();
    let escape = ToolTarget::workspace_file("../secret.txt", "D:/work/proj");
    let no_root = ToolTarget::outside_file("D:/work/proj/a.txt");
    let non_file = ToolTarget::other("cargo test");
    let file_targets = [inside.clone(), outside.clone(), escape.clone(), no_root.clone()];
    let all_targets = [inside.clone(), outside.clone(), escape.clone(), no_root.clone(), non_file.clone()];

    // FullAccess：全部工具、全部目标直接 Allow。
    for tool in ToolKind::ALL {
        for target in &all_targets {
            let decision = explain_tool_request(FullAccess, tool, target);
            assert_eq!(decision.decision, ApprovalDecision::Allow, "{tool:?} {target:?}");
            assert_eq!(evaluate_tool_request(FullAccess, tool, target), ApprovalDecision::Allow);
            assert!(decision.reason_zh.contains("完全访问"), "{}", decision.reason_zh);
        }
    }
    assert_eq!(explain_tool_request(FullAccess, ToolKind::Read, &inside).inside_workspace, Some(true));
    assert_eq!(explain_tool_request(FullAccess, ToolKind::Read, &outside).inside_workspace, Some(false));
    assert_eq!(explain_tool_request(FullAccess, ToolKind::Read, &non_file).inside_workspace, None);

    // ReadOnly：读取 Allow；所有写入类（含工作区内）一律 Deny；执行/联网/其他 Ask。
    for target in &all_targets {
        assert_eq!(evaluate_tool_request(ReadOnly, ToolKind::Read, target), ApprovalDecision::Allow);
        for tool in [ToolKind::Execute, ToolKind::Network, ToolKind::Other] {
            assert_eq!(evaluate_tool_request(ReadOnly, tool, target), ApprovalDecision::Ask, "{tool:?}");
            let explained = explain_tool_request(ReadOnly, tool, target);
            assert!(explained.reason_zh.contains("只读") && explained.reason_zh.contains("确认"));
        }
    }
    for tool in [ToolKind::Write, ToolKind::Edit, ToolKind::Delete] {
        for target in &all_targets {
            let explained = explain_tool_request(ReadOnly, tool, target);
            assert_eq!(explained.decision, ApprovalDecision::Deny, "{tool:?} {target:?}");
            assert_eq!(evaluate_tool_request(ReadOnly, tool, target), ApprovalDecision::Deny);
            assert!(explained.reason_zh.contains("只读模式禁止写入"), "{}", explained.reason_zh);
        }
        let inside_explained = explain_tool_request(ReadOnly, tool, &inside);
        assert_eq!(inside_explained.inside_workspace, Some(true));
        assert_eq!(explain_tool_request(ReadOnly, tool, &outside).inside_workspace, Some(false));
        assert_eq!(explain_tool_request(ReadOnly, tool, &non_file).inside_workspace, None);
    }

    // WorkspaceWrite：读取 Allow；执行/联网/其他 Ask。
    for target in &all_targets {
        assert_eq!(evaluate_tool_request(WorkspaceWrite, ToolKind::Read, target), ApprovalDecision::Allow);
        for tool in [ToolKind::Execute, ToolKind::Network, ToolKind::Other] {
            assert_eq!(
                evaluate_tool_request(WorkspaceWrite, tool, target),
                ApprovalDecision::Ask,
                "{tool:?}"
            );
            let explained = explain_tool_request(WorkspaceWrite, tool, target);
            assert!(explained.reason_zh.contains("需要你确认"), "{}", explained.reason_zh);
        }
    }
    for tool in [ToolKind::Write, ToolKind::Edit, ToolKind::Delete] {
        // 工作区内写入 → Ask。
        let allowed_pending = explain_tool_request(WorkspaceWrite, tool, &inside);
        assert_eq!(allowed_pending.decision, ApprovalDecision::Ask, "{tool:?}");
        assert_eq!(evaluate_tool_request(WorkspaceWrite, tool, &inside), ApprovalDecision::Ask);
        assert!(
            allowed_pending.reason_zh.contains("写入当前工作区需要你确认"),
            "{}",
            allowed_pending.reason_zh
        );
        assert_eq!(allowed_pending.inside_workspace, Some(true));
        // 工作区外（绝对路径、../ 逃逸、无工作区）→ Deny。
        for target in [&outside, &escape, &no_root] {
            let explained = explain_tool_request(WorkspaceWrite, tool, target);
            assert_eq!(explained.decision, ApprovalDecision::Deny, "{tool:?} {target:?}");
            assert_eq!(evaluate_tool_request(WorkspaceWrite, tool, target), ApprovalDecision::Deny);
            assert!(explained.reason_zh.contains("工作区之外"), "{}", explained.reason_zh);
            assert_eq!(explained.inside_workspace, Some(false));
        }
        // 没有文件路径的写入无法确认位置 → Deny。
        let no_path = explain_tool_request(WorkspaceWrite, tool, &non_file);
        assert_eq!(no_path.decision, ApprovalDecision::Deny);
        assert!(no_path.reason_zh.contains("无法确认"), "{}", no_path.reason_zh);
        assert_eq!(no_path.inside_workspace, None);
        assert_eq!(evaluate_tool_request(WorkspaceWrite, tool, &non_file), ApprovalDecision::Deny);
    }
    let _ = file_targets;

    // 常见工具名归类（最佳努力；未知工具在受限模式下仍需审批）。
    for name in ["read", "ls", "grep", "find", "glob", "Read_File", "functions.list_dir"] {
        assert_eq!(ToolKind::from_tool_name(name), ToolKind::Read, "{name}");
    }
    assert_eq!(ToolKind::from_tool_name("write"), ToolKind::Write);
    assert_eq!(ToolKind::from_tool_name("edit_file"), ToolKind::Edit);
    assert_eq!(ToolKind::from_tool_name("apply_patch"), ToolKind::Edit);
    assert_eq!(ToolKind::from_tool_name("delete_file"), ToolKind::Delete);
    assert_eq!(ToolKind::from_tool_name("bash"), ToolKind::Execute);
    assert_eq!(ToolKind::from_tool_name("run_command"), ToolKind::Execute);
    assert_eq!(ToolKind::from_tool_name("web_fetch"), ToolKind::Network);
    assert_eq!(ToolKind::from_tool_name("unknown_tool"), ToolKind::Other);
    assert_eq!(
        evaluate_tool_request(ReadOnly, ToolKind::from_tool_name("unknown_tool"), &inside),
        ApprovalDecision::Ask
    );
    for tool in ToolKind::ALL {
        assert!(!tool.label_zh().is_empty());
        assert_eq!(tool.is_file_write(), matches!(tool, ToolKind::Write | ToolKind::Edit | ToolKind::Delete));
    }
}

#[test]
fn path_boundary_is_lexical_and_windows_aware() {
    let cases: Vec<(&str, &str, bool)> = vec![
        ("D:/work/proj/src/main.rs", "D:/work/proj", true),
        ("d:\\work\\proj\\a.txt", "D:/WORK/PROJ", true),
        ("D:/work/proj", "D:/work/proj", true),
        ("D:/work/proj/./src/../tests/a.rs", "D:/work/proj", true),
        ("src/lib.rs", "D:/work/proj", true),
        ("./src/lib.rs", "D:/work/proj", true),
        ("src/../src/lib.rs", "D:/work/proj", true),
        ("D:/work/proj/sub/", "D:/work/proj", true),
        ("D:/work/proj/my docs/a.txt", "D:/work/proj", true),
        ("D:/work/proj/.env", "D:/work/proj", true),
        ("D:/work/proj/a..b/c", "D:/work/proj", true),
        ("D:/work/proj/../proj2/a", "D:/work/proj", false),
        ("D:/work/proj2/a", "D:/work/proj", false),
        ("D:/work/proj/sub/../../outside", "D:/work/proj", false),
        ("../other/a", "D:/work/proj", false),
        ("../../D:/work/proj/a", "D:/work/proj", false),
        ("E:/work/proj/a", "D:/work/proj", false),
        ("D:work/proj/a", "D:/work/proj", false),
        ("D:/work/proj/a", "D:/work", true),
        ("E:/anything", "D:/", false),
        ("D:/anything", "D:/", true),
        ("D:/", "D:/work/proj", false),
        ("", "D:/work/proj", false),
        ("   ", "D:/work/proj", false),
        ("D:/work/proj/a", "", false),
        ("\\\\server\\share\\dir\\a", "//server/share", true),
        ("//SERVER/Share/other/a", "//server/share", true),
        ("//server/share2/a", "//server/share", false),
        ("//server/other/a", "//server/share", false),
        // 无盘符的单前导 `/` 或 `\`：无法确定盘符，一律不在工作区内（即使根写法相同）。
        ("\\work\\proj\\a.txt", "D:/work/proj", false),
        ("\\work\\proj\\a.txt", "\\work\\proj", false),
        ("/work/proj/a.txt", "D:/work/proj", false),
        ("/work/proj/a.txt", "/work/proj", false),
        // Win32 会去掉组件尾部的点/空格；这些写法不得被归一成 `..` 或普通名字而绕过。
        ("D:/work/proj/.. /secret", "D:/work/proj", false),
        ("D:/work/proj/.. ./secret", "D:/work/proj", false),
        ("D:/work/proj/... /secret", "D:/work/proj", false),
        (".. /secret", "D:/work/proj", false),
        (".. ./secret", "D:/work/proj", false),
        ("... /secret", "D:/work/proj", false),
        ("D:/work/proj/sub/.. /secret", "D:/work/proj", false),
        ("D:/work/proj/name./a", "D:/work/proj", false),
        ("D:/work/proj/name /a", "D:/work/proj", false),
        ("D:/work/proj/a./../src/main.rs", "D:/work/proj", false),
        ("D:/work/proj/sub/../.. /escape", "D:/work/proj", false),
        // 工作区根自身带尾部点/空格：拒绝。
        ("D:/work/proj/a", "D:/work/proj./", false),
        ("D:/work/proj/a", "D:/work/proj /", false),
    ];
    for (path, root, expected) in cases {
        assert_eq!(path_is_within_workspace(path, root), expected, "path={path:?} root={root:?}");
    }
    // 相对工作区根与 UNC 工作区根的相对路径。
    assert!(path_is_within_workspace("src/a.rs", "proj/sub"));
    assert!(!path_is_within_workspace("../other/a.rs", "proj/sub"));
    assert!(path_is_within_workspace("dir/a", "//server/share"));
    // 含 NUL 的路径按不安全处理。
    assert!(!path_is_within_workspace("D:/work/proj/a\0b", "D:/work/proj"));
    // 扩展长度前缀（\\?\）解析为普通盘符路径。
    assert!(path_is_within_workspace(r"\\?\D:\work\proj\a.txt", "D:/work/proj"));
    // 根相对路径（单前导 \ 或 /）无法确定盘符，一律按工作区外处理。
    assert!(!path_is_within_workspace(r"\work\proj\a.txt", "D:/work/proj"));
    assert!(!path_is_within_workspace(r"\work\proj\a.txt", r"\work\proj"));
    assert!(!path_is_within_workspace("/work/proj/a.txt", "/work/proj"));

    // 策略层同样兜底：工作区外/无法确认的路径不能被当作工作区内文件写入。
    use just_contracts::PermissionPreset;
    for (path, root) in [
        (".. /secret.txt", "D:/work/proj"),
        (".. ./secret.txt", "D:/work/proj"),
        ("... /secret.txt", "D:/work/proj"),
        ("\\work\\proj\\a.txt", "D:/work/proj"),
        ("/work/proj/a.txt", "/work/proj"),
    ] {
        let target = ToolTarget::workspace_file(path, root);
        let explained = explain_tool_request(PermissionPreset::WorkspaceWrite, ToolKind::Write, &target);
        assert_eq!(explained.decision, ApprovalDecision::Deny, "{path:?} {root:?}");
        assert_eq!(explained.inside_workspace, Some(false), "{path:?} {root:?}");
        assert_eq!(
            evaluate_tool_request(PermissionPreset::WorkspaceWrite, ToolKind::Write, &target),
            ApprovalDecision::Deny
        );
    }
}

#[test]
fn approval_full_access_never_asks_and_switching_to_restricted_enters_state_machine() {
    let inside = inside();
    let mut broker = ApprovalBroker::new("conv-1", PermissionPreset::FullAccess).unwrap();
    assert_eq!(broker.session_id(), "conv-1");
    assert_eq!(broker.preset(), PermissionPreset::FullAccess);
    assert_eq!(broker.preset_epoch(), 0);
    assert_eq!(broker.default_ttl_ms(), None);
    assert!(broker.requests().is_empty());

    // 默认完全权限：普通工具直接 Allow，不创建 Pending，也不弹审批。
    for tool in ToolKind::ALL {
        let outcome = broker.submit(tool, inside.clone(), 100);
        assert!(matches!(outcome, RequestOutcome::Allowed { .. }), "{tool:?}: {outcome:?}");
        assert_eq!(outcome.decision(), ApprovalDecision::Allow);
        assert!(outcome.request_id().is_none());
        assert!(outcome.reason_zh().contains("完全访问"));
    }
    assert!(broker.requests().is_empty());
    assert!(broker.pending_requests().is_empty());
    assert!(broker.grants().is_empty());
    assert!(broker.session_approvals().is_empty());

    // 切到受限预设：新请求进入 Pending 状态机。
    let invalidated = broker.set_preset(PermissionPreset::WorkspaceWrite, 1_100);
    assert!(invalidated.is_empty());
    assert_eq!(broker.preset(), PermissionPreset::WorkspaceWrite);
    assert_eq!(broker.preset_epoch(), 1);
    let outcome = broker.submit_with_id("req-1", ToolKind::Write, inside.clone(), 1_200).unwrap();
    match &outcome {
        RequestOutcome::Pending { request_id, expires_at, reason_zh } => {
            assert_eq!(request_id, "req-1");
            assert_eq!(*expires_at, None);
            assert!(reason_zh.contains("写入当前工作区需要你确认"), "{reason_zh}");
        }
        other => panic!("应进入 Pending，实际 {other:?}"),
    }
    assert_eq!(outcome.decision(), ApprovalDecision::Ask);
    assert_eq!(outcome.request_id(), Some("req-1"));
    let pending = broker.pending_requests();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, "req-1");
    let request = broker.get_request("req-1").unwrap();
    assert_eq!(request.status, ApprovalStatus::Pending);
    assert_eq!(request.session_id, "conv-1");
    assert_eq!(request.tool, ToolKind::Write);
    assert_eq!(request.target_class, TargetClass::InsideWorkspace);
    assert_eq!(request.preset, PermissionPreset::WorkspaceWrite);
    assert_eq!(request.preset_epoch, 1);
    assert_eq!(request.created_at, 1_200);
    assert!(request.resolved_at.is_none());
    assert_eq!(broker.status("req-1").unwrap(), ApprovalStatus::Pending);

    // 请求 id 必须唯一且非空。
    let duplicate_id = broker.submit_with_id("req-1", ToolKind::Write, inside.clone(), 1_250).unwrap_err();
    assert_eq!(duplicate_id.code(), "conflict", "{duplicate_id}");
    for bad_id in ["", "   ", " req-x", "req-x "] {
        let error = broker.submit_with_id(bad_id, ToolKind::Write, inside.clone(), 1_250).unwrap_err();
        assert_eq!(error.code(), "invalid_input", "{bad_id:?}: {error}");
    }
    // 不存在的请求。
    assert_eq!(broker.answer("missing", ApprovalAnswer::ApproveOnce, 1_300).unwrap_err().code(), "not_found");
    assert_eq!(broker.get_request("missing").unwrap_err().code(), "not_found");
    assert_eq!(broker.status("missing").unwrap_err().code(), "not_found");

    // 仅此次允许：ApprovedOnce，不产生任何授权；不能重复回答。
    assert_eq!(
        broker.answer("req-1", ApprovalAnswer::ApproveOnce, 1_300).unwrap(),
        ApprovalStatus::ApprovedOnce
    );
    let resolved = broker.get_request("req-1").unwrap();
    assert_eq!(resolved.status, ApprovalStatus::ApprovedOnce);
    assert_eq!(resolved.resolved_at, Some(1_300));
    assert!(broker.pending_requests().is_empty());
    assert!(broker.grants().is_empty());
    assert!(broker.session_approvals().is_empty());
    assert!(broker.active_grants().is_empty());
    let repeat = broker.answer("req-1", ApprovalAnswer::ApproveOnce, 1_400).unwrap_err();
    assert_eq!(repeat.code(), "conflict", "{repeat}");
    assert!(repeat.message().contains("不能重复回答"), "{repeat}");
    let repeat_deny = broker.answer("req-1", ApprovalAnswer::Deny, 1_400).unwrap_err();
    assert_eq!(repeat_deny.code(), "conflict");

    // 一次性授权之后，同样的请求必须重新询问。
    let next = broker.submit(ToolKind::Write, inside.clone(), 1_500);
    match next {
        RequestOutcome::Pending { request_id, .. } => {
            assert_ne!(request_id, "req-1");
            assert_eq!(
                broker.answer(&request_id, ApprovalAnswer::ApproveOnce, 1_600).unwrap(),
                ApprovalStatus::ApprovedOnce
            );
        }
        other => panic!("一次性批准不应沿用，实际 {other:?}"),
    }
    assert!(broker.grants().is_empty());
}

#[test]
fn approval_for_session_and_always_grants_never_auto_upgrade() {
    let inside = inside();
    let other_inside = other_inside();
    let outside = outside();
    let mut broker = ApprovalBroker::new("conv-grants", PermissionPreset::WorkspaceWrite).unwrap();

    let pending = broker.submit_with_id("s-1", ToolKind::Write, inside.clone(), 100).unwrap();
    assert_eq!(pending.request_id(), Some("s-1"));
    assert_eq!(
        broker.answer("s-1", ApprovalAnswer::ApproveForSession, 150).unwrap(),
        ApprovalStatus::ApprovedForSession
    );
    assert_eq!(broker.grants().len(), 1);
    let grant = broker.grants()[0].clone();
    assert_eq!(grant.kind, GrantKind::Session);
    assert_eq!(grant.request_id, "s-1");
    assert_eq!(grant.session_id, "conv-grants");
    assert_eq!(grant.tool, ToolKind::Write);
    assert_eq!(grant.target_class, TargetClass::InsideWorkspace);
    assert_eq!(grant.preset, PermissionPreset::WorkspaceWrite);
    assert_eq!(grant.epoch, 0);
    assert_eq!(grant.granted_at, 150);
    assert_eq!(broker.active_grants().len(), 1);
    // 会话级审批可查。
    let session = broker.session_approvals();
    assert_eq!(session.len(), 1);
    assert_eq!(session[0].id, "s-1");
    assert_eq!(session[0].status, ApprovalStatus::ApprovedForSession);

    // 同会话、同预设、同工具、同目标类别（工作区内文件）的新请求沿用本会话授权。
    let granted = broker.submit(ToolKind::Write, other_inside.clone(), 200);
    match &granted {
        RequestOutcome::Granted { request_id, status, reason_zh } => {
            assert_eq!(*status, ApprovalStatus::ApprovedForSession);
            assert_eq!(granted.decision(), ApprovalDecision::Allow);
            assert!(reason_zh.contains("已沿用本会话授权"), "{reason_zh}");
            let record = broker.get_request(request_id).unwrap();
            assert_eq!(record.status, ApprovalStatus::ApprovedForSession);
            assert_eq!(record.resolved_at, Some(200));
            assert!(record.reason_zh.starts_with("已沿用本会话授权"));
        }
        other => panic!("应沿用会话授权，实际 {other:?}"),
    }
    assert!(granted.request_id().is_some());
    assert_eq!(broker.session_approvals().len(), 2);
    assert!(broker.pending_requests().is_empty());
    // 自动放行记录也占用请求 id。
    let duplicate_id = broker.submit_with_id("s-1", ToolKind::Write, other_inside.clone(), 210).unwrap_err();
    assert_eq!(duplicate_id.code(), "conflict");

    // 不同工具不沿用；不同目标类别（工作区外）被策略直接拒绝，不会因会话授权放行。
    let exec = broker.submit(ToolKind::Execute, ToolTarget::other("cargo test"), 300);
    let exec_pending = match &exec {
        RequestOutcome::Pending { request_id, .. } => request_id.clone(),
        other => panic!("执行命令应询问，实际 {other:?}"),
    };
    assert_eq!(exec.decision(), ApprovalDecision::Ask);
    let denied_outside = broker.submit(ToolKind::Write, outside.clone(), 310);
    assert!(matches!(denied_outside, RequestOutcome::Denied { .. }));
    assert_eq!(denied_outside.decision(), ApprovalDecision::Deny);
    let denied_nonfile = broker.submit(ToolKind::Write, ToolTarget::other("unknown"), 320);
    assert_eq!(denied_nonfile.decision(), ApprovalDecision::Deny);
    assert_eq!(broker.pending_requests().len(), 1);

    // 始终允许：后续同类请求沿用 ApprovedAlways。
    assert_eq!(
        broker.answer(&exec_pending, ApprovalAnswer::ApproveAlways, 400).unwrap(),
        ApprovalStatus::ApprovedAlways
    );
    assert_eq!(broker.grants().len(), 2);
    assert_eq!(broker.grants()[1].kind, GrantKind::Always);
    assert_eq!(broker.active_grants().len(), 2);
    let always = broker.submit(ToolKind::Execute, ToolTarget::other("cargo build"), 500);
    match &always {
        RequestOutcome::Granted { status, reason_zh, .. } => {
            assert_eq!(*status, ApprovalStatus::ApprovedAlways);
            assert!(reason_zh.contains("始终允许"), "{reason_zh}");
        }
        other => panic!("应沿用始终授权，实际 {other:?}"),
    }
    assert_eq!(always.decision(), ApprovalDecision::Allow);

    // 切到更严格的 ReadOnly：所有 Pending 自动拒绝，旧授权不生效，策略拒绝仍优先。
    let network_pending =
        match broker.submit(ToolKind::Network, ToolTarget::other("https://example.com"), 550) {
            RequestOutcome::Pending { request_id, .. } => request_id,
            other => panic!("联网应询问，实际 {other:?}"),
        };
    let invalidated = broker.set_preset(PermissionPreset::ReadOnly, 600);
    assert_eq!(invalidated, vec![network_pending.clone()]);
    assert_eq!(broker.preset(), PermissionPreset::ReadOnly);
    assert_eq!(broker.preset_epoch(), 1);
    let invalidated_request = broker.get_request(&network_pending).unwrap();
    assert_eq!(invalidated_request.status, ApprovalStatus::Denied);
    assert_eq!(invalidated_request.resolved_at, Some(600));
    assert_eq!(
        broker.answer(&network_pending, ApprovalAnswer::ApproveOnce, 610).unwrap_err().code(),
        "conflict"
    );
    let readonly_write = broker.submit(ToolKind::Write, inside.clone(), 620);
    assert!(matches!(readonly_write, RequestOutcome::Denied { .. }));
    assert_eq!(readonly_write.decision(), ApprovalDecision::Deny);
    let readonly_exec = broker.submit(ToolKind::Execute, ToolTarget::other("echo hi"), 630);
    let readonly_exec_pending = match &readonly_exec {
        RequestOutcome::Pending { request_id, .. } => request_id.clone(),
        other => panic!("只读模式下执行命令仍需询问，实际 {other:?}"),
    };
    assert_eq!(readonly_exec.decision(), ApprovalDecision::Ask);
    assert!(broker.active_grants().is_empty(), "旧授权不能自动作用于新预设");

    // 切回 WorkspaceWrite：会话级授权因预设变更已失效，必须重新询问；始终授权只在同预设复用。
    let invalidated = broker.set_preset(PermissionPreset::WorkspaceWrite, 700);
    assert_eq!(invalidated, vec![readonly_exec_pending]);
    assert_eq!(broker.preset_epoch(), 2);
    let write_again = broker.submit(ToolKind::Write, inside.clone(), 710);
    let write_again_pending = match &write_again {
        RequestOutcome::Pending { request_id, .. } => request_id.clone(),
        other => panic!("旧会话授权不应跨预设切换复用，实际 {other:?}"),
    };
    let always_again = broker.submit(ToolKind::Execute, ToolTarget::other("echo again"), 720);
    match &always_again {
        RequestOutcome::Granted { status, .. } => assert_eq!(*status, ApprovalStatus::ApprovedAlways),
        other => panic!("同预设下的始终授权应继续生效，实际 {other:?}"),
    }
    assert_eq!(broker.active_grants().len(), 1);
    assert_eq!(broker.active_grants()[0].kind, GrantKind::Always);
    // 已有记录的状态从未被自动升级。
    assert_eq!(broker.status("s-1").unwrap(), ApprovalStatus::ApprovedForSession);
    assert_eq!(broker.grants()[0].kind, GrantKind::Session);
    assert_eq!(broker.status(&exec_pending).unwrap(), ApprovalStatus::ApprovedAlways);

    // 切到 FullAccess：未处理请求失效；全部工具直接允许；已有授权记录保持原状态。
    let invalidated = broker.set_preset(PermissionPreset::FullAccess, 800);
    assert_eq!(invalidated, vec![write_again_pending]);
    assert_eq!(broker.preset_epoch(), 3);
    let full = broker.submit(ToolKind::Write, outside.clone(), 810);
    assert!(matches!(full, RequestOutcome::Allowed { .. }));
    assert_eq!(full.decision(), ApprovalDecision::Allow);
    assert_eq!(broker.status("s-1").unwrap(), ApprovalStatus::ApprovedForSession);
    assert_eq!(broker.grants().len(), 2);
    assert_eq!(broker.grants()[0].kind, GrantKind::Session);
    assert_eq!(broker.grants()[1].kind, GrantKind::Always);
    assert!(broker.active_grants().is_empty());
    // 相同预设重复设置：不做任何事、不递增计数。
    assert!(broker.set_preset(PermissionPreset::FullAccess, 900).is_empty());
    assert_eq!(broker.preset_epoch(), 3);
}

#[test]
fn approval_deny_expire_and_reask() {
    let inside = inside();
    let mut broker = ApprovalBroker::new("conv-exp", PermissionPreset::WorkspaceWrite)
        .unwrap()
        .with_default_ttl_ms(Some(1_000));
    assert_eq!(broker.default_ttl_ms(), Some(1_000));

    // 拒绝：进入 Denied，不产生授权；随后可以重新询问。
    match broker.submit_with_id("d-1", ToolKind::Write, inside.clone(), 100).unwrap() {
        RequestOutcome::Pending { request_id, expires_at, .. } => {
            assert_eq!(request_id, "d-1");
            assert_eq!(expires_at, Some(1_100));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(broker.answer("d-1", ApprovalAnswer::Deny, 200).unwrap(), ApprovalStatus::Denied);
    let denied = broker.get_request("d-1").unwrap();
    assert_eq!(denied.status, ApprovalStatus::Denied);
    assert_eq!(denied.resolved_at, Some(200));
    assert!(broker.grants().is_empty());
    assert!(broker.session_approvals().is_empty());
    assert!(broker.pending_requests().is_empty());
    assert_eq!(broker.answer("d-1", ApprovalAnswer::ApproveOnce, 210).unwrap_err().code(), "conflict");
    let second = match broker.submit(ToolKind::Write, inside.clone(), 300) {
        RequestOutcome::Pending { request_id, expires_at, .. } => {
            assert_ne!(request_id, "d-1");
            assert_eq!(expires_at, Some(1_300));
            request_id
        }
        other => panic!("拒绝后应重新询问，实际 {other:?}"),
    };

    // 过期即拒绝：到期后回答返回 Timeout，状态变 Expired。
    let expired_error = broker.answer(&second, ApprovalAnswer::ApproveOnce, 1_300).unwrap_err();
    assert_eq!(expired_error.code(), "timeout", "{expired_error}");
    assert!(expired_error.message().contains("已过期"), "{expired_error}");
    assert!(expired_error.message().contains("重新发起请求"), "{expired_error}");
    let expired = broker.get_request(&second).unwrap();
    assert_eq!(expired.status, ApprovalStatus::Expired);
    assert_eq!(expired.resolved_at, Some(1_300));
    assert!(broker.pending_requests().is_empty());
    let after_expired = broker.answer(&second, ApprovalAnswer::ApproveOnce, 1_310).unwrap_err();
    assert_eq!(after_expired.code(), "conflict", "{after_expired}");
    assert!(after_expired.message().contains("已过期"), "{after_expired}");
    assert!(broker.grants().is_empty());

    // 过期拒绝之后重新询问：新请求 id、新有效期，正常回答。
    let third = match broker.submit(ToolKind::Write, inside.clone(), 1_400) {
        RequestOutcome::Pending { request_id, expires_at, .. } => {
            assert_ne!(request_id, second);
            assert_eq!(expires_at, Some(2_400));
            request_id
        }
        other => panic!("过期后应重新询问，实际 {other:?}"),
    };
    assert_eq!(
        broker.answer(&third, ApprovalAnswer::ApproveOnce, 1_450).unwrap(),
        ApprovalStatus::ApprovedOnce
    );
    assert_eq!(broker.status(&third).unwrap(), ApprovalStatus::ApprovedOnce);

    // 显式 expire_stale：只标记到期的 Pending。
    broker.submit_with_id("e-1", ToolKind::Write, inside.clone(), 2_000).unwrap();
    broker.submit_with_id("e-2", ToolKind::Execute, ToolTarget::other("ls"), 2_500).unwrap();
    assert_eq!(broker.expire_stale(3_000), vec!["e-1".to_owned()]);
    assert_eq!(broker.status("e-1").unwrap(), ApprovalStatus::Expired);
    assert_eq!(broker.status("e-2").unwrap(), ApprovalStatus::Pending);
    assert_eq!(broker.answer("e-1", ApprovalAnswer::ApproveOnce, 3_000).unwrap_err().code(), "conflict");
    assert_eq!(broker.answer("e-2", ApprovalAnswer::Deny, 3_100).unwrap(), ApprovalStatus::Denied);
    assert!(broker.expire_stale(4_000).is_empty());
    assert!(broker.pending_requests().is_empty());
    assert_eq!(broker.answer("missing", ApprovalAnswer::ApproveOnce, 4_100).unwrap_err().code(), "not_found");
    // 到期的 Pending 也不会被批准。
    broker.submit_with_id("e-3", ToolKind::Write, inside.clone(), 5_000).unwrap();
    assert_eq!(broker.answer("e-3", ApprovalAnswer::ApproveForSession, 6_100).unwrap_err().code(), "timeout");
    assert_eq!(broker.status("e-3").unwrap(), ApprovalStatus::Expired);
    assert!(broker.grants().is_empty());
}

#[test]
fn approval_session_id_and_ttl_overflow_are_validated() {
    use PermissionPreset::{FullAccess, WorkspaceWrite};
    let inside = inside();

    // 空/纯空白 session id 被拒绝。
    for bad in ["", "   ", "\t\n"] {
        let error = ApprovalBroker::new(bad, FullAccess).unwrap_err();
        assert_eq!(error.code(), "invalid_input", "{bad:?}: {error}");
        assert!(error.message().contains("会话 ID 不能为空"), "{error}");
    }
    // 带首尾空白拒绝（避免同一会话出现两个不同 id）。
    let padded = ApprovalBroker::new(" conv-1 ", FullAccess).unwrap_err();
    assert_eq!(padded.code(), "invalid_input", "{padded}");
    assert!(padded.message().contains("空白"), "{padded}");
    assert_eq!(ApprovalBroker::new("conv-1", WorkspaceWrite).unwrap().session_id(), "conv-1");

    // TTL 超出 i64 范围：checked 转换失败按立即过期处理，不能变成永不过期。
    let mut broker =
        ApprovalBroker::new("conv-ttl-max", WorkspaceWrite).unwrap().with_default_ttl_ms(Some(u64::MAX));
    let pending = match broker.submit_with_id("ttl-1", ToolKind::Write, inside.clone(), 100).unwrap() {
        RequestOutcome::Pending { request_id, expires_at, .. } => {
            assert_eq!(request_id, "ttl-1");
            expires_at
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(pending, Some(100), "无法表示的 TTL 应立即过期，而不是 None/i64::MAX");
    let expired = broker.answer("ttl-1", ApprovalAnswer::ApproveOnce, 100).unwrap_err();
    assert_eq!(expired.code(), "timeout", "{expired}");
    assert_eq!(broker.status("ttl-1").unwrap(), ApprovalStatus::Expired);

    // now_ms + ttl 溢出：同样立即过期（fail-closed）。
    let near_max = i64::MAX - 10;
    let mut broker =
        ApprovalBroker::new("conv-ttl-overflow", WorkspaceWrite).unwrap().with_default_ttl_ms(Some(1_000));
    let expires = match broker.submit_with_id("ttl-2", ToolKind::Write, inside.clone(), near_max).unwrap() {
        RequestOutcome::Pending { expires_at, .. } => expires_at,
        other => panic!("{other:?}"),
    };
    assert_eq!(expires, Some(near_max));
    assert_eq!(broker.answer("ttl-2", ApprovalAnswer::ApproveOnce, near_max).unwrap_err().code(), "timeout");

    // 正常 TTL 仍按 now + ttl 过期；None 仍表示不自动过期。
    let mut broker =
        ApprovalBroker::new("conv-ttl-ok", WorkspaceWrite).unwrap().with_default_ttl_ms(Some(1_000));
    match broker.submit_with_id("ttl-3", ToolKind::Write, inside.clone(), 100).unwrap() {
        RequestOutcome::Pending { expires_at, .. } => assert_eq!(expires_at, Some(1_100)),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        broker.answer("ttl-3", ApprovalAnswer::ApproveOnce, 1_099).unwrap(),
        ApprovalStatus::ApprovedOnce
    );
    let mut no_ttl = ApprovalBroker::new("conv-ttl-none", WorkspaceWrite).unwrap();
    match no_ttl.submit_with_id("ttl-4", ToolKind::Write, inside, 100).unwrap() {
        RequestOutcome::Pending { expires_at, .. } => assert_eq!(expires_at, None),
        other => panic!("{other:?}"),
    }
}

#[test]
fn ui_labels_are_chinese_and_complete() {
    for decision in [ApprovalDecision::Allow, ApprovalDecision::Ask, ApprovalDecision::Deny] {
        assert!(!approval_decision_label_zh(decision).is_empty());
    }
    for status in [
        ApprovalStatus::None,
        ApprovalStatus::Pending,
        ApprovalStatus::ApprovedOnce,
        ApprovalStatus::ApprovedForSession,
        ApprovalStatus::ApprovedAlways,
        ApprovalStatus::Denied,
        ApprovalStatus::Expired,
    ] {
        let label = approval_status_label_zh(status);
        assert!(!label.is_empty());
        assert!(!label.is_ascii(), "{status:?} 的标签应为中文：{label}");
    }
    for answer in [
        ApprovalAnswer::ApproveOnce,
        ApprovalAnswer::ApproveForSession,
        ApprovalAnswer::ApproveAlways,
        ApprovalAnswer::Deny,
    ] {
        assert!(!answer.label_zh().is_empty());
        assert_ne!(answer.resulting_status(), ApprovalStatus::Pending);
    }
    assert_eq!(ApprovalAnswer::ApproveOnce.resulting_status(), ApprovalStatus::ApprovedOnce);
    assert_eq!(ApprovalAnswer::ApproveForSession.resulting_status(), ApprovalStatus::ApprovedForSession);
    assert_eq!(ApprovalAnswer::ApproveAlways.resulting_status(), ApprovalStatus::ApprovedAlways);
    assert_eq!(ApprovalAnswer::Deny.resulting_status(), ApprovalStatus::Denied);
    for kind in [GrantKind::Session, GrantKind::Always] {
        assert!(!kind.label_zh().is_empty());
    }
    for class in [TargetClass::InsideWorkspace, TargetClass::OutsideWorkspace, TargetClass::NonFile] {
        assert!(!class.label_zh().is_empty());
    }
    for source in [
        PromptSource::Conversation,
        PromptSource::WorkspaceDefault,
        PromptSource::GlobalDefault,
        PromptSource::PiDefault,
    ] {
        assert!(!source.label_zh().is_empty());
    }
    for api in [ProviderApi::OpenAiCompletions, ProviderApi::OpenAiResponses, ProviderApi::AnthropicMessages]
    {
        assert!(
            provider_api_label_zh(api).contains("OpenAI") || provider_api_label_zh(api).contains("Anthropic")
        );
    }
    assert_eq!(input_modality_label_zh(InputModality::Text), "文本");
    assert_eq!(input_modality_label_zh(InputModality::Image), "图片");
    assert_eq!(credential_ref_kind_label_zh(&CredentialRef::environment("X")), "环境变量");
    assert_eq!(
        credential_ref_kind_label_zh(&CredentialRef::windows_credential_manager("x")),
        "Windows 凭据管理器"
    );
}
