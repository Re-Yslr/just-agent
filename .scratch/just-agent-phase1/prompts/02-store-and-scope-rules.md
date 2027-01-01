# 可直接复制给其他对话的完整提示词 — JA-02

> 把下面整段复制到一个全新的 Agent 对话。它自包含，不依赖本对话上下文。

---

你是 Just Agent 项目的一名独立实现 agent，只负责本工单。

## 任务上下文

- 产品：Just Agent（简称 Just），Windows 11 x64 的 Rust + GPUI 原生中文 AI 工作台。
- 已批准方向：不引入 Electron/WebView；Rust/GPUI 前端；随应用内置 Node 24 与固定 pi 1.12.0，经 pi RPC/SDK 驱动；界面参考 Codex 桌面端（左单栏 + 中央对话 + 默认收起的右侧 Review 面板 + 整窗设置页）；中文为主；低占用。
- 仓库：D:/Project/12.29 Just Agent（共享 main 工作树）。基线提交：68cd9ca，main 当前只有 .gitignore 和 docs/gpui-rust-ai-agent-shortlist.md。
- 完整约定看仓库内 .scratch/just-agent-phase1/README.md、CONTRACTS.md 和本工单文件 .scratch/just-agent-phase1/issues/。
- 所有工单都是独立分支；不得在 main 工作树改文件，不得 push、不得设置 remote、不得自行合并。Cargo.lock 由协调者统一生成，任何实现 agent 都不提交它（cargo 改了它就不要 stage，必要时恢复）。
- 只允许写本工单列出的路径；禁止改动根 Cargo.toml、.gitignore、docs、.scratch、其他 crate。发现共享契约缺东西或文不对题时停下来报告，不要越界改别人的文件。

## 你的工单

**工单：JA-02 — 持久化、范围规则与设置存储**
**前置依赖：** JA-01（已合并）

**目标：** 实现 Just Agent 的 SQLite 持久层和纯逻辑的范围/覆盖规则：所有持久实体的 schema、迁移与事务；Skill/MCP 的生效判定、来源追踪；为后续会话、设置、工作台提供稳定 API。

## 开始前与分支命令（Windows PowerShell）

先确认仓库状态、依赖已合并，再创建你的独立 worktree。若 worktree 目录或分支已存在，停下来报告，不要删除或复用。

    cd "D:/Project/12.29 Just Agent"
    git status --short --branch
    git log --oneline -15 main
    git worktree add "D:/Project/just tree/02-store-and-scope-rules" -b ticket/02-store-and-scope-rules main
    cd "D:/Project/just tree/02-store-and-scope-rules"
    git status --short

依赖门槛：JA-01（已合并）。若上面 git log 看不到前置工单的合并提交（merge(JA-XX)）或前一票的 crate 不在 main，停止并回报“前置未合，未开工”；不得直接去别的分支抄代码。

## 允许修改的文件、目录与接口边界

