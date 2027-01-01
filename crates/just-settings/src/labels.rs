//! 供 UI 直接显示的中文标签与说明（纯函数，不读取任何凭据内容）。

use just_contracts::{ApprovalDecision, ApprovalStatus, CredentialRef, InputModality, ProviderApi};

/// 提供商 API 类型的中文标签。
pub const fn provider_api_label_zh(api: ProviderApi) -> &'static str {
    match api {
        ProviderApi::OpenAiCompletions => "OpenAI Chat Completions 兼容（openai-completions）",
        ProviderApi::OpenAiResponses => "OpenAI Responses（openai-responses）",
        ProviderApi::AnthropicMessages => "Anthropic Messages（anthropic-messages）",
    }
}

/// 模型输入模态的中文标签。
pub const fn input_modality_label_zh(modality: InputModality) -> &'static str {
    match modality {
        InputModality::Text => "文本",
        InputModality::Image => "图片",
    }
}

/// 凭据引用种类的中文标签。只说明引用类型，绝不回显引用名或任何凭据内容。
pub fn credential_ref_kind_label_zh(reference: &CredentialRef) -> &'static str {
    match reference {
        CredentialRef::Environment { .. } => "环境变量",
        CredentialRef::WindowsCredentialManager { .. } => "Windows 凭据管理器",
    }
}

/// 工具策略评估结果的中文标签。
pub const fn approval_decision_label_zh(decision: ApprovalDecision) -> &'static str {
    match decision {
        ApprovalDecision::Allow => "允许",
        ApprovalDecision::Ask => "需要审批",
        ApprovalDecision::Deny => "拒绝",
    }
}

/// 审批状态的中文标签。
pub const fn approval_status_label_zh(status: ApprovalStatus) -> &'static str {
    match status {
        ApprovalStatus::None => "无需审批",
        ApprovalStatus::Pending => "等待审批",
        ApprovalStatus::ApprovedOnce => "已批准一次",
        ApprovalStatus::ApprovedForSession => "本会话已批准",
        ApprovalStatus::ApprovedAlways => "始终允许",
        ApprovalStatus::Denied => "已拒绝",
        ApprovalStatus::Expired => "已过期",
    }
}
