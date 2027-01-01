//! GFM-oriented Markdown parser.
//!
//! The parser is a small, dependency-free line scanner for blocks plus a recursive
//! inline scanner. It is deliberately forgiving: it never panics on partial or
//! malformed input, it never loses visible text, and raw HTML is kept as literal
//! text instead of being interpreted. Unclosed code fences are closed at the end
//! of the input so streaming a response never makes the view jump or fail.

use crate::ast::{Alignment, Block, Inline, ListItem, MarkdownDocument, TaskItem};

/// Parse Markdown source into a [`MarkdownDocument`].
///
/// Accepts `\n`, `\r\n` and lone `\r` line endings. Total over all input: the
/// function always returns a document and never panics.
///
/// ```
/// use just_markdown::{Block, Inline, parse};
/// let doc = parse("- [x] 完成\n- [ ] 待办");
/// match &doc.blocks[0] {
///     Block::TaskList { items } => {
///         assert!(items[0].checked);
///         assert!(!items[1].checked);
///         assert_eq!(items[0].blocks.len(), 1);
///     }
///     other => panic!("unexpected {other:?}"),
/// }
/// assert!(matches!(parse("a **b**").blocks[0], Block::Paragraph { .. }));
/// ```
pub fn parse(source: &str) -> MarkdownDocument {
    let lines = split_lines(source);
    MarkdownDocument { blocks: parse_blocks(&lines) }
}

/// Parse inline content only (no block structure). Used by table cells, headings
/// and tests; most callers use [`parse`] instead.
pub fn parse_inlines(text: &str) -> Vec<Inline> {
    let chars: Vec<char> = text.chars().collect();
    parse_inline_chars(&chars, 0)
}

fn split_lines(source: &str) -> Vec<String> {
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
    normalized.split('\n').map(|line| line.to_string()).collect()
}

// ---------------------------------------------------------------------------
// Block helpers
// ---------------------------------------------------------------------------

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// Leading indentation in columns (a tab counts as four columns).
fn leading_columns(line: &str) -> usize {
    let mut cols = 0;
    for ch in line.chars() {
        match ch {
            ' ' => cols += 1,
            '\t' => cols += 4,
            _ => break,
        }
    }
    cols
}

/// Remove up to `columns` leading columns of whitespace.
fn strip_columns(line: &str, columns: usize) -> String {
    let mut cols = 0;
    let mut cut = line.len();
    for (index, ch) in line.char_indices() {
        if cols >= columns {
            cut = index;
            break;
        }
        match ch {
            ' ' => {
                cols += 1;
                cut = index + 1;
            }
            '\t' => {
                cols += 4;
                cut = index + 1;
            }
            _ => {
                cut = index;
                break;
            }
        }
    }
    line[cut..].to_string()
}

struct FenceOpen {
    ch: char,
    len: usize,
    info: String,
}

fn fence_open(line: &str) -> Option<FenceOpen> {
    if leading_columns(line) > 3 {
        return None;
    }
    let trimmed = line.trim_start();
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let len = run_length_slice(trimmed, ch);
    if len < 3 {
        return None;
    }
    let info = &trimmed[len..];
    if ch == '`' && info.contains('`') {
        return None;
    }
    Some(FenceOpen { ch, len, info: info.trim().to_string() })
}

fn is_closing_fence(line: &str, ch: char, min_len: usize) -> bool {
    if leading_columns(line) > 3 {
        return false;
    }
    let trimmed = line.trim_start();
    if !trimmed.starts_with(ch) {
        return false;
    }
    let run = run_length_slice(trimmed, ch);
    run >= min_len && trimmed[run..].trim().is_empty()
}

fn atx_heading(line: &str) -> Option<(u8, String)> {
    if leading_columns(line) > 3 {
        return None;
    }
    let trimmed = line.trim_start();
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let mut content = rest.trim().to_string();
    let without_closing = content.trim_end_matches('#');
    if without_closing.len() < content.len()
        && (without_closing.is_empty() || without_closing.ends_with(' ') || without_closing.ends_with('\t'))
    {
        content = without_closing.trim_end().to_string();
    }
    Some((hashes as u8, content))
}

