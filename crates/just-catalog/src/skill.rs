//! Skill 发现、解析与文件管理。
//!
//! [`SkillCatalog`] 只触碰调用方给出的应用技能库目录；项目 `.agents/skills` 与
//! `.pi/skills` 只在 `Workspace.trusted == true` 时读取，并且永远是只读来源。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use just_contracts::{Scope, ServiceError, ServiceResult, Workspace};
use serde::{Deserialize, Serialize};

use crate::frontmatter::{SkillDocument, SkillParseError, parse_skill_markdown};
use crate::zip::{self, ZipErrorKind};

/// 技能入口文件名。
pub const SKILL_FILE_NAME: &str = "SKILL.md";

const MAX_SCAN_DEPTH: usize = 12;
const MAX_COPY_FILES: usize = 4096;
const MAX_COPY_BYTES: u64 = 128 * 1024 * 1024;

static IMPORT_SEQ: AtomicU64 = AtomicU64::new(1);

/// 技能所处的位置（决定读写权限与来源文案）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillLocation {
    /// 调用方给出的应用技能库（可增删）。
    Library,
    /// 当前工作区 `.agents/skills`（只读）。
    ProjectAgents,
    /// 当前工作区 `.pi/skills`（只读）。
    ProjectPi,
    /// 应用所在文件夹下的 `skills`（只读，全局）。
    AppDirectory,
    /// 用户主目录下的全局 `.agent` 技能（只读，全局）。
    GlobalAgent,
    /// pi 全局技能根（`PI_CODING_AGENT_DIR` 或 `~/.pi/agent` 下的 `skills`，只读）。
    PiAgentSkills,
    /// 用户主目录下的 `.agents/skills`（Agent Skills 通用用户目录，只读）。
    UserAgentsSkills,
    /// 工作区上级目录的 `.agents/skills`（向上到仓库根/家目录，只读）。
    AncestorAgents,
    /// 用户在设置里添加的自定义全局技能根（只读）。
    CustomGlobal,
    /// 用户在设置里添加的自定义工作区技能根（只读）。
    CustomWorkspace,
}

impl SkillLocation {
    /// 中文来源名。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Library => "应用技能库",
            Self::ProjectAgents => "项目智能体技能",
            Self::ProjectPi => "项目 pi 技能",
            Self::AppDirectory => "应用目录技能",
            Self::GlobalAgent => "全局智能体技能",
            Self::PiAgentSkills => "pi 全局技能",
            Self::UserAgentsSkills => "用户级技能目录",
            Self::AncestorAgents => "上级目录技能",
            Self::CustomGlobal => "自定义全局技能根",
            Self::CustomWorkspace => "自定义工作区技能根",
        }
    }
}

/// 技能的存放形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSourceKind {
    /// 含 `SKILL.md` 的目录（支持附带脚本/参考资料）。
    Directory,
    /// 单独的 Markdown 技能文件。
    Markdown,
}

/// 一个有效技能。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillEntry {
    /// 发现期稳定 ID（`skill:<scope>:<location>:<name>`）；写入 store 后由 capability id 标识。
    pub id: String,
    /// frontmatter `name`。
    pub name: String,
    /// frontmatter `description`。
    pub description: String,
    /// 可选 `version`。
    pub version: Option<String>,
    /// 可选 `license`。
    pub license: Option<String>,
    /// 归属作用域：Global = 应用技能库，Workspace(id) = 该项目目录。
    pub scope: Scope,
    /// 来源位置。
    pub location: SkillLocation,
    /// 目录技能或独立 Markdown。
    pub source_kind: SkillSourceKind,
    /// 技能所在目录（目录技能即技能根目录；Markdown 为其父目录）。
    pub source_dir: PathBuf,
    /// `SKILL.md` 或独立 Markdown 的路径，读取全文用。
    pub entry_path: PathBuf,
    /// 是否允许模型自动调用（frontmatter `disable-model-invocation: true` 时为 false）。
    #[serde(default = "default_true")]
    pub model_invocable: bool,
    /// 是否允许用户显式调用（frontmatter `user-invocable: false` 时为 false）。
    #[serde(default = "default_true")]
    pub user_invocable: bool,
}

fn default_true() -> bool {
    true
}

impl SkillEntry {
    /// 读取技能全文（含 frontmatter）。
    pub fn read_full_text(&self) -> ServiceResult<String> {
        fs::read_to_string(&self.entry_path).map_err(|error| {
            ServiceError::unavailable(format!("无法读取技能 {}：{error}", self.entry_path.display()))
        })
    }

    /// 在 just-store 中登记的 capability 名称。
    ///
    /// `Capability` 没有 scope 字段且 `(kind, name)` 唯一，所以工作区来源的技能用
    /// `<name>@<workspace_id>` 作为 store 键；技能名本身只允许小写字母/数字/连字符，
    /// 不会与全局技能误撞。展示名仍是 frontmatter 的 `name`。
    pub fn capability_key(&self) -> String {
        match &self.scope {
            Scope::Global => self.name.clone(),
            Scope::Workspace(workspace_id) => format!("{}@{}", self.name, workspace_id),
        }
    }
}

/// 删除技能时暂存到隐藏回收区的快照（用于撤销还原）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletedSkill {
    /// 暂存 token（唯一，用于还原）。
    pub token: String,
    /// 技能展示名。
    pub name: String,
    /// 被删除前的原始绝对路径（目录或 .md 文件）。
    pub original_path: PathBuf,
    /// 目录技能或独立 Markdown。
    pub source_kind: SkillSourceKind,
}

