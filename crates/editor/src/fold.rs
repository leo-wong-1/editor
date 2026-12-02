use std::any::TypeId;

use gpui::IntoElement as _;
use multi_buffer::MultiBufferOffset;
use multi_buffer::ToOffset;
use ui::Toggleable as _;
use ui::font;

use super::AnyElement;
use super::App;
use super::AppContext as _;
use super::Arc;
use super::Autoscroll;
use super::BufferId;
use super::ChunkRendererId;
use super::Context;
use super::Crease;
use super::Disclosure;
use super::DisplayMap;
use super::DisplayPoint;
use super::Editor;
use super::EditorEvent;
use super::EditorSnapshot;
use super::Element as _;
use super::Entity;
use super::FoldPlaceholder;
use super::FoldRecursive;
use super::FoldSelectedRanges;
use super::FxHashSet;
use super::GutterDimensions;
use super::ItemBufferKind;
use super::MultiBufferRow;
use super::OffsetRangeExt as _;
use super::ParentElement as _;
use super::Pixels;
use super::Point;
use super::Range;
use super::RangeExt;
use super::SelectionExt as _;
use super::Styled as _;
use super::ToDisplayPoint as _;
use super::UnfoldLines;
use super::UnfoldRecursive;
use super::Window;
use super::WorkspaceItem as _;
use super::actions;
use super::div;

impl GutterDimensions {
    /// The width of the space reserved for the fold indicators,
    /// use alongside 'justify_end' and `gutter_width` to
    /// right align content with the line numbers.
    pub(crate) fn fold_area_width(&self) -> Pixels {
        self.margin + self.right_padding
    }
}

impl EditorSnapshot {
    pub(crate) fn render_crease_toggle(
        &self,
        buffer_row: MultiBufferRow,
        row_contains_cursor: bool,
        editor: Entity<Editor>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let folded = self.is_line_folded(buffer_row);
        let crease = self.crease_snapshot.query_row(buffer_row, self.buffer_snapshot());

        if let Some(Crease { render_toggle: Some(render_toggle), .. }) = crease {
            let toggle_callback = Arc::new(move |folded, window: &mut Window, cx: &mut App| {
                if folded {
                    editor.update(cx, |editor, cx| editor.fold_at(buffer_row, window, cx));
                } else {
                    editor.update(cx, |editor, cx| editor.unfold_at(buffer_row, window, cx));
                }
            });
            return Some((render_toggle)(buffer_row, folded, toggle_callback, window, cx));
        }

        // Checked before `starts_indent`, which scans the following lines.
        if !shows_default_crease_toggle(folded, row_contains_cursor || self.gutter_hovered, || {
            crease.is_some() || (!self.use_lsp_folding_ranges && self.starts_indent(buffer_row))
        }) {
            return None;
        }

        Some(
            Disclosure::new(("gutter_crease", buffer_row.0), !folded)
                .toggle_state(folded)
                .on_click(window.listener_for(&editor, move |this, _e, window, cx| {
                    if folded {
                        this.unfold_at(buffer_row, window, cx);
                    } else {
                        this.fold_at(buffer_row, window, cx);
                    }
                }))
                .into_any_element(),
        )
    }

    pub(crate) fn render_crease_trailer(
        &self,
        buffer_row: MultiBufferRow,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let render_trailer =
            self.crease_snapshot.query_row(buffer_row, self.buffer_snapshot())?.render_trailer.as_ref()?;
        Some(render_trailer(buffer_row, self.is_line_folded(buffer_row), window, cx))
    }
}

/// Whether a row gets the default fold toggle: always when folded, otherwise
/// only a foldable row that is active or in a hovered gutter. `is_foldable`
/// runs only when the answer depends on it.
fn shows_default_crease_toggle(folded: bool, active_or_hovered: bool, is_foldable: impl FnOnce() -> bool) -> bool {
    folded || (active_or_hovered && is_foldable())
}

