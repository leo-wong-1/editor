use gpui::TaskExt as _;
use multi_buffer::MultiBufferOffset;
use multi_buffer::MultiBufferSnapshot;
use multi_buffer::ToPoint as _;
use path::rel_path::RelPath;

use super::App;
use super::Arc;
use super::AutoindentMode;
use super::BorrowAppContext as _;
use super::BufferId;
use super::ClipboardEntry;
use super::ClipboardItem;
use super::Context;
use super::Copy;
use super::Cow;
use super::Cut;
use super::Debug;
use super::Deserialize;
use super::DiffClipboardWithSelection;
use super::DiffClipboardWithSelectionData;
use super::DisplayPoint;
use super::Editor;
use super::Entity;
use super::Global;
use super::KillRingCut;
use super::KillRingYank;
use super::MultiBufferRow;
use super::Paste;
use super::PathBuf;
use super::Point;
use super::Project;
use super::ProjectPath;
use super::Range;
use super::RangeInclusive;
use super::ResultExt as _;
use super::SelectionEffects;
use super::SelectionGoal;
use super::Serialize;
use super::Snippet;
use super::Window;
use super::cmp;

#[derive(Serialize, Deserialize, Clone, Debug)]
struct ClipboardSelection {
    /// The number of bytes in this selection.
    len: usize,
    /// Whether this was a full-line selection.
    is_entire_line: bool,
    /// The indentation of the first line when this content was originally copied.
    first_line_indent: u32,
    #[serde(default)]
    file_path: Option<PathBuf>,
    #[serde(default)]
    line_range: Option<RangeInclusive<u32>>,
}

impl ClipboardSelection {
    fn for_buffer(
        len: usize,
        is_entire_line: bool,
        range: Range<Point>,
        buffer: &MultiBufferSnapshot,
        project: Option<&Entity<Project>>,
        cx: &App,
    ) -> Self {
        let first_line_indent = buffer.indent_size_for_line(MultiBufferRow(range.start.row)).len;

        let file_path = (|| {
            let project = project?.read(cx);
            let file = buffer.file_at(range.start)?;
            let project_path = ProjectPath { worktree_id: file.worktree_id(cx), path: Arc::clone(file.path()) };
            project.absolute_path(&project_path, cx)
        })();

        let line_range = if file_path.is_some() {
            buffer.range_to_buffer_range(range).map(|(_, buffer_range)| buffer_range.start.row..=buffer_range.end.row)
        } else {
            None
        };

        Self { len, is_entire_line, first_line_indent, file_path, line_range }
    }
}

