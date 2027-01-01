/**
 * Just Agent workflow pi extension (JA-18).
 *
 * Uses documented pi ExtensionAPI:
 * - pi.registerTool / pi.setActiveTools: expose dispatch tools only for active turn bindings.
 * - pi.registerMcpServer / pi.unregisterMcpServer: enable MCP tools without injecting schema text.
 * - before_agent_start: inject hidden Loader context as a custom, display:false message.
 *
 * All host communication goes to a loopback HTTP bridge and requires the per-bridge token.
 * This extension never reads model API keys, never edits the workflow map, and never sends
 * messages to target roles directly; it only submits dispatch calls and returns receipts.
 */

export const PROTOCOL_VERSION = 1;
export const FLOW_CONTEXT_CUSTOM_TYPE = "just-agent-flow-context";
export const FLOW_TOOL_PREFIX = "flow_dispatch_";
export const DEFAULT_TIMEOUT_MS = 15000;

export class FlowBridgeError extends Error {
  constructor(code, message) {
    super(message);
    this.name = "FlowBridgeError";
    this.code = code;
  }
}

function normalizeError(error, fallbackCode = "bridge_error") {
  if (error instanceof FlowBridgeError) return error;
  const name = error && typeof error.name === "string" ? error.name : "";
  if (name === "TimeoutError") return new FlowBridgeError("timeout", "工作流桥调用超时。");
  if (name === "AbortError") return new FlowBridgeError("cancelled", "工作流桥调用已取消。");
  const message = error && typeof error.message === "string" ? error.message : String(error);
  return new FlowBridgeError(fallbackCode, "工作流桥调用失败：" + message);
}

