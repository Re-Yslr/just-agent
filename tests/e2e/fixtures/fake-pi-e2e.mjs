#!/usr/bin/env node
// Fake pi RPC for JA-18 workflow bridge tests. No network except loopback IPC to the local
// bridge; no real model calls. Simulates the documented pi extension behaviors used by
// just-flow-tools (turn-context fetch, dispatch tool submissions, hidden custom messages)
// and emits pi RPC events (agent_settled is the only success terminal).
import fs from "node:fs";
import path from "node:path";
import { randomUUID } from "node:crypto";

const argv = process.argv.slice(2);
function argValue(name) {
  const index = argv.indexOf(name);
  return index >= 0 && index + 1 < argv.length ? argv[index + 1] : undefined;
}
const sessionFile = argValue("--session") ?? null;
const noTools = argv.includes("--no-tools");
const sidecarFile = sessionFile ? sessionFile + ".fake.json" : null;
const sidecar = sidecarFile && fs.existsSync(sidecarFile)
  ? JSON.parse(fs.readFileSync(sidecarFile, "utf8"))
  : {
      argv,
      cwd: process.cwd(),
      env: {
        bridgeUrl: process.env.JUST_FLOW_BRIDGE_URL ?? null,
        conversationId: process.env.JUST_FLOW_CONVERSATION_ID ?? null,
        hasToken: Boolean(process.env.JUST_FLOW_TOKEN),
      },
      prompts: [],
      toolCalls: [],
      setModels: [],
      crashes: 0,
    };
sidecar.argv = argv;
sidecar.pids = [...(sidecar.pids || []), process.pid];

function saveSidecar() {
  if (!sidecarFile) return;
  fs.mkdirSync(path.dirname(sidecarFile), { recursive: true });
  fs.writeFileSync(sidecarFile, JSON.stringify(sidecar, null, 2));
}
saveSidecar();

if (sessionFile) {
  fs.mkdirSync(path.dirname(sessionFile), { recursive: true });
  fs.writeFileSync(
    sessionFile + ".argv.json",
    JSON.stringify({
      argv,
      cwd: process.cwd(),
      pid: process.pid,
      env: {
        JUST_FLOW_BRIDGE_URL: process.env.JUST_FLOW_BRIDGE_URL ?? null,
        JUST_FLOW_CONVERSATION_ID: process.env.JUST_FLOW_CONVERSATION_ID ?? null,
        JUST_FLOW_TOKEN_PRESENT: Boolean(process.env.JUST_FLOW_TOKEN),
        JUST_FLOW_TIMEOUT_MS: process.env.JUST_FLOW_TIMEOUT_MS ?? null,
      },
    }),
  );
  if (!fs.existsSync(sessionFile)) fs.writeFileSync(sessionFile, "");
}

