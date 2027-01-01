#!/usr/bin/env node
// Fake pi RPC session for just-session JA-10 integration tests.
// No network, no model calls. Implements persistent per-session JSONL history, argv capture,
// streaming text/thinking, tool cards, abort, extension UI requests (including the Just Agent
// permission gate payload), retry/compaction before agent_settled, and crash simulation.

import fs from "node:fs";
import path from "node:path";
import { randomUUID } from "node:crypto";

const argv = process.argv.slice(2);
function argValue(name) {
  const index = argv.indexOf(name);
  return index >= 0 && index + 1 < argv.length ? argv[index + 1] : undefined;
}
let sessionFile = argValue("--session") ?? null;
const stored = [];
let forkCounter = 0;

// --- JA-25 test instrumentation -------------------------------------------------
let activeRun = false;
const pendingSteers = [];
const pendingFollowUps = [];
const isOneShot = argv.includes("--no-session") && argv.includes("--no-tools");
if (isOneShot && process.env.JUST_FAKE_ONESHOT_LOG) {
  fs.appendFileSync(
    process.env.JUST_FAKE_ONESHOT_LOG,
    JSON.stringify({ argv, pid: process.pid }) + "\n",
  );
}
function recordCommand(cmd) {
  if (!sessionFile) return;
  try {
    fs.appendFileSync(sessionFile + ".commands.jsonl", JSON.stringify(cmd) + "\n");
  } catch {
    // ignore instrumentation failures
  }
}
function charLength(text) {
  return String(text ?? "").length;
}
function assistantRecords() {
  return stored.filter((message) => message.role === "assistant");
}
function messageEntries() {
  const entries = stored.map((message, index) => ({
    type: "message",
    id: "e" + (index + 1),
    parentId: index === 0 ? null : "e" + index,
    timestamp: new Date(message.at ?? Date.now()).toISOString(),
    message:
      message.role === "assistant"
        ? {
            role: "assistant",
            content: [{ type: "text", text: message.content }],
            stopReason: "stop",
          }
        : { role: "user", content: message.content },
  }));
  if (entries.length > 0) {
    const lastId = entries[entries.length - 1].id;
    entries.push({
      type: "custom_message",
      id: "e-ctx",
      parentId: lastId,
      customType: "fake-context",
      content: "fake injected ctx!!",
      display: false,
    });
  }
  return entries;
}
function fakeSessionStats() {
  const assistants = assistantRecords();
  let output = 0;
  let contentChars = 0;
  for (const message of stored) {
    const length = charLength(message.content);
    contentChars += length;
    if (message.role === "assistant") output += Math.ceil(length / 4);
  }
  const input = 100 * assistants.length;
  const cacheRead = 20 * assistants.length;
  const cacheWrite = 5 * assistants.length;
  const total = input + output + cacheRead + cacheWrite;
  const entries = messageEntries();
  const contextTokens = entries.length === 0 ? 0 : 100 + Math.ceil(contentChars / 4) + Math.ceil(charLength("fake injected ctx!!") / 4);
  const contextWindow = 128000;
  return {
    sessionFile,
    sessionId: "fake-" + (sessionFile ? path.basename(sessionFile) : "none"),
    userMessages: stored.filter((message) => message.role === "user").length,
    assistantMessages: assistants.length,
    toolCalls: 0,
    toolResults: 0,
    totalMessages: stored.length,
    tokens: { input, output, cacheRead, cacheWrite, total },
    cost: 0,
    contextUsage:
      stored.length === 0
        ? { tokens: null, contextWindow, percent: null }
        : {
            tokens: contextTokens,
            contextWindow,
            percent: (contextTokens / contextWindow) * 100,
          },
  };
}

