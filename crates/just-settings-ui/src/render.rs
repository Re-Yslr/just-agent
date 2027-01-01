//! GPUI 渲染：设置页壳、导航、搜索、通用/外观/工作流占位/其他插槽/关于。

use gpui::prelude::*;
use gpui::{
    AnyElement, AnyView, App, Context, Div, ElementId, Entity, FontWeight, IntoElement, Pixels, Render,
    SharedString, Stateful, Window, canvas, div, px,
};
use just_ui::components::{self, BadgeTone, ButtonVariant};
use just_ui::icons::{self, Icon};
use just_ui::motion::{self, MotionSpeed, RevealSpec};
use just_ui::theme::{Theme, ThemeMode};

use crate::search::anchors;
use crate::state::SettingsPage;
use crate::text_input::SettingsTextInput;
use crate::types::{
    AppearanceMode, Density, FontSize, SETTINGS_VIEW_ID, SendModeUi, SettingsSection, SettingsToast,
    StartupBehavior,
};

/// 左侧分类导航宽度（逻辑像素）。
pub(crate) const NAV_WIDTH: f32 = 224.0;
/// 右侧分组内容的最大宽度；窄窗口下由 flex 布局收缩，不产生横向溢出。
pub(crate) const CONTENT_MAX_WIDTH: f32 = 760.0;
/// 最宽模态（提示词编辑器）的宽度。
pub(crate) const MODAL_MAX_WIDTH: f32 = 680.0;
/// 模态的最大高度；表单主体在内部滚动，头部与底部按钮固定。
pub(crate) const MODAL_MAX_HEIGHT: f32 = 540.0;
/// 模态遮罩的四周留白。
pub(crate) const MODAL_OVERLAY_PADDING: f32 = 16.0;
impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_inputs(window, cx);
        if let Some(anchor) = self.take_pending_scroll_anchor() {
            window.on_next_frame(move |window, cx| {
                anchor.scroll_to(window, cx);
                window.on_next_frame(|window, cx| {
                    window.refresh();
                    cx.refresh_windows();
                });
            });
        }
        if let Some(section) = self.take_pending_nav_scroll() {
            if let Some(index) = Self::nav_scroll_item_index(section) {
                self.nav_scroll.scroll_to_item(index);
            }
        }
        let theme = Theme::for_mode(self.theme);
        let c = theme.colors;
        let reduce_motion = self.preferences.appearance.reduce_motion;
        let base_px = self.preferences.appearance.font_size.base_px();
        let mut root = div()
            .id(SETTINGS_VIEW_ID)
            .debug_selector(|| "settings-root".to_string())
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(c.background)
            .text_color(c.text_primary)
            .font(just_ui::fonts::ui_font())
            .text_size(px(base_px));
        root = root.child(self.render_header(&theme, window, cx));
        if let Some(error) = self.load_error.clone() {
            root = root.child(
                div().w_full().px(theme.spacing.xl).pt(theme.spacing.md).child(error_banner(&theme, &error)),
            );
        }
        let right = if self.search_query.trim().is_empty() {
            self.render_active_section(&theme, window, cx)
        } else {
            self.render_search_results(&theme, cx)
        };
        let body = div()
            .flex()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .child(self.render_nav(&theme, cx))
            .child(vertical_divider(&theme))
            .child(div().flex_1().min_w(px(0.0)).min_h(px(0.0)).h_full().flex().flex_col().child(right));
        root = root.child(body);

        if self.provider_editor.is_some() {
            let modal = self.render_provider_editor(&theme, window, cx);
            root = root.child(motion::reveal(
                ("settings-modal-enter", 1u64),
                modal,
                settings_modal_reveal(&theme, reduce_motion),
            ));
        } else if self.model_editor.is_some() {
            let modal = self.render_model_editor(&theme, window, cx);
            root = root.child(motion::reveal(
                ("settings-modal-enter", 2u64),
                modal,
                settings_modal_reveal(&theme, reduce_motion),
            ));
        } else if self.prompt_editor.is_some() {
            let modal = self.render_prompt_editor(&theme, window, cx);
            root = root.child(motion::reveal(
                ("settings-modal-enter", 3u64),
                modal,
                settings_modal_reveal(&theme, reduce_motion),
            ));
        } else if self.confirm.is_some() {
            let modal = self.render_confirm_modal(&theme, cx);
            root = root.child(motion::reveal(
                ("settings-modal-enter", 4u64),
                modal,
                settings_modal_reveal(&theme, reduce_motion),
            ));
        }

        if let Some(toast) = self.toast.clone() {
            let toast_view = self.render_toast(&theme, &toast, cx);
            root = root.child(motion::reveal(
                ("settings-toast-enter", 0u64),
                toast_view,
                RevealSpec::fade(&theme, MotionSpeed::Fast, reduce_motion),
            ));
        }
        if let Some(probe) = self.probe_canvas("root") {
            root = root.child(probe);
        }
        root
    }
}

