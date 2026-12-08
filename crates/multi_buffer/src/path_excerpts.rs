use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use language::Buffer;
use language::BufferSnapshot;
use rope::Point;
use sum_tree::Bias;
use sum_tree::Cursor;
use sum_tree::Dimensions;
use sum_tree::SumTree;
use text::BufferId;
use text::Edit;
use text::OffsetRangeExt as _;
use text::Patch;

use crate::Anchor;
use crate::BufferState;
use crate::BufferStateSnapshot;
use crate::BufferStatus;
use crate::DiffChangeKind;
use crate::Event;
use crate::Excerpt;
use crate::ExcerptOffset;
use crate::ExcerptRange;
use crate::ExcerptSummary;
use crate::ExpandExcerptDirection;
use crate::MultiBuffer;
use crate::MultiBufferOffset;
use crate::PathKey;
use crate::PathKeyIndex;
use crate::build_excerpt_ranges;
use crate::remove_diff_state;

impl MultiBuffer {
    pub fn location_for_path(&self, path: &PathKey, cx: &App) -> Option<Anchor> {
        let snapshot = self.snapshot(cx);
        let excerpt = snapshot.excerpts_for_path(path).next()?;
        let path_key_index = snapshot.path_key_index_for_buffer(excerpt.context.start.buffer_id)?;
        Some(Anchor::in_buffer(path_key_index, excerpt.context.start))
    }

    pub fn set_excerpts_for_buffer(
        &mut self,
        buffer: Entity<Buffer>,
        ranges: impl IntoIterator<Item = Range<Point>>,
        context_line_count: u32,
        cx: &mut Context<Self>,
    ) -> bool {
        let path = PathKey::for_buffer(&buffer, cx);
        self.set_excerpts_for_path(&path, buffer, ranges, context_line_count, cx)
    }

    /// Replaces existing excerpts for this buffer or path; returns `true` if a new excerpt was added.
    pub fn set_excerpts_for_path(
        &mut self,
        path: &PathKey,
        buffer: Entity<Buffer>,
        ranges: impl IntoIterator<Item = Range<Point>>,
        context_line_count: u32,
        cx: &mut Context<Self>,
    ) -> bool {
        let buffer_snapshot = buffer.read(cx).snapshot();
        let ranges: Vec<_> = ranges.into_iter().collect();
        let excerpt_ranges = build_excerpt_ranges(ranges, context_line_count, &buffer_snapshot);

        let merged = Self::merge_excerpt_ranges(&excerpt_ranges);
        let (inserted, _path_key_index) =
            self.set_merged_excerpt_ranges_for_path(path, buffer, &buffer_snapshot, merged, cx);
        inserted
    }

    /// Expands ranges to cover overlapping existing excerpts; non-overlapping existing ones are discarded.
    pub fn update_excerpts_for_path(
        &mut self,
        path: &PathKey,
        buffer: Entity<Buffer>,
        ranges: impl IntoIterator<Item = Range<Point>>,
        context_line_count: u32,
        cx: &mut Context<Self>,
    ) -> bool {
        let buffer_snapshot = buffer.read(cx).snapshot();
        let ranges: Vec<_> = ranges.into_iter().collect();
        let excerpt_ranges = build_excerpt_ranges(ranges, context_line_count, &buffer_snapshot);
        let merged = self.merge_new_with_existing_excerpt_ranges(path, &buffer_snapshot, excerpt_ranges, cx);

        let (inserted, _path_key_index) =
            self.set_merged_excerpt_ranges_for_path(path, buffer, &buffer_snapshot, merged, cx);
        inserted
    }

