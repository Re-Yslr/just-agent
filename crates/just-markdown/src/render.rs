//! GPUI rendering layer for [`MarkdownDocument`].
//!
//! The renderer only uses semantic tokens from `just-ui` (no hard-coded colours),
//! keeps every text token at 12 px or larger and uses Lucide icons from
//! `just_ui::icons`. It never loads images or executes HTML. Code blocks get a copy
//! button when (and only when) the caller supplies a [`CopyCodeCallback`]; links
//! become clickable only for safe schemes when a [`LinkClickCallback`] is supplied.
//!
//! ```ignore
//! use just_markdown::{MarkdownOptions, render_markdown, parse};
//! use gpui::ClipboardItem;
//! use just_ui::theme::Theme;
//!
//! let doc = parse(message_text);
//! let options = MarkdownOptions::new()
//!     .with_id_prefix(format!("msg-{message_id}"))
//!     .on_copy_code(|code, _window, cx| {
//!         cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()));
//!     });
//! let element = render_markdown(&doc, &theme, &options);
//! ```

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, App, Div, FontWeight, Pixels, Rgba, SharedString, Styled, Window, div, px};
use just_ui::fonts;
use just_ui::icons::{self, Icon};
use just_ui::theme::{TextRole, TextStyle, Theme};

use crate::ast::{Alignment, Block, Inline, ListItem, MarkdownDocument, TaskItem};

/// Called with the raw code of a block when the user presses its copy button.
///
/// The callback runs inside the GPUI click handler, so on app builds it can write
/// the clipboard directly (`cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()))`)
/// or emit an event to the host view.
pub type CopyCodeCallback = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// Called with a link URL when the user clicks it. Only links whose URL passes
/// [`is_safe_url`] become clickable.
pub type LinkClickCallback = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// Options for [`render_markdown`]. `Default` renders completely static text:
/// no copy button, no clickable links, and images shown as their alt text.
#[derive(Clone, Default)]
pub struct MarkdownOptions {
    /// Prefix for the element ids of interactive parts (copy buttons, links).
    /// Give every Markdown document on screen its own prefix (for example the
    /// message id) so ids never collide. Defaults to `"just-md"` when empty.
    pub id_prefix: String,
    /// Enables the per-code-block "复制" button. Without it no copy button is
    /// rendered (the UI never shows a dead control).
    pub on_copy_code: Option<CopyCodeCallback>,
    /// Makes safe-scheme links clickable. Without it links render as quiet
    /// non-interactive text.
    pub on_link_click: Option<LinkClickCallback>,
}

impl MarkdownOptions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the element-id prefix (message id / entry id).
    pub fn with_id_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.id_prefix = prefix.into();
        self
    }

    /// Enable the code-block copy button with the given callback.
    pub fn on_copy_code(mut self, callback: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_copy_code = Some(Rc::new(callback));
        self
    }

    /// Enable clickable links with the given callback.
    pub fn on_link_click(mut self, callback: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_link_click = Some(Rc::new(callback));
        self
    }

    fn prefix(&self) -> &str {
        if self.id_prefix.is_empty() { "just-md" } else { self.id_prefix.as_str() }
    }
}

/// Only `http`, `https` and `mailto` links are ever made clickable. Everything
/// else (JavaScript URLs, data URLs, local files, unknown schemes) is rendered as
/// plain text and is never passed to a callback.
pub fn is_safe_url(url: &str) -> bool {
    let lowered = url.trim().to_ascii_lowercase();
    lowered.starts_with("http://") || lowered.starts_with("https://") || lowered.starts_with("mailto:")
}

/// Size and weight of a Markdown heading (1..=6). All sizes stay >= 12 px; the
/// level clamps to 1..=6. Pure helper so tests can assert the hierarchy without a window.
pub fn heading_style(theme: &Theme, level: u8) -> TextStyle {
    let t = theme.typography;
    let c = theme.colors;
    match level.clamp(1, 6) {
        1 => TextStyle { size: t.xl, weight: FontWeight::SEMIBOLD, color: c.text_primary },
        2 => TextStyle { size: t.lg, weight: FontWeight::SEMIBOLD, color: c.text_primary },
        3 => TextStyle { size: t.base, weight: FontWeight::SEMIBOLD, color: c.text_primary },
        4 => TextStyle { size: t.sm, weight: FontWeight::SEMIBOLD, color: c.text_primary },
        5 => TextStyle { size: t.sm, weight: FontWeight::MEDIUM, color: c.text_secondary },
        _ => TextStyle { size: t.xs, weight: FontWeight::SEMIBOLD, color: c.text_secondary },
    }
}

