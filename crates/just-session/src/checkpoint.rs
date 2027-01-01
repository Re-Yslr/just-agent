//! JA-30 文件检查点：局部追踪（write / edit / apply_patch 首次触碰前基线）+ 消息边界检查点 +
//! 安全原子恢复。
//!
//! 口径（对齐 dsh-rewind-plugin）：
//! - 只追踪 `write` / `edit` / `apply_patch` 改过的文件；不备份整个工作区，不追踪子代理或未由工具
//!   修改的文件；
//! - 首次触碰（pi `tool_execution_start` 到达时）记录触碰前基线；
//! - 每次发送用户回合前（该用户条目创建后、pi prompt 之前）为所有已追踪文件写一个检查点；
//!   每会话保留最近 100 个（`FILE_CHECKPOINT_RETENTION`），按 SHA-256 去重内容，清理无引用 blob；
//! - 回退到目标用户消息：以目标回合的检查点为标准；目标之后才首次触碰的文件使用其首次触碰基线
//!   （基线不存在 ⇒ 删除该文件）；只动与备份真正不一致的文件；
//! - 路径只允许工作区根内：拒绝 `..` 越界、绝对路径越界、符号链接与经 junction 逃逸的路径；
//!   单文件上限 8 MiB；恢复用同目录临时文件 + rename，单文件失败不中止整轮。

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use just_contracts::{
    RewindFileAction, RewindFileChange, RewindFileFailure, RewindFilePreview, RewindFileReport,
    RewindFileSkip, ServiceError, ServiceResult, Timestamp, MAX_CHECKPOINT_FILE_BYTES,
};
use just_store::{FileBaseline, FileCheckpointEntry, SqliteStore};
use serde_json::Value;

/// 被追踪的编辑类工具名（精确匹配 pi 内置工具名与 DSH apply_patch）。
pub(crate) const TRACKED_TOOLS: [&str; 3] = ["write", "edit", "apply_patch"];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// 一次工具首次触碰捕获的结果。
#[derive(Debug, Clone, Default)]
pub(crate) struct TouchOutcome {
    /// 新纳入追踪的相对路径。
    pub tracked: Vec<String>,
    /// 被跳过的路径与原因。
    pub skipped: Vec<RewindFileSkip>,
}

fn skip(path: impl Into<String>, code: &str, reason_zh: impl Into<String>) -> RewindFileSkip {
    RewindFileSkip { path: path.into(), code: code.to_owned(), reason_zh: reason_zh.into() }
}

/// 解析工具参数里的被修改路径（对齐 DSH `mutationPathsOf`）。
pub(crate) fn tool_mutation_paths(tool_name: &str, args: &Value) -> Vec<String> {
    let name = tool_name.trim();
    if name == "write" || name == "edit" {
        for key in ["file_path", "path", "file", "target"] {
            if let Some(value) = args.get(key).and_then(Value::as_str) {
                if !value.trim().is_empty() {
                    return vec![value.to_owned()];
                }
            }
        }
        return Vec::new();
    }
    if name == "apply_patch" {
        let input = ["input", "patch", "patchText", "diff"]
            .iter()
            .find_map(|key| args.get(*key).and_then(Value::as_str))
            .unwrap_or("");
        let mut paths: Vec<String> = Vec::new();
        for line in input.lines() {
            let text = line.trim_end();
            let mut rest = None;
            for prefix in ["*** Add File: ", "*** Update File: ", "*** Delete File: ", "*** Move to: "] {
                if let Some(found) = text.strip_prefix(prefix) {
                    rest = Some(found.trim());
                    break;
                }
            }
            if let Some(path) = rest {
                if !path.is_empty() && !paths.iter().any(|existing| existing == path) {
                    paths.push(path.to_owned());
                }
            }
        }
        return paths;
    }
    Vec::new()
}

/// 去掉 Windows `\\?\` 逐字前缀，便于显示与比较。
fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        text.into_owned()
    }
}