    fn merge_new_with_existing_excerpt_ranges(
        &self,
        path: &PathKey,
        buffer_snapshot: &BufferSnapshot,
        mut excerpt_ranges: Vec<ExcerptRange<Point>>,
        cx: &App,
    ) -> Vec<ExcerptRange<Point>> {
        let multibuffer_snapshot = self.snapshot(cx);

        if multibuffer_snapshot.path_for_buffer(buffer_snapshot.buffer_id()) == Some(path) {
            excerpt_ranges.sort_by_key(|range| range.context.start);
            let mut combined_ranges = Vec::new();
            let mut new_ranges = excerpt_ranges.into_iter().peekable();
            for existing_range in multibuffer_snapshot.excerpts_for_buffer(buffer_snapshot.buffer_id()) {
                let existing_range = ExcerptRange {
                    context: existing_range.context.to_point(buffer_snapshot),
                    primary: existing_range.primary.to_point(buffer_snapshot),
                };
                while let Some(new_range) = new_ranges.peek()
                    && new_range.context.end < existing_range.context.start
                {
                    combined_ranges.push(new_range.clone());
                    new_ranges.next();
                }

                if let Some(new_range) = new_ranges.peek()
                    && new_range.context.start <= existing_range.context.end
                {
                    combined_ranges.push(existing_range);
                }
            }
            combined_ranges.extend(new_ranges);
            excerpt_ranges = combined_ranges;
        }

        excerpt_ranges.sort_by_key(|range| range.context.start);
        Self::merge_excerpt_ranges(&excerpt_ranges)
    }

    pub fn set_excerpt_ranges_for_path(
        &mut self,
        path: &PathKey,
        buffer: Entity<Buffer>,
        buffer_snapshot: &BufferSnapshot,
        excerpt_ranges: &[ExcerptRange<Point>],
        cx: &mut Context<Self>,
    ) -> bool {
        let merged = Self::merge_excerpt_ranges(excerpt_ranges);
        let (inserted, _path_key_index) =
            self.set_merged_excerpt_ranges_for_path(path, buffer, buffer_snapshot, merged, cx);
        inserted
    }

    pub fn set_anchored_excerpts_for_path(
        &self,
        path_key: PathKey,
        buffer: Entity<Buffer>,
        ranges: Vec<Range<text::Anchor>>,
        context_line_count: u32,
        cx: &Context<Self>,
    ) -> impl Future<Output = Vec<Range<Anchor>>> + use<> {
        let buffer_snapshot = buffer.read(cx).snapshot();
        let multi_buffer = cx.weak_entity();
        let mut app = cx.to_async();
        async move {
            let snapshot = buffer_snapshot.clone();
            let (ranges, merged_excerpt_ranges) = app
                .background_spawn(async move {
                    let point_ranges = ranges.iter().map(|range| range.to_point(&snapshot));
                    let excerpt_ranges = build_excerpt_ranges(point_ranges, context_line_count, &snapshot);
                    let merged = Self::merge_excerpt_ranges(&excerpt_ranges);
                    (ranges, merged)
                })
                .await;

            multi_buffer
                .update(&mut app, move |multi_buffer, cx| {
                    let (_, path_key_index) = multi_buffer.set_merged_excerpt_ranges_for_path(
                        &path_key,
                        buffer,
                        &buffer_snapshot,
                        merged_excerpt_ranges,
                        cx,
                    );
                    ranges.into_iter().map(|range| Anchor::range_in_buffer(path_key_index, range)).collect()
                })
                .ok()
                .unwrap_or_default()
        }
    }