/// 诊断代码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillDiagnosticCode {
    MissingFrontmatter,
    UnterminatedFrontmatter,
    MissingName,
    InvalidName,
    MissingDescription,
    DescriptionTooLong,
    InvalidFrontmatter,
    DuplicateName,
    UntrustedWorkspace,
    Io,
    InvalidZip,
    ZipSlip,
    ZipTooLarge,
    BrokenLink,
    SymlinkLoop,
}

impl SkillDiagnosticCode {
    /// 中文类别名。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::MissingFrontmatter => "缺少文件头信息",
            Self::UnterminatedFrontmatter => "文件头未结束",
            Self::MissingName => "缺少名称",
            Self::InvalidName => "名称无效",
            Self::MissingDescription => "缺少描述",
            Self::DescriptionTooLong => "描述过长",
            Self::InvalidFrontmatter => "文件头格式错误",
            Self::DuplicateName => "重名",
            Self::UntrustedWorkspace => "工作区未受信任",
            Self::Io => "读取失败",
            Self::InvalidZip => "压缩包损坏",
            Self::ZipSlip => "压缩包路径不安全",
            Self::ZipTooLarge => "压缩包过大",
            Self::BrokenLink => "符号链接失效",
            Self::SymlinkLoop => "符号链接循环",
        }
    }
}

/// 单个无效项 / 被跳过项的诊断；不影响其他技能。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDiagnostic {
    /// 相关文件或目录。
    pub path: PathBuf,
    /// 机器可读类别。
    pub code: SkillDiagnosticCode,
    /// 中文说明。
    pub message: String,
}

/// 一次发现的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SkillDiscovery {
    /// 有效技能（按来源与名称稳定排序）。
    pub skills: Vec<SkillEntry>,
    /// 无效项与跳过原因。
    pub diagnostics: Vec<SkillDiagnostic>,
}

impl SkillDiscovery {
    /// 按展示名查找有效技能。
    pub fn get(&self, name: &str) -> Option<&SkillEntry> {
        self.skills.iter().find(|skill| skill.name == name)
    }
}

#[derive(Debug, Clone)]
struct Candidate {
    source_dir: PathBuf,
    entry_path: PathBuf,
    source_kind: SkillSourceKind,
}

fn absolute_path(path: &Path) -> ServiceResult<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(ServiceError::invalid_input("路径不能为空"));
    }
    std::path::absolute(path)
        .map_err(|error| ServiceError::invalid_input(format!("路径无效 {}：{error}", path.display())))
}

fn parse_error_code(error: &SkillParseError) -> SkillDiagnosticCode {
    match error {
        SkillParseError::MissingFrontmatter => SkillDiagnosticCode::MissingFrontmatter,
        SkillParseError::UnterminatedFrontmatter => SkillDiagnosticCode::UnterminatedFrontmatter,
        SkillParseError::MissingName => SkillDiagnosticCode::MissingName,
        SkillParseError::InvalidName(_) => SkillDiagnosticCode::InvalidName,
        SkillParseError::MissingDescription => SkillDiagnosticCode::MissingDescription,
        SkillParseError::DescriptionTooLong(_) => SkillDiagnosticCode::DescriptionTooLong,
        SkillParseError::InvalidFrontmatter(_) => SkillDiagnosticCode::InvalidFrontmatter,
    }
}

fn skipped_dir(name: &str) -> bool {
    name.starts_with('.')
        || matches!(name, "node_modules" | "target" | "__pycache__" | "venv" | "dist" | "build")
}

fn collect_candidates(
    dir: &Path,
    depth: usize,
    at_root: bool,
    visited: &mut BTreeSet<PathBuf>,
    diagnostics: &mut Vec<SkillDiagnostic>,
    out: &mut Vec<Candidate>,
) {
    if depth > MAX_SCAN_DEPTH {
        return;
    }
    let canonical = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited.insert(canonical) {
        diagnostics.push(SkillDiagnostic {
            path: dir.to_path_buf(),
            code: SkillDiagnosticCode::SymlinkLoop,
            message: format!("检测到符号链接循环或重复目录，已跳过：{}", dir.display()),
        });
        return;
    }
    let read_dir = match fs::read_dir(dir) {
        Ok(read_dir) => read_dir,
        Err(error) => {
            if depth == 0 {
                diagnostics.push(SkillDiagnostic {
                    path: dir.to_path_buf(),
                    code: SkillDiagnosticCode::Io,
                    message: format!("无法读取技能目录 {}：{error}", dir.display()),
                });
            }
            return;
        }
    };
    let mut entries: Vec<fs::DirEntry> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by(|a, b| {
        let left = a.file_name().to_string_lossy().to_lowercase();
        let right = b.file_name().to_string_lossy().to_lowercase();
        left.cmp(&right).then_with(|| a.file_name().cmp(&b.file_name()))
    });
    let mut skill_file: Option<PathBuf> = None;
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut markdowns: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let name = entry.file_name();
        let name_lossy = name.to_string_lossy();
        let path = entry.path();
        // fs::metadata 跟随符号链接 / junction；失效链接只产生 Warning 诊断，不致命。
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                let is_link =
                    fs::symlink_metadata(&path).map(|meta| meta.file_type().is_symlink()).unwrap_or(false);
                if is_link {
                    diagnostics.push(SkillDiagnostic {
                        path,
                        code: SkillDiagnosticCode::BrokenLink,
                        message: format!("符号链接失效，已跳过：{error}"),
                    });
                }
                continue;
            }
        };
        if metadata.is_dir() {
            if !skipped_dir(&name_lossy) {
                dirs.push(path);
            }
        } else if metadata.is_file() {
            if name_lossy.eq_ignore_ascii_case(SKILL_FILE_NAME) {
                skill_file = Some(path);
            } else if at_root && name_lossy.to_lowercase().ends_with(".md") {
                markdowns.push(path);
            }
        }
    }
    if let Some(entry_path) = skill_file {
        out.push(Candidate {
            source_dir: dir.to_path_buf(),
            entry_path,
            source_kind: SkillSourceKind::Directory,
        });
        return;
    }
    for entry_path in markdowns {
        out.push(Candidate {
            source_dir: dir.to_path_buf(),
            entry_path,
            source_kind: SkillSourceKind::Markdown,
        });
    }
    for sub in dirs {
        collect_candidates(&sub, depth + 1, false, visited, diagnostics, out);
    }
}

