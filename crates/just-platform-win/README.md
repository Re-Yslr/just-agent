# just-platform-win

Just Agent 的 Windows PowerShell 7 服务（JA-04）。它是 Windows 上 PowerShell 7 的发现、校验与低层执行的唯一来源，供 JA-10 装配调用。

## 范围与边界

- 只做：PowerShell 7 发现与版本验证；只接受已验证路径的执行器；UTF-8 输出、退出码、耗时、有界输出、超时、取消、Windows Job Object 整树清理。
- 不做：审批或沙箱决策（由权限层调用前决定）；不修改 pi 的 powershell 工具；不启动模型；不写 UI。
- 是纯 Windows crate（`#![cfg(windows)]`），不依赖根 Cargo.toml，可独立 `--manifest-path` 构建。
- 不写任何磁盘缓存：每次 `discover_pwsh7` 都在当前进程内实际探测候选。

## 公开 API（crate 根有 re-export）

```rust
pub fn discover_pwsh7(override_path: Option<&Path>) -> DiscoveryOutcome;
pub fn discover_pwsh7_with_environment(
    override_path: Option<&Path>,
    environment: &DiscoveryEnvironment,
) -> DiscoveryOutcome;

pub enum DiscoveryOutcome {
    Found(Pwsh7Install),
    Missing(DiscoveryReport),
    Invalid(DiscoveryReport),
}

pub struct Pwsh7Install; // path(), version(), source()；字段私有，无公开构造器
pub enum DiscoverySource { ExplicitOverride, Path, ProgramFiles, CurrentUser }
pub struct PwshVersion { pub major: u32, pub minor: u32, pub patch: u32 }

impl PwshService {
    pub fn new(install: Pwsh7Install) -> Self;
    pub fn from_discovery(outcome: DiscoveryOutcome) -> Result<Self, DiscoveryOutcome>;
    pub fn discover(override_path: Option<&Path>) -> Result<Self, DiscoveryOutcome>;
    pub fn execute(&self, request: &ExecuteRequest) -> Result<ExecuteResult, PwshServiceError>;
}
```

其余公开类型：`DiscoveryAttempt { source, path, problem }`、`DiscoveryProblem`（`NotFound` / `NotAFile` / `NotPwshExecutableName` / `ProbeFailed` / `UnsupportedVersion`）、`DiscoveryReport { attempts }`、`DiscoveryEnvironment`、`ExecuteRequest`、`CancellationToken`、`ExecuteResult`、`CapturedOutput`、`Termination`、`PwshServiceError`。每个 public 项都有 rustdoc。

### 发现：`discover_pwsh7(override_path: Option<&Path>) -> DiscoveryOutcome`

固定优先级：

1. 用户明确设置的路径 `override_path`（**一旦提供就只看它**；不存在 -> `Missing`，存在但无效 -> `Invalid`，不会悄悄换别的候选）
2. `PATH` 中的 `pwsh.exe`（按 PATH 条目顺序）
3. `%ProgramFiles%\PowerShell\7\pwsh.exe`
4. 可选的当前用户安装路径：`%LOCALAPPDATA%\Programs\PowerShell\7\pwsh.exe`、`%LOCALAPPDATA%\Microsoft\PowerShell\7\pwsh.exe`、`%USERPROFILE%\scoop\apps\pwsh\current\pwsh.exe`

对每个存在的候选都会实际运行 `pwsh.exe -NoLogo -NoProfile -NonInteractive -Command $PSVersionTable.PSVersion.ToString()` 并要求主版本 == 7（单次探测 5 秒超时）。找到后 `DiscoveryOutcome::Found(Pwsh7Install)` 给出明确来源 `DiscoverySource`、版本 `PwshVersion`、路径 `&Path`；没有任何候选 -> `Missing(DiscoveryReport)`；有候选但全部验证失败 -> `Invalid(DiscoveryReport)`，报告里逐项给出 `DiscoveryAttempt { source, path, problem }`。

候选枚举只构造文件名 `pwsh.exe`，从不会枚举、探测或调用 Windows PowerShell 5.1 的 `powershell.exe`；即使用 override 指向 `powershell.exe` 也会以 `NotPwshExecutableName` 拒绝（在探测之前）。无有效 pwsh7 时不会静默降级。

`DiscoveryEnvironment` 是发现用的四个环境字段（`path` / `program_files` / `local_app_data` / `user_profile`），`discover_pwsh7_with_environment` 可配可控假目录测试；`discover_pwsh7` 使用 `DiscoveryEnvironment::from_process()`。

### 执行：`PwshService::execute(&self, request: &ExecuteRequest) -> Result<ExecuteResult, PwshServiceError>`

`PwshService::new` 只接收 `Pwsh7Install`：其字段私有，只有 `discover_pwsh7` 的 `Found` 能产生它，所以“只接受已验证路径”是类型层保证，没有拿裸 `Path` 构造执行器的入口。