/// Font size of fenced code text: monospace, still >= 12 px.
pub fn code_text_size(theme: &Theme) -> Pixels {
    theme.typography.sm
}

/// Font size of an inline code span.
pub fn inline_code_text_size(theme: &Theme) -> Pixels {
    theme.typography.xs
}

/// Render a whole document to one GPUI element (a vertical column of blocks).
pub fn render_markdown(doc: &MarkdownDocument, theme: &Theme, options: &MarkdownOptions) -> AnyElement {
    render_blocks(&doc.blocks, theme, options)
}

/// Render a list of blocks to one GPUI element. Useful for streaming: pass the
/// blocks of the latest [`crate::parse`] result on every update.
pub fn render_blocks(blocks: &[Block], theme: &Theme, options: &MarkdownOptions) -> AnyElement {
    let next_id = Cell::new(0usize);
    let ctx = Ctx { theme, options, next_id: &next_id, quote: false };
    let mut root = div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .gap(theme.spacing.sm)
        .font(fonts::ui_font())
        .text_size(theme.text_style(TextRole::Body).size)
        .text_color(theme.colors.text_primary);
    for block in blocks {
        root = root.child(render_block(block, &ctx));
    }
    root.into_any_element()
}

struct Ctx<'a> {
    theme: &'a Theme,
    options: &'a MarkdownOptions,
    next_id: &'a Cell<usize>,
    quote: bool,
}

impl Ctx<'_> {
    fn take_id(&self, kind: &str) -> String {
        let index = self.next_id.get();
        self.next_id.set(index + 1);
        format!("{}-{kind}-{index}", self.options.prefix())
    }

    fn nested_quote(&self) -> Self {
        Ctx { theme: self.theme, options: self.options, next_id: self.next_id, quote: true }
    }
}

#[derive(Clone, Copy)]
struct RunStyle {
    size: Pixels,
    weight: FontWeight,
    color: Rgba,
    italic: bool,
    strike: bool,
    underline: bool,
    align: Alignment,
}

impl RunStyle {
    fn from_body(theme: &Theme, ctx: &Ctx) -> Self {
        let body = theme.text_style(TextRole::Body);
        RunStyle {
            size: body.size,
            weight: body.weight,
            color: if ctx.quote { theme.colors.text_secondary } else { body.color },
            italic: false,
            strike: false,
            underline: false,
            align: Alignment::None,
        }
    }

    fn from_heading(theme: &Theme, level: u8) -> Self {
        let style = heading_style(theme, level);
        RunStyle {
            size: style.size,
            weight: style.weight,
            color: style.color,
            italic: false,
            strike: false,
            underline: false,
            align: Alignment::None,
        }
    }

    fn line_height(self) -> Pixels {
        px(self.size.as_f32() * 1.55)
    }
}

fn text_run(text: &str, style: RunStyle, mono: bool) -> Div {
    let mut el = div()
        .text_size(style.size)
        .font_weight(style.weight)
        .text_color(style.color)
        .line_height(style.line_height())
        .when(style.italic, |s| s.italic())
        .when(style.strike, |s| s.line_through())
        .when(style.underline, |s| s.underline())
        .when(style.align == Alignment::Center, |s| s.text_center())
        .when(style.align == Alignment::Right, |s| s.text_right());
    el = if mono { el.font(fonts::mono_font()) } else { el.font(fonts::ui_font()) };
    el.child(text.to_string())
}

fn inline_row() -> Div {
    div().flex().flex_wrap().items_center().w_full().min_w_0()
}

