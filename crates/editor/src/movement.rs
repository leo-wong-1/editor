//! Motion helpers converting commands like "move left" into editor coordinates; used mostly by vim.

use language::CharClassifier;
use multi_buffer::MultiBufferRow;
use multi_buffer::MultiBufferSnapshot;
use multi_buffer::ToOffset as _;
use multi_buffer::ToPoint as _;
use rope::Point;
use serde::Deserialize;
use sum_tree::Bias;
use workspace::searchable::Direction;

use super::DisplayPoint;
use super::DisplaySnapshot;
use super::SelectionGoal;
use super::ToDisplayPoint as _;
use crate::DisplayRow;
use crate::TextLayoutDetails;

/// `SingleLine` searches one line at a time; `MultiLine` continues to the end of the string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
enum FindRange {
    SingleLine,
    MultiLine,
}

/// Returns a column to the left of the current point, wrapping
/// to the previous line if that point is at the start of line.
pub(crate) fn left(map: &DisplaySnapshot, mut point: DisplayPoint) -> DisplayPoint {
    if point.column() > 0 {
        *point.column_mut() -= 1;
    } else if point.row().0 > 0 {
        *point.row_mut() -= 1;
        *point.column_mut() = map.line_len(point.row());
    }
    map.clip_point(point, Bias::Left)
}

/// Returns a column to the right of the current point, wrapping
/// to the next line if that point is at the end of line.
pub(crate) fn right(map: &DisplaySnapshot, mut point: DisplayPoint) -> DisplayPoint {
    if point.column() < map.line_len(point.row()) {
        *point.column_mut() += 1;
    } else if point.row() < map.max_point().row() {
        *point.row_mut() += 1;
        *point.column_mut() = 0;
    }
    map.clip_point(point, Bias::Right)
}

/// Returns a display point for the preceding displayed line (which might be a soft-wrapped line).
// lint: expect(misplaced_item) one of the motion primitives kept together in movement
pub(crate) fn up(
    map: &DisplaySnapshot,
    start: DisplayPoint,
    goal: SelectionGoal,
    preserve_column_at_start: bool,
    text_layout_details: &TextLayoutDetails,
) -> (DisplayPoint, SelectionGoal) {
    up_by_rows(map, start, 1, goal, preserve_column_at_start, text_layout_details)
}

/// Returns a display point for the next displayed line (which might be a soft-wrapped line).
// lint: expect(misplaced_item) one of the motion primitives kept together in movement
pub(crate) fn down(
    map: &DisplaySnapshot,
    start: DisplayPoint,
    goal: SelectionGoal,
    preserve_column_at_end: bool,
    text_layout_details: &TextLayoutDetails,
) -> (DisplayPoint, SelectionGoal) {
    down_by_rows(map, start, 1, goal, preserve_column_at_end, text_layout_details)
}

pub(crate) fn up_by_rows(
    map: &DisplaySnapshot,
    start: DisplayPoint,
    row_count: u32,
    goal: SelectionGoal,
    preserve_column_at_start: bool,
    text_layout_details: &TextLayoutDetails,
) -> (DisplayPoint, SelectionGoal) {
    let goal_x = match goal {
        SelectionGoal::HorizontalPosition(x) => x.into(),
        SelectionGoal::WrappedHorizontalPosition((_, x)) => x.into(),
        SelectionGoal::HorizontalRange { end, .. } => end.into(),
        SelectionGoal::None => map.x_for_display_point(start, text_layout_details),
    };

    let prev_row = DisplayRow(start.row().0.saturating_sub(row_count));
    let mut point = map.clip_point(DisplayPoint::new(prev_row, map.line_len(prev_row)), Bias::Left);
    if point.row() < start.row() {
        *point.column_mut() = map.display_column_for_x(point.row(), goal_x, text_layout_details);
    } else if preserve_column_at_start {
        return (start, goal);
    } else {
        point = DisplayPoint::new(DisplayRow(0), 0);
    }

    let mut clipped_point = map.clip_point(point, Bias::Left);
    if clipped_point.row() < point.row() {
        clipped_point = map.clip_point(point, Bias::Right);
    }
    (clipped_point, SelectionGoal::HorizontalPosition(goal_x.into()))
}

