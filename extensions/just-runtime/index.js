/**
 * Just Agent runtime pi extension (JA-32).
 *
 * - Registers 10 host-proxied tools (all defaultActive:false) and applies /runtime/config toggles
 *   with getActiveTools()/setActiveTools() so just-flow-tools active tools are preserved.
 * - Bridges pi lifecycle events to the loopback runtime bridge and applies hook decisions.
 * - Registers MCP servers from /runtime/config; polls /runtime/poll for completion/hook notifications.
 * - before_agent_start injects hidden pending context and guidance.
 *
 * No I/O happens in the extension factory: all network calls start in session_start or later.
 */

export const PROTOCOL_VERSION = 1;
export const RUNTIME_CONTEXT_CUSTOM_TYPE = "just-agent-runtime-context";
export const STOP_HOOK_CUSTOM_TYPE = "just-hook-stop";
export const RUNTIME_TOOL_NAMES = [
  "subagent",
  "list_agents",
  "send_message",
  "wait_agent",
  "interrupt_agent",
  "timeline_tree",
  "timeline_tasks",
  "timeline_pull",
  "timeline_read",
  "timeline_reply",
];
export const TIMELINE_TOOL_NAMES = [
  "timeline_tree",
  "timeline_tasks",
  "timeline_pull",
  "timeline_read",
  "timeline_reply",
];
export const SUBAGENT_TOOL_NAMES = [
  "subagent",
  "list_agents",
  "send_message",
  "wait_agent",
  "interrupt_agent",
];
export const DEFAULT_TIMEOUT_MS = 15000;
export const DEFAULT_POLL_WAIT_MS = 20000;
export const TIMELINE_MAINTENANCE_INTERVAL = 24;

export class RuntimeBridgeError extends Error {
  constructor(code, message) {
    super(message);
    this.name = "RuntimeBridgeError";
    this.code = code;
  }
}

function normalizeError(error, fallbackCode = "bridge_error") {
  if (error instanceof RuntimeBridgeError) return error;
  const name = error && typeof error.name === "string" ? error.name : "";
  if (name === "TimeoutError") return new RuntimeBridgeError("timeout", "运行时桥调用超时。");
  if (name === "AbortError") return new RuntimeBridgeError("cancelled", "运行时桥调用已取消。");
  const message = error && typeof error.message === "string" ? error.message : String(error);
  return new RuntimeBridgeError(fallbackCode, "运行时桥调用失败：" + message);
}

