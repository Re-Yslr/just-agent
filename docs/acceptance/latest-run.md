# JA-12 验收报告（自动生成）

- 生成时间：2026-12-31 12:01:43 +08:00
- 工作区：D:\Project\just tree\12-integration-and-acceptance
- 脚本：scripts/acceptance.ps1（日志写入 target/acceptance/，不提交）
- 说明：cargo test --workspace 不包含 tests/e2e（独立 crate/workspace），因此单列 E2E 步骤。

| 项目 | 结果 | 详情 |
| --- | --- | --- |
| PowerShell 7 | PASS | pwsh 7.6.7 |
| Node（fake pi / 工作流插件运行时） | PASS | node v24.13.0 |
| just-flow-tools 扩展文件 | PASS | D:\Project\just tree\12-integration-and-acceptance\extensions\just-flow-tools\index.js |
| 示例工作流插件 text-stats | PASS | D:\Project\just tree\12-integration-and-acceptance\examples\workflow-plugins\text-stats\plugin.json |
| 真实 pi 运行时 | 未测 | 未在 D:\Project\just tree\12-integration-and-acceptance\.runtime\pi 找到 node\node.exe；真实 pi 会话未测，E2E 使用 fixture fake pi |
| cargo fmt --all -- --check | PASS |  |
| cargo check --workspace --offline | PASS | = note: `cargo::missing_lints_inheritance` is set to `warn` by default<br>help: to inherit `workspace.lints, add:<br>   \|<br>16 ~ tempfile = "3"<br>17 + [lints]<br>18 + workspace = true<br>   \|<br>help: to clarify your intent to not inherit, add:<br>   \|<br>16 ~ tempfile = "3"<br>17 + [lints]<br>   \|<br>warning: `just-pi` (manifest) generated 1 warning<br>    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.63s |
| cargo clippy --workspace --all-targets --offline -- -D warnings | PASS | = note: `cargo::missing_lints_inheritance` is set to `warn` by default<br>help: to inherit `workspace.lints, add:<br>   \|<br>16 ~ tempfile = "3"<br>17 + [lints]<br>18 + workspace = true<br>   \|<br>help: to clarify your intent to not inherit, add:<br>   \|<br>16 ~ tempfile = "3"<br>17 + [lints]<br>   \|<br>warning: `just-pi` (manifest) generated 1 warning<br>    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.80s |
| cargo test --workspace --offline | PASS | running 1 test<br>test crates\just-workbench\src\lib.rs - (line 17) - compile ... ok<br><br>test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s<br><br>all doctests ran in 1.04s; merged doctests compilation took 0.50s<br>   Doc-tests just_workbench_ui<br><br>running 1 test<br>test crates\just-workbench-ui\src\lib.rs - (line 12) ... ignored<br><br>test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s<br><br>all doctests ran in 0.55s; merged doctests compilation took 0.27s |
| cargo build --release --offline | PASS | = note: `cargo::missing_lints_inheritance` is set to `warn` by default<br>help: to inherit `workspace.lints, add:<br>   \|<br>16 ~ tempfile = "3"<br>17 + [lints]<br>18 + workspace = true<br>   \|<br>help: to clarify your intent to not inherit, add:<br>   \|<br>16 ~ tempfile = "3"<br>17 + [lints]<br>   \|<br>warning: `just-pi` (manifest) generated 1 warning<br>    Finished `release` profile [optimized] target(s) in 0.69s |
| E2E：真实 Engine + SqliteStore + fake pi / 真实插件进程 | PASS | test plain_chat_workbench_tasks_and_timeline_persist_across_restart ... ok<br>test plugin_node_runs_real_process_and_rejects_bad_params ... ok<br>test restart_recovery_continues_only_interrupted_conversation ... ok<br>test safe_defaults_and_reduce_motion_reveal_contract ... ok<br>test startup_safe_defaults_are_persisted_in_database ... ok<br>test stop_run_and_delete_conversation_release_child_processes ... ok<br>test two_round_dispatch_merge_completes_with_real_runner ... ok<br>test ui_dark_chinese_empty_layout_smoke_without_gpu_render ... ok<br>test workflow_approval_and_interaction_answers_resume_same_turn ... ok<br>test workspace_conversations_map_and_ui_preferences_persist_across_restart ... ok<br>test wrong_run_or_invalid_interaction_does_not_consume_answer_and_valid_retry_works ... ok<br><br>test result: ok. 21 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 13.23s |
| 启动默认权限/电脑操作默认关落库检查 | PASS | Finished `test` profile [unoptimized + debuginfo] target(s) in 0.77s<br>     Running tests\workflow_e2e.rs (tests\e2e\target\debug\build\just-app-e2e/a8e2c7061469fb3d\out\workflow_e2e-a8e2c7061469fb3d.exe)<br><br>running 1 test<br>test startup_safe_defaults_are_persisted_in_database ... ok<br><br>test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 20 filtered out; finished in 0.03s |
| 停止 Run / 关闭会话后释放 pi 子进程 | PASS | Finished `test` profile [unoptimized + debuginfo] target(s) in 0.75s<br>     Running tests\workflow_e2e.rs (tests\e2e\target\debug\build\just-app-e2e/a8e2c7061469fb3d\out\workflow_e2e-a8e2c7061469fb3d.exe)<br><br>running 1 test<br>test stop_run_and_delete_conversation_release_child_processes ... ok<br><br>test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 20 filtered out; finished in 1.33s |
| 100 节点 / 200 边派生场景 CPU 基准（非 GPU fps） | PASS | Finished `test` profile [unoptimized + debuginfo] target(s) in 0.76s<br>     Running tests\workflow_e2e.rs (tests\e2e\target\debug\build\just-app-e2e/a8e2c7061469fb3d\out\workflow_e2e-a8e2c7061469fb3d.exe)<br><br>running 1 test<br>layout benchmark: nodes=100 edges=200 iterations=200 micros_per_iteration=1027.1 (1.03 ms, CPU scene build only; GPU frame rate not measured)<br>test layout_benchmark_100_nodes_200_edges_is_within_50fps_cpu_budget ... ok<br><br>test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 20 filtered out; finished in 0.21s |
| just-app --self-check（不创建窗口） | PASS | just-app self-check: OK<br>  app: theme=dark sidebar=expanded review=collapsed settings=closed workspace=unselected<br>  chat-ui: composer_options=4 code_block_parser=ok review_tabs=6 settings_sections=11<br>  window=1280x820 min=960x600 |
| 真实应用窗口 smoke | PASS | pid=13428; window_handle=12390696; title=Just Agent; --theme dark; --plugins-dir examples\workflow-plugins |
| 空闲工作集 <= 120 MiB | PASS | working_set_mb=88.5（采样前 87.9；逻辑处理器数=12；采样 30s） |
| 空闲 CPU（归一化 ≤ 5%） | PASS | cpu_percent=0.2; threshold_percent=5; processor_seconds_delta=0.703; elapsed_s=30.02; sample_seconds=30; 逻辑处理器数=12（归一化 = CPU 秒差 / 经过秒 / 逻辑处理器数 * 100） |
| 窗口正常关闭 | PASS | CloseMainWindow 后退出，exit_code=0 |
| 100 节点 / 200 边真实 GPU 帧率 >= 50 fps | 未测 | 没有可用的 GPU 帧计时采集；仅以 E2E 的派生场景 CPU 基准作为参考，不等价于 GPU 帧率 |
| 停止/关闭后无 fake pi / 工作流插件子进程残留 | PASS | 匹配 fake-pi-e2e.mjs / text-stats plugin 的进程数=0 |

## 未测 / 限制

- 真实 pi 运行时未安装时，会话/审批/恢复仅由 fixture fake pi 覆盖；真实模型、凭据与网络未测。
- GPU 帧率无法由脚本采集；100 节点 / 200 边仅提供派生场景 CPU 基准，不代表 GPU 帧率，真实 GPU fps 标为未测。
- Windows 桌面不可用时真实窗口 smoke 标记为未测，核心断言仍由 E2E 与 --self-check 覆盖。
- 未做右键菜单/拖拽/Inspector/模型菜单的人工像素级走查；相关交互由既有 flow-ui 测试、编译与本次 backend 意图 E2E 覆盖。
- 默认权限/电脑操作默认关由 E2E startup_safe_defaults_are_persisted_in_database 落库检查；停止 Run 与关闭会话的子进程释放分别由 stop_run_and_delete_conversation_release_child_processes 检查。
- reduce_motion 的接线断言位于 E2E safe_defaults_and_reduce_motion_reveal_contract，源码调用点见验收文档。

