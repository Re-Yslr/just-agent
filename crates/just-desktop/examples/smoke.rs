//! 真机手动 smoke 探针（不参与自动测试；需要真实的 Windows 桌面会话）。
//!
//! 用法：
//!
//! cargo run --offline -p just-desktop --example smoke -- prefs
//! cargo run --offline -p just-desktop --example smoke -- sound alert 0.2
//! cargo run --offline -p just-desktop --example smoke -- apps
//! cargo run --offline -p just-desktop --example smoke -- window 3 5000
//! cargo run --offline -p just-desktop --example smoke -- notify "标题" "正文" smoke-session completed 12000
//! cargo run --offline -p just-desktop --example smoke -- pick
//!
//! sound 只播放一次、音量默认 0.2；window 显示一个小窗口并观察任务栏角标/闪烁；
//! notify 显示一个小窗口并发送一条系统通知，等待用户点击通知后打印 take_activated_session 与 focus_window 的结果。

use std::env;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use just_desktop::{
    DesktopEvent, NotificationPreferences, SoundKind, discover_open_with_apps, play_sound, synth_wav,
};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        print_usage();
        return ExitCode::from(2);
    };
    let rest = &args[1..];
    let result = match command {
        "prefs" => cmd_prefs(),
        "sound" => cmd_sound(rest),
        "apps" => cmd_apps(),
        "window" => cmd_window(rest),
        "notify" => cmd_notify(rest),
        "pick" => cmd_pick(rest),
        other => Err(format!("未知子命令 {other}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("smoke 失败：{message}");
            ExitCode::FAILURE
        }
    }
}

fn print_usage() {
    eprintln!(
        "用法：smoke <prefs|sound <kind> [volume]|apps|window [badge] [hold_ms]|notify [title] [body] [session] [event] [wait_ms]|pick [multi]>"
    );
}

fn kind_from_str(text: &str) -> Result<SoundKind, String> {
    match text {
        "alert" => Ok(SoundKind::Alert),
        "bell" => Ok(SoundKind::Bell),
        "chime" => Ok(SoundKind::Chime),
        "fault" => Ok(SoundKind::Fault),
        other => Err(format!("未知音效 {other}（可选 alert/bell/chime/fault）")),
    }
}

fn event_from_str(text: &str) -> Result<DesktopEvent, String> {
    match text {
        "completed" => Ok(DesktopEvent::TurnCompleted),
        "failed" => Ok(DesktopEvent::TurnFailed),
        "approval" => Ok(DesktopEvent::ApprovalRequested),
        "question" => Ok(DesktopEvent::QuestionAsked),
        other => Err(format!("未知事件 {other}（可选 completed/failed/approval/question）")),
    }
}

fn cmd_prefs() -> Result<(), String> {
    let prefs = NotificationPreferences::default();
    let json = serde_json::to_string_pretty(&prefs).map_err(|e| e.to_string())?;
    println!("{json}");
    for kind in SoundKind::ALL {
        println!(
            "wav {kind:?}: {} ms, {} bytes @ volume 1.0",
            kind.duration_ms(),
            synth_wav(kind, 1.0).len()
        );
    }
    Ok(())
}

fn cmd_sound(args: &[String]) -> Result<(), String> {
    let kind = kind_from_str(args.first().map(String::as_str).unwrap_or("alert"))?;
    let volume: f32 = args.get(1).map_or(Ok(0.2), |s| s.parse::<f32>().map_err(|e| e.to_string()))?;
    println!("play_sound({kind:?}, {volume}) ...");
    let result = play_sound(kind, volume).map_err(|e| e.to_string());
    println!("play_sound({kind:?}, {volume}) = {result:?}");
    result?;
    thread::sleep(Duration::from_millis(u64::from(kind.duration_ms()) + 150));
    Ok(())
}

fn cmd_apps() -> Result<(), String> {
    let apps = discover_open_with_apps();
    println!("发现 {} 个应用：", apps.len());
    for app in apps {
        println!("  {:<12} {:<16} {}", app.id, app.name, app.executable.display());
    }
    Ok(())
}

#[cfg(windows)]
mod win {
    use std::ptr;