    pub fn expand_excerpts(
        &mut self,
        anchors: impl IntoIterator<Item = Anchor>,
        line_count: u32,
        direction: ExpandExcerptDirection,
        cx: &mut Context<Self>,
    ) {
        if line_count == 0 {
            return;
        }

        let snapshot = self.snapshot(cx);
        let mut sorted_anchors = anchors.into_iter().filter_map(|anchor| anchor.excerpt_anchor()).collect::<Vec<_>>();
        if sorted_anchors.is_empty() {
            return;
        }
        sorted_anchors.sort_by(|a, b| a.cmp(b, &snapshot));
        let buffers = sorted_anchors.chunk_by(|a, b| a.path == b.path);
        let mut cursor = snapshot.excerpts.cursor::<ExcerptSummary>(());

        for excerpt_anchors in buffers {
            let path = snapshot
                .path_keys
                .get_index(excerpt_anchors[0].path.0 as usize)
                .expect("anchor from wrong multibuffer");

            let mut excerpt_anchors = excerpt_anchors.iter().peekable();
            let mut ranges = Vec::new();

            cursor.seek_forward(path, Bias::Left);
            let Some((buffer, buffer_snapshot)) = cursor
                .item()
                .filter(|excerpt| &excerpt.path_key == path)
                .map(|excerpt| (excerpt.buffer(self), excerpt.buffer_snapshot(&snapshot)))
            else {
                continue;
            };

            while let Some(excerpt) = cursor.item()
                && &excerpt.path_key == path
            {
                let mut range = ExcerptRange {
                    context: excerpt.range.context.to_point(buffer_snapshot),
                    primary: excerpt.range.primary.to_point(buffer_snapshot),
                };

                let mut needs_expand = false;
                while excerpt_anchors
                    .peek()
                    .is_some_and(|anchor| excerpt.range.contains(&anchor.text_anchor(), buffer_snapshot))
                {
                    needs_expand = true;
                    excerpt_anchors.next();
                }

                if needs_expand {
                    match direction {
                        ExpandExcerptDirection::Up => {
                            range.context.start.row = range.context.start.row.saturating_sub(line_count);
                            range.context.start.column = 0;
                        }
                        ExpandExcerptDirection::Down => {
                            range.context.end.row = (range.context.end.row + line_count)
                                .min(excerpt.buffer_snapshot(&snapshot).max_point().row);
                            range.context.end.column =
                                excerpt.buffer_snapshot(&snapshot).line_len(range.context.end.row);
                        }
                        ExpandExcerptDirection::UpAndDown => {
                            range.context.start.row = range.context.start.row.saturating_sub(line_count);
                            range.context.start.column = 0;
                            range.context.end.row = (range.context.end.row + line_count)
                                .min(excerpt.buffer_snapshot(&snapshot).max_point().row);
                            range.context.end.column =
                                excerpt.buffer_snapshot(&snapshot).line_len(range.context.end.row);
                        }
                    }
                }

                ranges.push(range);
                cursor.next();
            }

            ranges.sort_by_key(|r| r.context.start);

            self.set_excerpt_ranges_for_path(path, buffer, buffer_snapshot, &ranges, cx);
        }
    }

    /// Sets excerpts, returns `true` if at least one new excerpt was added.
    fn set_merged_excerpt_ranges_for_path<T>(
        &mut self,
        path: &PathKey,
        buffer: Entity<Buffer>,
        buffer_snapshot: &BufferSnapshot,
        new: Vec<ExcerptRange<T>>,
        cx: &mut Context<Self>,
    ) -> (bool, PathKeyIndex)
    where
        T: text::ToOffset,
    {
        let anchor_ranges = new
            .into_iter()
            .map(|r| ExcerptRange {
                context: buffer_snapshot.anchor_before(r.context.start)..buffer_snapshot.anchor_after(r.context.end),
                primary: buffer_snapshot.anchor_before(r.primary.start)..buffer_snapshot.anchor_after(r.primary.end),
            })
            .collect::<Vec<_>>();
        let buffer_snapshot = buffer.read(cx).snapshot();
        let path_key_index = self.get_or_create_path_key_index(path);
        let inserted = self.update_path_excerpts(path, buffer, &buffer_snapshot, &anchor_ranges, cx);
        (inserted, path_key_index)
    }

    fn get_or_create_path_key_index(&self, path_key: &PathKey) -> PathKeyIndex {
        let mut snapshot = self.snapshot.borrow_mut();

        if let Some(existing) = snapshot.path_keys.get_index_of(path_key) {
            return PathKeyIndex(existing as u64);
        }

        PathKeyIndex(Arc::make_mut(&mut snapshot.path_keys).insert_full(path_key.clone()).0 as u64)
    }

