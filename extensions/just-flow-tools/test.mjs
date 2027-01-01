#!/usr/bin/env node
// Offline self-test for just-flow-tools extension: fake loopback bridge + fake pi API.
import http from "node:http";
import assert from "node:assert/strict";
import justFlowToolsExtension, {
  FLOW_CONTEXT_CUSTOM_TYPE,
  registerJustFlowTools,
} from "./index.js";

const TOKEN = "test-capability-token";
const CONVERSATION = "conv-flow-1";
const requests = [];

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
  const token = req.headers["x-just-flow-token"];
  const conversation = req.headers["x-just-flow-conversation"];
  const body = JSON.parse((await readBody(req)) || "{}");
  requests.push({ route: req.url, token, conversation, body });
  if (token !== TOKEN || conversation !== CONVERSATION) {
    json(res, 403, { ok: false, error: { code: "permission_denied", message: "bad token or conversation" } });
    return;
  }
  if (req.url === "/flow/turn-context") {
    if (body.reason === "session_start") {
      json(res, 200, { ok: true, data: { hidden_context_text: "", dispatch_tools: [], mcp_servers: [] } });
      return;
    }
    if (body.prompt === "dispatch") {
      json(res, 200, {
        ok: true,
        data: {
          hidden_context_text: "隐藏加载内容：项目规范\n隐藏加载内容：技能说明",
          hidden_context_digest: "digest-1",
          dispatch_tools: [{
            tool_name: "flow_dispatch_dispatch",
            dispatch_node_id: "dispatch",
            targets: ["研究员", "写作者"],
            description: "",
          }],
          mcp_servers: [{ name: "docs", config: { command: "node", args: ["server.js"] } }],
        },
      });
      return;
    }
    if (body.prompt === "mcp-no-api") {
      json(res, 200, {
        ok: true,
        data: {
          hidden_context_text: "",
          dispatch_tools: [],
          mcp_servers: [{ name: "docs", config: { command: "node", args: ["server.js"] } }],
        },
      });
      return;
    }
    json(res, 200, {
      ok: true,
      data: { hidden_context_text: "只注入隐藏上下文", dispatch_tools: [], mcp_servers: [] },
    });
    return;
  }
  if (req.url === "/flow/dispatch") {
    const params = body.params || {};
    if (body.tool_name !== "flow_dispatch_dispatch") {
      json(res, 200, { ok: false, error: { code: "invalid_input", message: "未知分发工具" }, errors: [{ code: "invalid_input", message: "未知分发工具" }] });
      return;
    }
    if (!params.prompt || !params.prompt.trim()) {
      json(res, 200, { ok: false, error: { code: "invalid_input", message: "提示词不能为空" }, errors: [{ code: "invalid_input", message: "提示词不能为空" }] });
      return;
    }
    if (params.target_name !== "研究员" && params.target_name !== "写作者") {
      json(res, 200, { ok: false, error: { code: "invalid_input", message: "未知目标 " + params.target_name }, errors: [{ code: "invalid_input", message: "未知目标 " + params.target_name }] });
      return;
    }
    const complete = params.target_name === "写作者";
    json(res, 200, {
      ok: true,
      data: {
        dispatch_node_id: "dispatch",
        accepted_target: params.target_name,
        remaining_targets: complete ? [] : ["写作者"],
        complete,
      },
    });
    return;
  }
  json(res, 404, { ok: false, error: { code: "not_found", message: "unknown route" } });
});

await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const address = server.address();
const bridgeUrl = "http://127.0.0.1:" + address.port;

function createFakePi(options = {}) {
  const tools = new Map();
  const active = [];
  const mcp = new Map();
  const handlers = new Map();
  let aborts = 0;
  const notifications = [];
  const ctx = {
    ui: { notify(message, level) { notifications.push({ message, level }); } },
    abort() { aborts += 1; },
  };
  const pi = {
    registerTool(def) { tools.set(def.name, def); },
    getActiveTools() { return [...active]; },
    setActiveTools(names) { active.length = 0; active.push(...names); },
    registerMcpServer(name, config) {
      if (options.noMcp) throw new Error("no mcp");
      mcp.set(name, config);
    },
    unregisterMcpServer(name) { mcp.delete(name); },
    on(event, handler) {
      if (!handlers.has(event)) handlers.set(event, []);
      handlers.get(event).push(handler);
    },
  };
  if (options.noSetActive) delete pi.setActiveTools;
  if (options.noMcpApi) delete pi.registerMcpServer;
  if (options.noMcpApi) delete pi.unregisterMcpServer;
  async function emit(event, payload = {}) {
    const list = handlers.get(event) || [];
    let result;
    for (const handler of list) result = await handler(payload, ctx);
    return result;
  }
  return { pi, tools, active, mcp, emit, ctx, notifications, get aborts() { return aborts; } };
}