fn scope_slug(scope: &Scope) -> String {
    match scope {
        Scope::Global => "global".to_string(),
        Scope::Workspace(id) => format!("ws-{id}"),
    }
}

fn location_slug(location: SkillLocation) -> &'static str {
    match location {
        SkillLocation::Library => "library",
        SkillLocation::ProjectAgents => "project-agents",
        SkillLocation::ProjectPi => "project-pi",
        SkillLocation::AppDirectory => "app-directory",
        SkillLocation::GlobalAgent => "global-agent",
        SkillLocation::PiAgentSkills => "pi-agent-skills",
        SkillLocation::UserAgentsSkills => "user-agents-skills",
        SkillLocation::AncestorAgents => "ancestor-agents",
        SkillLocation::CustomGlobal => "custom-global",
        SkillLocation::CustomWorkspace => "custom-workspace",
    }
}

fn build_entry(
    doc: &SkillDocument,
    scope: &Scope,
    location: SkillLocation,
    source_kind: SkillSourceKind,
    source_dir: PathBuf,
    entry_path: PathBuf,
) -> SkillEntry {
    let source_dir = absolute_path(&source_dir).unwrap_or(source_dir);
    let entry_path = absolute_path(&entry_path).unwrap_or(entry_path);
    SkillEntry {
        id: format!("skill:{}:{}:{}", scope_slug(scope), location_slug(location), doc.name),
        name: doc.name.clone(),
        description: doc.description.clone(),
        version: doc.version.clone(),
        license: doc.license.clone(),
        scope: scope.clone(),
        location,
        source_kind,
        source_dir,
        entry_path,
        model_invocable: doc.model_invocable,
        user_invocable: doc.user_invocable,
    }
}

fn scan_root(
    root: &Path,
    scope: &Scope,
    location: SkillLocation,
    seen: &mut BTreeMap<String, PathBuf>,
    out: &mut Vec<SkillEntry>,
    diagnostics: &mut Vec<SkillDiagnostic>,
) {
    let root_meta = match fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(_) => return,
    };
    let followed = match fs::metadata(root) {
        Ok(meta) => meta,
        Err(error) => {
            if root_meta.file_type().is_symlink() {
                diagnostics.push(SkillDiagnostic {
                    path: root.to_path_buf(),
                    code: SkillDiagnosticCode::BrokenLink,
                    message: format!("技能根符号链接失效，已跳过 {}：{error}", root.display()),
                });
            }
            return;
        }
    };
    if !followed.is_dir() {
        diagnostics.push(SkillDiagnostic {
            path: root.to_path_buf(),
            code: SkillDiagnosticCode::Io,
            message: format!("技能路径不是目录：{}", root.display()),
        });
        return;
    }
    let mut candidates = Vec::new();
    let mut visited = BTreeSet::new();
    collect_candidates(root, 0, true, &mut visited, diagnostics, &mut candidates);
    for candidate in candidates {
        let text = match fs::read_to_string(&candidate.entry_path) {
            Ok(text) => text,
            Err(error) => {
                diagnostics.push(SkillDiagnostic {
                    path: candidate.entry_path.clone(),
                    code: SkillDiagnosticCode::Io,
                    message: format!("无法读取 {}：{error}", candidate.entry_path.display()),
                });
                continue;
            }
        };
        let doc = match parse_skill_markdown(&text) {
            Ok(doc) => doc,
            Err(error) => {
                diagnostics.push(SkillDiagnostic {
                    path: candidate.entry_path.clone(),
                    code: parse_error_code(&error),
                    message: format!("{}：{}", candidate.entry_path.display(), error.message_zh()),
                });
                continue;
            }
        };
        if let Some(first) = seen.get(&doc.name) {
            diagnostics.push(SkillDiagnostic {
                path: candidate.entry_path.clone(),
                code: SkillDiagnosticCode::DuplicateName,
                message: format!(
                    "技能名重复：「{}」已在 {} 定义，忽略 {}",
                    doc.name,
                    first.display(),
                    candidate.entry_path.display()
                ),
            });
            continue;
        }
        seen.insert(doc.name.clone(), candidate.entry_path.clone());
        out.push(build_entry(
            &doc,
            scope,
            location,
            candidate.source_kind,
            candidate.source_dir,
            candidate.entry_path,
        ));
    }
}

