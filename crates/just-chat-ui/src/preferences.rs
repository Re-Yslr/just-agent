//! 聊天界面偏好与发送模式（纯 UI 状态，由宿主 JA-31 通过 `ChatView::with_preferences` 传入）。

use std::collections::HashSet;

/// 发送模式（UI 侧枚举；与后端 `SendMode` 对应，本票不依赖后端类型）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SendModeUi {
    /// 引导：运行中插话（产品默认）。
    #[default]
    Steer,
    /// 排队：当前回合结束后再发送。
    FollowUp,
}

impl SendModeUi {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Steer => "引导",
            Self::FollowUp => "排队",
        }
    }

    /// 中文说明。
    pub const fn description_zh(self) -> &'static str {
        match self {
            Self::Steer => "运行中发送会引导当前回合（插话）",
            Self::FollowUp => "运行中发送会排到当前回合结束后",
        }
    }

    /// 切换到另一模式。
    pub const fn toggled(self) -> Self {
        match self {
            Self::Steer => Self::FollowUp,
            Self::FollowUp => Self::Steer,
        }
    }
}

/// 聊天界面偏好。
///
/// 默认值取自用户已确认的产品细节：默认引导发送、`Enter` 换行 / `Shift+Enter` 发送、
/// 智能列表续写开启、均衡平滑流式、常规（非全屏）输入区。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatPreferences {
    /// 默认发送模式：引导（Steer）。
    pub default_send_mode: SendModeUi,
    /// `true`（默认）：Enter 换行、Shift+Enter 发送；`false`：Enter 发送、Shift+Enter 换行。
    pub enter_for_newline: bool,
    /// 列表项按 Enter 换行时自动续写 `- `、`1. `、`- [ ] ` 标记。
    pub smart_list: bool,
    /// 输入区默认全屏。
    pub composer_fullscreen: bool,
    /// 平滑流式显示（均衡）。
    pub smooth_stream: bool,
    /// 收藏的模型引用（`ModelSpec.id`）。
    pub favorite_models: Vec<String>,
    /// 上下文自动压缩开关（默认开启）。
    pub auto_compaction: bool,
    /// 上下文自动压缩阈值（占上下文窗口百分比，默认 80）。
    pub compaction_threshold: u8,
}

impl Default for ChatPreferences {
    fn default() -> Self {
        Self {
            default_send_mode: SendModeUi::Steer,
            enter_for_newline: true,
            smart_list: true,
            composer_fullscreen: false,
            smooth_stream: true,
            favorite_models: Vec::new(),
            auto_compaction: true,
            compaction_threshold: 80,
        }
    }
}

impl ChatPreferences {
    /// 默认偏好（引导 / Enter 换行 / 智能列表 / 均衡平滑流式 / 非全屏）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 设置默认发送模式。
    pub fn with_default_send_mode(mut self, mode: SendModeUi) -> Self {
        self.default_send_mode = mode;
        self
    }

    /// 设置 Enter 行为（`true` 为 Enter 换行 / Shift+Enter 发送）。
    pub fn with_enter_for_newline(mut self, enabled: bool) -> Self {
        self.enter_for_newline = enabled;
        self
    }

    /// 是否启用智能列表续写。
    pub fn with_smart_list(mut self, enabled: bool) -> Self {
        self.smart_list = enabled;
        self
    }

    /// 设置输入区默认是否全屏。
    pub fn with_composer_fullscreen(mut self, fullscreen: bool) -> Self {
        self.composer_fullscreen = fullscreen;
        self
    }

    /// 是否启用平滑流式显示。
    pub fn with_smooth_stream(mut self, enabled: bool) -> Self {
        self.smooth_stream = enabled;
        self
    }

    /// 设置收藏模型列表（会去重并保持顺序）。
    pub fn with_favorite_models(mut self, models: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let mut seen = HashSet::new();
        self.favorite_models = models
            .into_iter()
            .map(Into::into)
            .filter(|model| !model.trim().is_empty())
            .filter(|model| seen.insert(model.clone()))
            .collect();
        self
    }

    /// 设置上下文自动压缩开关。
    pub fn with_auto_compaction(mut self, enabled: bool) -> Self {
        self.auto_compaction = enabled;
        self
    }

    /// 设置上下文自动压缩阈值（百分比，夹取到 10–95）。
    pub fn with_compaction_threshold(mut self, percent: u8) -> Self {
        self.compaction_threshold = percent.clamp(10, 95);
        self
    }
}
