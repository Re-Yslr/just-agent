//! Inline parser coverage: code spans, emphasis, strike, links, autolinks, images, escapes, HTML safety.

use just_markdown::{Block, Inline, parse, parse_inlines};

fn para(source: &str) -> Vec<Inline> {
    let doc = parse(source);
    assert_eq!(doc.blocks.len(), 1, "expected one block for {source:?}, got {:?}", doc.blocks);
    match doc.blocks.into_iter().next() {
        Some(Block::Paragraph { inlines }) => inlines,
        other => panic!("expected paragraph for {source:?}, got {other:?}"),
    }
}

fn text(value: &str) -> Inline {
    Inline::Text(value.to_string())
}

#[test]
fn inline_code_spans() {
    assert_eq!(parse_inlines("`code`"), vec![Inline::Code("code".to_string())]);
    assert_eq!(
        parse_inlines("before `a + b` after"),
        vec![text("before "), Inline::Code("a + b".to_string()), text(" after")]
    );
    // Double-backtick span can contain a single backtick.
    assert_eq!(parse_inlines("``a ` b``"), vec![Inline::Code("a ` b".to_string())]);
    // One leading+trailing space is stripped, but all-space content is kept.
    assert_eq!(parse_inlines("` code `"), vec![Inline::Code("code".to_string())]);
    assert_eq!(parse_inlines("`  `"), vec![Inline::Code("  ".to_string())]);
    // No backslash escapes or emphasis inside code.
    assert_eq!(parse_inlines("`a\\*b*`"), vec![Inline::Code("a\\*b*".to_string())]);
    // An unmatched backtick stays literal.
    assert_eq!(parse_inlines("`abc"), vec![text("`abc")]);
    // A newline inside a code span becomes a space.
    assert_eq!(para("`a\nb`"), vec![Inline::Code("a b".to_string())]);
}

#[test]
fn bold_italic_bold_italic_and_nesting() {
    assert_eq!(parse_inlines("**粗体**"), vec![Inline::Bold(vec![text("粗体")])]);
    assert_eq!(parse_inlines("__粗体__"), vec![Inline::Bold(vec![text("粗体")])]);
    assert_eq!(parse_inlines("*斜体*"), vec![Inline::Italic(vec![text("斜体")])]);
    assert_eq!(parse_inlines("_斜体_"), vec![Inline::Italic(vec![text("斜体")])]);
    assert_eq!(parse_inlines("***粗斜***"), vec![Inline::BoldItalic(vec![text("粗斜")])]);
    assert_eq!(parse_inlines("___粗斜___"), vec![Inline::BoldItalic(vec![text("粗斜")])]);
    assert_eq!(
        parse_inlines("**粗 *斜* 粗**"),
        vec![Inline::Bold(vec![text("粗 "), Inline::Italic(vec![text("斜")]), text(" 粗")])]
    );
    assert_eq!(
        parse_inlines("a *b **c** d* e"),
        vec![
            text("a "),
            Inline::Italic(vec![text("b "), Inline::Bold(vec![text("c")]), text(" d")]),
            text(" e")
        ]
    );
    // Underscores inside words do not open emphasis.
    assert_eq!(parse_inlines("foo_bar_baz"), vec![text("foo_bar_baz")]);
    assert_eq!(parse_inlines("_snake_case_"), vec![Inline::Italic(vec![text("snake_case")])]);
    // Spaces after an opener mean literal asterisks (e.g. multiplication).
    assert_eq!(parse_inlines("2 * 3 * 4"), vec![text("2 * 3 * 4")]);
    // Unmatched markers stay literal and nothing is dropped.
    assert_eq!(parse_inlines("*a"), vec![text("*a")]);
    assert_eq!(parse_inlines("**a*"), vec![text("**a*")]);
    assert_eq!(parse_inlines("a ** b"), vec![text("a ** b")]);
}

#[test]
fn strikethrough_and_literal_tilde() {
    assert_eq!(parse_inlines("~~删除~~"), vec![Inline::Strikethrough(vec![text("删除")])]);
    assert_eq!(
        parse_inlines("~~**粗**~~"),
        vec![Inline::Strikethrough(vec![Inline::Bold(vec![text("粗")])])]
    );
    assert_eq!(parse_inlines("~单个~与~~~三个~~~"), vec![text("~单个~与~~~三个~~~")]);
    assert_eq!(parse_inlines("~~未闭合"), vec![text("~~未闭合")]);
}

#[test]
fn links_with_titles_nested_formatting_and_parentheses() {
    assert_eq!(
        parse_inlines("[文档](https://example.com \"标题\")"),
        vec![Inline::Link {
            inlines: vec![text("文档")],
            url: "https://example.com".to_string(),
            title: Some("标题".to_string()),
        }]
    );
    match parse_inlines("[**粗** 说明](https://example.com/path_(x))").into_iter().next() {
        Some(Inline::Link { inlines, url, title }) => {
            assert_eq!(inlines, vec![Inline::Bold(vec![text("粗")]), text(" 说明")]);
            assert_eq!(url, "https://example.com/path_(x)");
            assert_eq!(title, None);
        }
        other => panic!("expected link, got {other:?}"),
    }
    match parse_inlines("[a [b] c](https://e.com)").into_iter().next() {
        Some(Inline::Link { inlines, url, .. }) => {
            assert_eq!(inlines, vec![text("a [b] c")]);
            assert_eq!(url, "https://e.com");
        }
        other => panic!("expected link, got {other:?}"),
    }
    // Angle-bracket destinations and single-quoted titles are accepted.
    match parse_inlines("[x](<https://example.com/a b> 't')").into_iter().next() {
        Some(Inline::Link { url, title, .. }) => {
            assert_eq!(url, "https://example.com/a b");
            assert_eq!(title.as_deref(), Some("t"));
        }
        other => panic!("expected link, got {other:?}"),
    }
}

