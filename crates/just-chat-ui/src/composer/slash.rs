//! 斜杠命令解析、基础宿主命令与参数校验纯函数。

use just_contracts::{ModelSpec, ProviderProfile, ThinkingLevel};

/// 解析后的斜杠命令（整段 trim 后首字符 /，名称后必须是空白或结尾）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSlashCommand {
    /// 命令名称（^[a-z][a-z0-9_-]*$）。
    pub name: String,
    /// 名称后的原文（保留分隔空白与尾部）。
    pub raw_input: String,
}

/// 解析整段输入；不是命令时返回 None（//、中间行 /、名称后非空白等）。
pub fn parse_slash_command(input: &str) -> Option<ParsedSlashCommand> {
    let start = input.char_indices().find(|(_, ch)| !ch.is_whitespace()).map(|(index, _)| index)?;
    let rest = &input[start..];
    let after_slash = rest.strip_prefix('/')?;
    if after_slash.starts_with('/') {
        return None;
    }
    let mut name_end = 0usize;
    for (index, ch) in after_slash.char_indices() {
        let valid = if index == 0 {
            ch.is_ascii_lowercase()
        } else {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-'
        };
        if !valid {
            break;
        }
        name_end = index + ch.len_utf8();
    }
    if name_end == 0 {
        return None;
    }
    let next = after_slash[name_end..].chars().next();
    if let Some(ch) = next {
        if !ch.is_whitespace() {
            return None;
        }
    }
    Some(ParsedSlashCommand {
        name: after_slash[..name_end].to_owned(),
        raw_input: after_slash[name_end..].to_owned(),
    })
}

/// 基础宿主命令（固定顺序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuiltinCommand {
    /// /compact [补充指令]
    Compact,
    /// /model [provider/model]
    Model,
    /// /thinking [level]
    Thinking,
    /// /permission [read-only|workspace-write|full-access]
    Permission,
    /// /export [markdown|jsonl]
    Export,
    /// /restart
    Restart,
    /// /settings
    Settings,
    /// /help
    Help,
    /// /hooks
    Hooks,
}

impl BuiltinCommand {
    /// 菜单固定顺序。
    pub const ALL: [Self; 9] = [
        Self::Compact,
        Self::Model,
        Self::Thinking,
        Self::Permission,
        Self::Export,
        Self::Restart,
        Self::Settings,
        Self::Help,
        Self::Hooks,
    ];

    /// 命令名（不含 /）。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Model => "model",
            Self::Thinking => "thinking",
            Self::Permission => "permission",
            Self::Export => "export",
            Self::Restart => "restart",
            Self::Settings => "settings",
            Self::Help => "help",
            Self::Hooks => "hooks",
        }
    }

    /// 中文说明（菜单与 /help）。
    pub const fn description(self) -> &'static str {
        match self {
            Self::Compact => "压缩当前会话上下文，可附补充指令",
            Self::Model => "查看或切换当前会话模型",
            Self::Thinking => "查看或切换思考强度",
            Self::Permission => "切换当前会话权限预设",
            Self::Export => "导出当前会话为 Markdown 或 JSONL",
            Self::Restart => "重启当前会话进程",
            Self::Settings => "打开设置",
            Self::Help => "显示可用命令与技能列表",
            Self::Hooks => "打开 Hooks 与扩展管理",
        }
    }

    /// 用法。
    pub const fn usage(self) -> &'static str {
        match self {
            Self::Compact => "/compact [补充指令]",
            Self::Model => "/model [provider/model]",
            Self::Thinking => "/thinking [level]",
            Self::Permission => "/permission [read-only|workspace-write|full-access]",
            Self::Export => "/export [markdown|jsonl]",
            Self::Restart => "/restart",
            Self::Settings => "/settings",
            Self::Help => "/help",
            Self::Hooks => "/hooks",
        }
    }
}

/// 按名称查找基础宿主命令。
pub fn builtin_command(name: &str) -> Option<BuiltinCommand> {
    BuiltinCommand::ALL.into_iter().find(|command| command.name() == name)
}

/// 导出格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// 复制 Markdown。
    Markdown,
    /// 下载 JSONL 会话日志。
    Jsonl,
}

/// 已知宿主命令的结构化路由；未知 / 返回 Ok(None)（按普通消息发送）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostCommand {
    /// /compact [补充指令]
    Compact {
        /// 补充指令；无或全空白为 None。
        instructions: Option<String>,
    },
    /// /model [provider/model]；None 打开模型菜单。
    Model {
        /// 目标模型引用。
        target: Option<String>,
    },
    /// /thinking [level]；None 打开思考强度菜单。
    Thinking {
        /// 目标档位。
        level: Option<String>,
    },
    /// /permission [preset]；None 打开权限菜单。
    Permission {
        /// 目标权限预设（read-only / workspace-write / full-access）。
        preset: Option<String>,
    },
    /// /export [markdown|jsonl]
    Export {
        /// 导出格式（默认 Markdown）。
        format: ExportFormat,
    },
    /// /restart
    Restart,
    /// /settings
    Settings,
    /// /help
    Help,
    /// /hooks
    Hooks,
}

