//! 会话运行时扩展接口：分层 base 选项提供者与 PermissionRequest hooks。

use just_contracts::PermissionPreset;
use serde_json::Value;

use crate::types::ConversationRuntimeOptions;

/// 按对话计算 base 运行时选项的提供者（由宿主 just-runtime 实现；测试可注入 fake）。
///
/// 返回的选项会与 flow-bridge 的 overlay 合并后传给 pi。实现方应自行缓存（或由编排器缓存）；
/// `base_options` 返回 Err 时发送会失败，不静默忽略。
pub trait SessionRuntimeProvider: Send + Sync {
    /// 计算该对话的基础运行时选项（扩展、环境、CLI 参数）。
    fn base_options(&self, conversation_id: &str) -> Result<ConversationRuntimeOptions, String>;

    /// 对话关闭/删除时的清理回调。
    fn on_conversation_closed(&self, conversation_id: &str);

    /// 发送前预检（例如 Windows 缺失 PowerShell 7 时阻止发送）。
    /// 默认不限制；返回 Err 时发送被阻止且不启动 pi 回合。
    fn preflight_send(&self, _conversation_id: &str) -> Result<(), String> {
        Ok(())
    }
}

/// PermissionRequest hook 的调用上下文。
#[derive(Debug, Clone)]
pub struct PermissionRequestContext {
    pub conversation_id: String,
    pub tool_name: String,
    pub tool_input: Value,
    pub tool_call_id: Option<String>,
    pub permission: PermissionPreset,
}

/// PermissionRequest hook 的决策。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionHookDecision {
    /// 自动批准，不弹审批 UI。
    Allow,
    /// 自动拒绝并给出中文提示。
    Deny { message: Option<String> },
    /// 未决定，继续原审批 UI / 策略。
    Undecided,
}

/// 审批前 PermissionRequest hooks 接口（由 just-runtime 的 HookRuntime 实现）。
pub trait PermissionRequestHooks: Send + Sync {
    fn evaluate(&self, context: &PermissionRequestContext) -> PermissionHookDecision;
}
