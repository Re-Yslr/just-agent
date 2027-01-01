# 可直接复制给其他对话的完整提示词 — JA-14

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
    git worktree add "D:/Project/just tree/14-flow-ui" -b ticket/14-flow-ui main
    cd "D:/Project/just tree/14-flow-ui"
    git status --short

前置未合就停并回报“前置未合，未开工”；不要从别的分支/worktree 抄代码。

## 完整工单规范（与仓库 issue 文件一致）

**工单 ID：** JA-14
**Blocked by：** JA-13（合并后）
**计划波次：** 5（新工作流 UI）
**状态：** 等待 JA-13 合并

## What to build（目标）

实现可嵌入的 ComfyUI 式工作流地图编辑器/运行可视化，保持 Codex 式安静与低占用；让所有节点属性可配置、可鼠标操作，并为后续 app 接线提供清晰事件。

## 允许修改的文件、目录与接口边界

- crates/just-flow-ui/**（新建，唯一所有者）

纯 GPUI 视图组件库，依赖 just-flow-core、just-ui、gpui；不改 just-ui/app/其他 crate。不读数据库、不启动 pi、不执行图、不发网络请求。通过输入 props/overlay 与输出意图/回调与宿主解耦。

## 禁止修改范围

不改 just-ui、just-app、just-flow-core 或根文件；不在 UI 里实现调度、持久化或模型调用；不引入 WebView/Electron/重型画布依赖；不要提交 Cargo.lock。

## 前置依赖

JA-13（合并后）。不到交付时点不要开工；缺前置 crate/API 时停并报告，不自行拉分支或改别人 crate。

## 交付内容（验收对象）

1. 可嵌入的 WorkflowMapView（或同等清晰公开 API）：接收图文档、选中项、运行状态 overlay、可选子代理活动提示、只读/可编辑；发出意图枚举/回调（创建节点、移动节点、连边、断边、改参数、设首领、屏蔽/恢复、删除、选择等）。不直接改后端状态。
2. 画布交互：滚轮以指针为中心缩放（限制合理范围）、中键拖动画布、左键拖节点、从输出口拖到兼容输入口连线并给合法/非法视觉反馈、选择节点/边、Delete 删除选中的非首领项、双击空白打开带搜索的分类节点面板并在指针处创建；内置所有节点类型与动态注入的插件节点描述。视口/hit-test/坐标转换是纯函数可单测。
3. 节点卡片与端口：中文名称和图标/色分类、输入左/输出右、Dispatch 每个目标动态输出口、Bypass 灰化标记、运行状态（待命/等待/运行中/等待用户/完成/跳过/失败/中断）与当前选中显著边框；连线在节点下、可命中、有方向；禁用/只读时相应交互关闭。
4. 右键菜单：Agent「设为首领」（全局唯一）、所有节点「屏蔽/恢复」（旁路）、重命名、删除、打开参数；每个节点都有内部参数 inspector：Loader 四类、Dispatch 目标排序/增删（从现有 Agent 选择）、Judge 条件与可选模型、Plugin 按参数 JSON Schema 生成简洁表单并显示校验错误、Merge/Relay/Agent 显示必要只读信息；Agent 绑定对话并支持从已有对话添加。
5. 运行 overlay 与同步接口：focus/reveal_node 可从宿主定位高亮；节点/端口/连线状态随 overlay 更新；外部对图的更新在不打断正在进行的拖拽时合并；运行中的图快照/编辑禁用策略由 props 控制。
6. 子代理渐显渐隐：接收每个 Agent 的暂态子代理活动列表，只作父节点周围小型幽灵标记（最多显示 N 个并汇总更多），周期性渐显渐隐，不进入图文档/端口命中/布局；尊重减少动态效果。
7. 视觉风格用 just-ui 主题 token 与现有 Lucide 图标，文案全中文；不做仪表盘、不堆信息。实现轻量：视口裁剪、边缓存/简化绘制、避免每帧大量分配。给 100 节点/200 边提供可重复的性能测量入口或纯计算计时；最终 50fps 目标由集成票实测，不得伪造帧率。
8. 测试：点/线/缩放坐标公式；创建/拖动/连线兼容/唯一端口/删除；右键设首领与旁路；四类 loader 表单、dispatch 动态口、judge、schema 插件表单；运行状态切换；focus/reveal；子代理幽灵不入图；100/200 文档状态转换/批量布局耗时有记录。GPU 允许时可自检构造全部视图；无 GPU 环境至少 cargo test/check 通过并说明未做的 GUI 目检。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo test --offline -p just-flow-ui 全过；cargo clippy --offline -p just-flow-ui --all-targets -- -D warnings。
- [ ] git diff --name-only main...HEAD 只在 crates/just-flow-ui/；无 WebView/Electron。
- [ ] API README 给 JA-12 接线步骤与事件列表；未实测的 GPU 性能项目如实标注。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0。

    cargo fmt --all -- --check
    cargo test --offline -p just-flow-ui
    cargo clippy --offline -p just-flow-ui --all-targets -- -D warnings
    git diff --name-only main...HEAD

## 分支与提交要求

- 只从最新 main 开仓库外 worktree；分支 ticket/14-flow-ui，路径 D:/Project/just tree/14-flow-ui。不切共用 main 工作树。
- 只提交允许路径；不 push、不设置 remote、不自行 merge 或 rebase 别人分支。
- 不 stage/提交 Cargo.lock；不提交构建产物、.runtime、临时文件。
- 提交用小写 conventional commit 且含 (JA-14)。建议：feat(flow-ui): add pan zoom canvas and node cards；feat(flow-ui): add edge dragging inspector and context actions；test(flow-ui): cover viewport graph editing and status overlays。
- 完成后回报：工单号、分支/worktree、commit SHA 列表、文件列表、逐条实际验证输出、偏离/风险。未通过照实报 FAIL。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md：先查路径越界，再逐条验收并复跑。审阅通过后 lead rebase 并 --no-ff merge。

## 完成回报格式（必须）

① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA 列表；④ git diff --name-only main...HEAD；⑤ 每条验证命令原文与实际结果（包括通过/失败数，命令无法运行的说明原因）；⑥ 偏离工单、未解决风险、阻塞。未实际跑的写“未跑”，不得编造。

完成后等待 lead 审查；不要自行合并到 main。
