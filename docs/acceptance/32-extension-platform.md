# JA-32 验收文档 — 扩展能力完善四路集成（lead）

- 设计基线：[JA-32 总体方案](<../design/ja32-extension-platform.md>)；公共契约与四份工单交付见工单目录 `D:/Project/just tree/`。
- 集成基线：`ja32/base = 4b3dc25b3d4c011c2da6945d13a9db343200e8ac`（原 main `4db4514` 的工作区快照）；集成分支 `ja32/integration`，集成 worktree `D:/Project/just tree/_integration/worktree`。
- 集成交付提交序列（最终以 `git log ja32/base..ja32/integration` 为准）：

| 提交 | 内容 |
| --- | --- |
| `221b5f0` | merge `ticket/ja32-01-runtime-hooks`（`02a07eb`） |
| `93a59fa` | merge `ticket/ja32-03-composer-subagents`（`47fafbc`） |
| `dd2ae17` | merge `ticket/ja32-04-task-timeline`（`0a42432`） |
| `542ff19` | 集成修正：时间线迁移重编号为 v9、SCHEMA_VERSION=9 与断言更新 |
| `27fd037` | 集成接线：runtime 10 工具、子代理 Hook/通知、时间线 guidance、周期报告调度器 |
| `5441ce4` | merge `ticket/ja32-02-skills-mcp`（`9619f38`）+ 共享 Catalog、运行时失效与“/”技能过滤 |
| 本文档与文档提交 | README/GLOSSARY/ADR 0004/验收 32 与 29、31 增量说明 |

四路工单均已独立审查通过：`_reviews/01-review-r2.md`、`02-review-r2.md`、`03-review-r3.md`、`04-review-r2.md`。

## 1. 四路交付与集成结果

### 1.1 运行时、Hooks 与 pwsh7（工单 01）

- 新增 `just-hooks`、`just-runtime`、`just-session/src/runtime.rs`、`extensions/just-runtime` 与宿主接线 `runtime_wiring.rs` / `hooks_ui.rs` / `environment_ui.rs`。
- 普通聊天、工作流 Agent 与子代理统一走 `RuntimeHost::base_options`：`--no-extensions --no-skills`、只显式加载 `just-runtime` 与受信 TS 扩展、逐个 `--skill <abs>` 启用 effective 技能、`--no-mcp` 并由扩展经宿主桥注册连接器；Windows 下若 pwsh7 可用则 `--tools +powershell,-bash` 并前置 PATH，缺失时 `preflight_send` 在发送前阻止。
- 14 事件声明式 Hook、默认/项目 hooks.json 信任与哈希、启动审查模态、`/hooks`、TS 扩展显式治理、环境页真实工具链检测与 pwsh7 路径覆盖均已接入真实 `just-app`。
- 集成后核对：`extensions/just-tasks` 不在 base 参数中（`--no-extensions` 仅显式加载 `just-runtime`/受信 TS），`just_task_*` 不再由普通会话加载；`runtime_layering` 测试对显式 extensions 顺序、`--no-extensions/--no-skills/--no-mcp`、flow overlay 清除与失效有断言。未以真实 pi 端到端列出工具清单，见 §4。

### 1.2 技能发现、真实连接器与目录（工单 02）