fn is_rule(line: &str) -> bool {
    if leading_columns(line) > 3 {
        return false;
    }
    let mut marker: Option<char> = None;
    let mut count = 0usize;
    for ch in line.trim().chars() {
        if ch == ' ' || ch == '\t' {
            continue;
        }
        match marker {
            Some(m) if ch == m => count += 1,
            Some(_) => return false,
            None => {
                if ch != '-' && ch != '*' && ch != '_' {
                    return false;
                }
                marker = Some(ch);
                count = 1;
            }
        }
    }
    count >= 3
}

#[derive(Debug, Clone, Copy)]
struct ListMarker {
    indent: usize,
    ordered: bool,
    number: u64,
    /// Column where the item's text starts (indent + marker + following spaces).
    content_start: usize,
}

fn count_space_chars(text: &str) -> usize {
    text.chars().take_while(|c| *c == ' ' || *c == '\t').count()
}

fn list_marker(line: &str) -> Option<ListMarker> {
    let indent = leading_columns(line);
    if indent > 3 {
        return None;
    }
    let rest = strip_columns(line, indent);
    let first = rest.chars().next()?;
    if matches!(first, '-' | '+' | '*') {
        let after = &rest[1..];
        let spaces = count_space_chars(after);
        if !after.is_empty() && spaces == 0 {
            return None;
        }
        let consumed = 1 + spaces;
        let content_start = if after.trim().is_empty() { indent + 2 } else { indent + consumed };
        Some(ListMarker { indent, ordered: false, number: 0, content_start })
    } else if first.is_ascii_digit() {
        let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 9 {
            return None;
        }
        let after_digits = &rest[digits..];
        let delimiter = after_digits.chars().next()?;
        if delimiter != '.' && delimiter != ')' {
            return None;
        }
        let after = &after_digits[1..];
        let spaces = count_space_chars(after);
        if !after.is_empty() && spaces == 0 {
            return None;
        }
        let number: u64 = rest[..digits].parse().ok()?;
        let consumed = digits + 1 + spaces;
        let content_start = if after.trim().is_empty() { indent + digits + 2 } else { indent + consumed };
        Some(ListMarker { indent, ordered: true, number, content_start })
    } else {
        None
    }
}

fn strip_task_marker(line: &str) -> (String, Option<bool>) {
    let trimmed = line.trim_start();
    for (prefix, checked) in [("[ ]", false), ("[x]", true), ("[X]", true)] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if rest.is_empty() {
                return (String::new(), Some(checked));
            }
            let first = rest.chars().next().unwrap_or(' ');
            if first == ' ' || first == '\t' {
                return (rest[first.len_utf8()..].trim_start().to_string(), Some(checked));
            }
        }
    }
    (line.to_string(), None)
}

fn starts_block_construct(line: &str) -> bool {
    fence_open(line).is_some()
        || atx_heading(line).is_some()
        || is_rule(line)
        || line.trim_start().starts_with('>')
        || list_marker(line).is_some()
        || leading_columns(line) >= 4
}

// ---------------------------------------------------------------------------
// Block parser
// ---------------------------------------------------------------------------

/// Maximum nesting depth for containers (quotes, list items). Deeper input degrades to
/// a literal paragraph instead of recursing further, so hostile input can never
/// overflow the stack.
const MAX_BLOCK_DEPTH: usize = 32;
/// Maximum nesting depth for inline emphasis / links / strike. Deeper input stays
/// literal text.
const MAX_INLINE_DEPTH: usize = 32;

fn parse_blocks(lines: &[String]) -> Vec<Block> {
    parse_blocks_at(lines, 0)
}

