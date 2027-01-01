# 可直接复制给其他对话的完整提示词 — JA-09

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

**工单：JA-09 — 电脑操作入口、设置与原生驱动骨架**
**前置依赖：** JA-01（已合并）

**目标：** 按已确认安全模型实现电脑操作的第一层闭环：默认关闭的权限状态与按应用授权、输入框下方的选择器视图、设置分区和只读 Windows 驱动骨架（枚举窗口/截图，不做系统输入）。

## 开始前与分支命令（Windows PowerShell）

先确认仓库状态、依赖已合并，再创建你的独立 worktree。若 worktree 目录或分支已存在，停下来报告，不要删除或复用。

    cd "D:/Project/12.29 Just Agent"
    git status --short --branch
    git log --oneline -15 main
    git worktree add "D:/Project/just tree/09-computer-use" -b ticket/09-computer-use main
    cd "D:/Project/just tree/09-computer-use"
    git status --short

依赖门槛：JA-01（已合并）。若上面 git log 看不到前置工单的合并提交（merge(JA-XX)）或前一票的 crate 不在 main，停止并回报“前置未合，未开工”；不得直接去别的分支抄代码。

## 允许修改的文件、目录与接口边界

- crates/just-computer/**（新建，唯一所有者）
- crates/just-computer-ui/**（新建，唯一所有者）

接口边界：只读 just-ui 基础组件做 View。不要把电脑操作与 DSH CUA 绑定。后续 JA-12 将其放到 composer 下和 settings。状态条/设置接口留给集成，但 API 文档化。

## 禁止修改范围

不改 just-contracts/ui/其他 crate、根文件、docs、.scratch；不要实际操控当前桌面做测试；不调用网络；不自动修改系统设置；不要提交 Cargo.lock。

## 必须交付

1. crates/just-computer：ComputerUseState{enabled:false 默认, session_id, active_apps, grants}；AppGrant 以 app_id（稳健的 exe 路径或窗口身份）+ 用户决定（Ask 默认 / AllowOnce / AlwaysAllow / AlwaysDeny）存储；AlwaysAllow/Deny 只存在自己的 store（可在 crate 的 state 内存/接口实现，经调用者存）；查询剩余权限。状态机覆盖开/关会话、撤销再询问、会话结束清空临时授权，Always 持久选项保留。安全断言：没有 enabled 与 Allow 不可返回 allowed。
2. Windows 原生适配层：list_visible_top_level_windows -> WindowInfo{id,title,process_name,pid,rect}；capture_window_screenshot(window_id)-> 内存图像/PNG 文件（只读，必须用系统 API 而不是模拟输入）；窗口不存在/失效要返回可读 Error。不要实现 JS/Node。输入动作只留 trait 并返回 NotSupportedForNow，不在本票做真实键鼠。
3. crates/just-computer-ui：两个可嵌入 GPUI 视图：ComposerComputerUseChip（位于输入框下方一排，显示「电脑操作：关闭 / 仅本会话开启」、本会话用过的应用数；点击弹出含总开关、当前会话应用和授权入口的紧凑 popover）和 ComputerUseSettingsView（设置里的整页分区：总开关默认关；说明；已授权应用列表：始终允许/始终拒绝/再次询问；开关：实时预览、操作动画、允许请求使用系统鼠标和键盘，默认不启用系统输入）。中文文案，与 just-ui 风格一致。
4. 不真正写系统授权数据库；用 trait/回调交给 host。测试只测纯权限状态和枚举的容错/空窗口，不读取用户画面。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test -p just-computer -p just-computer-ui 全过；clippy -D warnings。
- [ ] 测试证明：默认 enabled=false；无授权为 Ask；AllowOnce 不跨会话；Always 可查询/撤销；默认不启用系统鼠标键盘；开关关闭后不要返回允许。
- [ ] 在 Windows 上 cargo test 可调 list_visible_top_level_windows（至少返回自身可见窗或空，不能 panic）；截图接口有可用路径但不要求手动截图验收。
- [ ] git diff --name-only main...HEAD 只在允许路径。

## 验证命令（在工单 worktree 根目录执行，每条退出 0 才算过）

    cargo fmt --all -- --check
    cargo test -p just-computer -p just-computer-ui
    cargo clippy -p just-computer -p just-computer-ui --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 提交、推送与完成回报

- 只在 ticket/09-computer-use 分支上工作；不切 main、不改 main 工作树。仓库没有 remote：绝对不 push，不添加 remote。
- 只 git add 本工单允许路径；绝不 stage Cargo.lock；不要提交 target、.runtime、日志或临时文件。
- 用小而清晰的 conventional commits，消息含 (JA-09)。建议：feat(computer): add computer-use permission state；feat(computer): add read-only Windows window inspection；feat(computer-ui): add composer chip and settings view。
- 不要自行 merge 到 main 或改写别人的提交；完成后让 lead 审查。
- 最终回报必须包含：① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA；④ git diff --name-only main...HEAD；⑤ 每条验证命令的完整命令 + 实际结果；⑥ 偏离本票/未解决风险/阻塞。没有实际跑就写未跑，不编造数字。

如遇共享契约缺项或必须越界：立即停工并在回报写明具体文件、缺失接口、建议，由 lead 调整；不要改 just-contracts 或别人的 crate。


## 第二轮派发补充（2026-12-29）

- **验证从简（用户特别交代）**：把本票验收命令各跑一次得到 0 即可；不要做很详细的额外验证、反复压测或写长报告。通过就尽快回报，未通过如实写 FAIL。
- **并行改动的 git 提醒**：现在有 4 个作者对话同时在不同 ticket/* 分支/worktree 上工作，main 可能在你工作期间新增别的 merge/commit，git worktree list 也会多出别人目录。这是预期行为，不要惊讶，不要停下来等，不要 reset/clean/改别人的 worktree，不要自行 rebase main。只在你自己的分支提交，lead 负责 rebase 和合并。


## 路径更正（2026-12-29）

所有 worktree 统一放在 D:/Project/just tree/<worktree-name> 下（不再放 D:/Project 根）。文内路径已同步更新，请只按更新后的路径执行。
