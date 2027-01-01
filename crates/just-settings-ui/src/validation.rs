//! 表单草稿与纯校验逻辑：提供商、模型、提示词预设。
//!
//! 草稿只保存可编辑字符串；校验只在这里做用户可读的中文检查，随后仍由 just-settings 的服务做权威校验。
//! 凭据字段只接受引用类型与引用名，不存在明文 API key 字段。

use just_contracts::{
    CredentialRef, InputModality, ModelSpec, PromptMode, PromptPreset, ProviderApi, ProviderProfile,
    ServiceError, ServiceResult, ThinkingLevel,
};
use just_settings::{
    MAX_PRESET_DESCRIPTION_CHARS, MAX_PRESET_NAME_CHARS, MAX_PRESET_TEXT_CHARS, ModelInput,
    PromptPresetInput, ProviderInput, normalize_model_input, validate_credential_ref,
    validate_provider_input,
};

fn input_error(message: impl Into<String>) -> ServiceError {
    ServiceError::invalid_input(message)
}

/// 凭据引用类型选择（没有明文 key 输入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CredentialChoice {
    /// 不配置凭据引用。
    #[default]
    None,
    /// 环境变量名。
    Environment,
    /// Windows 凭据管理器条目名。
    WindowsCredentialManager,
}

impl CredentialChoice {
    /// 全部可选值。
    pub const ALL: [Self; 3] = [Self::None, Self::Environment, Self::WindowsCredentialManager];

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::None => "不配置引用",
            Self::Environment => "环境变量",
            Self::WindowsCredentialManager => "Windows 凭据管理器",
        }
    }

    /// 从已有提供商快照推导选择。
    pub fn from_reference(reference: Option<&CredentialRef>) -> Self {
        match reference {
            None => Self::None,
            Some(CredentialRef::Environment { .. }) => Self::Environment,
            Some(CredentialRef::WindowsCredentialManager { .. }) => Self::WindowsCredentialManager,
        }
    }
}

/// 提供商编辑草稿。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDraft {
    /// 提供商显示名。
    pub name: String,
    /// API 基础地址。
    pub base_url: String,
    /// 上游 API 类型。
    pub api: ProviderApi,
    /// 凭据引用类型。
    pub credential_kind: CredentialChoice,
    /// 凭据引用名（环境变量名或凭据管理器条目名；不是密钥值）。
    pub credential_name: String,
    /// 是否启用。
    pub enabled: bool,
}

impl Default for ProviderDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            base_url: String::new(),
            api: ProviderApi::default(),
            credential_kind: CredentialChoice::None,
            credential_name: String::new(),
            enabled: true,
        }
    }
}

impl ProviderDraft {
    /// 新建提供商的空草稿。
    pub fn new() -> Self {
        Self::default()
    }

    /// 从已有提供商快照填充草稿；引用名会回填供编辑引用目标，但绝不包含密钥值。
    pub fn from_profile(profile: &ProviderProfile) -> Self {
        Self {
            name: profile.name.clone(),
            base_url: profile.base_url.clone(),
            api: profile.api,
            credential_kind: CredentialChoice::from_reference(profile.api_key_ref.as_ref()),
            credential_name: profile
                .api_key_ref
                .as_ref()
                .map(|reference| reference.reference_name().to_owned())
                .unwrap_or_default(),
            enabled: profile.enabled,
        }
    }

    /// 构造凭据引用；None 表示不配置。
    pub fn credential_ref(&self) -> ServiceResult<Option<CredentialRef>> {
        let reference = match self.credential_kind {
            CredentialChoice::None => return Ok(None),
            CredentialChoice::Environment => CredentialRef::environment(self.credential_name.trim()),
            CredentialChoice::WindowsCredentialManager => {
                CredentialRef::windows_credential_manager(self.credential_name.trim())
            }
        };
        validate_credential_ref(&reference)?;
        Ok(Some(reference))
    }

    /// 转成 ProviderInput 并做权威字段校验（名称、URL、凭据引用格式）。
    pub fn to_input(&self) -> ServiceResult<ProviderInput> {
        let credential = self.credential_ref()?;
        let input = ProviderInput::new(self.name.trim(), self.base_url.trim(), self.api)
            .with_api_key_ref(credential)
            .with_enabled(self.enabled);
        validate_provider_input(&input)?;
        Ok(input)
    }

