//! 系统提示词预设服务：CRUD、四层优先级解析、Append/Replace 渲染与中文预览。
//!
//! 解析顺序固定为：会话显式预设 > 工作区默认 > 全局默认 > 内置“Just 默认”。
//! 渲染只基于调用方传入的 Just 默认系统提示词字符串：[render_system_prompt] 不会改写提示词
//! 的构造逻辑，`Append` 只在末尾追加，`Replace` 才整体替换。

use just_contracts::{
    Id, PromptMode, PromptPreset, ServiceError, ServiceResult, PI_DEFAULT_PROMPT_PRESET_ID,
};
use serde::{Deserialize, Serialize};

use crate::keys;
use crate::service::{ensure_max_chars, trimmed_non_empty, SettingsService};

/// 提示词预设名称最大字符数。
pub const MAX_PRESET_NAME_CHARS: usize = 80;
/// 提示词预设说明最大字符数。
pub const MAX_PRESET_DESCRIPTION_CHARS: usize = 500;
/// 单个预设正文最大字符数（按 Unicode 字符计）。
pub const MAX_PRESET_TEXT_CHARS: usize = 20_000;
/// 渲染后的系统提示词最大字符数（含 Just 默认系统提示词）。
pub const MAX_SYSTEM_PROMPT_CHARS: usize = 100_000;
/// `Replace` 高级模式的固定中文警告。
pub const REPLACE_MODE_WARNING_ZH: &str =
    "高级模式：整体替换会覆盖 Just 默认的系统提示词；除非你明确知道 Just 默认提示词的内容，否则推荐使用“追加”。";

/// 提示词预设模式的中文标签。
pub const fn prompt_mode_label_zh(mode: PromptMode) -> &'static str {
    match mode {
        PromptMode::Append => "追加（推荐）",
        PromptMode::Replace => "整体替换（高级）",
    }
}

/// 预设模式的警告文案：`Replace` 返回必须向用户展示的高级模式警告，`Append` 返回 `None`。
pub const fn prompt_mode_warning_zh(mode: PromptMode) -> Option<&'static str> {
    match mode {
        PromptMode::Append => None,
        PromptMode::Replace => Some(REPLACE_MODE_WARNING_ZH),
    }
}

/// 新建或更新提示词预设的输入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptPresetInput {
    /// 预设名称（必填，最多 80 字，不含控制字符；唯一性由存储层校验）。
    pub name: String,
    /// 说明（可为空，最多 500 字）。
    pub description: String,
    /// 预设正文（自定义预设必填，不能只有空白，最多 20000 字；首尾空白会被去除）。
    pub text: String,
    /// 追加（推荐）或整体替换（高级）。
    pub mode: PromptMode,
}

impl PromptPresetInput {
    /// 构造追加模式的预设输入（推荐）。
    pub fn append(name: impl Into<String>, text: impl Into<String>) -> Self {
        Self { name: name.into(), description: String::new(), text: text.into(), mode: PromptMode::Append }
    }

    /// 构造整体替换模式的预设输入（高级，UI 必须展示警告）。
    pub fn replace(name: impl Into<String>, text: impl Into<String>) -> Self {
        Self { name: name.into(), description: String::new(), text: text.into(), mode: PromptMode::Replace }
    }

    /// 设置说明。
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }
}

/// 提示词预设的来源层级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptSource {
    /// 会话显式选择了预设。
    Conversation,
    /// 会话未指定，使用其工作区默认预设。
    WorkspaceDefault,
    /// 工作区未指定，使用全局默认预设。
    GlobalDefault,
    /// 没有任何覆写，使用内置“Just 默认”。
    PiDefault,
}

impl PromptSource {
    /// 中文来源说明。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Conversation => "会话显式预设",
            Self::WorkspaceDefault => "工作区默认预设",
            Self::GlobalDefault => "全局默认预设",
            Self::PiDefault => "Just 默认（无覆写）",
        }
    }
}

