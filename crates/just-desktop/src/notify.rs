//! 原生 Windows 系统通知（托盘气球）、点击回调队列与清理接口。
//!
//! # 线程模型
//!
//! 第一次调用 [`notify_system`] 时会惰性启动一个名为 `just-desktop-notify` 的后台线程：该线程注册隐藏窗口类、
//! 创建一个不可见的顶层窗口（只用于接收 Shell 回调）并运行自己的 `GetMessageW` 消息循环。
//! 调用方可以在任意线程调用本模块的函数；`Shell_NotifyIconW` 始终在通知线程上执行，
//! 通知点击（`NIN_BALLOONUSERCLICK`）也由通知线程的消息循环分发，再把对应 `session_id` 写入线程安全队列，
//! 供 [`take_activated_session`] 轮询。因此本模块**不依赖** GPUI 的消息循环，主线程不在界面循环时也能收到点击。

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use crate::error::DesktopError;
use crate::preferences::DesktopEvent;

/// 全局「已点击、待处理」的会话 ID 队列（先进先出，线程安全）。
fn activated_queue() -> &'static Mutex<VecDeque<String>> {
    static QUEUE: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// 取走一个「用户点击了系统通知」对应的会话 ID；队列为空时返回 `None`。
///
/// 供 app 轮询（例如 GPUI 定时器或每次唤醒时）调用：拿到 `Some(session_id)` 后调用
/// [`crate::focus_window`] 聚焦窗口并切到该会话。可在任意线程调用；同一会话被多次点击入队时按点击顺序返回。
pub fn take_activated_session() -> Option<String> {
    activated_queue().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).pop_front()
}

/// 气球被点击时，把挂起通知的会话 ID 移入已激活队列。返回是否确实入队。
///
/// 这就是 `NIN_BALLOONUSERCLICK` 回调的处理逻辑；抽成纯函数后，单元测试无需真实点击或用例窗口即可验证队列语义。
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn move_pending_to_activated(pending: &Mutex<Option<String>>, activated: &Mutex<VecDeque<String>>) -> bool {
    let session = pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
    match session {
        Some(session) => {
            activated.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push_back(session);
            true
        }
        None => false,
    }
}

/// 把 `src` 截断到最多 `max_units` 个 UTF-16 码元（不拆分代理对），返回编码结果。
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn truncate_utf16(src: &str, max_units: usize) -> Vec<u16> {
    let mut out = Vec::new();
    let mut buf = [0_u16; 2];
    for ch in src.chars() {
        let encoded = ch.encode_utf16(&mut buf);
        if out.len() + encoded.len() > max_units {
            break;
        }
        out.extend_from_slice(encoded);
    }
    out
}

/// 把 `src` 以 UTF-16 NUL 结尾写入定长缓冲区：最多写 `dest.len() - 1` 个码元，末尾补 0；目标为空则什么也不做。
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn copy_utf16_z(dest: &mut [u16], src: &str) {
    if dest.is_empty() {
        return;
    }
    let encoded = truncate_utf16(src, dest.len() - 1);
    dest[..encoded.len()].copy_from_slice(&encoded);
    dest[encoded.len()] = 0;
}

