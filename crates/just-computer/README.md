# just-computer

Just Agent Phase 1 的电脑操作基础层（工单 JA-09）。包含：默认关闭的权限状态机、按应用授权、只读 Windows 窗口枚举与截图、以及尚未实现系统输入的 `InputDriver` 边界。本 crate **不注入键鼠、不写 Windows 授权数据库、不联网、不存凭据**。

## 安全不变量

- `ComputerUseState::default()`：`enabled == false`、无 `session_id`、无 `active_apps`、无 `grants`。
- `begin_session(new_id)` 只建立/切换会话并清掉临时授权，**不会自行打开总开关**；只有显式的 `set_enabled(true)`（由用户同意或会话的显式开关驱动）才会开启。
- 唯一安全闸门是 `check_access(app_id)`：必须同时满足 `enabled == true`、`session_id.is_some()` 且该应用为 `AllowOnce` / `AlwaysAllow`，`is_allowed()` 才为 true。关闭开关或没有活跃会话永远返回 `AccessDecision::Disabled`，即使存在 AlwaysAllow。
- `set_enabled(false)` 只暂停本次电脑操作，保留 `session_id`、`active_apps` 与 `AllowOnce`；再次开启后可恢复。`end_session()` 独立结束会话：关闭总开关、清空 `active_apps` 和临时授权，只保留 `AlwaysAllow` / `AlwaysDeny`。
- 没有显式授权时为 `Ask`；`AlwaysDeny` 返回 `Denied`。
- `AllowOnce` 只在当前会话有效：`end_session()` 或 `begin_session(new_id)` 会清掉它；`AlwaysAllow` / `AlwaysDeny` 保留在 state 自己的 grants 中，可由 host 用 `persistent_grants()` / `restore_persistent_grants()` 存入自己的存储（不要写入系统授权数据库）。
- `revoke(app_id)` 把该应用恢复为 `Ask`（再次询问），并返回是否撤销了已有记录。
- `AppId::new` 是唯一规范化入口：原始 Windows 路径（如 `C:\Demo\App.EXE`）、`exe:` id 与窗口身份都会归一化；`set_decision`、`decision_for`、`check_access`、`revoke`、`record_active_app` 全部使用规范化后的 `AppId`。
- `ComputerUseSettings::default().allow_system_input == false`，系统级鼠标/键盘默认不启用。
- `InputDriver::perform` 在本票只返回 `InputError::NotSupportedForNow`；没有真实键鼠实现。
- 测试不会读取用户画面：Windows 相关测试只验证枚举不 panic、缺失窗口返回可读错误、以及内存 PNG 编码。

## 权限状态 API

```rust
use just_computer::{AccessDecision, ComputerUseState, GrantDecision};

let mut state = ComputerUseState::default();
assert!(!state.enabled);
assert_eq!(state.check_access("exe:c:/demo/notepad.exe"), AccessDecision::Disabled);

state.begin_session("conversation-1");
state.set_enabled(true);
state.set_decision(r"C:\Demo\Notepad.EXE", GrantDecision::AllowOnce);
state.record_active_app(r"C:\Demo\Notepad.EXE");
assert!(state.can_use_app("exe:c:/demo/notepad.exe"));
assert_eq!(state.active_app_count(), 1);

// 暂停不会丢失会话与临时授权。
state.set_enabled(false);
assert_eq!(state.check_access("exe:c:/demo/notepad.exe"), AccessDecision::Disabled);
state.set_enabled(true);
assert_eq!(state.check_access("exe:c:/demo/notepad.exe"), AccessDecision::AllowedOnce);

state.end_session();
assert_eq!(state.check_access("exe:c:/demo/notepad.exe"), AccessDecision::Disabled);
state.begin_session("conversation-2");
assert_eq!(state.decision_for("exe:c:/demo/notepad.exe"), GrantDecision::Ask);
```