/// 解析出的提示词预设。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPromptPreset {
    /// 生效的预设；Just 默认或任何内置预设都会规范化为无正文的 Just 默认（内置“Just 默认”永远无覆写）。
    pub preset: PromptPreset,
    /// 命中的优先级层级。
    pub source: PromptSource,
    /// 是否真的对该会话应用自定义覆写；`false` 表示原样使用 Just 默认系统提示词。
    pub is_override: bool,
}

/// 渲染结果：最终系统提示词、来源、是否覆写与中文摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedSystemPrompt {
    /// 最终系统提示词文本。
    pub text: String,
    /// 生效预设 id。
    pub preset_id: Id,
    /// 生效预设名称。
    pub preset_name: String,
    /// 生效模式（无覆写时为 `Append`，且 `override_applied == false`）。
    pub mode: PromptMode,
    /// 预设来源层级。
    pub source: PromptSource,
    /// 是否应用了自定义覆写。
    pub override_applied: bool,
    /// Just 默认系统提示词是否原样保留（无覆写或追加模式为 `true`；替换模式为 `false`）。
    pub pi_default_preserved: bool,
    /// 需要向用户展示的警告（仅替换模式有值）。
    pub warning_zh: Option<String>,
    /// 供 UI 直接显示的中文摘要。
    pub summary_zh: String,
}

/// 预设预览：展示正文、模式、字数、警告与中文摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptPresetPreview {
    /// 预设 id。
    pub preset_id: Id,
    /// 预设名称。
    pub name: String,
    /// 预设说明。
    pub description: String,
    /// 模式（Just 默认规范化为 `Append`）。
    pub mode: PromptMode,
    /// 模式中文标签。
    pub mode_label_zh: String,
    /// 警告文案（仅自定义 `Replace` 有值）。
    pub warning_zh: Option<String>,
    /// 预设正文（已去除首尾空白；Just 默认为空串）。
    pub text: String,
    /// 正文字符数。
    pub char_count: usize,
    /// 是否会覆写 Just 默认系统提示词。
    pub overrides_pi_default: bool,
    /// 面向用户的中文摘要。
    pub summary_zh: String,
}

fn canonical_preset(preset: PromptPreset) -> PromptPreset {
    if preset.id == PI_DEFAULT_PROMPT_PRESET_ID {
        PromptPreset::pi_default()
    } else {
        preset
    }
}

fn is_no_override(preset: &PromptPreset) -> bool {
    preset.id == PI_DEFAULT_PROMPT_PRESET_ID || preset.is_builtin
}

fn validate_custom_text(name: &str, text: &str) -> ServiceResult<String> {
    if text.contains('\0') {
        return Err(ServiceError::invalid_input(format!(
            "提示词预设「{name}」的正文包含无效字符（NUL）；请修正或改用 Just 默认"
        )));
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(ServiceError::invalid_input(format!(
            "提示词预设「{name}」的正文不能为空；请填写正文，如需使用 Just 默认系统提示词请选择 Just 默认"
        )));
    }
    ensure_max_chars(&format!("提示词预设「{name}」的正文"), trimmed, MAX_PRESET_TEXT_CHARS)?;
    Ok(trimmed.to_owned())
}

fn normalize_preset_input(input: PromptPresetInput) -> ServiceResult<PromptPresetInput> {
    let name = trimmed_non_empty("提示词预设名称", &input.name)?;
    ensure_max_chars("提示词预设名称", &name, MAX_PRESET_NAME_CHARS)?;
    if name.chars().any(char::is_control) {
        return Err(ServiceError::invalid_input("提示词预设名称不能包含控制字符（换行、制表符等）"));
    }
    let description = input.description.trim().to_owned();
    ensure_max_chars("提示词预设说明", &description, MAX_PRESET_DESCRIPTION_CHARS)?;
    if description.contains('\0') {
        return Err(ServiceError::invalid_input("提示词预设说明包含无效字符（NUL）"));
    }
    let text = validate_custom_text(&name, &input.text)?;
    Ok(PromptPresetInput { name, description, text, mode: input.mode })
}

