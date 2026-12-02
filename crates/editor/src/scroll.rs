mod actions;
mod autoscroll;
pub(crate) mod scroll_amount;

use core::fmt::Debug;
use std::time::Duration;
use std::time::Instant;

pub use autoscroll::Autoscroll;
pub use autoscroll::AutoscrollStrategy;
use gpui::Along as _;
use gpui::App;
use gpui::AppContext as _;
use gpui::Axis;
use gpui::Context;
use gpui::Entity;
use gpui::EntityId;
use gpui::OngoingScroll;
use gpui::Pixels;
use gpui::Task;
use gpui::TouchPhase;
use gpui::Window;
use gpui::point;
use gpui_util::ResultExt as _;
use multi_buffer::Anchor;
use multi_buffer::MultiBufferSnapshot;
use multi_buffer::ToPoint as _;
pub(crate) use scroll_amount::ScrollAmount;
use sum_tree::Bias;
use ui::scrollbars::ScrollbarAutoHide;

use crate::DisplayPoint;
use crate::DisplayRow;
use crate::Editor;
use crate::EditorEvent;
use crate::EditorMode;
use crate::RowExt as _;
use crate::SelectionEffects;
use crate::SizingBehavior;
use crate::display_map::DisplaySnapshot;
use crate::display_map::ToDisplayPoint as _;
use crate::hover_popover::hide_hover;

const SCROLLBAR_SHOW_INTERVAL: Duration = Duration::from_secs(1);
/// Ease-out cubic is ~95% there at 63% of its duration; scale so it matches `motion::NAVIGATION`.
const SMOOTH_SCROLL_DURATION: Duration = Duration::from_micros((gpui::motion::NAVIGATION / 0.6316 * 1e6) as u64);
/// Jumps of at most this many rows (e.g. the cursor stepping past the viewport edge) snap.
const SMOOTH_SCROLL_MIN_JUMP_ROWS: ScrollOffset = 1.;
/// Longer jumps skip ahead and only animate the last this-many screens.
const SMOOTH_SCROLL_MAX_SCREENS: ScrollOffset = 1.;
const SMOOTH_SCROLL_EPSILON: ScrollOffset = 0.01;

/// A jump that is drawn as an animation. The scroll anchor moves to the target at once;
/// only drawing trails it by `delta` display rows, decaying to zero.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SmoothScroll {
    delta: ScrollOffset,
    started_at: Instant,
}

impl SmoothScroll {
    /// Rows the viewport is still drawn above its logical position, or `None` once settled.
    fn remaining(&self, now: Instant) -> Option<ScrollOffset> {
        let t = now.saturating_duration_since(self.started_at).as_secs_f64() / SMOOTH_SCROLL_DURATION.as_secs_f64();
        if t >= 1. {
            return None;
        }
        // Ease out cubic.
        let remaining = self.delta * (1. - t).powi(3);
        (remaining.abs() > SMOOTH_SCROLL_EPSILON).then_some(remaining)
    }

    fn offset(smooth_scroll: Option<SmoothScroll>, now: Instant) -> ScrollOffset {
        smooth_scroll.and_then(|smooth_scroll| smooth_scroll.remaining(now)).unwrap_or(0.)
    }

    /// The animation after the logical scroll top jumped from `from_top` to `to_top`. It starts
    /// where the viewport is currently drawn, so retargeting mid-flight doesn't snap.
    fn for_jump(
        in_flight: Option<SmoothScroll>,
        from_top: ScrollOffset,
        to_top: ScrollOffset,
        visible_line_count: Option<ScrollOffset>,
        now: Instant,
    ) -> Option<SmoothScroll> {
        if (to_top - from_top).abs() <= SMOOTH_SCROLL_MIN_JUMP_ROWS {
            return in_flight;
        }
        let drawn_top = from_top - SmoothScroll::offset(in_flight, now);
        let mut delta = to_top - drawn_top;
        if let Some(visible_line_count) = visible_line_count {
            let max_distance = SMOOTH_SCROLL_MAX_SCREENS * visible_line_count;
            delta = delta.clamp(-max_distance, max_distance);
        }
        (delta.abs() > SMOOTH_SCROLL_EPSILON).then_some(SmoothScroll { delta, started_at: now })
    }
}