impl SettingsPage {
    pub(crate) fn probe_canvas(&self, name: impl Into<String>) -> Option<AnyElement> {
        let probe = self.layout_probe.clone()?;
        let name = name.into();
        Some(
            canvas(
                move |bounds, _window, _cx| {
                    probe.record(name.clone(), bounds);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .into_any_element(),
        )
    }

    pub(crate) fn active_anchor_probe(&self, anchor: &str) -> Option<AnyElement> {
        if self.highlighted_anchor.as_deref() == Some(anchor) {
            self.probe_canvas("active-anchor")
        } else {
            None
        }
    }

    /// 选中导航行的探针（仅布局验证程序安装探针时产生），用于断言选中项滚动可见。
    pub(crate) fn active_nav_probe(&self, section: SettingsSection) -> Option<AnyElement> {
        if self.active_section == section { self.probe_canvas("nav-active") } else { None }
    }

    /// A short, opacity-only highlight layer that replays whenever navigation advances the
    /// motion epoch. It is absolutely positioned so search jumps never change layout.
    pub(crate) fn highlight_layer(&self, theme: &Theme, anchor: &str, radius: Pixels) -> AnyElement {
        let overlay = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .rounded(radius)
            .bg(theme.colors.accent_soft)
            .debug_selector(|| "settings-active-anchor".to_string());
        motion::reveal(
            format!("settings-highlight-{anchor}-{}", self.motion_epoch),
            overlay,
            settings_highlight_reveal(theme, self.preferences.appearance.reduce_motion),
        )
    }

    fn prepare_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.inputs.contains_key("search") {
            self.ensure_input("search", "搜索所有设置（标题、说明、关键词）", cx);
            if !self.search_query.is_empty() {
                let value = self.search_query.clone();
                self.sync_input_value("search", &value, window, cx);
            }
        }
        if self.provider_editor.is_some()
            && [
                "provider.name",
                "provider.base_url",
                "provider.api_key",
                "provider.credential_name",
                "provider.model_id",
            ]
            .iter()
            .any(|key| !self.inputs.contains_key(*key))
        {
            self.sync_provider_inputs(window, cx);
        }
        if self.model_editor.is_some()
            && ["model.name", "model.model_id", "model.context_window", "model.max_output_tokens"]
                .iter()
                .any(|key| !self.inputs.contains_key(*key))
        {
            self.sync_model_inputs(window, cx);
        }
        if self.prompt_editor.is_some()
            && ["prompt.name", "prompt.description", "prompt.text"]
                .iter()
                .any(|key| !self.inputs.contains_key(*key))
        {
            self.sync_prompt_inputs(window, cx);
        }
        if !self.inputs.contains_key("personalization.signature") {
            self.ensure_input("personalization.signature", "写一句个性签名（显示在左下角，最多 80 字）", cx);
            let value = self.signature_draft.clone();
            self.sync_input_value("personalization.signature", &value, window, cx);
        }
    }

    fn render_header(&mut self, theme: &Theme, _window: &mut Window, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let signature = self.signature_draft.trim().to_owned();
        let signature_empty = signature.is_empty();
        let signature_label = if signature_empty { "未设置个性签名".to_owned() } else { signature };
        let signature_text = div()
            .min_w(px(0.0))
            .truncate()
            .text_size(theme.typography.lg)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if signature_empty { c.text_muted } else { c.text_primary })
            .child(signature_label);
        let title = if let Some(callback) = self.on_close.clone() {
            div().flex().items_center().min_w(px(0.0)).max_w(px(360.0)).child(
                div()
                    .id("settings-signature-home")
                    .min_w(px(0.0))
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xs)
                    .rounded(theme.radii.md)
                    .cursor_pointer()
                    .aria_label("个性签名，点击返回应用")
                    .hover(move |style| style.bg(c.hover))
                    .child(signature_text)
                    .on_click(cx.listener(move |_this, _, _, cx| {
                        callback();
                        cx.notify();
                    })),
            )
        } else {
            div().flex().items_center().min_w(px(0.0)).max_w(px(360.0)).child(signature_text)
        };
        let search_input = self.inputs.get("search").cloned();
        let mut search_row = div()
            .id("settings-search-box")
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .flex_1()
            .min_w(px(0.0))
            .max_w(px(420.0))
            .child(icons::icon(Icon::Search).text_color(c.text_muted));
        if let Some(input) = search_input {
            search_row = search_row.child(div().flex_1().min_w(px(0.0)).child(input));
        }
        if !self.search_query.is_empty() {
            search_row = search_row.child(
                components::icon_button(theme, "settings-search-clear", Icon::X)
                    .aria_label("清除搜索")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.clear_search();
                        this.sync_search_input(window, cx);
                        cx.notify();
                    })),
            );
        }
        let mut right =
            div().flex_1().flex().items_center().justify_end().gap(theme.spacing.md).child(search_row);
        if let Some(callback) = self.on_close.clone() {
            right = right.child(
                components::button_with_icon(
                    theme,
                    "settings-close",
                    "返回应用",
                    Icon::ArrowLeft,
                    ButtonVariant::Ghost,
                )
                .on_click(cx.listener(move |_this, _, _, cx| {
                    callback();
                    cx.notify();
                })),
            );
        }
        div()
            .w_full()
            .h(px(56.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(theme.spacing.xl)
            .px(theme.spacing.xl)
            .bg(c.background)
            .border_b_1()
            .border_color(c.border)
            .child(title)
            .child(right)
    }

    fn render_nav(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let reduce_motion = self.preferences.appearance.reduce_motion;
        // 跟踪滚动的容器直接子项：0 = 「分类」标签，1..=ALL.len() = 各分类行（用于 scroll_to_item）。
        let mut list = div()
            .id("settings-nav-scroll-inner")
            .debug_selector(|| "settings-nav-scroll-inner".to_string())
            .track_scroll(&self.nav_scroll)
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(theme.spacing.xxs)
            .p(theme.spacing.md);
        list = list.child(
            div()
                .flex_none()
                .px(theme.spacing.sm)
                .pt(theme.spacing.sm)
                .pb(theme.spacing.xs)
                .text_size(px(12.0))
                .text_color(c.text_muted)
                .child("分类"),
        );
        for section in SettingsSection::ALL {
            let selected = self.active_section == section;
            let icon_color = if selected { c.accent } else { c.text_muted };
            let text_color = if selected { c.text_primary } else { c.text_secondary };
            let row = div()
                .id(format!("settings-nav-{}", section.id()))
                .debug_selector(|| format!("settings-nav-row-{}", section.id()))
                .relative()
                .flex_none()
                .flex()
                .items_center()
                .gap(theme.spacing.sm)
                .h(px(34.0))
                .px(theme.spacing.sm)
                .rounded(theme.radii.md)
                .cursor_pointer()
                .when_some(self.active_nav_probe(section), |row, probe| row.child(probe))
                .hover(move |style| style.bg(c.hover))
                .when(selected, move |row| row.bg(c.selected))
                .child(icons::icon(section.icon()).text_color(icon_color))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(theme.typography.sm)
                        .text_color(text_color)
                        .child(section.label_zh()),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.clear_search();
                    this.highlighted_anchor = None;
                    this.pending_scroll_anchor = None;
                    this.set_active_section(section);
                    this.sync_search_input(window, cx);
                    cx.notify();
                }));
            let selected_key = if selected { 1u64 } else { 0u64 };
            list = list.child(motion::reveal(
                ("settings-nav-row", section as u64 * 2 + selected_key),
                row,
                RevealSpec::fade(theme, MotionSpeed::Fast, reduce_motion),
            ));
        }
        div()
            .w(px(NAV_WIDTH))
            .debug_selector(|| "settings-nav".to_string())
            .relative()
            .when_some(self.probe_canvas("nav"), |nav, probe| nav.child(probe))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(c.sidebar)
            .border_r_1()
            .border_color(c.border)
            .child(
                div()
                    .id("settings-nav-scroll")
                    .debug_selector(|| "settings-nav-scroll".to_string())
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .when_some(self.probe_canvas("nav-scroll"), |scroll, probe| scroll.child(probe))
                    .child(list),
            )
            .child(
                div()
                    .flex_none()
                    .px(theme.spacing.lg)
                    .py(theme.spacing.md)
                    .border_t_1()
                    .border_color(c.border)
                    .text_size(px(12.0))
                    .text_color(c.text_muted)
                    .child(format!("Just Agent v{}", self.about.version)),
            )
    }

    fn render_active_section(
        &self,
        theme: &Theme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut content = div()
            .debug_selector(|| "settings-content-inner".to_string())
            .relative()
            .when_some(self.probe_canvas("content"), |content, probe| content.child(probe))
            .w_full()
            .max_w(px(CONTENT_MAX_WIDTH))
            .flex()
            .flex_col()
            .gap(theme.spacing.xl)
            .px(theme.spacing.xxl)
            .py(theme.spacing.xl);
        if let Some(error) = self.section_error.clone() {
            content = content.child(error_banner(theme, &error));
        }
        content = match self.active_section {
            SettingsSection::General => content.child(self.render_general(theme, cx)),
            SettingsSection::Appearance => content.child(self.render_appearance(theme, cx)),
            SettingsSection::Config => content.child(self.render_config_section(theme, cx)),
            SettingsSection::Personalization => content.child(self.render_personalization(theme, cx)),
            SettingsSection::McpServers => content.child(self.render_mcp_section(theme, cx)),
            SettingsSection::Git | SettingsSection::Worktrees | SettingsSection::BrowserUse => {
                content.child(self.render_unavailable_section(theme, cx))
            }
            SettingsSection::Environment => content.child(self.render_environment_section(theme, cx)),
            SettingsSection::ComputerUse => content.child(self.render_computer_use_section(theme, cx)),
            SettingsSection::ArchivedConversations => content.child(self.render_archived_section(theme, cx)),
            SettingsSection::Notifications => content.child(self.render_notifications_section(theme, cx)),
            SettingsSection::Extensions => content.child(self.render_extensions_section(theme, cx)),
            SettingsSection::Hooks => content.child(self.render_hooks_section(theme, cx)),
            SettingsSection::About => content.child(self.render_about_section(theme)),
            // 兼容变体：set_active_section 已归一化，这里仅保证 match 完备与直接渲染安全。
            SettingsSection::ModelsProviders
            | SettingsSection::PromptPresets
            | SettingsSection::Permissions
            | SettingsSection::WorkflowDefaults => content.child(self.render_config_section(theme, cx)),
            SettingsSection::Other => content.child(self.render_extensions_section(theme, cx)),
        };
        let content = motion::reveal(
            format!("settings-section-body-{}-{}", self.active_section.id(), self.motion_epoch),
            content,
            settings_content_reveal(theme, self.preferences.appearance.reduce_motion),
        );
        div()
            .id("settings-content-viewport")
            .relative()
            .when_some(self.probe_canvas("scroll-viewport"), |wrapper, probe| wrapper.child(probe))
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .child(
                div()
                    .id("settings-content-scroll")
                    .debug_selector(|| "settings-content-scroll".to_string())
                    .track_scroll(&self.content_scroll)
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .h_full()
                    .overflow_y_scroll()
                    .w_full()
                    .flex()
                    .items_start()
                    .justify_center()
                    .child(content),
            )
    }

    fn render_search_results(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let grouped = self.grouped_search_results();
        let query = self.search_query.trim().to_owned();
        let mut content = div()
            .debug_selector(|| "settings-search-inner".to_string())
            .relative()
            .when_some(self.probe_canvas("search-content"), |content, probe| content.child(probe))
            .w_full()
            .max_w(px(CONTENT_MAX_WIDTH))
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .px(theme.spacing.xxl)
            .py(theme.spacing.xl);
        if grouped.is_empty() {
            content = content.child(
                card(theme)
                    .items_center()
                    .gap(theme.spacing.sm)
                    .py(theme.spacing.xxl)
                    .child(icons::icon(Icon::Search).text_color(c.text_muted))
                    .child(
                        div()
                            .text_size(theme.typography.base)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .child("没有找到匹配的设置"),
                    )
                    .child(div().text_size(theme.typography.sm).text_color(c.text_secondary).child(format!(
                        "没有与「{query}」匹配的设置项；试试更短的关键词，或从左侧分类浏览。"
                    ))),
            );
        } else {
            let total: usize = grouped.iter().map(|(_, entries)| entries.len()).sum();
            content = content.child(section_heading(
                theme,
                "搜索结果",
                &format!("共 {total} 项，按分类 > 设置项 列出。"),
            ));
            for (section, entries) in grouped {
                let mut group = card(theme).gap(theme.spacing.xs).p(theme.spacing.md);
                group = group.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .px(theme.spacing.sm)
                        .py(theme.spacing.xs)
                        .child(icons::icon(section.icon()).text_color(c.accent))
                        .child(
                            div()
                                .text_size(theme.typography.sm)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_primary)
                                .child(section.label_zh()),
                        ),
                );
                for result in entries {
                    let item = result.item.clone();
                    let item_id = item.id.clone();
                    let section = item.section;
                    let anchor = item.id.clone();
                    let row = div()
                        .id(format!("settings-search-result-{item_id}"))
                        .flex()
                        .flex_col()
                        .gap(theme.spacing.xxs)
                        .px(theme.spacing.sm)
                        .py(theme.spacing.sm)
                        .rounded(theme.radii.md)
                        .cursor_pointer()
                        .hover(move |style| style.bg(c.hover))
                        .child(
                            div()
                                .text_size(theme.typography.sm)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c.text_primary)
                                .child(item.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_secondary)
                                .child(item.description.clone()),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.navigate_to_anchor(section, anchor.clone());
                            this.sync_search_input(window, cx);
                            cx.notify();
                        }));
                    group = group.child(row);
                }
                content = content.child(group);
            }
        }
        div()
            .id("settings-search-viewport")
            .relative()
            .when_some(self.probe_canvas("search-viewport"), |wrapper, probe| wrapper.child(probe))
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .child(
                div()
                    .id("settings-search-scroll")
                    .debug_selector(|| "settings-search-scroll".to_string())
                    .track_scroll(&self.search_scroll)
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .h_full()
                    .overflow_y_scroll()
                    .w_full()
                    .flex()
                    .items_start()
                    .justify_center()
                    .child(motion::reveal(
                        ("settings-search-body", 0u64),
                        content,
                        settings_content_reveal(theme, self.preferences.appearance.reduce_motion),
                    )),
            )
    }

    fn render_toast(&self, theme: &Theme, toast: &SettingsToast, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("settings-toast")
            .absolute()
            .right(px(24.0))
            .bottom(px(24.0))
            .cursor_pointer()
            .child(components::toast(theme, toast.message.clone(), toast.kind))
            .on_click(cx.listener(|this, _, _, cx| {
                this.dismiss_toast();
                cx.notify();
            }))
    }

    fn render_general(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let mut rows = div().flex().flex_col();
        rows = rows.child(self.setting_row(
            theme,
            Some(anchors::GENERAL_LANGUAGE),
            "语言",
            "首版固定为简体中文；其他语言将在后续版本评估。",
            components::badge(theme, self.preferences.general.language.label_zh(), BadgeTone::Accent),
        ));
        rows = rows.child(divider(theme));
        let mut startup_controls = div().flex().items_center().gap(theme.spacing.xs);
        for value in StartupBehavior::ALL {
            let selected = self.preferences.general.startup == value;
            startup_controls = startup_controls.child(
                choice_button(
                    theme,
                    format!("settings-startup-{}", value.label_zh()),
                    value.label_zh(),
                    selected,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_startup_behavior(value);
                    cx.notify();
                })),
            );
        }
        rows = rows.child(self.setting_row(
            theme,
            Some(anchors::GENERAL_STARTUP),
            "启动行为",
            self.preferences.general.startup.description_zh(),
            startup_controls,
        ));
        rows = rows.child(divider(theme));
        let mut density_controls = div().flex().items_center().gap(theme.spacing.xs);
        for value in Density::ALL {
            let selected = self.preferences.general.density == value;
            density_controls = density_controls.child(
                choice_button(
                    theme,
                    format!("settings-density-{}", value.label_zh()),
                    value.label_zh(),
                    selected,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_density(value);
                    cx.notify();
                })),
            );
        }
        rows = rows.child(self.setting_row(
            theme,
            Some(anchors::GENERAL_DENSITY),
            "界面密度",
            self.preferences.general.density.description_zh(),
            density_controls,
        ));
        rows = rows.child(divider(theme));
        let mut send_mode_controls = div().flex().items_center().gap(theme.spacing.xs);
        for value in SendModeUi::ALL {
            let selected = self.preferences.general.default_send_mode == value;
            send_mode_controls = send_mode_controls.child(
                choice_button(
                    theme,
                    format!("settings-send-mode-{}", value.key()),
                    value.label_zh(),
                    selected,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_default_send_mode(value);
                    cx.notify();
                })),
            );
        }
        rows = rows.child(self.setting_row(
            theme,
            Some(anchors::GENERAL_DEFAULT_SEND_MODE),
            "默认发送行为",
            self.preferences.general.default_send_mode.description_zh(),
            send_mode_controls,
        ));
        rows = rows.child(divider(theme));
        rows = rows.child(self.setting_row(
            theme,
            Some(anchors::GENERAL_MINIMIZE_TO_TRAY),
            "关闭窗口时最小化到托盘",
            "开启后点击关闭按钮只隐藏到系统托盘，右键托盘图标可选择「打开」或「退出」；关闭此项后点击关闭按钮直接退出应用。",
            switch_control(
                theme,
                "settings-minimize-to-tray",
                self.preferences.general.minimize_to_tray,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let next = !this.preferences.general.minimize_to_tray;
                let _ = this.set_minimize_to_tray(next);
                cx.notify();
            })),
        ));
        rows = rows.child(divider(theme));
        rows = rows.child(
            self.setting_row(
                theme,
                Some(anchors::GENERAL_AUTO_COMPACTION),
                "自动压缩",
                "上下文占用达到阈值时自动压缩较早的历史消息；也可在输入区上方的上下文容量面板中快速切换。",
                switch_control(theme, "settings-auto-compaction", self.preferences.general.auto_compaction)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let next = !this.preferences.general.auto_compaction;
                        let _ = this.set_auto_compaction(next);
                        cx.notify();
                    })),
            ),
        );
        rows = rows.child(divider(theme));
        let mut threshold_controls = div().flex().items_center().gap(theme.spacing.xs);
        for percent in [50u8, 60, 70, 80, 90] {
            let selected = self.preferences.general.compaction_threshold == percent;
            threshold_controls = threshold_controls.child(
                choice_button(
                    theme,
                    format!("settings-compaction-threshold-{percent}"),
                    format!("{percent}%"),
                    selected,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_compaction_threshold(percent);
                    cx.notify();
                })),
            );
        }
        rows = rows.child(self.setting_row(
            theme,
            Some(anchors::GENERAL_COMPACTION_THRESHOLD),
            "压缩阈值",
            format!(
                "上下文占用达到该比例时自动压缩较早的历史消息（当前 {}%）；阈值越低越早压缩。",
                self.preferences.general.compaction_threshold
            ),
            threshold_controls,
        ));
        rows = rows.child(divider(theme));
        let default_prompt_name = match self.global_default_prompt.as_deref() {
            Some(id) => self
                .presets
                .iter()
                .find(|preset| preset.id == id)
                .map(|preset| preset.name.clone())
                .unwrap_or_else(|| id.to_owned()),
            None => "Just 默认（回退）".to_owned(),
        };
        let prompt_summary = format!(
            "当前默认 Agent 预设：{default_prompt_name}。已有对话不追改；可在配置 > Agent 预设 中设置全局/工作区默认。"
        );
        let mut prompt_controls = div().flex().items_center().gap(theme.spacing.xs);
        if self.global_default_prompt.is_some() {
            prompt_controls = prompt_controls.child(
                components::button(
                    theme,
                    "settings-general-clear-default-prompt",
                    "清除",
                    ButtonVariant::Ghost,
                )
                .h(theme.metrics.control)
                .on_click(cx.listener(|this, _, _, cx| {
                    let _ = this.set_global_default_prompt(None);
                    cx.notify();
                })),
            );
        }
        prompt_controls = prompt_controls.child(
            components::button(
                theme,
                "settings-goto-agent-presets",
                "管理 Agent 预设",
                ButtonVariant::Secondary,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.navigate_to_anchor(SettingsSection::Config, anchors::PROMPTS_DEFAULTS);
                this.sync_search_input(window, cx);
                cx.notify();
            })),
        );
        rows = rows.child(self.setting_row(
            theme,
            Some(anchors::GENERAL_DEFAULT_PROMPT),
            "默认 Agent 预设",
            prompt_summary,
            prompt_controls,
        ));
        rows = rows.child(divider(theme));
        // description_zh() already starts with the preset name; do not repeat it twice.
        let permission_text = format!(
            "{} {}",
            self.default_permission.description_zh(),
            if self.default_permission.asks_by_default() {
                "受限操作会请求审批。"
            } else {
                "普通操作默认不弹审批，请谨慎使用。"
            }
        );
        rows = rows.child(
            self.setting_row(
                theme,
                Some(anchors::GENERAL_DEFAULT_PERMISSION),
                "默认权限说明",
                &permission_text,
                components::button(theme, "settings-goto-permissions", "管理权限", ButtonVariant::Secondary)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.navigate_to_anchor(SettingsSection::Config, anchors::PERMISSIONS_DEFAULT);
                        this.sync_search_input(window, cx);
                        cx.notify();
                    })),
            ),
        );
        let mut page = div().flex().flex_col().gap(theme.spacing.lg);
        page = page.child(section_heading(
            theme,
            "常规",
            "控制默认行为、发送方式、Agent 预设与信息密度；修改立即保存并给出反馈。",
        ));
        page = page.child(card(theme).child(rows));
        page =
            page.child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(
                "通用/外观/个性化/通知偏好由宿主回调持久化；默认权限、Agent 预设与模型设置由 just-settings 服务持久化。",
            ));
        page
    }

    fn render_appearance(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let base_px = self.preferences.appearance.font_size.base_px();
        let mut rows = div().flex().flex_col();
        let mut theme_controls = div().flex().items_center().gap(theme.spacing.xs);
        for value in AppearanceMode::ALL {
            let selected = self.preferences.appearance.mode == value;
            theme_controls = theme_controls.child(
                choice_button(
                    theme,
                    format!("settings-theme-{}", value.label_zh()),
                    value.label_zh(),
                    selected,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_appearance_mode_in(value, cx);
                })),
            );
        }
        rows = rows.child(self.setting_row(
            theme,
            Some(anchors::APPEARANCE_THEME),
            "主题模式",
            "浅色、深色或跟随系统；跟随系统时由宿主通过 set_system_theme 推入系统主题。",
            theme_controls,
        ));
        rows = rows.child(divider(theme));
        let mut font_controls = div().flex().items_center().gap(theme.spacing.xs);
        for value in FontSize::ALL {
            let selected = self.preferences.appearance.font_size == value;
            let label = format!("{} {}px", value.label_zh(), value.base_px() as u32);
            font_controls = font_controls.child(
                choice_button(
                    theme,
                    format!("settings-font-{}", value.label_zh()),
                    label,
                    selected,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_font_size(value);
                    cx.notify();
                })),
            );
        }
        rows = rows.child(self.setting_row(
            theme,
            Some(anchors::APPEARANCE_FONT_SIZE),
            "字号",
            format!("设置页正文与行标题的基础字号；当前为 {base_px:.0}px。"),
            font_controls,
        ));
        rows = rows.child(divider(theme));
        let reduce_on = self.preferences.appearance.reduce_motion;
        rows = rows.child(self.setting_row(
            theme,
            Some(anchors::APPEARANCE_REDUCE_MOTION),
            "减少动态效果",
            "关闭非必要的过渡与动画；尊重系统或用户对低动态的偏好。",
            switch_control(theme, "settings-reduce-motion", reduce_on).on_click(cx.listener(
                |this, _, _, cx| {
                    let _ = this.set_reduce_motion(!this.preferences.appearance.reduce_motion);
                    cx.notify();
                },
            )),
        ));
        rows = rows.child(divider(theme));
        let timeline_expanded = self.preferences.appearance.timeline_default_expanded;
        rows = rows.child(self.setting_row(
            theme,
            Some(anchors::APPEARANCE_TIMELINE_DEFAULT_EXPANDED),
            "时间线默认展开",
            "开启后时间线默认展开；关闭后打开对话时默认收起，可随时手动展开。",
            switch_control(theme, "settings-timeline-default-expanded", timeline_expanded).on_click(
                cx.listener(|this, _, _, cx| {
                    let next = !this.preferences.appearance.timeline_default_expanded;
                    let _ = this.set_timeline_default_expanded(next);
                    cx.notify();
                }),
            ),
        ));
        div()
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .child(section_heading(
                theme,
                "外观",
                "选择主题、字号、动态效果与时间线默认展开；设置页只使用 just-ui 语义 token，不写死颜色。",
            ))
            .child(card(theme).child(rows))
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(format!(
                "当前页面主题：{} · 偏好模式：{}",
                theme.mode.label_zh(),
                self.preferences.appearance.mode.label_zh()
            )))
    }

    pub(crate) fn render_workflow_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let mut page = div().flex().flex_col().gap(theme.spacing.lg).child(section_heading(
            theme,
            "工作流默认项",
            "集中管理工作流的默认模型、权限与节点行为。",
        ));
        if let Some(extension) = self.extension_for_slot(crate::extension::slots::WORKFLOW_DEFAULTS) {
            page = page.child(self.render_extension_block(theme, extension, cx));
        } else {
            let highlighted = self.highlighted_anchor.as_deref() == Some(anchors::WORKFLOW_DEFAULTS);
            let scroll_anchor = self.anchor_scroll(anchors::WORKFLOW_DEFAULTS);
            let highlight =
                highlighted.then(|| self.highlight_layer(theme, anchors::WORKFLOW_DEFAULTS, theme.radii.lg));
            page = page.child(
                card(theme)
                    .id("settings-workflow-defaults-card")
                    .relative()
                    .when_some(self.active_anchor_probe(anchors::WORKFLOW_DEFAULTS), |card, probe| {
                        card.child(probe)
                    })
                    .anchor_scroll(scroll_anchor)
                    .when_some(highlight, |card, layer| card.child(layer))
                    .gap(theme.spacing.md)
                    .p(theme.spacing.xl)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.sm)
                            .child(icons::icon(Icon::Workflow).text_color(c.text_muted))
                            .child(
                                div()
                                    .text_size(theme.typography.base)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child("工作流默认项占位"),
                            )
                            .child(components::badge(theme, "扩展插槽", BadgeTone::Outline)),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_secondary)
                            .child("工作流默认模型、权限与节点行为尚未接入设置页。此处是稳定定位点，不显示可操作的假开关；接入后由工作流设置区块提供实际内容。"),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_muted)
                            .child("全局默认模型与默认权限可在「配置 > 模型与提供商」「配置 > 权限」中配置，它们会作为工作流的全局默认来源。"),
                    )
                    .child(
                        div().flex().items_center().gap(theme.spacing.sm)
                            .child(components::button(theme, "settings-workflow-goto-models", "查看默认模型", ButtonVariant::Secondary).on_click(cx.listener(|this, _, window, cx| {
                                this.navigate_to_anchor(SettingsSection::Config, anchors::MODELS_DEFAULT_MODEL);
                                this.sync_search_input(window, cx);
                                cx.notify();
                            })))
                            .child(components::button(theme, "settings-workflow-goto-permissions", "查看默认权限", ButtonVariant::Secondary).on_click(cx.listener(|this, _, window, cx| {
                                this.navigate_to_anchor(SettingsSection::Config, anchors::PERMISSIONS_DEFAULT);
                                this.sync_search_input(window, cx);
                                cx.notify();
                            }))),
                    ),
            );
        }
        page
    }

    pub(crate) fn render_extension_block(
        &self,
        theme: &Theme,
        extension: &crate::extension::SettingsExtensionView,
        _cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let info = crate::extension::builtin_slot(extension.slot());
        let title = extension.title().to_owned();
        let description = extension
            .description()
            .map(str::to_owned)
            .or_else(|| info.map(|slot| slot.description.to_owned()))
            .unwrap_or_else(|| "由扩展提供的设置视图。".to_owned());
        let icon = extension.icon().or_else(|| info.map(|slot| slot.icon)).unwrap_or(Icon::Blocks);
        let computer_use = extension.slot() == crate::extension::slots::COMPUTER_USE;
        let mut anchor = if extension.slot() == crate::extension::slots::WORKFLOW_DEFAULTS {
            anchors::WORKFLOW_DEFAULTS
        } else if computer_use {
            anchors::COMPUTER_USE
        } else {
            extension.slot()
        };
        // 技能与插件页内的搜索锚点（发现/全局/项目/分组/MCP 连接）都定位到同一个扩展视图卡片。
        if extension.slot() == crate::extension::slots::SKILL_MCP
            && self.highlighted_anchor.as_deref().is_some_and(crate::search::is_skill_mcp_anchor)
            && let Some(highlighted) = self.highlighted_anchor.as_deref()
        {
            anchor = highlighted;
        }
        let highlighted = self.highlighted_anchor.as_deref() == Some(anchor)
            || self.highlighted_anchor.as_deref() == Some(extension.slot());
        let scroll_anchor = self.anchor_scroll(anchor);
        let highlight = highlighted.then(|| self.highlight_layer(theme, anchor, theme.radii.lg));
        if computer_use {
            return div()
                .id(format!("settings-slot-{}", extension.slot()))
                .relative()
                .w_full()
                .when_some(self.active_anchor_probe(anchor), |el, probe| el.child(probe))
                .when_some(self.active_anchor_probe(extension.slot()), |el, probe| el.child(probe))
                .anchor_scroll(scroll_anchor)
                .when_some(highlight, |el, layer| el.child(layer))
                .child(div().w_full().min_h(px(1.0)).child(extension.view()));
        }
        let compact = matches!(
            extension.slot(),
            crate::extension::slots::SKILL_MCP | crate::extension::slots::MCP_SERVERS
        );
        let mut block = card(theme)
            .id(format!("settings-slot-{}", extension.slot()))
            .relative()
            .when_some(self.active_anchor_probe(anchor), |card, probe| card.child(probe))
            .anchor_scroll(scroll_anchor)
            .when_some(highlight, |card, layer| card.child(layer))
            .gap(theme.spacing.md)
            .p(theme.spacing.lg);
        let mut header = div()
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .child(icons::icon(icon).text_color(c.text_muted))
            .child(
                div()
                    .flex_1()
                    .text_size(theme.typography.base)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text_primary)
                    .child(title),
            );
        if !compact {
            header = header.child(components::badge(theme, "扩展视图", BadgeTone::Accent));
        }
        block = block.child(header);
        if !compact {
            block = block
                .child(div().text_size(theme.typography.sm).text_color(c.text_secondary).child(description));
        }
        block.child(div().w_full().min_h(px(1.0)).child(extension.view()))
    }

    fn render_about_section(&self, theme: &Theme) -> Div {
        let c = theme.colors;
        let info = &self.about;
        let mut rows = div().flex().flex_col();
        rows = rows.child(self.setting_row(
            theme,
            Some(anchors::ABOUT_VERSION),
            "版本",
            "当前构建的版本号；由宿主或 crate 构建信息提供。",
            components::badge(theme, format!("v{}", info.version), BadgeTone::Accent),
        ));
        rows = rows.child(divider(theme));
        rows = rows.child(
            self.setting_row(
                theme,
                Some(anchors::ABOUT_LICENSE),
                "许可证",
                "应用许可证与内置界面图标许可说明。",
                div()
                    .max_w(px(300.0))
                    .text_size(theme.typography.sm)
                    .text_color(c.text_secondary)
                    .child(info.license.clone()),
            ),
        );
        rows = rows.child(divider(theme));
        rows = rows.child(
            self.setting_row(
                theme,
                Some(anchors::ABOUT_BUILD),
                "构建信息",
                "当前构建目标与界面技术栈；不虚构提交号或发布日期。",
                div()
                    .max_w(px(320.0))
                    .text_size(theme.typography.sm)
                    .text_color(c.text_secondary)
                    .child(info.build.clone()),
            ),
        );
        div()
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .child(section_heading(
                theme,
                "关于",
                "Just Agent 原生中文 AI 工作台：纯 Rust + GPUI，不引入 Electron/WebView。",
            ))
            .child(
                card(theme).gap(theme.spacing.md).p(theme.spacing.xl).child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.md)
                        .child(icons::icon(Icon::Sparkles).text_color(c.accent))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(theme.spacing.xxs)
                                .child(
                                    div()
                                        .text_size(theme.typography.xl)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c.text_primary)
                                        .child(info.app_name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(theme.typography.sm)
                                        .text_color(c.text_secondary)
                                        .child("Codex 式工作台 · 中文优先 · 低占用桌面体验"),
                                ),
                        ),
                ),
            )
            .child(card(theme).child(rows))
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(
                "第三方许可：Lucide 图标（ISC）；部分源自 Feather（MIT）。详见 just-ui/LICENSE-LUCIDE.txt。",
            ))
    }

    pub(crate) fn setting_row<C: IntoElement>(
        &self,
        theme: &Theme,
        anchor: Option<&str>,
        title: impl Into<String>,
        description: impl Into<String>,
        control: C,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let highlighted = anchor.is_some_and(|anchor| self.highlighted_anchor.as_deref() == Some(anchor));
        let scroll_anchor = anchor.and_then(|anchor| self.anchor_scroll(anchor));
        let highlight =
            highlighted.then(|| self.highlight_layer(theme, anchor.unwrap_or("generic"), theme.radii.md));
        let title = title.into();
        let description = description.into();
        let base_px = self.preferences.appearance.font_size.base_px();
        let py = match self.preferences.general.density {
            Density::Compact => theme.spacing.xs,
            Density::Comfortable => theme.spacing.md,
            Density::Spacious => theme.spacing.lg,
        };
        let row_id = format!("settings-row-{}", anchor.unwrap_or("generic"));
        div()
            .id(row_id)
            .relative()
            .when_some(anchor.and_then(|anchor| self.active_anchor_probe(anchor)), |row, probe| {
                row.child(probe)
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.xl)
            .w_full()
            .px(theme.spacing.md)
            .py(py)
            .rounded(theme.radii.md)
            .anchor_scroll(scroll_anchor)
            .when_some(highlight, |row, layer| row.child(layer))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.xxs)
                    .child(
                        div()
                            .text_size(px((base_px - 1.0).max(12.0)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if highlighted { c.accent } else { c.text_primary })
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px((base_px - 2.0).max(12.0)))
                            .text_color(c.text_secondary)
                            .child(description),
                    ),
            )
            .child(div().flex_none().flex().items_center().gap(theme.spacing.xs).child(control))
    }

    fn render_confirm_modal(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let Some(action) = self.confirm.clone() else {
            return div();
        };
        let mut body = div()
            .debug_selector(|| "settings-modal-body".to_string())
            .flex()
            .flex_col()
            .gap(theme.spacing.md)
            .p(theme.spacing.xxl)
            .child(
                div()
                    .text_size(theme.typography.sm)
                    .text_color(c.text_secondary)
                    .child(action.description_zh()),
            );
        if let Some(error) = self.form_error.clone() {
            body = body.child(error_banner(theme, &error));
        }
        let footer = div()
            .debug_selector(|| "settings-modal-footer".to_string())
            .flex()
            .items_center()
            .justify_end()
            .gap(theme.spacing.sm)
            .px(theme.spacing.xxl)
            .py(theme.spacing.lg)
            .border_t_1()
            .border_color(c.border)
            .child(
                components::button(theme, "settings-confirm-cancel", "取消", ButtonVariant::Secondary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cancel_confirmation();
                        cx.notify();
                    })),
            )
            .child(
                components::button(
                    theme,
                    "settings-confirm-accept",
                    action.confirm_label_zh(),
                    ButtonVariant::Danger,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let _ = this.confirm_pending();
                    cx.notify();
                })),
            );
        modal_overlay(
            theme,
            div()
                .debug_selector(|| "settings-modal".to_string())
                .relative()
                .when_some(self.probe_canvas("modal"), |modal, probe| modal.child(probe))
                .w(px(520.0))
                .max_w(relative_max_width())
                .max_h(px(520.0))
                .flex()
                .flex_col()
                .rounded(theme.radii.xl)
                .border_1()
                .border_color(c.border_strong)
                .bg(c.elevated)
                .shadow_lg()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(theme.spacing.md)
                        .px(theme.spacing.xxl)
                        .py(theme.spacing.lg)
                        .border_b_1()
                        .border_color(c.border)
                        .child(
                            div()
                                .text_size(theme.typography.lg)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_primary)
                                .child(action.title_zh()),
                        )
                        .child(
                            components::icon_button(theme, "settings-confirm-close", Icon::X)
                                .aria_label("关闭确认框")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_confirmation();
                                    cx.notify();
                                })),
                        ),
                )
                .child(body)
                .child(footer),
        )
    }
}

