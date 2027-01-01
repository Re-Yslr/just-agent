//! @ 文件引用纯逻辑：候选打分/排序、隐藏规则、mention 格式化与插入编辑。

use std::path::Path;

use serde::{Deserialize, Serialize};

/// 候选类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// 普通文件。
    File,
    /// 目录。
    Directory,
}

/// 一个文件/目录候选（路径为相对工作区根的 `/` 分隔路径）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileCandidate {
    /// 相对路径（`/` 分隔，无尾斜杠）。
    pub path: String,
    /// 类型。
    pub kind: FileKind,
}

/// 单次查询最多返回的结果数。
pub const DEFAULT_FILE_SEARCH_MAX_RESULTS: usize = 20;
/// BFS 全树索引最多保留的条目数。
pub const DEFAULT_FILE_SEARCH_MAX_ENTRIES: usize = 50_000;
/// 默认排除的目录名（与 DSH 一致；lib 不排除）。
pub const EXCLUDED_DIRECTORIES: [&str; 15] = [
    ".git",
    "node_modules",
    "dist",
    "build",
    "out",
    "coverage",
    "target",
    ".next",
    ".nuxt",
    ".turbo",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".gradle",
];

/// 判断目录名是否应排除（大小写不敏感，适配 Windows）。
pub fn is_excluded_directory(name: &str) -> bool {
    EXCLUDED_DIRECTORIES.iter().any(|excluded| excluded.eq_ignore_ascii_case(name))
}

fn path_utf16_len(path: &str) -> usize {
    path.encode_utf16().count()
}

fn subsequence_score(target: &str, query: &str) -> Option<i32> {
    let target_units: Vec<u16> = target.encode_utf16().collect();
    let mut target_index = 0usize;
    let mut gap = 0usize;
    for character in query.chars() {
        let mut buffer = [0u16; 2];
        let needle = character.encode_utf16(&mut buffer);
        let mut found = None;
        if needle.len() <= target_units.len() {
            for start in target_index..=target_units.len() - needle.len() {
                if target_units[start..start + needle.len()] == *needle {
                    found = Some(start);
                    break;
                }
            }
        }
        let found = found?;
        gap += found - target_index;
        target_index = found + needle.len();
    }
    Some(100i32.saturating_sub(i32::try_from(gap).unwrap_or(i32::MAX)).max(0))
}

/// 候选打分：空 query 为 0；否则 1000/900/700/500/300+gap，目录 +25。
pub fn score_candidate(candidate: &FileCandidate, query: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let path = candidate.path.to_lowercase();
    let name = path.rsplit('/').next().unwrap_or(path.as_str());
    let needle = query.to_lowercase();
    let directory_bonus = if candidate.kind == FileKind::Directory { 25 } else { 0 };
    if name == needle {
        return Some(1000 + directory_bonus);
    }
    if name.starts_with(&needle) {
        return Some(900 + directory_bonus);
    }
    if name.contains(&needle) {
        return Some(700 + directory_bonus);
    }
    if path.contains(&needle) {
        return Some(500 + directory_bonus);
    }
    subsequence_score(&path, &needle).map(|score| 300 + score + directory_bonus)
}

/// 裸查询的隐藏规则：任一路径段以 . 开头则隐藏，除非 query 以 . 开头或含 `/.`。
pub fn visible_for_global_query(path: &str, query: &str) -> bool {
    if query.starts_with('.') || query.contains("/.") {
        return true;
    }
    !path.split('/').any(|segment| segment.starts_with('.'))
}

