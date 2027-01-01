# JA-12 最终集成与验收：本次记录摘要

自动脚本生成的最新原始报告见 `docs/acceptance/latest-run.md`；日志在 `target/acceptance/`（不入库）。

## 结果总览

- 分支 / worktree：`ticket/12-integration-and-acceptance` / `D:/Project/just tree/12-integration-and-acceptance`
- 基线：已 rebase 到 `main` `3c2ff2a`（包含 JA-22 合并 `6867fa0`、JA-23 合并 `319c0ef`、审查归档 `3c2ff2a`）；本记录是 JA-12 审查返修后的重新验收
- `cargo fmt --all -- --check`：PASS（退出码 0）
- `cargo check --workspace --offline`：PASS（退出码 0）
- `cargo clippy --workspace --all-targets --offline -- -D warnings`：PASS（退出码 0；仅有 just-pi manifest 的 missing_lints_inheritance 警告）
- `cargo test --workspace --offline`：PASS，536 passed / 0 failed / 2 ignored（根 workspace 不含 tests/e2e）
- `cargo build --release --offline`：PASS（退出码 0）
- E2E：`cargo test --manifest-path tests/e2e/Cargo.toml --offline -- --test-threads=1`：PASS，21 passed / 0 failed
- `pwsh -NoProfile -File scripts/acceptance.ps1`：PASS（退出码 0；报告 `docs/acceptance/latest-run.md`）
- `just-app --self-check`：PASS，输出 `just-app self-check: OK`
- 真实应用窗口 smoke：PASS；标题 `Just Agent`，主窗口句柄非 0；隔离数据目录下空闲工作集 88.5 MiB（≤120）
- 空闲 CPU（30s 采样，12 逻辑处理器，归一化 = CPU 秒差 / 经过秒 / 逻辑处理器数 × 100）：0.2%（CPU 秒差 0.703，elapsed 30.02s，阈值 ≤5%，PASS）；窗口通过 `CloseMainWindow` 正常退出，exit code 0
- 真实应用窗口 smoke（持久化 `reduce_motion=true`）：PASS；标题 `Just Agent`，工作集 91.1 MiB，正常关闭；SQLite 中偏好保持 `reduce_motion: true`（`target/acceptance/smoke-reduce-motion-result.json`，临时脚本与数据不入库）
- 100 节点 / 200 边派生场景构建 CPU 基准：1.03 ms/次（1027.1 µs/次，200 次平均，仅场景构建 CPU 时间）
- 真实 GPU 帧率（≥50fps）：未测，脚本没有 GPU 帧计时采集；CPU 基准不等价于 GPU fps
- 真实 pi 运行时：未测（`.runtime/pi` 未暂存 `node/node.exe`）；E2E 使用 `tests/e2e/fixtures/fake-pi-e2e.mjs`，真实插件使用示例 `text-stats` 的真实 Node 进程
- 停止/关闭后进程残留检查：PASS（fake pi / text-stats plugin 相关进程数 = 0；E2E 另行分别验证停止 Run 与关闭会话后的 pi 子进程释放）
- 启动安全默认落库：PASS（E2E `startup_safe_defaults_are_persisted_in_database`：`settings.permissions.default` = FullAccess、`just-app.computer-use` 的 state.enabled 与 settings.allow_system_input 均为 false）

## 审查返修 A：补齐的 E2E（21 项全过）

| # | 测试名 | 覆盖 |
| --- | --- | --- |
| 1 | `restart_recovery_continues_only_interrupted_conversation` | A1：先运行到存在中断对话与已完成对话，重建 backend 后 `recover_workflows_after_restart + ContinueRun(Interrupted)`；只向被中断对话发送一次“继续”，已完成对话调用次数不增加，最终 Completed |
| 2 | `judge_yes_and_no_routes_and_skipped_branch_do_not_block` | A2：真实 bridge/engine Judge 只沿 yes/no 出口路由；被跳过分支不阻塞 Run 完成 |
| 3 | `non_dispatch_role_output_only_broadcasts_to_connected_targets` | A3：角色无分发时不得广播或误分发；断言输出目标与 prompting 次数 |
| 4 | `disabled_bypassable_relay_and_disabled_dispatch_merge_are_skipped` | A4：被屏蔽的 relay 被旁路；disabled dispatch/merge 不参与分发与汇合 |
| 5 | `dispatch_errors_are_corrected_or_rejected_without_duplicate_execution` | A5：漏发、未知目标、重复分发分别纠正/拒绝，且同一目标不重复执行 |
| 6 | `plain_chat_workbench_tasks_and_timeline_persist_across_restart` | A6 + B：just-app 装配下普通聊天发送与历史读回；真实 workbench TaskService 任务 CRUD 与 Timeline 读回、跨重启持久化 |
| 7 | `conversation_archive_delete_syncs_nodes_edges_leader_and_running_edit_is_rejected` | A7：归档/删除同步图节点与连线及首领补选；运行中新增/重命名/删除等修改被拒绝；停止后可修改 |
| 8 | `ui_dark_chinese_empty_layout_smoke_without_gpu_render` | A8：状态层 UI/布局/深色中文空态 smoke（根视图/主题/语言/review 空态文案）；不声称有 GPU 真实渲染 |
| 9 | `wrong_run_or_invalid_interaction_does_not_consume_answer_and_valid_retry_works` | C 回归：错误 run、无效交互 id、合法后重试；失败不消费答案，pending-after-consumption 走重试 |
| 10 | `stop_run_and_delete_conversation_release_child_processes` | D：停止 Run 后释放参与者 pi 子进程；另起新会话验证关闭/删除普通聊天会话后释放其 pi 子进程；真实 `tasklist` 检查 PID 消失 |
| 11 | `startup_safe_defaults_are_persisted_in_database` | D：新数据目录启动后落库检查默认权限 FullAccess、电脑操作默认关闭/系统输入关闭；新会话元数据持久化一致 |