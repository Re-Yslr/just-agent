//! 真实 GPUI 窗口键盘/布局探针：960×600 的嵌入视图里用 Tab / Shift+Tab / Enter / Space / Escape
//! 验证新外壳（技能 | MCP 页签、窄容器单栏切换、搜索输入、列表行进入详情、添加/分组右栏模式）。

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{
    App, Bounds, FocusHandle, Keystroke, QuitMode, Window, WindowBounds, WindowOptions, prelude::*, px, size,
};
use just_catalog::{Catalog, Scope, ServiceError};
use just_catalog_ui::{
    CatalogLayout, CatalogTab, CatalogUiHost, CatalogView, HostResult, McpRightMode, SkillRightMode,
};
use just_store::SqliteStore;

struct TestHost {
    catalog: Catalog,
    workspace: Mutex<Option<String>>,
    backs: AtomicUsize,
}

impl TestHost {
    fn snapshot(&self) -> HostResult {
        let workspace = self.workspace.lock().unwrap().clone();
        Ok(Some(self.catalog.snapshot(workspace.as_deref())?))
    }
}

impl CatalogUiHost for TestHost {
    fn back(&self) {
        self.backs.fetch_add(1, Ordering::SeqCst);
    }
    fn set_capability_enabled_at(
        &self,
        capability_id: &str,
        scope: &Scope,
        enabled: Option<bool>,
    ) -> HostResult {
        self.catalog.set_capability_enabled_at(capability_id, scope, enabled)?;
        self.snapshot()
    }
    fn switch_workspace(&self, workspace_id: Option<String>) -> HostResult {
        *self.workspace.lock().unwrap() = workspace_id;
        self.snapshot()
    }
    fn refresh(&self, _workspace_id: Option<String>) -> HostResult {
        self.catalog.refresh_all()?;
        self.snapshot()
    }
    fn test_mcp_draft(
        &self,
        draft: &just_catalog::McpServerDraft,
    ) -> Result<just_catalog::McpConnectionStatus, ServiceError> {
        self.catalog.test_mcp_draft(draft)
    }
}

fn send_key(key: &'static str, window: &mut Window, cx: &mut App) -> bool {
    window.dispatch_keystroke(Keystroke::parse(key).expect("valid keystroke"), cx)
}

fn press_tab(times: usize, window: &mut Window, cx: &mut App) {
    for _ in 0..times {
        send_key("tab", window, cx);
    }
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

fn write_skill(root: &Path, name: &str) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {name} 键盘测试技能。\n---\n# {name}\n"),
    )
    .unwrap();
}