pub(crate) fn vertical_divider(theme: &Theme) -> Div {
    div().w(px(1.0)).h_full().flex_none().bg(theme.colors.border)
}

/// Section/search body transition: opacity-only so real-window layout bounds stay stable.
fn settings_content_reveal(theme: &Theme, reduce_motion: bool) -> Option<RevealSpec> {
    RevealSpec::fade(theme, MotionSpeed::Normal, reduce_motion)
}

/// Search jump highlight transition: a quick neutral fill fade.
fn settings_highlight_reveal(theme: &Theme, reduce_motion: bool) -> Option<RevealSpec> {
    RevealSpec::fade(theme, MotionSpeed::Fast, reduce_motion)
}

/// Editor/confirmation modal enter transition.
fn settings_modal_reveal(theme: &Theme, reduce_motion: bool) -> Option<RevealSpec> {
    RevealSpec::fade(theme, MotionSpeed::Normal, reduce_motion)
}

/// Selected option/tag fill fade-in. Uses the fast duration so clicks still feel immediate.
fn settings_selection_reveal(theme: &Theme, reduce_motion: bool) -> Option<RevealSpec> {
    RevealSpec::fade(theme, MotionSpeed::Fast, reduce_motion)
}

pub(crate) fn divider(theme: &Theme) -> Div {
    div().w_full().h(px(1.0)).flex_none().bg(theme.colors.border)
}

