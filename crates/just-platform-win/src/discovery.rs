//! PowerShell 7 的发现与版本校验。
//!
//! 发现顺序固定为：用户明确设置的路径 → PATH 中的 `pwsh.exe` →
//! `%ProgramFiles%\PowerShell\7\pwsh.exe` → 可选的当前用户安装路径。
//! 每个候选都会实际运行版本探测并验证主版本为 7；永远不会把 Windows
//! PowerShell 5.1 的 `powershell.exe` 当作候选，也绝不会静默返回它。

use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::execution::{execute_program, ExecuteRequest, Termination};

/// 单个候选的版本探测超时。
pub const DISCOVERY_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

const VERSION_COMMAND: &str = "$PSVersionTable.PSVersion.ToString()";
const VERSION_MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// PowerShell 版本号（`$PSVersionTable.PSVersion` 的 major.minor.patch）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PwshVersion {
    /// 主版本号；只有 7 才是受支持的 PowerShell 7。
    pub major: u32,
    /// 次版本号。
    pub minor: u32,
    /// 修订号。
    pub patch: u32,
}

impl PwshVersion {
    /// 从 `$PSVersionTable.PSVersion.ToString()` 或 `pwsh --version` 的输出中解析版本。
    ///
    /// 会先找任意一行里的第一段数字点分序列（例如 `7.6.7` 或 `PowerShell 7.6.7`）。
    pub fn parse(text: &str) -> Option<Self> {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(version) = Self::parse_line(line) {
                return Some(version);
            }
        }
        None
    }

    fn parse_line(line: &str) -> Option<Self> {
        let start = line.find(|character: char| character.is_ascii_digit())?;
        let numeric: String = line[start..]
            .chars()
            .take_while(|character| character.is_ascii_digit() || *character == '.')
            .collect();
        if numeric.is_empty() {
            return None;
        }
        let mut pieces = numeric.split('.');
        let major = pieces.next()?.parse::<u32>().ok()?;
        let minor = pieces.next().and_then(|piece| piece.parse().ok()).unwrap_or(0);
        let patch = pieces.next().and_then(|piece| piece.parse().ok()).unwrap_or(0);
        Some(Self { major, minor, patch })
    }

    /// 是否为受支持的 PowerShell 主版本（必须等于 7）。
    pub fn is_pwsh7(&self) -> bool {
        self.major == 7
    }
}

impl fmt::Display for PwshVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// 候选来自发现顺序中的哪一层。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiscoverySource {
    /// ① 用户明确设置（override_path）。
    ExplicitOverride,
    /// ② PATH 里的 pwsh.exe。
    Path,
    /// ③ %ProgramFiles%/PowerShell/7/pwsh.exe。
    ProgramFiles,
    /// ④ 可选的当前用户安装路径。
    CurrentUser,
}

impl DiscoverySource {
    /// 稳定、机器可读的来源标识。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ExplicitOverride => "override",
            Self::Path => "path",
            Self::ProgramFiles => "program_files",
            Self::CurrentUser => "current_user",
        }
    }
}

impl fmt::Display for DiscoverySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExplicitOverride => f.write_str("用户明确设置"),
            Self::Path => f.write_str("PATH"),
            Self::ProgramFiles => f.write_str("ProgramFiles"),
            Self::CurrentUser => f.write_str("当前用户安装"),
        }
    }
}

/// 一个候选未能成为有效 PowerShell 7 的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryProblem {
    /// 路径不存在。
    NotFound,
    /// 路径存在但不是普通文件。
    NotAFile,
    /// 文件名不是 `pwsh.exe`（例如 Windows PowerShell 5.1 的 `powershell.exe` 会被拒绝）。
    NotPwshExecutableName,
    /// 版本探测无法启动或超时。
    ProbeFailed(String),
    /// 探测到的版本主版本不是 7。
    UnsupportedVersion(PwshVersion),
}