impl Editor {
    fn do_paste(
        &mut self,
        text: &str,
        clipboard_selections: Option<Vec<ClipboardSelection>>,
        handle_entire_lines: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only(cx) {
            return;
        }

        self.finalize_last_transaction(cx);

        let clipboard_text = Cow::Borrowed(text);

        self.transact(window, cx, |this, window, cx| {
            let display_map = this.display_snapshot(cx);
            let old_selections = this.selections.all::<MultiBufferOffset>(&display_map);
            let cursor_offset = this.selections.last::<MultiBufferOffset>(&display_map).head();

            if let Some(mut clipboard_selections) = clipboard_selections {
                let all_selections_were_entire_line = clipboard_selections.iter().all(|s| s.is_entire_line);
                let first_selection_indent_column = clipboard_selections.first().map(|s| s.first_line_indent);
                if clipboard_selections.len() != old_selections.len() {
                    clipboard_selections.clear();
                }
                let mut auto_indent_on_paste = true;

                this.buffer.update(cx, |buffer, cx| {
                    let snapshot = buffer.read(cx);
                    auto_indent_on_paste = snapshot.language_settings_at(cursor_offset, cx).auto_indent_on_paste;

                    let mut start_offset = 0;
                    let mut edits = Vec::new();
                    let mut original_indent_columns = Vec::new();
                    for (ix, selection) in old_selections.iter().enumerate() {
                        let (to_insert, entire_line, original_indent_column) =
                            if let Some(clipboard_selection) = clipboard_selections.get(ix) {
                                let end_offset = start_offset + clipboard_selection.len;
                                let entire_line = clipboard_selection.is_entire_line;
                                let to_insert = &clipboard_text[start_offset..end_offset];
                                start_offset = if entire_line { end_offset } else { end_offset + 1 };
                                (to_insert, entire_line, Some(clipboard_selection.first_line_indent))
                            } else {
                                (&*clipboard_text, all_selections_were_entire_line, first_selection_indent_column)
                            };

                        let (range, to_insert) = if selection.is_empty() && handle_entire_lines && entire_line {
                            // If the corresponding selection was empty when this slice of the
                            // clipboard text was written, then the entire line containing the
                            // selection was copied. If this selection is also currently empty,
                            // then paste the line before the current line of the buffer.
                            let column = selection.start.to_point(&snapshot).column as usize;
                            let line_start = selection.start - column;
                            (line_start..line_start, Cow::Borrowed(to_insert))
                        } else {
                            let language = snapshot.language_at(selection.head());
                            let range = selection.range();
                            if let Some(language) = language
                                && language.name() == "Markdown"
                            {
                                edit_for_markdown_paste(&snapshot, range, to_insert, is_standalone_url(to_insert))
                            } else {
                                (range, Cow::Borrowed(to_insert))
                            }
                        };

                        edits.push((range, to_insert));
                        original_indent_columns.push(original_indent_column);
                    }
                    drop(snapshot);

                    buffer.edit(
                        edits,
                        auto_indent_on_paste.then_some(AutoindentMode::Block { original_indent_columns }),
                        cx,
                    );
                });

                let selections = this.selections.all::<MultiBufferOffset>(&this.display_snapshot(cx));
                this.change_selections(SelectionEffects::default(), window, cx, |s| s.select(selections));
            } else {
                let clipboard_is_url = is_standalone_url(&clipboard_text);

                let auto_indent_mode = if clipboard_text.is_empty() {
                    None
                } else {
                    Some(AutoindentMode::Block { original_indent_columns: Vec::new() })
                };

                let selection_anchors = this.buffer.update(cx, |buffer, cx| {
                    let snapshot = buffer.snapshot(cx);

                    let anchors = old_selections
                        .iter()
                        .map(|s| {
                            let anchor = snapshot.anchor_after(s.head());
                            s.map(|_| anchor)
                        })
                        .collect::<Vec<_>>();

                    let mut edits = Vec::new();

                    // When pasting text without metadata (e.g. copied from an
                    // external editor using multiple cursors) and the number of
                    // lines matches the number of selections, distribute one
                    // line per cursor instead of pasting the whole text at each.
                    let lines: Vec<&str> = clipboard_text.split('\n').collect();
                    let distribute_lines = old_selections.len() > 1 && lines.len() == old_selections.len();

                    for (ix, selection) in old_selections.iter().enumerate() {
                        let language = snapshot.language_at(selection.head());
                        let range = selection.range();

                        let text_for_cursor: &str = if distribute_lines { lines[ix] } else { &clipboard_text };

                        let (edit_range, edit_text) = if let Some(language) = language
                            && language.name() == "Markdown"
                        {
                            edit_for_markdown_paste(&snapshot, range, text_for_cursor, clipboard_is_url)
                        } else {
                            (range, Cow::Borrowed(text_for_cursor))
                        };

                        edits.push((edit_range, edit_text));
                    }

                    drop(snapshot);
                    buffer.edit(edits, auto_indent_mode, cx);

                    anchors
                });

                this.change_selections(SelectionEffects::default(), window, cx, |s| {
                    s.select_anchors(selection_anchors);
                });
            }

            let trigger_in_words = true;

            this.trigger_completion_on_input(text, trigger_in_words, window, cx);
        });
    }

