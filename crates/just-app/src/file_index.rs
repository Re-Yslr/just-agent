//! 工作区文件索引（@ 引用）：实时目录列举、后台 BFS 全树索引与软失效。

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread;
use std::time::Duration;

use just_chat_ui::composer::{
    DEFAULT_FILE_SEARCH_MAX_ENTRIES, DEFAULT_FILE_SEARCH_MAX_RESULTS, FileCandidate, FileKind,
    is_excluded_directory, rank_candidates, visible_for_global_query,
};

pub use just_chat_ui::composer::{
    absolute_mention_path, apply_directory_drill, apply_mention_selection, format_file_mention,
    score_candidate,
};

/// 对全树候选按 query 过滤/打分/排序（纯函数；隐藏规则与 DSH 一致）。
pub fn rank_global_candidates(
    candidates: &[FileCandidate],
    query: &str,
    max_results: usize,
) -> Vec<FileCandidate> {
    let visible: Vec<FileCandidate> = candidates
        .iter()
        .filter(|candidate| visible_for_global_query(&candidate.path, query))
        .cloned()
        .collect();
    rank_candidates(&visible, query, max_results)
}

fn validate_relative_segments(directory: &str) -> Option<Vec<&str>> {
    if directory.is_empty() {
        return Some(Vec::new());
    }
    if directory.starts_with('/') || directory.starts_with('\\') {
        return None;
    }
    let bytes = directory.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }
    let trimmed = directory.strip_suffix('/').unwrap_or(directory);
    if trimmed.is_empty() {
        return None;
    }
    let mut segments = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == ".." {
            return None;
        }
        if segment == "." {
            continue;
        }
        if is_excluded_directory(segment) {
            return None;
        }
        segments.push(segment);
    }
    Some(segments)
}

/// 实时列出 query 指定目录：逐段 lstat 不跟随 symlink、不越界、不进排除目录；
/// fragment 以 . 开头才列出隐藏项。
pub fn list_directory_query(
    root: &Path,
    directory: &str,
    fragment: &str,
    max_results: usize,
) -> Vec<FileCandidate> {
    let Some(segments) = validate_relative_segments(directory) else {
        return Vec::new();
    };
    let mut current = root.to_path_buf();
    for segment in segments {
        current.push(segment);
        let Ok(metadata) = fs::symlink_metadata(&current) else {
            return Vec::new();
        };
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Vec::new();
        }
    }
    let Ok(read_dir) = fs::read_dir(&current) else {
        return Vec::new();
    };
    let show_hidden = fragment.starts_with('.');
    let mut entries: Vec<(String, FileCandidate)> = Vec::new();
    for entry in read_dir.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let is_dir = file_type.is_dir();
        let is_file = file_type.is_file();
        if !is_dir && !is_file {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_dir && is_excluded_directory(&name) {
            continue;
        }
        if name.starts_with('.') && !show_hidden {
            continue;
        }
        let display = if directory.is_empty() {
            name.clone()
        } else if directory.ends_with('/') {
            format!("{directory}{name}")
        } else {
            format!("{directory}/{name}")
        };
        let candidate =
            FileCandidate { path: display, kind: if is_dir { FileKind::Directory } else { FileKind::File } };
        entries.push((name, candidate));
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    let candidates: Vec<FileCandidate> = entries.into_iter().map(|(_, candidate)| candidate).collect();
    rank_candidates(&candidates, fragment, max_results)
}

