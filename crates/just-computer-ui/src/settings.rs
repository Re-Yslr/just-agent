//! Full settings section for computer use.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, Render, Window, div, px};
use just_computer::{AppId, ComputerUseSettings, ComputerUseState, GrantDecision};
use just_ui::components::{self, ButtonVariant};
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::motion::{self, MotionSpeed, RevealSpec};
use just_ui::theme::{Theme, ThemeMode};

use crate::host::ComputerUseHost;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingToggle {
    LivePreview,
    ActionAnimation,
    AllowSystemInput,
}

struct ToggleRow {
    id: &'static str,
    label: &'static str,
    description: &'static str,
    on: bool,
    toggle: SettingToggle,
}

/// An embeddable full-page section for computer-use permissions and behavior.
///
/// The view is presentation + local optimistic state only. It never calls Win32 and never
/// writes a system authorization database; persistence belongs to the host behind
/// [`ComputerUseHost`].
pub struct ComputerUseSettingsView {
    theme: ThemeMode,
    state: ComputerUseState,
    settings: ComputerUseSettings,
    host: Option<Arc<dyn ComputerUseHost>>,
    reduce_motion: bool,
    transition_epoch: u64,
}

impl ComputerUseSettingsView {
    pub fn new(state: ComputerUseState, settings: ComputerUseSettings) -> Self {
        Self {
            theme: ThemeMode::default(),
            state,
            settings,
            host: None,
            reduce_motion: false,
            transition_epoch: 0,
        }
    }

    pub fn with_theme(mut self, theme: ThemeMode) -> Self {
        self.theme = theme;
        self
    }

    pub fn with_host(mut self, host: Arc<dyn ComputerUseHost>) -> Self {
        self.host = Some(host);
        self
    }

    /// Disable or enable short switch/decision transitions (defaults to enabled).
    pub fn with_reduce_motion(mut self, reduce_motion: bool) -> Self {
        self.reduce_motion = reduce_motion;
        self
    }

    pub fn state(&self) -> &ComputerUseState {
        &self.state
    }

    pub fn settings(&self) -> &ComputerUseSettings {
        &self.settings
    }

    pub fn theme_mode(&self) -> ThemeMode {
        self.theme
    }

    /// Whether short local transitions are enabled.
    pub fn motion_enabled(&self) -> bool {
        !self.reduce_motion
    }

    /// Monotonic key for switch and decision transition replay.
    pub fn transition_epoch(&self) -> u64 {
        self.transition_epoch
    }

    /// Short eased reveal used by the view; `None` when reduce_motion is on.
    pub fn reveal_spec(&self, speed: MotionSpeed, rise_px: f32) -> Option<RevealSpec> {
        RevealSpec::rise(&Theme::for_mode(self.theme), speed, self.reduce_motion, rise_px)
    }

    fn bump_transition(&mut self) {
        self.transition_epoch = self.transition_epoch.wrapping_add(1);
    }

    /// Replace the local snapshot with an authoritative one from the host.
    pub fn set_state(&mut self, state: ComputerUseState, cx: &mut Context<Self>) {
        self.state = state;
        self.bump_transition();
        cx.notify();
    }