impl Editor {
    pub(crate) fn toggle_fold(&mut self, _: &actions::ToggleFold, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer_kind(cx) == ItemBufferKind::Singleton {
            let display_map = self.display_snapshot(cx);
            let selection = self.selections.newest::<Point>(&display_map);

            let range = if selection.is_empty() {
                let point = selection.head().to_display_point(&display_map);
                let start = DisplayPoint::new(point.row(), 0).to_point(&display_map);
                let end = DisplayPoint::new(point.row(), display_map.line_len(point.row())).to_point(&display_map);
                start..end
            } else {
                selection.range()
            };
            if display_map.folds_in_range(range).next().is_some() {
                self.unfold_lines(&UnfoldLines, window, cx);
            } else {
                self.fold(&actions::Fold, window, cx);
            }
        } else {
            let multi_buffer_snapshot = self.buffer.read(cx).snapshot(cx);
            let buffer_ids: FxHashSet<_> = self
                .selections
                .disjoint_anchor_ranges()
                .flat_map(|range| multi_buffer_snapshot.buffer_ids_for_range(range))
                .collect();

            let should_unfold = buffer_ids.iter().any(|buffer_id| self.is_buffer_folded(*buffer_id, cx));

            for buffer_id in buffer_ids {
                if should_unfold {
                    self.unfold_buffer(buffer_id, cx);
                } else {
                    self.fold_buffer(buffer_id, cx);
                }
            }
        }
    }

    pub(crate) fn toggle_fold_recursive(
        &mut self,
        _: &actions::ToggleFoldRecursive,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let display_map = self.display_snapshot(cx);
        let selection = self.selections.newest::<Point>(&display_map);
        let range = if selection.is_empty() {
            let point = selection.head().to_display_point(&display_map);
            let start = DisplayPoint::new(point.row(), 0).to_point(&display_map);
            let end = DisplayPoint::new(point.row(), display_map.line_len(point.row())).to_point(&display_map);
            start..end
        } else {
            selection.range()
        };
        if display_map.folds_in_range(range).next().is_some() {
            self.unfold_recursive(&UnfoldRecursive, window, cx);
        } else {
            self.fold_recursive(&FoldRecursive, window, cx);
        }
    }

    pub(crate) fn fold(&mut self, _: &actions::Fold, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer_kind(cx) == ItemBufferKind::Singleton {
            let mut to_fold = Vec::new();
            let display_map = self.display_snapshot(cx);
            let selections = self.selections.all_adjusted(&display_map);

            for selection in selections {
                let range = selection.range().sorted();
                let buffer_start_row = range.start.row;

                if range.start.row != range.end.row {
                    let mut found = false;
                    let mut row = range.start.row;
                    while row <= range.end.row {
                        if let Some(crease) = display_map.crease_for_buffer_row(MultiBufferRow(row)) {
                            found = true;
                            row = crease.range().end.row + 1;
                            to_fold.push(crease);
                        } else {
                            row += 1;
                        }
                    }
                    if found {
                        continue;
                    }
                }

                for row in (0..=range.start.row).rev() {
                    if let Some(crease) = display_map.crease_for_buffer_row(MultiBufferRow(row))
                        && crease.range().end.row >= buffer_start_row
                    {
                        to_fold.push(crease);
                        if row <= range.start.row {
                            break;
                        }
                    }
                }
            }

            self.fold_creases(to_fold, true, window, cx);
        } else {
            let multi_buffer_snapshot = self.buffer.read(cx).snapshot(cx);
            let buffer_ids = self
                .selections
                .disjoint_anchor_ranges()
                .flat_map(|range| multi_buffer_snapshot.buffer_ids_for_range(range))
                .collect::<FxHashSet<_>>();
            for buffer_id in buffer_ids {
                self.fold_buffer(buffer_id, cx);
            }
        }
    }

    pub(crate) fn toggle_fold_all(&mut self, _: &actions::ToggleFoldAll, window: &mut Window, cx: &mut Context<Self>) {
        let has_folds = if self.buffer.read(cx).is_singleton() {
            let display_map = self.display_snapshot(cx);

            display_map.folds_in_range(MultiBufferOffset(0)..display_map.buffer_snapshot().len()).next().is_some()
        } else {
            self.are_all_buffers_folded(cx)
        };

        if has_folds {
            self.unfold_all(&actions::UnfoldAll, window, cx);
        } else {
            self.fold_all(&actions::FoldAll, window, cx);
        }
    }

