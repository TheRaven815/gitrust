use gitrust_core::markdown::{Block, CellAlignment, Document, Inline};
use gpui::{
    AnyElement, App, FontStyle, FontWeight, HighlightStyle, InteractiveElement, InteractiveText,
    IntoElement, ListState, ParentElement, StatefulInteractiveElement, StrikethroughStyle, Styled,
    StyledImage, StyledText, UnderlineStyle, Window, div, img, list, prelude::FluentBuilder, px,
};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::theme::active_palette;

pub(crate) type FollowLink = Rc<dyn Fn(&str, &mut Window, &mut App)>;

const COPY_FEEDBACK_DURATION: Duration = Duration::from_secs(2);

static LAST_COPIED_BLOCK: OnceLock<Mutex<Option<(u64, Instant)>>> = OnceLock::new();

fn mark_code_block_copied(key: u64) {
    let lock = LAST_COPIED_BLOCK.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = lock.lock() {
        *guard = Some((key, Instant::now()));
    }
}

fn is_code_block_recently_copied(key: u64) -> bool {
    let lock = LAST_COPIED_BLOCK.get_or_init(|| Mutex::new(None));
    lock.lock()
        .ok()
        .and_then(|guard| *guard)
        .is_some_and(|(k, at)| k == key && at.elapsed() < COPY_FEEDBACK_DURATION)
}

fn copy_block_key(index: usize, text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64 ^ (index as u64);
    for b in text.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

pub(crate) fn preview(
    document: Arc<Document>,
    state: ListState,
    follow: FollowLink,
) -> impl IntoElement {
    list(state, move |index, _window, _cx| {
        let Some(block) = document.blocks.get(index) else {
            return div().into_any_element();
        };
        render_markdown_block(block, index, 13.0, 12.0, follow.clone())
    })
    .flex_1()
    .min_w_0()
    .min_h_0()
}

/// Renders all blocks of a parsed Markdown [`Document`] into a compact vertical flex column
/// (suitable for scroll-bounded dialogs such as Updater release notes).
pub(crate) fn render_markdown_static(document: &Document, follow: &FollowLink) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .children(document.blocks.iter().enumerate().map(|(index, block)| {
            render_markdown_block(block, index + 10_000, 12.0, 2.0, follow.clone())
        }))
        .into_any_element()
}

