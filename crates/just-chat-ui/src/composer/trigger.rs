//! Composer 触发检测纯函数：@ 文件引用与 / 命令，词边界与 DSH 对齐。
//!
//! 所有 span/caret 均为 UTF-8 字节偏移（TextInput 内部坐标），调用方负责与 UTF-16 互转。

use crate::composer::slash::parse_slash_command;

/// 触发档位：plain 两者可用；claimed 前导命令后只留 @；frozen 提交中全关。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerTier {
    /// @ 与 / 都可触发。
    Plain,
    /// 前导 / 命令已认领后只保留 @。
    Claimed,
    /// 提交中全部关闭。
    Frozen,
}

/// 触发字符。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriggerChar {
    /// 文件引用 @。
    At,
    /// 斜杠命令 /。
    Slash,
}

impl TriggerChar {
    /// 触发字符本体。
    pub const fn as_char(self) -> char {
        match self {
            Self::At => '@',
            Self::Slash => '/',
        }
    }
}

/// 触发位置：草稿首个非空白处为 leading，否则 inline。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerPosition {
    /// 整段草稿开头（首个非空白）。
    Leading,
    /// 文本中间。
    Inline,
}

/// 一次有效触发命中。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerHit {
    /// @ 或 /。
    pub trigger: TriggerChar,
    /// 触发字符之后到光标的 query（不含 @/"）。
    pub query: String,
    /// 是否为 @"..." 引号形式。
    pub quoted: bool,
    /// leading / inline。
    pub position: TriggerPosition,
    /// 触发字符在草稿中的字节起点。
    pub span_start: usize,
    /// 光标字节位置（span 结束，开区间）。
    pub span_end: usize,
}

fn clamp_caret(draft: &str, caret: usize) -> usize {
    let mut caret = caret.min(draft.len());
    while caret > 0 && !draft.is_char_boundary(caret) {
        caret -= 1;
    }
    caret
}

fn first_non_whitespace(draft: &str) -> Option<usize> {
    draft.char_indices().find(|(_, ch)| !ch.is_whitespace()).map(|(index, _)| index)
}

fn is_word_char(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}

/// `@` 的边界判定：只拦截 ASCII 邮箱/标识符场景（`a@b.com`、`foo_@bar`）。
///
/// 中文等非 ASCII 字符后直接输入 `@`（如“帮我@src/main.rs”）应触发文件引用，
/// 因此这里与 `/` 的词边界规则分开处理。
fn at_boundary_ok(draft: &str, index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let Some(prev) = draft[..index].chars().next_back() else {
        return true;
    };
    !(prev.is_ascii_alphanumeric() || matches!(prev, '_' | '.' | '%' | '+' | '-'))
}

fn boundary_ok(draft: &str, index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let Some(prev) = draft[..index].chars().next_back() else {
        return true;
    };
    if prev.is_whitespace() {
        return true;
    }
    if is_word_char(prev) {
        return false;
    }
    if prev == '/' {
        return false;
    }
    if prev == ':' {
        let before_colon = &draft[..index - prev.len_utf8()];
        if let Some(before) = before_colon.chars().next_back() {
            if !before.is_whitespace() {
                return false;
            }
        }
    }
    true
}

fn detect_at(before: &str) -> Option<(usize, String, bool)> {
    // 引号形式：前缀 (?:^|s)@"([^"]*)$。从最后一个双引号向前找开头。
    if let Some(quote_index) = before.rfind('"') {
        let prefix = &before[..quote_index];
        if let Some(at_char) = prefix.chars().next_back()
            && matches!(at_char, '@' | '＠')
        {
            let at_index = quote_index - at_char.len_utf8();
            if at_boundary_ok(before, at_index) {
                return Some((at_index, before[quote_index + 1..].to_owned(), true));
            }
        }
    }
    // 普通形式：@([^s]*)$；@ 位于开头、空白后或非 ASCII 词字符后，且其后没有空白。
    let mut saw_whitespace = false;
    for (index, ch) in before.char_indices().rev() {
        if ch.is_whitespace() {
            saw_whitespace = true;
            continue;
        }
        if !matches!(ch, '@' | '＠') {
            continue;
        }
        if saw_whitespace {
            // 从后往前已经跨过空白：更早的 @ 也不可能满足其后无空白。
            break;
        }
        if at_boundary_ok(before, index) {
            return Some((index, before[index + ch.len_utf8()..].to_owned(), false));
        }
    }
    None
}

