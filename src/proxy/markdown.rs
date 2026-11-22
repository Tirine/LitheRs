//! Minimal Markdown parsing for chat display: code fences, inline code,
//! bold, and dash lists. egui-free so the parser is unit-testable without a
//! UI. Rendering is the UI's job; this module only turns text into a small
//! block/span tree.

/// Inline span within a paragraph.
#[derive(Debug, Clone, PartialEq)]
pub enum Span {
    Text(String),
    InlineCode(String),
    Bold(String),
}

/// A top-level content block.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Paragraph(Vec<Span>),
    /// Fenced code block: language (may be empty) and verbatim code.
    CodeBlock {
        lang: String,
        code: String,
    },
    /// Dash-list item (plain text, no nested markup).
    ListItem(String),
    /// ATX heading: level (1-6) and inline spans.
    Heading {
        level: u8,
        spans: Vec<Span>,
    },
}

/// Parse `text` into blocks. Fenced code blocks (` ``` `) are extracted
/// verbatim; other lines become paragraphs or list items with inline spans.
pub fn parse(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut lines = text.lines().peekable();

    while let Some(line) = lines.next() {
        if is_fence(line) {
            let lang = line.trim().trim_start_matches('`').trim().to_string();
            let mut code = String::new();
            for l in lines.by_ref() {
                if is_fence(l) {
                    break;
                }
                code.push_str(l);
                code.push('\n');
            }
            blocks.push(Block::CodeBlock { lang, code });
            continue;
        }

        if let Some(heading) = parse_heading(line) {
            blocks.push(heading);
            continue;
        }

        let trimmed = line.trim_start();
        if let Some(item) = trimmed.strip_prefix("- ") {
            blocks.push(Block::ListItem(item.to_string()));
            continue;
        }

        let spans = parse_inline(line);
        if !spans.is_empty() {
            blocks.push(Block::Paragraph(spans));
        }
    }

    blocks
}