    pub fn update_path_excerpts(
        &mut self,
        path_key: &PathKey,
        buffer: Entity<Buffer>,
        buffer_snapshot: &BufferSnapshot,
        to_insert: &[ExcerptRange<text::Anchor>],
        cx: &mut Context<Self>,
    ) -> bool {
        let path_key_index = self.get_or_create_path_key_index(path_key);
        if let Some(old_path_key) = self.snapshot(cx).path_for_buffer(buffer_snapshot.buffer_id())
            && old_path_key != path_key
        {
            self.remove_excerpts(old_path_key, cx);
        }

        if to_insert.is_empty() {
            self.remove_excerpts(path_key, cx);

            return false;
        }
        assert_eq!(self.history.transaction_depth(), 0);
        self.sync_mut(cx);

        let buffer_id = buffer_snapshot.buffer_id();

        let snapshot = self.snapshot.get_mut();
        let mut cursor = snapshot.excerpts.cursor::<Dimensions<PathKey, ExcerptOffset>>(());
        let mut new_excerpts = SumTree::new(());

        let new_ranges = to_insert.to_owned();
        let mut to_insert = to_insert.iter().peekable();
        let mut patch = Patch::empty();
        let mut added_new_excerpt = false;

        new_excerpts.append(cursor.slice(path_key, Bias::Left), ());

        // handle the case where the path key used to be associated
        // with a different buffer by removing its excerpts.
        if let Some(excerpt) = cursor.item()
            && excerpt.path_key == *path_key
            && excerpt.buffer_id != buffer_id
        {
            let old_buffer_id = excerpt.buffer_id;
            self.buffers.remove(&old_buffer_id);
            snapshot.buffers.remove(old_buffer_id);
            remove_diff_state(&mut snapshot.diffs, old_buffer_id);
            self.diffs.remove(&old_buffer_id);
            let before = cursor.position.1;
            cursor.seek_forward(path_key, Bias::Right);
            let after = cursor.position.1;
            patch.push(Edit { old: before..after, new: new_excerpts.summary().len()..new_excerpts.summary().len() });
            cx.emit(Event::BuffersRemoved { removed_buffer_ids: vec![old_buffer_id] });
        }

        let mut primary_ranges_changed = false;
        while let Some(excerpt) = cursor.item()
            && excerpt.path_key == *path_key
        {
            assert_eq!(excerpt.buffer_id, buffer_id);
            let Some(next_excerpt) = to_insert.peek() else {
                break;
            };
            let context_anchors_match = excerpt.range.context == next_excerpt.context;
            if context_anchors_match
                || excerpt.range.context.to_offset(buffer_snapshot) == next_excerpt.context.to_offset(buffer_snapshot)
            {
                let before = new_excerpts.summary().len();
                new_excerpts.update_last(
                    |prev_excerpt| {
                        if !prev_excerpt.has_trailing_newline {
                            prev_excerpt.has_trailing_newline = true;
                            patch.push(Edit {
                                old: cursor.position.1..cursor.position.1,
                                new: before..before + MultiBufferOffset(1),
                            });
                        }
                    },
                    (),
                );
                let primary_offsets_changed = excerpt.range.primary != next_excerpt.primary
                    && excerpt.range.primary.to_offset(buffer_snapshot)
                        != next_excerpt.primary.to_offset(buffer_snapshot);
                primary_ranges_changed |= primary_offsets_changed;
                let reused_excerpt = if context_anchors_match {
                    let mut reused_excerpt = excerpt.clone();
                    if reused_excerpt.range.primary != next_excerpt.primary {
                        reused_excerpt.range.primary = next_excerpt.primary.clone();
                    }
                    reused_excerpt
                } else {
                    let context = next_excerpt.context.to_offset(buffer_snapshot);
                    let old_start = cursor.position.1;
                    let new_start = new_excerpts.summary().len();
                    let text_len = context.end - context.start;
                    let first_char_len =
                        buffer_snapshot.chars_at(context.start).next().map_or(0, char::len_utf8).min(text_len);
                    let last_char_len =
                        buffer_snapshot.reversed_chars_at(context.end).next().map_or(0, char::len_utf8).min(text_len);
                    for range in [0..first_char_len, text_len - last_char_len..text_len] {
                        patch.push_maybe_empty(Edit {
                            old: old_start + MultiBufferOffset(range.start)..old_start + MultiBufferOffset(range.end),
                            new: new_start + MultiBufferOffset(range.start)..new_start + MultiBufferOffset(range.end),
                        });
                    }
                    Excerpt::new(
                        path_key.clone(),
                        path_key_index,
                        buffer_snapshot,
                        (*next_excerpt).clone(),
                        excerpt.has_trailing_newline,
                    )
                };
                new_excerpts.push(reused_excerpt, ());
                to_insert.next();
                cursor.next();
                continue;
            }

            if excerpt.range.context.start.cmp(&next_excerpt.context.start, buffer_snapshot).is_le() {
                // remove old excerpt
                let before = cursor.position.1;
                cursor.next();
                let after = cursor.position.1;
                patch
                    .push(Edit { old: before..after, new: new_excerpts.summary().len()..new_excerpts.summary().len() });
            } else {
                // insert new excerpt
                let next_excerpt = to_insert.next().expect("excerpts left to insert");
                added_new_excerpt = true;
                let before = new_excerpts.summary().len();
                new_excerpts.update_last(
                    |prev_excerpt| {
                        prev_excerpt.has_trailing_newline = true;
                    },
                    (),
                );
                new_excerpts.push(
                    Excerpt::new(path_key.clone(), path_key_index, buffer_snapshot, next_excerpt.clone(), false),
                    (),
                );
                let after = new_excerpts.summary().len();
                patch.push_maybe_empty(Edit { old: cursor.position.1..cursor.position.1, new: before..after });
            }
        }

        // remove any further trailing excerpts
        let mut before = cursor.position.1;
        cursor.seek_forward(path_key, Bias::Right);
        let after = cursor.position.1;
        // if we removed the previous last excerpt, remove the trailing newline from the new last excerpt
        if cursor.item().is_none() && to_insert.peek().is_none() {
            new_excerpts.update_last(
                |excerpt| {
                    if excerpt.has_trailing_newline {
                        before.0.0 = before.0.0.checked_sub(1).expect("should have preceding excerpt");
                        excerpt.has_trailing_newline = false;
                    }
                },
                (),
            );
        }
        patch.push(Edit { old: before..after, new: new_excerpts.summary().len()..new_excerpts.summary().len() });

        for next_excerpt in to_insert {
            added_new_excerpt = true;
            let before = new_excerpts.summary().len();
            new_excerpts.update_last(
                |prev_excerpt| {
                    prev_excerpt.has_trailing_newline = true;
                },
                (),
            );
            new_excerpts
                .push(Excerpt::new(path_key.clone(), path_key_index, buffer_snapshot, next_excerpt.clone(), false), ());
            let after = new_excerpts.summary().len();
            patch.push_maybe_empty(Edit { old: cursor.position.1..cursor.position.1, new: before..after });
        }

        let suffix_start = cursor.position.1;
        let suffix = cursor.suffix();
        let changed_trailing_excerpt = suffix.is_empty();
        if !suffix.is_empty() {
            let before = new_excerpts.summary().len();
            new_excerpts.update_last(
                |prev_excerpt| {
                    if !prev_excerpt.has_trailing_newline {
                        prev_excerpt.has_trailing_newline = true;
                        patch
                            .push(Edit { old: suffix_start..suffix_start, new: before..before + MultiBufferOffset(1) });
                    }
                },
                (),
            );
        }
        new_excerpts.append(suffix, ());
        drop(cursor);

        let edits = include_preceding_separators(&snapshot.excerpts, &new_excerpts, patch.into_inner());
        snapshot.excerpts = new_excerpts;
        snapshot.buffers.insert(
            buffer_id,
            BufferStateSnapshot {
                path_key: path_key.clone(),
                path_key_index,
                buffer_snapshot: buffer_snapshot.clone(),
                status: BufferStatus::new(buffer.read(cx)),
            },
        );

        self.buffers.entry(buffer_id).or_insert_with(|| {
            self.changed_buffers.borrow_mut().insert(buffer_id);
            buffer.update(cx, |buffer, _| {
                buffer.record_changes(Rc::downgrade(&self.changed_buffers));
            });
            BufferState {
                _subscriptions: [
                    cx.observe(&buffer, |_, _, cx| cx.notify()),
                    cx.subscribe(&buffer, Self::on_buffer_event),
                ],
                buffer: buffer.clone(),
            }
        });

        if changed_trailing_excerpt {
            snapshot.trailing_excerpt_update_count += 1;
        }

        let edits = Self::sync_diff_transforms(snapshot, edits, DiffChangeKind::BufferEdited);
        if !edits.is_empty() {
            self.subscriptions.publish(&edits);
            cx.emit(Event::Edited { edited_buffer: None });
            cx.emit(Event::BufferRangesUpdated { buffer, path_key: path_key.clone(), ranges: new_ranges });
            cx.notify();
        } else if primary_ranges_changed {
            cx.emit(Event::BufferRangesUpdated { buffer, path_key: path_key.clone(), ranges: new_ranges });
            cx.notify();
        }

        added_new_excerpt
    }