impl fmt::Display for DiscoveryProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("路径不存在"),
            Self::NotAFile => f.write_str("路径不是文件"),
            Self::NotPwshExecutableName => f.write_str("文件名不是 pwsh.exe"),
            Self::ProbeFailed(message) => write!(f, "版本探测失败：{message}"),
            Self::UnsupportedVersion(version) => write!(f, "不是 PowerShell 7（{version}）"),
        }
    }
}

/// 对某个候选的一次尝试：来源、路径和失败原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryAttempt {
    /// 这个候选所属的来源层。
    pub source: DiscoverySource,
    /// 被检查的路径。
    pub path: PathBuf,
    /// 失败原因（只有失败候选才会进入报告）。
    pub problem: DiscoveryProblem,
}

/// 没有可用 PowerShell 7 时的结构化说明。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiscoveryReport {
    /// 按发现顺序记录的候选尝试。
    pub attempts: Vec<DiscoveryAttempt>,
}

/// `discover_pwsh7` 的返回值。
///
/// 没有有效 PowerShell 7 时不会返回任何路径让调用者去“试试 5.1”：要么
/// `Missing`（没有存在的候选），要么 `Invalid`（有候选但版本验证失败）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryOutcome {
    /// 找到并通过主版本 == 7 的验证。
    Found(Pwsh7Install),
    /// 没有候选存在（包括 override 路径不存在的情况）。
    Missing(DiscoveryReport),
    /// 有候选存在，但没有任何一个通过验证。
    Invalid(DiscoveryReport),
}

impl DiscoveryOutcome {
    /// 是否找到了有效安装。
    pub fn is_found(&self) -> bool {
        matches!(self, Self::Found(_))
    }

    /// 找到时返回已验证的安装信息。
    pub fn install(&self) -> Option<&Pwsh7Install> {
        match self {
            Self::Found(install) => Some(install),
            _ => None,
        }
    }

    /// 未找到时返回结构化报告。
    pub fn report(&self) -> Option<&DiscoveryReport> {
        match self {
            Self::Found(_) => None,
            Self::Missing(report) | Self::Invalid(report) => Some(report),
        }
    }
}

/// 已验证的 PowerShell 7 安装信息。
///
/// 字段私有且没有公开构造器：只有 `discover_pwsh7` 的 `Found` 结果能提供它，
/// 这正是 `PwshService::execute` 只接受已验证路径的类型层保证。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pwsh7Install {
    path: PathBuf,
    version: PwshVersion,
    source: DiscoverySource,
}

impl Pwsh7Install {
    pub(crate) fn new(path: PathBuf, version: PwshVersion, source: DiscoverySource) -> Self {
        Self { path, version, source }
    }

    /// 已验证的 pwsh.exe 绝对路径（来自候选所在位置）。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 实测版本号。
    pub fn version(&self) -> &PwshVersion {
        &self.version
    }

    /// 发现来源。
    pub fn source(&self) -> DiscoverySource {
        self.source
    }
}

impl fmt::Display for Pwsh7Install {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PowerShell {}（{}） {}", self.version, self.source.as_str(), self.path.display())
    }
}

/// 用于可控制测试的发现环境（不读进程级环境变量）。
#[derive(Debug, Clone, Default)]
pub struct DiscoveryEnvironment {
    /// 等同于 `PATH` 环境变量的值；按 Windows 的 `;` 分隔。
    pub path: Option<OsString>,
    /// `%ProgramFiles%` 目录。
    pub program_files: Option<PathBuf>,
    /// `%LOCALAPPDATA%` 目录。
    pub local_app_data: Option<PathBuf>,
    /// `%USERPROFILE%` 目录。
    pub user_profile: Option<PathBuf>,
}

impl DiscoveryEnvironment {
    /// 从当前进程的环境变量读取发现环境。
    pub fn from_process() -> Self {
        Self {
            path: std::env::var_os("PATH"),
            program_files: std::env::var_os("ProgramFiles")
                .map(PathBuf::from)
                .or_else(|| Some(PathBuf::from(r"C:\Program Files"))),
            local_app_data: std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
            user_profile: std::env::var_os("USERPROFILE").map(PathBuf::from),
        }
    }
}