#[allow(clippy::too_many_lines)]
fn render_markdown_block(
    block: &Block,
    index: usize,
    base_font_px: f32,
    pad_x: f32,
    follow: FollowLink,
) -> AnyElement {
    let palette = active_palette();
    let rendered = match block {
        Block::Heading { level, text, .. } => div()
            .pt(px(if base_font_px <= 12.0 { 5.0 } else { 8.0 }))
            .pb(px(2.0))
            .text_size(px(match level {
                1 => base_font_px + 8.0,
                2 => base_font_px + 4.0,
                _ => base_font_px + 1.5,
            }))
            .font_weight(FontWeight::BOLD)
            .child(rich(index, text, follow))
            .into_any_element(),
        Block::Text {
            text,
            prefix,
            quote,
        } => {
            let contents = rich(index, text, follow);
            if let Some(label) = quote {
                div()
                    .pl(px(10.0))
                    .border_l_1()
                    .border_color(palette.primary.gpui())
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .children((!label.is_empty()).then(|| {
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.primary.gpui())
                            .child(label.clone())
                    }))
                    .child(contents)
                    .into_any_element()
            } else if prefix.is_empty() {
                contents
            } else {
                div()
                    .flex()
                    .gap(px(5.0))
                    .child(div().flex_shrink_0().child(prefix.clone()))
                    .child(div().min_w_0().child(contents))
                    .into_any_element()
            }
        }
        Block::Code {
            language,
            text,
            tokens,
        } => {
            let copy = text.clone();
            let block_key = copy_block_key(index, text);
            let copied = is_code_block_recently_copied(block_key);
            let is_tr = gitrust_core::active_locale() == gitrust_core::Locale::Tr;
            let mut offset: usize = 0;
            let mut styles = Vec::new();
            for (idx, line) in text.split_inclusive('\n').enumerate() {
                if let Some(spans) = tokens.get(idx) {
                    styles.extend(spans.iter().filter_map(|span| {
                        let start = offset.checked_add(span.start_byte)?;
                        let end = offset.checked_add(span.end_byte)?;
                        if start < end
                            && end <= text.len()
                            && text.is_char_boundary(start)
                            && text.is_char_boundary(end)
                        {
                            Some((
                                start..end,
                                HighlightStyle {
                                    color: Some(gpui::rgb(span.rgb).into()),
                                    ..Default::default()
                                },
                            ))
                        } else {
                            None
                        }
                    }));
                }
                offset += line.len();
            }
            div()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .rounded(px(4.0))
                .p(px(8.0))
                .bg(palette.chrome.gpui())
                .border_1()
                .border_color(palette.border.gpui())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .text_color(palette.muted.gpui())
                        .child(if language.is_empty() {
                            if is_tr { "Kod" } else { "Code" }.to_string()
                        } else {
                            language.clone()
                        })
                        .child(
                            div()
                                .id(("md-copy", index))
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(3.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(palette.hover.gpui()))
                                .when(copied, |el| el.text_color(palette.success.gpui()))
                                .child(if copied {
                                    if is_tr {
                                        "✓ Kopyalandı"
                                    } else {
                                        "✓ Copied"
                                    }
                                } else if is_tr {
                                    "Kopyala"
                                } else {
                                    "Copy"
                                })
                                .on_click(move |_, window, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        copy.clone(),
                                    ));
                                    mark_code_block_copied(block_key);
                                    window.refresh();
                                    cx.spawn(async move |cx| {
                                        cx.background_executor()
                                            .timer(COPY_FEEDBACK_DURATION)
                                            .await;
                                        cx.update(gpui::App::refresh_windows);
                                    })
                                    .detach();
                                }),
                        ),
                )
                .child(
                    div()
                        .font_family(crate::theme::active_code_font())
                        .text_size(px(11.5))
                        .child(StyledText::new(text.clone()).with_highlights(styles)),
                )
                .into_any_element()
        }
        Block::Table(table) => {
            let total_width = table.widths.iter().sum::<usize>().max(1) as f32;
            div()
                .flex()
                .flex_col()
                .border_1()
                .border_color(palette.border.gpui())
                .children(table.rows.iter().enumerate().map(|(row_index, row)| {
                    div()
                        .flex()
                        .border_b_1()
                        .border_color(palette.border.gpui())
                        .when(row_index == 0, |el| {
                            el.bg(palette.chrome.gpui()).font_weight(FontWeight::BOLD)
                        })
                        .children(row.iter().enumerate().map(|(col, cell)| {
                            div()
                                .min_w_0()
                                .flex_shrink_0()
                                .w(gpui::relative(
                                    table.widths.get(col).copied().unwrap_or(0) as f32
                                        / total_width,
                                ))
                                .p(px(5.0))
                                .border_r_1()
                                .border_color(palette.border.gpui())
                                .text_align(match table.alignments.get(col) {
                                    Some(CellAlignment::Center) => gpui::TextAlign::Center,
                                    Some(CellAlignment::Right) => gpui::TextAlign::Right,
                                    _ => gpui::TextAlign::Left,
                                })
                                .child(rich(
                                    gpui::ElementId::Name(
                                        format!("md-cell-{index}-{row_index}-{col}").into(),
                                    ),
                                    cell,
                                    follow.clone(),
                                ))
                        }))
                }))
                .into_any_element()
        }
        Block::Rule => div()
            .h(px(1.0))
            .bg(palette.border.gpui())
            .into_any_element(),
    };
    div()
        .w_full()
        .px(px(pad_x))
        .py(px(if base_font_px <= 12.0 { 2.0 } else { 4.0 }))
        .text_size(px(base_font_px))
        .text_color(palette.text.gpui())
        .child(rendered)
        .into_any_element()
}

fn rich(id: impl Into<gpui::ElementId>, spans: &[Inline], follow: FollowLink) -> AnyElement {
    let palette = active_palette();
    let mut text = String::new();
    let mut styles = Vec::new();
    let mut ranges = Vec::new();
    let mut links = Vec::new();
    let mut images = Vec::new();
    for span in spans {
        if let Some(image) = &span.local_image {
            if !images.contains(image) {
                images.push(image.clone());
            }
            continue;
        }
        let start = text.len();
        text.push_str(&span.text);
        let range = start..text.len();
        let color = span.link.as_ref().map(|_| palette.primary.gpui().into());
        styles.push((
            range.clone(),
            HighlightStyle {
                color,
                font_weight: span.bold.then_some(FontWeight::BOLD),
                font_style: span.italic.then_some(FontStyle::Italic),
                background_color: span.code.then(|| palette.chrome.gpui().into()),
                underline: span.link.as_ref().map(|_| UnderlineStyle {
                    thickness: px(1.0),
                    color,
                    wavy: false,
                }),
                strikethrough: span.strike.then(|| StrikethroughStyle {
                    thickness: px(1.0),
                    color,
                }),
                ..Default::default()
            },
        ));
        if let Some(link) = &span.link {
            ranges.push(range);
            links.push(link.clone());
        }
    }
    let shaped = StyledText::new(text).with_highlights(styles);
    let content = if ranges.is_empty() {
        shaped.into_any_element()
    } else {
        InteractiveText::new(id, shaped)
            .on_click(ranges, move |index, window, cx| {
                if let Some(link) = links.get(index) {
                    follow(link, window, cx);
                }
            })
            .into_any_element()
    };
    div()
        .min_w_0()
        .child(content)
        .children(images.into_iter().map(|path| {
            // Preserve small intrinsic dimensions (such as 16-24px badges) while still capping
            // oversized screenshots to 180px height.
            img(path)
                .max_w_full()
                .max_h(px(180.0))
                .object_fit(gpui::ObjectFit::ScaleDown)
        }))
        .into_any_element()
}
