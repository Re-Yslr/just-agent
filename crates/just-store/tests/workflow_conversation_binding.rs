//! JA-30 返修：工作流会话绑定查询（地图 + 活跃 Run 快照）用于 Goal 自动驱动隔离。

use just_flow_core::*;
use just_store::SqliteStore;

fn graph_with(conversation: &str) -> WorkflowDocument {
    let mut graph = WorkflowDocument::new();
    graph.nodes = vec![
        FlowNode::new("leader", "首领", NodeKind::agent(conversation)),
        FlowNode::new("relay", "中转", NodeKind::relay()),
    ];
    graph.set_leader("leader");
    graph
}

#[test]
fn conversation_bound_to_workflow_tracks_maps_and_active_runs() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = SqliteStore::open(dir.path().join("bind.db")).unwrap();
    let ws = store.create_workspace("D:/work/bind", "绑定", true).unwrap();
    let bound = "conv-bound";
    let free = "conv-free";
    assert!(!store.conversation_bound_to_workflow(bound).unwrap());

    // 保存工作区地图后绑定生效；未绑定的普通主会话不受影响。
    let mut graph = graph_with(bound);
    store.save_graph(&ws.id, 0, &graph).unwrap();
    assert!(store.conversation_bound_to_workflow(bound).unwrap());
    assert!(!store.conversation_bound_to_workflow(free).unwrap());

    // 修改地图解除绑定后不再视为工作流会话。
    graph.nodes = vec![FlowNode::new("leader", "首领", NodeKind::agent(free))];
    graph.set_leader("leader");
    store.save_graph(&ws.id, 1, &graph).unwrap();
    assert!(!store.conversation_bound_to_workflow(bound).unwrap());
    assert!(store.conversation_bound_to_workflow(free).unwrap());

    // 活跃 Run 的不可变快照也算绑定（即使地图随后被改掉）。
    let mut run_graph = graph_with(bound);
    store.save_graph(&ws.id, 2, &run_graph).unwrap();
    let run = Run::new("run-1", &ws.id, run_graph.clone(), 1000);
    store.create_run(run.clone()).unwrap();
    run_graph.nodes = vec![FlowNode::new("leader", "首领", NodeKind::agent(free))];
    run_graph.set_leader("leader");
    store.save_graph(&ws.id, 3, &run_graph).unwrap();
    assert!(store.conversation_bound_to_workflow(bound).unwrap());
    assert!(store.conversation_bound_to_workflow(free).unwrap());

    // Run 进入终态后，其历史快照不再算绑定。
    let mut finished = run.clone();
    finished.status = RunStatus::Completed;
    store.save_run(&finished).unwrap();
    assert!(!store.conversation_bound_to_workflow(bound).unwrap());
    assert!(store.conversation_bound_to_workflow(free).unwrap());

    assert_eq!(store.conversation_bound_to_workflow("  ").unwrap_err().code(), "invalid_input");
}
