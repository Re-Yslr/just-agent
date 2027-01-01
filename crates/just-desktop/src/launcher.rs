//! 「在应用中打开」：发现本机已安装的本地应用，并用它打开**会话所属工作区目录**。
//!
//! 语义照 DSH：这里列出的是「打开这个目录的本地应用」（资源管理器、VS Code、Cursor、Notepad++、
//! Sublime Text、Zed），不是把会话在另一个窗口打开，也不是在 Just Agent 内部打开。

use std::collections::HashSet;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::DesktopError;

/// 一个可用于「在应用中打开」的本地应用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenWithApp {
    /// 稳定标识：`explorer`、`vscode`、`cursor`、`notepadpp`、`sublime_text`、`zed`。
    pub id: String,
    /// 展示名：「资源管理器」「VS Code」「Cursor」「Notepad++」「Sublime Text」「Zed」。
    pub name: String,
    /// 已解析到的可执行文件路径；资源管理器找不到文件时兜底为裸 `explorer.exe`（由系统 PATH 解析）。
    pub executable: PathBuf,
    /// 放在目录参数之前的固定参数（当前内置探测项均为空）。
    pub args: Vec<String>,
}

struct AppSpec {
    id: &'static str,
    name: &'static str,
    /// 可执行文件名候选，按优先级排列（`.exe` 永远先于 `.cmd`/CLI 包装）。
    candidates: &'static [&'static str],
}

/// 探测顺序即返回顺序（资源管理器固定在最前）。找不到的候选不会出现在结果中。
const APP_SPECS: &[AppSpec] = &[
    AppSpec { id: "vscode", name: "VS Code", candidates: &["Code.exe", "code.cmd"] },
    AppSpec { id: "cursor", name: "Cursor", candidates: &["Cursor.exe", "cursor.cmd"] },
    AppSpec { id: "notepadpp", name: "Notepad++", candidates: &["notepad++.exe"] },
    AppSpec { id: "sublime_text", name: "Sublime Text", candidates: &["sublime_text.exe"] },
    AppSpec { id: "zed", name: "Zed", candidates: &["Zed.exe", "zed.exe"] },
];

/// 常见安装位置（相对 `LOCALAPPDATA` / `ProgramFiles` / `ProgramFiles(x86)` 的标准安装目录）。
fn known_app_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(local) = env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        let programs = local.join("Programs");
        let vscode = programs.join("Microsoft VS Code");
        dirs.push(vscode.join("bin"));
        dirs.push(vscode);
        let cursor = programs.join("cursor");
        dirs.push(cursor.join("resources").join("app").join("bin"));
        dirs.push(cursor);
        dirs.push(programs.join("Zed"));
        dirs.push(programs.join("Notepad++"));
        dirs.push(programs.join("Sublime Text"));
    }
    for variable in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(root) = env::var_os(variable).map(PathBuf::from) {
            dirs.push(root.join("Notepad++"));
            dirs.push(root.join("Sublime Text"));
            dirs.push(root.join("Microsoft VS Code"));
            dirs.push(root.join("Zed"));
        }
    }
    let mut unique = Vec::with_capacity(dirs.len());
    for dir in dirs {
        if !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    unique
}

/// 按本机真实安装情况发现「在应用中打开」的应用列表（稳定顺序，去重）。
///
/// 搜索顺序：`LOCALAPPDATA` / `ProgramFiles` 下的常见安装目录，然后是 `PATH` 的每个目录；
/// 每个应用按 `APP_SPECS` 的候选顺序（先 `.exe` 后 `.cmd`）取第一个真实存在的文件。
/// **始终**包含资源管理器（`%WINDIR%\explorer.exe`，找不到时兜底 `explorer.exe`）；
/// 其它应用只有在可执行文件真实存在时才会返回；探测不到其它应用时只返回资源管理器。
/// 本函数只做文件系统探测，不启动任何进程。
pub fn discover_open_with_apps() -> Vec<OpenWithApp> {
    let mut dirs = known_app_dirs();
    if let Some(path) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&path));
    }
    let explorer = env::var_os("WINDIR")
        .or_else(|| env::var_os("SystemRoot"))
        .map(|root| PathBuf::from(root).join("explorer.exe"));
    discover_open_with_apps_in(&dirs, explorer.as_deref(), &|path| path.is_file())
}