pub(crate) fn card(theme: &Theme) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(theme.radii.lg)
        .border_1()
        .border_color(theme.colors.border)
        .bg(theme.colors.surface)
}

pub(crate) fn section_heading(theme: &Theme, title: &str, description: &str) -> Div {
    let c = theme.colors;
    let mut heading = div().flex().flex_col().gap(theme.spacing.xs).child(
        div()
            .text_size(theme.typography.xl)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(c.text_primary)
            .child(title.to_owned()),
    );
    if !description.trim().is_empty() {
        heading = heading.child(
            div().text_size(theme.typography.sm).text_color(c.text_secondary).child(description.to_owned()),
        );
    }
    heading
}

/// 设置项说明的悬浮提示内容视图。
pub(crate) struct HelpTooltipView {
    text: SharedString,
    mode: ThemeMode,
}

impl Render for HelpTooltipView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_mode(self.mode);
        let c = theme.colors;
        div()
            .max_w(px(320.0))
            .px(theme.spacing.md)
            .py(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .text_size(theme.typography.xs)
            .text_color(c.text_secondary)
            .child(self.text.clone())
    }
}

/// 构造可直接传给 tooltip 的说明提示。
pub(crate) fn help_tooltip(
    theme: &Theme,
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    let mode = theme.mode;
    move |_, cx| cx.new(|_| HelpTooltipView { text: text.clone(), mode }).into()
}