fn copy_dir_recursive(
    source: &Path,
    destination: &Path,
    files: &mut usize,
    bytes: &mut u64,
) -> ServiceResult<()> {
    let metadata = fs::symlink_metadata(source)
        .map_err(|error| ServiceError::unavailable(format!("无法读取 {}：{error}", source.display())))?;
    if metadata.file_type().is_symlink() {
        return Err(ServiceError::invalid_input(format!("技能目录不能包含符号链接：{}", source.display())));
    }
    if !metadata.is_dir() {
        return Err(ServiceError::invalid_input(format!("不是目录：{}", source.display())));
    }
    fs::create_dir_all(destination).map_err(|error| {
        ServiceError::unavailable(format!("无法创建目录 {}：{error}", destination.display()))
    })?;
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(source)
        .map_err(|error| ServiceError::unavailable(format!("无法读取目录 {}：{error}", source.display())))?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name_lossy = name.to_string_lossy();
        let file_type = entry.file_type().map_err(|error| {
            ServiceError::unavailable(format!("无法读取 {}：{error}", entry.path().display()))
        })?;
        if file_type.is_symlink() {
            return Err(ServiceError::invalid_input(format!(
                "技能目录不能包含符号链接：{}",
                entry.path().display()
            )));
        }
        if file_type.is_dir() {
            if skipped_dir(&name_lossy) {
                continue;
            }
            copy_dir_recursive(&entry.path(), &destination.join(&name), files, bytes)?;
        } else if file_type.is_file() {
            *files += 1;
            let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            *bytes = bytes.saturating_add(size);
            if *files > MAX_COPY_FILES || *bytes > MAX_COPY_BYTES {
                return Err(ServiceError::invalid_input("技能目录过大（文件数或总字节数超过上限）"));
            }
            fs::copy(entry.path(), destination.join(&name)).map_err(|error| {
                ServiceError::unavailable(format!("无法复制 {}：{error}", entry.path().display()))
            })?;
        }
    }
    Ok(())
}

/// Skill 目录扫描器与技能库管理者。
///
/// 它不访问数据库；启用状态、分组与生效判定由 [`crate::Catalog`] 结合 just-store 完成。
#[derive(Debug, Clone)]
pub struct SkillCatalog {
    library_root: PathBuf,
    external_roots: Vec<(PathBuf, SkillLocation)>,
    home_dir: Option<PathBuf>,
}

/// 用户主目录（`USERPROFILE` 优先，其次 `HOME`；仅用于默认技能根与祖先边界）。
pub fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|value| !value.is_empty()))
        .map(PathBuf::from)
}

/// pi 的全局 agent 目录（`PI_CODING_AGENT_DIR` 优先，其次 `~/.pi/agent`）。
pub fn pi_agent_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("PI_CODING_AGENT_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    user_home_dir().map(|home| home.join(".pi").join("agent"))
}

impl SkillCatalog {
    /// 用调用方给出的应用技能库目录构造（目录可以尚不存在）。
    pub fn new(library_root: impl Into<PathBuf>) -> Self {
        Self { library_root: library_root.into(), external_roots: Vec::new(), home_dir: user_home_dir() }
    }

    /// 不含应用技能库的目录集合（仅用于扫描指定外部根，如 pi 迁移）。
    pub fn empty() -> Self {
        Self { library_root: PathBuf::new(), external_roots: Vec::new(), home_dir: user_home_dir() }
    }

    /// 覆盖祖先 `.agents/skills` 搜索的家目录边界（测试用；避免读真实用户目录）。
    pub fn with_home_dir(mut self, home: impl Into<PathBuf>) -> Self {
        self.home_dir = Some(home.into());
        self
    }

    /// 追加一个默认读取的外部技能根目录（只读、全局作用域；目录不存在时静默跳过）。
    pub fn with_external_root(mut self, root: impl Into<PathBuf>, location: SkillLocation) -> Self {
        self.external_roots.push((root.into(), location));
        self
    }

    /// 当前追加的外部技能根目录。
    pub fn external_roots(&self) -> &[(PathBuf, SkillLocation)] {
        &self.external_roots
    }

    /// 应用技能库目录。
    pub fn library_root(&self) -> &Path {
        &self.library_root
    }

    /// 扫描应用技能库；若给出工作区且 `trusted`，再扫描其 `.agents/skills` 与 `.pi/skills`
    /// （以及到仓库根/家目录为止的祖先 `.agents/skills`）。
    pub fn discover(&self, workspace: Option<&Workspace>) -> SkillDiscovery {
        self.discover_with_roots(workspace, &[], &[])
    }