if (sessionFile) {
  fs.mkdirSync(path.dirname(sessionFile), { recursive: true });
  fs.writeFileSync(
    sessionFile + ".argv.json",
    JSON.stringify({
      argv,
      cwd: process.cwd(),
      pid: process.pid,
      env: { JUST_SESSION_TEST_ENV: process.env.JUST_SESSION_TEST_ENV ?? null },
    }),
  );
  if (fs.existsSync(sessionFile)) {
    for (const line of fs.readFileSync(sessionFile, "utf8").split(/\r?\n/)) {
      if (!line.trim()) continue;
      try {
        const record = JSON.parse(line);
        if (record.type === "message") {
          stored.push({ role: record.role, content: record.content });
        }
      } catch {
        // ignore partial/corrupt lines from a previous crashed run
      }
    }
  }
}

function writeLine(value) {
  process.stdout.write(JSON.stringify(value) + "\n");
}

function persistMessage(role, content) {
  stored.push({ role, content });
  if (sessionFile) {
    fs.appendFileSync(
      sessionFile,
      JSON.stringify({ type: "message", role, content, at: Date.now() }) + "\n",
    );
  }
}

function respond(cmd, data, success = true, error) {
  const response = { type: "response", command: cmd.type, success };
  if (cmd.id !== undefined) response.id = cmd.id;
  if (success && data !== undefined) response.data = data;
  if (!success) response.error = error ?? "fake error";
  writeLine(response);
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

let currentAbort = false;
let abortWaiters = [];
function abortCurrent() {
  currentAbort = true;
  const waiters = abortWaiters.slice();
  abortWaiters = [];
  for (const wake of waiters) wake();
  // pi abort 会取消挂起的扩展 UI 请求（否则等待交互的回合无法收敛）。
  for (const [id, resolve] of [...pendingUi.entries()]) {
    pendingUi.delete(id);
    resolve({ cancelled: true });
  }
}
function sleepAbortable(ms) {
  if (currentAbort) return Promise.resolve();
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      cleanup();
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      cleanup();
      resolve();
    };
    abortWaiters.push(onAbort);
    function cleanup() {
      const index = abortWaiters.indexOf(onAbort);
      if (index >= 0) abortWaiters.splice(index, 1);
    }
  });
}

const pendingUi = new Map();
function requestUi(fields, explicitId = null) {
  const id = explicitId ?? "ui-" + randomUUID();
  writeLine({ type: "extension_ui_request", id, ...fields });
  return new Promise((resolve) => pendingUi.set(id, resolve));
}

function assistantStart() {
  writeLine({ type: "message_start", message: { role: "assistant", content: [] } });
}
function textDelta(delta, contentIndex = 0) {
  writeLine({
    type: "message_update",
    assistantMessageEvent: { type: "text_delta", contentIndex, delta },
  });
}
function thinkingDelta(delta, contentIndex = 1) {
  writeLine({
    type: "message_update",
    assistantMessageEvent: { type: "thinking_delta", contentIndex, delta },
  });
}
function assistantEnd(text, extraContent = []) {
  writeLine({
    type: "message_end",
    message: {
      role: "assistant",
      content: [...extraContent, { type: "text", text }],
      stopReason: "stop",
    },
  });
  persistMessage("assistant", text);
}
function userEcho(message) {
  writeLine({ type: "message_start", message: { role: "user", content: message } });
  writeLine({ type: "message_end", message: { role: "user", content: message } });
}
function toolEnd(toolCallId, toolName, text, isError, durationMs = 5) {
  writeLine({
    type: "tool_execution_end",
    toolCallId,
    toolName,
    result: { content: [{ type: "text", text }] },
    isError,
    durationMs,
  });
}
function finishTurn(aborted = false) {
  writeLine({ type: "turn_end", message: { role: "assistant" }, toolResults: [] });
  if (!aborted) writeLine({ type: "agent_end", messages: [], willRetry: false });
  writeLine({ type: "agent_settled", aborted });
}

async function runStream(message) {
  assistantStart();
  thinkingDelta("先想一想：");
  await sleep(10);
  thinkingDelta("答案很简单。");
  textDelta("你好");
  await sleep(15);
  textDelta("，世界。");
  await sleep(10);
  if (message.includes("中文")) textDelta("中文测试通过。");
  const finalText = message.includes("中文")
    ? "你好，世界。中文测试通过。"
    : "你好，世界。我是 Just Agent。";
  textDelta(finalText.slice(6));
  await sleep(10);
  assistantEnd(finalText, [{ type: "thinking", thinking: "先想一想：答案很简单。" }]);
  finishTurn(false);
}