fn parse_blocks_at(lines: &[String], depth: usize) -> Vec<Block> {
    if depth > MAX_BLOCK_DEPTH {
        let joined = lines.join("\n");
        let text = joined.trim_matches('\n');
        if text.is_empty() {
            return Vec::new();
        }
        return vec![Block::Paragraph { inlines: vec![Inline::Text(text.to_string())] }];
    }
    let mut blocks: Vec<Block> = Vec::new();
    let mut i = 0usize;
    while i < lines.len() {
        let line = &lines[i];
        if is_blank(line) {
            i += 1;
            continue;
        }
        if let Some(fence) = fence_open(line) {
            let mut code_lines: Vec<String> = Vec::new();
            let mut j = i + 1;
            while j < lines.len() {
                if is_closing_fence(&lines[j], fence.ch, fence.len) {
                    j += 1;
                    break;
                }
                code_lines.push(lines[j].clone());
                j += 1;
            }
            let language = fence.info.split_whitespace().next().map(|word| word.to_string());
            blocks.push(Block::CodeBlock { language, code: code_lines.join("\n") });
            i = j;
            continue;
        }
        if leading_columns(line) >= 4 {
            let mut code_lines: Vec<String> = Vec::new();
            let mut j = i;
            while j < lines.len() {
                if is_blank(&lines[j]) {
                    code_lines.push(String::new());
                    j += 1;
                } else if leading_columns(&lines[j]) >= 4 {
                    code_lines.push(strip_columns(&lines[j], 4));
                    j += 1;
                } else {
                    break;
                }
            }
            while code_lines.last().is_some_and(|l| l.is_empty()) {
                code_lines.pop();
            }
            blocks.push(Block::CodeBlock { language: None, code: code_lines.join("\n") });
            i = j;
            continue;
        }
        if let Some((level, content)) = atx_heading(line) {
            blocks.push(Block::Heading { level, inlines: parse_inlines(&content) });
            i += 1;
            continue;
        }
        if is_rule(line) {
            blocks.push(Block::Rule);
            i += 1;
            continue;
        }
        if line.trim_start().starts_with('>') {
            let mut inner: Vec<String> = Vec::new();
            let mut j = i;
            while j < lines.len() {
                let trimmed = lines[j].trim_start();
                if let Some(rest) = trimmed.strip_prefix('>') {
                    let rest = rest.strip_prefix(' ').unwrap_or(rest);
                    inner.push(rest.to_string());
                    j += 1;
                } else {
                    break;
                }
            }
            blocks.push(Block::Quote { blocks: parse_blocks_at(&inner, depth + 1) });
            i = j;
            continue;
        }
        if list_marker(line).is_some() {
            let (block, next) = parse_list(lines, i, depth);
            blocks.push(block);
            i = next;
            continue;
        }
        if let Some((block, next)) = try_parse_table(lines, i) {
            blocks.push(block);
            i = next;
            continue;
        }
        let (inlines, next) = parse_paragraph(lines, i);
        blocks.push(Block::Paragraph { inlines });
        i = next;
    }
    blocks
}

fn parse_list(lines: &[String], start_index: usize, depth: usize) -> (Block, usize) {
    let Some(first) = list_marker(&lines[start_index]) else {
        let fallback = parse_paragraph(lines, start_index);
        return (Block::Paragraph { inlines: fallback.0 }, fallback.1);
    };
    let ordered = first.ordered;
    let base_indent = first.indent;
    let list_start = first.number;
    let mut items: Vec<(Option<bool>, Vec<Block>)> = Vec::new();
    let mut i = start_index;
    while i < lines.len() {
        let Some(marker) = list_marker(&lines[i]) else {
            break;
        };
        if marker.ordered != ordered || marker.indent != base_indent {
            break;
        }
        let first_line: String = lines[i].chars().skip(marker.content_start).collect();
        let (first_line, checked) = strip_task_marker(&first_line);
        let mut item_lines: Vec<String> = vec![first_line];
        let mut j = i + 1;
        while j < lines.len() {
            let line = &lines[j];
            if is_blank(line) {
                let mut k = j;
                while k < lines.len() && is_blank(&lines[k]) {
                    k += 1;
                }
                if k >= lines.len() {
                    break;
                }
                let next_item =
                    list_marker(&lines[k]).is_some_and(|m| m.ordered == ordered && m.indent == base_indent);
                let next_indented = leading_columns(&lines[k]) > base_indent;
                if next_item || next_indented {
                    item_lines.push(String::new());
                    j += 1;
                    continue;
                }
                break;
            }
            if let Some(m) = list_marker(line) {
                if m.indent <= base_indent {
                    break;
                }
            }
            let indent = leading_columns(line);
            if indent <= base_indent {
                if starts_block_construct(line) {
                    break;
                }
                // Lazy paragraph continuation of the current item.
                item_lines.push(line.trim_start().to_string());
                j += 1;
                continue;
            }
            let strip_to = marker.content_start.max(base_indent + 1).min(indent);
            item_lines.push(strip_columns(line, strip_to));
            j += 1;
        }
        let blocks = parse_blocks_at(&item_lines, depth + 1);
        items.push((checked, blocks));
        i = j;
        // A blank line between two items keeps the list going; anything else ends it.
        let mut k = i;
        while k < lines.len() && is_blank(&lines[k]) {
            k += 1;
        }
        if k > i
            && k < lines.len()
            && list_marker(&lines[k]).is_some_and(|m| m.ordered == ordered && m.indent == base_indent)
        {
            i = k;
        }
        if i >= lines.len() {
            break;
        }
        let Some(next_marker) = list_marker(&lines[i]) else {
            break;
        };
        if next_marker.ordered != ordered || next_marker.indent != base_indent {
            break;
        }
    }
    let all_tasks = !ordered && !items.is_empty() && items.iter().all(|(checked, _)| checked.is_some());
    let block = if all_tasks {
        Block::TaskList {
            items: items
                .into_iter()
                .map(|(checked, blocks)| TaskItem { checked: checked.unwrap_or(false), blocks })
                .collect(),
        }
    } else {
        Block::List {
            ordered,
            start: list_start,
            items: items.into_iter().map(|(checked, blocks)| ListItem { checked, blocks }).collect(),
        }
    };
    (block, i)
}

