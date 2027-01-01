#!/usr/bin/env node
// Offline self-test for just-runtime extension: fake loopback bridge + fake pi API.
import http from "node:http";
import assert from "node:assert/strict";
import justRuntimeExtension, {
  createRuntimeBridgeClient,
  registerJustRuntime,
  RUNTIME_TOOL_NAMES,
  RUNTIME_CONTEXT_CUSTOM_TYPE,
  STOP_HOOK_CUSTOM_TYPE,
} from "./index.js";

const TOKEN = "test-runtime-token";
const CONVERSATION = "conv-runtime-1";
const requests = [];
let nextConfig = null;
let nextEvent = null;
let nextTool = null;
let pollResponses = [];

function readBody(req) {
  return new Promise((resolve, reject) => {
    let raw = "";
    req.setEncoding("utf8");
    req.on("data", (chunk) => { raw += chunk; });
    req.on("end", () => resolve(raw));
    req.on("error", reject);
  });
}

function json(res, status, value) {
  const body = JSON.stringify(value);
  res.writeHead(status, { "content-type": "application/json", "content-length": Buffer.byteLength(body) });
  res.end(body);
}

const server = http.createServer(async (req, res) => {
  const token = req.headers["x-just-runtime-token"];
  const conversation = req.headers["x-just-runtime-conversation"];
  const body = JSON.parse((await readBody(req)) || "{}");
  requests.push({ route: req.url, token, conversation, body });
  if (token !== TOKEN || conversation !== CONVERSATION) {
    json(res, 403, { ok: false, error: { code: "permission_denied", message: "bad token or conversation" } });
    return;
  }
  if (req.url === "/runtime/config") {
    json(res, 200, { ok: true, data: nextConfig ?? {
      tools: { subagent: true, timeline: false, list_agents: true, send_message: true, wait_agent: true, interrupt_agent: false },
      guidance: { timeline_planning: "计划指引", subagent: "子代理指引" },
      pending_context: ["隐藏上下文A"],
      mcp_servers: [{ name: "docs", config: { command: "node", args: ["server.js"] } }],
      skill_commands: [{ name: "demo", description: "示例", model_invocable: true }],
      max_depth: 1, depth: 0, enabled: true,
    } });
    return;
  }
  if (req.url === "/runtime/event") {
    json(res, 200, { ok: true, data: nextEvent ?? { action: "continue" } });
    return;
  }
  if (req.url === "/runtime/tool") {
    if (nextTool) { nextTool(res, body); return; }
    json(res, 200, { ok: true, data: { echo: body.tool, params: body.params } });
    return;
  }
  if (req.url === "/runtime/poll") {
    const next = pollResponses.shift() ?? { notifications: [] };
    if (next === "hold") {
      setTimeout(() => json(res, 200, { ok: true, data: { notifications: [] } }), 200);
      return;
    }
    json(res, 200, { ok: true, data: next });
    return;
  }
  json(res, 404, { ok: false, error: { code: "not_found", message: "unknown route" } });
});

await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const bridgeUrl = "http://127.0.0.1:" + server.address().port;

function createFakePi() {
  const tools = new Map();
  const active = [];
  const mcp = new Map();
  const handlers = new Map();
  const sent = [];
  const notifications = [];
  const ctx = {
    ui: { notify(message, level) { notifications.push({ message, level }); } },
    model: { id: "demo-model" },
  };
  const pi = {
    registerTool(definition) { tools.set(definition.name, definition); if (definition.defaultActive !== false) active.push(definition.name); },
    getActiveTools() { return [...active]; },
    setActiveTools(names) { active.length = 0; active.push(...names); },
    getAllTools() { return [...tools.values()]; },
    registerMcpServer(name, config) { mcp.set(name, config); },
    unregisterMcpServer(name) { mcp.delete(name); },
    on(event, handler) { handlers.set(event, [...(handlers.get(event) ?? []), handler]); },
    sendMessage(message, options) { sent.push({ message, options }); },
  };
  async function emit(event, payload) {
    let result;
    for (const handler of handlers.get(event) ?? []) {
      const value = await handler(payload, ctx);
      if (value !== undefined) result = value;
    }
    return result;
  }
  // Register each extension instance separately (pi has one handler list per extension).
  return { pi, tools, active, mcp, handlers, sent, notifications, ctx, emit, clone() {
    const clone = createFakePi();
    clone.tools.clear();
    clone.active.push(...active);
    clone.mcp.clear();
    for (const [name, value] of mcp) clone.mcp.set(name, value);
    clone.handlers.clear();
    for (const [name, list] of handlers) clone.handlers.set(name, [...list]);
    clone.ctx = ctx;
    clone.emit = emit;
    return clone;
  } };
}

