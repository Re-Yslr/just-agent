//! 模型提供商与模型规格服务：校验、CRUD、allowlist 解析与默认模型回退。
//!
//! 凭据只以 `just_contracts::CredentialRef`（环境变量名或 Windows 凭据管理器条目名）保存，
//! 本 crate 的接口从不接收明文 API key；[ProviderInput] 的 `Debug` 也不显示引用名。

use std::collections::{HashMap, HashSet};
use std::fmt;

use just_contracts::{
    CredentialRef, Id, InputModality, ModelSpec, ProviderApi, ProviderProfile, ServiceError, ServiceResult,
    ThinkingLevel,
};
use serde::{Deserialize, Serialize};

use crate::keys;
use crate::service::{ensure_max_chars, trimmed_non_empty, SettingsService};

/// 提供商名称最多字符数（Unicode 字符）。
pub const MAX_PROVIDER_NAME_CHARS: usize = 80;
/// 提供商 base_url 最多字符数。
pub const MAX_BASE_URL_CHARS: usize = 2048;
/// 凭据引用名最多字符数。
pub const MAX_CREDENTIAL_REF_CHARS: usize = 256;
/// 模型显示名称最多字符数。
pub const MAX_MODEL_NAME_CHARS: usize = 80;
/// 上游 model_id 最多字符数。
pub const MAX_UPSTREAM_MODEL_ID_CHARS: usize = 200;
/// 主机名总长度上限（ASCII 字符，按 RFC 1035/1123 的 253 字符习惯）。
pub const MAX_HOST_CHARS: usize = 253;
/// 主机名单个标签长度上限。
pub const MAX_HOST_LABEL_CHARS: usize = 63;

/// 新建或更新提供商的输入。
///
/// 注意：这里没有明文 API key 字段，只有 [CredentialRef] 引用。
/// `Debug` 输出不包含引用名（仅显示是否存在凭据引用）。
#[derive(Clone, PartialEq, Eq)]
pub struct ProviderInput {
    /// 提供商显示名（必填，去除首尾空白后最多 80 字，不含控制字符）。
    pub name: String,
    /// API 基础地址（必填，`http://` 或 `https://`，含有效主机名，可带端口；不得含用户名/密码）。
    pub base_url: String,
    /// 上游 API 类型；至少支持 `openai-completions`。
    pub api: ProviderApi,
    /// 凭据引用；绝不保存或回显明文 API key。
    pub api_key_ref: Option<CredentialRef>,
    /// 是否启用；停用的提供商下的模型不参与可用模型解析。
    pub enabled: bool,
}

impl ProviderInput {
    /// 以必填字段构造启用的提供商输入（无凭据引用）。
    pub fn new(name: impl Into<String>, base_url: impl Into<String>, api: ProviderApi) -> Self {
        Self { name: name.into(), base_url: base_url.into(), api, api_key_ref: None, enabled: true }
    }

    /// 设置凭据引用。
    pub fn with_api_key_ref(mut self, reference: Option<CredentialRef>) -> Self {
        self.api_key_ref = reference;
        self
    }

    /// 设置是否启用。
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

impl fmt::Debug for ProviderInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let credential = if self.api_key_ref.is_some() { "Some(<已隐藏的凭据引用>)" } else { "None" };
        f.debug_struct("ProviderInput")
            .field("name", &self.name)
            .field("base_url", &self.base_url)
            .field("api", &self.api)
            .field("api_key_ref", &credential)
            .field("enabled", &self.enabled)
            .finish()
    }
}

fn validate_provider_fields(input: &ProviderInput) -> ServiceResult<ProviderInput> {
    let name = trimmed_non_empty("提供商名称", &input.name)?;
    ensure_max_chars("提供商名称", &name, MAX_PROVIDER_NAME_CHARS)?;
    if name.chars().any(char::is_control) {
        return Err(ServiceError::invalid_input("提供商名称不能包含控制字符（换行、制表符等）"));
    }
    let base_url = validate_base_url(&input.base_url)?;
    if let Some(reference) = &input.api_key_ref {
        validate_credential_ref(reference)?;
    }
    Ok(ProviderInput {
        name,
        base_url,
        api: input.api,
        api_key_ref: input.api_key_ref.clone(),
        enabled: input.enabled,
    })
}

/// 校验并规范化提供商输入（名称与 URL 去首尾空白），供 UI 在提交前实时检查。
pub fn validate_provider_input(input: &ProviderInput) -> ServiceResult<()> {
    validate_provider_fields(input).map(|_| ())
}