/// BFS 遍历工作区树（最多 max_entries），跳过排除目录/symlink/特殊项；路径按名字码点排序。
pub fn scan_workspace_tree(root: &Path, max_entries: usize) -> std::io::Result<Vec<FileCandidate>> {
    let mut directories: VecDeque<(PathBuf, String)> = VecDeque::new();
    directories.push_back((root.to_path_buf(), String::new()));
    let mut out = Vec::new();
    while let Some((directory_abs, directory_display)) = directories.pop_front() {
        let read_dir = match fs::read_dir(&directory_abs) {
            Ok(read_dir) => read_dir,
            Err(error) => {
                if directory_abs == root {
                    return Err(error);
                }
                continue;
            }
        };
        let mut entries: Vec<fs::DirEntry> = read_dir.flatten().collect();
        entries.sort_by(|left, right| {
            left.file_name().to_string_lossy().cmp(&right.file_name().to_string_lossy())
        });
        for entry in entries {
            if out.len() >= max_entries {
                return Ok(out);
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let is_dir = file_type.is_dir();
            let is_file = file_type.is_file();
            if !is_dir && !is_file {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_dir && is_excluded_directory(&name) {
                continue;
            }
            let display =
                if directory_display.is_empty() { name } else { format!("{directory_display}/{name}") };
            out.push(FileCandidate {
                path: display.clone(),
                kind: if is_dir { FileKind::Directory } else { FileKind::File },
            });
            if out.len() >= max_entries {
                return Ok(out);
            }
            if is_dir {
                directories.push_back((entry.path(), display));
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Default)]
struct IndexState {
    entries: Option<Arc<Vec<FileCandidate>>>,
    applied_generation: u64,
    invalidations: u64,
    building: bool,
    building_generation: u64,
    error: Option<String>,
}

struct IndexInner {
    root: PathBuf,
    state: Mutex<IndexState>,
    cv: Condvar,
    disposed: AtomicBool,
}

/// 每工作区文件索引：目录查询实时读取；裸查询共享后台 BFS 索引（最多 50,000 条）；
/// invalidate 只标脏并后台重建，旧索引继续回答（软失效）。
#[derive(Clone)]
pub struct WorkspaceFileIndex {
    inner: Arc<IndexInner>,
}

impl std::fmt::Debug for WorkspaceFileIndex {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("WorkspaceFileIndex").field("root", &self.inner.root).finish_non_exhaustive()
    }
}

impl WorkspaceFileIndex {
    /// 为工作区根创建懒索引（不立即扫描磁盘）。
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            inner: Arc::new(IndexInner {
                root: root.into(),
                state: Mutex::new(IndexState::default()),
                cv: Condvar::new(),
                disposed: AtomicBool::new(false),
            }),
        }
    }

    /// 工作区根目录。
    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    /// 查询候选（最多 20 条）：query 为空或含 `/` 时实时列目录，否则用全树索引打分。
    pub fn query(&self, raw_query: &str) -> Vec<FileCandidate> {
        let query = raw_query.replace('\\', "/");
        let slash = query.rfind('/');
        if query.is_empty() || slash.is_some() {
            let directory = match slash {
                Some(index) => &query[..=index],
                None => "",
            };
            let fragment = match slash {
                Some(index) => &query[index + 1..],
                None => "",
            };
            return list_directory_query(
                &self.inner.root,
                directory,
                fragment,
                DEFAULT_FILE_SEARCH_MAX_RESULTS,
            );
        }
        let Some(entries) = self.entries() else {
            return Vec::new();
        };
        rank_global_candidates(&entries, &query, DEFAULT_FILE_SEARCH_MAX_RESULTS)
    }

    fn entries(&self) -> Option<Arc<Vec<FileCandidate>>> {
        if self.inner.root.as_os_str().is_empty() {
            return None;
        }
        let mut state = self.inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.entries.is_some() && state.applied_generation < state.invalidations && !state.building {
            self.spawn_rebuild(&mut state);
        }
        if state.entries.is_none() && !state.building {
            state.error = None;
            self.spawn_rebuild(&mut state);
        }
        loop {
            if let Some(entries) = state.entries.clone() {
                if state.applied_generation < state.invalidations && !state.building {
                    self.spawn_rebuild(&mut state);
                }
                return Some(entries);
            }
            if !state.building {
                return None;
            }
            let (guard, _) = self
                .inner
                .cv
                .wait_timeout(state, Duration::from_millis(50))
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = guard;
            if self.inner.disposed.load(Ordering::SeqCst) {
                return state.entries.clone();
            }
        }
    }

    fn spawn_rebuild(&self, state: &mut IndexState) {
        let generation = state.invalidations;
        state.building = true;
        state.building_generation = generation;
        let weak: Weak<IndexInner> = Arc::downgrade(&self.inner);
        let _ = thread::Builder::new().name("just-files-index".to_owned()).spawn(move || {
            let root = match weak.upgrade() {
                Some(inner) => inner.root.clone(),
                None => return,
            };
            let result = scan_workspace_tree(&root, DEFAULT_FILE_SEARCH_MAX_ENTRIES);
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let mut state = inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.building = false;
            match result {
                Ok(entries) => {
                    if generation >= state.applied_generation {
                        state.entries = Some(Arc::new(entries));
                        state.applied_generation = generation;
                        state.error = None;
                    }
                }
                Err(error) => {
                    state.error = Some(error.to_string());
                }
            }
            inner.cv.notify_all();
        });
    }

    /// 软失效：标脏后立即返回；旧索引继续回答，后台异步重建。
    pub fn invalidate(&self) {
        let mut state = self.inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.invalidations = state.invalidations.wrapping_add(1);
        if state.entries.is_some() && !state.building {
            self.spawn_rebuild(&mut state);
        }
    }

    /// 最近一次后台构建错误（若有）。
    pub fn last_error(&self) -> Option<String> {
        self.inner.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).error.clone()
    }
}

