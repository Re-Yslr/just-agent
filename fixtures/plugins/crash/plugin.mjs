// Crash fixture plugin: `crash` exits immediately with code 7 and no response.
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
    case "echo": return reply(id, { echo: params.text ?? null, plugin: "crash" });
    case "crash":
      console.error("crash plugin: exiting with code 7");
      process.exit(7);
    case "get_contributions": return reply(id, { contributions: [{ kind: "command", id: "crash.crash", title: "触发崩溃" }] });
    default: if (id !== undefined) reply(id, { error: { code: "method_not_found", message: "crash plugin: unknown method " + method } });
  }
});
rl.on("close", () => process.exit(0));
