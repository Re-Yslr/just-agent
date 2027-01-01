//! Hooks 与 TS 扩展管理视图（/hooks 与设置页共用；纯 GPUI + 真实 RuntimeHost 数据）。

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    App, Context, Div, FocusHandle, Focusable, FontWeight, KeyDownEvent, Render, Stateful, Window, div, px,
};
use just_chat_ui::hooks_ui::{hook_event_label_zh, hook_status_label_zh};
use just_hooks::{HookEvent, HookIssueSeverity, HookTrustStatus};
use just_runtime::{HookCatalog, HookEntryView, HookIssueView, TsExtensionCatalog};
use just_ui::components::{self, BadgeTone, ButtonVariant};
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::theme::{Theme, ThemeMode};

/// 管理视图后端（由 just-app 用 RuntimeHost 实现；测试可 fake）。
pub trait HooksManagementHost: Send + Sync {
    fn workspace_label(&self) -> Option<String>;
    fn hook_catalog(&self) -> HookCatalog;
    fn trust_hook(&self, key: &str) -> Result<(), String>;
    fn set_hook_enabled(&self, key: &str, enabled: bool) -> Result<(), String>;
    fn trust_all_hooks(&self) -> Result<usize, String>;
    fn ts_catalog(&self) -> TsExtensionCatalog;
    fn trust_extension(&self, id: &str) -> Result<(), String>;
    fn set_extension_enabled(&self, id: &str, enabled: bool) -> Result<(), String>;
    fn trust_all_extensions(&self) -> Result<usize, String>;
    fn mark_extensions_migrated(&self) -> Result<(), String>;
}

/// 子页：Hooks / TS 扩展。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HooksManagementTab {
    Hooks,
    TsExtensions,
}

impl HooksManagementTab {
    pub const ALL: [Self; 2] = [Self::Hooks, Self::TsExtensions];

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Hooks => "钩子",
            Self::TsExtensions => "TS 扩展",
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Hooks => "hooks",
            Self::TsExtensions => "ts-extensions",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Feedback {
    ok: bool,
    message: String,
}

/// Hooks / TS 扩展管理视图。
pub struct HooksExtensionsView {
    host: Arc<dyn HooksManagementHost>,
    theme: ThemeMode,
    tab: HooksManagementTab,
    catalog: HookCatalog,
    ts_catalog: TsExtensionCatalog,
    selected_event: Option<HookEvent>,
    selected_key: Option<String>,
    selected_ts_id: Option<String>,
    feedback: Option<Feedback>,
    focus_handle: FocusHandle,
}

impl HooksExtensionsView {
    pub fn new(host: Arc<dyn HooksManagementHost>, theme: ThemeMode, cx: &mut Context<Self>) -> Self {
        let catalog = host.hook_catalog();
        let ts_catalog = host.ts_catalog();
        let selected_event = Some(HookEvent::PreToolUse);
        Self {
            host,
            theme,
            tab: HooksManagementTab::Hooks,
            catalog,
            ts_catalog,
            selected_event,
            selected_key: None,
            selected_ts_id: None,
            feedback: None,
            focus_handle: cx.focus_handle(),
        }
    }

