//! 无外部依赖的 SKILL.md frontmatter 解析器。
//!
//! 只解析 Agent Skills 规范里 Just Agent 需要的子集：`name`、`description`、可选的
//! `version` / `license` / `disable-model-invocation` / `user-invocable` 与 `metadata` 键值；
//! 支持单行引号标量与 `|` / `>` 块标量。`metadata` 中的嵌套对象、列表与非字符串标量会被
//! 容错跳过，不让整个技能失效。

use std::collections::BTreeMap;

/// Agent Skills 规范允许的最长 name。
pub(crate) const MAX_SKILL_NAME_CHARS: usize = 64;
/// Agent Skills 规范允许的最长 description。
pub(crate) const MAX_SKILL_DESCRIPTION_CHARS: usize = 1024;

/// 解析后的技能文档元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkillDocument {
    pub name: String,
    pub description: String,
    pub version: Option<String>,
    pub license: Option<String>,
    pub metadata: BTreeMap<String, String>,
    /// `disable-model-invocation: true` 时为 false（隐藏于模型自动选择，仍可显式调用）。
    pub model_invocable: bool,
    /// `user-invocable: false` 时为 false（默认 true）。
    pub user_invocable: bool,
}

/// frontmatter / 字段校验失败的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SkillParseError {
    MissingFrontmatter,
    UnterminatedFrontmatter,
    MissingName,
    InvalidName(String),
    MissingDescription,
    DescriptionTooLong(usize),
    InvalidFrontmatter(String),
}

impl SkillParseError {
    /// 面向用户的中文说明。
    pub(crate) fn message_zh(&self) -> String {
        match self {
            Self::MissingFrontmatter => "缺少 SKILL.md frontmatter（文件必须以 --- 开头）".to_string(),
            Self::UnterminatedFrontmatter => "frontmatter 没有结束标记 ---".to_string(),
            Self::MissingName => "缺少 name 字段".to_string(),
            Self::InvalidName(detail) => format!("name 字段无效：{detail}"),
            Self::MissingDescription => "缺少 description 字段（技能描述不能为空）".to_string(),
            Self::DescriptionTooLong(len) => {
                format!("description 超过 {MAX_SKILL_DESCRIPTION_CHARS} 个字符（实际 {len}）")
            }
            Self::InvalidFrontmatter(detail) => format!("frontmatter 格式错误：{detail}"),
        }
    }
}

/// 校验技能名：小写字母、数字、连字符；1..=64 字符；不能以连字符开头/结尾或连续出现。
pub(crate) fn validate_skill_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("不能为空".to_string());
    }
    let chars: Vec<char> = name.chars().collect();
    if chars.len() > MAX_SKILL_NAME_CHARS {
        return Err(format!("最长 {MAX_SKILL_NAME_CHARS} 个字符（实际 {}）", chars.len()));
    }
    if chars.first() == Some(&'-') || chars.last() == Some(&'-') {
        return Err("不能以连字符开头或结尾".to_string());
    }
    let mut previous_hyphen = false;
    for ch in chars {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            previous_hyphen = false;
        } else if ch == '-' {
            if previous_hyphen {
                return Err("不能包含连续的连字符 --".to_string());
            }
            previous_hyphen = true;
        } else {
            return Err(format!("只能包含小写字母、数字和连字符，发现 {ch:?}"));
        }
    }
    Ok(())
}

fn split_key_value(line: &str) -> Result<(&str, &str), SkillParseError> {
    let Some(colon) = line.find(':') else {
        return Err(SkillParseError::InvalidFrontmatter(format!("缺少冒号的字段行：{line}")));
    };
    let key = line[..colon].trim();
    if key.is_empty() || key.chars().any(char::is_whitespace) {
        return Err(SkillParseError::InvalidFrontmatter(format!("字段名无效：{line}")));
    }
    Ok((key, line[colon + 1..].trim_start()))
}