try {
  // 1. Session with no dispatch bindings exposes no workflow tool; hidden context is custom display:false.
  let fake = createFakePi();
  justFlowToolsExtension(fake.pi, { env: {}, bridgeUrl: TOKEN && bridgeUrl, token: TOKEN, conversationId: CONVERSATION });
  await fake.emit("session_start", {});
  assert.deepEqual(fake.active, []);
  assert.equal(fake.tools.size, 0);
  assert.equal(fake.mcp.size, 0);
  let hook = await fake.emit("before_agent_start", { prompt: "normal" });
  assert.equal(hook.message.customType, FLOW_CONTEXT_CUSTOM_TYPE);
  assert.equal(hook.message.display, false);
  assert.equal(hook.message.content, "只注入隐藏上下文");
  assert.equal(fake.tools.size, 0);
  assert.equal(fake.active.includes("flow_dispatch_dispatch"), false);
  assert.ok(fake.notifications.length === 0);

  // 2. Dispatch bindings register/activate the tool; hidden context stays hidden; MCP is registered.
  hook = await fake.emit("before_agent_start", { prompt: "dispatch" });
  assert.ok(hook.message.content.includes("隐藏加载内容"));
  assert.equal(hook.message.display, false);
  assert.equal(fake.tools.size, 1);
  assert.ok(fake.active.includes("flow_dispatch_dispatch"));
  assert.deepEqual([...fake.mcp.keys()], ["docs"]);
  const tool = fake.tools.get("flow_dispatch_dispatch");
  const unknown = await tool.execute("call-1", { target_name: "不存在", prompt: "do" }, undefined, undefined, { cwd: "D:/work" });
  assert.equal(unknown.isError, true);
  const unknownBody = JSON.parse(unknown.content[0].text);
  assert.equal(unknownBody.ok, false);
  assert.ok(unknownBody.errors[0].message.includes("未知目标"));
  const accepted = await tool.execute("call-2", { target_name: "研究员", prompt: "研究" }, undefined, undefined, { cwd: "D:/work" });
  assert.equal(accepted.isError, undefined);
  const acceptedBody = JSON.parse(accepted.content[0].text);
  assert.equal(acceptedBody.ok, true);
  assert.deepEqual(acceptedBody.data.remaining_targets, ["写作者"]);
  assert.equal(acceptedBody.details, undefined);
  const completed = await tool.execute("call-3", { target_name: "写作者", prompt: "写" }, undefined, undefined, { cwd: "D:/work" });
  assert.equal(JSON.parse(completed.content[0].text).data.complete, true);
  const empty = await tool.execute("call-4", { target_name: "研究员", prompt: "  " }, undefined, undefined, { cwd: "D:/work" });
  assert.equal(empty.isError, true);
  const dispatchRequests = requests.filter((r) => r.route === "/flow/dispatch");
  assert.equal(dispatchRequests.length, 4);
  assert.ok(dispatchRequests.every((r) => r.token === TOKEN && r.conversation === CONVERSATION));
  assert.equal(dispatchRequests[0].body.params.target_name, "不存在");
  assert.equal(dispatchRequests[1].body.params.prompt, "研究");

  // 3. Clearing bindings deactivates the workflow tool and unregisters the MCP server.
  hook = await fake.emit("before_agent_start", { prompt: "normal" });
  assert.equal(fake.active.includes("flow_dispatch_dispatch"), false);
  assert.equal(fake.mcp.size, 0);
  assert.equal(fake.tools.has("flow_dispatch_dispatch"), true);

  // 4. Wrong token fails closed and aborts, never silently completing.
  fake = createFakePi();
  registerJustFlowTools(fake.pi, { bridgeUrl, token: "wrong", conversationId: CONVERSATION });
  await fake.emit("session_start", {});
  await assert.rejects(() => fake.emit("before_agent_start", { prompt: "dispatch" }), /bad token|permission_denied|失败/i);
  assert.ok(fake.aborts >= 1);

  // 5. Missing extension API or MCP API fails closed, not a silent success.
  fake = createFakePi({ noMcpApi: true });
  registerJustFlowTools(fake.pi, { bridgeUrl, token: TOKEN, conversationId: CONVERSATION });
  await assert.rejects(() => fake.emit("before_agent_start", { prompt: "mcp-no-api" }), /registerMcpServer/);
  assert.ok(fake.aborts >= 1);

  fake = createFakePi({ noSetActive: true });
  registerJustFlowTools(fake.pi, { bridgeUrl, token: TOKEN, conversationId: CONVERSATION });
  await assert.rejects(() => fake.emit("before_agent_start", { prompt: "dispatch" }), /setActiveTools/);
  assert.ok(fake.aborts >= 1);

  // 6. No configured bridge fails closed on before_agent_start.
  fake = createFakePi();
  registerJustFlowTools(fake.pi, { env: {}, fetchImpl: undefined });
  await fake.emit("session_start", {});
  await assert.rejects(() => fake.emit("before_agent_start", { prompt: "x" }), /not_configured|未配置/);
  assert.ok(fake.aborts >= 1);

  console.log("just-flow-tools self-test passed: " + requests.length + " bridge requests verified");
} finally {
  server.close();
}