pub(crate) fn down_by_rows(
    map: &DisplaySnapshot,
    start: DisplayPoint,
    row_count: u32,
    goal: SelectionGoal,
    preserve_column_at_end: bool,
    text_layout_details: &TextLayoutDetails,
) -> (DisplayPoint, SelectionGoal) {
    let goal_x = match goal {
        SelectionGoal::HorizontalPosition(x) => x.into(),
        SelectionGoal::WrappedHorizontalPosition((_, x)) => x.into(),
        SelectionGoal::HorizontalRange { end, .. } => end.into(),
        SelectionGoal::None => map.x_for_display_point(start, text_layout_details),
    };

    let new_row = DisplayRow(start.row().0 + row_count);
    let mut point = map.clip_point(DisplayPoint::new(new_row, 0), Bias::Right);
    if point.row() > start.row() {
        *point.column_mut() = map.display_column_for_x(point.row(), goal_x, text_layout_details);
    } else if preserve_column_at_end {
        return (start, goal);
    } else {
        point = map.max_point();
    }

    let mut clipped_point = map.clip_point(point, Bias::Right);
    if clipped_point.row() > point.row() {
        clipped_point = map.clip_point(point, Bias::Left);
    }
    (clipped_point, SelectionGoal::HorizontalPosition(goal_x.into()))
}

/// With `stop_at_soft_boundaries`, uses the displayed (soft-wrapped) line instead of the logical one.
// lint: expect(misplaced_item) one of the motion primitives kept together in movement
pub(crate) fn indented_line_beginning(
    map: &DisplaySnapshot,
    display_point: DisplayPoint,
    stop_at_soft_boundaries: bool,
    stop_at_indent: bool,
) -> DisplayPoint {
    let point = display_point.to_point(map);
    let soft_line_start = map.clip_point(DisplayPoint::new(display_point.row(), 0), Bias::Right);
    let indent_start = Point::new(point.row, map.buffer_snapshot().indent_size_for_line(MultiBufferRow(point.row)).len)
        .to_display_point(map);
    let line_start = map.prev_line_boundary(point).1;

    if stop_at_soft_boundaries && soft_line_start > indent_start && display_point != soft_line_start {
        soft_line_start
    } else if stop_at_indent && (display_point > indent_start || display_point == line_start) {
        indent_start
    } else {
        line_start
    }
}

/// With `stop_at_soft_boundaries`, uses the displayed (soft-wrapped) line instead of the logical one.
// lint: expect(misplaced_item) one of the motion primitives kept together in movement
pub(crate) fn line_end(
    map: &DisplaySnapshot,
    display_point: DisplayPoint,
    stop_at_soft_boundaries: bool,
) -> DisplayPoint {
    let soft_line_end =
        map.clip_point(DisplayPoint::new(display_point.row(), map.line_len(display_point.row())), Bias::Left);
    if stop_at_soft_boundaries && display_point != soft_line_end {
        soft_line_end
    } else {
        map.next_line_boundary(display_point.to_point(map)).1
    }
}

/// Returns a position of the previous word boundary, where a word character is defined as either
/// uppercase letter, lowercase letter, '_' character or language-specific word character (like '-' in CSS).
pub(crate) fn previous_word_start(map: &DisplaySnapshot, point: DisplayPoint, skip_punctuation: bool) -> DisplayPoint {
    let raw_point = point.to_point(map);
    let classifier = map.buffer_snapshot().char_classifier_at(raw_point);

    let mut is_first_iteration = true;
    find_preceding_boundary_display_point(map, point, FindRange::MultiLine, &mut |left, right| {
        if skip_punctuation
            && is_first_iteration
            && classifier.is_punctuation(right)
            && !classifier.is_punctuation(left)
            && left != '\n'
        {
            is_first_iteration = false;
            return false;
        }
        is_first_iteration = false;

        (classifier.kind(left) != classifier.kind(right) && !classifier.is_whitespace(right)) || left == '\n'
    })
}