    pub(crate) fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard() {
            self.paste_item(&item, window, cx);
        }
    }

    fn paste_item(&mut self, item: &ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }

        let clipboard_image = item.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::Image(image) if !image.bytes.is_empty() => Some(image),
            ClipboardEntry::String(..) | ClipboardEntry::Image(..) | ClipboardEntry::ExternalPaths(..) => None,
        });

        if let Some(image) = clipboard_image {
            let is_markdown = {
                let display_map = self.display_snapshot(cx);
                let selections = self.selections.all::<MultiBufferOffset>(&display_map);
                selections
                    .first()
                    .and_then(|s| display_map.buffer_snapshot().language_at(s.head()))
                    .is_some_and(|lang| lang.name() == "Markdown")
            };

            if is_markdown {
                let handled = (|| {
                    let buffer = self.buffer().read(cx).as_singleton()?;
                    let file = buffer.read(cx).file()?;
                    let worktree_id = file.worktree_id(cx);
                    let dir_rel_path = file.path().parent()?.into_arc();
                    let worktree = self.project.as_ref()?.read(cx).worktree_for_id(worktree_id, cx)?;

                    let extension = image.format.extension();
                    let snapshot = worktree.read(cx).snapshot();
                    let (filename, file_path) =
                        unused_image_path(&dir_rel_path, extension, |path| snapshot.entry_for_path(path).is_some())?;

                    let create_task = worktree.update(cx, |worktree, cx| {
                        worktree.create_entry(file_path, false, Some(image.bytes.clone()), cx)
                    });

                    cx.spawn_in(window, async move |editor, cx| {
                        create_task.await?;
                        editor.update_in(cx, |editor, window, cx| editor.insert_image_snippet(&filename, window, cx))
                    })
                    .detach_and_log_err(cx);

                    Some(())
                })();
                if handled.is_some() {
                    // stop clipboard handling when the snippet is inserted
                    return;
                }
            }
        }

        let clipboard_string = item.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::String(s) => Some(s),
            ClipboardEntry::Image(..) | ClipboardEntry::ExternalPaths(..) => None,
        });
        match clipboard_string {
            Some(clipboard_string) => self.do_paste(
                clipboard_string.text(),
                clipboard_string.metadata_json::<Vec<ClipboardSelection>>(),
                true,
                window,
                cx,
            ),
            _ => self.do_paste(&item.text().unwrap_or_default(), None, true, window, cx),
        }
    }

    fn insert_image_snippet(&mut self, filename: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snippet) = Snippet::parse(&format!("![$1]({filename})$0")).log_err() else {
            return;
        };
        let display_map = self.display_snapshot(cx);
        let insertion_ranges: Vec<Range<MultiBufferOffset>> = self
            .selections
            .all::<MultiBufferOffset>(&display_map)
            .into_iter()
            .map(|selection| selection.start..selection.end)
            .collect();
        self.insert_snippet(&insertion_ranges, snippet, window, cx);
    }

    pub(super) fn cut_common(
        &mut self,
        cut_no_selection_line: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ClipboardItem {
        let mut text = String::new();
        let snapshot = self.display_snapshot(cx);
        let buffer = snapshot.buffer_snapshot();
        let mut selections = self.selections.all::<Point>(&snapshot);
        let mut clipboard_selections = Vec::with_capacity(selections.len());
        {
            let max_point = buffer.max_point();
            let mut is_first = true;
            let mut prev_selection_was_entire_line = false;
            let mut prev_end = Point::zero();
            let mut whole_line_run_start = 0;
            let mut run_cut_to_end = None;
            let line_mode = self.selections.line_mode();
            for (ix, selection) in selections.iter_mut().enumerate() {
                let is_entire_line = (selection.is_empty() && cut_no_selection_line) || line_mode;
                if is_entire_line {
                    selection.start = Point::new(selection.start.row, 0);
                    if !selection.is_empty() && selection.end.column == 0 {
                        selection.end = cmp::min(max_point, selection.end);
                    } else {
                        selection.end = cmp::min(max_point, Point::new(selection.end.row + 1, 0));
                    }
                    selection.goal = SelectionGoal::None;
                    if !continues_whole_line_run(prev_selection_was_entire_line, prev_end, selection.start) {
                        whole_line_run_start = ix;
                    }
                }
                if is_first {
                    is_first = false;
                } else if !prev_selection_was_entire_line {
                    text += "\n";
                }
                prev_selection_was_entire_line = is_entire_line;
                prev_end = selection.end;
                let clipboard_range = selection.range();
                let clipboard_start = text.len();
                for chunk in buffer.text_for_range(clipboard_range.clone()) {
                    text.push_str(chunk);
                }

                // The last line has no trailing newline: the clipboard gets one so it pastes
                // as a whole line, like a copied one.
                if cuts_last_line(is_entire_line, line_mode, selection.start.row, max_point.row) {
                    text.push('\n');
                    run_cut_to_end = Some(whole_line_run_start);
                }

                clipboard_selections.push(ClipboardSelection::for_buffer(
                    text.len() - clipboard_start,
                    is_entire_line,
                    clipboard_range,
                    buffer,
                    self.project.as_ref(),
                    cx,
                ));
            }

            // Whole lines cut through the end of the buffer take the newline before the
            // first of them instead, so no empty last line is left behind.
            if let Some(selection) = run_cut_to_end.and_then(|ix| selections.get_mut(ix))
                && let Some(previous_row) = selection.start.row.checked_sub(1)
            {
                selection.start = Point::new(previous_row, buffer.line_len(MultiBufferRow(previous_row)));
            }
        }

        self.transact(window, cx, |this, window, cx| {
            this.change_selections(SelectionEffects::default(), window, cx, |s| {
                s.select(selections);
            });
            this.insert("", window, cx);
        });
        ClipboardItem::new_string_with_json_metadata(text, clipboard_selections)
    }

    pub(super) fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        let item = self.cut_common(true, window, cx);
        cx.write_to_clipboard(item);
    }

    pub(super) fn kill_ring_cut(&mut self, _: &KillRingCut, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        let selection_count = self.selections.count();
        let first_selection = self.selections.first_anchor();
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let first_selection_is_empty = first_selection.start == first_selection.end;
        let selection_start_point = first_selection.start.to_point(&snapshot);
        let selection_start_row = selection_start_point.row;
        let selection_start_column = selection_start_point.column;
        let Some((_, text_anchor)) = self.buffer.read(cx).text_anchor_for_position(first_selection.start, cx) else {
            return;
        };
        let buffer_id = text_anchor.buffer_id;

        self.change_selections(SelectionEffects::no_scroll(), window, cx, |s| {
            s.move_with(&mut |snapshot, sel| {
                if sel.is_empty() {
                    sel.end = DisplayPoint::new(sel.end.row(), snapshot.line_len(sel.end.row()));
                }
                if sel.is_empty() {
                    sel.end = DisplayPoint::new(sel.end.row() + 1_u32, 0);
                }
            });
        });
        let item = self.cut_common(false, window, cx);

        let Some(item_text) = item.text() else {
            return;
        };

        let entry_metadata = item.entries().first().and_then(|entry| match entry {
            ClipboardEntry::String(entry) => entry.metadata_json::<Vec<ClipboardSelection>>(),
            ClipboardEntry::Image(..) | ClipboardEntry::ExternalPaths(..) => None,
        });

        let can_append = selection_count == 1 && first_selection_is_empty;
        let item = if can_append
            && let Some(previous_ring) = cx.try_global::<KillRing>()
            && previous_ring.can_append
            && previous_ring.buffer_id == buffer_id
            && previous_ring.row == selection_start_row
            && previous_ring.column == selection_start_column
        {
            let mut entries = previous_ring.metadata.as_ref().map_or_else(Vec::new, Clone::clone);
            if let Some(metadata) = entry_metadata.as_ref() {
                entries.extend_from_slice(metadata);
            }

            let mut text = previous_ring.text.clone();
            text.push_str(&item_text);
            let text_len = text.len();

            KillRing {
                text,
                metadata: kill_ring_metadata_for_text(entries, text_len),
                row: previous_ring.row,
                column: previous_ring.column,
                buffer_id: previous_ring.buffer_id,
                can_append,
            }
        } else {
            KillRing {
                text: item_text,
                metadata: entry_metadata,
                row: selection_start_row,
                column: selection_start_column,
                buffer_id,
                can_append,
            }
        };

        cx.set_global(item);
    }

    pub(super) fn kill_ring_yank(&mut self, _: &KillRingYank, window: &mut Window, cx: &mut Context<Self>) {
        if !cx.has_global::<KillRing>() {
            return;
        }

        let (text, metadata) = cx.update_global::<KillRing, _>(|kill_ring, _| {
            kill_ring.can_append = false;
            (kill_ring.text.clone(), kill_ring.metadata.clone())
        });

        self.do_paste(&text, metadata, false, window, cx);
    }

    pub(super) fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let snapshot = self.display_snapshot(cx);
        let selections = self.selections.all::<Point>(&snapshot);
        let buffer = snapshot.buffer_snapshot();
        let mut text = String::new();
        let mut clipboard_selections = Vec::with_capacity(selections.len());

        let max_point = buffer.max_point();
        let mut is_first = true;
        let mut prev_selection_was_entire_line = false;
        for selection in &selections {
            let mut start = selection.start;
            let mut end = selection.end;
            let is_entire_line = selection.is_empty() || self.selections.line_mode();
            let mut add_trailing_newline = false;
            if is_entire_line {
                start = Point::new(start.row, 0);
                let next_line_start = Point::new(end.row + 1, 0);
                if next_line_start <= max_point {
                    end = next_line_start;
                } else {
                    // We're on the last line without a trailing newline.
                    // Copy to the end of the line and add a newline afterwards.
                    end = Point::new(end.row, buffer.line_len(MultiBufferRow(end.row)));
                    add_trailing_newline = true;
                }
            }

            if is_first {
                is_first = false;
            } else if !prev_selection_was_entire_line {
                text.push('\n');
            }
            let mut selection_len: usize = 0;
            for chunk in buffer.text_for_range(start..end) {
                text.push_str(chunk);
                selection_len += chunk.len();
            }
            if add_trailing_newline {
                text.push('\n');
                selection_len += 1;
            }
            prev_selection_was_entire_line = is_entire_line;

            clipboard_selections.push(ClipboardSelection::for_buffer(
                selection_len,
                is_entire_line,
                start..end,
                buffer,
                self.project.as_ref(),
                cx,
            ));
        }

        cx.write_to_clipboard(ClipboardItem::new_string_with_json_metadata(text, clipboard_selections));
    }

    pub(super) fn diff_clipboard_with_selection(
        &mut self,
        _: &DiffClipboardWithSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selections = self.selections.all::<MultiBufferOffset>(&self.display_snapshot(cx));

        if selections.is_empty() {
            log::warn!("There should always be at least one selection in ed. This is a bug.");
            return;
        }

        let clipboard_text = cx.read_from_clipboard().and_then(|item| {
            item.entries().iter().find_map(|entry| match entry {
                ClipboardEntry::String(text) => Some(text.text().clone()),
                ClipboardEntry::Image(..) | ClipboardEntry::ExternalPaths(..) => None,
            })
        });

        let Some(clipboard_text) = clipboard_text else {
            log::warn!("Clipboard doesn't contain text.");
            return;
        };

        window.dispatch_action(Box::new(DiffClipboardWithSelectionData { clipboard_text, editor: cx.entity() }), cx);
    }
}