- `just-catalog` 完成多根技能发现（应用技能库、全局智能体/pi、用户级/自定义根、受信项目/祖先、符号链接与 junction 防环）、同名覆盖、frontmatter `disable-model-invocation` / `user-invocable`、孤儿清理与文件监听（200ms 轮询 + 400ms 防抖）。
- `RealMcpConnector` 替换生产 Stub：本地进程完整握手/工具清单分页/超时杀进程树，网络端点走 WinHTTP JSON POST 与基础事件流；`$VAR` 引用不落明文；授权登录类端点明确报中文不支持（无 OAuth）。
- 首次 pi 迁移向导（标志 `just-agent.catalog.migrated`、同名冲突不覆盖、不删改 pi 原文件）、设置页“技能｜连接器”共享面板、项目浮层/添加工作区、窄布局覆盖层、键盘可达与可复用控件（`just-ui::controls`）均已合并。
- 集成：`App` 创建唯一 `Catalog` 并同时传给 `RuntimeWiring` 与 `AppBackend::spawn_with_catalog_and_runtime`；`AppCatalogPort` 直接调用 `Catalog::runtime_skill_bindings` / `runtime_mcp_servers`，`/` 菜单用 `runtime_skill_bindings(...).filter(user_invocable)`。技能/MCP 开关、分组、增删、导入、迁移、刷新、watcher 与工作区信任变化后调用 `invalidate_all_runtime`，关闭空闲 pi 进程使下一回合重建（不打断进行中的回合）。

### 1.3 `@` / `/`、手动压缩、子代理与会话面板（工单 03）

- `just-chat-ui::composer` 的 `@` 文件/文件夹引用（引号路径、目录下钻、绝对路径、不读内容）与 `/` 菜单（指令/技能/模板、IME/鼠标/键盘状态机）合并；新增 `WorkspaceFileIndex` 与 `composer_sources` 模板扫描。
- `/compact` 通过 `ChatWorker::Compact` 调真实 `SessionOrchestrator::compact`（仅空闲，运行中拒绝并给中文提示）；`/model`、`/thinking`、`/permission`、`/export`、`/restart`、`/settings`、`/help`、`/hooks` 继续走既有真实命令或视图，未知 `/xxx` 普通发送。`/hooks` 集成后打开 `SettingsSection::Hooks`。
- 新 crate `just-subagents`：`SubagentManager` 管理持久化子会话（schema v9 `subagents` 表）与 5 个工具处理器；集成层 `register_integrated_tools` 注册 10 个运行时工具（5 子代理 + 5 时间线），`SubagentRuntimeTool` 对 `wait_agent` 用可停止等待，`subagent` 成功后把 `take_start_context` 推入父会话待处理上下文。
- 子代理 Hook 适配 `RuntimeSubagentHooks`（Start/Stop；Stop 支持 `stop_hook_active`、`continue:false` 粘性阻断）；PermissionRequest 由 01 编排器在审批前统一评估，适配器不再重复执行；完成通知由 50ms 轮询泵在父会话空闲时注入 `RuntimeNotification`。
- 右栏 `ReviewTab` 五项（会话/审阅/文件/时间线/侧边对话，默认会话），左/右面板开关与宽度/当前 tab 持久化；会话 tab 显示环境与可达子智能体、自动折叠与耗时、点击进入子会话、顶栏父/子面包屑；地图显示运行中子代理幽灵；真实窗口键盘/隐藏与设置子代理子页（默认模型/思考、深度 0–3、并发默认 8/上限 32）。

### 1.4 任务时间线与周期报告（工单 04）

- `just-store` 迁移 `task_timeline` 在集成中重编号为 v9（`SCHEMA_VERSION=9`），`just-workbench::TaskTimelineService` 提供任务树（六态、权重、note、优先级、history）、讨论、报告、导入导出与 5 个工具处理器；`timeline` guidance（planning/state/maintenance）已由 `RuntimeWiring` 注入，子代理上下文隐藏时间线/子代理工具。
- `just-workbench-ui::TaskTimelineView` 已挂到右栏 `ReviewTab::Timeline`（原旧活动投影与 Tasks 分支不再挂载）；运行状态由 `sync_timeline_running_flags` 同步，运行中拒绝删除树与导入计划；树归属与讨论清理在事务内校验。
- 集成层新增真实 `OrchestratorSummaryRunner`（调用 `SessionOrchestrator::run_isolated_model_prompt`，一次性 pi：`--no-extensions --no-tools --no-context-files --no-session`）与 `OrchestratorTranscriptProvider`（按 conversation 和时间窗口从 snapshot 提取主会话用户/助手/工具行，16k 截断）；60s 后台 tick 对有活动树的主会话记录活动水位并调用 `generate_due_reports`。
- 报告门禁：解析时间线总结模型（回退全局默认）→ runner 的 `model_id` 一致校验 → 非空 transcript 片段；`NoModel`/未注入 runner 记独立 notice 跳过，解析/片段/写入错误记 failure，成功写入清理旧 failure/notice；活动水位按累计工具调用差值与任务更新时间判定。

