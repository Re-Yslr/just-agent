//! 压缩阈值落地到 pi settings.json 的单元测试（不启动真实 pi 进程）。

use std::fs;
use std::time::Duration;

use just_contracts::ProviderApi;
use just_pi::PiConfig;
use just_session::{PiSupervisor, SessionOrchestrator};
use just_settings::{ModelInput, ProviderInput, SettingsService};
use just_store::SqliteStore;

#[test]
fn apply_compaction_settings_writes_reserve_tokens_and_preserves_other_settings() {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("data");
    fs::create_dir_all(&data_dir).expect("data dir");
    let agent_dir = temp.path().join("agent");
    fs::create_dir_all(&agent_dir).expect("agent dir");
    fs::write(agent_dir.join("settings.json"), r#"{"theme":"dark","compaction":{"keepRecentTokens":12345}}"#)
        .expect("seed settings");
    let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).expect("store");
    let settings = SettingsService::new(store.clone());
    let provider = settings
        .create_provider(ProviderInput::new(
            "Magpie",
            "https://example.invalid/v1",
            ProviderApi::OpenAiCompletions,
        ))
        .expect("provider");
    settings
        .create_model(&provider.id, ModelInput::new("模型甲", "auto/deepseek-v4.1-flash", 100_000, 8_000))
        .expect("model");
    let supervisor = PiSupervisor::new(
        PiConfig::new("node", "fake.js").with_agent_dir(agent_dir.clone()),
        data_dir.join("pi"),
    );
    let orchestrator = SessionOrchestrator::new(store, settings, supervisor)
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(2));
    orchestrator.apply_compaction_settings(true, 70).expect("apply compaction");
    let root: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(agent_dir.join("settings.json")).expect("read"))
            .expect("json");
    assert_eq!(root["theme"], "dark");
    let compaction = &root["compaction"];
    assert_eq!(compaction["enabled"], true);
    assert_eq!(compaction["reserveTokens"], 38_400);
    assert_eq!(compaction["keepRecentTokens"], 12_345);
    let override_entry = &compaction["modelOverrides"]["Magpie/auto/deepseek-v4.1-flash"];
    assert_eq!(override_entry["reserveTokens"], 30_000);
    assert_eq!(override_entry["keepRecentTokens"], 20_000);

    orchestrator.apply_compaction_settings(false, 90).expect("apply second");
    let root: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(agent_dir.join("settings.json")).expect("read"))
            .expect("json");
    assert_eq!(root["compaction"]["enabled"], false);
    assert_eq!(root["compaction"]["reserveTokens"], 12_800);
    assert_eq!(
        root["compaction"]["modelOverrides"]["Magpie/auto/deepseek-v4.1-flash"]["reserveTokens"],
        10_000
    );
}
