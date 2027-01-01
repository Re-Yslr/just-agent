// 离线自测：node examples/workflow-plugins/text-stats/selftest.mjs
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import process from "node:process";
import { buildOutputs, computeStats } from "./plugin.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));

const manifest = JSON.parse(await readFile(path.join(here, "plugin.json"), "utf8"));
assert.equal(manifest.id, "text-stats");
assert.equal(manifest.contributes.workflowNodes.length, 1);
const node = manifest.contributes.workflowNodes[0];
assert.equal(node.id, "text-stats.summarize");
assert.deepEqual(node.outputs.map((port) => port.name), ["summary", "stats"]);
assert.equal(node.inputs[0].multi, false);

const defaults = buildOutputs("你好", {});
assert.deepEqual(defaults.map((output) => output.port), ["summary", "stats"]);
assert.equal(defaults[1].signal.json.label, "文本统计");
assert.equal(defaults[1].signal.json.totalCharacters, 2);
assert.equal(defaults[1].signal.json.countedCharacters, 2);
assert.equal(defaults[1].signal.json.lines, 1);
assert.equal(defaults[1].signal.json.preview, "你好");
assert.equal(defaults[1].signal.json.truncated, false);
assert.match(defaults[0].signal.text, /^文本统计：2 个有效字符/);

const spaced = computeStats("你好 世界", { label: "我的统计", includeWhitespace: true, previewLength: 4 });
assert.equal(spaced.label, "我的统计");
assert.equal(spaced.totalCharacters, 5);
assert.equal(spaced.countedCharacters, 5);
assert.equal(spaced.preview, "你好 世");
assert.equal(spaced.truncated, true);

const compact = computeStats("你好 世界", { includeWhitespace: false, previewLength: 4 });
assert.equal(compact.label, "文本统计");
assert.equal(compact.countedCharacters, 4);

const multiline = computeStats("a\n\nb", { previewLength: 8 });
assert.equal(multiline.lines, 3);
assert.equal(multiline.nonEmptyLines, 2);

const tricky = "甲\u2028乙\u2029丙";
const trickyStats = computeStats(tricky, { previewLength: 20 });
assert.equal(trickyStats.totalCharacters, 5);
assert.equal(trickyStats.preview, tricky);

const child = spawn(process.execPath, [path.join(here, "plugin.mjs")], {
  cwd: here,
  stdio: ["pipe", "pipe", "pipe"]
});

let stdoutPending = Buffer.alloc(0);
let childStderr = "";
let seenProgress = false;
const waiters = new Map();

function settleLine(line) {
  if (!line.trim()) return;
  const message = JSON.parse(line);
  if (message.type === "notification" && message.method === "workflow.progress") {
    seenProgress = true;
    return;
  }
  if (message.type === "response" && waiters.has(message.id)) {
    const waiter = waiters.get(message.id);
    waiters.delete(message.id);
    clearTimeout(waiter.timer);
    waiter.resolve(message.result);
    return;
  }
  if (message.type === "error" && waiters.has(message.id)) {
    const waiter = waiters.get(message.id);
    waiters.delete(message.id);
    clearTimeout(waiter.timer);
    waiter.reject(new Error(message.error && message.error.message ? message.error.message : "子进程返回错误"));
  }
}

child.stdout.on("data", (chunk) => {
  stdoutPending = Buffer.concat([stdoutPending, chunk]);
  let index;
  while ((index = stdoutPending.indexOf(0x0a)) !== -1) {
    let line = stdoutPending.subarray(0, index);
    stdoutPending = stdoutPending.subarray(index + 1);
    if (line.length > 0 && line[line.length - 1] === 0x0d) {
      line = line.subarray(0, line.length - 1);
    }
    settleLine(line.toString("utf8"));
  }
});
child.stderr.on("data", (chunk) => { childStderr += chunk.toString("utf8"); });

function send(message) {
  child.stdin.write(JSON.stringify(message) + "\n");
}

function invoke(id, params, inputs, runId) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      waiters.delete(id);
      reject(new Error("等待子进程响应超时"));
    }, 5000);
    waiters.set(id, { resolve, reject, timer });
    send({
      type: "request",
      id,
      method: "workflow.invoke",
      params: {
        nodeTypeId: node.id,
        params,
        inputs,
        runId,
        nodeId: "selftest-node",
        attemptId: "selftest-attempt-" + id,
        idempotencyKey: { runId, nodeId: "selftest-node", attemptId: "selftest-attempt-" + id }
      }
    });
  });
}

async function run() {
  send({ type: "notification", method: "initialize", params: { protocol: 1, app: "text-stats-selftest" } });

  const first = await invoke(
    1,
    { label: "子进程", includeWhitespace: false, previewLength: 20 },
    [{ port: "input", values: [{ kind: "value", text: tricky }] }],
    "selftest-run-1"
  );
  assert.equal(first.outputs.length, 2);
  const firstSummary = first.outputs.find((output) => output.port === "summary");
  const firstStats = first.outputs.find((output) => output.port === "stats");
  assert.ok(firstSummary && firstStats, "声明的两个输出端口都必须存在");
  assert.equal(firstStats.signal.kind, "value");
  assert.equal(firstStats.signal.json.label, "子进程");
  assert.equal(firstStats.signal.json.totalCharacters, 5);
  assert.equal(firstStats.signal.json.preview, tricky);
  assert.ok(firstSummary.signal.text.includes("子进程：3 个有效字符"), firstSummary.signal.text);
  assert.ok(firstSummary.signal.text.includes(tricky), "U+2028/U+2029 不能被当成分帧换行");
  assert.equal(seenProgress, true, "应收到可选的 workflow.progress 通知");

  const second = await invoke(
    2,
    {},
    [{ port: "input", values: [{ kind: "value", text: "你好" }] }],
    "selftest-run-2"
  );
  const secondStats = second.outputs.find((output) => output.port === "stats");
  assert.equal(secondStats.signal.json.label, "文本统计");
  assert.equal(secondStats.signal.json.countedCharacters, 2);
  assert.equal(childStderr, "", "自测期间不应有 stderr 诊断");

  child.stdin.end();
  const exitCode = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("等待子进程退出超时")), 5000);
    child.once("close", (code) => { clearTimeout(timer); resolve(code); });
  });
  assert.equal(exitCode, 0);
}

try {
  await run();
} catch (error) {
  if (!child.killed) child.kill();
  throw error;
}

console.log("text-stats selftest OK: 参数默认值、结构化输出与 LF-only Unicode 分帧均通过");