/// 打分排序：分数降序 → 目录优先 → 非空 query 路径短优先 → 码点；最多 limit 条。
pub fn rank_candidates(candidates: &[FileCandidate], query: &str, limit: usize) -> Vec<FileCandidate> {
    let mut ranked: Vec<(i32, &FileCandidate)> = candidates
        .iter()
        .filter_map(|candidate| score_candidate(candidate, query).map(|score| (score, candidate)))
        .collect();
    ranked.sort_by(|(left_score, left), (right_score, right)| {
        right_score
            .cmp(left_score)
            .then_with(|| {
                let left_kind = if left.kind == FileKind::Directory { 0 } else { 1 };
                let right_kind = if right.kind == FileKind::Directory { 0 } else { 1 };
                left_kind.cmp(&right_kind)
            })
            .then_with(|| {
                if query.is_empty() {
                    std::cmp::Ordering::Equal
                } else {
                    path_utf16_len(&left.path).cmp(&path_utf16_len(&right.path))
                }
            })
            .then_with(|| left.path.cmp(&right.path))
    });
    ranked.into_iter().take(limit).map(|(_, candidate)| candidate.clone()).collect()
}

fn invalid_mention_path(path: &str) -> bool {
    path.chars().any(|ch| ch == '"' || matches!(ch as u32, 0x00..=0x1f | 0x7f..=0x9f))
}

/// DSH 同款 mention 格式化：目录加尾 /；含空白或 preserve_quote 加引号；
/// 目录保持开放引号用于下钻；控制字符/双引号路径返回 None。
pub fn format_file_mention(path: &str, kind: FileKind, preserve_quote: bool) -> Option<String> {
    let path = match kind {
        FileKind::Directory => {
            if path.ends_with('/') {
                path.to_owned()
            } else {
                format!("{path}/")
            }
        }
        FileKind::File => path.to_owned(),
    };
    if invalid_mention_path(&path) {
        return None;
    }
    let quoted = preserve_quote || path.chars().any(char::is_whitespace);
    if !quoted {
        return Some(format!("@{path}"));
    }
    match kind {
        FileKind::Directory => Some(format!("@\"{path}")),
        FileKind::File => Some(format!("@\"{path}\"")),
    }
}

/// 把相对候选路径按会话 cwd 转为绝对路径（`/` 分隔）；无 cwd 时保留相对路径。
pub fn absolute_mention_path(cwd: Option<&Path>, relative: &str) -> String {
    let normalized_relative = relative.replace('\\', "/");
    let joined = match cwd {
        Some(cwd) if !normalized_relative.starts_with('/') && !has_windows_drive(&normalized_relative) => {
            cwd.join(&normalized_relative)
        }
        _ => std::path::PathBuf::from(&normalized_relative),
    };
    let rendered = joined.to_string_lossy().replace('\\', "/");
    rendered.strip_prefix("//?/").unwrap_or(&rendered).to_owned()
}

fn has_windows_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// 一次文本替换编辑结果（字节偏移）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionEdit {
    /// 替换后的完整草稿。
    pub text: String,
    /// 新光标字节偏移。
    pub caret: usize,
    /// 实际插入的 mention 文本（含可能补的空格）。
    pub replacement: String,
}

fn replace_span(draft: &str, span_start: usize, caret: usize, replacement: String) -> Option<MentionEdit> {
    if span_start > caret || caret > draft.len() {
        return None;
    }
    if !draft.is_char_boundary(span_start) || !draft.is_char_boundary(caret) {
        return None;
    }
    let new_caret = span_start + replacement.len();
    let mut text = String::with_capacity(draft.len() - (caret - span_start) + replacement.len());
    text.push_str(&draft[..span_start]);
    text.push_str(&replacement);
    text.push_str(&draft[caret..]);
    Some(MentionEdit { text, caret: new_caret, replacement })
}

