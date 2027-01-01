//! 真实 GPUI 布局测试（960×600）：真实构造 SettingsPage 的 Render、Taffy 布局与 Windows 字体排版，
//! 记录并断言当前 11 个可见分类页面、编辑模态、确认模态、左侧导航选中项滚动可见与全部搜索锚点的布局边界。

use std::cell::RefCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, Entity, IntoElement, Pixels, QuitMode, Render, Window, WindowBounds, WindowOptions,
    point, px, size,
};
use just_contracts::{
    CredentialRef, InputModality, PI_DEFAULT_PROMPT_PRESET_ID, PromptMode, ProviderApi, ThinkingLevel,
};
use just_settings::{ModelInput, PromptPresetInput, ProviderInput, SettingsService};
use just_settings_ui::{
    ArchivedConversationItem, LayoutProbe, SettingsExtensionView, SettingsPage, SettingsSearchItem,
    SettingsSection, slots,
};
use just_store::SqliteStore;

/// 布局探针用的最小扩展视图：验证真实扩展插槽（电脑操控）与自定义 slot 绑定（MCP 页）。
struct ProbeDummyView;

impl Render for ProbeDummyView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        gpui::div().w_full().h(px(36.0)).child("探针扩展视图")
    }
}

const WIDTH: f32 = 960.0;
const HEIGHT: f32 = 600.0;
const EPS: f32 = 0.75;

struct Report {
    lines: Vec<String>,
    failures: Vec<String>,
}

impl Report {
    fn line(&mut self, text: impl Into<String>) {
        self.lines.push(text.into());
    }
    fn check(&mut self, condition: bool, message: impl Into<String>) {
        if !condition {
            self.failures.push(message.into());
        }
    }
    fn bounds_line(&mut self, label: &str, bounds: Option<Bounds<Pixels>>) {
        match bounds {
            Some(b) => self.line(format!(
                "{label}: left={:.2} top={:.2} right={:.2} bottom={:.2} width={:.2} height={:.2}",
                b.left().as_f32(),
                b.top().as_f32(),
                b.right().as_f32(),
                b.bottom().as_f32(),
                b.size.width.as_f32(),
                b.size.height.as_f32()
            )),
            None => self.line(format!("{label}: <missing>")),
        }
    }
}

fn inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
    inner.left() >= outer.left() - px(EPS)
        && inner.top() >= outer.top() - px(EPS)
        && inner.right() <= outer.right() + px(EPS)
        && inner.bottom() <= outer.bottom() + px(EPS)
}

fn seed(service: &SettingsService) {
    service.store().create_workspace("D:/demo/workspace", "演示工作区", true).expect("workspace");
    let provider = service
        .create_provider(
            ProviderInput::new("演示提供商", "https://api.example.com/v1", ProviderApi::OpenAiCompletions)
                .with_api_key_ref(Some(CredentialRef::environment("DEMO_API_KEY"))),
        )
        .expect("provider");
    let model = service
        .create_model(
            &provider.id,
            ModelInput::new("演示模型", "demo-model", 128_000, 16_000)
                .with_input(vec![InputModality::Text, InputModality::Image])
                .with_reasoning_levels(vec![ThinkingLevel::Medium, ThinkingLevel::High]),
        )
        .expect("model");
    service.set_provider_default_model(&provider.id, Some(&model.id)).expect("provider default");
    service.set_global_default_model(Some(&model.id)).expect("global default");
    let mut text = String::new();
    for index in 1..=160 {
        text.push_str(&format!("第 {index} 行：验证提示词长文本在设置页与多行输入框中的布局和滚动行为。\n"));
    }
    service
        .create_prompt_preset(PromptPresetInput {
            name: "长文本预设".to_owned(),
            description: "用于真实布局验证的长文本预设".to_owned(),
            text,
            mode: PromptMode::Append,
        })
        .expect("prompt preset");
}

fn draw(entity: &Entity<SettingsPage>, window: &mut Window, cx: &mut App, frames: usize) {
    for _ in 0..frames {
        window.refresh();
        window.draw(cx).clear(cx);
        entity.update(cx, |_page, cx| cx.notify());
    }
}