/// Returns a position of the previous word boundary, where a word character is defined as either
/// uppercase letter, lowercase letter, '_' character, language-specific word character (like '-' in CSS) or newline.
pub(crate) fn previous_word_start_or_newline(map: &DisplaySnapshot, point: DisplayPoint) -> DisplayPoint {
    let raw_point = point.to_point(map);
    let classifier = map.buffer_snapshot().char_classifier_at(raw_point);

    find_preceding_boundary_display_point(map, point, FindRange::MultiLine, &mut |left, right| {
        (classifier.kind(left) != classifier.kind(right) && !classifier.is_whitespace(right))
            || left == '\n'
            || right == '\n'
    })
}

/// A subword is a run of word characters of one kind: '_', lowercase or uppercase.
pub(crate) fn previous_subword_start(map: &DisplaySnapshot, point: DisplayPoint) -> DisplayPoint {
    let raw_point = point.to_point(map);
    let classifier = map.buffer_snapshot().char_classifier_at(raw_point);

    find_preceding_boundary_display_point(map, point, FindRange::MultiLine, &mut |left, right| {
        is_subword_start(left, right, &classifier) || left == '\n' || right == '\n'
    })
}

/// A subword is a run of word characters of one kind: '_', lowercase or uppercase; also stops at newline.
pub(crate) fn previous_subword_start_or_newline(map: &DisplaySnapshot, point: DisplayPoint) -> DisplayPoint {
    let raw_point = point.to_point(map);
    let classifier = map.buffer_snapshot().char_classifier_at(raw_point);

    find_preceding_boundary_display_point(map, point, FindRange::MultiLine, &mut |left, right| {
        (is_subword_start(left, right, &classifier)) || left == '\n' || right == '\n'
    })
}

fn is_subword_start(left: char, right: char, classifier: &CharClassifier) -> bool {
    let is_word_start = classifier.kind(left) != classifier.kind(right) && !right.is_whitespace();
    let is_subword_start = classifier.is_word('-') && left == '-' && right != '-'
        || left == '_' && right != '_'
        || left != '_' && right == '_'
        || left.is_lowercase() && right.is_uppercase();
    is_word_start || is_subword_start
}

/// Returns a position of the next word boundary, where a word character is defined as either
/// uppercase letter, lowercase letter, '_' character or language-specific word character (like '-' in CSS).
pub(crate) fn next_word_end(map: &DisplaySnapshot, point: DisplayPoint, skip_punctuation: bool) -> DisplayPoint {
    let raw_point = point.to_point(map);
    let classifier = map.buffer_snapshot().char_classifier_at(raw_point);
    let mut is_first_iteration = true;
    find_boundary(map, point, FindRange::MultiLine, &mut |left, right| {
        if skip_punctuation
            && is_first_iteration
            && classifier.is_punctuation(left)
            && !classifier.is_punctuation(right)
            && right != '\n'
        {
            is_first_iteration = false;
            return false;
        }
        is_first_iteration = false;

        (classifier.kind(left) != classifier.kind(right) && !classifier.is_whitespace(left)) || right == '\n'
    })
}

/// Returns a position of the next word boundary, where a word character is defined as either
/// uppercase letter, lowercase letter, '_' character, language-specific word character (like '-' in CSS) or newline.
pub(crate) fn next_word_end_or_newline(map: &DisplaySnapshot, point: DisplayPoint) -> DisplayPoint {
    let raw_point = point.to_point(map);
    let classifier = map.buffer_snapshot().char_classifier_at(raw_point);

    let mut on_starting_row = true;
    find_boundary(map, point, FindRange::MultiLine, &mut |left, right| {
        if left == '\n' {
            on_starting_row = false;
        }
        (classifier.kind(left) != classifier.kind(right)
            && ((on_starting_row && !left.is_whitespace()) || (!on_starting_row && !right.is_whitespace())))
            || right == '\n'
    })
}

