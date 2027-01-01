# just-plugin-host — 进程外插件宿主、界面贡献与工作流节点协议

这是 Just Agent 的「DSH 式自由扩展」插件轨道：读取 `plugin.json`、发现插件、提供界面
贡献与工作流节点贡献模型与注册表，并用 JSONL 在进程外启动插件、交换请求/事件/通知，
做超时、大小上限、stderr 截断与故障隔离。JA-17 在 JA-08 基座上增加了 `workflowNodes`、
工作流节点注册表与实现 just-flow-core `PluginRuntime` 的执行适配器。

本 crate 只有数据模型、注册表、宿主和执行适配器，不渲染任何 UI。不依赖 webview / Electron，
也不引入新进程管理框架；运行期依赖为 `serde`、`serde_json` 与纯领域库 `just-flow-core`。
普通插件没有 `workflowNodes` 时行为不变；`examples/workflow-plugins/text-stats/` 提供
可安装的 Node 示例节点与 selftest。

## 模块与文件

| 文件 | 内容 |
|---|---|
| `src/manifest.rs` | `plugin.json` 结构、`discover_plugins` / `discover_plugins_with`、`Diagnostic` |
| `src/contribution.rs` | 贡献模型 `Contribution` 及 9 类贡献 struct |
| `src/registry.rs` | `ContributionRegistry`：注册、列目录、按 id 查找、action 路由与回调 |
| `src/protocol.rs` | JSONL envelope（request / response / error / event / notification） |
| `src/host.rs` | `PluginHost`：lazy 启动、超时、并发 id 关联、stderr 环、故障隔离、回收 |
| `src/workflow.rs` | `workflowNodes` 清单校验、逐项诊断、`WorkflowNodeRegistry`、core 描述注入 |
| `src/workflow_runtime.rs` | `WorkflowNodeRuntime`（实现 `PluginRuntime`）、JSONL 调用协议、严格输出校验、`WorkflowNodeError` |
| `fixtures/plugins/` | echo / slow / crash / invalid-manifest / protocol-v2 / bad-id-prefix / path-escape / path-escape-arg / workflow-fixture / workflow-invalid |

## 快速开始

```rust,no_run
use just_plugin_host::{discover_plugins, HostConfig, PluginHost, ContributionRegistry, ActionContext};
use serde_json::json;
use std::time::Duration;

let catalog = discover_plugins(std::path::Path::new("fixtures/plugins"));
for diagnostic in &catalog.diagnostics {
    eprintln!("{:?}: {}", diagnostic.kind, diagnostic.message);
}

let echo_manifest = catalog.find("echo").expect("echo fixture").clone();
let host = PluginHost::new(HostConfig::default().with_request_timeout(Duration::from_secs(2)));
host.add_plugins(catalog.plugins).expect("plugins");

// 第一次请求才会启动插件进程（lazy）；超时的插件会变 unhealthy，不拖垮 host。
let reply = host.request("echo", "echo", json!({"text": "你好"})).unwrap();
let contributions = host.get_contributions("echo").unwrap();
println!("{reply} / {} contributions", contributions.len());

let mut registry = ContributionRegistry::new();
registry.register_manifest(&echo_manifest).unwrap();
let route = registry.route_action("echo.echo", &ActionContext::default()).unwrap();
println!("{}", route.method); // command.run

host.shutdown();
```


## plugin.json 与发现

```json
{
  "id": "echo",
  "name": "Echo 回声插件",
  "version": "1.0.0",
  "protocol": 1,
  "run": ["node", "plugin.mjs"],
  "contributes": {
    "commands": [{ "id": "echo.echo", "title": "回显文本", "placement": ["composer"], "keybinding": "ctrl-shift-e" }],
    "toolViews": [{ "tool": "echo_tool", "width": 320, "height": 200 }],
    "piExtensions": ["./pi/echo-extension.ts"],
    "settings": [{ "key": "greeting", "title": "问候语", "type": "string", "default": "你好" }]
  }
}
```

