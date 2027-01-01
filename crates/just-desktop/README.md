# just-desktop（JA-26）

Just Agent 的 Windows 桌面服务 crate：通知偏好模型、内置合成通知音、系统通知（含点击回调队列）、任务栏未读角标 / 闪烁 / 聚焦、在应用中打开工作区目录、原生文件选择器。

- 不依赖 GPUI，不创建 GPUI 窗口；所有需要窗口句柄的 API 都接收调用方传入的 `HWND`（`isize`）。
- 不持有全局 UI 状态；唯一内部窗口是系统通知用的不可见顶层窗口（在 `just-desktop-notify` 线程上）。
- 是否提醒、是否发系统通知、是否加角标 / 闪烁由调用方（JA-31 接线）依据偏好与前台状态决定；本 crate 只提供能力与判定辅助。
- 本阶段不做自定义音频上传（只有内置合成音），不负责聊天 UI / 发送逻辑，不负责“在 Just Agent 内打开”。

## 依赖、特性与 lint 策略

- `serde`（workspace，含 derive）用于偏好序列化；`serde_json` 仅 dev-dependency（单测/示例）。
- Windows 目标依赖 `windows-sys = "0.61.2"`（版本与 `Cargo.lock` 已有条目一致），启用 features：
  `Win32_Foundation`、`Win32_Graphics_Gdi`、`Win32_Media_Audio`、`Win32_System_Com`、`Win32_System_LibraryLoader`、
  `Win32_System_Threading`、`Win32_UI_Controls_Dialogs`、`Win32_UI_Shell`、`Win32_UI_WindowsAndMessaging`。
- 本 crate 的 `Cargo.toml` 用空的 `[lints]` 显式不继承 workspace lints（workspace 的 `unsafe_code = "forbid"` 不适用于 FFI 层）；
  `src/lib.rs` 以 `#![allow(unsafe_code)]` 声明，并启用 `#![deny(missing_docs)]` 与 `#![deny(unsafe_op_in_unsafe_fn)]`，每处 `unsafe` 都带 SAFETY 注释。
- 非 Windows 目标：纯逻辑（偏好、WAV 合成、选择结果解析、应用发现、打开目录）编译并测试；平台调用返回 `DesktopError::PlatformUnsupported`。本工单只在 Windows x64 上构建/测试，非 Windows 仅保证代码路径存在，未实测。

## 公共 API（`just_desktop::*`）