/// 校验并规范化 base_url；合法时返回去首尾空白后的字符串。
///
/// 要求：`http://` 或 `https://`（大小写不敏感）、无空白/控制字符、端口为 1–65535 的数字、
/// 不允许在 URL 中嵌入用户名或密码（请改用凭据引用）。主机名规则：
/// - 方括号 IPv6 必须能解析为合法的 `Ipv6Addr`（拒绝 `[::::]` 等）；
/// - 普通主机名按 ASCII LDH 标签校验：标签 1–63 字符、总长不超过 253、不允许空标签
///   （`example..com`、前导/尾随点）、标签首尾不得是连字符；只允许 ASCII 字母/数字/连字符/点
///   （国际化域名请使用 punycode `xn--`，不接受原始非 ASCII 字符）；
/// - 全数字和点的 IPv4 形式必须能解析为合法的点分十进制 IPv4 地址。
pub fn validate_base_url(raw: &str) -> ServiceResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ServiceError::invalid_input("提供商 base_url 不能为空；示例：https://api.openai.com/v1"));
    }
    if trimmed.chars().count() > MAX_BASE_URL_CHARS {
        return Err(ServiceError::invalid_input(format!(
            "提供商 base_url 过长：最多 {MAX_BASE_URL_CHARS} 个字符"
        )));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ServiceError::invalid_input("提供商 base_url 不能包含空白或控制字符"));
    }
    let lower = trimmed.to_ascii_lowercase();
    let scheme_len = if lower.starts_with("https://") {
        "https://".len()
    } else if lower.starts_with("http://") {
        "http://".len()
    } else {
        return Err(ServiceError::invalid_input(
            "提供商 base_url 必须以 http:// 或 https:// 开头；示例：https://api.openai.com/v1",
        ));
    };
    let rest = &trimmed[scheme_len..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err(ServiceError::invalid_input(
            "提供商 base_url 缺少主机名；示例：https://api.openai.com/v1",
        ));
    }
    if authority.contains('@') {
        return Err(ServiceError::invalid_input(
            "提供商 base_url 不能包含用户名或密码；请改用 api_key_ref 保存凭据引用",
        ));
    }
    let (host, port_text, ipv6) = split_authority(authority)?;
    if host.is_empty() {
        return Err(ServiceError::invalid_input(
            "提供商 base_url 缺少主机名；示例：https://api.openai.com/v1",
        ));
    }
    if ipv6 {
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(ServiceError::invalid_input(
                "提供商 base_url 的 IPv6 主机格式无效；示例：http://[::1]:8080/v1",
            ));
        }
    } else {
        validate_hostname(host)?;
    }
    if let Some(port_text) = port_text {
        if port_text.is_empty() || !port_text.chars().all(|c| c.is_ascii_digit()) {
            return Err(ServiceError::invalid_input("提供商 base_url 的端口必须是 1–65535 的数字"));
        }
        let port: u32 = port_text
            .parse()
            .map_err(|_| ServiceError::invalid_input("提供商 base_url 的端口必须是 1–65535 的数字"))?;
        if !(1..=65535).contains(&port) {
            return Err(ServiceError::invalid_input("提供商 base_url 的端口必须在 1–65535 之间"));
        }
    }
    Ok(trimmed.to_owned())
}

fn validate_hostname(host: &str) -> ServiceResult<()> {
    if !host.is_ascii() {
        return Err(ServiceError::invalid_input(
            "提供商 base_url 的主机名只支持 ASCII 字母、数字、连字符与点；国际化域名请使用 punycode（xn--）",
        ));
    }
    if host.len() > MAX_HOST_CHARS {
        return Err(ServiceError::invalid_input(format!(
            "提供商 base_url 的主机名过长：最多 {MAX_HOST_CHARS} 个字符"
        )));
    }
    if host.chars().all(|c| c.is_ascii_digit() || c == '.') {
        if host.parse::<std::net::Ipv4Addr>().is_err() {
            return Err(ServiceError::invalid_input(
                "提供商 base_url 的 IPv4 主机格式无效；示例：http://127.0.0.1:11434/v1",
            ));
        }
        return Ok(());
    }
    for label in host.split('.') {
        if label.is_empty() {
            return Err(ServiceError::invalid_input(
                "提供商 base_url 的主机名包含空标签（例如 example..com、前导点或尾随点）；请检查域名",
            ));
        }
        if label.len() > MAX_HOST_LABEL_CHARS {
            return Err(ServiceError::invalid_input(format!(
                "提供商 base_url 的主机名标签过长：单个标签最多 {MAX_HOST_LABEL_CHARS} 个字符"
            )));
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(ServiceError::invalid_input("提供商 base_url 的主机名标签不能以连字符开头或结尾"));
        }
        if !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(ServiceError::invalid_input(
                "提供商 base_url 的主机名只能包含 ASCII 字母、数字、连字符与点；国际化域名请使用 punycode（xn--）",
            ));
        }
        if !label.chars().any(|c| c.is_ascii_alphanumeric()) {
            return Err(ServiceError::invalid_input("提供商 base_url 的主机名标签无效；请检查域名"));
        }
    }
    Ok(())
}

