//! A list of differently sized elements; items outside the viewport must not change height unless reported via
//! [`ListState::splice`]/[`ListState::reset`]. State lives on your view to minimize re-renders.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::VecDeque;
use std::fmt;
use std::fmt::Debug;
use std::fmt::Formatter;
use std::ops::Range;
use std::rc::Rc;

use refineable::Refineable as _;
use sum_tree::Bias;
use sum_tree::SumTree;

use crate::AnyElement;
use crate::App;
use crate::AvailableSpace;
use crate::Bounds;
use crate::ContentMask;
use crate::DispatchPhase;
use crate::Edges;
use crate::Element;
use crate::FocusHandle;
use crate::GlobalElementId;
use crate::Hitbox;
use crate::HitboxBehavior;
use crate::IntoElement;
use crate::MeasureState;
use crate::Overflow;
use crate::Pixels;
use crate::Point;
use crate::ScrollWheelEvent;
use crate::Size;
use crate::Style;
use crate::StyleRefinement;
use crate::Styled;
use crate::Window;
use crate::point;
use crate::px;
use crate::size;

type RenderItemFn = dyn FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static;

/// Construct a new list element.
pub fn list(state: ListState, render_item: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static) -> List {
    List {
        state,
        render_item: Box::new(render_item),
        style: StyleRefinement::default(),
        sizing_behavior: ListSizingBehavior::default(),
    }
}

/// A list element.
pub struct List {
    state: ListState,
    render_item: Box<RenderItemFn>,
    style: StyleRefinement,
    sizing_behavior: ListSizingBehavior,
}

impl List {
    /// Set the sizing behavior for the list.
    pub const fn with_sizing_behavior(mut self, behavior: ListSizingBehavior) -> Self {
        self.sizing_behavior = behavior;
        self
    }
}

/// The list state that views must hold on behalf of the list element.
#[derive(Clone)]
pub struct ListState(Rc<RefCell<StateInner>>);

impl Debug for ListState {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("ListState")
    }
}

struct StateInner {
    last_layout_bounds: Option<Bounds<Pixels>>,
    last_padding: Option<Edges<Pixels>>,
    items: SumTree<ListItem>,
    logical_scroll_top: Option<ListOffset>,
    alignment: ListAlignment,
    overdraw: Pixels,
    reset: bool,
    scrollbar_drag_start_height: Option<Pixels>,
    measuring_behavior: ListMeasuringBehavior,
    pending_scroll: Option<PendingScroll>,
}

/// Applied after the scroll-top item is remeasured: absolute keeps the pixel offset into the item (stable text while
/// it grows or shrinks), proportional keeps the fractional position (whole-list resizes).
#[derive(Clone)]
enum PendingScroll {
    /// Preserve the same pixel offset into the item after it is remeasured.
    Absolute { item_ix: usize, offset: Pixels },
    /// Preserve the same fractional offset into the item after it is remeasured.
    Proportional(PendingScrollFraction),
    /// Reveal the item once layout has measured it, keeping up to `space_above` of the rows before it in view.
    Reveal { item_ix: usize, space_above: Pixels },
}

/// Keeps track of a fractional scroll position within an item for restoration
/// after remeasurement.
#[derive(Clone)]
struct PendingScrollFraction {
    /// The index of the item to scroll within.
    item_ix: usize,
    /// Fractional offset (0.0 to 1.0) within the item's height.
    fraction: f32,
}

/// Determines how remeasurement preserves the scroll position when the scroll-top item
/// changes height.
#[derive(Clone, Copy)]
enum ScrollAnchor {
    /// Preserve the same pixel offset into the scroll-top item.
    Absolute,
    /// Preserve the same fractional position within the scroll-top item.
    Proportional,
}

/// Whether the list is scrolling from top to bottom or bottom to top.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListAlignment {
    /// The list is scrolling from top to bottom, like most lists.
    Top,
    /// The list is scrolling from bottom to top, like a chat log.
    Bottom,
}

/// The sizing behavior to apply during layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ListSizingBehavior {
    /// The list should calculate its size based on the size of its items.
    Infer,
    /// The list should not calculate a fixed size.
    #[default]
    Auto,
}

/// The measuring behavior to apply during layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum ListMeasuringBehavior {
    /// Measure all items in the list.
    /// Note: This can be expensive for the first frame in a large list.
    Measure(bool),
    /// Only measure visible items.
    #[default]
    Visible,
}

impl ListMeasuringBehavior {
    const fn reset(&mut self) {
        match self {
            ListMeasuringBehavior::Measure(has_measured) => *has_measured = false,
            ListMeasuringBehavior::Visible => {}
        }
    }
}

/// The horizontal sizing behavior to apply during layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ListHorizontalSizingBehavior {
    /// List items' width can never exceed the width of the list.
    #[default]
    FitList,
    /// List items' width may go over the width of the list, if any item is wider.
    Unconstrained,
}

struct LayoutItemsResponse {
    max_item_width: Pixels,
    scroll_top: ListOffset,
    item_layouts: VecDeque<ItemLayout>,
}

struct ItemLayout {
    index: usize,
    element: AnyElement,
    size: Size<Pixels>,
}

/// Frame state used by the [List] element after layout.
pub struct ListPrepaintState {
    hitbox: Hitbox,
    layout: LayoutItemsResponse,
}

#[derive(Clone)]
enum ListItem {
    Unmeasured { size_hint: Option<Size<Pixels>>, focus_handle: Option<FocusHandle> },
    Measured { size: Size<Pixels>, focus_handle: Option<FocusHandle> },
}

impl ListItem {
    const fn size(&self) -> Option<Size<Pixels>> {
        if let ListItem::Measured { size, .. } = self { Some(*size) } else { None }
    }

    const fn size_hint(&self) -> Option<Size<Pixels>> {
        match self {
            ListItem::Measured { size, .. } => Some(*size),
            ListItem::Unmeasured { size_hint, .. } => *size_hint,
        }
    }

    fn focus_handle(&self) -> Option<FocusHandle> {
        match self {
            ListItem::Unmeasured { focus_handle, .. } | ListItem::Measured { focus_handle, .. } => focus_handle.clone(),
        }
    }

