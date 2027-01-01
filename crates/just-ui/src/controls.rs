//! Reusable interactive controls shared by settings and management surfaces:
//! segmented tabs, checkboxes, hover popovers, tooltips and info notices.
//!
//! They are presentation helpers only: callers own state and wire callbacks. All colours,
//! radii and spacing come from the active [`Theme`] tokens so both light and dark modes work.

use gpui::prelude::*;
use gpui::{
    Context, CursorStyle, Div, ElementId, FontWeight, KeyDownEvent, Role, SharedString, Stateful, Toggled,
    div, px, rgba,
};

use crate::components::{self, ButtonVariant};
use crate::fonts;
use crate::icons::{self, Icon};
use crate::theme::Theme;

/// Whether a key name should activate a button-like control (Enter or Space).
pub fn is_activation_key(key: &str) -> bool {
    matches!(key.to_ascii_lowercase().as_str(), "enter" | "space")
}

/// Semantic tone for [`info_notice`]. Warning/success reuse neutral theme tokens so they
/// never look like destructive errors; only `Danger` uses the danger colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeTone {
    /// Neutral information.
    Info,
    /// Positive confirmation.
    Success,
    /// Non-blocking warning (neutral, not danger red).
    Warning,
    /// Real error / destructive failure.
    Danger,
}

/// A non-interactive inline notice strip with an icon and one line of text.
pub fn info_notice(theme: &Theme, tone: NoticeTone, message: impl Into<SharedString>) -> Div {
    let c = theme.colors;
    let message: SharedString = message.into();
    let (bg, fg, border, icon, text) = match tone {
        NoticeTone::Info => (c.accent_soft, c.accent, c.border, Icon::Info, c.text_secondary),
        NoticeTone::Success => (c.accent_soft, c.accent, c.border, Icon::CircleCheck, c.text_secondary),
        NoticeTone::Warning => {
            (c.surface_muted, c.text_secondary, c.border_strong, Icon::CircleAlert, c.text_primary)
        }
        NoticeTone::Danger => (c.danger_soft, c.danger, c.danger_soft, Icon::CircleAlert, c.danger),
    };
    div()
        .flex()
        .items_start()
        .gap(theme.spacing.sm)
        .w_full()
        .px(theme.spacing.md)
        .py(theme.spacing.sm)
        .rounded(theme.radii.md)
        .border_1()
        .border_color(border)
        .bg(bg)
        .child(icons::icon(icon).flex_none().text_color(fg))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(theme.typography.xs)
                .font(fonts::ui_font())
                .text_color(text)
                .child(message),
        )
}

/// A small tooltip bubble. The caller positions it (for example inside a `.relative()` wrapper).
pub fn tooltip(theme: &Theme, text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div()
        .px(theme.spacing.sm)
        .py(theme.spacing.xxs)
        .rounded(theme.radii.sm)
        .border_1()
        .border_color(theme.colors.border_strong)
        .bg(theme.colors.elevated)
        .shadow_md()
        .text_size(theme.typography.micro)
        .font(fonts::ui_font())
        .text_color(theme.colors.text_secondary)
        .child(text)
}

/// A 16px checkbox with hover / pressed / focus states, aria label and Enter/Space keyboard
/// activation. `indeterminate` renders the mixed (inherit) state.
#[allow(clippy::too_many_arguments)]
pub fn checkbox<T: 'static>(
    theme: &Theme,
    id: impl Into<ElementId>,
    checked: bool,
    indeterminate: bool,
    disabled: bool,
    aria_label: impl Into<SharedString>,
    cx: &mut Context<T>,
    on_toggle: impl Fn(&mut T, &mut Context<T>) + Clone + 'static,
) -> Stateful<Div> {
    let c = theme.colors;
    let aria: SharedString = aria_label.into();
    let filled = checked || indeterminate;
    let icon = if checked {
        Some(Icon::Check)
    } else if indeterminate {
        Some(Icon::Minus)
    } else {
        None
    };
    let element = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(16.0))
        .h(px(16.0))
        .rounded(theme.radii.xs)
        .border_1()
        .border_color(if filled { c.accent } else { c.border_strong })
        .bg(if filled { c.accent } else { c.input_background })
        .role(Role::CheckBox)
        .aria_label(if disabled { format!("{aria}，不可用") } else { aria.to_string() })
        .aria_toggled(if checked {
            Toggled::True
        } else if indeterminate {
            Toggled::Mixed
        } else {
            Toggled::False
        })
        .when_some(icon, |el, icon| el.child(icons::icon(icon).text_color(c.accent_foreground)));
    if disabled {
        return element.opacity(0.5);
    }
    let click_handler = on_toggle.clone();
    let key_handler = on_toggle;
    element
        .cursor_pointer()
        .tab_index(0)
        .hover(move |s| s.border_color(c.accent))
        .active(|s| s.opacity(0.82))
        .focus_visible(move |s| s.border_color(c.focus_ring).bg(c.hover))
        .on_click(cx.listener(move |this, _event, _window, cx| {
            click_handler(this, cx);
            cx.notify();
        }))
        .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _window, cx| {
            if is_activation_key(&event.keystroke.key) {
                key_handler(this, cx);
                cx.notify();
                cx.stop_propagation();
            }
        }))
}