/// 检测光标处的有效触发；Frozen 返回 None。
pub fn detect_trigger(draft: &str, caret: usize, tier: ComposerTier) -> Option<TriggerHit> {
    if tier == ComposerTier::Frozen {
        return None;
    }
    let caret = clamp_caret(draft, caret);
    let before = &draft[..caret];
    let leading = first_non_whitespace(draft);
    if let Some((start, query, quoted)) = detect_at(before) {
        return Some(TriggerHit {
            trigger: TriggerChar::At,
            query,
            quoted,
            position: if leading == Some(start) { TriggerPosition::Leading } else { TriggerPosition::Inline },
            span_start: start,
            span_end: caret,
        });
    }
    if tier == ComposerTier::Claimed {
        return None;
    }
    for (index, ch) in before.char_indices().rev() {
        if ch.is_whitespace() {
            break;
        }
        if ch != '/' {
            continue;
        }
        // `//` 的斜杠不触发：后面紧跟斜杠的起点跳过。
        if before[index + 1..].starts_with('/') {
            continue;
        }
        if !boundary_ok(draft, index) {
            continue;
        }
        return Some(TriggerHit {
            trigger: TriggerChar::Slash,
            query: before[index + 1..].to_owned(),
            quoted: false,
            position: if leading == Some(index) { TriggerPosition::Leading } else { TriggerPosition::Inline },
            span_start: index,
            span_end: caret,
        });
    }
    None
}

/// 根据草稿阶段推导档位：提交中 frozen；前导已知 / 命令且已输入空白后 claimed；否则 plain。
pub fn derive_tier(
    draft: &str,
    caret: usize,
    frozen: bool,
    is_known_command: impl Fn(&str) -> bool,
) -> ComposerTier {
    if frozen {
        return ComposerTier::Frozen;
    }
    let caret = clamp_caret(draft, caret);
    let before = &draft[..caret];
    if let Some(parsed) = parse_slash_command(before) {
        let has_separator = parsed.raw_input.chars().next().is_some_and(char::is_whitespace);
        if has_separator && is_known_command(&parsed.name) {
            return ComposerTier::Claimed;
        }
    }
    ComposerTier::Plain
}

/// UTF-8 字节范围 → UTF-16 范围（TextInput 公开 API 使用 UTF-16）。
pub fn byte_range_to_utf16(text: &str, range: std::ops::Range<usize>) -> std::ops::Range<usize> {
    let start = byte_to_utf16(text, range.start);
    let end = byte_to_utf16(text, range.end);
    start..end
}