fn path_key(path: &Path) -> String {
    let text = display_path(path).replace('\\', "/");
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

fn key_within(key: &str, root_key: &str) -> bool {
    key == root_key || key.strip_prefix(root_key).is_some_and(|rest| rest.starts_with('/'))
}

fn lexical_normalize(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    Some(out)
}

#[derive(Debug)]
struct ResolvedPath {
    abs: PathBuf,
    display_abs: String,
    rel: String,
}

fn canonical_workspace_root(workspace_root: Option<&Path>) -> Result<PathBuf, RewindFileSkip> {
    let Some(root) = workspace_root else {
        return Err(skip("", "no_workspace", "会话未绑定工作区，无法使用文件检查点"));
    };
    let canonical = fs::canonicalize(root).map_err(|err| {
        skip(root.to_string_lossy(), "no_workspace", format!("工作区目录不可用（{}）：{err}", root.display()))
    })?;
    if !canonical.is_dir() {
        return Err(skip(
            root.to_string_lossy(),
            "no_workspace",
            format!("工作区路径不是目录：{}", root.display()),
        ));
    }
    Ok(canonical)
}

fn resolve_workspace_path(root_canonical: &Path, raw: &str) -> Result<ResolvedPath, RewindFileSkip> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(skip(raw, "invalid_path", "路径为空或包含非法字符"));
    }
    let raw_path = Path::new(trimmed);
    let joined = if raw_path.is_absolute() { raw_path.to_path_buf() } else { root_canonical.join(raw_path) };
    let Some(candidate) = lexical_normalize(&joined) else {
        return Err(skip(trimmed, "outside_workspace", "路径包含越出根目录的 .. 分量"));
    };
    let root_key = path_key(root_canonical);
    let candidate_key = path_key(&candidate);
    if !key_within(&candidate_key, &root_key) {
        return Err(skip(trimmed, "outside_workspace", "路径越出工作区根目录"));
    }
    // 逐段检查工作区内的符号链接（最终文件与中间目录）；不跟随链接写文件。
    let base_components = root_canonical.components().count();
    let candidate_components: Vec<Component<'_>> = candidate.components().collect();
    if candidate_components.len() <= base_components {
        return Err(skip(trimmed, "not_a_file", "路径指向工作区根目录本身，不是文件"));
    }
    let mut walk = root_canonical.to_path_buf();
    for component in candidate_components.iter().skip(base_components) {
        let Component::Normal(part) = component else {
            return Err(skip(trimmed, "invalid_path", "路径包含非法分量"));
        };
        walk.push(part);
        match fs::symlink_metadata(&walk) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(skip(trimmed, "symlink", "符号链接不追踪、不恢复（避免透过链接影响其它文件）"));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => {
                return Err(skip(trimmed, "invalid_path", format!("无法检查路径（{trimmed}）：{err}")));
            }
        }
    }
    // 找到最深的已存在祖先并 canonicalize，校验它仍在工作区内（拦截 junction/重解析点逃逸）。
    let mut ancestor = candidate.clone();
    let mut suffix: Vec<OsString> = Vec::new();
    loop {
        match fs::symlink_metadata(&ancestor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(skip(trimmed, "symlink", "路径包含符号链接，拒绝追踪/恢复"));
                }
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = ancestor.file_name().map(|name| name.to_os_string()) else {
                    return Err(skip(trimmed, "invalid_path", "路径无法解析"));
                };
                suffix.push(name);
                if !ancestor.pop() {
                    return Err(skip(trimmed, "invalid_path", "路径无法解析"));
                }
            }
            Err(err) => {
                return Err(skip(trimmed, "invalid_path", format!("无法访问路径（{trimmed}）：{err}")));
            }
        }
    }
    let canonical_ancestor = fs::canonicalize(&ancestor)
        .map_err(|err| skip(trimmed, "invalid_path", format!("无法规范化路径（{trimmed}）：{err}")))?;
    if !key_within(&path_key(&canonical_ancestor), &root_key) {
        return Err(skip(trimmed, "outside_workspace", "路径经符号链接/重解析点越出工作区根目录"));
    }
    let mut abs = canonical_ancestor.clone();
    for part in suffix.iter().rev() {
        abs.push(part);
    }
    if path_key(&abs) == root_key {
        return Err(skip(trimmed, "not_a_file", "路径指向工作区根目录本身，不是文件"));
    }
    if let Ok(meta) = fs::symlink_metadata(&abs) {
        if meta.file_type().is_symlink() {
            return Err(skip(trimmed, "symlink", "目标文件是符号链接，拒绝追踪/恢复"));
        }
        if meta.is_dir() {
            return Err(skip(trimmed, "not_a_file", "目标是目录，不是文件"));
        }
    }
    let root_parts = root_canonical.components().count();
    let abs_parts: Vec<String> =
        abs.components().map(|component| component.as_os_str().to_string_lossy().into_owned()).collect();
    if abs_parts.len() <= root_parts {
        return Err(skip(trimmed, "not_a_file", "路径指向工作区根目录本身，不是文件"));
    }
    let rel = abs_parts.into_iter().skip(root_parts).collect::<Vec<_>>().join("/");
    if rel.is_empty() {
        return Err(skip(trimmed, "not_a_file", "路径指向工作区根目录本身，不是文件"));
    }
    Ok(ResolvedPath { display_abs: display_path(&abs), abs, rel })
}

struct DiskState {
    exists: bool,
    size: Option<u64>,
    blob_hash: Option<String>,
}

/// 读取磁盘文件状态（超限或读取失败时 `exists=true, blob_hash=None`）。
fn read_disk_state(
    abs: &Path,
    now: Timestamp,
    store: &SqliteStore,
    conversation_id: &str,
) -> ServiceResult<DiskState> {
    match fs::symlink_metadata(abs) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(DiskState { exists: false, size: None, blob_hash: None })
        }
        Err(err) => Err(ServiceError::unavailable(format!("读取文件状态失败（{}）：{err}", abs.display()))),
        Ok(meta) => {
            if !meta.is_file() {
                return Err(ServiceError::invalid_input(format!("不是普通文件：{}", abs.display())));
            }
            let size = meta.len();
            if size > MAX_CHECKPOINT_FILE_BYTES {
                return Ok(DiskState { exists: true, size: Some(size), blob_hash: None });
            }
            match fs::read(abs) {
                Ok(bytes) => {
                    let hash = sha256_hex(&bytes);
                    store.put_file_blob(conversation_id, &hash, &bytes, now)?;
                    Ok(DiskState { exists: true, size: Some(bytes.len() as u64), blob_hash: Some(hash) })
                }
                Err(_) => Ok(DiskState { exists: true, size: Some(size), blob_hash: None }),
            }
        }
    }
}