执行时先把用户脚本**原样**写入一个 UTF-8 临时 `.ps1` 文件（不在用户脚本文本前插入任何内容），再用 `pwsh.exe -NoLogo -NoProfile -NonInteractive -Command <loader>` 执行：loader 设置 `[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)` 与 `$OutputEncoding`，dot-source 该文件并转发 `$LASTEXITCODE`；临时文件随调用结束删除。`param(...)` 与 `using namespace ...` 等首行语法与直接 `-Command` 一致（有专门回归测试）。

`ExecuteRequest { script, working_directory, timeout, cancellation, max_output_bytes }` 及其 `new(...)`、`with_working_directory(...)`、`with_timeout(...)`、`with_cancellation(...)`、`with_max_output_bytes(...)`：

- `max_output_bytes`：stdout 与 stderr **各自**的上限，默认 1 MiB。超出后只保留前缀并在 `text` 末尾附完整中文提示 `[输出已截断：仅保留前 N 字节，共 M 字节，其余 K 字节已省略]`，`truncated = true`；`captured_bytes` 不含提示，`total_bytes` 是实际总量。截断不会切成半个 UTF-8 字符。
- `timeout`：到期时 `Termination::TimedOut`、`exit_code = None`。
- `cancellation: Option<CancellationToken>`：任意线程 `cancel()` 后 `Termination::Cancelled`、`exit_code = None`。已取消的请求不启动进程。
- 正常退出：`Termination::Exited` 且 `exit_code = Some(i32)`；`duration` 是墙钟耗时；`process_id` 是根进程 PID。

每个执行都有一个匿名 Windows Job Object，设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`。子进程以 `CREATE_SUSPENDED` 创建，`AssignProcessToJobObject` 成功后才恢复主线程（`ResumeThread`），没有“先运行再入 Job”的竞态窗口。超时/取消调用 `TerminateJobObject` 杀整棵进程树；测试覆盖了通过 `System.Diagnostics.Process.Start` 创建的子孙进程（父子 PID 均消失）。正常退出后关闭 Job 句柄也会清掉剩余子孙（KILL_ON_JOB_CLOSE）并释放管道。`ExecuteResult::stdout` / `stderr` 是 `CapturedOutput { text, captured_bytes, total_bytes, truncated }`，按 UTF-8 解码（非法字节用 U+FFFD）。

`PwshServiceError` 是 `InvalidRequest` / `SpawnFailed` / `JobObjectFailed` / `WaitFailed` / `TempScriptFailed` / `ResumeFailed` / `Internal`。脚本自身非零退出不是错误；用 `ExecuteResult::success()` 判断。

### 最小示例

```rust,no_run
use just_platform_win::{discover_pwsh7, DiscoveryOutcome, ExecuteRequest, PwshService};
use std::time::Duration;

let service = match discover_pwsh7(None) {
    DiscoveryOutcome::Found(install) => PwshService::new(install),
    other => panic!("没有可用的 PowerShell 7：{other:?}"),
};
let result = service.execute(
    &ExecuteRequest::new("Write-Output '你好，世界'")
        .with_timeout(Duration::from_secs(5)),
)?;
println!("exit={:?} stdout={}", result.exit_code, result.stdout.text);
```

## 本机验证（JA-04，Windows 11 x64）

`pwsh -NoProfile -Command '$PSVersionTable.PSVersion.ToString()'` 输出 `7.6.7`；`discover_pwsh7(None)` 返回 `PowerShell 7.6.7（path） C:\Program Files\PowerShell\7\pwsh.exe`。

真机集成测试会断言：discover 默认命中 7.6.7；override 不存在 -> `Missing` 且不查 PATH；`powershell.exe` -> `Invalid(NotPwshExecutableName)`；UTF-8 中文 stdout/stderr；中文工作目录；`param([string]$Name)` 与 `using namespace System.IO` 脚本语义保持；大输出有界 + 截断提示；`Start-Sleep -Seconds 30` 的父子进程树在超时/取消后消失（用 `System.Diagnostics.Process.Start` 创建子孙进程，父子 PID 均消失，取消到返回约几十毫秒，< 3 秒）。

```powershell
cargo fmt --manifest-path crates/just-platform-win/Cargo.toml -- --check
cargo test --manifest-path crates/just-platform-win/Cargo.toml
cargo clippy --manifest-path crates/just-platform-win/Cargo.toml --all-targets -- -D warnings
```

## 文件

- `src/discovery.rs`：发现、版本解析、`DiscoveryOutcome` 与发现单测。
- `src/execution.rs`：`PwshService`、`ExecuteRequest`、`ExecuteResult`、`CapturedOutput`、`CancellationToken`。
- `src/job.rs` + `src/winapi.rs`：Job Object 与最小 kernel32 FFI（无外部 crate 依赖）。
- `tests/pwsh7_service.rs`：真机集成测试（需要 PowerShell 7.6.7）。