- `AppId`：`AppId::new` 规范化输入；`from_exe_path` 把 Windows 路径规范化为小写正斜线 `exe:...`；`from_window_identity(process_name, class)` 形成稳定窗口身份；`display_name()` 给出简短显示名。
- `AppGrant { app_id, decision }`；`GrantDecision::{Ask, AllowOnce, AlwaysAllow, AlwaysDeny}`（默认 `Ask`；`is_allow()`、`is_persistent()`、`label_zh()`、`id_slug()`）。
- `ComputerUseState` 字段：`enabled`、`session_id: Option<String>`、`active_apps: BTreeSet<AppId>`、`grants: BTreeMap<AppId, AppGrant>`。方法：`begin_session`、`end_session`、`set_enabled`、`toggle_enabled`、`set_decision`、`set_grant`、`revoke`、`decision_for`、`check_access`、`can_use_app`、`record_active_app`、`active_app_count`、`grants()`、`persistent_grants()`、`restore_persistent_grants()`、`reset_temporary_grants()`。
- `AccessDecision::{Disabled, Ask, AllowedOnce, AllowedAlways, Denied}`；`is_allowed()` 只对后两个 Allow 变体为真，`label_zh()` 供 UI 显示。
- `ComputerUseSettings { live_preview: true, action_animation: true, allow_system_input: false }`；`system_input_enabled()` 返回 `allow_system_input`。
- 全部状态类型支持 `serde`（snake_case 枚举，状态可序列化保存到 host 自己的存储）。

## 只读 Windows 驱动

```rust,no_run
use just_computer::{capture_window_screenshot, list_visible_top_level_windows};

let windows = list_visible_top_level_windows()?;
for window in &windows {
    let app_id = window.app_id(); // exe 路径优先，失败退回 process + 窗口类
    println!("{} {} pid={} rect={:?} app={}", window.id, window.title, window.pid, window.rect, app_id);
}
if let Some(window) = windows.first() {
    let shot = capture_window_screenshot(window.id)?;
    println!("{}x{} rgba bytes={}", shot.width, shot.height, shot.rgba.len());
    shot.save_png("window.png")?; // 或 shot.to_png_bytes()?
}
```

- `list_visible_top_level_windows() -> ServiceResult<Vec<WindowInfo>>`：`EnumWindows` + `IsWindowVisible`，跳过 DWM cloaked 与 `WS_EX_TOOLWINDOW` 窗口；`WindowInfo { id: u64, title, process_name, pid, rect: ScreenRect { x, y, width, height } }`。`WindowInfo::app_id()` 先查 exe 路径（`QueryFullProcessImageNameW`），失败才回退到 `process_name + 窗口类`；最终回退只使用 `process_name`，**绝不把 pid 作为跨启动持久 key**。
- `capture_window_screenshot(window_id) -> ServiceResult<CapturedScreenshot>`：只读 `PrintWindow(PW_RENDERFULLCONTENT)`，失败时回退到屏幕 DC 的 `BitBlt`；返回 RGBA8 内存图，`to_png_bytes()` / `save_png(path)` 输出 PNG。窗口不存在/失效返回 `ServiceError::NotFound`（可读 message），尺寸无效返回 `InvalidInput`，GDI 失败返回 `Unavailable`。
- `WindowInfo` 的 `id` 是 HWND 的整数值（仅当前进程生命周期内有效，不要持久化）；持久授权用 `app_id()`。
- 非 Windows 目标可编译：枚举/截图返回 `ServiceError::Unavailable`。

## 输入边界

`InputAction` 覆盖 `MoveMouse` / `Click` / `Scroll` / `KeyPress` / `TypeText`；`InputDriver::perform(window_id, &action) -> Result<(), InputError>` 只有 `UnsupportedInputDriver`，永远返回 `Err(InputError::NotSupportedForNow)`。后续票实现真实驱动时替换该 trait 实现即可。

## 集成提示（JA-10 / JA-12）

- 每个活动对话持有自己的 `ComputerUseState`（或用 host 层统一持有）；UI 只读快照并回调 host。
- host 负责持久化 `persistent_grants()`（AlwaysAllow/AlwaysDeny），不要把临时授权写入持久层，也不要调用系统授权数据库。
- host 应通过 `set_enabled` 表达显式总开关；`begin_session` 不会自动开启。关闭总开关只暂停，结束会话才清空临时授权。
- 本 crate 不依赖 `just-ui`/GPUI；视图在 `just-computer-ui`。