function parseTimeout(value) {
  const parsed = Number.parseInt(String(value ?? ""), 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : DEFAULT_TIMEOUT_MS;
}

function joinUrl(base, route) {
  const trimmed = String(base || "").trim().replace(/\/+$/, "");
  return trimmed + route;
}

/**
 * Create a loopback bridge client. No connection is made until a request is made.
 * options: { bridgeUrl, token, conversationId, timeoutMs, fetchImpl }
 */
export function createBridgeClient(options = {}) {
  const bridgeUrl = String(options.bridgeUrl ?? "").trim();
  const token = String(options.token ?? "").trim();
  const conversationId = options.conversationId == null ? "" : String(options.conversationId);
  const timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const fetchImpl = options.fetchImpl ?? globalThis.fetch;

  async function requestJson(route, payload, callOptions = {}) {
    if (!bridgeUrl) {
      throw new FlowBridgeError("not_configured", "未配置 JUST_FLOW_BRIDGE_URL。");
    }
    if (!token) {
      throw new FlowBridgeError("not_configured", "未配置 JUST_FLOW_TOKEN 能力令牌。");
    }
    if (!conversationId) {
      throw new FlowBridgeError("not_configured", "未配置 JUST_FLOW_CONVERSATION_ID。");
    }
    if (typeof fetchImpl !== "function") {
      throw new FlowBridgeError("not_configured", "当前 JavaScript 运行时缺少 fetch。");
    }
    let signal = callOptions.signal;
    if (typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function") {
      const timeoutSignal = AbortSignal.timeout(timeoutMs);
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
          "x-just-flow-token": token,
          "x-just-flow-conversation": conversationId,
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
      throw new FlowBridgeError("invalid_response", "工作流桥响应不是合法 JSON：" + error.message);
    }
    if (!response.ok) {
      const remote = body && typeof body === "object" && body.error ? body.error : null;
      throw new FlowBridgeError(
        (remote && remote.code) || "http_" + response.status,
        (remote && remote.message) || "工作流桥返回 HTTP " + response.status,
      );
    }
    if (!body || typeof body !== "object" || Array.isArray(body)) {
      throw new FlowBridgeError("invalid_response", "工作流桥响应必须是 JSON 对象。");
    }
    if (body.ok !== true) {
      const remote = body.error && typeof body.error === "object" ? body.error : {};
      throw new FlowBridgeError(remote.code || "bridge_error", remote.message || "工作流桥返回失败。");
    }
    return body.data ?? {};
  }

  return {
    conversationId,
    turnContext(payload, callOptions) {
      return requestJson("/flow/turn-context", payload, callOptions);
    },
    dispatch(payload, callOptions) {
      return requestJson("/flow/dispatch", payload, callOptions);
    },
  };
}

let dispatchSequence = 0;
function nextDispatchId(toolCallId) {
  dispatchSequence += 1;
  return "just-flow-dispatch-" + dispatchSequence + ":" + (toolCallId || "call");
}

function errorResult(toolName, errors) {
  const list = Array.isArray(errors) && errors.length > 0
    ? errors
    : [{ code: "unknown", message: "分发工具调用失败" }];
  const result = { ok: false, tool: toolName, error: list[0], errors: list };
  return {
    isError: true,
    content: [{ type: "text", text: JSON.stringify(result) }],
    details: result,
  };
}

function makeDispatchTool(toolName, state) {
  return async function execute(toolCallId, params, signal) {
    const raw = params && typeof params === "object" && !Array.isArray(params) ? params : {};
    const target = typeof raw.target_name === "string" ? raw.target_name : "";
    const prompt = typeof raw.prompt === "string" ? raw.prompt : "";
    try {
      const data = await state.client.dispatch(
        {
          tool_name: toolName,
          tool_call_id: toolCallId || "",
          request_id: nextDispatchId(toolCallId),
          params: { target_name: target, prompt },
        },
        { signal },
      );
      const result = { ok: true, tool: toolName, data };
      return {
        content: [{ type: "text", text: JSON.stringify(result) }],
        details: result,
      };
    } catch (error) {
      const normalized = normalizeError(error);
      const errors = Array.isArray(error && error.errors)
        ? error.errors
        : [{ code: normalized.code, message: normalized.message }];
      return errorResult(toolName, errors);
    }
  };
}

function ensurePiTools(pi) {
  if (!pi || typeof pi.registerTool !== "function" || typeof pi.on !== "function") {
    throw new FlowBridgeError("extension_api", "pi 缺少 registerTool/on 接口，无法初始化工作流扩展。");
  }
}

function applyHiddenContext(state, config, ctx) {
  const text = typeof config.hidden_context_text === "string" ? config.hidden_context_text : "";
  if (!text.trim()) return undefined;
  state.lastContextSummary = {
    chars: text.length,
    digest: typeof config.hidden_context_digest === "string" ? config.hidden_context_digest : "",
  };
  return {
    message: {
      customType: FLOW_CONTEXT_CUSTOM_TYPE,
      content: text,
      display: false,
    },
  };
}

function failClosed(ctx, error) {
  const normalized = normalizeError(error);
  try {
    ctx?.ui?.notify?.("工作流扩展无法注入上下文/工具：" + normalized.message, "error");
  } catch {
    // notify is best-effort only; the error still aborts the turn.
  }
  try {
    if (ctx && typeof ctx.abort === "function") ctx.abort();
  } catch {
    // keep the original error for the caller
  }
  return normalized;
}

/**
 * Register workflow tools/hooks on a pi ExtensionAPI instance.
 * options: { env, bridgeUrl, token, conversationId, timeoutMs, fetchImpl }
 */
export function registerJustFlowTools(pi, options = {}) {
  ensurePiTools(pi);
  const env = options.env ?? process.env ?? {};
  const client = createBridgeClient({
    bridgeUrl: options.bridgeUrl ?? env.JUST_FLOW_BRIDGE_URL,
    token: options.token ?? env.JUST_FLOW_TOKEN,
    conversationId: options.conversationId ?? env.JUST_FLOW_CONVERSATION_ID,
    timeoutMs: options.timeoutMs ?? parseTimeout(env.JUST_FLOW_TIMEOUT_MS),
    fetchImpl: options.fetchImpl,
  });
  const state = {
    client,
    bindings: new Map(),
    registeredTools: new Set(),
    activeFlowTools: new Set(),
    mcpRegistered: new Set(),
    lastContextSummary: null,
  };

  function applyConfig(config, ctx, includeHidden) {
    const bindings = Array.isArray(config.dispatch_tools) ? config.dispatch_tools : [];
    const nextBindings = new Map();
    for (const binding of bindings) {
      if (!binding || typeof binding !== "object") continue;
      const name = typeof binding.tool_name === "string" ? binding.tool_name : "";
      if (!name) continue;
      if (!name.startsWith(FLOW_TOOL_PREFIX)) {
        throw new FlowBridgeError("invalid_binding", "分发工具名必须以 " + FLOW_TOOL_PREFIX + " 开头：" + name);
      }
      const targets = Array.isArray(binding.targets) ? binding.targets.filter((v) => typeof v === "string") : [];
      nextBindings.set(name, {
        tool_name: name,
        dispatch_node_id: String(binding.dispatch_node_id ?? ""),
        targets,
        description: typeof binding.description === "string" ? binding.description : "",
      });
    }
    if (typeof pi.setActiveTools !== "function" && (nextBindings.size > 0 || state.registeredTools.size > 0)) {
      throw new FlowBridgeError("extension_api", "pi 缺少 setActiveTools 接口，无法确保仅暴露当前分发工具并收回旧工具。");
    }
    for (const [name, binding] of nextBindings) {
      if (state.registeredTools.has(name)) continue;
      const targetText = binding.targets.length ? binding.targets.join("、") : "（无目标）";
      const description = binding.description && binding.description.trim()
        ? binding.description.trim()
        : "向固定目标角色提交一条分发提示词；目标：" + targetText + "。未知目标、重复填槽、空提示词会被引擎拒绝并返回错误，可在本回合修正。";
      pi.registerTool({
        name,
        label: "分发任务",
        description,
        promptSnippet: "Dispatch a task to fixed workflow role targets",
        promptGuidelines: [
          "Use " + name + " only to dispatch work to the fixed targets: " + targetText + ".",
          "After calling " + name + " for every target, stop calling it and finish your reply. Do not deliver messages yourself.",
        ],
        parameters: {
          type: "object",
          additionalProperties: false,
          properties: {
            target_name: { type: "string", description: "固定目标角色显示名（必须属于 " + targetText + "）。" },
            prompt: { type: "string", description: "发给该目标的非空提示词。" },
          },
          required: ["target_name", "prompt"],
        },
        defaultActive: false,
        executionMode: "sequential",
        execute: makeDispatchTool(name, state),
      });
      state.registeredTools.add(name);
    }
    if (typeof pi.setActiveTools === "function") {
      const current = typeof pi.getActiveTools === "function" ? pi.getActiveTools() : [];
      const nextActive = (Array.isArray(current) ? current : []).filter((name) => !state.registeredTools.has(name));
      for (const name of nextBindings.keys()) nextActive.push(name);
      const merged = [...new Set(nextActive)];
      pi.setActiveTools(merged);
    }
    state.activeFlowTools = new Set(nextBindings.keys());
    state.bindings = nextBindings;

    const mcpServers = Array.isArray(config.mcp_servers) ? config.mcp_servers : [];
    const nextMcp = new Map();
    for (const entry of mcpServers) {
      if (!entry || typeof entry !== "object") continue;
      const name = typeof entry.name === "string" ? entry.name.trim() : "";
      if (!name) continue;
      if (!entry.config || typeof entry.config !== "object" || Array.isArray(entry.config)) {
        throw new FlowBridgeError("invalid_mcp", "MCP 服务器配置无效：" + name);
      }
      nextMcp.set(name, entry.config);
    }
    for (const name of [...state.mcpRegistered]) {
      if (nextMcp.has(name)) continue;
      if (typeof pi.unregisterMcpServer !== "function") {
        throw new FlowBridgeError("extension_api", "pi 缺少 unregisterMcpServer 接口，无法收回 MCP 能力：" + name);
      }
      pi.unregisterMcpServer(name);
      state.mcpRegistered.delete(name);
    }
    for (const [name, configValue] of nextMcp) {
      if (state.mcpRegistered.has(name)) continue;
      if (typeof pi.registerMcpServer !== "function") {
        throw new FlowBridgeError("mcp_unavailable", "pi 缺少 registerMcpServer 接口，无法注入 MCP：" + name);
      }
      pi.registerMcpServer(name, configValue);
      state.mcpRegistered.add(name);
    }
    return includeHidden ? applyHiddenContext(state, config, ctx) : undefined;
  }

  async function refresh(reason, ctx, includeHidden, prompt) {
    try {
      const config = await client.turnContext({ reason, ...(prompt !== undefined ? { prompt } : {}) });
      return applyConfig(config, ctx, includeHidden);
    } catch (error) {
      throw failClosed(ctx, error);
    }
  }

  pi.on("session_start", async (_event, ctx) => {
    try {
      await refresh("session_start", ctx, false);
    } catch (error) {
      // before_agent_start retries and fails closed; surface the error here for diagnostics.
      if (typeof ctx?.ui?.notify === "function") {
        ctx.ui.notify(error instanceof Error ? error.message : String(error), "error");
      }
    }
  });

  pi.on("before_agent_start", async (event, ctx) => {
    const prompt = event && typeof event.prompt === "string" ? event.prompt : undefined;
    return refresh("before_agent_start", ctx, true, prompt);
  });

  return {
    state,
    client,
    refresh,
  };
}

export default function justFlowToolsExtension(pi, options = {}) {
  return registerJustFlowTools(pi, options);
}
