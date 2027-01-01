use just_flow_core::*;
use serde_json::json;

#[test]
fn dispatch_draft_reports_unknown_duplicate_missing_and_orders_success() {
    fn has_error(errors: &[ServiceError], code: &str, needle: &str) -> bool {
        errors.iter().any(|error| error.code() == code && error.message().contains(needle))
    }

    let mut draft = DispatchDraft::new(["A", "B", "C"]);
    assert_eq!(draft.missing_targets(), vec!["A", "B", "C"]);

    let errors = draft.submit("X", "给 X").unwrap_err();
    assert_eq!(errors.len(), 1);
    assert!(has_error(&errors, "invalid_input", "未知的分发目标 `X`"));
    assert!(draft.slots.is_empty());

    // 未知目标 + 空提示词一次返回全部错误
    let unknown_empty = draft.submit("X", "   ").unwrap_err();
    assert!(has_error(&unknown_empty, "invalid_input", "未知的分发目标 `X`"));
    assert!(has_error(&unknown_empty, "invalid_input", "分发目标 `X` 的提示词不能为空"));
    assert!(draft.slots.is_empty());

    draft.submit("C", "给 C").unwrap();
    let duplicate_errors = draft.submit("C", "再来一次").unwrap_err();
    assert_eq!(duplicate_errors.len(), 1);
    assert!(has_error(&duplicate_errors, "conflict", "分发目标 `C` 已经填过"));
    let empty_errors = draft.submit("A", "   ").unwrap_err();
    assert_eq!(empty_errors.len(), 1);
    assert!(has_error(&empty_errors, "invalid_input", "分发目标 `A` 的提示词不能为空"));
    assert_eq!(draft.slots.len(), 1);

    draft.submit("A", "给 A").unwrap();
    assert!(!draft.is_complete());
    assert_eq!(draft.missing_targets(), vec!["B"]);
    let errors = draft.validate_complete().unwrap_err();
    assert!(has_error(&errors, "invalid_input", "分发目标 `B` 还没有收到提示词"));

    draft.submit("B", "给 B").unwrap();
    assert!(draft.is_complete());
    let ordered = draft.validate_complete().unwrap();
    let targets: Vec<&str> = ordered.iter().map(|slot| slot.target.as_str()).collect();
    assert_eq!(targets, vec!["A", "B", "C"]);
    assert_eq!(ordered[0].prompt, "给 A");
    assert_eq!(ordered[2].prompt, "给 C");

    let slots = vec![DispatchSlot::new("A", "x"), DispatchSlot::new("A", "y"), DispatchSlot::new("Z", "z")];
    let targets = vec!["A".to_string(), "B".to_string()];
    let errors = validate_dispatch_slots(&targets, &slots).unwrap_err();
    assert!(has_error(&errors, "invalid_input", "未知的分发目标 `Z`"));
    assert!(has_error(&errors, "conflict", "分发目标 `A` 已经填过"));
    assert!(has_error(&errors, "invalid_input", "分发目标 `B` 还没有收到提示词"));

    let empty_errors =
        validate_dispatch_slots(&["A".to_string()], &[DispatchSlot::new("A", "  ")]).unwrap_err();
    assert!(has_error(&empty_errors, "invalid_input", "分发目标 `A` 的提示词不能为空"));

    let unknown_empty_errors =
        validate_dispatch_slots(&targets, &[DispatchSlot::new("Z", "   ")]).unwrap_err();
    assert!(has_error(&unknown_empty_errors, "invalid_input", "未知的分发目标 `Z`"));
    assert!(has_error(&unknown_empty_errors, "invalid_input", "分发目标 `Z` 的提示词不能为空"));
    assert!(has_error(&unknown_empty_errors, "invalid_input", "分发目标 `A` 还没有收到提示词"));
    assert!(has_error(&unknown_empty_errors, "invalid_input", "分发目标 `B` 还没有收到提示词"));

    // 固定 targets 自身重复必须被拒绝
    let target_errors = validate_dispatch_targets(&["A".to_string(), "A".to_string()]).unwrap_err();
    assert!(has_error(&target_errors, "conflict", "固定目标 `A` 重复"));
    let try_new_errors = DispatchDraft::try_new(["A", "A"]).unwrap_err();
    assert!(has_error(&try_new_errors, "conflict", "固定目标 `A` 重复"));
    let mut duplicate_targets = DispatchDraft::new(["A", "A", "B"]);
    assert!(!duplicate_targets.is_complete());
    let target_errors = duplicate_targets.validate_complete().unwrap_err();
    assert!(has_error(&target_errors, "conflict", "固定目标 `A` 重复"));
    assert!(has_error(&target_errors, "invalid_input", "分发目标 `A` 还没有收到提示词"));
    assert!(has_error(&target_errors, "invalid_input", "分发目标 `B` 还没有收到提示词"));
    let submit_errors = duplicate_targets.submit("A", "x").unwrap_err();
    assert_eq!(submit_errors.len(), 1);
    assert!(has_error(&submit_errors, "conflict", "固定目标 `A` 重复"));
    assert!(!duplicate_targets.has_target("A"));

    let restored = DispatchDraft::from_parts(vec!["A".to_string()], vec![DispatchSlot::new("A", "x")]);
    assert!(restored.is_complete());
    assert!(restored.has_target("A"));
    assert!(!restored.has_target("B"));
    let missing = validate_dispatch_slots(&["B".to_string()], &[]).unwrap_err();
    assert!(has_error(&missing, "invalid_input", "分发目标 `B` 还没有收到提示词"));
}