    pub fn ranges_grouped_by_excerpt_path(&self, ranges: &[Range<Anchor>]) -> Vec<(PathKey, Range<usize>)> {
        let snapshot = self.snapshot.borrow();
        let mut grouped: Vec<(PathKey, Range<usize>)> = Vec::new();
        let mut next_range_index = 0;
        for excerpt in snapshot.excerpts.iter() {
            while ranges.get(next_range_index).is_some_and(|range| match &range.start {
                Anchor::Excerpt(anchor) => {
                    anchor.path != excerpt.path_key_index
                        && snapshot
                            .path_keys
                            .get_index(anchor.path.0 as usize)
                            .is_some_and(|path| path < &excerpt.path_key)
                }
                Anchor::Min | Anchor::Max => false,
            }) {
                next_range_index += 1;
            }
            let span_start = match grouped.last() {
                Some((last_path, span)) if *last_path == excerpt.path_key => span.start,
                _ => next_range_index,
            };
            while ranges.get(next_range_index).is_some_and(|range| match &range.start {
                Anchor::Excerpt(anchor) => anchor.path == excerpt.path_key_index,
                Anchor::Min | Anchor::Max => false,
            }) {
                next_range_index += 1;
            }
            match grouped.last_mut() {
                Some((last_path, span)) if *last_path == excerpt.path_key => {
                    span.end = next_range_index;
                }
                _ => grouped.push((excerpt.path_key.clone(), span_start..next_range_index)),
            }
        }
        grouped
    }