fn split_authority(authority: &str) -> ServiceResult<(&str, Option<&str>, bool)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let Some(close) = rest.find(']') else {
            return Err(ServiceError::invalid_input(
                "提供商 base_url 的 IPv6 主机缺少右方括号 ]；示例：http://[::1]:8080/v1",
            ));
        };
        let host = &rest[..close];
        let after = &rest[close + 1..];
        if after.is_empty() {
            return Ok((host, None, true));
        }
        if let Some(port) = after.strip_prefix(':') {
            return Ok((host, Some(port), true));
        }
        return Err(ServiceError::invalid_input(
            "提供商 base_url 的主机与端口格式无效；IPv6 示例：http://[::1]:8080/v1",
        ));
    }
    if let Some((host, port)) = authority.rsplit_once(':') {
        if host.contains(':') {
            return Err(ServiceError::invalid_input(
                "提供商 base_url 的 IPv6 主机必须使用方括号；示例：http://[::1]:8080/v1",
            ));
        }
        return Ok((host, Some(port), false));
    }
    Ok((authority, None, false))
}

/// 校验凭据引用（只检查引用名的格式，不读取任何凭据值）。
///
/// 环境变量名须为 `[A-Za-z_][A-Za-z0-9_]*`；Windows 凭据管理器条目名非空、无控制字符、
/// 不超过 256 字符。错误信息只描述格式，不回显调用方传入的内容。
pub fn validate_credential_ref(reference: &CredentialRef) -> ServiceResult<()> {
    match reference {
        CredentialRef::Environment { variable } => {
            if variable.is_empty() {
                return Err(ServiceError::invalid_input("凭据引用无效：环境变量名不能为空"));
            }
            if variable.chars().count() > MAX_CREDENTIAL_REF_CHARS {
                return Err(ServiceError::invalid_input(format!(
                    "凭据引用无效：环境变量名最多 {MAX_CREDENTIAL_REF_CHARS} 个字符"
                )));
            }
            let mut chars = variable.chars();
            let Some(first) = chars.next() else {
                return Err(ServiceError::invalid_input("凭据引用无效：环境变量名不能为空"));
            };
            if !(first.is_ascii_alphabetic() || first == '_') {
                return Err(ServiceError::invalid_input("凭据引用无效：环境变量名必须以字母或下划线开头"));
            }
            if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(ServiceError::invalid_input(
                    "凭据引用无效：环境变量名只能包含字母、数字和下划线",
                ));
            }
            Ok(())
        }
        CredentialRef::WindowsCredentialManager { target } => {
            if target.trim().is_empty() {
                return Err(ServiceError::invalid_input("凭据引用无效：Windows 凭据管理器条目名不能为空"));
            }
            if target != target.trim() {
                return Err(ServiceError::invalid_input(
                    "凭据引用无效：Windows 凭据管理器条目名不能以空白开头或结尾",
                ));
            }
            if target.chars().count() > MAX_CREDENTIAL_REF_CHARS {
                return Err(ServiceError::invalid_input(format!(
                    "凭据引用无效：Windows 凭据管理器条目名最多 {MAX_CREDENTIAL_REF_CHARS} 个字符"
                )));
            }
            if target.chars().any(char::is_control) {
                return Err(ServiceError::invalid_input(
                    "凭据引用无效：Windows 凭据管理器条目名不能包含控制字符",
                ));
            }
            Ok(())
        }
    }
}

/// 新建或更新模型规格的输入（不含本地 id / provider_id / 时间戳）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInput {
    /// 模型显示名称（必填，最多 80 字）。
    pub name: String,
    /// 上游模型 ID（发送给提供商的 model 字段，必填，最多 200 字）。
    pub model_id: String,
    /// 上下文窗口容量上限（必须大于 0）。
    pub context_window: u32,
    /// 最大输出 token 数（必须大于 0 且不超过 `context_window`）。
    pub max_output_tokens: u32,
    /// 支持的输入模态（必须包含 text；重复项会被去重）。
    pub input: Vec<InputModality>,
    /// 支持的推理档位能力（允许为空；重复项会被去重并按档位顺序规范化）。
    pub reasoning_levels: Vec<ThinkingLevel>,
    /// 是否启用；停用的模型不会出现在可用模型解析结果中。
    pub enabled: bool,
}

impl ModelInput {
    /// 以必填字段构造启用的模型输入：默认仅文本输入、无推理档位。
    pub fn new(
        name: impl Into<String>,
        model_id: impl Into<String>,
        context_window: u32,
        max_output_tokens: u32,
    ) -> Self {
        Self {
            name: name.into(),
            model_id: model_id.into(),
            context_window,
            max_output_tokens,
            input: vec![InputModality::Text],
            reasoning_levels: Vec::new(),
            enabled: true,
        }
    }