| 类别 | 项 | 说明 |
| --- | --- | --- |
| 偏好 | `DesktopEvent { TurnCompleted, TurnFailed, ApprovalRequested, QuestionAsked }` | `ALL`、`label()` 中文标签、`default_sound()` |
| 偏好 | `SoundKind { Alert, Bell, Chime, Fault }` | `ALL`、`label()`、`duration_ms()`；`Default = Alert` |
| 偏好 | `SoundTrigger { Always, WhenUnfocused, BackgroundOnly }` | `ALL`、`label()`、`allows(AppAlertState)`；`Default = Always` |
| 偏好 | `AppAlertState { Foreground, BackgroundVisible, MinimizedOrHidden }` | 调用方观察到的窗口前台状态 |
| 偏好 | `EventPreference { enabled: bool, sound: SoundKind }` | 单事件开关 + 音效 |
| 偏好 | `NotificationPreferences` | `volume`、`system_notifications`、`taskbar_badge`、`taskbar_flash`、`trigger`、`turn_completed`、`turn_failed`、`approval_requested`、`question_asked`；`Default`、`Serialize/Deserialize`、`Clone`、`PartialEq`；`event()` / `event_mut()` / `is_enabled()` / `sanitize()` / `effective_volume()` / `should_alert(event, state)` |
| 偏好 | `normalize_volume(f32) -> f32` | 夹到 `0.0..=1.0`；`NaN → 1.0` |
| 声音 | `synth_wav(kind: SoundKind, volume: f32) -> Vec<u8>` | 纯函数合成 16-bit PCM 单声道 44.1 kHz WAV |
| 声音 | `play_sound(kind: SoundKind, volume: f32) -> Result<(), DesktopError>` | 原生异步播放（`PlaySoundW`） |
| 声音 | `SAMPLE_RATE` / `CHANNELS` / `BITS_PER_SAMPLE` | 44100 / 1 / 16 |
| 通知 | `notify_system(title, body, session_id, event) -> Result<(), DesktopError>` | 托盘气球通知；绑定 `session_id` |
| 通知 | `take_activated_session() -> Option<String>` | 取走一个“用户点击了通知”的会话 ID（FIFO） |
| 通知 | `dismiss_notifications() -> Result<(), DesktopError>` | 清空气球 + 清空挂起会话（保留已入队会话） |
| 通知 | `shutdown_notifications() -> Result<(), DesktopError>` | 移除托盘图标、结束通知线程；之后可再次 `notify_system` 重启 |
| 窗口 | `flash_window(hwnd, flash_count) -> Result<(), DesktopError>` | `FlashWindowEx(FLASHW_TRAY | FLASHW_TIMERNOFG)` |
| 窗口 | `stop_flash_window(hwnd) -> Result<(), DesktopError>` | `FlashWindowEx(FLASHW_STOP)` |
| 窗口 | `focus_window(hwnd) -> Result<(), DesktopError>` | 还原最小化窗口并尽力前台聚焦；被前台锁拒绝返回 `ForegroundDenied` |
| 任务栏 | `set_taskbar_badge(hwnd, count) -> Result<(), DesktopError>` | `count > 0` 显示红色圆点覆盖图标；`count == 0` 等价于清除 |
| 任务栏 | `clear_taskbar_badge(hwnd) -> Result<(), DesktopError>` | `SetOverlayIcon(hwnd, NULL, NULL)` 并释放缓存 HICON |
| 应用 | `OpenWithApp { id, name, executable, args }` | 可打开目录的本地应用描述 |
| 应用 | `discover_open_with_apps() -> Vec<OpenWithApp>` | 探测本机已安装应用（稳定顺序、去重；资源管理器始终在第一位） |
| 应用 | `discover_open_with_apps_in(search_dirs, explorer_in_windows_dir, is_file) -> Vec<OpenWithApp>` | 可注入发现逻辑（纯函数，测试用） |
| 应用 | `open_in_app(&OpenWithApp, &Path) -> Result<(), DesktopError>` | 校验目录后用 argv 直接启动应用打开目录 |
| 文件 | `pick_files(hwnd, allow_multiple) -> Result<Vec<PathBuf>, DesktopError>` | 原生“打开文件”对话框；取消 → `Ok(vec![])` |
| 错误 | `DesktopError` | `InvalidWindow`、`Windows{api,code}`、`Com{api,hr}`、`TaskbarUnavailable`、`SoundPlayback`、`NotificationUnavailable`、`DirectoryNotFound`、`NotADirectory`、`DirectoryIo`、`LaunchFailed`、`FileDialog{code,message}`、`ForegroundDenied`、`PlatformUnsupported`；实现 `Display`（中文）+ `Error::source` |

`NotificationPreferences` 的 JSON 键为 snake_case：`volume`、`system_notifications`、`taskbar_badge`、`taskbar_flash`、`trigger`（`always`/`when_unfocused`/`background_only`）、
`turn_completed`、`turn_failed`、`approval_requested`、`question_asked`（各自 `{ "enabled": bool, "sound": "alert"|"bell"|"chime"|"fault" }`）。
反序列化时缺少的字段回落到 `Default`；事件对象只写了部分字段时，缺少的 `sound` 取**该事件**的默认音效（完成 `alert`、失败 `fault`、授权/提问 `bell`），缺少的 `enabled` 取 `true`（自定义 `Deserialize` 实现保证）。

## 默认通知偏好（严格跟随用户当前 DSH 设置）

| 事件 | 中文标签 | 默认启用 | 默认音效 |
| --- | --- | --- | --- |
| `TurnCompleted` | 任务完成 | 是 | `Alert` |
| `TurnFailed` | 任务出错 | 是 | `Fault` |
| `ApprovalRequested` | 等待授权 | 是 | `Bell` |
| `QuestionAsked` | 等待回答 | 是 | `Bell` |

全局：`volume = 1.0`（100%）、`system_notifications = true`、`taskbar_badge = true`、`taskbar_flash = true`、`trigger = Always`（当前正在看的会话也提醒）。

`SoundTrigger` 语义（`should_alert(event, state) = 事件已启用 && trigger.allows(state)`）：

| trigger | Foreground（应用在前台） | BackgroundVisible（可见但不在前台） | MinimizedOrHidden（最小化/隐藏） |
| --- | --- | --- | --- |
| `Always` | 提醒 | 提醒 | 提醒 |
| `WhenUnfocused` | 不提醒 | 提醒 | 提醒 |
| `BackgroundOnly` | 不提醒 | 不提醒 | 提醒 |

