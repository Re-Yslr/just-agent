mod common;

use just_plugin_host::{
    discover_plugins, discover_plugins_with, ContributionKind, DiagnosticKind, DiscoveryOptions,
};
use serde_json::json;
use std::collections::HashSet;

#[test]
fn discovers_valid_fixtures_and_collects_bad_manifests_as_diagnostics() {
    let catalog = discover_plugins(&common::fixtures_root());

    let ids = catalog.ids();
    assert_eq!(ids, vec!["crash", "echo", "slow", "workflow-fixture", "workflow-invalid"]);
    assert!(!catalog.diagnostics.is_empty(), "bad fixtures must produce diagnostics");

    let kinds: HashSet<DiagnosticKind> = catalog.diagnostics.iter().map(|d| d.kind).collect();
    assert!(kinds.contains(&DiagnosticKind::InvalidJson), "invalid-manifest -> InvalidJson");
    assert!(kinds.contains(&DiagnosticKind::UnsupportedProtocol), "protocol-v2 -> UnsupportedProtocol");
    assert!(kinds.contains(&DiagnosticKind::IdPrefixViolation), "bad-id-prefix -> IdPrefixViolation");
    assert!(kinds.contains(&DiagnosticKind::PathEscape), "path-escape -> PathEscape");

    let invalid = catalog
        .diagnostics
        .iter()
        .find(|d| {
            d.path.ends_with("invalid-manifest\\plugin.json")
                || d.path.ends_with("invalid-manifest/plugin.json")
        })
        .expect("invalid-manifest diagnostic present");
    assert_eq!(invalid.kind, DiagnosticKind::InvalidJson);
}

#[test]
fn parses_pi_gpui_protocol_one_manifest_fields() {
    let catalog = discover_plugins(&common::fixtures_root());
    let echo = catalog.find("echo").expect("echo plugin discovered");

    assert_eq!(echo.name, "Echo 回声插件");
    assert_eq!(echo.version, "1.0.0");
    assert_eq!(echo.protocol, 1);
    assert_eq!(echo.run.as_deref(), Some(&["node".to_string(), "plugin.mjs".to_string()][..]));
    assert_eq!(echo.contributes.commands.len(), 1);
    assert_eq!(echo.contributes.commands[0].id, "echo.echo");
    assert_eq!(echo.contributes.commands[0].keybinding.as_deref(), Some("ctrl-shift-e"));
    assert_eq!(echo.contributes.tool_views.len(), 1);
    assert_eq!(echo.contributes.pi_extensions.len(), 1);
    assert_eq!(echo.contributes.settings.len(), 1);
    assert_eq!(echo.contributes.settings[0].key, "greeting");
}

#[test]
fn manifest_contributions_cover_every_kind_and_have_unique_ids() {
    let catalog = discover_plugins(&common::fixtures_root());
    let echo = catalog.find("echo").expect("echo plugin");
    let contributions = echo.contributions();

    let kinds: HashSet<ContributionKind> = contributions.iter().map(|c| c.kind()).collect();
    for kind in ContributionKind::ALL {
        assert!(kinds.contains(&kind), "missing contribution kind {kind}");
    }
    let ids: HashSet<&str> = contributions.iter().map(|c| c.id()).collect();
    assert_eq!(ids.len(), contributions.len(), "contribution ids must be unique");
    assert!(contributions.iter().all(|c| c.id().starts_with("echo.")));
    assert!(contributions
        .iter()
        .any(|c| c.kind() == ContributionKind::SettingsSection && c.id() == "echo.settings"));
}

#[test]
fn rejects_contribution_id_without_plugin_prefix() {
    let dir = common::TempDir::new("prefix");
    let plugin_dir = dir.path().join("p");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(
        plugin_dir.join("plugin.json"),
        r#"{"id":"p","name":"P","version":"1","protocol":1,"contributes":{"commands":[{"id":"other.cmd","title":"x"}]}}"#,
    )
    .unwrap();
    let catalog = discover_plugins(dir.path());
    assert!(catalog.plugins.is_empty());
    assert!(catalog.diagnostics.iter().any(|d| d.kind == DiagnosticKind::IdPrefixViolation));
}

