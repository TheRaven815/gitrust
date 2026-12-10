//! Virtualized list helpers (`uniform_list`) for smoothly rendering 10,000+ file rows,
//! thousands of commit graph rows, and 20,000+ diff lines with O(visible) frame cost.

#[cfg(feature = "gui")]
use std::ops::Range;

#[cfg(feature = "gui")]
use gpui::{
    App, ElementId, IntoElement, ScrollStrategy, Styled, UniformList, UniformListScrollHandle,
    Window, uniform_list,
};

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
}