fn push_inlines(mut row: Div, inlines: &[Inline], ctx: &Ctx, style: RunStyle, allow_breaks: bool) -> Div {
    let theme = ctx.theme;
    for inline in inlines {
        match inline {
            Inline::Text(text) => {
                if !text.is_empty() {
                    row = row.child(text_run(text, style, false));
                }
            }
            Inline::Code(code) => {
                let size = inline_code_text_size(theme);
                let el = div()
                    .px(px(4.0))
                    .py(px(1.0))
                    .rounded(theme.radii.xs)
                    .border_1()
                    .border_color(theme.colors.border)
                    .bg(theme.colors.surface_muted)
                    .font(fonts::mono_font())
                    .text_size(size)
                    .text_color(theme.colors.text_primary)
                    .line_height(px(size.as_f32() * 1.5))
                    .child(code.clone());
                row = row.child(el);
            }
            Inline::Bold(inner) => {
                let mut next = style;
                next.weight = FontWeight::SEMIBOLD;
                row = push_inlines(row, inner, ctx, next, allow_breaks);
            }
            Inline::Italic(inner) => {
                let mut next = style;
                next.italic = true;
                row = push_inlines(row, inner, ctx, next, allow_breaks);
            }
            Inline::BoldItalic(inner) => {
                let mut next = style;
                next.italic = true;
                next.weight = FontWeight::SEMIBOLD;
                row = push_inlines(row, inner, ctx, next, allow_breaks);
            }
            Inline::Strikethrough(inner) => {
                let mut next = style;
                next.strike = true;
                row = push_inlines(row, inner, ctx, next, allow_breaks);
            }
            Inline::SoftBreak | Inline::HardBreak => {
                if allow_breaks {
                    let height = if matches!(inline, Inline::HardBreak) { 2.0 } else { 0.0 };
                    // A full-width zero-content item forces a wrap; the next run starts on
                    // a fresh line and real newlines in the source stay visible.
                    row = row.child(div().w_full().h(px(height)));
                } else {
                    row = row.child(text_run(" ", style, false));
                }
            }
            Inline::Link { inlines, url, title: _ } => {
                row = push_link(row, inlines, url, ctx, style);
            }
            Inline::Image { alt, url, title: _ } => {
                let label =
                    if alt.trim().is_empty() { "[图片]".to_string() } else { format!("[图片：{alt}]") };
                let mut image_style = style;
                let clickable = is_safe_url(url) && ctx.options.on_link_click.is_some();
                image_style.color = if clickable { theme.colors.accent } else { theme.colors.text_secondary };
                image_style.underline = clickable;
                if clickable {
                    row = push_clickable_label(row, &label, url, ctx, image_style);
                } else {
                    row = row.child(text_run(&label, image_style, false));
                }
            }
        }
    }
    row
}

fn push_link(mut row: Div, inlines: &[Inline], url: &str, ctx: &Ctx, style: RunStyle) -> Div {
    let theme = ctx.theme;
    let clickable = is_safe_url(url) && ctx.options.on_link_click.is_some();
    let mut link_style = style;
    link_style.underline = true;
    link_style.color = if clickable { theme.colors.accent } else { theme.colors.text_secondary };
    let inner = push_inlines(div().flex().items_center().flex_wrap(), inlines, ctx, link_style, false);
    if clickable {
        let id = ctx.take_id("link");
        let url_owned = url.to_string();
        let callback = ctx.options.on_link_click.clone();
        let colors = theme.colors;
        let el = div()
            .id(SharedString::from(id))
            .flex()
            .cursor_pointer()
            .rounded(theme.radii.xs)
            .hover(move |s| s.bg(colors.hover))
            .child(inner)
            .on_click(move |_event, window, cx| {
                if let Some(callback) = &callback {
                    callback(&url_owned, window, cx);
                }
            });
        row = row.child(el);
    } else {
        row = row.child(inner);
    }
    row
}

fn push_clickable_label(mut row: Div, label: &str, url: &str, ctx: &Ctx, style: RunStyle) -> Div {
    let theme = ctx.theme;
    let id = ctx.take_id("link");
    let url_owned = url.to_string();
    let callback = ctx.options.on_link_click.clone();
    let colors = theme.colors;
    let el = div()
        .id(SharedString::from(id))
        .flex()
        .cursor_pointer()
        .rounded(theme.radii.xs)
        .text_decoration_color(colors.accent)
        .hover(move |s| s.bg(colors.hover))
        .child(text_run(label, style, false))
        .on_click(move |_event, window, cx| {
            if let Some(callback) = &callback {
                callback(&url_owned, window, cx);
            }
        });
    row = row.child(el);
    row
}

