use std::ops::Range;
use std::sync::Arc;

use gpui::Context;
use gpui::Window;
use gpui_util::post_inc;
use language::AutoindentMode;
use multi_buffer::Anchor;
use multi_buffer::MultiBufferOffset;
use rope::Point;
use snippet::Snippet;
use sum_tree::Bias;

use super::AutocloseRegion;
use super::Editor;
use super::SelectionEffects;
use super::SnippetState;
use crate::actions::NextSnippetTabstop;
use crate::actions::PreviousSnippetTabstop;
use crate::code_context_menus::CodeContextMenu;
use crate::code_context_menus::CompletionsMenu;
use crate::display_map::DisplayPoint;
use crate::display_map::DisplaySnapshot;
use crate::display_map::ToDisplayPoint as _;

impl Editor {
    fn show_snippet_choices(&mut self, choices: &[String], selection: Range<Anchor>, cx: &Context<Self>) {
        let buffer_snapshot = self.buffer.read(cx).snapshot(cx);
        let Some((buffer_snapshot, range)) = buffer_snapshot.anchor_range_to_buffer_anchor_range(selection.clone())
        else {
            return;
        };
        let Some(buffer) = self.buffer.read(cx).buffer(buffer_snapshot.buffer_id()) else {
            return;
        };

        let id = post_inc(&mut self.next_completion_id);
        let mut context_menu = self.context_menu.borrow_mut();
        let old_menu = context_menu.take();
        *context_menu = Some(CodeContextMenu::Completions(CompletionsMenu::new_snippet_choices(
            id,
            true,
            choices,
            selection.start,
            range,
            buffer,
            old_menu.map(|menu| menu.primary_scroll_handle()),
        )));
    }

    pub(crate) fn insert_snippet(
        &mut self,
        insertion_ranges: &[Range<MultiBufferOffset>],
        snippet: &Snippet,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet_with_autoindent(
            insertion_ranges,
            snippet,
            Some(AutoindentMode::Block { original_indent_columns: Vec::new() }),
            window,
            cx,
        );
    }

    fn insert_snippet_with_autoindent(
        &mut self,
        insertion_ranges: &[Range<MultiBufferOffset>],
        snippet: &Snippet,
        autoindent_mode: Option<AutoindentMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.update(cx, |buffer, cx| {
            let snippet_text: Arc<str> = snippet.text.clone().into();
            let edits = insertion_ranges.iter().cloned().map(|range| (range, Arc::clone(&snippet_text)));
            buffer.edit(edits, autoindent_mode, cx);
        });
        let mut delta = 0_isize;
        let starts = insertion_ranges
            .iter()
            .map(|insertion_range| {
                let start = insertion_range.start + delta;
                delta += snippet.text.len().cast_signed() - (insertion_range.end - insertion_range.start).cast_signed();
                start
            })
            .collect::<Vec<_>>();
        self.activate_snippet(&starts, snippet, window, cx);
    }

