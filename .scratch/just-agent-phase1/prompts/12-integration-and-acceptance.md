# 可直接复制给其他对话的完整提示词 — JA-12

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
    git worktree add "D:/Project/just tree/12-integration-and-acceptance" -b ticket/12-integration-and-acceptance main
    cd "D:/Project/just tree/12-integration-and-acceptance"
    git status --short

前置未合就停并回报“前置未合，未开工”；不要从别的分支/worktree 抄代码。

## 完整工单规范（与仓库 issue 文件一致）

**工单 ID：** JA-12
**Blocked by：** JA-01 到 JA-11 与 JA-13 到 JA-18 全部合并
**计划波次：** 9（最终集成）
**状态：** 等待全部前置合并

## What to build（目标）

把真实对话、设置、工作区管理与新工作流地图、引擎、持久化、真实代理网关和第三方节点接成一个可启动、可对话、可编辑地图、可启动/暂停/停止/继续的 Just Agent 首版核心，并补端到端验收、性能测量和文档。不得用静态假界面冒充已完成。

## 允许修改的文件、目录与接口边界

- crates/just-app/**（唯一最终装配者）
- tests/e2e/**（新建）
- scripts/acceptance.ps1（新建/更新）
- docs/acceptance/**（新建）
- README.md
- 确需极少 UI 接线时可在 just-app 内写适配层；不改各业务 crate。发现业务 bug 报告 lead 另安排。

## 禁止修改范围

不改 just-contracts/ui/flow-core/flow-engine/flow-ui/flow-store/flow-bridge/just-plugin-host/just-settings/catalog/workbench/computer/session/pi/store 等业务实现；不改 .gitignore/.scratch/原调研 docs；不提交 Cargo.lock；不发真实外网模型请求（e2e 用 fake pi/runtime/plugin）。

## 前置依赖

JA-01 到 JA-11 与 JA-13 到 JA-18 全部已合并。不到交付时点不要开工；缺接口按实际合并文档在 just-app 适配并记录，不改别人 crate。

## 交付内容（验收对象）

1. crates/just-app 最终装配：SqliteStore + SettingsService + PwshService + PiSupervisor + Catalog + Workbench（若合并）+ PluginHost + ComputerUse + FlowStore + FlowEngine + FlowBridge。启动时加载工作区/对话/地图；真实聊天可用；保持 Codex 式单左栏、安静深色、默认收起 Review。
2. 视图与同步：工作区顶部「对话｜地图」切换；左栏是同一批 Agent 对话列表，协作中显示轻量状态点/徽标，运行中相关输入只读或走审批/回答提示；未参与对话照常使用。点击左栏在对话视图打开该会话，在地图视图选中并定位节点（打开该节点对话抽屉）；双击节点打开同一对话。节点改名同步左栏/对话标题；新建对话自动新增 Agent 节点（绑定 conversation_id），删除/归档遵守契约 §1/§2。
3. 地图接线：双击空白创建内置/插件节点；拖动节点/连线/平移缩放/右键设首领/屏蔽旁路/改名/删除/内部参数 inspector；编辑保存为带 revision 的地图 JSON（冲突不覆盖，提示重载/合并）；运行期间显示启动时快照，不把运行中编辑混入当前 Run。分发节点的目标变化反映到动态输出口。
4. 运行控制：启动按钮弹出轻量输入（默认“按已制定的计划开始执行”）；启动/暂停/停止/继续；默认最多 32 轮可在合适设置/启动项配置；无首领或无效图给出中文诊断且不创建 Run。Run 状态/节点状态/连线状态反馈来自真实引擎投影；失败显示可操作错误；关闭重开后未完成 Run 显示可继续，点继续必须严格复用已完成结果、只向被中断对话发“继续”，已完成对话不再调用。子代理活动只作父节点附近周期性渐显渐隐，不入图数据/引擎轮次。
5. 自定义节点：从配置插件目录发现示例第三方节点并与内置节点一起出现在可创建节点面板；参数表单/错误来自 core 节点描述与校验；示例实际跑通一次输出。
6. 设置入口：接入 JA-11 设置页（若已合并）；至少所有实际存在设置可导航保存；若某些旧设置项尚未实现必须显示诚实空态，不放假开关。全中文。
7. 端到端 tests/e2e（fake pi/内存可接受的运行入口）至少覆盖：
   - 新建工作区→新建多个独立会话→普通聊天/历史恢复（复用 JA-10）；
   - 首领 + 两角色：用户与首领聊计划→点启动→首领分发→各角色在各自会话生成→同轮汇合带来源回首领→第二轮继续派发→最终答复 Run 完成；默认最多轮次生效；
   - 判断 yes/no 与跳过、四类加载注入非用户气泡、无分发输出广播、旁路屏蔽；
   - 分发漏发/未知/重复错误可纠正；中途暂停→继续不重做；中断后继续只给被中断对话发“继续”、完成对话调用次数不变；
   - 第三方示例节点经 real plugin host 进程执行返回正确输出，坏参数给出诊断；
   - 全局快捷键/基本布局/默认深色/中文/空态 smoke；如环境无 GPU 无法跑 UI e2e，必须把核心状态 e2e 跑通并如实说明未做部分，不能伪造窗口断言。
8. scripts/acceptance.ps1：一键 fmt/check/test/clippy/build --release + 相关 e2e，核对默认权限/电脑操作默认关闭/pwsh缺失报错行为，并实测低占用指标（按当前用户确认值，不改阈值）：空闲工作集 ≤120 MiB；空闲（无活跃 Run）CPU 接近 0（30s 采样）；100 节点/200 边地图拖动缩放 ≥50 fps（可用窗口内真实测量或可重复帧计时，注明方法；无法测则 FAIL/未测，不伪造）；关闭会话/停止 Run 后子进程与资源释放。每项 PASS/FAIL 和实际数值写 docs/acceptance/，不达标如实报告不改阈值。
9. README.md 中文：构建/运行/依赖（Rust/Windows/pwsh7/Node/pi staging）、架构简述、数据目录、安全提醒（默认完全权限；电脑操作默认关）、已实现 vs 未实现、测试与验收、如何安装示例自定义节点。docs/acceptance/latest-template.md 留证据表。

## 验收标准

- [ ] cargo fmt --all -- --check；cargo clippy --workspace --all-targets --offline -- -D warnings；cargo test --workspace --offline；cargo build --release --offline 全部通过并记录数字。
- [ ] tests/e2e/验收脚本可重复；真实引擎+持久层+fake agent 场景通过；UI 能编译启动，无 Electron/WebView。
- [ ] 默认 FullAccess、电脑操作默认关、pwsh7 缺失不降级；工作流全部用户确认语义在代码与 e2e 中成立。
- [ ] README/验收报告与事实一致；git diff --name-only main...HEAD 只允许路径；没有别人未提交改动。

## 验证命令

在工单 worktree 根目录运行；每条都应退出 0（无法执行的 GUI 项在汇报中列明）。

    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets --offline -- -D warnings
    cargo test --workspace --offline
    cargo build --release --offline
    pwsh -NoProfile -File scripts/acceptance.ps1
    git diff --name-only main...HEAD

## 分支与提交要求

- 从最新 main 开仓库外 worktree：ticket/12-integration-and-acceptance，路径 D:/Project/just tree/12-integration-and-acceptance。不切共用 main。
- 只提交允许路径；不 push、不设置 remote、不自行 merge/rebase 别人分支。
- 不 stage/提交 Cargo.lock；不提交构建产物、.runtime、临时文件。
- conventional commits 含 (JA-12)。建议：feat(app): wire workflow map engine and sessions；feat(app): add flow controls sidebar sync and recovery；test(e2e): cover multi-agent rounds judge loaders resume and plugins；chore: add acceptance script and workflow docs。
- 完成后回报：工单号、分支/worktree、commit SHA、文件、逐条真实验证输出与实测数字、偏离/风险。未通过照实写 FAIL。

## 给协调者的审阅焦点

按 ../REVIEW-AND-MERGE.md：先查路径越界，再逐条对照 WORKFLOW-CONTRACT 与用户 Q1–Q24；重点检查真实引擎接线而非演示假状态，继续语义、左栏/地图同步、第三方节点进程、性能实测可信。通过后 lead rebase + --no-ff merge。

## 完成回报格式（必须）

① 工单号；② 分支名与 worktree；③ git log --oneline main..HEAD 的 commit SHA 列表；④ git diff --name-only main...HEAD；⑤ 每条验证命令原文与实际结果（包括通过/失败数，命令无法运行的说明原因）；⑥ 偏离工单、未解决风险、阻塞。未实际跑的写“未跑”，不得编造。

完成后等待 lead 审查；不要自行合并到 main。
