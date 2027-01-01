//! 权限页面：三预设说明与全局默认切换、每工作区模型允许列表。

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, Stateful, div, px};
use just_contracts::PermissionPreset;
use just_ui::components::{self, BadgeTone};
use just_ui::theme::Theme;

use crate::render::{card, card_title_row, choice_button, divider, section_heading};
use crate::search::anchors;
use crate::state::SettingsPage;
use crate::types::permission_preset_behavior_zh;

impl SettingsPage {
    pub(crate) fn render_permissions_section(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let c = theme.colors;
        let mut presets = div().flex().flex_col();
        let mut rows = Vec::new();
        for preset in
            [PermissionPreset::ReadOnly, PermissionPreset::WorkspaceWrite, PermissionPreset::FullAccess]
        {
            let selected = self.default_permission == preset;
            let anchor = match preset {
                PermissionPreset::ReadOnly => anchors::PERMISSIONS_READ_ONLY,
                PermissionPreset::WorkspaceWrite => anchors::PERMISSIONS_WORKSPACE_WRITE,
                PermissionPreset::FullAccess => anchors::PERMISSIONS_FULL_ACCESS,
            };
            // description_zh() already starts with the preset label; avoid "只读 · 只读：…".
            let title = format!("{}（{}）", preset.description_zh(), preset.pi_permission());
            let description = permission_preset_behavior_zh(preset);
            let control = choice_button(
                theme,
                format!("settings-permission-preset-{}", preset.pi_permission()),
                if selected { "当前默认" } else { "设为默认" },
                selected,
                self.preferences.appearance.reduce_motion,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.request_permission_preset(preset);
                cx.notify();
            }));
            rows.push((anchor, title, description, control));
        }
        for (index, (anchor, title, description, control)) in rows.into_iter().enumerate() {
            if index > 0 {
                presets = presets.child(divider(theme));
            }
            presets = presets.child(self.setting_row(theme, Some(anchor), title, description, control));
        }
        let default_highlighted = self.highlighted_anchor.as_deref() == Some(anchors::PERMISSIONS_DEFAULT);
        let default_card = card(theme)
            .id("settings-card-permission-default")
            .relative()
            .when_some(self.active_anchor_probe(anchors::PERMISSIONS_DEFAULT), |card, probe| {
                card.child(probe)
            })
            .anchor_scroll(self.anchor_scroll(anchors::PERMISSIONS_DEFAULT))
            .gap(theme.spacing.sm)
            .p(theme.spacing.lg)
            .when_some(
                default_highlighted.then(|| {
                    self.highlight_layer(theme, anchors::PERMISSIONS_DEFAULT, theme.radii.lg)
                }),
                |card, layer| card.child(layer),
            )
            .child(card_title_row(
                theme,
                "全局默认权限",
                Some(self.default_permission.label_zh()),
                div()
                    .text_size(theme.typography.xs)
                    .text_color(c.text_muted)
                    .child("只影响之后创建的会话"),
            ))
            .child(
                div()
                    .px(theme.spacing.md)
                    .pb(theme.spacing.xs)
                    .text_size(theme.typography.sm)
                    .text_color(c.text_secondary)
                    .child("权限预设决定文件写入边界、命令/网络审批策略与默认询问行为。修改全局默认不会追溯改变已有会话；已有会话以自身记录的权限为准。"),
            )
            .child(presets);

        let mut page = div()
            .flex()
            .flex_col()
            .gap(theme.spacing.lg)
            .child(section_heading(
                theme,
                "权限",
                "选择全局默认权限预设，并为每个工作区收窄模型允许列表。高风险切换需要明确确认；本页不触发任何真实工具。",
            ))
            .child(default_card)
            .child(self.render_workspace_allowlists(theme, cx));
        if self.default_permission == PermissionPreset::FullAccess {
            page = page.child(
                div()
                    .px(theme.spacing.md)
                    .py(theme.spacing.sm)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.danger)
                    .bg(c.danger_soft)
                    .text_size(theme.typography.xs)
                    .text_color(c.text_primary)
                    .child("当前全局默认是完全访问：新会话默认不弹审批且可读写任意位置。若不需要最高权限，建议改为只读或工作区可写。"),
            );
        }
        page
    }

    fn render_workspace_allowlists(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let c = theme.colors;
        let highlighted =
            self.highlighted_anchor.as_deref() == Some(anchors::PERMISSIONS_WORKSPACE_ALLOWLISTS);
        let mut body = div().flex().flex_col().gap(theme.spacing.sm).child(
            div()
                .text_size(theme.typography.sm)
                .text_color(c.text_secondary)
                .child("工作区允许列表只能收窄全局可用模型，不能突破全局允许列表。继承全局时等同使用全局允许集合；自定义后可在所选模型范围内进一步勾选。"),
        );
        if self.global_allowlist.as_ref().is_some_and(|list| list.is_empty()) {
            body = body.child(
                div()
                    .px(theme.spacing.md)
                    .py(theme.spacing.sm)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface_muted)
                    .text_size(theme.typography.xs)
                    .text_color(c.text_secondary)
                    .child("全局模型允许列表当前为空：所有工作区都没有可用模型。请先在「模型与提供商」中调整全局允许列表。"),
            );
        }
        if self.workspaces.is_empty() {
            body = body.child(
                div()
                    .px(theme.spacing.md)
                    .py(theme.spacing.lg)
                    .rounded(theme.radii.md)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface_muted)
                    .text_size(theme.typography.sm)
                    .text_color(c.text_muted)
                    .child("尚无工作区。创建工作区后，可在这里为每个工作区配置模型允许列表。"),
            );
        }
        for workspace in &self.workspaces {
            let workspace_anchor = format!("{}{}", anchors::PERMISSIONS_WORKSPACE_PREFIX, workspace.id);
            let workspace_highlighted = self.highlighted_anchor.as_deref() == Some(workspace_anchor.as_str());
            let custom = self.workspace_allowlists.get(&workspace.id).is_some_and(|value| value.is_some());
            let inherit_id = workspace.id.clone();
            let custom_id = workspace.id.clone();
            let mut mode_row = div().flex().items_center().gap(theme.spacing.xs);
            mode_row = mode_row.child(
                choice_button(
                    theme,
                    format!("settings-workspace-inherit-{}", workspace.id),
                    "继承全局",
                    !custom,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_workspace_allowlist_inherit(&inherit_id);
                    cx.notify();
                })),
            );
            mode_row = mode_row.child(
                choice_button(
                    theme,
                    format!("settings-workspace-custom-{}", workspace.id),
                    "自定义允许列表",
                    custom,
                    self.preferences.appearance.reduce_motion,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.set_workspace_allowlist_custom(&custom_id);
                    cx.notify();
                })),
            );
            let state_badge = if custom {
                let count = self.workspace_allowlist(&workspace.id).map(|ids| ids.len()).unwrap_or(0);
                format!("自定义 · {count} 个")
            } else {
                "继承全局".to_owned()
            };
            let mut block = div()
                .id(format!("settings-workspace-allowlist-{}", workspace.id))
                .relative()
                .when_some(self.active_anchor_probe(&workspace_anchor), |block, probe| block.child(probe))
                .anchor_scroll(self.anchor_scroll(&workspace_anchor))
                .flex()
                .flex_col()
                .gap(theme.spacing.sm)
                .p(theme.spacing.md)
                .rounded(theme.radii.md)
                .border_1()
                .border_color(if workspace_highlighted { c.accent } else { c.border })
                .bg(c.surface_muted)
                .when_some(
                    workspace_highlighted
                        .then(|| self.highlight_layer(theme, &workspace_anchor, theme.radii.md)),
                    |block, layer| block.child(layer),
                )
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
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c.text_primary)
                                        .child(workspace.display_name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(theme.typography.xs)
                                        .text_color(c.text_muted)
                                        .child(workspace.path.clone()),
                                ),
                        )
                        .child(components::badge(
                            theme,
                            state_badge,
                            if custom { BadgeTone::Accent } else { BadgeTone::Outline },
                        )),
                )
                .child(mode_row);
            if custom {
                let selectable = self.workspace_selectable_model_ids(&workspace.id);
                let current: Vec<String> =
                    self.workspace_allowlist(&workspace.id).map(|ids| ids.to_vec()).unwrap_or_default();
                if selectable.is_empty() {
                    block = block.child(div().text_size(theme.typography.xs).text_color(c.text_muted).child(
                        "全局允许列表为空或没有可用模型；当前自定义列表不会生效。请先调整全局允许列表。",
                    ));
                } else {
                    let mut tags = div().flex().flex_wrap().gap(theme.spacing.xs);
                    for model_id in selectable {
                        let model = self.models.iter().find(|model| model.id == model_id);
                        let Some(model) = model else { continue };
                        let selected = current.iter().any(|id| id == &model.id);
                        let name = model.name.clone();
                        let workspace_id = workspace.id.clone();
                        let toggle_model_id = model.id.clone();
                        tags = tags.child(
                            crate::render::tag_button(
                                theme,
                                format!("settings-workspace-model-{}-{}", workspace.id, model.id),
                                format!("{} {}", if selected { "✓" } else { "＋" }, name),
                                selected,
                                self.preferences.appearance.reduce_motion,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.toggle_workspace_allowed_model(&workspace_id, &toggle_model_id);
                                cx.notify();
                            })),
                        );
                    }
                    block = block.child(tags);
                    if current.is_empty() {
                        block = block.child(
                            div()
                                .text_size(theme.typography.xs)
                                .text_color(c.text_muted)
                                .child("当前自定义列表为空：此工作区没有可用模型。"),
                        );
                    }
                }
            }
            body = body.child(block);
        }
        card(theme)
            .id("settings-card-workspace-allowlists")
            .relative()
            .when_some(self.active_anchor_probe(anchors::PERMISSIONS_WORKSPACE_ALLOWLISTS), |card, probe| {
                card.child(probe)
            })
            .anchor_scroll(self.anchor_scroll(anchors::PERMISSIONS_WORKSPACE_ALLOWLISTS))
            .gap(theme.spacing.sm)
            .p(theme.spacing.lg)
            .when_some(
                highlighted.then(|| {
                    self.highlight_layer(theme, anchors::PERMISSIONS_WORKSPACE_ALLOWLISTS, theme.radii.lg)
                }),
                |card, layer| card.child(layer),
            )
            .child(card_title_row(
                theme,
                "工作区模型允许列表",
                Some("按工作区收窄"),
                div().text_size(theme.typography.xs).text_color(c.text_muted).child("继承或自定义"),
            ))
            .child(body)
    }
}