async function runSlow() {
  assistantStart();
  let partial = "";
  const chunks = ["片段一 ", "片段二 ", "片段三 ", "片段四 ", "片段五 ", "片段六 "];
  for (const chunk of chunks) {
    if (currentAbort) break;
    partial += chunk;
    textDelta(chunk);
    await sleepAbortable(35);
  }
  if (currentAbort) {
    assistantEnd(partial.trim(), []);
    finishTurn(true);
    return;
  }
  const rest = "缓慢回复完成。";
  partial += rest;
  textDelta(rest);
  await sleep(10);
  assistantEnd(partial.trim(), []);
  finishTurn(false);
}

async function runQueuedFollowUps() {
  while (pendingFollowUps.length > 0) {
    const message = pendingFollowUps.shift();
    userEcho(message);
    assistantStart();
    textDelta("排队回复：" + message);
    await sleep(8);
    assistantEnd("排队回复：" + message, []);
  }
}

async function runDelay(message) {
  const match = /^delay:(\d+):(.*)$/s.exec(message);
  const ms = match ? Number(match[1]) : 50;
  const label = match ? match[2] : message;
  assistantStart();
  textDelta("处理中");
  await sleepAbortable(ms);
  if (currentAbort) {
    assistantEnd("处理中", []);
    finishTurn(true);
    return;
  }
  let steered = "";
  while (pendingSteers.length > 0) {
    steered += " 引导:" + pendingSteers.shift();
  }
  textDelta("：" + label + steered);
  assistantEnd("处理中：" + label + steered, []);
  await runQueuedFollowUps();
  finishTurn(false);
}

async function runPolish(message) {
  const match = /<draft>\n([\s\S]*?)\n<\/draft>/.exec(message);
  const draft = match ? match[1] : message;
  const isEmpty = draft.includes("POLISH_EMPTY");
  const text = isEmpty ? "" : "润色结果：" + draft.trim().replace(/\s+/g, " ");
  assistantStart();
  if (!isEmpty) textDelta(text);
  await sleep(5);
  assistantEnd(text, []);
  writeLine({ type: "turn_end", message: { role: "assistant" }, toolResults: [] });
  writeLine({ type: "agent_end", messages: [], willRetry: false });
  writeLine({ type: "agent_settled", aborted: false });
}

async function runTool() {
  assistantStart();
  thinkingDelta("需要执行 echo hi");
  textDelta("我来运行工具。");
  await sleep(8);
  assistantEnd("我来运行工具。", [{ type: "thinking", thinking: "需要执行 echo hi" }]);
  const toolCallId = "call-" + randomUUID();
  writeLine({
    type: "tool_execution_start",
    toolCallId,
    toolName: "bash",
    args: { command: "echo hi" },
  });
  await sleep(12);
  writeLine({
    type: "tool_execution_update",
    toolCallId,
    toolName: "bash",
    args: { command: "echo hi" },
    partialResult: { content: [{ type: "text", text: "hi" }] },
  });
  await sleep(12);
  toolEnd(toolCallId, "bash", "hi\n", false, 24);
  assistantStart();
  textDelta("完成：");
  textDelta("hi");
  await sleep(8);
  assistantEnd("完成：hi", []);
  finishTurn(false);
}

async function runRetry() {
  assistantStart();
  textDelta("第一次尝试");
  await sleep(10);
  assistantEnd("第一次尝试", []);
  writeLine({ type: "turn_end", message: { role: "assistant" }, toolResults: [] });
  writeLine({ type: "agent_end", messages: [], willRetry: true });
  writeLine({
    type: "auto_retry_start",
    attempt: 1,
    maxAttempts: 3,
    delayMs: 50,
    errorMessage: "529 overloaded",
  });
  await sleep(90);
  writeLine({ type: "auto_retry_end", success: true, attempt: 1 });
  writeLine({ type: "compaction_start", reason: "threshold" });
  await sleep(10);
  writeLine({
    type: "compaction_end",
    reason: "threshold",
    result: { summary: "sum" },
    aborted: false,
    willRetry: false,
  });
  assistantStart();
  textDelta("重试后恢复。");
  await sleep(10);
  assistantEnd("重试后恢复。", []);
  writeLine({ type: "turn_end", message: { role: "assistant" }, toolResults: [] });
  writeLine({ type: "agent_end", messages: [], willRetry: false });
  await sleep(90);
  writeLine({ type: "agent_settled", aborted: false });
}