/// 记录工具首次触碰的基线（若该路径已被追踪则保持不变）。
pub(crate) fn record_tool_first_touch(
    store: &SqliteStore,
    conversation_id: &str,
    workspace_root: Option<&Path>,
    tool_name: &str,
    args: &Value,
    now: Timestamp,
) -> ServiceResult<TouchOutcome> {
    let mut outcome = TouchOutcome::default();
    let paths = tool_mutation_paths(tool_name, args);
    if paths.is_empty() {
        return Ok(outcome);
    }
    let Ok(root) = canonical_workspace_root(workspace_root) else {
        return Ok(outcome);
    };
    for raw in paths {
        let resolved = match resolve_workspace_path(&root, &raw) {
            Ok(resolved) => resolved,
            Err(skip) => {
                outcome.skipped.push(skip);
                continue;
            }
        };
        if store.get_file_baseline(conversation_id, &resolved.rel)?.is_some() {
            continue;
        }
        let state = match read_disk_state(&resolved.abs, now, store, conversation_id) {
            Ok(state) => state,
            Err(err) => {
                outcome.skipped.push(skip(
                    &resolved.rel,
                    "invalid_path",
                    format!("读取首次触碰前状态失败：{}", err.message()),
                ));
                continue;
            }
        };
        let baseline = FileBaseline {
            path: resolved.rel.clone(),
            exists: state.exists,
            blob_hash: state.blob_hash,
            size: state.size,
            first_touch_at: now,
        };
        if store.insert_file_baseline_if_absent(conversation_id, &baseline)? {
            outcome.tracked.push(resolved.rel);
        }
    }
    Ok(outcome)
}

/// 在发送用户回合前为所有已追踪文件捕获检查点；无工作区时返回 None。
pub(crate) fn capture_message_checkpoint(
    store: &SqliteStore,
    conversation_id: &str,
    workspace_root: Option<&Path>,
    user_entry_id: &str,
    turn_id: u64,
    now: Timestamp,
) -> ServiceResult<Option<u64>> {
    let Ok(root) = canonical_workspace_root(workspace_root) else {
        return Ok(None);
    };
    let baselines = store.get_file_baselines(conversation_id)?;
    let mut entries: Vec<FileCheckpointEntry> = Vec::new();
    for baseline in &baselines {
        let Ok(resolved) = resolve_workspace_path(&root, &baseline.path) else {
            continue;
        };
        let state = read_disk_state(&resolved.abs, now, store, conversation_id)?;
        entries.push(FileCheckpointEntry {
            path: resolved.rel,
            exists: state.exists,
            blob_hash: state.blob_hash,
            size: state.size,
        });
    }
    let checkpoint = store.insert_file_checkpoint(conversation_id, user_entry_id, turn_id, now, &entries)?;
    Ok(Some(checkpoint.id))
}

#[derive(Debug, Clone)]
enum TargetState {
    Present { blob_hash: String, size: u64 },
    Absent,
}

#[derive(Debug, Clone)]
enum RestoreAction {
    Restore { hash: String },
    Delete,
}

struct PlannedRestore {
    change: RewindFileChange,
    action: RestoreAction,
}

struct RestorePlan {
    checkpoint_id: u64,
    changes: Vec<PlannedRestore>,
    skipped: Vec<RewindFileSkip>,
    unchanged: Vec<String>,
}

