//! Block-level parser coverage: headings, paragraphs, lists, tasks, quotes, code, tables, rules.

use just_markdown::{Alignment, Block, Inline, parse};

fn blocks(source: &str) -> Vec<Block> {
    parse(source).blocks
}

fn text(value: &str) -> Inline {
    Inline::Text(value.to_string())
}

#[test]
fn atx_headings_levels_one_to_six() {
    let doc = parse("# h1\n## h2\n### h3\n#### h4\n##### h5\n###### h6");
    assert_eq!(doc.blocks.len(), 6);
    for (index, block) in doc.blocks.iter().enumerate() {
        match block {
            Block::Heading { level, inlines } => {
                assert_eq!(*level, index as u8 + 1);
                assert_eq!(inlines, &vec![text(&format!("h{}", index + 1))]);
            }
            other => panic!("expected heading, got {other:?}"),
        }
    }
}

#[test]
fn heading_edge_cases() {
    // Seven hashes is not a heading; a hash without a space is not a heading either.
    assert_eq!(blocks("####### seven"), vec![Block::Paragraph { inlines: vec![text("####### seven")] }]);
    assert_eq!(blocks("#hashtag"), vec![Block::Paragraph { inlines: vec![text("#hashtag")] }]);
    // Optional closing hashes preceded by a space are removed, but a literal C# is kept.
    assert_eq!(blocks("## Title ##"), vec![Block::Heading { level: 2, inlines: vec![text("Title")] }]);
    assert_eq!(blocks("## C#"), vec![Block::Heading { level: 2, inlines: vec![text("C#")] }]);
    // Up to three leading spaces are allowed; four make indented code.
    assert_eq!(blocks("   # indented"), vec![Block::Heading { level: 1, inlines: vec![text("indented")] }]);
    // Chinese headings and inline formatting inside them.
    assert_eq!(
        blocks("# 设计 **系统** `1.0`"),
        vec![Block::Heading {
            level: 1,
            inlines: vec![
                text("设计 "),
                Inline::Bold(vec![text("系统")]),
                text(" "),
                Inline::Code("1.0".to_string()),
            ],
        }]
    );
    // An empty heading is still a heading.
    assert_eq!(blocks("###"), vec![Block::Heading { level: 3, inlines: vec![] }]);
}

#[test]
fn paragraphs_split_on_blank_lines_and_keep_soft_breaks() {
    let doc = parse("第一行\n第二行\n\n下一段");
    assert_eq!(
        doc.blocks,
        vec![
            Block::Paragraph { inlines: vec![text("第一行"), Inline::SoftBreak, text("第二行")] },
            Block::Paragraph { inlines: vec![text("下一段")] },
        ]
    );
}

#[test]
fn hard_breaks_from_two_spaces_and_trailing_backslash() {
    let doc = parse("a  \nb");
    assert_eq!(doc.blocks, vec![Block::Paragraph { inlines: vec![text("a"), Inline::HardBreak, text("b")] }]);

    let doc = parse("a\\\nb");
    assert_eq!(doc.blocks, vec![Block::Paragraph { inlines: vec![text("a"), Inline::HardBreak, text("b")] }]);

    // A single trailing space does not make a hard break, and it is dropped before the newline.
    let doc = parse("a \nb");
    assert_eq!(doc.blocks, vec![Block::Paragraph { inlines: vec![text("a"), Inline::SoftBreak, text("b")] }]);
}

#[test]
fn plain_text_keeps_internal_spaces_and_punctuation() {
    let doc = parse("a  b   c\t中文 ，。！");
    assert_eq!(doc.blocks, vec![Block::Paragraph { inlines: vec![text("a  b   c\t中文 ，。！")] }]);
    assert_eq!(doc.to_plain_text(), "a  b   c\t中文 ，。！");
}