### 1.5 设置与布局汇总

- `SettingsSection::ALL` 14 项：常规 / 外观 / 配置 / 个性化 / Git 集成 / 环境 / 工作树 / 浏览器使用 / 电脑操控 / 已归档对话 / 通知 / 技能与插件 / 钩子与扩展 / 关于；`McpServers` 等旧变体归一化到隐藏兼容映射。
- `ConfigSubpage::ALL` 6 项（模型与提供商 / 默认模型 / Agent 预设 / 权限 / 工作流默认项 / 子代理）；`BUILTIN_SLOTS` 6 项；Hooks 与环境为真实视图，未实装的 Git/工作树/浏览器/工作流默认项仍为诚实空态。
- 集成冲突处理：合并 04 时间线迁移为 v9；`just-ui` success/warning/info/soft 语义色去重；ReviewTab 采用 03 的 5 项并将 04 的 `TaskTimelineView` 挂到 Timeline；`main.rs` self-check 期望 `session_panel_tabs=5 settings_sections=14`；合并后已删除 02 分支遗留的临时 `AppWorkbenchHost` 局部变量。

## 2. 自动验证命令与实测结果（集成 worktree，离线）

| 命令 | 实测结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 退出码 0 |
| `cargo check --workspace --all-targets --offline` | 退出码 0；仅有基线 manifest `missing [lints]` 提示（just-plugin-host / just-platform-win / just-pi） |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | 退出码 0；仅上述基线 manifest 提示 |
| `cargo test --workspace --offline` | 退出码 0；**124 个 test result 分组 / 959 passed / 0 failed / 4 ignored**（含收尾修复新增的菜单键位回归测试与过渡 v8 迁移回归测试；修复前首次全量为 957 passed） |
| `cargo run -p just-app --offline -- --self-check --data-dir D:/Project/just tree/_integration/.data-selfcheck` | 退出码 0；`just-app self-check: OK`；`composer_options=4 markdown=just-markdown session_panel_tabs=5 settings_sections=14`；`window=1280x820 min=960x600` |
| `cargo test -p just-settings-ui --test layout_probe --offline -- --nocapture` | 退出码 0；1 passed；`anchor cases: 80`；`LAYOUT_PROBE_OK: 209 lines recorded at 960x600` |
| `node extensions/just-runtime/test.mjs` | 退出码 0；`just-runtime extension tests passed` |
| `node extensions/just-flow-tools/test.mjs` | 退出码 0；`just-flow-tools self-test passed: 12 bridge requests verified` |
| `cargo check --manifest-path tests/e2e/Cargo.toml --test workflow_e2e --offline` | 退出码 0（1m08s；集成后 `tests/e2e` 独立 crate 可编译） |
| `cargo build --release --offline -p just-app --bin just-app` | 退出码 0；最终在 main 仓库重建（2m02s + 修复后增量 21s）；`target/release/just-app.exe --self-check --data-dir <隔离目录>` 退出 0，输出 `just-app self-check: OK`、`session_panel_tabs=5 settings_sections=14`；真实 GUI 启动（隔离数据，实际窗口标题 `Just Agent`、`Responding=True`）通过 |
| `cargo test --manifest-path tests/e2e/Cargo.toml --test workflow_e2e --offline -- --test-threads=1` | **20 passed / 1 failed**（独立 crate，约 54s）；失败为基线既有 `invalid_graph_rejects_start_and_running_map_is_locked`：测试构造的 leader→dispatch 图因 `apply_create_node` 自动把现有 leader 填入 dispatch targets，当前校验器认为合法并真正启动 Run，随后测试在 `wait_for_error` 超时（本次复跑还曾在 `publish_workflow_state` 遇到 runner 尚未写首个引擎检查点的瞬态错误）。在 `ja32/base` 工作树仅补 e2e 编译兼容修正后该用例同样在 `tests/common/mod.rs:211` 超时失败，证明不是 JA-32 集成引入；未为此改动产品校验规则或基线测试语义。 |

