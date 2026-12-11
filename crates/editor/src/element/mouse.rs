use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::AnyElement;
use gpui::App;
use gpui::AvailableSpace;
use gpui::ClickEvent;
use gpui::Context;
use gpui::DispatchPhase;
use gpui::Element as _;
use gpui::MouseButton;
use gpui::MouseClickEvent;
use gpui::MouseDownEvent;
use gpui::MouseMoveEvent;
use gpui::MousePressureEvent;
use gpui::MouseUpEvent;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::PressureStage;
use gpui::ScrollDelta;
use gpui::ScrollWheelEvent;
use gpui::Window;
use gpui::anchored;
use gpui::deferred;
use gpui::point;
use gpui::px;
use multi_buffer::MultiBufferRow;
use rustc_hash::FxHashMap;
use sum_tree::Bias;
use util::range::RangeExt as _;

use super::EditorElement;
use super::EditorLayout;
use super::LineNumberLayout;
use super::PositionMap;
use super::SplitSide;
use crate::ColumnarMode;
use crate::DisplayDiffHunk;
use crate::DisplayPoint;
use crate::DisplayRow;
use crate::Editor;
use crate::EditorSnapshot;
use crate::GutterHoverButton;
use crate::JumpData;
use crate::SelectPhase;
use crate::display_map::ToDisplayPoint as _;
use crate::hover_popover::hover_at;
use crate::inlays::inlay_hints::HintTarget;
use crate::mouse_context_menu;
use crate::scroll::ScrollPixelOffset;

/// Scroll speed multiplier while alt is held.
const FAST_SCROLL_SENSITIVITY: f32 = 4.0;
/// Columns kept clear on either side when a selection drag autoscrolls horizontally.
const HORIZONTAL_SCROLL_MARGIN: f32 = 5.0;

impl EditorElement {
    pub(crate) fn mouse_moved(
        editor: &mut Editor,
        event: &MouseMoveEvent,
        position_map: &PositionMap,
        split_side: Option<SplitSide>,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) {
        let text_hitbox = &position_map.text_hitbox;
        let gutter_hitbox = &position_map.gutter_hitbox;
        let modifiers = event.modifiers;
        let text_hovered = text_hitbox.is_hovered(window);
        let gutter_hovered = gutter_hitbox.is_hovered(window);
        editor.set_gutter_hovered(gutter_hovered, cx);

        let point_for_position = position_map.point_for_position(event.position);
        let valid_point = point_for_position.nearest_valid;

        let hovered_diff_control = position_map
            .diff_hunk_control_bounds
            .iter()
            .find(|(_, bounds)| bounds.contains(&event.position))
            .map(|(row, _)| *row);

        let hovered_diff_hunk_row = if let Some(control_row) = hovered_diff_control {
            Some(control_row)
        } else if text_hovered {
            let current_row = valid_point.row();
            position_map.display_hunks.iter().find_map(|(hunk, _)| {
                if let DisplayDiffHunk::Unfolded { display_row_range, .. } = hunk {
                    display_row_range.contains(&current_row).then_some(display_row_range.start)
                } else {
                    None
                }
            })
        } else {
            None
        };

        if hovered_diff_hunk_row != editor.hovered_diff_hunk_row {
            editor.hovered_diff_hunk_row = hovered_diff_hunk_row;
            cx.notify();
        }

        let gutter_hover_button =
            if gutter_hovered && split_side != Some(SplitSide::Left) && editor.show_runnables != Some(false) {
                let buffer_anchor = position_map.snapshot.display_point_to_anchor(valid_point, Bias::Left);

                // The button copies a worktree-relative path, so it would be a no-op
                // for buffers without a worktree file (e.g. untitled buffers).
                if position_map
                    .snapshot
                    .buffer_snapshot()
                    .anchor_to_buffer_anchor(buffer_anchor)
                    .is_some_and(|(_, buffer_snapshot)| worktree::File::from_dyn(buffer_snapshot.file()).is_some())
                {
                    let is_visible = editor.gutter_hover_button.0.is_some_and(|button| button.is_active);

                    if !is_visible {
                        editor.gutter_hover_button.1.get_or_insert_with(|| {
                            cx.spawn(async move |this, cx| {
                                cx.background_executor().timer(Duration::from_millis(200)).await;

                                this.update(cx, |this, cx| {
                                    if let Some(button) = this.gutter_hover_button.0.as_mut() {
                                        button.is_active = true;
                                        cx.notify();
                                    }
                                })
                                .ok();
                            })
                        });
                    }

                    Some(GutterHoverButton { display_row: valid_point.row(), is_active: is_visible })
                } else {
                    editor.gutter_hover_button.1 = None;
                    None
                }
            } else {
                editor.gutter_hover_button.1 = None;
                None
            };

        if gutter_hover_button != editor.gutter_hover_button.0 {
            editor.gutter_hover_button.0 = gutter_hover_button;
            cx.notify();
        }

        // Don't trigger hover popover if mouse is hovering over context menu
        if text_hovered {
            let hint_glyph = position_map.inlay_hint_glyph_for_position(event.position);
            editor.update_hovered_link(
                point_for_position,
                hint_glyph,
                Some(event.position),
                &position_map.snapshot,
                modifiers,
                window,
                cx,
            );

            if hint_glyph.is_none()
                && let Some(point) = point_for_position.as_valid()
            {
                let anchor = position_map
                    .snapshot
                    .buffer_snapshot()
                    .anchor_before(point.to_offset(&position_map.snapshot, Bias::Left));
                hover_at(editor, Some(anchor), Some(event.position), window, cx);
            } else {
                editor.update_inlay_link_and_hover_points(
                    &position_map.snapshot,
                    hint_glyph,
                    Some(event.position),
                    modifiers.secondary(),
                    modifiers.shift,
                    window,
                    cx,
                );
            }
        } else {
            editor.hide_hovered_link(cx);
            hover_at(editor, None, Some(event.position), window, cx);
        }
    }