pub struct WasScrolled(pub(crate) bool);

pub type ScrollOffset = f64;
pub(crate) type ScrollPixelOffset = f64;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollAnchor {
    pub offset: gpui::Point<ScrollOffset>,
    pub anchor: Anchor,
}

impl ScrollAnchor {
    fn new() -> Self {
        Self { offset: gpui::Point::default(), anchor: Anchor::Min }
    }

    fn scroll_position(&self, snapshot: &DisplaySnapshot) -> gpui::Point<ScrollOffset> {
        self.offset.apply_along(Axis::Vertical, |offset| {
            if self.anchor == Anchor::Min {
                0.
            } else {
                let scroll_top = self.anchor.to_display_point(snapshot).row().as_f64();
                (offset + scroll_top).max(0.)
            }
        })
    }

    pub(crate) fn top_row(&self, buffer: &MultiBufferSnapshot) -> u32 {
        self.anchor.to_point(buffer).row
    }
}

/// In the split diff view, the two sides share a ScrollAnchor using this struct.
/// Either side can set a ScrollAnchor that points to its own multibuffer, and we store the ID of the display map
/// that the last-written anchor came from so that we know how to resolve it to a DisplayPoint.
///
/// For normal editors, this just acts as a wrapper around a ScrollAnchor.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SharedScrollAnchor {
    pub(crate) scroll_anchor: ScrollAnchor,
    pub(crate) display_map_id: Option<EntityId>,
    /// Shared so both sides of a split diff animate together.
    smooth_scroll: Option<SmoothScroll>,
}

impl SharedScrollAnchor {
    pub(crate) fn scroll_position(&self, snapshot: &DisplaySnapshot) -> gpui::Point<ScrollOffset> {
        let snapshot = if let Some(display_map_id) = self.display_map_id
            && display_map_id != snapshot.display_map_id
        {
            let companion_snapshot = snapshot
                .companion_snapshot()
                .expect("shared scroll anchor references a non native display map, but snapshot has no companion");
            assert_eq!(
                companion_snapshot.display_map_id, display_map_id,
                "shared scroll anchor display map should match the snapshot's split companion"
            );
            companion_snapshot
        } else {
            snapshot
        };

        self.scroll_anchor.scroll_position(snapshot)
    }

    fn scroll_top_display_point(&self, snapshot: &DisplaySnapshot) -> DisplayPoint {
        let snapshot = if let Some(display_map_id) = self.display_map_id
            && display_map_id != snapshot.display_map_id
        {
            let companion_snapshot = snapshot
                .companion_snapshot()
                .expect("shared scroll anchor references a non native display map, but snapshot has no companion");
            assert_eq!(
                companion_snapshot.display_map_id, display_map_id,
                "shared scroll anchor display map should match the snapshot's split companion"
            );
            companion_snapshot
        } else {
            snapshot
        };

        self.scroll_anchor.anchor.to_display_point(snapshot)
    }
}

#[derive(Copy, Clone, Default, PartialEq, Eq)]
pub(crate) enum ScrollbarThumbState {
    #[default]
    Idle,
    Hovered,
    Dragging,
}

#[derive(PartialEq, Eq)]
pub(crate) struct ActiveScrollbarState {
    axis: Axis,
    thumb_state: ScrollbarThumbState,
}

impl ActiveScrollbarState {
    const fn new(axis: Axis, thumb_state: ScrollbarThumbState) -> Self {
        ActiveScrollbarState { axis, thumb_state }
    }

    pub(crate) fn thumb_state_for_axis(&self, axis: Axis) -> Option<ScrollbarThumbState> {
        (self.axis == axis).then_some(self.thumb_state)
    }
}

