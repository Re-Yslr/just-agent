# 可直接复制给其他对话的完整提示词 — JA-15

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
    git worktree add "D:/Project/just tree/15-flow-engine" -b ticket/15-flow-engine main
    cd "D:/Project/just tree/15-flow-engine"
    git status --short

前置未合就停并回报“前置未合，未开工”；不要从别的分支/worktree 抄代码。

## 完整工单规范（与仓库 issue 文件一致）

**工单 ID：** JA-15
**Blocked by：** JA-13（合并后）
**计划波次：** 5（新工作流核心）
**状态：** 等待 JA-13 合并

## What to build（目标）

实现用户确认的会话式多代理工作流调度：首领—角色闭环、分发工具/轮次、汇合、判断、加载、旁路、上限、暂停停止与从检查点继续；把语义集中在一个可验证状态机。

## 允许修改的文件、目录与接口边界

- crates/just-flow-engine/**（新建，唯一所有者）

纯 Rust 引擎/状态机库，依赖 just-flow-core；用注入的 runtime/repository 端口测试。不得直接依赖 gpui、just-pi、just-plugin-host、just-store 或子进程；提供 in-memory 测试替身即可。

## 禁止修改范围

不改 just-flow-core、just-app、store/pi 等；不实现 SQLite、UI、真实模型/供应商网络请求。不要提交 Cargo.lock。

## 前置依赖

JA-13（合并后）。不到交付时点不要开工；缺前置 crate/API 时停并报告，不自行拉分支或改别人 crate。

## 交付内容（验收对象）

1. 公开 Engine API：start（校验并创建 Run/快照、首领启动消息）、pause/stop/continue、投递代理/判定/插件结果或等待用户交互的继续点、查询投影状态。语义按 WORKFLOW-CONTRACT §4–§5；控制函数在 fake 下同步、确定性可测，不依赖 UI 线程。
2. 调度：启动只触发首领；普通输出按有效图广播并累积；首领无分发调用而给最终答复，并在已触发分支全部解析后 Completed；调用分发工具先收草稿，全部目标恰好各一条才一次性交付新 round_id 的提示词；未知/重复即时返回可纠正错误，回合结束仍缺发则 Interrupted 并保留草稿，不向任何目标发送；插件/判定失败要让 Run 可继续。默认最多 32 轮可配置，达到上限进入安全点并带原因，不静默截断。
3. Merge 按同一 round_id 等齐有效入边，输出带稳定来源顺序的 FlowBatch；Skipped 不入批且不计等待；全跳过输出 Skipped；失败入边使节点阻塞。Judge 只把原值副本送对应 yes/no 口、另一口发 Skipped，结构化解析失败最多重试一次，仍失败中断，不默认 no。Loader 每次激活前按边序注入上下文贡献；Relay 透传；Bypass 与有效图规则按契约 §2.3。
4. AgentRuntime 返回 WaitingForUser/审批时仅阻塞该节点及下游，其它独立分支继续；用户回答后恢复。错误/回合中断让 Run 进入 Interrupted 并保留已完成状态。
5. 检查点：每成功回合/完整 dispatch/merge/judge/loader 贡献/插件结果在交给下游前经 repository 原子写入；attempt 幂等。Continue 严格按 ADR 0002：已完成节点/对话结果不重调；被中断 Agent 请求带 continue_interrupted 语义（网关据此向同一对话发用户消息“继续”）；没有对话的未完成步骤从最后检查点重算一次。重复 Continue/重复回调不产生重复下游交付。
6. Pause 在安全点暂停（当前已发起的代理回合完成并检查点后），Continue 恢复调度不重发已完成；Stop 请求取消并进入 Stopped 不再继续；每图仅一活跃 Run 由 repository 约束。
7. 测试用 fake repository/runtime/plugin/judge/clock：首领+两角色至少两轮后完成；无 dispatch 广播；dispatch 漏发/重复/未知/中断草稿继续；Merge 乱序/跳过/全跳过/失败；Judge yes/no/无效两次失败；Loader 顺序与非用户气泡；Bypass；独立分支在用户等待时继续；暂停/停止；断点继续只对中断对话发继续且完成对话调用次数不增；轮次上限；重复回调幂等。记录所有交付/调用次数。
8. README 说明状态机、端口契约实现、给持久化/网关/集成的接入顺序；日志/投影足以让 UI 解释每个节点状态。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test --offline -p just-flow-engine 全过；cargo clippy --offline -p just-flow-engine --all-targets -- -D warnings。
- [ ] git diff --name-only main...HEAD 只在 crates/just-flow-engine/。
- [ ] 测试覆盖上述核心路径与断点继续不重跑；无 TODO 占位或假通过。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0。

    cargo fmt --all -- --check
    cargo test --offline -p just-flow-engine
    cargo clippy --offline -p just-flow-engine --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 分支与提交要求

- 只从最新 main 开仓库外 worktree；分支 ticket/15-flow-engine，路径 D:/Project/just tree/15-flow-engine。不切共用 main 工作树。
- 只提交允许路径；不 push、不设置 remote、不自行 merge 或 rebase 别人分支。
- 不 stage/提交 Cargo.lock；不提交构建产物、.runtime、临时文件。
- 提交用小写 conventional commit 且含 (JA-15)。建议：feat(flow-engine): implement leader dispatch and round state machine；feat(flow-engine): add merge judge loaders bypass and checkpoints；test(flow-engine): cover rounds failures resume and continue。
- 完成后回报：工单号、分支/worktree、commit SHA 列表、文件列表、逐条实际验证输出、偏离/风险。未通过照实报 FAIL。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md：先查路径越界，再逐条验收并复跑。审阅通过后 lead rebase 并 --no-ff merge。

## 完成回报格式（必须）

① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA 列表；④ git diff --name-only main...HEAD；⑤ 每条验证命令原文与实际结果（包括通过/失败数，命令无法运行的说明原因）；⑥ 偏离工单、未解决风险、阻塞。未实际跑的写“未跑”，不得编造。

完成后等待 lead 审查；不要自行合并到 main。