    pub fn fold_all(&mut self, _: &actions::FoldAll, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.read(cx).is_singleton() {
            let mut fold_ranges = Vec::new();
            let snapshot = self.display_snapshot(cx);

            for row in 0..snapshot.buffer_snapshot().max_row().0 {
                if let Some(foldable_range) = snapshot.crease_for_buffer_row(MultiBufferRow(row)) {
                    fold_ranges.push(foldable_range);
                }
            }

            self.fold_creases(fold_ranges, true, window, cx);
        } else {
            self.toggle_fold_multiple_buffers = cx.spawn_in(window, async move |editor, cx| {
                editor
                    .update_in(cx, |editor, _, cx| {
                        let snapshot = editor.buffer.read(cx).snapshot(cx);
                        for buffer_id in snapshot.all_buffer_ids() {
                            editor.fold_buffer(buffer_id, cx);
                        }
                    })
                    .ok();
            });
        }
    }

    pub(crate) fn fold_recursive(&mut self, _: &FoldRecursive, window: &mut Window, cx: &mut Context<Self>) {
        let mut to_fold = Vec::new();
        let display_map = self.display_snapshot(cx);
        let selections = self.selections.all_adjusted(&display_map);

        for selection in selections {
            let range = selection.range().sorted();
            let buffer_start_row = range.start.row;

            if range.start.row != range.end.row {
                let mut found = false;
                for row in range.start.row..=range.end.row {
                    if let Some(crease) = display_map.crease_for_buffer_row(MultiBufferRow(row)) {
                        found = true;
                        to_fold.push(crease);
                    }
                }
                if found {
                    continue;
                }
            }

            for row in (0..=range.start.row).rev() {
                if let Some(crease) = display_map.crease_for_buffer_row(MultiBufferRow(row)) {
                    if crease.range().end.row >= buffer_start_row {
                        to_fold.push(crease);
                    } else {
                        break;
                    }
                }
            }
        }

        self.fold_creases(to_fold, true, window, cx);
    }

    fn fold_at(&mut self, buffer_row: MultiBufferRow, window: &Window, cx: &mut Context<Self>) {
        let display_map = self.display_snapshot(cx);

        if let Some(crease) = display_map.crease_for_buffer_row(buffer_row) {
            let autoscroll = self
                .selections
                .all::<Point>(&display_map)
                .iter()
                .any(|selection| crease.range().overlaps(&selection.range()));

            self.fold_creases(vec![crease], autoscroll, window, cx);
        }
    }

    pub(crate) fn unfold_lines(&mut self, _: &UnfoldLines, _window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer_kind(cx) == ItemBufferKind::Singleton {
            let display_map = self.display_snapshot(cx);
            let buffer = display_map.buffer_snapshot();
            let selections = self.selections.all::<Point>(&display_map);
            let ranges = selections
                .iter()
                .map(|s| {
                    let range = s.display_range(&display_map).sorted();
                    let mut start = range.start.to_point(&display_map);
                    let mut end = range.end.to_point(&display_map);
                    start.column = 0;
                    end.column = buffer.line_len(MultiBufferRow(end.row));
                    start..end
                })
                .collect::<Vec<_>>();

            self.unfold_ranges(&ranges, true, true, cx);
        } else {
            let multi_buffer_snapshot = self.buffer.read(cx).snapshot(cx);
            let buffer_ids = self
                .selections
                .disjoint_anchor_ranges()
                .flat_map(|range| multi_buffer_snapshot.buffer_ids_for_range(range))
                .collect::<FxHashSet<_>>();
            for buffer_id in buffer_ids {
                self.unfold_buffer(buffer_id, cx);
            }
        }
    }

