//! # just-settings
//!
//! Just Agent 的模型提供商、系统提示词预设、权限预设与审批状态机服务（工单 JA-05）。
//! 本 crate 只做纯逻辑与存储交互（经 `just-store`），不触发真实工具、不发网络请求、不做 UI。
//!
//! 三类能力：
//!
//! - **提供商与模型**：[SettingsService] 的 `create_provider` / `update_provider` /
//!   `create_model` / `update_model` 等方法校验并保存 `ProviderProfile` / `ModelSpec`；
//!   API key 只接受 `CredentialRef`（环境变量名或 Windows 凭据管理器条目名）。
//!   `set_global_default_model`、`set_global_model_allowlist`、`set_workspace_model_allowlist`
//!   配置可选项，`available_models` 与 `resolve_model` 解析当前作用域可用模型并支持默认回退。
//! - **系统提示词**：[SettingsService] 的 `create_prompt_preset` / `update_prompt_preset` /
//!   `resolve_prompt_preset_for` 等；优先级固定为会话显式 > 工作区默认 > 全局默认 > Just 默认。
//!   内置 `Just 默认` 永远无覆写；[render_system_prompt] 只在末尾追加（`Append`）或替换（`Replace`），
//!   不会改写默认提示词的构造。
//! - **权限与审批**：[evaluate_tool_request] / [explain_tool_request] 是纯函数策略；
//!   [ApprovalBroker] 实现 `None → Pending → ApprovedOnce / ApprovedForSession / ApprovedAlways /
//!   Denied / Expired` 状态机；`default_permission_preset` 默认返回 `FullAccess`。
//!
//! 公开接口、语义与示例见 crate 的 `README.md`。`Cargo.lock` 由协调者统一维护。
//!
//! ```no_run
//! use just_contracts::{PermissionPreset, ProviderApi};
//! use just_settings::{ModelInput, ProviderInput, SettingsService};
//! use just_store::SqliteStore;
//!
//! # fn main() -> Result<(), just_contracts::ServiceError> {
//! let store = SqliteStore::open("just-agent.sqlite")?;
//! let settings = SettingsService::new(store);
//! let provider = settings.create_provider(ProviderInput::new(
//!     "本地兼容服务",
//!     "https://api.example.com/v1",
//!     ProviderApi::OpenAiCompletions,
//! ))?;
//! let model = settings.create_model(&provider.id, ModelInput::new("示例模型", "demo-model", 128_000, 16_000))?;
//! settings.set_global_default_model(Some(&model.id))?;
//! let resolved = settings.resolve_model(None, None)?;
//! assert_eq!(resolved.model.id, model.id);
//! assert_eq!(settings.default_permission_preset()?, PermissionPreset::FullAccess);
//! # Ok(())
//! # }
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod approval;
mod keys;
pub mod labels;
pub mod permission;
pub mod prompt;
pub mod provider;
pub mod service;
pub mod shell;
mod snapshot;
mod subagents;

pub use approval::{
    ApprovalAnswer, ApprovalBroker, ApprovalGrant, ApprovalRequest, GrantKind, RequestOutcome, TargetClass,
};
pub use labels::{
    approval_decision_label_zh, approval_status_label_zh, credential_ref_kind_label_zh,
    input_modality_label_zh, provider_api_label_zh,
};
pub use permission::{
    evaluate_tool_request, explain_tool_request, path_is_within_workspace, ToolKind, ToolPolicyDecision,
    ToolTarget,
};
pub use prompt::{
    preview_prompt_preset_value, prompt_mode_label_zh, prompt_mode_warning_zh, render_system_prompt,
    PromptPresetInput, PromptPresetPreview, PromptSource, RenderedSystemPrompt, ResolvedPromptPreset,
    MAX_PRESET_DESCRIPTION_CHARS, MAX_PRESET_NAME_CHARS, MAX_PRESET_TEXT_CHARS, MAX_SYSTEM_PROMPT_CHARS,
    REPLACE_MODE_WARNING_ZH,
};
pub use provider::{
    normalize_model_input, validate_base_url, validate_credential_ref, validate_provider_input, ModelInput,
    ModelSource, ProviderInput, ResolvedModel, MAX_BASE_URL_CHARS, MAX_CREDENTIAL_REF_CHARS, MAX_HOST_CHARS,
    MAX_HOST_LABEL_CHARS, MAX_MODEL_NAME_CHARS, MAX_PROVIDER_NAME_CHARS, MAX_UPSTREAM_MODEL_ID_CHARS,
};
pub use service::SettingsService;
