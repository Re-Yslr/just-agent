//! 模型与提供商页面：提供商卡片、模型行、默认模型/全局允许列表与编辑表单。

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, SharedString, Stateful, Window, div, px, rgba};
use just_contracts::{InputModality, ModelSpec, ProviderApi, ProviderProfile, ThinkingLevel};
use just_settings::{credential_ref_kind_label_zh, input_modality_label_zh, provider_api_label_zh};
use just_ui::components::{self, BadgeTone, ButtonVariant};
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::theme::Theme;

use crate::render::{
    MODAL_MAX_HEIGHT, card, card_title_row, choice_button, error_banner, form_field_block, form_input_field,
    format_token_limit, modal_overlay, section_heading, switch_control, tag_button,
};
use crate::search::anchors;
use crate::state::SettingsPage;
use crate::validation::CredentialChoice;

const PROVIDER_APIS: [ProviderApi; 3] =
    [ProviderApi::OpenAiCompletions, ProviderApi::OpenAiResponses, ProviderApi::AnthropicMessages];

fn provider_api_short_label(api: ProviderApi) -> &'static str {
    match api {
        ProviderApi::OpenAiCompletions => "OpenAI Chat Completions 兼容",
        ProviderApi::OpenAiResponses => "OpenAI Responses",
        ProviderApi::AnthropicMessages => "Anthropic Messages",
    }
}

#[derive(Clone, Copy)]
enum DefaultModelKind {
    Global,
    Title,
    TimelineSummary,
}

impl DefaultModelKind {
    fn title(self) -> &'static str {
        match self {
            Self::Global => "全局默认模型",
            Self::Title => "标题取名默认模型",
            Self::TimelineSummary => "时间线总结默认模型",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Global => "全局",
            Self::Title => "标题",
            Self::TimelineSummary => "时间线",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Global => "新会话默认使用的模型；未设置或所选模型不可用时，自动回退到第一个可用模型。",
            Self::Title => "对话标题取名时默认使用的模型；未设置时回退到全局默认模型。",
            Self::TimelineSummary => {
                "为任务时间线的周期报告生成摘要时使用的模型；未设置时回退到全局默认模型。"
            }
        }
    }

    fn auto_label(self) -> &'static str {
        match self {
            Self::Global => "自动回退（未设置）",
            Self::Title => "跟随全局默认模型",
            Self::TimelineSummary => "跟随全局默认模型",
        }
    }

    fn anchor(self) -> &'static str {
        match self {
            Self::Global => anchors::MODELS_DEFAULT_MODEL,
            Self::Title => anchors::DEFAULTS_TITLE_MODEL,
            Self::TimelineSummary => anchors::DEFAULTS_TIMELINE_SUMMARY_MODEL,
        }
    }

    fn card_id(self) -> &'static str {
        match self {
            Self::Global => "settings-card-default-model",
            Self::Title => "settings-card-title-default-model",
            Self::TimelineSummary => "settings-card-timeline-summary-default-model",
        }
    }

    fn id_prefix(self) -> &'static str {
        match self {
            Self::Global => "settings-default-model",
            Self::Title => "settings-title-default-model",
            Self::TimelineSummary => "settings-timeline-summary-default-model",
        }
    }

    fn auto_id(self) -> &'static str {
        match self {
            Self::Global => "settings-default-model-auto",
            Self::Title => "settings-title-default-model-auto",
            Self::TimelineSummary => "settings-timeline-summary-default-model-auto",
        }
    }
}

