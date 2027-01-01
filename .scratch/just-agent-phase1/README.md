# Just Agent 开发工单与协调索引

这是 Just Agent 的工作流与阶段 0–1 工单入口。**任何实现票只在自己的 ticket/* 分支与独立 worktree 工作；只有 lead 审查后可合并 main。** 文档路径统一为 D:/Project/12.29 Just Agent/.scratch/just-agent-phase1/。

## 2026-12-30 新架构生效（用户已确认 Q1–Q24）

产品从普通聊天工作台升级为 Codex 式完成度 + pi 极简内核 + DSH 扩展性 + Rust 极致轻量的**会话式多代理工作流**：

- 每个 Workspace 恰有一张可编辑 **Workflow Map**；每个 **Agent Node** 是左侧一条独立普通对话（同样有完整会话历史和独立 pi 进程）；每图恰有一个 **Leader（首领）**，其余是角色。所有 Agent 都是普通对话，连线只定义沟通关系，普通聊天不触发图。
- 只有在地图右上角点「启动」才进入工作流。启动弹出轻量输入，默认“按已制定的计划开始执行”，作为用户消息发给首领。典型闭环：首领 → 分发 → 角色 1..n → 汇合 → 首领；按轮次内部对账，首领可继续多轮或最终答复完成。默认最多 32 轮。
- 分发节点向上游暴露工具，按目标名与数量精确匹配；全部目标恰好一条才一次性投递；无分发节点时普通输出原样广播。判断节点输出结构化 yes/no，未选出口发跳过；汇合输出带来源 FlowBatch；Loader 提供隐藏上下文；Relay 纯布线；旁路屏蔽语义按契约。
- 每个成功回合和运行结果写检查点；暂停/错误/关闭后可「继续」：**已完成对话与结果不变不重调，被中断对话只收到用户消息“继续”**，无对话步骤从最后检查点重算；停止是显式结束。应用重启不自动后台续跑。
- 第三方节点经现有 just-plugin-host JSONL 宿主加载，第一版必须有 Node 示例；不加载 Rust dylib。
- UI：左栏/地图同一批对话实时同步；顶部「对话｜地图」切换；双击空白建节点，中键拖画布、滚轮缩放、拖节点/连线、右键设首领/屏蔽/删除、每节点内部参数 inspector；子代理只在父节点附近周期渐显渐隐，不入图/轮次；设置简单分类+搜索不做仪表盘；空闲低占用目标沿用用户确认值（≤120 MiB、100 节点/200 边拖动缩放约 50fps+、空闲 CPU≈0）。

完整规范（优先级最高）：[GLOSSARY.md](../../GLOSSARY.md)、[ADR 0001](../../docs/adr/0001-workflow-map-engine.md)、[ADR 0002](../../docs/adr/0002-resumable-workflow-checkpoints.md)、[WORKFLOW-CONTRACT.md](WORKFLOW-CONTRACT.md)。共享写作与合并纪律见 [CONTRACTS.md](CONTRACTS.md)、[REVIEW-AND-MERGE.md](REVIEW-AND-MERGE.md)。

## 工单总表（唯一认领入口）

| ID | 标题 | Blocked by | 状态 | 详情 | 可复制提示词 |
|---|---|---|---|---|---|
| JA-01 | 可启动的 Codex 式 GPUI 骨架与共享契约 | 无 | 已合并 ea9aeed（UI 整改 a9c7032） | [issue](issues/01-foundation-codex-shell.md) | [prompt](prompts/01-foundation-codex-shell.md) |
| JA-02 | 持久化、范围规则与设置存储 | JA-01（已合并） | 已合并 6591059（含复审修复 d1e8313） | [issue](issues/02-store-and-scope-rules.md) | [prompt](prompts/02-store-and-scope-rules.md) |
| JA-03 | pi RPC 桥与运行生命周期 | 无 | 已合并 3a2d76b | [issue](issues/03-pi-rpc-bridge.md) | [prompt](prompts/03-pi-rpc-bridge.md) |
| JA-04 | Windows pwsh7 服务 | 无 | 已合并 d04b0e9 | [issue](issues/04-pwsh7-service.md) | [prompt](prompts/04-pwsh7-service.md) |
| JA-05 | 模型、提示词与权限服务 | JA-01、JA-02（已合并） | 进行中（会话5） | [issue](issues/05-provider-prompt-permission.md) | [prompt](prompts/05-provider-prompt-permission.md) |
| JA-06 | Skill/MCP 目录、分组与作用域 | JA-01、JA-02（已合并） | 进行中（会话6） | [issue](issues/06-skill-mcp-catalog.md) | [prompt](prompts/06-skill-mcp-catalog.md) |
| JA-07 | 任务、时间线、侧边对话 | JA-01、JA-02、JA-03（已合并） | 进行中（会话3） | [issue](issues/07-workbench-tasks-timeline-sidechat.md) | [prompt](prompts/07-workbench-tasks-timeline-sidechat.md) |
| JA-08 | 进程外插件宿主与贡献协议 | 无 | 已合并 b636062 | [issue](issues/08-plugin-host.md) | [prompt](prompts/08-plugin-host.md) |
| JA-09 | 电脑操作入口、设置与原生驱动骨架 | JA-01 | 已合并 3ba3556（含复审修复 3228df3） | [issue](issues/09-computer-use.md) | [prompt](prompts/09-computer-use.md) |
| JA-10 | 真实对话纵切、独立代理会话与聊天界面 | 01–05 已合并 | 等待 JA-05；2026-12-30 已改写 | [issue](issues/10-chat-vertical-slice.md) | [prompt](prompts/10-chat-vertical-slice.md) |
| JA-11 | 中文设置中心与模型提供商页面（含设置搜索） | 01、02、05 已合并 | 等待 JA-05；已补充设置搜索 | [issue](issues/11-settings-ui.md) | [prompt](prompts/11-settings-ui.md) |
| JA-12 | 集成、工作流端到端验收与文档 | JA-01..11 与 JA-13..18 全合并 | 最终集成，已改写 | [issue](issues/12-integration-and-acceptance.md) | [prompt](prompts/12-integration-and-acceptance.md) |
| JA-13 | 工作流核心模型、节点协议与校验 | 无（当前 main 即可） | 进行中（会话4，写入 just-flow-core） | [issue](issues/13-flow-core.md) | [prompt](prompts/13-flow-core.md) |
| JA-14 | 原生 GPUI 工作流地图画布与节点检视器 | JA-13 | 等 13 合并 | [issue](issues/14-flow-ui.md) | [prompt](prompts/14-flow-ui.md) |
| JA-15 | 工作流确定性执行引擎与可恢复状态机 | JA-13 | 等 13 合并 | [issue](issues/15-flow-engine.md) | [prompt](prompts/15-flow-engine.md) |
| JA-16 | 工作流地图与 Run 检查点持久化 | JA-13、JA-02 | 等 13 + 02 合并 | [issue](issues/16-flow-store.md) | [prompt](prompts/16-flow-store.md) |
| JA-17 | 进程外自定义工作流节点与示例 | JA-13、JA-08 | 等 13 合并 | [issue](issues/17-flow-plugin-nodes.md) | [prompt](prompts/17-flow-plugin-nodes.md) |
| JA-18 | 真实代理工作流网关、分发工具与继续执行 | JA-10、JA-13、JA-15、JA-06 | 等前置合并 | [issue](issues/18-flow-session-bridge.md) | [prompt](prompts/18-flow-session-bridge.md) |

## 依赖与 6 槽动态队列

1. **当前（2026-12-30 14:28）**：JA-02/09 已合并；会话3→JA-07、4→JA-13、5→JA-05、6→JA-06 进行中；会话1、2空闲待 JA-13 合并后接 JA-14/15。
2. **JA-02 合并后**：按空槽立即派 JA-05、JA-06、JA-07（以及先到先得完成后的依赖票）。
3. **JA-13 合并后**：JA-14（画布 UI）、JA-15（引擎）、JA-16（持久化，还须 02）、JA-17（插件节点，还须 08）依次占空槽派发。所有票都先看前置 merge(JA-XX) 提交是否在 main。
4. **JA-05 合并后**：JA-10、JA-11 可派；**JA-10 + JA-13 + JA-15 + JA-06 合并后** JA-18 可派。
5. **全部 01–11、13–18 合并且 12 验收通过后**：JA-12 集成收尾。任何时刻作者对话不超过 6 个（用户 2026-12-30 扩容）。

## 写路径与共享归属（硬纪律）

- 根 .gitignore、根 Cargo.lock、.scratch/**、原 docs 调研、**最终合并提交**：仅 lead。不要 stage/提交 Cargo.lock；不要改根 Cargo.toml（新 crates/* 自动加入 workspace）。
- just-contracts/**：仍只读（lead 批准修订才可改）。just-ui/**：JA-01 后只读；新 flow-ui 自建 just-flow-ui。
- crates/just-store/**：JA-02 →（合并后）JA-16 工作流扩展；别人不并行写它。
- crates/just-session/**：JA-10 →（合并后）JA-18 修订；JA-18 还独占新 crates/just-flow-bridge/** 与 extensions/just-flow-tools/**。
- crates/just-plugin-host/**、fixtures/plugins/**：JA-08 →（合并后）JA-17；JA-17 新 examples/workflow-plugins/**。
- crates/just-flow-core/** 仅 JA-13；just-flow-engine/** 仅 JA-15；just-flow-ui/** 仅 JA-14；just-flow-store 不存在（JA-16 在 just-store 里加 flow_* 表）。
- crates/just-app/**：JA-10 接入真实聊天 → JA-12 最终工作流集成；两者不能并行写 app。
- 其他旧票保持原 owner（just-settings=JA-05、just-catalog*/=JA-06、just-workbench*/+extensions/just-tasks=JA-07、just-settings-ui=JA-11、just-computer*/=JA-09）。发现别人 crate 缺接口：停并报告 lead，不越界改。