#[test]
fn unordered_list_basic_and_nested_two_levels() {
    let doc = parse("- 一\n- 二\n  - 二点一\n  - 二点二\n- 三");
    let some_list = &doc.blocks[0];
    match some_list {
        Block::List { ordered, start, items } => {
            assert!(!ordered);
            assert_eq!(*start, 0);
            assert_eq!(items.len(), 3);
            assert_eq!(items[0].blocks, vec![Block::Paragraph { inlines: vec![text("一")] }]);
            // The second item carries a nested list.
            assert_eq!(items[1].blocks.len(), 2);
            assert!(matches!(items[1].blocks[0], Block::Paragraph { .. }));
            match &items[1].blocks[1] {
                Block::List { ordered: inner_ordered, items: inner_items, .. } => {
                    assert!(!inner_ordered);
                    assert_eq!(inner_items.len(), 2);
                    assert_eq!(
                        inner_items[0].blocks,
                        vec![Block::Paragraph { inlines: vec![text("二点一")] }]
                    );
                    assert_eq!(
                        inner_items[1].blocks,
                        vec![Block::Paragraph { inlines: vec![text("二点二")] }]
                    );
                }
                other => panic!("expected nested list, got {other:?}"),
            }
            assert_eq!(items[2].blocks, vec![Block::Paragraph { inlines: vec![text("三")] }]);
        }
        other => panic!("expected list, got {other:?}"),
    }
    // Markers -, + and * all work.
    for marker in ["-", "+", "*"] {
        let doc = parse(&format!("{marker} a\n{marker} b"));
        assert!(matches!(&doc.blocks[0], Block::List { ordered: false, items, .. } if items.len() == 2));
    }
}

#[test]
fn ordered_list_respects_start_number_and_nesting() {
    let doc = parse("3. 三\n4. 四\n   1. 四点一");
    match &doc.blocks[0] {
        Block::List { ordered, start, items } => {
            assert!(ordered);
            assert_eq!(*start, 3);
            assert_eq!(items.len(), 2);
            assert_eq!(items[0].blocks[0], Block::Paragraph { inlines: vec![text("三")] });
            assert!(matches!(items[1].blocks.get(1), Some(Block::List { ordered: true, start: 1, .. })));
        }
        other => panic!("expected ordered list, got {other:?}"),
    }
    // A ')' delimiter is accepted as an ordered marker too.
    let doc = parse("2) a\n3) b");
    assert!(matches!(&doc.blocks[0], Block::List { ordered: true, start: 2, items } if items.len() == 2));
}

#[test]
fn task_list_marks_checked_and_unchecked_items() {
    let doc = parse("- [ ] 待办\n- [x] 已完成\n- [X] 大写也算完成");
    match &doc.blocks[0] {
        Block::TaskList { items } => {
            assert_eq!(items.len(), 3);
            assert!(!items[0].checked);
            assert!(items[1].checked);
            assert!(items[2].checked);
            assert_eq!(items[0].blocks, vec![Block::Paragraph { inlines: vec![text("待办")] }]);
            assert_eq!(items[1].blocks, vec![Block::Paragraph { inlines: vec![text("已完成")] }]);
            assert_eq!(items[2].blocks, vec![Block::Paragraph { inlines: vec![text("大写也算完成")] }]);
        }
        other => panic!("expected task list, got {other:?}"),
    }
}

#[test]
fn task_marker_inside_a_mixed_list_is_preserved_per_item() {
    let doc = parse("- [ ] a\n- b");
    match &doc.blocks[0] {
        Block::List { ordered: false, items, .. } => {
            assert_eq!(items[0].checked, Some(false));
            assert_eq!(items[1].checked, None);
            assert_eq!(items[1].blocks, vec![Block::Paragraph { inlines: vec![text("b")] }]);
        }
        other => panic!("expected list, got {other:?}"),
    }
    // Brackets without a space are plain text, not a task marker.
    let doc = parse("- [ ]");
    match &doc.blocks[0] {
        Block::TaskList { items } => {
            assert!(!items[0].checked);
            assert!(items[0].blocks.is_empty());
        }
        other => panic!("expected task list, got {other:?}"),
    }
    let doc = parse("- [link](https://example.com)");
    assert!(matches!(&doc.blocks[0], Block::List { items, .. } if items[0].checked.is_none()));
}