pub(crate) struct ScrollManager {
    vertical_scroll_margin: ScrollOffset,
    anchor: Entity<SharedScrollAnchor>,
    /// Value to be used for clamping the x component of the SharedScrollAnchor's offset.
    ///
    /// We store this outside the SharedScrollAnchor so that the two sides of a split diff can share
    /// a horizontal scroll offset that may be out of range for one of the editors (when one side is wider than the other).
    /// Each side separately clamps the x component using its own scroll_max_x when reading from the SharedScrollAnchor.
    scroll_max_x: Option<f64>,
    ongoing: OngoingScroll,
    /// The second element indicates whether the autoscroll request is local
    /// (true) or remote (false). Local requests are initiated by user actions,
    /// while remote requests come from external sources.
    autoscroll_request: Option<(Autoscroll, bool)>,
    last_autoscroll: Option<(gpui::Point<ScrollOffset>, ScrollOffset, ScrollOffset, AutoscrollStrategy)>,
    show_scrollbars: bool,
    hide_scrollbar_task: Option<Task<()>>,
    active_scrollbar: Option<ActiveScrollbarState>,
    visible_line_count: Option<f64>,
    visible_column_count: Option<f64>,
    forbid_vertical_scroll: bool,
    minimap_thumb_state: Option<ScrollbarThumbState>,
}

impl ScrollManager {
    pub(crate) fn new(cx: &mut Context<Editor>) -> Self {
        let anchor = cx.new(|_| SharedScrollAnchor {
            scroll_anchor: ScrollAnchor::new(),
            display_map_id: None,
            smooth_scroll: None,
        });
        ScrollManager {
            vertical_scroll_margin: 3.0,
            anchor,
            scroll_max_x: None,
            ongoing: OngoingScroll::default(),
            autoscroll_request: None,
            show_scrollbars: true,
            hide_scrollbar_task: None,
            active_scrollbar: None,
            last_autoscroll: None,
            visible_line_count: None,
            visible_column_count: None,
            forbid_vertical_scroll: false,
            minimap_thumb_state: None,
        }
    }

    pub(crate) fn clone_state(
        &mut self,
        other: &Self,
        other_snapshot: &DisplaySnapshot,
        my_snapshot: &DisplaySnapshot,
        cx: &mut Context<Editor>,
    ) {
        let native_anchor = other.native_anchor(other_snapshot, cx);
        self.anchor.update(cx, |this, _| {
            this.scroll_anchor = native_anchor;
            this.display_map_id = Some(my_snapshot.display_map_id);
        });
        self.ongoing = other.ongoing;
    }

    fn offset(&self, cx: &App) -> gpui::Point<f64> {
        let mut offset = self.anchor.read(cx).scroll_anchor.offset;
        if let Some(max_x) = self.scroll_max_x {
            offset.x = offset.x.min(max_x);
        }
        offset
    }

    /// Get a ScrollAnchor whose `anchor` field is guaranteed to point into the multibuffer for the provided snapshot.
    ///
    /// For normal editors, this just retrieves the internal ScrollAnchor and is lossless. When the editor is part of a split diff,
    /// we may need to translate the anchor to point to the "native" multibuffer first. That translation is lossy,
    /// so this method should be used sparingly---if you just need a scroll position or display point, call the appropriate helper method instead,
    /// since they can losslessly handle the case where the ScrollAnchor was last set from the other side.
    pub(crate) fn native_anchor(&self, snapshot: &DisplaySnapshot, cx: &App) -> ScrollAnchor {
        let shared = self.anchor.read(cx);

        let mut result = if let Some(display_map_id) = shared.display_map_id
            && display_map_id != snapshot.display_map_id
        {
            let companion_snapshot = snapshot
                .companion_snapshot()
                .expect("shared scroll anchor references a non native display map, but the snapshot has no companion");
            assert_eq!(
                companion_snapshot.display_map_id, display_map_id,
                "shared scroll anchor display map should match the companion used for native anchor conversion"
            );

            let mut display_point = shared.scroll_anchor.anchor.to_display_point(companion_snapshot);
            *display_point.column_mut() = 0;
            let buffer_point = snapshot.display_point_to_point(display_point, Bias::Left);
            let anchor = snapshot.buffer_snapshot().anchor_before(buffer_point);
            ScrollAnchor { anchor, offset: shared.scroll_anchor.offset }
        } else {
            shared.scroll_anchor
        };

        if let Some(max_x) = self.scroll_max_x {
            result.offset.x = result.offset.x.min(max_x);
        }
        result
    }

    pub(crate) fn shared_scroll_anchor(&self, cx: &App) -> SharedScrollAnchor {
        let mut shared = *self.anchor.read(cx);
        if let Some(max_x) = self.scroll_max_x {
            shared.scroll_anchor.offset.x = shared.scroll_anchor.offset.x.min(max_x);
        }
        shared
    }

