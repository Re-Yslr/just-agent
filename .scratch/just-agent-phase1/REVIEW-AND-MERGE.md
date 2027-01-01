# 审查与合并记录（REVIEW-AND-MERGE）

## 初始事实（此节不得伪改）

- 仓库：D:/Project/12.29 Just Agent。基线提交：68cd9ca（chore: initialize Just Agent repository baseline）；只有 .gitignore 与原 docs/gpui-rust-ai-agent-shortlist.md。
- main 是唯一目标/集成分支；无 remote；未 push。
- 截至本文件创建：**没有属于任何 JA 工单的 ticket 分支、没有实现 commit、没有 review 通过、没有 merge commit、没有运行任何验收。**
- 本文件下方状态全为“未认领/未审/未合”。只有 lead 在真实验证后可以改；不得预先填结果。

## 总览（初始为空）

| 工单 | 工单分支 | 实现 commits | 审查 | 合并 commit | 备注 |
|---|---|---|---|---|---|
| JA-01 | ticket/01-foundation-codex-shell | bf82768, 7ed6f6f, 7fcd8a7, 75d23c2 | 通过 | ea9aeed | 复验通过；见下 |
| JA-02 | 未创建 | — | 未审 | 未合 | 待认领 |
| JA-03 | ticket/03-pi-rpc-bridge | 90bb57d, ca61cae, 9062c0b, 2f0aa2b, a684beb | 通过 | 3a2d76b | 第二轮复查通过；见下 |
| JA-04 | ticket/04-pwsh7-service | 948bae6, 0402b7a, bbcf3f6, 3c7a124, bc101e8 | 通过 | d04b0e9 | 第二轮复查通过；见下 |
| JA-05 | 未创建 | — | 未审 | 未合 | 待认领 |
| JA-06 | 未创建 | — | 未审 | 未合 | 待认领 |
| JA-07 | 未创建 | — | 未审 | 未合 | 待认领 |
| JA-08 | ticket/08-plugin-host | d6655ae, 7efbe44, f1781da, d890e57, fc491f1, 0d4a603 | 通过 | b636062 | 第二轮复查通过；见下 |
| JA-09 | 未创建 | — | 未审 | 未合 | 待认领 |
| JA-10 | 未创建 | — | 未审 | 未合 | 待认领 |
| JA-11 | 未创建 | — | 未审 | 未合 | 待认领 |
| JA-12 | 未创建 | — | 未审 | 未合 | 待认领 |

登记字段只有 lead 可写：实现分支 ticket/NN-短名；实现 commits（列 SHA）；审查（未审/通过/退回/不适用）；验证（命令摘要+实际通过/失败数）；合并 commit（--no-ff 的 SHA，或 —）；备注。没有真实证据就维持未审/未合。

## 审阅—rebase—合并协议（模板）

1. **收到完成回报**：确认工单号、分支、worktree、commit SHA 列表、文件列表、逐条验证命令的实际输出、偏离/风险。缺项退回。
2. **先查范围**（在读任何实现前）：

    git -C "D:/Project/12.29 Just Agent" diff --name-only main...ticket/NN-短名
    git -C "D:/Project/12.29 Just Agent" diff --check main...ticket/NN-短名
    git -C "D:/Project/12.29 Just Agent" log --oneline main..ticket/NN-短名

   把文件列表与该票 issue 的“允许修改”逐条对照；出现任一路径越界或 Cargo.lock 被提交 -> 退回，不审内容。
3. **内容审阅**：逐条对照该票验收标准与实际代码/测试，不只看作者自述。检查没有假数据、没有未授权依赖、没有未完 TODO 冒充完成、没有泄露凭据；核实中文 UI、默认值、边界语义。
4. **验证复跑**：在工单 worktree 或其干净副本执行该票的全部验证命令，保存每条退出码和关键输出。失败 -> 退回同一作者。
5. **rebase（仅审查通过后）**：把工单分支 rebase 到当时最新 main，重跑验证。冲突/回归 -> 返回作者；不 force-push，不改历史已共享内容。
6. **合并（仅 lead）**：确认 main 工作树干净后，git switch main；git merge --no-ff ticket/NN-短名 -m "merge(JA-NN): <title>"; 得到 merge commit SHA。
7. **合并后回归**：跑受影响 workspace 的 cargo test（至少 cargo check --workspace）。第一次代码合并后，把 cargo 生成的 Cargo.lock 单独由 lead 提交（chore: add generated Cargo.lock），不得混进任何 ticket 分支。
8. **记账**：把上面总览的该行改为通过/合并 commit SHA，并在下方该票块补充：审查人 lead、审查日期、review 的 tree/commit、验证命令结果原文。只有此时才能称“已合”。