/// 小问号图标：说明文字只在鼠标悬停时显示。
pub(crate) fn help_icon(
    theme: &Theme,
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .child(icons::icon_sized(Icon::CircleHelp, px(14.0)).text_color(theme.colors.text_muted))
        .tooltip(help_tooltip(theme, text))
}

pub(crate) fn error_banner(theme: &Theme, message: &str) -> Div {
    let c = theme.colors;
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(theme.spacing.sm)
        .px(theme.spacing.md)
        .py(theme.spacing.sm)
        .rounded(theme.radii.md)
        .border_1()
        .border_color(c.danger)
        .bg(c.danger_soft)
        .child(icons::icon(Icon::Info).text_color(c.danger))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(theme.typography.sm)
                .text_color(c.text_primary)
                .child(message.to_owned()),
        )
}

pub(crate) fn choice_button(
    theme: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    reduce_motion: bool,
) -> Stateful<Div> {
    let c = theme.colors;
    let id: ElementId = id.into();
    let label: SharedString = label.into();
    let mut button = div()
        .id(id.clone())
        .relative()
        .overflow_hidden()
        .h(theme.metrics.control)
        .px(theme.spacing.lg)
        .flex()
        .items_center()
        .justify_center()
        .gap(theme.spacing.xs)
        .rounded(theme.radii.md)
        .border_1()
        // Selected segments use the soft neutral fill + a stronger hairline instead of
        // a solid near-white block: still obvious, but calm and never the brightest thing
        // on the page.
        .border_color(if selected { c.border_strong } else { c.border })
        .bg(if selected { c.accent_soft } else { c.surface })
        .text_color(c.text_primary)
        .text_size(theme.typography.sm)
        .font(just_ui::fonts::ui_font())
        .font_weight(gpui::FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |style| style.bg(if selected { c.selected } else { c.hover }))
        .active(|style| style.opacity(0.82))
        .focus_visible(move |style| style.border_color(c.focus_ring));
    if selected {
        let overlay = div().absolute().top_0().left_0().size_full().rounded(theme.radii.md).bg(c.accent_soft);
        button = button.child(motion::reveal(
            (id, "choice-selection"),
            overlay,
            settings_selection_reveal(theme, reduce_motion),
        ));
    }
    button.child(label)
}

