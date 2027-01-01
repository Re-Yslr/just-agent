//! Composer chip: the compact entry point for computer use.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{Bounds, Context, Div, FontWeight, Pixels, Render, Stateful, Window, canvas, div, px, rgba};
use just_computer::{AppId, ComputerUseState, GrantDecision};
use just_ui::components::{self, ButtonVariant};
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::motion::{self, MotionSpeed, RevealSpec};
use just_ui::theme::{Theme, ThemeMode};

use crate::host::ComputerUseHost;

/// An embeddable composer chip plus its compact authorization popover.
///
/// The chip renders from a local [`ComputerUseState`] snapshot. User actions are applied
/// optimistically so the preview responds immediately, then reported to the optional host.
pub struct ComposerComputerUseChip {
    theme: ThemeMode,
    state: ComputerUseState,
    open: bool,
    host: Option<Arc<dyn ComputerUseHost>>,
    reduce_motion: bool,
    transition_epoch: u64,
    icon_only: bool,
    /// 弹层实际绘制边界（窗口坐标），供宿主判断“点击是否落在弹层内”。
    popover_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
}

impl ComposerComputerUseChip {
    pub fn new(state: ComputerUseState) -> Self {
        Self {
            theme: ThemeMode::default(),
            state,
            open: false,
            host: None,
            reduce_motion: false,
            transition_epoch: 0,
            icon_only: false,
            popover_bounds: Rc::new(RefCell::new(None)),
        }
    }

    pub fn with_theme(mut self, theme: ThemeMode) -> Self {
        self.theme = theme;
        self
    }

    /// 以纯图标按钮显示在输入框工具栏中（文案保留在无障碍标签与弹层里）。
    pub fn with_icon_only(mut self, icon_only: bool) -> Self {
        self.icon_only = icon_only;
        self
    }

    pub fn with_host(mut self, host: Arc<dyn ComputerUseHost>) -> Self {
        self.host = Some(host);
        self
    }

    /// Disable or enable short popover reveal transitions (defaults to enabled).
    pub fn with_reduce_motion(mut self, reduce_motion: bool) -> Self {
        self.reduce_motion = reduce_motion;
        self
    }

    pub fn with_open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    pub fn state(&self) -> &ComputerUseState {
        &self.state
    }