    fn scroll_top_display_point(&self, snapshot: &DisplaySnapshot, cx: &App) -> DisplayPoint {
        self.anchor.read(cx).scroll_top_display_point(snapshot)
    }

    pub(crate) fn scroll_anchor_entity(&self) -> Entity<SharedScrollAnchor> {
        self.anchor.clone()
    }

    pub(crate) fn set_shared_scroll_anchor(&mut self, entity: Entity<SharedScrollAnchor>) {
        self.anchor = entity;
    }

    pub(crate) fn unshare_scroll_anchor(&mut self, snapshot: &DisplaySnapshot, cx: &mut Context<Editor>) {
        let scroll_anchor = self.native_anchor(snapshot, cx);
        self.anchor = cx.new(|_| SharedScrollAnchor {
            scroll_anchor,
            display_map_id: Some(snapshot.display_map_id),
            smooth_scroll: None,
        });
    }

    pub(crate) fn filter_scroll_delta(&mut self, delta: &mut gpui::Point<Pixels>, touch_phase: TouchPhase) {
        self.ongoing.filter(delta, touch_phase);
    }

    pub(crate) fn scroll_position(&self, snapshot: &DisplaySnapshot, cx: &App) -> gpui::Point<ScrollOffset> {
        let mut pos = self.anchor.read(cx).scroll_position(snapshot);
        if let Some(max_x) = self.scroll_max_x {
            pos.x = pos.x.min(max_x);
        }
        pos
    }

    fn set_scroll_position(
        &mut self,
        scroll_position: gpui::Point<ScrollOffset>,
        map: &DisplaySnapshot,
        scroll_beyond_last_line: bool,
        local: bool,
        autoscroll: bool,
        window: &Window,
        cx: &mut Context<Editor>,
    ) -> WasScrolled {
        let scroll_top = scroll_position.y.max(0.);
        let scroll_top = match self.visible_line_count {
            Some(height_in_lines) if !scroll_beyond_last_line => {
                let max_row = map.max_point().row().as_f64();
                scroll_top.min(max_row - height_in_lines + 1.).max(0.)
            }
            _ => scroll_top,
        };
        let scroll_top_row = DisplayRow(scroll_top as u32);
        let scroll_top_buffer_point =
            map.clip_point(DisplayPoint::new(scroll_top_row, scroll_position.x as u32), Bias::Left).to_point(map);
        let top_anchor = map.buffer_snapshot().anchor_before(scroll_top_buffer_point);

        self.set_anchor(
            ScrollAnchor {
                anchor: top_anchor,
                offset: point(scroll_position.x.max(0.), scroll_top - top_anchor.to_display_point(map).row().as_f64()),
            },
            map,
            local,
            autoscroll,
            window,
            cx,
        )
    }

    fn set_anchor(
        &mut self,
        anchor: ScrollAnchor,
        display_map: &DisplaySnapshot,
        local: bool,
        autoscroll: bool,
        window: &Window,
        cx: &mut Context<Editor>,
    ) -> WasScrolled {
        let adjusted_anchor = if self.forbid_vertical_scroll {
            let current = self.anchor.read(cx);
            ScrollAnchor {
                offset: gpui::Point::new(anchor.offset.x, current.scroll_anchor.offset.y),
                anchor: current.scroll_anchor.anchor,
            }
        } else {
            anchor
        };

        self.scroll_max_x.take();
        self.autoscroll_request.take();

        let current = self.anchor.read(cx);
        if current.scroll_anchor == adjusted_anchor {
            return WasScrolled(false);
        }

        self.anchor.update(cx, |shared, _| {
            shared.scroll_anchor = adjusted_anchor;
            shared.display_map_id = Some(display_map.display_map_id);
        });
        cx.emit(EditorEvent::ScrollPositionChanged { local, autoscroll });
        self.show_scrollbars(window, cx);
        cx.notify();

        WasScrolled(true)
    }

    /// Draws the jump of the logical scroll top from `from_top` to where it is now as an animation.
    fn animate_jump(&self, from_top: ScrollOffset, display_map: &DisplaySnapshot, cx: &mut Context<Editor>) {
        let to_top = self.anchor.read(cx).scroll_position(display_map).y;
        let now = cx.background_executor().now();
        let visible_line_count = self.visible_line_count;
        self.anchor.update(cx, |shared, _| {
            shared.smooth_scroll =
                SmoothScroll::for_jump(shared.smooth_scroll, from_top, to_top, visible_line_count, now);
        });
    }