**收尾启动修复（集成后真实窗口验证发现）**：首次合并后的 release exe 虽通过 `--self-check`，但真实 GUI 启动即退出（BEX64 / `0xc0000409`）。调试定位为 03 遗留：`just-chat-ui/src/input.rs` 的 `MENU_CONTEXT = "JustChatTextInput JustChatMenuInput"` 是 GPUI Element `KeyContext` 的空格分隔语法，却被直接用作 `KeyBinding` 谓词，GPUI 在 `TextInput::new` 绑定键位时 panic（`unexpected character 'J'`）；03 因单实例锁未实际开窗而漏检。修复：区分 Element Context（空格）与 KeyBinding Predicate（`JustChatTextInput && JustChatMenuInput`），新增 `menu_key_bindings_use_parseable_predicates_and_valid_element_context` 回归测试；`cargo test -p just-chat-ui --offline`（37 lib + 12 + 13 + 2 集成）通过，重建 debug/release 后真实窗口启动通过。

**收尾迁移兼容修复（真实默认库复测发现）**：键位修复后，用真实默认数据目录 `%LOCALAPPDATA%/Just` 启动仍失败：默认库曾被工单 04 分支的过渡 v8 迁移过——`schema_migrations` 为 `(8, 'task_timeline')`、`conversations.active_timeline_tree_id` 与时间线四表已存在，但没有 `subagents` 表。集成后的迁移顺序是 v8=`subagents`、v9=`task_timeline`，v9 直接执行 `ALTER TABLE` 报 `duplicate column name: active_timeline_tree_id`，且 v8 因版本号已被占用而被跳过，导致 `subagents` 缺失。修复（`crates/just-store/src/migrations.rs`）：`migrate_task_timeline` 检测该过渡 v8，幂等补建 `subagents` 与时间线对象、仅在列缺失时添加 `active_timeline_tree_id`、把 v8 迁移记录归一化为 `subagents`，并跳过该过渡库已经完成过的旧 `tasks` → 时间线迁移；新增回归测试 `upgrade_from_legacy_v8_task_timeline_adds_subagents_without_duplicate_column`（覆盖已有时间线数据保留、不重复建历史树、不重复迁移旧任务、外键检查 0 违规）。`cargo test -p just-store --offline` 全部通过；用真实默认库的副本实测迁移到 `(8,'subagents'),(9,'task_timeline')` 且 GUI 正常开窗；重建 release exe 后，真实双击快捷方式 `just-app.exe.lnk` 启动成功（窗口标题 `Just Agent`，进程响应）。\n\n说明：全量测试包含四路工单新增/更新的 `just-hooks`、`just-runtime`、`just-catalog`、`just-catalog-ui`、`just-settings-ui`、`just-chat-ui`、`just-subagents`、`just-session`、`just-store`、`just-workbench`、`just-workbench-ui`、`just-ui`、`just-app` 等；4 个 ignored 为基线既有（含仅嵌入示例的 doctest 等）。

## 3. 真实窗口与工单级证据（非本次合并后重新采集的部分如实标注）