impl Drop for WorkspaceFileIndex {
    fn drop(&mut self) {
        if Arc::strong_count(&self.inner) == 1 {
            self.inner.disposed.store(true, Ordering::SeqCst);
            self.inner.cv.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn temp_workspace() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        fs::create_dir_all(root.join("src/ui")).unwrap();
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::create_dir_all(root.join(".hidden")).unwrap();
        fs::write(root.join("README.md"), "hi").unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(root.join("src/ui/view.rs"), "view").unwrap();
        fs::write(root.join(".env"), "secret").unwrap();
        fs::write(root.join(".hidden/file.rs"), "hidden").unwrap();
        fs::write(root.join("node_modules/pkg/index.js"), "no").unwrap();
        (dir, root)
    }

    #[test]
    fn directory_listing_respects_root_exclusions_and_hidden_fragment() {
        let (_dir, root) = temp_workspace();
        let listed = list_directory_query(&root, "", "", 20);
        let names: Vec<&str> = listed.iter().map(|candidate| candidate.path.as_str()).collect();
        assert!(names.contains(&"src"));
        assert!(names.contains(&"README.md"));
        assert!(!names.iter().any(|name| name.starts_with('.')), "default hides dotfiles");
        assert!(!names.iter().any(|name| name.contains("node_modules")));
        assert_eq!(listed[0].path, "src", "目录优先");
        let hidden = list_directory_query(&root, "", ".", 20);
        assert!(hidden.iter().any(|candidate| candidate.path == ".env"));
        assert!(hidden.iter().any(|candidate| candidate.path == ".hidden"));
        let _ = root.join("src/ui");
        let nested = list_directory_query(&root, "src/", "", 20);
        assert_eq!(nested.len(), 2);
        assert!(nested.iter().any(|candidate| candidate.path == "src/main.rs"));
        assert!(
            nested
                .iter()
                .any(|candidate| candidate.path == "src/ui" && candidate.kind == FileKind::Directory)
        );
        assert!(list_directory_query(&root, "../", "", 20).is_empty());
        assert!(list_directory_query(&root, "C:/Windows/", "", 20).is_empty());
        assert!(list_directory_query(&root, "node_modules/", "", 20).is_empty());
        assert!(list_directory_query(&root, "missing/", "", 20).is_empty());
        let filtered = list_directory_query(&root, "src/", "ui", 20);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].path, "src/ui");
    }

    #[test]
    fn scan_tree_excludes_directories_and_respects_entry_limit() {
        let (_dir, root) = temp_workspace();
        let all = scan_workspace_tree(&root, 50_000).unwrap();
        let paths: Vec<&str> = all.iter().map(|candidate| candidate.path.as_str()).collect();
        assert!(paths.contains(&"src/main.rs"));
        assert!(paths.contains(&"src/ui/view.rs"));
        assert!(paths.contains(&"README.md"));
        assert!(paths.contains(&".env"));
        assert!(!paths.iter().any(|path| path.starts_with("node_modules")));
        let limited = scan_workspace_tree(&root, 2).unwrap();
        assert_eq!(limited.len(), 2);
        let missing = scan_workspace_tree(&root.join("missing"), 10).unwrap_err();
        assert!(missing.kind() != std::io::ErrorKind::Other || !missing.to_string().is_empty());
    }

    #[test]
    fn bare_query_builds_index_and_hidden_rule_applies() {
        let (_dir, root) = temp_workspace();
        let index = WorkspaceFileIndex::new(&root);
        let hidden_result = index.query("env");
        assert!(hidden_result.iter().all(|candidate| candidate.path != ".env"));
        let explicit = index.query(".env");
        assert_eq!(explicit.len(), 1);
        assert_eq!(explicit[0].path, ".env");
        let nested = index.query("main");
        assert!(nested.first().is_some_and(|candidate| candidate.path == "src/main.rs"));
        assert!(index.query("view").iter().any(|candidate| candidate.path == "src/ui/view.rs"));
        let drilled = index.query("src/ui");
        assert_eq!(drilled.len(), 1);
        assert_eq!(drilled[0].path, "src/ui");
        assert_eq!(drilled[0].kind, FileKind::Directory);
        assert!(index.query("src/ui/").iter().any(|candidate| candidate.path == "src/ui/view.rs"));
    }

    #[test]
    fn soft_invalidation_keeps_old_entries_until_rebuild_finishes() {
        let (_dir, root) = temp_workspace();
        let index = WorkspaceFileIndex::new(&root);
        assert!(index.query("main").iter().any(|candidate| candidate.path == "src/main.rs"));
        fs::write(root.join("new-feature.rs"), "new").unwrap();
        index.invalidate();
        // 旧索引立即继续回答（新建文件在后台重建完成前不一定可见）。
        let immediate = index.query("main");
        assert!(immediate.first().is_some_and(|candidate| candidate.path == "src/main.rs"));
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if index.query("new-feature").iter().any(|candidate| candidate.path == "new-feature.rs") {
                break;
            }
            assert!(Instant::now() < deadline, "后台重建后应能看到新文件");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(windows)]
    #[test]
    fn directory_junction_is_skipped_in_listing_and_tree_scan() {
        let (dir, root) = temp_workspace();
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "secret").unwrap();
        let link = root.join("linked-outside");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .status()
            .expect("spawn cmd mklink /J");
        if !status.success() {
            // 极少数受限环境无法创建 junction：跳过而不是误报。
            return;
        }
        let listed = list_directory_query(&root, "", "", 20);
        assert!(
            !listed.iter().any(|candidate| candidate.path == "linked-outside"),
            "目录查询不得跟随 junction"
        );
        let all = scan_workspace_tree(&root, 50_000).unwrap();
        assert!(
            !all.iter().any(|candidate| candidate.path == "linked-outside"
                || candidate.path.starts_with("linked-outside/")),
            "全树 BFS 不得跟随 junction"
        );
        assert!(all.iter().any(|candidate| candidate.path == "src/main.rs"));
        let _ = fs::remove_dir(&link);
    }

    #[test]
    fn directory_query_is_realtime_and_mention_helpers_are_reexported() {
        let (_dir, root) = temp_workspace();
        let index = WorkspaceFileIndex::new(&root);
        assert!(index.query("src/").iter().any(|candidate| candidate.path == "src/main.rs"));
        fs::write(root.join("src/real-time.rs"), "rt").unwrap();
        assert!(index.query("src/").iter().any(|candidate| candidate.path == "src/real-time.rs"));
        assert_eq!(
            format_file_mention("src/main.rs", FileKind::File, false).as_deref(),
            Some("@src/main.rs")
        );
        assert_eq!(
            score_candidate(
                &FileCandidate { path: "src/main.rs".to_owned(), kind: FileKind::File },
                "main.rs"
            ),
            Some(1000)
        );
    }
}
