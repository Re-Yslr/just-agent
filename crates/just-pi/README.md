# just-pi

Just Agent 的 pi RPC 桥与运行生命周期库（JA-03，纯库，无 UI 依赖）。调用方是 JA-10（真实对话纵切）。

实现依据：本机已安装的 @earendil-works/pi-coding-agent 1.12.0 的 docs/rpc.md、docs/rpc-commands.md、
docs/rpc-extension-ui.md、docs/json.md 与 dist/modes/rpc/rpc-types.d.ts。不 fork、不改 pi 源码。

## 快速开始

~~~rust
use std::time::Duration;
use just_pi::{PiConfig, PiSession};

let config = PiConfig::from_runtime_root(".runtime/pi")
    .with_cwd(".")
    .with_session_file("sessions/demo.jsonl");

let session = PiSession::new(config);          // lazy：这里不 spawn
let handle = session.prompt("你好").unwrap();   // 自动 ensure_started
let resp = handle.wait(Duration::from_secs(5)).unwrap();
let state = session.get_state().unwrap().wait(Duration::from_secs(5)).unwrap();
println!("{:?}", state.data_or_null());
let _ = session.shutdown(Duration::from_secs(3));
~~~

PiSession::next_event(timeout) 是一条有界有序事件流：从 reader 线程持续读 stdout，按 LF 切 JSONL，
归一后入队。不要把 wait/next_event 放在 UI 线程上；可放到后台线程或轮询 try_next_event。

## 模块与文件

| 文件 | 内容 |
|---|---|
| src/jsonl.rs | JsonlDecoder：只按 LF（0x0A）切；可选 CR；U+2028/U+2029 不切；大行上限 |
| src/event.rs | PiEvent / PiEventKind：message delta、tool、run state、错误、重试、压缩、队列 |
| src/interaction.rs | InteractionRequest / InteractionResponse：extension_ui_request 子协议 |
| src/protocol.rs | PiResponse、StreamingBehavior |
| src/session.rs | PiSession、PiConfig、RequestHandle、SessionState、ShutdownReport |
| src/stderr.rs | StderrRing：有界 stderr 环形诊断 |
| src/policy.rs | HotProcessPolicy：最多 2 个热进程 + 空闲挂起（可调用，不启线程） |
| src/job_object.rs | Windows Job Object（KILL_ON_JOB_CLOSE）封装 |
| tests/fixtures/fake-pi.mjs | fake pi Node 脚本（无网络） |
| scripts/stage-pi-runtime.ps1 | 本机 Node 24 + pi 1.12.0 staging / -VerifyOnly |

## PiConfig

| 字段 | 说明 |
|---|---|
| node | node 可执行文件；默认构造时传 "node" 或用 PiConfig::from_runtime_root |
| pi_cli | pi CLI 的入口 JS（dist/bundle/cli.js），作为 node 第一个参数 |
| cwd | 子进程工作目录 |
| agent_dir | 追加 --agent-dir（配置 / 认证 / 资源目录） |
| session_dir | 追加 --session-dir（会话存储目录） |
| session_file | 追加 --session（要打开/重开的会话文件） |
| extra_args | 追加在协议参数后面的额外 CLI 参数 |
| env | 追加的环境变量对（继承当前进程环境） |
| event_capacity | 有界事件队列容量（条，默认 1024）；0 用默认 |
| command_queue_capacity | 有界命令写队列容量（条，默认 64） |
| stderr_ring_bytes | stderr 环形缓冲字节数（默认 16 KiB） |
| max_line_bytes | 单条 JSONL 最大字节数（默认 64 MiB；0 不限） |

参数顺序：node <pi_cli> --mode rpc [--agent-dir ...] [--session-dir ...] [--session ...] <extra_args>。
from_runtime_root(root) 约定 <root>/node/node.exe 与 <root>/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js。

## PiSession 公共 API

- PiSession::new(config) -> PiSession — lazy，不启动任何线程或进程。
- ensure_started() -> Result<(), PiError> — 首次或停止后按同一 config 启动；= 重开同一 session_file。
- state() -> SessionState — NotStarted / Running / Stopping / Stopped。
- is_running() / exit_info() / stderr_snapshot() / clear_stderr()
- next_event(timeout) -> Result<PiEvent, PiError>；try_next_event() -> Option<PiEvent>
- shutdown(timeout) -> Result<ShutdownReport, PiError>；close() = shutdown(3s)；suspend(timeout) 同 shutdown
- restart(timeout) -> Result<(), PiError>
- request(Value) -> Result<RequestHandle, PiError> — 任意命令 JSON 对象（必须含 type）；自动加唯一 id
- 以上请求均为异步：拿到 RequestHandle 后用 wait(Duration) 或 try_recv() 取 response。
- respond_interaction(id, InteractionResponse) / pending_interactions() / take_interaction(id)