    fn contains_focused(&self, window: &Window, cx: &App) -> bool {
        match self {
            ListItem::Unmeasured { focus_handle, .. } | ListItem::Measured { focus_handle, .. } => {
                focus_handle.as_ref().is_some_and(|handle| handle.contains_focused(window, cx))
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ListItemSummary {
    count: usize,
    height: Pixels,
    has_focus_handles: bool,
    has_unknown_height: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Count(usize);

#[derive(Clone, Debug, Default)]
struct Height(Pixels);

impl ListState {
    /// `overdraw` is extra space measured above and below the viewport, so scrolling doesn't flicker or pop in.
    pub fn new(item_count: usize, alignment: ListAlignment, overdraw: Pixels) -> Self {
        Self(Rc::new(RefCell::new(StateInner {
            last_layout_bounds: None,
            last_padding: None,
            items: unmeasured_items(item_count),
            logical_scroll_top: None,
            alignment,
            overdraw,
            reset: false,
            scrollbar_drag_start_height: None,
            measuring_behavior: ListMeasuringBehavior::default(),
            pending_scroll: None,
        })))
    }

    /// Measures every item in the first layout, so the scrollbar size isn't based only on rendered items.
    pub fn measure_all(self) -> Self {
        self.0.borrow_mut().measuring_behavior = ListMeasuringBehavior::Measure(false);
        self
    }

    /// Scroll events are dropped until the next paint.
    pub fn reset(&self, element_count: usize) {
        let state = &mut *self.0.borrow_mut();
        state.reset = true;
        state.measuring_behavior.reset();
        state.logical_scroll_top = None;
        state.pending_scroll = None;
        state.scrollbar_drag_start_height = None;
        state.items = unmeasured_items(element_count);
    }

    /// Preserves the proportional scroll position; for height changes (e.g. font size) with the same items.
    pub fn remeasure(&self) {
        let count = self.item_count();
        self.remeasure_items_with_scroll_anchor(0..count, ScrollAnchor::Proportional);
    }

    /// For items whose rendered height may change at the same index (e.g. streaming text); unlike
    /// [`Self::splice`], keeps the item count and `logical_scroll_top`.
    pub fn remeasure_items(&self, range: Range<usize>) {
        self.remeasure_items_with_scroll_anchor(range, ScrollAnchor::Absolute);
    }

    fn remeasure_items_with_scroll_anchor(&self, range: Range<usize>, scroll_anchor: ScrollAnchor) {
        let state = &mut *self.0.borrow_mut();

        if let Some(scroll_top) = state.logical_scroll_top
            && range.contains(&scroll_top.item_ix)
        {
            state.pending_scroll = match scroll_anchor {
                ScrollAnchor::Absolute => {
                    Some(PendingScroll::Absolute { item_ix: scroll_top.item_ix, offset: scroll_top.offset_in_item })
                }
                ScrollAnchor::Proportional => {
                    // If the scroll-top item is remeasured, store a fractional offset so layout restores the
                    // proportional position at its new height.
                    let (.., item) = state.items.find::<Count, _>((), &Count(scroll_top.item_ix), Bias::Right);
                    item.and_then(|item| {
                        item.size().map(|size| {
                            let fraction = if size.height.0 > 0.0 {
                                (scroll_top.offset_in_item.0 / size.height.0).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };

                            PendingScroll::Proportional(PendingScrollFraction { item_ix: scroll_top.item_ix, fraction })
                        })
                    })
                    .or_else(|| state.pending_scroll.clone())
                }
            };
        }

        // Rebuild the tree, replacing items in the range with
        // Unmeasured copies that keep their focus handles.
        let invalidated = {
            let mut cursor = state.items.cursor::<Count>(());
            cursor.seek(&Count(range.start), Bias::Right);
            cursor.slice(&Count(range.end), Bias::Right)
        };
        let unmeasured = invalidated
            .iter()
            .map(|item| ListItem::Unmeasured { size_hint: item.size_hint(), focus_handle: item.focus_handle() });
        state.items = replace_item_range(&state.items, range, unmeasured);
        state.measuring_behavior.reset();
    }

    /// The number of items in this list.
    fn item_count(&self) -> usize {
        self.0.borrow().items.summary().count
    }

    /// Whether the list is scrolled to the end, or `None` if the list is
    /// not scrollable or the total content height is not yet known.
    pub fn is_scrolled_to_end(&self) -> Option<bool> {
        let state = self.0.borrow();
        let bounds = state.last_layout_bounds?;
        let summary = state.items.summary();
        if summary.has_unknown_height {
            return None;
        }
        let padding = state.last_padding.unwrap_or_default();
        let content_height = summary.height + padding.top + padding.bottom;
        let scroll_max = (content_height - bounds.size.height).max(px(0.));
        if scroll_max <= px(0.) {
            return None;
        }
        let scroll_top = state.scroll_top(&state.logical_scroll_top());
        Some(scroll_top >= scroll_max)
    }

    /// Inform the list state that the items in `old_range` have been replaced
    /// by `count` new items that must be recalculated.
    pub fn splice(&self, old_range: Range<usize>, count: usize) {
        self.splice_focusable(old_range, std::iter::repeat_with(|| None).take(count));
    }

    /// Like [`Self::splice`] with focus handles: a focused item scrolled out of view keeps rendering so keyboard
    /// interaction still works.
    fn splice_focusable(&self, old_range: Range<usize>, focus_handles: impl IntoIterator<Item = Option<FocusHandle>>) {
        let state = &mut *self.0.borrow_mut();

        let mut spliced_count = 0;
        let replacements = focus_handles.into_iter().map(|focus_handle| {
            spliced_count += 1;
            ListItem::Unmeasured { size_hint: None, focus_handle }
        });
        state.items = replace_item_range(&state.items, old_range.clone(), replacements);

        if let Some(ListOffset { item_ix, offset_in_item }) = state.logical_scroll_top.as_mut() {
            if old_range.contains(item_ix) {
                *item_ix = old_range.start;
                *offset_in_item = px(0.);
            } else if old_range.end <= *item_ix {
                *item_ix = *item_ix - (old_range.end - old_range.start) + spliced_count;
            }
        }
    }

    /// Get the current scroll offset, in terms of the list's items.
    pub fn logical_scroll_top(&self) -> ListOffset {
        self.0.borrow().logical_scroll_top()
    }

    /// Scroll the list by the given offset.
    pub fn scroll_by(&self, distance: Pixels) {
        if distance == px(0.) {
            return;
        }

        let current_offset = self.logical_scroll_top();
        let state = &mut *self.0.borrow_mut();

        let mut cursor = state.items.cursor::<ListItemSummary>(());
        cursor.seek(&Count(current_offset.item_ix), Bias::Right);

        let start_pixel_offset = cursor.start().height + current_offset.offset_in_item;
        let new_pixel_offset = (start_pixel_offset + distance).max(px(0.));
        if new_pixel_offset > start_pixel_offset {
            cursor.seek_forward(&Height(new_pixel_offset), Bias::Right);
        } else {
            cursor.seek(&Height(new_pixel_offset), Bias::Right);
        }

        let scroll_top =
            ListOffset { item_ix: cursor.start().count, offset_in_item: new_pixel_offset - cursor.start().height };
        drop(cursor);
        state.rebase_pending_scroll(scroll_top);
        state.logical_scroll_top = Some(scroll_top);
    }

    /// Anchors on the item count, so layout walks back from the end and always shows the bottom of the last
    /// item even while it grows (e.g. streaming).
    pub fn scroll_to_end(&self) {
        let state = &mut *self.0.borrow_mut();
        let item_count = state.items.summary().count;
        state.pending_scroll = None;
        state.logical_scroll_top = Some(ListOffset { item_ix: item_count, offset_in_item: px(0.) });
    }

    /// Scroll the list to the given offset.
    pub fn scroll_to(&self, mut scroll_top: ListOffset) {
        let state = &mut *self.0.borrow_mut();
        let item_count = state.items.summary().count;
        if scroll_top.item_ix >= item_count {
            scroll_top.item_ix = item_count;
            scroll_top.offset_in_item = px(0.);
        }

        state.rebase_pending_scroll(scroll_top);
        state.logical_scroll_top = Some(scroll_top);
    }

    /// Scroll the list to the given item, such that the item is fully visible.
    pub fn scroll_to_reveal_item(&self, ix: usize) {
        let state = &mut *self.0.borrow_mut();

        let item_count = state.items.summary().count;
        if ix >= item_count {
            state.pending_scroll = None;
            state.logical_scroll_top = Some(ListOffset { item_ix: item_count, offset_in_item: px(0.) });
            return;
        }
        let scroll_top = state.logical_scroll_top();
        // A repeated request before the next layout keeps the position.
        if scroll_top.item_ix == ix
            && matches!(state.pending_scroll, Some(PendingScroll::Reveal { item_ix, .. }) if item_ix == ix)
        {
            return;
        }

        // Without known heights up to the item, anchor on it and let layout measure it and fill the space above:
        // all of it when scrolling down (the row lands at the bottom), none when scrolling up.
        let mut position = ListOffset { item_ix: ix, offset_in_item: px(0.) };
        let mut space_above = Some(if ix > scroll_top.item_ix { Pixels::MAX } else { px(0.) });
        if ix > scroll_top.item_ix
            && let Some(bounds) = state.last_layout_bounds
        {
            let padding = state.last_padding.unwrap_or_default();
            let mut cursor = state.items.cursor::<ListItemSummary>(());
            cursor.seek(&Count(ix), Bias::Right);
            let item_top = cursor.start().height;
            let item_size = cursor.item().and_then(ListItem::size_hint);
            let item_height = item_size.map_or(px(0.), |size| size.height);
            let goal_top = (item_top + reveal_offset(item_height, bounds.size.height, &padding)).max(px(0.));

            cursor.seek(&Height(goal_top), Bias::Left);
            let start_ix = cursor.start().count;
            let start_item_top = cursor.start().height;

            // Only the rows this reveal crosses need known heights.
            let check_start = start_ix.clamp(scroll_top.item_ix, ix);
            cursor.seek(&Count(check_start), Bias::Right);
            let span = cursor.summary::<Count, ListItemSummary>(&Count(ix), Bias::Right);

            if !span.has_unknown_height && item_size.is_some() {
                let goal_offset = goal_top - start_item_top;
                position = scroll_top;
                if (start_ix, goal_offset) > (scroll_top.item_ix, scroll_top.offset_in_item) {
                    position = ListOffset { item_ix: start_ix, offset_in_item: goal_offset };
                }
                space_above = None;
            } else if !span.has_unknown_height {
                space_above = Some((item_top - state.scroll_top(&scroll_top)).max(px(0.)));
            }
        }

        state.rebase_pending_scroll(position);
        if let Some(space_above) = space_above {
            state.pending_scroll = Some(PendingScroll::Reveal { item_ix: ix, space_above });
        }
        state.logical_scroll_top = Some(position);
    }

    /// Get the bounds for the given item in window coordinates, if it's
    /// been rendered.
    pub fn bounds_for_item(&self, ix: usize) -> Option<Bounds<Pixels>> {
        let state = &*self.0.borrow();

        let bounds = state.last_layout_bounds.unwrap_or_default();
        let padding = state.last_padding.unwrap_or_default();
        let scroll_top = state.logical_scroll_top();
        if ix < scroll_top.item_ix {
            return None;
        }

        let mut cursor = state.items.cursor::<ListItemSummary>(());
        cursor.seek(&Count(scroll_top.item_ix), Bias::Right);

        let scroll_top = cursor.start().height + scroll_top.offset_in_item;

        cursor.seek_forward(&Count(ix), Bias::Right);
        if let Some(&ListItem::Measured { size, .. }) = cursor.item()
            && cursor.start().count == ix
        {
            let top = bounds.top() + cursor.start().height - scroll_top;
            return Some(Bounds::from_corners(
                point(bounds.left() + padding.left, top),
                point(bounds.right() - padding.right, top + size.height),
            ));
        }
        None
    }

    /// Freezes the height reported to the scrollbar during the drag while overdraw items get measured, and
    /// offsets the resulting scroll position changes.
    pub fn scrollbar_drag_started(&self) {
        let mut state = self.0.borrow_mut();
        state.scrollbar_drag_start_height = Some(state.items.summary().height);
    }

    pub fn scrollbar_drag_ended(&self) {
        self.0.borrow_mut().scrollbar_drag_start_height.take();
    }

    /// Set the offset from the scrollbar.
    pub fn set_offset_from_scrollbar(&self, point: Point<Pixels>) {
        self.0.borrow_mut().set_offset_from_scrollbar(point);
    }

    /// Returns the maximum scroll offset according to the items we have measured.
    /// This value remains constant while dragging to prevent the scrollbar from moving away unexpectedly.
    pub fn max_offset_for_scrollbar(&self) -> Point<Pixels> {
        let state = self.0.borrow();
        point(Pixels::ZERO, state.max_scroll_offset())
    }

    /// `y` is negative: how far the content has scrolled.
    pub fn scroll_px_offset_for_scrollbar(&self) -> Point<Pixels> {
        let state = &self.0.borrow();

        if state.logical_scroll_top.is_none() && state.alignment == ListAlignment::Bottom {
            return Point::new(px(0.), -state.max_scroll_offset());
        }

        Point::new(px(0.), -state.scroll_top(&state.logical_scroll_top()))
    }

    /// Return the bounds of the viewport in pixels.
    pub fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.borrow().last_layout_bounds.unwrap_or_default()
    }

    /// `None` if not enough has been measured. A zero-height viewport still answers definitively: callers may
    /// size siblings from this (squeezing the list to zero), and `None` would make it oscillate.
    pub fn item_is_above_viewport(&self, ix: usize) -> Option<bool> {
        let viewport_bounds = self.0.borrow().last_layout_bounds?;

        let scroll_top = self.logical_scroll_top();
        if ix < scroll_top.item_ix {
            // Rows before the logical scroll top have no item bounds, but
            // their position relative to the viewport is known from scroll state.
            return Some(true);
        }

        let item_bounds = self.bounds_for_item(ix)?;
        Some(item_bounds.bottom() <= viewport_bounds.top())
    }

    /// `None` if not enough has been measured; see [`Self::item_is_above_viewport`] for zero-height viewports.
    pub fn item_is_below_viewport(&self, ix: usize) -> Option<bool> {
        let viewport_bounds = self.0.borrow().last_layout_bounds?;

        let scroll_top = self.logical_scroll_top();
        if ix < scroll_top.item_ix {
            // Rows before the logical scroll top have no item bounds, but
            // their position relative to the viewport is known from scroll state.
            return Some(false);
        }

        let item_bounds = self.bounds_for_item(ix)?;
        Some(item_bounds.top() >= viewport_bounds.bottom())
    }
}

fn unmeasured_items(count: usize) -> SumTree<ListItem> {
    SumTree::from_iter(
        std::iter::repeat_with(|| ListItem::Unmeasured { size_hint: None, focus_handle: None }).take(count),
        (),
    )
}

fn replace_item_range(
    items: &SumTree<ListItem>,
    range: Range<usize>,
    replacements: impl IntoIterator<Item = ListItem>,
) -> SumTree<ListItem> {
    let mut cursor = items.cursor::<Count>(());
    let mut result = cursor.slice(&Count(range.start), Bias::Right);
    cursor.seek_forward(&Count(range.end), Bias::Right);
    result.extend(replacements, ());
    result.append(cursor.suffix(), ());
    result
}

impl StateInner {
    /// Re-anchors a remeasure's pending adjustment onto the new scroll position, so the next layout clamps it to
    /// the item's new height instead of reverting the scroll.
    fn rebase_pending_scroll(&mut self, scroll_top: ListOffset) {
        let Some(pending) = self.pending_scroll.take() else {
            return;
        };
        if scroll_top.item_ix >= self.items.summary().count {
            return;
        }

        self.pending_scroll = match pending {
            PendingScroll::Absolute { .. } => {
                Some(PendingScroll::Absolute { item_ix: scroll_top.item_ix, offset: scroll_top.offset_in_item })
            }
            // The new position supersedes a reveal.
            PendingScroll::Reveal { .. } => None,
            PendingScroll::Proportional(_) => {
                let (.., item) = self.items.find::<Count, _>((), &Count(scroll_top.item_ix), Bias::Right);
                item.and_then(ListItem::size_hint).filter(|size| size.height.0 > 0.0).map(|size| {
                    PendingScroll::Proportional(PendingScrollFraction {
                        item_ix: scroll_top.item_ix,
                        fraction: (scroll_top.offset_in_item.0 / size.height.0).clamp(0.0, 1.0),
                    })
                })
            }
        };
    }

    fn max_scroll_offset(&self) -> Pixels {
        let bounds = self.last_layout_bounds.unwrap_or_default();
        let height = self.scrollbar_drag_start_height.unwrap_or_else(|| self.items.summary().height);
        (height - bounds.size.height).max(px(0.))
    }

    /// Applies one scroll event to `scroll_top`, the position after the previous event (or the last paint),
    /// so events between paints add up. Returns whether the list needs repainting.
    fn scroll(&mut self, scroll_top: &mut ListOffset, height: Pixels, delta: Pixels) -> bool {
        // Drop scroll events after a reset, since we can't calculate
        // the new logical scroll top without the item heights
        if self.reset || delta == px(0.) {
            return false;
        }

        let padding = self.last_padding.unwrap_or_default();
        let scroll_max = (self.items.summary().height + padding.top + padding.bottom - height).max(px(0.));
        let new_scroll_top = (self.scroll_top(scroll_top) - delta).max(px(0.)).min(scroll_max);
        *scroll_top = self.list_offset_at_y(new_scroll_top);

        if self.alignment == ListAlignment::Bottom && new_scroll_top == scroll_max {
            self.pending_scroll = None;
            self.logical_scroll_top = None;
        } else {
            // The user's scroll supersedes a remeasure's stashed position.
            self.rebase_pending_scroll(*scroll_top);
            self.logical_scroll_top = Some(*scroll_top);
        }
        true
    }

    fn logical_scroll_top(&self) -> ListOffset {
        self.logical_scroll_top.unwrap_or_else(|| match self.alignment {
            ListAlignment::Top => ListOffset { item_ix: 0, offset_in_item: px(0.) },
            ListAlignment::Bottom => ListOffset { item_ix: self.items.summary().count, offset_in_item: px(0.) },
        })
    }

    fn scroll_top(&self, logical_scroll_top: &ListOffset) -> Pixels {
        let (start, ..) = self.items.find::<ListItemSummary, _>((), &Count(logical_scroll_top.item_ix), Bias::Right);
        start.height + logical_scroll_top.offset_in_item
    }

    fn list_offset_at_y(&self, y: Pixels) -> ListOffset {
        let (start, ..) = self.items.find::<ListItemSummary, _>((), &Height(y), Bias::Right);
        ListOffset { item_ix: start.count, offset_in_item: y - start.height }
    }

    fn layout_all_items(
        &mut self,
        available_width: Pixels,
        render_item: &mut RenderItemFn,
        window: &mut Window,
        cx: &mut App,
    ) {
        match &mut self.measuring_behavior {
            ListMeasuringBehavior::Visible => {
                return;
            }
            ListMeasuringBehavior::Measure(has_measured) => {
                if *has_measured {
                    return;
                }
                *has_measured = true;
            }
        }

        let available_item_space = size(AvailableSpace::Definite(available_width), AvailableSpace::MinContent);
        let measured_items = self.items.iter().enumerate().map(|(ix, item)| {
            let size = item.size().unwrap_or_else(|| {
                let mut element = render_item(ix, window, cx);
                element.layout_as_root(available_item_space, window, cx)
            });
            ListItem::Measured { size, focus_handle: item.focus_handle() }
        });
        self.items = SumTree::from_iter(measured_items, ());
    }

    fn layout_items(
        &mut self,
        available_width: Option<Pixels>,
        available_height: Pixels,
        padding: &Edges<Pixels>,
        render_item: &mut RenderItemFn,
        window: &mut Window,
        cx: &mut App,
    ) -> LayoutItemsResponse {
        let old_items = self.items.clone();
        let mut measured_items = VecDeque::new();
        let mut item_layouts = VecDeque::new();
        let mut rendered_height = padding.top;
        // Space kept above a revealed scroll-top item, filled with the rows before it.
        let mut reveal_space = px(0.);
        let mut max_item_width = px(0.);
        let mut scroll_top = self.logical_scroll_top();
        // A reveal waits for the pass that knows the width; the sizing pass must leave it and its anchor alone.
        let reveal_deferred =
            available_width.is_none() && matches!(self.pending_scroll, Some(PendingScroll::Reveal { .. }));

        let mut rendered_focused_item = false;

        let available_item_space = size(
            available_width.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite),
            AvailableSpace::MinContent,
        );

        let mut cursor = old_items.cursor::<Count>(());

        // Render items after the scroll top, including those in the trailing overdraw
        cursor.seek(&Count(scroll_top.item_ix), Bias::Right);
        for (ix, item) in cursor.by_ref().enumerate() {
            let visible_height = rendered_height + reveal_space - scroll_top.offset_in_item;
            if visible_height >= available_height + self.overdraw {
                break;
            }

            // Use the previously cached height and focus handle if available
            let mut size = item.size();

            // If we're within the visible area or the height wasn't cached, render and measure the item's element
            if visible_height < available_height || size.is_none() {
                let item_index = scroll_top.item_ix + ix;
                let mut element = render_item(item_index, window, cx);
                let element_size = element.layout_as_root(available_item_space, window, cx);
                size = Some(element_size);

                // If there's a pending scroll adjustment for the scroll-top item, apply it.
                if ix == 0
                    && !reveal_deferred
                    && let Some(pending_scroll) = self.pending_scroll.take()
                {
                    match pending_scroll {
                        PendingScroll::Absolute { item_ix, offset } if item_ix == scroll_top.item_ix => {
                            scroll_top.offset_in_item = offset.min(element_size.height);
                            self.logical_scroll_top = Some(scroll_top);
                        }
                        PendingScroll::Proportional(pending_scroll) if pending_scroll.item_ix == scroll_top.item_ix => {
                            // Ensuring proportional scroll position is
                            // maintained after re-measuring.
                            scroll_top.offset_in_item = Pixels(pending_scroll.fraction * element_size.height.0);
                            self.logical_scroll_top = Some(scroll_top);
                        }
                        PendingScroll::Reveal { item_ix, space_above } if item_ix == scroll_top.item_ix => {
                            let offset = reveal_offset(element_size.height, available_height, padding);
                            reveal_space = (-offset).max(px(0.)).min(space_above);
                            scroll_top.offset_in_item = offset.max(px(0.));
                            self.logical_scroll_top = Some(scroll_top);
                        }
                        PendingScroll::Absolute { .. }
                        | PendingScroll::Proportional(_)
                        | PendingScroll::Reveal { .. } => {}
                    }
                }

                if visible_height < available_height {
                    item_layouts.push_back(ItemLayout { index: item_index, element, size: element_size });
                    if item.contains_focused(window, cx) {
                        rendered_focused_item = true;
                    }
                }
            }

            let size = size.expect("item size was measured");
            rendered_height += size.height;
            max_item_width = max_item_width.max(size.width);
            measured_items.push_back(ListItem::Measured { size, focus_handle: item.focus_handle() });
        }
        rendered_height += padding.bottom;
        let item_count = old_items.summary().count;
        let mut next_ix = scroll_top.item_ix + item_layouts.len();
        let mut reached_end = next_ix == item_count;

        // Prepare to start walking upward from the item at the scroll top.
        cursor.seek(&Count(scroll_top.item_ix), Bias::Right);

        // If the rendered items do not fill the visible region, or a reveal left space above
        // its item, then adjust the scroll top upward.
        let mut backfill = available_height - rendered_height;
        if reveal_space > px(0.) {
            backfill = backfill.max(reveal_space);
        }
        if backfill > -scroll_top.offset_in_item {
            while backfill > px(0.) {
                cursor.prev();
                if let Some(item) = cursor.item() {
                    let item_index = cursor.start().0;
                    let mut element = render_item(item_index, window, cx);
                    let element_size = element.layout_as_root(available_item_space, window, cx);
                    let focus_handle = item.focus_handle();
                    backfill -= element_size.height;
                    measured_items.push_front(ListItem::Measured { size: element_size, focus_handle });
                    item_layouts.push_front(ItemLayout { index: item_index, element, size: element_size });
                    if item.contains_focused(window, cx) {
                        rendered_focused_item = true;
                    }
                } else {
                    break;
                }
            }

            scroll_top = ListOffset { item_ix: cursor.start().0, offset_in_item: -backfill };

            // A reveal near the start reserved more space than the rows above fill; show the rows below instead.
            if reveal_space > px(0.) {
                let mut unfilled = backfill;
                let mut following = old_items.cursor::<Count>(());
                following.seek(&Count(next_ix), Bias::Right);
                while unfilled > px(0.)
                    && let Some(item) = following.item()
                {
                    let mut element = render_item(next_ix, window, cx);
                    let element_size = element.layout_as_root(available_item_space, window, cx);
                    unfilled -= element_size.height;
                    item_layouts.push_back(ItemLayout { index: next_ix, element, size: element_size });
                    if item.contains_focused(window, cx) {
                        rendered_focused_item = true;
                    }
                    next_ix += 1;
                    following.next();
                }
                reached_end = next_ix == item_count;
            }

            match (self.alignment, reached_end) {
                (ListAlignment::Top, _) | (ListAlignment::Bottom, false) => {
                    scroll_top.offset_in_item = scroll_top.offset_in_item.max(px(0.));
                    if !reveal_deferred {
                        self.logical_scroll_top = Some(scroll_top);
                    }
                }
                (ListAlignment::Bottom, true) => {
                    if !reveal_deferred {
                        self.logical_scroll_top = None;
                    }
                }
            }
        }

        // Measure items in the leading overdraw
        let mut leading_overdraw = scroll_top.offset_in_item;
        while leading_overdraw < self.overdraw {
            cursor.prev();
            if let Some(item) = cursor.item() {
                let size = if let ListItem::Measured { size, .. } = item {
                    *size
                } else {
                    let mut element = render_item(cursor.start().0, window, cx);
                    element.layout_as_root(available_item_space, window, cx)
                };

                leading_overdraw += size.height;
                measured_items.push_front(ListItem::Measured { size, focus_handle: item.focus_handle() });
            } else {
                break;
            }
        }

        let measured_range = cursor.start().0..(cursor.start().0 + measured_items.len());
        self.items = replace_item_range(&old_items, measured_range, measured_items);

        // Keep rendering an off-screen focused item after the visible ones so keyboard interaction still works.
        if !rendered_focused_item {
            let mut cursor = self.items.filter::<_, Count>((), |summary| summary.has_focus_handles);
            cursor.next();
            while let Some(item) = cursor.item() {
                if item.contains_focused(window, cx) {
                    let item_index = cursor.start().0;
                    let mut element = render_item(cursor.start().0, window, cx);
                    let size = element.layout_as_root(available_item_space, window, cx);
                    item_layouts.push_back(ItemLayout { index: item_index, element, size });
                    break;
                }
                cursor.next();
            }
        }

        LayoutItemsResponse { max_item_width, scroll_top, item_layouts }
    }

    fn prepaint_items(
        &mut self,
        bounds: Bounds<Pixels>,
        padding: Edges<Pixels>,
        autoscroll: bool,
        render_item: &mut RenderItemFn,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<LayoutItemsResponse, ListOffset> {
        let item_width = item_width(bounds.size.width, &padding);
        window.transact(|window| {
            match self.measuring_behavior {
                ListMeasuringBehavior::Measure(has_measured) if !has_measured => {
                    self.layout_all_items(item_width, render_item, window, cx);
                }
                ListMeasuringBehavior::Measure(..) | ListMeasuringBehavior::Visible => {}
            }

            let mut layout_response =
                self.layout_items(Some(item_width), bounds.size.height, &padding, render_item, window, cx);

            // Avoid honoring autoscroll requests from elements other than our children.
            window.take_autoscroll();

            // Only paint the visible items, if there is actually any space for them (taking padding into account)
            if bounds.size.height <= padding.top + padding.bottom {
                layout_response.item_layouts.clear();
                return Ok(layout_response);
            }
            let mut item_origin = bounds.origin + Point::new(padding.left, padding.top);
            item_origin.y -= layout_response.scroll_top.offset_in_item;
            for item in &mut layout_response.item_layouts {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    item.element.prepaint_at(item_origin, window, cx);
                });

                if let Some(autoscroll_bounds) = window.take_autoscroll()
                    && autoscroll
                {
                    if autoscroll_bounds.top() < bounds.top() {
                        let mut item_ix = item.index;
                        let mut offset_in_item = autoscroll_bounds.top() - item_origin.y;

                        // The requested top can sit above this item's top; walk into earlier items so the offset
                        // stays non-negative and no blank space appears above the list.
                        let mut cursor = self.items.cursor::<Count>(());
                        cursor.seek(&Count(item_ix), Bias::Right);
                        while offset_in_item < Pixels::ZERO {
                            cursor.prev();
                            let Some(prev_item) = cursor.item() else {
                                offset_in_item = Pixels::ZERO;
                                break;
                            };
                            let size = prev_item.size().unwrap_or_else(|| {
                                let mut element = render_item(cursor.start().0, window, cx);
                                let item_available_size = size(item_width.into(), AvailableSpace::MinContent);
                                element.layout_as_root(item_available_size, window, cx)
                            });
                            item_ix = cursor.start().0;
                            offset_in_item += size.height;
                        }

                        return Err(ListOffset { item_ix, offset_in_item });
                    } else if autoscroll_bounds.bottom() > bounds.bottom() {
                        let mut cursor = self.items.cursor::<Count>(());
                        cursor.seek(&Count(item.index), Bias::Right);
                        let mut height = bounds.size.height - padding.top - padding.bottom;

                        // Account for the height of the element down until the autoscroll bottom.
                        height -= autoscroll_bounds.bottom() - item_origin.y;

                        // Keep decreasing the scroll top until we fill all the available space.
                        while height > Pixels::ZERO {
                            cursor.prev();
                            let Some(item) = cursor.item() else { break };

                            let size = item.size().unwrap_or_else(|| {
                                let mut item = render_item(cursor.start().0, window, cx);
                                let item_available_size = size(item_width.into(), AvailableSpace::MinContent);
                                item.layout_as_root(item_available_size, window, cx)
                            });
                            height -= size.height;
                        }

                        return Err(ListOffset {
                            item_ix: cursor.start().0,
                            offset_in_item: if height < Pixels::ZERO { -height } else { Pixels::ZERO },
                        });
                    }
                }

                item_origin.y += item.size.height;
            }

            Ok(layout_response)
        })
    }

    // Scrollbar support

    fn set_offset_from_scrollbar(&mut self, point: Point<Pixels>) {
        let Some(bounds) = self.last_layout_bounds else {
            return;
        };
        let height = bounds.size.height;

        let padding = self.last_padding.unwrap_or_default();
        // Scrollbar drag positions are computed from the content height
        // captured at drag start, so map them back using the same height.
        let content_height = self.scrollbar_drag_start_height.unwrap_or_else(|| self.items.summary().height);
        let scroll_max = (content_height + padding.top + padding.bottom - height).max(px(0.));
        let new_scroll_top = (-point.y).max(px(0.)).min(scroll_max);

        if self.alignment == ListAlignment::Bottom && new_scroll_top == scroll_max {
            self.pending_scroll = None;
            self.logical_scroll_top = None;
        } else {
            let scroll_top = self.list_offset_at_y(new_scroll_top);
            self.rebase_pending_scroll(scroll_top);
            self.logical_scroll_top = Some(scroll_top);
        }
    }
}

impl Debug for ListItem {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unmeasured { .. } => write!(f, "Unrendered"),
            Self::Measured { size, .. } => f.debug_struct("Rendered").field("size", size).finish(),
        }
    }
}