async function runApproval(message) {
  const isReadFile = message.includes("read_file");
  const isBash = !isReadFile && message.includes("bash");
  const toolName = isReadFile ? "read_file" : isBash ? "bash" : "write";
  const toolCallId = "call-" + randomUUID();
  const outside = message.includes("outside");
  const targetPath = outside ? "../outside.txt" : "notes/todo.txt";
  const args = isReadFile
    ? { path: targetPath }
    : isBash
      ? { command: "echo approved" }
      : { path: targetPath, content: "hello" };
  const payload = { justAgentPermission: 1, toolName, toolCallId };
  if (isBash) payload.command = args.command;
  else payload.path = targetPath;
  assistantStart();
  textDelta("需要工具权限确认。");
  await sleep(10);
  assistantEnd("需要工具权限确认。", []);
  const response = await requestUi({
    method: "confirm",
    title: "Just Agent 权限确认",
    message: JSON.stringify(payload),
  });
  const confirmed = response && response.confirmed === true;
  if (confirmed) {
    writeLine({ type: "tool_execution_start", toolCallId, toolName, args });
    await sleep(12);
    const output = isReadFile ? "read content" : isBash ? "approved\n" : "written " + targetPath;
    toolEnd(toolCallId, toolName, output, false, 12);
    await sleep(8);
    assistantStart();
    textDelta("工具已执行完成。");
    assistantEnd("工具已执行完成。", []);
  } else {
    await sleep(8);
    toolEnd(toolCallId, toolName, "Just Agent：用户或权限策略拒绝了该工具调用", true, 8);
    await sleep(8);
    assistantStart();
    textDelta("操作已被拒绝。");
    assistantEnd("操作已被拒绝。", []);
  }
  finishTurn(false);
}

async function runAsk(message) {
  assistantStart();
  textDelta("需要你补充信息。");
  await sleep(8);
  assistantEnd("需要你补充信息。", []);
  const useSelect = message.includes("select");
  const response = useSelect
    ? await requestUi({
        method: "select",
        title: "选择发布渠道",
        options: ["稳定版", "预览版"],
      })
    : await requestUi({
        method: "input",
        title: "请输入项目名",
        placeholder: "例如：just-agent",
      });
  let answer;
  const cancelled = !response || response.cancelled === true;
  if (cancelled) answer = "已取消回答。";
  else answer = (useSelect ? "已选择：" : "已收到：") + String(response.value ?? "");
  if (currentAbort) {
    assistantEnd(answer, []);
    finishTurn(true);
    return;
  }
  assistantStart();
  textDelta(answer);
  await sleep(8);
  assistantEnd(answer, []);
  finishTurn(false);
}

async function runTimeoutDialog() {
  assistantStart();
  textDelta("等待带超时的回答。");
  await sleep(8);
  assistantEnd("等待带超时的回答。", []);
  // pi 官方行为：timeout 到期后扩展收到默认值并继续，客户端不会收到解决通知。
  writeLine({
    type: "extension_ui_request",
    id: "ui-timeout-" + randomUUID(),
    method: "input",
    title: "带超时的提问",
    placeholder: "稍后自动继续",
    timeout: 120,
  });
  await sleep(800);
  assistantStart();
  textDelta("已按超时默认继续。");
  await sleep(8);
  assistantEnd("已按超时默认继续。", []);
  finishTurn(false);
}

