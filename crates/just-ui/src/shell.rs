//! The Codex-style shell: a single left sidebar, a quiet centre column, a collapsed
//! Review panel, a full-window settings skeleton and a centred modal example.
//!
//! This is a static, truthful skeleton: every list is a real empty state. No example
//! conversations, projects or messages are invented. State transitions are pure and
//! unit tested; application wiring lives in just-app.

use crate::components::{self, ButtonVariant, ToastKind};
use crate::fonts;
use crate::icons::{self, Icon};
use crate::motion::{self, MotionSpeed, RevealSpec};
use crate::theme::{TextRole, Theme, ThemeMode};
use gpui::prelude::*;
use gpui::{App, Context, Div, FocusHandle, Focusable, KeyBinding, Render, Stateful, Window, div, px};

/// Default width of the single left sidebar, in logical pixels.
pub const SIDEBAR_WIDTH: f32 = 248.0;
/// Default width of the Review panel when expanded, in logical pixels.
pub const REVIEW_PANEL_WIDTH: f32 = 336.0;
/// Smallest centre column we design for at the 960px minimum window width.
pub const MIN_CENTER_WIDTH: f32 = 360.0;

/// Keyboard actions the shell understands. Bound in just-app via [`bind_shell_keys`].
pub mod actions {
    use gpui::actions;

    actions!(just_shell, [ToggleSidebar, ToggleTheme, DismissOverlay]);
}

/// Tabs of the right-hand Review panel (in order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReviewTab {
    #[default]
    Session,
    Review,
    Files,
    Timeline,
    SideChat,
}

impl ReviewTab {
    pub const ALL: [Self; 5] = [Self::Session, Self::Review, Self::Files, Self::Timeline, Self::SideChat];

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Session => "会话",
            Self::Review => "审阅",
            Self::Files => "文件",
            Self::Timeline => "时间线",
            Self::SideChat => "侧边对话",
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Session => "review-tab-session",
            Self::Review => "review-tab-review",
            Self::Files => "review-tab-files",
            Self::Timeline => "review-tab-timeline",
            Self::SideChat => "review-tab-sidechat",
        }
    }

    /// 从持久化字符串恢复；未知值回退到默认「会话」。
    pub fn from_id_or_default(value: &str) -> Self {
        match value {
            "review" => Self::Review,
            "files" => Self::Files,
            "timeline" => Self::Timeline,
            "sidechat" => Self::SideChat,
            _ => Self::Session,
        }
    }

    /// 持久化字符串值。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Review => "review",
            Self::Files => "files",
            Self::Timeline => "timeline",
            Self::SideChat => "sidechat",
        }
    }

    /// (empty title, empty hint) — all real empty states, never invented data.
    pub const fn empty_copy(self) -> (&'static str, &'static str) {
        match self {
            Self::Session => ("暂无会话信息", "当前对话还没有可显示的环境与子智能体。"),
            Self::Review => ("没有待审阅的更改", "Just 修改文件后，变更会显示在这里。"),
            Self::Files => ("暂无文件变更", "当前工作区没有可显示的文件。"),
            Self::Timeline => ("暂无时间线", "任务运行后，时间线会记录每一步。"),
            Self::SideChat => ("暂无侧边对话", "从消息创建侧边对话后会显示在这里。"),
        }
    }
}

/// Categories of the full-window settings page, in the required order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsSection {
    #[default]
    General,
    Appearance,
    ModelsProviders,
    Permissions,
    SystemPrompt,
    Skill,
    Mcp,
    ComputerUse,
    Plugins,
    Shortcuts,
    About,
}

impl SettingsSection {
    pub const ALL: [Self; 11] = [
        Self::General,
        Self::Appearance,
        Self::ModelsProviders,
        Self::Permissions,
        Self::SystemPrompt,
        Self::Skill,
        Self::Mcp,
        Self::ComputerUse,
        Self::Plugins,
        Self::Shortcuts,
        Self::About,
    ];

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::General => "通用",
            Self::Appearance => "外观",
            Self::ModelsProviders => "模型与提供商",
            Self::Permissions => "权限",
            Self::SystemPrompt => "系统提示词",
            Self::Skill => "Skill",
            Self::Mcp => "MCP",
            Self::ComputerUse => "电脑操作",
            Self::Plugins => "插件",
            Self::Shortcuts => "快捷键",
            Self::About => "关于",
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::General => "settings-section-general",
            Self::Appearance => "settings-section-appearance",
            Self::ModelsProviders => "settings-section-models",
            Self::Permissions => "settings-section-permissions",
            Self::SystemPrompt => "settings-section-prompt",
            Self::Skill => "settings-section-skill",
            Self::Mcp => "settings-section-mcp",
            Self::ComputerUse => "settings-section-computer-use",
            Self::Plugins => "settings-section-plugins",
            Self::Shortcuts => "settings-section-shortcuts",
            Self::About => "settings-section-about",
        }
    }
}