/// 发送一条原生 Windows 系统通知（托盘气球，`Shell_NotifyIconW` + `NIF_INFO`）。
///
/// * `session_id` 与这条通知绑定：用户点击通知后它会被写入队列，由 [`take_activated_session`] 取走。
///   `title` 超过 63 个 UTF-16 码元、`body` 超过 255 个码元时自动截断（不拆分代理对）。
/// * `event` 决定通知图标：`TurnFailed` 用 `NIIF_ERROR`，其余用 `NIIF_INFO`；始终带 `NIIF_NOSOUND`
///   （声音由本 crate 的 [`crate::play_sound`] 负责，避免系统叠加默认提示音）。
/// * 是否发送（以及是否播放声音）由调用方根据 `NotificationPreferences::should_alert` 等决定；本函数只负责发送。
/// * 首次调用会惰性启动 `just-desktop-notify` 后台线程（隐藏窗口 + 消息循环）；可以在任意线程调用，
///   在 `Shell_NotifyIconW` 返回之前阻塞（最多等待 3 秒），失败返回结构化错误，不 panic。
/// * 托盘图标用 `NIF_STATE | NIS_HIDDEN` 隐藏，只显示通知气球（Windows 10/11 的可见性行为见 README「已知限制」）。
/// * 同一时刻只跟踪最近一条成功发送的通知；新通知会替换旧的挂起会话。
pub fn notify_system(
    title: &str,
    body: &str,
    session_id: &str,
    event: DesktopEvent,
) -> Result<(), DesktopError> {
    #[cfg(windows)]
    {
        platform::notify(title, body, session_id, event)
    }
    #[cfg(not(windows))]
    {
        let _ = (title, body, session_id, event);
        Err(DesktopError::PlatformUnsupported("notify_system（系统通知）"))
    }
}

/// 清除当前通知气球与挂起的会话（用户已读/切到该会话后可调用）。
///
/// 通过通知线程执行 `NIM_MODIFY`（空 `szInfo`），并清空挂起会话，使之后到达的点击不会激活旧会话。
/// 尚未发送过通知时是幂等的 `Ok(())`。不影响 [`take_activated_session`] 里已经入队的会话。
pub fn dismiss_notifications() -> Result<(), DesktopError> {
    #[cfg(windows)]
    {
        platform::dismiss()
    }
    #[cfg(not(windows))]
    {
        Err(DesktopError::PlatformUnsupported("dismiss_notifications（清除系统通知）"))
    }
}

/// 关闭通知线程并移除托盘图标（进程退出前调用；之后再次 [`notify_system`] 会重新启动通知线程）。
///
/// 移除托盘图标、清空气球并清空挂起会话；已入队的点击会话 ([`take_activated_session`]) 不受影响。
/// 重复调用是幂等的 `Ok(())`；最多等待通知线程清理完成（`join`）。
pub fn shutdown_notifications() -> Result<(), DesktopError> {
    #[cfg(windows)]
    {
        platform::shutdown()
    }
    #[cfg(not(windows))]
    {
        Err(DesktopError::PlatformUnsupported("shutdown_notifications（关闭通知线程）"))
    }
}

#[cfg(test)]
fn push_activated_session_for_test(session_id: &str) {
    activated_queue()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push_back(session_id.to_owned());
}

#[cfg(windows)]
mod platform {
    use std::collections::VecDeque;
    use std::mem::size_of;
    use std::ptr;
    use std::sync::mpsc;
    use std::sync::{Mutex, OnceLock};
    use std::thread;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{
        ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_STATE, NIF_TIP, NIIF_ERROR, NIIF_INFO, NIIF_NOSOUND, NIM_ADD,
        NIM_DELETE, NIM_MODIFY, NIN_BALLOONUSERCLICK, NIS_HIDDEN, NOTIFY_ICON_INFOTIP_FLAGS, NOTIFYICONDATAW,
        Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, IDI_APPLICATION,
        LoadIconW, MSG, PostThreadMessageW, RegisterClassW, TranslateMessage, UnregisterClassW, WM_APP,
        WM_QUIT, WNDCLASSW, WS_OVERLAPPED,
    };

    use super::{activated_queue, copy_utf16_z, move_pending_to_activated};
    use crate::error::DesktopError;
    use crate::preferences::DesktopEvent;

    /// 托盘图标 ID。
    const TRAY_ICON_ID: u32 = 1;
    /// Shell 托盘回调消息（`lParam` 为 `NIN_*` 事件码；未调用 `NIM_SETVERSION`，使用 v0 回调语义）。
    const WM_APP_TRAY: u32 = WM_APP + 1;
    /// 通知线程的唤醒消息（通过 `PostThreadMessageW` 投递）。
    const WM_APP_WAKE: u32 = WM_APP + 2;
    /// 等待通知线程确认的超时。
    const ACK_TIMEOUT: Duration = Duration::from_secs(3);
    /// 隐藏托盘图标（`NIF_STATE | NIS_HIDDEN`）：避免给用户留下常驻托盘图标；实际气球可见性见 README「已知限制」。
    const HIDE_TRAY_ICON: bool = true;