impl SettingsService {
    /// 新建自定义提示词预设（`Append` 推荐 / `Replace` 高级）；名称冲突返回 `Conflict`。
    pub fn create_prompt_preset(&self, input: PromptPresetInput) -> ServiceResult<PromptPreset> {
        let normalized = normalize_preset_input(input)?;
        self.store.create_prompt_preset(
            &normalized.name,
            &normalized.description,
            &normalized.text,
            normalized.mode,
        )
    }

    /// 更新自定义提示词预设；内置“Just 默认”永远不可修改（`PermissionDenied`）。
    pub fn update_prompt_preset(
        &self,
        preset_id: &str,
        input: PromptPresetInput,
    ) -> ServiceResult<PromptPreset> {
        let id = trimmed_non_empty("提示词预设 ID", preset_id)?;
        let existing = self.store.get_prompt_preset(&id)?;
        if is_no_override(&existing) {
            return Err(ServiceError::permission_denied(
                "内置的“Just 默认”提示词预设不可修改；它永远不覆写 Just 默认的系统提示词",
            ));
        }
        let normalized = normalize_preset_input(input)?;
        let updated = PromptPreset {
            id: existing.id,
            name: normalized.name,
            description: normalized.description,
            text: normalized.text,
            mode: normalized.mode,
            is_builtin: false,
            created_at: existing.created_at,
            updated_at: existing.updated_at,
        };
        self.store.update_prompt_preset(&updated)
    }

    /// 删除自定义提示词预设；内置“Just 默认”不可删除（`PermissionDenied`，优先于设置预检）。
    ///
    /// 顺序与原子性保证：先完整预读并校验本服务管理的全部设置（默认模型、allowlist、
    /// 提示词默认与默认权限），再计算清理后的设置新值并写回（幂等、仅写有变化的键），
    /// 最后才删除预设（store 在其事务内清理对话上的显式引用）。任何设置 JSON 损坏、
    /// `value_schema_version` 不匹配或 ID 校验失败都会在写入前返回可读中文错误，
    /// 此时预设与设置保持原样。若清理写入失败，预设尚未删除，重复调用会继续完成清理。
    pub fn delete_prompt_preset(&self, preset_id: &str) -> ServiceResult<()> {
        let id = trimmed_non_empty("提示词预设 ID", preset_id)?;
        let existing = self.store.get_prompt_preset(&id)?;
        if is_no_override(&existing) {
            return Err(ServiceError::permission_denied("内置的“Just 默认”提示词预设不可删除"));
        }
        let settings = self.load_managed_settings()?;
        let cleanup = settings.cleanup_for_removed_prompt(&existing.id)?;
        self.apply_settings_cleanup(&cleanup)?;
        self.store.delete_prompt_preset(&existing.id)
    }

    /// 按 id 取提示词预设；内置“Just 默认”始终返回规范的无覆写记录。
    pub fn get_prompt_preset(&self, preset_id: &str) -> ServiceResult<PromptPreset> {
        self.store.get_prompt_preset(preset_id).map(canonical_preset)
    }

    /// 列出全部提示词预设（内置在前，其后按名称）。
    pub fn list_prompt_presets(&self) -> ServiceResult<Vec<PromptPreset>> {
        Ok(self.store.list_prompt_presets()?.into_iter().map(canonical_preset).collect())
    }

