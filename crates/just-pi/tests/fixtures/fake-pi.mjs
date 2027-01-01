#!/usr/bin/env node
// Fake pi RPC server for just-pi tests. No network, no model calls.
// Strict LF-only JSONL framing for stdin; stdout is reserved for protocol records.

import fs from "node:fs";
import { spawn } from "node:child_process";
import { once } from "node:events";

const argv = process.argv.slice(2);

function argValue(name) {
  const index = argv.indexOf(name);
  return index >= 0 && index + 1 < argv.length ? argv[index + 1] : undefined;
}

const sessionFile = argValue("--session") ?? null;
const pidFile = argValue("--fake-pid-file");
const argvFile = argValue("--fake-argv-file");
const exitFile = argValue("--fake-exit-file");

if (pidFile) fs.writeFileSync(pidFile, String(process.pid));
if (argvFile) {
  fs.writeFileSync(argvFile, JSON.stringify({ argv, cwd: process.cwd(), pid: process.pid }));
}

function recordExit(event) {
  if (exitFile) fs.writeFileSync(exitFile, JSON.stringify({ event, pid: process.pid }));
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

function sleep(ms) { return new Promise((resolve) => setTimeout(resolve, ms)); }

let stubborn = false;
let lastUiResponse = null;
let buffer = Buffer.alloc(0);

function writeRaw(text) { process.stdout.write(text); }

async function writeChunks(chunks, delayMs = 0) {
  for (const chunk of chunks) {
    writeRaw(chunk);
    if (delayMs > 0) await sleep(delayMs);
  }
}

function jsonl(value) { return JSON.stringify(value) + "\n"; }

async function normalSequence() {
  writeLine({ type: "agent_start" });
  writeLine({ type: "turn_start" });
  writeLine({ type: "message_start", message: { role: "user", content: "run-normal" } });
  writeLine({ type: "message_end", message: { role: "user", content: "run-normal" } });
  writeLine({ type: "message_start", message: { role: "assistant", content: [] } });
  writeLine({ type: "message_update", assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "Hello" } });
  writeLine({ type: "message_update", assistantMessageEvent: { type: "thinking_delta", contentIndex: 1, delta: "想" } });
  writeLine({ type: "message_update", assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: " world\u2028line2" } });
  writeLine({ type: "message_update", assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "!" } });
  writeLine({ type: "tool_execution_start", toolCallId: "call-1", toolName: "bash", args: { command: "echo hi" } });
  writeLine({ type: "tool_execution_update", toolCallId: "call-1", toolName: "bash", args: { command: "echo hi" }, partialResult: { content: [{ type: "text", text: "par" }] } });
  writeLine({ type: "tool_execution_end", toolCallId: "call-1", toolName: "bash", result: { content: [{ type: "text", text: "hi" }] }, isError: false, durationMs: 12 });
  writeLine({ type: "message_end", message: { role: "assistant", content: [{ type: "text", text: "Hello world" }] } });
  writeLine({ type: "turn_end", message: { role: "assistant" }, toolResults: [] });
  writeLine({ type: "agent_end", messages: [], willRetry: true });
  writeLine({ type: "auto_retry_start", attempt: 1, maxAttempts: 3, delayMs: 2000, errorMessage: "529 overloaded" });
  writeLine({ type: "auto_retry_end", success: true, attempt: 2 });
  writeLine({ type: "compaction_start", reason: "threshold" });
  writeLine({ type: "compaction_end", reason: "threshold", result: { summary: "sum" }, aborted: false, willRetry: false });
  writeLine({ type: "queue_update", steering: [], followUp: [] });
  writeLine({ type: "agent_settled", aborted: false });
}

