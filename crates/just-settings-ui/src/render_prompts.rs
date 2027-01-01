//! Agent 预设页面（原提示词预设）：预设列表、只读 Just 默认、编辑/复制/删除、预览与默认范围。

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, Stateful, Window, div, px};
use just_contracts::PromptMode;
use just_settings::{
    MAX_PRESET_DESCRIPTION_CHARS, MAX_PRESET_NAME_CHARS, MAX_PRESET_TEXT_CHARS, prompt_mode_label_zh,
    prompt_mode_warning_zh,
};
use just_ui::components::{self, BadgeTone, ButtonVariant};
use just_ui::icons::{self, Icon};
use just_ui::theme::Theme;

use crate::render::{
    MODAL_MAX_HEIGHT, MODAL_MAX_WIDTH, card, card_title_row, choice_button, divider, error_banner,
    form_field_block, form_input_field, help_icon, modal_overlay,
};
use crate::search::anchors;
use crate::state::SettingsPage;

impl SettingsPage {
    pub(crate) fn render_prompts_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let mode_highlighted = self.highlighted_anchor.as_deref() == Some(anchors::PROMPTS_MODE);
        let mode_highlight =
            mode_highlighted.then(|| self.highlight_layer(theme, anchors::PROMPTS_MODE, theme.radii.md));
        let help_text = "管理可复用的 Agent 预设（系统提示词）。Just 默认是内置只读基准；追加模式在 Just 默认末尾追加，整体替换会覆盖 Just 默认并显示警告。预设正文只在本机设置中保存；本页不会修改 Just 的内置提示词或安装文件。";
        let mode_help = div()
            .id("settings-prompt-mode-explainer")
            .relative()
            .when_some(self.active_anchor_probe(anchors::PROMPTS_MODE), |block, probe| block.child(probe))
            .anchor_scroll(self.anchor_scroll(anchors::PROMPTS_MODE))
            .when_some(mode_highlight, |block, layer| block.child(layer))
            .child(help_icon(theme, "settings-prompts-help", help_text));
        let mut page = div().flex().flex_col().gap(theme.spacing.lg).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.xs)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme.spacing.xs)
                        .child(
                            div()
                                .text_size(theme.typography.xl)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_primary)
                                .child("Agent 预设"),
                        )
                        .child(mode_help),
                )
                .child(
                    components::button_with_icon(
                        theme,
                        "settings-new-prompt",
                        "新建 Agent 预设",
                        Icon::Plus,
                        ButtonVariant::Primary,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.start_new_prompt();
                        this.sync_prompt_inputs(window, cx);
                        cx.notify();
                    })),
                ),
        );

        page = page.child(
            div()
                .flex()
                .items_start()
                .gap(theme.spacing.lg)
                .w_full()
                .child(div().w(px(360.0)).flex_none().child(self.render_prompt_list(theme, cx)))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(theme.spacing.lg)
                        .child(self.render_prompt_preview(theme))
                        .child(
                            div()
                                .pt(theme.spacing.lg)
                                .border_t_1()
                                .border_color(c.border)
                                .child(self.render_prompt_defaults(theme, cx)),
                        ),
                ),
        );
        page
    }

    fn render_prompt_list(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let list_highlighted = self.highlighted_anchor.as_deref() == Some(anchors::PROMPTS_LIST);
        let mut list = div().flex().flex_col().gap(theme.spacing.xs);
        if self.presets.is_empty() {
            list = list.child(
                div()
                    .p(theme.spacing.md)
                    .text_size(theme.typography.sm)
                    .text_color(c.text_muted)
                    .child("暂无 Agent 预设。"),
            );
        }
        for preset in &self.presets {
            let selected = self.selected_prompt_id.as_deref() == Some(preset.id.as_str());
            let anchor = format!("{}{}", anchors::PROMPTS_PRESET_PREFIX, preset.id);
            let highlighted = self.highlighted_anchor.as_deref() == Some(anchor.as_str());
            let highlight = highlighted.then(|| self.highlight_layer(theme, &anchor, theme.radii.md));
            let select_id = preset.id.clone();
            let edit_id = preset.id.clone();
            let copy_id = preset.id.clone();
            let delete_id = preset.id.clone();
            let is_builtin = preset.is_builtin;
            let mut badges = div().flex().items_center().flex_wrap().gap(theme.spacing.xs);
            if is_builtin {
                badges = badges.child(components::badge(theme, "内置只读", BadgeTone::Outline));
            }
            let mode_badge = if is_builtin {
                "无覆写（Just 默认）".to_owned()
            } else {
                prompt_mode_label_zh(preset.mode).to_owned()
            };
            badges = badges.child(components::badge(
                theme,
                mode_badge,
                if preset.mode == PromptMode::Replace && !is_builtin {
                    BadgeTone::Danger
                } else {
                    BadgeTone::Outline
                },
            ));
            if self.global_default_prompt.as_deref() == Some(preset.id.as_str()) {
                badges = badges.child(components::badge(theme, "全局默认", BadgeTone::Accent));
            }
            for workspace in &self.workspaces {
                let is_ws_default =
                    self.workspace_default_prompts.get(&workspace.id).and_then(|value| value.as_deref())
                        == Some(preset.id.as_str());
                if is_ws_default {
                    badges = badges.child(components::badge(
                        theme,
                        format!("工作区默认：{}", workspace.display_name),
                        BadgeTone::Accent,
                    ));
                }
            }
            let description = if preset.description.trim().is_empty() {
                if is_builtin {
                    "使用 Just 自带系统提示词，不做任何覆写。".to_owned()
                } else {
                    "（无说明）".to_owned()
                }
            } else {
                preset.description.clone()
            };
            let preview = just_settings::preview_prompt_preset_value(preset);
            let snippet = (!preview.text.trim().is_empty()).then(|| {
                let raw = preview.text.split_whitespace().collect::<Vec<_>>().join(" ");
                let mut snippet: String = raw.chars().take(76).collect();
                if raw.chars().count() > 76 {
                    snippet.push('…');
                }
                snippet
            });
            let mut actions = div().flex().items_center().gap(theme.spacing.xs).w_full();
            if !is_builtin {
                actions = actions.child(
                    components::button(
                        theme,
                        format!("settings-prompt-edit-{}", preset.id),
                        "编辑",
                        ButtonVariant::Ghost,
                    )
                    .h(theme.metrics.control)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_edit_prompt(&edit_id);
                        this.sync_prompt_inputs(window, cx);
                        cx.notify();
                    })),
                );
            }
            actions = actions.child(
                components::button(
                    theme,
                    format!("settings-prompt-copy-{}", preset.id),
                    "复制",
                    ButtonVariant::Ghost,
                )
                .h(theme.metrics.control)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.start_copy_prompt(&copy_id);
                    this.sync_prompt_inputs(window, cx);
                    cx.notify();
                })),
            );
            if !is_builtin {
                actions = actions.child(
                    components::button(
                        theme,
                        format!("settings-prompt-delete-{}", preset.id),
                        "删除",
                        ButtonVariant::Danger,
                    )
                    .h(theme.metrics.control)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_delete_prompt(&delete_id);
                        cx.notify();
                    })),
                );
            }
            let row = div()
                .id(format!("settings-prompt-row-{}", preset.id))
                .relative()
                .when_some(self.active_anchor_probe(&anchor), |row, probe| row.child(probe))
                .anchor_scroll(self.anchor_scroll(&anchor))
                .flex()
                .flex_col()
                .gap(theme.spacing.xs)
                .px(theme.spacing.sm)
                .py(theme.spacing.sm)
                .rounded(theme.radii.md)
                .border_1()
                .border_color(if highlighted {
                    c.accent
                } else if selected {
                    c.border_strong
                } else {
                    c.border
                })
                .bg(if selected { c.selected } else { c.surface })
                .when_some(highlight, |row, layer| row.child(layer))
                .child(
                    div()
                        .id(format!("settings-prompt-select-{}", preset.id))
                        .flex_1()
                        .w_full()
                        .min_w(px(0.0))
                        .flex()
                        .items_start()
                        .gap(theme.spacing.sm)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_prompt(&select_id);
                            let _ = this.set_global_default_prompt(Some(&select_id));
                            cx.notify();
                        }))
                        .child(icons::icon(Icon::FileText).text_color(c.text_muted))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .gap(theme.spacing.xs)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .flex_wrap()
                                        .gap(theme.spacing.xs)
                                        .child(
                                            div()
                                                .text_size(theme.typography.sm)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(c.text_primary)
                                                .child(preset.name.clone()),
                                        )
                                        .child(badges),
                                )
                                .child(
                                    div()
                                        .text_size(theme.typography.xs)
                                        .text_color(c.text_secondary)
                                        .child(description),
                                )
                                .when_some(snippet, |column, snippet| {
                                    column.child(
                                        div()
                                            .max_h(px(36.0))
                                            .overflow_hidden()
                                            .text_size(theme.typography.xs)
                                            .text_color(c.text_muted)
                                            .child(snippet),
                                    )
                                }),
                        ),
                )
                .child(actions);
            list = list.child(row);
        }
        card(theme)
            .id("settings-card-prompts")
            .relative()
            .when_some(self.active_anchor_probe(anchors::PROMPTS_LIST), |card, probe| card.child(probe))
            .anchor_scroll(self.anchor_scroll(anchors::PROMPTS_LIST))
            .gap(theme.spacing.sm)
            .p(theme.spacing.lg)
            .when_some(
                list_highlighted.then(|| self.highlight_layer(theme, anchors::PROMPTS_LIST, theme.radii.lg)),
                |card, layer| card.child(layer),
            )
            .child(card_title_row(theme, "预设列表", Some(&format!("{} 个", self.presets.len())), div()))
            .child(list)
    }

    fn render_prompt_preview(&self, theme: &Theme) -> Stateful<Div> {
        let c = theme.colors;
        let highlighted = self.highlighted_anchor.as_deref() == Some(anchors::PROMPTS_PREVIEW);
        let mut body = div().flex().flex_col().gap(theme.spacing.sm);
        if let Some(preset) = self.selected_prompt() {
            let preview = just_settings::preview_prompt_preset_value(preset);
            let mut title_badges = div().flex().items_center().gap(theme.spacing.xs);
            title_badges = title_badges.child(components::badge(
                theme,
                if preset.is_builtin {
                    "无覆写（Just 默认）"
                } else {
                    prompt_mode_label_zh(preset.mode)
                },
                if preset.mode == PromptMode::Replace && !preset.is_builtin {
                    BadgeTone::Danger
                } else {
                    BadgeTone::Accent
                },
            ));
            title_badges = title_badges.child(components::badge(
                theme,
                format!("{} 字", preview.char_count),
                BadgeTone::Outline,
            ));
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.spacing.md)
                    .child(
                        div()
                            .text_size(theme.typography.base)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child(format!("预览 · {}", preview.name)),
                    )
                    .child(title_badges),
            );
            if let Some(warning) = preview.warning_zh.clone() {
                body = body.child(warning_banner(theme, &warning));
            }
            if preview.text.trim().is_empty() {
                body = body.child(
                    div()
                        .px(theme.spacing.md)
                        .py(theme.spacing.lg)
                        .rounded(theme.radii.md)
                        .border_1()
                        .border_color(c.border)
                        .bg(c.input_background)
                        .text_size(theme.typography.sm)
                        .text_color(c.text_muted)
                        .child("（无覆写：正文为空，使用 Just 默认系统提示词）"),
                );
            } else {
                body = body.child(
                    div()
                        .id("settings-prompt-preview-scroll")
                        .max_h(px(220.0))
                        .overflow_y_scroll()
                        .w_full()
                        .px(theme.spacing.md)
                        .py(theme.spacing.sm)
                        .rounded(theme.radii.md)
                        .border_1()
                        .border_color(c.border)
                        .bg(c.input_background)
                        .child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_primary)
                                .child(preview.text.clone()),
                        ),
                );
            }
        } else {
            body = body.child(
                div()
                    .text_size(theme.typography.sm)
                    .text_color(c.text_muted)
                    .child("选择一个 Agent 预设查看预览。"),
            );
        }
        card(theme)
            .id("settings-card-prompt-preview")
            .relative()
            .when_some(self.active_anchor_probe(anchors::PROMPTS_PREVIEW), |card, probe| card.child(probe))
            .anchor_scroll(self.anchor_scroll(anchors::PROMPTS_PREVIEW))
            .gap(theme.spacing.sm)
            .p(theme.spacing.lg)
            .when_some(
                highlighted.then(|| self.highlight_layer(theme, anchors::PROMPTS_PREVIEW, theme.radii.lg)),
                |card, layer| card.child(layer),
            )
            .child(card_title_row(
                theme,
                "文本编辑与预览",
                Some("只读预览"),
                help_icon(
                    theme,
                    "settings-prompt-preview-help",
                    "Just 默认内置只读：始终使用 Just 自带系统提示词，不做覆写；可点击「复制」创建可编辑的副本。",
                ),
            ))
            .child(body)
    }

    fn render_prompt_defaults(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let highlighted = self.highlighted_anchor.as_deref() == Some(anchors::PROMPTS_DEFAULTS);
        let preset_name = |id: &str| {
            self.presets
                .iter()
                .find(|preset| preset.id == id)
                .map(|preset| preset.name.clone())
                .unwrap_or_else(|| id.to_owned())
        };
        let selected_id = self.selected_prompt_id.clone();
        let global_name = self
            .global_default_prompt
            .as_deref()
            .map(&preset_name)
            .unwrap_or_else(|| "未设置（回退 Just 默认）".to_owned());
        let global_controls = {
            let mut controls = div().flex().items_center().gap(theme.spacing.xs);
            if let Some(selected) = selected_id.clone() {
                let id_for_click = selected.clone();
                let already = self.global_default_prompt.as_deref() == Some(selected.as_str());
                controls = controls.child(
                    components::button(
                        theme,
                        "settings-prompt-set-global",
                        if already { "已是全局默认" } else { "设为全局默认" },
                        if already { ButtonVariant::Secondary } else { ButtonVariant::Ghost },
                    )
                    .h(theme.metrics.control)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !already {
                            let _ = this.set_global_default_prompt(Some(&id_for_click));
                        }
                        cx.notify();
                    })),
                );
            }
            if self.global_default_prompt.is_some() {
                controls = controls.child(
                    components::button(theme, "settings-prompt-clear-global", "清除", ButtonVariant::Ghost)
                        .h(theme.metrics.control)
                        .on_click(cx.listener(|this, _, _, cx| {
                            let _ = this.set_global_default_prompt(None);
                            cx.notify();
                        })),
                );
            }
            controls
        };
        let mut rows = div().flex().flex_col();
        rows = rows.child(self.setting_row(
            theme,
            None,
            "全局默认",
            format!("当前：{global_name}"),
            global_controls,
        ));
        for workspace in &self.workspaces {
            let current = self
                .workspace_default_prompts
                .get(&workspace.id)
                .and_then(|value| value.as_deref())
                .map(preset_name)
                .unwrap_or_else(|| "继承全局".to_owned());
            let workspace_id = workspace.id.clone();
            let workspace_id_clear = workspace.id.clone();
            let mut controls = div().flex().items_center().gap(theme.spacing.xs);
            if let Some(selected) = selected_id.clone() {
                let ws = workspace_id.clone();
                controls = controls.child(
                    components::button(
                        theme,
                        format!("settings-prompt-ws-set-{}", workspace.id),
                        "设为工作区默认",
                        ButtonVariant::Ghost,
                    )
                    .h(theme.metrics.control)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let _ = this.set_workspace_default_prompt(&ws, Some(&selected));
                        cx.notify();
                    })),
                );
            }
            let has_custom =
                self.workspace_default_prompts.get(&workspace.id).is_some_and(|value| value.is_some());
            if has_custom {
                controls = controls.child(
                    components::button(
                        theme,
                        format!("settings-prompt-ws-clear-{}", workspace.id),
                        "继承全局",
                        ButtonVariant::Ghost,
                    )
                    .h(theme.metrics.control)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let _ = this.set_workspace_default_prompt(&workspace_id_clear, None);
                        cx.notify();
                    })),
                );
            }
            rows = rows.child(divider(theme));
            rows = rows.child(self.setting_row(
                theme,
                Some(&format!("prompts.workspace.{}", workspace.id)),
                format!("工作区默认 · {}", workspace.display_name),
                format!("当前：{current}"),
                controls,
            ));
        }
        let mut body = div().flex().flex_col().gap(theme.spacing.sm);
        if self.workspaces.is_empty() {
            body = body.child(
                div()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child("尚无可配置的工作区；创建或信任工作区后可设置工作区默认 Agent 预设。"),
            );
        } else {
            body = body.child(card(theme).child(rows));
        }
        card(theme)
            .id("settings-card-prompt-defaults")
            .relative()
            .when_some(self.active_anchor_probe(anchors::PROMPTS_DEFAULTS), |card, probe| card.child(probe))
            .anchor_scroll(self.anchor_scroll(anchors::PROMPTS_DEFAULTS))
            .gap(theme.spacing.sm)
            .p(theme.spacing.lg)
            .when_some(
                highlighted.then(|| self.highlight_layer(theme, anchors::PROMPTS_DEFAULTS, theme.radii.lg)),
                |card, layer| card.child(layer),
            )
            .child(card_title_row(
                theme,
                "默认与范围",
                Some("全局 / 工作区"),
                help_icon(
                    theme,
                    "settings-prompt-defaults-help",
                    "全局默认与工作区默认只影响未显式选择 Agent 预设的会话；优先级：会话显式 > 工作区默认 > 全局默认 > Just 默认。",
                ),
            ))
            .child(body)
    }

    pub(crate) fn render_prompt_editor(
        &self,
        theme: &Theme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = theme.colors;
        let Some(editor) = self.prompt_editor.as_ref() else {
            return div();
        };
        let draft = &editor.draft;
        let title = if editor.editing_preset_id.is_some() {
            "编辑 Agent 预设".to_owned()
        } else if editor.is_copy {
            "复制 Agent 预设".to_owned()
        } else {
            "新建 Agent 预设".to_owned()
        };
        let name_input = self.inputs.get("prompt.name").cloned();
        let description_input = self.inputs.get("prompt.description").cloned();
        let text_input = self.inputs.get("prompt.text").cloned();
        let mut body = div()
            .id("settings-prompt-editor-body")
            .debug_selector(|| "settings-modal-body".to_string())
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .p(theme.spacing.xxl);
        if let Some(error) = self.form_error.clone() {
            body = body.child(error_banner(theme, &error));
        }
        body = body.child(form_input_field(
            theme,
            "名称",
            Some(&format!("必填，最多 {MAX_PRESET_NAME_CHARS} 字；不可与已有预设重名。")),
            name_input,
        ));
        body = body.child(form_input_field(
            theme,
            "说明",
            Some(&format!("可选，最多 {MAX_PRESET_DESCRIPTION_CHARS} 字；说明这个预设适合什么任务。")),
            description_input,
        ));
        let mut mode_choices = div().flex().items_center().gap(theme.spacing.xs);
        for mode in [PromptMode::Append, PromptMode::Replace] {
            let selected = draft.mode == mode;
            mode_choices = mode_choices.child(
                choice_button(
                    theme,
                    format!("settings-prompt-mode-{}", prompt_mode_label_zh(mode)),
                    prompt_mode_label_zh(mode),
                    selected,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(editor) = this.prompt_editor.as_mut() {
                        editor.draft.mode = mode;
                    }
                    this.form_error = None;
                    cx.notify();
                })),
            );
        }
        body = body.child(form_field_block(
            theme,
            "模式",
            Some("追加（推荐）保留 Just 默认提示词并追加正文；整体替换（高级）会完全覆盖 Just 默认。"),
            mode_choices,
        ));
        if let Some(warning) = prompt_mode_warning_zh(draft.mode) {
            body = body.child(warning_banner(theme, warning));
        }
        body = body.child(form_input_field(
            theme,
            "正文",
            Some(&format!(
                "必填，最多 {MAX_PRESET_TEXT_CHARS} 字；支持多行编辑（Enter 换行，Ctrl+V 粘贴）。"
            )),
            text_input,
        ));
        let draft_text = draft.text.clone();
        let char_count = draft_text.chars().count();
        let preview_text = if draft_text.trim().is_empty() {
            "（尚未输入正文）".to_owned()
        } else {
            draft_text.clone()
        };
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(theme.spacing.xs)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(theme.spacing.md)
                        .child(theme_label(theme, "文本预览"))
                        .child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(if char_count > MAX_PRESET_TEXT_CHARS {
                                    c.danger
                                } else {
                                    c.text_muted
                                })
                                .child(format!("{char_count} / {MAX_PRESET_TEXT_CHARS} 字")),
                        ),
                )
                .child(
                    div()
                        .id("settings-prompt-editor-preview")
                        .w_full()
                        .max_h(px(150.0))
                        .overflow_y_scroll()
                        .px(theme.spacing.md)
                        .py(theme.spacing.sm)
                        .rounded(theme.radii.md)
                        .border_1()
                        .border_color(c.border)
                        .bg(c.input_background)
                        .child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(if draft_text.trim().is_empty() {
                                    c.text_muted
                                } else {
                                    c.text_primary
                                })
                                .child(preview_text),
                        ),
                ),
        );
        let footer = div()
            .flex_none()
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
                components::button(theme, "settings-prompt-cancel", "取消", ButtonVariant::Secondary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cancel_prompt_editor();
                        cx.notify();
                    })),
            )
            .child(
                components::button(
                    theme,
                    "settings-prompt-save",
                    if editor.editing_preset_id.is_some() { "保存修改" } else { "创建预设" },
                    ButtonVariant::Primary,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let _ = this.save_prompt();
                    cx.notify();
                })),
            );
        modal_overlay(
            theme,
            div()
                .debug_selector(|| "settings-modal".to_string())
                .relative()
                .when_some(self.probe_canvas("modal"), |modal, probe| modal.child(probe))
                .w(px(MODAL_MAX_WIDTH))
                .max_h(px(MODAL_MAX_HEIGHT))
                .flex()
                .flex_col()
                .rounded(theme.radii.xl)
                .border_1()
                .border_color(c.border_strong)
                .bg(c.elevated)
                .shadow_lg()
                .child(
                    div()
                        .flex_none()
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
                                .child(title),
                        )
                        .child(
                            components::icon_button(theme, "settings-prompt-editor-close", Icon::X)
                                .aria_label("关闭 Agent 预设编辑器")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_prompt_editor();
                                    cx.notify();
                                })),
                        ),
                )
                .child(body)
                .child(footer),
        )
    }
}

fn warning_banner(theme: &Theme, message: &str) -> Div {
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

fn theme_label(theme: &Theme, text: &str) -> Div {
    div()
        .text_size(theme.typography.xs)
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.colors.text_secondary)
        .child(text.to_owned())
}