    pub fn remove_excerpts_for_buffer(&mut self, buffer: BufferId, cx: &mut Context<Self>) {
        let snapshot = self.sync_mut(cx);
        let Some(path) = snapshot.path_for_buffer(buffer).cloned() else {
            return;
        };
        self.remove_excerpts(&path, cx);
    }

    pub fn remove_excerpts_for_paths(&mut self, paths: &[PathKey], cx: &mut Context<Self>) {
        assert_eq!(self.history.transaction_depth(), 0);
        self.sync_mut(cx);

        let snapshot = self.snapshot.get_mut();
        let old_len = snapshot.excerpts.summary().len();
        let mut cursor = snapshot.excerpts.cursor::<Dimensions<PathKey, ExcerptOffset>>(());
        let mut new_excerpts = SumTree::new(());
        let mut excerpt_edits: Vec<Edit<ExcerptOffset>> = Vec::new();
        let mut removed_buffer_ids = Vec::new();

        for path in paths {
            new_excerpts.append(cursor.slice(path, Bias::Left), ());
            let Some(excerpt) = cursor.item() else {
                break;
            };
            if excerpt.path_key != *path {
                continue;
            }
            removed_buffer_ids.push(excerpt.buffer_id);
            let edit_start = cursor.position.1;
            cursor.seek_forward(path, Bias::Right);
            let edit_end = cursor.position.1;
            match excerpt_edits.last_mut() {
                Some(last_edit) if last_edit.old.end == edit_start => {
                    last_edit.old.end = edit_end;
                }
                _ => {
                    let new_position = new_excerpts.summary().len();
                    excerpt_edits.push(Edit { old: edit_start..edit_end, new: new_position..new_position });
                }
            }
        }
        let suffix = cursor.suffix();
        let changed_trailing_excerpt =
            suffix.is_empty() && excerpt_edits.last().is_some_and(|last_edit| last_edit.old.end == old_len);
        new_excerpts.append(suffix, ());
        drop(cursor);

        if removed_buffer_ids.is_empty() {
            return;
        }

        for buffer_id in &removed_buffer_ids {
            snapshot.buffers.remove(*buffer_id);
            remove_diff_state(&mut snapshot.diffs, *buffer_id);
            self.buffers.remove(buffer_id);
            self.diffs.remove(buffer_id);
        }
        cx.emit(Event::BuffersRemoved { removed_buffer_ids });

        if changed_trailing_excerpt {
            snapshot.trailing_excerpt_update_count += 1;
            new_excerpts.update_last(
                |excerpt| {
                    if excerpt.has_trailing_newline {
                        excerpt.has_trailing_newline = false;
                        if let Some(last_edit) = excerpt_edits.last_mut() {
                            last_edit.old.start.0.0 =
                                last_edit.old.start.0.0.checked_sub(1).expect("should have at least one excerpt");
                            last_edit.new.start.0.0 =
                                last_edit.new.start.0.0.checked_sub(1).expect("should have at least one excerpt");
                            last_edit.new.end = last_edit.new.start;
                        }
                    }
                },
                (),
            );
        }

        let excerpt_edits = include_preceding_separators(&snapshot.excerpts, &new_excerpts, excerpt_edits);
        snapshot.excerpts = new_excerpts;

        let edits = Self::sync_diff_transforms(snapshot, excerpt_edits, DiffChangeKind::BufferEdited);
        if !edits.is_empty() {
            self.subscriptions.publish(&edits);
        }
        cx.emit(Event::Edited { edited_buffer: None });
        cx.notify();
    }