fn run_checks(
    entity: &Entity<SettingsPage>,
    window: &mut Window,
    cx: &mut App,
    probe: &LayoutProbe,
) -> Report {
    let mut report = Report { lines: Vec::new(), failures: Vec::new() };
    let viewport = window.viewport_size();
    report.line(format!(
        "viewport: width={:.2} height={:.2}",
        viewport.width.as_f32(),
        viewport.height.as_f32()
    ));
    report.check(
        (viewport.width.as_f32() - WIDTH).abs() < EPS,
        format!("viewport width != {WIDTH}: {}", viewport.width.as_f32()),
    );
    report.check(
        (viewport.height.as_f32() - HEIGHT).abs() < EPS,
        format!("viewport height != {HEIGHT}: {}", viewport.height.as_f32()),
    );

    for section in SettingsSection::ALL {
        entity.update(cx, |page, cx| {
            page.set_active_section(section);
            page.clear_search();
            cx.notify();
        });
        draw(entity, window, cx, 2);
        probe.clear();
        draw(entity, window, cx, 1);
        let root = probe.bounds("root");
        let nav = probe.bounds("nav");
        let scroll = probe.bounds("scroll-viewport");
        let content = probe.bounds("content");
        let nav_scroll = probe.bounds("nav-scroll");
        let nav_active = probe.bounds("nav-active");
        let (nav_offset, nav_max) =
            entity.update(cx, |page, _| (page.nav_scroll_offset_y(), page.nav_scroll_max_offset_y()));
        report.line(format!("section {}:", section.id()));
        report.line(format!("  nav-scroll-offset: {nav_offset:.2} / max {nav_max:.2}"));
        report.bounds_line("  root", root);
        report.bounds_line("  nav", nav);
        report.bounds_line("  nav-scroll", nav_scroll);
        report.bounds_line("  nav-active", nav_active);
        report.bounds_line("  scroll", scroll);
        report.bounds_line("  content", content);
        let Some(root) = root else {
            report.check(false, format!("section {}: missing root probe", section.id()));
            continue;
        };
        let Some(nav) = nav else {
            report.check(false, format!("section {}: missing nav probe", section.id()));
            continue;
        };
        let Some(scroll) = scroll else {
            report.check(false, format!("section {}: missing scroll probe", section.id()));
            continue;
        };
        let Some(content) = content else {
            report.check(false, format!("section {}: missing content probe", section.id()));
            continue;
        };
        report.check(
            inside(root, Bounds { origin: point(px(0.0), px(0.0)), size: size(px(WIDTH), px(HEIGHT)) }),
            format!("section {}: root outside viewport", section.id()),
        );
        report.check(inside(nav, root), format!("section {}: nav outside root", section.id()));
        report.check(inside(scroll, root), format!("section {}: scroll outside root", section.id()));
        report.check(
            content.left() >= scroll.left() - px(EPS) && content.right() <= scroll.right() + px(EPS),
            format!(
                "section {}: content horizontal overflow content={:?} scroll={:?}",
                section.id(),
                content,
                scroll
            ),
        );
        report.check(
            content.size.width.as_f32() <= scroll.size.width.as_f32() + EPS,
            format!(
                "section {}: content width {} > scroll width {}",
                section.id(),
                content.size.width.as_f32(),
                scroll.size.width.as_f32()
            ),
        );
        report.check(
            nav.right().as_f32() <= 225.5,
            format!("section {}: nav width unexpected {}", section.id(), nav.size.width.as_f32()),
        );
        match (nav_scroll, nav_active) {
            (Some(nav_scroll), Some(nav_active)) => {
                report.check(
                    inside(nav_scroll, nav),
                    format!("section {}: nav scroll viewport outside nav", section.id()),
                );
                report.check(
                    inside(nav_active, nav_scroll),
                    format!(
                        "section {}: selected nav item not scrolled into view (active={nav_active:?}, viewport={nav_scroll:?})",
                        section.id()
                    ),
                );
            }
            _ => report.check(
                false,
                format!(
                    "section {}: missing nav probes nav-scroll={} nav-active={}",
                    section.id(),
                    nav_scroll.is_some(),
                    nav_active.is_some()
                ),
            ),
        }
    }

    // 搜索页布局。
    entity.update(cx, |page, cx| {
        page.set_active_section(SettingsSection::Config);
        page.set_search_query("模型");
        cx.notify();
    });
    draw(entity, window, cx, 2);
    probe.clear();
    draw(entity, window, cx, 1);
    let search_scroll = probe.bounds("search-viewport");
    let search_content = probe.bounds("search-content");
    report.line("search page:");
    report.bounds_line("  search-scroll", search_scroll);
    report.bounds_line("  search-content", search_content);
    if let (Some(ss), Some(sc)) = (search_scroll, search_content) {
        report.check(
            inside(ss, Bounds { origin: point(px(0.0), px(0.0)), size: size(px(WIDTH), px(HEIGHT)) }),
            "search-scroll outside viewport",
        );
        report.check(
            sc.left() >= ss.left() - px(EPS) && sc.right() <= ss.right() + px(EPS),
            "search content horizontal overflow",
        );
    } else {
        report.check(false, "missing search page probes");
    }
    entity.update(cx, |page, cx| {
        page.clear_search();
        cx.notify();
    });

    // 编辑模态：provider/model/prompt + confirm。
    let provider_id = entity
        .update(cx, |page, _| page.providers().first().map(|provider| provider.id.clone()))
        .expect("seeded provider");
    let preset_id = entity
        .update(cx, |page, _| {
            page.presets()
                .iter()
                .find(|preset| preset.id != PI_DEFAULT_PROMPT_PRESET_ID)
                .map(|preset| preset.id.clone())
        })
        .expect("seeded preset");
    type ModalOpener = Box<dyn Fn(&mut SettingsPage)>;
    let modal_cases: Vec<(&str, ModalOpener)> = vec![
        ("provider-editor", Box::new(|page| page.start_add_provider())),
        (
            "provider-editor-error",
            Box::new(|page| {
                page.start_add_provider();
                let _ = page.save_provider();
            }),
        ),
        (
            "model-editor",
            Box::new(move |page| {
                page.start_add_model(&provider_id);
            }),
        ),
        (
            "prompt-editor",
            Box::new(move |page| {
                page.start_edit_prompt(&preset_id);
            }),
        ),
        (
            "prompt-editor-error",
            Box::new(move |page| {
                page.start_new_prompt();
                let _ = page.save_prompt();
            }),
        ),
        (
            "confirm-full-access",
            Box::new(|page| {
                let _ = page.select_permission_preset(just_contracts::PermissionPreset::ReadOnly);
                page.request_permission_preset(just_contracts::PermissionPreset::FullAccess);
            }),
        ),
    ];
    for (label, open) in modal_cases {
        entity.update(cx, |page, cx| {
            page.cancel_provider_editor();
            page.cancel_model_editor();
            page.cancel_prompt_editor();
            page.cancel_confirmation();
            page.set_active_section(SettingsSection::Config);
            page.set_config_subpage(just_settings_ui::ConfigSubpage::ModelsProviders);
            open(page);
            cx.notify();
        });
        draw(entity, window, cx, 2);
        probe.clear();
        draw(entity, window, cx, 1);
        let modal = probe.bounds("modal");
        report.line(format!("modal {label}:"));
        report.bounds_line("  modal", modal);
        if let Some(modal) = modal {
            report.check(
                inside(modal, Bounds { origin: point(px(0.0), px(0.0)), size: size(px(WIDTH), px(HEIGHT)) }),
                format!("modal {label}: outside viewport: {modal:?}"),
            );
            report.check(
                modal.left().as_f32() >= 15.0 && modal.top().as_f32() >= 15.0,
                format!("modal {label}: overlay padding violated"),
            );
        } else {
            report.check(false, format!("modal {label}: missing modal probe"));
        }
    }
    entity.update(cx, |page, cx| {
        page.cancel_provider_editor();
        page.cancel_model_editor();
        page.cancel_prompt_editor();
        page.cancel_confirmation();
        cx.notify();
    });

    report
}

