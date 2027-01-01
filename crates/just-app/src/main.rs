#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Just Agent desktop shell entry point (JA-10 real vertical slice).
//!
//! Opens a real native GPUI window with the Just Agent navigation shell: workspaces,
//! independent conversations and the real chat view wired to `just-session`.

use just_app::app::{
    AppModalKind, AppUiState, CenterView, JustAgentApp, bind_app_keys, build_orchestrator, default_data_dir,
};

use gpui::prelude::*;
use gpui::{App, Bounds, QuitMode, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use gpui_platform::application;
use just_chat_ui::{ChatUiModel, ContentBlock, friendly_tool_name, parse_code_blocks, tool_status_label_zh};
use just_contracts::PermissionPreset;
use just_session::ToolStatus;
use just_settings_ui::SettingsSection;
use just_ui::fonts;
use just_ui::shell::{REVIEW_PANEL_WIDTH, ReviewTab, SIDEBAR_WIDTH, ShellState};
use just_ui::theme::{Theme, ThemeMode, contrast_ratio};
use just_workbench_ui::{TimelineTab, TimelineUiState};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

/// Default window size in logical pixels.
pub const DEFAULT_WINDOW_WIDTH: f32 = 1280.0;
pub const DEFAULT_WINDOW_HEIGHT: f32 = 820.0;
/// Minimum supported window size in logical pixels.
pub const MIN_WINDOW_WIDTH: f32 = 960.0;
pub const MIN_WINDOW_HEIGHT: f32 = 600.0;

const HELP: &str = "\
Just Agent — 真实会话纵切与聊天界面（JA-10）

用法：
  cargo run -p just-app [选项]

选项：
  --theme light|dark|smoke   初始外观（默认深色）；smoke 从深色起每 1.5 秒自动切换
  --data-dir <路径>          覆盖应用数据目录（默认 %LOCALAPPDATA%/Just）
  --plugins-dir <路径>       覆盖工作流插件目录（默认 <data-dir>/plugins 或 JUST_AGENT_PLUGIN_DIR）
  --self-check               不创建窗口，检查根视图状态与主题 token 后退出（CI 用）
  -h, --help                 显示本帮助

运行说明：
    模型调用使用内置的原生 Rust 内核，不再需要 pi/Node 运行时。
    未配置模型时界面仍可打开；发送消息会显示可读错误而不会崩溃。

快捷键：
  Ctrl+B                     收起/展开左侧栏
  Ctrl+Shift+L               切换浅色/深色
  Enter（输入框）发送消息；等待 input/editor 追问时提交回答；运行中/待审批时忽略输入
  Esc                        关闭模态，其次关闭设置/审阅面板";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOptions {
    pub theme: ThemeMode,
    pub smoke: bool,
    pub self_check: bool,
    pub help: bool,
    pub data_dir: Option<PathBuf>,
    pub plugins_dir: Option<PathBuf>,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Dark,
            smoke: false,
            self_check: false,
            help: false,
            data_dir: None,
            plugins_dir: None,
        }
    }
}

fn set_theme_value(value: &str, options: &mut CliOptions) -> Result<(), String> {
    match value {
        "light" => {
            options.theme = ThemeMode::Light;
            options.smoke = false;
        }
        "dark" => {
            options.theme = ThemeMode::Dark;
            options.smoke = false;
        }
        "smoke" => {
            options.theme = ThemeMode::Dark;
            options.smoke = true;
        }
        other => {
            return Err(format!("无效的 --theme 值：{other}（可用：light、dark、smoke）"));
        }
    }
    Ok(())
}

