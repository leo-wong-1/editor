use std::cmp;

use gpui::AbsoluteLength;
use gpui::AnyElement;
use gpui::App;
use gpui::AppContext as _;
use gpui::AvailableSpace;
use gpui::Bounds;
use gpui::ContentMask;
use gpui::Context;
use gpui::DefiniteLength;
use gpui::DragMoveEvent;
use gpui::Element;
use gpui::Entity;
use gpui::GlobalElementId;
use gpui::Hsla;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::LayoutId;
use gpui::Length;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::RenderOnce;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::TextStyleRefinement;
use gpui::Window;
use gpui::div;
use gpui::point;
use gpui::px;
use gpui::size;
use multi_buffer::Anchor;
use multi_buffer::ExcerptBoundaryInfo;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use smallvec::smallvec;
use text::BufferId;
use ui::h_flex;

use crate::DisplayRow;
use crate::Editor;
use crate::EditorSnapshot;
use crate::EditorStyle;
use crate::FILE_HEADER_HEIGHT;
use crate::MULTI_BUFFER_EXCERPT_HEADER_HEIGHT;
use crate::RowExt as _;
use crate::StickyHeaderExcerpt;
use crate::display_map::Block;
use crate::element::EditorElement;
use crate::element::SplitSide;
use crate::element::header_jump_data;
use crate::element::render_buffer_header;
use crate::element::sticky_header_neighbours;
use crate::element::sticky_header_top;
use crate::scroll::ScrollOffset;
use crate::split::SplittableEditor;

const RESIZE_HANDLE_WIDTH: f32 = 8.0;

#[derive(Debug, Clone)]
struct DraggedSplitHandle;

pub(crate) struct SplitEditorState {
    visible_left_ratio: f32,
}

impl SplitEditorState {
    pub(crate) const fn new(_cx: &mut App) -> Self {
        Self { visible_left_ratio: 0.5 }
    }

    const fn left_ratio(&self) -> f32 {
        self.visible_left_ratio
    }

    fn right_ratio(&self) -> f32 {
        1.0 - self.visible_left_ratio
    }

    fn on_drag_move(
        &mut self,
        drag_event: &DragMoveEvent<DraggedSplitHandle>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        let drag_position = drag_event.event.position;
        let bounds = drag_event.bounds;
        let bounds_width = bounds.right() - bounds.left();

        let min_ratio = 0.1;
        let max_ratio = 0.9;

        let new_ratio = (drag_position.x - bounds.left()) / bounds_width;
        self.visible_left_ratio = new_ratio.clamp(min_ratio, max_ratio);
    }

    const fn on_double_click(&mut self) {
        self.visible_left_ratio = 0.5;
    }
}

#[derive(IntoElement)]
pub(crate) struct SplitEditorView {
    splittable_editor: Entity<SplittableEditor>,
    style: EditorStyle,
    split_state: Entity<SplitEditorState>,
}

impl SplitEditorView {
    pub(crate) const fn new(
        splittable_editor: Entity<SplittableEditor>,
        style: EditorStyle,
        split_state: Entity<SplitEditorState>,
    ) -> Self {
        Self { splittable_editor, style, split_state }
    }
}

fn render_resize_handle(
    state: &Entity<SplitEditorState>,
    separator_color: Hsla,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let state_for_click = state.clone();

    div()
        .id("split-resize-container")
        .relative()
        .h_full()
        .flex_shrink_0()
        .w(px(1.))
        .bg(separator_color)
        .child(
            div()
                .id("split-resize-handle")
                .absolute()
                .left(px(-RESIZE_HANDLE_WIDTH / 2.0))
                .w(px(RESIZE_HANDLE_WIDTH))
                .h_full()
                .cursor_col_resize()
                .block_mouse_except_scroll()
                .on_click(move |event, _, cx| {
                    if event.click_count() >= 2 {
                        state_for_click.update(cx, |state, _| {
                            state.on_double_click();
                        });
                    }
                    cx.stop_propagation();
                })
                .on_drag(DraggedSplitHandle, |_, _, _, cx| cx.new(|_| gpui::Empty)),
        )
        .into_any_element()
}

