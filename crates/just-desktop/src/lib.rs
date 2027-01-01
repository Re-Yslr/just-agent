//! Just Agent 的 Windows 桌面服务（JA-26）。
//!
//! 本 crate 是“桌面提醒 / 原生桌面能力”的唯一来源，供 `just-app`（JA-31 接线）调用，
//! 不依赖 GPUI，也不持有任何全局 UI 状态：
//!
//! * **通知偏好模型**（[`NotificationPreferences`] / [`DesktopEvent`] / [`SoundTrigger`]）：四类事件
//!   （完成、失败、授权、提问）的启用开关与音效、全局音量、系统通知 / 任务栏徽标 / 闪烁开关、提醒时机。
//!   默认值跟随用户当前 DSH 设置：全部启用、Always、音量 1.0、完成 `Alert` / 失败 `Fault` / 授权与提问 `Bell`。
//! * **内置合成音**（[`synth_wav`] / [`play_sound`]）：纯 Rust 合成 16-bit PCM 单声道 44.1 kHz WAV（Alert / Bell /
//!   Chime / Fault），Windows 上用 `PlaySoundW(SND_MEMORY | SND_ASYNC | SND_NODEFAULT)` 异步播放。
//! * **系统通知与任务栏提醒**（[`notify_system`] / [`take_activated_session`] / [`dismiss_notifications`] /
//!   [`shutdown_notifications`] / [`set_taskbar_badge`] / [`clear_taskbar_badge`] / [`flash_window`] /
//!   [`focus_window`]）：托盘气球通知（`Shell_NotifyIconW`，隐藏消息窗口在 crate 自己的线程上收发消息）、
//!   点击回调写入线程安全队列、`ITaskbarList3::SetOverlayIcon` 未读角标、`FlashWindowEx` 闪烁、前台聚焦。
//! * **在应用中打开**（[`discover_open_with_apps`] / [`open_in_app`] / [`OpenWithApp`]）：按真实已安装的
//!   可执行文件发现资源管理器、VS Code、Cursor、Notepad++、Sublime Text、Zed，用 `Command::new(exe).args(..).arg(dir)`
//!   打开**会话所属工作区目录**，不做 shell 字符串拼接。
//! * **原生文件选择器**（[`pick_files`]）：`GetOpenFileNameW`，支持多选与任意文件；用户取消返回 `Ok(vec![])`。
//!
//! 所有需要窗口句柄的 API 都由调用方传入原始 `HWND`（`isize`），本 crate 不创建 GPUI 窗口。
//! 非 Windows 目标上，纯逻辑（偏好、合成 WAV、选择结果解析、应用发现、打开目录）仍可编译并测试，
//! 平台相关调用返回 [`DesktopError::PlatformUnsupported`]。
//!
//! 详细 API、线程模型、FFI 使用面与已知限制见 `crates/just-desktop/README.md`。

// 本 crate 的 Win32 FFI 面很窄（见 README「FFI 使用面」）；显式允许 unsafe 而不是继承 workspace 的 forbid。
#![allow(unsafe_code)]
#![deny(missing_docs)]
#![deny(unsafe_op_in_unsafe_fn)]

mod error;
mod launcher;
mod notify;
mod picker;
mod preferences;
mod sound;
mod taskbar;
mod window;

pub use error::DesktopError;
pub use launcher::{OpenWithApp, discover_open_with_apps, discover_open_with_apps_in, open_in_app};
pub use notify::{dismiss_notifications, notify_system, shutdown_notifications, take_activated_session};
pub use picker::pick_files;
pub use preferences::{AppAlertState, DesktopEvent, EventPreference, NotificationPreferences, SoundTrigger};
pub use sound::{BITS_PER_SAMPLE, CHANNELS, SAMPLE_RATE, SoundKind, normalize_volume, play_sound, synth_wav};
pub use taskbar::{clear_taskbar_badge, set_taskbar_badge};
pub use window::{flash_window, focus_window, stop_flash_window};
