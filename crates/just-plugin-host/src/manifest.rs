//! `plugin.json` 清单模型、插件目录发现与校验。
//!
//! 发现过程永不 panic：任何坏 manifest、版本不对或路径越界都变成
//! [`Diagnostic`]，继续扫描其它子目录。

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::contribution::{
    CommandContribution, ComposerActionContribution, KeybindingContribution, PiExtensionRef,
    RightPanelTabContribution, SessionLinkContribution, SettingField, SettingsSectionContribution,
    SidebarItemContribution, StatusItemContribution, ToolViewContribution,
};

/// 当前支持的插件协议版本。
pub const DEFAULT_PROTOCOL_VERSION: u32 = 1;

/// 一个通过校验的 `plugin.json`。`dir` 是插件目录（清单文件所在目录）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub protocol: u32,
    /// 启动命令与参数。pi-gpui protocol 1：`./x` 相对插件目录，其余裸名在 PATH 查找。
    #[serde(default)]
    pub run: Option<Vec<String>>,
    #[serde(default)]
    pub contributes: Contributions,
    #[serde(default)]
    pub activation: Activation,
    #[serde(default)]
    pub permissions: Vec<String>,
    /// 来自发现过程，不写进 plugin.json。
    #[serde(skip)]
    pub dir: PathBuf,
}

impl PluginManifest {
    /// 插件目录。
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 是否声明了可启动的 run 命令。纯数据插件（无 run）仍可被发现和列目录。
    pub fn is_startable(&self) -> bool {
        matches!(&self.run, Some(run) if !run.is_empty())
    }

    /// 把清单里的 `contributes` 转成统一的贡献模型，供注册表使用。
    ///
    /// - pi-gpui 的 `contributes.settings`（字段数组）会合成为一个
    ///   `<plugin>.settings` 的 [`SettingsSectionContribution`]。
    /// - `toolViews` 与 `piExtensions` 没有必填 id（pi-gpui 原样），
    ///   这里按序号派生稳定 id。
    pub fn contributions(&self) -> Vec<crate::contribution::Contribution> {
        use crate::contribution::Contribution;

        let mut all = Vec::new();
        for c in &self.contributes.commands {
            all.push(Contribution::Command(c.clone()));
        }
        for c in &self.contributes.sidebar_items {
            all.push(Contribution::SidebarItem(c.clone()));
        }
        for c in &self.contributes.right_panel_tabs {
            all.push(Contribution::RightPanelTab(c.clone()));
        }
        if !self.contributes.settings.is_empty() {
            all.push(Contribution::SettingsSection(SettingsSectionContribution {
                id: format!("{}.settings", self.id),
                title: self.name.clone(),
                description: None,
                fields: self.contributes.settings.clone(),
            }));
        }
        for c in &self.contributes.settings_sections {
            all.push(Contribution::SettingsSection(c.clone()));
        }
        for c in &self.contributes.composer_actions {
            all.push(Contribution::ComposerAction(c.clone()));
        }
        for c in &self.contributes.keybindings {
            all.push(Contribution::Keybinding(c.clone()));
        }
        for c in &self.contributes.status_items {
            all.push(Contribution::StatusItem(c.clone()));
        }
        for (index, view) in self.contributes.tool_views.iter().enumerate() {
            let mut view = view.clone();
            if view.id.is_empty() {
                view.id = format!("{}.toolView.{}", self.id, index);
            }
            all.push(Contribution::ToolView(view));
        }
        for (index, extension) in self.contributes.pi_extensions.iter().enumerate() {
            all.push(Contribution::PiExtension(crate::contribution::PiExtensionContribution {
                id: format!("{}.piExtension.{}", self.id, index),
                path: extension.path().to_string(),
                description: extension.description().map(str::to_string),
            }));
        }
        all
    }

    /// 解析清单中的 workflowNodes。
    ///
    /// 每个节点单独校验：合法节点转换为带 plugin_id 的
    /// [WorkflowNodeDefinition](crate::workflow::WorkflowNodeDefinition)，坏节点只产生
    /// [Diagnostic]，不会让整份清单或同插件的其它贡献失效。无 workflowNodes
    /// 的普通插件返回空列表，行为不变。
    pub fn workflow_nodes(&self) -> (Vec<crate::workflow::WorkflowNodeDefinition>, Vec<Diagnostic>) {
        crate::workflow::parse_manifest_workflow_nodes(self)
    }
}

