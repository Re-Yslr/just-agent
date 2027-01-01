//! pi TS 扩展治理：扫描用户/受信项目/插件 contributes.piExtensions，内容哈希与信任/启停。
//!
//! 只把「受信且启用」的扩展路径显式传给 pi；`--no-extensions` 由 base options 统一加入。
//! 不写 `~/.pi` 配置；状态只存 `app_settings` 的 `extensions.state.<id>`。

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use just_hooks::HookTrustStatus;
use just_plugin_host::discover_plugins;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::state::KeyValueStore;

/// 首次迁移标记键。
pub const EXTENSIONS_MIGRATED_KEY: &str = "just-agent.runtime.extensions_migrated";
/// 状态键前缀。
pub const EXTENSION_STATE_PREFIX: &str = "extensions.state.";

/// 扩展来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TsExtensionSource {
    User,
    Project,
    Plugin,
}

impl TsExtensionSource {
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::User => "用户",
            Self::Project => "项目",
            Self::Plugin => "插件",
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
            Self::Plugin => "plugin",
        }
    }
}

/// 扩展状态记录（`extensions.state.<id>`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionStateRecord {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub trusted_hash: Option<String>,
}

fn default_enabled() -> bool {
    true
}

impl Default for ExtensionStateRecord {
    fn default() -> Self {
        Self { enabled: true, trusted_hash: None }
    }
}

impl ExtensionStateRecord {
    pub fn status(&self, current_hash: &str) -> HookTrustStatus {
        match self.trusted_hash.as_deref() {
            Some(hash) if hash == current_hash => HookTrustStatus::Trusted,
            Some(_) => HookTrustStatus::Modified,
            None => HookTrustStatus::New,
        }
    }

    pub fn is_runnable(&self, current_hash: &str) -> bool {
        self.enabled && self.status(current_hash) == HookTrustStatus::Trusted
    }

    pub fn trust(&mut self, current_hash: &str) {
        self.trusted_hash = Some(current_hash.to_owned());
    }
}

/// 管理视图中的一条 TS 扩展。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TsExtensionEntry {
    pub id: String,
    pub name: String,
    pub source: TsExtensionSource,
    pub path: PathBuf,
    pub hash: String,
    pub status: HookTrustStatus,
    pub enabled: bool,
    pub trusted: bool,
    pub runnable: bool,
    pub plugin_id: Option<String>,
}

impl TsExtensionEntry {
    pub fn source_label(&self) -> String {
        match &self.plugin_id {
            Some(plugin_id) => format!("插件（{plugin_id}）"),
            None => self.source.label_zh().to_owned(),
        }
    }
}

/// 扫描 Issue（不阻止其它扩展）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TsExtensionIssue {
    pub path: String,
    pub message: String,
}

/// 扫描结果。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TsExtensionCatalog {
    pub entries: Vec<TsExtensionEntry>,
    pub issues: Vec<TsExtensionIssue>,
    pub migrated: bool,
}

impl TsExtensionCatalog {
    pub fn pending_review(&self) -> usize {
        self.entries.iter().filter(|entry| entry.status != HookTrustStatus::Trusted).count()
    }

    pub fn runnable_paths(&self) -> Vec<PathBuf> {
        self.entries.iter().filter(|entry| entry.runnable).map(|entry| entry.path.clone()).collect()
    }
}

/// 工作区上下文（仅 trusted 才扫描项目扩展）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TsWorkspace {
    pub root: PathBuf,
    pub trusted: bool,
}

/// TS 扩展治理服务。
pub struct TsExtensionManager {
    store: std::sync::Arc<dyn KeyValueStore>,
    plugins_dir: PathBuf,
    user_agent_dir: Option<PathBuf>,
}

impl TsExtensionManager {
    /// 使用默认用户目录（PI_CODING_AGENT_DIR 或 ~/.pi/agent）。
    pub fn new(store: std::sync::Arc<dyn KeyValueStore>, plugins_dir: impl Into<PathBuf>) -> Self {
        Self { store, plugins_dir: plugins_dir.into(), user_agent_dir: resolve_user_agent_dir() }
    }

    /// 覆盖用户 agent 目录（测试/隔离）。
    pub fn with_user_agent_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.user_agent_dir = Some(dir.into());
        self
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    pub fn user_agent_dir(&self) -> Option<&Path> {
        self.user_agent_dir.as_deref()
    }