    pub(crate) fn unfold_recursive(&mut self, _: &UnfoldRecursive, _window: &mut Window, cx: &mut Context<Self>) {
        let display_map = self.display_snapshot(cx);
        let selections = self.selections.all::<Point>(&display_map);
        let ranges = selections
            .iter()
            .map(|s| {
                let mut range = s.display_range(&display_map).sorted();
                *range.start.column_mut() = 0;
                *range.end.column_mut() = display_map.line_len(range.end.row());
                let start = range.start.to_point(&display_map);
                let end = range.end.to_point(&display_map);
                start..end
            })
            .collect::<Vec<_>>();

        self.unfold_ranges(&ranges, true, true, cx);
    }

    fn unfold_at(&mut self, buffer_row: MultiBufferRow, _window: &mut Window, cx: &mut Context<Self>) {
        let display_map = self.display_snapshot(cx);

        let intersection_range =
            Point::new(buffer_row.0, 0)..Point::new(buffer_row.0, display_map.buffer_snapshot().line_len(buffer_row));

        let autoscroll = self
            .selections
            .all::<Point>(&display_map)
            .iter()
            .any(|selection| RangeExt::overlaps(&selection.range(), &intersection_range));

        self.unfold_ranges(&[intersection_range], true, autoscroll, cx);
    }

    pub fn unfold_all(&mut self, _: &actions::UnfoldAll, _window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.read(cx).is_singleton() {
            let display_map = self.display_snapshot(cx);
            self.unfold_ranges(&[MultiBufferOffset(0)..display_map.buffer_snapshot().len()], true, true, cx);
        } else {
            self.toggle_fold_multiple_buffers = cx.spawn(async move |editor, cx| {
                editor
                    .update(cx, |editor, cx| {
                        let snapshot = editor.buffer.read(cx).snapshot(cx);
                        for buffer_id in snapshot.all_buffer_ids() {
                            editor.unfold_buffer(buffer_id, cx);
                        }
                    })
                    .ok();
            });
        }
    }

    pub(crate) fn fold_selected_ranges(&mut self, _: &FoldSelectedRanges, window: &mut Window, cx: &mut Context<Self>) {
        let display_map = self.display_snapshot(cx);
        let selections = self.selections.all_adjusted(&display_map);
        let ranges = selections
            .into_iter()
            .map(|s| Crease::simple(s.range(), display_map.fold_placeholder.clone()))
            .collect::<Vec<_>>();
        self.fold_creases(ranges, true, window, cx);
    }

    pub fn fold_ranges<T: ToOffset + Clone>(
        &mut self,
        ranges: Vec<Range<T>>,
        auto_scroll: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let display_map = self.display_snapshot(cx);
        let ranges =
            ranges.into_iter().map(|r| Crease::simple(r, display_map.fold_placeholder.clone())).collect::<Vec<_>>();
        self.fold_creases(ranges, auto_scroll, window, cx);
    }

    pub(crate) fn fold_creases<T: ToOffset + Clone>(
        &mut self,
        creases: Vec<Crease<T>>,
        auto_scroll: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if creases.is_empty() {
            return;
        }

        self.display_map.update(cx, |map, cx| map.fold(creases, cx));

        if auto_scroll {
            self.request_autoscroll(Autoscroll::fit(), cx);
        }

        cx.notify();

        self.scrollbar_marker_state.dirty = true;
        self.update_data_on_scroll(false, window, cx);
        self.folds_did_change(cx);
        self.inlay_hint_visibility_changed(cx);
    }

    /// Removes any folds whose ranges intersect any of the given ranges.
    pub fn unfold_ranges<T: ToOffset + Clone>(
        &mut self,
        ranges: &[Range<T>],
        inclusive: bool,
        auto_scroll: bool,
        cx: &mut Context<Self>,
    ) {
        self.remove_folds_with(ranges, auto_scroll, cx, |map, cx| {
            map.unfold_intersecting(ranges.iter().cloned(), inclusive, cx);
        });
        self.folds_did_change(cx);
        self.inlay_hint_visibility_changed(cx);
    }

    pub fn fold_buffer(&mut self, buffer_id: BufferId, cx: &mut Context<Self>) {
        self.fold_buffers([buffer_id], cx);
    }

