// Slow fixture plugin: `slow` replies after 30s; `echo` replies immediately.
import readline from "node:readline";

function reply(id, result) { process.stdout.write(JSON.stringify({ type: "response", id, result }) + "\n"); }
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  if (!line.trim()) return;
  let message;
  try { message = JSON.parse(line); } catch { return; }
  const { id, method, params = {} } = message;
  switch (method) {
    case "initialize": return;
    case "echo": return reply(id, { echo: params.text ?? null, plugin: "slow" });
    case "slow": setTimeout(() => reply(id, { done: true }), 30000); return;
    case "get_contributions": return reply(id, { contributions: [{ kind: "command", id: "slow.slow", title: "慢请求" }] });
    default: if (id !== undefined) reply(id, { error: { code: "method_not_found", message: "slow plugin: unknown method " + method } });
  }
});
rl.on("close", () => process.exit(0));