/// 确定选择：把相对路径按 cwd 转绝对路径并格式化，替换 token；若后一字符不是空白则补一个空格。
pub fn apply_mention_selection(
    draft: &str,
    span_start: usize,
    caret: usize,
    cwd: Option<&Path>,
    candidate: &FileCandidate,
    preserve_quote: bool,
) -> Option<MentionEdit> {
    let absolute = absolute_mention_path(cwd, &candidate.path);
    let mut mention = format_file_mention(&absolute, candidate.kind, preserve_quote)?;
    // 最终选择目录时闭合开放引号；开放引号仅用于 Tab 下钻。
    if candidate.kind == FileKind::Directory && mention.starts_with("@\"") && !mention.ends_with('"') {
        mention.push('"');
    }
    let following = draft.get(caret..).and_then(|rest| rest.chars().next());
    if following.is_some_and(|ch| !ch.is_whitespace()) {
        mention.push(' ');
    }
    replace_span(draft, span_start, caret, mention)
}

/// Tab 目录下钻：替换为相对目录的开放引号 mention（保留/按需引号），不补空格并保持菜单可继续。
pub fn apply_directory_drill(
    draft: &str,
    span_start: usize,
    caret: usize,
    candidate: &FileCandidate,
    preserve_quote: bool,
) -> Option<MentionEdit> {
    if candidate.kind != FileKind::Directory {
        return None;
    }
    let mention = format_file_mention(&candidate.path, FileKind::Directory, preserve_quote)?;
    replace_span(draft, span_start, caret, mention)
}

/// 把外部拖入的绝对路径格式化成可直接插入的 mention（目录闭合引号）。
///
/// 路径统一为 `/` 分隔并去掉 Windows `\\?\` 前缀；控制字符或双引号路径返回 `None`。
pub fn format_dropped_path(path: &str, kind: FileKind) -> Option<String> {
    let rendered = path.replace('\\', "/");
    let rendered = rendered.strip_prefix("//?/").unwrap_or(&rendered);
    let mut mention = format_file_mention(rendered, kind, false)?;
    if kind == FileKind::Directory && mention.starts_with("@\"") && !mention.ends_with('"') {
        mention.push('"');
    }
    Some(mention)
}

/// 在光标处插入一组 mention（用于拖放文件）：去重、保持顺序；
/// 与前/后文紧贴时补空格，避免形成 `foo@"bar"` 这类无效 token。
pub fn insert_mentions(draft: &str, caret: usize, mentions: &[String]) -> Option<MentionEdit> {
    let caret = caret.min(draft.len());
    if !draft.is_char_boundary(caret) {
        return None;
    }
    let mut unique: Vec<&str> = Vec::new();
    for mention in mentions {
        let mention = mention.trim();
        if mention.is_empty() {
            continue;
        }
        if unique.iter().any(|existing| existing.eq_ignore_ascii_case(mention)) {
            continue;
        }
        unique.push(mention);
    }
    if unique.is_empty() {
        return None;
    }
    let mut block = String::new();
    if draft[..caret].chars().next_back().is_some_and(|ch| !ch.is_whitespace()) {
        block.push(' ');
    }
    block.push_str(&unique.join(" "));
    if draft[caret..].chars().next().is_some_and(|ch| !ch.is_whitespace()) {
        block.push(' ');
    }
    replace_span(draft, caret, caret, block)
}

/// 菜单 label：目录加尾 /。
pub fn candidate_label(candidate: &FileCandidate) -> String {
    match candidate.kind {
        FileKind::Directory => format!("{}/", candidate.path.rsplit('/').next().unwrap_or(&candidate.path)),
        FileKind::File => candidate.path.rsplit('/').next().unwrap_or(&candidate.path).to_owned(),
    }
}