合并不是自动的：任何未审票不能先合；JA-01 合并前不启动 Wave 2；每一波只在前置票已存在合并记录后启动。lead 负责在完成一次合并后更新 README.md 的当前状态并通知可启动的下一波作者。

## 每票审查块（全为空，待真实填写）

### JA-01 · 可启动的 Codex 式 GPUI 骨架与共享契约

- 认领/实现：JA-01 作者对话（DSH 侧栏「1」）完成并回报
- 工单分支/worktree：ticket/01-foundation-codex-shell；D:/Project/just tree/01-foundation-codex-shell
- 审查提交/tree：75d23c2（rebase 后）；审查日期 2026-12-29
- 审查结论：通过（非阻断注记见风险）
- 验证结果：cargo fmt --all -- --check exit 0；cargo check -p just-app exit 0；cargo test --workspace exit 0（27 passed：5+2+8+12）；cargo run -p just-app -- --self-check exit 0；cargo clippy --workspace --all-targets -- -D warnings exit 0
- rebase 到 main：成功（main 80a9390 → rebase 后 bf82768,7ed6f6f,7fcd8a7,75d23c2）；无冲突
- 合并 commit：ea9aeed（--no-ff）
- 退回原因/风险：无阻断。注记：960×600 且审阅面板展开时顶栏横向空间需 GUI 目检；静态组件无运行时测试；README 示例缺略。UI 观感整改另发跟进票。

### JA-02 · 持久化、范围规则与设置存储

- 认领/实现：JA-02 作者对话（DSH 侧栏「2」）完成；初审退回后原地修复并复审
- 工单分支/worktree：ticket/02-store-and-scope-rules；D:/Project/just tree/02-store-and-scope-rules
- 审查提交/tree：735f35c（修复，rebase 为 d1e8313）；审查日期 2026-12-30
- 审查结论：通过（spec + standards 双轴复审，均建议合并）
- 验证结果：复跑 cargo fmt --all -- --check exit 0；cargo test -p just-store --offline exit 0（34 passed：2 unit + 15 + 16 + 1 doctest）；cargo clippy -p just-store --all-targets --offline -- -D warnings exit 0；合并后全量 204 passed
- rebase 到 main：成功（e7f55a6 → c09ea6c, 922423b, d1e8313）；无冲突
- 合并 commit：6591059（--no-ff）；Cargo.lock a83b8ec（lead 单独）
- 退回原因/风险：初审 7 项已修并补回归：update_model 清理旧 default_model；update_group 改 scope 清旧 override；update_task 禁止带父子关系跨会话；按 id 列表缺失返回 NotFound；create_provider 明确拒绝 Some(default_model)；Side origin 仅允许来自 Main 且禁环；schema_migrations DDL 事务化。无剩余阻断。

### JA-03 · pi RPC 桥与运行生命周期

- 认领/实现：JA-03 作者对话（DSH 侧栏「2」）完成；第一轮审查退回后已修复并复审
- 工单分支/worktree：ticket/03-pi-rpc-bridge；D:/Project/just tree/03-pi-rpc-bridge
- 审查提交/tree：a684beb（第二轮；含 2f0aa2b 修复、a684beb 排版）；审查日期 2026-12-29
- 审查结论：通过（第二轮复查）
- 验证结果：cargo fmt --all -- --check exit 0；cargo test -p just-pi --locked exit 0（46 passed：15+7+1+5+6+11+1）；cargo clippy -p just-pi --all-targets --locked -- -D warnings exit 0；合并后 cargo test --workspace --locked exit 0（140 passed）
- rebase 到 main：成功（639272a → 90bb57d, ca61cae, 9062c0b, 2f0aa2b, a684beb）；无冲突；rebase 后按 workspace rustfmt 由 lead 追加 a684beb
- 合并 commit：3a2d76b（--no-ff）；Cargo.lock a6b1915（lead 单独）
- 退回原因/风险：第一轮 3 阻断已修：take_interaction 只读不消费、respond 成功后移除（QueueFull/Closed 可重试）、pending/interactions 带 generation 且 on_process_exit 持 state 锁按 generation 清理；ProcessExited 改阻塞 send。无剩余阻断。

