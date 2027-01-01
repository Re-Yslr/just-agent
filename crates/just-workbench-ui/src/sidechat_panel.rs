//! 侧边对话面板：气泡列表、输入框与「保存为主会话」按钮。

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, FontWeight, Render, Window, div, px};
use just_contracts::{ServiceError, ServiceResult};
use just_ui::components::{self, BadgeTone, ButtonVariant};
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::motion::{self, MotionSpeed, RevealSpec};
use just_ui::theme::{Theme, ThemeMode};

use crate::host::WorkbenchHost;
use crate::text_input::WorkbenchTextInput;

/// 侧边对话气泡的说话方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidechatRole {
    /// 用户消息。
    User,
    /// 助手消息。
    Assistant,
}

impl SidechatRole {
    /// 中文角色名。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::User => "你",
            Self::Assistant => "助手",
        }
    }
}

/// 一条侧边对话气泡。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidechatMessage {
    /// 说话方。
    pub role: SidechatRole,
    /// 消息文本。
    pub text: String,
}

impl SidechatMessage {
    /// 用户气泡。
    pub fn user(text: impl Into<String>) -> Self {
        Self { role: SidechatRole::User, text: text.into() }
    }

    /// 助手气泡。
    pub fn assistant(text: impl Into<String>) -> Self {
        Self { role: SidechatRole::Assistant, text: text.into() }
    }
}

/// 可嵌入右侧「侧边对话」tab 的 GPUI 视图。
///
/// 视图持有本地气泡快照与输入框；发送消息与保存为主会话通过可注入的 `WorkbenchHost` 完成，
/// 不直接操作 pi 或数据库。输入框是真实的 GPUI 文本输入（支持中文输入法），提交按钮位于其右侧。
pub struct SidechatPanel {
    conversation_id: String,
    messages: Vec<SidechatMessage>,
    saved_as_main: bool,
    theme: ThemeMode,
    host: Option<Arc<dyn WorkbenchHost>>,
    last_error: Option<String>,
    input: Option<Entity<WorkbenchTextInput>>,
    reduce_motion: bool,
}

impl SidechatPanel {
    /// 用侧边对话 id 与初始气泡创建面板。
    pub fn new(conversation_id: impl Into<String>, messages: Vec<SidechatMessage>) -> Self {
        Self {
            conversation_id: conversation_id.into(),
            messages,
            saved_as_main: false,
            theme: ThemeMode::default(),
            host: None,
            last_error: None,
            input: None,
            reduce_motion: false,
        }
    }

    /// 设置主题。
    pub fn with_theme(mut self, theme: ThemeMode) -> Self {
        self.theme = theme;
        self
    }

    /// Disable or enable short bubble reveal transitions (defaults to enabled).
    pub fn with_reduce_motion(mut self, reduce_motion: bool) -> Self {
        self.reduce_motion = reduce_motion;
        self
    }

    /// Whether short local transitions are enabled.
    pub fn motion_enabled(&self) -> bool {
        !self.reduce_motion
    }

    /// Short eased reveal used by the view; `None` when reduce_motion is on.
    pub fn reveal_spec(&self, speed: MotionSpeed, rise_px: f32) -> Option<RevealSpec> {
        RevealSpec::rise(&Theme::for_mode(self.theme), speed, self.reduce_motion, rise_px)
    }

    /// 注入宿主回调。
    pub fn with_host(mut self, host: Arc<dyn WorkbenchHost>) -> Self {
        self.host = Some(host);
        self
    }

    /// 设置是否已经保存为主会话（用于宿主推回权威状态）。
    pub fn with_saved_as_main(mut self, saved_as_main: bool) -> Self {
        self.saved_as_main = saved_as_main;
        self
    }

    /// 当前侧边对话 id。
    pub fn conversation_id(&self) -> &str {
        &self.conversation_id
    }

    /// 当前气泡快照。
    pub fn messages(&self) -> &[SidechatMessage] {
        &self.messages
    }

    /// 是否已经保存为主会话。
    pub fn is_saved_as_main(&self) -> bool {
        self.saved_as_main
    }

    /// 当前主题模式。
    pub fn theme_mode(&self) -> ThemeMode {
        self.theme
    }

    /// 最近一次错误。
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// 替换本地消息快照（宿主推回）。
    pub fn set_messages(&mut self, messages: Vec<SidechatMessage>) {
        self.messages = messages;
    }

    /// 更新“是否已保存为主会话”状态。
    pub fn set_saved_as_main(&mut self, saved_as_main: bool) {
        self.saved_as_main = saved_as_main;
    }

