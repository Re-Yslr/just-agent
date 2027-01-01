//! 凭据引用解析：环境变量或 Windows 凭据管理器（只读，不落盘、不写日志）。

use just_contracts::CredentialRef;

/// 根据凭据引用读取真正的密钥文本。
pub fn resolve_credential(reference: &CredentialRef) -> Result<String, String> {
    match reference {
        CredentialRef::Environment { variable } => std::env::var(variable)
            .map_err(|_| format!("环境变量 {variable} 未设置或不可读取，无法取得 API Key")),
        CredentialRef::WindowsCredentialManager { target } => read_windows_credential(target),
    }
}

/// 读取 Windows 凭据管理器中的通用凭据。
pub fn read_windows_credential(target: &str) -> Result<String, String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Credentials::{
            CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
        };
        let wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
        let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: 传入宽字符串以 NUL 结尾；成功时 CredReadW 分配 CREDENTIALW，必须用 CredFree 释放。
        let ok = unsafe { CredReadW(wide.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
        if ok == 0 || credential.is_null() {
            return Err(format!(
                "Windows 凭据管理器中找不到凭据「{target}」（{}）",
                std::io::Error::last_os_error()
            ));
        }
        let text = unsafe {
            let entry = &*credential;
            let bytes = if entry.CredentialBlob.is_null() || entry.CredentialBlobSize == 0 {
                &[][..]
            } else {
                std::slice::from_raw_parts(entry.CredentialBlob, entry.CredentialBlobSize as usize)
            };
            let value = String::from_utf8_lossy(bytes).into_owned();
            CredFree(credential as *const _);
            value
        };
        if text.is_empty() {
            return Err(format!("Windows 凭据「{target}」内容为空"));
        }
        Ok(text)
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        Err("当前平台不支持 Windows 凭据管理器".to_owned())
    }
}