    pub fn fold_buffers(&mut self, buffer_ids: impl IntoIterator<Item = BufferId>, cx: &mut Context<Self>) {
        if self.buffer().read(cx).is_singleton() {
            return;
        }

        let ids_to_fold: Vec<BufferId> = buffer_ids.into_iter().filter(|id| !self.is_buffer_folded(*id, cx)).collect();

        if ids_to_fold.is_empty() {
            return;
        }

        self.display_map.update(cx, |display_map, cx| display_map.fold_buffers(ids_to_fold.clone(), cx));

        let snapshot = self.display_snapshot(cx);
        let previous = self.selections.disjoint_anchors_arc();
        let (changed, ()) = self.selections.change_with(&snapshot, |selections| {
            for buffer_id in ids_to_fold.iter().copied() {
                selections.remove_selections_from_buffer(buffer_id);
            }
        });
        if changed {
            // lint: expect(module_cycle)
            self.invalidate_add_selection_goals_after_change(Some(&previous));
        }

        cx.emit(EditorEvent::BufferFoldToggled { ids: ids_to_fold, folded: true });
        self.inlay_hint_visibility_changed(cx);
        cx.notify();
    }

    pub fn unfold_buffer(&mut self, buffer_id: BufferId, cx: &mut Context<Self>) {
        if self.buffer().read(cx).is_singleton() || !self.is_buffer_folded(buffer_id, cx) {
            return;
        }
        self.display_map.update(cx, |display_map, cx| {
            display_map.unfold_buffers([buffer_id], cx);
        });
        cx.emit(EditorEvent::BufferFoldToggled { ids: vec![buffer_id], folded: false });
        self.inlay_hint_visibility_changed(cx);
        cx.notify();
    }

    pub fn is_buffer_folded(&self, buffer: BufferId, cx: &App) -> bool {
        self.display_map.read(cx).is_buffer_folded(buffer)
    }

    /// Whether every file of a multibuffer is folded: collapse/expand all only
    /// expands then, so a partly folded view collapses on the first click.
    pub fn are_all_buffers_folded(&self, cx: &App) -> bool {
        let buffer = self.buffer().read(cx);
        if buffer.is_singleton() {
            return false;
        }
        all_buffers_folded(buffer.snapshot(cx).all_buffer_ids(), self.folded_buffers(cx))
    }