/// 解析并路由宿主命令；Ok(None) 表示未知 / 或非命令，应作为普通消息发送。
/// Err(message) 表示命令已知但参数非法（中文用法提示），不应发给模型。
pub fn resolve_host_command(raw: &str) -> Result<Option<HostCommand>, String> {
    let Some(parsed) = parse_slash_command(raw) else {
        return Ok(None);
    };
    let Some(command) = builtin_command(&parsed.name) else {
        return Ok(None);
    };
    let argument = parsed.raw_input.trim();
    match command {
        BuiltinCommand::Compact => Ok(Some(HostCommand::Compact {
            instructions: if argument.is_empty() { None } else { Some(argument.to_owned()) },
        })),
        BuiltinCommand::Model => {
            if argument.is_empty() {
                Ok(Some(HostCommand::Model { target: None }))
            } else if argument.chars().any(char::is_whitespace) {
                Err("用法：/model [provider/model]（模型引用不能包含空白）".to_owned())
            } else {
                Ok(Some(HostCommand::Model { target: Some(argument.to_owned()) }))
            }
        }
        BuiltinCommand::Thinking => {
            if argument.is_empty() {
                Ok(Some(HostCommand::Thinking { level: None }))
            } else if ThinkingLevel::ALL.iter().any(|level| level.as_str() == argument) {
                Ok(Some(HostCommand::Thinking { level: Some(argument.to_owned()) }))
            } else {
                Err("未知的思考强度；可用：off、minimal、low、medium、high、xhigh、max".to_owned())
            }
        }
        BuiltinCommand::Permission => {
            if argument.is_empty() {
                Ok(Some(HostCommand::Permission { preset: None }))
            } else if matches!(argument, "read-only" | "workspace-write" | "full-access") {
                Ok(Some(HostCommand::Permission { preset: Some(argument.to_owned()) }))
            } else {
                Err("未知的权限预设；可用：read-only、workspace-write、full-access".to_owned())
            }
        }
        BuiltinCommand::Export => {
            let format = match argument.to_ascii_lowercase().as_str() {
                "" | "markdown" | "md" => ExportFormat::Markdown,
                "jsonl" | "log" => ExportFormat::Jsonl,
                _ => return Err("用法：/export [markdown|jsonl]".to_owned()),
            };
            Ok(Some(HostCommand::Export { format }))
        }
        BuiltinCommand::Restart | BuiltinCommand::Settings | BuiltinCommand::Help | BuiltinCommand::Hooks => {
            if argument.is_empty() {
                Ok(Some(match command {
                    BuiltinCommand::Restart => HostCommand::Restart,
                    BuiltinCommand::Settings => HostCommand::Settings,
                    BuiltinCommand::Help => HostCommand::Help,
                    BuiltinCommand::Hooks => HostCommand::Hooks,
                    _ => unreachable!(),
                }))
            } else {
                Err(format!("/{} 不接受参数", command.name()))
            }
        }
    }
}