/// [`discover_open_with_apps`] 的可注入版本（单元测试用临时目录/PATH 与存在性判定，不访问真实环境）。
///
/// * `search_dirs`：按顺序搜索的目录（真实调用传入常见安装目录 + PATH）；
/// * `explorer_in_windows_dir`：`%WINDIR%\explorer.exe` 候选；不存在时在 `search_dirs` 里找 `explorer.exe`，
///   再找不到就兜底裸 `explorer.exe`（资源管理器始终出现在结果第一位）；
/// * `is_file`：判断给定路径是否为存在的文件（真实调用为 `Path::is_file`）。
///
/// 算法是纯函数：不读环境变量、不启动进程、不写文件。
pub fn discover_open_with_apps_in(
    search_dirs: &[PathBuf],
    explorer_in_windows_dir: Option<&Path>,
    is_file: &dyn Fn(&Path) -> bool,
) -> Vec<OpenWithApp> {
    let mut apps = Vec::new();
    let explorer = explorer_in_windows_dir
        .map(Path::to_path_buf)
        .filter(|path| is_file(path))
        .or_else(|| search_dirs.iter().map(|dir| dir.join("explorer.exe")).find(|path| is_file(path)))
        .unwrap_or_else(|| PathBuf::from("explorer.exe"));
    apps.push(OpenWithApp {
        id: "explorer".to_owned(),
        name: "资源管理器".to_owned(),
        executable: explorer,
        args: Vec::new(),
    });
    let mut seen: HashSet<String> = apps.iter().map(|app| dedupe_key(&app.executable)).collect();

    for spec in APP_SPECS {
        // 候选名优先于目录顺序：Code.exe 在任何目录里存在都比 code.cmd 优先。
        let found = spec
            .candidates
            .iter()
            .find_map(|name| search_dirs.iter().map(|dir| dir.join(name)).find(|path| is_file(path)));
        let Some(executable) = found else {
            continue;
        };
        if !seen.insert(dedupe_key(&executable)) {
            continue;
        }
        apps.push(OpenWithApp {
            id: spec.id.to_owned(),
            name: spec.name.to_owned(),
            executable,
            args: Vec::new(),
        });
    }
    apps
}

/// Windows 路径大小写不敏感：去重键统一小写。
fn dedupe_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

/// 用指定应用打开一个已存在的目录（会话所属工作区）。
///
/// * 校验 `directory` 存在且是目录：不存在 → [`DesktopError::DirectoryNotFound`]；是文件 →
///   [`DesktopError::NotADirectory`]；其它元数据/规范化错误 → [`DesktopError::DirectoryIo`]。
/// * 使用 `Command::new(&app.executable).args(&app.args).arg(目录)` 直接以 argv 启动，**不经过 shell**，
///   目录路径不做任何字符串拼接或插值（含空格、`&`、中文的目录名都作为单个参数传递）。
/// * 绝对目录路径经 `std::path::absolute` 规范化；若带 `\\?\` 扩展前缀会还原为普通路径，
///   避免 `explorer.exe` 等应用不识别扩展前缀。
/// * 启动成功（`spawn` 成功）即返回 `Ok(())`，不等待子进程退出（编辑器是长驻进程）；
///   启动失败返回 [`DesktopError::LaunchFailed`]。
/// * `.cmd`（如 `code.cmd`）由 Rust 标准库的批处理包装逻辑以 `cmd.exe /c` 安全转义启动；
///   发现逻辑优先选择 `Code.exe` 等可执行文件。
/// * 不复制/修改目录内容，不负责「在 Just Agent 内打开」。
pub fn open_in_app(app: &OpenWithApp, directory: &Path) -> Result<(), DesktopError> {
    let metadata = fs::metadata(directory).map_err(|source| {
        if source.kind() == io::ErrorKind::NotFound {
            DesktopError::DirectoryNotFound(directory.to_path_buf())
        } else {
            DesktopError::DirectoryIo { path: directory.to_path_buf(), source }
        }
    })?;
    if !metadata.is_dir() {
        return Err(DesktopError::NotADirectory(directory.to_path_buf()));
    }
    let absolute = std::path::absolute(directory)
        .map_err(|source| DesktopError::DirectoryIo { path: directory.to_path_buf(), source })?;
    let target = strip_verbatim_prefix(&absolute);
    Command::new(&app.executable)
        .args(&app.args)
        .arg(&target)
        .spawn()
        .map(|_child| ())
        .map_err(|source| DesktopError::LaunchFailed { executable: app.executable.clone(), source })
}

