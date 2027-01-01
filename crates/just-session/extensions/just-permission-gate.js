// Just Agent permission gate extension for pi 1.12.0.
//
// Read-only tools are allowed without a round trip. Every other tool asks the Just Agent host
// through ctx.ui.confirm("Just Agent 权限确认", <JSON payload>). The Rust SessionOrchestrator is
// the single source of truth: it evaluates just-settings PermissionPreset / ApprovalBroker and
// answers confirmed true/false. This file contains no policy of its own and never touches the
// filesystem or network.

// Exact pi built-in names only: custom tools (e.g. read_file) and extension overrides with
// other names must go through the host approval round trip instead of bypassing it.
const READ_ONLY_TOOLS = new Set(["read", "grep", "find", "ls"]);

function parseTimeout(value) {
  const parsed = Number.parseInt(String(value ?? ""), 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : 15000;
}

// PreToolUse hooks run before the confirm UI (and before read-only tools are allowed).
// Fail-open on transport errors: HookRuntime already applies each handler's onFailure policy;
// an unreachable host must not make every tool unusable. The host remains the single policy source.
async function runPreToolUse(event, toolName, input) {
  const bridgeUrl = String(process.env.JUST_RUNTIME_URL ?? "").trim().replace(/\/+$/, "");
  const token = String(process.env.JUST_RUNTIME_TOKEN ?? "").trim();
  const conversationId = String(process.env.JUST_RUNTIME_CONVERSATION_ID ?? "").trim();
  if (!bridgeUrl || !token || !conversationId || typeof fetch !== "function") return {};
  const timeoutMs = parseTimeout(process.env.JUST_RUNTIME_TIMEOUT_MS);
  let signal;
  if (typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function") {
    signal = AbortSignal.timeout(timeoutMs);
  }
  try {
    const response = await fetch(bridgeUrl + "/runtime/event", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "accept": "application/json",
        "x-just-runtime-token": token,
        "x-just-runtime-conversation": conversationId,
      },
      body: JSON.stringify({
        protocol: 1,
        conversation_id: conversationId,
        event: "PreToolUse",
        payload: {
          tool_name: toolName,
          tool_use_id: event?.toolCallId ?? "",
          tool_input: input ?? {},
        },
      }),
      ...(signal ? { signal } : {}),
    });
    const text = await response.text();
    if (!response.ok || !text.trim()) return {};
    const body = JSON.parse(text);
    if (!body || typeof body !== "object" || body.ok !== true) return {};
    const decision = body.data && typeof body.data === "object" ? body.data : body;
    return decision && typeof decision === "object" ? decision : {};
  } catch (_error) {
    return {};
  }
}

export default function justAgentPermissionGate(pi) {
  pi.on("tool_call", async (event, ctx) => {
    const toolName = typeof event?.toolName === "string" ? event.toolName : "";
    const input = event?.input ?? {};
    const preTool = await runPreToolUse(event, toolName, input);
    if (preTool.block === true || preTool.permission_decision === "deny") {
      return {
        block: true,
        reason:
          (typeof preTool.reason === "string" && preTool.reason) ||
          (typeof preTool.permission_decision_reason === "string" && preTool.permission_decision_reason) ||
          "Just Agent：PreToolUse Hook 阻止了该工具调用",
      };
    }
    if (preTool.updated_input !== undefined) {
      event.input = preTool.updated_input;
    }
    if (READ_ONLY_TOOLS.has(toolName)) return undefined;
    if (!ctx || typeof ctx.ui?.confirm !== "function") {
      return { block: true, reason: "Just Agent 权限确认不可用，已按安全默认阻止该工具调用" };
    }
    const effectiveInput = event?.input ?? {};
    const payload = { justAgentPermission: 1, toolName, toolCallId: event?.toolCallId ?? "" };
    payload.toolInput = effectiveInput;
    const path = effectiveInput.path ?? effectiveInput.file_path ?? effectiveInput.file ?? effectiveInput.target;
    if (typeof path === "string") payload.path = path;
    if (typeof effectiveInput.command === "string") payload.command = effectiveInput.command.slice(0, 500);
    else if (typeof effectiveInput.script === "string") payload.command = effectiveInput.script.slice(0, 500);
    let confirmed = false;
    try {
      confirmed = await ctx.ui.confirm("Just Agent 权限确认", JSON.stringify(payload));
    } catch (_error) {
      return { block: true, reason: "Just Agent 权限确认失败，已按安全默认阻止该工具调用" };
    }
    if (confirmed === true) return undefined;
    return { block: true, reason: "Just Agent：用户或权限策略拒绝了该工具调用" };
  });
}
