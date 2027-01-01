//! app_settings 的键名与 value schema 版本（内部实现细节，不属于跨 crate 契约）。

/// 本 crate 写入 app_settings 的 value schema 版本（写入 `value_schema_version` 列）。
pub(crate) const SETTINGS_SCHEMA_VERSION: u32 = 1;

pub(crate) const KEY_GLOBAL_DEFAULT_MODEL: &str = "settings.models.global_default";
pub(crate) const KEY_TITLE_DEFAULT_MODEL: &str = "settings.models.title_default";
pub(crate) const KEY_TIMELINE_SUMMARY_DEFAULT_MODEL: &str = "settings.models.timeline_summary_default";
pub(crate) const KEY_SUBAGENT_DEFAULT_MODEL: &str = "settings.models.subagent_default";
pub(crate) const KEY_SUBAGENTS_ENABLED: &str = "settings.subagents.enabled";
pub(crate) const KEY_SUBAGENTS_DEFAULT_THINKING: &str = "settings.subagents.default_thinking";
pub(crate) const KEY_SUBAGENTS_MAX_DEPTH: &str = "settings.subagents.max_depth";
pub(crate) const KEY_SUBAGENTS_MAX_CONCURRENT: &str = "settings.subagents.max_concurrent";
pub(crate) const KEY_GLOBAL_MODEL_ALLOWLIST: &str = "settings.models.global_allowlist";
pub(crate) const KEY_WORKSPACE_MODEL_ALLOWLIST_PREFIX: &str = "settings.models.workspace_allowlist.";
pub(crate) const KEY_GLOBAL_DEFAULT_PROMPT: &str = "settings.prompts.global_default";
pub(crate) const KEY_WORKSPACE_DEFAULT_PROMPT_PREFIX: &str = "settings.prompts.workspace_default.";
pub(crate) const KEY_DEFAULT_PERMISSION: &str = "settings.permissions.default";
pub(crate) const KEY_SHELL_PWSH7_PATH: &str = "settings.shell.pwsh7_path";

pub(crate) fn workspace_model_allowlist_key(workspace_id: &str) -> String {
    format!("{KEY_WORKSPACE_MODEL_ALLOWLIST_PREFIX}{workspace_id}")
}

pub(crate) fn workspace_default_prompt_key(workspace_id: &str) -> String {
    format!("{KEY_WORKSPACE_DEFAULT_PROMPT_PREFIX}{workspace_id}")
}