async function runTimeoutDialogFollowup() {
  assistantStart();
  textDelta("第一个问题带自动超时。");
  await sleep(8);
  assistantEnd("第一个问题带自动超时。", []);
  writeLine({
    type: "extension_ui_request",
    id: "ui-timeout-" + randomUUID(),
    method: "confirm",
    title: "带超时的确认",
    message: "超时后按默认继续",
    timeout: 100,
  });
  await sleep(300);
  const response = await requestUi({
    method: "confirm",
    title: "后续确认",
    message: "第二个问题需要你确认",
  });
  const confirmed = response && response.confirmed === true;
  const answer = confirmed ? "超时后继续，并且第二个问题已确认。" : "第二个问题被拒绝。";
  assistantStart();
  textDelta(answer);
  await sleep(8);
  assistantEnd(answer, []);
  finishTurn(false);
}

async function runTwoAsk() {
  assistantStart();
  textDelta("需要两个回答。");
  await sleep(8);
  assistantEnd("需要两个回答。", []);
  // 故意让 id 的字典序与到达顺序相反，验证宿主按创建顺序返回 Pending。
  const first = requestUi(
    { method: "input", title: "第一个问题", placeholder: "回答一" },
    "ui-z-first",
  );
  const second = requestUi(
    { method: "input", title: "第二个问题", placeholder: "回答二" },
    "ui-a-second",
  );
  const [firstAnswer, secondAnswer] = await Promise.all([first, second]);
  const answer =
    "已收到：" + String(firstAnswer?.value ?? "") + " 和 " + String(secondAnswer?.value ?? "");
  assistantStart();
  textDelta(answer);
  await sleep(8);
  assistantEnd(answer, []);
  finishTurn(false);
}

function goalObjective(message) {
  const match = /^Objective: (".*")$/m.exec(message);
  if (!match) return "";
  try {
    return JSON.parse(match[1]);
  } catch {
    return match[1];
  }
}
function goalRoundNumber(message) {
  const match = /^Round: (\d+)\/(\d+)$/m.exec(message);
  return match ? Number(match[1]) : 0;
}
async function runGoalAsk() {
  assistantStart();
  textDelta("需要你补充信息。");
  await sleep(6);
  assistantEnd("需要你补充信息。", []);
  const response = await requestUi({ method: "input", title: "目标追问", placeholder: "请回答" });
  const answer = response && response.value ? String(response.value) : "已取消";
  if (currentAbort) {
    assistantEnd("目标追问已取消。", []);
    finishTurn(true);
    return;
  }
  assistantStart();
  textDelta("已收到：" + answer);
  await sleep(6);
  assistantEnd("已收到：" + answer, []);
  finishTurn(false);
}
async function runModelError(message) {
  assistantStart();
  textDelta("部分输出");
  await sleep(8);
  const bare = message.includes("bare");
  writeLine({
    type: "message_end",
    message: {
      role: "assistant",
      content: [{ type: "text", text: "部分输出" }],
      stopReason: "error",
      ...(bare ? {} : { errorMessage: "529 overloaded" }),
    },
  });
  persistMessage("assistant", "部分输出");
  // 真实 pi：模型错误后仍以 aborted=false 收尾（agent_settled 只有 aborted 字段）。
  finishTurn(false);
}
async function runModelErrorSlow() {
  assistantStart();
  textDelta("部分输出");
  await sleepAbortable(300);
  writeLine({
    type: "message_end",
    message: {
      role: "assistant",
      content: [{ type: "text", text: "部分输出" }],
      stopReason: "error",
      errorMessage: "provider timeout",
    },
  });
  persistMessage("assistant", "部分输出");
  finishTurn(false);
}
async function runGoalRound(message) {
  const objective = goalObjective(message);
  const round = goalRoundNumber(message);
  if (objective.includes("GOAL_MODEL_ERROR")) {
    await runModelError(objective.includes("BARE") ? "bare" : "");
    return;
  }
  if (objective.includes("GOAL_SLOW")) {
    await runSlow();
    return;
  }
  if (objective.includes("GOAL_ASK")) {
    await runGoalAsk();
    return;
  }
  if (objective.includes("GOAL_COMPLETE")) {
    assistantStart();
    textDelta("目标已达成。");
    await sleep(6);
    assistantEnd("目标已达成并已验证。\n<goal_status>complete</goal_status>", []);
    finishTurn(false);
    return;
  }
  if (objective.includes("GOAL_BLOCK_3") && round >= 3) {
    assistantStart();
    textDelta("连续三轮受阻。");
    await sleep(6);
    assistantEnd("连续三轮缺少依赖。\n<goal_reason>缺少依赖</goal_reason>\n<goal_status>blocked</goal_status>", []);
    finishTurn(false);
    return;
  }
  assistantStart();
  textDelta("继续推进。");
  await sleep(6);
  assistantEnd("继续推进（第 " + round + " 轮）。\n<goal_status>continue</goal_status>", []);
  finishTurn(false);
}
async function runFsWrite(message, prefix, toolName) {
  const rest = message.slice(prefix.length);
  const index = rest.indexOf(":");
  const rel = index >= 0 ? rest.slice(0, index) : rest;
  const content = index >= 0 ? rest.slice(index + 1) : "";
  const toolCallId = "call-" + randomUUID();
  assistantStart();
  textDelta("正在修改文件。");
  await sleep(6);
  assistantEnd("正在修改文件。", []);
  writeLine({ type: "tool_execution_start", toolCallId, toolName, args: { file_path: rel, content } });
  // 等宿主先收到 tool_execution_start 并捕获首次触碰前基线，再真正写文件。
  await sleep(60);
  const full = path.resolve(process.cwd(), rel);
  fs.mkdirSync(path.dirname(full), { recursive: true });
  fs.writeFileSync(full, content);
  toolEnd(toolCallId, toolName, "written " + rel, false, 60);
  await sleep(6);
  assistantStart();
  textDelta("已写入 " + rel);
  assistantEnd("已写入 " + rel, []);
  finishTurn(false);
}
async function runFsSkipTool(message) {
  const rest = message.slice("fs-skip:".length);
  const index = rest.indexOf(":");
  const rel = index >= 0 ? rest.slice(0, index) : rest;
  const toolCallId = "call-" + randomUUID();
  assistantStart();
  textDelta("尝试写入越界路径。");
  await sleep(6);
  assistantEnd("尝试写入越界路径。", []);
  writeLine({ type: "tool_execution_start", toolCallId, toolName: "write", args: { file_path: rel, content: "x" } });
  await sleep(30);
  toolEnd(toolCallId, "write", "skipped " + rel, false, 30);
  await sleep(6);
  assistantStart();
  textDelta("未写入越界路径。");
  assistantEnd("未写入越界路径。", []);
  finishTurn(false);
}

