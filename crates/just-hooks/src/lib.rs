//! # just-hooks
//!
//! 声明式 Hook 基座（Codex `hooks.json` 兼容子集）：
//! - 配置解析与 Issues（坏项不阻止其它 hook）；
//! - matcher（全匹配、精确候选、非锚定正则）；
//! - 规范化 SHA-256 身份与 new/modified/trusted 信任状态；
//! - stdin/stdout 协议、退出码 0/2/其它、超时/取消；
//! - 模型可见输出 2500 token 阈值落盘（`%TEMP%/just-hook-outputs/<session>/<uuid>.txt`）。
//!
//! 本 crate 不读写数据库、不启动线程池、不依赖 UI；调度/并发/async 由 just-runtime 负责。

#![forbid(unsafe_code)]

mod executor;
mod identity;
mod matcher;
mod model;
mod output;
mod protocol;
mod trust;

pub use executor::{
    async_can_block, async_can_rewrite, execute_handler, HookCommandRequest, HookCommandResult,
    HookCommandRunner, HookExecution, HookRunStatus, HookTermination, Pwsh7HookRunner,
};
pub use identity::{handler_key, hash_handler_definition, normalize_absolute_path};
pub use matcher::Matcher;
pub use model::{
    load_hooks_file, parse_hooks_file, HookDefinition, HookEvent, HookHandler, HookIssue, HookIssueSeverity,
    HookScope, ParsedHooksFile, HOOK_EVENTS,
};
pub use output::{
    apply_output_limit, estimate_tokens, limit_model_text, output_root, read_spill, LimitedText,
    DEFAULT_ADDITIONAL_CONTEXT_TOKENS, HOOK_OUTPUT_DIR_NAME,
};
pub use protocol::{
    build_hook_input, default_context_limit, interpret_result, limit_additional_context, parse_stdout,
    HookInvocation, HookOutput, HookProtocolResult, HookProtocolStatus, HookSpecificOutput,
    PermissionBehavior, PermissionBehaviorDecision, PermissionDecision,
};
pub use trust::{HookTrustRecord, HookTrustStatus};