fn render_block(block: &Block, ctx: &Ctx) -> AnyElement {
    let theme = ctx.theme;
    match block {
        Block::Heading { level, inlines } => {
            let style = RunStyle::from_heading(theme, *level);
            let row = push_inlines(inline_row(), inlines, ctx, style, false);
            row.w_full().min_w_0().into_any_element()
        }
        Block::Paragraph { inlines } => {
            let style = RunStyle::from_body(theme, ctx);
            let row = push_inlines(inline_row(), inlines, ctx, style, true);
            row.w_full().min_w_0().into_any_element()
        }
        Block::List { ordered, start, items } => render_list(*ordered, *start, items, ctx),
        Block::TaskList { items } => render_task_list(items, ctx),
        Block::CodeBlock { language, code } => render_code_block(language.as_deref(), code, ctx),
        Block::Quote { blocks } => {
            let quote_ctx = ctx.nested_quote();
            let mut inner = div().flex().flex_col().flex_1().min_w_0().gap(theme.spacing.xs);
            for child in blocks {
                inner = inner.child(render_block(child, &quote_ctx));
            }
            div()
                .flex()
                .w_full()
                .min_w_0()
                .pl(theme.spacing.lg)
                .border_l_2()
                .border_color(theme.colors.border_strong)
                .child(inner)
                .into_any_element()
        }
        Block::Table { alignments, headers, rows } => render_table(alignments, headers, rows, ctx),
        Block::Rule => div().w_full().h(px(1.0)).bg(theme.colors.border).into_any_element(),
    }
}

fn render_list_row(theme: &Theme, marker: AnyElement, blocks: &[Block], ctx: &Ctx) -> Div {
    let mut content = div().flex().flex_col().flex_1().min_w_0().gap(theme.spacing.xs);
    for block in blocks {
        content = content.child(render_block(block, ctx));
    }
    div()
        .flex()
        .items_start()
        .w_full()
        .min_w_0()
        .gap(theme.spacing.sm)
        .child(div().flex_none().flex().justify_end().child(marker))
        .child(content)
}

fn render_list(ordered: bool, start: u64, items: &[ListItem], ctx: &Ctx) -> AnyElement {
    let theme = ctx.theme;
    let mut col = div().flex().flex_col().w_full().min_w_0().gap(theme.spacing.xs);
    let body = theme.text_style(TextRole::Body);
    let marker_style = RunStyle {
        size: body.size,
        weight: FontWeight::NORMAL,
        color: theme.colors.text_secondary,
        italic: false,
        strike: false,
        underline: false,
        align: Alignment::None,
    };
    for (index, item) in items.iter().enumerate() {
        let marker: AnyElement = if let Some(checked) = item.checked {
            render_checkbox(theme, checked)
        } else if ordered {
            text_run(&format!("{}.\u{a0}", start.saturating_add(index as u64)), marker_style, false)
                .into_any_element()
        } else {
            text_run("•\u{a0}", marker_style, false).into_any_element()
        };
        col = col.child(render_list_row(theme, marker, &item.blocks, ctx));
    }
    col.into_any_element()
}

fn render_task_list(items: &[TaskItem], ctx: &Ctx) -> AnyElement {
    let theme = ctx.theme;
    let mut col = div().flex().flex_col().w_full().min_w_0().gap(theme.spacing.xs);
    for item in items {
        let marker = render_checkbox(theme, item.checked);
        col = col.child(render_list_row(theme, marker, &item.blocks, ctx));
    }
    col.into_any_element()
}