struct KillRing {
    text: String,
    metadata: Option<Vec<ClipboardSelection>>,
    row: u32,
    column: u32,
    buffer_id: BufferId,
    can_append: bool,
}

impl Global for KillRing {}

fn kill_ring_metadata_for_text(
    mut metadata: Vec<ClipboardSelection>,
    text_len: usize,
) -> Option<Vec<ClipboardSelection>> {
    match metadata.len() {
        0 => None,
        1 => Some(metadata),
        _ => {
            let first_selection = metadata.remove(0);
            Some(vec![ClipboardSelection {
                len: text_len,
                is_entire_line: false,
                first_line_indent: first_selection.first_line_indent,
                file_path: None,
                line_range: None,
            }])
        }
    }
}

fn edit_for_markdown_paste<'a>(
    buffer: &MultiBufferSnapshot,
    range: Range<MultiBufferOffset>,
    to_insert: &'a str,
    to_insert_is_url: bool,
) -> (Range<MultiBufferOffset>, Cow<'a, str>) {
    if !to_insert_is_url {
        return (range, Cow::Borrowed(to_insert));
    }

    let old_text = buffer.text_for_range(range.clone()).collect::<String>();

    let new_text = if range.is_empty() || is_standalone_url(&old_text) {
        Cow::Borrowed(to_insert)
    } else {
        Cow::Owned(format!("[{old_text}]({to_insert})"))
    };
    (range, new_text)
}