/// Pure UI state of the Codex shell. Kept separate from the GPUI entity so it can be
/// constructed and tested without a window or GPU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellState {
    pub theme: ThemeMode,
    pub sidebar_open: bool,
    pub review_open: bool,
    pub review_tab: ReviewTab,
    pub settings_open: bool,
    pub settings_section: SettingsSection,
    pub modal_open: bool,
    pub toast: Option<String>,
    /// Short label shown next to the pointer while a control is hovered. None by default.
    pub hover_tip: Option<&'static str>,
}

impl Default for ShellState {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Dark,
            sidebar_open: true,
            review_open: false,
            review_tab: ReviewTab::Session,
            settings_open: false,
            settings_section: SettingsSection::General,
            modal_open: false,
            toast: None,
            hover_tip: None,
        }
    }
}

impl ShellState {
    pub fn new(theme: ThemeMode) -> Self {
        Self { theme, ..Self::default() }
    }

    pub fn toggle_sidebar(&mut self) {
        self.sidebar_open = !self.sidebar_open;
    }

    pub fn toggle_review(&mut self) {
        self.review_open = !self.review_open;
    }

    pub fn toggle_theme(&mut self) {
        self.theme = self.theme.toggle();
    }

    pub fn open_settings(&mut self) {
        self.settings_open = true;
        self.modal_open = false;
    }

    pub fn close_settings(&mut self) {
        self.settings_open = false;
    }

    pub fn open_modal(&mut self) {
        self.modal_open = true;
    }

    /// Esc: dismiss the topmost overlay (modal → settings → review → toast).
    pub fn dismiss_top_layer(&mut self) -> bool {
        if self.modal_open {
            self.modal_open = false;
            true
        } else if self.settings_open {
            self.settings_open = false;
            true
        } else if self.review_open {
            self.review_open = false;
            true
        } else if self.toast.is_some() {
            self.toast = None;
            true
        } else {
            false
        }
    }
}

/// The root GPUI view of the Codex-style shell.
pub struct CodexShell {
    state: ShellState,
    focus_handle: FocusHandle,
    did_initial_focus: bool,
    reduce_motion: bool,
}

impl CodexShell {
    pub fn new(theme: ThemeMode, cx: &mut Context<Self>) -> Self {
        Self {
            state: ShellState::new(theme),
            focus_handle: cx.focus_handle(),
            did_initial_focus: false,
            reduce_motion: false,
        }
    }

    pub fn state(&self) -> &ShellState {
        &self.state
    }

