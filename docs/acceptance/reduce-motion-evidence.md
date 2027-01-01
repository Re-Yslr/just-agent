# JA-12 reduce_motion 接线证据（JA-22 + JA-23 基线，审查返修后）

> 本分支已 rebase 到 `main` `3c2ff2a`，包含 JA-22（单色主题/动效）、JA-23（桥接加固）与 JA-12 审查返修。
> 以下行号基于当前工作树；所有 just-app 自绘转场均使用 `just_ui::motion::reveal` + `RevealSpec`。

## 1. 偏好从 SQLite 到 UI

| 步骤 | 文件:行号 | 证据 |
| --- | --- | --- |
| 可持久化偏好结构 | `crates/just-app/src/backend.rs:63` | `UiPreferencesSnapshot`（含 `reduce_motion: bool`） |
| 读取偏好 | `crates/just-app/src/backend.rs:80` | `load()` 从 app_settings 键 `just-app.ui.preferences` 读取；缺失时 `Default` = `reduce_motion: false` |
| 保存偏好 | `crates/just-app/src/backend.rs:90` | `save()` 写回 SQLite app_settings |
| 后台状态快照携带偏好 | `crates/just-app/src/backend.rs:530` | 每次 State 重新读取 `UiPreferencesSnapshot::load(...)` |
| 主界面接收偏好 | `crates/just-app/src/app.rs:820-838`（应用点 `:825-837`） | State 通知把偏好写入 `shared_ui.preferences`；首次加载调用 `apply_reduce_motion`，变化时调用 `apply_preferences` |
| 设置页回调落库并回传 | `crates/just-app/src/app.rs:1765-1772` | `with_on_preferences_changed` 回调保存 SQLite 并更新 `shared_ui.preferences` |
| 设置页初始偏好 | `crates/just-app/src/app.rs:1788-1798` | `SettingsPage::new(...).with_preferences(preferences)`；设置页内部按 `preferences.appearance.reduce_motion` 控制其所有转场 |
| 外部偏好变化同步设置页 | `crates/just-app/src/app.rs:743-756` | `apply_preferences` 在设置页偏好不同时调用 `page.set_preferences(target)` |

## 2. 所有挂载视图接线

| 视图 | 文件:行号 | 证据 |
| --- | --- | --- |
| GPUI 全局 | `crates/just-app/src/app.rs:719-724` | `apply_reduce_motion` 设置 `self.reduce_motion` 并调用 `cx.set_reduce_motion(reduce_motion)`；GPUI 全局偏好使尚未单独接线的 AnimationExt 直接进入终态 |
| ChatView（更新） | `crates/just-app/src/app.rs:725-726` | `chat.update(... chat.set_reduce_motion(reduce_motion, cx))`；ChatView 的行式 reveal 使用该字段（见 `crates/just-chat-ui/src/view.rs:53,180-188`） |
| ChatView（首次创建） | `crates/just-app/src/app.rs:1061` | `ChatView::new(...).with_reduce_motion(reduce_motion)` |
| WorkflowMapView（初始 Props） | `crates/just-app/src/app.rs:1198` | `WorkflowMapProps::...with_reduce_motion(self.reduce_motion)` |
| WorkflowMapView（运行期更新） | `crates/just-app/src/app.rs:1235` | `view.set_reduce_motion(reduce_motion, cx)`；flow-ui 的 ghost ticker / 转场读取 `props.reduce_motion`（`crates/just-flow-ui/src/view.rs:188-192,423-452`） |
| SettingsPage | `crates/just-app/src/app.rs:1788-1798` | SettingsPage 自身所有 reveal 都基于 `preferences.appearance.reduce_motion`（JA-22 `crates/just-settings-ui/src/render.rs:45,84-114,1159-1175`） |
| ComputerUseSettingsView | `crates/just-app/src/app.rs:1800-1808` 附近 | 通过 SettingsPage 插槽挂载；偏好由 SettingsPage 持有；同时受 GPUI 全局 reduce_motion 覆盖 |
| Workbench TaskBoard | `crates/just-app/src/app.rs:1110-1113` | `TaskBoard::new(...).with_theme(...).with_reduce_motion(reduce_motion)` |
| Workbench Timeline | `crates/just-app/src/app.rs:1129` | `Timeline::new(entries).with_theme(theme).with_reduce_motion(reduce_motion)` |
| Workbench 运行期偏好变化 | `crates/just-app/src/app.rs:719-739`（`:731-739`） | reduce_motion 变化时宿主清理并按真实快照重建 TaskBoard/Timeline（UI 只有 builder，无运行期 setter）；数据仍来自 `WorkbenchSnapshot` |

## 3. just-app 自有转场（不为 reduce_motion=true 排帧）

所有转场统一调用 `reveal(..., RevealSpec::*(..., self.reduce_motion))`；`RevealSpec::fade/rise` 在 reduce_motion=true 时返回 `None`，`reveal` 直接返回元素的终态（`just-ui/src/motion.rs:59-77,119-139`），不创建 Animation 元素、不排帧。