/// Returns a filename of the form `image.{extension}` (or `image_{N}.{extension}`
/// if taken) that does not collide with an existing entry in `dir_rel_path`,
/// along with the full path of the candidate file.
fn unused_image_path(
    dir_rel_path: &RelPath,
    extension: &str,
    exists: impl Fn(&RelPath) -> bool,
) -> Option<(String, Arc<RelPath>)> {
    let mut filename = format!("image.{extension}");
    let mut counter = 1_u32;
    loop {
        let candidate = dir_rel_path.join(RelPath::from_unix_str(&filename).ok()?);
        if !exists(&candidate) {
            return Some((filename, candidate.into()));
        }
        filename = format!("image_{counter}.{extension}");
        counter += 1;
    }
}

/// Whether `text` consists solely of a single URL, as opposed to merely
/// starting with a scheme-like prefix (e.g. a commit message like
/// `editor: Fix ...`, which `url::Url::parse` would accept).
fn is_standalone_url(text: &str) -> bool {
    let mut finder = linkify::LinkFinder::new();
    finder.kinds(&[linkify::LinkKind::Url]);
    finder.links(text).next().is_some_and(|link| link.start() == 0 && link.end() == text.len())
}

/// Whether a whole-line cut is of the buffer's last row, which has no newline of its own. Not
/// in line mode, where taking the newline before the row would take the previous row's text too.
const fn cuts_last_line(is_entire_line: bool, line_mode: bool, start_row: u32, max_row: u32) -> bool {
    is_entire_line && !line_mode && start_row == max_row
}

