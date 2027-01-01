//! 系统托盘图标与右键菜单（Win32 Shell_NotifyIconW）。
//!
//! 托盘独立运行在专用消息线程中，不阻塞 GPUI 窗口线程；右键菜单提供「打开」「退出」：
//! 「打开」恢复并前置主窗口；「退出」置位强制退出标记后向主窗口投递 WM_CLOSE，
//! 由宿主的关闭拦截回调放行并结束进程。隐藏/恢复窗口由宿主在窗口关闭回调中调用。

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BringWindowToTop, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, IsIconic, LoadCursorW,
    LoadIconW, LoadImageW, PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW,
    SetForegroundWindow, ShowWindow, TrackPopupMenu, TranslateMessage, IDC_ARROW, IDI_APPLICATION,
    IMAGE_ICON, LR_DEFAULTCOLOR, MF_SEPARATOR, MF_STRING, MSG, SM_CXICON, SM_CXSMICON, SM_CYICON,
    SM_CYSMICON, SW_HIDE, SW_RESTORE, SW_SHOW, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP,
    WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
    WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};

const TRAY_CALLBACK_MESSAGE: u32 = WM_APP + 1;
const TRAY_ICON_ID: u32 = 1;
const MENU_ID_OPEN: u32 = 0x1001;
const MENU_ID_EXIT: u32 = 0x1002;
const TRAY_CLASS_NAME: &str = "JustAgentTrayWindow";
const TRAY_TIP: &str = "Just Agent";
const MENU_LABEL_OPEN: &str = "打开";
const MENU_LABEL_EXIT: &str = "退出";

struct TrayContext {
    main_window: HWND,
    force_exit: Arc<AtomicBool>,
    taskbar_created_message: u32,
}

thread_local! {
    static TRAY_CONTEXT: RefCell<Option<TrayContext>> = const { RefCell::new(None) };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn notify_data(hwnd: HWND, icon: *mut c_void) -> NOTIFYICONDATAW {
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = TRAY_ICON_ID;
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = TRAY_CALLBACK_MESSAGE;
    data.hIcon = icon;
    for (slot, unit) in data.szTip.iter_mut().zip(TRAY_TIP.encode_utf16()) {
        *slot = unit;
    }
    data
}

/// 加载 Just 应用图标（exe 资源 id 1）；资源缺失时回退系统默认图标。
#[allow(clippy::manual_dangling_ptr)]
fn load_app_icon(small: bool) -> *mut c_void {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(ptr::null());
        let (cx, cy) = if small {
            (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON))
        } else {
            (GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON))
        };
        let icon = LoadImageW(instance, 1 as *const u16, IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR);
        if icon.is_null() {
            LoadIconW(ptr::null_mut(), IDI_APPLICATION)
        } else {
            icon
        }
    }
}

/// 向托盘区域注册图标；失败返回 false。
fn add_tray_icon(hwnd: HWND) -> bool {
    let icon = load_app_icon(true);
    let data = notify_data(hwnd, icon);
    unsafe { Shell_NotifyIconW(NIM_ADD, &data) != 0 }
}