/// 发现并验证 PowerShell 7。
///
/// 优先级：① 用户明确设置的 `override_path`（提供后就只看它，不存在返回
/// `Missing`，无效返回 `Invalid`，不会悄悄改用别的候选）② `PATH` 里的
/// `pwsh.exe` ③ `%ProgramFiles%\PowerShell\7\pwsh.exe` ④ 可选的当前用户安装路径
/// （`%LOCALAPPDATA%\Programs\PowerShell\7\pwsh.exe`、
/// `%LOCALAPPDATA%\Microsoft\PowerShell\7\pwsh.exe`、
/// `%USERPROFILE%\scoop\apps\pwsh\current\pwsh.exe`）。
///
/// 非 override 的候选按顺序逐个验证，第一个通过 `$PSVersionTable.PSVersion` 主版本
/// 检查的候选被返回（其来源和版本随 `Pwsh7Install` 给出）。所有候选都不存在返回
/// `Missing`；存在但全部验证失败返回 `Invalid`。候选枚举只使用 `pwsh.exe` 文件名，
/// 从不枚举或调用 Windows PowerShell 5.1 的 `powershell.exe`。
///
/// 本函数不写任何磁盘缓存；每次调用都在当前进程内实际探测候选。
pub fn discover_pwsh7(override_path: Option<&Path>) -> DiscoveryOutcome {
    discover_with(override_path, &DiscoveryEnvironment::from_process(), &probe_version)
}

/// 与 `discover_pwsh7` 相同，但使用调用者给出的发现环境（用于可控制假目录测试）。
pub fn discover_pwsh7_with_environment(
    override_path: Option<&Path>,
    environment: &DiscoveryEnvironment,
) -> DiscoveryOutcome {
    discover_with(override_path, environment, &probe_version)
}

fn discover_with<F>(
    override_path: Option<&Path>,
    environment: &DiscoveryEnvironment,
    mut probe: F,
) -> DiscoveryOutcome
where
    F: FnMut(&Path) -> Result<PwshVersion, String>,
{
    if let Some(path) = override_path {
        return match evaluate_candidate(DiscoverySource::ExplicitOverride, path, &mut probe) {
            Ok(install) => DiscoveryOutcome::Found(install),
            Err(problem) => {
                let report = DiscoveryReport {
                    attempts: vec![DiscoveryAttempt {
                        source: DiscoverySource::ExplicitOverride,
                        path: path.to_path_buf(),
                        problem: problem.clone(),
                    }],
                };
                if matches!(problem, DiscoveryProblem::NotFound) {
                    DiscoveryOutcome::Missing(report)
                } else {
                    DiscoveryOutcome::Invalid(report)
                }
            }
        };
    }

    let mut attempts = Vec::new();
    let mut saw_existing_candidate = false;
    for (source, path) in candidate_paths(environment) {
        match evaluate_candidate(source, &path, &mut probe) {
            Ok(install) => return DiscoveryOutcome::Found(install),
            Err(problem) => {
                if !matches!(problem, DiscoveryProblem::NotFound) {
                    saw_existing_candidate = true;
                }
                attempts.push(DiscoveryAttempt { source, path, problem });
            }
        }
    }

    let report = DiscoveryReport { attempts };
    if saw_existing_candidate {
        DiscoveryOutcome::Invalid(report)
    } else {
        DiscoveryOutcome::Missing(report)
    }
}

fn evaluate_candidate<F>(
    source: DiscoverySource,
    path: &Path,
    probe: &mut F,
) -> Result<Pwsh7Install, DiscoveryProblem>
where
    F: FnMut(&Path) -> Result<PwshVersion, String>,
{
    if !path.exists() {
        return Err(DiscoveryProblem::NotFound);
    }
    if !path.is_file() {
        return Err(DiscoveryProblem::NotAFile);
    }
    if !is_pwsh_executable_name(path) {
        return Err(DiscoveryProblem::NotPwshExecutableName);
    }
    match probe(path) {
        Ok(version) if version.is_pwsh7() => Ok(Pwsh7Install::new(path.to_path_buf(), version, source)),
        Ok(version) => Err(DiscoveryProblem::UnsupportedVersion(version)),
        Err(message) => Err(DiscoveryProblem::ProbeFailed(message)),
    }
}

