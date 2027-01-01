import assert from "node:assert/strict";
import http from "node:http";

import {
  DEFAULT_TIMEOUT_MS,
  PROTOCOL_VERSION,
  TOOL_NAMES,
  createHttpBridge,
  registerJustTasks,
} from "./index.js";

let checks = 0;
function ok(condition, message) {
  assert.ok(condition, message);
  checks += 1;
}
function eq(actual, expected, message) {
  assert.deepEqual(actual, expected, message);
  checks += 1;
}

function fakePi() {
  const tools = new Map();
  return {
    tools,
    registerTool(definition) {
      if (tools.has(definition.name)) throw new Error(`duplicate tool: ${definition.name}`);
      tools.set(definition.name, definition);
    },
  };
}

function readBody(request) {
  return new Promise((resolve, reject) => {
    let raw = "";
    request.setEncoding("utf8");
    request.on("data", (chunk) => { raw += chunk; });
    request.on("end", () => resolve(raw));
    request.on("error", reject);
  });
}

async function startFakeBridge() {
  const requests = [];
  const server = http.createServer(async (request, response) => {
    const raw = await readBody(request);
    response.setHeader("content-type", "application/json");
    if (request.method !== "POST" || request.url !== "/just/tasks") {
      response.writeHead(404);
      response.end(JSON.stringify({ ok: false, error: { code: "not_found", message: "未知路由" } }));
      return;
    }
    let body;
    try {
      body = JSON.parse(raw);
    } catch (error) {
      response.writeHead(400);
      response.end(JSON.stringify({ ok: false, error: { code: "invalid_json", message: error.message } }));
      return;
    }
    requests.push(body);
    if (body.tool === "just_task_list" && body.params?.conversation_id === "conv-missing") {
      response.writeHead(200);
      response.end(JSON.stringify({ ok: false, error: { code: "not_found", message: "找不到对话 conv-missing" } }));
      return;
    }
    if (body.tool === "just_task_list" && body.params?.conversation_id === "conv-http-error") {
      response.writeHead(503);
      response.end("service unavailable");
      return;
    }
    if (body.tool === "just_task_list" && body.params?.conversation_id === "conv-invalid-json") {
      response.writeHead(200);
      response.end("{not valid json");
      return;
    }
    response.writeHead(200);
    response.end(
      JSON.stringify({
        ok: true,
        data: {
          tool: body.tool,
          request_id: body.request_id,
          params: body.params,
          context: body.context,
          stored: true,
        },
      })
    );
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const address = server.address();
  return {
    url: `http://127.0.0.1:${address.port}/just/tasks`,
    requests,
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

eq(DEFAULT_TIMEOUT_MS, 5000, "default timeout must be documented value");
eq(PROTOCOL_VERSION, 1, "protocol version");
eq(TOOL_NAMES, ["just_task_create", "just_task_update", "just_task_list"], "tool names");

const bridge = await startFakeBridge();
try {
  const pi = fakePi();
  registerJustTasks(pi, {
    env: {
      JUST_TASKS_BRIDGE_URL: bridge.url,
      JUST_TASKS_BRIDGE_TIMEOUT_MS: "3000",
      JUST_CONVERSATION_ID: "conv-self-test",
    },
  });

  eq(Array.from(pi.tools.keys()), TOOL_NAMES, "registers exactly three tools in order");
  const create = pi.tools.get("just_task_create");
  const update = pi.tools.get("just_task_update");
  const list = pi.tools.get("just_task_list");
  for (const [name, definition] of pi.tools) {
    ok(typeof definition.description === "string" && definition.description.length > 0, `${name} description`);
    ok(typeof definition.execute === "function", `${name} execute`);
    ok(definition.parameters?.type === "object", `${name} json schema object`);
  }
  eq(create.parameters.required, ["title"], "create requires title");
  eq(update.parameters.required, ["id"], "update requires id");
  eq(create.parameters.properties.status.enum, ["pending", "in_progress", "blocked", "done"], "status enum");
  ok(create.parameters.properties.parent_id, "create exposes parent_id");
  ok(update.parameters.properties.parent_id.anyOf, "update parent_id accepts null");
  ok(list.parameters.properties.include_all.type === "boolean", "list exposes include_all");

  const created = await create.execute(
    "call-create-1",
    { title: "写假桥自测", status: "in_progress", done: 1, total: 2, note: "本地自测" },
    undefined,
    undefined,
    { cwd: "D:/demo/project" },
  );
  ok(!created.isError, `create succeeds: ${created.content[0].text}`);
  const createdEnvelope = JSON.parse(created.content[0].text);
  eq(createdEnvelope.ok, true, "create ok envelope");
  eq(createdEnvelope.tool, "just_task_create", "create tool echo");
  eq(createdEnvelope.data.context, { conversation_id: "conv-self-test", cwd: "D:/demo/project" }, "context sent");
  eq(created.details, createdEnvelope, "details mirror content JSON");
  eq(bridge.requests.length, 1, "one bridge request for create");
  const createRequest = bridge.requests[0];
  eq(createRequest.protocol, 1, "protocol in request");
  ok(createRequest.request_id.startsWith("just-tasks-") && createRequest.request_id.includes("call-create-1"), "request id carries tool call id");
  eq(createRequest.tool, "just_task_create", "tool name in request");
  eq(createRequest.params, { title: "写假桥自测", status: "in_progress", done: 1, total: 2, note: "本地自测" }, "params passed unchanged");

  const updated = await update.execute(
    "call-update-1",
    { id: "task-1", status: "done", done: 2, total: 2, parent_id: null },
    undefined,
    undefined,
    { cwd: "D:/demo/project" },
  );
  ok(!updated.isError, "update succeeds");
  const updateRequest = bridge.requests[1];
  eq(updateRequest.tool, "just_task_update", "update tool name");
  eq(updateRequest.params.parent_id, null, "null parent_id stays null");
  eq(updateRequest.params.status, "done", "status passed");

  const listed = await list.execute("call-list-1", { include_all: true }, undefined, undefined, { cwd: "D:/demo/project" });
  ok(!listed.isError, "list succeeds");
  eq(JSON.parse(listed.content[0].text).data.tool, "just_task_list", "list tool echo");
  eq(bridge.requests[2].params, { include_all: true }, "list params passed");

  const missing = await list.execute("call-list-missing", { conversation_id: "conv-missing" }, undefined, undefined, {});
  ok(missing.isError === true, "bridge ok:false becomes isError result");
  const missingEnvelope = JSON.parse(missing.content[0].text);
  eq(missingEnvelope.ok, false, "error envelope ok=false");
  eq(missingEnvelope.error.code, "not_found", "bridge error code kept");
  ok(missingEnvelope.error.message.includes("找不到对话"), "bridge error message kept");

  const httpError = await list.execute(
    "call-list-http-error",
    { conversation_id: "conv-http-error" },
    undefined,
    undefined,
    {},
  );
  ok(httpError.isError === true, "non-2xx bridge response becomes isError result");
  const httpErrorEnvelope = JSON.parse(httpError.content[0].text);
  eq(httpErrorEnvelope.error.code, "http_503", "non-2xx without JSON body maps to http_<status>");
  ok(httpErrorEnvelope.error.message.includes("HTTP 503"), "non-2xx message keeps status");

  const invalidJson = await list.execute(
    "call-list-invalid-json",
    { conversation_id: "conv-invalid-json" },
    undefined,
    undefined,
    {},
  );
  ok(invalidJson.isError === true, "invalid JSON body becomes isError result");
  const invalidJsonEnvelope = JSON.parse(invalidJson.content[0].text);
  eq(invalidJsonEnvelope.error.code, "invalid_response", "invalid JSON maps to invalid_response");
  ok(invalidJsonEnvelope.error.message.includes("不是合法 JSON"), "invalid JSON message explains parse failure");

  async function bodyReadFailure(errorName) {
    const bodyPi = fakePi();
    registerJustTasks(bodyPi, {
      bridge: createHttpBridge({
        url: bridge.url,
        timeoutMs: 500,
        fetchImpl: async () => ({
          ok: true,
          status: 200,
          text: async () => {
            throw new DOMException("simulated body read failure", errorName);
          },
        }),
      }),
      conversationId: "conv-body-read",
    });
    const result = await bodyPi
      .tools.get("just_task_list")
      .execute("call-body-read", {}, undefined, undefined, {});
    return { result, envelope: JSON.parse(result.content[0].text) };
  }

  const bodyTimeout = await bodyReadFailure("TimeoutError");
  ok(bodyTimeout.result.isError === true, "response body timeout becomes isError result");
  eq(bodyTimeout.envelope.error.code, "timeout", "response body timeout maps to timeout");
  ok(bodyTimeout.envelope.error.message.includes("超过等待时间"), "body timeout uses Chinese timeout message");
  ok(!bodyTimeout.envelope.error.message.includes("simulated body read failure"), "body timeout hides DOMException text");
  eq(bodyTimeout.result.details, bodyTimeout.envelope, "body timeout details mirror content JSON");

  const bodyCancelled = await bodyReadFailure("AbortError");
  ok(bodyCancelled.result.isError === true, "response body abort becomes isError result");
  eq(bodyCancelled.envelope.error.code, "cancelled", "response body abort maps to cancelled");
  ok(bodyCancelled.envelope.error.message.includes("已取消"), "body abort uses Chinese cancelled message");
  eq(bodyCancelled.result.details, bodyCancelled.envelope, "body abort details mirror content JSON");

  const piWithoutBridge = fakePi();
  registerJustTasks(piWithoutBridge, { env: {} });
  const notConfigured = await piWithoutBridge
    .tools.get("just_task_list")
    .execute("call-no-bridge", {}, undefined, undefined, {});
  ok(notConfigured.isError === true, "missing endpoint is an error result");
  const notConfiguredEnvelope = JSON.parse(notConfigured.content[0].text);
  eq(notConfiguredEnvelope.error.code, "not_configured", "not_configured code");
  ok(notConfiguredEnvelope.error.message.includes("JUST_TASKS_BRIDGE_URL"), "not_configured explains env var");

  const schemas = Object.fromEntries(
    Array.from(pi.tools.entries()).map(([name, definition]) => [
      name,
      { description: definition.description, parameters: definition.parameters },
    ])
  );
  console.log("just-tasks registered tools schema:");
  console.log(JSON.stringify(schemas, null, 2));
  console.log(`just-tasks self-test: OK (${checks} checks)`);
} finally {
  await bridge.close();
}
