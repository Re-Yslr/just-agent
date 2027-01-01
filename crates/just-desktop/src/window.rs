//! 窗口提醒与聚焦：`FlashWindowEx` 闪烁、`SetForegroundWindow` 聚焦。

use crate::error::DesktopError;

#[cfg(windows)]
pub(crate) fn validate_window(hwnd: isize) -> Result<(), DesktopError> {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;

    if hwnd == 0 {
        return Err(DesktopError::InvalidWindow(hwnd));
    }
    // SAFETY: `IsWindow` 接受任意句柄值，无效句柄返回 0，不会解引用该指针。
    if unsafe { IsWindow(hwnd as HWND) } == 0 {
        return Err(DesktopError::InvalidWindow(hwnd));
    }
    Ok(())
}

/// 让任务栏按钮闪烁提醒（`FlashWindowEx`）。
///
/// 标志为 `FLASHW_TRAY | FLASHW_TIMERNOFG`：闪烁任务栏按钮，并持续到窗口回到前台或被激活
/// （`flash_count` 作为 `uCount` 传给系统，至少为 1；窗口激活后系统自动停止闪烁）。
/// 句柄为 0 或不是有效窗口时返回 [`DesktopError::InvalidWindow`]。
///
/// 注意：`FlashWindowEx` 的返回值表示「调用前窗口是否处于活动状态」，并不表示成功与否；
/// 因此在 `IsWindow` 校验通过后，本函数把调用本身视为成功（不会因返回 0 而误报错误）。
pub fn flash_window(hwnd: isize, flash_count: u32) -> Result<(), DesktopError> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            FLASHW_TIMERNOFG, FLASHW_TRAY, FLASHWINFO, FlashWindowEx,
        };

        validate_window(hwnd)?;
        let info = FLASHWINFO {
            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
            hwnd: hwnd as HWND,
            dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
            uCount: flash_count.max(1),
            dwTimeout: 0,
        };
        // SAFETY: `info` 已按 FLASHWINFO 正确初始化，FlashWindowEx 只读取该结构；句柄已校验。
        unsafe {
            FlashWindowEx(&info);
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, flash_count);
        Err(DesktopError::PlatformUnsupported("flash_window（任务栏闪烁）"))
    }
}

/// 停止 [`flash_window`] 触发的闪烁（`FlashWindowEx` + `FLASHW_STOP`）。
///
/// 窗口回到前台时系统会自动停止闪烁；需要在未激活时手动停止（例如用户点击了「全部已读」）可调用本函数。
pub fn stop_flash_window(hwnd: isize) -> Result<(), DesktopError> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::WindowsAndMessaging::{FLASHW_STOP, FLASHWINFO, FlashWindowEx};

        validate_window(hwnd)?;
        let info = FLASHWINFO {
            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
            hwnd: hwnd as HWND,
            dwFlags: FLASHW_STOP,
            uCount: 0,
            dwTimeout: 0,
        };
        // SAFETY: `info` 已正确初始化；句柄已校验。
        unsafe {
            FlashWindowEx(&info);
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        Err(DesktopError::PlatformUnsupported("stop_flash_window（停止任务栏闪烁）"))
    }
}

/// 把 Just Agent 主窗口带到前台并聚焦（系统通知被点击后由 app 调用）。
///
/// 步骤：窗口最小化时先 `ShowWindow(SW_RESTORE)`；若已是前台窗口直接成功；否则 `SetForegroundWindow`；
/// 被系统前台锁拒绝时，用 `AttachThreadInput` 挂接当前线程与前台/目标窗口线程后重试 `BringWindowToTop` +
/// `SetForegroundWindow`，最后兜底 `SwitchToThisWindow`。
///
/// 前台锁是 Windows 的全局策略，任何纯 API 方案都可能被拒绝；此时返回
/// [`DesktopError::ForegroundDenied`]（窗口已恢复显示），调用方可提示用户手动点击任务栏按钮。
/// 本函数不调用 `AllowSetForegroundWindow`：它只在调用方进程本来就有前台权限时才有意义，
/// 对自身窗口无需也无法使用。
pub fn focus_window(hwnd: isize) -> Result<(), DesktopError> {
    #[cfg(windows)]
    {
        use std::ptr;
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, SW_RESTORE,
            SetForegroundWindow, ShowWindow, SwitchToThisWindow,
        };

        validate_window(hwnd)?;
        let window = hwnd as HWND;
        // SAFETY: 句柄已经过 IsWindow 校验；这里只操作该窗口与其线程的输入队列。
        unsafe {
            if IsIconic(window) != 0 {
                ShowWindow(window, SW_RESTORE);
            }
            if GetForegroundWindow() == window {
                return Ok(());
            }
            if SetForegroundWindow(window) != 0 {
                return Ok(());
            }

            let foreground = GetForegroundWindow();
            let current_thread = GetCurrentThreadId();
            let target_thread = GetWindowThreadProcessId(window, ptr::null_mut());
            let foreground_thread =
                if foreground.is_null() { 0 } else { GetWindowThreadProcessId(foreground, ptr::null_mut()) };
            let mut attached = [0_u32; 2];
            let mut attached_len = 0_usize;
            for other in [foreground_thread, target_thread] {
                if other != 0
                    && other != current_thread
                    && !attached[..attached_len].contains(&other)
                    && AttachThreadInput(current_thread, other, 1) != 0
                {
                    attached[attached_len] = other;
                    attached_len += 1;
                }
            }
            BringWindowToTop(window);
            let brought = SetForegroundWindow(window) != 0;
            for other in &attached[..attached_len] {
                AttachThreadInput(current_thread, *other, 0);
            }
            if brought || GetForegroundWindow() == window {
                return Ok(());
            }
            // 最后兜底：SwitchToThisWindow 未文档化但所有受支持的 Windows 都导出，强制切到该窗口。
            SwitchToThisWindow(window, 1);
            if GetForegroundWindow() == window { Ok(()) } else { Err(DesktopError::ForegroundDenied(hwnd)) }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        Err(DesktopError::PlatformUnsupported("focus_window（前台聚焦）"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_and_invalid_handles_are_rejected_without_touching_a_window() {
        // 0 与一个几乎不可能存在的假句柄：必须在任何 Win32 调用前/IsWindow 校验时返回错误，不弹窗、不闪烁。
        for hwnd in [0_isize, 0x7fff_ffff] {
            assert!(matches!(flash_window(hwnd, 3), Err(DesktopError::InvalidWindow(h)) if h == hwnd));
            assert!(matches!(stop_flash_window(hwnd), Err(DesktopError::InvalidWindow(h)) if h == hwnd));
            assert!(matches!(focus_window(hwnd), Err(DesktopError::InvalidWindow(h)) if h == hwnd));
        }
    }
}
