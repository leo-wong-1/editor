//! The minimap: layout, painting and the markers (cursors, git hunks,
//! highlights, diagnostics) drawn on it. It doubles as the editor's vertical
//! scroll widget, since there's no vertical scrollbar.

use std::cmp::Reverse;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use buffer_diff::DiffHunkStatusKind;
use gpui::AbsoluteLength;
use gpui::Along as _;
use gpui::AnyElement;
use gpui::App;
use gpui::AppContext as _;
use gpui::Axis as ScrollbarAxis;
use gpui::BorderStyle;
use gpui::Bounds;
use gpui::ContentMask;
use gpui::Context;
use gpui::Corners;
use gpui::CursorStyle;
use gpui::DispatchPhase;
use gpui::Edges;
use gpui::HitboxBehavior;
use gpui::Hsla;
use gpui::IntoElement as _;
use gpui::IsZero as _;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::MouseMoveEvent;
use gpui::MouseUpEvent;
use gpui::PaintQuad;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::StyleRefinement;
use gpui::Styled as _;
use gpui::Task;
use gpui::Window;
use gpui::div;
use gpui::point;
use gpui::px;
use gpui::quad;
use gpui::size;
use itertools::Itertools as _;
use multi_buffer::Anchor;
use multi_buffer::MultiBufferPoint;
use rustc_hash::FxHashMap;
use workspace::item::Item as _;
use workspace::item::ItemBufferKind;

use super::ColoredRange;
use super::EditorElement;
use super::EditorLayout;
use super::ScrollbarLayout;
use super::ScrollbarLayoutInformation;
use crate::DisplayRow;
use crate::DisplaySnapshot;
use crate::Editor;
use crate::EditorSnapshot;
use crate::MINIMAP_FONT_SIZE;
use crate::Point;
use crate::RowExt as _;
use crate::Selection;
use crate::display_map::HighlightKey;
use crate::display_map::ToDisplayPoint as _;
use crate::scroll::ScrollOffset;
use crate::scroll::ScrollPixelOffset;
use crate::scroll::ScrollbarThumbState;

type DrawnSelections = (Arc<[Selection<Anchor>]>, Option<Selection<Anchor>>);
type HighlightRanges = Arc<[Range<Anchor>]>;

/// What a minimap draws from its parent editor, as of the minimap's last
/// render. The minimap view is cached and nothing notifies it, so its parent
/// compares these every frame and has it rendered again when one changed.
pub(crate) struct MinimapInputs {
    snapshot: DisplaySnapshot,
    selections: Option<DrawnSelections>,
    background_highlights: Vec<(HighlightKey, HighlightRanges)>,
    focused: bool,
}

/// The selections as a minimap draws them: `None` while all are empty
/// cursors, which it leaves to its parent's cursor markers.
fn drawn_selections(
    disjoint: &Arc<[Selection<Anchor>]>,
    pending: Option<&Selection<Anchor>>,
    line_mode: bool,
) -> Option<DrawnSelections> {
    let drawn = line_mode || disjoint.iter().chain(pending).any(|selection| selection.start != selection.end);
    drawn.then(|| (Arc::clone(disjoint), pending.copied()))
}

fn same_drawn_selections(a: Option<&DrawnSelections>, b: Option<&DrawnSelections>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(&a.0, &b.0) && a.1 == b.1,
        _ => false,
    }
}

/// Whether `current` holds the ranges recorded in `recorded`. Ranges set again
/// unchanged (document highlights on a cursor move) count as the same.
fn same_background_highlights<F>(
    recorded: &[(HighlightKey, HighlightRanges)],
    current: &FxHashMap<HighlightKey, (F, HighlightRanges)>,
) -> bool {
    recorded.len() == current.len()
        && recorded.iter().all(|(key, ranges)| {
            current.get(key).is_some_and(|(_, current)| Arc::ptr_eq(ranges, current) || ranges == current)
        })
}

/// How long a minimap may show text older than its editor's. A change to the
/// text or its highlighting lays out every minimap row again, and one
/// keystroke brings several (the edit, the reparse, semantic tokens,
/// diagnostics), so they are drawn together at most this often.
const MINIMAP_CONTENT_REFRESH_INTERVAL: Duration = Duration::from_millis(250);