fn parse_quoted(value: &str) -> Result<String, SkillParseError> {
    let chars: Vec<char> = value.chars().collect();
    let quote = chars[0];
    if chars.len() < 2 || chars[chars.len() - 1] != quote {
        return Err(SkillParseError::InvalidFrontmatter(format!("引号没有闭合：{value}")));
    }
    let inner: String = chars[1..chars.len() - 1].iter().collect();
    if quote == '\'' {
        return Ok(inner.replace("''", "'"));
    }
    let mut out = String::with_capacity(inner.len());
    let mut escaped = false;
    for ch in inner.chars() {
        if escaped {
            match ch {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else {
            out.push(ch);
        }
    }
    if escaped {
        out.push('\\');
    }
    Ok(out)
}

fn parse_scalar_value(value: &str, lines: &[&str], index: &mut usize) -> Result<String, SkillParseError> {
    let trimmed = value.trim();
    let block_style = trimmed.chars().next().filter(|ch| matches!(ch, '|' | '>'));
    if let Some(style) = block_style {
        let rest: String = trimmed.chars().skip(1).collect();
        let rest = rest.split('#').next().unwrap_or("").trim();
        if !rest.chars().all(|ch| matches!(ch, '-' | '+')) || rest.len() > 1 {
            return Err(SkillParseError::InvalidFrontmatter(format!("不支持的块标量写法：{trimmed}")));
        }
        let chomp = rest.chars().next();
        let mut block: Vec<String> = Vec::new();
        let mut indent: Option<usize> = None;
        while *index < lines.len() {
            let line = lines[*index];
            if line.trim().is_empty() {
                block.push(String::new());
                *index += 1;
                continue;
            }
            let leading = line.chars().take_while(|ch| *ch == ' ' || *ch == '\t').count();
            if leading == 0 {
                break;
            }
            let base = *indent.get_or_insert(leading);
            if leading < base {
                break;
            }
            let content: String = line.chars().skip(base).collect();
            block.push(content.trim_end().to_string());
            *index += 1;
        }
        while block.last().is_some_and(|line| line.is_empty()) {
            block.pop();
        }
        let mut text = if style == '|' {
            block.join("\n")
        } else {
            let mut folded = String::new();
            for (i, line) in block.iter().enumerate() {
                if i > 0 {
                    if line.is_empty() || block[i - 1].is_empty() {
                        folded.push('\n');
                    } else {
                        folded.push(' ');
                    }
                }
                folded.push_str(line);
            }
            folded
        };
        if chomp == Some('+') && !text.is_empty() {
            text.push('\n');
        }
        return Ok(text);
    }
    if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        return parse_quoted(trimmed);
    }
    let plain = trimmed.split(" #").next().unwrap_or(trimmed).trim();
    Ok(plain.to_string())
}

/// 解析 SKILL.md 文本；失败时返回中文可读原因。
pub(crate) fn parse_skill_markdown(text: &str) -> Result<SkillDocument, SkillParseError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let raw_lines: Vec<&str> = text.lines().collect();
    let Some(first) = raw_lines.first() else {
        return Err(SkillParseError::MissingFrontmatter);
    };
    if first.trim() != "---" {
        return Err(SkillParseError::MissingFrontmatter);
    }
    let Some(close) = raw_lines.iter().enumerate().skip(1).find_map(|(i, line)| {
        let marker = line.trim();
        (marker == "---" || marker == "...").then_some(i)
    }) else {
        return Err(SkillParseError::UnterminatedFrontmatter);
    };
    let fm_lines = &raw_lines[1..close];
    let mut scalars: BTreeMap<String, String> = BTreeMap::new();
    let mut metadata: BTreeMap<String, String> = BTreeMap::new();
    let mut index = 0;
    while index < fm_lines.len() {
        let line = fm_lines[index];
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            index += 1;
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            return Err(SkillParseError::InvalidFrontmatter(format!("意外的缩进行：{}", line.trim())));
        }
        let (key, value) = split_key_value(line)?;
        index += 1;
        if key == "metadata" {
            // metadata 仅用于附加信息：任何嵌套对象、列表、非字符串标量或坏行都只跳过，
            // 不影响技能其他字段的解析。
            let block_base = index;
            let mut first_indent: Option<usize> = None;
            while index < fm_lines.len() {
                let nested = fm_lines[index];
                if nested.trim().is_empty() {
                    index += 1;
                    continue;
                }
                if !(nested.starts_with(' ') || nested.starts_with('\t')) {
                    break;
                }
                let indent = nested.chars().take_while(|ch| *ch == ' ' || *ch == '\t').count();
                let base = *first_indent.get_or_insert(indent);
                let nested_trimmed = nested.trim();
                if indent > base
                    || nested_trimmed == "-"
                    || nested_trimmed.starts_with("- ")
                    || nested_trimmed.starts_with('#')
                {
                    index += 1;
                    continue;
                }
                let Ok((nested_key, nested_value)) = split_key_value(nested_trimmed) else {
                    index += 1;
                    continue;
                };
                index += 1;
                if nested_value.trim().is_empty() {
                    // 嵌套对象/列表：跳过其缩进块。
                    while index < fm_lines.len() {
                        let child = fm_lines[index];
                        if child.trim().is_empty() {
                            index += 1;
                            continue;
                        }
                        let child_indent = child.chars().take_while(|ch| *ch == ' ' || *ch == '\t').count();
                        if child_indent <= base {
                            break;
                        }
                        index += 1;
                    }
                    continue;
                }
                let saved = index;
                match parse_scalar_value(nested_value, fm_lines, &mut index) {
                    Ok(parsed) => {
                        metadata.insert(nested_key.to_string(), parsed.trim().to_string());
                    }
                    Err(_) => {
                        // 非字符串标量（布尔/数字/行内列表）或坏引号：跳过该条。
                        index = saved.max(index);
                        while index < fm_lines.len() {
                            let child = fm_lines[index];
                            if child.trim().is_empty() {
                                index += 1;
                                continue;
                            }
                            let child_indent =
                                child.chars().take_while(|ch| *ch == ' ' || *ch == '\t').count();
                            if child_indent <= base {
                                break;
                            }
                            index += 1;
                        }
                    }
                }
            }
            let _ = block_base;
            continue;
        }
        let known = matches!(
            key,
            "name" | "description" | "version" | "license" | "disable-model-invocation" | "user-invocable"
        );
        if known || value.trim().starts_with('|') || value.trim().starts_with('>') {
            let parsed = parse_scalar_value(value, fm_lines, &mut index)?;
            if known {
                scalars.insert(key.to_string(), parsed);
            }
        } else if value.trim().is_empty() {
            while index < fm_lines.len() {
                let nested = fm_lines[index];
                if !(nested.starts_with(' ') || nested.starts_with('\t') || nested.trim().is_empty()) {
                    break;
                }
                index += 1;
            }
        }
    }
    let name = scalars.get("name").map(|v| v.trim().to_string()).unwrap_or_default();
    if name.is_empty() {
        return Err(SkillParseError::MissingName);
    }
    validate_skill_name(&name).map_err(SkillParseError::InvalidName)?;
    let description = scalars.get("description").map(|v| v.trim().to_string()).unwrap_or_default();
    if description.is_empty() {
        return Err(SkillParseError::MissingDescription);
    }
    let description_len = description.chars().count();
    if description_len > MAX_SKILL_DESCRIPTION_CHARS {
        return Err(SkillParseError::DescriptionTooLong(description_len));
    }
    let clean = |key: &str| scalars.get(key).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let bool_flag = |key: &str| -> Option<bool> {
        let raw = scalars.get(key)?.trim().to_ascii_lowercase();
        match raw.as_str() {
            "true" | "yes" | "on" | "1" => Some(true),
            "false" | "no" | "off" | "0" => Some(false),
            _ => None,
        }
    };
    // 只有显式 true 才关闭模型自动调用；user-invocable 只有显式 false 才隐藏用户入口。
    let model_invocable = !bool_flag("disable-model-invocation").unwrap_or(false);
    let user_invocable = bool_flag("user-invocable").unwrap_or(true);
    Ok(SkillDocument {
        name,
        description,
        version: clean("version"),
        license: clean("license"),
        metadata,
        model_invocable,
        user_invocable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_frontmatter_and_quotes() {
        let doc = parse_skill_markdown(
            "---\nname: frontend\ndescription: \"Build accessible UIs.\"\nversion: 1.2.0\n---\n# Body\n",
        )
        .unwrap();
        assert_eq!(doc.name, "frontend");
        assert_eq!(doc.description, "Build accessible UIs.");
        assert_eq!(doc.version.as_deref(), Some("1.2.0"));
    }

    #[test]
    fn parses_block_scalars_and_metadata() {
        let text = "---\nname: pdf-tools\ndescription: >-\n  Extract tables from PDFs.\n  Use when a PDF is attached.\nmetadata:\n  owner: workspace\n  tier: stable\nlicense: MIT\n---\nbody";
        let doc = parse_skill_markdown(text).unwrap();
        assert_eq!(doc.description, "Extract tables from PDFs. Use when a PDF is attached.");
        assert_eq!(doc.metadata.get("owner").map(String::as_str), Some("workspace"));
        assert_eq!(doc.license.as_deref(), Some("MIT"));
    }

    #[test]
    fn ignores_yaml_lists_inside_metadata() {
        let text = "---\nname: ppt-master\ndescription: >\n  Make decks.\nmetadata:\n  version: \"6.7.0\"\n  tier: stable\n  sponsors:\n    - \"SPONSORS.md\"\n    - \"SPONSORS_CN.md\"\n---\nbody";
        let doc = parse_skill_markdown(text).unwrap();
        assert_eq!(doc.description, "Make decks.");
        assert_eq!(doc.metadata.get("version").map(String::as_str), Some("6.7.0"));
        assert_eq!(doc.metadata.get("tier").map(String::as_str), Some("stable"));
    }

    #[test]
    fn rejects_missing_description_and_bad_names() {
        let missing = "---\nname: ok-name\n---\nbody";
        assert_eq!(parse_skill_markdown(missing), Err(SkillParseError::MissingDescription));
        let bad = "---\nname: Bad_Name\ndescription: desc\n---\n";
        assert!(matches!(parse_skill_markdown(bad), Err(SkillParseError::InvalidName(_))));
        let no_fm = "# just markdown";
        assert_eq!(parse_skill_markdown(no_fm), Err(SkillParseError::MissingFrontmatter));
        let unterminated = "---\nname: a\ndescription: b\n";
        assert_eq!(parse_skill_markdown(unterminated), Err(SkillParseError::UnterminatedFrontmatter));
    }

    #[test]
    fn validates_skill_names() {
        assert!(validate_skill_name("pdf-tools").is_ok());
        assert!(validate_skill_name("a1-b2").is_ok());
        for bad in ["", "-a", "a-", "a--b", "A", "a_b", "a b", &"a".repeat(65)] {
            assert!(validate_skill_name(bad).is_err(), "should reject {bad:?}");
        }
    }
}
