//! Virtualized list helpers (`uniform_list`) for smoothly rendering 10,000+ file rows,
//! thousands of commit graph rows, and 20,000+ diff lines with O(visible) frame cost.

#[cfg(feature = "gui")]
use std::ops::Range;

#[cfg(feature = "gui")]
use gpui::{
    App, Bounds, Div, ElementId, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, ScrollEvent, ScrollStrategy, StatefulInteractiveElement, Styled, UniformList,
    UniformListScrollHandle, Window, canvas, div, fill, point, px, size, uniform_list,
};

#[cfg(feature = "gui")]
pub const SCROLLBAR_TRACK_PAD_Y: f32 = 2.0;
#[cfg(feature = "gui")]
pub const SCROLLBAR_MIN_THUMB_PX: f32 = 24.0;
#[cfg(feature = "gui")]
pub const SCROLLBAR_WIDTH_PX: f32 = 10.0;

/// Active pointer drag state for any virtualized list vertical scrollbar.
#[cfg(feature = "gui")]
#[derive(Debug, Clone)]
pub struct VerticalScrollbarDrag {
    pub id: &'static str,
    pub scroll_handle: UniformListScrollHandle,
    pub grab_offset: f32,
}

/// Computed vertical scrollbar thumb geometry in track-local pixels (`0.0..=track_h`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarThumb {
    pub top: f32,
    pub height: f32,
    pub travel: f32,
    pub max_scroll: f32,
}

/// Computes the vertical scrollbar thumb geometry for a scrollable viewport.
/// Returns `None` when the content fits inside the viewport (`max_scroll <= 0.5`).
pub fn compute_vertical_scrollbar_thumb(
    viewport_h: f32,
    max_scroll: f32,
    scroll_top: f32,
    track_h: f32,
    min_thumb_h: f32,
) -> Option<ScrollbarThumb> {
    if viewport_h <= 1.0 || max_scroll <= 0.5 || track_h <= 1.0 {
        return None;
    }
    let content_h = viewport_h + max_scroll;
    let min_h = min_thumb_h.min(track_h);
    let height = (track_h * (viewport_h / content_h)).clamp(min_h, track_h);
    let travel = (track_h - height).max(0.0);
    let progress = (scroll_top / max_scroll).clamp(0.0, 1.0);
    let top = travel * progress;
    Some(ScrollbarThumb {
        top,
        height,
        travel,
        max_scroll,
    })
}

/// Maps a pointer Y position (in window pixels) to a clamped target `scroll_top` (`0.0..=max_scroll`)
/// while preserving `grab_offset_y` from the top edge of the scrollbar thumb.
pub fn scroll_top_for_thumb_drag(
    pointer_y: f32,
    track_top: f32,
    grab_offset_y: f32,
    thumb: ScrollbarThumb,
) -> f32 {
    if thumb.travel <= 0.0 || thumb.max_scroll <= 0.0 {
        return 0.0;
    }
    let desired_top = (pointer_y - track_top - grab_offset_y).clamp(0.0, thumb.travel);
    (desired_top / thumb.travel) * thumb.max_scroll
}

/// State companion for a virtualized list: tracks selected index and scroll handle so keyboard
/// navigation (`↑/↓`) keeps the active row inside the visible viewport.
#[derive(Debug, Default, Clone)]
pub struct VirtualListState {
    pub selected_index: Option<usize>,
    #[cfg(feature = "gui")]
    pub scroll_handle: UniformListScrollHandle,
}

impl VirtualListState {
    pub fn new(initial_selection: Option<usize>) -> Self {
        Self {
            selected_index: initial_selection,
            #[cfg(feature = "gui")]
            scroll_handle: UniformListScrollHandle::new(),
        }
    }

    /// Moves selection by `delta` (`-1` for up, `+1` for down) within `0..item_count` and scrolls
    /// the virtualized viewport only if the target row is off-screen.
    pub fn move_selection(&mut self, delta: isize, item_count: usize) -> Option<usize> {
        if item_count == 0 {
            self.selected_index = None;
            return None;
        }
        let next = match self.selected_index {
            None => {
                if delta >= 0 {
                    0
                } else {
                    item_count - 1
                }
            }
            Some(curr) => {
                if delta >= 0 {
                    (curr + delta as usize).min(item_count - 1)
                } else {
                    curr.saturating_sub(delta.unsigned_abs())
                }
            }
        };
        self.select(next, item_count);
        Some(next)
    }