`should_alert` 是声音、系统通知、任务栏提醒的统一闸门；返回 `true` 后调用方再按 `system_notifications` / `taskbar_badge` / `taskbar_flash` 与 `event.sound` 决定具体动作。

## 内置音效与合成

纯 Rust 合成 16-bit PCM 单声道 WAV（44.1 kHz，标准 44 字节 RIFF/WAVE/fmt/data 头）。每个音效由若干正弦“音符”叠加：泛音 + 指数衰减 + 线性起音/收尾（首尾采样为 0，无爆音），混合后整体归一化到 98% 满幅（`PEAK_SCALE = 0.98`，留 2% 余量避免后端重采样/混音削波），再乘音量。全程无随机数、与时间/系统无关，同样输入永远得到相同字节。

| 音效 | 时长 | 设计 |
| --- | --- | --- |
| `Alert` | 480 ms | 轻快上行三音 E5 → G#5 → B5（659.25 / 830.61 / 987.77 Hz），每个 150 ms、错开 130 ms，带二次泛音 |
| `Bell` | 850 ms | 880 Hz 单次敲击：低八度共鸣 + 2 倍 / 2.76 倍 / 5.4 倍非谐泛音，指数衰减 |
| `Chime` | 720 ms | 柔和上行三音 A5 → D6 → E6（880 / 1174.66 / 1318.51 Hz），较慢起音 |
| `Fault` | 440 ms | 低沉双短音，311→233 Hz、247→185 Hz 下滑，带奇次泛音 |

音量规则（`normalize_volume`）：`0.0` 及负数 → 全静音（仍是合法 WAV、长度不变）；`1.0` 及以上 → 峰值 98% 满幅、不削波；`NaN → 1.0`；`+∞ → 1.0`；`−∞ → 0.0`。采样振幅随音量线性缩放（`peak(0.5) ≈ peak(1.0)/2`）。

## 声音播放

`play_sound(kind, volume)` 先 `synth_wav`，再调用 `PlaySoundW(wav.as_ptr(), NULL, SND_MEMORY | SND_ASYNC | SND_NODEFAULT)`：

- 异步返回，不阻塞调用线程；同一进程内再次播放会打断上一段声音（`PlaySound` 固有语义）。
- **缓冲生命周期**：`SND_MEMORY | SND_ASYNC` 在 `PlaySoundW` 返回后仍会读取内存。WAV 缓冲保存在静态 `Mutex<Option<Vec<u8>>>` 中；下一次播放时，旧缓冲在 `PlaySoundW` 调用（会同步停止旧声音）期间仍然存活，返回成功后才替换为新缓冲并释放旧缓冲。
- 播放失败（`PlaySoundW` 返回 0）→ `DesktopError::SoundPlayback { api: "PlaySoundW", code: GetLastError() }`，不 panic；`GetLastError` 紧跟调用读取。
- 可在任意线程调用；Mutex 保证缓冲/播放调用串行。
- 非 Windows 返回 `PlatformUnsupported`。

## 系统通知与点击回调队列

实现：`Shell_NotifyIconW` 托盘气球（`NIM_ADD` + `NIM_MODIFY` / `NIF_INFO`）；`NIF_STATE | NIS_HIDDEN` 隐藏托盘图标（不常驻托盘）。

### 线程模型

- 第一次 `notify_system` 惰性启动名为 `just-desktop-notify` 的后台线程：注册窗口类 `JustAgentDesktopNotifyV1`、创建一个**不可见的顶层窗口**（`WS_OVERLAPPED`，从不 `ShowWindow`，仅用于接收 Shell 回调）、运行自己的 `GetMessageW` 消息循环。
- `Shell_NotifyIconW` 的 `NIM_ADD` / `NIM_MODIFY` / `NIM_DELETE` 全部在该通知线程上执行；调用方可以在任意线程调用 `notify_system` / `dismiss_notifications` / `shutdown_notifications`。
- 入口函数通过 `notifier_slot` Mutex 串行化：入队命令 → `PostThreadMessageW(thread_id, WM_APP_WAKE)` → 等待工作线程通过一次性 channel 回传结果（超时 3 秒 → `NotificationUnavailable`）。通知线程从不获取 `notifier_slot`。
- 未调用 `NIM_SETVERSION`：使用 v0 回调语义，`uCallbackMessage = WM_APP + 1`，`wParam = uID`，`lParam = NIN_*` 事件码（低 16 位）。
- 点击回调：通知线程窗口过程收到 `NIN_BALLOONUSERCLICK`（1029）时，把该通知绑定的 `session_id` 从挂起槽移入全局 FIFO 队列（`move_pending_to_activated`）；`NIN_BALLOONSHOW` / `NIN_BALLOONTIMEOUT` / `NIN_BALLOONHIDE` 不改变挂起会话（超时后进入操作中心的通知若回发点击仍可激活）。
- 公开 `take_activated_session()` 从全局队列 `pop_front`；可在任意线程调用（推荐在 UI 线程的定时器/每帧唤醒中轮询）。
- 同一时刻只跟踪最近一条成功发送的通知对应的会话；新通知替换旧的挂起会话。
- 点击处理**不依赖** GPUI 的消息循环（通知线程自带循环），但队列必须由调用方轮询取走。

