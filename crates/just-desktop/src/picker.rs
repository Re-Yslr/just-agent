//! 原生文件选择器：`GetOpenFileNameW`（comdlg32），支持单选/多选与任意文件类型。

use std::path::PathBuf;

use crate::error::DesktopError;

/// 多选文件名缓冲区大小（UTF-16 码元数，64 KiB 字节）。足够容纳数百个长路径。
const FILE_BUFFER_UNITS: usize = 32 * 1024;

// 以下标志值来自 commdlg.h；这里用本地常量而不是 windows_sys（函数在非 Windows 目标上也要能编译/测试）。
const OFN_HIDEREADONLY: u32 = 0x0000_0004;
const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
const OFN_ALLOWMULTISELECT: u32 = 0x0000_0200;
const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
const OFN_EXPLORER: u32 = 0x0008_0000;

/// 打开系统原生「打开文件」对话框，返回用户选择的文件绝对路径。
///
/// * `hwnd` 为对话框的属主窗口（`HWND` 的 `isize`）；`0` 表示没有属主。非 0 且不是有效窗口时返回
///   [`DesktopError::InvalidWindow`]（不会弹出对话框）。
/// * `allow_multiple == true` 时允许一次选择多个文件（`OFN_ALLOWMULTISELECT | OFN_EXPLORER`）；
///   否则只允许单选。始终 `OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST`、不过滤文件类型（任意文件）、
///   带 `OFN_NOCHANGEDIR`（不改变调用进程的当前目录）。
/// * 用户取消或关闭对话框 → `Ok(Vec::new())`（与真正的对话框错误区分）。
/// * 对话框失败 → [`DesktopError::FileDialog`]，错误码来自 `CommDlgExtendedError` 并带中文说明。
/// * 返回顺序与用户选择顺序/对话框返回顺序一致；返回值已由对话框规范化为绝对路径。
/// * `GetOpenFileNameW` 不需要调用方初始化 COM；本函数不初始化 COM，也不改变线程的单元状态。
/// * 这是模态对话框，属于真实交互：单元测试只覆盖标志位与结果解析，不调用本函数弹窗。
pub fn pick_files(hwnd: isize, allow_multiple: bool) -> Result<Vec<PathBuf>, DesktopError> {
    #[cfg(windows)]
    {
        pick_files_windows(hwnd, allow_multiple)
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, allow_multiple);
        Err(DesktopError::PlatformUnsupported("pick_files（原生文件选择器）"))
    }
}

/// 单选/多选的 `OPENFILENAMEW.Flags`。
fn dialog_flags(allow_multiple: bool) -> u32 {
    let base = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_HIDEREADONLY;
    if allow_multiple { base | OFN_ALLOWMULTISELECT } else { base }
}

/// 把 UTF-16 选择缓冲切成 NUL 分隔的非空段（遇到连续 NUL 即结束）。
fn split_nul_terminated(buffer: &[u16]) -> Vec<&[u16]> {
    let mut segments = Vec::new();
    let mut start = 0_usize;
    while start < buffer.len() {
        if buffer[start] == 0 {
            break;
        }
        let end =
            buffer[start..].iter().position(|unit| *unit == 0).map_or(buffer.len(), |offset| start + offset);
        segments.push(&buffer[start..end]);
        if end >= buffer.len() {
            break;
        }
        start = end + 1;
    }
    segments
}

/// 解析 `GetOpenFileNameW` 写回的缓冲。
///
/// * 单选（或 `OFN_EXPLORER` 下的多选只选中一个文件）：缓冲里只有一个完整路径；
/// * 多选多个文件：`目录\0文件名1\0文件名2\0\0`，返回 `目录\文件名N`。
fn parse_selection(buffer: &[u16]) -> Vec<PathBuf> {
    let segments = split_nul_terminated(buffer);
    let mut iter = segments.into_iter();
    let Some(first) = iter.next() else {
        return Vec::new();
    };
    let first = String::from_utf16_lossy(first);
    let names: Vec<String> = iter.map(String::from_utf16_lossy).collect();
    if names.is_empty() {
        return vec![PathBuf::from(first)];
    }
    let base = PathBuf::from(first);
    names.into_iter().map(|name| base.join(name)).collect()
}