/// Where a minimap stands on drawing its editor's changed text.
#[derive(Default)]
pub(crate) enum MinimapRefresh {
    /// It shows the text it was last compared with.
    #[default]
    Idle,
    /// The text changed; the task makes the refresh due.
    Scheduled(#[expect(dead_code, reason = "held to keep the timer running")] Task<()>),
    /// The interval passed: the next frame renders the minimap.
    Due,
}

impl MinimapRefresh {
    /// Whether a minimap whose editor's text changed is rendered in this frame.
    const fn renders_changed_content(&self) -> bool {
        matches!(self, MinimapRefresh::Due)
    }

    const fn is_scheduled(&self) -> bool {
        matches!(self, MinimapRefresh::Scheduled(_))
    }
}

impl Editor {
    /// Records what the minimap is about to draw from this editor and returns
    /// whether it has to render: when `force`d, when anything but the text
    /// changed, or when changed text is due ([`MinimapRefresh`]).
    fn update_minimap_inputs(
        &mut self,
        snapshot: &DisplaySnapshot,
        force: bool,
        window: &Window,
        cx: &Context<Editor>,
    ) -> bool {
        let selections = drawn_selections(
            &self.selections.disjoint_anchors_arc(),
            self.selections.pending_anchor(),
            self.selections.line_mode(),
        );
        let focused = self.is_focused(window);
        if !force
            && let Some(inputs) = &self.minimap_inputs
            && inputs.focused == focused
            && same_drawn_selections(inputs.selections.as_ref(), selections.as_ref())
            && same_background_highlights(&inputs.background_highlights, &self.background_highlights)
        {
            if snapshot.same_chunks_as(&inputs.snapshot) {
                return false;
            }
            if !self.minimap_refresh.renders_changed_content() {
                if !self.minimap_refresh.is_scheduled() {
                    self.minimap_refresh = MinimapRefresh::Scheduled(cx.spawn(async move |editor, cx| {
                        cx.background_executor().timer(MINIMAP_CONTENT_REFRESH_INTERVAL).await;
                        editor
                            .update(cx, |editor, cx| {
                                editor.minimap_refresh = MinimapRefresh::Due;
                                cx.notify();
                            })
                            .ok();
                    }));
                }
                return false;
            }
        }
        self.minimap_refresh = MinimapRefresh::Idle;
        self.minimap_inputs = Some(MinimapInputs {
            snapshot: snapshot.clone(),
            selections,
            background_highlights: self
                .background_highlights
                .iter()
                .map(|(key, (_, ranges))| (*key, Arc::clone(ranges)))
                .collect(),
            focused,
        });
        true
    }
}

impl EditorElement {
    pub(super) fn layout_minimap(
        &self,
        snapshot: &EditorSnapshot,
        minimap_width: Pixels,
        scroll_position: gpui::Point<f64>,
        scrollbar_layout_information: &ScrollbarLayoutInformation,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<MinimapLayout> {
        let minimap_editor = self.editor.read(cx).minimap().cloned()?;

        let active_editor = self.editor.read(cx).workspace().and_then(|ws| {
            let i = ws.read(cx).shown_pane().read(cx).active_item()?;
            i.act_as::<Editor>(cx)
        });
        if active_editor.is_some_and(|e| e != self.editor) {
            return None;
        }

        if !snapshot.mode.is_full() || minimap_width.is_zero() {
            return None;
        }

        const MINIMAP_AXIS: ScrollbarAxis = ScrollbarAxis::Vertical;

        let ScrollbarLayoutInformation { editor_bounds, scroll_range, glyph_grid_cell } = scrollbar_layout_information;

        let line_height = glyph_grid_cell.height;
        let scroll_position = scroll_position.along(MINIMAP_AXIS);

        let top_right_anchor = editor_bounds.top_right();

        let thumb_state = self.editor.read_with(cx, |editor, _| editor.scroll_manager.minimap_thumb_state());

        let minimap_bounds = Bounds::from_anchor_and_size(
            gpui::Anchor::TopRight,
            top_right_anchor,
            size(minimap_width, editor_bounds.size.height),
        );
        let minimap_line_height = self.get_minimap_line_height(
            minimap_editor
                .read(cx)
                .text_style_refinement
                .as_ref()
                .and_then(|refinement| refinement.font_size)
                .unwrap_or(MINIMAP_FONT_SIZE),
            window,
            cx,
        );
        let minimap_height = minimap_bounds.size.height;

        let visible_editor_lines = (editor_bounds.size.height / line_height) as f64;
        let total_editor_lines = (scroll_range.height / line_height) as f64;
        let minimap_lines = (minimap_height / minimap_line_height) as f64;

        let minimap_scroll_top = MinimapLayout::calculate_minimap_top_offset(
            total_editor_lines,
            visible_editor_lines,
            minimap_lines,
            scroll_position,
        );

        let layout = ScrollbarLayout::for_minimap(
            window.insert_hitbox(minimap_bounds, HitboxBehavior::Normal),
            visible_editor_lines,
            total_editor_lines,
            minimap_line_height,
            scroll_position,
            minimap_scroll_top,
        )
        .with_thumb_state(thumb_state);

        let thumb_pixels_per_editor_line =
            MinimapLayout::thumb_pixels_per_editor_line(&layout, total_editor_lines, minimap_line_height);

        let scrolled = minimap_editor
            .update(cx, |editor, cx| editor.set_scroll_position(point(0., minimap_scroll_top), window, cx));
        let render = self
            .editor
            .update(cx, |editor, cx| editor.update_minimap_inputs(&snapshot.display_snapshot, scrolled.0, window, cx));
        if render {
            window.invalidate_cached_view(minimap_editor.entity_id());
        }

        // Required for the drop shadow to be visible
        const PADDING_OFFSET: Pixels = px(4.);

        let mut minimap = div()
            .size_full()
            .shadow_xs()
            .px(PADDING_OFFSET)
            .child(minimap_editor.cached(StyleRefinement::default().size_full()))
            .into_any_element();

        let extended_bounds =
            minimap_bounds.extend(Edges { right: PADDING_OFFSET, left: PADDING_OFFSET, ..Default::default() });
        minimap.layout_as_root(extended_bounds.size.into(), window, cx);
        window.with_absolute_element_offset(extended_bounds.origin, |window| minimap.prepaint(window, cx));

        Some(MinimapLayout {
            minimap,
            thumb_layout: layout,
            minimap_line_height,
            minimap_scroll_top,
            max_scroll_top: total_editor_lines,
            thumb_pixels_per_editor_line,
        })
    }

    fn get_minimap_line_height(&self, font_size: AbsoluteLength, window: &Window, cx: &App) -> Pixels {
        let rem_size = self.rem_size(cx).unwrap_or_else(|| window.rem_size());
        let mut text_style = self.style.text.clone();
        text_style.font_size = font_size;
        text_style.line_height_in_pixels(rem_size)
    }

    pub(super) fn get_minimap_width(
        &self,
        text_width: Pixels,
        em_width: Pixels,
        font_size: Pixels,
        rem_size: Pixels,
        cx: &App,
    ) -> Option<Pixels> {
        let minimap_font_size = self.editor.read_with(cx, |editor, cx| {
            editor.minimap().map(|minimap_editor| {
                minimap_editor
                    .read(cx)
                    .text_style_refinement
                    .as_ref()
                    .and_then(|refinement| refinement.font_size)
                    .unwrap_or(MINIMAP_FONT_SIZE)
            })
        })?;

        let minimap_em_width = em_width * (minimap_font_size.to_pixels(rem_size) / font_size);

        let minimap_width = (text_width * MinimapLayout::MINIMAP_WIDTH_PCT)
            .min(minimap_em_width * MinimapLayout::MINIMAP_MAX_WIDTH_COLUMNS);

        (minimap_width >= minimap_em_width * MinimapLayout::MINIMAP_MIN_WIDTH_COLUMNS).then_some(minimap_width)
    }

    /// Markers (cursors, git hunks, highlights, diagnostics) drawn on top of the
    /// minimap, aligned with the minimap row of the line they belong to.
    fn minimap_marker_quads(
        &self,
        layout: &EditorLayout,
        minimap: &MinimapLayout,
        window: &Window,
        cx: &mut App,
    ) -> Vec<PaintQuad> {
        let bounds = minimap.thumb_layout.hitbox.bounds;
        let track = MinimapMarkerTrack { width: bounds.size.width, line_height: minimap.minimap_line_height };
        let fast_markers = self.collect_fast_minimap_markers(layout, track);
        // Refresh slow markers in the background. Below, we paint whatever
        // markers have already been computed.
        self.refresh_slow_minimap_markers(layout, track, window, cx);

        // Marker quads are laid out for the unscrolled minimap, so cached ones stay
        // valid while scrolling; shift them by the minimap's scroll offset here.
        let origin = bounds.origin
            - point(Pixels::ZERO, Pixels::from(minimap.minimap_scroll_top * f64::from(track.line_height)));
        let slow_markers = Arc::clone(&self.editor.read(cx).scrollbar_marker_state.markers);
        slow_markers
            .iter()
            .chain(&fast_markers)
            .filter_map(|marker| {
                let mut marker = marker.clone();
                marker.bounds.origin += origin;
                marker.bounds.intersects(&bounds).then_some(marker)
            })
            .collect()
    }

    fn collect_fast_minimap_markers(&self, layout: &EditorLayout, track: MinimapMarkerTrack) -> Vec<PaintQuad> {
        if layout.cursors.is_empty() {
            return vec![];
        }
        let cursor_ranges = layout
            .cursors
            .iter()
            .map(|(point, color)| ColoredRange {
                start: point.row(),
                end: point.row(),
                color: color.opacity(MinimapMarkerTrack::CURSOR_LINE_OPACITY),
            })
            .collect_vec();
        track.quads_for_ranges(cursor_ranges, MinimapMarkerLane::Cursor)
    }

    fn refresh_slow_minimap_markers(
        &self,
        layout: &EditorLayout,
        track: MinimapMarkerTrack,
        window: &Window,
        cx: &mut App,
    ) {
        self.editor.update(cx, |editor, cx| {
            let is_singleton = editor.buffer_kind(cx) == ItemBufferKind::Singleton;
            let show_git_diff_markers = is_singleton || editor.allow_git_diff_scrollbar_markers;
            if !is_singleton && !show_git_diff_markers {
                editor.scrollbar_marker_state.dirty = true;
                editor.scrollbar_marker_state.markers = Arc::default();
                editor.scrollbar_marker_state.pending_refresh = None;
                return;
            }
            let track_size = size(track.width, track.line_height);
            if !editor.scrollbar_marker_state.should_refresh(track_size) {
                return;
            }

            let background_highlights = editor.background_highlights.clone();
            let snapshot = layout.position_map.snapshot.clone();
            let theme = theme::theme();

            editor.scrollbar_marker_state.dirty = false;
            editor.scrollbar_marker_state.pending_refresh = Some(cx.spawn_in(window, async move |editor, cx| {
                let scrollbar_markers = cx
                    .background_spawn(async move {
                        let max_point = snapshot.display_snapshot.buffer_snapshot().max_point();
                        let mut marker_quads = Vec::new();
                        if show_git_diff_markers {
                            let marker_row_ranges = snapshot.buffer_snapshot().diff_hunks().map(|hunk| {
                                let start_display_row = MultiBufferPoint::new(hunk.row_range.start.0, 0)
                                    .to_display_point(&snapshot.display_snapshot)
                                    .row();
                                let mut end_display_row = MultiBufferPoint::new(hunk.row_range.end.0, 0)
                                    .to_display_point(&snapshot.display_snapshot)
                                    .row();
                                if end_display_row != start_display_row {
                                    end_display_row.0 -= 1;
                                }
                                let color = match &hunk.status().kind {
                                    DiffHunkStatusKind::Added => theme.colors().version_control_added,
                                    DiffHunkStatusKind::Modified => theme.colors().version_control_modified,
                                    DiffHunkStatusKind::Deleted => theme.colors().version_control_deleted,
                                };
                                ColoredRange { start: start_display_row, end: end_display_row, color }
                            });

                            marker_quads.extend(track.quads_for_ranges(marker_row_ranges, MinimapMarkerLane::Git));
                        }

                        for (background_highlight_id, (_, background_ranges)) in
                            background_highlights.iter().filter(|_| is_singleton)
                        {
                            let is_search_highlights = *background_highlight_id == HighlightKey::BufferSearchHighlights;
                            let is_text_highlights = *background_highlight_id == HighlightKey::SelectedTextHighlight;
                            let is_symbol_occurrences = *background_highlight_id == HighlightKey::DocumentHighlightRead
                                || *background_highlight_id == HighlightKey::DocumentHighlightWrite;
                            if is_search_highlights || is_text_highlights || is_symbol_occurrences {
                                let mut color = theme.status().info;
                                if is_symbol_occurrences {
                                    color.fade_out(0.5);
                                }
                                let marker_row_ranges = background_ranges.iter().map(|range| {
                                    let display_start = range.start.to_display_point(&snapshot.display_snapshot);
                                    let display_end = range.end.to_display_point(&snapshot.display_snapshot);
                                    ColoredRange { start: display_start.row(), end: display_end.row(), color }
                                });
                                marker_quads
                                    .extend(track.quads_for_ranges(marker_row_ranges, MinimapMarkerLane::Highlight));
                            }
                        }

                        if is_singleton {
                            let diagnostics = snapshot
                                .buffer_snapshot()
                                .diagnostics_in_range::<Point>(Point::zero()..max_point)
                                // We want to sort by severity, in order to paint the most severe diagnostics last.
                                .sorted_by_key(|diagnostic| Reverse(diagnostic.diagnostic.severity));

                            let marker_row_ranges = diagnostics.into_iter().map(|diagnostic| {
                                let start_display = diagnostic.range.start.to_display_point(&snapshot.display_snapshot);
                                let end_display = diagnostic.range.end.to_display_point(&snapshot.display_snapshot);
                                let color = match diagnostic.diagnostic.severity {
                                    lsp_types::DiagnosticSeverity::ERROR => theme.status().error,
                                    lsp_types::DiagnosticSeverity::WARNING => theme.status().warning,
                                    lsp_types::DiagnosticSeverity::INFORMATION => theme.status().info,
                                    _ => theme.status().hint,
                                };
                                ColoredRange { start: start_display.row(), end: end_display.row(), color }
                            });
                            marker_quads
                                .extend(track.quads_for_ranges(marker_row_ranges, MinimapMarkerLane::Diagnostic));
                        }

                        Arc::from(marker_quads)
                    })
                    .await;

                editor.update(cx, |editor, cx| {
                    if editor.scrollbar_marker_state.finish_refresh(scrollbar_markers, track_size) {
                        cx.notify();
                    }
                })?;

                Ok(())
            }));
        });
    }

    pub(super) fn paint_minimap(&self, layout: &mut EditorLayout, window: &mut Window, cx: &mut App) {
        let markers =
            layout.minimap.as_ref().map_or_default(|minimap| self.minimap_marker_quads(layout, minimap, window, cx));
        if let Some(mut layout) = layout.minimap.take() {
            let minimap_hitbox = layout.thumb_layout.hitbox.clone();
            let dragging_minimap = self.editor.read(cx).scroll_manager.is_dragging_minimap();

            window.paint_layer(layout.thumb_layout.hitbox.bounds, |window| {
                window.with_element_namespace("minimap", |window| {
                    layout.minimap.paint(window, cx);
                    if let Some(thumb_bounds) = layout.thumb_layout.thumb_bounds {
                        let minimap_thumb_color = match layout.thumb_layout.thumb_state {
                            ScrollbarThumbState::Idle => theme::theme().colors().minimap_thumb_background,
                            ScrollbarThumbState::Hovered => theme::theme().colors().minimap_thumb_hover_background,
                            ScrollbarThumbState::Dragging => theme::theme().colors().minimap_thumb_active_background,
                        };
                        window.paint_layer(minimap_hitbox.bounds, |window| {
                            window.paint_quad(quad(
                                thumb_bounds,
                                Corners::default(),
                                minimap_thumb_color,
                                Edges::default(),
                                theme::theme().colors().minimap_thumb_border,
                                BorderStyle::Solid,
                            ));
                        });
                    }
                    // Above the thumb, so its overlay doesn't wash out marker colors.
                    window.paint_layer(minimap_hitbox.bounds, |window| {
                        window.with_content_mask(Some(ContentMask { bounds: minimap_hitbox.bounds }), |window| {
                            for marker in markers {
                                window.paint_quad(marker);
                            }
                        });
                    });
                });
            });

            if dragging_minimap {
                window.set_window_cursor_style(CursorStyle::Arrow);
            } else {
                window.set_cursor_style(CursorStyle::Arrow, &minimap_hitbox);
            }

            let minimap_axis = ScrollbarAxis::Vertical;

            window.on_mouse_event({
                let editor = self.editor.clone();

                let minimap_hitbox = minimap_hitbox.clone();

                let mut mouse_position = window.mouse_position();

                move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        return;
                    }

                    editor.update(cx, |editor, cx| {
                        if event.pressed_button == Some(MouseButton::Left)
                            && editor.scroll_manager.is_dragging_minimap()
                        {
                            let old_position = mouse_position.along(minimap_axis);
                            let new_position = event.position.along(minimap_axis);
                            if let Some(pixels_per_line) = layout.thumb_pixels_per_editor_line
                                && (minimap_hitbox.origin.along(minimap_axis)
                                    ..minimap_hitbox.bottom_right().along(minimap_axis))
                                    .contains(&old_position)
                            {
                                let position = editor.scroll_position(cx).apply_along(minimap_axis, |p| {
                                    (p + ScrollPixelOffset::from((new_position - old_position) / pixels_per_line))
                                        .max(0.)
                                });

                                editor.set_scroll_position(position, window, cx);
                            }
                            cx.stop_propagation();
                        } else if minimap_hitbox.is_hovered(window) {
                            editor.scroll_manager.set_is_hovering_minimap_thumb(
                                !event.dragging()
                                    && layout
                                        .thumb_layout
                                        .thumb_bounds
                                        .is_some_and(|bounds| bounds.contains(&event.position)),
                                cx,
                            );

                            // Stop hover events from propagating to the
                            // underlying editor if the minimap hitbox is hovered
                            if !event.dragging() {
                                cx.stop_propagation();
                            }
                        } else {
                            editor.scroll_manager.hide_minimap_thumb(cx);
                        }
                        mouse_position = event.position;
                    });
                }
            });

            if dragging_minimap {
                window.on_mouse_event({
                    let editor = self.editor.clone();
                    move |event: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            return;
                        }

                        editor.update(cx, |editor, cx| {
                            if minimap_hitbox.is_hovered(window) {
                                editor.scroll_manager.set_is_hovering_minimap_thumb(
                                    layout
                                        .thumb_layout
                                        .thumb_bounds
                                        .is_some_and(|bounds| bounds.contains(&event.position)),
                                    cx,
                                );
                            } else {
                                editor.scroll_manager.hide_minimap_thumb(cx);
                            }
                            cx.stop_propagation();
                        });
                    }
                });
            } else {
                window.on_mouse_event({
                    let editor = self.editor.clone();

                    move |event: &MouseDownEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture || !minimap_hitbox.is_hovered(window) {
                            return;
                        }

                        let event_position = event.position;

                        let Some(thumb_bounds) = layout.thumb_layout.thumb_bounds else {
                            return;
                        };

                        editor.update(cx, |editor, cx| {
                            if !thumb_bounds.contains(&event_position) {
                                let click_position = event_position.relative_to(&minimap_hitbox.origin).y;

                                let top_position =
                                    (click_position - thumb_bounds.size.along(minimap_axis) / 2.0).max(Pixels::ZERO);

                                let scroll_offset = (layout.minimap_scroll_top
                                    + ScrollPixelOffset::from(top_position / layout.minimap_line_height))
                                .min(layout.max_scroll_top);

                                let scroll_position =
                                    editor.scroll_position(cx).apply_along(minimap_axis, |_| scroll_offset);
                                editor.set_scroll_position(scroll_position, window, cx);
                            }

                            editor.scroll_manager.set_is_dragging_minimap(cx);
                            cx.stop_propagation();
                        });
                    }
                });
            }
        }
    }
}