- `plugins_root` 的每一个直接子目录读一个 `plugin.json`；有效插件进入
  `PluginCatalog.plugins`，坏清单一律进 `PluginCatalog.diagnostics`，不 panic 不中断。
- 字段名沿用 pi-gpui protocol 1：`id/name/version/protocol/run/contributes/activation/permissions`；
  `contributes` 识别 `commands`、`settings`、`toolViews`、`piExtensions`、`toolEvents`、
  `sessionLinks`，以及本 crate 扩展的 `sidebarItems`、`rightPanelTabs`、`settingsSections`、
  `composerActions`、`keybindings`、`statusItems`。
- `protocol` 默认只接受 1。用 `DiscoveryOptions::default().with_supported_protocols([1])` 或
  `HostConfig::with_supported_protocols(...)` 可设置接受/拒绝的版本集合（"可设置协议版本拒绝"）。
- 校验：插件 id 为 1..=64 的 `[a-z0-9][a-z0-9._-]*`；**所有贡献 id 必须以 `<plugin id>.`
  开头**且同插件内唯一；`run[0]` 若是路径（`./...`、`../...` 或绝对路径）解析后必须留在
  插件目录内；`run[1..]` 中看起来像路径的参数（含 `/`、`\`、`:` 或以 `.` 开头，以及
  `--opt=value` 的 value）同样必须留在插件目录内，越界返回 `DiagnosticKind::PathEscape`
  （符号链接也会用 canonicalize 复检）；`piExtensions` 的路径同样限制在插件目录内。
  裸命令名（如 `node`）按 pi-gpui 约定走 PATH。
- `DiagnosticKind`：`RootNotFound`、`ReadDir`、`MissingManifest`、`InvalidJson`、
  `InvalidManifest`、`UnsupportedProtocol`、`InvalidId`、`IdPrefixViolation`、`PathEscape`、
  `DuplicateId`、`DuplicateContributionId`、`InvalidWorkflowNode`、`DuplicateWorkflowNode`、
  `InvalidParamSchema`。`workflowNodes` 逐项校验：坏节点只进诊断并被跳过，同插件的普通
  贡献和合法节点仍可用；`PluginManifest::workflow_nodes()` 返回合法定义与逐项诊断。
- `run` 可省略（纯数据插件）；对这类插件发请求返回 `HostError::NoRun`。

## 贡献模型（`Contribution` enum）

`Contribution` 是带 `kind` 的内联判别 enum，`kind` 取 snake_case：

| 变体 / struct | kind | 用途 | 关键字段 |
|---|---|---|---|
| `Command(CommandContribution)` | `command` | 命令面板 | id, title, description?, icon?, keybinding?, placement? |
| `SidebarItem(SidebarItemContribution)` | `sidebar_item` | 左侧栏入口 | id, title, description?, icon?, order? |
| `RightPanelTab(RightPanelTabContribution)` | `right_panel_tab` | 右侧 Review 面板标签 | id, title, description?, icon? |
| `SettingsSection(SettingsSectionContribution)` | `settings_section` | 设置页一段 | id, title, description?, fields? |
| `ComposerAction(ComposerActionContribution)` | `composer_action` | 输入区动作 | id, title, description?, icon? |
| `Keybinding(KeybindingContribution)` | `keybinding` | 快捷键 | id, title, keys, command, when? |
| `StatusItem(StatusItemContribution)` | `status_item` | 状态栏条目 | id, title, description?, icon? |
| `ToolView(ToolViewContribution)` | `tool_view` | 工具调用行里的实时视图 | id?（缺省派生）, tool, width?, height?, title? |
| `PiExtension(PiExtensionContribution)` | `pi_extension` | pi extension 文件引用 | id?（缺省派生）, path, description? |

- `PluginManifest::contributions()` 把 `contributes` 规范化为 `Vec<Contribution>`：pi-gpui 的
  `contributes.settings`（字段数组）合成为 id `<plugin>.settings` 的 `SettingsSection`；
  `toolViews` 与 `piExtensions` 的 id 按序派生（`<plugin>.toolView.N` / `.piExtension.N`）。
- 每个 `Contribution` 有 `id() / kind() / title()`。

### 注册表与 action 路由

```rust,no_run
use just_plugin_host::{ContributionRegistry, ActionContext, ActionDispatch};
use serde_json::json;