    /// Selects the first tabstop of `snippet`, whose text is already in the buffer at each of `starts`.
    pub(crate) fn activate_snippet(
        &mut self,
        starts: &[MultiBufferOffset],
        snippet: &Snippet,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        struct Tabstop<T> {
            is_end: bool,
            ranges: Vec<Range<T>>,
            choices: Option<Vec<String>>,
        }

        let (spans, tabstops) = {
            let snapshot = &self.buffer.read(cx).snapshot(cx);
            let spans = starts
                .iter()
                .map(|start| {
                    let start = (*start).min(snapshot.len());
                    let end = (start + snippet.text.len()).min(snapshot.len());
                    // Biased inwards, so text typed next to the snippet is outside it.
                    snapshot.anchor_after(start)..snapshot.anchor_before(end)
                })
                .collect::<Vec<_>>();
            let tabstops = snippet
                .tabstops
                .iter()
                .map(|tabstop| {
                    let is_end = tabstop
                        .ranges
                        .first()
                        .is_some_and(|tabstop| tabstop.is_empty() && tabstop.start == snippet.text.len().cast_signed());
                    let mut tabstop_ranges = tabstop
                        .ranges
                        .iter()
                        .flat_map(|tabstop_range| {
                            starts.iter().map(move |insertion_start| {
                                let start = (*insertion_start + tabstop_range.start).min(snapshot.len());
                                let end = (*insertion_start + tabstop_range.end).min(snapshot.len());
                                snapshot.anchor_before(start)..snapshot.anchor_after(end)
                            })
                        })
                        .collect::<Vec<_>>();
                    tabstop_ranges.sort_unstable_by(|a, b| a.start.cmp(&b.start, snapshot));

                    Tabstop { is_end, ranges: tabstop_ranges, choices: tabstop.choices.clone() }
                })
                .collect::<Vec<_>>();
            (spans, tabstops)
        };
        if let Some(tabstop) = tabstops.first() {
            self.change_selections(SelectionEffects::default(), window, cx, |s| {
                // Reverse order so that the first range is the newest created selection.
                // Completions will use it and autoscroll will prioritize it.
                s.select_ranges(tabstop.ranges.iter().rev().cloned());
            });

            if let Some(choices) = &tabstop.choices
                && let Some(selection) = tabstop.ranges.first()
            {
                self.show_snippet_choices(choices, selection.clone(), cx);
            }

            // If we're already at the last tabstop and it's at the end of the snippet,
            // we're done, we don't need to keep the state around.
            if !tabstop.is_end {
                let choices = tabstops.iter().map(|tabstop| tabstop.choices.clone()).collect();

                let ranges = tabstops.into_iter().map(|tabstop| tabstop.ranges).collect::<Vec<_>>();

                self.snippet_stack.push(SnippetState { spans, active_index: 0, ranges, choices });
            }

            // Check whether the just-entered snippet ends with an auto-closable bracket.
            if self.autoclose_regions.is_empty() {
                let display_snapshot = self.display_snapshot(cx);
                let snapshot = display_snapshot.buffer_snapshot();
                for selection in &mut self.selections.all::<Point>(&display_snapshot) {
                    let selection_head = selection.head();
                    let Some(scope) = snapshot.language_scope_at(selection_head) else {
                        continue;
                    };

                    let mut bracket_pair = None;
                    let max_lookup_length = scope
                        .brackets()
                        .map(|(pair, _)| pair.start.as_str().chars().count().max(pair.end.as_str().chars().count()))
                        .max();
                    if let Some(max_lookup_length) = max_lookup_length {
                        let next_text = snapshot.chars_at(selection_head).take(max_lookup_length).collect::<String>();
                        let prev_text =
                            snapshot.reversed_chars_at(selection_head).take(max_lookup_length).collect::<String>();

                        for (pair, enabled) in scope.brackets() {
                            if enabled
                                && pair.close
                                && prev_text.starts_with(pair.start.as_str())
                                && next_text.starts_with(pair.end.as_str())
                            {
                                bracket_pair = Some(pair.clone());
                                break;
                            }
                        }
                    }

                    if let Some(pair) = bracket_pair
                        && self.use_autoclose
                    {
                        let anchor = snapshot.anchor_after(selection_head);
                        self.autoclose_regions.push(AutocloseRegion {
                            selection_id: selection.id,
                            range: anchor..anchor,
                            pair,
                        });
                    }
                }
            }
        }
    }

    pub(crate) fn move_to_next_snippet_tabstop(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.move_to_snippet_tabstop(Bias::Right, window, cx)
    }

    pub(crate) fn move_to_prev_snippet_tabstop(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.move_to_snippet_tabstop(Bias::Left, window, cx)
    }

    fn move_to_snippet_tabstop(&mut self, bias: Bias, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(mut snippet) = self.snippet_stack.pop() {
            match bias {
                Bias::Left => {
                    if snippet.active_index > 0 {
                        snippet.active_index -= 1;
                    } else {
                        self.snippet_stack.push(snippet);
                        return false;
                    }
                }
                Bias::Right => {
                    if snippet.active_index + 1 < snippet.ranges.len() {
                        snippet.active_index += 1;
                    } else {
                        self.snippet_stack.push(snippet);
                        return false;
                    }
                }
            }
            if let Some(current_ranges) = snippet.ranges.get(snippet.active_index) {
                self.change_selections(SelectionEffects::default(), window, cx, |s| {
                    // Reverse order so that the first range is the newest created selection.
                    // Completions will use it and autoscroll will prioritize it.
                    s.select_ranges(current_ranges.iter().rev().cloned());
                });

                if let Some(choices) = &snippet.choices[snippet.active_index]
                    && let Some(selection) = current_ranges.first()
                {
                    self.show_snippet_choices(choices, selection.clone(), cx);
                }

                // If snippet state is not at the last tabstop, push it back on the stack
                if snippet.active_index + 1 < snippet.ranges.len() {
                    self.snippet_stack.push(snippet);
                }
                return true;
            }
        }

        false
    }