/// Parse arguments excluding argv[0]. Pure, so it is unit tested.
pub fn parse_args<I>(args: I) -> Result<CliOptions, String>
where
    I: IntoIterator<Item = String>,
{
    let mut options = CliOptions::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--self-check" => options.self_check = true,
            "-h" | "--help" => options.help = true,
            "--theme" => {
                let value =
                    iter.next().ok_or_else(|| "--theme 需要一个值（light、dark、smoke）".to_string())?;
                set_theme_value(&value, &mut options)?;
            }
            other if other.starts_with("--theme=") => {
                set_theme_value(&other["--theme=".len()..], &mut options)?;
            }
            "--data-dir" => {
                let value = iter.next().ok_or_else(|| "--data-dir 需要一个路径".to_string())?;
                if value.trim().is_empty() {
                    return Err("--data-dir 路径不能为空".to_string());
                }
                options.data_dir = Some(PathBuf::from(value));
            }
            other if other.starts_with("--data-dir=") => {
                let value = &other["--data-dir=".len()..];
                if value.trim().is_empty() {
                    return Err("--data-dir 路径不能为空".to_string());
                }
                options.data_dir = Some(PathBuf::from(value));
            }
            "--plugins-dir" => {
                let value = iter.next().ok_or_else(|| "--plugins-dir 需要一个路径".to_string())?;
                if value.trim().is_empty() {
                    return Err("--plugins-dir 路径不能为空".to_string());
                }
                options.plugins_dir = Some(PathBuf::from(value));
            }
            other if other.starts_with("--plugins-dir=") => {
                let value = &other["--plugins-dir=".len()..];
                if value.trim().is_empty() {
                    return Err("--plugins-dir 路径不能为空".to_string());
                }
                options.plugins_dir = Some(PathBuf::from(value));
            }
            other => return Err(format!("未知参数：{other}（使用 --help 查看用法）")),
        }
    }
    Ok(options)
}