    /// Rows the viewport should be drawn above its logical scroll position while a jump animates.
    pub(crate) fn smooth_scroll_offset(&self, cx: &App) -> ScrollOffset {
        SmoothScroll::offset(self.anchor.read(cx).smooth_scroll, cx.background_executor().now())
    }

    pub(crate) fn show_scrollbars(&mut self, window: &Window, cx: &mut Context<Editor>) {
        if !self.show_scrollbars {
            self.show_scrollbars = true;
            cx.notify();
        }

        if cx.default_global::<ScrollbarAutoHide>().should_hide() {
            self.hide_scrollbar_task = Some(cx.spawn_in(window, async move |editor, cx| {
                cx.background_executor().timer(SCROLLBAR_SHOW_INTERVAL).await;
                editor
                    .update(cx, |editor, cx| {
                        editor.scroll_manager.show_scrollbars = false;
                        cx.notify();
                    })
                    .log_err();
            }));
        } else {
            self.hide_scrollbar_task = None;
        }
    }

    pub(crate) const fn scrollbars_visible(&self) -> bool {
        self.show_scrollbars
    }

    const fn has_autoscroll_request(&self) -> bool {
        self.autoscroll_request.is_some()
    }

    pub(crate) const fn take_autoscroll_request(&mut self) -> Option<(Autoscroll, bool)> {
        self.autoscroll_request.take()
    }

    pub(crate) const fn active_scrollbar_state(&self) -> Option<&ActiveScrollbarState> {
        self.active_scrollbar.as_ref()
    }

    pub(crate) fn dragging_scrollbar_axis(&self) -> Option<Axis> {
        self.active_scrollbar
            .as_ref()
            .filter(|scrollbar| scrollbar.thumb_state == ScrollbarThumbState::Dragging)
            .map(|scrollbar| scrollbar.axis)
    }

    pub(crate) fn any_scrollbar_dragged(&self) -> bool {
        self.active_scrollbar.as_ref().is_some_and(|scrollbar| scrollbar.thumb_state == ScrollbarThumbState::Dragging)
    }

    pub(crate) fn set_hovered_scroll_thumb_axis(&mut self, axis: Axis, cx: &mut Context<Editor>) {
        self.update_active_scrollbar_state(Some(ActiveScrollbarState::new(axis, ScrollbarThumbState::Hovered)), cx);
    }

    pub(crate) fn set_dragged_scroll_thumb_axis(&mut self, axis: Axis, cx: &mut Context<Editor>) {
        self.update_active_scrollbar_state(Some(ActiveScrollbarState::new(axis, ScrollbarThumbState::Dragging)), cx);
    }

    pub(crate) fn reset_scrollbar_state(&mut self, cx: &mut Context<Editor>) {
        self.update_active_scrollbar_state(None, cx);
    }

    fn update_active_scrollbar_state(&mut self, new_state: Option<ActiveScrollbarState>, cx: &mut Context<Editor>) {
        if self.active_scrollbar != new_state {
            self.active_scrollbar = new_state;
            cx.notify();
        }
    }

    pub(crate) fn set_is_hovering_minimap_thumb(&mut self, hovered: bool, cx: &mut Context<Editor>) {
        self.update_minimap_thumb_state(
            Some(if hovered { ScrollbarThumbState::Hovered } else { ScrollbarThumbState::Idle }),
            cx,
        );
    }

    pub(crate) fn set_is_dragging_minimap(&mut self, cx: &mut Context<Editor>) {
        self.update_minimap_thumb_state(Some(ScrollbarThumbState::Dragging), cx);
    }

    pub(crate) fn hide_minimap_thumb(&mut self, cx: &mut Context<Editor>) {
        self.update_minimap_thumb_state(None, cx);
    }

    pub(crate) fn is_dragging_minimap(&self) -> bool {
        self.minimap_thumb_state.is_some_and(|state| state == ScrollbarThumbState::Dragging)
    }

