# JA-26 验收记录：Windows 桌面服务（just-desktop）

- 工单：`.scratch/just-agent-uplift/issues/26-desktop-services.md`
- 分支：`ticket/26-desktop-services`；工作树：`D:/Project/just tree/26-desktop-services`；基线：`1a52d15`（开工时 `git status --short --branch` 干净、HEAD 为该分支与基线）
- 允许修改：`crates/just-desktop/**`（新建）、`docs/acceptance/26-desktop-services.md`（新建）
- 实际改动：仅上述两处。`Cargo.lock` 因新增 workspace 成员 `just-desktop` 在本地被 cargo 更新（新增 9 行 `just-desktop` 包条目 + 对 `serde`/`serde_json`/`windows-sys 0.61.2` 的依赖），**未 `git add`、未提交**，由 lead 统一管理。未改根 `Cargo.toml`、其它 crate、`just-app/**`、UI。
- 环境：Windows 11 x64（Windows 桌面会话）；`rustc 1.100.1 (20ddd0171 2026-11-25)`；`cargo 1.100.1`；`git 2.55.0.windows.1`。

## 1. 结论摘要

新建 crate `just-desktop`（10 个源文件 + 手动 smoke 示例 + README），实现：

- 通知偏好模型（`DesktopEvent` / `SoundKind` / `SoundTrigger` / `AppAlertState` / `EventPreference` / `NotificationPreferences`），默认值严格按用户 DSH 设置：四类事件全部启用、音量 1.0、完成 `Alert`、失败 `Fault`、授权/提问 `Bell`、系统通知/徽标/闪烁开、`Always`。
- 纯 Rust 合成 4 个内置音（Alert/Bell/Chime/Fault，44.1 kHz 16-bit PCM 单声道 WAV，480/850/720/440 ms）+ `PlaySoundW(SND_MEMORY|SND_ASYNC|SND_NODEFAULT)` 异步播放，静态缓冲保活到下一次播放替换。
- 系统通知：`Shell_NotifyIconW` 托盘气球 + 隐藏窗口/专用通知线程（`just-desktop-notify`）+ `NIN_BALLOONUSERCLICK` 点击回调 → 全局 FIFO 队列 → `take_activated_session()`；`dismiss_notifications()` / `shutdown_notifications()`。
- 任务栏：`ITaskbarList3::SetOverlayIcon` 未读红色圆点角标（手写 COM 虚表、HICON 缓存与旧图标释放）、`clear_taskbar_badge`、`FlashWindowEx` 闪烁/停止、`focus_window` 聚焦。
- “在应用中打开”：真实探测资源管理器 + VS Code / Cursor / Notepad++ / Sublime Text / Zed（仅存在的可执行文件）；`open_in_app` 校验目录、绝对路径还原 `\\?\` 前缀、`Command::new(exe).args(..).arg(dir)` 无 shell 拼接。
- 原生文件选择器：`GetOpenFileNameW`（单选/多选、任意文件、`Ok(vec![])` 取消、`CommDlgExtendedError` → 中文结构化错误）。

验证结果：`cargo test --offline -p just-desktop` 52 passed / 0 failed / 0 ignored（0 doc-test）；`cargo clippy --offline --all-targets -p just-desktop -- -D warnings` 退出 0；`cargo fmt --all -- --check` 退出 0；`cargo check --offline -p just-desktop` 通过。

## 2. 验收标准逐项映射

| # | 验收标准 | 证据（文件 / 测试 / 实跑） | 结果 |
| --- | --- | --- | --- |
| 1 | 新 crate 可离线编译；`cargo test --offline -p just-desktop` 全绿；`cargo clippy --offline --all-targets -p just-desktop -- -D warnings` 全绿；`cargo fmt --all -- --check` 通过 | 见第 3 节命令与退出码；无新外部 crate（仅用 lock 中已有的 `serde 1.0.230`、`serde_json 1.0.157`、`windows-sys 0.61.2`）；全部 `--offline` | PASS |
| 2 | 四个音效 WAV 合成、音量缩放/静音、偏好默认值（Always/100%/Alert/Fault/Bell/全开/徽标/闪烁）均有单元测试 | `src/sound.rs`：`wav_header_is_valid_pcm_mono_16bit_44k`、`durations_are_250_to_900_ms_and_headers_agree`、`four_kinds_produce_audibly_different_bytes`、`synthesis_is_deterministic`、`volume_zero_is_valid_wav_and_completely_silent`、`amplitude_scales_linearly_with_volume_without_clipping`、`every_kind_has_real_wave_energy_and_clean_edges`、`labels_are_non_empty_chinese`；`src/preferences.rs`：`defaults_follow_user_dsh_settings`、`trigger_semantics_match_documented_matrix`、`should_alert_respects_enabled_switch_and_trigger`、`each_event_can_be_reconfigured_independently`、`sanitize_clamps_volume_including_nan_and_infinity`、`serde_roundtrip_preserves_all_fields`、`missing_fields_fall_back_to_defaults`、`all_events_serde_names_are_stable`、`labels_are_chinese_and_non_empty` | PASS |
| 3 | API 覆盖播放、通知（含点击回调队列）、任务栏徽标/清除、窗口闪烁/聚焦、发现/打开应用、文件选择；不能只有 todo!/空实现 | `src/sound.rs::play_sound`（`PlaySoundW`）；`src/notify.rs::{notify_system,take_activated_session,dismiss_notifications,shutdown_notifications}` + 通知线程/隐藏窗口/`NIN_BALLOONUSERCLICK`；`src/taskbar.rs::{set_taskbar_badge,clear_taskbar_badge}`（COM 虚表 + `CreateIcon` + HICON 缓存）；`src/window.rs::{flash_window,stop_flash_window,focus_window}`；`src/launcher.rs::{discover_open_with_apps,discover_open_with_apps_in,open_in_app}`；`src/picker.rs::pick_files`。无 `todo!`/`unimplemented!`（`grep -rn "todo!\|unimplemented!" crates/just-desktop/src` 无输出）。单测：`notify` 6、`taskbar` 5、`picker` 7、`launcher` 14、`window` 1；另有真机 smoke（第 4 节） | PASS（真实点击见第 5 节未测） |
| 4 | 发现应用在不存在的可执行文件时不返回；打开目录校验不存在时报错；无 shell 注入 | `launcher` 测试：`explorer_is_always_present_even_when_nothing_exists`、`discovery_prefers_exe_over_cmd_and_follows_stable_order`（Zed 不存在不返回）、`exe_is_preferred_even_when_only_present_in_a_later_directory`、`only_code_cmd_available_still_discovers_vscode`、`real_discovery_always_lists_explorer_first_and_only_existing_apps`（真实环境 `apps[1..]` 必须 `is_file()`）、`open_in_app_rejects_missing_directory_before_launching`、`open_in_app_rejects_a_file_path`、`open_in_app_reports_launch_failure_for_missing_executable`、`open_in_app_launches_batch_launcher_with_directory_as_single_argument`（目录 `工作区 space & amp` 作为单一 argv 到达，探针写出 `MATCH`）、`verbatim_prefixes_are_normalized_for_child_processes`。实现只使用 `Command::new(exe).args(args).arg(dir)`，无 `cmd /c` 字符串拼接（`.cmd` 由 Rust 标准库内部包装） | PASS |
| 5 | README 写明哪些需要真实 Windows 交互验证（播放、托盘点击、任务栏徽标、文件对话框）并如实列为未自动测试；不得声称已用真实点击验证 | `crates/just-desktop/README.md`“已知限制与未自动验证项”第 1–6 条：声音听感、通知真实点击、角标/闪烁视觉、文件对话框多选/长路径、真实启动 explorer/Code、非 Windows 均列未测；本文件第 5 节同列；未声称真实点击已验证 | PASS |
| 6 | 工作树干净，Cargo.lock 未提交 | 提交后除 `M Cargo.lock` 外无其它未提交改动（`Cargo.lock` 是 cargo 因新增成员自动更新的，按工单要求不 `git add`/不提交，由 lead 统一管理）；`git show --stat --oneline HEAD` 仅包含 `crates/just-desktop/**` 与 `docs/acceptance/26-desktop-services.md`；`git diff 1a52d15 HEAD --stat -- Cargo.lock` 为空（HEAD 中的 Cargo.lock 与基线一致） | PASS（Cargo.lock 本地已改但未入库） |

## 3. 验证命令与数字（离线）

在 `D:/Project/just tree/26-desktop-services` 执行：

| 命令 | 退出码 | 结果 | 关键输出 |
| --- | --- | --- | --- |
| `cargo check --offline -p just-desktop` | 0 | 通过 | `Finished dev profile`；其它 crate 的 `missing_lints_inheritance` 是仓库既有告警，与本 crate 无关（本 crate 显式有空 `[lints]`） |
| `cargo test --offline -p just-desktop` | 0 | 通过 | 52 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out（`just-desktop` 单元测试）；Doc-tests：0 passed; 0 failed |
| `cargo clippy --offline --all-targets -p just-desktop -- -D warnings` | 0 | 通过 | `Finished dev profile`，本 crate 0 告警（包含 lib、tests、examples/smoke） |
| `cargo fmt --all -- --check` | 0 | 通过 | 无 diff（先执行了 `cargo fmt -p just-desktop`，只格式化本 crate；`--all --check` 整个 workspace 通过） |

单元测试分布（共 52）：`preferences` 9、`sound` 8、`launcher` 14、`notify` 6、`picker` 7、`taskbar` 5、`window` 1、`error` 2。

说明：测试不会弹窗/播放/创建可见窗口/发送真实通知/启动真实编辑器；会真实调用 `CreateIcon`/`DestroyIcon`、`CoInitializeEx` 并尝试 `CoCreateInstance(CLSID_TaskbarList)`（`badge_icon_can_be_created_and_destroyed`、`com_scope_can_initialize_and_uninitialize_on_test_thread`），以及启动一个临时目录里的 `.cmd` 探针进程（`open_in_app_launches_batch_launcher_with_directory_as_single_argument`，探针在 `Drop` 中清理）。

## 4. 真机手动 smoke（`examples/smoke.rs`，非自动测试）

环境：Windows 11 x64 真实桌面会话（CUA `getCapabilities`：`sessionLocked: false`，accessibility/screenRecording=true）。

| 项目 | 命令 | 实际观察 | 结论 |
| --- | --- | --- | --- |
| 默认偏好与 WAV 信息 | `smoke prefs` | JSON 与设计一致：volume 1.0、all true、trigger always、completed alert / failed fault / approval bell / question bell；WAV 长度 Alert 42380 B（480 ms）、Bell 75014 B（850 ms）、Chime 63548 B（720 ms）、Fault 38852 B（440 ms）@ volume 1.0 | PASS |
| 应用发现（真实环境） | `smoke apps` | 发现 2 个：`explorer`（`C:\WINDOWS\explorer.exe`）、`vscode`（`C:\Users\WdxxdW\AppData\Local\Programs\Microsoft VS Code\Code.exe`） | PASS |
| 内置声音播放 | `smoke sound <kind> 0.2`（alert/bell/chime/fault 各一次） | 4 次均 `play_sound(...) = Ok(())` | 播放调用成功；听感未由人耳确认（见第 5 节） |
| 角标 / 闪烁 / 聚焦 | `smoke window 3 14000` | `window hwnd=0x381c1a`；`set_taskbar_badge(3) = Ok(())`；`flash_window(6) = Ok(())`；`clear_taskbar_badge = Ok(())`；`stop_flash_window = Ok(())`；`focus_window = Ok(())` | API 全部成功（COM HRESULT 成功）；任务栏像素/闪烁动画未截屏确认（见第 5 节） |
| 系统通知 + 清理 | `smoke notify "Just Agent" "JA-26 smoke：请点击这条通知" smoke-session-1 completed 25000` | 小窗口可见（截图：标题 `Just Agent JA-26 通知 smoke`）；`notify_system = Ok`；等待期内未点击 → `take_activated_session = None`；`dismiss_notifications = Ok(())`；`shutdown_notifications = Ok(())`；进程正常退出 | 发送/清理成功；真实点击未执行（见第 5 节） |
| 通知回调可达性（临时诊断） | 在 `notify.rs` 窗口过程临时加 `eprintln!`，重编译后 `smoke notify ... completed 9000`，观察后已回滚（未入库；最终提交不含该打印） | `[diag] tray callback event=1026`（`NIN_BALLOONSHOW`）与 `event=1028`（`NIN_BALLOONTIMEOUT`）；`notify_system = Ok` | 本机 Win11 上隐藏托盘图标（`NIS_HIDDEN`）时气球仍被显示，且 `WM_APP_TRAY` 回调路由到通知线程窗口过程 |
| 原生文件对话框 | `smoke pick`（后台），CUA 对 smoke 窗口截图 + 窗口定向 `Escape` | 打开标题为「选择文件」的原生对话框（截图确认：所有文件 (*.*) 过滤器、文件名输入框、打开/取消按钮；初始目录为工作树）；按 Esc 后 `pick_files 返回（耗时 17.9517859s）：Ok([])`，`选择数量 = 0` | 原生对话框打开与“取消 → Ok(vec![])”已验证；多选/选文件未手动执行 |

补充说明：临时诊断只用于确认 Windows 11 隐藏托盘图标是否仍显示气球；它不属于提交代码，最终代码通过 `move_pending_to_activated` / `take_activated_session` 的单元测试覆盖点击处理逻辑。

## 5. 未自动验证 / 限制 / 未知

- **真实点击通知（`NIN_BALLOONUSERCLICK` → 队列 → 聚焦）**：未用真实鼠标点击验证。已实现回调路径、线程安全队列与单测；临时诊断确认 `NIN_BALLOONSHOW`/`NIN_BALLOONTIMEOUT` 可达。Windows 10/11 上通知超时后进入操作中心再点击是否回发 `USERCLICK` 未知（若回发可激活，因为挂起会话保留到下一次通知或 `dismiss`）。
- **声音主观听感**：4 个音各以 0.2 音量播放一次且 `PlaySoundW` 返回成功；无人耳确认（助手不能听），无音频设备环境未知。
- **任务栏角标红点/闪烁动画的视觉**：只有 API 成功结果（`Ok(())`/HRESULT S_OK），未对任务栏区域截图确认；未在资源管理器重启后实际观察恢复（代码在 `NIM_MODIFY` 失败时重试 `NIM_ADD`，同数量 `set_taskbar_badge` 会复用图标重新 `SetOverlayIcon`）。
- **文件对话框**：多选真实勾选、长路径（> MAX_PATH）、`FNERR_BUFFERTOOSMALL`、`FileDialog` 错误分支未在真机触发；标志位/缓冲解析/错误码映射由单测覆盖。
- **`open_in_app` 真实启动 explorer.exe / Code.exe**：未执行（避免在当前桌面弹出窗口）；`.cmd` 探针进程验证了 argv 传递（含空格、中文、`&`）；spawn 失败路径有单测。
- **前台锁**：`focus_window` 在 smoke 中返回 `Ok(())`，但“点击通知后 focus_window 把应用带到前台”的端到端未运行；系统策略可能拒绝前台聚焦（返回 `ForegroundDenied`）。
- **COM 线程模型**：在 STA 下已验证（测试线程 + smoke 主线程）；MTA 线程（`RPC_E_CHANGED_MODE` 沿用现有单元）仅代码路径存在，未实测 `SetOverlayIcon` 在 MTA 下是否可用。
- **非 Windows 目标**：未在 Linux/macOS 上编译或运行（仅 stub 代码路径存在）；本工单只在 Windows x64 验证。
- **其它**：通知只跟踪最近一条挂起会话；不处理 `TaskbarCreated` 广播；角标不显示数字；无自定义音频上传；`pick_folder` 未提供（可选）；`HIDE_TRAY_ICON` 为编译期常量（默认 `true`，若某环境隐藏图标不显示气球可改 `false`）。

## 6. 公共 API（摘要，完整见 `crates/just-desktop/README.md`）

- `NotificationPreferences`、`DesktopEvent`、`SoundKind`、`SoundTrigger`、`AppAlertState`、`EventPreference`、`normalize_volume`
- `synth_wav`、`play_sound`、`SAMPLE_RATE`、`CHANNELS`、`BITS_PER_SAMPLE`
- `notify_system`、`take_activated_session`、`dismiss_notifications`、`shutdown_notifications`
- `flash_window`、`stop_flash_window`、`focus_window`
- `set_taskbar_badge`、`clear_taskbar_badge`
- `OpenWithApp`、`discover_open_with_apps`、`discover_open_with_apps_in`、`open_in_app`
- `pick_files`、`DesktopError`

## 7. 需要 JA-31 接线（`just-app`）

1. 回合完成 / 失败 / 授权请求 / 追问等待事件发生时：计算 `AppAlertState`（前台 / 可见但失焦 / 最小化或隐藏）。
2. `prefs.should_alert(event, state)` 为真时：`play_sound(prefs.event(event).sound, prefs.effective_volume())`；若 `prefs.system_notifications` → `notify_system(title, body, session_id, event)`；若 `prefs.taskbar_badge` → `set_taskbar_badge(hwnd, unread_count)` / 全已读时 `clear_taskbar_badge(hwnd)`；若 `prefs.taskbar_flash` → `flash_window(hwnd, 6)`（切回/已读后可 `stop_flash_window(hwnd)`）。
3. UI 线程定时器（约 100–250ms）或唤醒时轮询 `take_activated_session()`：拿到 `Some(session_id)` 后 `focus_window(hwnd)` 并切到该会话；需要时 `dismiss_notifications()`。
4. 进程退出前 `shutdown_notifications()`。
5. 设置页绑定 `NotificationPreferences`（`serde_json` 落盘，snake_case 键）；加载/保存时 `sanitize()`；用 `DesktopEvent::label()` / `SoundKind::ALL` / `SoundTrigger::ALL` 生成选项。
6. 输入区“添加文件 +”：UI 线程 `pick_files(hwnd, true)`（或 false），把返回路径加入附件；`Ok(vec![])` 视为取消。
7. “在应用中打开”：菜单打开时 `discover_open_with_apps()` 缓存并展示；选中后 `open_in_app(&app, &workspace_dir)`；失败用 `Display` 提示。

## 8. 提交

- 分支：`ticket/26-desktop-services`；提交消息：`feat(desktop): JA-26 Windows 桌面服务——通知音、系统通知、任务栏提醒、在应用中打开与原生文件选择`（提交哈希见最终回报/`git log -1`）。
- 提交内容：`crates/just-desktop/**`（Cargo.toml、README.md、src/*.rs、examples/smoke.rs）与 `docs/acceptance/26-desktop-services.md`；`Cargo.lock` 未提交（工作树中仍为 `M Cargo.lock`，内容为 cargo 自动新增的 `just-desktop` 包条目，等待 lead 合并 lock 时纳入）。
- 仅本地分支提交；未 push、未设置 remote、未 merge/rebase 其它分支。