    pub fn theme_mode(&self) -> ThemeMode {
        self.theme
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// 最近一次绘制弹层时的窗口边界；未打开时为 `None`。
    pub fn popover_bounds(&self) -> Option<Bounds<Pixels>> {
        self.popover_bounds.borrow().to_owned()
    }

    /// Whether short local transitions are enabled.
    pub fn motion_enabled(&self) -> bool {
        !self.reduce_motion
    }

    /// Monotonic key for popover open/close transition replay.
    pub fn transition_epoch(&self) -> u64 {
        self.transition_epoch
    }

    /// Short eased reveal used by the view; `None` when reduce_motion is on.
    pub fn reveal_spec(&self, speed: MotionSpeed, rise_px: f32) -> Option<RevealSpec> {
        RevealSpec::rise(&Theme::for_mode(self.theme), speed, self.reduce_motion, rise_px)
    }

    fn set_open_inner(&mut self, open: bool) {
        if self.open != open {
            self.open = open;
            self.transition_epoch = self.transition_epoch.wrapping_add(1);
        }
    }

    /// Replace the local snapshot with an authoritative one from the host.
    pub fn set_state(&mut self, state: ComputerUseState, cx: &mut Context<Self>) {
        self.state = state;
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    /// Change the popover visibility without a GPUI context (useful for tests/embedders).
    pub fn set_open(&mut self, open: bool) {
        self.set_open_inner(open);
    }

    /// Change the popover visibility and schedule a repaint.
    pub fn set_open_with_cx(&mut self, open: bool, cx: &mut Context<Self>) {
        self.set_open_inner(open);
        cx.notify();
    }

    pub fn toggle_open(&mut self) -> bool {
        self.set_open_inner(!self.open);
        self.open
    }

    /// The exact status label shown in the composer.
    pub fn status_text(&self) -> &'static str {
        if self.state.enabled { "电脑操作：仅本会话开启" } else { "电脑操作：关闭" }
    }

    /// The current-session application count shown next to the status.
    pub fn app_count_text(&self) -> String {
        format!("{} 个应用", self.state.active_app_count())
    }

    /// Flip the master switch, update the local snapshot, and notify the host.
    pub fn toggle_enabled(&mut self) -> bool {
        crate::actions::toggle_enabled(&mut self.state, self.host.as_deref())
    }

    /// Set one app grant locally and report it to the host.
    pub fn set_decision(&mut self, app_id: impl AsRef<str>, decision: GrantDecision) {
        crate::actions::set_decision(&mut self.state, self.host.as_deref(), app_id, decision);
    }

    fn render_chip(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let enabled = self.state.enabled;
        let status = self.status_text();
        let count_text = self.app_count_text();
        let icon_color = if enabled { c.accent } else { c.text_secondary };
        let label = format!("{status}，本会话用过 {count_text}");
        let mut chip = div()
            .id("computer-use-chip")
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .h(theme.metrics.control)
            .when(self.icon_only, |el| {
                el.w(theme.metrics.control).justify_center().px(px(0.0)).rounded(theme.radii.pill)
            })
            .when(!self.icon_only, |el| el.px(theme.spacing.md).rounded(theme.radii.md))
            .border_1()
            .border_color(if self.open { c.border_strong } else { rgba(0x00000000) })
            .bg(if self.open { c.surface_muted } else { rgba(0x00000000) })
            .text_color(if enabled { c.text_primary } else { c.text_secondary })
            .text_size(theme.typography.xs)
            .font(fonts::ui_font())
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover).border_color(c.border_strong))
            .active(|s| s.opacity(0.82))
            .aria_label(label)
            .child(icons::icon(Icon::Monitor).text_color(icon_color));
        if !self.icon_only {
            chip = chip
                .child(status)
                .child(div().text_color(c.text_muted).child("·"))
                .child(div().text_color(c.text_muted).child(count_text))
                .child(icons::icon(Icon::ChevronDown).text_color(c.text_muted));
        }
        chip.on_click(cx.listener(|this, _, _, cx| {
            this.toggle_open();
            cx.notify();
        }))
    }

    fn render_popover(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let enabled = self.state.enabled;

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(icons::icon(Icon::Monitor).text_color(c.accent))
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("电脑操作"),
                    ),
            )
            .child(components::icon_button(theme, "computer-use-popover-close", Icon::X).on_click(
                cx.listener(|this, _, _, cx| {
                    this.set_open(false);
                    cx.notify();
                }),
            ));

        let toggle_row = div()
            .id("computer-use-master-toggle")
            .flex()
            .items_center()
            .justify_between()
            .h(theme.metrics.control)
            .px(theme.spacing.sm)
            .rounded(theme.radii.sm)
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.xxs)
                    .child(div().text_size(theme.typography.sm).child("总开关"))
                    .child(
                        div().text_size(theme.typography.micro).text_color(c.text_muted).child(if enabled {
                            "仅本会话开启"
                        } else {
                            "默认关闭"
                        }),
                    ),
            )
            .child(components::switch(theme, enabled))
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_enabled();
                cx.notify();
            }));

        let section_title = div()
            .text_size(theme.typography.micro)
            .text_color(c.text_muted)
            .child(format!("本会话应用（{}）", self.state.active_app_count()));

        let mut apps: Vec<AppId> = self.state.active_apps.iter().cloned().collect();
        apps.sort_by(|left, right| left.as_str().cmp(right.as_str()));
        let mut app_list = div().flex().flex_col().gap(theme.spacing.xxs);
        if apps.is_empty() {
            app_list = app_list.child(
                div()
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xs)
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child("本会话尚未使用应用"),
            );
        }
        for app_id in apps {
            let app_for_click = app_id.clone();
            let decision = self.state.decision_for(app_id.as_str());
            let status_color = if decision.is_allow() {
                c.accent
            } else if decision == GrantDecision::AlwaysDeny {
                c.danger
            } else {
                c.text_muted
            };
            let row = div()
                .id(format!("computer-use-app-{}", app_id.as_str()))
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.sm)
                .h(theme.metrics.row)
                .px(theme.spacing.sm)
                .rounded(theme.radii.sm)
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .overflow_hidden()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_primary)
                        .child(app_id.display_name().to_string()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(theme.typography.micro)
                        .text_color(status_color)
                        .child(decision.label_zh()),
                )
                .child(
                    components::button(
                        theme,
                        format!("computer-use-authorize-{}", app_id.as_str()),
                        "授权",
                        ButtonVariant::Secondary,
                    )
                    .h(theme.metrics.icon_button)
                    .px(theme.spacing.md)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(host) = &this.host {
                            host.request_grant(&app_for_click);
                        }
                        cx.notify();
                    })),
                );
            app_list = app_list.child(row);
        }

        let footer = div()
            .flex()
            .items_center()
            .justify_end()
            .pt(theme.spacing.xs)
            .border_t_1()
            .border_color(c.border)
            .child(
                components::button(theme, "computer-use-manage-grants", "管理授权…", ButtonVariant::Ghost)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(host) = &this.host {
                            host.open_settings();
                        }
                        this.set_open(false);
                        cx.notify();
                    })),
            );

        let bounds_sink = self.popover_bounds.clone();
        let measure = canvas(
            move |bounds, _window, _cx| {
                *bounds_sink.borrow_mut() = Some(bounds);
                bounds
            },
            |_bounds, _prepaint, _window, _cx| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        div()
            .id("computer-use-popover")
            .absolute()
            .bottom(theme.metrics.control + theme.spacing.xs)
            .left_0()
            .w(px(340.0))
            .occlude()
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .p(theme.spacing.md)
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border_strong)
            .bg(c.elevated)
            .shadow_lg()
            .text_color(c.text_primary)
            .child(measure)
            .child(header)
            .child(toggle_row)
            .child(section_title)
            .child(app_list)
            .child(footer)
    }
}