/// An offset into the list's items, in terms of the item index and the number
/// of pixels off the top left of the item.
#[derive(Debug, Clone, Copy, Default)]
pub struct ListOffset {
    /// The index of an item in the list.
    pub item_ix: usize,
    /// The number of pixels to offset from the item index.
    pub offset_in_item: Pixels,
}

/// What a list sized by its content is measured from.
#[derive(Clone, Copy, PartialEq)]
struct InferredContent {
    max_element_width: Pixels,
    total_height: Pixels,
}

impl MeasureState for InferredContent {}

impl Element for List {
    type RequestLayoutState = ();
    type PrepaintState = ListPrepaintState;

    fn id(&self) -> Option<crate::ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (crate::LayoutId, Self::RequestLayoutState) {
        let layout_id = match self.sizing_behavior {
            ListSizingBehavior::Infer => {
                let mut style = Style::default();
                style.overflow.y = Overflow::Scroll;
                style.refine(&self.style);
                window.with_text_style(style.text_style().cloned(), |window| {
                    let state = &mut *self.state.0.borrow_mut();

                    let available_height = if let Some(last_bounds) = state.last_layout_bounds {
                        last_bounds.size.height
                    } else {
                        // If we don't have the last layout bounds (first render),
                        // we might just use the overdraw value as the available height to layout enough items.
                        state.overdraw
                    };
                    let padding =
                        content_insets(&style, state.last_layout_bounds.unwrap_or_default().size, window.rem_size());

                    let layout_response =
                        state.layout_items(None, available_height, &padding, &mut self.render_item, window, cx);
                    let max_element_width = layout_response.max_item_width;

                    let summary = state.items.summary();
                    let total_height = summary.height;

                    let content = InferredContent { max_element_width, total_height };
                    let (layout_id, _) = window.request_retained_measured_layout(
                        &style,
                        |kept: &InferredContent| *kept == content,
                        || {
                            (
                                Rc::new(content),
                                move |known_dimensions: Size<Option<Pixels>>,
                                      available_space: Size<AvailableSpace>,
                                      _: &mut Window,
                                      _: &mut App| {
                                    let width = known_dimensions.width.unwrap_or(match available_space.width {
                                        AvailableSpace::Definite(x) => x,
                                        AvailableSpace::MinContent | AvailableSpace::MaxContent => max_element_width,
                                    });
                                    let height = match available_space.height {
                                        AvailableSpace::Definite(height) => total_height.min(height),
                                        AvailableSpace::MinContent | AvailableSpace::MaxContent => total_height,
                                    };
                                    size(width, height)
                                },
                            )
                        },
                    );
                    layout_id
                })
            }
            ListSizingBehavior::Auto => {
                let mut style = Style::default();
                style.refine(&self.style);
                window.with_text_style(style.text_style().cloned(), |window| window.request_layout(&style, None, cx))
            }
        };
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> ListPrepaintState {
        let state = &mut *self.state.0.borrow_mut();
        state.reset = false;

        let mut style = Style::default();
        style.refine(&self.style);

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        let padding = content_insets(&style, bounds.size, window.rem_size());

        // If the width available to items has changed, invalidate all cached item heights
        let last_item_width = state
            .last_layout_bounds
            .zip(state.last_padding)
            .map(|(last_bounds, last_padding)| item_width(last_bounds.size.width, &last_padding));
        if last_item_width.is_none_or(|width| width != item_width(bounds.size.width, &padding)) {
            let new_items = SumTree::from_iter(
                state
                    .items
                    .iter()
                    .map(|item| ListItem::Unmeasured { size_hint: None, focus_handle: item.focus_handle() }),
                (),
            );

            state.items = new_items;
            state.measuring_behavior.reset();
        }

        let layout = match state.prepaint_items(bounds, padding, true, &mut self.render_item, window, cx) {
            Ok(layout) => layout,
            Err(autoscroll_request) => {
                state.logical_scroll_top = Some(autoscroll_request);
                state
                    .prepaint_items(bounds, padding, false, &mut self.render_item, window, cx)
                    .expect("prepaint without autoscroll always succeeds")
            }
        };

        state.last_layout_bounds = Some(bounds);
        state.last_padding = Some(padding);
        ListPrepaintState { hitbox, layout }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let current_view = window.current_view();

        // Registered before children so their scroll-wheel handlers run first in bubble (reverse order) and can
        // stop the list from scrolling, matching div scroll containers.
        let list_state = self.state.clone();
        let height = bounds.size.height;
        let mut scroll_top = prepaint.layout.scroll_top;
        let hitbox_id = prepaint.hitbox.id;
        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox_id.should_handle_scroll(window) {
                let delta = event.delta.pixel_delta(px(20.)).y;
                if list_state.0.borrow_mut().scroll(&mut scroll_top, height, delta) {
                    cx.notify(current_view);
                }
            }
        });

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for item in &mut prepaint.layout.item_layouts {
                item.element.paint(window, cx);
            }
        });
    }
}