### 通知内容与清理

- 标题最多 63 个 UTF-16 码元、正文最多 255 个码元，超出自动截断且不拆分代理对（`copy_utf16_z` / `truncate_utf16`）。
- 图标：`TurnFailed` → `NIIF_ERROR`，其余 → `NIIF_INFO`；始终带 `NIIF_NOSOUND`（声音由本 crate 的 `play_sound` 负责，避免系统再叠加默认提示音）。
- `NIM_MODIFY` 失败时（例如资源管理器重启后图标丢失）重新 `NIM_ADD` 后重试一次。
- `dismiss_notifications()`：通知线程 `NIM_MODIFY`（`NIF_INFO`，空 `szInfo`/`szInfoTitle`）清空气球 + 清空挂起会话；已入队会话不受影响；尚未发过通知时幂等 `Ok(())`。
- `shutdown_notifications()`：`take` 通知线程 → 入队 `Shutdown` → 唤醒 → `join`；线程清理托盘图标（`NIM_DELETE`）、销毁窗口、`UnregisterClassW`。重复调用幂等；之后再次 `notify_system` 会重新启动通知线程。
- 进程退出前建议调用 `shutdown_notifications()`（避免残留托盘图标直到资源管理器清理）。

## 任务栏未读角标 / 闪烁 / 聚焦

### 未读角标（`set_taskbar_badge` / `clear_taskbar_badge`）

- 通过 COM `CLSID_TaskbarList` / `IID_ITaskbarList3` 的 `SetOverlayIcon(hwnd, hIcon, description)` 设置覆盖图标。`windows-sys` 没有 `ITaskbarList3` 定义，本 crate 在 `src/taskbar.rs` 手写最小虚表（21 个槽位按 `shobjidl_core.h` 顺序列出；用到 `Release` 槽 2、`HrInit` 槽 3、`SetOverlayIcon` 槽 18），并有偏移/大小与 GUID 常量值的单元测试。
- COM：每次调用 `CoInitializeEx(NULL, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)`；成功则配对 `CoUninitialize`，若返回 `RPC_E_CHANGED_MODE`（线程已是 MTA）则沿用现有单元且不反初始化；`CoCreateInstance` + `HrInit` + `SetOverlayIcon` + `Release` 后释放。可在任意线程调用（推荐 UI 线程）。
- 角标图标：`CreateIcon` 生成 16×16、32bpp BGRA HICON —— 红色圆点（RGB E0 3A 3A，半径 ≤ 5.6px）+ 白色 1px 描边（≤ 7.2px），圆外 alpha=0 且 RGB 清零；AND 掩码全 0（32bpp 用 alpha）。不绘制数字；`count` 只区分已读/未读与避免重复创建。
- HICON 缓存：静态 `Mutex<HashMap<isize, BadgeEntry>>`（按 HWND）。同一 HWND：
  - 数量不变 → 复用缓存 HICON 重新 `SetOverlayIcon`（幂等；可在资源管理器重启后恢复角标），不新建也不释放；
  - 数量变化 → 创建新 HICON → `SetOverlayIcon` 成功后才销毁旧 HICON 并替换缓存；失败则销毁新 HICON、保留旧缓存并返回 `TaskbarUnavailable`；
  - `clear_taskbar_badge` → `SetOverlayIcon(hwnd, NULL, NULL)` 成功后 `DestroyIcon` 缓存旧 HICON 并移除缓存项；清除失败则保留缓存 HICON（避免任务栏仍引用时被释放）。
