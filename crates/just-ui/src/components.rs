//! Small, quiet GPUI building blocks shared by every Just Agent surface.
//!
//! These are presentation helpers only: they own no application state and do no IO.
//! Interactive callers attach handlers (for example `.on_click(cx.listener(...))`) to the
//! returned stateful elements.

use crate::fonts;
use crate::icons::{self, Icon};
use crate::theme::{TextRole, Theme};
use gpui::prelude::*;
use gpui::{Div, ElementId, FontWeight, SharedString, Stateful, Styled, div, px, rgba};

/// Button emphasis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    /// Filled with the monochrome accent (near-white in dark mode, graphite in light).
    /// Use at most one primary action per view.
    Primary,
    /// Quiet bordered surface button.
    Secondary,
    /// Text-only row/action button.
    Ghost,
    /// Destructive action.
    Danger,
}

/// A compact text button (32px tall, rounded, hairline border).
pub fn button(
    theme: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    let c = &theme.colors;
    let ts = theme.text_style(TextRole::Label);
    let (bg, fg, border, hover) = match variant {
        ButtonVariant::Primary => (c.accent, c.accent_foreground, c.accent, c.accent_hover),
        ButtonVariant::Secondary => (c.surface, c.text_primary, c.border, c.hover),
        // Ghost controls stay transparent so they never paint a canvas-colored
        // rectangle on a sidebar, card or menu surface.
        ButtonVariant::Ghost => (rgba(0x00000000), c.text_secondary, rgba(0x00000000), c.hover),
        ButtonVariant::Danger => (c.danger_soft, c.danger, c.danger, c.danger_soft),
    };
    div()
        .id(id)
        .h(theme.metrics.control)
        .px(theme.spacing.lg)
        .flex()
        .items_center()
        .justify_center()
        .gap(theme.spacing.xs)
        .rounded(theme.radii.md)
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(ts.size)
        .font(fonts::ui_font())
        .font_weight(ts.weight)
        .line_height(px(18.0))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .active(|s| s.opacity(0.82))
        .focus_visible(move |s| s.border_color(theme.colors.focus_ring))
        .child(label)
}

/// A normal button with a leading Lucide icon on the same 16px centre line.
pub fn button_with_icon(
    theme: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Icon,
    variant: ButtonVariant,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    let c = &theme.colors;
    let ts = theme.text_style(TextRole::Label);
    let (bg, fg, border, hover) = match variant {
        ButtonVariant::Primary => (c.accent, c.accent_foreground, c.accent, c.accent_hover),
        ButtonVariant::Secondary => (c.surface, c.text_primary, c.border, c.hover),
        ButtonVariant::Ghost => (rgba(0x00000000), c.text_secondary, rgba(0x00000000), c.hover),
        ButtonVariant::Danger => (c.danger_soft, c.danger, c.danger, c.danger_soft),
    };
    div()
        .id(id)
        .h(theme.metrics.control)
        .px(theme.spacing.lg)
        .flex()
        .items_center()
        .justify_center()
        .gap(theme.spacing.sm)
        .rounded(theme.radii.md)
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(ts.size)
        .font(fonts::ui_font())
        .font_weight(ts.weight)
        .line_height(px(18.0))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .active(|s| s.opacity(0.82))
        .focus_visible(move |s| s.border_color(c.focus_ring))
        .child(icons::icon(icon).flex_none().text_color(fg))
        .child(label)
}

/// A square icon button carrying one Lucide icon at the shared 16px size.
pub fn icon_button(theme: &Theme, id: impl Into<ElementId>, icon: Icon) -> Stateful<Div> {
    let c = theme.colors;
    div()
        .id(id)
        .w(theme.metrics.icon_button)
        .h(theme.metrics.icon_button)
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme.radii.sm)
        .border_1()
        .border_color(rgba(0x00000000))
        .cursor_pointer()
        .hover(move |s| s.bg(c.hover))
        .active(|s| s.opacity(0.82))
        .focus_visible(move |s| s.border_color(c.focus_ring).bg(c.hover))
        .child(icons::icon(icon).flex_none().text_color(c.text_secondary))
}

/// One quiet inline row: one 16 px Lucide icon and a label sharing an 18 px text
/// centre line. Reuse this for list rows, headers and metadata lines so the icon
/// and the text never drift apart; buttons and icon buttons follow the same rule.
pub fn icon_label(theme: &Theme, icon: Icon, label: impl Into<SharedString>) -> Div {
    let label: SharedString = label.into();
    let ts = theme.text_style(TextRole::Secondary);
    div()
        .flex()
        .items_center()
        .gap(theme.spacing.sm)
        .text_size(ts.size)
        .font_weight(ts.weight)
        .text_color(ts.color)
        .font(fonts::ui_font())
        .line_height(px(18.0))
        .child(icons::icon(icon).flex_none().text_color(ts.color))
        .child(label)
}

