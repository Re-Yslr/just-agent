# text-stats — 文本统计工作流节点示例

这是一个安装在插件文件夹里的**非内置工作流节点**，用于演示 Just Agent 的
workflowNodes 协议：纯 Node 标准库实现，不需要 npm install、node_modules、网络
或任何原生/动态库。产品主路径仍是 Rust + GPUI，Node 只在这个进程外插件里运行。

## 文件

- plugin.json：插件清单，声明节点类型、端口、参数 Schema 与入口方法。
- plugin.mjs：可执行 Node 脚本，按 JSONL 协议响应 initialize 与 workflow.invoke。
- selftest.mjs：离线自测，既验证纯函数，也真实 spawn plugin.mjs 走一遍协议。

## 安装与配置

1. 把整个 text-stats 目录复制到 Just Agent 的插件根目录（与其它 plugin.json 同级）；
   在仓库测试中可直接把 fixtures/plugins 或本示例所在目录交给插件发现与宿主。
2. 宿主会读取并校验 plugin.json，把节点类型 text-stats.summarize 注册进节点注册表，供 UI/引擎查询；
   节点面板等界面由工作流 UI 集成票接入。
3. 不需要 npm install；run 为 ["node", "plugin.mjs"]，Node 由产品内置运行时提供。
4. 不需要配置环境变量或网络权限；示例只统计输入文本。

## 节点与端口

- 节点类型 id：text-stats.summarize（带插件 id 前缀 text-stats.）
- 中文显示名：文本统计
- 输入端口：input（dataType text，multi false，唯一输入）
- 输出端口：summary（text）、stats（json）；两者都必须返回，不能多也不能少

## 参数

| 参数 | 类型 | 默认值 | 说明 |
|---|---|---|---|
| label | string | 文本统计 | 摘要前缀，1–40 字符 |
| includeWhitespace | boolean | false | 是否把空白字符计入“有效字符” |
| previewLength | integer | 40 | 预览保留的字符数（按 Unicode 码点），8–120 |

宿主调用前会用 just-flow-core 的同一份 Schema 校验子集补齐默认值并校验；本示例
自身也做了防御性默认值，方便直接调试。

## 调用与输出示例

宿主请求（stdout/stdin 上一行一个 JSON，method 默认 workflow.invoke）：

~~~json
{
  "type": "request",
  "id": 1,
  "method": "workflow.invoke",
  "params": {
    "nodeTypeId": "text-stats.summarize",
    "params": { "label": "周报", "includeWhitespace": false, "previewLength": 12 },
    "inputs": [{ "port": "input", "values": [{ "kind": "value", "text": "你好 世界\n第二行" }] }],
    "runId": "run-1",
    "nodeId": "node-1",
    "attemptId": "attempt-1",
    "idempotencyKey": { "runId": "run-1", "nodeId": "node-1", "attemptId": "attempt-1" }
  }
}
~~~

插件响应：

~~~json
{
  "type": "response",
  "id": 1,
  "result": {
    "outputs": [
      { "port": "summary", "signal": { "kind": "value", "text": "周报：7 个有效字符（总 9 个字符，2 行，其中 2 个非空行）；预览：你好 世界\n第二行" } },
      { "port": "stats", "signal": { "kind": "value", "text": "", "json": { "label": "周报", "includeWhitespace": false, "totalCharacters": 9, "countedCharacters": 7, "lines": 2, "nonEmptyLines": 2, "previewLength": 12, "preview": "你好 世界\n第二行", "truncated": false } } }
    ]
  }
}
~~~

插件在响应前可发一条即发即忘的 workflow.progress 通知；不影响结果。调用方只应
在 stdout 上读取 JSON 协议行，stderr 留给诊断，stdin 关闭即退出。

同一 (runId, nodeId, attemptId) 的重复调用由宿主运行时直接返回缓存结果，不会再次启动本脚本；
本示例本身无状态、对相同输入和参数输出确定，即使缓存淘汰后重跑也得到相同结果。

## 自测

在仓库根目录运行：

~~~text
node examples/workflow-plugins/text-stats/selftest.mjs
~~~

预期最后一行：

~~~text
text-stats selftest OK: 参数默认值、结构化输出与 LF-only Unicode 分帧均通过
~~~

自测会检查：manifest 与脚本端口一致、参数默认值与 includeWhitespace/previewLength
生效、多行统计、文本包含 U+2028/U+2029 时不被错误拆行、进度通知、真实子进程协议
往返，以及退出码为 0。