    pub fn set_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.state.theme = mode;
        cx.notify();
    }

    /// Whether local transitions are disabled for this shell (defaults to false).
    pub fn reduce_motion(&self) -> bool {
        self.reduce_motion
    }

    /// Disable or re-enable local transitions; GPUI's app-level reduce-motion preference
    /// is also honored automatically by the animation elements.
    pub fn set_reduce_motion(&mut self, reduce_motion: bool, cx: &mut Context<Self>) {
        self.reduce_motion = reduce_motion;
        cx.notify();
    }

    /// Builder form for embedders that set the preference before mounting the shell.
    pub fn with_reduce_motion(mut self, reduce_motion: bool) -> Self {
        self.reduce_motion = reduce_motion;
        self
    }

    fn toggle_theme_now(&mut self, cx: &mut Context<Self>) {
        self.state.toggle_theme();
        self.state.toast = Some(format!("已切换为{}主题", self.state.theme.label_zh()));
        self.state.hover_tip = None;
        cx.notify();
    }

    fn set_hover_tip(&mut self, text: &'static str, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            if self.state.hover_tip != Some(text) {
                self.state.hover_tip = Some(text);
                cx.notify();
            }
        } else if self.state.hover_tip == Some(text) {
            self.state.hover_tip = None;
            cx.notify();
        }
    }

    fn on_toggle_sidebar(&mut self, _: &actions::ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.state.toggle_sidebar();
        cx.notify();
    }

    fn on_toggle_theme(&mut self, _: &actions::ToggleTheme, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_theme_now(cx);
    }

    fn on_dismiss_overlay(&mut self, _: &actions::DismissOverlay, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.dismiss_top_layer() {
            cx.notify();
        }
    }

    fn render_shell(&self, theme: &Theme, cx: &mut Context<Self>, compact: bool) -> Div {
        let mut root =
            div().size_full().flex().bg(theme.colors.background).text_color(theme.colors.text_primary);
        if self.state.sidebar_open {
            let sidebar = self.render_sidebar(theme, cx);
            root = root.child(motion::reveal(
                ("shell-sidebar-enter", 0u64),
                sidebar,
                shell_reveal(theme, self.reduce_motion, MotionSpeed::Fast, 0.0),
            ));
        }
        let main = self.render_main(theme, cx, compact);
        root = root.child(motion::reveal(
            ("shell-main-enter", 0u64),
            main,
            shell_reveal(theme, self.reduce_motion, MotionSpeed::Normal, 2.0),
        ));
        if self.state.review_open {
            let panel = self.render_review_panel(theme, cx);
            root = root.child(motion::reveal(
                ("shell-review-panel-enter", 0u64),
                panel,
                shell_reveal(theme, self.reduce_motion, MotionSpeed::Normal, 4.0),
            ));
        }
        root
    }

    fn render_sidebar(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = &theme.colors;
        let header = div()
            .h(theme.metrics.top_bar)
            .flex_none()
            .px(theme.spacing.lg)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(
                        div()
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(theme.radii.sm)
                            .bg(c.text_primary)
                            .text_color(c.background)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(theme.typography.sm)
                            .font_weight(gpui::FontWeight::BOLD)
                            .font(fonts::ui_font())
                            .child("J"),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.lg)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .font(fonts::ui_font())
                            .child("Just"),
                    ),
            )
            .child(
                components::icon_button(theme, "sidebar-collapse", Icon::PanelLeftClose)
                    .aria_label("收起侧栏")
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tip("收起侧栏（Ctrl+B）", *hovered, cx)
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.toggle_sidebar();
                        cx.notify();
                    })),
            );

        let new_chat = div()
            .id("sidebar-new-chat")
            .flex()
            .items_center()
            .justify_center()
            .gap(theme.spacing.xs)
            .h(theme.metrics.control)
            .w_full()
            .rounded(theme.radii.lg)
            .bg(c.accent)
            .text_color(c.accent_foreground)
            .text_size(theme.typography.sm)
            .font_weight(gpui::FontWeight::MEDIUM)
            .font(fonts::ui_font())
            .cursor_pointer()
            .hover(move |s| s.bg(c.accent_hover))
            .active(|s| s.opacity(0.9))
            .child(icons::icon(Icon::Plus).text_color(c.accent_foreground))
            .child("新对话")
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.toast = Some("尚未接入会话服务".to_string());
                cx.notify();
            }));

        let search = div()
            .id("sidebar-search")
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .w_full()
            .h(theme.metrics.field)
            .px(theme.spacing.md)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border)
            .bg(c.input_background)
            .text_color(c.text_muted)
            .text_size(theme.typography.sm)
            .font(fonts::ui_font())
            .child(icons::icon(Icon::Search).text_color(c.text_muted))
            .child("搜索");

        let mut nav = div().flex().flex_col().gap(theme.spacing.xxs).px(theme.spacing.md);
        for (id, icon, label) in [
            ("nav-plugins", Icon::Blocks, "插件"),
            ("nav-skills-mcp", Icon::Sparkles, "Skill / MCP"),
            ("nav-automations", Icon::Workflow, "自动化"),
        ] {
            nav = nav.child(sidebar_nav_row(theme, id, icon, label));
        }

        let projects = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.xxs)
            .px(theme.spacing.md)
            .child(section_label(theme, "项目"))
            .child(
                div()
                    .mx(theme.spacing.xs)
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xs)
                    .text_size(theme.typography.sm)
                    .text_color(c.text_muted)
                    .font(fonts::ui_font())
                    .child("还没有项目"),
            );

        let chats = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.xxs)
            .px(theme.spacing.md)
            .child(section_label(theme, "聊天"))
            .child(
                div()
                    .mx(theme.spacing.xs)
                    .px(theme.spacing.sm)
                    .py(theme.spacing.xs)
                    .text_size(theme.typography.sm)
                    .text_color(c.text_muted)
                    .font(fonts::ui_font())
                    .child("还没有聊天"),
            );

        let settings_row = div()
            .id("open-settings")
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .h(theme.metrics.control)
            .w_full()
            .px(theme.spacing.md)
            .rounded(theme.radii.md)
            .text_color(c.text_secondary)
            .text_size(theme.typography.sm)
            .font(fonts::ui_font())
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover).text_color(c.text_primary))
            .active(|s| s.opacity(0.82))
            .child(icons::icon(Icon::Settings).text_color(c.text_secondary))
            .child("设置")
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.open_settings();
                cx.notify();
            }));

        let (theme_icon, theme_tip): (Icon, &'static str) = if self.state.theme == ThemeMode::Dark {
            (Icon::Sun, "切换到浅色（Ctrl+Shift+L）")
        } else {
            (Icon::Moon, "切换到深色（Ctrl+Shift+L）")
        };
        let theme_button = components::icon_button(theme, "toggle-theme", theme_icon)
            .aria_label(theme_tip)
            .on_hover(cx.listener(move |this, hovered, _, cx| this.set_hover_tip(theme_tip, *hovered, cx)))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_theme_now(cx)));

        let modal_link = components::icon_button(theme, "open-modal-example", Icon::CircleHelp)
            .aria_label("打开模态示例")
            .on_hover(cx.listener(|this, hovered, _, cx| this.set_hover_tip("打开模态示例", *hovered, cx)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.open_modal();
                cx.notify();
            }));

        div()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(c.sidebar)
            .border_r_1()
            .border_color(c.border)
            .child(header)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.sm)
                    .px(theme.spacing.md)
                    .pt(theme.spacing.xs)
                    .pb(theme.spacing.lg)
                    .child(new_chat)
                    .child(search),
            )
            .child(nav)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.md)
                    .pt(theme.spacing.lg)
                    .overflow_hidden()
                    .child(projects)
                    .child(chats),
            )
            .child(
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(c.border)
                    .px(theme.spacing.sm)
                    .py(theme.spacing.sm)
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.xxs)
                    .child(settings_row)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.xxs)
                            .px(theme.spacing.xs)
                            .child(theme_button)
                            .child(modal_link),
                    ),
            )
    }

    fn render_main(&self, theme: &Theme, cx: &mut Context<Self>, compact: bool) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme.colors.background)
            .child(self.render_top_bar(theme, cx))
            .child(self.render_message_empty(theme))
            .child(self.render_composer(theme, cx, compact))
    }

    fn render_top_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = &theme.colors;
        let mut bar = div()
            .h(theme.metrics.top_bar)
            .flex_none()
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .px(theme.spacing.lg)
            .border_b_1()
            .border_color(c.border);
        if !self.state.sidebar_open {
            bar = bar.child(
                components::icon_button(theme, "sidebar-expand", Icon::PanelLeftOpen)
                    .aria_label("展开侧栏")
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tip("展开侧栏（Ctrl+B）", *hovered, cx)
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.toggle_sidebar();
                        cx.notify();
                    })),
            );
        }
        let review_label = if self.state.review_open { "收起审阅" } else { "审阅" };
        let top_title = theme.text_style(TextRole::BodyStrong);
        bar = bar
            .child(
                div()
                    .text_size(top_title.size)
                    .font_weight(top_title.weight)
                    .text_color(top_title.color)
                    .font(fonts::ui_font())
                    .child("新对话"),
            )
            .child(
                div()
                    .id("workspace-path")
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .aria_label("工作区路径：未选择")
                    .child(icons::icon(Icon::Folder).flex_none().text_color(c.text_muted))
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_muted)
                            .font(fonts::ui_font())
                            .child("未选择工作区"),
                    ),
            )
            .child(div().flex_1())
            .child(
                components::dropdown(theme, "prompt-preset", "Just 默认")
                    .aria_label("提示词预设：Just 默认")
                    .on_hover(
                        cx.listener(|this, hovered, _, cx| this.set_hover_tip("提示词预设", *hovered, cx)),
                    ),
            )
            .child(
                components::button_with_icon(
                    theme,
                    "review-toggle",
                    review_label,
                    Icon::PanelRight,
                    ButtonVariant::Secondary,
                )
                .aria_label("审阅面板")
                .on_hover(
                    cx.listener(|this, hovered, _, cx| {
                        this.set_hover_tip("打开或收起审阅面板", *hovered, cx)
                    }),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.state.toggle_review();
                    cx.notify();
                })),
            );
        bar
    }

    fn render_message_empty(&self, theme: &Theme) -> Div {
        let display = theme.text_style(TextRole::Display);
        let caption = theme.text_style(TextRole::Caption);
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(theme.spacing.xs)
            .child(
                div()
                    .text_size(display.size)
                    .font_weight(display.weight)
                    .text_color(display.color)
                    .font(fonts::ui_font())
                    .child("今天想做点什么？"),
            )
            .child(
                div()
                    .text_size(caption.size)
                    .text_color(caption.color)
                    .font(fonts::ui_font())
                    .child("暂无消息"),
            )
    }

    fn render_composer(&self, theme: &Theme, cx: &mut Context<Self>, compact: bool) -> Div {
        let c = &theme.colors;
        let input_placeholder = div()
            .w_full()
            .min_h(px(50.0))
            .px(theme.spacing.lg)
            .pt(theme.spacing.lg)
            .pb(theme.spacing.xs)
            .text_size(theme.typography.lg)
            .text_color(c.text_muted)
            .font(fonts::ui_font())
            .child("输入消息…");

        let plus = components::icon_button(theme, "composer-plus", Icon::Plus)
            .aria_label("添加附件")
            .on_hover(cx.listener(|this, hovered, _, cx| this.set_hover_tip("添加附件", *hovered, cx)));
        let permission = components::dropdown(theme, "composer-permission", "权限：完全访问")
            .aria_label("权限模式")
            .on_hover(cx.listener(|this, hovered, _, cx| this.set_hover_tip("权限模式", *hovered, cx)));
        let computer = components::dropdown(theme, "composer-computer", "电脑操作：关")
            .aria_label("电脑操作")
            .on_hover(cx.listener(|this, hovered, _, cx| this.set_hover_tip("电脑操作", *hovered, cx)));
        let plan = components::dropdown(theme, "composer-plan", "计划模式")
            .aria_label("计划模式")
            .on_hover(cx.listener(|this, hovered, _, cx| this.set_hover_tip("计划模式", *hovered, cx)));
        let model = components::dropdown(theme, "composer-model", "模型 · 思考强度")
            .aria_label("模型与思考强度")
            .on_hover(cx.listener(|this, hovered, _, cx| this.set_hover_tip("模型与思考强度", *hovered, cx)));

        let send = div()
            .id("composer-send")
            .w(theme.metrics.control)
            .h(theme.metrics.control)
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radii.md)
            .bg(c.accent)
            .text_color(c.accent_foreground)
            .cursor_pointer()
            .hover(move |s| s.bg(c.accent_hover))
            .active(|s| s.opacity(0.82))
            .aria_label("发送")
            .on_hover(cx.listener(|this, hovered, _, cx| this.set_hover_tip("发送（Enter）", *hovered, cx)))
            .child(icons::icon(Icon::ArrowUp).text_color(c.accent_foreground))
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.toast = Some("请先输入消息".to_string());
                cx.notify();
            }));

        let bottom = if compact {
            div()
                .flex()
                .flex_col()
                .gap(theme.spacing.xs)
                .px(theme.spacing.sm)
                .pb(theme.spacing.sm)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.xs)
                        .child(plus)
                        .child(permission)
                        .child(computer)
                        .child(plan),
                )
                .child(
                    div().flex().items_center().justify_end().gap(theme.spacing.sm).child(model).child(send),
                )
        } else {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.sm)
                .px(theme.spacing.sm)
                .pb(theme.spacing.sm)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.xs)
                        .child(plus)
                        .child(permission)
                        .child(computer)
                        .child(plan),
                )
                .child(div().flex().items_center().gap(theme.spacing.sm).child(model).child(send))
        };

        let composer = div()
            .w_full()
            .flex()
            .flex_col()
            .rounded(theme.radii.composer)
            .border_1()
            .border_color(c.border)
            .bg(c.input_background)
            .shadow_xs()
            .child(input_placeholder)
            .child(bottom);

        div()
            .flex_none()
            .w_full()
            .px(theme.spacing.xxl)
            .pt(theme.spacing.sm)
            .pb(theme.spacing.lg)
            .flex()
            .flex_col()
            .items_center()
            .gap(theme.spacing.xs)
            .child(div().w_full().max_w(px(820.0)).child(composer))
    }

    fn render_review_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = &theme.colors;
        let heading = theme.text_style(TextRole::Heading);
        let mut tabs: Vec<gpui::AnyElement> = Vec::new();
        for tab in ReviewTab::ALL {
            let selected = self.state.review_tab == tab;
            let tab_item = div()
                .id(tab.id())
                .flex()
                .items_center()
                .h_full()
                .px(theme.spacing.sm)
                .text_size(theme.typography.xs)
                .text_color(if selected { c.text_primary } else { c.text_secondary })
                .font(fonts::ui_font())
                .cursor_pointer()
                .when(selected, |s| s.border_b_2().border_color(c.accent))
                .hover(move |s| s.bg(c.hover))
                .child(tab.label_zh())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.state.review_tab = tab;
                    cx.notify();
                }));
            tabs.push(tab_item.into_any_element());
        }

        let (empty_title, _) = self.state.review_tab.empty_copy();
        let tab_body = div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(theme.spacing.xxl)
            .child(
                div()
                    .text_size(theme.typography.base)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c.text_secondary)
                    .font(fonts::ui_font())
                    .child(empty_title),
            );
        let tab_body = motion::reveal(
            ("shell-review-tab-body", self.state.review_tab as usize),
            tab_body,
            shell_reveal(theme, self.reduce_motion, MotionSpeed::Normal, 3.0),
        );

        div()
            .w(px(REVIEW_PANEL_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(c.background)
            .border_l_1()
            .border_color(c.border)
            .child(
                div()
                    .h(theme.metrics.top_bar)
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(theme.spacing.lg)
                    .border_b_1()
                    .border_color(c.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.sm)
                            .child(icons::icon(Icon::PanelRight).flex_none().text_color(c.text_secondary))
                            .child(
                                div()
                                    .text_size(heading.size)
                                    .font_weight(heading.weight)
                                    .text_color(heading.color)
                                    .font(fonts::ui_font())
                                    .child("审阅"),
                            ),
                    )
                    .child(
                        components::icon_button(theme, "review-close", Icon::X)
                            .aria_label("关闭审阅")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.review_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .h(theme.metrics.field)
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xxs)
                    .px(theme.spacing.sm)
                    .border_b_1()
                    .border_color(c.border)
                    .children(tabs),
            )
            .child(tab_body)
    }

    fn render_settings(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = &theme.colors;
        let mut nav: Vec<gpui::AnyElement> = Vec::new();
        for section in SettingsSection::ALL {
            let selected = self.state.settings_section == section;
            let row_style = theme.text_style(TextRole::Secondary);
            let row = div()
                .id(section.id())
                .flex()
                .items_center()
                .gap(theme.spacing.sm)
                .h(theme.metrics.row)
                .px(theme.spacing.md)
                .rounded(theme.radii.md)
                .text_size(row_style.size)
                .font(fonts::ui_font())
                .text_color(if selected { c.text_primary } else { c.text_secondary })
                .when(selected, |s| s.bg(c.accent_soft))
                .cursor_pointer()
                .hover(move |s| s.bg(c.hover))
                .child(icons::icon(settings_icon(section)).flex_none().text_color(if selected {
                    c.accent
                } else {
                    c.text_secondary
                }))
                .child(section.label_zh())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.state.settings_section = section;
                    cx.notify();
                }));
            let selected_key = if selected { 1usize } else { 0usize };
            nav.push(motion::reveal(
                ("shell-settings-nav", section as u64 * 2 + selected_key as u64),
                row,
                shell_reveal(theme, self.reduce_motion, MotionSpeed::Fast, 0.0),
            ));
        }

        let section = self.state.settings_section;
        let empty_title = format!("「{}」设置尚未接入", section.label_zh());
        let left = div()
            .w(px(232.0))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(c.sidebar)
            .border_r_1()
            .border_color(c.border)
            .px(theme.spacing.sm)
            .pt(theme.spacing.sm)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .h(px(36.0))
                    .px(theme.spacing.xs)
                    .child(
                        components::icon_button(theme, "settings-back", Icon::ArrowLeft)
                            .aria_label("返回")
                            .on_hover(cx.listener(|this, hovered, _, cx| {
                                this.set_hover_tip("返回应用", *hovered, cx)
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.close_settings();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_size(theme.text_style(TextRole::Heading).size)
                            .font_weight(theme.text_style(TextRole::Heading).weight)
                            .text_color(c.text_primary)
                            .font(fonts::ui_font())
                            .child("设置"),
                    ),
            )
            .child(div().h(theme.spacing.sm).flex_none())
            .child(div().flex().flex_col().gap(theme.spacing.xxs).children(nav))
            .child(div().flex_1());

        let section_body = motion::reveal(
            ("shell-settings-section-body", section as usize),
            div().flex_1().flex().flex_col().items_center().justify_center().gap(theme.spacing.sm).child(
                div()
                    .text_size(theme.typography.lg)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(c.text_secondary)
                    .font(fonts::ui_font())
                    .child(empty_title),
            ),
            shell_reveal(theme, self.reduce_motion, MotionSpeed::Normal, 3.0),
        );
        let right = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(56.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(theme.spacing.xxl)
                    .border_b_1()
                    .border_color(c.border)
                    .child(
                        div()
                            .text_size(theme.text_style(TextRole::Title).size)
                            .font_weight(theme.text_style(TextRole::Title).weight)
                            .text_color(theme.text_style(TextRole::Title).color)
                            .font(fonts::ui_font())
                            .child(section.label_zh()),
                    )
                    .child(
                        components::button(theme, "settings-close", "关闭设置", ButtonVariant::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.close_settings();
                                cx.notify();
                            })),
                    ),
            )
            .child(section_body);

        div().size_full().flex().bg(c.background).text_color(c.text_primary).child(left).child(right)
    }

    fn render_modal(&self, theme: &Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let footer = div()
            .flex()
            .justify_end()
            .gap(theme.spacing.sm)
            .child(components::button(theme, "modal-cancel", "取消", ButtonVariant::Secondary))
            .child(components::button(theme, "modal-confirm", "知道了", ButtonVariant::Primary));
        let modal = components::modal(theme, "通用居中模态示例", "按 Esc 或点击遮罩关闭。", footer)
            .occlude()
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.modal_open = false;
                cx.notify();
            }));
        motion::reveal(
            ("shell-modal-enter", 0u64),
            modal,
            shell_reveal(theme, self.reduce_motion, MotionSpeed::Normal, 0.0),
        )
    }

    fn render_toast(&self, theme: &Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let message = self.state.toast.clone().unwrap_or_default();
        let toast = div()
            .id("just-toast")
            .absolute()
            .bottom(px(96.0))
            .left_0()
            .w_full()
            .flex()
            .justify_center()
            .child(components::toast(theme, message, ToastKind::Info))
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.toast = None;
                cx.notify();
            }));
        motion::reveal(
            ("shell-toast-enter", 0u64),
            toast,
            shell_reveal(theme, self.reduce_motion, MotionSpeed::Fast, 0.0),
        )
    }

    fn render_hover_tip(&self, theme: &Theme, text: &'static str) -> Div {
        div().absolute().bottom(px(72.0)).left_0().w_full().flex().justify_center().child(
            div()
                .px(theme.spacing.sm)
                .py(theme.spacing.xs)
                .rounded(theme.radii.sm)
                .border_1()
                .border_color(theme.colors.border_strong)
                .bg(theme.colors.surface)
                .text_size(theme.typography.xs)
                .text_color(theme.colors.text_primary)
                .font(fonts::ui_font())
                .shadow_sm()
                .child(text),
        )
    }
}

