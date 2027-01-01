# 可直接复制给其他对话的完整提示词 — JA-18

> 把下面整段复制到一个全新的独立作者对话。它自包含，不依赖协调者上下文。

---

你是 Just Agent 项目的一名独立实现 agent，只负责本工单。

## 产品与当前仓库上下文

- Just Agent 是 Windows 11 x64 上 Rust + GPUI 的原生中文 AI 工作台；不引入 Electron/WebView；内置 Node 24 与固定 pi 1.12.0，经 pi RPC/扩展驱动；界面保持 Codex 式左侧单栏 + 中央对话 + 默认收起 Review，低占用、中文优先。
- 用户已批准新工作流方向：一个 Workspace 一张可编辑的工作流地图，地图上的每个 Agent Node 对应左侧一条独立普通对话，其中一个是首领；只有地图上点「启动」才进入工作流，首领可通过分发工具派任务，角色返回后汇合给首领，首领多轮协调直到结束；支持判断、加载、旁路、可扩展进程外节点、暂停/停止/中断后继续。详细规范在仓库 GLOSSARY.md、docs/adr/0001-workflow-map-engine.md、docs/adr/0002-resumable-workflow-checkpoints.md 与 .scratch/just-agent-phase1/WORKFLOW-CONTRACT.md；本工单若与共享契约冲突，停止并报告 lead，不得自行扩展 scope。
- 仓库在 D:/Project/12.29 Just Agent（共享 main，唯一集成分支，无 remote）。main 已有 JA-01/03/04/08 等合并；JA-02/09 等状态以 git log --oneline -20 main 和 .scratch/just-agent-phase1/manifest.json 为准。
- 所有实现票在独立分支/worktree 工作；不得在 main 工作树改代码，不得 push、设置 remote、自行 merge 或 rebase 别人的分支。Cargo.lock 由 lead 统一管理，任何作者不得 stage 或提交它（cargo 改了它就不要加入提交）。
- 只允许写本工单列出的路径；禁止改根 Cargo.toml、.gitignore、docs、.scratch、其他 crate。发现契约缺项或必须越界时停工报告 lead。
- 验证从简：每个验收命令各跑一次得到 0 即可，不做冗长报告或额外压测；未通过如实 FAIL。并行窗口下 main 或 git worktree list 新增别人提交是正常现象，不要等待、reset 或介入别人 worktree；只在自己的分支提交。

## 开始前与分支命令（Windows PowerShell）

先确认仓库状态与前置合并，再建独立 worktree。若目录/分支已存在，停下来报告，不要删除或复用。

    cd "D:/Project/12.29 Just Agent"
    git status --short --branch
    git log --oneline --decorate -25 main
    git worktree add "D:/Project/just tree/18-flow-session-bridge" -b ticket/18-flow-session-bridge main
    cd "D:/Project/just tree/18-flow-session-bridge"
    git status --short

前置未合就停并回报“前置未合，未开工”；不要从别的分支/worktree 抄代码。

## 完整工单规范（与仓库 issue 文件一致）

**工单 ID：** JA-18
**Blocked by：** JA-10、JA-13、JA-15、JA-06（均已合并）
**计划波次：** 7（工作流接通真实会话）
**状态：** 等待 JA-10/13/15/06 合并

## What to build（目标）

让首领与角色真的在各自独立对话里运行工作流：分发工具真正暴露给模型、错误可纠正、加载内容不冒充用户消息、等待审批不谎报完成，并严格实现中断后只给被中断对话发「继续」。

## 允许修改的文件、目录与接口边界