async function handle(cmd) {
  switch (cmd.type) {
    case "extension_ui_response":
      lastUiResponse = cmd;
      writeLine({ type: "session_info_changed", name: JSON.stringify(cmd) });
      break;
    case "get_state":
      respond(cmd, {
        thinkingLevel: "medium",
        isStreaming: false,
        isCompacting: false,
        steeringMode: "all",
        followUpMode: "one-at-a-time",
        sessionFile,
        sessionId: "fake-session-1",
        autoCompactionEnabled: true,
        messageCount: 0,
        pendingMessageCount: 0,
        fakeLastUiResponse: lastUiResponse,
        fakeArgv: argv,
        fakeCwd: process.cwd(),
      });
      break;
    case "get_messages": respond(cmd, { messages: [] }); break;
    // 结构对齐已安装 pi 1.12.0 的真实 SessionStats（dist/core/agent-session.d.ts）：
    // sessionFile/sessionId/userMessages/assistantMessages/toolCalls/toolResults/totalMessages
    // /tokens{input,output,cacheRead,cacheWrite,total}/cost/contextUsage{tokens,contextWindow,percent}。
    case "get_session_stats": respond(cmd, { sessionFile, sessionId: "fake-session-1", userMessages: 1, assistantMessages: 1, toolCalls: 1, toolResults: 1, totalMessages: 3, tokens: { input: 100, output: 50, cacheRead: 20, cacheWrite: 5, total: 175 }, cost: 0.001, contextUsage: { tokens: 1200, contextWindow: 128000, percent: (1200 / 128000) * 100 } }); break;
    case "get_entries": respond(cmd, { entries: [], leafId: null }); break;
    case "get_tree": respond(cmd, { tree: [], leafId: null }); break;
    case "get_commands": respond(cmd, { commands: [] }); break;
    case "get_available_models": respond(cmd, { models: [] }); break;
    case "get_available_thinking_levels": respond(cmd, { levels: ["off", "high"] }); break;
    case "get_fork_messages": respond(cmd, { messages: [] }); break;
    case "get_last_assistant_text": respond(cmd, { text: null }); break;
    case "set_model": respond(cmd, { id: cmd.modelId, name: cmd.modelId, provider: cmd.provider }); break;
    case "set_thinking_level": respond(cmd, undefined); break;
    case "new_session": respond(cmd, { cancelled: false }); break;
    case "fork": respond(cmd, { text: "fork text", cancelled: false }); break;
    case "clone": respond(cmd, { cancelled: false }); break;
    case "clear_queue": respond(cmd, { steering: [], followUp: [] }); break;
    case "set_steering_mode": respond(cmd, undefined); break;
    case "set_follow_up_mode": respond(cmd, undefined); break;
    case "set_auto_compaction": respond(cmd, undefined); break;
    case "set_auto_retry": respond(cmd, undefined); break;
    case "abort": respond(cmd, undefined); break;
    case "abort_retry": respond(cmd, undefined); break;
    case "abort_bash": respond(cmd, undefined); break;
    case "bash": respond(cmd, { output: "fake", exitCode: 0, cancelled: false, truncated: false }); break;
    case "compact": respond(cmd, { summary: "s", firstKeptEntryId: "x", tokensBefore: 1, estimatedTokensAfter: 1 }); break;
    case "export_html": respond(cmd, { path: cmd.outputPath ?? "out.html" }); break;
    case "switch_session": respond(cmd, { cancelled: true }); break;
    case "set_session_name": respond(cmd, undefined); break;
    case "prompt":
      respond(cmd, { disposition: cmd.streamingBehavior ? "queued" : "started" });
      if (cmd.message === "run-normal") await normalSequence();
      break;
    case "steer": respond(cmd, { disposition: "queued" }); break;
    case "follow_up": respond(cmd, { disposition: "queued" }); break;
    case "echo": {
      const delay = Number(cmd.delayMs ?? 0);
      if (delay > 0) await sleep(delay);
      respond(cmd, { echo: cmd.value, requestId: cmd.id });
      break;
    }
    case "__never": break;
    case "__raw": {
      await writeChunks(cmd.chunks ?? [], Number(cmd.delayMs ?? 0));
      if (cmd.respondAfter !== false) respond(cmd, { ok: true });
      break;
    }
    case "__emit": {
      for (const event of cmd.events ?? []) writeLine(event);
      respond(cmd, { ok: true });
      break;
    }
    case "__flood": {
      respond(cmd, { accepted: true });
      const size = Number(cmd.size ?? 1024);
      const count = Number(cmd.count ?? 100);
      const unit = "x".repeat(size);
      for (let i = 0; i < count; i += 1) {
        const line = jsonl({ type: "message_update", assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: unit } });
        if (!process.stdout.write(line)) await once(process.stdout, "drain");
      }
      writeLine({ type: "agent_settled", aborted: false });
      break;
    }
    case "__stderr": {
      const count = Number(cmd.count ?? 100);
      const text = "E".repeat(Number(cmd.size ?? 512)) + "\n";
      for (let i = 0; i < count; i += 1) process.stderr.write(text);
      respond(cmd, { ok: true });
      break;
    }
    case "__crash": {
      process.stderr.write("fake-pi crashing\n");
      process.exit(Number(cmd.code ?? 7));
      break;
    }
    case "__spawn_child": {
      const child = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], { stdio: "ignore" });
      if (cmd.pidFile) fs.writeFileSync(cmd.pidFile, JSON.stringify({ childPid: child.pid }));
      respond(cmd, { childPid: child.pid });
      break;
    }
    case "__stubborn": {
      stubborn = true;
      setInterval(() => {}, 1000);
      respond(cmd, { stubborn: true });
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
      Promise.resolve(handle(cmd)).catch((error) => process.stderr.write("fake-pi handler error " + error + "\n"));
    } catch (error) {
      process.stderr.write("fake-pi parse error " + error + "\n");
    }
  }
});

process.stdin.on("end", () => {
  recordExit("stdin-end");
  if (!stubborn) process.exit(0);
});

process.on("exit", (code) => { recordExit("exit-" + code); });