#![allow(dead_code)]

use std::path::PathBuf;

use just_contracts::{ModelSpec, ProviderApi, ProviderProfile, Workspace};
use just_settings::{ModelInput, ProviderInput, SettingsService};
use just_store::SqliteStore;
use tempfile::TempDir;

pub struct TestEnv {
    pub dir: TempDir,
    pub db_path: PathBuf,
    pub service: SettingsService,
}

impl TestEnv {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("settings.sqlite");
        let store = SqliteStore::open(&db_path).unwrap();
        Self { dir, db_path, service: SettingsService::new(store) }
    }

    pub fn reopen(&self) -> SettingsService {
        SettingsService::new(SqliteStore::open(&self.db_path).unwrap())
    }
}

pub fn workspace(service: &SettingsService, name: &str) -> Workspace {
    service.store().create_workspace(&format!("D:/work/{name}"), name, true).unwrap()
}

pub fn add_provider(service: &SettingsService, name: &str, enabled: bool) -> ProviderProfile {
    service
        .create_provider(
            ProviderInput::new(name, "https://api.example.com/v1", ProviderApi::OpenAiCompletions)
                .with_enabled(enabled),
        )
        .unwrap()
}

pub fn add_model(
    service: &SettingsService,
    provider_id: &str,
    name: &str,
    upstream_id: &str,
    enabled: bool,
) -> ModelSpec {
    service
        .create_model(provider_id, ModelInput::new(name, upstream_id, 128_000, 16_384).with_enabled(enabled))
        .unwrap()
}