    /// Selects a specific row index (clamped to `item_count`) and minimally scrolls it into view.
    pub fn select(&mut self, index: usize, item_count: usize) {
        self.select_with_strategy(
            index,
            item_count,
            #[cfg(feature = "gui")]
            ScrollStrategy::Nearest,
        );
    }

    /// Selects a specific row index (clamped to `item_count`) and centers it in the viewport.
    /// Use for explicit jump actions (e.g. hunk jump, go-to-commit).
    pub fn select_centered(&mut self, index: usize, item_count: usize) {
        self.select_with_strategy(
            index,
            item_count,
            #[cfg(feature = "gui")]
            ScrollStrategy::Center,
        );
    }

    fn select_with_strategy(
        &mut self,
        index: usize,
        item_count: usize,
        #[cfg(feature = "gui")] strategy: ScrollStrategy,
    ) {
        if item_count == 0 {
            self.selected_index = None;
            return;
        }
        let clamped = index.min(item_count - 1);
        self.selected_index = Some(clamped);
        #[cfg(feature = "gui")]
        self.scroll_handle.scroll_to_item(clamped, strategy);
    }

    /// Reads the live viewport/content scroll state from GPUI's `UniformListScrollHandle`
    /// and computes `(track_top_window_y, ScrollbarThumb)` for a vertical scrollbar aligned
    /// with the list.
    #[cfg(feature = "gui")]
    pub fn vertical_scrollbar_metrics(
        &self,
        track_pad_y: f32,
        min_thumb_h: f32,
    ) -> Option<(f32, ScrollbarThumb)> {
        vertical_scrollbar_metrics_for_handle(&self.scroll_handle, track_pad_y, min_thumb_h)
    }

    /// Sets the vertical scroll position in positive pixels from the top (`0.0..=max_scroll`).
    #[cfg(feature = "gui")]
    pub fn set_scroll_top(&self, scroll_top: f32) {
        set_scroll_top_for_handle(&self.scroll_handle, scroll_top);
    }

    /// Adjusts the vertical scroll offset by a wheel delta (`delta_y > 0` scrolls up toward top,
    /// `delta_y < 0` scrolls down toward bottom, matching GPUI `ScrollWheelEvent::delta`).
    #[cfg(feature = "gui")]
    pub fn scroll_by_delta_y(&self, delta_y: f32) {
        scroll_by_delta_y_for_handle(&self.scroll_handle, delta_y);
    }
}

/// Reads the live viewport/content scroll state from any `UniformListScrollHandle` and computes
/// `(track_top_window_y, ScrollbarThumb)` for a vertical scrollbar aligned with the list.
#[cfg(feature = "gui")]
pub fn vertical_scrollbar_metrics_for_handle(
    scroll_handle: &UniformListScrollHandle,
    track_pad_y: f32,
    min_thumb_h: f32,
) -> Option<(f32, ScrollbarThumb)> {
    let state = scroll_handle.0.borrow();
    let bounds = state.base_handle.bounds();
    let viewport_h = f32::from(bounds.size.height);
    let max_scroll = f32::from(state.base_handle.max_offset().y);
    let scroll_top = (-f32::from(state.base_handle.offset().y)).max(0.0);
    drop(state);

    let track_top = f32::from(bounds.origin.y) + track_pad_y;
    let track_h = (viewport_h - track_pad_y * 2.0).max(0.0);
    let thumb = compute_vertical_scrollbar_thumb(
        viewport_h,
        max_scroll,
        scroll_top,
        track_h,
        min_thumb_h,
    )?;
    Some((track_top, thumb))
}

/// Sets the vertical scroll position in positive pixels from the top (`0.0..=max_scroll`).
#[cfg(feature = "gui")]
pub fn set_scroll_top_for_handle(scroll_handle: &UniformListScrollHandle, scroll_top: f32) {
    let mut state = scroll_handle.0.borrow_mut();
    state.deferred_scroll_to_item = None;
    let max_scroll = f32::from(state.base_handle.max_offset().y).max(0.0);
    let clamped = scroll_top.clamp(0.0, max_scroll);
    let cur = state.base_handle.offset();
    state.base_handle.set_offset(point(cur.x, px(-clamped)));
}