    /// 更新主题并重绘。
    pub fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        self.theme = theme;
        if let Some(input) = &self.input {
            input.update(cx, |input, cx| input.set_theme(theme, cx));
        }
        cx.notify();
    }

    /// 追加一条助手（或用户）气泡；不调用宿主。
    pub fn receive_message(&mut self, role: SidechatRole, text: impl Into<String>) {
        self.messages.push(SidechatMessage { role, text: text.into() });
    }

    /// 发送用户消息：经宿主发送成功后追加本地用户气泡；空白消息被拒绝。
    pub fn send_message(&mut self, text: &str) -> ServiceResult<()> {
        let text = text.trim();
        if text.is_empty() {
            return self.fail(ServiceError::invalid_input("消息不能为空"));
        }
        let Some(host) = self.host.clone() else {
            return self.fail(ServiceError::unavailable("未接入工作台宿主：无法发送侧边对话消息"));
        };
        match host.send_sidechat_message(&self.conversation_id, text) {
            Ok(()) => {
                self.messages.push(SidechatMessage::user(text));
                self.last_error = None;
                Ok(())
            }
            Err(error) => self.fail(error),
        }
    }

    /// 把当前侧边对话保存为主会话；成功后按钮状态变为「已保存为主会话」，重复调用幂等。
    pub fn save_as_main(&mut self) -> ServiceResult<()> {
        if self.saved_as_main {
            return Ok(());
        }
        let Some(host) = self.host.clone() else {
            return self.fail(ServiceError::unavailable("未接入工作台宿主：无法保存侧边对话为主会话"));
        };
        match host.save_sidechat_as_main(&self.conversation_id) {
            Ok(()) => {
                self.saved_as_main = true;
                self.last_error = None;
                Ok(())
            }
            Err(error) => self.fail(error),
        }
    }

    fn fail<T>(&mut self, error: ServiceError) -> ServiceResult<T> {
        self.last_error = Some(error.message().to_owned());
        Err(error)
    }

    fn ensure_input(&mut self, cx: &mut Context<Self>) -> Entity<WorkbenchTextInput> {
        if self.input.is_none() {
            let theme = self.theme;
            let input = cx.new(|cx| WorkbenchTextInput::new("输入侧边对话消息，点击发送提交", theme, cx));
            self.input = Some(input);
        }
        self.input.clone().expect("text input was just initialized")
    }

    fn render_bubble(&self, index: usize, message: &SidechatMessage, theme: &Theme) -> AnyElement {
        let c = theme.colors;
        let is_user = message.role == SidechatRole::User;
        let bubble = div()
            .max_w(px(340.0))
            .flex()
            .flex_col()
            .gap(theme.spacing.xxs)
            .p(theme.spacing.sm)
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(if is_user { c.accent } else { c.border })
            .bg(if is_user { c.accent_soft } else { c.surface })
            .text_color(c.text_primary)
            .text_size(theme.typography.sm)
            .child(
                div()
                    .text_color(c.text_muted)
                    .text_size(theme.typography.micro)
                    .child(message.role.label_zh()),
            )
            .child(div().child(message.text.clone()));
        let row = div()
            .id(format!("sidechat-bubble-{index}"))
            .flex()
            .w_full()
            .when(is_user, |row| row.justify_end())
            .when(!is_user, |row| row.justify_start())
            .child(bubble);
        motion::reveal(
            format!("sidechat-bubble-motion-{index}"),
            row,
            self.reveal_spec(MotionSpeed::Fast, 2.0),
        )
    }
}

impl Render for SidechatPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input = self.ensure_input(cx);
        let theme = Theme::for_mode(self.theme);
        let c = theme.colors;
        let saved = self.saved_as_main;

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.sm)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(icons::icon(Icon::Sparkles).text_color(c.text_secondary))
                    .child(
                        div()
                            .font(fonts::ui_font())
                            .text_size(theme.typography.lg)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("侧边对话"),
                    )
                    .child(components::badge(
                        &theme,
                        if saved { "已保存为主会话" } else { "侧边" },
                        if saved { BadgeTone::Accent } else { BadgeTone::Outline },
                    )),
            )
            .child(
                components::button(
                    &theme,
                    "sidechat-save-as-main",
                    if saved { "已保存为主会话" } else { "保存为主会话" },
                    if saved { ButtonVariant::Ghost } else { ButtonVariant::Secondary },
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let _ = this.save_as_main();
                    cx.notify();
                })),
            );

        let mut message_list = div().flex().flex_col().gap(theme.spacing.sm).w_full();
        if self.messages.is_empty() {
            message_list = message_list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .py(px(32.0))
                    .text_color(c.text_muted)
                    .text_size(theme.typography.sm)
                    .child("侧边对话还没有消息，从一个问题开始"),
            );
        } else {
            for (index, message) in self.messages.iter().enumerate() {
                message_list = message_list.child(self.render_bubble(index, message, &theme));
            }
        }

        let composer = div()
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .w_full()
            .child(div().flex_1().min_w(px(0.0)).child(input))
            .child(
                components::button_with_icon(
                    &theme,
                    "sidechat-send",
                    "发送",
                    Icon::ArrowUp,
                    ButtonVariant::Primary,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    let text = this
                        .input
                        .as_ref()
                        .map(|input| input.read(cx).content().trim().to_owned())
                        .unwrap_or_default();
                    let succeeded = this.send_message(&text).is_ok();
                    if succeeded {
                        if let Some(input) = this.input.clone() {
                            input.update(cx, |input, cx| input.clear(window, cx));
                        }
                    }
                    cx.notify();
                })),
            );

        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .gap(theme.spacing.md)
            .p(theme.spacing.lg)
            .bg(c.background)
            .text_color(c.text_primary)
            .font(fonts::ui_font())
            .text_size(theme.typography.sm)
            .child(header)
            .child(
                div()
                    .id("sidechat-message-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .child(message_list),
            );
        if let Some(error) = self.last_error.as_ref() {
            root = root.child(
                div()
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xs)
                    .rounded(theme.radii.sm)
                    .bg(c.danger_soft)
                    .text_color(c.danger)
                    .text_size(theme.typography.xs)
                    .child(error.clone()),
            );
        }
        root.child(composer)
    }
}
