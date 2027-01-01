//! pi 运行配置装配：每个对话一个独立会话文件 + 内嵌权限门扩展 + 提示词文件。

use std::fs;
use std::path::{Path, PathBuf};

use just_contracts::{ServiceError, ServiceResult};
use just_pi::{PiConfig, PiSession};

/// 内嵌的 pi 权限门扩展源码（由 pi 自带的 Node 运行时加载，不在产品主路径引入额外运行时）。
pub const PERMISSION_GATE_EXTENSION: &str = include_str!("../extensions/just-permission-gate.js");

/// pi 子进程与会话文件装配器；不启动进程，仅提供配置与文件路径。
#[derive(Debug, Clone)]
pub struct PiSupervisor {
    base: PiConfig,
    data_dir: PathBuf,
}

impl PiSupervisor {
    /// 创建装配器。`base` 提供 node/pi CLI/agent_dir/环境等公共参数；`data_dir` 下会被写入
    /// 各对话的 pi 会话 JSONL、提示词文件与权限门扩展。
    pub fn new(base: PiConfig, data_dir: impl Into<PathBuf>) -> Self {
        Self { base, data_dir: data_dir.into() }
    }

    /// 从 stage-pi-runtime.ps1 的运行时根（默认 `.runtime/pi`）构造装配器。
    /// 只推导路径，不检查文件是否存在，也不会启动进程。
    pub fn from_runtime_root(runtime_root: impl AsRef<Path>, data_dir: impl Into<PathBuf>) -> Self {
        Self::new(PiConfig::from_runtime_root(runtime_root), data_dir)
    }

    /// 基础 pi 配置（不含每会话参数）。
    pub fn base_config(&self) -> &PiConfig {
        &self.base
    }

    /// 本装配器管理的数据目录。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// 每会话 pi 会话文件目录。
    pub fn sessions_dir(&self) -> PathBuf {
        self.data_dir.join("sessions")
    }

    /// 每会话系统提示词文件目录。
    pub fn prompts_dir(&self) -> PathBuf {
        self.data_dir.join("prompts")
    }

    /// 扩展目录（写入内嵌的 just-permission-gate.js）。
    pub fn extensions_dir(&self) -> PathBuf {
        self.data_dir.join("extensions")
    }

    /// 每个对话独立的 pi 会话文件。文件名使用对话 id 的十六进制编码，避免非法字符/碰撞。
    pub fn session_file_for(&self, conversation_id: &str) -> PathBuf {
        self.sessions_dir().join(format!("session-{}.jsonl", hex_encode(conversation_id.as_bytes())))
    }

    /// 内嵌权限门扩展源码。
    pub fn permission_gate_source(&self) -> &'static str {
        PERMISSION_GATE_EXTENSION
    }

    /// 写出该对话的提示词文本（如内容未变则不重写），返回文件路径。
    pub fn write_prompt_file(&self, conversation_id: &str, text: &str) -> ServiceResult<PathBuf> {
        let dir = self.prompts_dir();
        fs::create_dir_all(&dir).map_err(|err| {
            ServiceError::unavailable(format!("创建提示词目录失败（{}）：{err}", dir.display()))
        })?;
        let path = dir.join(format!("session-{}.md", hex_encode(conversation_id.as_bytes())));
        write_if_changed(&path, text)?;
        Ok(path)
    }

    /// 为指定对话构建 pi 子进程配置：独立会话文件、工作区 cwd、权限门扩展与提示词参数。
    ///
    /// `prompt_args` 是已经转换好的 pi CLI 系统提示词参数（例如 `--append-system-prompt <file>`）；
    /// 无自定义提示词时传空。
    pub fn build_config(
        &self,
        conversation_id: &str,
        workspace_root: Option<&Path>,
        prompt_args: &[String],
    ) -> ServiceResult<PiConfig> {
        self.build_config_with_extras(conversation_id, workspace_root, prompt_args, &[], &[], &[])
    }

    /// 与 [`Self::build_config`] 相同，并追加工作流网关需要的额外扩展、环境变量与 CLI 参数。
    ///
    /// 额外扩展按给定顺序以 `-e <path>` 注入在权限门之后；环境变量追加到基础配置；
    /// 额外参数排在系统提示词参数之后。路径为空或不存在时返回可读的 InvalidInput，
    /// 不静默跳过（确保“不能注入时明确报错”）。
    pub fn build_config_with_extras(
        &self,
        conversation_id: &str,
        workspace_root: Option<&Path>,
        prompt_args: &[String],
        extra_extensions: &[PathBuf],
        extra_env: &[(String, String)],
        extra_args: &[String],
    ) -> ServiceResult<PiConfig> {
        self.build_config_with_session(
            conversation_id,
            None,
            workspace_root,
            prompt_args,
            extra_extensions,
            extra_env,
            extra_args,
        )
    }

    /// 与 [`Self::build_config_with_extras`] 相同，但允许显式指定 pi 会话文件（JA-30 回退后同一
    /// 会话的 `session_path` 已切到 fork 出的新 pi 会话文件；重启/重开必须继续使用该文件，
    /// 否则模型上下文会回到回退前的旧历史）。`session_file=None` 时使用默认的每会话固定路径。
    #[allow(clippy::too_many_arguments)]
    pub fn build_config_with_session(
        &self,
        conversation_id: &str,
        session_file: Option<&Path>,
        workspace_root: Option<&Path>,
        prompt_args: &[String],
        extra_extensions: &[PathBuf],
        extra_env: &[(String, String)],
        extra_args: &[String],
    ) -> ServiceResult<PiConfig> {
        let sessions = self.sessions_dir();
        fs::create_dir_all(&sessions).map_err(|err| {
            ServiceError::unavailable(format!("创建会话目录失败（{}）：{err}", sessions.display()))
        })?;
        let extensions = self.extensions_dir();
        fs::create_dir_all(&extensions).map_err(|err| {
            ServiceError::unavailable(format!("创建扩展目录失败（{}）：{err}", extensions.display()))
        })?;
        let extension_path = extensions.join("just-permission-gate.js");
        write_if_changed(&extension_path, PERMISSION_GATE_EXTENSION)?;

        let mut config = self.base.clone();
        config.session_file = Some(match session_file {
            Some(path) if !path.as_os_str().is_empty() => path.to_path_buf(),
            _ => self.session_file_for(conversation_id),
        });
        if let Some(root) = workspace_root {
            config.cwd = Some(root.to_path_buf());
        }
        config.extra_args.push("-e".to_owned());
        config.extra_args.push(extension_path.to_string_lossy().into_owned());
        for path in extra_extensions {
            if path.as_os_str().is_empty() || !path.exists() {
                return Err(ServiceError::invalid_input(format!(
                    "pi 扩展路径不存在或为空：{}",
                    path.display()
                )));
            }
            config.extra_args.push("-e".to_owned());
            config.extra_args.push(path.to_string_lossy().into_owned());
        }
        config.extra_args.extend(prompt_args.iter().cloned());
        config.extra_args.extend(extra_args.iter().cloned());
        config.env.extend(extra_env.iter().cloned());
        Ok(config)
    }

    /// 创建惰性 pi 会话对象（不启动子进程，首次 `ensure_started` 才启动）。
    pub fn open_session(&self, config: PiConfig) -> PiSession {
        PiSession::new(config)
    }

    /// 提示词润色等一次性调用使用的隔离配置：不加载扩展（含权限门）、禁用全部工具、
    /// 不读取 AGENTS.md/CLAUDE.md、不写任何会话文件（`--no-session` 临时会话）。
    ///
    /// 与任何可见对话的 pi 进程/会话文件/上下文完全隔离；仅复用基础配置里的 node/pi CLI/
    /// agent_dir（模型认证）与环境变量。
    pub fn polish_config(&self, workspace_root: Option<&Path>) -> PiConfig {
        let mut config = self.base.clone();
        config.session_file = None;
        if let Some(root) = workspace_root {
            config.cwd = Some(root.to_path_buf());
        }
        for arg in POLISH_ONESHOT_ARGS {
            config.extra_args.push(arg.to_owned());
        }
        config
    }
}