/// `plugin.json` 的 `contributes` 段，字段名与 pi-gpui protocol 1 对齐并做超集扩展。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contributions {
    #[serde(default)]
    pub commands: Vec<CommandContribution>,
    #[serde(default)]
    pub sidebar_items: Vec<SidebarItemContribution>,
    #[serde(default)]
    pub right_panel_tabs: Vec<RightPanelTabContribution>,
    /// pi-gpui 的 settings 字段声明数组。
    #[serde(default)]
    pub settings: Vec<SettingField>,
    /// 我们的扩展：完整的设置段。
    #[serde(default)]
    pub settings_sections: Vec<SettingsSectionContribution>,
    #[serde(default)]
    pub composer_actions: Vec<ComposerActionContribution>,
    #[serde(default)]
    pub keybindings: Vec<KeybindingContribution>,
    #[serde(default)]
    pub status_items: Vec<StatusItemContribution>,
    #[serde(default)]
    pub tool_views: Vec<ToolViewContribution>,
    #[serde(default)]
    pub pi_extensions: Vec<PiExtensionRef>,
    /// pi-gpui 的 toolEvents：只保存工具名。
    #[serde(default)]
    pub tool_events: Vec<String>,
    /// pi-gpui 的 sessionLinks：只解析声明。
    #[serde(default)]
    pub session_links: Vec<SessionLinkContribution>,
    /// 工作流节点贡献：保留原始 JSON 值以便逐项校验和隔离坏项；
    /// 用 [PluginManifest::workflow_nodes] 取得校验后的定义与诊断。
    ///
    /// Option 外再包一层自定义反序列化，区分“字段缺省”（None，无节点、无诊断）
    /// 与显式 null（Some(Value::Null)，非数组诊断），避免 null 让整份清单失败。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_workflow_nodes"
    )]
    pub workflow_nodes: Option<Value>,
}

fn deserialize_present_workflow_nodes<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

/// 激活方式。本票里宿主一律 lazy 启动，`startup` 只作为数据保存。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Activation {
    #[default]
    Lazy,
    Startup,
}

/// 一条发现诊断：路径、类别、人类可读信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub path: PathBuf,
    pub kind: DiagnosticKind,
    pub message: String,
}

impl Diagnostic {
    /// 生成一条诊断。
    pub fn new(path: impl Into<PathBuf>, kind: DiagnosticKind, message: impl Into<String>) -> Self {
        Self { path: path.into(), kind, message: message.into() }
    }
}

/// 发现诊断的类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticKind {
    RootNotFound,
    ReadDir,
    MissingManifest,
    InvalidJson,
    InvalidManifest,
    UnsupportedProtocol,
    InvalidId,
    IdPrefixViolation,
    PathEscape,
    DuplicateId,
    DuplicateContributionId,
    /// workflowNodes 中某个节点声明无效（id/名称/端口/入口/数据类型等）。
    InvalidWorkflowNode,
    /// workflowNodes 中节点类型 id 重复。
    DuplicateWorkflowNode,
    /// workflowNodes 中某个节点的参数 JSON Schema 不合法。
    InvalidParamSchema,
}

/// `discover_plugins_with` 的可调项。`supported_protocols` 默认 `[1]`，
/// 改成其它集合即可拒绝（或放开）某个协议版本。
#[derive(Debug, Clone)]
pub struct DiscoveryOptions {
    pub supported_protocols: Vec<u32>,
}

impl Default for DiscoveryOptions {
    fn default() -> Self {
        Self { supported_protocols: vec![DEFAULT_PROTOCOL_VERSION] }
    }
}

impl DiscoveryOptions {
    /// 自定义允许的协议版本集合。
    pub fn with_supported_protocols(mut self, protocols: impl IntoIterator<Item = u32>) -> Self {
        self.supported_protocols = protocols.into_iter().collect();
        self
    }
}

/// `discover_plugins` 的结果：有效插件 + 全部诊断。
#[derive(Debug, Clone, Default)]
pub struct PluginCatalog {
    pub root: PathBuf,
    pub plugins: Vec<PluginManifest>,
    pub diagnostics: Vec<Diagnostic>,
}

impl PluginCatalog {
    /// 按 id 找有效插件。
    pub fn find(&self, id: &str) -> Option<&PluginManifest> {
        self.plugins.iter().find(|plugin| plugin.id == id)
    }

    /// 有效插件的 id 列表（已排序）。
    pub fn ids(&self) -> Vec<&str> {
        self.plugins.iter().map(|plugin| plugin.id.as_str()).collect()
    }
}

/// 用默认协议策略（只接受 protocol=1）发现 `plugins_root` 下的插件。
pub fn discover_plugins(root: &Path) -> PluginCatalog {
    discover_plugins_with(root, &DiscoveryOptions::default())
}