/// Adjusts the vertical scroll offset by a wheel delta (`delta_y > 0` scrolls up toward top,
/// `delta_y < 0` scrolls down toward bottom, matching GPUI `ScrollWheelEvent::delta`).
#[cfg(feature = "gui")]
pub fn scroll_by_delta_y_for_handle(scroll_handle: &UniformListScrollHandle, delta_y: f32) {
    let mut state = scroll_handle.0.borrow_mut();
    state.deferred_scroll_to_item = None;
    let max_scroll = f32::from(state.base_handle.max_offset().y).max(0.0);
    let cur = state.base_handle.offset();
    let next_y = (f32::from(cur.y) + delta_y).clamp(-max_scroll, 0.0);
    state.base_handle.set_offset(point(cur.x, px(next_y)));
}

/// Wraps any virtualized list element with a visible, hoverable, wheel-scrollable, and draggable
/// vertical scrollbar bound to `scroll_handle`.
#[cfg(feature = "gui")]
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn with_vertical_scrollbar(
    id: &'static str,
    list: impl IntoElement,
    scroll_handle: &UniformListScrollHandle,
    row_height_px: f32,
    hovered: bool,
    dragging: bool,
    on_hover: impl 'static + Fn(&bool, &mut Window, &mut App),
    on_drag_start: impl 'static + Fn(&(VerticalScrollbarDrag, gpui::Point<gpui::Pixels>), &mut Window, &mut App),
    on_wheel_scrolled: impl 'static + Fn(&(), &mut Window, &mut App),
) -> Div {
    let palette = crate::theme::active_palette();
    let scroll_handle_for_paint = scroll_handle.clone();
    let scroll_handle_for_down = scroll_handle.clone();
    let scroll_handle_for_wheel = scroll_handle.clone();
    let thumb_color = if dragging {
        palette.primary.gpui()
    } else if hovered {
        palette.subtle.gpui()
    } else {
        palette.border_strong.gpui()
    };

    let scrollbar_canvas = canvas(
        |_, _, _| (),
        move |bounds: Bounds<gpui::Pixels>, (), window, _cx| {
            let state = scroll_handle_for_paint.0.borrow();
            let viewport_h = f32::from(state.base_handle.bounds().size.height);
            let max_scroll = f32::from(state.base_handle.max_offset().y);
            let scroll_top = (-f32::from(state.base_handle.offset().y)).max(0.0);
            drop(state);

            let track_h = (f32::from(bounds.size.height) - SCROLLBAR_TRACK_PAD_Y * 2.0).max(0.0);
            let Some(thumb) = compute_vertical_scrollbar_thumb(
                viewport_h,
                max_scroll,
                scroll_top,
                track_h,
                SCROLLBAR_MIN_THUMB_PX,
            ) else {
                return;
            };

            let thumb_w = (f32::from(bounds.size.width) - 4.0).max(4.0);
            let thumb_x =
                f32::from(bounds.origin.x) + (f32::from(bounds.size.width) - thumb_w) * 0.5;
            let thumb_y = f32::from(bounds.origin.y) + SCROLLBAR_TRACK_PAD_Y + thumb.top;
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(px(thumb_x), px(thumb_y)),
                        size(px(thumb_w), px(thumb.height)),
                    ),
                    thumb_color,
                )
                .corner_radii(px(thumb_w * 0.5)),
            );
        },
    )
    .size_full();

    let scrollbar = div()
        .id(id)
        .w(px(SCROLLBAR_WIDTH_PX))
        .h_full()
        .flex_shrink_0()
        .bg(if dragging || hovered {
            palette.chrome.gpui()
        } else {
            palette.panel.gpui()
        })
        .border_l_1()
        .border_color(palette.border.gpui())
        .cursor_pointer()
        .on_hover(on_hover)
        .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, window, cx| {
            let Some((track_top, thumb)) = vertical_scrollbar_metrics_for_handle(
                &scroll_handle_for_down,
                SCROLLBAR_TRACK_PAD_Y,
                SCROLLBAR_MIN_THUMB_PX,
            ) else {
                return;
            };
            let pointer_y = f32::from(ev.position.y);
            let local_y = pointer_y - track_top;
            let hit_thumb = local_y >= thumb.top && local_y <= thumb.top + thumb.height;
            let grab_offset = if hit_thumb {
                local_y - thumb.top
            } else {
                let centered = thumb.height * 0.5;
                let next_top = scroll_top_for_thumb_drag(pointer_y, track_top, centered, thumb);
                set_scroll_top_for_handle(&scroll_handle_for_down, next_top);
                centered
            };
            let drag = VerticalScrollbarDrag {
                id,
                scroll_handle: scroll_handle_for_down.clone(),
                grab_offset,
            };
            on_drag_start(&(drag, ev.position), window, cx);
        })
        .on_scroll(move |ev: &ScrollEvent, window, cx| {
            let delta = ev.delta.pixel_delta(px(row_height_px.max(16.0)));
            let dy = f32::from(delta.y);
            if dy.abs() > 0.1 {
                scroll_by_delta_y_for_handle(&scroll_handle_for_wheel, dy);
                on_wheel_scrolled(&(), window, cx);
            }
        })
        .child(scrollbar_canvas);

    div()
        .flex_1()
        .min_h_0()
        .w_full()
        .h_full()
        .flex()
        .flex_row()
        .overflow_hidden()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .child(list),
        )
        .child(scrollbar)
}