impl Focusable for CodexShell {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CodexShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.did_initial_focus {
            window.focus(&self.focus_handle, cx);
            self.did_initial_focus = true;
        }
        let theme = Theme::for_mode(self.state.theme);
        let compact = window.viewport_size().width < px(1100.0);
        let mut root = div()
            .size_full()
            .relative()
            .flex()
            .bg(theme.colors.background)
            .text_color(theme.colors.text_primary)
            .font(fonts::ui_font())
            .text_size(theme.typography.base)
            .track_focus(&self.focus_handle)
            .key_context("CodexShell")
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_toggle_theme))
            .on_action(cx.listener(Self::on_dismiss_overlay));
        if self.state.settings_open {
            let settings = self.render_settings(&theme, cx);
            root = root.child(motion::reveal(
                ("shell-settings-page", 0u64),
                settings,
                shell_reveal(&theme, self.reduce_motion, MotionSpeed::Fast, 0.0),
            ));
        } else {
            root = root.child(self.render_shell(&theme, cx, compact));
        }
        if self.state.modal_open {
            root = root.child(self.render_modal(&theme, cx));
        }
        if self.state.toast.is_some() {
            root = root.child(self.render_toast(&theme, cx));
        }
        if let Some(text) = self.state.hover_tip {
            let tip = self.render_hover_tip(&theme, text);
            root = root.child(motion::reveal(
                ("shell-hover-tip", 0u64),
                tip,
                shell_reveal(&theme, self.reduce_motion, MotionSpeed::Fast, 0.0),
            ));
        }
        root
    }
}