- crates/just-flow-bridge/**（新建，唯一所有者）
- crates/just-session/**（在 JA-10 合并基座上扩展；唯一写者）
- extensions/just-flow-tools/**（新建）
- fixtures/workflow/**（新建）

实现 just-flow-core 的 AgentRuntime 与 JudgeRuntime 端口，把引擎的代理回合/继续/判定请求接到真实 just-session + just-pi 独立对话；分发工具与加载上下文用 pi 的公开扩展/RPC API 接入。可依赖 just-session/just-pi/just-settings/just-catalog/just-store，但不改这些除 just-session 的既有公共行为；不直接改 UI 或引擎。

## 禁止修改范围

不改 just-flow-core/just-flow-engine/just-flow-ui/just-app/just-store/其他 crate 或根文件；不 fork 或改安装的 pi 源文件；不发真实外网模型请求，测试用 fake pi 进程/事件；不把模型密钥写日志；不要提交 Cargo.lock。

## 前置依赖

JA-10、JA-13、JA-15、JA-06（均已合并）。不到交付时点不要开工；缺前置 API 时停并报告，不要复制共享 DTO 或改别人 crate。

## 交付内容（验收对象）

1. 检查已合并 just-session 与已安装 pi 1.12.0 的公开扩展/RPC 文档，记录实际机制（README 写清）。实现 AgentRuntime：按 AgentTurnRequest 的 conversation_id 驱动同一持久对话一次完整回合；把输入（启动说明/角色分到提示词/汇合 FlowBatch）送入该对话，收集最终 assistant 输出为 FlowValue；不新建临时会话替代角色对话。多个角色对话独立可并行，每个会话遵守既有单 pi 进程与生命周期。
2. 隐藏上下文：把 Loader Prompt/文件文本/技能说明作为上下文贡献注入本次回合而不成为用户气泡；文件每次激活读取当时内容，记录快照摘要/文本供追溯；Skill/MCP 引用通过 just-catalog 有效 overlay 启用对应能力（MCP 只接入工具，不灌其 schema 文本）。不能注入时明确报错，不伪装成功。
3. 分发工具通道：为拥有出边连到 Dispatch 的 Agent 暴露命名清晰的分发工具（与引擎 round 草稿一致）；提交 (target_name,prompt) 经本地受控通道到 bridge/engine，校验结果（已接受/未知目标/重复填槽/错误）反馈给模型，使模型能在同一回合纠正。不得直接给目标角色发消息；只有引擎验证全部目标恰好各一条后一次交付。无分发节点时绝不暴露该工具；多个 Dispatch 节点工具名可区分。
4. 与引擎端口对齐实现完整回合结果：Completed(text)、WaitingForUser（审批/追问/extension UI，携带关联 id 与提示但不把授权当已通过）、Interrupted（取消/进程中断/回合未到 agent_settled）。审批/追问回答后能继续同一对话；Completed 只以 agent_settled 或可靠 fake 终态为准。支持取消/Stop 信号并清理状态；不谎报完成。
5. 继续语义：AgentRuntime 对 continue_interrupted 请求不重发原任务，而是在同一会话发送用户消息文本“继续”，并把该回合结果照常返回；已 completed 的会话不调用/不追加消息。确保应用重启后可以从重构的 just-session 恢复同一会话；若会话进程无法恢复，结构化报告给引擎/UI，不静默新建对话。
6. JudgeRuntime：用配置的模型（默认继承全局模型）做无工具的一次判定，把用户条件与待判结果放好，严格解析 {verdict:yes|no,reason}；无效最多一次重试，仍无效返回错误（引擎不默认 no）。与 UI 的审批/运行状态事件可订阅；测试可注入 fake pi 输出固定结构化结果。
7. 实际 pi 工具桥：extensions/just-flow-tools/** 是一个符合已安装 pi 扩展 API 的 Node 包/脚本（遵循现有 just-tasks 扩展模式），启动时通过本地受控 IPC（命名管道或仅回环地址端口，并带会话/能力令牌）与应用通信；插件/扩展代码不读写模型密钥、不直接改图，只提交分发调用并显示回执。README 说明如何被 just-session 注入到会话（例如 overlay/extra args），确保只对当前有 Dispatch 的会话暴露工具。
8. 测试 fixtures/workflow：fake pi 脚本或事件源能模拟（a）普通完成流；（b）调用分发工具+未知/重复纠正+最终补齐；（c）未完成即断→继续收到文本“继续”；（d）审批等待后回答继续；（e）判定 yes/no/无效一次再失败。集成测试可用真实 just-flow-engine + 内存 repository + fake pi 跑首领+两角色小流程；无需真实网络/API key。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test --offline -p just-flow-bridge -p just-session 全过（若新增 crate）；cargo clippy --offline -p just-flow-bridge -p just-session --all-targets -- -D warnings；just-pi 相关既有测试不回归（测试可通过 fake pi）。
- [ ] git diff --name-only main...HEAD 只在允许路径；不改已安装 pi 或外部用户目录。
- [ ] 测试证明：分发工具仅在连接 Dispatch 时暴露且错误可纠正、不提前投递；加载内容不是用户消息；等待审批不完成；继续只发“继续”且完成对话调用次数不变；判定无效按规则报错。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0。若 fake pi 需要 Node，请将实际命令与结果写入汇报。

    cargo fmt --all -- --check
    cargo test --offline -p just-flow-bridge -p just-session
    cargo clippy --offline -p just-flow-bridge -p just-session --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 分支与提交要求

- 从最新 main 开仓库外 worktree：ticket/18-flow-session-bridge，路径 D:/Project/just tree/18-flow-session-bridge。不切共用 main。
- 只提交允许路径；不 push、不设置 remote、不自行 merge/rebase 别人分支。
- 不 stage/提交 Cargo.lock；不提交构建产物、node_modules、.runtime、临时文件。
- conventional commits 含 (JA-18)。建议：feat(flow-bridge): wire agent turns and judgement to real sessions；feat(flow-tools): expose dispatch tools through a pi extension bridge；feat(session): support hidden context and continue turns；test(flow-bridge): cover dispatch wait interrupt continue and judge。
- 完成后回报：工单号、分支/worktree、commit SHA、文件、逐条真实验证输出、偏离/风险。失败照实写。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md：先查路径越界，再逐条验收并实跑。特别审分发工具不绕过引擎、继续不重跑完成对话、等待审批语义。通过后 lead rebase + --no-ff merge。

## 完成回报格式（必须）

① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA 列表；④ git diff --name-only main...HEAD；⑤ 每条验证命令原文与实际结果（包括通过/失败数，命令无法运行的说明原因）；⑥ 偏离工单、未解决风险、阻塞。未实际跑的写“未跑”，不得编造。

完成后等待 lead 审查；不要自行合并到 main。