/// Check the root navigation state, design tokens and chat pure model without any UI
/// environment, GPU, window server, pi process or user data access. Used by CI via --self-check.
pub fn run_self_check() -> Result<(), String> {
    // JA-01 壳默认值/键盘切换仍作为设计基线检查（仅 just-ui 纯状态，不创建窗口）。
    let mut shell = ShellState::default();
    if shell.theme != ThemeMode::Dark {
        return Err("默认主题应为深色".to_string());
    }
    if !shell.sidebar_open || shell.review_open || shell.settings_open || shell.modal_open {
        return Err("默认壳状态不正确（侧栏展开、审阅默认收起、无设置/模态）".to_string());
    }
    shell.toggle_sidebar();
    if shell.sidebar_open {
        return Err("Ctrl+B 对应的侧栏切换未生效".to_string());
    }
    shell.toggle_sidebar();
    shell.toggle_review();
    if !shell.review_open || shell.review_tab != ReviewTab::Session {
        return Err("审阅面板展开/默认 tab 不正确".to_string());
    }
    shell.open_modal();
    if !shell.modal_open || !shell.dismiss_top_layer() || shell.modal_open {
        return Err("Esc 关闭模态的状态转换不正确".to_string());
    }

    // JA-10 根视图纯状态：默认深色、侧栏展开、审阅收起、设置关闭、未选工作区空态。
    let mut ui = AppUiState::default();
    if ui.theme != ThemeMode::Dark
        || !ui.sidebar_open
        || ui.review_open
        || ui.settings_open
        || ui.modal.is_some()
    {
        return Err("根视图默认状态不正确（深色/侧栏展开/审阅收起/设置关闭）".to_string());
    }
    if ui.selected_workspace_id.is_some() || ui.selected_conversation_id.is_some() {
        return Err("启动时不应自动选中工作区或对话（应显示未选工作区空态）".to_string());
    }
    if ui.center_view != CenterView::Conversation {
        return Err("启动时中央工作区应默认显示对话视图".to_string());
    }
    ui.set_center_view(CenterView::Map);
    if ui.center_view != CenterView::Map {
        return Err("中央工作区切换到地图视图失败".to_string());
    }
    ui.set_center_view(CenterView::Conversation);
    if ui.center_empty_copy(false, false).0 != "还没有工作区" {
        return Err("无工作区空态文案不正确".to_string());
    }
    ui.select_workspace(Some("ws-check".to_string()));
    if ui.center_empty_copy(true, false).0 != "这个工作区还没有对话" {
        return Err("新工作区空态文案不正确".to_string());
    }
    if ui.center_empty_copy(true, true).0 != "选择一个对话" {
        return Err("已有对话但未选择时的空态文案不正确".to_string());
    }
    ui.select_conversation(Some("conv-check".to_string()));
    if ui.selected_conversation_id.is_none() {
        return Err("选择对话状态未生效".to_string());
    }
    ui.toggle_review();
    if !ui.review_open || ui.review_tab != ReviewTab::Session {
        return Err("审阅面板默认 tab 不正确".to_string());
    }
    ui.open_modal(AppModalKind::NewWorkspace);
    if !ui.dismiss_top_layer() || ui.modal.is_some() {
        return Err("Esc 关闭模态的状态转换不正确".to_string());
    }
    ui.open_settings();
    if !ui.settings_open || !ui.dismiss_top_layer() || ui.settings_open {
        return Err("设置页打开/关闭状态不正确".to_string());
    }
    if !ui.dismiss_top_layer() || ui.review_open {
        return Err("Esc 关闭审阅面板的状态转换不正确".to_string());
    }
    if AppModalKind::NewWorkspace.title_zh() != "新建工作区"
        || AppModalKind::RenameConversation.title_zh() != "重命名对话"
        || AppModalKind::DeleteConversation.title_zh() != "删除对话"
        || AppModalKind::StartWorkflow.title_zh() != "启动工作流"
    {
        return Err("根视图模态文案不正确".to_string());
    }

    // 聊天纯模型：默认权限、工具卡中文标签、围栏代码块、错误占位。
    if PermissionPreset::default() != PermissionPreset::FullAccess {
        return Err("默认权限预设应为完全访问".to_string());
    }
    if friendly_tool_name("bash") != "执行命令" {
        return Err("工具卡中文标签不正确".to_string());
    }
    if tool_status_label_zh(ToolStatus::Running) != "运行中" {
        return Err("工具状态中文标签不正确".to_string());
    }
    let blocks = parse_code_blocks("```rust\nfn main() {}\n```");
    if blocks.len() != 1
        || !matches!(&blocks[0], ContentBlock::Code { language: Some(lang), code } if lang == "rust" && code == "fn main() {}")
    {
        return Err("围栏代码块解析结果不正确".to_string());
    }
    let unavailable = ChatUiModel::unavailable("conv-check", "示例错误");
    if unavailable.error_banner.as_deref() != Some("示例错误")
        || unavailable.composer_mode() != just_chat_ui::ComposerMode::Normal
    {
        return Err("聊天不可用占位模型不正确".to_string());
    }
    if !fonts::ui_font().family.as_ref().contains("YaHei") {
        return Err("中文字体栈不正确".to_string());
    }

    let review_labels: Vec<&str> = ReviewTab::ALL.iter().map(|tab| tab.label_zh()).collect();
    if review_labels != ["会话", "审阅", "文件", "时间线", "侧边对话"] {
        return Err(format!("审阅 tabs 文案不正确：{review_labels:?}"));
    }
    let settings_labels: Vec<&str> = SettingsSection::ALL.iter().map(|s| s.label_zh()).collect();
    if settings_labels
        != [
            "常规",
            "外观",
            "配置",
            "个性化",
            "环境",
            "电脑操控",
            "已归档对话",
            "通知",
            "技能与插件",
            "钩子与扩展",
            "关于",
        ]
    {
        return Err(format!("设置分类文案不正确：{settings_labels:?}"));
    }
    let light = Theme::light();
    let dark = Theme::dark();
    for theme in [&light, &dark] {
        if contrast_ratio(theme.colors.text_primary, theme.colors.background) < 7.0 {
            return Err(format!("{:?} 主题主文本对比度不足", theme.mode));
        }
        if contrast_ratio(theme.colors.text_secondary, theme.colors.background) < 4.5 {
            return Err(format!("{:?} 主题次文本对比度不足", theme.mode));
        }
        if theme.typography.base <= px(0.0) || theme.radii.md <= px(0.0) || theme.motion.fast().is_zero() {
            return Err(format!("{:?} 主题 token 不完整", theme.mode));
        }
        for (name, color) in [
            ("success", theme.colors.success),
            ("warning", theme.colors.warning),
            ("info", theme.colors.info),
        ] {
            if contrast_ratio(color, theme.colors.background) < 4.5 {
                return Err(format!("{:?} 主题语义色 {name} 对比度不足", theme.mode));
            }
        }
        if contrast_ratio(theme.colors.success, theme.colors.success_soft) < 3.0
            || contrast_ratio(theme.colors.warning, theme.colors.warning_soft) < 3.0
            || contrast_ratio(theme.colors.info, theme.colors.info_soft) < 3.0
        {
            return Err(format!("{:?} 主题语义徽标对比度不足", theme.mode));
        }
    }
    let timeline_state = TimelineUiState::default();
    if timeline_state.tab != TimelineTab::Tasks
        || timeline_state.filter != just_workbench_ui::TaskFilter::All
        || timeline_state.collapse_mode != just_workbench_ui::CollapseMode::Stage
    {
        return Err("任务时间线默认 UI 状态不正确（任务页/全部/主任务折叠）".to_string());
    }
    if SIDEBAR_WIDTH + REVIEW_PANEL_WIDTH > MIN_WINDOW_WIDTH {
        return Err("最小窗口宽度无法容纳左栏与审阅面板".to_string());
    }
    if DEFAULT_WINDOW_WIDTH < MIN_WINDOW_WIDTH || DEFAULT_WINDOW_HEIGHT < MIN_WINDOW_HEIGHT {
        return Err("默认窗口尺寸小于最小尺寸".to_string());
    }
    // JA-32 工单 02：技能与连接器设置页的纯状态与首次迁移向导文案自检。
    if AppModalKind::CatalogMigration.title_zh() != "迁移技能与连接器" {
        return Err("迁移向导模态标题不正确".to_string());
    }
    let snapshot = just_catalog::CatalogSnapshot::default();
    let catalog_view = just_catalog_ui::CatalogView::new(snapshot.clone());
    if catalog_view.tab() != just_catalog_ui::CatalogTab::Skill
        || catalog_view.pane() != just_catalog_ui::CatalogPane::Discover
        || catalog_view.is_embedded()
    {
        return Err("技能与连接器视图默认状态不正确（技能 / 发现技能 / 非嵌入）".to_string());
    }
    let embedded_view = just_catalog_ui::CatalogView::new(snapshot.clone()).with_embedded(true);
    if !embedded_view.is_embedded() {
        return Err("技能与连接器视图嵌入标记未生效".to_string());
    }
    let reduced_view =
        just_catalog_ui::CatalogView::new(snapshot).with_reduce_motion(true).with_loading(true);
    if !reduced_view.is_loading() || reduced_view.reveal_spec(just_ui::MotionSpeed::Fast, 2.0).is_some() {
        return Err("技能与连接器视图加载态或 reduce_motion 处理不正确".to_string());
    }
    Ok(())
}

