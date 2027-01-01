//! Read-only Windows inspection: enumerate visible top-level windows and capture a window
//! to RGBA pixels (and PNG bytes). No input is injected here.

use crate::state::AppId;
use just_contracts::{ServiceError, ServiceResult};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Opaque native window handle value. Treat as an opaque identifier; do not construct from
/// arbitrary integers except in tests for invalid-window handling.
pub type WindowId = u64;

/// Screen rectangle in physical pixels (Win32 `RECT` converted to x/y/width/height).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl ScreenRect {
    pub const fn right(&self) -> i32 {
        self.x + self.width
    }

    pub const fn bottom(&self) -> i32 {
        self.y + self.height
    }

    pub const fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }
}

/// A visible top-level window. `exe_path`/`class_name` are queried on demand by
/// [`WindowInfo::app_id`], keeping this DTO small and JSON-friendly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: WindowId,
    pub title: String,
    pub process_name: String,
    pub pid: u32,
    pub rect: ScreenRect,
}

impl WindowInfo {
    /// Stable application identity for grant storage: executable path when resolvable,
    /// otherwise a process-name + window-class fallback. Pid is never part of the
    /// persistent identity because it changes between launches.
    pub fn app_id(&self) -> AppId {
        #[cfg(windows)]
        {
            if let Some(exe) = win::query_process_image_path(self.pid) {
                return AppId::from_exe_path(&exe);
            }
            if let Some(class) = win::window_class_name(self.id) {
                return AppId::from_window_identity(&self.process_name, &class);
            }
        }
        AppId::from_window_identity(&self.process_name, "")
    }
}

/// An in-memory RGBA8 screenshot (row-major, 4 bytes per pixel). PNG bytes are produced
/// lazily with [`CapturedScreenshot::to_png_bytes`] and can be written to disk with
/// [`CapturedScreenshot::save_png`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedScreenshot {
    pub window_id: WindowId,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl CapturedScreenshot {
    /// Encode this screenshot as PNG in memory.
    pub fn to_png_bytes(&self) -> ServiceResult<Vec<u8>> {
        use image::ImageEncoder;

        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| ServiceError::internal("截图尺寸过大"))?;
        if self.rgba.len() != expected {
            return Err(ServiceError::internal("截图像素缓冲区大小与尺寸不一致"));
        }
        let mut png = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new(&mut png);
        encoder
            .write_image(&self.rgba, self.width, self.height, image::ExtendedColorType::Rgba8)
            .map_err(|err| ServiceError::internal(format!("PNG 编码失败：{err}")))?;
        Ok(png)
    }

    /// Write the screenshot to a PNG file. The caller chooses the path.
    pub fn save_png(&self, path: impl AsRef<Path>) -> ServiceResult<()> {
        let png = self.to_png_bytes()?;
        std::fs::write(path.as_ref(), png)
            .map_err(|err| ServiceError::internal(format!("写入截图文件失败：{err}")))?;
        Ok(())
    }
}

/// Enumerate visible top-level windows on Windows. Returns an empty list when no visible
/// top-level window exists. Individual windows that fail inspection are skipped; the call
/// itself does not read pixels or inject input.
pub fn list_visible_top_level_windows() -> ServiceResult<Vec<WindowInfo>> {
    #[cfg(windows)]
    {
        win::list_visible_top_level_windows()
    }
    #[cfg(not(windows))]
    {
        Err(ServiceError::unavailable("窗口枚举仅支持 Windows"))
    }
}

/// Capture a visible (or valid but hidden) top-level window to RGBA pixels using only
/// read-only Windows GDI/DWM APIs (`PrintWindow` with a `BitBlt` fallback). No simulated
/// input is used. A missing or destroyed window returns a readable `NotFound` error.
pub fn capture_window_screenshot(window_id: WindowId) -> ServiceResult<CapturedScreenshot> {
    #[cfg(windows)]
    {
        win::capture_window_screenshot(window_id)
    }
    #[cfg(not(windows))]
    {
        let _ = window_id;
        Err(ServiceError::unavailable("窗口截图仅支持 Windows"))
    }
}