/// A subword is a run of word characters of one kind: '_', lowercase or uppercase.
pub(crate) fn next_subword_end(map: &DisplaySnapshot, point: DisplayPoint) -> DisplayPoint {
    let raw_point = point.to_point(map);
    let classifier = map.buffer_snapshot().char_classifier_at(raw_point);

    find_boundary(map, point, FindRange::MultiLine, &mut |left, right| {
        is_subword_end(left, right, &classifier) || left == '\n' || right == '\n'
    })
}

/// A subword is a run of word characters of one kind: '_', lowercase or uppercase; also stops at newline.
pub(crate) fn next_subword_end_or_newline(map: &DisplaySnapshot, point: DisplayPoint) -> DisplayPoint {
    let raw_point = point.to_point(map);
    let classifier = map.buffer_snapshot().char_classifier_at(raw_point);

    let mut on_starting_row = true;
    find_boundary(map, point, FindRange::MultiLine, &mut |left, right| {
        if left == '\n' {
            on_starting_row = false;
        }
        ((classifier.kind(left) != classifier.kind(right) || is_subword_boundary_end(left, right, &classifier))
            && ((on_starting_row && !left.is_whitespace()) || (!on_starting_row && !right.is_whitespace())))
            || right == '\n'
    })
}

fn is_subword_end(left: char, right: char, classifier: &CharClassifier) -> bool {
    let is_word_end = (classifier.kind(left) != classifier.kind(right)) && !classifier.is_whitespace(left);
    is_word_end || is_subword_boundary_end(left, right, classifier)
}

/// Returns true if the transition from `left` to `right` is a subword boundary,
/// such as case changes, underscores, or dashes. Does not include word boundaries like whitespace.
fn is_subword_boundary_end(left: char, right: char, classifier: &CharClassifier) -> bool {
    classifier.is_word('-') && left != '-' && right == '-'
        || left != '_' && right == '_'
        || left == '_' && right != '_'
        || left.is_lowercase() && right.is_uppercase()
}

/// Returns a position of the start of the current paragraph, where a paragraph
/// is defined as a run of non-blank lines.
// lint: expect(misplaced_item) one of the motion primitives kept together in movement
pub(crate) fn start_of_paragraph(map: &DisplaySnapshot, display_point: DisplayPoint, mut count: usize) -> DisplayPoint {
    let point = display_point.to_point(map);
    if point.row == 0 {
        return DisplayPoint::zero();
    }

    let mut found_non_blank_line = false;
    for row in (0..=point.row).rev() {
        let blank = map.buffer_snapshot().is_line_blank(MultiBufferRow(row));
        if found_non_blank_line && blank {
            if count <= 1 {
                return Point::new(row, 0).to_display_point(map);
            }
            count -= 1;
            found_non_blank_line = false;
        }

        found_non_blank_line |= !blank;
    }

    DisplayPoint::zero()
}

/// Returns a position of the end of the current paragraph, where a paragraph
/// is defined as a run of non-blank lines.
// lint: expect(misplaced_item) one of the motion primitives kept together in movement
pub(crate) fn end_of_paragraph(map: &DisplaySnapshot, display_point: DisplayPoint, mut count: usize) -> DisplayPoint {
    let point = display_point.to_point(map);
    if point.row == map.buffer_snapshot().max_row().0 {
        return map.max_point();
    }

    let mut found_non_blank_line = false;
    for row in point.row..=map.buffer_snapshot().max_row().0 {
        let blank = map.buffer_snapshot().is_line_blank(MultiBufferRow(row));
        if found_non_blank_line && blank {
            if count <= 1 {
                return Point::new(row, 0).to_display_point(map);
            }
            count -= 1;
            found_non_blank_line = false;
        }

        found_non_blank_line |= !blank;
    }

    map.max_point()
}