    /// 跟随应用主题切换（设置页内嵌视图不会自动继承外层主题）。
    pub fn set_theme(&mut self, theme: ThemeMode, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub fn with_tab(mut self, tab: HooksManagementTab) -> Self {
        self.tab = tab;
        self
    }

    pub fn tab(&self) -> HooksManagementTab {
        self.tab
    }

    pub fn set_tab(&mut self, tab: HooksManagementTab) {
        self.tab = tab;
    }

    pub fn refresh(&mut self) {
        self.catalog = self.host.hook_catalog();
        self.ts_catalog = self.host.ts_catalog();
        if self
            .selected_key
            .as_deref()
            .is_some_and(|key| !self.catalog.entries.iter().any(|entry| entry.key == key))
        {
            self.selected_key = None;
        }
        if self
            .selected_ts_id
            .as_deref()
            .is_some_and(|id| !self.ts_catalog.entries.iter().any(|entry| entry.id == id))
        {
            self.selected_ts_id = None;
        }
    }

    fn selected_entry(&self) -> Option<&HookEntryView> {
        let key = self.selected_key.as_deref()?;
        self.catalog.entries.iter().find(|entry| entry.key == key)
    }

    fn set_ok(&mut self, message: impl Into<String>) {
        self.feedback = Some(Feedback { ok: true, message: message.into() });
    }

    fn set_error(&mut self, message: impl Into<String>) {
        self.feedback = Some(Feedback { ok: false, message: message.into() });
    }

    pub fn trust_hook_key(&mut self, key: &str) {
        match self.host.trust_hook(key) {
            Ok(()) => self.set_ok("已信任当前定义并写入本地状态。"),
            Err(error) => self.set_error(error),
        }
        self.refresh();
    }

    pub fn toggle_hook_key(&mut self, key: &str, enabled: bool) {
        match self.host.set_hook_enabled(key, enabled) {
            Ok(()) => self.set_ok(if enabled {
                "已启用，自动保存。"
            } else {
                "已停用，自动保存。"
            }),
            Err(error) => self.set_error(error),
        }
        self.refresh();
    }

    pub fn trust_all_hooks(&mut self) {
        match self.host.trust_all_hooks() {
            Ok(count) => self.set_ok(format!("已信任 {count} 个钩子当前定义。")),
            Err(error) => self.set_error(error),
        }
        self.refresh();
    }

    pub fn trust_selected(&mut self) {
        match self.tab {
            HooksManagementTab::Hooks => {
                if let Some(key) = self.selected_key.clone() {
                    if self.selected_entry().is_some_and(|entry| !entry.trusted) {
                        self.trust_hook_key(&key);
                    }
                }
            }
            HooksManagementTab::TsExtensions => {
                if let Some(id) = self.selected_ts_id.clone() {
                    let needs_trust = self
                        .ts_catalog
                        .entries
                        .iter()
                        .find(|entry| entry.id == id)
                        .is_some_and(|entry| !entry.trusted);
                    if needs_trust {
                        self.trust_extension_id(&id);
                    }
                }
            }
        }
    }

    pub fn trust_extension_id(&mut self, id: &str) {
        match self.host.trust_extension(id) {
            Ok(()) => self.set_ok("已信任该 TS 扩展当前内容哈希。"),
            Err(error) => self.set_error(error),
        }
        self.refresh();
    }

    pub fn toggle_extension_id(&mut self, id: &str, enabled: bool) {
        match self.host.set_extension_enabled(id, enabled) {
            Ok(()) => self.set_ok(if enabled {
                "已启用（仅受信扩展会传给 pi）。"
            } else {
                "已停用该 TS 扩展。"
            }),
            Err(error) => self.set_error(error),
        }
        self.refresh();
    }

    pub fn trust_all_extensions(&mut self) {
        match self.host.trust_all_extensions() {
            Ok(count) => {
                self.set_ok(format!("已信任 {count} 个 TS 扩展当前内容哈希。"));
                self.refresh();
            }
            Err(error) => self.set_error(error),
        }
    }

    pub fn mark_extensions_migrated(&mut self) {
        match self.host.mark_extensions_migrated() {
            Ok(()) => {
                self.set_ok("已标记首次迁移审查完成（不会自动信任未受信扩展）。");
            }
            Err(error) => self.set_error(error),
        }
        self.refresh();
    }

    fn on_key(&mut self, event: &KeyDownEvent) {
        if event.keystroke.key.eq_ignore_ascii_case("t") {
            self.trust_selected();
        } else if event.keystroke.key.eq_ignore_ascii_case("escape") {
            self.feedback = None;
        }
    }

    fn render_feedback(&self, theme: &Theme) -> Option<Stateful<Div>> {
        let feedback = self.feedback.as_ref()?;
        let c = theme.colors;
        let (bg, border, icon) = if feedback.ok {
            (c.surface_muted, c.border, Icon::CircleCheck)
        } else {
            (c.danger_soft, c.danger, Icon::ShieldAlert)
        };
        Some(
            div()
                .id("hooks-feedback")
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
                .text_size(theme.typography.sm)
                .text_color(c.text_primary)
                .child(icons::icon(icon).text_color(if feedback.ok { c.text_secondary } else { c.danger }))
                .child(div().flex_1().min_w(px(0.0)).child(feedback.message.clone())),
        )
    }

    /// 只保留子页切换；标题与说明由设置页的扩展卡片统一呈现，避免重复大标题。
    fn render_header(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let tabs = div()
            .id("hooks-management-tabs")
            .debug_selector(|| "hooks-management-tabs".to_string())
            .flex()
            .items_center()
            .gap(theme.spacing.xs);
        HooksManagementTab::ALL.into_iter().fold(tabs, |row, tab| {
            let selected = self.tab == tab;
            row.child(
                components::button(
                    theme,
                    format!("hooks-tab-{}", tab.id()),
                    tab.label_zh(),
                    if selected { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                )
                .aria_label(format!("切换到{}", tab.label_zh()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.tab = tab;
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                })),
            )
        })
    }

    fn render_issue_rows(&self, theme: &Theme, issues: &[HookIssueView]) -> Stateful<Div> {
        let c = theme.colors;
        let mut card = div()
            .id("hooks-issues")
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .w_full()
            .p(theme.spacing.md)
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(if issues.iter().any(|issue| issue.severity == "error") {
                c.danger
            } else {
                c.border
            })
            .bg(c.surface);
        card = card.child(
            div()
                .flex()
                .items_center()
                .gap(theme.spacing.sm)
                .child(icons::icon(Icon::ShieldAlert).text_color(c.text_secondary))
                .child(
                    div()
                        .text_size(theme.typography.sm)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child(format!("解析问题（{}）", issues.len())),
                ),
        );
        if issues.is_empty() {
            card =
                card.child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(
                    "没有解析问题。未知字段、非法正则、缺失文件等问题会显示在这里，且不会阻止其它钩子。",
                ));
        }
        for issue in issues {
            let error = issue.severity == "error";
            let icon = if error { Icon::ShieldAlert } else { Icon::Info };
            let label = if error { "错误" } else { "警告" };
            card = card.child(
                div()
                    .flex()
                    .items_start()
                    .gap(theme.spacing.sm)
                    .w_full()
                    .child(icons::icon(icon).flex_none().text_color(if error {
                        c.danger
                    } else {
                        c.text_secondary
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(theme.typography.xs)
                                    .text_color(if error { c.danger } else { c.text_secondary })
                                    .child(format!(
                                        "{label} · {}",
                                        issue
                                            .event
                                            .as_deref()
                                            .map(hook_event_label_zh)
                                            .unwrap_or("hooks.json")
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(theme.typography.xs)
                                    .text_color(c.text_primary)
                                    .child(issue.message.clone()),
                            )
                            .child(
                                div()
                                    .text_size(theme.typography.xs)
                                    .text_color(c.text_muted)
                                    .font(fonts::mono_font())
                                    .child(display_path(&issue.path)),
                            ),
                    ),
            );
        }
        card
    }

    fn render_hooks_tab(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let mut page = div().flex().flex_col().gap(theme.spacing.lg).w_full();
        if self.catalog.pending_review > 0 {
            let pending = self.catalog.pending_review;
            page = page.child(
                div()
                    .id("hooks-review-banner")
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .w_full()
                    .px(theme.spacing.md)
                    .py(theme.spacing.sm)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.danger)
                    .bg(c.danger_soft)
                    .child(icons::icon(Icon::ShieldAlert).text_color(c.danger))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(theme.typography.sm)
                            .text_color(c.text_primary)
                            .child(format!(
                                "⚠ {pending} 个钩子待审查：未受信或已修改的钩子已跳过，不会执行。"
                            )),
                    )
                    .child(
                        components::button(
                            theme,
                            "hooks-trust-all-banner",
                            "信任全部",
                            ButtonVariant::Secondary,
                        )
                        .aria_label("信任全部待审钩子")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.trust_all_hooks();
                            cx.notify();
                        })),
                    ),
            );
        }
        if !self.catalog.issues.is_empty() {
            page = page.child(self.render_issue_rows(theme, &self.catalog.issues));
        }
        // 14 事件总表。
        let mut table = div()
            .id("hooks-event-table")
            .debug_selector(|| "hooks-event-table".to_string())
            .flex()
            .flex_col()
            .w_full()
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .overflow_hidden();
        let header_cell = |label: &str, width: Option<f32>| {
            let mut cell = div()
                .flex_none()
                .text_size(theme.typography.xs)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.text_muted)
                .child(label.to_owned());
            if let Some(width) = width {
                cell = cell.w(px(width));
            } else {
                cell = cell.flex_1().min_w(px(0.0));
            }
            cell
        };
        table = table.child(
            div()
                .flex()
                .items_center()
                .gap(theme.spacing.sm)
                .w_full()
                .px(theme.spacing.md)
                .py(theme.spacing.sm)
                .border_b_1()
                .border_color(c.border)
                .bg(c.surface_muted)
                .child(header_cell("事件", Some(170.0)))
                .child(header_cell("已安装", Some(72.0)))
                .child(header_cell("已激活", Some(60.0)))
                .child(header_cell("待审查", Some(64.0)))
                .child(header_cell("说明", None)),
        );
        for event in HookEvent::ALL {
            let entries: Vec<&HookEntryView> =
                self.catalog.entries.iter().filter(|entry| entry.event == event.codex_name()).collect();
            let installed = entries.len();
            let active = entries.iter().filter(|entry| entry.runnable).count();
            let review = entries.iter().filter(|entry| !entry.trusted).count();
            let selected = self.selected_event == Some(event);
            let row_id = format!("hooks-event-row-{}", event.snake_name());
            let mut row = div()
                .id(row_id)
                .debug_selector(|| format!("hooks-event-row-{}", event.snake_name()))
                .flex()
                .items_center()
                .gap(theme.spacing.sm)
                .w_full()
                .px(theme.spacing.md)
                .py(theme.spacing.sm)
                .cursor_pointer()
                .hover(move |style| style.bg(c.hover))
                .when(selected, move |row| row.bg(c.selected))
                .aria_label(format!(
                    "{}：已安装 {installed}，已激活 {active}，待审查 {review}",
                    hook_event_label_zh(event.codex_name())
                ))
                .child(
                    div()
                        .w(px(170.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.xs)
                        .child(
                            div()
                                .text_size(theme.typography.sm)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c.text_primary)
                                .child(hook_event_label_zh(event.codex_name())),
                        )
                        .when(review > 0, |cell| {
                            cell.child(icons::icon(Icon::ShieldAlert).text_color(c.danger))
                        }),
                )
                .child(
                    div()
                        .w(px(72.0))
                        .flex_none()
                        .text_size(theme.typography.sm)
                        .text_color(c.text_secondary)
                        .child(installed.to_string()),
                )
                .child(
                    div()
                        .w(px(60.0))
                        .flex_none()
                        .text_size(theme.typography.sm)
                        .text_color(if active > 0 { c.text_primary } else { c.text_muted })
                        .child(active.to_string()),
                )
                .child(
                    div()
                        .w(px(64.0))
                        .flex_none()
                        .text_size(theme.typography.sm)
                        .text_color(if review > 0 { c.danger } else { c.text_muted })
                        .child(review.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child(event.description_zh()),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.selected_event = Some(event);
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                }));
            if selected {
                row = row.border_l_1().border_color(c.accent);
            }
            table = table.child(row);
        }
        page = page.child(table);

        // 事件详情。
        if let Some(event) = self.selected_event {
            let entries: Vec<HookEntryView> = self
                .catalog
                .entries
                .iter()
                .filter(|entry| entry.event == event.codex_name())
                .cloned()
                .collect();
            let mut detail = div()
                .id("hooks-event-detail")
                .debug_selector(|| "hooks-event-detail".to_string())
                .flex()
                .flex_col()
                .gap(theme.spacing.sm)
                .w_full()
                .p(theme.spacing.lg)
                .rounded(theme.radii.lg)
                .border_1()
                .border_color(c.border)
                .bg(c.surface);
            detail = detail
                .child(
                    div()
                        .text_size(theme.typography.base)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child(format!("{}钩子", hook_event_label_zh(event.codex_name()))),
                )
                .child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child("在此开启或关闭钩子，修改会自动保存。"),
                );
            if entries.is_empty() {
                detail = detail.child(
                    div().py(theme.spacing.sm).text_size(theme.typography.sm).text_color(c.text_muted).child(
                        "此事件还没有安装钩子。可在全局 hooks.json 或受信项目的 .just/hooks.json 中声明。",
                    ),
                );
            } else {
                let mut list = div().flex().flex_col().gap(px(2.0)).w_full();
                for entry in &entries {
                    let selected = self.selected_key.as_deref() == Some(entry.key.as_str());
                    let status_suffix = match entry.status {
                        HookTrustStatus::New => " · 新增",
                        HookTrustStatus::Modified => " · 已修改",
                        HookTrustStatus::Trusted => "",
                    };
                    let marker = if !entry.trusted {
                        "[!]"
                    } else if entry.enabled {
                        "[x]"
                    } else {
                        "[ ]"
                    };
                    let title = format!("{marker} {}{status_suffix}", entry.title);
                    let key = entry.key.clone();
                    let mut row = div()
                        .id(format!("hooks-handler-row-{}", entry.handler_index))
                        .debug_selector(|| format!("hooks-handler-row-{}", entry.handler_index))
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .w_full()
                        .min_h(px(34.0))
                        .px(theme.spacing.sm)
                        .py(px(6.0))
                        .rounded(theme.radii.md)
                        .cursor_pointer()
                        .hover(move |style| style.bg(c.hover))
                        .when(selected, move |row| row.bg(c.selected))
                        .aria_label(format!("选择钩子 {title}"))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(theme.typography.sm)
                                .text_color(if entry.trusted { c.text_primary } else { c.danger })
                                .child(title.clone()),
                        )
                        .when(!entry.trusted, |row| {
                            row.child(components::badge(theme, "待审查", BadgeTone::Danger))
                        })
                        .when(entry.trusted && entry.enabled, |row| {
                            row.child(components::badge(theme, "已启用", BadgeTone::Accent))
                        })
                        .when(entry.trusted && !entry.enabled, |row| {
                            row.child(components::badge(theme, "已停用", BadgeTone::Outline))
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.selected_key = Some(key.clone());
                            window.focus(&this.focus_handle, cx);
                            cx.notify();
                        }));
                    if selected {
                        row = row.border_1().border_color(c.border_strong);
                    }
                    list = list.child(row);
                }
                detail = detail.child(list);
            }
            if let Some(entry) = self.selected_entry() {
                detail = detail.child(components::divider(theme));
                detail = detail
                    .child(self.field_row(
                        theme,
                        "事件",
                        hook_event_label_zh(entry.event.as_str()).to_owned(),
                    ))
                    .child(self.field_row(
                        theme,
                        "匹配器",
                        if entry.matcher.trim().is_empty() {
                            "全部".to_owned()
                        } else {
                            entry.matcher.clone()
                        },
                    ))
                    .child(self.field_row(
                        theme,
                        "来源",
                        format!(
                            "{} · {}",
                            if entry.scope == "project" { "项目" } else { "全局" },
                            display_path(&entry.path)
                        ),
                    ))
                    .child(self.field_row_mono(theme, "命令", entry.command.clone()))
                    .child(self.field_row(
                        theme,
                        "模式",
                        if entry.async_ {
                            "异步（后台运行，不阻断、不改写）".to_owned()
                        } else {
                            "同步".to_owned()
                        },
                    ))
                    .child(self.field_row(theme, "超时", format!("{} 秒", entry.timeout_secs)))
                    .child(self.field_row(
                        theme,
                        "上下文",
                        if entry.additional_context_limit == 0 {
                            "不限（0）".to_owned()
                        } else {
                            format!("{} 个 token", entry.additional_context_limit)
                        },
                    ))
                    .child(self.field_row(
                        theme,
                        "信任",
                        format!(
                            "{} · {} · 哈希 {}",
                            hook_status_label_zh(entry.status.as_str()),
                            if entry.enabled { "已启用" } else { "已停用" },
                            entry.hash
                        ),
                    ));
                let key = entry.key.clone();
                let trusted = entry.trusted;
                let enabled = entry.enabled;
                let mut actions =
                    div().flex().items_center().flex_wrap().gap(theme.spacing.sm).pt(theme.spacing.xs);
                if !trusted {
                    let key_for_click = key.clone();
                    actions = actions.child(
                        components::button(
                            theme,
                            "hooks-trust-selected",
                            "信任当前定义（t）",
                            ButtonVariant::Primary,
                        )
                        .aria_label("信任当前钩子定义（快捷键 t）")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.trust_hook_key(&key_for_click);
                            cx.notify();
                        })),
                    );
                }
                let key_for_toggle = key.clone();
                actions = actions.child(
                    components::button(
                        theme,
                        "hooks-toggle-selected",
                        if enabled { "停用" } else { "启用" },
                        ButtonVariant::Secondary,
                    )
                    .aria_label(if enabled { "停用所选钩子" } else { "启用所选钩子" })
                    .when(!trusted, |button| button.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if trusted {
                            this.toggle_hook_key(&key_for_toggle, !enabled);
                            cx.notify();
                        } else {
                            this.set_error("待审查或已修改的钩子不能切换启停，请先信任当前定义。");
                            cx.notify();
                        }
                    })),
                );
                actions = actions.child(
                    components::button(theme, "hooks-trust-all", "信任全部", ButtonVariant::Secondary)
                        .aria_label("信任全部待审钩子")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.trust_all_hooks();
                            cx.notify();
                        })),
                );
                detail = detail.child(actions);
            }
            page = page.child(detail);
        }
        page
    }

    fn field_row(&self, theme: &Theme, label: &str, value: String) -> Div {
        let c = theme.colors;
        div()
            .flex()
            .items_start()
            .gap(theme.spacing.sm)
            .w_full()
            .child(
                div()
                    .w(px(84.0))
                    .flex_none()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child(label.to_owned()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(theme.typography.sm)
                    .text_color(c.text_primary)
                    .child(value),
            )
    }

    fn field_row_mono(&self, theme: &Theme, label: &str, value: String) -> Div {
        let c = theme.colors;
        div()
            .flex()
            .items_start()
            .gap(theme.spacing.sm)
            .w_full()
            .child(
                div()
                    .w(px(84.0))
                    .flex_none()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child(label.to_owned()),
            )
            .child(
                div()
                    .id(format!("hooks-field-{label}"))
                    .flex_1()
                    .min_w(px(0.0))
                    .max_h(px(84.0))
                    .overflow_y_scroll()
                    .px(theme.spacing.sm)
                    .py(px(4.0))
                    .rounded(theme.radii.sm)
                    .bg(c.surface_muted)
                    .font(fonts::mono_font())
                    .text_size(theme.typography.xs)
                    .text_color(c.text_primary)
                    .child(value),
            )
    }

    fn render_ts_tab(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let mut page = div().flex().flex_col().gap(theme.spacing.md).w_full();
        let pending = self.ts_catalog.pending_review();
        if pending > 0 {
            page = page.child(
                div()
                    .id("ts-review-banner")
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .w_full()
                    .px(theme.spacing.md)
                    .py(theme.spacing.sm)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.danger)
                    .bg(c.danger_soft)
                    .child(icons::icon(Icon::ShieldAlert).text_color(c.danger))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(theme.typography.sm)
                            .text_color(c.text_primary)
                            .child(format!("{pending} 个 TS 扩展待审查：未受信不会传给 pi，也不会被加载。")),
                    )
                    .child(
                        components::button(
                            theme,
                            "ts-trust-all-banner",
                            "信任全部",
                            ButtonVariant::Secondary,
                        )
                        .aria_label("信任全部待审 TS 扩展")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.trust_all_extensions();
                            cx.notify();
                        })),
                    ),
            );
        }
        if !self.ts_catalog.migrated && !self.ts_catalog.entries.is_empty() {
            let count = self.ts_catalog.entries.len();
            page = page.child(
                div()
                    .id("ts-migration-banner")
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .w_full()
                    .px(theme.spacing.md)
                    .py(theme.spacing.sm)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface_muted)
                    .child(icons::icon(Icon::Info).text_color(c.text_secondary))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child(format!(
                                "首次升级迁移：已发现 {count} 个 pi TS 扩展；pi 的 --no-extensions 已生效，未在 Just 受信的扩展不会自动加载。请逐项审查。"
                            )),
                    )
                    .child(
                        components::button(theme, "ts-mark-migrated", "已审查", ButtonVariant::Secondary)
                            .aria_label("标记首次迁移审查完成")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.mark_extensions_migrated();
                                cx.notify();
                            })),
                    ),
            );
        }
        if !self.ts_catalog.issues.is_empty() {
            let issues: Vec<HookIssueView> = self
                .ts_catalog
                .issues
                .iter()
                .map(|issue| HookIssueView {
                    path: issue.path.clone(),
                    event: None,
                    severity: "warning".to_owned(),
                    message: issue.message.clone(),
                })
                .collect();
            page = page.child(self.render_issue_rows(theme, &issues));
        }
        let mut list = div()
            .id("ts-extensions-list")
            .flex()
            .flex_col()
            .w_full()
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .overflow_hidden();
        if self.ts_catalog.entries.is_empty() {
            list = list.child(
                div()
                    .p(theme.spacing.lg)
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.xs)
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .child("未发现 pi TS 扩展"),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child("把扩展放到 ~/.pi/agent/extensions（或 PI_CODING_AGENT_DIR/extensions）、受信项目的 .pi/extensions，或在插件 manifest 的 contributes.piExtensions 声明。"),
                    ),
            );
        }
        for entry in self.ts_catalog.entries.clone() {
            let selected = self.selected_ts_id.as_deref() == Some(entry.id.as_str());
            let selected_id = entry.id.clone();
            let status_label = match entry.status {
                HookTrustStatus::New => "待审查",
                HookTrustStatus::Modified => "已修改",
                HookTrustStatus::Trusted => "已信任",
            };
            let mut row = div()
                .id(format!("ts-extension-row-{}", entry.id))
                .debug_selector(|| format!("ts-extension-row-{}", entry.id))
                .flex()
                .flex_col()
                .gap(theme.spacing.xs)
                .w_full()
                .px(theme.spacing.md)
                .py(theme.spacing.sm)
                .border_b_1()
                .border_color(c.border)
                .cursor_pointer()
                .hover(move |style| style.bg(c.hover))
                .when(selected, move |row| row.bg(c.selected))
                .aria_label(format!("TS 扩展 {}：{}", entry.name, status_label))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(theme.spacing.sm)
                        .child(
                            div()
                                .min_w(px(0.0))
                                .text_size(theme.typography.sm)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if entry.trusted { c.text_primary } else { c.danger })
                                .child(entry.name.clone()),
                        )
                        .child(components::badge(theme, entry.source_label(), BadgeTone::Outline))
                        .child(components::badge(
                            theme,
                            status_label,
                            match entry.status {
                                HookTrustStatus::Trusted => BadgeTone::Accent,
                                _ => BadgeTone::Danger,
                            },
                        ))
                        .child(components::badge(
                            theme,
                            if entry.enabled { "已启用" } else { "已停用" },
                            if entry.enabled { BadgeTone::Neutral } else { BadgeTone::Outline },
                        ))
                        .when(entry.plugin_id.is_some(), |row| {
                            row.child(components::badge(theme, "插件贡献", BadgeTone::Neutral))
                        }),
                )
                .child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_muted)
                        .font(fonts::mono_font())
                        .truncate()
                        .child(display_path(&entry.path.to_string_lossy())),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(theme.spacing.xs)
                        .child(
                            components::button(
                                theme,
                                format!("ts-trust-{}", entry.id),
                                if entry.trusted { "已信任" } else { "信任当前内容" },
                                if entry.trusted { ButtonVariant::Ghost } else { ButtonVariant::Primary },
                            )
                            .aria_label(format!("信任 TS 扩展 {}", entry.name))
                            .when(entry.trusted, |button| button.opacity(0.6))
                            .on_click(cx.listener({
                                let id = entry.id.clone();
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.selected_ts_id = Some(id.clone());
                                    window.focus(&this.focus_handle, cx);
                                    if !entry.trusted {
                                        this.trust_extension_id(&id);
                                    }
                                    cx.notify();
                                }
                            })),
                        )
                        .child(
                            components::button(
                                theme,
                                format!("ts-toggle-{}", entry.id),
                                if entry.enabled { "停用" } else { "启用" },
                                ButtonVariant::Secondary,
                            )
                            .aria_label(if entry.enabled {
                                format!("停用 TS 扩展 {}", entry.name)
                            } else {
                                format!("启用 TS 扩展 {}", entry.name)
                            })
                            .on_click(cx.listener({
                                let id = entry.id.clone();
                                let enabled = entry.enabled;
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.selected_ts_id = Some(id.clone());
                                    window.focus(&this.focus_handle, cx);
                                    this.toggle_extension_id(&id, !enabled);
                                    cx.notify();
                                }
                            })),
                        )
                        .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(format!(
                            "哈希 {} · {}",
                            entry.hash.chars().take(24).collect::<String>(),
                            if entry.runnable { "将传给 pi（-e）" } else { "不会加载" }
                        ))),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.selected_ts_id = Some(selected_id.clone());
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                }));
            if selected {
                row = row.border_l_1().border_color(c.accent);
            }
            list = list.child(row);
        }
        page = page.child(list);
        page = page.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(theme.spacing.sm)
                .w_full()
                .child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child("TS 扩展运行在 pi 的 Node 进程中；只把「受信且启用」的路径作为显式 -e 传入，且不写 ~/.pi 配置。"),
                )
                .child(
                    components::button(theme, "ts-trust-all", "信任全部", ButtonVariant::Secondary)
                        .aria_label("信任全部待审 TS 扩展")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.trust_all_extensions();
                            cx.notify();
                        })),
                ),
        );
        page
    }

    fn render_body(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut page = div()
            .id("hooks-management-view")
            .debug_selector(|| "hooks-management-view".to_string())
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                this.on_key(event);
                cx.notify();
            }))
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .w_full()
            .min_w(px(0.0));
        page = page.child(self.render_header(theme, cx));
        if let Some(feedback) = self.render_feedback(theme) {
            page = page.child(feedback);
        }
        match self.tab {
            HooksManagementTab::Hooks => page.child(self.render_hooks_tab(theme, cx)),
            HooksManagementTab::TsExtensions => page.child(self.render_ts_tab(theme, cx)),
        }
    }
}