    pub(super) fn layout_mouse_context_menu(
        &self,
        editor_snapshot: &EditorSnapshot,
        visible_range: Range<DisplayRow>,
        content_origin: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let position = self.editor.update(cx, |editor, cx| {
            editor.mouse_context_menu.as_ref()?;
            let visible_start_point = editor.display_to_pixel_point(
                DisplayPoint::new(visible_range.start, 0),
                editor_snapshot,
                window,
                cx,
            )?;
            let visible_end_point =
                editor.display_to_pixel_point(DisplayPoint::new(visible_range.end, 0), editor_snapshot, window, cx)?;

            let mouse_context_menu = editor.mouse_context_menu.as_ref()?;
            let (source_display_point, position) = match mouse_context_menu.position {
                mouse_context_menu::MenuPosition::PinnedToScreen(point) => (None, point),
                mouse_context_menu::MenuPosition::PinnedToEditor { source, offset } => {
                    let source_display_point = source.to_display_point(editor_snapshot);
                    let source_point = editor.pixel_point(source, editor_snapshot, window, cx)?;
                    let position = content_origin + source_point + offset;
                    (Some(source_display_point), position)
                }
            };

            let source_included = source_display_point
                .is_none_or(|source_display_point| visible_range.to_inclusive().contains(&source_display_point.row()));
            let position_included = visible_start_point.y <= position.y && position.y <= visible_end_point.y;
            if !source_included && !position_included { None } else { Some(position) }
        })?;

        let mut element = self.editor.read_with(cx, |editor, _| {
            let mouse_context_menu = editor.mouse_context_menu.as_ref()?;
            let context_menu = mouse_context_menu.context_menu.clone();

            Some(
                deferred(
                    anchored()
                        .position(position)
                        .child(context_menu)
                        .anchor(gpui::Anchor::TopLeft)
                        .snap_to_window_with_margin(px(8.)),
                )
                .with_priority(1)
                .into_any(),
            )
        })?;

        element.prepaint_as_root(position, AvailableSpace::min_size(), window, cx);
        Some(element)
    }