#[test]
fn blockquote_can_hold_multiple_paragraphs_lists_and_nested_quotes() {
    let doc = parse("> 第一段\n>\n> 第二段\n>\n> - 列表项\n>\n> > 嵌套引用");
    match &doc.blocks[0] {
        Block::Quote { blocks } => {
            assert_eq!(blocks.len(), 4);
            assert_eq!(blocks[0], Block::Paragraph { inlines: vec![text("第一段")] });
            assert_eq!(blocks[1], Block::Paragraph { inlines: vec![text("第二段")] });
            assert!(matches!(&blocks[2], Block::List { .. }));
            match &blocks[3] {
                Block::Quote { blocks: inner } => {
                    assert_eq!(inner, &vec![Block::Paragraph { inlines: vec![text("嵌套引用")] }]);
                }
                other => panic!("expected nested quote, got {other:?}"),
            }
        }
        other => panic!("expected quote, got {other:?}"),
    }
}

#[test]
fn fenced_code_with_language_and_preserved_layout() {
    let source = "```rust\nfn main() {\n    let x = 1;\n\n    println!(\"{x}\");\n}\n```";
    let doc = parse(source);
    assert_eq!(doc.blocks.len(), 1);
    match &doc.blocks[0] {
        Block::CodeBlock { language, code } => {
            assert_eq!(language.as_deref(), Some("rust"));
            assert_eq!(code, "fn main() {\n    let x = 1;\n\n    println!(\"{x}\");\n}");
        }
        other => panic!("expected code block, got {other:?}"),
    }
}

#[test]
fn tilde_fence_extra_info_and_backtick_fence_containing_triple_backticks() {
    let doc = parse("~~~python title=demo\nprint(1)\n~~~");
    assert_eq!(
        doc.blocks[0],
        Block::CodeBlock { language: Some("python".to_string()), code: "print(1)".to_string() }
    );

    let source = "````md\n```rust\nlet x = 1;\n```\n````";
    assert_eq!(
        blocks(source),
        vec![Block::CodeBlock {
            language: Some("md".to_string()),
            code: "```rust\nlet x = 1;\n```".to_string()
        }]
    );
    // A closing fence may be longer and may carry trailing whitespace, but not info text.
    let doc = parse("```\na\n`````   \nafter? no, fenced ended\n````");
    match &doc.blocks[0] {
        Block::CodeBlock { language, code } => {
            assert_eq!(language.as_deref(), None);
            assert_eq!(code, "a");
        }
        other => panic!("expected code block, got {other:?}"),
    }
    // Backtick info strings containing a backtick are not a fence.
    let doc = parse("```a`b\nplain");
    assert!(matches!(&doc.blocks[0], Block::Paragraph { .. }));
}

#[test]
fn unclosed_fence_is_tolerated_and_runs_to_end_of_input() {
    let doc = parse("intro\n\n```json\n{\"a\": 1,");
    assert_eq!(doc.blocks.len(), 2);
    assert_eq!(
        doc.blocks[1],
        Block::CodeBlock { language: Some("json".to_string()), code: "{\"a\": 1,".to_string() }
    );
    // An empty unclosed fence is an empty code block, not a panic.
    assert_eq!(blocks("```"), vec![Block::CodeBlock { language: None, code: String::new() }]);
}

#[test]
fn indented_code_block_strips_four_spaces() {
    let doc = parse("    line 1\n\n    line 2\n        indented\ntext");
    assert_eq!(
        doc.blocks[0],
        Block::CodeBlock { language: None, code: "line 1\n\nline 2\n    indented".to_string() }
    );
    // The indented block ends at the first unindented line, which becomes a paragraph.
    assert!(
        matches!(doc.blocks.get(1), Some(Block::Paragraph { inlines }) if inlines == &vec![text("text")])
    );
}

#[test]
fn thematic_rules_variants() {
    for rule in ["---", "***", "___", "- - -", "  ***  ", "_________"] {
        assert_eq!(blocks(rule), vec![Block::Rule], "rule {rule:?}");
    }
    for not_rule in ["--", "**", "__", "- a -", "*** text"] {
        assert!(!matches!(blocks(not_rule).first(), Some(Block::Rule)), "{not_rule:?} is not a rule");
    }
}

