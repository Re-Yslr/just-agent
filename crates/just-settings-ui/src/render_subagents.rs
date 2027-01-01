//! 配置 → 子代理：启用、默认模型/思考强度、最大嵌套深度与最大并发（全部真实写入 SettingsService）。

use gpui::prelude::*;
use gpui::{Context, Div, div, px};
use just_ui::theme::Theme;

use crate::render::{card, choice_button, divider, section_heading, switch_control, tag_button};
use crate::search::anchors;
use crate::state::{SettingsPage, thinking_level_label_zh};

const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

impl SettingsPage {
    /// 子代理设置子页。
    pub(crate) fn render_subagents_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let reduce_motion = self.preferences.appearance.reduce_motion;

        let enabled_control = switch_control(theme, "settings-subagent-enabled", self.subagents_enabled)
            .aria_label("启用子代理")
            .on_click(cx.listener(|this, _, _, cx| {
                let _ = this.set_subagents_enabled(!this.subagents_enabled);
                cx.notify();
            }));
        let enabled_card = card(theme).child(self.setting_row(
            theme,
            Some(anchors::SUBAGENTS_ENABLED),
            "启用子代理",
            "允许会话派生并行子智能体；关闭后不再接受新的子代理任务，已有会话历史保留。",
            enabled_control,
        ));

        let mut model_buttons =
            div().flex().flex_wrap().items_center().justify_end().gap(theme.spacing.xs).max_w(px(380.0));
        model_buttons = model_buttons.child(
            tag_button(
                theme,
                "settings-subagent-model-inherit",
                "继承当前会话",
                self.subagent_default_model.is_none(),
                reduce_motion,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let _ = this.set_subagent_default_model(None);
                cx.notify();
            })),
        );
        let mut model_ids: Vec<String> =
            self.models.iter().filter(|model| model.enabled).map(|model| model.id.clone()).collect();
        if let Some(current) = self.subagent_default_model.as_deref() {
            if !model_ids.iter().any(|id| id == current) {
                model_ids.push(current.to_owned());
            }
        }
        for model_id in model_ids {
            let label = self
                .models
                .iter()
                .find(|model| model.id == model_id)
                .map(|model| model.name.clone())
                .unwrap_or_else(|| format!("{model_id}（当前不可用）"));
            let selected = self.subagent_default_model.as_deref() == Some(model_id.as_str());
            let click_id = model_id.clone();
            model_buttons = model_buttons.child(
                tag_button(
                    theme,
                    format!("settings-subagent-model-{model_id}"),
                    label,
                    selected,
                    reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_subagent_default_model(Some(click_id.as_str()));
                    cx.notify();
                })),
            );
        }

        let mut thinking_buttons =
            div().flex().flex_wrap().items_center().justify_end().gap(theme.spacing.xs).max_w(px(380.0));
        thinking_buttons = thinking_buttons.child(
            tag_button(
                theme,
                "settings-subagent-thinking-inherit",
                "继承当前会话",
                self.subagent_default_thinking.is_none(),
                reduce_motion,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let _ = this.set_subagent_default_thinking(None);
                cx.notify();
            })),
        );
        for level in THINKING_LEVELS {
            let selected = self.subagent_default_thinking.as_deref() == Some(level);
            thinking_buttons = thinking_buttons.child(
                tag_button(
                    theme,
                    format!("settings-subagent-thinking-{level}"),
                    thinking_level_label_zh(level),
                    selected,
                    reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_subagent_default_thinking(Some(level));
                    cx.notify();
                })),
            );
        }

        let defaults_card = card(theme)
            .child(self.setting_row(
                theme,
                Some(anchors::SUBAGENTS_DEFAULT_MODEL),
                "默认模型",
                "子代理新会话默认使用的模型；选择「继承当前会话」时沿用派生它的父会话模型。",
                model_buttons,
            ))
            .child(divider(theme))
            .child(self.setting_row(
                theme,
                Some(anchors::SUBAGENTS_DEFAULT_THINKING),
                "默认思考强度",
                "子代理新会话默认使用的思考强度；选择「继承当前会话」时沿用父会话当前设置。",
                thinking_buttons,
            ));

        let mut depth_values: Vec<u8> = vec![0, 1, 2, 3];
        if !depth_values.contains(&self.subagents_max_depth) {
            depth_values.push(self.subagents_max_depth);
            depth_values.sort_unstable();
        }
        let mut depth_buttons = div().flex().flex_wrap().items_center().gap(theme.spacing.xs);
        for value in depth_values {
            let label = if value == 0 { "0（禁用）".to_owned() } else { format!("{value} 层") };
            depth_buttons = depth_buttons.child(
                choice_button(
                    theme,
                    format!("settings-subagent-depth-{value}"),
                    label,
                    self.subagents_max_depth == value,
                    reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_subagents_max_depth(value);
                    cx.notify();
                })),
            );
        }
        let depth_card = card(theme).child(self.setting_row(
            theme,
            Some(anchors::SUBAGENTS_MAX_DEPTH),
            "最大嵌套深度",
            "限制子代理继续派生子代理的层数，最多三层；0 表示禁用派生（现有子代理仍可运行）。",
            depth_buttons,
        ));

        let mut concurrent_values: Vec<u8> = vec![2, 4, 8, 16];
        if !concurrent_values.contains(&self.subagents_max_concurrent) {
            concurrent_values.push(self.subagents_max_concurrent);
            concurrent_values.sort_unstable();
        }
        let mut concurrent_buttons = div().flex().flex_wrap().items_center().gap(theme.spacing.xs);
        for value in concurrent_values {
            concurrent_buttons = concurrent_buttons.child(
                choice_button(
                    theme,
                    format!("settings-subagent-concurrent-{value}"),
                    format!("{value} 个"),
                    self.subagents_max_concurrent == value,
                    reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_subagents_max_concurrent(value);
                    cx.notify();
                })),
            );
        }
        let concurrent_card = card(theme).child(self.setting_row(
            theme,
            Some(anchors::SUBAGENTS_MAX_CONCURRENCY),
            "最大并发子代理",
            "同一会话树中同时运行的子代理上限（1–32）；超出时新任务按管理器的并发限制排队或拒绝。",
            concurrent_buttons,
        ));

        div()
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .child(section_heading(
                theme,
                "子代理",
                "配置并行子智能体的默认模型、思考强度与运行边界；这些设置保存在本机设置服务中，作用于之后派生的子代理。",
            ))
            .child(enabled_card)
            .child(defaults_card)
            .child(depth_card)
            .child(concurrent_card)
    }
}
