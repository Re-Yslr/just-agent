//! 轻量技能根文件监听：std mtime/目录项指纹轮询 + 防抖（默认 400ms）。
//!
//! 不引入额外依赖、不常驻线程；由宿主后台循环周期性调用 [`CatalogWatcher::poll`]。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// 默认防抖窗口（400ms，位于规格要求的 300–500ms 内）。
pub const DEFAULT_WATCH_DEBOUNCE: Duration = Duration::from_millis(400);
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(200);
const MAX_WATCH_DEPTH: usize = 12;

/// 技能根指纹监听器：跟踪目录/技能文件的时间戳与大小，变化稳定超过防抖窗口后触发一次。
#[derive(Debug, Clone)]
pub struct CatalogWatcher {
    roots: Vec<PathBuf>,
    fingerprint: String,
    pending: Option<(String, Instant)>,
    last_scan: Option<Instant>,
    poll_interval: Duration,
    debounce: Duration,
}

impl Default for CatalogWatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl CatalogWatcher {
    /// 构造空监听器（configure 后生效）。
    pub fn new() -> Self {
        Self {
            roots: Vec::new(),
            fingerprint: String::new(),
            pending: None,
            last_scan: None,
            poll_interval: DEFAULT_POLL_INTERVAL,
            debounce: DEFAULT_WATCH_DEBOUNCE,
        }
    }

    /// 覆盖轮询间隔与防抖窗口（测试用）。
    pub fn with_timings(mut self, poll_interval: Duration, debounce: Duration) -> Self {
        self.poll_interval = poll_interval;
        self.debounce = debounce;
        self
    }

    /// 设定监听根并重置基线快照。
    pub fn configure(&mut self, roots: Vec<PathBuf>) {
        let mut deduped: Vec<PathBuf> = Vec::new();
        for root in roots {
            if !deduped.contains(&root) {
                deduped.push(root);
            }
        }
        self.roots = deduped;
        self.fingerprint = Self::compute(&self.roots);
        self.pending = None;
        self.last_scan = Some(Instant::now());
    }

    /// 当前监听的根。
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// 轮询一次；当指纹发生变化且连续稳定超过防抖窗口后返回 true（只触发一次）。
    pub fn poll(&mut self) -> bool {
        let now = Instant::now();
        if let Some(last) = self.last_scan
            && now.duration_since(last) < self.poll_interval
        {
            return false;
        }
        self.last_scan = Some(now);
        let current = Self::compute(&self.roots);
        if current == self.fingerprint {
            self.pending = None;
            return false;
        }
        match &self.pending {
            Some((fingerprint, since)) if fingerprint == &current => {
                if now.duration_since(*since) >= self.debounce {
                    self.fingerprint = current;
                    self.pending = None;
                    return true;
                }
            }
            _ => self.pending = Some((current, now)),
        }
        false
    }

    fn compute(roots: &[PathBuf]) -> String {
        let mut entries: Vec<String> = Vec::new();
        let mut visited: BTreeSet<PathBuf> = BTreeSet::new();
        for root in roots {
            let label = root.to_string_lossy();
            match fs::metadata(root) {
                Ok(meta) if meta.is_dir() => {
                    entries.push(format!("root|{label}|dir|{}", mtime_nanos(&meta)));
                    walk(root, 0, &mut visited, &mut entries);
                }
                Ok(meta) => entries.push(format!("root|{label}|file|{}|{}", meta.len(), mtime_nanos(&meta))),
                Err(_) => entries.push(format!("root|{label}|missing")),
            }
        }
        entries.join("\n")
    }
}

fn mtime_nanos(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

fn walk(dir: &Path, depth: usize, visited: &mut BTreeSet<PathBuf>, out: &mut Vec<String>) {
    if depth > MAX_WATCH_DEPTH {
        return;
    }
    let canonical = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited.insert(canonical) {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<fs::DirEntry> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        let Ok(meta) = fs::metadata(&path) else {
            out.push(format!("broken|{}", path.display()));
            continue;
        };
        if meta.is_dir() {
            if walks_skip(&name) {
                continue;
            }
            out.push(format!("d|{}|{}", path.display(), mtime_nanos(&meta)));
            walk(&path, depth + 1, visited, out);
        } else if meta.is_file() {
            let lower = name.to_lowercase();
            if lower == "skill.md" || (depth == 0 && lower.ends_with(".md")) {
                out.push(format!("f|{}|{}|{}", path.display(), meta.len(), mtime_nanos(&meta)));
            }
        }
    }
}

fn walks_skip(name: &str) -> bool {
    name.starts_with('.')
        || matches!(name, "node_modules" | "target" | "__pycache__" | "venv" | "dist" | "build")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounces_changes_and_fires_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("skills");
        fs::create_dir_all(root.join("demo")).unwrap();
        let skill = root.join("demo").join("SKILL.md");
        fs::write(&skill, "---\nname: demo\ndescription: one\n---\n").unwrap();
        let mut watcher =
            CatalogWatcher::new().with_timings(Duration::from_millis(5), Duration::from_millis(40));
        watcher.configure(vec![root.clone()]);
        std::thread::sleep(Duration::from_millis(10));
        assert!(!watcher.poll());
        fs::write(&skill, "---\nname: demo\ndescription: two\n---\nchanged").unwrap();
        std::thread::sleep(Duration::from_millis(10));
        assert!(!watcher.poll(), "first change only starts debounce");
        std::thread::sleep(Duration::from_millis(60));
        assert!(watcher.poll(), "stable change fires after debounce");
        std::thread::sleep(Duration::from_millis(10));
        assert!(!watcher.poll(), "fires once per settled change");
    }
}