fn try_parse_table(lines: &[String], start: usize) -> Option<(Block, usize)> {
    let alignments = table_alignment_row(lines, start)?;
    let headers: Vec<Vec<Inline>> =
        split_table_row(&lines[start]).iter().map(|cell| parse_inlines(cell)).collect();
    let columns = headers.len();
    if alignments.len() != columns {
        return None;
    }
    let mut rows: Vec<Vec<Vec<Inline>>> = Vec::new();
    let mut j = start + 2;
    while j < lines.len() {
        let line = &lines[j];
        if is_blank(line) {
            break;
        }
        if fence_open(line).is_some()
            || atx_heading(line).is_some()
            || is_rule(line)
            || line.trim_start().starts_with('>')
            || list_marker(line).is_some()
            || leading_columns(line) >= 4
        {
            break;
        }
        let mut raw = split_table_row(line);
        raw.truncate(columns);
        while raw.len() < columns {
            raw.push(String::new());
        }
        rows.push(raw.iter().map(|cell| parse_inlines(cell)).collect());
        j += 1;
    }
    Some((Block::Table { alignments, headers, rows }, j))
}

fn table_alignment_row(lines: &[String], start: usize) -> Option<Vec<Alignment>> {
    if start + 1 >= lines.len() {
        return None;
    }
    if !lines[start].contains('|') {
        return None;
    }
    let headers = split_table_row(&lines[start]);
    if headers.is_empty() {
        return None;
    }
    let delimiter = split_table_row(&lines[start + 1]);
    if delimiter.len() != headers.len() {
        return None;
    }
    let mut alignments = Vec::with_capacity(delimiter.len());
    for cell in &delimiter {
        alignments.push(Alignment::from_delimiter_cell(cell)?);
    }
    Some(alignments)
}

fn escape_ends_line(text: &str) -> bool {
    text.chars().rev().take_while(|c| *c == '\\').count() % 2 == 1
}

fn split_table_row(line: &str) -> Vec<String> {
    let mut body = line.trim();
    if let Some(rest) = body.strip_prefix('|') {
        body = rest;
    }
    if body.ends_with('|') && !escape_ends_line(body) {
        body = &body[..body.len() - 1];
    }
    let mut cells: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                // GFM: an escaped pipe is a literal pipe in the cell, even inside inline
                // code where backslash escapes normally do not apply. Drop the backslash
                // so `\|` yields the pipe character itself.
                Some('|') => current.push('|'),
                Some(next) => {
                    current.push('\\');
                    current.push(next);
                }
                None => current.push('\\'),
            }
        } else if ch == '|' {
            cells.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    cells.push(current.trim().to_string());
    cells
}

fn paragraph_interrupts(lines: &[String], index: usize) -> bool {
    let line = &lines[index];
    fence_open(line).is_some()
        || atx_heading(line).is_some()
        || is_rule(line)
        || line.trim_start().starts_with('>')
        || list_marker(line).is_some()
        || leading_columns(line) >= 4
        || table_alignment_row(lines, index).is_some()
}

