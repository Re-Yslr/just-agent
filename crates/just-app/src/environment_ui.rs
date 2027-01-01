//! 环境页真实检测视图（PowerShell 7 / 原生内核 / Just / 当前模型命令工具状态 + pwsh7 路径设置）。

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    App, Context, Div, Entity, FocusHandle, Focusable, FontWeight, Render, Stateful, Window, div, px,
};
use just_chat_ui::{TextInput, TextInputEvent};
use just_ui::components::{self, BadgeTone, ButtonVariant};
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::theme::{Theme, ThemeMode};

use crate::runtime_wiring::{EnvironmentSnapshot, PwshEnvironmentStatus};

/// 环境页宿主（真实读取当前服务；保存走后台命令，避免阻塞 UI）。
pub trait EnvironmentHost: Send + Sync {
    fn snapshot(&self) -> EnvironmentSnapshot;
    fn submit_pwsh7_path(&self, path: String);
}

pub struct EnvironmentSettingsView {
    host: Arc<dyn EnvironmentHost>,
    theme: ThemeMode,
    snapshot: EnvironmentSnapshot,
    input: Entity<TextInput>,
    feedback: Option<(bool, String)>,
    pending_input: Option<String>,
    focus_handle: FocusHandle,
    _subscription: gpui::Subscription,
}