/// The scroll offset into a revealed row. A negative value leaves room for earlier rows; a positive one
/// (a row taller than the viewport) uses up at most the top padding.
fn reveal_offset(item_height: Pixels, viewport_height: Pixels, padding: &Edges<Pixels>) -> Pixels {
    (padding.top + item_height + padding.bottom - viewport_height).min(padding.top)
}

/// Items are laid out inside the list's padding and border.
fn content_insets(style: &Style, size: Size<Pixels>, rem_size: Pixels) -> Edges<Pixels> {
    let padding = style.padding.to_pixels(size.into(), rem_size);
    let border = style.border_widths.to_pixels(rem_size);
    Edges {
        top: padding.top + border.top,
        right: padding.right + border.right,
        bottom: padding.bottom + border.bottom,
        left: padding.left + border.left,
    }
}

fn item_width(list_width: Pixels, insets: &Edges<Pixels>) -> Pixels {
    list_width - insets.left - insets.right
}

impl IntoElement for List {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for List {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl sum_tree::Item for ListItem {
    type Summary = ListItemSummary;

    fn summary(&self, (): ()) -> Self::Summary {
        match self {
            ListItem::Unmeasured { size_hint, focus_handle } => ListItemSummary {
                count: 1,
                height: if let Some(size) = size_hint { size.height } else { px(0.) },
                has_focus_handles: focus_handle.is_some(),
                has_unknown_height: size_hint.is_none(),
            },
            ListItem::Measured { size, focus_handle, .. } => ListItemSummary {
                count: 1,
                height: size.height,
                has_focus_handles: focus_handle.is_some(),
                has_unknown_height: false,
            },
        }
    }
}

impl sum_tree::ContextLessSummary for ListItemSummary {
    fn zero() -> Self {
        ListItemSummary::default()
    }

