# 可直接复制给其他对话的完整提示词 — JA-11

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
    git worktree add "D:/Project/just tree/11-settings-ui" -b ticket/11-settings-ui main
    cd "D:/Project/just tree/11-settings-ui"
    git status --short

前置未合就停并回报“前置未合，未开工”；不要从别的分支/worktree 抄代码。

## 完整工单规范（与仓库 issue 文件一致）

**工单 ID：** JA-11
**Blocked by：** JA-01、JA-02、JA-05（均已合并）
**计划波次：** Wave 4
**状态：** 等待前置合并（blocked）

## What to build（目标）

把已批准的 Codex 式整窗设置体验做成可嵌入的 GPUI 页面集合：左侧分类导航、右侧分组行、有说明和保存反馈；覆盖首版通用/外观/模型/提示词/权限/关于，以及电脑操作、Skill/MCP、插件分区的扩展插槽。

## 允许修改的文件、目录与接口边界

- crates/just-settings-ui/**（新建，唯一所有者）

**接口边界：** 依赖 just-settings 实际 API（已合并）和 just-ui 基础组件。不碰 app；JA-12 会把 SettingsPage 挂到主窗口。

## 禁止修改范围

不要改 just-settings 或 just-ui、just-app 或其他 crate、根文件、docs、.scratch；不要直接发网络请求或写凭据明文；不要提交 Cargo.lock。

## 前置依赖

JA-01、JA-02、JA-05（均已合并）。不到交付时点不要开工；如果合并后的 main 缺少前置 crate/API，停下来报告，不要自行拉别的分支或改别人的 crate。

## 交付内容（验收对象）

1. 以 JA-01 just-ui 基础组件与主题、JA-05 SettingsService 的公开接口写：General（语言简体中文默认，启动行为，默认权限说明，密度）、Appearance（浅/深/跟随系统、字号、减少动态效果）、Models & Providers（提供商卡片列表、添加/编辑表单：名称、baseURL、api 类型、模型 id/能力/上下文/推理档位、默认模型、保存、测试状态占位、不泄露 API key）、Prompt Presets（Pi 默认只读选；新建/改名/复制/删除、Append/Replace 警告、文本编辑预览、范围）、Permissions（三预设说明与切换全局默认、每工作区 model allowlist）、About（版本/许可证/构建信息）。
2. SettingsPage 组件给固定 view id/active section 回调；全部状态从参数/服务而非全局单例。输入校验、保存成功 Toast、失败内联，不阻塞 UI。全中文；布局模仿 Codex 整窗设置：左窄 nav + 右 max-width 列表分组，行内 description 左、控件右。
3. 预留 slot/SettingsExtensionView 给外部插件与 just-computer-ui / 工作流设置区块；本票不实现它们，只给稳定定位点。
4. 全设置搜索：顶部一个搜索框跨所有设置分组匹配标题/关键词/说明，结果按“分类 > 设置项”列出；点击直达并高亮对应项；无结果中文空态。分类导航保持简单（通用、外观、模型与提供商、提示词、权限、工作流默认项占位、关于/其他分组），每行说明在左、控件在右；不做数据仪表盘、不堆折叠面板。搜索匹配逻辑抽成纯函数可单测。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test -p just-settings-ui 全过；cargo clippy -p just-settings-ui --all-targets -- -D warnings。
- [ ] 可构造全套 view 的 smoke test；切换 section 状态正确；模型表单校验空/无效 URL/重复 id；API key 不出现；权限选择调用服务；中文字符串完整；设置搜索能跨分类匹配/跳转；在 960×600 下设置页无溢出。
- [ ] git diff --name-only main...HEAD 只在 crates/just-settings-ui/。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0（注释是人工检查步骤）。

    cargo fmt --all -- --check
    cargo test -p just-settings-ui
    cargo clippy -p just-settings-ui --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 分支与提交要求

- 只从最新 main 开一个仓库外 worktree；分支名 ticket/11-settings-ui，路径 D:/Project/just tree/11-settings-ui。不切共用的 main 工作树。
- 只提交本工单允许路径的改动。不 git push（本仓库无 remote）、不设置 remote、不自行 merge 或 rebase 别人的分支。
- 不 stage 或提交 Cargo.lock（cargo 可能生成/修改它，留给协调者）；不要提交构建产物、.runtime、临时文件。
- 提交信息用小写 conventional commit 且含 (JA-11)。建议：feat(settings-ui): add Codex-style settings navigation and general pages；feat(settings-ui): add provider models prompt permission forms；test(settings-ui): add view state validation。
- 完成后回报：工单号、分支名、worktree 路径、每个 commit SHA、变更文件列表、逐条验证命令与真实结果、偏离/未解决风险。未通过的项目照实报 FAIL，不要声称通过。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md 的清单审：首先 git diff --name-only main...HEAD 是否越界；其次逐条对照验收标准；再跑验证命令。审阅通过后由 lead rebase 到当时 main，再 --no-ff merge（不 force-push）。

## 完成回报格式（必须）

① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA 列表；④ git diff --name-only main...HEAD；⑤ 每条验证命令原文与实际结果（包括通过/失败数，命令无法运行的说明原因）；⑥ 偏离工单、未解决风险、阻塞。未实际跑的写“未跑”，不得编造。

完成后等待 lead 审查；不要自行合并到 main。