    pub(crate) fn folded_buffers<'a>(&self, cx: &'a App) -> &'a FxHashSet<BufferId> {
        self.display_map.read(cx).folded_buffers()
    }

    pub(crate) fn update_renderer_widths(
        &self,
        widths: impl IntoIterator<Item = (ChunkRendererId, Pixels)>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.display_map.update(cx, |map, cx| map.update_fold_widths(widths, cx))
    }

    pub(super) fn unfold_buffers_with_selections(&mut self, cx: &mut Context<Self>) {
        if self.buffer().read(cx).is_singleton() {
            return;
        }
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let buffer_ids: FxHashSet<BufferId> = self
            .selections
            .disjoint_anchor_ranges()
            .chain(self.selections.pending_anchor().map(|selection| selection.range()))
            .flat_map(|range| snapshot.buffer_ids_for_range(range))
            .collect();
        for buffer_id in buffer_ids {
            self.unfold_buffer(buffer_id, cx);
        }
    }

    pub(super) fn folds_did_change(&self, cx: &mut Context<Self>) {
        if self.mode.is_minimap() {
            return;
        }

        let display_snapshot = self.display_snapshot(cx);
        let Some(buffer_snapshot) = display_snapshot.buffer_snapshot().as_singleton() else {
            return;
        };
        let inmemory_folds = display_snapshot
            .folds_in_range(MultiBufferOffset(0)..display_snapshot.buffer_snapshot().len())
            .map(|fold| {
                let start = fold.range.start.text_anchor_in(buffer_snapshot);
                let end = fold.range.end.text_anchor_in(buffer_snapshot);
                (start..end).to_point(buffer_snapshot)
            })
            .collect();
        // lint: expect(module_cycle)
        self.update_restoration_data(cx, |data| {
            // lint: expect(module_cycle)
            data.folds = inmemory_folds;
        });
    }

    pub(super) fn refresh_single_line_folds(&mut self, window: &Window, cx: &mut Context<Editor>) {
        struct NewlineFold;
        let type_id = TypeId::of::<NewlineFold>();
        if !self.mode.is_single_line() {
            return;
        }
        let snapshot = self.snapshot(window, cx);
        if snapshot.buffer_snapshot().max_point().row == 0 {
            return;
        }
        let task = cx.background_spawn(async move {
            let new_newlines = snapshot
                .buffer_chars_at(MultiBufferOffset(0))
                .filter(|&(c, _)| c == '\n')
                .map(|(_, i)| {
                    snapshot.buffer_snapshot().anchor_after(i)..snapshot.buffer_snapshot().anchor_before(i + 1_usize)
                })
                .collect::<Vec<_>>();
            let existing_newlines = snapshot
                .folds_in_range(MultiBufferOffset(0)..snapshot.buffer_snapshot().len())
                .filter(|fold| fold.placeholder.type_tag == Some(type_id))
                .map(|fold| fold.range.start..fold.range.end)
                .collect::<Vec<_>>();

            (new_newlines, existing_newlines)
        });
        self.folding_newlines = cx.spawn(async move |this, cx| {
            let (new_newlines, existing_newlines) = task.await;
            if new_newlines == existing_newlines {
                return;
            }
            let placeholder = FoldPlaceholder {
                render: Arc::new(move |_, _, _| {
                    div()
                        .bg(theme::theme().status().hint_background)
                        .border_b_1()
                        .size_full()
                        .font(font::buffer_font().clone())
                        .border_color(theme::theme().status().hint)
                        .child("\\n")
                        .into_any()
                }),
                constrain_width: false,
                merge_adjacent: false,
                type_tag: Some(type_id),
                collapsed_text: None,
            };
            let creases = new_newlines.into_iter().map(|range| Crease::simple(range, placeholder.clone())).collect();
            this.update(cx, |this, cx| {
                this.display_map.update(cx, |display_map, cx| {
                    display_map.remove_folds_with_type(existing_newlines, type_id, cx);
                    display_map.fold(creases, cx);
                });
            })
            .ok();
        });
    }

    fn remove_folds_with<T: ToOffset + Clone>(
        &mut self,
        ranges: &[Range<T>],
        auto_scroll: bool,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut DisplayMap, &mut Context<DisplayMap>),
    ) {
        if ranges.is_empty() {
            return;
        }

        self.display_map.update(cx, update);

        if auto_scroll {
            self.request_autoscroll(Autoscroll::fit(), cx);
        }

        cx.notify();
        self.scrollbar_marker_state.dirty = true;
        // lint: expect(module_cycle)
        self.active_indent_guides_state.dirty = true;
    }
}

fn all_buffers_folded(mut buffer_ids: impl Iterator<Item = BufferId>, folded: &FxHashSet<BufferId>) -> bool {
    let mut any = false;
    buffer_ids.all(|buffer_id| {
        any = true;
        folded.contains(&buffer_id)
    }) && any
}

#[cfg(test)]
mod tests {
    use std::iter;

    use super::BufferId;
    use super::FxHashSet;
    use super::all_buffers_folded;
    use super::shows_default_crease_toggle;

    #[test]
    fn default_crease_toggle_shows_when_folded_or_foldable_and_active() {
        let never = || -> bool { panic!("foldability checked when it can't matter") };
        assert!(shows_default_crease_toggle(true, false, never));
        assert!(!shows_default_crease_toggle(false, false, never));
        assert!(shows_default_crease_toggle(false, true, || true));
        assert!(!shows_default_crease_toggle(false, true, || false));
    }

    #[test]
    fn all_buffers_folded_works() {
        let ids = [BufferId::new(1).unwrap(), BufferId::new(2).unwrap()];
        let folded = |folded_ids: &[BufferId]| folded_ids.iter().copied().collect::<FxHashSet<BufferId>>();
        assert!(!all_buffers_folded(ids.into_iter(), &folded(&[])));
        assert!(!all_buffers_folded(ids.into_iter(), &folded(&ids[..1])));
        assert!(all_buffers_folded(ids.into_iter(), &folded(&ids)));
        assert!(!all_buffers_folded(iter::empty(), &folded(&[])));
    }
}