### JA-04 · Windows pwsh7 服务

- 认领/实现：JA-04 作者对话（DSH 侧栏「3」）完成；第一轮审查退回后已修复并复审
- 工单分支/worktree：ticket/04-pwsh7-service；D:/Project/just tree/04-pwsh7-service
- 审查提交/tree：bc101e8（第二轮；含 3c7a124 修复、bc101e8 排版）；审查日期 2026-12-29
- 审查结论：通过（第二轮复查）
- 验证结果：cargo fmt --all -- --check exit 0；cargo test -p just-platform-win --locked exit 0（29 passed：17+11+1）；cargo clippy -p just-platform-win --all-targets --locked -- -D warnings exit 0；合并后 cargo test --workspace --locked exit 0（140 passed）
- rebase 到 main：成功（639272a → 948bae6, 0402b7a, bbcf3f6, 3c7a124, bc101e8）；无冲突；rebase 后按 workspace rustfmt 由 lead 追加 bc101e8
- 合并 commit：d04b0e9（--no-ff）；Cargo.lock b95eadd（lead 单独）
- 退回原因/风险：第一轮阻断已修：用户脚本原样写临时 .ps1 再 loader dot-source，param([string]$Name) 与 using namespace System.IO 回归测试通过；CREATE_SUSPENDED→assign→resume 关闭 Job Object 竞态。无剩余阻断。

### JA-05 · 模型、提示词与权限服务

- 认领/实现：—（尚无）
- 工单分支/worktree：—（未创建）
- 审查提交/tree：—
- 审查结论：未审（初始）
- 验证结果：—（未运行）
- rebase 到 main：—
- 合并 commit：—（未合并）
- 退回原因/风险：—

### JA-06 · Skill/MCP 目录、分组与作用域

- 认领/实现：—（尚无）
- 工单分支/worktree：—（未创建）
- 审查提交/tree：—
- 审查结论：未审（初始）
- 验证结果：—（未运行）
- rebase 到 main：—
- 合并 commit：—（未合并）
- 退回原因/风险：—

### JA-07 · 任务、时间线、侧边对话

- 认领/实现：—（尚无）
- 工单分支/worktree：—（未创建）
- 审查提交/tree：—
- 审查结论：未审（初始）
- 验证结果：—（未运行）
- rebase 到 main：—
- 合并 commit：—（未合并）
- 退回原因/风险：—

### JA-08 · 进程外插件宿主与贡献协议

- 认领/实现：JA-08 作者对话（DSH 侧栏「4」）完成；第一轮审查退回后已修复并复审
- 工单分支/worktree：ticket/08-plugin-host；D:/Project/just tree/08-plugin-host
- 审查提交/tree：0d4a603（第二轮；含 fc491f1 修复、0d4a603 排版）；审查日期 2026-12-29
- 审查结论：通过（第二轮复查）
- 验证结果：cargo fmt --all -- --check exit 0；cargo test -p just-plugin-host --locked exit 0（35 passed：14+10+10+1）；cargo clippy -p just-plugin-host --all-targets --locked -- -D warnings exit 0；合并后 cargo test --workspace --locked exit 0（140 passed）
- rebase 到 main：成功（639272a → d6655ae, 7efbe44, f1781da, d890e57, fc491f1, 0d4a603）；无冲突；rebase 后按 workspace rustfmt 由 lead 追加 0d4a603
- 合并 commit：b636062（--no-ff）；Cargo.lock 95a86e0（lead 单独）
- 退回原因/风险：第一轮 3 阻断已修：try_recv 到 deadline 走 expire/mark_unhealthy/reap；run[1..] 路径参数校验（含 --opt=value）并加回归；ensure_started 持锁到 initialize 完成。无剩余阻断。

### JA-09 · 电脑操作入口、设置与原生驱动骨架

