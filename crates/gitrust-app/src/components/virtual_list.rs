//! Virtualized list helpers (`uniform_list`) for smoothly rendering 10,000+ file rows,
//! thousands of commit graph rows, and 20,000+ diff lines with O(visible) frame cost.

#[cfg(feature = "gui")]
use std::ops::Range;

#[cfg(feature = "gui")]
use gpui::{
    App, ElementId, IntoElement, ScrollStrategy, Styled, UniformList, UniformListScrollHandle,
    Window, point, px, uniform_list,
};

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

    /// Selects a specific row index (clamped to `item_count`) and reveals it in the viewport.
    pub fn select(&mut self, index: usize, item_count: usize) {
        if item_count == 0 {
            self.selected_index = None;
            return;
        }
        let clamped = index.min(item_count - 1);
        self.selected_index = Some(clamped);
        #[cfg(feature = "gui")]
        self.scroll_handle
            .scroll_to_item(clamped, ScrollStrategy::Center);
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
        let state = self.scroll_handle.0.borrow();
        let bounds = state.base_handle.bounds();
        let viewport_h = f32::from(bounds.size.height);
        let max_scroll = f32::from(state.base_handle.max_offset().height);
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
    pub fn set_scroll_top(&self, scroll_top: f32) {
        let mut state = self.scroll_handle.0.borrow_mut();
        state.deferred_scroll_to_item = None;
        let max_scroll = f32::from(state.base_handle.max_offset().height).max(0.0);
        let clamped = scroll_top.clamp(0.0, max_scroll);
        let cur = state.base_handle.offset();
        state.base_handle.set_offset(point(cur.x, px(-clamped)));
    }

    /// Adjusts the vertical scroll offset by a wheel delta (`delta_y > 0` scrolls up toward top,
    /// `delta_y < 0` scrolls down toward bottom, matching GPUI `ScrollWheelEvent::delta`).
    #[cfg(feature = "gui")]
    pub fn scroll_by_delta_y(&self, delta_y: f32) {
        let mut state = self.scroll_handle.0.borrow_mut();
        state.deferred_scroll_to_item = None;
        let max_scroll = f32::from(state.base_handle.max_offset().height).max(0.0);
        let cur = state.base_handle.offset();
        let next_y = (f32::from(cur.y) + delta_y).clamp(-max_scroll, 0.0);
        state.base_handle.set_offset(point(cur.x, px(next_y)));
    }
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
        .track_scroll(state.scroll_handle.clone())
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
