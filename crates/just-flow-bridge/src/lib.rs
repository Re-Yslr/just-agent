//! # just-flow-bridge
//!
//! JA-18 工作流真实会话桥：用 just-session 的真实 pi 会话执行 just-flow-engine 的 Agent/Judge 动作。
//!
//! 核心边界：
//! - FlowSessionBridge 实现 just-flow-core 的 AgentRuntime 与 JudgeRuntime；
//! - 每个 Agent 回合通过 pi 扩展 just-flow-tools 注入隐藏上下文并暴露 flow_dispatch_* 工具；
//! - 扩展通过仅回环、带随机能力令牌的 HTTP IPC 读取当前回合配置并提交分发调用；
//! - 分发调用由 FlowSessionBridge::execute_turn_with_dispatch 交给调用线程的引擎闭包，
//!   不需要 Engine: Send/Sync；
//! - FlowSessionDriver 提供 claim → 执行 → deliver 的同步驱动循环；
//! - WaitingForUser 不是 Completed；继续被中断的回合只向同一对话发送文本「继续」；
//! - Judge 使用独立无工具会话，严格解析 JSON；无效返回 Err，由引擎按契约最多重试一次，绝不默认 No；
//! - 已完成尝试按 (run_id, node_id, attempt_id) 幂等缓存，重复调用不会追加消息或重启会话；
//! - 会话历史存在但会话文件丢失/为空时明确返回 unavailable，不会静默新建对话。
//! - JA-23：driver 回答前校验 Run/等待点，桥接错误用 ? 原样传播；消费后交付失败保留
//!   PendingInteractionDelivery 并可 retry_interaction_delivery；重启陈旧 WaitingForUser 标记为
//!   Interrupted 后由 Continue 发送“继续”恢复；drive 结束/显式 API 清理工作流运行时选项。
//!
//! 设计细节、IPC 协议、安全边界、测试命令与借鉴来源见 crate README.md。

#![forbid(unsafe_code)]

mod bridge;
mod context;
mod driver;
mod ipc;
mod judge;

pub use bridge::{snapshot_digest, FlowSessionBridge, PendingInteractionDelivery};
pub use context::{HiddenContextRecord, HiddenContextSnapshot, McpRegistration, SnapshotSummary};
pub use driver::{FlowSessionDriver, STALE_WAITING_REASON};
