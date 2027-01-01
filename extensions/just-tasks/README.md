# just-tasks（pi 扩展，已废弃，合并后停用）

> **废弃说明（JA-32 / 工单 04）**：任务规划已迁移到模型驱动的任务时间线（`timeline_tree` / `timeline_tasks` / `timeline_pull` / `timeline_read` / `timeline_reply`）。**本分支（04）只有 polish/judge 一次性会话带 `--no-extensions`；普通会话主路径在本分支没有该 base 参数，也未在本分支禁用本目录的加载。** 普通会话的 `--no-extensions` base 参数与 `just-tasks` 停用由 01 的 runtime base 在其分支实现，**在 01 合并后保证**；合并后必须验证普通会话不再加载本目录、旧 `just_task_*` 不再暴露给模型（列为集成验收项）。本目录文件与历史 `test.mjs` 仅作为旧桥兼容参考保留，请勿在新会话或配置中启用。

Just Agent 的 pi 扩展（历史实现）：注册模型可调用的任务工具，并把每次调用以 JSON 发给本机任务桥。只依赖 pi 文档化的 `ExtensionAPI.registerTool()`；不依赖 DSH 私有 API、不直接访问 SQLite，也不调用模型或网络远程服务。

## 文件

- `package.json`：本地 pi 包清单（`"pi": { "extensions": ["./index.js"] }`，ESM）。
- `index.js`：扩展入口、三个工具的 JSON Schema，以及可注入的 HTTP 桥客户端。
- `test.mjs`：假 HTTP 桥自测（Node 内置 `node:http` + `fetch`，无需 npm 依赖）。

## 加载（历史方式，已不再推荐）

把本目录加入 pi 的扩展路径（`pi -e <repo>/extensions/just-tasks/index.js` 或 `pi -e <repo>/extensions/just-tasks`，也可在 pi settings 的 `packages`/`extensions` 中指向该目录）。加载时只调用 `registerJustTasks()` 注册工具，不建立连接；连接只在工具执行时发起。

## 环境变量与注入

| 名称 | 默认 | 说明 |
|---|---|---|
| `JUST_TASKS_BRIDGE_URL` | 无（未设置时工具返回 `not_configured`） | 本地桥的**完整** HTTP(S) 端点，例如 `http://127.0.0.1:43127/just/tasks`；建议只用回环地址 |
| `JUST_TASKS_BRIDGE_TIMEOUT_MS` | `5000` | 单次 HTTP 调用超时毫秒数 |
| `JUST_CONVERSATION_ID` | 无（`null`） | 当前对话 id；作为请求的 `context.conversation_id`，不覆盖模型显式传入的 `params.conversation_id` |

代码注入：`registerJustTasks(pi, { bridge, env, conversationId, timeoutMs, fetchImpl })`（`bridge: (request, { signal }) => Promise<data>`；也可用 `createHttpBridge({ url, timeoutMs, fetchImpl })`）。`default export` 接受可选的第二参数并转发。

## 注册的工具

| 工具名 | 说明（摘要） | 参数（JSON Schema 见 `node extensions/just-tasks/test.mjs` 输出） |
|---|---|---|
| `just_task_create` | 新建任务；`required: ["title"]` | `title`、`conversation_id?`、`parent_id?`、`status?`（`pending|in_progress|blocked|done`）、`done?`、`total?`、`note?`、`details?` |
| `just_task_update` | 局部更新；`required: ["id"]` | `id`、`title?`、`status?`、`done?`、`total?`、`note?`、`details?`、`parent_id?`（`null` 移为根任务，省略不变） |
| `just_task_list` | 列表；可全部或按对话/状态筛选 | `conversation_id?`、`include_all?`、`status?` |

所有工具 `executionMode: "sequential"`；每个工具返回 pi 工具结果 `{ content: [{type:"text", text: JSON.stringify(envelope)}], details: envelope, isError? }`。

## 本地 HTTP 桥协议（protocol = 1）

### 请求

工具每次调用发送一次：`POST <JUST_TASKS_BRIDGE_URL>`，`Content-Type: application/json`，请求体：

```json
{
  "protocol": 1,
  "request_id": "just-tasks-1:call-abc",
  "tool": "just_task_create",
  "params": { "title": "实现时间线", "status": "in_progress", "done": 1, "total": 2 },
  "context": { "conversation_id": "conv-123", "cwd": "D:/work/demo" }
}
```

- `params` 是模型工具参数的原始对象（`just_task_list` 可为 `{}`）；字段约束以工具 JSON Schema 为准。
- `context.conversation_id` 是环境默认会话（`JUST_CONVERSATION_ID` 或注入值），可能为 `null`；桥在 `just_task_create` 缺少 `params.conversation_id` 时可用它补全。
- `context.cwd` 来自 pi 的 `ctx.cwd`，不可用时为 `null`。
- `request_id` 每次调用唯一（含 `toolCallId`）；桥可用于日志/幂等。

### 响应

成功（HTTP 2xx）：

```json
{ "ok": true, "data": { "id": "task-...", "title": "实现时间线" } }
```

失败（HTTP 2xx 或 4xx/5xx 均可）：

```json
{ "ok": false, "error": { "code": "invalid_input", "message": "任务父子关系不能成环" } }
```

- 客户端成功时把 `data` 作为工具结果的 `details.data`，并返回 `{ ok:true, tool, data }` 文本 JSON。
- HTTP 非 2xx 或 `ok !== true` 时：工具返回 `isError: true`，`content` 是 `{ ok:false, tool, error:{ code, message } }` 的 JSON；可纠正错误会回到模型。
- 超时 -> `error.code = "timeout"`；pi 取消信号 -> `"cancelled"`；连接或读取响应失败 -> `"network"`；未配端点 -> `"not_configured"`；非法响应 -> `"invalid_response"` 或 `"http_<status>"`。`fetch` 与 `response.text()` 共用同一错误分类：响应体读取期间超时/取消也会得到中文的 `timeout`/`cancelled`，不会漏成 unknown 英文 DOMException。
- 桥应把工具映射到 `just-workbench` 的 `TaskService`：create → `TaskService::create(NewTask...)`；update → `TaskService::update(id, TaskPatch...)`（`parent_id: null` → `ParentChange::Clear`，省略 → `Keep`，字符串 → `Set`）；list → `TaskService::list` / `list_all` 并应用 `status` 过滤。`TaskService` 返回的 `ServiceError` 可直接用 `code()` 与中文 `message` 填进错误信封（例如 `invalid_input` / `not_found`）。
- 该桥由宿主/后续票实现；本扩展不创建 HTTP 服务、不写数据库。`fixtures/workbench/` 的 JSON 可作为桥返回数据的形状参考。

## 自测

```powershell
node extensions/just-tasks/test.mjs
```

自测启动一个只监听 `127.0.0.1` 临时端口的假 HTTP 桥，验证：注册的三个工具与参数 schema（同时打印完整 JSON Schema）、create/update/list 请求 JSON 与 `conversation_id`/`cwd` 上下文、`details` 与文本同构、`ok:false` 错误转为 `isError`、无端点时的 `not_configured`，以及超时/取消（包括响应体读取阶段）、非 2xx、非法 JSON 分支。退出码 0 表示通过。
