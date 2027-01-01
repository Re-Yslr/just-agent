//! 子代理生命周期钩子接缝（SubagentStart / SubagentStop / PermissionRequest）。
//!
//! 本 crate 不依赖 `just-runtime`；lead 合并 01 时用 HookRuntime 实现本 trait 的适配器，
//! 通过 `SubagentManager::new(orchestrator, hooks)` 注入即可。

/// 一次 SubagentStart / SubagentStop 的结果（对齐 Codex 钩子输出子集）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubagentHookOutcome {
    /// 需要注入子会话隐藏上下文的文本（按顺序）；由运行时消费。
    pub additional_context: Vec<String>,
    /// Stop 钩子要求继续子代理再跑一轮（SubagentStart 上按设计不阻止启动）。
    pub block: bool,
    /// 阻断/继续原因；Stop 继续时作为下一轮提示文本。
    pub reason: Option<String>,
    /// 结束流程：Stop 上为 true 时不再继续/通知后直接收尾。
    pub stop: bool,
}

/// 子代理生命周期钩子的调用上下文（Codex payload 子集）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentHookContext {
    /// 子代理会话 id（也是 agent_id）。
    pub agent_id: String,
    /// 代理类型，固定 `subagent`。
    pub agent_type: String,
    /// 直接父会话 id。
    pub parent_conversation_id: String,
    /// 树根主会话 id（Codex session_id 使用父会话/根会话约定）。
    pub root_conversation_id: String,
    /// 子代理名称。
    pub name: String,
    /// 创建描述。
    pub description: String,
    /// 嵌套深度（直接子代理为 1）。
    pub depth: u32,
    /// pi 会话 JSONL 路径（若有）。
    pub agent_transcript_path: Option<String>,
    /// Stop 钩子重入保护：为 true 时本轮 Stop 不应再次触发继续。
    pub stop_hook_active: bool,
    /// 最近一轮助手最终文本（Stop 时提供）。
    pub last_assistant_message: Option<String>,
}

/// 权限审批钩子上下文（PermissionRequest 路径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentPermissionContext {
    /// 子代理会话 id。
    pub agent_id: String,
    /// 直接父会话 id（若能解析）。
    pub parent_conversation_id: Option<String>,
    /// pi 工具名。
    pub tool_name: String,
    /// 文件目标（若有）。
    pub path: Option<String>,
    /// 命令目标（若有）。
    pub command: Option<String>,
}

/// 权限审批钩子的决策。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SubagentPermissionOutcome {
    /// 明确允许本次工具调用。
    Allow,
    /// 明确拒绝（附可选原因）。
    Deny {
        /// 拒绝原因。
        reason: Option<String>,
    },
    /// 未决定；子代理内按自动拒绝处理。
    #[default]
    Undecided,
}

/// 子代理生命周期钩子接口。
pub trait SubagentLifecycleHooks: Send + Sync {
    /// SubagentStart：启动前调用。additional_context 可由运行时注入子会话隐藏消息；
    /// 按设计 continue:false 不阻止启动（block/stop 在 Start 阶段不拦截）。
    fn on_start(&self, ctx: &SubagentHookContext) -> SubagentHookOutcome;

    /// SubagentStop：子回合 settle 后调用。block 且未处于 stop_hook_active 时继续一轮；
    /// stop=true 优先结束。
    fn on_stop(&self, ctx: &SubagentHookContext) -> SubagentHookOutcome;

    /// PermissionRequest：子代理内策略判定为 Pending 时调用；Allow 才放行。
    fn on_permission_request(&self, _ctx: &SubagentPermissionContext) -> SubagentPermissionOutcome {
        SubagentPermissionOutcome::Undecided
    }
}

/// 默认空钩子实现：不注入、不阻断、不放行审批。
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopSubagentHooks;

impl SubagentLifecycleHooks for NoopSubagentHooks {
    fn on_start(&self, _ctx: &SubagentHookContext) -> SubagentHookOutcome {
        SubagentHookOutcome::default()
    }

    fn on_stop(&self, _ctx: &SubagentHookContext) -> SubagentHookOutcome {
        SubagentHookOutcome::default()
    }
}
