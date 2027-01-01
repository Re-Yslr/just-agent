//! Minimal Win32 kernel32 FFI used by the Job Object wrapper.
//!
//! We declare only the handful of APIs needed so the crate has no external
//! dependency and can build standalone in a repository without a root Cargo.toml.

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::io;
use std::mem::size_of;

pub(crate) type Handle = *mut c_void;
pub(crate) type Bool = i32;

pub(crate) const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
pub(crate) const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;
pub(crate) const CREATE_SUSPENDED: u32 = 4;
pub(crate) const TH32CS_SNAPTHREAD: u32 = 4;
pub(crate) const THREAD_SUSPEND_RESUME: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct JobObjectBasicLimitInformation {
    pub PerProcessUserTimeLimit: i64,
    pub PerJobUserTimeLimit: i64,
    pub LimitFlags: u32,
    pub MinimumWorkingSetSize: usize,
    pub MaximumWorkingSetSize: usize,
    pub ActiveProcessLimit: u32,
    pub Affinity: usize,
    pub PriorityClass: u32,
    pub SchedulingClass: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct IoCounters {
    pub ReadOperationCount: u64,
    pub WriteOperationCount: u64,
    pub OtherOperationCount: u64,
    pub ReadTransferCount: u64,
    pub WriteTransferCount: u64,
    pub OtherTransferCount: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct JobObjectExtendedLimitInformation {
    pub BasicLimitInformation: JobObjectBasicLimitInformation,
    pub IoInfo: IoCounters,
    pub ProcessMemoryLimit: usize,
    pub JobMemoryLimit: usize,
    pub PeakProcessMemoryUsed: usize,
    pub PeakJobMemoryUsed: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct ThreadEntry32 {
    pub dwSize: u32,
    pub cntUsage: u32,
    pub th32ThreadID: u32,
    pub th32OwnerProcessID: u32,
    pub tpBasePri: i32,
    pub tpDeltaPri: i32,
    pub dwFlags: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    #[link_name = "CreateJobObjectW"]
    pub(crate) fn create_job_object_w(lpJobAttributes: *const c_void, lpName: *const u16) -> Handle;

    #[link_name = "SetInformationJobObject"]
    pub(crate) fn set_information_job_object(
        hJob: Handle,
        jobObjectInformationClass: i32,
        lpJobObjectInformation: *const c_void,
        cbJobObjectInformationLength: u32,
    ) -> Bool;

    #[link_name = "AssignProcessToJobObject"]
    pub(crate) fn assign_process_to_job_object(hJob: Handle, hProcess: Handle) -> Bool;

    #[link_name = "TerminateJobObject"]
    pub(crate) fn terminate_job_object(hJob: Handle, uExitCode: u32) -> Bool;

    #[link_name = "CloseHandle"]
    pub(crate) fn close_handle(hObject: Handle) -> Bool;

    #[link_name = "CreateToolhelp32Snapshot"]
    pub(crate) fn create_toolhelp32_snapshot(dwFlags: u32, th32ProcessID: u32) -> Handle;

    #[link_name = "Thread32First"]
    pub(crate) fn thread32_first(hSnapshot: Handle, lpte: *mut ThreadEntry32) -> Bool;

    #[link_name = "Thread32Next"]
    pub(crate) fn thread32_next(hSnapshot: Handle, lpte: *mut ThreadEntry32) -> Bool;

    #[link_name = "OpenThread"]
    pub(crate) fn open_thread(dwDesiredAccess: u32, bInheritHandle: Bool, dwThreadId: u32) -> Handle;

    #[link_name = "ResumeThread"]
    pub(crate) fn resume_thread(hThread: Handle) -> u32;
}

/// 恢复一个用 CREATE_SUSPENDED 创建、已经加入 Job Object 的子进程主线程。
///
/// 通过线程快照找到属于该进程的线程并调用 ResumeThread。刚创建且未恢复的
/// 进程只有一个主线程；若找不到线程，返回错误且调用者负责终止该进程。
pub(crate) fn resume_process_main_thread(process_id: u32) -> io::Result<()> {
    // SAFETY: CreateToolhelp32Snapshot 只读系统线程快照，返回的句柄在函数末尾关闭。
    let snapshot = unsafe { create_toolhelp32_snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot.is_null() || snapshot as isize == -1 {
        return Err(io::Error::last_os_error());
    }

    let mut entry = ThreadEntry32 { dwSize: size_of::<ThreadEntry32>() as u32, ..ThreadEntry32::default() };
    let mut ok = unsafe { thread32_first(snapshot, &mut entry) } != 0;
    let mut found = None;

    while ok {
        if entry.th32OwnerProcessID == process_id {
            // SAFETY: thread id 来自刚刚取得的系统快照。
            let thread = unsafe { open_thread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if thread.is_null() {
                found = Some(Err(io::Error::last_os_error()));
            } else {
                // SAFETY: thread 是有效的线程句柄。
                let resumed = unsafe { resume_thread(thread) };
                let result = if resumed == u32::MAX { Err(io::Error::last_os_error()) } else { Ok(()) };
                unsafe {
                    close_handle(thread);
                }
                found = Some(result);
            }
            break;
        }
        ok = unsafe { thread32_next(snapshot, &mut entry) } != 0;
    }

    unsafe {
        close_handle(snapshot);
    }

    match found {
        Some(result) => result,
        None => Err(io::Error::new(io::ErrorKind::NotFound, "找不到已挂起子进程的线程")),
    }
}
