//! 文件 Loader 的读取端口与系统实现，以及使用真实系统时间的 `Clock`。

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use just_contracts::{Clock, ServiceError};

/// 读取 Loader File 的 UTF-8 文本。
///
/// 引擎本身保持纯状态机：真实文件读取通过该端口注入，测试可提供确定性假件。
pub trait LoaderFileReader {
    /// 读取指定路径的完整 UTF-8 文本；失败返回带中文说明的 `ServiceError`。
    fn read_utf8(&self, path: &Path) -> Result<String, ServiceError>;
}

/// 使用 `std::fs` 的真实文件读取器。
#[derive(Debug, Default, Clone, Copy)]
pub struct StdLoaderFileReader;

impl LoaderFileReader for StdLoaderFileReader {
    fn read_utf8(&self, path: &Path) -> Result<String, ServiceError> {
        std::fs::read_to_string(path).map_err(|error| {
            ServiceError::invalid_input(format!("读取 Loader 文件 \"{}\" 失败：{error}", path.display()))
        })
    }
}

/// 系统毫秒时钟。
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }
}
