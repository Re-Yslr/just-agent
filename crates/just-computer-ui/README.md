# just-computer-ui

JA-09 的电脑操作 GPUI 视图：可嵌入 composer 的状态 chip + 紧凑授权 popover，以及整页设置分区。只使用 `just-ui` 的 theme token、组件与 Lucide 16px 图标，文案为中文，不硬编码颜色（JA-22 起不含 raw rgb/rgba 字面量；默认暗色石墨、黑白灰中性强调，危险/错误仅用低饱和暖色）。

## 组件

### `ComposerComputerUseChip`

- 收起态：`电脑操作：关闭` 或 `电脑操作：仅本会话开启`，并显示 `N 个应用`（本会话 `active_apps` 的数量，不包含持久授权的其他应用）。
- 点击展开 320px popover：总开关（默认关）、本会话应用列表（应用显示名 + 当前授权状态 + `授权` 按钮）、`管理授权…` 入口。空列表显示「本会话尚未使用应用」，不塞假数据。
- 构造：`ComposerComputerUseChip::new(state)`；builder：`.with_theme(ThemeMode)`、`.with_host(Arc<dyn ComputerUseHost>)`、`.with_open(bool)`、`.with_reduce_motion(bool)`（JA-22，默认 false）。
- 纯方法：`status_text()`、`app_count_text()`、`toggle_enabled()`、`set_decision(app_id, decision)`、`toggle_open()`、`set_open(bool)`。
- GPUI 方法：`set_state(state, cx)`、`set_theme(mode, cx)`、`set_open_with_cx(open, cx)`。
- 只读 getter：`state()`、`theme_mode()`、`is_open()`、`motion_enabled()`、`transition_epoch()`、`reveal_spec(speed, rise_px)`（JA-22 新增为 additive）。

### `ComputerUseSettingsView`

- 标题「电脑操作」；总开关默认关闭，附安全说明。
- 「已授权应用」：只列 `state.grants` 中存在明确授权记录的应用（包括 `AlwaysAllow` / `AlwaysDeny` / 已存储的 `Ask`），不把仅在本会话用过但未授权的 `active_apps` 算进去。每个应用显示名称、稳定 AppId、以及 `始终允许` / `始终拒绝` / `再次询问` 三态按钮（当前选择为主按钮样式）。没有授权记录时显示真实空态。
- 「行为」：`实时预览`（默认开）、`操作动画`（默认开）、`允许请求使用系统鼠标和键盘`（`allow_system_input` 默认 **false**）。
- 构造：`ComputerUseSettingsView::new(state, settings)`；builder：`.with_theme(ThemeMode)`、`.with_host(Arc<dyn ComputerUseHost>)`、`.with_reduce_motion(bool)`（JA-22，默认 false）。
- 纯方法：`granted_apps()`、`toggle_enabled()`、`set_decision(app_id, decision)`、`toggle_live_preview()`、`toggle_action_animation()`、`toggle_allow_system_input()`。
- GPUI 方法：`set_state(state, cx)`、`set_settings(settings, cx)`、`set_theme(mode, cx)`。
- 只读 getter：`state()`、`settings()`、`theme_mode()`、`motion_enabled()`、`transition_epoch()`、`reveal_spec(speed, rise_px)`（JA-22 新增为 additive）。

## Host 回调契约

```rust
pub trait ComputerUseHost {
    fn session_started(&self, session_id: &str) {}
    fn enabled_changed(&self, enabled: bool) {}
    fn grant_changed(&self, app_id: &AppId, decision: GrantDecision) {}
    fn settings_changed(&self, settings: &ComputerUseSettings) {}
    fn request_grant(&self, app_id: &AppId) {}
    fn open_settings(&self) {}
}
```