impl RenderOnce for SplitEditorView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let splittable_editor = self.splittable_editor.read(cx);

        assert!(
            splittable_editor.lhs_editor().is_some(),
            "`SplitEditorView` requires `SplittableEditor` to be in split mode"
        );

        let lhs_editor = splittable_editor.lhs_editor().expect("asserted split mode").clone();
        let rhs_editor = splittable_editor.rhs_editor().clone();

        let mut lhs = EditorElement::new(&lhs_editor, self.style.clone());
        let mut rhs = EditorElement::new(&rhs_editor, self.style.clone());

        lhs.set_split_side(SplitSide::Left);
        rhs.set_split_side(SplitSide::Right);

        let left_ratio = self.split_state.read(cx).left_ratio();
        let right_ratio = self.split_state.read(cx).right_ratio();

        let separator_color = theme::theme().colors().border_variant;

        let resize_handle = render_resize_handle(&self.split_state, separator_color, window, cx);

        let state_for_drag = self.split_state.downgrade();

        let buffer_headers = SplitBufferHeadersElement::new(lhs_editor.clone(), rhs_editor.clone(), self.style.clone());

        let lhs_editor_for_order = lhs_editor;
        let rhs_editor_for_order = rhs_editor;

        div()
            .id("split-editor-view-container")
            .size_full()
            .relative()
            .child(
                h_flex()
                    .with_dynamic_prepaint_order(move |_window, cx| {
                        let lhs_needs = lhs_editor_for_order.read(cx).has_autoscroll_request();
                        let rhs_needs = rhs_editor_for_order.read(cx).has_autoscroll_request();
                        if (lhs_needs, rhs_needs) == (false, true) { smallvec![2, 1, 0] } else { smallvec![0, 1, 2] }
                    })
                    .id("split-editor-view")
                    .size_full()
                    .on_drag_move::<DraggedSplitHandle>(move |event, window, cx| {
                        state_for_drag
                            .update(cx, |state, cx| {
                                state.on_drag_move(event, window, cx);
                            })
                            .ok();
                    })
                    // Registering a drop target ends the drag here; the ratio was already applied while dragging.
                    .on_drop::<DraggedSplitHandle>(|_, _, _| {})
                    .child(
                        div()
                            .id("split-editor-left")
                            .flex_shrink_1()
                            .min_w_0()
                            .h_full()
                            .flex_basis(DefiniteLength::Fraction(left_ratio))
                            .overflow_hidden()
                            .child(lhs),
                    )
                    .child(resize_handle)
                    .child(
                        div()
                            .id("split-editor-right")
                            .flex_shrink_1()
                            .min_w_0()
                            .h_full()
                            .flex_basis(DefiniteLength::Fraction(right_ratio))
                            .overflow_hidden()
                            .child(rhs),
                    ),
            )
            .child(buffer_headers)
    }
}

struct SplitBufferHeadersElement {
    lhs_editor: Entity<Editor>,
    rhs_editor: Entity<Editor>,
    style: EditorStyle,
}

impl SplitBufferHeadersElement {
    const fn new(lhs_editor: Entity<Editor>, rhs_editor: Entity<Editor>, style: EditorStyle) -> Self {
        Self { lhs_editor, rhs_editor, style }
    }

    fn rem_size(&self) -> Pixels {
        match self.style.text.font_size {
            AbsoluteLength::Pixels(pixels) => {
                let rem_size_scale = {
                    let default_font_size_scale = 14. / ui::BASE_REM_SIZE_IN_PX;
                    let default_font_size_delta = 1. - default_font_size_scale;
                    1. + default_font_size_delta
                };

                pixels * rem_size_scale
            }
            AbsoluteLength::Rems(rems) => rems.to_pixels(ui::BASE_REM_SIZE_IN_PX.into()),
        }
    }