- 本次集成后在隔离数据目录运行了 `--self-check` 与真实 960×600 GPUI `layout_probe`（80 个搜索锚点逐一导航高亮/可见、无横向溢出；1 passed）。
- 工单级真实窗口证据（各自分支最终构建）：01 的设置 Hooks/环境双主题与 960×600 截图 16 张、02 的目录页暗/亮 960×600 截图 24 张与真实键盘/悬停/遮罩走查、04 的任务时间线深色 1280×820 / 亮色 960×600 与时间脉络/详情/导入等截图；均位于各工单目录 `evidence/`。03 因并行运行实例持有全局单实例锁未采集截图，使用真实 960×600 `layout_probe` 与状态测试覆盖。
- 本次未对合并后的二进制重新逐项点击截图；四路各自的真实窗口证据与集成后的自动门禁/布局探针共同构成验收依据。

## 4. 未测项、范围与已知限制（如实）

- **真实模型与真实 pi 运行时未测**：本机无真实 provider 凭据，真实流式回复、子代理真实运行、时间线周期报告的真实模型输出、Hooks 被真实模型工具循环触发、真实 pi 加载 `just-runtime`/受信 TS 扩展均未端到端验证；相关 Rust/JS/fake-pi 测试与一次性 runner 代码路径已覆盖逻辑，但真实 pi 版本行为需在具备凭据与 pi 1.12 的环境复验。
- **真实外部连接器未测**：本地进程假连接器与本地 WinHTTP 测试服务器已覆盖握手/分页/超时/事件流；未对接真实第三方 MCP 服务，OAuth/授权登录明确不支持。
- **GUI 人工走查范围**：未对合并后二进制逐项人工点击；子代理完整键鼠路径、地图幽灵视觉、拖拽右栏宽度结束保存、目录编辑器完整焦点陷阱/屏幕阅读器朗读、任务时间线导入系统文件选择器/下载导出/暂停继续确认、减弱动效逐帧确认不在本次集成自动验证范围内。任务时间线可选动画（active 图标旋转/shimmer、1px 串行竖线等）未实现，仍为静态图标。
- **报告与监控**：周期报告每 60s tick 且默认无 UI 开关/周期配置；无可用模型时显示中文跳过提示而非报错；真实模型调用成本与长会话截断（16k 片段）下的摘要质量未评估。
- **工具列表退场**：已从代码路径确认普通会话 base 为 `--no-extensions` 且不显式加载 `extensions/just-tasks`，但未用真实 pi 列举工具验证 `just_task_*` 消失；fake-pi 测试主要验证参数与 runtime 桥工具路由。
- **独立 E2E 的既有失败**：`tests/e2e` 21 项中 20 项通过；`invalid_graph_rejects_start_and_running_map_is_locked` 失败为基线既有（`ja32/base` 仅修 e2e 编译后复现同样超时），原因是 dispatch 节点自动填充 targets 使该用例的图被校验器视为合法；本次未改校验规则/该测试，记录为已知遗留。`tests/e2e` 其余路径（两轮 Dispatch+Merge、插件、Loader、停止释放进程、UI 空态 smoke 等）全过。
- **旧任务板/活动时间线源码保留但不再挂载**；旧 tasks 数据经迁移保留，UI 不再显示旧任务板。`ReviewTab::Review`/`SideChat` 仍为诚实占位。

## 5. 复现

```powershell
# 在集成 worktree（D:/Project/just tree/_integration/worktree）离线运行
cargo fmt --all -- --check
cargo check --workspace --all-targets --offline
cargo clippy --workspace --all-targets --offline -- -D warnings
cargo test --workspace --offline
cargo run -p just-app --offline -- --self-check --data-dir D:\JustDataSelfCheck
cargo test -p just-settings-ui --test layout_probe --offline -- --nocapture
node extensions/just-runtime/test.mjs
node extensions/just-flow-tools/test.mjs
```

真实窗口可参考各工单 `evidence/README.md` 与 `handoff.md`；`tests/e2e` 是独立 crate（不在根 workspace members），集成后用其自身 manifest 运行。