/// 每个平台帧执行一步：0 表示导航新锚点，正数表示等待滚动回调与重绘，0 计数表示检查上一帧结果。
#[allow(clippy::too_many_arguments)]
fn anchor_callback(
    entity: Entity<SettingsPage>,
    probe: LayoutProbe,
    items: Rc<Vec<SettingsSearchItem>>,
    index: usize,
    remaining: Option<u8>,
    mut report: Report,
    report_slot: Rc<RefCell<Option<Report>>>,
    window: &mut Window,
    cx: &mut App,
) {
    match remaining {
        None => {
            let item = items[index].clone();
            probe.clear();
            entity.update(cx, |page, cx| {
                page.navigate_to_anchor(item.section, item.id.clone());
                cx.notify();
            });
            let entity_next = entity.clone();
            let probe_next = probe.clone();
            let items_next = items.clone();
            let slot_next = report_slot.clone();
            window.on_next_frame(move |window, cx| {
                anchor_callback(
                    entity_next,
                    probe_next,
                    items_next,
                    index,
                    Some(2),
                    report,
                    slot_next,
                    window,
                    cx,
                );
            });
        }
        Some(remaining) if remaining > 0 => {
            let entity_next = entity.clone();
            let probe_next = probe.clone();
            let items_next = items.clone();
            let slot_next = report_slot.clone();
            window.on_next_frame(move |window, cx| {
                anchor_callback(
                    entity_next,
                    probe_next,
                    items_next,
                    index,
                    Some(remaining - 1),
                    report,
                    slot_next,
                    window,
                    cx,
                );
            });
        }
        Some(_) => {
            let item = &items[index];
            let active = probe.bounds("active-anchor");
            let scroll = probe.bounds("scroll-viewport");
            let highlighted = entity.update(cx, |page, _| page.highlighted_anchor().map(str::to_owned));
            report.check(
                highlighted.as_deref() == Some(item.id.as_str()),
                format!("anchor {}: state not highlighted", item.id),
            );
            match (active, scroll) {
                (Some(active), Some(scroll)) => {
                    let horizontally_visible = active.left() >= scroll.left() - px(EPS)
                        && active.right() <= scroll.right() + px(EPS);
                    let vertically_visible = active.top() >= scroll.top() - px(EPS)
                        && (active.bottom() <= scroll.bottom() + px(EPS)
                            || active.size.height > scroll.size.height);
                    report.check(
                        horizontally_visible,
                        format!(
                            "anchor {}: horizontal outside scroll (active={active:?}, scroll={scroll:?})",
                            item.id
                        ),
                    );
                    report.check(
                        vertically_visible,
                        format!(
                            "anchor {}: not scrolled into view (active={active:?}, scroll={scroll:?})",
                            item.id
                        ),
                    );
                    report.line(format!(
                        "  anchor {}: active top={:.2} bottom={:.2} scroll top={:.2} bottom={:.2} visible={}",
                        item.id,
                        active.top().as_f32(),
                        active.bottom().as_f32(),
                        scroll.top().as_f32(),
                        scroll.bottom().as_f32(),
                        horizontally_visible && vertically_visible
                    ));
                }
                _ => report.check(
                    false,
                    format!(
                        "anchor {}: missing probe active={} scroll={}",
                        item.id,
                        active.is_some(),
                        scroll.is_some()
                    ),
                ),
            }
            if index + 1 < items.len() {
                let next_index = index + 1;
                let next_item = items[next_index].clone();
                probe.clear();
                entity.update(cx, |page, cx| {
                    page.navigate_to_anchor(next_item.section, next_item.id.clone());
                    cx.notify();
                });
                let entity_next = entity.clone();
                let probe_next = probe.clone();
                let items_next = items.clone();
                let slot_next = report_slot.clone();
                window.on_next_frame(move |window, cx| {
                    anchor_callback(
                        entity_next,
                        probe_next,
                        items_next,
                        next_index,
                        Some(2),
                        report,
                        slot_next,
                        window,
                        cx,
                    );
                });
            } else {
                *report_slot.borrow_mut() = Some(report);
                cx.quit();
            }
        }
    }
}

