//! Renderer contract tests: token sizes, URL safety, options and GPUI element construction.
//!
//! GPUI cannot lay out elements without a window (the `gpui::test` harness needs the
//! `test-support` feature and crates that are not in Cargo.lock), so these tests build
//! real element trees with `render_markdown` / `render_blocks` / `render_source` and
//! assert the pure contracts (sizes, colours, URL safety, options) around them. A real
//! window check is listed as untested in `docs/acceptance/27-design-markdown.md`.

use std::cell::Cell;
use std::rc::Rc;

use gpui::AnyElement;
use gpui::px;
use just_markdown::{
    Alignment, Block, MarkdownDocument, MarkdownOptions, code_text_size, heading_style,
    inline_code_text_size, is_safe_url, parse, render_blocks, render_markdown, render_source,
};
use just_ui::theme::{Theme, ThemeMode};

const SAMPLE: &str = "# 标题一\n\n正文 **粗体** *斜体* ***粗斜*** ~~删除~~ `代码` [链接](https://example.com) <https://auto.example> ![图](https://example.com/a.png)\n\n- 项目\n  - 嵌套\n\n1. 一\n2. 二\n\n- [ ] 待办\n- [x] 完成\n\n> 引用一\n>\n> 引用二\n>\n> - 引用列表\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n~~~\nplain\n~~~\n\n| 左 | 中 | 右 | 无 |\n| :--- | :---: | ---: | --- |\n| a | b | c | d |\n\n---\n\n    indented code\n\n<script>alert(1)</script>\n";

#[test]
fn heading_and_code_sizes_stay_at_least_twelve_px_in_both_themes() {
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let theme = Theme::for_mode(mode);
        let sizes: Vec<_> = (1..=6u8).map(|level| heading_style(&theme, level).size).collect();
        for size in &sizes {
            assert!(*size >= px(12.0), "{mode:?}: heading size {size:?} must be >= 12px");
        }
        // Hierarchy is non-increasing from h1 to h6 and strictly falls across the main steps.
        assert!(sizes[0] > sizes[1]);
        assert!(sizes[1] > sizes[2]);
        assert!(sizes[2] > sizes[3]);
        assert!(sizes[3] >= sizes[4]);
        assert!(sizes[4] > sizes[5]);
        // Out-of-range levels clamp to 1..=6 instead of panicking.
        assert_eq!(heading_style(&theme, 0).size, sizes[0]);
        assert_eq!(heading_style(&theme, 200).size, sizes[5]);
        assert!(code_text_size(&theme) >= px(12.0));
        assert!(inline_code_text_size(&theme) >= px(12.0));
    }
}

#[test]
fn only_http_https_and_mailto_urls_are_clickable() {
    for safe in
        ["http://example.com", "https://example.com/a?b=1#c", "HTTPS://EXAMPLE.COM", "mailto:dev@example.com"]
    {
        assert!(is_safe_url(safe), "{safe} should be safe");
    }
    for unsafe_url in [
        "javascript:alert(1)",
        "JaVaScRiPt:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "vbscript:msgbox(1)",
        "file:///C:/Windows/win.ini",
        "ftp://example.com/x",
        "/relative/path",
        "#anchor",
        "",
    ] {
        assert!(!is_safe_url(unsafe_url), "{unsafe_url} must not be clickable");
    }
}

#[test]
fn options_default_is_static_and_builders_store_callbacks() {
    let options = MarkdownOptions::default();
    assert!(options.on_copy_code.is_none());
    assert!(options.on_link_click.is_none());
    assert!(options.id_prefix.is_empty());

    let options =
        MarkdownOptions::new().with_id_prefix("msg-1").on_copy_code(|_, _, _| {}).on_link_click(|_, _, _| {});
    assert_eq!(options.id_prefix, "msg-1");
    assert!(options.on_copy_code.is_some());
    assert!(options.on_link_click.is_some());
    // Options are cheap to clone so a view can keep a template and add ids per message.
    let cloned = options.clone();
    assert_eq!(cloned.id_prefix, "msg-1");
    assert!(cloned.on_copy_code.is_some());
    assert!(cloned.on_link_click.is_some());
}

#[test]
fn sample_document_covers_every_block_kind() {
    let doc = parse(SAMPLE);
    let mut heading = 0;
    let mut paragraph = 0;
    let mut list = 0;
    let mut task = 0;
    let mut code = 0;
    let mut quote = 0;
    let mut table = 0;
    let mut rule = 0;
    for block in &doc.blocks {
        match block {
            Block::Heading { .. } => heading += 1,
            Block::Paragraph { .. } => paragraph += 1,
            Block::List { .. } => list += 1,
            Block::TaskList { .. } => task += 1,
            Block::CodeBlock { .. } => code += 1,
            Block::Quote { .. } => quote += 1,
            Block::Table { .. } => table += 1,
            Block::Rule => rule += 1,
        }
    }
    assert_eq!(heading, 1);
    assert!(paragraph >= 2, "body + script paragraph");
    assert!(list >= 2, "unordered + ordered list");
    assert_eq!(task, 1);
    assert_eq!(code, 3, "fenced rust + tilde fence + indented code");
    assert_eq!(quote, 1);
    assert_eq!(table, 1);
    assert_eq!(rule, 1);
}

