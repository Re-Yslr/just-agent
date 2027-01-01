# 04: Windows pwsh7 服务

**工单 ID：** JA-04  
**Blocked by：** 无（可独立开工）  
**计划波次：** Wave 1  
**状态：** 可认领（ready-for-agent）

## What to build（目标）

提供 Windows 上可复用的 PowerShell 7 发现、校验、执行与超时取消服务，作为默认 shell 工具的唯一来源。

## 允许修改的文件、目录与接口边界

- crates/just-platform-win/**（新建，唯一所有者）

**接口边界：** 供 JA-10 调用。不要修改根文件；crate 名称固定 just-platform-win。公开 API 写 README/rustdoc。

## 禁止修改范围

其他任何路径都不改；不启动实际模型；不把 pwsh.exe 打包进仓库；不要写 UI；不要提交 Cargo.lock。

## 前置依赖

无。本票与 JA-01 解耦，可立即从当前 main 开工：当前 main 还没有根 Cargo.toml，所以你的 crate Cargo.toml 必须能独立构建（不要用 workspace 继承字段，也不要创建/修改根 Cargo.toml）。将来 JA-01 合并后，根 workspace 的 crates/* 会自动收录你的 crate。若 crate 路径或分支已存在，停下来报告。

## 交付内容（验收对象）

1. discover_pwsh7(override_path: Option<&Path>) -> DiscoveryOutcome：优先级 ① 用户明确设置的路径 ② PATH 里的 pwsh.exe ③ %ProgramFiles%/PowerShell/7/pwsh.exe ④ 可选的当前用户安装路径；绝不考虑 Windows PowerShell 5.1 的 powershell.exe。对每个候选运行 --version 或 $PSVersionTable.PSVersion.Major 验证主版本 == 7；输出明确来源、版本、路径。缓存只可放在调用者给的缓存或自己内存。
2. 设置语义：没有有效 pwsh7 时返回结构化 Missing/Invalid，不静默 fallback；PwshService::execute 仅接受已验证路径。测试路径解析可用可控假目录。
3. 执行器：用 pwsh.exe -NoLogo -NoProfile -NonInteractive -Command 或等价方式传脚本；stdout/stderr 按 UTF-8 读，保留退出码和耗时；大输出有界并完整截断提示；支持 timeout、cancellation；Windows Job Object 使超时/取消/关闭时杀整棵进程树（含子脚本），不留下孤儿。中文路径与输出不乱码。
4. 不自己发明审批/沙箱：只暴露可被权限层调用的低层执行；不改变 pi 的 powershell 工具本身。

## 验收标准

- [ ] 在无根 Cargo.toml 的当前 main 上：cargo fmt --manifest-path crates/just-platform-win/Cargo.toml -- --check；cargo test --manifest-path crates/just-platform-win/Cargo.toml 全过；cargo clippy --manifest-path crates/just-platform-win/Cargo.toml --all-targets -- -D warnings 无错。
- [ ] 真机测到 7.6.7：discover 默认返回 C:/Program Files/PowerShell/7/pwsh.exe 或 PATH 的 pwsh.exe；override 不存在返回 Missing 且不调用 powershell.exe；子进程 sleep 30 秒被取消后 3 秒内消失（用 PID 或 Job 证据）。
- [ ] git diff --name-only main...HEAD 只在 crates/just-platform-win/。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0（注释是人工检查步骤）。

    cargo fmt --manifest-path crates/just-platform-win/Cargo.toml -- --check
    cargo test --manifest-path crates/just-platform-win/Cargo.toml
    cargo clippy --manifest-path crates/just-platform-win/Cargo.toml --all-targets -- -D warnings
    pwsh -NoProfile -Command '$PSVersionTable.PSVersion.ToString()'
    git diff --name-only main...HEAD

## 分支与提交要求

- 只从最新 main 开一个仓库外 worktree；分支名 ticket/04-pwsh7-service，路径 D:/Project/just tree/04-pwsh7-service。不切共用的 main 工作树。
- 只提交本工单允许路径的改动。不 git push（本仓库无 remote）、不设置 remote、不自行 merge 或 rebase 别人的分支。
- 不 stage 或提交 Cargo.lock（cargo 可能生成/修改它，留给协调者）；不要提交构建产物、.runtime、临时文件。
- 提交信息用小写 conventional commit 且含 (JA-04)。建议：feat(pwsh): add PowerShell 7 discovery and validation；feat(pwsh): execute with timeout and job cleanup；test(pwsh): cover discovery and cancellation。
- 完成后回报：工单号、分支名、worktree 路径、每个 commit SHA、变更文件列表、逐条验证命令与真实结果、偏离/未解决风险。未通过的项目照实报 FAIL，不要声称通过。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md 的清单审：首先 git diff --name-only main...HEAD 是否越界；其次逐条对照验收标准；再跑验证命令。审阅通过后由 lead rebase 到当时 main，再 --no-ff merge（不 force-push）。
