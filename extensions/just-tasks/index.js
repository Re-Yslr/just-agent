/**
 * Just Agent 的 pi 任务工具扩展（纯 ESM JavaScript，不依赖 DSH 私有 API）。
 *
 * 只使用 pi 文档化的 ExtensionAPI.registerTool：
 *   pi.registerTool({ name, label, description, parameters, execute })
 * parameters 是普通 JSON Schema；结果遵循 { content, details, isError? }。
 *
 * 每个工具调用都会 POST 一条 JSON 到本地任务桥；协议见同目录 README.md。
 */

export const PROTOCOL_VERSION = 1;
export const DEFAULT_TIMEOUT_MS = 5000;
export const TOOL_NAMES = Object.freeze([
  "just_task_create",
  "just_task_update",
  "just_task_list",
]);

const TASK_STATUS_ENUM = ["pending", "in_progress", "blocked", "done"];
const STATUS_SCHEMA = {
  type: "string",
  enum: TASK_STATUS_ENUM,
  description: "任务状态：pending 待办 / in_progress 进行中 / blocked 阻塞 / done 已完成",
};

const CREATE_PARAMETERS = {
  type: "object",
  additionalProperties: false,
  properties: {
    conversation_id: {
      type: "string",
      minLength: 1,
      description: "可选；任务所属对话。缺省时本地桥按当前会话环境补全。",
    },
    parent_id: {
      type: "string",
      minLength: 1,
      description: "可选父任务 id，必须属于同一对话。",
    },
    title: { type: "string", minLength: 1, description: "任务标题（非空）。" },
    status: STATUS_SCHEMA,
    done: { type: "integer", minimum: 0, description: "已完成量，不能大于 total。" },
    total: { type: "integer", minimum: 0, description: "总量；不能小于 done。" },
    note: { type: "string", description: "简短备注。" },
    details: { type: "string", description: "详细说明。" },
  },
  required: ["title"],
};

const UPDATE_PARAMETERS = {
  type: "object",
  additionalProperties: false,
  properties: {
    id: { type: "string", minLength: 1, description: "要更新的任务 id。" },
    title: { type: "string", minLength: 1, description: "新标题。" },
    status: STATUS_SCHEMA,
    done: { type: "integer", minimum: 0, description: "新已完成量。" },
    total: { type: "integer", minimum: 0, description: "新总量。" },
    note: { type: "string", description: "新备注。" },
    details: { type: "string", description: "新详细说明。" },
    parent_id: {
      anyOf: [{ type: "string" }, { type: "null" }],
      description: "新父任务 id；null 表示移动到根级；省略表示不变。",
    },
  },
  required: ["id"],
};

const LIST_PARAMETERS = {
  type: "object",
  additionalProperties: false,
  properties: {
    conversation_id: {
      type: "string",
      minLength: 1,
      description: "可选；只列该对话的任务。缺省时列当前对话任务。",
    },
    include_all: { type: "boolean", description: "true 时列出全部对话的任务。" },
    status: STATUS_SCHEMA,
  },
};

const TOOL_DEFINITIONS = [
  {
    name: "just_task_create",
    label: "新建任务",
    description: "在 Just 任务计划中新建任务，经本地任务桥保存并返回任务 JSON。",
    promptSnippet: "Create a task in the Just task plan",
    promptGuidelines: [
      "Use just_task_create to add work items to the Just task plan instead of editing files.",
    ],
    parameters: CREATE_PARAMETERS,
  },
  {
    name: "just_task_update",
    label: "更新任务",
    description: "修改 Just 任务计划中的任务状态、进度、备注或父任务，经本地任务桥保存。",
    promptSnippet: "Update a task in the Just task plan",
    promptGuidelines: [
      "Use just_task_update to mark progress or change task status in the Just task plan.",
    ],
    parameters: UPDATE_PARAMETERS,
  },
  {
    name: "just_task_list",
    label: "查看任务",
    description: "列出 Just 任务计划中的任务（可按对话或状态过滤），经本地任务桥读取。",
    promptSnippet: "List tasks in the Just task plan",
    promptGuidelines: [
      "Use just_task_list to inspect the Just task plan before planning or updating work.",
    ],
    parameters: LIST_PARAMETERS,
  },
];

/** 任务桥调用失败时抛出的结构化错误（工具层会转成 isError 结果）。 */
export class BridgeError extends Error {
  /** @param {string} code @param {string} message */
  constructor(code, message) {
    super(message);
    this.name = "BridgeError";
    this.code = code;
  }
}