function parseTimeout(value, fallback = DEFAULT_TIMEOUT_MS) {
  const parsed = Number.parseInt(String(value ?? ""), 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : fallback;
}

function joinUrl(base, route) {
  return String(base || "").trim().replace(/\/+$/, "") + route;
}

/**
 * Create a lazy loopback bridge client. options: { bridgeUrl, token, conversationId, timeoutMs, fetchImpl }
 */
export function createRuntimeBridgeClient(options = {}) {
  const bridgeUrl = String(options.bridgeUrl ?? "").trim();
  const token = String(options.token ?? "").trim();
  const conversationId = options.conversationId == null ? "" : String(options.conversationId);
  const timeoutMs = parseTimeout(options.timeoutMs ?? DEFAULT_TIMEOUT_MS);
  const fetchImpl = options.fetchImpl ?? globalThis.fetch;

  async function requestJson(route, payload, callOptions = {}) {
    if (!bridgeUrl) throw new RuntimeBridgeError("not_configured", "未配置 JUST_RUNTIME_URL。");
    if (!token) throw new RuntimeBridgeError("not_configured", "未配置 JUST_RUNTIME_TOKEN 能力令牌。");
    if (!conversationId) {
      throw new RuntimeBridgeError("not_configured", "未配置 JUST_RUNTIME_CONVERSATION_ID。");
    }
    if (typeof fetchImpl !== "function") {
      throw new RuntimeBridgeError("not_configured", "当前 JavaScript 运行时缺少 fetch。");
    }
    let signal = callOptions.signal;
    const requestTimeout = callOptions.timeoutMs ?? timeoutMs;
    if (typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function") {
      const timeoutSignal = AbortSignal.timeout(requestTimeout);
      signal = signal && typeof AbortSignal.any === "function" ? AbortSignal.any([signal, timeoutSignal]) : signal ?? timeoutSignal;
    }
    let response;
    let rawText;
    try {
      response = await fetchImpl(joinUrl(bridgeUrl, route), {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "accept": "application/json",
          "x-just-runtime-token": token,
          "x-just-runtime-conversation": conversationId,
        },
        body: JSON.stringify({ protocol: PROTOCOL_VERSION, conversation_id: conversationId, ...payload }),
        ...(signal ? { signal } : {}),
      });
      rawText = await response.text();
    } catch (error) {
      throw normalizeError(error);
    }
    let body = null;
    try {
      body = rawText.trim() ? JSON.parse(rawText) : null;
    } catch (error) {
      throw new RuntimeBridgeError("invalid_response", "运行时桥响应不是合法 JSON：" + error.message);
    }
    if (!response.ok) {
      const remote = body && typeof body === "object" && body.error ? body.error : null;
      throw new RuntimeBridgeError(
        (remote && remote.code) || "http_" + response.status,
        (remote && remote.message) || "运行时桥返回 HTTP " + response.status,
      );
    }
    if (!body || typeof body !== "object" || Array.isArray(body)) {
      throw new RuntimeBridgeError("invalid_response", "运行时桥响应必须是 JSON 对象。");
    }
    if (body.ok !== true) {
      const remote = body.error && typeof body.error === "object" ? body.error : {};
      throw new RuntimeBridgeError(remote.code || "bridge_error", remote.message || "运行时桥返回失败。");
    }
    return body.data ?? {};
  }

  return {
    conversationId,
    config(payload = {}, callOptions = {}) {
      return requestJson("/runtime/config", payload, callOptions);
    },
    event(payload, callOptions = {}) {
      return requestJson("/runtime/event", payload, callOptions);
    },
    tool(payload, callOptions = {}) {
      return requestJson("/runtime/tool", payload, callOptions);
    },
    poll(payload = {}, callOptions = {}) {
      return requestJson("/runtime/poll", payload, callOptions);
    },
  };
}

function ensurePiTools(pi) {
  if (!pi || typeof pi.registerTool !== "function" || typeof pi.on !== "function") {
    throw new RuntimeBridgeError("extension_api", "pi 缺少 registerTool/on 接口，无法初始化运行时扩展。");
  }
}

function toolDefinition(name, state) {
  const definitions = {
    subagent: {
      label: "派生子代理",
      description: "派生一个后台子代理执行独立任务，立即返回 agent_id/name；完成后会自动通知。",
      parameters: {
        type: "object",
        additionalProperties: false,
        properties: {
          description: { type: "string", description: "3–5 个词的简短任务描述。" },
          prompt: { type: "string", description: "交给子代理的完整任务提示词。" },
          name: { type: "string", description: "可选唯一名称（小写字母/数字/连字符）。" },
        },
        required: ["description", "prompt"],
      },
    },
    list_agents: {
      label: "列出子代理",
      description: "列出当前会话可管理的子代理及状态。",
      parameters: { type: "object", additionalProperties: false, properties: {} },
    },
    send_message: {
      label: "发消息给子代理",
      description: "向指定子代理发送后续消息；运行中引导，空闲时继续同一会话。",
      parameters: {
        type: "object",
        additionalProperties: false,
        properties: {
          agent: { type: "string", description: "子代理 id 或唯一名称。" },
          message: { type: "string", description: "发送给子代理的消息。" },
        },
        required: ["agent", "message"],
      },
    },
    wait_agent: {
      label: "等待子代理",
      description: "等待任一子代理完成通知并返回结果。",
      parameters: {
        type: "object",
        additionalProperties: false,
        properties: {
          timeout_ms: { type: "integer", minimum: 10000, maximum: 3600000, description: "等待超时毫秒数（默认 30000）。" },
        },
      },
    },
    interrupt_agent: {
      label: "中断子代理",
      description: "停止指定子代理当前回合（保留会话，可继续发送消息）。",
      parameters: {
        type: "object",
        additionalProperties: false,
        properties: { agent: { type: "string", description: "子代理 id 或唯一名称。" } },
        required: ["agent"],
      },
    },
  };
  if (definitions[name]) return definitions[name];
  return {
    label: "任务时间线",
    description: "访问当前会话的任务时间线（树/任务/读取/回复）；参数由宿主校验。",
    parameters: { type: "object", additionalProperties: true, properties: {} },
  };
}