/// Parse an ATX heading line (`#` through `######`). Requires at least one
/// whitespace separator between the hashes and the text, so `#Title` stays a
/// paragraph; an empty heading (e.g. `# `) is not a heading either.
fn parse_heading(line: &str) -> Option<Block> {
    let trimmed = line.trim_start();
    let hashes = trimmed.bytes().take_while(|b| *b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after = &trimmed[hashes..];
    if after.is_empty() || !after.starts_with(char::is_whitespace) {
        return None;
    }
    let text = after.trim();
    if text.is_empty() {
        return None;
    }
    Some(Block::Heading {
        level: hashes as u8,
        spans: parse_inline(text),
    })
}

fn is_fence(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("```") || t.starts_with("~~~")
}

/// Split one line into `Text` / `InlineCode` / `Bold` spans. Handles
/// backtick code, `**bold**`, and `*italic*` (rendered as bold too, to stay
/// minimal). Nested markup inside code is not parsed.
fn parse_inline(line: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut rest = line;
    let mut pending = String::new();

    while !rest.is_empty() {
        if let Some(idx) = rest.find('`') {
            if idx > 0 {
                pending.push_str(&rest[..idx]);
            }
            flush(&mut pending, &mut spans);
            let after = &rest[idx + 1..];
            if let Some(end) = after.find('`') {
                spans.push(Span::InlineCode(after[..end].to_string()));
                rest = &after[end + 1..];
            } else {
                pending.push_str(&rest[idx..]);
                rest = "";
            }
            continue;
        }
        if let Some(idx) = rest.find("**") {
            if idx > 0 {
                pending.push_str(&rest[..idx]);
            }
            flush(&mut pending, &mut spans);
            let after = &rest[idx + 2..];
            if let Some(end) = after.find("**") {
                spans.push(Span::Bold(after[..end].to_string()));
                rest = &after[end + 2..];
            } else {
                pending.push_str(&rest[idx..]);
                rest = "";
            }
            continue;
        }
        if let Some(idx) = rest.find('*') {
            if idx > 0 {
                pending.push_str(&rest[..idx]);
            }
            flush(&mut pending, &mut spans);
            let after = &rest[idx + 1..];
            if let Some(end) = after.find('*') {
                spans.push(Span::Bold(after[..end].to_string()));
                rest = &after[end + 1..];
            } else {
                pending.push_str(&rest[idx..]);
                rest = "";
            }
            continue;
        }
        // No markup left; consume the remainder.
        pending.push_str(rest);
        rest = "";
    }
    flush(&mut pending, &mut spans);
    spans
}

fn flush(pending: &mut String, spans: &mut Vec<Span>) {
    if !pending.is_empty() {
        spans.push(Span::Text(std::mem::take(pending)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_code_blocks() {
        let blocks = parse("before\n```rust\nlet x = 1;\n```\nafter");
        assert_eq!(blocks.len(), 3);
        assert_eq!(
            blocks[1],
            Block::CodeBlock {
                lang: "rust".to_string(),
                code: "let x = 1;\n".to_string(),
            }
        );
    }

    #[test]
    fn unclosed_fence_consumes_remaining_lines_as_code() {
        assert_eq!(
            parse("before\n```rust\nlet x = 1;\nafter"),
            vec![
                Block::Paragraph(vec![Span::Text("before".to_string())]),
                Block::CodeBlock {
                    lang: "rust".to_string(),
                    code: "let x = 1;\nafter\n".to_string(),
                },
            ]
        );
    }

    #[test]
    fn code_fence_without_language() {
        let blocks = parse("```\nhello\n```");
        assert_eq!(
            blocks[0],
            Block::CodeBlock {
                lang: String::new(),
                code: "hello\n".to_string(),
            }
        );
    }

    #[test]
    fn inline_code_and_bold() {
        let blocks = parse("use `std::fs` and **carefully**");
        assert_eq!(
            blocks[0],
            Block::Paragraph(vec![
                Span::Text("use ".to_string()),
                Span::InlineCode("std::fs".to_string()),
                Span::Text(" and ".to_string()),
                Span::Bold("carefully".to_string()),
            ])
        );
    }

    #[test]
    fn dash_lists_become_items() {
        let blocks = parse("- first\n- second");
        assert_eq!(
            blocks,
            vec![
                Block::ListItem("first".to_string()),
                Block::ListItem("second".to_string()),
            ]
        );
    }

    #[test]
    fn headings_of_each_level() {
        for (line, level) in [
            ("# A", 1),
            ("## B", 2),
            ("### C", 3),
            ("#### D", 4),
            ("##### E", 5),
            ("###### F", 6),
        ] {
            assert_eq!(
                parse(line),
                vec![Block::Heading {
                    level,
                    spans: vec![Span::Text(
                        line.split_whitespace().nth(1).unwrap().to_string()
                    )],
                }]
            );
        }
    }

    #[test]
    fn heading_parses_inline_spans() {
        assert_eq!(
            parse("## Use `std::fs` **carefully**"),
            vec![Block::Heading {
                level: 2,
                spans: vec![
                    Span::Text("Use ".to_string()),
                    Span::InlineCode("std::fs".to_string()),
                    Span::Text(" ".to_string()),
                    Span::Bold("carefully".to_string()),
                ],
            }]
        );
    }

    #[test]
    fn not_headings_stay_paragraphs() {
        // No space after the hash, more than six hashes, empty heading, and
        // a hash-free line all fall through to paragraph handling.
        assert_eq!(
            parse("#Title\n####### deep\n# \nplain"),
            vec![
                Block::Paragraph(vec![Span::Text("#Title".to_string())]),
                Block::Paragraph(vec![Span::Text("####### deep".to_string())]),
                Block::Paragraph(vec![Span::Text("# ".to_string())]),
                Block::Paragraph(vec![Span::Text("plain".to_string())]),
            ]
        );
    }

    #[test]
    fn empty_input_yields_no_blocks() {
        assert!(parse("").is_empty());
        assert!(parse("\n").is_empty());
    }
}
