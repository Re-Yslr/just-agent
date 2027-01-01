// Workflow node protocol fixture: JSONL over stdin/stdout, strict LF-only framing.
import process from "node:process";

function send(message) {
  process.stdout.write(JSON.stringify(message) + "\n");
}
function reply(id, result) {
  send({ type: "response", id, result });
}
function fail(id, code, message) {
  send({ type: "error", id, error: { code, message } });
}

let initialized = false;
let pending = Buffer.alloc(0);

function handleRequest(message) {
  const { id, method, params = {} } = message;
  if (method === "fixture.customEntry") {
    if (!initialized) {
      if (id !== undefined) fail(id, "not_initialized", "workflow-fixture: initialize first");
      return;
    }
    const paramsObject = params.params && typeof params.params === "object" ? params.params : {};
    const suffix = typeof paramsObject.suffix === "string" ? paramsObject.suffix : "!";
    const inputs = Array.isArray(params.inputs) ? params.inputs : [];
    const firstInput = inputs.find((entry) => entry && entry.port === "input");
    const firstValue = firstInput && Array.isArray(firstInput.values) ? firstInput.values[0] : undefined;
    const text = firstValue && firstValue.kind === "value" && typeof firstValue.text === "string" ? firstValue.text : "";
    reply(id, { outputs: [{ port: "output", signal: { kind: "value", text: text + suffix } }] });
    return;
  }
  switch (method) {
    case "initialize":
      initialized = true;
      return;
    case "get_contributions":
      if (id !== undefined) reply(id, { contributions: [] });
      return;
    case "workflow.invoke": {
      if (!initialized) {
        if (id !== undefined) fail(id, "not_initialized", "workflow-fixture: initialize first");
        return;
      }
      if (params.nodeTypeId === "workflow-fixture.echo") {
        handleEcho(id, params);
        return;
      }
      if (params.nodeTypeId === "workflow-fixture.fault") {
        handleFault(id, params);
        return;
      }
      fail(id, "unknown_node_type", "workflow-fixture: unknown node type " + String(params.nodeTypeId));
      return;
    }
    default:
      if (id !== undefined) fail(id, "method_not_found", "workflow-fixture: unknown method " + String(method));
  }
}

function handleEcho(id, params) {
  const paramsObject = params.params && typeof params.params === "object" ? params.params : {};
  const tag = typeof paramsObject.tag === "string" ? paramsObject.tag : "默认";
  const inputs = Array.isArray(params.inputs) ? params.inputs : [];
  const textInput = inputs.find((entry) => entry && entry.port === "text");
  const first = textInput && Array.isArray(textInput.values) ? textInput.values[0] : undefined;
  const text = first && first.kind === "value" && typeof first.text === "string" ? first.text : "";
  send({
    type: "notification",
    method: "workflow.progress",
    params: {
      nodeTypeId: params.nodeTypeId,
      runId: params.runId,
      nodeId: params.nodeId,
      attemptId: params.attemptId,
      message: "正在回显"
    }
  });
  const sendReply = () => reply(id, {
    outputs: [
      { port: "text", signal: { kind: "value", text: tag + ":" + text } },
      {
        port: "meta",
        signal: {
          kind: "value",
          text: "",
          json: {
            params: paramsObject,
            inputs,
            runId: params.runId,
            roundId: params.roundId ?? null,
            nodeId: params.nodeId,
            attemptId: params.attemptId,
            idempotencyKey: params.idempotencyKey
          }
        }
      }
    ]
  });
  const delayMs = typeof paramsObject.delayMs === "number" ? paramsObject.delayMs : 0;
  if (delayMs > 0) setTimeout(sendReply, delayMs);
  else sendReply();
}

function handleFault(id, params) {
  const paramsObject = params.params && typeof params.params === "object" ? params.params : {};
  const mode = paramsObject.mode;
  const size = typeof paramsObject.size === "number" ? paramsObject.size : 64;
  switch (mode) {
    case "ok":
      reply(id, { outputs: [{ port: "output", signal: { kind: "value", text: "ok" } }] });
      return;
    case "bad-output":
      reply(id, { outputs: [] });
      return;
    case "bad-type":
      reply(id, { outputs: [{ port: "output", signal: { kind: "batch", entries: [] } }] });
      return;
    case "bad-json":
      process.stdout.write("this is not a protocol JSON line\n");
      reply(id, { outputs: [{ port: "output", signal: { kind: "value", text: "unexpectedly valid" } }] });
      return;
    case "bad-json-hang":
      process.stdout.write("this is not a protocol JSON line\n");
      return;
    case "crash":
      process.stderr.write("workflow-fixture crash mode requested\n");
      process.exit(7);
      return;
    case "timeout":
      return;
    case "error":
      fail(id, "fixture_error", "夹具按请求返回错误");
      return;
    case "path-escape":
      reply(id, {
        outputs: [{
          port: "output",
          signal: {
            kind: "value",
            text: "escaped-path",
            attachments: [{ id: "bad-attachment", path: "../outside.txt" }]
          }
        }]
      });
      return;
    case "stderr":
      process.stderr.write("x".repeat(size) + "\n");
      reply(id, { outputs: [{ port: "output", signal: { kind: "value", text: "after-stderr" } }] });
      return;
    case "oversized":
      reply(id, { outputs: [{ port: "output", signal: { kind: "value", text: "x".repeat(size) } }] });
      return;
    default:
      fail(id, "invalid_mode", "unknown fixture mode: " + String(mode));
  }
}

process.stdin.on("data", (chunk) => {
  pending = Buffer.concat([pending, chunk]);
  let newlineIndex;
  while ((newlineIndex = pending.indexOf(0x0a)) !== -1) {
    let line = pending.subarray(0, newlineIndex);
    pending = pending.subarray(newlineIndex + 1);
    if (line.length > 0 && line[line.length - 1] === 0x0d) {
      line = line.subarray(0, line.length - 1);
    }
    if (line.length === 0) continue;
    let message;
    try {
      message = JSON.parse(line.toString("utf8"));
    } catch (error) {
      process.stderr.write("workflow-fixture: invalid json: " + error.message + "\n");
      continue;
    }
    try {
      handleRequest(message);
    } catch (error) {
      if (message && message.id !== undefined) fail(message.id, "fixture_exception", String(error));
    }
  }
});
process.stdin.on("end", () => process.exit(0));