### 命令封装（都返回 Result<RequestHandle, PiError>）

prompt(message) / prompt_with_images(message, images) / prompt_streaming(message, StreamingBehavior)
steer(message) / steer_with_images(...) / follow_up(message) / follow_up_with_images(...) / abort()
set_model(provider, modelId) / set_thinking_level(level)
get_state() / get_messages() / get_session_stats() / get_entries(Option<since>) / get_tree()
new_session() / new_session_with_parent(parent) / fork(entryId) / clone_session()
clear_queue() / cycle_model() / get_available_models() / cycle_thinking_level()
get_available_thinking_levels() / set_steering_mode(mode) / set_follow_up_mode(mode)
compact(customInstructions?) / set_auto_compaction(enabled) / set_auto_retry(enabled) / abort_retry()
bash(command, excludeFromContext) / abort_bash() / export_html(path?) / switch_session(path)
get_fork_messages() / get_last_assistant_text() / set_session_name(name) / get_commands()

### RequestHandle / PiResponse

- id() -> &str（写入请求 JSON 的唯一 id，形如 just-pi-N，全 session 递增）
- wait(timeout) -> Result<PiResponse, PiError>：超时 -> PiError::Timeout { request_id, waited_ms }；
  进程退出 -> PiError::ProcessExited(ProcessExit)；关闭 -> PiError::Closed。
- try_recv() -> Option<Result<PiResponse, PiError>>；wait_ok(timeout) -> Result<Value, PiError>。
- PiResponse { id, command, success, data, error, raw }：success:false 用 into_result() 转 CommandFailed。

并发：可同时留多个 RequestHandle；response 按 id 对应，与到达顺序无关。所有请求自动带唯一 id（覆盖调用方 id）。
response 无 id（如 parse 响应）或 id 未知时以 PiEventKind::UnmatchedResponse 事件暴露，不会吞掉。

## 事件归一（PiEventKind）

- MessageDelta(MessageDelta): Text / Thinking / TextStart / TextEnd / ThinkingStart / ThinkingEnd /
  ToolCallStart / ToolCallDelta / ToolCallEnd / Done / ProviderError / Other（来自 message_update.assistantMessageEvent）
- MessageStart { message } / MessageEnd { message }
- ToolStart / ToolUpdate / ToolEnd（tool_call_id、tool_name、args、partial_result、result、is_error、duration_ms）
- RunState: AgentStart、AgentEnd { will_retry }、AgentSettled { aborted }、TurnStart、TurnEnd
  ** 只有 AgentSettled 是回合终态（PiEvent::is_run_terminal() == true；RunState::is_terminal()）。
    agent_end 不是：它之后还可能有自动重试、溢出恢复、压缩、steering 或 follow-up。
- Error(ErrorEvent): Extension / Provider / Other
- AutoRetry(AutoRetryEvent): 自动重试 + summarization 重试
- Compaction(CompactionEvent): Start { reason } / End { reason, result, aborted, will_retry, error_message }
- QueueUpdate { steering, follow_up }（完整当前队列）
- Interaction(InteractionRequest) —— extension_ui_request
- SessionInfoChanged / ThinkingLevelChanged / EntryAppended / BashExecutionUpdate
- ProcessExited(ProcessExit) — 本库合成的结构化退出事件（code、success）
- MalformedRecord { error, line } — stdout 不是合法 JSON / UTF-8 的记录（不 panic）
- UnmatchedResponse(PiResponse) — 没有匹配 pending id 的 response
- Unknown { event_type } — 未知事件类型；raw 保留全部信息

每个 PiEvent 的 raw 字段都是原样的 serde_json::Value（未知字段也保留）。前向兼容：match 的兜底见 Unknown。

## 扩展 UI（InteractionRequest）

dialog 型 select / confirm / input / editor 会被放入 pending 列表并触发 PiEventKind::Interaction：
- session.pending_interactions() 只读快照；take_interaction(id) 按 id 只读查看（不消费）；respond_interaction(id, InteractionResponse)
- respond_interaction 成功放进写队列才移除请求；QueueFull / Closed 失败时请求仍在，可稍后重试。
- InteractionResponse::Value(String) -> {"type":"extension_ui_response","id":...,"value":...}
- InteractionResponse::Confirmed(bool) -> {"confirmed":...}
- InteractionResponse::Cancelled -> {"cancelled":true}
- InteractionRequest::expects_response() 对 dialog 为 true。notify / setStatus / setWidget / setTitle /
  set_editor_text 也作为 Interaction 事件暴露（fire-and-forget，不进 pending 列表）。

