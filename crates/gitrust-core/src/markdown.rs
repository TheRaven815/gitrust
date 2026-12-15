//! Bounded GFM parsing for the desktop file preview.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use pulldown_cmark::{BlockQuoteKind, Event, Options, Parser, Tag, TagEnd};
use unicode_width::UnicodeWidthStr;

use crate::highlight::{SyntaxHighlightConfig, SyntaxTokenSpan, highlight_code_snippet};
use crate::platform::resolve_existing_inside_root;

#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Inline {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
    pub image: Option<String>,
    pub local_image: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub enum Block {
    Heading {
        level: u8,
        anchor: String,
        text: Vec<Inline>,
    },
    Text {
        text: Vec<Inline>,
        prefix: String,
        quote: Option<String>,
    },
    Code {
        language: String,
        text: String,
        tokens: Vec<Vec<SyntaxTokenSpan>>,
    },
    Table(Table),
    Rule,
}

#[derive(Debug, Clone, Copy)]
pub enum CellAlignment {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone)]
pub struct Table {
    pub rows: Vec<Vec<Vec<Inline>>>,
    pub widths: Vec<usize>,
    pub alignments: Vec<CellAlignment>,
}

#[derive(Debug, Clone, Default)]
pub struct Document {
    pub blocks: Vec<Block>,
    pub truncated: bool,
}

pub fn is_markdown_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["md", "markdown", "mdx"]
                .iter()
                .any(|value| ext.eq_ignore_ascii_case(value))
        })
}

pub fn decode_anchor(anchor: &str) -> std::borrow::Cow<'_, str> {
    percent_encoding::percent_decode_str(anchor).decode_utf8_lossy()
}

