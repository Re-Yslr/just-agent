//! 任务栏未读角标：`ITaskbarList3::SetOverlayIcon`（COM）+ 红色圆点 HICON 缓存。
//!
//! `windows-sys` 不提供 `ITaskbarList3` 接口定义，因此本模块手写最小虚表（只读取到 `SetOverlayIcon` 槽位），
//! 其余槽位按 `shobjidl_core.h` 的声明顺序占位，保证槽位索引正确。

use crate::error::DesktopError;

/// 在任务栏按钮上显示未读角标（`count > 0`）或清除角标（`count == 0`，等价于 [`clear_taskbar_badge`]）。
///
/// * 角标是 16×16 的红色圆点 + 白色描边 HICON（高对比，不依赖任务栏明暗主题），不绘制数字；
///   `count` 只用于区分「已读/未读」以及避免同一数量重复刷新。
/// * 同一 HWND 多次更新：新 HICON 成功交给任务栏后才销毁旧 HICON；数量未变时复用缓存图标重新应用
///   （幂等，可在资源管理器重启后恢复角标）。HICON 缓存在静态表中，直到清除、替换或进程退出
///   （任务栏可能仍引用它，因此不提前释放）。
/// * COM 在调用线程按 STA 初始化（若线程已是其它单元模型如 MTA，则直接沿用、不反初始化）；
///   `CoCreateInstance(CLSID_TaskbarList, IID_ITaskbarList3)` 失败、缺失或 `SetOverlayIcon` 返回负 HRESULT
///   时返回 [`DesktopError::TaskbarUnavailable`]/[`DesktopError::Com`]，不会 panic。
/// * 句柄无效时返回 [`DesktopError::InvalidWindow`]（在触碰 COM 之前）。
pub fn set_taskbar_badge(hwnd: isize, count: u32) -> Result<(), DesktopError> {
    #[cfg(windows)]
    {
        if count == 0 {
            return clear_taskbar_badge(hwnd);
        }
        validate_window(hwnd)?;
        let mut cache = badge_cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = cache.get(&hwnd) {
            if entry.count == count {
                // 数量未变：复用已缓存的 HICON 重新应用（幂等；资源管理器重启导致角标丢失时也能恢复），
                // 不新建也不释放任何图标。
                let description: Vec<u16> = "未读提醒\0".encode_utf16().collect();
                return apply_overlay(hwnd, entry.icon as HICON, description.as_ptr());
            }
        }
        let icon = create_badge_icon()?;
        let description: Vec<u16> = "未读提醒\0".encode_utf16().collect();
        match apply_overlay(hwnd, icon, description.as_ptr()) {
            Ok(()) => {
                if let Some(old) = cache.insert(hwnd, BadgeEntry { count, icon: icon as isize }) {
                    // SAFETY: 旧 HICON 由本缓存创建，已被新图标替换且任务栏已接受新图标，可以安全销毁。
                    unsafe { DestroyIcon(old.icon as HICON) };
                }
                Ok(())
            }
            Err(error) => {
                // 新图标未被任务栏接受：销毁新图标，缓存中的旧图标保持不变。
                // SAFETY: 图标由本函数刚创建且未交给任务栏，释放它不会留下悬空引用。
                unsafe { DestroyIcon(icon) };
                Err(error)
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, count);
        Err(DesktopError::PlatformUnsupported("set_taskbar_badge（任务栏角标）"))
    }
}

/// 清除任务栏按钮上的未读角标（`SetOverlayIcon(hwnd, NULL, NULL)`）并释放缓存里的 HICON。
///
/// 没有缓存角标时仍会调用一次清除（幂等）。清除调用失败时保留缓存中的旧 HICON，避免任务栏仍引用时被释放。
pub fn clear_taskbar_badge(hwnd: isize) -> Result<(), DesktopError> {
    #[cfg(windows)]
    {
        validate_window(hwnd)?;
        let mut cache = badge_cache().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous = cache.get(&hwnd).map(|entry| BadgeEntry { count: entry.count, icon: entry.icon });
        let result = apply_overlay(hwnd, ptr::null_mut(), ptr::null());
        match result {
            Ok(()) => {
                cache.remove(&hwnd);
                if let Some(old) = previous {
                    // SAFETY: 覆盖图标已清除，任务栏不再引用该 HICON；它由本缓存创建，现在可以销毁。
                    unsafe { DestroyIcon(old.icon as HICON) };
                }
                Ok(())
            }
            Err(error) => {
                // 清除失败时保留缓存（previous 只是拷贝，缓存条目未动），下次 set/clear 再处理。
                Err(error)
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        Err(DesktopError::PlatformUnsupported("clear_taskbar_badge（清除任务栏角标）"))
    }
}

#[cfg(windows)]
mod platform {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::{Mutex, OnceLock};

    use windows_sys::Win32::Foundation::{GetLastError, HWND, RPC_E_CHANGED_MODE};
    use windows_sys::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
        CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIcon, HICON};
    use windows_sys::core::{GUID, HRESULT};

    use super::*;

    /// `CLSID_TaskbarList` = {56FDF344-FD6D-11d0-958A-006097C9A090}。
    pub(super) const CLSID_TASKBAR_LIST: GUID = GUID::from_u128(0x56fdf344_fd6d_11d0_958a_006097c9a090);
    /// `IID_ITaskbarList3` = {EA1AFB91-9E28-4B86-90E9-9E9F8A5EEFAF}。
    pub(super) const IID_ITASKBAR_LIST3: GUID = GUID::from_u128(0xea1afb91_9e28_4b86_90e9_9e9f8a5eefaf);

    /// `ITaskbarList3` 虚表（`shobjidl_core.h` 顺序）。只需要 `Release`、`HrInit`、`SetOverlayIcon`，
    /// 其余槽位按声明顺序完整列出，保证字段偏移（槽位索引）正确。
    #[repr(C)]
    pub(super) struct ITaskbarList3Vtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        pub(super) release: unsafe extern "system" fn(*mut c_void) -> u32,
        pub(super) hr_init: unsafe extern "system" fn(*mut c_void) -> HRESULT,
        add_tab: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
        delete_tab: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
        activate_tab: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
        set_active_alt: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
        mark_fullscreen_window: unsafe extern "system" fn(*mut c_void, HWND, i32) -> HRESULT,
        set_progress_value: unsafe extern "system" fn(*mut c_void, HWND, u64, u64) -> HRESULT,
        set_progress_state: unsafe extern "system" fn(*mut c_void, HWND, i32) -> HRESULT,
        register_tab: unsafe extern "system" fn(*mut c_void, HWND, HWND) -> HRESULT,
        unregister_tab: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
        set_tab_order: unsafe extern "system" fn(*mut c_void, HWND, HWND) -> HRESULT,
        set_tab_active: unsafe extern "system" fn(*mut c_void, HWND, HWND, u32) -> HRESULT,
        thumb_bar_add_buttons: unsafe extern "system" fn(*mut c_void, HWND, u32, *const c_void) -> HRESULT,
        thumb_bar_update_buttons: unsafe extern "system" fn(*mut c_void, HWND, u32, *const c_void) -> HRESULT,
        thumb_bar_set_image_list: unsafe extern "system" fn(*mut c_void, HWND, *mut c_void) -> HRESULT,
        pub(super) set_overlay_icon:
            unsafe extern "system" fn(*mut c_void, HWND, HICON, *const u16) -> HRESULT,
        set_thumbnail_tooltip: unsafe extern "system" fn(*mut c_void, HWND, *const u16) -> HRESULT,
        pub(super) set_thumbnail_clip: unsafe extern "system" fn(*mut c_void, HWND, *const c_void) -> HRESULT,
    }

    /// 最小 `ITaskbarList3` 包装：`Drop` 时调用 `IUnknown::Release`。
    pub(super) struct TaskbarList3 {
        ptr: *mut c_void,
    }

    impl TaskbarList3 {
        /// `CoCreateInstance(CLSID_TaskbarList, IID_ITaskbarList3)` 并调用 `HrInit`。
        pub(super) fn create() -> Result<Self, DesktopError> {
            let mut ptr: *mut c_void = ptr::null_mut();
            // SAFETY: CLSID/IID 为本模块的常量 GUID；成功时 `ptr` 是有效的 ITaskbarList3 接口指针，
            // 由 Self 的 Drop 负责 Release。
            let hr = unsafe {
                CoCreateInstance(
                    &CLSID_TASKBAR_LIST,
                    ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_ITASKBAR_LIST3,
                    &mut ptr,
                )
            };
            if hr < 0 || ptr.is_null() {
                return Err(DesktopError::TaskbarUnavailable {
                    api: "CoCreateInstance(CLSID_TaskbarList, IID_ITaskbarList3)",
                    hr,
                });
            }
            let this = Self { ptr };
            let hr = this.hr_init();
            if hr < 0 {
                return Err(DesktopError::TaskbarUnavailable { api: "ITaskbarList::HrInit", hr });
            }
            Ok(this)
        }

        fn hr_init(&self) -> HRESULT {
            // SAFETY: self.ptr 指向有效对象，首字段为虚表指针；槽位 3 是 ITaskbarList::HrInit。
            unsafe {
                let vtbl = *self.ptr.cast::<*const ITaskbarList3Vtbl>();
                ((*vtbl).hr_init)(self.ptr)
            }
        }

        /// 槽位 18：`ITaskbarList3::SetOverlayIcon(hwnd, hIcon, pszDescription)`。
        pub(super) fn set_overlay_icon(&self, hwnd: HWND, icon: HICON, description: *const u16) -> HRESULT {
            // SAFETY: self.ptr 指向有效对象；槽位 18 是 SetOverlayIcon；icon 为有效 HICON 或 NULL。
            unsafe {
                let vtbl = *self.ptr.cast::<*const ITaskbarList3Vtbl>();
                ((*vtbl).set_overlay_icon)(self.ptr, hwnd, icon, description)
            }
        }
    }

    impl Drop for TaskbarList3 {
        fn drop(&mut self) {
            // SAFETY: 槽位 2 是 IUnknown::Release；ptr 来自 CoCreateInstance，Release 后不再使用。
            unsafe {
                let vtbl = *self.ptr.cast::<*const ITaskbarList3Vtbl>();
                ((*vtbl).release)(self.ptr);
            }
        }
    }

    /// 当前线程的 COM 初始化守卫：只有本结构成功初始化（S_OK/S_FALSE）时才在 Drop 中 `CoUninitialize`。
    pub(super) struct ComScope {
        uninitialize: bool,
    }

    impl ComScope {
        pub(super) fn init() -> Result<Self, DesktopError> {
            // SAFETY: pvReserved 按文档必须为 NULL；只影响当前线程的 COM 单元状态。
            let hr = unsafe {
                CoInitializeEx(ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32)
            };
            if hr >= 0 {
                Ok(Self { uninitialize: true })
            } else if hr == RPC_E_CHANGED_MODE {
                // 线程已按其它单元模型初始化（例如 MTA）：沿用现有单元，不配对反初始化。
                Ok(Self { uninitialize: false })
            } else {
                Err(DesktopError::Com { api: "CoInitializeEx", hr })
            }
        }
    }

    impl Drop for ComScope {
        fn drop(&mut self) {
            if self.uninitialize {
                // SAFETY: 与本次成功的 CoInitializeEx 配对，每个调用线程各持有自己的 ComScope。
                unsafe { CoUninitialize() };
            }
        }
    }

    /// 缓存条目：`icon` 以 `isize` 保存以便放入静态 `Mutex`（HICON 是裸指针，不是 Send）。
    #[derive(Clone, Copy)]
    pub(super) struct BadgeEntry {
        pub(super) count: u32,
        pub(super) icon: isize,
    }

    pub(super) fn badge_cache() -> &'static Mutex<HashMap<isize, BadgeEntry>> {
        static CACHE: OnceLock<Mutex<HashMap<isize, BadgeEntry>>> = OnceLock::new();
        CACHE.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// 创建 16×16、32bpp 的红色圆点角标（白色 1px 描边，圆外 alpha=0）。
    pub(super) fn create_badge_icon() -> Result<HICON, DesktopError> {
        const SIZE: usize = 16;
        const RED: [u8; 3] = [0xE0, 0x3A, 0x3A];
        const WHITE: [u8; 3] = [0xFF, 0xFF, 0xFF];

        // XOR 位图：16×16、32bpp、BGRA、自上而下。
        let mut xor_bits = vec![0_u8; SIZE * SIZE * 4];
        for y in 0..SIZE {
            for x in 0..SIZE {
                let dx = x as f32 + 0.5 - SIZE as f32 / 2.0;
                let dy = y as f32 + 0.5 - SIZE as f32 / 2.0;
                let dist = (dx * dx + dy * dy).sqrt();
                let (rgb, alpha) = if dist <= 5.6 {
                    (RED, 0xFF_u8)
                } else if dist <= 7.2 {
                    (WHITE, 0xFF_u8)
                } else {
                    ([0_u8; 3], 0_u8)
                };
                let offset = (y * SIZE + x) * 4;
                xor_bits[offset] = rgb[2];
                xor_bits[offset + 1] = rgb[1];
                xor_bits[offset + 2] = rgb[0];
                xor_bits[offset + 3] = alpha;
            }
        }
        // AND 掩码 1bpp：每行 16 位（WORD 对齐，2 字节），共 16 行 32 字节；全 0 由 alpha 通道决定透明。
        let and_bits = [0_u8; SIZE * 2];
        // SAFETY: GetModuleHandleW(NULL) 返回当前进程模块句柄；CreateIcon 只读取两个位图缓冲；
        // 返回的新 HICON 由调用方 DestroyIcon。
        unsafe {
            let hinstance = GetModuleHandleW(ptr::null());
            let icon =
                CreateIcon(hinstance, SIZE as i32, SIZE as i32, 1, 32, and_bits.as_ptr(), xor_bits.as_ptr());
            if icon.is_null() {
                let code = GetLastError();
                Err(DesktopError::Windows { api: "CreateIcon", code })
            } else {
                Ok(icon)
            }
        }
    }

    /// 在当前线程初始化 COM、创建 `ITaskbarList3` 并设置覆盖图标；离开作用域自动释放接口与 COM。
    pub(super) fn apply_overlay(
        hwnd: isize,
        icon: HICON,
        description: *const u16,
    ) -> Result<(), DesktopError> {
        let com = ComScope::init()?;
        let taskbar = TaskbarList3::create()?;
        let hr = taskbar.set_overlay_icon(hwnd as HWND, icon, description);
        drop(taskbar);
        drop(com);
        if hr < 0 {
            Err(DesktopError::TaskbarUnavailable { api: "ITaskbarList3::SetOverlayIcon", hr })
        } else {
            Ok(())
        }
    }
}

#[cfg(windows)]
use crate::window::validate_window;
#[cfg(windows)]
use platform::{BadgeEntry, apply_overlay, badge_cache, create_badge_icon};
#[cfg(windows)]
use std::ptr;
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_or_zero_handles_fail_before_touching_com() {
        for hwnd in [0_isize, 0x7fff_ffff] {
            assert!(matches!(set_taskbar_badge(hwnd, 1), Err(DesktopError::InvalidWindow(h)) if h == hwnd));
            assert!(matches!(set_taskbar_badge(hwnd, 0), Err(DesktopError::InvalidWindow(h)) if h == hwnd));
            assert!(matches!(clear_taskbar_badge(hwnd), Err(DesktopError::InvalidWindow(h)) if h == hwnd));
        }
    }

    #[cfg(windows)]
    #[test]
    fn vtable_slots_match_shobjidl_order() {
        use std::mem::{offset_of, size_of};
        let slot = size_of::<usize>();
        assert_eq!(size_of::<platform::ITaskbarList3Vtbl>(), 21 * slot);
        assert_eq!(offset_of!(platform::ITaskbarList3Vtbl, release), 2 * slot);
        assert_eq!(offset_of!(platform::ITaskbarList3Vtbl, hr_init), 3 * slot);
        assert_eq!(offset_of!(platform::ITaskbarList3Vtbl, set_overlay_icon), 18 * slot);
        assert_eq!(offset_of!(platform::ITaskbarList3Vtbl, set_thumbnail_clip), 20 * slot);
    }

    #[cfg(windows)]
    #[test]
    fn taskbar_guids_match_windows_header_values() {
        let clsid = platform::CLSID_TASKBAR_LIST;
        assert_eq!(clsid.data1, 0x56fd_f344);
        assert_eq!(clsid.data2, 0xfd6d);
        assert_eq!(clsid.data3, 0x11d0);
        assert_eq!(clsid.data4, [0x95, 0x8a, 0x00, 0x60, 0x97, 0xc9, 0xa0, 0x90]);
        let iid = platform::IID_ITASKBAR_LIST3;
        assert_eq!(iid.data1, 0xea1a_fb91);
        assert_eq!(iid.data2, 0x9e28);
        assert_eq!(iid.data3, 0x4b86);
        assert_eq!(iid.data4, [0x90, 0xe9, 0x9e, 0x9f, 0x8a, 0x5e, 0xef, 0xaf]);
    }

    #[cfg(windows)]
    #[test]
    fn badge_icon_can_be_created_and_destroyed() {
        let icon = platform::create_badge_icon().expect("CreateIcon 应能在本机创建 16x16 32bpp 图标");
        assert!(!icon.is_null());
        // SAFETY: 图标由 create_badge_icon 创建且未交给任何窗口/任务栏，直接销毁不会留下悬空引用。
        assert_ne!(unsafe { DestroyIcon(icon) }, 0);
    }

    #[cfg(windows)]
    #[test]
    fn com_scope_can_initialize_and_uninitialize_on_test_thread() {
        // 真实 CoInitializeEx 在本测试线程上可重复初始化/反初始化（每次配对）。不创建任何窗口或角标。
        for _ in 0..2 {
            let scope = platform::ComScope::init().expect("测试线程应能初始化 COM");
            drop(scope);
        }
        // 校验 TaskbarList3 在当前环境可创建；不可用（如无 explorer/旧系统）也必须是结构化错误而非 panic。
        let _com = platform::ComScope::init().expect("测试线程应能初始化 COM");
        match platform::TaskbarList3::create() {
            Ok(_taskbar) => {}
            Err(DesktopError::TaskbarUnavailable { .. }) => {}
            Err(other) => panic!("TaskbarList3::create 只应返回 TaskbarUnavailable，实际：{other}"),
        }
    }
}