## 生命周期与进程树

- lazy spawn：PiSession::new 不 spawn；首次 request/ensure_started 才起 node <pi_cli> --mode rpc ...
- shutdown(timeout) 顺序：把 writer 通道关闭 -> writer 线程 drop stdin（子进程看到 EOF 有序退出）-> 等 timeout
  -> 仍未退出则 TerminateJobObject 杀整棵进程树 -> 返回 ShutdownReport { exit, forced, already_stopped, elapsed }。
- 每次 spawn 创建匿名 Windows Job Object 并设 JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE；spawn 后立刻
  AssignProcessToJobObject。Node 派生的子进程自动在同一个 job：超时强杀或句柄关闭（包括宿主崩溃）都会清树。
- 异常退出：wait 线程 -> PiEventKind::ProcessExited + state Stopped + 所有 pending RequestHandle 收到
  PiError::ProcessExited(exit)。之后 ensure_started()/restart() 按同一 config 重开同一 session_file。
- Drop for PiSession 会尽力 shutdown(500ms) 兜底。
- 本库不自启定时器。空闲挂起与“最多 2 个热进程”由 HotProcessPolicy 提供（Host 的 tick 调它）：

~~~rust
let mut policy = just_pi::HotProcessPolicy::default(); // DEFAULT_MAX_HOT = 2, idle 300s
let evicted = policy.admit("session-a", std::time::Instant::now()); // 被挤出热区的 id -> 去 suspend()
let idle = policy.evaluate(std::time::Instant::now());              // 空闲到期 -> 去 suspend()
~~~

## 背压与 stderr

- 有界事件队列 mpsc::sync_channel(event_capacity)；队列满时 reader 线程阻塞 -> OS 管道满 -> pi 的 stdout
  写入被背压，不会丢事件，也不占 UI 线程。ProcessExited 也用阻塞 send 入同一队列，不会被 try_send 丢弃。
- reader 每读一块就把同一 contentIndex 的相邻 text_delta/thinking_delta 合帧（delta 字符串相加、raw.delta
  同步更新），减少小事件风暴。测试 backpressure_never_drops_and_coalesces_deltas 证明。
- 命令写队列有界(command_queue_capacity)。满时 request 返回 PiError::QueueFull（不阻塞 UI）。
- stdout 永远不写日志。stderr 只进 StderrRing（有界，默认 16KiB，保留尾巴），stderr_snapshot() 读。
- 单条 JSONL 超过 max_line_bytes 记为 MalformedRecord（不 panic）。

## staging 脚本

    pwsh -NoProfile -File scripts/stage-pi-runtime.ps1            # 复制 Node 24 + pi 1.12.0 到 .runtime/pi 并写 lock
    pwsh -NoProfile -File scripts/stage-pi-runtime.ps1 -VerifyOnly # 按 third_party/pi-runtime.lock.json 校验

参数：-RuntimeRoot、-LockPath、-NodeExe、-PiPackageDir。默认自动找 PATH 的 node.exe 与
%APPDATA%/npm/node_modules/@earendil-works/pi-coding-agent。退出码 0 成功，1 失败（中文错误到 stderr）。
lock 记录 schemaVersion、node { version, executable, sha256, sizeBytes }、pi { name, version, entry,
packageJsonSha256, treeSha256, fileCount, totalBytes }、runtimeTree { sha256, fileCount, totalBytes }。
.runtime/ 被根 .gitignore 忽略；lock 是文本可提交。

## 测试

    cargo fmt --manifest-path crates/just-pi/Cargo.toml -- --check
    cargo test --manifest-path crates/just-pi/Cargo.toml
    cargo clippy --manifest-path crates/just-pi/Cargo.toml --all-targets -- -D warnings

测试全部不联网、不调用模型：tests/fixtures/fake-pi.mjs 是 Node fake host，覆盖粘连/分片 JSON、
字符串内 U+2028/U+2029、乱序 response、超时、背压合帧、4MiB 大输出、stderr 噪声、异常退出、正常关闭、
Job Object 杀子进程树、extension UI InteractionRequest。另有单元测试（JSONL 解码、stderr 环、策略）。

真实 pi 1.12.0 可由 pwsh -NoProfile -File scripts/stage-pi-runtime.ps1 -VerifyOnly 顺带验证其 --version；
也可直接 pi --version（本机 1.12.0）。