    fn update_minimap_thumb_state(&mut self, thumb_state: Option<ScrollbarThumbState>, cx: &mut Context<Editor>) {
        if self.minimap_thumb_state != thumb_state {
            self.minimap_thumb_state = thumb_state;
            cx.notify();
        }
    }

    pub(crate) const fn minimap_thumb_state(&self) -> Option<ScrollbarThumbState> {
        self.minimap_thumb_state
    }

    pub(crate) fn clamp_scroll_left(&mut self, max: f64, cx: &App) -> bool {
        let current_x = self.anchor.read(cx).scroll_anchor.offset.x;
        self.scroll_max_x = Some(max);
        current_x > max
    }

    pub(crate) const fn forbid_vertical_scroll(&self) -> bool {
        self.forbid_vertical_scroll
    }
}

impl Editor {
    pub(crate) const fn has_autoscroll_request(&self) -> bool {
        self.scroll_manager.has_autoscroll_request()
    }

    pub(crate) const fn vertical_scroll_margin(&self) -> usize {
        self.scroll_manager.vertical_scroll_margin as usize
    }

    /// Whether the editor can scroll one page beyond its last line.
    pub(crate) const fn scroll_beyond_last_line(&self) -> bool {
        matches!(
            self.mode,
            EditorMode::Minimap { .. } | EditorMode::Full { sizing_behavior: SizingBehavior::Default, .. }
        )
    }

    pub fn set_vertical_scroll_margin(&mut self, margin_rows: usize, cx: &mut Context<Self>) {
        self.scroll_manager.vertical_scroll_margin = margin_rows as f64;
        cx.notify();
    }

    pub(crate) const fn visible_line_count(&self) -> Option<f64> {
        self.scroll_manager.visible_line_count
    }

    pub(crate) fn visible_row_count(&self) -> Option<u32> {
        self.visible_line_count().map(|line_count| line_count as u32 - 1)
    }

    const fn visible_column_count(&self) -> Option<f64> {
        self.scroll_manager.visible_column_count
    }

    pub(crate) fn set_visible_line_count(&mut self, lines: f64, window: &Window, cx: &mut Context<Self>) {
        let opened_first_time = self.scroll_manager.visible_line_count.is_none();
        self.scroll_manager.visible_line_count = Some(lines);
        if opened_first_time {
            self.update_data_on_scroll(false, window, cx);
        }
    }

    pub(crate) const fn set_visible_column_count(&mut self, columns: f64) {
        self.scroll_manager.visible_column_count = Some(columns);
    }

    pub(crate) fn apply_scroll_delta(
        &mut self,
        scroll_delta: gpui::Point<f32>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let mut delta = scroll_delta;
        if self.scroll_manager.forbid_vertical_scroll {
            delta.y = 0.0;
        }
        let display_map = self.display_snapshot(cx);
        let position = self.scroll_manager.scroll_position(&display_map, cx) + delta.map(f64::from);
        self.set_scroll_position_taking_display_map(position, true, false, display_map, window, cx);
    }