## 分支、worktree 与合并

- 所有 worktree 固定放 D:/Project/just tree/<编号-短名>；禁止放在 D:/Project 根。当前 02/09 旧分支与 worktree 已有提交，后续新票用新目录。
- 从最新 main 建分支 ticket/NN-短名；不切共享 main、不 push（无 remote）、不设置 remote、不自行 merge/rebase 别人分支。作者只提交本票允许路径与 conventional commits；完成后回报 branch、commit SHA、文件列表、逐条实际测试输出、偏差。
- lead 收到完成回报后按 [REVIEW-AND-MERGE.md](REVIEW-AND-MERGE.md) 做规范+规格双轴审阅：查看越界、逐条 spec、复跑验证；阻塞项退回同一作者原地修复；通过后 lead rebase 到当时 main、重跑、--no-ff merge，并单独提交生成的 Cargo.lock。未过审绝不合并。
- **中文合并说明（从下一次合并起）**：lead 的合并提交标题/正文及合并后的 Git 介绍一律使用中文，例如“合并 JA-14：原生 GPUI 工作流地图画布”；具体改动、验证结果与风险也用中文记录，不写只有英文的泛泛摘要。
- 没有实际合并 commit 不得称已合并；测试结果不得伪造/估计。

## 下一轮起生效的工程要求（用户 2026-12-30 指示）