    pub(super) fn paint_mouse_listeners(&self, layout: &EditorLayout, window: &mut Window) {
        if layout.mode.is_minimap() {
            return;
        }

        self.paint_scroll_wheel_listener(layout, window);

        window.on_mouse_event({
            let position_map = Rc::clone(&layout.position_map);
            let editor = self.editor.clone();
            let line_numbers = Arc::clone(&layout.line_numbers);

            move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    match event.button {
                        MouseButton::Left => editor.update(cx, |editor, cx| {
                            let pending_mouse_down =
                                Rc::clone(editor.pending_mouse_down.get_or_insert_with(Default::default));

                            *pending_mouse_down.borrow_mut() = Some(event.clone());

                            Self::mouse_left_down(editor, event, &position_map, line_numbers.as_ref(), window, cx);
                        }),
                        MouseButton::Right => editor.update(cx, |editor, cx| {
                            Self::mouse_right_down(editor, event, &position_map, window, cx);
                        }),
                        MouseButton::Middle => editor.update(cx, |editor, cx| {
                            Self::mouse_middle_down(editor, event, &position_map, window, cx);
                        }),
                        MouseButton::Navigate(_) => {}
                    }
                }
            }
        });

        window.on_mouse_event({
            let editor = self.editor.clone();

            move |_: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    editor.update(cx, |editor, cx| Self::mouse_up(editor, window, cx));
                }
            }
        });

        window.on_mouse_event({
            let editor = self.editor.clone();
            let position_map = Rc::clone(&layout.position_map);
            let mut captured_mouse_down = None;

            move |event: &MouseUpEvent, phase, window, cx| match phase {
                // Clear during capture so it happens even if another handler stops propagation.
                DispatchPhase::Capture => editor.update(cx, |editor, _cx| {
                    let pending_mouse_down = Rc::clone(editor.pending_mouse_down.get_or_insert_with(Default::default));

                    let mut pending_mouse_down = pending_mouse_down.borrow_mut();
                    if pending_mouse_down.is_some() && position_map.text_hitbox.is_hovered(window) {
                        captured_mouse_down = pending_mouse_down.take();
                        window.refresh();
                    }
                }),
                // Fire click handlers during the bubble phase.
                DispatchPhase::Bubble => editor.update(cx, |editor, cx| {
                    if let Some(mouse_down) = captured_mouse_down.take() {
                        let event = ClickEvent::Mouse(MouseClickEvent { down: mouse_down, up: event.clone() });
                        Self::click(editor, &event, &position_map, window, cx);
                    }
                }),
            }
        });

        window.on_mouse_event({
            let position_map = Rc::clone(&layout.position_map);
            let editor = self.editor.clone();

            move |event: &MousePressureEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    editor.update(cx, |editor, cx| {
                        Self::pressure_click(editor, event, &position_map, window, cx);
                    });
                }
            }
        });

        window.on_mouse_event({
            let position_map = Rc::clone(&layout.position_map);
            let editor = self.editor.clone();
            let split_side = self.split_side;

            move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    editor.update(cx, |editor, cx| {
                        if editor.hover_state.focused(window, cx) {
                            return;
                        }
                        if event.pressed_button == Some(MouseButton::Left)
                            || event.pressed_button == Some(MouseButton::Middle)
                        {
                            Self::mouse_dragged(editor, event, &position_map, window, cx);
                        }

                        Self::mouse_moved(editor, event, &position_map, split_side, window, cx);
                    });
                }
            }
        });
    }

    fn paint_scroll_wheel_listener(&self, layout: &EditorLayout, window: &mut Window) {
        window.on_mouse_event({
            let position_map = Rc::clone(&layout.position_map);
            let editor = self.editor.clone();
            let hitbox = layout.hitbox.clone();
            let mut delta = ScrollDelta::default();

            move |event: &ScrollWheelEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                    delta = delta.coalesce(event.delta);

                    let scroll_sensitivity = if event.modifiers.alt { FAST_SCROLL_SENSITIVITY } else { 1.0 };

                    editor.update(cx, |editor, cx| {
                        let line_height = position_map.line_height;
                        let glyph_width = position_map.em_layout_width;
                        let delta = match delta {
                            ScrollDelta::Pixels(mut pixels) => {
                                //Trackpad
                                editor.scroll_manager.filter_scroll_delta(&mut pixels, event.touch_phase);
                                pixels
                            }

                            ScrollDelta::Lines(lines) => {
                                //Not trackpad
                                point(lines.x * glyph_width, lines.y * line_height)
                            }
                        };

                        let current_scroll_position = position_map.snapshot.scroll_position();
                        let x = (current_scroll_position.x * ScrollPixelOffset::from(glyph_width)
                            - ScrollPixelOffset::from(delta.x * scroll_sensitivity))
                            / ScrollPixelOffset::from(glyph_width);
                        let y = (current_scroll_position.y * ScrollPixelOffset::from(line_height)
                            - ScrollPixelOffset::from(delta.y * scroll_sensitivity))
                            / ScrollPixelOffset::from(line_height);
                        let mut scroll_position = point(x, y).clamp(&point(0., 0.), &position_map.scroll_max);
                        let forbid_vertical_scroll = editor.scroll_manager.forbid_vertical_scroll();
                        if forbid_vertical_scroll {
                            scroll_position.y = current_scroll_position.y;
                        }

                        if scroll_position != current_scroll_position {
                            editor.scroll(scroll_position, window, cx);
                            cx.stop_propagation();
                        }
                    });
                }
            }
        });
    }

    fn mouse_left_down(
        editor: &mut Editor,
        event: &MouseDownEvent,
        position_map: &PositionMap,
        line_numbers: &FxHashMap<MultiBufferRow, LineNumberLayout>,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) {
        if window.default_prevented() {
            return;
        }

        let text_hitbox = &position_map.text_hitbox;
        let gutter_hitbox = &position_map.gutter_hitbox;
        let point_for_position = position_map.point_for_position(event.position);
        let mut click_count = event.click_count;
        let modifiers = event.modifiers;

        if let Some(hovered_hunk) = position_map.display_hunks.iter().find_map(|(hunk, hunk_hitbox)| match hunk {
            DisplayDiffHunk::Folded { .. } => None,
            DisplayDiffHunk::Unfolded { multi_buffer_range, .. } => {
                hunk_hitbox.as_ref().is_some_and(|hitbox| hitbox.is_hovered(window)).then(|| multi_buffer_range.clone())
            }
        }) {
            editor.toggle_single_diff_hunk(hovered_hunk, cx);
            cx.notify();
            return;
        } else if gutter_hitbox.is_hovered(window) {
            click_count = 3; // Simulate triple-click when clicking the gutter to select lines
        } else if !text_hitbox.is_hovered(window) {
            return;
        }

        let hint_glyph = text_hitbox
            .is_hovered(window)
            .then(|| position_map.inlay_hint_glyph_for_position(event.position))
            .flatten();
        if !event.modifiers.modified()
            && editor
                .hovered_inlay_hint_command()
                .is_some_and(|command| command.contains_glyph(&position_map.snapshot, hint_glyph))
        {
            cx.stop_propagation();
            return;
        }

        let is_singleton = editor.buffer().read(cx).is_singleton();
        if click_count == 2
            && !modifiers.modified()
            && let Some((hint, offset_in_hint)) =
                hint_glyph.and_then(|glyph| position_map.snapshot.inlay_hint_at(glyph))
            && let Some(buffer_id) = hint.position.raw_text_anchor().map(|anchor| anchor.buffer_id)
        {
            let resolved = editor.is_inlay_hint_resolved(buffer_id, hint.id, cx);
            let accepting = editor.apply_inlay_hint_text_edits(
                std::iter::once(HintTarget { buffer_id, hint_id: hint.id, position: hint.position }),
                Some(offset_in_hint),
                window,
                cx,
            );
            if accepting && resolved {
                cx.stop_propagation();
                return;
            }
        }

        if !is_singleton {
            let display_row =
                (ScrollPixelOffset::from((event.position - gutter_hitbox.bounds.origin).y / position_map.line_height)
                    + position_map.scroll_position.y) as u32;
            let multi_buffer_row = position_map
                .snapshot
                .display_point_to_point(DisplayPoint::new(DisplayRow(display_row), 0), Bias::Right)
                .row;
            if line_numbers.get(&MultiBufferRow(multi_buffer_row)).is_some_and(|line_layout| {
                line_layout
                    .segments
                    .iter()
                    .any(|segment| segment.hitbox.as_ref().is_some_and(|hitbox| hitbox.contains(&event.position)))
            }) {
                let line_offset_from_top = display_row - position_map.scroll_position.y as u32;

                editor.open_excerpts_common(
                    &JumpData::MultiBufferRow { row: MultiBufferRow(multi_buffer_row), line_offset_from_top },
                    modifiers.alt,
                    window,
                    cx,
                );
                cx.stop_propagation();
                return;
            }
        }

        let position = point_for_position.nearest_valid;
        if let Some(mode) = Editor::columnar_selection_mode(modifiers) {
            editor.select(
                SelectPhase::BeginColumnar {
                    position,
                    reset: match mode {
                        ColumnarMode::FromMouse => true,
                        ColumnarMode::FromSelection => false,
                    },
                    mode,
                    goal_column: point_for_position.exact_unclipped.column(),
                },
                window,
                cx,
            );
        } else if modifiers.shift && !modifiers.control && !modifiers.alt && !modifiers.secondary() {
            editor.select(SelectPhase::Extend { position, click_count }, window, cx);
        } else {
            editor.select(SelectPhase::Begin { position, add: modifiers.alt, click_count }, window, cx);
        }
        cx.stop_propagation();
    }

    fn mouse_right_down(
        editor: &mut Editor,
        event: &MouseDownEvent,
        position_map: &PositionMap,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) {
        if position_map.gutter_hitbox.is_hovered(window) {
            let gutter_right_padding = editor.gutter_dimensions.right_padding;
            let hitbox = &position_map.gutter_hitbox;

            if event.position.x <= hitbox.bounds.right() - gutter_right_padding && editor.project.is_some() {
                let point_for_position = position_map.point_for_position(event.position);
                editor.set_gutter_context_menu(
                    point_for_position.nearest_valid.row(),
                    None,
                    event.position,
                    window,
                    cx,
                );
            }
            return;
        }

        if !position_map.text_hitbox.is_hovered(window) {
            return;
        }

        let point_for_position = position_map.point_for_position(event.position);
        mouse_context_menu::deploy_context_menu(
            editor,
            Some(event.position),
            point_for_position.nearest_valid,
            window,
            cx,
        );
        cx.stop_propagation();
    }

    fn mouse_middle_down(
        editor: &mut Editor,
        event: &MouseDownEvent,
        position_map: &PositionMap,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) {
        if !position_map.text_hitbox.is_hovered(window) || window.default_prevented() {
            return;
        }

        let point_for_position = position_map.point_for_position(event.position);
        let position = point_for_position.nearest_valid;

        editor.select(
            SelectPhase::BeginColumnar {
                position,
                reset: true,
                mode: ColumnarMode::FromMouse,
                goal_column: point_for_position.exact_unclipped.column(),
            },
            window,
            cx,
        );
    }

    fn mouse_up(editor: &mut Editor, window: &mut Window, cx: &mut Context<Editor>) {
        let end_selection = editor.has_pending_selection();
        let pending_nonempty_selections = editor.has_pending_nonempty_selection();

        if end_selection {
            editor.select(SelectPhase::End, window, cx);
        }

        if end_selection && pending_nonempty_selections {
            cx.stop_propagation();
        }
    }

    fn click(
        editor: &mut Editor,
        event: &ClickEvent,
        position_map: &PositionMap,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) {
        let text_hitbox = &position_map.text_hitbox;
        let pending_nonempty_selections = editor.has_pending_nonempty_selection();

        let hovered_link_modifier = event.modifiers().secondary();
        let mouse_down_hovered_link_modifier =
            if let ClickEvent::Mouse(mouse_event) = event { mouse_event.down.modifiers.secondary() } else { true };

        if let Some(mouse_position) = event.mouse_position()
            && !pending_nonempty_selections
            && text_hitbox.is_hovered(window)
        {
            let point = position_map.point_for_position(mouse_position);
            if let ClickEvent::Mouse(mouse_event) = event
                && mouse_event.up.click_count == 1
                && !mouse_event.down.modifiers.modified()
                && !mouse_event.up.modifiers.modified()
                && editor.activate_hovered_inlay_hint_command(
                    &position_map.snapshot,
                    position_map.inlay_hint_glyph_for_position(mouse_event.down.position),
                    position_map.inlay_hint_glyph_for_position(mouse_position),
                    cx,
                )
            {
                cx.stop_propagation();
                return;
            }

            if hovered_link_modifier && mouse_down_hovered_link_modifier {
                editor.handle_click_hovered_link(point, event.modifiers(), window, cx);
                cx.stop_propagation();
            }
        }
    }

    fn pressure_click(
        editor: &mut Editor,
        event: &MousePressureEvent,
        position_map: &PositionMap,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) {
        let text_hitbox = &position_map.text_hitbox;
        let force_click_possible =
            matches!(editor.prev_pressure_stage, Some(PressureStage::Normal)) && event.stage == PressureStage::Force;

        editor.prev_pressure_stage = Some(event.stage);

        if force_click_possible && text_hitbox.is_hovered(window) {
            let point = position_map.point_for_position(event.position);
            editor.handle_click_hovered_link(point, event.modifiers, window, cx);
            cx.stop_propagation();
        }
    }

    fn mouse_dragged(
        editor: &mut Editor,
        event: &MouseMoveEvent,
        position_map: &PositionMap,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) {
        if editor.has_autoscroll_request() || !editor.has_pending_selection() {
            return;
        }

        let point_for_position = position_map.point_for_position(event.position);
        let text_hitbox = &position_map.text_hitbox;

        let scroll_delta = {
            let text_bounds = text_hitbox.bounds;
            let mut scroll_delta = gpui::Point::<f32>::default();
            let vertical_margin = position_map.line_height.min(text_bounds.size.height / 3.0);
            let top = text_bounds.origin.y + vertical_margin;
            let bottom = text_bounds.bottom_left().y - vertical_margin;
            if event.position.y < top {
                scroll_delta.y = -scale_vertical_mouse_autoscroll_delta(top - event.position.y);
            }
            if event.position.y > bottom {
                scroll_delta.y = scale_vertical_mouse_autoscroll_delta(event.position.y - bottom);
            }

            // We need horizontal width of text
            let style = editor.style.clone().unwrap_or_default();
            let font_id = window.text_system().resolve_font(&style.text.font());
            let font_size = style.text.font_size.to_pixels(window.rem_size());
            let em_width = window.text_system().em_width(font_id, font_size);

            let scroll_space: Pixels = HORIZONTAL_SCROLL_MARGIN * em_width;

            let left = text_bounds.origin.x + scroll_space;
            let right = text_bounds.top_right().x - scroll_space;

            if event.position.x < left {
                scroll_delta.x = -scale_horizontal_mouse_autoscroll_delta(left - event.position.x);
            }
            if event.position.x > right {
                scroll_delta.x = scale_horizontal_mouse_autoscroll_delta(event.position.x - right);
            }
            scroll_delta
        };

        editor.select(
            SelectPhase::Update {
                position: point_for_position.nearest_valid,
                goal_column: point_for_position.exact_unclipped.column(),
                scroll_delta,
            },
            window,
            cx,
        );
    }
}

fn scale_vertical_mouse_autoscroll_delta(delta: Pixels) -> f32 {
    (delta.pow(1.2) / 100.0).min(px(3.0)).into()
}

fn scale_horizontal_mouse_autoscroll_delta(delta: Pixels) -> f32 {
    (delta.pow(1.2) / 300.0).into()
}
