# 可直接复制给其他对话的完整提示词 — JA-07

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
    git worktree add "D:/Project/just tree/07-workbench-tasks-timeline-sidechat" -b ticket/07-workbench-tasks-timeline-sidechat main
    cd "D:/Project/just tree/07-workbench-tasks-timeline-sidechat"
    git status --short

前置未合就停并回报“前置未合，未开工”；不要从别的分支/worktree 抄代码。

## 完整工单规范（与仓库 issue 文件一致）

**工单 ID：** JA-07
**Blocked by：** JA-01、JA-02、JA-03（均已合并）
**计划波次：** Wave 3
**状态：** 等待前置合并（blocked）

## What to build（目标）

落地 DSH 的三大工作台体验基础闭环：可维护的任务计划及模型可调用的任务工具、由 pi 事件投影出的时间线、与主列表隔离的侧边对话。

## 允许修改的文件、目录与接口边界

- crates/just-workbench/**（新建，唯一所有者）
- crates/just-workbench-ui/**（新建，唯一所有者）
- extensions/just-tasks/**（新建，唯一所有者）
- fixtures/workbench/**

**接口边界：** 依赖 store 任务 API 与 just-pi 的 PiEvent（读实际 API 并适配；可写 From）。UI 不改 just-ui；JA-12 负责接线。扩展遵循本机 pi extension docs（extensions.md）。

## 禁止修改范围

不改 just-contracts/store/pi 等其他 crate、根文件、docs、.scratch；不要改数据库 schema（用 store 的 task 接口；不足报告）；不真实调用模型网络；不要提交 Cargo.lock。

## 前置依赖

JA-01、JA-02、JA-03（均已合并）。不到交付时点不要开工；如果合并后的 main 缺少前置 crate/API，停下来报告，不要自行拉别的分支或改别人的 crate。

## 交付内容（验收对象）

1. crates/just-workbench：TaskService 用 store 的任务数据做 create/update/list/delete，字段有 id、conversation_id、parent_id、title、status(pending/in_progress/blocked/done)、done/total、note/details、时间；父子树/进度汇总/环检测；状态变化发可订阅事件；纯逻辑可测。
2. extensions/just-tasks：最小 pi 扩展，注册给模型的任务工具（just_task_create / just_task_update / just_task_list），参数 schema、简短说明、调用后把 JSON 发给本地桥（接口可注入或环境变量端点，必须写 README）；不要依赖未公开的 dsh API。提供至少 1 个假桥的 Node 自测脚本。可用本地 HTTP 或同机命名管道，协议写清。
3. TimelineProjector：输入 just-pi 的归一事件 + 会话消息元数据，产生有序 TimelineEntry{id,conversation_id,phase,title,status,started_at,ended_at,tool_name?,tool_summary?,file_path?,error?,counts?,children}；覆盖用户消息、思考块（折叠标签）、工具调用（运行/成功/失败/耗时）、文件改动、错误与轮次；可丢弃重建，不复制消息全文到 DB。支持筛选全部/错误/文件。
4. SidechatService：从某条已完成用户/助手消息或 turn 边界创建 origin=Side{…} 的子会话语义；子会话不出现在主会话列表；记录来源；提供保存为主会话的转换（改 origin Main）。实际 fork 调用可通过传入的 Pi fork 回调完成；测试用内存 fake。
5. crates/just-workbench-ui：三块嵌入 GPUI 视图：TaskBoard（树/看板、状态色、增改刷新、进度）、Timeline（分组时间轴、状态、过滤、折叠展开）、SidechatPanel（对话气泡、输入框、保存为主会话按钮）。全中文，用 just-ui 基础组件；给 JA-12 接进右侧 tabs。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test -p just-workbench -p just-workbench-ui 全过；clippy -D warnings。
- [ ] 测试至少：任务树合法/环拒绝/进度汇总；事件序列到时间线条目（含错误/工具/文件）正确；sidechat 不在主列表；取消/重启后重建可重复。
- [ ] extension 的 Node 测试通过；能打印注册的工具 schema；git diff --name-only main...HEAD 仅在允许路径。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0（注释是人工检查步骤）。

    cargo fmt --all -- --check
    cargo test -p just-workbench -p just-workbench-ui
    cargo clippy -p just-workbench -p just-workbench-ui --all-targets -- -D warnings
    node extensions/just-tasks/test.mjs   # 若选 Node 自测；命令写进 README
    git diff --name-only main...HEAD

## 分支与提交要求

- 只从最新 main 开一个仓库外 worktree；分支名 ticket/07-workbench-tasks-timeline-sidechat，路径 D:/Project/just tree/07-workbench-tasks-timeline-sidechat。不切共用的 main 工作树。
- 只提交本工单允许路径的改动。不 git push（本仓库无 remote）、不设置 remote、不自行 merge 或 rebase 别人的分支。
- 不 stage 或提交 Cargo.lock（cargo 可能生成/修改它，留给协调者）；不要提交构建产物、.runtime、临时文件。
- 提交信息用小写 conventional commit 且含 (JA-07)。建议：feat(workbench): add task service and pi task extension；feat(workbench): add timeline projector；feat(workbench): add sidechat metadata service；feat(workbench-ui): add task timeline sidechat views。
- 完成后回报：工单号、分支名、worktree 路径、每个 commit SHA、变更文件列表、逐条验证命令与真实结果、偏离/未解决风险。未通过的项目照实报 FAIL，不要声称通过。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md 的清单审：首先 git diff --name-only main...HEAD 是否越界；其次逐条对照验收标准；再跑验证命令。审阅通过后由 lead rebase 到当时 main，再 --no-ff merge（不 force-push）。

## 完成回报格式（必须）

① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA 列表；④ git diff --name-only main...HEAD；⑤ 每条验证命令原文与实际结果（包括通过/失败数，命令无法运行的说明原因）；⑥ 偏离工单、未解决风险、阻塞。未实际跑的写“未跑”，不得编造。

完成后等待 lead 审查；不要自行合并到 main。