#[test]
fn rejects_executable_path_escaping_the_plugin_directory() {
    let catalog = discover_plugins(&common::fixtures_root());
    let diag = catalog
        .diagnostics
        .iter()
        .find(|d| d.kind == DiagnosticKind::PathEscape)
        .expect("path escape diagnostic");
    assert!(diag.path.to_string_lossy().contains("path-escape"));
    assert!(diag.message.contains("逃出"));
}

#[test]
fn protocol_version_policy_is_configurable() {
    let options = DiscoveryOptions::default().with_supported_protocols([2]);
    let catalog = discover_plugins_with(&common::fixtures_root(), &options);
    assert!(catalog.find("protocol-v2").is_some(), "protocol 2 allowed when configured");
    assert!(catalog.find("echo").is_none(), "protocol 1 rejected when only 2 allowed");
}

#[test]
fn missing_root_is_empty_catalog_and_missing_manifest_is_diagnostic() {
    let dir = common::TempDir::new("missing");
    let missing_root = dir.path().join("does-not-exist");
    let catalog = discover_plugins(&missing_root);
    assert!(catalog.plugins.is_empty());
    assert!(catalog.diagnostics.is_empty());

    std::fs::create_dir_all(dir.path().join("empty-plugin")).unwrap();
    let catalog = discover_plugins(dir.path());
    assert!(catalog.diagnostics.iter().any(|d| d.kind == DiagnosticKind::MissingManifest));
}

#[test]
fn rejects_run_arguments_that_escape_the_plugin_directory() {
    let catalog = discover_plugins(&common::fixtures_root());
    let diag = catalog
        .diagnostics
        .iter()
        .find(|d| d.path.to_string_lossy().contains("path-escape-arg"))
        .expect("path-escape-arg fixture should be diagnosed");
    assert_eq!(diag.kind, DiagnosticKind::PathEscape);
    assert!(diag.message.contains("run 参数"), "got: {}", diag.message);
}

#[test]
fn run_argument_paths_are_confined_to_the_plugin_directory() {
    let dir = common::TempDir::new("run-args");

    let good_dir = dir.path().join("good");
    std::fs::create_dir_all(&good_dir).unwrap();
    std::fs::write(
        good_dir.join("plugin.json"),
        json!({
            "id": "good", "name": "Good", "version": "0.1.0", "protocol": 1,
            "run": ["node", "scripts/main.js"]
        })
        .to_string(),
    )
    .unwrap();
    let catalog = discover_plugins(dir.path());
    assert!(catalog.find("good").is_some(), "relative in-dir argument accepted");
    assert!(catalog.diagnostics.is_empty());

    let bad_dir = dir.path().join("bad");
    std::fs::create_dir_all(&bad_dir).unwrap();
    let outside = dir.path().join("outside.mjs");
    std::fs::write(
        bad_dir.join("plugin.json"),
        json!({
            "id": "bad", "name": "Bad", "version": "0.1.0", "protocol": 1,
            "run": ["node", outside.to_string_lossy()]
        })
        .to_string(),
    )
    .unwrap();
    let catalog = discover_plugins(dir.path());
    assert!(catalog.find("bad").is_none(), "absolute outside argument rejected");
    assert!(catalog
        .diagnostics
        .iter()
        .any(|d| d.kind == DiagnosticKind::PathEscape && d.message.contains("run 参数")));
}

#[test]
fn duplicate_plugin_id_is_reported_and_does_not_duplicate_list() {
    let dir = common::TempDir::new("dupe");
    for name in ["one", "two"] {
        let p = dir.path().join(name);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("plugin.json"), r#"{"id":"dupe","name":"D","version":"1","protocol":1}"#)
            .unwrap();
    }
    let catalog = discover_plugins(dir.path());
    assert_eq!(catalog.plugins.len(), 1);
    assert!(catalog.diagnostics.iter().any(|d| d.kind == DiagnosticKind::DuplicateId));
}