- 无效 / 0 句柄在触碰 COM 之前返回 `InvalidWindow`；`count == 0` 的 `set_taskbar_badge` 等价于 `clear_taskbar_badge`；COM / `ITaskbarList3` 不可用返回 `TaskbarUnavailable { api, hr }` 而不是 panic。任务栏图标本身由应用嵌入，本 crate 不改。

### 闪烁（`flash_window` / `stop_flash_window`）

- `FlashWindowEx`，`dwFlags = FLASHW_TRAY | FLASHW_TIMERNOFG`、`uCount = flash_count.max(1)`、`dwTimeout = 0`（系统默认闪烁节奏）：闪烁任务栏按钮并持续到窗口回到前台/被激活（`FLASHW_TIMERNOFG`）。
- 注意 `FlashWindowEx` 的返回值表示“调用前窗口是否活动”，并不表示成功；因此校验 `hwnd != 0 && IsWindow(hwnd)` 后调用即视为 `Ok(())`，无效句柄返回 `InvalidWindow`。
- `stop_flash_window` 用 `FLASHW_STOP` 手动停止（窗口激活时系统会自动停止；用户已读/切换会话后可主动停止）。

### 聚焦（`focus_window`）

顺序：`IsWindow` 校验 → 最小化时 `ShowWindow(SW_RESTORE)` → 已是前台直接 `Ok` → `SetForegroundWindow` → 被前台锁拒绝时临时 `AttachThreadInput` 到前台窗口线程与目标窗口线程，`BringWindowToTop` + `SetForegroundWindow` 再试 → 仍未成功则 `SwitchToThisWindow(hwnd, 1)` 兜底。
最终 `GetForegroundWindow() == hwnd` 才 `Ok(())`，否则 `ForegroundDenied(hwnd)`（窗口已恢复显示）。不调用 `AllowSetForegroundWindow`：它只在调用方进程本来就有前台权限时才有意义，对自身窗口无需也无法使用。前台锁是系统全局策略，结果可能受用户当前活动影响。

## 在应用中打开

语义：列出“能打开这个目录的本地应用”，打开的是**会话所属工作区目录**（不是把会话在另一个窗口打开，也不是在 Just Agent 内打开）。

### 发现（`discover_open_with_apps`）

搜索目录顺序：`%LOCALAPPDATA%\Programs` 下的常见安装目录（`Microsoft VS Code`、`Microsoft VS Code\bin`、`cursor`、`cursor\resources\app\bin`、`Zed`、`Notepad++`、`Sublime Text`），然后 `%ProgramFiles%` / `%ProgramFiles(x86)%` 下的 `Notepad++`、`Sublime Text`、`Microsoft VS Code`、`Zed`，最后是 `PATH` 的每个目录。

| 顺序 | id | 名称 | 可执行文件候选（按优先级） |
| --- | --- | --- | --- |
| 1（始终） | `explorer` | 资源管理器 | `%WINDIR%\explorer.exe`（或 `%SystemRoot%`）；不存在则在搜索目录找 `explorer.exe`；再找不到兜底裸 `explorer.exe` |
| 2 | `vscode` | VS Code | `Code.exe` → `code.cmd` |
| 3 | `cursor` | Cursor | `Cursor.exe` → `cursor.cmd` |
| 4 | `notepadpp` | Notepad++ | `notepad++.exe` |
| 5 | `sublime_text` | Sublime Text | `sublime_text.exe` |
| 6 | `zed` | Zed | `Zed.exe` → `zed.exe` |

- 候选名优先于目录顺序：任何目录里的 `Code.exe` 都优先于任何目录里的 `code.cmd`。
- 只有真实存在的文件（`is_file`）才会返回；探测不到其它应用时只返回资源管理器；按可执行路径小写去重；顺序稳定。
- 只做文件系统探测，不启动进程、不读环境外的状态。
- `discover_open_with_apps_in(search_dirs, explorer_in_windows_dir, is_file)` 是同一算法的纯函数版本（测试注入临时 PATH / 存在性判定）。

### 打开（`open_in_app`）

- 先 `fs::metadata(directory)`：不存在 → `DirectoryNotFound`；是文件 → `NotADirectory`；其它错误 / `std::path::absolute` 失败 → `DirectoryIo`。
- 目录路径经 `std::path::absolute` 规范化，并把 `\\?\C:\...` / `\\?\UNC\server\share\...` 扩展前缀还原为普通路径（避免资源管理器等不识别）。
- `Command::new(&app.executable).args(&app.args).arg(&target).spawn()`：argv 直接传递，**不经过 shell 字符串拼接**，目录名含空格、`&`、中文也作为单个参数。
- `.cmd` 包装器（例如 `code.cmd`）由 Rust 标准库的批处理启动逻辑处理（内部安全转义）；发现逻辑优先选 `.exe`。
- `spawn` 成功即返回 `Ok(())`，不等待子进程（编辑器常驻）；失败 → `LaunchFailed { executable, source }`。
- 不复制/修改目录内容。