    /// 带自定义根（按顺序、仅 trusted 工作区读取工作区根）的完整发现。
    pub fn discover_with_roots(
        &self,
        workspace: Option<&Workspace>,
        custom_global: &[PathBuf],
        custom_workspace: &[PathBuf],
    ) -> SkillDiscovery {
        let mut skills = Vec::new();
        let mut diagnostics = Vec::new();
        let mut global_seen: BTreeMap<String, PathBuf> = BTreeMap::new();
        scan_root(
            &self.library_root,
            &Scope::Global,
            SkillLocation::Library,
            &mut global_seen,
            &mut skills,
            &mut diagnostics,
        );
        for (root, location) in &self.external_roots {
            scan_root(root, &Scope::Global, *location, &mut global_seen, &mut skills, &mut diagnostics);
        }
        for root in custom_global {
            scan_root(
                root,
                &Scope::Global,
                SkillLocation::CustomGlobal,
                &mut global_seen,
                &mut skills,
                &mut diagnostics,
            );
        }
        if let Some(workspace) = workspace {
            let base = PathBuf::from(&workspace.path);
            let roots =
                [(".agents/skills", SkillLocation::ProjectAgents), (".pi/skills", SkillLocation::ProjectPi)];
            if workspace.trusted {
                let scope = Scope::Workspace(workspace.id.clone());
                let mut workspace_seen: BTreeMap<String, PathBuf> = BTreeMap::new();
                for (relative, location) in roots {
                    let root = base.join(relative);
                    scan_root(&root, &scope, location, &mut workspace_seen, &mut skills, &mut diagnostics);
                }
                for ancestor in self.ancestor_agent_roots(&base) {
                    scan_root(
                        &ancestor,
                        &scope,
                        SkillLocation::AncestorAgents,
                        &mut workspace_seen,
                        &mut skills,
                        &mut diagnostics,
                    );
                }
                for root in custom_workspace {
                    scan_root(
                        root,
                        &scope,
                        SkillLocation::CustomWorkspace,
                        &mut workspace_seen,
                        &mut skills,
                        &mut diagnostics,
                    );
                }
            } else {
                for (relative, _location) in roots {
                    let root = base.join(relative);
                    if root.exists() {
                        diagnostics.push(SkillDiagnostic {
                            path: root,
                            code: SkillDiagnosticCode::UntrustedWorkspace,
                            message: format!(
                                "工作区「{}」尚未受信任，已跳过 {} 中的项目技能",
                                workspace.display_name, relative
                            ),
                        });
                    }
                }
            }
        }
        skills.sort_by(|a, b| {
            a.location
                .cmp(&b.location)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.entry_path.cmp(&b.entry_path))
        });
        SkillDiscovery { skills, diagnostics }
    }

    /// 从工作区目录向上查找 `.agents/skills`，到仓库根（含 `.git` 的目录）或家目录为止。
    pub(crate) fn ancestor_agent_roots(&self, workspace_dir: &Path) -> Vec<PathBuf> {
        let base = absolute_path(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());
        let home = self.home_dir.as_ref().map(|dir| fs::canonicalize(dir).unwrap_or_else(|_| dir.clone()));
        let mut out = Vec::new();
        let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
        let mut cursor = base.parent().map(Path::to_path_buf);
        while let Some(dir) = cursor {
            let dir_canon = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            if let Some(home) = &home {
                if &dir_canon == home {
                    break;
                }
            }
            let candidate = dir.join(".agents").join("skills");
            if candidate.is_dir() {
                let canon = fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
                if seen.insert(canon) {
                    out.push(candidate);
                }
            }
            // 仓库根：包含该目录的 .agents/skills 后停止继续向上。
            if dir.join(".git").exists() {
                break;
            }
            let parent = dir.parent().map(Path::to_path_buf);
            if parent.as_deref() == Some(dir.as_path()) {
                break;
            }
            cursor = parent;
        }
        out
    }

    /// 在发现结果里按关键词搜索（name / description / 全文；空白分词为 AND，忽略大小写）。
    pub fn search(&self, workspace: Option<&Workspace>, query: &str) -> SkillDiscovery {
        self.search_with_roots(workspace, &[], &[], query)
    }

    /// 带自定义根的关键词搜索。
    pub fn search_with_roots(
        &self,
        workspace: Option<&Workspace>,
        custom_global: &[PathBuf],
        custom_workspace: &[PathBuf],
        query: &str,
    ) -> SkillDiscovery {
        let discovery = self.discover_with_roots(workspace, custom_global, custom_workspace);
        let terms: Vec<String> = query.split_whitespace().map(|term| term.to_lowercase()).collect();
        if terms.is_empty() {
            return discovery;
        }
        let skills = discovery
            .skills
            .into_iter()
            .filter(|skill| {
                let content = skill.read_full_text().unwrap_or_default();
                let haystack = format!("{}\n{}\n{}", skill.name, skill.description, content).to_lowercase();
                terms.iter().all(|term| haystack.contains(term))
            })
            .collect();
        SkillDiscovery { skills, diagnostics: discovery.diagnostics }
    }

    /// 读取技能全文。
    pub fn read_full_text(&self, entry: &SkillEntry) -> ServiceResult<String> {
        entry.read_full_text()
    }

    fn ensure_root(&self, root: &Path) -> ServiceResult<PathBuf> {
        fs::create_dir_all(root).map_err(|error| {
            ServiceError::unavailable(format!("无法创建技能目录 {}：{error}", root.display()))
        })?;
        absolute_path(root)
    }

    fn staging_path(&self, library: &Path, kind: &str) -> PathBuf {
        let seq = IMPORT_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        library.join(format!(".{kind}-{}-{nanos:x}-{seq:x}", std::process::id()))
    }

    /// 按解析后的 name 检查目标技能根冲突：同时匹配 `<name>` 与 `<name>.md`（Windows 忽略大小写），
    /// 也覆盖根内嵌套目录中声明同名 name 的技能。
    fn find_root_name_conflict(
        &self,
        root: &Path,
        name: &str,
        scope: &Scope,
        location: SkillLocation,
    ) -> ServiceResult<Option<PathBuf>> {
        let dir_lower = name.to_lowercase();
        let md_lower = format!("{dir_lower}.md");
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                let file_name = entry.file_name().to_string_lossy().to_lowercase();
                if file_name == dir_lower || file_name == md_lower {
                    return Ok(Some(entry.path()));
                }
            }
        }
        let mut seen = BTreeMap::new();
        let mut skills = Vec::new();
        let mut diagnostics = Vec::new();
        scan_root(root, scope, location, &mut seen, &mut skills, &mut diagnostics);
        if let Some(existing) = skills.iter().find(|skill| skill.name.to_lowercase() == dir_lower) {
            return Ok(Some(existing.entry_path.clone()));
        }
        Ok(None)
    }

    /// 把一个含 `SKILL.md` 的目录复制进指定技能根（全局技能库或受信工作区 `.agents/skills`）。
    pub fn add_directory_to(
        &self,
        source: &Path,
        root: &Path,
        scope: &Scope,
        location: SkillLocation,
    ) -> ServiceResult<SkillEntry> {
        let source_abs = absolute_path(source)?;
        let metadata = fs::metadata(&source_abs).map_err(|error| {
            ServiceError::invalid_input(format!("找不到技能目录 {}：{error}", source.display()))
        })?;
        if !metadata.is_dir() {
            return Err(ServiceError::invalid_input(format!("不是目录：{}", source.display())));
        }
        let entry_file = source_abs.join(SKILL_FILE_NAME);
        if !entry_file.is_file() {
            return Err(ServiceError::invalid_input(format!(
                "目录不是技能目录（缺少入口说明文件）：{}",
                source.display()
            )));
        }
        let text = fs::read_to_string(&entry_file).map_err(|error| {
            ServiceError::invalid_input(format!("无法读取 {}：{error}", entry_file.display()))
        })?;
        let doc = parse_skill_markdown(&text).map_err(|error| {
            ServiceError::invalid_input(format!(
                "技能无效（{}）：{}",
                entry_file.display(),
                error.message_zh()
            ))
        })?;
        let library = self.ensure_root(root)?;
        if let Some(existing) = self.find_root_name_conflict(&library, &doc.name, scope, location)? {
            return Err(ServiceError::conflict(format!(
                "目标技能目录中已存在同名技能「{}」（{}）",
                doc.name,
                existing.display()
            )));
        }
        let destination = library.join(&doc.name);
        let staging = self.staging_path(&library, "import-dir");
        let mut files = 0usize;
        let mut bytes = 0u64;
        if let Err(error) = copy_dir_recursive(&source_abs, &staging, &mut files, &mut bytes) {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
        if let Err(error) = fs::rename(&staging, &destination) {
            let _ = fs::remove_dir_all(&staging);
            return Err(ServiceError::unavailable(format!("无法把技能移入技能库：{error}")));
        }
        Ok(build_entry(
            &doc,
            scope,
            location,
            SkillSourceKind::Directory,
            destination.clone(),
            destination.join(SKILL_FILE_NAME),
        ))
    }

    /// 把一个独立 Markdown 技能文件复制进指定技能根；同名冲突返回 Conflict。
    pub fn add_markdown_to(
        &self,
        source: &Path,
        root: &Path,
        scope: &Scope,
        location: SkillLocation,
    ) -> ServiceResult<SkillEntry> {
        let source_abs = absolute_path(source)?;
        let metadata = fs::metadata(&source_abs).map_err(|error| {
            ServiceError::invalid_input(format!("找不到技能说明文档 {}：{error}", source.display()))
        })?;
        if !metadata.is_file() {
            return Err(ServiceError::invalid_input(format!("不是文件：{}", source.display())));
        }
        let extension = source_abs.extension().and_then(|value| value.to_str()).unwrap_or_default();
        if !extension.eq_ignore_ascii_case("md") {
            return Err(ServiceError::invalid_input("请选择扩展名为 .md 的技能说明文档"));
        }
        let text = fs::read_to_string(&source_abs).map_err(|error| {
            ServiceError::invalid_input(format!("无法读取 {}：{error}", source_abs.display()))
        })?;
        let doc = parse_skill_markdown(&text).map_err(|error| {
            ServiceError::invalid_input(format!(
                "技能无效（{}）：{}",
                source_abs.display(),
                error.message_zh()
            ))
        })?;
        let library = self.ensure_root(root)?;
        if let Some(existing) = self.find_root_name_conflict(&library, &doc.name, scope, location)? {
            return Err(ServiceError::conflict(format!(
                "目标技能目录中已存在同名技能「{}」（{}）",
                doc.name,
                existing.display()
            )));
        }
        let destination = library.join(format!("{}.md", doc.name));
        let staging = self.staging_path(&library, "import-md");
        if let Err(error) = fs::write(&staging, &text) {
            let _ = fs::remove_file(&staging);
            return Err(ServiceError::unavailable(format!("无法写入技能库：{error}")));
        }
        if let Err(error) = fs::rename(&staging, &destination) {
            let _ = fs::remove_file(&staging);
            return Err(ServiceError::unavailable(format!("无法把技能移入技能库：{error}")));
        }
        Ok(build_entry(&doc, scope, location, SkillSourceKind::Markdown, library.clone(), destination))
    }

    /// 导入 ZIP 中的 Skill（`SKILL.md` 目录或顶层 Markdown）；坏包/越界路径/无效技能返回中文错误。
    ///
    /// 整包原子：任何技能无效或重名时不写入任何条目。
    pub fn add_zip_to(
        &self,
        source: &Path,
        root: &Path,
        scope: &Scope,
        location: SkillLocation,
    ) -> ServiceResult<Vec<SkillEntry>> {
        let source_abs = absolute_path(source)?;
        let metadata = fs::metadata(&source_abs).map_err(|error| {
            ServiceError::invalid_input(format!("找不到压缩包 {}：{error}", source.display()))
        })?;
        if !metadata.is_file() {
            return Err(ServiceError::invalid_input(format!("不是文件：{}", source.display())));
        }
        if metadata.len() > zip::MAX_ARCHIVE_BYTES as u64 {
            return Err(ServiceError::invalid_input("压缩包过大"));
        }
        let bytes = fs::read(&source_abs).map_err(|error| {
            ServiceError::unavailable(format!("无法读取压缩包 {}：{error}", source.display()))
        })?;
        let library = self.ensure_root(root)?;
        let staging = self.staging_path(&library, "import-zip");
        if let Err(error) = zip::extract_to(&bytes, &staging) {
            let _ = fs::remove_dir_all(&staging);
            let label = match error.kind {
                ZipErrorKind::Corrupt => "压缩包已损坏",
                ZipErrorKind::Unsupported => "不支持的压缩包格式",
                ZipErrorKind::TooLarge => "压缩包过大",
                ZipErrorKind::UnsafePath => "压缩包包含不安全路径",
            };
            return Err(ServiceError::invalid_input(format!("{label}：{}", error.message)));
        }
        let mut diagnostics = Vec::new();
        let mut candidates = Vec::new();
        let mut visited = BTreeSet::new();
        collect_candidates(&staging, 0, true, &mut visited, &mut diagnostics, &mut candidates);
        // 压缩包里若存在 SKILL.md 目录技能，忽略根级的说明性 Markdown（例如 README.md）。
        if candidates.iter().any(|candidate| candidate.source_kind == SkillSourceKind::Directory) {
            candidates.retain(|candidate| candidate.source_kind == SkillSourceKind::Directory);
        }
        if let Some(first) = diagnostics.first() {
            let _ = fs::remove_dir_all(&staging);
            return Err(ServiceError::invalid_input(format!("压缩包内容无效：{}", first.message)));
        }
        let mut parsed: Vec<(SkillDocument, Candidate)> = Vec::new();
        for candidate in candidates {
            let relative =
                candidate.entry_path.strip_prefix(&staging).unwrap_or(&candidate.entry_path).to_path_buf();
            let text = match fs::read_to_string(&candidate.entry_path) {
                Ok(text) => text,
                Err(error) => {
                    let _ = fs::remove_dir_all(&staging);
                    return Err(ServiceError::invalid_input(format!(
                        "无法读取压缩包条目 {}：{error}",
                        relative.display()
                    )));
                }
            };
            match parse_skill_markdown(&text) {
                Ok(doc) => parsed.push((doc, candidate)),
                Err(error) => {
                    let _ = fs::remove_dir_all(&staging);
                    return Err(ServiceError::invalid_input(format!(
                        "压缩包中的技能无效（{}）：{}",
                        relative.display(),
                        error.message_zh()
                    )));
                }
            }
        }
        if parsed.is_empty() {
            let _ = fs::remove_dir_all(&staging);
            return Err(ServiceError::invalid_input(
                "压缩包里没有可识别的技能（需要包含入口说明文件，或带文件头信息的说明文档）",
            ));
        }
        let mut names: BTreeSet<String> = BTreeSet::new();
        let mut moves: Vec<(PathBuf, SkillSourceKind, PathBuf)> = Vec::new();
        for (doc, candidate) in &parsed {
            if !names.insert(doc.name.clone()) {
                let _ = fs::remove_dir_all(&staging);
                return Err(ServiceError::conflict(format!("压缩包内包含重名技能「{}」", doc.name)));
            }
            if let Some(existing) = self.find_root_name_conflict(&library, &doc.name, scope, location)? {
                let _ = fs::remove_dir_all(&staging);
                return Err(ServiceError::conflict(format!(
                    "目标技能目录中已存在同名技能「{}」（{}）",
                    doc.name,
                    existing.display()
                )));
            }
            let destination = match candidate.source_kind {
                SkillSourceKind::Directory => library.join(&doc.name),
                SkillSourceKind::Markdown => library.join(format!("{}.md", doc.name)),
            };
            let source_path = match candidate.source_kind {
                SkillSourceKind::Directory => candidate.source_dir.clone(),
                SkillSourceKind::Markdown => candidate.entry_path.clone(),
            };
            moves.push((destination, candidate.source_kind, source_path));
        }
        let mut moved: Vec<(PathBuf, SkillSourceKind)> = Vec::new();
        for (destination, source_kind, source_path) in &moves {
            if let Err(error) = fs::rename(source_path, destination) {
                for (path, kind) in moved.iter().rev() {
                    match kind {
                        SkillSourceKind::Directory => {
                            let _ = fs::remove_dir_all(path);
                        }
                        SkillSourceKind::Markdown => {
                            let _ = fs::remove_file(path);
                        }
                    }
                }
                let _ = fs::remove_dir_all(&staging);
                return Err(ServiceError::unavailable(format!("无法把技能移入技能库：{error}")));
            }
            moved.push((destination.clone(), *source_kind));
        }
        let _ = fs::remove_dir_all(&staging);
        let mut entries = Vec::new();
        for ((doc, _candidate), (destination, kind, _)) in parsed.iter().zip(moves.iter()) {
            let (source_dir, entry_path) = match kind {
                SkillSourceKind::Directory => (destination.clone(), destination.join(SKILL_FILE_NAME)),
                SkillSourceKind::Markdown => (library.clone(), destination.clone()),
            };
            entries.push(build_entry(doc, scope, location, *kind, source_dir, entry_path));
        }
        Ok(entries)
    }

    /// 把一个含 `SKILL.md` 的目录复制进应用技能库；同名冲突返回 Conflict。
    pub fn add_directory(&self, source: &Path) -> ServiceResult<SkillEntry> {
        self.add_directory_to(source, &self.library_root, &Scope::Global, SkillLocation::Library)
    }

    /// 把一个独立 Markdown 技能文件复制进应用技能库；同名冲突返回 Conflict。
    pub fn add_markdown(&self, source: &Path) -> ServiceResult<SkillEntry> {
        self.add_markdown_to(source, &self.library_root, &Scope::Global, SkillLocation::Library)
    }

    /// 导入 ZIP 中的 Skill 到应用技能库。
    pub fn add_zip(&self, source: &Path) -> ServiceResult<Vec<SkillEntry>> {
        self.add_zip_to(source, &self.library_root, &Scope::Global, SkillLocation::Library)
    }

    /// 删除可写来源（应用技能库或受信工作区技能目录）的技能，并暂存到隐藏回收区供撤销。
    ///
    /// `allowed_root` 是技能来源允许的根目录（库根或工作区根）；目标必须严格位于其下且不能是符号链接。
    pub fn delete_with_undo(&self, entry: &SkillEntry, allowed_root: &Path) -> ServiceResult<DeletedSkill> {
        let library = absolute_path(&self.library_root)?;
        let target = match entry.source_kind {
            SkillSourceKind::Directory => &entry.source_dir,
            SkillSourceKind::Markdown => &entry.entry_path,
        };
        let target_abs = absolute_path(target)?;
        let root_abs = absolute_path(allowed_root)?;
        let root_canon = fs::canonicalize(&root_abs).unwrap_or(root_abs);
        let target_canon = fs::canonicalize(&target_abs).unwrap_or(target_abs);
        if target_canon == root_canon || !target_canon.starts_with(&root_canon) {
            return Err(ServiceError::permission_denied("拒绝删除允许技能目录之外的路径"));
        }
        let metadata = fs::symlink_metadata(&target_canon).map_err(|error| {
            ServiceError::not_found(format!("技能不存在：{}（{error}）", target.display()))
        })?;
        if metadata.file_type().is_symlink() {
            return Err(ServiceError::permission_denied("拒绝删除符号链接"));
        }
        let trash_base = library.join(".just-trash");
        fs::create_dir_all(&trash_base)
            .map_err(|error| ServiceError::unavailable(format!("无法创建技能回收区：{error}")))?;
        let seq = IMPORT_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let token = format!("del-{}-{nanos:x}-{seq:x}", std::process::id());
        let trash_dir = trash_base.join(&token);
        fs::create_dir_all(&trash_dir)
            .map_err(|error| ServiceError::unavailable(format!("无法创建删除暂存目录：{error}")))?;
        let payload = trash_dir.join(match entry.source_kind {
            SkillSourceKind::Directory => "payload-dir",
            SkillSourceKind::Markdown => "payload-file",
        });
        if let Err(error) =
            move_path(&target_canon, &payload, entry.source_kind == SkillSourceKind::Directory)
        {
            let _ = fs::remove_dir_all(&trash_dir);
            return Err(error);
        }
        let deleted = DeletedSkill {
            token: token.clone(),
            name: entry.name.clone(),
            original_path: target_canon,
            source_kind: entry.source_kind,
        };
        let meta = serde_json::to_string(&deleted)
            .map_err(|error| ServiceError::internal(format!("无法保存删除快照：{error}")))?;
        if let Err(error) = fs::write(trash_dir.join("meta.json"), meta) {
            let _ =
                move_path(&payload, &deleted.original_path, entry.source_kind == SkillSourceKind::Directory);
            let _ = fs::remove_dir_all(&trash_dir);
            return Err(ServiceError::unavailable(format!("无法保存删除快照：{error}")));
        }
        Ok(deleted)
    }

    /// 还原 [`delete_with_undo`] 暂存的技能；原路径已存在时返回 Conflict。
    pub fn restore_deleted(&self, deleted: &DeletedSkill) -> ServiceResult<()> {
        let library = absolute_path(&self.library_root)?;
        let trash_dir = library.join(".just-trash").join(&deleted.token);
        let payload = trash_dir.join(match deleted.source_kind {
            SkillSourceKind::Directory => "payload-dir",
            SkillSourceKind::Markdown => "payload-file",
        });
        if !payload.exists() {
            return Err(ServiceError::not_found(format!("删除暂存不存在或已还原：{}", deleted.name)));
        }
        if deleted.original_path.exists() {
            return Err(ServiceError::conflict(format!(
                "无法还原技能「{}」：原位置已存在同名文件或目录（{}）",
                deleted.name,
                deleted.original_path.display()
            )));
        }
        if let Some(parent) = deleted.original_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| ServiceError::unavailable(format!("无法创建技能还原目录：{error}")))?;
        }
        move_path(&payload, &deleted.original_path, deleted.source_kind == SkillSourceKind::Directory)?;
        let _ = fs::remove_dir_all(&trash_dir);
        Ok(())
    }

    /// 删除技能库中的技能（项目来源永远只读，返回 PermissionDenied）；文件暂存在库内隐藏回收区。
    pub fn delete(&self, entry: &SkillEntry) -> ServiceResult<()> {
        if entry.location != SkillLocation::Library {
            return Err(ServiceError::permission_denied("项目技能为只读来源，不能从技能库删除"));
        }
        self.delete_with_undo(entry, &self.library_root).map(|_| ())
    }
}