    /// 在 to_input 基础上检查提供商名称是否与已有提供商重复（忽略正在编辑的自身）。
    pub fn validate_unique(
        &self,
        existing: &[ProviderProfile],
        editing_provider_id: Option<&str>,
    ) -> ServiceResult<ProviderInput> {
        let input = self.to_input()?;
        if let Some(conflict) = existing.iter().find(|profile| {
            Some(profile.id.as_str()) != editing_provider_id && profile.name.eq_ignore_ascii_case(&input.name)
        }) {
            return Err(input_error(format!("提供商名称已存在：{}", conflict.name)));
        }
        Ok(input)
    }
}

/// 模型规格编辑草稿；容量字段保留字符串，保存时做整数校验。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelDraft {
    /// 模型显示名称。
    pub name: String,
    /// 上游模型 ID。
    pub model_id: String,
    /// 上下文窗口容量（字符串输入）。
    pub context_window: String,
    /// 最大输出 token 数（字符串输入）。
    pub max_output_tokens: String,
    /// 支持的输入模态（默认文本）。
    pub input: Vec<InputModality>,
    /// 支持的推理档位。
    pub reasoning_levels: Vec<ThinkingLevel>,
    /// 是否启用。
    pub enabled: bool,
}

impl Default for ModelDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            model_id: String::new(),
            context_window: String::new(),
            max_output_tokens: String::new(),
            input: vec![InputModality::Text],
            reasoning_levels: Vec::new(),
            enabled: true,
        }
    }
}

impl ModelDraft {
    /// 新建模型的空草稿（默认文本输入、无推理档位、启用）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 从已有模型快照填充草稿。
    pub fn from_spec(spec: &ModelSpec) -> Self {
        Self {
            name: spec.name.clone(),
            model_id: spec.model_id.clone(),
            context_window: spec.context_window.to_string(),
            max_output_tokens: spec.max_output_tokens.to_string(),
            input: spec.input.clone(),
            reasoning_levels: spec.reasoning_levels.clone(),
            enabled: spec.enabled,
        }
    }

    /// 切换输入模态（文本/图片）。
    pub fn toggle_input(&mut self, modality: InputModality) {
        if let Some(index) = self.input.iter().position(|item| *item == modality) {
            self.input.remove(index);
        } else {
            self.input.push(modality);
        }
    }

    /// 是否支持某个输入模态。
    pub fn supports_input(&self, modality: InputModality) -> bool {
        self.input.contains(&modality)
    }

    /// 切换推理档位。
    pub fn toggle_reasoning(&mut self, level: ThinkingLevel) {
        if let Some(index) = self.reasoning_levels.iter().position(|item| *item == level) {
            self.reasoning_levels.remove(index);
        } else {
            self.reasoning_levels.push(level);
        }
    }

    /// 是否支持某个推理档位。
    pub fn supports_reasoning(&self, level: ThinkingLevel) -> bool {
        self.reasoning_levels.contains(&level)
    }

    /// 转成 ModelInput 并做权威校验与规范化。
    pub fn to_input(&self) -> ServiceResult<ModelInput> {
        if self.name.trim().is_empty() {
            return Err(input_error("模型名称不能为空"));
        }
        if self.model_id.trim().is_empty() {
            return Err(input_error("模型 ID 不能为空"));
        }
        let context_window = parse_positive_u32(&self.context_window, "上下文窗口")?;
        let max_output_tokens = parse_positive_u32(&self.max_output_tokens, "最大输出 token")?;
        if max_output_tokens > context_window {
            return Err(input_error(format!(
                "最大输出 token（{max_output_tokens}）不能大于上下文窗口（{context_window}）"
            )));
        }
        let input =
            ModelInput::new(self.name.clone(), self.model_id.clone(), context_window, max_output_tokens)
                .with_input(self.input.clone())
                .with_reasoning_levels(self.reasoning_levels.clone())
                .with_enabled(self.enabled);
        normalize_model_input(input)
    }

    /// 校验空字段、产能数值，并检查同提供商下上游模型 ID 与显示名称重复。
    pub fn validate_for_provider(
        &self,
        existing: &[ModelSpec],
        editing_model_id: Option<&str>,
    ) -> ServiceResult<ModelInput> {
        let input = self.to_input()?;
        if let Some(conflict) = existing.iter().find(|model| {
            Some(model.id.as_str()) != editing_model_id
                && model.model_id.eq_ignore_ascii_case(&input.model_id)
        }) {
            return Err(input_error(format!("模型 ID 已存在：{}", conflict.model_id)));
        }
        if let Some(conflict) = existing.iter().find(|model| {
            Some(model.id.as_str()) != editing_model_id && model.name.eq_ignore_ascii_case(&input.name)
        }) {
            return Err(input_error(format!("模型名称已存在：{}", conflict.name)));
        }
        Ok(input)
    }
}

