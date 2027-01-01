//! Public syntax tree for parsed Markdown.
//!
//! The tree is deliberately small and owned (no lifetimes, no borrowed slices) so a
//! chat view can keep a parsed message around and re-render it while new tokens
//! stream in. Both the parser test-suite and the GPUI renderer build on these types.

/// A parsed Markdown document: a flat list of top-level blocks.
///
/// ```
/// use just_markdown::{Block, parse};
///
/// let doc = parse("# 标题\n\n正文 **加粗**");
/// assert!(matches!(&doc.blocks[0], Block::Heading { level: 1, .. }));
/// assert!(matches!(&doc.blocks[1], Block::Paragraph { .. }));
/// ```
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MarkdownDocument {
    pub blocks: Vec<Block>,
}

impl MarkdownDocument {
    /// True when the source contained no blocks at all (empty or whitespace only).
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Flatten the document to plain display text without markup.
    ///
    /// This is a convenience for accessibility labels, search and tests. It keeps
    /// every piece of visible text (including code and image alt text) and turns
    /// soft/hard breaks into `\n`; block structure and markers are intentionally
    /// dropped. It never fetches anything.
    pub fn to_plain_text(&self) -> String {
        blocks_plain_text(&self.blocks)
    }
}

/// One block-level element.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    /// ATX heading (`#` … `######`); `level` is 1..=6.
    Heading { level: u8, inlines: Vec<Inline> },
    /// A paragraph of inline content. Soft breaks stay as [`Inline::SoftBreak`].
    Paragraph { inlines: Vec<Inline> },
    /// A bullet (`ordered == false`) or numbered list. `start` is the first number
    /// of an ordered list (GFM `1.` by default); `items` can carry per-item task
    /// markers in [`ListItem::checked`] when a list mixes tasks and plain items.
    List { ordered: bool, start: u64, items: Vec<ListItem> },
    /// A GFM task list (`- [ ]` / `- [x]`): an unordered list whose every item has
    /// a checkbox. `checked` is the task state.
    TaskList { items: Vec<TaskItem> },
    /// Fenced (``` / ~~~) or indented code. `language` is the first word of the
    /// info string, if any. `code` keeps its real newlines; an unclosed fence is
    /// closed at the end of the input instead of failing.
    CodeBlock { language: Option<String>, code: String },
    /// A block quote (`>`): its content is parsed as full blocks, so it may hold
    /// multiple paragraphs, lists, code blocks and nested quotes.
    Quote { blocks: Vec<Block> },
    /// A GFM pipe table. `alignments` has one entry per column and always matches
    /// the header width; every row is padded/truncated to that width. Cells hold
    /// inline content (escaped `\\|` is a literal pipe).
    Table { alignments: Vec<Alignment>, headers: Vec<Vec<Inline>>, rows: Vec<Vec<Vec<Inline>>> },
    /// A thematic break (`---`, `***`, `___`).
    Rule,
}

/// One item of a plain list.
#[derive(Debug, Clone, PartialEq)]
pub struct ListItem {
    /// `Some(true)` / `Some(false)` when the item begins with a task marker and the
    /// list is not a pure [`Block::TaskList`]; `None` for an ordinary item.
    pub checked: Option<bool>,
    /// The item body, parsed as blocks so nested lists, quotes and code work.
    pub blocks: Vec<Block>,
}

/// One item of a [`Block::TaskList`].
#[derive(Debug, Clone, PartialEq)]
pub struct TaskItem {
    pub checked: bool,
    /// The item body after the `[ ]` / `[x]` marker, parsed as blocks.
    pub blocks: Vec<Block>,
}

/// Column alignment of a GFM table cell.
///
/// `None` means the delimiter row carried no colon (renderers use the default left
/// alignment). `Left` is an explicit `:---`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Alignment {
    #[default]
    None,
    Left,
    Center,
    Right,
}

