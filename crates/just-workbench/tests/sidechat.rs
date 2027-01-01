use std::sync::{Arc, Mutex};

use just_contracts::{ConversationOrigin, ServiceError};
use just_store::SqliteStore;
use just_workbench::{
    ForkRequest, ForkedSession, SidechatAnchor, SidechatForker, SidechatService, SidechatSource,
};
use serde_json::Value;

#[derive(Default)]
struct RecordingForker {
    requests: Mutex<Vec<ForkRequest>>,
}

impl SidechatForker for RecordingForker {
    fn fork(&self, request: &ForkRequest) -> Result<ForkedSession, ServiceError> {
        self.requests.lock().unwrap().push(request.clone());
        Ok(ForkedSession {
            session_path: Some(format!("sessions/side-{}.jsonl", request.origin_conversation_id)),
        })
    }
}

fn fixture_anchor() -> SidechatAnchor {
    let fixture: Value =
        serde_json::from_str(include_str!("../../../fixtures/workbench/sidechat.json")).unwrap();
    serde_json::from_value(fixture["anchor"].clone()).unwrap()
}

#[test]
fn sidechat_is_isolated_from_main_list_records_source_and_can_become_main() {
    let store = SqliteStore::open(":memory:").unwrap();
    let mut parent = store.new_conversation(None, "主对话：工作台计划", ConversationOrigin::Main).unwrap();
    parent.session_path = Some("sessions/main.jsonl".to_owned());
    let parent = store.update_conversation(&parent).unwrap();

    let forker = Arc::new(RecordingForker::default());
    let service = SidechatService::new(store.clone()).with_forker(forker.clone());
    let anchor = fixture_anchor();
    assert_eq!(anchor.label_zh(), "已完成用户消息");

    let side = service
        .create_sidechat_with_title(&parent.id, anchor.clone(), "侧边对话 · 为什么需要时间线")
        .expect("create sidechat");
    assert!(!side.saved_as_main);
    assert_eq!(side.source.conversation_id, parent.id);
    assert_eq!(side.source.anchor, anchor);
    assert_eq!(side.conversation.title, "侧边对话 · 为什么需要时间线");
    assert_eq!(side.conversation.workspace_id, None);
    assert_eq!(
        side.conversation.origin,
        ConversationOrigin::Side {
            origin_conversation_id: parent.id.clone(),
            after_entry_id: Some("entry-user-1".to_owned()),
        }
    );
    assert_eq!(
        side.conversation.session_path.as_deref(),
        Some(format!("sessions/side-{}.jsonl", parent.id).as_str())
    );

    let requests = forker.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].origin_conversation_id, parent.id);
    assert_eq!(requests[0].origin_session_path.as_deref(), Some("sessions/main.jsonl"));
    assert_eq!(requests[0].anchor, anchor);
    assert_eq!(requests[0].after_entry_id(), Some("entry-user-1"));
    drop(requests);

    let main_before = service.main_conversations(None).unwrap();
    assert_eq!(main_before.len(), 1);
    assert_eq!(main_before[0].id, parent.id);
    assert!(service.store().list_conversations().unwrap().iter().any(|meta| meta.id == side.conversation.id));
    let side_list = service.list_sidechats_for(Some(&parent.id)).unwrap();
    assert_eq!(side_list.len(), 1);
    assert_eq!(side_list[0].id, side.conversation.id);
    assert_eq!(service.source_of(&side.conversation.id).unwrap(), Some(side.source.clone()));

    let saved = service.save_as_main(&side.conversation.id).expect("save as main");
    assert!(saved.saved_as_main);
    assert_eq!(saved.source, side.source);
    assert_eq!(saved.conversation.origin, ConversationOrigin::Main);
    assert_eq!(saved.conversation.title, "侧边对话 · 为什么需要时间线");

    let main_after = service.main_conversations(None).unwrap();
    assert_eq!(main_after.len(), 2);
    assert!(main_after.iter().any(|meta| meta.id == side.conversation.id));
    assert!(service.list_sidechats_for(None).unwrap().is_empty());
    assert_eq!(
        service.source_of(&side.conversation.id).unwrap(),
        Some(side.source.clone()),
        "source stays recorded in the service after promotion"
    );

    let again = service.save_as_main(&side.conversation.id).unwrap();
    assert_eq!(again, saved, "saving an already promoted sidechat is idempotent");

    let error = service.save_as_main(&parent.id).expect_err("a normal main conversation is not a sidechat");
    assert!(matches!(error, ServiceError::InvalidInput { .. }));
}

#[test]
fn turn_boundary_anchor_and_closure_fork_callback_work_without_session_path() {
    let store = SqliteStore::open(":memory:").unwrap();
    let parent = store.new_conversation(None, "边界测试", ConversationOrigin::Main).unwrap();
    let calls: Arc<Mutex<Vec<ForkRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_for_callback = calls.clone();
    let service = SidechatService::new(store.clone()).with_fork_callback(move |request| {
        calls_for_callback.lock().unwrap().push(request.clone());
        Ok(ForkedSession { session_path: None })
    });

    let side = service
        .create_sidechat(&parent.id, SidechatAnchor::TurnBoundary { after_entry_id: None })
        .expect("create from boundary");
    assert_eq!(
        side.conversation.origin,
        ConversationOrigin::Side { origin_conversation_id: parent.id.clone(), after_entry_id: None }
    );
    assert_eq!(side.conversation.session_path, None);
    assert_eq!(side.conversation.title, "侧边对话 · 边界测试");
    assert_eq!(
        side.source,
        SidechatSource {
            conversation_id: parent.id.clone(),
            anchor: SidechatAnchor::TurnBoundary { after_entry_id: None },
        }
    );
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].origin_conversation_id, parent.id);
    assert_eq!(calls[0].after_entry_id(), None);
    assert_eq!(calls[0].anchor, SidechatAnchor::TurnBoundary { after_entry_id: None });
}

#[test]
fn invalid_sources_are_rejected_before_fork_or_store_write() {
    let store = SqliteStore::open(":memory:").unwrap();
    let parent = store.new_conversation(None, "来源校验", ConversationOrigin::Main).unwrap();
    let forker = Arc::new(RecordingForker::default());
    let service = SidechatService::new(store.clone()).with_forker(forker.clone());

    let error = service
        .create_sidechat(&parent.id, SidechatAnchor::CompletedUserMessage { entry_id: "   ".to_owned() })
        .unwrap_err();
    assert!(matches!(error, ServiceError::InvalidInput { .. }));
    assert!(forker.requests.lock().unwrap().is_empty());
    assert_eq!(store.list_conversations().unwrap().len(), 1);

    let error = service
        .create_sidechat(
            "no-such-conversation",
            SidechatAnchor::CompletedAssistantMessage { entry_id: "entry-a".to_owned() },
        )
        .unwrap_err();
    assert!(matches!(error, ServiceError::NotFound { .. }));

    let side = service
        .create_sidechat(
            &parent.id,
            SidechatAnchor::CompletedAssistantMessage { entry_id: "entry-a".to_owned() },
        )
        .expect("valid sidechat");
    assert_eq!(forker.requests.lock().unwrap().len(), 1);
    let error = service
        .create_sidechat(&side.conversation.id, SidechatAnchor::TurnBoundary { after_entry_id: None })
        .unwrap_err();
    assert!(matches!(error, ServiceError::InvalidInput { .. }));
    assert_eq!(forker.requests.lock().unwrap().len(), 1, "a nested sidechat must not invoke fork");
    assert_eq!(store.list_conversations().unwrap().len(), 2);
}