    /// Display ranges of the active snippet's tabstops, each with whether it is the current one.
    /// The final tabstop is where the snippet ends, so it gets no box.
    pub(crate) fn snippet_tabstop_boxes(&self, snapshot: &DisplaySnapshot) -> Vec<(Range<DisplayPoint>, bool)> {
        let Some(snippet) = self.snippet_stack.last() else {
            return Vec::new();
        };
        let (_, tabstops) = snippet.ranges.split_last().unwrap_or((&Vec::new(), &[]));
        tabstops
            .iter()
            .enumerate()
            .flat_map(|(ix, ranges)| {
                ranges.iter().map(move |range| {
                    (
                        range.start.to_display_point(snapshot)..range.end.to_display_point(snapshot),
                        ix == snippet.active_index,
                    )
                })
            })
            .collect()
    }

    pub(crate) fn next_snippet_tabstop(&mut self, _: &NextSnippetTabstop, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode.is_single_line() || self.snippet_stack.is_empty() {
            cx.propagate();
            return;
        }

        if self.move_to_next_snippet_tabstop(window, cx) {
            return;
        }
        cx.propagate();
    }

    pub(crate) fn previous_snippet_tabstop(
        &mut self,
        _: &PreviousSnippetTabstop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mode.is_single_line() || self.snippet_stack.is_empty() {
            cx.propagate();
            return;
        }

        if self.move_to_prev_snippet_tabstop(window, cx) {
            return;
        }
        cx.propagate();
    }
}

/// The active tabstop once the cursor is at `head`, or `None` when it moved onto the final one,
/// which ends the snippet.
pub(crate) fn tabstop_after_move<T: Ord + Copy>(
    tabstops: &[Vec<Range<T>>],
    active_index: usize,
    head: T,
) -> Option<usize> {
    let index = tabstop_at(tabstops, active_index, head);
    (index == active_index || index + 1 < tabstops.len()).then_some(index)
}

/// The tabstop Tab continues from: the active one, unless the cursor was moved onto another.
fn tabstop_at<T: Ord + Copy>(tabstops: &[Vec<Range<T>>], active_index: usize, head: T) -> usize {
    let contains = |ranges: &Vec<Range<T>>| ranges.iter().any(|range| range.start <= head && head <= range.end);
    if tabstops.get(active_index).is_some_and(contains) {
        return active_index;
    }
    tabstops.iter().position(contains).unwrap_or(active_index)
}

#[cfg(test)]
mod tests {
    use super::tabstop_after_move;
    use super::tabstop_at;

    #[test]
    #[expect(clippy::single_range_in_vec_init, reason = "one range per insertion is the common case")]
    fn tabstop_after_move_ends_on_the_final_tabstop() {
        let tabstops = [vec![4..5], vec![9..9], vec![16..16]];
        assert_eq!(tabstop_after_move(&tabstops, 0, 9), Some(1));
        assert_eq!(tabstop_after_move(&tabstops, 1, 7), Some(1));
        assert_eq!(tabstop_after_move(&tabstops, 0, 16), None);
        // A lone tabstop is final from the start; staying on it keeps the snippet.
        assert_eq!(tabstop_after_move(&[vec![4..8]], 0, 6), Some(0));
    }

    #[test]
    #[expect(clippy::single_range_in_vec_init, reason = "one range per insertion is the common case")]
    fn tabstop_at_follows_the_cursor() {
        // `for $1 in $2 {` after typing `i` into the first tabstop.
        let tabstops = [vec![4..5], vec![9..9], vec![16..16]];
        assert_eq!(tabstop_at(&tabstops, 0, 5), 0);
        assert_eq!(tabstop_at(&tabstops, 0, 9), 1);
        // Outside every tabstop the sequence resumes from the active one.
        assert_eq!(tabstop_at(&tabstops, 1, 7), 1);
        // Touching tabstops prefer the active one.
        assert_eq!(tabstop_at(&[vec![2..4], vec![4..4]], 1, 4), 1);
        assert_eq!(tabstop_at(&[vec![2..4], vec![4..4]], 0, 4), 0);
    }
}