fn parse_paragraph(lines: &[String], start: usize) -> (Vec<Inline>, usize) {
    let mut collected: Vec<String> = Vec::new();
    let mut i = start;
    while i < lines.len() {
        let line = &lines[i];
        if is_blank(line) {
            break;
        }
        if i > start && paragraph_interrupts(lines, i) {
            break;
        }
        collected.push(line.trim_start().to_string());
        i += 1;
    }
    if let Some(last) = collected.last_mut() {
        *last = last.trim_end().to_string();
    }
    let joined = collected.join("\n");
    (parse_inlines(&joined), i)
}

// ---------------------------------------------------------------------------
// Inline parser
// ---------------------------------------------------------------------------

fn is_ascii_punctuation(ch: char) -> bool {
    ch.is_ascii_punctuation()
}

fn run_length(chars: &[char], start: usize, target: char) -> usize {
    let mut count = 0;
    while start + count < chars.len() && chars[start + count] == target {
        count += 1;
    }
    count
}

fn run_length_slice(text: &str, target: char) -> usize {
    text.chars().take_while(|c| *c == target).count()
}

fn push_text(out: &mut Vec<Inline>, buffer: &mut String) {
    if buffer.is_empty() {
        return;
    }
    let pending = std::mem::take(buffer);
    if let Some(Inline::Text(last)) = out.last_mut() {
        last.push_str(&pending);
    } else {
        out.push(Inline::Text(pending));
    }
}

fn find_code_span_close(chars: &[char], from: usize, run: usize) -> Option<usize> {
    let mut i = from;
    while i < chars.len() {
        if chars[i] == '`' {
            let found = run_length(chars, i, '`');
            if found == run {
                return Some(i);
            }
            i += found;
        } else {
            i += 1;
        }
    }
    None
}

fn normalize_code_span(raw: String) -> String {
    let replaced = raw.replace('\n', " ");
    let chars: Vec<char> = replaced.chars().collect();
    if chars.len() >= 2 && chars[0] == ' ' && chars[chars.len() - 1] == ' ' && chars.iter().any(|c| *c != ' ')
    {
        chars[1..chars.len() - 1].iter().collect()
    } else {
        replaced
    }
}

fn parse_inline_chars(chars: &[char], depth: usize) -> Vec<Inline> {
    if depth > MAX_INLINE_DEPTH {
        return vec![Inline::Text(chars.iter().collect())];
    }
    let mut out: Vec<Inline> = Vec::new();
    let mut text = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        match ch {
            '\n' => {
                let mut trailing_spaces = 0usize;
                while text.ends_with(' ') {
                    text.pop();
                    trailing_spaces += 1;
                }
                push_text(&mut out, &mut text);
                if trailing_spaces >= 2 {
                    out.push(Inline::HardBreak);
                } else {
                    out.push(Inline::SoftBreak);
                }
                i += 1;
            }
            '\\' => {
                if let Some(next) = chars.get(i + 1).copied() {
                    if next == '\n' {
                        push_text(&mut out, &mut text);
                        out.push(Inline::HardBreak);
                        i += 2;
                    } else if is_ascii_punctuation(next) {
                        text.push(next);
                        i += 2;
                    } else {
                        text.push('\\');
                        i += 1;
                    }
                } else {
                    text.push('\\');
                    i += 1;
                }
            }
            '`' => {
                let run = run_length(chars, i, '`');
                if let Some(end) = find_code_span_close(chars, i + run, run) {
                    push_text(&mut out, &mut text);
                    let inner: String = chars[i + run..end].iter().collect();
                    out.push(Inline::Code(normalize_code_span(inner)));
                    i = end + run;
                } else {
                    for _ in 0..run {
                        text.push('`');
                    }
                    i += run;
                }
            }
            '!' if chars.get(i + 1) == Some(&'[') => {
                if let Some(link) = parse_link_like(chars, i + 1) {
                    push_text(&mut out, &mut text);
                    let alt: String = unescape_plain(&chars[link.inner_start..link.inner_end]);
                    out.push(Inline::Image { alt, url: link.url, title: link.title });
                    i = link.end;
                } else {
                    text.push('!');
                    i += 1;
                }
            }
            '[' => {
                if let Some(link) = parse_link_like(chars, i) {
                    push_text(&mut out, &mut text);
                    let inner = parse_inline_chars(&chars[link.inner_start..link.inner_end], depth + 1);
                    out.push(Inline::Link { inlines: inner, url: link.url, title: link.title });
                    i = link.end;
                } else {
                    text.push('[');
                    i += 1;
                }
            }
            '<' => {
                if let Some((inlines, url, after)) = parse_autolink(chars, i) {
                    push_text(&mut out, &mut text);
                    out.push(Inline::Link { inlines, url, title: None });
                    i = after;
                } else {
                    text.push('<');
                    i += 1;
                }
            }
            '*' | '_' | '~' => {
                if let Some(after) = try_emphasis(chars, i, &mut out, &mut text, depth) {
                    i = after;
                } else {
                    let run = run_length(chars, i, ch);
                    for _ in 0..run {
                        text.push(ch);
                    }
                    i += run;
                }
            }
            _ => {
                text.push(ch);
                i += 1;
            }
        }
    }
    push_text(&mut out, &mut text);
    out
}