fn plan_restore(
    store: &SqliteStore,
    conversation_id: &str,
    workspace_root: Option<&Path>,
    target_user_entry_id: &str,
) -> Result<RestorePlan, String> {
    let root = canonical_workspace_root(workspace_root).map_err(|skip| skip.reason_zh)?;
    let checkpoint = store
        .get_file_checkpoint_for_user_entry(conversation_id, target_user_entry_id)
        .map_err(|err| format!("读取文件检查点失败：{}", err.message()))?
        .ok_or_else(|| {
            "目标回合没有文件检查点（可能早于检查点功能、会话无工作区或捕获失败），无法恢复文件".to_owned()
        })?;
    let baselines = store
        .get_file_baselines(conversation_id)
        .map_err(|err| format!("读取文件基线失败：{}", err.message()))?;
    let mut targets: BTreeMap<String, TargetState> = BTreeMap::new();
    let mut checkpoint_paths: BTreeSet<String> = BTreeSet::new();
    for entry in &checkpoint.entries {
        checkpoint_paths.insert(entry.path.clone());
        if entry.exists {
            match (&entry.blob_hash, entry.size) {
                (Some(hash), Some(size)) => {
                    targets
                        .insert(entry.path.clone(), TargetState::Present { blob_hash: hash.clone(), size });
                }
                _ => {
                    // 存在但未备份内容：稍后按 no_backup 跳过。
                    targets.insert(
                        entry.path.clone(),
                        TargetState::Present { blob_hash: String::new(), size: entry.size.unwrap_or(0) },
                    );
                }
            }
        } else {
            targets.insert(entry.path.clone(), TargetState::Absent);
        }
    }
    for baseline in &baselines {
        if checkpoint_paths.contains(&baseline.path) {
            continue;
        }
        if baseline.first_touch_at < checkpoint.created_at {
            continue;
        }
        if baseline.exists {
            let hash = baseline.blob_hash.clone().unwrap_or_default();
            targets.insert(
                baseline.path.clone(),
                TargetState::Present { blob_hash: hash, size: baseline.size.unwrap_or(0) },
            );
        } else {
            targets.insert(baseline.path.clone(), TargetState::Absent);
        }
    }
    let mut plan = RestorePlan {
        checkpoint_id: checkpoint.id,
        changes: Vec::new(),
        skipped: Vec::new(),
        unchanged: Vec::new(),
    };
    for (path, target) in targets {
        let resolved = match resolve_workspace_path(&root, &path) {
            Ok(resolved) => resolved,
            Err(skip) => {
                plan.skipped.push(RewindFileSkip { path, ..skip });
                continue;
            }
        };
        let current = match fs::symlink_metadata(&resolved.abs) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                DiskState { exists: false, size: None, blob_hash: None }
            }
            Err(err) => {
                plan.skipped.push(skip(
                    &resolved.rel,
                    "invalid_path",
                    format!("读取当前文件状态失败：{err}"),
                ));
                continue;
            }
            Ok(meta) => {
                if meta.is_dir() {
                    plan.skipped.push(skip(&resolved.rel, "not_a_file", "目标是目录，不能作为文件恢复"));
                    continue;
                }
                let size = meta.len();
                let hash = if size <= MAX_CHECKPOINT_FILE_BYTES {
                    fs::read(&resolved.abs).ok().map(|bytes| sha256_hex(&bytes))
                } else {
                    None
                };
                DiskState { exists: true, size: Some(size), blob_hash: hash }
            }
        };
        match target {
            TargetState::Present { blob_hash, size } => {
                if blob_hash.is_empty() {
                    plan.skipped.push(skip(
                        &resolved.rel,
                        "no_backup",
                        "检查点未备份该文件内容（文件超过 8 MiB 或读取失败），无法恢复",
                    ));
                    continue;
                }
                if current.exists && current.blob_hash.as_deref() == Some(blob_hash.as_str()) {
                    plan.unchanged.push(resolved.rel);
                    continue;
                }
                let description_zh = if current.exists {
                    format!("恢复为检查点内容（{} 字节；当前 {} 字节）", size, current.size.unwrap_or(0))
                } else {
                    format!("重新创建检查点时的文件（{} 字节）", size)
                };
                plan.changes.push(PlannedRestore {
                    change: RewindFileChange {
                        path: resolved.rel,
                        absolute_path: resolved.display_abs,
                        action: RewindFileAction::Restore,
                        checkpoint_exists: true,
                        current_exists: current.exists,
                        checkpoint_bytes: Some(size),
                        current_bytes: current.size,
                        description_zh,
                    },
                    action: RestoreAction::Restore { hash: blob_hash },
                });
            }
            TargetState::Absent => {
                if current.exists {
                    plan.changes.push(PlannedRestore {
                        change: RewindFileChange {
                            path: resolved.rel,
                            absolute_path: resolved.display_abs,
                            action: RewindFileAction::Delete,
                            checkpoint_exists: false,
                            current_exists: true,
                            checkpoint_bytes: None,
                            current_bytes: current.size,
                            description_zh: format!(
                                "删除检查点时不存在、之后由编辑工具创建的文件（当前 {} 字节）",
                                current.size.unwrap_or(0)
                            ),
                        },
                        action: RestoreAction::Delete,
                    });
                } else {
                    plan.unchanged.push(resolved.rel);
                }
            }
        }
    }
    Ok(plan)
}

/// 只读预览文件恢复（不写盘、不修改检查点）。
pub(crate) fn preview_file_restore(
    store: &SqliteStore,
    conversation_id: &str,
    workspace_root: Option<&Path>,
    target_user_entry_id: &str,
) -> RewindFilePreview {
    match plan_restore(store, conversation_id, workspace_root, target_user_entry_id) {
        Ok(plan) => RewindFilePreview {
            available: true,
            checkpoint_id: Some(plan.checkpoint_id),
            reason_zh: None,
            changes: plan.changes.into_iter().map(|planned| planned.change).collect(),
            skipped: plan.skipped,
        },
        Err(reason) => RewindFilePreview {
            available: false,
            checkpoint_id: None,
            reason_zh: Some(reason),
            changes: Vec::new(),
            skipped: Vec::new(),
        },
    }
}

fn unique_temp_path(parent: &Path, kind: &str) -> PathBuf {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    parent.join(format!(".just-rewind-{kind}-{}-{seq:x}-{nanos:x}.tmp", std::process::id()))
}