impl EnvironmentSettingsView {
    pub fn new(host: Arc<dyn EnvironmentHost>, theme: ThemeMode, cx: &mut Context<Self>) -> Self {
        let snapshot = host.snapshot();
        let initial_path = snapshot.pwsh7.override_path.clone();
        let input = cx.new(|cx| {
            TextInput::new("environment-pwsh7-path", "pwsh.exe 绝对路径（留空 = 自动发现）", theme, cx)
                .with_framed(true)
        });
        let subscription = cx.subscribe(&input, |this, _input, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Submitted) {
                this.save_from_input(cx);
            }
        });
        Self {
            host,
            theme,
            snapshot,
            input,
            feedback: None,
            pending_input: Some(initial_path),
            focus_handle: cx.focus_handle(),
            _subscription: subscription,
        }
    }

    /// 跟随应用主题切换（设置页内嵌视图与内部 TextInput 都需更新）。
    pub fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        self.theme = theme;
        self.input.update(cx, |input, cx| input.set_theme(theme, cx));
        cx.notify();
    }

    fn save_from_input(&mut self, cx: &mut Context<Self>) {
        let path = self.input.read(cx).content().trim().to_owned();
        self.host.submit_pwsh7_path(path);
        self.feedback = Some((true, "正在验证 PowerShell 7 路径…".to_owned()));
        cx.notify();
    }

    fn restore_automatic(&mut self, cx: &mut Context<Self>) {
        self.host.submit_pwsh7_path(String::new());
        self.feedback = Some((true, "正在恢复自动检测…".to_owned()));
        cx.notify();
    }

    /// 后台保存结果回填（由 just-app 收到 EnvironmentChanged 后调用）。
    pub fn apply_result(&mut self, message: Option<String>, error: Option<String>, cx: &mut Context<Self>) {
        self.snapshot = self.host.snapshot();
        self.pending_input = Some(self.snapshot.pwsh7.override_path.clone());
        if let Some(error) = error {
            self.feedback = Some((false, error));
        } else if let Some(message) = message {
            self.feedback = Some((true, message));
        }
        cx.notify();
    }

    fn render_row(&self, theme: &Theme, label: &str, value: String, value_muted: bool) -> Div {
        let c = theme.colors;
        div()
            .flex()
            .items_start()
            .justify_between()
            .gap(theme.spacing.md)
            .w_full()
            .py(theme.spacing.sm)
            .border_b_1()
            .border_color(c.border)
            .child(
                div()
                    .w(px(150.0))
                    .flex_none()
                    .text_size(theme.typography.sm)
                    .text_color(c.text_secondary)
                    .child(label.to_owned()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_align(gpui::TextAlign::Right)
                    .text_size(theme.typography.sm)
                    .text_color(if value_muted { c.text_muted } else { c.text_primary })
                    .font(if label == "PowerShell 7 路径" { fonts::mono_font() } else { fonts::ui_font() })
                    .child(value),
            )
    }

    fn render_pwsh_card(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let pwsh: &PwshEnvironmentStatus = &self.snapshot.pwsh7;
        let (status_badge, status_tone) = match pwsh.status.as_str() {
            "ready" => ("已验证", BadgeTone::Accent),
            "missing" => ("未找到", BadgeTone::Danger),
            "invalid" => ("无效 / 非 7", BadgeTone::Danger),
            _ => ("检测中", BadgeTone::Outline),
        };
        let mut card = div()
            .id("environment-pwsh7-card")
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .w_full()
            .p(theme.spacing.lg)
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border)
            .bg(c.surface);
        card = card.child(
            div()
                .flex()
                .items_center()
                .gap(theme.spacing.sm)
                .child(icons::icon(Icon::Terminal).text_color(c.text_secondary))
                .child(
                    div()
                        .flex_1()
                        .text_size(theme.typography.base)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child("工具链与命令环境"),
                )
                .child(components::badge(theme, status_badge, status_tone)),
        );
        let pwsh_path = pwsh.path.clone().unwrap_or_else(|| "—".to_owned());
        let pwsh_version = pwsh.version.clone().unwrap_or_else(|| "—".to_owned());
        let pwsh_source = pwsh.source_label.clone().unwrap_or_else(|| "—".to_owned());
        let pwsh_detail = pwsh.detail.clone().unwrap_or_else(|| "等待检测".to_owned());
        let using_override = pwsh.using_override;
        let override_path = pwsh.override_path.clone();
        card = card
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .pt(theme.spacing.xs)
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .child("PowerShell 7"),
                    )
                    .child(components::badge(
                        theme,
                        if using_override { "用户指定路径" } else { "自动发现" },
                        BadgeTone::Outline,
                    )),
            )
            .child(self.render_row(
                theme,
                "状态",
                format!("{status_badge} · {pwsh_detail}"),
                pwsh.status != "ready",
            ))
            .child(self.render_row(theme, "PowerShell 7 路径", pwsh_path, false))
            .child(self.render_row(theme, "版本", pwsh_version, false))
            .child(self.render_row(theme, "来源", pwsh_source, false));
        if using_override {
            card = card.child(self.render_row(theme, "覆盖路径", override_path, true));
        }
        // 路径输入 + 保存 / 恢复自动检测。
        card = card.child(
            div()
                .flex()
                .flex_col()
                .gap(theme.spacing.xs)
                .pt(theme.spacing.sm)
                .child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child("自定义 PowerShell 7 路径（留空 = 自动发现）"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(theme.spacing.xs)
                        .w_full()
                        .child(div().flex_1().min_w(px(220.0)).child(self.input.clone()))
                        .child(
                            components::button(theme, "environment-pwsh7-save", "保存", ButtonVariant::Primary)
                                .aria_label("保存并验证 PowerShell 7 路径")
                                .on_click(cx.listener(|this, _, _, cx| this.save_from_input(cx))),
                        )
                        .child(
                            components::button(
                                theme,
                                "environment-pwsh7-auto",
                                "恢复自动检测",
                                ButtonVariant::Secondary,
                            )
                            .aria_label("清除覆盖路径并恢复自动检测")
                            .on_click(cx.listener(|this, _, _, cx| this.restore_automatic(cx))),
                        ),
                )
                .child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_muted)
                        .child("留空即自动发现（PATH、Program Files 与当前用户安装位置）。保存时会实际运行版本探测，要求主版本为 7；失败会保留旧值并显示原因。"),
                ),
        );
        if let Some((ok, message)) = &self.feedback {
            let (bg, border, fg) = if *ok {
                (c.surface_muted, c.border, c.text_primary)
            } else {
                (c.danger_soft, c.danger, c.text_primary)
            };
            card = card.child(
                div()
                    .id("environment-pwsh7-feedback")
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .w_full()
                    .px(theme.spacing.md)
                    .py(theme.spacing.sm)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(border)
                    .bg(bg)
                    .text_size(theme.typography.xs)
                    .text_color(fg)
                    .child(icons::icon(if *ok { Icon::Info } else { Icon::ShieldAlert }).text_color(if *ok {
                        c.text_secondary
                    } else {
                        c.danger
                    }))
                    .child(div().flex_1().min_w(px(0.0)).child(message.clone())),
            );
        }
        // 执行内核与 Just 版本（原生 Rust 内核不再依赖 Node/pi 运行时）。
        card = card.child(
            div()
                .flex()
                .flex_col()
                .pt(theme.spacing.md)
                .child(components::divider(theme))
                .child(self.render_row(theme, "执行内核", "原生 Rust 内核（just-kernel）".to_owned(), false))
                .child(self.render_row(theme, "Just", self.snapshot.just_version.clone(), false)),
        );
        card
    }

    fn render_model_tools_card(&self, theme: &Theme) -> Stateful<Div> {
        let c = theme.colors;
        let blocked = self.snapshot.command_tool_blocked;
        div()
            .id("environment-model-command-tools")
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .w_full()
            .p(theme.spacing.lg)
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(if blocked { c.danger } else { c.border })
            .bg(c.surface)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(icons::icon(Icon::Shield).text_color(c.text_secondary))
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme.typography.base)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("当前模型命令工具"),
                    )
                    .child(components::badge(
                        theme,
                        if blocked { "已阻止发送" } else { "PowerShell 7（强制）" },
                        if blocked { BadgeTone::Danger } else { BadgeTone::Accent },
                    )),
            )
            .child(
                div()
                    .text_size(theme.typography.sm)
                    .text_color(c.text_primary)
                    .child(self.snapshot.command_tool_status.clone()),
            )
            .child(
                div()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_secondary)
                    .child("Windows 上所有 Agent 会话（普通聊天 / 工作流 Agent / 子代理）的唯一 shell 工具 bash 强制使用 PowerShell 7（-NoProfile）；缺失 PowerShell 7 时宿主阻止发送，绝不回退 Windows PowerShell 5.1 或 Git Bash。"),
            )
    }

    fn render_readonly_info(&self, theme: &Theme) -> Stateful<Div> {
        let c = theme.colors;
        let row = |label: &str, value: String| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.lg)
                .w_full()
                .px(theme.spacing.md)
                .py(theme.spacing.sm)
                .child(
                    div().text_size(theme.typography.sm).text_color(c.text_secondary).child(label.to_owned()),
                )
                .child(div().text_size(theme.typography.sm).text_color(c.text_primary).child(value))
        };
        div()
            .id("environment-runtime-info")
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .w_full()
            .p(theme.spacing.lg)
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .px(theme.spacing.md)
                    .child(icons::icon(Icon::Info).text_color(c.text_secondary))
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme.typography.base)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("只读运行信息"),
                    )
                    .child(components::badge(theme, "只读", BadgeTone::Outline)),
            )
            .child(row("平台", format!("{} / {}", self.snapshot.os, self.snapshot.arch)))
            .child(row("Just 版本", format!("v{}", self.snapshot.app_version)))
            .child(
                div()
                    .px(theme.spacing.md)
                    .pt(theme.spacing.xs)
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child("按工作区配置环境变量仍未实现：本页不提供假开关或假数据，仅展示真实工具链检测与 PowerShell 7 路径设置。"),
            )
    }
}

impl Focusable for EnvironmentSettingsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for EnvironmentSettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_mode(self.theme);
        let c = theme.colors;
        if let Some(text) = self.pending_input.take() {
            let focused = self.input.read(cx).focus_handle(cx).is_focused(window);
            if !focused {
                self.input.update(cx, |input, cx| input.set_content(text, window, cx));
            }
        }
        let _ = self.focus_handle;
        div()
            .id("environment-settings-view")
            .debug_selector(|| "environment-settings-view".to_string())
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .w_full()
            .min_w(px(0.0))
            .text_color(c.text_primary)
            .child(self.render_pwsh_card(&theme, cx))
            .child(self.render_model_tools_card(&theme))
            .child(self.render_readonly_info(&theme))
    }
}