| 转场 | 文件:行号 | 默认关闭时 | reduce_motion=true 时 |
| --- | --- | --- | --- |
| 设置页淡入 | `crates/just-app/src/app.rs:3208-3214`（`:3211`） | `RevealSpec::fade(..., Fast)` 120ms 一次性淡入，结束即停 | `RevealSpec` 返回 None，直接终态 |
| 侧栏挂载淡入 | `crates/just-app/src/app.rs:3544-3548`（`:3547`） | 同上 | 直接终态 |
| 中央视图/切工作区/切对话 | `crates/just-app/src/app.rs:3551-3555`（`:3554`） | `RevealSpec::rise(..., Fast, 2.0)` 120ms 淡入 + 2px 上浮；id 使用 `(center-view-content, view_epoch)`，仅在切页/切工作区/切对话时重播 | 直接终态 |
| Review 面板淡入 | `crates/just-app/src/app.rs:3558-3562`（`:3561`） | `RevealSpec::fade(..., Fast)` 一次性 | 直接终态 |
| 模态淡入 | `crates/just-app/src/app.rs:3612-3616`（`:3615`） | `RevealSpec::fade(..., Normal)` 180ms 一次性；每种模态独立 id | 直接终态 |
| ChatView 内部消息/输入进入 | `crates/just-chat-ui/src/view.rs:692,823,1150,1322,1477` | 视图内部 `chat_reveal_spec(theme, self.reduce_motion, ...)` 控制 | 传 true 后 spec 为 None，直接终态 |
| Stream/Settings 内部其它动效 | `crates/just-settings-ui/src/render.rs` 多处 | 基于 `preferences.appearance.reduce_motion` | 直接终态 |
| Flow 地图内部 | `crates/just-flow-ui/src/view.rs:423-452` | 仅在 `!props.reduce_motion` 时启用 ghost 淡出 | 关闭 ticker 与淡出 |

## 4. 自动化断言

- `tests/e2e/tests/workflow_e2e.rs:674` `safe_defaults_and_reduce_motion_reveal_contract`：
  - 默认权限 `PermissionPreset::FullAccess`；
  - 电脑操作 `ComputerUseState::default().enabled == false`、`ComputerUseSettings::default().allow_system_input == false`；
  - `UiPreferencesSnapshot::default().reduce_motion == false`；
  - `RevealSpec::fade/rise(..., reduce_motion=true)` 都是 `None`（不生成动画规格），`reduce_motion=false` 时 `Some`；
  - 根视图默认 `CenterView::Conversation`。
- `tests/e2e/tests/workflow_e2e.rs:1455` `startup_safe_defaults_are_persisted_in_database`：新数据目录启动后默认权限/电脑操作默认关实际落库，且新会话元数据一致。
- 审查返修后 E2E 21/21 通过；`scripts/acceptance.ps1` 退出码 0。

## 5. 真实应用 smoke（reduce_motion 持久化）

- 先以 release 可执行文件在隔离 data-dir 启动并关闭，写入 SQLite `app_settings` 键 `just-app.ui.preferences`，其中 `reduce_motion: true`（其余为暗色/标准字号/简体中文/恢复会话/标准密度）。
- 再次启动 `target/release/just-app.exe --theme dark --data-dir <隔离目录> --plugins-dir examples/workflow-plugins`：
  - 进程存活，窗口标题 `Just Agent`，主窗口句柄非 0；
  - 工作集 91.1 MiB；
  - `CloseMainWindow` 正常退出；
  - 读取 SQLite 确认 `reduce_motion` 仍为 `true`（未被启动过程覆盖）。
- 另一次默认偏好真实 smoke（脚本报告 `docs/acceptance/latest-run.md`）：标题 `Just Agent`，工作集 88.5 MiB，30s 采样归一化 CPU 0.2%（CPU 秒差 0.703，elapsed 30.02s，阈值 ≤5%），正常退出 exit code 0，无 fake pi/插件子进程残留。
- 100 节点 / 200 边派生场景 CPU 基准 1027.1 µs/次（1.03 ms/次），不代表 GPU 帧率。

## 6. 限制

- 真实应用 smoke 能验证窗口打开、偏好加载/持久化、空闲资源与正常关闭；无法仅凭无头脚本逐帧证明 GPU 动画是否播放，因此“不排帧”证据来自 `RevealSpec::None` 纯逻辑 + `reveal` 直接返回元素的代码路径 + GPUI 全局开关 + E2E 断言。
- 真实 GPU 帧率、真实 pi 运行时会话未测（见 `docs/acceptance/latest-run.md`）；未做右键/拖拽/Inspector/模型菜单人工像素走查。
- Workbench 的 TaskBoard/Timeline 在 reduce_motion 变化时由宿主重建；其它 Review/Files/SideChat/Context tab 仍为占位空态，侧边对话回调保持 Unavailable。