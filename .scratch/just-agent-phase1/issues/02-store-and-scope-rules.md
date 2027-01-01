# 02: 持久化、范围规则与设置存储

**工单 ID：** JA-02  
**Blocked by：** JA-01（已合并）  
**计划波次：** Wave 2  
**状态：** 等待前置合并（blocked）

## What to build（目标）

实现 Just Agent 的 SQLite 持久层和纯逻辑的范围/覆盖规则：所有持久实体的 schema、迁移与事务；Skill/MCP 的生效判定、来源追踪；为后续会话、设置、工作台提供稳定 API。

## 允许修改的文件、目录与接口边界

- crates/just-store/**（新建，唯一所有者）

**接口边界：** 依赖 JA-01 的 crates/just-contracts 类型，可只读它们。若必须新增共享字段：停，给 lead 报告，不改 just-contracts。你的 SqliteStore/方法名由 rustdoc 文档公开，后续票将按实际 API 读。

## 禁止修改范围

不要改 just-contracts、just-ui、just-app、根 Cargo.toml、.gitignore、docs、.scratch 或其他 crate。不要做 UI、不要启动子进程、不要存明文凭据。不要提交 Cargo.lock。

## 前置依赖

JA-01（已合并）。不到交付时点不要开工；如果合并后的 main 缺少前置 crate/API，停下来报告，不要自行拉别的分支或改别人的 crate。

## 交付内容（验收对象）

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

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0（注释是人工检查步骤）。

    cargo fmt --all -- --check
    cargo test -p just-store
    cargo clippy -p just-store --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 分支与提交要求

- 只从最新 main 开一个仓库外 worktree；分支名 ticket/02-store-and-scope-rules，路径 D:/Project/just tree/02-store-and-scope-rules。不切共用的 main 工作树。
- 只提交本工单允许路径的改动。不 git push（本仓库无 remote）、不设置 remote、不自行 merge 或 rebase 别人的分支。
- 不 stage 或提交 Cargo.lock（cargo 可能生成/修改它，留给协调者）；不要提交构建产物、.runtime、临时文件。
- 提交信息用小写 conventional commit 且含 (JA-02)。建议小提交：feat(store): add SQLite store and migrations；feat(store): add scoped capability resolution；test(store): cover precedence matrix。禁止 stage Cargo.lock。
- 完成后回报：工单号、分支名、worktree 路径、每个 commit SHA、变更文件列表、逐条验证命令与真实结果、偏离/未解决风险。未通过的项目照实报 FAIL，不要声称通过。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md 的清单审：首先 git diff --name-only main...HEAD 是否越界；其次逐条对照验收标准；再跑验证命令。审阅通过后由 lead rebase 到当时 main，再 --no-ff merge（不 force-push）。