    fn read_record(&self, id: &str) -> (ExtensionStateRecord, Option<String>) {
        let key = format!("{EXTENSION_STATE_PREFIX}{id}");
        match self.store.get(&key) {
            Ok(Some(raw)) => match serde_json::from_str::<ExtensionStateRecord>(&raw) {
                Ok(record) => (record, None),
                Err(error) => (
                    ExtensionStateRecord::default(),
                    Some(format!("扩展状态 {key} 无法解析（{error}），已按待审查处理")),
                ),
            },
            Ok(None) => (ExtensionStateRecord::default(), None),
            Err(error) => {
                (ExtensionStateRecord::default(), Some(format!("读取扩展状态 {key} 失败：{error}")))
            }
        }
    }

    fn write_record(&self, id: &str, record: &ExtensionStateRecord) -> Result<(), String> {
        let key = format!("{EXTENSION_STATE_PREFIX}{id}");
        let raw = serde_json::to_string(record).map_err(|error| error.to_string())?;
        self.store.set(&key, &raw)
    }

    /// 扫描用户、受信项目与插件扩展。
    pub fn scan(&self, workspace: Option<&TsWorkspace>) -> TsExtensionCatalog {
        let mut entries = Vec::new();
        let mut issues = Vec::new();
        let mut seen = HashSet::new();
        if let Some(user_dir) = &self.user_agent_dir {
            scan_root(
                &user_dir.join("extensions"),
                TsExtensionSource::User,
                None,
                None,
                &mut entries,
                &mut issues,
                &mut seen,
            );
        }
        if let Some(workspace) = workspace {
            if workspace.trusted {
                scan_root(
                    &workspace.root.join(".pi").join("extensions"),
                    TsExtensionSource::Project,
                    None,
                    None,
                    &mut entries,
                    &mut issues,
                    &mut seen,
                );
            }
        }
        self.scan_plugins(&mut entries, &mut issues, &mut seen);
        for entry in &mut entries {
            let (record, issue) = self.read_record(&entry.id);
            if let Some(issue) = issue {
                issues.push(TsExtensionIssue {
                    path: entry.path.to_string_lossy().into_owned(),
                    message: issue,
                });
            }
            entry.enabled = record.enabled;
            entry.status = record.status(&entry.hash);
            entry.trusted = entry.status == HookTrustStatus::Trusted;
            entry.runnable = record.is_runnable(&entry.hash);
        }
        let migrated = self
            .store
            .get(EXTENSIONS_MIGRATED_KEY)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<bool>(&raw).ok())
            .unwrap_or(false);
        TsExtensionCatalog { entries, issues, migrated }
    }

    fn scan_plugins(
        &self,
        entries: &mut Vec<TsExtensionEntry>,
        issues: &mut Vec<TsExtensionIssue>,
        seen: &mut HashSet<String>,
    ) {
        if !self.plugins_dir.is_dir() {
            return;
        }
        let catalog = discover_plugins(&self.plugins_dir);
        for diagnostic in &catalog.diagnostics {
            if matches!(diagnostic.kind, just_plugin_host::DiagnosticKind::RootNotFound) {
                continue;
            }
            issues.push(TsExtensionIssue {
                path: diagnostic.path.to_string_lossy().into_owned(),
                message: diagnostic.message.clone(),
            });
        }
        for plugin in &catalog.plugins {
            let manifest_path = plugin.dir().join("plugin.json");
            let manifest_bytes = fs::read(&manifest_path).unwrap_or_default();
            let plugin_dir = match fs::canonicalize(plugin.dir()) {
                Ok(dir) => dir,
                Err(error) => {
                    issues.push(TsExtensionIssue {
                        path: plugin.dir().to_string_lossy().into_owned(),
                        message: format!("无法解析插件目录：{error}"),
                    });
                    continue;
                }
            };
            for (index, extension) in plugin.contributes.pi_extensions.iter().enumerate() {
                let raw = extension.path();
                let Some(relative) = validate_relative_extension_path(raw) else {
                    issues.push(TsExtensionIssue {
                        path: plugin_dir.to_string_lossy().into_owned(),
                        message: format!("插件 {} 的 piExtensions[{index}] 路径非法或越界：{raw}", plugin.id),
                    });
                    continue;
                };
                let candidate = plugin_dir.join(&relative);
                let target = match fs::canonicalize(&candidate) {
                    Ok(target) if target.starts_with(&plugin_dir) && target.is_file() => target,
                    Ok(_) => {
                        issues.push(TsExtensionIssue {
                            path: candidate.to_string_lossy().into_owned(),
                            message: format!("插件 {} 的 piExtensions 不是插件内文件：{raw}", plugin.id),
                        });
                        continue;
                    }
                    Err(error) => {
                        issues.push(TsExtensionIssue {
                            path: candidate.to_string_lossy().into_owned(),
                            message: format!(
                                "插件 {} 的 piExtensions 文件不存在或不可读：{error}",
                                plugin.id
                            ),
                        });
                        continue;
                    }
                };
                let entry_bytes = match fs::read(&target) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        issues.push(TsExtensionIssue {
                            path: target.to_string_lossy().into_owned(),
                            message: format!("读取插件扩展失败：{error}"),
                        });
                        continue;
                    }
                };
                let hash = content_hash(&manifest_bytes, &entry_bytes);
                let relative_text = normalize_relative(&relative);
                let id = format!("plugin:{}:{relative_text}", plugin.id);
                if !seen.insert(id.clone()) {
                    issues.push(TsExtensionIssue {
                        path: target.to_string_lossy().into_owned(),
                        message: format!("重复的扩展 id：{id}"),
                    });
                    continue;
                }
                entries.push(TsExtensionEntry {
                    id,
                    name: target.file_stem().and_then(|stem| stem.to_str()).unwrap_or("extension").to_owned(),
                    source: TsExtensionSource::Plugin,
                    path: target,
                    hash,
                    status: HookTrustStatus::New,
                    enabled: true,
                    trusted: false,
                    runnable: false,
                    plugin_id: Some(plugin.id.clone()),
                });
            }
        }
    }

    /// 信任一条扩展的当前内容哈希。
    pub fn trust(&self, id: &str, workspace: Option<&TsWorkspace>) -> Result<(), String> {
        let catalog = self.scan(workspace);
        let entry = catalog
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| format!("找不到 TS 扩展「{id}」"))?;
        let (mut record, _) = self.read_record(id);
        record.trust(&entry.hash);
        self.write_record(id, &record)
    }

    /// 启用/停用一条扩展（不改变信任哈希）。
    pub fn set_enabled(
        &self,
        id: &str,
        enabled: bool,
        workspace: Option<&TsWorkspace>,
    ) -> Result<(), String> {
        let catalog = self.scan(workspace);
        if !catalog.entries.iter().any(|entry| entry.id == id) {
            return Err(format!("找不到 TS 扩展「{id}」"));
        }
        let (mut record, _) = self.read_record(id);
        record.enabled = enabled;
        self.write_record(id, &record)
    }

    /// 信任当前扫描到的全部待审查/已修改扩展；返回信任条数。
    pub fn trust_all(&self, workspace: Option<&TsWorkspace>) -> Result<usize, String> {
        let catalog = self.scan(workspace);
        let mut count = 0;
        for entry in &catalog.entries {
            if entry.status == HookTrustStatus::Trusted {
                continue;
            }
            let (mut record, _) = self.read_record(&entry.id);
            record.trust(&entry.hash);
            self.write_record(&entry.id, &record)?;
            count += 1;
        }
        Ok(count)
    }

    /// 首次迁移标记是否已写入。
    pub fn migrated(&self) -> bool {
        self.scan(None).migrated
    }

    /// 写入首次迁移标记（不自动信任任何扩展）。
    pub fn mark_migrated(&self) -> Result<(), String> {
        self.store.set(EXTENSIONS_MIGRATED_KEY, "true")
    }

    /// 供 SessionRuntimeProvider 使用：只返回受信且启用的扩展路径（用户/项目/插件）。
    pub fn loadable_paths(&self, workspace: Option<&TsWorkspace>) -> Vec<PathBuf> {
        self.scan(workspace).runnable_paths()
    }
}