## 原生文件选择器（`pick_files`）

- `GetOpenFileNameW`（comdlg32），`OPENFILENAMEW` 结构按 `windows-sys` 0.61.2 布局；`hwndOwner = hwnd`（`0` 表示无属主）。
- 标志：始终 `OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_HIDEREADONLY`；`allow_multiple` 时再加 `OFN_ALLOWMULTISELECT`。过滤器只有「所有文件 (*.*)」，不限制扩展名。
- 缓冲：32×1024 个 UTF-16 码元（64 KiB 字节）；结果解析 `parse_selection`：单段 → 一个完整路径；多段（`目录\0文件名1\0文件名2\0\0`）→ `目录.join(文件名)`；空/未终止缓冲有防御性处理。
- 返回 `Ok(vec![])` 当且仅当用户取消/关闭对话框（`GetOpenFileNameW == 0` 且 `CommDlgExtendedError() == 0`）；其它错误 → `FileDialog { code, message }`，常见 `CDERR_*` / `FNERR_*` 映射为中文说明（如 `0x3003` → 文件名缓冲区太小）。
- 非 0 且无效的 `hwnd` 在弹窗前返回 `InvalidWindow`。
- `GetOpenFileNameW` 不需要调用方初始化 COM；本函数不初始化 COM、不改变调用线程单元。它是模态对话框，会阻塞调用线程直到用户选择/取消；请从 UI 线程调用。
- 未提供 `pick_folder`（可选，不在本票范围）。

## FFI 使用面（最小面）

全部通过 `windows-sys` 0.61.2 的 Win32 features 调用；无自写 `extern` 声明，DLL 链接由 `windows-sys` 提供：

| DLL | API |
| --- | --- |
| `winmm.dll` | `PlaySoundW` |
| `user32.dll` | `FlashWindowEx`、`IsWindow`、`IsIconic`、`ShowWindow`、`GetForegroundWindow`、`SetForegroundWindow`、`BringWindowToTop`、`SwitchToThisWindow`、`AttachThreadInput`、`GetWindowThreadProcessId`、`GetMessageW`、`TranslateMessage`、`DispatchMessageW`、`RegisterClassW`、`CreateWindowExW`、`DefWindowProcW`、`DestroyWindow`、`UnregisterClassW`、`PostThreadMessageW`、`LoadIconW`、`CreateIcon`、`DestroyIcon` |
| `kernel32.dll` | `GetModuleHandleW`、`GetCurrentThreadId`、`GetLastError` |
| `shell32.dll` | `Shell_NotifyIconW` |
| `ole32.dll` | `CoInitializeEx`、`CoUninitialize`、`CoCreateInstance` |
| `comdlg32.dll` | `GetOpenFileNameW`、`CommDlgExtendedError` |
| COM（手写最小 `ITaskbarList3` 虚表） | `CLSID_TaskbarList`、`IID_ITaskbarList3`：`HrInit`、`SetOverlayIcon`、`Release` |

## 线程模型汇总

| 能力 | 调用线程 | 内部线程/同步 |
| --- | --- | --- |
| `synth_wav` | 任意 | 无状态纯函数 |
| `play_sound` | 任意 | 静态 `Mutex<Option<Vec<u8>>>` 序列化播放并保活缓冲；`PlaySoundW` 在调用线程发起异步播放 |
| `notify_system` / `dismiss_notifications` / `shutdown_notifications` | 任意 | 惰性启动的 `just-desktop-notify` 线程拥有隐藏窗口与消息循环；入口经 `notifier_slot` Mutex 串行；命令队列 + 线程消息唤醒 + 一次性 ack（3 秒超时） |
| `take_activated_session` | 任意 | 全局 `Mutex<VecDeque<String>>`；由通知线程的窗口过程在 `NIN_BALLOONUSERCLICK` 时写入 |
| `flash_window` / `stop_flash_window` / `focus_window` | 任意 | 无内部状态；`focus_window` 使用 `AttachThreadInput` 临时挂接输入队列后恢复 |
| `set_taskbar_badge` / `clear_taskbar_badge` | 任意（推荐 UI 线程） | 每调用在线程上初始化 COM（STA；MTA 则沿用）；静态 HICON 缓存 Mutex |
| `discover_open_with_apps` / `open_in_app` | 任意 | 无锁；`open_in_app` 只 `spawn` 不等待 |
| `pick_files` | 建议 UI 线程 | 模态对话框，阻塞调用线程；无内部线程/状态 |

