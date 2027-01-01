# fixtures/workbench

JA-07 的只读示例数据；测试通过 `include_str!` 加载它们，不依赖网络或真实模型。

- `tasks.json`：`{ conversation_id, tasks: Task[] }`，5 个任务组成一棵合法树（含进行中、阻塞、已完成与嵌套子任务），用于任务树/进度汇总测试与 UI 预览。
- `timeline_events.json`：`{ conversation_id, events: [{ at_ms, message_id?, event }] }`，`event` 是原始 pi RPC 事件（可直接 `PiEvent::from_value`）；包含两轮：第一轮用户消息、流式思考、`edit` 工具成功（`durationMs: 25`、`args.path`）与助手回复；第二轮 `bash` 工具失败与错误事件。用于 `TimelineProjector`/`Timeline` 的投影、筛选、折叠与重建测试。
- `sidechat.json`：示例来源锚点 `{ kind: "completed_user_message", entry_id: "entry-user-1" }` 与示例标题，用于 `SidechatAnchor` 反序列化与侧边对话测试。

这些文件不是运行时数据库快照，不包含真实用户数据或凭据。
