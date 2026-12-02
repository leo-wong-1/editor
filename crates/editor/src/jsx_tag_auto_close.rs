use std::ops::Range;
use std::sync::Arc;

use gpui::Context;
use gpui::Entity;
use gpui::Window;
use multi_buffer::MultiBuffer;
use multi_buffer::ToOffset;
use rustc_hash::FxHashMap;

use crate::Editor;
use crate::SelectionEffects;

pub(crate) fn refresh_enabled_in_any_buffer(
    editor: &mut Editor,
    multi_buffer: &Entity<MultiBuffer>,
    cx: &Context<Editor>,
) {
    editor.jsx_tag_auto_close_enabled_buffers.clear();
    multi_buffer.read(cx).for_each_buffer(&mut |buffer| refresh_enabled_for_buffer(editor, buffer, cx));
}

pub(crate) fn refresh_enabled_for_buffer(editor: &mut Editor, buffer: &Entity<language::Buffer>, cx: &Context<Editor>) {
    let buffer = buffer.read(cx);
    if buffer.language().is_some_and(|language| language.config().jsx_tag_auto_close) {
        editor.jsx_tag_auto_close_enabled_buffers.insert(buffer.buffer_id());
    } else {
        editor.jsx_tag_auto_close_enabled_buffers.remove(&buffer.buffer_id());
    }
}

pub(crate) type InitialBufferVersionsMap = FxHashMap<text::BufferId, clock::Global>;

// lint: expect(misplaced_item) first half of the protocol `handle_from` finishes
pub(crate) fn construct_initial_buffer_versions_map<D: ToOffset + Copy, _S: Into<Arc<str>>>(
    editor: &Editor,
    edits: &[(Range<D>, _S)],
    cx: &Context<Editor>,
) -> InitialBufferVersionsMap {
    let mut initial_buffer_versions = InitialBufferVersionsMap::default();

    if editor.jsx_tag_auto_close_enabled_buffers.is_empty() || edits.is_empty() {
        return initial_buffer_versions;
    }

    let multibuffer = editor.buffer.read(cx);
    let snapshot = multibuffer.snapshot(cx);
    for (edit_range, _) in edits {
        let anchor = snapshot.anchor_before(edit_range.end);
        let edit_range_buffer = snapshot
            .anchor_to_buffer_anchor(anchor)
            .and_then(|(text_anchor, _)| multibuffer.buffer(text_anchor.buffer_id));
        if let Some(buffer) = edit_range_buffer {
            let (buffer_id, buffer_version) =
                buffer.read_with(cx, |buffer, _| (buffer.buffer_id(), buffer.version.clone()));
            initial_buffer_versions.insert(buffer_id, buffer_version);
        }
    }
    initial_buffer_versions
}

/// The closing tags for the edits made since `since` that end an opening tag: where each goes and its text.
fn closing_tags(buffer: &language::Buffer, since: &clock::Global) -> Vec<(Range<usize>, String)> {
    let snapshot = buffer.snapshot();
    buffer
        .edits_since::<usize>(since)
        .filter_map(|edit| {
            let end = edit.new.end;
            if edit.new.is_empty() || snapshot.reversed_chars_at(end).next() != Some('>') {
                return None;
            }
            Some((end..end, snapshot.closing_tag_at(end)?))
        })
        .collect()
}

/// Closes the tags the edits since `initial_buffer_versions` opened, leaving the cursors inside them.
pub(crate) fn handle_from(
    editor: &mut Editor,
    initial_buffer_versions: InitialBufferVersionsMap,
    window: &mut Window,
    cx: &mut Context<Editor>,
) {
    if editor.jsx_tag_auto_close_enabled_buffers.is_empty() {
        return;
    }
    let mut selections = None;
    for (buffer_id, since) in initial_buffer_versions {
        if !editor.jsx_tag_auto_close_enabled_buffers.contains(&buffer_id) {
            continue;
        }
        let Some(buffer) = editor.buffer.read(cx).buffer(buffer_id) else {
            continue;
        };
        let edits = closing_tags(buffer.read(cx), &since);
        if edits.is_empty() {
            continue;
        }
        // Left-biased, so a cursor at a `>` stays before the tag inserted there.
        if selections.is_none() {
            let snapshot = editor.buffer.read(cx).snapshot(cx);
            selections = Some(
                editor
                    .selections
                    .disjoint_anchors_arc()
                    .iter()
                    .map(|selection| selection.map(|anchor| snapshot.anchor_before(anchor)))
                    .collect::<Vec<_>>(),
            );
        }
        buffer.update(cx, |buffer, cx| buffer.edit(edits, None, cx));
    }
    if let Some(selections) = selections {
        let snapshot = editor.buffer.read(cx).snapshot(cx);
        let selections = selections
            .into_iter()
            .map(|selection| selection.map(|anchor| anchor.to_offset(&snapshot)))
            .collect::<Vec<_>>();
        editor.change_selections(SelectionEffects::no_scroll().completions(false), window, cx, |s| {
            s.select(selections);
        });
    }
}
