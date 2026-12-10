use gitrust_core::markdown::{Block, CellAlignment, Document, Inline};
use gpui::{
    AnyElement, App, FontStyle, FontWeight, HighlightStyle, InteractiveElement, InteractiveText,
    IntoElement, ListState, ParentElement, StatefulInteractiveElement, StrikethroughStyle, Styled,
    StyledImage, StyledText, UnderlineStyle, Window, div, img, list, prelude::FluentBuilder, px,
};
use std::sync::Arc;

use crate::theme::active_palette;

pub(crate) type FollowLink = Rc<dyn Fn(&str, &mut Window, &mut App)>;
use std::rc::Rc;

#[allow(clippy::too_many_lines)]
pub(crate) fn preview(
    document: Arc<Document>,
    state: ListState,
    follow: FollowLink,
) -> impl IntoElement {
    list(state, move |index, _window, _cx| {
        let Some(block) = document.blocks.get(index) else {
            return div().into_any_element();
        };
        let palette = active_palette();
        let block = match block {
            Block::Heading { level, text, .. } => div()
                .pt(px(8.0))
                .pb(px(3.0))
                .text_size(px(match level {
                    1 => 23.0,
                    2 => 18.0,
                    _ => 15.0,
                }))
                .font_weight(FontWeight::BOLD)
                .child(rich(index, text, follow.clone()))
                .into_any_element(),
            Block::Text {
                text,
                prefix,
                quote,
            } => {
                let contents = rich(index, text, follow.clone());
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
                let mut offset = 0;
                let mut styles = Vec::new();
                for (idx, line) in text.split_inclusive('\n').enumerate() {
                    if let Some(spans) = tokens.get(idx) {
                        styles.extend(spans.iter().map(|span| {
                            (
                                offset + span.start_byte..offset + span.end_byte,
                                HighlightStyle {
                                    color: Some(gpui::rgb(span.rgb).into()),
                                    ..Default::default()
                                },
                            )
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
                                "Code".to_string()
                            } else {
                                language.clone()
                            })
                            .child(
                                div()
                                    .id(("md-copy", index))
                                    .px(px(6.0))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(palette.hover.gpui()))
                                    .child(
                                        if gitrust_core::active_locale() == gitrust_core::Locale::Tr
                                        {
                                            "Kopyala"
                                        } else {
                                            "Copy"
                                        },
                                    )
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            copy.clone(),
                                        ));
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
                                        ("md-cell", index * 100_000 + row_index * 100 + col),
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
            .px(px(12.0))
            .py(px(4.0))
            .text_size(px(13.0))
            .text_color(palette.text.gpui())
            .child(block)
            .into_any_element()
    })
    .flex_1()
    .min_w_0()
    .min_h_0()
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
            img(path)
                .w_full()
                .h(px(180.0))
                .object_fit(gpui::ObjectFit::Contain)
        }))
        .into_any_element()
}