#[derive(Clone, Copy)]
enum MinimapMarkerLane {
    /// Full-width translucent band, like a current line highlight.
    Cursor,
    /// Thin bar on the minimap's left edge.
    Git,
    /// Search / selection / symbol occurrences, right edge, inner lane.
    Highlight,
    /// Diagnostics, right edge, outer lane.
    Diagnostic,
}

/// Marker geometry on the minimap. Rows map to minimap lines of the unscrolled
/// minimap; [`EditorElement::minimap_marker_quads`] applies the scroll offset.
#[derive(Clone, Copy)]
struct MinimapMarkerTrack {
    width: Pixels,
    line_height: Pixels,
}

impl MinimapMarkerTrack {
    const GIT_LANE_WIDTH: Pixels = px(2.);
    const RIGHT_LANE_WIDTH: Pixels = px(3.);
    const MIN_MARKER_HEIGHT: Pixels = px(2.);
    const CURSOR_LINE_OPACITY: f32 = 0.25;

    fn quads_for_ranges(
        self,
        row_ranges: impl IntoIterator<Item = ColoredRange<DisplayRow>>,
        lane: MinimapMarkerLane,
    ) -> Vec<PaintQuad> {
        let x_range = match lane {
            MinimapMarkerLane::Cursor => Pixels::ZERO..self.width,
            MinimapMarkerLane::Git => Pixels::ZERO..Self::GIT_LANE_WIDTH,
            MinimapMarkerLane::Highlight => {
                self.width - Self::RIGHT_LANE_WIDTH * 2.0..self.width - Self::RIGHT_LANE_WIDTH
            }
            MinimapMarkerLane::Diagnostic => self.width - Self::RIGHT_LANE_WIDTH..self.width,
        };

        let row_to_y = |row: DisplayRow| row.as_f64() as f32 * self.line_height;
        let mut pixel_ranges = row_ranges
            .into_iter()
            .map(|range| ColoredRange {
                start: row_to_y(range.start),
                end: row_to_y(range.end) + self.line_height.max(Self::MIN_MARKER_HEIGHT),
                color: range.color,
            })
            .peekable();

        let mut quads = Vec::new();
        while let Some(mut pixel_range) = pixel_ranges.next() {
            while let Some(next_pixel_range) = pixel_ranges.peek() {
                if pixel_range.end >= next_pixel_range.start && pixel_range.color == next_pixel_range.color {
                    pixel_range.end = next_pixel_range.end.max(pixel_range.end);
                    pixel_ranges.next();
                } else {
                    break;
                }
            }

            let bounds =
                Bounds::from_corners(point(x_range.start, pixel_range.start), point(x_range.end, pixel_range.end));
            quads.push(quad(
                bounds,
                Corners::default(),
                pixel_range.color,
                Edges::default(),
                Hsla::transparent_black(),
                BorderStyle::default(),
            ));
        }

        quads
    }
}

