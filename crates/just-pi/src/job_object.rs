//! Windows Job Object 封装：确保 pi 的子进程树一起结束。
//!
//! 每次 PiSession 启动都会创建一个匿名 Job Object，设置
//! JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE，并把 pi 主进程分配进去。Node 派生的
//! 所有子进程自动属于同一个 job：无论是显式 TerminateJobObject，还是 job 的
//! 最后一个句柄关闭（含宿主进程崩溃），整棵进程树都会被内核终止，不留孤儿。

#[cfg(windows)]
mod imp {
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    /// 拥有一个 Job Object 句柄。Drop 时 CloseHandle（KILL_ON_JOB_CLOSE 生效）。
    pub(crate) struct JobObject {
        handle: HANDLE,
    }

    // HANDLE 是内核对象的裸句柄，本身是线程安全的；windows-sys 的类型是裸指针，
    // 需要手动声明 Send/Sync 才能放进并发的 PiSession 状态里。
    unsafe impl Send for JobObject {}
    unsafe impl Sync for JobObject {}

    impl JobObject {
        /// 创建并配置“最后一个句柄关闭即杀整棵树”的 Job Object。
        pub(crate) fn new_kill_on_close() -> io::Result<Self> {
            // SAFETY: 传入空的安全属性与匿名 job 名，返回值由 Self 持有。
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self { handle };
            // SAFETY: 信息结构是普通 POD，长度正确。
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    job.handle,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        /// 把已经 spawn 的进程分配到 job。应在 spawn 后立刻调用。
        pub(crate) fn assign_process(&self, child: &Child) -> io::Result<()> {
            let ok = unsafe { AssignProcessToJobObject(self.handle, child.as_raw_handle() as HANDLE) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        /// 强制终止 job 内所有进程（Windows 的“超时再杀”）。
        pub(crate) fn terminate(&self, exit_code: u32) {
            // SAFETY: handle 在 self 存活期间有效。
            unsafe {
                TerminateJobObject(self.handle, exit_code);
            }
        }
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            // SAFETY: 我们唯一拥有这个句柄。KILL_ON_JOB_CLOSE 在最后一个句柄
            // 关闭时终止整个 job，所以这也兜底宿主崩溃遗留的子进程树。
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;
    use std::process::Child;

    /// 非 Windows 上的空实现（产品只跑 Windows 11 x64）。
    pub(crate) struct JobObject;

    unsafe impl Send for JobObject {}
    unsafe impl Sync for JobObject {}

    impl JobObject {
        pub(crate) fn new_kill_on_close() -> io::Result<Self> {
            Ok(Self)
        }

        pub(crate) fn assign_process(&self, _child: &Child) -> io::Result<()> {
            Ok(())
        }

        pub(crate) fn terminate(&self, _exit_code: u32) {}
    }
}

pub(crate) use imp::JobObject;
