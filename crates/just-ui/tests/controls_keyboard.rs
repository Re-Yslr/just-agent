//! 真实 GPUI 窗口键盘测试：用 Tab（window.focus_next）依次聚焦 checkbox、segmented_tabs、
//! action_button，并用 Enter/Space 激活，验证控件状态；同时确认禁用按钮不参与 Tab 顺序。

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, Bounds, Context, FocusHandle, IntoElement, Keystroke, QuitMode, Render, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, size,
};
use just_ui::components::ButtonVariant;
use just_ui::controls;
use just_ui::{Theme, ThemeMode};

#[derive(Debug)]
struct ProbeState {
    checked: bool,
    segment: &'static str,
    actions: u32,
    disabled_actions: u32,
}

impl Default for ProbeState {
    fn default() -> Self {
        Self { checked: false, segment: "a", actions: 0, disabled_actions: 0 }
    }
}

struct KeyProbe {
    focus: FocusHandle,
    focus_slot: Rc<RefCell<Option<FocusHandle>>>,
    state: Rc<RefCell<ProbeState>>,
}

impl Render for KeyProbe {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_mode(ThemeMode::Dark);
        let (checked, segment) = {
            let state = self.state.borrow();
            (state.checked, state.segment)
        };
        *self.focus_slot.borrow_mut() = Some(self.focus.clone());
        let checkbox_state = self.state.clone();
        let tab_state = self.state.clone();
        let action_state = self.state.clone();
        let disabled_state = self.state.clone();
        div()
            .id("probe-root")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .child(controls::checkbox(
                &theme,
                "probe-checkbox",
                checked,
                false,
                false,
                "探针复选框",
                cx,
                move |_this, _cx| {
                    let mut state = checkbox_state.borrow_mut();
                    state.checked = !state.checked;
                },
            ))
            .child(controls::segmented_tabs(
                &theme,
                "probe-tabs",
                &[("a", "选项甲"), ("b", "选项乙")],
                segment,
                cx,
                move |_this, id, _cx| {
                    tab_state.borrow_mut().segment = id;
                },
            ))
            .child(controls::action_button(
                &theme,
                "probe-action",
                "执行",
                ButtonVariant::Primary,
                false,
                "执行测试动作",
                cx,
                move |_this, _cx| {
                    action_state.borrow_mut().actions += 1;
                },
            ))
            .child(controls::action_button(
                &theme,
                "probe-disabled",
                "不可用",
                ButtonVariant::Secondary,
                true,
                "不可用动作",
                cx,
                move |_this, _cx| {
                    disabled_state.borrow_mut().disabled_actions += 1;
                },
            ))
    }
}

fn press(key: &'static str, window: &mut Window, cx: &mut App) -> bool {
    window.dispatch_keystroke(Keystroke::parse(key).expect("valid keystroke"), cx)
}

#[derive(Debug, Default)]
struct Report {
    lines: Vec<String>,
    failures: Vec<String>,
}

impl Report {
    fn check(&mut self, condition: bool, message: impl Into<String>) {
        if !condition {
            self.failures.push(message.into());
        }
    }
    fn line(&mut self, text: impl Into<String>) {
        self.lines.push(text.into());
    }
}

#[test]
fn keyboard_activation_and_tab_order_for_controls() {
    let state = Rc::new(RefCell::new(ProbeState::default()));
    let report_slot: Rc<RefCell<Option<Report>>> = Rc::new(RefCell::new(None));
    let state_for_app = state.clone();
    let report_for_app = report_slot.clone();
    gpui_platform::application().with_quit_mode(QuitMode::LastWindowClosed).run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(640.0), px(480.0)), cx);
        let state_for_view = state_for_app.clone();
        let report_for_frame = report_for_app.clone();
        let task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Just Agent controls keyboard probe".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                let focus_slot: Rc<RefCell<Option<FocusHandle>>> = Rc::new(RefCell::new(None));
                let focus_slot_for_view = focus_slot.clone();
                let view = cx.new(|cx| KeyProbe {
                    focus: cx.focus_handle(),
                    focus_slot: focus_slot_for_view,
                    state: state_for_view.clone(),
                });
                let view_for_frame = view.clone();
                let state_for_frame = state_for_view.clone();
                window.on_next_frame(move |window, cx| {
                    view_for_frame.update(cx, |_view, cx| cx.notify());
                    window.refresh();
                    window.draw(cx).clear(cx);
                    let focus = focus_slot.borrow().clone().expect("root focus handle");
                    window.focus(&focus, cx);
                    let mut report = Report::default();
                    // 第一个 Tab 停靠点是复选框；Space 切换为选中。
                    window.focus_next(cx);
                    report.line(format!("space handled={}", press("space", window, cx)));
                    report.check(state_for_frame.borrow().checked, "checkbox not toggled by Space");
                    // 接着是两个分段按钮：跳过第一个，在第二个上按 Enter 选择「选项乙」。
                    window.focus_next(cx);
                    window.focus_next(cx);
                    report.line(format!("enter handled={}", press("enter", window, cx)));
                    report.check(
                        state_for_frame.borrow().segment == "b",
                        format!(
                            "segmented tab not selected by Enter: {:?}",
                            state_for_frame.borrow().segment
                        ),
                    );
                    // 下一个 tab 停靠点是「执行」按钮；Space 和 Enter 都应触发回调。
                    window.focus_next(cx);
                    report.line(format!("space handled={}", press("space", window, cx)));
                    report.line(format!("enter handled={}", press("enter", window, cx)));
                    report.check(
                        state_for_frame.borrow().actions == 2,
                        format!("action button activation count != 2: {:?}", *state_for_frame.borrow()),
                    );
                    // 禁用按钮不可聚焦：下一次 Tab 应回到复选框，Enter 再切换一次。
                    window.focus_next(cx);
                    report.line(format!("enter handled={}", press("enter", window, cx)));
                    report.check(
                        !state_for_frame.borrow().checked,
                        "checkbox not toggled by Enter after wrapping Tab order",
                    );
                    report.check(
                        state_for_frame.borrow().disabled_actions == 0,
                        "disabled action button was activated by keyboard",
                    );
                    // Shift+Tab 回到「执行」按钮，Enter 再触发一次。
                    window.focus_prev(cx);
                    report.line(format!("enter handled={}", press("enter", window, cx)));
                    report.check(
                        state_for_frame.borrow().actions == 3,
                        format!(
                            "focus_prev + Enter did not reach action button: {:?}",
                            *state_for_frame.borrow()
                        ),
                    );
                    report.line(format!("final state: {:?}", *state_for_frame.borrow()));
                    *report_for_frame.borrow_mut() = Some(report);
                    cx.quit();
                });
                window.refresh();
                view
            },
        );
        task.detach_and_log_err(cx);
        cx.refresh_windows();
    });
    let report = report_slot.borrow_mut().take().expect("keyboard probe did not run");
    for line in &report.lines {
        println!("{line}");
    }
    assert!(report.failures.is_empty(), "keyboard probe failures:\n{}", report.failures.join("\n"));
    println!("CONTROLS_KEYBOARD_PROBE_OK: {} lines", report.lines.len());
}