/// A bordered single-line text input shell with placeholder text.
/// (The real editing surface is wired by the feature owner; this round is a static shell.)
pub fn text_input(
    theme: &Theme,
    id: impl Into<ElementId>,
    placeholder: impl Into<SharedString>,
) -> Stateful<Div> {
    let placeholder: SharedString = placeholder.into();
    div()
        .id(id)
        .flex()
        .items_center()
        .w_full()
        .h(theme.metrics.field)
        .px(theme.spacing.lg)
        .rounded(theme.radii.md)
        .border_1()
        .border_color(theme.colors.border)
        .bg(theme.colors.input_background)
        .text_color(theme.colors.text_muted)
        .text_size(theme.text_style(TextRole::Secondary).size)
        .line_height(px(18.0))
        .font(fonts::ui_font())
        .child(placeholder)
}

/// Badge colour roles. Neutral is the default; accent is a monochrome fill; danger is a
/// muted warm neutral reserved for genuine error/destructive states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeTone {
    Neutral,
    Accent,
    Danger,
    Outline,
}

/// A small inline pill badge (20px tall).
pub fn badge(theme: &Theme, label: impl Into<SharedString>, tone: BadgeTone) -> Div {
    let label: SharedString = label.into();
    let (bg, fg, border) = match tone {
        BadgeTone::Neutral => (theme.colors.surface_muted, theme.colors.text_secondary, theme.colors.border),
        BadgeTone::Accent => (theme.colors.accent_soft, theme.colors.accent, theme.colors.accent_soft),
        BadgeTone::Danger => (theme.colors.danger_soft, theme.colors.danger, theme.colors.danger_soft),
        BadgeTone::Outline => (theme.colors.surface, theme.colors.text_secondary, theme.colors.border),
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(theme.metrics.badge)
        .px(theme.spacing.sm)
        .rounded(theme.radii.sm)
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(theme.typography.micro)
        .font(fonts::ui_font())
        .font_weight(FontWeight::MEDIUM)
        .line_height(px(16.0))
        .child(label)
}

/// A dropdown trigger with a chevron. State and menus are owned by the caller.
pub fn dropdown(theme: &Theme, id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label: SharedString = label.into();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(theme.spacing.xs)
        .h(px(28.0))
        .px(theme.spacing.sm)
        .rounded(theme.radii.sm)
        .border_1()
        .border_color(theme.colors.border)
        .bg(theme.colors.surface)
        .text_color(theme.colors.text_secondary)
        .text_size(theme.text_style(TextRole::Caption).size)
        .line_height(px(18.0))
        .font(fonts::ui_font())
        .cursor_pointer()
        .hover(|s| s.bg(theme.colors.hover))
        .focus_visible(move |s| s.border_color(theme.colors.focus_ring))
        .child(label)
        .child(icons::icon(Icon::ChevronDown).text_color(theme.colors.text_secondary))
}

/// A static dropdown menu example (used by the base component gallery and menu affordances).
pub fn dropdown_menu(theme: &Theme, items: &[&str]) -> Div {
    let mut menu = div()
        .flex()
        .flex_col()
        .w(px(220.0))
        .p(theme.spacing.xs)
        .rounded(theme.radii.lg)
        .border_1()
        .border_color(theme.colors.border_strong)
        .bg(theme.colors.elevated)
        .shadow_md();
    for item in items {
        menu = menu.child(
            div()
                .flex()
                .items_center()
                .h(px(30.0))
                .px(theme.spacing.md)
                .rounded(theme.radii.sm)
                .text_color(theme.colors.text_primary)
                .text_size(theme.typography.sm)
                .font(fonts::ui_font())
                .line_height(px(18.0))
                .hover(|s| s.bg(theme.colors.hover))
                .child((*item).to_string()),
        );
    }
    menu
}

/// A visual switch (the caller owns the boolean state). on = accent track, knob at right.
pub fn switch(theme: &Theme, on: bool) -> Div {
    div()
        .w(px(30.0))
        .h(px(18.0))
        .p(px(3.0))
        .flex()
        .items_center()
        .rounded(theme.radii.pill)
        .bg(if on { theme.colors.accent } else { theme.colors.border_strong })
        .when(on, |s| s.justify_end())
        .when(!on, |s| s.justify_start())
        .child(div().w(px(12.0)).h(px(12.0)).rounded(theme.radii.pill).bg(theme.colors.surface))
}

/// A centred modal example: a scrim over the window plus a compact panel.
/// The returned stateful backdrop can receive an on_click handler to dismiss.
pub fn modal(
    theme: &Theme,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    footer: impl IntoElement,
) -> Stateful<Div> {
    let title: SharedString = title.into();
    let description: SharedString = description.into();
    div()
        .id("just-modal")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.colors.overlay)
        .child(
            div()
                .id("just-modal-panel")
                .w(px(440.0))
                .max_w_full()
                .max_h(px(560.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(theme.spacing.lg)
                .p(theme.spacing.xxl)
                .rounded(theme.radii.xl)
                .border_1()
                .border_color(theme.colors.border_strong)
                .bg(theme.colors.elevated)
                .shadow_lg()
                .child(
                    div()
                        .text_size(theme.typography.lg)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.colors.text_primary)
                        .font(fonts::ui_font())
                        .child(title),
                )
                .child(
                    div()
                        .text_size(theme.typography.sm)
                        .line_height(px(18.0))
                        .text_color(theme.colors.text_secondary)
                        .font(fonts::ui_font())
                        .child(description),
                )
                .child(footer),
        )
}

/// Toast severity. The shell only styles it; dismissal timing is the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Danger,
}

