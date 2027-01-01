//! 本地设置页预览：使用内存数据库与演示数据，不发网络请求、不读写真实用户配置。
//!
//! 用法：
//!   cargo run -p just-settings-ui --example settings_preview -- --theme dark --section general --size 960x600

use std::process::ExitCode;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{App, Bounds, QuitMode, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use gpui_platform::application;
use just_contracts::{CredentialRef, InputModality, ProviderApi, ThinkingLevel};
use just_settings::{ModelInput, ProviderInput, SettingsService};
use just_settings_ui::{SettingsPage, SettingsSection};
use just_store::SqliteStore;
use just_ui::theme::ThemeMode;

fn parse_section(value: &str) -> Result<SettingsSection, String> {
    let section = match value {
        "general" => SettingsSection::General,
        "appearance" => SettingsSection::Appearance,
        "config" => SettingsSection::Config,
        "personalization" => SettingsSection::Personalization,
        "mcp" => SettingsSection::McpServers,
        "git" => SettingsSection::Git,
        "environment" => SettingsSection::Environment,
        "worktrees" => SettingsSection::Worktrees,
        "browser-use" => SettingsSection::BrowserUse,
        "computer-use" => SettingsSection::ComputerUse,
        "archived" => SettingsSection::ArchivedConversations,
        "notifications" => SettingsSection::Notifications,
        "extensions" => SettingsSection::Extensions,
        "about" => SettingsSection::About,
        // 旧别名（兼容）：按新分类归一化。
        "models" => SettingsSection::ModelsProviders,
        "prompts" => SettingsSection::PromptPresets,
        "permissions" => SettingsSection::Permissions,
        "workflow" => SettingsSection::WorkflowDefaults,
        "other" => SettingsSection::Other,
        other => return Err(format!("未知设置分类：{other}")),
    };
    Ok(section)
}

fn parse_size(value: &str) -> Result<(f32, f32), String> {
    let (width, height) =
        value.split_once('x').ok_or_else(|| format!("尺寸格式应为 宽x高，例如 960x600；收到：{value}"))?;
    let width: f32 = width.parse().map_err(|_| format!("无效宽度：{width}"))?;
    let height: f32 = height.parse().map_err(|_| format!("无效高度：{height}"))?;
    if width < 960.0 || height < 600.0 {
        return Err("预览窗口不应小于 960x600".to_owned());
    }
    Ok((width, height))
}

fn seed_demo(service: &SettingsService) {
    let _ = service.store().create_workspace("D:/demo/just-agent", "演示工作区", true);
    let Ok(provider) = service.create_provider(
        ProviderInput::new("DeepSeek（演示）", "https://api.deepseek.com/v1", ProviderApi::OpenAiCompletions)
            .with_api_key_ref(Some(CredentialRef::environment("DEEPSEEK_API_KEY"))),
    ) else {
        return;
    };
    let _ = service.create_model(
        &provider.id,
        ModelInput::new("DeepSeek Chat（演示）", "deepseek-chat", 128_000, 8_192)
            .with_input(vec![InputModality::Text, InputModality::Image])
            .with_reasoning_levels(vec![ThinkingLevel::Medium, ThinkingLevel::High]),
    );
}

fn run_gui(theme: ThemeMode, section: SettingsSection, width: f32, height: f32) {
    application().with_quit_mode(QuitMode::LastWindowClosed).run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Just Agent · 设置预览".into()),
                    ..Default::default()
                }),
                window_min_size: Some(size(px(960.0), px(600.0))),
                app_id: Some("Just.Agent.SettingsPreview".to_string()),
                ..Default::default()
            },
            move |_window, cx| {
                let store = SqliteStore::open(":memory:").expect("打开内存数据库");
                let service = SettingsService::new(store);
                seed_demo(&service);
                let mut page = SettingsPage::new(service).with_theme(theme).with_on_close(Arc::new(|| {}));
                page.set_active_section(section);
                cx.new(|_| page)
            },
        );
        opened.detach_and_log_err(cx);
        cx.activate(true);
    });
}

fn main() -> ExitCode {
    let mut theme = ThemeMode::Dark;
    let mut section = SettingsSection::General;
    let mut width = 960.0_f32;
    let mut height = 600.0_f32;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let result = match arg.as_str() {
            "--theme" => match args.next().as_deref() {
                Some("light") => {
                    theme = ThemeMode::Light;
                    Ok(())
                }
                Some("dark") => {
                    theme = ThemeMode::Dark;
                    Ok(())
                }
                other => Err(format!("未知主题：{other:?}（可用：light、dark）")),
            },
            "--section" => match args.next().as_deref().ok_or_else(|| "--section 需要一个分类".to_owned())
            {
                Ok(value) => parse_section(value).map(|next| section = next),
                Err(error) => Err(error),
            },
            "--size" => match args.next().as_deref().ok_or_else(|| "--size 需要 宽x高".to_owned()) {
                Ok(value) => parse_size(value).map(|(next_width, next_height)| {
                    width = next_width;
                    height = next_height;
                }),
                Err(error) => Err(error),
            },
            "-h" | "--help" => {
                println!(
                    "用法：settings_preview [--theme light|dark] [--section general|appearance|config|personalization|mcp|git|environment|worktrees|browser-use|computer-use|archived|notifications|extensions|about] [--size 960x600]（旧别名 models|prompts|permissions|workflow|other 仍兼容）"
                );
                return ExitCode::SUCCESS;
            }
            other => Err(format!("未知参数：{other}")),
        };
        if let Err(error) = result {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    }
    run_gui(theme, section, width, height);
    ExitCode::SUCCESS
}