本轮正在运行的 JA-05/06/07/13 不追发、不打断；**从下一轮派发开始**，每份提示词开头加入以下规则（完整版见 CONTRACTS.md §10）：

- 先从 pi、Codex、DSH、OpenCode 等已有项目寻找灵感，借鉴经过验证的设计，不凭空造轮子，也不照搬无关复杂度。
- 保持纯 Rust 原生（GPUI UI，不引入 Electron/Tauri/WebView 或把其它语言运行时带入主路径；Node 仅限既有 pi/进程外插件边界）。
- 交付优雅、边界清楚，复用 just-ui 与 just-contracts，不重复造基础设施；质量优先于速度。
- lead 合并后的 Git 介绍与提交说明用中文写。

## 当前状态（2026-12-30 14:27 local）

- 已完成合并：JA-01（含 UI 整改 a9c7032）、JA-03、JA-04、JA-08、**JA-02（6591059）**、**JA-09（3ba3556）**；Cargo.lock 以 a83b8ec 单独提交。合并后全量 workspace 测试 **204 passed / 0 failed**，cargo fmt --all -- --check exit 0，cargo clippy --workspace --all-targets --offline -- -D warnings exit 0。
- JA-02 与 JA-09 初审阻断已修复，四份复审（各票 spec + standards）均通过并建议合并；rebase 到最新 main 后合并。
- 当前 4 个作者槽忙：会话4 → JA-13（crates/just-flow-core 正在写入）；会话5 → JA-05；会话6 → JA-06；会话3 → JA-07。会话1、2 空闲，待 JA-13 合并后优先接 JA-14/15。按用户要求新增的会话5、6已创建并命名。
- 下一步：JA-13 合入后按空槽放行 JA-14、JA-15（随后 JA-16、JA-17）；JA-05 合并后放行 JA-10、JA-11；JA-06 + JA-10 + JA-13 + JA-15 合并后放行 JA-18；最后 JA-12 集成。
- 详细派发与修复记录见 [DISPATCH-WORKFLOW.md](DISPATCH-WORKFLOW.md) 和 [REVIEW-AND-MERGE.md](REVIEW-AND-MERGE.md)。

## 怎么用这些文件

1. 只认领一张票并读对应 issue（可复制 prompt 已自包含该 issue 和上下文）。
2. 满足 Blocked by 后按 prompt 创建独立 worktree 开工；前置未合就停并回报。
3. 完成后回报 lead；由 lead 审阅、合并并更新本文件、manifest 和 REVIEW。
4. 旧阶段 0–1 历史派发记录在 DISPATCH.md、ROUND2-DISPATCH.md、DISPATCH-WAVE2.md；术语以 GLOSSARY.md 为准，旧文档若冲突以新 WORKFLOW-CONTRACT 为准。
