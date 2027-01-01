mod common;

use std::sync::{Arc, Mutex};

use just_plugin_host::{
    discover_plugins, ActionContext, ActionDispatch, CommandContribution, Contribution, ContributionKind,
    ContributionRegistry, PluginManifest, RegistryError,
};
use serde_json::json;

fn echo_manifest() -> PluginManifest {
    discover_plugins(&common::fixtures_root()).find("echo").expect("echo fixture").clone()
}

#[test]
fn registering_the_same_manifest_twice_is_idempotent() {
    let manifest = echo_manifest();
    let mut registry = ContributionRegistry::new();
    let expected = manifest.contributions().len();

    let first = registry.register_manifest(&manifest).unwrap();
    assert_eq!(first, expected);
    assert_eq!(registry.len(), expected);
    let snapshot: Vec<String> = registry.list().iter().map(|e| e.id.clone()).collect();

    let second = registry.register_manifest(&manifest).unwrap();
    assert_eq!(second, expected);
    assert_eq!(registry.len(), expected);
    let after: Vec<String> = registry.list().iter().map(|e| e.id.clone()).collect();
    assert_eq!(snapshot, after);

    let third = registry.register_manifest(&manifest).unwrap();
    assert_eq!(third, expected);
    assert_eq!(registry.len(), expected);
}

#[test]
fn lists_lookup_and_kind_filters_work() {
    let manifest = echo_manifest();
    let mut registry = ContributionRegistry::new();
    registry.register_manifest(&manifest).unwrap();

    for kind in ContributionKind::ALL {
        assert!(!registry.list_by_kind(kind).is_empty(), "echo manifest should exercise {kind}");
    }
    assert_eq!(registry.list_by_kind(ContributionKind::Command).len(), 1);
    let found = registry.get("echo.echo").expect("lookup by id");
    assert_eq!(found.plugin_id, "echo");
    assert_eq!(found.kind(), ContributionKind::Command);
    assert!(registry.get("echo.missing").is_none());
    assert_eq!(registry.list_by_plugin("echo").len(), registry.len());
    assert_eq!(registry.plugin_ids(), vec!["echo"]);
}

#[test]
fn routes_command_action_to_the_plugin_protocol_method() {
    let manifest = echo_manifest();
    let mut registry = ContributionRegistry::new();
    registry.register_manifest(&manifest).unwrap();

    let context = ActionContext::default().with_workspace("ws-1").with_session("s-1");
    let route = registry.route_action("echo.echo", &context).unwrap();
    assert_eq!(route.plugin_id, "echo");
    assert_eq!(route.kind, ContributionKind::Command);
    assert_eq!(route.method, "command.run");
    assert_eq!(route.params["command"], json!("echo.echo"));
    assert_eq!(route.params["workspace"], json!("ws-1"));
    assert_eq!(route.params["session"], json!("s-1"));

    let unhandled = registry.dispatch_action("echo.echo", &context).unwrap();
    assert!(matches!(unhandled, ActionDispatch::Routed(_)));
}

#[test]
fn action_callback_is_routed_by_contribution_id() {
    let manifest = echo_manifest();
    let mut registry = ContributionRegistry::new();
    registry.register_manifest(&manifest).unwrap();

    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = seen.clone();
    registry
        .set_action_callback("echo.echo", move |id, context| {
            seen_clone.lock().unwrap().push((id.to_string(), context.workspace.clone()));
            Ok(json!({"handled": true}))
        })
        .unwrap();

    let context = ActionContext::default().with_workspace("ws-9");
    let result = registry.dispatch_action("echo.echo", &context).unwrap();
    assert_eq!(result, ActionDispatch::Handled(json!({"handled": true})));
    assert_eq!(seen.lock().unwrap().as_slice(), &[("echo.echo".to_string(), Some("ws-9".to_string()))]);

    assert!(registry.remove_action_callback("echo.echo"));
    assert!(matches!(registry.dispatch_action("echo.echo", &context).unwrap(), ActionDispatch::Routed(_)));
}

#[test]
fn unknown_callback_target_and_unknown_action_are_errors() {
    let mut registry = ContributionRegistry::new();
    assert!(matches!(
        registry.set_action_callback("nope.x", |_, _| Ok(json!(null))),
        Err(RegistryError::UnknownContribution { .. })
    ));
    assert!(matches!(
        registry.route_action("nope.x", &ActionContext::default()),
        Err(RegistryError::UnknownContribution { .. })
    ));
}

#[test]
fn re_registering_replaces_previous_contributions_for_the_same_plugin() {
    let manifest = echo_manifest();
    let mut registry = ContributionRegistry::new();
    let first = registry.register_manifest(&manifest).unwrap();
    let total = registry.len();

    let mut updated = manifest.clone();
    updated.contributes.commands[0].title = "新标题".to_string();
    updated.contributes.sidebar_items.clear();
    let second = registry.register_manifest(&updated).unwrap();
    assert!(second < first);
    assert_eq!(registry.len(), total - 1);
    assert_eq!(registry.get("echo.echo").unwrap().contribution.title(), "新标题");
    assert!(registry.get("echo.sidebar").is_none());
}

#[test]
fn conflicting_id_from_another_plugin_is_rejected_atomically() {
    let mut registry = ContributionRegistry::new();
    let first: Contribution = serde_json::from_value(json!({
        "kind": "command", "id": "demo.sub.cmd", "title": "先来的"
    }))
    .unwrap();
    registry.register_contributions("demo", vec![first]).unwrap();
    let before = registry.len();

    let stolen: Contribution = serde_json::from_value(json!({
        "kind": "command", "id": "demo.sub.cmd", "title": "偷来的"
    }))
    .unwrap();
    let error = registry.register_contributions("demo.sub", vec![stolen]).unwrap_err();
    assert!(matches!(error, RegistryError::Conflict { .. }), "got {error:?}");
    assert_eq!(registry.len(), before, "failed registration must not change the registry");
    assert_eq!(registry.get("demo.sub.cmd").unwrap().plugin_id, "demo");
}

#[test]
fn prefix_violation_and_unregister_work() {
    let mut registry = ContributionRegistry::new();
    let bad: Contribution = serde_json::from_value(json!({
        "kind": "command", "id": "other.cmd", "title": "x"
    }))
    .unwrap();
    assert!(matches!(
        registry.register_contributions("echo", vec![bad]),
        Err(RegistryError::IdPrefixViolation { .. })
    ));

    let manifest = echo_manifest();
    registry.register_manifest(&manifest).unwrap();
    let removed = registry.unregister_plugin("echo");
    assert_eq!(removed, manifest.contributions().len());
    assert!(registry.is_empty());
    assert_eq!(registry.unregister_plugin("echo"), 0);
}

#[test]
fn pi_extension_contributions_are_not_actionable() {
    let manifest = echo_manifest();
    let mut registry = ContributionRegistry::new();
    registry.register_manifest(&manifest).unwrap();
    let entry = registry
        .list_by_kind(ContributionKind::PiExtension)
        .into_iter()
        .next()
        .expect("pi extension contribution");
    assert!(matches!(
        registry.route_action(&entry.id, &ActionContext::default()),
        Err(RegistryError::NotActionable { .. })
    ));
}

#[test]
fn command_contribution_struct_can_be_built_directly() {
    let command = CommandContribution {
        id: "demo.hello".to_string(),
        title: "Hello".to_string(),
        description: None,
        icon: None,
        keybinding: None,
        placement: vec![],
    };
    let contribution = Contribution::Command(command);
    assert_eq!(contribution.id(), "demo.hello");
    assert_eq!(contribution.kind(), ContributionKind::Command);
}