/// 发现 `plugins_root` 的每个直接子目录；读取其中的 `plugin.json`。
///
/// 坏 manifest、协议不匹配、id 前缀违反、路径逃逸等都进 diagnostics，
/// 不会中断扫描，也不会 panic。
pub fn discover_plugins_with(root: &Path, options: &DiscoveryOptions) -> PluginCatalog {
    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    let root = root.as_path();
    let mut catalog =
        PluginCatalog { root: root.to_path_buf(), plugins: Vec::new(), diagnostics: Vec::new() };

    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            // 尚未安装任何插件时目录可以不存在：返回空目录，不把首次运行当成故障。
            return catalog;
        }
        Err(err) => {
            catalog.diagnostics.push(Diagnostic::new(
                root,
                DiagnosticKind::ReadDir,
                format!("无法读取 plugins_root：{err}"),
            ));
            return catalog;
        }
    };

    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => dirs.push(path),
            Ok(_) => {}
            Err(err) => catalog.diagnostics.push(Diagnostic::new(
                &path,
                DiagnosticKind::ReadDir,
                format!("无法读取目录项：{err}"),
            )),
        }
    }
    dirs.sort();

    let mut seen_ids: HashSet<String> = HashSet::new();
    for dir in dirs {
        match load_plugin_dir(&dir, options) {
            Ok(manifest) => {
                if !seen_ids.insert(manifest.id.clone()) {
                    catalog.diagnostics.push(Diagnostic::new(
                        dir.join("plugin.json"),
                        DiagnosticKind::DuplicateId,
                        format!("插件 id `{}` 重复，后出现的目录被忽略", manifest.id),
                    ));
                    continue;
                }
                let (_, workflow_diagnostics) = manifest.workflow_nodes();
                catalog.plugins.push(manifest);
                catalog.diagnostics.extend(workflow_diagnostics);
            }
            Err(diagnostic) => catalog.diagnostics.push(diagnostic),
        }
    }

    catalog.plugins.sort_by(|a, b| a.id.cmp(&b.id));
    catalog.diagnostics.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| (a.kind as u8).cmp(&(b.kind as u8)))
            .then_with(|| a.message.cmp(&b.message))
    });
    catalog
}

/// 读取并校验一个插件目录里的 `plugin.json`。
pub fn load_plugin_dir(dir: &Path, options: &DiscoveryOptions) -> Result<PluginManifest, Diagnostic> {
    let manifest_path = dir.join("plugin.json");
    let text = match fs::read_to_string(&manifest_path) {
        Ok(text) => text,
        Err(err) => {
            let kind = if err.kind() == std::io::ErrorKind::NotFound {
                DiagnosticKind::MissingManifest
            } else {
                DiagnosticKind::ReadDir
            };
            return Err(Diagnostic::new(&manifest_path, kind, format!("无法读取 plugin.json：{err}")));
        }
    };

    let mut manifest: PluginManifest = match serde_json::from_str(&text) {
        Ok(manifest) => manifest,
        Err(err) => {
            return Err(Diagnostic::new(
                &manifest_path,
                DiagnosticKind::InvalidJson,
                format!("plugin.json 不是合法清单：{err}"),
            ));
        }
    };
    manifest.dir = dir.to_path_buf();

    match validate_manifest(&manifest, options) {
        Ok(()) => Ok(manifest),
        Err((kind, message)) => Err(Diagnostic::new(&manifest_path, kind, message)),
    }
}