/// `CommDlgExtendedError` 错误码的中文说明。
fn describe_dialog_error(code: u32) -> &'static str {
    match code {
        0x0001 => "对话框结构体大小不正确（CDERR_STRUCTSIZE）",
        0x0002 => "对话框初始化失败（CDERR_INITIALIZATION）",
        0x0003 => "找不到对话框模板（CDERR_NOTEMPLATE）",
        0x0004 => "缺少实例句柄（CDERR_NOHINSTANCE）",
        0x0005 => "加载字符串资源失败（CDERR_LOADSTRFAILURE）",
        0x0006 => "查找资源失败（CDERR_FINDRESFAILURE）",
        0x0007 => "加载资源失败（CDERR_LOADRESFAILURE）",
        0x0008 => "锁定资源失败（CDERR_LOCKRESFAILURE）",
        0x0009 => "内存分配失败（CDERR_MEMALLOCFAILURE）",
        0x000A => "锁定内存失败（CDERR_MEMLOCKFAILURE）",
        0x000B => "对话框钩子无效（CDERR_NOHOOK）",
        0x000C => "注册窗口消息失败（CDERR_REGISTERMSGFAIL）",
        0x3001 => "文件对话框子类化失败（FNERR_SUBCLASSFAILURE）",
        0x3002 => "文件名无效（FNERR_INVALIDFILENAME）",
        0x3003 => "文件名缓冲区太小（FNERR_BUFFERTOOSMALL）",
        _ => "未知文件对话框错误",
    }
}

