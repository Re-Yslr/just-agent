# 01: 可启动的 Codex 式 GPUI 骨架与共享契约

**工单 ID：** JA-01  
**Blocked by：** 无（基线提交 68cd9ca 后即可开始）  
**计划波次：** Wave 1  
**状态：** 可认领（ready-for-agent）

## What to build（目标）

建立后续所有工单共享的编译基线和第一眼可见的 Codex 式中文界面骨架：一个能启动的 just-app 窗口、just-ui 的设计 token/基础组件、just-contracts 的领域 DTO。本轮不接真实后端，页面用真实空状态，不得塞虚构会话或假聊天。

## 允许修改的文件、目录与接口边界

- 根 Cargo.toml（只此工单可创建）、rustfmt.toml、rust-toolchain.toml
- crates/just-contracts/**（新建；共享领域类型，唯一所有者）
- crates/just-ui/**（新建；设计系统与基础组件，唯一所有者）
- crates/just-app/**（新建；可启动的静态壳，唯一所有者）

**接口边界：** 先写 crates/just-contracts 并使其稳定。只此工单能改共享类型；后面所有票依赖它。UI 只做骨架与组件，不实现数据读写。新增 crate 都可被根 members 的 crates/* 自动包含，因此不要改根 Cargo.toml。

## 禁止修改范围

除上述路径之外全部禁止。尤其不要改 .gitignore、docs/**、.scratch/**、pi-gpui.app/** 或其他工单的 crate；不要调用 pi、pwsh7、网络或写应用数据。不要提交 Cargo.lock。

## 前置依赖

无（基线提交 68cd9ca 后即可开始）。不到交付时点不要开工；如果合并后的 main 缺少前置 crate/API，停下来报告，不要自行拉别的分支或改别人的 crate。

## 交付内容（验收对象）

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

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0（注释是人工检查步骤）。

    cargo fmt --all -- --check
    cargo check -p just-app
    cargo test --workspace
    cargo run -p just-app   # 人工看浅色/深色、1280×820 与 960×600；没有桌面会话时至少跑 --self-check
    git diff --name-only main...HEAD

## 分支与提交要求

- 只从最新 main 开一个仓库外 worktree；分支名 ticket/01-foundation-codex-shell，路径 D:/Project/just tree/01-foundation-codex-shell。不切共用的 main 工作树。
- 只提交本工单允许路径的改动。不 git push（本仓库无 remote）、不设置 remote、不自行 merge 或 rebase 别人的分支。
- 不 stage 或提交 Cargo.lock（cargo 可能生成/修改它，留给协调者）；不要提交构建产物、.runtime、临时文件。
- 提交信息用小写 conventional commit 且含 (JA-01)。建议至少两个小提交：feat(contracts): define phase1 shared domain types；feat(ui): add Codex-style GPUI shell and theme。
- 完成后回报：工单号、分支名、worktree 路径、每个 commit SHA、变更文件列表、逐条验证命令与真实结果、偏离/未解决风险。未通过的项目照实报 FAIL，不要声称通过。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md 的清单审：首先 git diff --name-only main...HEAD 是否越界；其次逐条对照验收标准；再跑验证命令。审阅通过后由 lead rebase 到当时 main，再 --no-ff merge（不 force-push）。