    enum Command {
        Notify {
            title: String,
            body: String,
            session_id: String,
            event: DesktopEvent,
            done: mpsc::SyncSender<Result<(), DesktopError>>,
        },
        Dismiss {
            done: mpsc::SyncSender<Result<(), DesktopError>>,
        },
        Shutdown,
    }

    fn command_queue() -> &'static Mutex<VecDeque<Command>> {
        static QUEUE: OnceLock<Mutex<VecDeque<Command>>> = OnceLock::new();
        QUEUE.get_or_init(|| Mutex::new(VecDeque::new()))
    }

    fn push_command(command: Command) {
        command_queue().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push_back(command);
    }

    fn pop_command() -> Option<Command> {
        command_queue().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).pop_front()
    }

    fn pop_back_command() {
        let _ = command_queue().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).pop_back();
    }

    struct Notifier {
        thread_id: u32,
        thread: thread::JoinHandle<()>,
    }

    /// 通知线程槽位。所有入口（notify / dismiss / shutdown）都在持有这把锁时入队并投递唤醒消息，
    /// 因此命令顺序与线程生命周期保持一致。工作线程从不获取这把锁。
    fn notifier_slot() -> &'static Mutex<Option<Notifier>> {
        static SLOT: OnceLock<Mutex<Option<Notifier>>> = OnceLock::new();
        SLOT.get_or_init(|| Mutex::new(None))
    }

    /// 当前挂起通知对应的会话 ID（只由通知线程与点击回调/清空路径读写）。
    fn pending_session() -> &'static Mutex<Option<String>> {
        static PENDING: Mutex<Option<String>> = Mutex::new(None);
        &PENDING
    }

    fn clear_pending_session() {
        let _ = pending_session().lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
    }

    fn ensure_notifier(slot: &mut Option<Notifier>) -> Result<(), DesktopError> {
        if slot.is_none() {
            *slot = Some(spawn_notifier().map_err(DesktopError::NotificationUnavailable)?);
        }
        Ok(())
    }

    fn post_wake(thread_id: u32) -> bool {
        // SAFETY: 只向本模块创建的通知线程投递一条自定义线程消息 `WM_APP_WAKE`。
        unsafe { PostThreadMessageW(thread_id, WM_APP_WAKE, 0, 0) != 0 }
    }

    pub(super) fn notify(
        title: &str,
        body: &str,
        session_id: &str,
        event: DesktopEvent,
    ) -> Result<(), DesktopError> {
        let mut slot = notifier_slot().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        ensure_notifier(&mut slot)?;
        let thread_id = slot.as_ref().map_or(0, |notifier| notifier.thread_id);
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        push_command(Command::Notify {
            title: title.to_owned(),
            body: body.to_owned(),
            session_id: session_id.to_owned(),
            event,
            done: done_tx,
        });
        if !post_wake(thread_id) {
            // SAFETY: GetLastError 紧跟在失败的 PostThreadMessageW 之后。
            let code = unsafe { GetLastError() };
            // 持有 notifier_slot 锁期间只有 notify / dismiss / shutdown 能入队，刚推入的命令仍在队尾。
            pop_back_command();
            if let Some(broken) = slot.take() {
                // 唤醒失败说明线程大概率已退出或失效：不 join（避免卡死调用方），补发 WM_QUIT 并丢弃句柄。
                // SAFETY: 向同一线程 ID 投递退出消息；即使线程已退出也只是返回失败。
                let _ = unsafe { PostThreadMessageW(broken.thread_id, WM_QUIT, 0, 0) };
                drop(broken.thread);
            }
            return Err(DesktopError::Windows { api: "PostThreadMessageW", code });
        }
        match done_rx.recv_timeout(ACK_TIMEOUT) {
            Ok(result) => result,
            Err(_) => Err(DesktopError::NotificationUnavailable("通知线程未在 3 秒内响应".to_owned())),
        }
    }

    pub(super) fn dismiss() -> Result<(), DesktopError> {
        let slot = notifier_slot().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(notifier) = slot.as_ref() else {
            clear_pending_session();
            return Ok(());
        };
        let thread_id = notifier.thread_id;
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        push_command(Command::Dismiss { done: done_tx });
        if !post_wake(thread_id) {
            // SAFETY: GetLastError 紧跟在失败的 PostThreadMessageW 之后。
            let code = unsafe { GetLastError() };
            pop_back_command();
            return Err(DesktopError::Windows { api: "PostThreadMessageW", code });
        }
        match done_rx.recv_timeout(ACK_TIMEOUT) {
            Ok(result) => result,
            Err(_) => Err(DesktopError::NotificationUnavailable("通知线程未在 3 秒内响应".to_owned())),
        }
    }

    pub(super) fn shutdown() -> Result<(), DesktopError> {
        let mut slot = notifier_slot().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(notifier) = slot.take() else {
            return Ok(());
        };
        push_command(Command::Shutdown);
        let mut error = None;
        if !post_wake(notifier.thread_id) {
            // SAFETY: GetLastError 紧跟在失败的 PostThreadMessageW 之后。
            let code = unsafe { GetLastError() };
            pop_back_command();
            // 线程消息唤醒失败时退而投递 WM_QUIT：消息循环退出并执行清理，但不会再处理命令队列。
            // SAFETY: 向同一通知线程 ID 投递退出消息；失败只说明线程已退出。
            if unsafe { PostThreadMessageW(notifier.thread_id, WM_QUIT, 0, 0) } == 0 {
                error = Some(code);
            }
        }
        let _ = notifier.thread.join();
        match error {
            Some(code) => Err(DesktopError::Windows { api: "PostThreadMessageW", code }),
            None => Ok(()),
        }
    }

    fn class_name() -> &'static [u16] {
        static NAME: OnceLock<Vec<u16>> = OnceLock::new();
        NAME.get_or_init(|| "JustAgentDesktopNotifyV1\0".encode_utf16().collect())
    }

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, _wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if msg == WM_APP_TRAY {
            let notification = (lparam as u32) & 0xFFFF;
            if notification == NIN_BALLOONUSERCLICK {
                let _ = move_pending_to_activated(pending_session(), activated_queue());
            }
            return 0;
        }
        // SAFETY: 未处理的消息交回系统默认窗口过程；参数由消息循环原样传入。
        unsafe { DefWindowProcW(hwnd, msg, _wparam, lparam) }
    }

    fn create_notify_window() -> Result<HWND, String> {
        // SAFETY: GetModuleHandleW(NULL) 返回当前进程模块句柄（无需释放）。
        let hinstance = unsafe { GetModuleHandleW(ptr::null()) };
        let class = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            lpszClassName: class_name().as_ptr(),
            ..WNDCLASSW::default()
        };
        // SAFETY: class 已初始化；类名字符串为 'static 缓冲，在窗口类注销前始终有效。
        let atom = unsafe { RegisterClassW(&class) };
        if atom == 0 {
            // SAFETY: GetLastError 紧跟在失败的 RegisterClassW 之后。
            let code = unsafe { GetLastError() };
            if code != ERROR_CLASS_ALREADY_EXISTS {
                return Err(format!("RegisterClassW 失败（错误码 {code}）"));
            }
        }
        let window_title: Vec<u16> = "Just Agent 通知窗口\0".encode_utf16().collect();
        // SAFETY: 类名已注册；创建的是不可见的普通顶层窗口（WS_OVERLAPPED 且从不 ShowWindow），
        // 只用于接收 Shell 的托盘回调消息。
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name().as_ptr(),
                window_title.as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                hinstance,
                ptr::null(),
            )
        };
        if hwnd.is_null() {
            // SAFETY: GetLastError 紧跟在失败的 CreateWindowExW 之后。
            let code = unsafe { GetLastError() };
            return Err(format!("CreateWindowExW 失败（错误码 {code}）"));
        }
        Ok(hwnd)
    }

    fn spawn_notifier() -> Result<Notifier, String> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);
        let thread = thread::Builder::new()
            .name("just-desktop-notify".to_owned())
            .spawn(move || match create_notify_window() {
                Ok(hwnd) => {
                    // SAFETY: GetCurrentThreadId 只读取当前线程 ID。
                    let thread_id = unsafe { GetCurrentThreadId() };
                    let _ = ready_tx.send(Ok(thread_id));
                    run_message_loop(hwnd);
                }
                Err(message) => {
                    let _ = ready_tx.send(Err(message));
                }
            })
            .map_err(|error| format!("无法启动通知线程：{error}"))?;
        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Notifier { thread_id, thread }),
            Ok(Err(message)) => Err(message),
            Err(_) => Err("通知线程在初始化时异常退出".to_owned()),
        }
    }

    struct WorkerState {
        icon_added: bool,
    }

    fn run_message_loop(hwnd: HWND) {
        let mut state = WorkerState { icon_added: false };
        let mut msg = MSG::default();
        loop {
            // SAFETY: msg 是可写的 MSG；GetMessageW 在当前通知线程取消息（hwnd 为 NULL = 全部窗口/线程消息）。
            let ret = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
            if ret <= 0 {
                // 0 = WM_QUIT；-1 = 错误。两种情况都退出循环并清理。
                break;
            }
            if msg.message == WM_APP_WAKE {
                if process_commands(hwnd, &mut state) {
                    break;
                }
                continue;
            }
            // SAFETY: msg 由 GetMessageW 填充；TranslateMessage/DispatchMessageW 只读取它。
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        remove_tray_icon(hwnd, &mut state);
        // SAFETY: hwnd 由本线程创建；注销本模块注册的窗口类（类名为 'static 缓冲）。
        unsafe {
            DestroyWindow(hwnd);
            let hinstance = GetModuleHandleW(ptr::null());
            UnregisterClassW(class_name().as_ptr(), hinstance);
        }
    }

    /// 处理命令队列；返回 `true` 表示收到 Shutdown，应退出消息循环。
    fn process_commands(hwnd: HWND, state: &mut WorkerState) -> bool {
        loop {
            let Some(command) = pop_command() else {
                break;
            };
            match command {
                Command::Notify { title, body, session_id, event, done } => {
                    let result = show_balloon(hwnd, state, &title, &body, event);
                    if result.is_ok() {
                        *pending_session().lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
                            Some(session_id);
                    }
                    let _ = done.send(result);
                }
                Command::Dismiss { done } => {
                    let result = clear_balloon(hwnd, state);
                    clear_pending_session();
                    let _ = done.send(result);
                }
                Command::Shutdown => {
                    let _ = clear_balloon(hwnd, state);
                    remove_tray_icon(hwnd, state);
                    clear_pending_session();
                    return true;
                }
            }
        }
        false
    }

    fn add_tray_icon(hwnd: HWND, state: &mut WorkerState) -> Result<(), DesktopError> {
        // SAFETY: LoadIconW 加载系统共享图标 IDI_APPLICATION，不需要 DestroyIcon。
        let icon = unsafe { LoadIconW(ptr::null_mut(), IDI_APPLICATION) };
        if icon.is_null() {
            // SAFETY: GetLastError 紧跟在失败的 LoadIconW 之后。
            let code = unsafe { GetLastError() };
            return Err(DesktopError::Windows { api: "LoadIconW", code });
        }
        let hidden_flags = if HIDE_TRAY_ICON { NIF_STATE } else { 0 };
        let hidden_state = if HIDE_TRAY_ICON { NIS_HIDDEN } else { 0 };
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | hidden_flags,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: icon,
            dwState: hidden_state,
            dwStateMask: hidden_state,
            ..NOTIFYICONDATAW::default()
        };
        copy_utf16_z(&mut nid.szTip, "Just Agent 通知");
        // SAFETY: nid 已按 NOTIFYICONDATAW 初始化，cbSize 为结构体大小；指针仅在本次调用期间使用。
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
        if ok == 0 {
            // SAFETY: GetLastError 紧跟在调用之后（Shell_NotifyIcon 不保证设置错误码，仅作参考）。
            let code = unsafe { GetLastError() };
            return Err(DesktopError::NotificationUnavailable(format!(
                "Shell_NotifyIconW(NIM_ADD) 失败（错误码 {code}）"
            )));
        }
        state.icon_added = true;
        Ok(())
    }

    fn show_balloon(
        hwnd: HWND,
        state: &mut WorkerState,
        title: &str,
        body: &str,
        event: DesktopEvent,
    ) -> Result<(), DesktopError> {
        if !state.icon_added {
            add_tray_icon(hwnd, state)?;
        }
        let mut info = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_INFO,
            dwInfoFlags: info_flags(event),
            ..NOTIFYICONDATAW::default()
        };
        copy_utf16_z(&mut info.szInfoTitle, title);
        copy_utf16_z(&mut info.szInfo, body);
        // SAFETY: info 已按 NOTIFYICONDATAW 初始化，指针字段为空；Shell_NotifyIconW 只读取它。
        let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &info) };
        if ok != 0 {
            return Ok(());
        }
        // 资源管理器重启后原来的托盘图标会丢失：重新 NIM_ADD 后重试一次。
        state.icon_added = false;
        add_tray_icon(hwnd, state)?;
        // SAFETY: 同上，info 仍有效。
        let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &info) };
        if ok != 0 {
            Ok(())
        } else {
            // SAFETY: GetLastError 紧跟在失败的 Shell_NotifyIconW 之后。
            let code = unsafe { GetLastError() };
            Err(DesktopError::NotificationUnavailable(format!(
                "Shell_NotifyIconW(NIM_MODIFY) 失败（错误码 {code}）"
            )))
        }
    }

    /// 通知图标风格：失败事件用错误图标，其余用信息图标；始终禁止系统默认提示音（声音由本 crate 播放）。
    pub(super) fn info_flags(event: DesktopEvent) -> NOTIFY_ICON_INFOTIP_FLAGS {
        let style = match event {
            DesktopEvent::TurnFailed => NIIF_ERROR,
            DesktopEvent::TurnCompleted | DesktopEvent::ApprovalRequested | DesktopEvent::QuestionAsked => {
                NIIF_INFO
            }
        };
        style | NIIF_NOSOUND
    }

    fn clear_balloon(hwnd: HWND, state: &mut WorkerState) -> Result<(), DesktopError> {
        if !state.icon_added {
            return Ok(());
        }
        let info = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_NOSOUND,
            ..NOTIFYICONDATAW::default()
        };
        // 空的 szInfo / szInfoTitle（全 0）表示清除气泡内容。
        // SAFETY: info 已按 NOTIFYICONDATAW 初始化，Shell_NotifyIconW 只读取它。
        let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &info) };
        if ok == 0 {
            // SAFETY: GetLastError 紧跟在失败的 Shell_NotifyIconW 之后。
            let code = unsafe { GetLastError() };
            return Err(DesktopError::NotificationUnavailable(format!(
                "Shell_NotifyIconW(NIM_MODIFY 清除气泡) 失败（错误码 {code}）"
            )));
        }
        Ok(())
    }

    fn remove_tray_icon(hwnd: HWND, state: &mut WorkerState) {
        if !state.icon_added {
            return;
        }
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            ..NOTIFYICONDATAW::default()
        };
        // SAFETY: 删除本模块用同一 hWnd/uID 添加的托盘图标；结果不影响清理流程。
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
        state.icon_added = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balloon_click_moves_pending_session_into_activated_queue() {
        let pending = Mutex::new(Some("session-42".to_owned()));
        let activated = Mutex::new(VecDeque::new());
        assert!(move_pending_to_activated(&pending, &activated));
        assert!(pending.lock().unwrap().is_none());
        assert_eq!(activated.lock().unwrap().pop_front().as_deref(), Some("session-42"));
        // 没有挂起通知时的重复点击不会入队。
        assert!(!move_pending_to_activated(&pending, &activated));
        assert!(activated.lock().unwrap().is_empty());
    }

    #[test]
    fn successive_clicks_are_queued_fifo() {
        let pending = Mutex::new(Some("first".to_owned()));
        let activated = Mutex::new(VecDeque::new());
        assert!(move_pending_to_activated(&pending, &activated));
        *pending.lock().unwrap() = Some("second".to_owned());
        assert!(move_pending_to_activated(&pending, &activated));
        let drained: Vec<String> = activated.lock().unwrap().drain(..).collect();
        assert_eq!(drained, vec!["first".to_owned(), "second".to_owned()]);
    }

    #[test]
    fn copy_utf16_z_nul_terminates_and_truncates_on_char_boundaries() {
        let mut dest = [0xFFFF_u16; 8];
        copy_utf16_z(&mut dest, "任务完成");
        let expected: Vec<u16> = "任务完成".encode_utf16().collect();
        assert_eq!(&dest[..4], expected.as_slice());
        assert_eq!(dest[4], 0);
        assert_eq!(dest[5], 0xFFFF, "NUL 之后不得写入");

        // "a😀b" 需要 4 个码元；容量 3 时只能放下 "a😀" 加 NUL，不能只写半个代理对。
        let mut dest = [0xFFFF_u16; 4];
        copy_utf16_z(&mut dest, "a😀b");
        assert_eq!(dest, [b'a' as u16, 0xD83D, 0xDE00, 0]);

        // 恰好放下整个字符串 + NUL。
        let mut dest = [0xFFFF_u16; 3];
        copy_utf16_z(&mut dest, "ab");
        assert_eq!(dest, [b'a' as u16, b'b' as u16, 0]);

        // 空目标缓冲不写入、不 panic。
        let mut empty: [u16; 0] = [];
        copy_utf16_z(&mut empty, "x");
    }

    #[test]
    fn truncate_utf16_never_splits_surrogate_pairs() {
        assert_eq!(truncate_utf16("😀😀", 3), vec![0xD83D, 0xDE00]);
        assert_eq!(truncate_utf16("abc", 0), Vec::<u16>::new());
        assert_eq!(truncate_utf16("abc", 5), vec![97, 98, 99]);
    }

    #[cfg(windows)]
    #[test]
    fn info_flags_use_error_icon_for_failed_turns_and_always_suppress_default_sound() {
        use windows_sys::Win32::UI::Shell::{NIIF_ERROR, NIIF_INFO, NIIF_NOSOUND};
        assert_eq!(platform::info_flags(DesktopEvent::TurnFailed), NIIF_ERROR | NIIF_NOSOUND);
        for event in
            [DesktopEvent::TurnCompleted, DesktopEvent::ApprovalRequested, DesktopEvent::QuestionAsked]
        {
            assert_eq!(platform::info_flags(event), NIIF_INFO | NIIF_NOSOUND);
        }
    }

    #[test]
    fn take_activated_session_reads_global_queue_injected_by_click_handler() {
        push_activated_session_for_test("global-session-1");
        push_activated_session_for_test("global-session-2");
        assert_eq!(take_activated_session().as_deref(), Some("global-session-1"));
        assert_eq!(take_activated_session().as_deref(), Some("global-session-2"));
        assert_eq!(take_activated_session(), None);
    }
}