/// A small floating toast card.
pub fn toast(theme: &Theme, message: impl Into<SharedString>, kind: ToastKind) -> Div {
    let message: SharedString = message.into();
    let fg = match kind {
        ToastKind::Info | ToastKind::Success => theme.colors.text_primary,
        ToastKind::Danger => theme.colors.danger,
    };
    div()
        .flex()
        .items_center()
        .gap(theme.spacing.sm)
        .w(px(320.0))
        .px(theme.spacing.lg)
        .py(theme.spacing.md)
        .rounded(theme.radii.lg)
        .border_1()
        .border_color(theme.colors.border_strong)
        .bg(theme.colors.elevated)
        .shadow_md()
        .text_size(theme.typography.sm)
        .font(fonts::ui_font())
        .text_color(fg)
        .child(message)
}

/// A basic context menu: a thin bordered vertical list. Basic version, static rows.
pub fn context_menu(theme: &Theme, items: &[&str]) -> Div {
    let mut menu = div()
        .flex()
        .flex_col()
        .w(px(200.0))
        .p(theme.spacing.xs)
        .rounded(theme.radii.lg)
        .border_1()
        .border_color(theme.colors.border_strong)
        .bg(theme.colors.elevated)
        .shadow_md();
    for item in items {
        menu = menu.child(
            div()
                .h(px(30.0))
                .px(theme.spacing.md)
                .flex()
                .items_center()
                .rounded(theme.radii.sm)
                .text_color(theme.colors.text_primary)
                .text_size(theme.typography.sm)
                .font(fonts::ui_font())
                .line_height(px(18.0))
                .hover(|s| s.bg(theme.colors.hover))
                .child((*item).to_string()),
        );
    }
    menu
}

/// A slim vertical scrollbar track with one thumb (static, for skeleton columns).
pub fn scrollbar(theme: &Theme, thumb_height: f32) -> Div {
    div()
        .w(px(6.0))
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .child(div().w(px(4.0)).h(px(thumb_height)).rounded(theme.radii.pill).bg(theme.colors.border_strong))
}

/// A 1px horizontal hairline divider.
pub fn divider(theme: &Theme) -> Div {
    div().w_full().h(px(1.0)).bg(theme.colors.border)
}

/// A small keyboard-hint chip such as "Ctrl+B".
pub fn shortcut_chip(theme: &Theme, keys: impl Into<SharedString>) -> Div {
    let keys: SharedString = keys.into();
    div()
        .flex()
        .items_center()
        .h(px(20.0))
        .px(theme.spacing.xs)
        .rounded(theme.radii.xs)
        .border_1()
        .border_color(theme.colors.border)
        .bg(theme.colors.surface_muted)
        .text_size(theme.typography.micro)
        .text_color(theme.colors.text_muted)
        .font(fonts::ui_font())
        .line_height(px(16.0))
        .child(keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use gpui::{IntoElement, ParentElement};

    #[test]
    fn every_public_component_builds_in_both_themes() {
        for theme in [Theme::light(), Theme::dark()] {
            let _ = button(&theme, "btn", "确定", ButtonVariant::Primary);
            let _ = button(&theme, "btn-danger", "删除", ButtonVariant::Danger);
            let _ = button_with_icon(&theme, "btn-icon", "审阅", Icon::PanelRight, ButtonVariant::Secondary);
            let _ = icon_button(&theme, "icon-btn", Icon::Bell);
            let _ = text_input(&theme, "input", "占位");
            for tone in [BadgeTone::Neutral, BadgeTone::Accent, BadgeTone::Danger, BadgeTone::Outline] {
                let _ = badge(&theme, "徽标", tone);
            }
            let _ = dropdown(&theme, "dd", "模型");
            let _ = dropdown_menu(&theme, &["复制", "重命名"]);
            let _ = switch(&theme, true);
            let _ = switch(&theme, false);
            let _ = modal(&theme, "标题", "说明", div().child("页脚"));
            for kind in [ToastKind::Info, ToastKind::Success, ToastKind::Danger] {
                let _ = toast(&theme, "已复制", kind);
            }
            let _ = context_menu(&theme, &["打开", "删除"]);
            let _ = scrollbar(&theme, 40.0);
            let _ = divider(&theme);
            let _ = shortcut_chip(&theme, "Ctrl+B");
            let _ = icon_label(&theme, Icon::Info, "提示");
            let _ = div().child("x").into_any_element();
        }
    }
}
