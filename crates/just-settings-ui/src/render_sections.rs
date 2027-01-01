//! JA-29 新分类页面渲染：配置子页、个性化、MCP 服务器、诚实空态、电脑操控、已归档对话、通知、技能与插件。

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, FontWeight, IntoElement, Stateful, div, px};
use just_ui::components::{self, BadgeTone, ButtonVariant};
use just_ui::controls;
use just_ui::icons::{self, Icon};
use just_ui::theme::Theme;

use crate::extension::{BUILTIN_SLOTS, SettingsSlotInfo};
use crate::render::{card, choice_button, divider, section_heading, switch_control, tag_button};
use crate::search::anchors;
use crate::state::SettingsPage;
use crate::types::{
    ArchivedConversationAction, ConfigSubpage, NOTIFICATION_VOLUME_STEP, NotificationEventKind,
    NotificationSound, NotificationTiming, RuntimeEnvironmentInfo, SettingsSection, UnavailableFeatureInfo,
    runtime_environment_info, unavailable_feature,
};

/// 个性化开关行：(锚点, 标题, 说明, 当前值, setter)。
type ToggleSpec = (
    &'static str,
    &'static str,
    &'static str,
    bool,
    fn(&mut SettingsPage, bool) -> just_contracts::ServiceResult<()>,
);

impl SettingsPage {
    /// 为扩展视图内部的搜索锚点提供稳定落点（1px 高，不改变布局）。
    fn anchor_markers(&self, anchors: &[&str]) -> Div {
        let mut col = div().flex().flex_col().w_full();
        for anchor in anchors {
            let mut marker = div()
                .id(format!("settings-anchor-marker-{anchor}"))
                .w_full()
                .h(px(1.0))
                .anchor_scroll(self.anchor_scroll(anchor));
            if let Some(probe) = self.active_anchor_probe(anchor) {
                marker = marker.child(probe);
            }
            col = col.child(marker);
        }
        col
    }

    fn section_highlight(&self, theme: &Theme, anchors: &[&str]) -> Option<AnyElement> {
        let highlighted = anchors.iter().any(|anchor| self.highlighted_anchor.as_deref() == Some(*anchor));
        if !highlighted {
            return None;
        }
        let anchor = self.highlighted_anchor.as_deref().unwrap_or("section");
        Some(self.highlight_layer(theme, anchor, theme.radii.lg))
    }