    fn add_summary(&mut self, summary: &Self) {
        self.count += summary.count;
        self.height += summary.height;
        self.has_focus_handles |= summary.has_focus_handles;
        self.has_unknown_height |= summary.has_unknown_height;
    }
}

impl<'a> sum_tree::Dimension<'a, ListItemSummary> for Count {
    fn zero(_cx: ()) -> Self {
        Count::default()
    }

    fn add_summary(&mut self, summary: &'a ListItemSummary, (): ()) {
        self.0 += summary.count;
    }
}

impl sum_tree::SeekTarget<'_, ListItemSummary, ListItemSummary> for Count {
    fn cmp(&self, other: &ListItemSummary, (): ()) -> Ordering {
        self.0.partial_cmp(&other.count).expect("counts are never NaN")
    }
}

impl sum_tree::SeekTarget<'_, ListItemSummary, ListItemSummary> for Height {
    fn cmp(&self, other: &ListItemSummary, (): ()) -> Ordering {
        self.0.partial_cmp(&other.height).expect("heights are never NaN")
    }
}

#[cfg(test)]
mod tests {
    use sum_tree::SumTree;

    use super::ListAlignment;
    use super::ListItem;
    use super::ListOffset;
    use super::ListState;
    use super::PendingScroll;
    use super::content_insets;
    use super::item_width;
    use super::replace_item_range;
    use super::reveal_offset;
    use super::unmeasured_items;
    use crate::Bounds;
    use crate::Edges;
    use crate::Pixels;
    use crate::Style;
    use crate::point;
    use crate::px;
    use crate::size;