    pub fn set_scroll_position(
        &mut self,
        scroll_position: gpui::Point<ScrollOffset>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> WasScrolled {
        let mut position = scroll_position;
        if self.scroll_manager.forbid_vertical_scroll {
            let current_position = self.scroll_position(cx);
            position.y = current_position.y;
        }
        self.set_scroll_position_internal(position, true, false, window, cx)
    }

    /// Scrolls so that `row` is at the top of the editor view.
    fn set_scroll_top_row(&mut self, row: DisplayRow, window: &mut Window, cx: &mut Context<Editor>) {
        let snapshot = self.snapshot(window, cx).display_snapshot;
        let new_screen_top = DisplayPoint::new(row, 0);
        let new_screen_top = new_screen_top.to_offset(&snapshot, Bias::Left);
        let new_anchor = snapshot.buffer_snapshot().anchor_before(new_screen_top);

        self.set_scroll_anchor(ScrollAnchor { anchor: new_anchor, offset: gpui::Point::default() }, window, cx);
    }

    fn set_scroll_position_internal(
        &mut self,
        scroll_position: gpui::Point<ScrollOffset>,
        local: bool,
        autoscroll: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> WasScrolled {
        let map = self.display_snapshot(cx);

        self.set_scroll_position_taking_display_map(scroll_position, local, autoscroll, map, window, cx)
    }

    fn set_scroll_position_taking_display_map(
        &mut self,
        scroll_position: gpui::Point<ScrollOffset>,
        local: bool,
        autoscroll: bool,
        display_map: DisplaySnapshot,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> WasScrolled {
        hide_hover(self, cx);
        let adjusted_position = if self.scroll_manager.forbid_vertical_scroll {
            let current_position = self.scroll_manager.scroll_position(&display_map, cx);
            gpui::Point::new(scroll_position.x, current_position.y)
        } else {
            scroll_position
        };
        let scroll_beyond_last_line = self.scroll_beyond_last_line();
        self.scroll_manager.set_scroll_position(
            adjusted_position,
            &display_map,
            scroll_beyond_last_line,
            local,
            autoscroll,
            window,
            cx,
        )
    }

    pub fn scroll_position(&self, cx: &mut Context<Self>) -> gpui::Point<ScrollOffset> {
        let display_map = self.display_snapshot(cx);
        self.scroll_manager.scroll_position(&display_map, cx)
    }

    pub fn set_scroll_anchor(&mut self, scroll_anchor: ScrollAnchor, window: &mut Window, cx: &mut Context<Self>) {
        hide_hover(self, cx);
        let display_map = self.display_snapshot(cx);
        self.scroll_manager.set_anchor(scroll_anchor, &display_map, true, false, window, cx);
    }

    fn scroll_screen(&mut self, amount: ScrollAmount, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.mode, EditorMode::SingleLine) {
            cx.propagate();
            return;
        }

        // lint: expect(module_cycle)
        if self.take_rename(true, window, cx).is_some() {
            return;
        }

        let mut current_position = self.scroll_position(cx);
        let Some(visible_line_count) = self.visible_line_count() else {
            return;
        };
        let Some(visible_column_count) = self.visible_column_count() else {
            return;
        };

        // If the scroll position is currently at the left edge of the document
        // (x == 0.0) and the intent is to scroll right, the gutter's margin
        // should first be added to the current position, otherwise the cursor
        // will end at the column position minus the margin, which looks off.
        if current_position.x == 0.0
            && amount.columns(visible_column_count) > 0.
            && let Some(last_position_map) = &self.last_position_map
        {
            // lint: expect(module_cycle)
            current_position.x += f64::from(self.gutter_dimensions.margin / last_position_map.em_advance);
        }
        let new_position =
            current_position + point(amount.columns(visible_column_count), amount.lines(visible_line_count));
        if self.set_scroll_position(new_position, window, cx).0 {
            let display_map = self.display_snapshot(cx);
            self.scroll_manager.animate_jump(current_position.y, &display_map, cx);
        }
    }

    pub(crate) fn scroll_screen_with_cursor_margin(
        &mut self,
        amount: ScrollAmount,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.scroll_screen(amount, window, cx);

        let Some(visible_line_count) = self.visible_line_count() else {
            return;
        };
        let display_snapshot = self.display_snapshot(cx);
        let top = self.scroll_manager.scroll_top_display_point(&display_snapshot, cx);
        let vertical_scroll_margin = (self.vertical_scroll_margin() as u32).min(visible_line_count as u32 / 2);

        let max_point = display_snapshot.max_point();
        let min_row = if top.row().0 == 0 { DisplayRow(0) } else { DisplayRow(top.row().0 + vertical_scroll_margin) };
        let max_row = if top.row().0 + visible_line_count as u32 >= max_point.row().0 {
            max_point.row()
        } else {
            DisplayRow((top.row().0 + visible_line_count as u32).saturating_sub(1 + vertical_scroll_margin))
        };

        // lint: expect(module_cycle)
        self.change_selections(SelectionEffects::no_scroll().nav_history(false), window, cx, |s| {
            s.move_with(&mut |map, selection| {
                let head = selection.head();
                let new_row = if head.row() < min_row {
                    min_row
                } else if head.row() > max_row {
                    max_row
                } else {
                    head.row()
                };
                if new_row != head.row() {
                    let new_head = map.clip_point(DisplayPoint::new(new_row, head.column()), Bias::Left);
                    selection.collapse_to(new_head, selection.goal);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {

    use super::Duration;
    use super::Instant;
    use super::SMOOTH_SCROLL_DURATION;
    use super::SMOOTH_SCROLL_EPSILON;
    use super::SmoothScroll;

    #[test]
    fn smooth_scroll_eases_out_from_the_full_distance_to_nothing() {
        let started_at = Instant::now();
        let smooth_scroll = SmoothScroll { delta: 20., started_at };

        assert_eq!(smooth_scroll.remaining(started_at), Some(20.));
        let quarter = smooth_scroll.remaining(started_at + SMOOTH_SCROLL_DURATION / 4).unwrap();
        let half = smooth_scroll.remaining(started_at + SMOOTH_SCROLL_DURATION / 2).unwrap();
        assert!(20. > quarter && quarter > half && half > 0.);
        assert!(half < 10., "expected an ease out, got {half} left halfway");
        assert_eq!(smooth_scroll.remaining(started_at + SMOOTH_SCROLL_DURATION), None);
    }

    #[test]
    fn smooth_scroll_is_95_percent_there_at_the_navigation_settle_time() {
        let started_at = Instant::now();
        let smooth_scroll = SmoothScroll { delta: 100., started_at };
        let at = started_at + Duration::from_secs_f32(gpui::motion::NAVIGATION);
        let remaining = smooth_scroll.remaining(at).unwrap();
        assert!((remaining - 5.).abs() < 0.1, "{remaining} rows left");
    }

    #[test]
    fn smooth_scroll_settles_once_the_remaining_distance_is_imperceptible() {
        let started_at = Instant::now();
        let smooth_scroll = SmoothScroll { delta: SMOOTH_SCROLL_EPSILON / 2., started_at };
        assert_eq!(smooth_scroll.remaining(started_at), None);
    }

    #[test]
    fn smooth_scroll_offset_is_zero_without_an_animation() {
        let now = Instant::now();
        assert_eq!(SmoothScroll::offset(None, now), 0.);
        let settled = SmoothScroll { delta: 20., started_at: now };
        assert_eq!(SmoothScroll::offset(Some(settled), now + SMOOTH_SCROLL_DURATION), 0.);
        assert_eq!(SmoothScroll::offset(Some(settled), now), 20.);
    }

    #[test]
    fn smooth_scroll_animates_a_jump_from_where_it_started() {
        let now = Instant::now();
        let smooth_scroll = SmoothScroll::for_jump(None, 10., 15., Some(10.), now);
        assert_eq!(smooth_scroll, Some(SmoothScroll { delta: 5., started_at: now }));
        let smooth_scroll = SmoothScroll::for_jump(None, 15., 10., Some(10.), now);
        assert_eq!(smooth_scroll, Some(SmoothScroll { delta: -5., started_at: now }));
    }

    #[test]
    fn smooth_scroll_snaps_single_row_jumps() {
        let now = Instant::now();
        assert_eq!(SmoothScroll::for_jump(None, 10., 11., Some(10.), now), None);
        let in_flight = Some(SmoothScroll { delta: 8., started_at: now });
        assert_eq!(SmoothScroll::for_jump(in_flight, 10., 9., Some(10.), now), in_flight);
    }

    #[test]
    fn smooth_scroll_only_animates_the_last_screen_of_a_long_jump() {
        let now = Instant::now();
        assert_eq!(SmoothScroll::for_jump(None, 0., 150., Some(10.), now).unwrap().delta, 10.);
        assert_eq!(SmoothScroll::for_jump(None, 150., 0., Some(10.), now).unwrap().delta, -10.);
        assert_eq!(SmoothScroll::for_jump(None, 0., 150., None, now).unwrap().delta, 150.);
    }

    #[test]
    fn smooth_scroll_retargets_from_where_the_viewport_is_drawn() {
        let started_at = Instant::now();
        let in_flight = Some(SmoothScroll { delta: 20., started_at });
        let now = started_at + SMOOTH_SCROLL_DURATION / 2;
        // Halfway through, 20 * 0.5^3 = 2.5 rows remain, so the viewport is drawn at 97.5.
        let smooth_scroll = SmoothScroll::for_jump(in_flight, 100., 105., Some(10.), now).unwrap();
        assert_eq!(smooth_scroll, SmoothScroll { delta: 7.5, started_at: now });
    }
}