impl Render for ComposerComputerUseChip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_mode(self.theme);
        let mut root = div().relative().flex().flex_col().items_start().child(self.render_chip(&theme, cx));
        if self.open {
            let popover = self.render_popover(&theme, cx);
            let popover = div().absolute().bottom(px(40.0)).left_0().child(popover);
            root = root.child(motion::reveal(
                ("computer-use-popover-enter", self.transition_epoch),
                popover,
                self.reveal_spec(MotionSpeed::Fast, 0.0),
            ));
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use just_computer::{ComputerUseState, GrantDecision};

    use super::ComposerComputerUseChip;
    use crate::host::ComputerUseHost;

    #[derive(Default)]
    struct RecordingHost {
        sessions: Mutex<Vec<String>>,
        enabled: Mutex<Vec<bool>>,
        grants: Mutex<Vec<(String, GrantDecision)>>,
        requested: Mutex<Vec<String>>,
        opened: Mutex<usize>,
    }

    impl ComputerUseHost for RecordingHost {
        fn session_started(&self, session_id: &str) {
            self.sessions.lock().unwrap().push(session_id.to_string());
        }

        fn enabled_changed(&self, enabled: bool) {
            self.enabled.lock().unwrap().push(enabled);
        }

        fn grant_changed(&self, app_id: &just_computer::AppId, decision: GrantDecision) {
            self.grants.lock().unwrap().push((app_id.as_str().to_string(), decision));
        }

        fn request_grant(&self, app_id: &just_computer::AppId) {
            self.requested.lock().unwrap().push(app_id.as_str().to_string());
        }

        fn open_settings(&self) {
            *self.opened.lock().unwrap() += 1;
        }
    }

    #[test]
    fn default_chip_is_off_and_shows_zero_apps() {
        let chip = ComposerComputerUseChip::new(ComputerUseState::default());
        assert!(!chip.state().enabled);
        assert_eq!(chip.status_text(), "电脑操作：关闭");
        assert_eq!(chip.app_count_text(), "0 个应用");
        assert!(!chip.is_open());
    }

    #[test]
    fn enabled_chip_counts_session_apps() {
        let mut state = ComputerUseState::default();
        state.begin_session("conversation-1");
        state.set_enabled(true);
        state.record_active_app("exe:c:/demo/notepad.exe");
        state.record_active_app("exe:c:/demo/notepad.exe");
        let chip = ComposerComputerUseChip::new(state);
        assert_eq!(chip.status_text(), "电脑操作：仅本会话开启");
        assert_eq!(chip.app_count_text(), "1 个应用");
    }

    #[test]
    fn toggle_reports_to_host_and_updates_local_snapshot() {
        let host = Arc::new(RecordingHost::default());
        let mut chip = ComposerComputerUseChip::new(ComputerUseState::default()).with_host(host.clone());
        assert!(chip.toggle_enabled());
        assert!(chip.state().enabled);
        let session = chip.state().active_session().expect("enabling must create a session").to_string();
        assert_eq!(host.sessions.lock().unwrap().as_slice(), std::slice::from_ref(&session));
        assert_eq!(host.enabled.lock().unwrap().as_slice(), &[true]);
        assert!(!chip.toggle_enabled());
        assert!(!chip.state().enabled);
        assert_eq!(chip.state().active_session(), Some(session.as_str()));
        assert_eq!(host.enabled.lock().unwrap().as_slice(), &[true, false]);
        assert!(chip.toggle_enabled());
        assert_eq!(chip.state().active_session(), Some(session.as_str()));
        assert_eq!(host.sessions.lock().unwrap().len(), 1);
        assert_eq!(host.enabled.lock().unwrap().as_slice(), &[true, false, true]);
    }

    #[test]
    fn enabling_chip_without_session_establishes_one_for_access() {
        let app = r"C:\Demo\Notes.EXE";
        let mut state = ComputerUseState::default();
        state.set_decision(app, GrantDecision::AlwaysAllow);
        assert!(!state.can_use_app(app));
        let mut chip = ComposerComputerUseChip::new(state);
        assert!(chip.toggle_enabled());
        assert!(chip.state().active_session().is_some());
        assert!(chip.state().can_use_app(app));
        assert!(chip.state().can_use_app("exe:c:/demo/notes.exe"));
    }

    #[test]
    fn grant_choice_is_applied_and_reported() {
        let host = Arc::new(RecordingHost::default());
        let mut chip = ComposerComputerUseChip::new(ComputerUseState::default()).with_host(host.clone());
        chip.set_decision(r"C:\Demo\Notes.EXE", GrantDecision::AlwaysAllow);
        assert_eq!(chip.state().decision_for("exe:c:/demo/notes.exe"), GrantDecision::AlwaysAllow);
        assert_eq!(
            host.grants.lock().unwrap().as_slice(),
            &[("exe:c:/demo/notes.exe".to_string(), GrantDecision::AlwaysAllow)],
        );
        assert!(chip.toggle_open());
        assert!(chip.is_open());
        chip.set_open(false);
        assert!(!chip.is_open());
    }

    #[test]
    fn popover_transitions_have_final_state_and_respect_reduce_motion() {
        use just_ui::motion::MotionSpeed;

        let mut chip = ComposerComputerUseChip::new(ComputerUseState::default());
        let initial = chip.transition_epoch();
        let spec = chip.reveal_spec(MotionSpeed::Fast, 0.0).expect("motion enabled");
        assert_eq!(spec.duration_ms, 120);
        assert_eq!(spec.opacity_at(0.0), 0.0);
        assert_eq!(spec.opacity_at(1.0), 1.0);
        assert!(chip.toggle_open());
        let opened = chip.transition_epoch();
        assert!(opened > initial);
        chip.set_open(true);
        assert_eq!(chip.transition_epoch(), opened, "no-op open must not replay");
        chip.set_open(false);
        assert!(chip.transition_epoch() > opened);
        let chip = chip.with_reduce_motion(true);
        assert!(!chip.motion_enabled());
        assert!(chip.reveal_spec(MotionSpeed::Fast, 0.0).is_none());
        assert!(chip.with_reduce_motion(false).reveal_spec(MotionSpeed::Fast, 0.0).is_some());
    }
}