pub(super) struct MinimapLayout {
    minimap: AnyElement,
    thumb_layout: ScrollbarLayout,
    minimap_scroll_top: ScrollOffset,
    minimap_line_height: Pixels,
    max_scroll_top: ScrollOffset,
    thumb_pixels_per_editor_line: Option<Pixels>,
}

impl MinimapLayout {
    /// The minimum width of the minimap in columns. If the minimap is smaller than this, it will be hidden.
    const MINIMAP_MIN_WIDTH_COLUMNS: f32 = 20.;
    /// The maximum width of the minimap in columns.
    const MINIMAP_MAX_WIDTH_COLUMNS: f32 = 80.;
    /// The minimap width as a percentage of the editor width.
    const MINIMAP_WIDTH_PCT: f32 = 0.15;
    /// Calculates the scroll top offset the minimap editor has to have based on the
    /// current scroll progress.
    fn calculate_minimap_top_offset(
        document_lines: f64,
        visible_editor_lines: f64,
        visible_minimap_lines: f64,
        scroll_position: f64,
    ) -> ScrollOffset {
        let non_visible_document_lines = (document_lines - visible_editor_lines).max(0.);
        if non_visible_document_lines == 0. {
            0.
        } else {
            let scroll_percentage = (scroll_position / non_visible_document_lines).clamp(0., 1.);
            scroll_percentage * (document_lines - visible_minimap_lines).max(0.)
        }
    }