    /// Replace the local settings snapshot with an authoritative one from the host.
    pub fn set_settings(&mut self, settings: ComputerUseSettings, cx: &mut Context<Self>) {
        self.settings = settings;
        self.bump_transition();
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    /// Apps with an explicit grant record (AlwaysAllow, AlwaysDeny, or stored Ask).
    /// Merely being used in the session without a grant record does not list an app here.
    pub fn granted_apps(&self) -> Vec<AppId> {
        self.state.grants.keys().cloned().collect()
    }

    pub fn toggle_enabled(&mut self) -> bool {
        let enabled = crate::actions::toggle_enabled(&mut self.state, self.host.as_deref());
        self.bump_transition();
        enabled
    }

    pub fn set_decision(&mut self, app_id: impl AsRef<str>, decision: GrantDecision) {
        crate::actions::set_decision(&mut self.state, self.host.as_deref(), app_id, decision);
        self.bump_transition();
    }

    pub fn toggle_live_preview(&mut self) -> bool {
        self.settings.live_preview = !self.settings.live_preview;
        self.report_settings();
        self.settings.live_preview
    }

    pub fn toggle_action_animation(&mut self) -> bool {
        self.settings.action_animation = !self.settings.action_animation;
        self.report_settings();
        self.settings.action_animation
    }

    pub fn toggle_allow_system_input(&mut self) -> bool {
        self.settings.allow_system_input = !self.settings.allow_system_input;
        self.report_settings();
        self.settings.allow_system_input
    }

    fn report_settings(&self) {
        if let Some(host) = &self.host {
            host.settings_changed(&self.settings);
        }
    }

    fn toggle_setting(&mut self, toggle: SettingToggle, cx: &mut Context<Self>) {
        match toggle {
            SettingToggle::LivePreview => {
                self.toggle_live_preview();
            }
            SettingToggle::ActionAnimation => {
                self.toggle_action_animation();
            }
            SettingToggle::AllowSystemInput => {
                self.toggle_allow_system_input();
            }
        }
        cx.notify();
    }

    fn render_toggle_row(&self, theme: &Theme, cx: &mut Context<Self>, row: ToggleRow) -> gpui::AnyElement {
        let ToggleRow { id, label, description, on, toggle } = row;
        let c = theme.colors;
        let control = div()
            .id(id)
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.md)
            .h(theme.metrics.top_bar)
            .px(theme.spacing.lg)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.xxs)
                    .child(div().text_size(theme.typography.sm).text_color(c.text_primary).child(label))
                    .child(
                        div().text_size(theme.typography.micro).text_color(c.text_muted).child(description),
                    ),
            )
            .child(components::switch(theme, on))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_setting(toggle, cx)));
        motion::reveal((id, if on { 1u64 } else { 0u64 }), control, self.reveal_spec(MotionSpeed::Fast, 0.0))
    }

    fn render_settings(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let enabled = self.state.enabled;

        let header = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(icons::icon(Icon::Monitor).text_color(c.text_secondary))
                    .child(
                        div()
                            .text_size(theme.typography.xl)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("电脑操作"),
                    ),
            )
            .child(
                div()
                    .text_size(theme.typography.sm)
                    .text_color(c.text_secondary)
                    .child("默认关闭。开启后，仅本会话中明确允许的应用可被操作；系统鼠标和键盘默认不启用。"),
            );

        let master = div()
            .id("computer-use-settings-master")
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.md)
            .h(theme.metrics.top_bar)
            .px(theme.spacing.lg)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(if enabled { c.accent } else { c.border })
            .bg(c.surface)
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.xxs)
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .child("总开关"),
                    )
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

        let mut apps_list = div().flex().flex_col().gap(theme.spacing.sm);
        let apps = self.granted_apps();
        if apps.is_empty() {
            apps_list = apps_list.child(
                div()
                    .px(theme.spacing.lg)
                    .py(theme.spacing.lg)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface_muted)
                    .text_size(theme.typography.sm)
                    .text_color(c.text_muted)
                    .child("暂无已授权应用。首次使用时会按应用询问授权。"),
            );
        }
        for app_id in apps {
            let current = self.state.decision_for(app_id.as_str());
            let app_for_name = app_id.display_name().to_string();
            let app_key = app_id.as_str().to_string();
            let mut decisions = div().flex().flex_none().items_center().gap(theme.spacing.xs);
            for decision in [GrantDecision::AlwaysAllow, GrantDecision::AlwaysDeny, GrantDecision::Ask] {
                let selected = current == decision;
                let variant = if selected { ButtonVariant::Primary } else { ButtonVariant::Secondary };
                let app_for_click = app_id.clone();
                decisions = decisions.child(
                    components::button(
                        theme,
                        format!("computer-use-settings-grant-{}-{}", app_id.as_str(), decision.id_slug()),
                        decision.label_zh(),
                        variant,
                    )
                    .h(theme.metrics.icon_button)
                    .px(theme.spacing.md)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_decision(app_for_click.clone(), decision);
                        cx.notify();
                    })),
                );
            }
            let row = div()
                .id(format!("computer-use-settings-app-{}", app_id.as_str()))
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.md)
                .p(theme.spacing.lg)
                .rounded(theme.radii.md)
                .border_1()
                .border_color(c.border)
                .bg(c.surface)
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(theme.spacing.xxs)
                        .child(
                            div()
                                .text_size(theme.typography.sm)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c.text_primary)
                                .child(app_for_name),
                        )
                        .child(
                            div().text_size(theme.typography.micro).text_color(c.text_muted).child(app_key),
                        ),
                )
                .child(decisions);
            apps_list = apps_list.child(motion::reveal(
                format!("computer-use-settings-app-row-{}-{}", app_id.as_str(), current.id_slug()),
                row,
                self.reveal_spec(MotionSpeed::Fast, 0.0),
            ));
        }

        let apps_section = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("已授权应用"),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.micro)
                            .text_color(c.text_muted)
                            .child("按应用保存授权；不会写入系统授权数据库"),
                    ),
            )
            .child(apps_list);

        let behavior_section = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .child(
                div()
                    .text_size(theme.typography.sm)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text_primary)
                    .child("行为"),
            )
            .child(self.render_toggle_row(
                theme,
                cx,
                ToggleRow {
                    id: "computer-use-settings-live-preview",
                    label: "实时预览",
                    description: "执行操作时显示当前窗口的预览",
                    on: self.settings.live_preview,
                    toggle: SettingToggle::LivePreview,
                },
            ))
            .child(self.render_toggle_row(
                theme,
                cx,
                ToggleRow {
                    id: "computer-use-settings-action-animation",
                    label: "操作动画",
                    description: "在操作位置显示可视化动画",
                    on: self.settings.action_animation,
                    toggle: SettingToggle::ActionAnimation,
                },
            ))
            .child(self.render_toggle_row(
                theme,
                cx,
                ToggleRow {
                    id: "computer-use-settings-system-input",
                    label: "允许请求使用系统鼠标和键盘",
                    description: "默认关闭；需要用户明确开启",
                    on: self.settings.allow_system_input,
                    toggle: SettingToggle::AllowSystemInput,
                },
            ));

        div()
            .w_full()
            .max_w(px(760.0))
            .flex()
            .flex_col()
            .gap(theme.spacing.xl)
            .px(theme.spacing.xxl)
            .py(theme.spacing.xxl)
            .font(fonts::ui_font())
            .text_size(theme.typography.base)
            .text_color(c.text_primary)
            .child(header)
            .child(motion::reveal(
                ("computer-use-settings-master-row", self.transition_epoch),
                master,
                self.reveal_spec(MotionSpeed::Normal, 0.0),
            ))
            .child(apps_section)
            .child(behavior_section)
    }
}

