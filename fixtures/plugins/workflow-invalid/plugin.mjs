// Minimal healthy node for the one valid sibling in workflow-invalid.
import process from "node:process";
let pending = Buffer.alloc(0);
function send(value) { process.stdout.write(JSON.stringify(value) + "\n"); }
process.stdin.on("data", (chunk) => {
  pending = Buffer.concat([pending, chunk]);
  let index;
  while ((index = pending.indexOf(0x0a)) !== -1) {
    let line = pending.subarray(0, index);
    pending = pending.subarray(index + 1);
    if (line.length && line[line.length - 1] === 0x0d) line = line.subarray(0, line.length - 1);
    if (!line.length) continue;
    let message;
    try { message = JSON.parse(line.toString("utf8")); } catch { continue; }
    if (message.method === "initialize") continue;
    if (message.method === "workflow.invoke" && message.id !== undefined) {
      send({ type: "response", id: message.id, result: { outputs: [{ port: "output", signal: { kind: "value", text: "ok" } }] } });
    } else if (message.id !== undefined) {
      send({ type: "error", id: message.id, error: { code: "method_not_found", message: "workflow-invalid: unsupported method" } });
    }
  }
});
process.stdin.on("end", () => process.exit(0));