/// 原子替换 `abs`：先尝试直接 rename（同目录临时文件，POSIX 与 Windows
/// `MoveFileExW(MOVEFILE_REPLACE_EXISTING)` 均为原子替换）；若失败且目标是普通文件，
/// 则先把原文件移到同目录备份、再移入新文件，第二步失败时把备份移回原处。
/// 任何失败路径都不会删除唯一一份原文件；返回错误前保证原文件已恢复（除非恢复也失败，
/// 此时保留备份文件并在错误信息中给出其路径）。
fn replace_file_with(
    temp: &Path,
    abs: &Path,
    mut rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    match rename(temp, abs) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            let is_file = fs::symlink_metadata(abs).map(|meta| meta.file_type().is_file()).unwrap_or(false);
            let Some(parent) = abs.parent() else {
                return Err(first_err);
            };
            if !is_file || parent.as_os_str().is_empty() {
                return Err(first_err);
            }
            let backup = unique_temp_path(parent, "old");
            if rename(abs, &backup).is_err() {
                // 原文件未被移动，仍然完整保留在原处。
                return Err(first_err);
            }
            match rename(temp, abs) {
                Ok(()) => {
                    let _ = fs::remove_file(&backup);
                    Ok(())
                }
                Err(second_err) => match rename(&backup, abs) {
                    Ok(()) => Err(second_err),
                    Err(restore_err) => Err(std::io::Error::new(
                        restore_err.kind(),
                        format!(
                            "替换文件失败且恢复原文件失败（原文件备份保留在 {}）：{restore_err}；首次错误：{first_err}；第二次错误：{second_err}",
                            backup.display()
                        ),
                    )),
                },
            }
        }
    }
}

fn replace_file(temp: &Path, abs: &Path) -> std::io::Result<()> {
    replace_file_with(temp, abs, |from, to| fs::rename(from, to))
}

fn atomic_write(abs: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = abs.parent().ok_or_else(|| std::io::Error::other("目标文件没有父目录"))?;
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }
    let temp = unique_temp_path(parent, "write");
    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    match replace_file(&temp, abs) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = fs::remove_file(&temp);
            Err(err)
        }
    }
}

struct FileBackup {
    abs: PathBuf,
    rel: String,
    /// None 表示改动前文件不存在（回滚时删除新建文件）。
    backup_path: Option<PathBuf>,
}

/// 回退文件恢复的应用阶段失败：已把先前改动的文件回滚到原状。
#[derive(Debug)]
pub(crate) struct FileRestoreFailure {
    pub(crate) report: RewindFileReport,
    pub(crate) rollback_errors: Vec<String>,
}

/// 文件恢复启动结果。
pub(crate) enum FileRestoreStart {
    /// 未请求/不可用（无工作区、无检查点等）：未改盘，对话回退继续。
    NotApplied(RewindFileReport),
    /// 已应用（可能没有实际改动），带补偿回滚事务。
    Applied(FileRestoreTransaction),
}

/// 文件恢复事务：改动前备份每个受影响文件的当前内容；后续数据库提交失败时
/// 调用 [`FileRestoreTransaction::rollback`] 把磁盘恢复到回退前原状；成功则
/// [`FileRestoreTransaction::commit`] 清理备份。未提交即 drop 也会自动回滚。
pub(crate) struct FileRestoreTransaction {
    report: RewindFileReport,
    backups: Vec<FileBackup>,
    active: bool,
}

impl FileRestoreTransaction {
    /// 本次文件恢复报告（restored/deleted/unchanged/skipped/failed）。
    pub(crate) fn report(&self) -> &RewindFileReport {
        &self.report
    }

    /// 提交：保留已恢复的文件，清理临时备份。
    pub(crate) fn commit(mut self) {
        for backup in self.backups.drain(..) {
            if let Some(path) = backup.backup_path {
                let _ = fs::remove_file(path);
            }
        }
        self.active = false;
    }

    /// 补偿回滚：把所有已改动文件恢复为改动前状态，返回失败说明（空表示全部成功）。
    pub(crate) fn rollback(&mut self) -> Vec<String> {
        let errors = rollback_backups(&mut self.backups);
        self.active = false;
        self.report.applied = false;
        errors
    }
}

impl Drop for FileRestoreTransaction {
    fn drop(&mut self) {
        if self.active {
            let _ = self.rollback();
        }
    }
}

fn backup_current_file(abs: &Path) -> std::io::Result<Option<PathBuf>> {
    match fs::symlink_metadata(abs) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
        Ok(meta) => {
            if !meta.file_type().is_file() {
                return Err(std::io::Error::other("目标不是普通文件，拒绝备份/覆盖"));
            }
            let parent = abs.parent().ok_or_else(|| std::io::Error::other("目标文件没有父目录"))?;
            let backup = unique_temp_path(parent, "bak");
            if let Err(err) = fs::copy(abs, &backup) {
                let _ = fs::remove_file(&backup);
                return Err(err);
            }
            Ok(Some(backup))
        }
    }
}

fn rollback_backups(backups: &mut Vec<FileBackup>) -> Vec<String> {
    let mut errors = Vec::new();
    for backup in backups.drain(..).rev() {
        match &backup.backup_path {
            Some(path) => {
                if let Err(err) = replace_file(path, &backup.abs) {
                    errors.push(format!("{}：恢复原文件失败：{err}", backup.rel));
                }
            }
            None => {
                if let Err(err) = fs::remove_file(&backup.abs) {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        errors.push(format!("{}：删除回滚失败：{err}", backup.rel));
                    }
                }
            }
        }
    }
    errors
}