    use windows_sys::Win32::Foundation::{
        ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        PostQuitMessage, RegisterClassW, TranslateMessage, UnregisterClassW, WM_DESTROY, WM_QUIT, WNDCLASSW,
        WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    /// smoke 用的小窗口：演示可见任务栏按钮（角标/闪烁）与接收前台焦点。
    pub struct SmokeWindow {
        hwnd: HWND,
        class_name: Vec<u16>,
    }

    unsafe extern "system" fn smoke_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_DESTROY {
            // SAFETY: 仅向当前线程的消息队列投递 WM_QUIT。
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        // SAFETY: 其余消息交给系统默认过程。
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    impl SmokeWindow {
        pub fn create(title: &str) -> Result<Self, String> {
            // SAFETY: 所有缓冲在调用期间有效；窗口仅由本结构持有并在 Drop 中销毁。
            unsafe {
                let hinstance = GetModuleHandleW(ptr::null());
                let class_name: Vec<u16> = "JustAgentDesktopSmokeWindow\0".encode_utf16().collect();
                let class = WNDCLASSW {
                    lpfnWndProc: Some(smoke_wnd_proc),
                    hInstance: hinstance,
                    lpszClassName: class_name.as_ptr(),
                    ..WNDCLASSW::default()
                };
                let atom = RegisterClassW(&class);
                if atom == 0 {
                    let code = GetLastError();
                    if code != ERROR_CLASS_ALREADY_EXISTS {
                        return Err(format!("RegisterClassW 失败（错误码 {code}）"));
                    }
                }
                let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    180,
                    180,
                    520,
                    220,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    hinstance,
                    ptr::null(),
                );
                if hwnd.is_null() {
                    return Err(format!("CreateWindowExW 失败（错误码 {}）", GetLastError()));
                }
                Ok(Self { hwnd, class_name })
            }
        }

        pub fn hwnd(&self) -> isize {
            self.hwnd as isize
        }

        /// 取完当前线程所有待处理消息并分发；返回是否收到 WM_QUIT。
        pub fn pump(&self) -> bool {
            let mut msg = MSG::default();
            // SAFETY: msg 是有效的 MSG；PeekMessageW 只从当前线程队列取消息。
            unsafe {
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if msg.message == WM_QUIT {
                        return true;
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            false
        }
    }

    impl Drop for SmokeWindow {
        fn drop(&mut self) {
            // SAFETY: hwnd 由本结构创建且尚未销毁；窗口类名缓冲在结构存活期间有效。
            unsafe {
                DestroyWindow(self.hwnd);
                let hinstance = GetModuleHandleW(ptr::null());
                UnregisterClassW(self.class_name.as_ptr(), hinstance);
            }
        }
    }
}

#[cfg(windows)]
fn cmd_window(args: &[String]) -> Result<(), String> {
    let badge: u32 = args.first().map_or(Ok(3), |s| s.parse::<u32>().map_err(|e| e.to_string()))?;
    let hold_ms: u64 = args.get(1).map_or(Ok(5000), |s| s.parse::<u64>().map_err(|e| e.to_string()))?;
    let window = win::SmokeWindow::create("Just Agent JA-26 任务栏角标 smoke")?;
    let hwnd = window.hwnd();
    println!("window hwnd={hwnd:#x}");
    println!(
        "set_taskbar_badge({badge}) = {:?}",
        just_desktop::set_taskbar_badge(hwnd, badge).map_err(|e| e.to_string())
    );
    println!("flash_window(6) = {:?}", just_desktop::flash_window(hwnd, 6).map_err(|e| e.to_string()));
    println!("观察任务栏 {hold_ms} ms ...");
    let deadline = Instant::now() + Duration::from_millis(hold_ms);
    while Instant::now() < deadline {
        if window.pump() {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    println!(
        "clear_taskbar_badge = {:?}",
        just_desktop::clear_taskbar_badge(hwnd).map_err(|e| e.to_string())
    );
    println!("stop_flash_window = {:?}", just_desktop::stop_flash_window(hwnd).map_err(|e| e.to_string()));
    println!("focus_window = {:?}", just_desktop::focus_window(hwnd).map_err(|e| e.to_string()));
    println!("观察清除后的任务栏 1500 ms ...");
    let deadline = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < deadline {
        if window.pump() {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    Ok(())
}

/// 打开真实原生文件对话框（手动验证用）；若通过自动化按 Esc 取消，应打印选择数量 = 0。
fn cmd_pick(args: &[String]) -> Result<(), String> {
    let allow_multiple = args.first().is_some_and(|arg| arg == "multi");
    println!("pick_files(hwnd=0, allow_multiple={allow_multiple}) 打开原生对话框（取消请按 Esc）...");
    let started = Instant::now();
    let result = just_desktop::pick_files(0, allow_multiple);
    println!("pick_files 返回（耗时 {:?}）：{result:?}", started.elapsed());
    match result {
        Ok(files) => {
            println!("选择数量 = {}", files.len());
            for file in files {
                println!("  {}", file.display());
            }
            Ok(())
        }
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(not(windows))]
fn cmd_window(_args: &[String]) -> Result<(), String> {
    Err("window 子命令仅支持 Windows".to_owned())
}

fn cmd_notify(args: &[String]) -> Result<(), String> {
    use just_desktop::{
        dismiss_notifications, focus_window, notify_system, shutdown_notifications, take_activated_session,
    };

    let title = args.first().cloned().unwrap_or_else(|| "Just Agent".to_owned());
    let body = args.get(1).cloned().unwrap_or_else(|| "JA-26 通知 smoke：请点击这条通知".to_owned());
    let session = args.get(2).cloned().unwrap_or_else(|| "smoke-session-1".to_owned());
    let event = args.get(3).map_or(Ok(DesktopEvent::TurnCompleted), |s| event_from_str(s))?;
    let wait_ms: u64 = args.get(4).map_or(Ok(12000), |s| s.parse::<u64>().map_err(|e| e.to_string()))?;

    #[cfg(windows)]
    let window = win::SmokeWindow::create("Just Agent JA-26 通知 smoke")?;
    #[cfg(windows)]
    let hwnd = window.hwnd();
    #[cfg(not(windows))]
    let hwnd = 0_isize;
    println!("通知窗口 hwnd={hwnd:#x}");

    match notify_system(&title, &body, &session, event) {
        Ok(()) => println!("notify_system = Ok（等待点击 {wait_ms} ms）"),
        Err(error) => println!("notify_system = Err: {error}"),
    }
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    let mut activated = None;
    while Instant::now() < deadline {
        if let Some(id) = take_activated_session() {
            activated = Some(id);
            break;
        }
        #[cfg(windows)]
        if window.pump() {
            break;
        }
        thread::sleep(Duration::from_millis(30));
    }
    match &activated {
        Some(id) => {
            println!("take_activated_session = Some({id:?})");
            if hwnd != 0 {
                println!("focus_window = {:?}", focus_window(hwnd).map_err(|e| e.to_string()));
            }
        }
        None => println!("take_activated_session = None（等待期内未检测到点击）"),
    }
    println!("dismiss_notifications = {:?}", dismiss_notifications().map_err(|e| e.to_string()));
    println!("shutdown_notifications = {:?}", shutdown_notifications().map_err(|e| e.to_string()));
    Ok(())
}
