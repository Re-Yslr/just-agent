mod common;

use std::time::Duration;

use common::{fake_config, wait_event, wait_until};
use just_pi::{InteractionKind, InteractionResponse, PiError, PiEventKind, PiSession, SessionState};
use serde_json::json;

#[test]
fn dialog_interaction_is_pending_and_answerable() {
    let session = PiSession::new(fake_config());
    let ask = json!({
        "type": "extension_ui_request",
        "id": "ask-1",
        "method": "select",
        "title": "Allow dangerous command?",
        "options": ["Allow", "Block"],
        "timeout": 10000
    });
    let handle = session.request(json!({"type": "__emit", "events": [ask]})).unwrap();
    assert!(handle.wait(Duration::from_secs(5)).unwrap().success);

    let event =
        wait_event(&session, Duration::from_secs(5), |e| matches!(e.kind, PiEventKind::Interaction(_)))
            .expect("扩展 UI request 必须暴露为 Interaction 事件");
    match &event.kind {
        PiEventKind::Interaction(request) => {
            assert_eq!(request.id, "ask-1");
            assert!(request.expects_response());
            assert!(matches!(&request.kind, InteractionKind::Select { options, .. } if options.len() == 2));
        }
        other => panic!("{other:?}"),
    }

    let pending = session.pending_interactions();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, "ask-1");

    session.respond_interaction("ask-1", InteractionResponse::Value("Allow".to_owned())).unwrap();
    assert!(session.pending_interactions().is_empty());
    match session.respond_interaction("ask-1", InteractionResponse::Cancelled) {
        Err(PiError::InvalidArgument(_)) => {}
        other => panic!("已应答的 id 不应能再答：{other:?}"),
    }

    // fake-pi 收到 extension_ui_response 后发 session_info_changed（name = JSON）。
    let info = wait_event(&session, Duration::from_secs(5), |e| {
        matches!(e.kind, PiEventKind::SessionInfoChanged { .. })
    })
    .expect("应看到 fake-pi 记录应答的事件");
    if let PiEventKind::SessionInfoChanged { name: Some(name) } = info.kind {
        assert!(name.contains("extension_ui_response"));
        assert!(name.contains("ask-1"));
        assert!(name.contains("Allow"));
    } else {
        panic!("unexpected");
    }
    let state = session.get_state().unwrap().wait(Duration::from_secs(5)).unwrap();
    assert_eq!(state.data_or_null()["fakeLastUiResponse"]["type"], "extension_ui_response");
    assert_eq!(state.data_or_null()["fakeLastUiResponse"]["value"], "Allow");
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn fire_and_forget_notification_is_exposed_but_not_pending() {
    let session = PiSession::new(fake_config());
    let note = json!({
        "type": "extension_ui_request",
        "id": "note-1",
        "method": "notify",
        "message": "hello",
        "notifyType": "warning"
    });
    let handle = session.request(json!({"type": "__emit", "events": [note]})).unwrap();
    assert!(handle.wait(Duration::from_secs(5)).unwrap().success);
    let event =
        wait_event(&session, Duration::from_secs(5), |e| matches!(e.kind, PiEventKind::Interaction(_)))
            .unwrap();
    match event.kind {
        PiEventKind::Interaction(request) => {
            assert!(!request.expects_response());
            assert!(matches!(request.kind, InteractionKind::Notify { .. }));
        }
        other => panic!("{other:?}"),
    }
    assert!(session.pending_interactions().is_empty());
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn cancelled_confirm_response_shape_is_valid_protocol() {
    let response = InteractionResponse::Cancelled.to_value("c-1");
    assert_eq!(response["type"], "extension_ui_response");
    assert_eq!(response["id"], "c-1");
    assert_eq!(response["cancelled"], true);
    let confirmed = InteractionResponse::Confirmed(true).to_value("c-2");
    assert_eq!(confirmed["confirmed"], true);
    let value = InteractionResponse::Value("x".into()).to_value("c-3");
    assert_eq!(value["value"], "x");
}

#[test]
fn take_interaction_does_not_consume_and_respond_still_succeeds() {
    let session = PiSession::new(fake_config());
    let ask = json!({
        "type": "extension_ui_request",
        "id": "take-1",
        "method": "input",
        "title": "Name?",
        "placeholder": "x"
    });
    assert!(
        session
            .request(json!({"type": "__emit", "events": [ask]}))
            .unwrap()
            .wait(Duration::from_secs(5))
            .unwrap()
            .success
    );
    wait_event(&session, Duration::from_secs(5), |e| matches!(e.kind, PiEventKind::Interaction(_))).unwrap();

    let taken = session.take_interaction("take-1").expect("take_interaction 应读到");
    assert_eq!(taken.id, "take-1");
    assert_eq!(session.pending_interactions().len(), 1, "take 只读，不消费请求");

    session
        .respond_interaction("take-1", InteractionResponse::Value("ok".to_owned()))
        .expect("take 之后必须还能 respond_interaction");
    assert!(session.pending_interactions().is_empty());
    let state = session.get_state().unwrap().wait(Duration::from_secs(5)).unwrap();
    assert_eq!(state.data_or_null()["fakeLastUiResponse"]["value"], "ok");
    let _ = session.shutdown(Duration::from_secs(5));
}

#[test]
fn respond_interaction_failure_keeps_the_request_for_retry() {
    let session = PiSession::new(fake_config());
    let ask = json!({
        "type": "extension_ui_request",
        "id": "retry-1",
        "method": "confirm",
        "title": "Clear?",
        "message": "All lost"
    });
    assert!(
        session
            .request(json!({"type": "__emit", "events": [ask]}))
            .unwrap()
            .wait(Duration::from_secs(5))
            .unwrap()
            .success
    );
    wait_event(&session, Duration::from_secs(5), |e| matches!(e.kind, PiEventKind::Interaction(_))).unwrap();
    // 让 fake-pi 不理会 stdin EOF，shutdown 才会停在 Stopping 一段时间（不赶快退）。
    assert!(
        session.request(json!({"type": "__stubborn"})).unwrap().wait(Duration::from_secs(5)).unwrap().success
    );

    std::thread::scope(|scope| {
        let shutdown = scope.spawn(|| session.shutdown(Duration::from_millis(200)).unwrap());
        assert!(wait_until(Duration::from_secs(3), || { session.state() == SessionState::Stopping }));
        let err = session.respond_interaction("retry-1", InteractionResponse::Cancelled).unwrap_err();
        assert!(matches!(err, PiError::Closed), "应为 Closed: {err:?}");
        assert_eq!(session.pending_interactions().len(), 1, "发送失败不能丢 interaction");
        assert!(shutdown.join().unwrap().forced);
    });
}