/// 校验一个已解析的 manifest（除 JSON 语法外的全部规则）。
pub fn validate_manifest(
    manifest: &PluginManifest,
    options: &DiscoveryOptions,
) -> Result<(), (DiagnosticKind, String)> {
    if !options.supported_protocols.contains(&manifest.protocol) {
        return Err((
            DiagnosticKind::UnsupportedProtocol,
            format!("协议版本 {} 不受支持（支持：{:?}）", manifest.protocol, options.supported_protocols),
        ));
    }

    validate_plugin_id(&manifest.id).map_err(|reason| (DiagnosticKind::InvalidId, reason))?;
    if manifest.name.trim().is_empty() {
        return Err((DiagnosticKind::InvalidManifest, "name 不能为空".to_string()));
    }
    if manifest.version.trim().is_empty() {
        return Err((DiagnosticKind::InvalidManifest, "version 不能为空".to_string()));
    }

    if let Some(run) = &manifest.run {
        if run.is_empty() || run[0].trim().is_empty() {
            return Err((DiagnosticKind::InvalidManifest, "run 不能为空数组或缺少可执行文件名".to_string()));
        }
        check_run_program(&manifest.dir, &run[0]).map_err(|reason| (DiagnosticKind::PathEscape, reason))?;
        for argument in run.iter().skip(1) {
            check_run_argument(&manifest.dir, argument)
                .map_err(|reason| (DiagnosticKind::PathEscape, reason))?;
        }
    }

    for extension in &manifest.contributes.pi_extensions {
        check_relative_asset(&manifest.dir, extension.path())
            .map_err(|reason| (DiagnosticKind::PathEscape, reason))?;
    }

    let contributions = manifest.contributions();
    let prefix = format!("{}.", manifest.id);
    let mut seen: HashSet<&str> = HashSet::new();
    for contribution in &contributions {
        let id = contribution.id();
        if id.is_empty() {
            return Err((
                DiagnosticKind::InvalidManifest,
                format!("{} 的贡献 id 不能为空", contribution.kind()),
            ));
        }
        if !id.starts_with(&prefix) || id.len() == prefix.len() {
            return Err((
                DiagnosticKind::IdPrefixViolation,
                format!("贡献 id `{id}` 必须以插件 id 前缀 `{prefix}` 开头（{}）", contribution.kind()),
            ));
        }
        if !seen.insert(id) {
            return Err((
                DiagnosticKind::DuplicateContributionId,
                format!("贡献 id `{id}` 在同一插件内重复"),
            ));
        }
    }

    Ok(())
}

fn validate_plugin_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 64 {
        return Err(format!("插件 id `{id}` 长度必须在 1..=64 之间"));
    }
    let mut chars = id.chars();
    let first = chars.next().unwrap_or_default();
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!("插件 id `{id}` 必须以小写字母或数字开头"));
    }
    if !id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.')) {
        return Err(format!("插件 id `{id}` 只能包含小写字母、数字、'-'、'_'、'.'"));
    }
    Ok(())
}

/// 可执行文件是裸命令名（如 `node`）时按 pi-gpui 约定走 PATH，不做路径约束。
fn is_bare_command(program: &str) -> bool {
    !program.is_empty()
        && !program.contains('/')
        && !program.contains('\\')
        && !program.contains(':')
        && Path::new(program).components().count() == 1
}

fn check_run_program(plugin_dir: &Path, program: &str) -> Result<(), String> {
    if is_bare_command(program) {
        return Ok(());
    }
    let candidate = Path::new(program);
    let joined = if candidate.is_absolute() { candidate.to_path_buf() } else { plugin_dir.join(candidate) };
    if path_within(plugin_dir, &joined) {
        Ok(())
    } else {
        Err(format!("run 可执行路径 `{program}` 逃出了插件目录 `{}`", plugin_dir.display()))
    }
}

/// `run[1..]` 里的路径样式参数（脚本名、配置文件等）也必须留在插件目录内。
/// 普通选项/字符串参数不要求是真实文件；只有看起来像路径的才检查。
fn check_run_argument(plugin_dir: &Path, argument: &str) -> Result<(), String> {
    if argument.is_empty() {
        return Ok(());
    }
    let mut candidates = vec![argument];
    if let Some((_, value)) = argument.split_once('=') {
        candidates.push(value);
    }
    for candidate in candidates {
        if looks_like_path(candidate) && !path_within(plugin_dir, Path::new(candidate)) {
            return Err(format!("run 参数 `{argument}` 逃出了插件目录 `{}`", plugin_dir.display()));
        }
    }
    Ok(())
}

fn looks_like_path(value: &str) -> bool {
    value.contains('/') || value.contains('\\') || value.contains(':') || value.starts_with('.')
}

fn check_relative_asset(plugin_dir: &Path, asset: &str) -> Result<(), String> {
    if asset.trim().is_empty() {
        return Err("piExtensions 路径不能为空".to_string());
    }
    let candidate = Path::new(asset);
    if candidate.is_absolute() || !path_within(plugin_dir, candidate) {
        return Err(format!("piExtensions 路径 `{asset}` 逃出了插件目录 `{}`", plugin_dir.display()));
    }
    Ok(())
}

pub(crate) fn path_within(base: &Path, candidate: &Path) -> bool {
    let base_abs = std::path::absolute(base).unwrap_or_else(|_| normalize_path(base));
    let candidate_abs =
        if candidate.is_absolute() { candidate.to_path_buf() } else { base_abs.join(candidate) };
    let normalized = normalize_path(&candidate_abs);
    if !normalized.starts_with(&base_abs) {
        return false;
    }
    if let (Ok(canonical_base), Ok(canonical_candidate)) =
        (fs::canonicalize(&base_abs), fs::canonicalize(&normalized))
    {
        if !canonical_candidate.starts_with(&canonical_base) {
            return false;
        }
    }
    true
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}