/// 执行文件恢复（事务化：先备份受影响文件；任一文件失败立即回滚已改动文件并返回错误；
/// 全部成功后返回事务，由调用方在数据库提交成功时 commit、失败时 rollback）。
pub(crate) fn restore_files(
    store: &SqliteStore,
    conversation_id: &str,
    workspace_root: Option<&Path>,
    target_user_entry_id: &str,
) -> Result<FileRestoreStart, Box<FileRestoreFailure>> {
    let plan = match plan_restore(store, conversation_id, workspace_root, target_user_entry_id) {
        Ok(plan) => plan,
        Err(reason) => {
            return Ok(FileRestoreStart::NotApplied(RewindFileReport {
                applied: false,
                available: false,
                reason_zh: Some(reason),
                ..RewindFileReport::default()
            }));
        }
    };
    let mut report = RewindFileReport {
        applied: true,
        available: true,
        reason_zh: None,
        unchanged: plan.unchanged,
        skipped: plan.skipped,
        ..RewindFileReport::default()
    };
    let mut backups: Vec<FileBackup> = Vec::new();
    for planned in plan.changes {
        let path = planned.change.path.clone();
        let abs = PathBuf::from(&planned.change.absolute_path);
        let backup_path = match backup_current_file(&abs) {
            Ok(backup) => backup,
            Err(err) => {
                report.failed.push(RewindFileFailure {
                    path,
                    message_zh: format!("备份当前文件失败（未改动文件）：{err}"),
                });
                let rollback_errors = rollback_backups(&mut backups);
                report.applied = false;
                return Err(Box::new(FileRestoreFailure { report, rollback_errors }));
            }
        };
        let applied: Result<bool, String> = match &planned.action {
            RestoreAction::Restore { hash } => match store.get_file_blob(conversation_id, hash) {
                Ok(Some(bytes)) => match atomic_write(&abs, &bytes) {
                    Ok(()) => Ok(true),
                    Err(err) => Err(format!("原子写入失败：{err}")),
                },
                Ok(None) => Err("检查点内容缺失（blob 不存在）".to_owned()),
                Err(err) => Err(format!("读取检查点内容失败：{}", err.message())),
            },
            RestoreAction::Delete => match fs::remove_file(&abs) {
                Ok(()) => Ok(true),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(err) => Err(format!("删除文件失败：{err}")),
            },
        };
        match applied {
            Ok(changed) => {
                if changed {
                    backups.push(FileBackup { abs, rel: path.clone(), backup_path });
                    match planned.action {
                        RestoreAction::Restore { .. } => report.restored.push(path),
                        RestoreAction::Delete => report.deleted.push(path),
                    }
                } else {
                    if let Some(backup) = backup_path {
                        let _ = fs::remove_file(backup);
                    }
                    report.unchanged.push(path);
                }
            }
            Err(message_zh) => {
                if let Some(backup) = backup_path {
                    let _ = fs::remove_file(backup);
                }
                report.failed.push(RewindFileFailure { path, message_zh });
                let rollback_errors = rollback_backups(&mut backups);
                report.applied = false;
                return Err(Box::new(FileRestoreFailure { report, rollback_errors }));
            }
        }
    }
    Ok(FileRestoreStart::Applied(FileRestoreTransaction { report, backups, active: true }))
}