/// Constructs a GPUI `UniformList` wired to a [`VirtualListState`] scroll handle that lazily
/// materializes only the currently visible index slice (`range`).
#[cfg(feature = "gui")]
pub fn build_virtual_list<R>(
    id: impl Into<ElementId>,
    item_count: usize,
    state: &VirtualListState,
    render_range: impl 'static + Fn(Range<usize>, &mut Window, &mut App) -> Vec<R>,
) -> UniformList
where
    R: IntoElement,
{
    uniform_list(id, item_count, render_range)
        .track_scroll(&state.scroll_handle)
        .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_selection_across_ten_thousand_items() {
        let mut list = VirtualListState::new(Some(0));
        assert_eq!(list.move_selection(-1, 15_000), Some(0));
        assert_eq!(list.move_selection(1, 15_000), Some(1));
        list.select(99_999, 15_000);
        assert_eq!(list.selected_index, Some(14_999));
        assert_eq!(list.move_selection(1, 0), None);
    }

    #[test]
    fn move_selection_from_none_starts_at_top_or_bottom() {
        let mut list = VirtualListState::new(None);
        assert_eq!(list.move_selection(1, 10), Some(0));

        let mut list2 = VirtualListState::new(None);
        assert_eq!(list2.move_selection(-1, 10), Some(9));
    }

    #[test]
    fn scrollbar_thumb_hides_when_content_fits_and_tracks_progress() {
        assert_eq!(
            compute_vertical_scrollbar_thumb(500.0, 0.0, 0.0, 496.0, 24.0),
            None
        );

        let top = compute_vertical_scrollbar_thumb(200.0, 600.0, 0.0, 200.0, 24.0)
            .expect("scrollable list should have thumb");
        assert!((top.height - 50.0).abs() < 0.01);
        assert!((top.top - 0.0).abs() < 0.01);
        assert!((top.travel - 150.0).abs() < 0.01);

        let mid =
            compute_vertical_scrollbar_thumb(200.0, 600.0, 300.0, 200.0, 24.0).expect("mid thumb");
        assert!((mid.top - 75.0).abs() < 0.01);

        let bot = compute_vertical_scrollbar_thumb(200.0, 600.0, 9999.0, 200.0, 24.0)
            .expect("bottom thumb clamped");
        assert!((bot.top - 150.0).abs() < 0.01);
    }

    #[test]
    fn scrollbar_thumb_clamps_minimum_height_and_maps_drag() {
        let thumb = compute_vertical_scrollbar_thumb(400.0, 200_000.0, 0.0, 396.0, 24.0)
            .expect("huge list should clamp thumb height");
        assert!((thumb.height - 24.0).abs() < 0.01);

        let top_scroll = scroll_top_for_thumb_drag(100.0, 100.0, 12.0, thumb);
        assert!((top_scroll - 0.0).abs() < 0.01);

        let mid_y = 100.0 + thumb.travel * 0.5 + 12.0;
        let mid_scroll = scroll_top_for_thumb_drag(mid_y, 100.0, 12.0, thumb);
        assert!((mid_scroll - 100_000.0).abs() < 1.0);

        let bot_scroll = scroll_top_for_thumb_drag(9_999.0, 100.0, 12.0, thumb);
        assert!((bot_scroll - 200_000.0).abs() < 0.01);
    }
}