    fn prepaint_inner(
        &self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> SplitBufferHeadersPrepaintState {
        let line_height = window.line_height();

        let snapshot = self.rhs_editor.update(cx, |editor, cx| editor.snapshot(cx));
        let scroll_position = snapshot.scroll_position();

        // Compute right margin to avoid overlapping the scrollbar
        let content_bounds = self.content_bounds(bounds, cx);
        let available_width =
            (content_bounds.size.width - self.rhs_editor.read(cx).last_right_margin()).max(Pixels::ZERO);

        let visible_height_in_lines = content_bounds.size.height / line_height;
        let max_row = snapshot.max_point().row();
        let start_row = cmp::min(DisplayRow(scroll_position.y.floor() as u32), max_row);
        let end_row =
            cmp::min((scroll_position.y + visible_height_in_lines as f64).ceil() as u32, max_row.next_row().0);
        let end_row = DisplayRow(end_row);

        let (selected_buffer_ids, latest_selection_anchors) = self.compute_selection_info(&snapshot, cx);

        let sticky_header = if snapshot.buffer_snapshot().show_headers() {
            snapshot.sticky_header_excerpt(scroll_position.y).map(|sticky_excerpt| {
                self.build_sticky_header(
                    sticky_excerpt,
                    &snapshot,
                    scroll_position,
                    content_bounds,
                    available_width,
                    line_height,
                    &selected_buffer_ids,
                    &latest_selection_anchors,
                    start_row,
                    end_row,
                    window,
                    cx,
                )
            })
        } else {
            None
        };

        let sticky_header_excerpt_id = snapshot.sticky_header_excerpt(scroll_position.y).map(|e| e.excerpt);

        let non_sticky_headers = self.build_non_sticky_headers(
            &snapshot,
            scroll_position,
            content_bounds,
            available_width,
            line_height,
            start_row,
            end_row,
            &selected_buffer_ids,
            &latest_selection_anchors,
            sticky_header_excerpt_id,
            window,
            cx,
        );

        SplitBufferHeadersPrepaintState { content_bounds, sticky_header, non_sticky_headers }
    }

    fn content_bounds(&self, bounds: Bounds<Pixels>, cx: &App) -> Bounds<Pixels> {
        // Left hand side and right hand side horizontal scrollbars are
        // independent, so we clip the bottom if either is visible.
        let horizontal_scrollbar_height = if self.lhs_editor.read(cx).last_horizontal_scrollbar_visible()
            || self.rhs_editor.read(cx).last_horizontal_scrollbar_visible()
        {
            self.style.scrollbar_width
        } else {
            Pixels::ZERO
        };

        Bounds::new(
            bounds.origin,
            size(bounds.size.width, (bounds.size.height - horizontal_scrollbar_height).max(Pixels::ZERO)),
        )
    }

    fn compute_selection_info(
        &self,
        snapshot: &EditorSnapshot,
        cx: &App,
    ) -> (FxHashSet<BufferId>, FxHashMap<BufferId, Anchor>) {
        let editor = self.rhs_editor.read(cx);
        let all_selections = editor.selections.all::<crate::Point>(&snapshot.display_snapshot);
        let all_anchor_selections = editor.selections.all_anchors(&snapshot.display_snapshot);

        let mut selected_buffer_ids = FxHashSet::default();
        for selection in &all_selections {
            for buffer_id in snapshot.buffer_snapshot().buffer_ids_for_range(selection.range()) {
                selected_buffer_ids.insert(buffer_id);
            }
        }

        let mut anchors_by_buffer: FxHashMap<BufferId, (usize, Anchor)> = FxHashMap::default();
        for selection in all_anchor_selections.iter() {
            let head = selection.head();
            if let Some((text_anchor, _)) = snapshot.buffer_snapshot().anchor_to_buffer_anchor(head) {
                anchors_by_buffer
                    .entry(text_anchor.buffer_id)
                    .and_modify(|(latest_id, latest_anchor)| {
                        if selection.id > *latest_id {
                            *latest_id = selection.id;
                            *latest_anchor = head;
                        }
                    })
                    .or_insert((selection.id, head));
            }
        }
        let latest_selection_anchors =
            anchors_by_buffer.into_iter().map(|(buffer_id, (_, anchor))| (buffer_id, anchor)).collect();

        (selected_buffer_ids, latest_selection_anchors)
    }

    fn build_sticky_header(
        &self,
        StickyHeaderExcerpt { excerpt }: StickyHeaderExcerpt<'_>,
        snapshot: &EditorSnapshot,
        scroll_position: gpui::Point<ScrollOffset>,
        bounds: Bounds<Pixels>,
        available_width: Pixels,
        line_height: Pixels,
        selected_buffer_ids: &FxHashSet<BufferId>,
        latest_selection_anchors: &FxHashMap<BufferId, Anchor>,
        start_row: DisplayRow,
        end_row: DisplayRow,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let jump_data = header_jump_data(
            snapshot,
            DisplayRow(scroll_position.y as u32),
            FILE_HEADER_HEIGHT + MULTI_BUFFER_EXCERPT_HEADER_HEIGHT,
            excerpt,
            latest_selection_anchors,
        );

        let selected = selected_buffer_ids.contains(&excerpt.buffer_id());

        let mut header = div()
            .id("sticky-buffer-header")
            .w(available_width)
            .child(render_buffer_header(&self.rhs_editor, excerpt, false, selected, 1, jump_data, window, cx))
            .into_any_element();

        let (own_line, next_header_row) = sticky_header_neighbours(
            snapshot
                .blocks_in_range(start_row..end_row)
                .filter(|(_, block)| block.is_buffer_header())
                .map(|(row, block)| (row.0, row.0 + block.height().saturating_sub(1))),
            scroll_position.y,
        );
        let mut origin = bounds.origin;
        origin.y += sticky_header_top(scroll_position.y, line_height, own_line, next_header_row);

        let available_size = size(AvailableSpace::Definite(available_width), AvailableSpace::MinContent);

        Self::prepaint_header(&mut header, origin, available_size, bounds, window, cx);

        header
    }

    fn build_non_sticky_headers(
        &self,
        snapshot: &EditorSnapshot,
        scroll_position: gpui::Point<ScrollOffset>,
        bounds: Bounds<Pixels>,
        available_width: Pixels,
        line_height: Pixels,
        start_row: DisplayRow,
        end_row: DisplayRow,
        selected_buffer_ids: &FxHashSet<BufferId>,
        latest_selection_anchors: &FxHashMap<BufferId, Anchor>,
        sticky_header: Option<&ExcerptBoundaryInfo>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<BufferHeaderLayout> {
        let mut headers = Vec::new();

        for (block_row, block) in snapshot.blocks_in_range(start_row..end_row) {
            let (excerpt, is_folded) = match block {
                Block::BufferHeader { excerpt, .. } => {
                    if sticky_header == Some(excerpt) {
                        continue;
                    }
                    (excerpt, false)
                }
                Block::FoldedBuffer { first_excerpt, .. } => (first_excerpt, true),
                // ExcerptBoundary is just a separator line, not a buffer header
                Block::ExcerptBoundary { .. } | Block::Custom(_) | Block::Spacer { .. } => continue,
            };

            let selected = selected_buffer_ids.contains(&excerpt.buffer_id());
            let jump_data = header_jump_data(snapshot, block_row, block.height(), excerpt, latest_selection_anchors);

            let mut header = render_buffer_header(
                &self.rhs_editor,
                excerpt,
                is_folded,
                selected,
                block.height(),
                jump_data,
                window,
                cx,
            )
            .into_any_element();

            let y_offset = (block_row.0 as f64 - scroll_position.y) * f64::from(line_height);
            let origin = point(bounds.origin.x, bounds.origin.y + Pixels::from(y_offset));

            let available_size = size(AvailableSpace::Definite(available_width), AvailableSpace::MinContent);

            Self::prepaint_header(&mut header, origin, available_size, bounds, window, cx);

            headers.push(BufferHeaderLayout { element: header });
        }

        headers
    }

    fn prepaint_header(
        header: &mut AnyElement,
        origin: gpui::Point<Pixels>,
        available_size: gpui::Size<AvailableSpace>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            header.prepaint_as_root(origin, available_size, window, cx);
        });
    }
}