    /// 设置支持的能力输入模态。
    pub fn with_input(mut self, input: Vec<InputModality>) -> Self {
        self.input = input;
        self
    }

    /// 设置支持的推理档位。
    pub fn with_reasoning_levels(mut self, reasoning_levels: Vec<ThinkingLevel>) -> Self {
        self.reasoning_levels = reasoning_levels;
        self
    }

    /// 设置是否启用。
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// 校验并规范化模型输入：
///
/// - `name`、`model_id` 必填且不超过长度上限、不含控制字符；
/// - `context_window`、`max_output_tokens` 必须大于 0，且输出上限不超过上下文窗口；
/// - `input` 非空且必须包含 `Text`；按 `Text`、`Image` 顺序去重；
/// - `reasoning_levels` 按 `Off`→`Max` 顺序去重（允许为空）。
pub fn normalize_model_input(mut input: ModelInput) -> ServiceResult<ModelInput> {
    let name = trimmed_non_empty("模型名称", &input.name)?;
    ensure_max_chars("模型名称", &name, MAX_MODEL_NAME_CHARS)?;
    if name.chars().any(char::is_control) {
        return Err(ServiceError::invalid_input("模型名称不能包含控制字符（换行、制表符等）"));
    }
    let model_id = trimmed_non_empty("上游 model_id", &input.model_id)?;
    ensure_max_chars("上游 model_id", &model_id, MAX_UPSTREAM_MODEL_ID_CHARS)?;
    if model_id.chars().any(char::is_control) {
        return Err(ServiceError::invalid_input("上游 model_id 不能包含控制字符"));
    }
    if input.context_window == 0 {
        return Err(ServiceError::invalid_input("context_window 必须大于 0"));
    }
    if input.max_output_tokens == 0 {
        return Err(ServiceError::invalid_input("max_output_tokens 必须大于 0"));
    }
    if input.max_output_tokens > input.context_window {
        return Err(ServiceError::invalid_input(format!(
            "max_output_tokens（{}）不能大于 context_window（{}）",
            input.max_output_tokens, input.context_window
        )));
    }
    if input.input.is_empty() {
        return Err(ServiceError::invalid_input("模型至少需要一种输入类型（例如 text）；请检查 input 配置"));
    }
    let has_text = input.input.contains(&InputModality::Text);
    let has_image = input.input.contains(&InputModality::Image);
    if !has_text {
        return Err(ServiceError::invalid_input("模型输入类型必须包含 text；纯图片模型不能用于对话"));
    }
    let mut modalities = vec![InputModality::Text];
    if has_image {
        modalities.push(InputModality::Image);
    }
    let requested_levels: HashSet<ThinkingLevel> = input.reasoning_levels.iter().copied().collect();
    let levels: Vec<ThinkingLevel> =
        ThinkingLevel::ALL.iter().copied().filter(|level| requested_levels.contains(level)).collect();
    input.name = name;
    input.model_id = model_id;
    input.input = modalities;
    input.reasoning_levels = levels;
    Ok(input)
}

/// 模型解析结果的来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSource {
    /// 使用调用方/会话显式指定的模型。
    Requested,
    /// 未指定模型，使用通过 allowlist 的全局默认模型。
    GlobalDefault,
    /// 未指定模型且全局默认不可用时，回退到当前作用域可用模型列表的第一个。
    Fallback,
}

impl ModelSource {
    /// 中文来源说明。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Requested => "显式指定模型",
            Self::GlobalDefault => "全局默认模型",
            Self::Fallback => "可用模型回退",
        }
    }
}

/// `resolve_model` 的结果：模型、所属提供商、来源与中文说明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModel {
    /// 解析出的可用模型规格。
    pub model: ModelSpec,
    /// 模型所属且已启用的提供商配置。
    pub provider: ProviderProfile,
    /// 选择来源。
    pub source: ModelSource,
    /// 面向用户的中文说明（包含回退原因）。
    pub reason_zh: String,
}

impl SettingsService {
    /// 新建提供商。名称唯一（冲突返回 `Conflict`）；`api_key_ref` 只保存引用。
    pub fn create_provider(&self, input: ProviderInput) -> ServiceResult<ProviderProfile> {
        let normalized = validate_provider_fields(&input)?;
        self.store.create_provider(
            &normalized.name,
            &normalized.base_url,
            normalized.api,
            normalized.api_key_ref,
            None,
            normalized.enabled,
        )
    }