- crates/just-store/**（新建，唯一所有者）

接口边界：依赖 JA-01 的 crates/just-contracts 类型，可只读它们。若必须新增共享字段：停，给 lead 报告，不改 just-contracts。你的 SqliteStore/方法名由 rustdoc 文档公开，后续票将按实际 API 读。

## 禁止修改范围

不要改 just-contracts、just-ui、just-app、根 Cargo.toml、.gitignore、docs、.scratch 或其他 crate。不要做 UI、不要启动子进程、不要存明文凭据。不要提交 Cargo.lock。

## 必须交付

1. crates/just-store：SqliteStore::open(path) 打开 WAL 模式数据库（foreign_keys ON、busy_timeout、版本化 migrations）；具备重开持久性、事务回滚。路径可由测试用 tempdir 注入，生产路径由调用者传。
2. 表至少覆盖：schema_migrations、workspaces、conversations、prompt_presets、providers、capabilities、groups、group_members、scope_overrides、tasks、app_settings。字段与 just-contracts 类型对应；时间戳 UTC 毫秒；JSON 字段需有 schema 版本。providers 只存 api_key_ref（Windows Credential Manager 的 key 或环境变量名），绝不存明文。
3. CRUD：workspace/conversation（含 title、pin、archive、origin、状态）、prompt_presets、providers/model refs、capability、group 与成员、scope override、task；列表按 pinned/last_opened 排序；唯一约束防重名冲突；不存在 id 返回 ServiceError::NotFound。调用者无需 SQL 片段。
4. 纯函数 resolve_effective(capability, workspace) -> EffectiveDecision {enabled, source}。严格优先级：① 工作区对该项的显式 On/Off → ② 该工作区任一已启用的组含此项 → ③ 全局对该项的显式 On/Off → ④ 任一全局已启用的组含此项 → ⑤ 默认关。组启用是加入不是强制覆盖：某个组关闭不会抹掉直接启用。多个组只要任一个启用即满足该层。source 必须能区分 WorkspaceExplicit、WorkspaceGroup(group id)、GlobalExplicit、GlobalGroup(group id)、Default，冲突时显示获胜来源。
5. 纯函数 evaluate_override 或等效查询，让上层可显示某组为什么生效；对无效 kind、悬空 group 成员、Scope 与 id 不符要处理为可读错误或忽略。
6. 测试：schema 迁移与重开；事务；级联清理；全部优先级真值（包括组在全局启但工作区显式关→关；工作区组启但全局显式关→开；无组默认关）；多个组 OR；别的工作区不受影响。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test -p just-store 全过；cargo clippy -p just-store --all-targets -- -D warnings 无错。
- [ ] 公共 API 有 rustdoc；无 SQL 注入；所有写操作事务化；无凭据明文。
- [ ] git diff --name-only main...HEAD 仅在 crates/just-store/。

## 验证命令（在工单 worktree 根目录执行，每条退出 0 才算过）

    cargo fmt --all -- --check
    cargo test -p just-store
    cargo clippy -p just-store --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 提交、推送与完成回报

- 只在 ticket/02-store-and-scope-rules 分支上工作；不切 main、不改 main 工作树。仓库没有 remote：绝对不 push，不添加 remote。
- 只 git add 本工单允许路径；绝不 stage Cargo.lock；不要提交 target、.runtime、日志或临时文件。
- 用小而清晰的 conventional commits，消息含 (JA-02)。建议小提交：feat(store): add SQLite store and migrations；feat(store): add scoped capability resolution；test(store): cover precedence matrix。禁止 stage Cargo.lock。
- 不要自行 merge 到 main 或改写别人的提交；完成后让 lead 审查。
- 最终回报必须包含：① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA；④ git diff --name-only main...HEAD；⑤ 每条验证命令的完整命令 + 实际结果；⑥ 偏离本票/未解决风险/阻塞。没有实际跑就写未跑，不编造数字。

如遇共享契约缺项或必须越界：立即停工并在回报写明具体文件、缺失接口、建议，由 lead 调整；不要改 just-contracts 或别人的 crate。


## 第二轮派发补充（2026-12-29）

- **验证从简（用户特别交代）**：把本票验收命令各跑一次得到 0 即可；不要做很详细的额外验证、反复压测或写长报告。通过就尽快回报，未通过如实写 FAIL。
- **并行改动的 git 提醒**：现在有 4 个作者对话同时在不同 ticket/* 分支/worktree 上工作，main 可能在你工作期间新增别的 merge/commit，git worktree list 也会多出别人目录。这是预期行为，不要惊讶，不要停下来等，不要 reset/clean/改别人的 worktree，不要自行 rebase main。只在你自己的分支提交，lead 负责 rebase 和合并。


## 路径更正（2026-12-29）

所有 worktree 统一放在 D:/Project/just tree/<worktree-name> 下（不再放 D:/Project 根）。文内路径已同步更新，请只按更新后的路径执行。
