# 可直接复制给其他对话的完整提示词 — JA-10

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
    git worktree add "D:/Project/just tree/10-chat-vertical-slice" -b ticket/10-chat-vertical-slice main
    cd "D:/Project/just tree/10-chat-vertical-slice"
    git status --short

前置未合就停并回报“前置未合，未开工”；不要从别的分支/worktree 抄代码。

## 完整工单规范（与仓库 issue 文件一致）

**工单 ID：** JA-10
**Blocked by：** JA-01、JA-02、JA-03、JA-04、JA-05（均已合并）
**计划波次：** 6（真实会话基座）
**状态：** 等待 JA-05 合并

## What to build（目标）

打通真实 pi 会话纵切与聊天界面；每个普通会话都是独立、可持久恢复的对话与独立 pi 进程，为后续每个 Agent Node 对应一条独立对话打基础。公开稳定的 session/send/stop/restore/interaction API 供 JA-18 工作流网关复用。不实现工作流、地图或节点。

## 允许修改的文件、目录与接口边界

- crates/just-session/**（新建，唯一所有者）
- crates/just-chat-ui/**（新建，唯一所有者）
- crates/just-app/**（JA-01 后由本票接入；工作流地图由后续 JA-12 再加）

接口边界：SessionOrchestrator 组合 SqliteStore、PiSupervisor、pwsh7、SettingsService（按实际已合并 API 适配）；公开稳定的会话 API 与事件订阅给 UI 和后续 JA-18 适配 just-flow-core 端口。公开接口写 crate README。

## 禁止修改范围

不改 just-contracts/store/pi/platform-win/settings/ui/其他 crate、根 Cargo.toml、.gitignore、docs、.scratch；不提前加入 just-flow-core/flow-engine 依赖；不发真实模型网络请求（测试 fake pi）；不要提交 Cargo.lock。

## 前置依赖

JA-01、JA-02、JA-03、JA-04、JA-05（均已合并）。不到交付时点不要开工；若缺前置 API 停下来报告，不要改别人 crate 或去别的分支抄代码。

## 交付内容（验收对象）

1. crates/just-session：SessionOrchestrator 组合 SqliteStore、PiSupervisor、pwsh7、SettingsService。公开 create/open/list conversation、send/prompt、stop/abort、subscribe events、pending interactions 与 respond、恢复历史、关闭清理。一个会话一个独立 pi 进程与独立持久会话文件；并发多会话互串状态视为缺陷。
2. 流式事件投影：message_delta 文本/思考、工具调用状态与结果、审批/追问、agent_settled 终态、进程退出/错误、取消；以订阅接口给 UI 并持久保存恢复所需信息。只有 agent_settled 是回合成功终态；中断/崩溃要区分。关闭后重开恢复历史并续聊。
3. 模型/思考/提示词/权限接线：从 just-settings 读默认与可用模型；发送前/运行中切换按实际 API 处理（成功才保存，必要时安全点）；默认 FullAccess 且普通工具不询问；受限模式审批 Pending 时挂起并响应后继续/拒绝；会话级预设、模型、思考重启后保留。
4. 公开给后续工作流网关的 API：按 conversation_id 在同一个对话内发送一条用户消息并等待本轮完成事件（含 assistant 最终文本和交互状态），发送“继续”文本就是普通用户消息；能拿到已存在会话、完整消息、运行状态；事件可多订阅或可重放；不暴露 SQL。API 设计写 README，供 JA-18 适配 just-flow-core 端口，不在本票冒充已实现工作流工具注入。
5. crates/just-chat-ui：主聊天视图：中文用户气泡、助手流式文本（代码块清晰）、折叠思考、工具调用卡（名称/状态/摘要/错误）、运行状态、空态、错误重试；Composer 输入/发送/停止、模型、思考强度、提示词预设、权限选择、电脑操作占位槽（可嵌 just-computer-ui chip 若已合并，否则留 trait/slot）。所有文案中文，沿用 just-ui 主题与图标，不另起视觉风格。
6. crates/just-app 接入：把静态壳改为真实可导航：新建工作区（目录选择/信任）→新建会话→中央 ChatView→左栏显示该工作区所有独立对话（新建/打开/重命名/删除/置顶/归档按可行范围），未选工作区空态；保留 Codex 式布局、默认深色、右 Review 默认收起、设置入口（设置页可先占位/显示基础页面）。不要做地图切换、节点或工作流按钮——那属于 JA-12 集成。
7. 测试：fake pi RPC 驱动新建→发送→流式正文/工具事件→agent_settled→重开历史一致；多个独立会话并发各自进程/状态、不串消息；停止/abort；受限权限 Pending→回答继续/拒绝；模型/思考切换失败不污染状态；无 API key 不崩溃；新工作区空态。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test --offline -p just-session -p just-chat-ui 全过；cargo check --offline -p just-app 通过；clippy -p just-session -p just-chat-ui -p just-app --all-targets --offline -- -D warnings 通过。
- [ ] git diff --name-only main...HEAD 只在允许路径；无 Electron/WebView/真实网络；默认权限仍 FullAccess、电脑操作默认关。
- [ ] fake pi 集成展示真实流式/工具/完成/重开；左栏每个会话独立条目；不含工作流假按钮。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0。

    cargo fmt --all -- --check
    cargo test --offline -p just-session -p just-chat-ui
    cargo check --offline -p just-app
    cargo clippy --offline -p just-session -p just-chat-ui -p just-app --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 分支与提交要求

- 从最新 main 开仓库外 worktree：ticket/10-chat-vertical-slice，路径 D:/Project/just tree/10-chat-vertical-slice。不切共用 main。
- 只提交允许路径；不 push、不设置 remote、不自行 merge/rebase 别人的分支。
- 不 stage/提交 Cargo.lock；不提交构建产物、.runtime、临时文件。
- 提交信息用小写 conventional commit 且含 (JA-10)。建议：feat(session): orchestrate independent pi conversations and events；feat(session): wire settings permissions approval and restore；feat(chat-ui): add streamed transcript tool cards and composer；feat(app): wire real conversations into Codex shell；test(session): add fake pi vertical slice and multi-session isolation。
- 完成后回报：工单号、分支名、worktree、每个 commit SHA、变更文件列表、逐条验证命令与真实结果、偏离/未解决风险。未通过照实报 FAIL。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md 的清单：先查路径越界，再逐条验收并实跑。特别审一个会话一个进程、并发不串、审批不假通过、重开历史一致与默认权限。审阅通过后 lead rebase 并 --no-ff merge。

## 完成回报格式（必须）

① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA 列表；④ git diff --name-only main...HEAD；⑤ 每条验证命令原文与实际结果（包括通过/失败数，命令无法运行的说明原因）；⑥ 偏离工单、未解决风险、阻塞。未实际跑的写“未跑”，不得编造。

完成后等待 lead 审查；不要自行合并到 main。