function makeProxyTool(name, state) {
  return async function execute(toolCallId, params, signal) {
    const raw = params && typeof params === "object" && !Array.isArray(params) ? params : {};
    let timeoutMs;
    if (name === "wait_agent") {
      const wait = Number.parseInt(String(raw.timeout_ms ?? "30000"), 10);
      const bounded = Number.isFinite(wait) ? Math.min(3600000, Math.max(10000, wait)) : 30000;
      timeoutMs = bounded + 5000;
    }
    try {
      const data = await state.client.tool(
        { tool: name, tool_call_id: toolCallId || "", params: raw },
        { signal, ...(timeoutMs ? { timeoutMs } : {}) },
      );
      const result = { ok: true, tool: name, data };
      return { content: [{ type: "text", text: JSON.stringify(result) }], details: result };
    } catch (error) {
      const normalized = normalizeError(error);
      const result = { ok: false, tool: name, error: { code: normalized.code, message: normalized.message } };
      return { isError: true, content: [{ type: "text", text: JSON.stringify(result) }], details: result };
    }
  };
}

function desiredActiveTools(config) {
  if (!config || config.enabled === false) return [];
  const tools = config.tools && typeof config.tools === "object" ? config.tools : {};
  const names = [];
  for (const name of SUBAGENT_TOOL_NAMES) {
    if (tools[name] === true) names.push(name);
  }
  if (tools.timeline === true) names.push(...TIMELINE_TOOL_NAMES);
  return names.filter((name) => RUNTIME_TOOL_NAMES.includes(name));
}

function applyMcpServers(pi, state, config) {
  const servers = Array.isArray(config.mcp_servers) ? config.mcp_servers : [];
  const next = new Map();
  for (const entry of servers) {
    if (!entry || typeof entry !== "object") continue;
    const name = typeof entry.name === "string" ? entry.name.trim() : "";
    if (!name) continue;
    if (!entry.config || typeof entry.config !== "object" || Array.isArray(entry.config)) {
      throw new RuntimeBridgeError("invalid_mcp", "MCP 服务器配置无效：" + name);
    }
    next.set(name, entry.config);
  }
  for (const [name, configValue] of [...state.mcpRegistered]) {
    const nextValue = next.get(name);
    if (nextValue && JSON.stringify(nextValue) === JSON.stringify(configValue)) continue;
    if (typeof pi.unregisterMcpServer !== "function") {
      throw new RuntimeBridgeError("extension_api", "pi 缺少 unregisterMcpServer 接口，无法收回 MCP：" + name);
    }
    pi.unregisterMcpServer(name);
    state.mcpRegistered.delete(name);
  }
  for (const [name, configValue] of next) {
    if (state.mcpRegistered.has(name)) continue;
    if (typeof pi.registerMcpServer !== "function") {
      throw new RuntimeBridgeError("mcp_unavailable", "pi 缺少 registerMcpServer 接口，无法注入 MCP：" + name);
    }
    pi.registerMcpServer(name, configValue);
    state.mcpRegistered.set(name, configValue);
  }
}

function applyConfig(pi, state, config, ctx) {
  const activeNames = desiredActiveTools(config);
  if (typeof pi.setActiveTools !== "function") {
    throw new RuntimeBridgeError("extension_api", "pi 缺少 setActiveTools 接口，无法按配置启停运行时工具。");
  }
  const current = typeof pi.getActiveTools === "function" ? pi.getActiveTools() : [];
  const preserved = (Array.isArray(current) ? current : []).filter((name) => !RUNTIME_TOOL_NAMES.includes(name));
  pi.setActiveTools([...new Set([...preserved, ...activeNames])]);
  state.activeTools = new Set(activeNames);
  applyMcpServers(pi, state, config);
  state.lastConfig = config;
  if (ctx && typeof ctx.ui?.notify === "function") {
    // no noisy startup notification; diagnostics are surfaced through errors only
  }
}