/// A quiet segmented tab strip. `options` is `(id, label)`; `active` matches an id.
/// Clicking or pressing Enter/Space on a segment calls `on_select(this, id, cx)`.
pub fn segmented_tabs<T: 'static>(
    theme: &Theme,
    id_prefix: &'static str,
    options: &[(&'static str, &'static str)],
    active: &str,
    cx: &mut Context<T>,
    on_select: impl Fn(&mut T, &'static str, &mut Context<T>) + Clone + 'static,
) -> Stateful<Div> {
    let c = theme.colors;
    let mut container = div()
        .id(id_prefix)
        .flex()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .w_full()
        .rounded(theme.radii.md)
        .border_1()
        .border_color(c.border)
        .bg(c.surface_muted);
    for (option_id, label) in options {
        let option_id = *option_id;
        let label = *label;
        let selected = option_id == active;
        let click_handler = on_select.clone();
        let key_handler = on_select.clone();
        let segment = div()
            .id(format!("{id_prefix}-{option_id}"))
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .h(px(26.0))
            .px(theme.spacing.md)
            .rounded(theme.radii.sm)
            .border_1()
            .border_color(if selected { c.border } else { rgba(0x00000000) })
            .cursor_pointer()
            .tab_index(0)
            .role(Role::Button)
            .aria_label(label)
            .aria_selected(selected)
            .text_size(theme.typography.sm)
            .font(fonts::ui_font())
            .when(selected, move |el| {
                el.bg(c.surface).text_color(c.text_primary).font_weight(FontWeight::SEMIBOLD)
            })
            .when(!selected, move |el| {
                el.text_color(c.text_secondary).font_weight(FontWeight::MEDIUM).hover(move |s| s.bg(c.hover))
            })
            .focus_visible(move |s| s.border_color(c.focus_ring))
            .on_click(cx.listener(move |this, _event, _window, cx| {
                click_handler(this, option_id, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _window, cx| {
                if is_activation_key(&event.keystroke.key) {
                    key_handler(this, option_id, cx);
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(label);
        container = container.child(segment);
    }
    container
}

/// A hover-driven (and optionally click-pinned) dropdown. The caller decides `open`; the
/// wrapper reports hover enter/leave via `on_hover`. The panel is rendered in normal flow
/// directly below the trigger (4px gap), so the wrapper's hitbox contains both the trigger
/// and the gap and the panel; moving the pointer from the trigger into the panel therefore
/// keeps `hovered == true`. The panel occludes pointer events from the content underneath.
///
/// Callers that need an absolutely positioned overlay outside the wrapper's layout box must
/// use `gpui::anchored()` and keep their own panel hover state (or include the panel in the
/// same hitbox container) instead of relying on a parent `on_hover`.
pub fn hover_popover<T: 'static>(
    theme: &Theme,
    id: impl Into<ElementId>,
    open: bool,
    cx: &mut Context<T>,
    on_hover: impl Fn(&mut T, bool, &mut Context<T>) + 'static,
    trigger: impl IntoElement,
    panel: impl IntoElement + 'static,
) -> Stateful<Div> {
    let c = theme.colors;
    div()
        .id(id)
        .flex()
        .flex_col()
        .child(trigger)
        .on_hover(cx.listener(move |this, hovered, _window, cx| {
            on_hover(this, *hovered, cx);
            cx.notify();
        }))
        .when(open, move |el| {
            el.child(
                div()
                    .mt(px(4.0))
                    .w(px(320.0))
                    .p(theme.spacing.xs)
                    .rounded(theme.radii.lg)
                    .border_1()
                    .border_color(c.border_strong)
                    .bg(c.elevated)
                    .shadow_lg()
                    .occlude()
                    .child(panel),
            )
        })
}

/// Wire a button-like element for keyboard users: adds `role=Button`, `aria_label`,
/// `tab_index(0)`, a visible focus ring supplied by the caller's base element, and
/// Enter/Space activation in addition to pointer clicks. Disabled buttons are skipped by
/// Tab traversal, stay visible at reduced opacity and advertise their disabled state in
/// the accessible name.
pub fn keyboard_action<T: 'static>(
    base: Stateful<Div>,
    aria_label: impl Into<SharedString>,
    disabled: bool,
    cx: &mut Context<T>,
    on_activate: impl Fn(&mut T, &mut Context<T>) + Clone + 'static,
) -> Stateful<Div> {
    let aria: SharedString = aria_label.into();
    let base = base.role(Role::Button).aria_label(if disabled {
        format!("{aria}，不可用")
    } else {
        aria.to_string()
    });
    if disabled {
        return base.opacity(0.5).cursor(CursorStyle::OperationNotAllowed);
    }
    let click_handler = on_activate.clone();
    let key_handler = on_activate;
    base.tab_index(0)
        .on_click(cx.listener(move |this, _event, _window, cx| {
            click_handler(this, cx);
            cx.notify();
        }))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _window, cx| {
            if is_activation_key(&event.keystroke.key) {
                key_handler(this, cx);
                cx.notify();
                cx.stop_propagation();
            }
        }))
}

/// A themed text button with keyboard activation, aria label and disabled state.
#[allow(clippy::too_many_arguments)]
pub fn action_button<T: 'static>(
    theme: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
    disabled: bool,
    aria_label: impl Into<SharedString>,
    cx: &mut Context<T>,
    on_activate: impl Fn(&mut T, &mut Context<T>) + Clone + 'static,
) -> Stateful<Div> {
    let base = components::button(theme, id, label, variant);
    keyboard_action(base, aria_label, disabled, cx, on_activate)
}

/// A themed icon+label button with keyboard activation, aria label and disabled state.
#[allow(clippy::too_many_arguments)]
pub fn action_button_with_icon<T: 'static>(
    theme: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Icon,
    variant: ButtonVariant,
    disabled: bool,
    aria_label: impl Into<SharedString>,
    cx: &mut Context<T>,
    on_activate: impl Fn(&mut T, &mut Context<T>) + Clone + 'static,
) -> Stateful<Div> {
    let base = components::button_with_icon(theme, id, label, icon, variant);
    keyboard_action(base, aria_label, disabled, cx, on_activate)
}

/// A themed square icon button with keyboard activation, aria label and disabled state.
#[allow(clippy::too_many_arguments)]
pub fn action_icon_button<T: 'static>(
    theme: &Theme,
    id: impl Into<ElementId>,
    icon: Icon,
    disabled: bool,
    aria_label: impl Into<SharedString>,
    cx: &mut Context<T>,
    on_activate: impl Fn(&mut T, &mut Context<T>) + Clone + 'static,
) -> Stateful<Div> {
    let base = components::icon_button(theme, id, icon);
    keyboard_action(base, aria_label, disabled, cx, on_activate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_tone_is_copy_and_distinct() {
        let tones = [NoticeTone::Info, NoticeTone::Success, NoticeTone::Warning, NoticeTone::Danger];
        for tone in tones {
            assert_eq!(tone, tone);
        }
        assert_ne!(NoticeTone::Info, NoticeTone::Danger);
    }

    #[test]
    fn activation_keys_are_enter_and_space_only() {
        for key in ["enter", "Enter", "space", "SPACE"] {
            assert!(is_activation_key(key), "{key} should activate");
        }
        for key in ["tab", "escape", "a", "backspace", "", " "] {
            assert!(!is_activation_key(key), "{key} should not activate");
        }
    }
}
