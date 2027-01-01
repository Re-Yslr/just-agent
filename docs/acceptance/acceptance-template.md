# JA-12 验收证据表模板

> 每次实际验收把结果填入本模板；自动脚本同时会生成 `docs/acceptance/latest-run.md`，
> 完整命令输出在 `target/acceptance/last-*.log`（构建产物/日志不提交）。

## 1. 环境事实

| 项目 | 命令/来源 | 实际值 | PASS/FAIL/未测 | 说明 |
| --- | --- | --- | --- | --- |
| PowerShell | `$PSVersionTable.PSVersion` |  |  | 需要 pwsh 7 |
| Rust | `rustc --version` / `rust-toolchain.toml` |  |  | 需要 1.85+ |
| Node | `node --version` |  |  | fake pi 与插件宿主需要 Node |
| 真实 pi 运行时 | `.runtime/pi/node/node.exe` 或 `JUST_AGENT_PI_ROOT` |  |  | 未暂存时真实模型会话未测 |
| 桌面会话 | 真实窗口 smoke |  |  | 无桌面时必须如实写未测 |

## 2. 必跑验证命令

| 命令 | 退出码 | 通过/失败/忽略 | 关键输出 | 备注 |
| --- | --- | --- | --- | --- |
| `cargo fmt --all -- --check` |  |  |  |  |
| `cargo check --workspace --offline` |  |  |  |  |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` |  |  |  |  |
| `cargo test --workspace --offline` |  |  |  | 根 workspace 不含 tests/e2e |
| `cargo build --release --offline` |  |  |  |  |
| `cargo test --manifest-path tests/e2e/Cargo.toml --offline -- --test-threads=1` |  |  |  | 独立 crate/workspace；当前 21 项 |
| `... startup_safe_defaults_are_persisted_in_database` |  |  |  | 启动默认权限 / 电脑操作默认关落库 |
| `... stop_run_and_delete_conversation_release_child_processes` |  |  |  | 停止 Run / 关闭会话释放 pi 子进程分别验证 |
| `pwsh -NoProfile -File scripts/acceptance.ps1` |  |  |  | 一键脚本 |
| `target/release/just-app.exe --self-check` |  |  |  | 不创建窗口 |

## 3. 真实应用 smoke 与性能

| 项目 | 实际数值/输出 | 结果 | 说明 |
| --- | --- | --- | --- |
| 窗口标题/句柄 |  |  | 记录 pid 与标题 |
| 空闲工作集 |  |  | 目标 ≤ 120 MiB |
| 空闲 CPU（默认采样 30s） |  |  | 归一化 CPU ≤5% 才 PASS，超过 FAIL；记录阈值、采样秒数、逻辑处理器数、CPU 秒差 |
| 启动默认权限/电脑操作默认关落库 |  |  | 新数据目录启动后检查 `settings.permissions.default` 与 `just-app.computer-use`，之后不覆盖用户设置 |
| 停止 Run 后 pi 子进程释放 |  |  | 运行 fake pi 后 StopRun，确认 tasklist 中 PID 消失且不重发提示 |
| 关闭/删除会话后 pi 子进程释放 |  |  | 普通聊天 pi 运行中删除会话，确认 PID 消失 |
| 正常关闭 |  |  | `CloseMainWindow` 后退出码 |
| 100 节点/200 边派生场景 CPU |  |  | 仅 CPU 场景构建，不是 GPU fps |
| 真实 GPU 帧率 ≥ 50fps |  |  | 无帧计时采集时必须写未测 |
| 停止/关闭后子进程残留 |  |  | 检查 fake pi / 插件进程 |

## 4. reduce_motion 接线证据

| 链路 | 代码位置 | 断言/证据 |
| --- | --- | --- |
| SQLite 加载/保存 |  |  |
| GPUI 全局 reduce_motion |  |  |
| ChatView |  |  |
| SettingsPage |  |  |
| WorkflowMapView |  |  |
| Workbench TaskBoard / Timeline |  |  |
| just-app 自有转场 |  |  |

## 5. 未测、偏离与风险

- 真实 pi 运行时/真实模型/网络：
- GPU 帧率：
- 视觉走查范围：
- 已知未闭环产品或范围：Review/Files/SideChat/Context 仍为占位；sidechat 回调 Unavailable；Timeline 无 FileChange；subagent_activities 为空；真实 GPU fps、真实 pi、右键/拖拽/Inspector/模型菜单人工像素走查未测
- 范围外文件：未修改其它 crate、根 Cargo.toml、.gitignore、原 docs。
