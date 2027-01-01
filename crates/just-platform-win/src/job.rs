//! Windows 作业对象（Job Object）的最小封装。
//!
//! 每个 PowerShell 子进程都绑定到一个独立的 Job Object，并设置
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`：超时或取消时调用 `TerminateJobObject`
//! 终结整棵进程树；句柄关闭（Drop）时内核也会清理仍在作业里的全部进程。

use std::io;
use std::mem::size_of;
use std::ptr;

use crate::winapi::{
    assign_process_to_job_object, close_handle, create_job_object_w, set_information_job_object,
    terminate_job_object, Handle, JobObjectExtendedLimitInformation,
    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

pub(crate) struct JobObject {
    handle: Handle,
}

impl JobObject {
    /// 创建一个新的匿名 Job Object，并打开 `KILL_ON_JOB_CLOSE`。
    pub(crate) fn new() -> io::Result<Self> {
        // SAFETY: 传入的两个参数都是 null，表示匿名作业对象、默认安全属性。
        let handle = unsafe { create_job_object_w(ptr::null(), ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Self { handle };

        let mut limits = JobObjectExtendedLimitInformation::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `limits` 是有效的、与 JobObjectExtendedLimitInformation 匹配的 C 结构体。
        let ok = unsafe {
            set_information_job_object(
                job.handle,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                ptr::from_ref(&limits).cast(),
                size_of::<JobObjectExtendedLimitInformation>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// 把一个刚创建的进程放进作业。作业句柄保持打开期间，其子进程也总会进入同一作业。
    pub(crate) fn assign(&self, process: Handle) -> io::Result<()> {
        // SAFETY: 两个句柄都由本模块设置/由 Child 持有，生命周期覆盖本调用。
        let ok = unsafe { assign_process_to_job_object(self.handle, process) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// 立即终结作业内全部进程。
    pub(crate) fn terminate(&self, exit_code: u32) -> io::Result<()> {
        // SAFETY: `self.handle` 在结构体存活期间始终是有效的 Job Object 句柄。
        let ok = unsafe { terminate_job_object(self.handle, exit_code) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for JobObject {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: 句柄只在此处关闭一次；KILL_ON_JOB_CLOSE 会终结残余进程。
            unsafe {
                close_handle(self.handle);
            }
        }
    }
}