// 1. Factory does no IO (all routes empty before any event).
{
  const fake = createFakePi();
  const runtime = justRuntimeExtension(fake.pi, { bridgeUrl, token: TOKEN, conversationId: CONVERSATION, fetchImpl: async () => { throw new Error("no IO in factory"); } });
  assert.equal(requests.length, 0);
  assert.equal(fake.tools.size, 10);
  for (const name of RUNTIME_TOOL_NAMES) {
    assert.equal(fake.tools.get(name).defaultActive, false);
    assert.equal(fake.active.includes(name), false);
  }
  assert.ok(runtime.state);
}

// 2. Coexistence with just-flow-tools active tools + config toggles + MCP registration.
{
  const fake = createFakePi();
  fake.active.push("read", "powershell", "flow_dispatch_dispatch");
  const runtime = registerJustRuntime(fake.pi, { bridgeUrl, token: TOKEN, conversationId: CONVERSATION });
  const start = await fake.emit("session_start", { reason: "startup" });
  assert.equal(start, undefined);
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.deepEqual(fake.active, ["read", "powershell", "flow_dispatch_dispatch", "subagent", "list_agents", "send_message", "wait_agent"]);
  assert.equal(fake.mcp.has("docs"), true);
  assert.equal(fake.mcp.get("docs").command, "node");
  assert.equal(requests[0].route, "/runtime/event");
  assert.equal(requests[0].body.event, "SessionStart");
  assert.equal(requests[0].body.payload.source, "startup");
  // before_agent_start injects hidden pending context + guidance.
  const before = await fake.emit("before_agent_start", { prompt: "hi", systemPrompt: "BASE", messageType: "user" });
  assert.equal(before.message.customType, RUNTIME_CONTEXT_CUSTOM_TYPE);
  assert.equal(before.message.display, false);
  assert.ok(before.message.content.includes("隐藏上下文A"));
  assert.ok(before.systemPrompt.includes("BASE"));
  assert.ok(before.systemPrompt.includes("计划指引"));
  assert.ok(before.systemPrompt.includes("子代理指引"));
  const configRequest = requests.filter((item) => item.route === "/runtime/config").at(-1);
  assert.equal(configRequest.body.consume_pending_context, true);
  // Disable all tools and remove MCP on next config.
  nextConfig = {
    tools: {}, guidance: {}, pending_context: [], mcp_servers: [], skill_commands: [], max_depth: 1, depth: 0, enabled: false,
  };
  await fake.emit("before_agent_start", { prompt: "hi", systemPrompt: "BASE" });
  assert.deepEqual(fake.active, ["read", "powershell", "flow_dispatch_dispatch"]);
  assert.equal(fake.mcp.has("docs"), false);
  nextConfig = null;
  await runtime.state.client.poll({ wait_ms: 0 });
  await fake.emit("session_shutdown", { reason: "quit" });
}

// 3. Tools proxy to host and return errors as isError.
{
  const fake = createFakePi();
  registerJustRuntime(fake.pi, { bridgeUrl, token: TOKEN, conversationId: CONVERSATION });
  const ok = await fake.tools.get("subagent").execute("call-1", { description: "做任务", prompt: "开始" });
  assert.equal(ok.isError, undefined);
  const parsed = JSON.parse(ok.content[0].text);
  assert.equal(parsed.ok, true);
  assert.equal(parsed.data.echo, "subagent");
  const toolRequest = requests.filter((item) => item.route === "/runtime/tool").at(-1);
  assert.equal(toolRequest.body.tool, "subagent");
  assert.equal(toolRequest.body.tool_call_id, "call-1");
  assert.equal(toolRequest.body.params.description, "做任务");
  nextTool = (res) => json(res, 400, { ok: false, error: { code: "not_allowed", message: "子代理不可用" } });
  const failed = await fake.tools.get("subagent").execute("call-2", { description: "做任务", prompt: "开始" });
  assert.equal(failed.isError, true);
  assert.equal(JSON.parse(failed.content[0].text).error.code, "not_allowed");
  nextTool = null;
  await fake.emit("session_shutdown", { reason: "quit" });
}