fn run_gui(options: CliOptions) {
    let initial_theme = options.theme;
    let smoke = options.smoke;
    // Debug-only visual-review helpers: a scenario name and an optional window size.
    // They never exist in release builds and never touch business state.
    #[cfg(debug_assertions)]
    let dev_scenario: Option<String> =
        std::env::var("JUST_AGENT_UI_SCENARIO").ok().filter(|value| !value.trim().is_empty());
    #[cfg(debug_assertions)]
    let dev_size: Option<(f32, f32)> = std::env::var("JUST_AGENT_UI_SIZE").ok().and_then(|value| {
        let (width, height) = value.split_once('x')?;
        Some((width.trim().parse().ok()?, height.trim().parse().ok()?))
    });
    #[cfg(not(debug_assertions))]
    let dev_size: Option<(f32, f32)> = None;
    let (window_width, window_height) = dev_size.unwrap_or((DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT));
    let data_dir = options.data_dir.clone().unwrap_or_else(default_data_dir);
    let plugins_dir = options
        .plugins_dir
        .clone()
        .or_else(|| std::env::var_os("JUST_AGENT_PLUGIN_DIR").map(PathBuf::from))
        .unwrap_or_else(|| data_dir.join("plugins"));
    application().with_quit_mode(QuitMode::LastWindowClosed).run(move |cx: &mut App| {
        bind_app_keys(cx);
        let orchestrator = match build_orchestrator(&data_dir) {
            Ok(orchestrator) => orchestrator,
            Err(err) => {
                eprintln!("Just Agent 启动失败：{err}");
                cx.quit();
                return;
            }
        };
        let bounds = Bounds::centered(None, size(px(window_width), px(window_height)), cx);
        let data_dir_for_window = data_dir.clone();
        let plugins_dir_for_window = plugins_dir.clone();
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // Borderless window with a self-drawn titlebar (drag area + min/max/close
                // controls live in JustAgentApp::render_titlebar). Windows keeps the resize
                // frame, minimum size and native snap/taskbar behaviour.
                titlebar: Some(TitlebarOptions {
                    title: Some("Just Agent".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))),
                app_id: Some("Just.Agent".to_string()),
                ..Default::default()
            },
            move |_window, cx| {
                let app = cx.new(|cx| {
                    JustAgentApp::new(
                        orchestrator,
                        data_dir_for_window,
                        plugins_dir_for_window,
                        initial_theme,
                        cx,
                    )
                });
                if smoke {
                    let weak = app.downgrade();
                    cx.spawn(async move |cx| {
                        let mut next = ThemeMode::Dark;
                        loop {
                            cx.background_executor().timer(Duration::from_millis(1500)).await;
                            if weak.update(cx, |app, cx| app.set_theme_mode(next, cx)).is_err() {
                                break;
                            }
                            next = next.toggle();
                        }
                    })
                    .detach();
                }
                #[cfg(debug_assertions)]
                if let Some(scenario) = dev_scenario.clone() {
                    let weak = app.downgrade();
                    cx.spawn(async move |cx| {
                        loop {
                            cx.background_executor().timer(Duration::from_millis(200)).await;
                            match weak.update(cx, |app, cx| app.dev_scenario_step(&scenario, cx)) {
                                Ok(false) => {}
                                Ok(true) | Err(_) => break,
                            }
                        }
                    })
                    .detach();
                }
                app
            },
        );
        opened.detach_and_log_err(cx);
        cx.activate(true);
    });
}