impl Render for ComputerUseSettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_mode(self.theme);
        self.render_settings(&theme, cx)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use just_computer::{AppId, ComputerUseSettings, ComputerUseState, GrantDecision};

    use super::ComputerUseSettingsView;
    use crate::host::ComputerUseHost;

    #[derive(Default)]
    struct RecordingHost {
        sessions: Mutex<Vec<String>>,
        enabled: Mutex<Vec<bool>>,
        grants: Mutex<Vec<(String, GrantDecision)>>,
        settings: Mutex<Vec<ComputerUseSettings>>,
    }

    impl ComputerUseHost for RecordingHost {
        fn session_started(&self, session_id: &str) {
            self.sessions.lock().unwrap().push(session_id.to_string());
        }

        fn enabled_changed(&self, enabled: bool) {
            self.enabled.lock().unwrap().push(enabled);
        }

        fn grant_changed(&self, app_id: &AppId, decision: GrantDecision) {
            self.grants.lock().unwrap().push((app_id.as_str().to_string(), decision));
        }

        fn settings_changed(&self, settings: &ComputerUseSettings) {
            self.settings.lock().unwrap().push(settings.clone());
        }
    }

    #[test]
    fn defaults_are_off_and_system_input_is_opt_in() {
        let view = ComputerUseSettingsView::new(ComputerUseState::default(), ComputerUseSettings::default());
        assert!(!view.state().enabled);
        assert!(view.settings().live_preview);
        assert!(view.settings().action_animation);
        assert!(!view.settings().allow_system_input);
        assert!(view.granted_apps().is_empty());
    }

    #[test]
    fn granted_apps_lists_only_explicit_grant_records() {
        let mut state = ComputerUseState::default();
        state.begin_session("conversation-1");
        state.set_enabled(true);
        state.record_active_app("exe:c:/demo/notes.exe");
        state.set_decision("exe:c:/demo/calc.exe", GrantDecision::AlwaysAllow);
        state.set_decision(r"C:\Demo\Ask.EXE", GrantDecision::Ask);
        let view = ComputerUseSettingsView::new(state, ComputerUseSettings::default());
        assert_eq!(
            view.granted_apps(),
            vec![AppId::new("exe:c:/demo/ask.exe"), AppId::new("exe:c:/demo/calc.exe")],
        );
        assert!(!view.granted_apps().contains(&AppId::new("exe:c:/demo/notes.exe")));
    }

    #[test]
    fn settings_switches_report_to_host() {
        let host = Arc::new(RecordingHost::default());
        let mut view =
            ComputerUseSettingsView::new(ComputerUseState::default(), ComputerUseSettings::default())
                .with_host(host.clone());

        assert!(!view.toggle_live_preview());
        assert!(!view.toggle_action_animation());
        assert!(view.toggle_allow_system_input());
        assert!(view.settings().allow_system_input);
        let reported = host.settings.lock().unwrap();
        assert_eq!(reported.len(), 3);
        assert!(!reported[0].live_preview);
        assert!(!reported[1].action_animation);
        assert!(reported[2].allow_system_input);
    }

    #[test]
    fn master_switch_and_app_decisions_update_and_report() {
        let host = Arc::new(RecordingHost::default());
        let mut view =
            ComputerUseSettingsView::new(ComputerUseState::default(), ComputerUseSettings::default())
                .with_host(host.clone());

        assert!(view.toggle_enabled());
        assert!(view.state().active_session().is_some());
        assert_eq!(host.sessions.lock().unwrap().len(), 1);
        assert!(view.state().enabled);
        view.set_decision(r"C:\Demo\Notes.EXE", GrantDecision::AlwaysDeny);
        assert_eq!(view.state().decision_for("exe:c:/demo/notes.exe"), GrantDecision::AlwaysDeny);
        assert_eq!(host.enabled.lock().unwrap().as_slice(), &[true]);
        assert_eq!(
            host.grants.lock().unwrap().as_slice(),
            &[("exe:c:/demo/notes.exe".to_string(), GrantDecision::AlwaysDeny)],
        );
    }

    #[test]
    fn settings_transitions_have_final_state_and_respect_reduce_motion() {
        use just_ui::motion::MotionSpeed;

        let mut view =
            ComputerUseSettingsView::new(ComputerUseState::default(), ComputerUseSettings::default());
        let initial = view.transition_epoch();
        let spec = view.reveal_spec(MotionSpeed::Normal, 0.0).expect("motion enabled");
        assert_eq!(spec.duration_ms, 180);
        assert_eq!(spec.opacity_at(0.0), 0.0);
        assert_eq!(spec.opacity_at(1.0), 1.0);
        assert!(view.motion_enabled());
        assert!(view.toggle_enabled());
        let after_master = view.transition_epoch();
        assert!(after_master > initial);
        view.set_decision(r"C:\Demo\Notes.EXE", GrantDecision::AlwaysAllow);
        assert!(view.transition_epoch() > after_master);
        let mut view = view.with_reduce_motion(true);
        assert!(!view.motion_enabled());
        assert!(view.reveal_spec(MotionSpeed::Fast, 0.0).is_none());
        assert!(view.reveal_spec(MotionSpeed::Normal, 0.0).is_none());
        let before_toggle = view.transition_epoch();
        assert!(!view.toggle_live_preview());
        assert!(!view.settings().live_preview);
        assert_eq!(view.transition_epoch(), before_toggle);
        let view = view.with_reduce_motion(false);
        assert!(view.motion_enabled());
        assert!(view.reveal_spec(MotionSpeed::Fast, 0.0).is_some());
    }
}