    fn measured(heights: &[f32]) -> SumTree<ListItem> {
        SumTree::from_iter(
            heights.iter().map(|&height| ListItem::Measured { size: size(px(0.), px(height)), focus_handle: None }),
            (),
        )
    }

    fn heights(items: &SumTree<ListItem>) -> Vec<Option<Pixels>> {
        items.iter().map(|item| item.size().map(|size| size.height)).collect()
    }

    fn offset(offset: ListOffset) -> (usize, Pixels) {
        (offset.item_ix, offset.offset_in_item)
    }

    fn list_with_heights(item_heights: &[f32]) -> ListState {
        let list = ListState::new(0, ListAlignment::Top, px(0.));
        list.0.borrow_mut().items = measured(item_heights);
        list
    }

    fn laid_out(list: &ListState, viewport_height: f32) {
        let state = &mut *list.0.borrow_mut();
        state.last_layout_bounds =
            Some(Bounds { origin: point(px(0.), px(0.)), size: size(px(100.), px(viewport_height)) });
    }

    fn pending_reveal(list: &ListState) -> Option<(usize, Pixels)> {
        match list.0.borrow().pending_scroll {
            Some(PendingScroll::Reveal { item_ix, space_above }) => Some((item_ix, space_above)),
            _ => None,
        }
    }