fn main() -> ExitCode {
    let options = match parse_args(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };
    if options.help {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if options.self_check {
        return match run_self_check() {
            Ok(()) => {
                println!("just-app self-check: OK");
                println!(
                    "  app: theme=dark sidebar=expanded review=collapsed settings=closed workspace=unselected"
                );
                println!(
                    "  chat-ui: composer_options=4 markdown=just-markdown session_panel_tabs=5 settings_sections=11"
                );
                println!("  window=1280x820 min=960x600");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("just-app self-check: FAIL — {err}");
                ExitCode::from(1)
            }
        };
    }
    // 仅调试构建：并行走查时可显式允许第二个实例（隔离 data-dir），不改变正式行为。
    #[cfg(debug_assertions)]
    let allow_multi_instance = std::env::var_os("JUST_AGENT_UI_ALLOW_MULTI_INSTANCE").is_some();
    #[cfg(not(debug_assertions))]
    let allow_multi_instance = false;
    if allow_multi_instance {
        run_gui(options);
        return ExitCode::SUCCESS;
    }
    match just_platform_win::acquire_single_instance() {
        just_platform_win::SingleInstanceOutcome::Primary(guard) => {
            run_gui(options);
            drop(guard);
            ExitCode::SUCCESS
        }
        just_platform_win::SingleInstanceOutcome::AlreadyRunning => {
            let _ = just_platform_win::focus_existing_window(3_000);
            ExitCode::SUCCESS
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn default_options_are_dark_window() {
        let o = parse_args(args(&[])).unwrap();
        assert_eq!(o, CliOptions::default());
        assert_eq!(o.theme, ThemeMode::Dark);
        assert!(!o.smoke);
        assert!(o.data_dir.is_none());
    }

    #[test]
    fn theme_values_parse() {
        assert_eq!(parse_args(args(&["--theme", "dark"])).unwrap().theme, ThemeMode::Dark);
        let smoke = parse_args(args(&["--theme=smoke"])).unwrap();
        assert!(smoke.smoke);
        assert_eq!(smoke.theme, ThemeMode::Dark);
        assert!(parse_args(args(&["--theme", "purple"])).is_err());
        assert!(parse_args(args(&["--theme"])).is_err());
    }

    #[test]
    fn data_dir_values_parse() {
        let o = parse_args(args(&["--data-dir", "C:/tmp/just-data"])).unwrap();
        assert_eq!(o.data_dir, Some(PathBuf::from("C:/tmp/just-data")));
        let o = parse_args(args(&["--data-dir=D:/another"])).unwrap();
        assert_eq!(o.data_dir, Some(PathBuf::from("D:/another")));
        assert!(parse_args(args(&["--data-dir"])).is_err());
        assert!(parse_args(args(&["--data-dir="])).is_err());
    }

    #[test]
    fn self_check_flag_and_help_parse() {
        let o = parse_args(args(&["--self-check"])).unwrap();
        assert!(o.self_check);
        assert!(parse_args(args(&["--help"])).unwrap().help);
        assert!(parse_args(args(&["--nope"])).is_err());
    }

    #[test]
    fn pure_self_check_passes_without_ui() {
        assert_eq!(run_self_check(), Ok(()));
    }

    #[test]
    fn window_constants_match_the_ticket() {
        assert_eq!((DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT), (1280.0, 820.0));
        assert_eq!((MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT), (960.0, 600.0));
    }
}