/// Whether a whole-line cut starting at `start` extends the run of whole-line cuts before it,
/// the last of which ends at `prev_end`.
fn continues_whole_line_run(prev_was_entire_line: bool, prev_end: Point, start: Point) -> bool {
    prev_was_entire_line && prev_end >= start
}

#[cfg(test)]
mod tests {
    use super::Point;
    use super::continues_whole_line_run;
    use super::cuts_last_line;

    #[test]
    fn cuts_last_line_only_on_the_last_row() {
        assert!(cuts_last_line(true, false, 4, 4));
        assert!(!cuts_last_line(true, false, 3, 4));
        // A buffer's only line is its last one.
        assert!(cuts_last_line(true, false, 0, 0));
        assert!(!cuts_last_line(true, true, 4, 4));
        assert!(!cuts_last_line(false, false, 4, 4));
    }

    #[test]
    fn whole_line_run_continues_over_adjacent_rows() {
        // Cursors on rows 1 and 2: the first cut ends where the second starts.
        assert!(continues_whole_line_run(true, Point::new(2, 0), Point::new(2, 0)));
        // Two cursors on one row.
        assert!(continues_whole_line_run(true, Point::new(2, 0), Point::new(1, 0)));
        assert!(!continues_whole_line_run(true, Point::new(2, 0), Point::new(3, 0)));
        assert!(!continues_whole_line_run(false, Point::new(2, 0), Point::new(2, 0)));
    }
}