    #[test]
    fn scroll_applies_events_in_order_between_paints() {
        let list = list_with_heights(&[20.; 10]);
        let state = &mut *list.0.borrow_mut();
        let mut scroll_top = ListOffset { item_ix: 0, offset_in_item: px(0.) };
        // A zero-distance event (gesture end) keeps the movement before it, and a reversal subtracts from it.
        for (delta, expected, repaints) in
            [(-30., 30., true), (-20., 50., true), (0., 50., false), (-10., 60., true), (20., 40., true)]
        {
            assert_eq!(state.scroll(&mut scroll_top, px(100.), px(delta)), repaints);
            assert_eq!(state.scroll_top(&scroll_top), px(expected));
            assert_eq!(offset(state.logical_scroll_top()), offset(scroll_top));
        }
        // Movement past an edge is discarded, so a reversal there moves the list at once.
        state.scroll(&mut scroll_top, px(100.), px(-500.));
        assert_eq!(state.scroll_top(&scroll_top), px(100.));
        state.scroll(&mut scroll_top, px(100.), px(10.));
        assert_eq!(state.scroll_top(&scroll_top), px(90.));

        state.reset = true;
        assert!(!state.scroll(&mut scroll_top, px(100.), px(10.)));
        assert_eq!(state.scroll_top(&scroll_top), px(90.));
    }

    #[test]
    fn reveal_offset_bottom_aligns_a_row_that_fits() {
        let padding = Edges { top: px(4.), bottom: px(6.), ..Edges::default() };
        assert_eq!(reveal_offset(px(20.), px(100.), &Edges::default()), px(-80.));
        assert_eq!(reveal_offset(px(20.), px(100.), &padding), px(-70.));
        // A row taller than the viewport starts at its top, past the top padding at most.
        assert_eq!(reveal_offset(px(150.), px(100.), &Edges::default()), px(0.));
        assert_eq!(reveal_offset(px(150.), px(100.), &padding), px(4.));
    }

