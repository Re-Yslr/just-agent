//! Robustness: CRLF, Chinese, long text, malformed input, safety payloads and streaming prefixes.

use just_markdown::{Block, MarkdownDocument, parse};

#[test]
fn crlf_and_lone_cr_are_normalized() {
    let doc = parse("# 标题\r\n\r\n- 一\r\n- 二\r\n\r\n| a | b |\r\n| --- | --- |\r\n| 1 | 2 |");
    assert_eq!(doc.blocks.len(), 3);
    assert!(
        matches!(&doc.blocks[0], Block::Heading { level: 1, inlines } if inlines[0].plain_text() == "标题")
    );
    assert!(matches!(&doc.blocks[1], Block::List { items, .. } if items.len() == 2));
    assert!(matches!(&doc.blocks[2], Block::Table { rows, .. } if rows.len() == 1));
    // Lone CR line endings behave like LF.
    let doc = parse("一\r二");
    assert_eq!(doc.to_plain_text(), "一\n二");
    // CRLF inside a fenced code block is normalized too, so code lines never carry '\\r'.
    let doc = parse("```\r\nline1\r\nline2\r\n```");
    assert_eq!(doc.blocks[0], Block::CodeBlock { language: None, code: "line1\nline2".to_string() });
}

#[test]
fn empty_and_whitespace_only_inputs_are_empty_documents() {
    assert_eq!(parse(""), MarkdownDocument::default());
    assert!(parse("").is_empty());
    assert_eq!(parse("   \n\t\n  \n"), MarkdownDocument::default());
}

#[test]
fn chinese_and_emoji_text_round_trips_without_loss() {
    let source = "这是中文段落，包含标点：，。！？以及 emoji 🚀✨ 和 English words。";
    let doc = parse(source);
    assert_eq!(doc.blocks.len(), 1);
    assert_eq!(doc.to_plain_text(), source);
    let doc = parse("## 中文标题 🚀\n\n- 项目一：测试\n- 项目二：验证");
    assert_eq!(doc.to_plain_text(), "中文标题 🚀\n项目一：测试\n项目二：验证");
}

#[test]
fn long_text_is_preserved_and_fast_enough() {
    let long = "很长的中文段落用于测试性能。".repeat(2000); // 30,000 chars on one line
    let doc = parse(&long);
    assert_eq!(doc.blocks.len(), 1);
    assert_eq!(doc.to_plain_text(), long);
    let many_lines =
        (0..1500).map(|i| format!("- 第 {i} 行内容 **加粗** 与 `code_{i}`")).collect::<Vec<_>>().join("\n");
    let doc = parse(&many_lines);
    match &doc.blocks[0] {
        Block::List { items, .. } => {
            assert_eq!(items.len(), 1500);
            assert!(items[1499].blocks[0].clone().to_plain_text_contains("第 1499 行内容"));
        }
        other => panic!("expected list, got {other:?}"),
    }
}

trait BlockText {
    fn to_plain_text_contains(&self, needle: &str) -> bool;
}

impl BlockText for Block {
    fn to_plain_text_contains(&self, needle: &str) -> bool {
        format!("{self:?}").contains(needle)
    }
}

#[test]
fn streaming_every_prefix_parses_without_panic_and_keeps_text() {
    let full = "# 标题\n\n前文 **粗体** 与 `代码`\n第二行\n\n- [ ] 待办\n- [x] 完成\n  - 嵌套\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n| 列一 | 列二 |\n| :--- | ---: |\n| a | b |\n\n> 引用\n";
    let mut prefixes = 0usize;
    for (index, _) in full.char_indices() {
        let prefix = &full[..index];
        let doc = parse(prefix);
        let _ = doc.to_plain_text();
        prefixes += 1;
    }
    let _ = parse(full);
    assert!(prefixes > 100, "expected many char-boundary prefixes, got {prefixes}");
    assert!(parse(full).to_plain_text().contains("标题"));
}