function writeLine(value) {
  process.stdout.write(JSON.stringify(value) + "\n");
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
function persistLine(kind, value) {
  if (!sessionFile) return;
  fs.appendFileSync(sessionFile, JSON.stringify({ type: kind, ...value, at: Date.now() }) + "\n");
}
function persistMessage(role, content) {
  persistLine("message", { role, content });
}

let currentAbort = false;
let abortWaiters = [];
function abortCurrent() {
  currentAbort = true;
  const waiters = abortWaiters.slice();
  abortWaiters = [];
  for (const wake of waiters) wake();
}
function sleepAbortable(ms) {
  if (currentAbort) return Promise.resolve();
  return new Promise((resolve) => {
    const timer = setTimeout(() => { cleanup(); resolve(); }, ms);
    const onAbort = () => { clearTimeout(timer); cleanup(); resolve(); };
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
  writeLine({ type: "message_update", assistantMessageEvent: { type: "text_delta", contentIndex, delta } });
}
function assistantEnd(text) {
  writeLine({ type: "message_end", message: { role: "assistant", content: [{ type: "text", text }], stopReason: "stop" } });
  persistMessage("assistant", text);
}
function userEcho(message) {
  writeLine({ type: "message_start", message: { role: "user", content: message } });
  writeLine({ type: "message_end", message: { role: "user", content: message } });
}
function toolEnd(toolCallId, toolName, text, isError, durationMs = 4) {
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

async function bridgeRequest(route, payload) {
  const base = String(process.env.JUST_FLOW_BRIDGE_URL || "").trim().replace(/\/+$/, "");
  const token = String(process.env.JUST_FLOW_TOKEN || "");
  const conversationId = String(process.env.JUST_FLOW_CONVERSATION_ID || "");
  if (!base || !token || !conversationId) throw new Error("workflow bridge env missing");
  const response = await fetch(base + route, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "accept": "application/json",
      "x-just-flow-token": token,
      "x-just-flow-conversation": conversationId,
    },
    body: JSON.stringify({ protocol: 1, conversation_id: conversationId, ...payload }),
  });
  const body = await response.json();
  return { status: response.status, body };
}

async function fetchTurnConfig(prompt) {
  const { body } = await bridgeRequest("/flow/turn-context", { reason: "before_agent_start", prompt });
  if (!body.ok) throw new Error(body.error ? body.error.message : "context fetch failed");
  return body.data || {};
}

async function callDispatchTool(toolName, target, promptText) {
  const toolCallId = "call-" + randomUUID();
  writeLine({ type: "tool_execution_start", toolCallId, toolName, args: { target_name: target, prompt: promptText } });
  const { body } = await bridgeRequest("/flow/dispatch", {
    tool_name: toolName,
    tool_call_id: toolCallId,
    request_id: "fake-" + toolCallId,
    params: { target_name: target, prompt: promptText },
    context: { cwd: process.cwd() },
  });
  const receipt = body.ok
    ? { ok: true, tool: toolName, data: body.data }
    : { ok: false, tool: toolName, error: (body.errors || [])[0] || { code: "error", message: "dispatch failed" }, errors: body.errors || [] };
  const text = JSON.stringify(receipt);
  toolEnd(toolCallId, toolName, text, !body.ok, 4);
  sidecar.toolCalls.push({ toolName, target, prompt: promptText, receipt });
  saveSidecar();
  return receipt;
}

function complete(text) {
  assistantStart();
  textDelta(text);
  assistantEnd(text);
  finishTurn(false);
}

async function runWorkflowPrompt(message) {
  let config = null;
  const usesBridge = Boolean(process.env.JUST_FLOW_BRIDGE_URL && process.env.JUST_FLOW_TOKEN && process.env.JUST_FLOW_CONVERSATION_ID) && !noTools;
  if (usesBridge) {
    try {
      config = await fetchTurnConfig(message);
    } catch (error) {
      sidecar.lastError = String(error && error.message ? error.message : error);
      saveSidecar();
      finishTurn(true);
      return;
    }
    sidecar.prompts.push({
      text: message,
      hidden_context_text: config.hidden_context_text || "",
      dispatch_tools: config.dispatch_tools || [],
      mcp_servers: config.mcp_servers || [],
    });
    saveSidecar();
    if (config.hidden_context_text) {
      writeLine({ type: "message_start", message: { role: "custom", customType: "just-agent-flow-context", display: false, content: config.hidden_context_text } });
      writeLine({ type: "message_end", message: { role: "custom", customType: "just-agent-flow-context", display: false, content: config.hidden_context_text } });
      persistLine("custom_message", { role: "custom", customType: "just-agent-flow-context", display: false, content: config.hidden_context_text });
    }
  }

  if (message.includes("CRASH_ON_BATCH") && message.includes("汇合节点收到的批值") && message !== "继续") {
    if ((sidecar.crashes || 0) === 0) {
      sidecar.crashes = 1;
      saveSidecar();
      assistantStart();
      textDelta("批处理回合中断前（不会到 agent_settled）");
      await sleep(10);
      process.exit(7);
    }
  }
  if (message.startsWith("DISPATCH_CORRECT") && config && (config.dispatch_tools || []).length > 0) {
    const binding = config.dispatch_tools[0];
    const targets = binding.targets || [];
    await callDispatchTool(binding.tool_name, "不存在", "错误目标应在同一回合纠正");
    if (targets[0]) await callDispatchTool(binding.tool_name, targets[0], "请" + targets[0] + "处理任务");
    if (targets[0]) await callDispatchTool(binding.tool_name, targets[0], "重复填槽应被拒绝");
    if (targets[1]) await callDispatchTool(binding.tool_name, targets[1], "请" + targets[1] + "处理任务");
    complete("分发已全部提交");
    return;
  }
  if (message.startsWith("DISPATCH_TWO") && config && (config.dispatch_tools || []).length > 0) {
    const binding = config.dispatch_tools[0];
    const targets = binding.targets || [];
    const suffix = message.includes("WITH_CRASH") ? " CRASH_ON_BATCH" : "";
    for (const target of targets) {
      await callDispatchTool(binding.tool_name, target, "请" + target + "处理任务" + suffix);
    }
    complete("已分发给全部目标");
    return;
  }
  if (message.startsWith("TWO_ROUNDS") && config && (config.dispatch_tools || []).length > 0) {
    sidecar.twoRoundMode = true;
    saveSidecar();
    const binding = config.dispatch_tools[0];
    const targets = binding.targets || [];
    for (const target of targets) {
      await callDispatchTool(binding.tool_name, target, "第一轮：请" + target + "处理任务");
    }
    complete("第一轮分发完成");
    return;
  }
  if (message.includes("汇合节点收到的批值") && sidecar.twoRoundMode && config && (config.dispatch_tools || []).length > 0) {
    if (!sidecar.twoRoundDispatched) {
      sidecar.twoRoundDispatched = true;
      saveSidecar();
      const binding = config.dispatch_tools[0];
      const targets = binding.targets || [];
      for (const target of targets) {
        await callDispatchTool(binding.tool_name, target, "第二轮：请" + target + "处理任务");
      }
      complete("第二轮分发完成");
      return;
    }
    complete("最终答复：两轮已完成");
    return;
  }
  if (message.startsWith("DISPATCH_INCOMPLETE") && config && (config.dispatch_tools || []).length > 0) {
    const binding = config.dispatch_tools[0];
    const first = (binding.targets || [])[0];
    if (first) await callDispatchTool(binding.tool_name, first, "只发一个目标");
    complete("只发了一个目标");
    return;
  }
  if (message.startsWith("APPROVAL_WAIT")) {
    const toolCallId = "call-" + randomUUID();
    const targetPath = "notes/todo.txt";
    const payload = { justAgentPermission: 1, toolName: "write", toolCallId, path: targetPath };
    const response = await requestUi({
      method: "confirm",
      title: "Just Agent 权限确认",
      message: JSON.stringify(payload),
    });
    const confirmed = response && response.confirmed === true;
    sidecar.approval = { confirmed, response: response || null };
    saveSidecar();
    if (confirmed) {
      writeLine({ type: "tool_execution_start", toolCallId, toolName: "write", args: { path: targetPath, content: "x" } });
      await sleep(5);
      toolEnd(toolCallId, "write", "written " + targetPath, false, 5);
      complete("审批后完成");
    } else {
      toolEnd(toolCallId, "write", "Just Agent：用户或权限策略拒绝了该工具调用", true, 5);
      complete("审批被拒绝");
    }
    return;
  }
  if (message.startsWith("ASK_WAIT")) {
    const response = await requestUi({ method: "input", title: "请输入补充信息", placeholder: "回答" });
    const answer = response && typeof response.value === "string" ? response.value : "";
    sidecar.ask = { answer, response: response || null };
    saveSidecar();
    complete("已收到补充：" + answer);
    return;
  }
  const delayMatch = /^DELAY_WAIT:(\d+):(.*)$/s.exec(message);
  if (delayMatch) {
    await sleepAbortable(Number(delayMatch[1]));
    if (currentAbort) {
      sidecar.aborted = true;
      saveSidecar();
      finishTurn(true);
      return;
    }
    complete("并发完成：" + delayMatch[2]);
    return;
  }
  if (message.startsWith("PAUSE_DISPATCH") && config && (config.dispatch_tools || []).length > 0) {
    assistantStart();
    textDelta("处理中");
    await sleepAbortable(1200);
    if (currentAbort) {
      assistantEnd("处理中");
      sidecar.aborted = true;
      saveSidecar();
      finishTurn(true);
      return;
    }
    const binding = config.dispatch_tools[0];
    for (const target of binding.targets || []) {
      await callDispatchTool(binding.tool_name, target, "继续后请" + target + "处理任务");
    }
    complete("分发已提交");
    return;
  }
  if (message.startsWith("SLOW_WAIT")) {
    assistantStart();
    textDelta("处理中");
    await sleepAbortable(3000);
    if (currentAbort) {
      assistantEnd("处理中");
      sidecar.aborted = true;
      saveSidecar();
      finishTurn(true);
      return;
    }
    textDelta("完成");
    assistantEnd("处理中完成");
    finishTurn(false);
    return;
  }
  if (message.startsWith("CRASH_FIRST")) {
    assistantStart();
    textDelta("首次回合中断前");
    sidecar.crashes = (sidecar.crashes || 0) + 1;
    saveSidecar();
    await sleep(5);
    process.exit(7);
  }

  // Role outputs used by the dispatch/merge/continue scenario.
  if (message.includes("研究员")) {
    complete(
      message.includes("第二轮")
        ? "研究员第二轮结果"
        : message.includes("CRASH_ON_BATCH")
          ? "研究员结果 CRASH_ON_BATCH"
          : "研究员结果",
    );
    return;
  }
  if (message.includes("写作者")) {
    complete(
      message.includes("第二轮")
        ? "写作者第二轮结果"
        : message.includes("CRASH_ON_BATCH")
          ? "写作者结果 CRASH_ON_BATCH"
          : "写作者结果",
    );
    return;
  }
  if (message === "继续") {
    complete("继续后完成");
    return;
  }
  complete("完成：" + message);
}

function judgeAnswer(message) {
  if (message.includes("FAKE_JUDGE_ALWAYS_INVALID")) return "这不是合法 JSON";
  if (message.includes("FAKE_JUDGE_RETRY")) {
    // Shared across judge sessions/attempts so an engine-level retry (new attempt, new judge
    // session file under the same judgements dir) sees the second call succeed.
    const marker = sessionFile ? path.join(path.dirname(sessionFile), ".fake-judge-retry-count") : null;
    let count = 0;
    if (marker && fs.existsSync(marker)) {
      count = Number.parseInt(fs.readFileSync(marker, "utf8"), 10) || 0;
    }
    count += 1;
    if (marker) fs.writeFileSync(marker, String(count));
    sidecar.judgeRetryPrompts = count;
    saveSidecar();
    if (count % 2 === 1) return "第一次输出无效";
    return JSON.stringify({ verdict: "yes", reason: "重试后有效" });
  }
  if (message.includes("FAKE_JUDGE_NO")) return JSON.stringify({ verdict: "no", reason: "条件不满足（fake）" });
  return JSON.stringify({ verdict: "yes", reason: "条件满足（fake）" });
}

async function runJudgePrompt(message) {
  sidecar.prompts.push({ text: message, judge: true });
  saveSidecar();
  await sleep(4);
  complete(judgeAnswer(message));
}

async function runPrompt(message) {
  currentAbort = false;
  persistMessage("user", message);
  writeLine({ type: "agent_start" });
  writeLine({ type: "turn_start" });
  userEcho(message);
  if (noTools) {
    await runJudgePrompt(message);
  } else {
    await runWorkflowPrompt(message);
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
        resolve({ confirmed: cmd.confirmed, value: cmd.value, cancelled: cmd.cancelled === true });
      }
      break;
    }
    case "prompt": {
      respond(cmd, { disposition: "started" });
      runPrompt(cmd.message).catch((error) => {
        process.stderr.write("fake-pi prompt error " + String(error) + "\n");
      });
      break;
    }
    case "abort": {
      abortCurrent();
      for (const [id, resolve] of [...pendingUi.entries()]) {
        pendingUi.delete(id);
        resolve({ cancelled: true });
      }
      respond(cmd, undefined);
      break;
    }
    case "get_state": {
      respond(cmd, { model: currentModel, thinkingLevel: currentThinking, isStreaming: false, isCompacting: false, sessionFile, sessionId: "fake-" + (sessionFile ? path.basename(sessionFile) : "none"), messageCount: (sidecar.prompts || []).length, pendingMessageCount: 0, argv, cwd: process.cwd() });
      break;
    }
    case "get_messages": {
      respond(cmd, { messages: [] });
      break;
    }
    case "set_model": {
      currentModel = cmd.modelId;
      sidecar.setModels.push({ provider: cmd.provider, modelId: cmd.modelId });
      saveSidecar();
      respond(cmd, { id: cmd.modelId, name: cmd.modelId, provider: cmd.provider });
      break;
    }
    case "set_thinking_level": {
      currentThinking = cmd.level;
      respond(cmd, undefined);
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
      handle(JSON.parse(line.toString("utf8")));
    } catch (error) {
      process.stderr.write("fake-pi parse error " + String(error) + "\n");
    }
  }
});
process.stdin.on("end", () => process.exit(0));