#[test]
fn table_with_alignment_and_header() {
    let source = "| 名称 | 数量 | 价格 | 备注 |\n| :--- | ---: | :---: | --- |\n| 苹果 | 3 | 2.5 | 新鲜 |\n| 梨 | 10 | 1.2 | 甜 |";
    let doc = parse(source);
    match &doc.blocks[0] {
        Block::Table { alignments, headers, rows } => {
            assert_eq!(
                *alignments,
                vec![Alignment::Left, Alignment::Right, Alignment::Center, Alignment::None]
            );
            assert_eq!(headers.len(), 4);
            assert_eq!(headers[0], vec![text("名称")]);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0][0], vec![text("苹果")]);
            assert_eq!(rows[1][3], vec![text("甜")]);
        }
        other => panic!("expected table, got {other:?}"),
    }
}

#[test]
fn table_without_outer_pipes_and_escaped_pipe_in_cell() {
    let source = "a | b\n--- | ---\n`x \\| y` | **粗** \\| 斜";
    let doc = parse(source);
    match &doc.blocks[0] {
        Block::Table { alignments, headers, rows } => {
            assert_eq!(*alignments, vec![Alignment::None, Alignment::None]);
            assert_eq!(headers[0], vec![text("a")]);
            assert_eq!(rows.len(), 1);
            // `\|` inside inline code stays a literal pipe.
            assert_eq!(rows[0][0], vec![Inline::Code("x | y".to_string())]);
            assert_eq!(rows[0][1], vec![Inline::Bold(vec![text("粗")]), text(" | 斜")]);
        }
        other => panic!("expected table, got {other:?}"),
    }
}

#[test]
fn table_cells_are_padded_and_truncated_to_header_width() {
    let source = "| h1 | h2 | h3 |\n| --- | --- | --- |\n| a | b |\n| 1 | 2 | 3 | 4 |";
    let doc = parse(source);
    match &doc.blocks[0] {
        Block::Table { headers, rows, .. } => {
            assert_eq!(headers.len(), 3);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].len(), 3);
            assert!(rows[0][2].is_empty());
            assert_eq!(rows[1].len(), 3);
            assert_eq!(rows[1][2], vec![text("3")]);
        }
        other => panic!("expected table, got {other:?}"),
    }
}

#[test]
fn a_delimiter_row_with_wrong_column_count_falls_back_to_paragraph() {
    let doc = parse("a | b\n--- | --- | ---");
    assert!(matches!(&doc.blocks[0], Block::Paragraph { .. }));
    assert_eq!(doc.blocks.len(), 1);
    // No pipe in the header means no table.
    let doc = parse("header\n---");
    assert_eq!(doc.blocks, vec![Block::Paragraph { inlines: vec![text("header")] }, Block::Rule]);
    // A table ends at a blank line and the next paragraph is separate.
    let doc = parse("| a |\n| --- |\n| 1 |\n\nafter");
    assert_eq!(doc.blocks.len(), 2);
    assert!(matches!(doc.blocks[0], Block::Table { .. }));
    assert!(matches!(doc.blocks[1], Block::Paragraph { .. }));
}

#[test]
fn a_line_directly_after_a_table_is_a_single_cell_row_like_gfm() {
    // GFM breaks a table only on a blank line or another block-level structure.
    let doc = parse("| a | b |\n| --- | --- |\n| 1 | 2 |\nplain text");
    match &doc.blocks[0] {
        Block::Table { rows, .. } => {
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1][0], vec![text("plain text")]);
            assert!(rows[1][1].is_empty());
        }
        other => panic!("expected table, got {other:?}"),
    }
}

#[test]
fn unknown_block_syntax_degrades_to_paragraph_text() {
    let doc = parse("::: note\nunknown container\n:::");
    assert_eq!(
        doc.blocks,
        vec![Block::Paragraph {
            inlines: vec![
                text("::: note"),
                Inline::SoftBreak,
                text("unknown container"),
                Inline::SoftBreak,
                text(":::")
            ]
        }]
    );
}
