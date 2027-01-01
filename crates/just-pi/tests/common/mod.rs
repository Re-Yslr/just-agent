#![allow(dead_code)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use just_pi::{PiConfig, PiEvent, PiSession};

/// fake pi Node 脚本的绝对路径（cargo test 时 CARGO_MANIFEST_DIR 指向 crates/just-pi）。
pub fn fake_pi_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("fake-pi.mjs")
}

/// node 可执行文件：默认走 PATH；可用 JUST_PI_TEST_NODE 覆盖。
pub fn node_program() -> String {
    std::env::var("JUST_PI_TEST_NODE").unwrap_or_else(|_| "node".to_owned())
}

/// 指向 fake pi 的最小配置。
pub fn fake_config() -> PiConfig {
    PiConfig::new(node_program(), fake_pi_path())
}

/// 阻塞取事件直到 predicate 为真或超时；返回命中的事件。
pub fn wait_event<F>(session: &PiSession, timeout: Duration, mut predicate: F) -> Option<PiEvent>
where
    F: FnMut(&PiEvent) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        match session.next_event(deadline.saturating_duration_since(now)) {
            Ok(event) => {
                if predicate(&event) {
                    return Some(event);
                }
            }
            Err(_) => return None,
        }
    }
}

/// 收事件直到 predicate 为真（包含命中的事件），或者超时返回已收集的。
pub fn collect_until<F>(session: &PiSession, timeout: Duration, mut stop: F) -> Vec<PiEvent>
where
    F: FnMut(&PiEvent) -> bool,
{
    let deadline = Instant::now() + timeout;
    let mut events = Vec::new();
    loop {
        let now = Instant::now();
        if now >= deadline {
            return events;
        }
        match session.next_event(deadline.saturating_duration_since(now)) {
            Ok(event) => {
                let hit = stop(&event);
                events.push(event);
                if hit {
                    return events;
                }
            }
            Err(_) => return events,
        }
    }
}

/// 轮询等待某个条件成立（用于 stderr 线程等异步副作用）。
pub fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut condition: F) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 用 Win32 查询 pid 是否还活着（测试 Job Object 清理用）。
#[cfg(windows)]
pub fn process_is_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == 259
    }
}

#[cfg(not(windows))]
pub fn process_is_alive(_pid: u32) -> bool {
    false
}