#[allow(clippy::too_many_lines)]
pub fn parse_document(source: &str, dark: bool) -> Document {
    const MAX_BYTES: usize = 512 * 1024;
    const MAX_BLOCKS: usize = 3000;
    let end = crate::highlight::floor_char_boundary(source, MAX_BYTES);
    let mut doc = Document {
        blocks: Vec::new(),
        truncated: end < source.len(),
    };
    let mut inline = Inline::default();
    let mut bold_depth: u8 = 0;
    let mut italic_depth: u8 = 0;
    let mut strike_depth: u8 = 0;
    let mut image_had_text = false;
    let mut image_title: Option<String> = None;
    let mut text = Vec::new();
    let mut prefix = String::new();
    let mut lists = Vec::new();
    let mut quotes = Vec::new();
    let mut heading = None;
    let mut anchors = HashMap::<String, usize>::new();
    let mut code: Option<(String, String)> = None;
    let mut table = None::<Table>;
    let mut row = Vec::new();
    let mut deadline: Option<Instant> = None;
    let flush_text = |blocks: &mut Vec<Block>,
                      text: &mut Vec<Inline>,
                      prefix: &mut String,
                      quotes: &[Option<BlockQuoteKind>]| {
        if text.is_empty() {
            return;
        }
        let quote = quotes.last().map(|kind| {
            match kind {
                Some(BlockQuoteKind::Note) => "NOTE",
                Some(BlockQuoteKind::Tip) => "TIP",
                Some(BlockQuoteKind::Important) => "IMPORTANT",
                Some(BlockQuoteKind::Warning) => "WARNING",
                Some(BlockQuoteKind::Caution) => "CAUTION",
                None => "",
            }
            .to_owned()
        });
        blocks.push(Block::Text {
            text: std::mem::take(text),
            prefix: std::mem::take(prefix),
            quote,
        });
    };
    let options = Options::ENABLE_GFM
        | Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_HEADING_ATTRIBUTES;
    for event in Parser::new_ext(&source[..end], options) {
        if doc.blocks.len() >= MAX_BLOCKS {
            doc.truncated = true;
            break;
        }
        match event {
            Event::Start(Tag::Heading { level, id, .. }) => {
                flush_text(&mut doc.blocks, &mut text, &mut prefix, &quotes);
                heading = Some((level as u8, id.map(pulldown_cmark::CowStr::into_string)));
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                flush_text(&mut doc.blocks, &mut text, &mut prefix, &quotes);
                code = Some((
                    match kind {
                        pulldown_cmark::CodeBlockKind::Fenced(info) => {
                            info.split_whitespace().next().unwrap_or("").to_owned()
                        }
                        pulldown_cmark::CodeBlockKind::Indented => String::new(),
                    },
                    String::new(),
                ));
            }
            Event::Start(Tag::List(start)) => {
                flush_text(&mut doc.blocks, &mut text, &mut prefix, &quotes);
                lists.push(start);
            }
            Event::Start(Tag::Item) => {
                flush_text(&mut doc.blocks, &mut text, &mut prefix, &quotes);
                prefix = "  ".repeat(lists.len().saturating_sub(1));
                if let Some(Some(next)) = lists.last_mut() {
                    let _ = write!(prefix, "{next}. ");
                    *next = next.saturating_add(1);
                } else {
                    prefix.push_str("• ");
                }
            }
            Event::Start(Tag::BlockQuote(kind)) => {
                flush_text(&mut doc.blocks, &mut text, &mut prefix, &quotes);
                quotes.push(kind);
            }
            Event::Start(Tag::Strong) => {
                bold_depth = bold_depth.saturating_add(1);
                inline.bold = true;
            }
            Event::Start(Tag::Emphasis) => {
                italic_depth = italic_depth.saturating_add(1);
                inline.italic = true;
            }
            Event::Start(Tag::Strikethrough) => {
                strike_depth = strike_depth.saturating_add(1);
                inline.strike = true;
            }
            Event::Start(Tag::Link { dest_url, .. }) => inline.link = Some(dest_url.into_string()),
            Event::Start(Tag::Image {
                dest_url, title, ..
            }) => {
                inline.image = Some(dest_url.into_string());
                image_title = (!title.is_empty()).then(|| title.into_string());
                image_had_text = false;
            }
            Event::Start(Tag::Table(alignments)) => {
                flush_text(&mut doc.blocks, &mut text, &mut prefix, &quotes);
                table = Some(Table {
                    rows: Vec::new(),
                    widths: vec![4; alignments.len()],
                    alignments: alignments
                        .into_iter()
                        .map(|alignment| match alignment {
                            pulldown_cmark::Alignment::Center => CellAlignment::Center,
                            pulldown_cmark::Alignment::Right => CellAlignment::Right,
                            _ => CellAlignment::Left,
                        })
                        .collect(),
                });
            }
            Event::Text(value) => {
                if let Some((_, content)) = &mut code {
                    content.push_str(&value);
                } else {
                    if inline.image.is_some() {
                        image_had_text = true;
                    }
                    text.push(Inline {
                        text: value.into_string(),
                        ..inline.clone()
                    });
                }
            }
            Event::Code(value) => {
                if inline.image.is_some() {
                    image_had_text = true;
                }
                text.push(Inline {
                    text: value.into_string(),
                    code: true,
                    ..inline.clone()
                });
            }
            Event::SoftBreak | Event::HardBreak => text.push(Inline {
                text: if matches!(event, Event::HardBreak) {
                    "\n"
                } else {
                    " "
                }
                .into(),
                ..inline.clone()
            }),
            Event::TaskListMarker(checked) => {
                prefix.push_str(if checked { "☑ " } else { "☐ " });
            }
            Event::Rule => {
                flush_text(&mut doc.blocks, &mut text, &mut prefix, &quotes);
                doc.blocks.push(Block::Rule);
            }
            Event::End(TagEnd::Strong) => {
                bold_depth = bold_depth.saturating_sub(1);
                inline.bold = bold_depth > 0;
            }
            Event::End(TagEnd::Emphasis) => {
                italic_depth = italic_depth.saturating_sub(1);
                inline.italic = italic_depth > 0;
            }
            Event::End(TagEnd::Strikethrough) => {
                strike_depth = strike_depth.saturating_sub(1);
                inline.strike = strike_depth > 0;
            }
            Event::End(TagEnd::Link) => inline.link = None,
            Event::End(TagEnd::Image) => {
                if !image_had_text
                    && code.is_none()
                    && let Some(url) = &inline.image
                {
                    let label = image_title
                        .take()
                        .filter(|t| !t.trim().is_empty())
                        .or_else(|| {
                            url.split(['?', '#'])
                                .next()
                                .and_then(|p| p.rsplit('/').next())
                                .filter(|name| !name.is_empty())
                                .map(ToOwned::to_owned)
                        })
                        .unwrap_or_else(|| "image".to_owned());
                    text.push(Inline {
                        text: format!("[{label}]"),
                        ..inline.clone()
                    });
                }
                inline.image = None;
                image_title = None;
                image_had_text = false;
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush_text(&mut doc.blocks, &mut text, &mut prefix, &quotes);
                quotes.pop();
            }
            Event::End(TagEnd::Paragraph | TagEnd::Item) => {
                flush_text(&mut doc.blocks, &mut text, &mut prefix, &quotes);
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some((level, explicit)) = heading.take() {
                    let title = text
                        .iter()
                        .map(|inline| inline.text.as_str())
                        .collect::<String>();
                    let base = explicit.unwrap_or_else(|| {
                        title
                            .trim()
                            .to_lowercase()
                            .chars()
                            .filter_map(|c| {
                                if c.is_alphanumeric() || matches!(c, '_' | '-') {
                                    Some(c)
                                } else if c.is_whitespace() {
                                    Some('-')
                                } else {
                                    None
                                }
                            })
                            .collect()
                    });
                    let count = anchors.entry(base.clone()).or_default();
                    let anchor = if *count == 0 {
                        base
                    } else {
                        format!("{base}-{count}")
                    };
                    *count += 1;
                    doc.blocks.push(Block::Heading {
                        level,
                        anchor,
                        text: std::mem::take(&mut text),
                    });
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((language, text)) = code.take() {
                    let tokens = if language.is_empty() {
                        Vec::new()
                    } else {
                        let highlight_deadline = *deadline.get_or_insert_with(|| {
                            crate::highlight::warm_syntax_assets();
                            Instant::now() + Duration::from_millis(400)
                        });
                        let budget = highlight_deadline
                            .saturating_duration_since(Instant::now())
                            .as_millis() as u64;
                        if budget == 0 {
                            Vec::new()
                        } else {
                            highlight_code_snippet(
                                &language,
                                &text,
                                dark,
                                SyntaxHighlightConfig {
                                    total_budget_ms: budget,
                                    ..SyntaxHighlightConfig::default()
                                },
                            )
                            .lines
                        }
                    };
                    doc.blocks.push(Block::Code {
                        language,
                        text,
                        tokens,
                    });
                }
            }
            Event::End(TagEnd::TableCell) => row.push(std::mem::take(&mut text)),
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                if let Some(table) = &mut table
                    && table.rows.len() < 1000
                {
                    for (cell, width) in row.iter().zip(&mut table.widths) {
                        let units = cell.iter().map(|span| span.text.width()).sum::<usize>();
                        *width = (*width).max(units.min(50));
                    }
                    table.rows.push(std::mem::take(&mut row));
                } else {
                    row.clear();
                    doc.truncated = true;
                }
            }
            Event::End(TagEnd::Table) => {
                if let Some(table) = table.take() {
                    doc.blocks.push(Block::Table(table));
                }
            }
            _ => {}
        }
    }
    doc
}

