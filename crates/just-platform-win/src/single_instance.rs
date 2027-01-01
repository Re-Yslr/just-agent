//! 单实例互斥体与已有窗口激活。
//!
//! 第一个启动的实例持有命名互斥体；后续实例检测到互斥体已存在后，查找主窗口并请求前置。

use std::ptr;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;

use crate::tray::show_main_window;

const SINGLE_INSTANCE_MUTEX: &str = "Local\\JustAgentSingleInstance";
const MAIN_WINDOW_CLASS: &str = "Zed::Window";
const MAIN_WINDOW_TITLE: &str = "Just Agent";

/// 单实例获取结果。
pub enum SingleInstanceOutcome {
    /// 当前进程是唯一实例；守卫存活期间保持互斥体。
    Primary(SingleInstanceGuard),
    /// 已有实例在运行。
    AlreadyRunning,
}

/// 主实例互斥体句柄守卫；`Drop` 时关闭句柄。
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// 获取应用级单实例互斥体。
pub fn acquire_single_instance() -> SingleInstanceOutcome {
    acquire_named(SINGLE_INSTANCE_MUTEX)
}

fn acquire_named(name: &str) -> SingleInstanceOutcome {
    let wide = wide(name);
    let handle = unsafe { CreateMutexW(ptr::null(), 0, wide.as_ptr()) };
    if handle.is_null() {
        return SingleInstanceOutcome::AlreadyRunning;
    }
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_exists {
        unsafe {
            let _ = CloseHandle(handle);
        }
        SingleInstanceOutcome::AlreadyRunning
    } else {
        SingleInstanceOutcome::Primary(SingleInstanceGuard { handle })
    }
}

/// 查找并激活已运行的主窗口；在 `wait_ms` 内轮询以处理启动竞态。
pub fn focus_existing_window(wait_ms: u64) -> bool {
    let class = wide(MAIN_WINDOW_CLASS);
    let title = wide(MAIN_WINDOW_TITLE);
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    loop {
        let hwnd = unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) };
        if !hwnd.is_null() {
            show_main_window(hwnd as isize);
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT_NAME: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn second_acquire_reports_already_running() {
        let name = format!(
            "Local\\JustAgentSingleInstanceTest-{}-{}",
            std::process::id(),
            NEXT_NAME.fetch_add(1, Ordering::SeqCst)
        );
        let first = acquire_named(&name);
        assert!(matches!(first, SingleInstanceOutcome::Primary(_)));
        assert!(matches!(acquire_named(&name), SingleInstanceOutcome::AlreadyRunning));
        drop(first);
        assert!(matches!(acquire_named(&name), SingleInstanceOutcome::Primary(_)));
    }
}