fn find_closer(chars: &[char], from: usize, delim: char, need: usize) -> Option<usize> {
    // Prefer a closing run of exactly the opener length so nested emphasis
    // (`*a **b** c*`) closes on the matching single `*`, not on the inner `**`.
    scan_closer(chars, from, delim, need, true).or_else(|| scan_closer(chars, from, delim, need, false))
}

fn scan_closer(chars: &[char], from: usize, delim: char, need: usize, exact: bool) -> Option<usize> {
    let mut i = from;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' {
            i += 2;
            continue;
        }
        if ch == '`' {
            let run = run_length(chars, i, '`');
            if let Some(end) = find_code_span_close(chars, i + run, run) {
                i = end + run;
                continue;
            }
            i += run;
            continue;
        }
        if ch == delim {
            let run = run_length(chars, i, delim);
            let matches_run = if exact { run == need } else { run > need };
            if matches_run {
                let prev_ok = i > 0 && !chars[i - 1].is_whitespace();
                let next_ok = if delim == '_' {
                    chars.get(i + run).copied().is_none_or(|next| !next.is_alphanumeric())
                } else {
                    true
                };
                if prev_ok && next_ok {
                    return Some(i);
                }
            }
            i += run;
            continue;
        }
        i += 1;
    }
    None
}

fn try_emphasis(
    chars: &[char],
    index: usize,
    out: &mut Vec<Inline>,
    text: &mut String,
    depth: usize,
) -> Option<usize> {
    let ch = chars[index];
    let run = run_length(chars, index, ch);
    if ch == '~' {
        // Only an exact `~~` pair is a strikethrough delimiter; `~` and `~~~` stay literal.
        if run != 2 {
            return None;
        }
        let after_open = index + 2;
        if after_open >= chars.len() || chars[after_open].is_whitespace() {
            return None;
        }
        let closer = find_closer(chars, after_open, '~', 2)?;
        if closer <= after_open {
            return None;
        }
        push_text(out, text);
        let inner = parse_inline_chars(&chars[after_open..closer], depth + 1);
        out.push(Inline::Strikethrough(inner));
        return Some(closer + 2);
    }
    let after_open = index + run;
    if after_open >= chars.len() || chars[after_open].is_whitespace() {
        return None;
    }
    if ch == '_' && index > 0 && chars[index - 1].is_alphanumeric() {
        return None;
    }
    let mut need = run.min(3);
    while need >= 1 {
        if let Some(closer) = find_closer(chars, index + need, ch, need) {
            if closer > index + need {
                push_text(out, text);
                let inner = parse_inline_chars(&chars[index + need..closer], depth + 1);
                let node = match need {
                    3 => Inline::BoldItalic(inner),
                    2 => Inline::Bold(inner),
                    _ => Inline::Italic(inner),
                };
                out.push(node);
                return Some(closer + need);
            }
        }
        need -= 1;
    }
    None
}

struct ParsedLink {
    inner_start: usize,
    inner_end: usize,
    url: String,
    title: Option<String>,
    end: usize,
}