/// First non-whitespace char is in a comment scope and the line has an alphanumeric char; so trailing
/// comments and bare `//` or `// -----` divider lines don't count, the latter separating paragraphs.
fn is_comment_paragraph_line(snapshot: &MultiBufferSnapshot, row: u32) -> bool {
    let buffer_row = MultiBufferRow(row);
    if snapshot.is_line_blank(buffer_row) {
        return false;
    }
    let indent_len = snapshot.indent_size_for_line(buffer_row).len;
    let indent_end = Point::new(row, indent_len);
    let in_comment = snapshot
        .language_scope_at(indent_end)
        .is_some_and(|scope| matches!(scope.override_name(), Some("comment" | "comment.inclusive")));
    if !in_comment {
        return false;
    }
    let line_end = Point::new(row, snapshot.line_len(buffer_row));
    snapshot.text_for_range(indent_end..line_end).flat_map(|chunk| chunk.chars()).any(char::is_alphanumeric)
}

/// Always moves to a different paragraph than the caret's; returns `from` when none exists that way.
pub(crate) fn comment_paragraph(map: &DisplaySnapshot, from: DisplayPoint, direction: Direction) -> DisplayPoint {
    let snapshot = map.buffer_snapshot();
    let from_point = from.to_point(map);
    let max_row = snapshot.max_row().0;

    let is_paragraph_start = |row: u32| {
        is_comment_paragraph_line(snapshot, row) && (row == 0 || !is_comment_paragraph_line(snapshot, row - 1))
    };
    let paragraph_start_point = |row: u32| Point::new(row, snapshot.indent_size_for_line(MultiBufferRow(row)).len);

    let target = match direction {
        Direction::Next => (from_point.row..=max_row).find_map(|row| {
            let point = paragraph_start_point(row);
            (point > from_point && is_paragraph_start(row)).then_some(point)
        }),
        Direction::Prev => {
            let mut boundary_row = from_point.row;
            if is_comment_paragraph_line(snapshot, boundary_row) {
                while boundary_row > 0 && is_comment_paragraph_line(snapshot, boundary_row - 1) {
                    boundary_row -= 1;
                }
                (0..boundary_row).rev().find_map(|row| is_paragraph_start(row).then(|| paragraph_start_point(row)))
            } else {
                (0..=from_point.row).rev().find_map(|row| {
                    let point = paragraph_start_point(row);
                    (point < from_point && is_paragraph_start(row)).then_some(point)
                })
            }
        }
    };

    match target {
        Some(point) => map.clip_point(point.to_display_point(map), Bias::Right),
        None => from,
    }
}

// lint: expect(misplaced_item) one of the motion primitives kept together in movement
pub(crate) fn start_of_excerpt(
    map: &DisplaySnapshot,
    display_point: DisplayPoint,
    direction: Direction,
) -> DisplayPoint {
    let point = map.display_point_to_point(display_point, Bias::Left);
    let Some((_, excerpt_range)) = map.buffer_snapshot().excerpt_containing(point..point) else {
        return display_point;
    };
    match direction {
        Direction::Prev => {
            let Some(start_anchor) = map.anchor_in_excerpt(excerpt_range.context.start) else {
                return display_point;
            };
            let mut start = start_anchor.to_display_point(map);
            if start >= display_point && start.row() > DisplayRow(0) {
                let Some(excerpt) = map.buffer_snapshot().excerpt_before(start_anchor) else {
                    return display_point;
                };
                if let Some(start_anchor) = map.anchor_in_excerpt(excerpt.context.start) {
                    start = start_anchor.to_display_point(map);
                }
            }
            start
        }
        Direction::Next => {
            let Some(end_anchor) = map.anchor_in_excerpt(excerpt_range.context.end) else {
                return display_point;
            };
            let mut end = end_anchor.to_display_point(map);
            *end.row_mut() += 1;
            map.clip_point(end, Bias::Right)
        }
    }
}

