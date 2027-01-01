# just-flow-tools（JA-18 pi 扩展）

这是一个**原生 pi 扩展**（没有 npm 依赖、没有构建步骤），由 `just-session` 通过
`ConversationRuntimeOptions.extensions` 以 `-e <path>` 只注入给工作流绑定的对话。
它让真实 pi 会话在**不修改工作流图、不读取模型密钥、不直接给其他角色发消息**的前提下：

1. 在每个 Agent 回合读取该回合的隐藏 Loader 上下文；
2. 只暴露引擎当前绑定的 `flow_dispatch_*` 分发工具；
3. 按当前回合引用动态注册/收回 MCP 服务器；
4. 所有分发调用只交给宿主桥接（再由宿主交给引擎），由引擎决定是否接受/提交。

## 实际使用的 pi 1.12 机制

依据已安装的 pi 1.12（`@earendil-works/pi-coding-agent`）docs/extensions.md、docs/rpc*.md：

| 机制 | 用法 |
|---|---|
| 默认导出工厂 | `export default function (pi) { ... }`，pi 加载扩展时传入 `ExtensionAPI` |
| `pi.on("session_start", handler)` | 读取一次当前回合配置，提前注册工具/MCP（不注入隐藏正文） |
| `pi.on("before_agent_start", handler)` | 读当前回合配置；返回 `{ message: { customType: "just-agent-flow-context", content, display: false } }` 作为**隐藏自定义消息**，不冒充用户气泡 |
| `pi.registerTool(def)` | 为本回合的每个 `tool_name` 动态注册分发工具；`defaultActive: false` 后由 `setActiveTools` 精确控制暴露面 |
| `pi.getActiveTools() / setActiveTools(names)` | 每回合从当前活动工具列表中移除旧 `flow_dispatch_*`，只加入本次绑定；没有绑定时全部移除 |
| `pi.registerMcpServer(name, config) / unregisterMcpServer(name)` | 按本回合引用的有效 overlay MCP 配置动态注册/收回；schema 不写入隐藏正文 |
| 工具 `execute(toolCallId, params, signal, onUpdate, ctx)` | 调本地桥接 `/flow/dispatch`，返回 `{content, details, isError?}`；模型根据结构化错误在同一回合修正 |

没有使用 pi 的 session tree / fork / 压缩 API；不把 pi 会话历史当作工作流持久化真源。

## 注入方式与所有环境变量

`just-flow-bridge` 只对绑定工作流的对话设置：

```text
ConversationRuntimeOptions {
  extensions: [".../extensions/just-flow-tools/index.js"],
  env: [
    JUST_FLOW_BRIDGE_URL=http://127.0.0.1:<随机端口>,
    JUST_FLOW_TOKEN=<每次桥接进程随机生成的 64 位十六进制不透明能力令牌>,
    JUST_FLOW_CONVERSATION_ID=<当前对话 id>,
    JUST_FLOW_TIMEOUT_MS=<扩展 HTTP 超时，默认 15000>,
  ],
  extra_args: ["--no-skills", "--skill", "<已启用技能入口>", ...],
}
```

- 普通聊天对话没有这些选项，不加载该扩展，也不带 `JUST_FLOW_*` 环境变量。
- `env` 由 just-session 追加到 `PiConfig.env`（基础配置之后）；同名键启动子进程时以追加值为准，
  会覆盖基础配置/继承环境中的同名变量（因此 JA-23 清理后普通发送不再带这些 flow 变量）。
- `JUST_FLOW_TOKEN` 只是**回环能力令牌**，不是模型 API key；扩展不读取任何 provider key / auth 文件。
- 扩展不自行写配置或图文件；它只向 `127.0.0.1` 上的本地桥发 HTTP 请求。
- 工作流会话默认带 `--no-skills`，仅将当前回合通过 just-catalog 有效 overlay 验证的技能路径以 `--skill` 加入。

## IPC 协议（版本 1，JSON over HTTP/1.1，仅回环）

请求头（两个 POST 端点都必须）：

```text
Content-Type: application/json
X-Just-Flow-Token: <JUST_FLOW_TOKEN>
X-Just-Flow-Conversation: <JUST_FLOW_CONVERSATION_ID>
```

请求体公共字段：`{"protocol":1,"conversation_id":"...", ...}`。
桥接只监听 `127.0.0.1` 的随机端口，不对外网开放；头部/正文有大小上限（64 KiB / 4 MiB）。

### `POST /flow/turn-context`

请求：`{"protocol":1,"conversation_id":"...","reason":"session_start"|"before_agent_start","prompt?":"..."}`

响应（无活动回合也成功返回空配置）：

```json
{
  "ok": true,
  "data": {
    "hidden_context_text": "## 隐藏上下文...",
    "hidden_context_digest": "<sha256 hex>",
    "dispatch_tools": [
      {
        "dispatch_node_id": "dispatch",
        "tool_name": "flow_dispatch_dispatch",
        "targets": ["研究员", "写作者"],
        "description": "..."
      }
    ],
    "mcp_servers": [
      { "name": "workflow-docs", "config": { "type": "stdio", "command": "node", "args": ["..."], "env": {} } }
    ]
  }
}
```

无效令牌/会话不匹配/协议错误返回非 2xx 的 `{"ok":false,"error":{"code","message"}}`。

### `POST /flow/dispatch`

请求：

```json
{
  "protocol": 1,
  "conversation_id": "...",
  "tool_name": "flow_dispatch_dispatch",
  "tool_call_id": "call-...",
  "request_id": "just-flow-dispatch-1:call-...",
  "params": { "target_name": "研究员", "prompt": "请处理..." }
}
```