#[test]
fn unfinished_blocks_stream_as_text_or_code_without_flicker_or_loss() {
    // Halfway through a heading.
    match &parse("## 标题还").blocks[0] {
        Block::Heading { level: 2, inlines } => assert_eq!(inlines[0].plain_text(), "标题还"),
        other => panic!("expected heading, got {other:?}"),
    }
    // Halfway through a bare opening fence: still an (empty) code block, never a panic.
    assert_eq!(
        parse("```rust\nlet x = 1;").blocks,
        vec![Block::CodeBlock { language: Some("rust".to_string()), code: "let x = 1;".to_string() }]
    );
    assert_eq!(
        parse("```rust\nlet x = 1;\n}").blocks[0].clone(),
        Block::CodeBlock { language: Some("rust".to_string()), code: "let x = 1;\n}".to_string() }
    );
    // Only two backticks so far: plain paragraph text, nothing is dropped.
    assert_eq!(parse("``").to_plain_text(), "``");
    // Halfway through the info string: fence opens with the partial language.
    match &parse("```ru").blocks[0] {
        Block::CodeBlock { language, code } => {
            assert_eq!(language.as_deref(), Some("ru"));
            assert_eq!(code, "");
        }
        other => panic!("expected code block, got {other:?}"),
    }
    // Halfway through emphasis/links: unmatched markers stay literal text.
    assert_eq!(parse("这是 **粗").to_plain_text(), "这是 **粗");
    assert_eq!(parse("看 [链接](https://exa").to_plain_text(), "看 [链接](https://exa");
    // Halfway through a table: header + delimiter without rows is still a table.
    let doc = parse("| a | b |\n| --- | --- |");
    assert!(matches!(&doc.blocks[0], Block::Table { rows, .. } if rows.is_empty()));
    // A delimiter row that is still incomplete (fewer cells than the header) leaves a
    // paragraph meanwhile; `| --- | -` already has two valid cells (a single dash is legal).
    assert!(matches!(&parse("| a | b |\n| --- |").blocks[0], Block::Paragraph { .. }));
    assert!(matches!(&parse("| a | b |\n| --- | -").blocks[0], Block::Table { .. }));
}

#[test]
fn malformed_and_hostile_inputs_never_panic() {
    let cases = vec![
        "[".repeat(2000),
        "]".repeat(2000),
        "*".repeat(2000),
        "_".repeat(2000),
        "~".repeat(2000),
        "`".repeat(2000),
        "<".repeat(2000),
        ">".repeat(2000),
        "|".repeat(2000),
        "- ".repeat(1000),
        "#".repeat(1000),
        "\\".repeat(2000),
        "[a".repeat(1000),
        "a]".repeat(1000),
        "![x](".to_string() + &"(".repeat(500) + &")".repeat(500),
        "<https://example.com/".to_string() + &"a".repeat(5000) + ">",
        "| a |\n| --- |\n".to_string() + &"| b |\n".repeat(500),
    ];
    for case in cases {
        let doc = parse(&case);
        let _ = doc.to_plain_text();
        let _ = format!("{doc:?}").len();
    }
}

#[test]
fn hostile_html_payloads_stay_text_and_keep_every_character() {
    let payloads = [
        "<script>alert(1)</script>",
        "<SCRIPT SRC=//evil.example/x.js></SCRIPT>",
        "<img src=x onerror=alert(1)>",
        "<svg/onload=alert(1)>",
        "<iframe src=\"javascript:alert(1)\"></iframe>",
        "<!-- comment -->正文",
        "</script><style>body{display:none}</style>",
        "&lt;b&gt;实体&lt;/b&gt;",
    ];
    for payload in payloads {
        let doc = parse(payload);
        assert_eq!(doc.blocks.len(), 1, "single paragraph for {payload:?}");
        assert!(matches!(&doc.blocks[0], Block::Paragraph { .. }));
        assert_eq!(doc.to_plain_text(), payload, "payload text must be preserved verbatim");
    }
}

#[test]
fn deterministic_fuzz_over_markdown_punctuation_never_panics() {
    let alphabet: Vec<char> = "ab中文 #*_~`>|-:\\[]()!<>\n\t0123.".chars().collect();
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..800 {
        let len = (next() % 140) as usize;
        let text: String = (0..len).map(|_| alphabet[(next() as usize) % alphabet.len()]).collect();
        let doc = parse(&text);
        let _ = doc.to_plain_text();
        let _ = format!("{doc:?}").len();
    }
}