    /// 全局默认提示词预设设置；`None` 表示未设置或引用已失效（回退 Just 默认）。
    pub fn global_default_prompt_preset(&self) -> ServiceResult<Option<Id>> {
        let Some(id) = self.read_json::<Id>(keys::KEY_GLOBAL_DEFAULT_PROMPT, "全局默认提示词预设")?
        else {
            return Ok(None);
        };
        match self.store.get_prompt_preset(&id) {
            Ok(_) => Ok(Some(id)),
            Err(ServiceError::NotFound { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// 设置全局默认提示词预设；`None` 清除（回退 Just 默认）。预设必须存在。
    pub fn set_global_default_prompt_preset(&self, preset_id: Option<&str>) -> ServiceResult<Option<Id>> {
        let Some(raw) = preset_id else {
            self.remove_setting(keys::KEY_GLOBAL_DEFAULT_PROMPT)?;
            return Ok(None);
        };
        let id = self.validate_preset_id(raw)?;
        self.write_json(keys::KEY_GLOBAL_DEFAULT_PROMPT, &id, "全局默认提示词预设")?;
        Ok(Some(id))
    }

    /// 工作区默认提示词预设设置；`None` 表示未设置（继承全局）或引用已失效。
    pub fn workspace_default_prompt_preset(&self, workspace_id: &str) -> ServiceResult<Option<Id>> {
        let workspace = self.ensure_workspace(workspace_id)?;
        let key = keys::workspace_default_prompt_key(&workspace.id);
        let Some(id) = self.read_json::<Id>(&key, "工作区默认提示词预设")? else {
            return Ok(None);
        };
        match self.store.get_prompt_preset(&id) {
            Ok(_) => Ok(Some(id)),
            Err(ServiceError::NotFound { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// 设置工作区默认提示词预设；`None` 清除（继承全局）。工作区与预设必须存在。
    pub fn set_workspace_default_prompt_preset(
        &self,
        workspace_id: &str,
        preset_id: Option<&str>,
    ) -> ServiceResult<Option<Id>> {
        let workspace = self.ensure_workspace(workspace_id)?;
        let key = keys::workspace_default_prompt_key(&workspace.id);
        let Some(raw) = preset_id else {
            self.remove_setting(&key)?;
            return Ok(None);
        };
        let id = self.validate_preset_id(raw)?;
        self.write_json(&key, &id, "工作区默认提示词预设")?;
        Ok(Some(id))
    }

    /// 按四层优先级解析提示词预设（给定会话显式预设与可选工作区）。
    ///
    /// 顺序：`conversation_preset_id`（存在且有效）→ 工作区默认 → 全局默认 → Just 默认。
    /// 悬空引用（预设已被删除）会被跳过并继续向下一层回退。工作区 id 不存在返回 `NotFound`。
    /// 工作区 id 会先经 store 查询规范化（允许查询参数带首尾空白，与设置/读取的键保持一致）。
    pub fn resolve_prompt_preset_for(
        &self,
        conversation_preset_id: Option<&str>,
        workspace_id: Option<&str>,
    ) -> ServiceResult<ResolvedPromptPreset> {
        // 用 store 返回的规范化 workspace.id 拼设置键，避免调用方传入带首尾空白的 id 时丢默认值。
        let workspace_key = match workspace_id {
            Some(workspace_id) => {
                Some(keys::workspace_default_prompt_key(&self.ensure_workspace(workspace_id)?.id))
            }
            None => None,
        };
        if let Some(raw) = conversation_preset_id {
            let id = trimmed_non_empty("会话提示词预设 ID", raw)?;
            if let Some(preset) = self.lookup_candidate(&id)? {
                return Ok(resolved_from_preset(preset, PromptSource::Conversation));
            }
        }
        if let Some(key) = &workspace_key {
            if let Some(id) = self.read_json::<Id>(key, "工作区默认提示词预设")? {
                if let Some(preset) = self.lookup_candidate(&id)? {
                    return Ok(resolved_from_preset(preset, PromptSource::WorkspaceDefault));
                }
            }
        }
        if let Some(id) = self.read_json::<Id>(keys::KEY_GLOBAL_DEFAULT_PROMPT, "全局默认提示词预设")?
        {
            if let Some(preset) = self.lookup_candidate(&id)? {
                return Ok(resolved_from_preset(preset, PromptSource::GlobalDefault));
            }
        }
        Ok(ResolvedPromptPreset {
            preset: PromptPreset::pi_default(),
            source: PromptSource::PiDefault,
            is_override: false,
        })
    }

    /// 按四层优先级为指定对话解析提示词预设（读取对话的显式预设与所属工作区）。
    pub fn resolve_prompt_preset_for_conversation(
        &self,
        conversation_id: &str,
    ) -> ServiceResult<ResolvedPromptPreset> {
        let id = trimmed_non_empty("对话 ID", conversation_id)?;
        let conversation = self.store.get_conversation(&id)?;
        self.resolve_prompt_preset_for(
            conversation.prompt_preset_id.as_deref(),
            conversation.workspace_id.as_deref(),
        )
    }

    /// 预设预览（从存储读取）：可读的中文模式标签、警告、摘要与正文。
    pub fn preview_prompt_preset(&self, preset_id: &str) -> ServiceResult<PromptPresetPreview> {
        let id = trimmed_non_empty("提示词预设 ID", preset_id)?;
        let preset = self.get_prompt_preset(&id)?;
        Ok(preview_prompt_preset_value(&preset))
    }

    fn validate_preset_id(&self, raw: &str) -> ServiceResult<Id> {
        let id = trimmed_non_empty("提示词预设 ID", raw)?;
        if let Err(error) = self.store.get_prompt_preset(&id) {
            if error.code() == "not_found" {
                return Err(ServiceError::not_found(format!(
                    "找不到提示词预设「{id}」；请先创建或选择其他预设"
                )));
            }
            return Err(error);
        }
        Ok(id)
    }

    fn lookup_candidate(&self, preset_id: &str) -> ServiceResult<Option<PromptPreset>> {
        match self.store.get_prompt_preset(preset_id) {
            Ok(preset) => Ok(Some(canonical_preset(preset))),
            Err(ServiceError::NotFound { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

fn resolved_from_preset(preset: PromptPreset, source: PromptSource) -> ResolvedPromptPreset {
    if is_no_override(&preset) {
        let mut canonical = PromptPreset::pi_default();
        if preset.id != PI_DEFAULT_PROMPT_PRESET_ID {
            canonical.id = preset.id;
            canonical.name = preset.name;
            canonical.description = preset.description;
        }
        ResolvedPromptPreset { preset: canonical, source, is_override: false }
    } else {
        ResolvedPromptPreset { preset, source, is_override: true }
    }
}

/// 纯函数：把解析出的预设渲染到调用方给出的 Just 默认系统提示词上。
///
/// - 无覆写 / Just 默认：原样返回 `pi_default`，不做任何改写；但仍校验其长度不超过 [MAX_SYSTEM_PROMPT_CHARS]。
/// - `Append`：`pi_default`（如有）保持为原样前缀，末尾追加 `\n\n` 与预设正文。
/// - `Replace`：只返回预设正文，并附带必须展示的高级模式警告。
/// - 正文为空、过长、最终文本超过 [MAX_SYSTEM_PROMPT_CHARS]，或 `pi_default` 含 NUL 时返回可读的 `InvalidInput`。
pub fn render_system_prompt(
    pi_default: &str,
    resolved: &ResolvedPromptPreset,
) -> ServiceResult<RenderedSystemPrompt> {
    if pi_default.contains('\0') {
        return Err(ServiceError::invalid_input("Just 默认系统提示词包含无效字符（NUL）"));
    }
    let preset = &resolved.preset;
    if !resolved.is_override || is_no_override(preset) {
        let pi_chars = pi_default.chars().count();
        if pi_chars > MAX_SYSTEM_PROMPT_CHARS {
            return Err(ServiceError::invalid_input(format!(
                "系统提示词过长：{pi_chars} 字，最多 {MAX_SYSTEM_PROMPT_CHARS} 字（Just 默认提示词未覆写）；请缩短 Just 默认提示词"
            )));
        }
        return Ok(RenderedSystemPrompt {
            text: pi_default.to_owned(),
            preset_id: preset.id.clone(),
            preset_name: preset.name.clone(),
            mode: PromptMode::Append,
            source: resolved.source,
            override_applied: false,
            pi_default_preserved: true,
            warning_zh: None,
            summary_zh: format!("未覆写 Just 默认系统提示词（来源：{}）。", resolved.source.label_zh()),
        });
    }
    let text = validate_custom_text(&preset.name, &preset.text)?;
    let text_count = text.chars().count();
    let (final_text, mode, pi_default_preserved, warning_zh, summary_zh) = match preset.mode {
        PromptMode::Append => {
            let final_text =
                if pi_default.is_empty() { text.clone() } else { format!("{pi_default}\n\n{text}") };
            (
                final_text,
                PromptMode::Append,
                true,
                None,
                format!(
                    "已在 Just 默认系统提示词末尾追加 {text_count} 字（预设「{}」，来源：{}）。",
                    preset.name,
                    resolved.source.label_zh()
                ),
            )
        }
        PromptMode::Replace => (
            text,
            PromptMode::Replace,
            false,
            prompt_mode_warning_zh(PromptMode::Replace).map(str::to_owned),
            format!(
                "已用预设「{}」整体替换 Just 默认系统提示词（{text_count} 字，来源：{}）。",
                preset.name,
                resolved.source.label_zh()
            ),
        ),
    };
    let total_chars = final_text.chars().count();
    if total_chars > MAX_SYSTEM_PROMPT_CHARS {
        return Err(ServiceError::invalid_input(format!(
            "拼接后的系统提示词过长：{total_chars} 字，最多 {MAX_SYSTEM_PROMPT_CHARS} 字；请缩短预设「{}」的正文",
            preset.name
        )));
    }
    Ok(RenderedSystemPrompt {
        text: final_text,
        preset_id: preset.id.clone(),
        preset_name: preset.name.clone(),
        mode,
        source: resolved.source,
        override_applied: true,
        pi_default_preserved,
        warning_zh,
        summary_zh,
    })
}

/// 纯函数：根据预设记录生成可读预览。内置“Just 默认”始终规范化为无覆写预览。
pub fn preview_prompt_preset_value(preset: &PromptPreset) -> PromptPresetPreview {
    let canonical = canonical_preset(preset.clone());
    if is_no_override(&canonical) {
        return PromptPresetPreview {
            preset_id: canonical.id,
            name: canonical.name,
            description: canonical.description,
            mode: PromptMode::Append,
            mode_label_zh: "无覆写（Just 默认）".to_owned(),
            warning_zh: None,
            text: String::new(),
            char_count: 0,
            overrides_pi_default: false,
            summary_zh: "Just 默认：不覆写，直接使用 Just 自带的系统提示词。".to_owned(),
        };
    }
    let text = canonical.text.trim().to_owned();
    let char_count = text.chars().count();
    let warning_zh = prompt_mode_warning_zh(canonical.mode).map(str::to_owned);
    let summary_zh = match canonical.mode {
        PromptMode::Append => {
            format!("追加模式（推荐）：在 Just 默认系统提示词末尾追加 {char_count} 字。")
        }
        PromptMode::Replace => {
            format!("整体替换（高级）：用 {char_count} 字的预设正文替换 Just 默认系统提示词。")
        }
    };
    PromptPresetPreview {
        preset_id: canonical.id,
        name: canonical.name,
        description: canonical.description,
        mode: canonical.mode,
        mode_label_zh: prompt_mode_label_zh(canonical.mode).to_owned(),
        warning_zh,
        text,
        char_count,
        overrides_pi_default: true,
        summary_zh,
    }
}