// 4. Event decisions: UserPromptSubmit transform/handled, PostToolUse replace/append, Stop continue, PreCompact cancel, Interrupt.
{
  const fake = createFakePi();
  registerJustRuntime(fake.pi, { bridgeUrl, token: TOKEN, conversationId: CONVERSATION });
  nextEvent = { action: "transform", text: "改写后" };
  let result = await fake.emit("input", { text: "原文", source: "interactive" });
  assert.deepEqual(result, { action: "transform", text: "改写后" });
  nextEvent = { action: "handled", reason: "被 Hook 阻止" };
  result = await fake.emit("input", { text: "原文", source: "interactive" });
  assert.deepEqual(result, { action: "handled" });
  assert.ok(fake.notifications.some((item) => item.message.includes("被 Hook 阻止")));
  nextEvent = { block: true, reason: "结果已替换" };
  result = await fake.emit("tool_result", { toolName: "powershell", toolCallId: "t1", input: { command: "ls" }, content: [{ type: "text", text: "old" }], isError: false });
  assert.equal(result.isError, true);
  assert.equal(result.content[0].text, "结果已替换");
  nextEvent = { additional_context: "追加说明" };
  result = await fake.emit("tool_result", { toolName: "read", toolCallId: "t2", input: {}, content: [{ type: "text", text: "ok" }], isError: false });
  assert.equal(result.isError, undefined);
  assert.equal(result.content[0].text, "ok");
  assert.equal(result.content[1].text, "\n\n追加说明");
  nextEvent = { block: true, reason: "继续一轮" };
  result = await fake.emit("agent_before_settle", { entries: [] });
  assert.equal(result.continue, true);
  assert.equal(result.entries.at(-1).type, "custom_message");
  assert.equal(result.entries.at(-1).customType, STOP_HOOK_CUSTOM_TYPE);
  assert.equal(result.entries.at(-1).display, true);
  assert.equal(result.entries.at(-1).content, "继续一轮");
  // stop_hook_active prevents a second continue
  result = await fake.emit("agent_before_settle", { entries: [] });
  assert.equal(result, undefined);
  const stopRequests = requests.filter((item) => item.route === "/runtime/event" && item.body.event === "Stop");
  assert.equal(stopRequests.at(-1).body.payload.stop_hook_active, true);
  nextEvent = { cancel: true };
  result = await fake.emit("session_before_compact", { reason: "manual" });
  assert.deepEqual(result, { cancel: true });
  await fake.emit("agent_settled", { aborted: true });
  const interrupt = requests.filter((item) => item.route === "/runtime/event" && item.body.event === "Interrupt");
  assert.equal(interrupt.length, 1);
  // B2: pi 1.12 AssistantMessage.content is an array of blocks; only text blocks count for last_assistant_message.
  nextEvent = { action: "continue" };
  await fake.emit("agent_before_settle", {
    entries: [
      { type: "message", message: { role: "assistant", content: [
        { type: "thinking", thinking: "内部思考" },
        { type: "text", text: "第一段" },
        { type: "toolCall", id: "call-1", name: "read", arguments: {} },
        { type: "text", text: "第二段" },
      ] } },
    ],
  });
  const arrayStop = requests.filter((item) => item.route === "/runtime/event" && item.body.event === "Stop").at(-1);
  assert.equal(arrayStop.body.payload.last_assistant_message, "第一段第二段");
  // Legacy string content remains supported.
  await fake.emit("agent_before_settle", {
    entries: [{ type: "message", message: { role: "assistant", content: "旧字符串内容" } }],
  });
  const stringStop = requests.filter((item) => item.route === "/runtime/event" && item.body.event === "Stop").at(-1);
  assert.equal(stringStop.body.payload.last_assistant_message, "旧字符串内容");
  nextEvent = null;
  await fake.emit("session_shutdown", { reason: "quit" });
}