#[test]
fn embedded_catalog_keyboard_and_layout_probe_at_960x600() {
    let temp = tempfile::tempdir().unwrap();
    let library = temp.path().join("skills");
    write_skill(&library, "alpha");
    write_skill(&library, "beta");
    let store = SqliteStore::open(temp.path().join("store.sqlite")).unwrap();
    let catalog = Catalog::new(store, library);
    catalog.discover_skills(None).unwrap();
    let docs = catalog
        .add_mcp_server(
            None,
            just_catalog::McpServerDraft {
                name: "docs".into(),
                description: String::new(),
                transport: just_catalog::McpTransport::Stdio(just_catalog::StdioServerConfig {
                    command: "npx".into(),
                    args: vec!["-y".into(), "docs-mcp".into()],
                    env: Default::default(),
                    cwd: None,
                }),
            },
        )
        .unwrap();
    let _ = docs;
    let snapshot = catalog.snapshot(None).unwrap();
    let host = Arc::new(TestHost { catalog, workspace: Mutex::new(None), backs: AtomicUsize::new(0) });
    let report_slot: Rc<RefCell<Option<Report>>> = Rc::new(RefCell::new(None));
    let report_for_app = report_slot.clone();
    gpui_platform::application().with_quit_mode(QuitMode::LastWindowClosed).run(move |cx: &mut App| {
        let _keep = temp;
        let bounds = Bounds::centered(None, size(px(960.0), px(600.0)), cx);
        let report_for_frame = report_for_app.clone();
        let task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Just Agent catalog keyboard probe 960x600".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                let view = cx.new(|_cx| {
                    CatalogView::new(snapshot)
                        .with_theme(just_ui::ThemeMode::Light)
                        .with_embedded(true)
                        .with_host(host)
                });
                let view_for_frame = view.clone();
                window.on_next_frame(move |window, cx| {
                    let mut report = Report::default();
                    let redraw = |window: &mut Window, cx: &mut App| {
                        view_for_frame.update(cx, |_v, cx| cx.notify());
                        window.refresh();
                        window.draw(cx).clear(cx);
                    };
                    redraw(window, cx);
                    let root: FocusHandle = view_for_frame.update(cx, |view, cx| view.focus_handle(cx));
                    report.line(format!(
                        "viewport: {}x{}",
                        window.viewport_size().width,
                        window.viewport_size().height
                    ));

                    // 布局探针：960×600 嵌入视图为窄容器单栏；左栏 320/304，右栏最大 840/760。
                    view_for_frame.update(cx, |view, _| {
                        report.check(
                            view.layout_mode(960.0) == CatalogLayout::Compact,
                            "960px must be compact",
                        );
                        report.check(view.layout_mode(1200.0) == CatalogLayout::Wide, "1200px must be wide");
                        report.check(!view.shows_legacy_scope_nav(), "legacy scope nav must not render");
                        report.check(view.list_column_width() == 320.0, "skill list width 320");
                        report.check(view.detail_max_width() == 840.0, "skill detail max width 840");
                        report.check(view.shows_list_column(960.0), "compact starts on list");
                        report.check(!view.shows_right_panel(960.0), "compact hides right panel initially");
                    });

                    // 1) 分段页签：Tab×2 到 MCP，Enter 切换；Shift+Tab + Enter 切回技能。
                    window.focus(&root, cx);
                    press_tab(2, window, cx);
                    send_key("enter", window, cx);
                    let tab = view_for_frame.update(cx, |view, _| view.tab());
                    report.check(
                        tab == CatalogTab::Mcp,
                        format!("Tab×2+Enter did not switch to MCP tab: {tab:?}"),
                    );
                    redraw(window, cx);
                    send_key("shift-tab", window, cx);
                    send_key("enter", window, cx);
                    let tab = view_for_frame.update(cx, |view, _| view.tab());
                    report.check(
                        tab == CatalogTab::Skill,
                        format!("Shift+Tab+Enter did not switch back: {tab:?}"),
                    );
                    redraw(window, cx);

                    // 2) 搜索输入框（嵌入技能列表：页签×2、刷新×1、工作区下拉×1、工具行×4 -> 第 9 个停靠点）。
                    window.focus(&root, cx);
                    press_tab(9, window, cx);
                    send_key("a", window, cx);
                    send_key("b", window, cx);
                    let search = view_for_frame.update(cx, |view, _| view.search_query().to_string());
                    report.check(
                        search == "ab",
                        format!("typing after Tab-focus into search failed: {search:?}"),
                    );
                    send_key("escape", window, cx);
                    send_key("backspace", window, cx);
                    let search = view_for_frame.update(cx, |view, _| view.search_query().to_string());
                    report.check(
                        search == "a",
                        format!("Backspace after Escape did not edit search: {search:?}"),
                    );
                    view_for_frame.update(cx, |view, _| view.set_search(""));
                    redraw(window, cx);

                    // 3) 列表行（第 11 个停靠点：全部 chip 之后的首行）：Space 与 Enter 都能进入详情。
                    window.focus(&root, cx);
                    press_tab(11, window, cx);
                    send_key("space", window, cx);
                    let selected = view_for_frame
                        .update(cx, |view, _| view.selected_item().map(|item| item.name.clone()));
                    report.check(
                        selected.as_deref() == Some("alpha"),
                        format!("Tab×11+Space did not open detail: {selected:?}"),
                    );
                    redraw(window, cx);
                    view_for_frame.update(cx, |view, _| {
                        report.check(
                            view.shows_right_panel(960.0),
                            "compact shows right panel after selection",
                        );
                        report.check(!view.shows_list_column(960.0), "compact hides list when detail open");
                        view.clear_selection();
                    });
                    redraw(window, cx);
                    window.focus(&root, cx);
                    press_tab(11, window, cx);
                    send_key("enter", window, cx);
                    let selected = view_for_frame
                        .update(cx, |view, _| view.selected_item().map(|item| item.name.clone()));
                    report.check(
                        selected.as_deref() == Some("alpha"),
                        format!("Tab×11+Enter did not open detail: {selected:?}"),
                    );
                    redraw(window, cx);

                    // 4) 添加右栏模式（第 5 个停靠点：页签×2、刷新、工作区下拉 之后是「+ 添加」）。
                    view_for_frame.update(cx, |view, _| view.clear_selection());
                    redraw(window, cx);
                    window.focus(&root, cx);
                    press_tab(5, window, cx);
                    send_key("enter", window, cx);
                    let mode = view_for_frame.update(cx, |view, _| view.skill_mode());
                    report.check(
                        mode == SkillRightMode::Add,
                        format!("Tab×5+Enter did not open Add mode: {mode:?}"),
                    );
                    redraw(window, cx);
                    window.focus(&root, cx);
                    send_key("escape", window, cx);
                    let mode = view_for_frame.update(cx, |view, _| view.skill_mode());
                    report.check(
                        mode == SkillRightMode::Inspect,
                        format!("Escape did not close Add mode: {mode:?}"),
                    );
                    redraw(window, cx);

                    // 5) 分组管理右栏模式（第 7 个停靠点）。
                    window.focus(&root, cx);
                    press_tab(7, window, cx);
                    send_key("enter", window, cx);
                    let open = view_for_frame.update(cx, |view, _| view.group_editor_is_open());
                    report.check(open, "Tab×7+Enter did not open group manager");
                    redraw(window, cx);
                    window.focus(&root, cx);
                    send_key("escape", window, cx);
                    let open = view_for_frame.update(cx, |view, _| view.group_editor_is_open());
                    report.check(!open, "Escape did not close group manager");
                    redraw(window, cx);

                    // 6) MCP 页签：Tab×2 + Enter；MCP 列表行（第 9 个停靠点）Space 打开详情；Esc 返回列表。
                    window.focus(&root, cx);
                    press_tab(2, window, cx);
                    send_key("enter", window, cx);
                    redraw(window, cx);
                    window.focus(&root, cx);
                    press_tab(9, window, cx);
                    send_key("space", window, cx);
                    let selected = view_for_frame
                        .update(cx, |view, _| view.selected_item().map(|item| item.name.clone()));
                    report.check(
                        selected.as_deref() == Some("docs"),
                        format!("MCP Tab×9+Space did not open docs: {selected:?}"),
                    );
                    view_for_frame.update(cx, |view, _| {
                        report.check(
                            view.shows_right_panel(960.0),
                            "MCP compact shows right panel after selection",
                        );
                    });
                    redraw(window, cx);
                    view_for_frame.update(cx, |view, _| view.clear_selection());
                    redraw(window, cx);
                    // 添加服务器（MCP 左栏第 4 个停靠点：页签×2、刷新、添加服务器）。
                    window.focus(&root, cx);
                    press_tab(4, window, cx);
                    send_key("enter", window, cx);
                    let mode = view_for_frame.update(cx, |view, _| view.mcp_mode());
                    report.check(
                        mode == McpRightMode::Create,
                        format!("MCP Tab×4+Enter did not open create wizard: {mode:?}"),
                    );
                    redraw(window, cx);
                    window.focus(&root, cx);
                    send_key("escape", window, cx);
                    let mode = view_for_frame.update(cx, |view, _| view.mcp_mode());
                    report.check(
                        mode == McpRightMode::Inspect,
                        format!("Escape did not close MCP create wizard: {mode:?}"),
                    );

                    report.line(format!("final tab={:?}", view_for_frame.update(cx, |view, _| view.tab())));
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
    let report = report_slot.borrow_mut().take().expect("catalog keyboard probe did not run");
    for line in &report.lines {
        println!("{line}");
    }
    assert!(report.failures.is_empty(), "catalog keyboard probe failures:\n{}", report.failures.join("\n"));
    println!("CATALOG_KEYBOARD_PROBE_OK: {} lines", report.lines.len());
}