- 认领/实现：JA-09 作者对话（DSH 侧栏「1」）完成；初审退回后原地修复并复审
- 工单分支/worktree：ticket/09-computer-use；D:/Project/just tree/09-computer-use
- 审查提交/tree：8980d3e（修复，rebase 为 3228df3）；审查日期 2026-12-30
- 审查结论：通过（spec + standards 双轴复审，均建议合并）
- 验证结果：复跑 cargo fmt --all -- --check exit 0；cargo test -p just-computer -p just-computer-ui --offline exit 0（30 passed：20 + 10）；cargo clippy -p just-computer -p just-computer-ui --all-targets --offline -- -D warnings exit 0；合并后全量 204 passed
- rebase 到 main：成功（6591059 → 2188dd6, 1ac6555, 3228df3）；无冲突
- 合并 commit：3ba3556（--no-ff）；Cargo.lock a83b8ec（lead 单独）
- 退回原因/风险：初审阻断已修并补回归：check_access 要求 enabled && active session；关闭总开关仅暂停，end_session 独立清理会话/active_apps/AllowOnce；UI 开总开关自动建本地会话；AppId 规范化覆盖所有入口；设置页只列显式授权记录；窗口身份回退不再用 pid；移除 dead aliases/from_window_id 与 magic token；清理 README/rustdoc。无剩余阻断。lead 批准 just-computer 的 Win32 FFI 显式退出 workspace lints，just-computer-ui 继续继承。

### JA-10 · 真实对话纵切、独立代理会话与聊天界面

- 认领/实现：—（尚无）
- 工单分支/worktree：—（未创建）
- 审查提交/tree：—
- 审查结论：未审（初始）
- 验证结果：—（未运行）
- rebase 到 main：—
- 合并 commit：—（未合并）
- 退回原因/风险：—

### JA-11 · 中文设置中心与模型提供商页面

- 认领/实现：—（尚无）
- 工单分支/worktree：—（未创建）
- 审查提交/tree：—
- 审查结论：未审（初始）
- 验证结果：—（未运行）
- rebase 到 main：—
- 合并 commit：—（未合并）
- 退回原因/风险：—

### JA-12 · 集成、工作流端到端验收与文档

- 认领/实现：—（尚无）
- 工单分支/worktree：—（未创建）
- 审查提交/tree：—
- 审查结论：未审（初始）
- 验证结果：—（未运行）
- rebase 到 main：—
- 合并 commit：—（未合并）
- 退回原因/风险：—

## 追加记录（按时间倒序；初始无）

- 2026-12-30 14:27：JA-02 与 JA-09 复审通过并合并（6591059、3ba3556），Cargo.lock a83b8ec；全量 workspace 204 passed、fmt/clippy 0。随即按空槽派发：会话3→JA-07、会话5→JA-05、会话6→JA-06（JA-02 前置已合并）；会话4 仍在 JA-13。用户要求新增的侧栏会话5、6已创建并命名。

- 2026-12-29 20:54：第二轮 4 件全部通过并合并：JA-03→3a2d76b、JA-04→d04b0e9、JA-08→b636062、UI 整改 ticket/ui-polish-1→a9c7032；合并后 cargo test --workspace --locked 140 passed、fmt/clippy exit 0。同日 20:54 已发 Wave 2：会话1→JA-09、会话2→JA-02。
- 2026-12-29 20:20：JA-03/04/08 第一轮审查均退回，已分别发回 DSH 侧栏 2/3/4 原会话修复；会话1 收到 UI 整改（frontend-design）任务。
- 2026-12-29：收到 JA-01/03/04/08 四份实现回报。JA-01 审查通过，rebase 到 main 后以 --no-ff 合并为 ea9aeed；首个 Cargo.lock 另以 bf2af42 提交。其余三票审查后均退回。

### UI 整改 · ticket/ui-polish-1（接 JA-01，会话1）

- 认领/实现：原 JA-01 UI 作者（DSH 侧栏「1」）完成；frontend-design
- 工单分支/worktree：ticket/ui-polish-1；D:/Project/just tree/ui-polish-1
- 审查提交/tree：97b0409（rebase 后）；审查日期 2026-12-29
- 审查结论：通过
- 验证结果：cargo fmt --all -- --check exit 0；cargo test -p just-ui -p just-app --locked exit 0（15+2 passed）；cargo run -p just-app -- --self-check exit 0（theme=dark）；clippy 0；合并后全量 140 passed
- rebase 到 main：成功；无冲突
- 合并 commit：a9c7032（--no-ff）
- 退回原因/风险：无阻断。完成默认深色、Lucide 单一图标源（LICENSE-LUCIDE.txt）、统一 Metrics 对齐、hover 提示替代小字、去 AI 味。