    /// How far the thumb moves on screen per scrolled editor line.
    ///
    /// The thumb moves along its oversized track, but the minimap content scrolls underneath
    /// it at the same time (see [`Self::calculate_minimap_top_offset`]), so what we actually
    /// see is the difference of the two. Returns `None` if the thumb can't move at all, e.g.
    /// because the whole document fits into the editor or the thumb covers the entire minimap
    /// (extremely unlikely, but may happen for very small editors that we currently allow).
    fn thumb_pixels_per_editor_line(
        thumb_layout: &ScrollbarLayout,
        document_lines: f64,
        minimap_line_height: Pixels,
    ) -> Option<Pixels> {
        let visible_editor_lines = thumb_layout.visible_range.end - thumb_layout.visible_range.start;
        let visible_minimap_lines = (thumb_layout.hitbox.size.height / minimap_line_height) as f64;
        let scrollable_editor_lines = document_lines - visible_editor_lines;
        if scrollable_editor_lines <= 0. {
            return None;
        }

        let minimap_scroll_per_editor_line = (document_lines - visible_minimap_lines).max(0.) / scrollable_editor_lines;
        let pixels_per_line = Pixels::from(
            ScrollOffset::from(thumb_layout.text_unit_size)
                - minimap_scroll_per_editor_line * ScrollOffset::from(minimap_line_height),
        );
        (pixels_per_line > Pixels::ZERO).then_some(pixels_per_line)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use multi_buffer::Anchor;
    use rustc_hash::FxHashMap;
    use text::SelectionGoal;

    use super::MinimapRefresh;
    use super::drawn_selections;
    use super::same_background_highlights;
    use super::same_drawn_selections;
    use crate::Selection;
    use crate::display_map::HighlightKey;

    fn selection(start: Anchor, end: Anchor) -> Selection<Anchor> {
        Selection { id: 0, start, end, reversed: false, goal: SelectionGoal::None }
    }

    #[test]
    fn changed_content_renders_only_once_due() {
        assert!(!MinimapRefresh::Idle.renders_changed_content());
        assert!(!MinimapRefresh::Idle.is_scheduled());
        assert!(MinimapRefresh::Due.renders_changed_content());
        assert!(!MinimapRefresh::Due.is_scheduled());
        let scheduled = MinimapRefresh::Scheduled(gpui::Task::ready(()));
        assert!(!scheduled.renders_changed_content());
        assert!(scheduled.is_scheduled());
    }

    #[test]
    fn empty_cursors_are_not_drawn() {
        let cursors: Arc<[Selection<Anchor>]> = Arc::from(vec![selection(Anchor::Min, Anchor::Min)]);
        let pending = selection(Anchor::Max, Anchor::Max);
        assert!(drawn_selections(&cursors, None, false).is_none());
        assert!(drawn_selections(&cursors, Some(&pending), false).is_none());
        // Line mode selects the cursor's whole line.
        assert!(drawn_selections(&cursors, None, true).is_some());

        let range = selection(Anchor::Min, Anchor::Max);
        assert!(drawn_selections(&cursors, Some(&range), false).is_some());
        assert!(drawn_selections(&Arc::from(vec![range]), None, false).is_some());
    }

    #[test]
    fn drawn_selections_compare_by_identity_and_pending() {
        let ranges: Arc<[Selection<Anchor>]> = Arc::from(vec![selection(Anchor::Min, Anchor::Max)]);
        let pending = selection(Anchor::Min, Anchor::Max);
        let drawn = drawn_selections(&ranges, None, false);
        assert!(same_drawn_selections(None, None));
        assert!(same_drawn_selections(drawn.as_ref(), drawn_selections(&ranges, None, false).as_ref()));
        assert!(!same_drawn_selections(drawn.as_ref(), None));
        assert!(!same_drawn_selections(drawn.as_ref(), drawn_selections(&ranges, Some(&pending), false).as_ref()));
        let replaced: Arc<[Selection<Anchor>]> = Arc::from(ranges.to_vec());
        assert!(!same_drawn_selections(drawn.as_ref(), drawn_selections(&replaced, None, false).as_ref()));
    }

    #[test]
    fn background_highlights_compare_by_content() {
        let ranges: Arc<[_]> = Arc::from(vec![Anchor::Min..Anchor::Max]);
        let recorded = vec![(HighlightKey::BufferSearchHighlights, Arc::clone(&ranges))];
        let mut current = FxHashMap::default();
        assert!(same_background_highlights(&[], &current));
        assert!(!same_background_highlights(&recorded, &current));

        current.insert(HighlightKey::BufferSearchHighlights, ((), Arc::clone(&ranges)));
        assert!(same_background_highlights(&recorded, &current));
        assert!(!same_background_highlights(&[], &current));

        // Set again with equal ranges.
        current.insert(HighlightKey::BufferSearchHighlights, ((), Arc::from(ranges.to_vec())));
        assert!(same_background_highlights(&recorded, &current));

        current.insert(HighlightKey::BufferSearchHighlights, ((), Arc::from(vec![Anchor::Min..Anchor::Min])));
        assert!(!same_background_highlights(&recorded, &current));
    }
}
