//! Just Agent 的 Windows PowerShell 7 服务。
//!
//! 本 crate 是 Windows 上 PowerShell 7 发现、校验与低层执行的唯一来源，供 JA-10
//! 装配调用。它只提供：
//!
//! * [`discover_pwsh7`]：按优先级发现并**实际验证** PowerShell 7（主版本 == 7），
//!   返回结构化的 `Found` / `Missing` / `Invalid`；绝不 fallback 到 Windows
//!   PowerShell 5.1 的 `powershell.exe`。
//! * [`PwshService`]：只持有已验证的 [`Pwsh7Install`]（字段私有，只能来自发现），
//!   用 `pwsh.exe -NoLogo -NoProfile -NonInteractive -Command` 执行脚本。
//! * 有界 UTF-8 输出、退出码、耗时、timeout、cancellation，以及用 Windows
//!   Job Object 清理整棵进程树（含子孙脚本）。
//!
//! 它**不**包含审批或沙箱决策：权限层在调用前决定是否允许，本 crate 只做
//! 低层执行；也不改动 pi 的 powershell 工具。
//!
//! # 快速示例
//!
//! 示例（cargo test 不实际执行）：
//!
//! ```no_run
//! use just_platform_win::{discover_pwsh7, DiscoveryOutcome, ExecuteRequest, PwshService};
//! use std::time::Duration;
//!
//! match discover_pwsh7(None) {
//!     DiscoveryOutcome::Found(install) => {
//!         let service = PwshService::new(install);
//!         let result = service
//!             .execute(&ExecuteRequest::new("Write-Output '你好，世界'").with_timeout(Duration::from_secs(5)))
//!             .expect("执行 pwsh7 失败");
//!         println!("exit={:?} stdout={}", result.exit_code, result.stdout.text);
//!     }
//!     DiscoveryOutcome::Missing(report) | DiscoveryOutcome::Invalid(report) => {
//!         eprintln!("没有可用的 PowerShell 7：{report:?}");
//!     }
//! }
//! ```

#![cfg(windows)]
#![deny(missing_docs)]
#![deny(unsafe_op_in_unsafe_fn)]

pub mod http_client;
pub mod provider_probe;
pub mod single_instance;
pub mod tray;

pub mod credentials;
pub mod discovery;
pub mod execution;
mod job;
#[cfg(test)]
mod test_support;
mod winapi;

pub use credentials::{read_windows_credential, resolve_credential};
pub use discovery::{
    discover_pwsh7, discover_pwsh7_with_environment, DiscoveryAttempt, DiscoveryEnvironment,
    DiscoveryOutcome, DiscoveryProblem, DiscoveryReport, DiscoverySource, Pwsh7Install, PwshVersion,
    DISCOVERY_PROBE_TIMEOUT,
};
pub use execution::{
    CancellationToken, CapturedOutput, ExecuteRequest, ExecuteResult, PwshService, PwshServiceError,
    Termination, DEFAULT_MAX_OUTPUT_BYTES,
};
pub use http_client::{post_json, post_stream, HttpPostResponse};
pub use single_instance::{
    acquire_single_instance, focus_existing_window, SingleInstanceGuard, SingleInstanceOutcome,
};
pub use tray::{hide_main_window, show_main_window, start_tray};