    #[test]
    fn scroll_to_reveal_item_scrolls_measured_rows_minimally() {
        let list = list_with_heights(&[20.; 10]);
        laid_out(&list, 50.);
        // Row 1 is fully visible: nothing moves, even with the first row partly scrolled off.
        list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(5.) });
        list.scroll_to_reveal_item(1);
        assert_eq!(offset(list.logical_scroll_top()), (0, px(5.)));
        // Row 4 ends at 100, so the 50px viewport starts at 50, 10px into row 2.
        list.scroll_to_reveal_item(4);
        assert_eq!(offset(list.logical_scroll_top()), (2, px(10.)));
        assert_eq!(pending_reveal(&list), None);
        // A row above the viewport goes to the top.
        list.scroll_to_reveal_item(1);
        assert_eq!(offset(list.logical_scroll_top()), (1, px(0.)));
    }

    #[test]
    fn scroll_to_reveal_item_anchors_on_a_row_past_unmeasured_ones() {
        let list = ListState::new(10, ListAlignment::Top, px(0.));
        laid_out(&list, 50.);
        list.scroll_to_reveal_item(6);
        assert_eq!(offset(list.logical_scroll_top()), (6, px(0.)));
        assert_eq!(pending_reveal(&list), Some((6, Pixels::MAX)));
        // Repeating the request, or one before any layout, keeps the anchor.
        list.scroll_to_reveal_item(6);
        assert_eq!(pending_reveal(&list), Some((6, Pixels::MAX)));

        let list = ListState::new(10, ListAlignment::Top, px(0.));
        list.scroll_to_reveal_item(6);
        assert_eq!(pending_reveal(&list), Some((6, Pixels::MAX)));
    }

    #[test]
    fn scroll_to_reveal_item_keeps_the_rows_above_an_unmeasured_row() {
        let list = list_with_heights(&[20., 20., 20.]);
        list.splice(3..3, 2);
        laid_out(&list, 50.);
        list.scroll_to(ListOffset { item_ix: 1, offset_in_item: px(0.) });
        // Rows 1 and 2 are known, row 3 is not: it may keep the 40px above it.
        list.scroll_to_reveal_item(3);
        assert_eq!(offset(list.logical_scroll_top()), (3, px(0.)));
        assert_eq!(pending_reveal(&list), Some((3, px(40.))));
        // A user scroll supersedes the reveal.
        list.scroll_by(px(5.));
        assert_eq!(pending_reveal(&list), None);
    }

    #[test]
    fn scroll_to_reveal_item_past_the_end_scrolls_to_the_end() {
        let list = list_with_heights(&[20.; 3]);
        list.scroll_to_reveal_item(7);
        assert_eq!(offset(list.logical_scroll_top()), (3, px(0.)));
        assert_eq!(pending_reveal(&list), None);
    }

    #[test]
    fn unmeasured_items_have_no_size_or_focus_handle() {
        let items = unmeasured_items(3);
        assert_eq!(items.summary().count, 3);
        assert!(items.summary().has_unknown_height);
        assert!(!items.summary().has_focus_handles);
        assert_eq!(heights(&items), vec![None; 3]);
    }

    #[test]
    fn replace_item_range_keeps_items_outside_the_range() {
        let items = measured(&[1., 2., 3., 4.]);
        let replaced = replace_item_range(&items, 1..3, measured(&[9., 8., 7.]).iter().cloned());
        assert_eq!(heights(&replaced), [1., 9., 8., 7., 4.].map(|height| Some(px(height))));
        assert_eq!(heights(&replace_item_range(&items, 4..4, [])), heights(&items));
        assert!(heights(&replace_item_range(&items, 0..4, [])).is_empty());
    }

    #[test]
    fn new_and_reset_build_unmeasured_items() {
        let list = ListState::new(4, ListAlignment::Top, px(0.));
        assert_eq!(list.item_count(), 4);
        assert_eq!(heights(&list.0.borrow().items), vec![None; 4]);

        list.0.borrow_mut().items = measured(&[1., 2.]);
        list.scroll_to(ListOffset { item_ix: 1, offset_in_item: px(1.) });
        list.reset(3);
        assert!(list.0.borrow().reset);
        assert_eq!(heights(&list.0.borrow().items), vec![None; 3]);
        assert_eq!(offset(list.logical_scroll_top()), (0, px(0.)));
    }

    #[test]
    fn splice_replaces_items_and_shifts_the_scroll_top() {
        let list = list_with_heights(&[10., 10., 10., 10.]);
        list.scroll_to(ListOffset { item_ix: 3, offset_in_item: px(5.) });
        list.splice(0..2, 3);
        assert_eq!(list.item_count(), 5);
        assert_eq!(offset(list.logical_scroll_top()), (4, px(5.)));
        assert_eq!(heights(&list.0.borrow().items)[..3], [None; 3]);

        list.splice(3..5, 1);
        assert_eq!(offset(list.logical_scroll_top()), (3, px(0.)));
    }

    #[test]
    fn remeasure_items_keeps_count_and_hints_and_invalidates_the_range() {
        let list = list_with_heights(&[10., 20., 30.]);
        list.remeasure_items(1..2);
        let state = list.0.borrow();
        assert_eq!(heights(&state.items), [Some(px(10.)), None, Some(px(30.))]);
        let hints: Vec<_> = state.items.iter().map(|item| item.size_hint().map(|size| size.height)).collect();
        assert_eq!(hints, [10., 20., 30.].map(|height| Some(px(height))));
    }

    #[test]
    fn list_offset_at_y_finds_the_item_containing_y() {
        let list = list_with_heights(&[10., 20., 30.]);
        let state = list.0.borrow();
        assert_eq!(offset(state.list_offset_at_y(px(0.))), (0, px(0.)));
        assert_eq!(offset(state.list_offset_at_y(px(15.))), (1, px(5.)));
        assert_eq!(offset(state.list_offset_at_y(px(30.))), (2, px(0.)));
    }

    #[test]
    fn scroll_px_offset_for_scrollbar_is_the_negated_scroll_top() {
        let list = list_with_heights(&[10., 20., 30.]);
        list.scroll_to(ListOffset { item_ix: 2, offset_in_item: px(4.) });
        assert_eq!(list.scroll_px_offset_for_scrollbar(), point(px(0.), px(-34.)));
    }

    #[test]
    fn bounds_for_item_places_measured_items_below_the_scroll_top() {
        let list = list_with_heights(&[10., 20., 30.]);
        {
            let mut state = list.0.borrow_mut();
            state.last_layout_bounds = Some(Bounds::new(point(px(100.), px(50.)), size(px(80.), px(40.))));
            state.last_padding = Some(Edges { top: px(0.), right: px(3.), bottom: px(0.), left: px(2.) });
        }
        list.scroll_to(ListOffset { item_ix: 1, offset_in_item: px(5.) });
        assert_eq!(list.bounds_for_item(0), None);
        assert_eq!(
            list.bounds_for_item(2),
            Some(Bounds::from_corners(point(px(102.), px(65.)), point(px(177.), px(95.))))
        );
        list.remeasure_items(2..3);
        assert_eq!(list.bounds_for_item(2), None);
    }

    #[test]
    fn content_insets_add_padding_and_border() {
        let style = Style {
            padding: Edges { top: px(1.).into(), right: px(2.).into(), bottom: px(3.).into(), left: px(4.).into() },
            border_widths: Edges {
                top: px(10.).into(),
                right: px(20.).into(),
                bottom: px(30.).into(),
                left: px(40.).into(),
            },
            ..Style::default()
        };
        assert_eq!(
            content_insets(&style, size(px(100.), px(100.)), px(16.)),
            Edges { top: px(11.), right: px(22.), bottom: px(33.), left: px(44.) }
        );
    }

    #[test]
    fn item_width_excludes_horizontal_insets() {
        let insets = Edges { top: px(5.), right: px(30.), bottom: px(5.), left: px(10.) };
        assert_eq!(item_width(px(100.), &insets), px(60.));
    }
}