#[cfg(windows)]
fn pick_files_windows(hwnd: isize, allow_multiple: bool) -> Result<Vec<PathBuf>, DesktopError> {
    use std::mem::size_of;

    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Controls::Dialogs::{CommDlgExtendedError, GetOpenFileNameW, OPENFILENAMEW};

    if hwnd != 0 {
        crate::window::validate_window(hwnd)?;
    }

    let mut buffer = vec![0_u16; FILE_BUFFER_UNITS];
    let filter: Vec<u16> = "所有文件 (*.*)\0*.*\0\0".encode_utf16().collect();
    let title: Vec<u16> = "选择文件\0".encode_utf16().collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd as HWND,
        lpstrFilter: filter.as_ptr(),
        nFilterIndex: 1,
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as u32,
        lpstrTitle: title.as_ptr(),
        Flags: dialog_flags(allow_multiple),
        ..OPENFILENAMEW::default()
    };
    // SAFETY: `ofn` 的指针字段都指向本函数内仍存活的缓冲；GetOpenFileNameW 是模态对话框，
    // 会阻塞直到用户选择或取消。仅在真实调用路径执行，单元测试不会调用本函数。
    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        // SAFETY: CommDlgExtendedError 无参数，返回当前线程最近一次通用对话框错误码。
        let code = unsafe { CommDlgExtendedError() };
        if code == 0 {
            // 用户取消或关闭对话框：不是错误。
            return Ok(Vec::new());
        }
        return Err(DesktopError::FileDialog { code, message: describe_dialog_error(code).to_owned() });
    }
    Ok(parse_selection(&buffer))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16_z(text: &str) -> Vec<u16> {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.push(0);
        units
    }

    #[test]
    fn flags_allow_arbitrary_files_and_differ_only_by_multiselect() {
        let single = dialog_flags(false);
        let multi = dialog_flags(true);
        assert_eq!(single & OFN_FILEMUSTEXIST, OFN_FILEMUSTEXIST);
        assert_eq!(single & OFN_PATHMUSTEXIST, OFN_PATHMUSTEXIST);
        assert_eq!(single & OFN_EXPLORER, OFN_EXPLORER);
        assert_eq!(single & OFN_NOCHANGEDIR, OFN_NOCHANGEDIR);
        assert_eq!(single & OFN_HIDEREADONLY, OFN_HIDEREADONLY);
        assert_eq!(single & OFN_ALLOWMULTISELECT, 0);
        assert_eq!(multi, single | OFN_ALLOWMULTISELECT);
        // 不限制文件类型：没有 OFN_* 以外的扩展名过滤标志，过滤器只有 *.*。
    }

    #[test]
    fn single_selection_buffer_parses_to_one_absolute_path() {
        let buffer = utf16_z("C:\\Users\\tester\\报告 2026.pdf");
        assert_eq!(parse_selection(&buffer), vec![PathBuf::from("C:\\Users\\tester\\报告 2026.pdf")]);
    }

    #[test]
    fn multi_selection_buffer_joins_directory_with_each_file() {
        let mut buffer: Vec<u16> = Vec::new();
        for part in ["C:\\work\\project", "a.txt", "b c.md", "检查结果.json", ""] {
            buffer.extend(part.encode_utf16());
            buffer.push(0);
        }
        buffer.extend([0_u16; 8]); // 对话框缓冲区的剩余部分
        let selected = parse_selection(&buffer);
        assert_eq!(
            selected,
            vec![
                PathBuf::from("C:\\work\\project\\a.txt"),
                PathBuf::from("C:\\work\\project\\b c.md"),
                PathBuf::from("C:\\work\\project\\检查结果.json"),
            ]
        );
    }

    #[test]
    fn multi_selection_with_single_file_is_plain_path() {
        // 仅一个完整路径（OFN_EXPLORER 多选模式下只选一个文件时的行为）。
        let buffer = utf16_z("D:\\data\\only-one.bin");
        assert_eq!(parse_selection(&buffer), vec![PathBuf::from("D:\\data\\only-one.bin")]);
    }

    #[test]
    fn empty_or_unterminated_buffers_are_handled_defensively() {
        assert!(parse_selection(&[]).is_empty());
        assert!(parse_selection(&[0_u16; 4]).is_empty());
        let unterminated: Vec<u16> = "C:\\x\\y.txt".encode_utf16().collect();
        assert_eq!(parse_selection(&unterminated), vec![PathBuf::from("C:\\x\\y.txt")]);
        // 多段但没有结尾双 NUL。
        let mut buffer: Vec<u16> = "C:\\d".encode_utf16().collect();
        buffer.push(0);
        buffer.extend("f.txt".encode_utf16());
        assert_eq!(parse_selection(&buffer), vec![PathBuf::from("C:\\d\\f.txt")]);
    }

    #[test]
    fn dialog_error_codes_map_to_chinese_messages() {
        for code in [0x0001, 0x0002, 0x0004, 0x000C, 0x3001, 0x3002, 0x3003] {
            let message = describe_dialog_error(code);
            assert!(!message.is_empty());
            assert!(
                message.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "错误 {code:#x} 缺少中文说明：{message}"
            );
        }
        assert!(describe_dialog_error(0x3003).contains("缓冲区"));
        assert!(describe_dialog_error(0x3002).contains("文件名无效"));
        assert_eq!(describe_dialog_error(0xdead), "未知文件对话框错误");
    }

    #[test]
    fn invalid_owner_handle_is_rejected_without_opening_a_dialog() {
        // 非 0 且不存在的句柄：必须先校验失败，绝不能弹出模态对话框。
        for allow_multiple in [false, true] {
            let error = pick_files(0x7fff_ffff, allow_multiple).expect_err("无效属主句柄应报错");
            assert!(matches!(error, DesktopError::InvalidWindow(h) if h == 0x7fff_ffff));
        }
    }
}