impl Alignment {
    /// Parse one delimiter cell such as `:---`, `:---:` or `---:`.
    ///
    /// Returns `None` when the cell is not a valid delimiter cell.
    pub fn from_delimiter_cell(cell: &str) -> Option<Self> {
        let cell = cell.trim();
        let left = cell.starts_with(':');
        let right = cell.ends_with(':');
        let inner = cell.trim_start_matches(':').trim_end_matches(':');
        if inner.is_empty() || !inner.chars().all(|c| c == '-') {
            return None;
        }
        Some(match (left, right) {
            (true, true) => Self::Center,
            (true, false) => Self::Left,
            (false, true) => Self::Right,
            (false, false) => Self::None,
        })
    }
}

/// One inline element.
#[derive(Debug, Clone, PartialEq)]
pub enum Inline {
    /// Literal text. Consecutive literals are coalesced; spaces and original
    /// punctuation are kept exactly.
    Text(String),
    /// Inline code span: `\`code\``. Whitespace inside keeps its value; line breaks
    /// inside a code span become a single space.
    Code(String),
    /// `**strong**` or `__strong__`.
    Bold(Vec<Inline>),
    /// `*emphasis*` or `_emphasis_`.
    Italic(Vec<Inline>),
    /// `***strong emphasis***` or `___strong emphasis___`.
    BoldItalic(Vec<Inline>),
    /// GFM strikethrough: `~~text~~`.
    Strikethrough(Vec<Inline>),
    /// `[text](url)` or an autolink `<https://…>`. The URL is stored verbatim; a
    /// renderer must only make safe schemes clickable (see `render::is_safe_url`).
    Link { inlines: Vec<Inline>, url: String, title: Option<String> },
    /// `![alt](url)`. The URL is never fetched: renderers degrade the image to a
    /// text link or to its alt text.
    Image { alt: String, url: String, title: Option<String> },
    /// A newline inside a paragraph that is not a hard break.
    SoftBreak,
    /// A hard break: two trailing spaces or a trailing backslash before a newline.
    HardBreak,
}

impl Inline {
    /// The visible text of one inline (without markup), recursively.
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        self.write_plain_text(&mut out);
        out
    }

    fn write_plain_text(&self, out: &mut String) {
        match self {
            Self::Text(text) | Self::Code(text) => out.push_str(text),
            Self::Bold(inner)
            | Self::Italic(inner)
            | Self::BoldItalic(inner)
            | Self::Strikethrough(inner) => {
                for item in inner {
                    item.write_plain_text(out);
                }
            }
            Self::Link { inlines, .. } => {
                for item in inlines {
                    item.write_plain_text(out);
                }
            }
            Self::Image { alt, .. } => out.push_str(alt),
            Self::SoftBreak | Self::HardBreak => out.push('\n'),
        }
    }
}

fn inlines_plain_text(inlines: &[Inline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        inline.write_plain_text(&mut out);
    }
    out
}

fn blocks_plain_text(blocks: &[Block]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for block in blocks {
        match block {
            Block::Heading { inlines, .. } | Block::Paragraph { inlines } => {
                parts.push(inlines_plain_text(inlines))
            }
            Block::List { items, .. } => {
                for item in items {
                    parts.push(blocks_plain_text(&item.blocks));
                }
            }
            Block::TaskList { items } => {
                for item in items {
                    parts.push(blocks_plain_text(&item.blocks));
                }
            }
            Block::CodeBlock { code, .. } => parts.push(code.clone()),
            Block::Quote { blocks } => parts.push(blocks_plain_text(blocks)),
            Block::Table { headers, rows, .. } => {
                let mut lines = Vec::new();
                lines.push(
                    headers.iter().map(|cell| inlines_plain_text(cell)).collect::<Vec<_>>().join(" | "),
                );
                for row in rows {
                    lines.push(
                        row.iter().map(|cell| inlines_plain_text(cell)).collect::<Vec<_>>().join(" | "),
                    );
                }
                parts.push(lines.join("\n"));
            }
            Block::Rule => {}
        }
    }
    parts.join("\n")
}
