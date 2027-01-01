# Hook 声明式一等、pi 扩展显式受信，运行时经回环桥接入

普通聊天、工作流 Agent 与子代理共用同一个纯 Rust 运行时基座。声明式 Codex 风格 Hooks（14 事件）由宿主 `just-hooks` 解析与执行；pi 生命周期事件与 10 个运行时工具经 `extensions/just-runtime` 扩展、通过带随机 token 与会话绑定的 127.0.0.1 回环 HTTP 桥（`/runtime/config`、`/runtime/event`、`/runtime/tool`、`/runtime/poll`）回到宿主。pi TS 扩展不再自动加载：启动参数显式 `--no-extensions`，只把已受信且启用的扩展以 `-e <abs>` 传入；信任绑定内容哈希，定义或文件内容变化即回到待审查。

**Considered Options**: 把 hooks 逻辑写进 pi 扩展或 shell 脚本（难以保证信任审查、超时与跨会话治理）；继续让 pi 自动发现 `~/.pi` 扩展（升级后会静默执行未受信代码）；为聊天、工作流、子代理分别装配运行时（三者参数漂移，flow overlay 易覆盖 base）。

**Consequences**: `ConversationRuntimeOptions` 分 base/overlay 两层，flow 只改 overlay；pwsh7 缺失时 Windows 发送前即阻止，且不会回退 PowerShell 5.1/Git Bash。Judge/polish 不走 runtime provider。信任与启停状态只写 SQLite `app_settings`（`hooks.state.<key>`、`extensions.state.<id>`、`just-agent.runtime.extensions_migrated`、`settings.shell.pwsh7_path`），不写 `~/.pi` 或 hooks.json。子代理工具与时间线工具的处理器由后续工单在 `RuntimeToolRegistry` 合并；01 仅提供注册表、桥与测试桩。