impl SettingsPage {
    pub(crate) fn render_models_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let section_highlighted = self.highlighted_anchor.as_deref() == Some(anchors::MODELS_PROVIDERS);
        let add_highlighted = self.highlighted_anchor.as_deref() == Some(anchors::MODELS_ADD_PROVIDER);
        let section_highlight = section_highlighted
            .then(|| self.highlight_layer(theme, anchors::MODELS_PROVIDERS, theme.radii.md));
        let add_highlight_layer = add_highlighted
            .then(|| self.highlight_layer(theme, anchors::MODELS_ADD_PROVIDER, theme.radii.md));
        let mut page = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .child(
                div()
                    .id("settings-models-providers-anchor")
                    .w_full()
                    .rounded(theme.radii.md)
                    .relative()
                    .when_some(self.active_anchor_probe(anchors::MODELS_PROVIDERS), |block, probe| {
                        block.child(probe)
                    })
                    .anchor_scroll(self.anchor_scroll(anchors::MODELS_PROVIDERS))
                    .when_some(section_highlight, |block, layer| block.child(layer))
                    .child(section_heading(theme, "模型与提供商", "配置模型提供商与可用模型。")),
            )
            .child(
                div()
                    .id("settings-models-add-provider-anchor")
                    .anchor_scroll(self.anchor_scroll(anchors::MODELS_ADD_PROVIDER))
                    .relative()
                    .when_some(self.active_anchor_probe(anchors::MODELS_ADD_PROVIDER), |row, probe| {
                        row.child(probe)
                    })
                    .rounded(theme.radii.md)
                    .when_some(add_highlight_layer, |row, layer| row.child(layer))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.spacing.md)
                    .child(div().flex_1())
                    .child(
                        components::button_with_icon(
                            theme,
                            "settings-add-provider",
                            "添加模型提供商",
                            Icon::Plus,
                            ButtonVariant::Primary,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_add_provider();
                            this.sync_provider_inputs(window, cx);
                            cx.notify();
                        })),
                    ),
            );

        if self.providers.is_empty() {
            page = page.child(
                card(theme)
                    .gap(theme.spacing.sm)
                    .p(theme.spacing.xl)
                    .items_center()
                    .child(icons::icon(Icon::Cpu).text_color(c.text_muted))
                    .child(
                        div()
                            .text_size(theme.typography.base)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("还没有配置模型提供商"),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .text_color(c.text_secondary)
                            .child("添加一个提供商后，就可以登记模型、能力与默认模型。"),
                    ),
            );
        }

        for provider in &self.providers {
            page = page.child(self.render_provider_card(theme, provider, cx));
        }

        page
    }

    /// 「默认模型」独立子页：全局默认、标题生成、时间线总结与全局模型允许列表。
    pub(crate) fn render_default_models_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let mut page = div().flex().flex_col().gap(theme.spacing.lg).child(section_heading(
            theme,
            "默认模型",
            "统一设置全局默认模型、标题取名默认模型、时间线周期报告摘要模型与全局模型允许列表。",
        ));
        page = page.child(self.render_default_model_card(theme, DefaultModelKind::Global, cx));
        page = page.child(self.render_default_model_card(theme, DefaultModelKind::Title, cx));
        page = page.child(self.render_default_model_card(theme, DefaultModelKind::TimelineSummary, cx));
        page = page.child(self.render_global_allowlist_card(theme, cx));
        page
    }

    fn render_provider_card(
        &self,
        theme: &Theme,
        provider: &ProviderProfile,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let anchor = format!("{}{}", anchors::MODELS_PROVIDER_PREFIX, provider.id);
        let highlighted = self.highlighted_anchor.as_deref() == Some(anchor.as_str());
        let edit_id = provider.id.clone();
        let delete_id = provider.id.clone();
        let add_model_id = provider.id.clone();
        let models: Vec<&ModelSpec> =
            self.models.iter().filter(|model| model.provider_id == provider.id).collect();
        let model_count = models.len();

        let credential_line = match &provider.api_key_ref {
            None => "凭据引用：未配置（不附带密钥）".to_owned(),
            Some(reference) => format!(
                "凭据引用：{} · {}（只保存引用名，不保存密钥）",
                credential_ref_kind_label_zh(reference),
                reference.reference_name()
            ),
        };
        let header = div()
            .flex()
            .items_start()
            .justify_between()
            .gap(theme.spacing.md)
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
                            .child(icons::icon(Icon::Cpu).text_color(c.text_secondary))
                            .child(
                                div()
                                    .text_size(theme.typography.base)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child(provider.name.clone()),
                            )
                            .child(components::badge(
                                theme,
                                if provider.enabled { "已启用" } else { "已停用" },
                                if provider.enabled { BadgeTone::Accent } else { BadgeTone::Outline },
                            ))
                            .child(components::badge(
                                theme,
                                provider_api_short_label(provider.api),
                                BadgeTone::Outline,
                            )),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .font(fonts::mono_font())
                            .text_color(c.text_secondary)
                            .child(provider.base_url.clone()),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_secondary)
                            .child(credential_line),
                    )
                    .child(
                        div().flex().items_center().gap(theme.spacing.xs).child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_muted)
                                .child(format!("API：{}", provider_api_label_zh(provider.api))),
                        ),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(
                        components::button(
                            theme,
                            format!("settings-edit-provider-{}", provider.id),
                            "编辑",
                            ButtonVariant::Ghost,
                        )
                        .h(theme.metrics.control)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.start_edit_provider(&edit_id);
                            this.sync_provider_inputs(window, cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        components::button(
                            theme,
                            format!("settings-delete-provider-{}", provider.id),
                            "删除",
                            ButtonVariant::Danger,
                        )
                        .h(theme.metrics.control)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_delete_provider(&delete_id);
                            cx.notify();
                        })),
                    ),
            );

        let mut model_list = div().flex().flex_col().gap(theme.spacing.xs);
        if models.is_empty() {
            model_list = model_list.child(
                div()
                    .px(theme.spacing.sm)
                    .py(theme.spacing.sm)
                    .text_size(theme.typography.sm)
                    .text_color(c.text_muted)
                    .child("此提供商还没有模型。添加模型后可配置上下文、能力、推理档位与默认模型。"),
            );
        } else {
            for model in models {
                model_list = model_list.child(self.render_model_row(theme, provider, model, cx));
            }
        }
        let models_header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.md)
            .child(
                div()
                    .text_size(theme.typography.sm)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.text_secondary)
                    .child(format!("模型（{model_count}）")),
            )
            .child(
                components::button(
                    theme,
                    format!("settings-add-model-{}", provider.id),
                    "添加模型",
                    ButtonVariant::Secondary,
                )
                .h(theme.metrics.control)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.start_add_model(&add_model_id);
                    this.sync_model_inputs(window, cx);
                    cx.notify();
                })),
            );

        card(theme)
            .id(format!("settings-provider-{}", provider.id))
            .relative()
            .when_some(self.active_anchor_probe(&anchor), |card, probe| card.child(probe))
            .anchor_scroll(self.anchor_scroll(&anchor))
            .gap(theme.spacing.md)
            .p(theme.spacing.lg)
            .when_some(
                highlighted.then(|| self.highlight_layer(theme, &anchor, theme.radii.lg)),
                |card, layer| card.child(layer),
            )
            .child(header)
            .child(div().w_full().h(px(1.0)).bg(c.border))
            .child(models_header)
            .child(model_list)
    }

    fn render_model_row(
        &self,
        theme: &Theme,
        provider: &ProviderProfile,
        model: &ModelSpec,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let anchor = format!("{}{}", anchors::MODELS_MODEL_PREFIX, model.id);
        let highlighted = self.highlighted_anchor.as_deref() == Some(anchor.as_str());
        let highlight = highlighted.then(|| self.highlight_layer(theme, &anchor, theme.radii.md));
        let edit_id = model.id.clone();
        let delete_id = model.id.clone();
        let default_provider_id = provider.id.clone();
        let default_model_id = model.id.clone();
        let clear_provider_id = provider.id.clone();
        let is_provider_default = provider.default_model.as_deref() == Some(model.id.as_str());
        let is_global_default = self.global_default_model.as_deref() == Some(model.id.as_str());
        let input_text = model
            .input
            .iter()
            .map(|modality| input_modality_label_zh(*modality))
            .collect::<Vec<_>>()
            .join("、");
        let reasoning_text = if model.reasoning_levels.is_empty() {
            "未声明".to_owned()
        } else {
            model.reasoning_levels.iter().map(|level| level.label_zh()).collect::<Vec<_>>().join("、")
        };
        let mut badges = div().flex().items_center().flex_wrap().gap(theme.spacing.xs);
        badges = badges.child(components::badge(
            theme,
            if model.enabled { "已启用" } else { "已停用" },
            if model.enabled { BadgeTone::Accent } else { BadgeTone::Outline },
        ));
        if is_provider_default {
            badges = badges.child(components::badge(theme, "提供商默认", BadgeTone::Accent));
        }
        if is_global_default {
            badges = badges.child(components::badge(theme, "全局默认", BadgeTone::Accent));
        }
        let mut actions = div().flex_none().flex().items_center().gap(theme.spacing.xs);
        actions = actions.child(
            components::button(
                theme,
                format!("settings-edit-model-{}", model.id),
                "编辑",
                ButtonVariant::Ghost,
            )
            .h(theme.metrics.control)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.start_edit_model(&edit_id);
                this.sync_model_inputs(window, cx);
                cx.notify();
            })),
        );
        if is_provider_default {
            actions = actions.child(
                components::button(
                    theme,
                    format!("settings-clear-provider-default-{}", model.id),
                    "取消提供商默认",
                    ButtonVariant::Ghost,
                )
                .h(theme.metrics.control)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_provider_default_model(&clear_provider_id, None);
                    cx.notify();
                })),
            );
        } else {
            actions = actions.child(
                components::button(
                    theme,
                    format!("settings-set-provider-default-{}", model.id),
                    "设为提供商默认",
                    ButtonVariant::Ghost,
                )
                .h(theme.metrics.control)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_provider_default_model(&default_provider_id, Some(&default_model_id));
                    cx.notify();
                })),
            );
        }
        actions = actions.child(
            components::button(
                theme,
                format!("settings-delete-model-{}", model.id),
                "删除",
                ButtonVariant::Danger,
            )
            .h(theme.metrics.control)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.request_delete_model(&delete_id);
                cx.notify();
            })),
        );
        div()
            .id(format!("settings-model-{}", model.id))
            .relative()
            .when_some(self.active_anchor_probe(&anchor), |row, probe| row.child(probe))
            .anchor_scroll(self.anchor_scroll(&anchor))
            .flex()
            .items_start()
            .justify_between()
            .gap(theme.spacing.md)
            .px(theme.spacing.sm)
            .py(theme.spacing.sm)
            .rounded(theme.radii.md)
            .border_1()
            .border_color(if highlighted { c.accent } else { c.border })
            .bg(c.surface_muted)
            .when_some(highlight, |row, layer| row.child(layer))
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
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.text_primary)
                                    .child(model.name.clone()),
                            )
                            .child(badges),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .font(fonts::mono_font())
                            .text_color(c.text_secondary)
                            .child(format!("模型 ID：{}", model.model_id)),
                    )
                    .child(div().text_size(theme.typography.xs).text_color(c.text_secondary).child(format!(
                        "上下文 {} · 最大输出 {} · 输入：{} · 推理档位：{}",
                        format_token_limit(model.context_window),
                        format_token_limit(model.max_output_tokens),
                        input_text,
                        reasoning_text
                    ))),
            )
            .child(actions)
    }

    fn render_default_model_card(
        &self,
        theme: &Theme,
        kind: DefaultModelKind,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let anchor = kind.anchor();
        let highlighted = self.highlighted_anchor.as_deref() == Some(anchor);
        let current = match kind {
            DefaultModelKind::Global => self.global_default_model.as_ref(),
            DefaultModelKind::Title => self.title_default_model.as_ref(),
            DefaultModelKind::TimelineSummary => self.timeline_summary_default_model.as_ref(),
        };
        let mut choices = div().flex().flex_wrap().gap(theme.spacing.xs);
        choices = choices.child(
            choice_button(
                theme,
                kind.auto_id(),
                kind.auto_label(),
                current.is_none(),
                self.preferences.appearance.reduce_motion,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let _ = match kind {
                    DefaultModelKind::Global => this.set_global_default_model(None),
                    DefaultModelKind::Title => this.set_title_default_model(None),
                    DefaultModelKind::TimelineSummary => this.set_timeline_summary_default_model(None),
                };
                cx.notify();
            })),
        );
        let usable: Vec<&ModelSpec> = self
            .models
            .iter()
            .filter(|model| {
                model.enabled
                    && self
                        .providers
                        .iter()
                        .any(|provider| provider.id == model.provider_id && provider.enabled)
            })
            .collect();
        if usable.is_empty() {
            choices = choices.child(
                div()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child("没有已启用的模型；请先启用提供商与模型。"),
            );
        }
        for model in &usable {
            let selected = current.is_some_and(|id| id == &model.id);
            let provider_name = self
                .providers
                .iter()
                .find(|provider| provider.id == model.provider_id)
                .map(|provider| provider.name.as_str())
                .unwrap_or("未知提供商");
            let model_id = model.id.clone();
            choices = choices.child(
                choice_button(
                    theme,
                    format!("{}-{}", kind.id_prefix(), model.id),
                    format!("{} · {}", model.name, provider_name),
                    selected,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = match kind {
                        DefaultModelKind::Global => this.set_global_default_model(Some(&model_id)),
                        DefaultModelKind::Title => this.set_title_default_model(Some(&model_id)),
                        DefaultModelKind::TimelineSummary => {
                            this.set_timeline_summary_default_model(Some(&model_id))
                        }
                    };
                    cx.notify();
                })),
            );
        }
        let mut body = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .child(
                div().text_size(theme.typography.sm).text_color(c.text_secondary).child(kind.description()),
            )
            .child(choices);
        if let Some(current) = current.map(|id| id.as_str()) {
            let usable_current = self.models.iter().any(|model| {
                model.id == current
                    && model.enabled
                    && self
                        .providers
                        .iter()
                        .any(|provider| provider.id == model.provider_id && provider.enabled)
            });
            if !usable_current {
                let name = self
                    .models
                    .iter()
                    .find(|model| model.id == current)
                    .map(|model| model.name.clone())
                    .unwrap_or_else(|| current.to_owned());
                body = body.child(error_banner(
                    theme,
                    &format!("当前{}「{name}」已停用或不可用，解析时会自动回退。", kind.title()),
                ));
            }
        }
        card(theme)
            .id(kind.card_id())
            .relative()
            .when_some(self.active_anchor_probe(anchor), |card, probe| card.child(probe))
            .anchor_scroll(self.anchor_scroll(anchor))
            .gap(theme.spacing.sm)
            .p(theme.spacing.lg)
            .when_some(
                highlighted.then(|| self.highlight_layer(theme, anchor, theme.radii.lg)),
                |card, layer| card.child(layer),
            )
            .child(card_title_row(theme, kind.title(), Some(kind.tag()), div()))
            .child(body)
    }

    fn render_global_allowlist_card(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let highlighted = self.highlighted_anchor.as_deref() == Some(anchors::MODELS_ALLOWLIST);
        let custom = self.global_allowlist.is_some();
        let mut mode_choices = div().flex().items_center().gap(theme.spacing.xs);
        mode_choices = mode_choices.child(
            choice_button(
                theme,
                "settings-allowlist-all",
                "允许全部模型",
                !custom,
                self.preferences.appearance.reduce_motion,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let _ = this.set_global_allowlist_mode(false);
                cx.notify();
            })),
        );
        mode_choices = mode_choices.child(
            choice_button(
                theme,
                "settings-allowlist-custom",
                "自定义允许列表",
                custom,
                self.preferences.appearance.reduce_motion,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let _ = this.set_global_allowlist_mode(true);
                cx.notify();
            })),
        );
        let mut body = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.sm)
            .child(
                div()
                    .text_size(theme.typography.sm)
                    .text_color(c.text_secondary)
                    .child("限制全局可用模型；工作区允许列表只能在此基础上进一步收窄，不能突破全局列表。"),
            )
            .child(mode_choices);
        if let Some(list) = self.global_allowlist.as_ref() {
            if self.models.is_empty() {
                body = body.child(
                    div()
                        .text_size(theme.typography.xs)
                        .text_color(c.text_muted)
                        .child("还没有模型可加入允许列表；请先添加模型。"),
                );
            } else {
                let mut tags = div().flex().flex_wrap().gap(theme.spacing.xs);
                for model in &self.models {
                    let selected = list.iter().any(|id| id == &model.id);
                    let model_id = model.id.clone();
                    tags = tags.child(
                        tag_button(
                            theme,
                            format!("settings-allowlist-model-{}", model.id),
                            format!("{} {}", if selected { "✓" } else { "＋" }, model.name),
                            selected,
                            self.preferences.appearance.reduce_motion,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let _ = this.toggle_global_allowed_model(&model_id);
                            cx.notify();
                        })),
                    );
                }
                body = body.child(tags);
                if list.is_empty() {
                    body = body.child(error_banner(theme, "当前全局允许列表为空：全局将没有任何可用模型。"));
                }
            }
        }
        card(theme)
            .id("settings-card-global-allowlist")
            .relative()
            .when_some(self.active_anchor_probe(anchors::MODELS_ALLOWLIST), |card, probe| card.child(probe))
            .anchor_scroll(self.anchor_scroll(anchors::MODELS_ALLOWLIST))
            .gap(theme.spacing.sm)
            .p(theme.spacing.lg)
            .when_some(
                highlighted.then(|| self.highlight_layer(theme, anchors::MODELS_ALLOWLIST, theme.radii.lg)),
                |card, layer| card.child(layer),
            )
            .child(card_title_row(
                theme,
                "全局模型允许列表",
                Some(if custom { "自定义" } else { "不限制" }),
                div(),
            ))
            .child(body)
    }

    /// 在后台执行连接测试/模型列表拉取；点击后立即更新为“进行中”并显示结果 banner。
    fn start_provider_probe(&mut self, fetch_models: bool, cx: &mut Context<Self>) {
        let Some(callback) = self.on_provider_models.clone() else {
            let _ = self.begin_provider_probe(fetch_models);
            cx.notify();
            return;
        };
        let Some((base_url, api, api_key)) = self.begin_provider_probe(fetch_models) else {
            cx.notify();
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result =
                cx.background_executor().spawn(async move { callback(&base_url, api, &api_key) }).await;
            let _ = this.update(cx, |this, cx| {
                this.finish_provider_probe(fetch_models, result);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn render_provider_editor(
        &self,
        theme: &Theme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = theme.colors;
        let Some(editor) = self.provider_editor.as_ref() else {
            return div();
        };
        let draft = &editor.draft;
        let title =
            if editor.editing_provider_id.is_some() { "编辑提供商" } else { "添加模型提供商" };
        let name_input = self.inputs.get("provider.name").cloned();
        let url_input = self.inputs.get("provider.base_url").cloned();
        let api_key_input = self.inputs.get("provider.api_key").cloned();
        let cred_input = self.inputs.get("provider.credential_name").cloned();
        let model_id_input = self.inputs.get("provider.model_id").cloned();
        let fetched_models = editor.fetched_models.clone();
        let selected_models = editor.selected_models.clone();
        let probe_message = editor.probe_message.clone();
        let probe_ok = editor.probe_ok;
        let probe_in_progress = editor.probe_in_progress;
        let mut body = div()
            .id("settings-provider-editor-body")
            .debug_selector(|| "settings-modal-body".to_string())
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(theme.spacing.md)
            .p(theme.spacing.xl);
        if let Some(error) = self.form_error.clone() {
            body = body.child(error_banner(theme, &error));
        }
        if let Some(message) = probe_message.clone() {
            let (border, background, icon) = match probe_ok {
                Some(true) => (c.accent, c.accent_soft, Icon::CircleCheck),
                Some(false) => (c.danger, c.danger_soft, Icon::CircleAlert),
                None => (c.accent, c.selected, Icon::LoaderCircle),
            };
            body = body.child(
                div()
                    .id("settings-provider-probe-status")
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .w_full()
                    .px(theme.spacing.md)
                    .py(theme.spacing.sm)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(border)
                    .bg(background)
                    .child(icons::icon(icon).text_color(border))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .child(message),
                    ),
            );
        }
        let mut api_choices = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(2.0))
            .p(px(2.0))
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border)
            .bg(c.surface_muted);
        for api in PROVIDER_APIS {
            let selected = draft.api == api;
            api_choices = api_choices.child(
                div()
                    .id(SharedString::from(format!("settings-provider-api-{}", api.as_str())))
                    .flex_1()
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(theme.spacing.sm)
                    .rounded(theme.radii.sm)
                    .border_1()
                    .border_color(if selected { c.border_strong } else { rgba(0x00000000) })
                    .bg(if selected { c.elevated } else { rgba(0x00000000) })
                    .text_size(theme.typography.xs)
                    .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                    .text_color(if selected { c.text_primary } else { c.text_secondary })
                    .cursor_pointer()
                    .hover(move |style| style.bg(c.hover))
                    .child(provider_api_label_zh(api))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(editor) = this.provider_editor.as_mut() {
                            editor.draft.api = api;
                        }
                        cx.notify();
                    })),
            );
        }
        let mut kind_choices = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(2.0))
            .p(px(2.0))
            .rounded(theme.radii.md)
            .border_1()
            .border_color(c.border)
            .bg(c.surface_muted);
        for kind in CredentialChoice::ALL {
            let selected = draft.credential_kind == kind;
            kind_choices = kind_choices.child(
                div()
                    .id(SharedString::from(format!("settings-provider-credential-kind-{}", kind.label_zh())))
                    .flex_1()
                    .h(px(30.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(theme.spacing.sm)
                    .rounded(theme.radii.sm)
                    .bg(if selected { c.elevated } else { rgba(0x00000000) })
                    .text_size(theme.typography.xs)
                    .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                    .text_color(if selected { c.text_primary } else { c.text_secondary })
                    .cursor_pointer()
                    .hover(move |style| style.bg(c.hover))
                    .child(kind.label_zh())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(editor) = this.provider_editor.as_mut() {
                            editor.draft.credential_kind = kind;
                        }
                        this.form_error = None;
                        this.sync_provider_inputs(window, cx);
                        cx.notify();
                    })),
            );
        }
        let mut model_rows = div().flex().flex_col().gap(px(2.0)).w_full();
        if fetched_models.is_empty() {
            model_rows = model_rows.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(120.0))
                    .px(theme.spacing.md)
                    .text_center()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child("填写连接信息后，点击「获取模型列表」"),
            );
        } else {
            for model_id in fetched_models {
                let selected =
                    selected_models.iter().any(|existing| existing.eq_ignore_ascii_case(&model_id));
                let toggled = model_id.clone();
                let row = div()
                    .id(SharedString::from(format!("settings-provider-model-{model_id}")))
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .w_full()
                    .px(theme.spacing.sm)
                    .py(px(7.0))
                    .rounded(theme.radii.sm)
                    .border_1()
                    .border_color(if selected { c.accent } else { rgba(0x00000000) })
                    .bg(if selected { c.accent_soft } else { rgba(0x00000000) })
                    .text_size(theme.typography.xs)
                    .text_color(if selected { c.text_primary } else { c.text_secondary })
                    .cursor_pointer()
                    .hover(move |style| style.bg(c.hover))
                    .aria_label(if selected { "取消选择模型" } else { "选择模型" })
                    .child(
                        div()
                            .flex_none()
                            .size(px(16.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(if selected { c.accent } else { c.border_strong })
                            .bg(if selected { c.accent } else { c.background })
                            .when(selected, |el| {
                                el.child(icons::icon_sized(Icon::Check, px(11.0)).text_color(c.background))
                            }),
                    )
                    .child(div().flex_1().min_w(px(0.0)).truncate().child(model_id))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(editor) = this.provider_editor.as_mut() {
                            if let Some(index) = editor
                                .selected_models
                                .iter()
                                .position(|existing| existing.eq_ignore_ascii_case(&toggled))
                            {
                                editor.selected_models.remove(index);
                            } else {
                                editor.selected_models.push(toggled.clone());
                            }
                        }
                        cx.notify();
                    }));
                model_rows = model_rows.child(row);
            }
        }
        let enabled = draft.enabled;
        let basics_card = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.md)
            .p(theme.spacing.lg)
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("连接信息"),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_muted)
                            .child("名称用于本机识别；API 类型决定请求协议与模型发现方式。"),
                    ),
            )
            .child(form_input_field(theme, "名称", None, name_input))
            .child(form_field_block(theme, "API 类型", None, api_choices))
            .child(form_input_field(theme, "Base URL", None, url_input))
            .child(form_input_field(
                theme,
                "API Key",
                Some("仅用于本次测试与拉取模型，不会保存到设置"),
                api_key_input,
            ));
        let mut credentials_card = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.md)
            .p(theme.spacing.lg)
            .rounded(theme.radii.lg)
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(theme.typography.sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("凭据引用（可选）"),
                    )
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_muted)
                            .child("只保存引用名，不把密钥写入设置数据库。"),
                    ),
            )
            .child(kind_choices);
        if draft.credential_kind != CredentialChoice::None {
            credentials_card = credentials_card.child(form_input_field(theme, "引用名称", None, cred_input));
        }
        let left_column = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.md)
            .flex_1()
            .min_w(px(0.0))
            .child(basics_card)
            .child(credentials_card);
        let right_column = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.md)
            .w(px(304.0))
            .flex_none()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.spacing.md)
                    .p(theme.spacing.lg)
                    .rounded(theme.radii.lg)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(theme.typography.sm)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child("模型"),
                            )
                            .child(
                                div()
                                    .text_size(theme.typography.xs)
                                    .text_color(c.text_muted)
                                    .child("先测试连接，再勾选要添加的模型或手动填写模型 ID。"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.spacing.xs)
                            .child(
                                components::button(
                                    theme,
                                    "settings-provider-test",
                                    if probe_in_progress { "测试中…" } else { "测试连接" },
                                    ButtonVariant::Secondary,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.start_provider_probe(false, cx))),
                            )
                            .child(
                                components::button(
                                    theme,
                                    "settings-provider-fetch-models",
                                    if probe_in_progress { "获取中…" } else { "获取模型列表" },
                                    ButtonVariant::Secondary,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.start_provider_probe(true, cx))),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .w_full()
                            .child(
                                div()
                                    .text_size(theme.typography.xs)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.text_secondary)
                                    .child(if selected_models.is_empty() {
                                        "可选模型".to_owned()
                                    } else {
                                        format!("可选模型 · 已选 {}", selected_models.len())
                                    }),
                            )
                            .when(!selected_models.is_empty(), |row| {
                                row.child(
                                    div()
                                        .text_size(theme.typography.micro)
                                        .text_color(c.text_muted)
                                        .child("点击右侧模型可切换"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("settings-provider-model-list")
                            .h(px(148.0))
                            .min_h(px(148.0))
                            .flex_none()
                            .overflow_y_scroll()
                            .block_mouse_except_scroll()
                            .p(theme.spacing.xs)
                            .rounded(theme.radii.md)
                            .border_1()
                            .border_color(c.border)
                            .bg(c.background)
                            .child(model_rows),
                    )
                    .child(form_input_field(
                        theme,
                        "手动填写模型 ID",
                        Some("可逗号分隔多个；与上方勾选的模型去重后一并添加"),
                        model_id_input,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.spacing.md)
                    .px(theme.spacing.md)
                    .py(theme.spacing.sm)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(theme.typography.sm)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.text_primary)
                                    .child("启用提供商"),
                            )
                            .child(
                                div()
                                    .text_size(theme.typography.xs)
                                    .text_color(c.text_muted)
                                    .child("停用后不会在模型选择器中出现"),
                            ),
                    )
                    .child(switch_control(theme, "settings-provider-enabled", enabled).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Some(editor) = this.provider_editor.as_mut() {
                                editor.draft.enabled = !editor.draft.enabled;
                            }
                            cx.notify();
                        }),
                    )),
            );
        body = body.child(
            div().flex().items_start().gap(theme.spacing.md).w_full().child(left_column).child(right_column),
        );
        let footer = div()
            .flex_none()
            .debug_selector(|| "settings-modal-footer".to_string())
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.spacing.md)
            .px(theme.spacing.xl)
            .py(theme.spacing.md)
            .border_t_1()
            .border_color(c.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.xs)
                    .child(icons::icon_sized(Icon::Shield, px(13.0)).text_color(c.text_muted))
                    .child(
                        div()
                            .text_size(theme.typography.xs)
                            .text_color(c.text_muted)
                            .child("保存后立即生效 · API Key 仅用于本次连接测试，不会写入设置"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.spacing.sm)
                    .child(
                        components::button(
                            theme,
                            "settings-provider-cancel",
                            "取消",
                            ButtonVariant::Secondary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_provider_editor();
                            cx.notify();
                        })),
                    )
                    .child(
                        components::button(
                            theme,
                            "settings-provider-save",
                            "保存提供商",
                            ButtonVariant::Primary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let _ = this.save_provider();
                            cx.notify();
                        })),
                    ),
            );
        modal_overlay(
            theme,
            div()
                .debug_selector(|| "settings-modal".to_string())
                .relative()
                .when_some(self.probe_canvas("modal"), |modal, probe| modal.child(probe))
                .w(px(780.0))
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
                        .px(theme.spacing.xl)
                        .py(theme.spacing.md)
                        .border_b_1()
                        .border_color(c.border)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(theme.spacing.sm)
                                .child(
                                    div()
                                        .flex_none()
                                        .size(px(32.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(theme.radii.md)
                                        .bg(c.accent_soft)
                                        .child(icons::icon(Icon::Blocks).text_color(c.accent)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.0))
                                        .child(
                                            div()
                                                .text_size(theme.typography.lg)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(c.text_primary)
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_size(theme.typography.xs)
                                                .text_color(c.text_muted)
                                                .child("配置模型服务的连接方式，并选择要启用或导入的模型"),
                                        ),
                                ),
                        )
                        .child(
                            components::icon_button(theme, "settings-provider-editor-close", Icon::X)
                                .aria_label("关闭提供商编辑器")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_provider_editor();
                                    cx.notify();
                                })),
                        ),
                )
                .child(body)
                .child(footer),
        )
    }

    pub(crate) fn render_model_editor(
        &self,
        theme: &Theme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = theme.colors;
        let Some(editor) = self.model_editor.as_ref() else {
            return div();
        };
        let draft = &editor.draft;
        let provider_name = self
            .providers
            .iter()
            .find(|provider| provider.id == editor.provider_id)
            .map(|provider| provider.name.clone())
            .unwrap_or_else(|| "未知提供商".to_owned());
        let title = if editor.editing_model_id.is_some() {
            format!("编辑模型 · {provider_name}")
        } else {
            format!("添加模型 · {provider_name}")
        };
        let name_input = self.inputs.get("model.name").cloned();
        let model_id_input = self.inputs.get("model.model_id").cloned();
        let context_input = self.inputs.get("model.context_window").cloned();
        let max_output_input = self.inputs.get("model.max_output_tokens").cloned();
        let mut body = div()
            .id("settings-model-editor-body")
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
            "显示名称",
            Some("在模型选择器与设置中显示的名称，同一提供商下唯一。"),
            name_input,
        ));
        body = body.child(form_input_field(
            theme,
            "模型 ID",
            Some("发送给提供商的 model 字段；同一提供商下不可重复。"),
            model_id_input,
        ));
        body = body.child(
            div()
                .flex()
                .items_start()
                .gap(theme.spacing.md)
                .w_full()
                .child(div().flex_1().min_w(px(0.0)).child(form_input_field(
                    theme,
                    "上下文窗口",
                    Some("正整数，例如 128000。"),
                    context_input,
                )))
                .child(div().flex_1().min_w(px(0.0)).child(form_input_field(
                    theme,
                    "最大输出 token",
                    Some("正整数，且不能超过上下文窗口。"),
                    max_output_input,
                ))),
        );
        let mut input_tags = div().flex().flex_wrap().gap(theme.spacing.xs);
        for modality in [InputModality::Text, InputModality::Image] {
            let selected = draft.supports_input(modality);
            input_tags = input_tags.child(
                tag_button(
                    theme,
                    format!("settings-model-input-{}", input_modality_label_zh(modality)),
                    input_modality_label_zh(modality),
                    selected,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(editor) = this.model_editor.as_mut() {
                        editor.draft.toggle_input(modality);
                    }
                    cx.notify();
                })),
            );
        }
        body =
            body.child(form_field_block(theme, "输入能力", Some("必须包含文本输入；图片可选。"), input_tags));
        let mut reasoning_tags = div().flex().flex_wrap().gap(theme.spacing.xs);
        for level in ThinkingLevel::ALL {
            let selected = draft.supports_reasoning(level);
            reasoning_tags = reasoning_tags.child(
                tag_button(
                    theme,
                    format!("settings-model-reasoning-{}", level.as_str()),
                    level.label_zh(),
                    selected,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(editor) = this.model_editor.as_mut() {
                        editor.draft.toggle_reasoning(level);
                    }
                    cx.notify();
                })),
            );
        }
        body = body.child(form_field_block(
            theme,
            "推理档位",
            Some("可多选；留空表示此模型未声明推理档位能力。"),
            reasoning_tags,
        ));
        let enabled = draft.enabled;
        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.spacing.md)
                .px(theme.spacing.md)
                .py(theme.spacing.sm)
                .rounded(theme.radii.md)
                .border_1()
                .border_color(c.border)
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
                                .child("启用模型"),
                        )
                        .child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_muted)
                                .child("停用后不会出现在可用模型与默认选择中。"),
                        ),
                )
                .child(switch_control(theme, "settings-model-enabled", enabled).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(editor) = this.model_editor.as_mut() {
                            editor.draft.enabled = !editor.draft.enabled;
                        }
                        cx.notify();
                    },
                ))),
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
                components::button(theme, "settings-model-cancel", "取消", ButtonVariant::Secondary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cancel_model_editor();
                        cx.notify();
                    })),
            )
            .child(
                components::button(theme, "settings-model-save", "保存模型", ButtonVariant::Primary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let _ = this.save_model();
                        cx.notify();
                    })),
            );
        modal_overlay(
            theme,
            div()
                .debug_selector(|| "settings-modal".to_string())
                .relative()
                .when_some(self.probe_canvas("modal"), |modal, probe| modal.child(probe))
                .w(px(640.0))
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
                            components::icon_button(theme, "settings-model-editor-close", Icon::X)
                                .aria_label("关闭模型编辑器")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_model_editor();
                                    cx.notify();
                                })),
                        ),
                )
                .child(body)
                .child(footer),
        )
    }
}