#[test]
fn merge_aggregates_same_round_in_order_skipping_skipped_and_flattening_batches() {
    let round = Some(RoundId::from("r1"));
    let batch_input = FlowSignal::Batch(FlowBatch::from_entries(vec![FlowBatchEntry::new(
        "inner",
        "内层",
        "output",
        FlowValue::text("b"),
    )]));
    let inputs = vec![
        MergeInput::new("e5", 4, "n5", "节点五", "output", FlowSignal::Value(FlowValue::text("late")))
            .with_round_id(round.clone()),
        MergeInput::new("e2", 1, "n2", "节点二", "output", FlowSignal::Skipped).with_round_id(round.clone()),
        MergeInput::new("e4", 3, "n4", "节点四", "output", batch_input).with_round_id(round.clone()),
        MergeInput::new("e1", 0, "n1", "节点一", "output", FlowSignal::Value(FlowValue::text("a")))
            .with_round_id(round.clone()),
        MergeInput::new("e3", 2, "n3", "节点三", "output", FlowSignal::Value(FlowValue::text("c")))
            .with_round_id(round.clone()),
        MergeInput::new("e9", 9, "n9", "其它轮", "output", FlowSignal::Value(FlowValue::text("other")))
            .with_round_id(Some(RoundId::from("r0"))),
    ];

    let outcome = aggregate_merge_inputs(Some(&RoundId::from("r1")), &inputs);
    let batch = outcome.as_batch().expect("batch");
    let texts: Vec<&str> = batch.entries.iter().map(|entry| entry.value.text.as_str()).collect();
    assert_eq!(texts, vec!["a", "c", "b", "late"]);
    assert_eq!(batch.entries[0].source_node_id, NodeId::from("n1"));
    assert_eq!(batch.entries[0].source_node_name, "节点一");
    assert_eq!(batch.entries[0].source_port, "output");
    assert_eq!(batch.entries[2].source_node_id, NodeId::from("inner"));
    assert_eq!(batch.entries[3].value.text, "late");
    assert!(!outcome.is_skipped());
    assert!(!outcome.is_blocked());

    // 同 order 按 edge_id 升序稳定排序
    let tied = vec![
        MergeInput::new("eb", 1, "nb", "B", "output", FlowSignal::Value(FlowValue::text("B"))),
        MergeInput::new("ea", 1, "na", "A", "output", FlowSignal::Value(FlowValue::text("A"))),
    ];
    let outcome = aggregate_merge_inputs(None, &tied);
    let texts: Vec<&str> =
        outcome.as_batch().unwrap().entries.iter().map(|entry| entry.value.text.as_str()).collect();
    assert_eq!(texts, vec!["A", "B"]);

    // None 轮次只聚合根数据，不吃 Some 轮次的输入
    let mixed = vec![
        MergeInput::new("root", 0, "nr", "根", "output", FlowSignal::Value(FlowValue::text("root"))),
        MergeInput::new("r1", 1, "n1", "轮", "output", FlowSignal::Value(FlowValue::text("round")))
            .with_round_id(round),
    ];
    let root_outcome = aggregate_merge_inputs(None, &mixed);
    let batch = root_outcome.as_batch().unwrap();
    assert_eq!(batch.len(), 1);
    assert_eq!(batch.entries[0].value.text, "root");
}