#[test]
fn layout_probe_960x600() {
    let report_slot: Rc<RefCell<Option<Report>>> = Rc::new(RefCell::new(None));
    let report_for_app = report_slot.clone();
    gpui_platform::application().with_quit_mode(QuitMode::LastWindowClosed).run(move |cx: &mut App| {
        let store = SqliteStore::open(":memory:").expect("open in-memory store");
        let service = SettingsService::new(store);
        seed(&service);
        let probe = LayoutProbe::new();
        let probe_for_page = probe.clone();
        let probe_for_checks = probe.clone();
        let report_for_checks = report_for_app.clone();
        let bounds = Bounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx);
        let task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Just Agent layout probe 960x600".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                let entity = cx.new(|_cx| SettingsPage::new(service).with_layout_probe(probe_for_page));
                let computer_view = cx.new(|_cx| ProbeDummyView);
                let mcp_view = cx.new(|_cx| ProbeDummyView);
                let skill_view = cx.new(|_cx| ProbeDummyView);
                entity.update(cx, |page, _| {
                    page.set_archived_conversations(vec![
                        ArchivedConversationItem::new(
                            "probe-conv-1",
                            "一个很长的已归档对话标题用于验证列表在 960 宽度下不会横向溢出",
                        )
                        .with_workspace_name("演示工作区")
                        .with_archived_at_label("2026-01-02 10:00")
                        .with_status_label("已归档"),
                        ArchivedConversationItem::new("probe-conv-2", "短标题已归档对话"),
                    ]);
                    page.register_extension(
                        SettingsExtensionView::new(slots::COMPUTER_USE, "真实电脑操控视图", computer_view)
                            .with_description("由布局探针注入的电脑操控扩展视图，验证 slot 挂载。"),
                    );
                    page.register_extension(
                        SettingsExtensionView::new("probe.mcp", "宿主 MCP 目录", mcp_view)
                            .with_section(SettingsSection::McpServers)
                            .with_description("由布局探针注入并显式绑定到 MCP 服务器页的扩展视图。"),
                    );
                    page.register_extension(SettingsExtensionView::new(
                        slots::SKILL_MCP,
                        "技能与 MCP",
                        skill_view,
                    ));
                });
                let entity_for_checks = entity.clone();
                window.on_next_frame(move |window, cx| {
                    let mut report = run_checks(&entity_for_checks, window, cx, &probe_for_checks);
                    let items = entity_for_checks.update(cx, |page, _| page.search_index());
                    report.line(format!("anchor cases: {}", items.len()));
                    if items.is_empty() {
                        *report_for_checks.borrow_mut() = Some(report);
                        cx.quit();
                    } else {
                        let entity_next = entity_for_checks.clone();
                        let probe_next = probe_for_checks.clone();
                        let slot_next = report_for_checks.clone();
                        let items = Rc::new(items);
                        window.on_next_frame(move |window, cx| {
                            anchor_callback(
                                entity_next,
                                probe_next,
                                items,
                                0,
                                None,
                                report,
                                slot_next,
                                window,
                                cx,
                            );
                        });
                    }
                });
                window.refresh();
                entity
            },
        );
        task.detach_and_log_err(cx);
        cx.refresh_windows();
    });
    let report = report_slot.borrow_mut().take();
    match report {
        Some(report) => {
            for line in &report.lines {
                println!("{line}");
            }
            assert!(report.failures.is_empty(), "layout probe failures:\n{}", report.failures.join("\n"));
            println!("LAYOUT_PROBE_OK: {} lines recorded at {:.0}x{:.0}", report.lines.len(), WIDTH, HEIGHT);
        }
        None => panic!("LAYOUT_PROBE_FAIL: probe did not run"),
    }
}
