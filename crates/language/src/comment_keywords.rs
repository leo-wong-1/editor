//! A `TODO` that opens a comment gets its own highlight. This works on
//! highlight runs, so it applies to every language.

use std::ops::Range;
use std::sync::LazyLock;

use language_core::CaptureId;
use language_core::HighlightId;
use language_core::HighlightMap;

use crate::build_highlight_map;

const CAPTURE_NAME: &str = "comment.todo";
const KEYWORD: &[u8] = b"TODO";

/// The theme's comment capture, followed by the keyword capture. Doc comments
/// (`comment.doc`) are left alone.
static HIGHLIGHT_MAP: LazyLock<HighlightMap> = LazyLock::new(|| build_highlight_map(&["comment", CAPTURE_NAME]));

pub(crate) fn keyword_id() -> Option<HighlightId> {
    HIGHLIGHT_MAP.get(CaptureId(1))
}

pub(crate) fn is_comment(id: HighlightId) -> bool {
    Some(id) == HIGHLIGHT_MAP.get(CaptureId(0))
}

/// The range of the keyword in a comment that starts with `comment`, if only
/// the comment marker and spaces come before it and it is a whole word.
pub(crate) fn leading_keyword(comment: &[u8]) -> Option<Range<usize>> {
    let start = comment
        .iter()
        .position(|byte| !(matches!(byte, b' ' | b'\t') || byte.is_ascii_punctuation() && *byte != b'_'))?;
    let rest = comment[start..].strip_prefix(KEYWORD)?;
    if rest.first().is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_') {
        return None;
    }
    Some(start..start + KEYWORD.len())
}

/// Splits the comment run `range` around the `keyword` in it. `push` gets
/// each non-empty piece and whether it is the keyword.
// lint: expect(misplaced_item) the comment keyword logic stays together
pub(crate) fn split(range: Range<usize>, keyword: Range<usize>, mut push: impl FnMut(Range<usize>, bool)) {
    if range.start < keyword.start {
        push(range.start..keyword.start, false);
    }
    let end = keyword.end;
    push(keyword, true);
    if end < range.end {
        push(end..range.end, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leading_keyword_needs_only_a_marker_before_it() {
        let keyword = |comment: &str| leading_keyword(comment.as_bytes()).map(|range| range.start);
        assert_eq!(keyword("// TODO: x"), Some(3));
        assert_eq!(keyword("//TODO(neo)"), Some(2));
        assert_eq!(keyword("/// TODO"), Some(4));
        assert_eq!(keyword("# TODO fix"), Some(2));
        assert_eq!(keyword("<!-- TODO -->"), Some(5));
        assert_eq!(keyword(" *\tTODO"), Some(3));
        assert_eq!(keyword("TODO"), Some(0));
        assert_eq!(keyword("// see TODO"), None);
        assert_eq!(keyword("// TODOs"), None);
        assert_eq!(keyword("// TODO_LIST"), None);
        assert_eq!(keyword("// MY_TODO"), None);
        assert_eq!(keyword("// _TODO"), None);
        assert_eq!(keyword("// todo"), None);
        assert_eq!(keyword("// é TODO"), None);
        assert_eq!(keyword("// "), None);
        assert_eq!(keyword(""), None);
    }

    #[test]
    fn split_pushes_the_non_empty_pieces() {
        let pieces = |range: Range<usize>, keyword: Range<usize>| {
            let mut pieces = Vec::new();
            split(range, keyword, |range, is_keyword| pieces.push((range, is_keyword)));
            pieces
        };
        assert_eq!(pieces(10..20, 13..17), [(10..13, false), (13..17, true), (17..20, false)]);
        assert_eq!(pieces(5..9, 5..9), [(5..9, true)]);
        assert_eq!(pieces(5..12, 8..12), [(5..8, false), (8..12, true)]);
    }

    #[test]
    fn the_theme_styles_the_keyword_apart_from_comments() {
        let syntax = theme::theme().syntax();
        let keyword_id = keyword_id().unwrap();
        assert_eq!(syntax.get_capture_name(keyword_id), Some(CAPTURE_NAME));
        assert!(!is_comment(keyword_id));
        assert!(is_comment(HighlightId::new(syntax.highlight_id("comment").unwrap())));
        assert!(!is_comment(HighlightId::new(syntax.highlight_id("comment.doc").unwrap())));
        assert!(!is_comment(HighlightId::new(syntax.highlight_id("string").unwrap())));
    }
}