fn render_checkbox(theme: &Theme, checked: bool) -> AnyElement {
    let c = theme.colors;
    let mut box_el = div()
        .flex_none()
        .mt(px(3.0))
        .w(px(16.0))
        .h(px(16.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme.radii.xs)
        .border_1()
        .border_color(if checked { c.accent } else { c.border_strong })
        .bg(if checked { c.accent } else { c.surface });
    if checked {
        box_el = box_el.child(
            icons::icon_sized(Icon::Check, px(icons::ICON_SIZE_SMALL)).text_color(c.accent_foreground),
        );
    }
    box_el.into_any_element()
}

fn render_code_block(language: Option<&str>, code: &str, ctx: &Ctx) -> AnyElement {
    let theme = ctx.theme;
    let c = theme.colors;
    let caption = theme.text_style(TextRole::Caption);
    let label = language.unwrap_or("text");
    let mut card = div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .rounded(theme.radii.md)
        .border_1()
        .border_color(c.border)
        .bg(c.surface_muted)
        .overflow_hidden();
    let mut header = div()
        .flex()
        .items_center()
        .justify_between()
        .w_full()
        .px(theme.spacing.md)
        .py(theme.spacing.xs)
        .bg(c.surface_muted)
        .border_b_1()
        .border_color(c.border)
        .child(
            div()
                .text_size(caption.size)
                .line_height(px(18.0))
                .text_color(c.text_secondary)
                .font(fonts::ui_font())
                .child(label.to_string()),
        );
    if let Some(callback) = ctx.options.on_copy_code.clone() {
        let id = ctx.take_id("copy");
        let code_owned = code.to_string();
        let button = div()
            .id(SharedString::from(id))
            .flex()
            .items_center()
            .gap(theme.spacing.xs)
            .px(theme.spacing.sm)
            .py(px(2.0))
            .rounded(theme.radii.sm)
            .cursor_pointer()
            .hover(move |s| s.bg(c.hover))
            .child(
                icons::icon_sized(Icon::Copy, px(icons::ICON_SIZE_SMALL))
                    .flex_none()
                    .text_color(c.text_secondary),
            )
            .child(
                div()
                    .text_size(caption.size)
                    .line_height(px(18.0))
                    .text_color(c.text_secondary)
                    .font(fonts::ui_font())
                    .child("复制"),
            )
            .on_click(move |_event, window, cx| callback(&code_owned, window, cx));
        header = header.child(button);
    }
    card = card.child(header);
    let size = code_text_size(theme);
    card = card.child(
        div()
            .w_full()
            .min_w_0()
            .px(theme.spacing.md)
            .py(theme.spacing.sm)
            .font(fonts::mono_font())
            .text_size(size)
            .line_height(px(size.as_f32() * 1.6))
            .text_color(c.text_primary)
            .whitespace_normal()
            .child(code.to_string()),
    );
    card.into_any_element()
}

fn render_table(
    alignments: &[Alignment],
    headers: &[Vec<Inline>],
    rows: &[Vec<Vec<Inline>>],
    ctx: &Ctx,
) -> AnyElement {
    let theme = ctx.theme;
    let columns = headers.len();
    if columns == 0 {
        return div().into_any_element();
    }
    let mut table = div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .rounded(theme.radii.md)
        .border_1()
        .border_color(theme.colors.border)
        .overflow_hidden();
    let mut header_row = div()
        .flex()
        .items_start()
        .w_full()
        .min_w_0()
        .bg(theme.colors.surface_muted)
        .border_b_1()
        .border_color(theme.colors.border);
    for (column, cell) in headers.iter().enumerate() {
        let align = alignments.get(column).copied().unwrap_or(Alignment::None);
        header_row = header_row.child(render_table_cell(cell, align, ctx, true, column + 1 == columns));
    }
    table = table.child(header_row);
    for (row_index, row) in rows.iter().enumerate() {
        let mut row_el = div()
            .flex()
            .items_start()
            .w_full()
            .min_w_0()
            .when(row_index + 1 < rows.len(), |s| s.border_b_1().border_color(theme.colors.border));
        for column in 0..columns {
            let align = alignments.get(column).copied().unwrap_or(Alignment::None);
            let empty: &[Inline] = &[];
            let cell: &[Inline] = row.get(column).map(|cell| cell.as_slice()).unwrap_or(empty);
            row_el = row_el.child(render_table_cell(cell, align, ctx, false, column + 1 == columns));
        }
        table = table.child(row_el);
    }
    table.into_any_element()
}

fn render_table_cell(
    inlines: &[Inline],
    align: Alignment,
    ctx: &Ctx,
    is_header: bool,
    last_column: bool,
) -> AnyElement {
    let theme = ctx.theme;
    let body = theme.text_style(TextRole::Body);
    let style = RunStyle {
        size: body.size,
        weight: if is_header { FontWeight::SEMIBOLD } else { FontWeight::NORMAL },
        color: body.color,
        italic: false,
        strike: false,
        underline: false,
        align,
    };
    let mut row = push_inlines(inline_row(), inlines, ctx, style, true);
    row = row
        .when(align == Alignment::Center, |s| s.justify_center())
        .when(align == Alignment::Right, |s| s.justify_end());
    let mut cell = div()
        .flex_1()
        .min_w_0()
        .px(theme.spacing.md)
        .py(theme.spacing.sm)
        .when(!last_column, |s| s.border_r_1().border_color(theme.colors.border));
    cell = if is_header { cell.bg(theme.colors.surface_muted) } else { cell };
    cell.child(row).into_any_element()
}