let mut registry = ContributionRegistry::new();
registry.register_manifest(&manifest).unwrap(); // 幂等：同一个 manifest 重复注册不追加
let entry = registry.get("echo.echo").unwrap();
let commands = registry.list_by_kind(just_plugin_host::ContributionKind::Command);
let route = registry.route_action("echo.echo", &ActionContext::default()).unwrap();
// route.method == "command.run"; route.params == {"command":"echo.echo"}
registry.set_action_callback("echo.echo", |id, _ctx| Ok(json!({"handled": id}))).unwrap();
let outcome = registry.dispatch_action("echo.echo", &ActionContext::default()).unwrap();
assert!(matches!(outcome, ActionDispatch::Handled(_)));
```

- `register_manifest` / `register_contributions` 原子地替换该插件的旧贡献，重复调用幂等；
  跨插件的 id 冲突、缺前缀、同插件内重复 id 都是 `RegistryError`。
- `route_action` 把 id 路由成给插件宿主的协议调用：Command/Keybinding → `command.run`；
  ComposerAction → `composer.action`；SidebarItem → `sidebar.activate`；RightPanelTab →
  `rightPanel.open`；SettingsSection → `settings.open`；StatusItem → `status.invoke`；
  ToolView → `toolView.open`；PiExtension 不可路由（`NotActionable`）。
- `set_action_callback` 可给贡献挂本地回调（内置页面用）；`dispatch_action` 有回调走
  `ActionDispatch::Handled(value)`，否则返回 `ActionDispatch::Routed(ActionRoute)`，可交
  `PluginHost::dispatch_action(&registry, id, &ctx)` 直接发给对应插件。
- 注册表只保存数据，不渲染 UI、不执行渲染。

## JSONL 协议

传输：子进程 stdin / stdout 一行一个 JSON 对象，`\n` 结尾，UTF-8。stdout 只许协议；
stderr 被宿主读入有界的 `stderr_lines` 诊断环（默认 200 行、每行默认最多 4 KiB），不会混入协议。

| 方向 | JSON 形状 |
|---|---|
| host → plugin request | `{"type":"request","id":1,"method":"echo","params":{}}` |
| plugin → host response | `{"type":"response","id":1,"result":{}}` |
| plugin → host error | `{"type":"error","id":1,"error":{"code":"...","message":"..."}}` |
| plugin → host event | `{"type":"event","event":"echo.emitted","params":{"value":1}}` |
| 双向 notification | `{"type":"notification","method":"log","params":{}}` |

- `id` 是宿主分配的 u64（`AtomicU64`）。每个请求先登记 pending 再写行；reader 线程按
  response id 唤醒等待者。多个线程可以并发 `request`，响应可以乱序，id 关联正确。
- 为兼容 pi-gpui protocol 1 的无 `type` 写法，解析时也接受：`id`+`method` → request，
  `id`+`result`/`error` → response，`event` → event，只有 `method` → notification。
- 宿主发给插件的 method：`initialize`（notification，params 含 `protocol`、`app`、
  `plugin.{id,dir}`、`settings`）；`get_contributions`（request，返回
  `{"contributions":[...]}` 或直接数组，元素按 `Contribution` 的 `kind` 形状）；
  `command.run` 等路由方法；`notify` 是任意无 id 的 notification。
- 插件 → 宿主 request：宿主内置只答 `host.ping` → `{"ok":true}`；其它回
  `{"code":"method_not_found"}` 错误响应（pi-gpui：未知方法也必须回答）。
- 原始 `PluginHost` 对非协议 stdout 行只广播 `HostEvent::ProtocolError` 后忽略、不杀插件；
  工作流节点适配器则把调用期间的这类行视为 `Protocol` 并停止该插件当前进程（见下文）。
- `HostEvent`：`Event`、`Notification`、`StateChanged`、`Stderr`、`ProtocolError`；
  `host.subscribe(plugin_id)` → `EventSubscription::recv_timeout`。EventSubscription 被丢弃时标记失效，
  下一次 subscribe/broadcast 会清理失效 sender，避免反复订阅积累。
- 大小上限：`HostConfig::max_protocol_line_bytes`（默认 1 MiB，不含换行）限制双向每一行
  协议 JSON。发出的 request/notification 超限会在启动插件前返回 `HostError::Protocol`；
  读到的 stdout 协议行超限会立即失败待处理请求、标记 Unhealthy 并回收进程，避免无界缓存。
  非协议的小 stdout 行（兼容 pi-gpui）在原始宿主中仍只广播 `ProtocolError` 并忽略，不因此杀进程。
- stderr 单行由 `HostConfig::max_stderr_line_bytes`（默认 4 KiB）截断并追加 `…[已截断]`；
  超长部分只丢弃不缓存，诊断环总行数仍受 `stderr_ring_capacity` 限制。两个上限可用
  `with_max_protocol_line_bytes` / `with_max_stderr_line_bytes` 调整。

### 生命周期与故障隔离

- `PluginState`：`NotStarted` →（第一次 request / notify）→ `Running`；崩溃/超时 →
  `Unhealthy { reason }`；`stop()` / `shutdown()` → `Stopped`。
- 每插件 lazy 启动：`add_plugin` 不创建进程，第一次 `request` / `notify` 才 spawn。
- 请求超时（`HostConfig::request_timeout` 默认 5s，或 `request_with_timeout`）→
  `HostError::Timeout` → 标记 unhealthy、回收子进程。之后对该插件的 request 立即
  `HostError::Unhealthy`，**不会自动重启**；只有显式 `host.reload(id)`（= stop 后允许再次
  lazy spawn）才可恢复。
  （工作流节点适配器 `WorkflowNodeRuntime` 是对上层的一层显式恢复策略：下一次 invoke
  发现 state 为 Unhealthy 时自动 `reload` 一次再请求；协议污染时 stop 当前代际，下一次请求
  按 lazy 规则启动新进程；原始 `PluginHost` 语义不变。）
- `request_async(plugin_id, method, params, timeout)` 立即返回 `PendingRequest` 句柄
  （`id()` / `plugin_id()` / `method()` / `try_recv()` / `wait()`），不阻塞调用线程；
  `request` 与 `request_with_timeout` 就是 `request_async(...).wait()` 的同步封装。
  `try_recv()` 到达 deadline 时也会返回 `HostError::Timeout` 并执行与 `wait()` 相同的
  超时处理（移除 pending、mark_unhealthy、reap），轮询方不会永远停在 `Ok(None)`。
  一个插件挂起时，其它插件的请求和 UI 线程可以继续工作。
- 插件进程崩溃（stdout EOF）→ 状态 `Unhealthy`，挂起中的请求收到 `HostError::Crashed`；
  host 和其他插件继续工作。同样需显式 reload。
- `host.shutdown()` / Drop：关闭 stdin（pi-gpui 的退出信号），等 `shutdown_grace`
  （默认 500ms）再 kill，join 线程；`host.pid(id)` 在 Running 时才返回，可用于断言回收。
- `HostError` 还有其他变体：`UnknownPlugin`、`DuplicatePlugin`、`UnsupportedProtocol`、
  `InvalidManifest`、`NoRun`、`Spawn`、`Stopped`、`Remote`、`Protocol`、`Io`、`Registry`。


## 工作流节点（workflowNodes）

`contributes.workflowNodes` 在现有 protocol 1 清单上增加第三方工作流节点类型。字段必须是 JSON 数组：
缺省（字段不存在）表示没有工作流节点且不产生诊断；显式 `null` 或对象/字符串/数字/布尔等非数组值会得到
中文 `InvalidWorkflowNode` 诊断，但 manifest、commands 等普通贡献仍保留并进入目录。数组内每项单独校验：
坏项只进诊断并被跳过，同插件的普通贡献和合法节点仍然可用；没有该字段的插件完全按原行为运行。
校验后的描述直接转换为 just-flow-core 的 `NodeTypeDescriptor`，与内置节点共享端口/参数协议。

```json
{
  "id": "text-stats",
  "name": "文本统计示例插件",
  "version": "1.0.0",
  "protocol": 1,
  "run": ["node", "plugin.mjs"],
  "contributes": {
    "workflowNodes": [{
      "id": "text-stats.summarize",
      "name": "文本统计",
      "description": "统计输入文本并产生摘要与结构化统计",
      "inputs": [{ "name": "input", "dataType": "text", "multi": false }],
      "outputs": [
        { "name": "summary", "dataType": "text", "multi": true },
        { "name": "stats", "dataType": "json", "multi": true }
      ],
      "paramsSchema": {
        "type": "object",
        "properties": { "previewLength": { "type": "integer", "minimum": 8, "maximum": 120, "default": 40 } },
        "additionalProperties": false
      },
      "entry": { "method": "workflow.invoke" }
    }]
  }
}
```

- `id`：节点类型 id，必须形如 `<plugin id>.<本地名>`（插件 id 前缀 + 至少一个字符），同插件内唯一，
  不能是内置节点类型保留名（agent/loader/relay/dispatch/merge/judge）。
- `name` 非空中文显示名；`description` 可选；`bypassable` 可选 bool（默认 false），映射到 core 描述，
  被屏蔽时仍需满足单入单出且类型兼容才可旁路。
- `inputs`/`outputs`：端口对象 `{ name, dataType, multi?, description? }`。名非空、同方向不重复；
  `dataType` 取 any/flow/text/json/batch（插件节点不支持仅用于 Loader/Agent 的 context）；`multi` 默认 true，
  显式 false 时由 flow-core 校验禁止第二条边。保留端口名为 `context`、`yes`、`no`（内置上下文/Judge 语义）；
  常规的 `input`/`output` 端口名允许使用。
- `paramsSchema`：JSON Schema，使用 just-flow-core 的校验子集与默认值补齐；根必须是 JSON 对象且根 `type`
  必须是字符串 `"object"`（`array`/`string`/缺 `type`/类型数组都会在清单阶段拒绝）。坏关键字（如
  `"minimum": "bad"`）会以带 `$` 路径的中文诊断进 `InvalidParamSchema`。省略 `paramsSchema` 时等价于
  `{"type":"object"}`。
- `entry` 可选：`{ "method": "workflow.invoke" }` 或方法字符串简写；省略默认 `workflow.invoke`。
- 未知字段会被拒绝并进诊断，避免拼写错误静默生效。

### 节点注册表

```rust
use just_flow_core::{NodeTypeRegistry, PluginRuntime};
use just_plugin_host::{discover_plugins, HostConfig, PluginHost, WorkflowNodeRegistry, WorkflowNodeRuntime};