/// 菜单 description：父目录（根级显示“工作区根”）。
pub fn candidate_description(candidate: &FileCandidate) -> String {
    match candidate.path.rsplit_once('/') {
        Some((parent, _)) if !parent.is_empty() => parent.to_owned(),
        _ => "工作区根".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> FileCandidate {
        FileCandidate { path: path.to_owned(), kind: FileKind::File }
    }

    fn dir(path: &str) -> FileCandidate {
        FileCandidate { path: path.to_owned(), kind: FileKind::Directory }
    }

    #[test]
    fn scoring_matches_dsh_weights() {
        assert_eq!(score_candidate(&file("src/main.rs"), "main.rs"), Some(1000));
        assert_eq!(score_candidate(&dir("src"), "src"), Some(1025));
        assert_eq!(score_candidate(&file("src/main.rs"), "main"), Some(900));
        assert_eq!(score_candidate(&dir("src/mainx"), "main"), Some(925));
        assert_eq!(score_candidate(&file("src/domain.rs"), "main"), Some(700));
        assert_eq!(score_candidate(&dir("src/domain"), "main"), Some(725));
        assert_eq!(score_candidate(&file("src/domain.rs"), "src/dom"), Some(500));
        assert_eq!(score_candidate(&dir("src/domain"), "src/dom"), Some(525));
        assert_eq!(score_candidate(&file("src/main.rs"), "smn"), Some(395));
        assert_eq!(score_candidate(&file("src/main.rs"), "zzz"), None);
        assert_eq!(score_candidate(&file("a/b"), ""), Some(0));
    }

    #[test]
    fn ranking_tiebreaks_directory_shorter_path_then_codepoint_and_limit() {
        let candidates = vec![file("a/x"), dir("b/x"), file("c/x"), dir("a/x"), file("aa/x")];
        let ranked = rank_candidates(&candidates, "x", 20);
        assert_eq!(ranked[0], dir("a/x"));
        assert_eq!(ranked[1], dir("b/x"));
        assert_eq!(ranked[2], file("a/x"));
        assert_eq!(ranked[3], file("c/x"));
        assert_eq!(ranked[4], file("aa/x"));
        let ranked_empty = rank_candidates(&candidates, "", 20);
        assert_eq!(ranked_empty[0], dir("a/x"));
        assert_eq!(ranked_empty[1], dir("b/x"));
        assert_eq!(ranked_empty[2], file("a/x"));
        assert_eq!(rank_candidates(&candidates, "x", 2).len(), 2);
        let many: Vec<FileCandidate> = (0..30).map(|index| file(&format!("item-{index:02}.rs"))).collect();
        assert_eq!(rank_candidates(&many, "item", 20).len(), 20);
    }

    #[test]
    fn hidden_rule_only_allows_dot_paths_for_dot_or_slash_queries() {
        assert!(!visible_for_global_query("src/.hidden/x", "x"));
        assert!(visible_for_global_query("src/.hidden/x", ".hid"));
        assert!(visible_for_global_query("src/.hidden/x", "src/.h"));
        assert!(visible_for_global_query("src/main.rs", "main"));
        assert!(!visible_for_global_query(".env", "env"));
        assert!(is_excluded_directory("node_modules"));
        assert!(is_excluded_directory("TARGET"));
        assert!(!is_excluded_directory("lib"));
    }

    #[test]
    fn format_file_mention_matches_dsh_quoting_and_rejects_illegal_paths() {
        assert_eq!(
            format_file_mention("src/main.rs", FileKind::File, false).as_deref(),
            Some("@src/main.rs")
        );
        assert_eq!(format_file_mention("src", FileKind::Directory, false).as_deref(), Some("@src/"));
        assert_eq!(format_file_mention("my dir", FileKind::File, false).as_deref(), Some("@\"my dir\""));
        assert_eq!(format_file_mention("my dir", FileKind::Directory, false).as_deref(), Some("@\"my dir/"));
        assert_eq!(format_file_mention("plain", FileKind::File, true).as_deref(), Some("@\"plain\""));
        assert_eq!(format_file_mention("bad\"name", FileKind::File, false), None);
        assert_eq!(format_file_mention("bad\nname", FileKind::File, false), None);
        assert_eq!(format_file_mention("bad\u{7f}name", FileKind::File, false), None);
    }

    #[test]
    fn absolute_mention_path_joins_cwd_with_forward_slashes() {
        let cwd = Path::new("/repo");
        assert_eq!(absolute_mention_path(Some(cwd), "src/main.rs"), "/repo/src/main.rs");
        assert_eq!(absolute_mention_path(None, "src/main.rs"), "src/main.rs");
        assert_eq!(absolute_mention_path(Some(cwd), "C:/abs/file.rs"), "C:/abs/file.rs");
    }

    #[test]
    fn selection_replaces_token_with_absolute_mention_and_space_when_needed() {
        let cwd = Path::new("/repo");
        let edit = apply_mention_selection("@sr rest", 0, 3, Some(cwd), &file("src/main.rs"), false).unwrap();
        assert_eq!(edit.text, "@/repo/src/main.rs rest");
        assert_eq!(edit.caret, "@/repo/src/main.rs".len());
        let edit = apply_mention_selection("@sX", 0, 2, Some(cwd), &file("src/main.rs"), false).unwrap();
        assert_eq!(edit.text, "@/repo/src/main.rs X");
        assert_eq!(edit.caret, "@/repo/src/main.rs ".len());
        let quoted = apply_mention_selection("@\"my", 0, 4, Some(cwd), &dir("my dir"), true).unwrap();
        assert_eq!(quoted.text, "@\"/repo/my dir/\"");
        assert_eq!(quoted.caret, quoted.text.len());
    }

    #[test]
    fn directory_drill_keeps_open_quote_without_trailing_space() {
        let edit = apply_directory_drill("@sr", 0, 3, &dir("src"), false).unwrap();
        assert_eq!(edit.text, "@src/");
        assert_eq!(edit.caret, 5);
        let quoted = apply_directory_drill("@\"my", 0, 4, &dir("my dir"), true).unwrap();
        assert_eq!(quoted.text, "@\"my dir/");
        assert_eq!(quoted.caret, quoted.text.len());
        assert!(apply_directory_drill("@f", 0, 2, &file("f"), false).is_none());
    }

    #[test]
    fn candidate_labels_and_descriptions_are_display_ready() {
        assert_eq!(candidate_label(&dir("src/ui")), "ui/");
        assert_eq!(candidate_label(&file("src/ui/view.rs")), "view.rs");
        assert_eq!(candidate_description(&file("src/ui/view.rs")), "src/ui");
        assert_eq!(candidate_description(&file("main.rs")), "工作区根");
    }

    #[test]
    fn dropped_paths_format_absolute_mentions_and_close_directory_quotes() {
        assert_eq!(
            format_dropped_path(r"\\?\D:\repo\src\main.rs", FileKind::File).as_deref(),
            Some("@D:/repo/src/main.rs")
        );
        assert_eq!(
            format_dropped_path(r"D:\my dir\sub", FileKind::Directory).as_deref(),
            Some("@\"D:/my dir/sub/\"")
        );
        assert_eq!(format_dropped_path("bad\"name", FileKind::File), None);
    }

    #[test]
    fn insert_mentions_dedupes_pads_and_keeps_caret_after_block() {
        let mentions = vec![
            "@\"/repo/my file.txt\"".to_owned(),
            "@src/main.rs".to_owned(),
            "@\"/repo/my file.txt\"".to_owned(),
        ];
        let edit = insert_mentions("请看", "请看".len(), &mentions).unwrap();
        assert_eq!(edit.text, "请看 @\"/repo/my file.txt\" @src/main.rs");
        assert_eq!(edit.caret, edit.text.len());

        let edit = insert_mentions("ab", 1, &mentions[..1]).unwrap();
        assert_eq!(edit.text, "a @\"/repo/my file.txt\" b");
        assert_eq!(edit.caret, "a @\"/repo/my file.txt\" ".len());

        let edit = insert_mentions("", 0, &mentions[1..2]).unwrap();
        assert_eq!(edit.text, "@src/main.rs");
        assert!(insert_mentions("abc", 1, &[]).is_none());
        let multibyte = "中文";
        let edit = insert_mentions(multibyte, multibyte.len(), &mentions[1..2]).unwrap();
        assert_eq!(edit.text, "中文 @src/main.rs");
    }
}