// lint: expect(misplaced_item) one of the motion primitives kept together in movement
pub(crate) fn end_of_excerpt(map: &DisplaySnapshot, display_point: DisplayPoint, direction: Direction) -> DisplayPoint {
    let point = map.display_point_to_point(display_point, Bias::Left);
    let Some((_, excerpt_range)) = map.buffer_snapshot().excerpt_containing(point..point) else {
        return display_point;
    };
    match direction {
        Direction::Prev => {
            let Some(start_anchor) = map.anchor_in_excerpt(excerpt_range.context.start) else {
                return display_point;
            };
            let mut start = start_anchor.to_display_point(map);
            if start.row() > DisplayRow(0) {
                *start.row_mut() -= 1;
            }
            start = map.clip_point(start, Bias::Left);
            *start.column_mut() = 0;
            start
        }
        Direction::Next => {
            let Some(end_anchor) = map.anchor_in_excerpt(excerpt_range.context.end) else {
                return display_point;
            };
            let mut end = end_anchor.to_display_point(map);
            *end.column_mut() = 0;
            if end <= display_point {
                *end.row_mut() += 1;
                let point_end = map.display_point_to_point(end, Bias::Right);
                let Some((_, excerpt_range)) = map.buffer_snapshot().excerpt_containing(point_end..point_end) else {
                    return display_point;
                };
                if let Some(end_anchor) = map.anchor_in_excerpt(excerpt_range.context.end) {
                    end = end_anchor.to_display_point(map);
                }
                *end.column_mut() = 0;
            }
            end
        }
    }
}

/// The predicate gets the chars left and right of each candidate; with `SingleLine` it stops at the line
/// start.
fn find_preceding_boundary_point(
    buffer_snapshot: &MultiBufferSnapshot,
    from: Point,
    find_range: FindRange,
    is_boundary: &mut dyn FnMut(char, char) -> bool,
) -> Point {
    let mut prev_ch = None;
    let mut offset = from.to_offset(buffer_snapshot);

    for ch in buffer_snapshot.reversed_chars_at(offset) {
        if find_range == FindRange::SingleLine && ch == '\n' {
            break;
        }
        if let Some(prev_ch) = prev_ch
            && is_boundary(ch, prev_ch)
        {
            break;
        }

        offset -= ch.len_utf8();
        prev_ch = Some(ch);
    }

    offset.to_point(buffer_snapshot)
}

/// The predicate gets the chars left and right of each candidate; with `SingleLine` it stops at the line
/// start.
fn find_preceding_boundary_display_point(
    map: &DisplaySnapshot,
    from: DisplayPoint,
    find_range: FindRange,
    is_boundary: &mut dyn FnMut(char, char) -> bool,
) -> DisplayPoint {
    let result = find_preceding_boundary_point(map.buffer_snapshot(), from.to_point(map), find_range, is_boundary);
    map.clip_point(result.to_display_point(map), Bias::Left)
}

/// The predicate gets the chars left and right of each candidate, with `\n` at line starts and ends.
fn find_boundary_point(
    map: &DisplaySnapshot,
    from: DisplayPoint,
    find_range: FindRange,
    is_boundary: &mut dyn FnMut(char, char) -> bool,
    return_point_before_boundary: bool,
) -> DisplayPoint {
    let mut offset = from.to_offset(map, Bias::Right);
    let mut prev_offset = offset;
    let mut prev_ch = None;

    for ch in map.buffer_snapshot().chars_at(offset) {
        if find_range == FindRange::SingleLine && ch == '\n' {
            break;
        }
        if let Some(prev_ch) = prev_ch
            && is_boundary(prev_ch, ch)
        {
            if return_point_before_boundary {
                let point = prev_offset.to_point(map.buffer_snapshot());
                return map.clip_point(map.point_to_display_point(point, Bias::Right), Bias::Right);
            }
            break;
        }
        prev_offset = offset;
        offset += ch.len_utf8();
        prev_ch = Some(ch);
    }
    let point = offset.to_point(map.buffer_snapshot());
    map.clip_point(map.point_to_display_point(point, Bias::Right), Bias::Right)
}

fn find_boundary(
    map: &DisplaySnapshot,
    from: DisplayPoint,
    find_range: FindRange,
    is_boundary: &mut dyn FnMut(char, char) -> bool,
) -> DisplayPoint {
    find_boundary_point(map, from, find_range, is_boundary, false)
}