/// Resolve a URL relative to the Markdown source, confined to its working tree.
pub fn resolve_repo_link(root: &Path, source: &str, url: &str) -> Option<(String, PathBuf)> {
    let path = url.split(['#', '?']).next()?;
    let path = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .ok()?;
    if path.is_empty() || path.contains([':', '\\', '\0']) || path.starts_with("//") {
        return None;
    }
    let mut relative = if path.starts_with('/') {
        PathBuf::new()
    } else {
        Path::new(source).parent()?.to_path_buf()
    };
    for component in Path::new(path.trim_start_matches('/')).components() {
        match component {
            Component::ParentDir if !relative.pop() => return None,
            Component::ParentDir | Component::CurDir => {}
            Component::Normal(name) => relative.push(name),
            _ => return None,
        }
    }
    let relative = relative.to_str()?.replace('\\', "/");
    let resolved = resolve_existing_inside_root(root, &relative).ok()?;
    // Recheck the canonical name so a symlink cannot alias Git internals.
    let canonical_root = std::fs::canonicalize(root).ok()?;
    let canonical_rel = resolved.strip_prefix(canonical_root).ok()?.to_str()?;
    crate::platform::validate_worktree_relative_path(canonical_rel).ok()?;
    Some((relative, resolved))
}

pub fn load_document(root: &Path, source_path: &str, source: &str, dark: bool) -> Document {
    let mut document = parse_document(source, dark);
    let resolve_images = |spans: &mut Vec<Inline>| {
        for inline in spans {
            let Some(url) = &inline.image else {
                continue;
            };
            let Some((_, path)) = resolve_repo_link(root, source_path, url) else {
                continue;
            };
            let is_supported = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ["png", "jpg", "jpeg", "gif", "webp"]
                        .iter()
                        .any(|value| ext.eq_ignore_ascii_case(value))
                });
            if is_supported
                && path
                    .metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.len() <= 8 * 1024 * 1024)
            {
                inline.local_image = Some(path);
            }
        }
    };
    for block in &mut document.blocks {
        match block {
            Block::Heading { text, .. } | Block::Text { text, .. } => resolve_images(text),
            Block::Table(table) => table.rows.iter_mut().flatten().for_each(resolve_images),
            Block::Code { .. } | Block::Rule => {}
        }
    }
    document
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_gfm_list_numbers_inline_styles_callouts_and_table_cells() {
        let document = parse_document(
            "# Başlık\n\n3. **bold**\n4. ~~old~~\n\n> [!TIP]\n> [link](guide.md)\n\n| Name | 値 |\n| --- | --- |\n| data | text |",
            true,
        );
        assert!(matches!(&document.blocks[0], Block::Heading { anchor, .. } if anchor == "başlık"));
        assert!(
            matches!(&document.blocks[1], Block::Text { prefix, text, .. } if prefix == "3. " && text[0].bold)
        );
        assert!(
            matches!(&document.blocks[2], Block::Text { prefix, text, .. } if prefix == "4. " && text[0].strike)
        );
        assert!(
            matches!(&document.blocks[3], Block::Text { quote, text, .. } if quote.as_deref() == Some("TIP") && text[0].link.as_deref() == Some("guide.md"))
        );
        assert!(
            matches!(&document.blocks[4], Block::Table(table) if table.rows.len() == 2 && table.rows[0][1][0].text == "値")
        );
    }

    #[test]
    fn handles_empty_alt_images_nested_lists_nested_styles_and_ambiguous_table_widths() {
        let src = "\
![](assets/logo.png)

![](assets/banner.png \"Banner Title\")

- parent
  - child
    - leaf

**a _b *c* d_**

| Col | Wide |
| --- | --- |
| •—… | 値 |
";
        let doc = parse_document(src, true);

        // 1. Empty-alt images must be emitted with placeholder text and preserved image URL.
        assert!(matches!(
            &doc.blocks[0],
            Block::Text { text, .. }
                if text.len() == 1
                    && text[0].image.as_deref() == Some("assets/logo.png")
                    && text[0].text == "[logo.png]"
        ));
        assert!(matches!(
            &doc.blocks[1],
            Block::Text { text, .. }
                if text.len() == 1
                    && text[0].image.as_deref() == Some("assets/banner.png")
                    && text[0].text == "[Banner Title]"
        ));

        // 2. Tight nested lists must flush parent items before entering child lists.
        assert!(matches!(
            &doc.blocks[2],
            Block::Text { prefix, text, .. } if prefix == "• " && text[0].text == "parent"
        ));
        assert!(matches!(
            &doc.blocks[3],
            Block::Text { prefix, text, .. } if prefix == "  • " && text[0].text == "child"
        ));
        assert!(matches!(
            &doc.blocks[4],
            Block::Text { prefix, text, .. } if prefix == "    • " && text[0].text == "leaf"
        ));

        // 3. Nested emphasis/strong (`**a _b *c* d_**`) must keep bold & italic on trailing `" d"`.
        let Block::Text { text: styled, .. } = &doc.blocks[5] else {
            panic!("expected styled paragraph at block 5");
        };
        let d_span = styled
            .iter()
            .find(|s| s.text.contains('d'))
            .expect("trailing 'd' span");
        assert!(d_span.bold, "bold should remain active after inner *c*");
        assert!(d_span.italic, "italic should remain active after inner *c*");

        // 4. Table widths use `width()`: ambiguous punctuation `•—…` has width 3 (clamped min 4),
        //    not 6 as `width_cjk()` would compute.
        let Block::Table(table) = &doc.blocks[6] else {
            panic!("expected table at block 6");
        };
        assert_eq!(table.widths[0], 4);
        assert_eq!(table.widths[1], 4);
    }
}