fn move_path(source: &Path, destination: &Path, is_dir: bool) -> ServiceResult<()> {
    if fs::rename(source, destination).is_ok() {
        return Ok(());
    }
    if is_dir {
        let mut files = 0usize;
        let mut bytes = 0u64;
        copy_dir_recursive(source, destination, &mut files, &mut bytes).and_then(|_| {
            fs::remove_dir_all(source)
                .map_err(|error| ServiceError::unavailable(format!("无法移除原技能目录：{error}")))
        })
    } else {
        fs::copy(source, destination)
            .map(|_| ())
            .map_err(|error| ServiceError::unavailable(format!("无法复制技能文件：{error}")))
            .and_then(|_| {
                fs::remove_file(source)
                    .map_err(|error| ServiceError::unavailable(format!("无法移除原技能文件：{error}")))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_library() -> (tempfile::TempDir, SkillCatalog) {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("library");
        (dir, SkillCatalog::new(&library))
    }

    #[test]
    fn rejects_bad_zip_without_touching_library() {
        let (dir, catalog) = temp_library();
        let bad = dir.path().join("bad.zip");
        fs::write(&bad, b"this is not a zip").unwrap();
        let error = catalog.add_zip(&bad).unwrap_err();
        assert!(error.message().contains("压缩包"), "{}", error.message());
        let discovery = catalog.discover(None);
        assert!(discovery.skills.is_empty());
        assert!(discovery.diagnostics.is_empty());
    }
}