pub(crate) fn tag_button(
    theme: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    reduce_motion: bool,
) -> Stateful<Div> {
    let c = theme.colors;
    let id: ElementId = id.into();
    let label: SharedString = label.into();
    let mut button = div()
        .id(id.clone())
        .relative()
        .overflow_hidden()
        .h(px(26.0))
        .px(theme.spacing.sm)
        .flex()
        .items_center()
        .rounded(theme.radii.md)
        .border_1()
        .border_color(if selected { c.accent } else { c.border })
        .bg(c.surface)
        .text_color(if selected { c.accent } else { c.text_secondary })
        .text_size(theme.typography.xs)
        .font(just_ui::fonts::ui_font())
        .cursor_pointer()
        .hover(move |style| style.bg(if selected { c.selected } else { c.hover }));
    if selected {
        let overlay = div().absolute().top_0().left_0().size_full().rounded(theme.radii.md).bg(c.accent_soft);
        button = button.child(motion::reveal(
            (id, "tag-selection"),
            overlay,
            settings_selection_reveal(theme, reduce_motion),
        ));
    }
    button.child(label)
}

pub(crate) fn switch_control(theme: &Theme, id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    div().id(id).flex().items_center().cursor_pointer().child(components::switch(theme, on))
}

pub(crate) fn format_token_limit(value: u32) -> String {
    if value >= 1_000_000 {
        if value % 1_000_000 == 0 {
            format!("{}M", value / 1_000_000)
        } else {
            format!("{:.1}M", f64::from(value) / 1_000_000.0)
        }
    } else if value >= 1_000 {
        if value % 1_000 == 0 {
            format!("{}K", value / 1_000)
        } else {
            format!("{:.1}K", f64::from(value) / 1_000.0)
        }
    } else {
        value.to_string()
    }
}