#[test]
fn malformed_links_stay_literal_text() {
    assert_eq!(parse_inlines("[not a link"), vec![text("[not a link")]);
    assert_eq!(parse_inlines("[text] (url)"), vec![text("[text] (url)")]);
    assert_eq!(parse_inlines("[text]()"), vec![text("[text]()")]);
    assert_eq!(
        parse_inlines("[](url)"),
        vec![Inline::Link { inlines: vec![], url: "url".to_string(), title: None }]
    );
    assert_eq!(parse_inlines("[text](url junk)"), vec![text("[text](url junk)")]);
}

#[test]
fn autolinks_for_https_mailto_and_email_but_not_html() {
    assert_eq!(
        parse_inlines("<https://example.com/a?b=1>"),
        vec![Inline::Link {
            inlines: vec![text("https://example.com/a?b=1")],
            url: "https://example.com/a?b=1".to_string(),
            title: None,
        }]
    );
    assert_eq!(
        parse_inlines("<mailto:dev@example.com>"),
        vec![Inline::Link {
            inlines: vec![text("dev@example.com")],
            url: "mailto:dev@example.com".to_string(),
            title: None,
        }]
    );
    assert_eq!(
        parse_inlines("<dev@example.com>"),
        vec![Inline::Link {
            inlines: vec![text("dev@example.com")],
            url: "mailto:dev@example.com".to_string(),
            title: None,
        }]
    );
    // Not an autolink: raw HTML, an unknown scheme, or text with spaces.
    assert_eq!(parse_inlines("<b>粗</b>"), vec![text("<b>粗</b>")]);
    assert_eq!(parse_inlines("<javascript:alert(1)>"), vec![text("<javascript:alert(1)>")]);
    assert_eq!(parse_inlines("<not a link>"), vec![text("<not a link>")]);
}

#[test]
fn image_syntax_is_parsed_but_never_fetched() {
    assert_eq!(
        parse_inlines("![示例](https://example.com/a.png \"图\")"),
        vec![Inline::Image {
            alt: "示例".to_string(),
            url: "https://example.com/a.png".to_string(),
            title: Some("图".to_string()),
        }]
    );
    assert_eq!(
        parse_inlines("前 ![**粗** 图](x.png) 后"),
        vec![
            text("前 "),
            Inline::Image { alt: "**粗** 图".to_string(), url: "x.png".to_string(), title: None },
            text(" 后"),
        ]
    );
    // A bare exclamation mark is literal.
    assert_eq!(parse_inlines("这是 ! 号"), vec![text("这是 ! 号")]);
}

#[test]
fn backslash_escapes_for_ascii_punctuation_only() {
    assert_eq!(parse_inlines("\\*不是斜体\\*"), vec![text("*不是斜体*")]);
    assert_eq!(parse_inlines("a \\| b"), vec![text("a | b")]);
    assert_eq!(parse_inlines("\\# 不是标题"), vec![text("# 不是标题")]);
    assert_eq!(parse_inlines("\\`不是代码\\`"), vec![text("`不是代码`")]);
    // A backslash before a non-punctuation character stays literal.
    assert_eq!(parse_inlines("\\\\ 路径 \\a"), vec![text("\\ 路径 \\a")]);
    assert_eq!(parse_inlines("结尾\\"), vec![text("结尾\\")]);
}

#[test]
fn raw_html_and_scripts_are_plain_text_never_interpreted() {
    let source = "<script>alert('xss')</script>";
    assert_eq!(para(source), vec![text(source)]);

    let source = "<img src=x onerror=alert(1)>";
    assert_eq!(para(source), vec![text(source)]);

    let source = "<div onclick=\"evil()\">点击</div> 之后 **粗体**";
    assert_eq!(
        para(source),
        vec![text("<div onclick=\"evil()\">点击</div> 之后 "), Inline::Bold(vec![text("粗体")])]
    );

    // No variant interprets HTML: every block is a paragraph of inline text/markup nodes.
    let doc = parse("<b>x</b>\n\n<iframe src=https://e.com></iframe>");
    assert_eq!(doc.blocks.len(), 2);
    for block in &doc.blocks {
        assert!(matches!(block, Block::Paragraph { .. }));
    }
    assert_eq!(doc.to_plain_text(), "<b>x</b>\n<iframe src=https://e.com></iframe>");
}

#[test]
fn javascript_links_are_parsed_verbatim_so_the_renderer_can_reject_them() {
    match parse_inlines("[点我](javascript:alert(1))").into_iter().next() {
        Some(Inline::Link { url, .. }) => assert_eq!(url, "javascript:alert(1)"),
        other => panic!("expected link, got {other:?}"),
    }
}

#[test]
fn inline_hard_break_from_two_spaces_and_backslash_within_text() {
    // Covered again at the block level to ensure the inline layer emits HardBreak.
    assert_eq!(parse_inlines("a  \nb"), vec![text("a"), Inline::HardBreak, text("b")]);
    assert_eq!(parse_inlines("a\\\nb"), vec![text("a"), Inline::HardBreak, text("b")]);
}