/// 把 `\\?\C:\...` / `\\?\UNC\server\share\...` 还原为普通路径；其它路径原样返回。
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(stripped) = text.strip_prefix(r"\\?\") {
        if stripped.as_bytes().get(1) == Some(&b':') {
            return PathBuf::from(stripped);
        }
        if let Some(unc) = stripped.strip_prefix(r"UNC\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// 测试用临时目录（不引入额外依赖）；Drop 时尽力删除。
    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU32 = AtomicU32::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!("just-desktop-test-{}-{tag}-{n}", std::process::id()));
            fs::create_dir_all(&path).expect("创建临时目录失败");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn fake_app(executable: PathBuf) -> OpenWithApp {
        OpenWithApp { id: "fake".to_owned(), name: "Fake".to_owned(), executable, args: Vec::new() }
    }

    #[test]
    fn explorer_is_always_present_even_when_nothing_exists() {
        let apps = discover_open_with_apps_in(&[], None, &|_| false);
        assert_eq!(apps.len(), 1, "没有任何可执行文件时只应返回资源管理器");
        assert_eq!(apps[0].id, "explorer");
        assert_eq!(apps[0].name, "资源管理器");
        assert_eq!(apps[0].executable, PathBuf::from("explorer.exe"));
        assert!(apps[0].args.is_empty());
    }

    #[test]
    fn explorer_prefers_windows_dir_then_search_dirs() {
        let windows_dir = PathBuf::from("C:/Windows");
        let explorer = windows_dir.join("explorer.exe");
        let only = |target: &Path| {
            let target = target.to_path_buf();
            move |path: &Path| path == target
        };
        let apps = discover_open_with_apps_in(&[], Some(&explorer), &only(&explorer));
        assert_eq!(apps[0].executable, explorer);

        // 没有 windows_dir 候选时在 search_dirs 中找 explorer.exe。
        let tools = PathBuf::from("C:/tools");
        let from_path = tools.join("explorer.exe");
        let apps = discover_open_with_apps_in(std::slice::from_ref(&tools), None, &only(&from_path));
        assert_eq!(apps[0].executable, from_path);

        // windows_dir 候选不存在时也会回退到 search_dirs。
        let missing = windows_dir.join("does-not-exist.exe");
        let apps = discover_open_with_apps_in(&[tools], Some(&missing), &only(&from_path));
        assert_eq!(apps[0].executable, from_path);
    }

    #[test]
    fn discovery_prefers_exe_over_cmd_and_follows_stable_order() {
        let tools = PathBuf::from("C:/tools/bin");
        let vscode_dir = PathBuf::from("C:/Programs/Microsoft VS Code");
        let windows_dir = PathBuf::from("C:/Windows");
        let explorer = windows_dir.join("explorer.exe");
        let existing: HashSet<PathBuf> = [
            explorer.clone(),
            vscode_dir.join("Code.exe"),
            tools.join("Code.exe"),
            tools.join("code.cmd"),
            tools.join("cursor.cmd"),
            tools.join("notepad++.exe"),
            tools.join("sublime_text.exe"),
        ]
        .into_iter()
        .collect();
        let is_file = |path: &Path| existing.contains(path);
        let apps =
            discover_open_with_apps_in(&[tools.clone(), vscode_dir.clone()], Some(&explorer), &is_file);
        let ids: Vec<&str> = apps.iter().map(|app| app.id.as_str()).collect();
        assert_eq!(ids, vec!["explorer", "vscode", "cursor", "notepadpp", "sublime_text"]);
        assert_eq!(apps[0].executable, explorer);
        // Code.exe 优先于 code.cmd，并且同候选名按 search_dirs 顺序取第一个（tools 在前）。
        assert_eq!(apps[1].executable, tools.join("Code.exe"));
        assert_eq!(apps[2].executable, tools.join("cursor.cmd"));
        assert_eq!(apps[3].executable, tools.join("notepad++.exe"));
        assert_eq!(apps[4].executable, tools.join("sublime_text.exe"));
        assert!(apps.iter().all(|app| app.args.is_empty()));
        // Zed 的可执行文件不存在：不得出现在结果中。
        assert!(!ids.contains(&"zed"));
    }

    #[test]
    fn exe_is_preferred_even_when_only_present_in_a_later_directory() {
        let first = PathBuf::from("C:/a");
        let second = PathBuf::from("C:/b");
        let existing: HashSet<PathBuf> =
            [first.join("code.cmd"), second.join("Code.exe")].into_iter().collect();
        let is_file = |path: &Path| existing.contains(path);
        let apps = discover_open_with_apps_in(&[first, second.clone()], None, &is_file);
        let vscode = apps.iter().find(|app| app.id == "vscode").expect("应发现 VS Code");
        assert_eq!(vscode.executable, second.join("Code.exe"), "应先在所有目录找 Code.exe，再考虑 code.cmd");
    }

    #[test]
    fn only_code_cmd_available_still_discovers_vscode() {
        let bin = PathBuf::from("C:/tools/bin");
        let existing: HashSet<PathBuf> = [bin.join("code.cmd")].into_iter().collect();
        let is_file = |path: &Path| existing.contains(path);
        let apps = discover_open_with_apps_in(std::slice::from_ref(&bin), None, &is_file);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[1].id, "vscode");
        assert_eq!(apps[1].name, "VS Code");
        assert_eq!(apps[1].executable, bin.join("code.cmd"));
        assert!(apps[1].args.is_empty());
    }

    #[test]
    fn dedupe_key_is_case_insensitive() {
        assert_eq!(dedupe_key(Path::new(r"C:\Tools\Code.EXE")), dedupe_key(Path::new(r"c:\tools\code.exe")));
        assert_ne!(dedupe_key(Path::new("C:/a/code.exe")), dedupe_key(Path::new("C:/b/code.exe")));
    }

    #[test]
    fn verbatim_prefixes_are_normalized_for_child_processes() {
        assert_eq!(strip_verbatim_prefix(Path::new(r"\\?\C:\work\repo")), PathBuf::from(r"C:\work\repo"));
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\dir")),
            PathBuf::from(r"\\server\share\dir")
        );
        assert_eq!(strip_verbatim_prefix(Path::new(r"C:\work\repo")), PathBuf::from(r"C:\work\repo"));
        assert_eq!(strip_verbatim_prefix(Path::new("/tmp/x")), PathBuf::from("/tmp/x"));
    }

    #[test]
    fn real_discovery_always_lists_explorer_first_and_only_existing_apps() {
        let apps = discover_open_with_apps();
        assert!(!apps.is_empty(), "资源管理器必须始终存在");
        assert_eq!(apps[0].id, "explorer");
        assert_eq!(apps[0].name, "资源管理器");
        assert!(apps[0].args.is_empty());
        let mut ids = HashSet::new();
        for app in &apps {
            assert!(ids.insert(app.id.clone()), "重复的应用 id：{}", app.id);
            assert!(!app.name.is_empty());
            assert!(!app.executable.as_os_str().is_empty());
        }
        for app in &apps[1..] {
            assert!(app.executable.is_absolute(), "{} 应解析为绝对路径", app.executable.display());
            assert!(app.executable.is_file(), "不应返回不存在的可执行文件：{}", app.executable.display());
            assert!(app.args.is_empty());
        }
        let paths: HashSet<String> = apps.iter().map(|app| dedupe_key(&app.executable)).collect();
        assert_eq!(paths.len(), apps.len(), "应用路径应去重");
    }

    #[cfg(windows)]
    #[test]
    fn known_app_dirs_are_absolute_and_unique() {
        let dirs = known_app_dirs();
        let unique: HashSet<&PathBuf> = dirs.iter().collect();
        assert_eq!(unique.len(), dirs.len(), "常见安装目录不应重复");
        for dir in &dirs {
            assert!(dir.is_absolute(), "常见安装目录应为绝对路径：{}", dir.display());
        }
    }

    #[test]
    fn open_in_app_rejects_missing_directory_before_launching() {
        let root = TempDir::new("missing-dir");
        let missing = root.path.join("does-not-exist");
        let app = fake_app(PathBuf::from("this-executable-does-not-exist.exe"));
        let error = open_in_app(&app, &missing).expect_err("不存在的目录必须报错");
        match error {
            DesktopError::DirectoryNotFound(path) => assert_eq!(path, missing),
            other => panic!("应返回 DirectoryNotFound，实际：{other}"),
        }
    }

    #[test]
    fn open_in_app_rejects_a_file_path() {
        let root = TempDir::new("not-a-dir");
        let file = root.path.join("plain.txt");
        fs::write(&file, "x").unwrap();
        let app = fake_app(PathBuf::from("this-executable-does-not-exist.exe"));
        let error = open_in_app(&app, &file).expect_err("文件路径不是目录，必须报错");
        match error {
            DesktopError::NotADirectory(path) => assert_eq!(path, file),
            other => panic!("应返回 NotADirectory，实际：{other}"),
        }
    }

    #[test]
    fn open_in_app_reports_launch_failure_for_missing_executable() {
        let root = TempDir::new("missing-exe");
        let missing_exe = root.path.join("no-such-editor.exe");
        let app = fake_app(missing_exe.clone());
        let error = open_in_app(&app, &root.path).expect_err("不存在的可执行文件必须返回 LaunchFailed");
        match error {
            DesktopError::LaunchFailed { executable, .. } => assert_eq!(executable, missing_exe),
            other => panic!("应返回 LaunchFailed，实际：{other}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_activation_helpers_are_absolute_for_normal_directories() {
        let root = TempDir::new("absolute");
        let absolute = std::path::absolute(&root.path).unwrap();
        let stripped = strip_verbatim_prefix(&absolute);
        assert!(stripped.is_absolute());
        assert!(!stripped.to_string_lossy().starts_with(r"\\?\"));
    }

    #[cfg(windows)]
    #[test]
    fn open_in_app_launches_batch_launcher_with_directory_as_single_argument() {
        use std::time::{Duration, Instant};

        let root = TempDir::new("cmd-launch");
        // 目录名包含空格、中文和 cmd 元字符 `&`；若被拼接进 shell 字符串，参数会被拆开或注入。
        let work = root.path.join("工作区 space & amp");
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("sentinel.txt"), "marker").unwrap();
        let script = root.path.join("fake-editor.cmd");
        // 用 `if exist "%~1\sentinel.txt"` 在 cmd 内部验证整个目录作为一个参数到达；
        // 输出只用 ASCII（cmd 的 echo 走 OEM 代码页，不能直接与 UTF-8 比较）。
        fs::write(
            &script,
            "@echo off\r\nif exist \"%~1\\sentinel.txt\" (echo MATCH> \"%~dp0result.txt\") else (echo MISMATCH> \"%~dp0result.txt\")\r\n",
        )
        .unwrap();
        let app = fake_app(script);
        open_in_app(&app, &work).expect("应能启动 .cmd 包装的编辑器探针");

        let result_file = root.path.join("result.txt");
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Ok(content) = fs::read_to_string(&result_file) {
                let content = content.trim();
                assert_eq!(
                    content, "MATCH",
                    "目录必须作为一个完整 argv 参数传入（收到的参数无法定位 sentinel.txt）"
                );
                break;
            }
            if Instant::now() > deadline {
                panic!("等待批处理探针写出 result.txt 超时");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
