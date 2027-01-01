# 可直接复制给其他对话的完整提示词 — JA-01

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

**工单：JA-01 — 可启动的 Codex 式 GPUI 骨架与共享契约**
**前置依赖：** 无（基线提交 68cd9ca 后即可开始）

**目标：** 建立后续所有工单共享的编译基线和第一眼可见的 Codex 式中文界面骨架：一个能启动的 just-app 窗口、just-ui 的设计 token/基础组件、just-contracts 的领域 DTO。本轮不接真实后端，页面用真实空状态，不得塞虚构会话或假聊天。

## 开始前与分支命令（Windows PowerShell）

先确认仓库状态、依赖已合并，再创建你的独立 worktree。若 worktree 目录或分支已存在，停下来报告，不要删除或复用。

    cd "D:/Project/12.29 Just Agent"
    git status --short --branch
    git log --oneline -15 main
    git worktree add "D:/Project/just tree/01-foundation-codex-shell" -b ticket/01-foundation-codex-shell main
    cd "D:/Project/just tree/01-foundation-codex-shell"
    git status --short

依赖门槛：无（基线提交 68cd9ca 后即可开始）。若上面 git log 看不到前置工单的合并提交（merge(JA-XX)）或前一票的 crate 不在 main，停止并回报“前置未合，未开工”；不得直接去别的分支抄代码。

## 允许修改的文件、目录与接口边界

- 根 Cargo.toml（只此工单可创建）、rustfmt.toml、rust-toolchain.toml
- crates/just-contracts/**（新建；共享领域类型，唯一所有者）
- crates/just-ui/**（新建；设计系统与基础组件，唯一所有者）
- crates/just-app/**（新建；可启动的静态壳，唯一所有者）

接口边界：先写 crates/just-contracts 并使其稳定。只此工单能改共享类型；后面所有票依赖它。UI 只做骨架与组件，不实现数据读写。新增 crate 都可被根 members 的 crates/* 自动包含，因此不要改根 Cargo.toml。

## 禁止修改范围

除上述路径之外全部禁止。尤其不要改 .gitignore、docs/**、.scratch/**、pi-gpui.app/** 或其他工单的 crate；不要调用 pi、pwsh7、网络或写应用数据。不要提交 Cargo.lock。

## 必须交付

1. 根 Cargo.toml：Rust edition 2024 的 workspace，members = ["crates/*"]；workspace 内统一包版本、license、依赖约束。优先使用本机已缓存的 gpui 0.3.0；不要求联网。
2. crates/just-contracts：serde 可序列化的共享类型，作为唯一接口真源：Id 字符串别名；Workspace{id,path,display_name,trusted,pinned,last_opened_at}；ConversationMeta{id,workspace_id: Option<Id>,title,session_path,prompt_preset_id,model_ref,thinking,permission,computer_use,origin,pinned,archived,status,created_at,updated_at}；ConversationOrigin::Main|Side{origin_conversation_id,after_entry_id:Option<String>}|Subagent；ConversationStatus::Idle|Starting|Running|WaitingApproval|Stopping|Error|Suspended；CapabilityKind::Skill|Mcp；Capability；Scope::Global|Workspace(Id)；Override::Inherit|On|Off；Group；PromptPreset{mode: Append|Replace}；ProviderProfile/ModelSpec/ThinkingLevel；PermissionPreset::ReadOnly|WorkspaceWrite|FullAccess；Task/TaskStatus；以及带结构原因的 ServiceError。必要时给共享空白 traits，并在 crate README 写清它们只是边界，不实现业务。
3. crates/just-ui：浅色/深色主题 token（背景、sidebar、surface、border、主次文本、单一强调色、危险色、圆角、间距、字阶、动效时长）；中文 UI 字体回退（Windows 系统字体）和等宽字体；基础组件（按钮、图标按钮、输入、徽标、下拉、开关、模态、Toast、右键菜单基础、滚动条）；紧凑克制，中性石墨/瓷白、细边框、轻阴影，不做玻璃拟态、彩色渐变或圆角大卡。
4. crates/just-ui 的 CodexShell：左侧单栏（Top: Just 品牌、折叠；新对话通栏 + 搜索；导航项 插件、Skill / MCP、自动化；项目 空状态与 聊天 空状态；底部 设置）；中央顶部细栏（标题、工作区路径、提示词预设胶囊、右侧面板按钮）；中央消息空态；底部固定的大圆角输入框（内部上排输入、下排左有 +、权限、电脑操作、计划模式，右有 模型 · 思考强度 与发送按钮）；右侧 Review 面板默认收起，可从按钮展开为 审阅/文件/时间线/任务/侧边对话/上下文 tabs；设置整窗页的左侧分类导航（通用、外观、模型与提供商、权限、系统提示词、Skill、MCP、电脑操作、插件、快捷键、关于）与右侧空态；通用居中模态示例。界面文案中文。
5. crates/just-app：启动真实 GPUI 窗口并显示此壳；窗口默认约 1280×820，最小 960×600；可切换浅/深色（至少通过 --theme smoke 或临时按钮可验证），Ctrl+B 收起左栏；提供不依赖 UI 环境的 --self-check 选项或纯逻辑测试，让 CI 能确认壳构造并退出 0。此轮不启动任何子进程。
6. crates/just-contracts/README.md 写共享类型的不变量，并明确改变这些公共类型必须经协调者。

## 验收标准

- [ ] cargo fmt --all -- --check 通过；cargo check -p just-app 通过；cargo test --workspace 通过。
- [ ] cargo run -p just-app 可在 Windows 11 打开中文壳：1280×820 下默认看到完整 Codex 式左栏/中央/底部输入/右侧默认收起；960×600 不重叠、不溢出；浅/深色切换不闪烁；Ctrl+B 生效；模态 Esc 关闭。
- [ ] 视觉看齐 Codex：单左栏（不另造图标 rail）、中性克制、信息密度高、无占位英文乱码、无虚构示例数据。没有 Electron/WebView/Chromium 依赖，未启动 pi/pwsh。
- [ ] git diff --name-only main...HEAD 只落在允许路径。

## 验证命令（在工单 worktree 根目录执行，每条退出 0 才算过）

    cargo fmt --all -- --check
    cargo check -p just-app
    cargo test --workspace
    cargo run -p just-app   # 人工看浅色/深色、1280×820 与 960×600；没有桌面会话时至少跑 --self-check
    git diff --name-only main...HEAD

## 提交、推送与完成回报

- 只在 ticket/01-foundation-codex-shell 分支上工作；不切 main、不改 main 工作树。仓库没有 remote：绝对不 push，不添加 remote。
- 只 git add 本工单允许路径；绝不 stage Cargo.lock；不要提交 target、.runtime、日志或临时文件。
- 用小而清晰的 conventional commits，消息含 (JA-01)。建议至少两个小提交：feat(contracts): define phase1 shared domain types；feat(ui): add Codex-style GPUI shell and theme。
- 不要自行 merge 到 main 或改写别人的提交；完成后让 lead 审查。
- 最终回报必须包含：① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA；④ git diff --name-only main...HEAD；⑤ 每条验证命令的完整命令 + 实际结果；⑥ 偏离本票/未解决风险/阻塞。没有实际跑就写未跑，不编造数字。

如遇共享契约缺项或必须越界：立即停工并在回报写明具体文件、缺失接口、建议，由 lead 调整；不要改 just-contracts 或别人的 crate。



## 路径更正（2026-12-29）

所有 worktree 统一放在 D:/Project/just tree/<worktree-name> 下（不再放 D:/Project 根）。文内路径已同步更新，请只按更新后的路径执行。
