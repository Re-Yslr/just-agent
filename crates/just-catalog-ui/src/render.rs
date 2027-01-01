//! GPUI 渲染：技能 | MCP 外壳、左栏（工作区下拉/工具行/搜索/分组 chips/列表）与右侧单列工作区
//! （详情阅读器 / 添加 / 分组管理 / 迁移；MCP 配置 / 工具权限 / 源配置 / 新增向导）。

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, KeyDownEvent, Role, Stateful, Window, div, px, rgba};
use just_catalog::{
    CapabilityKind, CatalogItem, GroupRecord, McpConnectionState, McpServerDraft, McpTransport, Scope,
};
use just_markdown::{MarkdownOptions, parse, render_markdown};
use just_ui::components::{self, BadgeTone, ButtonVariant};
use just_ui::controls::{self, NoticeTone};
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::theme::Theme;

use crate::host::CatalogWorkspaceItem;
use crate::view::{
    CatalogTab, CatalogView, EditTarget, McpCreateInput, McpDetailTab, McpRightMode, SkillRightMode,
};

pub(crate) fn vertical_divider(theme: &Theme) -> Div {
    div().w(px(1.0)).flex_none().h_full().bg(theme.colors.border)
}

pub(crate) fn field_label(theme: &Theme, text: &str) -> Div {
    div().text_size(theme.typography.xs).text_color(theme.colors.text_muted).child(text.to_string())
}

fn transparent() -> gpui::Rgba {
    rgba(0x00000000)
}

fn notice_tone(notice: &str) -> NoticeTone {
    if notice.contains("失败")
        || notice.contains("无效")
        || notice.contains("错误")
        || notice.contains("不能")
        || notice.contains("无法")
        || notice.contains("未接入")
    {
        NoticeTone::Danger
    } else {
        NoticeTone::Info
    }
}

fn kind_label_zh(kind: CapabilityKind) -> &'static str {
    match kind {
        CapabilityKind::Skill => "技能",
        CapabilityKind::Mcp => "MCP",
    }
}

fn transport_short(draft: &McpServerDraft) -> &'static str {
    match draft.transport {
        McpTransport::Stdio(_) => "STDIO",
        McpTransport::Http(_) => "HTTP",
    }
}

fn status_badge(theme: &Theme, state: McpConnectionState, tool_count: usize) -> Div {
    let (label, tone) = match state {
        McpConnectionState::Connected => (format!("已连接 · {tool_count} 个工具"), BadgeTone::Accent),
        McpConnectionState::Failed => ("连接失败".to_string(), BadgeTone::Danger),
        McpConnectionState::Disconnected => ("未连接".to_string(), BadgeTone::Outline),
    };
    components::badge(theme, label, tone)
}

fn scope_label(scope: &Scope) -> String {
    match scope {
        Scope::Global => "全局".to_string(),
        Scope::Workspace(id) => format!("工作区 {id}"),
    }
}

fn split_frontmatter(content: &str) -> (Option<String>, String) {
    let normalized = content.replace("\r\n", "\n");
    if let Some(rest) = normalized.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---\n") {
            let front = rest[..end].to_string();
            let body = rest[end + 5..].to_string();
            return (Some(front), body);
        }
        if let Some(end) = rest.find("\n---") {
            if end + 4 == rest.len() {
                return (Some(rest[..end].to_string()), String::new());
            }
        }
    }
    (None, normalized)
}

