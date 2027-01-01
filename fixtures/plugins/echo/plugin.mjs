// Echo fixture plugin: protocol 1 JSONL responses for the just-plugin-host tests.
import readline from "node:readline";

function send(message) {
  process.stdout.write(JSON.stringify(message) + "\n");
}
function reply(id, result) { send({ type: "response", id, result }); }
function fail(id, code, message) { send({ type: "error", id, error: { code, message } }); }

const CONTRIBUTIONS = [
  { kind: "command", id: "echo.echo", title: "回显文本", description: "把输入原样返回" },
  { kind: "composer_action", id: "echo.composer", title: "插入回声" },
];

const pendingHost = new Map();
let hostRequestId = 900000;
let initialized = false;

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  if (!line.trim()) return;
  let message;
  try { message = JSON.parse(line); } catch { console.error("echo: invalid json"); return; }

  // Response from the host to a plugin -> host request (for the ask_host method).
  if (message.type === "response" && pendingHost.has(message.id)) {
    const original = pendingHost.get(message.id);
    pendingHost.delete(message.id);
    reply(original, { host: message.result });
    return;
  }

  const { id, method, params = {} } = message;
  if (id !== undefined && method !== "initialize" && !initialized) {
    fail(id, "not_initialized", "echo plugin: request before initialize");
    return;
  }
  switch (method) {
    case "initialize":
      initialized = true;
      return;
    case "was_initialized":
      return reply(id, { initialized });
    case "echo": {
      const echo = params.text === undefined ? params : params.text;
      if (typeof params.delayMs === "number") {
        setTimeout(() => reply(id, { echo, plugin: "echo" }), params.delayMs);
      } else {
        reply(id, { echo, plugin: "echo" });
      }
      return;
    }
    case "get_contributions":
      return reply(id, { contributions: CONTRIBUTIONS });
    case "emit":
      send({ type: "event", event: "echo.emitted", params: { value: params.value ?? null } });
      return reply(id, { emitted: true });
    case "notify":
      send({ type: "notification", method: "echo.notified", params: { value: params.value ?? null } });
      return reply(id, { notified: true });
    case "stderr":
      console.error("echo stderr: " + JSON.stringify(params));
      return reply(id, { logged: true });
    case "garbage":
      process.stdout.write("this is not a protocol line\n");
      return reply(id, { garbage: true });
    case "ask_host": {
      const hostId = hostRequestId++;
      pendingHost.set(hostId, id);
      send({ type: "request", id: hostId, method: "host.ping", params: {} });
      return;
    }
    default:
      if (id !== undefined) fail(id, "method_not_found", "echo plugin: unknown method " + method);
  }
});
rl.on("close", () => process.exit(0));