fn relative_max_width() -> Pixels {
    px(720.0)
}

pub(crate) fn modal_overlay(theme: &Theme, child: impl IntoElement) -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p(px(MODAL_OVERLAY_PADDING))
        .bg(theme.colors.overlay)
        .occlude()
        .child(child)
}
pub(crate) fn form_field_block<C: IntoElement>(
    theme: &Theme,
    label: &str,
    hint: Option<&str>,
    control: C,
) -> Div {
    let c = theme.colors;
    let hint = hint.filter(|hint| !hint.trim().is_empty());
    let mut label_row = div().flex().items_center().gap(theme.spacing.xs).child(
        div()
            .text_size(theme.typography.xs)
            .font_weight(FontWeight::MEDIUM)
            .text_color(c.text_secondary)
            .child(label.to_owned()),
    );
    if let Some(hint) = hint {
        label_row =
            label_row.child(help_icon(theme, format!("settings-field-help-{label}-{hint}"), hint.to_owned()));
    }
    div().flex().flex_col().gap(theme.spacing.xs).w_full().child(label_row).child(control)
}

pub(crate) fn form_input_field(
    theme: &Theme,
    label: &str,
    hint: Option<&str>,
    input: Option<Entity<SettingsTextInput>>,
) -> Div {
    let control: AnyElement = match input {
        Some(input) => input.into_any_element(),
        None => div()
            .text_size(theme.typography.xs)
            .text_color(theme.colors.text_muted)
            .child("输入框未初始化")
            .into_any_element(),
    };
    form_field_block(theme, label, hint, control)
}

