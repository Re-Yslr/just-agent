//! Composer / 菜单的 pi prompt 模板扫描（真实文件；项目模板需工作区已信任）。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use just_chat_ui::composer::ComposerTemplate;

/// 用户提示词模板目录（PI_CODING_AGENT_DIR 优先，否则 ~/.pi/agent/prompts）。
pub fn user_prompt_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("PI_CODING_AGENT_DIR") {
        return Some(PathBuf::from(dir).join("prompts"));
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    Some(PathBuf::from(home).join(".pi").join("agent").join("prompts"))
}

/// 项目提示词模板目录；工作区未信任时返回 None。
pub fn project_prompt_dir(workspace_root: Option<&Path>, trusted: bool) -> Option<PathBuf> {
    if !trusted {
        return None;
    }
    workspace_root.map(|root| root.join(".pi").join("prompts"))
}

fn strip_quotes(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 {
        let first = value.chars().next();
        let last = value.chars().next_back();
        if matches!((first, last), (Some('"'), Some('"')) | (Some('\''), Some('\''))) {
            return value[1..value.len() - 1].to_owned();
        }
    }
    value.to_owned()
}

/// 解析一个模板 Markdown：frontmatter description/argument-hint；缺 description 用正文首个非空行。
pub fn parse_prompt_template_file(path: &Path) -> Option<ComposerTemplate> {
    let name = path.file_stem()?.to_str()?.trim().to_owned();
    if name.is_empty() {
        return None;
    }
    let content = fs::read_to_string(path).ok()?;
    let normalized = content.replace("\r\n", "\n");
    let mut description: Option<String> = None;
    let mut argument_hint: Option<String> = None;
    let mut body = normalized.as_str();
    if let Some(rest) = normalized.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---") {
            let frontmatter = &rest[..end];
            body = rest[end + 4..].trim_start_matches('\n');
            for line in frontmatter.lines() {
                let Some((key, value)) = line.split_once(':') else {
                    continue;
                };
                match key.trim() {
                    "description" => {
                        let value = strip_quotes(value);
                        if !value.is_empty() {
                            description = Some(value);
                        }
                    }
                    "argument-hint" => {
                        let value = strip_quotes(value);
                        if !value.is_empty() {
                            argument_hint = Some(value);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let description = description.unwrap_or_else(|| {
        body.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("").to_owned()
    });
    Some(ComposerTemplate { name, description, argument_hint })
}

/// 扫描目录下直接 .md 子项（不递归），按名称排序。
pub fn scan_prompt_dir(dir: &Path) -> Vec<ComposerTemplate> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut templates = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() || file_type.is_symlink() {
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        if let Some(template) = parse_prompt_template_file(&path) {
            templates.push(template);
        }
    }
    templates.sort_by(|left, right| left.name.cmp(&right.name));
    templates
}

/// 合并用户模板与（受信任的）项目模板；同名项目覆盖用户。
pub fn load_templates(workspace_root: Option<&Path>, workspace_trusted: bool) -> Vec<ComposerTemplate> {
    let mut merged: BTreeMap<String, ComposerTemplate> = BTreeMap::new();
    if let Some(dir) = user_prompt_dir() {
        for template in scan_prompt_dir(&dir) {
            merged.insert(template.name.clone(), template);
        }
    }
    if let Some(dir) = project_prompt_dir(workspace_root, workspace_trusted) {
        for template in scan_prompt_dir(&dir) {
            merged.insert(template.name.clone(), template);
        }
    }
    merged.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_and_falls_back_to_first_body_line() {
        let dir = tempfile::tempdir().unwrap();
        let review = dir.path().join("review.md");
        fs::write(&review, "---\ndescription: \"审查改动\"\nargument-hint: [focus]\n---\n正文").unwrap();
        let parsed = parse_prompt_template_file(&review).unwrap();
        assert_eq!(parsed.name, "review");
        assert_eq!(parsed.description, "审查改动");
        assert_eq!(parsed.argument_hint.as_deref(), Some("[focus]"));
        let plain = dir.path().join("plain.md");
        fs::write(&plain, "\n\n第一行说明\n第二行").unwrap();
        let parsed = parse_prompt_template_file(&plain).unwrap();
        assert_eq!(parsed.description, "第一行说明");
        assert_eq!(parsed.argument_hint, None);
    }

    #[test]
    fn scan_only_takes_direct_markdown_files_sorted() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("zeta.md"), "---\ndescription: Z\n---").unwrap();
        fs::write(dir.path().join("alpha.md"), "Alpha").unwrap();
        fs::write(dir.path().join("notes.txt"), "ignore").unwrap();
        fs::create_dir_all(dir.path().join("nested")).unwrap();
        fs::write(dir.path().join("nested").join("inner.md"), "ignore").unwrap();
        let templates = scan_prompt_dir(dir.path());
        assert_eq!(templates.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["alpha", "zeta"]);
        assert_eq!(templates[1].description, "Z");
    }

    #[test]
    fn project_templates_require_trust() {
        let dir = tempfile::tempdir().unwrap();
        let prompts = dir.path().join(".pi").join("prompts");
        fs::create_dir_all(&prompts).unwrap();
        fs::write(prompts.join("project-only.md"), "Project").unwrap();
        assert!(project_prompt_dir(Some(dir.path()), false).is_none());
        assert!(project_prompt_dir(Some(dir.path()), true).is_some());
        let scanned = scan_prompt_dir(&prompts);
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].name, "project-only");
    }
}