- 视图在用户操作时先乐观更新本地快照以便即时渲染，再调用对应 host 回调。开启总开关时若当前没有 `session_id`，两个视图都会先建立一个本地 UI 会话并回调 `session_started(session_id)`，保证 `enabled && session_id.is_some()` 才可能许可；已有会话时不会重复创建。`ComputerUseState::begin_session` 自身不会自动打开总开关。
- 关闭总开关只暂停（保留 `session_id`、`active_apps` 和 `AllowOnce`）；结束会话由 `end_session()` 清空临时授权与活跃应用。host 应根据用户显式开关/会话 meta 调用 `set_enabled`/`end_session` 并推回权威快照。
- **host 是唯一持久化方**：host 应把 `state.persistent_grants()`（仅 `AlwaysAllow`/`AlwaysDeny`）和 `ComputerUseSettings` 存在自己的存储里，然后把权威快照用 `set_state` / `set_settings` 推回视图。`AllowOnce` 只在本会话有效，不要写入持久层。
- 不写 Windows 授权数据库、不修改系统设置、不注入键鼠；本 crate 不含任何 `unsafe` 代码（`#![forbid(unsafe_code)]`）。
- `request_grant(app_id)` 是 chip 中 `授权` 按钮的入口：host 可打开确认对话框或转到设置页；确认后更新共享状态并推回。`open_settings()` 用于跳转到 `ComputerUseSettingsView` 所在分区。
- `NoopComputerUseHost` 便于预览与测试。

## 嵌入示意

```rust,ignore
use std::sync::Arc;
use gpui::prelude::*;
use just_computer::{ComputerUseSettings, ComputerUseState};
use just_computer_ui::{ComposerComputerUseChip, ComputerUseHost, ComputerUseSettingsView};
use just_ui::theme::ThemeMode;

// 由宿主（例如 JA-12）持有共享状态与持久化。
let host: Arc<dyn ComputerUseHost> = Arc::new(MyHost);
let chip = cx.new(|_| {
    ComposerComputerUseChip::new(ComputerUseState::default())
        .with_theme(ThemeMode::Dark)
        .with_host(host.clone())
});
let settings_view = cx.new(|_| {
    ComputerUseSettingsView::new(ComputerUseState::default(), ComputerUseSettings::default())
        .with_theme(ThemeMode::Dark)
        .with_host(host.clone())
});
// 在 composer 工具栏嵌入 `chip`；在设置的「电脑操作」分类嵌入 `settings_view`。
```

注意：`cx.new` 需要 GPUI `App`/`Context`；视图本身不创建窗口、不启动应用，由现有壳层挂载。

## 单色主题与细微过渡（JA-22）

- **popover**：`ComposerComputerUseChip` 在打开时把 popover 用 GPUI one-shot `with_animation` 做 120ms opacity-only 淡入；打开/关闭状态变化递增 `transition_epoch` 并使动画 key 更新，重复设置同一 open 值不重播；关闭即时移除，不阻塞点击。
- **设置开关/授权决策**：`ComputerUseSettingsView` 的行为开关行按 `(row id, on)` 做 120ms 淡入，授权应用行按当前 decision slug 做 120ms 淡入，总开关行按 `transition_epoch` 做 180ms 淡入；总开关与授权决策变化推进 epoch。
- **reduce_motion**：两个视图构造 builder `with_reduce_motion(true)` 后，`reveal_spec` 返回 `None`，直接渲染终态、不挂动画元素；GPUI 全局 `App::reduce_motion` 同样自动生效。开关/授权/宿主回调逻辑不变，点击无延迟。
- **性能与验证**：仅用 GPUI 一次性帧调度（`with_max_fps(60)`），结束后停止，无新线程/常驻 ticker；新增 chip 与 settings 各 1 个单元测试验证初始/终态和 reduce_motion（共 12 个单元测试通过）。未在真实窗口做像素/帧率/人工动效验收。

## 默认值与安全不变量

- 总开关默认关闭（`ComputerUseState::default().enabled == false`）；关闭或没有活跃会话时 `just-computer` 的 `check_access` 永远返回 `Disabled`，即使存在 `AlwaysAllow`。
- `AllowOnce` 不跨会话；`AlwaysAllow`/`AlwaysDeny` 由 host 自存；`revoke` 回到 `Ask`。
- `allow_system_input` 默认 false；实时预览/操作动画默认 true。
- 空状态不显示虚构应用或授权。
- 主题模式默认 `ThemeMode::Dark`，颜色/间距/圆角/字号/图标全部来自 `just-ui` token。

## 测试

`cargo test --offline -p just-computer-ui` 当前 12 个单元测试：既有默认值/授权/会话/宿主回调/开关测试 10 个 + JA-22 popover/设置动效回归 2 个；未启动真实窗口，动效仅验证策略与编译，不伪造视觉或性能证据。
