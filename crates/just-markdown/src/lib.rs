//! GFM Markdown parsing and GPUI rendering for Just Agent model output.
//!
//! The crate is split into two independent halves:
//!
//! * [`parse`] / [`parse_inlines`] turn Markdown source into the owned syntax tree in
//!   [`ast`] (no GPUI and no window needed; fully unit-testable), and
//! * [`render_markdown`] / [`render_blocks`] paint that tree with `just-ui` semantic
//!   tokens (no hard-coded colours, every text token >= 12 px).
//!
//! Supported GFM: ATX headings 1–6, paragraphs with soft/hard breaks, nested ordered
//! and unordered lists, task lists (`- [ ]` / `- [x]`), multi-paragraph block quotes,
//! fenced code blocks (``` and ~~~, with language and unclosed-fence tolerance),
//! indented code blocks, pipe tables with alignment and escaped `\\|`, thematic
//! breaks, inline code, bold/italic/bold-italic, strikethrough, links, autolinks,
//! images (degraded to text/link, never fetched) and backslash escapes. Raw HTML and
//! unknown syntax stay literal text: nothing is executed, nothing is dropped and the
//! parser never panics.
//!
//! Typical chat usage (see `docs/acceptance/27-design-markdown.md` for the full JA-28
//! wiring example):
//!
//! ```ignore
//! use just_markdown::{parse, render_markdown, MarkdownOptions};
//! use gpui::ClipboardItem;
//! use just_ui::theme::Theme;
//!
//! let theme = Theme::for_mode(mode);
//! let doc = parse(&assistant_text);
//! let options = MarkdownOptions::new()
//!     .with_id_prefix(format!("msg-{entry_id}"))
//!     .on_copy_code(|code, _window, cx| {
//!         cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()));
//!     });
//! let body = render_markdown(&doc, &theme, &options);
//! ```

#![forbid(unsafe_code)]

pub mod ast;
pub mod parser;
pub mod render;

pub use ast::{Alignment, Block, Inline, ListItem, MarkdownDocument, TaskItem};
pub use parser::{parse, parse_inlines};
pub use render::{
    CopyCodeCallback, LinkClickCallback, MarkdownOptions, code_text_size, heading_style,
    inline_code_text_size, is_safe_url, render_blocks, render_markdown,
};

use gpui::AnyElement;
use just_ui::theme::Theme;

/// Parse `source` and render it in one step. Equivalent to
/// `render_markdown(&parse(source), theme, options)`; handy for streaming updates.
pub fn render_source(source: &str, theme: &Theme, options: &MarkdownOptions) -> AnyElement {
    render_markdown(&parse(source), theme, options)
}
