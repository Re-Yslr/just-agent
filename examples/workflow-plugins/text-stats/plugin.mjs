// Just Agent workflow node example: 文本统计（纯 Node 标准库，无第三方依赖）。
// 协议：stdin/stdout 每行一个 JSON 对象；只按 LF (0x0a) 分帧，兼容字符串中的 U+2028/U+2029。
import process from "node:process";

export function normalizeParams(raw) {
  const value = raw && typeof raw === "object" ? raw : {};
  return {
    label: typeof value.label === "string" ? value.label : "文本统计",
    includeWhitespace: typeof value.includeWhitespace === "boolean" ? value.includeWhitespace : false,
    previewLength: typeof value.previewLength === "number" ? Math.trunc(value.previewLength) : 40
  };
}

export function computeStats(text, rawParams) {
  const params = normalizeParams(rawParams);
  const source = typeof text === "string" ? text : "";
  const characters = [...source];
  const totalCharacters = characters.length;
  const countedCharacters = params.includeWhitespace
    ? totalCharacters
    : characters.filter((character) => !/\s/u.test(character)).length;
  const lines = source.length === 0 ? 0 : source.split(/\r\n|\r|\n/).length;
  const nonEmptyLines = source.length === 0
    ? 0
    : source.split(/\r\n|\r|\n/).filter((line) => line.trim().length > 0).length;
  const preview = characters.slice(0, params.previewLength).join("");
  const truncated = totalCharacters > params.previewLength;
  return {
    label: params.label,
    includeWhitespace: params.includeWhitespace,
    totalCharacters,
    countedCharacters,
    lines,
    nonEmptyLines,
    previewLength: params.previewLength,
    preview,
    truncated
  };
}

export function buildOutputs(text, rawParams) {
  const stats = computeStats(text, rawParams);
  const preview = stats.preview + (stats.truncated ? "…" : "");
  const summary =
    stats.label + "：" + stats.countedCharacters + " 个有效字符（总 " + stats.totalCharacters +
    " 个字符，" + stats.lines + " 行，其中 " + stats.nonEmptyLines +
    " 个非空行）；预览：" + preview;
  return [
    { port: "summary", signal: { kind: "value", text: summary } },
    { port: "stats", signal: { kind: "value", text: "", json: stats } }
  ];
}

export function handleInvoke(id, params, send) {
  const requestParams = params.params && typeof params.params === "object" ? params.params : {};
  const inputs = Array.isArray(params.inputs) ? params.inputs : [];
  const input = inputs.find((entry) => entry && entry.port === "input");
  const values = input && Array.isArray(input.values) ? input.values : [];
  const first = values[0];
  let text = "";
  if (first && first.kind === "value" && typeof first.text === "string") {
    text = first.text;
  } else if (first) {
    throw new Error("input 端口需要 kind=value 且带字符串 text 的信号");
  }
  const outputs = buildOutputs(text, requestParams);
  send({
    type: "notification",
    method: "workflow.progress",
    params: {
      nodeTypeId: params.nodeTypeId,
      runId: params.runId,
      nodeId: params.nodeId,
      attemptId: params.attemptId,
      message: "正在统计文本"
    }
  });
  send({ type: "response", id, result: { outputs } });
}

function isMainModule() {
  return process.argv[1] && process.argv[1].replace(/\\/g, "/").endsWith("/plugin.mjs");
}

if (isMainModule()) {
  let initialized = false;
  let pending = Buffer.alloc(0);

  function send(message) {
    process.stdout.write(JSON.stringify(message) + "\n");
  }
  function fail(id, code, message) {
    send({ type: "error", id, error: { code, message } });
  }
  function handleMessage(message) {
    const { id, method, params = {} } = message;
    if (method === "initialize") {
      initialized = true;
      return;
    }
    if (method === "workflow.invoke") {
      if (!initialized) {
        if (id !== undefined) fail(id, "not_initialized", "text-stats: 请先发送 initialize");
        return;
      }
      try {
        handleInvoke(id, params, send);
      } catch (error) {
        if (id !== undefined) fail(id, "invalid_request", String(error && error.message ? error.message : error));
      }
      return;
    }
    if (id !== undefined) fail(id, "method_not_found", "text-stats: 未知方法 " + String(method));
  }

  process.stdin.on("data", (chunk) => {
    pending = Buffer.concat([pending, chunk]);
    let newlineIndex;
    while ((newlineIndex = pending.indexOf(0x0a)) !== -1) {
      let line = pending.subarray(0, newlineIndex);
      pending = pending.subarray(newlineIndex + 1);
      if (line.length > 0 && line[line.length - 1] === 0x0d) {
        line = line.subarray(0, line.length - 1);
      }
      if (line.length === 0) continue;
      let message;
      try {
        message = JSON.parse(line.toString("utf8"));
      } catch (error) {
        process.stderr.write("text-stats: 忽略非法 JSON 行：" + error.message + "\n");
        continue;
      }
      handleMessage(message);
    }
  });
  process.stdin.on("end", () => process.exit(0));
}