    /// 「Hooks 与扩展」分类：宿主注入的管理视图（Hooks / TS 扩展两个子页共用该视图）。
    pub(crate) fn render_hooks_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let anchors = [anchors::HOOKS_LIST, anchors::HOOKS_TRUST, anchors::EXTENSIONS_LIST];
        let highlight = self.section_highlight(theme, &anchors);
        let mut page = div()
            .relative()
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .w_full()
            .child(self.anchor_markers(&anchors));
        if let Some(layer) = highlight {
            page = page.child(layer);
        }
        page.child(self.render_section_slots(theme, SettingsSection::Hooks, cx))
    }

    /// 「环境」分类：宿主注入真实环境检测视图；未注入时保持诚实空态 + 只读运行信息。
    pub(crate) fn render_environment_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let has_extension = self
            .extensions
            .iter()
            .any(|extension| extension.effective_section() == SettingsSection::Environment);
        let anchors = [anchors::ENVIRONMENT_TOOLCHAIN, anchors::ENVIRONMENT_PWSH7_PATH];
        let highlight = self.section_highlight(theme, &anchors);
        let mut page = div()
            .relative()
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .w_full()
            .child(self.anchor_markers(&anchors));
        if let Some(layer) = highlight {
            page = page.child(layer);
        }
        if has_extension {
            page.child(self.render_section_slots(theme, SettingsSection::Environment, cx))
        } else {
            page.child(self.render_unavailable_section(theme, cx))
        }
    }

    /// 带滚动锚点、搜索高亮与选中探针的分类标题块。
    fn anchored_heading(&self, theme: &Theme, anchor: &str, title: &str, description: &str) -> Stateful<Div> {
        let highlighted = self.highlighted_anchor.as_deref() == Some(anchor);
        let scroll_anchor = self.anchor_scroll(anchor);
        let highlight = highlighted.then(|| self.highlight_layer(theme, anchor, theme.radii.md));
        div()
            .id(format!("settings-heading-{anchor}"))
            .relative()
            .w_full()
            .rounded(theme.radii.md)
            .when_some(self.active_anchor_probe(anchor), |block, probe| block.child(probe))
            .anchor_scroll(scroll_anchor)
            .when_some(highlight, |block, layer| block.child(layer))
            .child(section_heading(theme, title, description))
    }

    /// 「配置」分类：标签切换 + 现有模型/Agent 预设/权限/工作流子页（功能全部保留）。
    pub(crate) fn render_config_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let mut tabs = div()
            .id("settings-config-tabs")
            .debug_selector(|| "settings-config-tabs".to_string())
            .flex()
            .items_center()
            .gap(theme.spacing.xs);
        for subpage in ConfigSubpage::ALL {
            let selected = self.config_subpage == subpage;
            tabs = tabs.child(
                choice_button(
                    theme,
                    format!("settings-config-tab-{}", subpage.id()),
                    subpage.label_zh(),
                    selected,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_config_subpage(subpage);
                    cx.notify();
                })),
            );
        }
        let body = match self.config_subpage {
            ConfigSubpage::ModelsProviders => self.render_models_section(theme, cx),
            ConfigSubpage::DefaultModels => self.render_default_models_section(theme, cx),
            ConfigSubpage::AgentPresets => self.render_prompts_section(theme, cx),
            ConfigSubpage::Permissions => self.render_permissions_section(theme, cx),
            ConfigSubpage::WorkflowDefaults => self.render_workflow_section(theme, cx),
            ConfigSubpage::Subagent => self.render_subagents_section(theme, cx),
        };
        let mut page = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .child(section_heading(
                theme,
                "配置",
                "集中管理模型与提供商、Agent 预设（系统提示词）、权限、工作流默认项与子代理；下方标签切换子页，顶部搜索可直接定位到子页内容。",
            ))
            .child(tabs)
            .child(body);
        for extension in &self.extensions {
            if crate::extension::builtin_slot(extension.slot()).is_some() {
                continue;
            }
            if extension.effective_section() == SettingsSection::Config {
                page = page.child(self.render_extension_block(theme, extension, cx));
            }
        }
        page
    }

    /// 个性化：个性签名 + 输入/交互偏好（真实偏好字段，默认全部开启）。
    pub(crate) fn render_personalization(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let prefs = &self.preferences.personalization;
        let mut rows = div().flex().flex_col();
        let signature_input = self.inputs.get("personalization.signature").cloned();
        let input_control: gpui::AnyElement = match signature_input {
            Some(input) => div().w(px(260.0)).flex_none().child(input).into_any_element(),
            None => div()
                .text_size(theme.typography.xs)
                .text_color(c.text_muted)
                .child("输入框未初始化")
                .into_any_element(),
        };
        let signature_controls =
            div().flex().items_center().gap(theme.spacing.xs).child(input_control).child(
                components::button(theme, "settings-save-signature", "保存签名", ButtonVariant::Secondary)
                    .h(theme.metrics.control)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let _ = this.save_signature();
                        cx.notify();
                    })),
            );
        rows = rows.child(self.setting_row(
            theme,
            Some(anchors::PERSONALIZATION_SIGNATURE),
            "个性签名",
            format!(
                "显示在应用左下角；单行短文本（最多 {} 字符），点击应用左下角签名也可进入设置。保存后由宿主显示。",
                crate::types::SIGNATURE_MAX_CHARS
            ),
            signature_controls,
        ));

        let toggles: [ToggleSpec; 7] = [
            (
                anchors::PERSONALIZATION_ENTER_FOR_NEWLINE,
                "Enter 换行 / Shift+Enter 发送",
                "开启时 Enter 换行、Shift+Enter 发送（默认）；关闭时 Enter 发送、Shift+Enter 换行。",
                prefs.enter_for_newline,
                SettingsPage::set_enter_for_newline,
            ),
            (
                anchors::PERSONALIZATION_SMART_LIST,
                "智能列表续写",
                "在有序/无序列表中回车自动续写下一项。",
                prefs.smart_list_continuation,
                SettingsPage::set_smart_list_continuation,
            ),
            (
                anchors::PERSONALIZATION_FULLSCREEN_COMPOSER,
                "输入框全屏 / 拖高",
                "允许把输入框全屏展开或拖动调整高度。",
                prefs.fullscreen_composer,
                SettingsPage::set_fullscreen_composer,
            ),
            (
                anchors::PERSONALIZATION_PROMPT_POLISH,
                "提示词润色（简洁）",
                "启用简洁档的提示词润色。",
                prefs.prompt_polish,
                SettingsPage::set_prompt_polish,
            ),
            (
                anchors::PERSONALIZATION_SMOOTH_STREAMING,
                "丝滑流式",
                "启用丝滑的流式输出显示。",
                prefs.smooth_streaming,
                SettingsPage::set_smooth_streaming,
            ),
            (
                anchors::PERSONALIZATION_REASONING_SLIDER,
                "Codex 推理滑条",
                "启用 Codex 风格的推理强度滑条。",
                prefs.codex_reasoning_slider,
                SettingsPage::set_codex_reasoning_slider,
            ),
            (
                anchors::PERSONALIZATION_MODEL_FAVORITES,
                "模型分组收藏",
                "在模型选择器里按分组收藏常用模型。",
                prefs.model_group_favorites,
                SettingsPage::set_model_group_favorites,
            ),
        ];
        for (anchor, title, description, current, setter) in toggles {
            rows = rows.child(divider(theme));
            let switch_id = format!("settings-{}", anchor.replace('.', "-"));
            rows = rows.child(self.setting_row(
                theme,
                Some(anchor),
                title,
                description,
                switch_control(theme, switch_id, current).on_click(cx.listener(move |this, _, _, cx| {
                    let _ = setter(this, !current);
                    cx.notify();
                })),
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .child(section_heading(
                theme,
                "个性化",
                "个性签名、时间线与输入交互偏好；每个开关都对应真实偏好字段，默认开启（与 tweakeroo 已启用设置一致），由宿主回调持久化。",
            ))
            .child(card(theme).child(rows))
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(
                "时间线默认展开/收起位于「外观」页。Enter 换行开关开启时 = Enter 换行、Shift+Enter 发送。",
            ))
    }

    /// 渲染某个分类下的真实扩展视图或诚实占位卡（按 effective_section 归类）。
    fn render_section_slots(&self, theme: &Theme, section: SettingsSection, cx: &mut Context<Self>) -> Div {
        let mut block = div().flex().flex_col().gap(theme.spacing.lg).w_full();
        for extension in &self.extensions {
            if extension.effective_section() == section {
                block = block.child(self.render_extension_block(theme, extension, cx));
            }
        }
        for slot in BUILTIN_SLOTS {
            if slot.section != section {
                continue;
            }
            // 插件扩展管理已并入「Hooks 与扩展」；技能与插件页不再显示旧占位卡。
            if slot.id == crate::extension::slots::PLUGINS {
                continue;
            }
            if self.extension_for_slot(slot.id).is_none() {
                block = block.child(self.render_slot_placeholder(theme, &slot));
            }
        }
        block
    }

    fn render_slot_placeholder(&self, theme: &Theme, slot: &SettingsSlotInfo) -> Stateful<Div> {
        let c = theme.colors;
        let anchor = slot.id;
        let highlighted = self.highlighted_anchor.as_deref() == Some(anchor);
        let scroll_anchor = self.anchor_scroll(anchor);
        let highlight = highlighted.then(|| self.highlight_layer(theme, anchor, theme.radii.lg));
        card(theme)
            .id(format!("settings-slot-placeholder-{}", slot.id))
            .relative()
            .when_some(self.active_anchor_probe(anchor), |card, probe| card.child(probe))
            .anchor_scroll(scroll_anchor)
            .when_some(highlight, |card, layer| card.child(layer))
            .gap(theme.spacing.sm)
            .p(theme.spacing.lg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(icons::icon(slot.icon).text_color(c.text_muted))
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme.typography.base)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child(slot.title),
                    )
                    .child(components::badge(theme, "等待宿主接入", BadgeTone::Outline)),
            )
            .child(div().text_size(theme.typography.sm).text_color(c.text_secondary).child(slot.description))
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(
                "本页不提供假开关或假数据；宿主可通过 SettingsPage::register_extension 注入真实设置视图（slot id 见验收文档）。",
            ))
    }

    /// MCP 服务器：专用分类页，宿主通过 slot `settings.slot.mcp-servers` 提供真实视图。
    pub(crate) fn render_mcp_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .child(self.anchored_heading(
                theme,
                anchors::MCP_SERVERS,
                "MCP 服务器",
                "通过现有扩展插槽 `settings.slot.mcp-servers` 渲染宿主提供的真实 MCP 服务器视图；未接入时显示诚实空态，不提供假开关。",
            ))
            .child(self.render_section_slots(theme, SettingsSection::McpServers, cx))
    }

    /// 电脑操控：直接渲染扩展提供的真实页面或空态。
    pub(crate) fn render_computer_use_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        div().flex().flex_col().gap(theme.spacing.lg).child(self.render_section_slots(
            theme,
            SettingsSection::ComputerUse,
            cx,
        ))
    }

    /// 无底层能力分类（Git / 环境 / 工作树 / 浏览器使用）的诚实空态。
    pub(crate) fn render_unavailable_section(&self, theme: &Theme, _cx: &mut Context<Self>) -> Div {
        let section = self.active_section;
        let Some(info) = unavailable_feature(section) else {
            return div();
        };
        let anchor = match section {
            SettingsSection::Git => anchors::GIT,
            SettingsSection::Environment => anchors::ENVIRONMENT,
            SettingsSection::Worktrees => anchors::WORKTREES,
            SettingsSection::BrowserUse => anchors::BROWSER_USE,
            _ => anchors::EXTENSIONS,
        };
        let mut page = div().flex().flex_col().gap(theme.spacing.lg).child(self.anchored_heading(
            theme,
            anchor,
            info.title,
            info.summary,
        ));
        if section == SettingsSection::Environment {
            page = page.child(self.render_environment_info(theme, runtime_environment_info()));
        }
        page.child(self.render_unavailable_card(theme, info))
    }

    fn render_unavailable_card(&self, theme: &Theme, info: UnavailableFeatureInfo) -> Stateful<Div> {
        let c = theme.colors;
        let mut card = card(theme)
            .id(format!("settings-unavailable-card-{}", info.section.id()))
            .gap(theme.spacing.md)
            .p(theme.spacing.xl)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(icons::icon(info.icon).text_color(c.text_muted))
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme.typography.base)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child(info.title),
                    )
                    .child(components::badge(theme, "尚未接入 · 本阶段不可用", BadgeTone::Outline)),
            )
            .child(div().text_size(theme.typography.sm).text_color(c.text_secondary).child(info.summary))
            .child(
                div().flex().flex_col().gap(theme.spacing.xs).child(
                    div()
                        .text_size(theme.typography.sm)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text_primary)
                        .child("未来能力范围（尚未提供）"),
                ),
            );
        for capability in info.capabilities {
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(icons::icon(Icon::Minus).text_color(c.text_muted))
                    .child(
                        div().text_size(theme.typography.sm).text_color(c.text_secondary).child(*capability),
                    ),
            );
        }
        card.child(
            div()
                .text_size(theme.typography.xs)
                .text_color(c.text_muted)
                .child("本阶段不提供任何可操作控件或假开关；接入后在此显示真实设置。"),
        )
    }

    fn render_environment_info(&self, theme: &Theme, info: RuntimeEnvironmentInfo) -> Stateful<Div> {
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
        card(theme)
            .id("settings-environment-info")
            .gap(theme.spacing.xs)
            .p(theme.spacing.lg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.spacing.md)
                    .px(theme.spacing.md)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.sm)
                            .child(icons::icon(Icon::Terminal).text_color(c.text_muted))
                            .child(
                                div()
                                    .text_size(theme.typography.base)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child("只读运行信息"),
                            ),
                    )
                    .child(components::badge(theme, "只读", BadgeTone::Outline)),
            )
            .child(row("平台", format!("{}（{} 家族）", info.os, info.family)))
            .child(row("架构", info.arch.to_owned()))
            .child(row("Just Agent 版本", format!("v{}", info.app_version)))
            .child(div().px(theme.spacing.md).text_size(theme.typography.xs).text_color(c.text_muted).child(
                "以上信息来自 std::env::consts 与编译期版本常量，不读取环境变量值，不包含任何密钥或隐私数据。",
            ))
    }

    /// 已归档对话：渲染宿主传入的真实列表并发出打开/取消归档/删除动作；不访问存储。
    pub(crate) fn render_archived_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let mut page = div().flex().flex_col().gap(theme.spacing.lg).child(self.anchored_heading(
            theme,
            anchors::ARCHIVED_CONVERSATIONS,
            "已归档对话",
            "宿主传入的真实已归档对话列表；可取消归档、打开或删除（删除需二次确认后回调宿主）。本页不直接访问数据库，动作后由宿主刷新列表。",
        ));
        if self.archived_conversations.is_empty() {
            page = page.child(
                card(theme)
                    .id("settings-archived-empty")
                    .items_center()
                    .gap(theme.spacing.sm)
                    .py(theme.spacing.xxl)
                    .child(icons::icon(Icon::Archive).text_color(c.text_muted))
                    .child(
                        div()
                            .text_size(theme.typography.base)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .child("暂无已归档对话"),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_secondary)
                            .child("归档后的对话会显示在这里，可取消归档、打开或删除。"),
                    ),
            );
            return page;
        }
        let selected_count = self.archived_selected_count();
        let all_selected = self.all_archived_selected();
        let mut toolbar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.md)
            .px(theme.spacing.md)
            .py(theme.spacing.sm)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(controls::checkbox(
                        theme,
                        "settings-archived-select-all",
                        all_selected,
                        selected_count > 0 && !all_selected,
                        false,
                        "全选已归档对话",
                        cx,
                        move |this, cx| {
                            let select_all = !this.all_archived_selected();
                            this.set_all_archived_selected(select_all);
                            cx.notify();
                        },
                    ))
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .text_color(theme.colors.text_secondary)
                            .child("全选"),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(theme.colors.text_muted)
                            .child(format!("已选 {selected_count} 个")),
                    ),
            );
        let delete_selected =
            components::button(theme, "settings-archived-delete-selected", "删除所选", ButtonVariant::Danger)
                .h(theme.metrics.control);
        toolbar = toolbar.child(if selected_count > 0 {
            delete_selected.on_click(cx.listener(|this, _, _, cx| {
                let _ = this.request_delete_selected_archived();
                cx.notify();
            }))
        } else {
            delete_selected.opacity(0.5)
        });
        let mut list = div().flex().flex_col();
        for (index, item) in self.archived_conversations.iter().enumerate() {
            if index > 0 {
                list = list.child(divider(theme));
            }
            let mut meta: Vec<String> = Vec::new();
            if let Some(workspace) = item.workspace_name.clone() {
                meta.push(format!("工作区：{workspace}"));
            }
            if let Some(label) = item.archived_at_label.clone() {
                meta.push(format!("归档于：{label}"));
            }
            if let Some(label) = item.status_label.clone() {
                meta.push(label);
            }
            let meta_text = meta.join(" · ");
            let title = item.title.clone();
            let id_open = item.id.clone();
            let id_unarchive = item.id.clone();
            let id_delete = item.id.clone();
            let id_select = item.id.clone();
            let selected = self.archived_selected.contains(&item.id);
            let mut left = div().flex_1().min_w(px(0.0)).flex().flex_col().gap(theme.spacing.xxs).child(
                div()
                    .text_size(theme.typography.sm)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.text_primary)
                    .child(title),
            );
            if !meta_text.is_empty() {
                left = left.child(
                    div().text_size(theme.typography.xs).text_color(c.text_secondary).child(meta_text),
                );
            }
            let mut row = div()
                .id(format!("settings-archived-{}", item.id))
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.md)
                .px(theme.spacing.md)
                .py(theme.spacing.md)
                .child(controls::checkbox(
                    theme,
                    format!("settings-archived-select-{}", item.id),
                    selected,
                    false,
                    false,
                    format!("选择对话：{}", item.title),
                    cx,
                    move |this, cx| {
                        this.toggle_archived_selected(&id_select);
                        cx.notify();
                    },
                ))
                .child(left);
            row = row.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(
                        components::button(
                            theme,
                            format!("settings-archived-open-{}", item.id),
                            ArchivedConversationAction::Open.label_zh(),
                            ButtonVariant::Secondary,
                        )
                        .h(theme.metrics.control)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let _ = this.request_archived_action(ArchivedConversationAction::Open, &id_open);
                            cx.notify();
                        })),
                    )
                    .child(
                        components::button(
                            theme,
                            format!("settings-archived-unarchive-{}", item.id),
                            ArchivedConversationAction::Unarchive.label_zh(),
                            ButtonVariant::Secondary,
                        )
                        .h(theme.metrics.control)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let _ = this.request_archived_action(
                                ArchivedConversationAction::Unarchive,
                                &id_unarchive,
                            );
                            cx.notify();
                        })),
                    )
                    .child(
                        components::button(
                            theme,
                            format!("settings-archived-delete-{}", item.id),
                            ArchivedConversationAction::Delete.label_zh(),
                            ButtonVariant::Danger,
                        )
                        .h(theme.metrics.control)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let _ =
                                this.request_archived_action(ArchivedConversationAction::Delete, &id_delete);
                            cx.notify();
                        })),
                    ),
            );
            list = list.child(row);
        }
        page.child(card(theme).id("settings-archived-list").child(toolbar).child(divider(theme)).child(list))
    }

    /// 通知页：四事件（完成/出错/权限审批/追问与等待）开关与音效、试听、音量、系统通知、任务栏徽标/闪烁、提醒时机。
    pub(crate) fn render_notifications_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let notifications = &self.preferences.notifications;
        let mut events = div().flex().flex_col();
        for (index, kind) in NotificationEventKind::ALL.into_iter().enumerate() {
            if index > 0 {
                events = events.child(divider(theme));
            }
            let anchor = match kind {
                NotificationEventKind::Completed => anchors::NOTIFICATIONS_COMPLETED,
                NotificationEventKind::Failed => anchors::NOTIFICATIONS_FAILED,
                NotificationEventKind::PermissionApproval => anchors::NOTIFICATIONS_PERMISSION_APPROVAL,
                NotificationEventKind::WaitingForInput => anchors::NOTIFICATIONS_WAITING_FOR_INPUT,
            };
            let highlighted = self.highlighted_anchor.as_deref() == Some(anchor);
            let scroll_anchor = self.anchor_scroll(anchor);
            let highlight = highlighted.then(|| self.highlight_layer(theme, anchor, theme.radii.md));
            let event_prefs = *notifications.event(kind);
            let sound_controls = {
                let mut controls = div().flex().items_center().gap(theme.spacing.xs);
                for sound in NotificationSound::ALL {
                    let selected = event_prefs.sound == sound;
                    controls = controls.child(
                        tag_button(
                            theme,
                            format!("settings-notification-sound-{}-{}", kind.key(), sound.key()),
                            sound.label_zh(),
                            selected,
                            self.preferences.appearance.reduce_motion,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let _ = this.set_notification_sound(kind, sound);
                            cx.notify();
                        })),
                    );
                }
                controls
            };
            events = events.child(
                div()
                    .id(format!("settings-notification-event-{}", kind.key()))
                    .relative()
                    .when_some(self.active_anchor_probe(anchor), |row, probe| row.child(probe))
                    .anchor_scroll(scroll_anchor)
                    .when_some(highlight, |row, layer| row.child(layer))
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.sm)
                    .px(theme.spacing.md)
                    .py(theme.spacing.md)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(theme.spacing.md)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap(theme.spacing.xxs)
                                    .child(
                                        div()
                                            .text_size(theme.typography.sm)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c.text_primary)
                                            .child(kind.label_zh()),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.typography.xs)
                                            .text_color(c.text_secondary)
                                            .child(kind.description_zh()),
                                    ),
                            )
                            .child(
                                switch_control(
                                    theme,
                                    format!("settings-notification-enabled-{}", kind.key()),
                                    event_prefs.enabled,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let current = this.preferences.notifications.event(kind).enabled;
                                        let _ = this.set_notification_enabled(kind, !current);
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(theme.spacing.xs)
                            .child(
                                div().text_size(theme.typography.xs).text_color(c.text_muted).child("音效"),
                            )
                            .child(sound_controls)
                            .child(
                                components::button_with_icon(
                                    theme,
                                    format!("settings-notification-preview-{}", kind.key()),
                                    "试听",
                                    Icon::Volume2,
                                    ButtonVariant::Ghost,
                                )
                                .h(theme.metrics.control)
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let _ = this.preview_notification_sound(kind);
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            );
        }

        let volume = notifications.volume;
        let volume_controls = div()
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .child(
                components::icon_button(theme, "settings-notification-volume-down", Icon::Minus)
                    .aria_label("降低通知音量")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let _ = this.adjust_notification_volume(-NOTIFICATION_VOLUME_STEP);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .min_w(px(56.0))
                    .flex()
                    .justify_center()
                    .text_size(theme.typography.sm)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.text_primary)
                    .child(format!("{}%", volume.round() as i32)),
            )
            .child(
                components::icon_button(theme, "settings-notification-volume-up", Icon::Plus)
                    .aria_label("提高通知音量")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let _ = this.adjust_notification_volume(NOTIFICATION_VOLUME_STEP);
                        cx.notify();
                    })),
            );

        let mut behavior_rows = div().flex().flex_col();
        behavior_rows = behavior_rows.child(self.setting_row(
            theme,
            Some(anchors::NOTIFICATIONS_VOLUME),
            "通知音量",
            "全局音量（0–100，步进 10），默认 100%；试听使用当前音量。",
            volume_controls,
        ));
        behavior_rows = behavior_rows.child(divider(theme));
        behavior_rows = behavior_rows.child(
            self.setting_row(
                theme,
                Some(anchors::NOTIFICATIONS_SYSTEM),
                "系统通知",
                "是否发送系统通知；系统通知的点击聚焦窗口与会话切换由 app 接线。",
                switch_control(theme, "settings-notification-system", notifications.system_notifications)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let current = this.preferences.notifications.system_notifications;
                        let _ = this.set_notification_system_notifications(!current);
                        cx.notify();
                    })),
            ),
        );
        behavior_rows = behavior_rows.child(divider(theme));
        behavior_rows = behavior_rows.child(
            self.setting_row(
                theme,
                Some(anchors::NOTIFICATIONS_TASKBAR_BADGE),
                "任务栏未读角标",
                "在任务栏显示未读角标，提醒有未读的会话。",
                switch_control(theme, "settings-notification-taskbar-badge", notifications.taskbar_badge)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let current = this.preferences.notifications.taskbar_badge;
                        let _ = this.set_notification_taskbar_badge(!current);
                        cx.notify();
                    })),
            ),
        );
        behavior_rows = behavior_rows.child(divider(theme));
        behavior_rows = behavior_rows.child(self.setting_row(
            theme,
            Some(anchors::NOTIFICATIONS_FLASH),
            "任务栏闪烁",
            "有提醒时闪烁任务栏；与未读角标一起由 app 映射到系统任务栏。",
            switch_control(theme, "settings-notification-flash", notifications.flash_taskbar).on_click(
                cx.listener(|this, _, _, cx| {
                    let current = this.preferences.notifications.flash_taskbar;
                    let _ = this.set_notification_flash(!current);
                    cx.notify();
                }),
            ),
        ));
        behavior_rows = behavior_rows.child(divider(theme));
        let timing_anchor = anchors::NOTIFICATIONS_TIMING;
        let timing_highlighted = self.highlighted_anchor.as_deref() == Some(timing_anchor);
        let timing_scroll_anchor = self.anchor_scroll(timing_anchor);
        let timing_highlight =
            timing_highlighted.then(|| self.highlight_layer(theme, timing_anchor, theme.radii.md));
        let mut timing_controls = div().flex().flex_wrap().items_center().gap(theme.spacing.xs);
        for timing in NotificationTiming::ALL {
            let selected = notifications.timing == timing;
            timing_controls = timing_controls.child(
                choice_button(
                    theme,
                    format!("settings-notification-timing-{}", timing.key()),
                    timing.label_zh(),
                    selected,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_notification_timing(timing);
                    cx.notify();
                })),
            );
        }
        behavior_rows = behavior_rows.child(
            div()
                .id("settings-notification-timing")
                .relative()
                .when_some(self.active_anchor_probe(timing_anchor), |block, probe| block.child(probe))
                .anchor_scroll(timing_scroll_anchor)
                .when_some(timing_highlight, |block, layer| block.child(layer))
                .flex()
                .flex_col()
                .gap(theme.spacing.xs)
                .px(theme.spacing.md)
                .py(theme.spacing.md)
                .child(
                    div()
                        .text_size(theme.typography.sm)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text_primary)
                        .child("提醒时机"),
                )
                .child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_secondary)
                        .child(notifications.timing.description_zh()),
                )
                .child(timing_controls),
        );

        div()
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .child(section_heading(
                theme,
                "通知",
                "跟随 DSH 四个事件：完成、出错（失败）、权限审批、追问或等待操作。默认始终提醒（当前会话也提醒）、任务栏未读角标 + 闪烁、音量 100%，完成用 Alert、授权/提问用 Bell、失败用 Fault；自定义音频上传后置。",
            ))
            .child(card(theme).id("settings-notification-events").child(events))
            .child(card(theme).id("settings-notification-behavior").child(behavior_rows))
            .child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(
                "以上均为纯 UI 偏好：由宿主回调持久化并映射到 just-desktop 的系统通知、音效与任务栏；本页不自行播放声音或发送系统通知。",
            ))
    }

    /// 技能与插件 / 扩展：原「其他」分组的真实扩展插槽（Skill 与 MCP、插件）与自定义扩展。
    pub(crate) fn render_extensions_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let highlighted = self.highlighted_anchor.as_deref() == Some(anchors::EXTENSIONS);
        let highlight = highlighted.then(|| self.highlight_layer(theme, anchors::EXTENSIONS, theme.radii.lg));
        div().flex().flex_col().gap(theme.spacing.lg).child(
            div()
                .id("settings-extensions-anchor")
                .relative()
                .w_full()
                .when_some(self.active_anchor_probe(anchors::EXTENSIONS), |block, probe| block.child(probe))
                .anchor_scroll(self.anchor_scroll(anchors::EXTENSIONS))
                .when_some(highlight, |block, layer| block.child(layer))
                .child(self.render_section_slots(theme, SettingsSection::Extensions, cx)),
        )
    }
}