impl CatalogView {
    pub(crate) fn render_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let focus = match &self.focus_handle {
            Some(handle) => handle.clone(),
            None => {
                let handle = cx.focus_handle();
                self.focus_handle = Some(handle.clone());
                handle
            }
        };
        let theme = Theme::for_mode(self.theme);
        let c = theme.colors;
        let width = window.viewport_size().width.as_f32();
        let compact = self.layout_mode(width) == crate::view::CatalogLayout::Compact;
        let mut root = div()
            .id("just-catalog-page")
            .relative()
            .flex()
            .flex_col()
            .bg(c.background)
            .text_color(c.text_primary)
            .font(fonts::ui_font())
            .text_size(theme.typography.base)
            .track_focus(&focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(Self::on_dismiss_catalog_overlay));
        if self.edit_target != EditTarget::None
            || self.skill_mode != SkillRightMode::Inspect
            || self.mcp_mode != McpRightMode::Inspect
            || self.workspace_menu_open
            || self.tools_menu_open
        {
            root = root.key_context("CatalogOverlay");
        }
        root = if self.embedded { root.w_full() } else { root.size_full() };
        if !self.embedded {
            root = root.child(self.render_header(&theme, cx));
        }
        root = root.child(self.render_top_bar(&theme, cx));
        if let Some(notice) = self.notice.clone() {
            root = root.child(self.render_notice(&theme, cx, &notice));
        }
        if let Some((name, can_undo)) =
            self.undo_delete().map(|(name, can_undo)| (name.to_string(), can_undo))
        {
            root = root.child(self.render_undo_toast(&theme, cx, &name, can_undo));
        }
        let show_right = self.shows_right_panel(width);
        let show_list = self.shows_list_column(width);
        let mut body = div().flex().flex_row().w_full();
        if !self.embedded {
            body = body.flex_1().min_h(px(0.0));
        }
        if show_list && show_right {
            body = body
                .child(self.render_list_column(&theme, cx, false))
                .child(vertical_divider(&theme))
                .child(self.render_right_panel(&theme, cx, compact));
        } else if show_right {
            body = body.child(self.render_right_panel(&theme, cx, true));
        } else {
            body = body.child(self.render_list_column(&theme, cx, true));
        }
        root = root.child(body);
        root
    }

    fn render_header(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let back = controls::action_button_with_icon(
            theme,
            "catalog-back",
            "返回",
            Icon::ArrowLeft,
            ButtonVariant::Ghost,
            false,
            "返回上一页",
            cx,
            |this, _cx| this.back(),
        );
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(theme.spacing.md)
            .px(theme.spacing.xl)
            .py(theme.spacing.md)
            .bg(c.surface)
            .border_b_1()
            .border_color(c.border)
            .child(back)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(icons::icon(Icon::Blocks).text_color(c.text_secondary))
                    .child(
                        div()
                            .text_size(theme.typography.xl)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("技能与 MCP"),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(theme.typography.micro)
                    .text_color(c.text_muted)
                    .child("工作区只是技能页左栏的筛选下拉（默认全局）；分组跨工作区；MCP 列表聚合全局与所有工作区"),
            )
    }

    fn render_top_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let active = match self.tab {
            CatalogTab::Skill => "skill",
            CatalogTab::Mcp => "mcp",
        };
        let tabs = div().w(px(240.0)).flex_none().child(controls::segmented_tabs(
            theme,
            "catalog-tabs",
            &[("skill", "技能"), ("mcp", "MCP")],
            active,
            cx,
            |this: &mut Self, id, _cx| {
                this.set_tab(if id == "skill" { CatalogTab::Skill } else { CatalogTab::Mcp });
            },
        ));
        let diagnostics_count = self.snapshot.diagnostics.len();
        let refresh = controls::action_icon_button(
            theme,
            "catalog-refresh",
            Icon::RefreshCw,
            false,
            "刷新技能与 MCP",
            cx,
            |this, _cx| this.refresh(),
        );
        let mut right = div().flex().items_center().gap(theme.spacing.sm);
        if diagnostics_count > 0 {
            right = right.child(components::badge(
                theme,
                format!("诊断 {diagnostics_count}"),
                BadgeTone::Outline,
            ));
        }
        right = right.child(refresh);
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.lg)
            .px(if self.embedded { theme.spacing.lg } else { theme.spacing.xl })
            .py(theme.spacing.md)
            .border_b_1()
            .border_color(c.border)
            .child(tabs)
            .child(right)
    }

    fn render_notice(&self, theme: &Theme, cx: &mut Context<Self>, notice: &str) -> Div {
        let tone = notice_tone(notice);
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .px(if self.embedded { px(0.0) } else { theme.spacing.xl })
            .py(theme.spacing.sm)
            .child(div().flex_1().min_w(px(0.0)).child(controls::info_notice(
                theme,
                tone,
                notice.to_string(),
            )))
            .child(controls::action_icon_button(
                theme,
                "catalog-notice-close",
                Icon::X,
                false,
                "关闭提示",
                cx,
                |this, _cx| this.notice = None,
            ))
    }

    fn render_undo_toast(&self, theme: &Theme, cx: &mut Context<Self>, name: &str, can_undo: bool) -> Div {
        let c = theme.colors;
        let row = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.md)
            .px(if self.embedded { theme.spacing.lg } else { theme.spacing.xl })
            .py(theme.spacing.sm)
            .bg(c.elevated)
            .border_b_1()
            .border_color(c.border)
            .child(
                div()
                    .text_size(theme.typography.sm)
                    .text_color(c.text_primary)
                    .child(format!("已删除技能「{name}」")),
            );
        let mut actions = div().flex().items_center().gap(theme.spacing.xs);
        if can_undo {
            actions = actions.child(controls::action_button(
                theme,
                "catalog-undo-delete",
                "撤销",
                ButtonVariant::Secondary,
                false,
                "撤销删除技能",
                cx,
                |this, _cx| this.undo_delete_skill(),
            ));
        }
        actions = actions.child(controls::action_button(
            theme,
            "catalog-dismiss-undo",
            "知道了",
            ButtonVariant::Ghost,
            false,
            "关闭删除提示",
            cx,
            |this, _cx| this.dismiss_undo(),
        ));
        row.child(actions)
    }

    fn render_list_column(&self, theme: &Theme, cx: &mut Context<Self>, fill: bool) -> Stateful<Div> {
        match self.tab {
            CatalogTab::Skill => self.render_skill_left(theme, cx, fill),
            CatalogTab::Mcp => self.render_mcp_left(theme, cx, fill),
        }
    }

    fn render_right_panel(&self, theme: &Theme, cx: &mut Context<Self>, compact: bool) -> Stateful<Div> {
        match self.tab {
            CatalogTab::Skill => self.render_skill_right(theme, cx, compact),
            CatalogTab::Mcp => self.render_mcp_right(theme, cx, compact),
        }
    }

    // ------------------------------------------------------------------
    // 技能左栏
    // ------------------------------------------------------------------

    fn render_skill_left(&self, theme: &Theme, cx: &mut Context<Self>, fill: bool) -> Stateful<Div> {
        let c = theme.colors;
        let mut col = div()
            .id("catalog-skill-left")
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .flex_none()
            .when(fill, |el| el.w_full())
            .when(!fill, |el| el.w(px(320.0)))
            .when(!self.embedded, |el| el.h_full().min_h(px(0.0)))
            .when(self.embedded, |el| el.max_h(px(520.0)))
            .overflow_y_scroll()
            .px(theme.spacing.md)
            .py(theme.spacing.md)
            .bg(c.surface);
        col = col.child(self.render_workspace_selector(theme, cx));
        let mut toolbar = div().flex().items_center().gap(px(4.0)).flex_wrap();
        toolbar = toolbar
            .child(controls::action_button(
                theme,
                "catalog-skill-add",
                "+ 添加",
                ButtonVariant::Secondary,
                false,
                "添加技能",
                cx,
                |this, _cx| this.open_add_mode(),
            ))
            .child(controls::action_button(
                theme,
                "catalog-skill-batch",
                if self.batch_mode { "批量 ✓" } else { "批量" },
                if self.batch_mode { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                false,
                "批量操作",
                cx,
                |this, _cx| this.toggle_batch_mode(),
            ))
            .child(controls::action_button(
                theme,
                "catalog-skill-groups",
                "分组",
                if self.skill_mode == SkillRightMode::Groups {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                },
                false,
                "分组管理",
                cx,
                |this, _cx| this.open_group_mode(),
            ))
            .child(controls::action_button(
                theme,
                "catalog-skill-tools",
                "筛选与操作",
                if self.tools_menu_open { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                false,
                "筛选与操作",
                cx,
                |this, _cx| this.toggle_tools_menu(),
            ));
        col = col.child(toolbar);
        if self.tools_menu_open {
            col = col.child(self.render_tools_menu(theme, cx));
        }
        col = col.child(self.render_input(
            theme,
            cx,
            "catalog-skill-search".to_string(),
            EditTarget::Search,
            &self.search,
            "搜索技能名称或描述…",
        ));
        col = col.child(self.render_group_chips(theme, cx, CapabilityKind::Skill));
        if self.loading {
            col = col.child(self.render_list_state(
                theme,
                Icon::LoaderCircle,
                "正在读取技能…",
                "完成后会自动更新这里。",
            ));
        } else {
            let items: Vec<CatalogItem> = self.filtered_items().into_iter().cloned().collect();
            if items.is_empty() {
                let (title, hint) = if !self.search.trim().is_empty() {
                    ("没有匹配的技能。", "尝试更换关键词，或清空搜索查看全部技能。")
                } else {
                    ("暂无技能。", "点击右上角「+ 添加」导入 .md / 文件夹 / zip。")
                };
                col = col.child(self.render_list_state(theme, Icon::Sparkles, title, hint));
            } else {
                let mut list = div().id("catalog-skill-list").flex().flex_col().gap(px(2.0)).w_full();
                for item in &items {
                    list = list.child(self.render_skill_row(theme, cx, item));
                }
                col = col.child(list);
            }
        }
        if self.batch_mode {
            col = col.child(self.render_batch_dock(theme, cx));
        }
        if !self.snapshot.diagnostics.is_empty() {
            col = col.child(
                div()
                    .text_size(theme.typography.micro)
                    .text_color(c.text_muted)
                    .child(format!("诊断 {} 条（详情见提示/来源）", self.snapshot.diagnostics.len())),
            );
        }
        col
    }

    fn render_workspace_selector(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let current = match (&self.snapshot.workspace_name, &self.snapshot.workspace_id) {
            (Some(name), Some(_)) => format!("工作区：{name}"),
            _ => "全局".to_string(),
        };
        let open = self.workspace_menu_open;
        let trigger = div()
            .id("catalog-workspace-trigger")
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.sm)
            .w_full()
            .h(px(32.0))
            .px(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover))
            .focus_visible(move |s| s.border_color(c.focus_ring))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .min_w(px(0.0))
                    .child(icons::icon(Icon::FolderOpen).flex_none().text_color(c.text_secondary))
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_primary)
                            .truncate()
                            .child(current),
                    ),
            )
            .child(
                icons::icon(if open { Icon::ChevronUp } else { Icon::ChevronDown })
                    .flex_none()
                    .text_color(c.text_muted),
            );
        let trigger = controls::keyboard_action(
            trigger,
            "工作区选择：全局或各工作区",
            false,
            cx,
            |this, _cx| this.toggle_workspace_menu(),
        )
        .aria_expanded(open);
        let mut wrap = div().flex().flex_col().gap(theme.spacing.xs).child(trigger);
        if open {
            let mut menu = div()
                .id("catalog-workspace-menu")
                .flex()
                .flex_col()
                .gap(px(2.0))
                .p(theme.spacing.xs)
                .rounded(theme.radii.lg)
                .border_1()
                .border_color(c.border_strong)
                .bg(c.elevated)
                .shadow_lg();
            menu =
                menu.child(self.render_workspace_row(theme, cx, None, "全局", "所有工作区共享的全局技能库"));
            for workspace in &self.workspaces {
                menu = menu.child(self.render_workspace_row(
                    theme,
                    cx,
                    Some(workspace),
                    &workspace.name,
                    &workspace.path,
                ));
            }
            menu = menu.child(components::divider(theme)).child(controls::keyboard_action(
                div()
                    .id("catalog-add-workspace")
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .w_full()
                    .h(px(30.0))
                    .px(theme.spacing.sm)
                    .rounded(theme.radii.sm)
                    .cursor_pointer()
                    .hover(move |s| s.bg(c.hover))
                    .focus_visible(move |s| s.border_color(c.focus_ring))
                    .child(icons::icon(Icon::Plus).text_color(c.text_secondary))
                    .child(
                        div().text_size(theme.typography.sm).text_color(c.text_primary).child("新建工作区…"),
                    ),
                "新建工作区",
                false,
                cx,
                |this, _cx| this.request_add_workspace(),
            ));
            wrap = wrap.child(menu);
        }
        wrap
    }

    fn render_workspace_row(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
        workspace: Option<&CatalogWorkspaceItem>,
        name: &str,
        path: &str,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let id = workspace.map(|w| w.id.clone());
        let selected = match &id {
            Some(id) => self.snapshot.workspace_id.as_deref() == Some(id.as_str()),
            None => self.snapshot.workspace_id.is_none(),
        };
        let trusted = workspace.map(|w| w.trusted).unwrap_or(true);
        let mut row = div()
            .id(format!("catalog-workspace-row-{}", id.clone().unwrap_or_else(|| "global".to_string())))
            .flex()
            .items_center()
            .gap(theme.spacing.sm)
            .w_full()
            .px(theme.spacing.sm)
            .py(theme.spacing.xs)
            .rounded(theme.radii.sm)
            .cursor_pointer()
            .when(selected, move |el| el.bg(c.selected))
            .hover(move |s| s.bg(c.hover))
            .focus_visible(move |s| s.border_color(c.focus_ring))
            .child(div().w(px(8.0)).h(px(8.0)).flex_none().rounded(theme.radii.pill).bg(if selected {
                c.accent
            } else {
                c.border_strong
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.xs)
                            .child(
                                div()
                                    .text_size(theme.typography.sm)
                                    .text_color(c.text_primary)
                                    .when(selected, |el| el.font_weight(FontWeight::SEMIBOLD))
                                    .truncate()
                                    .child(name.to_string()),
                            )
                            .when(!trusted, |el| {
                                el.child(components::badge(theme, "未信任", BadgeTone::Outline))
                            }),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.micro)
                            .text_color(c.text_muted)
                            .truncate()
                            .child(path.to_string()),
                    ),
            );
        if selected {
            row = row.child(icons::icon(Icon::Check).flex_none().text_color(c.accent));
        }
        controls::keyboard_action(row, format!("切换到 {name}"), false, cx, move |this, _cx| {
            this.switch_workspace(id.clone());
        })
        .aria_selected(selected)
    }

    fn render_tools_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .p(theme.spacing.md)
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border)
            .bg(c.surface_muted);
        let show_plugin = self.show_plugin_skills;
        panel = panel.child(field_label(theme, "显示与筛选")).child(
            div()
                .flex()
                .items_center()
                .gap(theme.spacing.sm)
                .child(controls::checkbox(
                    theme,
                    "catalog-show-plugin-skills",
                    show_plugin,
                    false,
                    false,
                    "显示插件/内置技能",
                    cx,
                    move |this, _cx| {
                        let next = !this.show_plugin_skills;
                        this.set_show_plugin_skills(next);
                    },
                ))
                .child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child("显示插件/内置技能"),
                ),
        );
        let mut filters = div().flex().items_center().gap(px(4.0)).flex_wrap();
        for filter in [
            crate::view::SkillSourceFilter::All,
            crate::view::SkillSourceFilter::Local,
            crate::view::SkillSourceFilter::Nested,
            crate::view::SkillSourceFilter::Plugin,
        ] {
            let active = self.source_filter == filter;
            let base = div()
                .id(format!("catalog-source-filter-{}", filter.label_zh()))
                .flex()
                .items_center()
                .h(px(24.0))
                .px(theme.spacing.sm)
                .rounded(theme.radii.pill)
                .border_1()
                .border_color(if active { c.accent } else { c.border })
                .bg(if active { c.accent_soft } else { c.surface })
                .text_size(theme.typography.micro)
                .text_color(if active { c.accent } else { c.text_secondary })
                .cursor_pointer()
                .hover(move |s| s.bg(c.hover))
                .focus_visible(move |s| s.border_color(c.focus_ring))
                .child(format!("来源: {}", filter.label_zh()));
            filters = filters.child(
                controls::keyboard_action(
                    base,
                    format!("来源筛选 {}", filter.label_zh()),
                    false,
                    cx,
                    move |this, _cx| {
                        this.set_source_filter(filter);
                    },
                )
                .aria_selected(active),
            );
        }
        panel = panel.child(filters).child(components::divider(theme)).child(
            div()
                .flex()
                .items_center()
                .gap(theme.spacing.xs)
                .flex_wrap()
                .child(controls::action_button(
                    theme,
                    "catalog-all-enable",
                    "全部启用",
                    ButtonVariant::Secondary,
                    false,
                    "全部启用可见技能",
                    cx,
                    |this, _cx| this.set_all_visible_enabled(true),
                ))
                .child(controls::action_button(
                    theme,
                    "catalog-all-disable",
                    "全部停用",
                    ButtonVariant::Secondary,
                    false,
                    "全部停用可见技能",
                    cx,
                    |this, _cx| this.set_all_visible_enabled(false),
                ))
                .child(controls::action_button(
                    theme,
                    "catalog-open-directory",
                    "打开目录",
                    ButtonVariant::Ghost,
                    false,
                    "打开技能目录",
                    cx,
                    |this, _cx| this.open_directory_for_selected(),
                )),
        );
        panel
    }

    fn render_group_chips(&self, theme: &Theme, cx: &mut Context<Self>, kind: CapabilityKind) -> Div {
        let c = theme.colors;
        let chips = self.group_chips(kind);
        let mut row = div().flex().items_center().gap(px(4.0)).flex_wrap().w_full();
        for chip in chips {
            let active = chip.active;
            let enabled = chip.enabled;
            let filter = chip.id.clone();
            let label = format!("{} {}", chip.label, chip.count);
            let id = format!(
                "catalog-chip-{}-{}",
                kind_label_zh(kind),
                filter.clone().unwrap_or_else(|| "all".to_string())
            );
            let base = div()
                .id(id)
                .flex()
                .items_center()
                .h(px(22.0))
                .px(theme.spacing.sm)
                .rounded(theme.radii.pill)
                .border_1()
                .border_color(if active { c.accent } else { c.border })
                .bg(if active { c.accent_soft } else { c.surface })
                .text_size(theme.typography.micro)
                .text_color(if !enabled {
                    c.text_muted
                } else if active {
                    c.accent
                } else {
                    c.text_secondary
                })
                .cursor_pointer()
                .hover(move |s| s.bg(c.hover))
                .focus_visible(move |s| s.border_color(c.focus_ring))
                .child(label.clone());
            row = row.child(
                controls::keyboard_action(
                    base,
                    format!("分组筛选 {label}"),
                    !enabled,
                    cx,
                    move |this, _cx| {
                        if filter.is_none() {
                            this.set_group_filter(None::<String>);
                        } else {
                            this.set_group_filter(filter.clone());
                        }
                    },
                )
                .aria_selected(active),
            );
        }
        row
    }

    fn render_list_state(&self, theme: &Theme, icon: Icon, title: &str, hint: &str) -> Div {
        let c = theme.colors;
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(theme.spacing.xs)
            .w_full()
            .py(theme.spacing.xxl)
            .px(theme.spacing.lg)
            .child(icons::icon(icon).text_color(c.text_muted))
            .child(
                div()
                    .text_size(theme.typography.sm)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.text_primary)
                    .child(title.to_string()),
            )
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(hint.to_string()))
    }

    fn render_skill_row(&self, theme: &Theme, cx: &mut Context<Self>, item: &CatalogItem) -> Stateful<Div> {
        let c = theme.colors;
        let selected = self.selected_id.as_deref() == Some(item.id.as_str());
        let writable = Self::is_writable_skill(item);
        let enabled = item.enabled();
        let in_batch = self.batch_selected.contains(&item.id);
        let mut row = div()
            .id(format!("catalog-skill-row-{}", item.id))
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .w_full()
            .px(theme.spacing.xs)
            .py(theme.spacing.xs)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(if selected { c.border_strong } else { transparent() })
            .when(selected, move |el| el.bg(c.selected))
            .when(!selected, move |el| el.hover(move |s| s.bg(c.hover)));
        if self.batch_mode {
            let id = item.id.clone();
            row = row.child(controls::checkbox(
                theme,
                format!("catalog-skill-batch-check-{}", item.id),
                in_batch,
                false,
                false,
                format!("选择技能 {}", item.name),
                cx,
                move |this, _cx| this.toggle_batch_select(&id),
            ));
        } else {
            row =
                row.child(div().w(px(8.0)).h(px(8.0)).flex_none().rounded(theme.radii.pill).bg(if enabled {
                    c.accent
                } else {
                    c.border_strong
                }));
        }
        let select_id = item.id.clone();
        let content = div()
            .id(format!("catalog-skill-open-{}", item.id))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .flex_1()
            .min_w(px(0.0))
            .cursor_pointer()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .truncate()
                            .child(item.name.clone()),
                    )
                    .child(components::badge(theme, item.source_label.clone(), BadgeTone::Outline))
                    .when(matches!(item.scope, Scope::Workspace(_)), |el| {
                        el.child(components::badge(theme, "工作区", BadgeTone::Neutral))
                    }),
            )
            .child(div().text_size(theme.typography.xs).text_color(c.text_secondary).truncate().child(
                if item.description.trim().is_empty() {
                    "此技能未提供简介。".to_string()
                } else {
                    item.description.clone()
                },
            ));
        row = row.child(
            controls::keyboard_action(
                content,
                format!("打开技能 {}", item.name),
                false,
                cx,
                move |this, _cx| {
                    this.select(&select_id);
                },
            )
            .aria_selected(selected),
        );
        if writable {
            let toggle_id = item.id.clone();
            let switch = div()
                .id(format!("catalog-skill-switch-{}", item.id))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .p(px(2.0))
                .rounded(theme.radii.sm)
                .cursor_pointer()
                .hover(move |s| s.bg(c.hover))
                .focus_visible(move |s| s.border_color(c.focus_ring))
                .child(components::switch(theme, enabled));
            row = row.child(
                controls::keyboard_action(
                    switch,
                    format!("{}技能 {}", if enabled { "停用" } else { "启用" }, item.name),
                    false,
                    cx,
                    move |this, _cx| this.toggle_skill_enabled(&toggle_id),
                )
                .aria_selected(enabled),
            );
        } else {
            row = row.child(
                div()
                    .id(format!("catalog-skill-switch-readonly-{}", item.id))
                    .flex()
                    .flex_none()
                    .items_center()
                    .opacity(0.4)
                    .child(components::switch(theme, enabled)),
            );
        }
        row
    }

    fn render_batch_dock(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let count = self.batch_selected.len();
        let mut dock = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .p(theme.spacing.sm)
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border)
            .bg(c.surface_muted)
            .child(
                div()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_secondary)
                    .child(format!("已选 {count} 项")),
            );
        let mut actions = div().flex().items_center().gap(px(4.0)).flex_wrap();
        actions = actions
            .child(controls::action_button(
                theme,
                "catalog-batch-all",
                "全选",
                ButtonVariant::Ghost,
                false,
                "全选",
                cx,
                |this, _cx| this.batch_select_all(),
            ))
            .child(controls::action_button(
                theme,
                "catalog-batch-none",
                "取消全选",
                ButtonVariant::Ghost,
                false,
                "取消全选",
                cx,
                |this, _cx| this.batch_clear_selection(),
            ))
            .child(controls::action_button(
                theme,
                "catalog-batch-enable",
                "全部启用",
                ButtonVariant::Secondary,
                false,
                "全部启用已选",
                cx,
                |this, _cx| this.batch_set_enabled(true),
            ))
            .child(controls::action_button(
                theme,
                "catalog-batch-disable",
                "全部停用",
                ButtonVariant::Secondary,
                false,
                "全部停用已选",
                cx,
                |this, _cx| this.batch_set_enabled(false),
            ))
            .child(controls::action_button(
                theme,
                "catalog-batch-group",
                "添加到分组…",
                ButtonVariant::Secondary,
                false,
                "添加到分组",
                cx,
                |this, _cx| this.toggle_batch_group_menu(),
            ))
            .child(controls::action_button(
                theme,
                "catalog-batch-migrate",
                "迁移到…",
                ButtonVariant::Secondary,
                false,
                "迁移到",
                cx,
                |this, _cx| this.open_batch_migrate(),
            ))
            .child(controls::action_button(
                theme,
                "catalog-batch-cancel",
                "取消",
                ButtonVariant::Ghost,
                false,
                "退出批量模式",
                cx,
                |this, _cx| this.toggle_batch_mode(),
            ));
        dock = dock.child(actions);
        if self.batch_group_menu_open {
            let groups: Vec<GroupRecord> = self.all_groups().into_iter().cloned().collect();
            let mut menu = div().flex().flex_col().gap(px(2.0));
            if groups.is_empty() {
                menu = menu.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_muted)
                        .child("还没有分组，请先到「分组」中创建。"),
                );
            }
            for group in groups {
                let gid = group.id().to_string();
                let name = group.name().to_string();
                menu = menu.child(controls::keyboard_action(
                    div()
                        .id(format!("catalog-batch-group-{gid}"))
                        .flex()
                        .items_center()
                        .gap(theme.spacing.xs)
                        .px(theme.spacing.sm)
                        .py(px(4.0))
                        .rounded(theme.radii.sm)
                        .cursor_pointer()
                        .hover(move |s| s.bg(c.hover))
                        .focus_visible(move |s| s.border_color(c.focus_ring))
                        .child(icons::icon(Icon::Blocks).text_color(c.text_secondary))
                        .child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_primary)
                                .child(format!("添加到「{name}」")),
                        ),
                    format!("添加已选技能到分组 {name}"),
                    false,
                    cx,
                    move |this, _cx| this.batch_add_to_group(&gid),
                ));
            }
            dock = dock.child(menu);
        }
        dock
    }

    // ------------------------------------------------------------------
    // 技能右栏
    // ------------------------------------------------------------------

    fn render_back_to_list(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let is_skill = self.tab == CatalogTab::Skill;
        div().px(theme.spacing.lg).pt(theme.spacing.md).child(controls::action_button_with_icon(
            theme,
            "catalog-detail-back",
            if is_skill { "返回技能列表" } else { "返回服务器列表" },
            Icon::ArrowLeft,
            ButtonVariant::Ghost,
            false,
            "返回列表",
            cx,
            move |this, _cx| {
                let has_mode = match this.tab {
                    CatalogTab::Skill => this.skill_mode != SkillRightMode::Inspect,
                    CatalogTab::Mcp => this.mcp_mode != McpRightMode::Inspect,
                };
                if has_mode {
                    this.close_right_mode();
                } else {
                    this.clear_selection();
                }
            },
        ))
    }

    fn render_skill_right(&self, theme: &Theme, cx: &mut Context<Self>, compact: bool) -> Stateful<Div> {
        let mut scroll =
            div().id("catalog-skill-right").flex().flex_col().flex_1().min_w(px(0.0)).overflow_y_scroll();
        if !self.embedded {
            scroll = scroll.h_full().min_h(px(0.0));
        } else {
            scroll = scroll.max_h(px(520.0));
        }
        if compact {
            scroll = scroll.child(self.render_back_to_list(theme, cx));
        }
        let inner = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.md)
            .w_full()
            .max_w(px(840.0))
            .px(theme.spacing.lg)
            .py(theme.spacing.lg);
        let content = match self.skill_mode {
            SkillRightMode::Inspect => match self.selected_item() {
                Some(item) => self.render_skill_detail(theme, cx, item),
                None => self.render_right_empty(
                    theme,
                    cx,
                    Icon::Sparkles,
                    "还没有可查看的技能",
                    "从左侧选择技能，或点击「+ 添加」导入 .md / 文件夹 / zip。",
                    Some(("添加技能", "catalog-empty-add-skill")),
                ),
            },
            SkillRightMode::Add => self.render_skill_add(theme, cx),
            SkillRightMode::Groups => self.render_group_manager(theme, cx, CapabilityKind::Skill),
            SkillRightMode::Migrate => self.render_migrate(theme, cx),
        };
        scroll.child(inner.child(content))
    }

    fn render_right_empty(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
        icon: Icon,
        title: &str,
        hint: &str,
        add: Option<(&str, &'static str)>,
    ) -> Div {
        let c = theme.colors;
        let mut block = div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(theme.spacing.sm)
            .w_full()
            .py(px(72.0))
            .px(theme.spacing.xl)
            .child(icons::icon(icon).text_color(c.text_muted))
            .child(
                div()
                    .text_size(theme.typography.lg)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text_primary)
                    .child(title.to_string()),
            )
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(hint.to_string()));
        if let Some((label, id)) = add {
            let id_static = id;
            block = block.child(controls::action_button(
                theme,
                id_static,
                label,
                ButtonVariant::Primary,
                false,
                label,
                cx,
                |this, _cx| {
                    if this.tab == CatalogTab::Mcp {
                        this.open_mcp_create();
                    } else {
                        this.open_add_mode();
                    }
                },
            ));
        }
        block
    }

    fn render_skill_detail(&self, theme: &Theme, cx: &mut Context<Self>, item: &CatalogItem) -> Div {
        let c = theme.colors;
        let writable = Self::is_writable_skill(item);
        let enabled = item.enabled();
        let mut content = div().flex().flex_col().gap(theme.spacing.md).w_full();
        // 标题 + 来源/作用域 pill + 开关
        let mut header = div().flex().items_start().justify_between().gap(theme.spacing.md).child(
            div()
                .flex()
                .flex_col()
                .gap(theme.spacing.xs)
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .text_size(theme.typography.xl)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child(item.name.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.xs)
                        .flex_wrap()
                        .child(components::badge(theme, item.source_label.clone(), BadgeTone::Outline))
                        .child(components::badge(
                            theme,
                            match &item.scope {
                                Scope::Global => "全局".to_string(),
                                Scope::Workspace(_) => "工作区".to_string(),
                            },
                            BadgeTone::Neutral,
                        ))
                        .when_some(item.version.clone(), |el, version| {
                            el.child(components::badge(theme, format!("v{version}"), BadgeTone::Outline))
                        }),
                ),
        );
        let toggle_id = item.id.clone();
        if writable {
            header = header.child(controls::keyboard_action(
                div()
                    .id("catalog-skill-detail-switch")
                    .flex()
                    .items_center()
                    .p(px(2.0))
                    .rounded(theme.radii.sm)
                    .cursor_pointer()
                    .hover(move |s| s.bg(c.hover))
                    .focus_visible(move |s| s.border_color(c.focus_ring))
                    .child(components::switch(theme, enabled)),
                format!("{}技能 {}", if enabled { "停用" } else { "启用" }, item.name),
                false,
                cx,
                move |this, _cx| this.toggle_skill_enabled(&toggle_id),
            ));
        } else {
            header = header.child(
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(2.0))
                    .child(div().opacity(0.4).child(components::switch(theme, enabled)))
                    .child(
                        div().text_size(theme.typography.micro).text_color(c.text_muted).child("只读来源"),
                    ),
            );
        }
        content = content.child(header);
        // 操作行
        let mut actions = div().flex().items_center().gap(theme.spacing.xs).flex_wrap();
        actions = actions.child(controls::action_button(
            theme,
            "catalog-skill-open-dir",
            "打开目录",
            ButtonVariant::Secondary,
            false,
            "打开技能目录",
            cx,
            |this, _cx| this.open_directory_for_selected(),
        ));
        if writable {
            actions = actions
                .child(controls::action_button(
                    theme,
                    "catalog-skill-migrate",
                    "移动 / 复制",
                    ButtonVariant::Secondary,
                    false,
                    "移动或复制技能",
                    cx,
                    |this, _cx| this.open_migrate_for_selected(),
                ))
                .child(controls::action_button(
                    theme,
                    "catalog-skill-delete",
                    "删除技能",
                    ButtonVariant::Danger,
                    false,
                    "删除技能（可撤销）",
                    cx,
                    |this, _cx| this.delete_selected_skill(),
                ));
        } else {
            actions = actions.child(
                div()
                    .text_size(theme.typography.micro)
                    .text_color(c.text_muted)
                    .child("外部只读来源：启用开关、删除、迁移/复制均不可用"),
            );
        }
        content = content.child(actions);
        // 简介 / 适用场景
        content = content.child(
            div().flex().flex_col().gap(theme.spacing.xs).child(field_label(theme, "简介")).child(
                div().text_size(theme.typography.sm).text_color(c.text_secondary).child(
                    if item.description.trim().is_empty() {
                        "此技能未提供简介。".to_string()
                    } else {
                        item.description.clone()
                    },
                ),
            ),
        );
        content = content.child(
            div().flex().flex_col().gap(theme.spacing.xs).child(field_label(theme, "适用场景")).child(
                div().text_size(theme.typography.sm).text_color(c.text_secondary).child(
                    if item.description.trim().is_empty() {
                        "未提供额外说明。".to_string()
                    } else {
                        format!("{}（来自技能简介；frontmatter 未提供单独字段）", item.description.trim())
                    },
                ),
            ),
        );
        // 分组标签 + 添加分组
        let groups = self.all_groups();
        let mut tags = div().flex().items_center().gap(px(4.0)).flex_wrap();
        let mut member_of = Vec::new();
        for group in &groups {
            if group.members.contains(&item.id) {
                member_of.push(group.id().to_string());
                tags = tags.child(components::badge(theme, group.name().to_string(), BadgeTone::Neutral));
            }
        }
        if member_of.is_empty() {
            tags = tags.child(
                div().text_size(theme.typography.xs).text_color(c.text_muted).child("尚未加入任何分组"),
            );
        }
        tags = tags.child(controls::action_button(
            theme,
            "catalog-skill-add-group",
            "+ 添加分组",
            ButtonVariant::Ghost,
            false,
            "添加或移出分组",
            cx,
            |this, _cx| {
                this.group_tag_menu_open = !this.group_tag_menu_open;
            },
        ));
        content = content.child(
            div().flex().flex_col().gap(theme.spacing.xs).child(field_label(theme, "分组")).child(tags),
        );
        if self.group_tag_menu_open {
            let mut menu = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .p(theme.spacing.sm)
                .rounded(theme.radii.lg)
                .border_1()
                .border_color(c.border)
                .bg(c.surface_muted);
            if groups.is_empty() {
                menu = menu.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_muted)
                        .child("还没有分组，请到「分组」中创建。"),
                );
            }
            for group in groups {
                let gid = group.id().to_string();
                let member = group.members.contains(&item.id);
                let cap = item.id.clone();
                menu = menu.child(controls::keyboard_action(
                    div()
                        .id(format!("catalog-skill-tag-option-{gid}"))
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .px(theme.spacing.sm)
                        .py(px(4.0))
                        .rounded(theme.radii.sm)
                        .cursor_pointer()
                        .hover(move |s| s.bg(c.hover))
                        .focus_visible(move |s| s.border_color(c.focus_ring))
                        .child(components::switch(theme, member))
                        .child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_primary)
                                .child(group.name().to_string()),
                        ),
                    format!("切换分组 {}", group.name()),
                    false,
                    cx,
                    move |this, _cx| {
                        if member {
                            this.remove_member_from_group(&gid, &cap);
                        } else {
                            this.add_member_to_group(&gid, &cap);
                        }
                    },
                ));
            }
            content = content.child(menu);
        }
        // 文档阅读器
        let raw = item.skill_content.clone().unwrap_or_default();
        let (frontmatter, body) = split_frontmatter(&raw);
        let mut doc_head = div().flex().items_center().justify_between().gap(theme.spacing.sm).flex_wrap();
        let mut mode_buttons = div().flex().items_center().gap(px(4.0));
        mode_buttons = mode_buttons
            .child(controls::action_button(
                theme,
                "catalog-doc-rendered",
                "阅读视图",
                if self.doc_rendered { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                false,
                "阅读视图",
                cx,
                |this, _cx| this.doc_rendered = true,
            ))
            .child(controls::action_button(
                theme,
                "catalog-doc-source",
                "Markdown",
                if !self.doc_rendered { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                false,
                "Markdown 源码",
                cx,
                |this, _cx| this.doc_rendered = false,
            ));
        let copy_text = raw.clone();
        let mut doc_actions = div().flex().items_center().gap(px(4.0)).child(mode_buttons);
        doc_actions = doc_actions.child(controls::action_button(
            theme,
            "catalog-doc-copy",
            "复制",
            ButtonVariant::Ghost,
            false,
            "复制技能内容",
            cx,
            move |this, cx| this.copy_to_clipboard(copy_text.clone(), cx),
        ));
        doc_head = doc_head.child(doc_actions);
        content = content.child(
            div()
                .flex()
                .flex_col()
                .gap(theme.spacing.xs)
                .child(field_label(theme, "SKILL.md"))
                .child(doc_head),
        );
        if let Some(front) = &frontmatter {
            let open = self.frontmatter_open;
            content = content.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.xs)
                    .child(controls::action_button(
                        theme,
                        "catalog-frontmatter-toggle",
                        if open {
                            "Frontmatter 元数据（收起）"
                        } else {
                            "Frontmatter 元数据（展开）"
                        },
                        ButtonVariant::Ghost,
                        false,
                        "折叠/展开 Frontmatter 元数据",
                        cx,
                        |this, _cx| this.frontmatter_open = !this.frontmatter_open,
                    ))
                    .when(open, |el| {
                        el.child(
                            div()
                                .p(theme.spacing.sm)
                                .rounded(theme.radii.md)
                                .border_1()
                                .border_color(c.border)
                                .bg(c.surface_muted)
                                .text_size(theme.typography.micro)
                                .font(fonts::mono_font())
                                .text_color(c.text_secondary)
                                .child(front.clone()),
                        )
                    }),
            );
        }
        if item.skill_content.is_none() {
            content = content.child(
                div().text_size(theme.typography.xs).text_color(c.text_muted).child("技能内容不可用。"),
            );
        } else if self.doc_rendered {
            let doc = parse(&body);
            let options = MarkdownOptions::new().with_id_prefix(format!("catalog-skill-md-{}", item.id));
            let rendered = render_markdown(&doc, theme, &options);
            content = content.child(
                div()
                    .id("catalog-skill-content")
                    .w_full()
                    .max_h(px(420.0))
                    .overflow_y_scroll()
                    .p(theme.spacing.md)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .child(rendered),
            );
        } else {
            content = content.child(
                div()
                    .id("catalog-skill-content")
                    .w_full()
                    .max_h(px(420.0))
                    .overflow_y_scroll()
                    .p(theme.spacing.md)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface_muted)
                    .text_size(theme.typography.xs)
                    .font(fonts::mono_font())
                    .text_color(c.text_secondary)
                    .child(raw),
            );
        }
        content
    }

    fn render_skill_add(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let mut content = div().flex().flex_col().gap(theme.spacing.md).w_full();
        content = content.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.md)
                .child(
                    div()
                        .text_size(theme.typography.xl)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child("添加技能"),
                )
                .child(controls::action_button(
                    theme,
                    "catalog-add-back",
                    "返回浏览",
                    ButtonVariant::Ghost,
                    false,
                    "返回技能浏览",
                    cx,
                    |this, _cx| this.close_right_mode(),
                )),
        );
        content = content.child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(
            "导入即热生效。选择目标作用域后添加单个 .md 文件、技能文件夹（含 SKILL.md）或 .zip 压缩包。",
        ));
        content = content.child(field_label(theme, "添加到："));
        let mut scopes = div().flex().items_center().gap(px(4.0)).flex_wrap();
        let global_active = self.add_target_scope == Scope::Global;
        scopes = scopes.child(self.render_scope_choice_chip(
            theme,
            cx,
            "catalog-add-scope-global",
            "全局",
            global_active,
            false,
            Scope::Global,
            true,
        ));
        for workspace in &self.workspaces {
            let scope = Scope::Workspace(workspace.id.clone());
            let active = self.add_target_scope == scope;
            let disabled = !workspace.trusted;
            let label =
                if disabled { format!("{}（未信任）", workspace.name) } else { workspace.name.clone() };
            scopes = scopes.child(self.render_scope_choice_chip(
                theme,
                cx,
                &format!("catalog-add-scope-{}", workspace.id),
                &label,
                active,
                disabled,
                scope,
                true,
            ));
        }
        content = content.child(scopes);
        // 类型选择
        let mut kinds = div().flex().items_center().gap(px(4.0)).flex_wrap();
        for kind in [
            crate::host::AddSkillKind::Markdown,
            crate::host::AddSkillKind::Directory,
            crate::host::AddSkillKind::Zip,
        ] {
            let active = self.add_kind == kind;
            let base = div()
                .id(format!("catalog-add-kind-{}", kind.label_zh()))
                .flex()
                .items_center()
                .h(px(28.0))
                .px(theme.spacing.md)
                .rounded(theme.radii.md)
                .border_1()
                .border_color(if active { c.accent } else { c.border })
                .bg(if active { c.accent_soft } else { c.surface })
                .text_color(if active { c.accent } else { c.text_secondary })
                .text_size(theme.typography.xs)
                .cursor_pointer()
                .hover(move |s| s.bg(c.hover))
                .focus_visible(move |s| s.border_color(c.focus_ring))
                .child(kind.label_zh());
            kinds = kinds.child(
                controls::keyboard_action(
                    base,
                    format!("添加类型 {}", kind.label_zh()),
                    false,
                    cx,
                    move |this, _cx| {
                        this.set_add_kind(kind);
                    },
                )
                .aria_selected(active),
            );
        }
        content = content.child(
            div()
                .flex()
                .flex_col()
                .gap(theme.spacing.xs)
                .child(field_label(theme, "来源路径（.md / 文件夹 / zip）"))
                .child(kinds),
        );
        content = content.child(self.render_input(
            theme,
            cx,
            "catalog-add-source-path".to_string(),
            EditTarget::AddSkillPath,
            &self.add_source_path,
            "填写技能文件或文件夹的绝对路径",
        ));
        let mut buttons = div().flex().items_center().gap(theme.spacing.xs).flex_wrap();
        buttons = buttons
            .child(controls::action_button(
                theme,
                "catalog-add-submit",
                "添加",
                ButtonVariant::Primary,
                false,
                "从路径添加技能",
                cx,
                |this, _cx| this.submit_add_skill(),
            ))
            .child(controls::action_button(
                theme,
                "catalog-add-pick-md",
                "选择单文件…",
                ButtonVariant::Secondary,
                false,
                "选择 .md 文件并导入",
                cx,
                |this, _cx| this.pick_and_install(crate::host::AddSkillKind::Markdown),
            ))
            .child(controls::action_button(
                theme,
                "catalog-add-pick-folder",
                "选择文件夹…",
                ButtonVariant::Secondary,
                false,
                "选择技能文件夹并导入",
                cx,
                |this, _cx| this.pick_and_install(crate::host::AddSkillKind::Directory),
            ))
            .child(controls::action_button(
                theme,
                "catalog-add-pick-zip",
                "选择 zip…",
                ButtonVariant::Secondary,
                false,
                "选择 zip 压缩包并导入",
                cx,
                |this, _cx| this.pick_and_install(crate::host::AddSkillKind::Zip),
            ));
        content = content.child(buttons);
        content
    }

    #[allow(clippy::too_many_arguments)]
    fn render_scope_choice_chip(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
        id: &str,
        label: &str,
        active: bool,
        disabled: bool,
        scope: Scope,
        for_add: bool,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let base = div()
            .id(id.to_string())
            .flex()
            .items_center()
            .h(px(26.0))
            .px(theme.spacing.sm)
            .rounded(theme.radii.pill)
            .border_1()
            .border_color(if active { c.accent } else { c.border })
            .bg(if active { c.accent_soft } else { c.surface })
            .text_size(theme.typography.micro)
            .text_color(if disabled {
                c.text_muted
            } else if active {
                c.accent
            } else {
                c.text_secondary
            })
            .when(!disabled, move |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(c.hover))
                    .focus_visible(move |s| s.border_color(c.focus_ring))
            })
            .child(label.to_string());
        controls::keyboard_action(base, format!("作用域 {label}"), disabled, cx, move |this, _cx| {
            if for_add {
                this.set_add_target_scope(scope.clone());
            } else if let Scope::Workspace(id) = &scope {
                this.toggle_migrate_target(Scope::Workspace(id.clone()));
            } else {
                this.toggle_migrate_target(Scope::Global);
            }
        })
        .aria_selected(active)
    }

    fn render_group_manager(&self, theme: &Theme, cx: &mut Context<Self>, kind: CapabilityKind) -> Div {
        let c = theme.colors;
        let is_mcp = kind == CapabilityKind::Mcp;
        let mgr = if is_mcp { &self.mcp_group_mgr } else { &self.group_mgr };
        let groups: Vec<GroupRecord> = self.all_groups().into_iter().cloned().collect();
        let mut content = div().flex().flex_col().gap(theme.spacing.md).w_full();
        content = content.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.md)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.sm)
                        .child(
                            div()
                                .text_size(theme.typography.xl)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_primary)
                                .child(if is_mcp { "MCP 分组管理" } else { "分组管理" }),
                        )
                        .child(components::badge(
                            theme,
                            format!("共 {} 个分组", groups.len()),
                            BadgeTone::Outline,
                        )),
                )
                .child(controls::action_button(
                    theme,
                    "catalog-groups-back",
                    "返回浏览",
                    ButtonVariant::Ghost,
                    false,
                    "返回浏览",
                    cx,
                    |this, _cx| this.close_right_mode(),
                )),
        );
        content = content.child(
            div()
                .text_size(theme.typography.xs)
                .text_color(c.text_muted)
                .child("新建分组默认使用全局作用域；成员可来自任意工作区/全局，并可同时包含技能与 MCP。"),
        );
        // 新建分组
        let (target_new, new_value) = if is_mcp {
            (EditTarget::McpGroupNew, self.mcp_group_mgr.new_name.clone())
        } else {
            (EditTarget::GroupMgrNew, self.group_mgr.new_name.clone())
        };
        let mut new_row = div().flex().items_center().gap(theme.spacing.sm);
        new_row = new_row
            .child(div().flex_1().min_w(px(0.0)).child(self.render_input(
                theme,
                cx,
                "catalog-group-new-name".to_string(),
                target_new,
                &new_value,
                "输入新分组名称，回车即可创建",
            )))
            .child(controls::action_button(
                theme,
                "catalog-group-create",
                "新建分组",
                ButtonVariant::Primary,
                false,
                "新建分组",
                cx,
                move |this, _cx| {
                    if is_mcp {
                        this.create_mcp_group();
                    } else {
                        this.create_group_from_manager();
                    }
                },
            ));
        content = content.child(new_row);
        if groups.is_empty() {
            content = content.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .py(theme.spacing.xxl)
                    .child(icons::icon(Icon::Blocks).text_color(c.text_muted))
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .child("还没有创建分组"),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_muted)
                            .child("在上方输入名称即可创建分组，随后按工作区整理、筛选技能。"),
                    ),
            );
        }
        for group in &groups {
            let gid = group.id().to_string();
            let name = group.name().to_string();
            let mut card = div()
                .flex()
                .flex_col()
                .gap(theme.spacing.sm)
                .p(theme.spacing.md)
                .rounded(theme.radii.lg)
                .border_1()
                .border_color(c.border)
                .bg(c.surface_muted);
            let mut head = div().flex().items_center().justify_between().gap(theme.spacing.sm);
            head = head.child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child(name.clone()),
                    )
                    .child(components::badge(
                        theme,
                        if group.members.is_empty() {
                            "空分组".to_string()
                        } else {
                            format!("{} 个成员", group.members.len())
                        },
                        if group.members.is_empty() { BadgeTone::Outline } else { BadgeTone::Neutral },
                    ))
                    .child(components::badge(theme, scope_label(group.scope()), BadgeTone::Outline)),
            );
            let mut card_actions = div().flex().items_center().gap(px(4.0));
            if mgr.rename_group.as_deref() == Some(gid.as_str()) {
                // 重命名行在下方渲染
            } else {
                card_actions = card_actions
                    .child(controls::action_button(
                        theme,
                        format!("catalog-group-view-{gid}"),
                        "查看",
                        ButtonVariant::Ghost,
                        false,
                        format!("按分组 {name} 筛选"),
                        cx,
                        {
                            let gid = gid.clone();
                            move |this, _cx| {
                                this.close_right_mode();
                                this.set_group_filter(Some(gid.clone()));
                            }
                        },
                    ))
                    .child(controls::action_button(
                        theme,
                        format!("catalog-group-rename-{gid}"),
                        "重命名",
                        ButtonVariant::Ghost,
                        false,
                        format!("重命名分组 {name}"),
                        cx,
                        {
                            let gid = gid.clone();
                            move |this, _cx| {
                                if is_mcp {
                                    this.begin_rename_mcp_group(&gid);
                                } else {
                                    this.begin_rename_group(&gid);
                                }
                            }
                        },
                    ));
            }
            if mgr.confirm_delete.as_deref() == Some(gid.as_str()) {
                card_actions = card_actions
                    .child(controls::action_button(
                        theme,
                        format!("catalog-group-delete-confirm-{gid}"),
                        "确认删除？",
                        ButtonVariant::Danger,
                        false,
                        format!("确认删除分组 {name}"),
                        cx,
                        {
                            let gid = gid.clone();
                            move |this, _cx| {
                                if is_mcp {
                                    this.confirm_delete_mcp_group(&gid);
                                } else {
                                    this.confirm_delete_group(&gid);
                                }
                            }
                        },
                    ))
                    .child(controls::action_button(
                        theme,
                        format!("catalog-group-delete-cancel-{gid}"),
                        "取消",
                        ButtonVariant::Ghost,
                        false,
                        "取消删除分组",
                        cx,
                        move |this, _cx| {
                            if is_mcp {
                                this.mcp_group_mgr.confirm_delete = None;
                            } else {
                                this.cancel_delete_group();
                            }
                        },
                    ));
            } else {
                card_actions = card_actions.child(controls::action_button(
                    theme,
                    format!("catalog-group-delete-{gid}"),
                    "删除",
                    ButtonVariant::Ghost,
                    false,
                    format!("删除分组 {name}"),
                    cx,
                    {
                        let gid = gid.clone();
                        move |this, _cx| {
                            if is_mcp {
                                this.request_delete_mcp_group(&gid);
                            } else {
                                this.request_delete_group(&gid);
                            }
                        }
                    },
                ));
            }
            head = head.child(card_actions);
            card = card.child(head);
            if mgr.rename_group.as_deref() == Some(gid.as_str()) {
                let rename_target = if is_mcp {
                    EditTarget::McpGroupRename(gid.clone())
                } else {
                    EditTarget::GroupMgrRename(gid.clone())
                };
                let buffer = mgr.rename_buffer.clone();
                let mut row = div().flex().items_center().gap(theme.spacing.sm);
                row = row
                    .child(div().flex_1().min_w(px(0.0)).child(self.render_input(
                        theme,
                        cx,
                        "catalog-group-rename-input".to_string(),
                        rename_target,
                        &buffer,
                        "分组名称",
                    )))
                    .child(controls::action_button(
                        theme,
                        "catalog-group-rename-save",
                        "保存",
                        ButtonVariant::Primary,
                        false,
                        "保存分组名称",
                        cx,
                        move |this, _cx| {
                            if is_mcp {
                                this.rename_mcp_group();
                            } else {
                                this.rename_group_from_manager();
                            }
                        },
                    ));
                card = card.child(row);
            }
            // 成员列表
            let mut members_block = div().flex().flex_col().gap(px(2.0));
            let visible_members: Vec<&String> = if is_mcp {
                group
                    .members
                    .iter()
                    .filter(|member| {
                        self.item_by_id(member).map(|item| item.kind == CapabilityKind::Mcp).unwrap_or(true)
                    })
                    .collect()
            } else {
                group.members.iter().collect()
            };
            if visible_members.is_empty() {
                members_block = members_block.child(
                    div().text_size(theme.typography.xs).text_color(c.text_muted).child(if is_mcp {
                        "该分组下暂无服务器"
                    } else {
                        "暂无成员，点击下方「添加技能」或在左侧列表使用「批量」加入。"
                    }),
                );
            }
            for member in visible_members {
                let member = member.clone();
                let resolved = self.item_by_id(&member).cloned();
                let display_name =
                    resolved.as_ref().map(|item| item.name.clone()).unwrap_or_else(|| member.clone());
                let aria_remove = format!("从分组移出 {display_name}");
                let kind_badge = resolved.as_ref().map(|item| kind_label_zh(item.kind)).unwrap_or("未知");
                let scope_badge = resolved.as_ref().map(|item| scope_label(&item.scope)).unwrap_or_default();
                let mut row = div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .px(theme.spacing.sm)
                    .py(px(4.0))
                    .rounded(theme.radii.sm)
                    .bg(c.surface)
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_primary)
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .child(display_name.clone()),
                    )
                    .child(components::badge(theme, kind_badge, BadgeTone::Outline));
                if !scope_badge.is_empty() {
                    row = row.child(components::badge(theme, scope_badge, BadgeTone::Neutral));
                }
                let gid_remove = gid.clone();
                let member_remove = member.clone();
                row = row.child(controls::action_button(
                    theme,
                    format!("catalog-group-remove-{gid}-{member}"),
                    "移出",
                    ButtonVariant::Ghost,
                    false,
                    aria_remove,
                    cx,
                    move |this, _cx| {
                        if is_mcp {
                            this.toggle_mcp_group_member(&gid_remove, &member_remove);
                        } else {
                            this.remove_member_from_group(&gid_remove, &member_remove);
                        }
                    },
                ));
                members_block = members_block.child(row);
            }
            card = card.child(members_block);
            if is_mcp {
                // 勾选全部 MCP 服务器
                let mut pick = div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .pt(theme.spacing.xs)
                    .border_t_1()
                    .border_color(c.border);
                pick = pick.child(field_label(theme, "包含服务器（勾选切换成员）"));
                let mcp_items: Vec<CatalogItem> = self
                    .snapshot
                    .items
                    .iter()
                    .filter(|item| item.kind == CapabilityKind::Mcp)
                    .cloned()
                    .collect();
                for item in mcp_items {
                    let checked = group.members.contains(&item.id);
                    let gid_toggle = gid.clone();
                    let cap = item.id.clone();
                    let label = format!("{} · {}", item.name, scope_label(&item.scope));
                    pick = pick.child(controls::keyboard_action(
                        div()
                            .id(format!("catalog-mcp-group-pick-{gid}-{}", item.id))
                            .flex()
                            .items_center()
                            .gap(theme.spacing.sm)
                            .px(theme.spacing.sm)
                            .py(px(3.0))
                            .rounded(theme.radii.sm)
                            .cursor_pointer()
                            .hover(move |s| s.bg(c.hover))
                            .focus_visible(move |s| s.border_color(c.focus_ring))
                            .child(controls::checkbox(
                                theme,
                                format!("catalog-mcp-group-check-{gid}-{}", item.id),
                                checked,
                                false,
                                false,
                                format!("分组 {} 包含服务器 {}", name, item.name),
                                cx,
                                move |this, _cx| this.toggle_mcp_group_member(&gid_toggle, &cap),
                            ))
                            .child(
                                div()
                                    .text_size(theme.typography.xs)
                                    .text_color(c.text_primary)
                                    .truncate()
                                    .child(label.clone()),
                            ),
                        format!("切换服务器 {label}"),
                        false,
                        cx,
                        move |_this, _cx| {},
                    ));
                }
                card = card.child(pick);
            } else {
                // 从当前工作区可见技能添加
                let add_open = mgr.add_open.as_deref() == Some(gid.as_str());
                let gid_toggle = gid.clone();
                card = card.child(controls::action_button(
                    theme,
                    format!("catalog-group-add-toggle-{gid}"),
                    if add_open { "收起" } else { "添加技能" },
                    ButtonVariant::Secondary,
                    false,
                    "从当前工作区添加技能",
                    cx,
                    move |this, _cx| this.toggle_group_add_panel(&gid_toggle),
                ));
                if add_open {
                    let mut pick = div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .pt(theme.spacing.xs)
                        .border_t_1()
                        .border_color(c.border);
                    pick = pick.child(field_label(
                        theme,
                        &format!("可从当前工作区「{}」添加", self.current_workspace_name().unwrap_or("全局")),
                    ));
                    let candidates: Vec<CatalogItem> = self
                        .filtered_items()
                        .into_iter()
                        .filter(|item| {
                            item.kind == CapabilityKind::Skill && !group.members.contains(&item.id)
                        })
                        .cloned()
                        .collect();
                    if candidates.is_empty() {
                        pick = pick.child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_muted)
                                .child("当前工作区暂无可添加的可见技能"),
                        );
                    }
                    for item in candidates {
                        let gid_add = gid.clone();
                        let cap = item.id.clone();
                        let label = item.name.clone();
                        pick = pick.child(controls::keyboard_action(
                            div()
                                .id(format!("catalog-group-add-item-{gid}-{}", item.id))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(theme.spacing.sm)
                                .px(theme.spacing.sm)
                                .py(px(3.0))
                                .rounded(theme.radii.sm)
                                .cursor_pointer()
                                .hover(move |s| s.bg(c.hover))
                                .focus_visible(move |s| s.border_color(c.focus_ring))
                                .child(
                                    div()
                                        .text_size(theme.typography.xs)
                                        .text_color(c.text_primary)
                                        .truncate()
                                        .child(label.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(theme.typography.micro)
                                        .text_color(c.accent)
                                        .child("添加"),
                                ),
                            format!("添加技能 {label} 到分组"),
                            false,
                            cx,
                            move |this, _cx| this.add_member_to_group(&gid_add, &cap),
                        ));
                    }
                    card = card.child(pick);
                }
            }
            content = content.child(card);
        }
        content
    }

    fn render_migrate(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let mut content = div().flex().flex_col().gap(theme.spacing.md).w_full();
        content = content.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.md)
                .child(
                    div()
                        .text_size(theme.typography.xl)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child(if self.migrate_ids.len() > 1 {
                            "批量迁移技能"
                        } else {
                            "移动 / 复制技能"
                        }),
                )
                .child(controls::action_button(
                    theme,
                    "catalog-migrate-back",
                    "返回",
                    ButtonVariant::Ghost,
                    false,
                    "返回技能浏览",
                    cx,
                    |this, _cx| this.close_right_mode(),
                )),
        );
        content = content.child(
            div()
                .text_size(theme.typography.xs)
                .text_color(c.text_muted)
                .child("仅可写来源（应用技能库 / 受信工作区技能）可迁移；外部只读来源会被拒绝。"),
        );
        let source_label =
            self.migrate_source.as_ref().map(scope_label).unwrap_or_else(|| "未知".to_string());
        content =
            content.child(
                div().flex().flex_col().gap(theme.spacing.xs).child(field_label(theme, "源作用域")).child(
                    div().text_size(theme.typography.sm).text_color(c.text_primary).child(source_label),
                ),
            );
        // 选中技能
        let mut selected_block = div().flex().flex_col().gap(px(2.0));
        selected_block =
            selected_block.child(field_label(theme, &format!("待迁移技能（{} 项）", self.migrate_ids.len())));
        for id in &self.migrate_ids {
            let name = self
                .snapshot
                .item(id)
                .map(|item| item.name.clone())
                .or_else(|| self.item_by_id(id).map(|item| item.name.clone()))
                .unwrap_or_else(|| id.clone());
            selected_block = selected_block.child(
                div()
                    .px(theme.spacing.sm)
                    .py(px(3.0))
                    .rounded(theme.radii.sm)
                    .bg(c.surface_muted)
                    .text_size(theme.typography.xs)
                    .text_color(c.text_primary)
                    .child(name),
            );
        }
        content = content.child(selected_block);
        // 目标作用域多选
        content = content.child(field_label(theme, "目标作用域（可多选；移动模式仅支持一个目标）"));
        let mut targets = div().flex().items_center().gap(px(4.0)).flex_wrap();
        let global_selected = self.migrate_targets.contains(&Scope::Global);
        let global_disabled = self.migrate_source == Some(Scope::Global);
        targets = targets.child(self.render_migrate_target_chip(
            theme,
            cx,
            "catalog-migrate-target-global",
            "全局",
            global_selected,
            global_disabled,
            Scope::Global,
        ));
        for workspace in &self.workspaces {
            let scope = Scope::Workspace(workspace.id.clone());
            let selected = self.migrate_targets.contains(&scope);
            let disabled = self.migrate_source == Some(scope.clone()) || !workspace.trusted;
            let label = if !workspace.trusted {
                format!("{}（未信任）", workspace.name)
            } else {
                workspace.name.clone()
            };
            targets = targets.child(self.render_migrate_target_chip(
                theme,
                cx,
                &format!("catalog-migrate-target-{}", workspace.id),
                &label,
                selected,
                disabled,
                scope,
            ));
        }
        content = content.child(targets);
        // 方式
        let mut mode_row = div().flex().items_center().gap(theme.spacing.sm);
        mode_row = mode_row.child(field_label(theme, "方式"));
        for (is_move, label) in [(false, "复制（保留原技能）"), (true, "移动（删除原技能）")]
        {
            let active = self.migrate_move == is_move;
            mode_row = mode_row.child(controls::action_button(
                theme,
                format!("catalog-migrate-mode-{is_move}"),
                label,
                if active { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                false,
                format!("迁移方式 {label}"),
                cx,
                move |this, _cx| this.set_migrate_move(is_move),
            ));
        }
        content = content.child(mode_row);
        content = content.child(controls::action_button(
            theme,
            "catalog-migrate-submit",
            "开始迁移",
            ButtonVariant::Primary,
            false,
            "开始迁移",
            cx,
            |this, _cx| this.submit_migration(),
        ));
        if !self.migration_results.is_empty() {
            let ok = self.migration_results.iter().filter(|item| item.ok).count();
            let failed = self.migration_results.len() - ok;
            let mut results = div()
                .flex()
                .flex_col()
                .gap(theme.spacing.xs)
                .p(theme.spacing.md)
                .rounded(theme.radii.lg)
                .border_1()
                .border_color(c.border)
                .bg(c.surface_muted)
                .child(
                    div()
                        .text_size(theme.typography.sm)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text_primary)
                        .child(format!("迁移完成：成功 {ok}，失败 {failed}")),
                );
            for outcome in &self.migration_results {
                let line = if outcome.ok {
                    format!("✓ {} → {}", outcome.skill_name, scope_label(&outcome.target_scope))
                } else {
                    format!(
                        "✗ {} → {}：{}",
                        outcome.skill_name,
                        scope_label(&outcome.target_scope),
                        outcome.error.clone().unwrap_or_else(|| "未知错误".to_string())
                    )
                };
                results = results.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(if outcome.ok { c.text_secondary } else { c.danger })
                        .child(line),
                );
            }
            content = content.child(results);
        }
        content
    }

    #[allow(clippy::too_many_arguments)]
    fn render_migrate_target_chip(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
        id: &str,
        label: &str,
        selected: bool,
        disabled: bool,
        scope: Scope,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let base = div()
            .id(id.to_string())
            .flex()
            .items_center()
            .gap(px(4.0))
            .h(px(26.0))
            .px(theme.spacing.sm)
            .rounded(theme.radii.pill)
            .border_1()
            .border_color(if selected { c.accent } else { c.border })
            .bg(if selected { c.accent_soft } else { c.surface })
            .text_size(theme.typography.micro)
            .text_color(if disabled {
                c.text_muted
            } else if selected {
                c.accent
            } else {
                c.text_secondary
            })
            .when(!disabled, move |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(c.hover))
                    .focus_visible(move |s| s.border_color(c.focus_ring))
            })
            .when(selected, |el| el.child(icons::icon(Icon::Check).text_color(c.accent)))
            .child(label.to_string());
        controls::keyboard_action(base, format!("目标作用域 {label}"), disabled, cx, move |this, _cx| {
            this.toggle_migrate_target(scope.clone());
        })
        .aria_selected(selected)
    }

    // ------------------------------------------------------------------
    // MCP 左栏
    // ------------------------------------------------------------------

    fn render_mcp_left(&self, theme: &Theme, cx: &mut Context<Self>, fill: bool) -> Stateful<Div> {
        let c = theme.colors;
        let mut col = div()
            .id("catalog-mcp-left")
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .flex_none()
            .when(fill, |el| el.w_full())
            .when(!fill, |el| el.w(px(304.0)))
            .when(!self.embedded, |el| el.h_full().min_h(px(0.0)))
            .when(self.embedded, |el| el.max_h(px(520.0)))
            .overflow_y_scroll()
            .px(theme.spacing.md)
            .py(theme.spacing.md)
            .bg(c.surface);
        let mut toolbar = div().flex().items_center().gap(px(4.0)).flex_wrap();
        toolbar = toolbar
            .child(controls::action_button_with_icon(
                theme,
                "catalog-mcp-add",
                "添加服务器",
                Icon::Plus,
                ButtonVariant::Secondary,
                false,
                "添加 MCP 服务器",
                cx,
                |this, _cx| this.open_mcp_create(),
            ))
            .child(controls::action_button_with_icon(
                theme,
                "catalog-mcp-refresh",
                "刷新",
                Icon::RefreshCw,
                ButtonVariant::Ghost,
                false,
                "刷新 MCP 列表",
                cx,
                |this, _cx| this.refresh(),
            ));
        col = col.child(toolbar);
        col = col.child(self.render_input(
            theme,
            cx,
            "catalog-mcp-search".to_string(),
            EditTarget::McpSearch,
            &self.mcp_search,
            "搜索名称、传输、地址、命令或工具…",
        ));
        let mut chip_row = div().flex().items_center().gap(px(4.0)).flex_wrap().w_full();
        chip_row = chip_row.child(self.render_group_chips(theme, cx, CapabilityKind::Mcp));
        chip_row = chip_row.child(controls::action_button(
            theme,
            "catalog-mcp-groups",
            "分组",
            if self.mcp_mode == McpRightMode::Groups { ButtonVariant::Primary } else { ButtonVariant::Ghost },
            false,
            "MCP 分组管理",
            cx,
            |this, _cx| this.open_mcp_groups(),
        ));
        col = col.child(chip_row);
        if self.loading {
            col = col.child(self.render_list_state(
                theme,
                Icon::LoaderCircle,
                "正在加载 MCP 服务器…",
                "完成后会自动更新这里。",
            ));
        } else {
            let items: Vec<CatalogItem> = self.filtered_items().into_iter().cloned().collect();
            if items.is_empty() {
                let (title, hint) = if !self.mcp_search.trim().is_empty() {
                    ("没有匹配的 MCP 服务器", "尝试更换关键词。")
                } else {
                    ("还没有配置 MCP 服务器", "点击「添加服务器」连接本地命令行或远程 HTTP 工具服务器。")
                };
                col = col.child(self.render_list_state(theme, Icon::Plug, title, hint));
            } else {
                let mut list = div().id("catalog-mcp-list").flex().flex_col().gap(px(2.0)).w_full();
                for item in &items {
                    list = list.child(self.render_mcp_row(theme, cx, item));
                }
                col = col.child(list);
            }
        }
        col
    }

    fn render_mcp_row(&self, theme: &Theme, cx: &mut Context<Self>, item: &CatalogItem) -> Stateful<Div> {
        let c = theme.colors;
        let selected = self.selected_id.as_deref() == Some(item.id.as_str());
        let enabled = item.enabled();
        let Some(record) = &item.mcp else {
            return div().id(format!("catalog-mcp-row-empty-{}", item.id));
        };
        let (dot, status_text) = match record.status.state {
            McpConnectionState::Connected => (c.accent, format!("{} 个工具", record.status.tool_count)),
            McpConnectionState::Failed => (c.danger, "连接失败".to_string()),
            McpConnectionState::Disconnected => {
                (c.border_strong, format!("{} 个工具", record.status.tool_count))
            }
        };
        let mut row = div()
            .id(format!("catalog-mcp-row-{}", item.id))
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .w_full()
            .px(theme.spacing.xs)
            .py(theme.spacing.xs)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(if selected { c.border_strong } else { transparent() })
            .when(selected, move |el| el.bg(c.selected))
            .when(!selected, move |el| el.hover(move |s| s.bg(c.hover)))
            .child(div().w(px(8.0)).h(px(8.0)).flex_none().rounded(theme.radii.pill).bg(dot));
        let select_id = item.id.clone();
        let content = div()
            .id(format!("catalog-mcp-open-{}", item.id))
            .flex()
            .flex_col()
            .gap(px(1.0))
            .flex_1()
            .min_w(px(0.0))
            .cursor_pointer()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .truncate()
                            .child(item.name.clone()),
                    )
                    .child(components::badge(theme, transport_short(&record.draft), BadgeTone::Outline))
                    .child(components::badge(
                        theme,
                        match &item.scope {
                            Scope::Global => "全局".to_string(),
                            Scope::Workspace(_) => "工作区".to_string(),
                        },
                        BadgeTone::Neutral,
                    )),
            )
            .child(
                div()
                    .text_size(theme.typography.micro)
                    .text_color(c.text_muted)
                    .truncate()
                    .child(status_text),
            );
        row = row.child(
            controls::keyboard_action(
                content,
                format!("打开 MCP 服务器 {}", item.name),
                false,
                cx,
                move |this, _cx| {
                    this.select(&select_id);
                },
            )
            .aria_selected(selected),
        );
        let toggle_id = item.id.clone();
        row = row.child(controls::keyboard_action(
            div()
                .id(format!("catalog-mcp-switch-{}", item.id))
                .flex()
                .flex_none()
                .items_center()
                .p(px(2.0))
                .rounded(theme.radii.sm)
                .cursor_pointer()
                .hover(move |s| s.bg(c.hover))
                .focus_visible(move |s| s.border_color(c.focus_ring))
                .child(components::switch(theme, enabled)),
            format!("{}服务器 {}", if enabled { "停用" } else { "启用" }, item.name),
            false,
            cx,
            move |this, _cx| this.toggle_mcp_enabled(&toggle_id),
        ));
        row
    }

    // ------------------------------------------------------------------
    // MCP 右栏
    // ------------------------------------------------------------------

    fn render_mcp_right(&self, theme: &Theme, cx: &mut Context<Self>, compact: bool) -> Stateful<Div> {
        let mut scroll =
            div().id("catalog-mcp-right").flex().flex_col().flex_1().min_w(px(0.0)).overflow_y_scroll();
        if !self.embedded {
            scroll = scroll.h_full().min_h(px(0.0));
        } else {
            scroll = scroll.max_h(px(520.0));
        }
        if compact {
            scroll = scroll.child(self.render_back_to_list(theme, cx));
        }
        let inner = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.md)
            .w_full()
            .max_w(px(760.0))
            .px(theme.spacing.lg)
            .py(theme.spacing.lg);
        let content = match self.mcp_mode {
            McpRightMode::Groups => self.render_group_manager(theme, cx, CapabilityKind::Mcp),
            McpRightMode::Create => self.render_mcp_wizard(theme, cx),
            McpRightMode::Inspect => match self.selected_item().cloned() {
                Some(item) if item.kind == CapabilityKind::Mcp => self.render_mcp_detail(theme, cx, &item),
                _ => self.render_right_empty(
                    theme,
                    cx,
                    Icon::Plug,
                    "从左侧选择一台服务器",
                    "点击左侧任意服务器即可管理连接配置、工具权限与源配置，或直接添加新服务器。",
                    Some(("添加服务器", "catalog-empty-add-mcp")),
                ),
            },
        };
        scroll.child(inner.child(content))
    }

    fn render_mcp_wizard(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let mut content = div().flex().flex_col().gap(theme.spacing.md).w_full();
        content = content.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.md)
                .child(
                    div()
                        .text_size(theme.typography.xl)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child("新建 MCP 服务器"),
                )
                .child(controls::action_button(
                    theme,
                    "catalog-mcp-create-back",
                    "返回列表",
                    ButtonVariant::Ghost,
                    false,
                    "返回服务器列表",
                    cx,
                    |this, _cx| this.close_mcp_create(),
                )),
        );
        let active = match self.mcp_create_input {
            McpCreateInput::Form => "form",
            McpCreateInput::Json => "json",
        };
        content = content.child(controls::segmented_tabs(
            theme,
            "catalog-mcp-create-mode",
            &[("form", "向导配置"), ("json", "粘贴 JSON 导入")],
            active,
            cx,
            |this: &mut Self, id, _cx| {
                this.set_mcp_create_input(if id == "form" {
                    McpCreateInput::Form
                } else {
                    McpCreateInput::Json
                });
            },
        ));
        if self.mcp_create_input == McpCreateInput::Json {
            content = content.child(
                div()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child("直接粘贴标准 MCP 配置 JSON（支持 Claude Desktop / Cursor 的 mcpServers 格式、servers 格式或单台服务器对象），自动解析并填充到向导表单。"),
            );
            content = content.child(self.render_input(
                theme,
                cx,
                "catalog-mcp-json-input".to_string(),
                EditTarget::McpJsonInput,
                &self.mcp_json_input,
                "{\"mcpServers\":{\"github\":{\"command\":\"npx\",\"args\":[\"-y\",\"@modelcontextprotocol/server-github\"]}}}",
            ));
            content = content.child(controls::action_button(
                theme,
                "catalog-mcp-json-parse",
                "解析并填充表单",
                ButtonVariant::Primary,
                false,
                "解析 JSON 并填充向导",
                cx,
                |this, _cx| this.parse_mcp_json_input(),
            ));
            if let Some(error) = &self.mcp_json_error {
                content = content.child(controls::info_notice(theme, NoticeTone::Danger, error.clone()));
            }
            if !self.mcp_json_candidates.is_empty() {
                let mut picker = div().flex().flex_col().gap(theme.spacing.xs);
                picker = picker.child(field_label(theme, "检测到多台服务器，选择要导入的一项："));
                for (index, (raw_name, draft)) in self.mcp_json_candidates.iter().enumerate() {
                    let name = if raw_name.trim().is_empty() { draft.name.clone() } else { raw_name.clone() };
                    picker = picker.child(controls::action_button(
                        theme,
                        format!("catalog-mcp-json-pick-{index}"),
                        format!("导入「{name}」"),
                        ButtonVariant::Secondary,
                        false,
                        format!("选择导入 {name}"),
                        cx,
                        move |this, _cx| this.pick_mcp_json_candidate(index),
                    ));
                }
                content = content.child(picker);
            }
        } else {
            content = content.child(self.render_mcp_form(theme, cx, true));
        }
        content
    }

    fn render_mcp_detail(&self, theme: &Theme, cx: &mut Context<Self>, item: &CatalogItem) -> Div {
        let c = theme.colors;
        let Some(record) = &item.mcp else {
            return div();
        };
        let enabled = item.enabled();
        let mut content = div().flex().flex_col().gap(theme.spacing.md).w_full();
        // hero
        let mut hero = div().flex().items_start().justify_between().gap(theme.spacing.md).child(
            div()
                .flex()
                .flex_col()
                .gap(theme.spacing.xs)
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .text_size(theme.typography.xl)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child(item.name.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.xs)
                        .flex_wrap()
                        .child(components::badge(theme, transport_short(&record.draft), BadgeTone::Outline))
                        .child(components::badge(
                            theme,
                            match &item.scope {
                                Scope::Global => "全局".to_string(),
                                Scope::Workspace(_) => "工作区".to_string(),
                            },
                            BadgeTone::Neutral,
                        ))
                        .child(status_badge(theme, record.status.state, record.status.tool_count)),
                ),
        );
        let toggle_id = item.id.clone();
        hero = hero.child(controls::keyboard_action(
            div()
                .id("catalog-mcp-detail-switch")
                .flex()
                .items_center()
                .p(px(2.0))
                .rounded(theme.radii.sm)
                .cursor_pointer()
                .hover(move |s| s.bg(c.hover))
                .focus_visible(move |s| s.border_color(c.focus_ring))
                .child(components::switch(theme, enabled)),
            format!("{}服务器 {}", if enabled { "停用" } else { "启用" }, item.name),
            false,
            cx,
            move |this, _cx| this.toggle_mcp_enabled(&toggle_id),
        ));
        content = content.child(hero);
        let test_id = item.id.clone();
        let restart_id = item.id.clone();
        content = content.child(
            div()
                .flex()
                .items_center()
                .gap(theme.spacing.xs)
                .flex_wrap()
                .child(controls::action_button(
                    theme,
                    "catalog-mcp-test",
                    "测试连接",
                    ButtonVariant::Secondary,
                    false,
                    "测试连接",
                    cx,
                    move |this, _cx| this.test_connection(&test_id),
                ))
                .child(controls::action_button(
                    theme,
                    "catalog-mcp-restart",
                    "重启",
                    ButtonVariant::Secondary,
                    false,
                    "重启服务器",
                    cx,
                    move |this, _cx| this.restart_server(&restart_id),
                )),
        );
        if let Some(error) = &record.status.last_error {
            content = content.child(controls::info_notice(theme, NoticeTone::Danger, error.clone()));
        }
        let active = match self.mcp_tab {
            McpDetailTab::Configure => "config",
            McpDetailTab::Tools => "tools",
            McpDetailTab::Source => "source",
        };
        content = content.child(controls::segmented_tabs(
            theme,
            "catalog-mcp-detail-tabs",
            &[("config", "配置"), ("tools", "工具权限"), ("source", "源配置")],
            active,
            cx,
            |this: &mut Self, id, _cx| {
                this.set_mcp_detail_tab(match id {
                    "tools" => McpDetailTab::Tools,
                    "source" => McpDetailTab::Source,
                    _ => McpDetailTab::Configure,
                });
            },
        ));
        match self.mcp_tab {
            McpDetailTab::Configure => {
                content = content.child(self.render_mcp_form(theme, cx, false));
                let mut footer = div().flex().items_center().gap(theme.spacing.xs).flex_wrap();
                if self.mcp_editor_dirty() {
                    footer = footer.child(components::badge(theme, "有未保存的更改", BadgeTone::Accent));
                }
                footer = footer
                    .child(controls::action_button(
                        theme,
                        "catalog-mcp-save",
                        "保存更改",
                        ButtonVariant::Primary,
                        false,
                        "保存 MCP 配置",
                        cx,
                        |this, _cx| this.save_mcp_editor(),
                    ))
                    .child(controls::action_button(
                        theme,
                        "catalog-mcp-revert",
                        "还原",
                        ButtonVariant::Secondary,
                        false,
                        "还原未保存的更改",
                        cx,
                        |this, _cx| this.revert_mcp_editor(),
                    ));
                if self.confirm_delete_mcp {
                    footer = footer
                        .child(controls::action_button(
                            theme,
                            "catalog-mcp-delete-confirm",
                            "确认删除？",
                            ButtonVariant::Danger,
                            false,
                            "确认删除服务器",
                            cx,
                            |this, _cx| this.confirm_delete_mcp(),
                        ))
                        .child(controls::action_button(
                            theme,
                            "catalog-mcp-delete-cancel",
                            "取消",
                            ButtonVariant::Ghost,
                            false,
                            "取消删除服务器",
                            cx,
                            |this, _cx| this.cancel_delete_mcp(),
                        ));
                } else {
                    footer = footer.child(controls::action_button(
                        theme,
                        "catalog-mcp-delete",
                        "删除服务器",
                        ButtonVariant::Danger,
                        false,
                        "删除服务器（两步确认）",
                        cx,
                        |this, _cx| this.request_delete_mcp(),
                    ));
                }
                content = content.child(footer);
            }
            McpDetailTab::Tools => content = content.child(self.render_tool_permissions(theme, cx)),
            McpDetailTab::Source => {
                let mut map = serde_json::Map::new();
                map.insert(record.draft.name.clone(), record.draft.to_pi_json());
                let json = serde_json::json!({ "mcpServers": map });
                let pretty = serde_json::to_string_pretty(&json).unwrap_or_default();
                let copy_text = pretty.clone();
                content = content.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme.spacing.xs)
                        .child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_muted)
                                .child("数据实际存储在 Just SQLite；以下为只读的标准 mcpServers JSON（不是 YAML，也不可直接编辑）。"),
                        )
                        .child(controls::action_button(
                            theme,
                            "catalog-mcp-source-copy",
                            "复制 JSON",
                            ButtonVariant::Secondary,
                            false,
                            "复制标准 mcpServers JSON",
                            cx,
                            move |this, cx| this.copy_to_clipboard(copy_text.clone(), cx),
                        ))
                        .child(
                            div()
                                .id("catalog-mcp-source-json")
                                .w_full()
                                .max_h(px(420.0))
                                .overflow_y_scroll()
                                .p(theme.spacing.md)
                                .rounded(theme.radii.md)
                                .border_1()
                                .border_color(c.border)
                                .bg(c.surface_muted)
                                .text_size(theme.typography.xs)
                                .font(fonts::mono_font())
                                .text_color(c.text_secondary)
                                .child(pretty),
                        ),
                );
            }
        }
        content
    }

    fn render_mcp_form(&self, theme: &Theme, cx: &mut Context<Self>, is_create: bool) -> Div {
        let c = theme.colors;
        let Some(editor) = &self.mcp_editor else {
            return div();
        };
        let mut form = div().flex().flex_col().gap(theme.spacing.md).w_full();
        form = form.child(self.render_field_block(
            theme,
            cx,
            "服务器名称（只能包含字母、数字、下划线和连字符）",
            "catalog-mcp-name",
            EditTarget::McpName,
            &editor.name,
            "例如 github、figma、local-fs",
        ));
        form = form.child(self.render_field_block(
            theme,
            cx,
            "说明（可选）",
            "catalog-mcp-description",
            EditTarget::McpDescription,
            &editor.description,
            "给模型和用户看的说明",
        ));
        let mut transport_row = div().flex().items_center().gap(theme.spacing.xs).flex_wrap();
        transport_row = transport_row.child(field_label(theme, "传输方式"));
        for (is_http, label, id) in [
            (false, "本地命令（STDIO）", "catalog-mcp-transport-stdio"),
            (true, "远程 HTTP", "catalog-mcp-transport-http"),
        ] {
            let active = editor.is_http == is_http;
            transport_row = transport_row.child(controls::action_button(
                theme,
                id,
                label,
                if active { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                false,
                format!("传输方式 {label}"),
                cx,
                move |this, _cx| this.set_mcp_editor_transport(is_http),
            ));
        }
        form = form.child(transport_row);
        if editor.is_http {
            form = form.child(self.render_field_block(
                theme,
                cx,
                "服务器地址（URL）",
                "catalog-mcp-url",
                EditTarget::McpUrl,
                &editor.url,
                "https://mcp.example.com/mcp",
            ));
            form = form
                .child(field_label(theme, "请求头（敏感值只允许 $VAR / ${VAR} 引用；编辑时留空保持旧值）"));
            for (index, row) in editor.header_rows.iter().enumerate() {
                let placeholder = if row.saved_hidden() {
                    "已保存（留空保持旧值）".to_string()
                } else if row.sensitive() {
                    "只允许 $VAR 或 ${VAR}".to_string()
                } else {
                    "值".to_string()
                };
                let mut line = div().flex().items_center().gap(theme.spacing.xs);
                line = line
                    .child(div().w(px(140.0)).flex_none().child(self.render_input(
                        theme,
                        cx,
                        format!("catalog-mcp-header-key-{index}"),
                        EditTarget::McpHeaderKey(index),
                        &row.key,
                        "Header 名称",
                    )))
                    .child(div().flex_1().min_w(px(0.0)).child(self.render_input(
                        theme,
                        cx,
                        format!("catalog-mcp-header-value-{index}"),
                        EditTarget::McpHeaderValue(index),
                        &row.value,
                        &placeholder,
                    )))
                    .child(controls::action_button(
                        theme,
                        format!("catalog-mcp-header-remove-{index}"),
                        "删除",
                        ButtonVariant::Ghost,
                        false,
                        "删除请求头",
                        cx,
                        move |this, _cx| this.remove_mcp_header_row(index),
                    ));
                form = form.child(line);
            }
            form = form.child(controls::action_button(
                theme,
                "catalog-mcp-header-add",
                "+ 添加请求头",
                ButtonVariant::Secondary,
                false,
                "添加请求头",
                cx,
                |this, _cx| this.add_mcp_header_row(),
            ));
            form = form.child(self.render_field_block(
                theme,
                cx,
                "授权配置（可选；OAuth JSON，客户端密钥必须写成 ${VAR} 纯引用）",
                "catalog-mcp-oauth",
                EditTarget::McpOAuth,
                &editor.oauth,
                "{\"clientId\":\"just-agent\",\"clientSecret\":\"${OAUTH_SECRET}\"}",
            ));
            form = form.child(self.render_field_block(
                theme,
                cx,
                "认证方式（可选；pi 内置凭据提供商名称，与 OAuth 互斥）",
                "catalog-mcp-auth-provider",
                EditTarget::McpAuthProvider,
                &editor.auth_provider,
                "留空表示不使用内置凭据",
            ));
        } else {
            form = form.child(self.render_field_block(
                theme,
                cx,
                "启动命令（可执行文件名或完整路径，不是整段终端命令）",
                "catalog-mcp-command",
                EditTarget::McpCommand,
                &editor.command,
                "npx",
            ));
            form = form.child(field_label(theme, "命令参数（逐项）"));
            for (index, arg) in editor.args.iter().enumerate() {
                let mut line = div().flex().items_center().gap(theme.spacing.xs);
                line = line
                    .child(div().flex_1().min_w(px(0.0)).child(self.render_input(
                        theme,
                        cx,
                        format!("catalog-mcp-arg-{index}"),
                        EditTarget::McpArg(index),
                        arg,
                        "单个参数，例如 -y 或 @scope/server",
                    )))
                    .child(controls::action_button(
                        theme,
                        format!("catalog-mcp-arg-remove-{index}"),
                        "删除",
                        ButtonVariant::Ghost,
                        false,
                        "删除参数",
                        cx,
                        move |this, _cx| this.remove_mcp_arg(index),
                    ));
                form = form.child(line);
            }
            form = form.child(controls::action_button(
                theme,
                "catalog-mcp-arg-add",
                "+ 添加参数",
                ButtonVariant::Secondary,
                false,
                "添加参数",
                cx,
                |this, _cx| this.add_mcp_arg(),
            ));
            form = form.child(self.render_field_block(
                theme,
                cx,
                "工作目录（可选）",
                "catalog-mcp-cwd",
                EditTarget::McpCwd,
                &editor.cwd,
                "留空默认当前工作目录",
            ));
            form = form
                .child(field_label(theme, "环境变量（敏感值只允许 $VAR / ${VAR} 引用；编辑时留空保持旧值）"));
            for (index, row) in editor.env_rows.iter().enumerate() {
                let placeholder = if row.saved_hidden() {
                    "已保存（留空保持旧值）".to_string()
                } else if row.sensitive() {
                    "只允许 $VAR 或 ${VAR}".to_string()
                } else {
                    "值".to_string()
                };
                let mut line = div().flex().items_center().gap(theme.spacing.xs);
                line = line
                    .child(div().w(px(140.0)).flex_none().child(self.render_input(
                        theme,
                        cx,
                        format!("catalog-mcp-env-key-{index}"),
                        EditTarget::McpEnvKey(index),
                        &row.key,
                        "变量名，如 GITHUB_TOKEN",
                    )))
                    .child(div().flex_1().min_w(px(0.0)).child(self.render_input(
                        theme,
                        cx,
                        format!("catalog-mcp-env-value-{index}"),
                        EditTarget::McpEnvValue(index),
                        &row.value,
                        &placeholder,
                    )))
                    .child(controls::action_button(
                        theme,
                        format!("catalog-mcp-env-remove-{index}"),
                        "删除",
                        ButtonVariant::Ghost,
                        false,
                        "删除环境变量",
                        cx,
                        move |this, _cx| this.remove_mcp_env_row(index),
                    ));
                form = form.child(line);
            }
            form = form.child(controls::action_button(
                theme,
                "catalog-mcp-env-add",
                "+ 添加环境变量",
                ButtonVariant::Secondary,
                false,
                "添加环境变量",
                cx,
                |this, _cx| this.add_mcp_env_row(),
            ));
        }
        if is_create {
            form = form.child(field_label(theme, "添加到："));
            let global_active = self.mcp_create_scope == Scope::Global;
            let mut scope_row = div().flex().items_center().gap(px(4.0)).flex_wrap();
            let base = div()
                .id("catalog-mcp-scope-global")
                .flex()
                .items_center()
                .h(px(26.0))
                .px(theme.spacing.sm)
                .rounded(theme.radii.pill)
                .border_1()
                .border_color(if global_active { c.accent } else { c.border })
                .bg(if global_active { c.accent_soft } else { c.surface })
                .text_size(theme.typography.micro)
                .text_color(if global_active { c.accent } else { c.text_secondary })
                .cursor_pointer()
                .hover(move |s| s.bg(c.hover))
                .focus_visible(move |s| s.border_color(c.focus_ring))
                .child("全局");
            scope_row = scope_row.child(
                controls::keyboard_action(base, "添加到全局", false, cx, |this, _cx| {
                    this.set_mcp_create_scope(Scope::Global);
                })
                .aria_selected(global_active),
            );
            for workspace in &self.workspaces {
                let scope = Scope::Workspace(workspace.id.clone());
                let active = self.mcp_create_scope == scope;
                let disabled = !workspace.trusted;
                let label = if disabled {
                    format!("{}（未信任）", workspace.name)
                } else {
                    workspace.name.clone()
                };
                let base = div()
                    .id(format!("catalog-mcp-scope-{}", workspace.id))
                    .flex()
                    .items_center()
                    .h(px(26.0))
                    .px(theme.spacing.sm)
                    .rounded(theme.radii.pill)
                    .border_1()
                    .border_color(if active { c.accent } else { c.border })
                    .bg(if active { c.accent_soft } else { c.surface })
                    .text_size(theme.typography.micro)
                    .text_color(if disabled {
                        c.text_muted
                    } else if active {
                        c.accent
                    } else {
                        c.text_secondary
                    })
                    .when(!disabled, move |el| {
                        el.cursor_pointer()
                            .hover(move |s| s.bg(c.hover))
                            .focus_visible(move |s| s.border_color(c.focus_ring))
                    })
                    .child(label.clone());
                let scope_click = scope.clone();
                scope_row = scope_row.child(
                    controls::keyboard_action(
                        base,
                        format!("添加到 {label}"),
                        disabled,
                        cx,
                        move |this, _cx| {
                            this.set_mcp_create_scope(scope_click.clone());
                        },
                    )
                    .aria_selected(active),
                );
            }
            form = form.child(scope_row);
            form = form.child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .flex_wrap()
                    .child(controls::action_button(
                        theme,
                        "catalog-mcp-test-draft",
                        "测试连接",
                        ButtonVariant::Secondary,
                        false,
                        "用当前草稿测试连接（不落库）",
                        cx,
                        |this, _cx| this.test_mcp_draft(),
                    ))
                    .child(controls::action_button(
                        theme,
                        "catalog-mcp-create-submit",
                        "创建服务器",
                        ButtonVariant::Primary,
                        false,
                        "创建 MCP 服务器",
                        cx,
                        |this, _cx| this.save_mcp_editor(),
                    ))
                    .child(controls::action_button(
                        theme,
                        "catalog-mcp-create-cancel",
                        "取消",
                        ButtonVariant::Ghost,
                        false,
                        "取消新增服务器",
                        cx,
                        |this, _cx| this.close_mcp_create(),
                    )),
            );
            if let Some(status) = &self.draft_test_status {
                let mut line = div().flex().items_center().gap(theme.spacing.xs).flex_wrap();
                line = line.child(status_badge(theme, status.state, status.tool_count));
                if let Some(error) = &status.last_error {
                    line = line.child(
                        div().text_size(theme.typography.xs).text_color(c.danger).child(error.clone()),
                    );
                }
                form = form.child(line);
            }
        }
        form
    }

    fn render_tool_permissions(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let mut content = div().flex().flex_col().gap(theme.spacing.md).w_full();
        content = content.child(
            div()
                .text_size(theme.typography.xs)
                .text_color(c.text_muted)
                .child("有效规则：工作区显式 > 全局显式 > 默认启用。被禁用的工具会从内核运行时绑定中剔除。"),
        );
        // 工作区层上下文选择
        let mut ws_row = div().flex().items_center().gap(px(4.0)).flex_wrap();
        ws_row = ws_row.child(field_label(theme, "工作区层作用于："));
        let none_active = self.tool_ws.is_none();
        let base = div()
            .id("catalog-tool-ws-none")
            .flex()
            .items_center()
            .h(px(24.0))
            .px(theme.spacing.sm)
            .rounded(theme.radii.pill)
            .border_1()
            .border_color(if none_active { c.accent } else { c.border })
            .bg(if none_active { c.accent_soft } else { c.surface })
            .text_size(theme.typography.micro)
            .text_color(if none_active { c.accent } else { c.text_secondary })
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover))
            .focus_visible(move |s| s.border_color(c.focus_ring))
            .child("不启用工作区层");
        ws_row = ws_row.child(
            controls::keyboard_action(base, "工作区层不启用", false, cx, |this, _cx| {
                this.set_tool_workspace(None);
            })
            .aria_selected(none_active),
        );
        for workspace in &self.workspaces {
            let active = self.tool_ws.as_deref() == Some(workspace.id.as_str());
            let id = workspace.id.clone();
            let base = div()
                .id(format!("catalog-tool-ws-{}", workspace.id))
                .flex()
                .items_center()
                .h(px(24.0))
                .px(theme.spacing.sm)
                .rounded(theme.radii.pill)
                .border_1()
                .border_color(if active { c.accent } else { c.border })
                .bg(if active { c.accent_soft } else { c.surface })
                .text_size(theme.typography.micro)
                .text_color(if active { c.accent } else { c.text_secondary })
                .cursor_pointer()
                .hover(move |s| s.bg(c.hover))
                .focus_visible(move |s| s.border_color(c.focus_ring))
                .child(workspace.name.clone());
            ws_row = ws_row.child(
                controls::keyboard_action(
                    base,
                    format!("工作区层 {}", workspace.name),
                    false,
                    cx,
                    move |this, _cx| {
                        this.set_tool_workspace(Some(id.clone()));
                    },
                )
                .aria_selected(active),
            );
        }
        content = content.child(ws_row);
        if self.tool_permissions.is_empty() {
            content = content.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.sm)
                    .p(theme.spacing.lg)
                    .rounded(theme.radii.lg)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface_muted)
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_primary)
                            .child("服务器尚未发现任何工具。"),
                    )
                    .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(
                        "请先测试连接；连接成功后会列出最近发现的工具并可为每个工具设置全局/工作区两层开关。",
                    )),
            );
        } else {
            for record in &self.tool_permissions {
                let name = record.tool_name.clone();
                let global_on = record.global_enabled();
                let ws_on = record.effective_enabled;
                let ws_disabled = self.tool_ws.is_none();
                let mut row = div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .p(theme.spacing.sm)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(theme.spacing.xs)
                                    .child(
                                        div()
                                            .text_size(theme.typography.sm)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c.text_primary)
                                            .child(record.tool_name.clone()),
                                    )
                                    .child(components::badge(
                                        theme,
                                        if record.effective_enabled {
                                            "生效：启用"
                                        } else {
                                            "生效：禁用"
                                        },
                                        if record.effective_enabled {
                                            BadgeTone::Accent
                                        } else {
                                            BadgeTone::Danger
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(theme.typography.micro)
                                    .text_color(c.text_muted)
                                    .truncate()
                                    .child(if record.description.trim().is_empty() {
                                        "（无描述）".to_string()
                                    } else {
                                        record.description.clone()
                                    }),
                            ),
                    );
                let name_global = name.clone();
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(div().text_size(theme.typography.micro).text_color(c.text_muted).child("全局"))
                        .child(controls::keyboard_action(
                            div()
                                .id(format!("catalog-tool-global-{}", record.tool_name))
                                .flex()
                                .p(px(2.0))
                                .rounded(theme.radii.sm)
                                .cursor_pointer()
                                .hover(move |s| s.bg(c.hover))
                                .focus_visible(move |s| s.border_color(c.focus_ring))
                                .child(components::switch(theme, global_on)),
                            format!(
                                "全局{}工具 {}",
                                if global_on { "停用" } else { "启用" },
                                record.tool_name
                            ),
                            false,
                            cx,
                            move |this, _cx| this.toggle_tool_global(&name_global),
                        )),
                );
                let name_ws = name.clone();
                let ws_switch = div()
                    .id(format!("catalog-tool-workspace-{}", record.tool_name))
                    .flex()
                    .p(px(2.0))
                    .rounded(theme.radii.sm)
                    .child(components::switch(theme, if ws_disabled { global_on } else { ws_on }));
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div().text_size(theme.typography.micro).text_color(c.text_muted).child("工作区"),
                        )
                        .child(if ws_disabled {
                            div().opacity(0.4).child(ws_switch)
                        } else {
                            div().child(controls::keyboard_action(
                                ws_switch,
                                format!(
                                    "工作区{}工具 {}",
                                    if ws_on { "停用" } else { "启用" },
                                    record.tool_name
                                ),
                                false,
                                cx,
                                move |this, _cx| this.toggle_tool_workspace(&name_ws),
                            ))
                        }),
                );
                let name_clear = name.clone();
                row = row.child(controls::action_button(
                    theme,
                    format!("catalog-tool-clear-{}", record.tool_name),
                    "默认",
                    ButtonVariant::Ghost,
                    false,
                    format!("清除 {} 的两层显式覆盖", record.tool_name),
                    cx,
                    move |this, _cx| this.clear_tool_overrides(&name_clear),
                ));
                content = content.child(row);
            }
        }
        content
    }

    // ------------------------------------------------------------------
    // 公共输入与字段
    // ------------------------------------------------------------------

    pub(crate) fn render_input(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
        id: String,
        target: EditTarget,
        value: &str,
        placeholder: &str,
    ) -> Stateful<Div> {
        let active = self.edit_target == target;
        let shown = if value.is_empty() {
            if active { format!("▏{placeholder}") } else { placeholder.to_string() }
        } else if active {
            format!("{value}▏")
        } else {
            value.to_string()
        };
        let c = theme.colors;
        let aria =
            if placeholder.trim().is_empty() { "文本输入".to_string() } else { placeholder.to_string() };
        let target_key = target.clone();
        let target_click = target.clone();
        div()
            .id(id)
            .flex()
            .items_center()
            .w_full()
            .min_h(theme.metrics.field)
            .px(theme.spacing.lg)
            .py(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(if active { c.focus_ring } else { c.border })
            .bg(c.input_background)
            .text_size(theme.typography.sm)
            .font(fonts::ui_font())
            .text_color(if value.is_empty() { c.text_muted } else { c.text_primary })
            .cursor_pointer()
            .tab_index(0)
            .role(Role::TextInput)
            .aria_label(aria)
            .hover(move |s| s.border_color(c.border_strong))
            .focus_visible(move |s| s.border_color(c.focus_ring))
            .child(shown)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _window, cx| {
                let key = event.keystroke.key.to_ascii_lowercase();
                if key == "tab" {
                    return;
                }
                if this.edit_target == target_key {
                    return;
                }
                let mods = &event.keystroke.modifiers;
                if mods.control && key == "v" {
                    this.begin_edit(target_key.clone());
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        this.push_edit_text(&text.replace(['\r', '\n'], " "));
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if mods.control || mods.alt || mods.platform {
                    return;
                }
                let key_char = event.keystroke.key_char.as_deref();
                if this.begin_edit_from_key(target_key.clone(), &key, key_char) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.begin_edit(target_click.clone());
                if let Some(handle) = this.focus_handle.clone() {
                    window.focus(&handle, cx);
                }
                cx.notify();
            }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_field_block(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
        label: &str,
        id: &'static str,
        target: EditTarget,
        value: &str,
        placeholder: &str,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(theme.spacing.xs)
            .child(field_label(theme, label))
            .child(self.render_input(theme, cx, id.to_string(), target, value, placeholder))
    }
}

impl Render for CatalogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_page(window, cx)
    }
}