let catalog = discover_plugins(std::path::Path::new("fixtures/plugins"));
let mut nodes = WorkflowNodeRegistry::new();
let registry_diagnostics = nodes.register_catalog(&catalog);
let host = PluginHost::new(HostConfig::default());
host.add_plugins(catalog.plugins).unwrap();
let mut runtime = WorkflowNodeRuntime::new(host, nodes);
// runtime 直接实现 just_flow_core::PluginRuntime::invoke(PluginNodeRequest)
```

- `WorkflowNodeRegistry::list()` / `get(type_id)` / `list_by_plugin(plugin_id)` / `descriptors()` 供 UI 与引擎查询；
  `register_into(&mut NodeTypeRegistry)` 原子注入 core 注册表；`remove_plugin` 移除某插件全部节点。
- `WorkflowNodeRuntime::new(host, registry)` 构造运行时；`with_idempotency_cache_capacity(n)` 调整成功
  结果缓存容量（至少 1，默认 `DEFAULT_IDEMPOTENCY_CACHE_CAPACITY = 256`）。运行时可 `Clone`：clone 共享
  同一宿主句柄、注册表副本与同一幂等缓存，用于并发同键在途合并。
- `register_manifest` 对同一插件可重复调用（先移除旧节点再写入）；坏节点只返回诊断和跳过；跨插件重复 type id
  保留先注册者并返回 `DuplicateWorkflowNode`。节点依赖非空的 `run`；缺少时整份 workflowNodes 报诊断。
- 发现时的坏节点诊断进入 `PluginCatalog.diagnostics`（路径指向该插件的 plugin.json，消息带第几项和中文原因）。
  `PluginManifest::workflow_nodes()` 可随时取得合法定义及诊断。

### 执行协议（JSONL request / notification）

入口方法默认 `workflow.invoke`（可由 `entry.method` 覆盖）。请求使用现有 JSONL request envelope，
`params` 如下：

```json
{
  "nodeTypeId": "workflow-fixture.echo",
  "params": { "tag": "默认" },
  "inputs": [{ "port": "text", "values": [{ "kind": "value", "text": "你好" }] }],
  "runId": "run-1",
  "roundId": "round-1",
  "nodeId": "node-1",
  "attemptId": "attempt-1",
  "idempotencyKey": { "runId": "run-1", "nodeId": "node-1", "attemptId": "attempt-1" }
}
```

- `params` 已由宿主按 core Schema 补齐默认值并校验；`inputs` 每项是一组 FlowSignal（value/batch/skipped/failure），
  只允许声明过的输入口、不得重复、非空；`multi=false` 输入口超过一个信号会被拒绝。缺省的输入口可不提供。
- `roundId` 在无轮次时省略；`runId/nodeId/attemptId` 必须是请求里的原始非空字符串；`idempotencyKey` 三字段原样
  带给插件，宿主不重写、不合并。幂等硬契约在 `WorkflowNodeRuntime` 实现：成功结果按
  `(runId, nodeId, attemptId)` 存入有界 LRU（默认 256 条）；同键重复调用直接返回同一逻辑结果，不再
  调用 `host.request_async`，不会产生额外 progress/事件/副作用。并发同键在途请求由一个调用执行插件，
  其余等待后复用同一结果；失败不缓存。缓存未命中（被淘汰或运行时重启）才会再次调用插件，此时插件仍
  应按同一幂等键保证跨进程副作用幂等（引擎用检查点避免重做已完成步骤）。
- 插件可先发即发即忘的 notification `{"type":"notification","method":"workflow.progress","params":{...}}`；
  其它订阅者仍可通过 `PluginHost::subscribe` 收到（事件/通知走现有多播通道）；缓存命中直接返回时
  不会触发插件，因此不会再发 progress。
- 响应成功为 `{"type":"response","id":N,"result":{"outputs":[...]}}`：

```json
{
  "outputs": [
    { "port": "text", "signal": { "kind": "value", "text": "默认:你好" } },
    { "port": "meta", "signal": { "kind": "value", "text": "", "json": { "params": { "tag": "默认" } } } }
  ]
}
```

  - 每个声明的输出口必须恰好出现一次；未知端口、重复端口、缺少端口、非对象 result、signal 格式错误均拒绝。
  - 端口类型严格校验：text 只接受不含 json/附件/能力引用的 `value`；json 要求 value 带 `json` 字段；
    batch 只接受 `batch` 信号；flow/any 接受 value 或 batch；所有端口允许 `skipped`/`failure` 控制信号。
  - 输出值（含 batch 条目中的值）里的附件 `path` 必须是插件目录内的相对路径：拒绝绝对路径/盘符、`..`、
    冒号（Windows ADS/盘符）、保留设备名，且做目录包含与已存在路径的 canonicalize 复检。
  - `result` 中未声明的额外顶层字段忽略；输出端口顺序按描述声明顺序归一，不依赖插件数组顺序。
- 失败响应 `{"type":"error","id":N,"error":{"code":"...","message":"..."}}` 会映射为 `PluginError`；
  若插件在 stdout 写出非协议行，工作流调用会**当场**判为 `Protocol` 错误（不等待超时、不使用这次污染后的
  结果），并停止该插件当前进程；普通插件行为仍是兼容的广播 `HostEvent::ProtocolError` 后忽略。

### 错误、超时与恢复

`WorkflowNodeRuntime::invoke_node` 返回 `WorkflowNodeError`（`kind`、`code()`、`plugin_id`、`node_type_id`、
`message`、`stderr_tail`、`full_message()`）；实现 `PluginRuntime` 时转为 `just_contracts::ServiceError`。

| kind / code | 场景 | ServiceError code |
|---|---|---|
| `unknown_node_type` | 未注册/未通过清单校验的节点类型 | `not_found` |
| `unknown_plugin` | 节点已注册但宿主未加入该插件 | `not_found` |
| `invalid_params` | core Schema 校验/默认值失败，中文诊断带字段路径 | `invalid_input` |
| `invalid_input` | 未知/重复/空输入、multi=false 多值、类型不符、timeout_ms 越界、空幂等键字段 | `invalid_input` |
| `timeout` | 单次调用超时；插件被隔离并回收 | `timeout` |
| `plugin_error` | 插件返回 JSONL error（带远端 code/message） | `unavailable` |
| `crash` | 插件进程崩溃（带退出码） | `unavailable` |
| `protocol` | stdout 非协议行、坏 JSON、协议行超过上限 | `unavailable` |
| `invalid_output` | 输出端口缺失/未知/重复、信号结构或端口类型不符 | `unavailable` |
| `path_escape` | 输出附件路径越界或落在禁止的 Windows 形式 | `permission_denied` |
| `unavailable` | 启动失败、插件已停止、I/O、宿主其他错误 | `unavailable` |

- 每次调用可传 `timeout_ms`（None 用 `HostConfig::request_timeout`；必须 >0 且 ≤ 86400000），超时与崩溃
  由宿主标记插件 unhealthy 并回收进程；**原始 `PluginHost` 仍要求显式 reload**。`WorkflowNodeRuntime` 在
  下一次 invoke 发现 Unhealthy 时显式 reload 一次再发起请求；协议污染时适配器 stop 该插件当前代际，
  下一次请求按 lazy 规则启动新进程；若宿主已 shutdown 则保持停止并返回不可用。其它语义级错误
  （坏输出、路径越界、远端 error）不杀进程，后续调用直接可用。
- 错误附带的 `stderr_tail` 是宿主 stderr 环最后 5 条非空行（每行已按 `max_stderr_line_bytes` 截断），
  `full_message()` 会追加这些行便于诊断；`stderr_lines(plugin_id)` 仍可查询完整有界环。
- 边界：宿主不加载 Rust 动态库、不执行节点参数里的命令、不连网络；插件本身是用户安装的 Node/其它进程，
  仍拥有当前用户的文件系统权限，路径校验保护清单入口与输出引用，不是操作系统沙箱。
- Node 插件发协议行请使用 LF-only 分帧（不要用会把 U+2028/U+2029 当换行的通用 readline）；仓库示例与
  `workflow-fixture` 均按字节 0x0a 切分。旧夹具脚本保留协议 1 兼容行为。


## 与 pi-gpui docs/PLUGINS.md 的已知差异（未做兼容的部分）

本 crate 的协议灵感来自 pi-gpui `docs/PLUGINS.md`（protocol 1）的命名，但只做了骨架：

- **只实现核心**：不渲染 UI、不实现 command 执行器 / 命令面板 / 设置页；没有实时视图、
  prompt.form、session links 的执行。`contributes.toolEvents`、`sessionLinks` 只解析保存，
  不产生行为；`contributes.settings` 只合成 SettingsSection，不持久化设置，也不发
  `settings.changed`。
- **只实现一小部分 app→plugin / plugin→app 方法**：完整文档的 `view.*`、`prompt.*`、
  `tool.start`、`settings.get/set`、`sessions.*`、`app.*`、`composer.*`、`status.*`、
  `notify` 等均未实现。宿主只发 `initialize`、`get_contributions` 和 action 路由方法；
  插件发来的未知 request 回 `method_not_found`。`permissions` 仅保存不检查。
- **envelope 多了 `type` 判别字段**（并可 `type:"error"`）：pi-gpui 的消息没有 `type`；
  我们解析时兼容无 `type` 的行，但宿主发出的 request 带 `type` 与 `id`。按文档写的 JS
  插件若只解构 `method/params` 仍能工作。`initialize` 的字段也略有差异（`app` 是字符串）。
- **校验更严**：pi-gpui 只要求 command id 前缀；我们对所有贡献 id 要求 `<plugin id>.` 前缀
  且同插件唯一。`run` 路径必须留在插件目录内（裸命令名仍按 PATH 查找）；pi-gpui 未要求。
- **多出来的贡献类型**（`sidebarItems`、`rightPanelTabs`、`settingsSections`、
  `composerActions`、`keybindings`、`statusItems`）是 Just Agent 的扩展 schema，非 pi-gpui
  文档内容：`SidebarItem` / `RightPanelTab` / `SettingsSection` / `ComposerAction` /
  `Keybinding` / `StatusItem` 在 pi-gpui 中不存在（文档把 panels/tabs 列为 planned）。
- **生命周期**：`activation: startup` 被解析但不生效（本票一律 lazy）；pi-gpui 无请求超时，
  我们的 timeout 是宿主扩展。`stop/reload`、`PluginState`、`HostEvent` 是我们的 API。
- **`toolViews[].id` / `piExtensions[].id`** 可选；缺失时派生稳定 id。`width/height` 缺省 0。
- 无 `contributes.commands[].icon` 的图标词表校验（pi-gpui 列了固定词表），只做字符串保存。

## 验证

```text
cargo fmt --manifest-path crates/just-plugin-host/Cargo.toml -- --check
cargo test --manifest-path crates/just-plugin-host/Cargo.toml
cargo clippy --manifest-path crates/just-plugin-host/Cargo.toml --all-targets -- -D warnings
git diff --name-only main...HEAD
```

测试分布：`tests/manifest_tests.rs`（发现/诊断/前缀/路径/协议策略）、`tests/registry_tests.rs`
（幂等/查找/路由/回调）、`tests/host_tests.rs`（lazy、事件、并发 id、异步句柄不阻塞、
超时、崩溃隔离、shutdown 回收、stderr 环、非协议 stdout、插件→宿主请求、协议版本拒绝、
超长外发请求/通知拒绝）、`tests/workflow_tests.rs`（workflowNodes 注册、参数默认值/中文诊断、
合法调用、同键幂等缓存/不同键执行/有界淘汰/并发同键在途合并、非数组 workflowNodes 容错、
语义/传输故障隔离、reload 后恢复、超长输出、stderr 截断、跨插件重名）与 `src/workflow.rs`、
`src/workflow_runtime.rs`、`src/host.rs` 单元测试。`examples/workflow-plugins/text-stats/selftest.mjs`
是可安装示例的独立 Node 离线自测。