function appendSystemPrompt(event, guidance, maintenanceReminder) {
  const lines = [];
  if (guidance && typeof guidance.timeline_planning === "string" && guidance.timeline_planning.trim()) {
    lines.push("## 时间线指引\n" + guidance.timeline_planning.trim());
  }
  if (guidance && typeof guidance.subagent === "string" && guidance.subagent.trim()) {
    lines.push("## 子代理指引\n" + guidance.subagent.trim());
  }
  if (typeof maintenanceReminder === "string" && maintenanceReminder.trim()) {
    lines.push("## 时间线维护提醒\n" + maintenanceReminder.trim());
  }
  if (lines.length === 0) return undefined;
  const current = typeof event?.systemPrompt === "string" ? event.systemPrompt : "";
  return current + "\n\n" + lines.join("\n\n");
}

/**
 * 简版时间线维护提醒：每次 before_agent_start 计一次会话迭代；连续
 * TIMELINE_MAINTENANCE_INTERVAL 次迭代没有调用 timeline_tasks 时，在下一轮
 * systemPrompt 注入一次提醒并重新计数。调用 timeline_tasks 会清零计数。
 */
function noteTimelineIteration(state, config) {
  const timelineEnabled = config && config.enabled !== false && config.tools && config.tools.timeline === true;
  if (!timelineEnabled) return undefined;
  state.iterationsWithoutTimelineTasks += 1;
  if (state.iterationsWithoutTimelineTasks < TIMELINE_MAINTENANCE_INTERVAL) return undefined;
  state.iterationsWithoutTimelineTasks = 0;
  state.timelineMaintenanceReminders += 1;
  return "已连续 " + TIMELINE_MAINTENANCE_INTERVAL + " 次会话迭代未调用 timeline_tasks。请检查任务时间线是否仍准确：必要时调用 timeline_tree / timeline_tasks / timeline_read 更新进度与结果；若当前任务无需维护，可忽略本提醒。";
}

function sourceForSessionReason(reason) {
  switch (reason) {
    case "new":
      return "clear";
    case "resume":
      return "resume";
    case "fork":
      return "fork";
    case "reload":
    case "startup":
    default:
      return "startup";
  }
}

function compactTrigger(reason) {
  return reason === "manual" ? "manual" : "auto";
}

function assistantText(content) {
  if (typeof content === "string") return content;
  if (Array.isArray(content)) {
    const text = content
      .filter((block) => block && typeof block === "object" && block.type === "text" && typeof block.text === "string")
      .map((block) => block.text)
      .join("");
    return text.length > 0 ? text : undefined;
  }
  return undefined;
}

function lastAssistantMessage(entries) {
  if (!Array.isArray(entries)) return undefined;
  for (let index = entries.length - 1; index >= 0; index -= 1) {
    const entry = entries[index];
    if (!entry || typeof entry !== "object") continue;
    if (entry.type === "message" && entry.message?.role === "assistant") {
      const text = assistantText(entry.message?.content);
      if (text !== undefined) return text;
    }
    if (entry.role === "assistant") {
      const text = assistantText(entry.content);
      if (text !== undefined) return text;
    }
  }
  return undefined;
}

function modelId(ctx) {
  const model = ctx?.model;
  if (!model || typeof model !== "object") return undefined;
  return typeof model.id === "string" ? model.id : undefined;
}

function safeNotify(ctx, message, level = "warning") {
  try {
    if (typeof ctx?.ui?.notify === "function") ctx.ui.notify(message, level);
  } catch {
    // best-effort only
  }
}