/// 将 /model 参数解析为本地 ModelSpec.id；支持本地 id、上游 model_id、provider/model 与 provider 名称/model。
pub fn resolve_model_argument(
    models: &[ModelSpec],
    providers: &[ProviderProfile],
    argument: &str,
) -> Result<String, String> {
    let argument = argument.trim();
    if argument.is_empty() {
        return Err("模型引用不能为空".to_owned());
    }
    if let Some(model) = models.iter().find(|model| model.id == argument) {
        return Ok(model.id.clone());
    }
    let provider_name = |provider_id: &str| -> Option<&str> {
        providers.iter().find(|provider| provider.id == provider_id).map(|provider| provider.name.as_str())
    };
    let exact: Vec<&ModelSpec> = models
        .iter()
        .filter(|model| {
            model.model_id == argument
                || format!("{}/{}", model.provider_id, model.model_id) == argument
                || provider_name(&model.provider_id)
                    .is_some_and(|name| format!("{name}/{}", model.model_id) == argument)
        })
        .collect();
    match exact.as_slice() {
        [one] => Ok(one.id.clone()),
        [] => Err(format!("找不到模型：{argument}；可用 /model 查看可用模型")),
        _ => Err(format!("模型引用「{argument}」不唯一，请使用 provider/model 或本地模型 id")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_parse_preserves_raw_input_and_rejects_non_commands() {
        let parsed = parse_slash_command("/compact  保留要点 ").unwrap();
        assert_eq!(parsed.name, "compact");
        assert_eq!(parsed.raw_input, "  保留要点 ");
        assert_eq!(parse_slash_command("  /model provider/x  ").unwrap().raw_input, " provider/x  ");
        assert_eq!(parse_slash_command("/x").unwrap().name, "x");
        assert_eq!(parse_slash_command("/a_b-1").unwrap().name, "a_b-1");
        assert!(parse_slash_command("//").is_none());
        assert!(parse_slash_command("/").is_none());
        assert!(parse_slash_command("hello /compact").is_none());
        assert!(parse_slash_command("/compact!").is_none());
        assert!(parse_slash_command("/skill:name").is_none());
        assert!(parse_slash_command("/Foo").is_none());
        assert!(parse_slash_command("/中文").is_none());
        assert!(parse_slash_command("/compact\n下一行").is_some());
    }

    #[test]
    fn host_commands_route_known_and_leave_unknown_to_model() {
        assert_eq!(
            resolve_host_command("/compact 保留关键决定").unwrap(),
            Some(HostCommand::Compact { instructions: Some("保留关键决定".to_owned()) })
        );
        assert_eq!(
            resolve_host_command("/compact").unwrap(),
            Some(HostCommand::Compact { instructions: None })
        );
        assert_eq!(resolve_host_command("/model").unwrap(), Some(HostCommand::Model { target: None }));
        assert_eq!(
            resolve_host_command("/model provider/model").unwrap(),
            Some(HostCommand::Model { target: Some("provider/model".to_owned()) })
        );
        assert_eq!(
            resolve_host_command("/thinking high").unwrap(),
            Some(HostCommand::Thinking { level: Some("high".to_owned()) })
        );
        assert_eq!(
            resolve_host_command("/permission read-only").unwrap(),
            Some(HostCommand::Permission { preset: Some("read-only".to_owned()) })
        );
        assert_eq!(
            resolve_host_command("/export jsonl").unwrap(),
            Some(HostCommand::Export { format: ExportFormat::Jsonl })
        );
        assert_eq!(
            resolve_host_command("/export").unwrap(),
            Some(HostCommand::Export { format: ExportFormat::Markdown })
        );
        assert_eq!(resolve_host_command("/restart").unwrap(), Some(HostCommand::Restart));
        assert_eq!(resolve_host_command("/settings").unwrap(), Some(HostCommand::Settings));
        assert_eq!(resolve_host_command("/help").unwrap(), Some(HostCommand::Help));
        assert_eq!(resolve_host_command("/hooks").unwrap(), Some(HostCommand::Hooks));
        assert_eq!(resolve_host_command("/unknown thing").unwrap(), None);
        assert_eq!(resolve_host_command("/skill-name").unwrap(), None);
        assert_eq!(resolve_host_command("/skill:name").unwrap(), None);
        assert_eq!(resolve_host_command("普通消息").unwrap(), None);
        assert_eq!(resolve_host_command("中间 /compact").unwrap(), None);
    }

    #[test]
    fn invalid_host_arguments_return_chinese_usage_errors() {
        for (input, needle) in [
            ("/thinking turbo", "未知的思考强度"),
            ("/permission admin", "未知的权限预设"),
            ("/export pdf", "用法：/export"),
            ("/model a b", "用法：/model"),
            ("/restart now", "不接受参数"),
            ("/help me", "不接受参数"),
        ] {
            let error = resolve_host_command(input).unwrap_err();
            assert!(error.contains(needle), "{input} -> {error}");
        }
    }

    #[test]
    fn model_argument_resolves_id_upstream_and_provider_forms() {
        use just_contracts::ProviderApi;
        let providers = vec![ProviderProfile {
            id: "prov-1".to_owned(),
            name: "Demo".to_owned(),
            base_url: "https://api.example.com/v1".to_owned(),
            api: ProviderApi::OpenAiCompletions,
            api_key_ref: None,
            default_model: None,
            enabled: true,
            created_at: 0,
            updated_at: 0,
        }];
        let model = ModelSpec {
            id: "model-local".to_owned(),
            provider_id: "prov-1".to_owned(),
            name: "Demo Model".to_owned(),
            model_id: "demo-1".to_owned(),
            context_window: 1000,
            max_output_tokens: 100,
            input: vec![],
            reasoning_levels: vec![],
            enabled: true,
            created_at: 0,
            updated_at: 0,
        };
        let models = vec![model];
        assert_eq!(resolve_model_argument(&models, &providers, "model-local").unwrap(), "model-local");
        assert_eq!(resolve_model_argument(&models, &providers, "demo-1").unwrap(), "model-local");
        assert_eq!(resolve_model_argument(&models, &providers, "prov-1/demo-1").unwrap(), "model-local");
        assert_eq!(resolve_model_argument(&models, &providers, "Demo/demo-1").unwrap(), "model-local");
        assert!(resolve_model_argument(&models, &providers, "missing").unwrap_err().contains("找不到模型"));
    }
}
