//! Shared helpers for the real PowerShell 7 integration tests.

#![allow(dead_code)]

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(label: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("just-platform-win-it-{}-{label}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn ps_string_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
    fn GetExitCodeProcess(process: *mut c_void, exit_code: *mut u32) -> i32;
    fn CloseHandle(object: *mut c_void) -> i32;
}

const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const STILL_ACTIVE: u32 = 259;

/// True when the PID currently refers to a live process (not an exited object).
pub fn is_process_alive(pid: u32) -> bool {
    // SAFETY: plain kernel32 query; the handle is checked and closed below.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut exit_code: u32 = 0;
    // SAFETY: handle is valid until CloseHandle.
    let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
    unsafe {
        CloseHandle(handle);
    }
    ok != 0 && exit_code == STILL_ACTIVE
}

/// Poll until a file written by the PowerShell script contains two PIDs.
pub fn read_pids_until(path: &Path, timeout: Duration) -> Vec<u32> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(text) = fs::read_to_string(path) {
            let pids: Vec<u32> = text.lines().filter_map(|line| line.trim().parse::<u32>().ok()).collect();
            if pids.len() >= 2 {
                return pids;
            }
        }
        assert!(Instant::now() < deadline, "timed out waiting for pid file {}", path.display());
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Poll until every PID is gone; returns how long that took.
pub fn wait_until_gone(pids: &[u32], limit: Duration) -> Duration {
    let started = Instant::now();
    loop {
        if pids.iter().all(|pid| !is_process_alive(*pid)) {
            return started.elapsed();
        }
        assert!(started.elapsed() < limit, "processes still alive after {:?}: {:?}", limit, pids);
        std::thread::sleep(Duration::from_millis(20));
    }
}