#[test]
fn render_markdown_builds_an_element_tree_for_every_block_kind_in_both_themes() {
    let doc = parse(SAMPLE);
    for theme in [Theme::light(), Theme::dark()] {
        // Static default options: no copy button, no clickable links, no image fetch.
        let static_options = MarkdownOptions::default();
        let element: AnyElement = render_markdown(&doc, &theme, &static_options);
        drop(element);
        let element: AnyElement = render_blocks(&doc.blocks, &theme, &static_options);
        drop(element);

        // Interactive options compile with real callbacks and produce the same tree.
        let copies: Rc<Cell<u32>> = Rc::new(Cell::new(0));
        let links: Rc<Cell<u32>> = Rc::new(Cell::new(0));
        let copy_counter = copies.clone();
        let link_counter = links.clone();
        let options = MarkdownOptions::new()
            .with_id_prefix("test-msg")
            .on_copy_code(move |code, _window, _cx| {
                let _ = code.len();
                copy_counter.set(copy_counter.get() + 1);
            })
            .on_link_click(move |url, _window, _cx| {
                let _ = url.len();
                link_counter.set(link_counter.get() + 1);
            });
        let element: AnyElement = render_markdown(&doc, &theme, &options);
        drop(element);
        let element: AnyElement = render_source(SAMPLE, &theme, &options);
        drop(element);
    }
}

#[test]
fn renderer_handles_empty_partial_and_hostile_documents() {
    let samples = [
        "",
        "``",
        "```rust\nlet x = 1;",
        "**未闭合",
        "- [ ] 待办",
        "> 只有引用",
        "<script>alert(1)</script>",
        "![图](https://example.com/a.png)",
        "| a | b |\n| --- | --- |",
        "[链接](javascript:alert(1))",
    ];
    for theme in [Theme::light(), Theme::dark()] {
        let options = MarkdownOptions::new()
            .with_id_prefix("smoke")
            .on_copy_code(|_, _, _| {})
            .on_link_click(|_, _, _| {});
        let element: AnyElement = render_markdown(&MarkdownDocument::default(), &theme, &options);
        drop(element);
        for sample in samples {
            let doc = parse(sample);
            let element: AnyElement = render_markdown(&doc, &theme, &options);
            drop(element);
            let element: AnyElement = render_markdown(&doc, &theme, &MarkdownOptions::default());
            drop(element);
        }
    }
}

#[test]
fn plain_text_flattens_all_blocks_and_keeps_visible_text() {
    let doc = parse(SAMPLE);
    let text = doc.to_plain_text();
    for needle in [
        "标题一",
        "正文 粗体 斜体 粗斜 删除 代码 链接 https://auto.example 图",
        "项目",
        "嵌套",
        "一",
        "二",
        "待办",
        "完成",
        "引用一",
        "引用二",
        "引用列表",
        "fn main() {",
        "println!(\"hi\");",
        "plain",
        "左 | 中 | 右 | 无",
        "a | b | c | d",
        "indented code",
        "<script>alert(1)</script>",
    ] {
        assert!(text.contains(needle), "plain text should contain {needle:?}\n---\n{text}");
    }
    // Markup characters are not part of the plain text.
    assert!(!text.contains("**"));
    assert!(!text.contains("```"));
    assert!(!text.contains("[链接]("));
}

#[test]
fn alignment_parses_gfm_delimiter_cells() {
    assert_eq!(Alignment::from_delimiter_cell(":---"), Some(Alignment::Left));
    assert_eq!(Alignment::from_delimiter_cell(":---:"), Some(Alignment::Center));
    assert_eq!(Alignment::from_delimiter_cell("---:"), Some(Alignment::Right));
    assert_eq!(Alignment::from_delimiter_cell("---"), Some(Alignment::None));
    assert_eq!(Alignment::from_delimiter_cell(":-:"), Some(Alignment::Center));
    assert_eq!(Alignment::from_delimiter_cell(" :--- "), Some(Alignment::Left));
    assert_eq!(Alignment::from_delimiter_cell(""), None);
    assert_eq!(Alignment::from_delimiter_cell(":"), None);
    assert_eq!(Alignment::from_delimiter_cell("--x"), None);
    assert_eq!(Alignment::from_delimiter_cell("text"), None);
}