impl Focusable for HooksExtensionsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for HooksExtensionsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_mode(self.theme);
        self.render_body(&theme, cx)
    }
}

/// 去掉 Windows verbatim 前缀 `\\?\`，仅用于界面展示（信任哈希与 key 仍使用规范化绝对路径）。
fn display_path(path: &str) -> String {
    path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
}

/// 供可访问性/测试使用的纯标签。
pub fn hook_status_label(status: HookTrustStatus) -> &'static str {
    match status {
        HookTrustStatus::New => "待审查",
        HookTrustStatus::Modified => "已修改",
        HookTrustStatus::Trusted => "已信任",
    }
}

/// 供测试断言问题级别。
pub fn issue_severity_label(severity: HookIssueSeverity) -> &'static str {
    match severity {
        HookIssueSeverity::Warning => "警告",
        HookIssueSeverity::Error => "错误",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_path_strips_windows_verbatim_prefix_only() {
        assert_eq!(display_path(r"\\?\D:\work\extensions\demo.ts"), r"D:\work\extensions\demo.ts");
        assert_eq!(display_path(r"D:\work\extensions\demo.ts"), r"D:\work\extensions\demo.ts");
        assert_eq!(display_path("/home/user/demo.ts"), "/home/user/demo.ts");
    }

    #[test]
    fn management_labels_cover_trust_and_issue_states() {
        assert_eq!(hook_status_label(HookTrustStatus::New), "待审查");
        assert_eq!(hook_status_label(HookTrustStatus::Modified), "已修改");
        assert_eq!(hook_status_label(HookTrustStatus::Trusted), "已信任");
        assert_eq!(issue_severity_label(HookIssueSeverity::Warning), "警告");
        assert_eq!(issue_severity_label(HookIssueSeverity::Error), "错误");
        assert_eq!(HookEvent::ALL.len(), 14);
        for event in HookEvent::ALL {
            assert!(!event.codex_name().is_empty());
            assert!(!event.snake_name().is_empty());
            assert!(!event.description_zh().is_empty());
        }
    }
}