function injectNotification(pi, state, notification) {
  if (!notification || typeof notification !== "object") return;
  const kind = typeof notification.kind === "string" ? notification.kind : "";
  if (kind === "subagent_completion") {
    const name = typeof notification.name === "string" && notification.name ? notification.name : "subagent";
    const first = "Background subagent " + name + " finished and will do no further work unless you send it more.";
    const detail = typeof notification.result_text === "string" && notification.result_text.trim()
      ? notification.result_text.trim()
      : (typeof notification.text === "string" ? notification.text : "");
    const content = detail ? first + "\n\n" + detail : first;
    if (typeof pi.sendMessage === "function") {
      pi.sendMessage(
        { customType: "just-agent-subagent-completion", content, display: true, details: notification },
        { deliverAs: "followUp", triggerTurn: true },
      );
    }
    return;
  }
  if (kind === "hook_context") {
    const text = typeof notification.text === "string" ? notification.text : "";
    if (!text.trim()) return;
    // 仅通过 pi.sendMessage 注入一次（可见 custom message 已进入模型上下文）；
    // 不再同时塞入 localPendingContext，避免下一次 before_agent_start 再注入一遍。
    if (typeof pi.sendMessage === "function") {
      pi.sendMessage(
        { customType: "just-hook-context", content: text, display: true, details: notification },
        { deliverAs: "followUp", triggerTurn: false },
      );
    }
    return;
  }
  if (kind === "timeline_event") {
    const text = typeof notification.text === "string" ? notification.text : "任务时间线已更新。";
    if (typeof pi.sendMessage === "function") {
      pi.sendMessage(
        { customType: "just-timeline-event", content: text, display: true, details: notification },
        { deliverAs: "followUp", triggerTurn: true },
      );
    }
  }
}

async function sendEvent(state, event, payload) {
  try {
    return await state.client.event({ event, payload: payload || {} });
  } catch (error) {
    return null;
  }
}

/**
 * Register runtime tools/hooks on a pi ExtensionAPI instance.
 * options: { env, bridgeUrl, token, conversationId, timeoutMs, fetchImpl }
 */