fn is_pwsh_executable_name(path: &Path) -> bool {
    path.file_name().map(|name| name.to_string_lossy().eq_ignore_ascii_case("pwsh.exe")).unwrap_or(false)
}

fn candidate_paths(environment: &DiscoveryEnvironment) -> Vec<(DiscoverySource, PathBuf)> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();

    if let Some(path_value) = &environment.path {
        for directory in std::env::split_paths(path_value) {
            if directory.as_os_str().is_empty() {
                continue;
            }
            push_candidate(&mut candidates, &mut seen, DiscoverySource::Path, directory.join("pwsh.exe"));
        }
    }

    if let Some(program_files) = &environment.program_files {
        push_candidate(
            &mut candidates,
            &mut seen,
            DiscoverySource::ProgramFiles,
            program_files.join("PowerShell").join("7").join("pwsh.exe"),
        );
    }

    if let Some(local_app_data) = &environment.local_app_data {
        push_candidate(
            &mut candidates,
            &mut seen,
            DiscoverySource::CurrentUser,
            local_app_data.join("Programs").join("PowerShell").join("7").join("pwsh.exe"),
        );
        push_candidate(
            &mut candidates,
            &mut seen,
            DiscoverySource::CurrentUser,
            local_app_data.join("Microsoft").join("PowerShell").join("7").join("pwsh.exe"),
        );
    }

    if let Some(user_profile) = &environment.user_profile {
        push_candidate(
            &mut candidates,
            &mut seen,
            DiscoverySource::CurrentUser,
            user_profile.join("scoop").join("apps").join("pwsh").join("current").join("pwsh.exe"),
        );
    }

    candidates
}

fn push_candidate(
    candidates: &mut Vec<(DiscoverySource, PathBuf)>,
    seen: &mut HashSet<String>,
    source: DiscoverySource,
    path: PathBuf,
) {
    let key = path.as_os_str().to_string_lossy().to_lowercase();
    if seen.insert(key) {
        candidates.push((source, path));
    }
}

