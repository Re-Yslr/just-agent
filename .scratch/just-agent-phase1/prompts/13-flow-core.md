# 可直接复制给其他对话的完整提示词 — JA-13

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
    git worktree add "D:/Project/just tree/13-flow-core" -b ticket/13-flow-core main
    cd "D:/Project/just tree/13-flow-core"
    git status --short

前置未合就停并回报“前置未合，未开工”；不要从别的分支/worktree 抄代码。

## 完整工单规范（与仓库 issue 文件一致）

**工单 ID：** JA-13
**Blocked by：** 无（当前 main 即可；不依赖未合票）
**计划波次：** 4（新工作流基座）
**状态：** 可派发/看 manifest

## What to build（目标）

建立所有工作流 crate 共用的纯领域模型与校验，让 UI、引擎、存储、插件与会话网关不需要各自复制 DTO。

## 允许修改的文件、目录与接口边界

- crates/just-flow-core/**（新建，唯一所有者）

纯 Rust 库，只依赖 serde/serde_json。提供共享图模型、节点/端口描述、FlowValue/FlowBatch/信封、Run/节点运行状态、检查点/轮次类型、校验与端口 trait。

## 禁止修改范围

禁止 IO、数据库、GPUI、网络、子进程、访问用户目录；不改 just-contracts/just-ui/根文件；不实现调度引擎或 UI。不要提交 Cargo.lock。

## 前置依赖

无（当前 main 即可；不依赖未合票）。不到交付时点不要开工；若合并后的 main 缺少前置 crate/API，停下来报告，不要自行拉别的分支或改别人的 crate。

## 交付内容（验收对象）

1. FlowValue（文本+可选 json+附件引用+Skill/MCP 引用）、FlowBatch/条目来源、带 run_id/可选 round_id/源节点端口/序号的边信封，以及 Value/Skipped/Failure 信号类型。字段设计要序列化稳定、可比较、可测试。
2. 图文档：schema_version、revision、唯一 leader_node_id、节点/边集合与稳定 ID。节点种类覆盖 agent/loader/relay/dispatch/merge/judge/plugin；配置含 loader 四种子类型、dispatch 有序唯一 Agent 目标、judge 条件与可选模型；节点含名称、位置、enabled。Agent 节点以 conversation_id 一对一绑定对话，不复制模型设置。
3. 端口描述协议：内置与第三方同一结构（端口名、数据类型、multi、说明）；定义内置节点端口（Agent input/context/output；Loader context；Dispatch 动态目标口；Merge input/output；Judge input/yes/no；Relay input/output）。默认输出可 fan-out、输入可多连，唯一端口显式声明。
4. 参数 JSON Schema 校验的纯实现（至少 object 根、required、default、type 的 string/number/integer/boolean/object/array、enum、最小/最大、字符串长度；未知字段策略要文档化）供内置与插件节点共用，错误是带字段路径的中文诊断。
5. 图校验 validate_graph：首领存在且为启用 Agent、名称非空且地图内唯一、边端点存在、类型兼容、multi=false 输入/唯一端口不重复、dispatch 目标为同图 Agent 且有序不重复、无悬空动态端口。允许环。输出结构化诊断列表（可定位 node/edge 与 code），不 panic。
6. Effective Graph：按 enabled 求执行图。单入单出且类型兼容的旁路节点（relay 等）把上游直连下游并标 Bypass；无法一一对应的禁用节点连同相关数据边移除，不产生输出也不计入下游等待。保留 UI 显示旁路/屏蔽所需信息。
7. 轮次与检查点纯辅助：Dispatch 草稿槽校验（未知/重复/缺失/成功）、同一 round_id 的 Merge 输入聚合（有序、跳过排除、全跳过输出 Skipped）、Judge 结构化 yes/no+reason 的解析验证（无效结果显式错误）；不要吞错默认 no。
8. 端口 trait 草案 FlowRepository、AgentRuntime、JudgeRuntime、PluginRuntime（通常放 ports 模块）要能支撑：保存/加载图与 Run、追加原子检查点、执行一次代理回合/继续、判定条件、第三方节点调用、幂等 attempt。签名须文档化并配 fake 证明可用于动态分发（如对象安全或枚举分发）。
9. 完整单元测试：环合法、坏图诊断、dynamic ports、bypass 重连/移除、batch merge 顺序与 skipped、dispatch 漏发/重发/未知、judge 解析、schema 校验；crate README 给其他票的 API 指引。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test --offline -p just-flow-core 全过；cargo clippy --offline -p just-flow-core --all-targets -- -D warnings。
- [ ] crate 不依赖 gpui/rusqlite/just-pi/just-store/just-flow-engine；git diff --name-only main...HEAD 只在 crates/just-flow-core/。
- [ ] 覆盖 WORKFLOW-CONTRACT §2–§6 的类型和上述测试，无 TODO 占位。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0。

    cargo fmt --all -- --check
    cargo test --offline -p just-flow-core
    cargo clippy --offline -p just-flow-core --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 分支与提交要求

- 只从最新 main 开一个仓库外 worktree；分支名 ticket/13-flow-core，路径 D:/Project/just tree/13-flow-core。不切共用的 main 工作树。
- 只提交本工单允许路径的改动。不 git push、不设置 remote、不自行 merge 或 rebase 别人的分支。
- 不 stage 或提交 Cargo.lock；不要提交构建产物、.runtime、临时文件。
- 提交信息用小写 conventional commit 且含 (JA-13)。建议：feat(flow-core): add workflow graph and value protocol；feat(flow-core): add validation bypass and schema checks；test(flow-core): cover graph validation and round primitives。
- 完成后回报：工单号、分支名、worktree 路径、每个 commit SHA、变更文件列表、逐条验证命令与真实结果、偏离/未解决风险。未通过照实报 FAIL，不要声称通过。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md 的清单审：先查 git diff --name-only main...HEAD 是否越界；再逐条对照验收标准；再跑验证命令。审阅通过后由 lead rebase 到当时 main，再 --no-ff merge（不 force-push）。

## 完成回报格式（必须）

① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA 列表；④ git diff --name-only main...HEAD；⑤ 每条验证命令原文与实际结果（包括通过/失败数，命令无法运行的说明原因）；⑥ 偏离工单、未解决风险、阻塞。未实际跑的写“未跑”，不得编造。

完成后等待 lead 审查；不要自行合并到 main。
