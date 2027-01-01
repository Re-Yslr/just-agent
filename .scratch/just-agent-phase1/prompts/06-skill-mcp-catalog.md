# 可直接复制给其他对话的完整提示词 — JA-06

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
    git worktree add "D:/Project/just tree/06-skill-mcp-catalog" -b ticket/06-skill-mcp-catalog main
    cd "D:/Project/just tree/06-skill-mcp-catalog"
    git status --short

前置未合就停并回报“前置未合，未开工”；不要从别的分支/worktree 抄代码。

## 完整工单规范（与仓库 issue 文件一致）

**工单 ID：** JA-06
**Blocked by：** JA-01、JA-02（均已合并）
**计划波次：** Wave 3
**状态：** 等待前置合并（blocked）

## What to build（目标）

实现 Skill 与 MCP 的发现/校验/管理服务和可嵌入的 GPUI 管理页：让用户建组、设全局或某工作区的开关，并准确看到每个项的最终生效来源。

## 允许修改的文件、目录与接口边界

- crates/just-catalog/**（新建，唯一所有者）
- crates/just-catalog-ui/**（新建，唯一所有者）
- fixtures/catalog/**（新建，测试夹具）

**接口边界：** 依赖 store 的公开 API 与 just-contracts 类型。管理页不直接改 just-ui。后续 JA-12 负责把它接入 app。

## 禁止修改范围

不改 just-contracts/store/ui/其他 crate、根文件、docs；不实际连接外部 MCP 网络；不写 ~/.pi 或 DSH 配置。不要提交 Cargo.lock。

## 前置依赖

JA-01、JA-02（均已合并）。不到交付时点不要开工；如果合并后的 main 缺少前置 crate/API，停下来报告，不要自行拉别的分支或改别人的 crate。

## 交付内容（验收对象）

1. crates/just-catalog：SkillCatalog discovery 从调用者给的应用技能库和项目 .agents/skills / .pi/skills 扫描；解析 SKILL.md frontmatter 的 name/description；支持添加目录/Markdown/zip、读取全文、搜索、删除、启用状态。项目资源只在 Workspace.trusted 为真时读取。无效项只进入 diagnostics，不影响其他项。
2. MCP catalog：模型支持 stdio（command,args,env,cwd）与 streamable HTTP（url,headers,oauth,auth）配置；校验 server 名规则、缺失 command/url、未知 url；新增/编辑/删除/列表/搜索/连接状态/工具数/测试连接（可用可注入的 Connector stub，不要求真网络）/单服重启；env 可引用环境变量，不把秘密展示。
3. 分组：一个组可同时含 Skill 与 MCP，成员可多组。所有成员关系与 scope 状态写入 just-store。严格实现 resolve_effective 的优先级在 store 纯函数的封装；EffectiveDecision 要带中文来源说明，如“工作区显式开启”“全局组 前端”。
4. 会话 overlay：materialize_overlay(workspace_id, conversation_id) 在调用者可指定根目录（生产为 %LOCALAPPDATA%/Just/overlays/<conversation id>）生成 pi 可读的 settings.json、mcp.json、enabled skill 指针/文件、APPEND_SYSTEM.md；只包含该工作区/全局最终启用的资源，重建幂等；返回 manifest 供测试。绝不能改源技能。空集合生成合法空文件。
5. crates/just-catalog-ui：GPUI 管理页（可放进主区中部的整页，有返回按钮），左：Skill/MCP tabs、搜索、分组与作用域筛选；中：列表（名称、来源、启用状态、组标签）；右：详情（全文/工具、配置摘要、生效来源徽标、编辑按钮）。另有分组编辑器（新建/改名/批量勾选成员/各 scope 启用）。用 just-ui 基础组件，全中文。导出 view 构造函数给集成用。
6. 测试夹具覆盖：缺 description、重名、坏 zip、未信任项目、全部优先级、两个组、不相关 workspace、多组、重生成 overlay、secret 不落盘。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test -p just-catalog -p just-catalog-ui 全过；clippy -D warnings。
- [ ] 优先级和生效来源测试与 store 规则一致：项目显式 > 项目组 > 全局显式 > 全局组 > 默认关。
- [ ] 生成的 overlay 只列出有效项；改一个组只影响命中成员且不泄露其他工作区。
- [ ] git diff --name-only main...HEAD 仅在允许路径。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0（注释是人工检查步骤）。

    cargo fmt --all -- --check
    cargo test -p just-catalog -p just-catalog-ui
    cargo clippy -p just-catalog -p just-catalog-ui --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 分支与提交要求

- 只从最新 main 开一个仓库外 worktree；分支名 ticket/06-skill-mcp-catalog，路径 D:/Project/just tree/06-skill-mcp-catalog。不切共用的 main 工作树。
- 只提交本工单允许路径的改动。不 git push（本仓库无 remote）、不设置 remote、不自行 merge 或 rebase 别人的分支。
- 不 stage 或提交 Cargo.lock（cargo 可能生成/修改它，留给协调者）；不要提交构建产物、.runtime、临时文件。
- 提交信息用小写 conventional commit 且含 (JA-06)。建议：feat(catalog): add skill and MCP discovery；feat(catalog): add groups scopes and effective decisions；feat(catalog-ui): add Skill MCP management page；test(catalog): cover precedence and overlays。
- 完成后回报：工单号、分支名、worktree 路径、每个 commit SHA、变更文件列表、逐条验证命令与真实结果、偏离/未解决风险。未通过的项目照实报 FAIL，不要声称通过。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md 的清单审：首先 git diff --name-only main...HEAD 是否越界；其次逐条对照验收标准；再跑验证命令。审阅通过后由 lead rebase 到当时 main，再 --no-ff merge（不 force-push）。

## 完成回报格式（必须）

① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA 列表；④ git diff --name-only main...HEAD；⑤ 每条验证命令原文与实际结果（包括通过/失败数，命令无法运行的说明原因）；⑥ 偏离工单、未解决风险、阻塞。未实际跑的写“未跑”，不得编造。

完成后等待 lead 审查；不要自行合并到 main。
