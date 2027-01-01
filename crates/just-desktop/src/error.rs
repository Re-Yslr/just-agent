//! [`DesktopError`]：桌面服务的结构化错误。

use std::fmt;
use std::io;
use std::path::PathBuf;

/// 桌面服务错误。所有平台 API 都用它报告失败，不 panic。
#[derive(Debug)]
#[non_exhaustive]
pub enum DesktopError {
    /// 传入的窗口句柄为 0，或者 `IsWindow` 判定它不是有效窗口。
    InvalidWindow(isize),
    /// Win32 API 返回失败（`GetLastError` 的值）。
    Windows {
        /// 失败的 Win32 API 名称。
        api: &'static str,
        /// `GetLastError` 返回的 Win32 错误码。
        code: u32,
    },
    /// COM 调用返回失败 HRESULT。
    Com {
        /// 失败的 COM 函数名称。
        api: &'static str,
        /// 失败 HRESULT（负值）。
        hr: i32,
    },
    /// 任务栏覆盖图标能力不可用（旧系统、资源管理器未运行或 COM 组件不可用）。
    TaskbarUnavailable {
        /// 失败的调用名称。
        api: &'static str,
        /// 失败 HRESULT。
        hr: i32,
    },
    /// 声音播放 API 失败；合成音本身仍可用。
    SoundPlayback {
        /// 失败的 API 名称（当前为 `PlaySoundW`）。
        api: &'static str,
        /// `GetLastError` 返回的错误码。
        code: u32,
    },
    /// 系统通知通道不可用（隐藏窗口创建失败、`Shell_NotifyIconW` 失败或通知线程未响应）。
    NotificationUnavailable(String),
    /// 目标目录不存在。
    DirectoryNotFound(PathBuf),
    /// 目标路径存在但不是目录。
    NotADirectory(PathBuf),
    /// 访问或规范化目标目录失败（权限、I/O 等）。
    DirectoryIo {
        /// 出错的目录路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        source: io::Error,
    },
    /// 启动外部应用失败（可执行文件不存在、非可执行、权限不足等）。
    LaunchFailed {
        /// 尝试启动的可执行文件。
        executable: PathBuf,
        /// 底层 I/O 错误。
        source: io::Error,
    },
    /// 原生文件对话框返回错误（用户取消/关闭不视为错误）。
    FileDialog {
        /// `CommDlgExtendedError` 返回的错误码。
        code: u32,
        /// 错误码的中文说明。
        message: String,
    },
    /// 系统前台锁拒绝了聚焦请求（窗口已尽力恢复显示，但未能成为前台窗口）。
    ForegroundDenied(isize),
    /// 当前平台不支持该桌面服务（仅非 Windows 目标会返回）。
    PlatformUnsupported(&'static str),
}

impl fmt::Display for DesktopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidWindow(hwnd) => {
                write!(f, "无效的窗口句柄 {hwnd:#x}（窗口不存在或尚未创建）")
            }
            Self::Windows { api, code } => write!(f, "{api} 调用失败（Win32 错误码 {code}）"),
            Self::Com { api, hr } => write!(f, "{api} 调用失败（HRESULT 0x{:08X}）", *hr as u32),
            Self::TaskbarUnavailable { api, hr } => {
                write!(f, "任务栏提醒不可用：{api} 失败（HRESULT 0x{:08X}）", *hr as u32)
            }
            Self::SoundPlayback { api, code } => {
                write!(f, "播放通知音失败：{api} 返回错误码 {code}")
            }
            Self::NotificationUnavailable(message) => write!(f, "系统通知不可用：{message}"),
            Self::DirectoryNotFound(path) => write!(f, "目录不存在：{}", path.display()),
            Self::NotADirectory(path) => write!(f, "路径不是目录：{}", path.display()),
            Self::DirectoryIo { path, source } => {
                write!(f, "无法访问目录 {}：{source}", path.display())
            }
            Self::LaunchFailed { executable, source } => {
                write!(f, "无法启动应用 {}：{source}", executable.display())
            }
            Self::FileDialog { code, message } => {
                write!(f, "文件对话框失败（错误码 {code}）：{message}")
            }
            Self::ForegroundDenied(hwnd) => {
                write!(f, "系统前台锁拒绝了聚焦请求（窗口 {hwnd:#x} 已恢复显示但未能成为前台窗口）")
            }
            Self::PlatformUnsupported(what) => write!(f, "当前平台不支持 {what}"),
        }
    }
}

impl std::error::Error for DesktopError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::DirectoryIo { source, .. } | Self::LaunchFailed { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_variants_expose_source_and_chinese_display() {
        let err = DesktopError::DirectoryIo {
            path: PathBuf::from("C:/missing/dir"),
            source: io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
        };
        assert!(std::error::Error::source(&err).is_some());
        let text = err.to_string();
        assert!(text.contains("C:/missing/dir"));
        assert!(text.contains("PermissionDenied") || text.contains("denied"));

        let not_found = DesktopError::DirectoryNotFound(PathBuf::from("D:/nope"));
        assert!(not_found.to_string().contains("D:/nope"));
        assert!(std::error::Error::source(&not_found).is_none());
    }

    #[test]
    fn hresult_is_formatted_as_hex() {
        let err = DesktopError::TaskbarUnavailable { api: "SetOverlayIcon", hr: -0x7ff8_fffe };
        assert!(err.to_string().contains("0x80070002"));
    }
}