fn remove_tray_icon(hwnd: HWND) {
    let data = notify_data(hwnd, ptr::null_mut());
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

fn with_context<R>(default: R, f: impl FnOnce(&TrayContext) -> R) -> R {
    TRAY_CONTEXT.with(|cell| {
        let borrow = cell.borrow();
        match borrow.as_ref() {
            Some(context) => f(context),
            None => default,
        }
    })
}

fn post_close_to_main(main_window: HWND) {
    unsafe {
        let _ = PostMessageW(main_window, windows_sys::Win32::UI::WindowsAndMessaging::WM_CLOSE, 0, 0);
    }
}

fn show_tray_menu(hwnd: HWND) {
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    let open_label = wide(MENU_LABEL_OPEN);
    let exit_label = wide(MENU_LABEL_EXIT);
    unsafe {
        let _ = AppendMenuW(menu, MF_STRING, MENU_ID_OPEN as usize, open_label.as_ptr());
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_ID_EXIT as usize, exit_label.as_ptr());
        let mut point = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut point);
        // 必须先置前景，否则点击菜单外部时右键菜单不会消失。
        let _ = SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            point.x,
            point.y,
            0,
            hwnd,
            ptr::null(),
        );
        let _ = PostMessageW(hwnd, WM_NULL, 0, 0);
        let _ = DestroyMenu(menu);
        match command as u32 {
            MENU_ID_OPEN => {
                let main = with_context(ptr::null_mut(), |context| context.main_window);
                if !main.is_null() {
                    show_main_window(main as isize);
                }
            }
            MENU_ID_EXIT => {
                let main = with_context(ptr::null_mut(), |context| {
                    context.force_exit.store(true, Ordering::SeqCst);
                    context.main_window
                });
                if !main.is_null() {
                    post_close_to_main(main);
                }
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn tray_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_created = with_context(0, |context| context.taskbar_created_message);
    if taskbar_created != 0 && message == taskbar_created {
        // 资源管理器重启后重新注册图标。
        let _ = add_tray_icon(hwnd);
        return 0;
    }
    match message {
        TRAY_CALLBACK_MESSAGE => {
            let event = (lparam & 0xFFFF) as u32;
            match event {
                WM_RBUTTONUP | WM_CONTEXTMENU => show_tray_menu(hwnd),
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    let main = with_context(ptr::null_mut(), |context| context.main_window);
                    if !main.is_null() {
                        show_main_window(main as isize);
                    }
                }
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            remove_tray_icon(hwnd);
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// 恢复并前置主窗口（托盘「打开」与左侧单击共用）。
pub fn show_main_window(main_window: isize) {
    let hwnd = main_window as HWND;
    if hwnd.is_null() {
        return;
    }
    unsafe {
        if IsIconic(hwnd) != 0 {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }
}

/// 隐藏主窗口到托盘（不销毁窗口，进程与 GPUI 事件循环继续运行）。
pub fn hide_main_window(main_window: isize) {
    let hwnd = main_window as HWND;
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

/// 启动托盘线程：注册托盘图标并运行独立消息循环。错误仅记录到 stderr，不阻止主窗口运行。
pub fn start_tray(main_window: isize, force_exit: Arc<AtomicBool>) -> Result<(), String> {
    if main_window == 0 {
        return Err("主窗口句柄为空，无法启动托盘".to_owned());
    }
    std::thread::Builder::new()
        .name("just-agent-tray".to_owned())
        .spawn(move || {
            if let Err(error) = run_tray_loop(main_window, force_exit) {
                eprintln!("Just Agent 托盘启动失败：{error}");
            }
        })
        .map(|_| ())
        .map_err(|error| format!("无法创建托盘线程：{error}"))
}

fn run_tray_loop(main_window: isize, force_exit: Arc<AtomicBool>) -> Result<(), String> {
    let taskbar_created_message = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
    TRAY_CONTEXT.with(|cell| {
        *cell.borrow_mut() =
            Some(TrayContext { main_window: main_window as HWND, force_exit, taskbar_created_message });
    });
    let class_name = wide(TRAY_CLASS_NAME);
    let title = wide(TRAY_TIP);
    let instance: HINSTANCE = unsafe { GetModuleHandleW(ptr::null()) };
    let class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(tray_window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: load_app_icon(false),
        hCursor: unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW) },
        hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: load_app_icon(true),
    };
    let atom = unsafe { RegisterClassExW(&class) };
    if atom == 0 {
        return Err("注册托盘窗口类失败".to_owned());
    }
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        )
    };
    if hwnd.is_null() {
        return Err("创建托盘消息窗口失败".to_owned());
    }
    if !add_tray_icon(hwnd) {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return Err("Shell_NotifyIconW 注册托盘图标失败".to_owned());
    }
    let mut message: MSG = unsafe { std::mem::zeroed() };
    loop {
        let result = unsafe { GetMessageW(&mut message, ptr::null_mut(), 0, 0) };
        if result <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    TRAY_CONTEXT.with(|cell| {
        *cell.borrow_mut() = None;
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_menu_uses_required_open_and_exit_labels() {
        assert_eq!(MENU_LABEL_OPEN, "打开");
        assert_eq!(MENU_LABEL_EXIT, "退出");
        assert_ne!(MENU_ID_OPEN, MENU_ID_EXIT);
    }

    #[test]
    fn empty_window_handle_is_rejected_without_spawning() {
        assert!(start_tray(0, Arc::new(AtomicBool::new(false))).is_err());
    }
}
