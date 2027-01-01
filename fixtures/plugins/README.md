# fixtures/plugins — 测试夹具

- `echo/`：node 写的 protocol=1 回显插件（echo、get_contributions、emit、notify、stderr、garbage、ask_host）。
- `slow/`：`slow` 方法 30 秒后才回复，用来触发请求超时。
- `crash/`：`crash` 方法立即以 code 7 退出，用来测崩溃隔离。
- `invalid-manifest/`：坏 JSON 的 plugin.json。
- `protocol-v2/`：protocol=2，默认协议策略下应被拒绝。
- `bad-id-prefix/`：贡献 id 没有 `<plugin_id>.` 前缀。
- `path-escape/`：run 的可执行路径用 `../` 逃出插件目录。
- `path-escape-arg/`：run[1] 脚本参数用 `../` 逃出插件目录。
- `workflow-fixture/`：JA-17 的工作流节点协议夹具（LF-only JSONL）。
  - `workflow-fixture.echo`：合法回显节点，回显参数、输入、幂等键与轮次，发送 `workflow.progress` 通知；可选 `delayMs` 用于并发同键在途测试。
  - `workflow-fixture.custom-entry`：通过 `entry.method = "fixture.customEntry"` 调用，用于验证非默认入口。
  - `workflow-fixture.fault`：按 `mode` 产生 `ok`、`bad-output`（缺输出）、`bad-type`（类型不符）、
    `bad-json`（非协议 stdout 行后给响应）、`bad-json-hang`（非协议 stdout 行后不回复）、`crash`（退出码 7）、`timeout`（不回复）、`error`（JSONL error 响应）、
    `path-escape`（附件路径 `../outside.txt`）、`stderr`（按 size 写超长 stderr）、`oversized`（超大输出行）。
- `workflow-invalid/`：合法插件清单内混有一个合法节点 `workflow-invalid.ok` 与若干坏节点（错误前缀、
  重复 type id、重复/保留端口、context 数据类型、坏 schema、坏 entry、未知字段/形状），用于验证逐项诊断与
  合法兄弟项仍注册。

这些目录同时是 `discover_plugins` 的输入：有效插件是 `crash`、`echo`、`slow`、`workflow-fixture`、
`workflow-invalid`；其余目录产生清单级诊断而不崩溃。`workflow-invalid` 还会在 catalog.diagnostics 中
产生逐项 workflowNodes 诊断。

可安装示例在仓库 `examples/workflow-plugins/text-stats/`，不放进夹具目录，避免改变测试夹具的插件列表。