#[test]
fn merge_blocks_on_failure_and_returns_skipped_when_all_skipped() {
    let failed = vec![
        MergeInput::new("e1", 0, "n1", "一", "output", FlowSignal::Value(FlowValue::text("ok"))),
        MergeInput::new(
            "e2",
            1,
            "n2",
            "二",
            "output",
            FlowSignal::Failure(FlowFailure::new("E_FAIL", "代理失败")),
        ),
    ];
    let outcome = aggregate_merge_inputs(None, &failed);
    assert!(outcome.is_blocked());
    match &outcome {
        MergeOutcome::Blocked { failures } => {
            assert_eq!(failures.len(), 1);
            assert_eq!(failures[0].code, "E_FAIL");
        }
        other => panic!("expected Blocked, got {other:?}"),
    }
    assert!(matches!(outcome.into_signal(), FlowSignal::Failure(_)));
    assert!(outcome_is_blocked_again(&failed));

    let all_skipped = vec![
        MergeInput::new("e1", 0, "n1", "一", "output", FlowSignal::Skipped),
        MergeInput::new("e2", 1, "n2", "二", "output", FlowSignal::Skipped),
    ];
    assert_eq!(aggregate_merge_inputs(None, &all_skipped), MergeOutcome::Skipped);
    assert_eq!(aggregate_merge_inputs(None, &[]), MergeOutcome::Skipped);
    assert!(matches!(MergeOutcome::Skipped.into_signal(), FlowSignal::Skipped));

    let value = MergeOutcome::Batch { batch: FlowBatch::default() };
    assert!(matches!(value.into_signal(), FlowSignal::Batch(_)));
}

fn outcome_is_blocked_again(inputs: &[MergeInput]) -> bool {
    aggregate_merge_inputs(None, inputs).is_blocked()
}