function envTimeout(value) {
  const parsed = Number.parseInt(String(value ?? ""), 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : DEFAULT_TIMEOUT_MS;
}

function bridgeTransportError(error) {
  if (error instanceof BridgeError) return error;
  const name = error && typeof error.name === "string" ? error.name : "";
  if (name === "TimeoutError") {
    return new BridgeError("timeout", "任务桥调用失败：超过等待时间。");
  }
  if (name === "AbortError") {
    return new BridgeError("cancelled", "任务桥调用失败：已取消。");
  }
  return new BridgeError("network", `无法连接或读取任务桥响应：${error?.message ?? String(error)}`);
}

/**
 * 创建 HTTP 任务桥客户端。base url 是完整端点地址，来自 JUST_TASKS_BRIDGE_URL 或调用方注入。
 * 不发起任何连接，直到返回的函数被工具调用。
 *
 * @param {{ url?: string, timeoutMs?: number, fetchImpl?: typeof fetch }} [options]
 * @returns {(request: object, callOptions?: { signal?: AbortSignal }) => Promise<any>}
 */
export function createHttpBridge(options = {}) {
  const url = String(options.url ?? "").trim();
  const timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const fetchImpl = options.fetchImpl ?? globalThis.fetch;

  return async function callBridge(request, callOptions = {}) {
    if (!url) {
      throw new BridgeError(
        "not_configured",
        "未配置任务桥地址 JUST_TASKS_BRIDGE_URL；请设置为本机 HTTP 桥的完整 URL（例如 http://127.0.0.1:43127/just/tasks）。"
      );
    }
    if (typeof fetchImpl !== "function") {
      throw new BridgeError("not_configured", "当前运行时缺少 fetch，无法调用任务桥。");
    }

    let signal;
    if (typeof AbortSignal !== "undefined") {
      const timeoutSignal = AbortSignal.timeout(timeoutMs);
      if (callOptions.signal) {
        signal = typeof AbortSignal.any === "function"
          ? AbortSignal.any([callOptions.signal, timeoutSignal])
          : callOptions.signal;
      } else {
        signal = timeoutSignal;
      }
    }

    let response;
    let rawText;
    try {
      response = await fetchImpl(url, {
        method: "POST",
        headers: { "content-type": "application/json", accept: "application/json" },
        body: JSON.stringify(request),
        ...(signal ? { signal } : {}),
      });
      // response.text() 也可能在超时/取消/连接中断时抛出 DOMException 或网络错误；
      // 与 fetch 共用同一分类，避免漏成 unknown 英文错误。
      rawText = await response.text();
    } catch (error) {
      throw bridgeTransportError(error);
    }
    let payload = null;
    let parseError = null;
    if (rawText.trim()) {
      try {
        payload = JSON.parse(rawText);
      } catch (error) {
        parseError = error;
      }
    }

    if (!response.ok) {
      const remote = payload && typeof payload === "object" ? payload.error : null;
      throw new BridgeError(
        remote?.code || `http_${response.status}`,
        remote?.message || `任务桥返回 HTTP ${response.status}。`
      );
    }
    if (parseError) {
      throw new BridgeError("invalid_response", `任务桥响应不是合法 JSON：${parseError.message}`);
    }
    if (!payload || typeof payload !== "object" || Array.isArray(payload)) {
      throw new BridgeError("invalid_response", "任务桥响应必须是 JSON 对象。");
    }
    if (payload.ok !== true) {
      const remote = payload.error && typeof payload.error === "object" ? payload.error : {};
      throw new BridgeError(remote.code || "bridge_error", remote.message || "任务桥返回失败。");
    }
    return payload.data ?? null;
  };
}

let requestSequence = 0;

function nextRequestId(toolCallId) {
  requestSequence += 1;
  return `just-tasks-${requestSequence}:${toolCallId || "call"}`;
}

function normalizeParams(params) {
  return params && typeof params === "object" && !Array.isArray(params) ? params : {};
}

function errorResult(tool, error) {
  const normalized = error instanceof BridgeError
    ? { code: error.code, message: error.message }
    : { code: "unknown", message: error?.message ?? String(error) };
  const result = { ok: false, tool, error: normalized };
  return {
    isError: true,
    content: [{ type: "text", text: JSON.stringify(result) }],
    details: result,
  };
}

/**
 * 把工具调用发往本地桥。params 原样发送（仅在缺失时由桥按 context.conversation_id 补全会话）。
 */
function makeExecutor(toolName, bridge, conversationId) {
  return async function execute(toolCallId, params, signal, _onUpdate, ctx) {
    const normalizedParams = normalizeParams(params);
    const request = {
      protocol: PROTOCOL_VERSION,
      request_id: nextRequestId(toolCallId),
      tool: toolName,
      params: normalizedParams,
      context: {
        conversation_id: conversationId,
        cwd: typeof ctx?.cwd === "string" ? ctx.cwd : null,
      },
    };
    try {
      const data = await bridge(request, { signal });
      const result = { ok: true, tool: toolName, data };
      return {
        content: [{ type: "text", text: JSON.stringify(result) }],
        details: result,
      };
    } catch (error) {
      return errorResult(toolName, error);
    }
  };
}

/**
 * 在给定的 pi 实例上注册三个任务工具。
 * options.env 默认 process.env；options.bridge 可注入假桥或自定义传输；
 * options.conversationId / options.timeoutMs 覆盖环境变量。
 *
 * @param {{ registerTool: (definition: object) => void }} pi
 * @param {{ bridge?: Function, env?: Record<string, string | undefined>, conversationId?: string | null, timeoutMs?: number, fetchImpl?: typeof fetch }} [options]
 */
export function registerJustTasks(pi, options = {}) {
  if (!pi || typeof pi.registerTool !== "function") {
    throw new TypeError("registerJustTasks 需要 pi.registerTool(definition) 接口。");
  }
  const env = options.env ?? process.env ?? {};
  const conversationId = options.conversationId ?? (env.JUST_CONVERSATION_ID || null);
  const bridge = options.bridge ?? createHttpBridge({
    url: env.JUST_TASKS_BRIDGE_URL,
    timeoutMs: options.timeoutMs ?? envTimeout(env.JUST_TASKS_BRIDGE_TIMEOUT_MS),
    fetchImpl: options.fetchImpl,
  });

  for (const definition of TOOL_DEFINITIONS) {
    pi.registerTool({
      ...definition,
      executionMode: "sequential",
      execute: makeExecutor(definition.name, bridge, conversationId),
    });
  }
}

/** pi 扩展默认入口：pi 在加载扩展时调用本函数。 */
export default function justTasksExtension(pi, options = {}) {
  registerJustTasks(pi, options);
}
