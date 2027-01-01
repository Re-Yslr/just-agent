//! 环境/Shell 设置：PowerShell 7 路径覆盖（`settings.shell.pwsh7_path`）。
//!
//! 空值表示自动发现；路径是否有效由宿主在保存前调用 `PwshService::discover(Some(path))`
//! 验证。本模块只负责持久化，不启动进程。

use just_contracts::ServiceResult;

use crate::keys::KEY_SHELL_PWSH7_PATH;
use crate::service::SettingsService;

impl SettingsService {
    /// 读取用户设置的 PowerShell 7 路径覆盖；未设置或为空返回 `None`（自动发现）。
    pub fn pwsh7_path_override(&self) -> ServiceResult<Option<String>> {
        let Some(raw) = self.read_setting(KEY_SHELL_PWSH7_PATH, "PowerShell 7 路径")? else {
            return Ok(None);
        };
        let value: Option<String> = serde_json::from_str(&raw).map_err(|error| {
            just_contracts::ServiceError::invalid_input(format!(
                "设置项「PowerShell 7 路径」的存储内容无法解析：{error}；请在设置中重新保存该项"
            ))
        })?;
        Ok(value.and_then(|path| {
            let trimmed = path.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }))
    }

    /// 读取路径覆盖；空值返回空字符串（便于设置页输入框直接绑定）。
    pub fn pwsh7_path(&self) -> ServiceResult<String> {
        Ok(self.pwsh7_path_override()?.unwrap_or_default())
    }

    /// 保存路径覆盖；空白字符串清除覆盖并恢复自动发现。
    ///
    /// 调用方应先验证路径（PowerShell 主版本必须为 7），验证失败时不得调用本方法。
    pub fn set_pwsh7_path(&self, path: &str) -> ServiceResult<()> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            self.remove_setting(KEY_SHELL_PWSH7_PATH)?;
            return Ok(());
        }
        self.write_json(KEY_SHELL_PWSH7_PATH, &trimmed, "PowerShell 7 路径")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use just_store::SqliteStore;

    #[test]
    fn pwsh7_path_override_roundtrip_and_whitespace_clears() {
        let dir = tempfile::tempdir().unwrap();
        let service = SettingsService::new(SqliteStore::open(dir.path().join("settings.sqlite")).unwrap());
        assert_eq!(service.pwsh7_path_override().unwrap(), None);
        assert_eq!(service.pwsh7_path().unwrap(), "");

        service.set_pwsh7_path("  C:\\Program Files\\PowerShell\\7\\pwsh.exe  ").unwrap();
        assert_eq!(
            service.pwsh7_path_override().unwrap().as_deref(),
            Some("C:\\Program Files\\PowerShell\\7\\pwsh.exe")
        );
        assert_eq!(service.pwsh7_path().unwrap(), "C:\\Program Files\\PowerShell\\7\\pwsh.exe");

        service.set_pwsh7_path("   ").unwrap();
        assert_eq!(service.pwsh7_path_override().unwrap(), None);
        assert_eq!(service.pwsh7_path().unwrap(), "");
    }
}