## 手动 smoke 探针（`examples/smoke.rs`，不参与自动测试）

```text
cargo run --offline -p just-desktop --example smoke -- prefs
cargo run --offline -p just-desktop --example smoke -- sound alert 0.2
cargo run --offline -p just-desktop --example smoke -- apps
cargo run --offline -p just-desktop --example smoke -- window 3 5000
cargo run --offline -p just-desktop --example smoke -- notify "标题" "正文" smoke-session completed 12000
cargo run --offline -p just-desktop --example smoke -- pick
```

- `sound`：按一次、音量默认 0.2（不循环）。
- `window`：创建可见小窗口（有任务栏按钮），设置角标、`flash_window(6)`，保持 `hold_ms` 后清除角标、停止闪烁、`focus_window`，再保持 1.5 秒。
- `notify`：创建可见小窗口，发送通知并轮询 `take_activated_session` `wait_ms` 毫秒；若点击则打印会话并调用 `focus_window`；最后 `dismiss_notifications` + `shutdown_notifications`。
- `pick`：打开真实文件对话框；在对话框里取消（Esc）应打印 `选择数量 = 0` 与 `Ok([])`。

## 自动测试与验证命令

```text
cargo test --offline -p just-desktop
cargo clippy --offline --all-targets -p just-desktop -- -D warnings
cargo fmt --all -- --check
```

单元测试 52 个（0 ignored、0 doc-test），分布：`preferences` 9、`sound` 8、`launcher` 14、`notify` 6、`picker` 7、`taskbar` 5、`window` 1、`error` 2。

测试不弹窗、不播放声音、不创建可见窗口、不发送真实系统通知、不启动真实编辑器；但会：真实调用 `CreateIcon`/`DestroyIcon`（16×16 角标图标）、`CoInitializeEx` 并尝试 `CoCreateInstance(CLSID_TaskbarList)`、
以及在临时目录里启动一个 `.cmd` 探针进程来验证目录是作为单个 argv 传入（探针写出 `MATCH`/`MISMATCH` 后在 `Drop` 清理临时目录）。

## 已知限制与未自动验证项（如实记录）

以下项需要真实 Windows 桌面交互，**未纳入自动测试**；括号内是本次在本机（Windows 11 x64，rustc 1.100.1）手动 smoke 实际观察到的结果：

1. **声音听感**：`play_sound` 用 `PlaySoundW(SND_MEMORY | SND_ASYNC | SND_NODEFAULT)`。本次以音量 0.2 对 Alert/Bell/Chime/Fault 各播放一次，均返回 `Ok(())`；但助手无法“听”声音，主观可听性/音量/音色未经人耳确认，无音频输出设备时的行为也未测。
2. **系统通知的视觉呈现与真实点击**：`smoke notify` 中 `notify_system = Ok`，`dismiss_notifications = Ok`，`shutdown_notifications = Ok`。另做了一次**临时诊断**（在窗口过程加 `eprintln!`，观察后已回滚、未入库）：在 Windows 11 上收到 `WM_APP_TRAY` 事件 `1026`（`NIN_BALLOONSHOW`）和 `1028`（`NIN_BALLOONTIMEOUT`），说明 `NIF_STATE | NIS_HIDDEN` 的隐藏托盘图标下气球仍被系统显示、且回调路由正确。**没有**用真实鼠标点击通知，因此 `NIN_BALLOONUSERCLICK` → `take_activated_session` 的真实端到端点击未验证（该路径的队列处理由 `move_pending_to_activated` / `take_activated_session` 单元测试覆盖）。通知超时进入操作中心后点击是否回发 `USERCLICK` 未验证（挂起会话保留至下一次通知或 `dismiss`，所以若不回发则不会激活）。`NIS_HIDDEN` 在不同 Windows 版本/旧系统/专注助手下的行为可能不同；若某环境不显示气球，把 `src/notify.rs` 的 `HIDE_TRAY_ICON` 改为 `false`（显示托盘图标）——这是编译期常量，未做运行时开关。
3. **任务栏角标 / 闪烁 / 聚焦的视觉**：`smoke window 3 14000` 在本机得到 `set_taskbar_badge(3) = Ok`、`flash_window(6) = Ok`、`clear_taskbar_badge = Ok`、`stop_flash_window = Ok`、`focus_window = Ok`（即 `CoCreateInstance`/`HrInit`/`SetOverlayIcon` 全部成功 HRESULT）。未截到任务栏区域确认红点像素与闪烁动画（CUA 只截具体窗口）。聚焦结果受系统前台锁影响，未做「点击通知 → 聚焦」端到端运行。
4. **文件对话框**：`smoke pick` 实际打开了原生「选择文件」对话框（已用截图确认标题、`所有文件 (*.*)` 过滤器、打开/取消按钮），通过窗口定向按键 Esc 取消后返回 `Ok([])`、`选择数量 = 0`。多选真实点选、长路径（> MAX_PATH）、`FNERR_BUFFERTOOSMALL`、`FileDialog` 错误分支未在真机触发（标志位与缓冲解析由单元测试覆盖）。
5. **在应用中打开**：本机 `discover_open_with_apps()` 实际返回 `explorer`（`C:\WINDOWS\explorer.exe`）与 `vscode`（`C:\Users\...\Microsoft VS Code\Code.exe`），未发现其它应用。`.cmd` 包装启动由真实探针进程测试（目录名含空格、中文、`&`，验证作为单个 argv 到达）。真实启动 `explorer.exe` / `Code.exe` 打开工作区窗口**未执行**（避免打扰当前桌面）；只验证了 spawn 参数与失败路径。
6. **非 Windows 目标**：仅有编译期 stub（`PlatformUnsupported`），未在 Linux/macOS 上编译或测试。