    pub fn remove_excerpts(&mut self, path: &PathKey, cx: &mut Context<Self>) {
        assert_eq!(self.history.transaction_depth(), 0);
        self.sync_mut(cx);

        let snapshot = self.snapshot.get_mut();
        let mut cursor = snapshot.excerpts.cursor::<Dimensions<PathKey, ExcerptOffset>>(());
        let mut new_excerpts = SumTree::new(());
        new_excerpts.append(cursor.slice(path, Bias::Left), ());
        let mut edit_start = cursor.position.1;
        let buffer_id = cursor.item().filter(|excerpt| excerpt.path_key == *path).map(|excerpt| excerpt.buffer_id);
        cursor.seek(path, Bias::Right);
        let edit_end = cursor.position.1;
        let suffix = cursor.suffix();
        let changed_trailing_excerpt = suffix.is_empty();
        new_excerpts.append(suffix, ());

        if let Some(buffer_id) = buffer_id {
            snapshot.buffers.remove(buffer_id);
            remove_diff_state(&mut snapshot.diffs, buffer_id);
            self.buffers.remove(&buffer_id);
            self.diffs.remove(&buffer_id);
            cx.emit(Event::BuffersRemoved { removed_buffer_ids: vec![buffer_id] });
        }
        drop(cursor);
        if changed_trailing_excerpt {
            snapshot.trailing_excerpt_update_count += 1;
            new_excerpts.update_last(
                |excerpt| {
                    if excerpt.has_trailing_newline {
                        excerpt.has_trailing_newline = false;
                        edit_start.0.0 = edit_start.0.0.checked_sub(1).expect("should have at least one excerpt");
                    }
                },
                (),
            );
        }

        let edit = Edit { old: edit_start..edit_end, new: edit_start..edit_start };
        let excerpt_edits = include_preceding_separators(&snapshot.excerpts, &new_excerpts, vec![edit]);
        snapshot.excerpts = new_excerpts;

        let edits = Self::sync_diff_transforms(snapshot, excerpt_edits, DiffChangeKind::BufferEdited);
        if !edits.is_empty() {
            self.subscriptions.publish(&edits);
        }

        cx.emit(Event::Edited { edited_buffer: None });
        cx.notify();
    }
}

fn include_preceding_separators(
    old_excerpts: &SumTree<Excerpt>,
    new_excerpts: &SumTree<Excerpt>,
    edits: Vec<Edit<ExcerptOffset>>,
) -> Vec<Edit<ExcerptOffset>> {
    let mut old_cursor = old_excerpts.cursor::<ExcerptOffset>(());
    let mut new_cursor = new_excerpts.cursor::<ExcerptOffset>(());
    let mut widened = Patch::empty();
    for mut edit in edits {
        if follows_separator(&mut old_cursor, edit.old.start) && follows_separator(&mut new_cursor, edit.new.start) {
            edit.old.start.0.0 -= 1;
            edit.new.start.0.0 -= 1;
        }
        widened.push_maybe_empty(edit);
    }
    widened.into_inner()
}

fn follows_separator(cursor: &mut Cursor<Excerpt, ExcerptOffset>, offset: ExcerptOffset) -> bool {
    cursor.seek(&offset, Bias::Left);
    cursor.end() == offset && cursor.item().is_some_and(|excerpt| excerpt.has_trailing_newline)
}