// 5. Poll notifications: subagent completion injection + hook_context injection once + shutdown stops polling.
{
  const fake = createFakePi();
  pollResponses = [
    { notifications: [
      { id: "n1", kind: "subagent_completion", name: "worker-1", result_text: "子代理结果" },
      { id: "n2", kind: "hook_context", text: "hook context: 来自异步 hook" },
    ] },
    "hold",
  ];
  const runtime = registerJustRuntime(fake.pi, { bridgeUrl, token: TOKEN, conversationId: CONVERSATION });
  await fake.emit("session_start", { reason: "startup" });
  await new Promise((resolve) => setTimeout(resolve, 150));
  const completion = fake.sent.find((item) => item.message.customType === "just-agent-subagent-completion");
  assert.ok(completion);
  assert.equal(completion.options.deliverAs, "followUp");
  assert.equal(completion.options.triggerTurn, true);
  assert.equal(completion.message.display, true);
  assert.ok(completion.message.content.startsWith("Background subagent worker-1 finished and will do no further work unless you send it more."));
  assert.ok(completion.message.content.includes("子代理结果"));
  const hookContext = fake.sent.find((item) => item.message.customType === "just-hook-context");
  assert.ok(hookContext);
  assert.equal(hookContext.options.triggerTurn, false);
  assert.equal(fake.sent.filter((item) => item.message.customType === "just-hook-context").length, 1);
  assert.equal(runtime.state.localPendingContext.length, 0);
  const beforeAfterNotice = await fake.emit("before_agent_start", { prompt: "after", systemPrompt: "BASE" });
  assert.equal(String(beforeAfterNotice?.message?.content ?? "").includes("来自异步 hook"), false);
  await fake.emit("session_shutdown", { reason: "quit" });
  assert.equal(runtime.state.shuttingDown, true);
  assert.equal(runtime.state.pollAbort, null);
}

// 6. Client rejects bad token/conversation and non-JSON response.
{
  const bad = createRuntimeBridgeClient({ bridgeUrl, token: "wrong", conversationId: CONVERSATION });
  await assert.rejects(() => bad.config({}), (error) => error.code === "permission_denied");
  const wrongConv = createRuntimeBridgeClient({ bridgeUrl, token: TOKEN, conversationId: "other" });
  await assert.rejects(() => wrongConv.config({}), (error) => error.code === "permission_denied");
  const garbage = createRuntimeBridgeClient({
    bridgeUrl, token: TOKEN, conversationId: CONVERSATION,
    fetchImpl: async () => ({ ok: true, text: async () => "not-json", status: 200 }),
  });
  await assert.rejects(() => garbage.config({}), (error) => error.code === "invalid_response");
}

// 7. Timeline maintenance reminder fires after 24 iterations without timeline_tasks; tool_call resets.
{
  const fake = createFakePi();
  const runtime = registerJustRuntime(fake.pi, { bridgeUrl, token: TOKEN, conversationId: CONVERSATION });
  nextConfig = {
    tools: { subagent: true, timeline: true, list_agents: true, send_message: true, wait_agent: true, interrupt_agent: false },
    guidance: { timeline_planning: "计划指引" }, pending_context: [], mcp_servers: [], skill_commands: [],
    max_depth: 1, depth: 0, enabled: true,
  };
  for (let index = 1; index <= 23; index += 1) {
    const before = await fake.emit("before_agent_start", { prompt: "p" + index, systemPrompt: "BASE" });
    assert.equal(String(before?.systemPrompt ?? "").includes("时间线维护提醒"), false, "no reminder before 24 iterations");
  }
  const due = await fake.emit("before_agent_start", { prompt: "p24", systemPrompt: "BASE" });
  assert.ok(due.systemPrompt.includes("时间线维护提醒"));
  assert.ok(due.systemPrompt.includes("timeline_tasks"));
  assert.equal(runtime.state.timelineMaintenanceReminders, 1);
  assert.equal(runtime.state.iterationsWithoutTimelineTasks, 0);
  const afterReminder = await fake.emit("before_agent_start", { prompt: "p25", systemPrompt: "BASE" });
  assert.equal(afterReminder.systemPrompt.includes("时间线维护提醒"), false);
  assert.equal(runtime.state.iterationsWithoutTimelineTasks, 1);
  // A timeline_tasks tool call resets the counter before the next 24-iteration window.
  await fake.emit("tool_call", { toolName: "timeline_tasks", toolCallId: "call-tl" });
  assert.equal(runtime.state.iterationsWithoutTimelineTasks, 0);
  for (let index = 1; index <= 23; index += 1) {
    const before = await fake.emit("before_agent_start", { prompt: "q" + index, systemPrompt: "BASE" });
    assert.equal(String(before?.systemPrompt ?? "").includes("时间线维护提醒"), false);
  }
  const dueAgain = await fake.emit("before_agent_start", { prompt: "q24", systemPrompt: "BASE" });
  assert.ok(dueAgain.systemPrompt.includes("时间线维护提醒"));
  assert.equal(runtime.state.timelineMaintenanceReminders, 2);
  nextConfig = null;
  await fake.emit("session_shutdown", { reason: "quit" });
}

server.close();
console.log("just-runtime extension tests passed");