export function registerJustRuntime(pi, options = {}) {
  ensurePiTools(pi);
  const env = options.env ?? process.env ?? {};
  const client = createRuntimeBridgeClient({
    bridgeUrl: options.bridgeUrl ?? env.JUST_RUNTIME_URL,
    token: options.token ?? env.JUST_RUNTIME_TOKEN,
    conversationId: options.conversationId ?? env.JUST_RUNTIME_CONVERSATION_ID,
    timeoutMs: options.timeoutMs ?? parseTimeout(env.JUST_RUNTIME_TIMEOUT_MS),
    fetchImpl: options.fetchImpl,
  });
  const state = {
    client,
    registeredTools: new Set(RUNTIME_TOOL_NAMES),
    activeTools: new Set(),
    mcpRegistered: new Map(),
    lastConfig: null,
    localPendingContext: [],
    stopHookActive: false,
    shuttingDown: false,
    pollAbort: null,
    pollGeneration: 0,
    lastUsage: undefined,
    iterationsWithoutTimelineTasks: 0,
    timelineMaintenanceReminders: 0,
  };

  for (const name of RUNTIME_TOOL_NAMES) {
    const definition = toolDefinition(name, state);
    pi.registerTool({
      name,
      label: definition.label,
      description: definition.description,
      promptSnippet: "Just runtime tool " + name,
      promptGuidelines: [
        "Use " + name + " only when the task needs the corresponding Just runtime capability.",
      ],
      parameters: definition.parameters,
      defaultActive: false,
      executionMode: "sequential",
      execute: makeProxyTool(name, state),
    });
  }

  async function fetchConfig(consumePendingContext, ctx) {
    try {
      const config = await state.client.config({ consume_pending_context: consumePendingContext });
      applyConfig(pi, state, config, ctx);
      return config;
    } catch (error) {
      const normalized = normalizeError(error);
      safeNotify(ctx, "运行时配置加载失败：" + normalized.message, "error");
      return null;
    }
  }

  function startPolling(ctx) {
    const generation = ++state.pollGeneration;
    if (state.pollAbort) {
      try { state.pollAbort.abort(); } catch { /* ignore */ }
    }
    state.pollAbort = typeof AbortController !== "undefined" ? new AbortController() : null;
    const loop = async () => {
      while (!state.shuttingDown && generation === state.pollGeneration) {
        try {
          const data = await state.client.poll(
            { wait_ms: DEFAULT_POLL_WAIT_MS },
            { signal: state.pollAbort?.signal, timeoutMs: DEFAULT_POLL_WAIT_MS + 10000 },
          );
          const notifications = Array.isArray(data?.notifications) ? data.notifications : [];
          for (const notification of notifications) injectNotification(pi, state, notification);
        } catch (error) {
          const normalized = normalizeError(error);
          if (state.shuttingDown || generation !== state.pollGeneration || normalized.code === "cancelled") return;
          safeNotify(ctx, "运行时通知轮询失败：" + normalized.message, "warning");
          await new Promise((resolve) => setTimeout(resolve, 1000));
        }
      }
    };
    void loop();
  }

  pi.on("session_start", async (event, ctx) => {
    state.shuttingDown = false;
    state.stopHookActive = false;
    state.localPendingContext = [];
    state.iterationsWithoutTimelineTasks = 0;
    const reason = typeof event?.reason === "string" ? event.reason : "startup";
    await sendEvent(state, "SessionStart", { source: sourceForSessionReason(reason), reason });
    const config = await fetchConfig(false, ctx);
    if (config) startPolling(ctx);
    else startPolling(ctx);
  });

  pi.on("before_agent_start", async (event, ctx) => {
    const config = await fetchConfig(true, ctx);
    if (!config) return undefined;
    const contextParts = [];
    if (Array.isArray(config.pending_context)) {
      for (const text of config.pending_context) {
        if (typeof text === "string" && text.trim()) contextParts.push(text.trim());
      }
    }
    for (const text of state.localPendingContext) {
      if (typeof text === "string" && text.trim()) contextParts.push(text.trim());
    }
    state.localPendingContext = [];
    const result = {};
    if (contextParts.length > 0) {
      result.message = {
        customType: RUNTIME_CONTEXT_CUSTOM_TYPE,
        content: contextParts.join("\n\n"),
        display: false,
      };
    }
    const maintenanceReminder = noteTimelineIteration(state, config);
    const systemPrompt = appendSystemPrompt(event, config.guidance, maintenanceReminder);
    if (systemPrompt !== undefined) result.systemPrompt = systemPrompt;
    return Object.keys(result).length > 0 ? result : undefined;
  });

  pi.on("input", async (event, ctx) => {
    const text = typeof event?.text === "string" ? event.text : "";
    state.stopHookActive = false;
    const decision = await sendEvent(state, "UserPromptSubmit", {
      prompt: text,
      source: typeof event?.source === "string" ? event.source : "interactive",
      streaming_behavior: event?.streamingBehavior,
    });
    if (!decision) return { action: "continue" };
    if (decision.action === "handled" || decision.block === true || decision.continue === false) {
      safeNotify(ctx, decision.reason || "Hook 阻止了该输入。", "warning");
      return { action: "handled" };
    }
    if (decision.action === "transform" && typeof decision.text === "string") {
      return { action: "transform", text: decision.text };
    }
    return { action: "continue" };
  });

  pi.on("tool_call", async (event, ctx) => {
    if (event?.toolName === "timeline_tasks") {
      state.iterationsWithoutTimelineTasks = 0;
    }
    return undefined;
  });

  pi.on("tool_result", async (event, ctx) => {
    const decision = await sendEvent(state, "PostToolUse", {
      tool_name: typeof event?.toolName === "string" ? event.toolName : "",
      tool_call_id: typeof event?.toolCallId === "string" ? event.toolCallId : "",
      tool_input: event?.input ?? {},
      tool_response: {
        content: event?.content ?? [],
        isError: event?.isError === true,
        details: event?.details,
        structuredContent: event?.structuredContent,
      },
    });
    if (!decision) return undefined;
    const existing = Array.isArray(event?.content) ? event.content : [];
    const additional = typeof decision.additional_context === "string" && decision.additional_context.trim()
      ? "\n\n" + decision.additional_context
      : "";
    if (decision.block === true || decision.continue === false) {
      const reason = decision.reason || decision.system_message || "PostToolUse Hook 修改了工具结果";
      return {
        content: [{ type: "text", text: reason + additional }],
        isError: true,
      };
    }
    if (additional) {
      return { content: [...existing, { type: "text", text: additional }] };
    }
    return undefined;
  });

  pi.on("agent_before_settle", async (event, ctx) => {
    const decision = await sendEvent(state, "Stop", {
      stop_hook_active: state.stopHookActive,
      last_assistant_message: lastAssistantMessage(event?.entries),
    });
    if (!decision) return undefined;
    if (decision.continue === false) return undefined;
    if (decision.block === true && state.stopHookActive !== true) {
      const reason = typeof decision.reason === "string" && decision.reason.trim()
        ? decision.reason
        : "Stop Hook 要求继续完成当前任务。";
      state.stopHookActive = true;
      const entries = Array.isArray(event?.entries) ? event.entries : [];
      return {
        entries: [
          ...entries,
          {
            type: "custom_message",
            customType: STOP_HOOK_CUSTOM_TYPE,
            content: reason,
            display: true,
          },
        ],
        continue: true,
      };
    }
    return undefined;
  });

  pi.on("agent_settled", async (event, ctx) => {
    if (event?.aborted === true) {
      await sendEvent(state, "Interrupt", {});
    }
  });

  pi.on("session_before_compact", async (event, ctx) => {
    const decision = await sendEvent(state, "PreCompact", {
      trigger: compactTrigger(event?.reason),
      reason: event?.reason,
    });
    if (decision && (decision.cancel === true || decision.block === true || decision.continue === false)) {
      return { cancel: true };
    }
    return undefined;
  });

  pi.on("session_compact", async (event, ctx) => {
    await sendEvent(state, "PostCompact", {
      trigger: compactTrigger(event?.reason),
      success: true,
      reason: event?.reason,
    });
    // SessionStart(source=compact) after compaction, before the next model request.
    await sendEvent(state, "SessionStart", { source: "compact" });
  });

  pi.on("session_compact_failed", async (event, ctx) => {
    await sendEvent(state, "PostCompact", {
      trigger: compactTrigger(event?.reason),
      success: false,
      aborted: event?.aborted === true,
      error: event?.errorMessage,
      reason: event?.reason,
    });
  });

  pi.on("message_end", async (event, ctx) => {
    const usage = event?.message?.usage;
    if (usage && typeof usage === "object") state.lastUsage = usage;
  });

  pi.on("before_provider_request", async (event, ctx) => {
    const payload = event?.payload && typeof event.payload === "object" ? event.payload : {};
    await sendEvent(state, "PreModelRequest", {
      model: modelId(ctx),
      payload_keys: Object.keys(payload),
    });
    return undefined;
  });

  pi.on("after_provider_response", async (event, ctx) => {
    const payload = {
      model: modelId(ctx),
      status: event?.status,
      headers: event?.headers && typeof event.headers === "object" ? event.headers : {},
    };
    if (state.lastUsage !== undefined) payload.token_usage = state.lastUsage;
    await sendEvent(state, "PostModelRequest", payload);
    return undefined;
  });

  pi.on("session_shutdown", async (event, ctx) => {
    state.shuttingDown = true;
    state.pollGeneration += 1;
    if (state.pollAbort) {
      try { state.pollAbort.abort(); } catch { /* ignore */ }
      state.pollAbort = null;
    }
    try {
      await state.client.event(
        { event: "SessionEnd", payload: { reason: "other", shutdown_reason: event?.reason } },
        { timeoutMs: 3000 },
      );
    } catch {
      // shutdown is best-effort
    }
  });

  return { state, client, fetchConfig };
}

export default function justRuntimeExtension(pi, options = {}) {
  return registerJustRuntime(pi, options);
}
