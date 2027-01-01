//! Codex matcher 规则：省略/*/空全匹配；仅 [A-Za-z0-9_|]+ 按 | 精确候选；否则非锚定正则。

use regex::Regex;

/// 解析后的 matcher。
#[derive(Debug, Clone)]
pub enum Matcher {
    All,
    Candidates(Vec<String>),
    Regex { pattern: String, regex: Regex },
}

impl PartialEq for Matcher {
    fn eq(&self, other: &Self) -> bool {
        self.canonical() == other.canonical()
    }
}

impl Eq for Matcher {}

impl Matcher {
    /// 解析 matcher 文本。
    pub fn parse(raw: Option<&str>) -> Result<Self, String> {
        let Some(raw) = raw else { return Ok(Self::All) };
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "*" {
            return Ok(Self::All);
        }
        if trimmed.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '|') {
            let mut candidates: Vec<String> = trimmed
                .split('|')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect();
            candidates.sort();
            candidates.dedup();
            if candidates.is_empty() {
                return Ok(Self::All);
            }
            return Ok(Self::Candidates(candidates));
        }
        let regex = Regex::new(trimmed).map_err(|error| error.to_string())?;
        Ok(Self::Regex { pattern: trimmed.to_owned(), regex })
    }

    /// 是否匹配候选文本。全匹配对缺失候选返回 true；其余对缺失候选返回 false。
    pub fn matches(&self, candidate: Option<&str>) -> bool {
        match self {
            Self::All => true,
            Self::Candidates(candidates) => {
                candidate.is_some_and(|value| candidates.iter().any(|item| item == value))
            }
            Self::Regex { regex, .. } => candidate.is_some_and(|value| regex.is_match(value)),
        }
    }

    /// 身份哈希使用的规范化 matcher。
    pub fn canonical(&self) -> String {
        match self {
            Self::All => "*".to_owned(),
            Self::Candidates(candidates) => candidates.join("|"),
            Self::Regex { pattern, .. } => pattern.clone(),
        }
    }
}