成功（已交给引擎且被接受）：

```json
{ "ok": true, "data": {
  "dispatch_node_id": "dispatch",
  "accepted_target": "研究员",
  "remaining_targets": ["写作者"],
  "complete": false
}}
```

语义/校验失败（仍以 HTTP 200 返回 JSON，便于工具把错误交给模型纠正）：

```json
{ "ok": false,
  "error": { "code": "invalid_input", "message": "..." },
  "errors": [ { "code": "invalid_input", "message": "..." } ]
}
```

- 未知目标、重复填槽、空提示词由 **引擎** 返回 `invalid_input` / `conflict`，工具以 `isError: true` 返回，模型可在同一回合修正。
- 没有活动回合、没有该工具绑定、回合已结束或令牌/会话不匹配时明确失败，**不会**退化成“发送消息给角色”或假装成功。
- `target_name` / `prompt` 在参数 schema 中故意保持普通字符串（不设 `enum`/`minLength`），让引擎负责可纠正的语义错误；`additionalProperties: false` 仍限制参数形状。

## 工具暴露规则

- 工具名必须匹配 `flow_dispatch_<dispatch_node_id>`；绑定名不符合前缀会 `invalid_binding`。
- 没有 `dispatch_tools` 的回合（例如没有 Dispatch 节点的普通会话/角色）：**不新注册**任何
  `flow_dispatch_*`，也不把它们加入活动工具集合。此前回合已注册的旧 flow 工具定义保留在 pi 中，
  仅通过 `setActiveTools` 从活动集合移除（保持 `defaultActive:false` 非活动）；本扩展不调用
  “取消注册”工具接口（pi 扩展 API 只暴露 `registerTool` / `setActiveTools` 控制暴露面）。
- 从活动工具列表中移除只属于本扩展的旧 flow 工具；其它内置/权限工具保持不变。
- `registerMcpServer` / `unregisterMcpServer` / `setActiveTools` 缺少时抛出 `extension_api`/`mcp_unavailable`，并走 fail-closed，不静默忽略。
- 隐藏上下文为空（例如中断后的“继续”回合）时，`before_agent_start` 不返回隐藏消息。

## Fail-closed 与错误

- `before_agent_start` 取不到 turn-context、返回非法 JSON、绑定名非法、缺少必要 pi API 或注册 MCP 失败：调用 `ctx.ui.notify(..., "error")`（best effort）、`ctx.abort()` 并抛出 `FlowBridgeError`。不会把“无法注入”的回合伪装成正常完成。
- `session_start` 读取失败只通知错误并记录，随后下一次 `before_agent_start` 会再次尝试并 fail-closed。
- 分发工具调用失败返回结构化 `isError` 工具结果，不中止回合（让模型纠正）。

## 安全边界

- 只连接 `JUST_FLOW_BRIDGE_URL`；测试与桥接实现均为 `http://127.0.0.1:<port>` 回环，无外网调用、无模型调用。
- 不读取/记录模型 API key；不写 workflow 图文件或数据库；不直接向目标角色的 pi 会话发消息。
- 不越过引擎做目标校验：只把工具调用原样提交给桥接，只有引擎 `submit_dispatch_call` 接受才算成功。
- 工具结果只来自宿主回执；隐藏上下文来自宿主（just-catalog overlay 验证后的 Loader 文本/技能全文，MCP 配置只用于注册，不写入隐藏文本）。
- 令牌只经当前对话 pi 子进程环境变量传递，不落盘；`test.mjs` 的假 pi/HTTP 服务全部绑定回环临时端口。

## 自测

```bash
node extensions/just-flow-tools/test.mjs
```

实际输出：

```text
just-flow-tools self-test passed: 12 bridge requests verified
```

覆盖（fake pi API + 真实 Node HTTP 假桥，无 npm 依赖）：

1. 无 bindings 会话：不新注册/不激活 flow 工具，不注册 MCP；
2. 隐藏上下文：`customType: "just-agent-flow-context"`、`display: false`；
3. 有 bindings：动态注册 `flow_dispatch_dispatch`、`defaultActive:false` 并加入活动工具，只注册本回合 MCP `docs`；
4. dispatch 未知目标/空提示词：宿主拒绝转为 `isError` 结构化 JSON，内容可供模型纠正；
5. dispatch 成功：返回 `remaining_targets`/`complete` 回执；
6. 清空 bindings：flow 工具仅从活动集合移除（已注册定义保持非活动，不取消注册）并 `unregisterMcpServer`；
7. 错误 token：拒绝并 `ctx.abort()`；
8. 缺 `setActiveTools`（有/旧 bindings）：fail-closed；
9. 缺 `registerMcpServer`：fail-closed；
10. 未配置 bridge env：fail-closed。

真正的 pi 进程集成由 `just-flow-bridge` 的 Rust 测试用 `fixtures/workflow/fake-pi.mjs` 驱动真实引擎验证；fake pi 模拟了上述扩展的 IPC 请求与工具回执协议（不会执行本 JS 文件），本文件的 Node 自测直接验证扩展本身。

## 与参考实现的关系（取舍）

- 采用 pi 原生 `registerTool` + `setActiveTools` 与隐藏 custom message（见仓库已安装 pi 1.12 的 docs/extensions.md、docs/rpc-extension-ui.md），不另造“模型工具协议”。
- 没有会议记录/会话分支/历史压缩逻辑；会话历史与恢复由 just-session 负责。
- 本扩展只做薄适配层：业务规则（目标固定名单、一次性提交、重复/未知目标校验、轮次上限）全部留在 just-flow-engine；技能/MCP 生效判定留在 just-catalog。