#[test]
fn judge_parse_accepts_structured_yes_no_and_preserves_reason() {
    let yes = parse_judge_result(r#"{"verdict":"yes","reason":"满足全部条件"}"#).unwrap();
    assert_eq!(yes, JudgeVerdict::new(JudgeVerdictValue::Yes, "满足全部条件"));
    assert_eq!(yes.verdict.as_str(), "yes");
    assert_eq!(yes.verdict.label_zh(), "是");

    let no = parse_judge_result(r#"{"verdict":"NO","reason":"缺少来源信息"}"#).unwrap();
    assert_eq!(no.verdict, JudgeVerdictValue::No);
    assert_eq!(no.reason, "缺少来源信息");
    assert_eq!(no.verdict.label_zh(), "否");

    let from_value =
        JudgeVerdict::from_json_value(&json!({"verdict": "no", "reason": "r", "extra": 1})).unwrap();
    assert_eq!(from_value.verdict, JudgeVerdictValue::No);
    assert_eq!(JudgeVerdictValue::parse(" yes "), Some(JudgeVerdictValue::Yes));
    assert_eq!(JudgeVerdictValue::parse("maybe"), None);
}

#[test]
fn judge_parse_rejects_invalid_results_explicitly() {
    fn assert_invalid(result: Result<JudgeVerdict, ServiceError>, needle: &str) {
        let error = result.unwrap_err();
        assert_eq!(error.code(), "invalid_input");
        assert!(
            error.message().contains(needle),
            "expected `{needle}` in error message, got `{}`",
            error.message()
        );
    }

    assert_invalid(parse_judge_result("yes"), "不是合法 JSON");
    assert_invalid(parse_judge_result("[]"), "必须是 JSON 对象");
    assert_invalid(parse_judge_result("{}"), "缺少 verdict");
    assert_invalid(parse_judge_result(r#"{"verdict":"maybe","reason":"x"}"#), "verdict 必须是 yes 或 no");
    assert_invalid(parse_judge_result(r#"{"verdict":"yes","reason":5}"#), "reason 必须是字符串");
    assert_invalid(parse_judge_result(r#"{"verdict":"yes"}"#), "缺少 reason");
    let empty = parse_judge_result(r#"{"verdict":"no","reason":"   "}"#).unwrap_err();
    assert_eq!(empty.code(), "invalid_input");
    assert!(empty.message().contains("reason 不能为空"));
    assert!(empty.to_string().contains("不能为空"));
    assert_invalid(JudgeVerdict::from_json_value(&json!(null)), "必须是 JSON 对象");
}

#[test]
fn run_status_node_state_round_and_checkpoint_types_roundtrip() {
    assert_eq!(DEFAULT_MAX_ROUNDS, 32);
    assert_eq!(RunStatus::Running.label_zh(), "运行中");
    assert!(RunStatus::Running.is_active());
    assert!(RunStatus::WaitingForUser.is_active());
    assert!(RunStatus::Paused.can_continue());
    assert!(RunStatus::Interrupted.can_continue());
    assert!(!RunStatus::Completed.is_active());
    assert!(RunStatus::Stopped.is_terminal());
    assert_eq!(NodeRunStatus::Idle.label_zh(), "待命");
    assert_eq!(NodeRunStatus::WaitingForUser.label_zh(), "等待用户");
    assert_eq!(NodeRunStatus::Bypassed.label_zh(), "已旁路");
    assert!(NodeRunStatus::Completed.is_finished());
    assert!(!NodeRunStatus::Running.is_finished());

    let snapshot = WorkflowDocument::new();
    let mut run = Run::new("run-1", "ws-1", snapshot, 1000).with_max_rounds(8);
    assert_eq!(run.status, RunStatus::Running);
    assert!(run.is_active());
    assert_eq!(run.max_rounds, 8);
    let encoded = serde_json::to_value(&run).unwrap();
    let decoded: Run = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, run);
    run.status = RunStatus::Completed;
    run.finished_at = Some(2000);
    assert!(!run.is_active());

    let round = Round::new("round-1", 1, "dispatch", ["研究员", "写作者"], 1000);
    assert_eq!(round.status, RoundStatus::Pending);
    assert_eq!(round.targets.len(), 2);
    let encoded = serde_json::to_value(&round).unwrap();
    assert_eq!(serde_json::from_value::<Round>(encoded).unwrap(), round);

    let state = NodeRunState::new("leader", NodeRunStatus::Running);
    assert_eq!(state.status.label_zh(), "运行中");
    let attempt = NodeAttempt::new("attempt-1", "run-1", "leader", 1000);
    assert_eq!(attempt.status, NodeRunStatus::Running);
    assert_eq!(attempt.attempt_id, AttemptId::from("attempt-1"));

    let checkpoint = Checkpoint::new("run-1", 1, CheckpointKind::AgentTurn, json!({"text": "ok"}), 1000)
        .with_node("leader")
        .with_round("round-1")
        .with_attempt("attempt-1");
    let encoded = serde_json::to_value(&checkpoint).unwrap();
    assert_eq!(encoded["kind"], json!("agent_turn"));
    assert_eq!(encoded["run_id"], json!("run-1"));
    assert_eq!(encoded["node_id"], json!("leader"));
    assert_eq!(encoded["attempt_id"], json!("attempt-1"));
    assert_eq!(encoded["payload"]["text"], json!("ok"));
    assert_eq!(serde_json::from_value::<Checkpoint>(encoded).unwrap(), checkpoint);
    assert_eq!(CheckpointKind::AgentTurn.as_str(), "agent_turn");
    assert_eq!(CheckpointKind::PluginResult.as_str(), "plugin_result");
}