async function runPrompt(message) {
  currentAbort = false;
  activeRun = true;
  try {
    await runPromptInner(message);
  } finally {
    activeRun = false;
  }
}

async function runPromptInner(message) {
  persistMessage("user", message);
  writeLine({ type: "agent_start" });
  writeLine({ type: "turn_start" });
  userEcho(message);
  if (message.startsWith("<goal_round>")) {
    await runGoalRound(message);
  } else if (message.startsWith("fs-write:")) {
    await runFsWrite(message, "fs-write:", "write");
  } else if (message.startsWith("fs-edit:")) {
    await runFsWrite(message, "fs-edit:", "edit");
  } else if (message.startsWith("fs-skip:")) {
    await runFsSkipTool(message);
  } else if (message === "stream" || message === "stream-中文") {
    await runStream(message);
  } else if (message === "slow") {
    await runSlow();
  } else if (message === "model-error" || message === "model-error-bare") {
    await runModelError(message);
  } else if (message === "model-error-slow") {
    await runModelErrorSlow();
  } else if (message.startsWith("delay:")) {
    await runDelay(message);
  } else if (message === "tool") {
    await runTool();
  } else if (message === "retry") {
    await runRetry();
  } else if (message.startsWith("approval")) {
    await runApproval(message);
  } else if (message.startsWith("ask")) {
    await runAsk(message);
  } else if (message === "timeout-dialog") {
    await runTimeoutDialog();
  } else if (message === "timeout-dialog-followup") {
    await runTimeoutDialogFollowup();
  } else if (message === "two-ask") {
    await runTwoAsk();
  } else if (message === "crash") {
    assistantStart();
    textDelta("即将崩溃，不会正常收尾。");
    await sleep(30);
    process.exit(7);
  } else {
    assistantStart();
    textDelta("回复：" + message);
    await sleep(8);
    assistantEnd("回复：" + message, []);
    finishTurn(false);
  }
}

