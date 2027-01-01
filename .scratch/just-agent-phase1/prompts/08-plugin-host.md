# 可直接复制给其他对话的完整提示词 — JA-08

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

**工单：JA-08 — 进程外插件宿主与贡献协议**
**前置依赖：** 无（可独立开工）

**目标：** 搭出“DSH 式自由扩展”的界面插件轨道骨架：读取 plugin.json，启动进程外插件，经 JSONL 交换，暴露贡献点和故障隔离；后续内置页面也能接到这层。

## 开始前与分支命令（Windows PowerShell）

先确认仓库状态，再创建你的独立 worktree。若 worktree 目录或分支已存在，停下来报告，不要删除或复用。

    cd "D:/Project/12.29 Just Agent"
    git status --short --branch
    git log --oneline -15 main
    git worktree add "D:/Project/just tree/08-plugin-host" -b ticket/08-plugin-host main
    cd "D:/Project/just tree/08-plugin-host"
    git status --short

依赖门槛：无（可独立开工）。不需要等其他工单；直接从最新 main 创建 worktree 开工。当前 main 没有根 Cargo.toml，请按下方给本票的 --manifest-path 命令独立自验。

## 允许修改的文件、目录与接口边界

- crates/just-plugin-host/**（新建，唯一所有者）
- fixtures/plugins/**（新建，测试夹具）

接口边界：pi-gpui docs/PLUGINS.md 是协议灵感；做不到兼容的细节写 README 和已知差异。manifest 仍用 plugin.json；贡献 enum 在 crate 内定义，不改 just-contracts。

## 禁止修改范围

不要改 just-ui/just-app/just-contracts 或其他 crate、根文件、docs、.scratch；不执行任意安装包、不联网。不要提交 Cargo.lock。

## 必须交付

1. 插件目录：给一个 plugins_root 参数；每个子目录认 plugin.json（id,name,version,protocol,run...,contributes...）；兼容 pi-gpui protocol=1 命名，校验 id 前缀、可执行路径不能逃出插件目录；坏/版本不对 manifest 进诊断不崩溃。
2. 贡献模型 enum/struct：至少 Command（命令面板）、SidebarItem、RightPanelTab、SettingsSection、ComposerAction、Keybinding、StatusItem、ToolView/piExtension 引用；能注册、列目录、查找 id、路由 action 回调；本票只提供宿主/注册表，不渲染 UI。
3. 宿主：每插件 lazy 启动，stdin/stdout 严格行 JSON；每条消息 JSON 一行，协议 envelope 有 id/method/params 与 response/event/notification；请求有超时和并发 id 关联；stdout 仅协议、stderr 留诊断环；插件进程崩溃/挂起 -> 状态 unhealthy，不拖垮 host，下一次按显式重载才重启；关闭时回收子进程。可设置协议版本拒绝。
4. 测试 fixtures：echo 插件（node）、慢插件、崩溃插件、无效 manifest。测试：成功请求/事件、超时、崩溃隔离、非法 manifest、插件退出清理、贡献注册表幂等。

## 验收标准

- [ ] 在无根 Cargo.toml 的当前 main 上：cargo fmt --manifest-path crates/just-plugin-host/Cargo.toml -- --check；cargo test --manifest-path crates/just-plugin-host/Cargo.toml 全过；cargo clippy --manifest-path crates/just-plugin-host/Cargo.toml --all-targets -- -D warnings 无错。
- [ ] 一个 protocol=1 的 fixture 插件能被发现并回答 get_contributions；挂起或崩溃不阻塞主线程、不杀 host；超时可控。
- [ ] 不依赖任何 webview/Electron；不引入大运行时；git diff --name-only main...HEAD 只在允许路径。

## 验证命令（在工单 worktree 根目录执行，每条退出 0 才算过）

    cargo fmt --manifest-path crates/just-plugin-host/Cargo.toml -- --check
    cargo test --manifest-path crates/just-plugin-host/Cargo.toml
    cargo clippy --manifest-path crates/just-plugin-host/Cargo.toml --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 提交、推送与完成回报

- 只在 ticket/08-plugin-host 分支上工作；不切 main、不改 main 工作树。仓库没有 remote：绝对不 push，不添加 remote。
- 只 git add 本工单允许路径；绝不 stage Cargo.lock；不要提交 target、.runtime、日志或临时文件。
- 用小而清晰的 conventional commits，消息含 (JA-08)。建议：feat(plugin): add manifest and contribution registry；feat(plugin): add JSONL plugin host with isolation；test(plugin): add fixture plugins and crash tests。
- 不要自行 merge 到 main 或改写别人的提交；完成后让 lead 审查。
- 最终回报必须包含：① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA；④ git diff --name-only main...HEAD；⑤ 每条验证命令的完整命令 + 实际结果；⑥ 偏离本票/未解决风险/阻塞。没有实际跑就写未跑，不编造数字。

如遇共享契约缺项或必须越界：立即停工并在回报写明具体文件、缺失接口、建议，由 lead 调整；不要改 just-contracts 或别人的 crate。



## 路径更正（2026-12-29）

所有 worktree 统一放在 D:/Project/just tree/<worktree-name> 下（不再放 D:/Project 根）。文内路径已同步更新，请只按更新后的路径执行。