fn parse_link_like(chars: &[char], open: usize) -> Option<ParsedLink> {
    if chars.get(open) != Some(&'[') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    let mut close: Option<usize> = None;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' {
            i += 2;
            continue;
        }
        if ch == '`' {
            let run = run_length(chars, i, '`');
            if let Some(end) = find_code_span_close(chars, i + run, run) {
                i = end + run;
                continue;
            }
            i += run;
            continue;
        }
        if ch == '[' {
            depth += 1;
        } else if ch == ']' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                close = Some(i);
                break;
            }
        }
        i += 1;
    }
    let close = close?;
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let start = close + 2;
    let mut j = start;
    let mut paren_depth = 0usize;
    let mut end: Option<usize> = None;
    while j < chars.len() {
        let ch = chars[j];
        if ch == '\\' {
            j += 2;
            continue;
        }
        if ch == '(' {
            paren_depth += 1;
        } else if ch == ')' {
            if paren_depth == 0 {
                end = Some(j);
                break;
            }
            paren_depth -= 1;
        }
        j += 1;
    }
    let end = end?;
    let raw: String = chars[start..end].iter().collect();
    let (url, title) = parse_link_destination(&raw)?;
    Some(ParsedLink { inner_start: open + 1, inner_end: close, url, title, end: end + 1 })
}

fn parse_link_destination(raw: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let (url_chars, rest): (Vec<char>, Vec<char>) = if chars[0] == '<' {
        let close = chars[1..].iter().position(|c| *c == '>')?;
        let inside = chars[1..1 + close].to_vec();
        let rest = chars[2 + close..].to_vec();
        (inside, rest)
    } else {
        let mut depth = 0usize;
        let mut cut = chars.len();
        for (index, ch) in chars.iter().enumerate() {
            match ch {
                '\\' => {}
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                c if c.is_whitespace() && depth == 0 => {
                    cut = index;
                    break;
                }
                _ => {}
            }
        }
        (chars[..cut].to_vec(), chars[cut..].to_vec())
    };
    let url = unescape_chars(&url_chars);
    if url.is_empty() {
        return None;
    }
    let rest_trimmed: String = rest.iter().collect::<String>().trim().to_string();
    if rest_trimmed.is_empty() {
        return Some((url, None));
    }
    let title_chars: Vec<char> = rest_trimmed.chars().collect();
    let title = if title_chars.len() >= 2 {
        let first = title_chars[0];
        let last = title_chars[title_chars.len() - 1];
        let matching =
            (first == '"' && last == '"') || (first == '\'' && last == '\'') || (first == '(' && last == ')');
        if matching {
            Some(title_chars[1..title_chars.len() - 1].iter().collect::<String>())
        } else {
            return None;
        }
    } else {
        return None;
    };
    Some((url, title))
}

fn unescape_chars(chars: &[char]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' {
            if let Some(next) = chars.get(i + 1).copied() {
                if is_ascii_punctuation(next) {
                    out.push(next);
                    i += 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn unescape_plain(chars: &[char]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' {
            if let Some(next) = chars.get(i + 1).copied() {
                if is_ascii_punctuation(next) {
                    out.push(next);
                    i += 2;
                    continue;
                }
            }
        }
        if chars[i] == '\n' {
            out.push(' ');
        } else {
            out.push(chars[i]);
        }
        i += 1;
    }
    out
}

fn parse_autolink(chars: &[char], open: usize) -> Option<(Vec<Inline>, String, usize)> {
    let close_rel = chars.get(open + 1..)?.iter().position(|c| *c == '>')?;
    let close = open + 1 + close_rel;
    let inner: String = chars[open + 1..close].iter().collect();
    if inner.is_empty() || inner.chars().any(|c| c.is_whitespace() || c == '<') {
        return None;
    }
    let lower = inner.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some((vec![Inline::Text(inner.clone())], inner, close + 1));
    }
    if let Some(address) = inner.strip_prefix("mailto:").or_else(|| inner.strip_prefix("MAILTO:")) {
        if !address.is_empty() {
            return Some((vec![Inline::Text(address.to_string())], inner.clone(), close + 1));
        }
        return None;
    }
    if is_email_like(&inner) {
        return Some((vec![Inline::Text(inner.clone())], format!("mailto:{inner}"), close + 1));
    }
    None
}

fn is_email_like(text: &str) -> bool {
    let mut parts = text.split('@');
    let Some(local) = parts.next() else { return false };
    let Some(domain) = parts.next() else { return false };
    if parts.next().is_some() {
        return false;
    }
    !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && text.chars().all(|c| !c.is_whitespace() && c != '<' && c != '>')
}