fn parse_positive_u32(raw: &str, label: &str) -> ServiceResult<u32> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(input_error(format!("请输入{label}")));
    }
    let value: u32 = text.parse().map_err(|_| input_error(format!("{label}必须是大于 0 的整数")))?;
    if value == 0 {
        return Err(input_error(format!("{label}必须是大于 0 的整数")));
    }
    Ok(value)
}

/// 提示词预设编辑草稿。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptDraft {
    /// 预设名称（唯一）。
    pub name: String,
    /// 说明（可空）。
    pub description: String,
    /// 预设正文（自定义预设必填）。
    pub text: String,
    /// 追加或整体替换。
    pub mode: PromptMode,
}

impl Default for PromptDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            text: String::new(),
            mode: PromptMode::Append,
        }
    }
}

impl PromptDraft {
    /// 新建空草稿（追加模式）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 从已有预设填充草稿。
    pub fn from_preset(preset: &PromptPreset) -> Self {
        Self {
            name: preset.name.clone(),
            description: preset.description.clone(),
            text: preset.text.clone(),
            mode: preset.mode,
        }
    }

    /// 转成 PromptPresetInput 并做本地中文字段校验。
    pub fn to_input(&self) -> ServiceResult<PromptPresetInput> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(input_error("请输入预设名称"));
        }
        if name.chars().count() > MAX_PRESET_NAME_CHARS {
            return Err(input_error(format!("预设名称不能超过 {MAX_PRESET_NAME_CHARS} 字")));
        }
        if name.chars().any(char::is_control) {
            return Err(input_error("预设名称不能包含控制字符"));
        }
        let description = self.description.trim();
        if description.chars().count() > MAX_PRESET_DESCRIPTION_CHARS {
            return Err(input_error(format!("预设说明不能超过 {MAX_PRESET_DESCRIPTION_CHARS} 字")));
        }
        if description.contains('\0') {
            return Err(input_error("预设说明不能包含空字符"));
        }
        let text = self.text.trim();
        if text.is_empty() {
            return Err(input_error("请输入预设正文"));
        }
        if text.chars().count() > MAX_PRESET_TEXT_CHARS {
            return Err(input_error(format!("预设正文不能超过 {MAX_PRESET_TEXT_CHARS} 字")));
        }
        if text.contains('\0') {
            return Err(input_error("预设正文不能包含空字符"));
        }
        Ok(PromptPresetInput {
            name: name.to_owned(),
            description: description.to_owned(),
            text: text.to_owned(),
            mode: self.mode,
        })
    }

    /// 校验预设名称是否与已有预设重复（忽略正在编辑的自身，内置 Just 默认也参与重名检查）。
    pub fn validate_unique(
        &self,
        existing: &[PromptPreset],
        editing_preset_id: Option<&str>,
    ) -> ServiceResult<PromptPresetInput> {
        let input = self.to_input()?;
        if let Some(conflict) = existing.iter().find(|preset| {
            Some(preset.id.as_str()) != editing_preset_id && preset.name.eq_ignore_ascii_case(&input.name)
        }) {
            return Err(input_error(format!("预设名称已存在：{}", conflict.name)));
        }
        Ok(input)
    }
}

/// 在已有名称中生成唯一的“副本”名称，保证不超过名称字数上限。
pub fn unique_copy_name(base: &str, existing_names: &[&str]) -> String {
    let base = base.trim();
    let suffix = " 副本";
    let base_max = MAX_PRESET_NAME_CHARS.saturating_sub(suffix.chars().count()).max(1);
    let base_truncated: String = base.chars().take(base_max).collect();
    let base_truncated = base_truncated.trim_end();
    let mut attempt = 1usize;
    loop {
        let tail = if attempt == 1 { suffix.to_owned() } else { format!("{suffix} {attempt}") };
        let tail_len = tail.chars().count();
        let body_max = MAX_PRESET_NAME_CHARS.saturating_sub(tail_len).max(1);
        let body: String = base_truncated.chars().take(body_max).collect();
        let candidate = format!("{}{}", body.trim_end(), tail);
        if !existing_names.iter().any(|name| name.eq_ignore_ascii_case(&candidate)) {
            return candidate;
        }
        attempt += 1;
    }
}