/// UTF-8 字节偏移 → UTF-16 偏移（越界/非边界按前一个字符边界处理）。
pub fn byte_to_utf16(text: &str, byte: usize) -> usize {
    let mut byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    text[..byte].encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_hit(draft: &str, caret: usize) -> Option<TriggerHit> {
        detect_trigger(draft, caret, ComposerTier::Plain)
    }

    #[test]
    fn at_triggers_after_cjk_and_stops_at_space() {
        let hit = at_hit("@src/main", 9).unwrap();
        assert_eq!(hit.trigger, TriggerChar::At);
        assert_eq!(hit.query, "src/main");
        assert_eq!(hit.span_start, 0);
        assert_eq!(hit.position, TriggerPosition::Leading);
        assert!(at_hit("please @src", 11).is_some());
        let chinese = "你好@文件";
        let hit = at_hit(chinese, chinese.len()).unwrap();
        assert_eq!(hit.query, "文件");
        assert_eq!(hit.span_start, "你好".len());
        assert_eq!(hit.position, TriggerPosition::Inline);
        let no_space = "帮我@src/main.rs";
        let hit = at_hit(no_space, no_space.len()).unwrap();
        assert_eq!(hit.query, "src/main.rs");
        assert_eq!(hit.span_start, "帮我".len());
        assert!(at_hit("mail@example.com", 16).is_none(), "邮箱不触发");
        assert!(at_hit("foo_@bar", 8).is_none(), "标识符后不触发");
        assert!(at_hit("a.b@c", 5).is_none(), "带点邮箱局部不触发");
        assert!(at_hit("@foo bar", 8).is_none(), "普通形式遇空白结束");
        assert!(at_hit("@foo bar @baz", 13).is_some());
        let fullwidth = "看＠src";
        let hit = at_hit(fullwidth, fullwidth.len()).unwrap();
        assert_eq!(hit.query, "src");
        assert_eq!(hit.span_start, "看".len());
        assert_eq!(&fullwidth[hit.span_start..hit.span_start + '＠'.len_utf8()], "＠");
        let inline = at_hit("请查看 @src", "请查看 @src".len()).unwrap();
        assert_eq!(inline.position, TriggerPosition::Inline);
    }

    #[test]
    fn at_quoted_form_allows_spaces_until_closing_quote() {
        let draft = "@\"my folder/sub file";
        let hit = at_hit(draft, draft.len()).unwrap();
        assert!(hit.quoted);
        assert_eq!(hit.query, "my folder/sub file");
        assert_eq!(hit.span_start, 0);
        let closed = "@\"my folder\"";
        assert!(at_hit(closed, closed.len()).is_none());
        let inline = "see @\"a b";
        let hit = at_hit(inline, inline.len()).unwrap();
        assert!(hit.quoted);
        assert_eq!(hit.query, "a b");
        assert_eq!(hit.position, TriggerPosition::Inline);
        let inline_quoted = "看@\"a b";
        let hit = at_hit(inline_quoted, inline_quoted.len()).unwrap();
        assert!(hit.quoted);
        assert_eq!(hit.query, "a b");
        assert_eq!(hit.span_start, "看".len());
    }

    #[test]
    fn slash_word_boundaries_match_dsh() {
        let slash = |draft: &str| detect_trigger(draft, draft.len(), ComposerTier::Plain);
        let hit = slash("/compact").unwrap();
        assert_eq!(hit.trigger, TriggerChar::Slash);
        assert_eq!(hit.query, "compact");
        assert_eq!(hit.position, TriggerPosition::Leading);
        assert!(slash("hello /model").is_some());
        assert!(slash("hello/model").is_none(), "字母数字后不触发");
        assert!(slash("中文/命令").is_none(), "中文后不触发");
        assert!(slash("foo_/bar").is_none(), "下划线后不触发");
        assert!(slash("//").is_none(), "第二个斜杠不触发");
        assert!(slash("https:/example").is_none(), "URL scheme 后不触发");
        assert!(slash("scheme:/x").is_none());
        assert!(slash("see (/model").is_some(), "标点后触发");
        assert!(slash(":/model").is_some(), "冒号在开头时允许");
        assert!(slash("/a/b").is_some(), "向前扫描跨过无效斜杠直到 token 开头");
    }

    #[test]
    fn tiers_claimed_and_frozen_disable_expected_triggers() {
        let draft = "/compact @src";
        assert!(detect_trigger(draft, draft.len(), ComposerTier::Claimed).is_some());
        let at = detect_trigger(draft, draft.len(), ComposerTier::Claimed).unwrap();
        assert_eq!(at.trigger, TriggerChar::At);
        let slash_draft = "/comp";
        assert!(detect_trigger(slash_draft, slash_draft.len(), ComposerTier::Claimed).is_none());
        assert!(detect_trigger("@src", 4, ComposerTier::Frozen).is_none());
        assert_eq!(
            derive_tier("/compact 保留要点", "/compact 保留要点".len(), false, |name| name
                == "compact"),
            ComposerTier::Claimed
        );
        assert_eq!(
            derive_tier("/compact", "/compact".len(), false, |name| name == "compact"),
            ComposerTier::Plain
        );
        assert_eq!(
            derive_tier("/unknown foo", "/unknown foo".len(), false, |name| name == "compact"),
            ComposerTier::Plain
        );
        assert_eq!(derive_tier("@src", 4, true, |_| true), ComposerTier::Frozen);
    }

    #[test]
    fn utf16_helpers_handle_chinese_and_emoji_boundaries() {
        let text = "a中😀b";
        assert_eq!(byte_to_utf16(text, 0), 0);
        assert_eq!(byte_to_utf16(text, 1), 1);
        assert_eq!(byte_to_utf16(text, 4), 2);
        assert_eq!(byte_to_utf16(text, 8), 4);
        assert_eq!(byte_to_utf16(text, text.len()), 5);
        assert_eq!(byte_range_to_utf16(text, 1..8), 1..4);
        // 越界与非字符边界均安全收敛。
        assert_eq!(byte_to_utf16(text, 999), 5);
        assert_eq!(byte_to_utf16(text, 2), 1);
    }
}