    /// 更新提供商（名称、base_url、api、凭据引用、启用状态）；保留其默认模型设置。
    pub fn update_provider(&self, provider_id: &str, input: ProviderInput) -> ServiceResult<ProviderProfile> {
        let id = trimmed_non_empty("提供商 ID", provider_id)?;
        let existing = self.store.get_provider(&id)?;
        let normalized = validate_provider_fields(&input)?;
        let updated = ProviderProfile {
            id: existing.id,
            name: normalized.name,
            base_url: normalized.base_url,
            api: normalized.api,
            api_key_ref: normalized.api_key_ref,
            default_model: existing.default_model,
            enabled: normalized.enabled,
            created_at: existing.created_at,
            updated_at: existing.updated_at,
        };
        self.store.update_provider(&updated)
    }

    /// 按 id 取提供商；不存在返回 `NotFound`。
    pub fn get_provider(&self, provider_id: &str) -> ServiceResult<ProviderProfile> {
        self.store.get_provider(provider_id)
    }

    /// 列出全部提供商（按名称）。
    pub fn list_providers(&self) -> ServiceResult<Vec<ProviderProfile>> {
        self.store.list_providers()
    }

    /// 删除提供商（级联其模型并清理对话引用）。
    ///
    /// 顺序与原子性保证：先完整预读并校验本服务管理的全部设置，再计算清理后的设置新值并写回
    /// （幂等、仅写有变化的键），最后才删除实体。任何设置 JSON 损坏、`value_schema_version`
    /// 不匹配或 ID 校验失败都会在写入前返回可读中文错误，此时提供商、模型与设置均保持原样。
    /// 若清理写入在某一步失败，实体尚未删除，重复调用会重新预检并继续完成清理。
    pub fn delete_provider(&self, provider_id: &str) -> ServiceResult<()> {
        let id = trimmed_non_empty("提供商 ID", provider_id)?;
        let provider = self.store.get_provider(&id)?;
        let settings = self.load_managed_settings()?;
        let model_ids: HashSet<Id> =
            self.store.list_models_by_provider(&provider.id)?.into_iter().map(|model| model.id).collect();
        let cleanup = settings.cleanup_for_removed_models(&model_ids)?;
        self.apply_settings_cleanup(&cleanup)?;
        self.store.delete_provider(&provider.id)
    }

    /// 设置提供商自身的默认模型（与全局默认模型相互独立）；`None` 清除。
    pub fn set_provider_default_model(
        &self,
        provider_id: &str,
        model_id: Option<&str>,
    ) -> ServiceResult<ProviderProfile> {
        let provider = trimmed_non_empty("提供商 ID", provider_id)?;
        let model = match model_id {
            Some(raw) => Some(trimmed_non_empty("模型 ID", raw)?),
            None => None,
        };
        self.store.set_provider_default_model(&provider, model.as_deref())
    }

    /// 新建模型（挂在指定提供商下）；模型输入会校验并规范化。
    pub fn create_model(&self, provider_id: &str, input: ModelInput) -> ServiceResult<ModelSpec> {
        let provider = trimmed_non_empty("提供商 ID", provider_id)?;
        let normalized = normalize_model_input(input)?;
        self.store.create_model(
            &provider,
            &normalized.name,
            &normalized.model_id,
            normalized.context_window,
            normalized.max_output_tokens,
            &normalized.input,
            &normalized.reasoning_levels,
            normalized.enabled,
        )
    }

    /// 更新模型（名称、上游 id、容量、输入/推理能力、启用状态）；provider 归属保持不变。
    pub fn update_model(&self, model_id: &str, input: ModelInput) -> ServiceResult<ModelSpec> {
        let id = trimmed_non_empty("模型 ID", model_id)?;
        let existing = self.store.get_model(&id)?;
        let normalized = normalize_model_input(input)?;
        let updated = ModelSpec {
            id: existing.id,
            provider_id: existing.provider_id,
            name: normalized.name,
            model_id: normalized.model_id,
            context_window: normalized.context_window,
            max_output_tokens: normalized.max_output_tokens,
            input: normalized.input,
            reasoning_levels: normalized.reasoning_levels,
            enabled: normalized.enabled,
            created_at: existing.created_at,
            updated_at: existing.updated_at,
        };
        self.store.update_model(&updated)
    }

    /// 按 id 取模型；不存在返回 `NotFound`。
    pub fn get_model(&self, model_id: &str) -> ServiceResult<ModelSpec> {
        self.store.get_model(model_id)
    }

    /// 列出全部模型。
    pub fn list_models(&self) -> ServiceResult<Vec<ModelSpec>> {
        self.store.list_models()
    }

    /// 列出某提供商下的模型；提供商不存在返回 `NotFound`。
    pub fn list_models_by_provider(&self, provider_id: &str) -> ServiceResult<Vec<ModelSpec>> {
        self.store.list_models_by_provider(provider_id)
    }

