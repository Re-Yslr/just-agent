//! Hook 信任记录与状态计算。

use serde::{Deserialize, Serialize};

/// 存储于 `app_settings` 的 `hooks.state.<key>` JSON。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookTrustRecord {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub trusted_hash: Option<String>,
}

fn default_enabled() -> bool {
    true
}

impl Default for HookTrustRecord {
    fn default() -> Self {
        Self { enabled: true, trusted_hash: None }
    }
}

impl HookTrustRecord {
    /// 当前定义对应的信任状态。
    pub fn status(&self, current_hash: &str) -> HookTrustStatus {
        match self.trusted_hash.as_deref() {
            Some(hash) if hash == current_hash => HookTrustStatus::Trusted,
            Some(_) => HookTrustStatus::Modified,
            None => HookTrustStatus::New,
        }
    }

    /// 信任当前定义。
    pub fn trust(&mut self, current_hash: &str) {
        self.trusted_hash = Some(current_hash.to_owned());
    }

    /// 是否可执行：启用且哈希完全匹配。
    pub fn is_runnable(&self, current_hash: &str) -> bool {
        self.enabled && self.status(current_hash) == HookTrustStatus::Trusted
    }
}

/// 单个 hook 的信任状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookTrustStatus {
    New,
    Modified,
    Trusted,
}

impl HookTrustStatus {
    /// 稳定字符串标识。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Modified => "modified",
            Self::Trusted => "trusted",
        }
    }

    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::New => "待审查（新）",
            Self::Modified => "待审查（已修改）",
            Self::Trusted => "已信任",
        }
    }
}