fn resolve_user_agent_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("PI_CODING_AGENT_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .filter(|value| !value.is_empty())
        .map(|home| PathBuf::from(home).join(".pi").join("agent"))
}

fn validate_relative_extension_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return None;
    }
    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(path.to_path_buf())
}

fn scan_root(
    root: &Path,
    source: TsExtensionSource,
    plugin_id: Option<String>,
    package_manifest: Option<&[u8]>,
    entries: &mut Vec<TsExtensionEntry>,
    issues: &mut Vec<TsExtensionIssue>,
    seen: &mut HashSet<String>,
) {
    // 目标路径用 canonicalize 后的形式；root 也先 canonicalize，保证 strip_prefix 得到稳定相对 id。
    let root = &fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let Ok(read_dir) = fs::read_dir(root) else {
        return;
    };
    let mut children: Vec<PathBuf> = read_dir.filter_map(|item| item.ok()).map(|item| item.path()).collect();
    children.sort();
    for child in children {
        if child.is_file() {
            if !is_extension_file(&child) {
                continue;
            }
            let Some(target) = canonical_file(&child, issues) else { continue };
            add_entry(root, source, plugin_id.clone(), package_manifest, target, None, entries, issues, seen);
        } else if child.is_dir() {
            let package_json = child.join("package.json");
            let package_bytes = fs::read(&package_json).ok();
            let package: Option<serde_json::Value> =
                package_bytes.as_ref().and_then(|bytes| serde_json::from_slice(bytes).ok());
            let package_name = package
                .as_ref()
                .and_then(|value| value.get("name"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            let declared: Vec<String> = package
                .as_ref()
                .and_then(|value| value.get("pi"))
                .and_then(|pi| pi.get("extensions"))
                .and_then(serde_json::Value::as_array)
                .map(|items| items.iter().filter_map(serde_json::Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
            if !declared.is_empty() {
                let dir = match fs::canonicalize(&child) {
                    Ok(dir) => dir,
                    Err(error) => {
                        issues.push(TsExtensionIssue {
                            path: child.to_string_lossy().into_owned(),
                            message: format!("无法解析扩展目录：{error}"),
                        });
                        continue;
                    }
                };
                for raw in declared {
                    let Some(relative) = validate_relative_extension_path(&raw) else {
                        issues.push(TsExtensionIssue {
                            path: child.to_string_lossy().into_owned(),
                            message: format!("package.json pi.extensions 路径非法或越界：{raw}"),
                        });
                        continue;
                    };
                    let candidate = dir.join(&relative);
                    match fs::canonicalize(&candidate) {
                        Ok(target) if target.starts_with(&dir) && target.is_file() => {
                            add_entry(
                                root,
                                source,
                                plugin_id.clone(),
                                package_bytes.as_deref(),
                                target,
                                package_name.clone(),
                                entries,
                                issues,
                                seen,
                            );
                        }
                        Ok(_) => issues.push(TsExtensionIssue {
                            path: candidate.to_string_lossy().into_owned(),
                            message: format!("pi.extensions 不是扩展目录内文件：{raw}"),
                        }),
                        Err(error) => issues.push(TsExtensionIssue {
                            path: candidate.to_string_lossy().into_owned(),
                            message: format!("pi.extensions 文件不存在或不可读：{error}"),
                        }),
                    }
                }
                continue;
            }
            for index in ["index.ts", "index.js", "index.mjs"] {
                let candidate = child.join(index);
                if candidate.is_file() {
                    if let Some(target) = canonical_file(&candidate, issues) {
                        add_entry(
                            root,
                            source,
                            plugin_id.clone(),
                            package_bytes.as_deref(),
                            target,
                            package_name.clone(),
                            entries,
                            issues,
                            seen,
                        );
                    }
                    break;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn add_entry(
    root: &Path,
    source: TsExtensionSource,
    plugin_id: Option<String>,
    extra_manifest: Option<&[u8]>,
    target: PathBuf,
    name_override: Option<String>,
    entries: &mut Vec<TsExtensionEntry>,
    issues: &mut Vec<TsExtensionIssue>,
    seen: &mut HashSet<String>,
) {
    let relative = target.strip_prefix(root).unwrap_or(&target);
    let relative_text = normalize_relative(relative);
    let id = match &plugin_id {
        Some(plugin) => format!("plugin:{plugin}:{relative_text}"),
        None => format!("{}:{relative_text}", source.as_str()),
    };
    if !seen.insert(id.clone()) {
        issues.push(TsExtensionIssue {
            path: target.to_string_lossy().into_owned(),
            message: format!("重复的扩展 id：{id}"),
        });
        return;
    }
    let bytes = match fs::read(&target) {
        Ok(bytes) => bytes,
        Err(error) => {
            issues.push(TsExtensionIssue {
                path: target.to_string_lossy().into_owned(),
                message: format!("读取扩展失败：{error}"),
            });
            return;
        }
    };
    let hash = content_hash(extra_manifest.unwrap_or_default(), &bytes);
    let name = name_override.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| {
        target.file_stem().and_then(|stem| stem.to_str()).unwrap_or("extension").to_owned()
    });
    entries.push(TsExtensionEntry {
        id,
        name,
        source,
        path: target,
        hash,
        status: HookTrustStatus::New,
        enabled: true,
        trusted: false,
        runnable: false,
        plugin_id,
    });
}

fn canonical_file(path: &Path, issues: &mut Vec<TsExtensionIssue>) -> Option<PathBuf> {
    match fs::canonicalize(path) {
        Ok(target) if target.is_file() => Some(target),
        Ok(_) => {
            issues.push(TsExtensionIssue {
                path: path.to_string_lossy().into_owned(),
                message: "扩展路径不是文件".to_owned(),
            });
            None
        }
        Err(error) => {
            issues.push(TsExtensionIssue {
                path: path.to_string_lossy().into_owned(),
                message: format!("无法解析扩展路径：{error}"),
            });
            None
        }
    }
}

fn is_extension_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "ts" | "js" | "mjs"))
}

fn normalize_relative(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn content_hash(extra: &[u8], bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(extra);
    hasher.update([0]);
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(7 + digest.len() * 2);
    out.push_str("sha256:");
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}