    /// 删除模型（store 同时清理 provider.default_model / conversation.model_ref）。
    ///
    /// 与 [Self::delete_provider] 相同的顺序：先完整预读校验全部设置并幂等清理默认模型/allowlist 引用，
    /// 最后删除模型；损坏、版本不符或校验失败时在写入前返回错误，模型与设置保持原样。
    pub fn delete_model(&self, model_id: &str) -> ServiceResult<()> {
        let id = trimmed_non_empty("模型 ID", model_id)?;
        let model = self.store.get_model(&id)?;
        let settings = self.load_managed_settings()?;
        let cleanup = settings.cleanup_for_removed_models(&HashSet::from([model.id.clone()]))?;
        self.apply_settings_cleanup(&cleanup)?;
        self.store.delete_model(&model.id)
    }

    /// 全局默认模型设置（仅返回仍存在的模型 id）：`None` 表示未设置或引用已失效。
    pub fn global_default_model(&self) -> ServiceResult<Option<Id>> {
        self.default_model_setting(keys::KEY_GLOBAL_DEFAULT_MODEL, "全局默认模型")
    }

    /// 标题取名默认模型；未设置时由调用方回退到全局默认模型。
    pub fn title_default_model(&self) -> ServiceResult<Option<Id>> {
        self.default_model_setting(keys::KEY_TITLE_DEFAULT_MODEL, "标题取名默认模型")
    }

    /// 时间线总结默认模型；未设置时由调用方回退到全局默认模型。
    pub fn timeline_summary_default_model(&self) -> ServiceResult<Option<Id>> {
        self.default_model_setting(keys::KEY_TIMELINE_SUMMARY_DEFAULT_MODEL, "时间线总结默认模型")
    }