let currentModel = "default";
let currentThinking = "medium";
let buffer = Buffer.alloc(0);

function handle(cmd) {
  switch (cmd.type) {
    case "extension_ui_response": {
      const resolve = pendingUi.get(cmd.id);
      if (resolve) {
        pendingUi.delete(cmd.id);
        resolve({
          confirmed: cmd.confirmed,
          value: cmd.value,
          cancelled: cmd.cancelled === true,
        });
      }
      break;
    }
    case "prompt": {
      recordCommand(cmd);
      if (cmd.message === "failprompt") {
        respond(cmd, undefined, false, "没有可用模型或 API key");
        break;
      }
      if (cmd.message.includes("GOAL_FAIL")) {
        respond(cmd, undefined, false, "目标回合启动失败（fake pi）");
        break;
      }
      if (cmd.message.includes("提示词润色助手")) {
        if (cmd.message.includes("POLISH_FAIL")) {
          respond(cmd, undefined, false, "没有可用模型或 API key（polish）");
          break;
        }
        if (cmd.message.includes("POLISH_HANG")) {
          respond(cmd, { disposition: "started" });
          break;
        }
        respond(cmd, { disposition: "started" });
        runPolish(cmd.message).catch((error) => {
          process.stderr.write("fake-pi polish error " + error + "\n");
        });
        break;
      }
      if (cmd.message === "handled-idle" || cmd.message === "handled-queued") {
        respond(cmd, { disposition: "handled" });
        break;
      }
      if (cmd.streamingBehavior) {
        if (!activeRun) {
          respond(cmd, { disposition: "started" });
          runPrompt(cmd.message).catch((error) => {
            process.stderr.write("fake-pi prompt error " + error + "\n");
          });
          break;
        }
        if (cmd.streamingBehavior === "steer") {
          pendingSteers.push(cmd.message);
        } else {
          pendingFollowUps.push(cmd.message);
        }
        respond(cmd, { disposition: "queued" });
        break;
      }
      if (activeRun) {
        respond(
          cmd,
          undefined,
          false,
          "Agent is already processing. Specify streamingBehavior ('steer' or 'followUp') to queue the message.",
        );
        break;
      }
      if (cmd.message === "slow-ack") {
        // 延迟 prompt-ack：宿主 worker 会阻塞在这里，UI 线程只负责入队，不应被阻塞。
        setTimeout(() => {
          respond(cmd, { disposition: "started" });
          runPrompt(cmd.message).catch((error) => {
            process.stderr.write("fake-pi prompt error " + error + "\n");
          });
        }, 1200);
        break;
      }
      respond(cmd, { disposition: "started" });
      runPrompt(cmd.message).catch((error) => {
        process.stderr.write("fake-pi prompt error " + error + "\n");
      });
      break;
    }

    case "compact": {
      recordCommand(cmd);
      if (stored.length === 0) {
        respond(cmd, undefined, false, "Nothing to compact");
        break;
      }
      if (cmd.customInstructions === "already-compacted") {
        respond(cmd, undefined, false, "Already compacted");
        break;
      }
      if (cmd.customInstructions === "compact-fail") {
        respond(cmd, undefined, false, "fake compact backend failure");
        break;
      }
      writeLine({ type: "compaction_start", reason: "manual" });
      writeLine({ type: "compaction_end", reason: "manual", aborted: false, willRetry: false, result: { compacted: true } });
      respond(cmd, { compacted: true });
      break;
    }
    case "get_session_stats": {
      respond(cmd, fakeSessionStats());
      break;
    }
    case "get_entries": {
      respond(cmd, { entries: messageEntries(), leafId: stored.length > 0 ? "e-ctx" : null });
      break;
    }
    case "get_fork_messages": {
      const messages = [];
      stored.forEach((message, index) => {
        if (message.role === "user") {
          messages.push({ entryId: "e" + (index + 1), text: message.content });
        }
      });
      respond(cmd, { messages });
      break;
    }
    case "fork": {
      const match = /^e(\d+)$/.exec(cmd.entryId ?? "");
      const index = match ? Number(match[1]) - 1 : -1;
      if (index < 0 || index >= stored.length || stored[index].role !== "user") {
        respond(cmd, undefined, false, "Invalid entry ID for forking");
        break;
      }
      const text = stored[index].content;
      const prefix = stored.slice(0, index);
      const dir = sessionFile ? path.dirname(sessionFile) : process.cwd();
      fs.mkdirSync(dir, { recursive: true });
      forkCounter += 1;
      const base = sessionFile ? path.basename(sessionFile) : "session.jsonl";
      const newFile = path.join(dir, "fork-" + forkCounter + "-" + base);
      const lines = prefix
        .map((message) => JSON.stringify({ type: "message", role: message.role, content: message.content, at: Date.now() }) + "\n")
        .join("");
      fs.writeFileSync(newFile, lines);
      stored.splice(0, stored.length, ...prefix);
      sessionFile = newFile;
      respond(cmd, { text, cancelled: false });
      break;
    }
    case "switch_session": {
      try {
        const target = cmd.sessionPath;
        const next = [];
        if (fs.existsSync(target)) {
          for (const line of fs.readFileSync(target, "utf8").split(/\r?\n/)) {
            if (!line.trim()) continue;
            try {
              const record = JSON.parse(line);
              if (record.type === "message") next.push({ role: record.role, content: record.content });
            } catch {
              // ignore partial lines
            }
          }
        }
        stored.splice(0, stored.length, ...next);
        sessionFile = target;
        respond(cmd, { cancelled: false });
      } catch (error) {
        respond(cmd, undefined, false, String(error));
      }
      break;
    }
    case "abort": {
      abortCurrent();
      respond(cmd, undefined);
      break;
    }
    case "get_state": {
      respond(cmd, {
        model: currentModel,
        thinkingLevel: currentThinking,
        isStreaming: false,
        isCompacting: false,
        sessionFile,
        sessionId: "fake-" + (sessionFile ? path.basename(sessionFile) : "none"),
        messageCount: stored.length,
        pendingMessageCount: 0,
        argv,
        cwd: process.cwd(),
      });
      break;
    }
    case "get_messages": {
      respond(cmd, { messages: stored });
      break;
    }
    case "set_model": {
      if (cmd.modelId === "rejected-model") {
        respond(cmd, undefined, false, "模型不可用（fake pi 拒绝）");
      } else {
        currentModel = cmd.modelId;
        respond(cmd, { id: cmd.modelId, name: cmd.modelId, provider: cmd.provider });
      }
      break;
    }
    case "set_thinking_level": {
      if (cmd.level === "high") {
        respond(cmd, undefined, false, "思考档位不可用（fake pi 拒绝）");
      } else {
        currentThinking = cmd.level;
        respond(cmd, undefined);
      }
      break;
    }
    case "get_available_models": {
      respond(cmd, { models: [] });
      break;
    }
    case "get_available_thinking_levels": {
      respond(cmd, { levels: ["off", "low", "medium"] });
      break;
    }
    default:
      respond(cmd, { ok: true, fake: true });
      break;
  }
}

process.stdin.on("data", (chunk) => {
  buffer = Buffer.concat([buffer, chunk]);
  let index;
  while ((index = buffer.indexOf(10)) !== -1) {
    let line = buffer.subarray(0, index);
    buffer = buffer.subarray(index + 1);
    if (line.length > 0 && line[line.length - 1] === 13) line = line.subarray(0, line.length - 1);
    if (line.length === 0) continue;
    try {
      const cmd = JSON.parse(line.toString("utf8"));
      handle(cmd);
    } catch (error) {
      process.stderr.write("fake-pi parse error " + error + "\n");
    }
  }
});

process.stdin.on("end", () => {
  process.exit(0);
});