pub(crate) fn card_title_row<C: IntoElement>(
    theme: &Theme,
    title: &str,
    badge: Option<&str>,
    right: C,
) -> Div {
    let c = theme.colors;
    let mut left = div().flex().items_center().gap(theme.spacing.sm).child(
        div()
            .text_size(theme.typography.base)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(c.text_primary)
            .child(title.to_owned()),
    );
    if let Some(badge) = badge {
        left = left.child(components::badge(theme, badge, BadgeTone::Outline));
    }
    div().flex().items_center().justify_between().gap(theme.spacing.md).w_full().child(left).child(right)
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    const MIN_SUPPORTED_WIDTH: f32 = 960.0;
    const MIN_SUPPORTED_HEIGHT: f32 = 600.0;

    #[test]
    fn layout_budget_fits_minimum_window() {
        let min_width = MIN_SUPPORTED_WIDTH;
        let min_height = MIN_SUPPORTED_HEIGHT;
        // 右侧区域 = 窗口宽度 - 左导航 - 1px 分隔线；内容 max_w 只设上限，窄窗口下 flex_1 会收缩。
        let right_width = min_width - NAV_WIDTH - 1.0;
        assert!(right_width >= 720.0, "960 宽度下右侧仍应保留充足空间，实际 {right_width}");
        // 模态：宽度/高度加遮罩留白必须落在最小窗口内。
        // 头部：标题 + 最大搜索框 + 返回按钮 + 两侧留白 + 间距可容纳于 960。
        let checks = [
            ("content max width", CONTENT_MAX_WIDTH <= min_width),
            ("modal width", MODAL_MAX_WIDTH + 2.0 * MODAL_OVERLAY_PADDING <= min_width),
            ("modal height", MODAL_MAX_HEIGHT + 2.0 * MODAL_OVERLAY_PADDING <= min_height),
            ("header width", 48.0 + 420.0 + 120.0 + 2.0 * 24.0 + 2.0 * 16.0 <= min_width),
        ];
        for (name, passed) in checks {
            assert!(passed, "layout budget failed: {name}");
        }
    }

    #[test]
    fn settings_motion_specs_are_short_and_disabled_by_reduce_motion() {
        let theme = Theme::dark();
        let content = settings_content_reveal(&theme, false).expect("motion enabled");
        assert_eq!(content.duration_ms, 180);
        assert_eq!(content.opacity_at(0.0), 0.0);
        assert!(content.opacity_at(0.5) > 0.5);
        assert_eq!(content.opacity_at(1.0), 1.0);
        assert_eq!(content.offset_y, 0.0, "settings bodies must keep stable layout bounds");

        let highlight = settings_highlight_reveal(&theme, false).expect("motion enabled");
        assert_eq!(highlight.duration_ms, 120);
        assert_eq!(highlight.opacity_at(0.0), 0.0);
        assert_eq!(highlight.opacity_at(1.0), 1.0);

        let modal = settings_modal_reveal(&theme, false).expect("motion enabled");
        assert_eq!(modal.duration_ms, 180);
        assert_eq!(modal.opacity_at(1.0), 1.0);

        assert!(settings_content_reveal(&theme, true).is_none());
        assert!(settings_highlight_reveal(&theme, true).is_none());
        assert!(settings_modal_reveal(&theme, true).is_none());
        assert!(settings_selection_reveal(&theme, true).is_none());
        let selection = settings_selection_reveal(&theme, false).expect("motion enabled");
        assert_eq!(selection.duration_ms, 120);
        assert_eq!(selection.opacity_at(0.0), 0.0);
        assert_eq!(selection.opacity_at(1.0), 1.0);
    }
}