#[cfg(windows)]
mod win {
    use super::{CapturedScreenshot, ScreenRect, WindowId, WindowInfo};
    use just_contracts::{ServiceError, ServiceResult};
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::path::Path;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HDC, ReleaseDC, SRCCOPY, SelectObject,
    };
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GetClassNameW, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, PW_RENDERFULLCONTENT,
        WS_EX_TOOLWINDOW,
    };

    pub(super) fn list_visible_top_level_windows() -> ServiceResult<Vec<WindowInfo>> {
        let mut windows: Vec<WindowInfo> = Vec::new();
        let lparam = (&raw mut windows) as LPARAM;
        let ok = unsafe { EnumWindows(Some(enum_window_proc), lparam) };
        if ok == 0 {
            return Err(ServiceError::internal(format!(
                "EnumWindows 失败：{}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(windows)
    }

    unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        if hwnd.is_null() || unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }
        // Skip cloaked UWP/suspended windows.
        let mut cloaked: u32 = 0;
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED as u32,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            )
        };
        if hr >= 0 && cloaked != 0 {
            return 1;
        }
        // Skip tool windows (tray helpers etc.); they are not user-facing app windows.
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if ex_style & WS_EX_TOOLWINDOW != 0 {
            return 1;
        }
        let Some(rect) = window_rect(hwnd) else {
            return 1;
        };
        if rect.is_empty() {
            return 1;
        }
        let mut pid: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        let exe_path = query_process_image_path(pid);
        let process_name = exe_path
            .as_deref()
            .and_then(|path| Path::new(path).file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "unknown".to_string());
        let info =
            WindowInfo { id: hwnd as usize as WindowId, title: window_title(hwnd), process_name, pid, rect };
        if lparam == 0 {
            return 0;
        }
        let out = unsafe { &mut *(lparam as *mut Vec<WindowInfo>) };
        out.push(info);
        1
    }

    fn window_rect(hwnd: HWND) -> Option<ScreenRect> {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return None;
        }
        Some(ScreenRect {
            x: rect.left,
            y: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        })
    }

    fn window_title(hwnd: HWND) -> String {
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return String::new();
        }
        let mut buffer = vec![0u16; len as usize + 1];
        let copied = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
        if copied <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buffer[..copied as usize])
    }

    pub(super) fn window_class_name(window_id: WindowId) -> Option<String> {
        if window_id == 0 {
            return None;
        }
        let hwnd = window_id as usize as HWND;
        let mut buffer = [0u16; 256];
        let len = unsafe { GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
        if len <= 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buffer[..len as usize]))
    }

    pub(super) fn query_process_image_path(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let mut buffer = vec![0u16; 32768];
        let mut size = buffer.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size) };
        unsafe {
            CloseHandle(handle);
        }
        if ok == 0 || size == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buffer[..size as usize]))
    }

    struct ScreenDc(HDC);
    impl ScreenDc {
        fn new() -> Option<Self> {
            let dc = unsafe { GetDC(null_mut()) };
            (!dc.is_null()).then_some(Self(dc))
        }
    }
    impl Drop for ScreenDc {
        fn drop(&mut self) {
            unsafe {
                ReleaseDC(null_mut(), self.0);
            }
        }
    }

    struct MemDc(HDC);
    impl MemDc {
        fn new(reference: HDC) -> Option<Self> {
            let dc = unsafe { CreateCompatibleDC(reference) };
            (!dc.is_null()).then_some(Self(dc))
        }
    }
    impl Drop for MemDc {
        fn drop(&mut self) {
            unsafe {
                DeleteDC(self.0);
            }
        }
    }

    struct Bitmap(*mut c_void);
    impl Bitmap {
        fn new(reference: HDC, width: i32, height: i32) -> Option<Self> {
            let bitmap = unsafe { CreateCompatibleBitmap(reference, width, height) };
            (!bitmap.is_null()).then_some(Self(bitmap))
        }
    }
    impl Drop for Bitmap {
        fn drop(&mut self) {
            unsafe {
                DeleteObject(self.0);
            }
        }
    }

    pub(super) fn capture_window_screenshot(window_id: WindowId) -> ServiceResult<CapturedScreenshot> {
        if window_id == 0 {
            return Err(ServiceError::not_found("窗口不存在：0"));
        }
        let hwnd = window_id as usize as HWND;
        if unsafe { IsWindow(hwnd) } == 0 {
            return Err(ServiceError::not_found(format!("窗口不存在或已失效：{window_id}")));
        }
        let Some(rect) = window_rect(hwnd) else {
            return Err(ServiceError::not_found(format!("无法读取窗口区域：{window_id}")));
        };
        let width = rect.width;
        let height = rect.height;
        if width <= 0 || height <= 0 {
            return Err(ServiceError::invalid_input("窗口尺寸无效（可能已最小化）"));
        }
        let screen = ScreenDc::new().ok_or_else(|| ServiceError::unavailable("无法获取屏幕设备上下文"))?;
        let mem = MemDc::new(screen.0).ok_or_else(|| ServiceError::unavailable("无法创建内存设备上下文"))?;
        let bitmap = Bitmap::new(screen.0, width, height)
            .ok_or_else(|| ServiceError::unavailable("无法创建截图位图"))?;
        let previous = unsafe { SelectObject(mem.0, bitmap.0) };
        if previous.is_null() {
            return Err(ServiceError::unavailable("无法选择截图位图"));
        }

        let painted = unsafe { PrintWindow(hwnd, mem.0, PW_RENDERFULLCONTENT) } != 0;
        let drew = if painted {
            true
        } else {
            (unsafe { BitBlt(mem.0, 0, 0, width, height, screen.0, rect.x, rect.y, SRCCOPY) }) != 0
        };
        unsafe {
            SelectObject(mem.0, previous);
        }
        if !drew {
            return Err(ServiceError::unavailable(format!("窗口截图失败：{window_id}")));
        }

        let pixel_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| ServiceError::invalid_input("窗口尺寸过大"))?;
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; pixel_len];
        let lines = unsafe {
            GetDIBits(mem.0, bitmap.0, 0, height as u32, pixels.as_mut_ptr().cast(), &mut bmi, DIB_RGB_COLORS)
        };
        if lines == 0 {
            return Err(ServiceError::unavailable("读取窗口像素失败"));
        }
        // GDI gives BGRA with an undefined alpha byte; normalise to opaque RGBA.
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        Ok(CapturedScreenshot { window_id, width: width as u32, height: height as u32, rgba: pixels })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_encoding_works_on_in_memory_image() {
        let shot = CapturedScreenshot { window_id: 1, width: 1, height: 1, rgba: vec![255, 0, 0, 255] };
        let png = shot.to_png_bytes().unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert!(shot.to_png_bytes().unwrap().len() > 8);
        let bad = CapturedScreenshot { window_id: 1, width: 2, height: 2, rgba: vec![0; 3] };
        assert!(bad.to_png_bytes().is_err());
    }

    #[test]
    fn missing_window_returns_readable_error() {
        let err = capture_window_screenshot(0).unwrap_err();
        assert_eq!(err.code(), "not_found");
        assert!(!err.message().is_empty());
        let err = capture_window_screenshot(u64::MAX).unwrap_err();
        assert!(!err.message().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn visible_window_enumeration_is_resilient() {
        let windows = list_visible_top_level_windows().expect("EnumWindows should succeed");
        for window in &windows {
            assert_ne!(window.id, 0);
            assert!(!window.rect.is_empty(), "empty rect for {:?}", window.title);
            assert!(window.rect.right() >= window.rect.x);
            assert!(window.rect.bottom() >= window.rect.y);
        }
    }

    #[test]
    fn screen_rect_helpers() {
        let rect = ScreenRect { x: 10, y: 20, width: 30, height: 40 };
        assert_eq!(rect.right(), 40);
        assert_eq!(rect.bottom(), 60);
        assert!(!rect.is_empty());
        assert!(ScreenRect::default().is_empty());
    }

    #[test]
    fn window_app_id_fallback_never_uses_pid() {
        let first = WindowInfo {
            id: 0,
            title: String::new(),
            process_name: "demo.exe".to_string(),
            pid: 0,
            rect: ScreenRect::default(),
        };
        let second = WindowInfo {
            id: u64::MAX,
            title: String::new(),
            process_name: "demo.exe".to_string(),
            pid: u32::MAX,
            rect: ScreenRect::default(),
        };
        let first_id = first.app_id();
        let second_id = second.app_id();
        assert_eq!(first_id, second_id);
        assert_eq!(first_id.as_str(), "window:demo.exe");
        assert!(!first_id.as_str().contains("pid"));
    }
}