    pub(crate) fn default_model_setting(&self, key: &str, label: &str) -> ServiceResult<Option<Id>> {
        let Some(id) = self.read_json::<Id>(key, label)? else {
            return Ok(None);
        };
        match self.store.get_model(&id) {
            Ok(_) => Ok(Some(id)),
            Err(ServiceError::NotFound { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// 设置全局默认模型；`None` 清除。模型必须存在、已启用、其提供商已启用，且在全局允许列表内。
    ///
    /// allowlist 变化不会自动改写此设置；解析时若默认模型不可用会回退到第一个可用模型。
    pub fn set_global_default_model(&self, model_id: Option<&str>) -> ServiceResult<Option<Id>> {
        self.set_default_model_setting(keys::KEY_GLOBAL_DEFAULT_MODEL, "全局默认模型", model_id)
    }

    /// 设置标题取名默认模型；`None` 清除。校验规则与全局默认模型一致。
    pub fn set_title_default_model(&self, model_id: Option<&str>) -> ServiceResult<Option<Id>> {
        self.set_default_model_setting(keys::KEY_TITLE_DEFAULT_MODEL, "标题取名默认模型", model_id)
    }

    /// 设置时间线总结默认模型；`None` 清除。校验规则与全局默认模型一致。
    pub fn set_timeline_summary_default_model(&self, model_id: Option<&str>) -> ServiceResult<Option<Id>> {
        self.set_default_model_setting(
            keys::KEY_TIMELINE_SUMMARY_DEFAULT_MODEL,
            "时间线总结默认模型",
            model_id,
        )
    }

    pub(crate) fn set_default_model_setting(
        &self,
        key: &str,
        label: &str,
        model_id: Option<&str>,
    ) -> ServiceResult<Option<Id>> {
        let Some(raw) = model_id else {
            self.remove_setting(key)?;
            return Ok(None);
        };
        let id = trimmed_non_empty("模型 ID", raw)?;
        let model = self.store.get_model(&id)?;
        let provider = self.store.get_provider(&model.provider_id)?;
        if !model.enabled {
            return Err(ServiceError::invalid_input(format!(
                "模型「{}」已停用，不能设为{label}；请先启用该模型",
                model.name,
            )));
        }
        if !provider.enabled {
            return Err(ServiceError::invalid_input(format!(
                "模型「{}」的提供商「{}」已停用，不能设为{label}；请先启用该提供商",
                model.name, provider.name,
            )));
        }
        if let Some(list) = self.global_model_allowlist()? {
            if !list.contains(&id) {
                return Err(ServiceError::invalid_input(format!(
                    "模型「{}」不在全局模型允许列表中，不能设为{label}；请先将其加入允许列表",
                    model.name,
                )));
            }
        }
        self.write_json(key, &id, label)?;
        Ok(Some(id))
    }

    /// 全局模型允许列表（allowlist）。
    ///
    /// `None`（未设置）表示不限制：所有已启用的模型（且提供商已启用）都允许。
    /// `Some(ids)` 表示只允许列表内的模型；已不存在的模型 id 会被忽略。
    pub fn global_model_allowlist(&self) -> ServiceResult<Option<Vec<Id>>> {
        let Some(list) = self.read_json::<Vec<Id>>(keys::KEY_GLOBAL_MODEL_ALLOWLIST, "全局模型允许列表")?
        else {
            return Ok(None);
        };
        Ok(Some(self.retain_existing_models(list)?))
    }

    /// 设置全局模型允许列表；`None` 清除限制（所有启用模型可用），`Some(&[])` 表示全局无可用模型。
    ///
    /// 列表内每个模型 id 都必须存在（否则 `NotFound`）；重复项去重并保留首次出现顺序。
    pub fn set_global_model_allowlist(&self, model_ids: Option<&[Id]>) -> ServiceResult<Option<Vec<Id>>> {
        let Some(ids) = model_ids else {
            self.remove_setting(keys::KEY_GLOBAL_MODEL_ALLOWLIST)?;
            return Ok(None);
        };
        let validated = self.validate_model_allowlist("全局模型允许列表", ids)?;
        self.write_json(keys::KEY_GLOBAL_MODEL_ALLOWLIST, &validated, "全局模型允许列表")?;
        Ok(Some(validated))
    }

    /// 某工作区的模型允许列表：`None` 表示继承全局列表；`Some(ids)` 进一步限定该工作区可用的模型。
    pub fn workspace_model_allowlist(&self, workspace_id: &str) -> ServiceResult<Option<Vec<Id>>> {
        let workspace = self.ensure_workspace(workspace_id)?;
        let key = keys::workspace_model_allowlist_key(&workspace.id);
        let Some(list) = self.read_json::<Vec<Id>>(&key, "工作区模型允许列表")? else {
            return Ok(None);
        };
        Ok(Some(self.retain_existing_models(list)?))
    }

    /// 设置某工作区的模型允许列表；`None` 清除（恢复继承全局列表）。
    ///
    /// 工作区必须存在；列表内每个模型 id 都必须存在；重复项去重并保留首次出现顺序。
    pub fn set_workspace_model_allowlist(
        &self,
        workspace_id: &str,
        model_ids: Option<&[Id]>,
    ) -> ServiceResult<Option<Vec<Id>>> {
        let workspace = self.ensure_workspace(workspace_id)?;
        let key = keys::workspace_model_allowlist_key(&workspace.id);
        let Some(ids) = model_ids else {
            self.remove_setting(&key)?;
            return Ok(None);
        };
        let validated = self.validate_model_allowlist("工作区模型允许列表", ids)?;
        self.write_json(&key, &validated, "工作区模型允许列表")?;
        Ok(Some(validated))
    }

    /// 解析某作用域（`Some(workspace_id)` 或全局/无工作区）当前可用的模型列表。
    ///
    /// 规则：模型与所属提供商都已启用，并且通过全局 allowlist（若设置）与工作区 allowlist（若设置）。
    /// 顺序固定按模型显示名（不区分大小写）再按本地 id 升序。
    pub fn available_models(&self, workspace_id: Option<&str>) -> ServiceResult<Vec<ModelSpec>> {
        if let Some(workspace_id) = workspace_id {
            self.ensure_workspace(workspace_id)?;
        }
        let global_allow = self.global_model_allowlist()?;
        let workspace_allow = match workspace_id {
            Some(id) => self.workspace_model_allowlist(id)?,
            None => None,
        };
        let usable = self.usable_models()?;
        Ok(usable
            .into_iter()
            .filter(|model| {
                global_allow.as_ref().is_none_or(|list| list.contains(&model.id))
                    && workspace_allow.as_ref().is_none_or(|list| list.contains(&model.id))
            })
            .collect())
    }

    /// 解析当前应使用的模型。
    ///
    /// - `requested_model_id = Some(id)`：必须存在且可用/已授权，否则返回可读错误
    ///   （不存在 `NotFound`；已停用、提供商停用、不在全局/工作区允许列表 `PermissionDenied`）。
    /// - `requested_model_id = None`：优先使用全局默认模型（前提是它在当前作用域可用）；
    ///   否则按固定顺序回退到当前作用域第一个可用模型；没有任何可用模型时返回 `NotFound`。
    pub fn resolve_model(
        &self,
        workspace_id: Option<&str>,
        requested_model_id: Option<&str>,
    ) -> ServiceResult<ResolvedModel> {
        if let Some(workspace_id) = workspace_id {
            self.ensure_workspace(workspace_id)?;
        }
        let global_allow = self.global_model_allowlist()?;
        let workspace_allow = match workspace_id {
            Some(id) => self.workspace_model_allowlist(id)?,
            None => None,
        };
        let providers: HashMap<Id, ProviderProfile> = self
            .store
            .list_providers()?
            .into_iter()
            .map(|provider| (provider.id.clone(), provider))
            .collect();
        if let Some(raw) = requested_model_id {
            let id = trimmed_non_empty("模型 ID", raw)?;
            let model = self.store.get_model(&id)?;
            let provider = providers.get(&model.provider_id).ok_or_else(|| {
                ServiceError::not_found(format!(
                    "模型「{}」的提供商 {} 不存在，请重新配置该模型",
                    model.name, model.provider_id
                ))
            })?;
            if !model.enabled {
                return Err(ServiceError::permission_denied(format!(
                    "模型「{}」已停用，不能使用；请在设置中启用该模型或选择其他可用模型",
                    model.name
                )));
            }
            if !provider.enabled {
                return Err(ServiceError::permission_denied(format!(
                    "模型「{}」所属的提供商「{}」已停用；请先启用该提供商或选择其他可用模型",
                    model.name, provider.name
                )));
            }
            if let Some(list) = &global_allow {
                if !list.contains(&model.id) {
                    return Err(ServiceError::permission_denied(format!(
                        "模型「{}」不在全局模型允许列表中；请先在设置中将其加入允许列表",
                        model.name
                    )));
                }
            }
            if let Some(list) = &workspace_allow {
                if !list.contains(&model.id) {
                    return Err(ServiceError::permission_denied(format!(
                        "模型「{}」未授权给当前工作区；请先在设置的工作区模型允许列表中添加该模型",
                        model.name
                    )));
                }
            }
            let reason_zh = format!("使用显式指定的模型「{}」。", model.name);
            return Ok(ResolvedModel {
                model,
                provider: provider.clone(),
                source: ModelSource::Requested,
                reason_zh,
            });
        }
        let global_default_id = self.read_json::<Id>(keys::KEY_GLOBAL_DEFAULT_MODEL, "全局默认模型")?;
        let available = self.available_models(workspace_id)?;
        let mut fallback_reason: Option<Id> = None;
        if let Some(default_id) = &global_default_id {
            if let Some(model) = available.iter().find(|model| &model.id == default_id) {
                let provider = providers.get(&model.provider_id).cloned().ok_or_else(|| {
                    ServiceError::internal(format!(
                        "可用模型「{}」缺少对应的提供商 {}",
                        model.name, model.provider_id
                    ))
                })?;
                let reason_zh = format!("未指定模型，使用全局默认模型「{}」。", model.name);
                return Ok(ResolvedModel {
                    model: model.clone(),
                    provider,
                    source: ModelSource::GlobalDefault,
                    reason_zh,
                });
            }
            fallback_reason = Some(default_id.clone());
        }
        let scope_zh = if workspace_id.is_some() { "当前工作区" } else { "当前作用域" };
        let Some(first) = available.first() else {
            return Err(ServiceError::not_found(format!(
                "{scope_zh}没有可用模型；请先在设置中启用提供商、授权模型并确认模型已启用"
            )));
        };
        let provider = providers.get(&first.provider_id).cloned().ok_or_else(|| {
            ServiceError::internal(format!(
                "可用模型「{}」缺少对应的提供商 {}",
                first.name, first.provider_id
            ))
        })?;
        let reason_zh = match fallback_reason {
            Some(default_id) => format!(
                "全局默认模型「{default_id}」当前不可用、已停用或未授权给{scope_zh}，已回退到可用模型「{}」。",
                first.name
            ),
            None => format!("未设置全局默认模型，已回退到{scope_zh}的可用模型「{}」。", first.name),
        };
        Ok(ResolvedModel { model: first.clone(), provider, source: ModelSource::Fallback, reason_zh })
    }

    fn validate_model_allowlist(&self, field: &str, ids: &[Id]) -> ServiceResult<Vec<Id>> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for raw in ids {
            let id = trimmed_non_empty(field, raw)?;
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Err(error) = self.store.get_model(&id) {
                if error.code() == "not_found" {
                    return Err(ServiceError::not_found(format!(
                        "{field}引用的模型「{id}」不存在；请先创建该模型或从列表中移除"
                    )));
                }
                return Err(error);
            }
            out.push(id);
        }
        Ok(out)
    }

    fn retain_existing_models(&self, list: Vec<Id>) -> ServiceResult<Vec<Id>> {
        let existing: HashSet<Id> = self.store.list_models()?.into_iter().map(|model| model.id).collect();
        let mut seen = HashSet::new();
        Ok(list.into_iter().filter(|id| existing.contains(id) && seen.insert(id.clone())).collect())
    }

    fn usable_models(&self) -> ServiceResult<Vec<ModelSpec>> {
        let providers: HashMap<Id, ProviderProfile> = self
            .store
            .list_providers()?
            .into_iter()
            .map(|provider| (provider.id.clone(), provider))
            .collect();
        let mut models: Vec<ModelSpec> = self
            .store
            .list_models()?
            .into_iter()
            .filter(|model| {
                model.enabled && providers.get(&model.provider_id).is_some_and(|provider| provider.enabled)
            })
            .collect();
        models
            .sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
        Ok(models)
    }
}