/// SHA-256 十六进制（小写）。仅用于内容去重/比较，不引入新外部依赖。
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut state: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.chunks(64) {
        let mut w = [0u32; 64];
        for (index, word) in w.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes([
                chunk[index * 4],
                chunk[index * 4 + 1],
                chunk[index * 4 + 2],
                chunk[index * 4 + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7) ^ w[index - 15].rotate_right(18) ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17) ^ w[index - 2].rotate_right(19) ^ (w[index - 2] >> 10);
            w[index] = w[index - 16].wrapping_add(s0).wrapping_add(w[index - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = state;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[index]).wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(hh);
    }
    state.iter().map(|word| format!("{word:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn mutation_paths_follow_dsh_tracked_tools() {
        assert_eq!(tool_mutation_paths("write", &json!({"file_path": "a.txt"})), vec!["a.txt"]);
        assert_eq!(tool_mutation_paths("edit", &json!({"path": "src/b.rs"})), vec!["src/b.rs"]);
        assert!(tool_mutation_paths("bash", &json!({"command": "rm -rf a"})).is_empty());
        assert!(tool_mutation_paths("read", &json!({"file_path": "a"})).is_empty());
        let patch = json!({"input": "*** Begin Patch\n*** Update File: a.txt\n@@\n-x\n+y\n*** Add File: dir/b.txt\n+hi\n*** Delete File: c.txt\n*** Move to: d.txt\n*** End Patch"});
        assert_eq!(tool_mutation_paths("apply_patch", &patch), vec!["a.txt", "dir/b.txt", "c.txt", "d.txt"]);
    }

    #[test]
    fn workspace_path_resolution_rejects_escape_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/a.txt"), "hello").unwrap();
        let ok = resolve_workspace_path(&root, "sub/a.txt").unwrap();
        assert_eq!(ok.rel, "sub/a.txt");
        assert!(ok.abs.ends_with("a.txt"));
        let abs = resolve_workspace_path(&root, &ok.display_abs).unwrap();
        assert_eq!(abs.rel, "sub/a.txt");
        let new_file = resolve_workspace_path(&root, "sub/new/file.txt").unwrap();
        assert_eq!(new_file.rel, "sub/new/file.txt");
        let escape = resolve_workspace_path(&root, "../outside.txt").unwrap_err();
        assert_eq!(escape.code, "outside_workspace");
        let escape2 = resolve_workspace_path(&root, "sub/../../outside.txt").unwrap_err();
        assert_eq!(escape2.code, "outside_workspace");
        if cfg!(windows) {
            let absolute_escape = resolve_workspace_path(&root, "C:/Windows/System32/drivers/etc/hosts");
            assert_eq!(absolute_escape.unwrap_err().code, "outside_workspace");
        }
        assert_eq!(resolve_workspace_path(&root, "").unwrap_err().code, "invalid_path");
        assert_eq!(resolve_workspace_path(&root, ".").unwrap_err().code, "not_a_file");
        assert_eq!(resolve_workspace_path(&root, "sub").unwrap_err().code, "not_a_file");
    }

    #[test]
    fn oversized_file_is_not_backed_up_and_atomic_write_replaces_existing() {
        let store = SqliteStore::open(":memory:").unwrap();
        let conv =
            store.new_conversation(None, "检查点", just_contracts::ConversationOrigin::Main).unwrap().id;
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let big = root.join("big.bin");
        fs::write(&big, vec![b'x'; (MAX_CHECKPOINT_FILE_BYTES as usize) + 1]).unwrap();
        let state = read_disk_state(&big, 1, &store, &conv).unwrap();
        assert!(state.exists);
        assert_eq!(state.size, Some(MAX_CHECKPOINT_FILE_BYTES + 1));
        assert!(state.blob_hash.is_none(), "超过 8 MiB 的文件不应被备份");
        assert_eq!(store.count_file_blobs(&conv).unwrap(), 0);
        // 小文件正常备份并去重。
        let small = root.join("small.txt");
        fs::write(&small, b"hello").unwrap();
        let state = read_disk_state(&small, 1, &store, &conv).unwrap();
        let hash = state.blob_hash.clone().unwrap();
        assert_eq!(hash.len(), 64);
        assert_eq!(store.get_file_blob(&conv, &hash).unwrap(), Some(b"hello".to_vec()));
        let again = read_disk_state(&small, 2, &store, &conv).unwrap();
        assert_eq!(again.blob_hash, Some(hash));
        assert_eq!(store.count_file_blobs(&conv).unwrap(), 1);
        // 原子写入：覆盖已有文件并清理临时文件。
        atomic_write(&small, b"world!yes").unwrap();
        assert_eq!(fs::read(&small).unwrap(), b"world!yes");
        let leftovers: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".just-rewind-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_inside_workspace_is_skipped() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::write(root.join("real.txt"), "x").unwrap();
        symlink(root.join("real.txt"), root.join("link.txt")).unwrap();
        assert_eq!(resolve_workspace_path(&root, "link.txt").unwrap_err().code, "symlink");
    }

    fn temp_leftovers(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".just-rewind-"))
            .collect()
    }

    #[test]
    fn atomic_replace_failure_paths_never_lose_the_original_file() {
        let dir = tempfile::tempdir().unwrap();
        let abs = dir.path().join("data.txt");
        fs::write(&abs, b"original").unwrap();
        let temp = dir.path().join("new.tmp");
        fs::write(&temp, b"new-content").unwrap();

        // 1) 首次 rename 失败（模拟 Windows 覆盖失败）→ 原文件移到备份 → 第二次 rename 也失败
        //    → 备份必须被移回原处，原内容不丢。
        let mut calls = 0;
        let err = replace_file_with(&temp, &abs, |from, to| {
            calls += 1;
            match calls {
                1 | 3 => {
                    Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "injected rename failure"))
                }
                _ => fs::rename(from, to),
            }
        })
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(calls, 4, "应执行：直换失败→移走原文件→再换失败→移回原文件");
        assert_eq!(fs::read(&abs).unwrap(), b"original", "失败后原文件内容必须保持不变");
        assert!(temp.exists(), "临时新内容文件由调用方清理");
        assert!(temp_leftovers(dir.path()).is_empty(), "备份文件必须被移回/清理");

        // 2) 首次 rename 失败但回退路径成功：最终得到新内容且不留备份。
        let mut calls = 0;
        replace_file_with(&temp, &abs, |from, to| {
            calls += 1;
            if calls == 1 {
                Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "injected first failure"))
            } else {
                fs::rename(from, to)
            }
        })
        .unwrap();
        assert_eq!(calls, 3);
        assert_eq!(fs::read(&abs).unwrap(), b"new-content");
        assert!(temp_leftovers(dir.path()).is_empty());

        // 3) 目标是目录：不得把目录当普通文件移走，原目录与内容保持不变，临时文件清理。
        let dir_target = dir.path().join("a-directory");
        fs::create_dir(&dir_target).unwrap();
        fs::write(dir_target.join("keep.txt"), "keep").unwrap();
        let temp2 = dir.path().join("new2.tmp");
        fs::write(&temp2, b"x").unwrap();
        assert!(replace_file_with(&temp2, &dir_target, |from, to| fs::rename(from, to)).is_err());
        assert!(dir_target.is_dir());
        assert_eq!(fs::read_to_string(dir_target.join("keep.txt")).unwrap(), "keep");
        assert!(temp2.exists());
        let _ = fs::remove_file(&temp2);
    }

    #[test]
    fn restore_files_failure_rolls_back_files_already_applied() {
        let store = SqliteStore::open(":memory:").unwrap();
        let conv = store
            .new_conversation(None, "恢复失败回滚", just_contracts::ConversationOrigin::Main)
            .unwrap()
            .id;
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::write(root.join("a.txt"), "current-a").unwrap();
        fs::write(root.join("b.txt"), "current-b").unwrap();
        // a 的检查点内容存在；b 的检查点引用了不存在的 blob，恢复时必然失败。
        let hash_a = sha256_hex(b"old-a");
        store.put_file_blob(&conv, &hash_a, b"old-a", 1).unwrap();
        let entries = vec![
            FileCheckpointEntry {
                path: "a.txt".to_owned(),
                exists: true,
                blob_hash: Some(hash_a),
                size: Some(5),
            },
            FileCheckpointEntry {
                path: "b.txt".to_owned(),
                exists: true,
                blob_hash: Some("f".repeat(64)),
                size: Some(5),
            },
        ];
        store.insert_file_checkpoint(&conv, "user-1", 1, 10, &entries).unwrap();
        let failure = restore_files(&store, &conv, Some(&root), "user-1").err().expect("b 失败应中止恢复");
        assert_eq!(failure.report.failed.len(), 1);
        assert_eq!(failure.report.failed[0].path, "b.txt");
        assert!(failure.report.failed[0].message_zh.contains("blob 不存在"));
        assert!(!failure.report.applied);
        assert!(failure.rollback_errors.is_empty(), "{:?}", failure.rollback_errors);
        // a 已经写入的旧内容必须被补偿回滚为改动前的 current-a；b 未被改动。
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "current-a");
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "current-b");
        assert!(temp_leftovers(&root).is_empty());
    }

    #[test]
    fn restore_files_transaction_rollback_and_commit_restore_exact_disk_state() {
        let store = SqliteStore::open(":memory:").unwrap();
        let conv =
            store.new_conversation(None, "恢复事务", just_contracts::ConversationOrigin::Main).unwrap().id;
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        // a 已存在且被修改；c 是之后新建的文件（检查点目标为不存在 → Delete）。
        fs::write(root.join("a.txt"), "current-a").unwrap();
        fs::write(root.join("c.txt"), "created-after").unwrap();
        let hash_a = sha256_hex(b"old-a");
        store.put_file_blob(&conv, &hash_a, b"old-a", 1).unwrap();
        let entries = vec![
            FileCheckpointEntry {
                path: "a.txt".to_owned(),
                exists: true,
                blob_hash: Some(hash_a),
                size: Some(5),
            },
            FileCheckpointEntry { path: "c.txt".to_owned(), exists: false, blob_hash: None, size: None },
        ];
        store.insert_file_checkpoint(&conv, "user-1", 1, 10, &entries).unwrap();

        // 1) 应用后 rollback：a 恢复旧内容、c 被删除；回滚后二者回到应用前状态。
        let FileRestoreStart::Applied(mut tx) = restore_files(&store, &conv, Some(&root), "user-1").unwrap()
        else {
            panic!("应进入已应用分支");
        };
        assert_eq!(tx.report().restored, vec!["a.txt"]);
        assert_eq!(tx.report().deleted, vec!["c.txt"]);
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "old-a");
        assert!(!root.join("c.txt").exists());
        let errors = tx.rollback();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "current-a");
        assert_eq!(fs::read_to_string(root.join("c.txt")).unwrap(), "created-after");
        assert!(temp_leftovers(&root).is_empty());

        // 2) 重新应用后 commit：保留恢复结果，备份临时文件清理干净。
        let FileRestoreStart::Applied(tx) = restore_files(&store, &conv, Some(&root), "user-1").unwrap()
        else {
            panic!("应进入已应用分支");
        };
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "old-a");
        assert!(!root.join("c.txt").exists());
        tx.commit();
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "old-a");
        assert!(!root.join("c.txt").exists());
        assert!(temp_leftovers(&root).is_empty());
    }

    #[test]
    fn restore_files_marks_unavailable_without_touching_disk() {
        let store = SqliteStore::open(":memory:").unwrap();
        let conv =
            store.new_conversation(None, "无检查点", just_contracts::ConversationOrigin::Main).unwrap().id;
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::write(root.join("a.txt"), "keep").unwrap();
        let FileRestoreStart::NotApplied(report) =
            restore_files(&store, &conv, Some(&root), "missing-user").unwrap()
        else {
            panic!("无检查点应返回 NotApplied");
        };
        assert!(!report.applied);
        assert!(!report.available);
        assert!(report.reason_zh.unwrap().contains("没有文件检查点"));
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "keep");
    }
}