其它限制：

- 系统通知同一时刻只跟踪最近一条挂起会话；多条通知连续发送时旧会话会被替换。
- 隐藏托盘图标时事件循环只处理托盘回调；未实现 Explorer 重启后自动重新 `NIM_ADD` 的 `TaskbarCreated` 广播（仅在 `NIM_MODIFY` 失败时重试一次 `NIM_ADD`）。
- 角标不显示数字，只是红色圆点；`count` 仅区分已读/未读。
- 声音不可上传自定义音频；只有 4 个内置合成音。
- 本 crate 不做定时/调度：何时调用 `play_sound` / `notify_system` / `set_taskbar_badge` / `flash_window` 由 `just-app`（JA-31）决定。

## JA-31 接线建议

1. 事件发生时（回合完成 / 失败 / 等待授权 / 等待提问）：根据 GPUI 窗口状态计算 `AppAlertState`（前台 / 可见但失焦 / 最小化或隐藏）。
2. `if prefs.should_alert(event, state)`：
   - 播放：`play_sound(prefs.event(event).sound, prefs.effective_volume())`（失败只记录日志，不阻塞）；
   - `prefs.system_notifications` 为真：`notify_system(标题, 正文, session_id, event)`（标题可用 `event.label()` + 会话名）；
   - `prefs.taskbar_badge` 为真：有未读时 `set_taskbar_badge(hwnd, 未读数)`，全部已读时 `clear_taskbar_badge(hwnd)`；
   - `prefs.taskbar_flash` 为真：`flash_window(hwnd, 6)`；切回应用/已读后可 `stop_flash_window(hwnd)`。
3. 在 UI 线程用 GPUI 定时器（如 100–250ms）或每次唤醒轮询 `take_activated_session()`：拿到 `Some(session_id)` 后 `focus_window(hwnd)` 并切到该会话，然后 `dismiss_notifications()`（如仍需要）。
4. 进程退出前调用 `shutdown_notifications()`。
5. 设置页：直接绑定 `NotificationPreferences`（`serde_json` 落盘，snake_case 键）；读取/保存时调用 `sanitize()`；事件标签用 `DesktopEvent::label()`，音效选项用 `SoundKind::ALL` + `label()`，提醒时机用 `SoundTrigger::ALL` + `label()`；改单事件用 `event_mut(event)`。
6. 输入区“添加文件 +”：在 UI 线程调用 `pick_files(hwnd, true)`（或 false），把返回的 `PathBuf` 列表加入附件；`Ok(vec![])` 表示取消。
7. “在应用中打开”：启动/打开菜单时调用 `discover_open_with_apps()` 并缓存；菜单项来自 `app.name`；选中后 `open_in_app(&app, &workspace_dir)`，错误用 `Display` 提示即可；列表至少包含资源管理器。
