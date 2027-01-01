//! 运行时键值存储抽象：生产写 SQLite app_settings，测试用内存实现。

use std::collections::HashMap;
use std::sync::Mutex;

use just_store::SqliteStore;

/// app_settings 风格键值接口（值必须是合法 JSON 文本）。
pub trait KeyValueStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    fn delete(&self, key: &str) -> Result<(), String>;
}

/// 基于 `SqliteStore::app_settings` 的实现（schema_version=1）。
#[derive(Clone)]
pub struct SqliteKeyValueStore {
    store: SqliteStore,
}

impl SqliteKeyValueStore {
    pub fn new(store: SqliteStore) -> Self {
        Self { store }
    }

    pub fn store(&self) -> &SqliteStore {
        &self.store
    }
}

impl KeyValueStore for SqliteKeyValueStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.store
            .get_app_setting_optional(key)
            .map(|setting| setting.map(|setting| setting.value))
            .map_err(|error| error.to_string())
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.store.set_app_setting(key, value).map(|_| ()).map_err(|error| error.to_string())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        match self.store.delete_app_setting(key) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == "not_found" => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// 内存实现（单测/夹具）。
#[derive(Default)]
pub struct MemoryKeyValueStore {
    values: Mutex<HashMap<String, String>>,
}

impl MemoryKeyValueStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> HashMap<String, String> {
        self.values.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }
}

impl KeyValueStore for MemoryKeyValueStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.values.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(key).cloned())
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        // 与 app_settings 相同：写入前验证是合法 JSON。
        serde_json::from_str::<serde_json::Value>(value)
            .map_err(|error| format!("值不是合法 JSON：{error}"))?;
        self.values
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        self.values.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(key);
        Ok(())
    }
}