/// 一次性隔离调用（提示词润色）追加的 pi CLI 参数。
pub const POLISH_ONESHOT_ARGS: [&str; 4] =
    ["--no-extensions", "--no-tools", "--no-context-files", "--no-session"];

fn write_if_changed(path: &Path, content: &str) -> ServiceResult<()> {
    if let Ok(existing) = fs::read_to_string(path) {
        if existing == content {
            return Ok(());
        }
    }
    fs::write(path, content.as_bytes())
        .map_err(|err| ServiceError::unavailable(format!("写入文件失败（{}）：{err}", path.display())))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_files_are_per_conversation_and_filesystem_safe() {
        let dir = tempfile::tempdir().expect("tempdir");
        let supervisor = PiSupervisor::new(PiConfig::new("node", "cli.js"), dir.path());
        let a = supervisor.session_file_for("conv/a:b");
        let b = supervisor.session_file_for("conv/a:c");
        assert_ne!(a, b);
        let name = a.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        assert!(name.starts_with("session-"));
        assert!(name.ends_with(".jsonl"));
        assert!(!name.contains('/') && !name.contains(':') && !name.contains('\\'));
    }

    #[test]
    fn build_config_injects_extension_and_prompt_args() {
        let dir = tempfile::tempdir().expect("tempdir");
        let supervisor = PiSupervisor::new(PiConfig::new("node", "cli.js"), dir.path());
        let args = vec!["--append-system-prompt".to_owned(), "prompt.md".to_owned()];
        let config = supervisor.build_config("conv-1", Some(Path::new("D:/work")), &args).expect("config");
        assert_eq!(config.session_file, Some(supervisor.session_file_for("conv-1")));
        assert_eq!(config.cwd.as_deref(), Some(Path::new("D:/work")));
        let ext = supervisor.extensions_dir().join("just-permission-gate.js");
        assert!(ext.exists());
        let pos = config.extra_args.iter().position(|a| a == "-e").expect("-e");
        assert_eq!(config.extra_args[pos + 1], ext.to_string_lossy());
        assert_eq!(config.extra_args[pos + 2..], args[..]);
    }

    #[test]
    fn polish_config_is_isolated_one_shot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let supervisor = PiSupervisor::new(PiConfig::new("node", "cli.js"), dir.path());
        let config = supervisor.polish_config(Some(Path::new("D:/work")));
        assert_eq!(config.session_file, None);
        assert_eq!(config.cwd.as_deref(), Some(Path::new("D:/work")));
        for flag in POLISH_ONESHOT_ARGS {
            assert!(config.extra_args.iter().any(|arg| arg == flag), "缺少 {flag}");
        }
        assert!(!config.extra_args.iter().any(|arg| arg == "-e"));
        assert!(!config.extra_args.iter().any(|arg| arg == "--session"));
    }

    #[test]
    fn permission_gate_mentions_host_protocol() {
        let source = PiSupervisor::new(PiConfig::new("node", "cli.js"), "/tmp").permission_gate_source();
        assert!(source.contains("Just Agent 权限确认"));
        assert!(source.contains("justAgentPermission"));
        assert!(source.contains("ctx.ui.confirm"));
    }
}