fn probe_version(path: &Path) -> Result<PwshVersion, String> {
    let request = ExecuteRequest::new(VERSION_COMMAND)
        .with_timeout(DISCOVERY_PROBE_TIMEOUT)
        .with_max_output_bytes(VERSION_MAX_OUTPUT_BYTES);
    let result = execute_program(path, &request).map_err(|error| error.to_string())?;

    if result.termination != Termination::Exited {
        return Err(format!("版本探测未在 {DISCOVERY_PROBE_TIMEOUT:?} 内完成"));
    }
    if result.exit_code != Some(0) {
        return Err(format!("版本探测退出码为 {:?}：{}", result.exit_code, result.stderr.text.trim()));
    }
    PwshVersion::parse(result.stdout.text.trim())
        .ok_or_else(|| format!("无法解析版本输出：{:?}", result.stdout.text.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::fs;

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"stub").unwrap();
    }

    fn v7() -> PwshVersion {
        PwshVersion { major: 7, minor: 6, patch: 7 }
    }

    fn env_with_path(path_dirs: Vec<PathBuf>) -> DiscoveryEnvironment {
        DiscoveryEnvironment {
            path: Some(std::env::join_paths(path_dirs).unwrap()),
            program_files: None,
            local_app_data: None,
            user_profile: None,
        }
    }

    #[test]
    fn override_valid_wins_and_skips_other_candidates() {
        let root = TempDir::new("discovery");
        let override_path = root.path().join("chosen").join("pwsh.exe");
        touch(&override_path);
        let other = root.path().join("pathdir");
        touch(&other.join("pwsh.exe"));
        let env = env_with_path(vec![other]);
        let seen = std::cell::RefCell::new(Vec::new());
        let outcome = discover_with(Some(&override_path), &env, |path| {
            seen.borrow_mut().push(path.to_path_buf());
            Ok(v7())
        });
        let install = outcome.install().unwrap();
        assert_eq!(install.source(), DiscoverySource::ExplicitOverride);
        assert_eq!(install.path(), override_path.as_path());
        assert_eq!(seen.borrow().len(), 1);
        assert_eq!(seen.borrow()[0], override_path);
    }

    #[test]
    fn override_missing_is_missing_and_probes_nothing() {
        let root = TempDir::new("discovery");
        let valid_other = root.path().join("pathdir").join("pwsh.exe");
        touch(&valid_other);
        let env = env_with_path(vec![root.path().join("pathdir")]);
        let calls = std::cell::RefCell::new(0);
        let missing = root.path().join("does-not-exist").join("pwsh.exe");
        let outcome = discover_with(Some(&missing), &env, |_| {
            *calls.borrow_mut() += 1;
            Ok(v7())
        });
        assert!(matches!(outcome, DiscoveryOutcome::Missing(_)));
        assert_eq!(*calls.borrow(), 0);
        let report = outcome.report().unwrap();
        assert_eq!(report.attempts.len(), 1);
        assert_eq!(report.attempts[0].source, DiscoverySource::ExplicitOverride);
        assert_eq!(report.attempts[0].problem, DiscoveryProblem::NotFound);
    }

    #[test]
    fn override_named_powershell_exe_is_rejected_without_probe() {
        let root = TempDir::new("discovery");
        let path = root.path().join("powershell.exe");
        touch(&path);
        let calls = std::cell::RefCell::new(0);
        let outcome = discover_with(Some(&path), &DiscoveryEnvironment::default(), |_| {
            *calls.borrow_mut() += 1;
            Ok(v7())
        });
        assert!(matches!(outcome, DiscoveryOutcome::Invalid(_)));
        assert_eq!(*calls.borrow(), 0);
        assert_eq!(outcome.report().unwrap().attempts[0].problem, DiscoveryProblem::NotPwshExecutableName);
    }

    #[test]
    fn path_candidate_wins_over_program_files() {
        let root = TempDir::new("discovery");
        let path_dir = root.path().join("pathdir");
        touch(&path_dir.join("pwsh.exe"));
        let program_files = root.path().join("pf");
        touch(&program_files.join("PowerShell").join("7").join("pwsh.exe"));
        let env = DiscoveryEnvironment {
            path: Some(std::env::join_paths([&path_dir]).unwrap()),
            program_files: Some(program_files),
            ..DiscoveryEnvironment::default()
        };
        let outcome = discover_with(None, &env, |_| Ok(v7()));
        let install = outcome.install().unwrap();
        assert_eq!(install.source(), DiscoverySource::Path);
        assert_eq!(install.path(), path_dir.join("pwsh.exe").as_path());
    }

    #[test]
    fn falls_back_to_program_files_when_path_has_no_pwsh() {
        let root = TempDir::new("discovery");
        let path_dir = root.path().join("pathdir");
        fs::create_dir_all(&path_dir).unwrap();
        let program_files = root.path().join("pf");
        let program_path = program_files.join("PowerShell").join("7").join("pwsh.exe");
        touch(&program_path);
        let env = DiscoveryEnvironment {
            path: Some(std::env::join_paths([&path_dir]).unwrap()),
            program_files: Some(program_files),
            ..DiscoveryEnvironment::default()
        };
        let outcome = discover_with(None, &env, |_| Ok(v7()));
        let install = outcome.install().unwrap();
        assert_eq!(install.source(), DiscoverySource::ProgramFiles);
        assert_eq!(install.path(), program_path.as_path());
    }

    #[test]
    fn invalid_path_candidate_falls_through_to_program_files() {
        let root = TempDir::new("discovery");
        let path_dir = root.path().join("pathdir");
        touch(&path_dir.join("pwsh.exe"));
        let program_files = root.path().join("pf");
        touch(&program_files.join("PowerShell").join("7").join("pwsh.exe"));
        let env = DiscoveryEnvironment {
            path: Some(std::env::join_paths([&path_dir]).unwrap()),
            program_files: Some(program_files.clone()),
            ..DiscoveryEnvironment::default()
        };
        let outcome = discover_with(None, &env, |path| {
            if path.starts_with(&path_dir) {
                Ok(PwshVersion { major: 5, minor: 1, patch: 0 })
            } else {
                Ok(v7())
            }
        });
        let install = outcome.install().unwrap();
        assert_eq!(install.source(), DiscoverySource::ProgramFiles);
        assert_eq!(install.version(), &v7());
    }

    #[test]
    fn all_invalid_returns_structured_invalid() {
        let root = TempDir::new("discovery");
        let path_dir = root.path().join("pathdir");
        touch(&path_dir.join("pwsh.exe"));
        let env = env_with_path(vec![path_dir]);
        let outcome = discover_with(None, &env, |_| Ok(PwshVersion { major: 5, minor: 1, patch: 19045 }));
        match outcome {
            DiscoveryOutcome::Invalid(report) => {
                assert!(report
                    .attempts
                    .iter()
                    .any(|attempt| matches!(attempt.problem, DiscoveryProblem::UnsupportedVersion(_))));
            }
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    #[test]
    fn all_missing_returns_structured_missing() {
        let outcome =
            discover_with(None, &DiscoveryEnvironment::default(), |_| panic!("不应探测不存在的候选"));
        assert!(matches!(outcome, DiscoveryOutcome::Missing(_)));
        assert!(outcome.report().unwrap().attempts.is_empty());
    }

    #[test]
    fn current_user_install_path_is_considered_last() {
        let root = TempDir::new("discovery");
        let local = root.path().join("local");
        let candidate = local.join("Programs").join("PowerShell").join("7").join("pwsh.exe");
        touch(&candidate);
        let env = DiscoveryEnvironment { local_app_data: Some(local), ..DiscoveryEnvironment::default() };
        let outcome = discover_with(None, &env, |_| Ok(v7()));
        let install = outcome.install().unwrap();
        assert_eq!(install.source(), DiscoverySource::CurrentUser);
        assert_eq!(install.path(), candidate.as_path());
    }

    #[test]
    fn candidate_enumeration_never_uses_powershell_exe() {
        let root = TempDir::new("discovery");
        let path_dir = root.path().join("WindowsPowerShell");
        touch(&path_dir.join("powershell.exe"));
        let env = env_with_path(vec![path_dir]);
        let candidates = candidate_paths(&env);
        assert!(candidates
            .iter()
            .all(|(_, path)| !path.to_string_lossy().to_lowercase().ends_with("powershell.exe")));
        assert!(candidates.iter().all(|(_, path)| path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .eq_ignore_ascii_case("pwsh.exe")));
    }

    #[test]
    fn duplicate_candidates_are_kept_once() {
        let root = TempDir::new("discovery");
        let program_files = root.path().join("pf");
        let path_dir = program_files.join("PowerShell").join("7");
        touch(&path_dir.join("pwsh.exe"));
        let env = DiscoveryEnvironment {
            path: Some(std::env::join_paths([&path_dir]).unwrap()),
            program_files: Some(program_files),
            ..DiscoveryEnvironment::default()
        };
        assert_eq!(candidate_paths(&env).len(), 1);
        let outcome = discover_with(None, &env, |_| Ok(v7()));
        let install = outcome.install().unwrap();
        assert_eq!(install.source(), DiscoverySource::Path);
    }

    #[test]
    fn version_parsing_accepts_dotted_and_banner_forms() {
        assert_eq!(PwshVersion::parse("7.6.7\n").unwrap(), PwshVersion { major: 7, minor: 6, patch: 7 });
        assert_eq!(
            PwshVersion::parse("PowerShell 7.6.7").unwrap(),
            PwshVersion { major: 7, minor: 6, patch: 7 }
        );
        assert_eq!(PwshVersion::parse("5.1.26100.1882").unwrap().major, 5);
        assert!(!PwshVersion::parse("5.1.26100.1882").unwrap().is_pwsh7());
        assert!(PwshVersion::parse("no digits here").is_none());
        assert!(PwshVersion::parse("").is_none());
    }
}