struct BufferHeaderLayout {
    element: AnyElement,
}

struct SplitBufferHeadersPrepaintState {
    content_bounds: Bounds<Pixels>,
    sticky_header: Option<AnyElement>,
    non_sticky_headers: Vec<BufferHeaderLayout>,
}

impl IntoElement for SplitBufferHeadersElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for SplitBufferHeadersElement {
    type RequestLayoutState = ();
    type PrepaintState = SplitBufferHeadersPrepaintState;

    fn id(&self) -> Option<gpui::ElementId> {
        Some("split-buffer-headers".into())
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = gpui::Style { position: gpui::Position::Absolute, ..Default::default() };
        style.inset.top = DefiniteLength::Fraction(0.0).into();
        style.inset.left = DefiniteLength::Fraction(0.0).into();
        style.size.width = Length::Definite(DefiniteLength::Fraction(1.0));
        style.size.height = Length::Definite(DefiniteLength::Fraction(1.0));
        let layout_id = window.request_layout(style, [], _cx);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return SplitBufferHeadersPrepaintState {
                content_bounds: bounds,
                sticky_header: None,
                non_sticky_headers: Vec::new(),
            };
        }

        let rem_size = self.rem_size();
        let text_style = TextStyleRefinement {
            font_size: Some(self.style.text.font_size),
            line_height: Some(self.style.text.line_height),
            ..Default::default()
        };

        window.with_rem_size(Some(rem_size), |window| {
            window.with_text_style(Some(text_style), |window| Self::prepaint_inner(self, bounds, window, cx))
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let rem_size = self.rem_size();
        let text_style = TextStyleRefinement {
            font_size: Some(self.style.text.font_size),
            line_height: Some(self.style.text.line_height),
            ..Default::default()
        };

        window.with_rem_size(Some(rem_size), |window| {
            window.with_text_style(Some(text_style), |window| {
                window.with_content_mask(Some(ContentMask { bounds: prepaint.content_bounds }), |window| {
                    for header_layout in &mut prepaint.non_sticky_headers {
                        header_layout.element.paint(window, cx);
                    }

                    if let Some(mut sticky_header) = prepaint.sticky_header.take() {
                        sticky_header.paint(window, cx);
                    }
                });
            });
        });
    }
}