/// Policy used by every shell transition: one short eased fade (with a small optional
/// rise), or no animation at all when the local reduce-motion preference is on.
fn shell_reveal(theme: &Theme, reduce_motion: bool, speed: MotionSpeed, offset_y: f32) -> Option<RevealSpec> {
    RevealSpec::rise(theme, speed, reduce_motion, offset_y)
}

/// Register the shell keyboard shortcuts on the application.
pub fn bind_shell_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-b", actions::ToggleSidebar, None),
        KeyBinding::new("ctrl-shift-l", actions::ToggleTheme, None),
        KeyBinding::new("escape", actions::DismissOverlay, None),
    ]);
}

fn section_label(theme: &Theme, text: &'static str) -> Div {
    let caption = theme.text_style(TextRole::Caption);
    div()
        .px(theme.spacing.xs)
        .pt(theme.spacing.xs)
        .pb(theme.spacing.xxs)
        .text_size(caption.size)
        .line_height(px(18.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(caption.color)
        .font(fonts::ui_font())
        .child(text)
}

fn sidebar_nav_row(theme: &Theme, id: &'static str, icon: Icon, label: &'static str) -> Stateful<Div> {
    let c = theme.colors;
    let ts = theme.text_style(TextRole::Secondary);
    div()
        .id(id)
        .h(theme.metrics.row)
        .px(theme.spacing.md)
        .flex()
        .items_center()
        .gap(theme.spacing.sm)
        .rounded(theme.radii.md)
        .text_size(ts.size)
        .line_height(px(18.0))
        .text_color(c.text_secondary)
        .font(fonts::ui_font())
        .cursor_pointer()
        .hover(move |s| s.bg(c.hover).text_color(c.text_primary))
        .active(|s| s.opacity(0.82))
        .child(icons::icon(icon).flex_none().text_color(c.text_secondary))
        .child(label)
}

fn settings_icon(section: SettingsSection) -> Icon {
    match section {
        SettingsSection::General => Icon::SlidersHorizontal,
        SettingsSection::Appearance => Icon::Palette,
        SettingsSection::ModelsProviders => Icon::Cpu,
        SettingsSection::Permissions => Icon::Shield,
        SettingsSection::SystemPrompt => Icon::FileText,
        SettingsSection::Skill => Icon::Sparkles,
        SettingsSection::Mcp => Icon::Plug,
        SettingsSection::ComputerUse => Icon::Monitor,
        SettingsSection::Plugins => Icon::Blocks,
        SettingsSection::Shortcuts => Icon::Keyboard,
        SettingsSection::About => Icon::CircleHelp,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_shell_is_expanded_with_review_collapsed() {
        let s = ShellState::default();
        assert_eq!(s.theme, ThemeMode::Dark);
        assert_eq!(s.hover_tip, None);
        assert!(s.sidebar_open);
        assert!(!s.review_open);
        assert!(!s.settings_open);
        assert!(!s.modal_open);
        assert_eq!(s.review_tab, ReviewTab::Session);
    }

    #[test]
    fn toggle_sidebar_and_review_are_reversible() {
        let mut s = ShellState::default();
        s.toggle_sidebar();
        assert!(!s.sidebar_open);
        s.toggle_sidebar();
        assert!(s.sidebar_open);
        s.toggle_review();
        assert!(s.review_open);
        assert_eq!(s.review_tab, ReviewTab::Session);
        s.toggle_review();
        assert!(!s.review_open);
    }

    #[test]
    fn escape_dismisses_modal_first() {
        let mut s = ShellState::default();
        s.open_modal();
        assert!(s.dismiss_top_layer());
        assert!(!s.modal_open);
        assert!(!s.dismiss_top_layer());
        s.open_settings();
        assert!(s.dismiss_top_layer());
        assert!(!s.settings_open);
    }

    #[test]
    fn all_review_tabs_have_chinese_labels_in_order() {
        let labels: Vec<_> = ReviewTab::ALL.iter().map(|t| t.label_zh()).collect();
        assert_eq!(labels, vec!["会话", "审阅", "文件", "时间线", "侧边对话"]);
        for t in ReviewTab::ALL {
            let (a, b) = t.empty_copy();
            assert!(!a.is_empty() && !b.is_empty());
        }
    }

    #[test]
    fn settings_has_all_eleven_categories_in_order() {
        let labels: Vec<_> = SettingsSection::ALL.iter().map(|s| s.label_zh()).collect();
        assert_eq!(
            labels,
            vec![
                "通用",
                "外观",
                "模型与提供商",
                "权限",
                "系统提示词",
                "Skill",
                "MCP",
                "电脑操作",
                "插件",
                "快捷键",
                "关于"
            ]
        );
    }

    #[test]
    fn minimum_window_math_leaves_room_for_the_centre_column() {
        const { assert!(SIDEBAR_WIDTH + REVIEW_PANEL_WIDTH + MIN_CENTER_WIDTH <= 960.0) };
    }

    #[test]
    fn theme_toggle_is_a_state_transition_without_rebuild() {
        let mut s = ShellState::default();
        assert_eq!(s.theme, ThemeMode::Dark);
        s.toggle_theme();
        assert_eq!(s.theme, ThemeMode::Light);
        s.toggle_theme();
        assert_eq!(s.theme, ThemeMode::Dark);
    }

    #[test]
    fn every_settings_section_has_a_lucide_icon() {
        for section in SettingsSection::ALL {
            assert!(!settings_icon(section).name().is_empty());
        }
    }

    #[test]
    fn shell_transition_specs_are_short_and_disabled_by_reduce_motion() {
        let theme = Theme::dark();
        let enabled = shell_reveal(&theme, false, MotionSpeed::Normal, 4.0).expect("motion enabled");
        assert_eq!(enabled.duration_ms, 180);
        assert_eq!(enabled.opacity_at(0.0), 0.0);
        assert_eq!(enabled.offset_y_at(0.0), 4.0);
        assert_eq!(enabled.opacity_at(1.0), 1.0);
        assert_eq!(enabled.offset_y_at(1.0), 0.0);
        assert!(shell_reveal(&theme, true, MotionSpeed::Normal, 4.0).is_none());
        assert!(shell_reveal(&Theme::light(), true, MotionSpeed::Fast, 0.0).is_none());
    }
}
