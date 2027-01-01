# 可直接复制给其他对话的完整提示词 — JA-04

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

**工单：JA-04 — Windows pwsh7 服务**
**前置依赖：** 无（可独立开工）

**目标：** 提供 Windows 上可复用的 PowerShell 7 发现、校验、执行与超时取消服务，作为默认 shell 工具的唯一来源。

## 开始前与分支命令（Windows PowerShell）

先确认仓库状态，再创建你的独立 worktree。若 worktree 目录或分支已存在，停下来报告，不要删除或复用。

    cd "D:/Project/12.29 Just Agent"
    git status --short --branch
    git log --oneline -15 main
    git worktree add "D:/Project/just tree/04-pwsh7-service" -b ticket/04-pwsh7-service main
    cd "D:/Project/just tree/04-pwsh7-service"
    git status --short

依赖门槛：无（可独立开工）。不需要等其他工单；直接从最新 main 创建 worktree 开工。当前 main 没有根 Cargo.toml，请按下方给本票的 --manifest-path 命令独立自验。

## 允许修改的文件、目录与接口边界

- crates/just-platform-win/**（新建，唯一所有者）

接口边界：供 JA-10 调用。不要修改根文件；crate 名称固定 just-platform-win。公开 API 写 README/rustdoc。

## 禁止修改范围

其他任何路径都不改；不启动实际模型；不把 pwsh.exe 打包进仓库；不要写 UI；不要提交 Cargo.lock。

## 必须交付

1. discover_pwsh7(override_path: Option<&Path>) -> DiscoveryOutcome：优先级 ① 用户明确设置的路径 ② PATH 里的 pwsh.exe ③ %ProgramFiles%/PowerShell/7/pwsh.exe ④ 可选的当前用户安装路径；绝不考虑 Windows PowerShell 5.1 的 powershell.exe。对每个候选运行 --version 或 $PSVersionTable.PSVersion.Major 验证主版本 == 7；输出明确来源、版本、路径。缓存只可放在调用者给的缓存或自己内存。
2. 设置语义：没有有效 pwsh7 时返回结构化 Missing/Invalid，不静默 fallback；PwshService::execute 仅接受已验证路径。测试路径解析可用可控假目录。
3. 执行器：用 pwsh.exe -NoLogo -NoProfile -NonInteractive -Command 或等价方式传脚本；stdout/stderr 按 UTF-8 读，保留退出码和耗时；大输出有界并完整截断提示；支持 timeout、cancellation；Windows Job Object 使超时/取消/关闭时杀整棵进程树（含子脚本），不留下孤儿。中文路径与输出不乱码。
4. 不自己发明审批/沙箱：只暴露可被权限层调用的低层执行；不改变 pi 的 powershell 工具本身。

## 验收标准

- [ ] 在无根 Cargo.toml 的当前 main 上：cargo fmt --manifest-path crates/just-platform-win/Cargo.toml -- --check；cargo test --manifest-path crates/just-platform-win/Cargo.toml 全过；cargo clippy --manifest-path crates/just-platform-win/Cargo.toml --all-targets -- -D warnings 无错。
- [ ] 真机测到 7.6.7：discover 默认返回 C:/Program Files/PowerShell/7/pwsh.exe 或 PATH 的 pwsh.exe；override 不存在返回 Missing 且不调用 powershell.exe；子进程 sleep 30 秒被取消后 3 秒内消失（用 PID 或 Job 证据）。
- [ ] git diff --name-only main...HEAD 只在 crates/just-platform-win/。

## 验证命令（在工单 worktree 根目录执行，每条退出 0 才算过）

    cargo fmt --manifest-path crates/just-platform-win/Cargo.toml -- --check
    cargo test --manifest-path crates/just-platform-win/Cargo.toml
    cargo clippy --manifest-path crates/just-platform-win/Cargo.toml --all-targets -- -D warnings
    pwsh -NoProfile -Command '$PSVersionTable.PSVersion.ToString()'
    git diff --name-only main...HEAD

## 提交、推送与完成回报

- 只在 ticket/04-pwsh7-service 分支上工作；不切 main、不改 main 工作树。仓库没有 remote：绝对不 push，不添加 remote。
- 只 git add 本工单允许路径；绝不 stage Cargo.lock；不要提交 target、.runtime、日志或临时文件。
- 用小而清晰的 conventional commits，消息含 (JA-04)。建议：feat(pwsh): add PowerShell 7 discovery and validation；feat(pwsh): execute with timeout and job cleanup；test(pwsh): cover discovery and cancellation。
- 不要自行 merge 到 main 或改写别人的提交；完成后让 lead 审查。
- 最终回报必须包含：① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA；④ git diff --name-only main...HEAD；⑤ 每条验证命令的完整命令 + 实际结果；⑥ 偏离本票/未解决风险/阻塞。没有实际跑就写未跑，不编造数字。

如遇共享契约缺项或必须越界：立即停工并在回报写明具体文件、缺失接口、建议，由 lead 调整；不要改 just-contracts 或别人的 crate。



## 路径更正（2026-12-29）

所有 worktree 统一放在 D:/Project/just tree/<worktree-name> 下（不再放 D:/Project 根）。文内路径已同步更新，请只按更新后的路径执行。
